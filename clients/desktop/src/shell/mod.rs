//! Product shell — design-system chrome + live Workspace.
//!
//! Host: `cargo run -p lockbook-desktop`.

// Public so `components::domain` can queue intents / read session without cycles
// at the crate-type boundary (same crate; reverse edge is shell → components).
mod account_plan;
pub mod action;
mod apply;
mod apply_account;
mod apply_onboard;
mod apply_share;
pub mod commands;
pub mod dev_sidecar;
mod editor;
pub mod nudge;
pub mod onboard;
pub mod ops;
pub mod prefs;
pub mod session;
pub mod settings;
pub mod shadow_history;
mod settings_account;
mod settings_storage;
mod sheet_backup_key;
mod sheet_create;
mod sheet_folder;
mod sheet_links;
mod sheet_share;
mod sheets;
pub mod sidebar;
mod storage_report;
pub mod titlebar;
pub mod toasts;

pub use action::Modal;
pub(crate) use apply::native_file_dialog_open;

// Domain surfaces live in the component library; re-export for shell-local paths.
pub use crate::components::domain::{
    activity_view, attachments, command_palette, comments, file_history_view, folder_view, footer,
    object_bar, sync_dots, tabs, tree, view_switcher,
};

// OnboardStep / SettingsCat / Ready are used via module paths; re-export only what
// other crates/bin need from `shell::`.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use egui::{Area, CentralPanel, Frame, Id, Order, Panel};
use lb::Uuid;
use lb::service::events::{self, Event};
use workspace_rs::file_cache::FilesExt;
use workspace_rs::search::SearchType;

use crate::components::ds::{self, DesktopDs, kit::button::update_focus_modality};
use crate::components::{
    self, Space, Spacer, Theme, ThemeExt, TypeRole, handle_toggle_shortcut, set_mode_preference,
    set_theme_accent, set_theme_family, sheet_panel_fit,
};
use crate::settings::Settings;

use action::Action as A;
use prefs::AccountPanel;
use session::{Ready as ReadyState, Session};
use toasts::ToastHost;

/// Background `Lb::debug_info` JSON for Settings → Debug (support copy-paste).
#[derive(Clone, Default)]
pub enum DebugInfoCache {
    #[default]
    Idle,
    Loading,
    Ready(String),
}

/// Background `export_account_qr` PNG for Settings → Account / AccountQr sheet.
#[derive(Clone, Default)]
pub enum AccountQrCache {
    #[default]
    Idle,
    Loading,
    Ready(Vec<u8>),
    Err(String),
}

/// Active inline title edit inside the Universal Object Bar (`C1` / `R1`).
#[derive(Clone, Debug)]
pub struct InlineRenameState {
    pub id: Uuid,
    pub stem: String,
    pub ext: Option<String>,
    pub need_focus: bool,
    /// True when started immediately after `C1` instant create (so Enter drops focus cleanly).
    pub from_create: bool,
    /// Set as soon as this rename is being committed or cancelled on the current frame so
    /// downstream editors/composers stop withholding keyboard input immediately.
    pub closing: bool,
}

impl InlineRenameState {
    pub fn host_id(id: Uuid) -> egui::Id {
        egui::Id::unique(("obj_inline_rename", id))
    }

    pub fn edit_id(id: Uuid) -> egui::Id {
        Self::host_id(id).with("edit")
    }
}

/// Snapshot of a document rewritten during a rename's backlink update, used by `R1` Undo.
#[derive(Clone, Debug)]
pub struct RenameUndoDoc {
    pub id: Uuid,
    /// Entry count in v3 `DocHistory` immediately before the rename mend was written.
    pub prev_v3_entries: Option<usize>,
    /// Pre-rename document bytes fallback for legacy v1/v2 documents.
    pub fallback_bytes: Vec<u8>,
}

/// Undo record for the most recent rename (`R1`), backed by v3 `DocHistory` when available.
#[derive(Clone, Debug)]
pub struct RenameUndo {
    pub id: Uuid,
    pub old_name: String,
    pub rewritten_docs: Vec<RenameUndoDoc>,
}

/// Non-blocking bottom-corner Transfer Tray state (`I2`) for file drops & imports.
pub enum ImportTrayState {
    Planning {
        dest: Uuid,
        dest_label: String,
        paths: Vec<std::path::PathBuf>,
        rx: mpsc::Receiver<Result<workspace_rs::import::ImportPlan, String>>,
    },
    Conflicts {
        plan: workspace_rs::import::ImportPlan,
        dest_label: String,
        /// Per colliding `disk_path`: `true` = Replace existing vault file, `false` = Keep existing.
        replace: std::collections::HashMap<std::path::PathBuf, bool>,
    },
}

/// Full-window product shell.
pub struct ShellApp {
    pub session: Session,
    pub sidebar_open: bool,
    /// Active smart view open in the workspace (`Recents` / `Shared`); `None` = tabs.
    pub workspace_view: Option<action::WorkspaceSmartView>,
    /// True when the sidebar/tree was last interacted with (controls AccentTint vs NeutralWash).
    pub sidebar_focused: bool,
    /// Current docked/sliding sidebar width in logical pts (`0.0` when collapsed).
    pub docked_sidebar_w: f32,
    /// Hover-to-expand state for the collapsed rail / left-edge drawer.
    pub sidebar_hover: sidebar::SidebarHoverState,
    /// Persistent state for the unified Folder / Recents / Shared / Search tab.
    pub folder_view: folder_view::FolderViewState,
    /// Cached async state for the `FA2` Dominant-Folder Multi-Hue Activity View.
    pub activity_view: activity_view::ActivityViewState,
    /// Cached async state for the `SC1` Video-Crop File History Diff View.
    pub file_history: file_history_view::FileHistoryViewState,
    /// Contextual command scopes collected innermost-first each frame for `⌘K`.
    pub command_scopes: commands::CommandScopeStack,
    /// Active `⌘K` Command Palette overlay state.
    pub command_palette: command_palette::CommandPaletteState,
    pub modal: Option<Modal>,
    /// Desktop chrome — sole store for `egui/settings.json` (no ShellPrefs mirror).
    pub settings: Settings,
    /// Settings → Account in-content panel (session only; not on disk).
    pub account_panel: AccountPanel,
    /// Settings → Debug: expand JSON dump (session only).
    pub debug_info_revealed: bool,
    /// Shared with the debug-info worker thread.
    pub debug_info: Arc<Mutex<DebugInfoCache>>,
    /// Shared with the account-QR worker (mobile sign-in).
    pub account_qr: Arc<Mutex<AccountQrCache>>,
    queue: Vec<A>,
    lb_rx: Option<events::Receiver<Event>>,
    /// Derived Recents rows; rebuilt when [`Ready::files_epoch`] changes.
    pub recents_cache: RecentsCache,
    /// Derived Shared lists; same epoch rule.
    pub shared_cache: SharedCache,
    /// Cached flattened sidebar tree rows; rebuilt only on epoch / expand / archive changes.
    pub tree_flat_cache: tree::TreeFlatCache,
    theme_applied: bool,
    /// Debounced per-file sync dots (Files tree only).
    pub sync_dots: sync_dots::SyncDots,
    /// Footer stable message + spin-after-tap.
    pub sync_footer: footer::SyncFooterState,
    /// `LOCKBOOK_SESSION_STRESS=1` — auto logout when Ready, re-import when
    /// SignedOut (needs `LOCKBOOK_STRESS_KEY`). Dev-only crash harness.
    session_stress: Option<SessionStress>,
    /// Transient errors / short notices (import, rename, workspace failures).
    pub toasts: ToastHost,
    /// In-flight system file/folder picker (import / export).
    pub(crate) native_dialog_rx: Option<mpsc::Receiver<apply::NativeDialogResult>>,
    /// In-flight PDF export, once its destination is picked.
    pub(crate) pdf_export_rx: Option<mpsc::Receiver<Result<(), String>>>,
    /// In-flight off-thread history revision restore.
    pub(crate) file_restore_rx: Option<mpsc::Receiver<apply::FileRestoreDone>>,
    /// Full-window onboarding state while signed out (Welcome / Create / Import / Look).
    pub onboard: Option<onboard::OnboardState>,
    /// Cached Markdown preview renderer for the `Choose a look` experiment step.
    pub(crate) onboard_look_label: Option<workspace_rs::tab::markdown_editor::MdLabel>,
    /// Background worker for onboard create / import / initial sync.
    pub(crate) onboard_worker_rx: Option<mpsc::Receiver<apply_onboard::OnboardWorkerMsg>>,
    /// The file a link from outside the app names, until it opens.
    pub(crate) incoming_link: Option<apply::IncomingLink>,
    /// Loaded once the account is ready.
    pub nudges: Option<nudge::Nudges>,
    /// The import running or just finished, drawn above the sync footer.
    pub import_job: Option<workspace_rs::import::ImportJob>,
    /// Non-blocking bottom-corner Transfer Tray (`I2`) for background planning & collision resolution.
    pub import_tray: Option<ImportTrayState>,
    /// Active inline rename inside the Universal Object Bar (`C1` / `R1`).
    pub inline_rename: Option<InlineRenameState>,
    /// Undo record for the most recent rename (`R1`), powered by v3 `DocHistory` when available.
    pub last_rename_undo: Option<RenameUndo>,
    /// An import waiting on an upgrade: its paths, its folder, and the cap it must outgrow.
    pub(crate) import_after_upgrade: Option<(Vec<std::path::PathBuf>, Uuid, u64)>,
    pub(crate) billing: apply_account::BillingState,
    pub(crate) storage: settings_storage::StorageView,
    /// Deadline to wipe a copied account secret key from the clipboard (60s after copy).
    pub(crate) clipboard_clear_at: Option<std::time::Instant>,
    /// Live collaborator presence store (excluding self, strictly 1 entry per peer).
    pub presence: dev_sidecar::PresenceStore,
    /// Off-thread cache for `B3` Info Popover stats (word counts, edit/session counts).
    pub info_stats: object_bar::InfoStatsCache,
    /// Off-thread metadata + thumbnail cache for `AT1` Note Attachments popover.
    pub attachments_cache: attachments::AttachmentsPopoverCache,
    /// Off-thread comment threads cache + unified `U1` multi-mode sidecar (`Outline | Comments`).
    pub comments: comments::CommentsState,
    /// In-flight background attachment worker threads (file drops, pastes, picker).
    pub(crate) attach_workers: Vec<mpsc::Receiver<attachments::AttachWorkerResult>>,
    /// In-flight background attachment-backup captures prior to deletion (`M10` Undo toast).
    pub(crate) delete_attachment_workers:
        Vec<mpsc::Receiver<attachments::DeleteAttachmentsBackupResult>>,
    /// True once persisted `local_attachment_folders` have been installed into `FileCache`.
    pub(crate) attachment_overlay_synced: bool,
    /// Last rendered open-document canvas rect `(doc_id, rect)` for OS drop disambiguation.
    pub(crate) last_doc_canvas_rect: Option<(Uuid, egui::Rect)>,
    /// Last rendered folder browse tab rect `(folder_id, rect)` for OS drop disambiguation.
    pub(crate) last_folder_canvas_rect: Option<(Uuid, egui::Rect)>,
    /// Last rendered sidebar rect for OS drop disambiguation.
    pub(crate) last_sidebar_rect: Option<egui::Rect>,
    /// Extra bottom clearance for toasts when a `.thread` composer dock is visible (`L20`).
    pub(crate) toast_bottom_clearance: f32,
    /// Optional background `dev_sidecar` client for presence + temporary meta overlay sync.
    pub dev_sidecar: Option<dev_sidecar::DevSidecarClient>,
    /// Local shadow document history store (disk-backed `<writeable_path>/shadow_history`).
    pub shadow_history: Option<shadow_history::ShadowHistoryStore>,
    /// Dedicated off-thread worker capturing document saves & baselines into `shadow_history`.
    shadow_recorder: Option<shadow_history::ShadowHistoryRecorder>,
    /// Document IDs whose initial pre-edit baseline check has already been enqueued this session.
    shadow_seeded_docs: std::collections::HashSet<Uuid>,
    /// Monotonic counter bumped whenever local shadow history or remote `dev_sidecar` history updates.
    pub history_epoch: u64,
    /// Last instant local text edits were observed in the active Markdown note (for `Editing` state).
    dev_sidecar_edit_at: Option<std::time::Instant>,
    /// Last `(file_id, text_seq)` observed for detecting active typing.
    dev_sidecar_last_doc_seq: Option<(Uuid, u64)>,
}

