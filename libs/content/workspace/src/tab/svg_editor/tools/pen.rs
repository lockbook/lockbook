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
use crate::tab::svg_editor::tools::path_builder::PathBuilder;
use crate::tab::svg_editor::tools::{CanvasPointer, InputControllerTool};
use crate::theme::palette::ThemePalette;

pub const DEFAULT_PEN_STROKE_WIDTH: f32 = 1.0;
pub const DEFAULT_HIGHLIGHTER_STROKE_WIDTH: f32 = 15.0;

#[derive(Default)]
pub enum PenKind {
    #[default]
    Pen,
    Highlighter,
}

#[derive(Default)]
pub struct Pen {
    kind: PenKind,
    pub active_color: DynamicColor,
    pub colors_history: [DynamicColor; 2],
    pub active_stroke_width: f32,
    pub active_opacity: f32,
    pub pressure_alpha: f32,
    pub has_inf_thick: bool,
    path_builder: PathBuilder,
    pub current_id: Uuid, // todo: this should be at a higher component state, maybe in buffer
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PenSettings {
    pub color: egui::Color32,
    pub width: f32,
    pub opacity: f32,
    pub pressure_alpha: f32,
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
            path_builder: PathBuilder::new(),
            active_opacity: settings.opacity,
            has_inf_thick: settings.has_inf_thick,
            pressure_alpha: settings.pressure_alpha,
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
        self.path_builder.tolerance = pen_ctx
            .viewport_settings
            .coordinates()
            .document_length(ScreenLength(0.75))
            .into_inner() as f64;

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
            // Release coordinates are real samples too; missing pressure holds
            // the last value rather than inventing a zero-pressure endpoint.
            let pressure = payload
                .force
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
