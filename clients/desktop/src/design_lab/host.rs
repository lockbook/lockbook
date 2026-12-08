//! Native winit + wgpu window host for the standalone `design_lab` binary.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use egui::{FontDefinitions, Id, ViewportId};
use egui_wgpu_renderer::RendererState;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};
use workspace_rs::widgets::glyphon_cache::GlyphonCache;

use super::kit::elements;
use super::{DesignLabApp, snapshots};

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--snapshot") {
        let out_dir = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("design_lab_shots");
        // `--only <substr>` renders matching shots; `--saved` adds shots of
        // the pages being paired on, with the interactive lab's saved styles.
        let only = args
            .iter()
            .position(|a| a == "--only")
            .and_then(|i| args.get(i + 1))
            .map(String::as_str);
        let saved = args
            .iter()
            .any(|a| a == "--saved")
            .then(|| DesignLabApp::load_persisted())
            .flatten();
        // `--click x,y` and `--hover x,y` script the pointer, in points.
        let point = |flag: &str| {
            let raw = args
                .iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))?;
            let (x, y) = raw.split_once(',')?;
            Some(egui::pos2(x.trim().parse().ok()?, y.trim().parse().ok()?))
        };
        // `--keys ArrowDown,text:ser,Enter` plays keys after the click settles.
        let keys = args
            .iter()
            .position(|a| a == "--keys")
            .and_then(|i| args.get(i + 1))
            .map(|raw| {
                raw.split(',')
                    .filter_map(snapshots::ScriptedKey::parse)
                    .collect()
            })
            .unwrap_or_default();
        // `--height h` and `--page-scroll y` override a shot's window height
        // and where its page starts.
        let number = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))
                .and_then(|raw| raw.trim().parse::<f32>().ok())
        };
        // `--wheel x,y,dy` scrolls `dy` points with the pointer at `x,y`.
        let wheel = args
            .iter()
            .position(|a| a == "--wheel")
            .and_then(|i| args.get(i + 1))
            .and_then(|raw| {
                let mut parts = raw.split(',').map(|p| p.trim().parse::<f32>());
                let (x, y, dy) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
                Some((egui::pos2(x, y), dy))
            });
        let scripted = snapshots::ScriptedInput {
            click: point("--click"),
            hover: point("--hover"),
            wheel,
            keys,
            height: number("--height"),
            page_scroll: number("--page-scroll"),
        };
        snapshots::run_snapshots(Path::new(out_dir), only, saved.as_ref(), &scripted);
        return;
    }

    env_logger::init();
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("build event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut host = LabHost { state: None, proxy: event_loop.create_proxy() };
    event_loop.run_app(&mut host).expect("run design_lab");
}

#[derive(Debug)]
enum UserEvent {
    Repaint { when: Instant, pass: u64, viewport: ViewportId },
}

struct LabHost {
    state: Option<HostState>,
    proxy: EventLoopProxy<UserEvent>,
}

struct HostState {
    window: Arc<Window>,
    renderer: RendererState<'static>,
    egui_winit: egui_winit::State,
    app: DesignLabApp,
    next_repaint: Option<Instant>,
}

impl ApplicationHandler<UserEvent> for LabHost {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Lockbook Design Lab")
            .with_inner_size(LogicalSize::new(1180, 920));
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));

        let mut renderer = unsafe {
            RendererState::from_surface(
                wgpu::SurfaceTargetUnsafe::from_display_and_window(&window, &window).unwrap(),
            )
        };

        let mut fonts = FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        elements::register_phosphor_weights(&mut fonts);
        renderer.context.set_fonts(fonts);
        renderer
            .context
            .data_mut(|d| d.insert_temp(Id::unique("design_fonts_installed"), ()));
        egui_extras::install_image_loaders(&renderer.context);

        let font_system = workspace_rs::register_font_system(&renderer.context);
        let sample_count = renderer.backend().sample_count;
        let format =
            RendererState::text_format(&renderer.backend().adapter, &renderer.backend().surface);
        let backend = renderer.backend_mut();
        workspace_rs::register_render_callback_resources(
            &backend.device,
            &backend.queue,
            format,
            &mut backend.renderer,
            font_system,
            sample_count,
        );

        let proxy = self.proxy.clone();
        renderer.context.set_request_repaint_callback(move |info| {
            let _ = proxy.send_event(UserEvent::Repaint {
                when: Instant::now() + info.delay,
                pass: info.current_cumulative_pass_nr,
                viewport: info.viewport_id,
            });
        });

        let scale = window.scale_factor() as f32;
        let size = window.inner_size();
        renderer.set_native_pixels_per_point(scale);
        renderer.screen.size_in_pixels = [size.width, size.height];

        let egui_winit = egui_winit::State::new(
            renderer.context.clone(),
            renderer.context.viewport_id(),
            &window,
            Some(scale),
            window.theme(),
            None,
        );

        self.state = Some(HostState {
            window,
            renderer,
            egui_winit,
            app: DesignLabApp::load(),
            next_repaint: None,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(state) = &mut self.state else { return };
        let resp = state.egui_winit.on_window_event(&state.window, &event);
        if resp.repaint && !matches!(event, WindowEvent::RedrawRequested) {
            state.window.request_redraw();
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                state.renderer.screen.size_in_pixels = [size.width, size.height];
                state.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                state
                    .renderer
                    .set_native_pixels_per_point(scale_factor as f32);
                state.window.request_redraw();
            }
            WindowEvent::RedrawRequested => state.draw(),
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(state) = &mut self.state else { return };
        let UserEvent::Repaint { when, pass, viewport } = event;
        let cur = state.renderer.context.cumulative_pass_nr_for(viewport);
        if cur != pass && cur != pass + 1 {
            return;
        }
        state.next_repaint = Some(state.next_repaint.map_or(when, |old| old.min(when)));
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = &mut self.state else { return };
        match state.next_repaint {
            Some(deadline) if deadline <= Instant::now() => {
                state.next_repaint = None;
                state.window.request_redraw();
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            Some(deadline) => event_loop.set_control_flow(ControlFlow::WaitUntil(deadline)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

impl HostState {
    fn draw(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.renderer.screen.size_in_pixels = [size.width, size.height];
        self.renderer.raw_input = self.egui_winit.take_egui_input(&self.window);

        let glyphon = self
            .renderer
            .context
            .data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(Id::NULL));
        if let Some(cache) = &glyphon {
            cache.lock().unwrap().begin_frame();
        }
        let app = &mut self.app;
        let prepared = self.renderer.run_frame(|ctx| app.ui(ctx));
        if let Some(cache) = &glyphon {
            cache.lock().unwrap().end_frame();
        }

        let platform = prepared.platform_output.clone();
        self.renderer.render_prepared_frame(prepared);
        self.egui_winit
            .handle_platform_output(&self.window, platform);
    }
}
