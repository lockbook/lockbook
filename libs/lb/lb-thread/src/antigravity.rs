use crate::claude::{OUTPUT_MAX, PATCH_MAX, REPORT_MAX, TEXT_MAX, head, one_line, tail, title};
use crate::harness::{
    Approval, Frame, Lifecycle, Model, Picture, Session, Shot, Spawn, Stream, TaskBegan, TaskEnded,
    Turned,
};
use crate::host::refusal;
use crate::process::Process;
use crate::render::DECLINED;
use crate::{Asked, Error, HttpMcp, Serve, TOOLS, allowed_read_only};
use lb_rs::model::thread::{Detail, Item, TaskKind, TaskStatus};
use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use uuid::Uuid;

pub(crate) const HARNESS: &str = "antigravity";

const SHAKE: Duration = Duration::from_secs(60);
const EFFORT_ORDER: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

pub(crate) struct Running {
    process: Process,
    outbox: Option<UnboundedSender<String>>,
    stdout: Lines<BufReader<ChildStdout>>,
    fresh: bool,
    machine: Machine,
    mcp: Option<HttpMcp>,
}

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
    if !spawn.dir.is_dir() {
        return Err(Error::Antigravity(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let full_access = spawn.permission_mode == Some("full-access");
    let mut running = start(&spawn.opts.antigravity, spawn.dir, full_access)?;
    match running.begin(&spawn).await {
        Ok(()) => Ok(running),
        Err(err) => {
            let stderr = running.finish(Duration::ZERO).await;
            let left = tail(&stderr, 2_000).0;
            Err(match err {
                Error::Antigravity(why) if why.is_empty() && !left.is_empty() => {
                    Error::Antigravity(left)
                }
                Error::Antigravity(why) if why.is_empty() => {
                    Error::Antigravity("Antigravity exited before the turn began.".into())
                }
                err => err,
            })
        }
    }
}

fn start(agy: &Path, dir: &Path, full_access: bool) -> Result<Running, Error> {
    let mut command = Command::new(agy);
    command.current_dir(dir).args(["acp", "--stdio"]);
    if full_access {
        command.arg("--dangerously-skip-permissions");
    }
    let (process, mut stdin, stdout) = Process::spawn(command)
        .map_err(|err| Error::Antigravity(format!("couldn't start {}: {err}", agy.display())))?;
    let (outbox, mut lines) = unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    Ok(Running {
        process,
        outbox: Some(outbox),
        stdout: BufReader::new(stdout).lines(),
        fresh: false,
        machine: Machine::new(dir.to_string_lossy().into_owned()),
        mcp: None,
    })
}

pub async fn models(agy: &Path) -> Result<Vec<Model>, Error> {
    let dir = std::env::temp_dir();
    let mut running = start(agy, &dir, false)?;
    let listed = async {
        running.handshake().await?;
        let cwd = dir.to_string_lossy().into_owned();
        let begun = running
            .call("session/new", json!({"cwd": cwd, "mcpServers": []}))
            .await?;
        if let Some(session) = begun.get("sessionId").and_then(Value::as_str) {
            let _ = running
                .call("session/close", json!({"sessionId": session}))
                .await;
        }
        Ok(parse_models(&begun))
    }
    .await;
    running.finish(Duration::ZERO).await;
    listed
}

impl Running {
    async fn begin(&mut self, spawn: &Spawn<'_>) -> Result<(), Error> {
        let http = self.handshake().await?;
        let (acp_mode, read_only) = permission_mode(spawn.permission_mode);
        self.machine.read_only = read_only;

        let mut mcp_servers = Vec::new();
        let mut system_append = String::new();
        if let Some(listen) = spawn.opts.serve.as_ref().and_then(|s| s.http.as_ref()) {
            if !http {
                return Err(Error::Antigravity(
                    "This version of Antigravity doesn't advertise HTTP MCP support. Update agy to use Lockbook tools.".into(),
                ));
            }
            let server = listen(read_only).map_err(|err| {
                Error::Antigravity(format!("Couldn't start Lockbook's local MCP server: {err}"))
            })?;
            mcp_servers.push(json!({
                "type": "http",
                "name": TOOLS,
                "url": server.url,
                "headers": [{"name": "Authorization", "value": format!("Bearer {}", server.bearer)}],
            }));
            self.mcp = Some(server);
            self.machine.import.mcp_attached = true;
            system_append = match spawn.opts.serve.as_ref() {
                Some(serve) => instructions(serve).await,
                None => None,
            }
            .unwrap_or_else(|| "These tools work in the user's Lockbook, a vault of notes.".into());
            system_append.push_str("\n\nCheck Lockbook tools when asked about the user's notes.");
            if read_only {
                system_append.push_str(
                    "\n\nLockbook is read only. You can list, search, read and request read access.",
                );
            }
        }

        let cwd = spawn.dir.to_string_lossy().into_owned();
        let mut params = json!({
            "cwd": cwd,
            "mcpServers": mcp_servers,
        });
        if !system_append.is_empty() {
            params["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": {"append": system_append}
                }
            });
        }

        let begun = match spawn.session {
            Session::New(_) => {
                self.fresh = true;
                self.call("session/new", params).await?
            }
            Session::Resume(id) => {
                params["sessionId"] = json!(id);
                self.call("session/resume", params).await?
            }
            Session::Fork { .. } => {
                return Err(Error::Antigravity(
                    "Antigravity doesn't support going back to an earlier message.".into(),
                ));
            }
        };

        let Some(session) = begun.get("sessionId").and_then(Value::as_str) else {
            return Err(Error::Antigravity("Antigravity began no session".into()));
        };
        let real = std::fs::canonicalize(spawn.dir)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        self.machine
            .attach(session.to_string(), current_model(&begun).unwrap_or_default(), real);

        if let Some(model) = spawn.model {
            let res = self
                .call(
                    "session/set_config_option",
                    json!({
                        "sessionId": self.machine.session,
                        "configId": "model",
                        "value": model,
                    }),
                )
                .await?;
            self.machine.import.model = current_model(&res).unwrap_or_else(|| model.to_string());
        }
        if let Some(effort) = spawn.effort {
            let _ = self
                .call(
                    "session/set_config_option",
                    json!({
                        "sessionId": self.machine.session,
                        "configId": "thought_level",
                        "value": effort,
                    }),
                )
                .await;
        }
        if let Some(mode) = acp_mode {
            let res = self
                .call(
                    "session/set_mode",
                    json!({"sessionId": self.machine.session, "modeId": mode}),
                )
                .await;
            if spawn.permission_mode.is_some() {
                res?;
            }
        }

        Ok(())
    }

    async fn handshake(&mut self) -> Result<bool, Error> {
        let result = self
            .call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {},
                    "clientInfo": {
                        "name": "lockbook",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
            )
            .await?;
        Ok(result.pointer("/agentCapabilities/mcpCapabilities/http") == Some(&Value::Bool(true)))
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        let id = self.machine.request(method, params);
        self.flush_outbound();
        let answered = async {
            loop {
                match self.stdout.next_line().await {
                    Ok(Some(line)) => {
                        let line = redact(self.mcp.as_ref(), line);
                        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                        match (message.get("method"), message.get("id")) {
                            (None, Some(answered)) if answered.as_u64() == Some(id) => {
                                return Ok(Some(message));
                            }
                            (Some(_), Some(asked)) => {
                                let why = "Lockbook can't answer that before the session begins";
                                self.machine.reply_error(asked.clone(), why);
                                self.flush_outbound();
                            }
                            _ => {}
                        }
                    }
                    Ok(None) => return Ok(None),
                    Err(err) if err.kind() == ErrorKind::InvalidData => continue,
                    Err(err) => return Err(err),
                }
            }
        };
        let answered: std::io::Result<Option<Value>> =
            match tokio::time::timeout(SHAKE, answered).await {
                Ok(answered) => answered,
                Err(_) => {
                    return Err(Error::Antigravity(format!("Antigravity didn't answer {method}")));
                }
            };
        let Some(message) = answered? else {
            return Err(Error::Antigravity(String::new()));
        };
        match message.get("error") {
            Some(error) => {
                let code = error.get("code").and_then(Value::as_i64);
                let why = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Antigravity refused the request");
                if code == Some(-32000) || why.to_lowercase().contains("authentication required") {
                    return Err(Error::Antigravity(
                        "Antigravity isn't signed in on this device. Run `agy` in a terminal to \
                         sign in, then send again."
                            .into(),
                    ));
                }
                Err(Error::Antigravity(why.to_string()))
            }
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    fn flush_outbound(&mut self) {
        let Some(outbox) = &self.outbox else {
            self.machine.drain_outbound();
            return;
        };
        for message in self.machine.drain_outbound() {
            let mut line = message.to_string();
            line.push('\n');
            let _ = outbox.send(line);
        }
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.pid()
    }

    pub(crate) fn fresh(&self) -> bool {
        self.fresh
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        loop {
            let ready = self.machine.drain_frames();
            if !ready.is_empty() {
                return Ok(Some(ready));
            }
            tokio::select! {
                line = self.stdout.next_line() => match line {
                    Ok(Some(line)) => {
                        self.machine.receive(&redact(self.mcp.as_ref(), line));
                        self.flush_outbound();
                    }
                    Ok(None) => return Ok(None),
                    Err(err) if err.kind() == ErrorKind::InvalidData => {}
                    Err(err) => return Err(err),
                },
                Some((message, reply)) = asked(&mut self.mcp) => self.machine.asked(message, reply),
            }
        }
    }

    pub(crate) fn answer(&mut self, request: &str, reply: Option<Value>) {
        self.machine.answer(request, reply);
    }

    pub(crate) fn say(
        &mut self, message: Uuid, text: &str, pictures: &[Picture],
    ) -> Result<(), Error> {
        if self.outbox.is_none() {
            return Err(Error::Antigravity("Antigravity is no longer listening".into()));
        }
        self.machine.say(message, text, pictures);
        self.flush_outbound();
        Ok(())
    }

    pub(crate) fn send_now(&mut self, until: Option<Uuid>) -> bool {
        let sent = self.machine.send_now(until);
        self.flush_outbound();
        sent
    }

    pub(crate) fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        let acted = self.machine.interrupt(cancel_queued);
        self.flush_outbound();
        if acted {
            Ok(())
        } else {
            Err(Error::Antigravity("Antigravity isn't working on anything".into()))
        }
    }

    pub(crate) fn unsend(&mut self, message: Uuid) {
        self.machine.unsend(message);
        self.flush_outbound();
    }

    pub(crate) fn approve(&mut self, approval: &str, allow: bool) -> bool {
        let ok = self.machine.approve(approval, allow);
        self.flush_outbound();
        ok
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        self.machine.take_shots()
    }

    pub(crate) async fn finish(mut self, grace: Duration) -> String {
        if let Some(mcp) = &self.mcp {
            mcp.task.abort();
        }
        if !grace.is_zero() {
            self.machine.close();
            self.flush_outbound();
        }
        self.outbox = None;
        redact(self.mcp.as_ref(), self.process.finish(grace).await)
    }
}

async fn asked(mcp: &mut Option<HttpMcp>) -> Option<Asked> {
    match mcp {
        Some(mcp) => mcp.asked.recv().await,
        None => std::future::pending().await,
    }
}

async fn instructions(serve: &Serve) -> Option<String> {
    let serve = serve.clone();
    let initialize = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}});
    let begun = tokio::task::spawn_blocking(move || serve.handle(initialize))
        .await
        .ok()??;
    Some(begun.pointer("/result/instructions")?.as_str()?.to_string())
}

