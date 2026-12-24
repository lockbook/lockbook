//! 1:1 wheel/trackpad scroller with open-edge fade masks, OnHover bar, and scroll_into_view.
//!
//! # Goals & Challenges
//!
//! Lists, menus, sidebars, and inspector panels must scroll 1:1 with macOS
//! trackpads without stealing space for permanent scroll gutters, while still
//! signaling when more content sits above or below and never letting
//! scrolled-off rows receive phantom clicks.
//!
//! # Approach
//!
//! Clip children to the viewport rect while masking pointer input outside it via
//! child_input. Open edges blend smoothly into the enclosing SurfaceGround with
//! soft 16pt vertical fade masks whenever content extends past the top or bottom
//! edge. A 6pt floating pill scrollbar fades in on hover or scroll via a
//! closed-form spring, supports direct thumb dragging and track jump-scroll, and
//! exposes scroll_into_view for keyboard roving lists.
//!
//! # Implementation
//!
//! handle_input updates offset, thumb drag, and scrollbar spring opacity; layout
//! computes clipped viewport and thumb geometry; paint_clipped draws scrolled
//! children and paint_chrome overlays edge fades and scrollbar chrome.
//!
//! ```ignore
//! let props = scroll::Props::new(viewport.height(), content_h);
//! let out = scroll::handle_input(&mut sc, &props, lay.as_ref(), input);
//! scroll::paint_clipped(&lay, p, |p| paint_rows(p));
//! scroll::paint_chrome(&sc, &props, &lay, SurfaceGround::Canvas, cs, p);
//! ```

use egui::{Color32, CursorIcon, Mesh, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

use crate::core::{AnimChannel, FrameEffects, FrameInput, MotionToken, PaintCtx};
use crate::tokens::{ColorSystem, Contrast, Space, SurfaceGround, lerp_color};

/// Floating scrollbar thumb width in logical points.
pub const BAR_WIDTH: f32 = 6.0;
/// Inset between the floating scrollbar and the viewport edge.
pub const BAR_INSET: f32 = 2.0;
/// Extra horizontal hit slop on each side of the floating scrollbar thumb.
pub const BAR_HIT_SLOP_X: f32 = 4.0;
/// Minimum vertical thumb length in logical points.
pub const MIN_THUMB_HEIGHT: f32 = Space::S24.pts();
/// Depth of the top/bottom open-edge fade mask in logical points.
pub const EDGE_FADE_HEIGHT: f32 = Space::S16.pts();

/// Declarative configuration for a vertical scroll viewport (`scroll::Props`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Props {
    pub viewport_height: f32,
    pub content_height: f32,
    pub fade_edges: bool,
    pub show_bar_on_hover: bool,
}

impl Props {
    pub const fn new(viewport_height: f32, content_height: f32) -> Self {
        Self {
            viewport_height,
            content_height,
            fade_edges: true,
            show_bar_on_hover: true,
        }
    }

    pub const fn fade_edges(mut self, enabled: bool) -> Self {
        self.fade_edges = enabled;
        self
    }

    pub const fn show_bar_on_hover(mut self, enabled: bool) -> Self {
        self.show_bar_on_hover = enabled;
        self
    }
}

