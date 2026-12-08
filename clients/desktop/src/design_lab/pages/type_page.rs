//! Typography & Spacing calibration page built purely out of our `4pt`
//! [`crate::design_lab::kit::space`], [`crate::design_lab::kit::text`], and 12-step [`crate::design_lab::kit::color`] primitives.
//!
//! The page chrome itself renders as clean, unadorned typography. Metric
//! overlays live exclusively inside the diagnostic graphics below, styled
//! strictly from our 12-step [`ColorSystem`] scales (zero hardcoded RGBs).

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{section_head, telemetry_strip};
use crate::design_lab::kit::color::{ColorSystem, Hue};
use crate::design_lab::kit::elements::{IconStyle, paint_icon_centered};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::text::{
    FontMetrics, Ink, MeasuredText, TextRole, Weight, measure_ch_width, paint_aligned_custom,
    paint_callout, paint_on_baseline, paint_role, prepare_custom,
};

pub fn show(ui: &mut Ui, cs: &ColorSystem, icon_style: IconStyle, left_x: f32, col_w: f32) {
    let g = GuideColors::from_system(cs);

    let metrics_text = FontMetrics::active(false);
    let metrics_mono = FontMetrics::active(true);
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_45 = (ch_prose * 45.0).round();
    let measure_65 = (ch_prose * 65.0).round();
    let measure_75 = (ch_prose * 75.0).round();

    // ---------------------------------------------------------------
    // Page Header + Live Font Telemetry
    // ---------------------------------------------------------------
    paint_role(
        ui,
        cs,
        TextRole::Display,
        Ink::Primary,
        Some(Weight::Strong),
        "Typography & Spacing",
        col_w,
        2,
    );
    vgap(ui, Space::S12);

    let intro = "Words are most of what Lockbook shows. Here is how they are sized and spaced, and the quiet grid that keeps everything in step.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);
    vgap(ui, Space::S24);

    let stats = [
        ("TEXT FACE", workspace_rs::font::system::shown_name(metrics_text.family).to_owned()),
        ("MONO FACE", workspace_rs::font::system::shown_name(metrics_mono.family).to_owned()),
        ("X-HEIGHT", format!("{:.2}em", metrics_text.x_height_em)),
        ("ASCENDER", format!("{:.2}em", metrics_text.ascender_em)),
        ("SIZE ADJUST", format!("{:.2}×", metrics_text.size_adjust)),
        ("1CH @ 15PT", format!("{ch_prose:.1}pt")),
    ];
    telemetry_strip(ui, cs, col_w, &stats);

    // ---------------------------------------------------------------
    // 01 · Glyph Anatomy & Optical Trim Graphic
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · LINE BOX",
        "Cap height, baseline, and the trim above and below",
    );

    let spec_size = 64.0;
    let spec_lh = 88.0; // 22 × 4pt
    let callout_gutter = 168.0;
    let spec_w = (col_w - callout_gutter).max(260.0);
    let anat = paint_annotated_text(
        ui,
        "Hdgxyp 0123",
        spec_size,
        spec_lh,
        Weight::Regular,
        Ink::Primary.resolve(cs),
        spec_w,
        false,
        true,
        false,
        &g,
        Some(left_x + spec_w),
        true,
    );
    let rx = left_x + spec_w + Space::S12.pts();
    paint_callout(
        ui,
        rx,
        anat.box_rect.top() + anat.top_air * 0.45,
        &format!("top air {:.1}pt", anat.top_air),
        g.air_label,
        Align2::LEFT_CENTER,
    );
    paint_callout(
        ui,
        rx,
        anat.ascender_y(0) + 1.0,
        &format!("ascender {:.1}pt ({:.2}em)", anat.ascender_h, metrics_text.ascender_em),
        g.ascender_label,
        Align2::LEFT_CENTER,
    );
    paint_callout(
        ui,
        rx,
        anat.x_height_y(0),
        &format!("x-height {:.1}pt ({:.2}em)", anat.x_h, metrics_text.x_height_em),
        g.x_label,
        Align2::LEFT_CENTER,
    );
    paint_callout(
        ui,
        rx,
        anat.baseline_y(0) - 1.0,
        &format!("baseline y+{:.1}pt", anat.first_baseline_offset),
        g.baseline_label,
        Align2::LEFT_CENTER,
    );
    paint_callout(
        ui,
        rx,
        anat.baseline_y(0) + anat.bottom_air * 0.65,
        &format!("bottom air {:.1}pt", anat.bottom_air),
        g.air_label,
        Align2::LEFT_CENTER,
    );

    vgap(ui, Space::S24);

    // Side-by-side comparison: Raw line-box vs Optical trim
    let pair_gap = Space::S24.pts();
    let half_w = ((col_w - pair_gap) * 0.5).floor();
    let pad = Space::S16.pts();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(pair_gap, 0.0);
        for (trimmed, caption) in [
            (false, "Raw line-box · 16pt pad + half-leading"),
            (true, "Optical trim · 16pt exact ascender-to-baseline"),
        ] {
            ui.allocate_ui_with_layout(
                vec2(half_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, caption, half_w, 1);
                    vgap(ui, Space::S8);

                    let inner_w = half_w - pad * 2.0;
                    let resp = egui::Frame::new().inner_margin(pad).show(ui, |ui| {
                        ui.set_width(inner_w);
                        let span_r = ui.next_widget_position().x + inner_w;
                        let m = paint_annotated_text(
                            ui,
                            "Design System",
                            TextRole::Title.size(),
                            TextRole::Title.line_height(),
                            Weight::Strong,
                            Ink::Primary.resolve(cs),
                            inner_w,
                            false,
                            true,
                            trimmed,
                            &g,
                            Some(span_r),
                            true,
                        );
                        (m.top_air, m.bottom_air)
                    });

                    let box_r = resp.response.rect;
                    let (top_air, bot_air) = resp.inner;
                    ui.painter().rect_stroke(
                        box_r,
                        0.0,
                        Stroke::new(1.0, cs.neutral.border()),
                        StrokeKind::Inside,
                    );

                    let vis_top = if trimmed { pad } else { pad + top_air };
                    let vis_bot = if trimmed { pad } else { pad + bot_air };
                    let callout_col = if trimmed { g.measure_good_label } else { g.air_label };
                    paint_callout(
                        ui,
                        box_r.right() - 6.0,
                        box_r.top() + vis_top * 0.5,
                        &format!("top {:.1}pt", vis_top),
                        callout_col,
                        Align2::RIGHT_CENTER,
                    );
                    paint_callout(
                        ui,
                        box_r.right() - 6.0,
                        box_r.bottom() - vis_bot * 0.5,
                        &format!("bot {:.1}pt", vis_bot),
                        callout_col,
                        Align2::RIGHT_CENTER,
                    );
                },
            );
        }
    });

    // ---------------------------------------------------------------
    // 02 · Coupled Type Scale & Inverse Leading (Clean + Left Rail)
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · TYPE SCALE",
        "Eight roles locked to 4pt line-heights along one left edge",
    );

    let scale_top = ui.next_widget_position().y;
    let specimens: [(TextRole, &str); 8] = [
        (TextRole::Display, "A quiet place to think."),
        (TextRole::Title, "Written here, readable\nonly by you."),
        (TextRole::Heading, "Surface polarity, spacing scale, and quiet controls"),
        (
            TextRole::Prose,
            "Line-height tightens as type grows: 1.60× lets long paragraphs breathe while 1.11× keeps multi-line display titles locked together as one shape.",
        ),
        (TextRole::UiHeading, "Create note · Sync status · Account & Storage"),
        (TextRole::Ui, "New Note · Pin Folder · Share Design System · Synced 12m ago"),
        (
            TextRole::Caption,
            "Saved on this device · secondary notes, helper copy, and option descriptions.",
        ),
        (TextRole::Code, "/Projects/Design System  ·  6 items  ·  ⌘K  ·  0123456789"),
    ];

    let meta_col_w = 196.0;
    let text_col_w = (col_w - meta_col_w - Space::S16.pts()).max(260.0);
    for (idx, (role, copy)) in specimens.into_iter().enumerate() {
        if idx > 0 {
            vgap(ui, Space::S16);
        }
        let role_measure = role
            .max_measure_ch()
            .map(|ch| (ch * ch_prose * (role.size() / TextRole::Prose.size())).min(text_col_w))
            .unwrap_or(text_col_w);
        let measured = paint_role(
            ui,
            cs,
            role,
            if matches!(role, TextRole::Caption | TextRole::Code) {
                Ink::Secondary
            } else {
                Ink::Primary
            },
            None,
            copy,
            role_measure,
            4,
        );
        let spec_str = format!(
            "{} · {}/{}pt ({:.2}×)",
            role.name(),
            role.size() as u32,
            role.line_height() as u32,
            role.ratio()
        );
        paint_callout(
            ui,
            left_x + col_w,
            measured.baseline_y(0),
            &spec_str,
            Ink::Secondary.resolve(cs),
            Align2::RIGHT_CENTER,
        );
        if measured.lines > 1 {
            let grid_str =
                format!("{}×4pt · {} lines", (role.line_height() / 4.0) as u32, measured.lines);
            paint_callout(
                ui,
                left_x + col_w,
                measured.baseline_y(1),
                &grid_str,
                Ink::Tertiary.resolve(cs),
                Align2::RIGHT_CENTER,
            );
        }
    }
    let scale_bottom = ui.next_widget_position().y;
    ui.painter()
        .vline(left_x, scale_top..=scale_bottom, Stroke::new(1.0, g.rail));

    // ---------------------------------------------------------------
    // 03 · Measure (45–65–75ch) & Asymmetric Proximity Graphic
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · MEASURE",
        "Line length at 45, 65, and 75 characters; heading gaps",
    );

    vgap(ui, Space::S12);
    let measure_start_y = ui.next_widget_position().y;
    let prose_w = measure_65.min(col_w);

    paint_role(
        ui,
        cs,
        TextRole::Prose,
        Ink::Primary,
        None,
        "Comfortable reading lives between 45 and 75 characters per line, with ~65ch as the calm midpoint. Too wide and the return sweep back to the left rail tires the eye; too narrow and ragged wraps chop sentences into fragments.",
        prose_w,
        8,
    );

    paint_measured_vgap(ui, Space::SIBLING, "sibling · ½lh", cs);

    paint_role(
        ui,
        cs,
        TextRole::Prose,
        Ink::Primary,
        None,
        "Paragraphs separate by half a line (12pt), keeping them visibly inside the same section while letting each thought start cleanly on the 4pt baseline grid.",
        prose_w,
        8,
    );

    paint_measured_vgap(ui, Space::HEADING_BEFORE, "heading-before · 4×", cs);

    paint_role(
        ui,
        cs,
        TextRole::Heading,
        Ink::Primary,
        Some(Weight::Strong),
        "A heading pulls toward what follows",
        prose_w,
        2,
    );

    paint_measured_vgap(ui, Space::HEADING_AFTER, "heading-after · 1×", cs);

    paint_role(
        ui,
        cs,
        TextRole::Prose,
        Ink::Secondary,
        None,
        "With 32pt above and 8pt below (4:1 ratio), grouping is immediate without needing boxes, borders, or heavy color contrast. If a font's oversized ascenders crowd that 8pt gap, you will see it here immediately.",
        prose_w,
        6,
    );

    let measure_end_y = ui.next_widget_position().y;
    for (ch_lbl, px, line_col, lbl_col, align) in [
        ("45ch min", measure_45, g.measure_limit_line, g.measure_limit_label, Align2::RIGHT_CENTER),
        (
            "65ch target",
            measure_65,
            g.measure_good_line,
            g.measure_good_label,
            Align2::RIGHT_CENTER,
        ),
        ("75ch max", measure_75, g.measure_limit_line, g.measure_limit_label, Align2::LEFT_CENTER),
    ] {
        if px <= col_w {
            let mx = left_x + px;
            ui.painter().vline(
                mx,
                (measure_start_y - 14.0)..=measure_end_y,
                Stroke::new(1.0, line_col),
            );
            let lx = match align {
                Align2::LEFT_CENTER => mx + 5.0,
                _ => mx - 5.0,
            };
            paint_callout(
                ui,
                lx,
                measure_start_y - 8.0,
                &format!("{ch_lbl} ({}pt)", px as u32),
                lbl_col,
                align,
            );
        }
    }

    // ---------------------------------------------------------------
    // 04 · Cross-Size Baseline Lock & Optical Icon Pairing Graphic
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · ALIGNMENT",
        "Mixed sizes on one baseline; icons centered by eye",
    );

    let pairs: [(TextRole, &str, Ink); 4] = [
        (TextRole::Title, "Design System", Ink::Primary),
        (TextRole::Prose, "Notes & docs", Ink::Secondary),
        (TextRole::Ui, "12m ago", Ink::Secondary),
        (TextRole::Code, "/Projects/Design  ⌘K", Ink::Accent),
    ];
    let prepared_pairs: Vec<_> = pairs
        .into_iter()
        .map(|(role, txt, ink)| {
            prepare_custom(
                ui.ctx(),
                txt,
                role.size(),
                role.line_height(),
                role.default_weight(),
                ink.resolve(cs),
                col_w,
                1,
                role.is_mono(),
                role.uses_note_voice(),
            )
        })
        .collect();
    let max_above = prepared_pairs
        .iter()
        .map(|(_, m)| m.first_baseline_offset)
        .fold(0.0_f32, f32::max);
    let max_below = prepared_pairs
        .iter()
        .map(|(_, m)| m.bottom_air)
        .fold(0.0_f32, f32::max);
    let (base_row, _) =
        ui.allocate_exact_size(vec2(col_w, (max_above + max_below).max(28.0)), Sense::hover());
    let shared_base_y = base_row.top() + max_above;
    let mut cursor_x = base_row.left();
    for (shaped, mut m0) in prepared_pairs {
        let top = shared_base_y - m0.first_baseline_offset;
        let pos = pos2(cursor_x, top);
        m0.box_rect = Rect::from_min_size(pos, m0.box_rect.size());
        paint_anatomy_bands(ui.painter(), &m0, &g, None, false);
        let placed = paint_on_baseline(ui.painter(), shaped, m0, cursor_x, shared_base_y);
        paint_anatomy_lines(ui.painter(), &placed, &g, None);
        cursor_x = placed.box_rect.right() + Space::S16.pts();
    }
    ui.painter().hline(
        base_row.left()..=base_row.right(),
        shared_base_y,
        Stroke::new(1.0, g.baseline_line),
    );
    paint_callout(
        ui,
        base_row.right(),
        shared_base_y - 9.0,
        "shared baseline",
        g.baseline_label,
        Align2::RIGHT_CENTER,
    );

    vgap(ui, Space::S16);

    let icon_items = [
        (TextRole::Title, phosphor::FOLDER_OPEN, "Folder Title + Icon"),
        (TextRole::Ui, phosphor::MARKDOWN_LOGO, "UI Row + Icon"),
    ];
    let prepared_icons: Vec<_> = icon_items
        .into_iter()
        .map(|(role, glyph, label)| {
            let (shaped, m0) = prepare_custom(
                ui.ctx(),
                label,
                role.size(),
                role.line_height(),
                role.default_weight(),
                Ink::Primary.resolve(cs),
                col_w,
                1,
                false,
                role.uses_note_voice(),
            );
            (role, glyph, shaped, m0)
        })
        .collect();
    let icon_above = prepared_icons
        .iter()
        .map(|(_, _, _, m)| m.first_baseline_offset)
        .fold(0.0_f32, f32::max);
    let icon_below = prepared_icons
        .iter()
        .map(|(_, _, _, m)| m.bottom_air)
        .fold(0.0_f32, f32::max);
    let (icon_row, _) =
        ui.allocate_exact_size(vec2(col_w, (icon_above + icon_below).max(28.0)), Sense::hover());
    let row_base = icon_row.top() + icon_above;
    let mut ix = icon_row.left();
    for (role, glyph, shaped, m0) in prepared_icons {
        let cap_mid = row_base - m0.ascender_h * 0.5;
        let icon_px = role.size() * 0.85;
        paint_icon_centered(
            ui.painter(),
            pos2(ix + icon_px * 0.5, cap_mid),
            glyph,
            icon_px,
            icon_style,
            cs.accent().text_low(),
        );
        let iw = icon_px;
        let placed =
            paint_on_baseline(ui.painter(), shaped, m0, ix + iw + Space::S8.pts(), row_base);
        ui.painter()
            .hline(ix..=placed.box_rect.right(), cap_mid, Stroke::new(1.0, g.x_line));
        ui.painter().hline(
            ix..=placed.box_rect.right(),
            row_base,
            Stroke::new(0.75, g.baseline_line),
        );
        ix = placed.box_rect.right() + Space::S32.pts();
    }
    paint_callout(
        ui,
        icon_row.right(),
        icon_row.center().y,
        "cap-midpoint icon center",
        g.x_label,
        Align2::RIGHT_CENTER,
    );

    // ---------------------------------------------------------------
    // 05 · The 4pt Spacing Ramp
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "05 · SPACING SCALE",
        "Every gap is a multiple of four points",
    );

    for step in Space::ALL {
        let (r, _) = ui.allocate_exact_size(vec2(col_w, 20.0), Sense::hover());
        let cy = r.center().y;
        paint_aligned_custom(
            ui,
            r.left(),
            cy,
            &format!("{:>2}pt", step.pts() as u32),
            11.5,
            16.0,
            Weight::Regular,
            Ink::Primary.resolve(cs),
            true,
            Align2::LEFT_CENTER,
        );
        let bar_x = r.left() + 48.0;
        let bar_w = step.pts() * 4.0;
        let bar_r = Rect::from_min_size(pos2(bar_x, cy - 5.0), vec2(bar_w.max(2.0), 10.0));
        ui.painter()
            .rect_filled(bar_r, 2.0, cs.accent().ui_bg_active());
        ui.painter().rect_stroke(
            bar_r,
            2.0,
            Stroke::new(1.0, cs.accent().border_subtle()),
            StrokeKind::Inside,
        );
        paint_aligned_custom(
            ui,
            bar_x + 64.0 * 4.0 + 16.0,
            cy,
            step.role_note(),
            12.0,
            16.0,
            Weight::Regular,
            Ink::Secondary.resolve(cs),
            false,
            Align2::LEFT_CENTER,
        );
        vgap(ui, Space::S4);
    }
}

