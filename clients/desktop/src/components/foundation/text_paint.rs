//! Thin egui-painter bridge over [`lb_ui::tokens::typography`].
//!
//! Zero duplicated types: delegates shaping, metrics, and painting directly to
//! `lb_ui::tokens::{shape_role, shape_custom, ShapedText, MeasuredText, TextRole, Ink, Weight}`
//! via `lb_ui::core::{MeasureCtx, PaintCtx}`.

use egui::{Color32, Rect, Sense, Ui, pos2};
use lb_ui::core::{MeasureCtx, PaintCtx};
use lb_ui::tokens::{
    ColorSystem, Ink, MeasuredText, ShapedText, TextRole, Weight, shape_custom, shape_role,
};

/// Shape custom text metrics using [`lb_ui::tokens::shape_custom`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_custom(
    ctx: &egui::Context,
    text: &str,
    size: f32,
    line_height: f32,
    weight: Weight,
    max_width: f32,
    max_lines: usize,
    mono: bool,
) -> ShapedText {
    let time = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, time);
    shape_custom(&m, text, size, line_height, weight, max_width, max_lines, mono)
}

/// Paint a [`ShapedText`] onto an `egui::Painter` so its first baseline lands
/// on `baseline_y` at `x`, returning the painted line-box [`Rect`].
pub(crate) fn paint_on_baseline(
    painter: &egui::Painter,
    shaped: &ShapedText,
    x: f32,
    baseline_y: f32,
    color: Color32,
) -> Rect {
    let top = baseline_y - shaped.metrics.first_baseline_offset;
    let mut p = PaintCtx::new(painter.clone(), 0.0);
    shaped.paint_on_baseline(&mut p, x, baseline_y, color);
    Rect::from_min_size(pos2(x, top), shaped.size().to_vec2())
}

/// Allocate and paint a [`TextRole`] block in an egui `Ui`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_role(
    ui: &mut Ui,
    cs: &ColorSystem,
    role: TextRole,
    ink: Ink,
    weight: Option<Weight>,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> MeasuredText {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    let shaped = shape_role(&m, role, weight, text, max_width, max_lines);
    let (alloc, _) = ui.allocate_exact_size(shaped.size().to_vec2(), Sense::hover());
    let mut p = PaintCtx::new(ui.painter().clone(), time);
    shaped.paint_at(&mut p, alloc.min, ink.resolve(cs));
    shaped.metrics
}

/// Allocate and paint custom-sized text in an egui `Ui`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_custom(
    ui: &mut Ui,
    text: &str,
    size: f32,
    line_height: f32,
    weight: Weight,
    color: Color32,
    max_width: f32,
    max_lines: usize,
    mono: bool,
) -> MeasuredText {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    let shaped = shape_custom(&m, text, size, line_height, weight, max_width, max_lines, mono);
    let (alloc, _) = ui.allocate_exact_size(shaped.size().to_vec2(), Sense::hover());
    let mut p = PaintCtx::new(ui.painter().clone(), time);
    shaped.paint_at(&mut p, alloc.min, color);
    shaped.metrics
}
