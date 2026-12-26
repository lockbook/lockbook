//! A thread: an agent's session, kept as a document others can follow. Claude Code's messages run
//! on the device that began it; on any other, the tab reads it and offers a fork to continue from.
//! Lockbook's own agent runs wherever a message is sent from.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use egui::{Id, Pos2, Rect};
use lb_chat::{ModelInfo, Provider};
use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Buffer, Control, Line, Outcome, TaskStatus};
use lb_thread::remote::{self, Asking};
use lb_thread::render::{self, TaskView, TurnView};
use lb_thread::{
    Account, Answer, Approval, Command, Event, Fetch, Harness, Me, Method, Model, Options, Signing,
    Writing,
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::file_cache::FileCache;
use crate::resolvers::FileCacheLinkResolver;
use crate::resolvers::image_embed::ImageEmbedResolver;
use crate::tab::TabResources;
use crate::tab::markdown_editor::{MdEdit, MdLabel, MdRender};
use crate::widgets::image_cache::ImageCache;
use crate::workspace::{ThreadPrefs, WsPersistentStore};

pub mod supervisor;
#[cfg(test)]
mod tests;
mod tools;
mod view;

use supervisor::{Supervisor, Threads};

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
    codex: PathBuf,
    antigravity: PathBuf,
    sessions: Option<PathBuf>,
    models: Vec<ModelInfo>,
    codex_models: Vec<Model>,
    listing: Option<Receiver<Vec<Model>>>,
    listed: bool,
    antigravity_models: Vec<Model>,
    agy_listing: Option<Receiver<Vec<Model>>>,
    agy_listed: bool,
    downloading: Option<Downloading>,
    claude_models: Vec<Model>,
    claude_listing: Option<Receiver<Vec<Model>>>,
    claude_listed: Option<PathBuf>,
    newer: Option<String>,
    newer_asking: Option<Receiver<Option<String>>>,
    newer_asked: Option<(PathBuf, Instant)>,
    updating: Option<Updating>,
    updated: Option<String>,
    account: Option<(Harness, Signed)>,
    rechecking: Option<Receiver<Result<Account, String>>>,
    focused: bool,
    keyless: bool,
    keyed: bool,
    keying: bool,
    asked: bool,
    offering: Option<Receiver<Offered>>,
    chatgpt: bool,
    chatgpt_signing: Option<ChatGptSigning>,
    chatgpt_leaving: Option<Receiver<Result<(), String>>>,
    adopting: bool,

    buffer: Buffer,
    v3: bool,
    local_session: bool,
    remote_prefs: Option<ThreadPrefs>,
    last_settings: Option<Uuid>,
    published: Option<Control>,
    away: bool,
    pending_approvals: Vec<Approval>,
    outbox: Option<Outbox>,
    queued: HashSet<Uuid>,
    rows: Vec<Row>,
    tasks: Vec<TaskView>,
    asking: Option<(Uuid, Asking)>,
    approval_code: MdLabel,
    last_approval: Option<Approval>,
    // TEMP: /note preview approvals
    preview_approvals: Vec<Approval>,
    pub composer: MdEdit,
    text_rect: Rect,
    reported: (egui::Id, usize, u64),
    editing: Option<InlineEdit>,
    sending: Vec<Row>,
    recalled: Option<usize>,
    jump: bool,
    seek: Option<(Uuid, u64)>,
    detent: Option<f32>,
    bookmarks: Vec<Uuid>,
    prefs: ThreadPrefs,
    run: Option<Run>,
    threads: Threads,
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

struct Outbox {
    tx: UnboundedSender<Control>,
    rx: Receiver<(bool, Result<Line, String>)>,
}

struct InlineEdit {
    turn: Uuid,
    field: MdEdit,
    rect: Rect,
}

struct Row {
    view: TurnView,
    posting: bool,
    prompt: MdLabel,
    answer: MdEdit,
    shots: HashMap<String, MdLabel>,
    fold: Fold,
    opened: HashSet<String>,
    area: Rect,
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
    heard: Vec<Ran>,
    // A parked run can still be waiting for an answer when its tab reopens.
    approvals: Vec<Approval>,
    done: bool,
}

pub(crate) enum Ran {
    Event(Box<Event>),
    Done(Result<(), String>),
}

impl Run {
    fn start(
        lb: lb_rs::blocking::Lb, id: Uuid, ctx: egui::Context, device: String,
        persistence: WsPersistentStore, options: impl FnOnce() -> Option<Options> + Send + 'static,
    ) -> Self {
        let (tx, rx) = channel();
        let (commands, taken) = unbounded_channel();
        let hosting = std::thread::spawn(move || {
            let said = |ran: Ran| {
                let _ = tx.send(ran);
                ctx.request_repaint();
            };
            let on_event = |event| said(Ran::Event(Box::new(event)));
            let tools = tools::ThreadTools::new(lb.clone(), id);
            let result = match options() {
                None => lb_chat::host(&lb, id, &device, Box::new(tools), taken, on_event),
                Some(mut opts) => {
                    opts.device = device;
                    let harness = opts.harness;
                    opts.remote = Some(remote::Permissions::new(move || {
                        persistence.thread_permission(id, Agent::Runs(harness).pref())
                    }));
                    opts.serve = Some(tools.into_serve());
                    block_on(lb_thread::host(lb.async_lb(), id, &opts, taken, on_event))
                }
            };
            said(Ran::Done(result));
            Supervisor::finished();
        });
        Self {
            commands,
            rx,
            open: HashSet::new(),
            hosting: Some(hosting),
            heard: Vec::new(),
            approvals: Vec::new(),
            done: false,
        }
    }

    fn listen(&mut self) -> bool {
        let writing =
            |ran: &Ran| matches!(ran, Ran::Event(event) if matches!(**event, Event::Writing(_)));
        let mut finished = false;
        while !self.done {
            let ran = match self.rx.try_recv() {
                Ok(ran) => ran,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    Ran::Done(Err("The session stopped without saying why.".into()))
                }
            };
            if writing(&ran) {
                self.heard.retain(|earlier| !writing(earlier));
            }
            finished |= match &ran {
                Ran::Event(event) => match &**event {
                    Event::Line(Line { body: Body::Start { turn, .. }, .. }) => {
                        self.open.insert(*turn);
                        false
                    }
                    Event::Line(Line { body: Body::End { turn, .. }, .. }) => {
                        self.open.remove(turn);
                        self.open.is_empty()
                    }
                    _ => false,
                },
                Ran::Done(result) => {
                    self.done = true;
                    result.is_err()
                }
            };
            self.heard.push(ran);
        }
        finished
    }
}

fn block_on<T>(work: impl Future<Output = Result<T, lb_thread::Error>>) -> Result<T, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let done = runtime.map_err(|err| err.to_string())?.block_on(work);
    done.map_err(|err| err.to_string())
}

fn spawn<T: Send + 'static>(
    ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    rx
}

struct Downloading {
    harness: Harness,
    fetch: Arc<Mutex<Fetch>>,
    done: Option<Receiver<Result<PathBuf, String>>>,
}

struct Updating {
    fetch: Arc<Mutex<Fetch>>,
    done: Option<Receiver<Result<String, String>>>,
}

const NEWER_EVERY: Duration = Duration::from_secs(60 * 60);

enum Signed {
    Checking(Option<Receiver<Result<Account, String>>>),
    In,
    Out(Vec<Method>),
    Keying(Method, Vec<Method>),
    Signing(Box<SigningIn>),
    Terminal(String),
}

