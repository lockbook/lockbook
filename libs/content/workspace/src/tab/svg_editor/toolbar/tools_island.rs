use bezier_rs::{Cap, Subpath};
use egui::{InnerResponse, Response, RichText, UiBuilder};
use egui_animation::{animate_eased, easing};
use glam::DVec2;
use lb_rs::model::svg::buffer::{get_highlighter_colors, get_pen_colors};
use lb_rs::model::svg::element::{DynamicColor, ManipulatorGroupId};
use lyon::tessellation::{BuffersBuilder, FillOptions, FillTessellator, VertexBuffers};

use crate::tab::ExtendedInput as _;
use crate::tab::svg_editor::CanvasAction;
use crate::tab::svg_editor::renderer::VertexConstructor;
use crate::tab::svg_editor::toolbar::{show_color_btn, show_opacity_slider, show_thickness_slider};
use crate::tab::svg_editor::tools::eraser::DEFAULT_ERASER_RADIUS;
use crate::tab::svg_editor::tools::pen::{
    DEFAULT_HIGHLIGHTER_STROKE_WIDTH, DEFAULT_PEN_STROKE_WIDTH, MAX_SAMPLE_ERROR, MIN_SAMPLE_ERROR,
    Pen, PenSettings,
};
use crate::tab::svg_editor::tools::shapes::ShapeType;
use crate::tab::svg_editor::util::{bb_to_rect, devc_to_point};
use crate::tab::svg_editor::viewport::get_rect_identity_transform;
use crate::tab::svg_editor::{CanvasSettings, Tool};
use crate::theme::icons::Icon;
use crate::theme::palette::ThemePalette;
use crate::widgets::{Button, switch};
use crate::workspace::WsPersistentStore;

use super::{BRUSH_THICKNESS_STEP, SCREEN_PADDING, Toolbar, ToolbarContext};

