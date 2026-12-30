//! Lockbook desktop **component library**.
//!
//! Layers:
//! - [`foundation`] — space, color, type, layout (measure+place), interact, chrome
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

pub use foundation::{
    ACCENTS, FixedPadContent, HOVER, ModePreference, PRESS, ROW_H, Radius, STROKE_HAIRLINE, Space,
    Spacer, Theme, ThemeExt, ThemeFamily, TypeRole, claim, control_height, display_file_name,
    file_row_icon, handle_toggle_shortcut, install, origin, overlay_frame, own_fill_frame,
    paint_plate_shadow, phosphor, phosphor_font_id, phosphor_ui_font_id, place_at,
    plate_content_plain, remaining_height, sense_click, set_black_background, set_mode_preference,
    set_theme_accent, set_theme_family, shortcut_enter, shortcut_esc, shortcut_return, shortcut_s,
    tab_icon, theme_family, ui_width, with_h_pad, with_h_pad_in, with_pad_fit,
};
#[cfg(test)]
pub use foundation::{begin_spacer_record, take_spacer_record};

pub use atoms::{
    Button, Chip, ChipHue, EqualCells, Field, FileRow, NavItem, PersonRow, PersonTone,
    QuietChipAlign, QuietChipLabel, icon_button, icon_button_glyph, icon_button_hit, icon_plate,
    measure_file_name, paint_file_name, person_row_height, quiet_chip, quiet_chip_height,
    quiet_chip_labeled_min_width, segmented, segmented_h,
};

pub use compounds::{
    LIST_PAD, SECTION_GAP, SECTION_HEAD_GAP, SheetFooterOpts, TIP_MARGIN, ack_row,
    fixed_height_list, footnote, form_group, form_picker, form_row, form_row_detail,
    form_segmented, form_toggle, form_toggle_detail, form_value, paint_list_section, section_label,
    sheet_band, sheet_band_centered, sheet_dim, sheet_equal_row, sheet_footer, sheet_panel_fit,
    sheet_panel_fixed, sheet_title, sheet_title_muted, tip_card_placed, tip_text,
    with_overlay_scroll,
};
pub use domain::{show_recents, show_shared, show_sync_footer, show_tree};

pub mod interact {
    pub use super::foundation::interact::*;
}
pub mod context_menu {
    pub use workspace_rs::style::context_menu::*;
}
