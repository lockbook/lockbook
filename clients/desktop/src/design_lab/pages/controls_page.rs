//! Controls, menus & settings workbench (`LabPage::Controls`).
//!
//! Every specimen on this page is the real control from [`crate::design_lab::kit::controls`],
//! resolved from the tokens chosen on the Elements, Buttons, and Inputs pages.
//! The option rows here cover only what those pages cannot decide:
//!
//! - `01 · VALUE CONTROLS` — what "on" binds to, shape, switch state cue, and
//!   segmented structure, with a state matrix (off / on / mixed / disabled / focus).
//! - `02 · PICKERS` — a select's closed face and how a color is offered and
//!   marked, on live pickers that drive the lab's real mode, theme, and accent.
//! - `03 · MENUS` — highlight, icons, checked rows, and density on live menus
//!   with 1-level submenus.
//! - `04 · EDITOR FORMATTING` — where formatting lives without a toolbar.

use egui::{CursorIcon, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::scaffold::{captioned, context_label, option_list, section_head};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, Emphasis, activated};
use crate::design_lab::kit::color::{Accent, ColorSystem, Hue};
use crate::design_lab::kit::controls::{
    CheckState, ControlStyle, Ctl, EditorFormatSurface, HAlign, MenuCheck, MenuDensity, MenuEntry,
    MenuHighlight, MenuIconStyle, MenuMotion, PickerTrigger, SWITCH_H, SWITCH_W, SegmentedStyle,
    SwatchCue, SwatchLayout, SwatchShape, SwitchCue, ValueInk, ValueShape, checkbox, line,
    measure_menu_height, menu_width, overlay_radius, paint_menu_at, paint_menu_specimen,
    picker_trigger, picker_trigger_width, radio, segmented, swatch_group, switch,
};
use crate::design_lab::kit::input::InputStyle;
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::surface_box;
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};
use crate::design_lab::lab_settings::{
    LabSetting, accent_control, accent_swatch, appearance_picker, font_picker, swatch_name,
    theme_picker,
};

pub enum ControlsPageAction {
    None,
    SwitchMode(Mode),
    CopyModeToOther,
    /// A settings-plate row changed one of the lab's real global settings.
    Lab(LabSetting),
}

#[derive(Clone, Debug)]
struct ControlsDemoState {
    // 03 · Menus
    flat_tab_menu: bool,
    file_pinned: bool,
    menu_action_log: String,

    // 04 · Editor formatting
    selection_active: bool,
    block_kind_idx: usize,
    turn_into_open: bool,
    fmt_bold: bool,
    fmt_italic: bool,
    fmt_strike: bool,
    fmt_code: bool,
    fmt_highlight: bool,
    fmt_link: bool,
    editor_ctx_open: bool,
    editor_ctx_pos: Option<Pos2>,
    editor_status: String,
}

impl Default for ControlsDemoState {
    fn default() -> Self {
        Self {
            flat_tab_menu: false,
            file_pinned: true,
            menu_action_log: "Hover a ▸ row to open its submenu, or click an action.".into(),

            selection_active: true,
            block_kind_idx: 0,
            turn_into_open: false,
            fmt_bold: true,
            fmt_italic: false,
            fmt_strike: false,
            fmt_code: false,
            fmt_highlight: false,
            fmt_link: false,
            editor_ctx_open: false,
            editor_ctx_pos: None,
            editor_status: "Click the phrase to select it · right-click for the menu".into(),
        }
    }
}

const BLOCK_KINDS: &[(&str, &str, &str)] = &[
    ("blk_p", "Paragraph", phosphor::TEXT_AA),
    ("blk_h1", "Heading 1", phosphor::TEXT_H_ONE),
    ("blk_h2", "Heading 2", phosphor::HASH),
    ("blk_quote", "Quote", phosphor::QUOTES),
    ("blk_ul", "Bullet list", phosphor::LIST_BULLETS),
    ("blk_task", "Task list", phosphor::CHECK_SQUARE),
    ("blk_code", "Code block", phosphor::CODE_BLOCK),
];

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    ctrl_style: &mut ControlStyle, mode_override: Option<Mode>, left_x: f32, col_w: f32,
) -> ControlsPageAction {
    let mut action = ControlsPageAction::None;
    let el = btn_style.elements;

    let state_id = ui.make_persistent_id("design_lab_controls_demo_state");
    let mut st = ui.ctx().data(|d| {
        d.get_temp::<ControlsDemoState>(state_id)
            .unwrap_or_default()
    });

    paint_role(
        ui,
        cs,
        TextRole::Display,
        Ink::Primary,
        Some(Weight::Strong),
        "Controls & Menus",
        col_w,
        1,
    );
    vgap(ui, Space::S12);
    let prose_w =
        (measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false)
            * 62.0)
            .min(col_w);
    paint_role(
        ui,
        cs,
        TextRole::Prose,
        Ink::Secondary,
        None,
        "Small choices, made often. These controls inherit colors, corners, and edges from earlier pages so they read at a glance and menus stay shallow.",
        prose_w,
        4,
    );
    vgap(ui, Space::S16);

    // Per-mode polarity strip
    let other = match cs.mode {
        Mode::Dark => Mode::Light,
        Mode::Light => Mode::Dark,
    };
    let name_of = |m: Mode| match m {
        Mode::Dark => "Dark",
        Mode::Light => "Light",
    };
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S12.pts(),
        el.corner.surface_radius(),
        cs.neutral.subtle_bg(),
        cs.neutral.border_subtle(),
        |ui, w_in| {
            ui.horizontal(|ui| {
                ui.set_width(w_in);
                let msg = format!(
                    "Viewing {} · control options are shared by both modes",
                    name_of(cs.mode)
                );
                paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, &msg, w_in - 230.0, 1);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                    let copy_lbl = format!("Copy look to {}", name_of(other));
                    let b_copy = Button::ghost(cs, &copy_lbl)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id("ctrl_copy_mode"))
                        .show(ui);
                    if activated(&b_copy) {
                        action = ControlsPageAction::CopyModeToOther;
                    }
                    let sw_lbl = format!("Switch to {}", name_of(other));
                    let b_sw = Button::secondary(cs, &sw_lbl)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id("ctrl_flip_mode"))
                        .show(ui);
                    if activated(&b_sw) {
                        action = ControlsPageAction::SwitchMode(other);
                    }
                });
            });
        },
    );

    vgap(ui, Space::S32);

    // 01 · VALUE CONTROLS
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · VALUE CONTROLS",
        "Switch, checkbox, radio, slider, segmented — one \"on\" ink, one shape",
    );
    show_value_options(ui, cs, btn_style, input_style, ctrl_style, col_w);
    vgap(ui, Space::S16);
    show_state_matrix(ui, &Ctl::new(cs, btn_style, input_style, *ctrl_style), col_w);

    vgap(ui, Space::S32);

    // 02 · PICKERS
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · PICKERS",
        "Choosing one of several: a select's closed face, and how a color is offered and marked",
    );
    show_picker_options(ui, cs, btn_style, input_style, ctrl_style, col_w);
    vgap(ui, Space::S16);
    if let Some(setting) = show_live_pickers(
        ui,
        &Ctl::new(cs, btn_style, input_style, *ctrl_style),
        mode_override,
        col_w,
    ) {
        action = ControlsPageAction::Lab(setting);
    }

    vgap(ui, Space::S32);

    // 03 · MENUS
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · MENUS",
        "Highlight, icons, checked rows, and density on live menus",
    );
    show_menu_options(ui, cs, btn_style, input_style, ctrl_style, col_w);
    vgap(ui, Space::S16);
    show_context_menu_lab(ui, &Ctl::new(cs, btn_style, input_style, *ctrl_style), &mut st, col_w);

    vgap(ui, Space::S32);

    // 04 · EDITOR FORMATTING
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · EDITOR FORMATTING",
        "No permanent toolbar: a selection bubble, context submenus, or both",
    );
    show_editor_styling_demo(ui, cs, btn_style, input_style, ctrl_style, &mut st, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
    action
}

