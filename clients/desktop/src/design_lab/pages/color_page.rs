//! 12-step Color calibration page built purely out of our `4pt`
//! [`crate::design_lab::kit::space`], [`crate::design_lab::kit::text`], and 12-step [`crate::design_lab::kit::color`] primitives.
//!
//! Displays the full 12-step scale for Neutral and every theme hue in the
//! active mode alongside the exact inverse mode—no component mockups.

use egui::{Align2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::theme::palette_v2::Mode;

use super::scaffold::{section_head, telemetry_strip};
use crate::design_lab::kit::color::{
    ColorSystem, Hue, STEP_ROLES, Scale12, apca_lc, contrast_label_on, hex, srgb_to_oklch,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_aligned_custom, paint_callout, paint_role,
};

const LABEL_COL_W: f32 = 79.0;

pub fn show(ui: &mut Ui, cs: &ColorSystem, left_x: f32, col_w: f32) {
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();
    let acc = cs.accent();

    // ---------------------------------------------------------------
    // Page Header + Live Telemetry
    // ---------------------------------------------------------------
    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Color", col_w, 2);
    vgap(ui, Space::S12);

    let intro = "Color in Lockbook is mostly quiet, with a few hues that mean something. Each ramp runs twelve steps from background to text.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);
    vgap(ui, Space::S24);

    let mode_label = match cs.mode {
        Mode::Dark => "Dark",
        Mode::Light => "Light",
    };
    let stats = [
        ("THEME", cs.seed.name.to_owned()),
        ("MODE", mode_label.to_owned()),
        (
            "ACCENT",
            match cs.accent_hue_deg() {
                Some(deg) => format!("{} · {:.0}°", cs.seed.accent.name(), deg),
                None => "Ink · monochrome".to_owned(),
            },
        ),
        ("STEP 12 / 2", format!("Lc {:.0}", apca_lc(acc.text_high(), acc.subtle_bg()))),
        ("STEP 11 / 2", format!("Lc {:.0}", apca_lc(acc.text_low(), acc.subtle_bg()))),
        ("SOLID 9", format!("Lc {:.0}", apca_lc(acc.on_solid, acc.solid()))),
    ];
    telemetry_strip(ui, cs, col_w, &stats);

    // ---------------------------------------------------------------
    // 01 · Active Mode — All Theme Scales (Neutral + 6 Hues)
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    let active_upper = match cs.mode {
        Mode::Dark => "DARK MODE",
        Mode::Light => "LIGHT MODE",
    };
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        &format!("01 · {active_upper}"),
        "Backgrounds, states, borders, solids, and text",
    );

    paint_scale_matrix(ui, cs, left_x, col_w);

    // ---------------------------------------------------------------
    // 02 · Inverse Mode — All Theme Scales on Opposite Canvas
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    let opp_mode = match cs.mode {
        Mode::Dark => Mode::Light,
        Mode::Light => Mode::Dark,
    };
    let opp_upper = match opp_mode {
        Mode::Dark => "DARK MODE",
        Mode::Light => "LIGHT MODE",
    };
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        &format!("02 · OPPOSITE MODE ({opp_upper})"),
        "The same palette, derived for the other mode",
    );

    let opp = cs.with_mode(opp_mode);
    paint_inverse_matrix(ui, cs, &opp, left_x, col_w);
}

// ---------------------------------------------------------------------------
// 12-Step Matrix Layout (aligned column-for-column across both polarities)
// ---------------------------------------------------------------------------

