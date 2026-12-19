mod history_island;
mod mini_map;
mod tools_island;
mod viewport_island;

use crate::tab::svg_editor::tools::DynInputControllerTool;
use crate::tab::svg_editor::tools::pen::PenSettings;
use crate::tab::svg_editor::tools::selection::Selection;
use crate::tab::svg_editor::tools::shapes::ShapesTool;
use crate::tab::svg_editor::viewport::calc_elements_bounds;
use crate::tab::svg_editor::{InputContext, SVGEditor};
use crate::theme::icons::Icon;
use crate::theme::palette::ThemePalette;
use crate::widgets::Button;
use crate::workspace::WsPersistentStore;
use std::ops::RangeInclusive;
use std::sync::Arc;

use egui::UiBuilder;
use lb_rs::model::svg::buffer::Buffer;
use lb_rs::model::svg::diff::DiffState;
use lb_rs::model::svg::element::DynamicColor;
use viewport_island::ViewportPopover;

use super::history::History;
use super::renderer::Renderer;
use super::tools::{
    eraser::Eraser,
    pen::{Pen, PenKind},
};
use super::{CanvasSettings, ViewportSettings};
pub const MINI_MAP_WIDTH: f32 = 100.0;

const COLOR_SWATCH_BTN_RADIUS: f32 = 11.0;
const THICKNESS_BTN_WIDTH: f32 = 25.0;
pub const BRUSH_THICKNESS_STEP: f64 = 1.0;
const MIN_BRUSH_SIZE: f32 = 0.1;
const MAX_BRUSH_SIZE: f32 = 1000.0;
const SCREEN_PADDING: egui::Pos2 =
    if cfg!(target_os = "android") { egui::pos2(10.0, 10.0) } else { egui::pos2(20.0, 20.0) };

#[derive(Default)]
pub struct Toolbar {
    active_tool: Tool,
    pub pen: Pen,
    pub highlighter: Pen,
    pub eraser: Eraser,
    pub selection: Selection,
    pub shapes_tool: ShapesTool,
    previous_tool: Option<Tool>,

    pub hide_overlay: bool,
    show_tool_popover: bool,
    show_at_cursor_tool_popover: Option<Option<egui::Pos2>>,
    layout: ToolbarLayout,
    pub viewport_popover: Option<ViewportPopover>,
    renderer: Renderer,

    pub input_controller_interrupt: bool,
}

#[derive(Default)]
struct ToolbarLayout {
    tools_island: Option<egui::Rect>,
    history_island: Option<egui::Rect>,
    viewport_island: Option<egui::Rect>,
    viewport_popover: Option<egui::Rect>,
    tool_popover: Option<egui::Rect>,
    zoom_pct_btn: Option<egui::Rect>, // within the viewport popover. used to center the popover above the button
    zoom_stops_popover: Option<egui::Rect>,
    overlay_toggle: Option<egui::Rect>,
    bring_back_btn: Option<egui::Rect>,
    mini_map: Option<egui::Rect>,
}
#[derive(PartialEq, Eq, Copy, Clone, Debug, Default)]
pub enum Tool {
    #[default]
    Pen,
    Eraser,
    Selection,
    Highlighter,
    Shapes,
}

pub struct ToolContext<'a> {
    pub painter: &'a mut egui::Painter,
    pub buffer: &'a mut Buffer,
    pub history: &'a mut History,
    pub settings: &'a mut CanvasSettings,
    pub viewport_settings: &'a mut ViewportSettings,
}

impl ToolContext<'_> {
    pub fn view(&self) -> super::coordinates::CanvasView<'_> {
        super::coordinates::CanvasView::new(self.buffer, self.viewport_settings.coordinates())
    }
}

pub struct ToolbarContext<'a> {
    pub controls_rect: egui::Rect,
    pub painter: &'a mut egui::Painter,
    pub buffer: &'a mut Buffer,
    pub history: &'a mut History,
    pub settings: &'a mut CanvasSettings,
    pub viewport_settings: &'a mut ViewportSettings,
    pub cfg: &'a mut WsPersistentStore,
    pub input_ctx: &'a InputContext,
    pub read_only: bool,
}

impl Toolbar {
    pub(super) fn invalidate_document(&mut self) {
        self.renderer.request_rerender = true;
    }
}

