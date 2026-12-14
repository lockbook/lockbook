use chrono::Local;
use egui::Context;

use lb_rs::blocking::Lb;
use lb_rs::model::access_info::UserAccessMode;
use lb_rs::model::account::Account;
use lb_rs::model::errors::{LbErr, LbErrKind, Unexpected};
use lb_rs::model::file::File;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::filename::NameComponents;
use lb_rs::service::events::{self, Actor, Event};
use lb_rs::{Uuid, spawn};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tracing::{debug, error, info, instrument, trace_span, warn};
use web_time::{Duration, Instant};

use crate::file_cache::{Change, FileCache, FilesExt};
use crate::history_swipe::HistorySwipe;
use crate::landing::LandingPage;
use crate::link_plan::Plan;
use crate::link_preview::LinkPreviews;
use crate::open_guard::OpenGuard;
use crate::output::Response;
use crate::search::{SearchState, SearchType};
use crate::show::DocType;
use crate::tab::image_viewer::ImageViewer;
use crate::tab::markdown_editor::Syntax;
use crate::tab::markdown_editor::{Editor as Markdown, MdEdit, MdPersistence};
use crate::tab::svg_editor::{CanvasSettings, SVGEditor};
use crate::tab::{
    ContentState, Destination, ExtendedInput as _, Fragment, Place, Reveal, Session, SessionId,
    Tab, TabAction, TabContent, TabFailure, index_of_dest_to_activate,
    session_is_disposable_search, tab_action_for_open,
};
use crate::task_manager;
use crate::task_manager::{
    CompletedLoad, CompletedSave, CompletedTiming, LoadRequest, SaveRequest, TaskManager,
};
use crate::widgets::image_cache::ImageCache;
use crate::widgets::tab_cache::TabCache;
use lb_rs::model::file::ShareMode;

#[cfg(not(target_family = "wasm"))]
use tokio::sync::broadcast::error::TryRecvError;

/// A tab removed from the strip, with enough context to reopen it near where
/// it lived. Neighbors are session ids; resolved against the live strip at
/// reopen time. `index` is a layout fallback when anchors are gone.
struct ClosedTab {
    slot: Session,
    left: Option<SessionId>,
    right: Option<SessionId>,
    index: usize,
}

enum CardPreviewState {
    #[cfg(not(target_family = "wasm"))]
    Loading(std::sync::mpsc::Receiver<Result<crate::tab::Doc, TabFailure>>),
    /// Loaded off-thread and awaiting a per-frame UI open budget slot.
    #[cfg(not(target_family = "wasm"))]
    Ready(Result<crate::tab::Doc, TabFailure>),
    Open(Box<Tab>),
    Failed,
}

struct CardPreviewEntry {
    last_modified: u64,
    live_seq: Option<usize>,
    last_used: u64,
    state: CardPreviewState,
}

/// Live notification status for a `.thread` file in this workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadBadge {
    None,
    Running,
    Unseen,
}

pub struct Workspace {
    // User activity
    pub tabs: TabCache,
    pub tab_strip: Vec<Session>,
    /// Active session (not its destination — two sessions may share a dest).
    pub current_tab: Option<SessionId>,

    /// Most-recently-active last; used to pick focus when the current tab closes.
    activation_history: Vec<SessionId>,
    /// Closed tabs, most recent last (LIFO for `reopen_closed_tab`).
    closed_tabs: Vec<ClosedTab>,

    pub landing_page: LandingPage,
    pub account: Account,

    pub preview: Option<Tab>,
    /// In-flight search preview load. Displayed pane stays on [`Self::preview`]
    /// until this is Open/Failed (or 200ms, then a spinner).
    pub preview_pending: Option<Tab>,
    /// Bounded LRU cache of live `Presentation::Card` tabs for folder grid previews.
    card_previews: HashMap<Uuid, CardPreviewEntry>,
    card_preview_tick: u64,
    card_open_pass: u64,
    card_opens_this_pass: u8,
    /// A new search starts where the last one left off.
    pub last_search: SearchState,

    /// A session's fragment changed without the strip changing; persist it.
    sessions_changed: bool,
    /// Sheets explaining links the reader tried to open, the first showing.
    pub(crate) link_sheets: std::collections::VecDeque<crate::tab::LinkSheet>,
    /// The tab the sheets belong to; they close when it stops being current.
    pub(crate) link_sheet_tab: Option<Uuid>,
    /// The sheet's keys this frame, taken before anything else sees input:
    /// Open, then Cancel.
    pub(crate) link_sheet_keys: (bool, bool),

    // Files and task status
    pub tasks: TaskManager,
    pub files: Arc<RwLock<FileCache>>,
    pub images: ImageCache,
    pub previews: LinkPreviews,
    #[cfg(not(target_family = "wasm"))]
    pub threads: Arc<std::sync::Mutex<crate::tab::thread::ThreadSupervisor>>,
    pub last_save_all: Option<Instant>,
    pub last_sync_completed: Option<Instant>,

    // Output
    pub out: Response,

    // Resources & configuration
    pub cfg: WsPersistentStore,
    pub ctx: Context,
    pub(crate) open_guard: Arc<OpenGuard>,

    pub core: Lb,
    pub lb_rx: events::Receiver<Event>,
    /// The file cache's generation last seen.
    files_generation: u64,

    /// Touch hosts type through the software keyboard. iOS clears this while
    /// a hardware keyboard keeps the software one away.
    pub software_keyboard_in_use: bool,
    /// Activate-if-open / honor open-in-new-tab.
    pub desktop_tab_policy: bool,
    /// Show the top desktop Markdown formatting toolbar above notes.
    pub show_markdown_toolbar: bool,
    /// Show the desktop empty-vault welcome landing (including Import) when root has 0 files.
    pub empty_vault_welcome: bool,
    /// When true, clipboard image/file pastes in writable Markdown notes are returned in
    /// `out.pasted_attachments` for the host to attach off the UI thread instead of using
    /// the synchronous `imports/` folder fallback.
    pub delegate_clip_attachments: bool,
    pub sidebar_open: bool,
    pub focused_parent: Option<Uuid>, // set to the folder where new files should be created
    pub trackpad_history_swipe: bool,
    pub(crate) swipe: HistorySwipe,

    // Transient state (consider removing)
    pub landing_page_first_frame: bool,
    pub current_tab_changed: bool, // used to scroll to current tab when it changes
    pub last_set_title: Option<String>, // used to avoid re-setting the window title every frame

    // Transient rename state for the landing page file table
    pub landing_rename_target: Option<lb_rs::Uuid>,
    pub landing_rename_buffer: String,
}

#[derive(Clone, Copy)]
struct UserPresent(bool);

#[derive(Clone, Copy, Default)]
struct ContentAnchorCenterX(f32);

impl Workspace {
    pub fn set_user_present(&self) {
        self.ctx.data_mut(|d| {
            d.insert_temp(egui::Id::unique("user_present"), UserPresent(self.core.user_active()))
        });
    }

    pub fn user_present(ctx: &Context) -> bool {
        ctx.data(|d| {
            d.get_temp::<UserPresent>(egui::Id::unique("user_present"))
                .map(|p| p.0)
        })
        .unwrap_or(true)
    }

    /// Set the preferred horizontal center (in screen points, typically the full
    /// window's center X) for primary centered content columns in this workspace.
    /// Editors clamp cleanly inside their available rect and only shift when a
    /// side panel actually encroaches. Pass `None` to revert to local centering.
    pub fn set_content_anchor_center_x(ctx: &Context, center_x: Option<f32>) {
        ctx.data_mut(|d| {
            let id = egui::Id::unique("content_anchor_center_x");
            match center_x {
                Some(x) => {
                    d.insert_temp(id, ContentAnchorCenterX(x));
                }
                None => {
                    d.remove_temp::<ContentAnchorCenterX>(id);
                }
            }
        });
    }

    pub fn content_anchor_center_x(ctx: &Context) -> Option<f32> {
        ctx.data(|d| {
            d.get_temp::<ContentAnchorCenterX>(egui::Id::unique("content_anchor_center_x"))
                .map(|v| v.0)
        })
    }
}

impl Workspace {
    #[instrument(name = "Workspace::new", level = "trace", skip_all)]
    pub fn new(
        core: &Lb, ctx: &Context, persist: bool, file_cache: Option<Arc<RwLock<FileCache>>>,
    ) -> Self {
        let writable_dir = core.get_config().writeable_path;
        let writeable_dir = Path::new(&writable_dir);
        let writeable_path = writeable_dir.join("ws_persistence.json");
        let files = file_cache.unwrap_or_else(|| {
            Arc::new(RwLock::new(FileCache::new(core).expect("failed to initialize file cache")))
        });
        let (recent_crash, last_panic) = match core.recent_panic() {
            Ok(t) => (t.is_some_and(|t| (Local::now() - t).num_seconds().abs() <= 5), t),
            Err(_) => (true, None),
        };
        let cfg = WsPersistentStore::new(recent_crash, writeable_path, persist);
        let open_guard = Arc::new(OpenGuard::new(writeable_dir, persist, last_panic));
        let http = crate::egress::http_client();
        let previews = LinkPreviews::new(ctx.clone(), http.clone(), cfg.clone());
        let images =
            ImageCache::new(ctx.clone(), http, core.clone(), Arc::clone(&files), cfg.clone());
        #[cfg(not(target_family = "wasm"))]
        let threads = Arc::new(std::sync::Mutex::new(
            crate::tab::thread::ThreadSupervisor::new(ctx.clone(), core.clone(), cfg.clone()),
        ));
        ctx.set_zoom_factor(cfg.get_zoom_factor());

        #[cfg(not(target_family = "wasm"))]
        FileCache::keep(&files, core, ctx);
        let mut ws = Self {
            tabs: TabCache::new(),
            tab_strip: Vec::new(),
            current_tab: None,
            activation_history: Vec::new(),
            closed_tabs: Vec::new(),
            landing_page: cfg.get_landing_page(),
            account: core.get_account().cloned().expect("failed to get account"),

            tasks: TaskManager::new(core.clone(), ctx.clone()),
            files,
            images,
            previews,
            #[cfg(not(target_family = "wasm"))]
            threads,
            last_sync_completed: Default::default(),
            last_save_all: Default::default(),

            out: Default::default(),

            cfg,
            ctx: ctx.clone(),
            open_guard,
            core: core.clone(),
            files_generation: 0,

            software_keyboard_in_use: true,
            desktop_tab_policy: false,
            show_markdown_toolbar: true,
            empty_vault_welcome: false,
            delegate_clip_attachments: false,
            sidebar_open: false,
            focused_parent: Default::default(),
            trackpad_history_swipe: false,
            swipe: Default::default(),

            landing_page_first_frame: true,
            current_tab_changed: Default::default(),
            last_set_title: Default::default(),
            landing_rename_target: None,
            landing_rename_buffer: String::new(),
            lb_rx: core.subscribe(),
            preview: None,
            preview_pending: None,
            card_previews: HashMap::new(),
            card_preview_tick: 0,
            card_open_pass: 0,
            card_opens_this_pass: 0,
            last_search: SearchState::default(),
            sessions_changed: false,
            link_sheets: Default::default(),
            link_sheet_tab: None,
            link_sheet_keys: (false, false),
        };

        {
            let files = ws.files.read().unwrap();
            ws.landing_page.update_recent_files(&files);
        }

        let (open_sessions, current_tab_index) = ws.cfg.get_sessions();
        info!(persist, recent_crash, sessions = open_sessions.len(), "workspace init");
        let current_session_id = current_tab_index
            .and_then(|i| open_sessions.get(i))
            .map(|s| s.id);

        open_sessions.into_iter().for_each(|session| {
            let exists = session
                .place
                .dest
                .backing_file()
                .is_none_or(|id| core.get_file_by_id(id).is_ok());
            if exists {
                info!(dest = ?session.place.dest, "opening persisted session");
                ws.resume_session(session, false);
            }
        });
        if let Some(id) = current_session_id {
            if let Some(pos) = ws.tab_strip.iter().position(|s| s.id == id) {
                info!(?id, "setting persisted current tab");
                ws.make_current(pos);
            }
        }
        ws.last_search = ws.cfg.get_last_search();
        ws.files_generation = ws.files.read().unwrap().generation;
        ws
    }

    /// Ensure tab `tab_id` has loaded content for `dest`. Creates content if
    /// absent. Does not add to tab_strip or make current — callers decide
    /// visibility.
    pub fn open_dest(&mut self, tab_id: SessionId, dest: &Destination) {
        info!(?tab_id, ?dest, tabs = self.tab_strip.len(), "open dest");
        self.closed_tabs.retain(|c| c.slot.id != tab_id);

        if self.tabs.contains_key(&tab_id) {
            self.tabs.promote(&tab_id);
            if self
                .tabs
                .get(&tab_id)
                .is_some_and(|t| &t.destination == dest)
            {
                return;
            }
            if let (Some(tab), Destination::Search(state)) = (self.tabs.get_mut(&tab_id), dest) {
                if let ContentState::Open(TabContent::Search(search)) = &mut tab.content {
                    search.apply(state);
                    tab.destination = dest.clone();
                    return;
                }
            }
            if let (Some(tab), Destination::FileHistory { id, .. }) =
                (self.tabs.get_mut(&tab_id), dest)
            {
                if matches!(tab.content, ContentState::Open(TabContent::FileHistory { id: cur }) if cur == *id)
                {
                    tab.destination = dest.clone();
                    return;
                }
            }
            self.persist_tab_content(tab_id);
        }
        let file_id = dest.id();
        let res = self.resources();
        let salt = egui::Id::unique(tab_id.as_uuid());
        let (content, needs_load) = match dest {
            Destination::File(id) => match self.open_guard.refusal_before_load(*id) {
                Some(refusal) => (ContentState::Failed(TabFailure::Refused(refusal)), false),
                None if res.is_image(*id) => (open_content(dest, None, &res, salt, false), false),
                None => (ContentState::Loading(*id), true),
            },
            _ => (open_content(dest, None, &res, salt, false), false),
        };
        let mut tab = Tab::new(dest.clone(), content, salt, false);
        tab.reveal = self
            .tab_strip
            .iter()
            .find(|s| s.id == tab_id)
            .and_then(|s| s.place.fragment.clone())
            .map(|fragment| Reveal { fragment: Some(fragment), flash: false });
        self.tabs.insert(tab_id, tab);
        if needs_load {
            self.tasks.queue_load(LoadRequest {
                id: file_id,
                tab_created: true,
                make_current: false,
                is_preview: false,
                target: Some(tab_id),
            });
        }
    }

    /// Resume a persisted or recently-closed session in a new tab.
    pub fn resume_session(&mut self, session: Session, make_current: bool) {
        let dest = session.place.dest.clone();
        let tab_id = session.id;
        self.tab_strip.push(session);
        self.open_dest(tab_id, &dest);
        self.out.tabs_changed = true;
        if make_current {
            self.set_current_tab(Some(tab_id));
        }
    }

    #[instrument(level = "trace", skip_all)]
    pub fn create_tab(&mut self, dest: Destination, make_current: bool) {
        self.resume_session(Session::new(dest), make_current);
    }

