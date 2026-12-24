//! Right-aligned user prompt bubble wrapping a measured prose slot with hover/touch Copy, Edit, and Fork actions.
//!
//! # Goals & Challenges
//!
//! User prompts in a thread transcript need to stand apart visually from
//! assistant replies without looking like heavy chat-app boxes, and they must
//! embed Lockbook's live `MdEdit` prose renderer directly without width
//! bisection loops. Hover action buttons (`Copy`, `Edit`, `Fork`) also must
//! stay quiet at rest while remaining easy to reach without flickering closed
//! as the pointer moves off the bubble.
//!
//! # Alternatives Considered
//!
//! Having the bubble shape plain text itself forces thread hosts to abandon
//! live selection and markdown rendering inside user prompts, while laying out
//! buttons inline inside the bubble steals horizontal space from short prompts.
//!
//! Accepting a pre-measured `content_size: Vec2` slot (plugging straight into
//! `MdEdit::measure`) and tucking a `Presence`-faded ghost action rail directly
//! underneath the right-aligned tonal plate keeps prose crisp and hover
//! interaction rock-steady.
//!
//! # Approach
//!
//! Place a right-aligned borderless tonal surface plate (`Radii::SURFACE`,
//! `neutral.fill` on `Canvas`, upgrading to a crisp `1pt` border under High
//! Contrast) with concentric `16×12pt` padding sized around `content_size`.
//! Optional sender and timestamp captions sit cleanly above/below the bubble.
//! A unified hover zone spanning both the bubble and its bottom-right action
//! rail drives a `PresenceStyle::FADE` reveal for compact ghost `Copy`, `Edit`,
//! and `Fork` buttons (always visible when `touch_reveal` is true).
//!
//! # Implementation
//!
//! Strict 3-phase `handle_input` -> `layout` -> `paint` / `paint_with_slot`
//! exposes `layout.content_rect` for direct host prose rendering and sleeps
//! with `valid_until = None` when hover transitions settle.
//!
//! ```ignore
//! let props = message_bubble::Props::new(measured_size).timestamp("9:14 AM");
//! let out = message_bubble::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = message_bubble::layout(&props, origin, col_w, m);
//! message_bubble::paint_with_slot(&state, &props, &lay, cs, p, |rect, p| paint_md(rect, p));
//! ```

use egui::{Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::core::{
    FrameEffects, FrameInput, MeasureCtx, PaintCtx, Presence, PresenceStyle, Size as BoxSize,
};
use crate::phosphor;
use crate::primitives::button::{self, Variant};
use crate::tokens::{
    ColorSystem, Contrast, Ink, Radii, ShapedText, Space, TextRole, Weight, shape_role,
};

const BUBBLE_PAD_X: f32 = Space::S16.pts();
const BUBBLE_PAD_Y: f32 = Space::S12.pts();
const RAIL_GAP_Y: f32 = Space::S4.pts();
const RAIL_BTN_GAP: f32 = Space::Micro.pts();
const MIN_BUBBLE_W: f32 = 64.0;
const DEFAULT_MAX_BUBBLE_W: f32 = 560.0;

/// Declarative configuration for a user prompt bubble (`message_bubble::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    /// Pre-measured inner prose size (for example from `MdEdit::measure`).
    pub content_size: Vec2,
    /// Optional sender label displayed subtly above the right-aligned bubble.
    pub sender: Option<&'a str>,
    /// Optional timestamp or status caption (e.g. `"9:14 AM"`, `"Edited"`).
    pub timestamp: Option<&'a str>,
    /// Optional fallback text painted when the caller uses [`paint`] without a
    /// custom prose slot callback.
    pub preview_text: Option<&'a str>,
    pub show_copy: bool,
    pub show_edit: bool,
    pub show_fork: bool,
    /// Keep the action rail visible without pointer hover (touch / selected turn).
    pub touch_reveal: bool,
    /// Optional override for the maximum bubble plate width.
    pub max_bubble_width: Option<f32>,
}

impl<'a> Props<'a> {
    pub const fn new(content_size: Vec2) -> Self {
        Self {
            content_size,
            sender: None,
            timestamp: None,
            preview_text: None,
            show_copy: true,
            show_edit: true,
            show_fork: true,
            touch_reveal: false,
            max_bubble_width: None,
        }
    }

    pub const fn sender(mut self, sender: &'a str) -> Self {
        self.sender = Some(sender);
        self
    }

    pub const fn timestamp(mut self, timestamp: &'a str) -> Self {
        self.timestamp = Some(timestamp);
        self
    }