impl ViewportSettings {
    pub fn update_working_rect(
        &mut self, settings: CanvasSettings, buffer: &Buffer, diff_state: &DiffState,
        hide_overlay: bool,
    ) {
        let is_scroll_mode = self.is_scroll_mode();
        if let Some(mut new_bounded_rect) = self.bounded_rect {
            if diff_state.is_dirty() {
                if let Some(elements_bounds) = calc_elements_bounds(buffer) {
                    if is_scroll_mode {
                        new_bounded_rect.max.y = elements_bounds.max.y
                    } else {
                        new_bounded_rect = elements_bounds;
                    }
                }
            }

            self.bounded_rect = Some(new_bounded_rect);
            let new_bounded_rect = self.document_rect_to_screen(new_bounded_rect);

            let min_x = if self.left_locked {
                new_bounded_rect.left().max(self.container_rect.left())
            } else {
                self.container_rect.left()
            };

            let min_y = if self.top_locked {
                new_bounded_rect.top().max(self.container_rect.top())
            } else {
                self.container_rect.top()
            };

            let mini_map_width = if Toolbar::should_show_mini_map(hide_overlay, &settings, self) {
                MINI_MAP_WIDTH
            } else {
                0.0
            };

            let max_x = if self.right_locked {
                new_bounded_rect
                    .right()
                    .min(self.container_rect.right() - mini_map_width)
            } else {
                self.container_rect.right()
            };

            let max_y = if self.bottom_locked {
                new_bounded_rect.bottom().min(self.container_rect.bottom())
            } else {
                self.container_rect.bottom()
            };

            self.working_rect = egui::Rect::from_min_max(
                egui::pos2(min_x, min_y),
                egui::pos2(max_x.max(min_x), max_y.max(min_y)),
            );
        } else {
            self.working_rect = self.container_rect;
        };
    }
    pub fn is_page_mode(&self) -> bool {
        self.bottom_locked && self.left_locked && self.right_locked && self.top_locked
    }

    pub fn set_page_mode(&mut self) {
        self.bottom_locked = true;
        self.left_locked = true;
        self.right_locked = true;
        self.top_locked = true;
    }

    pub fn is_timeline_mode(&self) -> bool {
        self.top_locked && self.bottom_locked && self.left_locked && !self.right_locked
    }

    pub fn set_timeline_mode(&mut self) {
        self.top_locked = true;
        self.bottom_locked = true;
        self.left_locked = true;
        self.right_locked = false;
    }

    pub fn is_scroll_mode(&self) -> bool {
        self.top_locked && self.right_locked && !self.bottom_locked && self.left_locked
    }

    pub fn set_scroll_mode(&mut self) {
        self.top_locked = true;
        self.right_locked = true;
        self.left_locked = true;
        self.bottom_locked = false;
    }

    pub fn is_infinite_mode(&self) -> bool {
        !self.top_locked && !self.right_locked && !self.bottom_locked && !self.left_locked
    }

    pub fn set_infinite_mode(&mut self) {
        self.top_locked = false;
        self.right_locked = false;
        self.left_locked = false;
        self.bottom_locked = false;
    }
}

impl Toolbar {
    pub fn active_brush_size(&self) -> Option<f32> {
        match self.active_tool {
            Tool::Pen => Some(self.pen.active_stroke_width),
            Tool::Highlighter => Some(self.highlighter.active_stroke_width),
            Tool::Eraser => Some(self.eraser.radius),
            Tool::Selection | Tool::Shapes => None,
        }
    }

    pub fn adjust_brush_size(&mut self, steps: f32, zoom: f32) {
        if !steps.is_finite() || !zoom.is_finite() || zoom <= 0.0 {
            return;
        }
        let size = match self.active_tool {
            Tool::Pen => &mut self.pen.active_stroke_width,
            Tool::Highlighter => &mut self.highlighter.active_stroke_width,
            Tool::Eraser => &mut self.eraser.radius,
            Tool::Selection | Tool::Shapes => return,
        };
        let current = if size.is_finite() {
            size.clamp(MIN_BRUSH_SIZE, MAX_BRUSH_SIZE)
        } else {
            MIN_BRUSH_SIZE
        };
        // Add rather than snap to a grid: zoom changes must not snap the
        // existing size. Calculate in f64 to keep extreme zoom values finite.
        let step = BRUSH_THICKNESS_STEP / f64::from(zoom);
        *size = (f64::from(current) + f64::from(steps) * step)
            .clamp(f64::from(MIN_BRUSH_SIZE), f64::from(MAX_BRUSH_SIZE)) as f32;
    }

    /// The pen a pen setting applies to: the highlighter's while it's active.
    pub fn active_pen(&mut self) -> &mut Pen {
        if self.active_tool == Tool::Highlighter { &mut self.highlighter } else { &mut self.pen }
    }

