//! Right-edge turn minimap rail with proportional ticks, radial hover magnification, and borderless preview popover.
//!
//! # Goals & Challenges
//!
//! Long agent threads span dozens of user prompts and tool-heavy turns. Plain
//! scrollbars give no map of where each prompt begins, forcing users to scrub
//! blindly through pages of markdown to revisit an earlier turn.
//!
//! # Alternatives Considered
//!
//! Showing a permanent outline sidebar eats horizontal reading width on
//! split-pane desktops and feels heavy for short threads.
//!
//! Rendering a slim 28pt right-edge tick rail that stays quiet at rest, grows
//! ticks smoothly across a 3-neighbor radial window on hover, and floats a
//! borderless preview card to the left gives instant jump-to-turn navigation
//! with zero layout shift.
//!
//! # Approach
//!
//! Place one rounded pill tick per turn along `props.rail_rect`, spaced
//! proportionally to each turn's content `weight` with a minimum separation so
//! dense threads remain legible. Hovering any tick drives `AnimChannel` growth
//! across neighbors within `MARK_REACH = 3` and reveals an anchored `paint_card`
//! popover (`PresenceStyle::from_right(4.0)`) showing the turn label and a
//! truncated 2-line prompt summary. Clicking a tick emits
//! `Output::jump_to_turn: Some(turn_index)`.
//!
//! # Implementation
//!
//! Split `paint_rail` and `paint_popover` (plus combined `paint`) let callers
//! paint the rail alongside a `StickyViewport` while floating the preview card
//! unclipped on top, sleeping at `valid_until = None` once springs settle.
//!
//! ```ignore
//! let props = turn_minimap::Props::new(rail_rect, viewport_rect, &marks);
//! let out = turn_minimap::handle_input(&mut state, &props, lay.as_ref(), input);
//! if let Some(turn) = out.jump_to_turn { viewport_state.reveal_y(turn_y[turn]); }
//! let lay = turn_minimap::layout(&state, &props, m);
//! turn_minimap::paint(&state, &props, &lay, cs, p);
//! ```

use egui::{CursorIcon, Pos2, Rect, pos2, vec2};

use crate::core::{
    AnimChannel, FrameEffects, FrameInput, MeasureCtx, MotionToken, PaintCtx, Presence,
    PresenceStyle,
};
use crate::tokens::{
    ColorSystem, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole, Weight, lerp_color,
    paint_card, shape_role,
};

/// Recommended right-edge rail width in logical points.
pub const RAIL_WIDTH: f32 = 28.0;
/// Neighbor distance on either side of the hovered tick affected by radial growth.
pub const MARK_REACH: usize = 3;
/// Resting horizontal tick width in logical points.
pub const BASE_TICK_WIDTH: f32 = 10.0;
/// Peak hovered horizontal tick width in logical points.
pub const MAX_TICK_WIDTH: f32 = 22.0;
/// Vertical thickness of each minimap tick pill in logical points.
pub const TICK_HEIGHT: f32 = 2.5;
/// Maximum width of the hover preview popover card.
pub const POPOVER_MAX_WIDTH: f32 = 240.0;

const RAIL_PAD_Y: f32 = Space::S12.pts();
const RAIL_PAD_RIGHT: f32 = Space::S4.pts();
const MIN_TICK_STEP: f32 = 6.0;
const POPOVER_GAP_X: f32 = Space::S8.pts();
const POPOVER_PAD_X: f32 = Space::S12.pts();
const POPOVER_PAD_Y: f32 = Space::S8.pts();

/// One turn entry displayed as a tick along the minimap rail.
#[derive(Clone, Copy, Debug)]
pub struct TurnMark<'a> {
    /// Stable turn identifier emitted in [`Output::jump_to_turn`].
    pub turn_index: usize,
    /// Prompt or turn summary shown inside the hover preview popover.
    pub summary: &'a str,
    /// Optional metadata caption shown beside the turn label (e.g. `"9:14 AM"` or `"4 tools"`).
    pub meta: Option<&'a str>,
    /// Relative vertical height weight used for proportional tick placement (`>= 0.1`).
    pub weight: f32,
    /// True when this turn is currently running / streaming.
    pub running: bool,
}