/// Dev harness: bounce Ready ↔ SignedOut without clicking UI.
struct SessionStress {
    /// Frames to wait in the current state before acting.
    settle_frames: u32,
    cycles_left: u32,
    last_kind: StressKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StressKind {
    Ready,
    SignedOut,
    Loading,
}

/// Cached Recents list (full-cache walk + path crumbs only on epoch bump).
#[derive(Default)]
pub struct RecentsCache {
    pub epoch: u64,
    pub rows: Vec<(Uuid, String, i64, String, bool)>,
}

/// Cached Shared-with-me list (pending share roots only).
#[derive(Default)]
pub struct SharedCache {
    pub epoch: u64,
    /// `(id, name, shared_by, is_folder, last_modified_ms)`
    pub pending: Vec<(Uuid, String, String, bool, u64)>,
}

impl Default for ShellApp {
    fn default() -> Self {
        let settings = Settings::load();
        let sidebar_open = !settings.zen_mode;
        Self {
            session: Session::Error("not started".into()),
            sidebar_open,
            workspace_view: None,
            sidebar_focused: false,
            docked_sidebar_w: 0.0,
            sidebar_hover: sidebar::SidebarHoverState::default(),
            folder_view: folder_view::FolderViewState::default(),
            activity_view: activity_view::ActivityViewState::default(),
            file_history: file_history_view::FileHistoryViewState::default(),
            command_scopes: commands::CommandScopeStack::default(),
            command_palette: command_palette::CommandPaletteState::default(),
            modal: None,
            settings,
            account_panel: AccountPanel::Closed,
            debug_info_revealed: false,
            debug_info: Arc::new(Mutex::new(DebugInfoCache::Idle)),
            account_qr: Arc::new(Mutex::new(AccountQrCache::Idle)),
            queue: Vec::new(),
            lb_rx: None,
            recents_cache: RecentsCache::default(),
            shared_cache: SharedCache::default(),
            tree_flat_cache: tree::TreeFlatCache::default(),
            theme_applied: false,
            sync_dots: sync_dots::SyncDots::default(),
            sync_footer: footer::SyncFooterState::default(),
            session_stress: std::env::var_os("LOCKBOOK_SESSION_STRESS").map(|_| SessionStress {
                settle_frames: 30,
                cycles_left: std::env::var("LOCKBOOK_STRESS_CYCLES")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(5),
                last_kind: StressKind::Loading,
            }),
            toasts: ToastHost::default(),
            native_dialog_rx: None,
            pdf_export_rx: None,
            file_restore_rx: None,
            onboard: None,
            onboard_look_label: None,
            onboard_worker_rx: None,
            incoming_link: None,
            nudges: None,
            import_job: None,
            import_tray: None,
            inline_rename: None,
            last_rename_undo: None,
            import_after_upgrade: None,
            billing: apply_account::BillingState::default(),
            storage: Default::default(),
            clipboard_clear_at: None,
            presence: dev_sidecar::PresenceStore::default(),
            info_stats: object_bar::InfoStatsCache::default(),
            attachments_cache: attachments::AttachmentsPopoverCache::default(),
            comments: comments::CommentsState::default(),
            attach_workers: Vec::new(),
            delete_attachment_workers: Vec::new(),
            attachment_overlay_synced: false,
            last_doc_canvas_rect: None,
            last_folder_canvas_rect: None,
            last_sidebar_rect: None,
            toast_bottom_clearance: 0.0,
            dev_sidecar: None,
            shadow_history: None,
            shadow_recorder: None,
            shadow_seeded_docs: std::collections::HashSet::new(),
            history_epoch: 0,
            dev_sidecar_edit_at: None,
            dev_sidecar_last_doc_seq: None,
        }
    }
}

impl ShellApp {
    /// Queues `action` from the host, applied next frame.
    pub fn push(&mut self, action: A) {
        self.queue.push(action);
    }

    pub fn close_account_panel(&mut self) {
        self.account_panel = AccountPanel::Closed;
        self.billing.stop_browser_poll();
    }

    /// Dev-gated renderer extras.
    pub fn is_dev(&self) -> bool {
        self.session
            .ready()
            .is_some_and(|r| r.workspace.account.is_dev())
    }

    /// Sidebar, editor, pane toggles. Hidden while full-window onboarding is active.
    pub(crate) fn product_open(&self) -> bool {
        matches!(self.session, Session::Ready(_)) && self.onboard.is_none()
    }

    /// Auto logout / re-import loop for crash hunting (`LOCKBOOK_SESSION_STRESS=1`).
    fn session_stress_tick(&mut self, ctx: &egui::Context) {
        let Some(stress) = self.session_stress.as_mut() else {
            return;
        };
        if stress.cycles_left == 0 {
            eprintln!("[session-stress] done");
            self.session_stress = None;
            return;
        }

        let kind = match &self.session {
            Session::Ready(_) => StressKind::Ready,
            Session::SignedOut { .. } => StressKind::SignedOut,
            Session::Loading { .. } => StressKind::Loading,
            Session::Error(e) => {
                eprintln!("[session-stress] session error: {e}");
                self.session_stress = None;
                return;
            }
        };

        if kind != stress.last_kind {
            stress.last_kind = kind;
            stress.settle_frames = 45; // ~0.75s at 60Hz
            eprintln!(
                "[session-stress] state={:?} cycles_left={}",
                match kind {
                    StressKind::Ready => "Ready",
                    StressKind::SignedOut => "SignedOut",
                    StressKind::Loading => "Loading",
                },
                stress.cycles_left
            );
            return;
        }

        if stress.settle_frames > 0 {
            stress.settle_frames -= 1;
            ctx.request_repaint();
            return;
        }

        match kind {
            StressKind::Ready => {
                eprintln!("[session-stress] → logout");
                stress.cycles_left = stress.cycles_left.saturating_sub(1);
                // Skip UI ack; call the same door as ConfirmLogout after ack.
                self.account_panel = AccountPanel::Logout { acked: true };
                apply::apply(self, ctx, A::ConfirmLogout);
            }
            StressKind::SignedOut => {
                let key = std::env::var("LOCKBOOK_STRESS_KEY").unwrap_or_default();
                if key.trim().is_empty() {
                    eprintln!(
                        "[session-stress] SignedOut — set LOCKBOOK_STRESS_KEY to re-import, or stop"
                    );
                    self.session_stress = None;
                    return;
                }
                eprintln!("[session-stress] → import + promote");
                if self.onboard.is_none() {
                    self.onboard = Some(onboard::OnboardState::new());
                }
                apply::apply(self, ctx, A::OnboardSetStep(action::OnboardStep::Import));
                apply::apply(self, ctx, A::OnboardToggleCompact(true));
                if let Some(s) = &mut self.onboard {
                    s.compact_key = key.trim().to_owned();
                }
                apply::apply(self, ctx, A::OnboardSubmit);
            }
            StressKind::Loading => {
                ctx.request_repaint();
            }
        }
    }

