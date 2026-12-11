//! Shell action vocabulary — one door into `ShellApp::apply`.

use lb::Uuid;
use std::path::PathBuf;

/// Smart destination opened in the unified Folder/Search tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceSmartView {
    Recents,
    Shared,
    Archive,
}

impl WorkspaceSmartView {
    pub fn title(self) -> &'static str {
        match self {
            Self::Recents => "Recents",
            Self::Shared => "Shared with me",
            Self::Archive => "Archive",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Recents => "Recently edited documents across your vault",
            Self::Shared => "Files and folders shared with you",
            Self::Archive => "Archived files and folders",
        }
    }
}

/// Settings rail — Account · Storage · App · Editor · Shortcuts · Debug.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsCat {
    Account,
    Storage,
    App,
    Editor,
    Shortcuts,
    Debug,
}

impl SettingsCat {
    pub const ALL: [Self; 6] = [
        Self::Account,
        Self::Storage,
        Self::App,
        Self::Editor,
        Self::Shortcuts,
        Self::Debug,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Storage => "Storage",
            Self::App => "App",
            Self::Editor => "Editor",
            Self::Shortcuts => "Shortcuts",
            Self::Debug => "Debug",
        }
    }

    pub fn icon(self) -> &'static str {
        use crate::components::phosphor;
        match self {
            Self::Account => phosphor::USER,
            Self::Storage => phosphor::CHART_PIE_SLICE,
            Self::App => phosphor::GEAR,
            Self::Editor => phosphor::MARKDOWN_LOGO,
            Self::Shortcuts => phosphor::COMMAND,
            Self::Debug => phosphor::CODE,
        }
    }
}

/// Username field / staged-person lookup state (share invite).
/// `Found` = that username exists and can be invited.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShareLookup {
    #[default]
    Idle,
    Checking,
    Found,
    NotFound,
    Error(String),
}

/// Create-account username availability (signed-out `username_exists`).
/// `Available` = name is free; `Taken` = already claimed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OnboardLookup {
    #[default]
    Idle,
    /// Request in flight. `then_submit`: Create was pressed; submit once it lands available.
    Checking {
        then_submit: bool,
    },
    Available,
    Taken,
    Error(String),
}

/// One person in the multi-add stage (batch invite, one access mode for all).
#[derive(Clone, Debug)]
pub struct ShareStaged {
    pub username: String,
    pub lookup: ShareLookup,
}