// ---------------------------------------------------------------------------
// Graphic-only metric overlay helpers (100% derived from our 12-step scales)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct GuideColors {
    baseline_line: Color32,
    baseline_label: Color32,
    ascender_line: Color32,
    ascender_label: Color32,
    x_band: Color32,
    x_line: Color32,
    x_label: Color32,
    air_band: Color32,
    air_label: Color32,
    box_edge: Color32,
    rail: Color32,
    measure_good_line: Color32,
    measure_good_label: Color32,
    measure_limit_line: Color32,
    measure_limit_label: Color32,
}

impl GuideColors {
    fn from_system(cs: &ColorSystem) -> Self {
        let red = cs.scale(Hue::Red);
        let blue = cs.scale(Hue::Blue);
        let cyan = cs.scale(Hue::Cyan);
        let green = cs.scale(Hue::Green);
        let yellow = cs.scale(Hue::Yellow);
        Self {
            baseline_line: red.border_hover(),
            baseline_label: red.text_low(),
            ascender_line: blue.border_hover(),
            ascender_label: blue.text_low(),
            x_band: cyan.subtle_bg(),
            x_line: cyan.border_hover(),
            x_label: cyan.text_low(),
            air_band: yellow.subtle_bg(),
            air_label: yellow.text_low(),
            box_edge: cs.neutral.border_subtle(),
            rail: cs.accent().border(),
            measure_good_line: green.border(),
            measure_good_label: green.text_low(),
            measure_limit_line: yellow.border_subtle(),
            measure_limit_label: yellow.text_low(),
        }
    }
}

