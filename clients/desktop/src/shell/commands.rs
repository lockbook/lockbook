//! Contextual command registry, customizable keymap, and focus-bubble scope stack.
//!
//! One source of truth feeds:
//! 1. Object Bar `•••` menus and right-click context menus (`commands_to_menu_entries`),
//! 2. Tooltip & menu shortcut labels (`Keymap::label`),
//! 3. Customizable keyboard shortcut dispatch (`Keymap::consume`),
//! 4. The `⌘K` contextual command palette (`CommandScopeStack::ranked_matches`).

use std::collections::BTreeMap;

use egui::{Context, Key, Modifiers};
use lb::Uuid;
use lb_ui::compositions::thread::machine::ThreadCommand;
use serde::{Deserialize, Serialize};
use workspace_rs::tab::{Destination, Place};

use crate::components::ds::kit::controls::MenuEntry;
use crate::components::phosphor;

use super::action::Action;

/// Stable serializable command identifier used for customizable keybindings,
/// menu dispatch, and contextual command palette ranking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandId {
    // ── Active File / Selection ──
    FileOpen,
    FileOpenNewTab,
    FilePin,
    FileRename,
    FileMove,
    FileDuplicate,
    FileShare,
    FileCopyLink,
    FileExport,
    FileExportPdf,
    FileRevealInFiles,
    FileArchive,
    FileDelete,
    FileNewAlongside,
    FileSetColor,
    AttachFile,
    ManageAttachments,

    // ── Folder View ──
    FolderOpenParent,
    FolderNewNote,
    FolderNewThread,
    FolderNewFolder,
    FolderNewDrawing,
    FolderImport,
    FolderToggleLayout,

    // ── View / Editor ──
    ViewToggleSidebar,
    ViewToggleOutline,
    ViewToggleSource,

    // ── Active Thread ──
    ThreadStopGeneration,
    ThreadSendQueuedNow,
    ThreadJumpToBottom,
    ThreadCollapseAllTraces,
    ThreadExpandAllTraces,
    ThreadCopyLastReply,
    ThreadPreviousTurn,
    ThreadNextTurn,
    ThreadApproveRequest,
    ThreadDenyRequest,
    ThreadOpenSessions,
    ThreadImportLocalArtifacts,
    ThreadToggleAutoAttachEmbeds,

    // ── Navigation / Tabs / App ──
    NavSearch,
    NavRecents,
    NavShared,
    NavArchive,
    NavCommandPalette,
    NavBack,
    NavForward,
    TabClose,
    TabReopenClosed,
    AppNewNote,
    AppNewThread,
    AppNewFolder,
    AppNewDrawing,
    AppSaveAll,
    AppSyncNow,
    AppSettings,
    AppHelp,
}

impl CommandId {
    /// Ordered list of commands shown in Settings → Shortcuts (`K1`).
    pub const ALL: [Self; 56] = [
        Self::NavCommandPalette,
        Self::NavSearch,
        Self::AppNewNote,
        Self::AppNewThread,
        Self::AppNewFolder,
        Self::AppNewDrawing,
        Self::FileOpen,
        Self::FileOpenNewTab,
        Self::FilePin,
        Self::FileRename,
        Self::FileMove,
        Self::FileDuplicate,
        Self::FileShare,
        Self::FileCopyLink,
        Self::FileExport,
        Self::FileExportPdf,
        Self::FileRevealInFiles,
        Self::FileArchive,
        Self::FileDelete,
        Self::FileNewAlongside,
        Self::AttachFile,
        Self::ManageAttachments,
        Self::FolderOpenParent,
        Self::FolderNewNote,
        Self::FolderNewThread,
        Self::FolderNewFolder,
        Self::FolderNewDrawing,
        Self::FolderImport,
        Self::FolderToggleLayout,
        Self::ViewToggleSidebar,
        Self::ViewToggleOutline,
        Self::ViewToggleSource,
        Self::ThreadStopGeneration,
        Self::ThreadSendQueuedNow,
        Self::ThreadJumpToBottom,
        Self::ThreadCollapseAllTraces,
        Self::ThreadExpandAllTraces,
        Self::ThreadCopyLastReply,
        Self::ThreadPreviousTurn,
        Self::ThreadNextTurn,
        Self::ThreadApproveRequest,
        Self::ThreadDenyRequest,
        Self::ThreadOpenSessions,
        Self::ThreadImportLocalArtifacts,
        Self::ThreadToggleAutoAttachEmbeds,
        Self::NavRecents,
        Self::NavShared,
        Self::NavArchive,
        Self::NavBack,
        Self::NavForward,
        Self::TabClose,
        Self::TabReopenClosed,
        Self::AppSaveAll,
        Self::AppSyncNow,
        Self::AppSettings,
        Self::AppHelp,
    ];

