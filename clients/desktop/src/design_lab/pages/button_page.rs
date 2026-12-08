//! Interactive Buttons workbench page built strictly out of our `4pt`
//! [`crate::design_lab::kit::space`], [`crate::design_lab::kit::text`], 12-step [`crate::design_lab::kit::color`], and
//! [`crate::design_lab::kit::button`] primitives.
//!
//! Organized into 4 focused sections matching the visual grammar of `Elements`:
//! 01 · Button Options (primary fill, ghost rest, quiet danger, depth, hero glow),
//! 02 · Your Button System (Default, Danger, Disabled + Sizes & Anatomy — built strictly from active choices),
//! 03 · Interactive Behaviors (2×2 elevated sandbox grid), and
//! 04 · Real Lockbook Contexts (Canvas, Chrome, and Tinted grounds).

use egui::{Color32, Id, Sense, Stroke, Ui, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{
    captioned, grid_card_w, option_list, show_centered_pair, show_centered_single,
};
use super::scaffold::{context_label, section_head};
use crate::design_lab::kit::button::{
    Button, ButtonSize, ButtonStyle, DangerRest, Emphasis, GhostRest, PrimaryFill, SecondaryStyle,
    SurfaceGround, Tone, activated, trigger_feedback,
};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::{ElevationStyle, GlowLift};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::{hairline, surface_box};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

#[derive(Clone, Debug)]
struct ButtonLabState {
    sync_until: Option<f64>,
    refresh_until: Option<f64>,
    delete_armed_until: Option<f64>,
    header_pinned: bool,
    outline_open: bool,
    tb_fmt: [bool; 5],
}

impl Default for ButtonLabState {
    fn default() -> Self {
        Self {
            sync_until: None,
            refresh_until: None,
            delete_armed_until: None,
            header_pinned: true,
            outline_open: false,
            tb_fmt: [true, false, false, false, false],
        }
    }
}

pub fn show(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, left_x: f32, col_w: f32) {
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    let state_id = Id::unique("design_lab_button_page_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<ButtonLabState>(state_id).unwrap_or_default());

    let now = ui.ctx().input(|i| i.time);
    let sync_id = Id::unique("btn_lab_sync");
    let refresh_id = Id::unique("btn_lab_refresh");
    if let Some(until) = st.sync_until {
        if now >= until {
            st.sync_until = None;
            trigger_feedback(ui.ctx(), sync_id);
        } else {
            ui.ctx().request_repaint();
        }
    }
    if let Some(until) = st.refresh_until {
        if now >= until {
            st.refresh_until = None;
            trigger_feedback(ui.ctx(), refresh_id);
        } else {
            ui.ctx().request_repaint();
        }
    }
    if let Some(until) = st.delete_armed_until {
        if now >= until {
            st.delete_armed_until = None;
        } else {
            ui.ctx().request_repaint();
        }
    }

    // ---------------------------------------------------------------
    // Page Header
    // ---------------------------------------------------------------
    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Buttons", col_w, 2);
    vgap(ui, Space::S12);

    let intro = "Buttons are where a decision becomes an action. This page sets how loudly each one speaks, and how it answers a hover, a press, or a wait.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);

    // ---------------------------------------------------------------
    // 01 · Button Options (Head-to-Head Preview Cards)
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · STYLE OPTIONS",
        "Primary fill, ghost weight, danger at rest, and depth",
    );
    show_button_options(ui, cs, style, col_w);

    // ---------------------------------------------------------------
    // 02 · Your Button System (Default, Danger, Disabled + Sizes & Anatomy)
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · FULL MATRIX",
        "Every emphasis at every size in every state",
    );
    show_button_system(ui, cs, *style, col_w);

    // ---------------------------------------------------------------
    // 03 · Interactive Behaviors (2×2 Elevated Sandbox Grid)
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · LIVE BEHAVIOR",
        "Copy, load, confirm, and glow — click to try each",
    );
    show_interactive_behaviors(ui, cs, *style, &mut st, now, sync_id, refresh_id, col_w);

    // ---------------------------------------------------------------
    // 04 · Real Lockbook Contexts
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · IN CONTEXT",
        "Buttons in real headers, bars, and footers",
    );
    show_real_contexts(ui, cs, *style, &mut st, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

// ---------------------------------------------------------------------------
// 01 · Button Options (Side-by-Side Candidate Comparisons)
// ---------------------------------------------------------------------------

fn show_button_options(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, col_w: f32) {
    let cur = *style;
    let el = cur.elements;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Primary fill: Restrained vs Accent
        list.choice(
            ui,
            "Primary fill",
            "One per region",
            84.0,
            &mut style.primary,
            &[
                (PrimaryFill::Restrained, "Restrained · Step 12"),
                (PrimaryFill::Accent, "Accent · Step 9"),
            ],
            |ui, c, opt| {
                let tone = match opt {
                    PrimaryFill::Restrained => Tone::Neutral,
                    PrimaryFill::Accent => Tone::Accent,
                };
                let b1 = Button::primary(cs, "Save")
                    .style(cur)
                    .tone(tone)
                    .shortcut("⏎")
                    .id(Id::unique(("cmp_pri_save", opt)));
                let b2 = Button::primary(cs, "New note")
                    .style(cur)
                    .tone(tone)
                    .icon(phosphor::NOTE_PENCIL)
                    .id(Id::unique(("cmp_pri_note", opt)));
                show_centered_pair(ui, c.preview_rect, b1, b2, Space::S8.pts())
            },
        );

        // 2. Ghost rest: Muted Step 11 vs Primary Step 12
        list.choice(
            ui,
            "Ghost rest",
            "Quiet buttons",
            80.0,
            &mut style.ghost_rest,
            &[(GhostRest::Muted, "Muted · Step 11"), (GhostRest::Primary, "Primary · Step 12")],
            |ui, c, opt| {
                let mut s = cur;
                s.ghost_rest = opt;
                let b1 = Button::ghost(cs, "Cancel")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .shortcut("⎋")
                    .id(Id::unique(("btn_ghost_cancel", opt)));
                let b2 = Button::ghost(cs, "Learn more")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .trailing_icon(phosphor::ARROW_RIGHT)
                    .id(Id::unique(("btn_ghost_more", opt)));
                show_centered_pair(ui, c.preview_rect, b1, b2, Space::S8.pts())
            },
        );

        // 3. Quiet danger: Tinted vs Red ink vs Hover red (for non-confirmation Secondary & Ghost danger)
        list.choice(
            ui,
            "Quiet danger",
            "Before confirm",
            80.0,
            &mut style.danger_rest,
            &[
                (DangerRest::Tinted, "Tinted · Red wash"),
                (DangerRest::RedInk, "Neutral · Red ink"),
                (DangerRest::HoverRed, "Calm · Hover red"),
            ],
            |ui, c, opt| {
                let mut s = cur;
                s.danger_rest = opt;
                let b1 = Button::secondary(cs, "Delete")
                    .style(s)
                    .danger()
                    .size(ButtonSize::Compact)
                    .plate_fill(c.fill)
                    .icon(phosphor::TRASH)
                    .id(Id::unique(("btn_dng_sec", opt)));
                let b2 = Button::ghost(cs, "Revoke")
                    .style(s)
                    .danger()
                    .size(ButtonSize::Compact)
                    .id(Id::unique(("btn_dng_gst", opt)));
                show_centered_pair(ui, c.preview_rect, b1, b2, 6.0)
            },
        );

        // 4. Button depth: Flat vs Tactile vs Hover glow. Hand-laid because the
        // Flat card also reads as active while the elevation is Tonal.
        list.row(ui, "Button depth", "Standard buttons", 88.0, |list, ui, body_w| {
            let gap = Space::S8.pts();
            let card_w = grid_card_w(body_w, 3, gap);
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for (elev, caption) in [
                (ElevationStyle::FlatHairline, "Flat · 0 shadow"),
                (ElevationStyle::TactileLight, "Tactile · 1px"),
                (ElevationStyle::HoverGlow, "Hover glow"),
            ] {
                let mut s = cur;
                s.elements.elevation = elev;
                let is_active = el.elevation == elev
                    || (elev == ElevationStyle::FlatHairline
                        && el.elevation == ElevationStyle::Tonal);
                if list.card(
                    ui,
                    card_w,
                    88.0,
                    None,
                    caption,
                    is_active,
                    Id::unique(("btn_elev_card", elev)),
                    |ui, c| {
                        let b = Button::secondary(cs, "New note")
                            .style(s)
                            .size(ButtonSize::Compact)
                            .plate_fill(c.fill)
                            .id(Id::unique(("btn_elev_btn", elev)));
                        show_centered_single(ui, c.preview_rect, b)
                    },
                ) {
                    style.elements.elevation = elev;
                }
            }
        });

        // 3. Glow lift (z): 3 uniform cards with live surface-matched Glow-Shadow hero buttons
        list.choice(
            ui,
            "Glow lift (z)",
            "Hero button lift",
            94.0,
            &mut style.elements.glow_lift,
            &captioned(GlowLift::ALL, GlowLift::label),
            |ui, c, lift| {
                let mut s = cur;
                s.elements.elevation = ElevationStyle::HoverGlow;
                s.elements.glow_lift = lift;
                let b = Button::glow_shadow(cs, "Download")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .plate_fill(c.fill)
                    .icon(phosphor::DOWNLOAD_SIMPLE)
                    .id(Id::unique(("btn_glow_btn", lift)));
                show_centered_single(ui, c.preview_rect, b)
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 02 · Your Button System (Default, Danger, Disabled + Sizes & Anatomy)
// ---------------------------------------------------------------------------

fn show_button_system(ui: &mut Ui, cs: &ColorSystem, style: ButtonStyle, col_w: f32) {
    let surface = style.elements.surface;
    let surf_r = style.elements.corner.surface_radius();
    let pad = Space::S16.pts();
    let fill = surface.card_fill(cs);
    let pri_tone = style.primary.tone();
    let pri_sub = match style.primary {
        PrimaryFill::Restrained => "Restrained · 12",
        PrimaryFill::Accent => "Accent · 9",
    };
    let sec_sub = if style.elements.elevation == ElevationStyle::HoverGlow {
        "Hover glow"
    } else {
        match style.secondary {
            SecondaryStyle::Plate => "Edge: Plate",
            SecondaryStyle::Bordered => "Edge: Border",
            SecondaryStyle::Outline => "Edge: Outline",
        }
    };
    let ghost_sub = match style.ghost_rest {
        GhostRest::Muted => "Muted · 11",
        GhostRest::Primary => "Primary · 12",
    };

    surface_box(
        ui,
        cs,
        surface,
        col_w,
        pad,
        surf_r,
        fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            let label_w = 124.0;
            let dis_w = 136.0;
            let voice_w = ((inner_w - label_w - dis_w) / 2.0).floor();
            let col_widths = [voice_w, voice_w, dis_w];

            // Column headers
            ui.horizontal(|ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(label_w);
                for (hdr, w) in [
                    ("Default", col_widths[0]),
                    ("Danger", col_widths[1]),
                    ("Disabled", col_widths[2]),
                ] {
                    ui.allocate_ui_with_layout(
                        vec2(w, 18.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_size(vec2(w, 18.0));
                            paint_role(
                                ui,
                                cs,
                                TextRole::Caption,
                                Ink::Tertiary,
                                Some(Weight::Strong),
                                hdr,
                                w - 8.0,
                                1,
                            );
                        },
                    );
                }
            });
            vgap(ui, Space::S8);
            hairline(ui, cs, inner_w);

            // Row 1: Primary (Default obeys your Primary fill choice; Danger is solid-red confirm)
            matrix_row(ui, cs, inner_w, label_w, "Primary", pri_sub, &col_widths, |ui, col| {
                match col {
                    0 => {
                        Button::primary(cs, "New note")
                            .style(style)
                            .tone(pri_tone)
                            .icon(phosphor::NOTE_PENCIL)
                            .shortcut("⌘N")
                            .id(Id::unique("sys_p_def"))
                            .show(ui);
                    }
                    1 => {
                        Button::primary(cs, "Delete folder")
                            .style(style)
                            .danger()
                            .icon(phosphor::TRASH)
                            .id(Id::unique("sys_p_dng"))
                            .show(ui);
                    }
                    _ => {
                        Button::primary(cs, "New note")
                            .style(style)
                            .tone(pri_tone)
                            .disabled(true)
                            .id(Id::unique("sys_p_dis"))
                            .show(ui);
                    }
                }
            });
            hairline(ui, cs, inner_w);

            // Row 2: Secondary (inherits Elements Control edge + Quiet danger)
            matrix_row(ui, cs, inner_w, label_w, "Secondary", sec_sub, &col_widths, |ui, col| {
                match col {
                    0 => {
                        Button::secondary(cs, "New folder")
                            .style(style)
                            .plate_fill(fill)
                            .icon(phosphor::FOLDER_PLUS)
                            .id(Id::unique("sys_s_def"))
                            .show(ui);
                    }
                    1 => {
                        Button::secondary(cs, "Delete note")
                            .style(style)
                            .danger()
                            .plate_fill(fill)
                            .icon(phosphor::TRASH)
                            .id(Id::unique("sys_s_dng"))
                            .show(ui);
                    }
                    _ => {
                        Button::secondary(cs, "New folder")
                            .style(style)
                            .plate_fill(fill)
                            .disabled(true)
                            .id(Id::unique("sys_s_dis"))
                            .show(ui);
                    }
                }
            });
            hairline(ui, cs, inner_w);

            // Row 3: Ghost (inherits Ghost rest + Quiet danger)
            matrix_row(ui, cs, inner_w, label_w, "Ghost", ghost_sub, &col_widths, |ui, col| {
                match col {
                    0 => {
                        Button::ghost(cs, "Cancel")
                            .style(style)
                            .shortcut("⎋")
                            .id(Id::unique("sys_g_def"))
                            .show(ui);
                    }
                    1 => {
                        Button::ghost(cs, "Revoke")
                            .style(style)
                            .danger()
                            .icon(phosphor::TRASH)
                            .id(Id::unique("sys_g_dng"))
                            .show(ui);
                    }
                    _ => {
                        Button::ghost(cs, "Cancel")
                            .style(style)
                            .disabled(true)
                            .id(Id::unique("sys_g_dis"))
                            .show(ui);
                    }
                }
            });

            hairline(ui, cs, inner_w);

            // Band B: Scale & Anatomy (compact 2-row strip inside the same card)
            strip_row(ui, cs, inner_w, label_w, "Sizes", "28 · 32 · 36", 40.0, |ui| {
                Button::primary(cs, "Compact")
                    .style(style)
                    .tone(pri_tone)
                    .size(ButtonSize::Compact)
                    .id(Id::unique("sz_c"))
                    .show(ui);
                Button::primary(cs, "Default")
                    .style(style)
                    .tone(pri_tone)
                    .size(ButtonSize::Default)
                    .id(Id::unique("sz_d"))
                    .show(ui);
                Button::primary(cs, "Large")
                    .style(style)
                    .tone(pri_tone)
                    .size(ButtonSize::Large)
                    .id(Id::unique("sz_l"))
                    .show(ui);

                let (div, _) = ui.allocate_exact_size(vec2(16.0, 24.0), Sense::hover());
                ui.painter().vline(
                    div.center().x,
                    (div.top() + 3.0)..=(div.bottom() - 3.0),
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                );

                Button::icon_only(cs, Emphasis::Secondary, phosphor::GEAR)
                    .style(style)
                    .size(ButtonSize::Compact)
                    .plate_fill(fill)
                    .id(Id::unique("sz_ic_c"))
                    .show(ui);
                Button::icon_only(cs, Emphasis::Secondary, phosphor::PUSH_PIN)
                    .style(style)
                    .size(ButtonSize::Default)
                    .plate_fill(fill)
                    .id(Id::unique("sz_ic_d"))
                    .show(ui);
                Button::icon_only(cs, Emphasis::Primary, phosphor::NOTE_PENCIL)
                    .style(style)
                    .tone(pri_tone)
                    .size(ButtonSize::Large)
                    .id(Id::unique("sz_ic_l"))
                    .show(ui);
            });

            hairline(ui, cs, inner_w);

            strip_row(ui, cs, inner_w, label_w, "Anatomy", "All slots", 36.0, |ui| {
                Button::secondary(cs, "Label")
                    .style(style)
                    .size(ButtonSize::Compact)
                    .plate_fill(fill)
                    .id(Id::unique("ana_lbl"))
                    .show(ui);
                Button::secondary(cs, "Filter")
                    .style(style)
                    .size(ButtonSize::Compact)
                    .plate_fill(fill)
                    .icon(phosphor::FUNNEL)
                    .id(Id::unique("ana_ico"))
                    .show(ui);
                Button::secondary(cs, "New note")
                    .style(style)
                    .size(ButtonSize::Compact)
                    .plate_fill(fill)
                    .icon(phosphor::NOTE_PENCIL)
                    .shortcut("⌘N")
                    .id(Id::unique("ana_kbd"))
                    .show(ui);
                Button::secondary(cs, "Export")
                    .style(style)
                    .size(ButtonSize::Compact)
                    .plate_fill(fill)
                    .trailing_icon(phosphor::CARET_DOWN)
                    .id(Id::unique("ana_caret"))
                    .show(ui);
                Button::ghost(cs, "Learn more")
                    .style(style)
                    .size(ButtonSize::Compact)
                    .trailing_icon(phosphor::ARROW_RIGHT)
                    .id(Id::unique("ana_trail"))
                    .show(ui);
            });
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn matrix_row(
    ui: &mut Ui, cs: &ColorSystem, inner_w: f32, label_w: f32, title: &str, subtitle: &str,
    col_widths: &[f32; 3], mut cell: impl FnMut(&mut Ui, usize),
) {
    let row_h = 38.0;
    vgap(ui, Space::S8);
    ui.allocate_ui_with_layout(
        vec2(inner_w, row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(vec2(inner_w, row_h));
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            row_label_col(ui, cs, label_w, row_h, title, subtitle);

            for (idx, &w) in col_widths.iter().enumerate() {
                ui.allocate_ui_with_layout(
                    vec2(w, row_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_size(vec2(w, row_h));
                        cell(ui, idx);
                    },
                );
            }
        },
    );
    vgap(ui, Space::S8);
}

#[allow(clippy::too_many_arguments)]
fn strip_row(
    ui: &mut Ui, cs: &ColorSystem, inner_w: f32, label_w: f32, title: &str, subtitle: &str,
    row_h: f32, content: impl FnOnce(&mut Ui),
) {
    vgap(ui, Space::S8);
    ui.allocate_ui_with_layout(
        vec2(inner_w, row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(vec2(inner_w, row_h));
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            row_label_col(ui, cs, label_w, row_h, title, subtitle);

            ui.allocate_ui_with_layout(
                vec2((inner_w - label_w).max(160.0), row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                    content(ui);
                },
            );
        },
    );
    vgap(ui, Space::S8);
}

fn row_label_col(
    ui: &mut Ui, cs: &ColorSystem, label_w: f32, row_h: f32, title: &str, subtitle: &str,
) {
    ui.allocate_ui_with_layout(
        vec2(label_w, row_h),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_size(vec2(label_w, row_h));
            ui.set_max_width(label_w);
            ui.add_space(((row_h - 32.0) * 0.5).max(1.0));
            paint_role(
                ui,
                cs,
                TextRole::Ui,
                Ink::Primary,
                Some(Weight::Strong),
                title,
                label_w - 10.0,
                1,
            );
            paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, subtitle, label_w - 10.0, 1);
        },
    );
}

// ---------------------------------------------------------------------------
// 03 · Interactive Behaviors (2×2 Elevated Sandbox Grid)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn show_interactive_behaviors(
    ui: &mut Ui, cs: &ColorSystem, style: ButtonStyle, st: &mut ButtonLabState, now: f64,
    sync_id: Id, refresh_id: Id, col_w: f32,
) {
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();
    let pri_tone = style.primary.tone();

    // Row 1: Copy feedback | Async loading
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        behavior_card(
            ui,
            cs,
            style,
            half_w,
            "Copy feedback",
            "Width-locked 1.25s · siblings never shift",
            |ui, fill| {
                Button::secondary(cs, "Copy link")
                    .style(style)
                    .plate_fill(fill)
                    .icon(phosphor::LINK)
                    .copy_feedback(Id::unique("beh_copy_link"))
                    .show(ui);
                Button::secondary(cs, "Copy key")
                    .style(style)
                    .plate_fill(fill)
                    .icon(phosphor::COPY)
                    .copy_feedback(Id::unique("beh_copy_key"))
                    .show(ui);
                Button::icon_only(cs, Emphasis::Ghost, phosphor::COPY)
                    .style(style)
                    .copy_feedback(Id::unique("beh_copy_icon"))
                    .show(ui);
            },
        );

        behavior_card(
            ui,
            cs,
            style,
            half_w,
            "Async loading",
            "Inline spinner → checkmark",
            |ui, fill| {
                let r_sync = Button::primary(cs, "Sync now")
                    .style(style)
                    .tone(pri_tone)
                    .icon(phosphor::CLOUD_ARROW_UP)
                    .loading(st.sync_until.is_some())
                    .id(sync_id)
                    .show(ui);
                if activated(&r_sync) {
                    st.sync_until = Some(now + 1.35);
                    ui.ctx().request_repaint();
                }

                let r_ref = Button::secondary(cs, "Refresh")
                    .style(style)
                    .plate_fill(fill)
                    .icon(phosphor::ARROWS_CLOCKWISE)
                    .loading(st.refresh_until.is_some())
                    .id(refresh_id)
                    .show(ui);
                if activated(&r_ref) {
                    st.refresh_until = Some(now + 1.15);
                    ui.ctx().request_repaint();
                }
            },
        );
    });

    vgap(ui, Space::S12);

    // Row 2: Two-step danger | Hero Glow-Shadow (Large 36pt)
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        let armed = st.delete_armed_until.is_some();
        behavior_card(
            ui,
            cs,
            style,
            half_w,
            "Two-step danger",
            if armed {
                "Armed — click again to confirm"
            } else {
                "First click arms solid red for 3s"
            },
            |ui, fill| {
                let r_del = if armed {
                    Button::primary(cs, "Confirm delete?")
                        .style(style)
                        .danger()
                        .icon(phosphor::TRASH)
                        .id(Id::unique("beh_del_2step"))
                        .show(ui)
                } else {
                    Button::secondary(cs, "Delete note")
                        .style(style)
                        .danger()
                        .plate_fill(fill)
                        .icon(phosphor::TRASH)
                        .id(Id::unique("beh_del_2step"))
                        .show(ui)
                };
                if activated(&r_del) {
                    if armed {
                        st.delete_armed_until = None;
                        trigger_feedback(ui.ctx(), Id::unique("beh_del_2step"));
                    } else {
                        st.delete_armed_until = Some(now + 3.0);
                        ui.ctx().request_repaint();
                    }
                }
            },
        );

        let (zr, zh) = style.elements.glow_lift.z_labels();
        let glow_sub = format!("Large 36pt · hover & hold (z={zr} → {zh} → 0)");
        behavior_card(ui, cs, style, half_w, "Hero Glow-Shadow", &glow_sub, |ui, fill| {
            Button::glow_shadow(cs, "Download for macOS")
                .style(style)
                .plate_fill(fill)
                .icon(phosphor::DOWNLOAD_SIMPLE)
                .id(Id::unique("beh_hero_glow"))
                .show(ui);
        });
    });
}

