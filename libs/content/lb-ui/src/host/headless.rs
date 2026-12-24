//! Fast headless offscreen wgpu renderer for PNG snapshots and 60fps scripted
//! screen recordings.
//!
//! Runs the exact same 3-phase `handle_input -> layout -> paint` pipeline as
//! [`super::window::run`], driven by deterministic [`FrameInput`] values.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Instant;

use egui::{Context, FontDefinitions, Id, LayerId, Order, RawInput, Rect, Vec2, ViewportId, pos2};
use egui_wgpu_renderer::egui_wgpu::{self, RendererOptions};
use egui_wgpu_renderer::{OFFSCREEN_FORMAT, OffscreenFrame, render_offscreen};
use crate::glyphon_cache::GlyphonCache;

use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, earliest_time};
use crate::host::{FrameTelemetry, ThreePhaseApp};
use crate::tokens::register_icon_fonts;

struct ThreadWaker(Thread);
impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => thread::park(),
        }
    }
}

/// Reusable offscreen GPU context for fast headless PNGs and multi-frame recordings.
pub struct HeadlessHost {
    device: wgpu::Device,
    queue: wgpu::Queue,
    egui_renderer: egui_wgpu::Renderer,
    ctx: Context,
    glyphon: Option<Arc<Mutex<GlyphonCache>>>,
    samples: u32,
}

/// Rendered RGBA frame ready to save as PNG or pipe into a video encoder.
pub struct RenderedFrame {
    pub pixels_rgba: Vec<u8>,
    pub size_px: [u32; 2],
    pub effects: FrameEffects,
    pub telemetry: FrameTelemetry,
    pub valid_until: Option<f64>,
}

impl RenderedFrame {
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let img = image::RgbaImage::from_raw(
            self.size_px[0],
            self.size_px[1],
            self.pixels_rgba.clone(),
        )
        .ok_or_else(|| "invalid RGBA buffer size".to_owned())?;
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        std::fs::write(path, png.into_inner()).map_err(|e| e.to_string())
    }
}

impl HeadlessHost {
    pub fn new(msaa_samples: u32) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("no headless wgpu adapter");
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("request headless wgpu device");

        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        crate::register_fonts(&mut fonts);
        register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let font_system = crate::register_font_system(&ctx);

        let mut egui_renderer = egui_wgpu::Renderer::new(
            &device,
            OFFSCREEN_FORMAT,
            RendererOptions { msaa_samples, ..Default::default() },
        );
        crate::register_render_callback_resources(
            &device,
            &queue,
            OFFSCREEN_FORMAT,
            &mut egui_renderer,
            Arc::clone(&font_system),
            msaa_samples,
        );

        let glyphon = ctx.data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(Id::NULL));

        Self { device, queue, egui_renderer, ctx, glyphon, samples: msaa_samples }
    }

    /// Run Phase 1 (`handle_input`) alone — no layout, no GPU work.
    pub fn step_input<A: ThreePhaseApp>(
        app: &mut A,
        last_layout: Option<&A::Layout>,
        input: &FrameInput,
    ) -> FrameEffects {
        app.handle_input(last_layout, input)
    }

    /// Execute one complete 3-phase frame (`input -> layout -> paint`) and read
    /// back tightly-packed opaque RGBA pixels.
    pub fn render_frame<A: ThreePhaseApp>(
        &mut self,
        app: &mut A,
        last_layout: &mut Option<A::Layout>,
        input: &FrameInput,
        size_pts: Vec2,
        pixels_per_point: f32,
    ) -> RenderedFrame {
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size_pts)),
            time: Some(input.time),
            ..Default::default()
        };
        raw.viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(pixels_per_point);

        if let Some(cache) = &self.glyphon {
            cache.lock().unwrap().begin_frame();
        }

        let mut effects = FrameEffects::default();
        let mut telemetry = FrameTelemetry::default();
        let mut valid_until = None;
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), size_pts);

        let full_out = self.ctx.run_pass(raw, |ctx| {
            crate::font::poll(ctx);

            // ── Phase 1: Input ───────────────────────────────────────────
            let t0 = Instant::now();
            effects = app.handle_input(last_layout.as_ref(), input);
            let input_us = t0.elapsed().as_micros() as u32;

            // ── Phase 2: Measure & Layout ────────────────────────────────
            let t1 = Instant::now();
            let app_ref: &A = app;
            let m = MeasureCtx::new(ctx, input.time);
            let layout = app_ref.layout(viewport, &m);
            let layout_valid = m.valid_until();
            let layout_us = t1.elapsed().as_micros() as u32;

            // ── Phase 3: Paint ───────────────────────────────────────────
            let t2 = Instant::now();
            let painter =
                ctx.layer_painter(LayerId::new(Order::Background, Id::unique("lb_ui_root")));
            painter.rect_filled(viewport, 0.0, app_ref.clear_color());
            let mut paint_ctx = PaintCtx::new(painter, input.time);
            app_ref.paint(&layout, &mut paint_ctx);
            let paint_us = t2.elapsed().as_micros() as u32;

            valid_until = earliest_time(layout_valid, paint_ctx.valid_until);
            telemetry = FrameTelemetry {
                input_us,
                layout_us,
                paint_us,
                paint_stats: paint_ctx.stats,
            };
            *last_layout = Some(layout);
            app.on_frame_telemetry(telemetry);
        });

        if let Some(cache) = &self.glyphon {
            cache.lock().unwrap().end_frame();
        }

        let size_px = [
            (size_pts.x * pixels_per_point).round() as u32,
            (size_pts.y * pixels_per_point).round() as u32,
        ];
        let clear = app.clear_color().to_normalized_gamma_f32();
        let frame = OffscreenFrame {
            paint_jobs: self.ctx.tessellate(full_out.shapes, full_out.pixels_per_point),
            textures: full_out.textures_delta,
            size_in_pixels: size_px,
            pixels_per_point: full_out.pixels_per_point,
            clear: wgpu::Color {
                r: clear[0] as f64,
                g: clear[1] as f64,
                b: clear[2] as f64,
                a: 1.0,
            },
        };

        let mut pixels = render_offscreen(
            &self.device,
            &self.queue,
            &mut self.egui_renderer,
            frame,
            self.samples,
        )
        .expect("offscreen wgpu render failed");
        for px in pixels.chunks_mut(4) {
            px[3] = 255;
        }

        RenderedFrame { pixels_rgba: pixels, size_px, effects, telemetry, valid_until }
    }
}