    pub(super) fn active_tool(&self) -> Tool {
        self.active_tool
    }

    pub(super) fn set_tool(
        &mut self, new_tool: Tool, settings: &mut CanvasSettings, cfg: &mut WsPersistentStore,
    ) {
        self.selection.cancel_opacity_preview();
        self.eraser.cancel_preview();
        if self.active_tool == new_tool && !self.tool_popover_open() {
            self.show_tool_popover = true;
            return;
        }

        self.hide_tool_popover(settings, cfg);
        if self.active_tool != new_tool {
            if new_tool == Tool::Selection {
                self.selection = Selection::default();
            }
            self.previous_tool = Some(self.active_tool);
            self.active_tool = new_tool;
        }
    }

    pub fn active_tool_mut(&mut self) -> &mut dyn DynInputControllerTool {
        match self.active_tool {
            Tool::Pen => &mut self.pen,
            Tool::Eraser => &mut self.eraser,
            Tool::Selection => &mut self.selection,
            Tool::Highlighter => &mut self.highlighter,
            Tool::Shapes => &mut self.shapes_tool,
        }
    }

    pub fn toggle_tool_between_eraser(
        &mut self, settings: &mut CanvasSettings, cfg: &mut WsPersistentStore,
    ) {
        let new_tool = if self.active_tool == Tool::Eraser {
            self.previous_tool.unwrap_or(Tool::Pen)
        } else {
            Tool::Eraser
        };

        self.set_tool(new_tool, settings, cfg);
    }

    pub fn new(elements_count: usize, settings: &CanvasSettings) -> Self {
        Toolbar {
            pen: Pen::new(settings.pen, PenKind::Pen),
            highlighter: Pen::new(PenSettings::default_highlighter(), PenKind::Highlighter),
            renderer: Renderer::new(elements_count),
            active_tool: Default::default(),
            eraser: Default::default(),
            selection: Default::default(),
            previous_tool: Default::default(),
            hide_overlay: Default::default(),
            show_tool_popover: Default::default(),
            layout: Default::default(),
            viewport_popover: Default::default(),
            show_at_cursor_tool_popover: None,
            shapes_tool: Default::default(),
            input_controller_interrupt: false,
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, tlbr_ctx: &mut ToolbarContext) -> bool {
        let mut res = false;

        self.show_tool_popovers_at_cursor(ui, tlbr_ctx);

        let target_opacity = if self.hide_overlay {
            0.0
        } else if self.input_controller_interrupt {
            0.3
        } else {
            1.0
        };
        let opacity = ui.ctx().animate_value_with_time(
            egui::Id::unique("overlay_opacity"),
            target_opacity,
            0.3,
        );

        ui.set_opacity(opacity);

        let (_, history_dirty) = self.show_history_island(ui, tlbr_ctx);
        if history_dirty {
            res = true;
        }

        ui.scope(|ui| {
            if !self.input_controller_interrupt {
                ui.set_opacity(1.0);
            }
            self.show_overlay_toggle(ui, tlbr_ctx)
        });

        if opacity == 0.0 {
            return res;
        }

        let (buffer_changed, _) = self.show_mini_map(ui, tlbr_ctx);
        if buffer_changed {
            res = true;
        }

        // shows the viewport island + popovers + bring home button
        self.show_viewport_controls(ui, tlbr_ctx);

        if tlbr_ctx.read_only {
            return res;
        }

        self.show_tools_island(ui, tlbr_ctx);
        self.show_tool_popovers(ui, tlbr_ctx);

        res
    }

    pub fn get_rects(&self) -> Vec<egui::Rect> {
        let mut islands = vec![self.layout.overlay_toggle];

        if !self.hide_overlay {
            let temp = vec![
                self.layout.history_island,
                self.layout.overlay_toggle,
                self.layout.tools_island,
                self.layout.viewport_island,
                self.layout.bring_back_btn,
                self.selection.layout.container_tooltip,
                self.selection.layout.popover,
            ];
            islands.extend(temp);

            if let Some(popover) = self.viewport_popover {
                match popover {
                    ViewportPopover::More => islands.push(self.layout.viewport_popover),
                    ViewportPopover::ZoomStops => islands.push(self.layout.zoom_stops_popover),
                };
            };
        }

        if self.tool_popover_open() {
            islands.push(self.layout.tool_popover);
        };

        islands
            .iter()
            .filter_map(|&i| i)
            .collect::<Vec<egui::Rect>>()
    }

    fn tool_popover_open(&self) -> bool {
        self.show_tool_popover || self.show_at_cursor_tool_popover.is_some()
    }

    pub(super) fn toggle_at_cursor_tool_popover(
        &mut self, settings: &mut CanvasSettings, cfg: &mut WsPersistentStore,
    ) {
        if self.tool_popover_open() {
            self.hide_tool_popover(settings, cfg);
        } else if self.active_tool != Tool::Selection {
            self.show_at_cursor_tool_popover = Some(None);
        }
    }

    fn show_overlay_toggle(
        &mut self, ui: &mut egui::Ui, tlbr_ctx: &mut ToolbarContext,
    ) -> egui::Response {
        let island_size = self
            .layout
            .overlay_toggle
            .unwrap_or(egui::Rect::from_min_size(egui::Pos2::default(), egui::vec2(10.0, 10.0)))
            .size();

        let mini_map_width = if Self::should_show_mini_map(
            self.hide_overlay,
            tlbr_ctx.settings,
            tlbr_ctx.viewport_settings,
        ) {
            MINI_MAP_WIDTH
        } else {
            0.0
        };
        let island_rect = egui::Rect {
            min: egui::pos2(
                tlbr_ctx.controls_rect.right() - SCREEN_PADDING.x - island_size.x - mini_map_width,
                tlbr_ctx.controls_rect.top() + SCREEN_PADDING.y,
            ),
            max: egui::pos2(
                tlbr_ctx.controls_rect.right() - SCREEN_PADDING.x - mini_map_width,
                tlbr_ctx.controls_rect.top() + SCREEN_PADDING.y + island_size.y,
            ),
        };
        let overlay_toggle = ui.scope_builder(UiBuilder::new().max_rect(island_rect), |ui| {
            egui::Frame::window(ui.style())
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    let icon =
                        if self.hide_overlay { Icon::FULLSCREEN_EXIT } else { Icon::FULLSCREEN };
                    let toggle_btn = Button::default().icon(&icon).show(ui);
                    if toggle_btn.clicked() || toggle_btn.drag_started() {
                        self.hide_overlay = !self.hide_overlay;
                    }
                })
        });

