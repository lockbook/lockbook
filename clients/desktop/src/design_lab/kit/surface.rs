//! Raised surfaces and the rules between them.

use egui::{Color32, Sense, Stroke, Ui, vec2};

use super::color::ColorSystem;

#[allow(clippy::too_many_arguments)]
pub(crate) fn surface_box(
    ui: &mut Ui, cs: &ColorSystem, surface: super::elements::SurfaceStyle, col_w: f32, pad: f32,
    radius: f32, fill: Color32, border: Color32, content: impl FnOnce(&mut Ui, f32),
) -> egui::Response {
    let inner_w = (col_w - pad * 2.0).max(160.0);
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(surface.stroke(border))
        .corner_radius(radius)
        .inner_margin(egui::Margin::same(pad as i8))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                content(ui, inner_w);
            });
        });
    ui.painter()
        .set(bg_idx, surface.shadow_shape(resp.response.rect, radius, cs));
    resp.response
}

pub(crate) fn hairline(ui: &mut Ui, cs: &ColorSystem, width: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().hline(
        r.left()..=r.right(),
        r.center().y,
        Stroke::new(1.0, cs.neutral.border_subtle()),
    );
}