// ---------------------------------------------------------------------------
// Option specimens
// ---------------------------------------------------------------------------

/// Lay out real controls left-to-right, centered in `rect`.
fn specimen<R>(ui: &mut Ui, rect: Rect, size: egui::Vec2, add: impl FnOnce(&mut Ui) -> R) -> R {
    let sub = Rect::from_center_size(rect.center(), size);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(sub)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing = vec2(Space::S12.pts(), 0.0);
    add(&mut child)
}

// ---------------------------------------------------------------------------
// 01 · Value controls
// ---------------------------------------------------------------------------

fn show_value_options(
    ui: &mut Ui, cs: &ColorSystem, btn: ButtonStyle, input: InputStyle, ctrl: &mut ControlStyle,
    col_w: f32,
) {
    option_list(ui, cs, btn.elements, col_w, |ui, list| {
        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        let cluster_w = SWITCH_W + 16.0 * 2.0 + Space::S12.pts() * 2.0;

        list.choice(
            ui,
            "On-state ink",
            "Which token \"on\" uses",
            92.0,
            &mut ctrl.value_ink,
            &captioned(ValueInk::ALL, ValueInk::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { value_ink: opt, ..base.ctrl });
                specimen(ui, rect, vec2(cluster_w, 24.0), |ui| {
                    let mut on = true;
                    let a = switch(ui, &c, ui.make_persistent_id(("ink_sw", opt)), &mut on);
                    let b = checkbox(
                        ui,
                        &c,
                        ui.make_persistent_id(("ink_cb", opt)),
                        CheckState::Checked,
                        "",
                    );
                    let d = radio(ui, &c, ui.make_persistent_id(("ink_rd", opt)), true, "");
                    a || b || d
                })
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Shape",
            "Round, or the corner ramp",
            92.0,
            &mut ctrl.value_shape,
            &captioned(ValueShape::ALL, ValueShape::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { value_shape: opt, ..base.ctrl });
                specimen(ui, rect, vec2(SWITCH_W * 2.0 + 16.0 + 24.0, 24.0), |ui| {
                    let (mut off, mut on) = (false, true);
                    let a = switch(ui, &c, ui.make_persistent_id(("shape_off", opt)), &mut off);
                    let b = switch(ui, &c, ui.make_persistent_id(("shape_on", opt)), &mut on);
                    let d = checkbox(
                        ui,
                        &c,
                        ui.make_persistent_id(("shape_cb", opt)),
                        CheckState::Checked,
                        "",
                    );
                    a || b || d
                })
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Switch cue",
            "State beyond color",
            92.0,
            &mut ctrl.switch_cue,
            &captioned(SwitchCue::ALL, SwitchCue::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { switch_cue: opt, ..base.ctrl });
                specimen(ui, rect, vec2(SWITCH_W * 2.0 + 12.0, SWITCH_H), |ui| {
                    let (mut off, mut on) = (false, true);
                    let a = switch(ui, &c, ui.make_persistent_id(("cue_off", opt)), &mut off);
                    let b = switch(ui, &c, ui.make_persistent_id(("cue_on", opt)), &mut on);
                    a || b
                })
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Segmented",
            "2–4 inline options",
            92.0,
            &mut ctrl.segmented,
            &captioned(SegmentedStyle::ALL, SegmentedStyle::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { segmented: opt, ..base.ctrl });
                specimen(ui, rect, vec2(148.0, 28.0), |ui| {
                    let mut sel = 1;
                    segmented(
                        ui,
                        &c,
                        ui.make_persistent_id(("seg_spec", opt)),
                        &["Sys", "Light", "Dark"],
                        &mut sel,
                    )
                })
            },
        );
    });
}

