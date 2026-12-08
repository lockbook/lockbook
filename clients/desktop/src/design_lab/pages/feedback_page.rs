//! Feedback & Status workbench (`LabPage::Feedback`).
//!
//! Covers the calm feedback primitives Lockbook uses everywhere work is in
//! flight, capacity is measured, or something needs attention:
//!
//! - **Options** — badge surface, progress track geometry, progress fill
//!   restraint, inline callout treatment, and preferred loading cue.
//! - `01 · STATUS MARKS & BADGES` — debounced file-tree sync dots, live
//!   sidebar sync footer switcher, semantic badges, counters, and removable
//!   share chips.
//! - `02 · PROGRESS & CAPACITY` — interactive determinate/indeterminate bars,
//!   the sidebar Import Card (running / done / failed), and the Storage Usage
//!   stacked bar with cap marker, legend, and inline folder bars.
//! - `03 · INLINE CALLOUTS` — warning, over-cap danger, offline info, and
//!   recovery confirmation banners.
//! - `04 · LOADING, EMPTY & ERROR STATES` — latency-graded loading cues
//!   (spinner, skeleton, pulse dots) plus calm empty, zero-match, and error
//!   pane states.

use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{captioned, context_label, option_list, section_head};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, SurfaceGround, activated};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::controls::{ControlStyle, Ctl, segmented};
use crate::design_lab::kit::elements::paint_icon_centered;
use crate::design_lab::kit::feedback::{
    Badge, BadgeLead, BadgeStyle, Callout, CalloutStyle, FeedbackStyle, HealthyCue, LoadingCue,
    ProgressFill, ProgressMotion, ProgressShape, StateKind, StateView, StatusTone, UsageSegment,
    paint_progress_bar, paint_progress_bar_animated, paint_pulse_dots, paint_skeleton_bar,
    paint_spinner, paint_status_dot, paint_usage_bar, progress_bar, progress_bar_tracked,
    skeleton_document, skeleton_list, usage_legend,
};
use crate::design_lab::kit::file_icons::FileIcon;
use crate::design_lab::kit::file_row::{FileRow, FileRowState, FileStyle};
use crate::design_lab::kit::input::InputStyle;
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::{hairline, surface_box};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

/// Check whether the pointer is currently inside a specimen card's bounds from last frame
/// so continuous preview animations (spinners, pulses, shimmers) run only on hover.
fn card_hovered(ui: &Ui, id: egui::Id) -> bool {
    ui.ctx()
        .data(|d| d.get_temp::<Rect>(id))
        .is_some_and(|r| ui.rect_contains_pointer(r))
}

