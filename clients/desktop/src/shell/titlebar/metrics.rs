//! Titleband geometry shared by the toolbar, tab strip, and sidebar min width.

use crate::components::Space;
use crate::components::ds::kit::button::ButtonSize;

/// y-center of the title row (macOS traffic lights are aligned to this).
pub const HEADER_CENTER: f32 = 20.0;
/// Full title / tab strip height.
pub const HEADER_H: f32 = HEADER_CENTER * 2.0;

/// Native close/miniaturize/zoom diameter (logical pt). Used for [`TOGGLE_X`].
#[cfg(target_os = "macos")]
pub const TRAFFIC_LIGHT_D: f32 = 12.0;
#[cfg(target_os = "macos")]
pub const TRAFFIC_LIGHT_GAP: f32 = 8.0;

/// Left edge of the floating toolbar when traffic lights are visible.
#[cfg(target_os = "macos")]
pub const TOGGLE_X: f32 = (HEADER_H - TRAFFIC_LIGHT_D) / 2.0
    + TRAFFIC_LIGHT_D * 3.0
    + TRAFFIC_LIGHT_GAP * 2.0
    + Space::Lg.pts();
#[cfg(not(target_os = "macos"))]
pub const TOGGLE_X: f32 = 10.0;

#[cfg(target_os = "macos")]
const FULLSCREEN_TOGGLE_X: f32 = 10.0;

#[cfg(target_os = "macos")]
static MACOS_FULLSCREEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Update whether the macOS host window is in native fullscreen (traffic lights hidden).
#[cfg(target_os = "macos")]
pub fn set_macos_fullscreen(fullscreen: bool) {
    MACOS_FULLSCREEN.store(fullscreen, std::sync::atomic::Ordering::Relaxed);
}

/// Active left edge of the floating toolbar (collapses traffic-light room in macOS fullscreen).
pub fn toggle_x() -> f32 {
    #[cfg(target_os = "macos")]
    {
        toggle_x_for(MACOS_FULLSCREEN.load(std::sync::atomic::Ordering::Relaxed))
    }
    #[cfg(not(target_os = "macos"))]
    {
        TOGGLE_X
    }
}

#[cfg(target_os = "macos")]
fn toggle_x_for(fullscreen: bool) -> f32 {
    if fullscreen { FULLSCREEN_TOGGLE_X } else { TOGGLE_X }
}

const TOOLBAR_GAP: f32 = 4.0;
/// Win11 caption cell width (~46). Height follows [`HEADER_H`]. Grab after
/// tabs is one cell so the empty chrome is as easy to hit as a window button.
pub const CAPTION_CELL_W: f32 = 46.0;
#[cfg(target_os = "windows")]
pub const CAPTION_W: f32 = CAPTION_CELL_W;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const LINUX_HIT_W: f32 = 36.0;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const LINUX_GAP: f32 = 2.0;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const LINUX_WASH: f32 = 30.0;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const LINUX_GLYPH: f32 = 13.5;
/// Optical drop so the minimize dash sits low in the box (Adwaita / COSMIC).
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const LINUX_MIN_SHIFT: f32 = 3.0;

const TOOLBAR_ICONS: usize = 1;
const NAV_ICONS: usize = 2;

pub fn toolbar_gap() -> f32 {
    TOOLBAR_GAP
}

/// Hit / hover-wash size for titleband icons.
pub fn icon_hit_size() -> f32 {
    let air = Space::Xs.pts() * 2.0;
    (HEADER_H - air).min(ButtonSize::Compact.height()).max(1.0)
}

pub fn icon_size() -> f32 {
    icon_hit_size()
}

pub fn toolbar_cluster_w() -> f32 {
    let n = TOOLBAR_ICONS as f32;
    n * icon_size() + (n - 1.0) * TOOLBAR_GAP
}

pub fn nav_cluster_w() -> f32 {
    let n = NAV_ICONS as f32;
    n * icon_size() + (n - 1.0) * TOOLBAR_GAP
}

pub fn group_gap() -> f32 {
    Space::Sm.pts()
}

pub fn left_chrome_w() -> f32 {
    toolbar_cluster_w() + group_gap() + nav_cluster_w()
}

fn tab_gap_after_toolbar() -> f32 {
    Space::Md.pts()
}

/// Window-x of the seam-pinned toolbar (`◧  ← →`): sits right beside the
/// sidebar seam when docked, and parks at [`toggle_x()`] past traffic lights
/// when collapsed.
pub fn toolbar_origin_x(sidebar_w: f32) -> f32 {
    let min_x = toggle_x();
    if sidebar_w > 0.5 {
        (sidebar_w + Space::Sm.pts()).max(min_x)
    } else {
        min_x
    }
}

/// Window-x of the first tab when the sidebar is closed.
pub fn controls_right() -> f32 {
    toggle_x() + left_chrome_w() + tab_gap_after_toolbar()
}

pub fn tab_drag_gap() -> f32 {
    CAPTION_CELL_W
}

/// Left inset inside the workspace tab bar so tabs start cleanly after the
/// seam-mounted `[ ◧  ← → ]` cluster with breathing room.
pub fn tab_left_inset(sidebar_w: f32) -> f32 {
    let sidebar_w = sidebar_w.max(0.0);
    let cluster_x = toolbar_origin_x(sidebar_w);
    (cluster_x + left_chrome_w() + tab_gap_after_toolbar() - sidebar_w).max(0.0)
}

/// Room the window controls take at the right edge: a margin on macOS,
/// whose controls are on the left.
pub fn window_controls_inset() -> f32 {
    #[cfg(target_os = "macos")]
    {
        Space::Sm.pts()
    }
    #[cfg(not(target_os = "macos"))]
    {
        caption_cluster_w()
    }
}

/// Tabs end before the window controls (Source & Outline live on the Universal Object Bar).
pub fn tab_right_inset() -> f32 {
    window_controls_inset() + TOOLBAR_GAP
}

#[cfg(target_os = "windows")]
pub fn caption_cluster_w() -> f32 {
    3.0 * CAPTION_W
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn caption_cluster_w() -> f32 {
    3.0 * LINUX_HIT_W + 2.0 * LINUX_GAP + Space::Sm.pts()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_forty() {
        assert!((HEADER_H - 40.0).abs() < 0.01);
        assert!((HEADER_CENTER * 2.0 - HEADER_H).abs() < 0.01);
    }

    #[test]
    fn seam_toolbar_clears_traffic_lights_and_tracks_docked_edge() {
        assert!((toolbar_origin_x(0.0) - TOGGLE_X).abs() < 0.01);
        // Mid-slide near the left edge must never overlap macOS traffic lights.
        assert!(toolbar_origin_x(20.0) >= TOGGLE_X);
        // Docked at 252pt: sits right after the sidebar seam.
        let docked = toolbar_origin_x(252.0);
        assert!((docked - (252.0 + Space::Sm.pts())).abs() < 0.01);
        // Tabs always start after the toolbar cluster in both collapsed and docked states.
        assert!(tab_left_inset(0.0) >= controls_right() - 0.01);
        assert!(tab_left_inset(252.0) >= Space::Sm.pts() + left_chrome_w());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fullscreen_collapses_traffic_light_gap() {
        assert!((toggle_x_for(false) - TOGGLE_X).abs() < 0.01);
        assert!((toggle_x_for(true) - FULLSCREEN_TOGGLE_X).abs() < 0.01);
        assert!(toggle_x_for(true) < toggle_x_for(false));
    }
}