    /// Every edit is on disk, so the window may close.
    pub fn saves_settled(&self) -> bool {
        self.session
            .ready()
            .is_none_or(|r| r.workspace.saves_settled())
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        components::install(ctx);
        // Settle font choices and interface fallbacks even while signed out
        // (Workspace::show isn't running during onboarding, so Choose a look
        // needs this to live-preview text font picks and load fallback glyphs).
        workspace_rs::font::poll(ctx);
        // F2 = space overlay (rename is context menu, so no conflict).
        handle_toggle_shortcut(ctx);
        self.apply_theme_once(ctx);

        if matches!(&self.session, Session::Error(s) if s == "not started") {
            self.session = Session::start(ctx);
        }
        self.session.poll(ctx);
        apply_onboard::poll_onboard_worker(self, ctx);
        if let Some(r) = self.session.ready() {
            self.nudges.get_or_insert_with(|| nudge::Nudges::load(r));
        }
        apply::poll_native_dialog(self, ctx);
        apply::poll_attach_workers(self, ctx);
        apply::poll_delete_attachment_workers(self, ctx);
        comments::poll_comment_workers(self, ctx);
        apply::poll_pdf_export(self);
        apply::poll_file_restore(self);
        apply::poll_incoming_link(self, ctx);
        apply::poll_upgrade(self, ctx);
        if let Session::Ready(r) = &self.session {
            if self.lb_rx.is_none() {
                self.lb_rx = Some(r.workspace.core.subscribe());
            }
            if self.shadow_history.is_none() {
                let store = shadow_history::ShadowHistoryStore::from_core(&r.workspace.core);
                let recorder = shadow_history::ShadowHistoryRecorder::start(
                    r.workspace.core.clone(),
                    store.clone(),
                    ctx.clone(),
                );
                self.shadow_history = Some(store);
                self.shadow_recorder = Some(recorder);
            }
            if !self.attachment_overlay_synced {
                self.sync_attachment_folders_to_cache();
                self.attachment_overlay_synced = true;
            }
        }
        self.drain_events();
        self.poll_shadow_history();
        self.tick_dev_sidecar(ctx);
        self.process_keys(ctx);
        if self.product_open() {
            self.process_drops(ctx);
        }
        // Clear previous-frame drop target rects now that `process_drops` has read them;
        // panels below populate fresh rects for this pass and OS drag hover overlays.
        self.last_sidebar_rect = None;
        self.last_doc_canvas_rect = None;
        self.last_folder_canvas_rect = None;
        self.toast_bottom_clearance = 0.0;

        // Close window: save workspace tabs and clear live presence cleanly.
        if ctx.input(|i| i.viewport().close_requested()) {
            self.dev_sidecar = None;
            if let Some(r) = self.session.ready_mut() {
                r.workspace.save_all_tabs();
            }
        }

        if let Some(a) = apply::import_event(self) {
            self.queue.push(a);
        }
        apply::poll_import_tray(self, ctx);
        if let Some(job) = &self.import_job {
            if job.view().phase != workspace_rs::import::Phase::Done {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
        if let Some(deadline) = self.clipboard_clear_at {
            let now = std::time::Instant::now();
            if now >= deadline {
                self.clipboard_clear_at = None;
                ctx.copy_text(String::new());
                self.toasts.info("Clipboard cleared.");
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        update_focus_modality(ctx);
        let t = ctx.get_lb_theme();
        let ds = DesktopDs::resolve(ctx);
        let mut queue = std::mem::take(&mut self.queue);

        match &self.session {
            Session::Loading { kind: session::LoadKind::Cold, .. } => {
                // Opening local account — empty chrome, no plate / no spinner.
                ctx.root_ui(|ui| {
                    CentralPanel::default()
                        .frame(Frame::new().fill(ds.cs.neutral.app_bg()).inner_margin(0.0))
                        .show(ui, |_| {});
                });
                titlebar::show(self, ctx, &t, &ds, &mut queue);
                for a in queue {
                    apply::apply(self, ctx, a);
                }
                return;
            }
            Session::Loading { kind: session::LoadKind::Onboard, status, .. } => {
                let msg = session::read_load_status(status);
                boot_screen(ctx, &t, &msg, true);
                titlebar::show(self, ctx, &t, &ds, &mut queue);
                for a in queue {
                    apply::apply(self, ctx, a);
                }
                return;
            }
            Session::Error(msg) => {
                boot_screen(ctx, &t, msg, false);
                titlebar::show(self, ctx, &t, &ds, &mut queue);
                for a in queue {
                    apply::apply(self, ctx, a);
                }
                return;
            }
            Session::SignedOut { .. } => {
                // Full-window editorial onboarding on neutral_bg().
                if self.onboard.is_none() {
                    self.onboard = Some(onboard::OnboardState::new());
                }
            }
            Session::Ready(_) => {}
        }

        settings::end_hidden_theme_preview(self, ctx, &mut queue);
        if self.modal.is_some() {
            ds::close_popup(ctx);
            object_bar::close_info_popover(ctx);
            attachments::close_popover(ctx);
            self.command_palette.close();
            self.sync_footer.popover_open = false;
            sheets::show_modals(self, ctx, &t, &mut queue);
        }
        ds::set_sync_popover_open(ctx, self.sync_footer.popover_open);

        if self.modal.is_some() || self.command_palette.is_modal() {
            ctx.root_ui(|root| {
                // Disable pointer/keyboard interaction on the background window without
                // multiplying every background panel and sticky header plate by egui's
                // 0.5 `disabled_alpha` (which turns opaque sticky plates translucent).
                // Each modal paints its own calibrated scrim (`sheet_dim` / `shell_cmdk_scrim`).
                let opacity = root.opacity();
                root.disable();
                root.set_opacity(opacity);
            });
        }

        // Suppress hover highlights across sidebar, editor, and chrome during active OS file drags (`L18`).
        let os_file_drag = self.product_open() && ctx.input(|i| !i.raw.hovered_files.is_empty());
        let saved_drag_pointer =
            os_file_drag.then(|| ctx.input_mut(|i| std::mem::take(&mut i.pointer)));

        // Rebuild per-frame contextual command scopes (surfaces push inner scopes;
        // outer app scope is appended last).
        self.command_scopes.clear();

        let show_side = self.product_open() && self.sidebar_open;
        if show_side {
            self.sidebar_hover.reset();
        }

        // One SidePanel: slide its contents (right edge glued to visible width).
        // Resting width is stored separately so the wipe does not persist 1px.
        let how = sidebar::open_t(ctx, show_side);
        let side_frame = Frame::new().fill(ds.sidebar_fill()).inner_margin(0.0);
        self.docked_sidebar_w = 0.0;
        if how >= 1.0 {
            // Only after a slide: wipe uses exact_width down to 1px on this same
            // panel id. Don't restore every resting frame — that undoes drag.
            sidebar::restore_panel_width_if_collapsed(ctx);
            sidebar::sync_resizing_latch(ctx);
            let width_range = sidebar::width_min()..=sidebar::width_max(ctx);
            ctx.root_ui(|root| {
                Panel::left(sidebar::PANEL_ID)
                    .resizable(false)
                    .default_size(sidebar::WIDTH_DEFAULT)
                    .size_range(width_range)
                    .show_separator_line(false)
                    .frame(side_frame)
                    .show(root, |ui| {
                        let w = ui.max_rect().width();
                        self.docked_sidebar_w = w;
                        self.last_sidebar_rect = Some(ui.max_rect());
                        // Same paint path as the slide so tree scroll ids match.
                        sidebar::show_sliding(self, ui, &t, &ds, &mut queue, w);
                    });
            });
            sidebar::resize_over_workspace(ctx, &ds, titlebar::HEADER_H);
            if let Some(state) =
                egui::containers::panel::PanelState::load(ctx, sidebar::panel_id(ctx))
            {
                let w = state.outer_rect.width();
                self.docked_sidebar_w = w;
                sidebar::remember_resting_width(ctx, w);
            }
        } else if how > 0.0 {
            let full_w = sidebar::resting_width(ctx);
            let min_w = if self.product_open()
                && self.settings.collapsed_sidebar
                    == crate::settings::CollapsedSidebarStyle::IconRail
            {
                sidebar::RAIL_WIDTH
            } else {
                1.0
            };
            let w = (min_w + how * (full_w - min_w)).max(1.0);
            self.docked_sidebar_w = w;
            ctx.root_ui(|root| {
                Panel::left(sidebar::PANEL_ID)
                    .resizable(false)
                    .exact_size(w)
                    .show_separator_line(false)
                    .frame(side_frame)
                    .show(root, |ui| {
                        sidebar::show_sliding(self, ui, &t, &ds, &mut queue, full_w);
                    });
            });
            sidebar::paint_split_line(ctx, &ds, titlebar::HEADER_H);
        }

        ctx.root_ui(|root| {
            CentralPanel::default()
                .frame(Frame::new().fill(ds.cs.neutral.app_bg()).inner_margin(0.0))
                .show(root, |ui| {
                    if self.product_open() {
                        editor::show(self, ui, &t, &ds, &mut queue);
                    } else if self.onboard.is_some() {
                        onboard::show(self, ui, &t, &mut queue);
                    }
                });
        });

        // Flush hover-to-expand drawer when collapsed (overlays workspace below HEADER_H).
        if how <= 0.0 {
            sidebar::show_hover_drawer(self, ctx, &t, &ds, &mut queue);
        }

        titlebar::show(self, ctx, &t, &ds, &mut queue);

        // Push outer Window & App scope for `⌘K` (always lowest priority after active object/selection).
        if self.product_open() {
            self.push_app_command_scope();
        }

        // Render contextual `⌘K` Command Palette above panels & titlebar.
        if self.command_palette.open && self.product_open() {
            let keymap = commands::Keymap::with_overrides(&self.settings.keymap);
            command_palette::show(ctx, &ds, &mut self.command_palette, &keymap, &mut queue);
        }

        // Clear any DS popup whose owning widget/row did not render this pass.
        ds::sweep_stale_popup(ctx);

        for a in queue {
            apply::apply(self, ctx, a);
        }

        self.session_stress_tick(ctx);

        // Do **not** call `core.status()` every frame.

        // Non-blocking bottom-corner Transfer Tray (`I2`) — always visible even when sidebar is collapsed.
        if self.product_open() {
            let mut tray_queue = Vec::new();
            crate::components::domain::import_card::show_import_tray(
                self,
                ctx,
                &t,
                &mut tray_queue,
            );
            self.queue.extend(tray_queue);
        }

        // Restore pointer state hidden during OS file drag so drop hit-testing & overlays work.
        if let Some(ptr) = saved_drag_pointer {
            ctx.input_mut(|i| i.pointer = ptr);
        }

        // OS drag-and-drop hover cue (`Attach to <NoteName>` vs. `Import to <FolderName>`).
        if os_file_drag {
            if let Some((target, visual)) = self.resolve_os_drop_target(ctx) {
                attachments::paint_os_drop_overlay(ctx, &ds, &target, visual);
            }
        }

        // After apply so same-frame failures (rename, share, …) paint this pass.
        let restores = self
            .toasts
            .show(ctx, &t, self.toast_bottom_clearance, &mut self.queue);
        for backups in restores {
            apply::spawn_restore_attachments(self, ctx, backups);
        }
    }

    fn push_app_command_scope(&mut self) {
        use crate::components::phosphor;
        use commands::{Command, CommandId, CommandScope};
        let cmds = vec![
            Command::new(
                CommandId::NavSearch,
                "Search Vault…",
                Some(phosphor::SEARCH),
                true,
                "find search open file folder",
                A::OpenSearch(None),
            ),
            Command::new(
                CommandId::AppNewNote,
                "New Note",
                Some(phosphor::NOTE_PENCIL),
                true,
                "create new note document markdown",
                A::Create,
            ),
            Command::new(
                CommandId::AppNewThread,
                "New Thread",
                Some(phosphor::CHATS),
                true,
                "create new thread agent chat session",
                A::OpenCreateKind(action::CreateKind::Thread),
            ),
            Command::new(
                CommandId::AppNewFolder,
                "New Folder",
                Some(phosphor::FOLDER_PLUS),
                false,
                "create new folder directory",
                A::OpenCreateKind(action::CreateKind::Folder),
            ),
            Command::new(
                CommandId::AppNewDrawing,
                "New Drawing",
                Some(phosphor::PAINT_BRUSH),
                false,
                "create new drawing sketch canvas svg",
                A::OpenCreateKind(action::CreateKind::Drawing),
            ),
            Command::new(
                CommandId::ViewToggleSidebar,
                if self.sidebar_open { "Hide Sidebar" } else { "Show Sidebar" },
                Some(phosphor::SIDEBAR_SIMPLE),
                true,
                "sidebar panel toggle rail",
                A::ToggleSidebar,
            ),
            Command::new(
                CommandId::NavRecents,
                "Open Recents",
                Some(phosphor::CLOCK),
                true,
                "recent files history",
                A::OpenWorkspaceView(action::WorkspaceSmartView::Recents),
            ),
            Command::new(
                CommandId::NavShared,
                "Open Shared",
                Some(phosphor::USERS),
                true,
                "shared with me collaborators",
                A::OpenWorkspaceView(action::WorkspaceSmartView::Shared),
            ),
            Command::new(
                CommandId::NavArchive,
                "Open Archive",
                Some(phosphor::ARCHIVE),
                true,
                "archive archived restore deleted trash",
                A::OpenWorkspaceView(action::WorkspaceSmartView::Archive),
            ),
            Command::new(
                CommandId::AppSyncNow,
                "Sync Vault Now",
                Some(phosphor::ARROWS_CLOCKWISE),
                false,
                "sync refresh cloud",
                A::RequestSync,
            ),
            Command::new(
                CommandId::AppSaveAll,
                "Save All",
                Some(phosphor::FLOPPY_DISK),
                false,
                "save write all",
                A::SaveAll,
            ),
            Command::new(
                CommandId::AppSettings,
                "Settings…",
                Some(phosphor::GEAR),
                false,
                "preferences theme keybindings",
                A::OpenSettings,
            ),
            Command::new(
                CommandId::AppHelp,
                "Customize shortcuts…",
                Some(phosphor::COMMAND),
                false,
                "help shortcuts keymap keys rebind",
                A::OpenHelp,
            ),
        ];
        self.command_scopes.push_outer(CommandScope {
            title: "Lockbook".to_string(),
            tag: "App".to_string(),
            commands: cmds,
        });
    }

    /// True if `file` is explicitly archived in v3 metadata or in the local v1/v2 dogfood fallback.
    pub(crate) fn is_archived_file(&self, file: &lb::model::file::File) -> bool {
        file.is_archived || self.settings.local_archived.contains(&file.id)
    }

    /// Returns the nearest strict ancestor of `id` that is explicitly archived, if any.
    pub(crate) fn archived_ancestor(
        &self, files: &impl workspace_rs::file_cache::FilesExt, id: Uuid,
    ) -> Option<Uuid> {
        archived_ancestor_in(files, &self.settings.local_archived, id)
    }

    /// True if `id` itself OR any strict ancestor folder is archived.
    pub(crate) fn is_effectively_archived(
        &self, files: &impl workspace_rs::file_cache::FilesExt, id: Uuid,
    ) -> bool {
        is_effectively_archived_in(files, &self.settings.local_archived, id)
    }

    /// All top-level explicitly archived item IDs (excluding root and items whose
    /// ancestor is also archived, so `Empty archive…` deletes the minimal root set).
    pub(crate) fn top_level_archived_ids(
        &self, files: &impl workspace_rs::file_cache::FilesExt,
    ) -> Vec<Uuid> {
        top_level_archived_ids_in(files, &self.settings.local_archived)
    }

    /// Push the current local+sidecar attachment folder map into `FileCache` so all
    /// companion attachment folders and their children stay hidden from listings.
    pub(crate) fn sync_attachment_folders_to_cache(&self) {
        if let Some(ready) = self.session.ready() {
            ready
                .workspace
                .files
                .write()
                .unwrap()
                .set_overlay_attachment_folders(
                    self.settings
                        .local_attachment_folders
                        .iter()
                        .map(|(&folder_id, &doc_id)| (folder_id, doc_id)),
                );
        }
    }

    /// Clone the active local shadow history store (falling back to an in-memory store before Ready).
    pub(crate) fn shadow_history_store(&self) -> shadow_history::ShadowHistoryStore {
        self.shadow_history
            .clone()
            .unwrap_or_else(shadow_history::ShadowHistoryStore::in_memory)
    }

    /// Return a cloneable remote query handle when `dev_sidecar` is live-connected.
    pub(crate) fn sidecar_history_remote(&self) -> Option<dev_sidecar::SidecarHistoryRemote> {
        self.dev_sidecar
            .as_ref()
            .and_then(dev_sidecar::DevSidecarClient::history_remote)
    }

    /// Absorb completed background shadow history writes, forward encrypted shared-file
    /// snapshots to `dev_sidecar`, and seed a one-time pre-edit baseline when opening a document.
    fn poll_shadow_history(&mut self) {
        let recorded = self
            .shadow_recorder
            .as_ref()
            .map(shadow_history::ShadowHistoryRecorder::drain_recorded)
            .unwrap_or_default();
        if !recorded.is_empty() {
            self.history_epoch = self.history_epoch.wrapping_add(1);
            if let Some(sidecar) = &self.dev_sidecar {
                for ev in recorded {
                    if let Some(req) = ev.sidecar_append {
                        sidecar.send_doc_history_append(req);
                    }
                }
            }
        }

        // Seed initial pre-edit baseline off-thread the first time a document is opened
        // so the very first edit on an existing prod v1 document has a real before/after diff.
        if let (Some(ready), Some(recorder)) = (self.session.ready(), &self.shadow_recorder) {
            if let Some(workspace_rs::tab::Destination::File(doc_id)) =
                ready.workspace.current_dest()
            {
                let doc_id = *doc_id;
                if self.shadow_seeded_docs.insert(doc_id) {
                    let seed_info = {
                        let files = ready.workspace.files.read().unwrap();
                        files
                            .get_by_id(doc_id)
                            .filter(|f| f.is_document())
                            .map(|f| {
                                let author = if !f.last_modified_by.trim().is_empty() {
                                    f.last_modified_by.clone()
                                } else {
                                    ready.workspace.account.username.clone()
                                };
                                let is_shared =
                                    dev_sidecar::PresenceStore::is_file_shared(&*files, doc_id);
                                (author, f.last_modified as i64, is_shared)
                            })
                    };
                    if let Some((author, ts, is_shared)) = seed_info {
                        recorder.enqueue_seed_baseline(doc_id, author, ts, is_shared);
                    }
                }
            }
        }
    }

    /// Drive the background `dev_sidecar` client: manage connection lifecycle,
    /// drain incoming presence / meta-overlay SSE events, and publish privacy-gated
    /// heartbeats for the active shared file or folder.
    fn tick_dev_sidecar(&mut self, ctx: &egui::Context) {
        let Some(ready) = self.session.ready() else {
            if self.dev_sidecar.is_some() {
                self.dev_sidecar = None;
                self.presence.clear();
            }
            return;
        };

        let account = ready.workspace.account.clone();
        self.presence.set_self_username(account.username.clone());

        let desired_url = self.settings.effective_dev_sidecar_url();
        match desired_url {
            None => {
                if self.dev_sidecar.is_some() {
                    self.dev_sidecar = None;
                    self.presence.clear();
                }
                return;
            }
            Some(url) => {
                let needs_start = self
                    .dev_sidecar
                    .as_ref()
                    .is_none_or(|c| c.url() != url.as_str());
                if needs_start {
                    self.presence.clear();
                    self.dev_sidecar =
                        Some(dev_sidecar::DevSidecarClient::start(url, account, ctx.clone()));
                }
            }
        }

        let was_connected = self
            .dev_sidecar
            .as_ref()
            .is_some_and(|c| c.status == dev_sidecar::SidecarStatus::Connected);

        // Drain incoming SSE events (presence + temporary meta overlay + doc history).
        let events = self
            .dev_sidecar
            .as_mut()
            .map(dev_sidecar::DevSidecarClient::drain_events)
            .unwrap_or_default();

        let is_connected_now = self
            .dev_sidecar
            .as_ref()
            .is_some_and(|c| c.status == dev_sidecar::SidecarStatus::Connected);

        let mut settings_changed = false;
        let mut attachments_changed = false;
        let mut files_epoch_bump = false;
        let mut history_epoch_bump = !was_connected && is_connected_now;

        let apply_overlay = |settings: &mut Settings,
                             file_id: Uuid,
                             ov: &dev_sidecar::DevMetaOverlay,
                             changed: &mut bool,
                             att_changed: &mut bool| {
            match ov.color {
                Some(c) => {
                    if settings.local_file_colors.insert(file_id, c) != Some(c) {
                        *changed = true;
                    }
                }
                None => {
                    if settings.local_file_colors.remove(&file_id).is_some() {
                        *changed = true;
                    }
                }
            }
            if let Some(archived) = ov.is_archived {
                if archived {
                    if settings.local_archived.insert(file_id) {
                        *changed = true;
                    }
                } else if settings.local_archived.remove(&file_id) {
                    *changed = true;
                }
            }
            match ov.attachment_of {
                Some(owner_doc_id) => {
                    if settings
                        .local_attachment_folders
                        .insert(file_id, owner_doc_id)
                        != Some(owner_doc_id)
                    {
                        *changed = true;
                        *att_changed = true;
                    }
                }
                None => {
                    if settings.local_attachment_folders.remove(&file_id).is_some() {
                        *changed = true;
                        *att_changed = true;
                    }
                }
            }
        };

        let mut local_attachments_to_push: Vec<(Uuid, Uuid)> = Vec::new();
        for ev in events {
            match ev {
                dev_sidecar::SidecarEvent::Status(_) => {}
                dev_sidecar::SidecarEvent::Presence(pev) => {
                    self.presence.apply_event(pev);
                }
                dev_sidecar::SidecarEvent::OverlaySnapshot(map) => {
                    for (file_id, ov) in &map {
                        apply_overlay(
                            &mut self.settings,
                            *file_id,
                            ov,
                            &mut settings_changed,
                            &mut attachments_changed,
                        );
                    }
                    // Push offline-created local attachment folders missing from sidecar snapshot.
                    if let Some(ready) = self.session.ready() {
                        let files = ready.workspace.files.read().unwrap();
                        for (&folder_id, &doc_id) in &self.settings.local_attachment_folders {
                            let missing_on_sidecar = map
                                .get(&folder_id)
                                .and_then(|o| o.attachment_of)
                                != Some(doc_id);
                            if missing_on_sidecar
                                && files.get_by_id(folder_id).is_some()
                                && files.get_by_id(doc_id).is_some()
                            {
                                local_attachments_to_push.push((folder_id, doc_id));
                            }
                        }
                    }
                }
                dev_sidecar::SidecarEvent::OverlayUpdated { file_id, overlay } => {
                    apply_overlay(
                        &mut self.settings,
                        file_id,
                        &overlay,
                        &mut settings_changed,
                        &mut attachments_changed,
                    );
                }
                dev_sidecar::SidecarEvent::DocHistoryAppended(summary) => {
                    let in_vault = self.session.ready().is_some_and(|ready| {
                        ready
                            .workspace
                            .files
                            .read()
                            .unwrap()
                            .get_by_id(summary.file_id)
                            .is_some()
                    });
                    if in_vault {
                        history_epoch_bump = true;
                    }
                }
            }
        }

        if history_epoch_bump {
            self.history_epoch = self.history_epoch.wrapping_add(1);
            ctx.request_repaint();
        }

        if !local_attachments_to_push.is_empty() {
            if let Some(sidecar) = &self.dev_sidecar {
                for (folder_id, doc_id) in local_attachments_to_push {
                    sidecar.send_overlay_update(dev_sidecar::DevMetaOverlayUpdateRequest {
                        file_id: folder_id,
                        color: None,
                        is_archived: None,
                        attachment_of: Some(Some(doc_id)),
                    });
                }
            }
        }

        if attachments_changed {
            self.sync_attachment_folders_to_cache();
            self.attachments_cache.clear();
            self.comments.cache.clear();
        }
        if settings_changed {
            let _ = self.settings.to_file();
            files_epoch_bump = true;
        }
        if files_epoch_bump {
            if let Some(r) = self.session.ready_mut() {
                r.files_epoch = r.files_epoch.wrapping_add(1);
            }
        }

        // Compute current privacy-gated presence sample from active tab / folder.
        let now = std::time::Instant::now();
        let sample = self.session.ready().and_then(|r| {
            let files = r.workspace.files.read().unwrap();
            let active_id = match r.workspace.current_dest()? {
                workspace_rs::tab::Destination::File(id) => Some(*id),
                workspace_rs::tab::Destination::Search(st)
                    if matches!(
                        st.browse,
                        workspace_rs::search::BrowseMode::Folder
                            | workspace_rs::search::BrowseMode::FolderActivity
                    ) =>
                {
                    if st.scope_path.is_empty() {
                        Some(files.root().id)
                    } else {
                        files.by_path(&st.scope_path).map(|f| f.id)
                    }
                }
                _ => None,
            }?;

            // Privacy gate: private unshared notes NEVER emit heartbeats.
            if !dev_sidecar::PresenceStore::is_file_shared(&*files, active_id) {
                return None;
            }

            let mut cursor_offset = None;
            let mut selection_end = None;
            if let Some(md) = r.workspace.current_tab_markdown() {
                if md.edit.file_id == active_id {
                    let sel = md.edit.renderer.buffer.current.selection;
                    cursor_offset = Some(sel.1.0);
                    selection_end = (sel.0 != sel.1).then_some(sel.0.0);

                    let seq = md.edit.renderer.text_seq;
                    match self.dev_sidecar_last_doc_seq {
                        Some((prev_id, prev_seq)) if prev_id == active_id => {
                            if prev_seq != seq || md.edit.renderer.typing {
                                self.dev_sidecar_edit_at = Some(now);
                                self.dev_sidecar_last_doc_seq = Some((active_id, seq));
                            }
                        }
                        _ => {
                            self.dev_sidecar_last_doc_seq = Some((active_id, seq));
                        }
                    }
                }
            }

            let editing = self
                .dev_sidecar_edit_at
                .is_some_and(|t| now.saturating_duration_since(t) < dev_sidecar::EDITING_HOLD);
            let activity = if editing {
                lb::model::api::PresenceActivity::Editing
            } else {
                lb::model::api::PresenceActivity::Viewing
            };

            Some(dev_sidecar::LocalPresenceSample {
                file_id: active_id,
                activity,
                cursor_offset,
                selection_end,
            })
        });

        if let Some(client) = self.dev_sidecar.as_mut() {
            if let Some(wake) = client.tick_heartbeat(sample, now) {
                ctx.request_repaint_after(wake);
            }
        }
        // Wake once editing hold expires so Editing -> Viewing transitions promptly.
        if let Some(edit_t) = self.dev_sidecar_edit_at {
            let elapsed = now.saturating_duration_since(edit_t);
            if elapsed < dev_sidecar::EDITING_HOLD {
                ctx.request_repaint_after(dev_sidecar::EDITING_HOLD - elapsed);
            }
        }
    }

    /// Rebuild Recents rows only when the file cache epoch advanced.
    pub(crate) fn ensure_recents_cache(&mut self) {
        let Some(ready) = self.session.ready() else {
            return;
        };
        let epoch = ready.files_epoch;
        if self.recents_cache.epoch == epoch {
            return;
        }
        let pinned = ready.pinned.clone();
        let local_archived = &self.settings.local_archived;
        let mut rows = {
            let files = ready.workspace.files.read().unwrap();
            let mut pending_share_ids: std::collections::HashSet<Uuid> =
                std::collections::HashSet::new();
            for root in &files.shared_roots {
                pending_share_ids.insert(root.id);
                for desc in files.descendents(root.id) {
                    pending_share_ids.insert(desc.id);
                }
            }
            files
                .iter_files()
                .filter(|f| {
                    f.file_type == lb::model::file_metadata::FileType::Document
                        && !is_effectively_archived_in(&*files, local_archived, f.id)
                        && !pending_share_ids.contains(&f.id)
                })
                .map(|f| {
                    let crumbs = {
                        let mut parts = Vec::new();
                        let mut cur = Some(f.parent);
                        while let Some(c) = cur {
                            if let Some(p) = files.get_by_id(c) {
                                if p.is_root() {
                                    break;
                                }
                                parts.push(p.name.clone());
                                cur = if p.parent == p.id { None } else { Some(p.parent) };
                            } else {
                                break;
                            }
                        }
                        parts.reverse();
                        parts.join(workspace_rs::style::file_row::CRUMB_SEP)
                    };
                    (f.id, f.name.clone(), f.last_modified as i64, crumbs, pinned.contains(&f.id))
                })
                .collect::<Vec<_>>()
        };
        rows.sort_by_key(|d| std::cmp::Reverse(d.2));
        self.recents_cache = RecentsCache { epoch, rows };
    }

    pub(crate) fn ensure_shared_cache(&mut self) {
        let Some(ready) = self.session.ready() else {
            return;
        };
        let epoch = ready.files_epoch;
        if self.shared_cache.epoch == epoch {
            return;
        }
        let mut pending = {
            let files = ready.workspace.files.read().unwrap();
            // Pending share roots only — not yet organized into the user's tree.
            files
                .shared_roots
                .iter()
                .filter(|f| !files.is_hidden(f.id))
                .map(|f| {
                    let from = f
                        .shares
                        .first()
                        .map(|s| s.shared_by.clone())
                        .unwrap_or_else(|| "someone".into());
                    (f.id, f.name.clone(), from, f.is_folder(), f.last_modified)
                })
                .collect::<Vec<_>>()
        };
        // Group order for the pane: sharer, then name (same buckets Recents uses for time).
        pending.sort_by(|a, b| {
            a.2.to_ascii_lowercase()
                .cmp(&b.2.to_ascii_lowercase())
                .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
        });
        self.shared_cache = SharedCache { epoch, pending };
    }

    fn apply_theme_once(&mut self, ctx: &egui::Context) {
        if self.theme_applied {
            return;
        }
        self.theme_applied = true;
        set_mode_preference(ctx, self.settings.theme_mode);
        self.show_saved_theme(ctx);
    }

    /// Installs the saved family and accent.
    fn show_saved_theme(&self, ctx: &egui::Context) {
        set_theme_family(ctx, self.settings.theme_family);
        if let Some(accent) = self.settings.theme_accent {
            set_theme_accent(ctx, accent);
        }
    }

    fn drain_events(&mut self) {
        use events::broadcast::error::TryRecvError;
        let Some(rx) = &mut self.lb_rx else { return };
        // Full `FileCache::new` is heavier and runs on workspace `file_cache_updated`
        // (and explicit ops) — not on every status tick.
        let mut status_updated = false;
        let mut docs_written: Vec<(Uuid, events::Actor)> = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(Event::StatusUpdated) => status_updated = true,
                Ok(Event::DocumentWritten(id, actor, _)) => docs_written.push((id, actor)),
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(_) => {
                    self.lb_rx = None;
                    break;
                }
            }
        }
        if status_updated {
            if let Some(r) = self.session.ready_mut() {
                r.refresh_status();
            }
        }
        if !docs_written.is_empty() {
            if let (Some(r), Some(recorder)) = (self.session.ready(), &self.shadow_recorder) {
                let files = r.workspace.files.read().unwrap();
                let self_username = r.workspace.account.username.clone();
                let now_ms = lb::model::clock::get_time().0;
                for (doc_id, actor) in docs_written {
                    if files.get_by_id(doc_id).is_some_and(|f| f.is_folder()) {
                        continue;
                    }
                    let is_local_user = matches!(actor, events::Actor::User(_));
                    let is_shared = dev_sidecar::PresenceStore::is_file_shared(&*files, doc_id);
                    let (author, ts) = if is_local_user {
                        (self_username.clone(), now_ms)
                    } else {
                        files
                            .get_by_id(doc_id)
                            .map(|f| {
                                let a = if !f.last_modified_by.trim().is_empty() {
                                    f.last_modified_by.clone()
                                } else {
                                    self_username.clone()
                                };
                                (a, f.last_modified as i64)
                            })
                            .unwrap_or_else(|| (self_username.clone(), now_ms))
                    };
                    self.shadow_seeded_docs.insert(doc_id);
                    recorder.enqueue_document_written(doc_id, is_local_user, author, ts, is_shared);
                }
            }
        }
    }

    /// Persistent egui focus id held while the sidebar Files tree owns keyboard focus,
    /// preventing the background Markdown editor from stealing focus via `m.focused().is_none()`.
    pub fn sidebar_focus_id() -> egui::Id {
        egui::Id::unique("shell_sidebar_tree_focus")
    }

    /// Transfer keyboard focus to the sidebar file tree, surrendering focus from
    /// any text input or Markdown editor so sidebar navigation and archive keys
    /// work immediately without leaking into the workspace.
    pub fn focus_sidebar(&mut self, ctx: &egui::Context) {
        self.sidebar_focused = true;
        let sb_id = Self::sidebar_focus_id();
        if let Some(focused) = ctx.memory(|m| m.focused()) {
            if focused != sb_id {
                ctx.memory_mut(|m| m.surrender_focus(focused));
            }
        }
        if let Some(r) = self.session.ready_mut() {
            if let Some(md) = r.workspace.current_tab_markdown_mut() {
                md.surrender_focus(ctx);
            }
        }
        ctx.memory_mut(|m| m.request_focus(sb_id));
    }

    /// Release sidebar keyboard focus back to the workspace canvas.
    pub fn inline_rename_active(&self) -> bool {
        self.inline_rename.as_ref().is_some_and(|r| !r.closing)
    }

    pub fn blur_sidebar(&mut self, ctx: &egui::Context) {
        self.sidebar_focused = false;
        let sb_id = Self::sidebar_focus_id();
        if ctx.memory(|m| m.has_focus(sb_id)) {
            ctx.memory_mut(|m| m.surrender_focus(sb_id));
        }
    }

    fn process_keys(&mut self, ctx: &egui::Context) {
        const CMD: egui::Modifiers = egui::Modifiers::COMMAND;

        // An open menu, popover, or shortcut capture takes Escape first.
        let any_overlay_open = egui::Popup::is_any_open(ctx)
            || ds::is_any_popup_open(ctx)
            || object_bar::is_any_info_popover_open(ctx)
            || attachments::is_any_popover_open(ctx)
            || self.sync_footer.popover_open
            || settings::shortcuts_capturing(ctx);
        let active_file_history_id = if self.command_palette.open
            || self.inline_rename.is_some()
            || self.sidebar_focused
        {
            None
        } else {
            self.session.ready().and_then(|r| match r.workspace.current_dest() {
                Some(workspace_rs::tab::Destination::FileHistory { id, .. }) => Some(*id),
                _ => None,
            })
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && (self.modal.is_some()
                || self.onboard.is_some()
                || self.workspace_view.is_some()
                || active_file_history_id.is_some())
            && !any_overlay_open
        {
            if self.modal.is_some() {
                let action = match &self.modal {
                    // Account subpanels (incl. upgrade) stay in Settings — Esc backs the panel.
                    Some(Modal::Settings { .. }) => match &self.account_panel {
                        AccountPanel::Upgrade { stage: action::UpgradeStage::Done } => {
                            Some(A::UpgradeDone)
                        }
                        AccountPanel::Upgrade { .. } => Some(A::UpgradeBack),
                        AccountPanel::Closed => Some(A::CloseModal),
                        _ => Some(A::HideAccountKey),
                    },
                    Some(Modal::Create { picking: true, .. }) => Some(A::CreateSetPicking(false)),
                    Some(_) => Some(A::CloseModal),
                    None => None,
                };
                if let Some(a) = action {
                    self.queue.push(a);
                }
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            } else if let Some(s) = &self.onboard {
                let revert_server = s.step == action::OnboardStep::Welcome
                    && ctx.data(|d| {
                        d.get_temp::<bool>(apply_onboard::onboard_server_editing_key())
                            .unwrap_or(false)
                    });
                let step_back = if s.busy {
                    None
                } else {
                    match s.step {
                        action::OnboardStep::Welcome => None,
                        action::OnboardStep::Create | action::OnboardStep::Import => {
                            Some(A::OnboardSetStep(action::OnboardStep::Welcome))
                        }
                        action::OnboardStep::Look => {
                            Some(A::OnboardSetStep(action::OnboardStep::Create))
                        }
                        action::OnboardStep::ImportSyncing => None,
                    }
                };
                if let Some(a) = step_back {
                    self.queue.push(a);
                }
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if revert_server {
                    if let Some(snap) =
                        ctx.data(|d| d.get_temp::<String>(apply_onboard::onboard_server_snap_key()))
                    {
                        if let Some(s) = &mut self.onboard {
                            s.api_url = snap;
                        }
                    }
                    ctx.data_mut(|d| {
                        d.insert_temp(apply_onboard::onboard_server_editing_key(), false);
                    });
                }
            } else if self.workspace_view.is_some() {
                self.queue.push(A::CloseWorkspaceView);
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            } else if let Some(id) = active_file_history_id {
                self.queue.push(A::CloseFileHistory(id));
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            }
        }

        // Onboard welcome: ⏎ (or ⌘N) Create account · S (or ⌘I) Sign in.
        if self
            .onboard
            .as_ref()
            .is_some_and(|s| s.step == action::OnboardStep::Welcome && !s.busy)
        {
            let editing_server = ctx.data(|d| {
                d.get_temp::<bool>(apply_onboard::onboard_server_editing_key())
                    .unwrap_or(false)
            });
            if ctx.input_mut(|i| i.consume_key(CMD, egui::Key::N)) {
                self.queue
                    .push(A::OnboardSetStep(action::OnboardStep::Create));
            }
            if ctx.input_mut(|i| i.consume_key(CMD, egui::Key::I))
                || (!editing_server
                    && !ctx.egui_wants_keyboard_input()
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::S)))
            {
                self.queue
                    .push(A::OnboardSetStep(action::OnboardStep::Import));
            }
        }

        // Full-window onboard commit keys (Enter / ⌘↩).
        if self.modal.is_none() {
            if let Some(step) = self.onboard.as_ref().map(|s| s.step) {
                let cmd_enter = ctx.input_mut(|i| i.consume_key(CMD, egui::Key::Enter));
                let plain_enter =
                    ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                if cmd_enter || plain_enter {
                    match step {
                        action::OnboardStep::Welcome => {
                            if ctx.data(|d| {
                                d.get_temp::<bool>(apply_onboard::onboard_server_editing_key())
                                    .unwrap_or(false)
                            }) {
                                ctx.data_mut(|d| {
                                    d.insert_temp(
                                        apply_onboard::onboard_server_editing_key(),
                                        false,
                                    );
                                });
                            } else if self.onboard.as_ref().is_some_and(|s| !s.busy)
                                && !ctx.egui_wants_keyboard_input()
                            {
                                self.queue
                                    .push(A::OnboardSetStep(action::OnboardStep::Create));
                            }
                        }
                        action::OnboardStep::Create => {
                            self.queue.push(A::OnboardSubmit);
                        }
                        action::OnboardStep::Import => {
                            let compact = self.onboard.as_ref().is_some_and(|s| s.import_compact);
                            if cmd_enter || compact {
                                self.queue.push(A::OnboardSubmit);
                            } else if let Some(s) = &mut self.onboard {
                                // Accept an active unique BIP-39 prefix completion first.
                                let cur = s.import_focus.min(onboard::phrase_grid::WORD_COUNT - 1);
                                if let lb::model::account::PhrasePrefixMatch::Unique(full) =
                                    lb::model::account::match_phrase_prefix(&s.import_words[cur])
                                {
                                    s.import_words[cur] = full.to_owned();
                                }
                                if onboard::phrase_grid::all_words_valid(&s.import_words) {
                                    self.queue.push(A::OnboardSubmit);
                                } else if let Some(next) =
                                    onboard::phrase_grid::next_incomplete_or_invalid_slot(
                                        &s.import_words,
                                        cur,
                                    )
                                {
                                    s.import_focus = next;
                                    onboard::phrase_grid::request_import_slot_caret_end(
                                        ctx,
                                        next,
                                        &s.import_words[next],
                                    );
                                    apply_onboard::onboard_import_focus(ctx, false);
                                }
                            }
                        }
                        action::OnboardStep::Look => {
                            self.queue.push(A::OnboardFinishLook);
                        }
                        action::OnboardStep::ImportSyncing => {
                            if self.onboard.as_ref().is_some_and(|s| s.err.is_some()) {
                                self.queue.push(A::OnboardRetryImportSync);
                            }
                        }
                    }
                }
            }
        }

        if self.product_open() && !settings::shortcuts_capturing(ctx) {
            let keymap = commands::Keymap::with_overrides(&self.settings.keymap);
            // `⌘K` Command Palette toggles cleanly whenever no modal sheet is open.
            if self.modal.is_none() && keymap.consume(ctx, commands::CommandId::NavCommandPalette) {
                self.queue.push(A::ToggleCommandPalette);
            }
            // Help / Settings toggle even while open (same shortcut again closes).
            // Nested sheets over Settings (QR, upgrade, …) leave these alone.
            if !self.command_palette.open && keymap.consume(ctx, commands::CommandId::AppHelp) {
                match &self.modal {
                    None => self.queue.push(A::OpenHelp),
                    Some(Modal::Settings { cat: action::SettingsCat::Shortcuts }) => {
                        self.queue.push(A::CloseModal)
                    }
                    Some(Modal::Settings { .. }) => {
                        self.queue.push(A::SetSettingsCat(action::SettingsCat::Shortcuts))
                    }
                    Some(_) => {}
                }
            }
            if !self.command_palette.open && keymap.consume(ctx, commands::CommandId::AppSettings) {
                match &self.modal {
                    None => self.queue.push(A::OpenSettings),
                    Some(Modal::Settings { .. }) => self.queue.push(A::CloseModal),
                    Some(_) => {}
                }
            }
        }

        if self.modal.is_none()
            && !self.command_palette.open
            && self.inline_rename.is_none()
            && self.product_open()
        {
            let keymap = commands::Keymap::with_overrides(&self.settings.keymap);
            // Global chrome shortcuts — safe while editing.
            // Check shifted chords (e.g. `⌘⇧N` new thread, `⌘⇧T` formatting bar) before unshifted!
            if keymap.consume(ctx, commands::CommandId::ViewToggleFormattingBar) {
                self.queue.push(A::ToggleFormattingBar);
            }
            if keymap.consume(ctx, commands::CommandId::AppNewThread) {
                self.queue.push(A::OpenCreateKind(action::CreateKind::Thread));
            }
            if keymap.consume(ctx, commands::CommandId::AppNewFolder) {
                self.queue.push(A::OpenCreateKind(action::CreateKind::Folder));
            }
            if keymap.consume(ctx, commands::CommandId::AppNewDrawing) {
                self.queue.push(A::OpenCreateKind(action::CreateKind::Drawing));
            }
            if keymap.consume(ctx, commands::CommandId::AppNewNote) {
                self.queue.push(A::Create);
            }
            if ctx.input_mut(|i| {
                i.modifiers.command
                    && !i.modifiers.shift
                    && !i.modifiers.alt
                    && i.consume_key(CMD, egui::Key::T)
            }) {
                self.queue.push(A::NewFolderTab);
            }
            if ctx.input_mut(|i| i.consume_key(CMD | egui::Modifiers::SHIFT, egui::Key::W)) {
                self.queue.push(A::CloseAllTabs);
            } else if keymap.consume(ctx, commands::CommandId::TabClose) {
                if let Some(idx) = self.session.ready().and_then(|r| r.workspace.current_slot_index())
                {
                    self.queue.push(A::CloseTab(idx));
                }
            }
            if keymap.consume(ctx, commands::CommandId::ViewToggleSidebar) {
                self.queue.push(A::ToggleSidebar);
            }
            if keymap.consume(ctx, commands::CommandId::ViewToggleOutline) {
                self.queue.push(A::ToggleSidecar);
            }
            if keymap.consume(ctx, commands::CommandId::ToggleComments) {
                self.queue.push(A::ToggleComments);
            }
            let on_commentable_doc = !self.sidebar_focused
                && self.session.ready().is_some_and(|r| {
                    r.workspace.current_tab_markdown().is_some()
                        || r.workspace.current_tab_thread().is_some()
                });
            if on_commentable_doc && keymap.consume(ctx, commands::CommandId::AddComment) {
                self.queue.push(A::AddComment);
            }
            if keymap.consume(ctx, commands::CommandId::FolderOpenParent) {
                self.queue.push(A::OpenParentFolder);
            }
            if keymap.consume(ctx, commands::CommandId::AppSaveAll) {
                self.queue.push(A::SaveAll);
            }
            if keymap.consume(ctx, commands::CommandId::NavSearch) {
                self.queue.push(A::OpenSearch(Some(SearchType::Path)));
            }
            if keymap.consume(ctx, commands::CommandId::NavRecents) {
                self.queue.push(A::OpenWorkspaceView(action::WorkspaceSmartView::Recents));
            }
            if keymap.consume(ctx, commands::CommandId::NavShared) {
                self.queue.push(A::OpenWorkspaceView(action::WorkspaceSmartView::Shared));
            }
            if keymap.consume(ctx, commands::CommandId::NavArchive) {
                self.queue.push(A::OpenWorkspaceView(action::WorkspaceSmartView::Archive));
            }
            if keymap.consume(ctx, commands::CommandId::NavBack) {
                self.queue.push(A::NavBack);
            }
            if keymap.consume(ctx, commands::CommandId::NavForward) {
                self.queue.push(A::NavForward);
            }
            if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1)) {
                self.queue.push(A::NavBack);
            }
            if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2)) {
                self.queue.push(A::NavForward);
            }

