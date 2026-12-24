//! Bottom-following scroll viewport for chat transcripts and logs with single-frame settle, upward detent, and jump-to-bottom pill.
//!
//! # Goals & Challenges
//!
//! Streaming chat transcripts grow on almost every frame while an agent writes
//! prose or expands tool activity. Traditional scroll containers that chase the
//! new bottom offset one frame late produce visible vertical bounce, fight the
//! user when they try to scroll upward to read earlier turns, or jump away from
//! a turn the user just navigated to from a minimap.
//!
//! # Alternatives Considered
//!
//! Mutating scroll offset after layout or running a spring chase toward
//! `max_scroll` always lags one frame behind streaming height growth and breaks
//! the strict 3-phase split.
//!
//! Letting a single pixel of trackpad noise disengage bottom-following makes
//! users lose live tailing accidentally, while unconditionally pinning breaks
//! reading scrollback.
//!
//! Pinning deterministically inside `layout` when `following` is true and
//! gating disengagement behind a tunable upward detent gives zero-bounce live
//! tailing with effortless manual scrollback.
//!
//! # Approach
//!
//! Hold explicit bottom-following state (`scroll_y`, `following`, `detent_px`,
//! `pending_reveal`, and an embedded `scroll::State`). During Phase 2
//! (`layout`), `following == true` computes `effective_scroll_y = max_scroll`
//! directly from the current frame's `content_height + bottom_pad`, settling in
//! a single frame with zero bounce. Upward wheel or scrollbar drag past
//! `detent_px` disengages `following`; scrolling back within `detent_px` of the
//! bottom or clicking the floating borderless `paint_card` jump pill re-engages
//! it. Programmatic `reveal_y` targets disengage `following` and jump cleanly
//! on the same frame.
//!
//! # Implementation
//!
//! Composes `containers::scroll` for 1:1 trackpad wheel, scrollbar thumb drag,
//! edge fades, and clip/offset painting while overlaying a `Presence`-animated
//! floating jump-to-bottom pill (`phosphor::ARROW_DOWN`) that sleeps with
//! `valid_until = None` once settled.
//!
//! ```ignore
//! let props = sticky_viewport::Props::new(viewport, content_h).bottom_pad(24.0);
//! let out = sticky_viewport::handle_input(&mut state, &props, last_lay.as_ref(), input);
//! let lay = sticky_viewport::layout(&state, &props);
//! sticky_viewport::paint_clipped(&lay, p, |p| paint_transcript(p));
//! sticky_viewport::paint_chrome(&state, &props, &lay, SurfaceGround::Canvas, cs, p);
//! ```

use egui::{Pos2, Rect, pos2, vec2};

use crate::containers::scroll;
use crate::core::{FrameEffects, FrameInput, PaintCtx, Presence, PresenceStyle};
use crate::phosphor;
use crate::primitives::interact::Interact;
use crate::tokens::{
    ColorSystem, IconVariant, Ink, Radii, Space, SurfaceGround, lerp_color, paint_card,
    paint_icon_centered,
};

/// Default distance from the bottom edge (in logical points) used to disengage
/// and re-engage bottom-following.
pub const DEFAULT_DETENT_PX: f32 = 60.0;

/// Diameter of the floating "Jump to bottom" pill button in logical points.
pub const JUMP_PILL_SIZE: f32 = Space::S32.pts();

/// Bottom inset between the viewport bottom edge and the floating jump pill.
pub const JUMP_PILL_INSET_Y: f32 = Space::S12.pts();

/// Time window (seconds) over which small incremental upward trackpad gestures
/// accumulate toward breaking `detent_px`.
const UPWARD_PULL_RESET_SECS: f64 = 0.35;

/// Declarative configuration for a bottom-following scroll viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Props {
    pub viewport_rect: Rect,
    pub content_height: f32,
    pub bottom_pad: f32,
    pub show_jump_pill: bool,
    pub fade_edges: bool,
    pub show_bar_on_hover: bool,
}

