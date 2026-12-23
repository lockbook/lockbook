use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};
use lb_chat::{Call, Media, PDF, ToolOutcome, ToolSchema, Tools};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::thread::{Body, Buffer};
use lb_thread::{Access, Serve, Serving, Wanted};
use resvg::{tiny_skia, usvg};
use serde_json::Value;

use crate::mcp::{Grant, Mcp, Outcome, Scope, Wants};

const PDF_MAX: usize = 8 * 1024 * 1024;
const PICTURE_PIXELS: f32 = 1024.0 * 1024.0;

#[derive(Clone)]
pub struct ThreadTools {
    lb: Lb,
    thread: Uuid,
    host_roots: Vec<PathBuf>,
    mcp: Arc<Mutex<Mcp>>,
}

impl ThreadTools {
    pub fn new(lb: Lb, thread: Uuid) -> Self {
        let mcp = Arc::new(Mutex::new(Mcp::new(lb.clone(), Scope::default()).with_thread(thread)));
        Self { lb, thread, host_roots: Vec::new(), mcp }
    }

    /// Confines the local-file `attach` MCP tool to the given host directory root(s).
    /// Leaving this empty (the default, used by cloud `lb_chat`) disables `attach` completely.
    pub fn with_host_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.host_roots = roots.clone();
        self.mcp().set_host_roots(roots);
        self
    }

    pub fn mcp(&self) -> MutexGuard<'_, Mcp> {
        self.mcp
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn into_serve(self) -> Serve {
        let direct = self.clone();
        Serve::with(direct).with_http(move |read_only| {
            let tools = self.clone();
            crate::mcp::http::listen_concurrent(move |message| tools.serve_http(message, read_only))
        })
    }

    pub fn serve(&self, message: &Value) -> Option<Value> {
        self.scoped().handle(message)
    }

    pub fn serve_http(&self, message: &Value, read_only: bool) -> Option<Value> {
        let ro_fn: Option<fn(&str, &Value) -> bool> =
            read_only.then_some(lb_thread::allowed_read_only as fn(&str, &Value) -> bool);
        let concurrent_ok = match message.get("method").and_then(Value::as_str) {
            Some("ping" | "initialize" | "tools/list") => true,
            Some("tools/call") => message
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .is_some_and(Mcp::is_read_only_tool),
            _ => false,
        };
        if concurrent_ok {
            let scope = self.scoped().scope().clone();
            let mut snapshot = Mcp::new(self.lb.clone(), scope)
                .with_thread(self.thread)
                .with_host_roots(self.host_roots.clone());
            snapshot.handle_with(message, ro_fn)
        } else {
            self.scoped().handle_with(message, ro_fn)
        }
    }

    pub fn wants(&self, message: &Value) -> Option<Wants> {
        self.scoped().wants(message)
    }

    // Refresh and dispatch under the same lock. A deleted or inaccessible
    // thread must never keep the previous request's scope.
    fn scoped(&self) -> MutexGuard<'_, Mcp> {
        let mut mcp = self.mcp();
        let scope = self
            .lb
            .get_file_by_id(self.thread)
            .and_then(|file| self.lb.get_path_by_id(file.parent))
            .map(|folder| self.scope(&folder))
            .unwrap_or_default();
        if scope.working_dir().is_some() {
            mcp.rescope(scope);
        } else {
            *mcp = Mcp::new(self.lb.clone(), Scope::default())
                .with_thread(self.thread)
                .with_host_roots(self.host_roots.clone());
        }
        mcp
    }

    fn scope(&self, working_dir: &str) -> Scope {
        if self.lb.get_path_by_id(self.thread).is_err() {
            return Scope::default();
        }
        self.grants()
            .iter()
            .fold(Scope::new(working_dir), Scope::with_grant)
    }

    fn grants(&self) -> Vec<Grant> {
        let (Ok(account), Ok(bytes)) = (self.lb.get_account(), self.lb.read_document(self.thread))
        else {
            return Vec::new();
        };
        let by = account.username.clone();
        let thread = Buffer::new(&bytes);
        let granted = thread.lines().filter_map(|line| match &line.body {
            Body::Grant { path, write } if line.by == by => {
                Some(Grant { path: path.clone(), write: *write })
            }
            _ => None,
        });
        granted.collect()
    }

    fn pdf(&self, path: &str) -> Result<Vec<u8>, String> {
        pdf_with(&mut self.mcp(), path)
    }

    fn pixels(&self, path: &str) -> Result<DynamicImage, String> {
        pixels_with(&mut self.mcp(), path)
    }
}