impl Toolbar {
    pub(super) fn show_tools_island(
        &mut self, ui: &mut egui::Ui, tlbr_ctx: &mut ToolbarContext,
    ) -> InnerResponse<InnerResponse<InnerResponse<()>>> {
        let controls_rect = tlbr_ctx.controls_rect;
        // Let Area measure invisibly before anchoring its first visible frame.
        // A previous-frame height places new or resized tools below the anchor.
        let style = ui.style().clone();
        let opacity = ui.opacity();
        let clip_rect = ui.clip_rect();
        let id = ui
            .scope_id()
            .with("canvas_tools_island")
            .with(self.active_tool as u8);
        let res = egui::Area::new(id)
            .order(egui::Order::Middle)
            .movable(false)
            .constrain(false)
            .fade_in(false)
            .enabled(ui.is_enabled())
            .default_size(egui::Vec2::ZERO)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(egui::pos2(
                controls_rect.center().x,
                controls_rect.bottom() - SCREEN_PADDING.y,
            ))
            .sizing_pass(self.layout.tools_island.is_none())
            .show(ui.ctx(), |ui| {
                ui.set_style(style);
                ui.set_opacity(opacity);
                ui.set_clip_rect(clip_rect);
                egui::Frame::window(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let tool_icon_size = 20.0;

                        let selection_btn = Button::default()
                            .icon(&Icon::HAND.size(tool_icon_size))
                            .show(ui);
                        if selection_btn.clicked() || selection_btn.drag_started() {
                            self.set_tool(Tool::Selection, tlbr_ctx.settings, tlbr_ctx.cfg);
                        }

                        let pen_btn = Button::default()
                            .icon(&Icon::BRUSH.size(tool_icon_size))
                            .show(ui);
                        if pen_btn.clicked() || pen_btn.drag_started() {
                            self.set_tool(Tool::Pen, tlbr_ctx.settings, tlbr_ctx.cfg);
                        }

                        let highlighter_btn = Button::default()
                            .icon(&Icon::PENCIL.size(tool_icon_size))
                            .show(ui);
                        if highlighter_btn.clicked() || highlighter_btn.drag_started() {
                            self.set_tool(Tool::Highlighter, tlbr_ctx.settings, tlbr_ctx.cfg);
                        }

                        let eraser_btn = Button::default()
                            .icon(&Icon::ERASER.size(tool_icon_size))
                            .show(ui);
                        if eraser_btn.clicked() || eraser_btn.drag_started() {
                            self.set_tool(Tool::Eraser, tlbr_ctx.settings, tlbr_ctx.cfg);
                        }

                        let shapes_btn = Button::default()
                            .icon(&Icon::SHAPES.size(tool_icon_size))
                            .show(ui);
                        if shapes_btn.clicked() || shapes_btn.drag_started() {
                            self.set_tool(Tool::Shapes, tlbr_ctx.settings, tlbr_ctx.cfg);
                        }

                        let active_rect = match self.active_tool {
                            Tool::Pen => pen_btn.rect,
                            Tool::Eraser => eraser_btn.rect,
                            Tool::Selection => selection_btn.rect,
                            Tool::Highlighter => highlighter_btn.rect,
                            Tool::Shapes => shapes_btn.rect,
                        };

                        let min_x = animate_eased(
                            ui.ctx(),
                            egui::Id::unique("min"),
                            active_rect.left() + 3.0,
                            0.5,
                            easing::cubic_in_out,
                        );

                        let max_x = animate_eased(
                            ui.ctx(),
                            egui::Id::unique("max"),
                            active_rect.right() - 3.0,
                            0.5,
                            easing::cubic_in_out,
                        );
                        ui.style_mut().animation_time = 2.0;

                        let color = if self.active_tool == Tool::Pen {
                            ThemePalette::resolve_dynamic_color(
                                self.pen.active_color,
                                ui.visuals().dark_mode,
                            )
                            .linear_multiply(self.pen.active_opacity)
                        } else if self.active_tool == Tool::Highlighter {
                            ThemePalette::resolve_dynamic_color(
                                self.highlighter.active_color,
                                ui.visuals().dark_mode,
                            )
                            .linear_multiply(self.highlighter.active_opacity)
                        } else {
                            ui.visuals().text_color().linear_multiply(0.2)
                        };

                        ui.painter().line_segment(
                            [
                                egui::pos2(min_x, active_rect.bottom() + 6.0),
                                egui::pos2(max_x, active_rect.bottom() + 6.0),
                            ],
                            egui::Stroke { width: 3.0, color },
                        );

                        ui.add(
                            egui::Separator::default()
                                .shrink(ui.available_height() * 0.3)
                                .spacing(20.),
                        );

                        self.show_tool_quick_controls(ui);
                    })
                })
            });
        self.layout.tools_island = Some(res.response.rect);
        res
    }

    fn show_tool_quick_controls(&mut self, ui: &mut egui::Ui) {
        match self.active_tool {
            Tool::Pen => {
                for color in self.pen.colors_history {
                    let res = show_color_btn(
                        ui,
                        ThemePalette::resolve_dynamic_color(color, ui.visuals().dark_mode),
                        ThemePalette::resolve_dynamic_color(
                            self.pen.active_color,
                            ui.visuals().dark_mode,
                        ),
                        Some(8.0),
                    );
                    if res.clicked() || res.drag_started() {
                        self.pen.change_color(color);
                    }
                }
            }
            _ => {
                let dims = egui::vec2(44.0, 0.0);
                ui.painter().line_segment(
                    [ui.cursor().left_center(), ui.cursor().left_center() + dims],
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
                ui.add_space(44.0);
            }
        }
    }

    pub fn show_tool_popovers_at_cursor(
        &mut self, ui: &mut egui::Ui, tlbr_ctx: &mut ToolbarContext,
    ) -> Option<Response> {
        if self.show_at_cursor_tool_popover.is_none() || self.active_tool == Tool::Selection {
            return None;
        }

        if let Some(maybe_pos) = self.show_at_cursor_tool_popover {
            if maybe_pos.is_none() {
                self.show_at_cursor_tool_popover = Some(Some(
                    ui.input(|r| r.pointer.hover_pos()).unwrap_or(
                        tlbr_ctx
                            .input_ctx
                            .last_touch
                            .unwrap_or(tlbr_ctx.viewport_settings.container_rect.center()),
                    ),
                ))
            }
        }
        let sizing_pass = self.layout.tool_popover.is_none();

        let mut cursor_pos = self.show_at_cursor_tool_popover.unwrap().unwrap();

        let tool_popovers_size = self.layout.tool_popover.unwrap_or(egui::Rect::ZERO).size();
        let screen_bounds = SCREEN_PADDING.y
            + self
                .layout
                .tools_island
                .unwrap_or(egui::Rect::ZERO)
                .height();

        cursor_pos.x = (cursor_pos.x - tool_popovers_size.x)
            .max(tlbr_ctx.controls_rect.left() + SCREEN_PADDING.x)
            .min(
                (tlbr_ctx.controls_rect.right() - tool_popovers_size.x - SCREEN_PADDING.x)
                    .max(tlbr_ctx.controls_rect.left()),
            );

        cursor_pos.y -= tool_popovers_size.y;

        if cursor_pos.y < tlbr_ctx.controls_rect.top() + screen_bounds {
            cursor_pos.y = tlbr_ctx.controls_rect.top() + screen_bounds;
        }

        if cursor_pos.y + tool_popovers_size.y > tlbr_ctx.controls_rect.bottom() {
            cursor_pos.y = tlbr_ctx.controls_rect.bottom() - tool_popovers_size.y - screen_bounds
        }

        let tool_popover_rect = egui::Rect::from_min_size(cursor_pos, tool_popovers_size);
        let mut builder = UiBuilder::new()
            .max_rect(ui.clip_rect())
            .layout(egui::Layout::default());
        if sizing_pass {
            builder = builder.sizing_pass();
        }
        let mut ui = ui.new_child(builder);
        let out = ui.scope(|ui| {
            ui.scope_builder(UiBuilder::new().max_rect(tool_popover_rect), |ui| {
                egui::Frame::window(ui.style()).show(ui, |ui| match self.active_tool {
                    Tool::Pen => show_pen_popover(ui, &mut self.pen, tlbr_ctx),
                    Tool::Eraser => self.show_eraser_popover(ui),
                    Tool::Highlighter => {
                        show_highlighter_popover(ui, &mut self.highlighter, tlbr_ctx)
                    }
                    Tool::Selection => {
                        // self.show_selection_popover(ui, tlbr_ctx);
                    }
                    Tool::Shapes => self.show_shapes_popover(ui),
                })
            })
        });
        self.layout.tool_popover = Some(out.inner.response.rect);
        Some(out.inner.response)
    }

    pub fn show_tool_popovers(
        &mut self, ui: &mut egui::Ui, tlbr_ctx: &mut ToolbarContext,
    ) -> Option<Response> {
        let tools_island_rect = self.layout.tools_island?;

        let opacity = animate_eased(
            ui.ctx(),
            egui::Id::unique("opacity"),
            if self.layout.tool_popover.is_none() || self.hide_overlay { 0.0 } else { 1.0 },
            0.2,
            easing::cubic_in_out,
        );
        if self.show_tool_popover {
            let style = ui.style().clone();
            let clip_rect = ui.clip_rect();
            let id = ui
                .scope_id()
                .with("canvas_tool_popover")
                .with(self.active_tool as u8);
            let tool_popover = egui::Area::new(id)
                .order(egui::Order::Middle)
                .movable(false)
                .constrain(false)
                .fade_in(false)
                .enabled(ui.is_enabled())
                .default_size(egui::Vec2::ZERO)
                .pivot(egui::Align2::CENTER_BOTTOM)
                .fixed_pos(egui::pos2(
                    tlbr_ctx.controls_rect.center().x,
                    tools_island_rect.top() - 10.0,
                ))
                .sizing_pass(self.layout.tool_popover.is_none())
                .show(ui.ctx(), |ui| {
                    ui.set_style(style);
                    ui.set_opacity(opacity);
                    ui.set_clip_rect(clip_rect);
                    egui::Frame::window(ui.style()).show(ui, |ui| {
                        match self.active_tool {
                            Tool::Pen => show_pen_popover(ui, &mut self.pen, tlbr_ctx),
                            Tool::Eraser => self.show_eraser_popover(ui),
                            Tool::Highlighter => {
                                show_highlighter_popover(ui, &mut self.highlighter, tlbr_ctx)
                            }
                            Tool::Selection => {
                                // buffer_changed = self.show_selection_popover(ui, tlbr_ctx)
                            }
                            Tool::Shapes => self.show_shapes_popover(ui),
                        };
                    })
                });

            self.layout.tool_popover = Some(tool_popover.response.rect);
            Some(tool_popover.response)
        } else {
            None
        }
    }

    pub(super) fn hide_tool_popover(
        &mut self, canvas_settings: &mut CanvasSettings, cfg: &mut WsPersistentStore,
    ) {
        self.show_tool_popover = false;
        self.layout.tool_popover = None;
        self.show_at_cursor_tool_popover = None;

        let color = self.pen.active_color.light;
        canvas_settings.pen = PenSettings {
            color: egui::Color32::from_rgb(color.red, color.green, color.blue),
            width: self.pen.active_stroke_width,
            opacity: self.pen.active_opacity,
            pressure_alpha: self.pen.pressure_alpha,
            sample_error: self.pen.sample_error,
            has_inf_thick: self.pen.has_inf_thick,
        };

        cfg.set_canvas_settings(*canvas_settings);
    }
    fn show_eraser_popover(&mut self, ui: &mut egui::Ui) {
        let width = 200.0;
        ui.style_mut().spacing.slider_width = width;
        ui.set_width(width);

        let (_, preview_rect) = ui.allocate_space(egui::vec2(ui.available_width(), 100.0));
        let mut painter = ui.painter().to_owned();
        painter.set_clip_rect(preview_rect);

        self.eraser
            .draw_eraser_cursor(&painter, preview_rect.center());

        ui.add_space(20.0);
        show_thickness_slider(
            ui,
            &mut self.eraser.radius,
            DEFAULT_ERASER_RADIUS..=DEFAULT_ERASER_RADIUS * 20.0,
            BRUSH_THICKNESS_STEP,
        );
        ui.add_space(10.0);
    }

    fn show_shapes_popover(&mut self, ui: &mut egui::Ui) {
        let width = 220.0;
        ui.style_mut().spacing.slider_width = width;
        ui.set_width(width);

        ui.add_space(10.0);

        let shapes = [ShapeType::Rectangle, ShapeType::Circle, ShapeType::Line];

        ui.horizontal(|ui| {
            ui.add_space(57.0);

            for shape in shapes.iter() {
                let btn = Button::default()
                    .frame(self.shapes_tool.active_shape == *shape)
                    .rounding(5.0)
                    .icon(&shape.icon())
                    .show(ui);
                if btn.clicked() || btn.drag_started() {
                    self.shapes_tool.active_shape = *shape;
                };
            }
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(20.0);

        ui.horizontal_wrapped(|ui| {
            let colors = get_pen_colors();

            colors.iter().for_each(|&c| {
                let color = ThemePalette::resolve_dynamic_color(c, ui.visuals().dark_mode);
                let active_color = ThemePalette::resolve_dynamic_color(
                    self.shapes_tool.active_stroke.color,
                    ui.visuals().dark_mode,
                );
                let color_btn = show_color_btn(ui, color, active_color, None);
                if color_btn.clicked() || color_btn.drag_started() {
                    self.shapes_tool.active_stroke.color = c;
                }
            });
        });

        ui.add_space(10.0);

        show_opacity_slider(
            ui,
            &mut self.shapes_tool.active_stroke.opacity,
            &self.shapes_tool.active_stroke.color,
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Thickness").size(13.0));
            ui.add_space(10.0);
            ui.spacing_mut().slider_width = ui.available_width();
            ui.spacing_mut().slider_rail_height = self.shapes_tool.active_stroke.width;

            ui.add(
                egui::Slider::new(
                    &mut self.shapes_tool.active_stroke.width,
                    DEFAULT_PEN_STROKE_WIDTH..=10.0,
                )
                .show_value(false),
            );
        });
        ui.add_space(10.0);
    }
}

fn show_pen_popover(ui: &mut egui::Ui, pen: &mut Pen, tlbr_ctx: &mut ToolbarContext) {
    ui.set_width(220.0);
    ui.spacing_mut().slider_width = ui.available_width();
    let compact = tlbr_ctx.controls_rect.height() < 650.0;
    if compact {
        // Fit the thirteen swatches into two rows and keep room for both sliders.
        ui.spacing_mut().item_spacing = egui::vec2(3.0, 1.0);
        ui.spacing_mut().interact_size.y = 18.0;
    } else {
        show_stroke_preview(ui, pen, tlbr_ctx);
    }
    // Leave room above the slider for its thickness hints.
    ui.add_space(if compact { 12.0 } else { 20.0 });

    show_thickness_slider(
        ui,
        &mut pen.active_stroke_width,
        DEFAULT_PEN_STROKE_WIDTH..=10.0,
        BRUSH_THICKNESS_STEP,
    );

    if !compact {
        ui.add_space(10.0);
    }

    ui.horizontal(|ui| {
        ui.label("Fixed zoom thickness: ");

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            switch(ui, &mut pen.has_inf_thick);
        });
    });

    if !compact {
        ui.add_space(30.0);
    }

    ui.horizontal_wrapped(|ui| {
        show_color_swatches(ui, get_pen_colors(), pen);
    });

    if !compact {
        ui.add_space(10.0);
    }

    show_opacity_slider(ui, &mut pen.active_opacity, &pen.active_color);

    if !compact {
        ui.add_space(16.0);
    }
    show_advanced_pen_settings(ui, pen, compact);
    if !compact {
        ui.add_space(4.0);
    }
}