fn record_card_rect(ui: &Ui, id: egui::Id, rect: Rect) {
    ui.ctx().data_mut(|d| d.insert_temp(id, rect));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterDemo {
    Synced,
    Syncing,
    Offline,
    OutOfSpace,
    Error,
}

impl FooterDemo {
    const LABELS: [&'static str; 5] = ["Synced", "Syncing", "Offline", "Full", "Error"];

    fn from_idx(idx: usize) -> Self {
        match idx {
            0 => Self::Synced,
            1 => Self::Syncing,
            2 => Self::Offline,
            3 => Self::OutOfSpace,
            _ => Self::Error,
        }
    }
}

#[derive(Clone, Debug)]
struct FeedbackDemoState {
    footer_idx: usize,
    progress_preset: usize,
    import_phase: usize,
    usage_over_cap: bool,
    chips: [bool; 3],
    callout_note: String,
    state_note: String,
}

impl Default for FeedbackDemoState {
    fn default() -> Self {
        Self {
            footer_idx: 0,
            progress_preset: 1,
            import_phase: 0,
            usage_over_cap: false,
            chips: [true, true, true],
            callout_note: "Click an inline action to test callout feedback.".into(),
            state_note: "Empty and error states stay quiet and offer one clear next step.".into(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    ctrl_style: ControlStyle, file_style: FileStyle, fb: &mut FeedbackStyle, left_x: f32,
    col_w: f32,
) {
    let el = btn_style.elements;
    let c = Ctl::new(cs, btn_style, input_style, ctrl_style);

    let state_id = ui.make_persistent_id("design_lab_feedback_demo_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<FeedbackDemoState>(state_id).unwrap_or_default());

    let prose_w =
        (measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false)
            * 65.0)
            .min(col_w);

    paint_role(
        ui,
        cs,
        TextRole::Display,
        Ink::Primary,
        Some(Weight::Strong),
        "Feedback & Status",
        col_w,
        2,
    );
    vgap(ui, Space::S12);
    let intro = "Lockbook should tell you your work is safe without making a fuss. This page sets how loudly it speaks when things are fine, busy, or wrong.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, prose_w, 5);

    vgap(ui, Space::S24);
    show_options(ui, cs, btn_style, fb, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · DOTS & BADGES",
        "Sync dots, footer states, badges, and collaborator chips",
    );
    show_status_marks(ui, &c, file_style, *fb, &mut st, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · PROGRESS",
        "Known and unknown durations, imports, and storage use",
    );
    show_progress_section(ui, &c, *fb, &mut st, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · CALLOUTS",
        "Inline warning, error, info, and success messages",
    );
    show_callouts_section(ui, cs, btn_style, *fb, &mut st, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · LOADING & EMPTY",
        "Loading cues beside empty, no-match, and error panes",
    );
    show_states_section(ui, cs, btn_style, *fb, &mut st, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
    let _ = el;
}

// ---------------------------------------------------------------------------
// Style options
// ---------------------------------------------------------------------------

fn show_options(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, fb: &mut FeedbackStyle, col_w: f32,
) {
    let el = btn_style.elements;
    let card_h = 84.0;
    let now = ui.ctx().input(|i| i.time);

    option_list(ui, cs, el, col_w, |ui, list| {
        list.choice(
            ui,
            "Synced footer",
            "Neutral or green",
            card_h,
            &mut fb.healthy_cue,
            &captioned(HealthyCue::ALL, HealthyCue::label),
            |ui, card, cue| {
                let r = card.preview_rect;
                let pill_r = Rect::from_center_size(
                    r.center(),
                    vec2((r.width() - 32.0).min(176.0), 28.0),
                );
                let cr = CornerRadius::same(el.corner.control_radius(28.0).min(7.0).round() as u8);
                ui.painter().rect_filled(pill_r, cr, cs.neutral.subtle_bg());
                ui.painter().rect_stroke(
                    pill_r,
                    cr,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                let dot_tone = match cue {
                    HealthyCue::QuietAtRest => StatusTone::Neutral,
                    HealthyCue::AlwaysGreen => StatusTone::Success,
                };
                paint_status_dot(
                    ui.painter(),
                    pos2(pill_r.left() + 13.0, pill_r.center().y),
                    3.5,
                    cs,
                    dot_tone,
                    false,
                    None,
                );
                let txt_col = match cue {
                    HealthyCue::QuietAtRest => cs.muted_text,
                    HealthyCue::AlwaysGreen => cs.neutral.text_low(),
                };
                let (sh, m) = prepare_custom(
                    ui.ctx(),
                    "Up to date",
                    12.0,
                    16.0,
                    Weight::Regular,
                    txt_col,
                    110.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    sh,
                    m,
                    pill_r.left() + 24.0,
                    pill_r.center().y + m.ascender_h * 0.5,
                );
                paint_icon_centered(
                    ui.painter(),
                    pos2(pill_r.right() - 14.0, pill_r.center().y),
                    phosphor::ARROWS_CLOCKWISE,
                    12.5,
                    el.icon_style,
                    cs.muted_text,
                );
                false
            },
        );

        list.choice(
            ui,
            "Badge style",
            "Pills & chips",
            card_h,
            &mut fb.badge,
            &captioned(BadgeStyle::ALL, BadgeStyle::label),
            |ui, card, mode| {
                let sample = FeedbackStyle { badge: mode, ..*fb };
                let r = card.preview_rect;
                let h = Badge::height();
                let b1 = Badge::new("Synced")
                    .tone(StatusTone::Success)
                    .lead(BadgeLead::Dot(StatusTone::Success))
                    .style(sample);
                let b2 = Badge::new("3")
                    .tone(StatusTone::Accent)
                    .mono(true)
                    .style(sample);
                let total_w = b1.measure_width(ui, cs) + 6.0 + b2.measure_width(ui, cs);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_center_size(r.center(), vec2(r.width(), h)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                child.spacing_mut().item_spacing = vec2(6.0, 0.0);
                let pad = ((r.width() - total_w) * 0.5).max(4.0);
                child.add_space(pad);
                b1.show(&mut child, cs, el);
                b2.show(&mut child, cs, el);
                false
            },
        );

        list.choice(
            ui,
            "Progress bar",
            "Track geometry",
            card_h,
            &mut fb.progress_shape,
            &captioned(ProgressShape::ALL, ProgressShape::label),
            |ui, card, shape| {
                let sample = FeedbackStyle { progress_shape: shape, ..*fb };
                let r = card.preview_rect;
                let w = (r.width() - 28.0).max(48.0);
                let bh = shape.usage_height();
                let bar_r = Rect::from_center_size(r.center(), vec2(w, bh));
                let segs = [
                    UsageSegment {
                        fraction: 0.48,
                        tone: StatusTone::Accent,
                        soft: false,
                        label: "",
                        value: "",
                    },
                    UsageSegment {
                        fraction: 0.20,
                        tone: StatusTone::Warning,
                        soft: false,
                        label: "",
                        value: "",
                    },
                    UsageSegment {
                        fraction: 0.12,
                        tone: StatusTone::Accent,
                        soft: true,
                        label: "",
                        value: "",
                    },
                ];
                paint_usage_bar(ui, cs, sample, bar_r, &segs, None);
                false
            },
        );

        list.choice(
            ui,
            "Progress fill",
            "Normal range",
            card_h,
            &mut fb.progress_fill,
            &captioned(ProgressFill::ALL, ProgressFill::label),
            |ui, card, fill| {
                let sample = FeedbackStyle { progress_fill: fill, ..*fb };
                let r = card.preview_rect;
                let w = (r.width() - 36.0).max(56.0);
                let bh = sample.progress_shape.bar_height();
                let top_r = Rect::from_center_size(r.center() - vec2(0.0, 7.0), vec2(w, bh));
                let bot_r = Rect::from_center_size(r.center() + vec2(0.0, 7.0), vec2(w, bh));
                paint_progress_bar(ui, cs, sample, top_r, Some(0.54), None, true);
                paint_progress_bar(ui, cs, sample, bot_r, Some(0.86), None, true);
                false
            },
        );

        list.choice(
            ui,
            "Progress motion",
            "Hover to preview",
            card_h,
            &mut fb.progress_motion,
            &captioned(ProgressMotion::ALL, ProgressMotion::label),
            |ui, card, pm| {
                let sample = FeedbackStyle { progress_motion: pm, ..*fb };
                let r = card.preview_rect;
                let w = (r.width() - 36.0).max(56.0);
                let bh = sample.progress_shape.bar_height();
                let bar_r = Rect::from_center_size(r.center(), vec2(w, bh));
                let target = if card.hovered {
                    ui.ctx().request_repaint();
                    if (now % 1.6) < 0.8 { 0.86 } else { 0.28 }
                } else {
                    0.56
                };
                paint_progress_bar_animated(
                    ui,
                    cs,
                    el,
                    sample,
                    bar_r,
                    Some(ui.make_persistent_id(("fb_pm_prev", pm))),
                    Some(target),
                    None,
                    true,
                    false,
                );
                false
            },
        );

        list.choice(
            ui,
            "Inline callouts",
            "Banners & notices",
            card_h,
            &mut fb.callout,
            &captioned(CalloutStyle::ALL, CalloutStyle::label),
            |ui, card, cstyle| {
                let r = card.preview_rect;
                let box_r = Rect::from_center_size(r.center(), vec2((r.width() - 24.0).max(60.0), 34.0));
                let tone = StatusTone::Warning;
                let rad = el.corner.surface_radius().min(7.0);
                let (bg, border) = match cstyle {
                    CalloutStyle::SoftWash => (tone.soft_bg(cs), tone.border_subtle(cs)),
                    CalloutStyle::AccentRail | CalloutStyle::QuietCard => {
                        (el.surface.card_fill(cs), cs.neutral.border_subtle())
                    }
                };
                ui.painter()
                    .rect_filled(box_r, CornerRadius::same(rad.round() as u8), bg);
                ui.painter().rect_stroke(
                    box_r,
                    CornerRadius::same(rad.round() as u8),
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                if cstyle == CalloutStyle::AccentRail {
                    let rail = Rect::from_min_max(
                        pos2(box_r.left() + 1.0, box_r.top() + 1.0),
                        pos2(box_r.left() + 4.0, box_r.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(rail, 2.0, tone.solid(cs));
                }
                paint_icon_centered(
                    ui.painter(),
                    pos2(box_r.left() + 14.0, box_r.center().y),
                    tone.icon(),
                    13.0,
                    el.icon_style,
                    tone.ink(cs),
                );
                let line1 = Rect::from_min_size(
                    pos2(box_r.left() + 26.0, box_r.center().y - 6.0),
                    vec2((box_r.width() - 40.0).max(20.0) * 0.62, 5.0),
                );
                let line2 = Rect::from_min_size(
                    pos2(box_r.left() + 26.0, box_r.center().y + 2.0),
                    vec2((box_r.width() - 40.0).max(20.0) * 0.88, 4.0),
                );
                ui.painter().rect_filled(line1, 2.0, cs.neutral.text_high().gamma_multiply(0.45));
                ui.painter().rect_filled(line2, 2.0, cs.neutral.text_low().gamma_multiply(0.32));
                false
            },
        );

        list.choice(
            ui,
            "Loading cue",
            "Hover to animate",
            card_h,
            &mut fb.loading,
            &captioned(LoadingCue::ALL, LoadingCue::label),
            |ui, card, cue| {
                let r = card.preview_rect;
                let t = if card.hovered {
                    ui.ctx().request_repaint();
                    now
                } else {
                    0.35
                };
                match cue {
                    LoadingCue::Spinner => {
                        paint_spinner(
                            ui.painter(),
                            r.center(),
                            8.5,
                            t,
                            cs.accent().solid(),
                            cs.neutral.border_subtle(),
                        );
                    }
                    LoadingCue::Skeleton => {
                        let w = (r.width() - 36.0).max(48.0);
                        let top = Rect::from_center_size(r.center() - vec2(8.0, 6.0), vec2(w * 0.72, 7.0));
                        let bot = Rect::from_center_size(r.center() + vec2(0.0, 6.0), vec2(w, 6.0));
                        paint_skeleton_bar(ui.painter(), top, 3.0, cs, t);
                        paint_skeleton_bar(ui.painter(), bot, 3.0, cs, t - 0.18);
                    }
                    LoadingCue::PulseDots => {
                        paint_pulse_dots(ui.painter(), r.center(), 3.2, t, cs.accent().solid());
                    }
                }
                false
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 01 · Status Marks & Badges
// ---------------------------------------------------------------------------

fn show_status_marks(
    ui: &mut Ui, c: &Ctl, file_style: FileStyle, fb: FeedbackStyle, st: &mut FeedbackDemoState,
    col_w: f32,
) {
    let cs = c.cs;
    let el = c.el();
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();
    let card_fill = el.surface.card_fill(cs);
    let rad = el.corner.surface_radius();
    let now = ui.ctx().input(|i| i.time);

    // Row 1: Tree sync dots (left) + Live Sidebar Sync Footer (right)
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // Left: Debounced tree sync dots
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Tree sync dots", "2s debounce · hover to pulse");
            let tree_card_id = ui.make_persistent_id("fb_tree_dots_card");
            let tree_hov = card_hovered(ui, tree_card_id);
            let resp = surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    let rows: [(FileIcon, &str, usize, bool, Option<StatusTone>); 4] = [
                        (FileIcon::Folder, "Design System", 0, true, None),
                        (FileIcon::Note, "Feedback Spec.md", 1, false, Some(StatusTone::Success)),
                        (FileIcon::Drawing, "Status Flow.svg", 1, false, Some(StatusTone::Warning)),
                        (FileIcon::Folder, "Shared Archive", 0, false, Some(StatusTone::Info)),
                    ];

                    for (idx, (icon, name, depth, expanded, status)) in rows.into_iter().enumerate() {
                        let dot_space = if status.is_some() { 18.0 } else { 0.0 };
                        let mut row = FileRow::new(cs, c.btn, file_style, icon, name)
                            .id(ui.make_persistent_id(("fb_sync_tree", idx)))
                            .indent(depth as f32 * file_style.tree_indent.pts())
                            .reserve_chevron(true)
                            .state(FileRowState::Rest);
                        if icon == FileIcon::Folder {
                            row = row.chevron(expanded);
                        }
                        let row_resp = row.show(ui, w_in);
                        if let Some(tone) = status {
                            let pulse = if tone == StatusTone::Success {
                                if tree_hov {
                                    ui.ctx().request_repaint();
                                    Some(((now * 0.7) % 1.0) as f32)
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            let center = pos2(
                                row_resp.resp.rect.right() - dot_space * 0.5 - 2.0,
                                row_resp.resp.rect.center().y,
                            );
                            paint_status_dot(
                                ui.painter(),
                                center,
                                3.75,
                                cs,
                                tone,
                                tone == StatusTone::Success && !tree_hov,
                                pulse,
                            );
                        }
                        if idx + 1 < 4 {
                            ui.add_space(2.0);
                        }
                    }

                    vgap(ui, Space::S12);
                    hairline(ui, cs, w_in);
                    vgap(ui, Space::S8);

                    // Compact dot legend
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(12.0, 4.0);
                        for (tone, lbl) in [
                            (StatusTone::Success, "Pushing"),
                            (StatusTone::Warning, "Dirty locally"),
                            (StatusTone::Info, "Pulling"),
                        ] {
                            paint_dot_legend_item(ui, cs, tone, lbl);
                        }
                    });
                },
            );
            record_card_rect(ui, tree_card_id, resp.rect);
        });

        // Right: Live Sidebar Sync Footer states
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Sidebar sync footer", "dot stays green");
            let footer_card_id = ui.make_persistent_id("fb_sync_footer_card");
            let footer_hov = card_hovered(ui, footer_card_id);
            let f_resp = surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    // Compact state selector
                    segmented(
                        ui,
                        c,
                        ui.make_persistent_id("fb_footer_seg"),
                        &FooterDemo::LABELS,
                        &mut st.footer_idx,
                    );
                    vgap(ui, Space::S16);

                    let mode = FooterDemo::from_idx(st.footer_idx);
                    let healthy_dot = match fb.healthy_cue {
                        HealthyCue::QuietAtRest => StatusTone::Neutral,
                        HealthyCue::AlwaysGreen => StatusTone::Success,
                    };
                    let (dot_tone, msg, spinning, frac, show_upgrade) = match mode {
                        FooterDemo::Synced => (healthy_dot, "Up to date", false, 0.42, false),
                        FooterDemo::Syncing => {
                            (StatusTone::Success, "Syncing 3 files…", true, 0.42, false)
                        }
                        FooterDemo::Offline => {
                            (StatusTone::Neutral, "Offline · saved locally", false, 0.42, false)
                        }
                        FooterDemo::OutOfSpace => {
                            (StatusTone::Warning, "Out of space.", false, 1.0, true)
                        }
                        FooterDemo::Error => (StatusTone::Danger, "Sync error", false, 0.42, false),
                    };

                    // Footer container matching sidebar chrome
                    let footer_bg = cs.neutral.subtle_bg();
                    let (fr, _) = ui.allocate_exact_size(vec2(w_in, 56.0), Sense::hover());
                    let fcr = CornerRadius::same(el.corner.control_radius(56.0).min(8.0).round() as u8);
                    ui.painter().rect_filled(fr, fcr, footer_bg);
                    ui.painter().rect_stroke(
                        fr,
                        fcr,
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                        StrokeKind::Inside,
                    );

                    // Top usage hairline inside footer
                    let bar_r = Rect::from_min_max(
                        pos2(fr.left() + 10.0, fr.top() + 10.0),
                        pos2(fr.right() - 10.0, fr.top() + 10.0 + fb.progress_shape.bar_height()),
                    );
                    paint_progress_bar(ui, cs, fb, bar_r, Some(frac), None, true);

                    // Bottom status row
                    let row_cy = fr.bottom() - 19.0;
                    paint_status_dot(
                        ui.painter(),
                        pos2(fr.left() + 15.0, row_cy),
                        3.75,
                        cs,
                        dot_tone,
                        mode == FooterDemo::Error || mode == FooterDemo::OutOfSpace,
                        None,
                    );

                    let (m_sh, m_m) = prepare_custom(
                        ui.ctx(),
                        msg,
                        12.5,
                        16.0,
                        if show_upgrade || mode == FooterDemo::Error {
                            Weight::Strong
                        } else {
                            Weight::Regular
                        },
                        if mode == FooterDemo::Error {
                            StatusTone::Danger.ink(cs)
                        } else {
                            cs.neutral.text_high()
                        },
                        w_in - 96.0,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        m_sh,
                        m_m,
                        fr.left() + 26.0,
                        row_cy + m_m.ascender_h * 0.5,
                    );

                    if show_upgrade {
                        let up_x = fr.left() + 26.0 + m_m.box_rect.width() + 6.0;
                        let (u_sh, u_m) = prepare_custom(
                            ui.ctx(),
                            "Upgrade",
                            12.0,
                            16.0,
                            Weight::Strong,
                            cs.accent().text_low(),
                            70.0,
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(ui.painter(), u_sh, u_m, up_x, row_cy + u_m.ascender_h * 0.5);
                    }

                    // Trailing sync icon (spins while syncing) + settings gear
                    let gear_c = pos2(fr.right() - 18.0, row_cy);
                    let sync_c = pos2(fr.right() - 42.0, row_cy);
                    if spinning {
                        let spin_t = if footer_hov {
                            ui.ctx().request_repaint();
                            now
                        } else {
                            0.35
                        };
                        paint_spinner(
                            ui.painter(),
                            sync_c,
                            6.0,
                            spin_t,
                            cs.neutral.text_high(),
                            cs.neutral.border_subtle(),
                        );
                    } else {
                        paint_icon_centered(
                            ui.painter(),
                            sync_c,
                            phosphor::ARROWS_CLOCKWISE,
                            14.0,
                            el.icon_style,
                            cs.neutral.text_low(),
                        );
                    }
                    paint_icon_centered(
                        ui.painter(),
                        gear_c,
                        phosphor::GEAR,
                        14.0,
                        el.icon_style,
                        cs.neutral.text_low(),
                    );

                    vgap(ui, Space::S12);
                    // Collapsed-sidebar escalation strip: invisible when healthy, pill when degraded
                    let (esc_r, _) = ui.allocate_exact_size(vec2(w_in, 24.0), Sense::hover());
                    let (el_sh, el_m) = prepare_custom(
                        ui.ctx(),
                        "Collapsed chrome:",
                        11.5,
                        15.0,
                        Weight::Regular,
                        cs.muted_text,
                        120.0,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        el_sh,
                        el_m,
                        esc_r.left(),
                        esc_r.center().y + el_m.ascender_h * 0.5,
                    );
                    let badge_x = esc_r.left() + el_m.box_rect.width() + 8.0;
                    let badge_slot = Rect::from_min_max(
                        pos2(badge_x, esc_r.top() + 2.0),
                        pos2(esc_r.right(), esc_r.bottom() - 2.0),
                    );
                    match mode {
                        FooterDemo::Synced | FooterDemo::Syncing => {
                            let (h_sh, h_m) = prepare_custom(
                                ui.ctx(),
                                "Hidden while healthy (zero noise)",
                                11.5,
                                15.0,
                                Weight::Regular,
                                cs.muted_text,
                                badge_slot.width(),
                                1,
                                false,
                                false,
                            );
                            paint_on_baseline(
                                ui.painter(),
                                h_sh,
                                h_m,
                                badge_slot.left(),
                                esc_r.center().y + h_m.ascender_h * 0.5,
                            );
                        }
                        FooterDemo::Offline => {
                            let mut ch = ui.new_child(egui::UiBuilder::new().max_rect(badge_slot));
                            Badge::new("Offline · 3 waiting")
                                .tone(StatusTone::Neutral)
                                .lead(BadgeLead::Dot(StatusTone::Neutral))
                                .style(fb)
                                .show(&mut ch, cs, el);
                        }
                        FooterDemo::OutOfSpace => {
                            let mut ch = ui.new_child(egui::UiBuilder::new().max_rect(badge_slot));
                            Badge::new("Storage full")
                                .tone(StatusTone::Warning)
                                .lead(BadgeLead::Icon(phosphor::WARNING))
                                .style(fb)
                                .show(&mut ch, cs, el);
                        }
                        FooterDemo::Error => {
                            let ch_r = badge_slot;
                            let mut ch = ui.new_child(egui::UiBuilder::new().max_rect(ch_r));
                            Badge::new("Sync paused")
                                .tone(StatusTone::Danger)
                                .lead(BadgeLead::Icon(phosphor::WARNING_CIRCLE))
                                .style(fb)
                                .show(&mut ch, cs, el);
                        }
                    }
                },
            );
            record_card_rect(ui, footer_card_id, f_resp.rect);
        });
    });

    vgap(ui, Space::S16);

    // Row 2: Semantic Badges, Counters & Share Chips
    context_label(ui, cs, "Badges, pills & share chips", "semantic tones · counts · removable chips");
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S16.pts(),
        rad,
        card_fill,
        cs.neutral.border_subtle(),
        |ui, w_in| {
            // Semantic tone palette
            ui.horizontal_wrapped(|ui| {
                ui.set_width(w_in);
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for tone in StatusTone::ALL {
                    Badge::new(tone.label())
                        .tone(tone)
                        .lead(BadgeLead::Dot(tone))
                        .style(fb)
                        .show(ui, cs, el);
                }
            });

            vgap(ui, Space::S12);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S12);

            // Real Lockbook contexts
            ui.horizontal_wrapped(|ui| {
                ui.set_width(w_in);
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);

                Badge::new("Shared")
                    .tone(StatusTone::Accent)
                    .lead(BadgeLead::Icon(phosphor::USERS))
                    .meta("3")
                    .style(fb)
                    .show(ui, cs, el);

                Badge::new("Read-only")
                    .tone(StatusTone::Neutral)
                    .lead(BadgeLead::Icon(phosphor::EYE))
                    .style(fb)
                    .show(ui, cs, el);

                Badge::new("3 / 14")
                    .tone(StatusTone::Neutral)
                    .mono(true)
                    .pill(false)
                    .style(fb)
                    .show(ui, cs, el);

                Badge::new("2 unsynced")
                    .tone(StatusTone::Warning)
                    .lead(BadgeLead::Dot(StatusTone::Warning))
                    .style(fb)
                    .show(ui, cs, el);

                Badge::new("PRO")
                    .tone(StatusTone::Accent)
                    .mono(true)
                    .pill(false)
                    .style(fb)
                    .show(ui, cs, el);

                // Removable collaborator chips
                let people = [
                    ("maya", StatusTone::Info),
                    ("samir", StatusTone::Success),
                    ("travis", StatusTone::Accent),
                ];
                let mut any_removed = false;
                for (i, (name, tone)) in people.into_iter().enumerate() {
                    if st.chips[i] {
                        let resp = Badge::new(name)
                            .tone(tone)
                            .lead(BadgeLead::Icon(phosphor::USER))
                            .dismissible(ui.make_persistent_id(("fb_chip_rm", i)))
                            .style(fb)
                            .show(ui, cs, el);
                        if resp.dismissed {
                            st.chips[i] = false;
                        }
                    } else {
                        any_removed = true;
                    }
                }
                if any_removed {
                    let reset = Button::ghost(cs, "Restore chips")
                        .style(c.btn)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id("fb_restore_chips"))
                        .show(ui);
                    if activated(&reset) {
                        st.chips = [true, true, true];
                    }
                }
            });
        },
    );
}

fn paint_dot_legend_item(ui: &mut Ui, cs: &ColorSystem, tone: StatusTone, label: &str) {
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        11.5,
        15.0,
        Weight::Regular,
        cs.neutral.text_low(),
        120.0,
        1,
        false,
        false,
    );
    let w = 12.0 + m.box_rect.width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    paint_status_dot(ui.painter(), pos2(r.left() + 4.0, r.center().y), 3.2, cs, tone, false, None);
    paint_on_baseline(ui.painter(), sh, m, r.left() + 12.0, r.center().y + m.ascender_h * 0.5);
}

// ---------------------------------------------------------------------------
// 02 · Progress & Capacity
// ---------------------------------------------------------------------------

fn show_progress_section(
    ui: &mut Ui, c: &Ctl, fb: FeedbackStyle, st: &mut FeedbackDemoState, col_w: f32,
) {
    let cs = c.cs;
    let el = c.el();
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();
    let card_fill = el.surface.card_fill(cs);
    let rad = el.corner.surface_radius();

    // Interactive threshold & determinate/indeterminate bar lab
    context_label(ui, cs, "Determinate & indeterminate", "auto-escalates at 80% warn and 100% cap");
    let prog_card_id = ui.make_persistent_id("fb_prog_card");
    let prog_hov = card_hovered(ui, prog_card_id);
    let prog_resp = surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S16.pts(),
        rad,
        card_fill,
        cs.neutral.border_subtle(),
        |ui, w_in| {
            const PRESETS: [&str; 5] = ["12%", "48%", "84% warn", "105% cap", "Indeterminate"];
            const VALUES: [Option<f32>; 5] = [Some(0.12), Some(0.48), Some(0.84), Some(1.05), None];

            ui.horizontal(|ui| {
                ui.set_width(w_in);
                segmented(
                    ui,
                    c,
                    ui.make_persistent_id("fb_prog_preset"),
                    &PRESETS,
                    &mut st.progress_preset,
                );
            });

            vgap(ui, Space::S16);
            let frac = VALUES[st.progress_preset.min(VALUES.len() - 1)];
            let (left_lbl, right_lbl) = match frac {
                Some(f) if f >= 1.0 => ("Storage capacity", "31.5 GB / 30 GB (over cap)"),
                Some(f) if f >= 0.8 => ("Storage capacity", "25.2 GB / 30 GB (84%)"),
                Some(f) => ("Vault sync", if f < 0.25 { "12% · 14 of 118 files" } else { "48% · 57 of 118 files" }),
                None => ("Decrypting vault index", "Working…"),
            };

            ui.horizontal(|ui| {
                ui.set_width(w_in);
                paint_role(ui, cs, TextRole::Caption, Ink::Primary, Some(Weight::Strong), left_lbl, w_in * 0.5, 1);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    paint_role(ui, cs, TextRole::Code, Ink::Tertiary, None, right_lbl, w_in * 0.5, 1);
                });
            });
            vgap(ui, Space::S8);
            progress_bar_tracked(
                ui,
                cs,
                el,
                fb,
                ui.make_persistent_id("fb_live_prog_bar"),
                w_in,
                frac,
                None,
                true,
                prog_hov,
            );
        },
    );
    record_card_rect(ui, prog_card_id, prog_resp.rect);

    vgap(ui, Space::S16);

    // Side-by-side: Import Job Card (left) + Storage Breakdown Card (right)
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // Left: Sidebar Import Card
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Import job card", "bar + ETA + outcome");
            surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    const PHASES: [&str; 3] = ["Importing", "Done", "Failed"];
                    segmented(
                        ui,
                        c,
                        ui.make_persistent_id("fb_import_phase"),
                        &PHASES,
                        &mut st.import_phase,
                    );
                    vgap(ui, Space::S12);

                    let (icon, tone, title, subtitle) = match st.import_phase {
                        0 => (
                            phosphor::DOWNLOAD_SIMPLE,
                            StatusTone::Accent,
                            "Importing Obsidian Vault",
                            "142 of 380 · about 2 minutes left",
                        ),
                        1 => (
                            phosphor::CHECK_CIRCLE,
                            StatusTone::Success,
                            "Obsidian Vault is imported.",
                            "380 files · 4 already here · 2 hidden skipped",
                        ),
                        _ => (
                            phosphor::WARNING_CIRCLE,
                            StatusTone::Danger,
                            "3 files didn't import.",
                            "archive.zip, raw-scan.tiff, and 1 more",
                        ),
                    };

                    // Embedded sidebar card surface
                    surface_box(
                        ui,
                        cs,
                        el.surface,
                        w_in,
                        12.0,
                        el.corner.control_radius(40.0).min(8.0),
                        cs.neutral.subtle_bg(),
                        cs.neutral.border_subtle(),
                        |ui, inner_w| {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                                let (ir, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                                paint_icon_centered(
                                    ui.painter(),
                                    ir.center(),
                                    icon,
                                    16.0,
                                    el.icon_style,
                                    tone.ink(cs),
                                );
                                ui.vertical(|ui| {
                                    let tw = (inner_w - 28.0).max(80.0);
                                    ui.set_width(tw);
                                    paint_role(
                                        ui,
                                        cs,
                                        TextRole::Ui,
                                        Ink::Primary,
                                        Some(Weight::Strong),
                                        title,
                                        tw,
                                        1,
                                    );
                                    if st.import_phase == 0 {
                                        vgap(ui, Space::S8);
                                        progress_bar(ui, cs, fb, tw, Some(142.0 / 380.0), None, false);
                                    }
                                    vgap(ui, Space::S4);
                                    paint_role(
                                        ui,
                                        cs,
                                        TextRole::Caption,
                                        Ink::Secondary,
                                        None,
                                        subtitle,
                                        tw,
                                        2,
                                    );
                                    if st.import_phase == 1 {
                                        vgap(ui, Space::S8);
                                        let _ = Button::secondary(cs, "Show in Files")
                                            .style(c.btn)
                                            .ground(SurfaceGround::Chrome)
                                            .size(ButtonSize::Compact)
                                            .id(ui.make_persistent_id("fb_import_show_btn"))
                                            .show(ui);
                                    }
                                });
                            });
                        },
                    );
                },
            );
        });

        // Right: Storage Usage Breakdown Card
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Storage usage", "stacked bar · cap tick · row bars");
            surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    let mut cap_idx = usize::from(st.usage_over_cap);
                    segmented(
                        ui,
                        c,
                        ui.make_persistent_id("fb_usage_cap_seg"),
                        &["Healthy (68%)", "Over cap (108%)"],
                        &mut cap_idx,
                    );
                    st.usage_over_cap = cap_idx == 1;
                    vgap(ui, Space::S12);

                    let (headline, sub, right_lbl, right_tone, segments, cap_mark): (
                        &str,
                        &str,
                        &str,
                        StatusTone,
                        Vec<UsageSegment<'_>>,
                        Option<f32>,
                    ) = if st.usage_over_cap {
                        (
                            "32.4 GB",
                            "of 30 GB",
                            "2.4 GB over",
                            StatusTone::Danger,
                            vec![
                                UsageSegment {
                                    fraction: 0.72,
                                    tone: StatusTone::Accent,
                                    soft: false,
                                    label: "Synced",
                                    value: "25.4 GB",
                                },
                                UsageSegment {
                                    fraction: 0.13,
                                    tone: StatusTone::Warning,
                                    soft: false,
                                    label: "Unsynced",
                                    value: "+4.6 GB",
                                },
                                UsageSegment {
                                    fraction: 0.08,
                                    tone: StatusTone::Danger,
                                    soft: false,
                                    label: "Over cap",
                                    value: "2.4 GB",
                                },
                            ],
                            Some(0.85),
                        )
                    } else {
                        (
                            "20.4 GB",
                            "of 30 GB",
                            "9.6 GB free",
                            StatusTone::Neutral,
                            vec![
                                UsageSegment {
                                    fraction: 0.54,
                                    tone: StatusTone::Accent,
                                    soft: false,
                                    label: "Synced",
                                    value: "16.2 GB",
                                },
                                UsageSegment {
                                    fraction: 0.14,
                                    tone: StatusTone::Warning,
                                    soft: false,
                                    label: "Unsynced",
                                    value: "+4.2 GB",
                                },
                                UsageSegment {
                                    fraction: 0.06,
                                    tone: StatusTone::Accent,
                                    soft: true,
                                    label: "Freed",
                                    value: "−1.8 GB",
                                },
                            ],
                            None,
                        )
                    };

                    // Headline readout aligned on one shared baseline
                    let (h_sh, h_m) = prepare_custom(
                        ui.ctx(),
                        headline,
                        18.0,
                        24.0,
                        Weight::Strong,
                        cs.neutral.text_high(),
                        120.0,
                        1,
                        false,
                        false,
                    );
                    let (sub_sh, sub_m) = prepare_custom(
                        ui.ctx(),
                        sub,
                        12.0,
                        16.0,
                        Weight::Regular,
                        cs.muted_text,
                        80.0,
                        1,
                        false,
                        false,
                    );
                    let (r_sh, r_m) = prepare_custom(
                        ui.ctx(),
                        right_lbl,
                        12.0,
                        16.0,
                        Weight::Strong,
                        right_tone.ink(cs),
                        110.0,
                        1,
                        true,
                        false,
                    );
                    let (hdr, _) = ui.allocate_exact_size(vec2(w_in, 24.0), Sense::hover());
                    let base_y = hdr.center().y + h_m.ascender_h * 0.5;
                    paint_on_baseline(ui.painter(), h_sh, h_m, hdr.left(), base_y);
                    paint_on_baseline(
                        ui.painter(),
                        sub_sh,
                        sub_m,
                        hdr.left() + h_m.box_rect.width() + 6.0,
                        base_y,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        r_sh,
                        r_m,
                        hdr.right() - r_m.box_rect.width(),
                        base_y,
                    );

                    vgap(ui, Space::S8);
                    let uh = fb.progress_shape.usage_height();
                    let (track, _) = ui.allocate_exact_size(vec2(w_in, uh), Sense::hover());
                    paint_usage_bar(ui, cs, fb, track, &segments, cap_mark);

                    vgap(ui, Space::S8);
                    usage_legend(ui, cs, w_in, &segments);

                    vgap(ui, Space::S12);
                    hairline(ui, cs, w_in);
                    vgap(ui, Space::S8);

                    // Inline per-folder breakdown rows
                    for (name, size, share) in [
                        ("Design Assets", "11.8 GB", 0.58_f32),
                        ("PDF Library", "5.4 GB", 0.27),
                        ("Notes & Drawings", "3.2 GB", 0.16),
                    ] {
                        paint_usage_row(ui, cs, fb, w_in, name, size, share);
                    }
                },
            );
        });
    });
}

