//! Token-driven single-line [`TextInput`] primitive and input design tokens
//! (`InputFrame`, `InputFocus`, `MaskGlyph`, `InputSize`, `InputValidation`),
//! powered directly by Lockbook's [`lb_ui::controls::text_input`] engine.
//!
//! Governs every text input across Design Lab — including `FolderPicker`,
//! `QuickOpen`, and inline tree rename on the `Files` page — so framing,
//! focus ring, masking glyph, motion, and slot geometry stay unified.

use std::time::Duration;

use egui::{
    Color32, Context, CursorIcon, Event, EventFilter, Id, Key, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use lb_ui::controls::text_input;
use lb_ui::core::{FrameInput, KeyPress, MeasureCtx, PaintCtx};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::button::{AnimChannel, SurfaceGround, lerp_color};
use super::color::ColorSystem;
use super::elements::{DesignElements, KbdStyle, paint_focus_halo, paint_icon_centered};
use super::space::Space;
use super::text::{TextRole, Weight, paint_on_baseline, prepare_custom};

type InputRewrite<'a> = dyn FnOnce(&str, usize, usize) -> (String, usize, usize) + 'a;

#[derive(Clone, Copy, Debug, Default)]
struct PendingCursor {
    cursor: usize,
    anchor: usize,
}

fn state_key(edit_id: Id) -> Id {
    edit_id.with("lb_ui_text_input_state")
}

fn layout_key(edit_id: Id) -> Id {
    edit_id.with("lb_ui_text_input_layout")
}

fn outer_rect_key(edit_id: Id) -> Id {
    edit_id.with("lb_ui_text_input_outer_rect")
}

fn last_pass_key(edit_id: Id) -> Id {
    edit_id.with("lb_ui_text_input_last_pass")
}

fn pending_cursor_key(edit_id: Id) -> Id {
    edit_id.with("lb_ui_text_input_pending_cursor")
}

/// Set caret + selection anchor (Unicode scalar `char` indices) for `edit_id`.
///
/// Updates stored [`text_input::State`] immediately and queues a pending
/// placement so it is cleanly clamped/snapped after any external buffer sync
/// on the next frame.
pub fn place_cursor_ctx(ctx: &Context, edit_id: Id, cursor: usize, anchor: usize) {
    let now = ctx.input(|i| i.time);
    let mut st = ctx
        .data(|d| d.get_temp::<text_input::State>(state_key(edit_id)))
        .unwrap_or_default();
    st.preedit = None;
    st.cursor = cursor;
    st.selection_anchor = (anchor != cursor).then_some(anchor);
    st.caret_reset_time = now;
    ctx.data_mut(|d| {
        d.insert_temp(state_key(edit_id), st);
        d.insert_temp(pending_cursor_key(edit_id), PendingCursor { cursor, anchor });
    });
}

/// Set caret + selection anchor (Unicode scalar `char` indices) for `edit_id`.
pub fn place_cursor(ui: &Ui, edit_id: Id, cursor: usize, anchor: usize) {
    place_cursor_ctx(ui.ctx(), edit_id, cursor, anchor);
}

/// Current collapsed caret `char` index for `edit_id`, or `None` if text is
/// selected or no state has been initialized yet.
pub fn collapsed_caret_pos(ctx: &Context, edit_id: Id) -> Option<usize> {
    if let Some(pending) = ctx.data(|d| d.get_temp::<PendingCursor>(pending_cursor_key(edit_id))) {
        return (pending.cursor == pending.anchor).then_some(pending.cursor);
    }
    let st = ctx.data(|d| d.get_temp::<text_input::State>(state_key(edit_id)))?;
    st.selection_range().is_none().then_some(st.cursor)
}

/// Rewrite the buffer and remap `(cursor, anchor)` char indices for `edit_id`.
pub fn rewrite_buffer(
    ui: &Ui, edit_id: Id, text: &mut String,
    rewrite: impl FnOnce(&str, usize, usize) -> (String, usize, usize),
) {
    let now = ui.ctx().input(|i| i.time);
    let (mut st, _) = load_synced_state(ui.ctx(), edit_id, text);
    if st.rewrite(rewrite) {
        st.caret_reset_time = now;
        *text = st.text.clone();
    }
    ui.ctx().data_mut(|d| d.insert_temp(state_key(edit_id), st));
}

pub(crate) fn sync_external_text(st: &mut text_input::State, text: &str) {
    if st.text != text {
        let was_at_end = st.cursor >= st.char_len() && st.selection_anchor.is_none();
        st.text = text.to_owned();
        st.preedit = None;
        let new_len = st.char_len();
        if was_at_end {
            st.place_cursor(new_len, new_len);
        } else {
            let cur = st.cursor.min(new_len);
            let anc = st.selection_anchor.map_or(cur, |a| a.min(new_len));
            st.place_cursor(cur, anc);
        }
    }
}

pub(crate) fn load_synced_state(ctx: &Context, edit_id: Id, text: &str) -> (text_input::State, bool) {
    let mut st = ctx
        .data(|d| d.get_temp::<text_input::State>(state_key(edit_id)))
        .unwrap_or_else(|| text_input::State::with_text(text));
    sync_external_text(&mut st, text);
    let applied_pending = if let Some(pending) =
        ctx.data_mut(|d| d.remove_temp::<PendingCursor>(pending_cursor_key(edit_id)))
    {
        st.place_cursor(pending.cursor, pending.anchor);
        true
    } else {
        false
    };
    (st, applied_pending)
}

pub(crate) fn store_state(ctx: &Context, edit_id: Id, st: text_input::State) {
    ctx.data_mut(|d| d.insert_temp(state_key(edit_id), st));
}

fn should_drain_event(event: &Event, claim_tab: bool, composing: bool) -> bool {
    match event {
        Event::Text(_) | Event::Ime(_) | Event::Copy | Event::Cut | Event::Paste(_) => true,
        Event::Key { key, modifiers, .. } => {
            if *key == Key::Escape {
                return composing;
            }
            if matches!(key, Key::ArrowUp | Key::ArrowDown) {
                return false;
            }
            if *key == Key::Tab {
                return claim_tab && modifiers.is_none();
            }
            if modifiers.command || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
                return ((modifiers.command || modifiers.ctrl) && matches!(key, Key::A | Key::Z))
                    || (modifiers.ctrl
                        && !modifiers.mac_cmd
                        && !modifiers.shift
                        && *key == Key::Y)
                    || matches!(
                        key,
                        Key::ArrowLeft | Key::ArrowRight | Key::Backspace | Key::Delete
                    );
            }
            !matches!(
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
            )
        }
        _ => false,
    }
}

