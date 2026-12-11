//! A thread: one Claude Code session, kept as a document others can follow. Its messages run on
//! the device that began it; on any other, the tab reads it and offers a fork to continue from.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use egui::{Id, Rect};
use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Buffer, Line, Outcome, TaskStatus};
use lb_thread::render::{self, TaskView, TurnView};
use lb_thread::{Command, Event, Options, Writing};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::file_cache::FileCache;
use crate::resolvers::FileCacheLinkResolver;
use crate::resolvers::image_embed::ImageEmbedResolver;
use crate::tab::TabResources;
use crate::tab::markdown_editor::{MdEdit, MdLabel};
use crate::widgets::image_cache::ImageCache;
use crate::workspace::{ThreadPrefs, WsPersistentStore};

pub mod supervisor;
#[cfg(test)]
mod tests;
mod view;

use supervisor::Threads;

/// How long a turn on another device can go without a word before it reads as gone quiet. A
/// long build passes without one, so this is a guess at when to stop saying "working".
const QUIET_MS: i64 = 10 * 60 * 1000;
const COMPOSER_IMAGE: f32 = 140.0;
const PROMPT_IMAGE: f32 = 260.0;
const ANSWER_IMAGE: f32 = 480.0;
const SHOT_IMAGE: f32 = 260.0;

pub struct Thread {
    pub id: Uuid,
    pub salt: Id,
    pub embedded: bool,
    pub initialized: bool,
    pub user_scrolled: bool,

    ctx: egui::Context,
    core: lb_rs::blocking::Lb,
    files: Arc<RwLock<FileCache>>,
    images: ImageCache,
    persistence: WsPersistentStore,
    /// Who and where this is, as the thread's lines name them.
    me: String,
    device: String,
    /// The Claude Code this device runs turns with.
    claude: PathBuf,
    sessions: Option<PathBuf>,

    buffer: Buffer,
    rows: Vec<Row>,
    tasks: Vec<TaskView>,
    composer: MdEdit,
    editing: Option<Uuid>,
    sending: Vec<Row>,
    recalled: Option<usize>,
    aside: Option<String>,
    jump: bool,
    prefs: ThreadPrefs,
    run: Option<Run>,
    threads: Threads,
    backlog: VecDeque<Ran>,
    recovering: Option<Receiver<Vec<Line>>>,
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

struct Row {
    view: TurnView,
    prompt: MdLabel,
    answer: MdEdit,
    shots: HashMap<String, MdLabel>,
    fold: Fold,
    opened: HashSet<String>,
    area: Rect,
    copied: f64,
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

pub(crate) struct Run {
    commands: UnboundedSender<Command>,
    rx: Receiver<Ran>,
    open: HashSet<Uuid>,
    hosting: Option<JoinHandle<()>>,
}

pub(crate) enum Ran {
    Event(Box<Event>),
    Done(Result<(), String>),
}

impl Thread {
    pub fn new(bytes: &[u8], id: Uuid, res: &TabResources) -> Self {
        let mut composer = MdEdit::empty(res.ctx.clone());
        composer.renderer.files = Arc::clone(&res.files);
        composer.renderer.link_resolver =
            Box::new(FileCacheLinkResolver::new(Arc::clone(&res.files), id));
        composer.renderer.embeds = Box::new(ImageEmbedResolver::new(res.images.clone(), id));
        composer.renderer.image_cap = Some(COMPOSER_IMAGE);
        composer.file_id = id;

        let parked = res.threads.lock().unwrap().claim(id);
        let (run, backlog) = match parked {
            Some(parked) => (Some(parked.run), parked.backlog),
            None => (None, VecDeque::new()),
        };
        let mut thread = Self {
            id,
            salt: Id::unique(id),
            embedded: false,
            initialized: false,
            user_scrolled: false,
            ctx: res.ctx.clone(),
            core: res.core.clone(),
            files: Arc::clone(&res.files),
            images: res.images.clone(),
            persistence: res.persistence.clone(),
            me: res.account.username.clone(),
            device: lb_thread::device_name(),
            claude: lb_thread::find_claude(),
            sessions: None,
            buffer: Buffer::new(bytes),
            rows: Vec::new(),
            tasks: Vec::new(),
            composer,
            editing: None,
            sending: Vec::new(),
            recalled: None,
            aside: None,
            jump: false,
            prefs: res.persistence.get_thread_prefs(id),
            run,
            threads: Arc::clone(&res.threads),
            backlog,
            recovering: None,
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
        thread.recover();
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
            let mut row = match rows.remove(&view.id) {
                Some(row) => Row { view, ..row },
                None => self.row(view),
            };
            for step in &row.view.steps {
                if let render::Step::Tool(tool) = step {
                    if !tool.pictures.is_empty() && !row.shots.contains_key(&tool.id) {
                        row.shots.insert(tool.id.clone(), self.label(SHOT_IMAGE));
                    }
                }
            }
            self.rows.push(row);
        }
        self.tasks = render::tasks(&self.buffer);
    }

