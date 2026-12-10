//! A thread: one Claude Code session a team shares. Whoever sends a message runs that turn on
//! their own device, and the document carries the session to everyone else's.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, RwLock};

use egui::{Id, Rect};
use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Buffer, Outcome};
use lb_thread::render::{self, TurnView};
use lb_thread::{Event, Options, Writing};
use tokio::sync::Notify;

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
    /// The view sat at the newest line last frame.
    following: bool,
}

struct Row {
    view: TurnView,
    answer: MdLabel,
    fold: Fold,
    /// Where the open trace drew last frame.
    trace: Rect,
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
            following: true,
        };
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
    fn send(&mut self, text: String) {
        self.error = None;
        match self.run {
            Some(_) => self.queue.push_back(text),
            None => self.start(text),
        }
    }

    fn start(&mut self, prompt: String) {
        let Some(dir) = self.prefs.dir.clone() else {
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
        self.run = Some(Run { turn: None, rx, stop });
    }

    fn stop(&mut self) {
        self.queue.clear();
        if let Some(run) = &self.run {
            // a permit, so a stop that comes before the turn listens for one still lands
            run.stop.notify_one();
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

    fn set_prefs(&mut self, prefs: ThreadPrefs) {
        self.persistence.set_thread_prefs(self.id, &prefs);
        self.prefs = prefs;
    }

    /// Asks for the folder turns run in, on a thread of its own as native dialogs want.
    fn pick_folder(&mut self) {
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

#[derive(Clone, Copy, PartialEq)]
enum State {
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
