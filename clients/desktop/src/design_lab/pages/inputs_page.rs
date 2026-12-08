//! Interactive Inputs workbench page — framing, focus rings, masking glyphs,
//! sizing/ground parity, and every situational single-line input form across
//! Lockbook (Create/Rename static suffix, Global Search + scope, Find &
//! Replace with counter, Share lookup + ghost autocomplete + chips, Masked
//! Secret Key + live grouped formatting, and 24-word recovery phrase cells).

use egui::{CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::scaffold::context_label;
use super::scaffold::section_head;
use super::scaffold::{captioned, option_list};
use crate::design_lab::kit::button::{
    Button, ButtonSize, ButtonStyle, Emphasis, SurfaceGround, activated,
};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::paint_icon_centered;
use crate::design_lab::kit::input::{
    FocusEntry, InputFocus, InputFrame, InputSize, InputStyle, InputValidation, MaskGlyph, TextInput,
    format_grouped_key,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::{hairline, surface_box};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

#[derive(Clone, Debug)]
struct InputsLabState {
    // 02 · Sizes, Grounds & States
    sz_compact: String,
    sz_default: String,
    sz_command: String,
    grd_canvas: String,
    grd_chrome: String,
    st_valid: String,
    st_error: String,
    st_disabled: String,
    st_seamless: String,

    // 03 · Situational Lockbook Forms
    rename_stem: String,
    search_query: String,
    search_scoped: bool,
    search_content: bool,
    find_query: String,
    replace_query: String,
    find_case: bool,
    find_word: bool,
    find_regex: bool,
    share_query: String,
    share_chips: Vec<(String, bool)>,
    secret_key: String,
    secret_revealed: bool,
    grouped_code: String,
    phrase_words: [String; 6],
    phrase_masked: bool,
}

impl Default for InputsLabState {
    fn default() -> Self {
        Self {
            sz_compact: "Find in note…".into(),
            sz_default: "Architecture".into(),
            sz_command: String::new(),
            grd_canvas: "Canvas ground".into(),
            grd_chrome: "Chrome ground".into(),
            st_valid: "travis".into(),
            st_error: "Roadmap".into(),
            st_disabled: "Read-only vault path".into(),
            st_seamless: "api.lockbook.net".into(),

            rename_stem: "Q3 Architecture".into(),
            search_query: String::new(),
            search_scoped: true,
            search_content: false,
            find_query: "focus".into(),
            replace_query: String::new(),
            find_case: false,
            find_word: false,
            find_regex: false,
            share_query: "al".into(),
            share_chips: vec![("sam".into(), true), ("casey".into(), true)],
            secret_key: "lbk_9f4a2e8c71d0b3a6".into(),
            secret_revealed: false,
            grouped_code: "AB12-CD34-EF56".into(),
            phrase_words: [
                "abandon".into(),
                "arch".into(),
                "canvas".into(),
                "mo".into(),
                "cipher".into(),
                "notaword".into(),
            ],
            phrase_masked: false,
        }
    }
}

pub enum InputsPageAction {
    None,
    SwitchMode(Mode),
    CopyModeToOther,
}

pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: &mut InputStyle,
    left_x: f32, col_w: f32,
) -> InputsPageAction {
    let mut action = InputsPageAction::None;
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    let state_id = Id::unique("design_lab_inputs_page_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<InputsLabState>(state_id).unwrap_or_default());

    // ---------------------------------------------------------------
    // Page Header
    // ---------------------------------------------------------------
    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Inputs", col_w, 2);
    vgap(ui, Space::S12);

    let intro = "Naming a note, finding a file, entering a key. Each begins in a text field, so the field should be calm at rest and clear in use. Frame and focus styles save per Light / Dark mode.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);

    // Per-mode Light / Dark persistence banner (mirrors Elements & Buttons)
    vgap(ui, Space::S16);
    let mode_lbl = match cs.mode {
        Mode::Light => "Light",
        Mode::Dark => "Dark",
    };
    let other_mode = match cs.mode {
        Mode::Light => Mode::Dark,
        Mode::Dark => Mode::Light,
    };
    let other_lbl = match other_mode {
        Mode::Light => "Light",
        Mode::Dark => "Dark",
    };
    surface_box(
        ui,
        cs,
        btn_style.elements.surface,
        col_w,
        Space::S12.pts(),
        btn_style.elements.corner.surface_radius(),
        cs.neutral.subtle_bg(),
        cs.neutral.border_subtle(),
        |ui, w_in| {
            ui.horizontal(|ui| {
                ui.set_width(w_in);
                paint_role(
                    ui,
                    cs,
                    TextRole::Caption,
                    Ink::Secondary,
                    None,
                    &format!("Editing {mode_lbl} mode · input frame & focus save per mode"),
                    (w_in - 230.0).max(160.0),
                    1,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                    let r_copy = Button::ghost(cs, &format!("Copy to {other_lbl}"))
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .id(Id::unique("inputs_copy_mode"))
                        .show(ui);
                    if activated(&r_copy) {
                        action = InputsPageAction::CopyModeToOther;
                    }
                    let r_sw = Button::secondary(cs, &format!("Switch to {other_lbl}"))
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .plate_fill(cs.neutral.subtle_bg())
                        .id(Id::unique("inputs_switch_mode"))
                        .show(ui);
                    if activated(&r_sw) {
                        action = InputsPageAction::SwitchMode(other_mode);
                    }
                });
            });
        },
    );

    // ---------------------------------------------------------------
    // 01 · Input Options
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · FIELD OPTIONS",
        "Frame, focus treatment, and the masking character",
    );
    show_input_options(ui, cs, btn_style, input_style, col_w);

    // ---------------------------------------------------------------
    // 02 · Sizes, Grounds & States
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · SIZES & STATES",
        "Heights, grounds, validation, and click-to-rename",
    );
    show_sizes_and_states(ui, cs, btn_style, *input_style, &mut st, col_w);

    // ---------------------------------------------------------------
    // 03 · Situational Lockbook Forms
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · IN CONTEXT",
        "Rename, search, replace, share, keys, recovery phrase",
    );
    show_situational_forms(ui, cs, btn_style, *input_style, &mut st, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
    action
}

