//! Sidebar design tokens (`SidebarGround`, `SidebarMotion`, `CollapsedAccess`,
//! `SidebarResizeEdge`) and smooth open/close animation helpers shared across
//! the `Sidebar` workbench page and `Files` sidebar shells.

use egui::Color32;

use super::button::SurfaceGround;
use super::color::ColorSystem;

/// How the sidebar visually separates from the main editor canvas — saved
/// independently per Light / Dark mode in `ModeLook`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SidebarGround {
    /// Quiet `N2` Chrome sidebar against `N1` editor canvas, split by a hairline
    /// (Notion / Obsidian / Finder).
    #[default]
    Tinted,
    /// Unified `N1` pure-white (or deep canvas) sidebar and editor split by a
    /// crisp 1pt hairline — maximum icon pop and cleanest Light sticky shadows
    /// (Bear / Craft / Things 3).
    PureWhite,
    /// Dual `N1` rounded cards resting on a subtle `N2` window mat — pure white
    /// inside both panes plus an unmistakable physical boundary (Linear / Arc /
    /// macOS Tahoe).
    FloatingCard,
}

impl SidebarGround {
    pub const ALL: [Self; 3] = [Self::Tinted, Self::PureWhite, Self::FloatingCard];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tinted => "Tinted · Chrome",
            Self::PureWhite => "Pure · Hairline",
            Self::FloatingCard => "Floating · Cards",
        }
    }

    /// Surface fill color inside the sidebar tree area.
    pub fn sidebar_fill(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Tinted => cs.neutral.subtle_bg(),
            Self::PureWhite | Self::FloatingCard => cs.neutral.app_bg(),
        }
    }

    /// Outer window mat behind floating cards (equals `app_bg` for flat splits).
    pub fn mat_fill(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::FloatingCard => cs.neutral.subtle_bg(),
            Self::Tinted | Self::PureWhite => cs.neutral.app_bg(),
        }
    }

    /// Semantic `SurfaceGround` passed to `FileRow`, `TextInput`, and `sticky`.
    pub const fn surface_ground(self) -> SurfaceGround {
        match self {
            Self::Tinted => SurfaceGround::Chrome,
            Self::PureWhite | Self::FloatingCard => SurfaceGround::Canvas,
        }
    }
}

/// How the sidebar animates in and out when toggled (`⌘\`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SidebarMotion {
    /// Fixed-width sidebar slides cleanly from the left while pushing the editor
    /// (Lockbook's current `show_sliding` — zero internal text reflow).
    #[default]
    PushSlide,
    /// Editor stays completely stationary; sidebar glides out over the left edge
    /// as an elevated drawer with a contact shadow.
    OverlayDrawer,
    /// Snappy damped spring reveal with slight opacity lift as the workspace parts.
    SpringReveal,
    /// Zero-latency crisp toggle (0ms — power-user snap).
    Instant,
}

impl SidebarMotion {
    pub const ALL: [Self; 4] =
        [Self::PushSlide, Self::OverlayDrawer, Self::SpringReveal, Self::Instant];

    pub const fn label(self) -> &'static str {
        match self {
            Self::PushSlide => "Push · Slide",
            Self::OverlayDrawer => "Overlay · Drawer",
            Self::SpringReveal => "Spring · Reveal",
            Self::Instant => "Instant · 0ms",
        }
    }

    pub const fn duration_secs(self) -> f32 {
        match self {
            Self::PushSlide => 0.19,
            Self::OverlayDrawer => 0.17,
            Self::SpringReveal => 0.24,
            Self::Instant => 0.0,
        }
    }

    /// Evaluate the motion curve at normalized time `u` in `0.0..=1.0`.
    pub fn ease(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match self {
            Self::Instant => 1.0,
            Self::PushSlide | Self::OverlayDrawer => {
                // Smooth cubic ease-out
                1.0 - (1.0 - u).powi(3)
            }
            Self::SpringReveal => {
                // Fast exponential ease-out with subtle micro-settle feel (critically damped)
                1.0 - (-6.5 * u).exp() * (1.0 + 3.0 * u * (1.0 - u))
            }
        }
    }
}

/// How the sidebar remains accessible after the user collapses it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum CollapsedAccess {
    /// Cleanest canvas — only the titlebar toggle (`⌘\`) reopens the sidebar.
    ToggleOnly,
    /// Moving the pointer to the left edge floats the sidebar out as a temporary
    /// elevated drawer; leaving tucks it back away without reflowing the editor.
    #[default]
    EdgePeek,
    /// Collapses to a slim `44pt` vertical icon rail (Files, Recents, Shared,
    /// Search, New Note, Sync status) so navigation stays one click away.
    IconRail,
}

