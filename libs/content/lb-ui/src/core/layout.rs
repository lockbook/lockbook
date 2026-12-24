//! Parent-owned layout trees, component-specific measurement, and partitioning math.
//!
//! # Goals & Challenges
//!
//! Immediate-mode UIs often paint a child before knowing how big its neighbors
//! are, which leads to one-frame flicker, right-alignment jumps, and hit-testing
//! that drifts out of sync with what's on screen. Meanwhile, per-widget cached
//! rects invite stale ghost hits whenever a modal closes or a panel hides.
//!
//! # Alternatives Considered
//!
//! A universal Offer or flexbox protocol pretends every widget negotiates space
//! the same way, when buttons have discrete heights, file rows take a forced
//! width, text blocks derive height from width, scroll views fill a viewport,
//! and popovers anchor-flip.
//!
//! Storing rects inside widgets forces mutation during layout and causes Rust
//! dual-borrow conflicts when hit-testing while mutating state.
//!
//! Parent-owned typed Layout trees with component-specific measurement keep
//! layout and paint pure &self, guarantee atomic frame consistency, and match
//! each widget's real geometry.
//!
//! # Approach
//!
//! Each component exposes the exact layout face its geometry speaks
//! (Button::measure / layout_in, width-forced rows, viewport-filling containers,
//! anchored overlays) and returns a plain Layout struct owned by its parent. The
//! host retains last_layout between frames and threads sub-layouts back down
//! hierarchically so handle_input gets disjoint &mut self and &Layout loans.
//!
//! Disjoint siblings live as struct fields partitioned with col_place,
//! row_place, and pad. Overlapping layers (popovers, sticky headers, modals)
//! live in one canonical back-to-front list—walked forward in paint and reversed
//! in handle_input with FrameInput::occlude_* so paint and hit order never
//! drift.
//!
//! # Implementation
//!
//! core::layout stays intentionally thin: pure Rect arithmetic (Size, Insets,
//! pad, center_in, col_place, row_place). Each component module names its
//! recurring types unqualified (button::Layout, editor::Layout, sidebar::Layout)
//! rather than repeating prefixes. Clipped viewports pair PaintCtx::with_clip
//! with FrameInput::occlude_outside so off-screen rows never catch clicks.
//!
//! ```ignore
//! let rows = col_place(pad(viewport, Insets::uniform(Space::S12.pts())), Space::S8.pts(), &[Slot::Fixed(34.0), Slot::Grow(1.0)]);
//! let btn: button::Layout = button::layout_in(&props, rows[0], m);
//! // Paint back->front: base, then overlays.iter()
//! // Input front->back: overlays.iter().rev() with input.occlude_*()
//! ```

use egui::{Pos2, Rect, Vec2, pos2, vec2};

/// A measured or used size (width × height, no origin).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

impl Size {
    pub const ZERO: Self = Self { w: 0.0, h: 0.0 };

    #[inline]
    pub const fn new(w: f32, h: f32) -> Self {
        Self { w, h }
    }

    #[inline]
    pub fn to_vec2(self) -> Vec2 {
        vec2(self.w, self.h)
    }

    #[inline]
    pub fn from_vec2(v: Vec2) -> Self {
        Self { w: v.x, h: v.y }
    }

    #[inline]
    pub fn clamp_to(self, max: Size) -> Self {
        Self { w: self.w.min(max.w).max(0.0), h: self.h.min(max.h).max(0.0) }
    }

    #[inline]
    pub fn at(self, origin: Pos2) -> Rect {
        Rect::from_min_size(origin, self.to_vec2())
    }
}

/// Padding insets around a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Insets {
    pub const ZERO: Self = Self { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 };

    #[inline]
    pub const fn uniform(v: f32) -> Self {
        Self { top: v, right: v, bottom: v, left: v }
    }

    #[inline]
    pub const fn vh(vertical: f32, horizontal: f32) -> Self {
        Self { top: vertical, right: horizontal, bottom: vertical, left: horizontal }
    }

    #[inline]
    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self { top, right, bottom, left }
    }

    #[inline]
    pub fn horizontal(self) -> f32 {
        self.left + self.right
    }

    #[inline]
    pub fn vertical(self) -> f32 {
        self.top + self.bottom
    }
}

/// Shrink `outer` by `insets`, clamping size to `>= 0`.
#[inline]
pub fn pad(outer: Rect, insets: Insets) -> Rect {
    let w = (outer.width() - insets.left - insets.right).max(0.0);
    let h = (outer.height() - insets.top - insets.bottom).max(0.0);
    Rect::from_min_size(pos2(outer.left() + insets.left, outer.top() + insets.top), vec2(w, h))
}