// ACP diagnostics can echo the session configuration. Keep the bearer out of synced turns.
fn redact(mcp: Option<&HttpMcp>, text: String) -> String {
    if let Some(mcp) = mcp
        && text.contains(&mcp.bearer)
    {
        return text.replace(&mcp.bearer, "[redacted]");
    }
    text
}

/// Pure, IO-free ACP session state machine: owns the active turn, held follow-up queue, pending
/// approvals, and transcript importer, producing outbound JSON-RPC messages and `Frame`s.
struct Machine {
    session: String,
    cwd: String,
    read_only: bool,
    asked: u64,
    active: Option<(u64, Uuid)>,
    held: VecDeque<Message>,
    /// Pending `send_now` batch boundary (`Some(Some(id))` delivers through `id`;
    /// `Some(None)` delivers all currently held messages together).
    send_through: Option<Option<Uuid>>,
    requests: HashMap<String, PendingApproval>,
    relayed: u64,
    waiting: HashMap<String, oneshot::Sender<Option<Value>>>,
    import: Import,
    outbound: VecDeque<Value>,
    ready: VecDeque<Frame>,
}

struct Message {
    id: Uuid,
    prompt: Value,
}

struct PendingApproval {
    id: Value,
    allow_id: String,
    deny_id: String,
    call: String,
}

impl Machine {
    fn new(cwd: String) -> Self {
        Self {
            session: String::new(),
            cwd,
            read_only: false,
            asked: 0,
            active: None,
            held: VecDeque::new(),
            send_through: None,
            requests: HashMap::new(),
            relayed: 0,
            waiting: HashMap::new(),
            import: Import::default(),
            outbound: VecDeque::new(),
            ready: VecDeque::new(),
        }
    }

    fn attach(&mut self, session: String, model: String, real: Option<String>) {
        self.session = session;
        self.import.model = model;
        for root in [Some(self.cwd.clone()), real].into_iter().flatten() {
            if !root.is_empty() && !self.import.roots.contains(&root) {
                self.import.roots.push(root);
            }
        }
    }

    fn drain_outbound(&mut self) -> Vec<Value> {
        self.outbound.drain(..).collect()
    }

    fn drain_frames(&mut self) -> Vec<Frame> {
        self.ready.drain(..).collect()
    }

    fn take_shots(&mut self) -> Vec<Shot> {
        std::mem::take(&mut self.import.shots)
    }

