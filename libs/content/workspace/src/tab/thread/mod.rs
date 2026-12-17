//! A thread: one agent's session, kept as a document others can follow. A coding agent's (Claude
//! Code's, say, or Grok Build's) runs its messages on the device that began it; on any other, the
//! tab reads it and offers a fork to continue from. Lockbook's own is kept in the thread, and
//! takes messages on any device from anyone the thread is shared with.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, RwLock};

use egui::{CornerRadius, Id, Key, Modifiers, Rect, Vec2};
pub use lb_chat::ModelInfo;
use lb_chat::Provider;
use lb_rs::Uuid;
use lb_rs::model::text::offset_types::Byte;
use lb_rs::model::thread::{Body, Buffer, Item};
pub use lb_rs::model::thread::{EndReason, Outcome, TaskKind, TaskStatus};
use lb_thread::render;
pub use lb_thread::render::{Part, Step, TaskView, Tool, TurnView, duration, model_name};
pub use lb_thread::{Approval, Harness, Model as CodexModel, Writing};

pub const ADD_KEY: &str = "anthropic-key";

pub const MODELS: [(&str, Option<&str>); 5] = [
    ("Default", None),
    ("Fable", Some("fable")),
    ("Opus", Some("opus")),
    ("Sonnet", Some("sonnet")),
    ("Haiku", Some("haiku")),
];
/// The models Antigravity runs, as `agy models` lists them less the effort each ends in, which
/// the thinking picker gives.
const ANTIGRAVITY_MODELS: [(&str, Option<&str>); 4] = [
    ("Default", None),
    ("Gemini 4 Neon", Some("gemini-4-neon")),
    ("Gemini 4 Carbon", Some("gemini-4-carbon")),
    ("Gemini 4 Hydrogen", Some("gemini-4-hydrogen")),
];
/// The models Grok Build runs, as `grok models` lists them.
const GROK_MODELS: [(&str, Option<&str>); 2] = [("Default", None), ("Grok 4.7", Some("grok-4.7"))];
/// The models Pi is set up with on this device, each asked for as `provider/model`. Pi is asked
/// once, apart from the frames being drawn; until it has answered there is only its default.
fn pi_models(pi: &std::path::Path) -> &'static [(&'static str, Option<&'static str>)] {
    type Models = Vec<(&'static str, Option<&'static str>)>;
    static MODELS: std::sync::OnceLock<Models> = std::sync::OnceLock::new();
    static ASKED: std::sync::Once = std::sync::Once::new();
    ASKED.call_once(|| {
        let pi = pi.to_path_buf();
        std::thread::spawn(move || {
            let mut models: Models = vec![("Default", None)];
            for model in lb_thread::pi_models(&pi) {
                // kept for as long as the app runs, as the other harnesses' are
                let model: &'static str = Box::leak(model.into_boxed_str());
                models.push((model, Some(model)));
            }
            let _ = MODELS.set(models);
        });
    });
    MODELS.get().map_or(&[("Default", None)], Vec::as_slice)
}
/// The models the vault is set up to ask, for Lockbook's own agent. They're read apart from the
/// frames being drawn, again whenever a thread opens; until the first reading there is only the
/// vault's default.
fn lockbook_models(
    read: Option<&lb_rs::blocking::Lb>,
) -> &'static [(&'static str, Option<&'static str>)] {
    type Models = &'static [(&'static str, Option<&'static str>)];
    static MODELS: Mutex<Models> = Mutex::new(&[("Default", None)]);
    if let Some(lb) = read.cloned() {
        std::thread::spawn(move || {
            let offered: Vec<(String, String)> = lb_chat::Provider::offered(&lb)
                .unwrap_or_default()
                .into_iter()
                .map(|m| (model_name(&m.id), m.id))
                .collect();
            let mut models = MODELS.lock().unwrap();
            let same = models.len() == offered.len() + 1
                && models[1..]
                    .iter()
                    .zip(&offered)
                    .all(|(have, (called, asked))| (have.0, have.1) == (called, Some(asked)));
            if !same {
                // kept for as long as the app runs, as the other harnesses' are: once for each
                // way the vault has been set up
                let mut read = vec![("Default", None)];
                for (called, asked) in offered {
                    let called: &'static str = Box::leak(called.into_boxed_str());
                    let asked: &'static str = Box::leak(asked.into_boxed_str());
                    read.push((called, Some(asked)));
                }
                *models = Box::leak(read.into_boxed_slice());
            }
        });
    }
    *MODELS.lock().unwrap()
}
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
pub const PERMISSION_TIPS: [(Option<&str>, &str); 3] = [
    (None, "Asks before editing files or running commands"),
    (Some("acceptEdits"), "Edits files in the folder without asking; still asks before commands"),
    (Some("bypassPermissions"), "Everything goes ahead without asking"),
];
pub const CODEX_PERMISSIONS: [(&str, Option<&str>); 3] = [
    ("Default permissions", None),
    ("Read only", Some("read-only")),
    ("Full access", Some("full-access")),
];
pub const CODEX_PERMISSION_TIPS: [(Option<&str>, &str); 3] = [
    (None, "Codex edits and runs commands in the folder, and asks before going beyond it"),
    (Some("read-only"), "Lockbook notes are read only. Codex asks before writing to local files"),
    (Some("full-access"), "Everything goes ahead without asking, outside the folder too"),
];

#[derive(Clone, PartialEq, Debug)]
pub struct Asking {
    pub path: String,
    pub reason: String,
    pub write: bool,
}

type Offered = (Option<Vec<ModelInfo>>, bool, Option<String>);

fn spawn_bg<T: Send + 'static>(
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

fn arrived<T>(pending: &mut Option<Receiver<T>>) -> Option<T> {
    match pending.as_ref()?.try_recv() {
        Ok(got) => {
            *pending = None;
            Some(got)
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            *pending = None;
            None
        }
    }
}

fn codex_models_cached(codex: PathBuf) -> Vec<CodexModel> {
    static LISTED: Mutex<Vec<CodexModel>> = Mutex::new(Vec::new());
    let known = LISTED
        .lock()
        .map(|listed| listed.clone())
        .unwrap_or_default();
    if !known.is_empty() {
        return known;
    }
    let listed = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .and_then(|rt| rt.block_on(lb_thread::codex_models(&codex)).ok())
        .unwrap_or_default();
    if let Ok(mut kept) = LISTED.lock() {
        kept.clone_from(&listed);
    }
    listed
}

use crate::file_cache::FileCache;
use crate::resolvers::EmbedResolver as _;
use crate::resolvers::FileCacheLinkResolver;
use crate::resolvers::image_embed::ImageEmbedResolver;
use crate::tab::markdown_editor::{CommentSpanHighlight, MdEdit};
use crate::tab::{TabResources, TextFragmentSpec};
use crate::widgets::image_cache::ImageCache;
use crate::workspace::{ThreadPrefs, WsPersistentStore};

pub mod supervisor;
use supervisor::RunConfig;
pub use supervisor::ThreadSupervisor;
pub(crate) mod tools;

#[cfg(test)]
mod tests;
mod view;

/// How long a turn on another device can go without a word before it reads as gone quiet. A
/// long build passes without one, so this is a guess at when to stop saying "working".
const QUIET_MS: i64 = 10 * 60 * 1000;
/// How long what's typed in the message box can go unkept. Keeping it writes a file, so typing
/// keeps it this often rather than on every key.
const DRAFT_SECS: f64 = 0.8;
const COMPOSER_IMAGE_CAP: f32 = 140.0;
const PROMPT_IMAGE_CAP: f32 = 260.0;
const ANSWER_IMAGE_CAP: f32 = 480.0;

pub struct Thread {
    pub id: Uuid,
    pub salt: Id,
    pub embedded: bool,
    pub in_card: bool,
    pub in_preview: bool,
    pub initialized: bool,
    pub user_scrolled: bool,

    ctx: egui::Context,
    files: Arc<RwLock<FileCache>>,
    images: ImageCache,
    persistence: WsPersistentStore,
    supervisor: Arc<Mutex<ThreadSupervisor>>,
    /// Who and where this is, as the thread's lines name them.
    me: String,
    device: String,
    /// The Claude Code, Codex, Antigravity, Grok Build and Pi this device runs turns with.
    claude: PathBuf,
    codex: PathBuf,
    sessions: Option<PathBuf>,
    antigravity: PathBuf,
    grok: PathBuf,
    pi: PathBuf,
    /// Dynamic model lists and Anthropic key status (loaded off the UI thread).
    codex_models: Vec<CodexModel>,
    listing_codex: Option<Receiver<Vec<CodexModel>>>,
    listed_codex: bool,
    lockbook_models_info: Vec<ModelInfo>,
    keyless: bool,
    keyed: bool,
    keying: bool,
    asked_offer: bool,
    offering: Option<Receiver<Offered>>,
    /// The folder the thread is in, as the vault names it: where Lockbook's own agent works.
    beside: String,
    /// The vault, and when its models were last read from it: they're set up in notes, which
    /// change under an open thread.
    core: lb_rs::blocking::Lb,
    models_read: std::time::Instant,

