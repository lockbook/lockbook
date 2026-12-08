//! Overlays workbench (`LabPage::Overlays`).
//!
//! Covers the floating layers that sit above Lockbook's workspace:
//!
//! - **Options** — toast surface & anchor position, tooltip polarity, modal
//!   scrim density, and modal footer layout.
//! - `01 · TOASTS & TRANSIENT RECOVERY` — live trigger strip (spawning real
//!   floating toasts with hover-pause, countdown hairline, and burst
//!   coalescing) plus a 4-archetype specimen gallery.
//! - `02 · SYNC INSPECTOR POPOVER` — clickable footer popover answering "is my
//!   work safe?", "what's in flight or stuck?", and "what's my next step?"
//!   across all 7 Lockbook sync states, including tucked technical diagnostics.
//! - `03 · TOOLTIPS & HOVER CARDS` — live hover toolbar strip + pinned tooltip
//!   specimens beside a rich note-link hover card.
//! - `04 · MODAL & SHEET FRAMES` — standard commit sheet and destructive
//!   typed-confirmation sheet inside dimmed workspace stages, plus a live
//!   full-window modal trigger.

use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{captioned, context_label, option_list, section_head};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, SurfaceGround, activated};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::controls::{ControlStyle, Ctl, segmented};
use crate::design_lab::kit::elements::{DesignElements, paint_icon_centered};
use crate::design_lab::kit::feedback::{Callout, FeedbackStyle, StatusTone, paint_status_dot};
use crate::design_lab::kit::input::{InputSize, InputStyle, TextInput};
use crate::design_lab::kit::overlays::{
    ModalFooter, ModalSpec, OverlayBorder, OverlayMotion, OverlayStyle, ScrimStyle,
    SyncInspectorMode, ToastItem, ToastPosition, ToastQueue, ToastSurface, TooltipDelay,
    TooltipSurface, paint_toast_card, paint_tooltip_inline, show_floating_toasts,
    show_floating_tooltip, show_live_modal, show_modal_panel, show_sync_inspector,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::{hairline, surface_box};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

#[derive(Clone, Debug)]
struct OverlaysDemoState {
    toasts: ToastQueue,
    sync_mode_idx: usize,
    sync_show_diag: bool,
    sync_note: String,
    create_name: String,
    delete_confirm: String,
    modal_note: String,
    live_modal_open: bool,
    live_modal_name: String,
}

impl Default for OverlaysDemoState {
    fn default() -> Self {
        Self {
            toasts: ToastQueue::default(),
            sync_mode_idx: 5, // Start on Error so the team immediately sees recovery + tucked diagnostics
            sync_show_diag: true,
            sync_note: "Click any sync state to inspect local-first reassurance and recovery actions."
                .into(),
            create_name: "Quarterly Review".into(),
            delete_confirm: String::new(),
            modal_note: "Type \"travis\" in the right sheet to unlock the destructive action."
                .into(),
            live_modal_open: false,
            live_modal_name: "Architecture Notes".into(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, mut btn_style: ButtonStyle, input_style: InputStyle,
    ctrl_style: ControlStyle, fb_style: FeedbackStyle, ov: &mut OverlayStyle, left_x: f32,
    col_w: f32,
) {
    let state_id = ui.make_persistent_id("design_lab_overlays_demo_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<OverlaysDemoState>(state_id).unwrap_or_default());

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
        "Overlays",
        col_w,
        2,
    );
    vgap(ui, Space::S12);
    let intro = "Anything that floats interrupts a little. These layers are sized to their importance, from a passing note to a question that needs an answer.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, prose_w, 5);

    vgap(ui, Space::S24);
    show_options(ui, cs, btn_style, ov, col_w);
    // Keep resolved elements in sync on the same frame when OverlayBorder changes.
    btn_style.elements.overlay_border = ov.border;
    let c = Ctl::new(cs, btn_style, input_style, ctrl_style);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · TOASTS",
        "Undo with countdown, done, failed with retry, and bursts",
    );
    show_toasts_section(ui, cs, btn_style, *ov, &mut st, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · SYNC POPOVER",
        "Saved locally, files in queue, quota, and diagnostics",
    );
    show_sync_inspector_section(ui, &c, fb_style, &mut st, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · TOOLTIPS & HOVER CARDS",
        "Compact shortcut tips beside rich link previews",
    );
    show_tooltips_section(ui, cs, btn_style, *ov, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · MODAL SHEETS",
        "A standard task and a typed destructive confirmation",
    );
    show_modals_section(ui, cs, btn_style, input_style, fb_style, *ov, &mut st, col_w);

    // Live floating toast stack (rendered in foreground without stealing focus)
    show_floating_toasts(ui.ctx(), cs, btn_style, *ov, &mut st.toasts);

    // Optional live full-window modal test (always called so paper exit plays cleanly)
    let live_spec = ModalSpec {
        title: "New note",
        subtitle: Some("Created in Design System · synced once you start typing"),
        cancel_label: "Cancel",
        commit_label: "Create note",
        helper_label: Some("Import file…"),
        danger: false,
        commit_enabled: !st.live_modal_name.trim().is_empty(),
    };
    let res = show_live_modal(
        ui.ctx(),
        cs,
        btn_style,
        *ov,
        st.live_modal_open,
        &live_spec,
        400.0,
        ui.make_persistent_id("ov_live_full_modal"),
        |ui, w_in| {
            paint_role(ui, cs, TextRole::Caption, Ink::Secondary, Some(Weight::Strong), "Note name", w_in, 1);
            vgap(ui, Space::S4);
            TextInput::new(cs, btn_style.elements, input_style, &mut st.live_modal_name)
                .hint("Untitled")
                .size(InputSize::Default)
                .ground(SurfaceGround::Chrome)
                .trailing_static(".md")
                .id(ui.make_persistent_id("ov_live_modal_input"))
                .show(ui, w_in);
        },
    );
    if res.committed {
        st.modal_note = format!("Created \"{}.md\" from the live full-window modal.", st.live_modal_name.trim());
        st.live_modal_open = false;
    } else if res.cancelled {
        st.modal_note = "Dismissed live modal (Esc, scrim click, or Cancel).".into();
        st.live_modal_open = false;
    } else if res.helper_clicked {
        st.modal_note = "Helper clicked → opens Import picker.".into();
        st.live_modal_open = false;
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

// ---------------------------------------------------------------------------
// Style options
// ---------------------------------------------------------------------------

fn show_options(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, ov: &mut OverlayStyle, col_w: f32,
) {
    let el = btn_style.elements;
    let card_h = 84.0;

    option_list(ui, cs, el, col_w, |ui, list| {
        list.choice(
            ui,
            "Overlay border",
            "Floating layer edges",
            card_h,
            &mut ov.border,
            &captioned(OverlayBorder::ALL, OverlayBorder::label),
            |ui, card, mode| {
                let r = card.preview_rect;
                let win = Rect::from_center_size(r.center(), vec2(106.0, 44.0));
                ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
                for dy in [10.0, 20.0, 30.0] {
                    let lr = Rect::from_min_size(
                        pos2(win.left() + 8.0, win.top() + dy),
                        vec2(88.0, 3.0),
                    );
                    ui.painter()
                        .rect_filled(lr, 1.5, cs.neutral.text_low().gamma_multiply(0.18));
                }
                let panel = Rect::from_center_size(win.center(), vec2(66.0, 28.0));
                let sample_el = DesignElements { overlay_border: mode, ..el };
                sample_el.paint_overlay(ui.painter(), panel, 5.0, cs);
                let line_a = Rect::from_min_size(
                    pos2(panel.left() + 8.0, panel.top() + 8.0),
                    vec2(38.0, 4.0),
                );
                let line_b = Rect::from_min_size(
                    pos2(panel.left() + 8.0, panel.top() + 16.0),
                    vec2(26.0, 3.5),
                );
                ui.painter()
                    .rect_filled(line_a, 2.0, cs.neutral.text_high().gamma_multiply(0.55));
                ui.painter()
                    .rect_filled(line_b, 1.75, cs.neutral.text_low().gamma_multiply(0.35));
                false
            },
        );

        let cur_border = ov.border;
        list.choice(
            ui,
            "Toast surface",
            "Transient cards",
            card_h,
            &mut ov.toast_surface,
            &captioned(ToastSurface::ALL, ToastSurface::label),
            |ui, card, mode| {
                let r = card.preview_rect;
                let pill = Rect::from_center_size(r.center(), vec2((r.width() - 24.0).max(70.0), 26.0));
                let rad = el.corner.control_radius(26.0).min(7.0);
                let (bg, border_col, ink, dot) = match mode {
                    ToastSurface::ElevatedCard => (
                        el.surface.card_fill(cs),
                        cs.neutral.border(),
                        cs.neutral.text_high(),
                        StatusTone::Success.solid(cs),
                    ),
                    ToastSurface::Inverted => match cs.mode {
                        workspace_rs::theme::palette_v2::Mode::Light => (
                            egui::Color32::from_rgb(24, 25, 29),
                            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36),
                            egui::Color32::from_rgb(246, 247, 249),
                            StatusTone::Success.solid(cs),
                        ),
                        workspace_rs::theme::palette_v2::Mode::Dark => (
                            egui::Color32::from_rgb(242, 244, 247),
                            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 34),
                            egui::Color32::from_rgb(18, 20, 24),
                            StatusTone::Success.solid(cs),
                        ),
                    },
                    ToastSurface::Tinted => (
                        StatusTone::Success.soft_bg(cs),
                        StatusTone::Success.border_subtle(cs),
                        cs.neutral.text_high(),
                        StatusTone::Success.solid(cs),
                    ),
                };
                ui.painter()
                    .add(el.surface.overlay_shadow_shape(pill, rad, cs));
                ui.painter()
                    .rect_filled(pill, CornerRadius::same(rad.round() as u8), bg);
                let stroke = cur_border.stroke(el.surface, border_col);
                if stroke != Stroke::NONE {
                    ui.painter().rect_stroke(
                        pill,
                        CornerRadius::same(rad.round() as u8),
                        stroke,
                        StrokeKind::Inside,
                    );
                }
                ui.painter()
                    .circle_filled(pos2(pill.left() + 12.0, pill.center().y), 3.2, dot);
                let bar = Rect::from_min_size(
                    pos2(pill.left() + 22.0, pill.center().y - 2.5),
                    vec2((pill.width() - 56.0).max(20.0), 5.0),
                );
                ui.painter().rect_filled(bar, 2.5, ink.gamma_multiply(0.55));
                let act = Rect::from_center_size(pos2(pill.right() - 16.0, pill.center().y), vec2(20.0, 12.0));
                ui.painter().rect_filled(act, 3.0, ink.gamma_multiply(0.18));
                false
            },
        );

        list.choice(
            ui,
            "Toast position",
            "Bottom center or right",
            card_h,
            &mut ov.toast_position,
            &captioned(ToastPosition::ALL, ToastPosition::label),
            |ui, card, pos| {
                let r = card.preview_rect;
                let win = Rect::from_center_size(r.center(), vec2(118.0, 44.0));
                ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
                ui.painter().rect_stroke(
                    win,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                let tw = 42.0;
                let th = 9.0;
                let tx = match pos {
                    ToastPosition::BottomCenter => win.center().x - tw * 0.5,
                    ToastPosition::BottomRight => win.right() - 6.0 - tw,
                };
                let toast_r = Rect::from_min_size(pos2(tx, win.bottom() - 6.0 - th), vec2(tw, th));
                ui.painter().rect_filled(toast_r, 3.0, cs.accent().solid());
                false
            },
        );

        list.choice(
            ui,
            "Tooltip surface",
            "Chrome tips",
            card_h,
            &mut ov.tooltip_surface,
            &captioned(TooltipSurface::ALL, TooltipSurface::label),
            |ui, card, mode| {
                let sample = OverlayStyle { tooltip_surface: mode, ..*ov };
                let r = card.preview_rect;
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_center_size(r.center(), vec2(126.0, 26.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                child.add_space(10.0);
                paint_tooltip_inline(&mut child, cs, el, sample, "Sync now", Some("⌘R"));
                false
            },
        );

        list.choice(
            ui,
            "Backdrop",
            "Veil, dim, or deep",
            card_h,
            &mut ov.scrim,
            &captioned(ScrimStyle::ALL, ScrimStyle::label),
            |ui, card, scrim| {
                let r = card.preview_rect;
                let win = Rect::from_center_size(r.center(), vec2(106.0, 44.0));
                ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
                // Faint underlying content lines so scrim opacity reads clearly
                for dy in [8.0, 16.0, 24.0, 32.0] {
                    let lr = Rect::from_min_size(pos2(win.left() + 8.0, win.top() + dy), vec2(86.0, 3.0));
                    ui.painter().rect_filled(lr, 1.5, cs.neutral.text_low().gamma_multiply(0.28));
                }
                ui.painter().rect_filled(win, 5.0, scrim.color(cs.mode));
                let sheet = Rect::from_center_size(win.center(), vec2(48.0, 26.0));
                ui.painter().rect_filled(sheet, 4.0, el.surface.card_fill(cs));
                let stroke = cur_border.stroke(el.surface, cs.neutral.border());
                if stroke != Stroke::NONE {
                    ui.painter().rect_stroke(sheet, 4.0, stroke, StrokeKind::Inside);
                }
                false
            },
        );

        list.choice(
            ui,
            "Sheet footer",
            "Button arrangement",
            card_h,
            &mut ov.modal_footer,
            &captioned(ModalFooter::ALL, ModalFooter::label),
            |ui, card, footer| {
                let r = card.preview_rect;
                let box_r = Rect::from_center_size(r.center(), vec2(118.0, 38.0));
                let sample_el = DesignElements { overlay_border: cur_border, ..el };
                sample_el.paint_overlay(ui.painter(), box_r, 5.0, cs);
                let line_y = box_r.bottom() - 16.0;
                ui.painter().hline(
                    (box_r.left() + 1.0)..=(box_r.right() - 1.0),
                    line_y,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                );
                let by = box_r.bottom() - 8.0;
                match footer {
                    ModalFooter::RightAligned => {
                        ui.painter().rect_filled(
                            Rect::from_center_size(pos2(box_r.right() - 42.0, by), vec2(20.0, 7.0)),
                            2.0,
                            cs.neutral.ui_bg_active(),
                        );
                        ui.painter().rect_filled(
                            Rect::from_center_size(pos2(box_r.right() - 18.0, by), vec2(22.0, 7.0)),
                            2.0,
                            cs.accent().solid(),
                        );
                    }
                    ModalFooter::Split => {
                        ui.painter().rect_filled(
                            Rect::from_center_size(pos2(box_r.left() + 18.0, by), vec2(22.0, 7.0)),
                            2.0,
                            cs.neutral.ui_bg_active(),
                        );
                        ui.painter().rect_filled(
                            Rect::from_center_size(pos2(box_r.right() - 40.0, by), vec2(18.0, 7.0)),
                            2.0,
                            cs.neutral.ui_bg_active(),
                        );
                        ui.painter().rect_filled(
                            Rect::from_center_size(pos2(box_r.right() - 17.0, by), vec2(20.0, 7.0)),
                            2.0,
                            cs.accent().solid(),
                        );
                    }
                    ModalFooter::FullWidth => {
                        let hw = (box_r.width() - 16.0) * 0.5;
                        ui.painter().rect_filled(
                            Rect::from_min_size(pos2(box_r.left() + 6.0, by - 3.5), vec2(hw, 7.0)),
                            2.0,
                            cs.neutral.ui_bg_active(),
                        );
                        ui.painter().rect_filled(
                            Rect::from_min_size(
                                pos2(box_r.left() + 10.0 + hw, by - 3.5),
                                vec2(hw, 7.0),
                            ),
                            2.0,
                            cs.accent().solid(),
                        );
                    }
                }
                false
            },
        );

        list.choice(
            ui,
            "Tooltip delay",
            "Hover to preview",
            card_h,
            &mut ov.tooltip_delay,
            &captioned(TooltipDelay::ALL, TooltipDelay::label),
            |ui, card, td| {
                let r = card.preview_rect;
                let now = ui.ctx().input(|i| i.time);
                let hov_id = ui.make_persistent_id(("ov_td_hov", td));
                let elapsed = if card.hovered {
                    let start = ui.ctx().data(|d| d.get_temp::<f64>(hov_id)).unwrap_or_else(|| {
                        ui.ctx().data_mut(|d| d.insert_temp(hov_id, now));
                        now
                    });
                    let dt = (now - start) as f32;
                    if dt < td.delay_secs() {
                        ui.ctx().request_repaint();
                    }
                    dt
                } else {
                    ui.ctx().data_mut(|d| d.remove::<f64>(hov_id));
                    -1.0
                };
                let bar_w = (r.width() - 36.0).max(52.0);
                let track = Rect::from_center_size(r.center() + vec2(0.0, 9.0), vec2(bar_w, 4.0));
                ui.painter().rect_filled(track, 2.0, cs.neutral.ui_bg_active());
                let fill_frac = if card.hovered {
                    if td.delay_secs() <= 0.001 {
                        1.0
                    } else {
                        (elapsed / td.delay_secs()).clamp(0.0, 1.0)
                    }
                } else {
                    match td {
                        TooltipDelay::Instant => 0.08,
                        TooltipDelay::Standard => 0.55,
                        TooltipDelay::Patient => 0.92,
                    }
                };
                let fill_r = Rect::from_min_size(track.min, vec2((bar_w * fill_frac).max(4.0), 4.0));
                ui.painter().rect_filled(fill_r, 2.0, cs.accent().solid());

                let shown = !card.hovered || elapsed >= td.delay_secs();
                let tip_alpha = if shown { 1.0 } else { 0.28 };
                let tip = Rect::from_center_size(r.center() - vec2(0.0, 7.0), vec2(54.0, 15.0));
                ui.painter().rect_filled(
                    tip,
                    4.0,
                    cs.neutral.text_high().gamma_multiply(0.85 * tip_alpha),
                );
                let line = Rect::from_center_size(tip.center(), vec2(32.0, 3.5));
                ui.painter().rect_filled(
                    line,
                    1.5,
                    cs.neutral.app_bg().gamma_multiply(0.85 * tip_alpha),
                );
                false
            },
        );

        list.choice(
            ui,
            "Overlay motion",
            "Hover for enter & exit",
            card_h,
            &mut ov.motion,
            &captioned(OverlayMotion::ALL, OverlayMotion::label),
            |ui, card, om| {
                let r = card.preview_rect;
                let (alpha, dy) = if card.hovered {
                    ui.ctx().request_repaint();
                    let now = ui.ctx().input(|i| i.time);
                    let enter = om.duration_secs(el).max(0.001) as f64;
                    let exit = om.exit_secs(el).max(0.001) as f64;
                    let hold = 0.72;
                    let rest_gap = 0.30;
                    let period = enter + hold + exit + rest_gap;
                    let phase = now % period;
                    if om == OverlayMotion::Instant {
                        if phase < enter + hold { (1.0, 0.0) } else { (0.0, 0.0) }
                    } else if phase < enter {
                        om.enter_sample((phase / enter) as f32, om.modal_offset_pts())
                    } else if phase < enter + hold {
                        (1.0, 0.0)
                    } else if phase < enter + hold + exit {
                        om.exit_sample(((phase - enter - hold) / exit) as f32, om.modal_offset_pts() + 2.0)
                    } else {
                        (0.0, 0.0)
                    }
                } else {
                    (1.0, 0.0)
                };
                let win = Rect::from_center_size(r.center(), vec2(104.0, 42.0));
                ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
                ui.painter().rect_stroke(
                    win,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                if alpha > 0.01 {
                    let clip = ui.painter().with_clip_rect(win);
                    clip.rect_filled(win, 5.0, ov.scrim.color(cs.mode).gamma_multiply(alpha));
                    let sheet =
                        Rect::from_center_size(win.center() + vec2(0.0, dy), vec2(52.0, 24.0));
                    clip.rect_filled(
                        sheet,
                        4.0,
                        el.surface.card_fill(cs).gamma_multiply(alpha),
                    );
                    let stroke = cur_border.stroke(el.surface, cs.neutral.border().gamma_multiply(alpha));
                    if stroke != Stroke::NONE {
                        clip.rect_stroke(sheet, 4.0, stroke, StrokeKind::Inside);
                    }
                    let bar = Rect::from_center_size(sheet.center(), vec2(28.0, 4.0));
                    clip.rect_filled(bar, 2.0, cs.accent().solid().gamma_multiply(0.85 * alpha));
                }
                false
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 01 · Toasts & Transient Recovery
// ---------------------------------------------------------------------------

fn show_toasts_section(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle,
    st: &mut OverlaysDemoState, col_w: f32,
) {
    let el = btn_style.elements;
    let card_fill = el.surface.card_fill(cs);
    let rad = el.corner.surface_radius();

    // Live trigger bar
    context_label(ui, cs, "Live floating stack", "hover any toast to pause its timer");
    surface_box(
        ui,
        cs,
        el.surface,
        col_w,
        Space::S12.pts(),
        rad,
        card_fill,
        cs.neutral.border_subtle(),
        |ui, w_in| {
            ui.horizontal_wrapped(|ui| {
                ui.set_width(w_in);
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);

                if activated(
                    &Button::secondary(cs, "Undo delete")
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::TRASH)
                        .id(ui.make_persistent_id("ov_trig_undo"))
                        .show(ui),
                ) {
                    st.toasts.push(
                        ToastItem::new(StatusTone::Neutral, "Deleted \"Roadmap.md\"")
                            .detail("Moved to trash · ⌘Z to restore")
                            .action("Undo")
                            .countdown(6.0),
                    );
                }

                if activated(
                    &Button::secondary(cs, "Export complete")
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::CHECK_CIRCLE)
                        .id(ui.make_persistent_id("ov_trig_ok"))
                        .show(ui),
                ) {
                    st.toasts.push(
                        ToastItem::new(StatusTone::Success, "Exported Architecture.pdf")
                            .action("Show"),
                    );
                }

                if activated(
                    &Button::secondary(cs, "Share failure")
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::WARNING_CIRCLE)
                        .id(ui.make_persistent_id("ov_trig_err"))
                        .show(ui),
                ) {
                    st.toasts.push(
                        ToastItem::new(StatusTone::Danger, "Couldn't share with @maya")
                            .detail("No connection · saved locally")
                            .action("Retry")
                            .countdown(6.0),
                    );
                }

                if activated(
                    &Button::secondary(cs, "Coalesce burst")
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::WARNING)
                        .id(ui.make_persistent_id("ov_trig_burst"))
                        .show(ui),
                ) {
                    st.toasts.push(
                        ToastItem::new(StatusTone::Danger, "Files couldn't import")
                            .detail("Exceeds account data cap")
                            .action("View")
                            .coalesce("import_err")
                            .countdown(6.0),
                    );
                }

                if !st.toasts.items.is_empty()
                    && activated(
                        &Button::ghost(cs, "Clear")
                            .style(btn_style)
                            .ground(SurfaceGround::Chrome)
                            .size(ButtonSize::Compact)
                            .id(ui.make_persistent_id("ov_trig_clear"))
                            .show(ui),
                    )
                {
                    st.toasts.clear();
                }
            });

            if let Some(ev) = &st.toasts.last_event {
                vgap(ui, Space::S8);
                paint_role(ui, cs, TextRole::Caption, Ink::Accent, None, ev, w_in, 1);
            }
        },
    );

    vgap(ui, Space::S16);

    // 4-archetype specimen gallery (always visible for side-by-side comparison)
    context_label(ui, cs, "Four toast archetypes", "each gives a clear next step");
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();

    let mut undo_sample = ToastItem::new(StatusTone::Neutral, "Moved 4 files to Archive")
        .detail("Hover pauses the undo timer")
        .action("Undo")
        .countdown(6.0);
    undo_sample.elapsed_secs = 2.1;

    let ok_sample = ToastItem::new(StatusTone::Success, "Exported Architecture.pdf")
        .detail("Saved to ~/Downloads")
        .action("Show");

    let err_sample = ToastItem::new(StatusTone::Danger, "Couldn't share with @maya")
        .detail("Offline · change queued locally")
        .action("Retry");

    let mut burst_sample = ToastItem::new(StatusTone::Danger, "Files couldn't import")
        .detail("archive.zip, scan.tiff, and 2 more")
        .action("View")
        .coalesce("spec_burst");
    burst_sample.count = 4;

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        paint_toast_card(ui, cs, btn_style, ov, &undo_sample, half_w, ui.make_persistent_id("spec_t1"));
        paint_toast_card(ui, cs, btn_style, ov, &ok_sample, half_w, ui.make_persistent_id("spec_t2"));
    });
    vgap(ui, Space::S12);
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        paint_toast_card(ui, cs, btn_style, ov, &err_sample, half_w, ui.make_persistent_id("spec_t3"));
        paint_toast_card(ui, cs, btn_style, ov, &burst_sample, half_w, ui.make_persistent_id("spec_t4"));
    });
}

// ---------------------------------------------------------------------------
// 02 · Sync Inspector Popover
// ---------------------------------------------------------------------------

fn show_sync_inspector_section(
    ui: &mut Ui, c: &Ctl, fb: FeedbackStyle, st: &mut OverlaysDemoState, col_w: f32,
) {
    let cs = c.cs;
    let el = c.el();
    let card_fill = el.surface.card_fill(cs);
    let rad = el.corner.surface_radius();

    const LABELS: [&str; 7] = ["Synced", "Syncing", "Offline", "My cap", "Shared", "Error", "Update"];
    segmented(
        ui,
        c,
        ui.make_persistent_id("ov_sync_mode_seg"),
        &LABELS,
        &mut st.sync_mode_idx,
    );
    vgap(ui, Space::S12);

    let mode = SyncInspectorMode::ALL[st.sync_mode_idx.min(SyncInspectorMode::ALL.len() - 1)];
    let gap = Space::S16.pts();
    let pop_w = 348.0;
    let guide_w = (col_w - pop_w - gap).max(200.0);

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // Left: Popover sitting right above its clickable sidebar footer trigger
        ui.vertical(|ui| {
            ui.set_width(pop_w);
            let res = show_sync_inspector(
                ui,
                cs,
                c.btn,
                fb,
                mode,
                &mut st.sync_show_diag,
                pop_w,
            );
            if let Some(act) = res.clicked_action {
                st.sync_note = format!("Sync Inspector action → {act}");
            }

            vgap(ui, Space::S8);

            // Anchored footer trigger strip below the popover
            let (tr, _) = ui.allocate_exact_size(vec2(pop_w, 34.0), Sense::hover());
            let tcr = CornerRadius::same(el.corner.control_radius(34.0).min(8.0).round() as u8);
            ui.painter().rect_filled(tr, tcr, cs.neutral.subtle_bg());
            ui.painter().rect_stroke(
                tr,
                tcr,
                Stroke::new(1.0, cs.accent().border()),
                StrokeKind::Inside,
            );
            let dot_tone = match mode {
                SyncInspectorMode::Healthy => StatusTone::Success,
                SyncInspectorMode::Syncing => StatusTone::Accent,
                SyncInspectorMode::Offline => StatusTone::Neutral,
                SyncInspectorMode::OutOfSpaceShared => StatusTone::Warning,
                SyncInspectorMode::OutOfSpaceOwn
                | SyncInspectorMode::Error
                | SyncInspectorMode::UpdateRequired => StatusTone::Danger,
            };
            paint_status_dot(ui.painter(), pos2(tr.left() + 14.0, tr.center().y), 3.75, cs, dot_tone, false, None);
            let (lbl_sh, lbl_m) = prepare_custom(
                ui.ctx(),
                match mode {
                    SyncInspectorMode::Healthy => "Up to date",
                    SyncInspectorMode::Syncing => "Syncing 3 files…",
                    SyncInspectorMode::Offline => "Offline · saved locally",
                    SyncInspectorMode::OutOfSpaceOwn => "Out of space",
                    SyncInspectorMode::OutOfSpaceShared => "Shared folder full",
                    SyncInspectorMode::Error => "Sync paused",
                    SyncInspectorMode::UpdateRequired => "Update required",
                },
                12.5,
                16.0,
                Weight::Strong,
                cs.neutral.text_high(),
                pop_w - 64.0,
                1,
                false,
                false,
            );
            paint_on_baseline(ui.painter(), lbl_sh, lbl_m, tr.left() + 26.0, tr.center().y + lbl_m.ascender_h * 0.5);
            paint_icon_centered(
                ui.painter(),
                pos2(tr.right() - 16.0, tr.center().y),
                phosphor::CARET_UP,
                12.0,
                el.icon_style,
                cs.muted_text,
            );
        });

        // Right: Design rationale card explaining why each state looks this way
        ui.vertical(|ui| {
            ui.set_width(guide_w);
            surface_box(
                ui,
                cs,
                el.surface,
                guide_w,
                Space::S16.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Accent,
                        Some(Weight::Strong),
                        "Three questions answered",
                        w_in,
                        1,
                    );
                    vgap(ui, Space::S12);
                    for (q, a) in [
                        ("1. Is my work safe?", "Always lead with local durability: \"Saved on this device\" calms error states immediately."),
                        ("2. What's stuck or slow?", "Name the exact file uploading, waiting offline, or failing — never leave users guessing at a spinner."),
                        ("3. What do I do next?", "Pair every degraded state with one clear recovery button and a tucked \"Copy\" diagnostic."),
                    ] {
                        paint_role(ui, cs, TextRole::Ui, Ink::Primary, Some(Weight::Strong), q, w_in, 1);
                        ui.add_space(2.0);
                        paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, a, w_in, 3);
                        vgap(ui, Space::S12);
                    }
                    hairline(ui, cs, w_in);
                    vgap(ui, Space::S8);
                    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &st.sync_note, w_in, 2);
                },
            );
        });
    });
}

