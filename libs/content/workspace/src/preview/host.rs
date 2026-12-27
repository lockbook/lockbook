//! A whole app or catalog drawn without a window, for screenshots: a context
//! dressed like a host's, a device of its own, and a clock that only moves
//! when told, so every run draws the same frames.

use std::time::Duration;

use egui::epaint::ClippedShape;
use egui::{Context, Event, FontDefinitions, RawInput, Rect, TexturesDelta, Vec2, ViewportId};
use egui_wgpu_renderer::egui_wgpu::{Renderer, RendererOptions};
use egui_wgpu_renderer::wgpu::{self, Device, Queue};
use egui_wgpu_renderer::{OFFSCREEN_FORMAT, OffscreenFrame, render_offscreen};
use image::RgbaImage;

use super::SAMPLES;

pub struct HeadlessHost {
    pub ctx: Context,
    /// The window's size in points, and its pixels per point.
    pub size: Vec2,
    pub scale: f32,
    device: Device,
    queue: Queue,
    renderer: Renderer,
    clock: Duration,
    /// What changed since the last image, and the frame to draw it from.
    textures: TexturesDelta,
    shapes: Vec<ClippedShape>,
}

impl HeadlessHost {
    pub fn new(size: Vec2, scale: f32) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
            .expect("a graphics adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("a graphics device");

        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        crate::register_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let font_system = crate::register_font_system(&ctx);
        let options = RendererOptions { msaa_samples: SAMPLES, ..Default::default() };
        let mut renderer = Renderer::new(&device, OFFSCREEN_FORMAT, options);
        crate::register_render_callback_resources(
            &device,
            &queue,
            OFFSCREEN_FORMAT,
            &mut renderer,
            font_system,
            SAMPLES,
        );
        Self {
            ctx,
            size,
            scale,
            device,
            queue,
            renderer,
            clock: Duration::ZERO,
            textures: Default::default(),
            shapes: Default::default(),
        }
    }

    /// Draws a frame `after` the last one.
    pub fn frame(&mut self, after: Duration, events: Vec<Event>, show: impl FnMut(&Context)) {
        self.clock += after;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), self.size)),
            time: Some(self.clock.as_secs_f64()),
            max_texture_side: Some(self.device.limits().max_texture_dimension_2d as usize),
            events,
            ..Default::default()
        };
        input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.scale);
        crate::font::poll(&self.ctx);
        let out = self.ctx.run_pass(input, show);
        self.textures.append(out.textures_delta);
        self.shapes = out.shapes;
    }

    /// The last frame's pixels.
    pub fn image(&mut self) -> RgbaImage {
        let pixels_per_point = self.ctx.pixels_per_point();
        let [width, height] = (self.size * self.scale).into();
        let size_in_pixels = [width.round() as u32, height.round() as u32];
        let frame = OffscreenFrame {
            paint_jobs: self.ctx.tessellate(self.shapes.clone(), pixels_per_point),
            textures: std::mem::take(&mut self.textures),
            size_in_pixels,
            pixels_per_point,
            clear: wgpu::Color::BLACK,
        };
        let mut pixels =
            render_offscreen(&self.device, &self.queue, &mut self.renderer, frame, SAMPLES)
                .expect("the GPU returns its pixels");
        // the background is opaque; edges blended over the clear aren't
        pixels.chunks_mut(4).for_each(|px| px[3] = 255);
        RgbaImage::from_raw(size_in_pixels[0], size_in_pixels[1], pixels).expect("whole rows")
    }
}

impl Drop for HeadlessHost {
    /// Frames drawn since the last image go unseen.
    fn drop(&mut self) {
        self.textures.clear();
    }
}
