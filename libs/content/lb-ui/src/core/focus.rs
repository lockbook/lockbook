//! Tree-owned focus slots, bottom-up keymaps, modal trapping, and contextual actions.
//!
//! # Goals & Challenges
//!
//! Desktop apps nest panes, file trees, editors, popovers, and dialogs. When
//! focus lives in a separate global table, reordering a list or closing a modal
//! easily leaves focus pointing at the wrong control. Meanwhile, duplicating
//! shortcuts across key handlers, toolbar buttons, menus, and a command palette
//! guarantees they drift out of sync.
//!
//! # Alternatives Considered
//!
//! Letting each leaf own a focused flag breaks under nesting: two panes can both
//! claim focus, and leaves cannot tell whether a modal above them should swallow
//! Enter or Escape.
//!
//! A global focus-ID registry fixes uniqueness, but duplicates tree structure
//! and breaks when dynamic lists reorder or filter.
//!
//! Tree-owned focus slots paired with one contextual action catalog keep focus,
//! keyboard routing, and the command palette driven by the same active path.
//!
//! # Approach
//!
//! Each container owns a FocusSlot keyed by a stable child ID (never a slice
//! index), so sorting or deleting siblings never shifts focus. Walking active
//! slots from root to leaf builds the active FocusPath. Tab jumps between macro
//! regions (escaping to the parent at the ends), while composite lists and trees
//! use roving tabindex—one Tab stop for the whole region, with arrow keys
//! stepping inside—and modals pass wrap=true to trap focus and occlude input
//! behind them without touching underlying slots.
//!
//! Each active scope registers its contextual actions once into an
//! ActionCatalog. Key presses resolve bottom-up (skipping bare typing keys when
//! a text field has focus and stopping at modal barriers), while the Command
//! Palette lists the exact same catalog innermost-first.
//!
//! # Implementation
//!
//! `FocusSlot<Id>` handles stable ID reconciliation, roving-tabindex arrow
//! stepping, pane escape, and modal wrap. ActionCatalog collects ScopeBuilder
//! layers outermost-to-innermost, resolves KeyChords bottom-up via
//! resolve_input_gated, and emits deduplicated innermost-first palette_items.
//!
//! ```ignore
//! let mut cat = ActionCatalog::new();
//! cat.scope(S_APP, "Workspace").action(A_PALETTE, "Command Palette", Some(KeyChord::cmd(Key::K)));
//! cat.scope(S_TREE, "File Tree").subject("roadmap.md")
//!     .action(A_DUP, "Duplicate File", Some(KeyChord::cmd(Key::D)));
//! if let Some(act) = cat.resolve_input(input) { dispatch(act); }
//! ```

use std::collections::HashSet;

use egui::Key;

use crate::core::{FrameInput, KeyPress};

/// Direction of sequential focus traversal (`Tab` vs `Shift+Tab`, or arrows).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusDir {
    Next,
    Prev,
}

/// Axis for roving-tabindex arrow navigation inside composite widgets
/// (`Vertical` for lists/trees/menus, `Horizontal` for tabs/toolbars/radios).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusAxis {
    Vertical,
    Horizontal,
}

/// Outcome of advancing a container's [`FocusSlot`] along an ordered list of
/// focusable children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusStep<Id> {
    /// Focus landed on `Id` inside this container.
    Moved(Id),
    /// Traversal walked past the first or last focusable child (when
    /// `wrap == false`), signaling the enclosing container to move focus to a
    /// sibling pane.
    Escaped(FocusDir),
    /// The container currently has no focusable children.
    Empty,
}

/// Stable focus holder owned by a container (`Workspace`, `Sidebar`,
/// `FileTree`, `Dialog`, `Menu`).
///
/// Keyed by a stable child identifier `Id` rather than a slice index so
/// inserting, sorting, filtering, or deleting children never shifts focus to
/// an unrelated item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusSlot<Id> {
    focused: Option<Id>,
}

impl<Id> Default for FocusSlot<Id> {
    fn default() -> Self {
        Self { focused: None }
    }
}

impl<Id: Copy + Eq> FocusSlot<Id> {
    pub const fn new() -> Self {
        Self { focused: None }
    }

