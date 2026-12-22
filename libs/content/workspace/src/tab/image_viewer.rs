use std::ops::Deref as _;

use egui::{Color32, Pos2, Rect, Vec2};
use epaint::RectShape;
use lb_rs::Uuid;
use resvg::usvg::Transform;
use tracing::error;

use crate::style::chrome::phosphor;
use crate::style::space::control as control_space;
use crate::style::{
    Button, Space, ThemeExt as _, TypeRole, context_menu, control_height, icon_button_glyph,
    island, loading_indicator, message_indicator, tip_text,
};
use crate::tab::input_controller::{
    InputController, InputControllerConfig, InputControllerEvent, LayoutContext,
};
use crate::tab::{ContextMenuTarget, ExtendedInput as _, ExtendedOutput as _};
use crate::widgets::diagram_cache::{DiagramCache, DiagramSize};
use crate::widgets::image_cache::{ImageCache, ImageKey, ImageState};
use crate::widgets::math::{Formula, MathCache, Typeset};

const MIN_ZOOM_LEVEL: f32 = 0.1;
const ZOOM_STEP: f32 = 10.0;
const SCREEN_PADDING: egui::Pos2 =
    if cfg!(target_os = "android") { egui::pos2(10.0, 10.0) } else { egui::pos2(20.0, 20.0) };

pub struct ImageViewer {
    picture: Picture,
    /// Drawn alone inside another surface: no controls, and the context's
    /// events are left for the host.
    pub embedded: bool,
    images: ImageCache,
    input_controller: InputController,
    master_transform: Transform,
    /// Last frame's island rects; the canvas ignores presses that start on them.
    islands: Vec<Rect>,
    /// A menu is open over the canvas; touches go to it.
    menu_open: bool,
}

/// What the viewer shows: an image file, a local filesystem image, or a note's
/// diagram or formula, drawn from its source at the size it's shown so it
/// stays sharp as it's zoomed.
enum Picture {
    File(Uuid),
    LocalFile(std::path::PathBuf),
    Diagram(String),
    Formula(Formula),
}

#[derive(Clone, Copy)]
enum ZoomStop {
    Fit,
    Percent(f32),
}

#[derive(Clone, Copy)]
enum ImageCmd {
    Copy,
}

impl ImageViewer {
    pub fn new(id: Uuid, images: ImageCache) -> Self {
        Self::of(Picture::File(id), images)
    }

    pub fn local_file(path: std::path::PathBuf, images: ImageCache) -> Self {
        Self::of(Picture::LocalFile(path), images)
    }

    pub fn diagram(source: String, images: ImageCache) -> Self {
        Self::of(Picture::Diagram(source), images)
    }

    pub fn formula(formula: Formula, images: ImageCache) -> Self {
        Self::of(Picture::Formula(formula), images)
    }

    fn of(picture: Picture, images: ImageCache) -> Self {
        Self {
            picture,
            embedded: false,
            images,
            input_controller: InputController::new(InputControllerConfig::new(true, true, |_| {
                None
            })),
            master_transform: Transform::identity(),
            islands: Vec::new(),
            menu_open: false,
        }
    }

    /// The image file shown, if it's a vault file.
    pub fn file(&self) -> Option<Uuid> {
        match self.picture {
            Picture::File(id) => Some(id),
            Picture::LocalFile(_) | Picture::Diagram(_) | Picture::Formula(_) => None,
        }
    }

    /// The tab's name for a picture that isn't a vault file.
    pub fn title(&self) -> &'static str {
        match self.picture {
            Picture::Formula(_) => "Formula",
            Picture::LocalFile(_) => "Image",
            Picture::File(_) | Picture::Diagram(_) => "Diagram",
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let t = ui.ctx().get_lb_theme();
        let mut painter = ui.painter().clone();
        let available = ui.available_rect_before_wrap();
        painter.set_clip_rect(available);
        painter.rect_filled(painter.clip_rect(), 0., t.neutral_bg());

        self.menu_open = context_menu::is_any_open(ui.ctx());
        // an embed's host scrolls by the wheel
        self.input_controller.pan_on_wheel = !self.embedded;
        if !self.menu_open {
            self.process_events(ui, available);
        }

        self.islands.clear();
        match self.state(ui) {
            ImageState::Loading => loading_indicator(ui),
            ImageState::Loaded(texture_id) => {
                let size = self.natural_size(ui, texture_id);
                let rect = self.image_rect(available, size);

                // a diagram's texture is drawn for the size it's shown at
                let px = rect.width() * ui.ctx().pixels_per_point();
                // in steps, so a zoom redraws now and then rather than every frame
                let px = 2f32.powf((px.max(1.0).log2() * 4.0).ceil() / 4.0) as u32;
                let texture_id = match &self.picture {
                    Picture::Diagram(source) => DiagramCache::of(ui.ctx()).texture(source, px),
                    Picture::Formula(formula) => match formula_typeset(ui.ctx(), formula) {
                        Typeset::Ready(size) => {
                            let color = ui.ctx().get_lb_theme().neutral_fg();
                            MathCache::of(ui.ctx()).texture(size.key, color, px)
                        }
                        _ => None,
                    },
                    Picture::File(_) | Picture::LocalFile(_) => Some(texture_id),
                };
                if let Some(texture_id) = texture_id {
                    painter.add(RectShape::filled(rect, 0.0, Color32::WHITE).with_texture(
                        texture_id,
                        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                    ));
                }

                if !self.embedded {
                    self.show_image_context_menu(ui, available, rect);
                    self.show_viewport_controls(ui, available, rect);
                }
            }
            ImageState::Failed(ref msg) => {
                let what = match self.picture {
                    Picture::File(_) | Picture::LocalFile(_) => "image",
                    Picture::Diagram(_) => "diagram",
                    Picture::Formula(_) => "formula",
                };
                message_indicator(
                    ui,
                    phosphor::IMAGE_BROKEN,
                    &format!("Failed to load {what}: {msg}"),
                )
            }
        }

        if !self.embedded {
            ui.ctx().pop_events();
        }
    }