impl<'a> TurnMark<'a> {
    pub const fn new(turn_index: usize, summary: &'a str) -> Self {
        Self {
            turn_index,
            summary,
            meta: None,
            weight: 1.0,
            running: false,
        }
    }

    pub const fn meta(mut self, meta: &'a str) -> Self {
        self.meta = Some(meta);
        self
    }

    pub const fn weight(mut self, weight: f32) -> Self {
        self.weight = weight;
        self
    }

    pub const fn running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }
}

/// Declarative configuration for a right-edge turn minimap rail.
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub rail_rect: Rect,
    pub viewport_rect: Rect,
    pub marks: &'a [TurnMark<'a>],
    /// Currently visible or active turn index (highlighted with accent ink).
    pub active_turn: Option<usize>,
}

impl<'a> Props<'a> {
    pub const fn new(rail_rect: Rect, viewport_rect: Rect, marks: &'a [TurnMark<'a>]) -> Self {
        Self { rail_rect, viewport_rect, marks, active_turn: None }
    }

    pub const fn active_turn(mut self, turn_index: Option<usize>) -> Self {
        self.active_turn = turn_index;
        self
    }
}

/// Persistent hover, radial tick-growth spring, and popover presence state.
#[derive(Clone, Debug)]
pub struct State {
    pub hovered_idx: Option<usize>,
    pub pressed_idx: Option<usize>,
    pub last_hovered_idx: Option<usize>,
    pub tick_growth: Vec<AnimChannel>,
    pub popover_presence: Presence,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub fn new() -> Self {
        Self {
            hovered_idx: None,
            pressed_idx: None,
            last_hovered_idx: None,
            tick_growth: Vec::new(),
            popover_presence: Presence::new(false, PresenceStyle::from_right(4.0)),
        }
    }

    fn sync_ticks(&mut self, len: usize) {
        if self.tick_growth.len() != len {
            self.tick_growth.resize_with(len, || AnimChannel::settled(0.0));
        }
    }
}

/// Per-frame output emitted by [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub jump_to_turn: Option<usize>,
    pub hovered_turn: Option<usize>,
    pub consumed_pointer: bool,
    pub effects: FrameEffects,
}

#[derive(Clone, Copy, Debug)]
pub struct TickLayout {
    pub index: usize,
    pub turn_index: usize,
    pub y: f32,
    pub hit_top: f32,
    pub hit_bottom: f32,
    pub is_active: bool,
    pub is_running: bool,
}

#[derive(Clone)]
pub struct PopoverLayout {
    pub rect: Rect,
    pub kicker: (ShapedText, Pos2),
    pub meta: Option<(ShapedText, Pos2)>,
    pub summary: (ShapedText, Pos2),
}

/// Placed rail and preview popover geometry produced by [`layout`].
#[derive(Clone)]
pub struct Layout {
    pub rail_rect: Rect,
    pub ticks: Vec<TickLayout>,
    pub popover: Option<PopoverLayout>,
}

fn radial_target(index: usize, hovered: Option<usize>) -> f32 {
    let Some(h) = hovered else {
        return 0.0;
    };
    let dist = index.abs_diff(h);
    if dist > MARK_REACH {
        0.0
    } else {
        let frac = (MARK_REACH + 1 - dist) as f32 / (MARK_REACH + 1) as f32;
        frac.powf(1.2)
    }
}