/// Phase 1 bridge: synchronize egui focus + drained input into [`text_input::handle_input`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_text_input_phase1(
    ui: &mut Ui, edit_id: Id, st: &mut text_input::State, props: &text_input::Props<'_>,
    mut real_focused: bool, suppress_pointer: bool, select_all_active: bool,
    applied_pending_cursor: bool, lock_tab_always: bool,
) -> (text_input::Output, bool) {
    let now = ui.ctx().input(|i| i.time);
    let cur_pass = ui.ctx().cumulative_pass_nr();
    let last_pass = ui.ctx().data(|d| d.get_temp::<u64>(last_pass_key(edit_id)));
    let was_unmounted = last_pass.is_none_or(|p| p + 1 < cur_pass);

    let (prev_lay, prev_outer) = if was_unmounted {
        // Reset stale focus/drag state across unmount -> remount (e.g. reopening a
        // Rename/Create sheet) so `select_all_on_focus` fires cleanly and stale
        // layout rects from earlier sessions never hijack pointer clicks.
        let saved_anchor = applied_pending_cursor.then_some(st.selection_anchor).flatten();
        st.blur();
        if applied_pending_cursor {
            st.selection_anchor = saved_anchor;
        }
        (None, None)
    } else {
        (
            ui.ctx().data(|d| d.get_temp::<text_input::Layout>(layout_key(edit_id))),
            ui.ctx().data(|d| d.get_temp::<Rect>(outer_rect_key(edit_id))),
        )
    };

    let was_focused = st.focused;
    st.focused = real_focused;
    if real_focused && !was_focused {
        st.caret_reset_time = now;
        if !select_all_active && !st.text.is_empty() && !applied_pending_cursor {
            let end = st.char_len();
            st.place_cursor(end, end);
        }
    }

    // If the caller explicitly placed the caret before focus (e.g. paste + place_cursor),
    // don't let `select_all_on_focus` clobber that explicit placement on this frame.
    let mut effective_props = *props;
    if applied_pending_cursor {
        effective_props.select_all_on_focus = false;
    }

    let claim_tab = props.claim_tab_when_nonempty && !st.text.trim().is_empty();
    let lock_tab = lock_tab_always || claim_tab;
    if real_focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                edit_id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: lock_tab,
                    escape: false,
                },
            );
        });
    }

    let mut frame_input =
        FrameInput::from_egui(ui.ctx(), ui.ctx().content_rect().size(), false);
    frame_input.keys.clear();
    frame_input.text.clear();
    frame_input.copy = false;
    frame_input.cut = false;
    frame_input.paste = None;
    frame_input.ime.clear();

    if real_focused {
        let composing = st.is_composing();
        let drained = ui.ctx().input_mut(|i| {
            let (matching, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut i.events)
                .into_iter()
                .partition(|e| should_drain_event(e, claim_tab, composing));
            i.events = remaining;
            matching
        });
        for ev in drained {
            match ev {
                Event::Key { key, pressed: true, repeat, modifiers, .. } => {
                    frame_input.keys.push(KeyPress { key, modifiers, repeat });
                }
                Event::Text(t) => frame_input.text.push_str(&t),
                Event::Copy => frame_input.copy = true,
                Event::Cut => frame_input.cut = true,
                Event::Paste(s) => match &mut frame_input.paste {
                    Some(existing) => existing.push_str(&s),
                    None => frame_input.paste = Some(s),
                },
                Event::Ime(ime) => frame_input.ime.push(ime),
                _ => {}
            }
        }
    }

    let other_drag = ui.ctx().dragged_id().is_some_and(|d| d != edit_id);
    let ptr_over_chrome_slot = frame_input.pointer.pos.is_some_and(|p| {
        prev_outer.is_some_and(|outer| outer.contains(p))
            && prev_lay.as_ref().is_some_and(|l| !l.field_rect.contains(p))
    });
    let ptr_occluded_by_layer = frame_input.pointer.pos.is_some_and(|p| {
        prev_lay.as_ref().is_some_and(|l| l.field_rect.contains(p))
            && ui.ctx().layer_id_at(p).is_some_and(|top| top != ui.layer_id())
    });

    if suppress_pointer
        || prev_lay.is_none()
        || other_drag
        || ptr_over_chrome_slot
        || ptr_occluded_by_layer
    {
        frame_input = frame_input.occlude_pointer();
    }

    let out = text_input::handle_input(st, &effective_props, prev_lay.as_ref(), &frame_input);
    out.effects.apply_to_egui(ui.ctx());
    if out.effects.needs_repaint {
        ui.ctx().request_repaint();
    }

    if out.submitted {
        st.blur();
        ui.memory_mut(|m| m.surrender_focus(edit_id));
        real_focused = false;
    } else if !real_focused && st.focused {
        ui.memory_mut(|m| {
            m.request_focus(edit_id);
            m.set_focus_lock_filter(
                edit_id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: lock_tab,
                    escape: false,
                },
            );
        });
        real_focused = true;
    } else if real_focused && !st.focused {
        ui.memory_mut(|m| m.surrender_focus(edit_id));
        real_focused = false;
    }

    (out, real_focused)
}

/// Phase 2 + Phase 3 bridge: lay out via [`text_input::layout_in`], paint text /
/// selection / ghost completion / preedit / blinking caret inside `edit_rect`,
/// schedule exact caret blink wakeups, forward [`text_input::ime_output`], and
/// persist state + layout for next frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_and_paint_text_input(
    ui: &mut Ui, edit_id: Id, st: &mut text_input::State, props: &text_input::Props<'_>,
    edit_rect: Rect, outer_rect: Rect, text_col: Color32, muted_col: Color32,
    selection_fill: Color32, caret_col: Color32,
) {
    let now = ui.ctx().input(|i| i.time);
    let pad = lb_ui::tokens::Space::S12.pts();
    let field_h = props.field_height();
    let cy = edit_rect.center().y;
    let layout_rect = Rect::from_min_max(
        pos2(edit_rect.left() - pad, cy - field_h * 0.5),
        pos2(edit_rect.right() + pad, cy + field_h * 0.5),
    );
    let m = MeasureCtx::new(ui.ctx(), now);
    let mut lay = text_input::layout_in(st, props, layout_rect, &m);
    lay.text_clip_rect = lay.text_clip_rect.intersect(Rect::from_min_max(
        pos2(edit_rect.left(), outer_rect.top()),
        pos2(edit_rect.right(), outer_rect.bottom()),
    ));
    lay.field_rect = Rect::from_min_max(
        pos2(edit_rect.left(), outer_rect.top()),
        pos2(edit_rect.right(), outer_rect.bottom()),
    );

    let mut p = PaintCtx::new(ui.painter().clone(), now);
    p.with_clip(lay.text_clip_rect, |p| {
        if st.focused && !props.disabled {
            if let Some(sel_rect) = lay.selection_rect {
                p.rect_filled(sel_rect, 2.0, selection_fill);
            }
        }

        if let Some(sh) = &lay.text {
            sh.paint_at(p, lay.text_origin, text_col);
            if let Some((ghost, ghost_origin)) = &lay.completion_ghost {
                ghost.paint_at(p, *ghost_origin, muted_col);
            }
            if let Some((x0, x1, y)) = lay.preedit_underline {
                p.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, text_col));
            }
        } else if let Some(ph) = &lay.placeholder {
            ph.paint_at(p, lay.text_origin, muted_col);
        }

        if st.focused && !props.disabled {
            let elapsed = (p.time - st.caret_reset_time).max(0.0);
            let phase = (elapsed / text_input::CARET_BLINK_HALF_PERIOD).floor() as u64;
            let next_toggle =
                st.caret_reset_time + (phase + 1) as f64 * text_input::CARET_BLINK_HALF_PERIOD;
            p.invalid_after(next_toggle);

            if phase.is_multiple_of(2) {
                p.line_segment(
                    [
                        pos2(lay.caret_x, lay.caret_y_range.0),
                        pos2(lay.caret_x, lay.caret_y_range.1),
                    ],
                    Stroke::new(1.5, caret_col),
                );
            }
        }
    });

    if let Some(until) = p.valid_until {
        let delay = (until - now).max(0.001);
        ui.ctx().request_repaint_after(Duration::from_secs_f64(delay));
    }

    if let Some(ime) = text_input::ime_output(st, props, &lay) {
        ui.output_mut(|o| o.ime = Some(ime));
        text_input::publish_ime_snapshot(ui.ctx(), st, props);
    }

    let cur_pass = ui.ctx().cumulative_pass_nr();
    ui.ctx().data_mut(|d| {
        d.insert_temp(state_key(edit_id), st.clone());
        d.insert_temp(layout_key(edit_id), lay);
        d.insert_temp(outer_rect_key(edit_id), outer_rect);
        d.insert_temp(last_pass_key(edit_id), cur_pass);
    });
}

