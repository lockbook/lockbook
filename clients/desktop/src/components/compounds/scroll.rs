//! Fixed-height sheet lists backed by Lockbook's Design System
//! (`design_lab::kit::scroll::ScrollView` + `DesktopDs` card plate).

use egui::{Align, CornerRadius, Id, Layout, Sense, Stroke, StrokeKind, Ui, UiBuilder, vec2};

use crate::components::ds::{
    DesktopDs,
    kit::scroll::{Edge, Extent, ScrollView},
};

pub use workspace_rs::style::SIDEBAR_RESIZING_LATCH;

/// Fixed-height list viewport with DS [`ScrollView`], tight clip, and rounded hairline plate.
pub fn fixed_height_list<R>(
    ui: &mut Ui, _t: &crate::components::Theme, id: Id, height: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let ds = DesktopDs::resolve(ui.ctx());
    let el = ds.el();
    let h = height.max(1.0);
    let w = crate::components::ui_width(ui).max(1.0);
    let radius = el.corner.control_radius(32.0);
    let corners = CornerRadius::same(radius.round() as u8);
    let fill = ds.cs.neutral.app_bg();

    ui.allocate_ui_with_layout(vec2(w, h), Layout::top_down(Align::Min), |ui| {
        ui.set_width(w);
        ui.set_height(h);
        ui.set_max_height(h);
        let (slot, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        ui.painter().rect_filled(slot, corners, fill);
        let inner = ui
            .scope_builder(UiBuilder::new().max_rect(slot), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                ScrollView::vertical(&ds.cs, el, id)
                    .extent(Extent::Fixed(h))
                    .cross(w)
                    .ground(fill)
                    .edges(Edge::Open, Edge::Open)
                    .tail(false)
                    .show(ui, |ui, _| {
                        ui.set_width(w);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        add_contents(ui)
                    })
                    .inner
            })
            .inner;
        ui.painter().rect_stroke(
            slot,
            corners,
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
        inner
    })
    .inner
}
