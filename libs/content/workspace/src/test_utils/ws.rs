//! A workspace on an account at the local server, drawn frame by frame.

use egui::{Context, RawInput, Rect, pos2, vec2};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::file_metadata::FileType;
use web_time::{Duration, Instant};

use crate::tab::ExtendedInput as _;
use crate::tab::markdown_editor::input::Event;
use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};
use crate::workspace::Workspace;

pub struct TestWs {
    pub ws: Workspace,
    pub ctx: Context,
    pub size: egui::Vec2,
    /// The cursor the last frame asked for.
    pub cursor: egui::CursorIcon,
    /// Editor input for the next frame.
    pending: Vec<Event>,
}

pub fn test_lb() -> Lb {
    let core = crate::test_utils::in_memory_core();
    let name = format!("ws{}", Uuid::new_v4().simple())
        .chars()
        .take(30)
        .collect::<String>();
    core.create_account(&name, &api_url(), false).unwrap();
    core
}

/// An in-memory `Lb` account created against a 1-request local TCP stub so unit
/// tests that don't need server sync can always run without a live server.
pub fn offline_lb() -> Lb {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use lb_rs::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
    use lb_rs::model::wire::WireFormat;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
    let addr = listener.local_addr().unwrap();
    let stub = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp_bytes = WireFormat::CLIENT_DEFAULT
                .serialize(&Ok::<NewAccountResponse, ErrorWrapper<NewAccountError>>(
                    NewAccountResponse { last_synced: 1 },
                ))
                .unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                resp_bytes.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&resp_bytes);
            let _ = stream.flush();
        }
    });

    let core = crate::test_utils::in_memory_core();
    let name = format!("ws{}", Uuid::new_v4().simple())
        .chars()
        .take(30)
        .collect::<String>();
    core.create_account(&name, &format!("http://{addr}"), false)
        .unwrap();
    let _ = stub.join();
    core
}

fn api_url() -> String {
    std::env::var("API_URL").unwrap_or_else(|_| "http://localhost:8000".into())
}

pub fn test_ctx() -> Context {
    let ctx = Context::default();
    let mut fonts = egui::FontDefinitions::default();
    crate::register_fonts(&mut fonts);
    ctx.set_fonts(fonts);
    ctx.set_lb_theme(Theme::default(Mode::Light));
    crate::register_font_system(&ctx);
    ctx
}

impl TestWs {
    pub fn new() -> Self {
        Self::on(&test_lb())
    }

    /// A workspace backed by an offline in-memory account (no external server needed).
    pub fn offline() -> Self {
        Self::on(&offline_lb())
    }

    /// A workspace on `core`'s account.
    pub fn on(core: &Lb) -> Self {
        let ctx = test_ctx();
        let ws = Workspace::new(core, &ctx, false, None);
        Self { ws, ctx, size: vec2(800.0, 600.0), cursor: Default::default(), pending: vec![] }
    }

    /// Editor input, delivered with the next frame.
    pub fn push(&mut self, event: Event) {
        self.pending.push(event);
    }

    /// Another device on this workspace's account, synced.
    pub fn other_device(&self) -> Lb {
        let other = crate::test_utils::in_memory_core();
        let key = self.ws.core.export_account_private_key().unwrap();
        other.import_account(&key, Some(&api_url())).unwrap();
        other.sync().unwrap();
        other
    }

    /// A document at the root with `text`.
    pub fn doc(&mut self, name: &str, text: &str) -> Uuid {
        let root = self.ws.core.get_root().unwrap().id;
        let file = self
            .ws
            .create_file_at(root, name, FileType::Document, false)
            .unwrap();
        self.ws
            .core
            .write_document(file.id, text.as_bytes())
            .unwrap();
        file.id
    }

    pub fn frame(&mut self) -> crate::Response {
        self.frame_with(vec![])
    }

    pub fn frame_with(&mut self, events: Vec<egui::Event>) -> crate::Response {
        self.frame_at(None, events)
    }

    /// A frame `idle` seconds after the last, with `events`.
    pub fn frame_after(&mut self, idle: f64, events: Vec<egui::Event>) -> crate::Response {
        let time = self.ctx.input(|i| i.time) + idle;
        self.frame_at(Some(time), events)
    }

    fn frame_at(&mut self, time: Option<f64>, events: Vec<egui::Event>) -> crate::Response {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.size)),
            events,
            time,
            ..Default::default()
        };
        let mut out = None;
        let pending = std::mem::take(&mut self.pending);
        let mut full = self.ctx.run_pass(input, |ctx| {
            for event in &pending {
                ctx.push_markdown_event(event.clone());
            }
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| out = Some(self.ws.show(ui)))
            });
        });
        full.textures_delta.clear();
        self.cursor = full.platform_output.cursor_icon;
        out.unwrap()
    }

    /// Frames until no load or save of `id` is pending.
    pub fn idle(&mut self, id: Uuid) {
        let start = Instant::now();
        self.frame();
        while self.ws.tasks.busy(id) {
            assert!(start.elapsed() < Duration::from_secs(10), "{id} never went idle");
            std::thread::sleep(Duration::from_millis(2));
            self.frame();
        }
    }

    /// Frames until the current tab is settled.
    pub fn settle(&mut self) {
        let start = Instant::now();
        loop {
            self.frame();
            if self.ws.current_tab().is_none_or(|t| t.settled()) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "tab never settled");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
