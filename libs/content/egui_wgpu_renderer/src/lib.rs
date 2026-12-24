use std::{
    io::Write,
    iter,
    time::{Duration, Instant},
};

use egui::epaint::{ClippedPrimitive, ClippedShape};
use egui::{OrderedViewportIdMap, PlatformOutput, TexturesDelta, ViewportOutput};
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use wgpu::{
    Adapter, CompositeAlphaMode, Device, Instance, Queue, Surface, SurfaceTargetUnsafe,
    TextureDescriptor, TextureFormat, TextureUsages,
};

pub use egui_wgpu;
pub use wgpu;

mod frame_shame;
mod offscreen;

pub use offscreen::{OFFSCREEN_FORMAT, OffscreenFrame, render_offscreen};

pub struct RendererState<'w> {
    frame_start: Option<Instant>,
    frame_budget: Option<Duration>,

    pub context: egui::Context,
    pub raw_input: egui::RawInput,
    /// The keyboard modifiers last reported by the host.
    pub modifiers: egui::Modifiers,
    pub screen: ScreenDescriptor,
    pub bottom_inset: Option<u32>,
    /// GPU `max_texture_dimension_2d`, forwarded into `raw_input.max_texture_side`
    /// every frame so egui and texture caches use the real device limit rather
    /// than egui's 2048px default. Stored separately from `backend` because
    /// Android moves `backend` onto a render thread via [`Self::take_backend`].
    max_texture_side: usize,

    /// android has a render thread that needs to take ownership of the backend,
    /// so the backend is an option that can be taken and set back
    backend: Option<RenderBackend<'w>>,

    start_time: Instant,
}

pub struct PreparedFrame {
    pub platform_output: PlatformOutput,
    pub viewport_output: OrderedViewportIdMap<ViewportOutput>,

    pub textures_delta: TexturesDelta,
    pub shapes: Vec<ClippedShape>,
    pub pixels_per_point: f32,
}

pub struct RenderBackend<'w> {
    pub device: Device,
    pub adapter: Adapter,
    pub surface: Surface<'w>,
    pub renderer: Renderer,
    pub queue: Queue,
    pub sample_count: u32,
    surface_width: u32,
    surface_height: u32,
    msaa_texture: Option<wgpu::Texture>,
    msaa_view: Option<wgpu::TextureView>,
    msaa_width: u32,
    msaa_height: u32,
    msaa_format: Option<TextureFormat>,
    msaa_mip_level_count: u32,
    msaa_dimension: Option<wgpu::TextureDimension>,
}

impl<'w> RendererState<'w> {
    pub fn init_window<W>(window: &'w W) -> Self
    where
        W: HasWindowHandle + HasDisplayHandle + Sync,
    {
        let instance = Self::instance();
        let surface = instance.create_surface(window).unwrap();
        Self::init(instance, surface)
    }

    fn init(instance: Instance, surface: Surface<'w>) -> Self {
        let (adapter, device, queue) =
            pollster::block_on(Self::request_device(&instance, &surface));
        let max_texture_side = device.limits().max_texture_dimension_2d as usize;
        let format = Self::text_format(&adapter, &surface);
        let screen = ScreenDescriptor { size_in_pixels: [1300, 800], pixels_per_point: 1.0 };

        let renderer = Renderer::new(
            &device,
            format,
            RendererOptions { msaa_samples: 4, ..Default::default() },
        );

        RendererState {
            screen,
            backend: Some(RenderBackend {
                adapter,
                surface,
                device,
                renderer,
                queue,
                sample_count: 4,
                surface_width: 0,
                surface_height: 0,
                msaa_texture: None,
                msaa_view: None,
                msaa_width: 0,
                msaa_height: 0,
                msaa_format: None,
                msaa_mip_level_count: 0,
                msaa_dimension: None,
            }),
            bottom_inset: None,
            max_texture_side,
            context: Default::default(),
            raw_input: egui::RawInput {
                max_texture_side: Some(max_texture_side),
                ..Default::default()
            },
            modifiers: Default::default(),
            start_time: Instant::now(),
            frame_start: None,
            frame_budget: None,
        }
    }
}

impl RendererState<'static> {
    pub fn from_surface(surface: SurfaceTargetUnsafe) -> Self {
        let instance = Self::instance();
        let surface = unsafe { instance.create_surface_unsafe(surface).unwrap() };
        Self::init(instance, surface)
    }
}