// ---------------------------------------------------------------------------
// 03 · Tooltips & Hover Cards
// ---------------------------------------------------------------------------

fn show_tooltips_section(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle, col_w: f32,
) {
    let el = btn_style.elements;
    let card_fill = el.surface.card_fill(cs);
    let rad = el.corner.surface_radius();
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // Left: Chrome tooltips (pinned specimen + live hover strip)
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Chrome tooltips", "hover any icon below");
            surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S16.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    // Pinned examples so the chosen TooltipSurface is always visible
                    ui.horizontal_wrapped(|ui| {
                        ui.set_width(w_in);
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        paint_tooltip_inline(ui, cs, el, ov, "Sync now", Some("⌘R"));
                        paint_tooltip_inline(ui, cs, el, ov, "Toggle sidebar", Some("⌘\\"));
                        paint_tooltip_inline(ui, cs, el, ov, "Dismiss", None);
                    });

                    vgap(ui, Space::S16);
                    hairline(ui, cs, w_in);
                    vgap(ui, Space::S12);

                    // Live interactive icon strip
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let items = [
                            (phosphor::SIDEBAR_SIMPLE, "Toggle sidebar", Some("⌘\\")),
                            (phosphor::NOTE_PENCIL, "New note", Some("⌘N")),
                            (phosphor::SEARCH, "Quick open", Some("⌘K")),
                            (phosphor::ARROWS_CLOCKWISE, "Sync now", Some("⌘R")),
                            (phosphor::GEAR, "Settings", Some("⌘,")),
                        ];
                        for (i, (icon, tip, kbd)) in items.into_iter().enumerate() {
                            let resp = Button::ghost(cs, "")
                                .style(btn_style)
                                .ground(SurfaceGround::Chrome)
                                .size(ButtonSize::Compact)
                                .icon(icon)
                                .id(ui.make_persistent_id(("ov_tip_btn", i)))
                                .show(ui);
                            if resp.hovered() {
                                show_floating_tooltip(
                                    ui.ctx(),
                                    cs,
                                    el,
                                    ov,
                                    resp.rect,
                                    ui.make_persistent_id(("ov_tip_float", i)),
                                    tip,
                                    kbd,
                                );
                            }
                        }
                    });
                },
            );
        });

        // Right: Rich Note Link Hover Card
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Rich hover card", "reachable pointer · note links");
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let frame_resp = egui::Frame::new()
                .fill(el.surface.card_fill(cs))
                .stroke(el.overlay_stroke(cs))
                .corner_radius(CornerRadius::same(rad.round() as u8))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    let w_in = (half_w - 28.0).max(160.0);
                    ui.set_width(w_in);
                    ui.set_max_width(w_in);

                    paint_role(
                        ui,
                        cs,
                        TextRole::Code,
                        Ink::Tertiary,
                        None,
                        "Design System / Sync Protocol.md",
                        w_in,
                        1,
                    );
                    vgap(ui, Space::S4);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Ui,
                        Ink::Primary,
                        Some(Weight::Strong),
                        "End-to-End Encrypted Sync",
                        w_in,
                        1,
                    );
                    vgap(ui, Space::S4);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Secondary,
                        None,
                        "Edits encrypt locally before queuing a delta push. Offline devices reconcile cleanly on reconnect without blocking writing.",
                        w_in,
                        3,
                    );
                    vgap(ui, Space::S12);
                    hairline(ui, cs, w_in);
                    vgap(ui, Space::S8);
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, "Edited 14m ago", 110.0, 1);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            paint_role(ui, cs, TextRole::Caption, Ink::Accent, Some(Weight::Strong), "⌘-click to open", 120.0, 1);
                        });
                    });
                });
            ui.painter().set(
                bg_idx,
                el.surface.overlay_shadow_shape(frame_resp.response.rect, rad, cs),
            );
        });
    });
}