/// Every value control in each state it can be in, painted by the real
/// primitives so the matrix can never drift from what ships.
fn show_state_matrix(ui: &mut Ui, c: &Ctl, col_w: f32) {
    let cs = c.cs;
    let el = c.el();
    context_label(ui, cs, "States", "hover and press any cell");
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S16.pts(),
        el.corner.surface_radius(),
        el.surface.card_fill(cs),
        cs.neutral.border_subtle(),
        |ui, w_in| {
            let c = c.on_card();
            const COLS: [&str; 6] = ["Off", "On", "Mixed", "Disabled", "Disabled on", "Focus"];
            let label_w = 104.0;
            let cell_w = ((w_in - label_w) / COLS.len() as f32).floor();
            let cell = |row: Rect, col: usize| {
                Rect::from_min_size(
                    pos2(row.left() + label_w + col as f32 * cell_w, row.top()),
                    vec2(cell_w, row.height()),
                )
            };

            let (head, _) = ui.allocate_exact_size(vec2(w_in, 20.0), Sense::hover());
            for (i, name) in COLS.iter().enumerate() {
                let r = cell(head, i);
                line(
                    ui,
                    name,
                    10.5,
                    14.0,
                    Weight::Regular,
                    cs.muted_text,
                    r.center().x,
                    r.center().y,
                    cell_w,
                    true,
                    HAlign::Center,
                );
            }

            #[derive(Clone, Copy, PartialEq)]
            enum Kind {
                Switch,
                Checkbox,
                Radio,
            }
            for (name, kind) in
                [("Switch", Kind::Switch), ("Checkbox", Kind::Checkbox), ("Radio", Kind::Radio)]
            {
                let (r, _) = ui.allocate_exact_size(vec2(w_in, 1.0), Sense::hover());
                ui.painter().hline(
                    r.left()..=r.right(),
                    r.center().y,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                );
                let (row, _) = ui.allocate_exact_size(vec2(w_in, 40.0), Sense::hover());
                line(
                    ui,
                    name,
                    TextRole::Ui.size(),
                    TextRole::Ui.line_height(),
                    Weight::Regular,
                    cs.neutral.text_high(),
                    row.left(),
                    row.center().y,
                    label_w,
                    false,
                    HAlign::Left,
                );
                // (column, on, mixed, disabled, focus)
                let states = [
                    (0, false, false, false, false),
                    (1, true, false, false, false),
                    (2, true, true, false, false),
                    (3, false, false, true, false),
                    (4, true, false, true, false),
                    (5, true, false, false, true),
                ];
                for (col, on, mixed, disabled, focus) in states {
                    if mixed && kind != Kind::Checkbox {
                        continue;
                    }
                    let c = c.disabled(disabled).focused(focus);
                    let id = ui.make_persistent_id(("state_cell", name, col));
                    let size = match kind {
                        Kind::Switch => vec2(SWITCH_W, SWITCH_H),
                        Kind::Checkbox | Kind::Radio => vec2(16.0, 24.0),
                    };
                    specimen(ui, cell(row, col), size, |ui| match kind {
                        Kind::Switch => {
                            let mut v = on;
                            switch(ui, &c, id, &mut v);
                        }
                        Kind::Checkbox => {
                            let state = match (on, mixed) {
                                (_, true) => CheckState::Indeterminate,
                                (true, false) => CheckState::Checked,
                                (false, false) => CheckState::Unchecked,
                            };
                            checkbox(ui, &c, id, state, "");
                        }
                        Kind::Radio => {
                            radio(ui, &c, id, on, "");
                        }
                    });
                }
            }
        },
    );
}

// ---------------------------------------------------------------------------
// 02 · Pickers
// ---------------------------------------------------------------------------

fn show_picker_options(
    ui: &mut Ui, cs: &ColorSystem, btn: ButtonStyle, input: InputStyle, ctrl: &mut ControlStyle,
    col_w: f32,
) {
    option_list(ui, cs, btn.elements, col_w, |ui, list| {
        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        let pole = match cs.mode {
            Mode::Dark => cs.seed.dark,
            Mode::Light => cs.seed.light,
        };
        list.choice(
            ui,
            "Select trigger",
            "A closed select's face",
            92.0,
            &mut ctrl.picker,
            &captioned(PickerTrigger::ALL, PickerTrigger::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { picker: opt, ..base.ctrl });
                let w = picker_trigger_width(ui, &c, cs.seed.name, true);
                specimen(ui, rect, vec2(w, 28.0), |ui| {
                    picker_trigger(
                        ui,
                        &c,
                        ui.make_persistent_id(("picker_spec", opt)),
                        cs.seed.name,
                        Some((pole.canvas, pole.ink)),
                        false,
                    )
                    .1
                })
            },
        );

        // Color choice: the same accents, in three layouts, shapes, and cues.
        const SPECIMEN_ACCENTS: [Accent; 4] =
            [Accent::Ink, Accent::Blue, Accent::Green, Accent::Red];
        let swatch_cell =
            |c: &Ctl| if c.ctrl.swatch_shape == SwatchShape::Sample { 34.0 } else { 26.0 };
        let swatch_spec = |ui: &mut Ui, c: &Ctl, rect: Rect, tag: &'static str| {
            let swatches = SPECIMEN_ACCENTS.map(|accent| accent_swatch(c, accent));
            specimen(ui, rect, vec2(swatch_cell(c) * 4.0, 24.0), |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let mut chosen = 1;
                swatch_group(ui, c, ui.make_persistent_id(tag), &swatches, &mut chosen)
            })
        };

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Color choice",
            "Where the options live",
            92.0,
            &mut ctrl.swatch_layout,
            &captioned(SwatchLayout::ALL, SwatchLayout::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let c = base.on_fill(card.fill);
                let swatches = SPECIMEN_ACCENTS.map(|accent| accent_swatch(&c, accent));
                let blue = accent_swatch(&c, Accent::Blue).solid;
                match opt {
                    SwatchLayout::Row => swatch_spec(ui, &c, rect, "layout_row"),
                    SwatchLayout::Named => {
                        let w = swatch_cell(&c) * 4.0 + 44.0;
                        specimen(ui, rect, vec2(w, 28.0), |ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                            swatch_name(ui, &c, "Blue");
                            let mut chosen = 1;
                            swatch_group(
                                ui,
                                &c,
                                ui.make_persistent_id("layout_named"),
                                &swatches,
                                &mut chosen,
                            )
                        })
                    }
                    SwatchLayout::Select => {
                        let w = picker_trigger_width(ui, &c, "Blue", true);
                        specimen(ui, rect, vec2(w, 28.0), |ui| {
                            picker_trigger(
                                ui,
                                &c,
                                ui.make_persistent_id("layout_select"),
                                "Blue",
                                Some((blue, blue)),
                                false,
                            )
                            .1
                        })
                    }
                }
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Swatch shape",
            "What one color looks like",
            92.0,
            &mut ctrl.swatch_shape,
            &captioned(SwatchShape::ALL, SwatchShape::label),
            |ui, card, opt| {
                let c = base
                    .on_fill(card.fill)
                    .with(ControlStyle { swatch_shape: opt, ..base.ctrl });
                let tag = match opt {
                    SwatchShape::Dot => "shape_dot",
                    SwatchShape::Chip => "shape_chip",
                    SwatchShape::Sample => "shape_sample",
                };
                swatch_spec(ui, &c, card.preview_rect, tag)
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Chosen swatch",
            "How the pick is marked",
            92.0,
            &mut ctrl.swatch_cue,
            &captioned(SwatchCue::ALL, SwatchCue::label),
            |ui, card, opt| {
                let c = base
                    .on_fill(card.fill)
                    .with(ControlStyle { swatch_cue: opt, ..base.ctrl });
                let tag = match opt {
                    SwatchCue::Ring => "cue_ring",
                    SwatchCue::Check => "cue_check",
                    SwatchCue::Plate => "cue_plate",
                };
                swatch_spec(ui, &c, card.preview_rect, tag)
            },
        );
    });
}

