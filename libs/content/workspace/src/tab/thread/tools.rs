use std::borrow::Cow;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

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

use crate::file_cache::{FileCache, FilesExt as _};
use crate::mcp::{Grant, Mcp, Outcome, Scope, Wants, normalize};
use crate::resolvers::local_file::local_embed;

const PDF_MAX: usize = 8 * 1024 * 1024;
const PICTURE_PIXELS: f32 = 1024.0 * 1024.0;

#[derive(Clone)]
pub struct ThreadTools {
    lb: Lb,
    files: Arc<RwLock<FileCache>>,
    thread: Uuid,
    mcp: Arc<Mutex<Mcp>>,
}

impl ThreadTools {
    pub fn new(lb: Lb, files: Arc<RwLock<FileCache>>, thread: Uuid) -> Self {
        let mcp = Arc::new(Mutex::new(Mcp::new(lb.clone(), Scope::default()).with_thread(thread)));
        Self { lb, files, thread, mcp }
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
            crate::mcp::http::listen(move |message| tools.serve_http(message, read_only))
        })
    }

    pub fn serve(&self, message: &Value) -> Option<Value> {
        let message = self.followed(message);
        self.scoped().handle(&message)
    }

    pub fn serve_http(&self, message: &Value, read_only: bool) -> Option<Value> {
        let message = self.followed(message);
        self.scoped()
            .handle_with(&message, read_only.then_some(lb_thread::allowed_read_only))
    }

    pub fn wants(&self, message: &Value) -> Option<Wants> {
        let message = self.followed(message);
        self.scoped().wants(&message)
    }

    /// A call to read a link the thread has, as one to read the file it leads to. Paths are from
    /// the root in every tool, and links are from the thread.
    fn followed<'a>(&self, message: &'a Value) -> Cow<'a, Value> {
        let read = message["method"] == "tools/call" && message["params"]["name"] == "read";
        let path = message["params"]["arguments"]["path"].as_str();
        let Some(link) = path.filter(|path| read && !path.starts_with('/')) else {
            return Cow::Borrowed(message);
        };
        if self.lb.get_by_path(&normalize(link)).is_ok() {
            return Cow::Borrowed(message);
        }
        let Some(file) = self.follow(link) else { return Cow::Borrowed(message) };
        let mut message = message.clone();
        message["params"]["arguments"]["path"] = format!("lb://{file}").into();
        Cow::Owned(message)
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
            *mcp = Mcp::new(self.lb.clone(), Scope::default()).with_thread(self.thread);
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
        let (Ok(account), Ok((_, bytes))) =
            (self.lb.get_account(), self.lb.read_thread(self.thread))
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

    fn look(&self, path: &str) -> Result<String, String> {
        if is_pdf(path) {
            let kb = self.pdf(path)?.len().div_ceil(1024);
            return Ok(format!("{path} is a PDF, {kb} KB."));
        }
        let picture = self.pixels(path)?;
        Ok(format!("{path} is a picture, {} by {}.", picture.width(), picture.height()))
    }

    fn pdf(&self, path: &str) -> Result<Vec<u8>, String> {
        let bytes = self.mcp().bytes(path)?;
        if bytes.len() > PDF_MAX {
            let mb = bytes.len() / (1024 * 1024);
            return Err(format!("{path} is {mb} MB, too large to show"));
        }
        Ok(bytes)
    }

    fn pixels(&self, path: &str) -> Result<DynamicImage, String> {
        let bytes = self.mcp().bytes(path)?;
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
}

impl Serving for ThreadTools {
    fn follow(&self, link: &str) -> Option<Uuid> {
        let (file, _) = self.files.read().unwrap().locate_link(link, self.thread)?;
        Some(file)
    }

    fn embeds(&self, text: &str) -> Vec<String> {
        crate::links::embeds(text)
    }

    fn local_embed(&self, link: &str) -> Option<(String, Vec<u8>)> {
        local_embed(link)
    }

