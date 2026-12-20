use crate::tab::input_controller::{InputControllerEvent, ToolPayload};
use crate::tab::svg_editor::CanvasAction;
use bezier_rs::Subpath;
use lb_rs::Uuid;
use lb_rs::model::svg::buffer::{get_dyn_color, get_highlighter_colors, get_pen_colors};
use lb_rs::model::svg::diff::DiffState;
use lb_rs::model::svg::element::{Color, DynamicColor, EditableElement, Path, Stroke};
use resvg::usvg::Transform;
use serde::{Deserialize, Serialize};

use crate::tab::svg_editor::InsertElement;
use crate::tab::svg_editor::coordinates::{CanvasCoordinates, DocumentLength, ScreenLength};
use crate::tab::svg_editor::history::History;
use crate::tab::svg_editor::ink;
use crate::tab::svg_editor::toolbar::ToolContext;
use crate::tab::svg_editor::tools::bezier_fitter::BezierFitter;
use crate::tab::svg_editor::tools::{CanvasPointer, InputControllerTool};
use crate::theme::palette::ThemePalette;

pub const DEFAULT_PEN_STROKE_WIDTH: f32 = 1.0;
const DEFAULT_PRESSURE_THRESHOLD: f32 = 0.08;

fn default_pressure_threshold() -> f32 {
    DEFAULT_PRESSURE_THRESHOLD
}

pub const DEFAULT_SAMPLE_ERROR: f32 = 0.75;
pub const MIN_SAMPLE_ERROR: f32 = 0.05;
pub const MAX_SAMPLE_ERROR: f32 = 3.0;

fn default_sample_error() -> f32 {
    DEFAULT_SAMPLE_ERROR
}
pub const DEFAULT_HIGHLIGHTER_STROKE_WIDTH: f32 = 15.0;

#[derive(Default)]
pub enum PenKind {
    #[default]
    Pen,
    Highlighter,
}

enum PendingFit {
    Real,
    Predicted(egui::Pos2),
}

pub struct Pen {
    kind: PenKind,
    pub active_color: DynamicColor,
    pub colors_history: [DynamicColor; 2],
    pub active_stroke_width: f32,
    pub active_opacity: f32,
    pub pressure_alpha: f32,
    pub pressure_threshold: f32,
    pub sample_error: f32,
    pub has_inf_thick: bool,
    pub(crate) show_advanced_settings: bool,
    path_builder: BezierFitter,
    pending_fit: Option<PendingFit>,
    endpoints: EndpointFilter,
    pub current_id: Uuid, // todo: this should be at a higher component state, maybe in buffer
}

