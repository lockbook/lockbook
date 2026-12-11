//! A thread: one Claude Code session, kept as a document others can follow. Its messages run on
//! the device that began it; on any other, the tab reads it and offers a fork to continue from.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, RwLock};

use egui::{Id, Rect};
use lb_rs::Uuid;
pub use lb_rs::model::thread::Outcome;
use lb_rs::model::thread::{Body, Buffer};
pub use lb_thread::Writing;
pub use lb_thread::render::{Step, Tool, TurnView, duration, model_name};
use lb_thread::render;
use lb_thread::{Event, Options};
use tokio::sync::Notify;

pub const MODELS: [(&str, Option<&str>); 5] = [
    ("Default", None),
    ("Fable", Some("fable")),
    ("Opus", Some("opus")),
    ("Sonnet", Some("sonnet")),
    ("Haiku", Some("haiku")),
];
pub const EFFORTS: [(&str, Option<&str>); 6] = [
    ("Default", None),
    ("Low", Some("low")),
    ("Medium", Some("medium")),
    ("High", Some("high")),
    ("Extra high", Some("xhigh")),
    ("Max", Some("max")),
];
pub const PERMISSIONS: [(&str, Option<&str>); 3] = [
    ("Default permissions", None),
    ("Accept edits", Some("acceptEdits")),
    ("Bypass permissions", Some("bypassPermissions")),
];

use crate::file_cache::FileCache;
use crate::resolvers::FileCacheLinkResolver;
use crate::tab::TabResources;
use crate::tab::markdown_editor::{MdEdit, MdLabel};
use crate::workspace::{ThreadPrefs, WsPersistentStore};

#[cfg(test)]
mod tests;
mod view;

/// How long a turn on another device can go without a word before it reads as gone quiet. A
/// long build passes without one, so this is a guess at when to stop saying "working".
const QUIET_MS: i64 = 10 * 60 * 1000;

pub struct Thread {
    pub id: Uuid,
    pub salt: Id,
    pub embedded: bool,
    pub initialized: bool,
    pub user_scrolled: bool,

    ctx: egui::Context,
    core: lb_rs::blocking::Lb,
    files: Arc<RwLock<FileCache>>,
    persistence: WsPersistentStore,
    /// Who and where this is, as the thread's lines name them.
    me: String,
    device: String,
    /// The Claude Code this device runs turns with.
    claude: PathBuf,

    buffer: Buffer,
    rows: Vec<Row>,
    composer: MdEdit,
    prefs: ThreadPrefs,
    /// Messages sent while a turn of mine runs, each sent as the one before it ends.
    queue: VecDeque<String>,
    run: Option<Run>,
    /// The part of the reply being written now.
    writing: Option<Writing>,
    /// What went wrong last, until dismissed or the next send.
    error: Option<String>,
    /// The folder dialog, while it's up.
    picking: Option<Receiver<Option<PathBuf>>>,
    /// A fork of this thread being made, to open once it is.
    forking: Option<Receiver<Result<Uuid, String>>>,
    /// The thread this one was forked from, by name where this device has it.
    forked_from: Option<(Uuid, Option<String>)>,
    /// The view sat at the newest line last frame.
    following: bool,
}

pub struct Row {
    pub view: TurnView,
    pub answer: MdLabel,
    fold: Fold,
    /// Where the open trace drew last frame.
    pub trace: Rect,
}

impl Row {
    /// Update lingering fold state for this frame and return whether the work trace is open.
    pub fn resolve_fold_open(&mut self, running: bool, reading: bool) -> bool {
        if running {
            self.fold.lingering = true;
        } else if self.fold.lingering {
            self.fold.lingering = reading;
        }
        self.fold.chosen.unwrap_or(self.fold.lingering)
    }

    pub fn set_fold_chosen(&mut self, open: bool) {
        self.fold.chosen = Some(open);
    }
}

/// Whether a turn's trace shows. It stays open while the turn runs and folds once when it ends,
/// unless the reader is in it; a turn that ended unseen arrives folded.
#[derive(Default)]
struct Fold {
    /// What a click on the header chose, which stands from then on.
    chosen: Option<bool>,
    /// The turn was seen running here and hasn't folded since.
    lingering: bool,
}