// ---------------------------------------------------------------------------
// 01 · Input Options
// ---------------------------------------------------------------------------

fn show_input_options(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: &mut InputStyle, col_w: f32,
) {
    let cur = *input_style;
    let el = btn_style.elements;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Input frame (4 cards, saved per Light / Dark mode)
        list.choice(
            ui,
            "Field frame",
            "Per Light / Dark",
            88.0,
            &mut input_style.frame,
            &captioned(InputFrame::ALL, InputFrame::label),
            |ui, c, frame| {
                let mut preview_style = cur;
                preview_style.frame = frame;
                let fw = (c.preview_rect.width() - 22.0).max(90.0);
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(fw, 30.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let mut sample = String::new();
                TextInput::new(cs, el, preview_style, &mut sample)
                    .hint("Search…")
                    .leading(phosphor::SEARCH)
                    .size(InputSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .static_preview(true)
                    .id(Id::unique(("inp_frame_prev", frame)))
                    .show(&mut child, fw);
                false
            },
        );

        // 2. Focus style (3 cards, saved per Light / Dark mode)
        list.choice(
            ui,
            "Focus style",
            "Active field cue",
            88.0,
            &mut input_style.focus,
            &captioned(InputFocus::ALL, InputFocus::label),
            |ui, c, focus| {
                let mut preview_style = cur;
                preview_style.focus = focus;
                let fw = (c.preview_rect.width() - 28.0).max(110.0);
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(fw, 32.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let mut sample = "Roadmap".to_string();
                TextInput::new(cs, el, preview_style, &mut sample)
                    .size(InputSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .force_focus_preview(true)
                    .select_all_on_focus(false)
                    .id(Id::unique(("inp_focus_prev", focus)))
                    .show(&mut child, fw);
                false
            },
        );

        // 3. Masking glyph (3 cards, shared across modes)
        list.choice(
            ui,
            "Mask character",
            "Hides keys, passwords",
            88.0,
            &mut input_style.mask_glyph,
            &captioned(MaskGlyph::ALL, MaskGlyph::label),
            |ui, c, mg| {
                let mut preview_style = cur;
                preview_style.mask_glyph = mg;
                let fw = (c.preview_rect.width() - 28.0).max(110.0);
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(fw, 32.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let mut sample = "secret123456".to_string();
                TextInput::new(cs, el, preview_style, &mut sample)
                    .size(InputSize::Compact)
                    .leading(phosphor::LOCK_SIMPLE)
                    .mono(true)
                    .password(true)
                    .force_focus_preview(true)
                    .select_all_on_focus(false)
                    .id(Id::unique(("inp_mask_prev", mg)))
                    .show(&mut child, fw);
                false
            },
        );

        // 4. Focus entry (Select all vs Caret at end when focusing a populated field)
        list.choice(
            ui,
            "Focus entry",
            "Existing value on focus",
            88.0,
            &mut input_style.focus_entry,
            &captioned(FocusEntry::ALL, FocusEntry::label),
            |ui, c, entry| {
                let mut preview_style = cur;
                preview_style.focus_entry = entry;
                let fw = (c.preview_rect.width() - 28.0).max(110.0);
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(fw, 32.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let mut sample = "Roadmap".to_string();
                TextInput::new(cs, el, preview_style, &mut sample)
                    .size(InputSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .force_focus_preview(true)
                    .id(Id::unique(("inp_entry_prev", entry)))
                    .show(&mut child, fw);
                false
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 02 · Sizes, Grounds & States
// ---------------------------------------------------------------------------

fn show_sizes_and_states(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    st: &mut InputsLabState, col_w: f32,
) {
    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let card_fill = surface.card_fill(cs);
    let chrome_fill = cs.neutral.subtle_bg();

    surface_box(
        ui,
        cs,
        surface,
        col_w,
        Space::S16.pts(),
        surf_r,
        card_fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            let label_w = 148.0;
            let body_w = (inner_w - label_w).max(200.0);

            // 1. Size ramp (28 / 34 / 40pt)
            spec_row(ui, cs, inner_w, label_w, "Size ramp", "28 / 34 / 40pt", |ui| {
                let tag_w = 128.0;
                let gap_x = Space::S12.pts();
                let fw = (body_w - tag_w - gap_x).max(240.0);
                ui.spacing_mut().item_spacing = vec2(0.0, Space::S8.pts());

                let paint_tag = |ui: &mut Ui, h: f32, tag: &str| {
                    let (tr, _) = ui.allocate_exact_size(vec2(tag_w, h), Sense::hover());
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        tag,
                        TextRole::Caption.size(),
                        TextRole::Caption.line_height(),
                        Weight::Regular,
                        cs.muted_text,
                        tag_w,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        tr.left(),
                        tr.center().y + m.ascender_h * 0.5,
                    );
                };

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap_x, 0.0);
                    TextInput::new(cs, el, input_style, &mut st.sz_compact)
                        .size(InputSize::Compact)
                        .hint("Compact · toolbar, find, filter")
                        .leading(phosphor::SEARCH)
                        .clearable(true)
                        .id(Id::unique("inp_sz_c"))
                        .show(ui, fw);
                    paint_tag(ui, InputSize::Compact.height(), "28pt · Compact");
                });
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap_x, 0.0);
                    TextInput::new(cs, el, input_style, &mut st.sz_default)
                        .size(InputSize::Default)
                        .hint("Default · forms, sheets")
                        .clearable(true)
                        .id(Id::unique("inp_sz_d"))
                        .show(ui, fw);
                    paint_tag(ui, InputSize::Default.height(), "34pt · Default");
                });
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap_x, 0.0);
                    TextInput::new(cs, el, input_style, &mut st.sz_command)
                        .size(InputSize::Command)
                        .hint("Command · Quick Open, Search")
                        .leading(phosphor::SEARCH)
                        .trailing_kbd(&["⌘", "K"])
                        .clearable(true)
                        .id(Id::unique("inp_sz_cmd"))
                        .show(ui, fw);
                    paint_tag(ui, InputSize::Command.height(), "40pt · Command");
                });
            });
            hairline(ui, cs, inner_w);

            // 2. Ground parity (Canvas Neutral 1 vs Chrome Neutral 2)
            spec_row(ui, cs, inner_w, label_w, "Ground parity", "Canvas vs Chrome", |ui| {
                let gap = Space::S12.pts();
                let half = ((body_w - gap) * 0.5).floor();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                    surface_box(
                        ui,
                        cs,
                        surface,
                        half,
                        Space::S12.pts(),
                        (surf_r - 2.0).max(4.0),
                        cs.neutral.app_bg(),
                        cs.neutral.border_subtle(),
                        |ui, w| {
                            paint_role(
                                ui,
                                cs,
                                TextRole::Caption,
                                Ink::Tertiary,
                                None,
                                "Canvas · N1",
                                w,
                                1,
                            );
                            vgap(ui, Space::S8);
                            TextInput::new(cs, el, input_style, &mut st.grd_canvas)
                                .ground(SurfaceGround::Canvas)
                                .clearable(true)
                                .id(Id::unique("inp_grd_c"))
                                .show(ui, w);
                        },
                    );
                    surface_box(
                        ui,
                        cs,
                        surface,
                        half,
                        Space::S12.pts(),
                        (surf_r - 2.0).max(4.0),
                        chrome_fill,
                        cs.neutral.border_subtle(),
                        |ui, w| {
                            paint_role(
                                ui,
                                cs,
                                TextRole::Caption,
                                Ink::Tertiary,
                                None,
                                "Chrome · N2",
                                w,
                                1,
                            );
                            vgap(ui, Space::S8);
                            TextInput::new(cs, el, input_style, &mut st.grd_chrome)
                                .ground(SurfaceGround::Chrome)
                                .clearable(true)
                                .id(Id::unique("inp_grd_ch"))
                                .show(ui, w);
                        },
                    );
                });
            });
            hairline(ui, cs, inner_w);

            // 3. Validation & Interactive States (Default, Valid, Error, Disabled, Click-to-Edit)
            spec_row(ui, cs, inner_w, label_w, "States", "Live · Click to type", |ui| {
                let gap = Space::S12.pts();
                let half = ((body_w - gap) * 0.5).floor();
                ui.spacing_mut().item_spacing = vec2(0.0, Space::S12.pts());

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                    // Validated available username
                    ui.vertical(|ui| {
                        ui.set_width(half);
                        TextInput::new(cs, el, input_style, &mut st.st_valid)
                            .hint("Username")
                            .leading(phosphor::USER_CHECK)
                            .validation(InputValidation::Valid)
                            .clearable(true)
                            .id(Id::unique("inp_st_valid"))
                            .show(ui, half);
                        vgap(ui, Space::S4);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Secondary,
                            None,
                            "Available",
                            half,
                            1,
                        );
                    });
                    // Error state with reserved helper copy
                    ui.vertical(|ui| {
                        ui.set_width(half);
                        TextInput::new(cs, el, input_style, &mut st.st_error)
                            .hint("File name")
                            .leading(phosphor::X_CIRCLE)
                            .validation(InputValidation::Error)
                            .clearable(true)
                            .id(Id::unique("inp_st_err"))
                            .show(ui, half);
                        vgap(ui, Space::S4);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Danger,
                            None,
                            "\"Roadmap.md\" already exists",
                            half,
                            1,
                        );
                    });
                });

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                    // Disabled
                    ui.vertical(|ui| {
                        ui.set_width(half);
                        TextInput::new(cs, el, input_style, &mut st.st_disabled)
                            .leading(phosphor::LOCK_SIMPLE)
                            .disabled(true)
                            .id(Id::unique("inp_st_dis"))
                            .show(ui, half);
                        vgap(ui, Space::S4);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Tertiary,
                            None,
                            "Disabled",
                            half,
                            1,
                        );
                    });
                    // Click-to-edit Seamless (Custom API URL / inline title)
                    ui.vertical(|ui| {
                        ui.set_width(half);
                        TextInput::new(cs, el, input_style, &mut st.st_seamless)
                            .hint("api.lockbook.net")
                            .leading(phosphor::GLOBE)
                            .mono(true)
                            .seamless(true)
                            .clearable(true)
                            .id(Id::unique("inp_st_seam"))
                            .show(ui, half);
                        vgap(ui, Space::S4);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Tertiary,
                            None,
                            "Click-to-edit · seamless at rest",
                            half,
                            1,
                        );
                    });
                });
            });
        },
    );
}

