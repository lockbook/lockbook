//! 4pt-base spacing scale and semantic vertical-rhythm tokens.
//!
//! Every step past `Micro` is an exact multiple of 4pt, locking cleanly to
//! Lockbook's 16/20/24pt icon grids and 20/24pt line-heights.

use egui::Ui;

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

    pub const fn role_note(self) -> &'static str {
        match self {
            Self::Micro => "optical nudge · hair pair",
            Self::S4 => "coupled · parts of one unit",
            Self::S8 => "heading-after · tight sibling",
            Self::S12 => "sibling · ½ prose line-height",
            Self::S16 => "inset · default inner pad",
            Self::S24 => "group · 1× prose line-height",
            Self::S32 => "heading-before · 4:1 proximity",
            Self::S48 => "section · 2× prose line-height",
            Self::S64 => "page · outer margin / poster",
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

/// Add a pure vertical space step on the 4pt ramp.
pub fn vgap(ui: &mut Ui, step: Space) {
    ui.add_space(step.pts());
}

/// Canonical horizontal anchor for centered primary content columns in the
/// desktop shell: the full window's horizontal center, so toggling side panels
/// does not shift content until a panel actually encroaches.
pub fn stable_content_center_x(ctx: &egui::Context) -> f32 {
    ctx.content_rect().center().x
}

/// Compute the horizontal origin for a centered content column of width `col_w`
/// anchored to `anchor_center_x` (typically the full window's horizontal center),
/// clamped cleanly within `avail_rect` with at least `min_side_pad` breathing room
/// on each side. Only shifts when a side panel actually encroaches.
pub fn stable_centered_column_x(
    anchor_center_x: f32, avail_rect: egui::Rect, col_w: f32, min_side_pad: f32,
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

/// Compute the horizontally anchored column rect within `avail_rect` (preserving
/// `avail_rect.top()..avail_rect.bottom()`), capped at `max_col_w` and clamped
/// with at least `min_side_pad` breathing room on each side.
pub fn stable_centered_column_rect(
    anchor_center_x: f32, avail_rect: egui::Rect, max_col_w: f32, min_side_pad: f32,
) -> egui::Rect {
    let min_side_pad = min_side_pad.max(0.0);
    let avail_w = avail_rect.width().max(0.0);
    let col_w = max_col_w
        .max(0.0)
        .min((avail_w - min_side_pad * 2.0).max(0.0));
    let left = stable_centered_column_x(anchor_center_x, avail_rect, col_w, min_side_pad);
    egui::Rect::from_min_max(
        egui::pos2(left, avail_rect.top()),
        egui::pos2(left + col_w, avail_rect.bottom()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2};

    fn rect_x(left: f32, right: f32) -> Rect {
        Rect::from_min_max(pos2(left, 0.0), pos2(right, 900.0))
    }

    #[test]
    fn stable_column_does_not_shift_when_sidebar_or_sidecar_has_room() {
        let win_w = 1440.0;
        let anchor_cx = win_w * 0.5; // 720.0
        let col_w = 700.0;
        let pad = 24.0;

        // Baseline: full window, no side panels.
        let full_x = stable_centered_column_x(anchor_cx, rect_x(0.0, win_w), col_w, pad);
        assert_eq!(full_x, 370.0);

        // Left sidebar toggled open (240pt): exact 0.0pt shift.
        let left_open_x = stable_centered_column_x(anchor_cx, rect_x(240.0, win_w), col_w, pad);
        assert_eq!(left_open_x, full_x);

        // Left collapsed icon rail (46pt): exact 0.0pt shift.
        let rail_x = stable_centered_column_x(anchor_cx, rect_x(46.0, win_w), col_w, pad);
        assert_eq!(rail_x, full_x);

        // Right sidecar toggled open (320pt): exact 0.0pt shift.
        let right_open_x =
            stable_centered_column_x(anchor_cx, rect_x(0.0, win_w - 320.0), col_w, pad);
        assert_eq!(right_open_x, full_x);

        // Both left sidebar (240pt) and right sidecar (320pt) open simultaneously on 1440pt:
        // avail is [240, 1120] (880pt), ideal [370, 1070] leaves 130pt left & 50pt right >= 24pt.
        let both_open_x =
            stable_centered_column_x(anchor_cx, rect_x(240.0, win_w - 320.0), col_w, pad);
        assert_eq!(both_open_x, full_x);
    }

    #[test]
    fn stable_column_clamps_cleanly_when_panels_encroach_or_window_is_narrow() {
        let col_w = 700.0;
        let pad = 24.0;

        // 960pt window (center 480) with 240pt left sidebar -> avail [240, 960] (720pt).
        // Effective column narrows to 720 - 48 = 672pt and fits inside [264, 936].
        let avail_narrow = rect_x(240.0, 960.0);
        let r = stable_centered_column_rect(480.0, avail_narrow, col_w, pad);
        assert_eq!(r.left(), 240.0 + pad);
        assert_eq!(r.right(), 960.0 - pad);
        assert_eq!(r.width(), 672.0);
        assert_eq!(r.top(), 0.0);
        assert_eq!(r.bottom(), 900.0);

        // 1080pt window (center 540) with 240pt left sidebar -> avail [240, 1080] (840pt).
        // Ideal left = 540 - 350 = 190 < min_left (264), so clamps to 264 without clipping.
        let avail_left_encroach = rect_x(240.0, 1080.0);
        let x_left = stable_centered_column_x(540.0, avail_left_encroach, col_w, pad);
        assert_eq!(x_left, 240.0 + pad);
        assert!(x_left + col_w <= avail_left_encroach.right() - pad);

        // 1200pt window (center 600) with 360pt right sidecar -> avail [0, 840] (840pt).
        // Ideal left = 600 - 350 = 250, ideal right = 950 > 840 - 24 = 816,
        // so clamps to 816 - 700 = 116 while keeping 24pt pad on the right.
        let avail_right_encroach = rect_x(0.0, 840.0);
        let x_right = stable_centered_column_x(600.0, avail_right_encroach, col_w, pad);
        assert_eq!(x_right, 840.0 - pad - col_w);
        assert!(x_right >= avail_right_encroach.left() + pad);

        // Both panels encroaching on 1100pt window: left 240pt + right 320pt -> avail [240, 780] (540pt).
        let avail_both = rect_x(240.0, 780.0);
        let r_both = stable_centered_column_rect(550.0, avail_both, col_w, pad);
        assert_eq!(r_both.left(), 240.0 + pad);
        assert_eq!(r_both.right(), 780.0 - pad);
        assert_eq!(r_both.width(), 540.0 - pad * 2.0);
    }

    #[test]
    fn stable_column_handles_degenerate_tiny_width() {
        let tiny = rect_x(100.0, 130.0); // 30pt wide < 2 * 24pt pad
        let r = stable_centered_column_rect(500.0, tiny, 700.0, 24.0);
        assert_eq!(r.width(), 0.0);
        assert!(r.left() >= tiny.left() && r.right() <= tiny.right());
    }
}