            // Active file/folder target: sidebar selection when sidebar has focus
            // (with `cursor` placed first for deterministic primary actions),
            // otherwise the active file or non-root folder tab.
            let active_targets: Vec<Uuid> = self
                .session
                .ready()
                .map(|r| {
                    let root_id = r.workspace.files.read().unwrap().root().id;
                    if self.sidebar_focused {
                        let mut sel = Vec::new();
                        if let Some(c) = r.cursor {
                            if c != root_id && r.selected.contains(&c) {
                                sel.push(c);
                            }
                        }
                        for &id in &r.nav_order {
                            if id != root_id && r.selected.contains(&id) && !sel.contains(&id) {
                                sel.push(id);
                            }
                        }
                        for &id in &r.selected {
                            if id != root_id && !sel.contains(&id) {
                                sel.push(id);
                            }
                        }
                        if !sel.is_empty() {
                            return sel;
                        }
                    }
                    if let Some(id) = r.active_tree_target_id() {
                        if id != root_id {
                            return vec![id];
                        }
                    }
                    Vec::new()
                })
                .unwrap_or_default();

            let sb_focus_id = Self::sidebar_focus_id();
            let focused_id = ctx.memory(|m| m.focused());
            let text_editing = focused_id.is_some_and(|id| id != sb_focus_id)
                || (focused_id != Some(sb_focus_id) && ctx.egui_wants_keyboard_input());