// ---------------------------------------------------------------------------
// 04 · Modal & Sheet Frames
// ---------------------------------------------------------------------------

fn show_modals_section(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: InputStyle,
    fb: FeedbackStyle, ov: OverlayStyle, st: &mut OverlaysDemoState, col_w: f32,
) {
    let el = btn_style.elements;
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();
    let rad = el.corner.surface_radius();

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // Left stage: Standard Create / Rename sheet
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Task sheet", "backdrop + header + primary commit");
            paint_scrim_stage(ui, cs, el, ov, half_w, rad, |ui, modal_w| {
                let spec = ModalSpec {
                    title: "Create note",
                    subtitle: Some("Inside Product / Design System"),
                    cancel_label: "Cancel",
                    commit_label: "Create",
                    helper_label: Some("Import…"),
                    danger: false,
                    commit_enabled: !st.create_name.trim().is_empty(),
                };
                let r = show_modal_panel(
                    ui,
                    cs,
                    btn_style,
                    ov,
                    &spec,
                    modal_w,
                    ui.make_persistent_id("ov_stage_create"),
                    |ui, w_in| {
                        TextInput::new(cs, el, input_style, &mut st.create_name)
                            .hint("Note title")
                            .size(InputSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .trailing_static(".md")
                            .id(ui.make_persistent_id("ov_stage_create_inp"))
                            .show(ui, w_in);
                    },
                );
                if r.committed {
                    st.modal_note = format!("Committed \"{}.md\".", st.create_name.trim());
                } else if r.cancelled {
                    st.modal_note = "Cancelled task sheet.".into();
                } else if r.helper_clicked {
                    st.modal_note = "Helper clicked → Import picker.".into();
                }
            });
        });

        // Right stage: Destructive typed-confirmation sheet
        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Destructive confirm", "callout + typed gate");
            paint_scrim_stage(ui, cs, el, ov, half_w, rad, |ui, modal_w| {
                let unlocked = st.delete_confirm.trim().eq_ignore_ascii_case("travis");
                let spec = ModalSpec {
                    title: "Delete account",
                    subtitle: None,
                    cancel_label: "Cancel",
                    commit_label: "Delete",
                    helper_label: Some("Export backup"),
                    danger: true,
                    commit_enabled: unlocked,
                };
                let r = show_modal_panel(
                    ui,
                    cs,
                    btn_style,
                    ov,
                    &spec,
                    modal_w,
                    ui.make_persistent_id("ov_stage_delete"),
                    |ui, w_in| {
                        Callout::new(StatusTone::Danger, "Permanent action")
                            .body("Erases your encrypted vault from all devices.")
                            .show(ui, cs, btn_style, fb, w_in);
                        vgap(ui, Space::S8);
                        TextInput::new(cs, el, input_style, &mut st.delete_confirm)
                            .hint("Type \"travis\" to confirm")
                            .size(InputSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .id(ui.make_persistent_id("ov_stage_del_inp"))
                            .show(ui, w_in);
                    },
                );
                if r.committed {
                    st.modal_note = "Confirmed destructive action (demo only).".into();
                    st.delete_confirm.clear();
                } else if r.cancelled {
                    st.modal_note = "Cancelled destructive confirmation.".into();
                } else if r.helper_clicked {
                    st.modal_note = "Helper clicked → Export vault backup.".into();
                }
            });
        });
    });

    vgap(ui, Space::S12);
    ui.horizontal(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(12.0, 0.0);
        let open_btn = Button::secondary(cs, "Open live full-window modal")
            .style(btn_style)
            .ground(SurfaceGround::Canvas)
            .size(ButtonSize::Compact)
            .icon(phosphor::APP_WINDOW)
            .id(ui.make_persistent_id("ov_open_live_modal_btn"))
            .show(ui);
        if activated(&open_btn) {
            st.live_modal_open = true;
        }
        paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &st.modal_note, (col_w - 230.0).max(160.0), 1);
    });
}