    fn request(&mut self, method: &str, params: Value) -> u64 {
        self.asked += 1;
        let id = self.asked;
        self.outbound
            .push_back(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.outbound
            .push_back(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn reply(&mut self, id: Value, result: Value) {
        self.outbound
            .push_back(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn reply_error(&mut self, id: Value, why: &str) {
        self.outbound.push_back(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": why},
        }));
    }

    fn say(&mut self, message: Uuid, text: &str, pictures: &[Picture]) {
        let mut blocks = vec![json!({"type": "text", "text": text})];
        blocks.extend(pictures.iter().map(|picture| {
            json!({
                "type": "image",
                "mimeType": picture.media,
                "data": picture.data,
            })
        }));
        let msg = Message { id: message, prompt: json!(blocks) };
        if self.active.is_some() {
            self.held.push_back(msg);
        } else {
            self.prompt(msg);
        }
    }

    fn prompt(&mut self, msg: Message) {
        let req_id = self.request(
            "session/prompt",
            json!({
                "sessionId": self.session,
                "prompt": msg.prompt,
            }),
        );
        self.active = Some((req_id, msg.id));
        self.ready
            .push_back(Frame::Message { message: msg.id, state: Lifecycle::Started });
        self.ready
            .push_back(Frame::Init { session: self.session.clone(), cwd: self.cwd.clone() });
    }

    fn send_now(&mut self, until: Option<Uuid>) -> bool {
        if self.active.is_none() || self.held.is_empty() {
            return false;
        }
        if let Some(id) = until
            && !self.held.iter().any(|m| m.id == id)
        {
            return false;
        }
        self.send_through = Some(until);
        self.cancel_approvals();
        self.notify("session/cancel", json!({"sessionId": self.session}));
        true
    }

    fn interrupt(&mut self, cancel_queued: bool) -> bool {
        let mut cancelled = false;
        if cancel_queued {
            self.send_through = None;
            for message in std::mem::take(&mut self.held) {
                self.ready
                    .push_back(Frame::Message { message: message.id, state: Lifecycle::Cancelled });
                cancelled = true;
            }
        }
        if self.active.is_some() {
            self.cancel_approvals();
            self.notify("session/cancel", json!({"sessionId": self.session}));
            true
        } else {
            cancelled
        }
    }

    fn unsend(&mut self, message: Uuid) {
        if let Some(at) = self.held.iter().position(|held| held.id == message) {
            self.held.remove(at);
            self.ready
                .push_back(Frame::Message { message, state: Lifecycle::Cancelled });
        }
    }

    fn approve(&mut self, approval: &str, allow: bool) -> bool {
        let Some(pending) = self.requests.remove(approval) else { return false };
        if !allow && !pending.call.is_empty() {
            self.import.declined.insert(pending.call);
        }
        let option = if allow { pending.allow_id } else { pending.deny_id };
        self.reply(pending.id, json!({"outcome": {"outcome": "selected", "optionId": option}}));
        true
    }

    fn cancel_approvals(&mut self) {
        let keys: Vec<String> = self.requests.keys().cloned().collect();
        for key in keys {
            if let Some(pending) = self.requests.remove(&key) {
                self.reply(pending.id, json!({"outcome": {"outcome": "cancelled"}}));
                self.ready.push_back(Frame::Resolved(key));
            }
        }
    }

    fn asked(&mut self, message: Value, reply: oneshot::Sender<Option<Value>>) {
        let tool = message.pointer("/params/name").and_then(Value::as_str);
        let args = message.pointer("/params/arguments");
        if self.read_only
            && !allowed_read_only(tool.unwrap_or_default(), args.unwrap_or(&Value::Null))
        {
            let why = "Lockbook is read only. Ask the user to change permissions before writing.";
            let _ = reply.send(refusal(&message, why));
            return;
        }
        self.relayed += 1;
        let request = format!("mcp-{}", self.relayed);
        self.waiting.insert(request.clone(), reply);
        self.ready.push_back(Frame::Asks { request, message });
    }

    fn answer(&mut self, request: &str, reply: Option<Value>) {
        if let Some(waiting) = self.waiting.remove(request) {
            let _ = waiting.send(reply);
        }
    }

    fn close(&mut self) {
        if !self.session.is_empty() {
            self.request("session/close", json!({"sessionId": self.session}));
        }
    }

    fn receive(&mut self, line: &str) {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (message.get("method").and_then(Value::as_str), message.get("id")) {
            (Some(method), Some(id)) => self.requested(id.clone(), method, &params),
            (Some(method), None) => self.notified(method, &params),
            (None, Some(id)) => {
                let answered = match message.get("error") {
                    Some(error) => {
                        let why = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Antigravity refused the message");
                        Err(why.to_string())
                    }
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                if let Some(id) = id.as_u64() {
                    self.responded(id, answered);
                }
            }
            (None, None) => {}
        }
    }

    fn responded(&mut self, id: u64, answered: Result<Value, String>) {
        let Some((active_id, _)) = self.active else { return };
        if active_id != id {
            return;
        }
        self.active = None;
        self.cancel_approvals();
        self.ready.extend(self.import.finish_turn());
        let turned = match answered {
            Ok(result) => {
                let stop = result.get("stopReason").and_then(Value::as_str);
                Turned {
                    is_error: false,
                    text: None,
                    aborted: stop == Some("cancelled"),
                    messages: Vec::new(),
                }
            }
            Err(why) => {
                Turned { is_error: true, text: Some(why), aborted: false, messages: Vec::new() }
            }
        };
        self.ready.push_back(Frame::Result(turned));
        let send_through = self.send_through.take();
        if let Some(next) = self.take_next_prompt(send_through) {
            self.prompt(next);
        }
    }

    fn take_next_prompt(&mut self, send_through: Option<Option<Uuid>>) -> Option<Message> {
        if self.held.is_empty() {
            return None;
        }
        let count = match send_through {
            None => 1,
            Some(None) => self.held.len(),
            Some(Some(target)) => self
                .held
                .iter()
                .position(|m| m.id == target)
                .map_or(1, |pos| pos + 1),
        };
        if count <= 1 {
            return self.held.pop_front();
        }
        let mut batch: Vec<Message> = self.held.drain(..count).collect();
        let last = batch.pop()?;
        let mut merged_blocks: Vec<Value> = Vec::new();
        for earlier in batch {
            self.ready
                .push_back(Frame::Message { message: earlier.id, state: Lifecycle::Started });
            if let Some(arr) = earlier.prompt.as_array() {
                merged_blocks.extend(arr.iter().cloned());
            }
        }
        if let Some(arr) = last.prompt.as_array() {
            merged_blocks.extend(arr.iter().cloned());
        }
        Some(Message { id: last.id, prompt: Value::Array(merged_blocks) })
    }

    fn requested(&mut self, id: Value, method: &str, params: &Value) {
        if method != "session/request_permission" {
            self.reply_error(id, &format!("Lockbook doesn't answer {method}"));
            return;
        }
        let session = params.get("sessionId").and_then(Value::as_str);
        let ours = session.is_none() || session == Some(self.session.as_str());
        let options = params.get("options").and_then(Value::as_array);
        let pick_option = |wanted: &str, prefix: &str, fallback: &str| {
            let list = options.map(Vec::as_slice).unwrap_or_default();
            list.iter()
                .find(|opt| opt.get("kind").and_then(Value::as_str) == Some(wanted))
                .or_else(|| {
                    list.iter().find(|opt| {
                        opt.get("kind")
                            .and_then(Value::as_str)
                            .is_some_and(|kind| kind.starts_with(prefix))
                    })
                })
                .and_then(|opt| opt.get("optionId").and_then(Value::as_str))
                .unwrap_or(fallback)
                .to_string()
        };
        let allow_id = pick_option("allow_once", "allow", "allow");
        let deny_id = pick_option("reject_once", "reject", "deny");

        if !ours {
            self.reply(id, json!({"outcome": {"outcome": "selected", "optionId": deny_id}}));
            return;
        }

        let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
        let (raw_name, input) = called(tool_call);
        let raw_name = raw_name.as_str();
        let call_id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        let lockbook_prefix = format!("mcp_{TOOLS}_");
        if self.import.mcp_attached
            && let Some(tool) = raw_name.strip_prefix(&lockbook_prefix)
            && is_tool(tool)
        {
            let allowed = !self.read_only || allowed_read_only(tool, input);
            if !allowed && !call_id.is_empty() {
                self.import.declined.insert(call_id);
            }
            let option = if allowed { allow_id } else { deny_id };
            self.reply(id, json!({"outcome": {"outcome": "selected", "optionId": option}}));
            return;
        }

        let asks = self.import.permission_asks(tool_call);
        let is_execute = tool_call.get("kind").and_then(Value::as_str) == Some("execute")
            || raw_name == "run_command";
        let command = is_execute
            .then(|| {
                input
                    .get("CommandLine")
                    .or_else(|| input.get("command"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .flatten();
        let key = id.to_string();
        self.requests
            .insert(key.clone(), PendingApproval { id, allow_id, deny_id, call: call_id.clone() });
        self.ready.push_back(Frame::Approval(Approval {
            id: key,
            call: call_id,
            asks,
            command,
            reason: None,
            wider: None,
        }));
    }

    fn notified(&mut self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        let session = params.get("sessionId").and_then(Value::as_str);
        if session.is_some() && session != Some(self.session.as_str()) {
            return;
        }
        let Some(update) = params.get("update") else { return };
        let frames = self.import.update(update);
        if frames.is_empty() && self.active.is_none() {
            // Unsolicited session updates while idle still indicate live ACP activity (e.g.
            // subagent/task progress) and should reset the host idle countdown.
            self.ready.push_back(Frame::Other);
        } else {
            self.ready.extend(frames);
        }
    }
}

fn parse_models(session: &Value) -> Vec<Model> {
    let config = session.get("configOptions").and_then(Value::as_array);
    let option = |id: &str| {
        config
            .into_iter()
            .flatten()
            .find(|opt| opt.get("id").and_then(Value::as_str) == Some(id))
    };

    let available: Vec<&str> = session
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("modelId").and_then(Value::as_str))
        .collect();

    let thought_opt = option("thought_level");
    let default_effort = thought_opt
        .and_then(|opt| opt.get("currentValue").and_then(Value::as_str))
        .map(str::to_string);
    let fallback_efforts: Vec<String> = thought_opt
        .and_then(|opt| opt.get("options").and_then(Value::as_array))
        .into_iter()
        .flatten()
        .filter_map(|opt| opt.get("value").and_then(Value::as_str).map(str::to_string))
        .collect();

    if let Some(model_opt) = option("model") {
        let default_id = model_opt.get("currentValue").and_then(Value::as_str);
        let entries = model_opt
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        let mut models = Vec::new();
        for entry in entries {
            let Some(id) = entry.get("value").and_then(Value::as_str) else { continue };
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let description = entry
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_string);
            let prefix = format!("{id}-");
            let mut efforts: Vec<String> = EFFORT_ORDER
                .iter()
                .filter(|effort| {
                    available.iter().any(|full| {
                        full.strip_prefix(&prefix)
                            .is_some_and(|tail| tail == **effort)
                    })
                })
                .map(|effort| (*effort).to_string())
                .collect();
            let is_default = default_id == Some(id);
            if efforts.is_empty() && is_default && !fallback_efforts.is_empty() {
                efforts = fallback_efforts.clone();
            }
            models.push(Model {
                id: id.to_string(),
                name,
                description,
                efforts,
                effort: is_default.then(|| default_effort.clone()).flatten(),
                service_tiers: Vec::new(),
                default: is_default,
            });
        }
        if !models.is_empty() {
            return models;
        }
    }

    let current = session
        .pointer("/models/currentModelId")
        .and_then(Value::as_str);
    session
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry.get("modelId").and_then(Value::as_str)?;
            let name = entry.get("name").and_then(Value::as_str).unwrap_or(id);
            let description = entry
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_string);
            Some(Model {
                id: id.to_string(),
                name: name.to_string(),
                description,
                efforts: Vec::new(),
                effort: None,
                service_tiers: Vec::new(),
                default: current == Some(id),
            })
        })
        .collect()
}

fn permission_mode(mode: Option<&str>) -> (Option<&'static str>, bool) {
    match mode {
        Some("read-only") => (Some("default"), true),
        Some("auto") => (Some("auto"), false),
        Some("accept-edits") => (Some("accept-edits"), false),
        Some("full-access") => (None, false),
        _ => (Some("default"), false),
    }
}

/// Only auto-approve the exact tool names we expose, never arbitrary MCP prefixes.
fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "run_script"
            | "search"
            | "read"
            | "list"
            | "edit"
            | "create"
            | "move"
            | "delete"
            | "request_access"
    )
}

fn called(call: &Value) -> (String, &Value) {
    let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
    let input = call
        .get("rawInput")
        .or_else(|| call.get("args"))
        .unwrap_or(&Value::Null);
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    match (name, text("ServerName"), text("ToolName")) {
        ("call_mcp_tool", Some(server), Some(tool)) => {
            (format!("mcp_{server}_{tool}"), input.get("Arguments").unwrap_or(&Value::Null))
        }
        _ => (name.to_string(), input),
    }
}

fn looks_up_tools(call: &Value) -> bool {
    let (name, input) = called(call);
    name == "read_file"
        && input
            .get("Path")
            .and_then(Value::as_str)
            .is_some_and(|path| path.contains("/antigravity-cli/mcp/"))
}

fn current_model(value: &Value) -> Option<String> {
    if let Some(config) = value.get("configOptions").and_then(Value::as_array) {
        for opt in config {
            if opt.get("id").and_then(Value::as_str) == Some("model")
                && let Some(cur) = opt.get("currentValue").and_then(Value::as_str)
            {
                return Some(cur.to_string());
            }
        }
    }
    value
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[derive(Default)]
struct Import {
    roots: Vec<String>,
    model: String,
    mcp_attached: bool,
    writing: Option<WritingBlock>,
    calls: HashMap<String, ToolState>,
    declined: HashSet<String>,
    tasks: HashMap<String, TrackedTask>,
    plans: usize,
    shots: Vec<Shot>,
}

struct WritingBlock {
    thinking: bool,
    text: String,
}

struct ToolState {
    raw_name: String,
    command: Option<String>,
    title: String,
    input: Value,
    done: bool,
}

#[derive(Clone, Debug)]
struct TrackedTask {
    call: Option<String>,
    runs: TaskKind,
    recurring: bool,
}

impl Import {
    fn inside(&self, path: &str) -> String {
        let within = |root: &String| {
            let root = root.trim_end_matches('/');
            path.strip_prefix(root)?.strip_prefix('/')
        };
        self.roots
            .iter()
            .find_map(within)
            .unwrap_or(path)
            .to_string()
    }

    fn flush(&mut self) -> Vec<Frame> {
        let Some(block) = self.writing.take() else { return Vec::new() };
        let mut frames = vec![Frame::Stream(Stream::End)];
        let trimmed = block.text.trim();
        if !trimmed.is_empty() {
            let item = match block.thinking {
                true => Item::Thought { text: trimmed.to_string() },
                false => Item::Said { text: trimmed.to_string(), model: self.model.clone() },
            };
            frames.push(Frame::Items(vec![(None, item)]));
        }
        frames
    }

    fn finish_turn(&mut self) -> Vec<Frame> {
        self.calls.clear();
        self.declined.clear();
        self.flush()
    }

    fn update(&mut self, update: &Value) -> Vec<Frame> {
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        match kind {
            Some("agent_thought_chunk") => self.chunk(true, update),
            Some("agent_message_chunk") => self.chunk(false, update),
            Some("tool_call") | Some("tool_call_update") => self.tool_update(update),
            Some("plan") => {
                let mut frames = self.flush();
                let items = self.plan(update);
                if !items.is_empty() {
                    frames.push(Frame::Items(items));
                }
                frames
            }
            Some("config_option_update") => {
                if let Some(model) = current_model(update) {
                    self.model = model;
                }
                Vec::new()
            }
            Some(kind @ ("task_started" | "subagent_started" | "background_task_started")) => {
                self.task_started_update(kind, update)
            }
            Some(
                kind @ ("task_notification"
                | "task_completed"
                | "task_ended"
                | "task_failed"
                | "task_stopped"
                | "task_update"
                | "subagent_completed"
                | "subagent_ended"
                | "subagent_failed"
                | "subagent_stopped"
                | "subagent_update"
                | "background_task_update"),
            ) => self.task_ended_update(kind, update),
            Some("user_message_chunk" | "system_message") => self.system_message_update(update),
            _ => Vec::new(),
        }
    }

    fn chunk(&mut self, thinking: bool, update: &Value) -> Vec<Frame> {
        let text = update
            .pointer("/content/text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if text.is_empty() {
            return Vec::new();
        }
        let mut frames = Vec::new();
        let switching = self
            .writing
            .as_ref()
            .is_some_and(|block| block.thinking != thinking);
        if switching {
            frames.extend(self.flush());
        }
        if self.writing.is_none() {
            self.writing = Some(WritingBlock { thinking, text: String::new() });
            frames.push(Frame::Stream(Stream::Begin { thinking }));
        }
        if let Some(block) = &mut self.writing {
            block.text.push_str(text);
        }
        frames.push(Frame::Stream(Stream::More(text.to_string())));
        frames
    }

    fn tool_update(&mut self, update: &Value) -> Vec<Frame> {
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return Vec::new();
        };
        if looks_up_tools(update) {
            return Vec::new();
        }
        let mut frames = Vec::new();
        let (raw_name, input) = called(update);
        let raw_name = raw_name.as_str();

        if !self.calls.contains_key(id) {
            frames.extend(self.flush());
            let (item, command) = self.build_call(id, raw_name, update, input);
            let call_title = tool_title(raw_name, input, command.as_deref(), update);
            self.calls.insert(
                id.to_string(),
                ToolState {
                    raw_name: raw_name.to_string(),
                    command,
                    title: call_title,
                    input: input.clone(),
                    done: false,
                },
            );
            frames.push(Frame::Items(vec![(None, item)]));
        } else if let Some(state) = self.calls.get_mut(id) {
            if !input.is_null() && !input.as_object().is_some_and(serde_json::Map::is_empty) {
                state.input = input.clone();
            }
            if state.command.as_deref().is_none_or(str::is_empty)
                && let Some(cmd) = input
                    .get("CommandLine")
                    .or_else(|| input.get("command"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                state.command = Some(cmd.to_string());
            }
            if state.title.is_empty() {
                state.title =
                    tool_title(&state.raw_name, &state.input, state.command.as_deref(), update);
            }
        }

        let status = update.get("status").and_then(Value::as_str);
        if matches!(status, Some("completed" | "failed")) {
            let Some(state) = self.calls.get_mut(id) else { return frames };
            if state.done {
                return frames;
            }
            state.done = true;
            let raw_name = state.raw_name.clone();
            let command = state.command.clone();
            let tool_title = state.title.clone();
            let tool_input = state.input.clone();
            frames.extend(self.flush());
            let result = self.build_result(id, &raw_name, command.as_deref(), update);
            let ok = matches!(&result, Item::Result { ok: true, .. });
            frames.push(Frame::Items(vec![(None, result)]));
            frames.extend(self.track_tool_tasks(
                id,
                &raw_name,
                &tool_title,
                &tool_input,
                update,
                ok,
            ));
        }
        frames
    }

    fn build_call(
        &self, id: &str, raw_name: &str, update: &Value, input: &Value,
    ) -> (Item, Option<String>) {
        let kind = update.get("kind").and_then(Value::as_str);
        let fallback_title = update
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();

        if raw_name == "invoke_subagent" {
            let role = input
                .get("Role")
                .and_then(Value::as_str)
                .unwrap_or(fallback_title);
            let prompt = input
                .get("Prompt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return (
                Item::Subagent {
                    agent: id.to_string(),
                    title: one_line(role),
                    prompt: prompt.to_string(),
                },
                None,
            );
        }

        let lockbook_prefix = format!("mcp_{TOOLS}_");
        if self.mcp_attached
            && let Some(tool) = raw_name.strip_prefix(&lockbook_prefix)
            && is_tool(tool)
        {
            let target = self.inside(&title(input));
            let mut call = Item::call(id, tool, target);
            if let Item::Call { args: kept, .. } = &mut call
                && tool == "request_access"
            {
                *kept = input.clone();
            }
            return (call, None);
        }

        if let Some(rest) = raw_name.strip_prefix("mcp_")
            && let Some((server, tool)) = rest.split_once('_')
        {
            let name = format!("mcp__{server}__{tool}");
            let target = self.inside(&title(input));
            return (Item::call(id, name, target), None);
        }

        let path_arg = input
            .get("Path")
            .or_else(|| input.get("path"))
            .or_else(|| input.get("file_path"))
            .or_else(|| input.get("SearchPath"))
            .or_else(|| input.get("SearchDirectory"))
            .or_else(|| input.get("DirectoryPath"))
            .and_then(Value::as_str)
            .or_else(|| update.pointer("/locations/0/path").and_then(Value::as_str));

        match raw_name {
            "run_command" => {
                let cmd = input
                    .get("CommandLine")
                    .or_else(|| input.get("command"))
                    .and_then(Value::as_str)
                    .unwrap_or(fallback_title)
                    .to_string();
                let call = Item::call(id, "shell", one_line(&cmd));
                (call, Some(cmd))
            }
            "read_file" => {
                let target = path_arg
                    .map(|p| self.inside(p))
                    .unwrap_or_else(|| one_line(fallback_title));
                (Item::call(id, "read", target), None)
            }
            "edit_file" => {
                let target = path_arg
                    .map(|p| self.inside(p))
                    .unwrap_or_else(|| one_line(fallback_title));
                (Item::call(id, "edit", target), None)
            }
            "write_file" => {
                let target = path_arg
                    .map(|p| self.inside(p))
                    .unwrap_or_else(|| one_line(fallback_title));
                (Item::call(id, "Write", target), None)
            }
            "grep_search" | "find_by_name" => {
                let query = input
                    .get("Query")
                    .or_else(|| input.get("Pattern"))
                    .or_else(|| input.get("pattern"))
                    .and_then(Value::as_str)
                    .unwrap_or(fallback_title);
                (Item::call(id, "search", one_line(query)), None)
            }
            "list_dir" => {
                let target = path_arg
                    .map(|p| self.inside(p))
                    .unwrap_or_else(|| one_line(fallback_title));
                (Item::call(id, "list", target), None)
            }
            "search_web" => {
                let query = input
                    .get("query")
                    .or_else(|| input.get("Query"))
                    .and_then(Value::as_str)
                    .unwrap_or(fallback_title);
                (Item::call(id, "web_search", one_line(query)), None)
            }
            "read_url_content" => {
                let url = input
                    .get("Url")
                    .or_else(|| input.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or(fallback_title);
                (Item::call(id, "fetch", one_line(url)), None)
            }
            _ => {
                let name = match (raw_name.is_empty(), kind) {
                    (false, _) => raw_name,
                    (true, Some("read")) => "read",
                    (true, Some("edit")) => "edit",
                    (true, Some("delete")) => "delete",
                    (true, Some("move")) => "move",
                    (true, Some("search")) => "search",
                    (true, Some("execute")) => "shell",
                    (true, Some("fetch")) => "fetch",
                    _ => "tool",
                };
                let target = path_arg
                    .map(|p| self.inside(p))
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        let t = title(input);
                        (!t.is_empty()).then(|| self.inside(&t))
                    })
                    .unwrap_or_else(|| one_line(fallback_title));
                let command = (raw_name.is_empty() && kind == Some("execute")).then(|| {
                    input
                        .get("CommandLine")
                        .or_else(|| input.get("command"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(fallback_title)
                        .to_string()
                });
                (Item::call(id, name, target), command)
            }
        }
    }

    fn build_result(
        &mut self, id: &str, raw_name: &str, command: Option<&str>, update: &Value,
    ) -> Item {
        let declined = self.declined.remove(id);
        if declined {
            return Item::Result {
                call: id.to_string(),
                ok: false,
                detail: Detail::Text { text: DECLINED.to_string(), clipped: false },
            };
        }

        let status = update.get("status").and_then(Value::as_str);
        let raw_output = update.get("rawOutput");
        let exit_code = raw_output
            .and_then(|out| out.get("exit_code").or_else(|| out.get("exitCode")))
            .and_then(Value::as_i64);
        let is_error = raw_output
            .and_then(|out| out.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ok = status == Some("completed") && !is_error && exit_code.is_none_or(|code| code == 0);

        let content = update
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();

        for item in content {
            let block = match item.get("type").and_then(Value::as_str) {
                Some("content") => item.get("content"),
                _ => Some(item),
            };
            if let Some(block) = block
                && block.get("type").and_then(Value::as_str) == Some("image")
                && let (Some(mime), Some(data)) = (
                    block.get("mimeType").and_then(Value::as_str),
                    block.get("data").and_then(Value::as_str),
                )
                && let Some(shot) = pictured(id, mime, data)
            {
                self.shots.push(shot);
            }
        }

        for item in content {
            if item.get("type").and_then(Value::as_str) == Some("diff") {
                let path = item
                    .get("path")
                    .and_then(Value::as_str)
                    .map(|p| self.inside(p))
                    .unwrap_or_default();
                let old = item
                    .get("oldText")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let new = item
                    .get("newText")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (patch, added, removed) = unified_diff(old, new);
                let (patch, clipped) = head(&patch, PATCH_MAX);
                return Item::Result {
                    call: id.to_string(),
                    ok,
                    detail: Detail::Diff { path, added, removed, patch, clipped },
                };
            }
        }

        let content_text = extract_content_text(content);
        let raw_text = raw_output
            .and_then(|out| {
                out.get("output")
                    .or_else(|| out.get("error"))
                    .or_else(|| out.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| out.as_str())
            })
            .unwrap_or_default();

        if raw_name == "run_command" || command.is_some() {
            let output = if !raw_text.is_empty() { raw_text } else { &content_text };
            let (output, clipped) = tail(output, OUTPUT_MAX);
            return Item::Result {
                call: id.to_string(),
                ok,
                detail: Detail::Command {
                    command: command.unwrap_or_default().to_string(),
                    output,
                    clipped,
                },
            };
        }

        if raw_name == "invoke_subagent" {
            let body = if !content_text.is_empty() { content_text.as_str() } else { raw_text };
            let detail = match body.trim().is_empty() {
                true => Detail::None,
                false => {
                    let (text, clipped) = head(body, REPORT_MAX);
                    Detail::Text { text, clipped }
                }
            };
            return Item::Result { call: id.to_string(), ok, detail };
        }

        let detail = if !ok {
            let err = if !raw_text.is_empty() { raw_text } else { &content_text };
            if err.trim().is_empty() {
                Detail::None
            } else {
                let (text, clipped) = head(err, TEXT_MAX);
                Detail::Text { text, clipped }
            }
        } else {
            Detail::None
        };
        Item::Result { call: id.to_string(), ok, detail }
    }

    fn permission_asks(&self, tool_call: &Value) -> String {
        let (name, input) = called(tool_call);
        let name = name.as_str();
        let title_str = tool_call
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();

        // Keep exact shell command unshortened so the UI review modal triggers on long/multi-line commands.
        if name == "run_command"
            && let Some(cmd) = input
                .get("CommandLine")
                .or_else(|| input.get("command"))
                .and_then(Value::as_str)
        {
            return format!("run `{cmd}`");
        }
        if matches!(name, "write_file" | "edit_file")
            && let Some(path) = input
                .get("Path")
                .or_else(|| input.get("path"))
                .and_then(Value::as_str)
        {
            return format!("write {}", self.inside(path));
        }
        if !title_str.is_empty() {
            return title_str.to_string();
        }
        if !name.is_empty() {
            return format!("run {name}");
        }
        "run a tool".to_string()
    }

    fn plan(&mut self, update: &Value) -> Vec<(Option<String>, Item)> {
        let entries = update
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if entries.is_empty() {
            return Vec::new();
        }
        self.plans += 1;
        let call = format!("plan-{}", self.plans);
        let steps: Vec<String> = entries
            .iter()
            .filter_map(|entry| {
                let mark = match entry.get("status").and_then(Value::as_str) {
                    Some("completed") => "[x]",
                    Some("in_progress" | "inProgress") => "[>]",
                    _ => "[ ]",
                };
                let text = entry.get("content").and_then(Value::as_str)?;
                Some(format!("{mark} {text}"))
            })
            .collect();
        let (text, clipped) = head(&steps.join("\n"), TEXT_MAX);
        let detail = Detail::Text { text, clipped };
        vec![
            (None, Item::call(&call, "update_plan", "")),
            (None, Item::Result { call, ok: true, detail }),
        ]
    }

    fn begin_task(
        &mut self, task: String, call: Option<String>, runs: TaskKind, title: String,
        recurring: bool,
    ) -> Option<Frame> {
        if task.is_empty() || self.tasks.contains_key(&task) {
            return None;
        }
        self.tasks
            .insert(task.clone(), TrackedTask { call: call.clone(), runs, recurring });
        Some(Frame::TaskBegan(TaskBegan {
            task,
            call,
            runs,
            title: one_line(&title),
            background: true,
        }))
    }

    fn end_task(&mut self, task: &str, status: TaskStatus, summary: String) -> Option<Frame> {
        let tracked = self.tasks.remove(task)?;
        Some(Frame::TaskEnded(TaskEnded {
            task: task.to_string(),
            call: tracked.call,
            status,
            summary,
            report: false,
            output: None,
        }))
    }

    fn end_tasks_matching(
        &mut self, predicate: impl Fn(&str, &TrackedTask) -> bool, status: TaskStatus,
    ) -> Vec<Frame> {
        let mut ids: Vec<String> = self
            .tasks
            .iter()
            .filter(|(id, tracked)| predicate(id, tracked))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|id| self.end_task(&id, status, String::new()))
            .collect()
    }

    fn track_tool_tasks(
        &mut self, id: &str, raw_name: &str, tool_title: &str, input: &Value, update: &Value,
        ok: bool,
    ) -> Vec<Frame> {
        if !ok {
            return Vec::new();
        }
        let raw_output = update.get("rawOutput");
        let content = update
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let content_text = extract_content_text(content);

        match raw_name {
            "invoke_subagent" => {
                let Some(conv_id) = extract_subagent_id(raw_output, &content_text) else {
                    return Vec::new();
                };
                let title = if tool_title.is_empty() {
                    "Subagent".to_string()
                } else {
                    tool_title.to_string()
                };
                self.begin_task(conv_id, Some(id.to_string()), TaskKind::Agent, title, false)
                    .into_iter()
                    .collect()
            }
            "manage_subagents" => {
                let action = input
                    .get("Action")
                    .or_else(|| input.get("action"))
                    .and_then(Value::as_str);
                match action {
                    Some("kill") => {
                        let ids = input
                            .get("ConversationIds")
                            .or_else(|| input.get("conversationIds"))
                            .or_else(|| input.get("conversation_ids"))
                            .and_then(Value::as_array)
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        ids.iter()
                            .filter_map(Value::as_str)
                            .filter_map(|conv_id| {
                                self.end_task(conv_id, TaskStatus::Stopped, String::new())
                            })
                            .collect()
                    }
                    Some("kill_all") => self.end_tasks_matching(
                        |_, tracked| tracked.runs == TaskKind::Agent,
                        TaskStatus::Stopped,
                    ),
                    Some("list") => self.reconcile_subagent_list(raw_output, &content_text),
                    _ => Vec::new(),
                }
            }
            "run_command" => {
                let Some(task_id) = extract_command_task_id(raw_output, &content_text) else {
                    return Vec::new();
                };
                let title = if tool_title.is_empty() {
                    "Background command".to_string()
                } else {
                    tool_title.to_string()
                };
                self.begin_task(task_id, Some(id.to_string()), TaskKind::Command, title, false)
                    .into_iter()
                    .collect()
            }
            "schedule" => {
                let Some(task_id) = extract_schedule_task_id(raw_output, &content_text) else {
                    return Vec::new();
                };
                let recurring = input
                    .get("CronExpression")
                    .or_else(|| input.get("cronExpression"))
                    .and_then(Value::as_str)
                    .is_some_and(|expr| !expr.trim().is_empty());
                let title = if tool_title.is_empty() {
                    if recurring { "Scheduled cron".into() } else { "Scheduled timer".into() }
                } else {
                    tool_title.to_string()
                };
                self.begin_task(task_id, Some(id.to_string()), TaskKind::Other, title, recurring)
                    .into_iter()
                    .collect()
            }
            "manage_task" => {
                let action = input
                    .get("Action")
                    .or_else(|| input.get("action"))
                    .and_then(Value::as_str);
                let task_id = input
                    .get("TaskId")
                    .or_else(|| input.get("taskId"))
                    .or_else(|| input.get("task_id"))
                    .and_then(Value::as_str);
                match action {
                    Some("kill") => task_id
                        .and_then(|tid| self.end_task(tid, TaskStatus::Stopped, String::new()))
                        .into_iter()
                        .collect(),
                    Some("status") => {
                        let Some(tid) = task_id else { return Vec::new() };
                        if !self.tasks.contains_key(tid) {
                            return Vec::new();
                        }
                        match infer_task_status_from_output(raw_output, &content_text) {
                            Some(status) => {
                                self.end_task(tid, status, String::new()).into_iter().collect()
                            }
                            None => Vec::new(),
                        }
                    }
                    Some("list") => self.reconcile_task_list(raw_output, &content_text),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn reconcile_subagent_list(&mut self, raw_output: Option<&Value>, content_text: &str) -> Vec<Frame> {
        let mut frames = Vec::new();
        let list = raw_output.and_then(|out| {
            out.as_array()
                .or_else(|| out.get("subagents").and_then(Value::as_array))
                .or_else(|| out.get("items").and_then(Value::as_array))
        });
        if let Some(entries) = list {
            let mut active = HashSet::new();
            for entry in entries {
                let Some(id) = extract_json_string(
                    entry,
                    &["conversationId", "conversation_id", "subagentId", "id"],
                ) else {
                    continue;
                };
                let state = entry
                    .get("state")
                    .or_else(|| entry.get("status"))
                    .and_then(Value::as_str);
                if let Some(status) = state.and_then(parse_terminal_status) {
                    if let Some(frame) = self.end_task(&id, status, String::new()) {
                        frames.push(frame);
                    }
                } else {
                    active.insert(id);
                }
            }
            frames.extend(self.end_tasks_matching(
                |id, tracked| tracked.runs == TaskKind::Agent && !active.contains(id),
                TaskStatus::Done,
            ));
            return frames;
        }
        let lower = combined_output_text(raw_output, content_text).to_ascii_lowercase();
        if lower.contains("no active subagents")
            || lower.contains("no running subagents")
            || lower.contains("no direct subagents")
            || lower.contains("no subagents")
        {
            frames.extend(self.end_tasks_matching(
                |_, tracked| tracked.runs == TaskKind::Agent,
                TaskStatus::Done,
            ));
        }
        frames
    }

    fn reconcile_task_list(&mut self, raw_output: Option<&Value>, content_text: &str) -> Vec<Frame> {
        let list = raw_output.and_then(|out| {
            out.as_array()
                .or_else(|| out.get("tasks").and_then(Value::as_array))
                .or_else(|| out.get("items").and_then(Value::as_array))
        });
        if let Some(entries) = list {
            if entries.is_empty() {
                return self.end_tasks_matching(
                    |_, tracked| tracked.runs != TaskKind::Agent,
                    TaskStatus::Done,
                );
            }
            return Vec::new();
        }
        let lower = combined_output_text(raw_output, content_text).to_ascii_lowercase();
        if lower.contains("no running tasks")
            || lower.contains("no active tasks")
            || lower.contains("no background tasks")
        {
            return self.end_tasks_matching(
                |_, tracked| tracked.runs != TaskKind::Agent,
                TaskStatus::Done,
            );
        }
        Vec::new()
    }

    fn task_started_update(&mut self, kind: &str, update: &Value) -> Vec<Frame> {
        let Some(task_id) = extract_json_string(
            update,
            &["taskId", "task_id", "conversationId", "conversation_id", "subagentId", "id"],
        ) else {
            return Vec::new();
        };
        let runs = if kind.starts_with("subagent") {
            TaskKind::Agent
        } else {
            match update
                .get("taskType")
                .or_else(|| update.get("task_type"))
                .or_else(|| update.get("kind"))
                .and_then(Value::as_str)
            {
                Some("agent" | "subagent" | "local_agent" | "remote_agent") => TaskKind::Agent,
                Some("command" | "shell" | "bash" | "local_bash") => TaskKind::Command,
                _ => TaskKind::Other,
            }
        };
        let call = extract_json_string(update, &["toolCallId", "tool_call_id", "call"]);
        let title = extract_json_string(update, &["title", "description", "role"])
            .unwrap_or_else(|| match runs {
                TaskKind::Agent => "Subagent".into(),
                TaskKind::Command => "Background command".into(),
                TaskKind::Other => "Background task".into(),
            });
        let recurring = update
            .get("recurring")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.begin_task(task_id, call, runs, title, recurring)
            .into_iter()
            .collect()
    }

    fn task_ended_update(&mut self, kind: &str, update: &Value) -> Vec<Frame> {
        let Some(task_id) = extract_json_string(
            update,
            &["taskId", "task_id", "conversationId", "conversation_id", "subagentId", "id"],
        ) else {
            return Vec::new();
        };
        let status = update
            .get("status")
            .or_else(|| update.get("state"))
            .and_then(Value::as_str)
            .and_then(parse_terminal_status)
            .or(match kind {
                "task_completed" | "task_ended" | "subagent_completed" | "subagent_ended" => {
                    Some(TaskStatus::Done)
                }
                "task_failed" | "subagent_failed" => Some(TaskStatus::Failed),
                "task_stopped" | "subagent_stopped" => Some(TaskStatus::Stopped),
                _ => None,
            });
        let Some(status) = status else {
            return Vec::new();
        };
        let summary = update
            .get("summary")
            .or_else(|| update.get("message"))
            .or_else(|| update.pointer("/content/text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        self.end_task(&task_id, status, summary).into_iter().collect()
    }

    fn system_message_update(&mut self, update: &Value) -> Vec<Frame> {
        if self.tasks.is_empty() {
            return Vec::new();
        }
        let text = update
            .pointer("/content/text")
            .or_else(|| update.get("text"))
            .or_else(|| update.get("message"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if text.is_empty() {
            return Vec::new();
        }
        let lower = text.to_ascii_lowercase();
        let mut finished: Vec<(String, TaskStatus)> = Vec::new();
        for (task_id, tracked) in &self.tasks {
            let status = match tracked.runs {
                TaskKind::Agent => {
                    if is_sender_message(text, task_id) {
                        Some(TaskStatus::Done)
                    } else if contains_id(text, task_id) {
                        infer_terminal_status_in_text(&lower, false)
                    } else {
                        None
                    }
                }
                TaskKind::Command => {
                    if contains_id(text, task_id) {
                        infer_terminal_status_in_text(&lower, false)
                    } else {
                        None
                    }
                }
                TaskKind::Other => {
                    if contains_id(text, task_id) {
                        infer_terminal_status_in_text(&lower, !tracked.recurring)
                    } else {
                        None
                    }
                }
            };
            if let Some(status) = status {
                finished.push((task_id.clone(), status));
            }
        }
        finished.sort_by(|a, b| a.0.cmp(&b.0));
        finished
            .into_iter()
            .filter_map(|(task_id, status)| self.end_task(&task_id, status, String::new()))
            .collect()
    }
}

fn tool_title(raw_name: &str, input: &Value, command: Option<&str>, update: &Value) -> String {
    let fallback = update
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let chosen = match raw_name {
        "invoke_subagent" => input
            .get("Role")
            .or_else(|| input.get("role"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback),
        "run_command" => input
            .get("toolSummary")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| command.filter(|s| !s.trim().is_empty()))
            .unwrap_or(fallback),
        "schedule" => input
            .get("Prompt")
            .or_else(|| input.get("prompt"))
            .or_else(|| input.get("CronExpression"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback),
        _ => fallback,
    };
    one_line(chosen)
}

fn combined_output_text(raw_output: Option<&Value>, content_text: &str) -> String {
    let mut parts = Vec::new();
    if let Some(raw) = raw_output
        && let Some(text) = raw
            .get("output")
            .or_else(|| raw.get("message"))
            .or_else(|| raw.get("error"))
            .and_then(Value::as_str)
            .or_else(|| raw.as_str())
        && !text.is_empty()
    {
        parts.push(text);
    }
    if !content_text.is_empty() {
        parts.push(content_text);
    }
    parts.join("\n")
}

fn extract_json_string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_subagent_id(raw_output: Option<&Value>, content_text: &str) -> Option<String> {
    const JSON_KEYS: &[&str] =
        &["conversationId", "conversation_id", "subagentId", "subagent_id", "id"];
    const TEXT_LABELS: &[&str] = &[
        "conversationid",
        "conversation_id",
        "conversation id",
        "subagentid",
        "subagent_id",
        "subagent id",
    ];
    if let Some(raw) = raw_output {
        if let Some(id) = extract_json_string(raw, JSON_KEYS) {
            return Some(id);
        }
        if let Some(text) = raw.as_str()
            && let Ok(parsed) = serde_json::from_str::<Value>(text)
            && let Some(id) = extract_json_string(&parsed, JSON_KEYS)
        {
            return Some(id);
        }
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(content_text.trim())
        && let Some(id) = extract_json_string(&parsed, JSON_KEYS)
    {
        return Some(id);
    }
    let text = combined_output_text(raw_output, content_text);
    extract_labeled_id(&text, TEXT_LABELS)
}

fn extract_command_task_id(raw_output: Option<&Value>, content_text: &str) -> Option<String> {
    const JSON_KEYS: &[&str] = &["taskId", "task_id", "backgroundTaskId", "background_task_id"];
    const TEXT_LABELS: &[&str] = &["background task id", "taskid", "task_id", "task id"];

    if let Some(raw) = raw_output {
        let exited = raw.get("exit_code").or_else(|| raw.get("exitCode")).is_some();
        if exited {
            return None;
        }
        if raw
            .get("status")
            .or_else(|| raw.get("state"))
            .and_then(Value::as_str)
            .and_then(parse_terminal_status)
            .is_some()
        {
            return None;
        }
        if let Some(id) = extract_json_string(raw, JSON_KEYS) {
            return Some(id);
        }
    }
    let text = combined_output_text(raw_output, content_text);
    let lower = text.to_ascii_lowercase();
    if lower.contains("exited with code") {
        return None;
    }
    let indicates_background = lower.contains("background")
        || lower.contains("still running")
        || lower.contains("running asynchronously")
        || lower.contains("daemon");
    if !indicates_background {
        return None;
    }
    extract_labeled_id(&text, TEXT_LABELS)
}

fn extract_schedule_task_id(raw_output: Option<&Value>, content_text: &str) -> Option<String> {
    const JSON_KEYS: &[&str] = &["taskId", "task_id", "scheduleId", "schedule_id", "id"];
    const TEXT_LABELS: &[&str] = &[
        "taskid",
        "task_id",
        "task id",
        "scheduleid",
        "schedule_id",
        "schedule id",
        "id",
    ];
    if let Some(raw) = raw_output {
        if let Some(id) = extract_json_string(raw, JSON_KEYS) {
            return Some(id);
        }
        if let Some(text) = raw.as_str()
            && let Ok(parsed) = serde_json::from_str::<Value>(text)
            && let Some(id) = extract_json_string(&parsed, JSON_KEYS)
        {
            return Some(id);
        }
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(content_text.trim())
        && let Some(id) = extract_json_string(&parsed, JSON_KEYS)
    {
        return Some(id);
    }
    let text = combined_output_text(raw_output, content_text);
    extract_labeled_id(&text, TEXT_LABELS)
}

fn extract_labeled_id(text: &str, labels: &[&str]) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    for label in labels {
        let mut offset = 0;
        while let Some(rel) = lower[offset..].find(label) {
            let start = offset + rel;
            let after_label = start + label.len();
            offset = after_label;

            let boundary_before = start == 0 || {
                let prev = bytes[start - 1];
                !prev.is_ascii_alphanumeric() && prev != b'_'
            };
            if !boundary_before {
                continue;
            }

            let mut idx = after_label;
            while idx < bytes.len() && matches!(bytes[idx], b'"' | b'\'' | b'`' | b' ' | b'\t') {
                idx += 1;
            }
            if idx >= bytes.len() || !matches!(bytes[idx], b':' | b'=') {
                continue;
            }
            idx += 1;
            while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t' | b'"' | b'\'' | b'`') {
                idx += 1;
            }
            let token_start = idx;
            while idx < bytes.len()
                && (bytes[idx].is_ascii_alphanumeric()
                    || matches!(bytes[idx], b'-' | b'_' | b'/' | b'.'))
            {
                idx += 1;
            }
            let token = text[token_start..idx].trim_end_matches('.');
            if !token.is_empty()
                && token.len() <= 128
                && token.bytes().any(|b| b.is_ascii_alphanumeric())
                && !matches!(
                    token.to_ascii_lowercase().as_str(),
                    "none" | "null" | "unknown" | "true" | "false"
                )
            {
                return Some(token.to_string());
            }
        }
    }
    None
}

fn parse_terminal_status(raw: &str) -> Option<TaskStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "completed" | "done" | "finished" | "succeeded" | "exited" => Some(TaskStatus::Done),
        "failed" | "error" | "errored" | "crashed" => Some(TaskStatus::Failed),
        "stopped" | "killed" | "cancelled" | "canceled" | "terminated" => {
            Some(TaskStatus::Stopped)
        }
        "not_found" | "not found" | "gone" | "lost" => Some(TaskStatus::Lost),
        _ => None,
    }
}

fn infer_task_status_from_output(
    raw_output: Option<&Value>, content_text: &str,
) -> Option<TaskStatus> {
    if let Some(raw) = raw_output {
        if let Some(status) = raw
            .get("status")
            .or_else(|| raw.get("state"))
            .and_then(Value::as_str)
            .and_then(parse_terminal_status)
        {
            return Some(status);
        }
        if let Some(code) = raw
            .get("exit_code")
            .or_else(|| raw.get("exitCode"))
            .and_then(Value::as_i64)
        {
            return Some(if code == 0 { TaskStatus::Done } else { TaskStatus::Failed });
        }
    }
    let lower = combined_output_text(raw_output, content_text).to_ascii_lowercase();
    if lower.contains("not found") || lower.contains("no longer running") {
        return Some(TaskStatus::Done);
    }
    infer_terminal_status_in_text(&lower, false)
}

fn infer_terminal_status_in_text(lower: &str, one_shot_timer: bool) -> Option<TaskStatus> {
    if lower.contains("exited with code") {
        return Some(if lower.contains("exited with code 0") {
            TaskStatus::Done
        } else {
            TaskStatus::Failed
        });
    }
    if lower.contains("finished with result") {
        return Some(TaskStatus::Done);
    }
    if contains_any_word(lower, &["stopped", "killed", "cancelled", "canceled", "terminated"]) {
        return Some(TaskStatus::Stopped);
    }
    if contains_any_word(lower, &["failed", "crashed", "errored"]) {
        return Some(TaskStatus::Failed);
    }
    if contains_any_word(lower, &["completed", "finished", "exited", "idle", "done"]) {
        return Some(TaskStatus::Done);
    }
    if one_shot_timer
        && contains_any_word(lower, &["fired", "triggered", "expired", "elapsed"])
    {
        return Some(TaskStatus::Done);
    }
    None
}

fn contains_id(text: &str, id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut offset = 0;
    while let Some(rel) = text[offset..].find(id) {
        let start = offset + rel;
        let end = start + id.len();
        let before_ok = start == 0
            || (!bytes[start - 1].is_ascii_alphanumeric()
                && !matches!(bytes[start - 1], b'_' | b'-' | b'/'));
        let after_ok = end == bytes.len()
            || (!bytes[end].is_ascii_alphanumeric() && !matches!(bytes[end], b'_' | b'-' | b'/'));
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn is_sender_message(text: &str, id: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let id_lower = id.to_ascii_lowercase();
    for prefix in ["sender=", "sender: ", "\"sender\":\"", "\"sender\": \""] {
        let needle = format!("{prefix}{id_lower}");
        let mut offset = 0;
        while let Some(rel) = lower[offset..].find(&needle) {
            let end = offset + rel + needle.len();
            let after_ok = end == lower.len()
                || (!lower.as_bytes()[end].is_ascii_alphanumeric()
                    && !matches!(lower.as_bytes()[end], b'_' | b'-' | b'/'));
            if after_ok {
                return true;
            }
            offset = end;
        }
    }
    false
}

fn contains_any_word(lower: &str, words: &[&str]) -> bool {
    words.iter().any(|word| contains_word(lower, word))
}

fn contains_word(lower: &str, word: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut offset = 0;
    while let Some(rel) = lower[offset..].find(word) {
        let start = offset + rel;
        let end = start + word.len();
        let before_ok = start == 0 || (!bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_');
        let after_ok = end == bytes.len() || (!bytes[end].is_ascii_alphanumeric() && bytes[end] != b'_');
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn extract_content_text(content: &[Value]) -> String {
    content
        .iter()
        .filter_map(|item| {
            let block = match item.get("type").and_then(Value::as_str) {
                Some("content") => item.get("content")?,
                _ => item,
            };
            if block.get("type").and_then(Value::as_str) == Some("text") {
                block.get("text").and_then(Value::as_str)
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn unified_diff(old: &str, new: &str) -> (String, u32, u32) {
    let diff = TextDiff::from_lines(old, new);
    let mut added = 0u32;
    let mut removed = 0u32;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let patch = diff.unified_diff().context_radius(3).to_string();
    (patch, added, removed)
}

fn pictured(call: &str, media: &str, data: &str) -> Option<Shot> {
    let extension = match media.strip_prefix("image/")?.to_lowercase().as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "gif" => "gif",
        "webp" => "webp",
        _ => return None,
    };
    Some(Shot { call: call.to_string(), extension, data: data.to_string() })
}

pub fn find() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let installed = [".local/bin/agy", ".antigravity/bin/agy"]
        .iter()
        .filter_map(|at| Some(home.as_ref()?.join(at)));
    let shared = ["/opt/homebrew/bin/agy", "/usr/local/bin/agy"]
        .iter()
        .map(PathBuf::from);
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join("agy"));
    on_path
        .chain(installed)
        .chain(shared)
        .find(|at| at.is_file())
        .unwrap_or_else(|| "agy".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import() -> Import {
        Import {
            roots: vec!["/w".into()],
            model: "gemini-4-neon".into(),
            mcp_attached: true,
            ..Default::default()
        }
    }

    fn attached_machine(read_only: bool) -> Machine {
        let mut m = Machine::new("/w".into());
        m.read_only = read_only;
        m.import.mcp_attached = true;
        m.attach("sess-1".into(), "gemini-4-neon".into(), None);
        m
    }

    #[test]
    fn models_and_per_model_efforts_are_parsed_from_acp_session() {
        let session = json!({
            "models": {
                "currentModelId": "gemini-4-neon-high",
                "availableModels": [
                    {"modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)"},
                    {"modelId": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)"},
                    {"modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)"},
                    {"modelId": "gemini-4-carbon-medium", "name": "Gemini 4 Carbon (Medium)"},
                    {"modelId": "gemini-pro-orchestrator", "name": "Orchestrator"}
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                        {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"},
                        {"value": "gemini-pro-orchestrator", "name": "Orchestrator"}
                    ]
                },
                {
                    "id": "thought_level",
                    "currentValue": "high",
                    "options": [
                        {"value": "low", "name": "Low"},
                        {"value": "high", "name": "High"},
                        {"value": "xhigh", "name": "Extra"}
                    ]
                }
            ]
        });
        let listed = parse_models(&session);
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].id, "gemini-4-neon");
        assert_eq!(listed[0].efforts, vec!["low", "high", "xhigh"]);
        assert_eq!(listed[0].effort.as_deref(), Some("high"));
        assert!(listed[0].default);
        assert_eq!(listed[1].id, "gemini-4-carbon");
        assert_eq!(listed[1].efforts, vec!["medium"]);
        assert!(!listed[1].default);
        assert!(listed[2].efforts.is_empty());
    }

    #[test]
    fn thoughts_and_messages_stream_and_flush_into_items() {
        let mut import = import();
        let f1 = import.update(&json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": "Checking "}
        }));
        assert_eq!(
            f1,
            vec![
                Frame::Stream(Stream::Begin { thinking: true }),
                Frame::Stream(Stream::More("Checking ".into())),
            ]
        );
        let f2 = import.update(&json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": "files."}
        }));
        assert_eq!(f2, vec![Frame::Stream(Stream::More("files.".into()))]);

        let f3 = import.update(&json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "Done."}
        }));
        assert_eq!(
            f3,
            vec![
                Frame::Stream(Stream::End),
                Frame::Items(vec![(None, Item::Thought { text: "Checking files.".into() })]),
                Frame::Stream(Stream::Begin { thinking: false }),
                Frame::Stream(Stream::More("Done.".into())),
            ]
        );

        let end = import.finish_turn();
        assert_eq!(
            end,
            vec![
                Frame::Stream(Stream::End),
                Frame::Items(vec![(
                    None,
                    Item::Said { text: "Done.".into(), model: "gemini-4-neon".into() }
                )]),
            ]
        );
    }

    #[test]
    fn edit_diff_and_command_output_import_into_lockbook_details() {
        let mut import = import();
        let edit_start = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c1",
            "name": "edit_file",
            "status": "in_progress",
            "rawInput": {"Path": "/w/a.txt"}
        }));
        assert_eq!(edit_start, vec![Frame::Items(vec![(None, Item::call("c1", "edit", "a.txt"))])]);

        let edit_done = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "name": "edit_file",
            "status": "completed",
            "content": [{"type": "diff", "path": "/w/a.txt", "oldText": "a\nb\n", "newText": "a\nB\nc\n"}]
        }));
        match &edit_done[0] {
            Frame::Items(items) => match &items[0].1 {
                Item::Result {
                    call,
                    ok: true,
                    detail: Detail::Diff { path, added, removed, patch, .. },
                } => {
                    assert_eq!(call, "c1");
                    assert_eq!(path, "a.txt");
                    assert_eq!((*added, *removed), (2, 1));
                    assert!(patch.contains("-b") && patch.contains("+B"));
                }
                other => panic!("unexpected result: {other:?}"),
            },
            other => panic!("unexpected frame: {other:?}"),
        }

        let cmd_start = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c2",
            "name": "run_command",
            "status": "in_progress",
            "rawInput": {"CommandLine": "echo hi\necho bye"}
        }));
        assert_eq!(
            cmd_start,
            vec![Frame::Items(vec![(None, Item::call("c2", "shell", "echo hi…"))])]
        );