/// Open sheet state. **Not `Clone`:** live edit strings must not be snapshotted
/// each frame for `Field` (in-place modal fields). Copy cheap identity by value.
#[derive(Debug)]
pub enum Modal {
    Settings {
        cat: SettingsCat,
    },
    Delete {
        ids: Vec<Uuid>,
    },
    /// Share sheet: access list + multi-add stage + one access mode for the batch.
    Share {
        id: Uuid,
        /// Trailing field text (incomplete token after last comma).
        query: String,
        /// 0 = Can edit (Write), 1 = Can view (Read) for everyone in the stage.
        mode: usize,
        /// People to invite on Share (comma / paste accumulates here).
        staged: Vec<ShareStaged>,
        /// Lookup for the current field token only.
        lookup: ShareLookup,
        /// Last field query we ran verify against.
        lookup_for: String,
        err: Option<String>,
    },
    /// Multi-step create sheet (type → name → location).
    Create {
        name: String,
        kind: CreateKind,
        /// Destination parent (resolved from the selected location plate).
        parent: Option<Uuid>,
        loc: CreateLoc,
        /// Document to create next to: (parent folder, document name).
        /// Shown whenever a document tab is open or Create was invoked on a file.
        alongside: Option<(Uuid, String)>,
        /// Folder from Choose… / folder-context Create. Independent of `loc`.
        /// Never the account root — Home is its own plate.
        chosen: Option<Uuid>,
        /// Nested folder list for "Choose…".
        picking: bool,
        error: Option<String>,
        /// User edited the name — stop auto-refreshing when kind/loc changes.
        name_dirty: bool,
    },
    Move {
        ids: Vec<Uuid>,
        dest: Option<Uuid>,
    },
    /// Rename sheet: editable **stem**; optional static extension (create-style).
    Rename {
        id: Uuid,
        /// Editable buffer (stem only when `ext` is set).
        name: String,
        /// Trailing extension including the dot (e.g. `".md"`). Not in the field.
        ext: Option<String>,
    },
    /// Accept pending share: pick parent folder.
    AcceptShare {
        id: Uuid,
        name: String,
        dest: Option<Uuid>,
    },
    /// Decline pending share (confirm first — not a remote delete).
    DeclineShare {
        id: Uuid,
        name: String,
    },
    /// Import dropped/picked files: pick parent folder.
    ImportParent {
        paths: Vec<PathBuf>,
        dest: Option<Uuid>,
        /// What importing into `dest` would do, recomputed when `dest` changes.
        plan: Option<workspace_rs::import::ImportPlan>,
        /// A plan being worked out; it replaces `plan` when it arrives.
        planning:
            Option<std::sync::mpsc::Receiver<Result<workspace_rs::import::ImportPlan, String>>>,
    },
    /// Unified secret-key backup sheet (QR code | 24 words).
    BackupKey(BackupKeyState),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OnboardStep {
    #[default]
    Welcome,
    Create,
    Import,
    ImportSyncing,
    /// Create-only experiment (`OnboardLook::Show`): accent + font preview.
    Look,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BackupKeyTab {
    #[default]
    Qr,
    Phrase,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BackupKeyState {
    pub tab: BackupKeyTab,
    pub qr_revealed: bool,
    pub qr_ever_revealed: bool,
    pub compact_key_copied: bool,
    pub phrase_revealed: bool,
    pub phrase_ever_revealed: bool,
    pub phrase_copied: bool,
}

impl BackupKeyState {
    pub fn can_complete(&self) -> bool {
        match self.tab {
            BackupKeyTab::Qr => self.qr_ever_revealed || self.compact_key_copied,
            BackupKeyTab::Phrase => self.phrase_ever_revealed || self.phrase_copied,
        }
    }
}

/// Upgrade page stages: review plan, pay on Stripe's page, then Premium.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UpgradeStage {
    #[default]
    Choose,
    /// Stripe Checkout is open in the browser; Premium arrives with the account.
    Browser,
    Done,
}

/// Create-sheet file type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CreateKind {
    #[default]
    Note,
    Thread,
    Drawing,
    Folder,
    Other,
}

impl CreateKind {
    pub const ALL: [CreateKind; 5] = [
        CreateKind::Note,
        CreateKind::Thread,
        CreateKind::Drawing,
        CreateKind::Folder,
        CreateKind::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Thread => "Thread",
            Self::Drawing => "Drawing",
            Self::Folder => "Folder",
            Self::Other => "Other",
        }
    }

    pub fn ext(self) -> Option<&'static str> {
        match self {
            Self::Note => Some(".md"),
            Self::Thread => Some(".thread"),
            Self::Drawing => Some(".svg"),
            Self::Folder | Self::Other => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Note => 0,
            Self::Thread => 1,
            Self::Drawing => 2,
            Self::Folder => 3,
            Self::Other => 4,
        }
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Note)
    }
}

/// Where the new file will land.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CreateLoc {
    #[default]
    Root,
    Alongside,
    Custom,
}