    buffer: Buffer,
    rows: Vec<Row>,
    tasks: Vec<TaskView>,
    asking: Option<Asking>,
    approvals: Vec<Approval>,
    reviewing: Option<String>,
    composer: MdEdit,
    /// Turn being edited (sending rewinds the session to replace it and everything after).
    editing: Option<Uuid>,
    /// Draft held aside while editing an earlier message.
    aside: Option<String>,
    /// Prompt recall cursor (0 = most recent prompt by `me`).
    recalled: Option<usize>,
    /// Where the message box's text was drawn this frame, which is where a platform's text
    /// system takes touches and keys; `None` while there is no box.
    text_rect: Option<egui::Rect>,
    /// The message box's selection and text as last reported to the platform's text system.
    reported: (usize, u64),
    prefs: ThreadPrefs,
    /// Cached snapshot of this thread's live session inside [`ThreadSupervisor`].
    queue: VecDeque<String>,
    is_running: bool,
    running_turn: Option<Uuid>,
    open_turns: HashSet<Uuid>,
    has_live_host: bool,
    is_recovering: bool,
    is_forking: bool,
    /// The part of the reply being written now.
    writing: Option<Writing>,
    /// What went wrong last, until dismissed or the next send.
    error: Option<String>,
    synced_lines_version: u64,
    /// The folder dialog, while it's up.
    picking: Option<Receiver<Option<PathBuf>>>,
    /// The thread this one was forked from, by name where this device has it.
    forked_from: Option<(Uuid, Option<String>)>,
    /// The view sat at the newest line last frame.
    following: bool,
    /// Pending marker-rail seek `(turn_id, frame_nr)`.
    seek: Option<(Uuid, u64)>,
    /// Accumulated Alt+scroll travel toward the next marker detent.
    detent: Option<f32>,
    /// Turns bookmarked in this thread on this device.
    bookmarks: Vec<Uuid>,
    /// What's typed in the message box as this device last kept it, so that closing the tab or
    /// the app doesn't lose it.
    draft_kept: String,
    /// When what's typed first differed from what's kept.
    draft_changed: Option<f64>,
    /// Pending deep-link scroll target (`#msg=<turn_uuid>` or `#msg=<1-based-index>`)
    /// plus optional W3C Text-Fragment specifier.
    reveal_turn: Option<Uuid>,
    reveal_fragment: Option<TextFragmentSpec>,
    /// Unresolved `#msg=<id>` waiting for rows (e.g. from a sync reload).
    pending_reveal: Option<(String, Option<TextFragmentSpec>, bool)>,
    /// Active warm-amber arrival wash `(turn_id, optional text-fragment, started_at)` lasting ~2.5s.
    arrival_highlight: Option<(Uuid, Option<TextFragmentSpec>, web_time::Instant)>,
    /// Active deep-link target `(turn_id, 1-based turn number)` for the Object Bar chip.
    active_msg_link: Option<(Uuid, usize)>,
    /// Optional W3C Text-Fragment associated with `active_msg_link`.
    active_msg_fragment: Option<TextFragmentSpec>,
}

pub struct Row {
    pub view: TurnView,
    pub prompt: Selectable,
    pub answer: Selectable,
    /// Expanded tool call ids (plus `"{id}:all"` when "Show more lines" is toggled).
    pub opened: HashSet<String>,
    fold: Fold,
    /// Where the open trace drew last frame.
    pub trace: Rect,
    /// Where the whole turn drew last frame.
    pub area: Rect,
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

    pub fn is_tool_opened(&self, tool_id: &str) -> bool {
        self.opened.contains(tool_id)
    }

    pub fn is_tool_expanded_all(&self, tool_id: &str) -> bool {
        self.opened.contains(&format!("{tool_id}:all"))
    }

    pub fn toggle_tool(&mut self, tool_id: &str) {
        if !self.opened.remove(tool_id) {
            self.opened.insert(tool_id.to_string());
        }
    }