    pub const fn preview_text(mut self, text: &'a str) -> Self {
        self.preview_text = Some(text);
        self
    }

    pub const fn actions(mut self, copy: bool, edit: bool, fork: bool) -> Self {
        self.show_copy = copy;
        self.show_edit = edit;
        self.show_fork = fork;
        self
    }

    pub const fn touch_reveal(mut self, reveal: bool) -> Self {
        self.touch_reveal = reveal;
        self
    }

    pub const fn max_bubble_width(mut self, max_w: f32) -> Self {
        self.max_bubble_width = Some(max_w);
        self
    }

    pub const fn has_any_action(&self) -> bool {
        self.show_copy || self.show_edit || self.show_fork
    }
}

/// Persistent hover and action button state across frames.
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub hovered: bool,
    pub rail_presence: Presence,
    pub copy_btn: button::State,
    pub edit_btn: button::State,
    pub fork_btn: button::State,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub const fn new() -> Self {
        Self {
            hovered: false,
            rail_presence: Presence::new(false, PresenceStyle::FADE),
            copy_btn: button::State::new(),
            edit_btn: button::State::new(),
            fork_btn: button::State::new(),
        }
    }
}

/// Per-frame events emitted by [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub copy_clicked: bool,
    pub edit_clicked: bool,
    pub fork_clicked: bool,
    pub hovered: bool,
    pub effects: FrameEffects,
}

/// Placed geometry produced by [`layout`] for Phase 3 paint and hit-testing.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub bubble_rect: Rect,
    pub content_rect: Rect,
    pub hover_rect: Rect,
    pub rail_rect: Rect,
    pub sender: Option<(ShapedText, Pos2)>,
    pub timestamp: Option<(ShapedText, Pos2)>,
    pub preview: Option<(ShapedText, Pos2)>,
    pub copy_btn: Option<button::Layout>,
    pub edit_btn: Option<button::Layout>,
    pub fork_btn: Option<button::Layout>,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }
}

fn copy_props() -> button::Props<'static> {
    button::Props::icon_only(Variant::Ghost, phosphor::COPY)
        .compact()
        .copy_feedback(true)
}

fn edit_props() -> button::Props<'static> {
    button::Props::icon_only(Variant::Ghost, phosphor::PENCIL).compact()
}

fn fork_props() -> button::Props<'static> {
    button::Props::icon_only(Variant::Ghost, phosphor::GIT_BRANCH).compact()
}

/// **Phase 1 — Input (`&mut State`)**.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    let mut out = Output::default();

    let prev_hovered = state.hovered;
    state.hovered = layout
        .zip(input.pointer.pos)
        .is_some_and(|(l, pt)| l.hover_rect.contains(pt));
    out.hovered = state.hovered;
    if state.hovered != prev_hovered {
        out.effects.request_repaint();
    }

    let rail_open = props.has_any_action() && (state.hovered || props.touch_reveal);
    let was_open = state.rail_presence.is_open();
    state.rail_presence.set_open(rail_open, input.time);
    if rail_open != was_open {
        out.effects.request_repaint();
    }

    let btn_input = if rail_open {
        input.clone()
    } else {
        input.occlude_pointer()
    };

    if props.show_copy {
        let r = button::handle_input(
            &mut state.copy_btn,
            &copy_props(),
            layout.and_then(|l| l.copy_btn.as_ref()),
            &btn_input,
        );
        out.effects.merge(r.effects);
        out.copy_clicked = r.clicked;
    }
    if props.show_edit {
        let r = button::handle_input(
            &mut state.edit_btn,
            &edit_props(),
            layout.and_then(|l| l.edit_btn.as_ref()),
            &btn_input,
        );
        out.effects.merge(r.effects);
        out.edit_clicked = r.clicked;
    }
    if props.show_fork {
        let r = button::handle_input(
            &mut state.fork_btn,
            &fork_props(),
            layout.and_then(|l| l.fork_btn.as_ref()),
            &btn_input,
        );
        out.effects.merge(r.effects);
        out.fork_clicked = r.clicked;
    }

    out
}