fn spec_row(
    ui: &mut Ui, cs: &ColorSystem, inner_w: f32, label_w: f32, title: &str, subtitle: &str,
    content: impl FnOnce(&mut Ui),
) {
    vgap(ui, Space::S12);
    ui.horizontal_top(|ui| {
        ui.set_width(inner_w);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.allocate_ui_with_layout(
            vec2(label_w, 36.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_size(vec2(label_w, 36.0));
                ui.set_max_width(label_w);
                ui.add_space(2.0);
                paint_role(
                    ui,
                    cs,
                    TextRole::Ui,
                    Ink::Primary,
                    Some(Weight::Strong),
                    title,
                    label_w - 12.0,
                    1,
                );
                paint_role(
                    ui,
                    cs,
                    TextRole::Caption,
                    Ink::Tertiary,
                    None,
                    subtitle,
                    label_w - 12.0,
                    1,
                );
            },
        );
        ui.vertical(|ui| {
            let body_w = (inner_w - label_w).max(160.0);
            ui.set_width(body_w);
            ui.set_max_width(body_w);
            content(ui);
        });
    });
    vgap(ui, Space::S12);
}

// ---------------------------------------------------------------------------
// 03 · Situational Lockbook Forms
// ---------------------------------------------------------------------------

fn show_situational_forms(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    st: &mut InputsLabState, col_w: f32,
) {
    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let card_fill = surface.card_fill(cs);
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();

    // Row 1: Create / Rename (Static suffix + collision)  |  Find & Replace Bar (Counter + toggles)
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // 1. Create / Rename with static .md suffix
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "File name · static suffix", "Create & Rename");
            surface_box(
                ui,
                cs,
                surface,
                half_w,
                Space::S16.pts(),
                surf_r,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w| {
                    paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, "Name", w, 1);
                    vgap(ui, Space::S4);
                    let collision = st.rename_stem.trim().eq_ignore_ascii_case("roadmap");
                    let empty = st.rename_stem.trim().is_empty();
                    let val = if collision {
                        InputValidation::Error
                    } else if !empty {
                        InputValidation::None
                    } else {
                        InputValidation::None
                    };
                    TextInput::new(cs, el, input_style, &mut st.rename_stem)
                        .hint("Untitled")
                        .trailing_static(".md")
                        .clearable(true)
                        .select_all_on_focus(true)
                        .validation(val)
                        .id(Id::unique("sit_rename"))
                        .show(ui, w);
                    vgap(ui, Space::S4);
                    // Reserved fixed-height status line (never jitters buttons below)
                    let (msg, ink) = if collision {
                        ("Already exists in Architecture", Ink::Danger)
                    } else if empty {
                        ("Enter a file name", Ink::Tertiary)
                    } else {
                        ("Try typing \"Roadmap\" to test collision", Ink::Tertiary)
                    };
                    paint_role(ui, cs, TextRole::Caption, ink, None, msg, w, 1);
                },
            );
        });

        // 2. Editor Find & Replace Bar (embedded counter + toggle icons)
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Find & replace bar", "Compact · embedded counter");
            surface_box(
                ui,
                cs,
                surface,
                half_w,
                Space::S16.pts(),
                surf_r,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w| {
                    let count_str = if st.find_query.trim().is_empty() {
                        ""
                    } else if st.find_query.to_lowercase().contains("zzz") {
                        "No results"
                    } else {
                        "3 / 12"
                    };
                    let toggles_w = 28.0 * 3.0 + 4.0 * 2.0 + 6.0;
                    let fw = (w - toggles_w).max(120.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                        TextInput::new(cs, el, input_style, &mut st.find_query)
                            .size(InputSize::Compact)
                            .hint("Find in note")
                            .trailing_meta(count_str)
                            .validation(if count_str == "No results" {
                                InputValidation::Error
                            } else {
                                InputValidation::None
                            })
                            .id(Id::unique("sit_find"))
                            .show(ui, fw);
                        for (ic, flag, salt) in [
                            (phosphor::TEXT_AA, &mut st.find_case, "f_case"),
                            (phosphor::TEXT_T, &mut st.find_word, "f_word"),
                            (phosphor::SWAP, &mut st.find_regex, "f_rx"),
                        ] {
                            let r = Button::icon_only(cs, Emphasis::Ghost, ic)
                                .style(btn_style)
                                .size(ButtonSize::Compact)
                                .selected(*flag)
                                .id(Id::unique(salt))
                                .show(ui);
                            if activated(&r) {
                                *flag = !*flag;
                            }
                        }
                    });
                    vgap(ui, Space::S8);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                        TextInput::new(cs, el, input_style, &mut st.replace_query)
                            .size(InputSize::Compact)
                            .hint("Replace with…")
                            .clearable(true)
                            .id(Id::unique("sit_replace"))
                            .show(ui, fw);
                        Button::icon_only(cs, Emphasis::Ghost, phosphor::REPEAT)
                            .style(btn_style)
                            .size(ButtonSize::Compact)
                            .id(Id::unique("f_rep1"))
                            .show(ui);
                        Button::icon_only(cs, Emphasis::Ghost, phosphor::CARET_UP)
                            .style(btn_style)
                            .size(ButtonSize::Compact)
                            .id(Id::unique("f_prev"))
                            .show(ui);
                        Button::icon_only(cs, Emphasis::Ghost, phosphor::CARET_DOWN)
                            .style(btn_style)
                            .size(ButtonSize::Compact)
                            .id(Id::unique("f_next"))
                            .show(ui);
                    });
                },
            );
        });
    });

    vgap(ui, Space::S24);

    // Row 2: Share Recipient (Async Lookup + Ghost Autocomplete + Chips)  |  Secret Key & Formatted Code
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // 3. Share Recipient + Ghost Autocomplete + Staged Chips
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Share recipient", "Lookup + Tab ghost + chips");
            surface_box(
                ui,
                cs,
                surface,
                half_w,
                Space::S16.pts(),
                surf_r,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w| {
                    let known = ["alex", "alice", "sam", "travis", "taylor"];
                    let q_trim = st.share_query.trim().to_lowercase();
                    let full_match = if q_trim.is_empty() {
                        None
                    } else {
                        known
                            .iter()
                            .copied()
                            .find(|k| k.starts_with(&q_trim) && *k != q_trim)
                    };
                    let exact = known.iter().any(|k| *k == q_trim);
                    let not_found = !q_trim.is_empty() && !exact && full_match.is_none();

                    let (lead_icon, val) = if exact {
                        (phosphor::USER_CHECK, InputValidation::Valid)
                    } else if not_found {
                        (phosphor::X_CIRCLE, InputValidation::Error)
                    } else {
                        (phosphor::USER, InputValidation::None)
                    };

                    let out = TextInput::new(cs, el, input_style, &mut st.share_query)
                        .hint("Username (try \"al\", \"tr\" + Tab)")
                        .leading(lead_icon)
                        .validation(val)
                        .completion_full(full_match)
                        .clearable(true)
                        .id(Id::unique("sit_share"))
                        .show(ui, w);

                    // Stage on Enter or trailing comma
                    let stage_now = out.submitted || st.share_query.ends_with(',');
                    if stage_now {
                        let cleaned = st
                            .share_query
                            .trim()
                            .trim_end_matches(',')
                            .trim()
                            .to_string();
                        if !cleaned.is_empty() {
                            let ok = known.iter().any(|k| k.eq_ignore_ascii_case(&cleaned));
                            if !st.share_chips.iter().any(|(u, _)| u == &cleaned) {
                                st.share_chips.push((cleaned, ok));
                            }
                            st.share_query.clear();
                        }
                    }

                    vgap(ui, Space::S8);
                    // Staged dismissible chips
                    let mut remove_idx = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (idx, (name, valid)) in st.share_chips.iter().enumerate() {
                            if dismissible_chip(ui, cs, el, name, *valid, idx) {
                                remove_idx = Some(idx);
                            }
                        }
                    });
                    if let Some(i) = remove_idx {
                        st.share_chips.remove(i);
                    }
                },
            );
        });

        // 4. Masked Secret Key (inline reveal eye + copy) & Live Formatted Code
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Secrets & formatting", "Reveal · mono · format");
            surface_box(
                ui,
                cs,
                surface,
                half_w,
                Space::S16.pts(),
                surf_r,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w| {
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Secondary,
                        None,
                        "Compact account key",
                        w,
                        1,
                    );
                    vgap(ui, Space::S4);
                    TextInput::new(cs, el, input_style, &mut st.secret_key)
                        .hint("Paste account key")
                        .leading(phosphor::LOCK_SIMPLE)
                        .mono(true)
                        .reveal_toggle(&mut st.secret_revealed)
                        .copyable(true)
                        .id(Id::unique("sit_secret"))
                        .show(ui, w);

                    vgap(ui, Space::S12);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Secondary,
                        None,
                        "Auto-formatted code · groups by 4",
                        w,
                        1,
                    );
                    vgap(ui, Space::S4);
                    let res = TextInput::new(cs, el, input_style, &mut st.grouped_code)
                        .hint("XXXX-XXXX-XXXX")
                        .mono(true)
                        .clearable(true)
                        .id(Id::unique("sit_grouped"))
                        .show(ui, w);
                    if res.changed {
                        let formatted = format_grouped_key(&st.grouped_code);
                        if formatted != st.grouped_code {
                            st.grouped_code = formatted;
                        }
                    }
                },
            );
        });
    });

    vgap(ui, Space::S24);

    // Row 3: Global Search Bar (Command field + scope chip + mode)  &  24-Word Phrase Cells (6-cell sample)
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // 5. Global Search Companion Bar
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Global search bar", "Companion scope + mode");
            surface_box(
                ui,
                cs,
                surface,
                half_w,
                Space::S16.pts(),
                surf_r,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w| {
                    TextInput::new(cs, el, input_style, &mut st.search_query)
                        .size(InputSize::Command)
                        .hint("Search vault…")
                        .leading(phosphor::SEARCH)
                        .trailing_kbd(&["⌘", "K"])
                        .clearable(true)
                        .id(Id::unique("sit_gsearch"))
                        .show(ui, w);
                    vgap(ui, Space::S8);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let sc = Button::secondary(
                            cs,
                            if st.search_scoped { "In: Architecture" } else { "All files" },
                        )
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::FOLDER)
                        .selected(st.search_scoped)
                        .plate_fill(card_fill)
                        .id(Id::unique("sit_gs_scope"))
                        .show(ui);
                        if activated(&sc) {
                            st.search_scoped = !st.search_scoped;
                        }
                        let md =
                            Button::ghost(cs, if st.search_content { "Content" } else { "Paths" })
                                .style(btn_style)
                                .size(ButtonSize::Compact)
                                .selected(st.search_content)
                                .id(Id::unique("sit_gs_mode"))
                                .show(ui);
                        if activated(&md) {
                            st.search_content = !st.search_content;
                        }
                    });
                },
            );
        });

        // 6. 24-Word Recovery Phrase Grid (6-cell interactive preview)
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "24-word phrase cells", "Mono · BIP-39 ghost");
            surface_box(
                ui,
                cs,
                surface,
                half_w,
                Space::S16.pts(),
                surf_r,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w| {
                    let wordlist = [
                        "abandon", "arch", "canvas", "cipher", "mountain", "marble", "velvet",
                        "window",
                    ];
                    let cgap = Space::S8.pts();
                    let cell_w = ((w - cgap) * 0.5).floor();
                    for row in 0..3 {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing = vec2(cgap, 0.0);
                            for col in 0..2 {
                                let idx = row * 2 + col;
                                let word_trim = st.phrase_words[idx].trim().to_lowercase();
                                let full_match = if word_trim.is_empty() {
                                    None
                                } else {
                                    wordlist
                                        .iter()
                                        .copied()
                                        .find(|w| w.starts_with(&word_trim) && *w != word_trim)
                                };
                                let valid = wordlist.contains(&word_trim.as_str());
                                let invalid =
                                    !word_trim.is_empty() && !valid && full_match.is_none();
                                let num_lbl = format!("{:>2}", idx + 1);

                                ui.horizontal(|ui| {
                                    ui.set_width(cell_w);
                                    ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                                    let (nr, _) =
                                        ui.allocate_exact_size(vec2(18.0, 28.0), Sense::hover());
                                    let (n_sh, n_m) = prepare_custom(
                                        ui.ctx(),
                                        &num_lbl,
                                        11.0,
                                        14.0,
                                        Weight::Regular,
                                        if invalid {
                                            cs.danger().text_low()
                                        } else {
                                            cs.muted_text
                                        },
                                        18.0,
                                        1,
                                        true,
                                        false,
                                    );
                                    paint_on_baseline(
                                        ui.painter(),
                                        n_sh,
                                        n_m,
                                        nr.right() - n_m.box_rect.width(),
                                        nr.center().y + n_m.ascender_h * 0.5,
                                    );
                                    TextInput::new(cs, el, input_style, &mut st.phrase_words[idx])
                                        .size(InputSize::Compact)
                                        .mono(true)
                                        .password(st.phrase_masked)
                                        .completion_full(full_match)
                                        .claim_tab_when_nonempty(false)
                                        .validation(if invalid {
                                            InputValidation::Error
                                        } else {
                                            InputValidation::None
                                        })
                                        .id(Id::unique(("sit_phrase", idx)))
                                        .show(ui, (cell_w - 22.0).max(80.0));
                                });
                            }
                        });
                        if row < 2 {
                            vgap(ui, Space::S8);
                        }
                    }
                    vgap(ui, Space::S8);
                    ui.horizontal(|ui| {
                        ui.set_width(w);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Tertiary,
                            None,
                            "Tab completes · Cell 6 invalid",
                            w - 86.0,
                            1,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let b =
                                Button::ghost(cs, if st.phrase_masked { "Reveal" } else { "Mask" })
                                    .style(btn_style)
                                    .size(ButtonSize::Compact)
                                    .icon(if st.phrase_masked {
                                        phosphor::EYE
                                    } else {
                                        phosphor::EYE_SLASH
                                    })
                                    .id(Id::unique("sit_phrase_mask"))
                                    .show(ui);
                            if activated(&b) {
                                st.phrase_masked = !st.phrase_masked;
                            }
                        });
                    });
                },
            );
        });
    });
}