    pub fn toggle_tool_all(&mut self, tool_id: &str) {
        let key = format!("{tool_id}:all");
        if !self.opened.remove(&key) {
            self.opened.insert(key);
        }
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

/// Lightweight cloneable handle for measuring and painting tool-call pictures without
/// borrowing `Thread` across a `&mut Row` borrow.
#[derive(Clone)]
pub struct ToolPictures {
    images: ImageCache,
    id: Uuid,
}

impl ToolPictures {
    /// Measure a tool-call picture at `path` (relative to this thread) fitted within `(max_w, max_h)`.
    pub fn measure(&self, path: &str, max_w: f32, max_h: f32) -> Vec2 {
        let resolver = ImageEmbedResolver::new(self.images.clone(), self.id);
        let px = resolver.size(path);
        let ppp = self.images.pixels_per_point().max(1.0);
        let natural = Vec2::new((px.x / ppp).max(1.0), (px.y / ppp).max(1.0));
        let scale = (max_w / natural.x).min(max_h / natural.y).min(1.0);
        Vec2::new((natural.x * scale).max(40.0), (natural.y * scale).max(40.0))
    }

    /// Paint a tool-call picture at `path` inside `rect` with `rounding`.
    pub fn show(&self, ui: &mut egui::Ui, path: &str, rect: Rect, rounding: CornerRadius) {
        let resolver = ImageEmbedResolver::new(self.images.clone(), self.id);
        resolver.show(ui, path, rect, rounding);
    }
}

impl Thread {
    pub fn new(bytes: &[u8], id: Uuid, res: &TabResources) -> Self {
        let mut composer = MdEdit::empty(res.ctx.clone());
        composer.renderer.files = Arc::clone(&res.files);
        composer.renderer.link_resolver =
            Box::new(FileCacheLinkResolver::new(Arc::clone(&res.files), id));
        composer.renderer.embeds = Box::new(ImageEmbedResolver::new(res.images.clone(), id));
        composer.renderer.set_viewport_height(COMPOSER_IMAGE_CAP);
        composer.file_id = id;
        let draft = res.persistence.get_thread_draft(id);
        fill(&mut composer, &draft);

        let buffer = Buffer::new(bytes);
        let initial_prefs = match res.persistence.get_saved_thread_prefs(id) {
            Some(saved) => saved,
            None => {
                let sticky = res.persistence.get_thread_prefs(Uuid::nil());
                if let Some(session) = buffer.session() {
                    let last_turn = buffer.turns().into_iter().last();
                    ThreadPrefs {
                        dir: sticky.dir,
                        permission: sticky.permission,
                        harness: Some(session.harness.to_string()),
                        model: last_turn.as_ref().and_then(|t| t.model.map(str::to_string)),
                        effort: last_turn
                            .as_ref()
                            .and_then(|t| t.effort.map(str::to_string)),
                    }
                } else {
                    sticky
                }
            }
        };

        let mut thread = Self {
            id,
            salt: Id::unique(id),
            embedded: false,
            in_card: false,
            in_preview: false,
            initialized: false,
            user_scrolled: false,
            ctx: res.ctx.clone(),
            files: Arc::clone(&res.files),
            images: res.images.clone(),
            persistence: res.persistence.clone(),
            supervisor: Arc::clone(&res.threads),
            me: res.account.username.clone(),
            device: lb_thread::device_name(),
            claude: Harness::ClaudeCode.find(),
            codex: Harness::Codex.find(),
            sessions: None,
            antigravity: Harness::Antigravity.find(),
            grok: Harness::GrokBuild.find(),
            pi: Harness::Pi.find(),
            codex_models: Vec::new(),
            listing_codex: None,
            listed_codex: false,
            lockbook_models_info: Vec::new(),
            keyless: false,
            keyed: false,
            keying: false,
            asked_offer: false,
            offering: None,
            beside: res
                .core
                .get_path_by_id(id)
                .map(|path| path[..path.rfind('/').map_or(0, |at| at + 1)].to_string())
                .unwrap_or_else(|_| "/".into()),
            buffer,
            rows: Vec::new(),
            tasks: Vec::new(),
            asking: None,
            approvals: Vec::new(),
            reviewing: None,
            composer,
            editing: None,
            aside: None,
            recalled: None,
            core: res.core.clone(),
            models_read: std::time::Instant::now(),
            text_rect: None,
            reported: (0, 0),
            prefs: initial_prefs,
            queue: VecDeque::new(),
            is_running: false,
            running_turn: None,
            open_turns: HashSet::new(),
            has_live_host: false,
            is_recovering: false,
            is_forking: false,
            writing: None,
            error: None,
            synced_lines_version: 0,
            picking: None,
            forked_from: None,
            following: true,
            seek: None,
            detent: None,
            bookmarks: res.persistence.get_thread_bookmarks(id),
            draft_kept: draft,
            draft_changed: None,
            reveal_turn: None,
            reveal_fragment: None,
            pending_reveal: None,
            arrival_highlight: None,
            active_msg_link: None,
            active_msg_fragment: None,
        };
        thread.reconcile_prefs();
        thread.forked_from = thread.buffer.fork().map(|fork| {
            let name = res.core.get_file_by_id(fork.thread).ok().map(|file| {
                let name = file.name.strip_suffix(".thread").unwrap_or(&file.name);
                name.to_string()
            });
            (fork.thread, name)
        });
        lockbook_models(Some(&res.core));
        thread.sync_from_supervisor();
        thread.rebuild();
        thread.recover_if_needed();
        thread
    }

    fn recover_if_needed(&mut self) {
        if !(self.harness().live() || self.harness() == Harness::Lockbook)
            || self.has_live_host
            || self.is_running
        {
            return;
        }
        let mine = |by: &str, device: &str| by == self.me && device == self.device;
        let left_open = self
            .buffer
            .turns()
            .iter()
            .any(|turn| turn.is_open() && mine(&turn.start.by, &turn.start.device));
        let left_running = self
            .buffer
            .tasks()
            .iter()
            .any(|task| task.status == TaskStatus::Running && mine(task.by, task.device));
        if left_open || left_running {
            self.supervisor
                .lock()
                .unwrap()
                .recover(self.id, self.device.clone());
            self.sync_from_supervisor();
        }
    }

    /// Pull the latest runtime snapshot and any live lines from [`ThreadSupervisor`].
    pub fn sync_from_supervisor(&mut self) {
        let (snap, new_lines, returned) = {
            let mut sup = self.supervisor.lock().unwrap();
            let snap = sup.snapshot(self.id);
            let lines = sup.live_lines_since(self.id, self.synced_lines_version);
            (snap, lines, sup.take_returned(self.id))
        };
        self.unqueue(returned);
        self.is_running = snap.is_running;
        self.running_turn = snap.running_turn;
        self.open_turns = snap.open_turns;
        self.has_live_host = snap.has_live_host;
        self.is_recovering = snap.is_recovering;
        self.is_forking = snap.is_forking;
        self.writing = snap.writing;
        self.error = snap.error;
        self.queue = snap.queue;
        self.approvals = snap.approvals;
        if self
            .reviewing
            .as_ref()
            .is_some_and(|id| !self.approvals.iter().any(|a| a.id == *id))
        {
            self.reviewing = None;
        }

        if let Some((ver, lines)) = new_lines {
            let mut changed = false;
            for line in lines {
                if !self.buffer.lines().any(|known| known.id == line.id) {
                    self.buffer.push(line);
                    changed = true;
                }
            }
            self.synced_lines_version = ver;
            if changed {
                self.reconcile_prefs();
                self.rebuild();
            }
        }
    }

    /// Takes a newer version of the document, keeping lines of this device's that it lacks yet.
    pub fn reload(&mut self, bytes: &[u8]) {
        self.buffer = Buffer::new(&Buffer::merge(b"", &self.buffer.serialize(), bytes));
        self.reconcile_prefs();
        self.rebuild();
    }

    fn make_selectable(&self, image_cap: f32) -> Selectable {
        Selectable::new_lazy(
            self.ctx.clone(),
            image_cap,
            Some((Arc::clone(&self.files), self.images.clone(), self.id)),
        )
    }

    fn rebuild(&mut self) {
        let mut rows: HashMap<Uuid, Row> = self.rows.drain(..).map(|r| (r.view.id, r)).collect();
        for view in render::turns(&self.buffer) {
            let row = match rows.remove(&view.id) {
                Some(row) => Row { view, ..row },
                None => Row {
                    view,
                    prompt: self.make_selectable(PROMPT_IMAGE_CAP),
                    answer: self.make_selectable(ANSWER_IMAGE_CAP),
                    opened: HashSet::new(),
                    fold: Fold::default(),
                    trace: Rect::NOTHING,
                    area: Rect::NOTHING,
                },
            };
            self.rows.push(row);
        }
        self.tasks = render::tasks(&self.buffer);
        self.asking = self.asked();
        if let Some((ref id, ref frag, flash)) = self.pending_reveal.clone() {
            if let Some((turn_id, msg_num)) = self.resolve_message_id(id) {
                self.reveal_turn = Some(turn_id);
                self.reveal_fragment = frag.clone();
                self.active_msg_link = Some((turn_id, msg_num));
                self.active_msg_fragment = frag.clone();
                self.pending_reveal = None;
                self.following = false;
                if flash {
                    self.arrival_highlight =
                        Some((turn_id, frag.clone(), web_time::Instant::now()));
                }
            }
        }
        if let Some((tid, _)) = self.active_msg_link {
            if let Some(num) = self.turn_number(tid) {
                self.active_msg_link = Some((tid, num));
            }
        }
    }

    fn run_config(&self) -> Option<RunConfig> {
        let harness = self.harness();
        let program = match harness {
            Harness::ClaudeCode => self.claude.clone(),
            Harness::Codex => self.codex.clone(),
            Harness::Antigravity => self.antigravity.clone(),
            Harness::GrokBuild => self.grok.clone(),
            Harness::Pi => self.pi.clone(),
            Harness::Lockbook => PathBuf::new(),
        };
        self.dir().map(|dir| RunConfig {
            dir,
            harness,
            program,
            sessions: self.sessions.clone(),
            device: self.device.clone(),
            prefs: self.prefs.clone(),
        })
    }

    /// Sends `text`, or queues/steers it into the active session. If editing an earlier message,
    /// rewinds the session to replace that turn and everything after it.
    pub fn send(&mut self, text: String) {
        self.reconcile_prefs();
        self.persistence.set_thread_prefs(self.id, &self.prefs);
        self.recalled = None;
        let config = self.run_config();
        if let Some(rewind_turn) = self.editing.take() {
            let draft = self.aside.take().unwrap_or_default();
            fill(&mut self.composer, &draft);
            self.flush_draft();
            self.supervisor
                .lock()
                .unwrap()
                .rewind_and_send(self.id, rewind_turn, text, config);
        } else {
            self.supervisor.lock().unwrap().send(self.id, text, config);
        }
        self.sync_from_supervisor();
    }

    /// Begin editing an earlier turn's prompt in the composer (rewind on send).
    pub fn begin_edit(&mut self, turn_id: Uuid, composer_id: Id) {
        let Some(row) = self.rows.iter().find(|r| r.view.id == turn_id) else {
            return;
        };
        let prompt = row.view.prompt.clone();
        if self.editing.is_none() {
            self.aside = Some(self.composer.renderer.buffer.current.text.clone());
        }
        fill(&mut self.composer, &prompt);
        self.editing = Some(turn_id);
        self.recalled = None;
        self.ctx.memory_mut(|m| m.request_focus(composer_id));
    }

    /// Cancel editing an earlier message and restore the held draft.
    pub fn cancel_edit(&mut self) {
        if self.editing.take().is_some() {
            let draft = self.aside.take().unwrap_or_default();
            fill(&mut self.composer, &draft);
            self.flush_draft();
        }
    }

    pub fn editing(&self) -> Option<Uuid> {
        self.editing
    }

    /// True when `turn_id` can be edited & rewound from this device (Claude Code / Codex / Lockbook
    /// host, session settled, human-authored turn from this device).
    pub fn can_edit_turn(&self, turn_id: Uuid, now_ms: i64) -> bool {
        if !matches!(self.harness(), Harness::ClaudeCode | Harness::Codex | Harness::Lockbook)
            || self.is_running
            || !self.queue.is_empty()
            || matches!(self.host(), Host::Elsewhere { .. })
        {
            return false;
        }
        let settled = self
            .rows
            .iter()
            .all(|r| matches!(self.state(&r.view, now_ms), State::Ended(_)));
        if !settled {
            return false;
        }
        self.rows.iter().any(|r| {
            r.view.id == turn_id
                && !r.view.from_task
                && r.view.by == self.me
                && r.view.device == self.device
        })
    }

    /// Recall earlier prompts sent by `me` with ArrowUp / ArrowDown when the composer is empty
    /// or still matches the recalled prompt.
    pub fn recall_prompt(&mut self, back: bool) -> bool {
        let mine: Vec<String> = self
            .rows
            .iter()
            .filter(|r| !r.view.from_task && r.view.by == self.me)
            .map(|r| r.view.prompt.clone())
            .collect();
        let at = |n: usize| mine.len().checked_sub(n + 1).map(|i| mine[i].clone());
        let draft = self.composer.renderer.buffer.current.text.as_str();
        let showing = self.recalled.and_then(at);
        let unchanged = showing.as_deref() == Some(draft);
        let next = match (back, self.recalled.filter(|_| unchanged)) {
            (true, None) if draft.is_empty() => Some(0),
            (true, Some(n)) => Some(n + 1),
            (false, Some(0)) => {
                self.recalled = None;
                fill(&mut self.composer, "");
                return true;
            }
            (false, Some(n)) => Some(n - 1),
            _ => None,
        };
        let Some((n, prompt)) = next.and_then(|n| Some((n, at(n)?))) else {
            return unchanged && back;
        };
        self.recalled = Some(n);
        fill(&mut self.composer, &prompt);
        true
    }

    /// Steer / send the next queued message immediately, interrupting the active turn.
    pub fn send_now(&mut self) {
        self.supervisor.lock().unwrap().send_now(self.id);
        self.sync_from_supervisor();
    }

    /// Promote a specific queued message (single-turn harness queue) and send it now.
    pub fn send_queued_now(&mut self, index: usize) {
        self.supervisor
            .lock()
            .unwrap()
            .send_queued_now(self.id, index);
        self.sync_from_supervisor();
    }

    /// Cancel a queued (not yet delivered) turn inside a live Claude Code session.
    pub fn unsend(&mut self, turn_id: Uuid) {
        self.supervisor.lock().unwrap().unsend(self.id, turn_id);
        self.sync_from_supervisor();
    }

    /// Stop a background task running inside the live session.
    pub fn stop_task(&mut self, task_id: &str) {
        self.supervisor
            .lock()
            .unwrap()
            .stop_task(self.id, task_id.to_string());
        self.sync_from_supervisor();
    }

    /// Lightweight handle for measuring and painting tool-call pictures alongside `&mut Row`.
    pub fn tool_pictures(&self) -> ToolPictures {
        ToolPictures { images: self.images.clone(), id: self.id }
    }

    /// Measure a tool-call picture at `path` (relative to this thread) fitted within `(max_w, max_h)`.
    pub fn measure_tool_picture(&self, path: &str, max_w: f32, max_h: f32) -> Vec2 {
        self.tool_pictures().measure(path, max_w, max_h)
    }

    /// Paint a tool-call picture at `path` inside `rect` with `rounding`.
    pub fn show_tool_picture(
        &self, ui: &mut egui::Ui, path: &str, rect: Rect, rounding: CornerRadius,
    ) {
        self.tool_pictures().show(ui, path, rect, rounding);
    }

    /// Whose the thread's session is. One kept in the thread is anyone's who has the thread,
    /// which here is the same as its being this device's.
    pub fn host(&self) -> Host {
        match self.buffer.session() {
            None => Host::Nobody,
            Some(_) if !self.harness().hosted() => Host::Here,
            Some(s) if s.by == self.me && s.device == self.device => Host::Here,
            Some(s) => Host::Elsewhere { by: s.by.to_string(), device: s.device.to_string() },
        }
    }

    /// The folder turns run in: the session's once it has begun, till then the one chosen.
    /// Lockbook's own agent has no choosing: it works in the folder the thread is in, which
    /// is a folder of the vault's and named as the vault names it.
    pub fn dir(&self) -> Option<PathBuf> {
        if !self.harness().hosted() {
            return Some(PathBuf::from(&self.beside));
        }
        match self.buffer.session() {
            Some(session) => Some(PathBuf::from(session.cwd)),
            None => self.prefs.dir.clone(),
        }
    }

    /// Pump background runner, folder picker, model discovery, and fork task for this frame.
    /// Returns a newly forked thread id if one just completed.
    pub fn pump_frame(&mut self) -> Option<Uuid> {
        let is_active = !self.embedded && !self.in_preview;
        let stale = self.models_read.elapsed() > std::time::Duration::from_secs(5);
        if is_active && stale && self.harness() == Harness::Lockbook {
            self.models_read = std::time::Instant::now();
            lockbook_models(Some(&self.core));
        }
        if is_active {
            self.pump_offer();
        }
        let (forked, cleared_unseen) = {
            let mut sup = self.supervisor.lock().unwrap();
            sup.pump_one(self.id, is_active);
            let cleared = is_active && sup.mark_seen(self.id);
            let forked = sup.take_completed_fork(self.id);
            (forked, cleared)
        };
        if cleared_unseen {
            self.ctx.request_repaint();
        }
        self.sync_from_supervisor();
        self.pump_folder();
        forked
    }

    fn offer(&mut self, key: Option<String>) {
        let lb = self.core.clone();
        let offer = move || {
            let kept = key.map(|key| Provider::keep_key(&lb, &key));
            let keyed = Provider::keyed(&lb).is_some();
            let error = match (kept, keyed) {
                (Some(Err(err)), _) => Some(err),
                (Some(Ok(())), false) => Some("Anthropic didn't accept that key.".to_string()),
                _ => None,
            };
            (Provider::offered(&lb), keyed, error)
        };
        self.offering = Some(spawn_bg(&self.ctx, offer));
    }

    fn pump_offer(&mut self) {
        let lockbook = self.harness() == Harness::Lockbook;
        if lockbook && self.offering.is_none() && !std::mem::replace(&mut self.asked_offer, true) {
            self.offer(None);
        }
        if let Some((offered, keyed, error)) = arrived(&mut self.offering) {
            self.keyless = offered.is_none();
            self.keyed = keyed;
            self.keying &= !keyed && !self.keyless;
            self.lockbook_models_info = offered.unwrap_or_default();
            if let Some(err) = error {
                self.set_error(err);
            }
            lockbook_models(Some(&self.core));
        }
        let codex = self.harness() == Harness::Codex;
        if codex && !std::mem::replace(&mut self.listed_codex, true) {
            let codex_bin = self.codex.clone();
            self.listing_codex =
                Some(spawn_bg(&self.ctx, move || codex_models_cached(codex_bin)));
        }
        if let Some(listed) = arrived(&mut self.listing_codex) {
            self.codex_models = listed;
        }
    }

    fn asked(&self) -> Option<Asking> {
        let turns = self.buffer.turns();
        let last = turns
            .last()
            .filter(|turn| !turn.is_open() && turn.start.by == self.me)?;
        let mut asked = None;
        for line in self.buffer.lines() {
            match &line.body {
                Body::Item { turn, agent: None, item, .. } if *turn == last.id => match item {
                    Item::Call { call, name, args, .. } if name.ends_with("request_access") => {
                        asked = Some((call, args));
                    }
                    Item::Result { call, ok: false, .. } => {
                        asked = asked.filter(|(asked, _)| *asked != call);
                    }
                    _ => {}
                },
                Body::Grant { .. } => asked = None,
                _ => {}
            }
        }
        let (_, args) = asked?;
        let text = |key: &str| args.get(key)?.as_str().map(str::to_string);
        let write = args.get("write").and_then(|write| write.as_bool());
        Some(Asking { path: text("path")?, reason: text("reason")?, write: write.unwrap_or(false) })
    }

    pub fn asking(&self) -> Option<&Asking> {
        self.asking.as_ref()
    }

    pub fn answer_access(&mut self, allow: bool) {
        let Some(Asking { path, write, .. }) = self.asking.take() else { return };
        let how = if write { "read and write in" } else { "read" };
        let reply = match allow {
            true => format!("Go ahead: you can {how} {path}."),
            false => format!("No: leave {path} alone."),
        };
        if allow {
            self.reconcile_prefs();
            self.persistence.set_thread_prefs(self.id, &self.prefs);
            let config = self.run_config();
            self.supervisor
                .lock()
                .unwrap()
                .grant_and_send(self.id, path, write, reply, config);
            self.sync_from_supervisor();
        } else {
            self.send(reply);
        }
    }

    pub fn approvals(&self) -> &[Approval] {
        &self.approvals
    }

    pub fn approve(&mut self, approval: &str, allow: bool) {
        self.approvals.retain(|asked| asked.id != approval);
        if self.reviewing.as_deref() == Some(approval) {
            self.reviewing = None;
        }
        self.supervisor
            .lock()
            .unwrap()
            .approve(self.id, approval.to_string(), allow);
        self.sync_from_supervisor();
    }

    pub fn reviewing(&self) -> Option<&str> {
        self.reviewing.as_deref()
    }

    pub fn set_reviewing(&mut self, approval: Option<String>) {
        self.reviewing = approval;
    }

    pub fn is_keyless(&self) -> bool {
        self.harness() == Harness::Lockbook && self.keyless
    }

    pub fn is_keyed(&self) -> bool {
        self.keyed
    }

    pub fn is_keying(&self) -> bool {
        self.harness() == Harness::Lockbook && (self.keyless || self.keying)
    }

    pub fn set_keying(&mut self, keying: bool) {
        self.keying = keying;
    }

    pub fn submit_api_key(&mut self, key: String) {
        self.keyless = false;
        self.keying = true;
        self.offer(Some(key));
    }

    pub fn codex_models(&self) -> &[CodexModel] {
        &self.codex_models
    }

    pub fn lockbook_models_info(&self) -> &[ModelInfo] {
        &self.lockbook_models_info
    }

    pub fn supports_queue_controls(&self) -> bool {
        self.harness() != Harness::Codex
    }

    pub fn set_claude(&mut self, claude: PathBuf) {
        self.claude = claude;
    }

    pub fn set_codex(&mut self, codex: PathBuf) {
        self.codex = codex;
        self.listed_codex = false;
    }

    /// Dynamic model options for the current harness, including Lockbook's Apple / Anthropic
    /// models (plus "Add an Anthropic key…" when unkeyed) and Codex's discovered models.
    pub fn model_options(&self) -> Vec<(String, Option<String>)> {
        match self.harness() {
            Harness::Lockbook => {
                let mut opts: Vec<(String, Option<String>)> = if !self.lockbook_models_info.is_empty() {
                    self.lockbook_models_info
                        .iter()
                        .map(|m| (model_name(&m.id), Some(m.id.clone())))
                        .collect()
                } else {
                    lockbook_models(None)
                        .iter()
                        .filter(|(_, v)| v.is_some())
                        .map(|(l, v)| ((*l).to_string(), v.map(str::to_string)))
                        .collect()
                };
                if !self.keyed {
                    opts.push(("Add an Anthropic key…".to_string(), Some(ADD_KEY.to_string())));
                }
                if opts.is_empty() {
                    opts.push(("Default".to_string(), None));
                }
                opts
            }
            Harness::Codex => {
                let mut opts = vec![("Default".to_string(), None)];
                for model in &self.codex_models {
                    opts.push((model.name.clone(), Some(model.id.clone())));
                }
                opts
            }
            _ => self
                .models()
                .iter()
                .map(|(l, v)| ((*l).to_string(), v.map(str::to_string)))
                .collect(),
        }
    }

    /// Dynamic thinking-effort options for the current harness and selected model.
    pub fn effort_options(&self) -> Vec<(String, Option<String>)> {
        match self.harness() {
            Harness::Codex => {
                let chosen = self
                    .codex_models
                    .iter()
                    .find(|m| self.prefs.model.as_deref() == Some(m.id.as_str()));
                let running = chosen.or_else(|| self.codex_models.iter().find(|m| m.default));
                let mut opts = vec![("Default".to_string(), None)];
                if let Some(model) = running {
                    for effort in &model.efforts {
                        opts.push((Self::effort_label(effort), Some(effort.clone())));
                    }
                } else {
                    for (l, v) in EFFORTS.iter().skip(1) {
                        opts.push(((*l).to_string(), v.map(str::to_string)));
                    }
                }
                opts
            }
            Harness::Lockbook => {
                let active_model = self
                    .prefs
                    .model
                    .as_deref()
                    .or_else(|| self.lockbook_models_info.first().map(|m| m.id.as_str()));
                let running = active_model.and_then(|id| {
                    self.lockbook_models_info
                        .iter()
                        .find(|m| m.id == id)
                });
                let mut opts = vec![("Default".to_string(), None)];
                if let Some(model) = running {
                    for (l, v) in EFFORTS.iter().skip(1) {
                        if let Some(val) = v {
                            if model.efforts.iter().any(|e| e == val) {
                                opts.push(((*l).to_string(), Some((*val).to_string())));
                            }
                        }
                    }
                } else {
                    for (l, v) in EFFORTS.iter().skip(1) {
                        opts.push(((*l).to_string(), v.map(str::to_string)));
                    }
                }
                opts
            }
            _ => EFFORTS
                .iter()
                .map(|(l, v)| ((*l).to_string(), v.map(str::to_string)))
                .collect(),
        }
    }

    pub fn permission_options(
        &self,
    ) -> (&'static [(&'static str, Option<&'static str>)], &'static [(Option<&'static str>, &'static str)]) {
        match self.harness() {
            Harness::Codex => (&CODEX_PERMISSIONS, &CODEX_PERMISSION_TIPS),
            _ => (&PERMISSIONS, &PERMISSION_TIPS),
        }
    }

    pub fn effort_label(effort: &str) -> String {
        if let Some((label, _)) = EFFORTS.iter().find(|(_, v)| *v == Some(effort)) {
            return (*label).to_string();
        }
        let mut letters = effort.chars();
        match letters.next() {
            Some(first) => first.to_uppercase().chain(letters).collect(),
            None => String::new(),
        }
    }

    pub fn permission_label(mode: Option<&str>) -> String {
        PERMISSIONS
            .iter()
            .chain(&CODEX_PERMISSIONS)
            .find(|(_, value)| *value == mode)
            .map(|(label, _)| label.trim_end_matches(" permissions").to_string())
            .unwrap_or_else(|| mode.unwrap_or_default().to_string())
    }

    /// Select a model while clearing any effort unsupported by that Codex/Lockbook model.
    pub fn select_model(&mut self, model: Option<String>) {
        if model.as_deref() == Some(ADD_KEY) {
            self.keying = true;
            return;
        }
        let mut prefs = self.prefs.clone();
        let effort_ok = match (self.harness(), model.as_deref(), prefs.effort.as_deref()) {
            (_, _, None) => true,
            (Harness::Codex, Some(id), Some(e)) => self
                .codex_models
                .iter()
                .find(|m| m.id == id)
                .is_none_or(|m| m.efforts.iter().any(|x| x == e)),
            (Harness::Lockbook, Some(id), Some(e)) => self
                .lockbook_models_info
                .iter()
                .find(|m| m.id == id)
                .is_none_or(|m| m.efforts.iter().any(|x| x == e)),
            _ => true,
        };
        if !effort_ok {
            prefs.effort = None;
        }
        prefs.model = model;
        self.set_prefs(prefs);
    }

    /// The harness turns run with: the session's once it has begun, till then the one chosen.
    pub fn harness(&self) -> Harness {
        let named = match self.buffer.session() {
            Some(session) => Harness::named(session.harness),
            None => self.prefs.harness.as_deref().and_then(Harness::named),
        };
        named.unwrap_or_default()
    }

    /// The models the thread's harness can be asked for, the first being its own choice.
    pub fn models(&self) -> &'static [(&'static str, Option<&'static str>)] {
        match self.harness() {
            Harness::ClaudeCode => &MODELS,
            Harness::Codex => &[("Default", None)],
            Harness::Antigravity => &ANTIGRAVITY_MODELS,
            Harness::GrokBuild => &GROK_MODELS,
            Harness::Pi => pi_models(&self.pi),
            Harness::Lockbook => lockbook_models(None),
        }
    }

    pub fn has_session(&self) -> bool {
        self.buffer.session().is_some()
    }

    pub fn is_running(&self) -> bool {
        self.is_running
    }

    pub fn has_live_host(&self) -> bool {
        self.has_live_host
    }

    pub fn is_open_turn(&self, turn_id: Uuid) -> bool {
        self.open_turns.contains(&turn_id)
    }

    pub fn running_turn(&self) -> Option<Uuid> {
        self.running_turn
    }

    pub fn tasks(&self) -> &[TaskView] {
        &self.tasks
    }

    pub fn is_forking(&self) -> bool {
        self.is_forking
    }

    pub fn prefs(&self) -> &ThreadPrefs {
        &self.prefs
    }

    pub fn forked_from(&self) -> Option<(Uuid, Option<&str>)> {
        self.forked_from
            .as_ref()
            .map(|(id, name)| (*id, name.as_deref()))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, err: String) {
        self.supervisor.lock().unwrap().set_error(self.id, err);
        self.sync_from_supervisor();
    }

    pub fn clear_error(&mut self) {
        self.supervisor.lock().unwrap().clear_error(self.id);
        self.sync_from_supervisor();
    }

    pub fn queue(&self) -> &VecDeque<String> {
        &self.queue
    }

    pub fn remove_queued(&mut self, index: usize) {
        self.supervisor
            .lock()
            .unwrap()
            .remove_queued(self.id, index);
        self.sync_from_supervisor();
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

    pub fn composer(&self) -> &MdEdit {
        &self.composer
    }

    /// Process keyboard + workspace events for the thread composer before layout.
    /// Returns `true` if Send (Enter / Cmd+Enter) was pressed this frame.
    pub fn handle_composer_input(&mut self, ctx: &egui::Context, composer_id: Id) -> bool {
        use crate::show::InputStateExt as _;
        let completing = self.composer.emoji_completions.active
            || self.composer.link_completions.active
            || self.composer.language_completions.active;
        let focused = ctx.memory(|m| m.has_focus(composer_id));
        let has_ime_event =
            ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
        let composing = self.composer.renderer.ime_marked.is_some() || has_ime_event;
        let send = focused
            && !composing
            && ctx.input_mut(|i| {
                i.consume_key(Modifiers::COMMAND, Key::Enter)
                    || (!completing && i.consume_key_exact(Modifiers::NONE, Key::Enter))
            });
        if focused && !completing && !composing {
            let pressed = |key: Key| ctx.input(|i| i.key_pressed(key) && i.modifiers == Modifiers::NONE);
            let mut took = None;
            if pressed(Key::Escape) && self.keying {
                self.keying = false;
                took = Some(Key::Escape);
            } else if pressed(Key::Escape) && (self.editing.is_some() || self.is_running) {
                if self.editing.is_some() {
                    self.cancel_edit();
                } else {
                    self.stop();
                }
                took = Some(Key::Escape);
            } else if pressed(Key::ArrowUp) && self.recall_prompt(true) {
                took = Some(Key::ArrowUp);
            } else if pressed(Key::ArrowDown) && self.recall_prompt(false) {
                took = Some(Key::ArrowDown);
            }
            if let Some(key) = took {
                ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            }
        }
        // Enter sends, so Shift+Enter is this editor's Enter: it continues a list or a quote as
        // Enter does in a note, where a note's Shift+Enter would only break the line
        if focused {
            ctx.input_mut(|i| {
                for event in &mut i.events {
                    if let egui::Event::Key { key: Key::Enter, modifiers, .. } = event {
                        modifiers.shift = false;
                    }
                }
            });
        }
        let events = self.composer.drain_workspace_events(ctx);
        self.composer.event.internal_events.extend(events);
        let _ = self.composer.handle_input(ctx, composer_id);
        self.keep_draft(ctx);
        send
    }

    /// What's typed in the message box, taken out of it to send.
    /// Keeps any leading indentation on the first non-blank line intact (for pasted code blocks).
    pub fn take_message(&mut self) -> String {
        let text = normalize_message(&self.composer.renderer.buffer.current.text);
        if self.editing.is_none() {
            self.composer.set_text("");
            self.flush_draft();
        }
        text
    }

    /// Keeps what's typed once it has differed from what's kept for a moment.
    fn keep_draft(&mut self, ctx: &egui::Context) {
        if self.editing.is_some() {
            return;
        }
        if self.composer.renderer.buffer.current.text == self.draft_kept {
            self.draft_changed = None;
            return;
        }
        let now = ctx.input(|i| i.time);
        let waited = now - *self.draft_changed.get_or_insert(now);
        if waited >= DRAFT_SECS {
            self.flush_draft();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(DRAFT_SECS - waited));
        }
    }

    fn flush_draft(&mut self) {
        if self.editing.is_some() {
            return;
        }
        self.draft_changed = None;
        let text = &self.composer.renderer.buffer.current.text;
        if *text != self.draft_kept {
            self.draft_kept = text.clone();
            self.persistence.set_thread_draft(self.id, text);
        }
    }

    /// Puts the messages that waited behind a turn back in the message box, ahead of what's
    /// typed there: they won't be sent now, and they were typed all the same.
    fn unqueue(&mut self, mut parts: Vec<String>) {
        if parts.is_empty() {
            return;
        }
        let typed = self.composer.renderer.buffer.current.text.trim();
        if !typed.is_empty() {
            parts.push(typed.to_string());
        }
        fill(&mut self.composer, &parts.join("\n\n"));
        self.flush_draft();
    }

    pub fn rows_len(&self) -> usize {
        self.rows.len()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn row_state(&self, idx: usize, now: i64) -> State {
        self.state(&self.rows[idx].view, now)
    }

    pub fn row_mut(&mut self, idx: usize) -> &mut Row {
        &mut self.rows[idx]
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn is_comment_thread(&self) -> bool {
        self.buffer.is_comment_thread()
    }

    /// Resolve a `#msg=<id>` target (`<turn_uuid>` or 1-based `<N>`) to `(turn_id, 1-based num)`.
    pub fn resolve_message_id(&self, id: &str) -> Option<(Uuid, usize)> {
        let trimmed = id.trim();
        if let Ok(uuid) = Uuid::parse_str(trimmed) {
            return self
                .rows
                .iter()
                .position(|r| r.view.id == uuid)
                .map(|idx| (uuid, idx + 1));
        }
        if let Ok(num) = trimmed.parse::<usize>() {
            if num >= 1 {
                return self.rows.get(num - 1).map(|r| (r.view.id, num));
            }
        }
        None
    }

    /// 1-based turn index (`#msg=<N>`) for `turn_id`.
    pub fn turn_number(&self, turn_id: Uuid) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| r.view.id == turn_id)
            .map(|idx| idx + 1)
    }

    /// Record a pending deep-link reveal target (`#msg=<id>`) with an optional ~2.5s arrival wash.
    pub fn reveal_message(&mut self, id: &str, flash: bool) -> bool {
        self.reveal_message_fragment(id, None, flash)
    }

    /// Record a pending deep-link reveal target (`#msg=<id>`, optionally narrowed to a W3C
    /// Text-Fragment range) with an optional ~2.5s arrival wash.
    pub fn reveal_message_fragment(
        &mut self, id: &str, text_fragment: Option<TextFragmentSpec>, flash: bool,
    ) -> bool {
        if let Some((turn_id, msg_num)) = self.resolve_message_id(id) {
            self.reveal_turn = Some(turn_id);
            self.reveal_fragment = text_fragment.clone();
            self.active_msg_link = Some((turn_id, msg_num));
            self.active_msg_fragment = text_fragment.clone();
            self.pending_reveal = None;
            self.following = false;
            if flash {
                self.arrival_highlight =
                    Some((turn_id, text_fragment, web_time::Instant::now()));
            }
            self.ctx.request_repaint();
        } else {
            self.pending_reveal = Some((id.to_string(), text_fragment, flash));
        }
        true
    }

    /// Jump smoothly to `turn_id` with a warm-amber arrival wash (e.g. from Object Bar `#msg=N`).
    /// Preserves the active deep-link's Text-Fragment when jumping back to the same turn.
    pub fn jump_to_turn(&mut self, turn_id: Uuid, flash: bool) {
        let kept_frag = self
            .active_msg_link
            .filter(|(tid, _)| *tid == turn_id)
            .and_then(|_| self.active_msg_fragment.clone());
        self.jump_to_turn_fragment(turn_id, kept_frag, flash);
    }

    /// Jump smoothly to `turn_id` and (when `text_fragment` resolves) scroll & highlight that exact span.
    pub fn jump_to_turn_fragment(
        &mut self, turn_id: Uuid, text_fragment: Option<TextFragmentSpec>, flash: bool,
    ) {
        if let Some(msg_num) = self.turn_number(turn_id) {
            self.reveal_turn = Some(turn_id);
            self.reveal_fragment = text_fragment.clone();
            self.active_msg_link = Some((turn_id, msg_num));
            self.active_msg_fragment = text_fragment.clone();
            self.pending_reveal = None;
            self.following = false;
            if flash {
                self.arrival_highlight =
                    Some((turn_id, text_fragment, web_time::Instant::now()));
            }
            self.ctx.request_repaint();
        }
    }

    pub fn peek_reveal_turn(&self) -> Option<Uuid> {
        self.reveal_turn
    }

    pub fn peek_reveal_target(&self) -> Option<(Uuid, Option<TextFragmentSpec>)> {
        self.reveal_turn
            .map(|tid| (tid, self.reveal_fragment.clone()))
    }

    pub fn take_reveal_turn(&mut self) -> Option<Uuid> {
        self.reveal_fragment = None;
        self.reveal_turn.take()
    }

    pub fn take_reveal_target(&mut self) -> Option<(Uuid, Option<TextFragmentSpec>)> {
        let tid = self.reveal_turn.take()?;
        Some((tid, self.reveal_fragment.take()))
    }

    /// Normalized `0.0..=1.0` intensity and optional target Text-Fragment for the ~2.5s warm-amber
    /// deep-link arrival wash on `turn_id`.
    pub fn arrival_highlight_state(
        &mut self, turn_id: Uuid,
    ) -> Option<(f32, Option<TextFragmentSpec>)> {
        const HOLD_SECS: f32 = 1.0;
        const FADE_SECS: f32 = 1.5;
        const TOTAL_SECS: f32 = HOLD_SECS + FADE_SECS;

        let (target, frag, started) = self.arrival_highlight.as_ref()?;
        if *target != turn_id {
            return None;
        }
        let elapsed = started.elapsed().as_secs_f32();
        if elapsed >= TOTAL_SECS {
            self.arrival_highlight = None;
            return None;
        }
        let frag = frag.clone();
        self.ctx.request_repaint();
        let alpha = if elapsed <= HOLD_SECS {
            1.0
        } else {
            let t = ((elapsed - HOLD_SECS) / FADE_SECS).clamp(0.0, 1.0);
            // Smooth cubic ease-out fade.
            (1.0 - t).powi(3)
        };
        Some((alpha, frag))
    }

    /// Normalized `0.0..=1.0` intensity for the ~2.5s warm-amber deep-link arrival wash on `turn_id`.
    pub fn arrival_highlight_alpha(&mut self, turn_id: Uuid) -> f32 {
        self.arrival_highlight_state(turn_id)
            .map_or(0.0, |(alpha, _)| alpha)
    }

    pub fn active_msg_link(&self) -> Option<(Uuid, usize)> {
        self.active_msg_link
    }

    pub fn clear_active_msg_link(&mut self) {
        self.active_msg_link = None;
        self.active_msg_fragment = None;
        self.pending_reveal = None;
        self.reveal_turn = None;
        self.reveal_fragment = None;
        self.arrival_highlight = None;
    }

    /// Test / snapshot helper: override identity, active running turn, queue, or prefs.
    pub fn set_preview_identity(&mut self, me: impl Into<String>, device: impl Into<String>) {
        self.me = me.into();
        self.device = device.into();
    }

    pub fn set_preview_running(
        &mut self, turn: Option<Uuid>, writing: Option<Writing>, queued: Vec<String>,
    ) {
        self.supervisor
            .lock()
            .unwrap()
            .set_preview_running(self.id, turn, writing, queued);
        self.sync_from_supervisor();
    }

    pub fn stop(&mut self) {
        self.supervisor.lock().unwrap().stop(self.id);
        self.sync_from_supervisor();
    }

    /// Begins a thread from this one's record, for continuing it on this device.
    pub fn fork(&mut self) {
        self.supervisor
            .lock()
            .unwrap()
            .fork(self.id, self.device.clone());
        self.sync_from_supervisor();
    }

    fn model_belongs_to_harness(harness: Harness, model: &str) -> bool {
        match harness {
            Harness::ClaudeCode => MODELS.iter().any(|(_, v)| *v == Some(model)),
            Harness::Codex => {
                !model.contains('/')
                    && !model.starts_with("claude-")
                    && !lb_chat::apple::is(model)
                    && !MODELS.iter().any(|(_, v)| *v == Some(model))
                    && !ANTIGRAVITY_MODELS.iter().any(|(_, v)| *v == Some(model))
                    && !GROK_MODELS.iter().any(|(_, v)| *v == Some(model))
            }
            Harness::Antigravity => ANTIGRAVITY_MODELS.iter().any(|(_, v)| *v == Some(model)),
            Harness::GrokBuild => GROK_MODELS.iter().any(|(_, v)| *v == Some(model)),
            Harness::Pi => model.contains('/'),
            // Anthropic or Apple Foundation Models for Lockbook's own agent
            Harness::Lockbook => {
                lb_chat::apple::is(model)
                    || (!model.contains('/')
                        && !model.starts_with("gpt-")
                        && !MODELS.iter().any(|(_, v)| *v == Some(model))
                        && !ANTIGRAVITY_MODELS.iter().any(|(_, v)| *v == Some(model))
                        && !GROK_MODELS.iter().any(|(_, v)| *v == Some(model)))
            }
        }
    }

    fn sanitize_prefs_for_harness(harness: Harness, session_locked: bool, prefs: &mut ThreadPrefs) {
        if session_locked {
            prefs.harness = Some(harness.name().to_string());
        }
        if let Some(model) = prefs.model.as_deref() {
            if !Self::model_belongs_to_harness(harness, model) {
                prefs.model = None;
            }
        }
        if let Some(permission) = prefs.permission.as_deref() {
            let valid = match harness {
                Harness::Codex => CODEX_PERMISSIONS.iter().any(|(_, v)| *v == Some(permission)),
                _ => PERMISSIONS.iter().any(|(_, v)| *v == Some(permission)),
            };
            if !valid {
                prefs.permission = None;
            }
        }
    }

    fn reconcile_prefs(&mut self) {
        let harness = self.harness();
        let session_locked = self.buffer.session().is_some();
        Self::sanitize_prefs_for_harness(harness, session_locked, &mut self.prefs);
    }

    pub fn set_prefs(&mut self, mut prefs: ThreadPrefs) {
        let session_locked = self.buffer.session().is_some();
        let harness = if session_locked {
            self.harness()
        } else {
            prefs
                .harness
                .as_deref()
                .and_then(Harness::named)
                .unwrap_or_default()
        };
        Self::sanitize_prefs_for_harness(harness, session_locked, &mut prefs);
        self.persistence.set_thread_prefs(self.id, &prefs);
        self.supervisor
            .lock()
            .unwrap()
            .update_prefs(self.id, &prefs);
        self.prefs = prefs;
    }

    pub fn bookmarks(&self) -> &[Uuid] {
        &self.bookmarks
    }

    pub fn is_bookmarked(&self, turn: Uuid) -> bool {
        self.bookmarks.contains(&turn)
    }

    pub fn bookmark(&mut self, turn: Uuid) {
        let had = self.bookmarks.contains(&turn);
        self.bookmarks.push(turn);
        let rows = &self.rows;
        self.bookmarks
            .retain(|id| (!had || *id != turn) && rows.iter().any(|row| row.view.id == *id));
        self.persistence
            .set_thread_bookmarks(self.id, self.bookmarks.clone());
    }

    pub fn seek(&self) -> Option<(Uuid, u64)> {
        self.seek
    }

    pub fn set_seek(&mut self, seek: Option<(Uuid, u64)>) {
        self.seek = seek;
    }

    /// Consumes Alt+scroll wheel/trackpad events over `rect`, returning the number of marker
    /// detents stepped (`+` forward, `-` backward).
    pub fn take_marker_steps(&mut self, ui: &egui::Ui, rect: Rect) -> i32 {
        use egui::{MouseWheelSource, MouseWheelUnit, TouchPhase};
        const DETENT: f32 = 60.0;

        let over = ui.rect_contains_pointer(rect);
        let mut steps = 0;
        ui.input_mut(|i| {
            for event in &i.events {
                let egui::Event::MouseWheel { unit, delta, phase, source, modifiers } = *event
                else {
                    continue;
                };
                if source == MouseWheelSource::Momentum {
                    continue;
                }
                if !(over && modifiers.alt) {
                    self.detent = None;
                    continue;
                }
                let moved = -delta.x - delta.y;
                let moved = match (source, unit) {
                    (MouseWheelSource::Wheel, _) | (_, MouseWheelUnit::Page) => {
                        DETENT * f32::from(i8::from(moved > 0.0) - i8::from(moved < 0.0))
                    }
                    (_, MouseWheelUnit::Point) => moved,
                    (_, MouseWheelUnit::Line) => moved * DETENT,
                };
                let carried = self
                    .detent
                    .filter(|at| phase != TouchPhase::Start && at * moved >= 0.0);
                let travel = carried.unwrap_or(0.0) + moved;
                let whole = (travel / DETENT).trunc();
                steps += whole as i32;
                self.detent = Some(travel - whole * DETENT);
            }
            if self.detent.is_some() {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
            }
        });
        steps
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
        let mine = self.open_turns.contains(&view.id) || self.running_turn == Some(view.id);
        let taken = view.delivered.is_some()
            || view.from_task
            || !self.has_live_host
            || !view.steps.is_empty()
            || !view.answer.is_empty();
        match (mine, taken) {
            (true, true) => State::Running,
            (true, false) => State::Sent,
            // this device ran it and no longer is: the app closed under it
            (false, _) if here && !self.is_recovering => State::Quiet,
            (false, _) if now - view.last_activity > QUIET_MS => State::Quiet,
            (false, true) => State::Running,
            (false, false) => State::Sent,
        }
    }
}

/// Markdown in the transcript: drawn as a note draws it, and selected and copied like a note's
/// text, though it can't be edited. Lazily instantiates its `MdEdit` on first measure/draw so
/// off-screen or empty regions never allocate idle HTTP/layout resources.
pub struct Selectable {
    ctx: egui::Context,
    resources: Option<(Arc<RwLock<FileCache>>, ImageCache, Uuid)>,
    edit: Option<MdEdit>,
    image_cap: f32,
    pending_comment_spans: Vec<CommentSpanHighlight>,
    /// The last answer of [`Self::fit_width`], and the text and width it was for.
    fit: Option<(String, f32, f32)>,
    /// Where it drew last.
    pub rect: Rect,
}

impl Selectable {
    pub fn new(ctx: egui::Context) -> Self {
        Self::new_with_cap(ctx, ANSWER_IMAGE_CAP)
    }

