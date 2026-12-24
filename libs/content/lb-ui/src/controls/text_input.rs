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
use workspace_rs::style::phosphor;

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

    #[inline]
    pub const fn field_height(&self) -> f32 {
        if self.compact { HEIGHT_COMPACT } else { HEIGHT_DEFAULT }
    }
}

/// Retained per-instance editing state — mutated ONLY by [`handle_input`].
#[derive(Clone, Debug, Default)]
pub struct State {
    pub text: String,
    /// Caret position as a Unicode scalar (`char`) index in `0..=char_len`.
    pub cursor: usize,
    /// Optional selection anchor as a `char` index.
    pub selection_anchor: Option<usize>,
    /// Active uncommitted IME preedit string spliced at `cursor` during composition.
    pub preedit: Option<String>,
    pub focused: bool,
    pub interact: Interact,
    pub clear_btn: button::State,
    pub caret_reset_time: f64,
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
        self.selection_anchor = None;
        self.preedit = None;
    }

    fn clamp_cursor(&mut self) {
        let len = self.char_len();
        self.cursor = self.cursor.min(len);
        if let Some(a) = &mut self.selection_anchor {
            *a = (*a).min(len);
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
        let target = target.min(self.char_len());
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    pub caret_x: f32,
    pub caret_y_range: (f32, f32),
    pub selection_rect: Option<Rect>,
    /// Underline segment `(x0, x1, y)` under active IME preedit text, if composing.
    pub preedit_underline: Option<(f32, f32, f32)>,
    /// Monotonic character-boundary X positions in text-local space (`len = char_len + 1`).
    pub char_x: Vec<f32>,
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

    /// Convert a screen-space X coordinate into the nearest character boundary index.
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
        best_idx
    }

    /// Screen-space caret rect for positioning the platform IME candidate window.
    pub fn ime_cursor_rect(&self) -> Rect {
        Rect::from_min_max(
            pos2(self.caret_x, self.caret_y_range.0),
            pos2(self.caret_x + 1.0, self.caret_y_range.1),
        )
    }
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
        purpose: Default::default(),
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
            state.clear();
            state.focus(input.time);
            changed = true;
            cleared = true;
            effects.request_repaint();
        }
    }

    // 2. Field pointer hover, focus, and caret placement.
    let field_rect = layout.map(|l| l.field_rect);
    let field_input = if over_clear { input.occlude_pointer() } else { input.clone() };
    let inter = state.interact.handle_input(field_rect, true, state.focused, &field_input);
    effects.merge(inter.effects);

    if inter.hovered && !over_clear {
        effects.set_cursor(CursorIcon::Text);
    }

    if input.pointer.primary_pressed && !over_clear {
        let inside = field_rect
            .zip(input.pointer.pos)
            .is_some_and(|(r, p)| r.contains(p));
        if inside {
            pressed_down = true;
            state.focused = true;
            state.preedit = None;
            state.caret_reset_time = input.time;
            if let (Some(lay), Some(pos)) = (layout, input.pointer.pos) {
                let idx = lay.hit_char_index(pos.x);
                state.move_cursor(idx, input.modifiers.shift);
            }
            effects.request_repaint();
        } else if state.focused {
            state.blur();
            effects.request_repaint();
        }
    }

    // 3. IME composition & keyboard editing while focused.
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
                        state.delete_selection();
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
                        let start_b = char_to_byte(&state.text, start);
                        let end_b = char_to_byte(&state.text, end);
                        state.text.replace_range(start_b..end_b, "");
                        state.cursor = start;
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
                        prev_word_boundary(&state.text, state.cursor)
                    } else if !shift {
                        if let Some((lo, _)) = state.selection_range() {
                            lo
                        } else {
                            state.cursor.saturating_sub(1)
                        }
                    } else {
                        state.cursor.saturating_sub(1)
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
                        next_word_boundary(&state.text, state.cursor)
                    } else if !shift {
                        if let Some((_, hi)) = state.selection_range() {
                            hi
                        } else {
                            (state.cursor + 1).min(len)
                        }
                    } else {
                        (state.cursor + 1).min(len)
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
                    if state.delete_selection() {
                        changed = true;
                    } else if state.cursor > 0 {
                        let start = if cmd_mod {
                            0
                        } else if word_mod {
                            prev_word_boundary(&state.text, state.cursor)
                        } else {
                            state.cursor - 1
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
                    if state.delete_selection() {
                        changed = true;
                    } else if state.cursor < len {
                        let end = if word_mod {
                            next_word_boundary(&state.text, state.cursor)
                        } else {
                            (state.cursor + 1).min(len)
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
        } else if !input.keys.is_empty() {
            consumed_keyboard = true;
        }
    }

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

    let (text, placeholder, text_top, caret_local_x, selection_local, preedit_local, char_x) =
        if !has_visible {
            let ph = (!props.placeholder.is_empty()).then(|| {
                shape_role(m, TextRole::Body, Some(Weight::Regular), props.placeholder, clip_w, 1)
            });
            let top = ph.as_ref().map_or(
                cy - TextRole::Body.line_height() * 0.5,
                |s| s.metrics.box_top_for_optical_center(cy),
            );
            (None, ph, top, 0.0, None, None, vec![0.0])
        } else {
            let sh = shape_role(m, TextRole::Body, Some(Weight::Regular), &display, f32::INFINITY, 1);
            let top = sh.metrics.box_top_for_optical_center(cy);
            let total_w = sh.width();
            let char_x = build_char_x_table(m, &display, total_w);
            let caret_char = cursor + preedit_len;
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
            (Some(sh), None, top, caret_x, sel_local, pre_local, char_x)
        };

    // Keep caret inside the visible text clip viewport.
    let caret_pad = 2.0;
    let scroll_x = if caret_local_x > clip_w - caret_pad {
        caret_local_x - (clip_w - caret_pad)
    } else {
        0.0
    };

    let text_origin = pos2(text_clip_rect.left() - scroll_x, text_top);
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
        caret_x,
        caret_y_range,
        selection_rect,
        preedit_underline,
        char_x,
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

fn prev_word_boundary(s: &str, cursor: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut i = cursor.min(chars.len());
    while i > 0 && !chars[i - 1].is_alphanumeric() {
        i -= 1;
    }
    while i > 0 && chars[i - 1].is_alphanumeric() {
        i -= 1;
    }
    i
}

fn next_word_boundary(s: &str, cursor: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let mut i = cursor.min(len);
    while i < len && !chars[i].is_alphanumeric() {
        i += 1;
    }
    while i < len && chars[i].is_alphanumeric() {
        i += 1;
    }
    i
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

fn build_char_x_table(m: &MeasureCtx<'_>, text: &str, total_w: f32) -> Vec<f32> {
    let count = text.chars().count();
    let mut out = Vec::with_capacity(count + 1);
    out.push(0.0);
    if count == 0 {
        return out;
    }

    let font_id = FontId::proportional(TextRole::Body.size());
    let raw_widths: Vec<f32> = m.egui_ctx().fonts_mut(|f| {
        text.chars().map(|ch| f.glyph_width(&font_id, ch).max(1.0)).collect()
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
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::tokens::ThemeSeed;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = workspace_rs::register_font_system(&ctx);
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
}
