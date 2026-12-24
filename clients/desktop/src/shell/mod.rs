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
pub(crate) mod chatgpt;
pub mod commands;
mod editor;
pub mod nudge;
pub mod onboard;
pub mod ops;
pub mod prefs;
pub mod session;
pub mod settings;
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
mod text_helpers;
pub mod titlebar;
pub mod toasts;
pub mod ws_compat;

pub use action::Modal;
pub(crate) use apply::native_file_dialog_open;

// Domain surfaces live in the component library; re-export for shell-local paths.
pub use crate::components::domain::{
    attachments, command_palette, folder_view, footer, object_bar, sync_dots, tabs, tree,
    view_switcher,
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

use crate::components::ds::{self, DesktopDs};
use crate::components::foundation::ui_host::update_focus_modality;
use crate::components::{
    self, Space, Spacer, Theme, ThemeExt, centered_sheet_origin, set_mode_preference,
    set_theme_accent, set_theme_contrast, set_theme_family, set_use_system_accent, sheet_panel_fit,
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

/// Background `export_account_phrase` cache for Settings → Account / BackupKey sheet.
/// Loaded once off-thread on reveal and cleared immediately on exit.
#[derive(Clone, Default)]
pub enum AccountPhraseCache {
    #[default]
    Idle,
    Loading,
    Ready(String),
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

/// Focus zone snapshotted before an overlay (modal, command palette, or inline
/// rename) claims focus so dismissing it restores the exact prior zone immediately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTarget {
    Sidebar,
    FolderSearch,
    Widget(egui::Id),
    Workspace,
}

/// Full-window product shell.
pub struct ShellApp {
    pub session: Session,
    pub sidebar_open: bool,
    /// Active smart view open in the workspace (`Recents` / `Shared`); `None` = tabs.
    pub workspace_view: Option<action::WorkspaceSmartView>,
    /// True when the sidebar/tree was last interacted with (controls AccentTint vs NeutralWash).
    pub sidebar_focused: bool,
    /// Saved focus zone restored when the active modal, command palette, or inline rename closes.
    pub modal_return_focus: Option<FocusTarget>,
    /// Deferred focus restore queued when an overlay closes post-paint (while `root` was disabled)
    /// so the target widget reclaims focus cleanly on the next enabled frame.
    pending_focus_restore: Option<FocusTarget>,
    /// True while draining post-paint widget actions after the main UI pass.
    in_post_paint: bool,
    /// Current docked/sliding sidebar width in logical pts (`0.0` when collapsed).
    pub docked_sidebar_w: f32,
    /// Hover-to-expand state for the collapsed rail / left-edge drawer.
    pub sidebar_hover: sidebar::SidebarHoverState,
    /// Persistent state for the unified Folder / Recents / Shared / Search tab.
    pub folder_view: folder_view::FolderViewState,
    /// Desktop-side live `Presentation::Card` preview cache for Folder Home grid cards.
    pub card_previews: ws_compat::CardPreviewCache,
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
    /// Shared with the account-phrase worker (cleared on panel/sheet exit).
    pub account_phrase: Arc<Mutex<AccountPhraseCache>>,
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
    pub(crate) native_dialog_rx:
        Option<mpsc::Receiver<(apply::NativeDialogResult, workspace_rs::NativeFileDialogGuard)>>,
    /// In-flight PDF export, once its destination is picked.
    pub(crate) pdf_export_rx: Option<mpsc::Receiver<Result<(), String>>>,
    /// In-flight file/folder export worker threads (`finish_export` off UI thread).
    pub(crate) export_workers: Vec<mpsc::Receiver<apply::ExportWorkerResult>>,
    /// In-flight pre-rename backlink snapshot workers (`commit_rename` undo reads off UI thread).
    pub(crate) rename_prepare_workers: Vec<mpsc::Receiver<apply::RenamePrepareResult>>,
    /// In-flight rename-undo backlink restore workers (`undo_last_rename` writes off UI thread).
    pub(crate) rename_undo_workers: Vec<mpsc::Receiver<apply::RenameUndoResult>>,
    /// Full-window onboarding state while signed out (Welcome / Create / Import / Look).
    pub onboard: Option<onboard::OnboardState>,
    /// Cached Markdown preview renderer for the `Choose a look` experiment step.
    pub(crate) onboard_look_label: Option<workspace_rs::tab::markdown_editor::MdEdit>,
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
    pub(crate) chatgpt: chatgpt::ChatGptState,
    pub(crate) storage: settings_storage::StorageView,
    /// Deadline to wipe a copied account secret key from the clipboard (60s after copy).
    pub(crate) clipboard_clear_at: Option<std::time::Instant>,
    /// Off-thread cache for `B3` Info Popover stats (word counts, sizes).
    pub info_stats: object_bar::InfoStatsCache,
    /// Off-thread metadata + thumbnail cache for `AT1` Note Attachments popover.
    pub attachments_cache: attachments::AttachmentsPopoverCache,
    /// In-flight background attachment worker threads (file drops, pastes, picker).
    pub(crate) attach_workers: Vec<mpsc::Receiver<attachments::AttachWorkerResult>>,
    /// In-flight background `.thread` artifact import workers.
    pub(crate) thread_import_workers: Vec<mpsc::Receiver<attachments::ThreadImportWorkerResult>>,
    /// Thread ids currently importing selected local artifacts off-thread.
    pub(crate) importing_thread_artifacts: std::collections::HashSet<Uuid>,
    /// Last rendered open-document canvas rect `(doc_id, rect)` for OS drop disambiguation.
    pub(crate) last_doc_canvas_rect: Option<(Uuid, egui::Rect)>,
    /// Last rendered folder browse tab rect `(folder_id, rect)` for OS drop disambiguation.
    pub(crate) last_folder_canvas_rect: Option<(Uuid, egui::Rect)>,
    /// Last rendered sidebar rect for OS drop disambiguation.
    pub(crate) last_sidebar_rect: Option<egui::Rect>,
    /// Extra bottom clearance for toasts when a bottom dock is visible.
    pub(crate) toast_bottom_clearance: f32,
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
            modal_return_focus: None,
            pending_focus_restore: None,
            in_post_paint: false,
            docked_sidebar_w: 0.0,
            sidebar_hover: sidebar::SidebarHoverState::default(),
            folder_view: folder_view::FolderViewState::default(),
            card_previews: ws_compat::CardPreviewCache::default(),
            command_scopes: commands::CommandScopeStack::default(),
            command_palette: command_palette::CommandPaletteState::default(),
            modal: None,
            settings,
            account_panel: AccountPanel::Closed,
            debug_info_revealed: false,
            debug_info: Arc::new(Mutex::new(DebugInfoCache::Idle)),
            account_qr: Arc::new(Mutex::new(AccountQrCache::Idle)),
            account_phrase: Arc::new(Mutex::new(AccountPhraseCache::Idle)),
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
            export_workers: Vec::new(),
            rename_prepare_workers: Vec::new(),
            rename_undo_workers: Vec::new(),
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
            chatgpt: chatgpt::ChatGptState::default(),
            storage: Default::default(),
            clipboard_clear_at: None,
            info_stats: object_bar::InfoStatsCache::default(),
            attachments_cache: attachments::AttachmentsPopoverCache::default(),
            attach_workers: Vec::new(),
            thread_import_workers: Vec::new(),
            importing_thread_artifacts: std::collections::HashSet::new(),
            last_doc_canvas_rect: None,
            last_folder_canvas_rect: None,
            last_sidebar_rect: None,
            toast_bottom_clearance: 0.0,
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
        apply_account::clear_account_phrase(self);
    }

    /// Dev-gated renderer extras.
    pub fn is_dev(&self) -> bool {
        self.session
            .ready()
            .is_some_and(|r| r.workspace.account.is_dev())
    }

    /// Beta-gated product features (such as creating `.thread` sessions).
    pub fn is_beta(&self) -> bool {
        self.session
            .ready()
            .is_some_and(|r| r.workspace.account.is_beta())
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

    pub fn shut_down_threads(&mut self) {
        self.chatgpt.cancel_active_sign_in();
        if let Some(r) = self.session.ready_mut() {
            r.workspace
                .shut_down_threads(std::time::Duration::from_secs(8));
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        components::install(ctx);
        // Settle font choices and interface fallbacks even while signed out
        // (Workspace::show isn't running during onboarding, so Choose a look
        // needs this to live-preview text font picks and load fallback glyphs).
        workspace_rs::font::poll(ctx);
        // Dev-only spacing overlay chord (`Cmd+Shift+Alt+G`) so `F2` is exclusively Rename.
        if self.is_dev()
            && ctx.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT | egui::Modifiers::ALT,
                    egui::Key::G,
                )
            })
        {
            workspace_rs::style::overlay::toggle(ctx);
        }
        self.apply_theme_once(ctx);

        if matches!(&self.session, Session::Error(s) if s == "not started") {
            self.session = Session::start(ctx);
        }
        self.session.poll(ctx);
        apply_onboard::poll_onboard_worker(self, ctx);
        if let Some(r) = self.session.ready_mut() {
            r.workspace.prefer_in_app_local_files = self.settings.prefer_in_app_local_files;
            let want = if self.settings.composer_send_with_cmd_enter {
                workspace_rs::SendShortcut::CmdEnter
            } else {
                workspace_rs::SendShortcut::Enter
            };
            if r.workspace.composer_send_shortcut() != want {
                r.workspace.set_composer_send_shortcut(want);
            }
        }
        if let Some(r) = self.session.ready() {
            self.nudges.get_or_insert_with(|| nudge::Nudges::load(r));
            chatgpt::ensure_status_loaded(self, ctx);
        }
        apply::poll_native_dialog(self, ctx);
        apply::poll_attach_workers(self, ctx);
        apply::poll_thread_import_workers(self, ctx);
        apply::poll_export_workers(self);
        apply::poll_rename_workers(self, ctx);
        apply::poll_pdf_export(self);
        apply::poll_incoming_link(self, ctx);
        apply::poll_upgrade(self, ctx);
        chatgpt::poll(self, ctx);
        if let Session::Ready(r) = &self.session {
            if self.lb_rx.is_none() {
                self.lb_rx = Some(r.workspace.core.subscribe());
            }
        }
        self.drain_events();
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

        // Close window: finalize any pending deferred deletes and save workspace tabs cleanly.
        if ctx.input(|i| i.viewport().close_requested()) {
            for a in self.toasts.drain_pending_expirations() {
                apply::apply(self, ctx, a);
            }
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

        // Phase 1 (same-frame apply): apply all pre-paint actions (host pushes,
        // keyboard shortcuts, drops, import events, async pollers) BEFORE painting
        // modals, sidebar, editor, and command palette so state transitions render
        // on Frame 1 with zero 1-frame lag.
        self.in_post_paint = false;
        let pre_paint = std::mem::take(&mut self.queue);
        for a in pre_paint {
            apply::apply(self, ctx, a);
        }
        if self.modal.is_none() && !self.command_palette.open && !self.inline_rename_active() {
            if let Some(target) = self.pending_focus_restore.take() {
                self.apply_focus_target(ctx, target);
            }
        }

        let t = ctx.get_lb_theme();
        let ds = DesktopDs::resolve(ctx);
        let mut queue: Vec<A> = Vec::new();

        match &self.session {
            Session::Loading { kind: session::LoadKind::Cold, .. } => {
                // Opening local account — empty chrome, no plate / no spinner.
                ctx.root_ui(|ui| {
                    CentralPanel::default()
                        .frame(Frame::new().fill(ds.cs.neutral.canvas).inner_margin(0.0))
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
                .frame(Frame::new().fill(ds.cs.neutral.canvas).inner_margin(0.0))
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

        // Push innermost Thread scope when a live thread tab is active, then outer
        // Window & App scope for `⌘K` (always lowest priority after active object/selection).
        if self.product_open() {
            self.push_thread_command_scope();
            self.push_app_command_scope();
        }

        // Render contextual `⌘K` Command Palette above panels & titlebar.
        if self.command_palette.open && self.product_open() {
            let keymap = commands::Keymap::with_overrides(&self.settings.keymap);
            let still_open =
                command_palette::show(ctx, &ds, &mut self.command_palette, &keymap, &mut queue);
            if !still_open {
                self.in_post_paint = true;
                self.restore_focus_after_overlay(ctx);
            }
        }

        // Clear any DS popup whose owning widget/row did not render this pass.
        ds::sweep_stale_popup(ctx);

        // Route `lb://chatgpt/signin` & `lb://chatgpt/signout` emitted by workspace
        // (`OutputCommand::OpenUrl`) through the desktop shell on this same frame.
        chatgpt::intercept_open_url_commands(ctx, &mut queue);

        self.in_post_paint = true;
        for a in queue {
            apply::apply(self, ctx, a);
        }
        self.in_post_paint = false;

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
        let toast_left_inset = if self.product_open() { self.docked_sidebar_w } else { 0.0 };
        self.toasts.show(
            ctx,
            &t,
            self.toast_bottom_clearance,
            toast_left_inset,
            &mut self.queue,
        );
    }

    fn push_thread_command_scope(&mut self) {
        if self.workspace_view.is_some() {
            return;
        }
        let Some(available) = self
            .session
            .ready()
            .and_then(|r| r.workspace.current_tab())
            .and_then(|tab| tab.thread())
            .map(|thread| thread.available_commands())
        else {
            return;
        };
        let cmds = commands::thread_commands(&available);
        self.command_scopes.push_inner(commands::CommandScope {
            title: "Thread".to_string(),
            tag: "Thread".to_string(),
            commands: cmds,
        });
    }

    fn push_app_command_scope(&mut self) {
        use crate::components::phosphor;
        use commands::{Command, CommandId, CommandScope};
        let mut cmds = vec![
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
        ];
        if self.is_beta() {
            cmds.push(Command::new(
                CommandId::AppNewThread,
                "New Thread",
                Some(phosphor::CHATS),
                true,
                "create new thread agent chat session",
                A::OpenCreateKind(action::CreateKind::Thread),
            ));
        }
        cmds.extend([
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
        ]);
        self.command_scopes.push_outer(CommandScope {
            title: "Lockbook".to_string(),
            tag: "App".to_string(),
            commands: cmds,
        });
    }

    /// True if `file` is explicitly archived in local archive settings.
    pub(crate) fn is_archived_file(&self, file: &lb::model::file::File) -> bool {
        self.settings.local_archived.contains(&file.id)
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

    /// All top-level explicitly archived item IDs (excluding root, companion
    /// attachment folders, and items whose ancestor is also archived, so
    /// `Empty archive…` deletes the minimal root set).
    pub(crate) fn top_level_archived_ids(
        &self, files: &workspace_rs::file_cache::FileCache,
    ) -> Vec<Uuid> {
        let local_hidden =
            ws_compat::local_hidden_set(files, &self.settings.local_attachment_folders);
        top_level_archived_ids_in(files, &self.settings.local_archived)
            .into_iter()
            .filter(|id| !files.is_hidden(*id) && !local_hidden.contains(id))
            .collect()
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
        let local_att = &self.settings.local_attachment_folders;
        let mut rows = {
            let files = ready.workspace.files.read().unwrap();
            let local_hidden = ws_compat::local_hidden_set(&files, local_att);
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
                        && !files.is_hidden(f.id)
                        && !local_hidden.contains(&f.id)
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
        let local_att = &self.settings.local_attachment_folders;
        let mut pending = {
            let files = ready.workspace.files.read().unwrap();
            // Pending share roots only — not yet organized into the user's tree.
            files
                .shared_roots
                .iter()
                .filter(|f| !ws_compat::is_attachment_hidden(&files, local_att, f.id))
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
        set_theme_contrast(ctx, self.settings.contrast);
        self.show_saved_theme(ctx);
    }

    /// Installs the saved family and accent.
    fn show_saved_theme(&self, ctx: &egui::Context) {
        set_theme_family(ctx, self.settings.theme_family);
        if self.settings.use_system_accent {
            set_use_system_accent(ctx, true);
        } else if let Some(accent) = self.settings.theme_accent {
            set_theme_accent(ctx, accent);
        }
    }

    fn drain_events(&mut self) {
        use events::broadcast::error::TryRecvError;
        let Some(rx) = &mut self.lb_rx else { return };
        // Full `FileCache::new` is heavier and runs on workspace `file_cache_updated`
        // (and explicit ops) — not on every status tick.
        let mut status_updated = false;
        loop {
            match rx.try_recv() {
                Ok(Event::StatusUpdated) => status_updated = true,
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
    }

    /// Persistent egui focus id held while the sidebar Files tree owns keyboard focus,
    /// preventing the background Markdown editor from stealing focus via `m.focused().is_none()`.
    pub fn sidebar_focus_id() -> egui::Id {
        egui::Id::unique("shell_sidebar_tree_focus")
    }

    /// Persistent egui focus id of the Folder View search `TextInput`.
    pub fn folder_search_edit_id() -> egui::Id {
        egui::Id::unique("folder_tab_search_input").with("edit")
    }

    /// Surrender keyboard focus from the active workspace Markdown editor or Thread composer.
    pub fn surrender_active_workspace_focus(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.session.ready_mut() {
            if let Some(tab) = r.workspace.current_tab_mut() {
                if let Some(md) = tab.markdown_mut() {
                    md.surrender_focus(ctx);
                } else if let Some(thread) = tab.thread_mut() {
                    let comp_id = egui::Id::unique(thread.composer.file_id).with("thread_composer");
                    ctx.memory_mut(|m| m.surrender_focus(comp_id));
                }
            }
        }
    }

    /// Immediately focus the active workspace Markdown editor or Thread composer so zero
    /// keystrokes are dropped after tab switches, tab closes, or modal dismissals.
    pub fn focus_active_workspace(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.session.ready_mut() {
            if let Some(tab) = r.workspace.current_tab_mut() {
                if let Some(md) = tab.markdown_mut() {
                    md.focus(ctx);
                } else if let Some(thread) = tab.thread_mut() {
                    let comp_id = egui::Id::unique(thread.composer.file_id).with("thread_composer");
                    ctx.memory_mut(|m| m.request_focus(comp_id));
                }
            }
        }
    }

    /// Snapshot the current focus zone before opening any modal, command palette, or
    /// inline rename, and surrender all background focus (including Markdown/Thread
    /// Tab locks) so the overlay owns keyboard input cleanly on Frame 1.
    pub fn capture_focus_for_overlay(&mut self, ctx: &egui::Context) {
        self.pending_focus_restore = None;
        let folder_search_id = Self::folder_search_edit_id();
        let sb_id = Self::sidebar_focus_id();
        let cur_focused = ctx.memory(|m| m.focused());
        let workspace_editor_id = self.session.ready().and_then(|r| {
            let tab = r.workspace.current_tab()?;
            if let Some(md) = tab.markdown() {
                Some(md.id())
            } else {
                tab.thread()
                    .map(|thread| egui::Id::unique(thread.composer.file_id).with("thread_composer"))
            }
        });

        self.modal_return_focus.get_or_insert_with(|| {
            if self.sidebar_focused {
                FocusTarget::Sidebar
            } else if cur_focused == Some(folder_search_id) {
                FocusTarget::FolderSearch
            } else if let Some(id) = cur_focused {
                if id == sb_id {
                    FocusTarget::Sidebar
                } else if Some(id) == workspace_editor_id {
                    FocusTarget::Workspace
                } else {
                    FocusTarget::Widget(id)
                }
            } else {
                FocusTarget::Workspace
            }
        });

        if let Some(id) = cur_focused {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        self.blur_sidebar(ctx);
        self.surrender_active_workspace_focus(ctx);
    }

    /// Immediately surrender any stale closing overlay input Id and restore the
    /// snapshotted focus zone on the same frame.
    pub fn restore_focus_after_overlay(&mut self, ctx: &egui::Context) {
        if let Some(focused) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(focused));
        }
        if let Some(target) = self.modal_return_focus.take() {
            self.apply_focus_target(ctx, target);
            if self.in_post_paint {
                // Background panels ran disabled during this pass; re-assert on the
                // next enabled frame so egui retains focus cleanly.
                self.pending_focus_restore = Some(target);
                ctx.request_repaint();
            }
        }
    }

    fn apply_focus_target(&mut self, ctx: &egui::Context, target: FocusTarget) {
        match target {
            FocusTarget::Sidebar => {
                self.focus_sidebar(ctx);
            }
            FocusTarget::FolderSearch => {
                self.blur_sidebar(ctx);
                self.folder_view.focus_search = true;
                ctx.memory_mut(|m| m.request_focus(Self::folder_search_edit_id()));
            }
            FocusTarget::Widget(id) => {
                self.blur_sidebar(ctx);
                ctx.memory_mut(|m| m.request_focus(id));
            }
            FocusTarget::Workspace => {
                self.blur_sidebar(ctx);
                self.focus_active_workspace(ctx);
            }
        }
    }

    /// Transfer keyboard focus to the sidebar file tree, surrendering focus from
    /// any text input, Markdown editor, or Thread composer so sidebar navigation
    /// and archive keys work immediately without leaking into the workspace.
    pub fn focus_sidebar(&mut self, ctx: &egui::Context) {
        self.sidebar_focused = true;
        let sb_id = Self::sidebar_focus_id();
        if let Some(focused) = ctx.memory(|m| m.focused()) {
            if focused != sb_id {
                ctx.memory_mut(|m| m.surrender_focus(focused));
            }
        }
        self.surrender_active_workspace_focus(ctx);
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

        // An open menu, popover, workspace sheet, or shortcut capture takes Escape & shortcuts first.
        let ws_sheet_open = self
            .session
            .ready()
            .is_some_and(|r| r.workspace.has_modal_open());
        let any_popup_open = egui::Popup::is_any_open(ctx)
            || ds::is_any_popup_open(ctx)
            || object_bar::is_any_info_popover_open(ctx)
            || attachments::is_any_popover_open(ctx)
            || self.sync_footer.popover_open;
        let capturing_shortcut =
            settings::shortcuts_capturing(ctx) || self.command_palette.is_capturing();
        let any_overlay_open =
            any_popup_open || ws_sheet_open || capturing_shortcut || self.folder_view.lightbox_file.is_some();

        // Dismiss open Command Palette on Escape before painting so background panels
        // re-enable and focus restores on Frame 1.
        if self.command_palette.open
            && !any_overlay_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.command_palette.close();
            self.restore_focus_after_overlay(ctx);
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && (self.modal.is_some() || self.onboard.is_some() || self.workspace_view.is_some())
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

        if self.product_open()
            && !capturing_shortcut
            && !any_popup_open
            && !ws_sheet_open
        {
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
            && !any_popup_open
            && !ws_sheet_open
        {
            let keymap = commands::Keymap::with_overrides(&self.settings.keymap);
            // Global chrome shortcuts — safe while editing.
            // Check shifted chords (e.g. `⌘⇧N` new thread, `⌘⇧T` reopen tab) before unshifted!
            if self.is_beta() && keymap.consume(ctx, commands::CommandId::AppNewThread) {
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
            if keymap.consume(ctx, commands::CommandId::TabReopenClosed) {
                self.queue.push(A::ReopenClosedTab);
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
                } else if cfg!(target_os = "macos") {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }

            // Universal tab switching across ALL tabs (Folder Home, Recents, Shared, Archive,
            // Notes, Threads, LocalFile):
            // - `Ctrl+Tab` / `Ctrl+Shift+Tab` on ALL platforms (including macOS), with wrap-around
            // - `⌘⇧[` / `⌘⇧]` on macOS, with wrap-around
            // - `⌘1..9` (and `Alt+1..9` on non-macOS) when not in an active search query or
            //   markdown completion popup.
            if let Some(r) = self.session.ready() {
                let tab_count = r.workspace.tab_strip.len();
                let cur_idx = r.workspace.current_slot_index().unwrap_or(0);
                let in_active_search_query = matches!(
                    r.workspace.current_dest(),
                    Some(workspace_rs::tab::Destination::Search(st)) if !st.query.trim().is_empty()
                );
                let in_md_completions = r.workspace.current_tab_markdown().is_some_and(|md| {
                    md.edit.emoji_completions.active
                        || md.edit.link_completions.active
                        || md.edit.language_completions.active
                });

                let mut tab_nav: Option<usize> = None;
                ctx.input_mut(|i| {
                    let consume_exact_pred =
                        |events: &mut Vec<egui::Event>, pred: &dyn Fn(&egui::Event) -> bool| {
                            if let Some(pos) = events.iter().position(pred) {
                                events.remove(pos);
                                true
                            } else {
                                false
                            }
                        };

                    let prev_tab = consume_exact_pred(&mut i.events, &|ev| {
                        matches!(
                            ev,
                            egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers: m, .. }
                                if m.ctrl && m.shift && !m.alt && !m.mac_cmd
                        )
                    }) || (cfg!(target_os = "macos")
                        && consume_exact_pred(&mut i.events, &|ev| {
                            matches!(
                                ev,
                                egui::Event::Key {
                                    key: egui::Key::OpenBracket | egui::Key::OpenCurlyBracket,
                                    pressed: true,
                                    modifiers: m,
                                    ..
                                } if m.command && m.shift && !m.alt && !m.ctrl
                            )
                        }));

                    let next_tab = !prev_tab
                        && (consume_exact_pred(&mut i.events, &|ev| {
                            matches!(
                                ev,
                                egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers: m, .. }
                                    if m.ctrl && !m.shift && !m.alt && !m.mac_cmd
                            )
                        }) || (cfg!(target_os = "macos")
                            && consume_exact_pred(&mut i.events, &|ev| {
                                matches!(
                                    ev,
                                    egui::Event::Key {
                                        key: egui::Key::CloseBracket | egui::Key::CloseCurlyBracket,
                                        pressed: true,
                                        modifiers: m,
                                        ..
                                    } if m.command && m.shift && !m.alt && !m.ctrl
                                )
                            })));

                    if tab_count > 1 {
                        if prev_tab {
                            tab_nav = Some((cur_idx + tab_count - 1) % tab_count);
                        } else if next_tab {
                            tab_nav = Some((cur_idx + 1) % tab_count);
                        }
                    }

                    if tab_nav.is_none()
                        && tab_count > 0
                        && !in_active_search_query
                        && !in_md_completions
                    {
                        const NUMS: [egui::Key; 9] = [
                            egui::Key::Num1,
                            egui::Key::Num2,
                            egui::Key::Num3,
                            egui::Key::Num4,
                            egui::Key::Num5,
                            egui::Key::Num6,
                            egui::Key::Num7,
                            egui::Key::Num8,
                            egui::Key::Num9,
                        ];
                        for (idx, &k) in NUMS.iter().enumerate() {
                            let cmd_hit = consume_exact_pred(&mut i.events, &|ev| {
                                matches!(
                                    ev,
                                    egui::Event::Key { key, pressed: true, modifiers: m, .. }
                                        if *key == k && m.command && !m.shift && !m.alt
                                )
                            });
                            let alt_hit = !cmd_hit
                                && !cfg!(target_os = "macos")
                                && consume_exact_pred(&mut i.events, &|ev| {
                                    matches!(
                                        ev,
                                        egui::Event::Key { key, pressed: true, modifiers: m, .. }
                                            if *key == k && m.alt && !m.command && !m.shift
                                    )
                                });
                            if cmd_hit || alt_hit {
                                tab_nav = Some(if idx == 8 {
                                    tab_count - 1
                                } else {
                                    idx.min(tab_count - 1)
                                });
                                if alt_hit {
                                    let digit = (idx + 1).to_string();
                                    i.events.retain(|e| !matches!(e, egui::Event::Text(t) if *t == digit));
                                }
                                break;
                            }
                        }
                    }
                });

                if let Some(target) = tab_nav {
                    self.queue.push(A::SelectTab(target));
                }
            }
            if keymap.consume(ctx, commands::CommandId::ViewToggleSidebar) {
                self.queue.push(A::ToggleSidebar);
            }
            if keymap.consume(ctx, commands::CommandId::ViewToggleOutline) {
                self.queue.push(A::ToggleSidecar);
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

            // Active Thread commands: only when no smart view overlays the tab, sidebar
            // does not own focus, and each command is currently available in the thread.
            // Bare / shift-only custom chords yield while text input (e.g. composer) is active.
            if self.workspace_view.is_none() && !self.sidebar_focused {
                let available_thread_cmds = self
                    .session
                    .ready()
                    .and_then(|r| r.workspace.current_tab())
                    .and_then(|tab| tab.thread())
                    .map(|thread| thread.available_commands())
                    .unwrap_or_default();
                for cmd in available_thread_cmds {
                    let cmd_id = commands::command_id_for_thread(cmd);
                    let Some(chord) = keymap.chord(cmd_id) else {
                        continue;
                    };
                    let safe_in_text = chord.cmd
                        || chord.alt
                        || chord.egui_key().is_some_and(|k| {
                            commands::KeyChord::is_valid_binding(k, egui::Modifiers::NONE)
                        });
                    if text_editing && !safe_in_text {
                        continue;
                    }
                    if keymap.consume(ctx, cmd_id) {
                        self.queue.push(A::ThreadCommand(cmd));
                        break;
                    }
                }
            }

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
                    } else if self.sidebar_focused
                        && !text_editing
                        && (keymap.consume(ctx, commands::CommandId::FileArchive)
                            || ctx.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                                    || i.consume_key(CMD, egui::Key::Backspace)
                            }))
                    {
                        self.queue.push(A::ArchiveFiles(active_targets.clone()));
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

/// True if `file` itself is explicitly archived in local archive settings.
pub(crate) fn is_explicitly_archived_in(
    file: &lb::model::file::File, local_archived: &std::collections::BTreeSet<Uuid>,
) -> bool {
    local_archived.contains(&file.id)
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

    let boot_origin =
        centered_sheet_origin(ctx.content_rect(), 380.0 + Space::Md.pts() * 2.0, 110.0);
    Area::new(Id::unique("shell_boot_plate"))
        .order(Order::Foreground)
        .fixed_pos(boot_origin)
        .fade_in(false)
        .show(ctx, |ui| {
            // Match onboard form width so the plate doesn’t jump at sign-in.
            sheet_panel_fit(ui, t, 380.0, |ui| {
                text_helpers::show_lb_text(
                    ui,
                    lb_ui::tokens::TextRole::Title,
                    Some(lb_ui::tokens::Weight::Strong),
                    "Lockbook",
                    t.neutral_fg(),
                    1,
                );
                ui.add(Spacer::new(Space::Md));
                if spinner {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add(Spacer::new(Space::Sm));
                        text_helpers::show_lb_text(
                            ui,
                            lb_ui::tokens::TextRole::Body,
                            None,
                            msg,
                            t.neutral_fg_secondary(),
                            text_helpers::WRAP_LINES,
                        );
                    });
                } else {
                    text_helpers::show_lb_text(
                        ui,
                        lb_ui::tokens::TextRole::Body,
                        None,
                        msg,
                        t.neutral_fg_secondary(),
                        text_helpers::WRAP_LINES,
                    );
                }
            });
        });
}

/// macOS NSWindow chrome helpers (titlebar drag vs interactive tabs).
#[cfg(target_os = "macos")]
pub mod macos_window;

/// Native macOS menu bar (`Lockbook`, `File`, `Edit`, `View`, `Window`, `Help`)
/// and `applicationShouldTerminate:` dirty-save shutdown hook.
#[cfg(target_os = "macos")]
pub mod macos_menu;

/// macOS native drag-and-drop bridge (Finder `NSFilePromiseProvider` drag-out
/// and non-file image/text drag-in).
#[cfg(target_os = "macos")]
pub mod macos_dnd;

/// Cache key for [`ShellApp::macos_ime_snapshot`] so unchanged editors skip UTF-16 rescanning.
#[cfg(target_os = "macos")]
pub type MacosImeSnapshotKey = (usize, usize, usize, Option<(usize, usize)>, u64);

#[cfg(target_os = "macos")]
impl ShellApp {
    /// Resolve active sidebar `DragIds` into `(core, DragOutFile)` entries for
    /// handing off an in-progress tree drag to AppKit `NSFilePromiseProvider`
    /// when the cursor leaves the window.
    pub fn macos_drag_out_files(
        &self, ctx: &egui::Context,
    ) -> Option<(lb::blocking::Lb, Vec<macos_dnd::DragOutFile>)> {
        let payload = egui::DragAndDrop::payload::<crate::components::domain::tree::DragIds>(ctx)?;
        if payload.0.is_empty() {
            return None;
        }
        let ready = self.session.ready()?;
        let cache = ready.workspace.files.read().ok()?;
        let files: Vec<macos_dnd::DragOutFile> = payload
            .0
            .iter()
            .filter_map(|&id| {
                let f = cache.get_by_id(id)?;
                Some(macos_dnd::DragOutFile {
                    id: f.id,
                    name: f.name.clone(),
                    is_folder: f.is_folder(),
                })
            })
            .collect();
        if files.is_empty() {
            return None;
        }
        Some((ready.workspace.core.clone(), files))
    }

    /// Snapshot the focused text field's UTF-16 selection, active marked range,
    /// and surrounding text for macOS `NSTextInputClient` (`selectedRange`,
    /// `markedRange`, `attributedSubstringForProposedRange:`), covering every
    /// `lb-ui::controls::text_input` (Command Palette, Search, Find/Replace,
    /// inline rename, settings, sheets, onboarding) as well as Markdown notes
    /// and Thread composers. Uses `cache_key` to avoid rescanning unchanged
    /// documents on idle frames.
    pub fn macos_ime_snapshot(
        &mut self, ctx: &egui::Context, cache_key: &mut Option<MacosImeSnapshotKey>,
    ) -> Option<Option<macos_window::MacosImeSnapshot>> {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};

        fn hash_around(text: &str, lo: usize, hi: usize, marked: Option<(usize, usize)>) -> u64 {
            let mut h = DefaultHasher::new();
            let focus_lo = marked.map_or(lo, |(m_lo, _)| lo.min(m_lo));
            let focus_hi = marked.map_or(hi, |(_, m_hi)| hi.max(m_hi));
            let mut f_lo = focus_lo.saturating_sub(32);
            while f_lo > 0 && !text.is_char_boundary(f_lo) {
                f_lo -= 1;
            }
            let mut f_hi = (focus_hi + 32).min(text.len());
            while f_hi < text.len() && !text.is_char_boundary(f_hi) {
                f_hi += 1;
            }
            text[f_lo..f_hi].hash(&mut h);
            h.finish()
        }

        // 1. Focused single-line `lb-ui::controls::text_input` published this pass
        //    (covers modals, command palette, Find/Replace, Search, inline rename, onboarding).
        if let Some(ti) = lb_ui::controls::text_input::current_ime_snapshot(ctx) {
            let key = (
                ti.text.len(),
                ti.sel_start_byte,
                ti.sel_end_byte,
                ti.marked_byte_range,
                hash_around(&ti.text, ti.sel_start_byte, ti.sel_end_byte, ti.marked_byte_range),
            );
            if *cache_key == Some(key) {
                return None;
            }
            *cache_key = Some(key);
            return Some(Some(macos_window::MacosImeSnapshot::from_utf8_text_with_marked(
                &ti.text,
                ti.sel_start_byte,
                ti.sel_end_byte,
                ti.marked_byte_range,
            )));
        }

        // 2. Focused Markdown editor or Thread composer / inline edit.
        if !self.product_open()
            || self.modal.is_some()
            || self.command_palette.open
            || self.sidebar_focused
            || self.inline_rename.is_some()
        {
            *cache_key = None;
            return Some(None);
        }
        let ready = self.session.ready_mut()?;
        if ready.workspace.chrome_text_focused() {
            *cache_key = None;
            return Some(None);
        }
        let Some(md) = ready.workspace.focused_mdedit_mut() else {
            *cache_key = None;
            return Some(None);
        };
        let snap = &md.renderer.buffer.current;
        let last = snap.segs.last_cursor_position();
        let (a, b) = snap.selection;
        let lo = snap.segs.offset_to_byte(a.min(b).min(last)).0;
        let hi = snap.segs.offset_to_byte(a.max(b).min(last)).0;
        let marked_bytes = md.renderer.ime_marked.as_ref().and_then(|m| {
            let m_lo = m.range.0.min(last);
            let m_hi = m.range.1.min(last);
            (m_hi > m_lo)
                .then(|| (snap.segs.offset_to_byte(m_lo).0, snap.segs.offset_to_byte(m_hi).0))
        });

        let key = (
            snap.text.len(),
            lo,
            hi,
            marked_bytes,
            hash_around(&snap.text, lo, hi, marked_bytes),
        );
        if *cache_key == Some(key) {
            return None; // unchanged
        }
        *cache_key = Some(key);
        Some(Some(macos_window::MacosImeSnapshot::from_utf8_text_with_marked(
            &snap.text,
            lo,
            hi,
            marked_bytes,
        )))
    }

    /// True while Settings → Shortcuts or the Command Palette is capturing a new key chord.
    pub fn is_capturing_shortcut(&self, ctx: &egui::Context) -> bool {
        settings::shortcuts_capturing(ctx) || self.command_palette.is_capturing()
    }

    /// Dispatch a non-edit, non-quit command from the native macOS menu bar.
    /// Returns `true` when the command should close the host window.
    pub fn handle_macos_menu_command(&mut self, cmd: macos_menu::MenuCommand) -> bool {
        use macos_menu::MenuCommand as M;

        if !self.product_open() {
            return matches!(cmd, M::CloseTabOrWindow);
        }

        match cmd {
            M::OpenSettings => {
                if !self.command_palette.open {
                    match &self.modal {
                        None => self.queue.push(A::OpenSettings),
                        Some(Modal::Settings { .. }) => self.queue.push(A::CloseModal),
                        Some(_) => {}
                    }
                }
            }
            M::OpenShortcuts => {
                if !self.command_palette.open {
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
            }
            M::CommandPalette => {
                if self.modal.is_none() {
                    self.queue.push(A::ToggleCommandPalette);
                }
            }
            M::CloseTabOrWindow => {
                if self.modal.is_some() {
                    self.queue.push(A::CloseModal);
                } else if self.command_palette.open {
                    self.queue.push(A::ToggleCommandPalette);
                } else if let Some(idx) =
                    self.session.ready().and_then(|r| r.workspace.current_slot_index())
                {
                    self.queue.push(A::CloseTab(idx));
                } else {
                    return true;
                }
            }
            other if self.modal.is_none() && !self.command_palette.open => match other {
                M::NewNote => self.queue.push(A::Create),
                M::NewThread => self.queue.push(A::OpenCreateKind(action::CreateKind::Thread)),
                M::NewFolder => self.queue.push(A::OpenCreateKind(action::CreateKind::Folder)),
                M::NewDrawing => self.queue.push(A::OpenCreateKind(action::CreateKind::Drawing)),
                M::SaveAll => self.queue.push(A::SaveAll),
                M::SyncNow => self.queue.push(A::RequestSync),
                M::Import => self.queue.push(A::Import),
                M::Export => {
                    if let Some(id) = self.session.ready().and_then(|r| r.active_tree_target_id()) {
                        self.queue.push(A::Export(vec![id]));
                    }
                }
                M::ExportPdf => {
                    if let Some(id) = self.session.ready().and_then(|r| {
                        let id = r.active_tree_target_id()?;
                        let files = r.workspace.files.read().unwrap();
                        files.get_by_id(id).filter(|f| f.is_document()).map(|f| f.id)
                    }) {
                        self.queue.push(A::ExportPdf(id));
                    }
                }
                M::Search => self.queue.push(A::OpenSearch(Some(SearchType::Path))),
                M::ToggleSidebar => self.queue.push(A::ToggleSidebar),
                M::ToggleOutline => self.queue.push(A::ToggleSidecar),
                M::ToggleSource => self.queue.push(A::ToggleSource),
                M::NavBack => self.queue.push(A::NavBack),
                M::NavForward => self.queue.push(A::NavForward),
                _ => {}
            },
            _ => {}
        }
        false
    }
}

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

    use crate::components::kit::elements;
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

        pub fn apply(&mut self, action: super::action::Action) {
            super::apply::apply(&mut self.app, &self.ctx, action);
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
    fn f2_inline_rename_from_focused_sidebar_stays_open_and_accepts_text() {
        let mut h = HeadlessShell::new();
        let alpha_id = h.vault.alpha_id;

        // Open Alpha.md as the active tab, select it in the sidebar, and focus the sidebar.
        h.app.push(super::action::Action::OpenFile(alpha_id));
        h.step(vec![]);
        h.app.session.ready_mut().unwrap().select_only(alpha_id);
        h.app.sidebar_focused = true;
        h.ctx.memory_mut(|m| m.request_focus(ShellApp::sidebar_focus_id()));
        h.step(vec![]);
        assert_eq!(h.ready().workspace.current_tab_id(), Some(alpha_id));
        assert!(h.app.sidebar_focused, "sidebar should hold focus before F2");

        // Press F2: opens inline rename in the Universal Object Bar and blurs the sidebar.
        h.press_key(egui::Key::F2, egui::Modifiers::NONE);
        assert!(
            h.app.inline_rename_active(),
            "F2 on active document from focused sidebar must open inline_rename"
        );
        assert!(!h.app.sidebar_focused, "opening inline_rename must blur the sidebar");

        // Must stay open across multiple idle frames without self-committing or vanishing.
        for frame in 0..3 {
            h.step(vec![]);
            assert!(
                h.app.inline_rename_active(),
                "inline_rename vanished on frame {frame} after F2"
            );
        }

        // Typed text must land in the inline rename stem.
        h.type_text("Renamed");
        h.step(vec![]);
        let ren = h
            .app
            .inline_rename
            .as_ref()
            .expect("inline_rename must still be open after typing");
        assert!(
            ren.stem.contains("Renamed"),
            "expected typed text in inline_rename stem, got {:?}",
            ren.stem
        );
    }

    #[test]
    fn phase1_apply_renders_cmdk_and_settings_on_frame1_and_dismisses_on_esc_frame1() {
        let mut h = HeadlessShell::new();

        let key = |k: Key, modifiers: Modifiers| Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };

        // 1. Cmd+K opens AND renders on Frame 1 (`vis_f1 == true`).
        assert!(!h.app.command_palette.open);
        assert!(h.ctx.memory(|m| m.area_rect(Id::unique("shell_cmdk_card"))).is_none());
        h.step(vec![key(Key::K, Modifiers::COMMAND)]);
        let vis_f1 = h.app.command_palette.open
            && h.ctx.memory(|m| m.area_rect(Id::unique("shell_cmdk_card"))).is_some();
        assert!(vis_f1, "Cmd+K must open and paint command palette on Frame 1");

        // Esc dismisses Command Palette on Frame 1.
        h.step(vec![key(Key::Escape, Modifiers::NONE)]);
        assert!(!h.app.command_palette.open, "Esc must dismiss Cmd+K on Frame 1");

        // 2. Cmd+, opens AND renders Settings on Frame 1.
        let _ = super::settings::take_layout_readout(&h.ctx);
        h.step(vec![key(Key::Comma, Modifiers::COMMAND)]);
        assert!(matches!(h.app.modal, Some(super::Modal::Settings { .. })));
        let settings_f1 = super::settings::take_layout_readout(&h.ctx);
        assert!(settings_f1.is_some(), "Cmd+, must render Settings modal on Frame 1");

        // 3. Pressing Esc on Settings dismisses AND stops rendering it on Frame 1 (`vis_on_esc_frame == false`).
        h.step(vec![key(Key::Escape, Modifiers::NONE)]);
        assert!(h.app.modal.is_none(), "Esc must clear Settings modal on Frame 1");
        let vis_on_esc_frame = super::settings::take_layout_readout(&h.ctx).is_some();
        assert!(!vis_on_esc_frame, "Settings modal must not render on the Esc frame");
    }

    #[test]
    fn focus_restoration_f2_rename_folder_search_sidebar_and_move_palette() {
        let mut h = HeadlessShell::new();
        let alpha_id = h.vault.alpha_id;
        let beta_id = h.vault.beta_id;

        // (a) F2 on inactive sidebar row opens Modal::Rename, does NOT toggle debug spacing
        // overlay, and accepts typed text while Markdown is open.
        h.app.push(super::action::Action::OpenFile(alpha_id));
        h.step(vec![]);
        h.step(vec![]);
        assert_eq!(h.ready().workspace.current_tab_id(), Some(alpha_id));

        h.ready_mut().select_only(beta_id);
        h.app.focus_sidebar(&h.ctx);
        h.step(vec![]);
        assert!(h.app.sidebar_focused);
        assert!(h.ctx.memory(|m| m.has_focus(ShellApp::sidebar_focus_id())));

        h.press_key(Key::F2, Modifiers::NONE);
        assert!(
            !workspace_rs::style::overlay::is_enabled(&h.ctx),
            "F2 must never toggle the debug spacing overlay"
        );
        assert!(
            matches!(h.app.modal, Some(super::Modal::Rename { id, .. }) if id == beta_id),
            "F2 on inactive sidebar row Beta.md must open Modal::Rename"
        );
        h.type_text("Gamma");
        let rename_val = match &h.app.modal {
            Some(super::Modal::Rename { name, .. }) => name.clone(),
            other => panic!("expected Modal::Rename, got {other:?}"),
        };
        assert!(
            rename_val.contains("Gamma"),
            "Modal::Rename must accept typed text while Markdown is open, got {rename_val:?}"
        );
        // Esc closes Modal::Rename and restores Sidebar focus.
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.modal.is_none());
        assert!(h.app.sidebar_focused, "Esc from Modal::Rename must restore Sidebar focus");
        assert!(h.ctx.memory(|m| m.has_focus(ShellApp::sidebar_focus_id())));

        // (d) MovePalette (Cmd+Shift+M) from focused Sidebar accepts filter typing while Markdown is open.
        h.press_key(Key::M, Modifiers::COMMAND | Modifiers::SHIFT);
        assert!(matches!(h.app.modal, Some(super::Modal::Move { .. })));
        h.type_text("Journal");
        let move_q: String = h
            .ctx
            .data(|d| d.get_temp(Id::unique(("shell_move_palette", "query"))))
            .unwrap_or_default();
        assert!(
            move_q.contains("Journal"),
            "MovePalette opened from focused Sidebar must accept filter typing, got {move_q:?}"
        );
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.modal.is_none());
        assert!(h.app.sidebar_focused, "Esc from MovePalette must restore Sidebar focus");

        // (c) Sidebar on Folder Home retains sidebar_focus_id() across idle frames,
        // and Sidebar -> Cmd+, -> Esc restores Sidebar focus.
        h.app.push(super::action::Action::OpenFolder(h.vault.root_id));
        h.step(vec![]);
        h.app.focus_sidebar(&h.ctx);
        for _ in 0..3 {
            h.step(vec![]);
            assert!(
                h.ctx.memory(|m| m.has_focus(ShellApp::sidebar_focus_id())),
                "sidebar_focus_id must remain registered across frames on Folder Home"
            );
        }
        h.press_key(Key::Comma, Modifiers::COMMAND);
        assert!(matches!(h.app.modal, Some(super::Modal::Settings { .. })));
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.modal.is_none());
        assert!(h.app.sidebar_focused, "Sidebar -> Cmd+, -> Esc must restore sidebar_focused");
        assert!(
            h.ctx.memory(|m| m.has_focus(ShellApp::sidebar_focus_id())),
            "Sidebar -> Cmd+, -> Esc must restore sidebar_focus_id"
        );

        // (b) Folder Search -> Cmd+K -> Esc restores Folder Search focus and accepts typed text immediately.
        h.app.blur_sidebar(&h.ctx);
        let search_edit_id = ShellApp::folder_search_edit_id();
        h.ctx.memory_mut(|m| m.request_focus(search_edit_id));
        h.step(vec![]);
        assert!(h.ctx.memory(|m| m.has_focus(search_edit_id)));

        h.press_key(Key::K, Modifiers::COMMAND);
        assert!(h.app.command_palette.open);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(!h.app.command_palette.open);
        assert!(
            h.ctx.memory(|m| m.has_focus(search_edit_id)),
            "Folder Search -> Cmd+K -> Esc must restore Folder Search focus"
        );
        h.type_text("spec");
        let folder_q = match h.ready().workspace.current_dest() {
            Some(workspace_rs::tab::Destination::Search(st)) => st.query.clone(),
            _ => String::new(),
        };
        assert!(
            folder_q.contains("spec"),
            "Folder Search must accept typed text immediately after Cmd+K -> Esc, got {folder_q:?}"
        );
    }

    #[test]
    fn popover_blocks_global_shortcuts_and_markdown_key_leaks() {
        let mut h = HeadlessShell::new();
        let alpha_id = h.vault.alpha_id;

        h.app.push(super::action::Action::OpenFile(alpha_id));
        h.step(vec![]);
        h.step(vec![]);
        let before_text = h
            .ready()
            .workspace
            .current_tab_markdown()
            .unwrap()
            .edit
            .renderer
            .buffer
            .current
            .text
            .clone();
        let files_before = {
            use workspace_rs::file_cache::FilesExt;
            h.ready().workspace.files.read().unwrap().iter_files().count()
        };

        // Open Sync popover: typing must NOT leak into Markdown, and Cmd+N / Cmd+K must NOT fire.
        h.app.sync_footer.popover_open = true;
        h.step(vec![]);
        h.type_text("LEAKED");
        h.press_key(Key::N, Modifiers::COMMAND);
        h.press_key(Key::K, Modifiers::COMMAND);

        let after_text = h
            .ready()
            .workspace
            .current_tab_markdown()
            .unwrap()
            .edit
            .renderer
            .buffer
            .current
            .text
            .clone();
        assert_eq!(after_text, before_text, "typing while SyncPopover is open must not leak into Markdown");
        let files_after = {
            use workspace_rs::file_cache::FilesExt;
            h.ready().workspace.files.read().unwrap().iter_files().count()
        };
        assert_eq!(
            files_after,
            files_before,
            "Cmd+N must not create a note while SyncPopover is open"
        );
        assert!(!h.app.command_palette.open, "Cmd+K must not open while SyncPopover is open");
    }

    #[test]
    fn centered_modals_have_zero_frame1_position_jump() {
        let mut h = HeadlessShell::new();
        let alpha_id = h.vault.alpha_id;

        // Modal::Delete: Frame 1 origin == Frame 2 origin -> (0.0, 0.0) jump.
        h.app.push(super::action::Action::OpenDelete(vec![alpha_id]));
        h.step(vec![]);
        let r1 = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("shell_delete")))
            .expect("shell_delete area must exist on Frame 1");
        h.step(vec![]);
        let r2 = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("shell_delete")))
            .expect("shell_delete area must exist on Frame 2");
        assert_eq!(
            (r2.min.x - r1.min.x, r2.min.y - r1.min.y),
            (0.0, 0.0),
            "Modal::Delete must have (0.0, 0.0) Frame-1 to Frame-2 position jump (f1={r1:?}, f2={r2:?})"
        );
        h.press_key(Key::Escape, Modifiers::NONE);

        // Modal::Rename: Frame 1 origin == Frame 2 origin.
        h.app.push(super::action::Action::OpenRename(alpha_id));
        h.step(vec![]);
        let rr1 = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("shell_rename")))
            .expect("shell_rename area must exist on Frame 1");
        h.step(vec![]);
        let rr2 = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("shell_rename")))
            .expect("shell_rename area must exist on Frame 2");
        assert_eq!((rr2.min.x - rr1.min.x, rr2.min.y - rr1.min.y), (0.0, 0.0));
        h.press_key(Key::Escape, Modifiers::NONE);

        // Modal::Move: Frame 1 origin == Frame 2 origin.
        h.app.push(super::action::Action::OpenMove(vec![alpha_id]));
        h.step(vec![]);
        let rm1 = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("shell_move_palette")))
            .expect("shell_move_palette area must exist on Frame 1");
        h.step(vec![]);
        let rm2 = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("shell_move_palette")))
            .expect("shell_move_palette area must exist on Frame 2");
        assert_eq!((rm2.min.x - rm1.min.x, rm2.min.y - rm1.min.y), (0.0, 0.0));
    }

    #[test]
    fn cmd_w_immediate_typing_and_universal_tab_shortcuts_from_folder_home() {
        let mut h = HeadlessShell::new();
        let alpha_id = h.vault.alpha_id;
        let beta_id = h.vault.beta_id;

        // Open Alpha.md in tab 0, Beta.md in tab 1, Folder Home in tab 2.
        h.app.push(super::action::Action::OpenFile(alpha_id));
        h.step(vec![]);
        h.app.push(super::action::Action::OpenFileNewTab(beta_id));
        h.step(vec![]);
        h.step(vec![]);
        assert_eq!(h.ready().workspace.current_tab_id(), Some(beta_id));

        // Cmd+W closes Beta.md -> Alpha.md becomes active AND focused immediately;
        // typing on the very next frame lands in Alpha.md without losing the first keystroke!
        h.step(vec![Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
        assert_eq!(h.ready().workspace.current_tab_id(), Some(alpha_id));
        h.type_text("Z");
        let alpha_text = h
            .ready()
            .workspace
            .current_tab_markdown()
            .unwrap()
            .edit
            .renderer
            .buffer
            .current
            .text
            .clone();
        assert!(
            alpha_text.contains('Z'),
            "typing immediately after Cmd+W must land in the newly active Markdown tab (got {alpha_text:?})"
        );

        // Open Folder Home in a second tab and test universal shortcuts from Folder Home:
        // 1) Cmd+Shift+T reopens closed Beta.md from Folder Home!
        h.app.push(super::action::Action::OpenFolderNewTab(h.vault.root_id));
        h.step(vec![]);
        h.app.blur_sidebar(&h.ctx);
        h.step(vec![]);
        assert!(matches!(
            h.ready().workspace.current_dest(),
            Some(workspace_rs::tab::Destination::Search(_))
        ));

        h.press_key(Key::T, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.ready().workspace.current_tab_id(),
            Some(beta_id),
            "Cmd+Shift+T from Folder Home must reopen closed tab Beta.md"
        );

        // Switch back to Folder Home (tab index 1), then verify Cmd+1 jumps to tab 0 (Alpha.md).
        let folder_idx = h
            .ready()
            .workspace
            .tab_strip
            .iter()
            .position(|s| matches!(s.place.dest, workspace_rs::tab::Destination::Search(_)))
            .expect("folder tab present");
        h.app.push(super::action::Action::SelectTab(folder_idx));
        h.step(vec![]);
        assert_eq!(h.ready().workspace.current_slot_index(), Some(folder_idx));

        h.press_key(Key::Num1, Modifiers::COMMAND);
        assert_eq!(
            h.ready().workspace.current_slot_index(),
            Some(0),
            "Cmd+1 from Folder Home must select tab 0"
        );

        // Ctrl+Tab cycles forward with wrap-around on ALL platforms (including macOS),
        // and Ctrl+Shift+Tab cycles backward with wrap-around!
        let tab_n = h.ready().workspace.tab_strip.len();
        assert!(tab_n >= 3);
        let ctrl = Modifiers { ctrl: true, ..Modifiers::NONE };
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Modifiers::NONE };

        h.press_key(Key::Tab, ctrl);
        assert_eq!(h.ready().workspace.current_slot_index(), Some(1));
        h.press_key(Key::Tab, ctrl_shift);
        assert_eq!(h.ready().workspace.current_slot_index(), Some(0));
        // Wrap backward from 0 -> tab_n - 1
        h.press_key(Key::Tab, ctrl_shift);
        assert_eq!(h.ready().workspace.current_slot_index(), Some(tab_n - 1));
        // Wrap forward from tab_n - 1 -> 0
        h.press_key(Key::Tab, ctrl);
        assert_eq!(h.ready().workspace.current_slot_index(), Some(0));
    }

    #[test]
    fn cmdk_and_move_palette_lock_tab_focus_on_filter_input() {
        let mut h = HeadlessShell::new();

        // Cmd+K: Tab / Shift+Tab must keep focus locked on `shell_cmdk_input`.
        h.press_key(Key::K, Modifiers::COMMAND);
        assert!(h.app.command_palette.open);
        let cmdk_edit = Id::unique("shell_cmdk_input").with("edit");
        assert!(h.ctx.memory(|m| m.has_focus(cmdk_edit)));
        let idx0 = h.app.command_palette.selected_idx;
        h.press_key(Key::Tab, Modifiers::NONE);
        assert!(
            h.ctx.memory(|m| m.has_focus(cmdk_edit)),
            "Tab inside Cmd+K must keep focus locked on filter input"
        );
        assert_ne!(h.app.command_palette.selected_idx, idx0);
        h.press_key(Key::Tab, Modifiers::SHIFT);
        assert!(
            h.ctx.memory(|m| m.has_focus(cmdk_edit)),
            "Shift+Tab inside Cmd+K must keep focus locked on filter input"
        );
        h.press_key(Key::Escape, Modifiers::NONE);

        // MovePalette: Tab / Shift+Tab must keep focus locked on `shell_move_palette` input.
        h.app.push(super::action::Action::OpenMove(vec![h.vault.alpha_id]));
        h.step(vec![]);
        h.step(vec![]);
        let move_edit = Id::unique(("shell_move_palette", "input")).with("edit");
        assert!(h.ctx.memory(|m| m.has_focus(move_edit)));
        h.press_key(Key::Tab, Modifiers::NONE);
        assert!(
            h.ctx.memory(|m| m.has_focus(move_edit)),
            "Tab inside MovePalette must keep focus locked on filter input"
        );
        h.press_key(Key::Tab, Modifiers::SHIFT);
        assert!(
            h.ctx.memory(|m| m.has_focus(move_edit)),
            "Shift+Tab inside MovePalette must keep focus locked on filter input"
        );
    }

    #[test]
    fn cmdk_inline_shortcut_capture_end_to_end_in_shell_keeps_palette_open_on_esc_and_bind() {
        let mut h = HeadlessShell::new();
        h.press_key(Key::K, Modifiers::COMMAND);
        assert!(h.app.command_palette.open);

        // Opt+Enter starts capture on the selected command without closing the palette.
        h.press_key(Key::Enter, Modifiers::ALT);
        let target_cmd = h
            .app
            .command_palette
            .capturing
            .expect("Opt+Enter must arm inline shortcut capture");
        assert!(h.app.command_palette.open);

        // Escape cancels capture WITHOUT process_keys closing the Command Palette.
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.command_palette.open, "Esc during capture must keep Cmd+K open");
        assert!(h.app.command_palette.capturing.is_none());

        // Re-arm and bind Cmd+Shift+Y -> updates app.settings.keymap, keeps palette open & focused.
        h.press_key(Key::Enter, Modifiers::ALT);
        assert_eq!(h.app.command_palette.capturing, Some(target_cmd));
        h.press_key(Key::Y, Modifiers::COMMAND | Modifiers::SHIFT);
        assert!(h.app.command_palette.open);
        assert!(h.app.command_palette.capturing.is_none());
        let km = super::commands::Keymap::with_overrides(&h.app.settings.keymap);
        assert_eq!(km.chord(target_cmd), Some(super::commands::KeyChord::cmd_shift("Y")));

        // Second Escape (outside capture) closes the palette cleanly.
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(!h.app.command_palette.open);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_ime_snapshot_tracks_command_palette_text_input_and_markdown_marked_range() {
        let mut h = HeadlessShell::new();
        let mut cache_key = None;

        // 1. Open Command Palette (an `lb-ui::controls::text_input`) and type + start preedit.
        h.press_key(Key::K, Modifiers::COMMAND);
        assert!(h.app.command_palette.open);
        h.step(vec![Event::Ime(egui::ImeEvent::Commit("Hi 🚀 ".into()))]);
        h.step(vec![Event::Ime(egui::ImeEvent::Preedit {
            text: "open".into(),
            active_range_chars: None,
        })]);

        let snap = h
            .app
            .macos_ime_snapshot(&h.ctx, &mut cache_key)
            .expect("snapshot must update")
            .expect("focused command palette input must publish MacosImeSnapshot");
        assert_eq!(snap.window_text, "Hi 🚀 open");
        // "Hi 🚀 " is 6 UTF-16 code units, "open" is 4 -> marked_range = (6, 4), caret = 10.
        assert_eq!(snap.marked_range, Some((6, 4)));
        assert_eq!((snap.selected_start, snap.selected_len), (10, 0));

        // Unchanged next query hits cache (`None`).
        assert_eq!(h.app.macos_ime_snapshot(&h.ctx, &mut cache_key), None);

        // 2. Close Command Palette and verify Markdown note publishes `marked_range` too.
        h.press_key(Key::Escape, Modifiers::NONE);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(!h.app.command_palette.open);

        h.app.push(super::action::Action::OpenFile(h.vault.alpha_id));
        h.step(vec![]);
        h.step(vec![]);
        h.app.sidebar_focused = false;
        h.step(vec![Event::Ime(egui::ImeEvent::Preedit {
            text: "dictated".into(),
            active_range_chars: None,
        })]);
        let note_snap = h
            .app
            .macos_ime_snapshot(&h.ctx, &mut cache_key)
            .expect("note snapshot must update")
            .expect("focused markdown note must publish MacosImeSnapshot");
        assert!(note_snap.marked_range.is_some(), "note snapshot must expose active marked_range");
        assert_eq!(note_snap.marked_range.unwrap().1, "dictated".encode_utf16().count());
    }
}
