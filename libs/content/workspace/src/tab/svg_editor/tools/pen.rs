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
use crate::tab::svg_editor::toolbar::ToolContext;
use crate::tab::svg_editor::tools::bezier_fitter::BezierFitter;
use crate::tab::svg_editor::tools::{CanvasPointer, InputControllerTool};
use crate::theme::palette::ThemePalette;

pub const DEFAULT_PEN_STROKE_WIDTH: f32 = 1.0;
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

pub struct Pen {
    kind: PenKind,
    pub active_color: DynamicColor,
    pub colors_history: [DynamicColor; 2],
    pub active_stroke_width: f32,
    pub active_opacity: f32,
    pub pressure_alpha: f32,
    pub sample_error: f32,
    pub has_inf_thick: bool,
    pub(crate) show_advanced_settings: bool,
    path_builder: BezierFitter,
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
        if self.path_builder.has_prediction {
            self.clear_predicted_points(pen_ctx);
        }

        match event {
            PathEvent::Draw(payload) => {
                let pointer = CanvasPointer::new(payload, pen_ctx.viewport_settings.coordinates());
                self.draw(pen_ctx, pointer)
            }
            PathEvent::End(payload) => {
                let pointer = CanvasPointer::new(payload, pen_ctx.viewport_settings.coordinates());
                self.end(pen_ctx, pointer)
            }
            PathEvent::CancelStroke => self.cancel_path(pen_ctx),
            PathEvent::PredictedDraw(payload) => {
                let pointer = CanvasPointer::new(payload, pen_ctx.viewport_settings.coordinates());
                self.predict_draw(pen_ctx, pointer)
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
            active_opacity: settings.opacity,
            has_inf_thick: settings.has_inf_thick,
            pressure_alpha: settings.pressure_alpha,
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
            self.path_builder.push(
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

    fn end(&mut self, pen_ctx: &mut ToolContext<'_>, payload: CanvasPointer) {
        let document_pos = payload.document_pos.into_inner();
        if let Some(EditableElement::Path(path)) = pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.diff_state.data_changed = true;
            // Android can report zero force on lift at the last contact point.
            // Keep its contact pressure, but allow a new endpoint to taper to zero.
            let pressure = payload
                .force
                .filter(|force| *force != 0.0 || !self.path_builder.ends_at(document_pos))
                .map(|force| (force * 2.0 - 1.0) * self.pressure_alpha);
            self.path_builder.finish(
                document_pos,
                pressure,
                &mut path.data,
                pen_ctx
                    .buffer
                    .weak_path_pressures
                    .entry(self.current_id)
                    .or_default(),
            );

            self.path_builder.clear();
            // Neutral pressure needs no sidecar in the saved SVG.
            if pen_ctx
                .buffer
                .weak_path_pressures
                .get(&self.current_id)
                .is_some_and(|forces| forces.iter().all(|force| *force == 0.0))
            {
                pen_ctx.buffer.weak_path_pressures.remove(&self.current_id);
            }

            let path = &mut path.data;
            if path.is_empty() {
                return;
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

    fn predict_draw(&mut self, pen_ctx: &mut ToolContext<'_>, payload: CanvasPointer) {
        if let Some(EditableElement::Path(path)) = pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.diff_state.data_changed = true;
            self.path_builder.predict(
                payload.document_pos.into_inner(),
                &mut path.data,
                pen_ctx
                    .buffer
                    .weak_path_pressures
                    .entry(self.current_id)
                    .or_default(),
            );
        }
    }

    fn clear_predicted_points(&mut self, pen_ctx: &mut ToolContext<'_>) {
        if let Some(EditableElement::Path(path)) = pen_ctx.buffer.elements.get_mut(&self.current_id)
        {
            path.diff_state.data_changed = true;
            self.path_builder.clear_prediction(
                &mut path.data,
                pen_ctx
                    .buffer
                    .weak_path_pressures
                    .entry(self.current_id)
                    .or_default(),
            );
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
        let restored: PenSettings = serde_json::from_value(value).unwrap();
        assert_eq!(restored.width, 4.0);
        assert_eq!(restored.pressure_alpha, 0.6);
        assert_eq!(restored.sample_error, DEFAULT_SAMPLE_ERROR);
    }

    #[test]
    fn pen_settings_round_trip_sample_error_and_pressure() {
        let mut settings = PenSettings::default_pen();
        settings.sample_error = 1.25;
        settings.pressure_alpha = 0.8;
        let restored: PenSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored, settings);
        let pen = Pen::new(restored, PenKind::Pen);
        assert_eq!(pen.sample_error, 1.25);
        assert_eq!(pen.pressure_alpha, 0.8);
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