    pub fn new_with_cap(ctx: egui::Context, image_cap: f32) -> Self {
        Self::new_lazy(ctx, image_cap, None)
    }

    fn new_lazy(
        ctx: egui::Context, image_cap: f32,
        resources: Option<(Arc<RwLock<FileCache>>, ImageCache, Uuid)>,
    ) -> Self {
        Self {
            ctx,
            resources,
            edit: None,
            image_cap,
            pending_comment_spans: Vec::new(),
            fit: None,
            rect: Rect::NOTHING,
        }
    }

    fn ensure_edit(&mut self) -> &mut MdEdit {
        if self.edit.is_none() {
            let mut edit = MdEdit::empty(self.ctx.clone());
            edit.renderer.readonly = true;
            // its own rect ends at its last line's box, and as a clip would cut that line's
            // descenders
            edit.clip_to_host = true;
            // what's written for it puts a blank line between every block, which isn't a row here
            edit.renderer.layout.close_blank_lines = true;
            // a rule across the column would read as the end of the message
            edit.renderer.layout.title_rule = false;
            // drawn at the height it was measured at, not at what shows of the thread
            edit.image_room = Some(self.image_cap);
            edit.renderer.set_viewport_height(self.image_cap);
            if let Some((files, images, id)) = &self.resources {
                edit.renderer.files = Arc::clone(files);
                edit.renderer.link_resolver =
                    Box::new(FileCacheLinkResolver::new(Arc::clone(files), *id));
                edit.renderer.embeds = Box::new(ImageEmbedResolver::new(images.clone(), *id));
            }
            edit.comment_spans = self.pending_comment_spans.clone();
            self.edit = Some(edit);
        }
        self.edit.as_mut().unwrap()
    }