/// **Phase 1 — Input (`&mut State`)**.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    state.sync_ticks(props.marks.len());
    let mut out = Output::default();

    let prev_hovered = state.hovered_idx;
    let next_hovered = layout.and_then(|lay| {
        let pt = input.pointer.pos?;
        if !lay.rail_rect.contains(pt) || lay.ticks.is_empty() {
            return None;
        }
        lay.ticks
            .iter()
            .find(|t| pt.y >= t.hit_top && pt.y <= t.hit_bottom)
            .or_else(|| {
                lay.ticks.iter().min_by(|a, b| {
                    (a.y - pt.y).abs().total_cmp(&(b.y - pt.y).abs())
                })
            })
            .map(|t| t.index)
    });

    state.hovered_idx = next_hovered;
    if let Some(h) = next_hovered {
        state.last_hovered_idx = Some(h);
        out.hovered_turn = props.marks.get(h).map(|m| m.turn_index);
        out.consumed_pointer = true;
        out.effects.set_cursor(CursorIcon::PointingHand);
    }

    if input.pointer.primary_pressed {
        state.pressed_idx = next_hovered;
        if next_hovered.is_some() {
            out.consumed_pointer = true;
        }
    }
    if input.pointer.primary_released {
        if let (Some(p), Some(h)) = (state.pressed_idx, next_hovered) {
            if p == h {
                out.jump_to_turn = props.marks.get(h).map(|m| m.turn_index);
                out.consumed_pointer = true;
                out.effects.request_repaint();
            }
        }
        state.pressed_idx = None;
    } else if !input.pointer.primary_down {
        state.pressed_idx = None;
    }

    // Update per-tick radial growth spring channels.
    for (idx, ch) in state.tick_growth.iter_mut().enumerate() {
        let target = radial_target(idx, state.hovered_idx);
        let prev_t = ch.target();
        if (target - prev_t).abs() > 1e-4 {
            let tok = if target > prev_t { MotionToken::Quick } else { MotionToken::Smooth };
            ch.set_target(target, input.time, tok);
            out.effects.request_repaint();
        }
    }

    let pop_open = state.hovered_idx.is_some();
    let was_pop_open = state.popover_presence.is_open();
    state.popover_presence.set_open(pop_open, input.time);
    if pop_open != was_pop_open || state.hovered_idx != prev_hovered {
        out.effects.request_repaint();
    }

    out
}

