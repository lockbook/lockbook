//! Single-line Glyphon text field and borderless pill SearchInput with SoftGlow focus.
//!
//! # Goals & Challenges
//!
//! Single-line fields appear everywhere—renaming files, inviting collaborators,
//! filtering command palettes, and searching vaults. Text inside them must
//! render with the same crisp Glyphon typography as surrounding chrome, place
//! the caret accurately on click, scroll horizontally when queries grow long,
//! and never trigger bare single-key shortcuts while typing.
//!
//! # Approach
//!
//! Share one 3-phase primitive across standard form fields (tonal surface
//! shifting to canvas on focus with SoftGlow focus halo and optional inline
//! error caption) and borderless capsule search bars (leading magnifying glass,
//! trailing hint badge, and one-click clear button). Layout builds a
//! character-boundary hit table once per frame so pointer clicks, word jumps,
//! selections, and caret blink wakeups stay pure and zero-CPU when unfocused.
//!
//! # Implementation
//!
//! handle_input owns pointer focus, hit-index caret placement, clear button
//! priority, selection, word/line jumps, and signals consumed_keyboard so
//! parents gate bare shortcuts cleanly. paint draws strictly from pre-shaped
//! runs and schedules caret blinks via invalid_after.
//!
//! ```ignore
//! let props = text_input::Props::search("Search vault…").trailing_hint("⌘K");
//! let out = text_input::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = text_input::layout(&state, &props, origin, width, m);
//! text_input::paint(&state, &props, &lay, cs, p);
//! ```

use std::borrow::Cow;

use egui::{CursorIcon, FontId, ImeEvent, Key, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use unicode_segmentation::UnicodeSegmentation as _;
use crate::phosphor;

use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::primitives::{button, interact::Interact};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Radii, ShapedShortcut, ShapedText, Space, TextRole,
    Weight, lerp_color, measure_icon, paint_focus_halo, paint_icon_centered, shape_role,
};

/// Default single-line field height (`34pt`, matching `button::Size::Default`).
pub const HEIGHT_DEFAULT: f32 = 34.0;
/// Compact single-line field height (`30pt`, matching `button::Size::Compact`).
pub const HEIGHT_COMPACT: f32 = 30.0;
/// Default natural width when measured without an explicit parent width.
pub const DEFAULT_WIDTH: f32 = 240.0;
/// Half-period of the caret blink cycle in seconds (~530ms on / 530ms off).
pub const CARET_BLINK_HALF_PERIOD: f64 = 0.53;

const ICON_SIZE: f32 = 16.0;
const CLEAR_BTN_SIZE: f32 = 22.0;
const HINT_HEIGHT: f32 = 20.0;
const HINT_PAD_X: f32 = 6.0;
const MAX_UNDO_HISTORY: usize = 64;

/// Declarative configuration for a single-line text input (`text_input::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub placeholder: &'a str,
    pub leading_icon: Option<&'static str>,
    pub clearable: bool,
    pub trailing_hint: Option<&'a str>,
    pub disabled: bool,
    pub error: Option<&'a str>,
    pub compact: bool,
    /// Borderless capsule search bar (Command Palette / inline filter) vs
    /// standard tonal/outlined form field.
    pub search_style: bool,
    /// Mask rendered glyphs as bullets (`•`), suppress ghost completion, and
    /// disable clipboard Copy/Cut on secret buffers.
    pub password: bool,
    /// Optional full completion candidate; when focused, non-empty, not password,
    /// and a case-insensitive prefix match that is strictly longer than `state.text`,
    /// paints the remaining suffix in quiet ink and accepts it on `Tab`.
    pub completion_full: Option<&'a str>,
    /// When `true`, `Tab` is consumed whenever the trimmed buffer is non-empty
    /// (keeping focus in the field even when no ghost completion applies).
    pub claim_tab_when_nonempty: bool,
    /// Select all text automatically when the input transitions from unfocused to focused.
    pub select_all_on_focus: bool,
}

impl<'a> Props<'a> {
    pub const fn new(placeholder: &'a str) -> Self {
        Self {
            placeholder,
            leading_icon: None,
            clearable: false,
            trailing_hint: None,
            disabled: false,
            error: None,
            compact: false,
            search_style: false,
            password: false,
            completion_full: None,
            claim_tab_when_nonempty: false,
            select_all_on_focus: false,
        }
    }

    /// Preset for a borderless pill search input with leading magnifying glass
    /// and clear button.
    pub const fn search(placeholder: &'a str) -> Self {
        Self::new(placeholder)
            .leading_icon(phosphor::SEARCH)
            .clearable(true)
            .search_style(true)
    }

    pub const fn leading_icon(mut self, icon: &'static str) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub const fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    pub const fn trailing_hint(mut self, hint: &'a str) -> Self {
        self.trailing_hint = Some(hint);
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn error(mut self, error: Option<&'a str>) -> Self {
        self.error = error;
        self
    }

    pub const fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub const fn search_style(mut self, search_style: bool) -> Self {
        self.search_style = search_style;
        self
    }

    pub const fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    pub const fn completion(mut self, full: Option<&'a str>) -> Self {
        self.completion_full = full;
        self
    }

    pub const fn claim_tab_when_nonempty(mut self, claim: bool) -> Self {
        self.claim_tab_when_nonempty = claim;
        self
    }

    pub const fn select_all_on_focus(mut self, select: bool) -> Self {
        self.select_all_on_focus = select;
        self
    }

    #[inline]
    pub const fn field_height(&self) -> f32 {
        if self.compact { HEIGHT_COMPACT } else { HEIGHT_DEFAULT }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UndoSnapshot {
    text: String,
    cursor: usize,
    selection_anchor: Option<usize>,
}

/// Retained per-instance editing state — mutated ONLY by [`handle_input`].
#[derive(Clone, Debug, Default)]
pub struct State {
    pub text: String,
    /// Caret position as a Unicode scalar (`char`) index in `0..=char_len`
    /// (aligned to extended grapheme cluster boundaries).
    pub cursor: usize,
    /// Optional selection anchor as a `char` index.
    pub selection_anchor: Option<usize>,
    /// Active uncommitted IME preedit string spliced at `cursor` during composition.
    pub preedit: Option<String>,
    pub focused: bool,
    pub interact: Interact,
    pub clear_btn: button::State,
    pub caret_reset_time: f64,
    /// True while a primary-button drag-selection gesture is active inside this field.
    pub dragging: bool,
    was_focused: bool,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
}

impl State {
    pub const fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            selection_anchor: None,
            preedit: None,
            focused: false,
            interact: Interact::new(),
            clear_btn: button::State::new(),
            caret_reset_time: 0.0,
            dragging: false,
            was_focused: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn with_text(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self { text, cursor, ..Self::new() }
    }

    /// True while an OS IME composition preedit is active.
    #[inline]
    pub fn is_composing(&self) -> bool {
        self.preedit.as_deref().is_some_and(|s| !s.is_empty())
    }

    /// Visible text including any active uncommitted IME preedit spliced at `cursor`.
    pub fn display_text(&self) -> Cow<'_, str> {
        let Some(pre) = self.preedit.as_deref().filter(|s| !s.is_empty()) else {
            return Cow::Borrowed(&self.text);
        };
        let byte_pos = char_to_byte(&self.text, self.cursor.min(self.char_len()));
        let mut combined = String::with_capacity(self.text.len() + pre.len());
        combined.push_str(&self.text[..byte_pos]);
        combined.push_str(pre);
        combined.push_str(&self.text[byte_pos..]);
        Cow::Owned(combined)
    }

    #[inline]
    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    /// Ordered `(start, end)` char range if a non-empty selection exists.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let len = self.char_len();
        let anchor = self.selection_anchor?.min(len);
        let cur = self.cursor.min(len);
        if anchor == cur {
            None
        } else {
            Some((anchor.min(cur), anchor.max(cur)))
        }
    }

    /// Currently selected substring, or `""` when nothing is selected.
    pub fn selected_text(&self) -> &str {
        let Some((lo, hi)) = self.selection_range() else {
            return "";
        };
        let b_lo = char_to_byte(&self.text, lo);
        let b_hi = char_to_byte(&self.text, hi);
        &self.text[b_lo..b_hi]
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.char_len();
        self.selection_anchor = None;
        self.preedit = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Place the caret at `cursor` and selection anchor at `anchor` (char indices,
    /// clamped and snapped to grapheme cluster boundaries). When `anchor == cursor`,
    /// clears any active selection.
    pub fn place_cursor(&mut self, cursor: usize, anchor: usize) {
        self.preedit = None;
        let len = self.char_len();
        let c = snap_to_grapheme_char(&self.text, cursor.min(len));
        let a = snap_to_grapheme_char(&self.text, anchor.min(len));
        self.cursor = c;
        self.selection_anchor = (a != c).then_some(a);
    }

    /// Rewrite the text buffer and remap `(cursor, anchor)` in place (e.g.
    /// compact-key grouping or character filtering). Both input and output
    /// positions are char indices (`anchor == cursor` when no selection).
    /// Returns `true` if the text or selection changed.
    pub fn rewrite(
        &mut self,
        f: impl FnOnce(&str, usize, usize) -> (String, usize, usize),
    ) -> bool {
        let len = self.char_len();
        let cur = self.cursor.min(len);
        let anc = self.selection_anchor.map_or(cur, |a| a.min(len));
        let (new_text, new_cursor, new_anchor) = f(&self.text, cur, anc);
        let new_len = new_text.chars().count();
        let c = snap_to_grapheme_char(&new_text, new_cursor.min(new_len));
        let a = snap_to_grapheme_char(&new_text, new_anchor.min(new_len));
        let new_sel = (a != c).then_some(a);
        let changed =
            new_text != self.text || c != self.cursor || new_sel != self.selection_anchor;
        self.text = new_text;
        self.cursor = c;
        self.selection_anchor = new_sel;
        self.preedit = None;
        changed
    }

    pub fn select_all(&mut self) {
        self.preedit = None;
        let len = self.char_len();
        if len > 0 {
            self.selection_anchor = Some(0);
            self.cursor = len;
        } else {
            self.selection_anchor = None;
            self.cursor = 0;
        }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selection_anchor = None;
        self.preedit = None;
    }

    pub fn focus(&mut self, now: f64) {
        self.focused = true;
        self.caret_reset_time = now;
    }

    pub fn blur(&mut self) {
        self.focused = false;
        self.was_focused = false;
        self.selection_anchor = None;
        self.preedit = None;
        self.dragging = false;
    }

    /// Undo the most recent text edit, returning `true` if state changed.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = UndoSnapshot {
            text: std::mem::replace(&mut self.text, prev.text),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        };
        if self.redo_stack.len() >= MAX_UNDO_HISTORY {
            self.redo_stack.remove(0);
        }
        self.redo_stack.push(current);
        self.cursor = prev.cursor;
        self.selection_anchor = prev.selection_anchor;
        self.preedit = None;
        self.clamp_cursor();
        true
    }

    /// Redo the most recently undone text edit, returning `true` if state changed.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = UndoSnapshot {
            text: std::mem::replace(&mut self.text, next.text),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        };
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(current);
        self.cursor = next.cursor;
        self.selection_anchor = next.selection_anchor;
        self.preedit = None;
        self.clamp_cursor();
        true
    }

    fn push_undo(&mut self) {
        let snap = UndoSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        };
        if self.undo_stack.last().is_some_and(|last| last == &snap) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snap);
        self.redo_stack.clear();
    }

    fn clamp_cursor(&mut self) {
        let len = self.char_len();
        self.cursor = snap_to_grapheme_char(&self.text, self.cursor.min(len));
        if let Some(a) = &mut self.selection_anchor {
            *a = snap_to_grapheme_char(&self.text, (*a).min(len));
            if *a == self.cursor {
                self.selection_anchor = None;
            }
        }
    }

    fn delete_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.selection_range() else {
            return false;
        };
        let b_lo = char_to_byte(&self.text, lo);
        let b_hi = char_to_byte(&self.text, hi);
        self.text.replace_range(b_lo..b_hi, "");
        self.cursor = lo;
        self.selection_anchor = None;
        true
    }

    fn move_cursor(&mut self, target: usize, extend_selection: bool) {
        let target = snap_to_grapheme_char(&self.text, target.min(self.char_len()));
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
            self.cursor = target;
            if self.selection_anchor == Some(self.cursor) {
                self.selection_anchor = None;
            }
        } else {
            self.cursor = target;
            self.selection_anchor = None;
        }
    }
}