/// Retained scroll container state — mutated ONLY during Phase 1 ([`handle_input`])
/// or explicit scroll helpers ([`State::clamp`], [`State::scroll_into_view`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub offset: f32,
    pub hovered: bool,
    pub dragging_thumb: bool,
    pub drag_start_y: f32,
    pub drag_start_offset: f32,
    pub bar_opacity: AnimChannel,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub const fn new() -> Self {
        Self {
            offset: 0.0,
            hovered: false,
            dragging_thumb: false,
            drag_start_y: 0.0,
            drag_start_offset: 0.0,
            bar_opacity: AnimChannel::settled(0.0),
        }
    }

    /// Maximum valid vertical scroll offset for `viewport_h` and `content_h`.
    #[inline]
    pub fn max_offset(viewport_h: f32, content_h: f32) -> f32 {
        (content_h - viewport_h).max(0.0)
    }

    /// True when content overflows the viewport vertically.
    #[inline]
    pub fn is_scrollable(viewport_h: f32, content_h: f32) -> bool {
        Self::max_offset(viewport_h, content_h) > 0.5
    }

    /// Clamp [`Self::offset`] into `0.0..=max_offset(viewport_h, content_h)` and
    /// return the clamped offset.
    #[inline]
    pub fn clamp(&mut self, viewport_h: f32, content_h: f32) -> f32 {
        let max = Self::max_offset(viewport_h, content_h);
        if !self.offset.is_finite() {
            self.offset = 0.0;
        }
        self.offset = self.offset.clamp(0.0, max);
        self.offset
    }

    /// Adjust [`Self::offset`] by the minimum amount required so the vertical
    /// span `[item_top, item_bottom]` (in content-local coordinates) is fully
    /// visible inside `viewport_h`. Returns `true` if `offset` changed.
    pub fn scroll_into_view(
        &mut self,
        item_top: f32,
        item_bottom: f32,
        viewport_h: f32,
        content_h: f32,
    ) -> bool {
        let prev = self.clamp(viewport_h, content_h);
        let top = item_top.min(item_bottom);
        let bottom = item_top.max(item_bottom);

        if top < self.offset {
            self.offset = top;
        } else if bottom > self.offset + viewport_h {
            self.offset = bottom - viewport_h;
        }

        let next = self.clamp(viewport_h, content_h);
        (next - prev).abs() > 1e-4
    }

    /// True when scrolled away from the top edge.
    #[inline]
    pub fn can_scroll_up(&self) -> bool {
        self.offset > 0.5
    }

    /// True when more content exists below the viewport bottom edge.
    #[inline]
    pub fn can_scroll_down(&self, viewport_h: f32, content_h: f32) -> bool {
        self.offset + 0.5 < Self::max_offset(viewport_h, content_h)
    }
}

/// Output emitted by [`handle_input`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Output {
    pub scrolled: bool,
    pub offset: f32,
    pub consumed_pointer: bool,
    pub effects: FrameEffects,
}

/// Placed geometry for one vertical scroll viewport produced by [`layout`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub viewport: Rect,
    pub content_rect: Rect,
    pub track_rect: Option<Rect>,
    pub thumb_rect: Option<Rect>,
    pub offset: f32,
    pub max_offset: f32,
}

impl Layout {
    /// Mask pointer input outside [`Self::viewport`] so scrolled-off rows never
    /// receive hover or click events through headers/footers.
    #[inline]
    pub fn child_input(&self, input: &FrameInput) -> FrameInput {
        input.occlude_outside(self.viewport)
    }

    /// Convert a screen-space pointer position into content-local coordinates.
    #[inline]
    pub fn to_content_pos(&self, screen_pos: egui::Pos2) -> egui::Pos2 {
        pos2(screen_pos.x, screen_pos.y + self.offset)
    }
}

fn bar_hit_rect(r: Rect) -> Rect {
    Rect::from_min_max(
        pos2(r.left() - BAR_HIT_SLOP_X, r.top()),
        pos2(r.right() + BAR_INSET, r.bottom()),
    )
}

