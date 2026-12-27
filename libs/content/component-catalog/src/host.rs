//! Runs the catalog in a window, or offscreen for PNGs.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Context, FontDefinitions, Vec2, ViewportId, vec2};
use egui_wgpu_renderer::RendererState;
use lb_ui::color::{Accent, Contrast, Seed};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};
use workspace_rs::preview::host::HeadlessHost;
use workspace_rs::style::typography::install_text_styles;

use crate::app::Catalog;

const SIZE: Vec2 = vec2(1360.0, 900.0);

fn install(ctx: &Context) {
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = Vec2::ZERO;
        install_text_styles(style);
    });
}

pub fn window() {
    let events = EventLoop::with_user_event().build().expect("event loop");
    let mut host = Host { proxy: events.create_proxy(), open: None };
    events.run_app(&mut host).expect("run");
}

struct Host {
    proxy: EventLoopProxy<Instant>,
    open: Option<Open>,
}

struct Open {
    window: Arc<Window>,
    renderer: RendererState<'static>,
    input: egui_winit::State,
    catalog: Catalog,
    repaint_at: Option<Instant>,
}

impl ApplicationHandler<Instant> for Host {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.open.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Lockbook Component Catalog")
            .with_inner_size(LogicalSize::new(SIZE.x, SIZE.y));
        let window = Arc::new(events.create_window(attrs).expect("window"));
        // Safety: the window outlives its surface; `Open` holds both
        let mut renderer = unsafe {
            RendererState::from_surface(
                wgpu::SurfaceTargetUnsafe::from_display_and_window(&window, &window).unwrap(),
            )
        };
        let mut fonts = FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        renderer.context.set_fonts(fonts);
        install(&renderer.context);
        let font_system = workspace_rs::register_font_system(&renderer.context);
        let samples = renderer.backend().sample_count;
        let format =
            RendererState::text_format(&renderer.backend().adapter, &renderer.backend().surface);
        let backend = renderer.backend_mut();
        workspace_rs::register_render_callback_resources(
            &backend.device,
            &backend.queue,
            format,
            &mut backend.renderer,
            font_system,
            samples,
        );
        let proxy = self.proxy.clone();
        renderer.context.set_request_repaint_callback(move |info| {
            let _ = proxy.send_event(Instant::now() + info.delay);
        });
        let scale = window.scale_factor() as f32;
        renderer.set_native_pixels_per_point(scale);
        let input = egui_winit::State::new(
            renderer.context.clone(),
            ViewportId::ROOT,
            &window,
            Some(scale),
            window.theme(),
            Some(renderer.backend().device.limits().max_texture_dimension_2d as usize),
        );
        self.open =
            Some(Open { window, renderer, input, catalog: Catalog::default(), repaint_at: None });
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(open) = &mut self.open else { return };
        if open.input.on_window_event(&open.window, &event).repaint {
            open.window.request_redraw();
        }
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Resized(_) => open.window.request_redraw(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => open
                .renderer
                .set_native_pixels_per_point(scale_factor as f32),
            WindowEvent::RedrawRequested => open.draw(),
            _ => {}
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, at: Instant) {
        if let Some(open) = &mut self.open {
            open.repaint_at = Some(open.repaint_at.map_or(at, |sooner| sooner.min(at)));
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let Some(open) = &mut self.open else { return };
        let flow = match open.repaint_at {
            Some(at) if at <= Instant::now() => {
                open.repaint_at = None;
                open.window.request_redraw();
                ControlFlow::Wait
            }
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        };
        events.set_control_flow(flow);
    }
}

impl Open {
    fn draw(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.renderer.screen.size_in_pixels = [size.width, size.height];
        self.renderer.raw_input = self.input.take_egui_input(&self.window);
        let catalog = &mut self.catalog;
        let frame = self.renderer.run_frame(|ctx| {
            workspace_rs::font::poll(ctx);
            catalog.show(ctx);
        });
        let platform = frame.platform_output.clone();
        self.renderer.render_prepared_frame(frame);
        self.input.handle_platform_output(&self.window, platform);
    }
}

/// The color page for every theme and contrast, and for every accent.
pub fn shots(dir: &Path) {
    std::fs::create_dir_all(dir).expect("create output directory");
    let mut host = HeadlessHost::new(vec2(1360.0, 1980.0), 1.5);
    install(&host.ctx);
    let mut shoot = |name: String, theme: usize, accent: Accent, contrast: Contrast| {
        let mut catalog = Catalog { theme, accent, contrast, ..Default::default() };
        // measure, start animations, then land them
        for _ in 0..4 {
            host.frame(Duration::from_secs(1), vec![], |ctx| catalog.show(ctx));
        }
        let path = dir.join(format!("{name}.png"));
        host.image().save(&path).expect("save");
        println!("{}", path.display());
    };
    for (i, (name, seed)) in Seed::ALL.into_iter().enumerate() {
        shoot(name.into(), i, seed.accent, Contrast::Standard);
        shoot(format!("{name}-high"), i, seed.accent, Contrast::High);
    }
    for accent in Accent::ALL {
        let name = match accent {
            Accent::Mono => "Mono",
            Accent::Hue(hue) => hue.name(),
        };
        shoot(format!("accent-{name}"), 0, accent, Contrast::Standard);
    }
}