    /// Lands session `tab_id`'s content on `fragment` once it can.
    fn land(&mut self, tab_id: SessionId, fragment: Option<Fragment>, flash: bool) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.reveal = Some(Reveal { fragment, flash });
        }
    }

    /// The current session left its fragment: the user scrolled or edited.
    fn leave_fragment(&mut self, tab_id: SessionId) {
        if let Some(session) = self.tab_strip.iter_mut().find(|s| s.id == tab_id) {
            if session.place.fragment.take().is_some() {
                self.sessions_changed = true;
            }
        }
    }

    pub fn clear_tab_rename(&mut self, tab_id: SessionId) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.rename = None;
        }
    }

    /// Reloads a refused document without its refusal; `target` is `None` for the preview.
    pub(crate) fn open_anyway(&mut self, id: Uuid, target: Option<SessionId>) {
        self.open_guard.open_anyway(id);
        let tab = match target {
            Some(sid) => self.tabs.get_mut(&sid),
            None => self.preview.as_mut(),
        };
        if let Some(tab) = tab {
            tab.content = ContentState::Loading(id);
        }
        self.tasks.queue_load(LoadRequest {
            id,
            tab_created: true,
            make_current: false,
            is_preview: target.is_none(),
            target,
        });
    }

    pub fn set_preview(&mut self, id: Option<lb_rs::Uuid>) {
        let Some(id) = id else {
            self.preview = None;
            self.preview_pending = None;
            return;
        };

        let is_doc = self
            .files
            .read()
            .unwrap()
            .get_by_id(id)
            .is_some_and(|f| f.is_document());
        if !is_doc {
            // Folder / non-doc: keep the last preview, drop an in-flight load.
            self.preview_pending = None;
            return;
        }

        if self.preview.as_ref().and_then(|t| t.id()) == Some(id) {
            self.preview_pending = None;
            return;
        }
        if self.preview_pending.as_ref().and_then(|t| t.id()) == Some(id) {
            return;
        }

        self.preview_pending = Some(Tab::new(
            Destination::File(id),
            ContentState::Loading(id),
            egui::Id::unique(lb_rs::Uuid::new_v4()),
            true,
        ));
        self.tasks.queue_load(LoadRequest {
            id,
            tab_created: true,
            make_current: false,
            is_preview: true,
            target: None,
        });
    }

    /// Move a finished pending preview into the displayed slot.
    pub fn promote_preview(&mut self) {
        if self
            .preview_pending
            .as_ref()
            .is_some_and(|t| t.preview_ready())
        {
            self.preview = self.preview_pending.take();
        }
    }

    /// Update the live split-preview target and optionally scroll a Markdown
    /// preview directly to `range` (for search hit navigation).
    pub fn set_preview_with_range(
        &mut self, id: Option<lb_rs::Uuid>, range: Option<std::ops::Range<usize>>,
    ) {
        self.set_preview(id);
        self.promote_preview();
        if let Some(id) = id {
            if let Some(md) = self
                .preview
                .as_mut()
                .filter(|t| t.id() == Some(id))
                .and_then(|t| t.markdown_mut())
            {
                md.preview_navigate(range);
            } else if let Some(md) = self
                .preview_pending
                .as_mut()
                .filter(|t| t.id() == Some(id))
                .and_then(|t| t.markdown_mut())
            {
                md.preview_navigate(range);
            }
        }
    }

    /// Paint the active split-preview tab clipped to `ui.max_rect()`.
    pub fn show_preview_pane(&mut self, ui: &mut egui::Ui) {
        ui.set_clip_rect(ui.max_rect());
        ui.push_id("unified_search_preview", |ui| {
            const LOAD_DELAY_SECS: f32 = 0.20;
            let pending_loading = self
                .preview_pending
                .as_ref()
                .is_some_and(|tab| !tab.preview_ready());
            let elapsed = self
                .preview_pending
                .as_ref()
                .map(|tab| tab.last_changed.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            if pending_loading && elapsed >= LOAD_DELAY_SECS {
                crate::style::loading_indicator(ui);
            } else if let Some(tab) = self.preview.as_mut() {
                let resp = self.open_guard.show(tab, |tab| tab.show(ui));
                if let Some(id) = resp.open_anyway {
                    self.open_anyway(id, None);
                }
                if pending_loading {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs_f32(
                            (LOAD_DELAY_SECS - elapsed).max(1.0 / 60.0),
                        ));
                }
            } else if pending_loading {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f32(
                        (LOAD_DELAY_SECS - elapsed).max(1.0 / 60.0),
                    ));
            }
        });
    }

    /// Render a real, read-only, non-interactive `Presentation::Card` preview
    /// of document `id` clipped to `ui.max_rect()`. Loads asynchronously off
    /// the UI thread, slices oversized text/thread payloads to a card-sized
    /// excerpt, budgets synchronous UI opens per frame, and keeps at most 24
    /// live cards in an LRU cache.
    /// Returns `true` when the live preview painted; `false` while loading or
    /// when unsupported.
    pub fn show_card_preview(&mut self, ui: &mut egui::Ui, id: lb_rs::Uuid) -> bool {
        const MAX_CARD_PREVIEWS: usize = 24;
        #[cfg(not(target_family = "wasm"))]
        const MAX_CARD_OPENS_PER_FRAME: u8 = 2;
        #[cfg(not(target_family = "wasm"))]
        const MAX_UNKNOWN_CARD_BYTES: u64 = 256 * 1024;

        let pass = ui.ctx().cumulative_pass_nr();
        if self.card_open_pass != pass {
            self.card_open_pass = pass;
            self.card_opens_this_pass = 0;
        }

        let (is_doc, file_name, last_modified, doc_type, size_bytes) = {
            let files = self.files.read().unwrap();
            match files.get_by_id(id) {
                Some(f) if f.is_document() => (
                    true,
                    f.name.clone(),
                    f.last_modified,
                    DocType::from_name(&f.name),
                    f.size_bytes,
                ),
                _ => (false, String::new(), 0, DocType::Unknown, 0),
            }
        };
        if !is_doc {
            return false;
        }

        // Track any live open tab for `id` so edits reflect immediately on grid cards
        // even before `File::last_modified` changes on sync.
        let live_tab_seq = self
            .tab_strip
            .iter()
            .find(|s| s.place.dest == Destination::File(id))
            .and_then(|s| self.tabs.get(&s.id))
            .filter(|t| matches!(t.content, ContentState::Open(_)))
            .map(|t| t.seq());

        self.card_preview_tick = self.card_preview_tick.wrapping_add(1);
        let tick = self.card_preview_tick;

        let stale = self
            .card_previews
            .get(&id)
            .is_some_and(|e| e.last_modified != last_modified || e.live_seq != live_tab_seq);
        if stale {
            self.card_previews.remove(&id);
        }

        if !self.card_previews.contains_key(&id) {
            // Evict least-recently-used entries before inserting.
            while self.card_previews.len() >= MAX_CARD_PREVIEWS {
                let Some(evict) = self
                    .card_previews
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| *k)
                else {
                    break;
                };
                self.card_previews.remove(&evict);
            }

            let mut res = self.resources();
            res.watched = false;
            let dest = Destination::File(id);
            let live_doc = if !res.is_image(id) {
                self.tab_strip
                    .iter()
                    .find(|s| s.place.dest == Destination::File(id))
                    .and_then(|s| self.tabs.get(&s.id))
                    .and_then(|t| {
                        let bytes = t.clone_content()?.bytes().into_owned();
                        Some(crate::tab::Doc {
                            name: file_name.clone(),
                            hmac: t.hmac(),
                            bytes,
                        })
                    })
            } else {
                None
            };

            if res.is_image(id) {
                let salt = egui::Id::unique(("card_preview", id));
                let state = match TabContent::open(&dest, None, &res, salt, true) {
                    Ok(content) => {
                        let mut tab = Tab::new(dest, ContentState::Open(content), salt, true);
                        tab.presentation = crate::tab::Presentation::Card;
                        CardPreviewState::Open(Box::new(tab))
                    }
                    Err(_) => CardPreviewState::Failed,
                };
                self.card_previews.insert(
                    id,
                    CardPreviewEntry {
                        last_modified,
                        live_seq: live_tab_seq,
                        last_used: tick,
                        state,
                    },
                );
            } else if let Some(doc) = live_doc {
                #[cfg(not(target_family = "wasm"))]
                let doc = prepare_card_preview_doc(doc);
                let salt = egui::Id::unique(("card_preview", id));
                let state = match TabContent::open(&dest, Some(doc), &res, salt, true) {
                    Ok(mut content) => {
                        if let TabContent::Markdown(md) = &mut content {
                            md.edit.renderer.tab_embeds.res = None;
                            md.edit.renderer.layout =
                                crate::tab::markdown_editor::MdLayout::card();
                        }
                        let mut tab = Tab::new(dest, ContentState::Open(content), salt, true);
                        tab.presentation = crate::tab::Presentation::Card;
                        CardPreviewState::Open(Box::new(tab))
                    }
                    Err(_) => CardPreviewState::Failed,
                };
                self.card_previews.insert(
                    id,
                    CardPreviewEntry {
                        last_modified,
                        live_seq: live_tab_seq,
                        last_used: tick,
                        state,
                    },
                );
            } else {
                #[cfg(not(target_family = "wasm"))]
                {
                    if matches!(doc_type, DocType::Unknown) && size_bytes > MAX_UNKNOWN_CARD_BYTES {
                        self.card_previews.insert(
                            id,
                            CardPreviewEntry {
                                last_modified,
                                live_seq: live_tab_seq,
                                last_used: tick,
                                state: CardPreviewState::Failed,
                            },
                        );
                    } else {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let ctx = self.ctx.clone();
                        std::thread::spawn(move || {
                            let loaded = res.load(id).map(prepare_card_preview_doc);
                            let _ = tx.send(loaded);
                            ctx.request_repaint();
                        });
                        self.card_previews.insert(
                            id,
                            CardPreviewEntry {
                                last_modified,
                                live_seq: live_tab_seq,
                                last_used: tick,
                                state: CardPreviewState::Loading(rx),
                            },
                        );
                    }
                }
                #[cfg(target_family = "wasm")]
                {
                    let _ = (doc_type, size_bytes);
                    self.card_previews.insert(
                        id,
                        CardPreviewEntry {
                            last_modified,
                            live_seq: live_tab_seq,
                            last_used: tick,
                            state: CardPreviewState::Failed,
                        },
                    );
                }
            }
        }

        // Poll async load completion and open within the per-frame budget so a grid of
        // newly visible cards never stalls a single UI frame.
        #[cfg(not(target_family = "wasm"))]
        {
            if let Some(entry) = self.card_previews.get_mut(&id) {
                if let CardPreviewState::Loading(rx) = &entry.state {
                    if let Ok(result) = rx.try_recv() {
                        entry.state = CardPreviewState::Ready(result);
                    }
                }
            }

            let is_ready = matches!(
                self.card_previews.get(&id),
                Some(CardPreviewEntry { state: CardPreviewState::Ready(_), .. })
            );
            if is_ready {
                if self.card_opens_this_pass < MAX_CARD_OPENS_PER_FRAME {
                    self.card_opens_this_pass += 1;
                    let result = match self.card_previews.get_mut(&id) {
                        Some(entry) => {
                            match std::mem::replace(&mut entry.state, CardPreviewState::Failed) {
                                CardPreviewState::Ready(res) => Some(res),
                                other => {
                                    entry.state = other;
                                    None
                                }
                            }
                        }
                        None => None,
                    };
                    if let Some(result) = result {
                        let mut res = self.resources();
                        res.watched = false;
                        let dest = Destination::File(id);
                        let salt = egui::Id::unique(("card_preview", id));
                        let next_state = match result
                            .and_then(|doc| TabContent::open(&dest, Some(doc), &res, salt, true))
                        {
                            Ok(mut content) => {
                                if let TabContent::Markdown(md) = &mut content {
                                    // Keep embedded cards from spawning nested embeds and use compact
                                    // thumbnail typography so 4–5 readable lines show per folder card.
                                    md.edit.renderer.tab_embeds.res = None;
                                    md.edit.renderer.layout =
                                        crate::tab::markdown_editor::MdLayout::card();
                                }
                                let mut tab = Tab::new(dest, ContentState::Open(content), salt, true);
                                tab.presentation = crate::tab::Presentation::Card;
                                CardPreviewState::Open(Box::new(tab))
                            }
                            Err(_) => CardPreviewState::Failed,
                        };
                        if let Some(entry) = self.card_previews.get_mut(&id) {
                            entry.state = next_state;
                        }
                    }
                } else {
                    ui.ctx().request_repaint();
                }
            }
        }

        let Some(entry) = self.card_previews.get_mut(&id) else {
            return false;
        };
        entry.last_used = tick;
        match &mut entry.state {
            CardPreviewState::Open(tab) => {
                // Preserve the host card's cursor (e.g. `PointingHand`) so internal
                // read-only editor surfaces never leak an I-beam `CursorIcon::Text`.
                let prev_cursor = ui.ctx().output(|o| o.cursor_icon);
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                ui.push_id(("folder_card_preview", id), |ui| {
                    let _ = tab.show(ui);
                });
                ui.ctx().set_cursor_icon(prev_cursor);
                true
            }
            _ => false,
        }
    }

    pub fn current_slot_index(&self) -> Option<usize> {
        let id = self.current_tab?;
        self.tab_strip.iter().position(|s| s.id == id)
    }

    pub fn current_dest(&self) -> Option<&Destination> {
        let id = self.current_tab?;
        self.tab_strip
            .iter()
            .find(|s| s.id == id)
            .map(|s| &s.place.dest)
    }

    pub fn is_empty(&self) -> bool {
        self.tab_strip.is_empty()
    }

    pub fn current_tab(&self) -> Option<&Tab> {
        self.current_tab.as_ref().and_then(|id| self.tabs.get(id))
    }

    pub fn current_tab_id(&self) -> Option<Uuid> {
        self.current_tab().and_then(|tab| tab.id())
    }

    fn mark_current_tab_changed(&mut self) {
        self.current_tab_changed = true;
        self.out.selected_file = self.current_tab_id();
        self.out.selected_session = self.current_tab;
    }

    fn set_current_tab(&mut self, tab_id: Option<SessionId>) {
        if let Some(old_id) = self.current_tab.take() {
            if Some(old_id) != tab_id {
                self.activation_history.retain(|id| *id != old_id);
                self.activation_history.push(old_id);
            }
        }
        self.current_tab = tab_id;
        #[cfg(not(target_family = "wasm"))]
        if let Some(tab) = self.current_tab() {
            if let ContentState::Open(TabContent::Thread(thread)) = &tab.content {
                if !thread.embedded && !thread.in_preview {
                    self.threads.lock().unwrap().mark_seen(thread.id);
                }
            }
        }
        self.mark_current_tab_changed();
    }

    /// Notification badge for `.thread` file `id` (`Running` takes precedence over `Unseen`).
    pub fn thread_badge(&self, id: Uuid) -> ThreadBadge {
        #[cfg(not(target_family = "wasm"))]
        {
            self.threads.lock().unwrap().badge(id)
        }
        #[cfg(target_family = "wasm")]
        {
            let _ = id;
            ThreadBadge::None
        }
    }

    /// Stop any active agent run and clear unseen status for `.thread` file `id`.
    pub fn stop_thread(&mut self, id: Uuid) {
        #[cfg(not(target_family = "wasm"))]
        self.threads.lock().unwrap().stop_and_clear(id);
        #[cfg(target_family = "wasm")]
        let _ = id;
    }

    pub fn current_tab_title(&self) -> Option<String> {
        self.current_tab().map(|tab| self.tab_title(tab))
    }

    pub fn current_tab_mut(&mut self) -> Option<&mut Tab> {
        self.current_tab.and_then(|id| self.tabs.get_mut(&id))
    }

    pub fn current_tab_markdown(&self) -> Option<&Markdown> {
        self.current_tab()?.markdown()
    }

    pub fn current_tab_markdown_mut(&mut self) -> Option<&mut Markdown> {
        self.current_tab_mut()?.markdown_mut()
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn current_tab_thread(&self) -> Option<&crate::tab::thread::Thread> {
        self.current_tab()?.thread()
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn current_tab_thread_mut(&mut self) -> Option<&mut crate::tab::thread::Thread> {
        self.current_tab_mut()?.thread_mut()
    }

    /// Synchronize the active tab's read-only state (e.g. archived files opened
    /// for inspection or restored live in place).
    pub fn set_current_tab_read_only(&mut self, read_only: bool) {
        if let Some(tab) = self.current_tab_mut() {
            if tab.read_only != read_only {
                tab.set_read_only(read_only);
            }
        }
    }
    pub fn current_tab_svg_mut(&mut self) -> Option<&mut SVGEditor> {
        self.current_tab_mut()?.svg_mut()
    }

    pub fn current_tab_image(&self) -> Option<&ImageViewer> {
        self.current_tab()?.image_viewer()
    }

    /// The active editable text widget for native (iOS) text input: the
    /// markdown document's editor. Lets the `UITextInput` FFI bridge target
    /// whichever editor is current without caring which kind of tab owns it.
    pub fn focused_mdedit_mut(&mut self) -> Option<&mut MdEdit> {
        let tab = self.current_tab_mut()?;
        if tab.markdown().is_some() {
            return tab.markdown_mut().map(|md| &mut md.edit);
        }
        #[cfg(not(target_family = "wasm"))]
        if let ContentState::Open(TabContent::Thread(thread)) = &mut tab.content {
            return Some(thread.composer_mut());
        }
        None
    }

    /// A text field of the editor's chrome (find, replace) has focus, so a
    /// platform text system's keystrokes are egui events, not edits.
    pub fn chrome_text_focused(&self) -> bool {
        self.current_tab_markdown()
            .is_some_and(|md| md.find.focused(&self.ctx))
    }

    /// Apply the gestures queued for the next frame now, so a host call that
    /// reads or arms gesture state sees them in order.
    pub fn flush_gestures(&mut self) {
        use crate::tab::markdown_editor::input::Event;
        let gestures = self
            .ctx
            .pop_events_where(&mut |e| matches!(e, crate::tab::Event::Markdown(Event::Gesture(_))));
        let Some(md) = self.focused_mdedit_mut() else { return };
        for event in gestures {
            if let crate::tab::Event::Markdown(Event::Gesture(gesture)) = event {
                md.apply_gesture(gesture);
            }
        }
    }

    /// Apply an edit from the platform text system to the focused editor now.
    /// A text change marks the tab changed so it saves.
    pub fn apply_platform_event(
        &mut self, event: crate::tab::markdown_editor::input::Event,
    ) -> lb_rs::model::text::buffer::Response {
        self.apply_platform(event, true)
    }

    /// [`Self::apply_platform_event`] with the caret reveal optional.
    pub fn apply_platform(
        &mut self, event: crate::tab::markdown_editor::input::Event, reveal: bool,
    ) -> lb_rs::model::text::buffer::Response {
        use crate::tab::markdown_editor::input::Event;
        self.core.app_foregrounded();
        // A selection written for a touch on the note takes focus from the
        // find field, as a click does on a desktop.
        if matches!(event, Event::Select { .. }) && self.chrome_text_focused() {
            if let Some(md) = self.current_tab_markdown() {
                md.focus(&self.ctx);
            }
        }
        let Some(md) = self.focused_mdedit_mut() else { return Default::default() };
        if md.renderer.readonly && !matches!(event, Event::Select { .. }) {
            return Default::default();
        }
        let resp = md.apply_platform(event, reveal);
        if resp.text_updated {
            if let Some(tab) = self.current_tab_mut() {
                let initialized = tab.markdown().is_none_or(|md| md.initialized);
                if !tab.read_only && initialized {
                    tab.last_changed = Instant::now();
                }
            }
        }
        resp
    }

    pub fn make_current(&mut self, i: usize) -> bool {
        let Some(slot) = self.tab_strip.get(i) else { return false };
        let tab_id = slot.id;
        let dest = slot.place.dest.clone();
        // Tab content may only live in the previous-frame buffer after close.
        self.tabs.promote(&tab_id);
        if self.tabs.get(&tab_id).is_none() {
            self.open_dest(tab_id, &dest);
        }
        if self.tabs.get(&tab_id).is_none() {
            return false;
        };
        self.set_current_tab(Some(tab_id));

        if let Some(md) = self.current_tab_markdown() {
            md.focus(&self.ctx);
        }

        self.ctx.request_repaint();

        true
    }

    /// Makes a tab whose dest is this file id current, if one exists.
    /// Prefers the current session, then the most recently activated match.
    pub fn make_current_by_id(&mut self, id: Uuid) -> bool {
        let dest = Destination::File(id);
        if let Some(i) = index_of_dest_to_activate(
            &self.tab_strip,
            self.current_tab,
            &self.activation_history,
            &dest,
        ) {
            self.make_current(i)
        } else {
            false
        }
    }

    /// Focus the session/tab instance with this id.
    pub fn make_current_by_session(&mut self, id: SessionId) -> bool {
        if let Some(i) = self.tab_strip.iter().position(|s| s.id == id) {
            self.make_current(i)
        } else {
            false
        }
    }

    /// Close every session whose dest is this file id (e.g. the file was deleted).
    pub fn close_tabs_for_dest(&mut self, dest_id: Uuid) {
        self.stop_thread(dest_id);
        let idxs: Vec<usize> = self
            .tab_strip
            .iter()
            .enumerate()
            .filter(|(_, s)| s.place.dest.id() == dest_id)
            .map(|(i, _)| i)
            .rev()
            .collect();
        for i in idxs {
            self.close_tab(i);
        }
    }

    pub fn close_session(&mut self, id: SessionId) {
        if let Some(i) = self.tab_strip.iter().position(|s| s.id == id) {
            self.close_tab(i);
        }
    }

    /// The saves every open tab of a file with unsaved edits needs, closed
    /// tabs included: the tab cache keeps those until they're saved.
    fn unsaved(&self) -> Vec<SaveRequest> {
        self.tabs
            .iter()
            .filter(|(_, tab)| matches!(tab.content, ContentState::Open(_)))
            .filter(|(_, tab)| tab.live.is_none())
            .filter(|(_, tab)| tab.is_dirty(&self.tasks))
            .filter_map(|(&origin, tab)| Some(SaveRequest { id: tab.id()?, origin }))
            .collect()
    }

    pub fn save_all_tabs(&mut self) {
        for request in self.unsaved() {
            self.tasks.queue_save(request);
        }
        self.last_save_all = Some(Instant::now());
    }

    /// Every edit is on disk: no save waits and none is needed. Quitting
    /// waits for this.
    pub fn saves_settled(&self) -> bool {
        self.tasks.saves_idle()
            && self.unsaved().is_empty()
            && !self.tabs.values().any(|tab| tab.live_unsettled())
    }

    pub fn save_tab(&mut self, i: usize) {
        let Some(slot) = self.tab_strip.get(i) else { return };
        self.queue_save_for_session(slot.id);
    }

    fn queue_save_for_session(&mut self, tab_id: SessionId) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            if tab.live.is_some() {
                tab.commit_live(true);
            } else if let Some(id) = tab.id() {
                if tab.is_dirty(&self.tasks) {
                    self.tasks.queue_save(SaveRequest { id, origin: tab_id });
                }
            }
        }
    }

    /// Persist (and stop) the current content before this session's dest changes.
    fn persist_tab_content(&mut self, tab_id: SessionId) {
        if let Some(svg) = self.tabs.get_mut(&tab_id).and_then(|tab| tab.svg_mut()) {
            svg.flush_viewport();
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            if let ContentState::Open(TabContent::MindMap(mm)) = &mut tab.content {
                mm.stop();
            }
        }
        self.queue_save_for_session(tab_id);
        self.tasks.check_launch(&mut self.tabs);
    }

    /// What tab content is built from, for this workspace's context.
    pub fn resources(&self) -> crate::tab::TabResources {
        crate::tab::TabResources {
            ctx: self.ctx.clone(),
            core: self.core.clone(),
            files: Arc::clone(&self.files),
            images: self.images.clone(),
            previews: self.previews.clone(),
            persistence: self.cfg.clone(),
            account: self.account.clone(),
            guard: Arc::clone(&self.open_guard),
            #[cfg(not(target_family = "wasm"))]
            threads: Arc::clone(&self.threads),
            watched: true,
        }
    }

    pub(crate) fn is_folder(&self, id: Uuid) -> bool {
        self.files
            .read()
            .unwrap()
            .get_by_id(id)
            .map(|f| f.is_folder())
            .unwrap_or(false)
    }

    /// How a file-tree / pins / recents / create-file open should treat tabs.
    /// `in_new_tab` is the explicit "open in new tab" request.
    fn tab_action_for_open(&self, dest: &Destination, in_new_tab: bool) -> TabAction {
        tab_action_for_open(
            self.tab_strip.iter().any(|s| &s.place.dest == dest),
            in_new_tab,
            self.desktop_tab_policy,
            self.cfg.get_open_in_new_tab(),
        )
    }

    /// Open `dest` from the file tree, pins, recents, or create-file.
    pub fn open_file(&mut self, id: Uuid, make_current: bool, in_new_tab: bool) {
        self.open_dest_as_session(Destination::File(id), make_current, in_new_tab);
    }

    pub fn open_dest_as_session(
        &mut self, dest: Destination, make_current: bool, in_new_tab: bool,
    ) {
        self.open_place(Place::new(dest), make_current, in_new_tab);
    }

    /// Opens `place` as the file tree does, landing on its fragment with a
    /// flash, as following a link does.
    pub fn open_place(&mut self, place: Place, make_current: bool, in_new_tab: bool) {
        let action = self.tab_action_for_open(&place.dest, in_new_tab);
        self.open_place_with(place, make_current, action);
    }

    fn open_place_with(&mut self, place: Place, make_current: bool, action: TabAction) {
        match action {
            TabAction::Activate => {
                if let Some(pos) = index_of_dest_to_activate(
                    &self.tab_strip,
                    self.current_tab,
                    &self.activation_history,
                    &place.dest,
                ) {
                    if place.fragment.is_some() {
                        self.navigate_session(pos, place);
                    }
                    if make_current {
                        self.make_current(pos);
                    }
                } else {
                    self.create_session(place, make_current);
                }
            }
            TabAction::Create => self.create_session(place, make_current),
            TabAction::Replace => self.replace_current_session_at(place, make_current),
            TabAction::Navigate => self.navigate_to_place(place),
        }
    }

    fn create_session(&mut self, place: Place, make_current: bool) {
        let session = Session::at(place);
        let (tab_id, fragment) = (session.id, session.place.fragment.clone());
        self.resume_session(session, make_current);
        if fragment.is_some() {
            self.land(tab_id, fragment, true);
        }
    }

    /// Reuse the current tab for a fresh session at `dest` (empty history).
    /// Creates a tab if the strip is empty.
    pub fn replace_current_session(&mut self, dest: Destination, make_current: bool) {
        self.replace_current_session_at(Place::new(dest), make_current);
    }

    fn replace_current_session_at(&mut self, place: Place, make_current: bool) {
        let Some(slot_idx) = self.current_slot_index() else {
            self.create_session(place, make_current);
            return;
        };
        let tab_id = self.tab_strip[slot_idx].id;
        let fragment = place.fragment.clone();
        if self.tab_strip[slot_idx].place.dest == place.dest
            && self.tab_strip[slot_idx].back.is_empty()
            && self.tab_strip[slot_idx].forward.is_empty()
        {
            if fragment.is_some() {
                self.navigate_session(slot_idx, place);
            }
            if make_current {
                self.make_current(slot_idx);
            }
            return;
        }
        self.tab_strip[slot_idx].replace_at(place.clone());
        self.open_dest(tab_id, &place.dest);
        if fragment.is_some() {
            self.land(tab_id, fragment, true);
        }
        self.out.tabs_changed = true;
        if make_current {
            self.set_current_tab(Some(tab_id));
        }
    }

    /// Navigate the current tab to `dest`, pushing the previous dest onto
    /// its back stack. Used for links and setting-off chrome.
    pub fn navigate_to(&mut self, dest: Destination) {
        self.navigate_to_place(Place::new(dest));
    }

    /// [`Self::navigate_to`] a place, landing on its fragment with a flash.
    /// A fragment within the current dest is a navigation of its own.
    pub fn navigate_to_place(&mut self, place: Place) {
        let Some(slot_idx) = self.current_slot_index() else {
            self.create_session(place, true);
            return;
        };
        if self.tab_strip[slot_idx].place.dest == place.dest && place.fragment.is_none() {
            self.make_current(slot_idx);
            return;
        }
        let tab_id = self.tab_strip[slot_idx].id;
        self.navigate_session(slot_idx, place);
        self.set_current_tab(Some(tab_id));
    }

    /// Moves session `i` to `place` with history, and lands there.
    fn navigate_session(&mut self, i: usize, place: Place) {
        let tab_id = self.tab_strip[i].id;
        let here = match self.tab_strip[i].place.dest == place.dest {
            true => self.tabs.get_mut(&tab_id).and_then(|t| t.here()),
            false => None,
        };
        let fragment = place.fragment.clone();
        self.tab_strip[i].navigate_to(place.clone(), here);
        self.open_dest(tab_id, &place.dest);
        if fragment.is_some() {
            self.land(tab_id, fragment, true);
        }
        self.out.tabs_changed = true;
    }

    /// Opens session `i`'s current place after a move through its history.
    /// Within one dest that's a landing; the start stands for no fragment.
    fn open_history_place(&mut self, i: usize) {
        let tab_id = self.tab_strip[i].id;
        let Place { dest, fragment } = self.tab_strip[i].place.clone();
        let same = self
            .tabs
            .get(&tab_id)
            .is_some_and(|t| t.destination == dest);
        self.open_dest(tab_id, &dest);
        if same {
            self.land(tab_id, fragment, false);
        }
        self.out.tabs_changed = true;
        self.set_current_tab(Some(tab_id));
    }

    /// Search results open in place whatever the new-tab preference, so Back
    /// returns to search. A file that's already open is focused instead.
    pub(crate) fn open_search_result(&mut self, id: Uuid) {
        let dest = Destination::File(id);
        match index_of_dest_to_activate(
            &self.tab_strip,
            self.current_tab,
            &self.activation_history,
            &dest,
        ) {
            Some(pos) => {
                self.make_current(pos);
            }
            None => self.navigate_to(dest),
        }
    }

    /// Esc after chip/query: back past search entries to the last other page,
    /// else close a tab that has only shown search.
    pub(crate) fn dismiss_search(&mut self) {
        let Some(i) = self.current_slot_index() else { return };
        let session = &self.tab_strip[i];
        let other = session
            .back
            .iter()
            .rev()
            .position(|p| !matches!(p.dest, Destination::Search(_)));
        match other {
            Some(n) => {
                for _ in 0..=n {
                    self.tab_strip[i].go_back();
                }
                self.open_history_place(i);
            }
            None if session_is_disposable_search(session) => self.close_tab(i),
            None => {}
        }
    }

    /// Keep the current entry in step with its search/folder page. A scope or
    /// browse-mode change is a navigation (Back undoes it); query and mode
    /// edits update the entry in place.
    pub(crate) fn record_search(&mut self, state: &SearchState) {
        if self.last_search != *state {
            self.last_search = state.clone();
        }
        let Some(i) = self.current_slot_index() else { return };
        let Destination::Search(saved) = &self.tab_strip[i].place.dest else { return };
        if saved == state {
            return;
        }
        let dest = Destination::Search(state.clone());
        if saved.scope_path != state.scope_path || saved.browse != state.browse {
            self.tab_strip[i].navigate(dest.clone());
        } else {
            self.tab_strip[i].place.dest = dest.clone();
        }
        let tab_id = self.tab_strip[i].id;
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.destination = dest;
        }
        self.out.tabs_changed = true;
    }

    /// Public entry for desktop's unified Folder / Recents / Shared / Search tab
    /// to sync destination, Back/Forward history, and session persistence.
    pub fn update_active_browse_state(&mut self, state: &SearchState) {
        if let Some(tab) = self.current_tab_mut() {
            if let ContentState::Open(TabContent::Search(search)) = &mut tab.content {
                search.apply(state);
            }
        }
        self.record_search(state);
    }

    /// Open or navigate a first-class Folder / Recents / Shared / Search tab.
    pub fn open_browse_tab(
        &mut self, browse: crate::search::BrowseMode, scope_path: String, new_tab: bool,
    ) {
        let state = SearchState {
            search_type: SearchType::Path,
            scope_path,
            query: String::new(),
            browse,
        };
        self.last_search = state.clone();
        let dest = Destination::Search(state);
        if new_tab {
            self.open_place_with(Place::new(dest), true, TabAction::Create);
        } else if matches!(
            self.current_dest(),
            Some(Destination::Search(_) | Destination::MindMap(_))
        ) {
            // Navigate the currently active folder/search/mind-map tab so Back steps cleanly.
            self.navigate_to(dest);
        } else if !self.cfg.get_open_in_new_tab() {
            self.navigate_to(dest);
        } else if let Some(existing) = self
            .tab_strip
            .iter()
            .position(|s| matches!(&s.place.dest, Destination::Search(st) if st.browse == browse && st.scope_path == self.last_search.scope_path && st.query.is_empty()))
        {
            self.make_current(existing);
        } else {
            self.open_place_with(Place::new(dest), true, TabAction::Create);
        }
    }

    /// Open a document's version history & diff viewer.
    ///
    /// Navigates in place when already viewing the file, its history, or folder activity
    /// (so Back returns straight to the source), otherwise honors tab deduplication &
    /// `open_in_new_tab` policy.
    pub fn open_file_history(
        &mut self, id: Uuid, from: Option<u64>, to: Option<u64>, in_new_tab: bool,
    ) {
        let dest = Destination::FileHistory { id, from, to };
        if in_new_tab {
            self.open_place_with(Place::new(dest), true, TabAction::Create);
            return;
        }
        let nav_in_place = match self.current_dest() {
            Some(Destination::File(cur)) if *cur == id => true,
            Some(Destination::FileHistory { id: cur, .. }) if *cur == id => true,
            Some(Destination::Search(st))
                if st.browse == crate::search::BrowseMode::FolderActivity =>
            {
                true
            }
            _ => false,
        };
        if nav_in_place {
            self.navigate_to(dest);
        } else {
            self.open_dest_as_session(dest, true, false);
        }
    }

    /// Exit a document's version history view back to the document itself in place.
    ///
    /// Navigates the active `Destination::FileHistory { id, .. }` slot back to
    /// `Destination::File(id)` in place (stepping Back when the previous history entry
    /// is already `Destination::File(id)`), never opening a second tab or stranding a
    /// stale History tab.
    pub fn close_file_history(&mut self, id: Uuid) {
        if let Some(slot_idx) = self.current_slot_index() {
            if matches!(
                self.tab_strip[slot_idx].place.dest,
                Destination::FileHistory { id: cur, .. } if cur == id
            ) {
                let back_is_file = self.tab_strip[slot_idx]
                    .back
                    .last()
                    .is_some_and(|p| p.dest == Destination::File(id));
                if back_is_file {
                    self.back();
                } else {
                    self.navigate_to(Destination::File(id));
                }
                return;
            }
        }
        self.open_file(id, true, false);
    }

    /// Update the active `Destination::FileHistory` range in place (e.g. while scrubbing
    /// handles) so URLs, Copy Link, and session persistence stay in sync without flooding
    /// Back history on every drag frame.
    pub fn update_active_file_history(&mut self, id: Uuid, from: Option<u64>, to: Option<u64>) {
        let Some(i) = self.current_slot_index() else { return };
        let Destination::FileHistory { id: cur, .. } = &self.tab_strip[i].place.dest else {
            return;
        };
        if *cur != id {
            return;
        }
        let next = Destination::FileHistory { id, from, to };
        if self.tab_strip[i].place.dest == next {
            return;
        }
        self.tab_strip[i].place.dest = next.clone();
        let tab_id = self.tab_strip[i].id;
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.destination = next;
        }
        self.out.tabs_changed = true;
    }

    /// Switch the active folder tab to Mind Map scoped to `folder_id` in place so
    /// Back/Forward and the `Files | Activity | Mind Map` switcher transition seamlessly.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_folder_mind_map(&mut self, folder_id: Uuid) {
        let dest = Destination::MindMap(folder_id);
        if matches!(self.current_dest(), Some(Destination::Search(_) | Destination::MindMap(_))) {
            self.navigate_to(dest);
        } else {
            self.open_dest_as_session(dest, true, false);
        }
    }

    pub fn open_file_at_range(
        &mut self, id: Uuid, byte_range: std::ops::Range<usize>, in_new_tab: bool,
    ) {
        let fragment = Some(Fragment::Selection(byte_range));
        self.open_place(Place::at(Destination::File(id), fragment), true, in_new_tab);
    }

    pub fn navigate_to_range(&mut self, id: Uuid, byte_range: std::ops::Range<usize>) {
        let fragment = Some(Fragment::Selection(byte_range));
        self.navigate_to_place(Place::at(Destination::File(id), fragment));
    }

    /// Opens a file a link names, with the heading or `#msg=` fragment its
    /// `#fragment` names. In place unless `in_new_tab`, so Back returns.
    pub fn open_link(&mut self, id: Uuid, heading: Option<String>, in_new_tab: bool) {
        let fragment = heading.as_deref().and_then(Fragment::from_url);
        self.follow_link(Place::at(Destination::File(id), fragment), in_new_tab);
    }

    /// Opens note `id` landing on the link at `byte_range`, as a heading
    /// link lands. In place unless `in_new_tab`, so Back returns.
    pub fn open_link_at(&mut self, id: Uuid, byte_range: std::ops::Range<usize>, in_new_tab: bool) {
        let fragment = Some(Fragment::Text(byte_range));
        self.follow_link(Place::at(Destination::File(id), fragment), in_new_tab);
    }

    fn follow_link(&mut self, place: Place, in_new_tab: bool) {
        match in_new_tab {
            true => self.open_place_with(place, true, TabAction::Create),
            false => self.navigate_to_place(place),
        }
    }

    /// Opens a file from outside the app (an `open/` URL) at the heading its
    /// `#fragment` names.
    pub fn open_file_at_heading(&mut self, id: Uuid, heading: String, in_new_tab: bool) {
        let fragment = Some(heading)
            .filter(|h| !h.is_empty())
            .map(Fragment::Heading);
        self.open_place(Place::at(Destination::File(id), fragment), true, in_new_tab);
    }

    /// Records what the current tab reported about its fragment this frame.
    pub fn note_fragment_left(&mut self, left: bool) {
        if let (true, Some(tab_id)) = (left, self.current_tab) {
            self.leave_fragment(tab_id);
        }
    }

    /// Clears the current tab's active fragment (e.g. dismissing a `#msg=N` chip).
    pub fn clear_current_fragment(&mut self) {
        if let Some(tab_id) = self.current_tab {
            self.leave_fragment(tab_id);
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(thread) = self.current_tab_thread_mut() {
            thread.clear_active_msg_link();
        }
    }

    /// Persists a session whose fragment changed, if any did this frame.
    pub(crate) fn take_sessions_changed(&mut self) -> bool {
        std::mem::take(&mut self.sessions_changed)
    }

    pub fn back(&mut self) {
        let Some(slot_idx) = self.current_slot_index() else { return };
        if !self.tab_strip[slot_idx].go_back() {
            return;
        }
        self.open_history_place(slot_idx);
    }

    /// Android Back closes the active session and lands on Welcome, preserving other tabs.
    pub fn close_current_tab_to_welcome(&mut self) -> bool {
        let Some(i) = self.current_slot_index() else { return false };
        self.close_tab(i);
        self.set_current_tab(None);
        self.out.tabs_changed = true;
        self.ctx.request_repaint();
        true
    }

    pub fn can_back(&self) -> bool {
        self.current_slot_index()
            .and_then(|i| self.tab_strip.get(i))
            .is_some_and(|s| !s.back.is_empty())
    }

    pub fn forward(&mut self) {
        let Some(slot_idx) = self.current_slot_index() else { return };
        if !self.tab_strip[slot_idx].go_forward() {
            return;
        }
        self.open_history_place(slot_idx);
    }

    pub fn can_forward(&self) -> bool {
        self.current_slot_index()
            .and_then(|i| self.tab_strip.get(i))
            .is_some_and(|s| !s.forward.is_empty())
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tab_strip.len() || to >= self.tab_strip.len() {
            return;
        }

        let slot = self.tab_strip.remove(from);
        self.tab_strip.insert(to, slot);
        self.out.tabs_changed = true;
        self.ctx.request_repaint();
    }

    pub fn close_tab(&mut self, i: usize) {
        let Some(slot) = self.tab_strip.get(i) else { return };
        let tab_id = slot.id;
        if let Some(svg) = self.tabs.get_mut(&tab_id).and_then(|tab| tab.svg_mut()) {
            svg.flush_viewport();
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            if let ContentState::Open(TabContent::MindMap(mm)) = &mut tab.content {
                mm.stop();
            }
        }

        self.save_tab(i);

        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            if let Some(md) = tab.markdown_mut() {
                md.surrender_focus(&self.ctx);
            }
        }

        // Capture placement before remove: adjacent tab ids + index.
        let left = i
            .checked_sub(1)
            .and_then(|j| self.tab_strip.get(j))
            .map(|s| s.id);
        let right = self.tab_strip.get(i + 1).map(|s| s.id);

        let closed_slot = self.tab_strip.remove(i);
        info!(?tab_id, dest = ?closed_slot.place.dest, tabs = self.tab_strip.len(), "closed tab");
        self.out.tabs_changed = true;
        self.activation_history.retain(|id| *id != tab_id);
        self.closed_tabs.retain(|c| c.slot.id != tab_id);
        self.closed_tabs
            .push(ClosedTab { slot: closed_slot, left, right, index: i });
        const MAX_CLOSED_TABS: usize = 20;
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            self.closed_tabs.remove(0);
        }

        if self.current_tab == Some(tab_id) {
            let mut previous = None;
            while let Some(id) = self.activation_history.pop() {
                if self.tab_strip.iter().any(|s| s.id == id) {
                    previous = Some(id);
                    break;
                }
            }
            let next = previous.or_else(|| {
                if self.tab_strip.is_empty() {
                    None
                } else {
                    let new_idx = i.min(self.tab_strip.len() - 1);
                    Some(self.tab_strip[new_idx].id)
                }
            });
            self.current_tab = None;
            self.set_current_tab(next);
        }
    }

    pub fn close_all_tabs(&mut self) {
        while !self.tab_strip.is_empty() {
            self.close_tab(0);
        }
    }

    pub fn close_other_tabs(&mut self, keep: usize) {
        let Some(keep_id) = self.tab_strip.get(keep).map(|s| s.id) else {
            return;
        };
        for i in (0..self.tab_strip.len()).rev() {
            if self.tab_strip.get(i).is_some_and(|s| s.id != keep_id) {
                self.close_tab(i);
            }
        }
    }

    pub fn close_tabs_to_left(&mut self, i: usize) {
        if i == 0 || i >= self.tab_strip.len() {
            return;
        }
        for j in (0..i).rev() {
            self.close_tab(j);
        }
    }

    pub fn close_tabs_to_right(&mut self, i: usize) {
        if i + 1 >= self.tab_strip.len() {
            return;
        }
        for j in (i + 1..self.tab_strip.len()).rev() {
            self.close_tab(j);
        }
    }

    pub fn can_reopen_closed_tab(&self) -> bool {
        !self.closed_tabs.is_empty()
    }

    /// Restores the most recently closed tab (with back/forward) near its
    /// prior place in the strip, and focuses it.
    pub fn reopen_closed_tab(&mut self) {
        while let Some(closed) = self.closed_tabs.pop() {
            if self.restore_closed_tab(closed) {
                return;
            }
        }
    }

    pub fn reopen_closed_session(&mut self, id: SessionId) {
        if self.make_current_by_session(id) {
            return;
        }
        if let Some(i) = self.closed_tabs.iter().rposition(|c| c.slot.id == id) {
            let closed = self.closed_tabs.remove(i);
            self.restore_closed_tab(closed);
        }
    }

    fn restore_closed_tab(&mut self, closed: ClosedTab) -> bool {
        let dest = closed.slot.place.dest.clone();
        let tab_id = closed.slot.id;
        if self.tab_strip.iter().any(|s| s.id == tab_id) {
            return false;
        }
        let exists = dest
            .backing_file()
            .is_none_or(|id| self.files.read().unwrap().get_by_id(id).is_some());
        if !exists {
            return false;
        }

        let at = self.reopen_insert_index(&closed);
        self.tab_strip.insert(at, closed.slot);
        self.open_dest(tab_id, &dest);
        self.out.tabs_changed = true;
        self.make_current(at);
        true
    }

    /// Resolve where a closed tab should land in the current strip.
    /// Prefer adjacent tab ids still open; else fall back to saved index.
    fn reopen_insert_index(&self, closed: &ClosedTab) -> usize {
        let pos = |id: &SessionId| self.tab_strip.iter().position(|s| &s.id == id);
        let left = closed.left.as_ref().and_then(pos);
        let right = closed.right.as_ref().and_then(pos);

        if let (Some(l), Some(r)) = (left, right) {
            if l < r {
                return l + 1;
            }
        }
        if let Some(l) = left {
            return l + 1;
        }
        if let Some(r) = right {
            return r;
        }
        closed.index.min(self.tab_strip.len())
    }

    /// Closed sessions, most recently closed first.
    pub fn recently_closed_tabs(&self) -> Vec<&Session> {
        self.closed_tabs.iter().rev().map(|c| &c.slot).collect()
    }

    #[cfg(not(target_family = "wasm"))]
    fn pump_threads(&mut self) {
        let active_file_id = self.current_tab_id();
        let outcome = self.threads.lock().unwrap().pump_all(active_file_id);
        for (_, tab) in self.tabs.iter_mut() {
            if let ContentState::Open(TabContent::Thread(thread)) = &mut tab.content {
                thread.sync_from_supervisor();
            }
        }
        if let Some(tab) = self.current_tab() {
            if let ContentState::Open(TabContent::Thread(thread)) = &tab.content {
                if !thread.embedded && !thread.in_preview {
                    if self.threads.lock().unwrap().mark_seen(thread.id) {
                        self.ctx.request_repaint();
                    }
                }
            }
        }
        for forked_id in outcome.background_forks {
            self.open_file(forked_id, true, true);
        }
    }

    /// Catches up with active background threads and a file cache swapped in
    /// since the last frame: recents, link previews, and tabs whose files are gone.
    pub fn process_bg_tasks(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.pump_threads();

        let files = self.files.read().unwrap();
        if files.generation == self.files_generation {
            return;
        }
        self.files_generation = files.generation;
        self.landing_page.update_recent_files(&files);
        self.out.file_cache_updated = true;
        self.previews.bump();
        let pending: Vec<Uuid> = files.shared_roots.iter().map(|f| f.id).collect();
        let mut seen = self.cfg.get_seen_pending_shares();
        seen.retain(|id| pending.contains(id));
        self.cfg.set_seen_pending_shares(seen);
        let mut ids_to_delete = vec![];
        for slot in &self.tab_strip {
            if let Destination::File(id) = slot.place.dest {
                // A background snapshot can predate a newly opened file.
                if files.get_by_id(id).is_none() && self.core.get_file_by_id(id).is_err() {
                    info!(%id, "file gone after cache refresh");
                    ids_to_delete.push(slot.id);
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        self.threads
            .lock()
            .unwrap()
            .prune_missing(|id| files.get_by_id(id).is_some() || self.core.get_file_by_id(id).is_ok());
        drop(files);

        for tab_id in ids_to_delete {
            if let Some(idx) = self.tab_strip.iter().position(|s| s.id == tab_id) {
                self.close_tab(idx);
            }
        }
    }

    fn is_live(&self, session: SessionId) -> bool {
        self.tabs
            .get_any(&session)
            .is_some_and(|tab| tab.live.is_some())
    }

    pub fn process_lb_updates(&mut self) {
        loop {
            match self.lb_rx.try_recv() {
                Ok(evt) => match evt {
                    Event::DocumentWritten(id, actor, _) => {
                        self.images.reload(id);
                        self.card_previews.remove(&id);
                        let event_origin = match actor {
                            Actor::Sync => {
                                self.core.app_foregrounded();
                                None
                            }
                            Actor::User(origin) => origin,
                        };
                        for session in &self.tab_strip {
                            if session.place.dest.backing_file() != Some(id) {
                                continue;
                            }
                            if event_origin == Some(session.id.as_uuid()) {
                                continue;
                            }
                            if self.is_live(session.id) {
                                continue;
                            }
                            self.tasks.queue_load(LoadRequest {
                                id,
                                tab_created: false,
                                make_current: false,
                                is_preview: false,
                                target: Some(session.id),
                            });
                        }
                    }
                    Event::IpcChangesApplied(_) => {
                        self.images.reload_files();
                        self.card_previews.clear();
                        for session in &self.tab_strip {
                            if self.is_live(session.id) {
                                continue;
                            }
                            if let Some(id) = session.place.dest.backing_file() {
                                self.tasks.queue_load(LoadRequest {
                                    id,
                                    tab_created: false,
                                    make_current: false,
                                    is_preview: false,
                                    target: Some(session.id),
                                });
                            }
                        }
                    }
                    _ => {}
                },
                #[cfg(not(target_family = "wasm"))]
                Err(TryRecvError::Empty) => {
                    break;
                }
                Err(e) => {
                    tracing::warn!("cannot recv events from lb-rs {e:?}");
                    break;
                }
            }
        }
    }

    /// Handle clipboard-like events (`Drop`/`Paste`). Import image or file
    /// bytes into Lockbook, then push a Markdown link for the editor to apply
    /// later this frame.
    ///
    /// Only runs when the current tab is a non-readonly markdown editor —
    /// other tab types (SVG, image viewer, PDF) handle clipboard events
    /// themselves. Non-clip events are left in the queue.
    pub fn process_clip_events(&mut self) {
        let Some(file_id) = self.current_tab().and_then(|tab| {
            let md = tab.markdown()?;
            // image paste inserts `![](…)` markdown
            if md.edit.renderer.readonly || md.edit.renderer.kind != Syntax::Markdown {
                None
            } else {
                Some(md.edit.file_id)
            }
        }) else {
            return;
        };

        let events = self.ctx.pop_events_where(&mut |e| {
            matches!(e, crate::tab::Event::Drop { .. } | crate::tab::Event::Paste { .. })
        });
        if events.is_empty() {
            return;
        }

        for event in events {
            let content = match event {
                crate::tab::Event::Drop { content, .. }
                | crate::tab::Event::Paste { content, .. } => content,
                _ => continue,
            };
            if self.delegate_clip_attachments {
                for clip in content {
                    match clip {
                        crate::tab::ClipContent::Image(data) => {
                            self.out.pasted_attachments.push(
                                crate::output::PastedAttachment::Bytes {
                                    doc_id: file_id,
                                    name: None,
                                    data,
                                },
                            );
                        }
                        crate::tab::ClipContent::NamedImage { name, data } => {
                            self.out.pasted_attachments.push(
                                crate::output::PastedAttachment::Bytes {
                                    doc_id: file_id,
                                    name: Some(name),
                                    data,
                                },
                            );
                        }
                        crate::tab::ClipContent::Files(paths) => {
                            if !paths.is_empty() {
                                self.out.pasted_attachments.push(
                                    crate::output::PastedAttachment::Paths {
                                        doc_id: file_id,
                                        paths,
                                    },
                                );
                            }
                        }
                    }
                }
                continue;
            }
            for clip in content {
                let (name, data) = match clip {
                    crate::tab::ClipContent::Image(data) => (None, data),
                    crate::tab::ClipContent::NamedImage { name, data } => (Some(name), data),
                    crate::tab::ClipContent::Files(..) => {
                        // todo: support file drop & paste
                        continue;
                    }
                };
                let file =
                    match crate::tab::import_image(&self.core, file_id, name.as_deref(), &data) {
                        Ok(file) => file,
                        Err(error) => {
                            self.out.failure_messages.push(error);
                            continue;
                        }
                    };

                // Refresh before the markdown event lands, so the link it
                // writes finds the imported file.
                let Ok(cache) = FileCache::new(&self.core) else {
                    self.out
                        .failure_messages
                        .push("Could not refresh imported files".to_owned());
                    continue;
                };
                let link = crate::tab::imported_image_link(&cache, file_id, &file);
                self.files.write().unwrap().replace(cache);
                match link {
                    Ok(link) => {
                        self.ctx
                            .push_markdown_event(crate::tab::markdown_editor::Event::Replace {
                                region: crate::tab::markdown_editor::input::Region::Selection,
                                text: link,
                                advance_cursor: true,
                            });
                    }
                    Err(error) => self.out.failure_messages.push(error),
                }
            }
        }
    }

    pub fn process_task_updates(&mut self) {
        let task_manager::Response { completed_loads, completed_saves } = self.tasks.update();

        let start = Instant::now();
        let _loads = (!completed_loads.is_empty()).then(|| {
            trace_span!("Workspace::apply_completed_loads", n = completed_loads.len()).entered()
        });
        for load in completed_loads {
            // scope indentation preserves git history
            {
                let CompletedLoad {
                    request: LoadRequest { id, tab_created, make_current, is_preview, target },
                    content_result,
                    timing: _,
                } = load;

                let core = self.core.clone();
                let res = self.resources();

                let tab_opt = if is_preview {
                    self.preview_pending
                        .as_mut()
                        .filter(|t| t.id() == Some(id))
                        .or_else(|| self.preview.as_mut().filter(|t| t.id() == Some(id)))
                } else {
                    self.tabs.find_for_load_mut(id, target)
                };
                if let Some(tab) = tab_opt {
                    // The async-rebuilt cache can trail a create or rename;
                    // the name that picks the editor comes from core.
                    let Ok(file) = core.get_file_by_id(id) else {
                        // genuinely gone (e.g. deleted): fail the tab
                        // rather than discard the load and hang in Loading.
                        let msg = format!("failed to load file: {id} not found");
                        error!(msg);
                        tab.content = ContentState::Failed(TabFailure::SimpleMisc(msg.clone()));
                        self.out.failure_messages.push(msg);
                        continue;
                    };
                    let (hmac, bytes) = match content_result {
                        Ok(loaded) => loaded,
                        Err(err) => {
                            error!("failed to load file: {err:?}");
                            let failure = TabFailure::from(err);
                            self.out.failure_messages.push(failure.msg());
                            tab.content = ContentState::Failed(failure);
                            continue;
                        }
                    };
                    let files = self.files.read().unwrap();
                    let is_archived = files.get_by_id(id).is_some_and(|f| f.is_archived)
                        || files
                            .ancestors(id)
                            .into_iter()
                            .any(|aid| files.get_by_id(aid).is_some_and(|f| f.is_archived));
                    let read_only = files.get_by_id(id).is_some()
                        && (files.access(id, &self.account) == UserAccessMode::Read
                            || is_archived);
                    drop(files);
                    tab.read_only = read_only || is_preview;

                    // a reload keeps the open editor and its unsaved edits;
                    // bytes the open path would refuse reopen the tab instead
                    let kept_live = !tab_created
                        && tab.live.as_ref().is_some_and(|live| live.doc.id() == id)
                        && matches!(tab.content, ContentState::Open(_));
                    let reloaded = kept_live
                        || !tab_created
                            && content_reloads(&tab.content, &file.name, &bytes, &res.guard, id)
                            && match &mut tab.content {
                                ContentState::Open(content) => content.reload(hmac, &bytes),
                                _ => false,
                            };
                    if !reloaded {
                        let doc = crate::tab::Doc { name: file.name, hmac, bytes };
                        let dest = tab.destination.clone();
                        tab.content = open_content(&dest, Some(doc), &res, tab.salt, tab.read_only);
                        tab.live = None;
                        if matches!(tab.content, ContentState::Failed(TabFailure::Refused(_))) {
                            self.out.tabs_changed |= !is_preview;
                            continue;
                        }
                    }
                    if !is_preview && tab.live.is_none() && core.is_v3(id).unwrap_or(false) {
                        let ctx = self.ctx.clone();
                        match core.open_live_doc(id, Arc::new(move || ctx.request_repaint())) {
                            Ok(doc) => tab.live = Some(crate::tab::live::Live::new(doc)),
                            Err(err) => error!("failed to open {id} live: {err:?}"),
                        }
                    }
                    tab.first_draw = true;

                    if is_preview {
                        if let Some(md) = tab.markdown_mut() {
                            md.initialized = true;
                            md.in_preview = true;
                        }
                        // A thread's first frame would focus its message box,
                        // stealing focus from the search query.
                        #[cfg(not(target_family = "wasm"))]
                        if let ContentState::Open(TabContent::Thread(thread)) = &mut tab.content {
                            thread.initialized = true;
                            thread.in_preview = true;
                        }
                    } else {
                        self.out.tabs_changed = true;
                    }
                } else if !is_preview {
                    error!("failed to load file: tab not found");
                };

                if make_current {
                    if let Some(sid) = target {
                        self.make_current_by_session(sid);
                    } else {
                        self.make_current_by_id(id);
                    }
                }
            }
        }
        drop(_loads);
        start.warn_after("processing completed loads", Duration::from_millis(100));

        let start = Instant::now();
        let _saves = (!completed_saves.is_empty()).then(|| {
            trace_span!("Workspace::apply_completed_saves", n = completed_saves.len()).entered()
        });
        for save in completed_saves {
            // nested scope indentation preserves git history
            {
                {
                    let CompletedSave {
                        request: SaveRequest { id, origin },
                        content,
                        new_hmac_result,
                        timing: CompletedTiming { queued_at: _, started_at, completed_at: _ },
                    } = save;

                    let tab = self
                        .tabs
                        .get_any_mut(&origin)
                        .filter(|t| t.destination.backing_file() == Some(id));
                    if let Some(tab) = tab {
                        match new_hmac_result {
                            Ok(hmac) => {
                                tab.last_saved = started_at;
                                tab.saved(hmac, content);
                            }
                            Err(err) => {
                                if err.kind == LbErrKind::ReReadRequired {
                                    debug!(
                                        "reloading file after save failed with re-read required: {}",
                                        id
                                    );
                                    self.tasks.queue_load(LoadRequest {
                                        id,
                                        tab_created: false,
                                        make_current: false,
                                        is_preview: false,
                                        target: Some(origin),
                                    });
                                } else {
                                    tab.content = ContentState::Failed(TabFailure::Unexpected(
                                        format!("{err:?}"),
                                    ))
                                }
                            }
                        }
                    }
                }
            }
        }
        drop(_saves);
        start.warn_after("processing completed saves", Duration::from_millis(100));

        let commit = self.cfg.get_auto_save();
        for tab in self.tabs.values_mut() {
            let driven = tab.drive_live(commit);
            self.out.tabs_changed |= driven.changed;
            if let Some(wait) = driven.wait {
                self.ctx.request_repaint_after(wait);
            }
        }

        // background work: queue
        let now = Instant::now();

        let start = Instant::now();
        if self.cfg.get_auto_save() {
            if let Some(last_save_all) = self.last_save_all {
                let instant_of_next_save_all = last_save_all + Duration::from_secs(1);
                if instant_of_next_save_all < now {
                    self.save_all_tabs();
                } else {
                    let duration_until_next_save_all = instant_of_next_save_all - now;
                    self.ctx.request_repaint_after(duration_until_next_save_all);
                }
            } else {
                self.save_all_tabs();
            }
        }
        start.warn_after("processing auto save", Duration::from_millis(100));

        // background work: launch
        let start = Instant::now();
        self.tasks.check_launch(&mut self.tabs);
        start.warn_after("processing task launch", Duration::from_millis(100));
    }

    pub fn create_doc_at(&mut self, is_drawing: bool, parent: Uuid) {
        let file_format = if is_drawing { "svg" } else { "md" };
        let date = Local::now().format("%Y-%m-%d");
        let name = NameComponents::from(&format!("{date}.{file_format}"))
            .free_number_in(&self.core.get_children(&parent).unwrap());

        let result = self
            .core
            .create_file(&name, &parent, FileType::Document)
            .map_err(|err| format!("{err:?}"));

        if let Ok(file) = &result {
            self.files
                .write()
                .unwrap()
                .insert_created_file(file.clone());
            self.out.file_cache_updated = true;
            self.open_file(file.id, true, false);
        }
        self.out.file_created = Some(result);
        self.ctx.request_repaint();
    }

    /// Create `names` under `parent` — folders, then a document last — and
    /// navigate to the document.
    pub fn create_note_at(&mut self, parent: Uuid, names: &[String]) {
        let mut parent = parent;
        for (i, name) in names.iter().enumerate() {
            let file_type =
                if i + 1 == names.len() { FileType::Document } else { FileType::Folder };
            let result = self
                .core
                .create_file(name, &parent, file_type)
                .map_err(|err| format!("{err:?}"));
            match &result {
                Ok(file) => {
                    self.files
                        .write()
                        .unwrap()
                        .insert_created_file(file.clone());
                    self.out.file_cache_updated = true;
                    parent = file.id;
                }
                Err(err) => {
                    self.out
                        .failure_messages
                        .push(format!("Create failed: {err}"));
                    self.out.file_created = Some(result);
                    return;
                }
            }
            if file_type == FileType::Document {
                self.navigate_to(crate::tab::Destination::File(parent));
                self.out.file_created = Some(result);
            }
        }
        self.ctx.request_repaint();
    }

    pub fn create_folder_at(&mut self, parent: Uuid) {
        let date = Local::now().format("%Y-%m-%d");
        let name = NameComponents::folder(&date.to_string())
            .free_number_in(&self.core.get_children(&parent).unwrap());

        let result = self
            .core
            .create_file(&name, &parent, FileType::Folder)
            .map_err(|err| format!("{err:?}"));

        if let Ok(file) = &result {
            self.files
                .write()
                .unwrap()
                .insert_created_file(file.clone());
            self.out.file_cache_updated = true;
        }
        self.out.file_created = Some(result);
        self.ctx.request_repaint();
    }

    pub fn effective_focused_parent(&self) -> Uuid {
        let get_by_id_cached_read_through = |id| {
            let files_arc = Arc::clone(&self.files);
            let files_guard = files_arc.read().unwrap();
            files_guard.get_by_id(id).cloned()
        };

        let focused_parent = || {
            if let Some(focused_parent) =
                self.focused_parent.and_then(get_by_id_cached_read_through)
            {
                return focused_parent;
            }
            if let Some(current_tab) = self
                .current_tab_id()
                .and_then(get_by_id_cached_read_through)
            {
                return current_tab;
            }

            let files_arc = Arc::clone(&self.files);
            let files_guard = files_arc.read().unwrap();
            files_guard.root.clone()
        };

        let focused_parent = focused_parent();

        if focused_parent.file_type == FileType::Document {
            focused_parent.parent
        } else {
            focused_parent.id
        }
    }

    pub fn create_doc(&mut self, is_drawing: bool) {
        let focused_parent = self.effective_focused_parent();
        self.create_doc_at(is_drawing, focused_parent);
    }

    pub fn create_folder(&mut self) {
        let focused_parent = self.effective_focused_parent();
        self.create_folder_at(focused_parent);
    }

    /// Opens or focuses the mind map. Reuses an existing mind-map session;
    /// otherwise follows the same open policy as the file tree.
    #[cfg(not(target_family = "wasm"))]
    pub fn upsert_mind_map(&mut self, _core: Lb) {
        if let Some(i) = self
            .tab_strip
            .iter()
            .position(|s| matches!(s.place.dest, Destination::MindMap(_)))
        {
            self.make_current(i);
        } else {
            let root_id = self.core.get_root().map(|r| r.id).unwrap_or_default();
            self.open_dest_as_session(Destination::MindMap(root_id), true, false);
        };
    }
    #[cfg(target_family = "wasm")]
    pub fn upsert_mind_map(&mut self, core: Lb) {
        warn!("Mind map is not supported on wasm targets");
    }

    pub fn upsert_search(&mut self, search_type: Option<SearchType>) {
        if cfg!(target_os = "ios") {
            self.out.open_search = true;
            return;
        }
        // Follows the new-tab setting, even when another tab has a search open.
        if !matches!(self.current_dest(), Some(Destination::Search(_))) {
            let action = tab_action_for_open(
                false,
                false,
                self.desktop_tab_policy,
                self.cfg.get_open_in_new_tab(),
            );
            let search = Destination::Search(self.last_search.clone());
            self.open_place_with(Place::new(search), true, action);
        }
        // refocus the query field each time the tab is opened/focused
        if let Some(tab) = self.current_tab_mut() {
            if let ContentState::Open(TabContent::Search(search)) = &mut tab.content {
                if let Some(search_type) = search_type {
                    search.search_type = search_type;
                }
                search.initialized = false;
            }
        }
    }

    pub fn search_in_folder(&mut self, folder_id: Uuid) {
        self.upsert_search(Some(SearchType::Content));
        let path = self.files.read().unwrap().path(folder_id);
        if let Some(tab) = self.current_tab_mut() {
            if let ContentState::Open(TabContent::Search(search)) = &mut tab.content {
                search.scope_path = path;
            }
        }
        self.out.selected_file = Some(folder_id);
    }

    pub fn start_space_inspector(&mut self, _core: Lb, folder: Option<File>) {
        let root_id = folder
            .map(|f| f.id)
            .unwrap_or_else(|| self.core.get_root().map(|r| r.id).unwrap_or_default());
        let dest = Destination::SpaceInspector(root_id);
        if let Some(i) = self
            .tab_strip
            .iter()
            .position(|s| matches!(s.place.dest, Destination::SpaceInspector(_)))
        {
            self.make_current(i);
            self.navigate_to(dest);
            return;
        }
        self.open_dest_as_session(dest, true, false);
    }

    pub fn rename_file(&mut self, req: (Uuid, String), by_user: bool) -> bool {
        let (id, new_name) = req;
        match self.core.rename_file(&id, &new_name) {
            Ok(()) => {
                self.file_renamed(id, new_name);
                true
            }
            Err(LbErr { kind, .. }) => {
                if by_user {
                    self.out
                        .failure_messages
                        .push(format!("Rename failed: {kind}"));
                }
                warn!(?id, "failed to rename file: {:?}", kind);
                false
            }
        }
    }

    pub fn file_renamed(&mut self, id: Uuid, new_name: String) {
        let dest = Destination::File(id);
        let tab_ids: Vec<_> = self
            .tab_strip
            .iter()
            .filter(|s| s.place.dest.id() == id)
            .map(|s| s.id)
            .collect();
        for tab_id in tab_ids {
            let Some(tab) = self.tabs.get_mut(&tab_id) else { continue };
            if !content_fits_name(&tab.content, &new_name) {
                self.tabs.remove(&tab_id);
                self.open_dest(tab_id, &dest);
            } else if let Some(md) = tab.markdown_mut() {
                md.set_ext(ext(&new_name));
            }
        }

        self.ctx.request_repaint();
    }

    /// Whether the current tab's file has a rendered form to trade for its
    /// source.
    pub fn source_offered(&self) -> bool {
        let Some(id) = self.current_tab().and_then(|t| file_dest(&t.destination)) else {
            return false;
        };
        let files = self.files.read().unwrap();
        files
            .get_by_id(id)
            .is_some_and(|f| DocType::from_name(&f.name).has_source_view())
    }

    pub fn source_on(&self) -> bool {
        self.cfg.get_source()
    }

    /// Shows files with a rendered form as source, or rendered again, in
    /// every tab.
    pub fn toggle_source(&mut self) {
        let source = !self.cfg.get_source();
        self.cfg.set_source(source);

        self.ctx.request_repaint();
    }

    /// Reopens each open file in the editor its current name calls for,
    /// whoever renamed it: this workspace, another process, or another device
    /// by sync. A tab reopens from its saved bytes, so unsaved edits save
    /// first and nothing in flight is overtaken. A note that stays a note
    /// takes its new extension in place.
    pub(crate) fn refit_to_names(&mut self) {
        let fits = |tab: &Tab, name: &str| {
            content_fits_name(&tab.content, name)
                && tab
                    .markdown()
                    .is_none_or(|md| md.edit.renderer.kind == Syntax::from_ext(ext(name)))
        };
        let mut refits: Vec<(SessionId, Uuid)> = vec![];
        let files = self.files.read().unwrap();
        for (sid, tab) in self.tabs.iter_mut() {
            // a failed tab retries on a reopen, not every frame
            if !matches!(tab.content, ContentState::Open(_)) {
                continue;
            }
            let Some(id) = file_dest(&tab.destination) else { continue };
            // the cache can trail core, which names what loads, so it only
            // points out the tabs to check
            if files.get_by_id(id).is_none_or(|f| fits(tab, &f.name)) {
                continue;
            }
            let Ok(file) = self.core.get_file_by_id(id) else { continue };
            if !content_fits_name(&tab.content, &file.name) {
                refits.push((*sid, id));
            } else if let Some(md) = tab.markdown_mut() {
                md.set_ext(ext(&file.name));
            }
        }
        drop(files);
        for (sid, id) in refits {
            if self.tasks.busy(id) {
                continue;
            }
            let dirty = self.tabs.get(&sid).is_some_and(|t| t.is_dirty(&self.tasks));
            if dirty {
                self.queue_save_for_session(sid);
            } else {
                // nothing to edit until the other editor has the file
                if let Some(tab) = self.tabs.get_mut(&sid) {
                    tab.content = ContentState::Loading(id);
                }
                self.tasks.queue_load(LoadRequest {
                    id,
                    tab_created: true,
                    make_current: false,
                    is_preview: false,
                    target: Some(sid),
                });
            }
            self.ctx.request_repaint();
        }
    }

    pub fn move_file(&mut self, req: (Uuid, Uuid)) -> bool {
        let (id, new_parent) = req;
        match self.core.move_file(&id, &new_parent) {
            Ok(()) => {
                self.ctx.request_repaint();
                true
            }
            Err(LbErr { kind, .. }) => {
                self.out
                    .failure_messages
                    .push(format!("Move failed: {kind}"));
                warn!(?id, "failed to move file: {:?}", kind);
                false
            }
        }
    }

    pub fn delete_file(&mut self, id: Uuid) -> bool {
        let doomed: Vec<Uuid> = {
            let files = self.files.read().unwrap();
            let mut doomed = vec![id];
            let mut idx = 0;
            while idx < doomed.len() {
                let cur = doomed[idx];
                idx += 1;
                for child in files.children(cur) {
                    if child.id != cur {
                        doomed.push(child.id);
                    }
                }
            }
            doomed
        };
        match self.core.delete_file(&id) {
            Ok(()) => {
                for dead in doomed {
                    self.stop_thread(dead);
                }
                self.out.file_deleted = Some(id);
                self.ctx.request_repaint();
                true
            }
            Err(LbErr { kind, .. }) => {
                self.out
                    .failure_messages
                    .push(format!("Delete failed: {kind}"));
                warn!(?id, "failed to delete file: {:?}", kind);
                false
            }
        }
    }

    /// What `change` would do to links, worked out once per change and tree.
    pub fn link_plan(&self, change: &Change) -> Arc<Plan> {
        crate::link_plan::planned(&self.files.read().unwrap(), change)
    }

    /// Makes `change`, and if `update_links`, the edits that keep links
    /// reaching what they reach now. Every platform's renames, moves, and
    /// deletes come here, so links are planned for before the tree changes.
    pub fn make_change(&mut self, change: Change, update_links: bool) {
        // what was made, which for several files may be fewer than asked
        let made = match &change {
            Change::Rename { id, name } => self
                .rename_file((*id, name.clone()), true)
                .then(|| change.clone()),
            Change::Move { ids, to } => {
                let ids: Vec<Uuid> = ids.iter().filter(|id| *id != to).copied().collect();
                let moved: Vec<Uuid> = ids
                    .into_iter()
                    .filter(|id| self.move_file((*id, *to)))
                    .collect();
                (!moved.is_empty()).then_some(Change::Move { ids: moved, to: *to })
            }
            Change::Delete { ids } => {
                let gone: Vec<Uuid> = ids
                    .iter()
                    .copied()
                    .filter(|id| self.delete_file(*id))
                    .collect();
                (!gone.is_empty()).then_some(Change::Delete { ids: gone })
            }
            Change::Share { .. } | Change::Create { .. } => None,
        };
        let Some(made) = made else { return };
        // a note's attachments folder moved with it
        let made = self.with_attachments(made);
        // planned against the tree before the change, which the cache still is
        let plan = self.link_plan(&made);
        if update_links {
            self.write_mends(&plan);
        }
        // the next change plans against this one, before the rebuild lands
        let mut files = self.files.write().unwrap();
        let after = files.after(&made);
        files.replace(after);
    }

    /// `made` with its notes' attachments folders, which a move takes along. A rename leaves
    /// them be: a folder keeps the name it was made with, which its note's text names.
    fn with_attachments(&mut self, made: Change) -> Change {
        let Change::Move { mut ids, to } = made else { return made };
        let mut folders = vec![];
        for id in &ids {
            match self.core.get_attachments_folder(id) {
                Ok(folder) => folders.extend(folder),
                Err(LbErr { kind, .. }) => {
                    warn!(?id, "failed to find an attachments folder: {:?}", kind);
                    self.out
                        .failure_messages
                        .push(format!("Couldn't update links to attachments: {kind}"));
                }
            }
        }
        ids.extend(folders.into_iter().map(|f| f.id));
        Change::Move { ids, to }
    }

    /// Shares `id` with each of `users`, and if `share_linked`, also the
    /// user's own files that links inside it reach past the scope the share
    /// makes, linking to those by id so they open for the people too.
    /// Returns the users it failed for, and why.
    pub fn share_with(
        &mut self, id: Uuid, users: &[String], mode: ShareMode, share_linked: bool,
    ) -> Vec<(String, String)> {
        let with = users.first().cloned().unwrap_or_default();
        let plan = self.link_plan(&Change::Share { id, with, mode });
        let mut failed = vec![];
        let mut shared = vec![];
        for user in users {
            match self.core.share_file(id, user, mode) {
                Ok(()) => shared.push(user),
                Err(e) => failed.push((user.clone(), e.to_string())),
            }
        }
        if share_linked && !shared.is_empty() {
            for target in &plan.share_too {
                for user in &shared {
                    if let Err(e) = self.core.share_file(*target, user, mode) {
                        warn!(?target, "failed to share a linked file: {e}");
                    }
                }
            }
            self.write_mends(&plan);
        }
        failed
    }

    /// Creates `name` under `parent`, and if `update_links`, makes the wiki
    /// links the new document would take name the files they mean now.
    pub fn create_file_at(
        &mut self, parent: Uuid, name: &str, file_type: FileType, update_links: bool,
    ) -> lb_rs::model::errors::LbResult<File> {
        let change = Change::Create { parent, name: name.to_string() };
        let plan = match file_type {
            FileType::Document => Some(self.link_plan(&change)),
            _ => None,
        };
        let file = self.core.create_file(name, &parent, file_type)?;
        self.files
            .write()
            .unwrap()
            .insert_created_file(file.clone());
        if let Some(plan) = plan.filter(|_| update_links) {
            self.write_mends(&plan);
        }
        Ok(file)
    }

    fn write_mends(&mut self, plan: &Plan) {
        if !plan.mends.is_empty() {
            for (note, err) in crate::link_plan::write_mends(&self.core, &plan.mends) {
                let name = self
                    .files
                    .read()
                    .unwrap()
                    .get_by_id(note)
                    .map(|f| f.name.clone());
                let name = name.unwrap_or_default();
                warn!(?note, "failed to update links: {err}");
                self.out
                    .failure_messages
                    .push(format!("Couldn't update links in {name}: {err}"));
            }
        }
    }
}

impl Workspace {
    fn pending_share_ids(&self) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = self
            .files
            .read()
            .unwrap()
            .shared_roots
            .iter()
            .map(|f| f.id)
            .collect();
        ids.sort();
        ids
    }

    /// A share arrived since Shared with me was last shown.
    pub fn has_unseen_shares(&self) -> bool {
        let seen = self.cfg.get_seen_pending_shares();
        self.pending_share_ids().iter().any(|id| !seen.contains(id))
    }

    /// Shared with me is on screen: every pending share counts as seen. A
    /// share stops counting once a sync shows it no longer pending (see
    /// [`Self::process_bg_tasks`]), so if it comes back it is new.
    pub fn mark_shares_seen(&mut self) {
        let ids = self.pending_share_ids();
        self.cfg.set_seen_pending_shares(ids);
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.threads.lock().unwrap().stop_all();
    }
}

#[derive(Clone)]
pub struct WsPersistentStore {
    pub path: PathBuf,
    pub data: Arc<RwLock<WsPresistentData>>,
    enabled: bool,
    #[cfg(not(target_family = "wasm"))]
    writer: Arc<PersistWriter>,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct PersistWriter {
    state: std::sync::Mutex<PersistWriterState>,
    cv: std::sync::Condvar,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct PersistWriterState {
    dirty: bool,
    running: bool,
}

/// Content for `dest`, or why it failed to open.
fn open_content(
    dest: &Destination, doc: Option<crate::tab::Doc>, res: &crate::tab::TabResources,
    salt: egui::Id, read_only: bool,
) -> ContentState {
    match TabContent::open(dest, doc, res, salt, read_only) {
        Ok(content) => ContentState::Open(content),
        Err(failure) => ContentState::Failed(failure),
    }
}

/// Whether `content` takes `bytes`, a newer version of file `id` now named
/// `name`, in place: the same editor would open them, whatever the extension.
fn content_reloads(
    content: &ContentState, name: &str, bytes: &[u8], guard: &OpenGuard, id: Uuid,
) -> bool {
    let doc_type = DocType::from_name(name);
    match content {
        ContentState::Open(TabContent::Markdown(_)) => {
            matches!(
                doc_type,
                DocType::PlainText | DocType::Markdown | DocType::Code | DocType::Unknown
            ) && crate::tab::open::is_text(bytes)
                && guard
                    .refusal(id, bytes, Some(doc_type == DocType::Markdown))
                    .is_none()
        }
        ContentState::Open(TabContent::Svg(_)) => doc_type == DocType::SVG,
        #[cfg(not(target_family = "wasm"))]
        ContentState::Open(TabContent::Thread(_)) => doc_type == DocType::Thread,
        _ => false,
    }
}

/// Whether `content` was built for a file named `name`. Loading content picks
/// its editor from core's current name when the load lands.
fn content_fits_name(content: &ContentState, name: &str) -> bool {
    let doc_type = DocType::from_name(name);
    match content {
        ContentState::Open(TabContent::Markdown(_)) => matches!(
            doc_type,
            DocType::PlainText | DocType::Markdown | DocType::Code | DocType::Unknown
        ),
        ContentState::Open(TabContent::Svg(_)) => doc_type == DocType::SVG,
        ContentState::Open(TabContent::Image(_)) => doc_type == DocType::Image,
        ContentState::Open(TabContent::Pdf(_)) => doc_type == DocType::PDF,
        #[cfg(not(target_family = "wasm"))]
        ContentState::Open(TabContent::Thread(_)) => doc_type == DocType::Thread,
        ContentState::Failed(_) => false,
        _ => true,
    }
}

fn ext(name: &str) -> &str {
    name.split('.').next_back().unwrap_or_default()
}

fn file_dest(dest: &Destination) -> Option<Uuid> {
    match dest {
        Destination::File(id) => Some(*id),
        _ => None,
    }
}

fn default_open_in_new_tab() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct WsPresistentData {
    /// Legacy dest-only list. Kept so older builds can still read this file;
    /// new writes populate `sessions` as the source of truth.
    #[serde(default)]
    open_tabs: Vec<Destination>,
    #[serde(default)]
    sessions: Vec<Session>,
    current_tab: Option<Destination>,
    #[serde(default)]
    current_tab_index: Option<usize>,
    canvas: CanvasSettings,
    #[serde(default)]
    pub canvas_transforms: HashMap<Uuid, lb_rs::model::svg::WeakTransform>,
    pub markdown: MdPersistence,
    auto_save: bool,
    auto_sync: bool,
    landing_page: LandingPage,
    zoom_factor: f32,
    #[serde(default)]
    image_dims: HashMap<String, [f32; 2]>,
    /// Region heights by destination, fragment, and width; see
    /// [`crate::tab::Tab::region_height`].
    #[serde(default)]
    region_heights: HashMap<String, f32>,
    /// Opt-in: show link previews by contacting each linked site for its
    /// title/favicon/card. Off by default — contacting a site reveals the
    /// reader's IP address and that they opened the note (and the URL may have
    /// arrived via a shared note). Routed through `crate::egress`.
    #[serde(default)]
    contact_linked_sites: bool,
    /// File tree / pins / recents / shared-with-me / create open in a new tab.
    #[serde(default = "default_open_in_new_tab")]
    open_in_new_tab: bool,
    /// Where the next new search starts.
    #[serde(default)]
    last_search: SearchState,
    /// The sidecar, the panel beside a note that holds its outline, is open.
    #[serde(default)]
    sidecar_open: bool,
    /// Files with a rendered form show their source text instead.
    #[serde(default)]
    source: bool,
    /// A rename or move updates the links it would break, as last chosen.
    #[serde(default = "default_update_links")]
    update_links: bool,
    /// Misspelled words are marked in notes and the chat composer.
    #[serde(default = "default_spell_check")]
    spell_check: bool,
    /// The widest a note's text column gets, in points.
    #[serde(default = "default_column_width", deserialize_with = "column_width_preset")]
    column_width: f32,
    /// Pending share roots as of the last time Shared with me was shown.
    #[serde(default)]
    seen_pending_shares: Vec<Uuid>,
    /// How each thread's turns run on this device; the nil id holds the last chosen, which a
    /// thread without its own starts from.
    #[serde(default)]
    threads: HashMap<Uuid, ThreadPrefs>,
    /// `.thread` files whose turn finished or errored while not the active tab.
    #[serde(default)]
    unseen_threads: Vec<Uuid>,
    /// Bookmarked turns per `.thread` file.
    #[serde(default)]
    thread_bookmarks: HashMap<Uuid, Vec<Uuid>>,
    /// What's typed and not yet sent in each thread's message box.
    #[serde(default)]
    thread_drafts: HashMap<Uuid, String>,
}

/// How a thread's turns run on this device.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadPrefs {
    /// The folder turns work in: this device's checkout of the project.
    pub dir: Option<PathBuf>,
    /// The harness a session is begun with, as a thread names it. Claude Code where unset.
    #[serde(default)]
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The permission mode, as Claude Code names its own.
    pub permission: Option<String>,
}

fn default_column_width() -> f32 {
    900.0
}

/// Medium and Wide were 800 and 1000; a saved width lands on the preset it was.
fn column_width_preset<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    Ok(match f32::deserialize(d)? {
        800.0 => 900.0,
        1000.0 => 1200.0,
        w => w,
    })
}

fn default_update_links() -> bool {
    true
}

fn default_spell_check() -> bool {
    true
}

impl Default for WsPresistentData {
    fn default() -> Self {
        Self {
            auto_save: true,
            auto_sync: true,
            open_tabs: Vec::default(),
            sessions: Vec::default(),
            current_tab: None,
            current_tab_index: None,
            open_in_new_tab: true,
            canvas: CanvasSettings::default(),
            canvas_transforms: HashMap::default(),
            markdown: MdPersistence::default(),
            landing_page: LandingPage::default(),
            zoom_factor: 1.,
            image_dims: HashMap::default(),
            region_heights: HashMap::default(),
            contact_linked_sites: false,
            last_search: SearchState::default(),
            sidecar_open: false,
            source: false,
            update_links: true,
            spell_check: true,
            column_width: default_column_width(),
            seen_pending_shares: Vec::default(),
            threads: HashMap::default(),
            unseen_threads: Vec::default(),
            thread_bookmarks: HashMap::new(),
            thread_drafts: HashMap::new(),
        }
    }
}

impl WsPersistentStore {
    /// Defaults kept in memory: nothing read from or written to disk.
    pub fn in_memory() -> Self {
        WsPersistentStore {
            path: PathBuf::new(),
            data: Arc::new(RwLock::new(WsPresistentData::default())),
            enabled: false,
            #[cfg(not(target_family = "wasm"))]
            writer: Arc::new(PersistWriter::default()),
        }
    }

    #[instrument(name = "WsPersistentStore::new", level = "trace", skip_all)]
    pub fn new(recent_crash: bool, path: PathBuf, enabled: bool) -> Self {
        let default = WsPresistentData::default();

        if enabled && recent_crash && path.exists() {
            warn!("removing persistence file due to recent crash");
            fs::remove_file(&path).log_and_ignore();
        }

        let loaded = match fs::File::open(&path) {
            Ok(f) => match serde_json::from_reader(f) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let bak_path = backup_path_for(&path);
                    match fs::copy(&path, &bak_path) {
                        Ok(_) => warn!(
                            ?path,
                            ?bak_path,
                            "ws persistence file unreadable ({err}); copied to backup before falling back to defaults"
                        ),
                        Err(copy_err) => warn!(
                            ?path,
                            ?bak_path,
                            "ws persistence file unreadable ({err}); failed to copy backup ({copy_err:?}); falling back to defaults"
                        ),
                    }
                    default
                }
            },
            Err(err) => {
                error!("Could not open ws presistance file: {:#?}", err);
                default
            }
        };

        let store = WsPersistentStore {
            path,
            data: Arc::new(RwLock::new(loaded)),
            enabled,
            #[cfg(not(target_family = "wasm"))]
            writer: Arc::new(PersistWriter::default()),
        };

        if !store.enabled {
            let mut data_lock = store.data.write().unwrap();
            data_lock.open_tabs.clear();
            data_lock.sessions.clear();
            data_lock.current_tab = None;
            data_lock.current_tab_index = None;
        }

        store
    }

    pub fn set_tabs(
        &mut self, tab_strip: &[Session], current_tab: &Option<SessionId>,
        last_search: &SearchState,
    ) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.last_search.clone_from(last_search);
        data_lock.sessions = tab_strip.to_vec();
        data_lock.open_tabs = tab_strip.iter().map(|s| s.place.dest.clone()).collect();
        data_lock.current_tab_index =
            current_tab.and_then(|id| tab_strip.iter().position(|s| s.id == id));
        data_lock.current_tab = data_lock
            .current_tab_index
            .and_then(|i| tab_strip.get(i))
            .map(|s| s.place.dest.clone());
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_last_search(&self) -> SearchState {
        self.data.read().unwrap().last_search.clone()
    }

    pub fn get_sessions(&self) -> (Vec<Session>, Option<usize>) {
        let data_lock = self.data.read().unwrap();
        let sessions = if !data_lock.sessions.is_empty() {
            data_lock.sessions.clone()
        } else {
            data_lock
                .open_tabs
                .iter()
                .cloned()
                .map(Session::new)
                .collect()
        };
        let current_index = data_lock.current_tab_index.or_else(|| {
            data_lock
                .current_tab
                .as_ref()
                .and_then(|d| sessions.iter().position(|s| &s.place.dest == d))
        });
        (sessions, current_index)
    }

    pub fn get_open_in_new_tab(&self) -> bool {
        self.data.read().unwrap().open_in_new_tab
    }

    pub fn set_open_in_new_tab(&mut self, open_in_new_tab: bool) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.open_in_new_tab == open_in_new_tab {
            return;
        }
        data_lock.open_in_new_tab = open_in_new_tab;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn set_canvas_settings(&mut self, canvas_settings: CanvasSettings) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.canvas = canvas_settings;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_canvas_settings(&mut self) -> CanvasSettings {
        self.data.read().unwrap().canvas
    }

    pub fn set_markdown(&mut self, value: MdPersistence) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.markdown = value;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_markdown(&self) -> MdPersistence {
        self.data.read().unwrap().markdown.clone()
    }

    pub fn get_auto_sync(&self) -> bool {
        self.data.read().unwrap().auto_save
    }

    pub fn set_auto_sync(&mut self, auto_sync: bool) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.auto_sync = auto_sync;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_auto_save(&self) -> bool {
        self.data.read().unwrap().auto_save
    }

    pub fn set_auto_save(&mut self, auto_save: bool) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.auto_save = auto_save;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_landing_page(&self) -> LandingPage {
        self.data.read().unwrap().landing_page.clone()
    }

    pub fn set_landing_page(&mut self, landing_page: LandingPage) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.landing_page = landing_page;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_contact_linked_sites(&self) -> bool {
        self.data.read().unwrap().contact_linked_sites
    }

    pub fn set_contact_linked_sites(&mut self, contact_linked_sites: bool) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.contact_linked_sites == contact_linked_sites {
            return; // no-op guard: mobile pushes this from its per-frame draw
        }
        data_lock.contact_linked_sites = contact_linked_sites;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_sidecar_open(&self) -> bool {
        self.data.read().unwrap().sidecar_open
    }

    pub fn set_sidecar_open(&mut self, open: bool) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.sidecar_open == open {
            return;
        }
        data_lock.sidecar_open = open;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_source(&self) -> bool {
        self.data.read().unwrap().source
    }

    pub fn set_source(&mut self, source: bool) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.source == source {
            return;
        }
        data_lock.source = source;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_spell_check(&self) -> bool {
        self.data.read().unwrap().spell_check
    }

    pub fn set_spell_check(&mut self, spell_check: bool) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.spell_check == spell_check {
            return; // no-op guard: mobile pushes this from its per-frame draw
        }
        data_lock.spell_check = spell_check;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_seen_pending_shares(&self) -> Vec<Uuid> {
        self.data.read().unwrap().seen_pending_shares.clone()
    }

    pub fn set_seen_pending_shares(&mut self, seen: Vec<Uuid>) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.seen_pending_shares == seen {
            return;
        }
        data_lock.seen_pending_shares = seen;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_saved_thread_prefs(&self, thread: Uuid) -> Option<ThreadPrefs> {
        let data = self.data.read().unwrap();
        data.threads.get(&thread).cloned()
    }

    pub fn get_thread_prefs(&self, thread: Uuid) -> ThreadPrefs {
        let data = self.data.read().unwrap();
        let prefs = data.threads.get(&thread).or(data.threads.get(&Uuid::nil()));
        prefs.cloned().unwrap_or_default()
    }

    pub fn set_thread_prefs(&mut self, thread: Uuid, prefs: &ThreadPrefs) {
        let mut data = self.data.write().unwrap();
        if data.threads.get(&thread) == Some(prefs) {
            return;
        }
        data.threads.insert(thread, prefs.clone());
        data.threads.insert(Uuid::nil(), prefs.clone());
        drop(data);
        self.write_to_file();
    }

    pub fn get_unseen_threads(&self) -> std::collections::HashSet<Uuid> {
        self.data
            .read()
            .unwrap()
            .unseen_threads
            .iter()
            .copied()
            .collect()
    }

    pub fn set_unseen_threads(&mut self, unseen: &std::collections::HashSet<Uuid>) {
        let mut sorted: Vec<Uuid> = unseen.iter().copied().collect();
        sorted.sort();
        let mut data_lock = self.data.write().unwrap();
        if data_lock.unseen_threads == sorted {
            return;
        }
        data_lock.unseen_threads = sorted;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_thread_bookmarks(&self, thread: Uuid) -> Vec<Uuid> {
        let data = self.data.read().unwrap();
        data.thread_bookmarks
            .get(&thread)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_thread_bookmarks(&mut self, thread: Uuid, turns: Vec<Uuid>) {
        let mut data = self.data.write().unwrap();
        let changed = if turns.is_empty() {
            data.thread_bookmarks.remove(&thread).is_some()
        } else if data.thread_bookmarks.get(&thread) == Some(&turns) {
            false
        } else {
            data.thread_bookmarks.insert(thread, turns);
            true
        };
        drop(data);
        if changed {
            self.write_to_file();
        }
    }

    pub fn get_thread_draft(&self, thread: Uuid) -> String {
        let data = self.data.read().unwrap();
        data.thread_drafts.get(&thread).cloned().unwrap_or_default()
    }

    pub fn set_thread_draft(&mut self, thread: Uuid, draft: &str) {
        let mut data = self.data.write().unwrap();
        let kept = data.thread_drafts.get(&thread).map_or("", String::as_str);
        if kept == draft {
            return;
        }
        match draft.is_empty() {
            true => data.thread_drafts.remove(&thread),
            false => data.thread_drafts.insert(thread, draft.to_string()),
        };
        drop(data);
        self.write_to_file();
    }

    pub fn get_column_width(&self) -> f32 {
        self.data.read().unwrap().column_width
    }

    pub fn set_column_width(&mut self, column_width: f32) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.column_width == column_width {
            return;
        }
        data_lock.column_width = column_width;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_update_links(&self) -> bool {
        self.data.read().unwrap().update_links
    }

    pub fn set_update_links(&mut self, update: bool) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.update_links == update {
            return;
        }
        data_lock.update_links = update;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn get_zoom_factor(&self) -> f32 {
        self.data.read().unwrap().zoom_factor
    }

    pub fn set_zoom_factor(&mut self, zoom_factor: f32) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.zoom_factor = zoom_factor;
        drop(data_lock);
        self.write_to_file();
    }

    pub fn image_dims(&self, url: &str) -> Option<[f32; 2]> {
        self.data.read().unwrap().image_dims.get(url).copied()
    }

    pub fn merge_image_dims(&self, new_dims: HashMap<String, [f32; 2]>) {
        let mut data_lock = self.data.write().unwrap();
        data_lock.image_dims.extend(new_dims);
        drop(data_lock);
        self.write_to_file();
    }

    pub fn region_height(&self, key: &str) -> Option<f32> {
        self.data.read().unwrap().region_heights.get(key).copied()
    }

    pub fn set_region_height(&self, key: String, height: f32) {
        let mut data_lock = self.data.write().unwrap();
        if data_lock.region_heights.get(&key) == Some(&height) {
            return;
        }
        data_lock.region_heights.insert(key, height);
        drop(data_lock);
        self.write_to_file();
    }

    pub fn write_to_file(&self) {
        if !self.enabled || self.path.as_os_str().is_empty() {
            return;
        }

        #[cfg(not(target_family = "wasm"))]
        {
            let mut st = self.writer.state.lock().unwrap();
            st.dirty = true;
            if st.running {
                return;
            }
            st.running = true;
            drop(st);

            let data = self.data.clone();
            let path = self.path.clone();
            let writer = self.writer.clone();
            spawn!({
                loop {
                    {
                        let mut st = writer.state.lock().unwrap();
                        if !st.dirty {
                            st.running = false;
                            writer.cv.notify_all();
                            break;
                        }
                        st.dirty = false;
                    }
                    persist_ws_file(&data, &path);
                    {
                        let mut st = writer.state.lock().unwrap();
                        if !st.dirty {
                            st.running = false;
                            writer.cv.notify_all();
                            break;
                        }
                    }
                }
            });
        }

        #[cfg(target_family = "wasm")]
        {
            let data = self.data.clone();
            let path = self.path.clone();
            spawn!({
                persist_ws_file(&data, &path);
            });
        }
    }

    #[cfg(all(test, not(target_family = "wasm")))]
    fn flush_writes(&self) {
        let mut st = self.writer.state.lock().unwrap();
        while st.running || st.dirty {
            st = self.writer.cv.wait(st).unwrap();
        }
    }
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn backup_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

#[instrument(name = "WsPersistentStore::write_to_file", level = "trace", skip_all)]
fn persist_ws_file(data: &Arc<RwLock<WsPresistentData>>, path: &Path) {
    let data = data.read().unwrap().clone(); // clone to avoid holding lock during serialization or file write
    let content = serde_json::to_string(&data).unwrap();
    let tmp_path = temp_path_for(path);
    if let Err(err) = fs::write(&tmp_path, content) {
        error!(?tmp_path, "ws persistence temp write failed: {err:?}");
        return;
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        error!(?tmp_path, ?path, "ws persistence atomic rename failed: {err:?}");
        let _ = fs::remove_file(&tmp_path);
    }
}

/// Bound an off-thread card preview payload to a generous miniature-card excerpt so
/// giant code/minified/text documents and multi-hundred-KB `.thread` transcripts never
/// stall card opens or per-frame layout.
#[cfg(not(target_family = "wasm"))]
fn prepare_card_preview_doc(mut doc: crate::tab::Doc) -> crate::tab::Doc {
    let doc_type = DocType::from_name(&doc.name);
    match doc_type {
        DocType::Markdown | DocType::PlainText | DocType::Code | DocType::Unknown => {
            if crate::tab::open::is_text(&doc.bytes) {
                if let Ok(text) = std::str::from_utf8(&doc.bytes) {
                    let sliced =
                        truncate_card_preview_text(text, doc_type == DocType::Markdown);
                    if sliced.len() < doc.bytes.len() {
                        doc.bytes = sliced.into_bytes();
                    }
                }
            }
        }
        DocType::Thread => {
            if let Ok(text) = std::str::from_utf8(&doc.bytes) {
                let sliced = slice_thread_card_jsonl(text);
                if sliced.len() < doc.bytes.len() {
                    doc.bytes = sliced.into_bytes();
                }
            }
        }
        DocType::Image | DocType::ImageUnsupported | DocType::PDF | DocType::SVG => {}
    }
    doc
}

/// Slice a text document down to a miniature card-preview excerpt: at most 32 lines,
/// 2,400 bytes total, and 240 bytes per line (on valid UTF-8 boundaries). When
/// `close_markdown_fences` is true and truncation cuts inside a fenced code block,
/// appends a closing fence so Markdown rendering stays clean.
#[cfg(any(not(target_family = "wasm"), test))]
fn truncate_card_preview_text(text: &str, close_markdown_fences: bool) -> String {
    const MAX_LINES: usize = 32;
    const MAX_BYTES: usize = 2_400;
    const MAX_LINE_BYTES: usize = 240;

    if text.len() <= MAX_BYTES
        && text.lines().take(MAX_LINES + 1).count() <= MAX_LINES
        && text.lines().all(|l| l.len() <= MAX_LINE_BYTES)
    {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len().min(MAX_BYTES + 16));
    let mut open_fence: Option<&'static str> = None;

    for (line_idx, raw_line) in text.lines().enumerate() {
        if line_idx >= MAX_LINES || out.len() >= MAX_BYTES {
            break;
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let budget = MAX_BYTES.saturating_sub(out.len()).min(MAX_LINE_BYTES);
        let kept = if line.len() <= budget {
            line
        } else {
            let mut end = budget;
            while end > 0 && !line.is_char_boundary(end) {
                end -= 1;
            }
            &line[..end]
        };

        if close_markdown_fences {
            let trimmed = kept.trim_start();
            if let Some(fence) = open_fence {
                if trimmed.starts_with(fence) {
                    open_fence = None;
                }
            } else if trimmed.starts_with("```") {
                open_fence = Some("```");
            } else if trimmed.starts_with("~~~") {
                open_fence = Some("~~~");
            }
        }

        if line_idx > 0 {
            out.push('\n');
        }
        out.push_str(kept);
    }

    if let Some(fence) = open_fence {
        out.push('\n');
        out.push_str(fence);
    }
    out
}

/// Keep a `.thread` JSONL file's session header (if present) plus the last 2 turns
/// (capped at 64 lines / 24 KB) for fast miniature card previews.
#[cfg(any(not(target_family = "wasm"), test))]
fn slice_thread_card_jsonl(text: &str) -> String {
    const MAX_BYTES: usize = 24 * 1024;
    const MAX_TAIL_LINES: usize = 64;
    const KEEP_TURNS: usize = 2;

    if text.len() <= MAX_BYTES {
        return text.to_owned();
    }

    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }

    let session_idx = lines
        .iter()
        .position(|l| l.contains("\"kind\":\"session\"") || l.contains("\"kind\": \"session\""));

    let start_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            (l.contains("\"kind\":\"start\"") || l.contains("\"kind\": \"start\"")).then_some(i)
        })
        .collect();

    let tail_from = if start_positions.len() >= KEEP_TURNS {
        start_positions[start_positions.len() - KEEP_TURNS]
    } else if let Some(&first_start) = start_positions.first() {
        first_start
    } else {
        lines.len().saturating_sub(MAX_TAIL_LINES)
    };
    let tail_from = tail_from.max(lines.len().saturating_sub(MAX_TAIL_LINES));

    let mut out = String::with_capacity(MAX_BYTES.min(text.len()));
    if let Some(si) = session_idx {
        if si < tail_from {
            out.push_str(lines[si]);
            out.push('\n');
        }
    }
    for &line in &lines[tail_from..] {
        if out.len() + line.len() + 1 > MAX_BYTES && !out.is_empty() {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

trait InstantExt {
    fn warn_after(self, work: &str, duration: Duration);
}

impl InstantExt for Instant {
    fn warn_after(self, work: &str, duration: Duration) {
        let elapsed = self.elapsed();
        if elapsed > duration {
            warn!("{} took {:?}", work, elapsed);
        }
    }
}

#[cfg(test)]
mod card_preview_tests {
    use super::{slice_thread_card_jsonl, truncate_card_preview_text};

    #[test]
    fn truncate_card_preview_caps_long_single_line_and_utf8_boundaries() {
        let long = "🦀".repeat(500);
        let out = truncate_card_preview_text(&long, false);
        assert!(out.len() <= 240);
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
        assert!(!out.is_empty());
    }

    #[test]
    fn truncate_card_preview_caps_lines_and_closes_markdown_fence() {
        let mut md = String::from("# Title\n\n```rust\n");
        for i in 0..80 {
            md.push_str(&format!("let x_{i} = {i};\n"));
        }
        md.push_str("```\n");
        let out = truncate_card_preview_text(&md, true);
        assert!(out.lines().count() <= 33);
        assert!(out.ends_with("\n```"));
    }

    #[test]
    fn slice_thread_card_jsonl_preserves_session_and_last_turns() {
        let mut buf = String::new();
        buf.push_str(
            r#"{"id":"00000000-0000-0000-0000-000000000001","ts":1,"by":"u","device":"d","kind":"session","harness":"claude","native":"s1","cwd":"/w"}"#,
        );
        buf.push('\n');
        let pad = "a".repeat(2000);
        for t in 1..=20 {
            buf.push_str(&format!(
                r#"{{"id":"00000000-0000-0000-0000-{t:012}","ts":{t},"by":"u","device":"d","kind":"start","turn":"00000000-0000-0000-0001-{t:012}","prompt":"turn-{t} {pad}"}}"#
            ));
            buf.push('\n');
        }
        assert!(buf.len() > 24 * 1024);
        let sliced = slice_thread_card_jsonl(&buf);
        assert!(sliced.contains("\"kind\":\"session\""));
        assert!(sliced.contains("turn-19 "));
        assert!(sliced.contains("turn-20 "));
        assert!(!sliced.contains("turn-1 "));
        assert!(sliced.len() <= 24 * 1024);
    }
}

#[cfg(test)]
mod fragment_tests {
    use crate::tab::{Fragment, SessionId};
    use crate::test_utils::ws::TestWs;

    fn offset(t: &mut TestWs, sid: SessionId) -> String {
        let md = t.ws.tabs.get(&sid).and_then(|tab| tab.markdown()).unwrap();
        format!("{:?}", md.edit.scroll_area.stored_offset())
    }

    /// With a note open twice, a heading link lands in the tab that followed
    /// it, as a navigation Back undoes; the user scrolling leaves the place.
    #[test]
    fn heading_link_lands_in_its_own_tab() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let text = format!("# Top\n\n{}# Far\n\nend\n", "line\n\n".repeat(200));
        let id = t.doc("a.md", &text);
        t.ws.open_file(id, true, true);
        t.settle();
        t.ws.open_file(id, true, true);
        t.settle();
        let (first, second) = (t.ws.tab_strip[0].id, t.ws.tab_strip[1].id);
        let at_top = offset(&mut t, second);

        t.ws.open_link(id, Some("far".into()), false);
        t.settle();
        let session = &t.ws.tab_strip[1];
        assert_eq!(session.place.fragment, Some(Fragment::Heading("far".into())));
        assert_eq!(session.back.len(), 1);
        assert_ne!(offset(&mut t, second), at_top);
        t.ws.make_current_by_session(first);
        t.settle();
        assert_eq!(offset(&mut t, first), at_top);

        t.ws.make_current_by_session(second);
        t.ws.back();
        t.settle();
        assert_eq!(t.ws.tab_strip[1].place.fragment, None);
        assert_eq!(offset(&mut t, second), at_top);

        t.ws.forward();
        t.settle();
        assert!(t.ws.tab_strip[1].place.fragment.is_some());
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -40.0),
            modifiers: Default::default(),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        };
        t.frame_with(vec![egui::Event::PointerMoved(egui::pos2(400.0, 300.0)), wheel]);
        t.settle();
        assert_eq!(t.ws.tab_strip[1].place.fragment, None);
    }

    /// A click that moves the caret leaves the place too, so a reopened tab
    /// keeps where the user went rather than landing back on the heading.
    #[test]
    fn moving_the_caret_leaves_the_place() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let text = format!("# Top\n\n{}# Far\n\nend\n", "line\n\n".repeat(200));
        let id = t.doc("a.md", &text);
        t.ws.open_file(id, true, false);
        t.settle();
        t.ws.open_link(id, Some("far".into()), false);
        t.settle();
        assert!(t.ws.tab_strip[0].place.fragment.is_some());
        let at = egui::pos2(400.0, 400.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        t.frame_with(vec![egui::Event::PointerMoved(at), button(true)]);
        t.frame_with(vec![button(false)]);
        t.settle();
        assert_eq!(t.ws.tab_strip[0].place.fragment, None);
    }
}