        self.layout.overlay_toggle = Some(overlay_toggle.response.rect);
        overlay_toggle.response
    }

    pub fn has_visible_popover(&self) -> bool {
        self.tool_popover_open() || self.viewport_popover.is_some()
    }

    pub fn close_all_popovers(
        &mut self, settings: &mut CanvasSettings, cfg: &mut WsPersistentStore,
    ) {
        self.hide_tool_popover(settings, cfg);
        self.viewport_popover = None;
    }
}

pub fn show_color_btn(
    ui: &mut egui::Ui, color: egui::Color32, active_color: egui::Color32, maybe_radius: Option<f32>,
) -> egui::Response {
    let circle_diameter = maybe_radius.unwrap_or(COLOR_SWATCH_BTN_RADIUS) * 2.0;
    let margin = 6.0;
    let (id, rect) =
        ui.allocate_space(egui::vec2(circle_diameter + margin, circle_diameter + margin));

    ui.painter()
        .circle_filled(rect.center(), circle_diameter / 2.0, color);

    if get_non_additive(&active_color).eq(&color) {
        ui.painter().circle_stroke(
            rect.center(),
            circle_diameter / 2.0 - 3.0,
            egui::Stroke { width: 1.5, color: ui.visuals().extreme_bg_color },
        );
    }
    ui.interact(rect, id, egui::Sense::click_and_drag())
}

fn get_non_additive(color: &egui::Color32) -> egui::Color32 {
    egui::Color32::from_rgb(color.r(), color.g(), color.b())
}

impl SVGEditor {
    pub fn toggle_previous_tool(&mut self) {
        self.toolbar.set_tool(
            self.toolbar.previous_tool.unwrap_or(Tool::Pen),
            &mut self.settings,
            &mut self.cfg,
        );
    }

    pub fn toggle_at_cursor_tool_popover(&mut self) {
        self.toolbar
            .toggle_at_cursor_tool_popover(&mut self.settings, &mut self.cfg);
    }