/// App-level intents. Widgets only enqueue; `apply` mutates.
#[derive(Clone, Debug)]
pub enum Action {
    ToggleSidebar,
    SelectFile(Uuid),
    /// Replace selection with ids (multi-select).
    SetSelection(Vec<Uuid>),
    ToggleSelect(Uuid),
    /// Shift-click: select range from anchor to id.
    SelectRange(Uuid),
    ToggleExpand(Uuid),
    ExpandSubtree(Uuid),
    CollapseSubtree(Uuid),
    OpenFile(Uuid),
    /// Open document in a new tab.
    OpenFileNewTab(Uuid),
    /// Open document scrolled/selected to a search hit byte range.
    OpenFileAtRange {
        id: Uuid,
        range: std::ops::Range<usize>,
        new_tab: bool,
    },
    /// Follow a vault link inside content (preserves `#heading` fragment; in-place unless `new_tab`).
    FollowVaultLink {
        id: Uuid,
        heading: Option<String>,
        new_tab: bool,
    },
    /// Open a folder in a new first-class Folder Tab.
    OpenFolderNewTab(Uuid),
    /// Open a new first-class Folder Tab (at vault root / active folder).
    NewFolderTab,
    /// Open the file an `lb://` link from outside the app names, once the
    /// account loads, syncing first if this device hasn't seen it.
    OpenLink(String),
    /// Per-tab workspace history (same as mobile `nav_back` / `nav_forward`).
    NavBack,
    NavForward,
    /// Show or hide the sidecar beside the current note.
    ToggleSidecar,
    /// Show files with a rendered form as source, or rendered again.
    ToggleSource,
    /// Open documents (filters folders). Multi: first reuses tab path unless
    /// `new_tab`; further docs always open as new tabs.
    OpenDocuments {
        ids: Vec<Uuid>,
        new_tab: bool,
    },
    SelectTab(usize),
    CloseTab(usize),
    /// Close every tab except `keep` (workspace `close_other_tabs`).
    CloseOtherTabs(usize),
    CloseTabsToLeft(usize),
    CloseTabsToRight(usize),
    CloseAllTabs,
    /// LIFO restore of most recently closed tab.
    ReopenClosedTab,
    /// Drag-reorder in the shell tab strip. `dst` is insert-before index in
    /// **pre-remove** coordinates (drop left of tab `i` → `dst = i`; drop right
    /// → `dst = i + 1`). No-ops when `dst == src` or `dst == src + 1`.
    ReorderTab {
        src: usize,
        dst: usize,
    },
    OpenSettings,
    CloseModal,
    SetSettingsCat(SettingsCat),
    OpenDelete(Vec<Uuid>),
    ConfirmDelete,
    /// Archive files/folders immediately with Undo toast (`D1`).
    ArchiveFiles(Vec<Uuid>),
    /// Restore archived files/folders back to their original location.
    UnarchiveFiles(Vec<Uuid>),
    /// Move archived file(s)/folder(s) to Home (vault root) and unarchive them.
    RestoreToHome(Vec<Uuid>),
    /// Inspect an archived folder inside Archive browse mode.
    OpenArchivedFolder(Uuid),
    /// Set (`Some`) or clear/inherit (`None`) explicit file/folder color.
    SetFileColor(Vec<Uuid>, Option<lb::model::file::FileColor>),
    /// Update the optional `dev_sidecar` URL in Settings (empty / `None` disables it).
    SetDevSidecarUrl(Option<String>),
    OpenShare(Uuid),
    /// Field text already on `Modal::Share.query`; stage commas + local-known stamp.
    ShareQuery,
    ShareMode(usize),
    /// Debounced existence check for the **field** token.
    ShareVerify,
    /// ⏎ in the field: stage the current token (like a comma), do not invite.
    ShareStageField,
    /// Share all Found staged people (+ Found field token) with the sheet mode.
    /// Keyboard: ⌘⏎ / Ctrl+⏎ (plain ⏎ stages instead).
    ShareInvite,
    /// Drop someone from the multi-add stage (chip dismiss).
    ShareUnstage(String),
    ShareRemove(String),
    /// Open create sheet. Folder-context fills `folder` and selects Choose;
    /// file-context fills `alongside` and selects that plate (Choose stays empty).
    /// Chrome / ⌘N leaves both None and follows the open document tab.
    OpenCreate {
        folder: Option<Uuid>,
        alongside: Option<Uuid>,
        is_folder: bool,
    },
    CreateAt {
        folder: Option<Uuid>,
        alongside: Option<Uuid>,
        kind: CreateKind,
    },
    CreateSetKind(CreateKind),
    CreateSetLoc(CreateLoc),
    /// Expand/collapse the full folder browser under Location.
    CreateSetPicking(bool),
    CreatePickFolder(Uuid),
    ConfirmCreate,
    OpenMove(Vec<Uuid>),
    MoveSelect(Uuid),
    ConfirmMove,
    /// Create a new subfolder under `parent` and move `ids` directly into it (`M1`).
    MoveToNewFolder {
        ids: Vec<Uuid>,
        parent: Uuid,
        name: String,
    },
    OpenRename(Uuid),
    ConfirmRename,
    /// Commit active Object Bar inline rename (`R1`).
    CommitInlineRename,
    /// Cancel active Object Bar inline rename (`R1`).
    CancelInlineRename,
    /// Undo the most recent rename and restore any rewritten backlinks via v3 version history (`R1`).
    UndoLastRename,
    OpenAcceptShare {
        id: Uuid,
        name: String,
    },
    AcceptShareDest(Uuid),
    /// Shared with me is on screen: clears the titlebar dot.
    MarkSharesSeen,
    ConfirmAcceptShare,
    /// Create a new subfolder under `parent` and file an incoming share into it (`M1`).
    AcceptShareToNewFolder {
        id: Uuid,
        share_name: String,
        parent: Uuid,
        folder_name: String,
    },
    /// Open decline confirm sheet.
    OpenDeclineShare {
        id: Uuid,
        name: String,
    },
    /// Confirmed decline (delete pending share link only).
    ConfirmDeclineShare(Uuid),
    OpenHelp,
    /// Customize or unbind a command shortcut (`None` unbinds).
    SetShortcut(super::commands::CommandId, Option<super::commands::KeyChord>),
    /// Restore a single command shortcut to its default.
    ResetShortcut(super::commands::CommandId),
    /// Restore all customized keyboard shortcuts to defaults.
    ResetAllShortcuts,
    OnboardSetStep(OnboardStep),
    /// Toggle between 24-word grid and single-field compact key mode on Sign in.
    OnboardToggleCompact(bool),
    /// Debounced create-username availability (share-style network verify).
    OnboardVerifyUname,
    /// Submit the active onboarding step (Create, Import, or Look).
    OnboardSubmit,
    /// Finish `Choose a look` (Create-only experiment) and create the account.
    OnboardFinishLook,
    /// Retry initial sync after Sign in authenticated the account.
    OnboardRetryImportSync,
    /// Open unified `Back up your secret key` sheet.
    OpenBackupKey,
    BackupKeySetTab(BackupKeyTab),
    BackupKeyRevealQr,
    BackupKeyHideQr,
    BackupKeyCopyCompactKey,
    BackupKeyRevealPhrase,
    BackupKeyHidePhrase,
    BackupKeyCopyPhrase,
    /// Backup confirmed (QR/compact key revealed or copied, or 24 words revealed/copied); retires nudge.
    BackupKeyComplete,
    RequestSync,
    TogglePin(Uuid),
    /// Toggle pin on each id (own state).
    TogglePinMany(Vec<Uuid>),
    /// Drag-drop: move ids into parent.
    MoveInto {
        ids: Vec<Uuid>,
        parent: Uuid,
    },
    /// Document-only; folders skipped (`FileNotDocument`).
    Duplicate(Vec<Uuid>),
    /// Export each id into one picked destination folder.
    Export(Vec<Uuid>),
    /// Write a note as a PDF where the user picks.
    ExportPdf(Uuid),
    /// Copy a place's link to the OS clipboard, a file's as its external URL.
    CopyLink(workspace_rs::tab::Place),
    /// Show the Files pane with the file selected and scrolled into view.
    RevealInFiles(Uuid),
    Import,
    ImportPaths {
        paths: Vec<PathBuf>,
        parent: Uuid,
    },
    /// Dropped files: pick parent folder first.
    OpenImportParent {
        paths: Vec<PathBuf>,
    },
    ImportParentSelect(Uuid),
    ConfirmImportParent,
    /// Leave a kind of file out of the import (or bring it back).
    ImportSkipKind(workspace_rs::import::Kind),
    /// Hold the open import, upgrade, and offer it again with room for everything.
    ImportUpgrade,
    /// A plan for the open import finished.
    ImportPlanned(Result<workspace_rs::import::ImportPlan, String>),
    /// The account's cap grew past the one a held import was waiting on.
    ImportResume,
    /// Reveal the folder an import made.
    ImportShow(Uuid),
    ImportDismiss,
    /// Toggle Replace vs Keep for a colliding file in the non-blocking `I2` Transfer Tray.
    ImportTraySetReplace {
        path: PathBuf,
        replace: bool,
    },
    /// Commit the resolved `I2` Transfer Tray import plan.
    ImportTrayConfirm,
    /// Cancel a pending `I2` Transfer Tray plan or conflict resolution.
    ImportTrayCancel,
    /// `None` keeps the last search's mode.
    OpenSearch(Option<workspace_rs::search::SearchType>),
    /// Open cancel-subscription confirm.
    CancelSubscription,
    ConfirmCancelSub,
    SetThemeMode(crate::components::ModePreference),
    SetThemeFamily(crate::components::ThemeFamily),
    /// Shows a family without saving it; `None` shows the saved theme again.
    PreviewThemeFamily(Option<crate::components::ThemeFamily>),
    SetThemeAccent(workspace_rs::theme::palette_v2::Palette),
    /// Shows an accent hue without saving it; `None` restores the saved theme.
    PreviewThemeAccent(Option<workspace_rs::theme::palette_v2::Palette>),
    /// An installed family for notes' text; `None` is the platform's.
    SetTextFont(Option<String>),
    /// Shows a text font without saving it; `None` restores the saved choice.
    PreviewTextFont(Option<Option<String>>),
    /// An installed family for notes' code; `None` is the platform's.
    SetCodeFont(Option<String>),
    SetPrefLinkPreviews(bool),
    /// Misspelled words are marked, from now on.
    SetPrefSpellCheck(bool),
    SetPrefColumnWidth(f32),
    /// Renames and moves update the links they'd break, from now on.
    SetPrefUpdateLinks(bool),
    SetPrefOpenInNewTab(bool),
    SetPrefSidebarUsage(bool),
    SetPrefCollapsedSidebar(crate::settings::CollapsedSidebarStyle),