#[cfg(test)]
mod rename_tests {
    use web_time::{Duration, Instant};

    use crate::test_utils::ws::TestWs;

    /// Frames until the current tab's editor is the kind `want` names.
    fn until_editor(t: &mut TestWs, want: &str) {
        let start = Instant::now();
        loop {
            t.settle();
            let tab = t.ws.current_tab().unwrap();
            let kind = if tab.markdown().is_some() {
                "markdown"
            } else if tab.svg().is_some() {
                "drawing"
            } else {
                "other"
            };
            if kind == want {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "tab stayed a {kind} editor");
        }
    }

    /// A rename that arrives by sync switches an open tab's editor as an
    /// in-app rename does, so the tab never saves one format over another.
    #[test]
    fn synced_rename_switches_the_editor() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let text = "# Welcome\n\nmarkdown body\n";
        let id = t.doc("welcome.md", text);
        t.ws.core.sync().unwrap();
        let other = t.other_device();
        t.ws.open_file(id, true, false);
        until_editor(&mut t, "markdown");

        other.rename_file(&id, "welcome.svg").unwrap();
        other.sync().unwrap();
        t.ws.core.sync().unwrap();
        until_editor(&mut t, "drawing");

        other.rename_file(&id, "welcome.md").unwrap();
        other.sync().unwrap();
        t.ws.core.sync().unwrap();
        until_editor(&mut t, "markdown");
        let md = t.ws.current_tab().unwrap().markdown().unwrap();
        assert_eq!(md.edit.renderer.buffer.current.text, text);
    }
}