fn scale_columns(left_x: f32, col_w: f32) -> ([(f32, f32); 12], [(usize, usize, &'static str); 5]) {
    let groups: [(usize, usize, &str); 5] = [
        (0, 1, "1–2 · BG"),
        (2, 4, "3–5 · UI"),
        (5, 7, "6–8 · BORDERS"),
        (8, 9, "9–10 · SOLID"),
        (10, 11, "11–12 · TEXT"),
    ];
    let grid_x = left_x + LABEL_COL_W;
    let grid_w = (col_w - LABEL_COL_W).max(240.0);
    let intra = 3.0_f32; // 7 intra-group gaps
    let inter = 9.0_f32; // 4 inter-group gaps
    let sw = ((grid_w - intra * 7.0 - inter * 4.0) / 12.0).floor();

    let mut cols = [(0.0_f32, sw); 12];
    let mut x = grid_x;
    for i in 0..12 {
        cols[i] = (x, sw);
        let is_group_end = matches!(i, 1 | 4 | 7 | 9);
        x += sw + if is_group_end { inter } else { intra };
    }
    (cols, groups)
}

fn paint_scale_matrix(ui: &mut Ui, cs: &ColorSystem, left_x: f32, col_w: f32) {
    let (cols, groups) = scale_columns(left_x, col_w);

    // Group headers + step numbers + short role labels
    let (hdr, _) = ui.allocate_exact_size(vec2(col_w, 34.0), Sense::hover());
    for (start, end, label) in groups {
        let x0 = cols[start].0;
        let x1 = cols[end].0 + cols[end].1;
        paint_callout(ui, x0, hdr.top() + 5.0, label, cs.muted_text, Align2::LEFT_CENTER);
        ui.painter()
            .hline(x0..=x1, hdr.top() + 13.0, Stroke::new(1.0, cs.neutral.border_subtle()));
    }
    for (idx, &(x, _w)) in cols.iter().enumerate() {
        let n = idx + 1;
        paint_aligned_custom(
            ui,
            x,
            hdr.top() + 24.0,
            &format!("{n:<2} {}", short_step_tag(n)),
            9.0,
            12.0,
            Weight::Regular,
            cs.neutral.text_low(),
            true,
            Align2::LEFT_CENTER,
        );
    }

    vgap(ui, Space::S8);

    // Row 0: Neutral
    let neutral_c = srgb_to_oklch(cs.neutral.app_bg()).c;
    paint_hue_row(
        ui,
        cs,
        "Neutral",
        &format!("C {:.2}", neutral_c),
        false,
        &cs.neutral,
        &cols,
        col_w,
    );
    vgap(ui, Space::S12);

    // Rows 1..=6: Every chromatic hue in the theme
    for (idx, hue) in Hue::ALL.into_iter().enumerate() {
        if idx > 0 {
            vgap(ui, Space::S8);
        }
        let sc = cs.scale(hue);
        let is_accent = cs.seed.accent.hue() == Some(hue);
        let sub = format!("{:.0}°", cs.seed.hues[hue.index()]);
        paint_hue_row(ui, cs, hue.name(), &sub, is_accent, &sc, &cols, col_w);
    }

    vgap(ui, Space::S16);

    // Compact step role key along the bottom
    let (key_r, _) = ui.allocate_exact_size(vec2(col_w, 26.0), Sense::hover());
    let line1: String = (0..6)
        .map(|i| format!("{} {}", i + 1, STEP_ROLES[i]))
        .collect::<Vec<_>>()
        .join("   ·   ");
    let line2: String = (6..12)
        .map(|i| format!("{} {}", i + 1, STEP_ROLES[i]))
        .collect::<Vec<_>>()
        .join("   ·   ");
    paint_aligned_custom(
        ui,
        left_x + LABEL_COL_W,
        key_r.top() + 6.0,
        &line1,
        11.0,
        14.0,
        Weight::Regular,
        cs.muted_text,
        false,
        Align2::LEFT_CENTER,
    );
    paint_aligned_custom(
        ui,
        left_x + LABEL_COL_W,
        key_r.top() + 20.0,
        &line2,
        11.0,
        14.0,
        Weight::Regular,
        cs.muted_text,
        false,
        Align2::LEFT_CENTER,
    );
}

fn paint_inverse_matrix(
    ui: &mut Ui, host_cs: &ColorSystem, opp: &ColorSystem, left_x: f32, col_w: f32,
) {
    let pad_x = Space::S16.pts();

    // Reserve a background layer shape first, render the exact same column-aligned
    // matrix on top, then fill the full-width opposite-polarity backdrop behind it.
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let top_y = ui.next_widget_position().y;

    vgap(ui, Space::S24);
    paint_scale_matrix(ui, opp, left_x, col_w);
    vgap(ui, Space::S24);

    let bot_y = ui.next_widget_position().y;
    let backdrop =
        Rect::from_min_max(pos2(left_x - pad_x, top_y), pos2(left_x + col_w + pad_x, bot_y));
    ui.painter()
        .set(bg_idx, egui::Shape::rect_filled(backdrop, 0.0, opp.neutral.app_bg()));
    ui.painter().rect_stroke(
        backdrop,
        0.0,
        Stroke::new(1.0, host_cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_hue_row(
    ui: &mut Ui, cs: &ColorSystem, name: &str, subtitle: &str, is_accent: bool, scale: &Scale12,
    cols: &[(f32, f32); 12], col_w: f32,
) {
    let row_h = 38.0;
    let (row, _) = ui.allocate_exact_size(vec2(col_w, row_h), Sense::hover());

    // Left row label
    let title = if is_accent { format!("{name} *") } else { name.to_owned() };
    let title_col = if is_accent { scale.text_low() } else { cs.neutral.text_high() };
    paint_aligned_custom(
        ui,
        row.left(),
        row.center().y - 6.0,
        &title,
        12.0,
        16.0,
        if is_accent { Weight::Strong } else { Weight::Regular },
        title_col,
        false,
        Align2::LEFT_CENTER,
    );
    paint_aligned_custom(
        ui,
        row.left(),
        row.center().y + 7.0,
        subtitle,
        10.0,
        14.0,
        Weight::Regular,
        cs.muted_text,
        true,
        Align2::LEFT_CENTER,
    );

    // 12 color tiles
    for (idx, &(x, w)) in cols.iter().enumerate() {
        let step_num = idx + 1;
        let col = scale.step(step_num);
        let lch = srgb_to_oklch(col);
        let sr = Rect::from_min_size(pos2(x, row.top()), vec2(w, row_h));

        ui.painter().rect_filled(sr, 0.0, col);
        if step_num <= 2 {
            ui.painter().rect_stroke(
                sr,
                0.0,
                Stroke::new(1.0, scale.border_subtle()),
                StrokeKind::Inside,
            );
        }

        let ink =
            if step_num == 9 || step_num == 10 { scale.on_solid } else { contrast_label_on(col) };

        paint_aligned_custom(
            ui,
            sr.left() + 4.0,
            sr.top() + 10.0,
            &format!("{:.2}", lch.l),
            9.5,
            12.0,
            Weight::Regular,
            ink,
            true,
            Align2::LEFT_CENTER,
        );
        paint_aligned_custom(
            ui,
            sr.left() + 4.0,
            sr.bottom() - 9.0,
            &hex(col),
            8.0,
            10.0,
            Weight::Regular,
            ink.gamma_multiply(0.76),
            true,
            Align2::LEFT_CENTER,
        );
    }
}

const fn short_step_tag(n: usize) -> &'static str {
    match n {
        1 => "bg",
        2 => "sub",
        3 => "ui",
        4 => "hov",
        5 => "act",
        6 => "sub",
        7 => "bdr",
        8 => "foc",
        9 => "sol",
        10 => "hov",
        11 => "low",
        12 => "hi",
        _ => "",
    }
}