fn show_advanced_pen_settings(ui: &mut egui::Ui, pen: &mut Pen, compact: bool) -> Response {
    let chevron = if pen.show_advanced_settings { Icon::CHEVRON_UP } else { Icon::CHEVRON_DOWN };
    let response = ui.add_sized(
        [ui.available_width(), 30.0],
        egui::Button::new("Advanced")
            .right_text(egui::WidgetText::from(&chevron))
            .fill(egui::Color32::TRANSPARENT)
            .stroke(ui.visuals().window_stroke),
    );
    if response.clicked() {
        pen.show_advanced_settings = !pen.show_advanced_settings;
    }
    if !pen.show_advanced_settings {
        return response;
    }
    if !compact {
        ui.add_space(10.0);
    }
    let label = ui.label(RichText::new("Sample error").size(13.0));
    ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(80.0);
    ui.add(
        egui::Slider::new(&mut pen.sample_error, MIN_SAMPLE_ERROR..=MAX_SAMPLE_ERROR)
            .step_by(0.05)
            .fixed_decimals(2)
            .suffix(" pt"),
    )
    .labelled_by(label.id);
    if !compact {
        ui.add(
            egui::Label::new(
                RichText::new("Higher values smooth more. Lower values follow your input.")
                    .small()
                    .weak(),
            )
            .wrap(),
        );
        ui.add_space(12.0);
    }
    let label = ui.label(RichText::new("Pressure sensitivity").size(13.0));
    ui.add(
        egui::Slider::new(&mut pen.pressure_alpha, 0.0..=1.0)
            .step_by(0.01)
            .custom_formatter(|value, _| format!("{:.0}%", value * 100.0))
            .custom_parser(|value| {
                value
                    .trim()
                    .trim_end_matches('%')
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .map(|value| value / 100.0)
            }),
    )
    .labelled_by(label.id);
    if !compact {
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Controls how pressure changes stroke width. 0% keeps a constant width.",
                )
                .small()
                .weak(),
            )
            .wrap(),
        );
    }
    response
}