    fn set(&mut self, md: &str) {
        let edit = self.ensure_edit();
        if edit.renderer.buffer.current.text != md {
            edit.set_text(md);
        }
    }

    /// How tall `md` draws at `width`.
    pub fn height(&mut self, md: &str, width: f32) -> f32 {
        let cap = self.image_cap;
        self.set(md);
        let edit = self.ensure_edit();
        edit.renderer.set_viewport_height(cap);
        edit.measure_height(width)
    }

    /// The least width, of at most `max`, that `md` draws at in as few rows as it does at
    /// `max`: what a plate drawn around it is as wide as. Found by drawing it, as nothing
    /// else wraps text where this does, and a width a little short of that wraps a row's last
    /// word under it.
    pub fn fit_width(&mut self, md: &str, max: f32) -> f32 {
        if let Some((text, for_max, width)) = &self.fit {
            if text == md && *for_max == max {
                return *width;
            }
        }
        let rows = self.height(md, max);
        let (mut short, mut fits) = (0.0, max);
        while fits - short > 1.0 {
            let mid = ((short + fits) / 2.0).floor();
            if self.height(md, mid) > rows { short = mid } else { fits = mid }
        }
        self.fit = Some((md.to_string(), max, fits));
        fits
    }

    /// Configure inline warm-amber comment span highlights for the next `show` pass.
    pub fn set_comment_spans(&mut self, spans: Vec<CommentSpanHighlight>) {
        self.pending_comment_spans = spans.clone();
        if let Some(edit) = &mut self.edit {
            edit.comment_spans = spans;
        }
    }