    pub const fn with(id: Id) -> Self {
        Self { focused: Some(id) }
    }

    #[inline]
    pub const fn current(&self) -> Option<Id> {
        self.focused
    }

    #[inline]
    pub fn is_focused(&self, id: Id) -> bool {
        self.focused == Some(id)
    }

    /// Move focus to `id`. Returns `true` if focus actually changed.
    pub fn focus(&mut self, id: Id) -> bool {
        if self.focused == Some(id) {
            false
        } else {
            self.focused = Some(id);
            true
        }
    }

    /// Clear focus. Returns `true` if a child was previously focused.
    pub fn clear(&mut self) -> bool {
        self.focused.take().is_some()
    }

    /// If the currently focused ID is no longer present in `valid`, clear it.
    /// Returns `true` if focus changed.
    pub fn reconcile(&mut self, valid: &[Id]) -> bool {
        if let Some(cur) = self.focused {
            if !valid.contains(&cur) {
                self.focused = None;
                return true;
            }
        }
        false
    }

    /// If the currently focused ID is missing or absent from `valid`, fall back
    /// to `valid.first()`. Returns `true` if focus changed.
    pub fn reconcile_or_first(&mut self, valid: &[Id]) -> bool {
        let keep = self.focused.is_some_and(|cur| valid.contains(&cur));
        if keep {
            return false;
        }
        let next = valid.first().copied();
        if self.focused != next {
            self.focused = next;
            true
        } else {
            false
        }
    }

    /// Focus the entry child when entering this container from a parent
    /// traversal (`Next` → first child, `Prev` → last child).
    pub fn enter(&mut self, order: &[Id], dir: FocusDir) -> Option<Id> {
        let target = match dir {
            FocusDir::Next => order.first().copied(),
            FocusDir::Prev => order.last().copied(),
        };
        self.focused = target;
        target
    }

    /// Advance focus one step in `dir` through `order`.
    ///
    /// - When `wrap == true` (modal dialogs, popovers, root workspace), walking
    ///   past either end wraps around so focus stays trapped inside.
    /// - When `wrap == false` (nested panes or groups), walking past either end
    ///   returns [`FocusStep::Escaped`] so the parent container can advance to
    ///   the next sibling scope.
    pub fn cycle(&mut self, order: &[Id], dir: FocusDir, wrap: bool) -> FocusStep<Id> {
        if order.is_empty() {
            self.focused = None;
            return FocusStep::Empty;
        }

        let Some(cur) = self.focused else {
            let target = self.enter(order, dir).unwrap();
            return FocusStep::Moved(target);
        };

        let Some(idx) = order.iter().position(|&id| id == cur) else {
            let target = self.enter(order, dir).unwrap();
            return FocusStep::Moved(target);
        };

        match dir {
            FocusDir::Next => {
                if idx + 1 < order.len() {
                    let next = order[idx + 1];
                    self.focused = Some(next);
                    FocusStep::Moved(next)
                } else if wrap {
                    let next = order[0];
                    self.focused = Some(next);
                    FocusStep::Moved(next)
                } else {
                    FocusStep::Escaped(FocusDir::Next)
                }
            }
            FocusDir::Prev => {
                if idx > 0 {
                    let prev = order[idx - 1];
                    self.focused = Some(prev);
                    FocusStep::Moved(prev)
                } else if wrap {
                    let prev = order[order.len() - 1];
                    self.focused = Some(prev);
                    FocusStep::Moved(prev)
                } else {
                    FocusStep::Escaped(FocusDir::Prev)
                }
            }
        }
    }
}

/// Extract a sequential focus traversal gesture (`Tab` / `Shift+Tab`) from
/// `input`, ignoring presses with `Cmd`/`Ctrl`/`Alt` held.
pub fn tab_direction(input: &FrameInput) -> Option<FocusDir> {
    input.keys.iter().find_map(|k| {
        if k.key == Key::Tab && !k.modifiers.command && !k.modifiers.alt && !k.modifiers.ctrl {
            Some(if k.modifiers.shift { FocusDir::Prev } else { FocusDir::Next })
        } else {
            None
        }
    })
}