fn show_highlighter_popover(ui: &mut egui::Ui, pen: &mut Pen, tlbr_ctx: &mut ToolbarContext) {
    let width = 200.0;
    ui.style_mut().spacing.slider_width = width;
    ui.set_width(width);

    show_stroke_preview(ui, pen, tlbr_ctx);

    // a bit hacky but without this there will be collision with
    // thickness hints.
    ui.add_space(20.0);

    show_thickness_slider(
        ui,
        &mut pen.active_stroke_width,
        DEFAULT_HIGHLIGHTER_STROKE_WIDTH..=40.0,
        BRUSH_THICKNESS_STEP,
    );

    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        show_color_swatches(ui, get_highlighter_colors(), pen);
    });

    ui.add_space(10.0);
}

fn show_color_swatches(ui: &mut egui::Ui, colors: Vec<DynamicColor>, pen: &mut Pen) {
    colors.iter().for_each(|&c| {
        let color = ThemePalette::resolve_dynamic_color(c, ui.visuals().dark_mode);
        let active_color =
            ThemePalette::resolve_dynamic_color(pen.active_color, ui.visuals().dark_mode);
        let color_btn = show_color_btn(ui, color, active_color, None);
        if color_btn.clicked() || color_btn.drag_started() {
            ui.ctx()
                .push_event(crate::tab::Event::Canvas(CanvasAction::SetPenColor(c)));
        }
    });
}