    pub const fn category(self) -> &'static str {
        match self {
            Self::FileOpen
            | Self::FileOpenNewTab
            | Self::FilePin
            | Self::FileRename
            | Self::FileMove
            | Self::FileDuplicate
            | Self::FileShare
            | Self::FileCopyLink
            | Self::FileExport
            | Self::FileExportPdf
            | Self::FileRevealInFiles
            | Self::FileArchive
            | Self::FileDelete
            | Self::FileNewAlongside
            | Self::FileSetColor
            | Self::AttachFile
            | Self::ManageAttachments => "Files",
            Self::FolderOpenParent
            | Self::FolderNewNote
            | Self::FolderNewThread
            | Self::FolderNewFolder
            | Self::FolderNewDrawing
            | Self::FolderImport
            | Self::FolderToggleLayout => "Folder",
            Self::ViewToggleSidebar
            | Self::ViewToggleOutline
            | Self::ViewToggleSource => "View",
            Self::ThreadStopGeneration
            | Self::ThreadSendQueuedNow
            | Self::ThreadJumpToBottom
            | Self::ThreadCollapseAllTraces
            | Self::ThreadExpandAllTraces
            | Self::ThreadCopyLastReply
            | Self::ThreadPreviousTurn
            | Self::ThreadNextTurn
            | Self::ThreadApproveRequest
            | Self::ThreadDenyRequest
            | Self::ThreadOpenSessions
            | Self::ThreadImportLocalArtifacts
            | Self::ThreadToggleAutoAttachEmbeds => "Thread",
            Self::NavSearch
            | Self::NavRecents
            | Self::NavShared
            | Self::NavArchive
            | Self::NavCommandPalette
            | Self::NavBack
            | Self::NavForward
            | Self::TabClose
            | Self::TabReopenClosed
            | Self::AppNewNote
            | Self::AppNewThread
            | Self::AppNewFolder
            | Self::AppNewDrawing
            | Self::AppSaveAll
            | Self::AppSyncNow
            | Self::AppSettings
            | Self::AppHelp => "Navigation & App",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::FileOpen => "Open",
            Self::FileOpenNewTab => "Open in new tab",
            Self::FilePin => "Pin / Unpin",
            Self::FileRename => "Rename",
            Self::FileMove => "Move…",
            Self::FileDuplicate => "Duplicate",
            Self::FileShare => "Share…",
            Self::FileCopyLink => "Copy link",
            Self::FileExport => "Export…",
            Self::FileExportPdf => "Export as PDF…",
            Self::FileRevealInFiles => "Reveal in Files",
            Self::FileArchive => "Archive",
            Self::FileDelete => "Delete permanently…",
            Self::FileNewAlongside => "New note alongside",
            Self::FileSetColor => "Set color",
            Self::AttachFile => "Attach File…",
            Self::ManageAttachments => "Attachments…",
            Self::FolderOpenParent => "Open parent folder",
            Self::FolderNewNote => "New note in folder",
            Self::FolderNewThread => "New thread in folder",
            Self::FolderNewFolder => "New folder",
            Self::FolderNewDrawing => "New drawing",
            Self::FolderImport => "Import files…",
            Self::FolderToggleLayout => "Switch grid / list view",
            Self::ViewToggleSidebar => "Toggle sidebar",
            Self::ViewToggleOutline => "Toggle outline",
            Self::ViewToggleSource => "Toggle Markdown source",
            Self::ThreadStopGeneration => "Stop Generation",
            Self::ThreadSendQueuedNow => "Send Queued Message Now",
            Self::ThreadJumpToBottom => "Jump to Latest Message",
            Self::ThreadCollapseAllTraces => "Collapse All Work Traces",
            Self::ThreadExpandAllTraces => "Expand All Work Traces",
            Self::ThreadCopyLastReply => "Copy Last Assistant Reply",
            Self::ThreadPreviousTurn => "Previous Turn",
            Self::ThreadNextTurn => "Next Turn",
            Self::ThreadApproveRequest => "Approve Tool Request",
            Self::ThreadDenyRequest => "Deny Tool Request",
            Self::ThreadOpenSessions => "Switch Session…",
            Self::ThreadImportLocalArtifacts => "Import Local Artifacts…",
            Self::ThreadToggleAutoAttachEmbeds => "Toggle Auto-Attach Embedded Files",
            Self::NavSearch => "Search vault",
            Self::NavRecents => "Open Recents",
            Self::NavShared => "Open Shared with me",
            Self::NavArchive => "Open Archive",
            Self::NavCommandPalette => "Actions palette",
            Self::NavBack => "Navigate back",
            Self::NavForward => "Navigate forward",
            Self::TabClose => "Close tab",
            Self::TabReopenClosed => "Reopen closed tab",
            Self::AppNewNote => "New note",
            Self::AppNewThread => "New thread",
            Self::AppNewFolder => "New folder",
            Self::AppNewDrawing => "New drawing",
            Self::AppSaveAll => "Save all",
            Self::AppSyncNow => "Sync now",
            Self::AppSettings => "Settings",
            Self::AppHelp => "Customize shortcuts",
        }
    }

    /// Static menu key string so `MenuEntry` items round-trip directly back to `CommandId`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileOpen => "file.open",
            Self::FileOpenNewTab => "file.open_new_tab",
            Self::FilePin => "file.pin",
            Self::FileRename => "file.rename",
            Self::FileMove => "file.move",
            Self::FileDuplicate => "file.duplicate",
            Self::FileShare => "file.share",
            Self::FileCopyLink => "file.copy_link",
            Self::FileExport => "file.export",
            Self::FileExportPdf => "file.export_pdf",
            Self::FileRevealInFiles => "file.reveal_in_files",
            Self::FileArchive => "file.archive",
            Self::FileDelete => "file.delete",
            Self::FileNewAlongside => "file.new_alongside",
            Self::FileSetColor => "file.set_color",
            Self::AttachFile => "file.attach_file",
            Self::ManageAttachments => "file.manage_attachments",
            Self::FolderOpenParent => "folder.open_parent",
            Self::FolderNewNote => "folder.new_note",
            Self::FolderNewThread => "folder.new_thread",
            Self::FolderNewFolder => "folder.new_folder",
            Self::FolderNewDrawing => "folder.new_drawing",
            Self::FolderImport => "folder.import",
            Self::FolderToggleLayout => "folder.toggle_layout",
            Self::ViewToggleSidebar => "view.toggle_sidebar",
            Self::ViewToggleOutline => "view.toggle_outline",
            Self::ViewToggleSource => "view.toggle_source",
            Self::ThreadStopGeneration => "thread.stop_generation",
            Self::ThreadSendQueuedNow => "thread.send_queued_now",
            Self::ThreadJumpToBottom => "thread.jump_to_bottom",
            Self::ThreadCollapseAllTraces => "thread.collapse_all_traces",
            Self::ThreadExpandAllTraces => "thread.expand_all_traces",
            Self::ThreadCopyLastReply => "thread.copy_last_reply",
            Self::ThreadPreviousTurn => "thread.previous_turn",
            Self::ThreadNextTurn => "thread.next_turn",
            Self::ThreadApproveRequest => "thread.approve_request",
            Self::ThreadDenyRequest => "thread.deny_request",
            Self::ThreadOpenSessions => "thread.open_sessions",
            Self::ThreadImportLocalArtifacts => "thread.import_local_artifacts",
            Self::ThreadToggleAutoAttachEmbeds => "thread.toggle_auto_attach_embeds",
            Self::NavSearch => "nav.search",
            Self::NavRecents => "nav.recents",
            Self::NavShared => "nav.shared",
            Self::NavArchive => "nav.archive",
            Self::NavCommandPalette => "nav.command_palette",
            Self::NavBack => "nav.back",
            Self::NavForward => "nav.forward",
            Self::TabClose => "tab.close",
            Self::TabReopenClosed => "tab.reopen_closed",
            Self::AppNewNote => "app.new_note",
            Self::AppNewThread => "app.new_thread",
            Self::AppNewFolder => "app.new_folder",
            Self::AppNewDrawing => "app.new_drawing",
            Self::AppSaveAll => "app.save_all",
            Self::AppSyncNow => "app.sync_now",
            Self::AppSettings => "app.settings",
            Self::AppHelp => "app.help",
        }
    }

    /// Corresponding [`ThreadCommand`] when this identifier is a Thread command.
    pub const fn thread_command(self) -> Option<ThreadCommand> {
        match self {
            Self::ThreadStopGeneration => Some(ThreadCommand::StopGeneration),
            Self::ThreadSendQueuedNow => Some(ThreadCommand::SendQueuedNow),
            Self::ThreadJumpToBottom => Some(ThreadCommand::JumpToBottom),
            Self::ThreadCollapseAllTraces => Some(ThreadCommand::CollapseAllTraces),
            Self::ThreadExpandAllTraces => Some(ThreadCommand::ExpandAllTraces),
            Self::ThreadCopyLastReply => Some(ThreadCommand::CopyLastReply),
            Self::ThreadPreviousTurn => Some(ThreadCommand::PreviousTurn),
            Self::ThreadNextTurn => Some(ThreadCommand::NextTurn),
            Self::ThreadApproveRequest => Some(ThreadCommand::ApproveRequest),
            Self::ThreadDenyRequest => Some(ThreadCommand::DenyRequest),
            Self::ThreadOpenSessions => Some(ThreadCommand::OpenSessions),
            Self::ThreadImportLocalArtifacts => Some(ThreadCommand::ImportLocalArtifacts),
            Self::ThreadToggleAutoAttachEmbeds => Some(ThreadCommand::ToggleAutoAttachEmbeds),
            _ => None,
        }
    }

    /// Whether this command supports assigning/rebinding a keyboard shortcut.
    pub const fn is_rebindable(self) -> bool {
        !matches!(self, Self::FileSetColor)
    }

    pub fn default_chord(self) -> Option<KeyChord> {
        match self {
            Self::FilePin => Some(KeyChord::cmd_shift("P")),
            Self::FileRename => Some(KeyChord::bare("F2")),
            Self::FileMove => Some(KeyChord::cmd_shift("M")),
            Self::FileCopyLink => Some(KeyChord::cmd_shift("C")),
            Self::FileArchive => Some(KeyChord::bare("Backspace")),
            Self::FileDelete => Some(KeyChord::cmd_shift("Backspace")),
            Self::FolderOpenParent => Some(KeyChord::cmd("ArrowUp")),
            Self::ViewToggleSidebar => Some(KeyChord::cmd("Backslash")),
            Self::ViewToggleOutline => Some(KeyChord::cmd_shift("O")),
            Self::ThreadStopGeneration => Some(KeyChord::cmd("Period")),
            Self::ThreadSendQueuedNow => Some(KeyChord::cmd_shift("Enter")),
            Self::ThreadJumpToBottom => Some(KeyChord::cmd_shift("J")),
            Self::ThreadCollapseAllTraces => Some(KeyChord::cmd_alt("OpenBracket")),
            Self::ThreadExpandAllTraces => Some(KeyChord::cmd_alt("CloseBracket")),
            Self::ThreadCopyLastReply => Some(KeyChord::cmd_shift("L")),
            Self::ThreadPreviousTurn => Some(KeyChord::cmd_alt("P")),
            Self::ThreadNextTurn => Some(KeyChord::cmd_alt("N")),
            Self::ThreadApproveRequest => Some(KeyChord::cmd_shift("Y")),
            Self::ThreadDenyRequest => Some(KeyChord::cmd_shift("R")),
            Self::NavSearch => Some(KeyChord::cmd("O")),
            Self::NavCommandPalette => Some(KeyChord::cmd("K")),
            Self::NavBack => {
                if cfg!(target_os = "macos") {
                    Some(KeyChord::cmd("OpenBracket"))
                } else {
                    Some(KeyChord::alt("ArrowLeft"))
                }
            }
            Self::NavForward => {
                if cfg!(target_os = "macos") {
                    Some(KeyChord::cmd("CloseBracket"))
                } else {
                    Some(KeyChord::alt("ArrowRight"))
                }
            }
            Self::TabClose => Some(KeyChord::cmd("W")),
            Self::TabReopenClosed => Some(KeyChord::cmd_shift("T")),
            Self::AppNewNote => Some(KeyChord::cmd("N")),
            Self::AppNewThread => Some(KeyChord::cmd_shift("N")),
            Self::AppSaveAll => Some(KeyChord::cmd("S")),
            Self::AppSettings => Some(KeyChord::cmd("Comma")),
            Self::AppHelp => Some(KeyChord::cmd("Slash")),
            _ => None,
        }
    }
}