/// Container framing model for text inputs — saved per Light / Dark mode.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum InputFrame {
    /// Quiet Step 2/3 plate + subtle Step 6 hairline at rest; lifts to Canvas on focus.
    #[default]
    FilledBorder,
    /// Ground-matched / transparent plate with a crisp Step 7 hairline at rest (Linear / Radix).
    Outlined,
    /// Sunken Step 2/3 well, borderless at rest (macOS Finder / Apple Notes / Craft).
    Recessed,
    /// Transparent plate with a quiet bottom hairline at rest, crisp accent/ink rule on focus.
    Underlined,
}

impl InputFrame {
    pub const ALL: [Self; 4] =
        [Self::FilledBorder, Self::Outlined, Self::Recessed, Self::Underlined];

    pub const fn label(self) -> &'static str {
        match self {
            Self::FilledBorder => "Filled + Hairline",
            Self::Outlined => "Outlined · Crisp",
            Self::Recessed => "Recessed · Well",
            Self::Underlined => "Bottom · Rule",
        }
    }
}

/// Focus indication style for active text inputs — saved per Light / Dark mode.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum InputFocus {
    /// Accent Step 8 crisp border (1.5pt) — unmistakable without outer halo noise.
    #[default]
    AccentRing,
    /// High-contrast monochrome neutral Step 12 hairline (restrained Lockbook focus).
    NeutralCrisp,
    /// Accent Step 7 border paired with a soft 3pt Accent Step 3 outer halo.
    SoftGlow,
}

impl InputFocus {
    pub const ALL: [Self; 3] = [Self::AccentRing, Self::NeutralCrisp, Self::SoftGlow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::AccentRing => "Accent · Ring",
            Self::NeutralCrisp => "Ink · Monochrome",
            Self::SoftGlow => "Accent · Halo",
        }
    }
}

/// Mask character used in password / secret-key inputs (shared across modes).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MaskGlyph {
    /// Centered bullet `•` (U+2022) — calm, clean modern masking.
    #[default]
    Bullet,
    /// Medium geometric dot `●` (U+25CF) — bold, high visibility.
    Disc,
    /// Classic ASCII asterisk `*` — matches legacy key fields.
    Asterisk,
}

impl MaskGlyph {
    pub const ALL: [Self; 3] = [Self::Bullet, Self::Disc, Self::Asterisk];

    pub const fn ch(self) -> char {
        match self {
            Self::Bullet => '\u{2022}',
            Self::Disc => '\u{25CF}',
            Self::Asterisk => '*',
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Bullet => "Bullet · ••••",
            Self::Disc => "Disc · ●●●●",
            Self::Asterisk => "Asterisk · ****",
        }
    }
}

/// Where the caret or selection lands when focusing a field that already has text.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FocusEntry {
    /// Highlight the entire value so typing immediately replaces it (macOS / Spotlight style).
    #[default]
    SelectAll,
    /// Place the caret at the end of the value so typing appends right away.
    CaretAtEnd,
}

impl FocusEntry {
    pub const ALL: [Self; 2] = [Self::SelectAll, Self::CaretAtEnd];

    pub const fn label(self) -> &'static str {
        match self {
            Self::SelectAll => "Select all",
            Self::CaretAtEnd => "Caret at end",
        }
    }
}

/// Resolved input styling tokens composed from `LabStyles` (`ModeLook` + `SharedElements`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct InputStyle {
    pub frame: InputFrame,
    pub focus: InputFocus,
    pub mask_glyph: MaskGlyph,
    pub focus_entry: FocusEntry,
}

/// Height & typographic scale for single-line text inputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InputSize {
    /// 30pt — Find & Replace bar, Picker filter, inline tree rename, 24-word cells.
    Compact,
    /// 34pt — Standard modal / form fields (Create, Rename, Share, Onboarding, Settings).
    #[default]
    Default,
    /// 40pt — Command / Quick Open / Global Search palette header.
    Command,
}

impl InputSize {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Default, Self::Command];

    pub const fn height(self) -> f32 {
        match self {
            Self::Compact => 30.0,
            Self::Default => 34.0,
            Self::Command => 40.0,
        }
    }

    pub const fn font_size(self) -> f32 {
        match self {
            Self::Compact => 13.5,
            Self::Default => TextRole::Ui.size(),
            Self::Command => 15.0,
        }
    }

    pub const fn line_height(self) -> f32 {
        match self {
            Self::Compact => 18.0,
            Self::Default => TextRole::Ui.line_height(),
            Self::Command => 22.0,
        }
    }

    pub const fn pad_x(self) -> f32 {
        match self {
            Self::Compact => 8.0,
            Self::Default => 10.0,
            Self::Command => 12.0,
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            Self::Compact => 15.0,
            Self::Default => 16.0,
            Self::Command => 16.5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact · 30pt",
            Self::Default => "Default · 34pt",
            Self::Command => "Command · 40pt",
        }
    }
}

/// Semantic validation state for a [`TextInput`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputValidation {
    #[default]
    None,
    Checking,
    Valid,
    Error,
}

/// Result of rendering a [`TextInput`].
pub struct TextInputResponse {
    pub resp: Response,
    pub edit_id: Id,
    pub focused: bool,
    pub submitted: bool,
    pub cleared: bool,
    pub copied: bool,
    pub changed: bool,
    pub chip_dismissed: bool,
}

/// Unified single-line text input primitive for Lockbook Design Lab.
///
/// Strict left-to-right internal slot grammar:
/// `[ leading icon ] [ leading chip ] [ lb_ui::controls::text_input + ghost completion ] [ static suffix ] [ meta / kbd ] [ clear × / reveal 👁 / copy ]`
pub struct TextInput<'a> {
    cs: &'a ColorSystem,
    el: DesignElements,
    style: InputStyle,
    text: &'a mut String,
    hint: &'a str,
    size: InputSize,
    ground: SurfaceGround,
    leading: Option<&'static str>,
    leading_ink: Option<Color32>,
    leading_chip: Option<&'a str>,
    trailing_static: Option<&'a str>,
    trailing_meta: Option<&'a str>,
    trailing_kbd: Option<&'a [&'static str]>,
    clearable: bool,
    password: bool,
    reveal_toggle: Option<&'a mut bool>,
    copyable: bool,
    completion_full: Option<&'a str>,
    mono: bool,
    seamless: bool,
    borderless: bool,
    validation: InputValidation,
    disabled: bool,
    select_all_on_focus: Option<bool>,
    claim_tab_when_nonempty: bool,
    request_focus: bool,
    static_preview: bool,
    force_focus_preview: bool,
    id_salt: Option<Id>,
    rewrite: Option<Box<InputRewrite<'a>>>,
}