impl Props {
    pub const fn new(viewport_rect: Rect, content_height: f32) -> Self {
        Self {
            viewport_rect,
            content_height,
            bottom_pad: 0.0,
            show_jump_pill: true,
            fade_edges: true,
            show_bar_on_hover: true,
        }
    }

    pub const fn bottom_pad(mut self, bottom_pad: f32) -> Self {
        self.bottom_pad = bottom_pad;
        self
    }

    pub const fn show_jump_pill(mut self, show: bool) -> Self {
        self.show_jump_pill = show;
        self
    }

    pub const fn fade_edges(mut self, enabled: bool) -> Self {
        self.fade_edges = enabled;
        self
    }

    pub const fn show_bar_on_hover(mut self, enabled: bool) -> Self {
        self.show_bar_on_hover = enabled;
        self
    }

    #[inline]
    pub fn total_content_height(&self) -> f32 {
        self.content_height.max(0.0) + self.bottom_pad.max(0.0)
    }

    #[inline]
    fn scroll_props(&self) -> scroll::Props {
        scroll::Props::new(self.viewport_rect.height().max(0.0), self.total_content_height())
            .fade_edges(self.fade_edges)
            .show_bar_on_hover(self.show_bar_on_hover)
    }
}

/// Retained state for a bottom-following scroll viewport.
///
/// Mutated only during Phase 1 ([`handle_input`]) or explicit caller commands
/// ([`State::follow_bottom`], [`State::reveal_y`]).
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub scroll_y: f32,
    pub following: bool,
    pub detent_px: f32,
    pub scroll_bar: scroll::State,
    pub pending_reveal: Option<f32>,
    pub jump_interact: Interact,
    pub jump_presence: Presence,
    upward_pull: f32,
    last_upward_time: f64,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub const fn new() -> Self {
        Self::with_detent(DEFAULT_DETENT_PX)
    }

    pub const fn with_detent(detent_px: f32) -> Self {
        Self {
            scroll_y: 0.0,
            following: true,
            detent_px,
            scroll_bar: scroll::State::new(),
            pending_reveal: None,
            jump_interact: Interact::new(),
            jump_presence: Presence::new(false, PresenceStyle::TOAST),
            upward_pull: 0.0,
            last_upward_time: -1.0,
        }
    }

    /// Maximum valid scroll offset for `(viewport_h, content_height, bottom_pad)`.
    #[inline]
    pub fn max_scroll(viewport_h: f32, content_height: f32, bottom_pad: f32) -> f32 {
        let total_h = content_height.max(0.0) + bottom_pad.max(0.0);
        scroll::State::max_offset(viewport_h.max(0.0), total_h)
    }

    /// Re-engage bottom-following deterministically (clears any pending reveal).
    pub fn follow_bottom(&mut self) {
        self.following = true;
        self.pending_reveal = None;
        self.upward_pull = 0.0;
    }

    /// Request a programmatic jump to content-local offset `y` (for example from
    /// a turn minimap click). Disengages bottom-following and applies on the
    /// same frame in [`layout`].
    pub fn reveal_y(&mut self, y: f32) {
        self.pending_reveal = Some(y.max(0.0));
        self.following = false;
        self.upward_pull = 0.0;
    }
}

/// Per-frame interaction output from [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub scrolled: bool,
    pub effective_scroll_y: f32,
    pub following: bool,
    pub jumped_to_bottom: bool,
    pub consumed_pointer: bool,
    pub effects: FrameEffects,
}

/// Pure geometry produced by [`layout`] for Phase 3 paint and next-frame input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub viewport: Rect,
    pub content_rect: Rect,
    pub scroll: scroll::Layout,
    pub effective_scroll_y: f32,
    pub max_scroll: f32,
    pub show_jump_pill: bool,
    pub jump_pill_rect: Option<Rect>,
}

impl Layout {
    /// Mask pointer input outside [`Self::viewport`] (and over the active jump
    /// pill) so children underneath never receive phantom clicks.
    #[inline]
    pub fn child_input(&self, input: &FrameInput) -> FrameInput {
        let masked = self.scroll.child_input(input);
        if self.show_jump_pill {
            if let (Some(pill), Some(pos)) = (self.jump_pill_rect, masked.pointer.pos) {
                if pill.contains(pos) {
                    return masked.occlude_pointer();
                }
            }
        }
        masked
    }

