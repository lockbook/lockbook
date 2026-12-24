//! Settings-style form primitives backed by Lockbook's Design System (`DesktopDs`
//! + `lb_ui` controls via `ui_host` and `lb_ui::tokens`).

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, FontId, Id, Layout, Rect, Response, Shape, Stroke, StrokeKind,
    TextFormat, Ui, pos2, vec2,
};

use lb_ui::containers::overlay::option_list;
use lb_ui::controls::value::switch as lb_switch;
use lb_ui::primitives::checkbox::{CheckState, Props as CheckboxProps};
use lb_ui::tokens::{Ink, Radii, TextRole, Weight};

use crate::components::ds::DesktopDs;
use crate::components::foundation::overlay_host::{card_fill, card_stroke, contact_shadow_shape};
use crate::components::foundation::text_paint::{paint_on_baseline, paint_role, prepare_custom};
use crate::components::foundation::ui_host::{
    show_checkbox, show_segmented, show_select, show_switch,
};
use crate::components::foundation::chrome::control_height;
use crate::components::foundation::color::Theme;
use crate::components::foundation::layout::{claim, origin, place_at, ui_width};
use crate::components::foundation::space::Space;
use crate::components::foundation::spacer::Spacer;
use crate::components::foundation::typography::TypeRole;

pub mod metrics {
    use super::*;

    pub fn line_box(role: TypeRole) -> f32 {
        role.size()
    }

    pub const PAD_L: Space = Space::Md;
    pub const PAD_R: Space = Space::Sm;
    pub const PAD_GROUP_Y: Space = Space::Sm;
    pub const DETAIL_GAP: Space = Space::Xs;
    /// Switch track dimensions matching `lb_ui::controls::value::switch`.
    pub const TOGGLE_H: f32 = lb_switch::ROW_HEIGHT;
    pub const TOGGLE_W: f32 = lb_switch::TRACK_W;
}

fn form_row_seq_id(ui: &Ui) -> Id {
    ui.scope_id().with("form_row_seq")
}

fn form_row_before(ui: &mut Ui) {
    let id = form_row_seq_id(ui);
    let n = ui.ctx().data_mut(|d| {
        let n = d.get_temp::<u32>(id).unwrap_or(0);
        d.insert_temp(id, n + 1);
        n
    });
    if n > 0 {
        ui.add(Spacer::new(Space::Xs));
    }
}

// ── Toggle (delegated to `lb_ui::controls::value::switch`) ──────────────────

/// Design System toggle switch. Writes `*on` on click; returns response (`.changed()`).
pub fn toggle(ui: &mut Ui, _t: &Theme, on: &mut bool) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    show_switch(ui, id, on, &ds.cs)
}

// ── Group / section ─────────────────────────────────────────────────────────

/// Design System settings group card (`card_fill` + Contact shadow + High Contrast hairline).
pub fn form_group(ui: &mut Ui, _t: &Theme, add: impl FnOnce(&mut Ui)) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let radius = Radii::SURFACE;
    let corners = CornerRadius::same(radius.round() as u8);
    let bg_idx = ui.painter().add(Shape::Noop);
    let resp = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.set_width(crate::components::ui_width(ui));
            ui.ctx()
                .data_mut(|d| d.insert_temp(form_row_seq_id(ui), 0u32));
            ui.add(Spacer::new(metrics::PAD_GROUP_Y));
            add(ui);
            ui.add(Spacer::new(metrics::PAD_GROUP_Y));
        })
        .response;
    let rect = resp.rect;
    let fill = card_fill(&ds.cs);
    let stroke = card_stroke(&ds.cs, ds.cs.neutral.border_subtle);
    let mut shapes = vec![
        contact_shadow_shape(rect, radius, &ds.cs),
        Shape::rect_filled(rect, corners, fill),
    ];
    if stroke != Stroke::NONE {
        shapes.push(Shape::rect_stroke(rect, corners, stroke, StrokeKind::Inside));
    }
    ui.painter().set(bg_idx, Shape::Vec(shapes));
    resp
}

/// DS tracked uppercase section kicker above a settings group.
pub fn section_label(ui: &mut Ui, _t: &Theme, title: &str) {
    let ds = DesktopDs::resolve(ui.ctx());
    let upper = title.to_ascii_uppercase();
    let max_w = ui_width(ui).max(40.0);
    let sh = prepare_custom(
        ui.ctx(),
        &upper,
        TextRole::Caption.size(),
        TextRole::Caption.line_height(),
        Weight::Strong,
        max_w,
        1,
        false,
    );
    let (rect, _) = ui.allocate_exact_size(vec2(max_w, 16.0), egui::Sense::hover());
    paint_on_baseline(
        ui.painter(),
        &sh,
        rect.left(),
        rect.center().y + sh.metrics.ascender_h * 0.5,
        ds.cs.neutral.text_muted,
    );
    ui.add(Spacer::new(Space::Xs));
}