    fn label(&self, image: f32) -> MdLabel {
        let mut label = MdLabel::new(self.ctx.clone());
        label.renderer.files = Arc::clone(&self.files);
        label.renderer.link_resolver =
            Box::new(FileCacheLinkResolver::new(Arc::clone(&self.files), self.id));
        label.renderer.embeds = Box::new(ImageEmbedResolver::new(self.images.clone(), self.id));
        label.renderer.image_cap = Some(image);
        label
    }

    fn reader(&self) -> MdEdit {
        let mut reader = MdEdit::empty(self.ctx.clone());
        reader.renderer.readonly = true;
        reader.renderer.files = Arc::clone(&self.files);
        reader.renderer.link_resolver =
            Box::new(FileCacheLinkResolver::new(Arc::clone(&self.files), self.id));
        reader.renderer.embeds = Box::new(ImageEmbedResolver::new(self.images.clone(), self.id));
        reader.renderer.image_cap = Some(ANSWER_IMAGE);
        reader.file_id = self.id;
        reader
    }

    fn row(&self, view: TurnView) -> Row {
        Row {
            view,
            prompt: self.label(PROMPT_IMAGE),
            answer: self.reader(),
            shots: HashMap::new(),
            fold: Fold::default(),
            opened: HashSet::new(),
            area: Rect::NOTHING,
            copied: 0.0,
            trace: Rect::NOTHING,
        }
    }

    fn draft(&self) -> &str {
        &self.composer.renderer.buffer.current.text
    }

    fn write(&mut self, text: &str) {
        self.composer.set_text(text);
        let end = self
            .composer
            .renderer
            .buffer
            .current
            .segs
            .last_cursor_position();
        self.composer.renderer.buffer.current.selection = (end, end);
    }

    fn mine(&self) -> Vec<String> {
        let mine = |row: &&Row| !row.view.from_task && row.view.by == self.me;
        let prompt = |row: &Row| row.view.prompt.clone();
        self.rows.iter().filter(mine).map(prompt).collect()
    }

    fn recall(&mut self, back: bool) -> bool {
        let mine = self.mine();
        let at = |n: usize| mine.len().checked_sub(n + 1).map(|at| mine[at].clone());
        let showing = self.recalled.and_then(at);
        let unchanged = showing.as_deref() == Some(self.draft());
        let next = match (back, self.recalled.filter(|_| unchanged)) {
            (true, None) if self.draft().is_empty() => Some(0),
            (true, Some(n)) => Some(n + 1),
            (false, Some(0)) => {
                self.recalled = None;
                self.write("");
                return true;
            }
            (false, Some(n)) => Some(n - 1),
            _ => None,
        };
        let Some((n, prompt)) = next.and_then(|n| Some((n, at(n)?))) else {
            return unchanged && back;
        };
        self.recalled = Some(n);
        self.write(&prompt);
        true
    }

    fn send(&mut self, text: String) {
        self.error = None;
        let Some(dir) = self.dir() else {
            self.error = Some("Choose a folder for turns to run in.".into());
            return;
        };
        let now = chrono::Local::now().timestamp_millis();
        let echo = self.row(TurnView {
            id: Uuid::new_v4(),
            by: self.me.clone(),
            device: self.device.clone(),
            prompt: text.clone(),
            from_task: false,
            delivered: None,
            started: now,
            ended: None,
            last_activity: now,
            model: None,
            effort: self.prefs.effort.clone(),
            permission: self.prefs.permission.clone(),
            steps: Vec::new(),
            answer: String::new(),
        });
        self.sending.push(echo);
        self.recalled = None;
        self.jump = true;
        if self.editing.is_some() {
            let draft = self.aside.take().unwrap_or_default();
            self.write(&draft);
        }
        let command = Command::Send {
            prompt: text,
            model: self.prefs.model.clone(),
            effort: self.prefs.effort.clone(),
            permission_mode: self.prefs.permission.clone(),
        };
        let commands: Vec<Command> = self
            .editing
            .take()
            .map(Command::Rewind)
            .into_iter()
            .chain([command])
            .collect();
        let all = |run: &Run| {
            commands
                .iter()
                .all(|command| run.commands.send(command.clone()).is_ok())
        };
        if !self.run.as_ref().is_some_and(all) {
            let run = self.begin(dir);
            all(&run);
            self.run = Some(run);
        }
    }