    /// Convert a screen-space pointer position into content-local coordinates.
    #[inline]
    pub fn to_content_pos(&self, screen_pos: Pos2) -> Pos2 {
        pos2(screen_pos.x, screen_pos.y + self.effective_scroll_y)
    }
}

/// **Phase 1 — Input (`&mut State`)**.
///
/// Processes jump-to-bottom pill clicks, programmatic `pending_reveal` commits,
/// 1:1 trackpad wheel / scrollbar thumb drag, and upward/downward detent
/// transitions.
pub fn handle_input(
    state: &mut State,
    props: &Props,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    let mut effects = FrameEffects::default();
    let vp_rect = layout.map_or(props.viewport_rect, |l| l.viewport);
    let max_scroll = State::max_scroll(vp_rect.height(), props.content_height, props.bottom_pad);
    let detent = state.detent_px.max(0.0);

    let mut scrolled = false;
    let mut jumped_to_bottom = false;
    let mut consumed_pointer = false;

    // 1. Commit any programmatic reveal_y request before processing pointer/wheel.
    if let Some(reveal) = state.pending_reveal.take() {
        let clamped = reveal.clamp(0.0, max_scroll);
        if (clamped - state.scroll_y).abs() > 1e-4 {
            scrolled = true;
        }
        state.scroll_y = clamped;
        state.scroll_bar.offset = clamped;
        state.following = false;
        state.upward_pull = 0.0;
        effects.request_repaint();
    } else if state.following {
        // Keep stored offset pinned to the live bottom before evaluating upward wheel.
        state.scroll_y = max_scroll;
        state.scroll_bar.offset = max_scroll;
    } else {
        state.scroll_y = state.scroll_y.clamp(0.0, max_scroll);
        state.scroll_bar.offset = state.scroll_y;
    }

    // 2. Floating "Jump to bottom" pill button (runs above scroll children).
    let active_pill_rect = layout
        .filter(|l| l.show_jump_pill)
        .and_then(|l| l.jump_pill_rect);
    let pill_step = state
        .jump_interact
        .handle_input(active_pill_rect, active_pill_rect.is_some(), false, input);
    effects.merge(pill_step.effects);
    if pill_step.hovered || pill_step.pressed || pill_step.clicked {
        consumed_pointer = true;
    }
    if pill_step.clicked {
        state.following = true;
        state.upward_pull = 0.0;
        if (max_scroll - state.scroll_y).abs() > 1e-4 {
            scrolled = true;
        }
        state.scroll_y = max_scroll;
        state.scroll_bar.offset = max_scroll;
        jumped_to_bottom = true;
        effects.request_repaint();
    }

    // 3. Delegate wheel & scrollbar thumb drag to `containers::scroll`.
    let scroll_input = if consumed_pointer {
        input.occlude_pointer()
    } else {
        input.clone()
    };
    let scroll_props = props.scroll_props();
    let was_following = state.following;
    let prev_offset = state.scroll_bar.offset;
    let over_viewport = scroll_input.pointer.pos.is_some_and(|p| vp_rect.contains(p));

    if !jumped_to_bottom {
        let sc_out = scroll::handle_input(
            &mut state.scroll_bar,
            &scroll_props,
            layout.map(|l| &l.scroll),
            &scroll_input,
        );
        effects.merge(sc_out.effects);
        consumed_pointer |= sc_out.consumed_pointer;

        if max_scroll <= 0.5 {
            state.scroll_y = 0.0;
            state.scroll_bar.offset = 0.0;
            state.upward_pull = 0.0;
        } else if was_following {
            let wheel_up = over_viewport && scroll_input.pointer.wheel_delta.y > 1e-4;
            let dragged_above = state.scroll_bar.dragging_thumb
                && (max_scroll - state.scroll_bar.offset) > detent;

            if dragged_above {
                state.following = false;
                state.scroll_y = state.scroll_bar.offset;
                state.upward_pull = 0.0;
                scrolled = true;
            } else if wheel_up && !state.scroll_bar.dragging_thumb {
                if state.last_upward_time >= 0.0
                    && (input.time - state.last_upward_time) > UPWARD_PULL_RESET_SECS
                {
                    state.upward_pull = 0.0;
                }
                state.last_upward_time = input.time;
                state.upward_pull += scroll_input.pointer.wheel_delta.y;

                if state.upward_pull > detent {
                    state.following = false;
                    let target = (max_scroll - state.upward_pull).clamp(0.0, max_scroll);
                    state.scroll_y = target;
                    state.scroll_bar.offset = target;
                    state.upward_pull = 0.0;
                    scrolled = true;
                    effects.request_repaint();
                } else {
                    // Stay pinned inside the upward detent so accidental trackpad brush
                    // never breaks live bottom-following.
                    state.scroll_y = max_scroll;
                    state.scroll_bar.offset = max_scroll;
                }
            } else {
                if scroll_input.pointer.wheel_delta.y < -1e-4 {
                    state.upward_pull = 0.0;
                }
                state.scroll_y = max_scroll;
                state.scroll_bar.offset = max_scroll;
            }
        } else {
            state.upward_pull = 0.0;
            let moved_down = state.scroll_bar.offset > prev_offset + 1e-4;
            let wheel_down_at_bottom = over_viewport
                && scroll_input.pointer.wheel_delta.y < -1e-4
                && (max_scroll - state.scroll_bar.offset) <= detent;

            if (moved_down || wheel_down_at_bottom)
                && (max_scroll - state.scroll_bar.offset) <= detent
            {
                state.following = true;
                state.scroll_y = max_scroll;
                state.scroll_bar.offset = max_scroll;
                scrolled = true;
                effects.request_repaint();
            } else {
                if (state.scroll_bar.offset - prev_offset).abs() > 1e-4 {
                    scrolled = true;
                }
                state.scroll_y = state.scroll_bar.offset;
            }
        }
    }

    // 4. Update jump-to-bottom pill presence (closed-form spring, zero-CPU when settled).
    let show_pill = props.show_jump_pill
        && !state.following
        && (max_scroll - state.scroll_y) > detent;
    let prev_pill_open = state.jump_presence.is_open();
    state.jump_presence.set_open(show_pill, input.time);
    if show_pill != prev_pill_open {
        effects.request_repaint();
    }

    Output {
        scrolled,
        effective_scroll_y: state.scroll_y,
        following: state.following,
        jumped_to_bottom,
        consumed_pointer,
        effects,
    }
}