    /// Linux only — persisted; takes effect after restart.
    SetPrefAllowWayland(bool),
    /// The checklist card's action: open the secret-key backup sheet.
    NudgeAccept,
    /// Settings → Account: show 24-word phrase in-content.
    RevealPhrase,
    /// Settings → Account: show account key QR in-content.
    OpenAccountQr,
    /// Close in-content Account panel (phrase / QR / manage) — Esc / Back.
    HideAccountKey,
    CopyPhrase,
    CopyCompactKey,
    RevealDebugInfo,
    HideDebugInfo,
    /// Kick off background `Lb::debug_info` if idle (Debug settings tab).
    EnsureDebugInfo,
    /// Force-regenerate debug info JSON.
    RefreshDebugInfo,
    /// Copy ready debug info to the OS clipboard.
    CopyDebugInfo,
    /// Open the upgrade page (free tier).
    OpenUpgrade,
    UpgradeBack,
    /// Open Stripe Checkout in the browser.
    UpgradeCheckout,
    UpgradeDone,
    /// Open Stripe's billing portal (card, invoices, cancel).
    ManageBilling,
    OpenLogout,
    LogoutAck(bool),
    ConfirmLogout,
    OpenDeleteAccount,
    ConfirmDeleteAccount,
    /// Sidebar Create chip / ⌘N — open create sheet (default Note).
    Create,
    /// Sidebar `+` menu — open create sheet pre-selected to a specific file kind.
    OpenCreateKind(CreateKind),
    /// Open Recents / Shared / Folder in the workspace while keeping the sidebar tree anchored.
    OpenWorkspaceView(WorkspaceSmartView),
    /// Open a folder directly in the workspace Folder View.
    OpenFolder(Uuid),
    /// Open a folder's `FA2` Dominant-Folder Multi-Hue Activity View.
    OpenFolderActivity(Uuid),
    /// Open a folder's Mind Map view in-place from the `SW2` switcher.
    OpenFolderMindMap(Uuid),
    /// Open a document's Video-Crop File History Diff View (`Destination::FileHistory`).
    OpenFileHistory {
        id: Uuid,
        from: Option<u64>,
        to: Option<u64>,
    },
    /// Exit the active File History view back to the document in place.
    CloseFileHistory(Uuid),
    /// Restore a document to historical bytes off-thread, offering Undo to `prev_bytes`.
    RestoreFileRevision {
        id: Uuid,
        bytes: Vec<u8>,
        prev_bytes: Vec<u8>,
        label: String,
    },
    /// Undo a recent history restore back to the pre-restore bytes off-thread.
    UndoFileRestore {
        id: Uuid,
        bytes: Vec<u8>,
    },
    /// Jump up to the active document or folder's enclosing parent folder.
    OpenParentFolder,
    /// Toggle the persisted `Aa` formatting bar preference.
    ToggleFormattingBar,
    /// Open or close the `⌘K` contextual command palette (centered).
    ToggleCommandPalette,
    /// Open or close the unified searchable Actions panel anchored under `•••`.
    ToggleActionsMenu(egui::Rect),
    /// Return from Recents / Shared / Folder workspace view back to open tabs.
    CloseWorkspaceView,
    /// Open native file picker off-thread to attach file(s) to `doc_id`.
    AttachFilePick(Uuid),
    /// Attach local disk file paths to `doc_id` off-thread (optionally inserting markdown links).
    AttachPaths {
        doc_id: Uuid,
        paths: Vec<PathBuf>,
        insert_link: bool,
    },
    /// Attach in-memory bytes (e.g. clipboard image paste) to `doc_id` off-thread.
    AttachBytes {
        doc_id: Uuid,
        name: Option<String>,
        bytes: Vec<u8>,
        insert_link: bool,
    },
    /// Insert an existing attachment's markdown link into `doc_id` at the current selection.
    InsertAttachmentLink {
        doc_id: Uuid,
        attachment_id: Uuid,
    },
    /// Delete a single attachment file from `doc_id`'s attachments folder.
    DeleteAttachment {
        doc_id: Uuid,
        attachment_id: Uuid,
    },
    /// Delete all unreferenced attachment files for `doc_id`.
    RemoveUnusedAttachments {
        doc_id: Uuid,
        ids: Vec<Uuid>,
    },
    /// Toggle the `AT1` Attachments popover for `doc_id`.
    ToggleAttachmentsPopover(Uuid),
    /// Toggle the `U1` right sidecar directly to the `Comments` tab.
    ToggleComments,
    /// Start a new document or thread comment anchored to the current selection (or doc-level).
    AddComment,
    /// Copy a permanent `lb://<thread_id>#msg=<turn_id>[:~:text=…]` deep-link and show a quiet toast.
    CopyThreadMessageLink {
        thread_id: Uuid,
        turn_id: Uuid,
        text_fragment: Option<workspace_rs::tab::TextFragmentSpec>,
    },
    /// Smoothly scroll a `.thread` tab to `turn_id` with a warm-amber arrival wash.
    JumpToThreadTurn {
        thread_id: Uuid,
        turn_id: Uuid,
    },
    /// Smoothly scroll a `.thread` tab to `turn_id` and highlight an exact W3C Text-Fragment span.
    JumpToThreadTurnFragment {
        thread_id: Uuid,
        turn_id: Uuid,
        text_fragment: Option<workspace_rs::tab::TextFragmentSpec>,
    },
    /// Dismiss the active `#msg=<N>` deep-link chip in the Object Bar.
    ClearActiveMessageLink,
    SaveAll,
}