/// **Phase 2 — Layout (`&State`, `&Props`, pure)**.
pub fn layout(state: &State, props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
    let rail = props.rail_rect;
    let n = props.marks.len();
    if n == 0 || rail.height() <= 4.0 {
        return Layout { rail_rect: rail, ticks: Vec::new(), popover: None };
    }

    let top = (rail.top() + RAIL_PAD_Y).min(rail.center().y);
    let bottom = (rail.bottom() - RAIL_PAD_Y).max(top);
    let span = (bottom - top).max(0.0);

    // Compute proportional tick centers along `span` with gentle minimum spacing.
    let mut ys = Vec::with_capacity(n);
    if n == 1 {
        ys.push(rail.center().y);
    } else {
        let weights: Vec<f32> = props.marks.iter().map(|mk| mk.weight.max(0.1)).collect();
        let total_w: f32 = weights.iter().sum::<f32>().max(0.1);
        let mut cum = 0.0_f32;
        for w in &weights {
            let center_frac = (cum + w * 0.5) / total_w;
            ys.push(top + center_frac * span);
            cum += *w;
        }
        // Enforce non-overlapping spacing while remaining inside [top, bottom].
        let step = MIN_TICK_STEP.min(span / (n as f32).max(1.0));
        for i in 1..n {
            if ys[i] < ys[i - 1] + step {
                ys[i] = ys[i - 1] + step;
            }
        }
        if let Some(&last) = ys.last() {
            if last > bottom {
                let overflow = last - bottom;
                for y in &mut ys {
                    *y = (*y - overflow).max(top);
                }
            }
        }
    }

    let mut ticks = Vec::with_capacity(n);
    for (idx, mark) in props.marks.iter().enumerate() {
        let y = ys[idx];
        let hit_top = if idx == 0 {
            rail.top()
        } else {
            (ys[idx - 1] + y) * 0.5
        };
        let hit_bottom = if idx + 1 == n {
            rail.bottom()
        } else {
            (y + ys[idx + 1]) * 0.5
        };
        ticks.push(TickLayout {
            index: idx,
            turn_index: mark.turn_index,
            y,
            hit_top,
            hit_bottom,
            is_active: props.active_turn == Some(mark.turn_index),
            is_running: mark.running,
        });
    }

    // Build preview popover geometry when hovered or still fading out.
    let pop_idx = state
        .hovered_idx
        .or_else(|| state.popover_presence.pose(m.time()).visible.then_some(state.last_hovered_idx).flatten())
        .filter(|&i| i < props.marks.len());

    let popover = pop_idx.map(|idx| {
        let mark = &props.marks[idx];
        let tick_y = ticks[idx].y;
        let max_card_w = POPOVER_MAX_WIDTH.min((rail.left() - props.viewport_rect.left() - POPOVER_GAP_X - Space::S8.pts()).max(140.0));
        let inner_w = (max_card_w - POPOVER_PAD_X * 2.0).max(96.0);

        let kicker_str = format!("TURN {}", idx + 1);
        let kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), &kicker_str, inner_w * 0.55, 1);
        let meta_sh = mark.meta.filter(|s| !s.is_empty()).map(|s| {
            shape_role(m, TextRole::Caption, Some(Weight::Regular), s, inner_w * 0.55, 1)
        });
        let summary_str = if mark.summary.trim().is_empty() {
            "(empty prompt)"
        } else {
            mark.summary
        };
        let summary_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), summary_str, inner_w, 2);

        let top_row_w = kicker_sh.width()
            + meta_sh.as_ref().map_or(0.0, |ms| Space::S8.pts() + ms.width());
        let content_w = top_row_w.max(summary_sh.width()).min(inner_w);
        let card_w = (content_w + POPOVER_PAD_X * 2.0).clamp(120.0, max_card_w);
        let top_row_h = kicker_sh
            .height()
            .max(meta_sh.as_ref().map_or(0.0, |ms| ms.height()));
        let card_h = POPOVER_PAD_Y * 2.0 + top_row_h + Space::S4.pts() + summary_sh.height();

        let card_right = rail.left() - POPOVER_GAP_X;
        let card_left = (card_right - card_w).max(props.viewport_rect.left() + Space::S8.pts());
        let min_top = props.viewport_rect.top() + Space::S8.pts();
        let max_top = (props.viewport_rect.bottom() - Space::S8.pts() - card_h).max(min_top);
        let card_top = (tick_y - card_h * 0.5).clamp(min_top, max_top).round();

        let rect = Rect::from_min_size(pos2(card_left.round(), card_top), vec2(card_w.ceil(), card_h.ceil()));
        let kicker_pos = pos2(rect.left() + POPOVER_PAD_X, rect.top() + POPOVER_PAD_Y);
        let meta = meta_sh.map(|ms| {
            let mx = (rect.right() - POPOVER_PAD_X - ms.width()).max(kicker_pos.x + kicker_sh.width() + Space::S8.pts());
            (ms, pos2(mx, kicker_pos.y))
        });
        let summary_pos = pos2(rect.left() + POPOVER_PAD_X, kicker_pos.y + top_row_h + Space::S4.pts());

        PopoverLayout { rect, kicker: (kicker_sh, kicker_pos), meta, summary: (summary_sh, summary_pos) }
    });

    Layout { rail_rect: rail, ticks, popover }
}

/// **Phase 3a — Paint the minimap tick rail (`&State`, `&Layout`, pure)**.
pub fn paint_rail(state: &State, layout: &Layout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
    let right_x = layout.rail_rect.right() - RAIL_PAD_RIGHT;
    let radius = Radii::pill(TICK_HEIGHT);

    for tick in &layout.ticks {
        let growth = state
            .tick_growth
            .get(tick.index)
            .map_or(0.0, |ch| p.sample(ch))
            .clamp(0.0, 1.0);
        let active_bonus = if tick.is_active { 4.0 } else { 0.0 };
        let w = (BASE_TICK_WIDTH + active_bonus + (MAX_TICK_WIDTH - BASE_TICK_WIDTH - active_bonus).max(0.0) * growth)
            .min((layout.rail_rect.width() - RAIL_PAD_RIGHT * 2.0).max(6.0));
        let h = TICK_HEIGHT + growth * 1.0;

        let rect = Rect::from_min_size(pos2(right_x - w, tick.y - h * 0.5), vec2(w, h));

        let base_col = if tick.is_running || tick.is_active {
            cs.accent().solid
        } else {
            cs.neutral.border_strong
        };
        let hot_col = if tick.is_running || tick.is_active {
            cs.accent().solid
        } else {
            cs.neutral.text_primary
        };
        let col = lerp_color(base_col, hot_col, growth);
        p.rect_filled(rect, radius, col);
    }
}

