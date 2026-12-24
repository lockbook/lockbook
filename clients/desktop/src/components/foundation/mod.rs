//! Theme, layout, interact, chrome metrics — no product surfaces.
//!
//! Tokens and layout live in [`workspace_rs::style`]; this module re-exports
//! them and keeps desktop-only install ([`style`]) and the Design System bridge
//! ([`ds`]).

pub use workspace_rs::style::{chrome, color, interact, layout, space, spacer, typography};
#[allow(unused_imports)]
pub use workspace_rs::style::{overlay, tree_metrics};

pub mod ds;
pub mod menu;
pub mod overlay_host;
pub mod scroll_host;
pub mod style;
pub(crate) mod text_paint;
pub mod ui_host;

/// Phosphor icon codepoints — re-exports `workspace_rs::style::phosphor` plus
/// desktop-only shell glyphs.
pub mod phosphor {
    pub use workspace_rs::style::phosphor::*;

    /// `ph-paperclip` (regular) — Note attachments trigger & drop cue.
    pub const PAPERCLIP: &str = "\u{e39a}";
    /// Folder files grid (`ph-squares-four`).
    pub const SQUARES_FOUR: &str = "\u{e464}";
    /// Archive box (`ph-archive`, IcoMoon 2.1).
    pub const ARCHIVE: &str = "\u{e00c}";
    /// Plus glyph (`ph-plus`).
    pub const PLUS: &str = "\u{e3d4}";
    /// Simple link glyph (`ph-link-simple`, Phosphor 2.1 IcoMoon PUA).
    pub const LINK_SIMPLE: &str = "\u{e2e6}";
    /// Eye / Quick-Look glyph (`ph-eye`, Phosphor 2.1 IcoMoon PUA).
    pub const EYE: &str = "\u{e220}";
}

pub use style::{
    ModePreference, ThemeFamily, install, set_mode_preference, set_system_accent_colors,
    set_theme_accent, set_theme_contrast, set_theme_family, set_use_system_accent,
    system_accent_colors, theme_family,
};
pub use workspace_rs::style::LIST_PAD;
pub use workspace_rs::style::ROW_H;
pub use workspace_rs::style::Space;
pub use workspace_rs::style::Spacer;
pub use workspace_rs::style::TypeRole;
pub use workspace_rs::style::sense_click;
pub use workspace_rs::style::{FG_HOVER, FG_PRESS, Theme, ThemeExt};
pub use workspace_rs::style::{
    FixedPadContent, claim, place_at, remaining_height, ui_width, with_h_pad, with_pad_fit,
};
pub use workspace_rs::style::{
    Radius, STROKE_HAIRLINE, control_height, display_file_name, file_row_icon, overlay_shadow,
    paint_plate_shadow, phosphor_ui_font_id, pin_shadow, plate_content_shadow, shortcut_enter,
    shortcut_esc, shortcut_return, shortcut_s, tab_icon,
};
