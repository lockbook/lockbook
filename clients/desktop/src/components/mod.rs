//! Lockbook desktop **component library**.
//!
//! Layers:
//! - [`kit`] — design-system tokens, elements, and components
//! - [`foundation`] — space, color, type, layout (measure+place), interact, chrome, `ds`
//! - [`atoms`] — button, chip, field, file row, nav, person, …
//! - [`compounds`] — form, sheet, list, scroll, menu, tips
//! - [`domain`] — app-shaped multi-caller surfaces (sticky tree, pins, tabs, …)
//!
//! Prefer `crate::components::…` (or re-exports below) over reaching into
//! submodules unless needed.

pub mod atoms;
pub mod compounds;
pub mod domain;
pub mod foundation;
pub mod kit;

pub use foundation::{
    FG_HOVER, FG_PRESS, FixedPadContent, ModePreference, ROW_H, Radius, STROKE_HAIRLINE, Space,
    Spacer, Theme, ThemeExt, ThemeFamily, TypeRole, claim, control_height, display_file_name, ds,
    file_row_icon, install, overlay_shadow, paint_plate_shadow, phosphor,
    phosphor_ui_font_id, pin_shadow, place_at, plate_content_shadow, remaining_height, sense_click,
    set_mode_preference, set_system_accent_colors, set_theme_accent, set_theme_contrast,
    set_theme_family, set_use_system_accent, shortcut_enter, shortcut_esc, shortcut_return,
    shortcut_s, system_accent_colors, tab_icon, theme_family, ui_width, with_h_pad, with_pad_fit,
};

pub use atoms::{
    Button, Chip, ChipHue, EqualCells, Field, NavItem, PersonRow, PersonTone, icon_button,
    measure_file_name, paint_file_name, person_row_height, segmented, segmented_h,
};

pub use compounds::{
    LIST_PAD, SheetFooterOpts, ack_row, centered_sheet_origin, fixed_height_list, footnote,
    form_group, form_picker, form_row, form_row_detail, form_segmented, form_segmented_detail,
    form_toggle,
    form_toggle_detail, form_value, section_label, sheet_band, sheet_band_centered, sheet_dim,
    sheet_equal_row, sheet_footer, sheet_panel_fit, sheet_panel_fixed, sheet_title,
    sheet_title_muted,
};
pub use domain::{show_sync_footer, show_tree};

pub mod interact {
    pub use super::foundation::interact::*;
}
