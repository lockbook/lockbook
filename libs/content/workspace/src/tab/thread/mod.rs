//! A thread: an agent's session, kept as a document others can follow. Claude Code's messages run
//! on the device that began it; on any other, the tab reads it and offers a fork to continue from.
//! Lockbook's own agent runs wherever a message is sent from.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use egui::{Id, Pos2, Rect};
use lb_chat::{ModelInfo, Provider};
use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Buffer, Item, Line, Outcome, TaskStatus};
use lb_thread::render::{self, TaskView, TurnView};
use lb_thread::{
    Account, Answer, Approval, Command, Event, Fetch, Harness, Me, Method, Model, Options, Signing,
    Update, Writing,
};
use lb_ui::compositions::thread::machine::{self, ThreadCommand, ThreadMachine};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::file_cache::{FileCache, FilesExt as _};
use crate::resolvers::image_embed::ImageEmbedResolver;
use crate::resolvers::{LinkResolver, ResolvedLink, ThreadLinkResolver, ThreadLinkSnapshot};
use crate::tab::TabResources;
use crate::tab::markdown_editor::{MdEdit, MdRender};
use crate::widgets::image_cache::ImageCache;
use crate::workspace::{SendShortcut, ThreadPrefs, WsPersistentStore};

pub mod supervisor;
mod surface;
#[cfg(test)]
mod tests;
mod tools;
mod ui_bridge;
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
    /// Resources for live [`crate::tab::markdown_editor::widget::inline::tab_embed::TabEmbeds`]
    /// inside thread replies and prompts (`None` when disabled by an outer embed card).
    tab_res: Option<TabResources>,
    /// Ancestor document chain for `TabEmbeds` cycle and depth guards.
    tab_embed_path: Vec<Uuid>,
    /// Who and where this is, as the thread's lines name them.
    me: String,
    device: String,
    /// The Claude Code this device runs turns with.
    claude: PathBuf,
    codex: PathBuf,
    antigravity: PathBuf,
    installed_cache: [bool; 3],
    updatable_cache: [bool; 3],
    probing_harnesses: Option<Receiver<HarnessSnapshot>>,
    probing_single: Option<Receiver<(Harness, HarnessInfo)>>,
    opening_terminal: Option<Receiver<Result<(), String>>>,
    sessions: Option<PathBuf>,
    models: Vec<ModelInfo>,
    codex_models: Vec<Model>,
    listing: Option<Receiver<Vec<Model>>>,
    listed: bool,
    antigravity_models: Vec<Model>,
    agy_listing: Option<Receiver<Vec<Model>>>,
    agy_listed: bool,
    downloading: Option<Downloading>,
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
    chatgpt_status: lb_chat::chatgpt::Status,
    chatgpt_auth_gen: u64,
    /// `(signed_in_before, started_at, last_checked)` while waiting for a ChatGPT sign-in/out flow.
    chatgpt_watch: Option<(bool, Instant, Instant)>,

    buffer: Buffer,
    rows: Vec<Row>,
    tasks: Vec<TaskView>,
    has_local_refs: bool,
    artifact_modal: Option<ArtifactModal>,
    asking: Option<Asking>,
    reviewing: Option<Asking>,
    approval_code: MdEdit,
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
    closing_runs: Vec<JoinHandle<()>>,
    threads: Threads,
    recovering: Option<Receiver<Vec<Line>>>,
    /// An in-place harness switch running off the UI thread.
    handoffing: Option<Receiver<HandoffOutcome>>,
    /// Mid-thread harness switch deferred until the next message sends (avoids empty `Body::Session` clutter).
    pending_harness: Option<Harness>,
    /// Modal for claiming an idle `Host::Elsewhere` thread in place on this device.
    continue_modal: Option<ContinueHereModal>,
    /// Background `/clear` session boundary persistence.
    clearing: Option<Receiver<Result<Vec<u8>, String>>>,
    /// Cached `(dir, is_git_repo)` probed off-thread so the UI thread performs no filesystem IO.
    git_repo_cache: Option<(PathBuf, bool)>,
    probing_git_repo: Option<Receiver<(PathBuf, bool)>>,
    /// The part of the reply being written now.
    writing: Option<Writing>,
    /// What went wrong last, until dismissed or the next send.
    error: Option<String>,
    /// Whether the error note is expanded inline to show its full text.
    error_expanded: bool,
    /// Touch-sized model/agent/permissions sheet state on iOS & Android.
    touch_menu: Option<TouchMenu>,
    /// The folder dialog, while it's up.
    picking: Option<Receiver<(Option<PathBuf>, crate::NativeFileDialogGuard)>>,
    /// A fork of this thread being made, to open once it is.
    forking: Option<Receiver<Result<Uuid, String>>>,
    /// The thread this one was forked from, by name where this device has it.
    forked_from: Option<(Uuid, Option<String>)>,
    /// The view sat at the newest line last frame.
    following: bool,
    /// Last vertical scroll offset, synced deterministically from `sticky_viewport`.
    last_scroll_offset: f32,
    /// Monotonic counter incremented when thread link/artifact bindings rebuild so
    /// [`ImageEmbedResolver::seq`] invalidates cached embed layouts.
    embed_gen: u64,

    // `lb-ui` 3-phase retained states and previous-frame layouts.
    machine: ThreadMachine,
    theme_cache: ui_bridge::ThemeCache,
    kb_focus_visible: bool,
    viewport_ui: lb_ui::containers::sticky_viewport::State,
    last_viewport: Option<lb_ui::containers::sticky_viewport::Layout>,
    last_content_height: f32,
    last_turn_ys: Vec<(usize, f32)>,
    minimap_ui: lb_ui::compositions::thread::turn_minimap::State,
    last_minimap: Option<lb_ui::compositions::thread::turn_minimap::Layout>,
    approval_ui: lb_ui::compositions::thread::approval_deck::State,
    last_approval_layout: Option<lb_ui::compositions::thread::approval_deck::Layout>,
    approval_scroll: lb_ui::containers::scroll::State,
    approval_scroll_id: Option<String>,
    last_approval_scroll: Option<lb_ui::containers::scroll::Layout>,
    review_scroll: lb_ui::containers::scroll::State,
    last_review_scroll: Option<lb_ui::containers::scroll::Layout>,
    touch_menu_scroll: lb_ui::containers::scroll::State,
    touch_menu_scroll_tag: u8,
    last_touch_menu_scroll: Option<lb_ui::containers::scroll::Layout>,
    settings_scroll_x: f32,
    artifact_scroll: lb_ui::containers::scroll::State,
    last_artifact_scroll: Option<lb_ui::containers::scroll::Layout>,
    artifact_cbs: Vec<lb_ui::primitives::checkbox::State>,
    last_artifact_cbs: Vec<Option<lb_ui::primitives::checkbox::Layout>>,
    error_banner: lb_ui::compositions::thread::status_banner::State,
    error_expand_interact: lb_ui::primitives::Interact,
    last_error_layout: Option<lb_ui::compositions::thread::status_banner::Layout>,
    updated_banner: lb_ui::compositions::thread::status_banner::State,
    last_updated_layout: Option<lb_ui::compositions::thread::status_banner::Layout>,
    pending_banner: lb_ui::compositions::thread::status_banner::State,
    last_pending_layout: Option<lb_ui::compositions::thread::status_banner::Layout>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ModelOverflow {
    Harness,
    ChatGpt,
    Anthropic,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TouchMenu {
    Model,
    Agents,
    MoreModels(ModelOverflow),
    Auth,
}

struct ContinueHereModal {
    harness: Harness,
    dir: Option<PathBuf>,
    picking: Option<Receiver<(Option<PathBuf>, crate::NativeFileDialogGuard)>>,
}

struct InlineEdit {
    turn: Uuid,
    field: MdEdit,
    rect: Rect,
}

struct Row {
    view: TurnView,
    prompt: MdEdit,
    answer: MdEdit,
    /// Read-only Markdown renderers for intermediate `Step::Said` assistant messages (keyed by step index).
    said: HashMap<usize, MdEdit>,
    /// Read-only Markdown renderer for `remark` (prior `view.answer` while new text streams).
    remark: Option<MdEdit>,
    shots: HashMap<String, MdEdit>,
    opened: HashSet<String>,
    area: Rect,
    /// Where the open trace drew last frame.
    trace: Rect,
    bubble: lb_ui::compositions::thread::message_bubble::State,
    last_bubble: Option<lb_ui::compositions::thread::message_bubble::Layout>,
    queued_banner: lb_ui::compositions::thread::status_banner::State,
    last_queued: Option<lb_ui::compositions::thread::status_banner::Layout>,
    trace_ui: lb_ui::compositions::thread::work_trace::State,
    last_trace: Option<lb_ui::compositions::thread::work_trace::Layout>,
    cached_closed_trace:
        Option<(u32, u32, String, lb_ui::compositions::thread::work_trace::Layout)>,
    cached_quiet_header: Option<(u32, u32, String, lb_ui::tokens::ShapedText)>,
    reply_ui: lb_ui::compositions::thread::assistant_reply::State,
    last_reply: Option<lb_ui::compositions::thread::assistant_reply::Layout>,
}

impl Row {
    fn for_each_reader_mut(&mut self, mut f: impl FnMut(&mut MdEdit)) {
        f(&mut self.prompt);
        f(&mut self.answer);
        for reader in self.said.values_mut() {
            f(reader);
        }
        if let Some(remark) = &mut self.remark {
            f(remark);
        }
        for shot in self.shots.values_mut() {
            f(shot);
        }
    }

    fn any_reader(&self, mut f: impl FnMut(&MdEdit) -> bool) -> bool {
        f(&self.prompt)
            || f(&self.answer)
            || self.said.values().any(&mut f)
            || self.remark.as_ref().is_some_and(&mut f)
            || self.shots.values().any(f)
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Asking {
    path: String,
    reason: String,
    write: bool,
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
    harness: Harness,
    done: Option<Receiver<Result<Update, String>>>,
}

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

type HandoffOutcome = Result<(Harness, Option<PathBuf>, Vec<u8>), String>;

#[derive(Clone)]
struct HarnessInfo {
    path: PathBuf,
    installed: bool,
    updatable: bool,
}

#[derive(Clone)]
struct HarnessSnapshot {
    claude: HarnessInfo,
    codex: HarnessInfo,
    antigravity: HarnessInfo,
}

fn harness_cache() -> &'static RwLock<Option<HarnessSnapshot>> {
    static CACHE: OnceLock<RwLock<Option<HarnessSnapshot>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(None))
}

fn probe_one_harness(harness: Harness, path: PathBuf) -> HarnessInfo {
    let installed = path.is_file();
    let updatable = installed && harness.updatable(&path);
    HarnessInfo { path, installed, updatable }
}

fn probe_all_harnesses() -> HarnessSnapshot {
    let snapshot = HarnessSnapshot {
        claude: probe_one_harness(Harness::ClaudeCode, lb_thread::find_claude()),
        codex: probe_one_harness(Harness::Codex, lb_thread::find_codex()),
        antigravity: probe_one_harness(Harness::Antigravity, lb_thread::find_antigravity()),
    };
    if let Ok(mut guard) = harness_cache().write() {
        *guard = Some(snapshot.clone());
    }
    snapshot
}

fn update_harness_cache_entry(harness: Harness, info: &HarnessInfo) {
    if let Ok(mut guard) = harness_cache().write() {
        if let Some(snap) = guard.as_mut() {
            match harness {
                Harness::ClaudeCode => snap.claude = info.clone(),
                Harness::Codex => snap.codex = info.clone(),
                Harness::Antigravity => snap.antigravity = info.clone(),
            }
        }
    }
}

fn cached_device_name() -> String {
    if let Ok(named) = std::env::var("LOCKBOOK_DEVICE") {
        if !named.is_empty() {
            return named;
        }
    }
    static DEVICE: OnceLock<String> = OnceLock::new();
    DEVICE.get_or_init(lb_thread::device_name).clone()
}

struct ArtifactImportSummary {
    bytes: Vec<u8>,
    imported: usize,
    reused: usize,
    failed: usize,
}

struct ArtifactScanResult {
    candidates: Vec<lb_thread::ArtifactCandidate>,
    conflicts: HashSet<PathBuf>,
}

struct ArtifactModal {
    state: ArtifactModalState,
}

enum ArtifactModalState {
    Scanning(Receiver<ArtifactScanResult>),
    Ready { items: Vec<(lb_thread::ArtifactCandidate, bool)>, conflicts: HashSet<PathBuf> },
    Importing(Receiver<Result<ArtifactImportSummary, String>>),
}

fn wire(
    renderer: &mut MdRender, files: &Arc<RwLock<FileCache>>, images: &ImageCache, id: Uuid,
    cap: f32, link_resolver: ThreadLinkResolver, embed_gen: u64,
) {
    renderer.files = Arc::clone(files);
    renderer.link_resolver = Box::new(link_resolver.clone());
    renderer.embeds =
        Box::new(ImageEmbedResolver::new(images.clone(), id).with_thread_links(link_resolver, embed_gen));
    renderer.image_cap = Some(cap);
}

const COMPOSER_TEXT_SIZE: f32 = 15.0;

struct Offered {
    models: Option<Vec<ModelInfo>>,
    keyed: bool,
    chatgpt: lb_chat::chatgpt::Status,
    error: Option<String>,
}

impl Thread {
    pub fn new(bytes: &[u8], id: Uuid, res: &TabResources, embedded: bool) -> Self {
        let me = res.account.username.clone();
        let device = match cfg!(any(target_os = "ios", target_os = "android")) {
            true => res.persistence.clone().get_device(),
            false => cached_device_name(),
        };
        let buffer = Buffer::new(bytes);

        let mut composer = MdEdit::scrollable_field(res.ctx.clone(), COMPOSER_TEXT_SIZE);
        let composer_resolver = ThreadLinkResolver::from_buffer(
            Arc::clone(&res.files),
            id,
            &buffer,
            &me,
            &device,
            None,
        );
        wire(
            &mut composer.renderer,
            &res.files,
            &res.images,
            id,
            COMPOSER_IMAGE,
            composer_resolver,
            0,
        );
        composer.file_id = id;

        let threads = Supervisor::of(&res.ctx);
        let run = (!embedded)
            .then(|| threads.lock().unwrap().claim(id))
            .flatten();
        let cached_harnesses = harness_cache().read().ok().and_then(|g| g.clone());
        let (claude, codex, antigravity, installed_cache, updatable_cache, probing_harnesses) =
            match cached_harnesses {
                Some(snap) => (
                    snap.claude.path,
                    snap.codex.path,
                    snap.antigravity.path,
                    [snap.claude.installed, snap.codex.installed, snap.antigravity.installed],
                    [snap.claude.updatable, snap.codex.updatable, snap.antigravity.updatable],
                    None,
                ),
                None => (
                    PathBuf::new(),
                    PathBuf::new(),
                    PathBuf::new(),
                    [false; 3],
                    [false; 3],
                    Some(spawn(&res.ctx, probe_all_harnesses)),
                ),
            };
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
            tab_res: Some(res.clone()),
            tab_embed_path: vec![id],
            me,
            device,
            claude,
            codex,
            antigravity,
            installed_cache,
            updatable_cache,
            probing_harnesses,
            probing_single: None,
            opening_terminal: None,
            sessions: None,
            models: Vec::new(),
            codex_models: Vec::new(),
            listing: None,
            listed: false,
            antigravity_models: Vec::new(),
            agy_listing: None,
            agy_listed: false,
            downloading: None,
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
            chatgpt_status: lb_chat::chatgpt::Status::default(),
            chatgpt_auth_gen: lb_chat::chatgpt::auth_generation(),
            chatgpt_watch: None,
            buffer,
            rows: Vec::new(),
            tasks: Vec::new(),
            has_local_refs: false,
            artifact_modal: None,
            asking: None,
            reviewing: None,
            approval_code: MdEdit::measured_prose(res.ctx.clone()),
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
            closing_runs: Vec::new(),
            threads,
            recovering: None,
            handoffing: None,
            pending_harness: None,
            continue_modal: None,
            clearing: None,
            git_repo_cache: None,
            probing_git_repo: None,
            writing: None,
            error: None,
            error_expanded: false,
            touch_menu: None,
            picking: None,
            forking: None,
            forked_from: None,
            following: true,
            last_scroll_offset: 0.0,
            embed_gen: 0,
            machine: ThreadMachine::new(),
            theme_cache: ui_bridge::ThemeCache::default(),
            kb_focus_visible: false,
            viewport_ui: lb_ui::containers::sticky_viewport::State::with_detent(0.0),
            last_viewport: None,
            last_content_height: 0.0,
            last_turn_ys: Vec::new(),
            minimap_ui: lb_ui::compositions::thread::turn_minimap::State::new(),
            last_minimap: None,
            approval_ui: lb_ui::compositions::thread::approval_deck::State::new(),
            last_approval_layout: None,
            approval_scroll: lb_ui::containers::scroll::State::new(),
            approval_scroll_id: None,
            last_approval_scroll: None,
            review_scroll: lb_ui::containers::scroll::State::new(),
            last_review_scroll: None,
            touch_menu_scroll: lb_ui::containers::scroll::State::new(),
            touch_menu_scroll_tag: 0,
            last_touch_menu_scroll: None,
            settings_scroll_x: 0.0,
            artifact_scroll: lb_ui::containers::scroll::State::new(),
            last_artifact_scroll: None,
            artifact_cbs: Vec::new(),
            last_artifact_cbs: Vec::new(),
            error_banner: lb_ui::compositions::thread::status_banner::State::new(),
            error_expand_interact: lb_ui::primitives::Interact::new(),
            last_error_layout: None,
            updated_banner: lb_ui::compositions::thread::status_banner::State::new(),
            last_updated_layout: None,
            pending_banner: lb_ui::compositions::thread::status_banner::State::new(),
            last_pending_layout: None,
        };
        thread.forked_from = thread.buffer.fork().map(|fork| {
            let name = res.files.read().ok().and_then(|files| {
                files.get_by_id(fork.thread).map(|file| {
                    let name = file.name.strip_suffix(".thread").unwrap_or(&file.name);
                    name.to_string()
                })
            });
            (fork.thread, name)
        });
        thread.rebuild();
        thread.recover();
        thread
    }

    pub(crate) fn set_tab_embed_context(&mut self, path: Vec<Uuid>, res: Option<TabResources>) {
        self.tab_embed_path = path;
        self.tab_res = res;
        for row in self.rows.iter_mut().chain(&mut self.sending) {
            let path = self.tab_embed_path.clone();
            let res = self.tab_res.clone();
            row.for_each_reader_mut(|reader| {
                reader.renderer.tab_embeds.path = path.clone();
                reader.renderer.tab_embeds.res = res.clone();
            });
        }
    }

    pub fn settled(&self) -> bool {
        !self
            .rows
            .iter()
            .chain(&self.sending)
            .any(|row| row.any_reader(|r| r.renderer.tab_embeds.pending()))
    }

    fn thread_link_resolver(&self, turn: Option<Uuid>) -> ThreadLinkResolver {
        ThreadLinkResolver::from_buffer(
            Arc::clone(&self.files),
            self.id,
            &self.buffer,
            &self.me,
            &self.device,
            turn,
        )
    }

    /// Takes a newer version of the document, keeping lines of this device's that it lacks yet.
    pub fn reload(&mut self, bytes: &[u8]) {
        self.buffer = Buffer::new(&Buffer::merge(b"", &self.buffer.serialize(), bytes));
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.embed_gen = self.embed_gen.wrapping_add(1);
        let link_snap = ThreadLinkSnapshot::from_buffer(&self.buffer, &self.me, &self.device);
        let composer_resolver = link_snap.resolver_for_turn(Arc::clone(&self.files), self.id, None);
        self.composer.renderer.link_resolver = Box::new(composer_resolver.clone());
        self.composer.renderer.embeds = Box::new(
            ImageEmbedResolver::new(self.images.clone(), self.id)
                .with_thread_links(composer_resolver, self.embed_gen),
        );
        let mut rows: HashMap<Uuid, Row> = self.rows.drain(..).map(|r| (r.view.id, r)).collect();
        for view in render::turns(&self.buffer) {
            let turn_id = view.id;
            let resolver =
                link_snap.resolver_for_turn(Arc::clone(&self.files), self.id, Some(turn_id));
            let mut row = match rows.remove(&turn_id) {
                Some(mut row) => {
                    row.view = view;
                    row.for_each_reader_mut(|reader| {
                        reader.renderer.link_resolver = Box::new(resolver.clone());
                        reader.renderer.embeds = Box::new(
                            ImageEmbedResolver::new(self.images.clone(), self.id)
                                .with_thread_links(resolver.clone(), self.embed_gen),
                        );
                    });
                    row
                }
                None => self.row_with_resolver(view, resolver.clone()),
            };
            let mut active_said: HashSet<usize> = HashSet::new();
            for (idx, step) in row.view.steps.iter().enumerate() {
                match step {
                    render::Step::Tool(tool) => {
                        if !tool.pictures.is_empty() && !row.shots.contains_key(&tool.id) {
                            row.shots.insert(
                                tool.id.clone(),
                                self.shot_reader_with_resolver(resolver.clone()),
                            );
                        }
                    }
                    render::Step::Said(_) => {
                        active_said.insert(idx);
                        row.said
                            .entry(idx)
                            .or_insert_with(|| self.reader_with_resolver(resolver.clone()));
                    }
                    render::Step::Thought(_) | render::Step::Note(_) => {}
                }
            }
            row.said.retain(|idx, _| active_said.contains(idx));
            self.rows.push(row);
        }
        if let Some(turn) = self.editing.as_ref().map(|edit| edit.turn) {
            let resolver =
                link_snap.resolver_for_turn(Arc::clone(&self.files), self.id, Some(turn));
            if let Some(edit) = &mut self.editing {
                edit.field.renderer.link_resolver = Box::new(resolver.clone());
                edit.field.renderer.embeds = Box::new(
                    ImageEmbedResolver::new(self.images.clone(), self.id)
                        .with_thread_links(resolver, self.embed_gen),
                );
            }
        }
        self.tasks = render::tasks(&self.buffer);
        self.asking = self.asked();
        self.has_local_refs = self.detect_local_file_refs(&link_snap);
        self.sync_machine(chrono::Local::now().timestamp_millis());
    }

    /// Pure in-memory check (zero disk IO) for whether active turns reference local files
    /// or carry artifact bindings that can be imported/updated via "Import artifacts…".
    fn detect_local_file_refs(&self, link_snap: &ThreadLinkSnapshot) -> bool {
        if !self.buffer.artifacts().is_empty() {
            return true;
        }
        let active_turns: HashSet<Uuid> = self.buffer.turns().into_iter().map(|t| t.id).collect();
        if active_turns.is_empty() {
            return false;
        }
        let resolver = link_snap.resolver_for_turn(Arc::clone(&self.files), self.id, None);
        for line in self.buffer.lines() {
            let Body::Item { turn, item: Item::Said { text, .. }, .. } = &line.body else {
                continue;
            };
            if !active_turns.contains(turn) {
                continue;
            }
            for target in markdown_link_targets(text) {
                if matches!(resolver.resolve_link(target), Some(ResolvedLink::LocalFile(_))) {
                    return true;
                }
            }
        }
        false
    }

    fn asked(&self) -> Option<Asking> {
        let turns = self.buffer.turns();
        let last = turns.last().filter(|turn| turn.start.by == self.me)?;
        let mut asked = None;
        for line in self.buffer.lines() {
            match &line.body {
                Body::Item { turn, agent: None, item } if *turn == last.id => match item {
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

    fn answer(&mut self, allow: bool) {
        let Some(Asking { path, write, .. }) = self.asking.take() else { return };
        if allow {
            let grant = Command::Grant { path: path.clone(), write };
            let told = |run: &Run| run.commands.send(grant.clone()).is_ok();
            if !self.run.as_ref().is_some_and(told) {
                let run = self.begin();
                told(&run);
                self.run = Some(run);
            }
        }
        let how = if write { "read and write in" } else { "read" };
        self.send(match allow {
            true => format!("Go ahead: you can {how} {path}."),
            false => format!("No: leave {path} alone."),
        });
    }

    fn prose_reader_with_resolver(&self, resolver: ThreadLinkResolver, image_cap: f32) -> MdEdit {
        let mut reader = MdEdit::measured_prose(self.ctx.clone());
        wire(
            &mut reader.renderer,
            &self.files,
            &self.images,
            self.id,
            image_cap,
            resolver,
            self.embed_gen,
        );
        reader.renderer.tab_embeds.res = self.tab_res.clone();
        reader.renderer.tab_embeds.path = self.tab_embed_path.clone();
        reader.file_id = self.id;
        reader
    }

    fn shot_reader_with_resolver(&self, resolver: ThreadLinkResolver) -> MdEdit {
        self.prose_reader_with_resolver(resolver, SHOT_IMAGE)
    }

    fn prompt_reader_with_resolver(&self, resolver: ThreadLinkResolver) -> MdEdit {
        let mut reader = self.prose_reader_with_resolver(resolver, PROMPT_IMAGE);
        reader.renderer.layout.row_height = COMPOSER_TEXT_SIZE;
        reader
    }

    fn reader_with_resolver(&self, resolver: ThreadLinkResolver) -> MdEdit {
        self.prose_reader_with_resolver(resolver, ANSWER_IMAGE)
    }

    fn reader(&self, turn: Option<Uuid>) -> MdEdit {
        self.reader_with_resolver(self.thread_link_resolver(turn))
    }

    fn row_with_resolver(&self, view: TurnView, resolver: ThreadLinkResolver) -> Row {
        Row {
            view,
            prompt: self.prompt_reader_with_resolver(resolver.clone()),
            answer: self.reader_with_resolver(resolver),
            said: HashMap::new(),
            remark: None,
            shots: HashMap::new(),
            opened: HashSet::new(),
            area: Rect::NOTHING,
            trace: Rect::NOTHING,
            bubble: lb_ui::compositions::thread::message_bubble::State::new(),
            last_bubble: None,
            queued_banner: lb_ui::compositions::thread::status_banner::State::new(),
            last_queued: None,
            trace_ui: lb_ui::compositions::thread::work_trace::State::collapsed(),
            last_trace: None,
            cached_closed_trace: None,
            cached_quiet_header: None,
            reply_ui: lb_ui::compositions::thread::assistant_reply::State::new(),
            last_reply: None,
        }
    }

    fn row(&self, view: TurnView) -> Row {
        let resolver = self.thread_link_resolver(Some(view.id));
        self.row_with_resolver(view, resolver)
    }

    pub fn available_commands(&self) -> Vec<ThreadCommand> {
        self.machine.available_commands()
    }

    pub fn apply_command(&mut self, cmd: ThreadCommand) {
        self.apply_machine(machine::Action::RunCommand(cmd));
    }

    pub fn set_auto_attach_embeds(&mut self, enabled: bool) {
        let mut prefs = self.settings();
        prefs.auto_attach_embeds = enabled;
        self.set_prefs(prefs);
        self.close_idle_run();
        self.sync_machine_capabilities();
    }

    fn current_capabilities(&self) -> machine::ThreadCapabilities {
        machine::ThreadCapabilities {
            can_send_queued_now: self.agent() != Agent::Runs(Harness::Codex),
            has_sessions: lb_thread::latest_session(&self.buffer).is_some(),
            has_local_refs: self.has_local_refs,
            auto_attach_embeds: self.prefs.auto_attach_embeds,
        }
    }

    fn sync_machine_capabilities(&mut self) {
        let caps = self.current_capabilities();
        if self.machine.capabilities() != caps {
            self.apply_machine(machine::Action::SyncCapabilities(caps));
        }
    }

    fn sync_machine_stream(&mut self) {
        let desired = match &self.writing {
            Some(w) if !w.text.trim().is_empty() => {
                let turn = w.turn.into_bytes();
                if w.thinking {
                    machine::StreamPhase::Thinking { turn, text: w.text.clone() }
                } else {
                    machine::StreamPhase::Answering { turn, text: w.text.clone() }
                }
            }
            _ => machine::StreamPhase::Idle,
        };
        if *self.machine.stream_phase() != desired {
            let action = match desired {
                machine::StreamPhase::Idle => machine::Action::StreamClear,
                machine::StreamPhase::Thinking { turn, text } => {
                    machine::Action::StreamThinking { turn, text }
                }
                machine::StreamPhase::Answering { turn, text } => {
                    machine::Action::StreamAnswer { turn, text }
                }
            };
            self.apply_machine(action);
        }
    }

    pub(super) fn sync_machine(&mut self, now: i64) {
        let states: Vec<State> = self
            .rows
            .iter()
            .map(|row| self.state(&row.view, now))
            .chain(self.sending.iter().map(|_| State::Sending))
            .collect();
        let busy = states.contains(&State::Running);
        let summaries: Vec<machine::TurnSummary> = self
            .rows
            .iter()
            .chain(&self.sending)
            .zip(&states)
            .map(|(row, &state)| {
                let queued = busy
                    && state == State::Sent
                    && self
                        .run
                        .as_ref()
                        .is_some_and(|r| r.open.contains(&row.view.id));
                let has_live_work = self.writing.as_ref().is_some_and(|w| {
                    w.turn == row.view.id
                        && !w.text.trim().is_empty()
                        && (w.thinking || !row.view.answer.is_empty())
                });
                machine::TurnSummary {
                    key: row.view.id.into_bytes(),
                    lifecycle: to_machine_lifecycle(state),
                    has_work: !row.view.steps.is_empty() || has_live_work,
                    has_answer: !row.view.answer.trim().is_empty(),
                    queued,
                }
            })
            .collect();
        if self.machine.turns() != summaries.as_slice() {
            self.apply_machine(machine::Action::SyncTurns(summaries));
        }
        self.sync_machine_capabilities();
        let approval_summaries: Vec<machine::ApprovalSummary> = self
            .approvals()
            .into_iter()
            .map(|a| machine::ApprovalSummary {
                id: a.id,
                title: a.asks,
                command_preview: a.command,
                supports_always: a.wider.is_some(),
            })
            .collect();
        if self.machine.approvals() != approval_summaries.as_slice() {
            self.apply_machine(machine::Action::SyncApprovals(approval_summaries));
        }
        self.sync_machine_stream();
    }

    pub(super) fn apply_machine(&mut self, action: machine::Action) {
        let effects = self.machine.apply(action);
        for effect in effects {
            match effect {
                machine::Effect::StopActiveRun => {
                    self.tell(Command::Stop);
                    self.writing = None;
                }
                machine::Effect::SendQueuedNow(until) => {
                    self.tell(Command::SendNow(until.map(Uuid::from_bytes)));
                }
                machine::Effect::UnsendTurn(k) => {
                    self.tell(Command::Unsend(Uuid::from_bytes(k)));
                }
                machine::Effect::ScrollToBottom => {
                    self.jump = true;
                    self.following = true;
                    self.viewport_ui.follow_bottom();
                }
                machine::Effect::ScrollToOffset(y) => {
                    self.following = false;
                    self.viewport_ui.following = false;
                    self.viewport_ui.scroll_y = y;
                    self.viewport_ui.scroll_bar.offset = y;
                    if self.viewport_ui.pending_reveal.is_some() {
                        self.viewport_ui.pending_reveal = Some(y);
                    }
                }
                machine::Effect::ScrollToTurn(k) => {
                    let turn_id = Uuid::from_bytes(k);
                    let frame = self.ctx.cumulative_frame_nr();
                    self.seek = Some((turn_id, frame));
                    self.following = false;
                    self.viewport_ui.following = false;
                    let total = self.rows.len() + self.sending.len();
                    if let Some(row_idx) = (0..total).find(|&i| {
                        let r = match i.checked_sub(self.rows.len()) {
                            Some(s) => &self.sending[s],
                            None => &self.rows[i],
                        };
                        r.view.id == turn_id
                    }) {
                        if let Some(&(_, y_local)) =
                            self.last_turn_ys.iter().find(|&&(idx, _)| idx == row_idx)
                        {
                            let vp_top = self.last_viewport.map_or(0.0, |v| v.viewport.top());
                            let target_y = (y_local - vp_top - view::TURN_GAP / 2.0).max(0.0);
                            self.viewport_ui.reveal_y(target_y);
                        }
                    }
                }
                machine::Effect::CopyLastReply(k) => {
                    let turn_id = Uuid::from_bytes(k);
                    if let Some(row) = self.rows.iter().find(|r| r.view.id == turn_id) {
                        if !row.view.answer.is_empty() {
                            self.ctx.copy_text(row.view.answer.clone());
                        }
                    }
                }
                machine::Effect::ResolveApproval { id, decision } => {
                    let answer = match decision {
                        machine::ApprovalDecision::Allow => Answer::Allow,
                        machine::ApprovalDecision::AllowAlways => Answer::AllowWider,
                        machine::ApprovalDecision::Deny => Answer::Deny,
                    };
                    self.approve(&id, answer);
                }
                machine::Effect::OpenSessions => {}
                machine::Effect::ImportLocalArtifacts => {
                    if self.has_local_refs && self.artifact_modal.is_none() {
                        self.open_artifact_modal();
                    }
                }
                machine::Effect::PersistAutoAttachEmbeds(v) => {
                    self.set_auto_attach_embeds(v);
                }
                machine::Effect::RequestRepaint => {
                    self.ctx.request_repaint();
                }
            }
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
        self.send_replacing(text, None);
    }

    fn send_replacing(&mut self, text: String, replaced: Option<Uuid>) {
        // TEMP: /note preview commands
        if self.try_note_preview(&text) {
            return;
        }
        if replaced.is_none() && text.trim() == "/clear" {
            self.clear_session();
            return;
        }
        self.error = None;
        self.updated = None;
        if !self.lockbook() && self.dir().is_none() {
            self.error = Some("Choose a folder for turns to run in.".into());
            return;
        }
        let pending_switch = self.pending_harness.take();
        if pending_switch.is_some() {
            self.close_idle_run();
        }
        let prefs = self.settings_for(
            pending_switch
                .map(Agent::Runs)
                .unwrap_or_else(|| self.agent()),
        );
        let now = chrono::Local::now().timestamp_millis();
        let echo = self.row(TurnView {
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
        self.sending.push(echo);
        self.recalled = None;
        self.apply_machine(machine::Action::UserSend);
        let command = Command::Send {
            prompt: text,
            model: prefs.model,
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
        if pending_switch.is_some() || !self.run.as_ref().is_some_and(all) {
            let run = self.begin_with(pending_switch);
            all(&run);
            self.run = Some(run);
        }
        self.sync_machine(now);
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
        let mut field = MdEdit::scrollable_field(self.ctx.clone(), COMPOSER_TEXT_SIZE);
        field.renderer.spell_check = self.composer.renderer.spell_check;
        let resolver = self.thread_link_resolver(Some(turn));
        wire(
            &mut field.renderer,
            &self.files,
            &self.images,
            self.id,
            PROMPT_IMAGE,
            resolver,
            self.embed_gen,
        );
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
            self.send_replacing(text, Some(turn));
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

    /// The agent recorded in the latest `Body::Session` line (ignoring any pending UI switch).
    fn session_agent(&self) -> Option<Agent> {
        lb_thread::latest_session(&self.buffer)
            .map(|session| Agent::named(session.harness).unwrap_or(Agent::Runs(Harness::ClaudeCode)))
    }

    fn agent(&self) -> Agent {
        if let Some(pending) = self.pending_harness {
            return Agent::Runs(pending);
        }
        if let Some(session_agent) = self.session_agent() {
            return session_agent;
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

    fn harness_index(harness: Harness) -> usize {
        match harness {
            Harness::ClaudeCode => 0,
            Harness::Codex => 1,
            Harness::Antigravity => 2,
        }
    }

    fn apply_harness_info(&mut self, harness: Harness, info: HarnessInfo) {
        let idx = Self::harness_index(harness);
        match harness {
            Harness::ClaudeCode => self.claude = info.path,
            Harness::Codex => {
                if self.codex != info.path {
                    self.listed = false;
                }
                self.codex = info.path;
            }
            Harness::Antigravity => {
                if self.antigravity != info.path {
                    self.agy_listed = false;
                }
                self.antigravity = info.path;
            }
        }
        self.installed_cache[idx] = info.installed;
        self.updatable_cache[idx] = info.updatable;
    }

    #[cfg(test)]
    pub(super) fn set_harness_cli(&mut self, harness: Harness, path: impl Into<PathBuf>) {
        self.probing_harnesses = None;
        self.probing_single = None;
        let path = path.into();
        let info = probe_one_harness(harness, path);
        self.apply_harness_info(harness, info);
    }

    fn installed(&self, harness: Harness) -> bool {
        self.installed_cache[Self::harness_index(harness)]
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

    fn settings(&self) -> ThreadPrefs {
        self.settings_for(self.agent())
    }

    fn settings_for(&self, agent: Agent) -> ThreadPrefs {
        let harness = agent.pref();
        if harness != self.prefs.harness {
            return ThreadPrefs {
                harness,
                dir: self.prefs.dir.clone(),
                auto_attach_embeds: self.prefs.auto_attach_embeds,
                capture_git_checkpoint: self.prefs.capture_git_checkpoint,
                use_new_worktree: self.prefs.use_new_worktree,
                ..Default::default()
            };
        }
        let mut prefs = self.prefs.clone();
        self.check_speed(&mut prefs);
        prefs
    }

    pub fn kick_config_load(&mut self) {
        self.asked = false;
    }

    fn offer(&mut self, key: Option<String>) {
        let lb = self.core.clone();
        let offer = move || {
            let kept = key.map(|key| Provider::keep_key(&lb, &key));
            let keyed = Provider::keyed(&lb).is_some();
            let chatgpt = Provider::chatgpt_status(&lb);
            let error = match (kept, keyed) {
                (Some(Err(err)), _) => Some(err),
                (Some(Ok(())), false) => Some("Anthropic didn't accept that key.".to_string()),
                _ => None,
            };
            Offered { models: Provider::offered(&lb), keyed, chatgpt, error }
        };
        self.offering = Some(spawn(&self.ctx, offer));
    }

    fn poll_offer(&mut self) {
        if let Some(snap) = arrived(&mut self.probing_harnesses) {
            self.apply_harness_info(Harness::ClaudeCode, snap.claude);
            self.apply_harness_info(Harness::Codex, snap.codex);
            self.apply_harness_info(Harness::Antigravity, snap.antigravity);
        }
        if let Some((harness, info)) = arrived(&mut self.probing_single) {
            update_harness_cache_entry(harness, &info);
            self.apply_harness_info(harness, info);
        }
        if let Some(Err(err)) = arrived(&mut self.opening_terminal) {
            self.error = Some(err);
        }
        let auth_gen = lb_chat::chatgpt::auth_generation();
        if auth_gen != self.chatgpt_auth_gen {
            self.chatgpt_auth_gen = auth_gen;
            self.kick_config_load();
        }
        let lockbook = self.lockbook();
        let free = lockbook && self.offering.is_none();
        if free && !std::mem::replace(&mut self.asked, true) {
            self.offer(None);
        }
        if lockbook {
            let focused = self.ctx.input(|i| i.focused);
            let returned = focused && !std::mem::replace(&mut self.focused, focused);
            let mut refresh_now = returned;
            if let Some((was_signed_in, started, last_checked)) = &mut self.chatgpt_watch {
                if self.chatgpt_status.signed_in != *was_signed_in
                    || started.elapsed() > Duration::from_secs(120)
                {
                    self.chatgpt_watch = None;
                } else if last_checked.elapsed() >= Duration::from_secs(1) {
                    *last_checked = Instant::now();
                    refresh_now = true;
                    self.ctx.request_repaint_after(Duration::from_secs(1));
                } else {
                    self.ctx.request_repaint_after(Duration::from_secs(1));
                }
            }
            if refresh_now && self.offering.is_none() {
                self.offer(None);
            }
        }
        if let Some(offered) = arrived(&mut self.offering) {
            self.chatgpt_status = offered.chatgpt;
            if let Some((was_signed_in, _, _)) = self.chatgpt_watch {
                if self.chatgpt_status.signed_in != was_signed_in {
                    self.chatgpt_watch = None;
                }
            }
            self.keyless = offered.models.is_none();
            self.keyed = offered.keyed;
            self.keying &= !offered.keyed && !self.keyless;
            self.models = offered.models.unwrap_or_default();
            self.error = offered.error.or(self.error.take());
        }
        let codex = self.agent() == Agent::Runs(Harness::Codex);
        if codex && !std::mem::replace(&mut self.listed, true) {
            let codex = self.codex.clone();
            self.listing = Some(spawn(&self.ctx, move || codex_models(codex)));
        }
        if let Some(listed) = arrived(&mut self.listing) {
            self.codex_models = listed;
        }
        let agy = self.agent() == Agent::Runs(Harness::Antigravity);
        if agy && !std::mem::replace(&mut self.agy_listed, true) {
            let agy = self.antigravity.clone();
            self.agy_listing = Some(spawn(&self.ctx, move || antigravity_models(agy)));
        }
        if let Some(listed) = arrived(&mut self.agy_listing) {
            self.antigravity_models = listed;
        }
        self.poll_download();
        self.poll_update();
        self.keep_current();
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
                let cmd = command.clone();
                self.opening_terminal = Some(spawn(&self.ctx, move || {
                    lb_thread::open_terminal(&cmd)
                        .map_err(|err| format!("Couldn't open a terminal: {err}"))
                }));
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
            Ok(at) => {
                self.persistence.set_harness_downloaded(harness.id(), &at);
                let idx = Self::harness_index(harness);
                self.installed_cache[idx] = true;
                match harness {
                    Harness::ClaudeCode => self.claude = at.clone(),
                    Harness::Codex => {
                        self.codex = at.clone();
                        self.listed = false;
                    }
                    Harness::Antigravity => {
                        self.antigravity = at.clone();
                        self.agy_listed = false;
                    }
                }
                self.probing_single =
                    Some(spawn(&self.ctx, move || (harness, probe_one_harness(harness, at))));
            }
            Err(err) => self.error = Some(format!("Couldn't download {}: {err}", harness.title())),
        }
    }

    fn updatable(&self, harness: Harness) -> bool {
        self.updatable_cache[Self::harness_index(harness)]
    }

    fn update(&mut self, harness: Harness) {
        if self.updating.is_some() {
            return;
        }
        let cli = self.cli(harness);
        let update = move || lb_thread::update(harness, &cli).map_err(|err| err.to_string());
        self.error = None;
        self.updated = None;
        self.updating = Some(Updating { harness, done: Some(spawn(&self.ctx, update)) });
    }

    fn poll_update(&mut self) {
        let Some(updating) = &mut self.updating else { return };
        let Some(done) = arrived(&mut updating.done) else { return };
        let harness = updating.harness;
        let title = harness.title();
        self.updating = None;
        match done {
            Ok(Update::To { version }) => {
                self.updated = Some(format!("{title} is now {version}."));
                let cli = self.cli(harness);
                self.probing_single =
                    Some(spawn(&self.ctx, move || (harness, probe_one_harness(harness, cli))));
            }
            Ok(Update::Kept { said }) if said.is_empty() => {
                self.updated = Some(format!("{title} found nothing newer."))
            }
            Ok(Update::Kept { said }) => self.updated = Some(said),
            Err(err) => self.error = Some(format!("Couldn't update {title}: {err}")),
        }
    }

    fn keep_current(&mut self) {
        let Agent::Runs(harness) = self.agent() else { return };
        let cli = self.cli(harness);
        if !self.persistence.harness_update_due(harness.id(), &cli) {
            return;
        }
        std::thread::spawn(move || {
            if !harness.updatable(&cli) || harness.pinned() {
                return;
            }
            if let Err(err) = lb_thread::update(harness, &cli) {
                tracing::warn!("couldn't update {}: {err}", harness.title());
            }
        });
    }

    fn fetching(&self) -> Option<String> {
        let downloading = self.downloading.as_ref()?;
        let title = downloading.harness.title();
        let fetch = downloading
            .fetch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Some(match fetch {
            Fetch::Asking => format!("Finding {title}…"),
            Fetch::Downloading { got, of: Some(of) } if of > 0 => {
                format!("Downloading {title} {}%", got * 100 / of)
            }
            Fetch::Downloading { got, .. } => {
                format!("Downloading {title} {} MB", got / (1024 * 1024))
            }
            Fetch::Checking => format!("Checking {title}…"),
            Fetch::Installing => format!("Installing {title}…"),
        })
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

    pub fn has_modal(&self) -> bool {
        self.artifact_modal.is_some()
            || self.reviewing.is_some()
            || self.continue_modal.is_some()
    }

    pub fn will_consume_touch(&self, pos: Pos2) -> bool {
        self.touch_menu.is_some() || self.has_modal() || !self.text_rect.contains(pos)
    }

    /// Whose the thread's session is.
    fn host(&self) -> Host {
        match lb_thread::latest_session(&self.buffer) {
            None => Host::Nobody,
            Some(s) if s.harness == lb_chat::HARNESS => Host::Here,
            Some(s) if s.by == self.me && s.device == self.device => Host::Here,
            Some(s) => Host::Elsewhere { by: s.by.to_string(), device: s.device.to_string() },
        }
    }

    /// Whether a turn or remote background task is currently active on another host.
    fn running_elsewhere(&self) -> bool {
        lb_thread::active_turn(&self.buffer).is_some()
            || self.buffer.tasks().into_iter().any(|task| {
                task.status == TaskStatus::Running
                    && (task.by != self.me || task.device != self.device)
            })
    }

    /// The folder turns run in: the session's once it has begun, till then the one chosen.
    fn dir(&self) -> Option<PathBuf> {
        match lb_thread::latest_session(&self.buffer)
            .filter(|session| session.harness != lb_chat::HARNESS && !session.cwd.trim().is_empty())
        {
            Some(session) => Some(PathBuf::from(session.cwd)),
            None => self
                .prefs
                .dir
                .clone()
                .or_else(|| (!self.lockbook()).then(scratch_dir_path).flatten()),
        }
    }

    fn dir_is_git_repo(&self) -> bool {
        let Some(dir) = self.dir() else { return false };
        self.git_repo_cache
            .as_ref()
            .is_some_and(|(cached, is_repo)| *cached == dir && *is_repo)
    }

    fn poll_git_repo(&mut self) {
        if let Some((dir, is_repo)) = arrived(&mut self.probing_git_repo) {
            self.git_repo_cache = Some((dir, is_repo));
        }
        if self.lockbook() || self.probing_git_repo.is_some() {
            return;
        }
        let Some(dir) = self.dir() else { return };
        if self
            .git_repo_cache
            .as_ref()
            .is_some_and(|(cached, _)| *cached == dir)
        {
            return;
        }
        self.probing_git_repo = Some(spawn(&self.ctx, move || {
            let is_repo = probe_git_repo(&dir);
            (dir, is_repo)
        }));
    }

    fn can_switch_in_place(&self) -> bool {
        matches!(self.session_agent(), Some(Agent::Runs(_)))
            && self.host() == Host::Here
            && !self.working()
            && self.sending.is_empty()
            && self.handoffing.is_none()
    }

    /// Queues a mid-thread harness switch in local UI state, deferring the `Body::Session`
    /// write via `lb_thread::handoff_in_place` until the next message is actually sent.
    fn queue_harness_switch(&mut self, to_harness: Harness) {
        if !self.can_switch_in_place() {
            return;
        }
        if self.session_agent() == Some(Agent::Runs(to_harness)) {
            self.pending_harness = None;
        } else {
            self.pending_harness = Some(to_harness);
        }
        let dir = self.dir().or_else(|| self.prefs.dir.clone());
        self.set_prefs(ThreadPrefs {
            harness: Agent::Runs(to_harness).pref(),
            dir,
            auto_attach_embeds: self.prefs.auto_attach_embeds,
            capture_git_checkpoint: self.prefs.capture_git_checkpoint,
            use_new_worktree: self.prefs.use_new_worktree,
            ..Default::default()
        });
        self.account = None;
    }

    fn open_continue_modal(&mut self) {
        if self.running_elsewhere() || self.handoffing.is_some() || self.forking.is_some() {
            return;
        }
        let default_harness = match self.session_agent() {
            Some(Agent::Runs(h)) if self.installed(h) => h,
            Some(Agent::Runs(h)) => Harness::ALL
                .into_iter()
                .find(|candidate| self.installed(*candidate))
                .unwrap_or(h),
            _ => Harness::ALL
                .into_iter()
                .find(|candidate| self.installed(*candidate))
                .unwrap_or(Harness::ClaudeCode),
        };
        let dir = self.prefs.dir.clone();
        self.continue_modal = Some(ContinueHereModal { harness: default_harness, dir, picking: None });
    }

    fn poll_continue_modal(&mut self) {
        if let Some(modal) = &mut self.continue_modal {
            if let Some((Some(dir), _guard)) = arrived(&mut modal.picking) {
                modal.dir = Some(dir);
            }
        }
    }

    fn claim_here_in_place(&mut self, to_harness: Harness, to_cwd: PathBuf) {
        if self.running_elsewhere() || self.handoffing.is_some() {
            return;
        }
        self.error = None;
        self.updated = None;
        self.continue_modal = None;
        let mut closing = std::mem::take(&mut self.closing_runs);
        if let Some(handle) = self.run.take().and_then(|mut run| {
            let _ = run.commands.send(Command::Close);
            run.hosting.take()
        }) {
            closing.push(handle);
        }
        let (lb, blocking_lb, id, device) =
            (self.core.async_lb().clone(), self.core.clone(), self.id, self.device.clone());
        let handoff = move || -> HandoffOutcome {
            for handle in closing {
                let _ = handle.join();
            }
            block_on(async {
                lb_thread::handoff_in_place(
                    &lb,
                    id,
                    to_harness,
                    Some(to_cwd.clone()),
                    &device,
                    None,
                )
                .await
                .map_err(lb_thread::Error::from)
            })?;
            let bytes = blocking_lb
                .read_document(id)
                .map_err(|err| err.to_string())?;
            Ok((to_harness, Some(to_cwd), bytes))
        };
        self.handoffing = Some(spawn(&self.ctx, handoff));
    }

    #[cfg(test)]
    fn switch_harness_in_place(&mut self, to_harness: Harness) {
        if !self.can_switch_in_place() {
            return;
        }
        self.error = None;
        self.updated = None;
        self.pending_harness = None;
        // Close any parked idle run first so the local lease is released before handoff_in_place.
        let mut closing = std::mem::take(&mut self.closing_runs);
        if let Some(handle) = self.run.take().and_then(|mut run| {
            let _ = run.commands.send(Command::Close);
            run.hosting.take()
        }) {
            closing.push(handle);
        }
        let (lb, blocking_lb, id, device) =
            (self.core.async_lb().clone(), self.core.clone(), self.id, self.device.clone());
        let handoff = move || -> HandoffOutcome {
            for handle in closing {
                let _ = handle.join();
            }
            block_on(async {
                lb_thread::handoff_in_place(&lb, id, to_harness, None, &device, None)
                    .await
                    .map_err(lb_thread::Error::from)
            })?;
            let bytes = blocking_lb
                .read_document(id)
                .map_err(|err| err.to_string())?;
            Ok((to_harness, None, bytes))
        };
        self.handoffing = Some(spawn(&self.ctx, handoff));
    }

    fn poll_handoff(&mut self) {
        let Some(result) = arrived(&mut self.handoffing) else { return };
        match result {
            Ok((to_harness, claimed_dir, bytes)) => {
                self.reload(&bytes);
                self.pending_harness = None;
                let dir = claimed_dir
                    .or_else(|| self.dir())
                    .or_else(|| self.prefs.dir.clone());
                self.set_prefs(ThreadPrefs {
                    harness: Agent::Runs(to_harness).pref(),
                    dir,
                    auto_attach_embeds: self.prefs.auto_attach_embeds,
                    capture_git_checkpoint: self.prefs.capture_git_checkpoint,
                    use_new_worktree: self.prefs.use_new_worktree,
                    ..Default::default()
                });
                self.account = None;
                self.updated = Some(format!(
                    "Switched to {}. Next message continues in this thread.",
                    to_harness.title()
                ));
            }
            Err(err) => self.error = Some(err),
        }
    }

    /// Starts a fresh native session boundary in the same thread without wiping transcript history.
    /// Appends a `Body::Session` with `native: ""` so the next turn opens a brand-new native session
    /// and a visual `"New session"` divider appears after the previous turn.
    fn clear_session(&mut self) {
        if self.working() || !self.sending.is_empty() || self.handoffing.is_some() {
            self.error =
                Some("Wait for the current turn to finish before starting a new session.".into());
            return;
        }
        if self.rows.is_empty() && lb_thread::latest_session(&self.buffer).is_none() {
            self.updated = Some("Already at the start of a new session.".into());
            return;
        }
        self.error = None;
        self.updated = None;
        self.pending_harness = None;
        self.close_idle_run();

        let (harness, cwd) = match self.agent() {
            Agent::Lockbook => (lb_chat::HARNESS.to_string(), "/".to_string()),
            Agent::Runs(h) => {
                let cwd = self
                    .dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (h.id().to_string(), cwd)
            }
        };
        let boundary = Line {
            id: Uuid::new_v4(),
            ts: chrono::Local::now().timestamp_millis(),
            by: self.me.clone(),
            device: self.device.clone(),
            body: Body::Session { harness, native: String::new(), cwd },
        };
        // Reflect immediately in local buffer so the `"New session"` divider draws on the same frame.
        self.take(vec![boundary.clone()]);

        let closing = std::mem::take(&mut self.closing_runs);
        let (lb, blocking_lb, id) =
            (self.core.async_lb().clone(), self.core.clone(), self.id);
        let persist = move || -> Result<Vec<u8>, String> {
            for handle in closing {
                let _ = handle.join();
            }
            block_on(async {
                let _lease = lb_thread::Lease::take(&lb, id).await?;
                let base = lb.read_document(id).await?;
                let mut buffer = Buffer::new(&base);
                if !buffer.lines().any(|known| known.id == boundary.id) {
                    buffer.push(boundary);
                    lb.write_from_base(id, &base, buffer.serialize(), None)
                        .await?;
                }
                Ok(())
            })?;
            blocking_lb
                .read_document(id)
                .map_err(|err| err.to_string())
        };
        self.clearing = Some(spawn(&self.ctx, persist));
        self.apply_machine(machine::Action::JumpToBottom);
    }

    fn poll_clear(&mut self) {
        let Some(result) = arrived(&mut self.clearing) else { return };
        match result {
            Ok(bytes) => self.reload(&bytes),
            Err(err) => self.error = Some(format!("Couldn't start a new session: {err}")),
        }
    }

    /// Maps the turn immediately preceding a fresh session boundary (`Body::Session { native: "" }`)
    /// to its divider label (`"New session"` or `"New session · <Agent>"`).
    pub(super) fn session_dividers(&self) -> HashMap<Uuid, String> {
        let active_turns: HashSet<Uuid> =
            self.rows.iter().map(|row| row.view.id).collect();
        let mut dividers = HashMap::new();
        let mut last_turn: Option<Uuid> = None;
        let mut prev_harness: Option<&str> = None;
        for line in self.buffer.lines() {
            match &line.body {
                Body::Start { turn, .. } if active_turns.contains(turn) => {
                    last_turn = Some(*turn);
                }
                Body::Session { harness, native, .. } => {
                    let harness_changed =
                        prev_harness.is_some_and(|prev| prev != harness.as_str());
                    if native.is_empty() || harness_changed {
                        if let Some(after) = last_turn {
                            let label = match prev_harness {
                                Some(prev) if prev != harness.as_str() => {
                                    let title: &str = match Agent::named(harness) {
                                        Some(agent) => agent.title(),
                                        None => harness.as_str(),
                                    };
                                    format!("New session · {title}")
                                }
                                _ => "New session".to_string(),
                            };
                            dividers.insert(after, label);
                        }
                    }
                    prev_harness = Some(harness.as_str());
                }
                _ => {}
            }
        }
        dividers
    }

    fn toggle_auto_attach_embeds(&mut self) {
        let next = !self.prefs.auto_attach_embeds;
        self.apply_machine(machine::Action::SetAutoAttachEmbeds(next));
    }

    fn toggle_capture_git_checkpoint(&mut self) {
        let mut prefs = self.settings();
        prefs.capture_git_checkpoint = !prefs.capture_git_checkpoint;
        self.set_prefs(prefs);
        self.close_idle_run();
    }

    /// Closes an idle parked host so updated `Options` take effect on the next turn.
    fn close_idle_run(&mut self) {
        self.closing_runs.retain(|handle| !handle.is_finished());
        if !self.working() && self.sending.is_empty() {
            if let Some(mut run) = self.run.take() {
                let _ = run.commands.send(Command::Close);
                if let Some(handle) = run.hosting.take() {
                    self.closing_runs.push(handle);
                }
            }
        }
    }

    fn open_artifact_modal(&mut self) {
        let buffer = self.buffer.clone();
        let cwd = self.dir();
        let lb = self.core.clone();
        let rx = spawn(&self.ctx, move || {
            let candidates = lb_thread::scan_thread_artifacts(&buffer, cwd.as_deref());
            let conflicts = detect_vault_artifact_conflicts(&buffer, &lb, &candidates);
            ArtifactScanResult { candidates, conflicts }
        });
        self.artifact_modal = Some(ArtifactModal { state: ArtifactModalState::Scanning(rx) });
    }

    fn start_artifact_import(&mut self, selected: Vec<lb_thread::ArtifactCandidate>) {
        if selected.is_empty() {
            self.artifact_modal = None;
            return;
        }
        let (lb, blocking_lb, id, files) =
            (self.core.async_lb().clone(), self.core.clone(), self.id, Arc::clone(&self.files));
        let rx = spawn(&self.ctx, move || {
            let results = block_on(async {
                Ok(lb_thread::import_selected_artifacts(
                    &lb,
                    id,
                    &selected,
                    lb_thread::ConflictPolicy::NewSnapshot,
                )
                .await)
            })?;
            let (mut imported, mut reused, mut failed) = (0usize, 0usize, 0usize);
            for (_, res) in results {
                match res {
                    Ok(lb_thread::ImportOutcome::Reused { .. }) => reused += 1,
                    Ok(_) => imported += 1,
                    Err(_) => failed += 1,
                }
            }
            if let Ok(cache) = FileCache::new(&blocking_lb) {
                if let Ok(mut guard) = files.write() {
                    guard.replace(cache);
                }
            }
            let bytes = blocking_lb
                .read_document(id)
                .map_err(|err| err.to_string())?;
            Ok(ArtifactImportSummary { bytes, imported, reused, failed })
        });
        self.artifact_modal = Some(ArtifactModal { state: ArtifactModalState::Importing(rx) });
    }

    fn poll_artifacts(&mut self) {
        let Some(modal) = &mut self.artifact_modal else { return };
        match &mut modal.state {
            ArtifactModalState::Scanning(rx) => match rx.try_recv() {
                Ok(ArtifactScanResult { candidates, conflicts }) => {
                    let items = candidates
                        .into_iter()
                        .map(|c| {
                            let recommended = c.recommended();
                            (c, recommended)
                        })
                        .collect();
                    modal.state = ArtifactModalState::Ready { items, conflicts };
                }
                Err(TryRecvError::Disconnected) => {
                    self.artifact_modal = None;
                    self.error = Some("Artifact scan stopped unexpectedly.".into());
                }
                Err(TryRecvError::Empty) => {}
            },
            ArtifactModalState::Importing(rx) => match rx.try_recv() {
                Ok(Ok(ArtifactImportSummary { bytes, imported, reused, failed })) => {
                    self.artifact_modal = None;
                    self.reload(&bytes);
                    if imported > 0 || reused > 0 {
                        let summary = match (imported, reused) {
                            (1, 0) => "Imported 1 artifact.".to_string(),
                            (n, 0) => format!("Imported {n} artifacts."),
                            (0, 1) => "1 artifact already up to date.".to_string(),
                            (0, r) => format!("{r} artifacts already up to date."),
                            (1, r) => format!("Imported 1 artifact ({r} already up to date)."),
                            (n, r) => format!("Imported {n} artifacts ({r} already up to date)."),
                        };
                        self.updated = Some(summary);
                    }
                    if failed > 0 {
                        let noun = if failed == 1 { "artifact" } else { "artifacts" };
                        self.error = Some(format!("Couldn't import {failed} {noun}."));
                    }
                }
                Ok(Err(err)) => {
                    self.artifact_modal = None;
                    self.error = Some(format!("Couldn't import artifacts: {err}"));
                }
                Err(TryRecvError::Disconnected) => {
                    self.artifact_modal = None;
                    self.error = Some("Artifact import stopped unexpectedly.".into());
                }
                Err(TryRecvError::Empty) => {}
            },
            ArtifactModalState::Ready { .. } => {}
        }
    }

    fn begin(&mut self) -> Run {
        self.begin_with(None)
    }

    fn begin_with(&mut self, pending_switch: Option<Harness>) -> Run {
        let begun = lb_thread::latest_session(&self.buffer).is_some();
        let harness = pending_switch.or(match self.agent() {
            Agent::Runs(harness) => Some(harness),
            Agent::Lockbook => None,
        });
        let needs_scratch_dir = harness.is_some()
            && self.prefs.dir.is_none()
            && lb_thread::latest_session(&self.buffer)
                .is_none_or(|s| s.harness == lb_chat::HARNESS || s.cwd.trim().is_empty());
        let create_worktree =
            harness.is_some() && !begun && self.prefs.use_new_worktree && pending_switch.is_none();
        let target = harness.zip(self.dir());
        let claude = self.claude.clone();
        let codex = self.codex.clone();
        let antigravity = self.antigravity.clone();
        let sessions = self.sessions.clone();
        let auto_attach_embeds = self.prefs.auto_attach_embeds;
        let capture_git_checkpoint = self.prefs.capture_git_checkpoint;
        let closing_runs = std::mem::take(&mut self.closing_runs);

        let (tx, rx) = channel();
        let (commands, taken) = unbounded_channel();
        let (lb, id, ctx, device) =
            (self.core.clone(), self.id, self.ctx.clone(), self.device.clone());
        let hosting = std::thread::spawn(move || {
            for handle in closing_runs {
                let _ = handle.join();
            }
            let said = |ran: Ran| {
                let _ = tx.send(ran);
                ctx.request_repaint();
            };
            let on_event = |event| said(Ran::Event(Box::new(event)));
            let result = match target {
                None => {
                    let tools = Box::new(tools::ThreadTools::new(lb.clone(), id));
                    lb_chat::host(&lb, id, &device, tools, taken, on_event)
                }
                Some((harness, mut dir)) => {
                    if let Some(to_harness) = pending_switch {
                        let switched = block_on(async {
                            lb_thread::handoff_in_place(
                                lb.async_lb(),
                                id,
                                to_harness,
                                None,
                                &device,
                                None,
                            )
                            .await
                            .map_err(lb_thread::Error::from)?;
                            lb_thread::read(lb.async_lb(), id).await
                        });
                        match switched {
                            Ok(buf) => {
                                if let Some(session_line) = buf
                                    .lines()
                                    .filter(|l| matches!(l.body, Body::Session { .. }))
                                    .last()
                                    .cloned()
                                {
                                    on_event(Event::Line(session_line));
                                }
                            }
                            Err(err) => {
                                said(Ran::Done(Err(err)));
                                return;
                            }
                        }
                    } else if create_worktree {
                        match create_thread_worktree(&dir, id) {
                            Ok(Some(wt)) => dir = wt,
                            Ok(None) => {}
                            Err(err) => {
                                said(Ran::Done(Err(err)));
                                return;
                            }
                        }
                    } else if needs_scratch_dir {
                        let _ = std::fs::create_dir_all(&dir);
                    }
                    let host_root = dir.clone();
                    let mut opts = Options::new(dir);
                    opts.harness = harness;
                    opts.claude = claude;
                    opts.codex = codex;
                    opts.antigravity = antigravity;
                    if let Some(sessions) = sessions {
                        opts.sessions = sessions;
                    }
                    opts.device = device;
                    opts.auto_attach_embeds = auto_attach_embeds;
                    opts.capture_git_checkpoint = capture_git_checkpoint;
                    let tools = tools::ThreadTools::new(lb.clone(), id)
                        .with_host_roots(vec![host_root]);
                    opts.serve = Some(tools.into_serve());
                    block_on(lb_thread::host(lb.async_lb(), id, &opts, taken, on_event))
                }
            };
            said(Ran::Done(result));
        });
        let (open, heard) = (HashSet::new(), Vec::new());
        Run {
            commands,
            rx,
            open,
            hosting: Some(hosting),
            heard,
            approvals: Vec::new(),
            done: false,
        }
    }

    fn tell(&self, command: Command) {
        if let Some(run) = &self.run {
            let _ = run.commands.send(command);
        }
    }

    fn approvals(&self) -> Vec<Approval> {
        let mut all = self
            .run
            .as_ref()
            .map_or_else(Vec::new, |run| run.approvals.clone());
        all.extend(self.preview_approvals.iter().cloned());
        all
    }

    fn approve(&mut self, approval: &str, answer: Answer) {
        if self
            .preview_approvals
            .iter()
            .any(|asked| asked.id == approval)
        {
            self.preview_approvals.retain(|asked| asked.id != approval);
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
            "access" => self.asking = Some(demo_asking()),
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
                self.asking = Some(demo_asking());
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
        let Some(run) = &mut self.run else { return false };
        let finished = run.listen();
        let mut lines = Vec::new();
        let mut ended_turns = Vec::new();
        let mut done = None;
        for ran in run.heard.drain(..) {
            match ran {
                Ran::Event(event) => match *event {
                    Event::Line(line) => {
                        let sent = matches!(line.body, Body::Start { from: None, .. });
                        if sent && !self.sending.is_empty() {
                            self.sending.remove(0);
                        }
                        if let Body::End { turn, outcome, .. } = &line.body {
                            ended_turns.push((*turn, *outcome));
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
        for (turn, outcome) in ended_turns {
            let has_answer = self
                .rows
                .iter()
                .find(|r| r.view.id == turn)
                .is_some_and(|r| !r.view.answer.trim().is_empty());
            self.apply_machine(machine::Action::TurnEnded {
                turn: turn.into_bytes(),
                outcome: to_machine_outcome(outcome),
                has_answer,
            });
        }
        if let Some(result) = done {
            self.run = None;
            self.writing = None;
            if self.reviewing.is_some() && self.reviewing != self.asking {
                self.reviewing = None;
            }
            self.error = result.err().or(self.error.take());
            let unsent: Vec<String> = self.sending.drain(..).map(|row| row.view.prompt).collect();
            if !unsent.is_empty() && self.draft().is_empty() {
                self.write(&unsent.join("\n\n"));
            }
            self.recover();
        }
        self.sync_machine(chrono::Local::now().timestamp_millis());
        finished
    }

    fn set_prefs(&mut self, mut prefs: ThreadPrefs) {
        self.check_speed(&mut prefs);
        self.persistence.set_thread_prefs(self.id, &prefs);
        self.prefs = prefs;
        self.sync_machine_capabilities();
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
            let guard = crate::NativeFileDialogGuard::new();
            let pick = move || {
                let mut dialog = rfd::FileDialog::new().set_title("Folder for this thread's turns");
                if let Some(from) = from {
                    dialog = dialog.set_directory(from);
                }
                (dialog.pick_folder(), guard)
            };
            self.picking = Some(spawn(&self.ctx, pick));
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
    Elsewhere {
        by: String,
        device: String,
    },
}

fn detect_vault_artifact_conflicts(
    buffer: &Buffer, lb: &lb_rs::blocking::Lb, candidates: &[lb_thread::ArtifactCandidate],
) -> HashSet<PathBuf> {
    let mut conflicts = HashSet::new();
    let active_turns: HashSet<Uuid> = buffer.turns().into_iter().map(|t| t.id).collect();
    let active_artifacts: Vec<_> = buffer
        .artifacts()
        .into_iter()
        .filter(|art| art.turn.is_none_or(|t| active_turns.contains(&t)))
        .collect();
    if active_artifacts.is_empty() {
        return conflicts;
    }
    let norm = |s: &str| s.replace('\\', "/");
    let mut vault_sha_cache: HashMap<Uuid, Option<String>> = HashMap::new();
    for candidate in candidates {
        if !candidate.already_imported || !candidate.updated_since_import {
            continue;
        }
        let local_norm = norm(&candidate.local_path.to_string_lossy());
        let rel_norm = candidate.rel_path.as_deref().map(norm);
        let latest = active_artifacts.iter().rev().find(|art| {
            norm(art.path) == local_norm
                || rel_norm
                    .as_deref()
                    .is_some_and(|rel| art.rel_path.map(norm).as_deref() == Some(rel))
        });
        let Some(art) = latest else { continue };
        let Some(recorded_sha) = art.sha256 else { continue };
        let current_sha = vault_sha_cache
            .entry(art.file_id)
            .or_insert_with(|| lb.read_document(art.file_id).ok().map(|b| lb_thread::sha256_hex(&b)));
        if current_sha.as_deref().is_some_and(|sha| sha != recorded_sha) {
            conflicts.insert(candidate.local_path.clone());
        }
    }
    conflicts
}

fn scratch_dir_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".lockbook").join("scratch"))
}

fn worktrees_base_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".lockbook").join("worktrees"))
}

/// Pure path check (no disk IO) for whether `dir` lives under `~/.lockbook/worktrees/`.
pub(super) fn is_worktree_dir(dir: &std::path::Path) -> bool {
    worktrees_base_dir().is_some_and(|base| dir.starts_with(&base))
}

/// Off-thread check for whether `dir` is inside a git repository.
fn probe_git_repo(dir: &std::path::Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true")
}

/// Creates a dedicated git worktree under `~/.lockbook/worktrees/<repo>/<branch>` off-thread.
/// Returns `Ok(None)` if `dir` is not a git repository.
pub(super) fn create_thread_worktree(
    dir: &std::path::Path, thread_id: Uuid,
) -> Result<Option<PathBuf>, String> {
    let top = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|err| format!("Couldn't run git to check repository: {err}"))?;
    if !top.status.success() {
        return Ok(None);
    }
    let repo_root = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
    let raw_repo = repo_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "repo".to_string());
    let repo_name: String = raw_repo
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
        .collect();
    let short_id = &thread_id.simple().to_string()[..8];
    let base = worktrees_base_dir()
        .ok_or_else(|| "Couldn't locate home directory for git worktrees.".to_string())?;
    let repo_worktrees = base.join(&repo_name);
    std::fs::create_dir_all(&repo_worktrees)
        .map_err(|err| format!("Couldn't create worktrees directory: {err}"))?;

    let mut branch = format!("lb-{short_id}");
    let mut target = repo_worktrees.join(&branch);
    let mut suffix = 1u32;
    while target.exists() {
        suffix += 1;
        branch = format!("lb-{short_id}-{suffix}");
        target = repo_worktrees.join(&branch);
    }

    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo_root)
        .args(["worktree", "add", "-b", &branch])
        .arg(&target)
        .arg("HEAD")
        .output()
        .map_err(|err| format!("Couldn't create git worktree: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("Couldn't create git worktree: {stderr}"));
    }
    Ok(Some(target))
}

fn markdown_link_targets(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("](") {
        let after = &rest[open + 2..];
        let mut depth = 1usize;
        let mut end = None;
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                '\n' => break,
                _ => {}
            }
        }
        let Some(end) = end else {
            rest = after;
            continue;
        };
        let raw = after[..end].trim();
        let target = raw
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or_else(|| raw.split_whitespace().next().unwrap_or(""));
        if !target.is_empty() {
            out.push(target);
        }
        rest = &after[end + 1..];
    }
    out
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

fn to_machine_outcome(outcome: Outcome) -> machine::TurnOutcome {
    match outcome {
        Outcome::Done => machine::TurnOutcome::Done,
        Outcome::Stopped => machine::TurnOutcome::Stopped,
        Outcome::Steered => machine::TurnOutcome::Steered,
        Outcome::Failed => machine::TurnOutcome::Failed,
        Outcome::Lost | Outcome::Unknown => machine::TurnOutcome::Lost,
    }
}

fn to_machine_lifecycle(state: State) -> machine::TurnLifecycle {
    match state {
        State::Sending => machine::TurnLifecycle::Sending,
        State::Sent => machine::TurnLifecycle::Sent,
        State::Running => machine::TurnLifecycle::Running,
        State::Quiet => machine::TurnLifecycle::Quiet,
        State::Ended(outcome) => machine::TurnLifecycle::Ended(to_machine_outcome(outcome)),
    }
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