fn show_stroke_preview(ui: &mut egui::Ui, pen: &mut Pen, tlbr_ctx: &mut ToolbarContext) {
    let (res, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width(), 100.0),
        egui::Sense::focusable_noninteractive(),
    );
    let preview_rect = res.rect;

    let mut bez =
        bezier_rs::Bezier::from_cubic_coordinates(146., 162., 272.0, 239., 215., 68., 329., 148.);
    let path_rect = bb_to_rect(bez.bounding_box());
    if let Some(t) =
        get_rect_identity_transform(preview_rect, path_rect, 0.7, preview_rect.center())
    {
        bez = bez.apply_transformation(|p| DVec2 {
            x: t.sx as f64 * p.x + t.tx as f64,
            y: t.sy as f64 * p.y + t.ty as f64,
        });
    }

    let mut fill_tess = FillTessellator::new();

    let mut builder = lyon::path::Builder::new();
    let stroke_color =
        ThemePalette::resolve_dynamic_color(pen.active_color, ui.visuals().dark_mode)
            .linear_multiply(pen.active_opacity);

    let coordinates = tlbr_ctx.viewport_settings.coordinates();
    let subapth: Subpath<ManipulatorGroupId> = bez.graduated_outline(
        pen.screen_radius(coordinates, 1.0).into_inner() as f64,
        pen.screen_radius(coordinates, 0.0).into_inner() as f64,
        Cap::Round,
    );

    let mut i = 0;
    let mut first = None;
    while let Some(seg) = subapth.get_segment(i) {
        let start = devc_to_point(seg.start());
        let end = devc_to_point(seg.end());
        if first.is_none() {
            first = Some(start);
            builder.begin(start);
        }
        if seg.handle_end().is_some() && seg.handle_start().is_some() {
            let handle_start = devc_to_point(seg.handle_start().unwrap());
            let handle_end = devc_to_point(seg.handle_end().unwrap());

            builder.cubic_bezier_to(handle_start, handle_end, end);
        } else if seg.handle_end().is_none() && seg.handle_start().is_none() {
            builder.line_to(end);
        }
        i += 1;
    }
    if first.is_some() {
        builder.end(true);
    }

    let path = builder.build();

    let mut mesh: VertexBuffers<_, u32> = VertexBuffers::new();

    let _ = fill_tess.tessellate_path(
        &path,
        &FillOptions::DEFAULT,
        &mut BuffersBuilder::new(&mut mesh, VertexConstructor { color: stroke_color }),
    );

    let mesh = egui::epaint::Mesh {
        indices: mesh.indices.clone(),
        vertices: mesh.vertices.clone(),
        texture_id: Default::default(),
    };

    painter.add(egui::Shape::Mesh(std::sync::Arc::new(mesh)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pen_popover_grows_upward_and_fits_short_viewports() {
        use crate::tab::svg_editor::history::History;
        use crate::tab::svg_editor::{InputContext, ViewportSettings};
        use lb_rs::model::svg::buffer::Buffer;
        for (height, dark) in [(700.0, true), (650.0, false), (320.0, false)] {
            let ctx = crate::tab::markdown_editor::test_egui_ctx();
            ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            let mut toolbar = Toolbar::new(0, &CanvasSettings::default());
            toolbar.show_tool_popover = true;
            let mut buffer = Buffer::new("<svg xmlns='http://www.w3.org/2000/svg'></svg>");
            let mut history = History::default();
            let mut settings = CanvasSettings::default();
            let mut viewport = ViewportSettings::default();
            let mut cfg = WsPersistentStore::in_memory();
            let input = InputContext::default();
            let mut collapsed = egui::Rect::NOTHING;
            for frame in 0..6 {
                toolbar.pen.show_advanced_settings = (2..4).contains(&frame);
                let mut output = ctx.run_pass(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(300.0, height),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        ctx.root_ui(|ui| {
                            crate::tab::svg_editor::set_style(ui);
                            let mut painter = ui.painter().clone();
                            let mut context = ToolbarContext {
                                controls_rect: egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(300.0, height),
                                ),
                                painter: &mut painter,
                                buffer: &mut buffer,
                                history: &mut history,
                                settings: &mut settings,
                                viewport_settings: &mut viewport,
                                cfg: &mut cfg,
                                input_ctx: &input,
                                read_only: false,
                            };
                            toolbar.show_tools_island(ui, &mut context);
                            toolbar.show_tool_popovers(ui, &mut context);
                        });
                    },
                );
                output.textures_delta.clear();
                if frame % 2 == 0 {
                    continue;
                }
                let rect = toolbar.layout.tool_popover.unwrap();
                assert!(rect.top() >= 0.0 && rect.height() > 100.0, "{height} {frame} {rect:?}");
                if frame == 1 {
                    collapsed = rect;
                } else {
                    assert!((rect.bottom() - collapsed.bottom()).abs() < 1.0);
                    if frame == 3 {
                        assert!(rect.height() > collapsed.height() + 50.0);
                    } else {
                        assert!((rect.height() - collapsed.height()).abs() < 1.0);
                    }
                }
            }
        }
    }

    #[test]
    fn advanced_settings_expand_by_click_and_collapse_by_keyboard() {
        let ctx = crate::tab::markdown_editor::test_egui_ctx();
        let mut pen = Pen::default();
        pen.sample_error = 1.25;
        pen.pressure_alpha = 0.6;
        let mut frame = |events| {
            let mut response = None;
            let mut output = ctx.run_pass(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 500.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    ctx.root_ui(|ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            ui.set_width(220.0);
                            response = Some(show_advanced_pen_settings(ui, &mut pen, false));
                        });
                    });
                },
            );
            output.textures_delta.clear();
            let text: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            (response.unwrap(), text)
        };
        let (button, text) = frame(vec![]);
        assert!(!text.iter().any(|t| t == "Sample error"));
        let pos = button.rect.center();
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos), press(true)]);
        let (_, text) = frame(vec![press(false)]);
        assert!(text.iter().any(|t| t == "Sample error"));
        assert!(text.iter().any(|t| t == "Pressure sensitivity"));
        ctx.memory_mut(|m| m.request_focus(button.id));
        let (_, text) = frame(vec![egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!text.iter().any(|t| t == "Sample error"));
        assert!(!pen.show_advanced_settings);
        assert_eq!(pen.sample_error, 1.25);
        assert_eq!(pen.pressure_alpha, 0.6);
    }
}
