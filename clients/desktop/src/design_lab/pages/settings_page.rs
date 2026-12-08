//! Settings page — the last composition. It adds no options of its own: a
//! settings pane is rows of the controls, pickers, and buttons chosen on the
//! pages before it, grouped the way Elements says lists are grouped.

use egui::{Sense, Ui, vec2};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::scaffold::{context_label, section_head};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, activated};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::controls::{
    CheckState, ControlStyle, Ctl, checkbox, radio, settings_section, slider, stepper, switch,
};
use crate::design_lab::kit::file_row::{ExtensionStyle, FileStyle, StickyFolders};
use crate::design_lab::kit::input::InputStyle;
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::surface_box;
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};
use crate::design_lab::lab_settings::{
    LabSetting, accent_control, appearance_picker, font_picker, theme_picker,
};

pub enum SettingsPageAction {
    None,
    /// A row changed one of the lab's real global settings.
    Lab(LabSetting),
}

#[derive(Clone, Debug)]
struct SettingsDemoState {
    font_size: i32,
    column_width: i32,
    exp_front_matter: bool,
    exp_images: bool,
    exp_tree: bool,
    exp_format: usize,
    settings_note: String,
}

impl Default for SettingsDemoState {
    fn default() -> Self {
        Self {
            font_size: 15,
            column_width: 68,
            exp_front_matter: true,
            exp_images: true,
            exp_tree: false,
            exp_format: 0,
            settings_note: "Rows apply immediately; the export card waits for its button.".into(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    ctrl_style: ControlStyle, file_style: &mut FileStyle, mode_override: Option<Mode>, left_x: f32,
    col_w: f32,
) -> SettingsPageAction {
    let state_id = ui.make_persistent_id("design_lab_settings_demo_state");
    let mut st = ui.ctx().data(|d| {
        d.get_temp::<SettingsDemoState>(state_id)
            .unwrap_or_default()
    });

    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Settings", col_w, 1);
    vgap(ui, Space::S12);
    let prose_w =
        (measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false)
            * 62.0)
            .min(col_w);
    let intro = "Nothing new here, on purpose. If the earlier choices are sound, a real settings view comes together without any special cases — these rows drive the lab itself.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, prose_w, 5);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · LIVE SETTINGS",
        "Rows apply at once; the export card waits for its button",
    );
    let action = show_settings_plate(
        ui,
        &Ctl::new(cs, btn_style, input_style, ctrl_style),
        file_style,
        mode_override,
        &mut st,
        col_w,
    );

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
    action
}

fn show_settings_plate(
    ui: &mut Ui, c: &Ctl, file_style: &mut FileStyle, mode_override: Option<Mode>,
    st: &mut SettingsDemoState, col_w: f32,
) -> SettingsPageAction {
    let cs = c.cs;
    let el = c.el();
    let mut action = SettingsPageAction::None;
    context_label(ui, cs, "Settings rows", "every row applies as it changes");

    // These four rows are the same controls as the lab's top bar.
    settings_section(ui, c, col_w, "APPEARANCE", |ui, list| {
        let mut set = |picked: Option<LabSetting>| {
            if let Some(setting) = picked {
                action = SettingsPageAction::Lab(setting);
            }
        };
        list.row(ui, "Appearance", None, |ui, c| {
            set(appearance_picker(
                ui,
                c,
                ui.make_persistent_id("set_appearance"),
                mode_override,
                true,
            ));
        });
        list.row(ui, "Accent color", None, |ui, c| {
            set(accent_control(ui, c, ui.make_persistent_id("set_accent")));
        });
        list.row(ui, "Color theme", Some("Select · one of a short fixed list"), |ui, c| {
            set(theme_picker(ui, c, ui.make_persistent_id("set_theme")));
        });
        list.row(ui, "Note font", Some("Combobox · filterable, curated picks first"), |ui, c| {
            set(font_picker(ui, c, ui.make_persistent_id("set_font")));
        });
    });

    vgap(ui, Space::S24);
    settings_section(ui, c, col_w, "EDITOR & FILES", |ui, list| {
        list.row(ui, "Note font size", None, |ui, c| {
            if stepper(
                ui,
                c,
                ui.make_persistent_id("set_font_size"),
                &mut st.font_size,
                12,
                22,
                1,
                "pt",
            ) {
                st.settings_note = format!("Font size → {}pt", st.font_size);
            }
        });
        list.row(ui, "Max line measure", None, |ui, c| {
            if slider(
                ui,
                c,
                ui.make_persistent_id("set_col_w"),
                136.0,
                &mut st.column_width,
                &[56, 60, 64, 68, 72, 76, 80, 84],
                "ch",
            ) {
                st.settings_note = format!("Line measure → {}ch", st.column_width);
            }
        });
        list.row(
            ui,
            "Show file extensions",
            Some("Display .md and .svg extensions in the file tree"),
            |ui, c| {
                // Bound to the Files page's extension choice.
                let mut on = file_style.extension == ExtensionStyle::ShowAll;
                if switch(ui, c, ui.make_persistent_id("set_ext_tog"), &mut on) {
                    file_style.extension =
                        if on { ExtensionStyle::ShowAll } else { ExtensionStyle::HideMarkdown };
                    st.settings_note =
                        format!("Show file extensions → {}", if on { "on" } else { "off" });
                }
            },
        );
        list.row(
            ui,
            "Sticky ancestor folders",
            Some("Pin open parent folders at the top of scrolling trees"),
            |ui, c| {
                // Bound to the File Tree page's sticky depth.
                let mut on = file_style.sticky_folders != StickyFolders::Off;
                if switch(ui, c, ui.make_persistent_id("set_sticky_tog"), &mut on) {
                    file_style.sticky_folders =
                        if on { StickyFolders::Max3 } else { StickyFolders::Off };
                    st.settings_note =
                        format!("Sticky folders → {}", if on { "on" } else { "off" });
                }
            },
        );
    });

    vgap(ui, Space::S24);
    settings_section(ui, c, col_w, "ACCOUNT", |ui, list| {
        list.row(ui, "Account recovery key", None, |ui, c| {
            let b_copy = Button::secondary(cs, "Copy")
                .style(c.btn)
                .ground(c.ground)
                .size(ButtonSize::Compact)
                .icon(phosphor::COPY)
                .copy_feedback(ui.make_persistent_id("set_key_copy"))
                .show(ui);
            if activated(&b_copy) {
                st.settings_note = "Copied the recovery key".into();
            }
            let (sh, m) = prepare_custom(
                ui.ctx(),
                "•••• •••• •••• K9Q2",
                12.0,
                16.0,
                Weight::Regular,
                cs.neutral.text_low(),
                160.0,
                1,
                true,
                false,
            );
            let (r, _) = ui.allocate_exact_size(vec2(m.box_rect.width(), 20.0), Sense::hover());
            paint_on_baseline(ui.painter(), sh, m, r.left(), r.center().y + m.ascender_h * 0.5);
        });
        list.row(ui, "Storage & billing", None, |ui, c| {
            let b = Button::ghost(cs, "1.4 GB / 30 GB")
                .style(c.btn)
                .ground(c.ground)
                .size(ButtonSize::Compact)
                .trailing_icon(phosphor::CARET_RIGHT)
                .id(ui.make_persistent_id("set_storage_disc"))
                .show(ui);
            if activated(&b) {
                st.settings_note = "Disclosure → opens the Storage & billing page".into();
            }
        });
    });

    vgap(ui, Space::S24);

    // Deferred commit: checkboxes and radios stage choices; the button applies them.
    context_label(ui, cs, "Export sheet", "choices wait for the button");
    let card = c.on_card();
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
            let checked = [st.exp_front_matter, st.exp_images, st.exp_tree];
            let n = checked.iter().filter(|&&x| x).count();
            ui.horizontal(|ui| {
                ui.set_width(w_in);
                ui.spacing_mut().item_spacing = vec2(Space::S16.pts(), 0.0);
                let parent = match n {
                    0 => CheckState::Unchecked,
                    3 => CheckState::Checked,
                    _ => CheckState::Indeterminate,
                };
                if checkbox(ui, &card, ui.make_persistent_id("exp_all"), parent, "Include all") {
                    let next = n < 3;
                    st.exp_front_matter = next;
                    st.exp_images = next;
                    st.exp_tree = next;
                }
                for (flag, label, tag) in [
                    (&mut st.exp_front_matter, "Front matter", "exp_fm"),
                    (&mut st.exp_images, "Images", "exp_img"),
                    (&mut st.exp_tree, "Folder tree", "exp_tree"),
                ] {
                    let state = if *flag { CheckState::Checked } else { CheckState::Unchecked };
                    if checkbox(ui, &card, ui.make_persistent_id(tag), state, label) {
                        *flag = !*flag;
                    }
                }
            });
            vgap(ui, Space::S8);
            ui.horizontal(|ui| {
                ui.set_width(w_in);
                ui.spacing_mut().item_spacing = vec2(Space::S16.pts(), 0.0);
                const FORMATS: [&str; 3] = ["Markdown", "HTML", "PDF"];
                for (i, label) in FORMATS.iter().enumerate() {
                    if radio(
                        ui,
                        &card,
                        ui.make_persistent_id(("exp_fmt", i)),
                        st.exp_format == i,
                        label,
                    ) {
                        st.exp_format = i;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = Button::primary(cs, "Export…")
                        .style(card.btn)
                        .tone(card.btn.primary.tone())
                        .ground(card.ground)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id("exp_commit_btn"))
                        .show(ui);
                    if activated(&b) {
                        st.settings_note = format!(
                            "Exported {} with {n} of 3 options",
                            FORMATS[st.exp_format.min(2)]
                        );
                    }
                });
            });
        },
    );

    vgap(ui, Space::S8);
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &st.settings_note, col_w, 1);

    action
}