            if !active_targets.is_empty() {
                let primary = active_targets[0];
                if keymap.consume(ctx, commands::CommandId::FilePin) {
                    self.queue.push(A::TogglePin(primary));
                }
                if keymap.consume(ctx, commands::CommandId::FileMove) {
                    self.queue.push(A::OpenMove(active_targets.clone()));
                }
                if keymap.consume(ctx, commands::CommandId::FileCopyLink) {
                    self.queue.push(A::CopyLink(workspace_rs::tab::Place::new(
                        workspace_rs::tab::Destination::File(primary),
                    )));
                }
                if keymap.consume(ctx, commands::CommandId::FileRename) {
                    self.queue.push(A::OpenRename(primary));
                }
                if keymap.consume(ctx, commands::CommandId::FileDelete) {
                    self.queue.push(A::OpenDelete(active_targets.clone()));
                } else {
                    // D1: Bare Backspace/Delete archives only when a file/folder selection has
                    // focus and no text input owns keyboard focus; if the user rebound Archive
                    // to a modified chord (cmd/alt), honor it globally on the active file too.
                    let archive_has_mod = keymap
                        .chord(commands::CommandId::FileArchive)
                        .is_some_and(|c| c.cmd || c.alt);
                    if archive_has_mod {
                        if keymap.consume(ctx, commands::CommandId::FileArchive) {
                            self.queue.push(A::ArchiveFiles(active_targets.clone()));
                        }
                    } else if self.sidebar_focused && !text_editing {
                        if keymap.consume(ctx, commands::CommandId::FileArchive)
                            || ctx.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                                    || i.consume_key(CMD, egui::Key::Backspace)
                            })
                        {
                            self.queue.push(A::ArchiveFiles(active_targets.clone()));
                        }
                    }
                }
            }

            if self.sidebar_focused
                && (self.sidebar_open || self.sidebar_hover.expanded)
                && !any_overlay_open
                && !text_editing
                && !egui::DragAndDrop::has_payload_of_type::<
                    crate::components::domain::tree::DragIds,
                >(ctx)
            {
                self.process_sidebar_tree_keys(ctx);
            }
        }

        if let Some(modal) = &self.modal {
            // Backup key sheet: Tab and Shift+Tab toggle between QR code and 24 words.
            if let Modal::BackupKey(s) = modal {
                if !egui::Popup::is_any_open(ctx)
                    && (ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
                        || ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab)))
                {
                    let next = match s.tab {
                        action::BackupKeyTab::Qr => action::BackupKeyTab::Phrase,
                        action::BackupKeyTab::Phrase => action::BackupKeyTab::Qr,
                    };
                    self.queue.push(A::BackupKeySetTab(next));
                }
            }

            // Share: ⏎ stages the field token; ⌘⏎ / Ctrl+⏎ commits Share (only while invite
            // form is open so audit-only mode buttons still receive Enter cleanly).
            // Move / AcceptShare: handled directly inside the M1 fuzzy destination palette.
            // Delete: requires ⌘⏎ / Ctrl+⏎ to match its shortcut badge and prevent accidental
            // permanent deletion when the user only wants Archive.
            // Settings: only consumes Enter when a confirm subpanel is open and shortcut capture
            // is idle, so inputs/buttons/rebinders inside Settings receive Enter normally.
            if let Modal::Share { id, query, staged, .. } = modal {
                if sheet_share::is_invite_open(self, ctx, *id, query, staged.is_empty()) {
                    let cmd_enter = ctx.input_mut(|i| i.consume_key(CMD, egui::Key::Enter));
                    let plain_enter =
                        ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                    if cmd_enter {
                        self.queue.push(A::ShareInvite);
                    } else if plain_enter {
                        self.queue.push(A::ShareStageField);
                    }
                }
            } else if matches!(modal, Modal::Move { .. } | Modal::AcceptShare { .. }) {
                // M1 palette owns Up / Down / Tab / Enter for both folder rows and "+ New folder".
            } else if matches!(modal, Modal::Delete { .. }) {
                if ctx.input_mut(|i| i.consume_key(CMD, egui::Key::Enter)) {
                    self.queue.push(A::ConfirmDelete);
                }
            } else if let Modal::Settings { .. } = modal {
                if !settings::shortcuts_capturing(ctx) {
                    let confirm_action = match &self.account_panel {
                        AccountPanel::Logout { .. } => Some(A::ConfirmLogout),
                        AccountPanel::DeleteAccount { .. } => Some(A::ConfirmDeleteAccount),
                        AccountPanel::CancelSub => Some(A::ConfirmCancelSub),
                        AccountPanel::Upgrade { stage: action::UpgradeStage::Choose, .. } => {
                            Some(A::UpgradeCheckout)
                        }
                        AccountPanel::Upgrade { stage: action::UpgradeStage::Done, .. } => {
                            Some(A::UpgradeDone)
                        }
                        _ => None,
                    };
                    if let Some(act) = confirm_action {
                        let commit = ctx.input_mut(|i| {
                            i.consume_key(CMD, egui::Key::Enter)
                                || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        });
                        if commit {
                            self.queue.push(act);
                        }
                    }
                }
            } else {
                // Other primaries: ⏎ or ⌘⏎ only when the sheet's primary action is ready.
                let ready_action = match modal {
                    Modal::Create { picking: true, .. } => None,
                    Modal::Create { .. } => Some(A::ConfirmCreate),
                    Modal::Rename { id, name, ext } => {
                        let live = apply::rename_live_status(self, *id, name, ext.as_deref());
                        live.can_commit.then_some(A::ConfirmRename)
                    }
                    Modal::DeclineShare { id, .. } => Some(A::ConfirmDeclineShare(*id)),
                    Modal::ImportParent { plan: Some(plan), planning: None, .. }
                        if plan.writes() > 0 && plan.over_cap().is_none() =>
                    {
                        Some(A::ConfirmImportParent)
                    }
                    Modal::ImportParent { .. } => None,
                    Modal::BackupKey(s) if s.can_complete() => Some(A::BackupKeyComplete),
                    Modal::BackupKey(_) => None,
                    Modal::Delete { .. }
                    | Modal::Move { .. }
                    | Modal::AcceptShare { .. }
                    | Modal::Settings { .. }
                    | Modal::Share { .. } => None,
                };
                if let Some(act) = ready_action {
                    let commit = ctx.input_mut(|i| {
                        i.consume_key(CMD, egui::Key::Enter)
                            || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    });
                    if commit {
                        self.queue.push(act);
                    }
                }
            }
        }
    }

    /// Keyboard navigation for the focused sidebar Files tree:
    /// - `↑` / `↓` (+ `Shift` for range select): move selection through `'Home'` and visible rows
    /// - `←`: collapse expanded folder, or jump to parent (including `'Home'`)
    /// - `→`: expand collapsed folder, or step into its first visible child
    /// - `Enter` / `⌘Enter`: open selected item(s) and relax sidebar focus to the workspace
    /// - `Esc`: collapse multi-select to cursor, or relax sidebar focus
    fn process_sidebar_tree_keys(&mut self, ctx: &egui::Context) {
        const CMD: egui::Modifiers = egui::Modifiers::COMMAND;
        const SHIFT: egui::Modifiers = egui::Modifiers::SHIFT;
        const NONE: egui::Modifiers = egui::Modifiers::NONE;

        let shift_down = ctx.input_mut(|i| i.consume_key(SHIFT, egui::Key::ArrowDown));
        let shift_up = ctx.input_mut(|i| i.consume_key(SHIFT, egui::Key::ArrowUp));
        let plain_down =
            !shift_down && ctx.input_mut(|i| i.consume_key(NONE, egui::Key::ArrowDown));
        let plain_up = !shift_up && ctx.input_mut(|i| i.consume_key(NONE, egui::Key::ArrowUp));
        let arrow_left = ctx.input_mut(|i| i.consume_key(NONE, egui::Key::ArrowLeft));
        let arrow_right = ctx.input_mut(|i| i.consume_key(NONE, egui::Key::ArrowRight));
        let cmd_enter = ctx.input_mut(|i| i.consume_key(CMD, egui::Key::Enter));
        let plain_enter = !cmd_enter && ctx.input_mut(|i| i.consume_key(NONE, egui::Key::Enter));
        let escape = ctx.input_mut(|i| i.consume_key(NONE, egui::Key::Escape));

        if !(shift_down
            || shift_up
            || plain_down
            || plain_up
            || arrow_left
            || arrow_right
            || cmd_enter
            || plain_enter
            || escape)
        {
            return;
        }

        let Some(r) = self.session.ready_mut() else {
            return;
        };
        let root_id = r.workspace.files.read().unwrap().root().id;

        if escape {
            if r.selected.len() > 1 {
                if let Some(c) = r.cursor.or_else(|| r.selected.iter().next().copied()) {
                    r.select_only(c);
                }
            } else {
                self.blur_sidebar(ctx);
            }
            return;
        }

        if plain_down || plain_up || shift_down || shift_up {
            let extend = shift_down || shift_up;
            let down = plain_down || shift_down;
            let min_extend_idx = usize::from(r.nav_order.first() == Some(&root_id));
            let next: Option<Uuid> = if r.nav_order.is_empty() {
                (!extend).then_some(root_id)
            } else if let Some(cur) = r.cursor {
                if let Some(idx) = r.nav_order.iter().position(|&id| id == cur) {
                    if down {
                        r.nav_order.get(idx + 1).copied().or(Some(cur))
                    } else if idx > 0 {
                        let prev = idx - 1;
                        if extend && prev < min_extend_idx {
                            Some(cur)
                        } else {
                            r.nav_order.get(prev).copied()
                        }
                    } else {
                        Some(cur)
                    }
                } else if down {
                    r.nav_order.first().copied()
                } else {
                    r.nav_order.last().copied()
                }
            } else if down {
                r.nav_order.first().copied().or(Some(root_id))
            } else {
                r.nav_order.last().copied().or(Some(root_id))
            };

            if let Some(target) = next {
                if extend && target != root_id {
                    if r.anchor == Some(root_id) {
                        r.anchor = r.cursor.filter(|&c| c != root_id).or(Some(target));
                    }
                    r.select_range_to(target);
                } else {
                    r.select_only(target);
                }
                reveal_and_scroll(r, target);
            }
            return;
        }

        if arrow_left {
            let Some(cur) = r.cursor else {
                return;
            };
            let (is_folder, parent_id) = {
                let files = r.workspace.files.read().unwrap();
                match files.get_by_id(cur) {
                    Some(f) => (f.is_folder(), (f.parent != f.id).then_some(f.parent)),
                    None => return,
                }
            };
            if is_folder && r.expanded.contains(&cur) {
                r.expanded.remove(&cur);
            } else if let Some(parent) = parent_id {
                r.select_only(parent);
                reveal_and_scroll(r, parent);
            }
            return;
        }

        if arrow_right {
            let Some(cur) = r.cursor else {
                return;
            };
            let is_folder = {
                let files = r.workspace.files.read().unwrap();
                files.get_by_id(cur).is_some_and(|f| f.is_folder())
            };
            if !is_folder {
                return;
            }
            if !r.expanded.contains(&cur) {
                r.expanded.insert(cur);
            } else if let Some(idx) = r.nav_order.iter().position(|&id| id == cur) {
                if let Some(&child_id) = r.nav_order.get(idx + 1) {
                    let is_child = {
                        let files = r.workspace.files.read().unwrap();
                        files
                            .get_by_id(child_id)
                            .is_some_and(|f| f.parent == cur && f.id != cur)
                    };
                    if is_child {
                        r.select_only(child_id);
                        reveal_and_scroll(r, child_id);
                    }
                }
            }
            return;
        }

        if plain_enter || cmd_enter {
            let new_tab = cmd_enter;
            let Some(cur) = r.cursor else {
                return;
            };
            if cur == root_id {
                self.blur_sidebar(ctx);
                self.queue.push(if new_tab {
                    A::OpenFolderNewTab(root_id)
                } else {
                    A::OpenFolder(root_id)
                });
                return;
            }
            let selected_non_root: Vec<Uuid> = r
                .nav_order
                .iter()
                .copied()
                .filter(|id| *id != root_id && r.selected.contains(id))
                .collect();
            if selected_non_root.len() > 1 {
                self.blur_sidebar(ctx);
                self.queue.push(A::OpenDocuments { ids: selected_non_root, new_tab });
                return;
            }
            let is_folder = {
                let files = r.workspace.files.read().unwrap();
                files.get_by_id(cur).is_some_and(|f| f.is_folder())
            };
            self.blur_sidebar(ctx);
            if is_folder {
                self.queue.push(if new_tab {
                    A::OpenFolderNewTab(cur)
                } else {
                    A::OpenFolder(cur)
                });
            } else {
                self.queue.push(if new_tab {
                    A::OpenFileNewTab(cur)
                } else {
                    A::OpenFile(cur)
                });
            }
        }
    }

    fn resolve_hovered_sidebar_folder(
        &self, ctx: &egui::Context, files: &workspace_rs::file_cache::FileCache, ready: &ReadyState,
        root_id: Uuid, _sb_rect: egui::Rect, pos: egui::Pos2,
    ) -> Option<(Uuid, String, egui::Rect)> {
        use crate::components::ds::{
            DesktopDs,
            kit::sticky::{RowGeom, StickyFlatRow, sticky_layout},
        };

        let (view_rect, offset, content_pad) = ctx.data(|d| {
            d.get_temp::<(egui::Rect, f32, f32)>(egui::Id::unique("shell_tree_viewport_info"))
        })?;
        if !view_rect.contains(pos) || ready.nav_order.is_empty() {
            return None;
        }

        let ds = DesktopDs::resolve(ctx);
        let row_h = ds.file.density.single_height();
        let row_gap = ds.file.row_gap.pts();
        let row_left = view_rect.left() + content_pad;
        let row_w = (view_rect.width() - 2.0 * content_pad).max(1.0);

        let geom = RowGeom::uniform_with_gap(ready.nav_order.len(), row_h, row_gap);
        let depth_of = |mut id: Uuid| -> usize {
            if id == root_id {
                return 0;
            }
            let mut depth = 0usize;
            while let Some(f) = files.get_by_id(id) {
                if f.parent == f.id {
                    break;
                }
                depth += 1;
                if f.parent == root_id {
                    break;
                }
                id = f.parent;
                if depth > 64 {
                    break;
                }
            }
            depth
        };
        let sticky_rows: Vec<StickyFlatRow> = ready
            .nav_order
            .iter()
            .enumerate()
            .map(|(i, &id)| StickyFlatRow {
                id: i as u32,
                depth: depth_of(id),
                is_folder: files.get_by_id(id).is_some_and(|f| f.is_folder()),
            })
            .collect();
        let sticky =
            sticky_layout(&sticky_rows, &geom, offset, view_rect.height(), ds.file.sticky_folders);

        let content_top = view_rect.top() - offset;
        let row_rect_for_index = |idx: usize| -> egui::Rect {
            let top = content_top + geom.top(idx);
            egui::Rect::from_min_size(
                egui::pos2(row_left, top),
                egui::vec2(row_w, geom.height(idx)),
            )
            .intersect(view_rect)
        };

        // Sticky folder headers paint on top of in-flow rows; check them first.
        let mut hit: Option<(Uuid, egui::Rect)> = None;
        for s in sticky.iter().rev() {
            let sr = egui::Rect::from_min_size(
                egui::pos2(row_left, view_rect.top() + s.vy),
                egui::vec2(row_w, s.h),
            )
            .intersect(view_rect);
            if sr.contains(pos) {
                if let Some(&id) = ready.nav_order.get(s.row.id as usize) {
                    hit = Some((id, sr));
                    break;
                }
            }
        }
        if hit.is_none() {
            let content_y = pos.y - content_top;
            if let Some(idx) = geom.index_at_y(content_y) {
                let rr = row_rect_for_index(idx);
                if rr.contains(pos) {
                    if let Some(&id) = ready.nav_order.get(idx) {
                        hit = Some((id, rr));
                    }
                }
            }
        }

        let (hit_id, hit_rect) = hit?;
        let file = files.get_by_id(hit_id)?;
        if file.is_folder() {
            let name = if file.id == root_id { "Home".to_string() } else { file.name.clone() };
            return Some((file.id, name, hit_rect));
        }

        // Hovering a file row resolves to its parent folder and highlights that parent row if visible.
        let parent_id = file.parent;
        let parent_name = if parent_id == root_id {
            "Home".to_string()
        } else {
            files
                .get_by_id(parent_id)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "Home".to_string())
        };
        let parent_rect = sticky
            .iter()
            .find_map(|s| {
                let id = *ready.nav_order.get(s.row.id as usize)?;
                (id == parent_id).then(|| {
                    egui::Rect::from_min_size(
                        egui::pos2(row_left, view_rect.top() + s.vy),
                        egui::vec2(row_w, s.h),
                    )
                    .intersect(view_rect)
                })
            })
            .or_else(|| {
                let idx = ready.nav_order.iter().position(|&id| id == parent_id)?;
                let rr = row_rect_for_index(idx);
                (rr.height() > 2.0).then_some(rr)
            })
            .unwrap_or(hit_rect);
        Some((parent_id, parent_name, parent_rect))
    }

    pub(crate) fn resolve_os_drop_target(
        &self, ctx: &egui::Context,
    ) -> Option<(attachments::OsDropTarget, attachments::OsDropVisual)> {
        let ready = self.session.ready()?;
        let files = ready.workspace.files.read().unwrap();
        let root_id = files.root().id;

        let default_folder_id = ready
            .cursor
            .and_then(|id| {
                let f = files.get_by_id(id)?;
                Some(if f.is_folder() { f.id } else { f.parent })
            })
            .unwrap_or(root_id);
        let default_folder_name = if default_folder_id == root_id {
            "Home".to_string()
        } else {
            files
                .get_by_id(default_folder_id)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "Home".to_string())
        };

        let doc_canvas = self.last_doc_canvas_rect.and_then(|(doc_id, rect)| {
            let f = files.get_by_id(doc_id)?;
            if !f.is_document() {
                return None;
            }
            let label = crate::components::display_file_name(&f.name).to_string();
            Some((doc_id, label, rect))
        });

        let folder_canvas = self.last_folder_canvas_rect.map(|(fid, rect)| {
            let label = if fid == root_id {
                "Home".to_string()
            } else {
                files
                    .get_by_id(fid)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| "Home".to_string())
            };
            (fid, label, rect)
        });

        let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.latest_pos()));
        let hovered_sidebar_folder = pointer_pos.and_then(|pos| {
            self.last_sidebar_rect
                .filter(|sb| sb.contains(pos))
                .and_then(|sb| {
                    self.resolve_hovered_sidebar_folder(ctx, &files, ready, root_id, sb, pos)
                })
        });

        attachments::classify_os_drop_target(
            pointer_pos,
            self.last_sidebar_rect,
            hovered_sidebar_folder,
            doc_canvas,
            folder_canvas,
            (default_folder_id, default_folder_name),
        )
    }

    fn process_drops(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        let paths: Vec<_> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
        if paths.is_empty() {
            return;
        }
        let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.latest_pos()));
        match self.resolve_os_drop_target(ctx) {
            Some((attachments::OsDropTarget::AttachToDoc { doc_id, .. }, _)) => {
                self.queue
                    .push(A::AttachPaths { doc_id, paths, insert_link: true });
            }
            Some((attachments::OsDropTarget::ImportToFolder { folder_id, .. }, _)) => {
                self.queue.push(A::ImportPaths { paths, parent: folder_id });
            }
            None if pointer_pos.is_none() => {
                self.queue.push(A::OpenImportParent { paths });
            }
            None => {}
        }
    }
}