fn paint_usage_row(
    ui: &mut Ui, cs: &ColorSystem, fb: FeedbackStyle, width: f32, name: &str, size: &str,
    share: f32,
) {
    let h = 24.0;
    let (r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let cy = r.center().y;

    let (n_sh, n_m) = prepare_custom(
        ui.ctx(),
        name,
        12.5,
        16.0,
        Weight::Regular,
        cs.neutral.text_high(),
        (width - 148.0).max(60.0),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), n_sh, n_m, r.left(), cy + n_m.ascender_h * 0.5);

    let (s_sh, s_m) = prepare_custom(
        ui.ctx(),
        size,
        11.5,
        15.0,
        Weight::Regular,
        cs.neutral.text_low(),
        64.0,
        1,
        true,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        s_sh,
        s_m,
        r.right() - s_m.box_rect.width(),
        cy + s_m.ascender_h * 0.5,
    );

    let bar_w = 72.0;
    let bar_h = fb.progress_shape.bar_height();
    let bar_r = Rect::from_min_size(
        pos2(r.right() - 62.0 - bar_w, cy - bar_h * 0.5),
        vec2(bar_w, bar_h),
    );
    paint_progress_bar(ui, cs, fb, bar_r, Some(share), None, false);
}

// ---------------------------------------------------------------------------
// 03 · Inline Callouts
// ---------------------------------------------------------------------------