    fn handle(&self, message: Value) -> Option<Value> {
        self.serve(&message)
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
        let path = call.args.get("path").and_then(Value::as_str);
        if let Some(path) = path.filter(|path| call.name == "read" && lb_chat::shown(path)) {
            return match self.look(path) {
                Ok(text) => ToolOutcome::ok(text),
                Err(text) => ToolOutcome::err(text),
            };
        }
        match self.mcp().call(&call.name, &call.args) {
            Outcome::Done { text, ok } => ToolOutcome::Done { text, ok },
            Outcome::Abort { text } => ToolOutcome::Abort { text },
        }
    }

    fn wants(&mut self, call: &Call) -> Option<Wanted> {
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
    use lb_rs::model::file::ShareMode;
    use lb_rs::model::thread::{Body, Buffer, Line};
    use serde_json::json;

    use super::*;
    use crate::test_utils::ws::test_lb;

    fn thread_tools(lb: &Lb, thread: Uuid) -> ThreadTools {
        let files = Arc::new(RwLock::new(FileCache::new(lb).unwrap()));
        ThreadTools::new(lb.clone(), files, thread)
    }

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
        let mut tools = thread_tools(&lb, id);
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
        let tools = thread_tools(&lb, thread.id);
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
        assert_eq!(names, ["search", "read", "list", "request_access"]);
    }

    #[test]
    fn a_link_in_the_thread_can_be_read() {
        let lb = test_lb().creating_attachments();
        let thread = lb.create_at_path("/home/talk.thread").unwrap();
        let file = lb.create_attachment(&thread.id, "a plot.svg").unwrap();
        let file = file.unwrap();
        lb.write_document(file.id, b"<svg></svg>").unwrap();
        write(&lb, "/away/secret.md", "secret");
        let tools = thread_tools(&lb, thread.id);
        let read = |path: &str| {
            let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                "name": "read", "arguments": { "path": path },
            }});
            tools.serve(&call).unwrap()["result"]["isError"] == false
        };
        let name = file.name.replace(' ', "%20");
        assert!(read(&format!("talk-attachments/{name}")));
        assert!(read(&format!("older-name/{name}")));
        assert!(!read("talk-attachments/gone.svg"));
        // a link doesn't get past what the agent was given
        assert!(!read("../away/secret.md"));
    }

    #[test]
    fn mcp_drops_previous_scope_when_the_thread_is_deleted() {
        let lb = test_lb();
        let thread = lb.create_at_path("/home/talk.thread").unwrap();
        write(&lb, "/home/n.md", "n");
        let tools = thread_tools(&lb, thread.id);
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
                service_tier: None,
                from: None,
            },
        });
        let transcript = String::from_utf8(said.serialize()).unwrap();
        write(&lb, "/home/talk.thread", &transcript);
        write(&lb, "/home/other.thread", &transcript);
        write(&lb, "/home/todo.md", "zebra crossing");
        let own = lb.get_by_path("/home/talk.thread").unwrap();
        let mut tools = thread_tools(&lb, own.id);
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
        let mut tools = thread_tools(&lb, own.id);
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

    /// Someone sent only the thread has no path to its attachments, and can have a file of their
    /// own where a link to one would lead.
    #[test]
    fn a_link_reaches_the_threads_attachments() {
        let (owner, friend) = (test_lb().creating_attachments(), test_lb());
        let thread = owner.create_at_path("/home/talk.thread").unwrap().id;
        let shot = owner.create_attachment(&thread, "a.png").unwrap().unwrap();
        let name = friend.get_account().unwrap().username.clone();
        owner.share_file(thread, &name, ShareMode::Write).unwrap();
        owner.sync().unwrap();
        friend.sync().unwrap();
        friend
            .create_link_at_path("/home/talk.thread", thread)
            .unwrap();
        let theirs = format!("/home/talk-attachments/{}", shot.name);
        friend.create_at_path(&theirs).unwrap();

        for lb in [&owner, &friend] {
            let tools = thread_tools(lb, thread);
            for folder in ["talk-attachments", "../old"] {
                let link = format!("{folder}/{}", shot.name);
                assert_eq!(tools.follow(&link), Some(shot.id), "{link}");
            }
            assert_eq!(tools.follow("talk-attachments/a.png"), None);
        }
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
        let mut tools = thread_tools(&lb, own.id);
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
}