    fn edit(&mut self, turn: Uuid) {
        let Some(row) = self.rows.iter().find(|row| row.view.id == turn) else { return };
        let prompt = row.view.prompt.clone();
        if self.editing.is_none() {
            self.aside = Some(self.draft().to_string());
        }
        self.write(&prompt);
        self.editing = Some(turn);
        self.recalled = None;
        let composer = self.salt.with("thread_composer");
        self.ctx.memory_mut(|m| m.request_focus(composer));
    }

    fn keep(&mut self) {
        self.editing = None;
        let draft = self.aside.take().unwrap_or_default();
        self.write(&draft);
    }

    fn recover(&mut self) {
        let mine = |by: &str, device: &str| by == self.me && device == self.device;
        let turns = self.buffer.turns();
        let left_open = turns
            .iter()
            .any(|turn| turn.is_open() && mine(&turn.start.by, &turn.start.device));
        let tasks = self.buffer.tasks();
        let left_running = tasks
            .iter()
            .any(|task| task.status == TaskStatus::Running && mine(task.by, task.device));
        if !(left_open || left_running) || self.run.is_some() || self.recovering.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let (lb, id, ctx, device) =
            (self.core.async_lb().clone(), self.id, self.ctx.clone(), self.device.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let lines = match runtime {
                Ok(runtime) => runtime.block_on(lb_thread::recover(&lb, id, &device)),
                Err(err) => Err(lb_thread::Error::Io(err)),
            };
            let _ = tx.send(lines.unwrap_or_default());
            ctx.request_repaint();
        });
        self.recovering = Some(rx);
    }