fn look_with(mcp: &mut Mcp, path: &str) -> Result<String, String> {
    if is_pdf(path) {
        let kb = pdf_with(mcp, path)?.len().div_ceil(1024);
        return Ok(format!("{path} is a PDF, {kb} KB."));
    }
    let picture = pixels_with(mcp, path)?;
    Ok(format!("{path} is a picture, {} by {}.", picture.width(), picture.height()))
}

fn pdf_with(mcp: &mut Mcp, path: &str) -> Result<Vec<u8>, String> {
    let bytes = mcp.bytes(path)?;
    if bytes.len() > PDF_MAX {
        let mb = bytes.len() / (1024 * 1024);
        return Err(format!("{path} is {mb} MB, too large to show"));
    }
    Ok(bytes)
}

fn pixels_with(mcp: &mut Mcp, path: &str) -> Result<DynamicImage, String> {
    let bytes = mcp.bytes(path)?;
    let unreadable = || format!("{path} could not be read as a picture");
    if !path.to_lowercase().ends_with(".svg") {
        return image::load_from_memory(&bytes).map_err(|_| unreadable());
    }
    let tree = usvg::Tree::from_data(&bytes, &Default::default()).map_err(|_| unreadable())?;
    let size = tree.size();
    let scale = (PICTURE_PIXELS / (size.width() * size.height()))
        .sqrt()
        .min(4.0);
    let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or_else(unreadable)?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let png = pixmap.encode_png().map_err(|_| unreadable())?;
    image::load_from_memory(&png).map_err(|_| unreadable())
}

fn dispatch_call(mcp: &mut Mcp, call: &Call) -> ToolOutcome {
    if call.name == "attach" {
        return ToolOutcome::err(
            "attach is not available in Lockbook cloud chat (no local filesystem access)",
        );
    }
    let path = call.args.get("path").and_then(Value::as_str);
    if let Some(path) = path.filter(|path| call.name == "read" && lb_chat::shown(path)) {
        return match look_with(mcp, path) {
            Ok(text) => ToolOutcome::ok(text),
            Err(text) => ToolOutcome::err(text),
        };
    }
    match mcp.call(&call.name, &call.args) {
        Outcome::Done { text, ok } => ToolOutcome::Done { text, ok },
        Outcome::Abort { text } => ToolOutcome::Abort { text },
    }
}

impl Serving for ThreadTools {
    fn handle(&self, message: Value) -> Option<Value> {
        self.serve(&message)
    }

    fn handle_read_only(&self, message: Value) -> Option<Value> {
        self.serve_http(&message, true)
    }

    fn wants(&self, message: &Value) -> Option<Wanted> {
        ThreadTools::wants(self, message).map(wanted)
    }
}

impl Tools for ThreadTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        self.mcp()
            .schemas()
            .into_iter()
            .filter(|s| s.name != "attach" && s.name != lb_chat::codemode::TOOL_NAME)
            .map(|s| ToolSchema {
                name: s.name,
                description: s.description,
                parameters: s.parameters,
            })
            .collect()
    }

    fn prepare(&mut self, working_dir: &str) {
        self.mcp().rescope(self.scope(working_dir));
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        let mut mcp = self.mcp();
        dispatch_call(&mut mcp, call)
    }

    fn is_concurrent_safe(&self, call: &Call) -> bool {
        call.name != "attach" && Mcp::is_read_only_tool(&call.name)
    }

    fn call_async(
        &mut self, call: &Call,
    ) -> Option<Pin<Box<dyn Future<Output = ToolOutcome> + Send + 'static>>> {
        if call.name == "attach" || !self.is_concurrent_safe(call) {
            return None;
        }
        let scope = self.mcp().scope().clone();
        let lb = self.lb.clone();
        let thread = self.thread;
        let call = call.clone();
        Some(Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut mcp = Mcp::new(lb, scope).with_thread(thread);
                dispatch_call(&mut mcp, &call)
            })
            .await
            .unwrap_or_else(|err| ToolOutcome::err(format!("tool task failed: {err}")))
        }))
    }

    fn wants(&mut self, call: &Call) -> Option<Wanted> {
        if call.name == "attach" {
            return None;
        }
        self.mcp().wants_call(&call.name, &call.args).map(wanted)
    }

    fn instructions(&mut self, working_dir: &str) -> Vec<(String, String)> {
        self.prepare(working_dir);
        self.mcp().guidance()
    }

    fn thread(&mut self) -> Option<String> {
        self.mcp().whereabouts()
    }

    fn media(&mut self, path: &str) -> Option<Media> {
        if is_pdf(path) {
            let data = STANDARD.encode(self.pdf(path).ok()?);
            return Some(Media { mime: PDF.into(), data });
        }
        let mut picture = self.pixels(path).ok()?;
        let pixels = (picture.width() * picture.height()) as f32;
        if pixels > PICTURE_PIXELS {
            let scale = (PICTURE_PIXELS / pixels).sqrt();
            let (w, h) = (picture.width() as f32 * scale, picture.height() as f32 * scale);
            picture = picture.resize(w as u32, h as u32, FilterType::Triangle);
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mime = if picture.color().has_alpha() {
            picture.write_to(&mut bytes, ImageFormat::Png).ok()?;
            "image/png"
        } else {
            let opaque = DynamicImage::ImageRgb8(picture.to_rgb8());
            opaque.write_to(&mut bytes, ImageFormat::Jpeg).ok()?;
            "image/jpeg"
        };
        Some(Media { mime: mime.into(), data: STANDARD.encode(bytes.into_inner()) })
    }
}