    /// Comment thread id clicked directly inside a highlighted comment span on the last `show`.
    pub fn clicked_comment_thread(&self) -> Option<Uuid> {
        self.edit.as_ref().and_then(|e| e.clicked_comment_thread)
    }

    /// Draws `md` at `top_left`, `width` across, and returns where it drew. `id` is its own
    /// among everything drawn this frame.
    pub fn show(
        &mut self, ui: &mut egui::Ui, id: Id, md: &str, top_left: egui::Pos2, width: f32,
    ) -> Rect {
        let height = self.height(md, width);
        let rect = Rect::from_min_size(top_left, egui::vec2(width, height));
        let edit = self.ensure_edit();
        // one selection at a time: it goes when something else is clicked into
        if !ui.memory(|m| m.has_focus(id)) {
            let (_, end) = edit.renderer.buffer.current.selection;
            edit.renderer.buffer.current.selection = (end, end);
        }
        let _ = edit.handle_input(ui.ctx(), id);
        edit.show(ui, rect, id);
        self.rect = rect;
        rect
    }

    /// What of it is selected, as markdown.
    pub fn selected(&self) -> &str {
        let Some(edit) = &self.edit else { return "" };
        let buffer = &edit.renderer.buffer;
        &buffer[buffer.current.selection]
    }