#[cfg(test)]
mod media_tests {
    use crate::tab::{ContentState, TabFailure};
    use crate::test_utils::ws::TestWs;

    /// The start of an mp4: an `ftyp` box, then bytes that aren't UTF-8.
    fn video() -> Vec<u8> {
        let mut bytes = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41".to_vec();
        bytes.extend((0..64 * 1024).map(|i: u32| (i.wrapping_mul(2654435761) >> 24) as u8));
        bytes
    }

    /// An import creates an empty file before it writes the video. A tab
    /// opened in between shows the empty file as text, and the video
    /// landing later must not enter that editor, where a keystroke would
    /// save the editor's text over it (#4679).
    #[test]
    fn video_landing_in_an_open_empty_file_stays_intact() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let id = t.doc("clip.mp4", "");
        t.ws.open_file(id, true, false);
        t.settle();
        assert!(t.ws.current_tab().unwrap().markdown().is_some());

        let video = video();
        t.ws.core.write_document(id, &video).unwrap();
        t.idle(id);
        t.frame_with(vec![egui::Event::Text("a".into())]);
        t.ws.save_all_tabs();
        t.idle(id);

        assert!(t.ws.core.read_document(id).unwrap() == video, "video was overwritten");
        assert!(t.ws.current_tab().unwrap().markdown().is_none());
    }

    /// A note that grows too large while open is refused, as it would be
    /// on opening, rather than reloaded into the editor.
    #[test]
    fn note_growing_too_large_while_open_is_refused() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let id = t.doc("a.md", "short\n");
        t.ws.open_file(id, true, false);
        t.settle();

        let big = "word ".repeat(250_000) + "\n";
        t.ws.core.write_document(id, big.as_bytes()).unwrap();
        t.idle(id);

        let content = &t.ws.current_tab().unwrap().content;
        assert!(matches!(content, ContentState::Failed(TabFailure::Refused(_))));
    }
}

