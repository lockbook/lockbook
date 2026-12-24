//! Custom winit + wgpu host for the product shell.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Pos2, ViewportId};
use egui_wgpu_renderer::RendererState;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Icon, Window, WindowId};
use workspace_rs::tab::{ClipContent, ExtendedInput, ExtendedOutput as _};

use crate::settings::WindowGeometry;
use crate::{Output, ShellApp, WgpuLockbook};

struct App {
    state: Option<AppState>,
    proxy: EventLoopProxy<UserEvent>,
    /// Links that arrived before the window, opened once it exists.
    links: Vec<String>,
}

struct AppState {
    window: Arc<Window>,
    lb: WgpuLockbook<'static>,
    egui_winit: egui_winit::State,
    clipboard: arboard::Clipboard,
    /// The last gif copied, keyed by a hash of the pixels it put on the clipboard
    copied_gif: Option<(u64, Vec<u8>)>,
    pending_paste: bool,
    last_pointer_pos: Pos2,
    #[cfg(target_os = "macos")]
    primary_mouse_down: bool,
    modifiers: winit::keyboard::ModifiersState,
    close_requested: bool,
    #[cfg(target_os = "macos")]
    appkit_terminating: bool,
    next_repaint: Option<Instant>,
    /// Whether the input method is mid-composition, by its last preedit.
    composing: bool,
    /// Where the input method was last told the caret is.
    ime_rect: Option<egui::Rect>,
    #[cfg(target_os = "macos")]
    ime_snapshot_key: Option<crate::shell::MacosImeSnapshotKey>,
    /// Debounced window bounds write so resize/move drags never hit disk per frame.
    pending_geometry: Option<WindowGeometry>,
    geometry_save_at: Option<Instant>,
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }

        let icon_data = load_icon_data();
        let window_icon = icon_data
            .as_ref()
            .and_then(|i| Icon::from_rgba(i.rgba.clone(), i.width, i.height).ok());

        let saved_geometry = crate::Settings::read_from_file()
            .ok()
            .and_then(|s| s.window_geometry);
        let monitor_rects: Vec<(i32, i32, u32, u32)> = event_loop
            .available_monitors()
            .map(|m| {
                let scale = m.scale_factor();
                let pos = m.position().to_logical::<i32>(scale);
                let size = m.size().to_logical::<u32>(scale);
                (pos.x, pos.y, size.width, size.height)
            })
            .collect();
        let initial_size = saved_geometry
            .map(|g| LogicalSize::new(g.width.clamp(600, 10000), g.height.clamp(400, 10000)))
            .unwrap_or_else(|| LogicalSize::new(1300, 800));

        let mut window_attrs = Window::default_attributes()
            .with_title("Lockbook")
            .with_inner_size(initial_size)
            .with_window_icon(window_icon);

        if let Some(geom) = saved_geometry {
            if geometry_visible_on_monitors(geom, &monitor_rects) {
                window_attrs = window_attrs.with_position(LogicalPosition::new(geom.x, geom.y));
            }
            #[cfg(not(target_os = "macos"))]
            if geom.maximized {
                window_attrs = window_attrs.with_maximized(true);
            }
        }

        // Frameless product chrome: shell paints its own titlebar / controls.
        // macOS keeps native traffic lights over fullsize content.
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            window_attrs = window_attrs
                .with_fullsize_content_view(true)
                .with_titlebar_transparent(true)
                .with_title_hidden(true);
        }
        #[cfg(not(target_os = "macos"))]
        {
            window_attrs = window_attrs.with_decorations(false);
        }

        let window = Arc::new(
            event_loop
                .create_window(window_attrs)
                .expect("failed to create window"),
        );

        #[cfg(target_os = "macos")]
        if let Some(icon) = &icon_data {
            set_macos_app_icon(&icon.rgba, icon.width, icon.height);
        }

        #[cfg(target_os = "macos")]
        {
            crate::shell::macos_window::disable_automatic_titlebar_drag(window.as_ref());
            crate::shell::macos_window::pin_traffic_lights(window.as_ref());
            let ime_proxy = self.proxy.clone();
            crate::shell::macos_window::install_macos_ime_bridge(window.as_ref(), move || {
                let _ = ime_proxy.send_event(UserEvent::MacosImeReady);
            });
            let dnd_proxy = self.proxy.clone();
            crate::shell::macos_dnd::install_macos_dnd_bridge(window.as_ref(), move || {
                let _ = dnd_proxy.send_event(UserEvent::MacosExternalDrop);
            });
        }

        let mut lb = init_app(Arc::clone(&window));

        #[cfg(target_os = "macos")]
        {
            crate::components::set_system_accent_colors(
                &lb.renderer.context,
                crate::shell::macos_window::system_accent_colors(),
            );
            let accent_proxy = self.proxy.clone();
            crate::shell::macos_window::install_system_accent_observer(move || {
                let _ = accent_proxy.send_event(UserEvent::SystemAccentChanged);
            });
            let menu_proxy = self.proxy.clone();
            crate::shell::macos_menu::install_macos_menu(&lb.app.settings.keymap, move || {
                let _ = menu_proxy.send_event(UserEvent::MacosMenuCommand);
            });
        }

        let proxy = self.proxy.clone();
        lb.renderer
            .context
            .set_request_repaint_callback(move |info| {
                let when = Instant::now() + info.delay;
                let _ = proxy.send_event(UserEvent::RepaintRequested {
                    when,
                    cumulative_pass_nr: info.current_cumulative_pass_nr,
                    viewport_id: info.viewport_id,
                });
            });

        let scale_factor = window.scale_factor() as f32;
        let size = window.inner_size();
        lb.renderer.set_native_pixels_per_point(scale_factor);
        lb.renderer.screen.size_in_pixels = [size.width, size.height];

        let egui_winit = egui_winit::State::new(
            lb.renderer.context.clone(),
            lb.renderer.context.viewport_id(),
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(lb.renderer.max_texture_side()),
        );

        for url in self.links.drain(..) {
            lb.app.push(crate::shell::action::Action::OpenLink(url));
        }

        let clipboard = arboard::Clipboard::new().expect("failed to initialize clipboard");

        self.state = Some(AppState {
            window,
            lb,
            egui_winit,
            clipboard,
            copied_gif: None,
            pending_paste: false,
            last_pointer_pos: Pos2::ZERO,
            #[cfg(target_os = "macos")]
            primary_mouse_down: false,
            modifiers: Default::default(),
            close_requested: false,
            #[cfg(target_os = "macos")]
            appkit_terminating: false,
            next_repaint: None,
            composing: false,
            ime_rect: None,
            #[cfg(target_os = "macos")]
            ime_snapshot_key: None,
            pending_geometry: None,
            geometry_save_at: None,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let state = match &mut self.state {
            Some(s) => s,
            None => return,
        };

        #[cfg(target_os = "macos")]
        match &event {
            WindowEvent::MouseInput {
                button: winit::event::MouseButton::Left,
                state: btn_state,
                ..
            } => {
                state.primary_mouse_down = *btn_state == ElementState::Pressed;
            }
            WindowEvent::CursorMoved { position, .. } if state.primary_mouse_down => {
                let size = state.window.inner_size();
                let outside = position.x < 0.0
                    || position.y < 0.0
                    || position.x > size.width as f64
                    || position.y > size.height as f64;
                if outside && state.try_start_macos_drag_out() {
                    return;
                }
            }
            WindowEvent::CursorLeft { .. }
                if state.primary_mouse_down && state.try_start_macos_drag_out() =>
            {
                return;
            }
            _ => {}
        }

        if let WindowEvent::CursorMoved { position, .. } = &event {
            state.last_pointer_pos = Pos2::new(position.x as f32, position.y as f32);
        }
        if let WindowEvent::ModifiersChanged(modifiers) = &event {
            state.modifiers = modifiers.state();
        }

        if let WindowEvent::DroppedFile(path) = &event {
            let content = vec![ClipContent::Files(vec![path.clone()])];
            state
                .lb
                .renderer
                .context
                .push_event(workspace_rs::Event::Drop {
                    content,
                    position: state.last_pointer_pos,
                });
        }

        // fcitx5 on Wayland answers each caret report with an empty preedit,
        // and egui-winit answers each event with a caret report, so passing
        // them on outside a composition repaints every frame. They clear nothing.
        let mut idle_preedit = false;
        if let WindowEvent::Ime(ime) = &event {
            let empty = matches!(ime, winit::event::Ime::Preedit(text, _) if text.is_empty());
            idle_preedit = empty && !state.composing;
            state.composing =
                matches!(ime, winit::event::Ime::Preedit(text, _) if !text.is_empty());
        }

        // Host owns paste (text + images/files). Skip forwarding Cmd+V /
        // Key::Paste to egui-winit so it does not also emit Event::Paste.
        if is_paste_shortcut(state.modifiers, &event) {
            state.pending_paste = true;
            state.window.request_redraw();
        } else if !idle_preedit {
            let response = state.egui_winit.on_window_event(&state.window, &event);

            if response.repaint && !matches!(event, WindowEvent::RedrawRequested) {
                state.window.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                // Native file dialogs (NSOpenPanel) synthesize a window-close on
                // cancel. Ignore it while a picker is in flight.
                if crate::shell::native_file_dialog_open() {
                    return;
                }
                state.close_requested = true;
                state.window.request_redraw();
            }
            WindowEvent::Moved(_) => {
                state.note_window_geometry();
            }
            WindowEvent::Resized(size) => {
                state.lb.renderer.screen.size_in_pixels = [size.width, size.height];
                state.note_window_geometry();
                #[cfg(target_os = "macos")]
                {
                    let fs = crate::shell::macos_window::is_window_fullscreen(state.window.as_ref());
                    crate::shell::titlebar::set_macos_fullscreen(fs);
                    crate::shell::macos_window::pin_traffic_lights(state.window.as_ref());
                }
                // Nested WM_SIZE loop: paint now or the swapchain lags the HWND.
                #[cfg(target_os = "windows")]
                if size.width > 0 && size.height > 0 {
                    state.render(event_loop);
                }
                #[cfg(not(target_os = "windows"))]
                {
                    state.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                state
                    .lb
                    .renderer
                    .set_native_pixels_per_point(scale_factor as f32);
                state.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                state.render(event_loop);
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(state) = &mut self.state else {
            if let UserEvent::OpenLink(url) = event {
                self.links.push(url);
            }
            return;
        };
        match event {
            UserEvent::RepaintRequested { when, cumulative_pass_nr, viewport_id } => {
                let current_pass_nr = state
                    .lb
                    .renderer
                    .context
                    .cumulative_pass_nr_for(viewport_id);
                if current_pass_nr != cumulative_pass_nr
                    && current_pass_nr != cumulative_pass_nr + 1
                {
                    return;
                }
                state.next_repaint = Some(
                    state
                        .next_repaint
                        .map_or(when, |existing| existing.min(when)),
                );
            }
            UserEvent::OpenLink(url) => {
                state
                    .lb
                    .app
                    .push(crate::shell::action::Action::OpenLink(url));
                state.window.set_minimized(false);
                state.window.focus_window();
                state.window.request_redraw();
            }
            #[cfg(target_os = "macos")]
            UserEvent::MacosImeReady
            | UserEvent::MacosMenuCommand
            | UserEvent::MacosExternalDrop => {
                state.window.request_redraw();
            }
            #[cfg(target_os = "macos")]
            UserEvent::SystemAccentChanged => {
                crate::components::set_system_accent_colors(
                    &state.lb.renderer.context,
                    crate::shell::macos_window::system_accent_colors(),
                );
                state.window.request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = &mut self.state else { return };
        let now = Instant::now();
        if let Some(save_at) = state.geometry_save_at {
            if save_at <= now {
                state.flush_window_geometry();
            }
        }
        let repaint_deadline = match state.next_repaint {
            Some(deadline) if deadline <= now => {
                state.next_repaint = None;
                state.window.request_redraw();
                None
            }
            other => other,
        };
        let next_wakeup = match (repaint_deadline, state.geometry_save_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match next_wakeup {
            Some(deadline) => event_loop.set_control_flow(ControlFlow::WaitUntil(deadline)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

impl AppState {
    fn render(&mut self, _event_loop: &ActiveEventLoop) {
        let size = self.window.inner_size();
        if size.width > 0 && size.height > 0 {
            self.lb.renderer.screen.size_in_pixels = [size.width, size.height];
        }

        #[cfg(target_os = "macos")]
        {
            let fs = crate::shell::macos_window::is_window_fullscreen(self.window.as_ref());
            crate::shell::titlebar::set_macos_fullscreen(fs);
            crate::shell::macos_window::pin_traffic_lights(self.window.as_ref());
        }

        let mut raw_input = self.egui_winit.take_egui_input(&self.window);
        // Prepend deletions queued by `setMarkedText:selectedRange:replacementRange:`
        // (e.g. macOS Dictation revising an already-committed word) ahead of winit's
        // incoming `ImeEvent::Preedit` so the old word is removed before the new
        // preedit lands in both `MdEdit` and `lb-ui::controls::text_input`.
        #[cfg(target_os = "macos")]
        {
            let pre_deletes = crate::shell::macos_window::take_pending_pre_ime_deletes();
            if pre_deletes > 0 {
                raw_input.events.insert(
                    0,
                    egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
                        before_chars: pre_deletes,
                        after_chars: 0,
                    }),
                );
            }
        }
        // Drain external macOS `insertText:replacementRange:` commits (Emoji Picker,
        // Dictation, Press-and-Hold) right after `take_egui_input` so any `Preedit("")`
        // emitted by `unmarkText` lands immediately ahead of its `Commit` on this frame.
        #[cfg(target_os = "macos")]
        for insert in crate::shell::macos_window::take_pending_ime_inserts() {
            if insert.backspaces > 0 {
                raw_input
                    .events
                    .push(egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
                        before_chars: insert.backspaces,
                        after_chars: 0,
                    }));
            }
            if insert.text == "\n" || insert.text == "\r" {
                raw_input.events.push(egui::Event::Text("\n".into()));
            } else if !insert.text.is_empty() {
                raw_input
                    .events
                    .push(egui::Event::Ime(egui::ImeEvent::Commit(insert.text)));
            }
        }
        // Frameless chrome reads `viewport.maximized` to toggle restore. Without
        // this, the flag stays unset and double-click / caption max always send
        // Maximized(true). Skipped on macOS inside the helper (AppKit deadlock).
        {
            let info = raw_input
                .viewports
                .entry(raw_input.viewport_id)
                .or_default();
            egui_winit::update_viewport_info(info, &self.lb.renderer.context, &self.window, false);
        }

        // Drain macOS native menu bar commands (Quit, Edit, File, View, Help).
        #[cfg(target_os = "macos")]
        {
            let ctx = self.lb.renderer.context.clone();
            crate::shell::macos_menu::set_shortcut_capture_active(
                self.lb.app.is_capturing_shortcut(&ctx),
            );
            crate::shell::macos_menu::sync_menu_shortcuts(&self.lb.app.settings.keymap);
            for cmd in crate::shell::macos_menu::take_pending_menu_commands() {
                use crate::shell::macos_menu::MenuCommand as M;
                match cmd {
                    M::Quit => {
                        self.close_requested = true;
                    }
                    M::QuitFromAppKit => {
                        self.close_requested = true;
                        self.appkit_terminating = true;
                    }
                    M::Paste => {
                        self.pending_paste = true;
                    }
                    M::Copy => raw_input.events.push(egui::Event::Copy),
                    M::Cut => raw_input.events.push(egui::Event::Cut),
                    M::Undo => raw_input.events.push(egui::Event::Key {
                        key: egui::Key::Z,
                        physical_key: Some(egui::Key::Z),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    }),
                    M::Redo => raw_input.events.push(egui::Event::Key {
                        key: egui::Key::Z,
                        physical_key: Some(egui::Key::Z),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    }),
                    M::SelectAll => raw_input.events.push(egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: Some(egui::Key::A),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    }),
                    other => {
                        if self.lb.app.handle_macos_menu_command(other) {
                            self.close_requested = true;
                        }
                    }
                }
            }
        }

        // Drain non-file macOS drops (images / text dragged from Safari or other apps).
        #[cfg(target_os = "macos")]
        for drop in crate::shell::macos_dnd::take_pending_external_drops() {
            match drop {
                crate::shell::macos_dnd::MacosExternalDrop::Image { bytes, pos } => {
                    self.lb
                        .renderer
                        .context
                        .push_event(workspace_rs::Event::Drop {
                            content: vec![ClipContent::Image(bytes)],
                            position: pos,
                        });
                }
                crate::shell::macos_dnd::MacosExternalDrop::Text { text, .. } => {
                    raw_input.events.push(egui::Event::Paste(text));
                }
            }
        }

        // Images/files are not in egui's clipboard; text goes through arboard too.
        if self.pending_paste {
            self.pending_paste = false;
            if !self.handle_image_paste() {
                if let Ok(text) = self.clipboard.get_text() {
                    if !text.is_empty() {
                        raw_input.events.push(egui::Event::Paste(text));
                    }
                }
            }
        }

        if self.close_requested {
            if let Some(viewport) = raw_input.viewports.get_mut(&raw_input.viewport_id) {
                viewport.events.push(egui::ViewportEvent::Close);
            }
        }

        // Carry forward events queued during the previous frame — handle_paste
        // (called for ViewportCommand::RequestPaste from the right-click menu)
        // pushes Event::Paste(text) onto renderer.raw_input.events after
        // lb.frame() has already taken its input for the current frame.
        let mut carried = std::mem::take(&mut self.lb.renderer.raw_input.events);
        carried.append(&mut raw_input.events);
        raw_input.events = carried;

        self.lb.renderer.raw_input = raw_input;

        let Output { mut platform, viewport } = self.lb.frame();

        // The shell queues saves on every frame a close is requested; the
        // window closes once they're written.
        if self.close_requested {
            if self.lb.app.saves_settled() {
                self.flush_window_geometry();
                self.lb.app.shut_down_threads();
                #[cfg(target_os = "macos")]
                if self.appkit_terminating {
                    crate::shell::macos_menu::reply_application_should_terminate(true);
                    return;
                }
                std::process::exit(0);
            }
            self.window.request_redraw();
        }

        let mut chatgpt_links = Vec::new();
        for command in &platform.commands {
            match command {
                egui::OutputCommand::CopyText(text) => {
                    let _ = self.clipboard.set_text(text.clone());
                }
                egui::OutputCommand::CopyImage(image) => {
                    let bytes: Vec<u8> = image
                        .pixels
                        .iter()
                        .flat_map(|px| px.to_srgba_unmultiplied())
                        .collect();
                    self.copied_gif = self
                        .lb
                        .renderer
                        .context
                        .pop_copied_gif()
                        .map(|gif| (pixels_hash(&bytes), gif));
                    let _ = self.clipboard.set_image(arboard::ImageData {
                        width: image.width(),
                        height: image.height(),
                        bytes: std::borrow::Cow::Owned(bytes),
                    });
                }
                egui::OutputCommand::OpenUrl(open)
                    if crate::shell::chatgpt::parse_link(&open.url).is_some() =>
                {
                    chatgpt_links.push(open.url.clone());
                }
                _ => {}
            }
        }
        platform.commands.retain(|c| {
            !matches!(c, egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_))
                && !matches!(
                    c,
                    egui::OutputCommand::OpenUrl(open)
                        if crate::shell::chatgpt::parse_link(&open.url).is_some()
                )
        });
        if !chatgpt_links.is_empty() {
            for url in chatgpt_links {
                self.lb
                    .app
                    .push(crate::shell::action::Action::OpenLink(url));
            }
            self.window.request_redraw();
        }
        if let Some(copied) = self.lb.renderer.context.pop_copied_rendered() {
            let _ = self.clipboard.set_html(copied.html, Some(copied.plain));
        }

        let ime_rect = platform.ime.as_ref().map(|ime| ime.cursor_rect);
        #[cfg(target_os = "macos")]
        {
            crate::shell::macos_window::set_ime_allowed_hint(ime_rect.is_some());
            if ime_rect.is_some() {
                let ctx = self.lb.renderer.context.clone();
                if let Some(updated) =
                    self.lb.app.macos_ime_snapshot(&ctx, &mut self.ime_snapshot_key)
                {
                    crate::shell::macos_window::set_ime_text_snapshot(updated);
                }
            } else {
                self.ime_snapshot_key = None;
            }
        }
        self.egui_winit
            .handle_platform_output(&self.window, platform);
        #[cfg(target_os = "linux")]
        if ime_rect.is_some() && ime_rect != self.ime_rect {
            nudge_x11_ime(&self.window);
        }
        self.ime_rect = ime_rect;

        // Titlebar / shell chrome issues ViewportCommands (min/max/close/drag/resize).
        let mut actions: Vec<egui_winit::ActionRequested> = Vec::new();
        let mut info = egui::ViewportInfo::default();
        if let Some(vp) = viewport.values().next() {
            egui_winit::process_viewport_commands(
                &self.lb.renderer.context,
                &mut info,
                vp.commands.iter().cloned(),
                &self.window,
                &mut actions,
            );
            #[cfg(target_os = "linux")]
            if vp.commands.iter().any(|c| {
                matches!(
                    c,
                    egui::ViewportCommand::StartDrag | egui::ViewportCommand::BeginResize(_)
                )
            }) {
                self.end_press_taken_by_window_manager();
            }
        }

        if actions
            .iter()
            .any(|a| matches!(a, egui_winit::ActionRequested::Paste))
        {
            self.handle_paste();
        }

        if let Some(pos) =
            crate::shell::titlebar::take_window_menu_request(&self.lb.renderer.context)
        {
            self.window
                .show_window_menu(winit::dpi::LogicalPosition::new(pos.x as f64, pos.y as f64));
        }

        #[cfg(target_os = "macos")]
        if crate::shell::titlebar::take_titlebar_double_click(&self.lb.renderer.context) {
            crate::shell::macos_window::perform_titlebar_double_click(self.window.as_ref());
        }

        // Title (and other viewport cmds) make AppKit re-layout the titlebar
        // after paint — Back is a common trigger. Re-pin after those cmds.
        #[cfg(target_os = "macos")]
        crate::shell::macos_window::pin_traffic_lights(self.window.as_ref());

        if info
            .events
            .iter()
            .any(|e| matches!(e, egui::ViewportEvent::Close))
        {
            self.close_requested = true;
            self.window.request_redraw();
        }
    }

    fn handle_image_paste(&mut self) -> bool {
        if let Ok(paths) = self.clipboard.get().file_list() {
            let images: Vec<ClipContent> = paths
                .into_iter()
                .filter_map(|p| {
                    let bytes = std::fs::read(&p).ok()?;
                    image::guess_format(&bytes).ok()?;
                    Some(ClipContent::Image(bytes))
                })
                .collect();
            if !images.is_empty() {
                self.lb
                    .renderer
                    .context
                    .push_event(workspace_rs::Event::Paste {
                        content: images,
                        position: self.last_pointer_pos,
                    });
                return true;
            }
        }

        // Spreadsheets (Numbers, Excel, Sheets) place both tab/newline-separated
        // text and a rendered bitmap on the clipboard; prefer pasting the cells as text.
        if self
            .clipboard
            .get_text()
            .ok()
            .is_some_and(|t| is_tabular_clipboard_text(&t))
        {
            return false;
        }

        let Ok(img) = self.clipboard.get_image() else {
            return false;
        };
        // pixels we put there paste as the gif they came from
        if let Some((hash, gif)) = &self.copied_gif {
            if *hash == pixels_hash(&img.bytes) {
                let content = vec![ClipContent::Image(gif.clone())];
                self.lb
                    .renderer
                    .context
                    .push_event(workspace_rs::Event::Paste {
                        content,
                        position: self.last_pointer_pos,
                    });
                return true;
            }
        }
        let Some(rgba) =
            image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())
        else {
            return false;
        };
        let mut png_bytes = Vec::new();
        if rgba
            .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .is_err()
        {
            return false;
        }
        let content = vec![ClipContent::Image(png_bytes)];
        self.lb
            .renderer
            .context
            .push_event(workspace_rs::Event::Paste { content, position: self.last_pointer_pos });
        true
    }

    /// A window move or resize hands the held primary press to the window
    /// manager (`_NET_WM_MOVERESIZE`), which keeps its release. End the press
    /// in egui now, or egui holds the button down and swallows the next press.
    /// winit does the same on Windows at `WM_EXITSIZEMOVE`.
    #[cfg(target_os = "linux")]
    fn end_press_taken_by_window_manager(&mut self) {
        let ctx = &self.lb.renderer.context;
        let (latest, modifiers) = ctx.input(|i| (i.pointer.latest_pos(), i.modifiers));
        let Some(pos) = latest else {
            return;
        };
        let input = self.egui_winit.egui_input_mut();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        });
        self.window.request_redraw();
    }

    #[cfg(target_os = "macos")]
    fn try_start_macos_drag_out(&mut self) -> bool {
        let ctx = self.lb.renderer.context.clone();
        let Some((core, files)) = self.lb.app.macos_drag_out_files(&ctx) else {
            return false;
        };
        if !crate::shell::macos_dnd::begin_file_drag_out(self.window.as_ref(), core, files) {
            return false;
        }
        egui::DragAndDrop::clear_payload(&ctx);
        self.primary_mouse_down = false;
        // Release egui's held primary press because AppKit now owns the mouse session.
        let (latest, modifiers) = ctx.input(|i| (i.pointer.latest_pos(), i.modifiers));
        if let Some(pos) = latest {
            self.egui_winit
                .egui_input_mut()
                .events
                .push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                });
        }
        self.window.request_redraw();
        true
    }

    fn handle_paste(&mut self) {
        if self.handle_image_paste() {
            return;
        }
        if let Ok(text) = self.clipboard.get_text() {
            self.lb
                .renderer
                .raw_input
                .events
                .push(egui::Event::Paste(text));
        }
    }

    fn note_window_geometry(&mut self) {
        if self.window.is_minimized().unwrap_or(false) || self.window.fullscreen().is_some() {
            return;
        }
        let scale = self.window.scale_factor();
        let size = self.window.inner_size().to_logical::<u32>(scale);
        if size.width < 200 || size.height < 200 {
            return;
        }
        #[cfg(not(target_os = "macos"))]
        let maximized = self.window.is_maximized();
        #[cfg(target_os = "macos")]
        let maximized = false;

        let next = if maximized {
            let base = self
                .pending_geometry
                .or(self.lb.app.settings.window_geometry)
                .unwrap_or(WindowGeometry {
                    x: 100,
                    y: 100,
                    width: size.width,
                    height: size.height,
                    maximized: true,
                });
            WindowGeometry { maximized: true, ..base }
        } else {
            let Ok(pos) = self.window.outer_position() else {
                return;
            };
            let pos = pos.to_logical::<i32>(scale);
            WindowGeometry {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                maximized: false,
            }
        };

        if self.pending_geometry == Some(next)
            || (self.pending_geometry.is_none()
                && self.lb.app.settings.window_geometry == Some(next))
        {
            return;
        }
        self.pending_geometry = Some(next);
        self.geometry_save_at = Some(Instant::now() + Duration::from_millis(500));
    }

    fn flush_window_geometry(&mut self) {
        self.geometry_save_at = None;
        let Some(geom) = self.pending_geometry.take() else {
            return;
        };
        if self.lb.app.settings.window_geometry == Some(geom) {
            return;
        }
        self.lb.app.settings.window_geometry = Some(geom);
        let _ = self.lb.app.settings.to_file();
    }
}