impl Default for Pen {
    fn default() -> Self {
        Self::new(PenSettings::default_pen(), PenKind::default())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PenSettings {
    pub color: egui::Color32,
    pub width: f32,
    pub opacity: f32,
    pub pressure_alpha: f32,
    #[serde(default = "default_pressure_threshold")]
    pub pressure_threshold: f32,
    #[serde(default = "default_sample_error")]
    pub sample_error: f32,
    pub has_inf_thick: bool,
}

impl Default for PenSettings {
    fn default() -> Self {
        PenSettings::default_pen()
    }
}

impl PenSettings {
    pub fn default_pen() -> Self {
        let color = get_pen_colors()[0].dark;

        Self {
            color: egui::Color32::from_rgb(color.red, color.green, color.blue),
            width: DEFAULT_PEN_STROKE_WIDTH,
            opacity: 1.0,
            pressure_alpha: if cfg!(target_os = "ios") || cfg!(target_os = "android") {
                0.5
            } else {
                0.0
            },
            pressure_threshold: DEFAULT_PRESSURE_THRESHOLD,
            sample_error: DEFAULT_SAMPLE_ERROR,
            has_inf_thick: false,
        }
    }
    pub fn default_highlighter() -> Self {
        let color = get_highlighter_colors()[0].dark;

        Self {
            color: egui::Color32::from_rgb(color.red, color.green, color.blue),
            width: DEFAULT_HIGHLIGHTER_STROKE_WIDTH,
            opacity: 0.1,
            pressure_alpha: 0.0,
            pressure_threshold: 0.0,
            sample_error: DEFAULT_SAMPLE_ERROR,
            has_inf_thick: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathEvent {
    Draw(ToolPayload),
    PredictedDraw(ToolPayload),
    End(ToolPayload),
    CancelStroke,
}

/// Hold only the uncertain beginning or end. Samples returned by this
/// filter are final for fitting, so trimming never touches committed curves.
#[derive(Default)]
struct EndpointFilter {
    pending: Vec<CanvasPointer>,
    last: Option<egui::Pos2>,
    distance: f32,
    sustained_light: bool,
}

impl EndpointFilter {
    /// Returns any recovered samples in order, then the current sample if accepted.
    fn push(
        &mut self, point: CanvasPointer, threshold: f32, ending: bool,
    ) -> (Vec<CanvasPointer>, Option<CanvasPointer>) {
        const MAX_DISTANCE: f32 = 4.0;
        const MAX_PENDING: usize = 32;
        let starting = self.last.is_none();
        let pos = point.screen_pos.into_inner();
        let previous = self
            .pending
            .last()
            .map(|p| p.screen_pos.into_inner())
            .or(self.last);
        if let Some(prev) = previous {
            self.distance += prev.distance(pos);
        } else if ending {
            return (vec![], None);
        }

        // Enter a possible release below half threshold. Once holding samples,
        // wait for the full threshold before treating them as part of the stroke.
        let limit = if starting || !self.pending.is_empty() { threshold } else { threshold * 0.5 };
        let low = threshold > 0.0 && point.force.is_some_and(|f| f < limit);
        let in_window = self.distance <= MAX_DISTANCE && self.pending.len() < MAX_PENDING;
        if !low {
            self.sustained_light = false;
            if starting && in_window && point.force.is_some() {
                self.pending.clear();
            }
        } else if !in_window {
            // Keep long, deliberately light strokes responsive.
            self.sustained_light = true;
        } else if !self.sustained_light {
            if !ending {
                self.pending.push(point);
                return (vec![], None);
            }
            // Preserve the contact samples of a light tap or short mark.
            // Otherwise finish at the last accepted point, ignoring lift drift.
            let replay = if starting { std::mem::take(&mut self.pending) } else { vec![] };
            return (replay, None);
        }
        self.last = Some(pos);
        self.distance = 0.0;
        (std::mem::take(&mut self.pending), Some(point))
    }
}

impl InputControllerTool for Pen {
    type ToolEvent = PathEvent;

    fn controller_event_to_tool_event(
        &self, controller_event: InputControllerEvent<CanvasAction>,
    ) -> Option<CanvasAction> {
        match controller_event {
            InputControllerEvent::ToolStart(tool_payload) => Some(PathEvent::Draw(tool_payload)),
            InputControllerEvent::ToolRun(tool_payload) => Some(PathEvent::Draw(tool_payload)),
            InputControllerEvent::ToolEnd(tool_payload) => Some(PathEvent::End(tool_payload)),
            InputControllerEvent::ToolCancel
            | InputControllerEvent::ViewportChangeWithToolCancel => Some(PathEvent::CancelStroke),
            InputControllerEvent::ToolHover(_) => None,
            InputControllerEvent::ViewportChange(_) => None,
            InputControllerEvent::Gesture(_) | InputControllerEvent::Action(_) => None,
            InputControllerEvent::ToolPredictedRun(pos2, force) => {
                Some(PathEvent::PredictedDraw(ToolPayload { pos: pos2, force, id: None }))
            }
        }
        .map(|event| match self.kind {
            PenKind::Pen => CanvasAction::Pen(event),
            PenKind::Highlighter => CanvasAction::Highlighter(event),
        })
    }

    fn handle_tool_event(&mut self, _: &mut egui::Ui, event: PathEvent, pen_ctx: &mut ToolContext) {
        // A real update replaces any preview, even when the endpoint filter
        // holds the entire update. Only the last prediction can be visible.
        self.pending_fit = Some(PendingFit::Real);
        match event {
            PathEvent::Draw(payload) | PathEvent::End(payload) => {
                let ending = matches!(event, PathEvent::End(_));
                let pointer = CanvasPointer::new(payload, pen_ctx.viewport_settings.coordinates());
                let (replay, accepted) =
                    self.endpoints
                        .push(pointer, self.pressure_threshold, ending);
                for point in replay {
                    self.draw(pen_ctx, point);
                }
                if let Some(mut point) = accepted {
                    // Some platforms report zero on lift at the last contact point.
                    if ending
                        && point.force == Some(0.0)
                        && self.path_builder.ends_at(point.document_pos.into_inner())
                    {
                        point.force = None;
                    }
                    self.draw(pen_ctx, point);
                }
                if ending {
                    self.endpoints = EndpointFilter::default();
                    self.flush(pen_ctx);
                    self.end(pen_ctx);
                }
            }
            PathEvent::CancelStroke => {
                self.endpoints = EndpointFilter::default();
                self.pending_fit = None;
                self.cancel_path(pen_ctx);
            }
            PathEvent::PredictedDraw(payload) => {
                if self.endpoints.pending.is_empty()
                    && !payload
                        .force
                        .is_some_and(|f| f < self.pressure_threshold * 0.5)
                {
                    let pointer =
                        CanvasPointer::new(payload, pen_ctx.viewport_settings.coordinates());
                    self.pending_fit =
                        Some(PendingFit::Predicted(pointer.document_pos.into_inner()));
                }
            }
        }
    }

    fn show_hover_point(
        &self, ui: &mut egui::Ui, pointer: CanvasPointer, pen_ctx: &mut ToolContext<'_>,
    ) {
        let is_current_path_empty = if let Some(EditableElement::Path(path)) =
            pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.data.is_empty()
        } else {
            true
        };

        if is_current_path_empty {
            let radius = self.screen_radius(pen_ctx.viewport_settings.coordinates(), 0.25);

            pen_ctx.painter.circle_filled(
                pointer.screen_pos.into_inner(),
                radius.into_inner(),
                ThemePalette::resolve_dynamic_color(self.active_color, ui.visuals().dark_mode)
                    .linear_multiply(self.active_opacity),
            );
        }
    }

    fn show_tool_ui(&mut self, _: &mut egui::Ui, _: &mut ToolContext) {}
}

impl Pen {
    /// Radius in screen points for a pressure sample in the range 0..=1.
    pub fn screen_radius(&self, coordinates: CanvasCoordinates, force: f32) -> ScreenLength {
        let radius = self.active_stroke_width / 2.0;
        let radius = if self.has_inf_thick {
            ScreenLength(radius)
        } else {
            coordinates.screen_length(DocumentLength(radius))
        };
        ScreenLength(radius.into_inner() * (1.0 + self.pressure_alpha * (2.0 * force - 1.0)))
    }

    pub fn change_color(&mut self, new_color: DynamicColor) {
        if new_color == self.active_color {
            return;
        }

        self.colors_history[1] = self.colors_history[0];
        self.colors_history[0] = self.active_color;
        self.active_color = new_color;
    }

    pub fn new(settings: PenSettings, kind: PenKind) -> Self {
        let active_color = get_dyn_color(Color {
            red: settings.color.r(),
            green: settings.color.g(),
            blue: settings.color.b(),
        });

        let pen_colors = get_pen_colors();

        Pen {
            kind,
            active_color,
            active_stroke_width: settings.width,
            current_id: Uuid::new_v4(),
            path_builder: BezierFitter::default(),
            pending_fit: None,
            endpoints: EndpointFilter::default(),
            active_opacity: settings.opacity,
            has_inf_thick: settings.has_inf_thick,
            pressure_alpha: settings.pressure_alpha,
            pressure_threshold: if settings.pressure_threshold.is_finite() {
                settings.pressure_threshold.clamp(0.0, 1.0)
            } else {
                DEFAULT_PRESSURE_THRESHOLD
            },
            sample_error: if settings.sample_error.is_finite() {
                settings
                    .sample_error
                    .clamp(MIN_SAMPLE_ERROR, MAX_SAMPLE_ERROR)
            } else {
                DEFAULT_SAMPLE_ERROR
            },
            show_advanced_settings: false,
            colors_history: [pen_colors[1], pen_colors[2]],
        }
    }

    fn cancel_path(&mut self, pen_ctx: &mut ToolContext<'_>) {
        self.path_builder.clear();
        pen_ctx.buffer.weak_path_pressures.remove(&self.current_id);
        if let Some(EditableElement::Path(path)) = pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.diff_state.data_changed = true;
            path.data = Subpath::new(vec![], false);
        }
    }

    fn draw(&mut self, pen_ctx: &mut ToolContext<'_>, payload: CanvasPointer) {
        let mut path_stroke = Stroke {
            color: self.active_color,
            opacity: self.active_opacity,
            width: self.active_stroke_width,
        };

        if self.has_inf_thick {
            path_stroke.width = pen_ctx
                .viewport_settings
                .coordinates()
                .document_length(ScreenLength(path_stroke.width))
                .into_inner();
        };

        let document_pos = payload.document_pos.into_inner();
        let coordinates = pen_ctx.viewport_settings.coordinates();
        self.path_builder.tolerance = coordinates
            .document_length(ScreenLength(self.sample_error))
            .into_inner() as f64;
        self.path_builder.units_per_screen_point =
            coordinates.document_length(ScreenLength(1.0)).into_inner() as f64;

        if !pen_ctx.buffer.elements.contains_key(&self.current_id) {
            pen_ctx.buffer.insert(
                self.current_id,
                EditableElement::Path(Path {
                    data: Subpath::new(vec![], false),
                    visible: true,
                    fill: None,
                    stroke: Some(path_stroke),
                    transform: Transform::identity(),
                    diff_state: DiffState::default(),
                    deleted: false,
                }),
            );
        }
        if let Some(EditableElement::Path(path)) = pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.diff_state.data_changed = true;
            path.stroke = Some(path_stroke);
            let pressure = payload
                .force
                .map(|force| (force * 2.0 - 1.0) * self.pressure_alpha);
            self.path_builder.append(
                document_pos,
                pressure,
                &mut path.data,
                pen_ctx
                    .buffer
                    .weak_path_pressures
                    .entry(self.current_id)
                    .or_default(),
            );
        }
    }

    fn end(&mut self, pen_ctx: &mut ToolContext<'_>) {
        if let Some(EditableElement::Path(path)) = pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.diff_state.data_changed = true;
            self.path_builder.clear();
            let forces = pen_ctx
                .buffer
                .weak_path_pressures
                .remove(&self.current_id)
                .unwrap_or_default();
            if path.data.is_empty() {
                return;
            }

            if forces.iter().any(|&force| force != 0.0) {
                let tolerance = 0.1 * self.path_builder.units_per_screen_point;
                if let Some((data, fill)) = ink::outline(path, &forces, tolerance) {
                    path.data = data;
                    path.fill = Some(fill);
                    path.stroke = None;
                } else if forces.iter().all(|&force| force <= -1.0) {
                    // A fully tapered stroke has no painted area.
                    pen_ctx.buffer.hard_remove(self.current_id);
                    return;
                } else {
                    // Preserve the original stroke if the polygon grid collapsed it.
                    pen_ctx
                        .buffer
                        .weak_path_pressures
                        .insert(self.current_id, forces);
                }
            }

            self.save_path_to_history(pen_ctx.history);
        }
    }

    fn save_path_to_history(&mut self, history: &mut History) {
        history.save(crate::tab::svg_editor::Event::Insert(vec![InsertElement {
            id: self.current_id,
        }]));

        self.current_id = Uuid::new_v4();
    }

    /// Materialize the tail once, just before a command can read it or
    /// the frame is painted. Predictions never enter the real fitter.
    pub(in crate::tab::svg_editor) fn flush(&mut self, ctx: &mut ToolContext) {
        let Some(fit) = self.pending_fit.take() else { return };
        let Some(EditableElement::Path(path)) = ctx.buffer.elements.get_mut(&self.current_id)
        else {
            return;
        };
        if !self.path_builder.has_samples() {
            return;
        }
        path.diff_state.data_changed = true;
        let pressures = ctx
            .buffer
            .weak_path_pressures
            .entry(self.current_id)
            .or_default();
        match fit {
            PendingFit::Real => self.path_builder.render(&mut path.data, pressures),
            PendingFit::Predicted(point) => {
                self.path_builder.predict(point, &mut path.data, pressures)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_pen_settings_keep_their_values_and_default_to_relaxed_fitting() {
        let mut settings = PenSettings::default_pen();
        settings.width = 4.0;
        settings.pressure_alpha = 0.6;
        let mut value = serde_json::to_value(settings).unwrap();
        value.as_object_mut().unwrap().remove("sample_error");
        value.as_object_mut().unwrap().remove("pressure_threshold");
        let restored: PenSettings = serde_json::from_value(value).unwrap();
        assert_eq!(restored.width, 4.0);
        assert_eq!(restored.pressure_alpha, 0.6);
        assert_eq!(restored.sample_error, DEFAULT_SAMPLE_ERROR);
        assert_eq!(restored.pressure_threshold, 0.08);
    }

    #[test]
    fn pen_settings_round_trip_sample_error_and_pressure() {
        let mut settings = PenSettings::default_pen();
        settings.sample_error = 1.25;
        settings.pressure_alpha = 0.8;
        settings.pressure_threshold = 0.12;
        let restored: PenSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored, settings);
        let pen = Pen::new(restored, PenKind::Pen);
        assert_eq!(pen.sample_error, 1.25);
        assert_eq!(pen.pressure_alpha, 0.8);
        assert_eq!(pen.pressure_threshold, 0.12);
        assert!(!pen.show_advanced_settings);
    }

    #[test]
    fn invalid_saved_error_values_cannot_break_the_fitter() {
        for (value, expected) in
            [(f32::NAN, DEFAULT_SAMPLE_ERROR), (-2.0, MIN_SAMPLE_ERROR), (10.0, MAX_SAMPLE_ERROR)]
        {
            let mut settings = PenSettings::default_pen();
            settings.sample_error = value;
            assert_eq!(Pen::new(settings, PenKind::Pen).sample_error, expected);
        }
    }
}