fn show_callouts_section(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, fb: FeedbackStyle,
    st: &mut FeedbackDemoState, col_w: f32,
) {
    let r1 = Callout::new(StatusTone::Warning, "Almost full")
        .body("1.2 GB left before changes stop syncing to your other devices.")
        .action("Upgrade", ui.make_persistent_id("fb_callout_upgrade"))
        .show(ui, cs, btn_style, fb, col_w);
    if r1.action_clicked {
        st.callout_note = "Upgrade clicked → opens Billing & Storage sheet.".into();
    }

    vgap(ui, Space::S8);

    let r2 = Callout::new(StatusTone::Danger, "Sync paused — over your data cap")
        .body("Changes that add space won't sync until you free 2.4 GB or upgrade your plan.")
        .action("Manage storage", ui.make_persistent_id("fb_callout_manage"))
        .show(ui, cs, btn_style, fb, col_w);
    if r2.action_clicked {
        st.callout_note = "Manage storage clicked → jumps to Settings · Storage.".into();
    }

    vgap(ui, Space::S8);

    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        Callout::new(StatusTone::Info, "Working offline")
            .body("Edits stay encrypted on this device and sync when you reconnect.")
            .show(ui, cs, btn_style, fb, half_w);
        Callout::new(StatusTone::Success, "Recovery key verified")
            .body("Your 24-word phrase was confirmed on this device today.")
            .show(ui, cs, btn_style, fb, half_w);
    });

    vgap(ui, Space::S8);
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &st.callout_note, col_w, 1);
}