fn wanted(wants: Wants) -> Wanted {
    let access = |grants: Vec<Grant>| {
        let to = |Grant { path, write }| Access { path, write };
        grants.into_iter().map(to).collect()
    };
    Wanted { asks: wants.asks, grants: access(wants.grants), folders: access(wants.folders) }
}

fn is_pdf(path: &str) -> bool {
    path.to_lowercase().ends_with(".pdf")
}

#[cfg(test)]
mod tests {
    use lb_rs::model::thread::{Body, Buffer, Line};
    use serde_json::json;

    use super::*;
    use crate::test_utils::ws::test_lb;

    fn write(lb: &Lb, path: &str, text: &str) {
        let file = lb.create_at_path(path).unwrap();
        lb.write_document(file.id, text.as_bytes()).unwrap();
    }

    fn call(tools: &mut ThreadTools, name: &str, args: Value) -> ToolOutcome {
        tools.call(&Call { id: "c".into(), name: name.into(), args, echo: None })
    }

    fn done(outcome: ToolOutcome) -> (String, bool) {
        match outcome {
            ToolOutcome::Done { text, ok } => (text, ok),
            ToolOutcome::Abort { text } => panic!("unexpected abort: {text}"),
        }
    }

    #[test]
    fn the_agent_is_told_which_thread_it_is_in_and_knows_it_by_its_link() {
        let lb = test_lb();
        let id = lb.create_at_path("/home/talk.thread").unwrap().id;
        let mut tools = ThreadTools::new(lb.clone(), id);
        tools.prepare("/home/");
        assert!(tools.schemas().iter().all(|s| s.name != "current_thread"));
        let told = |tools: &ThreadTools| {
            let hello = json!({"id": 0, "method": "initialize", "params": {}});
            let reply = tools.serve(&hello).unwrap();
            reply["result"]["instructions"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let link = format!("lb://{id}");
        let said = told(&tools);
        assert!(said.contains("the Lockbook thread /home/talk.thread.") && said.contains(&link));
        assert_eq!(tools.thread(), tools.mcp().whereabouts());
        assert!(tools.thread().unwrap().contains(&link));

        lb.rename_file(&id, "renamed.thread").unwrap();
        assert!(told(&tools).contains("the Lockbook thread /home/renamed.thread."));
        let moved = json!({"path": link, "to": "/home/talks/renamed.thread"});
        assert!(done(call(&mut tools, "move", moved)).1);
        assert_eq!(lb.get_path_by_id(id).unwrap(), "/home/talks/renamed.thread");
        assert!(done(call(&mut tools, "read", json!({"path": link}))).1);
    }

    #[test]
    fn read_only_mcp_limits_advertised_tools() {
        let lb = test_lb();
        let thread = lb.create_at_path("/home/talk.thread").unwrap();
        let tools = ThreadTools::new(lb.clone(), thread.id);
        let rpc = |method: &str, params: Value, read_only: bool| {
            let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            tools.serve_http(&request, read_only).unwrap()["result"].clone()
        };
        let hello = rpc("initialize", json!({}), true);
        assert!(
            hello["instructions"]
                .as_str()
                .unwrap()
                .contains("read only")
        );
        let list = rpc("tools/list", json!({}), true);
        let names: Vec<_> = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        #[cfg(not(target_family = "wasm"))]
        assert_eq!(names, ["run_script", "request_access"]);
        #[cfg(target_family = "wasm")]
        assert_eq!(names, ["search", "read", "list", "request_access"]);
    }

    #[test]
    fn mcp_drops_previous_scope_when_the_thread_is_deleted() {
        let lb = test_lb();
        let thread = lb.create_at_path("/home/talk.thread").unwrap();
        write(&lb, "/home/n.md", "n");
        let tools = ThreadTools::new(lb.clone(), thread.id);
        let read = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "read", "arguments": {"path": "/home/n.md"},
        }});
        assert_eq!(tools.serve_http(&read, false).unwrap()["result"]["isError"], false);
        tools
            .mcp()
            .grant(Grant { path: "/other/".into(), write: true });
        lb.delete_file(&thread.id).unwrap();
        assert_eq!(tools.serve_http(&read, false).unwrap()["result"]["isError"], true);
        assert!(tools.mcp().scope().writable_paths().is_empty());
        let ask = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "request_access", "arguments": {"path": "/home/", "reason": "test"},
        }});
        assert_eq!(tools.serve_http(&ask, false).unwrap()["result"]["isError"], true);
        assert!(tools.mcp().asked().is_none());
    }

    #[test]
    fn a_thread_is_a_file_its_agent_can_read_and_move_but_not_change() {
        let lb = test_lb();
        let mut said = Buffer::default();
        said.push(Line {
            id: Uuid::new_v4(),
            ts: 0,
            by: "u".into(),
            device: "d".into(),
            body: Body::Start {
                turn: Uuid::new_v4(),
                prompt: "zebra crossing".into(),
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                from: None,
            },
        });
        let transcript = String::from_utf8(said.serialize()).unwrap();
        write(&lb, "/home/talk.thread", &transcript);
        write(&lb, "/home/other.thread", &transcript);
        write(&lb, "/home/todo.md", "zebra crossing");
        let own = lb.get_by_path("/home/talk.thread").unwrap();
        let mut tools = ThreadTools::new(lb.clone(), own.id);
        tools.prepare("/home/");

        let listed = "other.thread\ntalk.thread\ntodo.md";
        assert_eq!(done(call(&mut tools, "list", json!({}))).0, listed);
        let (hits, _) = done(call(&mut tools, "search", json!({"query": "zebra"})));
        assert_eq!(hits, "/home/todo.md\n  zebra crossing");
        for path in ["/home/talk.thread", "/home/other.thread"] {
            let (text, ok) = done(call(&mut tools, "read", json!({ "path": path })));
            assert!(ok && text.contains("zebra crossing"), "{text}");
            let edit = json!({"path": path, "old": "zebra", "new": "horse"});
            let (text, ok) = done(call(&mut tools, "edit", edit));
            assert!(!ok && text.contains("a thread's contents can't be edited"), "{text}");
            let unthreaded = json!({"path": path, "to": "/home/plain.md"});
            let (text, ok) = done(call(&mut tools, "move", unthreaded));
            assert!(!ok && text.contains("can't change a file's extension"), "{text}");
        }
        let (text, ok) = done(call(&mut tools, "create", json!({"path": "/home/new.thread"})));
        assert!(!ok && text.contains("you can't create a thread"), "{text}");
        let onto = json!({"path": "/home/todo.md", "to": "/home/new.thread"});
        let (text, ok) = done(call(&mut tools, "move", onto));
        assert!(!ok && text.contains("can't change a file's extension"), "{text}");
        assert_eq!(lb.read_document(own.id).unwrap(), transcript.as_bytes());

        let renamed = json!({"path": "/home/talk.thread", "to": "/home/zebras.thread"});
        assert!(done(call(&mut tools, "move", renamed)).1);
        assert_eq!(lb.get_path_by_id(own.id).unwrap(), "/home/zebras.thread");
        assert!(done(call(&mut tools, "delete", json!({"path": "/home/other.thread"}))).1);
        assert_eq!(done(call(&mut tools, "list", json!({}))).0, "todo.md\nzebras.thread");
    }

    #[test]
    fn a_picture_is_read_as_its_size_and_shown_small() {
        let lb = test_lb();
        let own = lb.create_at_path("/home/talk.thread").unwrap();
        let put = |path: &str, bytes: &[u8]| {
            let file = lb.create_at_path(path).unwrap();
            lb.write_document(file.id, bytes).unwrap();
        };
        let mut photo = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2000, 1500)
            .write_to(&mut photo, image::ImageFormat::Png)
            .unwrap();
        put("/home/photo.png", &photo.into_inner());
        put("/home/fake.png", b"not a picture");
        put("/away/photo.png", b"");
        let drawing = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><rect width="10" height="10"/></svg>"#;
        put("/home/drawing.svg", drawing.as_bytes());
        let mut tools = ThreadTools::new(lb.clone(), own.id);
        tools.prepare("/home/");

        let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/photo.png"})));
        assert!(ok && text.contains("is a picture, 2000 by 1500"), "{text}");
        let shown = tools.media("/home/photo.png").unwrap();
        let bytes = STANDARD.decode(&shown.data).unwrap();
        let small = image::load_from_memory(&bytes).unwrap();
        assert_eq!(shown.mime, "image/jpeg");
        assert!(small.width() * small.height() <= 1024 * 1024 && small.width() > 1000);

        assert!(tools.media("/home/drawing.svg").is_some());
        let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/fake.png"})));
        assert!(!ok && text.contains("could not be read as a picture"), "{text}");
        assert!(tools.media("/away/photo.png").is_none());

        put("/home/paper.pdf", b"%PDF-1.4 and so on");
        let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/paper.pdf"})));
        assert!(ok && text.contains("is a PDF"), "{text}");
        let sent = tools.media("/home/paper.pdf").unwrap();
        assert_eq!(sent.mime, "application/pdf");
        assert_eq!(STANDARD.decode(&sent.data).unwrap(), b"%PDF-1.4 and so on");
    }

    #[test]
    fn what_the_user_granted_in_the_thread_is_within_reach() {
        let lb = test_lb();
        let me = lb.get_account().unwrap().username.clone();
        let granted = |by: &str, path: &str, write: bool| Line {
            id: Uuid::new_v4(),
            ts: 0,
            by: by.into(),
            device: "d".into(),
            body: Body::Grant { path: path.into(), write },
        };
        let mut said = Buffer::default();
        said.push(granted(&me, "/plans", false));
        said.push(granted("someone-else", "/private", true));
        said.push(granted(&me, "/home/.secret", true));
        write(&lb, "/home/talk.thread", &String::from_utf8(said.serialize()).unwrap());
        write(&lb, "/plans/q1.md", "ship threads");
        write(&lb, "/private/diary.md", "dear diary");
        write(&lb, "/home/.secret/key.md", "k");
        let own = lb.get_by_path("/home/talk.thread").unwrap();
        let mut tools = ThreadTools::new(lb.clone(), own.id);
        tools.prepare("/home/");

        let read = |tools: &mut ThreadTools, path: &str| {
            done(call(tools, "read", json!({ "path": path })))
        };
        assert_eq!(read(&mut tools, "/plans/q1.md"), ("ship threads".into(), true));
        let edit = json!({"path": "/plans/q1.md", "old": "ship", "new": "sink"});
        let (text, ok) = done(call(&mut tools, "edit", edit));
        assert!(!ok && text.contains("read only"), "{text}");
        assert!(!read(&mut tools, "/private/diary.md").1);
        assert!(!read(&mut tools, "/home/.secret/key.md").1);

        let mut said = Buffer::new(&lb.read_document(own.id).unwrap());
        said.push(granted(&me, "/plans/", true));
        lb.write_document(own.id, &said.serialize()).unwrap();
        tools.prepare("/home/");
        let edit = json!({"path": "/plans/q1.md", "old": "ship", "new": "land"});
        assert!(done(call(&mut tools, "edit", edit)).1);
    }

    #[test]
    fn cloud_chat_tools_hide_and_reject_attach() {
        let lb = test_lb();
        let own = lb.create_at_path("/home/talk.thread").unwrap();
        let mut tools = ThreadTools::new(lb.clone(), own.id);
        tools.prepare("/home/");

        assert!(
            tools.schemas().iter().all(|s| s.name != "attach"),
            "attach must be hidden from cloud chat schemas"
        );
        let attach_call = Call {
            id: "a1".into(),
            name: "attach".into(),
            args: json!({ "path": "/etc/passwd" }),
            echo: None,
        };
        assert!(!tools.is_concurrent_safe(&attach_call));
        assert!(tools.call_async(&attach_call).is_none());
        assert!(Tools::wants(&mut tools, &attach_call).is_none());
        let (text, ok) = done(tools.call(&attach_call));
        assert!(!ok && text.contains("attach"), "expected attach rejection, got: {text}");
    }
}
