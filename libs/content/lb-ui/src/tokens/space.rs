//! Standard 4pt spacing ramp and Soft concentric corner radii.
//!
//! # Goals & Challenges
//!
//! Gaps, padding, and rounded corners need to look sharp on both normal and
//! scaled displays and line up with our icons and text. Lockbook's older 5pt
//! scale landed on half-pixels at 1.5x scaling and didn't match 16/20/24pt
//! icons. Corners also need to feel softer than sharp developer tools without
//! looking bubbly, and nested boxes shouldn't clash at the corners.
//!
//! # Approach
//!
//! Use a standard 4pt spacing scale (plus a 2pt nudge for tight pairs) that
//! lines up cleanly with 16/20/24pt icons and 20/24pt text lines. Corner radii
//! grow gently with control height—6pt for compact controls, 8pt for default,
//! 10pt for large, and 12pt for cards and sheets. When a box sits inside another
//! rounded box, its radius shrinks by the padding between them (down to 4pt) so
//! the curves stay parallel.
//!
//! # Implementation
//!
//! Spacing and corner sizes live as plain numbers and helpers with no UI
//! framework dependencies, so layout math stays simple and repeatable.
//!
//! ```ignore
//! let pad = Insets::vh(Space::S8.pts(), Space::S16.pts());
//! let radius = Radii::control(34.0); // 8pt
//! let inner = Radii::inner(Radii::SURFACE, Space::S8.pts()); // 4pt
//! ```

use egui::{Rect, pos2};

/// Raw 4pt-base geometric spacing ramp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Space {
    /// 2pt — micro optical nudge, keycap glyph pair.
    Micro,
    /// 4pt — coupled parts of one unit (icon + label, label + helper).
    S4,
    /// 8pt — heading-to-content, tight siblings.
    S8,
    /// 12pt — ½ prose line-height: paragraph break, standard sibling gap.
    S12,
    /// 16pt — default container inset / comfortable group gap.
    S16,
    /// 24pt — 1× prose line-height: distinct group break.
    S24,
    /// 32pt — space before a section heading (asymmetric 4:1 vs S8 below).
    S32,
    /// 48pt — 2× prose line-height: major section transition.
    S48,
    /// 64pt — page / poster breathing room.
    S64,
}

impl Space {
    pub const ALL: [Self; 9] = [
        Self::Micro,
        Self::S4,
        Self::S8,
        Self::S12,
        Self::S16,
        Self::S24,
        Self::S32,
        Self::S48,
        Self::S64,
    ];

    pub const fn pts(self) -> f32 {
        match self {
            Self::Micro => 2.0,
            Self::S4 => 4.0,
            Self::S8 => 8.0,
            Self::S12 => 12.0,
            Self::S16 => 16.0,
            Self::S24 => 24.0,
            Self::S32 => 32.0,
            Self::S48 => 48.0,
            Self::S64 => 64.0,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Micro => "Micro",
            Self::S4 => "S4",
            Self::S8 => "S8",
            Self::S12 => "S12",
            Self::S16 => "S16",
            Self::S24 => "S24",
            Self::S32 => "S32",
            Self::S48 => "S48",
            Self::S64 => "S64",
        }
    }

    /// Semantic vertical-rhythm aliases.
    pub const COUPLED: Self = Self::S4;
    pub const HEADING_AFTER: Self = Self::S8;
    pub const SIBLING: Self = Self::S12;
    pub const INSET: Self = Self::S16;
    pub const GROUP: Self = Self::S24;
    pub const HEADING_BEFORE: Self = Self::S32;
    pub const SECTION: Self = Self::S48;
    pub const PAGE: Self = Self::S64;
}

/// Locked Soft corner scale (`6 / 8 / 10pt` controls · `12pt` surfaces).
pub struct Radii;

impl Radii {
    /// Concentric outer container / card / popover corner radius.
    pub const SURFACE: f32 = 12.0;
    /// Small chip / badge radius.
    pub const CHIP: f32 = 6.0;

    /// Control corner radius scaled optically to control height (`Soft` scale).
    #[inline]
    pub fn control(height: f32) -> f32 {
        if height <= 30.0 {
            6.0
        } else if height >= 38.0 {
            10.0
        } else {
            8.0
        }
    }

    /// Full capsule radius for pill badges and round switches.
    #[inline]
    pub fn pill(height: f32) -> f32 {
        height * 0.5
    }

    /// Concentric inner corner radius for a child inset by `inset` inside a
    /// container with corner radius `outer` (`max(outer - inset, 4pt)`).
    #[inline]
    pub fn inner(outer: f32, inset: f32) -> f32 {
        (outer - inset).max(4.0)
    }
}

/// Canonical horizontal anchor for centered primary content columns: the full
/// window's horizontal center, so toggling side panels does not shift content
/// until a panel actually encroaches.
pub fn stable_content_center_x(ctx: &egui::Context) -> f32 {
    ctx.content_rect().center().x
}

/// Compute the horizontal origin for a centered content column of width `col_w`
/// anchored to `anchor_center_x`, clamped inside `avail_rect` with at least
/// `min_side_pad` on each side. Only shifts when a side panel encroaches.
pub fn stable_centered_column_x(
    anchor_center_x: f32,
    avail_rect: Rect,
    col_w: f32,
    min_side_pad: f32,
) -> f32 {
    let min_side_pad = min_side_pad.max(0.0);
    let avail_w = avail_rect.width().max(0.0);
    let effective_w = col_w.max(0.0).min((avail_w - min_side_pad * 2.0).max(0.0));
    let actual_pad = min_side_pad.min((avail_w - effective_w) * 0.5);
    let ideal_left = anchor_center_x - effective_w * 0.5;
    let min_left = avail_rect.left() + actual_pad;
    let max_left = (avail_rect.right() - actual_pad - effective_w).max(min_left);
    ideal_left.clamp(min_left, max_left)
}

/// Horizontally anchored column rect inside `avail_rect`, capped at `max_col_w`.
pub fn stable_centered_column_rect(
    anchor_center_x: f32,
    avail_rect: Rect,
    max_col_w: f32,
    min_side_pad: f32,
) -> Rect {
    let min_side_pad = min_side_pad.max(0.0);
    let avail_w = avail_rect.width().max(0.0);
    let col_w = max_col_w.max(0.0).min((avail_w - min_side_pad * 2.0).max(0.0));
    let left = stable_centered_column_x(anchor_center_x, avail_rect, col_w, min_side_pad);
    Rect::from_min_max(pos2(left, avail_rect.top()), pos2(left + col_w, avail_rect.bottom()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_column_stays_fixed_until_encroached() {
        let win_w = 1440.0;
        let anchor_cx = win_w * 0.5;
        let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(win_w, 900.0));
        let with_sidebar = Rect::from_min_max(pos2(240.0, 0.0), pos2(win_w, 900.0));
        assert_eq!(
            stable_centered_column_x(anchor_cx, full, 700.0, 24.0),
            stable_centered_column_x(anchor_cx, with_sidebar, 700.0, 24.0)
        );
    }

    #[test]
    fn concentric_inner_radius_tracks_inset_with_floor() {
        assert_eq!(Radii::inner(Radii::SURFACE, Space::S4.pts()), 8.0);
        assert_eq!(Radii::inner(Radii::SURFACE, Space::S8.pts()), 4.0);
        assert_eq!(Radii::inner(Radii::SURFACE, Space::S16.pts()), 4.0);
    }
}