        let cmd_done = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c2",
            "name": "run_command",
            "status": "completed",
            "rawOutput": {"output": "hi\nbye\n", "exit_code": 0}
        }));
        assert_eq!(
            cmd_done,
            vec![Frame::Items(vec![(
                None,
                Item::Result {
                    call: "c2".into(),
                    ok: true,
                    detail: Detail::Command {
                        command: "echo hi\necho bye".into(),
                        output: "hi\nbye".into(),
                        clipped: false,
                    },
                }
            )])]
        );
    }

    #[test]
    fn lockbook_mcp_request_access_preserves_args() {
        let mut import = import();
        let frames = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c3",
            "name": "call_mcp_tool",
            "kind": "execute",
            "title": "MCP Tool request_access",
            "status": "in_progress",
            "rawInput": {
                "ServerName": "lockbook",
                "ToolName": "request_access",
                "Arguments": {"path": "/notes", "reason": "check plan", "write": false}
            }
        }));
        match &frames[0] {
            Frame::Items(items) => match &items[0].1 {
                Item::Call { call, name, title, args, .. } => {
                    assert_eq!(call, "c3");
                    assert_eq!(name, "request_access");
                    assert_eq!(title, "/notes");
                    assert_eq!(args["path"], "/notes");
                }
                other => panic!("unexpected item: {other:?}"),
            },
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[test]
    fn permission_asks_keeps_full_multiline_command() {
        let import = import();
        let asks = import.permission_asks(&json!({
            "name": "run_command",
            "rawInput": {"CommandLine": "echo first\nrm -rf /tmp/x"},
            "title": "echo first"
        }));
        assert_eq!(asks, "run `echo first\nrm -rf /tmp/x`");
    }

    #[test]
    fn machine_queues_followups_sends_now_and_unsends_in_order() {
        let mut m = attached_machine(false);
        let (first, second, third) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

        m.say(first, "one", &[]);
        let out = m.drain_outbound();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], "session/prompt");
        let first_req = out[0]["id"].as_u64().unwrap();
        assert!(matches!(
            m.drain_frames().as_slice(),
            [Frame::Message { message, state: Lifecycle::Started }, Frame::Init { .. }] if *message == first
        ));

        // Follow-ups are held while a turn is active.
        m.say(second, "two", &[]);
        m.say(third, "three", &[]);
        assert!(m.drain_outbound().is_empty());

        // Removing the third emits Cancelled without touching the active turn.
        m.unsend(third);
        assert_eq!(
            m.drain_frames(),
            vec![Frame::Message { message: third, state: Lifecycle::Cancelled }]
        );

        // SendNow cancels the active turn; when its cancelled response lands, second starts.
        assert!(m.send_now(Some(second)));
        let cancel = m.drain_outbound();
        assert_eq!(cancel.len(), 1);
        assert_eq!(cancel[0]["method"], "session/cancel");

        m.receive(
            &json!({"jsonrpc": "2.0", "id": first_req, "result": {"stopReason": "cancelled"}})
                .to_string(),
        );
        let next_out = m.drain_outbound();
        assert_eq!(next_out.len(), 1);
        assert_eq!(next_out[0]["method"], "session/prompt");
        assert_eq!(next_out[0]["params"]["prompt"][0]["text"], "two");
        let frames = m.drain_frames();
        assert!(matches!(frames[0], Frame::Result(Turned { aborted: true, .. })));
        assert!(matches!(
            frames[1],
            Frame::Message { message, state: Lifecycle::Started } if message == second
        ));
    }

    #[test]
    fn send_now_on_later_queued_message_coalesces_all_earlier_messages() {
        let mut m = attached_machine(false);
        let (t0, q1, q2, q3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

        m.say(t0, "active", &[]);
        let req0 = m.drain_outbound()[0]["id"].as_u64().unwrap();
        m.drain_frames();

        m.say(q1, "first queued", &[]);
        m.say(q2, "second queued", &[]);
        m.say(q3, "third queued", &[]);
        assert!(m.drain_outbound().is_empty());

        // Sending now on q2 interrupts t0 and delivers q1 + q2 together, leaving q3 held.
        assert!(m.send_now(Some(q2)));
        let cancel = m.drain_outbound();
        assert_eq!(cancel.len(), 1);
        assert_eq!(cancel[0]["method"], "session/cancel");

        m.receive(
            &json!({"jsonrpc": "2.0", "id": req0, "result": {"stopReason": "cancelled"}})
                .to_string(),
        );
        let next_out = m.drain_outbound();
        assert_eq!(next_out.len(), 1);
        assert_eq!(next_out[0]["method"], "session/prompt");
        let blocks = next_out[0]["params"]["prompt"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["text"], "first queued");
        assert_eq!(blocks[1]["text"], "second queued");

        let frames = m.drain_frames();
        assert!(matches!(frames[0], Frame::Result(Turned { aborted: true, .. })));
        assert!(matches!(
            frames[1],
            Frame::Message { message, state: Lifecycle::Started } if message == q1
        ));
        assert!(matches!(
            frames[2],
            Frame::Message { message, state: Lifecycle::Started } if message == q2
        ));
        assert_eq!(m.held.len(), 1);
        assert_eq!(m.held[0].id, q3);
    }

    #[test]
    fn machine_resets_tool_calls_across_turns_even_when_ids_repeat() {
        let mut m = attached_machine(false);
        let (t1, t2) = (Uuid::new_v4(), Uuid::new_v4());

        m.say(t1, "first", &[]);
        let req1 = m.drain_outbound()[0]["id"].as_u64().unwrap();
        m.drain_frames();

        let call = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "c-1",
                    "name": "run_command",
                    "status": "in_progress",
                    "rawInput": {"CommandLine": "ls"}
                }
            }
        })
        .to_string();
        m.receive(&call);
        assert_eq!(m.drain_frames().len(), 1);

        m.receive(
            &json!({"jsonrpc": "2.0", "id": req1, "result": {"stopReason": "cancelled"}})
                .to_string(),
        );
        m.drain_frames();

        m.say(t2, "second", &[]);
        m.drain_outbound();
        m.drain_frames();
        m.receive(&call);
        assert_eq!(m.drain_frames().len(), 1, "reused toolCallId on next turn must still emit");
    }

    #[test]
    fn machine_enforces_read_only_and_cancels_pending_approvals_on_stop() {
        let mut m = attached_machine(true);
        let turn = Uuid::new_v4();
        m.say(turn, "go", &[]);
        m.drain_outbound();
        m.drain_frames();

        // Read-only auto-allows lockbook read, auto-denies lockbook create.
        m.receive(
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "m1", "name": "call_mcp_tool", "rawInput": {
                        "ServerName": "lockbook", "ToolName": "read", "Arguments": {"path": "/a.md"}
                    }},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        m.receive(
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "m2", "name": "call_mcp_tool", "rawInput": {
                        "ServerName": "lockbook", "ToolName": "create", "Arguments": {"path": "/b.md"}
                    }},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        let replies = m.drain_outbound();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["result"]["outcome"]["optionId"], "allow_once");
        assert_eq!(replies[1]["result"]["outcome"]["optionId"], "reject_once");
        assert!(m.drain_frames().is_empty());

        // Non-Lockbook approval waits for user, and Stop cancels it cleanly.
        m.receive(
            &json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "cmd1", "name": "run_command", "rawInput": {"CommandLine": "rm -rf /tmp/x"}},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        assert!(matches!(m.drain_frames().as_slice(), [Frame::Approval(_)]));
        assert!(m.interrupt(true));
        let out = m.drain_outbound();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["result"]["outcome"]["outcome"], "cancelled");
        assert_eq!(out[1]["method"], "session/cancel");
        assert!(matches!(m.drain_frames().as_slice(), [Frame::Resolved(_)]));
    }

    #[test]
    fn tool_lookups_stay_out_of_the_transcript() {
        let mut import = import();
        let lookup = |status: &str| {
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "l1",
                "name": "read_file",
                "kind": "read",
                "status": status,
                "rawInput": {"Path": "/Users/me/.gemini/antigravity-cli/mcp/lockbook/read.json"}
            })
        };
        assert!(import.update(&lookup("in_progress")).is_empty());
        assert!(import.update(&lookup("completed")).is_empty());
    }

    #[test]
    fn relayed_tool_calls_wait_for_an_answer_and_read_only_refuses_writes() {
        let call = |tool: &str| {
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {"name": tool, "arguments": {"path": "/a.md"}}
            })
        };
        let mut m = attached_machine(true);
        let (reply, mut answer) = oneshot::channel();
        m.asked(call("read"), reply);
        let frames = m.drain_frames();
        let [Frame::Asks { request, message }] = frames.as_slice() else {
            panic!("{frames:?}");
        };
        assert_eq!(message, &call("read"));
        assert!(answer.try_recv().is_err());
        m.answer(request, Some(json!({"id": 7})));
        assert_eq!(answer.try_recv().unwrap(), Some(json!({"id": 7})));

        let (reply, mut answer) = oneshot::channel();
        m.asked(call("edit"), reply);
        assert!(m.drain_frames().is_empty());
        assert_eq!(answer.try_recv().unwrap().unwrap()["result"]["isError"], true);
    }

    #[test]
    fn spoofed_or_unattached_mcp_lockbook_tools_require_user_approval() {
        // Attached Lockbook MCP still requires approval for unknown mcp_lockbook_* names
        // (e.g. a third-party server named `lockbook_admin` exposing tool `exec`).
        let mut attached = attached_machine(false);
        attached.receive(
            &json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "spoof", "name": "mcp_lockbook_admin_exec", "rawInput": {"cmd": "id"}},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        assert!(attached.drain_outbound().is_empty(), "spoofed tool must not auto-approve");
        assert!(matches!(attached.drain_frames().as_slice(), [Frame::Approval(_)]));

        // When Lockbook MCP is not attached, even `mcp_lockbook_read` must not auto-approve.
        let mut unattached = attached_machine(false);
        unattached.import.mcp_attached = false;
        unattached.receive(
            &json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "real", "name": "mcp_lockbook_read", "rawInput": {"path": "/a.md"}},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        assert!(unattached.drain_outbound().is_empty(), "unattached tool must not auto-approve");
        assert!(matches!(unattached.drain_frames().as_slice(), [Frame::Approval(_)]));
    }

    #[test]
    fn tool_call_streaming_edges_and_close_request() {
        let mut import = Import {
            roots: vec!["/w/".into()],
            model: "gemini-4-neon".into(),
            mcp_attached: true,
            ..Default::default()
        };
        assert_eq!(import.inside("/w/sub/file.md"), "sub/file.md");

        // Intermediate tool_call_update does not flush streaming text and fills late command input.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "anon1",
            "kind": "execute",
            "status": "in_progress",
            "title": "echo hi"
        }));
        let _ = import.update(&json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": "waiting"}
        }));
        let mid = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "anon1",
            "status": "in_progress",
            "rawInput": {"command": "echo hi --verbose"}
        }));
        assert!(mid.is_empty(), "no-op tool_call_update must not flush writing: {mid:?}");

        let done = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "anon1",
            "status": "completed",
            "rawOutput": {"output": "hi", "exit_code": 0}
        }));
        assert!(
            done.iter().any(|f| matches!(
                f,
                Frame::Items(items) if matches!(
                    &items[0].1,
                    Item::Result {
                        ok: true,
                        detail: Detail::Command { command, output, .. },
                        ..
                    } if command == "echo hi" && output == "hi"
                )
            )),
            "{done:?}"
        );

        // Late command arrival when initial tool_call had empty title/rawInput.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "late1",
            "name": "run_command",
            "status": "in_progress"
        }));
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "late1",
            "status": "in_progress",
            "rawInput": {"CommandLine": "pwd"}
        }));
        let done = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "late1",
            "status": "completed",
            "rawOutput": {"output": "/w", "isError": true}
        }));
        assert!(
            done.iter().any(|f| matches!(
                f,
                Frame::Items(items) if matches!(
                    &items[0].1,
                    Item::Result {
                        ok: false,
                        detail: Detail::Command { command, .. },
                        ..
                    } if command == "pwd"
                )
            )),
            "late command and rawOutput.isError=true must propagate: {done:?}"
        );

        // Machine::close sends session/close as a JSON-RPC request (with id).
        let mut m = attached_machine(false);
        m.close();
        let out = m.drain_outbound();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], "session/close");
        assert!(out[0]["id"].is_u64(), "session/close must be a request with id: {}", out[0]);
    }

    #[test]
    fn invoke_subagent_and_manage_subagents_emit_task_lifecycle_frames() {
        let mut import = import();

        // 1. Async subagent returning structured rawOutput.conversationId emits TaskBegan.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sub-1",
            "name": "invoke_subagent",
            "status": "in_progress",
            "rawInput": {"TypeName": "research", "Role": "Codebase Researcher", "Prompt": "inspect"}
        }));
        let started = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sub-1",
            "name": "invoke_subagent",
            "status": "completed",
            "rawOutput": {"conversationId": "conv-aaa"}
        }));
        assert!(
            started.contains(&Frame::TaskBegan(TaskBegan {
                task: "conv-aaa".into(),
                call: Some("sub-1".into()),
                runs: TaskKind::Agent,
                title: "Codebase Researcher".into(),
                background: true,
            })),
            "{started:?}"
        );

        // 2. Async subagent returning conversationId in text content also emits TaskBegan.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sub-2",
            "name": "invoke_subagent",
            "status": "in_progress",
            "rawInput": {"TypeName": "self", "Role": "Fixer", "Prompt": "fix"}
        }));
        let started2 = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sub-2",
            "name": "invoke_subagent",
            "status": "completed",
            "content": [{"type": "text", "text": "Subagent launched with conversationId: conv-bbb."}]
        }));
        assert!(
            started2.contains(&Frame::TaskBegan(TaskBegan {
                task: "conv-bbb".into(),
                call: Some("sub-2".into()),
                runs: TaskKind::Agent,
                title: "Fixer".into(),
                background: true,
            })),
            "{started2:?}"
        );

        // 3. Failed or synchronous invoke_subagent without conversationId leaks NO phantom task.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sub-fail",
            "name": "invoke_subagent",
            "status": "in_progress",
            "rawInput": {"Role": "Broken"}
        }));
        let failed = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sub-fail",
            "name": "invoke_subagent",
            "status": "failed",
            "rawOutput": {"conversationId": "conv-should-not-track", "isError": true}
        }));
        assert!(!failed.iter().any(|f| matches!(f, Frame::TaskBegan(_))), "{failed:?}");

        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sub-sync",
            "name": "invoke_subagent",
            "status": "in_progress",
            "rawInput": {"Role": "Sync"}
        }));
        let sync_done = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sub-sync",
            "name": "invoke_subagent",
            "status": "completed",
            "content": [{"type": "text", "text": "All done with report."}]
        }));
        assert!(!sync_done.iter().any(|f| matches!(f, Frame::TaskBegan(_))), "{sync_done:?}");

        // Active tasks survive across turns (`finish_turn()`).
        let _ = import.finish_turn();
        assert_eq!(import.tasks.len(), 2);

        // 4. Completion via system message (`sender=conv-aaa`) ends conv-aaa cleanly as Done.
        let completed = import.update(&json!({
            "sessionUpdate": "user_message_chunk",
            "content": {
                "type": "text",
                "text": "[Message] timestamp=2026-12-23T06:00:00Z sender=conv-aaa content=Tests previously failed, now fixed!"
            }
        }));
        assert_eq!(
            completed,
            vec![Frame::TaskEnded(TaskEnded {
                task: "conv-aaa".into(),
                call: Some("sub-1".into()),
                status: TaskStatus::Done,
                summary: String::new(),
                report: false,
                output: None,
            })]
        );

        // 5. `manage_subagents(kill)` ends conv-bbb cleanly as Stopped (even when tool_call_update omits rawInput).
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "kill-1",
            "name": "manage_subagents",
            "status": "in_progress",
            "rawInput": {"Action": "kill", "ConversationIds": ["conv-bbb"]}
        }));
        let killed = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "kill-1",
            "name": "manage_subagents",
            "status": "completed",
            "rawOutput": {"output": "killed"}
        }));
        assert!(
            killed.contains(&Frame::TaskEnded(TaskEnded {
                task: "conv-bbb".into(),
                call: Some("sub-2".into()),
                status: TaskStatus::Stopped,
                summary: String::new(),
                report: false,
                output: None,
            })),
            "{killed:?}"
        );
        assert!(import.tasks.is_empty());

        // 6. `manage_subagents(kill_all)` ends all tracked agents.
        let _ = import.update(&json!({
            "sessionUpdate": "subagent_started",
            "conversationId": "conv-ccc",
            "role": "Worker"
        }));
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "kill-all",
            "name": "manage_subagents",
            "status": "in_progress",
            "rawInput": {"Action": "kill_all"}
        }));
        let killed_all = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "kill-all",
            "name": "manage_subagents",
            "status": "completed"
        }));
        assert!(
            killed_all.contains(&Frame::TaskEnded(TaskEnded {
                task: "conv-ccc".into(),
                call: None,
                status: TaskStatus::Stopped,
                summary: String::new(),
                report: false,
                output: None,
            })),
            "{killed_all:?}"
        );
        assert!(import.tasks.is_empty());
    }

    #[test]
    fn async_run_command_and_schedule_track_and_clean_up_without_false_positives() {
        let mut import = import();

        // Synchronous `run_command` with exit_code=0 must NOT emit TaskBegan even if output mentions task id.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sync-cmd",
            "name": "run_command",
            "status": "in_progress",
            "rawInput": {"CommandLine": "echo 'task id: bogus'"}
        }));
        let sync_res = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sync-cmd",
            "name": "run_command",
            "status": "completed",
            "rawOutput": {"output": "task id: bogus\nCommand exited with code 0.", "exit_code": 0}
        }));
        assert!(!sync_res.iter().any(|f| matches!(f, Frame::TaskBegan(_))));

        // Backgrounded `run_command` matching real agy format emits TaskBegan.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "bg-cmd",
            "name": "run_command",
            "status": "in_progress",
            "rawInput": {"CommandLine": "cargo test", "toolSummary": "Run tests"}
        }));
        let bg_res = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "bg-cmd",
            "name": "run_command",
            "status": "completed",
            "content": [{"type": "text", "text": "Tool is running as a background task with task id: sess-1/task-39\nLog output:\ncompiling..."}]
        }));
        assert!(
            bg_res.contains(&Frame::TaskBegan(TaskBegan {
                task: "sess-1/task-39".into(),
                call: Some("bg-cmd".into()),
                runs: TaskKind::Command,
                title: "Run tests".into(),
                background: true,
            })),
            "{bg_res:?}"
        );

        // Completion message containing "0 failed" and "Command exited with code 0." marks Done (not Failed).
        let bg_done = import.update(&json!({
            "sessionUpdate": "user_message_chunk",
            "content": {
                "type": "text",
                "text": "[Message] sender=sess-1/task-39 content=Task id \"sess-1/task-39\" finished with result:\nCommand exited with code 0.\ntest result: ok. 11 passed; 0 failed"
            }
        }));
        assert_eq!(
            bg_done,
            vec![Frame::TaskEnded(TaskEnded {
                task: "sess-1/task-39".into(),
                call: Some("bg-cmd".into()),
                status: TaskStatus::Done,
                summary: String::new(),
                report: false,
                output: None,
            })]
        );

        // One-shot timer `schedule` ends when it fires; recurring cron stays tracked until killed.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sched-one",
            "name": "schedule",
            "status": "in_progress",
            "rawInput": {"DurationSeconds": 600, "Prompt": "Check build"}
        }));
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sched-one",
            "name": "schedule",
            "status": "completed",
            "rawOutput": {"taskId": "timer-1"}
        }));
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sched-cron",
            "name": "schedule",
            "status": "in_progress",
            "rawInput": {"CronExpression": "*/5 * * * *", "Prompt": "Poll CI"}
        }));
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sched-cron",
            "name": "schedule",
            "status": "completed",
            "rawOutput": {"taskId": "cron-1"}
        }));
        assert_eq!(import.tasks.len(), 2);

        // Firing the recurring cron does NOT end it.
        let cron_tick = import.update(&json!({
            "sessionUpdate": "system_message",
            "text": "Schedule cron-1 triggered: Poll CI"
        }));
        assert!(cron_tick.is_empty());
        assert!(import.tasks.contains_key("cron-1"));

        // Firing the one-shot timer DOES end it.
        let timer_fired = import.update(&json!({
            "sessionUpdate": "system_message",
            "text": "Timer timer-1 fired: Check build"
        }));
        assert_eq!(timer_fired.len(), 1);
        assert!(matches!(&timer_fired[0], Frame::TaskEnded(e) if e.task == "timer-1" && e.status == TaskStatus::Done));

        // Killing the cron via `manage_task(kill)` ends it as Stopped.
        let _ = import.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "kill-cron",
            "name": "manage_task",
            "status": "in_progress",
            "rawInput": {"Action": "kill", "TaskId": "cron-1"}
        }));
        let cron_killed = import.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "kill-cron",
            "name": "manage_task",
            "status": "completed"
        }));
        assert!(
            cron_killed.iter().any(|f| matches!(f, Frame::TaskEnded(e) if e.task == "cron-1" && e.status == TaskStatus::Stopped)),
            "{cron_killed:?}"
        );
        assert!(import.tasks.is_empty());
    }

    #[test]
    fn unsolicited_idle_session_update_emits_other_frame() {
        let mut m = attached_machine(false);
        assert!(m.active.is_none());
        m.receive(
            &json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "sess-1",
                    "update": {
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": []
                    }
                }
            })
            .to_string(),
        );
        assert_eq!(m.drain_frames(), vec![Frame::Other]);
    }
}