impl<'w> RendererState<'w> {
    fn instance() -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
    }

    /// Records the host's modifiers, telling egui when they change.
    pub fn set_modifiers(&mut self, modifiers: egui::Modifiers) {
        if self.modifiers != modifiers {
            self.modifiers = modifiers;
            self.raw_input
                .events
                .push(egui::Event::ModifiersChanged(modifiers));
        }
    }

    /// When set, frames that exceed `frame_budget` write a developer-shaming
    /// panic report and exit the process.
    pub fn set_frame_budget(&mut self, frame_budget: Option<Duration>) {
        self.frame_budget = frame_budget;
    }

    /// Real GPU `max_texture_dimension_2d` reported by the wgpu device.
    pub fn max_texture_side(&self) -> usize {
        self.max_texture_side
    }

    /// Call to update the screen ppp based on an up-to-date native ppp. This is
    /// how the app responds to native ppp changes, such as when the app is
    /// moved to a display with a different pixel density.
    pub fn set_native_pixels_per_point(&mut self, native: f32) {
        self.screen.pixels_per_point = native * self.context.zoom_factor();
    }

    pub fn pos_from_pixels(&self, x: f32, y: f32) -> egui::Pos2 {
        egui::Pos2 { x: x / self.screen.pixels_per_point, y: y / self.screen.pixels_per_point }
    }

    pub fn vec_from_pixels(&self, x: f32, y: f32) -> egui::Vec2 {
        egui::Vec2 { x: x / self.screen.pixels_per_point, y: y / self.screen.pixels_per_point }
    }

    pub fn pos_from_points(&self, x: f32, y: f32) -> egui::Pos2 {
        let z = self.context.zoom_factor();
        egui::Pos2 { x: x / z, y: y / z }
    }

    pub fn begin_frame(&mut self) {
        self.frame_start = Some(Instant::now());
        self.set_egui_screen();
        self.raw_input.time = Some(self.start_time.elapsed().as_secs_f64());
        self.context.begin_pass(self.raw_input.take());
    }

    /// Run a complete egui frame through [`egui::Context::run_pass`] so built-in
    /// plugins (`LabelSelectionState`, `DragAndDrop`, `CallbackPlugin`) run
    /// `on_begin_pass` / `on_end_pass` and multi-pass discards work.
    pub fn run_frame(&mut self, run_ui: impl FnMut(&egui::Context)) -> PreparedFrame {
        self.frame_start = Some(Instant::now());
        self.set_egui_screen();
        self.raw_input.time = Some(self.start_time.elapsed().as_secs_f64());
        let input = self.raw_input.take();
        let full_output = self.context.run_pass(input, run_ui);
        self.finish_frame(full_output)
    }

    pub fn prepare_frame(&mut self) -> PreparedFrame {
        let full_output = self.context.end_pass();
        self.finish_frame(full_output)
    }

    fn finish_frame(&mut self, full_output: egui::FullOutput) -> PreparedFrame {
        self.shame_slow_frame();

        // Update the screen ppp based on an up-to-date screen ppp from egui.
        // This is how the app responds to zoom factor changes, such as cmd+-,
        // cmd+=, or cmd+0. If the zoom factor changed this frame, the new zoom
        // factor was already used, so this value must be updated before using
        // self.screen for tesselation & render.
        self.screen.pixels_per_point = full_output.pixels_per_point;

        PreparedFrame {
            platform_output: full_output.platform_output,
            viewport_output: full_output.viewport_output,
            textures_delta: full_output.textures_delta,
            shapes: full_output.shapes,
            pixels_per_point: full_output.pixels_per_point,
        }
    }

    pub fn end_frame(&mut self) -> (PlatformOutput, OrderedViewportIdMap<ViewportOutput>) {
        let prepared = self.prepare_frame();
        let platform_output = prepared.platform_output.clone();
        let viewport_output = prepared.viewport_output.clone();
        self.render_prepared_frame(prepared);
        (platform_output, viewport_output)
    }

    pub fn render_prepared_frame(&mut self, prepared: PreparedFrame) {
        let size_in_pixels = self.screen.size_in_pixels;
        let pixels_per_point = self.screen.pixels_per_point;
        let context = self.context.clone();
        self.backend_mut().render_prepared_frame(
            &context,
            prepared,
            size_in_pixels,
            pixels_per_point,
        );
    }

    pub fn backend(&self) -> &RenderBackend<'w> {
        self.backend.as_ref().expect("renderer backend unavailable")
    }

    pub fn backend_mut(&mut self) -> &mut RenderBackend<'w> {
        self.backend.as_mut().expect("renderer backend unavailable")
    }

    /// used be android to transfer the backend to a render thread
    pub fn take_backend(&mut self) -> RenderBackend<'w> {
        self.backend.take().expect("renderer backend unavailable")
    }

    pub fn shame_slow_frame(&mut self) {
        let Some(frame_start) = self.frame_start.take() else {
            return;
        };
        let Some(budget) = self.frame_budget else {
            return;
        };
        let elapsed = frame_start.elapsed();
        if elapsed <= budget {
            return;
        }

        // The panic hook writes the report; exiting keeps the app from running on without its UI thread.
        let _ = std::panic::catch_unwind(|| frame_shame::frame_budget_destroyed(elapsed, budget));
        std::process::exit(101);
    }

    /// inspired by egui_wgpu::RenderState
    pub fn text_format(adapter: &Adapter, surface: &Surface<'w>) -> TextureFormat {
        egui_wgpu::preferred_framebuffer_format(&surface.get_capabilities(adapter).formats).unwrap()
    }

    /// inspired by egui_wgpu::RenderState
    fn text_alpha(adapter: &Adapter, surface: &Surface<'w>) -> CompositeAlphaMode {
        let supported_alpha_modes = surface.get_capabilities(adapter).alpha_modes;

        if supported_alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if supported_alpha_modes.contains(&wgpu::CompositeAlphaMode::PostMultiplied) {
            wgpu::CompositeAlphaMode::PostMultiplied
        } else {
            wgpu::CompositeAlphaMode::Auto
        }
    }

    fn set_egui_screen(&mut self) {
        use egui::{Pos2, Rect};

        self.raw_input.max_texture_side = Some(self.max_texture_side);
        self.raw_input.screen_rect = Some(Rect {
            min: Pos2::ZERO,
            max: Pos2::new(
                self.screen.size_in_pixels[0] as f32 / self.screen.pixels_per_point,
                self.screen.size_in_pixels[1] as f32 / self.screen.pixels_per_point,
            ),
        });
        if let Some(viewport) = self
            .raw_input
            .viewports
            .get_mut(&self.raw_input.viewport_id)
        {
            viewport.native_pixels_per_point =
                Some(self.screen.pixels_per_point / self.context.zoom_factor());
        }
    }

    async fn request_device(
        instance: &wgpu::Instance, surface: &wgpu::Surface<'_>,
    ) -> (wgpu::Adapter, wgpu::Device, wgpu::Queue) {
        let adapter = wgpu::util::initialize_adapter_from_env_or_default(instance, Some(surface))
            .await
            .expect("No suitable GPU adapters found on the system!");
        let res = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: None,
                required_features: adapter.features() - wgpu::Features::all_experimental_mask(),
                required_limits: adapter.limits(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: Default::default(),
                trace: Default::default(),
            })
            .await;
        match res {
            Err(err) => {
                panic!("request_device failed: {err:?}");
            }
            Ok((device, queue)) => (adapter, device, queue),
        }
    }
}

