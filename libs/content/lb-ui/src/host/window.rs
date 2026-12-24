//! Native winit + wgpu windowed host for any [`ThreePhaseApp`].

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{CursorIcon, FontDefinitions, Id, LayerId, Order, Rect, ViewportId};
use egui_wgpu_renderer::RendererState;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};
use crate::glyphon_cache::GlyphonCache;

use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, earliest_time};
use crate::host::{FrameTelemetry, ThreePhaseApp};
use crate::tokens::register_icon_fonts;

pub struct WindowConfig {
    pub title: &'static str,
    pub width: f64,
    pub height: f64,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self { title: "Lockbook Component Library", width: 1320.0, height: 860.0 }
    }
}

/// Launch a native desktop window running `app` through strict 3-phase frames.
pub fn run<A: ThreePhaseApp + 'static>(app: A, config: WindowConfig) {
    let _ = env_logger::try_init();
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("build event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut host = WindowHost {
        config,
        pending_app: Some(app),
        state: None,
        proxy: event_loop.create_proxy(),
    };
    event_loop.run_app(&mut host).expect("run lb-ui window");
}

#[derive(Debug)]
enum UserEvent {
    Repaint { when: Instant, pass: u64, viewport: ViewportId },
}

struct WindowHost<A: ThreePhaseApp> {
    config: WindowConfig,
    pending_app: Option<A>,
    state: Option<HostState<A>>,
    proxy: EventLoopProxy<UserEvent>,
}

struct HostState<A: ThreePhaseApp> {
    window: Arc<Window>,
    renderer: RendererState<'static>,
    egui_winit: egui_winit::State,
    app: A,
    last_layout: Option<A::Layout>,
    last_viewport: Option<Rect>,
    layout_valid_until: Option<f64>,
    has_pending_input: bool,
    last_cursor: Option<CursorIcon>,
    kb_focus_visible: bool,
    next_repaint: Option<Instant>,
}

impl<A: ThreePhaseApp + 'static> ApplicationHandler<UserEvent> for WindowHost<A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.config.title)
            .with_inner_size(LogicalSize::new(self.config.width, self.config.height));
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));

        let mut renderer = unsafe {
            RendererState::from_surface(
                wgpu::SurfaceTargetUnsafe::from_display_and_window(&window, &window).unwrap(),
            )
        };

        let mut fonts = FontDefinitions::default();
        crate::register_fonts(&mut fonts);
        register_icon_fonts(&mut fonts);
        renderer.context.set_fonts(fonts);

        let font_system = crate::register_font_system(&renderer.context);
        let sample_count = renderer.backend().sample_count;
        let format =
            RendererState::text_format(&renderer.backend().adapter, &renderer.backend().surface);
        let backend = renderer.backend_mut();
        crate::register_render_callback_resources(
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
            Some(renderer.max_texture_side()),
        );

        self.state = Some(HostState {
            window,
            renderer,
            egui_winit,
            app: self.pending_app.take().expect("app taken once"),
            last_layout: None,
            last_viewport: None,
            layout_valid_until: None,
            has_pending_input: true,
            last_cursor: None,
            kb_focus_visible: false,
            next_repaint: None,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(state) = &mut self.state else { return };
        let is_input_event = matches!(
            event,
            WindowEvent::CursorMoved { .. }
                | WindowEvent::CursorLeft { .. }
                | WindowEvent::CursorEntered { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::PinchGesture { .. }
                | WindowEvent::KeyboardInput { .. }
                | WindowEvent::ModifiersChanged(_)
                | WindowEvent::Ime(_)
                | WindowEvent::Focused(_)
                | WindowEvent::Touch(_)
        );
        if is_input_event {
            state.has_pending_input = true;
        }
        let resp = state.egui_winit.on_window_event(&state.window, &event);
        if (resp.repaint || is_input_event) && !matches!(event, WindowEvent::RedrawRequested) {
            state.window.request_redraw();
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                state.renderer.screen.size_in_pixels = [size.width, size.height];
                state.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                state.renderer.set_native_pixels_per_point(scale_factor as f32);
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

impl<A: ThreePhaseApp> HostState<A> {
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
        let last_layout = &mut self.last_layout;
        let last_viewport = &mut self.last_viewport;
        let layout_valid_until = &mut self.layout_valid_until;
        let has_pending_input = &mut self.has_pending_input;
        let last_cursor = &mut self.last_cursor;
        let kb_focus_visible = &mut self.kb_focus_visible;

        let prepared = self.renderer.run_frame(|ctx| {
            crate::font::poll(ctx);
            let viewport = ctx.content_rect();
            let now = ctx.input(|i| i.time);

            // ── Phase 1: Input (ONLY on real input events) ───────────────
            let ran_input = *has_pending_input || last_layout.is_none();
            *has_pending_input = false;
            let (effects, input_us) = if ran_input {
                let t0 = Instant::now();
                let frame_input = FrameInput::from_egui(ctx, viewport.size(), *kb_focus_visible);
                *kb_focus_visible = frame_input.keyboard_focus_visible;
                let eff = app.handle_input(last_layout.as_ref(), &frame_input);
                *last_cursor = eff.cursor;
                if let Some(text) = &eff.clipboard_copy {
                    ctx.copy_text(text.clone());
                }
                (eff, t0.elapsed().as_micros() as u32)
            } else {
                (FrameEffects::default(), 0)
            };

            if let Some(cursor) = *last_cursor {
                ctx.set_cursor_icon(cursor);
            }

            // ── Phase 2: Measure & Layout (skipped on paint-only frames!) ─
            let app_ref: &A = app;
            let viewport_changed = *last_viewport != Some(viewport);
            let layout_due = layout_valid_until.is_some_and(|at| now >= at);
            let need_layout = ran_input || last_layout.is_none() || viewport_changed || layout_due;
            let layout_us = if need_layout {
                let t1 = Instant::now();
                let m = MeasureCtx::new(ctx, now);
                let lay = app_ref.layout(viewport, &m);
                *layout_valid_until = m.valid_until();
                *last_layout = Some(lay);
                *last_viewport = Some(viewport);
                t1.elapsed().as_micros() as u32
            } else {
                0
            };

            // ── Phase 3: Paint (pure &app, &layout evaluated at `now`) ───
            let t2 = Instant::now();
            let painter =
                ctx.layer_painter(LayerId::new(Order::Background, Id::unique("lb_ui_root")));
            painter.rect_filled(viewport, 0.0, app_ref.clear_color());
            let mut paint_ctx = PaintCtx::new(painter, now);
            if let Some(layout) = last_layout.as_ref() {
                app_ref.paint(layout, &mut paint_ctx);
            }
            let paint_us = t2.elapsed().as_micros() as u32;
            let paint_stats = paint_ctx.stats;

            // Schedule next redraw strictly from `valid_until` (Foundry draw model).
            let mut next_redraw = earliest_time(*layout_valid_until, paint_ctx.valid_until);
            if effects.needs_repaint {
                next_redraw = earliest_time(next_redraw, Some(now));
            }
            if let Some(at) = next_redraw {
                if at <= now {
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(0.001)));
                }
            }

            app.on_frame_telemetry(FrameTelemetry { input_us, layout_us, paint_us, paint_stats });
        });

        if let Some(cache) = &glyphon {
            cache.lock().unwrap().end_frame();
        }

        let platform = prepared.platform_output.clone();
        self.renderer.render_prepared_frame(prepared);
        self.egui_winit.handle_platform_output(&self.window, platform);
    }
}