impl<'a> TextInput<'a> {
    pub fn new(
        cs: &'a ColorSystem, el: DesignElements, style: InputStyle, text: &'a mut String,
    ) -> Self {
        Self {
            cs,
            el,
            style,
            text,
            hint: "",
            size: InputSize::Default,
            ground: SurfaceGround::Canvas,
            leading: None,
            leading_ink: None,
            leading_chip: None,
            trailing_static: None,
            trailing_meta: None,
            trailing_kbd: None,
            clearable: false,
            password: false,
            reveal_toggle: None,
            copyable: false,
            completion_full: None,
            mono: false,
            seamless: false,
            borderless: false,
            validation: InputValidation::None,
            disabled: false,
            select_all_on_focus: None,
            claim_tab_when_nonempty: true,
            request_focus: false,
            static_preview: false,
            force_focus_preview: false,
            id_salt: None,
            rewrite: None,
        }
    }

    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = hint;
        self
    }

    pub fn size(mut self, size: InputSize) -> Self {
        self.size = size;
        self
    }

    pub fn ground(mut self, ground: SurfaceGround) -> Self {
        self.ground = ground;
        self
    }

    pub fn leading(mut self, icon: &'static str) -> Self {
        self.leading = Some(icon);
        self
    }

    pub fn leading_ink(mut self, color: Color32) -> Self {
        self.leading_ink = Some(color);
        self
    }

    /// Removable filter/scope chip seated inline after the leading icon (e.g. `"in Projects"`).
    /// Clicking its `×` (or pressing Backspace when empty) sets `TextInputResponse::chip_dismissed`.
    pub fn leading_chip(mut self, label: &'a str) -> Self {
        self.leading_chip = Some(label);
        self
    }

    /// Immutable suffix glued right of editable text (e.g. `".md"`, `".svg"`).
    pub fn trailing_static(mut self, suffix: &'a str) -> Self {
        self.trailing_static = Some(suffix);
        self
    }

    /// Monospace embedded status/counter inside the field (e.g. `"3 / 12"`).
    pub fn trailing_meta(mut self, meta: &'a str) -> Self {
        self.trailing_meta = Some(meta);
        self
    }

    /// Tokenized shortcut chord inside the field when empty (e.g. `&["⌘", "K"]`).
    pub fn trailing_kbd(mut self, chord: &'a [&'static str]) -> Self {
        self.trailing_kbd = Some(chord);
        self
    }

    pub fn clearable(mut self, on: bool) -> Self {
        self.clearable = on;
        self
    }

    /// Mask characters with `InputStyle::mask_glyph` without an inline reveal toggle.
    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
        self
    }

    /// Secret field with an inline `EYE` / `EYE_SLASH` reveal toggle inside the trailing slot.
    pub fn reveal_toggle(mut self, revealed: &'a mut bool) -> Self {
        self.password = !*revealed;
        self.reveal_toggle = Some(revealed);
        self
    }

    /// Show a trailing Copy button (with 1.2s check feedback) inside the field.
    pub fn copyable(mut self, on: bool) -> Self {
        self.copyable = on;
        self
    }

    /// Full string accepted on `Tab`; muted ghost suffix is derived post-event.
    pub fn completion_full(mut self, full: Option<&'a str>) -> Self {
        self.completion_full = full.filter(|s| !s.is_empty());
        self
    }

    pub fn mono(mut self, on: bool) -> Self {
        self.mono = on;
        self
    }

    /// Click-to-edit / inline-rename mode: transparent at rest, reveals frame on hover/focus.
    pub fn seamless(mut self, on: bool) -> Self {
        self.seamless = on;
        self
    }

    /// Full-bleed header input (command palettes / anchored action panels): no outer box
    /// or focus ring — the enclosing card provides the container chrome.
    pub fn borderless(mut self, on: bool) -> Self {
        self.borderless = on;
        self
    }

    pub fn validation(mut self, v: InputValidation) -> Self {
        self.validation = v;
        self
    }

    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    pub fn select_all_on_focus(mut self, on: bool) -> Self {
        self.select_all_on_focus = Some(on);
        self
    }

    pub fn claim_tab_when_nonempty(mut self, on: bool) -> Self {
        self.claim_tab_when_nonempty = on;
        self
    }

    pub fn request_focus(mut self, on: bool) -> Self {
        self.request_focus = on;
        self
    }

    /// Paint the exact rest appearance without stealing clicks or focus (for option cards).
    pub fn static_preview(mut self, on: bool) -> Self {
        self.static_preview = on;
        self
    }

    /// Visually render focused framing in static option cards without taking real keyboard focus.
    pub fn force_focus_preview(mut self, on: bool) -> Self {
        self.force_focus_preview = on;
        self
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id_salt = Some(id);
        self
    }

    pub fn rewrite_boxed(mut self, f: Box<InputRewrite<'a>>) -> Self {
        self.rewrite = Some(f);
        self
    }

    pub fn show(mut self, ui: &mut Ui, width: f32) -> TextInputResponse {
        let cs = self.cs;
        let el = self.el;
        let h = self.size.height();
        let rad = el.corner.control_radius(h);
        let pad_x = self.size.pad_x();
        let host = self
            .id_salt
            .unwrap_or_else(|| ui.make_persistent_id(("ds_text_input", self.hint)));
        let edit_id = host.with("edit");
        let now = ui.ctx().input(|i| i.time);

        if self.request_focus && !self.disabled {
            ui.memory_mut(|m| m.request_focus(edit_id));
        }

        let before = self.text.clone();
        let mut submitted = false;
        let mut cleared = false;
        let mut copied = false;

        let passive =
            self.disabled || !ui.is_enabled() || self.static_preview || self.force_focus_preview;
        let select_all_active =
            self.select_all_on_focus.unwrap_or(self.style.focus_entry == FocusEntry::SelectAll);

        let (mut st, applied_pending) = load_synced_state(ui.ctx(), edit_id, self.text);
        let mut real_focused = !passive && ui.memory(|m| m.has_focus(edit_id));

        let mut chip_dismissed = false;
        if !passive
            && real_focused
            && self.leading_chip.is_some()
            && st.text.is_empty()
            && !st.is_composing()
            && ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Backspace))
        {
            chip_dismissed = true;
        }

        // 1. Phase 1 (`lb_ui::controls::text_input::handle_input`): process keyboard/IME/
        // clipboard/pointer events before trailing chrome layout so clear/kbd slots update
        // on the exact same frame without 1-frame lag.
        if !passive {
            let ti_props = text_input::Props::new(self.hint)
                .compact(self.size == InputSize::Compact)
                .disabled(false)
                .password(self.password)
                .completion(self.completion_full)
                .claim_tab_when_nonempty(self.claim_tab_when_nonempty)
                .select_all_on_focus(select_all_active);
            let (out, next_focused) = run_text_input_phase1(
                ui,
                edit_id,
                &mut st,
                &ti_props,
                real_focused,
                self.request_focus,
                select_all_active,
                applied_pending,
                false,
            );
            real_focused = next_focused;
            submitted = out.submitted;

            if let Some(rewrite) = self.rewrite.take() {
                if st.rewrite(rewrite) {
                    st.caret_reset_time = now;
                    ui.ctx().request_repaint();
                }
            }
            if *self.text != st.text {
                *self.text = st.text.clone();
            }
        } else if st.focused {
            st.blur();
            store_state(ui.ctx(), edit_id, st.clone());
        }

        let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
        let resp = if passive {
            ui.interact(rect, host, Sense::hover())
        } else {
            ui.interact(rect, host, Sense::click())
        };

        let visual_focused = real_focused || self.force_focus_preview;
        let hovered = !passive && ui.rect_contains_pointer(rect);

        // Animate hover & focus smoothly using Elements motion tokens
        let h_id = host.with("h_anim");
        let f_id = host.with("f_anim");
        let mut hch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(h_id).unwrap_or_default());
        let mut fch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(f_id).unwrap_or_default());
        let (hover_t, mh) = hch.step(
            if hovered { 1.0 } else { 0.0 },
            now,
            if hovered {
                el.motion_attack.duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        let (focus_t, mf) = if self.force_focus_preview {
            (fch.snap(1.0, now), false)
        } else {
            fch.step(
                if visual_focused { 1.0 } else { 0.0 },
                now,
                if visual_focused {
                    el.motion_attack.duration_secs()
                } else {
                    el.motion_settle.duration_secs()
                },
            )
        };
        if mh || mf {
            ui.ctx().request_repaint();
        }
        ui.ctx().data_mut(|d| {
            d.insert_temp(h_id, hch);
            d.insert_temp(f_id, fch);
        });

        // 2. Paint input frame, focus halo, and validation stroke
        let neu = cs.neutral;
        let acc = cs.accent();
        let dng = cs.danger();
        let ok = cs.success();

        if !self.borderless {
            paint_input_frame(
                ui.painter(),
                cs,
                el,
                self.style,
                self.ground,
                rect,
                rad,
                InputFrameState {
                    hover_t,
                    focus_t,
                    seamless: self.seamless,
                    disabled: self.disabled,
                    validation: self.validation,
                },
            );
        }

        // 3. Leading icon slot
        let mut x_left = rect.left() + pad_x;
        let mut x_right = rect.right() - pad_x;
        let cy = rect.center().y;

        if let Some(icon) = self.leading {
            let ic_col = self.leading_ink.unwrap_or_else(|| match self.validation {
                InputValidation::Error => dng.text_low(),
                InputValidation::Valid => ok.text_low(),
                InputValidation::None | InputValidation::Checking => cs.muted_text,
            });
            paint_icon_centered(
                ui.painter(),
                pos2(x_left + self.size.icon_size() * 0.5, cy),
                icon,
                self.size.icon_size(),
                el.icon_style,
                ic_col,
            );
            x_left += self.size.icon_size() + 7.0;
        }

        let mut action_clicked = false;

        if let Some(chip_lbl) = self.leading_chip {
            let chip_h = (h - 10.0).clamp(18.0, 22.0);
            let max_chip_lbl_w = (width * 0.38).clamp(48.0, 140.0);
            let (csh, cm) = prepare_custom(
                ui.ctx(),
                chip_lbl,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Strong,
                acc.text_low(),
                max_chip_lbl_w,
                1,
                false,
                false,
            );
            let chip_pad_l = 7.0;
            let close_slot = 16.0;
            let chip_w = (chip_pad_l + cm.box_rect.width() + 4.0 + close_slot + 2.0)
                .min((x_right - x_left - 56.0).max(40.0));
            let chip_r = Rect::from_center_size(pos2(x_left + chip_w * 0.5, cy), vec2(chip_w, chip_h));
            let chip_hit = Rect::from_center_size(chip_r.center(), vec2(chip_w.max(24.0), chip_h.max(24.0)));
            let chip_rad = el.corner.control_radius(chip_h).min(6.0);
            let close_r = Rect::from_min_max(
                pos2(chip_r.right() - close_slot - 2.0, chip_r.top()),
                chip_r.max,
            );
            let chip_resp = if passive {
                ui.interact(chip_hit, host.with("lead_chip"), Sense::hover())
            } else {
                ui.interact(chip_hit, host.with("lead_chip"), Sense::click())
            };
            let over_close = !passive && ui.rect_contains_pointer(close_r);
            if chip_resp.hovered() && !passive {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let chip_fill = if over_close || chip_resp.hovered() {
                acc.ui_bg_hover()
            } else {
                acc.subtle_bg()
            };
            ui.painter().rect_filled(chip_r, chip_rad, chip_fill);
            ui.painter().rect_stroke(
                chip_r,
                chip_rad,
                Stroke::new(1.0, acc.border_subtle()),
                StrokeKind::Inside,
            );
            paint_on_baseline(
                ui.painter(),
                csh,
                cm,
                chip_r.left() + chip_pad_l,
                cy + cm.ascender_h * 0.5,
            );
            paint_icon_centered(
                ui.painter(),
                close_r.center(),
                phosphor::X,
                10.5,
                el.icon_style,
                if over_close { acc.text_high() } else { acc.text_low() },
            );
            if chip_resp.clicked() && !passive {
                chip_dismissed = true;
                action_clicked = true;
                st.focus(now);
                real_focused = true;
                ui.memory_mut(|m| m.request_focus(edit_id));
            }
            x_left = chip_r.right() + 7.0;
        }

        // 4. Trailing interactive action slots (right-to-left: Copy, Reveal Eye, Clear X).
        // Hit box stays at the 24pt desktop floor; hover plate fits neatly inside `h`.
        let btn_hit = 24.0;
        let btn_vis = (h - 6.0).clamp(20.0, 24.0);
        let x_right_start = x_right;

        if self.copyable && !self.text.is_empty() {
            let copy_ts_id = host.with("copied_at");
            let copied_at = ui.ctx().data(|d| d.get_temp::<f64>(copy_ts_id));
            let show_check = copied_at.is_some_and(|t| now - t < 1.2);
            if show_check {
                ui.ctx().request_repaint();
            }
            let center = pos2(x_right - btn_hit * 0.5, cy);
            let r = Rect::from_center_size(center, vec2(btn_hit, btn_hit));
            let vis = Rect::from_center_size(center, vec2(btn_vis, btn_vis));
            let a_resp = ui.interact(r, host.with("copy_btn"), Sense::click());
            if a_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                ui.painter()
                    .rect_filled(vis, el.corner.control_radius(btn_vis), neu.ui_bg_hover());
            }
            paint_icon_centered(
                ui.painter(),
                r.center(),
                if show_check { phosphor::CHECK } else { phosphor::COPY },
                14.5,
                el.icon_style,
                if show_check {
                    ok.text_low()
                } else if a_resp.hovered() {
                    neu.text_high()
                } else {
                    cs.muted_text
                },
            );
            if a_resp.clicked() {
                ui.ctx().copy_text(self.text.clone());
                ui.ctx().data_mut(|d| d.insert_temp(copy_ts_id, now));
                copied = true;
                action_clicked = true;
            }
            x_right = r.left() - 2.0;
        }

        if let Some(revealed) = self.reveal_toggle.as_mut() {
            let center = pos2(x_right - btn_hit * 0.5, cy);
            let r = Rect::from_center_size(center, vec2(btn_hit, btn_hit));
            let vis = Rect::from_center_size(center, vec2(btn_vis, btn_vis));
            let a_resp = ui.interact(r, host.with("eye_btn"), Sense::click());
            if a_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                ui.painter()
                    .rect_filled(vis, el.corner.control_radius(btn_vis), neu.ui_bg_hover());
            }
            let glyph = if **revealed { phosphor::EYE_SLASH } else { phosphor::EYE };
            paint_icon_centered(
                ui.painter(),
                r.center(),
                glyph,
                15.0,
                el.icon_style,
                if a_resp.hovered() || **revealed { neu.text_high() } else { cs.muted_text },
            );
            if a_resp.clicked() {
                **revealed = !**revealed;
                self.password = !**revealed;
                action_clicked = true;
            }
            x_right = r.left() - 2.0;
        }

        if self.clearable && !self.disabled && !self.text.is_empty() {
            let center = pos2(x_right - btn_hit * 0.5, cy);
            let r = Rect::from_center_size(center, vec2(btn_hit, btn_hit));
            let vis = Rect::from_center_size(center, vec2(btn_vis, btn_vis));
            let a_resp = ui.interact(r, host.with("clr_btn"), Sense::click());
            if a_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                ui.painter()
                    .rect_filled(vis, el.corner.control_radius(btn_vis), neu.ui_bg_hover());
            }
            paint_icon_centered(
                ui.painter(),
                r.center(),
                phosphor::X,
                13.0,
                el.icon_style,
                if a_resp.hovered() { neu.text_high() } else { cs.muted_text },
            );
            if a_resp.clicked() {
                self.text.clear();
                st.clear();
                st.focus(now);
                real_focused = true;
                cleared = true;
                action_clicked = true;
                ui.memory_mut(|m| m.request_focus(edit_id));
            }
            x_right = r.left() - 2.0;
        }

        // 5. Trailing passive slots: kbd hint (when empty), counter/meta, static suffix (.md).
        // When no trailing action button sits to the right, inset slightly further so passive
        // shortcut/meta labels align comfortably with the clear/reveal button glyph slot.
        if (x_right - x_right_start).abs() < 0.5 {
            x_right -= 4.0;
        }
        if let Some(chord) = self.trailing_kbd {
            if self.text.is_empty() && (!real_focused || self.borderless) {
                let kbd_w = paint_kbd_right(ui, cs, el.kbd, chord, x_right, cy, h, cs.muted_text);
                x_right -= kbd_w + 6.0;
            }
        }

        if let Some(meta) = self.trailing_meta {
            if !meta.is_empty() {
                let (m_sh, m_m) = prepare_custom(
                    ui.ctx(),
                    meta,
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Regular,
                    cs.muted_text,
                    96.0,
                    1,
                    true,
                    false,
                );
                let mw = m_m.box_rect.width();
                paint_on_baseline(ui.painter(), m_sh, m_m, x_right - mw, cy + m_m.ascender_h * 0.5);
                x_right -= mw + Space::S8.pts();
            }
        }

        if let Some(suffix) = self.trailing_static {
            if !suffix.is_empty() {
                let (s_sh, s_m) = prepare_custom(
                    ui.ctx(),
                    suffix,
                    self.size.font_size(),
                    self.size.line_height(),
                    Weight::Regular,
                    cs.muted_text,
                    72.0,
                    1,
                    self.mono,
                    false,
                );
                let sw = s_m.box_rect.width();
                paint_on_baseline(ui.painter(), s_sh, s_m, x_right - sw, cy + s_m.ascender_h * 0.5);
                x_right -= sw + 4.0;
            }
        }

        if resp.clicked() && !action_clicked && !passive && !real_focused {
            st.focus(now);
            if select_all_active && !st.text.is_empty() {
                st.select_all();
            } else if !st.text.is_empty() {
                let end = st.char_len();
                st.place_cursor(end, end);
            }
            real_focused = true;
            ui.memory_mut(|m| m.request_focus(edit_id));
        }

        // 6. Real `lb_ui::controls::text_input` inside the remaining editable rect
        let edit_w = (x_right - x_left).max(20.0);
        let lh = self.size.line_height();
        let edit_rect = Rect::from_min_size(pos2(x_left, cy - lh * 0.5), vec2(edit_w, lh));

        let text_col = if self.disabled { cs.muted_text } else { neu.text_high() };
        let caret_col = match self.style.focus {
            InputFocus::NeutralCrisp => neu.text_high(),
            InputFocus::AccentRing | InputFocus::SoftGlow => acc.solid(),
        };

        if passive {
            // Paint static text cleanly without taking real focus
            let display_owned: String;
            let (txt, ink) = if self.text.is_empty() {
                (self.hint, cs.muted_text)
            } else if self.password {
                display_owned =
                    std::iter::repeat_n(self.style.mask_glyph.ch(), self.text.chars().count())
                        .collect();
                (display_owned.as_str(), text_col)
            } else {
                (self.text.as_str(), text_col)
            };
            let (sh, m) = prepare_custom(
                ui.ctx(),
                txt,
                self.size.font_size(),
                lh,
                Weight::Regular,
                ink,
                edit_w,
                1,
                self.mono,
                false,
            );
            if self.force_focus_preview && !self.disabled && select_all_active && !self.text.is_empty() {
                let sel_w = m.box_rect.width().min(edit_w);
                let sel_r = Rect::from_min_max(
                    pos2(x_left - 1.5, cy - lh * 0.42),
                    pos2((x_left + sel_w + 1.5).min(x_right), cy + lh * 0.42),
                );
                ui.painter().rect_filled(sel_r, 2.5, acc.ui_bg_hover());
            }
            let placed = paint_on_baseline(ui.painter(), sh, m, x_left, cy + m.ascender_h * 0.5);
            if self.force_focus_preview && !self.disabled && (!select_all_active || self.text.is_empty()) {
                let cx = (placed.box_rect.right() + 1.5).min(x_right - 1.0);
                ui.painter().vline(
                    cx,
                    (cy - lh * 0.38)..=(cy + lh * 0.38),
                    Stroke::new(1.5, caret_col),
                );
            }
        } else {
            let edit_hit =
                Rect::from_min_max(pos2(x_left, rect.top()), pos2(x_right, rect.bottom()));
            let edit_resp = ui.interact(edit_hit, edit_id, Sense::click_and_drag());
            if (edit_resp.clicked() || edit_resp.drag_started()) && !real_focused {
                st.focus(now);
                if select_all_active && !st.text.is_empty() {
                    st.select_all();
                } else if !st.text.is_empty() {
                    let end = st.char_len();
                    st.place_cursor(end, end);
                }
                real_focused = true;
                ui.memory_mut(|m| m.request_focus(edit_id));
            }
            if edit_resp.hovered() || st.dragging {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }

            st.focused = real_focused;
            if real_focused {
                let claim_tab = self.claim_tab_when_nonempty && !st.text.trim().is_empty();
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        edit_id,
                        EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            tab: claim_tab,
                            escape: false,
                        },
                    );
                });
            }

            let ti_props = text_input::Props::new(self.hint)
                .compact(self.size == InputSize::Compact)
                .disabled(false)
                .password(self.password)
                .completion(self.completion_full)
                .claim_tab_when_nonempty(self.claim_tab_when_nonempty)
                .select_all_on_focus(select_all_active);

            layout_and_paint_text_input(
                ui,
                edit_id,
                &mut st,
                &ti_props,
                edit_rect,
                rect,
                text_col,
                cs.muted_text,
                acc.ui_bg_hover(),
                caret_col,
            );
        }

        let changed = *self.text != before;
        TextInputResponse {
            resp,
            edit_id,
            focused: real_focused,
            submitted,
            cleared,
            copied,
            changed,
            chip_dismissed,
        }
    }
}