/// Extract an arrow-key navigation gesture along `axis` for roving-tabindex
/// composite controls (`FileTree`, `Menu`, `TabsBar`, `SegmentedControl`).
///
/// Allows OS key-repeat so holding `↑`/`↓` walks smoothly through lists, while
/// ignoring modified chords (`Cmd`/`Ctrl`/`Alt`/`Shift`).
pub fn arrow_direction(input: &FrameInput, axis: FocusAxis) -> Option<FocusDir> {
    input.keys.iter().find_map(|k| {
        if !k.modifiers.is_none() {
            return None;
        }
        match (axis, k.key) {
            (FocusAxis::Vertical, Key::ArrowDown) | (FocusAxis::Horizontal, Key::ArrowRight) => {
                Some(FocusDir::Next)
            }
            (FocusAxis::Vertical, Key::ArrowUp) | (FocusAxis::Horizontal, Key::ArrowLeft) => {
                Some(FocusDir::Prev)
            }
            _ => None,
        }
    })
}

/// True when `input` carries an unmodified, non-repeating keyboard activation
/// (`Enter` or `Space`) for a focused button or control.
pub fn is_activate_key(input: &FrameInput) -> bool {
    input.keys.iter().any(|k| {
        !k.repeat
            && k.modifiers.is_none()
            && matches!(k.key, Key::Enter | Key::Space)
    })
}

/// Stable identifier for a focus/action scope (e.g. `"workspace"`, `"file_tree"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScopeId(pub &'static str);

/// One active node along a [`FocusPath`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeEntry {
    pub id: ScopeId,
    /// Human-readable scope title shown in Command Palette grouping & breadcrumbs.
    pub label: &'static str,
    /// Optional subject detail (e.g. active file name or thread title).
    pub subject: Option<String>,
    /// True when this scope is a modal barrier blocking lower scopes.
    pub modal: bool,
}

/// Ordered chain of active scopes from outermost (root) to innermost (leaf).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FocusPath {
    entries: Vec<ScopeEntry>,
}

impl FocusPath {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, id: ScopeId, label: &'static str) {
        self.entries.push(ScopeEntry { id, label, subject: None, modal: false });
    }

    pub fn push_entry(&mut self, entry: ScopeEntry) {
        self.entries.push(entry);
    }

    pub fn entries(&self) -> &[ScopeEntry] {
        &self.entries
    }

    pub fn innermost(&self) -> Option<&ScopeEntry> {
        self.entries.last()
    }

    pub fn contains(&self, id: ScopeId) -> bool {
        self.entries.iter().any(|e| e.id == id)
    }

    pub fn depth(&self) -> usize {
        self.entries.len()
    }

    /// Format the active path as `"Workspace › File Tree · roadmap.md"`.
    pub fn breadcrumbs(&self) -> String {
        let mut out = String::new();
        for (i, entry) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push_str(" › ");
            }
            out.push_str(entry.label);
            if let Some(sub) = &entry.subject {
                out.push_str(" · ");
                out.push_str(sub);
            }
        }
        out
    }
}