/// A turn running on this device.
struct Run {
    /// Known once its first line is written.
    turn: Option<Uuid>,
    rx: Receiver<Ran>,
    /// Kept alive only by synthetic preview states so `rx` doesn't disconnect.
    _keep_alive: Option<std::sync::mpsc::Sender<Ran>>,
    stop: Arc<Notify>,
}

enum Ran {
    Event(Event),
    Done(Result<Outcome, String>),
}

impl Thread {
    pub fn new(bytes: &[u8], id: Uuid, res: &TabResources) -> Self {
        let mut composer = MdEdit::empty(res.ctx.clone());
        composer.renderer.files = Arc::clone(&res.files);
        composer.renderer.link_resolver =
            Box::new(FileCacheLinkResolver::new(Arc::clone(&res.files), id));
        composer.file_id = id;

        let mut thread = Self {
            id,
            salt: Id::unique(id),
            embedded: false,
            initialized: false,
            user_scrolled: false,
            ctx: res.ctx.clone(),
            core: res.core.clone(),
            files: Arc::clone(&res.files),
            persistence: res.persistence.clone(),
            me: res.account.username.clone(),
            device: lb_thread::device_name(),
            claude: lb_thread::find_claude(),
            buffer: Buffer::new(bytes),
            rows: Vec::new(),
            composer,
            prefs: res.persistence.get_thread_prefs(id),
            queue: VecDeque::new(),
            run: None,
            writing: None,
            error: None,
            picking: None,
            forking: None,
            forked_from: None,
            following: true,
        };
        thread.forked_from = thread.buffer.fork().map(|fork| {
            let name = res.core.get_file_by_id(fork.thread).ok().map(|file| {
                let name = file.name.strip_suffix(".thread").unwrap_or(&file.name);
                name.to_string()
            });
            (fork.thread, name)
        });
        thread.rebuild();
        thread
    }

    /// Takes a newer version of the document, keeping lines of this device's that it lacks yet.
    pub fn reload(&mut self, bytes: &[u8]) {
        self.buffer = Buffer::new(&Buffer::merge(b"", &self.buffer.serialize(), bytes));
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let mut rows: HashMap<Uuid, Row> = self.rows.drain(..).map(|r| (r.view.id, r)).collect();
        for view in render::turns(&self.buffer) {
            let row = match rows.remove(&view.id) {
                Some(row) => Row { view, ..row },
                None => {
                    let mut answer = MdLabel::new(self.ctx.clone());
                    answer.renderer.files = Arc::clone(&self.files);
                    answer.renderer.link_resolver =
                        Box::new(FileCacheLinkResolver::new(Arc::clone(&self.files), self.id));
                    Row { view, answer, fold: Fold::default(), trace: Rect::NOTHING }
                }
            };
            self.rows.push(row);
        }
    }

    /// Sends `text`, or queues it behind the turn of mine that's running.
    pub fn send(&mut self, text: String) {
        self.error = None;
        match self.run {
            Some(_) => self.queue.push_back(text),
            None => self.start(text),
        }
    }

    /// Whose the thread's session is.
    pub fn host(&self) -> Host {
        match self.buffer.session() {
            None => Host::Nobody,
            Some(s) if s.by == self.me && s.device == self.device => Host::Here,
            Some(s) => Host::Elsewhere { by: s.by.to_string(), device: s.device.to_string() },
        }
    }

    /// The folder turns run in: the session's once it has begun, till then the one chosen.
    pub fn dir(&self) -> Option<PathBuf> {
        match self.buffer.session() {
            Some(session) => Some(PathBuf::from(session.cwd)),
            None => self.prefs.dir.clone(),
        }
    }

    /// Pump background runner, folder picker, and fork task for this frame.
    /// Returns a newly forked thread id if one just completed.
    pub fn pump_frame(&mut self) -> Option<Uuid> {
        self.pump();
        self.pump_folder();
        self.pump_fork()
    }

    pub fn has_session(&self) -> bool {
        self.buffer.session().is_some()
    }

    pub fn is_running(&self) -> bool {
        self.run.is_some()
    }