/// Expand ancestors so `id` is reachable in the Files tree.
pub(crate) fn reveal_in_tree(r: &mut ReadyState, id: Uuid) {
    let files = r.workspace.files.read().unwrap();
    let mut cur = files.get_by_id(id).map(|f| f.parent);
    while let Some(p) = cur {
        r.expanded.insert(p);
        cur = files
            .get_by_id(p)
            .and_then(|f| if f.parent == f.id { None } else { Some(f.parent) });
    }
}

/// Expand ancestors and scroll the Files tree just enough to show `id`.
pub(crate) fn reveal_and_scroll(r: &mut ReadyState, id: Uuid) {
    reveal_in_tree(r, id);
    r.request_tree_scroll(id);
}

/// True if `file` itself is explicitly archived in metadata or local fallback.
pub(crate) fn is_explicitly_archived_in(
    file: &lb::model::file::File, local_archived: &std::collections::BTreeSet<Uuid>,
) -> bool {
    file.is_archived || local_archived.contains(&file.id)
}

/// Nearest strict ancestor of `id` that is explicitly archived, if any.
pub(crate) fn archived_ancestor_in(
    files: &impl workspace_rs::file_cache::FilesExt,
    local_archived: &std::collections::BTreeSet<Uuid>, id: Uuid,
) -> Option<Uuid> {
    let mut cur = files
        .get_by_id(id)
        .and_then(|f| if f.parent == f.id { None } else { Some(f.parent) });
    for _ in 0..64 {
        let Some(anc_id) = cur else { break };
        let Some(anc) = files.get_by_id(anc_id) else { break };
        if !anc.is_root() && is_explicitly_archived_in(anc, local_archived) {
            return Some(anc.id);
        }
        cur = if anc.is_root() || anc.parent == anc.id { None } else { Some(anc.parent) };
    }
    None
}