/// **Phase 1 — Input (`&mut State`)**.
///
/// Handles 1:1 wheel/trackpad scrolling inside `layout.viewport`, scrollbar
/// thumb drag / track jump, hover tracking for OnHover scrollbar opacity, and
/// offset clamping.
pub fn handle_input(
    state: &mut State,
    props: &Props,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    let mut effects = FrameEffects::default();
    let viewport_h = layout.map_or(props.viewport_height, |l| l.viewport.height());
    let max_offset = State::max_offset(viewport_h, props.content_height);
    let prev_offset = state.offset;
    state.clamp(viewport_h, props.content_height);

    let over_viewport = layout
        .zip(input.pointer.pos)
        .is_some_and(|(l, p)| l.viewport.contains(p));
    let prev_hovered = state.hovered;
    state.hovered = over_viewport;

    let mut consumed_pointer = false;
    let prev_dragging = state.dragging_thumb;

    if max_offset <= 0.5 {
        state.dragging_thumb = false;
    } else if state.dragging_thumb {
        if !input.pointer.primary_down || input.pointer.primary_released {
            state.dragging_thumb = false;
        } else if let (Some(pos), Some(l)) = (input.pointer.pos, layout) {
            if let (Some(track), Some(thumb)) = (l.track_rect, l.thumb_rect) {
                let travel = (track.height() - thumb.height()).max(1.0);
                let dy = pos.y - state.drag_start_y;
                state.offset =
                    (state.drag_start_offset + (dy / travel) * max_offset).clamp(0.0, max_offset);
            }
            consumed_pointer = true;
            effects.set_cursor(CursorIcon::Grabbing);
        }
    } else if let (Some(pos), Some(l)) = (input.pointer.pos, layout) {
        if let (Some(track), Some(thumb)) = (l.track_rect, l.thumb_rect) {
            let over_thumb = bar_hit_rect(thumb).contains(pos);
            let over_track = bar_hit_rect(track).contains(pos);
            if over_thumb {
                effects.set_cursor(CursorIcon::Grab);
            }
            if input.pointer.primary_pressed && over_thumb {
                state.dragging_thumb = true;
                state.drag_start_y = pos.y;
                state.drag_start_offset = state.offset;
                consumed_pointer = true;
                effects.set_cursor(CursorIcon::Grabbing);
            } else if input.pointer.primary_pressed && over_track {
                // Jump-scroll so the thumb centers on the click position and grab it.
                let travel = (track.height() - thumb.height()).max(1.0);
                let target_thumb_top = (pos.y - thumb.height() * 0.5)
                    .clamp(track.top(), track.bottom() - thumb.height());
                let frac = ((target_thumb_top - track.top()) / travel).clamp(0.0, 1.0);
                state.offset = (frac * max_offset).clamp(0.0, max_offset);
                state.dragging_thumb = true;
                state.drag_start_y = pos.y;
                state.drag_start_offset = state.offset;
                consumed_pointer = true;
                effects.set_cursor(CursorIcon::Grabbing);
            }
        }
    }

    // 1:1 vertical wheel/trackpad scrolling inside the viewport.
    if over_viewport && max_offset > 0.5 && input.pointer.wheel_delta.y.abs() > 1e-4 {
        state.offset = (state.offset - input.pointer.wheel_delta.y).clamp(0.0, max_offset);
    }

    let scrolled = (state.offset - prev_offset).abs() > 1e-4;

    // Update OnHover scrollbar visibility rule (closed-form spring).
    let bar_target = if max_offset <= 0.5 {
        0.0
    } else if !props.show_bar_on_hover || state.hovered || state.dragging_thumb || scrolled {
        1.0
    } else {
        0.0
    };
    let prev_target = state.bar_opacity.target();
    let tok = if bar_target > prev_target { MotionToken::Quick } else { MotionToken::Smooth };
    state.bar_opacity.set_target(bar_target, input.time, tok);

    if scrolled
        || state.hovered != prev_hovered
        || state.dragging_thumb != prev_dragging
        || (bar_target - prev_target).abs() > 1e-4
    {
        effects.request_repaint();
    }

    Output { scrolled, offset: state.offset, consumed_pointer, effects }
}

/// **Phase 2 — Layout (`&State`, `&Props`, pure)**.
///
/// Computes the clipped viewport, scrolled content rect, and floating scrollbar
/// track/thumb rects without mutating state.
pub fn layout(state: &State, props: &Props, viewport: Rect) -> Layout {
    let vp_h = viewport.height().max(0.0);
    let content_h = props.content_height.max(vp_h);
    let max_offset = State::max_offset(vp_h, content_h);
    let offset = if state.offset.is_finite() { state.offset.clamp(0.0, max_offset) } else { 0.0 };

    let content_rect = Rect::from_min_size(
        pos2(viewport.left(), viewport.top() - offset),
        vec2(viewport.width(), content_h),
    );

    let (track_rect, thumb_rect) = if max_offset > 0.5 && vp_h > BAR_INSET * 2.0 + 4.0 {
        let track = Rect::from_min_max(
            pos2(viewport.right() - BAR_INSET - BAR_WIDTH, viewport.top() + BAR_INSET),
            pos2(viewport.right() - BAR_INSET, viewport.bottom() - BAR_INSET),
        );
        let track_h = track.height();
        let thumb_h = ((vp_h / content_h.max(1.0)) * track_h)
            .clamp(MIN_THUMB_HEIGHT.min(track_h), track_h);
        let frac = if max_offset > 0.0 { offset / max_offset } else { 0.0 };
        let travel = (track_h - thumb_h).max(0.0);
        let thumb_y = track.top() + frac * travel;
        let thumb = Rect::from_min_size(pos2(track.left(), thumb_y), vec2(BAR_WIDTH, thumb_h));
        (Some(track), Some(thumb))
    } else {
        (None, None)
    };

    Layout { viewport, content_rect, track_rect, thumb_rect, offset, max_offset }
}