/// **Phase 2 — Layout (`&State`, `&Props`, pure)**.
///
/// Computes `effective_scroll_y` deterministically on the SAME frame: when
/// `state.following` is true, pins immediately to `max_scroll` so streaming
/// content growth never bounces or lags by a frame.
pub fn layout(state: &State, props: &Props) -> Layout {
    let vp = props.viewport_rect;
    let max_scroll = State::max_scroll(vp.height(), props.content_height, props.bottom_pad);
    let detent = state.detent_px.max(0.0);

    let effective_scroll_y = if let Some(reveal) = state.pending_reveal {
        reveal.clamp(0.0, max_scroll)
    } else if state.following {
        max_scroll
    } else if state.scroll_y.is_finite() {
        state.scroll_y.clamp(0.0, max_scroll)
    } else {
        0.0
    };

    let mut bar_snap = state.scroll_bar;
    bar_snap.offset = effective_scroll_y;
    let scroll_lay = scroll::layout(&bar_snap, &props.scroll_props(), vp);

    let show_jump_pill = props.show_jump_pill
        && !state.following
        && state.pending_reveal.is_none()
        && (max_scroll - effective_scroll_y) > detent;

    let jump_pill_rect = if props.show_jump_pill && max_scroll > 0.5 && vp.height() > JUMP_PILL_SIZE + JUMP_PILL_INSET_Y {
        let cx = vp.center().x;
        let top = (vp.bottom() - JUMP_PILL_INSET_Y - JUMP_PILL_SIZE).round();
        Some(Rect::from_min_size(
            pos2((cx - JUMP_PILL_SIZE * 0.5).round(), top),
            vec2(JUMP_PILL_SIZE, JUMP_PILL_SIZE),
        ))
    } else {
        None
    };

    Layout {
        viewport: vp,
        content_rect: scroll_lay.content_rect,
        scroll: scroll_lay,
        effective_scroll_y,
        max_scroll,
        show_jump_pill,
        jump_pill_rect,
    }
}