/// Interaction + validation state driving [`paint_input_frame`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InputFrameState {
    pub(crate) hover_t: f32,
    pub(crate) focus_t: f32,
    pub(crate) seamless: bool,
    pub(crate) disabled: bool,
    pub(crate) validation: InputValidation,
}

/// Paint the `InputFrame` × `InputFocus` container chrome (fill, border or
/// bottom rule, focus stroke, optional halo) for any field-shaped control —
/// [`TextInput`] itself and field-style select triggers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_input_frame(
    painter: &egui::Painter, cs: &ColorSystem, el: DesignElements, style: InputStyle,
    ground: SurfaceGround, rect: Rect, rad: f32, st: InputFrameState,
) {
    let neu = cs.neutral;
    let acc = cs.accent();
    let dng = cs.danger();
    let ok = cs.success();
    let InputFrameState { hover_t, focus_t, .. } = st;
    let (rest_fill, focus_fill, rest_border) = if st.seamless {
        let hov_fill = match ground {
            SurfaceGround::Canvas => neu.subtle_bg(),
            SurfaceGround::Chrome | SurfaceGround::Tinted => neu.ui_bg(),
        };
        let rest =
            if hover_t > 0.01 { hov_fill.gamma_multiply(hover_t) } else { Color32::TRANSPARENT };
        let ffill = match ground {
            SurfaceGround::Canvas => neu.app_bg(),
            SurfaceGround::Chrome | SurfaceGround::Tinted => el.surface.card_fill(cs),
        };
        let rb = if hover_t > 0.01 {
            neu.border_subtle().gamma_multiply(hover_t)
        } else {
            Color32::TRANSPARENT
        };
        (rest, ffill, rb)
    } else {
        match style.frame {
            InputFrame::FilledBorder => {
                let rf = match (cs.mode, ground) {
                    (Mode::Light, SurfaceGround::Canvas) => neu.subtle_bg(),
                    (Mode::Light, _) => neu.app_bg(),
                    (Mode::Dark, SurfaceGround::Canvas) => neu.subtle_bg(),
                    (Mode::Dark, _) => neu.ui_bg(),
                };
                let ff = match cs.mode {
                    Mode::Light => neu.app_bg(),
                    Mode::Dark => neu.app_bg(),
                };
                let rb = lerp_color(neu.border_subtle(), neu.border(), hover_t);
                (rf, ff, rb)
            }
            InputFrame::Outlined => {
                let rf = match ground {
                    SurfaceGround::Canvas => Color32::TRANSPARENT,
                    SurfaceGround::Chrome => neu.app_bg().gamma_multiply(0.5),
                    SurfaceGround::Tinted => Color32::TRANSPARENT,
                };
                let rb = lerp_color(neu.border(), neu.border_hover(), hover_t);
                (rf, rf, rb)
            }
            InputFrame::Recessed => {
                let rf = match (cs.mode, ground) {
                    (Mode::Light, SurfaceGround::Canvas) => neu.ui_bg(),
                    (Mode::Light, _) => neu.ui_bg_hover().gamma_multiply(0.75),
                    (Mode::Dark, SurfaceGround::Canvas) => neu.ui_bg(),
                    (Mode::Dark, _) => neu.app_bg(),
                };
                let ff = lerp_color(rf, neu.app_bg(), 0.5);
                (rf, ff, Color32::TRANSPARENT)
            }
            InputFrame::Underlined => {
                let rb = lerp_color(neu.border(), neu.border_hover(), hover_t);
                (Color32::TRANSPARENT, Color32::TRANSPARENT, rb)
            }
        }
    };

    let fill = if st.disabled {
        neu.subtle_bg().gamma_multiply(0.6)
    } else {
        lerp_color(rest_fill, focus_fill, focus_t)
    };

    let (focus_stroke_col, focus_stroke_w, halo_col) = match st.validation {
        InputValidation::Error => (
            dng.border_hover(),
            1.5,
            if focus_t > 0.01 { Some(dng.ui_bg().gamma_multiply(focus_t)) } else { None },
        ),
        InputValidation::Valid => (
            ok.border_hover(),
            1.25,
            if focus_t > 0.01 && style.focus == InputFocus::SoftGlow {
                Some(ok.ui_bg().gamma_multiply(focus_t))
            } else {
                None
            },
        ),
        InputValidation::None | InputValidation::Checking => match style.focus {
            InputFocus::AccentRing => (acc.border_hover(), 1.5, None),
            InputFocus::NeutralCrisp => (neu.text_high(), 1.25, None),
            InputFocus::SoftGlow => (
                acc.border_hover(),
                1.0,
                if focus_t > 0.01 { Some(acc.ui_bg().gamma_multiply(focus_t)) } else { None },
            ),
        },
    };

    if style.frame == InputFrame::Underlined && !st.seamless {
        let line_col = if st.validation == InputValidation::Error {
            dng.border_hover()
        } else if focus_t > 0.01 {
            lerp_color(rest_border, focus_stroke_col, focus_t)
        } else {
            rest_border
        };
        let line_w =
            if focus_t > 0.01 || st.validation == InputValidation::Error { 1.5 } else { 1.0 };
        painter.hline(
            rect.left()..=rect.right(),
            rect.bottom() - 0.5,
            Stroke::new(line_w, line_col),
        );
    } else {
        // Optional soft outer focus halo (never shifts layout)
        if let Some(hc) = halo_col {
            paint_focus_halo(painter, rect, rad, hc);
        }
        if fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, rad, fill);
        }
        let (stroke_col, stroke_w) = if st.disabled {
            (neu.border_subtle(), 1.0)
        } else if st.validation == InputValidation::Error {
            (dng.border_hover(), 1.5)
        } else if st.validation == InputValidation::Valid && focus_t < 0.01 {
            (ok.border(), 1.0)
        } else if focus_t > 0.01 {
            let start = if rest_border == Color32::TRANSPARENT {
                focus_stroke_col.gamma_multiply(0.0)
            } else {
                rest_border
            };
            (lerp_color(start, focus_stroke_col, focus_t), 1.0 + (focus_stroke_w - 1.0) * focus_t)
        } else {
            (rest_border, 1.0)
        };
        if stroke_col != Color32::TRANSPARENT {
            painter.rect_stroke(rect, rad, Stroke::new(stroke_w, stroke_col), StrokeKind::Inside);
        }
    }
}