#[cfg(test)]
mod image_embed_tests {
    use egui::{Color32, ColorImage};
    use web_time::{Duration, Instant};

    use crate::test_utils::ws::TestWs;
    use crate::widgets::image_cache::{ImageKey, ImageState, encode_png};

    /// Frames until the embed of `key` is `want`.
    #[track_caller]
    fn until(t: &mut TestWs, key: &ImageKey, want: fn(&ImageState) -> bool) {
        let start = Instant::now();
        loop {
            t.frame();
            if want(&t.ws.images.get_or_load(key).lock().unwrap()) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "embed of {key:?} never changed");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// An image another device writes empty, then whole, shows in the open
    /// note once it is whole.
    #[test]
    fn embed_shows_an_image_written_after_it_failed() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let photo = t.doc("photo.png", "");
        let note = t.doc("note.md", "![](photo.png)\n");
        t.ws.core.sync().unwrap();
        let other = t.other_device();
        t.ws.open_file(note, true, false);
        t.settle();
        let key = ImageKey::File(photo);
        until(&mut t, &key, |s| matches!(s, ImageState::Failed(_)));

        let png = encode_png(&ColorImage::new([4, 4], vec![Color32::RED; 16])).unwrap();
        other.write_document(photo, &png).unwrap();
        other.sync().unwrap();
        t.ws.core.sync().unwrap();
        until(&mut t, &key, |s| matches!(s, ImageState::Loaded(_)));
    }
}