/// True if `id` itself OR any strict ancestor folder is archived.
pub(crate) fn is_effectively_archived_in(
    files: &impl workspace_rs::file_cache::FilesExt,
    local_archived: &std::collections::BTreeSet<Uuid>, id: Uuid,
) -> bool {
    files
        .get_by_id(id)
        .is_some_and(|f| !f.is_root() && is_explicitly_archived_in(f, local_archived))
        || archived_ancestor_in(files, local_archived, id).is_some()
}

/// Top-level archived root IDs (excluding root and items nested beneath another archived folder).
pub(crate) fn top_level_archived_ids_in(
    files: &impl workspace_rs::file_cache::FilesExt,
    local_archived: &std::collections::BTreeSet<Uuid>,
) -> Vec<Uuid> {
    files
        .iter_files()
        .filter(|f| {
            !f.is_root()
                && is_explicitly_archived_in(f, local_archived)
                && archived_ancestor_in(files, local_archived, f.id).is_none()
        })
        .map(|f| f.id)
        .collect()
}

/// Boot / sign-in wait: same elevated plate language as onboard sheets.
fn boot_screen(ctx: &egui::Context, t: &Theme, msg: &str, spinner: bool) {
    // Canvas under the plate (onboard sits on dimmed product chrome; here the
    // whole window is the canvas until we have a session).
    ctx.root_ui(|ui| {
        CentralPanel::default()
            .frame(Frame::new().fill(t.neutral_bg_secondary()))
            .show(ui, |_| {});
    });

    Area::new(Id::unique("shell_boot_plate"))
        .order(Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            // Match onboard form width so the plate doesn’t jump at sign-in.
            sheet_panel_fit(ui, t, 380.0, |ui| {
                ui.label(
                    TypeRole::Title
                        .rich("Lockbook")
                        .strong()
                        .color(t.neutral_fg()),
                );
                ui.add(Spacer::new(Space::Md));
                if spinner {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add(Spacer::new(Space::Sm));
                        ui.label(TypeRole::Body.rich(msg).color(t.neutral_fg_secondary()));
                    });
                } else {
                    ui.label(TypeRole::Body.rich(msg).color(t.neutral_fg_secondary()));
                }
            });
        });
}

