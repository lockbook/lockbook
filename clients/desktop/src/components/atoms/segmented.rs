//! Desktop segmented control backed by Lockbook's Design System
//! (`design_lab::kit::controls::segmented` via [`DesktopDs`]).

use egui::{Response, Sense, Ui, vec2};
use lb_ui::primitives::button::Size as ButtonSize;
use lb_ui::tokens::SurfaceGround;
use workspace_rs::style::color::Theme;

use crate::components::ds::{
    DesktopDs,
    kit::controls::{Ctl, segmented as ds_segmented},
};

/// Track height of the Design System segmented control (`28pt`).
pub fn segmented_h() -> f32 {
    ButtonSize::Compact.height()
}

/// Exclusive segmented control backed by `design_lab::kit::controls::segmented`.
/// Marks the returned `Response` as `.changed()` when `selected` updates.
pub fn segmented(ui: &mut Ui, _t: &Theme, options: &[&str], selected: &mut usize) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let ctl = Ctl::new(&ds.cs, ds.el(), ds.input, ds.controls).on(SurfaceGround::Canvas);
    let id = ui.make_persistent_id(("ds_seg_adapter", options.first().copied().unwrap_or("")));
    let mut changed = false;
    let inner = ui.scope(|ui| {
        changed = ds_segmented(ui, &ctl, id, options, selected);
    });
    let mut resp = inner.response;
    if changed {
        resp.mark_changed();
    }
    let _ = (Sense::hover(), vec2(0.0, 0.0));
    resp
}