/// **Phase 3a — Paint clipped & scrolled transcript children (`&Layout`, pure)**.
pub fn paint_clipped(
    layout: &Layout,
    p: &mut PaintCtx<'_>,
    content: impl FnOnce(&mut PaintCtx<'_>),
) {
    scroll::paint_clipped(&layout.scroll, p, content);
}

/// **Phase 3b — Paint scroll chrome and floating Jump-to-Bottom pill (`&State`, `&Props`, `&Layout`, pure)**.
pub fn paint_chrome(
    state: &State,
    props: &Props,
    layout: &Layout,
    ground: SurfaceGround,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let mut bar_snap = state.scroll_bar;
    bar_snap.offset = layout.effective_scroll_y;
    scroll::paint_chrome(&bar_snap, &props.scroll_props(), &layout.scroll, ground, cs, p);

    if let Some(pill_rect) = layout.jump_pill_rect {
        p.with_presence(&state.jump_presence, |p| {
            let hov = p.sample(state.jump_interact.hover_channel());
            let prs = p.sample(state.jump_interact.press_channel());
            let base_fill = SurfaceGround::Elevated.fill(cs);
            let fill = if prs > 0.01 {
                lerp_color(cs.neutral.fill_hover, cs.neutral.fill_active, prs)
            } else if hov > 0.01 {
                lerp_color(base_fill, cs.neutral.fill_hover, hov)
            } else {
                base_fill
            };
            let radius = Radii::pill(pill_rect.height());
            paint_card(p, pill_rect, radius, fill, cs);
            let icon_col = lerp_color(Ink::Secondary.resolve(cs), Ink::Primary.resolve(cs), hov);
            paint_icon_centered(
                p,
                pill_rect.center(),
                phosphor::ARROW_DOWN,
                16.0,
                IconVariant::Regular,
                icon_col,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_viewport() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))
    }

    #[test]
    fn pins_to_bottom_in_same_frame_as_content_grows_without_bounce() {
        let vp = test_viewport();
        let state = State::new();
        assert!(state.following);

        // Initial transcript of 320pt + 24pt bottom pad -> max_scroll = 144pt immediately.
        let props1 = Props::new(vp, 320.0).bottom_pad(24.0);
        let lay1 = layout(&state, &props1);
        assert_eq!(lay1.max_scroll, 144.0);
        assert_eq!(lay1.effective_scroll_y, 144.0);
        assert!(!lay1.show_jump_pill);

        // Streaming adds 180pt in the very next layout pass (before any input):
        // effective_scroll_y pins to 324pt in the SAME frame — zero chase, zero bounce!
        let props2 = Props::new(vp, 500.0).bottom_pad(24.0);
        let lay2 = layout(&state, &props2);
        assert_eq!(lay2.max_scroll, 324.0);
        assert_eq!(lay2.effective_scroll_y, 324.0);
        assert!(!lay2.show_jump_pill);
    }

    #[test]
    fn upward_wheel_past_detent_disengages_following_and_shows_jump_pill() {
        let vp = test_viewport();
        let props = Props::new(vp, 600.0); // max_scroll = 400.0
        let mut state = State::new();
        let lay0 = layout(&state, &props);
        assert_eq!(lay0.effective_scroll_y, 400.0);

        // Small upward nudge (25pt <= 60pt detent) stays pinned to bottom.
        let nudge = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, 25.0));
        let out1 = handle_input(&mut state, &props, Some(&lay0), &nudge);
        assert!(state.following);
        assert!(out1.following);
        assert_eq!(out1.effective_scroll_y, 400.0);

        // Continuing upward past detent (25 + 55 = 80pt > 60pt) disengages cleanly.
        let lay1 = layout(&state, &props);
        let pull = FrameInput::idle(1.05, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, 55.0));
        let out2 = handle_input(&mut state, &props, Some(&lay1), &pull);
        assert!(!state.following);
        assert!(!out2.following);
        assert_eq!(out2.effective_scroll_y, 320.0);

        let lay2 = layout(&state, &props);
        assert!(lay2.show_jump_pill);
        assert!(lay2.jump_pill_rect.is_some());

        // New content streaming in while reading scrollback does NOT steal scroll position.
        let grown = Props::new(vp, 760.0);
        let lay3 = layout(&state, &grown);
        assert_eq!(lay3.effective_scroll_y, 320.0);
        assert!(lay3.show_jump_pill);
    }

    #[test]
    fn wheeling_back_within_detent_or_clicking_jump_pill_reengages_following() {
        let vp = test_viewport();
        let props = Props::new(vp, 600.0); // max_scroll = 400.0
        let mut state = State::new();
        let lay0 = layout(&state, &props);

        // Disengage via single big wheel up (160pt > 60pt).
        let up = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, 160.0));
        handle_input(&mut state, &props, Some(&lay0), &up);
        assert!(!state.following);
        assert_eq!(state.scroll_y, 240.0);

        // Click the floating jump pill to re-engage immediately.
        let lay1 = layout(&state, &props);
        let pill_center = lay1.jump_pill_rect.expect("jump pill placed").center();
        let press = FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0))
            .with_primary_down(pill_center, true);
        let o_press = handle_input(&mut state, &props, Some(&lay1), &press);
        assert!(o_press.consumed_pointer);

        let rel = FrameInput::idle(1.15, 0.016, vec2(800.0, 600.0))
            .with_primary_release(pill_center);
        let o_rel = handle_input(&mut state, &props, Some(&lay1), &rel);
        assert!(o_rel.jumped_to_bottom);
        assert!(state.following);
        assert_eq!(state.scroll_y, 400.0);

        // Disengage again, then wheel down to within detent (355pt -> 45pt from bottom <= 60pt).
        let lay2 = layout(&state, &props);
        let up2 = FrameInput::idle(2.0, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, 160.0));
        handle_input(&mut state, &props, Some(&lay2), &up2);
        assert!(!state.following);
        assert_eq!(state.scroll_y, 240.0);

        let lay3 = layout(&state, &props);
        let down = FrameInput::idle(2.1, 0.016, vec2(800.0, 600.0))
            .with_pointer(vp.center())
            .with_wheel(vec2(0.0, -115.0)); // 240 + 115 = 355 (within 60pt of 400)
        let o_down = handle_input(&mut state, &props, Some(&lay3), &down);
        assert!(state.following);
        assert!(o_down.following);
        assert_eq!(state.scroll_y, 400.0);
    }

    #[test]
    fn programmatic_reveal_y_jumps_immediately_and_disengages_following() {
        let vp = test_viewport();
        let props = Props::new(vp, 800.0); // max_scroll = 600.0
        let mut state = State::new();
        assert!(state.following);

        state.reveal_y(180.0);
        assert!(!state.following);

        // Same-frame layout already renders at 180.0 before next handle_input.
        let lay = layout(&state, &props);
        assert_eq!(lay.effective_scroll_y, 180.0);

        // Next handle_input commits scroll_y = 180.0 and clears pending_reveal.
        let idle = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0));
        let out = handle_input(&mut state, &props, Some(&lay), &idle);
        assert!(out.scrolled);
        assert_eq!(state.scroll_y, 180.0);
        assert!(state.pending_reveal.is_none());
        assert!(!state.following);

        // Reveal past end clamps safely to max_scroll.
        state.reveal_y(9999.0);
        let lay_clamped = layout(&state, &props);
        assert_eq!(lay_clamped.effective_scroll_y, 600.0);
    }
}