/// Platform-aware keyboard shortcut chord.
///
/// Uses `command` (`⌘` on macOS, `Ctrl` on Linux/Windows) so one shortcut
/// definition works across desktop platforms and formats cleanly for buttons,
/// menus, and the Command Palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub key: Key,
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyChord {
    pub const fn key(key: Key) -> Self {
        Self { key, command: false, shift: false, alt: false }
    }

    pub const fn cmd(key: Key) -> Self {
        Self { key, command: true, shift: false, alt: false }
    }

    pub const fn cmd_shift(key: Key) -> Self {
        Self { key, command: true, shift: true, alt: false }
    }

    pub const fn shift(key: Key) -> Self {
        Self { key, command: false, shift: true, alt: false }
    }

    pub const fn alt(key: Key) -> Self {
        Self { key, command: false, shift: false, alt: true }
    }

    /// True when this chord has no `Cmd`/`Alt` modifier and uses a key that a
    /// focused `TextInput` consumes for typing or editing (letters, digits,
    /// space, punctuation, arrows, `Backspace`/`Delete`/`Enter`).
    ///
    /// `Escape`, `Tab`, function keys, and `Cmd`/`Alt` chords return `false` so
    /// they continue to route cleanly while typing.
    pub const fn is_bare(self) -> bool {
        if self.command || self.alt {
            return false;
        }
        !matches!(
            self.key,
            Key::Escape
                | Key::Tab
                | Key::F1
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
        )
    }

    /// Match this chord against one frame's [`KeyPress`].
    pub fn matches(self, press: &KeyPress) -> bool {
        let extra_ctrl = cfg!(target_os = "macos") && press.modifiers.ctrl;
        press.key == self.key
            && press.modifiers.command == self.command
            && press.modifiers.shift == self.shift
            && press.modifiers.alt == self.alt
            && !extra_ctrl
    }

    /// Render a compact platform-native shortcut label (`"⌘D"`, `"⌘⇧P"`, `"Esc"`).
    pub fn display_label(self) -> String {
        let key_str = key_label(self.key);
        if cfg!(target_os = "macos") {
            let mut out = String::with_capacity(8);
            if self.alt {
                out.push('⌥');
            }
            if self.shift {
                out.push('⇧');
            }
            if self.command {
                out.push('⌘');
            }
            out.push_str(key_str);
            out
        } else {
            let mut parts: Vec<&str> = Vec::with_capacity(4);
            if self.command {
                parts.push("Ctrl");
            }
            if self.alt {
                parts.push("Alt");
            }
            if self.shift {
                parts.push("Shift");
            }
            parts.push(key_str);
            parts.join("+")
        }
    }
}

fn key_label(key: Key) -> &'static str {
    match key {
        Key::Escape => "Esc",
        Key::Enter => "↵",
        Key::Tab => "⇥",
        Key::Backspace => "⌫",
        Key::Delete => "⌦",
        Key::Space => "Space",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::Slash => "/",
        Key::Backslash => "\\",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Plus | Key::Equals => "+",
        Key::Minus => "-",
        _ => "?",
    }
}

/// Stable identifier for one semantic action (e.g. `"file.duplicate"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ActionId(pub &'static str);

/// Declarative metadata for one action exposed by an active scope.
///
/// Serves as the single source of truth for keyboard chord resolution,
/// Command Palette listing, context menus, and button shortcut badges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionSpec {
    pub id: ActionId,
    pub scope: ScopeId,
    pub scope_label: &'static str,
    pub title: &'static str,
    pub shortcut: Option<KeyChord>,
    pub enabled: bool,
    pub repeatable: bool,
}

impl ActionSpec {
    pub const fn new(
        id: ActionId,
        scope: ScopeId,
        scope_label: &'static str,
        title: &'static str,
    ) -> Self {
        Self {
            id,
            scope,
            scope_label,
            title,
            shortcut: None,
            enabled: true,
            repeatable: false,
        }
    }