    /// Active non-empty selection as a UTF-8 byte range into the buffer text.
    pub fn selected_byte_range(&self) -> Option<Range<usize>> {
        let edit = self.edit.as_ref()?;
        let cur = &edit.renderer.buffer.current;
        let (a, b) = cur.selection;
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if lo == hi {
            return None;
        }
        let start = cur.segs.offset_to_byte(lo).0;
        let end = cur.segs.offset_to_byte(hi).0;
        (start < end && end <= cur.text.len()).then_some(start..end)
    }

    /// Screen rects covering `range` (UTF-8 byte range) from the last layout/show pass.
    pub fn byte_range_rects(&self, range: Range<usize>) -> Vec<Rect> {
        let Some(edit) = &self.edit else { return Vec::new() };
        if range.start >= range.end {
            return Vec::new();
        }
        let segs = &edit.renderer.buffer.current.segs;
        let last = segs.last_cursor_position();
        let start_g = segs.byte_to_char_floor(Byte(range.start)).clamp(0.into(), last);
        let end_g = segs.byte_to_char_ceil(Byte(range.end)).clamp(0.into(), last);
        if start_g >= end_g {
            return Vec::new();
        }
        edit.range_rects((start_g, end_g))
    }

    /// Collapse any active selection inside this selectable region.
    pub fn clear_selection(&mut self) {
        if let Some(edit) = &mut self.edit {
            let (_, end) = edit.renderer.buffer.current.selection;
            edit.renderer.buffer.current.selection = (end, end);
        }
    }
}

fn normalize_message(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let body = text.trim_end();
    let lead = body.len() - body.trim_start().len();
    let from = body[..lead].rfind('\n').map_or(0, |at| at + 1);
    body[from..].to_string()
}

/// Puts `text` in a message box with the cursor after it.
fn fill(composer: &mut MdEdit, text: &str) {
    composer.set_text(text);
    let end = composer.renderer.buffer.current.segs.last_cursor_position();
    composer.renderer.buffer.current.selection = (end, end);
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
    /// Sent to a live session and waiting for the harness to take it up (queued behind a running turn).
    Sent,
    Running,
    /// Never ended, and nothing is heard from it.
    Quiet,
    Ended(Outcome),
}

impl Drop for Thread {
    fn drop(&mut self) {
        // what's typed outlasts the tab
        self.flush_draft();
    }
}