/// Paint text with opaque Step-2 anatomy bands strictly BEHIND the glyphs and
/// crisp Step-6/8 metric guide hairlines cleanly ON TOP.
#[allow(clippy::too_many_arguments)]
fn paint_annotated_text(
    ui: &mut Ui, text: &str, size: f32, line_height: f32, weight: Weight, color: Color32,
    max_width: f32, mono: bool, voice: bool, trim_optical: bool, g: &GuideColors,
    span_right: Option<f32>, show_air: bool,
) -> MeasuredText {
    let (shaped, mut measured) =
        prepare_custom(ui.ctx(), text, size, line_height, weight, color, max_width, 1, mono, voice);

    let box_min = if trim_optical {
        let trim_size = vec2(measured.ink_rect.width(), measured.ink_rect.height().max(1.0));
        let (alloc, _) = ui.allocate_exact_size(trim_size, Sense::hover());
        let min = pos2(alloc.left(), alloc.top() - measured.top_air);
        measured.box_rect = Rect::from_min_size(min, measured.box_rect.size());
        measured.ink_rect = alloc;
        min
    } else {
        let (alloc, _) = ui.allocate_exact_size(measured.box_rect.size(), Sense::hover());
        measured.box_rect = alloc;
        measured.ink_rect = Rect::from_min_max(
            pos2(alloc.left(), alloc.top() + measured.top_air),
            pos2(alloc.right(), alloc.bottom() - measured.bottom_air),
        );
        alloc.min
    };

    paint_anatomy_bands(ui.painter(), &measured, g, span_right, show_air);
    shaped.paint(ui.painter(), box_min);
    paint_anatomy_lines(ui.painter(), &measured, g, span_right);
    measured
}