/// Output emitted by [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub changed: bool,
    pub cleared: bool,
    pub submitted: bool,
    pub cancelled: bool,
    pub focused: bool,
    /// True when this focused input handled keyboard navigation, editing,
    /// submit/cancel, or text insertion — parents should occlude bare shortcuts.
    pub consumed_keyboard: bool,
    pub pressed_down: bool,
    pub effects: FrameEffects,
}

/// Measured & placed geometry produced by Phase 2 (`measure` / `layout` / `layout_in`).
#[derive(Clone)]
pub struct Layout {
    /// Outer bounding rect including optional error caption below the field.
    pub rect: Rect,
    /// Interactive input field box.
    pub field_rect: Rect,
    pub radius: f32,
    pub leading_icon_center: Option<Pos2>,
    /// Clip viewport for text, selection highlight, and caret.
    pub text_clip_rect: Rect,
    /// Top-left origin of the shaped text run (shifted left by `scroll_x`).
    pub text_origin: Pos2,
    pub scroll_x: f32,
    pub text: Option<ShapedText>,
    pub placeholder: Option<ShapedText>,
    /// Shaped ghost completion suffix positioned directly after `text`, when applicable.
    pub completion_ghost: Option<(ShapedText, Pos2)>,
    pub caret_x: f32,
    pub caret_y_range: (f32, f32),
    pub selection_rect: Option<Rect>,
    /// Underline segment `(x0, x1, y)` under active IME preedit text, if composing.
    pub preedit_underline: Option<(f32, f32, f32)>,
    /// Monotonic grapheme-boundary X positions in text-local space (`len = grapheme_len + 1`).
    pub char_x: Vec<f32>,
    /// Char index corresponding to each grapheme boundary in `char_x`.
    pub char_boundaries: Vec<usize>,
    pub clear_btn: Option<button::Layout>,
    pub trailing_hint: Option<(ShapedShortcut, f32, Rect)>,
    pub error: Option<(ShapedText, Rect)>,
}

impl Layout {
    #[inline]
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }

    /// Translate the entire measured layout so its top-left lands at `origin`.
    pub fn at(mut self, origin: Pos2) -> Self {
        let delta = origin - self.rect.min;
        self.translate_mut(delta);
        self
    }

    fn translate_mut(&mut self, delta: Vec2) {
        self.rect = self.rect.translate(delta);
        self.field_rect = self.field_rect.translate(delta);
        if let Some(c) = &mut self.leading_icon_center {
            *c += delta;
        }
        self.text_clip_rect = self.text_clip_rect.translate(delta);
        self.text_origin += delta;
        if let Some((_, pos)) = &mut self.completion_ghost {
            *pos += delta;
        }
        self.caret_x += delta.x;
        self.caret_y_range.0 += delta.y;
        self.caret_y_range.1 += delta.y;
        if let Some(sr) = &mut self.selection_rect {
            *sr = sr.translate(delta);
        }
        if let Some((x0, x1, y)) = &mut self.preedit_underline {
            *x0 += delta.x;
            *x1 += delta.x;
            *y += delta.y;
        }
        if let Some(cb) = self.clear_btn.take() {
            let next_origin = cb.rect.min + delta;
            self.clear_btn = Some(cb.at(next_origin));
        }
        if let Some((_, lx, br)) = &mut self.trailing_hint {
            *lx += delta.x;
            *br = br.translate(delta);
        }
        if let Some((_, er)) = &mut self.error {
            *er = er.translate(delta);
        }
    }

    /// Convert a screen-space X coordinate into the nearest grapheme-aligned char boundary index.
    pub fn hit_char_index(&self, screen_x: f32) -> usize {
        if self.char_x.len() <= 1 {
            return 0;
        }
        let local_x = screen_x - self.text_origin.x;
        if local_x <= 0.0 {
            return 0;
        }
        let mut best_idx = 0usize;
        let mut best_dist = f32::INFINITY;
        for (i, &x) in self.char_x.iter().enumerate() {
            let d = (x - local_x).abs();
            if d < best_dist {
                best_dist = d;
                best_idx = i;
            }
        }
        self.char_boundaries.get(best_idx).copied().unwrap_or(best_idx)
    }

    /// Convert a screen-space X coordinate into the starting char index of the
    /// grapheme cell directly under `screen_x` (used for double-click word selection).
    pub fn hit_grapheme_start(&self, screen_x: f32) -> usize {
        if self.char_x.len() <= 1 {
            return 0;
        }
        let local_x = screen_x - self.text_origin.x;
        if local_x <= 0.0 {
            return 0;
        }
        let grapheme_count = self.char_x.len() - 1;
        for i in 0..grapheme_count {
            if local_x < self.char_x[i + 1] {
                return self.char_boundaries.get(i).copied().unwrap_or(i);
            }
        }
        self.char_boundaries
            .get(grapheme_count - 1)
            .copied()
            .unwrap_or(grapheme_count - 1)
    }

    /// Screen-space caret rect for positioning the platform IME candidate window.
    pub fn ime_cursor_rect(&self) -> Rect {
        Rect::from_min_max(
            pos2(self.caret_x, self.caret_y_range.0),
            pos2(self.caret_x + 1.0, self.caret_y_range.1),
        )
    }
}

/// Read-only UTF-8 text, selection byte range, and optional active preedit
/// byte range for OS `NSTextInputClient` bridges (macOS Dictation / IME).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImeTextSnapshot {
    /// Visible text (committed text with any active preedit spliced at `cursor`).
    pub text: String,
    /// Ordered selection byte range `[sel_start_byte, sel_end_byte]` in `text`.
    /// While composing, collapsed at the end of the active preedit.
    pub sel_start_byte: usize,
    pub sel_end_byte: usize,
    /// Active uncommitted preedit byte range `(start_byte, end_byte)` in `text`, if any.
    pub marked_byte_range: Option<(usize, usize)>,
}

#[derive(Clone, Debug)]
struct PublishedImeSnapshot {
    pass_nr: u64,
    snapshot: ImeTextSnapshot,
}

fn ime_snapshot_key() -> egui::Id {
    egui::Id::unique("lb_ui_active_text_input_ime_snapshot")
}

/// Build an [`ImeTextSnapshot`] for a focused, enabled, non-password input.
/// Returns `None` when unfocused, disabled, or `props.password` is true so
/// secrets are never exposed to the OS text input system.
pub fn ime_text_snapshot(state: &State, props: &Props<'_>) -> Option<ImeTextSnapshot> {
    if !state.focused || props.disabled || props.password {
        return None;
    }
    let cursor = state.cursor.min(state.char_len());
    let cursor_byte = char_to_byte(&state.text, cursor);
    if let Some(pre) = state.preedit.as_deref().filter(|s| !s.is_empty()) {
        let mut text = String::with_capacity(state.text.len() + pre.len());
        text.push_str(&state.text[..cursor_byte]);
        text.push_str(pre);
        text.push_str(&state.text[cursor_byte..]);
        let end_byte = cursor_byte + pre.len();
        Some(ImeTextSnapshot {
            text,
            sel_start_byte: end_byte,
            sel_end_byte: end_byte,
            marked_byte_range: Some((cursor_byte, end_byte)),
        })
    } else {
        let (lo_byte, hi_byte) = match state.selection_range() {
            Some((lo, hi)) => (char_to_byte(&state.text, lo), char_to_byte(&state.text, hi)),
            None => (cursor_byte, cursor_byte),
        };
        Some(ImeTextSnapshot {
            text: state.text.clone(),
            sel_start_byte: lo_byte,
            sel_end_byte: hi_byte,
            marked_byte_range: None,
        })
    }
}

/// Publish the active focused single-line field's snapshot for this pass so
/// platform IME hosts (macOS Dictation / `NSTextInputClient`) can query it.
/// No-op for unfocused, disabled, or password fields.
pub fn publish_ime_snapshot(ctx: &egui::Context, state: &State, props: &Props<'_>) {
    if let Some(snapshot) = ime_text_snapshot(state, props) {
        let pass_nr = ctx.cumulative_pass_nr();
        ctx.data_mut(|d| {
            d.insert_temp(ime_snapshot_key(), PublishedImeSnapshot { pass_nr, snapshot });
        });
    }
}

/// Read the [`ImeTextSnapshot`] published by whichever `text_input` was focused
/// during the just-completed egui pass (or `None` if none published).
///
/// egui increments `cumulative_pass_nr()` at the end of each pass, so a
/// snapshot published during pass `N` is observed at `cumulative_pass_nr() == N + 1`
/// immediately after `ctx.run` / `ctx.run_pass` returns.
pub fn current_ime_snapshot(ctx: &egui::Context) -> Option<ImeTextSnapshot> {
    let pass_nr = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<PublishedImeSnapshot>(ime_snapshot_key()))
        .filter(|p| p.pass_nr.saturating_add(1) == pass_nr)
        .map(|p| p.snapshot)
}