    pub fn is_forking(&self) -> bool {
        self.forking.is_some()
    }

    pub fn prefs(&self) -> &ThreadPrefs {
        &self.prefs
    }

    pub fn forked_from(&self) -> Option<(Uuid, Option<&str>)> {
        self.forked_from.as_ref().map(|(id, name)| (*id, name.as_deref()))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, err: String) {
        self.error = Some(err);
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    pub fn queue(&self) -> &VecDeque<String> {
        &self.queue
    }

    pub fn remove_queued(&mut self, index: usize) {
        self.queue.remove(index);
    }

    pub fn writing(&self) -> Option<&Writing> {
        self.writing.as_ref()
    }

    pub fn following(&self) -> bool {
        self.following
    }

    pub fn set_following(&mut self, following: bool) {
        self.following = following;
    }

    pub fn composer_mut(&mut self) -> &mut MdEdit {
        &mut self.composer
    }

    /// Process keyboard + workspace events for the thread composer before layout.
    /// Returns `true` if Send (Enter / Cmd+Enter) was pressed this frame.
    pub fn handle_composer_input(&mut self, ctx: &egui::Context, composer_id: Id) -> bool {
        use crate::show::InputStateExt as _;
        let completing = self.composer.emoji_completions.active
            || self.composer.link_completions.active
            || self.composer.language_completions.active;
        let send = ctx.memory(|m| m.has_focus(composer_id))
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                    || (!completing
                        && i.consume_key_exact(egui::Modifiers::NONE, egui::Key::Enter))
            });
        let events = self.composer.drain_workspace_events(ctx);
        self.composer.event.internal_events.extend(events);
        let _ = self.composer.handle_input(ctx, composer_id);
        send
    }

    pub fn rows_len(&self) -> usize {
        self.rows.len()
    }

    pub fn row_state(&self, idx: usize, now: i64) -> State {
        self.state(&self.rows[idx].view, now)
    }

    pub fn row_mut(&mut self, idx: usize) -> &mut Row {
        &mut self.rows[idx]
    }

    /// Test / snapshot helper: override identity, active running turn, queue, or prefs.
    pub fn set_preview_identity(&mut self, me: impl Into<String>, device: impl Into<String>) {
        self.me = me.into();
        self.device = device.into();
    }

    pub fn set_preview_running(&mut self, turn: Option<Uuid>, writing: Option<Writing>, queued: Vec<String>) {
        self.writing = writing;
        self.queue = queued.into();
        if let Some(turn) = turn {
            let (tx, rx) = channel();
            self.run = Some(Run {
                turn: Some(turn),
                rx,
                _keep_alive: Some(tx),
                stop: Arc::new(Notify::new()),
            });
        } else {
            self.run = None;
        }
    }

    fn start(&mut self, prompt: String) {
        let Some(dir) = self.dir() else {
            self.error = Some("Choose a folder for turns to run in.".into());
            return;
        };
        let mut opts = Options::new(dir);
        opts.claude = self.claude.clone();
        opts.device = self.device.clone();
        opts.model = self.prefs.model.clone();
        opts.effort = self.prefs.effort.clone();
        opts.permission_mode = self.prefs.permission.clone();

        let (tx, rx) = channel();
        let stop = Arc::new(Notify::new());
        let (lb, id, ctx, stopped) =
            (self.core.async_lb().clone(), self.id, self.ctx.clone(), Arc::clone(&stop));
        std::thread::spawn(move || {
            let said = |ran: Ran| {
                let _ = tx.send(ran);
                ctx.request_repaint();
            };
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build();
            let result = match runtime {
                Ok(runtime) => runtime
                    .block_on(lb_thread::send(
                        &lb,
                        id,
                        &prompt,
                        &opts,
                        |event| said(Ran::Event(event)),
                        stopped.notified(),
                    ))
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            said(Ran::Done(result));
        });
        self.run = Some(Run { turn: None, rx, _keep_alive: None, stop });
    }

    pub fn stop(&mut self) {
        self.queue.clear();
        if let Some(run) = &self.run {
            // a permit, so a stop that comes before the turn listens for one still lands
            run.stop.notify_one();
        }
    }

    /// Begins a thread from this one's record, for continuing it on this device.
    pub fn fork(&mut self) {
        if self.forking.is_some() {
            return;
        }
        self.error = None;
        let (tx, rx) = channel();
        let (lb, id, ctx, device) =
            (self.core.async_lb().clone(), self.id, self.ctx.clone(), self.device.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let result = match runtime {
                Ok(runtime) => runtime
                    .block_on(lb_thread::fork(&lb, id, &device))
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.forking = Some(rx);
    }

    /// The fork just made, once, for the tab to open.
    fn pump_fork(&mut self) -> Option<Uuid> {
        let forked = match self.forking.as_ref()?.try_recv() {
            Ok(forked) => forked,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The fork stopped without saying why.".into()),
        };
        self.forking = None;
        match forked {
            Ok(id) => Some(id),
            Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }

    /// Takes in what the running turn has reported since last frame.
    fn pump(&mut self) {
        let Some(run) = &mut self.run else { return };
        let mut changed = false;
        let mut done = None;
        loop {
            match run.rx.try_recv() {
                Ok(Ran::Event(Event::Line(line))) => {
                    if let Body::Start { turn, .. } = &line.body {
                        run.turn = Some(*turn);
                    }
                    // the part being written is in the line that follows its end
                    if self.writing.as_ref().is_some_and(|writing| writing.done) {
                        self.writing = None;
                    }
                    // a reload may have brought the line in already
                    if !self.buffer.lines().any(|known| known.id == line.id) {
                        self.buffer.push(line);
                        changed = true;
                    }
                }
                Ok(Ran::Event(Event::Writing(writing))) => self.writing = Some(writing),
                Ok(Ran::Done(result)) => {
                    done = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err("The turn stopped without saying why.".into()));
                    break;
                }
            }
        }
        if changed {
            self.rebuild();
        }
        if let Some(result) = done {
            self.run = None;
            self.writing = None;
            match (result, self.queue.pop_front()) {
                (Err(err), _) => {
                    self.error = Some(err);
                    self.queue.clear();
                }
                (Ok(_), Some(next)) => self.start(next),
                (Ok(_), None) => {}
            }
        }
    }

    pub fn set_prefs(&mut self, prefs: ThreadPrefs) {
        self.persistence.set_thread_prefs(self.id, &prefs);
        self.prefs = prefs;
    }

    /// Asks for the folder turns run in, on a thread of its own as native dialogs want.
    pub fn pick_folder(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        if self.picking.is_none() {
            let (tx, rx) = channel();
            let ctx = self.ctx.clone();
            let from = self.prefs.dir.clone();
            std::thread::spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title("Folder for this thread's turns");
                if let Some(from) = from {
                    dialog = dialog.set_directory(from);
                }
                let _ = tx.send(dialog.pick_folder());
                ctx.request_repaint();
            });
            self.picking = Some(rx);
        }
    }

    fn pump_folder(&mut self) {
        let Some(picking) = &self.picking else { return };
        match picking.try_recv() {
            Ok(dir) => {
                self.picking = None;
                if let Some(dir) = dir {
                    self.set_prefs(ThreadPrefs { dir: Some(dir), ..self.prefs.clone() });
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.picking = None,
        }
    }

    /// How a turn stands right now.
    fn state(&self, view: &TurnView, now: i64) -> State {
        if let Some(ended) = &view.ended {
            return State::Ended(ended.outcome);
        }
        let here = view.by == self.me && view.device == self.device;
        match &self.run {
            Some(run) if run.turn == Some(view.id) => State::Running,
            // this device ran it and no longer is: the app closed under it
            _ if here => State::Quiet,
            _ if now - view.last_activity > QUIET_MS => State::Quiet,
            _ => State::Running,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Host {
    /// No session yet: whoever sends first begins it.
    Nobody,
    Here,
    Elsewhere {
        by: String,
        device: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    /// Never ended, and nothing is heard from it.
    Quiet,
    Ended(Outcome),
}

impl Drop for Thread {
    fn drop(&mut self) {
        // a closed tab's turn would run on unseen
        if let Some(run) = &self.run {
            run.stop.notify_one();
        }
    }
}