#[cfg(test)]
mod seen_share_tests {
    use lb_rs::model::file::ShareMode;
    use lb_rs::model::file_metadata::FileType;

    use crate::file_cache::FileCache;
    use crate::test_utils::ws::{TestWs, test_lb};

    /// Syncs the workspace's account and swaps in a fresh file cache, as a sync does.
    fn sync(t: &mut TestWs) {
        t.ws.core.sync().unwrap();
        let fresh = FileCache::new(&t.ws.core).unwrap();
        t.ws.files.write().unwrap().replace(fresh);
        t.ws.process_bg_tasks();
    }

    #[test]
    fn unseen_until_shown_then_only_new_shares() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let me = t.ws.account.username.clone();
        let sharer = test_lb();
        let root = sharer.get_root().unwrap().id;
        let share = |id| {
            sharer.share_file(id, &me, ShareMode::Write).unwrap();
            sharer.sync().unwrap();
        };
        let a = sharer.create_file("a", &root, FileType::Folder).unwrap().id;
        let b = sharer.create_file("b", &root, FileType::Folder).unwrap().id;

        share(a);
        sync(&mut t);
        assert!(t.ws.has_unseen_shares());

        t.ws.mark_shares_seen();
        assert!(!t.ws.has_unseen_shares());

        share(b);
        sync(&mut t);
        assert!(t.ws.has_unseen_shares());
        t.ws.mark_shares_seen();