    pub fn detect_islands_interaction(&self, pointer: egui::Pos2) -> bool {
        let islands = [
            self.toolbar.layout.history_island,
            self.toolbar.layout.overlay_toggle,
            self.toolbar.layout.tool_popover,
            self.toolbar.layout.tools_island,
            self.toolbar.layout.zoom_pct_btn,
            self.toolbar.layout.zoom_stops_popover,
            self.toolbar.layout.viewport_island,
            self.toolbar.layout.viewport_popover,
            self.toolbar.layout.mini_map,
        ];
        for island in islands.iter() {
            if island.unwrap_or(egui::Rect::ZERO).contains(pointer) {
                return true;
            }
        }

        false
    }
}

pub fn show_section_header(ui: &mut egui::Ui, label: &str) {
    ui.label(
        egui::RichText::new(label.to_uppercase())
            .font(egui::FontId::new(12.0, egui::FontFamily::Name(Arc::from("Bold"))))
            .color(egui::Color32::GRAY),
    );
}

pub fn show_opacity_slider(
    ui: &mut egui::Ui, active_opacity: &mut f32, active_color: &DynamicColor,
) -> egui::Response {
    ui.horizontal(|ui| {
        let slider_color =
            ThemePalette::resolve_dynamic_color(*active_color, ui.visuals().dark_mode)
                .linear_multiply(*active_opacity);
        ui.visuals_mut().widgets.inactive.bg_fill = slider_color;
        ui.visuals_mut().widgets.inactive.fg_stroke =
            egui::Stroke { width: 1.0, color: slider_color };
        ui.visuals_mut().widgets.hovered.bg_fill = slider_color;
        ui.visuals_mut().widgets.hovered.fg_stroke =
            egui::Stroke { width: 2.0, color: slider_color };
        ui.visuals_mut().widgets.active.bg_fill = slider_color;
        ui.visuals_mut().widgets.active.fg_stroke =
            egui::Stroke { width: 2.5, color: slider_color };
        ui.spacing_mut().slider_width = ui.available_width();
        ui.spacing_mut().slider_rail_height = 2.0;
        ui.add(egui::Slider::new(active_opacity, 0.01..=1.0).show_value(false))
    })
    .inner
}

pub fn show_thickness_slider(
    ui: &mut egui::Ui, value: &mut f32, value_range: RangeInclusive<f32>, step_size: f64,
) -> egui::Response {
    let width = ui.available_width();
    let mut slider_res = ui.add(
        egui::Slider::new(value, value_range.clone())
            // Preserve shortcut-selected sizes outside the slider's range until edited.
            .clamping(egui::SliderClamping::Edits)
            .show_value(false)
            .step_by(step_size)
            .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.5 }),
    );
    let slider_rect = slider_res.rect;

    let middle_range = value_range.start() + (value_range.end() - value_range.start()).abs() / 2.0;
    let ticks = [value_range.start(), &middle_range, value_range.end()];

    for (i, t) in ticks.iter().enumerate() {
        let margin = egui::vec2(2.0, 10.0);
        let end_y = slider_rect.top() - margin.y + (i as f32 * 3.0 + 1.0);

        let total_spacing = width - (THICKNESS_BTN_WIDTH * ticks.len() as f32);
        let spacing_between = total_spacing / (ticks.len() as f32 + 1.0);

        let rect_start_x = slider_rect.left()
            + spacing_between
            + i as f32 * (THICKNESS_BTN_WIDTH + spacing_between);

        let rect = match i {
            0 => egui::Rect {
                min: egui::pos2(slider_rect.left() + margin.x, slider_rect.top() - margin.y),
                max: egui::pos2(slider_rect.left() + margin.x + THICKNESS_BTN_WIDTH, end_y),
            },
            1 => egui::Rect {
                min: egui::pos2(rect_start_x, slider_rect.top() - margin.y),
                max: egui::pos2(rect_start_x + THICKNESS_BTN_WIDTH, end_y),
            },
            2 => egui::Rect {
                min: egui::pos2(
                    slider_rect.right() - margin.x - THICKNESS_BTN_WIDTH,
                    slider_rect.top() - margin.y,
                ),
                max: egui::pos2(slider_rect.right() - margin.x, end_y),
            },
            _ => break,
        };

        let response = ui.allocate_rect(rect.expand2(egui::vec2(0.0, 5.0)), egui::Sense::click());

        if t.eq(&value) {
            ui.painter().rect_filled(
                rect.expand(5.0),
                egui::CornerRadius::same(8),
                egui::Color32::GRAY.linear_multiply(0.1),
            );
        }

        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(2),
            ui.visuals().text_color().linear_multiply(0.8),
        );

        if response.clicked() {
            *value = **t;
        }
        slider_res = slider_res.union(response);
    }
    ui.advance_cursor_after_rect(slider_rect);
    slider_res
}