/// **Phase 3b — Paint the floating borderless preview popover (`&State`, `&Layout`, pure)**.
pub fn paint_popover(state: &State, layout: &Layout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
    let Some(pop) = &layout.popover else {
        return;
    };
    p.with_presence(&state.popover_presence, |p| {
        paint_card(p, pop.rect, Radii::SURFACE, SurfaceGround::Elevated.fill(cs), cs);
        pop.kicker.0.paint_at(p, pop.kicker.1, cs.accent().ink);
        if let Some((ms, mp)) = &pop.meta {
            ms.paint_at(p, *mp, Ink::Tertiary.resolve(cs));
        }
        pop.summary.0.paint_at(p, pop.summary.1, Ink::Primary.resolve(cs));
    });
}

/// **Phase 3 — Combined paint (rail + floating preview popover)**.
pub fn paint(state: &State, layout: &Layout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
    paint_rail(state, layout, cs, p);
    paint_popover(state, layout, cs, p);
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
    fn hover_grows_radial_neighbors_shows_popover_and_click_emits_jump() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let marks = [
            TurnMark::new(0, "Summarize the Q4 architecture notes").meta("9:01 AM").weight(1.0),
            TurnMark::new(1, "Compare conflict resolution strategies").meta("9:04 AM").weight(2.0),
            TurnMark::new(2, "Draft the TypeScript runner schema").meta("9:09 AM").weight(1.5),
            TurnMark::new(3, "Add sticky scroll viewport tests").meta("9:12 AM").weight(1.0),
            TurnMark::new(4, "Polish High Contrast outlines").meta("9:15 AM").weight(1.0),
            TurnMark::new(5, "Final verification checklist").meta("9:18 AM").weight(1.0),
        ];
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0));
        let rail = Rect::from_min_size(pos2(472.0, 0.0), vec2(RAIL_WIDTH, 300.0));
        let props = Props::new(rail, viewport, &marks).active_turn(Some(5));

        let mut st = State::new();
        let lay0 = layout(&st, &props, &m);
        assert_eq!(lay0.ticks.len(), 6);
        assert!(lay0.popover.is_none());

        // Hover tick 1 -> tick 1 peaks, neighbors within MARK_REACH=3 grow, tick 5 stays 0.
        let t1_pt = pos2(rail.center().x, lay0.ticks[1].y);
        let o_hov = handle_input(
            &mut st,
            &props,
            Some(&lay0),
            &FrameInput::idle(1.0, 0.016, vec2(500.0, 300.0)).with_pointer(t1_pt),
        );
        assert_eq!(o_hov.hovered_turn, Some(1));
        assert!(st.popover_presence.is_open());
        assert_eq!(st.tick_growth[1].target(), 1.0);
        assert!(st.tick_growth[0].target() > 0.5);
        assert!(st.tick_growth[4].target() > 0.0); // distance 3 <= MARK_REACH
        assert_eq!(st.tick_growth[5].target(), 0.0); // distance 4 > MARK_REACH

        let lay1 = layout(&st, &props, &m);
        let pop = lay1.popover.as_ref().expect("hovered tick builds preview popover");
        assert!(pop.rect.right() <= rail.left());

        // Click tick 1 -> emits jump_to_turn = Some(1).
        handle_input(
            &mut st,
            &props,
            Some(&lay1),
            &FrameInput::idle(1.05, 0.016, vec2(500.0, 300.0)).with_primary_down(t1_pt, true),
        );
        let o_click = handle_input(
            &mut st,
            &props,
            Some(&lay1),
            &FrameInput::idle(1.1, 0.016, vec2(500.0, 300.0)).with_primary_release(t1_pt),
        );
        assert_eq!(o_click.jump_to_turn, Some(1));
    }
}