fn paint_anatomy_bands(
    painter: &egui::Painter, m: &MeasuredText, g: &GuideColors, span_right: Option<f32>,
    show_air: bool,
) {
    let x0 = m.box_rect.left();
    let x1 = span_right
        .unwrap_or(m.box_rect.right())
        .max(m.box_rect.right());

    if show_air {
        if m.top_air > 0.5 {
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, m.box_rect.top()), pos2(x1, m.ascender_y(0))),
                0.0,
                g.air_band,
            );
        }
        if m.bottom_air > 0.5 {
            let last_b = m.baseline_y(m.lines - 1);
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, last_b), pos2(x1, m.box_rect.bottom())),
                0.0,
                g.air_band,
            );
        }
    }

    for line in 0..m.lines {
        painter.rect_filled(
            Rect::from_min_max(pos2(x0, m.x_height_y(line)), pos2(x1, m.baseline_y(line))),
            0.0,
            g.x_band,
        );
    }
}

fn paint_anatomy_lines(
    painter: &egui::Painter, m: &MeasuredText, g: &GuideColors, span_right: Option<f32>,
) {
    let x0 = m.box_rect.left();
    let x1 = span_right
        .unwrap_or(m.box_rect.right())
        .max(m.box_rect.right());

    let box_span = Rect::from_min_max(pos2(x0, m.box_rect.top()), pos2(x1, m.box_rect.bottom()));
    painter.rect_stroke(box_span, 0.0, Stroke::new(1.0, g.box_edge), StrokeKind::Inside);

    for line in 0..m.lines {
        painter.hline(x0..=x1, m.x_height_y(line), Stroke::new(0.75, g.x_line));
        painter.hline(x0..=x1, m.ascender_y(line), Stroke::new(0.75, g.ascender_line));
        painter.hline(x0..=x1, m.baseline_y(line), Stroke::new(1.0, g.baseline_line));
    }
}

fn paint_measured_vgap(ui: &mut Ui, step: Space, note: &str, cs: &ColorSystem) {
    let h = step.pts();
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());

    let mag = cs.scale(Hue::Magenta);
    let tint = mag.subtle_bg();
    let edge = mag.border_hover();
    let label_col = mag.text_low();

    ui.painter().rect_filled(rect, 0.0, tint);
    let bx = rect.right() - 4.0;
    ui.painter()
        .vline(bx, rect.top()..=rect.bottom(), Stroke::new(1.0, edge));
    ui.painter()
        .hline((bx - 3.0)..=(bx + 3.0), rect.top(), Stroke::new(1.0, edge));
    ui.painter()
        .hline((bx - 3.0)..=(bx + 3.0), rect.bottom(), Stroke::new(1.0, edge));
    paint_callout(
        ui,
        bx - 8.0,
        rect.center().y,
        &format!("{}pt · {note}", h as u32),
        label_col,
        Align2::RIGHT_CENTER,
    );
}