impl CollapsedAccess {
    pub const ALL: [Self; 3] = [Self::ToggleOnly, Self::EdgePeek, Self::IconRail];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ToggleOnly => "Toggle · ⌘\\",
            Self::EdgePeek => "Edge · Hover peek",
            Self::IconRail => "Icon · Rail 44pt",
        }
    }
}

/// Visual affordance on the draggable resize divider between sidebar and editor.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SidebarResizeEdge {
    /// Quiet 1pt hairline at rest; highlights to 2pt accent on hover or drag.
    #[default]
    HairlineGlow,
    /// Quiet hairline at rest; reveals a centered vertical pill grip on hover/drag.
    PillHandle,
    /// Hairline never changes visually — only the horizontal resize cursor signals drag.
    MinimalCursor,
}

impl SidebarResizeEdge {
    pub const ALL: [Self; 3] = [Self::HairlineGlow, Self::PillHandle, Self::MinimalCursor];

    pub const fn label(self) -> &'static str {
        match self {
            Self::HairlineGlow => "Accent · Highlight",
            Self::PillHandle => "Pill · Handle",
            Self::MinimalCursor => "Minimal · Cursor",
        }
    }
}

/// Complete resolved sidebar configuration composed from `ModeLook` + `SharedElements`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SidebarStyle {
    pub ground: SidebarGround,
    pub motion: SidebarMotion,
    pub collapsed_access: CollapsedAccess,
    pub resize_edge: SidebarResizeEdge,
}

/// Smoothly animated scalar channel supporting custom motion curves (`PushSlide`,
/// `OverlayDrawer`, `SpringReveal`, `Instant`) and continuous mid-flight reversal.
#[derive(Clone, Copy, Debug)]
pub struct SidebarAnim {
    pub value: f32,
    start_val: f32,
    target: f32,
    start_time: f64,
    initialized: bool,
}

impl Default for SidebarAnim {
    fn default() -> Self {
        Self::settled(1.0)
    }
}

impl SidebarAnim {
    pub const fn settled(value: f32) -> Self {
        Self { value, start_val: value, target: value, start_time: 0.0, initialized: false }
    }

    /// Advance toward `target` at frame timestamp `now`. Returns `(value, still_moving)`.
    pub fn step(&mut self, target: f32, now: f64, motion: SidebarMotion) -> (f32, bool) {
        if !self.initialized {
            self.initialized = true;
            self.value = target;
            self.start_val = target;
            self.target = target;
            self.start_time = now;
            return (self.value, false);
        }
        if (self.target - target).abs() > 0.001 {
            self.start_val = self.value;
            self.target = target;
            self.start_time = now;
        }
        let dur = motion.duration_secs();
        if dur <= 0.0001 {
            self.value = self.target;
            return (self.value, false);
        }
        let elapsed = ((now - self.start_time) as f32).max(0.0);
        if elapsed >= dur {
            self.value = self.target;
            return (self.value, false);
        }
        let e = motion.ease(elapsed / dur);
        self.value = self.start_val + (self.target - self.start_val) * e;
        (self.value, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_anim_eases_and_reverses_continuously_without_jumping() {
        let mut anim = SidebarAnim::settled(1.0);
        // First call snaps without animating
        let (v0, m0) = anim.step(1.0, 0.0, SidebarMotion::PushSlide);
        assert!((v0 - 1.0).abs() < 0.001 && !m0);

        // Start closing
        let (v1, m1) = anim.step(0.0, 1.0, SidebarMotion::PushSlide);
        assert!(m1);
        assert!((v1 - 1.0).abs() < 0.001);

        // Mid-flight at +0.08s
        let (vmid, mmid) = anim.step(0.0, 1.08, SidebarMotion::PushSlide);
        assert!(mmid);
        assert!(vmid > 0.05 && vmid < 0.95);

        // Reverse direction mid-flight -> must start seamlessly from `vmid`
        let (vrev, mrev) = anim.step(1.0, 1.08, SidebarMotion::PushSlide);
        assert!(mrev);
        assert!((vrev - vmid).abs() < 0.001);

        // Settles cleanly at 1.0
        let (vend, mend) = anim.step(1.0, 1.40, SidebarMotion::PushSlide);
        assert!(!mend);
        assert!((vend - 1.0).abs() < 0.001);

        // Instant snaps immediately
        let (vinst, minst) = anim.step(0.0, 2.0, SidebarMotion::Instant);
        assert!(!minst);
        assert!((vinst - 0.0).abs() < 0.001);
    }
}