fn behavior_card(
    ui: &mut Ui, cs: &ColorSystem, style: ButtonStyle, width: f32, title: &str, subtitle: &str,
    controls: impl FnOnce(&mut Ui, Color32),
) {
    let surface = style.elements.surface;
    let surf_r = style.elements.corner.surface_radius();
    let pad = Space::S16.pts();
    let fill = surface.card_fill(cs);

    surface_box(
        ui,
        cs,
        surface,
        width,
        pad,
        surf_r,
        fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            paint_role(ui, cs, TextRole::Ui, Ink::Primary, Some(Weight::Strong), title, inner_w, 1);
            paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, subtitle, inner_w, 1);
            vgap(ui, Space::S12);
            ui.allocate_ui_with_layout(
                vec2(inner_w, 40.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(inner_w, 40.0));
                    ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                    controls(ui, fill);
                },
            );
        },
    );
}

// ---------------------------------------------------------------------------
// 04 · Real Lockbook Contexts (Surface-Aware Pairing)
// ---------------------------------------------------------------------------

fn show_real_contexts(
    ui: &mut Ui, cs: &ColorSystem, style: ButtonStyle, st: &mut ButtonLabState, col_w: f32,
) {
    let pri_tone = style.primary.tone();
    let pad = Space::S16.pts();
    let surf_r = style.elements.corner.surface_radius();
    let surface = style.elements.surface;
    let canvas_fill = surface.card_fill(cs);

    // 1. Folder Home Header (SurfaceGround::Canvas · Neutral 1)
    context_label(ui, cs, "Folder home header", "Canvas · Neutral 1");
    surface_box(
        ui,
        cs,
        surface,
        col_w,
        pad,
        surf_r,
        canvas_fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            let row_h = ButtonSize::Default.height();
            ui.allocate_ui_with_layout(
                vec2(inner_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(inner_w, row_h));
                    let (t_shaped, t_m) = prepare_custom(
                        ui.ctx(),
                        "Architecture",
                        TextRole::Heading.size(),
                        TextRole::Heading.line_height(),
                        Weight::Strong,
                        Ink::Primary.resolve(cs),
                        240.0,
                        1,
                        false,
                        true,
                    );
                    let (tr, _) =
                        ui.allocate_exact_size(vec2(t_m.box_rect.width(), row_h), Sense::hover());
                    paint_on_baseline(
                        ui.painter(),
                        t_shaped,
                        t_m,
                        tr.left(),
                        tr.center().y + t_m.ascender_h * 0.5,
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                        Button::primary(cs, "New note")
                            .style(style)
                            .tone(pri_tone)
                            .icon(phosphor::NOTE_PENCIL)
                            .shortcut("⌘N")
                            .id(Id::unique("ctx_fh_new_note"))
                            .show(ui);
                        Button::secondary(cs, "New folder")
                            .style(style)
                            .plate_fill(canvas_fill)
                            .icon(phosphor::FOLDER_PLUS)
                            .id(Id::unique("ctx_fh_new_folder"))
                            .show(ui);
                        let r_pin = Button::icon_only(cs, Emphasis::Ghost, phosphor::PUSH_PIN)
                            .style(style)
                            .selected(st.header_pinned)
                            .icon_morph(true)
                            .id(Id::unique("ctx_fh_pin"))
                            .show(ui);
                        if activated(&r_pin) {
                            st.header_pinned = !st.header_pinned;
                        }
                    });
                },
            );
        },
    );

    vgap(ui, Space::S16);

    // 2. Dialog Footers (Normal + Destructive on Canvas)
    context_label(ui, cs, "Dialog footers", "Canvas · Neutral 1 · primary vs. destructive commit");
    surface_box(
        ui,
        cs,
        surface,
        col_w,
        pad,
        surf_r,
        canvas_fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            let row_h = ButtonSize::Default.height();
            ui.allocate_ui_with_layout(
                vec2(inner_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(inner_w, row_h));
                    Button::ghost(cs, "Copy share link")
                        .style(style)
                        .icon(phosphor::LINK)
                        .copy_feedback(Id::unique("ctx_dlg_copy"))
                        .show(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                        Button::primary(cs, "Share")
                            .style(style)
                            .tone(pri_tone)
                            .shortcut("⏎")
                            .id(Id::unique("ctx_dlg_share"))
                            .show(ui);
                        Button::ghost(cs, "Cancel")
                            .style(style)
                            .shortcut("⎋")
                            .id(Id::unique("ctx_dlg_cancel"))
                            .show(ui);
                    });
                },
            );

            vgap(ui, Space::S12);
            hairline(ui, cs, inner_w);
            vgap(ui, Space::S12);

            ui.allocate_ui_with_layout(
                vec2(inner_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(inner_w, row_h));
                    let (w_sh, w_m) = prepare_custom(
                        ui.ctx(),
                        "Permanent action · cannot be undone",
                        TextRole::Caption.size(),
                        TextRole::Caption.line_height(),
                        Weight::Regular,
                        Ink::Tertiary.resolve(cs),
                        280.0,
                        1,
                        false,
                        false,
                    );
                    let (wr, _) =
                        ui.allocate_exact_size(vec2(w_m.box_rect.width(), row_h), Sense::hover());
                    paint_on_baseline(
                        ui.painter(),
                        w_sh,
                        w_m,
                        wr.left(),
                        wr.center().y + w_m.ascender_h * 0.5,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                        Button::primary(cs, "Delete 3 files")
                            .style(style)
                            .danger()
                            .icon(phosphor::TRASH)
                            .id(Id::unique("ctx_dlg_del"))
                            .show(ui);
                        Button::ghost(cs, "Cancel")
                            .style(style)
                            .shortcut("⎋")
                            .id(Id::unique("ctx_dlg_del_cancel"))
                            .show(ui);
                    });
                },
            );
        },
    );

    vgap(ui, Space::S16);

    // 3. Editor Toolbar (SurfaceGround::Chrome · Neutral 2 · Compact 28pt)
    context_label(ui, cs, "Editor toolbar", "Chrome · Neutral 2 · Compact 28pt");
    let chrome_fill = cs.neutral.subtle_bg();
    surface_box(
        ui,
        cs,
        surface,
        col_w,
        Space::S8.pts(),
        surf_r,
        chrome_fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            let row_h = ButtonSize::Compact.height();
            ui.allocate_ui_with_layout(
                vec2(inner_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(inner_w, row_h));
                    ui.spacing_mut().item_spacing = vec2(Space::S4.pts(), 0.0);

                    let tb_icons = [
                        phosphor::TEXT_B,
                        phosphor::TEXT_ITALIC,
                        phosphor::CODE_BLOCK,
                        phosphor::LIST_BULLETS,
                        phosphor::TABLE,
                    ];
                    for (i, icon) in tb_icons.iter().enumerate() {
                        let r = Button::icon_only(cs, Emphasis::Ghost, icon)
                            .style(style)
                            .size(ButtonSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .selected(st.tb_fmt[i])
                            .id(Id::unique(("ctx_tb_fmt", i)))
                            .show(ui);
                        if activated(&r) {
                            st.tb_fmt[i] = !st.tb_fmt[i];
                        }
                    }

                    let (div, _) = ui.allocate_exact_size(vec2(12.0, row_h), Sense::hover());
                    ui.painter().vline(
                        div.center().x,
                        (div.top() + 5.0)..=(div.bottom() - 5.0),
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                    );

                    let r_out = Button::ghost(cs, "Outline")
                        .style(style)
                        .size(ButtonSize::Compact)
                        .ground(SurfaceGround::Chrome)
                        .icon(phosphor::LIST_DASHES)
                        .selected(st.outline_open)
                        .id(Id::unique("ctx_tb_outline"))
                        .show(ui);
                    if activated(&r_out) {
                        st.outline_open = !st.outline_open;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::S4.pts(), 0.0);
                        Button::icon_only(cs, Emphasis::Ghost, phosphor::DOTS_THREE)
                            .style(style)
                            .size(ButtonSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .id(Id::unique("ctx_tb_more"))
                            .show(ui);
                        Button::secondary(cs, "Share")
                            .style(style)
                            .size(ButtonSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .plate_fill(chrome_fill)
                            .icon(phosphor::USERS)
                            .id(Id::unique("ctx_tb_share"))
                            .show(ui);
                    });
                },
            );
        },
    );

    vgap(ui, Space::S16);

    // 4. Tinted Surface Callout (SurfaceGround::Tinted · Accent 1)
    let acc = cs.accent();
    context_label(
        ui,
        cs,
        "Tinted surface CTA",
        "Tinted · Accent 1 · steps 3–12 inherit accent hue",
    );
    let tinted_fill = acc.subtle_bg();
    surface_box(
        ui,
        cs,
        surface,
        col_w,
        Space::S16.pts(),
        surf_r,
        tinted_fill,
        acc.border_subtle(),
        |ui, inner_w| {
            let (h_sh, h_m) = prepare_custom(
                ui.ctx(),
                "Lockbook for Android",
                TextRole::Title.size(),
                TextRole::Title.line_height(),
                Weight::Strong,
                acc.text_high(),
                inner_w,
                1,
                false,
                false,
            );
            let (hr, _) =
                ui.allocate_exact_size(vec2(inner_w, h_m.box_rect.height()), Sense::hover());
            paint_on_baseline(
                ui.painter(),
                h_sh,
                h_m,
                hr.left(),
                hr.top() + h_m.first_baseline_offset,
            );
            vgap(ui, Space::S4);

            let (b_sh, b_m) = prepare_custom(
                ui.ctx(),
                "Private, end-to-end encrypted notes synced straight to your vault.",
                TextRole::Ui.size(),
                TextRole::Ui.line_height(),
                Weight::Regular,
                acc.text_low(),
                inner_w,
                2,
                false,
                false,
            );
            let (br, _) =
                ui.allocate_exact_size(vec2(inner_w, b_m.box_rect.height()), Sense::hover());
            paint_on_baseline(
                ui.painter(),
                b_sh,
                b_m,
                br.left(),
                br.top() + b_m.first_baseline_offset,
            );
            vgap(ui, Space::S12);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                Button::primary(cs, "Download APK")
                    .style(style)
                    .tone(pri_tone)
                    .ground(SurfaceGround::Tinted)
                    .icon(phosphor::DOWNLOAD_SIMPLE)
                    .id(Id::unique("ctx_tint_dl"))
                    .show(ui);
                Button::secondary(cs, "View source")
                    .style(style)
                    .ground(SurfaceGround::Tinted)
                    .plate_fill(tinted_fill)
                    .id(Id::unique("ctx_tint_src"))
                    .show(ui);
                Button::ghost(cs, "Verify SHA-256")
                    .style(style)
                    .ground(SurfaceGround::Tinted)
                    .trailing_icon(phosphor::ARROW_RIGHT)
                    .id(Id::unique("ctx_tint_sha"))
                    .show(ui);
            });
        },
    );
}