/// True when the saved window's titlebar band overlaps at least one connected monitor
/// enough to remain reachable and draggable after display changes.
fn geometry_visible_on_monitors(geom: WindowGeometry, monitors: &[(i32, i32, u32, u32)]) -> bool {
    if monitors.is_empty() || geom.width < 200 || geom.height < 200 {
        return false;
    }
    let title_h = 40_i32;
    let win_left = geom.x;
    let win_right = geom.x.saturating_add(geom.width as i32);
    let win_top = geom.y;
    let win_bottom = geom.y.saturating_add(title_h);
    monitors.iter().any(|&(mx, my, mw, mh)| {
        let mon_right = mx.saturating_add(mw as i32);
        let mon_bottom = my.saturating_add(mh as i32);
        let overlap_x = win_right.min(mon_right) - win_left.max(mx);
        let overlap_y = win_bottom.min(mon_bottom) - win_top.max(my);
        overlap_x >= 80 && overlap_y >= 20
    })
}

fn is_tabular_clipboard_text(text: &str) -> bool {
    !text.is_empty() && (text.contains('\t') || text.contains('\n'))
}

fn is_paste_shortcut(modifiers: winit::keyboard::ModifiersState, event: &WindowEvent) -> bool {
    let WindowEvent::KeyboardInput { event, .. } = event else {
        return false;
    };
    if event.state != ElementState::Pressed {
        return false;
    }
    let command =
        if cfg!(target_os = "macos") { modifiers.super_key() } else { modifiers.control_key() };
    if !command {
        return false;
    }
    match &event.logical_key {
        winit::keyboard::Key::Character(c) if c.eq_ignore_ascii_case("v") => true,
        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Paste) => true,
        _ => false,
    }
}