        // Declined while the pane is off screen, then shared again: new.
        t.ws.core.delete_pending_share(&a).unwrap();
        sync(&mut t);
        assert!(!t.ws.has_unseen_shares());
        sharer.sync().unwrap();
        share(a);
        sync(&mut t);
        assert!(t.ws.has_unseen_shares());
    }
}

#[cfg(test)]
mod close_tests {
    use web_time::{Duration, Instant};

    use crate::test_utils::ws::TestWs;

    /// Text typed into a tab that closes before its save writes is kept
    /// when another device's version lands first: the save fails, the
    /// version merges into the closed tab, and the next auto-save writes
    /// both.
    #[test]
    fn edits_survive_a_close_as_another_version_lands() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let id = t.doc("note.md", "mine\n");
        t.ws.open_file(id, true, false);
        t.settle();
        t.frame_with(vec![egui::Event::Text("typed ".into())]);
        let md = t.ws.current_tab().unwrap().markdown().unwrap();
        assert_eq!(md.edit.renderer.buffer.current.text, "typed mine\n");

        t.ws.close_tab(0);
        t.ws.core.write_document(id, b"mine\ntheirs\n").unwrap();
        t.idle(id);
        t.ws.save_all_tabs();
        t.idle(id);

        let disk = String::from_utf8(t.ws.core.read_document(id).unwrap()).unwrap();
        assert!(disk.contains("typed") && disk.contains("theirs"), "on disk: {disk:?}");
    }

    /// Quitting waits for saves, so a save that can never succeed must
    /// still let it finish: here the note is deleted under unsaved typing.
    #[test]
    fn saves_settle_when_a_save_cannot_succeed() {
        if ::test_utils::without_server() {
            return;
        }
        let mut t = TestWs::new();
        let id = t.doc("note.md", "mine\n");
        t.ws.open_file(id, true, false);
        t.settle();
        t.frame_with(vec![egui::Event::Text("typed ".into())]);
        t.ws.core.delete_file(&id).unwrap();

        let start = Instant::now();
        while !t.ws.saves_settled() {
            assert!(start.elapsed() < Duration::from_secs(10), "saves never settled");
            t.ws.save_all_tabs();
            t.frame();
        }
    }
}