    fn pump_recovery(&mut self) {
        let Some(recovering) = &self.recovering else { return };
        match recovering.try_recv() {
            Ok(lines) => {
                self.recovering = None;
                self.take(lines);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.recovering = None,
        }
    }

    fn take(&mut self, lines: Vec<Line>) {
        let mut changed = false;
        for line in lines {
            if !self.buffer.lines().any(|known| known.id == line.id) {
                self.buffer.push(line);
                changed = true;
            }
        }
        if changed {
            self.rebuild();
        }
    }

    /// Whose the thread's session is.
    fn host(&self) -> Host {
        match self.buffer.session() {
            None => Host::Nobody,
            Some(s) if s.by == self.me && s.device == self.device => Host::Here,
            Some(s) => Host::Elsewhere { by: s.by.to_string(), device: s.device.to_string() },
        }
    }

    /// The folder turns run in: the session's once it has begun, till then the one chosen.
    fn dir(&self) -> Option<PathBuf> {
        match self.buffer.session() {
            Some(session) => Some(PathBuf::from(session.cwd)),
            None => self.prefs.dir.clone(),
        }
    }

    fn begin(&self, dir: PathBuf) -> Run {
        let mut opts = Options::new(dir);
        opts.claude = self.claude.clone();
        if let Some(sessions) = &self.sessions {
            opts.sessions = sessions.clone();
        }
        opts.device = self.device.clone();

        let (tx, rx) = channel();
        let (commands, taken) = unbounded_channel();
        let (lb, id, ctx) = (self.core.async_lb().clone(), self.id, self.ctx.clone());
        let hosting = std::thread::spawn(move || {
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
                    .block_on(lb_thread::host(&lb, id, &opts, taken, |event| {
                        said(Ran::Event(Box::new(event)))
                    }))
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            said(Ran::Done(result));
        });
        Run { commands, rx, open: HashSet::new(), hosting: Some(hosting) }
    }

    fn stop(&mut self) {
        if let Some(run) = &self.run {
            let _ = run.commands.send(Command::Stop);
        }
    }

    fn send_now(&mut self) {
        if let Some(run) = &self.run {
            let _ = run.commands.send(Command::SendNow);
        }
    }

    fn unsend(&mut self, turn: Uuid) {
        if let Some(run) = &self.run {
            let _ = run.commands.send(Command::Unsend(turn));
        }
    }

    fn stop_task(&mut self, task: &str) {
        if let Some(run) = &self.run {
            let _ = run.commands.send(Command::StopTask(task.to_string()));
        }
    }

    pub fn working(&self) -> bool {
        let running = |task: &TaskView| task.status == TaskStatus::Running;
        self.run
            .as_ref()
            .is_some_and(|run| !run.open.is_empty() || self.tasks.iter().any(running))
    }

    pub fn shut_down(&mut self) -> Option<JoinHandle<()>> {
        let run = self.run.as_mut()?;
        let _ = run.commands.send(Command::Close);
        run.hosting.take()
    }

    /// Begins a thread from this one's record, for continuing it on this device.
    fn fork(&mut self) {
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

    pub fn background(&mut self) {
        if self.pump() {
            self.threads.lock().unwrap().mark_unseen(self.id);
        }
    }

    fn pump(&mut self) -> bool {
        let Some(run) = &mut self.run else { return false };
        let mut finished = false;
        let mut lines = Vec::new();
        let mut done = None;
        loop {
            let next = match self.backlog.pop_front() {
                Some(ran) => Ok(ran),
                None => run.rx.try_recv(),
            };
            match next {
                Ok(Ran::Event(event)) => match *event {
                    Event::Line(line) => {
                        match &line.body {
                            Body::Start { turn, from, .. } => {
                                run.open.insert(*turn);
                                if from.is_none() && !self.sending.is_empty() {
                                    self.sending.remove(0);
                                }
                            }
                            Body::End { turn, .. } => {
                                run.open.remove(turn);
                                finished |= run.open.is_empty();
                                if self.writing.as_ref().is_some_and(|w| w.turn == *turn) {
                                    self.writing = None;
                                }
                            }
                            _ => {}
                        }
                        if self.writing.as_ref().is_some_and(|writing| writing.done) {
                            self.writing = None;
                        }
                        lines.push(line);
                    }
                    Event::Writing(writing) => self.writing = Some(writing),
                    Event::Process(_) => {}
                },
                Ok(Ran::Done(result)) => {
                    done = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err("The session stopped without saying why.".into()));
                    break;
                }
            }
        }
        self.take(lines);
        if let Some(result) = done {
            self.run = None;
            self.writing = None;
            if let Err(err) = result {
                self.error = Some(err);
                finished = true;
            }
            let unsent: Vec<String> = self.sending.drain(..).map(|row| row.view.prompt).collect();
            if !unsent.is_empty() && self.draft().is_empty() {
                self.write(&unsent.join("\n\n"));
            }
            self.recover();
        }
        finished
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
        let taken = view.delivered.is_some() || view.from_task;
        let mine = self
            .run
            .as_ref()
            .is_some_and(|run| run.open.contains(&view.id));
        match (mine, taken) {
            (true, true) => State::Running,
            (true, false) => State::Sent,
            (false, _) if here && self.recovering.is_none() => State::Quiet,
            (false, _) if now - view.last_activity > QUIET_MS => State::Quiet,
            (false, true) => State::Running,
            (false, false) => State::Sent,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Host {
    /// No session yet: whoever sends first begins it.
    Nobody,
    Here,
    Elsewhere {
        by: String,
        device: String,
    },
}

fn message(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let body = text.trim_end();
    let lead = body.len() - body.trim_start().len();
    let from = body[..lead].rfind('\n').map_or(0, |at| at + 1);
    body[from..].to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Sending,
    Sent,
    Running,
    /// Never ended, and nothing is heard from it.
    Quiet,
    Ended(Outcome),
}

pub fn settle(hosting: Vec<JoinHandle<()>>, within: Duration) {
    let until = Instant::now() + within;
    while hosting.iter().any(|hosting| !hosting.is_finished()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        if let Some(run) = self.run.take() {
            let backlog = std::mem::take(&mut self.backlog);
            self.threads.lock().unwrap().park(self.id, run, backlog);
        }
    }
}