/// Center `used` inside `budget` along both axes.
#[inline]
pub fn center_in(budget: Rect, used: Size) -> Rect {
    let w = used.w.min(budget.width());
    let h = used.h.min(budget.height());
    Rect::from_min_size(
        pos2(
            budget.left() + (budget.width() - w).max(0.0) * 0.5,
            budget.top() + (budget.height() - h).max(0.0) * 0.5,
        ),
        vec2(w, h),
    )
}

/// Slot sizing for 1D [`col_place`] / [`row_place`] parent partitions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slot {
    /// Known measured extent along the primary axis.
    Fixed(f32),
    /// Proportional share of remaining space after fixed slots + gaps.
    Grow(f32),
}

/// Partition `budget` vertically into disjoint rects separated by `gap`.
pub fn col_place(budget: Rect, gap: f32, slots: &[Slot]) -> Vec<Rect> {
    if slots.is_empty() {
        return Vec::new();
    }
    let n = slots.len();
    let gap_total = gap * (n.saturating_sub(1) as f32);
    let mut fixed_sum = 0.0_f32;
    let mut grow_sum = 0.0_f32;
    for s in slots {
        match *s {
            Slot::Fixed(h) => fixed_sum += h.max(0.0),
            Slot::Grow(w) => grow_sum += w.max(0.0),
        }
    }
    let leftover = (budget.height() - fixed_sum - gap_total).max(0.0);
    let mut y = budget.top();
    let mut out = Vec::with_capacity(n);
    for (i, s) in slots.iter().enumerate() {
        let h = match *s {
            Slot::Fixed(v) => v.max(0.0),
            Slot::Grow(w) => {
                if grow_sum > 0.0 {
                    leftover * (w.max(0.0) / grow_sum)
                } else {
                    0.0
                }
            }
        };
        out.push(Rect::from_min_size(pos2(budget.left(), y), vec2(budget.width(), h)));
        y += h;
        if i + 1 < n {
            y += gap;
        }
    }
    out
}

/// Partition `budget` horizontally into disjoint rects separated by `gap`.
pub fn row_place(budget: Rect, gap: f32, slots: &[Slot]) -> Vec<Rect> {
    if slots.is_empty() {
        return Vec::new();
    }
    let n = slots.len();
    let gap_total = gap * (n.saturating_sub(1) as f32);
    let mut fixed_sum = 0.0_f32;
    let mut grow_sum = 0.0_f32;
    for s in slots {
        match *s {
            Slot::Fixed(w) => fixed_sum += w.max(0.0),
            Slot::Grow(w) => grow_sum += w.max(0.0),
        }
    }
    let leftover = (budget.width() - fixed_sum - gap_total).max(0.0);
    let mut x = budget.left();
    let mut out = Vec::with_capacity(n);
    for (i, s) in slots.iter().enumerate() {
        let w = match *s {
            Slot::Fixed(v) => v.max(0.0),
            Slot::Grow(weight) => {
                if grow_sum > 0.0 {
                    leftover * (weight.max(0.0) / grow_sum)
                } else {
                    0.0
                }
            }
        };
        out.push(Rect::from_min_size(pos2(x, budget.top()), vec2(w, budget.height())));
        x += w;
        if i + 1 < n {
            x += gap;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn col_place_fixed_and_grow() {
        let b = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 120.0));
        let rects = col_place(b, 10.0, &[Slot::Fixed(30.0), Slot::Grow(1.0), Slot::Fixed(20.0)]);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0], Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 30.0)));
        // 120 - 30 - 20 - 20(gaps) = 50
        assert_eq!(rects[1], Rect::from_min_size(pos2(10.0, 60.0), vec2(200.0, 50.0)));
        assert_eq!(rects[2], Rect::from_min_size(pos2(10.0, 120.0), vec2(200.0, 20.0)));
    }

    #[test]
    fn row_place_weighted_grow() {
        let b = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 40.0));
        let rects = row_place(b, 8.0, &[Slot::Fixed(24.0), Slot::Grow(1.0), Slot::Grow(2.0)]);
        // leftover = 100 - 24 - 16 = 60 -> 20 & 40
        assert!((rects[1].width() - 20.0).abs() < 1e-4);
        assert!((rects[2].width() - 40.0).abs() < 1e-4);
        assert!((rects[2].left() - 60.0).abs() < 1e-4);
    }
}