#[cfg(test)]
mod tab_policy_tests {
    use crate::search::BrowseMode;
    use crate::tab::{Destination, Fragment, Place};
    use crate::test_utils::ws::TestWs;

    #[test]
    fn open_browse_tab_honors_open_in_new_tab_preference() {
        let mut t = TestWs::offline();
        t.ws.desktop_tab_policy = true;
        let note = t.doc("note.md", "# Note\n");

        // open_in_new_tab == true: leaving a file tab opens a new browse tab, and
        // reopening the same idle browse tab activates it rather than duplicating.
        t.ws.cfg.set_open_in_new_tab(true);
        t.ws.open_file(note, true, false);
        assert_eq!(t.ws.tab_strip.len(), 1);

        t.ws.open_browse_tab(BrowseMode::Folder, "/Projects".into(), false);
        assert_eq!(t.ws.tab_strip.len(), 2);
        assert!(matches!(
            t.ws.current_dest(),
            Some(Destination::Search(st)) if st.browse == BrowseMode::Folder && st.scope_path == "/Projects"
        ));

        // While already on a browse tab, opening another folder navigates in-place so Back works.
        t.ws.open_browse_tab(BrowseMode::Recents, String::new(), false);
        assert_eq!(t.ws.tab_strip.len(), 2);
        assert!(t.ws.can_back());

        // Switching back to the file tab, then opening Recents activates the existing Recents tab.
        t.ws.make_current(0);
        t.ws.open_browse_tab(BrowseMode::Recents, String::new(), false);
        assert_eq!(t.ws.tab_strip.len(), 2);
        assert_eq!(t.ws.current_slot_index(), Some(1));

        // open_in_new_tab == false: leaving a file tab navigates in-place so Back returns to the file.
        t.ws.cfg.set_open_in_new_tab(false);
        t.ws.make_current(0);
        assert_eq!(t.ws.current_tab_id(), Some(note));
        t.ws.open_browse_tab(BrowseMode::Shared, String::new(), false);
        assert_eq!(t.ws.tab_strip.len(), 2, "must navigate in place, not create a 3rd tab");
        assert_eq!(t.ws.current_slot_index(), Some(0));
        assert!(matches!(
            t.ws.current_dest(),
            Some(Destination::Search(st)) if st.browse == BrowseMode::Shared
        ));
        assert!(t.ws.can_back());
        t.ws.back();
        assert_eq!(t.ws.current_tab_id(), Some(note));

        // Explicit new_tab == true always creates a new tab even when open_in_new_tab == false.
        t.ws.open_browse_tab(BrowseMode::Folder, String::new(), true);
        assert_eq!(t.ws.tab_strip.len(), 3);
    }

    #[test]
    fn archive_browse_tab_title_is_archive() {
        let mut t = TestWs::offline();
        t.ws.desktop_tab_policy = true;
        t.ws.open_browse_tab(BrowseMode::Archive, String::new(), true);
        assert!(matches!(
            t.ws.current_dest(),
            Some(Destination::Search(st)) if st.browse == BrowseMode::Archive
        ));
        let tab = t.ws.current_tab().expect("archive tab open");
        assert_eq!(t.ws.tab_title(tab), "Archive");

        t.ws.open_browse_tab(BrowseMode::Archive, "/Projects/Q3 Migration".into(), false);
        let tab = t.ws.current_tab().expect("scoped archive tab open");
        assert_eq!(t.ws.tab_title(tab), "Q3 Migration");
    }

    #[test]
    fn open_place_with_text_fragment_honors_open_in_new_tab() {
        let mut t = TestWs::offline();
        t.ws.desktop_tab_policy = true;
        let a = t.doc("a.md", "hello world\n");
        let b = t.doc("b.md", "target snippet here\n");

        // Start on a search tab, then open a content-snippet hit with open_in_new_tab == true.
        t.ws.cfg.set_open_in_new_tab(true);
        t.ws.open_browse_tab(BrowseMode::Folder, String::new(), true);
        assert_eq!(t.ws.tab_strip.len(), 1);

        t.ws.open_place(Place::at(Destination::File(b), Some(Fragment::Text(7..14))), true, false);
        assert_eq!(t.ws.tab_strip.len(), 2, "open_in_new_tab == true creates a new tab");
        assert_eq!(t.ws.current_tab_id(), Some(b));
        assert_eq!(t.ws.tab_strip[1].place.fragment, Some(Fragment::Text(7..14)));

        // With open_in_new_tab == false, opening an unopen file with Fragment::Text navigates in-place.
        t.ws.cfg.set_open_in_new_tab(false);
        t.ws.make_current(0);
        t.ws.open_place(Place::at(Destination::File(a), Some(Fragment::Text(0..5))), true, false);
        assert_eq!(t.ws.tab_strip.len(), 2, "open_in_new_tab == false navigates in place");
        assert_eq!(t.ws.current_slot_index(), Some(0));
        assert_eq!(t.ws.current_tab_id(), Some(a));
        assert_eq!(t.ws.tab_strip[0].place.fragment, Some(Fragment::Text(0..5)));
        assert!(t.ws.can_back());

        // Explicit in_new_tab == true always creates a new tab.
        t.ws.open_place(Place::at(Destination::File(a), Some(Fragment::Text(6..11))), true, true);
        assert_eq!(t.ws.tab_strip.len(), 3);
        assert_eq!(t.ws.tab_strip[2].place.fragment, Some(Fragment::Text(6..11)));
    }

    #[test]
    fn file_history_and_folder_activity_navigation_and_titles() {
        let mut t = TestWs::offline();
        t.ws.desktop_tab_policy = true;
        let note = t.doc("architecture.md", "# Architecture\n");

        // Open note -> open history in place -> Back returns to note.
        t.ws.open_file(note, true, false);
        t.ws.open_file_history(note, Some(2), Some(5), false);
        assert_eq!(t.ws.tab_strip.len(), 1);
        assert_eq!(
            t.ws.current_dest(),
            Some(&Destination::FileHistory { id: note, from: Some(2), to: Some(5) })
        );
        let tab = t.ws.current_tab().unwrap();
        assert_eq!(t.ws.tab_title(tab), "architecture.md · History");

        // Scrubbing updates range in place without adding extra Back entries.
        t.ws.update_active_file_history(note, Some(1), Some(4));
        assert_eq!(
            t.ws.current_dest(),
            Some(&Destination::FileHistory { id: note, from: Some(1), to: Some(4) })
        );
        assert!(t.ws.can_back());
        t.ws.back();
        assert_eq!(t.ws.current_dest(), Some(&Destination::File(note)));
        assert!(t.ws.can_forward());
        t.ws.forward();
        assert_eq!(
            t.ws.current_dest(),
            Some(&Destination::FileHistory { id: note, from: Some(1), to: Some(4) })
        );

        // Folder switcher modes: Files -> Activity -> MindMap -> Files all navigate cleanly.
        let root_id = t.ws.files.read().unwrap().root.id;
        t.ws.open_browse_tab(BrowseMode::Folder, "/Engineering".into(), true);
        t.ws.open_browse_tab(BrowseMode::FolderActivity, "/Engineering".into(), false);
        assert_eq!(t.ws.tab_strip.len(), 2);
        let act_tab = t.ws.current_tab().unwrap();
        assert_eq!(t.ws.tab_title(act_tab), "Engineering · Activity");
        t.ws.open_folder_mind_map(root_id);
        assert_eq!(t.ws.current_dest(), Some(&Destination::MindMap(root_id)));
        t.ws.open_browse_tab(BrowseMode::Folder, "/Engineering".into(), false);
        assert!(matches!(
            t.ws.current_dest(),
            Some(Destination::Search(st)) if st.browse == BrowseMode::Folder && st.scope_path == "/Engineering"
        ));
    }

    #[test]
    fn close_file_history_returns_to_doc_in_place_without_stranding_tab() {
        let mut t = TestWs::offline();
        t.ws.desktop_tab_policy = true;
        t.ws.cfg.set_open_in_new_tab(true);
        let note = t.doc("architecture.md", "# Architecture\n");

        // Round-trip from the doc tab multiple times: must always stay at exactly 1 tab.
        t.ws.open_file(note, true, false);
        assert_eq!(t.ws.tab_strip.len(), 1);
        for _ in 0..3 {
            t.ws.open_file_history(note, Some(1), Some(3), false);
            assert_eq!(t.ws.tab_strip.len(), 1);
            assert!(matches!(
                t.ws.current_dest(),
                Some(Destination::FileHistory { id, .. }) if *id == note
            ));

            t.ws.close_file_history(note);
            assert_eq!(t.ws.tab_strip.len(), 1, "exiting History must never strand a History tab");
            assert_eq!(t.ws.current_dest(), Some(&Destination::File(note)));
        }

        // Entering History from Folder Activity (where Back != File(note)) then closing
        // still replaces the History slot in place with the doc tab (no second tab).
        t.ws.open_browse_tab(BrowseMode::FolderActivity, "/Engineering".into(), false);
        let tabs_before = t.ws.tab_strip.len();
        t.ws.open_file_history(note, None, None, false);
        assert_eq!(t.ws.tab_strip.len(), tabs_before);
        t.ws.close_file_history(note);
        assert_eq!(t.ws.tab_strip.len(), tabs_before);
        assert_eq!(t.ws.current_dest(), Some(&Destination::File(note)));
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod persistence_tests {
    use std::collections::HashSet;
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use lb_rs::Uuid;

    use super::{ThreadPrefs, WsPersistentStore, WsPresistentData, backup_path_for, temp_path_for};

    #[test]
    fn rapid_concurrent_setters_never_tear_json_or_lose_latest_update() {
        let dir = std::env::temp_dir().join(format!("lb_ws_persist_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ws_persistence.json");

        let store = WsPersistentStore::new(false, path.clone(), true);
        let reader_stop = Arc::new(AtomicBool::new(false));
        let reader_path = path.clone();
        let reader_flag = Arc::clone(&reader_stop);

        // Continuously read & parse the file on disk while concurrent setters hammer the store.
        let reader = std::thread::spawn(move || {
            let mut reads = 0usize;
            while !reader_flag.load(Ordering::Relaxed) {
                match fs::read_to_string(&reader_path) {
                    Ok(text) => {
                        let parsed: Result<WsPresistentData, _> = serde_json::from_str(&text);
                        assert!(
                            parsed.is_ok(),
                            "observed torn/invalid JSON on disk during concurrent writes: {text:?}"
                        );
                        reads += 1;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => panic!("unexpected read error: {e:?}"),
                }
            }
            reads
        });

        let thread_a = Uuid::new_v4();
        let thread_b = Uuid::new_v4();
        let mut s1 = store.clone();
        let mut s2 = store.clone();
        let mut s3 = store.clone();

        let t1 = std::thread::spawn(move || {
            for i in 0..80 {
                s1.set_thread_draft(thread_a, &format!("draft-a-{i}"));
                s1.set_column_width(700.0 + i as f32);
            }
        });
        let t2 = std::thread::spawn(move || {
            for i in 0..80 {
                s2.set_thread_prefs(
                    thread_b,
                    &ThreadPrefs {
                        model: Some(format!("model-{i}")),
                        effort: Some("high".into()),
                        ..Default::default()
                    },
                );
            }
        });
        let t3 = std::thread::spawn(move || {
            for i in 0..80 {
                let mut unseen = HashSet::new();
                if i % 2 == 1 {
                    unseen.insert(thread_a);
                }
                unseen.insert(thread_b);
                s3.set_unseen_threads(&unseen);
                s3.set_region_height(format!("k-{i}"), 100.0 + i as f32);
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();
        store.flush_writes();
        reader_stop.store(true, Ordering::Relaxed);
        let _ = reader.join().unwrap();

        // Reload fresh from disk and assert the exact latest values survived cleanly.
        assert!(!temp_path_for(&path).exists(), "temp file should be renamed away");
        let raw = fs::read_to_string(&path).unwrap();
        let _: WsPresistentData =
            serde_json::from_str(&raw).expect("final file on disk must be valid JSON");
        let reloaded = WsPersistentStore::new(false, path.clone(), true);
        assert_eq!(reloaded.get_thread_draft(thread_a), "draft-a-79");
        assert_eq!(reloaded.get_column_width(), 779.0);
        assert_eq!(reloaded.get_saved_thread_prefs(thread_b).unwrap().model.as_deref(), Some("model-79"));
        let unseen = reloaded.get_unseen_threads();
        assert!(unseen.contains(&thread_a));
        assert!(unseen.contains(&thread_b));
        assert_eq!(reloaded.region_height("k-79"), Some(179.0));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_persistence_file_is_backed_up_before_falling_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!("lb_ws_persist_bak_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ws_persistence.json");
        let corrupt = b"{\"open_tabs\":[truncated";
        fs::write(&path, corrupt).unwrap();

        let store = WsPersistentStore::new(false, path.clone(), true);
        assert_eq!(store.get_column_width(), 900.0);

        let bak = backup_path_for(&path);
        assert!(bak.exists(), "expected corrupt persistence file to be copied to .bak");
        assert_eq!(fs::read(&bak).unwrap(), corrupt);

        let _ = fs::remove_dir_all(&dir);
    }
}