    /// Height over width, once the image has loaded.
    pub fn aspect(&self) -> Option<f32> {
        let key = match &self.picture {
            Picture::File(id) => ImageKey::File(*id),
            Picture::LocalFile(path) => ImageKey::LocalFile(path.clone()),
            _ => return None,
        };
        let state = self.images.get_or_load(&key);
        let ImageState::Loaded(texture) = *state.lock().unwrap() else { return None };
        let [w, h] = self.images.texture_size(texture)?;
        Some(h as f32 / (w as f32).max(1.0))
    }

    /// The image has loaded or failed to.
    pub fn settled(&self) -> bool {
        let key = match &self.picture {
            Picture::File(id) => ImageKey::File(*id),
            Picture::LocalFile(path) => ImageKey::LocalFile(path.clone()),
            _ => return true,
        };
        let state = self.images.get_or_load(&key);
        let loading = matches!(*state.lock().unwrap(), ImageState::Loading);
        !loading
    }

    /// The picture as the image cache would have it. A diagram that has
    /// drawn is `Loaded` with a stand-in texture id; [`Self::show`] asks
    /// for its texture at the size it's shown.
    fn state(&self, ui: &egui::Ui) -> ImageState {
        match &self.picture {
            Picture::File(id) => {
                let state = self.images.get_or_load(&ImageKey::File(*id));
                let state = state.lock().unwrap().deref().clone();
                state
            }
            Picture::LocalFile(path) => {
                let state = self.images.get_or_load(&ImageKey::LocalFile(path.clone()));
                let state = state.lock().unwrap().deref().clone();
                state
            }
            Picture::Diagram(source) => match DiagramCache::of(ui.ctx()).size(source) {
                DiagramSize::Pending => ImageState::Loading,
                DiagramSize::Ready(_) => ImageState::Loaded(egui::TextureId::default()),
                DiagramSize::Failed(error) => ImageState::Failed(error.message),
            },
            Picture::Formula(formula) => match formula_typeset(ui.ctx(), formula) {
                Typeset::Pending => ImageState::Loading,
                Typeset::Ready(_) => ImageState::Loaded(egui::TextureId::default()),
                Typeset::Failed { message, .. } => ImageState::Failed(message),
            },
        }
    }

    /// The picture's size before the viewer scales it: an image's pixels,
    /// a diagram's points.
    fn natural_size(&self, ui: &egui::Ui, texture_id: egui::TextureId) -> Vec2 {
        match &self.picture {
            Picture::File(_) | Picture::LocalFile(_) => {
                let [w, h] = ui.ctx().tex_manager().read().meta(texture_id).unwrap().size;
                Vec2::new(w as f32, h as f32)
            }
            Picture::Diagram(source) => match DiagramCache::of(ui.ctx()).size(source) {
                DiagramSize::Ready(size) => size,
                _ => Vec2::splat(1.0),
            },
            Picture::Formula(formula) => match formula_typeset(ui.ctx(), formula) {
                Typeset::Ready(size) => size.size,
                _ => Vec2::splat(1.0),
            },
        }
    }