/// **Phase 2 — Measure & Layout (`&Props`, pure)**.
pub fn layout(props: &Props<'_>, origin: Pos2, column_width: f32, m: &MeasureCtx<'_>) -> Layout {
    let col_w = column_width.max(120.0);
    let right_edge = origin.x + col_w;
    let max_bubble_w = props
        .max_bubble_width
        .unwrap_or_else(|| (col_w * 0.84).min(DEFAULT_MAX_BUBBLE_W))
        .clamp(MIN_BUBBLE_W, col_w);

    let mut y = origin.y;

    // Optional sender caption above the right-aligned bubble.
    let sender = props.sender.filter(|s| !s.is_empty()).map(|s| {
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), s, max_bubble_w, 1);
        let pos = pos2((right_edge - sh.width()).max(origin.x), y);
        y += sh.height() + Space::S4.pts();
        (sh, pos)
    });

    // Optional fallback preview text if the caller passes `preview_text` with zero content_size.
    let max_inner_w = (max_bubble_w - BUBBLE_PAD_X * 2.0).max(24.0);
    let preview_shaped = props.preview_text.map(|txt| {
        shape_role(m, TextRole::Body, Some(Weight::Regular), txt, max_inner_w, 16)
    });

    let raw_content_w = if props.content_size.x > 0.5 {
        props.content_size.x
    } else {
        preview_shaped.as_ref().map_or(24.0, |s| s.width())
    };
    let raw_content_h = if props.content_size.y > 0.5 {
        props.content_size.y
    } else {
        preview_shaped.as_ref().map_or(TextRole::Body.line_height(), |s| s.height())
    };

    let inner_w = raw_content_w.clamp(24.0, max_inner_w);
    let inner_h = raw_content_h.max(TextRole::Body.line_height());
    let bubble_w = (inner_w + BUBBLE_PAD_X * 2.0).clamp(MIN_BUBBLE_W, max_bubble_w);
    let bubble_h = inner_h + BUBBLE_PAD_Y * 2.0;

    let bubble_left = (right_edge - bubble_w).max(origin.x);
    let bubble_rect = Rect::from_min_size(pos2(bubble_left, y), vec2(bubble_w, bubble_h));
    let content_rect = Rect::from_min_size(
        pos2(bubble_rect.left() + BUBBLE_PAD_X, bubble_rect.top() + BUBBLE_PAD_Y),
        vec2(inner_w, inner_h),
    );
    let preview = preview_shaped.map(|sh| (sh, content_rect.min));
    y = bubble_rect.bottom();

    // Bottom-right metadata + hover action rail (right-to-left: Fork, Edit, Copy).
    let rail_top = y + RAIL_GAP_Y;
    let btn_h = button::Size::Compact.height();
    let mut rx = right_edge;

    let fork_btn = props.show_fork.then(|| {
        let bm = button::measure(&fork_props(), m);
        let w = bm.rect.width();
        rx -= w;
        let lay = bm.at(pos2(rx, rail_top));
        rx -= RAIL_BTN_GAP;
        lay
    });
    let edit_btn = props.show_edit.then(|| {
        let bm = button::measure(&edit_props(), m);
        let w = bm.rect.width();
        rx -= w;
        let lay = bm.at(pos2(rx, rail_top));
        rx -= RAIL_BTN_GAP;
        lay
    });
    let copy_btn = props.show_copy.then(|| {
        let bm = button::measure(&copy_props(), m);
        let w = bm.rect.width();
        rx -= w;
        let lay = bm.at(pos2(rx, rail_top));
        rx -= RAIL_BTN_GAP;
        lay
    });

    let has_rail = props.has_any_action();
    let rail_left = if has_rail { rx + RAIL_BTN_GAP } else { right_edge };
    let rail_h = if has_rail { btn_h } else { 0.0 };
    let rail_rect = Rect::from_min_max(pos2(rail_left, rail_top), pos2(right_edge, rail_top + rail_h));

    let timestamp = props.timestamp.filter(|t| !t.is_empty()).map(|t| {
        let max_tw = (rail_left - origin.x - Space::S8.pts()).max(40.0);
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), t, max_tw, 1);
        let tx = if has_rail {
            (rail_left - Space::S8.pts() - sh.width()).max(origin.x)
        } else {
            (right_edge - sh.width()).max(origin.x)
        };
        let cy = if has_rail { rail_top + btn_h * 0.5 } else { rail_top + sh.height() * 0.5 };
        let ty = sh.metrics.box_top_for_optical_center(cy);
        (sh, pos2(tx, ty))
    });

    let footer_bottom = if has_rail {
        rail_rect.bottom()
    } else if let Some((sh, pos)) = &timestamp {
        pos.y + sh.height()
    } else {
        bubble_rect.bottom()
    };

    let hover_rect = bubble_rect.union(rail_rect);
    let rect = Rect::from_min_max(origin, pos2(right_edge, footer_bottom));

    Layout {
        rect,
        bubble_rect,
        content_rect,
        hover_rect,
        rail_rect,
        sender,
        timestamp,
        preview,
        copy_btn,
        edit_btn,
        fork_btn,
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** with a caller-owned
/// prose slot closure (`|content_rect, p|`) so `MdEdit` paints directly inside
/// the bubble.
pub fn paint_with_slot(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
    paint_slot: impl FnOnce(Rect, &mut PaintCtx<'_>),
) {
    if let Some((sh, pos)) = &layout.sender {
        sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
    }

    // Borderless tonal surface plate in Standard; crisp 1pt outline in High Contrast.
    let radius = Radii::SURFACE;
    p.rect_filled(layout.bubble_rect, radius, cs.neutral.fill);
    if cs.contrast == Contrast::High {
        p.rect_stroke(
            layout.bubble_rect,
            radius,
            Stroke::new(1.0, cs.neutral.border),
            StrokeKind::Inside,
        );
    }

    paint_slot(layout.content_rect, p);

    if let Some((sh, pos)) = &layout.timestamp {
        sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
    }

    if props.has_any_action() {
        p.with_presence(&state.rail_presence, |p| {
            if let Some(bl) = &layout.copy_btn {
                button::paint(&state.copy_btn, &copy_props(), bl, cs, p);
            }
            if let Some(bl) = &layout.edit_btn {
                button::paint(&state.edit_btn, &edit_props(), bl, cs, p);
            }
            if let Some(bl) = &layout.fork_btn {
                button::paint(&state.fork_btn, &fork_props(), bl, cs, p);
            }
        });
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** rendering
/// `props.preview_text` (when provided) inside `layout.content_rect`.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    paint_with_slot(state, props, layout, cs, p, |_, p| {
        if let Some((sh, pos)) = &layout.preview {
            sh.paint_at(p, *pos, Ink::Primary.resolve(cs));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn bubble_right_aligns_measured_prose_and_reveals_actions_on_hover() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::new(vec2(220.0, 44.0)).sender("You").timestamp("9:14 AM");
        let lay = layout(&props, pos2(20.0, 10.0), 500.0, &m);

        // Right-aligned to column right edge (520.0).
        assert!((lay.bubble_rect.right() - 520.0).abs() < 0.5);
        assert_eq!(lay.content_rect.width(), 220.0);
        assert_eq!(lay.content_rect.height(), 44.0);
        assert!(lay.copy_btn.is_some());
        assert!(lay.edit_btn.is_some());
        assert!(lay.fork_btn.is_some());

        let mut st = State::new();
        assert!(!st.rail_presence.is_open());

        // Hover over bubble opens action rail.
        let hov = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0))
            .with_pointer(lay.bubble_rect.center());
        let o1 = handle_input(&mut st, &props, Some(&lay), &hov);
        assert!(o1.hovered);
        assert!(st.rail_presence.is_open());

        // Moving to Edit button stays inside hover_rect and registers click cleanly.
        let edit_c = lay.edit_btn.as_ref().unwrap().rect.center();
        let down = FrameInput::idle(1.05, 0.016, vec2(800.0, 600.0))
            .with_primary_down(edit_c, true);
        let _ = handle_input(&mut st, &props, Some(&lay), &down);
        let up = FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0))
            .with_primary_release(edit_c);
        let o2 = handle_input(&mut st, &props, Some(&lay), &up);
        assert!(o2.edit_clicked);
        assert!(!o2.copy_clicked);
        assert!(!o2.fork_clicked);

        // Leaving hover_rect closes the rail.
        let away = FrameInput::idle(1.2, 0.016, vec2(800.0, 600.0))
            .with_pointer(pos2(5.0, 5.0));
        let o3 = handle_input(&mut st, &props, Some(&lay), &away);
        assert!(!o3.hovered);
        assert!(!st.rail_presence.is_open());
    }

    #[test]
    fn touch_reveal_keeps_action_rail_interactive_without_hover() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::new(vec2(180.0, 24.0)).touch_reveal(true);
        let lay = layout(&props, pos2(0.0, 0.0), 400.0, &m);
        let mut st = State::new();

        let idle = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0));
        handle_input(&mut st, &props, Some(&lay), &idle);
        assert!(st.rail_presence.is_open());

        let fork_c = lay.fork_btn.as_ref().unwrap().rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.05, 0.016, vec2(800.0, 600.0)).with_primary_down(fork_c, true),
        );
        let out = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0)).with_primary_release(fork_c),
        );
        assert!(out.fork_clicked);
    }
}