// ---------------------------------------------------------------------------
// 04 · Loading, Empty & Error States
// ---------------------------------------------------------------------------

fn show_states_section(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, fb: FeedbackStyle,
    st: &mut FeedbackDemoState, col_w: f32,
) {
    let el = btn_style.elements;
    let card_fill = el.surface.card_fill(cs);
    let rad = el.corner.surface_radius();
    let gap = Space::S12.pts();
    let third_w = ((col_w - gap * 2.0) / 3.0).floor();
    let now = ui.ctx().input(|i| i.time);

    // Loading latency ladder (3 cards)
    context_label(
        ui,
        cs,
        "Loading cues by duration",
        "<150ms silent · 150ms–1s inline · 1s–5s skeleton",
    );
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        let highlight = |cue: LoadingCue| {
            if fb.loading == cue {
                cs.accent().border()
            } else {
                cs.neutral.border_subtle()
            }
        };

        // 1. Arc Spinner
        ui.vertical(|ui| {
            ui.set_width(third_w);
            let cid = ui.make_persistent_id("fb_load_spin_card");
            let hov = card_hovered(ui, cid);
            let resp = surface_box(
                ui,
                cs,
                el.surface,
                third_w,
                Space::S12.pts(),
                rad,
                card_fill,
                highlight(LoadingCue::Spinner),
                |ui, w_in| {
                    paint_role(ui, cs, TextRole::Caption, Ink::Secondary, Some(Weight::Strong), "Arc spinner", w_in, 1);
                    vgap(ui, Space::S8);
                    let (stage, _) = ui.allocate_exact_size(vec2(w_in, 84.0), Sense::hover());
                    let t = if hov {
                        ui.ctx().request_repaint();
                        now
                    } else {
                        0.35
                    };
                    paint_spinner(
                        ui.painter(),
                        stage.center(),
                        11.0,
                        t,
                        cs.accent().solid(),
                        cs.neutral.border_subtle(),
                    );
                    vgap(ui, Space::S8);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Tertiary,
                        None,
                        "Buttons, boot plate, and short waits where layout is unknown.",
                        w_in,
                        2,
                    );
                },
            );
            record_card_rect(ui, cid, resp.rect);
        });

        // 2. Skeleton Bars
        ui.vertical(|ui| {
            ui.set_width(third_w);
            let cid = ui.make_persistent_id("fb_load_skel_card");
            let hov = card_hovered(ui, cid);
            let resp = surface_box(
                ui,
                cs,
                el.surface,
                third_w,
                Space::S12.pts(),
                rad,
                card_fill,
                highlight(LoadingCue::Skeleton),
                |ui, w_in| {
                    paint_role(ui, cs, TextRole::Caption, Ink::Secondary, Some(Weight::Strong), "Skeleton bars", w_in, 1);
                    vgap(ui, Space::S8);
                    skeleton_document(ui, cs, el, w_in, hov);
                    vgap(ui, Space::S8);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Tertiary,
                        None,
                        "Note panes and file lists so content lands without a layout jump.",
                        w_in,
                        2,
                    );
                },
            );
            record_card_rect(ui, cid, resp.rect);
        });

        // 3. Pulse Dots + List Skeleton preview
        ui.vertical(|ui| {
            ui.set_width(third_w);
            let cid = ui.make_persistent_id("fb_load_pulse_card");
            let hov = card_hovered(ui, cid);
            let resp = surface_box(
                ui,
                cs,
                el.surface,
                third_w,
                Space::S12.pts(),
                rad,
                card_fill,
                highlight(LoadingCue::PulseDots),
                |ui, w_in| {
                    paint_role(ui, cs, TextRole::Caption, Ink::Secondary, Some(Weight::Strong), "Pulse dots", w_in, 1);
                    vgap(ui, Space::S8);
                    let (stage, _) = ui.allocate_exact_size(vec2(w_in, 24.0), Sense::hover());
                    let t = if hov {
                        ui.ctx().request_repaint();
                        now
                    } else {
                        0.35
                    };
                    paint_pulse_dots(ui.painter(), pos2(stage.left() + 18.0, stage.center().y), 3.0, t, cs.accent().solid());
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        "Checking username…",
                        12.0,
                        16.0,
                        Weight::Regular,
                        cs.neutral.text_low(),
                        (w_in - 42.0).max(60.0),
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(ui.painter(), sh, m, stage.left() + 38.0, stage.center().y + m.ascender_h * 0.5);
                    vgap(ui, Space::S4);
                    skeleton_list(ui, cs, el, w_in, 2, hov);
                    vgap(ui, Space::S8);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Tertiary,
                        None,
                        "Inline field checks, share lookup, and compact tree rows.",
                        w_in,
                        2,
                    );
                },
            );
            record_card_rect(ui, cid, resp.rect);
        });
    });

    vgap(ui, Space::S16);

    // Three realistic Pane States: Empty / No Matches / Error
    context_label(ui, cs, "Empty, zero-match & error panes", "quiet mark · concise copy · one clear action");
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // 1. Empty pane (Shared with me)
        ui.vertical(|ui| {
            ui.set_width(third_w);
            surface_box(
                ui,
                cs,
                el.surface,
                third_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    StateView::new(StateKind::Empty, phosphor::USERS, "Nothing shared with you")
                        .body("Notes and folders people share with you appear here.")
                        .min_height(152.0)
                        .show(ui, cs, btn_style, w_in);
                },
            );
        });

        // 2. Zero search matches
        ui.vertical(|ui| {
            ui.set_width(third_w);
            surface_box(
                ui,
                cs,
                el.surface,
                third_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    let r = StateView::new(StateKind::Empty, phosphor::SEARCH, "No matching notes")
                        .body("Nothing matched \"sync-v2\" in this folder.")
                        .action("Clear filter", ui.make_persistent_id("fb_state_clear"))
                        .min_height(152.0)
                        .show(ui, cs, btn_style, w_in);
                    if r.primary_clicked {
                        st.state_note = "Clear filter clicked → restores full file list.".into();
                    }
                },
            );
        });

        // 3. Recoverable error state
        ui.vertical(|ui| {
            ui.set_width(third_w);
            surface_box(
                ui,
                cs,
                el.surface,
                third_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    let r = StateView::new(
                        StateKind::Error,
                        phosphor::WARNING_CIRCLE,
                        "Couldn't load preview",
                    )
                    .body("This file couldn't be decrypted with your cached key.")
                    .action("Retry", ui.make_persistent_id("fb_state_retry"))
                    .min_height(152.0)
                    .show(ui, cs, btn_style, w_in);
                    if r.primary_clicked {
                        st.state_note = "Retry clicked → re-runs preview load.".into();
                    }
                },
            );
        });
    });

    vgap(ui, Space::S8);
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &st.state_note, col_w, 1);
}