    pub const fn shortcut(mut self, chord: KeyChord) -> Self {
        self.shortcut = Some(chord);
        self
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn repeatable(mut self, repeatable: bool) -> Self {
        self.repeatable = repeatable;
        self
    }
}

#[derive(Clone, Debug)]
struct ScopeLayer {
    modal: bool,
    actions: Vec<ActionSpec>,
}

/// Contextual action catalog built along the active focus path.
///
/// Scopes are pushed **outermost → innermost** (matching the natural recursive
/// descent of the component tree):
/// - [`resolve_key`](Self::resolve_key) / [`resolve_input`](Self::resolve_input)
///   walk **innermost → outermost** (bottom-up responder chain), stopping at
///   the topmost modal scope so background shortcuts never leak through a
///   dialog or command palette.
/// - [`palette_items`](Self::palette_items) returns active actions ordered
///   **innermost → outermost** (most local context first, global commands last),
///   deduplicating overridden [`ActionId`]s.
#[derive(Clone, Debug, Default)]
pub struct ActionCatalog {
    path: FocusPath,
    layers: Vec<ScopeLayer>,
}

impl ActionCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Begin registering actions for a normal scope along the active focus path.
    pub fn scope(&mut self, id: ScopeId, label: &'static str) -> ScopeBuilder<'_> {
        self.push_layer(id, label, false)
    }

    /// Begin registering actions for a **modal** scope (dialog, popover,
    /// command palette). Keyboard resolution and palette collection stop at
    /// this boundary so background scopes cannot fire while the modal is open.
    pub fn modal_scope(&mut self, id: ScopeId, label: &'static str) -> ScopeBuilder<'_> {
        self.push_layer(id, label, true)
    }

    fn push_layer(&mut self, id: ScopeId, label: &'static str, modal: bool) -> ScopeBuilder<'_> {
        self.path.push_entry(ScopeEntry { id, label, subject: None, modal });
        self.layers.push(ScopeLayer { modal, actions: Vec::new() });
        let idx = self.layers.len() - 1;
        ScopeBuilder { catalog: self, idx, id, label }
    }

    pub fn focus_path(&self) -> &FocusPath {
        &self.path
    }

    pub fn has_modal(&self) -> bool {
        self.layers.iter().any(|l| l.modal)
    }

    /// Index of the lowest layer reachable without crossing a modal barrier.
    fn active_floor(&self) -> usize {
        self.layers.iter().rposition(|l| l.modal).unwrap_or(0)
    }

    /// Resolve one key press bottom-up (innermost scope → outermost), stopping
    /// at the topmost modal boundary. Returns the first matching enabled action.
    pub fn resolve_key(&self, press: &KeyPress) -> Option<ActionId> {
        self.resolve_key_gated(press, false)
    }

    /// Like [`Self::resolve_key`], but when `text_input_focused` is `true`,
    /// skips bare single-key chords ([`KeyChord::is_bare`]) so typing into a
    /// text field never triggers single-letter shortcuts while `⌘`-chords,
    /// function keys, and `Esc` still route normally.
    pub fn resolve_key_gated(&self, press: &KeyPress, text_input_focused: bool) -> Option<ActionId> {
        let floor = self.active_floor();
        for layer in self.layers[floor..].iter().rev() {
            for act in &layer.actions {
                if !act.enabled {
                    continue;
                }
                if press.repeat && !act.repeatable {
                    continue;
                }
                if let Some(chord) = act.shortcut {
                    if text_input_focused && chord.is_bare() {
                        continue;
                    }
                    if chord.matches(press) {
                        return Some(act.id);
                    }
                }
            }
        }
        None
    }

    /// Resolve the first matching action from `input.keys` bottom-up.
    pub fn resolve_input(&self, input: &FrameInput) -> Option<ActionId> {
        self.resolve_input_gated(input, false)
    }

    /// Resolve the first matching action from `input.keys` bottom-up, skipping
    /// bare typing shortcuts whenever `text_input_focused` is `true`.
    pub fn resolve_input_gated(&self, input: &FrameInput, text_input_focused: bool) -> Option<ActionId> {
        input
            .keys
            .iter()
            .find_map(|press| self.resolve_key_gated(press, text_input_focused))
    }

    /// Collect all enabled actions reachable from the active focus path,
    /// ordered **innermost → outermost** (narrowest local context first,
    /// global actions last). If a narrower scope re-declares an [`ActionId`],
    /// it shadows the wider scope's entry.
    pub fn palette_items(&self) -> Vec<ActionSpec> {
        let floor = self.active_floor();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for layer in self.layers[floor..].iter().rev() {
            for act in &layer.actions {
                if act.enabled && seen.insert(act.id) {
                    out.push(*act);
                }
            }
        }
        out
    }

    /// Look up the active shortcut chord for `id` (innermost binding wins).
    pub fn shortcut_for(&self, id: ActionId) -> Option<KeyChord> {
        let floor = self.active_floor();
        for layer in self.layers[floor..].iter().rev() {
            for act in &layer.actions {
                if act.id == id {
                    return act.shortcut;
                }
            }
        }
        None
    }
}

/// Fluent builder returned by [`ActionCatalog::scope`] and
/// [`ActionCatalog::modal_scope`].
pub struct ScopeBuilder<'a> {
    catalog: &'a mut ActionCatalog,
    idx: usize,
    id: ScopeId,
    label: &'static str,
}

impl<'a> ScopeBuilder<'a> {
    /// Attach an optional subject label (e.g. `"roadmap.md"`) to this scope's
    /// entry in [`FocusPath`].
    pub fn subject(self, subject: impl Into<String>) -> Self {
        if let Some(entry) = self.catalog.path.entries.get_mut(self.idx) {
            entry.subject = Some(subject.into());
        }
        self
    }

    /// Register an enabled one-shot action in this scope.
    pub fn action(
        self,
        id: ActionId,
        title: &'static str,
        shortcut: Option<KeyChord>,
    ) -> Self {
        self.action_enabled(id, title, shortcut, true)
    }

    /// Register an action with explicit `enabled` state.
    pub fn action_enabled(
        self,
        id: ActionId,
        title: &'static str,
        shortcut: Option<KeyChord>,
        enabled: bool,
    ) -> Self {
        self.catalog.layers[self.idx].actions.push(ActionSpec {
            id,
            scope: self.id,
            scope_label: self.label,
            title,
            shortcut,
            enabled,
            repeatable: false,
        });
        self
    }

    /// Register a full [`ActionSpec`] directly (for repeatable actions or
    /// shared static definitions).
    pub fn spec(self, mut spec: ActionSpec) -> Self {
        spec.scope = self.id;
        spec.scope_label = self.label;
        self.catalog.layers[self.idx].actions.push(spec);
        self
    }
}

#[cfg(test)]
mod tests {
    use egui::{Modifiers, Vec2};

    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Pane {
        Tree,
        Editor,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum FileId {
        A,
        B,
        C,
    }

    #[test]
    fn focus_slot_preserves_stable_id_across_reorders_and_deletions() {
        let mut slot = FocusSlot::with(FileId::B);

        // Reorder files: B moves from index 1 to index 0 — focus stays on B.
        let reordered = [FileId::B, FileId::C, FileId::A];
        assert!(!slot.reconcile(&reordered));
        assert_eq!(slot.current(), Some(FileId::B));
        assert_eq!(slot.cycle(&reordered, FocusDir::Next, false), FocusStep::Moved(FileId::C));

        // Delete C — reconcile clears focus cleanly instead of pointing at a stale index.
        let after_delete = [FileId::B, FileId::A];
        assert!(slot.reconcile(&after_delete));
        assert_eq!(slot.current(), None);
    }

    #[test]
    fn focus_slot_escapes_panes_and_wraps_modals() {
        let mut pane = FocusSlot::with(FileId::C);
        let order = [FileId::A, FileId::B, FileId::C];

        // Non-wrapping pane escapes forward so parent can advance to next pane.
        assert_eq!(pane.cycle(&order, FocusDir::Next, false), FocusStep::Escaped(FocusDir::Next));
        assert_eq!(pane.current(), Some(FileId::C));

        // Wrapping modal traps focus inside.
        assert_eq!(pane.cycle(&order, FocusDir::Next, true), FocusStep::Moved(FileId::A));
        assert_eq!(pane.cycle(&order, FocusDir::Prev, true), FocusStep::Moved(FileId::C));
    }

    #[test]
    fn hierarchical_two_pane_tab_and_shift_tab_traversal() {
        let panes = [Pane::Tree, Pane::Editor];
        let tree_items = [FileId::A, FileId::B];
        let editor_items = [10u32, 20u32];

        let mut active_pane = FocusSlot::with(Pane::Tree);
        let mut tree_focus = FocusSlot::with(FileId::A);
        let mut editor_focus = FocusSlot::<u32>::new();

        let step = |dir: FocusDir,
                    ap: &mut FocusSlot<Pane>,
                    tf: &mut FocusSlot<FileId>,
                    ef: &mut FocusSlot<u32>| {
            let escaped = match ap.current().unwrap() {
                Pane::Tree => matches!(tf.cycle(&tree_items, dir, false), FocusStep::Escaped(_)),
                Pane::Editor => matches!(ef.cycle(&editor_items, dir, false), FocusStep::Escaped(_)),
            };
            if escaped {
                if let FocusStep::Moved(next_pane) = ap.cycle(&panes, dir, true) {
                    match next_pane {
                        Pane::Tree => {
                            tf.enter(&tree_items, dir);
                        }
                        Pane::Editor => {
                            ef.enter(&editor_items, dir);
                        }
                    }
                }
            }
        };

        // Tree::A -> Tree::B -> Editor::10 -> Editor::20 -> wraps to Tree::A
        step(FocusDir::Next, &mut active_pane, &mut tree_focus, &mut editor_focus);
        assert_eq!((active_pane.current(), tree_focus.current()), (Some(Pane::Tree), Some(FileId::B)));

        step(FocusDir::Next, &mut active_pane, &mut tree_focus, &mut editor_focus);
        assert_eq!((active_pane.current(), editor_focus.current()), (Some(Pane::Editor), Some(10)));

        step(FocusDir::Next, &mut active_pane, &mut tree_focus, &mut editor_focus);
        assert_eq!((active_pane.current(), editor_focus.current()), (Some(Pane::Editor), Some(20)));

        // Shift+Tab walks cleanly backward into Editor::10, then Tree::B.
        step(FocusDir::Prev, &mut active_pane, &mut tree_focus, &mut editor_focus);
        assert_eq!((active_pane.current(), editor_focus.current()), (Some(Pane::Editor), Some(10)));

        step(FocusDir::Prev, &mut active_pane, &mut tree_focus, &mut editor_focus);
        assert_eq!((active_pane.current(), tree_focus.current()), (Some(Pane::Tree), Some(FileId::B)));
    }

    #[test]
    fn responder_chain_dispatches_same_chord_to_innermost_scope() {
        const S_APP: ScopeId = ScopeId("workspace");
        const S_TREE: ScopeId = ScopeId("file_tree");
        const S_EDIT: ScopeId = ScopeId("editor");

        const A_PALETTE: ActionId = ActionId("app.palette");
        const A_DUP_FILE: ActionId = ActionId("file.duplicate");
        const A_DUP_LINE: ActionId = ActionId("editor.duplicate_line");

        let mut tree_cat = ActionCatalog::new();
        tree_cat
            .scope(S_APP, "Workspace")
            .action(A_PALETTE, "Command Palette", Some(KeyChord::cmd(Key::K)));
        tree_cat
            .scope(S_TREE, "File Tree")
            .subject("roadmap.md")
            .action(A_DUP_FILE, "Duplicate File", Some(KeyChord::cmd(Key::D)));

        let mut edit_cat = ActionCatalog::new();
        edit_cat
            .scope(S_APP, "Workspace")
            .action(A_PALETTE, "Command Palette", Some(KeyChord::cmd(Key::K)));
        edit_cat
            .scope(S_EDIT, "Editor")
            .subject("roadmap.md")
            .action(A_DUP_LINE, "Duplicate Line", Some(KeyChord::cmd(Key::D)));

        let cmd_d = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::D, Modifiers::COMMAND);
        let cmd_k = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::K, Modifiers::COMMAND);

        assert_eq!(tree_cat.resolve_input(&cmd_d), Some(A_DUP_FILE));
        assert_eq!(edit_cat.resolve_input(&cmd_d), Some(A_DUP_LINE));
        // Unhandled global chord still bubbles to root Workspace.
        assert_eq!(tree_cat.resolve_input(&cmd_k), Some(A_PALETTE));
        assert_eq!(edit_cat.resolve_input(&cmd_k), Some(A_PALETTE));
        assert_eq!(tree_cat.focus_path().breadcrumbs(), "Workspace › File Tree · roadmap.md");
    }

    #[test]
    fn modal_scope_blocks_background_shortcuts_and_palette_ranks_innermost_first() {
        const S_APP: ScopeId = ScopeId("workspace");
        const S_TREE: ScopeId = ScopeId("file_tree");
        const S_MODAL: ScopeId = ScopeId("modal");

        const A_DUP: ActionId = ActionId("file.duplicate");
        const A_HELP: ActionId = ActionId("shared.help");
        const A_CLOSE: ActionId = ActionId("modal.close");

        let mut cat = ActionCatalog::new();
        cat.scope(S_APP, "Workspace")
            .action(A_HELP, "Workspace Help", Some(KeyChord::cmd(Key::Slash)));
        cat.scope(S_TREE, "File Tree")
            .action(A_DUP, "Duplicate File", Some(KeyChord::cmd(Key::D)))
            .action(A_HELP, "File Tree Help", Some(KeyChord::cmd(Key::Slash)));

        // Before modal: File Tree shadows Workspace's A_HELP and ranks first.
        let items = cat.palette_items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, A_DUP);
        assert_eq!(items[1].id, A_HELP);
        assert_eq!(items[1].title, "File Tree Help");

        // Push a modal barrier: background Cmd+D must NOT fire!
        cat.modal_scope(S_MODAL, "Confirm Delete")
            .action(A_CLOSE, "Cancel", Some(KeyChord::key(Key::Escape)));

        let cmd_d = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::D, Modifiers::COMMAND);
        let esc = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::Escape, Modifiers::NONE);

        assert_eq!(cat.resolve_input(&cmd_d), None);
        assert_eq!(cat.resolve_input(&esc), Some(A_CLOSE));
        assert_eq!(cat.palette_items().len(), 1);
        assert_eq!(cat.palette_items()[0].id, A_CLOSE);
    }

    #[test]
    fn roving_tabindex_uses_tab_for_regions_and_arrows_inside_list() {
        let items = [FileId::A, FileId::B, FileId::C];
        let mut list = FocusSlot::with(FileId::A);

        let down = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::ArrowDown, Modifiers::NONE);
        let up = FrameInput::idle(0.2, 0.016, Vec2::ZERO).with_key(Key::ArrowUp, Modifiers::NONE);
        let tab = FrameInput::idle(0.3, 0.016, Vec2::ZERO).with_key(Key::Tab, Modifiers::NONE);

        assert_eq!(arrow_direction(&down, FocusAxis::Vertical), Some(FocusDir::Next));
        assert_eq!(arrow_direction(&down, FocusAxis::Horizontal), None);
        assert_eq!(tab_direction(&tab), Some(FocusDir::Next));

        // ArrowDown steps inside the list; stopping at the edge without wrapping.
        assert_eq!(
            list.cycle(&items, arrow_direction(&down, FocusAxis::Vertical).unwrap(), false),
            FocusStep::Moved(FileId::B)
        );
        assert_eq!(
            list.cycle(&items, arrow_direction(&up, FocusAxis::Vertical).unwrap(), false),
            FocusStep::Moved(FileId::A)
        );
    }

    #[test]
    fn text_input_gate_blocks_bare_shortcuts_but_allows_cmd_chords_and_escape() {
        const S_APP: ScopeId = ScopeId("app");
        const A_MODE: ActionId = ActionId("app.mode");
        const A_PALETTE: ActionId = ActionId("app.palette");
        const A_ESC: ActionId = ActionId("app.esc");

        let mut cat = ActionCatalog::new();
        cat.scope(S_APP, "App")
            .action(A_MODE, "Toggle Mode", Some(KeyChord::key(Key::M)))
            .action(A_PALETTE, "Command Palette", Some(KeyChord::cmd(Key::K)))
            .action(A_ESC, "Cancel", Some(KeyChord::key(Key::Escape)));

        let press_m = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::M, Modifiers::NONE);
        let press_k = FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::K, Modifiers::COMMAND);
        let press_esc =
            FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::Escape, Modifiers::NONE);

        // Normal mode: bare `M` works.
        assert_eq!(cat.resolve_input_gated(&press_m, false), Some(A_MODE));

        // Text input focused: bare `M` is suppressed, while `⌘K` and `Esc` still fire.
        assert_eq!(cat.resolve_input_gated(&press_m, true), None);
        assert_eq!(cat.resolve_input_gated(&press_k, true), Some(A_PALETTE));
        assert_eq!(cat.resolve_input_gated(&press_esc, true), Some(A_ESC));

        // `without_text_keys` produces the exact same boundary on FrameInput.
        assert_eq!(cat.resolve_input(&press_m.without_text_keys()), None);
        assert_eq!(cat.resolve_input(&press_k.without_text_keys()), Some(A_PALETTE));
        assert_eq!(cat.resolve_input(&press_esc.without_text_keys()), Some(A_ESC));
    }
}