/// Miniature dimmed workspace frame showcasing the live `ScrimStyle` around a centered sheet.
fn paint_scrim_stage(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, ov: OverlayStyle, width: f32, radius: f32,
    content: impl FnOnce(&mut Ui, f32),
) {
    let pad = 18.0;
    let modal_w = (width - pad * 2.0).max(220.0);
    egui::Frame::new()
        .fill(cs.neutral.app_bg())
        .stroke(el.surface.stroke(cs.neutral.border_subtle()))
        .corner_radius(CornerRadius::same(radius.round() as u8))
        .inner_margin(egui::Margin::same(pad as i8))
        .show(ui, |ui| {
            ui.set_width(modal_w);
            ui.set_max_width(modal_w);
            let lines_idx = ui.painter().add(egui::Shape::Noop);
            let scrim_idx = ui.painter().add(egui::Shape::Noop);
            content(ui, modal_w);
            let outer = ui.min_rect().expand(pad);
            let mut shapes = Vec::new();
            for i in 0..6 {
                let y = outer.top() + 12.0 + i as f32 * 40.0;
                if y < outer.bottom() - 8.0 {
                    let lr = Rect::from_min_size(
                        pos2(outer.left() + 10.0, y),
                        vec2(outer.width() - 20.0, 4.0),
                    );
                    shapes.push(egui::Shape::rect_filled(
                        lr,
                        2.0,
                        cs.neutral.text_low().gamma_multiply(0.16),
                    ));
                }
            }
            ui.painter().set(lines_idx, egui::Shape::Vec(shapes));
            ui.painter().set(
                scrim_idx,
                egui::Shape::rect_filled(
                    outer,
                    CornerRadius::same(radius.round() as u8),
                    ov.scrim.color(cs.mode),
                ),
            );
        });
}