/// The lab's own appearance pickers, live: a segmented choice, a select, a
/// filterable combobox, and the accent control. They are the same controls as
/// the top bar's, so picking here changes the lab.
fn show_live_pickers(
    ui: &mut Ui, c: &Ctl, mode_override: Option<Mode>, col_w: f32,
) -> Option<LabSetting> {
    let cs = c.cs;
    let el = c.el();
    let card = c.on_card();
    let mut picked = None;
    context_label(ui, cs, "Live pickers", "these change the lab for real");
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S16.pts(),
        el.corner.surface_radius(),
        el.surface.card_fill(cs),
        cs.neutral.border_subtle(),
        |ui, w_in| {
            ui.horizontal_wrapped(|ui| {
                ui.set_width(w_in);
                ui.spacing_mut().item_spacing = vec2(Space::S16.pts(), Space::S12.pts());
                let [appearance, theme, font, accent] = ["appearance", "theme", "font", "accent"]
                    .map(|name| ui.make_persistent_id(("ctrl_live_picker", name)));
                let pickers = [
                    appearance_picker(ui, &card, appearance, mode_override, true),
                    theme_picker(ui, &card, theme),
                    font_picker(ui, &card, font),
                    accent_control(ui, &card, accent),
                ];
                picked = pickers.into_iter().flatten().next();
            });
        },
    );
    picked
}

// ---------------------------------------------------------------------------
// 03 · Menus
// ---------------------------------------------------------------------------

fn show_menu_options(
    ui: &mut Ui, cs: &ColorSystem, btn: ButtonStyle, input: InputStyle, ctrl: &mut ControlStyle,
    col_w: f32,
) {
    option_list(ui, cs, btn.elements, col_w, |ui, list| {
        let action_rows = || {
            vec![
                MenuEntry::item("spec_rename", Some(phosphor::PENCIL), true, "Rename…", Some("↵")),
                MenuEntry::item("spec_dup", Some(phosphor::COPY), false, "Duplicate", Some("⌘D")),
                MenuEntry::danger("spec_del", Some(phosphor::TRASH), "Delete…", None),
            ]
        };
        let toggle_rows = || {
            vec![
                MenuEntry::toggle("spec_b", Some(phosphor::TEXT_B), "Bold", Some("⌘B"), true),
                MenuEntry::toggle(
                    "spec_i",
                    Some(phosphor::TEXT_ITALIC),
                    "Italic",
                    Some("⌘I"),
                    false,
                ),
                MenuEntry::toggle("spec_c", Some(phosphor::CODE), "Code", Some("⌘E"), true),
            ]
        };
        // Cards hold a three-row menu at the tallest density so rows never jump.
        let card_h = 3.0 * MenuDensity::Airy.row_h() + 8.0 + 20.0 + 26.0;
        let menu_spec = |ui: &mut Ui,
                         c: &Ctl,
                         rect: Rect,
                         tag: &'static str,
                         entries: &[MenuEntry],
                         rest_hot: Option<usize>| {
            let w = menu_width(ui, c, entries, 164.0).min(rect.width() - 12.0);
            let h = measure_menu_height(entries, c.ctrl.menu_density);
            let origin = pos2(rect.center().x - w * 0.5, rect.center().y - h * 0.5);
            paint_menu_specimen(ui, c, ui.make_persistent_id(tag), origin, w, entries, rest_hot)
        };

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Highlight",
            "The row under the pointer",
            card_h,
            &mut ctrl.menu_highlight,
            &captioned(MenuHighlight::ALL, MenuHighlight::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { menu_highlight: opt, ..base.ctrl });
                let tag = match opt {
                    MenuHighlight::Neutral => "mhl_neutral",
                    MenuHighlight::Selection => "mhl_selection",
                    MenuHighlight::Solid => "mhl_solid",
                };
                menu_spec(ui, &c, rect, tag, &action_rows(), Some(1))
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Icons",
            "Which rows carry one",
            card_h,
            &mut ctrl.menu_icons,
            &captioned(MenuIconStyle::ALL, MenuIconStyle::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { menu_icons: opt, ..base.ctrl });
                let tag = match opt {
                    MenuIconStyle::Muted => "mic_landmarks",
                    MenuIconStyle::Hidden => "mic_hidden",
                    MenuIconStyle::Full => "mic_full",
                };
                menu_spec(ui, &c, rect, tag, &action_rows(), None)
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Checked row",
            "Marking an active toggle",
            card_h,
            &mut ctrl.menu_check,
            &captioned(MenuCheck::ALL, MenuCheck::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { menu_check: opt, ..base.ctrl });
                let tag = match opt {
                    MenuCheck::Leading => "mck_leading",
                    MenuCheck::Trailing => "mck_trailing",
                    MenuCheck::Row => "mck_row",
                };
                menu_spec(ui, &c, rect, tag, &toggle_rows(), None)
            },
        );

        let base = Ctl::new(cs, btn, input, *ctrl).on_card();
        list.choice(
            ui,
            "Density",
            "Row height",
            card_h,
            &mut ctrl.menu_density,
            &captioned(MenuDensity::ALL, MenuDensity::label),
            |ui, card, opt| {
                let rect = card.preview_rect;
                let base = base.on_fill(card.fill);
                let c = base.with(ControlStyle { menu_density: opt, ..base.ctrl });
                let tag = match opt {
                    MenuDensity::Compact => "mden_compact",
                    MenuDensity::Default => "mden_default",
                    MenuDensity::Airy => "mden_airy",
                };
                menu_spec(ui, &c, rect, tag, &action_rows(), None)
            },
        );

        let el = btn.elements;
        list.choice(
            ui,
            "Menu motion",
            "Hover for enter & exit",
            86.0,
            &mut ctrl.menu_motion,
            &captioned(MenuMotion::ALL, MenuMotion::label),
            |ui, card, opt| {
                let r = card.preview_rect;
                let (alpha, dy) = if card.hovered {
                    ui.ctx().request_repaint();
                    let now = ui.ctx().input(|i| i.time);
                    let enter = opt.duration_secs(el).max(0.001) as f64;
                    let exit = opt.exit_secs(el).max(0.001) as f64;
                    let hold = 0.68;
                    let rest_gap = 0.28;
                    let period = enter + hold + exit + rest_gap;
                    let phase = now % period;
                    if opt == MenuMotion::Instant {
                        if phase < enter + hold { (1.0, 0.0) } else { (0.0, 0.0) }
                    } else if phase < enter {
                        opt.enter_sample((phase / enter) as f32)
                    } else if phase < enter + hold {
                        (1.0, 0.0)
                    } else if phase < enter + hold + exit {
                        opt.exit_sample(((phase - enter - hold) / exit) as f32)
                    } else {
                        (0.0, 0.0)
                    }
                } else {
                    (1.0, 0.0)
                };
                let trig = Rect::from_center_size(pos2(r.center().x, r.top() + 14.0), vec2(56.0, 12.0));
                ui.painter().rect_filled(trig, 3.0, cs.neutral.ui_bg());
                ui.painter().rect_stroke(
                    trig,
                    3.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    egui::StrokeKind::Inside,
                );
                if alpha > 0.01 {
                    let menu_r = Rect::from_min_size(
                        pos2(r.center().x - 38.0, trig.bottom() + 4.0 + dy),
                        vec2(76.0, 32.0),
                    );
                    ui.painter().rect_filled(
                        menu_r,
                        5.0,
                        el.surface.card_fill(cs).gamma_multiply(alpha),
                    );
                    let stroke = el.overlay_stroke_with(cs.neutral.border().gamma_multiply(alpha));
                    if stroke != Stroke::NONE {
                        ui.painter().rect_stroke(menu_r, 5.0, stroke, egui::StrokeKind::Inside);
                    }
                    for row in 0..3 {
                        let ly = menu_r.top() + 7.0 + row as f32 * 8.5;
                        let bar = Rect::from_min_size(
                            pos2(menu_r.left() + 8.0, ly),
                            vec2(if row == 1 { 42.0 } else { 54.0 }, 3.5),
                        );
                        let col = if row == 0 {
                            cs.accent().solid().gamma_multiply(0.75 * alpha)
                        } else {
                            cs.neutral.text_low().gamma_multiply(0.35 * alpha)
                        };
                        ui.painter().rect_filled(bar, 1.5, col);
                    }
                }
                false
            },
        );
    });
}