/// Serializable keyboard shortcut chord (platform-agnostic `cmd` = ⌘ on macOS, Ctrl elsewhere).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub key: String,
    #[serde(default)]
    pub cmd: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
}

impl KeyChord {
    pub fn bare(key: &str) -> Self {
        Self { key: key.to_string(), cmd: false, shift: false, alt: false }
    }

    pub fn cmd(key: &str) -> Self {
        Self { key: key.to_string(), cmd: true, shift: false, alt: false }
    }

    pub fn cmd_shift(key: &str) -> Self {
        Self { key: key.to_string(), cmd: true, shift: true, alt: false }
    }

    pub fn cmd_alt(key: &str) -> Self {
        Self { key: key.to_string(), cmd: true, shift: false, alt: true }
    }

    pub fn alt(key: &str) -> Self {
        Self { key: key.to_string(), cmd: false, shift: false, alt: true }
    }

    /// True when `(key, modifiers)` forms a valid bindable shortcut chord
    /// (requires `Cmd`/`Ctrl` or `Alt`/`Opt`, or a function key `F1`–`F35`).
    pub fn is_valid_binding(key: Key, modifiers: Modifiers) -> bool {
        if key == Key::Escape {
            return false;
        }
        if modifiers.command || modifiers.alt {
            return true;
        }
        matches!(
            key,
            Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
                | Key::F13
                | Key::F14
                | Key::F15
                | Key::F16
                | Key::F17
                | Key::F18
                | Key::F19
                | Key::F20
                | Key::F21
                | Key::F22
                | Key::F23
                | Key::F24
                | Key::F25
                | Key::F26
                | Key::F27
                | Key::F28
                | Key::F29
                | Key::F30
                | Key::F31
                | Key::F32
                | Key::F33
                | Key::F34
                | Key::F35
        )
    }

