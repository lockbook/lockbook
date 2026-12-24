//! Shared `lb_ui::tokens` typography helpers for desktop shell views and sheets.
//!
//! Shapes text via `lb_ui::core::MeasureCtx` + `lb_ui::tokens::{shape_role,
//! shape_rich, shape_custom}`, allocates the exact measured box, and paints via
//! `lb_ui::core::PaintCtx`.

use egui::{Color32, Response, Sense, Ui};
use lb_ui::core::{MeasureCtx, PaintCtx};
use lb_ui::tokens::{ShapedText, TextRole, Weight, shape_custom, shape_rich, shape_role};

/// Wrapping line limit for body/error paragraphs so `TextOverflow::EndEllipsis`
/// never truncates multi-line copy.
pub(crate) const WRAP_LINES: usize = 10_000;

/// Shape `text` for `role` against `ui.available_width()`, allocate its exact
/// measured size, and paint via `PaintCtx`.
pub(crate) fn show_lb_text(
    ui: &mut Ui,
    role: TextRole,
    weight: Option<Weight>,
    text: &str,
    color: Color32,
    max_lines: usize,
) -> Response {
    let max_w = ui.available_width().max(16.0);
    show_lb_text_width(ui, role, weight, text, color, max_w, max_lines)
}

/// Like [`show_lb_text`], with an explicit `max_width` (pass `f32::MAX` for
/// unwrapped single-line or horizontally scrolling text).
pub(crate) fn show_lb_text_width(
    ui: &mut Ui,
    role: TextRole,
    weight: Option<Weight>,
    text: &str,
    color: Color32,
    max_width: f32,
    max_lines: usize,
) -> Response {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    let shaped = shape_role(&m, role, weight, text, max_width, max_lines);
    paint_shaped(ui, time, &shaped, color)
}

/// Shape multi-span `(text, bold)` rich text for `role` against
/// `ui.available_width()`, allocate its exact measured size, and paint via `PaintCtx`.
pub(crate) fn show_lb_rich(
    ui: &mut Ui,
    role: TextRole,
    spans: &[(&str, bool)],
    color: Color32,
    max_lines: usize,
) -> Response {
    let max_w = ui.available_width().max(16.0);
    show_lb_rich_width(ui, role, spans, color, max_w, max_lines)
}

/// Like [`show_lb_rich`], with an explicit `max_width`.
pub(crate) fn show_lb_rich_width(
    ui: &mut Ui,
    role: TextRole,
    spans: &[(&str, bool)],
    color: Color32,
    max_width: f32,
    max_lines: usize,
) -> Response {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    let shaped = shape_rich(&m, role, spans, max_width, max_lines);
    paint_shaped(ui, time, &shaped, color)
}

/// Measure the height of a `shape_role` text block at `max_width`.
/// Matches [`show_lb_text`] so ahead-of-time layout lands with zero Frame-1 jump.
pub(crate) fn measure_lb_text_h(
    ui: &Ui,
    role: TextRole,
    weight: Option<Weight>,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> f32 {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    shape_role(&m, role, weight, text, max_width, max_lines).height()
}

/// Measure the single-line natural width of `text` shaped with `shape_role`.
pub(crate) fn measure_lb_text_w(
    ui: &Ui,
    role: TextRole,
    weight: Option<Weight>,
    text: &str,
) -> f32 {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    shape_role(&m, role, weight, text, f32::MAX, 1).width()
}

/// Measure the single-line natural width of `text` at custom size/line-height.
pub(crate) fn measure_lb_custom_w(
    ui: &Ui,
    text: &str,
    size: f32,
    line_height: f32,
    weight: Weight,
    mono: bool,
) -> f32 {
    let time = ui.input(|i| i.time);
    let m = MeasureCtx::new(ui.ctx(), time);
    shape_custom(&m, text, size, line_height, weight, f32::MAX, 1, mono).width()
}

fn paint_shaped(ui: &mut Ui, time: f64, shaped: &ShapedText, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(shaped.size().to_vec2(), Sense::hover());
    let mut p = PaintCtx::new(ui.painter().clone(), time);
    shaped.paint_at(&mut p, rect.min, color);
    resp
}