fn show_context_menu_lab(ui: &mut Ui, c: &Ctl, st: &mut ControlsDemoState, col_w: f32) {
    let cs = c.cs;
    let el = c.el();

    ui.horizontal(|ui| {
        ui.set_width(col_w);
        paint_role(
            ui,
            cs,
            TextRole::Caption,
            Ink::Secondary,
            None,
            &st.menu_action_log,
            col_w - 230.0,
            1,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let lbl = if st.flat_tab_menu { "Show grouped tab menu" } else { "Show flat tab menu" };
            let b = Button::secondary(cs, lbl)
                .style(c.btn)
                .size(ButtonSize::Compact)
                .id(ui.make_persistent_id("ctx_ab_tab_btn"))
                .show(ui);
            if activated(&b) {
                st.flat_tab_menu = !st.flat_tab_menu;
            }
        });
    });
    vgap(ui, Space::S12);

    let tab_entries =
        if st.flat_tab_menu { flat_tab_menu_entries() } else { grouped_tab_menu_entries() };
    let file_entries = file_menu_entries(st.file_pinned);
    let density = c.ctrl.menu_density;
    let stage_h = measure_menu_height(&tab_entries, density)
        .max(measure_menu_height(&file_entries, density))
        + 48.0;

    // Menus float over content, so the stage is plain canvas.
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S16.pts(),
        el.corner.surface_radius(),
        cs.neutral.app_bg(),
        cs.neutral.border_subtle(),
        |ui, w_in| {
            let (stage, _) = ui.allocate_exact_size(vec2(w_in, stage_h), Sense::hover());
            let half = (w_in - 20.0) * 0.5;
            // Leave the tab menu room to open its submenus beside it; the file
            // menu's own submenu flips left and paints over the tab menu.
            let right_x = stage.left() + (w_in - 300.0).max(half + 20.0);
            let tab_title = if st.flat_tab_menu {
                "TAB MENU · FLAT, 15 ROWS"
            } else {
                "TAB MENU · GROUPED, 6 ROWS + 2 SUBMENUS"
            };
            for (x, title) in [(stage.left(), tab_title), (right_x, "FILE MENU · 7 ROWS + SUBMENU")]
            {
                line(
                    ui,
                    title,
                    10.5,
                    14.0,
                    Weight::Strong,
                    cs.muted_text,
                    x,
                    stage.top() + 8.0,
                    half,
                    true,
                    HAlign::Left,
                );
            }

            let menu_c = c.on_card();
            let tab_out = paint_menu_at(
                ui,
                &menu_c,
                ui.make_persistent_id("lab_tab_ctx_menu"),
                pos2(stage.left(), stage.top() + 28.0),
                212.0,
                &tab_entries,
                stage.expand(12.0),
            );
            if let Some(lbl) = tab_out.clicked_label {
                st.menu_action_log = format!("Tab menu → {lbl}");
            }

            let file_out = paint_menu_at(
                ui,
                &menu_c,
                ui.make_persistent_id("lab_file_ctx_menu"),
                pos2(right_x, stage.top() + 28.0),
                212.0,
                &file_entries,
                stage.expand(12.0),
            );
            if file_out.clicked_id == Some("fl_pin") {
                st.file_pinned = !st.file_pinned;
            }
            if let Some(lbl) = file_out.clicked_label {
                st.menu_action_log = format!("File menu → {lbl}");
            }
        },
    );
}

fn grouped_tab_menu_entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::item("tab_close", Some(phosphor::X), false, "Close", Some("⌘W")),
        MenuEntry::submenu(
            "tab_close_sub",
            Some(phosphor::TABS),
            "Close Tabs",
            vec![
                MenuEntry::item("tab_close_others", None, false, "Close Others", None),
                MenuEntry::item("tab_close_left", None, false, "Close to the Left", None),
                MenuEntry::item("tab_close_right", None, false, "Close to the Right", None),
                MenuEntry::Separator,
                MenuEntry::item("tab_close_all", None, false, "Close All", Some("⇧⌘W")),
            ],
        ),
        MenuEntry::item("tab_reopen", None, false, "Reopen Closed Tab", Some("⇧⌘T")),
        MenuEntry::Separator,
        MenuEntry::item("tab_reveal", Some(phosphor::FOLDERS), true, "Reveal in Files", None),
        MenuEntry::submenu(
            "tab_file_sub",
            Some(phosphor::DOTS_THREE),
            "File",
            vec![
                MenuEntry::item("tf_rename", Some(phosphor::PENCIL), true, "Rename…", None),
                MenuEntry::item("tf_pin", Some(phosphor::PUSH_PIN), true, "Pin", None),
                MenuEntry::item("tf_move", Some(phosphor::FOLDERS), true, "Move…", None),
                MenuEntry::item("tf_dup", Some(phosphor::COPY), false, "Duplicate", None),
                MenuEntry::Separator,
                MenuEntry::item("tf_share", Some(phosphor::USERS), true, "Share…", None),
                MenuEntry::item("tf_exp", Some(phosphor::DOWNLOAD_SIMPLE), false, "Export…", None),
            ],
        ),
        MenuEntry::item("tab_link", Some(phosphor::LINK), true, "Copy Link", Some("⌥⌘C")),
    ]
}