    /// Capture a pressed key + modifiers into a serializable `KeyChord`.
    pub fn from_egui_key(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key: key.name().to_string(),
            cmd: modifiers.command,
            shift: modifiers.shift,
            alt: modifiers.alt,
        }
    }

    pub fn modifiers(&self) -> Modifiers {
        Modifiers {
            alt: self.alt,
            ctrl: false,
            shift: self.shift,
            mac_cmd: false,
            command: self.cmd,
        }
    }

    pub fn egui_key(&self) -> Option<Key> {
        Key::from_name(&self.key)
    }

    /// Format chord for tooltips, menu items, and the `⌘K` palette.
    pub fn display_label(&self) -> String {
        let key_sym = match self.key.as_str() {
            "Backslash" => "\\",
            "Slash" => "/",
            "Comma" => ",",
            "Period" => ".",
            "OpenBracket" => "[",
            "CloseBracket" => "]",
            "Backspace" => if cfg!(target_os = "macos") { "⌫" } else { "Bksp" },
            "ArrowUp" => "↑",
            "ArrowDown" => "↓",
            "ArrowLeft" => "←",
            "ArrowRight" => "→",
            "Enter" => "⏎",
            other => other,
        };
        if cfg!(target_os = "macos") {
            let mut s = String::new();
            if self.alt {
                s.push('⌥');
            }
            if self.shift {
                s.push('⇧');
            }
            if self.cmd {
                s.push('⌘');
            }
            s.push_str(key_sym);
            s
        } else {
            let mut parts = Vec::new();
            if self.cmd {
                parts.push("Ctrl");
            }
            if self.alt {
                parts.push("Alt");
            }
            if self.shift {
                parts.push("Shift");
            }
            parts.push(key_sym);
            parts.join("+")
        }
    }
}

/// Customizable keymap backed by persisted overrides (`None` explicitly unbinds a default).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap<'a> {
    overrides: Option<&'a BTreeMap<CommandId, Option<KeyChord>>>,
}

impl<'a> Keymap<'a> {
    pub fn with_overrides(overrides: &'a BTreeMap<CommandId, Option<KeyChord>>) -> Self {
        Self { overrides: Some(overrides) }
    }

    pub fn chord(&self, id: CommandId) -> Option<KeyChord> {
        if let Some(ov) = self.overrides.and_then(|m| m.get(&id)) {
            return ov.clone();
        }
        id.default_chord()
    }

    pub fn label(&self, id: CommandId) -> Option<String> {
        self.chord(id).map(|c| c.display_label())
    }

    /// True when `id`'s active binding differs from its built-in default chord.
    pub fn is_customized(&self, id: CommandId) -> bool {
        self.chord(id) != id.default_chord()
    }

    /// Find another command currently bound to `chord` (excluding `ignore`).
    pub fn conflicting_command(&self, chord: &KeyChord, ignore: CommandId) -> Option<CommandId> {
        CommandId::ALL
            .iter()
            .copied()
            .find(|&id| id != ignore && self.chord(id).as_ref() == Some(chord))
    }

    /// Consume the bound shortcut for `id` from `ctx` if pressed this frame.
    pub fn consume(&self, ctx: &Context, id: CommandId) -> bool {
        let Some(chord) = self.chord(id) else {
            return false;
        };
        let Some(key) = chord.egui_key() else {
            return false;
        };
        let want = chord.modifiers();
        // Exact modifier check on the `Event::Key` itself so `⌘⇧P` doesn't
        // accidentally fire `⌘P`, `Alt+Shift+←` reaches the editor, and quick
        // modifier releases in the same frame still fire cleanly.
        ctx.input_mut(|i| {
            let pos = i.events.iter().position(|ev| {
                matches!(
                    ev,
                    egui::Event::Key { key: k, pressed: true, modifiers: m, .. }
                        if *k == key
                            && m.command == want.command
                            && m.shift == want.shift
                            && m.alt == want.alt
                )
            });
            if let Some(idx) = pos {
                i.events.remove(idx);
                true
            } else {
                false
            }
        })
    }
}

/// One executable command emitted by an active UI scope.
#[derive(Clone, Debug)]
pub struct Command {
    pub id: CommandId,
    pub label: String,
    /// Optional name-free action title scored by fuzzy search so letters inside
    /// an interpolated filename never pollute palette matches (`L4`).
    pub search_label: Option<&'static str>,
    pub icon: Option<&'static str>,
    pub landmark: bool,
    pub keywords: &'static str,
    pub destructive: bool,
    pub separator_before: bool,
    pub action: Action,
}

impl Command {
    pub fn new(
        id: CommandId, label: impl Into<String>, icon: Option<&'static str>, landmark: bool,
        keywords: &'static str, action: Action,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            search_label: None,
            icon,
            landmark,
            keywords,
            destructive: false,
            separator_before: false,
            action,
        }
    }

    pub fn with_search_label(mut self, search_label: &'static str) -> Self {
        self.search_label = Some(search_label);
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub fn with_separator(mut self) -> Self {
        self.separator_before = true;
        self
    }
}

/// One level in the active widget-hierarchy scope stack (e.g. `Note: Roadmap.md`, `Folder: Q4`, `App`).
#[derive(Clone, Debug)]
pub struct CommandScope {
    pub title: String,
    pub tag: String,
    pub commands: Vec<Command>,
}

/// Focus-bubble scope stack collected each frame from innermost focused/active surface
/// outward to Window & App.
#[derive(Clone, Debug, Default)]
pub struct CommandScopeStack {
    /// Ordered innermost (`0`) to outermost (`len - 1`).
    pub scopes: Vec<CommandScope>,
}

#[derive(Clone, Debug)]
pub struct RankedCommand {
    pub scope_title: String,
    pub scope_tag: String,
    pub command: Command,
    pub score: i32,
}

impl CommandScopeStack {
    pub fn clear(&mut self) {
        self.scopes.clear();
    }

    /// Push an innermost (highest-priority) scope at the front of the stack.
    pub fn push_inner(&mut self, scope: CommandScope) {
        if !scope.commands.is_empty() {
            self.scopes.insert(0, scope);
        }
    }

    /// Push an outer scope at the back of the stack.
    pub fn push_outer(&mut self, scope: CommandScope) {
        if !scope.commands.is_empty() {
            self.scopes.push(scope);
        }
    }