impl<'w> RenderBackend<'w> {
    // optimization to only create a new msaa texture when the output texture changes size or format, since creating a texture is expensive
    fn ensure_msaa_view(&mut self, output_texture: &wgpu::Texture) {
        let size = output_texture.size();
        let format = output_texture.format();
        let mip_level_count = output_texture.mip_level_count();
        let dimension = output_texture.dimension();

        let needs_recreate = self.msaa_texture.is_none()
            || self.msaa_view.is_none()
            || self.msaa_width != size.width
            || self.msaa_height != size.height
            || self.msaa_format != Some(format)
            || self.msaa_mip_level_count != mip_level_count
            || self.msaa_dimension != Some(dimension);

        if needs_recreate {
            let msaa_texture = self.device.create_texture(&TextureDescriptor {
                label: Some("msaa_texture"),
                size,
                mip_level_count,
                sample_count: self.sample_count,
                dimension,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let msaa_view = msaa_texture.create_view(&wgpu::TextureViewDescriptor::default());

            self.msaa_width = size.width;
            self.msaa_height = size.height;
            self.msaa_format = Some(format);
            self.msaa_mip_level_count = mip_level_count;
            self.msaa_dimension = Some(dimension);
            self.msaa_texture = Some(msaa_texture);
            self.msaa_view = Some(msaa_view);
        }
    }

    pub fn render_prepared_frame(
        &mut self, context: &egui::Context, prepared: PreparedFrame, size_in_pixels: [u32; 2],
        pixels_per_point: f32,
    ) {
        let screen = ScreenDescriptor { size_in_pixels, pixels_per_point };
        self.configure_surface(size_in_pixels);
        let paint_jobs = tessellate(context, prepared.shapes, prepared.pixels_per_point);

        // Applied even when the frame is dropped: later deltas build on these.
        let mut textures = prepared.textures_delta;
        for (id, image_deltas) in textures.set.drain() {
            for image_delta in &image_deltas {
                self.renderer
                    .update_texture(&self.device, &self.queue, id, image_delta);
            }
        }

        let output_frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                // This error occurs when the app is minimized on Windows.
                // Silently return here to prevent spamming the console with:
                // "The underlying surface has changed, and therefore the swap chain must be updated"
                self.free_textures(textures);
                return; // todo: could this be the source of a bug if some
                // response has a default value of true or something
            }
            // the window is hidden; there's nothing to draw into
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.free_textures(textures);
                return;
            }
            other => {
                let _ = writeln!(std::io::stderr(), "Dropped frame: {other:?}");
                self.free_textures(textures);
                return;
            }
        };
        let output_view = output_frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.ensure_msaa_view(&output_frame.texture);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("encoder") });

        self.renderer
            .update_buffers(&self.device, &self.queue, &mut encoder, &paint_jobs, &screen);

        // Record all render passes.
        {
            let msaa_view = self.msaa_view.as_ref().expect("msaa view should exist");
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: msaa_view,
                    depth_slice: None,
                    resolve_target: Some(&output_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            self.renderer
                .render(&mut pass.forget_lifetime(), &paint_jobs, &screen);
        }

        // Submit the commands.
        self.queue.submit(iter::once(encoder.finish()));

        // Redraw egui
        self.queue.present(output_frame);

        self.free_textures(textures);
    }

    fn free_textures(&mut self, mut textures: TexturesDelta) {
        for id in textures.free.drain() {
            self.renderer.free_texture(&id);
        }
    }

    fn configure_surface(&mut self, size_in_pixels: [u32; 2]) {
        let resized =
            size_in_pixels[0] != self.surface_width || size_in_pixels[1] != self.surface_height;
        let visible = size_in_pixels[0] * size_in_pixels[1] != 0;
        if resized && visible {
            let surface_config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: RendererState::text_format(&self.adapter, &self.surface),
                width: size_in_pixels[0],
                height: size_in_pixels[1],
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: RendererState::text_alpha(&self.adapter, &self.surface),
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
                color_space: Default::default(),
            };
            self.surface.configure(&self.device, &surface_config);
            self.surface_width = size_in_pixels[0];
            self.surface_height = size_in_pixels[1];
            self.msaa_texture = None;
            self.msaa_view = None;
            self.msaa_width = 0;
            self.msaa_height = 0;
            self.msaa_format = None;
            self.msaa_mip_level_count = 0;
            self.msaa_dimension = None;
        }
    }
}

fn tessellate(
    context: &egui::Context, shapes: Vec<ClippedShape>, pixels_per_point: f32,
) -> Vec<ClippedPrimitive> {
    context.tessellation_options_mut(|options| {
        options.feathering = false;
    });

    context.tessellate(shapes, pixels_per_point)
}