/// macOS NSWindow chrome helpers (titlebar drag vs interactive tabs).
#[cfg(target_os = "macos")]
pub mod macos_window;

#[cfg(test)]
pub(crate) mod test_harness {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use egui::{Context, Event, FontDefinitions, Id, Key, Modifiers, Pos2, RawInput, Rect, vec2};
    use lb::Uuid;
    use lb::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
    use lb::model::core_config::{ClientType, Config};
    use lb::model::file_metadata::FileType;
    use lb::model::wire::WireFormat;
    use workspace_rs::file_cache::FileCache;

    use crate::design_lab::kit::elements;
    use crate::shell::ShellApp;
    use crate::shell::session::{Ready, Session};

    #[allow(dead_code)]
    pub struct SampleVault {
        pub root_id: Uuid,
        pub projects_id: Uuid,
        pub sub_id: Uuid,
        pub journal_id: Uuid,
        pub spec_id: Uuid,
        pub deep_id: Uuid,
        pub log_id: Uuid,
        pub alpha_id: Uuid,
        pub beta_id: Uuid,
    }

    pub struct HeadlessShell {
        pub ctx: Context,
        pub app: ShellApp,
        pub vault: SampleVault,
        time: f64,
    }

    impl HeadlessShell {
        pub fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
            let addr = listener.local_addr().unwrap();
            let stub = thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let resp_bytes = WireFormat::CLIENT_DEFAULT
                        .serialize(&Ok::<NewAccountResponse, ErrorWrapper<NewAccountError>>(
                            NewAccountResponse { last_synced: 1 },
                        ))
                        .unwrap();
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&resp_bytes);
                    let _ = stream.flush();
                }
            });

            let cfg = Config {
                logs: false,
                stdout_logs: false,
                colored_logs: false,
                background_work: false,
                client_name: "desktop-headless-test".into(),
                build_info: None,
                client_type: ClientType::Unknown,
                ..Default::default()
            };
            let net =
                lb::io::network::Network { client_type: cfg.client_type, ..Default::default() };
            let core = lb::blocking::Lb::in_memory(cfg, net).expect("in-memory lb");
            core.create_account("tester", &format!("http://{addr}"), false)
                .expect("create local test account");
            let _ = stub.join();

            let root_id = core.get_root().unwrap().id;
            let projects = core.create_file("Projects", &root_id, FileType::Folder).unwrap();
            let sub = core.create_file("Sub", &projects.id, FileType::Folder).unwrap();
            let journal = core.create_file("Journal", &root_id, FileType::Folder).unwrap();

            let spec = core.create_file("Spec.md", &projects.id, FileType::Document).unwrap();
            core.write_document(spec.id, b"# Spec\n\nDetailed design notes.").unwrap();
            let deep = core.create_file("Deep.md", &sub.id, FileType::Document).unwrap();
            core.write_document(deep.id, b"# Deep\n\nNested document.").unwrap();
            let log = core.create_file("Log.md", &journal.id, FileType::Document).unwrap();
            core.write_document(log.id, b"# Log\n\nDaily entry.").unwrap();
            let alpha = core.create_file("Alpha.md", &root_id, FileType::Document).unwrap();
            core.write_document(alpha.id, b"# Alpha\n\nFirst top-level note.").unwrap();
            let beta = core.create_file("Beta.md", &root_id, FileType::Document).unwrap();
            core.write_document(beta.id, b"# Beta\n\nSecond top-level note.").unwrap();

            let ctx = Context::default();
            let mut fonts = FontDefinitions::default();
            workspace_rs::register_fonts(&mut fonts);
            elements::register_phosphor_weights(&mut fonts);
            ctx.set_fonts(fonts);
            ctx.data_mut(|d| d.insert_temp(Id::unique("design_fonts_installed"), ()));
            let _font_system = workspace_rs::register_font_system(&ctx);

            let files = FileCache::new(&core).expect("init file cache");
            files.notes.set_ready();
            let ready = Ready::new(core, files, &ctx, None);
            let mut app = ShellApp::default();
            app.settings.zen_mode = false;
            app.sidebar_open = true;
            app.session = Session::Ready(Box::new(ready));

            let mut harness = Self {
                ctx,
                app,
                vault: SampleVault {
                    root_id,
                    projects_id: projects.id,
                    sub_id: sub.id,
                    journal_id: journal.id,
                    spec_id: spec.id,
                    deep_id: deep.id,
                    log_id: log.id,
                    alpha_id: alpha.id,
                    beta_id: beta.id,
                },
                time: 0.0,
            };
            // Warm two frames so sidebar layout & `nav_order` settle.
            harness.step(vec![]);
            harness.step(vec![]);
            harness
        }

        pub fn step(&mut self, events: Vec<Event>) {
            self.time += 1.0 / 60.0;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
                time: Some(self.time),
                focused: true,
                events,
                ..Default::default()
            };
            self.ctx
                .run_pass(input, |ctx| self.app.ui(ctx))
                .textures_delta
                .clear();
        }

        pub fn press_key(&mut self, key: Key, modifiers: Modifiers) {
            self.step(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]);
            self.step(vec![]);
        }

        pub fn type_text(&mut self, text: &str) {
            self.step(vec![Event::Text(text.to_owned())]);
            self.step(vec![]);
        }

        pub fn ready(&self) -> &Ready {
            self.app.session.ready().expect("ready session")
        }

        pub fn ready_mut(&mut self) -> &mut Ready {
            self.app.session.ready_mut().expect("ready session")
        }
    }

    #[test]
    fn os_drop_over_sidebar_resolves_actual_hovered_folder_and_skips_archive() {
        let mut h = HeadlessShell::new();
        let root_id = h.vault.root_id;
        let projects_id = h.vault.projects_id;
        let journal_id = h.vault.journal_id;
        let spec_id = h.vault.spec_id;
        let alpha_id = h.vault.alpha_id;

        // Expand `Projects` and select it as cursor so default folder != Journal/Home.
        h.ready_mut().expanded.insert(projects_id);
        h.ready_mut().select_only(projects_id);
        h.step(vec![]);
        h.step(vec![]);

        let home_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::unique(("shell_tree_row_rect", root_id))))
            .expect("Home row rect recorded inside tree");
        let journal_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::unique(("shell_tree_row_rect", journal_id))))
            .expect("Journal row rect recorded");
        let spec_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::unique(("shell_tree_row_rect", spec_id))))
            .expect("Spec.md row rect recorded");
        let alpha_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::unique(("shell_tree_row_rect", alpha_id))))
            .expect("Alpha.md row rect recorded");

        // Hover over `'Home'` row directly -> resolves to root (`"Home"`).
        h.step(vec![Event::PointerMoved(home_rect.center())]);
        let (target, visual) = h
            .app
            .resolve_os_drop_target(&h.ctx)
            .expect("hovered Home row drop target");
        assert_eq!(
            target,
            super::attachments::OsDropTarget::ImportToFolder {
                folder_id: root_id,
                folder_name: "Home".into(),
            }
        );
        assert!(visual.is_row_highlight);
        assert!(visual.highlight_rect.contains(home_rect.center()));

        // Hover over top-level `Alpha.md` -> resolves to parent `'Home'`.
        h.step(vec![Event::PointerMoved(alpha_rect.center())]);
        let (target, visual) = h
            .app
            .resolve_os_drop_target(&h.ctx)
            .expect("hovered Alpha.md parent drop target");
        assert_eq!(
            target,
            super::attachments::OsDropTarget::ImportToFolder {
                folder_id: root_id,
                folder_name: "Home".into(),
            }
        );
        assert!(visual.is_row_highlight);

        // Hover over `Journal` in sidebar -> must resolve to `Journal` (NOT cursor `Projects`),
        // with exact row highlight and bottom-anchored pill (`M11`).
        h.step(vec![Event::PointerMoved(journal_rect.center())]);
        let (target, visual) = h
            .app
            .resolve_os_drop_target(&h.ctx)
            .expect("hovered Journal row drop target");
        assert_eq!(
            target,
            super::attachments::OsDropTarget::ImportToFolder {
                folder_id: journal_id,
                folder_name: "Journal".into(),
            }
        );
        assert!(visual.is_row_highlight);
        assert!(visual.pill_at_bottom);
        assert!(visual.highlight_rect.contains(journal_rect.center()));

        // Hover over `Spec.md` (inside `Projects`) -> resolves to parent `Projects`.
        h.step(vec![Event::PointerMoved(spec_rect.center())]);
        let (target, visual) = h
            .app
            .resolve_os_drop_target(&h.ctx)
            .expect("hovered Spec.md parent drop target");
        assert_eq!(
            target,
            super::attachments::OsDropTarget::ImportToFolder {
                folder_id: projects_id,
                folder_name: "Projects".into(),
            }
        );
        assert!(visual.is_row_highlight);

        // Open Archive smart view and hover over its canvas -> no drop target (`L18`).
        h.app.push(super::action::Action::OpenWorkspaceView(
            super::action::WorkspaceSmartView::Archive,
        ));
        h.step(vec![]);
        h.step(vec![Event::PointerMoved(egui::pos2(700.0, 400.0))]);
        assert!(
            h.app.resolve_os_drop_target(&h.ctx).is_none(),
            "Archive view must not advertise a full-window drop target"
        );
    }

    #[test]
    fn settings_modal_disables_background_without_turning_sticky_plates_transparent() {
        let mut h = HeadlessShell::new();
        h.app.push(super::action::Action::OpenSettings);
        h.step(vec![]);
        assert!(matches!(h.app.modal, Some(super::Modal::Settings { .. })));

        // Background root UI must remain disabled (interaction blocked) while keeping
        // opacity at 1.0 so opaque panels and sticky tree plates never go translucent.
        let mut root_enabled = true;
        let mut root_opacity = 0.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
            time: Some(h.time + 1.0 / 60.0),
            focused: true,
            ..Default::default()
        };
        let mut full = h.ctx.run_pass(input, |ctx| {
            h.app.ui(ctx);
            ctx.root_ui(|root| {
                root_enabled = root.is_enabled();
                root_opacity = root.opacity();
            });
        });
        full.textures_delta.clear();
        assert!(!root_enabled, "modal must disable background root interaction");
        assert!(
            (root_opacity - 1.0).abs() < 1e-6,
            "modal must preserve root opacity=1.0 so sticky headers stay opaque (got {root_opacity})"
        );
    }

    #[test]
    fn escape_closes_file_history_when_no_overlay_is_open() {
        let mut h = HeadlessShell::new();
        let spec_id = h.vault.spec_id;

        // Open File History for `Spec.md`.
        h.app.push(super::action::Action::OpenFileHistory {
            id: spec_id,
            from: None,
            to: None,
        });
        h.step(vec![]);
        assert!(matches!(
            h.ready().workspace.current_dest(),
            Some(workspace_rs::tab::Destination::FileHistory { id, .. }) if *id == spec_id
        ));

        // While Command Palette is open, Escape dismisses the palette first without leaving History.
        h.app.command_palette.open = true;
        h.press_key(egui::Key::Escape, egui::Modifiers::NONE);
        assert!(
            matches!(
                h.ready().workspace.current_dest(),
                Some(workspace_rs::tab::Destination::FileHistory { id, .. }) if *id == spec_id
            ),
            "Escape with Command Palette open must not exit File History"
        );
        h.app.command_palette.open = false;

        // With no modal/palette/popup/rename open, Escape exits File History back to the file (`N18`).
        h.press_key(egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(
            h.ready().workspace.current_dest(),
            Some(&workspace_rs::tab::Destination::File(spec_id)),
            "Escape in File History should return the active tab to the document"
        );
    }
}
