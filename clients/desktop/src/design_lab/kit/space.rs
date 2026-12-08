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