    /// Filter and rank commands across all active scopes. Empty query preserves
    /// innermost-to-outermost grouping; non-empty query ranks by prefix/fuzzy
    /// score plus scope proximity.
    pub fn ranked_matches(&self, query: &str) -> Vec<RankedCommand> {
        let q = query.trim();
        let mut out = Vec::new();
        let mut seen_labels = std::collections::HashSet::<String>::new();
        for (depth, scope) in self.scopes.iter().enumerate() {
            let proximity_bonus = ((16usize.saturating_sub(depth)) as i32) * 8;
            for cmd in &scope.commands {
                let norm_label = cmd.label.to_ascii_lowercase();
                if q.is_empty() {
                    if !seen_labels.insert(norm_label) {
                        continue;
                    }
                    out.push(RankedCommand {
                        scope_title: scope.title.clone(),
                        scope_tag: scope.tag.clone(),
                        command: cmd.clone(),
                        score: proximity_bonus,
                    });
                } else {
                    let match_title = cmd.search_label.unwrap_or(cmd.label.as_str());
                    let s_lbl = fuzzy_score(q, match_title);
                    let s_kw = (fuzzy_score(q, cmd.keywords) * 4) / 5;
                    let s_tag = (fuzzy_score(q, &scope.tag) * 3) / 5;
                    let best = s_lbl.max(s_kw).max(s_tag);
                    if best > 0 && seen_labels.insert(norm_label) {
                        out.push(RankedCommand {
                            scope_title: scope.title.clone(),
                            scope_tag: scope.tag.clone(),
                            command: cmd.clone(),
                            score: best + proximity_bonus,
                        });
                    }
                }
            }
        }
        if !q.is_empty() {
            out.sort_by_key(|a| std::cmp::Reverse(a.score));
        }
        out
    }
}

/// Byte-index `(start, end)` highlight spans in `text` matching `query`
/// (prefers contiguous case-insensitive substring match, falling back to
/// subsequence characters). All returned indices are valid UTF-8 boundaries.
pub fn fuzzy_match_ranges(query: &str, text: &str) -> Vec<(usize, usize)> {
    let q_chars: Vec<char> = query.trim().chars().map(|c| c.to_ascii_lowercase()).collect();
    if q_chars.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let t_chars: Vec<(usize, usize, char)> = text
        .char_indices()
        .map(|(i, c)| (i, i + c.len_utf8(), c.to_ascii_lowercase()))
        .collect();

    // 1. Contiguous substring match (prefer word-boundary hits).
    if q_chars.len() <= t_chars.len() {
        let mut best_sub: Option<(usize, usize)> = None;
        for start in 0..=t_chars.len() - q_chars.len() {
            if (0..q_chars.len()).all(|k| t_chars[start + k].2 == q_chars[k]) {
                let at_boundary = start == 0 || !t_chars[start - 1].2.is_ascii_alphanumeric();
                let span = (t_chars[start].0, t_chars[start + q_chars.len() - 1].1);
                if at_boundary {
                    return vec![span];
                }
                if best_sub.is_none() {
                    best_sub = Some(span);
                }
            }
        }
        if let Some(span) = best_sub {
            return vec![span];
        }
    }

    // 2. Subsequence match merged into contiguous byte ranges.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut qi = 0usize;
    for &(b0, b1, ch) in &t_chars {
        if qi < q_chars.len() && ch == q_chars[qi] {
            if let Some(last) = ranges.last_mut().filter(|r| r.1 == b0) {
                last.1 = b1;
            } else {
                ranges.push((b0, b1));
            }
            qi += 1;
        }
    }
    if qi == q_chars.len() { ranges } else { Vec::new() }
}

/// Prefix / word-boundary / substring / subsequence fuzzy score (`0` = no match).
pub fn fuzzy_score(query: &str, text: &str) -> i32 {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return 1;
    }
    let t = text.to_ascii_lowercase();
    if t == q {
        return 220;
    }
    if t.starts_with(&q) {
        return 180;
    }
    if let Some(pos) = t.find(&q) {
        let boundary = pos == 0
            || t.as_bytes()
                .get(pos - 1)
                .is_some_and(|b| !b.is_ascii_alphanumeric());
        return if boundary { 145 } else { 110 };
    }
    let mut qi = q.chars().peekable();
    let mut matched_boundaries = 0i32;
    let mut prev_alnum = false;
    for ch in t.chars() {
        if qi.peek() == Some(&ch) {
            qi.next();
            if !prev_alnum {
                matched_boundaries += 1;
            }
        }
        prev_alnum = ch.is_ascii_alphanumeric();
    }
    if qi.peek().is_none() { 55 + matched_boundaries * 8 } else { 0 }
}

/// Convert a scope's [`Command`] slice into Design System [`MenuEntry`] items
/// with live keymap shortcut badges.
pub fn commands_to_menu_entries(cmds: &[Command], keymap: &Keymap<'_>) -> Vec<MenuEntry> {
    let mut entries = Vec::with_capacity(cmds.len() + 4);
    for cmd in cmds {
        if cmd.separator_before && !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        let kbd = keymap.label(cmd.id);
        let entry = if cmd.destructive {
            MenuEntry::danger(cmd.id.as_str(), cmd.icon, cmd.label.clone(), kbd.as_deref())
        } else {
            MenuEntry::item(
                cmd.id.as_str(),
                cmd.icon,
                cmd.landmark,
                cmd.label.clone(),
                kbd.as_deref(),
            )
        };
        entries.push(entry);
    }
    entries
}

/// Resolve a clicked `MenuEntry` id back to its [`Action`] in `cmds`.
pub fn action_for_menu_id(cmds: &[Command], menu_id: &str) -> Option<Action> {
    cmds.iter()
        .find(|c| c.id.as_str() == menu_id)
        .map(|c| c.action.clone())
}