/// The tab menu as it ships today: every action at the root.
fn flat_tab_menu_entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::item("lt_1", Some(phosphor::X), true, "Close", None),
        MenuEntry::item("lt_2", Some(phosphor::X_CIRCLE), true, "Close Others", None),
        MenuEntry::item("lt_3", Some(phosphor::CARET_LEFT), true, "Close to the Left", None),
        MenuEntry::item("lt_4", Some(phosphor::CARET_RIGHT), true, "Close to the Right", None),
        MenuEntry::item("lt_5", Some(phosphor::TABS), true, "Close All", None),
        MenuEntry::Separator,
        MenuEntry::item("lt_6", Some(phosphor::FOLDERS), true, "Reveal in Files", None),
        MenuEntry::Separator,
        MenuEntry::item("lt_7", Some(phosphor::PENCIL), true, "Rename…", None),
        MenuEntry::item("lt_8", Some(phosphor::PUSH_PIN), true, "Pin", None),
        MenuEntry::item("lt_9", Some(phosphor::FOLDERS), true, "Move…", None),
        MenuEntry::item("lt_10", Some(phosphor::COPY), true, "Duplicate", None),
        MenuEntry::Separator,
        MenuEntry::item("lt_11", Some(phosphor::USERS), true, "Share…", None),
        MenuEntry::item("lt_12", Some(phosphor::LINK), true, "Copy Link", None),
        MenuEntry::item("lt_13", Some(phosphor::DOWNLOAD_SIMPLE), true, "Export…", None),
        MenuEntry::Separator,
        MenuEntry::item("lt_14", Some(phosphor::ARROW_SQUARE_OUT), true, "Reopen Closed Tab", None),
    ]
}

fn file_menu_entries(pinned: bool) -> Vec<MenuEntry> {
    vec![
        MenuEntry::item(
            "fl_newtab",
            Some(phosphor::APP_WINDOW),
            true,
            "Open in New Tab",
            Some("⌘↵"),
        ),
        MenuEntry::toggle("fl_pin", Some(phosphor::PUSH_PIN), "Pinned", None, pinned),
        MenuEntry::Separator,
        MenuEntry::item("fl_rename", Some(phosphor::PENCIL), true, "Rename…", Some("↵")),
        MenuEntry::item("fl_move", Some(phosphor::FOLDERS), true, "Move…", None),
        MenuEntry::submenu(
            "fl_share_sub",
            Some(phosphor::USERS),
            "Share & Export",
            vec![
                MenuEntry::item("fs_share", Some(phosphor::USERS), true, "Share…", None),
                MenuEntry::item("fs_link", Some(phosphor::LINK), true, "Copy Link", None),
                MenuEntry::Separator,
                MenuEntry::item("fs_dup", Some(phosphor::COPY), false, "Duplicate", None),
                MenuEntry::item(
                    "fs_exp",
                    Some(phosphor::DOWNLOAD_SIMPLE),
                    false,
                    "Export Markdown…",
                    None,
                ),
            ],
        ),
        MenuEntry::Separator,
        MenuEntry::danger("fl_del", Some(phosphor::TRASH), "Delete…", Some("⌘⌫")),
    ]
}