/// Paint a tokenized shortcut chord right-aligned at `right_x`, obeying `KbdStyle`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_kbd_right(
    ui: &Ui, cs: &ColorSystem, kbd: KbdStyle, tokens: &[&str], right_x: f32, cy: f32, field_h: f32,
    ink: Color32,
) -> f32 {
    let caps = KbdCaps { fill: cs.neutral.ui_bg(), border: Some(cs.neutral.border_subtle()) };
    paint_kbd_right_on(ui, kbd, tokens, right_x, cy, field_h, ink, caps)
}

/// Width a chord occupies given each token's glyph width, per `KbdStyle`.
fn kbd_chord_width(kbd: KbdStyle, token_widths: &[f32], cap_h: f32) -> f32 {
    let gaps = token_widths.len().saturating_sub(1) as f32;
    let tracked_w = token_widths.iter().sum::<f32>() + 2.0 * gaps;
    match kbd {
        KbdStyle::Inline => tracked_w,
        KbdStyle::SingleCap => (tracked_w + 10.0).max(cap_h),
        KbdStyle::PerKey => {
            token_widths
                .iter()
                .map(|w| (w + 8.0).max(cap_h))
                .sum::<f32>()
                + 3.0 * gaps
        }
    }
}

/// Width [`paint_kbd_right`] will occupy for `tokens` in a control `field_h` tall.
pub(crate) fn measure_kbd(ui: &Ui, kbd: KbdStyle, tokens: &[&str], field_h: f32) -> f32 {
    if tokens.is_empty() {
        return 0.0;
    }
    let widths: Vec<f32> = tokens
        .iter()
        .map(|tok| {
            prepare_custom(
                ui.ctx(),
                tok,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                Color32::WHITE,
                48.0,
                1,
                false,
                false,
            )
            .1
            .box_rect
            .width()
        })
        .collect();
    kbd_chord_width(kbd, &widths, (field_h - 12.0).clamp(16.0, 20.0))
}