/// Build an [`egui::output::IMEOutput`] for `ctx.output_mut(|o| o.ime = ...)`
/// when this text input is focused and enabled.
pub fn ime_output(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
) -> Option<egui::output::IMEOutput> {
    if !state.focused || props.disabled {
        return None;
    }
    Some(egui::output::IMEOutput {
        purpose: if props.password {
            egui::IMEPurpose::Password
        } else {
            egui::IMEPurpose::Normal
        },
        rect: layout.field_rect,
        cursor_rect: layout.ime_cursor_rect(),
        should_interrupt_composition: false,
    })
}

fn clear_button_props() -> button::Props<'static> {
    button::Props::icon_only(button::Variant::Ghost, phosphor::X)
        .compact()
        .pill(true)
}

/// **Phase 1 — Input (`&mut State`)**.
///
/// Mutates only `state` in response to pointer and keyboard events; never
/// measures or paints.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    state.clamp_cursor();

    let mut effects = FrameEffects::default();
    let mut changed = false;
    let mut cleared = false;
    let mut submitted = false;
    let mut cancelled = false;
    let mut consumed_keyboard = false;
    let mut pressed_down = false;

    if props.disabled {
        let was_focused = state.focused;
        state.blur();
        let res = state.interact.handle_input(
            layout.map(|l| l.field_rect),
            false,
            false,
            input,
        );
        effects.merge(res.effects);
        if was_focused {
            effects.request_repaint();
        }
        return Output {
            changed: false,
            cleared: false,
            submitted: false,
            cancelled: false,
            focused: false,
            consumed_keyboard: false,
            pressed_down: false,
            effects,
        };
    }

    // Apply select_all_on_focus when focus was gained programmatically since last frame.
    if state.focused && !state.was_focused && props.select_all_on_focus && !state.text.is_empty() {
        state.select_all();
        state.caret_reset_time = input.time;
        effects.request_repaint();
    }

    // 1. Clear button has hit priority over the text region.
    let clear_lay = layout.and_then(|l| l.clear_btn.as_ref());
    let over_clear = clear_lay
        .zip(input.pointer.pos)
        .is_some_and(|(cl, pos)| cl.rect.contains(pos));

    if let Some(cl) = clear_lay {
        let clear_props = clear_button_props();
        let clear_out = button::handle_input(&mut state.clear_btn, &clear_props, Some(cl), input);
        effects.merge(clear_out.effects);
        if clear_out.clicked {
            if !state.text.is_empty() {
                state.push_undo();
            }
            state.clear();
            state.focus(input.time);
            changed = true;
            cleared = true;
            effects.request_repaint();
        }
    }

    // 2. Field pointer hover, focus, multi-click, caret placement, and drag selection.
    let field_rect = layout.map(|l| l.field_rect);
    let field_input = if over_clear { input.occlude_pointer() } else { input.clone() };
    let inter = state.interact.handle_input(field_rect, true, state.focused, &field_input);
    effects.merge(inter.effects);

    if (inter.hovered && !over_clear) || state.dragging {
        effects.set_cursor(CursorIcon::Text);
    }

    if !input.pointer.primary_down || !state.focused {
        state.dragging = false;
    }

    let pointer_inside = field_rect
        .zip(input.pointer.pos)
        .is_some_and(|(r, p)| r.contains(p));

    let mut handled_multi_click = false;
    if input.pointer.primary_click_count >= 2 && !over_clear && pointer_inside {
        handled_multi_click = true;
        if input.pointer.primary_pressed {
            pressed_down = true;
        }
        state.focused = true;
        state.preedit = None;
        state.dragging = false;
        state.caret_reset_time = input.time;
        if input.pointer.primary_click_count >= 3 || props.password {
            state.select_all();
        } else if let (Some(lay), Some(pos)) = (layout, input.pointer.pos) {
            let idx = lay.hit_grapheme_start(pos.x);
            let (lo, hi) = word_range_at(&state.text, idx);
            if lo < hi {
                state.selection_anchor = Some(lo);
                state.cursor = hi;
            } else {
                state.selection_anchor = None;
                state.cursor = lo;
            }
        }
        effects.request_repaint();
    }

    if !handled_multi_click && input.pointer.primary_pressed && !over_clear {
        if pointer_inside {
            let newly_focused = !state.focused;
            pressed_down = true;
            state.focused = true;
            state.preedit = None;
            state.caret_reset_time = input.time;
            if newly_focused && props.select_all_on_focus && !state.text.is_empty() {
                state.select_all();
                state.dragging = false;
            } else if let (Some(lay), Some(pos)) = (layout, input.pointer.pos) {
                let idx = lay.hit_char_index(pos.x);
                state.move_cursor(idx, input.modifiers.shift);
                state.dragging = true;
            }
            effects.request_repaint();
        } else if state.focused {
            state.blur();
            effects.request_repaint();
        }
    }

    if state.dragging && input.pointer.primary_down && !input.pointer.primary_pressed {
        if let (Some(lay), Some(pos)) = (layout, input.pointer.pos) {
            let idx = lay.hit_char_index(pos.x);
            if idx != state.cursor {
                state.move_cursor(idx, true);
                state.caret_reset_time = input.time;
                effects.request_repaint();
            }
        }
    }

    // 3. IME composition, clipboard, and keyboard editing while focused.
    if state.focused {
        for ime in &input.ime {
            match ime {
                #[allow(deprecated)]
                ImeEvent::Enabled => {
                    consumed_keyboard = true;
                }
                ImeEvent::Preedit { text: s, .. } => {
                    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
                    if clean.is_empty() {
                        state.preedit = None;
                    } else {
                        if state.selection_range().is_some() {
                            state.push_undo();
                            state.delete_selection();
                        }
                        state.preedit = Some(clean);
                    }
                    state.caret_reset_time = input.time;
                    consumed_keyboard = true;
                    effects.request_repaint();
                }
                ImeEvent::Commit(s) => {
                    state.preedit = None;
                    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        state.push_undo();
                        state.delete_selection();
                        let byte_pos = char_to_byte(&state.text, state.cursor);
                        state.text.insert_str(byte_pos, &clean);
                        state.cursor += clean.chars().count();
                        state.selection_anchor = None;
                        changed = true;
                    }
                    state.caret_reset_time = input.time;
                    consumed_keyboard = true;
                    effects.request_repaint();
                }
                ImeEvent::DeleteSurrounding { before_chars, after_chars } => {
                    state.preedit = None;
                    let total = state.text.chars().count();
                    let start = state.cursor.saturating_sub(*before_chars);
                    let end = state.cursor.saturating_add(*after_chars).min(total);
                    if start < end {
                        state.push_undo();
                        let start_b = char_to_byte(&state.text, start);
                        let end_b = char_to_byte(&state.text, end);
                        state.text.replace_range(start_b..end_b, "");
                        state.cursor = snap_to_grapheme_char(&state.text, start);
                        state.selection_anchor = None;
                        changed = true;
                    }
                    state.caret_reset_time = input.time;
                    consumed_keyboard = true;
                    effects.request_repaint();
                }
                #[allow(deprecated)]
                ImeEvent::Disabled => {
                    if state.preedit.take().is_some() {
                        effects.request_repaint();
                    }
                }
            }
        }

        // While an IME preedit is active, the platform IME owns editing/submit
        // keys until composition commits or cancels.
        if !state.is_composing() {
            // Clipboard events (`Copy`, `Cut`, `Paste`).
            if input.copy {
                if props.password {
                    consumed_keyboard = true;
                } else {
                    let sel = state.selected_text();
                    if !sel.is_empty() {
                        effects.copy_text(sel.to_owned());
                        consumed_keyboard = true;
                    }
                }
            }

            if input.cut {
                if props.password {
                    consumed_keyboard = true;
                } else {
                    let sel = state.selected_text().to_owned();
                    if !sel.is_empty() {
                        state.push_undo();
                        effects.copy_text(sel);
                        state.delete_selection();
                        state.caret_reset_time = input.time;
                        changed = true;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                }
            }

            if let Some(raw) = &input.paste {
                let normalized = raw.replace("\r\n", " ").replace(['\n', '\r'], " ");
                let clean: String = normalized.chars().filter(|c| !c.is_control()).collect();
                if !clean.is_empty() {
                    state.push_undo();
                    state.delete_selection();
                    let byte_pos = char_to_byte(&state.text, state.cursor);
                    state.text.insert_str(byte_pos, &clean);
                    state.cursor += clean.chars().count();
                    state.selection_anchor = None;
                    state.caret_reset_time = input.time;
                    changed = true;
                    consumed_keyboard = true;
                    effects.request_repaint();
                } else {
                    consumed_keyboard = true;
                }
            }

            for press in &input.keys {
                let word_mod = press.modifiers.alt || press.modifiers.ctrl;
                let cmd_mod = press.modifiers.command;
                let shift = press.modifiers.shift;

                match press.key {
                    Key::Escape => {
                        cancelled = true;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::Enter => {
                        submitted = true;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::Tab if press.modifiers.is_none() => {
                        let accepted = if !props.password && !state.text.is_empty() {
                            props
                                .completion_full
                                .filter(|full| completion_ghost_suffix(&state.text, full).is_some())
                        } else {
                            None
                        };
                        if let Some(full) = accepted {
                            state.push_undo();
                            state.text = full.to_owned();
                            state.cursor = state.char_len();
                            state.selection_anchor = None;
                            state.caret_reset_time = input.time;
                            changed = true;
                            consumed_keyboard = true;
                            effects.request_repaint();
                        } else if props.claim_tab_when_nonempty && !state.text.trim().is_empty() {
                            consumed_keyboard = true;
                        }
                    }
                    Key::Z if (cmd_mod || press.modifiers.ctrl) && shift => {
                        if state.redo() {
                            changed = true;
                            state.caret_reset_time = input.time;
                            effects.request_repaint();
                        }
                        consumed_keyboard = true;
                    }
                    Key::Z if (cmd_mod || press.modifiers.ctrl) && !shift => {
                        if state.undo() {
                            changed = true;
                            state.caret_reset_time = input.time;
                            effects.request_repaint();
                        }
                        consumed_keyboard = true;
                    }
                    Key::Y if press.modifiers.ctrl && !press.modifiers.mac_cmd && !shift => {
                        if state.redo() {
                            changed = true;
                            state.caret_reset_time = input.time;
                            effects.request_repaint();
                        }
                        consumed_keyboard = true;
                    }
                    Key::A if cmd_mod || press.modifiers.ctrl => {
                        state.select_all();
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::ArrowLeft => {
                        let target = if cmd_mod {
                            0
                        } else if word_mod {
                            let origin = if !shift {
                                state.selection_range().map_or(state.cursor, |(lo, _)| lo)
                            } else {
                                state.cursor
                            };
                            prev_word_boundary(&state.text, origin)
                        } else if !shift {
                            if let Some((lo, _)) = state.selection_range() {
                                lo
                            } else {
                                prev_grapheme_char(&state.text, state.cursor)
                            }
                        } else {
                            prev_grapheme_char(&state.text, state.cursor)
                        };
                        state.move_cursor(target, shift);
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::ArrowRight => {
                        let len = state.char_len();
                        let target = if cmd_mod {
                            len
                        } else if word_mod {
                            let origin = if !shift {
                                state.selection_range().map_or(state.cursor, |(_, hi)| hi)
                            } else {
                                state.cursor
                            };
                            next_word_boundary(&state.text, origin)
                        } else if !shift {
                            if let Some((_, hi)) = state.selection_range() {
                                hi
                            } else {
                                next_grapheme_char(&state.text, state.cursor)
                            }
                        } else {
                            next_grapheme_char(&state.text, state.cursor)
                        };
                        state.move_cursor(target, shift);
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::Home => {
                        state.move_cursor(0, shift);
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::End => {
                        let len = state.char_len();
                        state.move_cursor(len, shift);
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::Backspace => {
                        if state.selection_range().is_some() {
                            state.push_undo();
                            state.delete_selection();
                            changed = true;
                        } else if state.cursor > 0 {
                            state.push_undo();
                            let start = if cmd_mod {
                                0
                            } else if word_mod {
                                prev_word_boundary(&state.text, state.cursor)
                            } else {
                                prev_grapheme_char(&state.text, state.cursor)
                            };
                            let b_lo = char_to_byte(&state.text, start);
                            let b_hi = char_to_byte(&state.text, state.cursor);
                            state.text.replace_range(b_lo..b_hi, "");
                            state.cursor = start;
                            changed = true;
                        }
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    Key::Delete => {
                        let len = state.char_len();
                        if state.selection_range().is_some() {
                            state.push_undo();
                            state.delete_selection();
                            changed = true;
                        } else if state.cursor < len {
                            state.push_undo();
                            let end = if cmd_mod {
                                len
                            } else if word_mod {
                                next_word_boundary(&state.text, state.cursor)
                            } else {
                                next_grapheme_char(&state.text, state.cursor)
                            };
                            let b_lo = char_to_byte(&state.text, state.cursor);
                            let b_hi = char_to_byte(&state.text, end);
                            state.text.replace_range(b_lo..b_hi, "");
                            changed = true;
                        }
                        state.caret_reset_time = input.time;
                        consumed_keyboard = true;
                        effects.request_repaint();
                    }
                    _ => {}
                }
            }

            // Plain text insertion (strip control chars so single-line invariant holds).
            if !input.text.is_empty() {
                let clean: String = input.text.chars().filter(|c| !c.is_control()).collect();
                if !clean.is_empty() {
                    state.push_undo();
                    state.delete_selection();
                    let byte_pos = char_to_byte(&state.text, state.cursor);
                    state.text.insert_str(byte_pos, &clean);
                    state.cursor += clean.chars().count();
                    state.selection_anchor = None;
                    state.caret_reset_time = input.time;
                    changed = true;
                    consumed_keyboard = true;
                    effects.request_repaint();
                }
            }
        } else if !input.keys.is_empty() || input.copy || input.cut || input.paste.is_some() {
            consumed_keyboard = true;
        }
    }

    state.was_focused = state.focused;

    Output {
        changed,
        cleared,
        submitted,
        cancelled,
        focused: state.focused,
        consumed_keyboard,
        pressed_down,
        effects,
    }
}

/// **Phase 2a — Measure at default width (`240pt`, pure `&`)**.
pub fn measure(state: &State, props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
    build_layout(state, props, Pos2::ZERO, DEFAULT_WIDTH, None, m)
}

/// **Phase 2a — Measure at a specific width (`pure &`)**.
pub fn measure_width(state: &State, props: &Props<'_>, width: f32, m: &MeasureCtx<'_>) -> Layout {
    build_layout(state, props, Pos2::ZERO, width, None, m)
}

/// **Phase 2b — Measure & place at `origin` with explicit `width` (`pure &`)**.
pub fn layout(
    state: &State,
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> Layout {
    build_layout(state, props, origin, width, None, m)
}

/// **Phase 2b — Place inside a parent-assigned `rect` (`pure &`)**.
pub fn layout_in(state: &State, props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
    build_layout(state, props, rect.min, rect.width(), Some(rect.height()), m)
}

fn build_layout(
    state: &State,
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    assigned_h: Option<f32>,
    m: &MeasureCtx<'_>,
) -> Layout {
    let w = width.max(48.0);
    let field_h = props.field_height();
    let field_rect = Rect::from_min_size(origin, vec2(w, field_h));
    let radius = if props.search_style { Radii::pill(field_h) } else { Radii::control(field_h) };
    let cy = field_rect.center().y;

    let pad_l = if props.leading_icon.is_some() { Space::S8.pts() } else { Space::S12.pts() };
    let pad_r = Space::S8.pts();

    let mut content_left = field_rect.left() + pad_l;
    let leading_icon_center = props.leading_icon.map(|glyph| {
        let iw = measure_icon(m, glyph, ICON_SIZE, IconVariant::Regular).max(ICON_SIZE);
        let center = pos2(content_left + iw * 0.5, cy);
        content_left += iw + Space::S8.pts();
        center
    });

    let mut content_right = field_rect.right() - Space::S12.pts();

    let display = state.display_text();
    let has_visible = !display.is_empty();

    let show_clear = props.clearable && !state.text.is_empty() && !props.disabled;
    let clear_btn = if show_clear {
        let btn_rect = Rect::from_center_size(
            pos2(field_rect.right() - pad_r - CLEAR_BTN_SIZE * 0.5, cy),
            vec2(CLEAR_BTN_SIZE, CLEAR_BTN_SIZE),
        );
        content_right = btn_rect.left() - Space::S4.pts();
        Some(button::layout_in(&clear_button_props(), btn_rect, m))
    } else {
        None
    };

    let trailing_hint = if !show_clear && !has_visible {
        props.trailing_hint.map(|hint| {
            let sc = ShapedShortcut::shape(m, hint);
            let badge_w = (sc.width + HINT_PAD_X * 2.0).ceil().max(HINT_HEIGHT);
            let badge_rect = Rect::from_center_size(
                pos2(field_rect.right() - pad_r - badge_w * 0.5, cy),
                vec2(badge_w, HINT_HEIGHT),
            );
            let left_x = badge_rect.center().x - sc.width * 0.5;
            content_right = badge_rect.left() - Space::S8.pts();
            (sc, left_x, badge_rect)
        })
    } else {
        None
    };

    let clip_w = (content_right - content_left).max(8.0);
    let text_clip_rect = Rect::from_min_max(
        pos2(content_left, field_rect.top() + 2.0),
        pos2(content_left + clip_w, field_rect.bottom() - 2.0),
    );

    // Shape visible text (committed text + active IME preedit) or placeholder.
    let char_len = state.char_len();
    let cursor = state.cursor.min(char_len);
    let preedit_len = state
        .preedit
        .as_deref()
        .map_or(0, |s| s.chars().count());

    let (
        text,
        placeholder,
        text_top,
        total_w,
        caret_local_x,
        selection_local,
        preedit_local,
        char_x,
        char_boundaries,
    ) = if !has_visible {
        let ph = (!props.placeholder.is_empty()).then(|| {
            shape_role(m, TextRole::Body, Some(Weight::Regular), props.placeholder, clip_w, 1)
        });
        let top = ph.as_ref().map_or(
            cy - TextRole::Body.line_height() * 0.5,
            |s| s.metrics.box_top_for_optical_center(cy),
        );
        (None, ph, top, 0.0, 0.0, None, None, vec![0.0], vec![0])
    } else {
        let char_boundaries = grapheme_char_boundaries(&display);
        let grapheme_count = char_boundaries.len().saturating_sub(1);
        let caret_char = cursor + preedit_len;

        if props.password {
            let masked = "•".repeat(grapheme_count);
            let sh = shape_role(m, TextRole::Body, Some(Weight::Regular), &masked, f32::INFINITY, 1);
            let top = sh.metrics.box_top_for_optical_center(cy);
            let total_w = sh.width();
            let char_x = build_uniform_x_table(grapheme_count, total_w);
            let caret_g = char_idx_to_grapheme_idx(&char_boundaries, caret_char);
            let caret_x = measure_prefix_width(m, &masked, caret_g, total_w);
            let sel_local = if preedit_len > 0 {
                None
            } else {
                state.selection_range().map(|(lo, hi)| {
                    let lo_g = char_idx_to_grapheme_idx(&char_boundaries, lo);
                    let hi_g = char_idx_to_grapheme_idx(&char_boundaries, hi);
                    let x0 = measure_prefix_width(m, &masked, lo_g, total_w);
                    let x1 = measure_prefix_width(m, &masked, hi_g, total_w);
                    (x0, x1)
                })
            };
            let pre_local = (preedit_len > 0).then(|| {
                let cur_g = char_idx_to_grapheme_idx(&char_boundaries, cursor);
                let x0 = measure_prefix_width(m, &masked, cur_g, total_w);
                (x0, caret_x)
            });
            (Some(sh), None, top, total_w, caret_x, sel_local, pre_local, char_x, char_boundaries)
        } else {
            let sh =
                shape_role(m, TextRole::Body, Some(Weight::Regular), &display, f32::INFINITY, 1);
            let top = sh.metrics.box_top_for_optical_center(cy);
            let total_w = sh.width();
            let char_x = build_grapheme_x_table(m, &display, total_w);
            let caret_x = measure_prefix_width(m, &display, caret_char, total_w);
            let sel_local = if preedit_len > 0 {
                None
            } else {
                state.selection_range().map(|(lo, hi)| {
                    let x0 = measure_prefix_width(m, &display, lo, total_w);
                    let x1 = measure_prefix_width(m, &display, hi, total_w);
                    (x0, x1)
                })
            };
            let pre_local = (preedit_len > 0).then(|| {
                let x0 = measure_prefix_width(m, &display, cursor, total_w);
                (x0, caret_x)
            });
            (Some(sh), None, top, total_w, caret_x, sel_local, pre_local, char_x, char_boundaries)
        }
    };

    // Keep caret inside the visible text clip viewport.
    let caret_pad = 2.0;
    let scroll_x = if caret_local_x > clip_w - caret_pad {
        caret_local_x - (clip_w - caret_pad)
    } else {
        0.0
    };

    let text_origin = pos2(text_clip_rect.left() - scroll_x, text_top);
    let completion_ghost = if state.focused
        && !props.disabled
        && !props.password
        && !state.is_composing()
        && has_visible
    {
        props
            .completion_full
            .and_then(|full| completion_ghost_suffix(&state.text, full))
            .map(|suffix| {
                let sh =
                    shape_role(m, TextRole::Body, Some(Weight::Regular), suffix, f32::INFINITY, 1);
                let top = sh.metrics.box_top_for_optical_center(cy);
                (sh, pos2(text_origin.x + total_w, top))
            })
    } else {
        None
    };

    let caret_x = text_origin.x + caret_local_x;
    let caret_h = (TextRole::Body.size() + 3.0).min(field_h - 8.0);
    let caret_y_range = (cy - caret_h * 0.5, cy + caret_h * 0.5);

    let selection_rect = selection_local.map(|(x0, x1)| {
        Rect::from_min_max(
            pos2(text_origin.x + x0, caret_y_range.0 - 1.0),
            pos2(text_origin.x + x1, caret_y_range.1 + 1.0),
        )
    });

    let preedit_underline = preedit_local.map(|(x0, x1)| {
        (text_origin.x + x0, text_origin.x + x1, caret_y_range.1 + 0.5)
    });

    // Optional error caption below the input box.
    let error = props.error.filter(|e| !e.is_empty()).map(|msg| {
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), msg, w, 2);
        let er = Rect::from_min_size(
            pos2(field_rect.left() + Space::S4.pts(), field_rect.bottom() + Space::S4.pts()),
            sh.size().to_vec2(),
        );
        (sh, er)
    });

    let natural_h = match &error {
        Some((_, er)) => er.bottom() - origin.y,
        None => field_h,
    };
    let final_h = assigned_h.map_or(natural_h, |h| h.max(natural_h));
    let rect = Rect::from_min_size(origin, vec2(w, final_h));

    Layout {
        rect,
        field_rect,
        radius,
        leading_icon_center,
        text_clip_rect,
        text_origin,
        scroll_x,
        text,
        placeholder,
        completion_ghost,
        caret_x,
        caret_y_range,
        selection_rect,
        preedit_underline,
        char_x,
        char_boundaries,
        clear_btn,
        trailing_hint,
        error,
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)**.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let hover_e = p.sample(state.interact.hover_channel());
    let hc = cs.contrast == Contrast::High;
    let has_error = props.error.is_some_and(|e| !e.is_empty());

    let fill = if props.disabled {
        cs.neutral.subtle
    } else if props.search_style {
        lerp_color(cs.neutral.fill, cs.neutral.fill_hover, hover_e * 0.5)
    } else if state.focused {
        cs.neutral.canvas
    } else {
        lerp_color(cs.neutral.subtle, cs.neutral.fill, hover_e * 0.45)
    };

    p.rect_filled(layout.field_rect, layout.radius, fill);

    // Border & focus halo discipline:
    // - Error shows a crisp danger border.
    // - Focused shows Lockbook's shared SoftGlow `paint_focus_halo` (unless error).
    // - High Contrast always adds a crisp 1pt boundary; Standard keeps search bars
    //   borderless and normal fields quiet with a subtle resting hairline.
    if has_error && !props.disabled {
        p.rect_stroke(
            layout.field_rect,
            layout.radius,
            Stroke::new(1.0, cs.danger().border_strong),
            StrokeKind::Inside,
        );
        if state.focused {
            let halo = cs.danger().border_strong.gamma_multiply(0.32);
            p.rect_stroke(
                layout.field_rect.expand(1.5),
                layout.radius + 1.5,
                Stroke::new(3.0, halo),
                StrokeKind::Outside,
            );
        }
    } else if state.focused && !props.disabled {
        paint_focus_halo(p, layout.field_rect, layout.radius, cs);
    } else if hc {
        let bdr = if props.disabled { cs.neutral.border_subtle } else { cs.neutral.border_strong };
        p.rect_stroke(layout.field_rect, layout.radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
    } else if !props.search_style {
        let bdr = lerp_color(cs.neutral.border_subtle, cs.neutral.border, hover_e);
        p.rect_stroke(layout.field_rect, layout.radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
    }

    if let (Some(glyph), Some(center)) = (props.leading_icon, layout.leading_icon_center) {
        let ink = if props.disabled {
            if hc { cs.neutral.text_muted } else { cs.neutral.mid }
        } else if state.focused {
            cs.neutral.text_secondary
        } else {
            cs.neutral.text_muted
        };
        paint_icon_centered(p, center, glyph, ICON_SIZE, IconVariant::Regular, ink);
    }

    // Clipped text, selection highlight band, and blinking caret.
    p.with_clip(layout.text_clip_rect, |p| {
        if state.focused && !props.disabled {
            if let Some(sel_rect) = layout.selection_rect {
                p.rect_filled(sel_rect, 2.0, cs.accent().tint_hover);
            }
        }

        if let Some(sh) = &layout.text {
            let ink = if props.disabled {
                if hc { cs.neutral.text_muted } else { cs.neutral.mid }
            } else {
                cs.neutral.text_primary
            };
            sh.paint_at(p, layout.text_origin, ink);
            if let Some((ghost, ghost_origin)) = &layout.completion_ghost {
                ghost.paint_at(p, *ghost_origin, cs.neutral.text_muted);
            }
            if let Some((x0, x1, y)) = layout.preedit_underline {
                p.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, ink));
            }
        } else if let Some(ph) = &layout.placeholder {
            let ink = if props.disabled && !hc { cs.neutral.mid } else { cs.neutral.text_muted };
            ph.paint_at(p, layout.text_origin, ink);
        }

        if state.focused && !props.disabled {
            let elapsed = (p.time - state.caret_reset_time).max(0.0);
            let phase = (elapsed / CARET_BLINK_HALF_PERIOD).floor() as u64;
            let next_toggle = state.caret_reset_time + (phase + 1) as f64 * CARET_BLINK_HALF_PERIOD;
            p.invalid_after(next_toggle);

            if phase.is_multiple_of(2) {
                let caret_col = if has_error { cs.danger().solid } else { cs.accent().solid };
                p.line_segment(
                    [pos2(layout.caret_x, layout.caret_y_range.0), pos2(layout.caret_x, layout.caret_y_range.1)],
                    Stroke::new(1.5, caret_col),
                );
            }
        }
    });

    if let Some(cl) = &layout.clear_btn {
        button::paint(&state.clear_btn, &clear_button_props(), cl, cs, p);
    }

    if let Some((sc, left_x, badge_rect)) = &layout.trailing_hint {
        let r = Radii::CHIP;
        p.rect_filled(*badge_rect, r, cs.neutral.fill);
        if hc {
            p.rect_stroke(*badge_rect, r, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
        }
        sc.paint_at_center_y(p, *left_x, badge_rect.center().y, cs.neutral.text_muted);
    }

    if let Some((sh, er)) = &layout.error {
        sh.paint_at(p, er.min, cs.danger().ink);
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

fn byte_to_char(s: &str, byte_idx: usize) -> usize {
    let clamped = byte_idx.min(s.len());
    s[..clamped].chars().count()
}

/// Previous extended grapheme cluster boundary strictly before `cursor` (in char indices).
fn prev_grapheme_char(s: &str, cursor: usize) -> usize {
    let byte_pos = char_to_byte(s, cursor);
    let prev_byte = s[..byte_pos]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(b, _)| b);
    byte_to_char(s, prev_byte)
}

/// Next extended grapheme cluster boundary strictly after `cursor` (in char indices).
fn next_grapheme_char(s: &str, cursor: usize) -> usize {
    let byte_pos = char_to_byte(s, cursor);
    let next_byte = s[byte_pos..]
        .graphemes(true)
        .next()
        .map_or(s.len(), |g| byte_pos + g.len());
    byte_to_char(s, next_byte)
}

/// Snap an arbitrary char index to the grapheme cluster boundary at or before `char_idx`.
fn snap_to_grapheme_char(s: &str, char_idx: usize) -> usize {
    let byte_pos = char_to_byte(s, char_idx);
    if byte_pos >= s.len() {
        return s.chars().count();
    }
    for (b, g) in s.grapheme_indices(true) {
        if byte_pos == b {
            return char_idx;
        }
        if byte_pos < b + g.len() {
            return byte_to_char(s, b);
        }
    }
    s.chars().count()
}

/// Char indices of every extended grapheme cluster boundary in `s` (length `grapheme_count + 1`).
fn grapheme_char_boundaries(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut char_acc = 0usize;
    for g in s.graphemes(true) {
        out.push(char_acc);
        char_acc += g.chars().count();
    }
    out.push(char_acc);
    out
}

fn char_idx_to_grapheme_idx(char_boundaries: &[usize], char_idx: usize) -> usize {
    match char_boundaries.binary_search(&char_idx) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    }
}

/// Whitespace and punctuation runs are not words: ⌥← / ⌥⌫ skip over them.
fn is_word(segment: &str) -> bool {
    segment.chars().any(char::is_alphanumeric)
}

/// Start of the last UAX #29 word ending before `cursor` (in char indices).
fn prev_word_boundary(s: &str, cursor: usize) -> usize {
    let byte_pos = char_to_byte(s, cursor);
    let target_byte = s[..byte_pos]
        .split_word_bound_indices()
        .filter(|(_, w)| is_word(w))
        .map(|(i, _)| i)
        .next_back()
        .unwrap_or(0);
    byte_to_char(s, target_byte)
}

/// End of the first UAX #29 word starting at or after `cursor` (in char indices).
fn next_word_boundary(s: &str, cursor: usize) -> usize {
    let byte_pos = char_to_byte(s, cursor);
    let target_byte = s[byte_pos..]
        .split_word_bound_indices()
        .find(|(_, w)| is_word(w))
        .map(|(i, w)| byte_pos + i + w.len())
        .unwrap_or(s.len());
    byte_to_char(s, target_byte)
}

/// Return the `(start_char, end_char)` range of the UAX #29 word/token at `char_idx`.
fn word_range_at(s: &str, char_idx: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let byte_pos = char_to_byte(s, char_idx);
    let mut last_seg: Option<(usize, usize)> = None;
    for (b, seg) in s.split_word_bound_indices() {
        let end = b + seg.len();
        if byte_pos >= b && byte_pos < end {
            return (byte_to_char(s, b), byte_to_char(s, end));
        }
        last_seg = Some((b, end));
    }
    if let Some((b, end)) = last_seg {
        (byte_to_char(s, b), byte_to_char(s, end))
    } else {
        (0, s.chars().count())
    }
}

/// Compute the remaining suffix of `full` when `typed` is a non-empty, strictly
/// shorter, case-insensitive prefix of `full`.
fn completion_ghost_suffix<'a>(typed: &str, full: &'a str) -> Option<&'a str> {
    if typed.is_empty() {
        return None;
    }
    let mut t_chars = typed.chars();
    let mut f_indices = full.char_indices();
    loop {
        match (t_chars.next(), f_indices.next()) {
            (Some(tc), Some((_, fc))) => {
                if !tc.to_lowercase().eq(fc.to_lowercase()) {
                    return None;
                }
            }
            (None, Some((byte_idx, _))) => return Some(&full[byte_idx..]),
            (None, None) | (Some(_), None) => return None,
        }
    }
}

fn measure_prefix_width(m: &MeasureCtx<'_>, text: &str, char_idx: usize, total_w: f32) -> f32 {
    if char_idx == 0 {
        return 0.0;
    }
    let byte_idx = char_to_byte(text, char_idx);
    if byte_idx >= text.len() {
        return total_w;
    }
    shape_role(m, TextRole::Body, Some(Weight::Regular), &text[..byte_idx], f32::INFINITY, 1)
        .width()
}

fn build_uniform_x_table(count: usize, total_w: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(count + 1);
    out.push(0.0);
    if count == 0 {
        return out;
    }
    let step = total_w / count as f32;
    for i in 1..count {
        out.push(step * i as f32);
    }
    out.push(total_w);
    out
}

fn build_grapheme_x_table(m: &MeasureCtx<'_>, text: &str, total_w: f32) -> Vec<f32> {
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    let mut out = Vec::with_capacity(graphemes.len() + 1);
    out.push(0.0);
    if graphemes.is_empty() {
        return out;
    }

    let font_size = TextRole::Body.size();
    let font_id = FontId::proportional(font_size);
    let raw_widths: Vec<f32> = m.egui_ctx().fonts_mut(|f| {
        graphemes
            .iter()
            .map(|g| {
                let mut chars = g.chars();
                let first = chars.next().unwrap_or(' ');
                if chars.next().is_none() {
                    f.glyph_width(&font_id, first).max(1.0)
                } else if g.contains('\u{200d}') || first as u32 >= 0x1F000 {
                    font_size
                } else {
                    f.glyph_width(&font_id, first).max(1.0)
                }
            })
            .collect()
    });
    let raw_sum: f32 = raw_widths.iter().sum();
    let scale = if raw_sum > 0.0 { total_w / raw_sum } else { 0.0 };

    let mut acc = 0.0_f32;
    for w in raw_widths {
        acc += w * scale;
        out.push(acc);
    }
    if let Some(last) = out.last_mut() {
        *last = total_w;
    }
    out
}

#[cfg(test)]
mod tests {
    use egui::{LayerId, Modifiers, Order};
    use crate::palette_v2::Mode;

    use super::*;
    use crate::tokens::ThemeSeed;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        crate::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = crate::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn text_insertion_backspace_delete_and_word_jumps() {
        let mut st = State::new();
        st.focus(1.0);
        let props = Props::new("Search notes…");

        // Type "hello world"
        let mut inp = FrameInput::idle(1.1, 0.016, Vec2::ZERO);
        inp.text = "hello world".to_owned();
        let out = handle_input(&mut st, &props, None, &inp);
        assert!(out.changed);
        assert!(out.consumed_keyboard);
        assert_eq!(st.text, "hello world");
        assert_eq!(st.cursor, 11);

        // Option/Alt+Left jumps to start of "world" (index 6)
        let opt_left = FrameInput::idle(1.2, 0.016, Vec2::ZERO)
            .with_key(Key::ArrowLeft, Modifiers::ALT);
        let out = handle_input(&mut st, &props, None, &opt_left);
        assert!(out.consumed_keyboard);
        assert_eq!(st.cursor, 6);

        // Shift+End selects "world"
        let shift_end = FrameInput::idle(1.3, 0.016, Vec2::ZERO)
            .with_key(Key::End, Modifiers::SHIFT);
        handle_input(&mut st, &props, None, &shift_end);
        assert_eq!(st.selected_text(), "world");

        // Typing replaces selection
        let mut replace = FrameInput::idle(1.4, 0.016, Vec2::ZERO);
        replace.text = "lockbook".to_owned();
        let out = handle_input(&mut st, &props, None, &replace);
        assert!(out.changed);
        assert_eq!(st.text, "hello lockbook");
        assert_eq!(st.selection_range(), None);

        // Cmd+A selects all, Backspace clears
        let cmd_a = FrameInput::idle(1.5, 0.016, Vec2::ZERO)
            .with_key(Key::A, Modifiers::COMMAND);
        handle_input(&mut st, &props, None, &cmd_a);
        assert_eq!(st.selected_text(), "hello lockbook");

        let bs = FrameInput::idle(1.6, 0.016, Vec2::ZERO)
            .with_key(Key::Backspace, Modifiers::NONE);
        let out = handle_input(&mut st, &props, None, &bs);
        assert!(out.changed);
        assert!(st.text.is_empty());
        assert_eq!(st.cursor, 0);
    }

    #[test]
    fn enter_submits_and_escape_cancels_when_focused() {
        let mut st = State::with_text("rename.md");
        st.focus(0.5);
        let props = Props::new("Filename");

        let enter = FrameInput::idle(0.6, 0.016, Vec2::ZERO)
            .with_key(Key::Enter, Modifiers::NONE);
        let o1 = handle_input(&mut st, &props, None, &enter);
        assert!(o1.submitted);
        assert!(o1.consumed_keyboard);

        let esc = FrameInput::idle(0.7, 0.016, Vec2::ZERO)
            .with_key(Key::Escape, Modifiers::NONE);
        let o2 = handle_input(&mut st, &props, None, &esc);
        assert!(o2.cancelled);
        assert!(o2.consumed_keyboard);
    }

    #[test]
    fn pointer_click_focuses_positions_caret_and_clear_button_clears() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = Props::search("Filter…");
        let mut st = State::with_text("abcde");
        let lay = layout(&st, &props, pos2(10.0, 20.0), 260.0, &m);

        assert!(lay.leading_icon_center.is_some());
        assert!(lay.clear_btn.is_some());
        assert_eq!(lay.field_rect.height(), HEIGHT_DEFAULT);
        assert_eq!(lay.radius, Radii::pill(HEIGHT_DEFAULT));

        // Click near the left edge of the text clip focuses and places caret at 0
        let click_left = FrameInput::idle(1.0, 0.016, Vec2::ZERO)
            .with_primary_down(pos2(lay.text_clip_rect.left() + 0.5, lay.field_rect.center().y), true);
        let o1 = handle_input(&mut st, &props, Some(&lay), &click_left);
        assert!(o1.focused);
        assert!(o1.pressed_down);
        assert_eq!(st.cursor, 0);

        // Click clear button clears text
        let clear_center = lay.clear_btn.as_ref().unwrap().rect.center();
        let down = FrameInput::idle(1.1, 0.016, Vec2::ZERO).with_primary_down(clear_center, true);
        handle_input(&mut st, &props, Some(&lay), &down);
        let up = FrameInput::idle(1.15, 0.016, Vec2::ZERO).with_primary_release(clear_center);
        let o2 = handle_input(&mut st, &props, Some(&lay), &up);
        assert!(o2.cleared);
        assert!(o2.changed);
        assert!(st.text.is_empty());
    }

    #[test]
    fn paint_schedules_exact_blink_invalidation_and_stays_idle_when_unfocused() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::new("Type…").trailing_hint("⌘K").error(Some("Required"));
        let mut st = State::new();
        let lay = layout(&st, &props, pos2(0.0, 0.0), 240.0, &m);
        assert!(lay.trailing_hint.is_some());
        assert!(lay.error.is_some());
        assert!(lay.rect.height() > lay.field_rect.height());

        for contrast in [Contrast::Standard, Contrast::High] {
            let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, contrast);
            let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("ti_test")));
            let mut p = PaintCtx::new(painter, 1.0);
            paint(&st, &props, &lay, &cs, &mut p);
            assert_eq!(p.valid_until, None, "unfocused input should schedule zero repaints");
        }

        // Focused input schedules exact next blink toggle (not busy-looping at p.time).
        st.focus(1.0);
        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Light, Contrast::High);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("ti_focus")));
        let mut p = PaintCtx::new(painter, 1.1);
        paint(&st, &props, &lay, &cs, &mut p);
        let expected_toggle = 1.0 + CARET_BLINK_HALF_PERIOD;
        assert!(
            p.valid_until.is_some_and(|t| (t - expected_toggle).abs() < 1e-6),
            "expected blink wake at {expected_toggle}, got {:?}",
            p.valid_until
        );
    }

    #[test]
    fn delete_key_cmd_line_jumps_blur_disabled_and_layout_translation() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let mut st = State::with_text("alpha beta gamma");
        st.focus(0.0);
        let props = Props::new("Prompt").compact(true).clearable(true);

        // Cmd+Left jumps to line start; Delete removes first char; Alt+Delete removes word
        handle_input(
            &mut st,
            &props,
            None,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_key(Key::ArrowLeft, Modifiers::COMMAND),
        );
        assert_eq!(st.cursor, 0);

        let o_del = handle_input(
            &mut st,
            &props,
            None,
            &FrameInput::idle(0.2, 0.016, Vec2::ZERO).with_key(Key::Delete, Modifiers::NONE),
        );
        assert!(o_del.changed);
        assert_eq!(st.text, "lpha beta gamma");

        handle_input(
            &mut st,
            &props,
            None,
            &FrameInput::idle(0.3, 0.016, Vec2::ZERO).with_key(Key::Delete, Modifiers::ALT),
        );
        assert_eq!(st.text, " beta gamma");

        // Compact height and `.at(...)` translation invariance
        let lay = measure_width(&st, &props, 140.0, &m);
        assert_eq!(lay.field_rect.height(), HEIGHT_COMPACT);
        let moved = lay.clone().at(pos2(50.0, 80.0));
        assert_eq!(moved.field_rect.min, pos2(50.0, 80.0));
        assert!((moved.caret_x - (lay.caret_x + 50.0)).abs() < 1e-4);

        // Clicking outside blurs
        let outside = FrameInput::idle(0.4, 0.016, Vec2::ZERO)
            .with_primary_down(pos2(0.0, 0.0), true);
        let o_blur = handle_input(&mut st, &props, Some(&moved), &outside);
        assert!(!o_blur.focused);
        assert!(!st.focused);

        // Disabled ignores focus & typing
        let dis_props = props.disabled(true);
        let mut dis_inp = FrameInput::idle(0.5, 0.016, Vec2::ZERO)
            .with_primary_down(moved.field_rect.center(), true);
        dis_inp.text = "ignored".to_owned();
        let o_dis = handle_input(&mut st, &dis_props, Some(&moved), &dis_inp);
        assert!(!o_dis.focused);
        assert!(!o_dis.changed);
        assert!(!o_dis.consumed_keyboard);
    }

    #[test]
    fn ime_preedit_commit_cancel_and_cursor_rect() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = Props::new("Search…");
        let mut st = State::with_text("ab");
        st.focus(0.0);
        // Move cursor between 'a' and 'b'
        st.move_cursor(1, false);

        // Start IME preedit: hides placeholder, suppresses Enter submit, computes underline.
        let pre = FrameInput::idle(0.1, 0.016, Vec2::ZERO)
            .with_ime(ImeEvent::Preedit { text: "ni".into(), active_range_chars: None })
            .with_key(Key::Enter, Modifiers::NONE);
        let o1 = handle_input(&mut st, &props, None, &pre);
        assert!(o1.consumed_keyboard);
        assert!(!o1.submitted, "Enter must not submit while IME preedit is active");
        assert!(!o1.changed, "preedit is uncommitted");
        assert!(st.is_composing());
        assert_eq!(st.display_text(), "anib");

        let lay = layout(&st, &props, pos2(10.0, 20.0), 220.0, &m);
        assert!(lay.placeholder.is_none());
        let (x0, x1, _) = lay
            .preedit_underline
            .expect("preedit must emit an underline segment");
        assert!(x1 > x0, "preedit underline must span positive width");
        assert!(
            ime_output(&st, &props, &lay).is_some_and(|ime| ime.rect == lay.field_rect),
            "focused enabled input must report IMEOutput"
        );

        // Commit multi-byte CJK text: clears preedit, inserts at cursor, advances scalar cursor.
        let commit = FrameInput::idle(0.2, 0.016, Vec2::ZERO)
            .with_ime(ImeEvent::Commit("你好".into()));
        let o2 = handle_input(&mut st, &props, Some(&lay), &commit);
        assert!(o2.changed);
        assert!(o2.consumed_keyboard);
        assert!(!st.is_composing());
        assert_eq!(st.text, "a你好b");
        assert_eq!(st.cursor, 3);

        // Empty preedit cancels an in-flight composition without touching committed text.
        let pre2 = FrameInput::idle(0.3, 0.016, Vec2::ZERO)
            .with_ime(ImeEvent::Preedit { text: "temp".into(), active_range_chars: None });
        handle_input(&mut st, &props, None, &pre2);
        assert!(st.is_composing());
        let cancel = FrameInput::idle(0.4, 0.016, Vec2::ZERO)
            .with_ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None });
        let o3 = handle_input(&mut st, &props, None, &cancel);
        assert!(!o3.changed);
        assert!(!st.is_composing());
        assert_eq!(st.text, "a你好b");
    }

    #[test]
    fn ime_text_snapshot_tracks_selection_preedit_and_suppresses_passwords() {
        let ctx = test_ctx();
        let props = Props::new("Search…");
        let pw_props = Props::new("Secret").password(true);
        let mut st = State::with_text("Hi 🚀 world");

        // Unfocused yields None.
        assert!(ime_text_snapshot(&st, &props).is_none());

        st.focus(0.0);
        // Select "world" (chars 5..10).
        st.place_cursor(10, 5);
        let snap = ime_text_snapshot(&st, &props).expect("focused field publishes snapshot");
        assert_eq!(snap.text, "Hi 🚀 world");
        assert_eq!(&snap.text[snap.sel_start_byte..snap.sel_end_byte], "world");
        assert_eq!(snap.marked_byte_range, None);

        // Password fields never expose text to AppKit.
        assert!(ime_text_snapshot(&st, &pw_props).is_none());

        // Active preedit splices into visible text with exact marked byte range.
        st.place_cursor(5, 5);
        st.preedit = Some("dear ".into());
        let snap = ime_text_snapshot(&st, &props).expect("preedit snapshot");
        assert_eq!(snap.text, "Hi 🚀 dear world");
        let (m0, m1) = snap.marked_byte_range.expect("marked byte range");
        assert_eq!(&snap.text[m0..m1], "dear ");
        assert_eq!((snap.sel_start_byte, snap.sel_end_byte), (m1, m1));

        // Publish during pass N -> readable right after pass N, cleared on pass N+1.
        let _ = ctx.run_pass(egui::RawInput::default(), |ctx| {
            publish_ime_snapshot(ctx, &st, &props);
        });
        assert_eq!(current_ime_snapshot(&ctx), Some(snap));
        let _ = ctx.run_pass(egui::RawInput::default(), |_ctx| {});
        assert_eq!(current_ime_snapshot(&ctx), None);
    }

    #[test]
    fn clipboard_copy_cut_paste_and_password_suppression() {
        let props = Props::new("Notes");
        let mut st = State::with_text("hello world");
        st.focus(0.0);
        st.place_cursor(5, 0);
        assert_eq!(st.selected_text(), "hello");

        // Copy emits selected text via FrameEffects without mutating buffer.
        let o_copy = handle_input(
            &mut st,
            &props,
            None,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_copy(),
        );
        assert!(o_copy.consumed_keyboard);
        assert!(!o_copy.changed);
        assert_eq!(o_copy.effects.clipboard_copy.as_deref(), Some("hello"));
        assert_eq!(st.text, "hello world");

        // Cut copies selection, removes it, and records undo snapshot.
        let o_cut = handle_input(
            &mut st,
            &props,
            None,
            &FrameInput::idle(0.2, 0.016, Vec2::ZERO).with_cut(),
        );
        assert!(o_cut.changed);
        assert!(o_cut.consumed_keyboard);
        assert_eq!(o_cut.effects.clipboard_copy.as_deref(), Some("hello"));
        assert_eq!(st.text, " world");
        assert_eq!(st.cursor, 0);

        // Paste flattens CRLF/LF/CR to spaces and strips other control characters.
        let o_paste = handle_input(
            &mut st,
            &props,
            None,
            &FrameInput::idle(0.3, 0.016, Vec2::ZERO)
                .with_paste("line1\r\nline2\nline3\r\x07end"),
        );
        assert!(o_paste.changed);
        assert!(o_paste.consumed_keyboard);
        assert_eq!(st.text, "line1 line2 line3 end world");

        // Undo reverts paste, then second Undo reverts cut.
        let cmd_z = FrameInput::idle(0.4, 0.016, Vec2::ZERO)
            .with_key(Key::Z, Modifiers::COMMAND);
        handle_input(&mut st, &props, None, &cmd_z);
        assert_eq!(st.text, " world");
        handle_input(&mut st, &props, None, &cmd_z);
        assert_eq!(st.text, "hello world");

        // Password mode suppresses Copy and Cut on masked secrets.
        let pw_props = Props::new("Secret").password(true);
        let mut pw = State::with_text("top-secret");
        pw.focus(1.0);
        pw.select_all();
        let o_pw_copy = handle_input(
            &mut pw,
            &pw_props,
            None,
            &FrameInput::idle(1.1, 0.016, Vec2::ZERO).with_copy(),
        );
        assert!(o_pw_copy.consumed_keyboard);
        assert_eq!(o_pw_copy.effects.clipboard_copy, None);

        let o_pw_cut = handle_input(
            &mut pw,
            &pw_props,
            None,
            &FrameInput::idle(1.2, 0.016, Vec2::ZERO).with_cut(),
        );
        assert!(o_pw_cut.consumed_keyboard);
        assert!(!o_pw_cut.changed);
        assert_eq!(o_pw_cut.effects.clipboard_copy, None);
        assert_eq!(pw.text, "top-secret");
    }

    #[test]
    fn pointer_drag_double_click_word_and_triple_click_select_all() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = Props::new("Edit");
        let mut st = State::with_text("foo  bar, baz");
        let lay = layout(&st, &props, pos2(10.0, 20.0), 300.0, &m);
        let cy = lay.field_rect.center().y;

        // Single press at start of "foo" arms dragging.
        let x_start = lay.text_origin.x + lay.char_x[0];
        let x_bar_end = lay.text_origin.x + lay.char_x[8];
        let press = FrameInput::idle(0.1, 0.016, Vec2::ZERO)
            .with_primary_down(pos2(x_start, cy), true);
        let o1 = handle_input(&mut st, &props, Some(&lay), &press);
        assert!(o1.focused);
        assert!(st.dragging);
        assert_eq!(st.cursor, 0);

        // Dragging across to end of "bar" selects "foo  bar".
        let drag = FrameInput::idle(0.15, 0.016, Vec2::ZERO)
            .with_primary_down(pos2(x_bar_end, cy), false);
        let o2 = handle_input(&mut st, &props, Some(&lay), &drag);
        assert!(o2.effects.needs_repaint);
        assert_eq!(st.selected_text(), "foo  bar");

        // Releasing clears dragging while keeping selection.
        let release = FrameInput::idle(0.2, 0.016, Vec2::ZERO)
            .with_primary_release(pos2(x_bar_end, cy));
        handle_input(&mut st, &props, Some(&lay), &release);
        assert!(!st.dragging);
        assert_eq!(st.selected_text(), "foo  bar");

        // Double-click inside "bar" (even near the right half of 'r') selects "bar".
        let x_r_right = lay.text_origin.x + lay.char_x[7] + (lay.char_x[8] - lay.char_x[7]) * 0.85;
        let dbl = FrameInput::idle(0.3, 0.016, Vec2::ZERO)
            .with_primary_click(pos2(x_r_right, cy), 2);
        handle_input(&mut st, &props, Some(&lay), &dbl);
        assert_eq!(st.selected_text(), "bar");

        // Triple-click anywhere in the field selects all text.
        let triple = FrameInput::idle(0.4, 0.016, Vec2::ZERO)
            .with_primary_click(pos2(x_r_right, cy), 3);
        handle_input(&mut st, &props, Some(&lay), &triple);
        assert_eq!(st.selected_text(), "foo  bar, baz");
    }

    #[test]
    fn grapheme_clusters_and_uax29_word_jumps_from_selection() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = Props::new("Unicode");

        // ZWJ family emoji ("a👨‍👩‍👧‍👦b"): 3 graphemes, 9 chars.
        let family = "a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}b";
        let mut st = State::with_text(family);
        st.focus(0.0);
        st.place_cursor(0, 0);

        let right = FrameInput::idle(0.1, 0.016, Vec2::ZERO)
            .with_key(Key::ArrowRight, Modifiers::NONE);
        handle_input(&mut st, &props, None, &right);
        assert_eq!(st.cursor, 1);
        handle_input(&mut st, &props, None, &right);
        assert_eq!(st.cursor, 8, "ArrowRight must skip entire ZWJ emoji in one step");
        handle_input(&mut st, &props, None, &right);
        assert_eq!(st.cursor, 9);

        let left = FrameInput::idle(0.2, 0.016, Vec2::ZERO)
            .with_key(Key::ArrowLeft, Modifiers::NONE);
        handle_input(&mut st, &props, None, &left);
        assert_eq!(st.cursor, 8);
        handle_input(&mut st, &props, None, &left);
        assert_eq!(st.cursor, 1, "ArrowLeft must never land mid-ZWJ");

        // hit_char_index only ever returns grapheme boundary char indices.
        let lay = layout(&st, &props, Pos2::ZERO, 240.0, &m);
        assert_eq!(lay.char_boundaries, vec![0, 1, 8, 9]);
        for step in 0..=20 {
            let x = lay.text_origin.x + step as f32 * 2.0;
            let hit = lay.hit_char_index(x);
            assert!(
                lay.char_boundaries.contains(&hit),
                "hit_char_index({x}) returned mid-grapheme index {hit}"
            );
        }

        // Delete at index 1 removes the entire ZWJ emoji in one key press.
        let del = FrameInput::idle(0.3, 0.016, Vec2::ZERO)
            .with_key(Key::Delete, Modifiers::NONE);
        handle_input(&mut st, &props, None, &del);
        assert_eq!(st.text, "ab");

        // Combining mark ("e\u{0301}x"): 2 graphemes, 3 chars. Backspace removes whole cluster.
        let mut comb = State::with_text("e\u{0301}x");
        comb.focus(0.0);
        comb.place_cursor(2, 2);
        let bs = FrameInput::idle(0.4, 0.016, Vec2::ZERO)
            .with_key(Key::Backspace, Modifiers::NONE);
        handle_input(&mut comb, &props, None, &bs);
        assert_eq!(comb.text, "x");
        assert_eq!(comb.cursor, 0);

        // UAX #29 word boundaries skip whitespace and punctuation runs.
        let s = "foo  bar, baz";
        assert_eq!(prev_word_boundary(s, s.chars().count()), 10);
        assert_eq!(prev_word_boundary(s, 10), 5);
        assert_eq!(prev_word_boundary(s, 5), 0);
        assert_eq!(next_word_boundary(s, 0), 3);
        assert_eq!(next_word_boundary(s, 3), 8);
        assert_eq!(next_word_boundary(s, 8), 13);

        // Option+Right / Option+Left from all-selected state collapse cleanly (never no-op).
        let mut sel = State::with_text("foo bar baz");
        sel.focus(0.0);
        sel.select_all();
        assert_eq!(sel.selection_range(), Some((0, 11)));
        let opt_right = FrameInput::idle(0.5, 0.016, Vec2::ZERO)
            .with_key(Key::ArrowRight, Modifiers::ALT);
        handle_input(&mut sel, &props, None, &opt_right);
        assert_eq!(sel.selection_range(), None);
        assert_eq!(sel.cursor, 11);

        sel.select_all();
        let opt_left = FrameInput::idle(0.6, 0.016, Vec2::ZERO)
            .with_key(Key::ArrowLeft, Modifiers::ALT);
        handle_input(&mut sel, &props, None, &opt_left);
        assert_eq!(sel.selection_range(), None);
        assert_eq!(sel.cursor, 0);

        // Option+Left from a mid-string selection jumps back a word from selection start.
        sel.place_cursor(7, 4); // "bar" selected
        handle_input(&mut sel, &props, None, &opt_left);
        assert_eq!(sel.selection_range(), None);
        assert_eq!(sel.cursor, 0);
    }

    #[test]
    fn undo_redo_stack_and_clear_undo() {
        let props = Props::new("Title");
        let mut st = State::new();
        st.focus(0.0);

        let mut t1 = FrameInput::idle(0.1, 0.016, Vec2::ZERO);
        t1.text = "hello".to_owned();
        handle_input(&mut st, &props, None, &t1);

        let mut t2 = FrameInput::idle(0.2, 0.016, Vec2::ZERO);
        t2.text = " world".to_owned();
        handle_input(&mut st, &props, None, &t2);
        assert_eq!(st.text, "hello world");

        // Cmd+Z undoes " world"
        let cmd_z = FrameInput::idle(0.3, 0.016, Vec2::ZERO)
            .with_key(Key::Z, Modifiers::COMMAND);
        let o_u1 = handle_input(&mut st, &props, None, &cmd_z);
        assert!(o_u1.changed);
        assert!(o_u1.consumed_keyboard);
        assert_eq!(st.text, "hello");

        // Cmd+Z undoes "hello"
        handle_input(&mut st, &props, None, &cmd_z);
        assert_eq!(st.text, "");

        // Cmd+Shift+Z redoes "hello"
        let cmd_shift_z = FrameInput::idle(0.4, 0.016, Vec2::ZERO)
            .with_key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        let o_r1 = handle_input(&mut st, &props, None, &cmd_shift_z);
        assert!(o_r1.changed);
        assert_eq!(st.text, "hello");

        // Ctrl+Y (non-mac redo) redoes " world"
        let ctrl_y = FrameInput::idle(0.5, 0.016, Vec2::ZERO)
            .with_key(Key::Y, Modifiers { ctrl: true, ..Modifiers::NONE });
        let o_r2 = handle_input(&mut st, &props, None, &ctrl_y);
        assert!(o_r2.changed);
        assert_eq!(st.text, "hello world");

        // New edit after undo clears redo branch.
        handle_input(&mut st, &props, None, &cmd_z);
        assert_eq!(st.text, "hello");
        let mut t3 = FrameInput::idle(0.6, 0.016, Vec2::ZERO);
        t3.text = "!".to_owned();
        handle_input(&mut st, &props, None, &t3);
        assert_eq!(st.text, "hello!");
        let o_r_empty = handle_input(&mut st, &props, None, &cmd_shift_z);
        assert!(!o_r_empty.changed);
        assert_eq!(st.text, "hello!");
    }

    #[test]
    fn password_masking_ghost_tab_completion_select_all_and_rewrite() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);

        // Ghost completion: case-insensitive prefix shows suffix when focused, accepts on Tab.
        let props = Props::new("Command")
            .completion(Some("Lockbook Vault"))
            .claim_tab_when_nonempty(true);
        let mut st = State::with_text("lock");
        st.focus(0.0);

        let lay = layout(&st, &props, pos2(12.0, 16.0), 260.0, &m);
        let (ghost_sh, ghost_pos) = lay
            .completion_ghost
            .as_ref()
            .expect("focused matching prefix must lay out ghost completion");
        assert!(ghost_sh.width() > 0.0);
        assert!(ghost_pos.x > lay.text_origin.x);

        // `.at()` translates ghost position along with text origin.
        let shifted = lay.clone().at(pos2(100.0, 200.0));
        let shifted_ghost_pos = shifted.completion_ghost.as_ref().unwrap().1;
        assert!((shifted_ghost_pos.x - (ghost_pos.x + 88.0)).abs() < 1e-4);

        // Tab accepts completion and records undo snapshot.
        let tab = FrameInput::idle(0.1, 0.016, Vec2::ZERO)
            .with_key(Key::Tab, Modifiers::NONE);
        let o_tab = handle_input(&mut st, &props, Some(&lay), &tab);
        assert!(o_tab.changed);
        assert!(o_tab.consumed_keyboard);
        assert_eq!(st.text, "Lockbook Vault");
        assert_eq!(st.cursor, st.char_len());

        // Subsequent Tab when already full still claims Tab because claim_tab_when_nonempty is true.
        let o_tab2 = handle_input(&mut st, &props, Some(&lay), &tab);
        assert!(!o_tab2.changed);
        assert!(o_tab2.consumed_keyboard);

        // Undo reverts Tab completion back to "lock".
        let cmd_z = FrameInput::idle(0.2, 0.016, Vec2::ZERO)
            .with_key(Key::Z, Modifiers::COMMAND);
        handle_input(&mut st, &props, None, &cmd_z);
        assert_eq!(st.text, "lock");

        // Password mode suppresses ghost completion and reports IMEPurpose::Password.
        let pw_props = Props::new("Account key")
            .password(true)
            .completion(Some("Lockbook Vault"));
        let pw_lay = layout(&st, &pw_props, pos2(0.0, 0.0), 240.0, &m);
        assert!(pw_lay.completion_ghost.is_none());
        assert_eq!(
            ime_output(&st, &pw_props, &pw_lay).map(|ime| ime.purpose),
            Some(egui::IMEPurpose::Password)
        );
        let o_pw_tab = handle_input(&mut st, &pw_props, Some(&pw_lay), &tab);
        assert!(!o_pw_tab.changed);
        assert_eq!(st.text, "lock");

        // select_all_on_focus selects full text when focus is newly acquired.
        let rename_props = Props::new("Rename").select_all_on_focus(true);
        let mut rename = State::with_text("draft.md");
        rename.focus(1.0);
        handle_input(
            &mut rename,
            &rename_props,
            None,
            &FrameInput::idle(1.1, 0.016, Vec2::ZERO),
        );
        assert_eq!(rename.selected_text(), "draft.md");

        // State::rewrite remaps text and caret cleanly (e.g. uppercase + dash grouping).
        let mut key = State::with_text("abcd12");
        key.place_cursor(6, 6);
        let rewritten = key.rewrite(|s, c, a| {
            let up = s.to_ascii_uppercase();
            let grouped = format!("{}-{}", &up[..4], &up[4..]);
            (grouped, c + 1, a + 1)
        });
        assert!(rewritten);
        assert_eq!(key.text, "ABCD-12");
        assert_eq!(key.cursor, 7);
        assert_eq!(key.selection_anchor, None);
    }
}