// ---------------------------------------------------------------------------
// 04 · Editor formatting
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn show_editor_styling_demo(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    ctrl_style: &mut ControlStyle, st: &mut ControlsDemoState, col_w: f32,
) {
    let el = btn_style.elements;
    let c = Ctl::new(cs, btn_style, input_style, *ctrl_style);

    ui.horizontal(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
        let mut idx = EditorFormatSurface::ALL
            .iter()
            .position(|s| *s == ctrl_style.editor_format)
            .unwrap_or(0);
        let labels = EditorFormatSurface::ALL.map(EditorFormatSurface::label);
        if segmented(ui, &c, ui.make_persistent_id("ed_surface_seg"), &labels, &mut idx) {
            ctrl_style.editor_format = EditorFormatSurface::ALL[idx];
            st.turn_into_open = false;
        }
        let b_sel = Button::secondary(
            cs,
            if st.selection_active { "Clear selection" } else { "Select phrase" },
        )
        .style(btn_style)
        .size(ButtonSize::Compact)
        .id(ui.make_persistent_id("ed_toggle_sel"))
        .show(ui);
        if activated(&b_sel) {
            st.selection_active = !st.selection_active;
            st.turn_into_open = false;
        }
        let b_ctx = Button::secondary(
            cs,
            if st.editor_ctx_open { "Hide context menu" } else { "Open context menu" },
        )
        .style(btn_style)
        .size(ButtonSize::Compact)
        .id(ui.make_persistent_id("ed_toggle_ctx"))
        .show(ui);
        if activated(&b_ctx) {
            st.editor_ctx_open = !st.editor_ctx_open;
            st.editor_ctx_pos = None;
            st.turn_into_open = false;
        }
    });
    vgap(ui, Space::S8);
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &st.editor_status, col_w, 1);
    vgap(ui, Space::S8);

    let c = Ctl::new(cs, btn_style, input_style, *ctrl_style);
    let format = c.ctrl.editor_format;
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        0.0,
        el.corner.surface_radius(),
        cs.neutral.app_bg(),
        cs.neutral.border_subtle(),
        |ui, w_in| {
            let canvas_h = 286.0;
            let (canvas, canvas_resp) =
                ui.allocate_exact_size(vec2(w_in, canvas_h), Sense::click());

            if canvas_resp.secondary_clicked() {
                st.editor_ctx_open = true;
                st.editor_ctx_pos = canvas_resp.interact_pointer_pos();
                st.turn_into_open = false;
                st.editor_status = "Opened the context menu".into();
            }

            // Quiet note header strip — no formatting toolbar.
            let header_h = 34.0;
            ui.painter().hline(
                canvas.left()..=canvas.right(),
                canvas.top() + header_h,
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
            line(
                ui,
                "Design System  ›  Typography.md",
                12.0,
                16.0,
                Weight::Regular,
                cs.neutral.text_low(),
                canvas.left() + 16.0,
                canvas.top() + header_h * 0.5,
                w_in - 32.0,
                false,
                HAlign::Left,
            );

            let pad_x = 44.0;
            let body_left = canvas.left() + pad_x;
            let body_w = (w_in - pad_x * 2.0).max(200.0);

            let (ts, tm) = prepare_custom(
                ui.ctx(),
                "Color & Optical Rhythm",
                22.0,
                28.0,
                Weight::Strong,
                cs.neutral.text_high(),
                body_w,
                1,
                false,
                true,
            );
            paint_on_baseline(ui.painter(), ts, tm, body_left, canvas.top() + 72.0);

            let line1_y = canvas.top() + 148.0;
            let (p1s, p1m) = prepare_custom(
                ui.ctx(),
                "Every surface derives from ",
                15.0,
                24.0,
                Weight::Regular,
                cs.neutral.text_low(),
                body_w,
                1,
                false,
                true,
            );
            paint_on_baseline(ui.painter(), p1s, p1m, body_left, line1_y);

            // Interactive phrase (click toggles selection)
            let phrase_x = body_left + p1m.box_rect.width();
            let phrase_col =
                if st.fmt_link { cs.accent().text_low() } else { cs.neutral.text_high() };
            let (phs, phm) = prepare_custom(
                ui.ctx(),
                "perceptually uniform OKLCH steps",
                if st.fmt_code { 13.5 } else { 15.0 },
                24.0,
                if st.fmt_bold { Weight::Strong } else { Weight::Regular },
                phrase_col,
                body_w - p1m.box_rect.width(),
                1,
                st.fmt_code,
                !st.fmt_code,
            );
            let phrase_rect = Rect::from_min_size(
                pos2(phrase_x - 3.0, line1_y - 16.0),
                vec2(phm.box_rect.width() + 6.0, 22.0),
            );
            let ph_resp =
                ui.interact(phrase_rect, ui.make_persistent_id("ed_phrase_hit"), Sense::click());
            if ph_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }
            if ph_resp.clicked() {
                st.selection_active = !st.selection_active;
                st.turn_into_open = false;
            }

            if st.fmt_highlight {
                ui.painter()
                    .rect_filled(phrase_rect, 3.0, cs.scale(Hue::Yellow).ui_bg_hover());
            }
            if st.fmt_code {
                ui.painter()
                    .rect_filled(phrase_rect, 4.0, cs.code_pill_translucent());
            }
            if st.selection_active {
                ui.painter().rect_filled(
                    phrase_rect,
                    3.0,
                    cs.accent().ui_bg_active().gamma_multiply(0.75),
                );
            }
            paint_on_baseline(ui.painter(), phs, phm, phrase_x, line1_y);
            if st.fmt_strike {
                ui.painter().hline(
                    phrase_x..=(phrase_x + phm.box_rect.width()),
                    line1_y - 4.5,
                    Stroke::new(1.2, phrase_col),
                );
            }
            if st.fmt_link {
                ui.painter().hline(
                    phrase_x..=(phrase_x + phm.box_rect.width()),
                    line1_y + 2.0,
                    Stroke::new(1.0, cs.accent().border_hover()),
                );
            }

            let block_name = BLOCK_KINDS[st.block_kind_idx].1;
            let line2_y = line1_y + 28.0;
            if st.block_kind_idx == 3 {
                ui.painter().vline(
                    body_left - 12.0,
                    (line1_y - 16.0)..=(line2_y + 6.0),
                    Stroke::new(3.0, cs.accent().border()),
                );
            }
            let (p2s, p2m) = prepare_custom(
                ui.ctx(),
                "so light and dark polarities hit APCA contrast targets without hand-tuning each surface.",
                15.0,
                24.0,
                Weight::Regular,
                cs.neutral.text_low(),
                body_w,
                2,
                false,
                true,
            );
            paint_on_baseline(ui.painter(), p2s, p2m, body_left, line2_y);

            let active_tags: Vec<&str> = [
                st.fmt_bold.then_some("Bold"),
                st.fmt_italic.then_some("Italic"),
                st.fmt_strike.then_some("Strike"),
                st.fmt_code.then_some("Code"),
                st.fmt_highlight.then_some("Highlight"),
                st.fmt_link.then_some("Link"),
            ]
            .into_iter()
            .flatten()
            .collect();
            let fmt_summary = if active_tags.is_empty() {
                format!("Block: {block_name} · Plain text")
            } else {
                format!("Block: {block_name} · {}", active_tags.join(" · "))
            };
            line(
                ui,
                &fmt_summary,
                10.5,
                14.0,
                Weight::Regular,
                cs.muted_text,
                body_left,
                canvas.bottom() - 18.0,
                body_w,
                true,
                HAlign::Left,
            );

            if st.selection_active && format.shows_bubble() {
                paint_selection_bubble(ui, &c, st, phrase_rect, canvas);
            }

            let show_ctx = st.editor_ctx_open
                || (format == EditorFormatSurface::ContextSubmenu && st.selection_active);
            if show_ctx {
                let entries = editor_context_menu_entries(format, st);
                let menu_w = menu_width(ui, &c, &entries, 204.0);
                let menu_h = measure_menu_height(&entries, c.ctrl.menu_density);
                let raw = st.editor_ctx_pos.unwrap_or_else(|| {
                    pos2(
                        (phrase_rect.right() - 40.0).min(canvas.right() - menu_w - 208.0),
                        phrase_rect.bottom() + 8.0,
                    )
                });
                let min = pos2(canvas.left() + 8.0, canvas.top() + header_h + 6.0);
                let origin = pos2(
                    raw.x
                        .clamp(min.x, (canvas.right() - menu_w - 8.0).max(min.x)),
                    raw.y
                        .clamp(min.y, (canvas.bottom() - menu_h - 8.0).max(min.y)),
                );
                let out = paint_menu_at(
                    ui,
                    &c.on_card(),
                    ui.make_persistent_id("lab_editor_ctx_menu"),
                    origin,
                    menu_w,
                    &entries,
                    canvas.expand2(vec2(120.0, 40.0)),
                );
                if let Some(cmd_id) = out.clicked_id {
                    match cmd_id {
                        "ed_bold" => st.fmt_bold = !st.fmt_bold,
                        "ed_italic" => st.fmt_italic = !st.fmt_italic,
                        "ed_strike" => st.fmt_strike = !st.fmt_strike,
                        "ed_code" => st.fmt_code = !st.fmt_code,
                        "ed_hi" => st.fmt_highlight = !st.fmt_highlight,
                        "ed_clear" => {
                            st.fmt_bold = false;
                            st.fmt_italic = false;
                            st.fmt_strike = false;
                            st.fmt_code = false;
                            st.fmt_highlight = false;
                            st.fmt_link = false;
                        }
                        "ed_ins_link" => st.fmt_link = !st.fmt_link,
                        _ => {}
                    }
                    if let Some(lbl) = out.clicked_label {
                        st.editor_status = format!("Context menu → {lbl}");
                    }
                    st.editor_ctx_open = false;
                }
            }
        },
    );
}