/// Canonical self-sufficient file/folder lifecycle commands shared by the
/// Universal Object Bar `•••` menu, Folder View menus, and the `⌘K` palette.
#[allow(clippy::too_many_arguments)]
pub fn file_lifecycle_commands(
    id: Uuid, name: &str, is_folder: bool, is_root: bool, is_note: bool, pinned: bool,
    in_files: bool, is_saved_share: bool, parent_id: Option<Uuid>, is_beta: bool,
) -> Vec<Command> {
    let mut cmds = Vec::new();

    if let Some(parent) = parent_id.filter(|&p| p != id) {
        cmds.push(Command::new(
            CommandId::FolderOpenParent,
            "Open Parent Folder",
            Some(phosphor::FOLDER),
            true,
            "up breadcrumb parent folder",
            Action::OpenFolder(parent),
        ));
    }

    if is_folder {
        cmds.push(Command::new(
            CommandId::FolderNewNote,
            "New Note Here",
            Some(phosphor::NOTE_PENCIL),
            true,
            "create document markdown",
            Action::CreateAt {
                folder: Some(id),
                alongside: None,
                kind: crate::shell::action::CreateKind::Note,
            },
        ));
        if is_beta {
            cmds.push(Command::new(
                CommandId::FolderNewThread,
                "New Thread Here",
                Some(phosphor::CHATS),
                true,
                "create agent chat thread session",
                Action::CreateAt {
                    folder: Some(id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Thread,
                },
            ));
        }
        cmds.push(Command::new(
            CommandId::FolderNewFolder,
            "New Folder Here",
            Some(phosphor::FOLDER_PLUS),
            false,
            "create subfolder directory",
            Action::CreateAt {
                folder: Some(id),
                alongside: None,
                kind: crate::shell::action::CreateKind::Folder,
            },
        ));
        cmds.push(Command::new(
            CommandId::FolderNewDrawing,
            "New Drawing Here",
            Some(phosphor::PAINT_BRUSH),
            false,
            "create sketch canvas svg drawing",
            Action::CreateAt {
                folder: Some(id),
                alongside: None,
                kind: crate::shell::action::CreateKind::Drawing,
            },
        ));
    } else if in_files {
        cmds.push(Command::new(
            CommandId::FileNewAlongside,
            "New Note Alongside",
            Some(phosphor::NOTE_PENCIL),
            true,
            "create sibling document",
            Action::CreateAt {
                folder: None,
                alongside: Some(id),
                kind: crate::shell::action::CreateKind::Note,
            },
        ));
    }

    let display = if is_folder { name } else { crate::components::display_file_name(name) };

    if !is_root {
        let mut ren = Command::new(
            CommandId::FileRename,
            format!("Rename \"{display}\"…"),
            Some(phosphor::PENCIL),
            true,
            "rename title edit name",
            Action::OpenRename(id),
        )
        .with_search_label("Rename");
        if !cmds.is_empty() {
            ren = ren.with_separator();
        }
        cmds.push(ren);
    }

    if !is_root && in_files {
        cmds.push(
            Command::new(
                CommandId::FilePin,
                if pinned { format!("Unpin \"{display}\"") } else { format!("Pin \"{display}\"") },
                Some(phosphor::PUSH_PIN),
                true,
                "pin unpin star favorite bookmark",
                Action::TogglePin(id),
            )
            .with_search_label(if pinned { "Unpin" } else { "Pin" }),
        );
    }

    if !is_root && in_files {
        cmds.push(
            Command::new(
                CommandId::FileMove,
                format!("Move \"{display}\"…"),
                Some(phosphor::FOLDERS),
                false,
                "move folder relocate",
                Action::OpenMove(vec![id]),
            )
            .with_search_label("Move"),
        );
    }

    if !is_folder && in_files {
        cmds.push(
            Command::new(
                CommandId::FileDuplicate,
                format!("Duplicate \"{display}\""),
                Some(phosphor::COPY),
                false,
                "duplicate clone copy",
                Action::Duplicate(vec![id]),
            )
            .with_search_label("Duplicate"),
        );
    }

    if !is_root {
        cmds.push(
            Command::new(
                CommandId::FileShare,
                format!("Share \"{display}\"…"),
                Some(phosphor::USERS),
                true,
                "share collaborate invite access",
                Action::OpenShare(id),
            )
            .with_search_label("Share")
            .with_separator(),
        );
    }

    if !is_folder {
        cmds.push(Command::new(
            CommandId::FileCopyLink,
            "Copy Link",
            Some(phosphor::LINK),
            false,
            "copy url link clipboard",
            Action::CopyLink(Place::new(Destination::File(id))),
        ));
        cmds.push(Command::new(
            CommandId::FileExport,
            "Export…",
            Some(phosphor::DOWNLOAD_SIMPLE),
            false,
            "export save disk",
            Action::Export(vec![id]),
        ));
        if is_note {
            cmds.push(Command::new(
                CommandId::FileExportPdf,
                "Export as PDF…",
                Some(phosphor::FILE_PDF),
                false,
                "export pdf print",
                Action::ExportPdf(id),
            ));
        }
    }

    if in_files && !is_root {
        cmds.push(Command::new(
            CommandId::FileRevealInFiles,
            "Reveal in Sidebar",
            Some(phosphor::SIDEBAR_SIMPLE),
            false,
            "reveal tree sidebar locate",
            Action::RevealInFiles(id),
        ));
    }

    if !is_root {
        if !is_saved_share {
            cmds.push(
                Command::new(
                    CommandId::FileArchive,
                    format!("Archive \"{display}\""),
                    Some(phosphor::FOLDER_MINUS),
                    true,
                    "archive hide stow remove",
                    Action::ArchiveFiles(vec![id]),
                )
                .with_search_label("Archive")
                .with_separator(),
            );
        }
        let del_label = if is_saved_share {
            format!("Remove \"{display}\" from Files…")
        } else {
            format!("Delete \"{display}\"…")
        };
        let mut del = Command::new(
            CommandId::FileDelete,
            del_label,
            Some(if is_saved_share { phosphor::FOLDER_MINUS } else { phosphor::TRASH }),
            is_saved_share,
            "delete trash remove destroy permanent",
            Action::OpenDelete(vec![id]),
        )
        .with_search_label(if is_saved_share { "Remove from Files" } else { "Delete" });
        if is_saved_share {
            del = del.with_separator();
        } else {
            del = del.destructive();
        }
        cmds.push(del);
    }

    cmds
}

/// Map a [`ThreadCommand`] from `lb-ui`'s thread state machine to its desktop [`CommandId`].
pub fn command_id_for_thread(cmd: ThreadCommand) -> CommandId {
    match cmd {
        ThreadCommand::StopGeneration => CommandId::ThreadStopGeneration,
        ThreadCommand::SendQueuedNow => CommandId::ThreadSendQueuedNow,
        ThreadCommand::JumpToBottom => CommandId::ThreadJumpToBottom,
        ThreadCommand::CollapseAllTraces => CommandId::ThreadCollapseAllTraces,
        ThreadCommand::ExpandAllTraces => CommandId::ThreadExpandAllTraces,
        ThreadCommand::CopyLastReply => CommandId::ThreadCopyLastReply,
        ThreadCommand::PreviousTurn => CommandId::ThreadPreviousTurn,
        ThreadCommand::NextTurn => CommandId::ThreadNextTurn,
        ThreadCommand::ApproveRequest => CommandId::ThreadApproveRequest,
        ThreadCommand::DenyRequest => CommandId::ThreadDenyRequest,
        ThreadCommand::OpenSessions => CommandId::ThreadOpenSessions,
        ThreadCommand::ImportLocalArtifacts => CommandId::ThreadImportLocalArtifacts,
        ThreadCommand::ToggleAutoAttachEmbeds => CommandId::ThreadToggleAutoAttachEmbeds,
    }
}

/// Build `"Thread"` scope entries directly from [`workspace_rs::tab::thread::Thread::available_commands`].
pub fn thread_commands(available: &[ThreadCommand]) -> Vec<Command> {
    available
        .iter()
        .copied()
        .map(|cmd| {
            let (icon, landmark, keywords) = match cmd {
                ThreadCommand::StopGeneration => (
                    phosphor::SQUARE,
                    true,
                    "stop cancel abort halt interrupt generation turn",
                ),
                ThreadCommand::SendQueuedNow => (
                    phosphor::PAPER_PLANE_TILT,
                    true,
                    "send queued message now promote steer deliver",
                ),
                ThreadCommand::JumpToBottom => (
                    phosphor::ARROW_DOWN,
                    true,
                    "jump scroll bottom latest newest message end follow",
                ),
                ThreadCommand::CollapseAllTraces => (
                    phosphor::ARROWS_IN_SIMPLE,
                    false,
                    "collapse fold hide close all work traces thinking tools",
                ),
                ThreadCommand::ExpandAllTraces => (
                    phosphor::ARROWS_OUT_SIMPLE,
                    false,
                    "expand unfold show open all work traces thinking tools",
                ),
                ThreadCommand::CopyLastReply => (
                    phosphor::COPY,
                    true,
                    "copy last assistant reply answer response clipboard",
                ),
                ThreadCommand::PreviousTurn => {
                    (phosphor::ARROW_UP, false, "previous prev up turn message navigate")
                }
                ThreadCommand::NextTurn => {
                    (phosphor::ARROW_DOWN, false, "next down turn message navigate")
                }
                ThreadCommand::ApproveRequest => (
                    phosphor::CHECK_CIRCLE,
                    true,
                    "approve allow accept permit tool permission request",
                ),
                ThreadCommand::DenyRequest => (
                    phosphor::X_CIRCLE,
                    true,
                    "deny reject decline refuse block tool permission request",
                ),
                ThreadCommand::OpenSessions => {
                    (phosphor::CHATS, false, "switch open sessions history harness resume")
                }
                ThreadCommand::ImportLocalArtifacts => (
                    phosphor::DOWNLOAD_SIMPLE,
                    false,
                    "import local artifacts files images attach thread",
                ),
                ThreadCommand::ToggleAutoAttachEmbeds => (
                    phosphor::PAPERCLIP,
                    false,
                    "toggle auto attach embedded files images markdown",
                ),
            };
            Command::new(
                command_id_for_thread(cmd),
                cmd.label(),
                Some(icon),
                landmark,
                keywords,
                Action::ThreadCommand(cmd),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_supports_custom_override_and_unbind() {
        let mut ov = BTreeMap::new();
        ov.insert(CommandId::FilePin, Some(KeyChord::cmd("D")));
        ov.insert(CommandId::ViewToggleSidebar, None);

        let km = Keymap::with_overrides(&ov);
        assert_eq!(km.chord(CommandId::FilePin), Some(KeyChord::cmd("D")));
        assert_eq!(km.chord(CommandId::ViewToggleSidebar), None);
        assert_eq!(km.chord(CommandId::NavCommandPalette), Some(KeyChord::cmd("K")));
    }

    #[test]
    fn scope_stack_prefers_inner_scope_on_matching_prefix() {
        let id = Uuid::new_v4();
        let mut stack = CommandScopeStack::default();
        stack.push_outer(CommandScope {
            title: "App".into(),
            tag: "App".into(),
            commands: vec![Command::new(
                CommandId::AppSettings,
                "Delete Account…",
                None,
                false,
                "delete",
                Action::OpenDeleteAccount,
            )],
        });
        stack.push_inner(CommandScope {
            title: "Search Result: Spec.md".into(),
            tag: "Spec.md".into(),
            commands: vec![Command::new(
                CommandId::FileDelete,
                "Delete \"Spec.md\"…",
                None,
                true,
                "delete trash",
                Action::OpenDelete(vec![id]),
            )
            .destructive()],
        });

        let hits = stack.ranked_matches("del");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].command.id, CommandId::FileDelete);
        assert_eq!(hits[0].scope_tag, "Spec.md");
    }

    #[test]
    fn lifecycle_commands_strip_extension_and_do_not_fuzzy_match_filename_letters() {
        let id = Uuid::new_v4();
        let cmds = file_lifecycle_commands(
            id,
            "New Architecture Review.md",
            false,
            false,
            true,
            false,
            true,
            false,
            None,
            true,
        );
        let rename = cmds.iter().find(|c| c.id == CommandId::FileRename).unwrap();
        assert_eq!(rename.label, "Rename \"New Architecture Review\"…");
        assert!(!rename.label.contains(".md"));

        let mut stack = CommandScopeStack::default();
        stack.push_inner(CommandScope {
            title: "New Architecture Review".into(),
            tag: "File".into(),
            commands: cmds,
        });
        let hits = stack.ranked_matches("new");
        let hit_ids: Vec<CommandId> = hits.iter().map(|h| h.command.id).collect();
        assert!(hit_ids.contains(&CommandId::FileNewAlongside));
        assert!(
            !hit_ids.contains(&CommandId::FileRename),
            "query 'new' must not match Rename via interpolated filename"
        );
        assert!(
            !hit_ids.contains(&CommandId::FilePin),
            "query 'new' must not match Pin via interpolated filename"
        );
        assert!(
            !hit_ids.contains(&CommandId::FileDelete),
            "query 'new' must not match Delete via interpolated filename"
        );
    }

    #[test]
    fn file_lifecycle_commands_gate_new_thread_behind_beta() {
        let folder_id = Uuid::new_v4();
        let non_beta = file_lifecycle_commands(
            folder_id, "Projects", true, false, false, false, true, false, None, false,
        );
        assert!(
            !non_beta.iter().any(|c| c.id == CommandId::FolderNewThread),
            "non-beta accounts must not see New Thread in folder commands"
        );
        let beta = file_lifecycle_commands(
            folder_id, "Projects", true, false, false, false, true, false, None, true,
        );
        assert!(
            beta.iter().any(|c| c.id == CommandId::FolderNewThread),
            "beta accounts must see New Thread in folder commands"
        );
    }

    #[test]
    fn ranked_matches_deduplicates_identical_labels_and_highlights_fuzzy_spans() {
        let mut stack = CommandScopeStack::default();
        stack.push_outer(CommandScope {
            title: "App".into(),
            tag: "App".into(),
            commands: vec![
                Command::new(CommandId::AppNewNote, "New Note", None, true, "note", Action::Create),
                Command::new(CommandId::AppNewFolder, "New Folder", None, false, "folder", Action::Create),
            ],
        });
        stack.push_inner(CommandScope {
            title: "Home".into(),
            tag: "Home".into(),
            commands: vec![
                Command::new(CommandId::FolderNewNote, "New Note", None, true, "note", Action::Create),
            ],
        });
        let hits = stack.ranked_matches("new");
        let note_hits: Vec<_> = hits.iter().filter(|h| h.command.label == "New Note").collect();
        assert_eq!(note_hits.len(), 1, "identical labels across scopes must be deduplicated");
        assert_eq!(note_hits[0].scope_tag, "Home", "innermost scope must win deduplication");

        assert_eq!(fuzzy_match_ranges("note", "New Note in Home"), vec![(4, 8)]);
        assert_eq!(fuzzy_match_ranges("nf", "New Folder"), vec![(0, 1), (4, 5)]);
        assert!(fuzzy_match_ranges("xyz", "New Folder").is_empty());
    }

    #[test]
    fn thread_scope_ranks_ahead_of_workspace_and_global_scopes() {
        let doc_id = Uuid::new_v4();
        let mut stack = CommandScopeStack::default();
        stack.push_outer(CommandScope {
            title: "Lockbook".into(),
            tag: "App".into(),
            commands: vec![Command::new(
                CommandId::AppNewThread,
                "New Thread",
                None,
                true,
                "thread copy",
                Action::Create,
            )],
        });
        stack.push_inner(CommandScope {
            title: "Agent Session".into(),
            tag: "File".into(),
            commands: vec![Command::new(
                CommandId::FileCopyLink,
                "Copy Link",
                None,
                false,
                "copy url link",
                Action::CopyLink(Place::new(Destination::File(doc_id))),
            )],
        });
        stack.push_inner(CommandScope {
            title: "Thread".into(),
            tag: "Thread".into(),
            commands: thread_commands(&[
                ThreadCommand::StopGeneration,
                ThreadCommand::CopyLastReply,
                ThreadCommand::JumpToBottom,
            ]),
        });

        let all = stack.ranked_matches("");
        assert_eq!(all[0].scope_tag, "Thread");
        assert_eq!(all[1].scope_tag, "Thread");
        assert_eq!(all[2].scope_tag, "Thread");
        assert_eq!(all[3].scope_tag, "File");
        assert_eq!(all[4].scope_tag, "App");

        let copy_hits = stack.ranked_matches("copy");
        assert!(copy_hits.len() >= 2);
        assert_eq!(copy_hits[0].command.id, CommandId::ThreadCopyLastReply);
        assert_eq!(copy_hits[0].scope_tag, "Thread");
        assert_eq!(copy_hits[1].command.id, CommandId::FileCopyLink);
        assert_eq!(copy_hits[1].scope_tag, "File");
    }

    #[test]
    fn thread_commands_map_every_variant_with_valid_labels_and_actions() {
        const ALL_THREAD_CMDS: [ThreadCommand; 13] = [
            ThreadCommand::StopGeneration,
            ThreadCommand::SendQueuedNow,
            ThreadCommand::JumpToBottom,
            ThreadCommand::CollapseAllTraces,
            ThreadCommand::ExpandAllTraces,
            ThreadCommand::CopyLastReply,
            ThreadCommand::PreviousTurn,
            ThreadCommand::NextTurn,
            ThreadCommand::ApproveRequest,
            ThreadCommand::DenyRequest,
            ThreadCommand::OpenSessions,
            ThreadCommand::ImportLocalArtifacts,
            ThreadCommand::ToggleAutoAttachEmbeds,
        ];

        let cmds = thread_commands(&ALL_THREAD_CMDS);
        assert_eq!(cmds.len(), ALL_THREAD_CMDS.len());

        for (expected, built) in ALL_THREAD_CMDS.iter().copied().zip(cmds.iter()) {
            let id = command_id_for_thread(expected);
            assert_eq!(built.id, id);
            assert_eq!(id.category(), "Thread");
            assert_eq!(id.thread_command(), Some(expected));
            assert_eq!(id.title(), expected.label());
            assert!(!built.label.is_empty());
            assert_eq!(built.label, expected.label());
            assert!(built.icon.is_some());
            assert!(
                matches!(built.action, Action::ThreadCommand(actual) if actual == expected),
                "expected Action::ThreadCommand({expected:?}), got {:?}",
                built.action
            );
            assert!(
                CommandId::ALL.contains(&id),
                "{id:?} must be listed in CommandId::ALL"
            );
        }
    }

    #[test]
    fn default_chords_have_no_duplicates_and_valid_egui_keys() {
        use std::collections::{HashMap, HashSet};

        let mut unique_ids = HashSet::new();
        let mut seen_chords: HashMap<KeyChord, CommandId> = HashMap::new();

        for id in CommandId::ALL {
            assert!(
                unique_ids.insert(id),
                "duplicate entry in CommandId::ALL: {id:?}"
            );
            if let Some(chord) = id.default_chord() {
                assert!(
                    chord.egui_key().is_some(),
                    "default chord for {id:?} has unrecognized egui key {:?}",
                    chord.key
                );
                if let Some(existing) = seen_chords.insert(chord.clone(), id) {
                    panic!(
                        "duplicate default chord {:?} shared by {existing:?} and {id:?}",
                        chord.display_label()
                    );
                }
            }
        }
    }
}