fn init_app(window: Arc<Window>) -> WgpuLockbook<'static> {
    // Safety: window is kept alive in Arc for lifetime of app
    let renderer = unsafe {
        RendererState::from_surface(
            wgpu::SurfaceTargetUnsafe::from_display_and_window(&window, &window).unwrap(),
        )
    };

    init_with_renderer(renderer)
}

fn init_with_renderer(mut renderer: RendererState<'static>) -> WgpuLockbook<'static> {
    let app = ShellApp::default();
    workspace_rs::font::choose(
        app.settings.text_font.as_deref(),
        app.settings.code_font.as_deref(),
    );
    let mut fonts = egui::FontDefinitions::default();
    workspace_rs::register_fonts(&mut fonts);
    crate::components::kit::elements::register_phosphor_weights(&mut fonts);
    renderer.context.set_fonts(fonts);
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

    #[cfg(target_os = "macos")]
    crate::components::set_system_accent_colors(
        &renderer.context,
        crate::shell::macos_window::system_accent_colors(),
    );

    let mut lb = WgpuLockbook {
        renderer,
        queued_events: Default::default(),
        double_queued_events: Default::default(),
        app,
    };

    lb.frame();
    lb
}

#[derive(Debug)]
enum UserEvent {
    RepaintRequested {
        when: Instant,
        cumulative_pass_nr: u64,
        viewport_id: ViewportId,
    },
    /// A link another launch of the app handed over.
    OpenLink(String),
    /// External macOS `insertText:replacementRange:` text (Emoji Picker / Dictation) is ready.
    #[cfg(target_os = "macos")]
    MacosImeReady,
    /// A macOS native menu bar item (or `applicationShouldTerminate:`) fired.
    #[cfg(target_os = "macos")]
    MacosMenuCommand,
    /// macOS `NSSystemColorsDidChangeNotification` fired.
    #[cfg(target_os = "macos")]
    SystemAccentChanged,
    /// Non-file image or text was dropped onto the macOS window from another app.
    #[cfg(target_os = "macos")]
    MacosExternalDrop,
}

struct IconData {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
}

fn load_icon_data() -> Option<IconData> {
    let png_bytes = include_bytes!("../lockbook.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(IconData { rgba: img.into_raw(), width, height })
}

// `winit::Window::with_window_icon` is unsupported on macOS, so we set the dock
// / app-switcher icon directly via `NSApplication.setApplicationIconImage`.
#[cfg(target_os = "macos")]
fn set_macos_app_icon(rgba: &[u8], width: u32, height: u32) {
    use objc2::ClassType as _;
    use objc2_app_kit::{NSApplication, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage};
    use objc2_foundation::NSSize;

    unsafe extern "C" {
        static NSApp: Option<&'static NSApplication>;
    }

    let mut bytes = rgba.to_vec();

    unsafe {
        let Some(app) = NSApp else {
            log::debug!("NSApp is null; skipping app icon");
            return;
        };

        let Some(image_rep) = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            [bytes.as_mut_ptr()].as_mut_ptr(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (width * 4) as isize,
            32,
        ) else {
            log::warn!("failed to create NSBitmapImageRep for app icon");
            return;
        };

        let app_icon =
            NSImage::initWithSize(NSImage::alloc(), NSSize::new(width as f64, height as f64));
        app_icon.addRepresentation(&image_rep);
        app.setApplicationIconImage(Some(&app_icon));
    }
}

/// Workaround: winit 0.30 applies an IME caret move on X11 only while handling
/// an X event, which a repaint isn't, so after a click the input method waits
/// for the mouse to move. A no-op message to our own window is that event.
/// Remove once winit applies IME requests without one.
#[cfg(target_os = "linux")]
fn nudge_x11_ime(window: &Window) {
    use std::sync::OnceLock;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask};
    use x11rb::rust_connection::RustConnection;
    static CONN: OnceLock<Option<RustConnection>> = OnceLock::new();

    let Ok(handle) = window.window_handle() else { return };
    let xwindow = match handle.as_raw() {
        RawWindowHandle::Xlib(h) => h.window as u32,
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return, // Wayland applies it right away
    };
    let Some(conn) = CONN.get_or_init(|| x11rb::connect(None).ok().map(|(conn, _)| conn)) else {
        return;
    };
    let event = ClientMessageEvent::new(32, xwindow, AtomEnum::NONE, [0u32; 5]);
    let _ = conn.send_event(false, xwindow, EventMask::NO_EVENT, event);
    let _ = conn.flush();
}

#[cfg(target_os = "linux")]
fn x11_dpi_configured() -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    (|| -> Option<bool> {
        let (conn, screen_num) = x11rb::connect(None).ok()?;

        let xsettings_atom = conn
            .intern_atom(false, format!("_XSETTINGS_S{screen_num}").as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let xsettings_owner = conn
            .get_selection_owner(xsettings_atom)
            .ok()?
            .reply()
            .ok()?
            .owner;
        if xsettings_owner != x11rb::NONE {
            return Some(true);
        }

        let root = conn.setup().roots.get(screen_num)?.root;
        let reply = conn
            .get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        let resources = String::from_utf8_lossy(&reply.value);
        Some(resources_declare_xft_dpi(&resources))
    })()
    .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn resources_declare_xft_dpi(resources: &str) -> bool {
    resources
        .lines()
        .filter_map(|line| line.split_once(':'))
        .any(|(key, value)| key.trim() == "Xft.dpi" && !value.trim().is_empty())
}

/// Opens the product shell at the `lb://` link it was launched with, if any,
/// or hands that link to the app already open.
pub fn run() {
    let link = std::env::args()
        .skip(1)
        .find(|a| a.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("lb:")));
    if let Some(url) = &link {
        if crate::link_inbox::send(url) {
            return;
        }
    }
    env_logger::init();

    let config = lb::model::core_config::Config::ui_config("egui");
    lb::service::logging::init(&config).expect("install lockbook logging");
    crate::perf::install_exit_flush();

    let mut builder = EventLoop::<UserEvent>::with_user_event();

    #[cfg(target_os = "linux")]
    {
        // winit's Wayland backend doesn't deliver file drag-and-drop events. Default to X11
        // unless the user has opted in via settings (or set WINIT_UNIX_BACKEND).
        use winit::platform::x11::EventLoopBuilderExtX11;

        if std::env::var_os("WINIT_X11_SCALE_FACTOR").is_none() && !x11_dpi_configured() {
            // SAFETY: set before event loop; single-threaded main.
            unsafe {
                std::env::set_var("WINIT_X11_SCALE_FACTOR", "1");
            }
        }

        let allow_wayland = crate::Settings::read_from_file()
            .map(|s| s.allow_wayland)
            .unwrap_or(false);

        if !allow_wayland && std::env::var_os("WINIT_UNIX_BACKEND").is_none() {
            builder.with_x11();
        }
    }

    let event_loop = builder.build().expect("failed to create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();
    crate::link_inbox::listen(move |url| {
        let _ = proxy.send_event(UserEvent::OpenLink(url));
    });
    let links = link.into_iter().collect();
    let mut app = App { state: None, proxy: event_loop.create_proxy(), links };
    event_loop.run_app(&mut app).expect("event loop failed");
}

fn pixels_hash(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_visibility_rejects_disconnected_monitors_and_keeps_reachable_windows() {
        let monitors = [(0, 0, 2056, 1329)];
        let on_screen =
            WindowGeometry { x: 100, y: 80, width: 1300, height: 800, maximized: false };
        assert!(geometry_visible_on_monitors(on_screen, &monitors));

        // Window previously on an unplugged external display to the right.
        let off_right =
            WindowGeometry { x: 2200, y: 100, width: 1300, height: 800, maximized: false };
        assert!(!geometry_visible_on_monitors(off_right, &monitors));

        // Slightly hanging off the left edge, titlebar still easily reachable.
        let partial =
            WindowGeometry { x: -200, y: 20, width: 1000, height: 700, maximized: false };
        assert!(geometry_visible_on_monitors(partial, &monitors));

        // Titlebar pushed completely below monitor bottom.
        let below =
            WindowGeometry { x: 100, y: 1320, width: 1000, height: 700, maximized: false };
        assert!(!geometry_visible_on_monitors(below, &monitors));
    }

    #[test]
    fn tabular_clipboard_text_detects_spreadsheet_cells_only() {
        assert!(is_tabular_clipboard_text("a\tb\nc\td"));
        assert!(is_tabular_clipboard_text("col1\tcol2"));
        assert!(is_tabular_clipboard_text("row1\nrow2"));
        assert!(!is_tabular_clipboard_text("single word"));
        assert!(!is_tabular_clipboard_text(""));
    }
}