/// Muted DS footnote under a group (privacy copy, restart notes).
pub fn footnote(ui: &mut Ui, _t: &Theme, text: &str) {
    let ds = DesktopDs::resolve(ui.ctx());
    ui.add(Spacer::new(Space::Xs));
    paint_role(
        ui,
        &ds.cs,
        TextRole::Caption,
        Ink::Tertiary,
        None,
        text,
        ui_width(ui).max(40.0),
        4,
    );
}

// ── Rows ────────────────────────────────────────────────────────────────────

pub fn form_row(ui: &mut Ui, t: &Theme, label: &str, trailing: impl FnOnce(&mut Ui)) {
    form_row_inner(ui, t, label, None, trailing);
}

pub fn form_row_detail(
    ui: &mut Ui, t: &Theme, label: &str, detail: &str, trailing: impl FnOnce(&mut Ui),
) {
    form_row_inner(ui, t, label, Some(detail), trailing);
}

fn measure_trail_col() -> f32 {
    control_height()
}

fn layout_form_text(
    ui: &Ui, text: &str, font_id: FontId, color: Color32, max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let max_w = max_w.max(1.0);
    let mut job = LayoutJob {
        wrap: TextWrapping {
            max_width: max_w,
            max_rows: 8,
            break_anywhere: false,
            overflow_character: Some('…'),
        },
        ..Default::default()
    };
    let bolds = font_id.family == egui::FontFamily::Proportional;
    for (i, part) in text.split(if bolds { "**" } else { "\0" }).enumerate() {
        let family = match i % 2 {
            1 => egui::FontFamily::Name(std::sync::Arc::from("Bold")),
            _ => font_id.family.clone(),
        };
        let font_id = FontId::new(font_id.size, family);
        job.append(part, 0.0, TextFormat { font_id, color, ..Default::default() });
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

fn form_row_inner(
    ui: &mut Ui, _t: &Theme, label: &str, detail: Option<&str>, trailing: impl FnOnce(&mut Ui),
) {
    let ds = DesktopDs::resolve(ui.ctx());
    form_row_before(ui);

    let pad_l = metrics::PAD_L;
    let pad_r = metrics::PAD_R;
    let row_w = crate::components::ui_width(ui).max(1.0);
    let top_left = origin(ui);
    let mid_left = top_left.x + pad_l.pts();
    let mid_w = (row_w - pad_l.pts() - pad_r.pts()).max(1.0);

    let trail_band =
        Rect::from_min_size(pos2(mid_left, top_left.y), vec2(mid_w, measure_trail_col()));
    let (_, trail_used) = place_at(ui, trail_band, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        trailing(ui);
    });
    let trail_left = if trail_used.width() > 0.0 { trail_used.left() } else { mid_left + mid_w };
    let label_w = (trail_left - mid_left - Space::Xs.pts()).max(Space::Xl.pts() * 2.0);

    let label_ink = ds.cs.neutral.text_primary;
    let detail_ink = ds.cs.neutral.text_muted;
    let label_g = layout_form_text(ui, label, TypeRole::Body.font_id(), label_ink, label_w);
    let detail_g = detail.map(|d| {
        layout_form_text(
            ui,
            d,
            FontId::proportional(11.5),
            detail_ink,
            label_w,
        )
    });

    let mut left_h = label_g.size().y.max(metrics::line_box(TypeRole::Body));
    if let Some(ref dg) = detail_g {
        left_h += metrics::DETAIL_GAP.pts() + dg.size().y.max(14.0);
    }
    let h = left_h.max(measure_trail_col());

    let outer = Rect::from_min_size(top_left, vec2(row_w, h));
    Spacer::paint_at(ui, pad_l, Rect::from_min_size(outer.min, vec2(pad_l.pts(), h)));
    Spacer::paint_at(
        ui,
        pad_r,
        Rect::from_min_size(pos2(outer.right() - pad_r.pts(), outer.top()), vec2(pad_r.pts(), h)),
    );

    let x = mid_left;
    let mut y = top_left.y + (h - left_h) / 2.0;
    let label_h = label_g.size().y.max(metrics::line_box(TypeRole::Body));
    ui.painter().galley(pos2(x, y), label_g, label_ink);
    y += label_h;
    if let Some(dg) = detail_g {
        Spacer::paint_at(
            ui,
            metrics::DETAIL_GAP,
            Rect::from_min_size(pos2(x, y), vec2(label_w, metrics::DETAIL_GAP.pts())),
        );
        y += metrics::DETAIL_GAP.pts();
        ui.painter().galley(pos2(x, y), dg, detail_ink);
    }

    claim(ui, outer);
}

/// Read-only DS value on the trailing edge (debug / plan status).
pub fn form_value(ui: &mut Ui, t: &Theme, label: &str, value: &str) {
    let ds = DesktopDs::resolve(ui.ctx());
    form_row(ui, t, label, |ui| {
        paint_role(ui, &ds.cs, TextRole::Body, Ink::Secondary, None, value, 320.0, 1);
    });
}

pub fn form_toggle(ui: &mut Ui, t: &Theme, label: &str, on: &mut bool) -> Response {
    let mut out = None;
    form_row(ui, t, label, |ui| {
        out = Some(toggle(ui, t, on));
    });
    out.expect("form_row always runs trailing")
}

pub fn form_toggle_detail(
    ui: &mut Ui, t: &Theme, label: &str, detail: &str, on: &mut bool,
) -> Response {
    let mut out = None;
    form_row_detail(ui, t, label, detail, |ui| {
        out = Some(toggle(ui, t, on));
    });
    out.expect("form_row_detail always runs trailing")
}

pub fn form_segmented(
    ui: &mut Ui, t: &Theme, label: &str, options: &[&str], selected: &mut usize,
) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let mut out = None;
    form_row(ui, t, label, |ui| {
        let id = ui.make_persistent_id(("form_seg", label));
        out = Some(show_segmented(ui, id, options, selected, true, &ds.cs));
    });
    out.expect("form_row always runs trailing")
}