fn dismissible_chip(
    ui: &mut Ui, cs: &ColorSystem, el: crate::design_lab::kit::elements::DesignElements,
    name: &str, valid: bool, idx: usize,
) -> bool {
    let (sh, m) = prepare_custom(
        ui.ctx(),
        name,
        12.0,
        16.0,
        Weight::Regular,
        if valid { cs.neutral.text_high() } else { cs.danger().text_low() },
        120.0,
        1,
        false,
        false,
    );
    let h = 24.0;
    let w = m.box_rect.width() + 28.0;
    let (r, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let rad = el.corner.control_radius(h);
    let (bg, bdr) = if valid {
        (cs.neutral.ui_bg(), cs.neutral.border_subtle())
    } else {
        (cs.danger().ui_bg(), cs.danger().border())
    };
    ui.painter().rect_filled(r, rad, bg);
    ui.painter()
        .rect_stroke(r, rad, Stroke::new(1.0, bdr), StrokeKind::Inside);
    paint_on_baseline(ui.painter(), sh, m, r.left() + 8.0, r.center().y + m.ascender_h * 0.5);
    let _ = idx;
    paint_icon_centered(
        ui.painter(),
        pos2(r.right() - 10.0, r.center().y),
        phosphor::X,
        10.0,
        el.icon_style,
        if resp.hovered() { cs.neutral.text_high() } else { cs.muted_text },
    );
    resp.clicked()
}
