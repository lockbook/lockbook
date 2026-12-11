//! Shared design system: space, color, type, layout, and controls.
//!
//! Desktop re-exports this crate as `components::{foundation, atoms}` so the
//! shell and workspace chrome (landing, editors) paint from one set of tokens.

pub mod button;
pub mod chrome;
pub mod color;
pub mod context_menu;
pub mod field;
pub mod file_name;
pub mod file_row;
pub mod folder_pick;
pub mod interact;
pub mod island;
pub mod layout;
pub mod list_chrome;
pub mod motion;
pub mod overlay;
pub mod overlay_scroll;
pub mod pill;
pub mod segmented;
pub mod sheet;
pub mod space;
pub mod spacer;
pub mod sticky;
pub mod swatches;
pub mod tip;
pub mod tree_metrics;
pub mod typography;

pub use chrome::{
    ANIM_MAX_SECS, CHROME_BAND_GLYPH, CHROME_BAND_H, DRAG_OPACITY, DROP_LINE_REACH, EDGE_FADE,
    HOVER_ANIM_SECS, Radius, STROKE_HAIRLINE, TOGGLE_ANIM_SECS, canvas_overlay_frame,
    control_height, control_icon_hit, display_file_name, file_row_icon, fit_outside_stroke_fill,
    loading_indicator, message_indicator, overlay_shadow, paint_doc_border, paint_drop_line,
    paint_fade, paint_inset_shadow, paint_plate, paint_plate_shadow, paint_plate_stroke, phosphor,
    phosphor_font_id, phosphor_ui_font_id, pin_shadow, plate_content, plate_content_shadow,
    shortcut_cmd_i, shortcut_cmd_n, shortcut_cmd_o, shortcut_enter, shortcut_esc, shortcut_return,
    shortcut_s, tab_icon,
};
pub use color::{FG_HOVER, FG_PRESS, Theme, ThemeExt};
pub use file_row::{
    crumb_label, ellipsize_path, ellipsize_path_tail, home_crumb, parent_crumbs, path_crumbs,
};
pub use interact::{
    canvas_selected_fills, control_cursor, interact_fill, interact_fill_response, link_cursor,
    pointer_on, quiet_canvas_fills, quiet_secondary_fills, sense_click,
};
pub use layout::{
    FixedPadContent, claim, origin, place_at, remaining_height, ui_width, with_h_pad,
    with_h_pad_in, with_pad_fit,
};
pub use overlay::handle_toggle_shortcut;
pub use pill::{Pill, PillLead};
pub use space::Space;
pub use spacer::Spacer;
pub use spacer::{begin_record as begin_spacer_record, take_record as take_spacer_record};
pub use tree_metrics::ROW_H;
pub use typography::TypeRole;

pub use button::{
    Button, icon_button, icon_button_glyph, icon_button_hit, icon_button_mark, icon_plate,
};
pub use field::Field;
pub use file_name::{measure as measure_file_name, paint_body as paint_file_name};
pub use file_row::FileRow;
pub use segmented::{segmented, segmented_h, segmented_width};

pub use folder_pick::{
    FolderSheetOut, expand_ancestors_of, folder_tree_default_height, folder_tree_scroll_key,
    is_forbidden_move_dest, is_strict_ancestor, show_folder_sheet, show_folder_tree,
    show_folder_tree_plate,
};
pub use list_chrome::{LIST_PAD, SECTION_GAP, SECTION_HEAD_GAP, paint_list_section};
pub use motion::{SURFACE_SECS, SurfaceMotion, snap_surface_motion, surface_motion};
pub use overlay_scroll::{SIDEBAR_RESIZING_LATCH, with_overlay_scroll};
pub use sheet::{
    SheetFooter, SheetFooterOpts, sheet_dim, sheet_footer, sheet_panel, sheet_panel_fit,
    sheet_panel_fixed, sheet_title, sheet_title_muted,
};
pub use sticky::{
    FlatRow, RowGeom, Stuck, TreeRowChrome, ancestor_at_depth, flatten, folder_has_flat_child,
    paint_sticky_viewport, paint_tree_file_row, row_type_icon, sticky_band_above, sticky_layout,
};
pub use tip::{
    TIP_MARGIN, card_shown, dismiss_tip, tip_card_beside_left, tip_card_placed, tip_card_reachable,
    tip_text,
};
