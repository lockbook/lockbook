//! A thread: one agent's session, kept as a document others can follow. A coding agent's (Claude
//! Code's, say, or Grok Build's) runs its messages on the device that began it; on any other, the
//! tab reads it and offers a fork to continue from. Lockbook's own is kept in the thread, and
//! takes messages on any device from anyone the thread is shared with.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, RwLock};

use egui::{Id, Rect};
use lb_rs::Uuid;
use lb_rs::model::thread::Buffer;
pub use lb_rs::model::thread::Outcome;
use lb_thread::render;
pub use lb_thread::render::{Step, Tool, TurnView, duration, model_name};
pub use lb_thread::{Harness, Writing};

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
/// The models the vault is set up to ask, for Lockbook's own agent, each asked for as
/// `provider/model`. They're read apart from the frames being drawn, again whenever a thread
/// opens; until the first reading there is only the vault's default.
fn lockbook_models(
    read: Option<&lb_rs::blocking::Lb>,
) -> &'static [(&'static str, Option<&'static str>)] {
    type Models = &'static [(&'static str, Option<&'static str>)];
    static MODELS: Mutex<Models> = Mutex::new(&[("Default", None)]);
    if let Some(lb) = read.cloned() {
        std::thread::spawn(move || {
            let offered = lb_chat::Provider::offered(&lb);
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

use crate::file_cache::FileCache;
use crate::resolvers::FileCacheLinkResolver;
use crate::tab::TabResources;
use crate::tab::markdown_editor::MdEdit;
use crate::workspace::{ThreadPrefs, WsPersistentStore};

pub mod supervisor;
use supervisor::RunConfig;
pub use supervisor::ThreadSupervisor;

#[cfg(test)]
mod tests;
mod view;

/// How long a turn on another device can go without a word before it reads as gone quiet. A
/// long build passes without one, so this is a guess at when to stop saying "working".
const QUIET_MS: i64 = 10 * 60 * 1000;
/// How long what's typed in the message box can go unkept. Keeping it writes a file, so typing
/// keeps it this often rather than on every key.
const DRAFT_SECS: f64 = 0.8;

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
    persistence: WsPersistentStore,
    supervisor: Arc<Mutex<ThreadSupervisor>>,
    /// Who and where this is, as the thread's lines name them.
    me: String,
    device: String,
    /// The Claude Code, Antigravity and Grok Build this device runs turns with.
    claude: PathBuf,
    antigravity: PathBuf,
    grok: PathBuf,
    pi: PathBuf,
    /// The folder the thread is in, as the vault names it: where Lockbook's own agent works.
    beside: String,
    /// The vault, and when its models were last read from it: they're set up in notes, which
    /// change under an open thread.
    core: lb_rs::blocking::Lb,
    models_read: std::time::Instant,

    buffer: Buffer,
    rows: Vec<Row>,
    composer: MdEdit,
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
    /// What's typed in the message box as this device last kept it, so that closing the tab or
    /// the app doesn't lose it.
    draft_kept: String,
    /// When what's typed first differed from what's kept.
    draft_changed: Option<f64>,
    /// Pending deep-link scroll target (`#msg=<turn_uuid>` or `#msg=<1-based-index>`).
    reveal_turn: Option<Uuid>,
    /// Unresolved `#msg=<id>` waiting for rows (e.g. from a sync reload).
    pending_reveal_id: Option<(String, bool)>,
    /// Active warm-amber arrival wash `(turn_id, started_at)` lasting ~2.5s.
    arrival_highlight: Option<(Uuid, web_time::Instant)>,
    /// Active deep-link target `(turn_id, 1-based turn number)` for the Object Bar chip.
    active_msg_link: Option<(Uuid, usize)>,
}

pub struct Row {
    pub view: TurnView,
    pub answer: Selectable,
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

impl Thread {
    pub fn new(bytes: &[u8], id: Uuid, res: &TabResources) -> Self {
        let mut composer = MdEdit::empty(res.ctx.clone());
        composer.renderer.files = Arc::clone(&res.files);
        composer.renderer.link_resolver =
            Box::new(FileCacheLinkResolver::new(Arc::clone(&res.files), id));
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
            persistence: res.persistence.clone(),
            supervisor: Arc::clone(&res.threads),
            me: res.account.username.clone(),
            device: lb_thread::device_name(),
            claude: Harness::ClaudeCode.find(),
            antigravity: Harness::Antigravity.find(),
            grok: Harness::GrokBuild.find(),
            pi: Harness::Pi.find(),
            beside: res
                .core
                .get_path_by_id(id)
                .map(|path| path[..path.rfind('/').map_or(0, |at| at + 1)].to_string())
                .unwrap_or_else(|_| "/".into()),
            buffer,
            rows: Vec::new(),
            composer,
            core: res.core.clone(),
            models_read: std::time::Instant::now(),
            text_rect: None,
            reported: (0, 0),
            prefs: initial_prefs,
            queue: VecDeque::new(),
            is_running: false,
            running_turn: None,
            is_forking: false,
            writing: None,
            error: None,
            synced_lines_version: 0,
            picking: None,
            forked_from: None,
            following: true,
            draft_kept: draft,
            draft_changed: None,
            reveal_turn: None,
            pending_reveal_id: None,
            arrival_highlight: None,
            active_msg_link: None,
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
        thread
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
        self.is_forking = snap.is_forking;
        self.writing = snap.writing;
        self.error = snap.error;
        self.queue = snap.queue;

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

    fn rebuild(&mut self) {
        let mut rows: HashMap<Uuid, Row> = self.rows.drain(..).map(|r| (r.view.id, r)).collect();
        for view in render::turns(&self.buffer) {
            let row = match rows.remove(&view.id) {
                Some(row) => Row { view, ..row },
                None => {
                    let mut answer = Selectable::new(self.ctx.clone());
                    answer.edit.renderer.files = Arc::clone(&self.files);
                    answer.edit.renderer.link_resolver =
                        Box::new(FileCacheLinkResolver::new(Arc::clone(&self.files), self.id));
                    Row { view, answer, fold: Fold::default(), trace: Rect::NOTHING }
                }
            };
            self.rows.push(row);
        }
        if let Some((ref id, flash)) = self.pending_reveal_id.clone() {
            if let Some((turn_id, msg_num)) = self.resolve_message_id(id) {
                self.reveal_turn = Some(turn_id);
                self.active_msg_link = Some((turn_id, msg_num));
                self.pending_reveal_id = None;
                self.following = false;
                if flash {
                    self.arrival_highlight = Some((turn_id, web_time::Instant::now()));
                }
            }
        }
        if let Some((tid, _)) = self.active_msg_link {
            if let Some(num) = self.turn_number(tid) {
                self.active_msg_link = Some((tid, num));
            }
        }
    }

    /// Sends `text`, or queues it behind the turn of mine that's running.
    pub fn send(&mut self, text: String) {
        self.reconcile_prefs();
        self.persistence.set_thread_prefs(self.id, &self.prefs);
        let harness = self.harness();
        let program = match harness {
            Harness::ClaudeCode => self.claude.clone(),
            Harness::Antigravity => self.antigravity.clone(),
            Harness::GrokBuild => self.grok.clone(),
            Harness::Pi => self.pi.clone(),
            Harness::Lockbook => PathBuf::new(),
        };
        let config = self.dir().map(|dir| RunConfig {
            dir,
            harness,
            program,
            device: self.device.clone(),
            prefs: self.prefs.clone(),
        });
        self.supervisor.lock().unwrap().send(self.id, text, config);
        self.sync_from_supervisor();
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

    /// Pump background runner, folder picker, and fork task for this frame.
    /// Returns a newly forked thread id if one just completed.
    pub fn pump_frame(&mut self) -> Option<Uuid> {
        let is_active = !self.embedded && !self.in_preview;
        let stale = self.models_read.elapsed() > std::time::Duration::from_secs(5);
        if is_active && stale && self.harness() == Harness::Lockbook {
            self.models_read = std::time::Instant::now();
            lockbook_models(Some(&self.core));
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

    pub fn running_turn(&self) -> Option<Uuid> {
        self.running_turn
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

    /// Process keyboard + workspace events for the thread composer before layout.
    /// Returns `true` if Send (Enter / Cmd+Enter) was pressed this frame.
    pub fn handle_composer_input(&mut self, ctx: &egui::Context, composer_id: Id) -> bool {
        use crate::show::InputStateExt as _;
        let completing = self.composer.emoji_completions.active
            || self.composer.link_completions.active
            || self.composer.language_completions.active;
        let focused = ctx.memory(|m| m.has_focus(composer_id));
        let send = focused
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                    || (!completing && i.consume_key_exact(egui::Modifiers::NONE, egui::Key::Enter))
            });
        // Enter sends, so Shift+Enter is this editor's Enter: it continues a list or a quote as
        // Enter does in a note, where a note's Shift+Enter would only break the line
        if focused {
            ctx.input_mut(|i| {
                for event in &mut i.events {
                    if let egui::Event::Key { key: egui::Key::Enter, modifiers, .. } = event {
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
    pub fn take_message(&mut self) -> String {
        let text = self
            .composer
            .renderer
            .buffer
            .current
            .text
            .trim()
            .to_string();
        self.composer.set_text("");
        self.flush_draft();
        text
    }

    /// Keeps what's typed once it has differed from what's kept for a moment.
    fn keep_draft(&mut self, ctx: &egui::Context) {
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
        if let Some((turn_id, msg_num)) = self.resolve_message_id(id) {
            self.reveal_turn = Some(turn_id);
            self.active_msg_link = Some((turn_id, msg_num));
            self.pending_reveal_id = None;
            self.following = false;
            if flash {
                self.arrival_highlight = Some((turn_id, web_time::Instant::now()));
            }
            self.ctx.request_repaint();
        } else {
            self.pending_reveal_id = Some((id.to_string(), flash));
        }
        true
    }

    /// Jump smoothly to `turn_id` with a warm-amber arrival wash (e.g. from sidecar `Jump ↗`).
    pub fn jump_to_turn(&mut self, turn_id: Uuid, flash: bool) {
        if let Some(msg_num) = self.turn_number(turn_id) {
            self.reveal_turn = Some(turn_id);
            self.active_msg_link = Some((turn_id, msg_num));
            self.pending_reveal_id = None;
            self.following = false;
            if flash {
                self.arrival_highlight = Some((turn_id, web_time::Instant::now()));
            }
            self.ctx.request_repaint();
        }
    }

    pub fn peek_reveal_turn(&self) -> Option<Uuid> {
        self.reveal_turn
    }

    pub fn take_reveal_turn(&mut self) -> Option<Uuid> {
        self.reveal_turn.take()
    }

    /// Normalized `0.0..=1.0` intensity for the ~2.5s warm-amber deep-link arrival wash on `turn_id`.
    pub fn arrival_highlight_alpha(&mut self, turn_id: Uuid) -> f32 {
        const HOLD_SECS: f32 = 1.0;
        const FADE_SECS: f32 = 1.5;
        const TOTAL_SECS: f32 = HOLD_SECS + FADE_SECS;

        let Some((target, started)) = self.arrival_highlight else {
            return 0.0;
        };
        if target != turn_id {
            return 0.0;
        }
        let elapsed = started.elapsed().as_secs_f32();
        if elapsed >= TOTAL_SECS {
            self.arrival_highlight = None;
            return 0.0;
        }
        self.ctx.request_repaint();
        if elapsed <= HOLD_SECS {
            1.0
        } else {
            let t = ((elapsed - HOLD_SECS) / FADE_SECS).clamp(0.0, 1.0);
            // Smooth cubic ease-out fade.
            (1.0 - t).powi(3)
        }
    }

    pub fn active_msg_link(&self) -> Option<(Uuid, usize)> {
        self.active_msg_link
    }

    pub fn clear_active_msg_link(&mut self) {
        self.active_msg_link = None;
        self.pending_reveal_id = None;
        self.reveal_turn = None;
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
            Harness::Antigravity => ANTIGRAVITY_MODELS.iter().any(|(_, v)| *v == Some(model)),
            Harness::GrokBuild => GROK_MODELS.iter().any(|(_, v)| *v == Some(model)),
            Harness::Pi => model.contains('/'),
            // one of the vault's, named with the provider it's set up under
            Harness::Lockbook => model.contains('/'),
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
        match self.running_turn {
            Some(turn) if turn == view.id => State::Running,
            // this device ran it and no longer is: the app closed under it
            _ if here => State::Quiet,
            _ if now - view.last_activity > QUIET_MS => State::Quiet,
            _ => State::Running,
        }
    }
}

/// Markdown in the transcript: drawn as a note draws it, and selected and copied like a note's
/// text, though it can't be edited.
pub struct Selectable {
    edit: MdEdit,
    /// Where it drew last.
    pub rect: Rect,
}

impl Selectable {
    pub fn new(ctx: egui::Context) -> Self {
        let mut edit = MdEdit::empty(ctx);
        edit.renderer.readonly = true;
        // its own rect ends at its last line's box, and as a clip would cut that line's
        // descenders
        edit.clip_to_host = true;
        // what's written for it puts a blank line between every block, which isn't a row here
        edit.renderer.layout.close_blank_lines = true;
        // a rule across the column would read as the end of the message
        edit.renderer.layout.title_rule = false;
        Self { edit, rect: Rect::NOTHING }
    }

    fn set(&mut self, md: &str) {
        if self.edit.renderer.buffer.current.text != md {
            self.edit.set_text(md);
        }
    }

    /// How tall `md` draws at `width`.
    pub fn height(&mut self, md: &str, width: f32) -> f32 {
        self.set(md);
        self.edit.measure_height(width)
    }

    /// Draws `md` at `top_left`, `width` across, and returns where it drew. `id` is its own
    /// among everything drawn this frame.
    pub fn show(
        &mut self, ui: &mut egui::Ui, id: Id, md: &str, top_left: egui::Pos2, width: f32,
    ) -> Rect {
        let height = self.height(md, width);
        let rect = Rect::from_min_size(top_left, egui::vec2(width, height));
        // one selection at a time: it goes when something else is clicked into
        if !ui.memory(|m| m.has_focus(id)) {
            let (_, end) = self.edit.renderer.buffer.current.selection;
            self.edit.renderer.buffer.current.selection = (end, end);
        }
        let _ = self.edit.handle_input(ui.ctx(), id);
        self.edit.show(ui, rect, id);
        self.rect = rect;
        rect
    }

    /// What of it is selected, as markdown.
    pub fn selected(&self) -> &str {
        let buffer = &self.edit.renderer.buffer;
        &buffer[buffer.current.selection]
    }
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