/// Keycap plate colors for `KbdStyle::SingleCap` / `PerKey`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KbdCaps {
    pub(crate) fill: Color32,
    pub(crate) border: Option<Color32>,
}

/// [`paint_kbd_right`] with explicit keycap colors, for chords that sit on a
/// highlighted or tinted surface rather than the neutral ground.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_kbd_right_on(
    ui: &Ui, kbd: KbdStyle, tokens: &[&str], right_x: f32, cy: f32, field_h: f32, ink: Color32,
    caps: KbdCaps,
) -> f32 {
    if tokens.is_empty() {
        return 0.0;
    }
    let cap_h = (field_h - 12.0).clamp(16.0, 20.0);
    let inline_gap = 2.0;
    let cap_gap = 3.0;
    let shaped: Vec<_> = tokens
        .iter()
        .map(|tok| {
            prepare_custom(
                ui.ctx(),
                tok,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                ink,
                48.0,
                1,
                false,
                false,
            )
        })
        .collect();
    let widths: Vec<f32> = shaped.iter().map(|(_, m)| m.box_rect.width()).collect();
    let tracked_w: f32 =
        widths.iter().sum::<f32>() + inline_gap * (shaped.len().saturating_sub(1) as f32);
    let total_w = kbd_chord_width(kbd, &widths, cap_h);
    let mut x = right_x - total_w;
    match kbd {
        KbdStyle::Inline => {
            for (i, (sh, m)) in shaped.into_iter().enumerate() {
                if i > 0 {
                    x += inline_gap;
                }
                let w = m.box_rect.width();
                paint_on_baseline(ui.painter(), sh, m, x, cy + m.ascender_h * 0.5);
                x += w;
            }
        }
        KbdStyle::SingleCap => {
            let r = Rect::from_center_size(pos2(x + total_w * 0.5, cy), vec2(total_w, cap_h));
            ui.painter().rect_filled(r, 4.0, caps.fill);
            if let Some(bdr) = caps.border {
                ui.painter()
                    .rect_stroke(r, 4.0, Stroke::new(1.0, bdr), StrokeKind::Inside);
            }
            let mut gx = r.center().x - tracked_w * 0.5;
            for (i, (sh, m)) in shaped.into_iter().enumerate() {
                if i > 0 {
                    gx += inline_gap;
                }
                let w = m.box_rect.width();
                paint_on_baseline(ui.painter(), sh, m, gx, cy + m.ascender_h * 0.5);
                gx += w;
            }
        }
        KbdStyle::PerKey => {
            for (i, (sh, m)) in shaped.into_iter().enumerate() {
                if i > 0 {
                    x += cap_gap;
                }
                let w = m.box_rect.width();
                let cw = (w + 8.0).max(cap_h);
                let r = Rect::from_center_size(pos2(x + cw * 0.5, cy), vec2(cw, cap_h));
                ui.painter().rect_filled(r, 4.0, caps.fill);
                if let Some(bdr) = caps.border {
                    ui.painter()
                        .rect_stroke(r, 4.0, Stroke::new(1.0, bdr), StrokeKind::Inside);
                }
                paint_on_baseline(
                    ui.painter(),
                    sh,
                    m,
                    r.center().x - w * 0.5,
                    cy + m.ascender_h * 0.5,
                );
                x += cw;
            }
        }
    }
    total_w
}