    fn back_label(&self) -> &'static str {
        match self.picture {
            Picture::File(_) | Picture::LocalFile(_) => "Back to image",
            Picture::Diagram(_) => "Back to diagram",
            Picture::Formula(_) => "Back to formula",
        }
    }

    pub fn detect_islands_interaction(&self, pos: Pos2) -> bool {
        self.menu_open || self.islands.iter().any(|rect| rect.contains(pos))
    }

    fn process_events(&mut self, ui: &mut egui::Ui, available: Rect) {
        let layout = LayoutContext::new(available, self.islands.clone());
        for event in self.input_controller.process(ui, &layout) {
            if let InputControllerEvent::ViewportChange(transform) = event {
                self.transform_viewport(transform);
            }
        }
    }

    /// Fit shrinks a picture larger than the view; a formula, text-sized in
    /// a note, also grows to fill it.
    fn image_rect(&self, available: Rect, image_size: Vec2) -> Rect {
        let (room, cap) = match self.picture {
            Picture::Formula(_) => (available.shrink(Space::Xl.pts()), f32::INFINITY),
            Picture::File(_) | Picture::LocalFile(_) | Picture::Diagram(_) => (available, 1.0),
        };
        let scale = (room.width() / image_size.x)
            .min(room.height() / image_size.y)
            .min(cap);
        let base_rect = Rect::from_center_size(available.center(), image_size * scale);
        transform_rect(base_rect, self.master_transform)
    }

    fn transform_viewport(&mut self, transform: Transform) {
        let next_transform = self.master_transform.post_concat(transform);

        if next_transform.sx == 0.0 || next_transform.sy == 0.0 {
            return;
        }

        if self.master_transform.sx < MIN_ZOOM_LEVEL && next_transform.sx < self.master_transform.sx
        {
            return;
        }

        self.master_transform = next_transform;
    }

    /// Zoom island at the top right; "Back to image" beside it while the
    /// image is panned out of view.
    fn show_viewport_controls(&mut self, ui: &mut egui::Ui, available: Rect, image_rect: Rect) {
        let controls = crate::safe_area::controls_rect(ui).shrink2(SCREEN_PADDING.to_vec2());
        let t = ui.ctx().get_lb_theme();
        let hit = control_height();
        let font = TypeRole::Body.font_id();
        let painter = ui.painter().clone();
        let text_w = |text: &str| {
            painter
                .layout_no_wrap(text.into(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
                + 2.0 * control_space::PAD_X.pts()
        };
        let zoom_percentage = (self.master_transform.sx * 100.0).round();
        let label = if self.master_transform.sx <= MIN_ZOOM_LEVEL {
            "Max".to_string()
        } else {
            format!("{}%", zoom_percentage as i32)
        };
        // digits needn't be one width: room for the label as it reads
        let pct_w = text_w("000%").max(text_w(&label));

        let zoom_size = egui::vec2(island::width(2.0 * hit + pct_w), island::height());
        if controls.width() < zoom_size.x || controls.height() < zoom_size.y {
            return;
        }
        let zoom_rect = Rect::from_min_size(
            egui::pos2(controls.right() - island::width(2.0 * hit + pct_w), controls.top()),
            zoom_size,
        );
        self.islands.push(zoom_rect);

        let mut stop = None;
        island::island(ui, zoom_rect, |ui| {
            let can_zoom_out = zoom_percentage > ZOOM_STEP;
            let out = ui
                .add_enabled_ui(can_zoom_out, |ui| {
                    icon_button_glyph(
                        ui,
                        &t,
                        phosphor::MAGNIFYING_GLASS_MINUS,
                        false,
                        island::fill(&t),
                        hit,
                        TypeRole::Body.size(),
                    )
                })
                .inner;
            tip_text(ui.ctx(), &out, "Zoom out");
            if out.clicked() {
                let target = ((zoom_percentage / ZOOM_STEP).floor() - 1.0) * ZOOM_STEP;
                self.zoom_to(target, available.center());
            }

            let pct = Button::secondary(&t, label)
                .min_width(pct_w)
                .max_width(pct_w)
                .show(ui);
            tip_text(ui.ctx(), &pct, "Zoom");
            stop = context_menu::show_click(&pct, &t, |e| {
                e.item_plain("Fit", ZoomStop::Fit);
                for p in [80.0, 100.0, 120.0] {
                    e.item_plain(format!("{p}%"), ZoomStop::Percent(p));
                }
            });

            let into = icon_button_glyph(
                ui,
                &t,
                phosphor::MAGNIFYING_GLASS_PLUS,
                false,
                island::fill(&t),
                hit,
                TypeRole::Body.size(),
            );
            tip_text(ui.ctx(), &into, "Zoom in");
            if into.clicked() {
                let target = ((zoom_percentage / ZOOM_STEP).floor() + 1.0) * ZOOM_STEP;
                self.zoom_to(target, available.center());
            }
        });
        match stop {
            Some(ZoomStop::Fit) => self.reset_viewport(),
            Some(ZoomStop::Percent(p)) => self.zoom_to(p, available.center()),
            None => {}
        }

        if available.intersects(image_rect) {
            return;
        }
        let back_label = self.back_label();
        let back_w = island::width(text_w(back_label));
        let beside = zoom_rect.left() - Space::Sm.pts() - back_w;
        let back_pos = if beside >= controls.left() {
            egui::pos2(beside, zoom_rect.top())
        } else {
            // Stack the return action on narrow screens instead of crossing the safe edge.
            egui::pos2(controls.right() - back_w, zoom_rect.bottom() + Space::Sm.pts())
        };
        let back_rect = Rect::from_min_size(back_pos, egui::vec2(back_w, island::height()));
        if !controls.contains_rect(back_rect) {
            return;
        }
        self.islands.push(back_rect);
        if island::island(ui, back_rect, |ui| Button::secondary(&t, back_label).show(ui)).clicked()
        {
            self.reset_viewport();
        }
    }

    fn show_image_context_menu(&mut self, ui: &mut egui::Ui, available: Rect, image_rect: Rect) {
        if !available.intersects(image_rect) {
            return;
        }

        let response = ui.interact(
            available.intersect(image_rect),
            ui.scope_id().with("image_viewer_image"),
            egui::Sense::click(),
        );

        if cfg!(any(target_os = "ios", target_os = "android")) {
            // a tap that dismisses an open menu shouldn't also open the native one
            if response.clicked() && !self.menu_open {
                if let Some(pos) = response.interact_pointer_pos() {
                    ui.ctx().set_context_menu(pos, ContextMenuTarget::Image);
                }
            }
            return;
        }

        let t = ui.ctx().get_lb_theme();
        let cmd = context_menu::show(&response, &t, |e| {
            e.item(phosphor::COPY, "Copy Image", ImageCmd::Copy);
        });
        if let Some(ImageCmd::Copy) = cmd {
            self.copy_image(ui.ctx());
        }
    }

    pub fn copy_image(&self, ctx: &egui::Context) {
        let id = match &self.picture {
            Picture::File(id) => *id,
            Picture::LocalFile(path) => {
                self.images.copy_image(&ImageKey::LocalFile(path.clone()));
                return;
            }
            Picture::Diagram(source) => {
                if let Some(image) = DiagramCache::of(ctx).image(source) {
                    ctx.copy_image(image);
                }
                return;
            }
            Picture::Formula(formula) => {
                let theme = ctx.get_lb_theme();
                let (fg, bg) = (theme.neutral_fg(), theme.neutral_bg());
                if let Some(image) = MathCache::of(ctx).image(formula, formula_text_size(), fg, bg)
                {
                    ctx.copy_image(image);
                }
                return;
            }
        };
        match self.images.copied_image(id) {
            Ok((image, bytes)) => {
                if image::guess_format(&bytes).is_ok_and(|f| f == image::ImageFormat::Gif) {
                    ctx.set_copied_gif(bytes);
                }
                ctx.copy_image(image);
            }
            Err(err) => error!("failed to copy image to clipboard: {err}"),
        }
    }

    fn zoom_to(&mut self, zoom_percentage: f32, anchor: Pos2) {
        let zoom_delta = zoom_percentage / (self.master_transform.sx * 100.0);
        self.transform_viewport(
            Transform::identity()
                .post_scale(zoom_delta, zoom_delta)
                .post_translate((1.0 - zoom_delta) * anchor.x, (1.0 - zoom_delta) * anchor.y),
        );
    }

    fn reset_viewport(&mut self) {
        self.master_transform = Transform::identity();
    }
}

/// The text size a viewer's formula is set for: the note's body.
fn formula_text_size() -> f32 {
    crate::tab::markdown_editor::MdLayout::desktop().row_height
}

fn formula_typeset(ctx: &egui::Context, formula: &Formula) -> Typeset {
    let color = ctx.get_lb_theme().neutral_fg();
    MathCache::of(ctx).size(formula, formula_text_size(), color)
}

fn transform_point(point: Pos2, transform: Transform) -> Pos2 {
    Pos2 { x: transform.sx * point.x + transform.tx, y: transform.sy * point.y + transform.ty }
}

fn transform_rect(rect: Rect, transform: Transform) -> Rect {
    Rect { min: transform_point(rect.min, transform), max: transform_point(rect.max, transform) }
}

// Derived from the enabled image-rs formats; also exposed to native clients through FFI.
pub const SUPPORTED_IMAGE_EXTENSIONS: [&str; 16] = [
    "avif", "bmp", "dds", "exr", "ff", "gif", "hdr", "ico", "jpeg", "jpg", "png", "pnm", "qoi",
    "tga", "tiff", "webp",
];

// a copy of this fn exists in Swift as isSupportedImageFormat()
pub fn is_supported_image_fmt(ext: &str) -> bool {
    SUPPORTED_IMAGE_EXTENSIONS.contains(&ext.to_lowercase().as_str())
}