/// **Phase 3a — Paint clipped & scrolled children (`&Layout`, pure)**.
///
/// Clips to `layout.viewport` and translates child draw primitives upward by
/// `layout.offset`.
pub fn paint_clipped(
    layout: &Layout,
    p: &mut PaintCtx<'_>,
    content: impl FnOnce(&mut PaintCtx<'_>),
) {
    p.with_clip(layout.viewport, |p| {
        p.with_offset(vec2(0.0, -layout.offset), content);
    });
}

/// **Phase 3b — Paint scroll chrome (`&State`, `&Props`, `&Layout`, pure)**.
///
/// Draws top/bottom open-edge fade masks (blending into `ground.fill(cs)`) when
/// scrolled away from the edges (`props.fade_edges`), plus the rounded floating
/// vertical scrollbar track and thumb.
pub fn paint_chrome(
    state: &State,
    props: &Props,
    layout: &Layout,
    ground: SurfaceGround,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    if props.fade_edges && layout.max_offset > 0.5 {
        let bg = ground.fill(cs);
        let fade_h = EDGE_FADE_HEIGHT.min(layout.viewport.height() * 0.35);
        if fade_h > 1.0 {
            if layout.offset > 0.5 {
                let strength = (layout.offset / EDGE_FADE_HEIGHT).clamp(0.0, 1.0);
                let top_rect = Rect::from_min_size(
                    layout.viewport.min,
                    vec2(layout.viewport.width(), fade_h),
                );
                paint_vertical_fade(p, top_rect, bg.gamma_multiply(strength), Color32::TRANSPARENT);
            }
            let remaining = layout.max_offset - layout.offset;
            if remaining > 0.5 {
                let strength = (remaining / EDGE_FADE_HEIGHT).clamp(0.0, 1.0);
                let bot_rect = Rect::from_min_size(
                    pos2(layout.viewport.left(), layout.viewport.bottom() - fade_h),
                    vec2(layout.viewport.width(), fade_h),
                );
                paint_vertical_fade(p, bot_rect, Color32::TRANSPARENT, bg.gamma_multiply(strength));
            }
        }
    }

    let bar_alpha = p.sample(&state.bar_opacity);
    if bar_alpha <= 0.005 {
        return;
    }

    let (Some(track), Some(thumb)) = (layout.track_rect, layout.thumb_rect) else {
        return;
    };

    let hc = cs.contrast == Contrast::High;
    let radius = BAR_WIDTH * 0.5;

    if state.dragging_thumb || hc {
        let track_col = if hc {
            cs.neutral.fill.gamma_multiply(0.65 * bar_alpha)
        } else {
            cs.neutral.border_subtle.gamma_multiply(0.35 * bar_alpha)
        };
        p.rect_filled(track, radius, track_col);
    }

    let base_thumb = if hc {
        lerp_color(cs.neutral.text_muted, cs.neutral.text_primary, if state.dragging_thumb { 1.0 } else { 0.0 })
    } else {
        lerp_color(
            cs.neutral.border_strong,
            cs.neutral.text_muted,
            if state.dragging_thumb { 1.0 } else { 0.0 },
        )
    };
    let thumb_alpha = if hc {
        0.92 * bar_alpha
    } else if state.dragging_thumb {
        0.90 * bar_alpha
    } else {
        0.68 * bar_alpha
    };
    p.rect_filled(thumb, radius, base_thumb.gamma_multiply(thumb_alpha));
    if hc {
        p.rect_stroke(
            thumb,
            radius,
            Stroke::new(1.0, cs.neutral.text_secondary.gamma_multiply(bar_alpha)),
            StrokeKind::Inside,
        );
    }
}

fn paint_vertical_fade(p: &mut PaintCtx<'_>, rect: Rect, top: Color32, bottom: Color32) {
    if p.opacity() <= 0.001 {
        return;
    }
    let top = p.apply_opacity(top);
    let bottom = p.apply_opacity(bottom);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    p.add_shape(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use egui::Vec2;

    use super::*;

    #[test]
    fn wheel_clamps_to_zero_and_max_offset() {
        let props = Props::new(100.0, 340.0);
        let vp = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 100.0));
        let mut st = State::new();
        let lay = layout(&st, &props, vp);
        assert_eq!(State::max_offset(100.0, 340.0), 240.0);

        // Scroll down (negative wheel_delta.y increases offset 1:1).
        let in_down = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, -75.0));
        let out1 = handle_input(&mut st, &props, Some(&lay), &in_down);
        assert!(out1.scrolled);
        assert_eq!(st.offset, 75.0);
        assert_eq!(out1.offset, 75.0);

        // Overshoot past bottom clamps at 240.0.
        let lay2 = layout(&st, &props, vp);
        let in_more = FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, -500.0));
        let out2 = handle_input(&mut st, &props, Some(&lay2), &in_more);
        assert!(out2.scrolled);
        assert_eq!(st.offset, 240.0);

        // Overshoot past top clamps at 0.0.
        let lay3 = layout(&st, &props, vp);
        let in_up = FrameInput::idle(1.2, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, 900.0));
        let out3 = handle_input(&mut st, &props, Some(&lay3), &in_up);
        assert!(out3.scrolled);
        assert_eq!(st.offset, 0.0);

        // Wheel outside viewport is ignored.
        let lay4 = layout(&st, &props, vp);
        let outside = FrameInput::idle(1.3, 0.016, vec2(800.0, 600.0))
            .with_pointer(pos2(500.0, 500.0))
            .with_wheel(vec2(0.0, -40.0));
        let out4 = handle_input(&mut st, &props, Some(&lay4), &outside);
        assert!(!out4.scrolled);
        assert_eq!(st.offset, 0.0);
    }

    #[test]
    fn scroll_into_view_handles_above_below_and_already_visible() {
        let mut st = State::new();
        st.offset = 100.0;

        // Already visible inside [100, 200]: no-op.
        assert!(!st.scroll_into_view(120.0, 152.0, 100.0, 400.0));
        assert_eq!(st.offset, 100.0);

        // Item below viewport [220, 252]: scrolls down just enough so bottom aligns at 252.
        assert!(st.scroll_into_view(220.0, 252.0, 100.0, 400.0));
        assert_eq!(st.offset, 152.0);

        // Item above viewport [64, 96]: scrolls up just enough so top aligns at 64.
        assert!(st.scroll_into_view(64.0, 96.0, 100.0, 400.0));
        assert_eq!(st.offset, 64.0);

        // Item past content bottom still clamps at max_offset (300).
        assert!(st.scroll_into_view(380.0, 440.0, 100.0, 400.0));
        assert_eq!(st.offset, 300.0);
    }

    #[test]
    fn thumb_drag_moves_offset_and_reveals_on_hover_bar() {
        let props = Props::new(100.0, 500.0);
        let vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        let mut st = State::new();
        let lay = layout(&st, &props, vp);
        let thumb = lay.thumb_rect.expect("scrollable viewport has thumb");
        let track = lay.track_rect.expect("scrollable viewport has track");

        // Grab thumb center.
        let grab = FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(thumb.center(), true);
        let o1 = handle_input(&mut st, &props, Some(&lay), &grab);
        assert!(o1.consumed_pointer);
        assert!(st.dragging_thumb);
        assert_eq!(st.bar_opacity.target(), 1.0);

        // Drag halfway down available thumb travel.
        let travel = track.height() - thumb.height();
        let drag_pos = pos2(thumb.center().x, thumb.center().y + travel * 0.5);
        let drag = FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_down(drag_pos, false);
        let o2 = handle_input(&mut st, &props, Some(&lay), &drag);
        assert!(o2.scrolled);
        assert!((st.offset - 200.0).abs() < 1.0, "expected ~200, got {}", st.offset);

        // Release ends drag.
        let rel = FrameInput::idle(1.1, 0.016, Vec2::ZERO).with_primary_release(drag_pos);
        let _ = handle_input(&mut st, &props, Some(&lay), &rel);
        assert!(!st.dragging_thumb);
    }
}