/// Derive the untyped ghost suffix when `full` starts with `typed` (ASCII case-insensitive).
pub fn completion_ghost_suffix(typed: &str, full: &str) -> Option<String> {
    if typed.is_empty() || full.len() <= typed.len() {
        return None;
    }
    let head = full.get(..typed.len())?;
    if head.eq_ignore_ascii_case(typed) { Some(full[typed.len()..].to_string()) } else { None }
}

/// Format an alphanumeric code into 4-character hyphenated groups (e.g. `ABCD-1234-EF56`)
/// while stripping invalid characters — illustrating `Field::rewrite` formatting.
pub fn format_grouped_key(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .take(16)
        .collect();
    let mut out = String::with_capacity(clean.len() + 3);
    for (i, ch) in clean.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_suffix_matches_case_insensitively() {
        assert_eq!(completion_ghost_suffix("al", "alex"), Some("ex".into()));
        assert_eq!(completion_ghost_suffix("AL", "alex"), Some("ex".into()));
        assert_eq!(completion_ghost_suffix("", "alex"), None);
        assert_eq!(completion_ghost_suffix("alex", "alex"), None);
        assert_eq!(completion_ghost_suffix("bob", "alex"), None);
    }

    #[test]
    fn grouped_key_strips_non_alnum_and_groups_by_four() {
        assert_eq!(format_grouped_key("ab12 cd34!ef56"), "AB12-CD34-EF56");
        assert_eq!(format_grouped_key("a"), "A");
        assert_eq!(format_grouped_key(""), "");
    }
}