pub fn form_segmented_detail(
    ui: &mut Ui, t: &Theme, label: &str, detail: &str, options: &[&str], selected: &mut usize,
) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let mut out = None;
    form_row_detail(ui, t, label, detail, |ui| {
        let id = ui.make_persistent_id(("form_seg", label));
        out = Some(show_segmented(ui, id, options, selected, true, &ds.cs));
    });
    out.expect("form_row_detail always runs trailing")
}

pub fn form_picker(
    ui: &mut Ui, t: &Theme, label: &str, options: &[&str], selected: &mut usize,
) -> egui::InnerResponse<Option<usize>> {
    let ds = DesktopDs::resolve(ui.ctx());
    let mut out = None;
    form_row(ui, t, label, |ui| {
        let n = options.len().max(1);
        *selected = (*selected).min(n - 1);
        let cur_label = options.get(*selected).copied().unwrap_or("—");
        let items: Vec<option_list::Item<'_>> = options
            .iter()
            .enumerate()
            .map(|(i, &opt)| {
                option_list::Item::Option(
                    option_list::OptionRow::new(i, opt).selected(i == *selected),
                )
            })
            .collect();
        let id = ui.make_persistent_id(("form_picker", label));
        let mut sel = show_select(ui, id, cur_label, &items, 192.0, 280.0, &ds.cs);
        if let Some(pick) = sel.selected_id {
            if pick < options.len() && pick != *selected {
                *selected = pick;
                sel.response.mark_changed();
            }
        }
        out = Some(egui::InnerResponse::new(sel.highlighted_id, sel.response));
    });
    out.expect("form_row always runs trailing")
}

/// DS checkbox + wrapping copy; the whole row toggles (logout / key-backup ack).
pub fn ack_row(ui: &mut Ui, _t: &Theme, label: &str, on: &mut bool) {
    let ds = DesktopDs::resolve(ui.ctx());
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let max_w = ui_width(ui).max(40.0);
    let gap = Space::Sm.pts();
    let text_w = (max_w - 20.0 - gap).max(40.0);
    let cb_props = CheckboxProps::new(CheckState::from_bool(*on));
    let mut toggled = false;
    let resp = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            if show_checkbox(ui, id, &cb_props, &ds.cs).changed() {
                toggled = true;
            }
            let r = ui
                .scope(|ui| {
                    paint_role(ui, &ds.cs, TextRole::Body, Ink::Primary, None, label, text_w, 4);
                })
                .response;
            if ui
                .interact(r.rect, id.with("lbl"), crate::components::sense_click())
                .clicked()
            {
                toggled = true;
            }
        })
        .response;
    let _ = resp;
    if toggled {
        *on = !*on;
    }
}