impl Action {
    /// Variant name only — safe for traces (no paths, secrets, or ids).
    pub fn name(&self) -> &'static str {
        match self {
            Self::ToggleSidebar => "ToggleSidebar",
            Self::SelectFile(_) => "SelectFile",
            Self::SetSelection(_) => "SetSelection",
            Self::ToggleSelect(_) => "ToggleSelect",
            Self::SelectRange(_) => "SelectRange",
            Self::ToggleExpand(_) => "ToggleExpand",
            Self::ExpandSubtree(_) => "ExpandSubtree",
            Self::CollapseSubtree(_) => "CollapseSubtree",
            Self::OpenFile(_) => "OpenFile",
            Self::OpenFileNewTab(_) => "OpenFileNewTab",
            Self::OpenFileAtRange { .. } => "OpenFileAtRange",
            Self::FollowVaultLink { .. } => "FollowVaultLink",
            Self::OpenFolderNewTab(_) => "OpenFolderNewTab",
            Self::NewFolderTab => "NewFolderTab",
            Self::OpenLink(_) => "OpenLink",
            Self::NavBack => "NavBack",
            Self::NavForward => "NavForward",
            Self::ToggleSidecar => "ToggleSidecar",
            Self::ToggleSource => "ToggleSource",
            Self::OpenDocuments { .. } => "OpenDocuments",
            Self::SelectTab(_) => "SelectTab",
            Self::CloseTab(_) => "CloseTab",
            Self::CloseOtherTabs(_) => "CloseOtherTabs",
            Self::CloseTabsToLeft(_) => "CloseTabsToLeft",
            Self::CloseTabsToRight(_) => "CloseTabsToRight",
            Self::CloseAllTabs => "CloseAllTabs",
            Self::ReopenClosedTab => "ReopenClosedTab",
            Self::ReorderTab { .. } => "ReorderTab",
            Self::OpenSettings => "OpenSettings",
            Self::CloseModal => "CloseModal",
            Self::SetSettingsCat(_) => "SetSettingsCat",
            Self::OpenDelete(_) => "OpenDelete",
            Self::ConfirmDelete => "ConfirmDelete",
            Self::ArchiveFiles(_) => "ArchiveFiles",
            Self::UnarchiveFiles(_) => "UnarchiveFiles",
            Self::RestoreToHome(_) => "RestoreToHome",
            Self::OpenArchivedFolder(_) => "OpenArchivedFolder",
            Self::SetFileColor(_, _) => "SetFileColor",
            Self::SetDevSidecarUrl(_) => "SetDevSidecarUrl",
            Self::OpenShare(_) => "OpenShare",
            Self::ShareQuery => "ShareQuery",
            Self::ShareMode(_) => "ShareMode",
            Self::ShareVerify => "ShareVerify",
            Self::ShareStageField => "ShareStageField",
            Self::ShareInvite => "ShareInvite",
            Self::ShareUnstage(_) => "ShareUnstage",
            Self::ShareRemove(_) => "ShareRemove",
            Self::OpenCreate { .. } => "OpenCreate",
            Self::CreateAt { .. } => "CreateAt",
            Self::CreateSetKind(_) => "CreateSetKind",
            Self::CreateSetLoc(_) => "CreateSetLoc",
            Self::CreateSetPicking(_) => "CreateSetPicking",
            Self::CreatePickFolder(_) => "CreatePickFolder",
            Self::ConfirmCreate => "ConfirmCreate",
            Self::OpenMove(_) => "OpenMove",
            Self::MoveSelect(_) => "MoveSelect",
            Self::ConfirmMove => "ConfirmMove",
            Self::MoveToNewFolder { .. } => "MoveToNewFolder",
            Self::OpenRename(_) => "OpenRename",
            Self::ConfirmRename => "ConfirmRename",
            Self::CommitInlineRename => "CommitInlineRename",
            Self::CancelInlineRename => "CancelInlineRename",
            Self::UndoLastRename => "UndoLastRename",
            Self::OpenAcceptShare { .. } => "OpenAcceptShare",
            Self::AcceptShareDest(_) => "AcceptShareDest",
            Self::MarkSharesSeen => "MarkSharesSeen",
            Self::ConfirmAcceptShare => "ConfirmAcceptShare",
            Self::AcceptShareToNewFolder { .. } => "AcceptShareToNewFolder",
            Self::OpenDeclineShare { .. } => "OpenDeclineShare",
            Self::ConfirmDeclineShare(_) => "ConfirmDeclineShare",
            Self::OpenHelp => "OpenHelp",
            Self::SetShortcut(_, _) => "SetShortcut",
            Self::ResetShortcut(_) => "ResetShortcut",
            Self::ResetAllShortcuts => "ResetAllShortcuts",
            Self::OnboardSetStep(_) => "OnboardSetStep",
            Self::OnboardToggleCompact(_) => "OnboardToggleCompact",
            Self::OnboardVerifyUname => "OnboardVerifyUname",
            Self::OnboardSubmit => "OnboardSubmit",
            Self::OnboardFinishLook => "OnboardFinishLook",
            Self::OnboardRetryImportSync => "OnboardRetryImportSync",
            Self::OpenBackupKey => "OpenBackupKey",
            Self::BackupKeySetTab(_) => "BackupKeySetTab",
            Self::BackupKeyRevealQr => "BackupKeyRevealQr",
            Self::BackupKeyHideQr => "BackupKeyHideQr",
            Self::BackupKeyCopyCompactKey => "BackupKeyCopyCompactKey",
            Self::BackupKeyRevealPhrase => "BackupKeyRevealPhrase",
            Self::BackupKeyHidePhrase => "BackupKeyHidePhrase",
            Self::BackupKeyCopyPhrase => "BackupKeyCopyPhrase",
            Self::BackupKeyComplete => "BackupKeyComplete",
            Self::RequestSync => "RequestSync",
            Self::TogglePin(_) => "TogglePin",
            Self::TogglePinMany(_) => "TogglePinMany",
            Self::MoveInto { .. } => "MoveInto",
            Self::Duplicate(_) => "Duplicate",
            Self::Export(_) => "Export",
            Self::ExportPdf(_) => "ExportPdf",
            Self::CopyLink(_) => "CopyLink",
            Self::RevealInFiles(_) => "RevealInFiles",
            Self::Import => "Import",
            Self::ImportPaths { .. } => "ImportPaths",
            Self::OpenImportParent { .. } => "OpenImportParent",
            Self::ImportParentSelect(_) => "ImportParentSelect",
            Self::ConfirmImportParent => "ConfirmImportParent",
            Self::ImportSkipKind(_) => "ImportSkipKind",
            Self::ImportUpgrade => "ImportUpgrade",
            Self::ImportPlanned(_) => "ImportPlanned",
            Self::ImportResume => "ImportResume",
            Self::ImportShow(_) => "ImportShow",
            Self::ImportDismiss => "ImportDismiss",
            Self::ImportTraySetReplace { .. } => "ImportTraySetReplace",
            Self::ImportTrayConfirm => "ImportTrayConfirm",
            Self::ImportTrayCancel => "ImportTrayCancel",
            Self::OpenSearch(_) => "OpenSearch",
            Self::CancelSubscription => "CancelSubscription",
            Self::ConfirmCancelSub => "ConfirmCancelSub",
            Self::SetThemeMode(_) => "SetThemeMode",
            Self::SetThemeFamily(_) => "SetThemeFamily",
            Self::PreviewThemeFamily(_) => "PreviewThemeFamily",
            Self::SetThemeAccent(_) => "SetThemeAccent",
            Self::PreviewThemeAccent(_) => "PreviewThemeAccent",
            Self::SetTextFont(_) => "SetTextFont",
            Self::PreviewTextFont(_) => "PreviewTextFont",
            Self::SetCodeFont(_) => "SetCodeFont",
            Self::SetPrefLinkPreviews(_) => "SetPrefLinkPreviews",
            Self::SetPrefSpellCheck(_) => "SetPrefSpellCheck",
            Self::SetPrefColumnWidth(_) => "SetPrefColumnWidth",
            Self::SetPrefUpdateLinks(_) => "SetPrefUpdateLinks",
            Self::SetPrefOpenInNewTab(_) => "SetPrefOpenInNewTab",
            Self::SetPrefSidebarUsage(_) => "SetPrefSidebarUsage",
            Self::SetPrefCollapsedSidebar(_) => "SetPrefCollapsedSidebar",
            Self::SetPrefAllowWayland(_) => "SetPrefAllowWayland",
            Self::NudgeAccept => "NudgeAccept",
            Self::RevealPhrase => "RevealPhrase",
            Self::OpenAccountQr => "OpenAccountQr",
            Self::HideAccountKey => "HideAccountKey",
            Self::CopyPhrase => "CopyPhrase",
            Self::CopyCompactKey => "CopyCompactKey",
            Self::RevealDebugInfo => "RevealDebugInfo",
            Self::HideDebugInfo => "HideDebugInfo",
            Self::EnsureDebugInfo => "EnsureDebugInfo",
            Self::RefreshDebugInfo => "RefreshDebugInfo",
            Self::CopyDebugInfo => "CopyDebugInfo",
            Self::OpenUpgrade => "OpenUpgrade",
            Self::UpgradeBack => "UpgradeBack",
            Self::UpgradeCheckout => "UpgradeCheckout",
            Self::ManageBilling => "ManageBilling",
            Self::UpgradeDone => "UpgradeDone",
            Self::OpenLogout => "OpenLogout",
            Self::LogoutAck(_) => "LogoutAck",
            Self::ConfirmLogout => "ConfirmLogout",
            Self::OpenDeleteAccount => "OpenDeleteAccount",
            Self::ConfirmDeleteAccount => "ConfirmDeleteAccount",
            Self::Create => "Create",
            Self::OpenCreateKind(_) => "OpenCreateKind",
            Self::OpenWorkspaceView(_) => "OpenWorkspaceView",
            Self::OpenFolder(_) => "OpenFolder",
            Self::OpenFolderActivity(_) => "OpenFolderActivity",
            Self::OpenFolderMindMap(_) => "OpenFolderMindMap",
            Self::OpenFileHistory { .. } => "OpenFileHistory",
            Self::CloseFileHistory(_) => "CloseFileHistory",
            Self::RestoreFileRevision { .. } => "RestoreFileRevision",
            Self::UndoFileRestore { .. } => "UndoFileRestore",
            Self::OpenParentFolder => "OpenParentFolder",
            Self::ToggleFormattingBar => "ToggleFormattingBar",
            Self::ToggleCommandPalette => "ToggleCommandPalette",
            Self::ToggleActionsMenu(_) => "ToggleActionsMenu",
            Self::CloseWorkspaceView => "CloseWorkspaceView",
            Self::AttachFilePick(_) => "AttachFilePick",
            Self::AttachPaths { .. } => "AttachPaths",
            Self::AttachBytes { .. } => "AttachBytes",
            Self::InsertAttachmentLink { .. } => "InsertAttachmentLink",
            Self::DeleteAttachment { .. } => "DeleteAttachment",
            Self::RemoveUnusedAttachments { .. } => "RemoveUnusedAttachments",
            Self::ToggleAttachmentsPopover(_) => "ToggleAttachmentsPopover",
            Self::ToggleComments => "ToggleComments",
            Self::AddComment => "AddComment",
            Self::CopyThreadMessageLink { .. } => "CopyThreadMessageLink",
            Self::JumpToThreadTurn { .. } => "JumpToThreadTurn",
            Self::JumpToThreadTurnFragment { .. } => "JumpToThreadTurnFragment",
            Self::ClearActiveMessageLink => "ClearActiveMessageLink",
            Self::SaveAll => "SaveAll",
        }
    }
}