/// Floating selection bubble: an inline "turn into" select plus quiet toggle
/// buttons, all standard controls sitting on the shared overlay surface.
fn paint_selection_bubble(
    ui: &mut Ui, c: &Ctl, st: &mut ControlsDemoState, phrase_rect: Rect, canvas: Rect,
) {
    let cs = c.cs;
    let el = c.el();
    let inner = c
        .on_card()
        .with(ControlStyle { picker: PickerTrigger::Inline, ..c.ctrl });
    let pad = 4.0;
    let h = ButtonSize::Compact.height();
    let gap = 2.0;
    let block_lbl = BLOCK_KINDS[st.block_kind_idx].1;
    let turn_w = picker_trigger_width(ui, &inner, block_lbl, false);
    let divider_w = 9.0;
    let bubble_w = pad * 2.0 + turn_w + divider_w + h * 6.0 + gap * 5.0;
    let bubble = Rect::from_min_size(
        pos2(
            (phrase_rect.center().x - bubble_w * 0.5)
                .clamp(canvas.left() + 12.0, canvas.right() - bubble_w - 12.0),
            phrase_rect.top() - (h + pad * 2.0) - 10.0,
        ),
        vec2(bubble_w, h + pad * 2.0),
    );
    el.paint_overlay(ui.painter(), bubble, overlay_radius(el), cs);

    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bubble.shrink(pad))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.spacing_mut().item_spacing = vec2(gap, 0.0);

    let (turn_rect, turn_clicked) = picker_trigger(
        &mut row,
        &inner,
        ui.make_persistent_id("ed_bubble_turn_into"),
        block_lbl,
        None,
        st.turn_into_open,
    );
    if turn_clicked {
        st.turn_into_open = !st.turn_into_open;
    }
    let (div, _) = row.allocate_exact_size(vec2(divider_w - gap * 2.0, h), Sense::hover());
    row.painter().vline(
        div.center().x,
        (div.top() + 5.0)..=(div.bottom() - 5.0),
        Stroke::new(1.0, cs.neutral.border_subtle()),
    );

    let toggles: [(&str, &'static str, &mut bool); 6] = [
        ("Bold", phosphor::TEXT_B, &mut st.fmt_bold),
        ("Italic", phosphor::TEXT_ITALIC, &mut st.fmt_italic),
        ("Strikethrough", phosphor::TEXT_STRIKETHROUGH, &mut st.fmt_strike),
        ("Code", phosphor::CODE, &mut st.fmt_code),
        ("Highlight", phosphor::HIGHLIGHTER, &mut st.fmt_highlight),
        ("Link", phosphor::LINK, &mut st.fmt_link),
    ];
    let mut toggled = None;
    for (name, glyph, flag) in toggles {
        let resp = Button::icon_only(cs, Emphasis::Ghost, glyph)
            .style(inner.btn)
            .ground(inner.ground)
            .size(ButtonSize::Compact)
            .selected(*flag)
            .id(ui.make_persistent_id(("ed_bub_btn", name)))
            .show(&mut row);
        if activated(&resp) {
            *flag = !*flag;
            toggled = Some(name);
        }
    }
    if let Some(name) = toggled {
        st.editor_status = format!("Selection bubble → {name}");
    }

    if st.turn_into_open {
        let entries: Vec<MenuEntry> = BLOCK_KINDS
            .iter()
            .enumerate()
            .map(|(i, (id, label, glyph))| {
                MenuEntry::toggle(id, Some(glyph), *label, None, st.block_kind_idx == i)
            })
            .collect();
        let out = paint_menu_at(
            ui,
            &inner,
            ui.make_persistent_id("ed_turn_into_menu"),
            pos2(turn_rect.left() - pad, bubble.bottom() + 4.0),
            168.0,
            &entries,
            canvas,
        );
        if let Some(id) = out.clicked_id {
            if let Some(i) = BLOCK_KINDS.iter().position(|(k, _, _)| *k == id) {
                st.block_kind_idx = i;
                st.editor_status = format!("Turned block into {}", BLOCK_KINDS[i].1);
            }
            st.turn_into_open = false;
        }
    }
}

fn editor_context_menu_entries(
    format: EditorFormatSurface, st: &ControlsDemoState,
) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if format.shows_context_submenus() {
        entries.push(MenuEntry::submenu(
            "ed_fmt_sub",
            Some(phosphor::TEXT_B),
            "Format",
            vec![
                MenuEntry::toggle(
                    "ed_bold",
                    Some(phosphor::TEXT_B),
                    "Bold",
                    Some("⌘B"),
                    st.fmt_bold,
                ),
                MenuEntry::toggle(
                    "ed_italic",
                    Some(phosphor::TEXT_ITALIC),
                    "Italic",
                    Some("⌘I"),
                    st.fmt_italic,
                ),
                MenuEntry::toggle(
                    "ed_strike",
                    Some(phosphor::TEXT_STRIKETHROUGH),
                    "Strikethrough",
                    None,
                    st.fmt_strike,
                ),
                MenuEntry::toggle(
                    "ed_code",
                    Some(phosphor::CODE),
                    "Inline Code",
                    Some("⌘E"),
                    st.fmt_code,
                ),
                MenuEntry::toggle(
                    "ed_hi",
                    Some(phosphor::HIGHLIGHTER),
                    "Highlight",
                    None,
                    st.fmt_highlight,
                ),
                MenuEntry::Separator,
                MenuEntry::item("ed_clear", None, false, "Clear Formatting", None),
            ],
        ));
        entries.push(MenuEntry::submenu(
            "ed_ins_sub",
            Some(phosphor::CODE_BLOCK),
            "Insert",
            vec![
                MenuEntry::item("ed_ins_link", Some(phosphor::LINK), true, "Link…", Some("⌘K")),
                MenuEntry::item("ed_ins_table", Some(phosphor::TABLE), true, "Table", None),
                MenuEntry::item(
                    "ed_ins_code",
                    Some(phosphor::CODE_BLOCK),
                    true,
                    "Code Block",
                    None,
                ),
                MenuEntry::item("ed_ins_quote", Some(phosphor::QUOTES), true, "Quote", None),
                MenuEntry::item(
                    "ed_ins_task",
                    Some(phosphor::CHECK_SQUARE),
                    true,
                    "Task List",
                    None,
                ),
            ],
        ));
        entries.push(MenuEntry::Separator);
    }
    entries.push(MenuEntry::item("ed_cut", Some(phosphor::SCISSORS), false, "Cut", Some("⌘X")));
    entries.push(MenuEntry::item("ed_copy", Some(phosphor::COPY), false, "Copy", Some("⌘C")));
    entries.push(MenuEntry::item(
        "ed_paste",
        Some(phosphor::CLIPBOARD_TEXT),
        false,
        "Paste",
        Some("⌘V"),
    ));
    entries.push(MenuEntry::submenu(
        "ed_more_copy",
        None,
        "More Copy / Paste",
        vec![
            MenuEntry::item("ed_copy_rend", None, false, "Copy Rendered", None),
            MenuEntry::item("ed_paste_tbl", Some(phosphor::TABLE), false, "Paste as Table", None),
        ],
    ));
    entries
}
