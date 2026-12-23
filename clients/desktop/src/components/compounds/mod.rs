//! Multi-atom patterns: form, sheet chrome, lists, scroll, menus, tips.

pub use workspace_rs::style::tip;
pub mod form;
pub mod list_chrome;
pub mod scroll;
pub mod sheet;
pub use form::{
    ack_row, footnote, form_group, form_picker, form_row, form_row_detail, form_segmented,
    form_segmented_detail, form_toggle, form_toggle_detail, form_value, section_label,
};
pub use list_chrome::LIST_PAD;
pub use scroll::fixed_height_list;
pub use sheet::{
    SheetFooterOpts, centered_sheet_origin, sheet_band, sheet_band_centered, sheet_dim,
    sheet_equal_row, sheet_footer, sheet_panel_fit, sheet_panel_fixed, sheet_title,
    sheet_title_muted,
};
pub use tip::tip_text;
