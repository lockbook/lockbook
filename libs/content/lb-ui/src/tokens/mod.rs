//! Tier 0 — Foundations: Color, Space & Radii, Typography, Icon, and Surface.

pub mod color;
pub mod file_icon;
pub mod icon;
pub mod space;
pub mod surface;
pub mod typography;

pub use color::{
    Accent, ColorSystem, Contrast, Hue, HuePalette, ModePole, NeutralPalette, Scale12, ThemeSeed,
};
pub use file_icon::{FileIcon, FileIconTone, paint_file_icon};
pub use icon::{IconVariant, measure_icon, paint_icon_centered, register_icon_fonts};
pub use space::{
    Radii, Space, stable_centered_column_rect, stable_centered_column_x, stable_content_center_x,
};
pub use surface::{
    SurfaceGround, contact_shadow, hairline, lerp_color, paint_card, paint_focus_halo,
    tactile_shadow,
};
pub use typography::{
    FontMetrics, Ink, MeasuredText, SHORTCUT_TOKEN_GAP, ShapedShortcut, ShapedText, TextRole,
    Weight, shape_colored, shape_custom, shape_family, shape_rich, shape_role, shape_role_scaled,
    shape_shortcut_token, shortcut_tokens,
};