#[derive(Clone)]
enum Way {
    With(Method),
    Terminal { open: bool },
}

struct SigningIn {
    method: Method,
    now: Arc<Mutex<Signing>>,
    opened: bool,
    stop: Arc<AtomicBool>,
    codes: Sender<String>,
    done: Option<Receiver<Result<(), String>>>,
}

impl SigningIn {
    fn now(&self) -> Signing {
        self.now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

fn arrived<T>(waiting: &mut Option<Receiver<T>>) -> Option<T> {
    let got = waiting.as_ref()?.try_recv();
    if !matches!(got, Err(TryRecvError::Empty)) {
        *waiting = None;
    }
    got.ok()
}

fn wire(
    renderer: &mut MdRender, files: &Arc<RwLock<FileCache>>, images: &ImageCache, id: Uuid,
    cap: f32,
) {
    renderer.files = Arc::clone(files);
    renderer.link_resolver = Box::new(FileCacheLinkResolver::new(Arc::clone(files), id));
    renderer.embeds = Box::new(ImageEmbedResolver::new(images.clone(), id));
    renderer.image_cap = Some(cap);
}

const COMPOSER_TEXT_SIZE: f32 = 15.0;

type Offered = (Option<Vec<ModelInfo>>, bool, bool, Option<String>);

struct ChatGptSigning {
    link: Receiver<String>,
    stop: Arc<AtomicBool>,
    done: Option<Receiver<Result<bool, String>>>,
}

impl Drop for ChatGptSigning {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Thread {
    pub fn new(bytes: &[u8], id: Uuid, res: &TabResources, embedded: bool) -> Self {
        let mut composer = MdEdit::empty(res.ctx.clone());
        composer.renderer.layout.row_height = COMPOSER_TEXT_SIZE;
        wire(&mut composer.renderer, &res.files, &res.images, id, COMPOSER_IMAGE);
        composer.file_id = id;

        let threads = Supervisor::of(&res.ctx);
        let run = (!embedded)
            .then(|| threads.lock().unwrap().claim(id))
            .flatten();
        let mut thread = Self {
            id,
            salt: Id::unique(id),
            embedded,
            initialized: false,
            user_scrolled: false,
            ctx: res.ctx.clone(),
            core: res.core.clone(),
            files: Arc::clone(&res.files),
            images: res.images.clone(),
            persistence: res.persistence.clone(),
            me: res.account.username.clone(),
            device: match cfg!(any(target_os = "ios", target_os = "android")) {
                true => res.persistence.clone().get_device(),
                false => lb_thread::device_name(),
            },
            claude: lb_thread::find_claude(),
            codex: lb_thread::find_codex(),
            antigravity: lb_thread::find_antigravity(),
            sessions: None,
            models: Vec::new(),
            codex_models: Vec::new(),
            listing: None,
            listed: false,
            antigravity_models: Vec::new(),
            agy_listing: None,
            agy_listed: false,
            downloading: None,
            claude_models: Vec::new(),
            claude_listing: None,
            claude_listed: None,
            newer: None,
            newer_asking: None,
            newer_asked: None,
            updating: None,
            updated: None,
            account: None,
            rechecking: None,
            focused: true,
            keyless: false,
            keyed: false,
            keying: false,
            asked: false,
            offering: None,
            chatgpt: false,
            chatgpt_signing: None,
            chatgpt_leaving: None,
            adopting: false,
            buffer: Buffer::new(bytes),
            v3: !embedded && res.core.is_own_v3_thread(id).unwrap_or(false),
            local_session: false,
            remote_prefs: None,
            last_settings: None,
            published: None,
            away: false,
            pending_approvals: Vec::new(),
            outbox: None,
            queued: HashSet::new(),
            rows: Vec::new(),
            tasks: Vec::new(),
            asking: None,
            approval_code: MdLabel::new(res.ctx.clone()),
            last_approval: None,
            // TEMP: /note preview approvals
            preview_approvals: Vec::new(),
            composer,
            text_rect: Rect::NOTHING,
            reported: (Id::NULL, 0, 0),
            editing: None,
            sending: Vec::new(),
            recalled: None,
            jump: false,
            seek: None,
            detent: None,
            bookmarks: res.persistence.get_thread_bookmarks(id),
            prefs: res.persistence.get_thread_prefs(id),
            run,
            threads,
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
        if self.v3 {
            let was_local = self.local_session;
            if !was_local {
                self.local_session = remote::local(
                    &self.core.async_lb().config.writeable_path,
                    self.id,
                    &self.buffer,
                );
            }
            self.pending_approvals = remote::approvals(&self.buffer);
            if matches!(self.host(), Host::Remote(_)) {
                self.receive_settings();
            } else if self.local_session {
                self.remote_prefs = None;
                self.adopt_settings();
                if !was_local {
                    self.publish_settings();
                }
            }
            self.queued.clear();
            for line in remote::queued(&self.buffer) {
                let Body::Control { action: Control::Send { prompt, model, effort, .. } } =
                    &line.body
                else {
                    continue;
                };
                let view = TurnView {
                    id: line.id,
                    by: line.by.clone(),
                    device: line.device.clone(),
                    prompt: prompt.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                    started: line.ts,
                    last_activity: line.ts,
                    ..Default::default()
                };
                let row = rows.remove(&line.id).unwrap_or_else(|| self.row(view));
                self.queued.insert(line.id);
                self.rows.push(row);
            }
        }
        self.tasks = render::tasks(&self.buffer);
        self.asking = remote::requested(&self.buffer, &self.me).filter(|_| self.queued.is_empty());
    }

    fn answer(&mut self, allow: bool) {
        let Some((id, asking)) = self.asking.take() else { return };
        let grant = (allow && (self.remote() || self.local_session)).then_some(id);
        if allow && grant.is_none() {
            let grant = Command::Grant { path: asking.path.clone(), write: asking.write };
            let told = |run: &Run| run.commands.send(grant.clone()).is_ok();
            if !self.run.as_ref().is_some_and(told) {
                let run = self.begin();
                told(&run);
                self.run = Some(run);
            }
        }
        let text = match allow {
            true => format!("Go ahead: you can {}.", asking.asks()),
            false => format!("No: leave {} alone.", asking.path),
        };
        self.send_message(text, None, grant);
    }

    fn label(&self, image: f32) -> MdLabel {
        let mut label = MdLabel::new(self.ctx.clone());
        wire(&mut label.renderer, &self.files, &self.images, self.id, image);
        label
    }

    fn reader(&self) -> MdEdit {
        let mut reader = MdEdit::empty(self.ctx.clone());
        reader.renderer.readonly = true;
        wire(&mut reader.renderer, &self.files, &self.images, self.id, ANSWER_IMAGE);
        reader.file_id = self.id;
        reader
    }

    fn row(&self, view: TurnView) -> Row {
        Row {
            view,
            posting: false,
            prompt: self.label(PROMPT_IMAGE),
            answer: self.reader(),
            shots: HashMap::new(),
            fold: Fold::default(),
            opened: HashSet::new(),
            area: Rect::NOTHING,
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
        self.send_message(text, None, None);
    }

    fn send_message(&mut self, text: String, replaced: Option<Uuid>, grant: Option<Uuid>) {
        // TEMP: /note preview commands
        if self.try_note_preview(&text) {
            return;
        }
        self.error = None;
        self.updated = None;
        if !self.lockbook() {
            if self.prefs.dir.is_none() && self.buffer.session().is_none() {
                if let Some(dir) = scratch_dir_path() {
                    let _ = std::fs::create_dir_all(&dir);
                }
            }
            if self.dir().is_none() {
                self.error = Some("Choose a folder for turns to run in.".into());
                return;
            }
        }
        let prefs = self.settings();
        let own = self.models.first().filter(|_| self.lockbook());
        let model = prefs.model.clone().or(own.map(|own| own.id.clone()));
        let now = chrono::Local::now().timestamp_millis();
        let mut echo = self.row(TurnView {
            id: Uuid::new_v4(),
            by: self.me.clone(),
            device: self.device.clone(),
            prompt: text.clone(),
            started: now,
            last_activity: now,
            effort: prefs.effort.clone(),
            permission: prefs.permission.clone(),
            ..Default::default()
        });
        self.recalled = None;
        self.jump = true;
        if self.v3 && !self.lockbook() && !self.remote() {
            self.persistence.set_thread_prefs(self.id, &prefs);
        }
        let target = match self.host() {
            Host::Remote(session) => Some(session),
            Host::Here if self.local_session => self.buffer.session().map(|s| s.id),
            _ => None,
        };
        echo.posting = target.is_some();
        self.sending.push(echo);
        if let Some(session) = target {
            if self.local_session && self.run.is_none() && !Supervisor::busy(self.id) {
                self.run = Some(self.begin());
            }
            self.post(Control::Send {
                session,
                prompt: text,
                model: prefs.model,
                effort: prefs.effort,
                service_tier: prefs.service_tier,
                replace: replaced,
                grant,
            });
            return;
        }
        let command = Command::Send {
            prompt: text,
            model,
            effort: prefs.effort,
            service_tier: prefs.service_tier,
            permission_mode: prefs.permission,
        };
        let commands: Vec<Command> = replaced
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
            let run = self.begin();
            all(&run);
            self.run = Some(run);
        }
    }

    fn can_edit_messages(&self, now: i64) -> bool {
        self.sending.is_empty()
            && !matches!(self.host(), Host::Elsewhere { .. })
            && self
                .rows
                .iter()
                .all(|row| matches!(self.state(&row.view, now), State::Ended(_)))
    }

    fn edit(&mut self, turn: Uuid) {
        let Some(row) = self.rows.iter().find(|row| row.view.id == turn) else { return };
        let mut field = MdEdit::empty(self.ctx.clone());
        field.renderer.layout.row_height = COMPOSER_TEXT_SIZE;
        field.renderer.spell_check = self.composer.renderer.spell_check;
        wire(&mut field.renderer, &self.files, &self.images, self.id, PROMPT_IMAGE);
        field.file_id = self.id;
        field.set_text(&row.view.prompt);
        let end = field.renderer.buffer.current.segs.last_cursor_position();
        field.renderer.buffer.current.selection = (end, end);
        self.editing = Some(InlineEdit { turn, field, rect: Rect::NOTHING });
        self.ctx
            .memory_mut(|m| m.request_focus(self.salt.with(turn).with("edit_prompt")));
    }

    fn save_edit(&mut self) {
        let Some(edit) = self.editing.as_ref() else { return };
        if !self.can_edit_messages(chrono::Local::now().timestamp_millis()) {
            return;
        }
        let text = message(&edit.field.renderer.buffer.current.text);
        if text.trim().is_empty() {
            return;
        }
        let turn = edit.turn;
        let Some(row) = self.rows.iter().find(|row| row.view.id == turn) else {
            self.keep();
            return;
        };
        let changed = text != row.view.prompt;
        self.keep();
        if changed {
            self.send_message(text, Some(turn), None);
        }
    }

    fn keep(&mut self) {
        if let Some(edit) = self.editing.take() {
            let editor = self.salt.with(edit.turn).with("edit_prompt");
            self.ctx.memory_mut(|m| {
                if m.has_focus(editor) {
                    m.request_focus(self.salt.with("thread_composer"));
                }
            });
        }
    }

    fn recover(&mut self) {
        if self.remote() {
            return;
        }
        let me = Me { by: self.me.clone(), device: self.device.clone() };
        let lost = lb_thread::lost(&self.buffer, &me);
        if lost.is_empty() || self.embedded || self.run.is_some() || self.recovering.is_some() {
            return;
        }
        let (lb, id) = (self.core.async_lb().clone(), self.id);
        let recover = move || block_on(lb_thread::recover(&lb, id, &me.device)).unwrap_or_default();
        self.recovering = Some(spawn(&self.ctx, recover));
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

    fn agent(&self) -> Agent {
        if let Some(session) = self.buffer.session() {
            return Agent::named(session.harness).unwrap_or(Agent::Runs(Harness::ClaudeCode));
        }
        let chosen = match self.prefs.harness.as_deref() {
            None => Some(Agent::Runs(Harness::ClaudeCode)),
            Some(harness) => Agent::named(harness),
        };
        let here = |agent: &Agent| match agent {
            Agent::Lockbook => true,
            Agent::Runs(harness) => self.installed(*harness),
        };
        let first = || Harness::ALL.into_iter().map(Agent::Runs).find(here);
        chosen
            .filter(here)
            .or_else(first)
            .unwrap_or(Agent::Lockbook)
    }

    fn installed(&self, harness: Harness) -> bool {
        match harness {
            Harness::ClaudeCode => self.claude.is_file(),
            Harness::Codex => self.codex.is_file(),
            Harness::Antigravity => self.antigravity.is_file(),
        }
    }

    fn lockbook(&self) -> bool {
        self.agent() == Agent::Lockbook
    }

    fn codex_model(&self, id: Option<&str>) -> Option<&Model> {
        self.codex_models
            .iter()
            .find(|m| id.map_or(m.default, |id| m.id == id))
    }

    fn antigravity_model(&self, id: Option<&str>) -> Option<&Model> {
        self.antigravity_models
            .iter()
            .find(|m| id.map_or(m.default, |id| m.id == id))
    }

    fn harness_model(&self, harness: Harness, id: Option<&str>) -> Option<&Model> {
        match harness {
            Harness::Codex => self.codex_model(id),
            Harness::Antigravity => self.antigravity_model(id),
            Harness::ClaudeCode => None,
        }
    }

    // A saved speed may no longer be available after changing models or accounts.
    fn check_speed(&self, prefs: &mut ThreadPrefs) {
        let Some(tier) = &prefs.service_tier else { return };
        let supported = |m: &Model| {
            !m.service_tiers.is_empty()
                && (tier == "default" || m.service_tiers.iter().any(|t| t.id == *tier))
        };
        let loading = !self.listed || self.listing.is_some();
        let model = self.codex_model(prefs.model.as_deref());
        if prefs.harness.as_deref() != Some(Harness::Codex.id())
            || (!loading && !model.is_some_and(supported))
        {
            prefs.service_tier = None;
        }
    }

    fn publish_settings(&mut self) {
        if !self.local_session {
            return;
        }
        let listed = match self.agent() {
            Agent::Runs(Harness::Codex) => &self.codex_models,
            Agent::Runs(Harness::Antigravity) => &self.antigravity_models,
            Agent::Runs(Harness::ClaudeCode) => &self.claude_models,
            Agent::Lockbook => return,
        };
        let models = match &self.published {
            Some(Control::Settings { models, .. }) if listed.is_empty() => models.clone(),
            _ => listed.clone(),
        };
        let prefs = self.settings();
        let action = Control::Settings {
            models,
            model: prefs.model,
            effort: prefs.effort,
            permission: prefs.permission,
            service_tier: prefs.service_tier,
        };
        if self.published.as_ref() != Some(&action) {
            self.published = Some(action.clone());
            self.post(action);
        }
    }

    fn adopt_settings(&mut self) {
        let Some(Line { id, body: Body::Control { action }, .. }) = remote::settings(&self.buffer)
        else {
            return;
        };
        if self.last_settings.replace(*id) == Some(*id) {
            return;
        }
        let Control::Settings { model, effort, permission, service_tier, .. } = action else {
            return;
        };
        self.prefs = ThreadPrefs {
            model: model.clone(),
            effort: effort.clone(),
            permission: permission.clone(),
            service_tier: service_tier.clone(),
            ..self.settings()
        };
        self.published = Some(action.clone());
    }

    fn receive_settings(&mut self) {
        let latest = remote::settings(&self.buffer);
        let id = latest.map(|l| l.id);
        if self.remote_prefs.is_some() && self.last_settings == id {
            return;
        }
        self.last_settings = id;
        let mut prefs =
            ThreadPrefs { harness: self.agent().pref(), dir: self.dir(), ..Default::default() };
        if let Some(Line {
            body:
                Body::Control {
                    action: Control::Settings { models, model, effort, permission, service_tier },
                },
            ..
        }) = latest
        {
            prefs.model.clone_from(model);
            prefs.effort.clone_from(effort);
            prefs.service_tier.clone_from(service_tier);
            prefs.permission.clone_from(permission);
            match self.agent() {
                Agent::Runs(Harness::Codex) => {
                    self.codex_models.clone_from(models);
                    self.listed = true;
                }
                Agent::Runs(Harness::Antigravity) => self.antigravity_models.clone_from(models),
                Agent::Runs(Harness::ClaudeCode) => self.claude_models.clone_from(models),
                Agent::Lockbook => {}
            }
        } else if let Some(last) = self
            .buffer
            .turns()
            .into_iter()
            .rev()
            .find(|t| t.from.is_none())
        {
            prefs.model = last.model.map(str::to_string);
            prefs.effort = last.effort.map(str::to_string);
            prefs.permission = last.permission.map(str::to_string);
        }
        let mut choice = None;
        for line in self.buffer.lines() {
            match &line.body {
                Body::Control { action: Control::Settings { .. } } => choice = None,
                Body::Control { action: Control::Send { model, effort, service_tier, .. } }
                    if line.device == self.device =>
                {
                    choice = Some((model, effort, service_tier))
                }
                _ => {}
            }
        }
        if let Some((model, effort, service_tier)) = choice {
            prefs.model.clone_from(model);
            prefs.effort.clone_from(effort);
            prefs.service_tier.clone_from(service_tier);
        }
        self.remote_prefs = Some(prefs);
    }

    fn settings(&self) -> ThreadPrefs {
        if let Some(prefs) = &self.remote_prefs {
            return prefs.clone();
        }
        let harness = self.agent().pref();
        if harness != self.prefs.harness {
            return ThreadPrefs { harness, dir: self.prefs.dir.clone(), ..Default::default() };
        }
        let mut prefs = self.prefs.clone();
        self.check_speed(&mut prefs);
        prefs
    }

    pub fn kick_config_load(&mut self) {
        self.asked = false;
    }

    fn offer(&mut self, key: Option<String>) {
        let (lb, adopting) = (self.core.clone(), self.adopting);
        let offer = move || {
            let kept = key.map(|key| Provider::keep_key(&lb, &key));
            let keyed = Provider::keyed(&lb).is_some();
            let error = match (kept, keyed) {
                (Some(Err(err)), _) => Some(err),
                (Some(Ok(())), false) => Some("Anthropic didn't accept that key.".to_string()),
                _ => None,
            };
            let offered = Provider::offered(&lb);
            let trouble = adopting.then(|| lb_chat::chatgpt::unlisted(&lb));
            (offered, keyed, lb_chat::chatgpt::signed_in(&lb), error.or(trouble.flatten()))
        };
        self.offering = Some(spawn(&self.ctx, offer));
    }

    fn continue_with_chatgpt(&mut self) {
        self.error = None;
        let (lb, ctx) = (self.core.clone(), self.ctx.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let halt = stop.clone();
        let (links, link) = channel();
        let done = spawn(&self.ctx, move || {
            lb_chat::chatgpt::sign_in(&lb, &halt, |url| {
                let _ = links.send(url);
                ctx.request_repaint();
            })
        });
        self.chatgpt_signing = Some(ChatGptSigning { link, stop, done: Some(done) });
    }

    fn leave_chatgpt(&mut self) {
        let lb = self.core.clone();
        self.chatgpt_signing = None;
        self.chatgpt_leaving = Some(spawn(&self.ctx, move || lb_chat::chatgpt::sign_out(&lb)));
        let prefs = self.settings();
        if prefs.model.as_deref().is_some_and(lb_chat::chatgpt::is) {
            self.set_prefs(ThreadPrefs { model: None, effort: None, ..prefs });
        }
    }

    fn poll_chatgpt(&mut self) {
        if let Some(left) = arrived(&mut self.chatgpt_leaving) {
            self.error = left.err().or(self.error.take());
            self.offer(None);
        }
        let Some(signing) = &mut self.chatgpt_signing else { return };
        if let Ok(url) = signing.link.try_recv() {
            self.ctx.open_url(egui::OpenUrl { url, new_tab: true });
        }
        let done = arrived(&mut signing.done);
        if signing.done.is_none() {
            self.chatgpt_signing = None;
        }
        match done {
            Some(Ok(true)) => {
                self.adopting = true;
                self.offer(None);
            }
            Some(Err(err)) => self.error = Some(err),
            Some(Ok(false)) | None => {}
        }
    }

    fn poll_offer(&mut self) {
        if self.remote() {
            return;
        }
        let free = self.lockbook() && self.offering.is_none();
        if free && !std::mem::replace(&mut self.asked, true) {
            self.offer(None);
        }
        if let Some((offered, keyed, chatgpt, error)) = arrived(&mut self.offering) {
            self.keyless = offered.is_none();
            self.keyed = keyed;
            self.chatgpt = chatgpt;
            self.keying &= !keyed && !self.keyless;
            self.models = offered.unwrap_or_default();
            self.error = error.or(self.error.take());
            let plan = self.models.iter().find(|m| lb_chat::chatgpt::is(&m.id));
            let plan = plan.map(|m| m.id.clone());
            if let (true, Some(model)) = (std::mem::take(&mut self.adopting), plan) {
                self.keying = false;
                let prefs = self.settings();
                self.set_prefs(ThreadPrefs { model: Some(model), effort: None, ..prefs });
            }
        }
        self.poll_chatgpt();
        let codex = self.agent() == Agent::Runs(Harness::Codex);
        if codex && !std::mem::replace(&mut self.listed, true) {
            let codex = self.codex.clone();
            self.listing = Some(spawn(&self.ctx, move || codex_models(codex)));
        }
        if let Some(listed) = arrived(&mut self.listing) {
            self.codex_models = listed;
            self.publish_settings();
        }
        let agy = self.agent() == Agent::Runs(Harness::Antigravity);
        if agy && !std::mem::replace(&mut self.agy_listed, true) {
            let agy = self.antigravity.clone();
            self.agy_listing = Some(spawn(&self.ctx, move || antigravity_models(agy)));
        }
        if let Some(listed) = arrived(&mut self.agy_listing) {
            self.antigravity_models = listed;
            self.publish_settings();
        }
        self.poll_claude();
        self.poll_download();
        self.poll_update();
        self.poll_account();
    }

    fn cli(&self, harness: Harness) -> PathBuf {
        match harness {
            Harness::ClaudeCode => self.claude.clone(),
            Harness::Codex => self.codex.clone(),
            Harness::Antigravity => self.antigravity.clone(),
        }
    }

    fn ask_account(&self, harness: Harness) -> Receiver<Result<Account, String>> {
        let cli = self.cli(harness);
        spawn(&self.ctx, move || lb_thread::account(harness, &cli).map_err(|err| err.to_string()))
    }

    fn check_account(&mut self, harness: Harness) {
        self.rechecking = None;
        self.account = Some((harness, Signed::Checking(Some(self.ask_account(harness)))));
    }

    fn poll_account(&mut self) {
        let harness = match self.agent() {
            Agent::Runs(harness) if self.installed(harness) => harness,
            _ => {
                self.account = None;
                return;
            }
        };
        if self.account.as_ref().is_none_or(|(had, _)| *had != harness) {
            self.check_account(harness);
        }
        let focused = self.ctx.input(|i| i.focused);
        let returned = focused && !std::mem::replace(&mut self.focused, focused);
        let out = matches!(self.account, Some((_, Signed::Out(_) | Signed::Terminal(_))));
        if returned && out {
            self.rechecking = Some(self.ask_account(harness));
        }
        let signed_in = matches!(arrived(&mut self.rechecking), Some(Ok(Account::In(_))));
        if signed_in && out {
            self.account = Some((harness, Signed::In));
        }
        let Some((_, signed)) = &mut self.account else { return };
        match signed {
            Signed::Checking(asked) => match arrived(asked) {
                Some(Ok(Account::In(_))) | Some(Err(_)) => *signed = Signed::In,
                Some(Ok(Account::Out(methods))) => *signed = Signed::Out(methods),
                None => {}
            },
            Signed::Signing(signing) => {
                if harness == Harness::Codex && !signing.opened {
                    if let Signing::Open(url) = signing.now() {
                        signing.opened = true;
                        self.ctx.open_url(egui::OpenUrl { url, new_tab: true });
                    }
                }
                match arrived(&mut signing.done) {
                    Some(Ok(())) => *signed = Signed::In,
                    Some(Err(err)) => {
                        if !signing.stop.load(Ordering::Relaxed) {
                            let title = harness.title();
                            self.error = Some(format!("Couldn't sign in to {title}: {err}"));
                        }
                        self.check_account(harness);
                    }
                    None => {}
                }
            }
            Signed::In | Signed::Out(_) | Signed::Keying(..) | Signed::Terminal(_) => {}
        }
    }

    fn sign_in(&mut self, method: Method, key: Option<String>) {
        let Some(harness) = self.account.as_ref().map(|(harness, _)| *harness) else { return };
        let (ctx, cli) = (self.ctx.clone(), self.cli(harness));
        self.error = None;
        let Some((_, signed)) = &mut self.account else { return };
        let methods = match signed {
            Signed::Out(methods) | Signed::Keying(_, methods) => std::mem::take(methods),
            _ => return,
        };
        if method.key.is_some() && key.is_none() {
            *signed = Signed::Keying(method, methods);
            return;
        }
        let now = Arc::new(Mutex::new(Signing::Waiting));
        let stop = Arc::new(AtomicBool::new(false));
        let (codes, answers) = channel();
        let (seen, halt, id, waker) = (now.clone(), stop.clone(), method.id.clone(), ctx.clone());
        let done = spawn(&waker, move || {
            let on = |signing| {
                *seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = signing;
                ctx.request_repaint();
            };
            lb_thread::sign_in(harness, &cli, &id, key.as_deref(), &halt, &answers, on)
                .map_err(|err| err.to_string())
        });
        *signed = Signed::Signing(Box::new(SigningIn {
            method,
            now,
            opened: false,
            stop,
            codes,
            done: Some(done),
        }));
    }

    fn sign_in_terminal(&mut self, open: bool) {
        let Some((harness, Signed::Out(_))) = &self.account else { return };
        let harness = *harness;
        let command = lb_thread::terminal(harness, &self.cli(harness));
        self.error = None;
        match open {
            true => {
                let opened = lb_thread::open_terminal(&command);
                self.error = opened
                    .err()
                    .map(|err| format!("Couldn't open a terminal: {err}"));
            }
            false => self.ctx.copy_text(command.clone()),
        }
        self.account = Some((harness, Signed::Terminal(command)));
    }

    fn stop_signing(&mut self) {
        let Some((_, signed)) = &mut self.account else { return };
        match signed {
            Signed::Keying(_, methods) => *signed = Signed::Out(std::mem::take(methods)),
            Signed::Signing(signing) => signing.stop.store(true, Ordering::Relaxed),
            _ => {}
        }
    }

    fn signing_hint(&self) -> Option<String> {
        match &self.account {
            Some((_, Signed::Keying(method, _))) => {
                Some(format!("Paste your {}", method.key.as_deref().unwrap_or("key")))
            }
            Some((_, Signed::Signing(signing))) => match signing.now() {
                Signing::Asks { prompt, .. } => Some(prompt),
                _ => None,
            },
            _ => None,
        }
    }

    fn signing_text(&mut self, text: String) {
        match &self.account {
            Some((_, Signed::Keying(method, _))) => {
                let method = method.clone();
                self.sign_in(method, Some(text));
            }
            Some((_, Signed::Signing(signing))) => {
                let _ = signing.codes.send(text);
            }
            _ => {}
        }
    }

    fn download(&mut self, harness: Harness) {
        if self.downloading.is_some() {
            return;
        }
        let fetch = Arc::new(Mutex::new(Fetch::Asking));
        let (seen, ctx) = (fetch.clone(), self.ctx.clone());
        let done = spawn(&self.ctx, move || {
            let on = |now| {
                *seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
                ctx.request_repaint();
            };
            lb_thread::download(harness, on).map_err(|err| err.to_string())
        });
        self.error = None;
        self.downloading = Some(Downloading { harness, fetch, done: Some(done) });
    }

    fn poll_download(&mut self) {
        let Some(downloading) = &mut self.downloading else { return };
        let Some(done) = arrived(&mut downloading.done) else { return };
        let harness = downloading.harness;
        self.downloading = None;
        match done {
            Ok(at) => match harness {
                Harness::ClaudeCode => self.claude = at,
                Harness::Codex => self.codex = at,
                Harness::Antigravity => {
                    self.antigravity = at;
                    self.agy_listed = false;
                }
            },
            Err(err) => self.error = Some(format!("Couldn't download {}: {err}", harness.title())),
        }
    }

    fn fetching(&self) -> Option<String> {
        let downloading = self.downloading.as_ref()?;
        Some(progress(&downloading.fetch, downloading.harness.title(), "Downloading"))
    }

    fn poll_claude(&mut self) {
        let runs = self.agent() == Agent::Runs(Harness::ClaudeCode);
        let real = runs
            .then(|| std::fs::canonicalize(&self.claude).ok())
            .flatten();
        let Some(real) = real else { return };
        if self.claude_listed.as_ref() != Some(&real) && self.claude_listing.is_none() {
            self.claude_listed = Some(real.clone());
            let claude = self.claude.clone();
            self.claude_listing = Some(spawn(&self.ctx, move || claude_models(claude)));
        }
        if let Some(listed) = arrived(&mut self.claude_listing) {
            self.claude_models = listed;
            self.publish_settings();
        }
        let due = match &self.newer_asked {
            Some((asked, at)) => *asked != real || at.elapsed() > NEWER_EVERY,
            None => true,
        };
        if due && self.newer_asking.is_none() && self.updating.is_none() {
            self.newer_asked = Some((real, Instant::now()));
            let claude = self.claude.clone();
            let newer = move || {
                lb_thread::newer(Harness::ClaudeCode, &claude)
                    .ok()
                    .flatten()
            };
            self.newer_asking = Some(spawn(&self.ctx, newer));
        }
        if let Some(newer) = arrived(&mut self.newer_asking) {
            self.newer = newer;
        }
    }

    fn newer(&self, harness: Harness) -> Option<&str> {
        let runs = harness == Harness::ClaudeCode && self.agent() == Agent::Runs(harness);
        self.newer.as_deref().filter(|_| runs)
    }

    fn update(&mut self) {
        if self.updating.is_some() || self.newer(Harness::ClaudeCode).is_none() {
            return;
        }
        let fetch = Arc::new(Mutex::new(Fetch::Asking));
        let (seen, ctx, claude) = (fetch.clone(), self.ctx.clone(), self.claude.clone());
        let done = spawn(&self.ctx, move || {
            let on = |now| {
                *seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
                ctx.request_repaint();
            };
            lb_thread::update(Harness::ClaudeCode, &claude, on).map_err(|err| err.to_string())
        });
        self.error = None;
        self.updated = None;
        self.updating = Some(Updating { fetch, done: Some(done) });
    }

    fn poll_update(&mut self) {
        let Some(updating) = &mut self.updating else { return };
        let Some(done) = arrived(&mut updating.done) else { return };
        self.updating = None;
        match done {
            Ok(version) => {
                self.newer = None;
                self.updated = Some(format!(
                    "Updated Claude Code to {version}. This thread's next message runs on it."
                ));
            }
            Err(err) => self.error = Some(format!("Couldn't update Claude Code: {err}")),
        }
    }

    fn updating(&self) -> Option<String> {
        let updating = self.updating.as_ref()?;
        Some(progress(&updating.fetch, "Claude Code", "Updating"))
    }

    pub fn composing(&self) -> bool {
        self.text_rect.is_finite()
    }

    pub fn focused_field(&mut self) -> Option<&mut MdEdit> {
        if !self.composing() {
            return None;
        }
        let focused = self.ctx.memory(|m| m.focused());
        if let Some(edit) = &mut self.editing {
            if focused == Some(self.salt.with(edit.turn).with("edit_prompt")) {
                return Some(&mut edit.field);
            }
        }
        Some(&mut self.composer)
    }

    pub fn will_consume_touch(&self, pos: Pos2) -> bool {
        !self.text_rect.contains(pos)
    }

    /// Whose the thread's session is.
    fn host(&self) -> Host {
        match self.buffer.session() {
            None => Host::Nobody,
            Some(_) if self.lockbook() => Host::Here,
            Some(s) if self.v3 && s.by == self.me && Harness::named(s.harness).is_some() => {
                if self.local_session { Host::Here } else { Host::Remote(s.id) }
            }
            Some(s) if s.by == self.me && s.device == self.device => Host::Here,
            Some(s) => Host::Elsewhere { by: s.by.to_string(), device: s.device.to_string() },
        }
    }

    /// The folder turns run in: the session's once it has begun, till then the one chosen.
    fn dir(&self) -> Option<PathBuf> {
        match self.buffer.session() {
            Some(session) => Some(PathBuf::from(session.cwd)),
            None => self
                .prefs
                .dir
                .clone()
                .or_else(|| (!self.lockbook()).then(scratch_dir_path).flatten()),
        }
    }

    fn begin(&self) -> Run {
        let harness = match self.agent() {
            Agent::Runs(harness) => Some(harness),
            Agent::Lockbook => None,
        };
        let target = harness.zip(self.dir());
        let claude = self.claude.clone();
        let codex = self.codex.clone();
        let antigravity = self.antigravity.clone();
        let sessions = self.sessions.clone();

        let device = self
            .buffer
            .session()
            .filter(|_| self.local_session)
            .map_or_else(|| self.device.clone(), |s| s.device.to_string());
        let options = move || {
            target.map(|(harness, dir)| {
                let mut opts = Options::new(dir);
                opts.harness = harness;
                opts.claude = claude;
                opts.codex = codex;
                opts.antigravity = antigravity;
                if let Some(sessions) = sessions {
                    opts.sessions = sessions;
                }
                opts
            })
        };
        let mut supervisor = self.threads.lock().unwrap();
        if self.v3 {
            if let Some(run) = supervisor.claim(self.id) {
                if !run.commands.is_closed() {
                    return run;
                }
            }
        }
        let run = Run::start(
            self.core.clone(),
            self.id,
            self.ctx.clone(),
            device,
            self.persistence.clone(),
            options,
        );
        if self.v3 {
            Supervisor::track(self.id, &run);
        }
        run
    }

    fn post(&mut self, action: Control) {
        let outbox = self.outbox.get_or_insert_with(|| {
            let (tx, mut next) = unbounded_channel::<Control>();
            let (sent, rx) = channel();
            let (lb, id, device, ctx) =
                (self.core.async_lb().clone(), self.id, self.device.clone(), self.ctx.clone());
            self.core.spawn(async move {
                while let Some(action) = next.recv().await {
                    let prompt = matches!(action, Control::Send { .. });
                    let posted = remote::submit(&lb, id, &device, action).await;
                    if let Ok(line) = &posted {
                        let (lb, line) = (lb.clone(), line.clone());
                        tokio::spawn(async move { remote::deliver(&lb, id, &line).await });
                    }
                    let _ = sent.send((prompt, posted.map_err(|err| err.to_string())));
                    ctx.request_repaint();
                }
            });
            Outbox { tx, rx }
        });
        if outbox.tx.send(action).is_err() {
            self.outbox = None;
            self.error = Some("Could not queue the message.".into());
        }
    }

    fn poll_outbox(&mut self) {
        let Some(outbox) = &self.outbox else { return };
        let replies: Vec<_> = outbox.rx.try_iter().collect();
        for (prompt, result) in replies {
            let echo = self
                .sending
                .iter()
                .position(|row| prompt && row.posting)
                .map(|i| self.sending.remove(i));
            match result {
                Ok(line) => self.take(vec![line]),
                Err(err) => {
                    self.error = Some(err);
                    if self.local_session {
                        self.last_settings = None;
                        self.adopt_settings();
                    }
                    if let Some(echo) = echo {
                        let draft = self.draft();
                        let join = if draft.is_empty() { "" } else { "\n\n" };
                        self.write(&format!("{}{join}{draft}", echo.view.prompt));
                    }
                }
            }
        }
    }

    fn tell(&mut self, command: Command) {
        if let Command::Unsend(turn) = command {
            if self.queued.contains(&turn) {
                self.post(Control::Stop { turn });
                return;
            }
        }
        if self.follows() {
            match command {
                Command::Stop => {
                    if let Some(turn) = self.buffer.turns().into_iter().find(|t| t.is_open()) {
                        self.post(Control::Stop { turn: turn.id });
                    }
                }
                Command::StopTask(task) => {
                    if let Some(started) = remote::task_start(&self.buffer, &task) {
                        self.post(Control::StopTask { task, started });
                    }
                }
                _ => {}
            }
        } else if let Some(run) = &self.run {
            let _ = run.commands.send(command);
        }
    }

    fn remote(&self) -> bool {
        self.remote_prefs.is_some()
    }

    fn follows(&self) -> bool {
        self.remote() || self.away
    }

    fn active_turn(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.open.is_empty())
            || (self.follows()
                && self
                    .rows
                    .iter()
                    .any(|r| r.view.ended.is_none() && !self.queued.contains(&r.view.id)))
    }

    fn approvals(&self) -> Vec<Approval> {
        let access = self.asking.as_ref().map(|(id, asking)| Approval {
            id: format!("access-{id}"),
            call: String::new(),
            asks: asking.asks(),
            command: None,
            reason: Some(asking.reason.clone()),
            wider: None,
        });
        let mut all: Vec<Approval> = access.into_iter().collect();
        if self.follows() {
            all.extend(self.pending_approvals.iter().cloned());
        } else if let Some(run) = &self.run {
            all.extend(run.approvals.iter().cloned());
        }
        all.extend(self.preview_approvals.iter().cloned());
        all
    }

    fn approve(&mut self, approval: &str, answer: Answer) {
        let access = self.asking.as_ref().map(|(id, _)| format!("access-{id}"));
        if access.as_deref() == Some(approval) {
            return self.answer(answer.allows());
        }
        if self
            .preview_approvals
            .iter()
            .any(|asked| asked.id == approval)
        {
            self.preview_approvals.retain(|asked| asked.id != approval);
            return;
        }
        if self.follows() {
            self.post(Control::Answer { approval: approval.into(), answer });
            return;
        }
        let Some(run) = &mut self.run else { return };
        run.approvals.retain(|asked| asked.id != approval);
        self.tell(Command::Approve { approval: approval.to_string(), answer });
    }

    // === TEMP: /note preview commands (remove after UI testing) ===
    pub(super) fn try_note_preview(&mut self, raw: &str) -> bool {
        let cmd = raw.trim();
        let Some(arg) = cmd.strip_prefix("/note").map(str::trim) else {
            return false;
        };
        let harness = match self.agent() {
            Agent::Runs(h) => h,
            Agent::Lockbook => Harness::ClaudeCode,
        };
        let now = chrono::Local::now().timestamp_millis();
        let demo_error = || {
            "Couldn't start session: failed to connect to the agent process after 3 retries."
                .to_string()
        };
        let demo_methods = || {
            vec![
                Method {
                    id: "browser".into(),
                    name: "Sign in with browser".into(),
                    detail: "Recommended".into(),
                    key: None,
                },
                Method {
                    id: "api-key".into(),
                    name: "API key".into(),
                    detail: String::new(),
                    key: Some("API key".into()),
                },
            ]
        };
        let demo_asking = || Asking {
            path: "/projects/roadmap/".into(),
            reason: "to compare the Q1 plan against your notes".into(),
            write: true,
        };
        let demo_approval = || Approval {
            id: "preview-approval-1".into(),
            call: "preview-call-1".into(),
            asks: "run `cargo test -p workspace`".into(),
            command: Some("cargo test -p workspace".into()),
            reason: Some("verify UI changes compile and pass".into()),
            wider: Some("run commands in this folder".into()),
        };
        let demo_approval_long = || {
            Approval {
            id: "preview-approval-long".into(),
            call: "preview-call-long".into(),
            asks: "run `bash -c \"set -e\ncargo fmt --check\ncargo clippy -p workspace -- -D warnings\ncargo test -p workspace tab::thread::tests\"`".into(),
            command: Some("set -e\ncargo fmt --check\ncargo clippy -p workspace -- -D warnings\ncargo test -p workspace tab::thread::tests".into()),
            reason: Some("run full CI checks across the workspace before pushing".into()),
            wider: Some("run commands in this folder".into()),
        }
        };
        let demo_task = || TaskView {
            id: "preview-task-1".into(),
            runs: lb_rs::model::thread::TaskKind::Command,
            title: "cargo watch -x test".into(),
            status: TaskStatus::Running,
            summary: None,
            started: now,
            updated: now,
        };

        match arg {
            "error" => self.error = Some(demo_error()),
            "signin" => self.account = Some((harness, Signed::Out(demo_methods()))),
            "signing" => {
                let (codes, _) = channel();
                let signing = SigningIn {
                    method: demo_methods().remove(0),
                    now: Arc::new(Mutex::new(Signing::Code {
                        url: "https://auth.example.com/device".into(),
                        code: "ABCD-1234".into(),
                    })),
                    opened: false,
                    stop: Arc::new(AtomicBool::new(false)),
                    codes,
                    done: None,
                };
                self.account = Some((harness, Signed::Signing(Box::new(signing))));
            }
            "access" => self.asking = Some((Uuid::new_v4(), demo_asking())),
            "approval" => {
                self.preview_approvals
                    .retain(|a| a.id != "preview-approval-1");
                self.preview_approvals.push(demo_approval());
            }
            "approval-long" => {
                self.preview_approvals
                    .retain(|a| a.id != "preview-approval-long");
                self.preview_approvals.push(demo_approval_long());
            }
            "task" => {
                self.tasks.retain(|t| t.id != "preview-task-1");
                self.tasks.push(demo_task());
            }
            "all" => {
                self.error = Some(demo_error());
                self.account = Some((harness, Signed::Out(demo_methods())));
                self.asking = Some((Uuid::new_v4(), demo_asking()));
                self.preview_approvals = vec![demo_approval()];
                self.tasks.retain(|t| t.id != "preview-task-1");
                self.tasks.push(demo_task());
            }
            "clear" => {
                self.error = None;
                self.asking = None;
                self.preview_approvals.clear();
                self.tasks.retain(|t| t.id != "preview-task-1");
                self.account = Some((harness, Signed::In));
            }
            _ => {
                self.error = Some(
                    "Usage: /note error | signin | signing | access | approval | approval-long | task | all | clear"
                        .into(),
                );
            }
        }
        true
    }
    // === END TEMP ===

    pub fn working(&self) -> bool {
        if !self.queued.is_empty() {
            return true;
        }
        if self.follows() {
            return self.active_turn()
                || self.tasks.iter().any(|t| t.status == TaskStatus::Running);
        }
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
    fn fork(&mut self, prefs: Option<ThreadPrefs>) {
        self.fork_through(prefs, None);
    }

    fn fork_message(&mut self, turn: Uuid, reply: bool) {
        let through = self
            .buffer
            .turns()
            .into_iter()
            .find(|entry| entry.id == turn)
            .and_then(|entry| {
                if reply { entry.end.map(|(line, _)| line.id) } else { Some(entry.start.id) }
            });
        let Some(through) = through else {
            self.error = Some("This message is no longer available to fork.".into());
            return;
        };
        let prefs = ThreadPrefs { dir: self.dir(), ..self.settings() };
        self.fork_through(Some(prefs), Some(through));
    }

    fn fork_through(&mut self, prefs: Option<ThreadPrefs>, through: Option<Uuid>) {
        if self.forking.is_some() {
            return;
        }
        self.error = None;
        let (lb, id, device) = (self.core.async_lb().clone(), self.id, self.device.clone());
        let mut persistence = self.persistence.clone();
        let fork = move || {
            let forked = block_on(lb_thread::fork_through(&lb, id, &device, through))?;
            if let Some(prefs) = prefs {
                persistence.set_thread_prefs(forked, &prefs);
            }
            Ok(forked)
        };
        self.forking = Some(spawn(&self.ctx, fork));
    }

    /// The fork just made, once, for the tab to open.
    fn poll_fork(&mut self) -> Option<Uuid> {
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
        if self.poll_run() {
            self.persistence.set_thread_unseen(self.id, true);
        }
    }

    fn poll_run(&mut self) -> bool {
        self.poll_outbox();
        if self.v3 && !self.embedded && self.run.is_none() {
            self.run = self.threads.lock().unwrap().claim(self.id);
        }
        self.away = self.local_session && self.run.is_none() && Supervisor::busy(self.id);
        let Some(run) = &mut self.run else { return false };
        let finished = run.listen();
        let mut lines = Vec::new();
        let mut done = None;
        for ran in run.heard.drain(..) {
            match ran {
                Ran::Event(event) => match *event {
                    Event::Line(line) => {
                        let sent = matches!(line.body, Body::Start { from: None, .. });
                        if let Some(i) = self.sending.iter().position(|row| sent && !row.posting) {
                            self.sending.remove(i);
                        }
                        let ended = |writing: &Writing| match &line.body {
                            Body::End { turn, .. } => *turn == writing.turn,
                            _ => writing.done,
                        };
                        self.writing = self.writing.take().filter(|writing| !ended(writing));
                        if matches!(line.body, Body::End { outcome: Outcome::Failed, .. }) {
                            self.account = None;
                        }
                        lines.push(line);
                    }
                    Event::Writing(writing) => self.writing = Some(writing),
                    Event::Approvals(approvals) => run.approvals = approvals,
                    Event::Process(_) => {}
                },
                Ran::Done(result) => done = Some(result),
            }
        }
        self.take(lines);
        if let Some(result) = done {
            self.run = None;
            self.writing = None;
            self.error = result.err().or(self.error.take());
            let mut unsent = Vec::new();
            self.sending.retain(|row| {
                if !row.posting {
                    unsent.push(row.view.prompt.clone());
                }
                row.posting
            });
            if !unsent.is_empty() && self.draft().is_empty() {
                self.write(&unsent.join("\n\n"));
            }
            self.recover();
        }
        finished
    }

    fn set_prefs(&mut self, mut prefs: ThreadPrefs) {
        self.check_speed(&mut prefs);
        if self.remote() {
            self.remote_prefs = Some(prefs);
        } else {
            self.persistence.set_thread_prefs(self.id, &prefs);
            self.prefs = prefs;
            self.publish_settings();
        }
    }

    fn bookmark(&mut self, turn: Uuid) {
        let had = self.bookmarks.contains(&turn);
        self.bookmarks.push(turn);
        let rows = &self.rows;
        self.bookmarks
            .retain(|id| (!had || *id != turn) && rows.iter().any(|row| row.view.id == *id));
        self.persistence
            .set_thread_bookmarks(self.id, self.bookmarks.clone());
    }

    /// Asks for the folder turns run in, on a thread of its own as native dialogs want.
    fn pick_folder(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        if self.picking.is_none() {
            let from = self.prefs.dir.clone();
            let pick = move || {
                let mut dialog = rfd::FileDialog::new().set_title("Folder for this thread's turns");
                if let Some(from) = from {
                    dialog = dialog.set_directory(from);
                }
                dialog.pick_folder()
            };
            self.picking = Some(spawn(&self.ctx, pick));
        }
    }

    /// How a turn stands right now.
    fn state(&self, view: &TurnView, now: i64) -> State {
        if let Some(ended) = &view.ended {
            return State::Ended(ended.outcome);
        }
        if self.queued.contains(&view.id) {
            return State::Queued;
        }
        let here = !self.follows() && view.by == self.me && view.device == self.device;
        let taken = view.delivered.is_some() || view.from_task;
        let mine = self
            .run
            .as_ref()
            .is_some_and(|run| run.open.contains(&view.id));
        match (mine, taken) {
            (true, true) => State::Running,
            (true, false) => State::Sent,
            (false, _) if here && !self.embedded && self.recovering.is_none() => State::Quiet,
            (false, _) if now - view.last_activity > QUIET_MS => State::Quiet,
            (false, true) => State::Running,
            (false, false) => State::Sent,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Agent {
    Lockbook,
    Runs(Harness),
}

impl Agent {
    fn named(id: &str) -> Option<Self> {
        match id {
            lb_chat::HARNESS => Some(Agent::Lockbook),
            id => Harness::named(id).map(Agent::Runs),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Agent::Lockbook => "Lockbook",
            Agent::Runs(harness) => harness.title(),
        }
    }

    fn pref(self) -> Option<String> {
        match self {
            Agent::Runs(Harness::ClaudeCode) => None,
            Agent::Lockbook => Some(lb_chat::HARNESS.to_string()),
            Agent::Runs(harness) => Some(harness.id().to_string()),
        }
    }
}

fn progress(fetch: &Mutex<Fetch>, title: &str, doing: &str) -> String {
    let fetch = fetch
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    match fetch {
        Fetch::Asking => format!("Finding {title}…"),
        Fetch::Downloading { got, of: Some(of) } if of > 0 => {
            format!("{doing} {title} {}%", got * 100 / of)
        }
        Fetch::Downloading { got, .. } => format!("{doing} {title} {} MB", got / (1024 * 1024)),
        Fetch::Checking => format!("Checking {title}…"),
        Fetch::Installing => format!("Installing {title}…"),
    }
}

fn claude_models(claude: PathBuf) -> Vec<Model> {
    static LISTED: Mutex<Option<(PathBuf, Vec<Model>)>> = Mutex::new(None);
    let real = std::fs::canonicalize(&claude).unwrap_or(claude.clone());
    if let Ok(guard) = LISTED.lock() {
        if let Some((path, models)) = guard.as_ref() {
            if *path == real && !models.is_empty() {
                return models.clone();
            }
        }
    }
    let listed = block_on(lb_thread::claude_models(&claude)).unwrap_or_default();
    if !listed.is_empty() {
        if let Ok(mut guard) = LISTED.lock() {
            *guard = Some((real, listed.clone()));
        }
    }
    listed
}

fn codex_models(codex: PathBuf) -> Vec<Model> {
    block_on(lb_thread::codex_models(&codex)).unwrap_or_default()
}

fn antigravity_models(agy: PathBuf) -> Vec<Model> {
    static LISTED: std::sync::Mutex<Option<(PathBuf, Vec<Model>)>> = std::sync::Mutex::new(None);
    if let Ok(guard) = LISTED.lock() {
        if let Some((path, models)) = guard.as_ref() {
            if *path == agy && !models.is_empty() {
                return models.clone();
            }
        }
    }
    let listed = block_on(lb_thread::antigravity_models(&agy)).unwrap_or_default();
    if !listed.is_empty() {
        if let Ok(mut guard) = LISTED.lock() {
            *guard = Some((agy, listed.clone()));
        }
    }
    listed
}

#[derive(Clone, PartialEq, Debug)]
enum Host {
    /// No session yet: whoever sends first begins it.
    Nobody,
    Here,
    Remote(Uuid),
    Elsewhere {
        by: String,
        device: String,
    },
}

fn scratch_dir_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".lockbook").join("scratch"))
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
    Queued,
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
            let _ = run.commands.send(Command::Settle);
            self.threads.lock().unwrap().park(self.id, run);
        }
    }
}
