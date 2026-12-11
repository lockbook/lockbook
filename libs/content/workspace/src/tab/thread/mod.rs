//! A thread: one Claude Code session, kept as a document others can follow. Its messages run on
//! the device that began it; on any other, the tab reads it and offers a fork to continue from.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use egui::{Id, Rect};
use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Buffer, Checkout, Item, Line, Outcome, TaskStatus};
use lb_thread::render::{self, TaskView, TurnView};
use lb_thread::{Command, Event, Options, Writing};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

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
    tasks: Vec<TaskView>,
    facts: Facts,
    composer: MdEdit,
    prefs: ThreadPrefs,
    run: Option<Run>,
    process: Option<u32>,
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

#[derive(Default)]
struct Facts {
    checkout: Option<Checkout>,
    first: Option<i64>,
    last: Option<i64>,
    calls: usize,
    subagents: usize,
    lines: usize,
}

impl Facts {
    fn of(buffer: &Buffer) -> Self {
        let mut facts = Self { lines: buffer.len(), ..Self::default() };
        for line in buffer.lines() {
            facts.first.get_or_insert(line.ts);
            facts.last = Some(line.ts);
            match &line.body {
                Body::Start { checkout: Some(checkout), .. } => {
                    facts.checkout = Some(checkout.clone())
                }
                Body::Item { item: Item::Call { .. }, .. } => facts.calls += 1,
                Body::Item { item: Item::Subagent { .. }, .. } => facts.subagents += 1,
                _ => {}
            }
        }
        facts
    }
}

struct Run {
    commands: UnboundedSender<Command>,
    rx: Receiver<Ran>,
    open: HashSet<Uuid>,
    hosting: Option<JoinHandle<()>>,
}

enum Ran {
    Event(Box<Event>),
    Done(Result<(), String>),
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
            tasks: Vec::new(),
            facts: Facts::default(),
            composer,
            prefs: res.persistence.get_thread_prefs(id),
            run: None,
            process: None,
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
        self.tasks = render::tasks(&self.buffer);
        self.facts = Facts::of(&self.buffer);
    }

    fn send(&mut self, text: String) {
        self.error = None;
        let Some(dir) = self.dir() else {
            self.error = Some("Choose a folder for turns to run in.".into());
            return;
        };
        let command = Command::Send {
            prompt: text,
            model: self.prefs.model.clone(),
            effort: self.prefs.effort.clone(),
            permission_mode: self.prefs.permission.clone(),
        };
        let sent = match &self.run {
            Some(run) => run.commands.send(command.clone()).is_ok(),
            None => false,
        };
        if !sent {
            let run = self.begin(dir);
            let _ = run.commands.send(command);
            self.run = Some(run);
        }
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

    pub fn info_open(&self) -> bool {
        !self.embedded && self.persistence.get_sidecar_open()
    }

    pub fn toggle_info(&mut self) {
        let open = self.persistence.get_sidecar_open();
        self.persistence.set_sidecar_open(!open);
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

    fn pump(&mut self) {
        let Some(run) = &mut self.run else { return };
        let mut lines = Vec::new();
        let mut done = None;
        loop {
            match run.rx.try_recv() {
                Ok(Ran::Event(event)) => match *event {
                    Event::Line(line) => {
                        match &line.body {
                            Body::Start { turn, .. } => {
                                run.open.insert(*turn);
                            }
                            Body::End { turn, .. } => {
                                run.open.remove(turn);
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
                    Event::Process(pid) => self.process = pid,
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
            self.process = None;
            self.writing = None;
            if let Err(err) = result {
                self.error = Some(err);
            }
            self.recover();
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

#[derive(Clone, Copy, PartialEq)]
enum State {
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
        // a closed tab's session would run on unseen
        if let Some(run) = &self.run {
            let _ = run.commands.send(Command::Close);
        }
    }
}
