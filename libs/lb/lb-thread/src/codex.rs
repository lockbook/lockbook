use crate::claude::{OUTPUT_MAX, PATCH_MAX, REPORT_MAX, TEXT_MAX, head, one_line, tail, title};
use crate::harness::{
    Approval, Frame, Lifecycle, Model, Picture, ServiceTier, Session, Shot, Spawn, Stream, Turned,
};
use crate::process::Process;
use crate::render::DECLINED;
use crate::{Error, Serve, TOOLS, allowed_read_only};
use lb_rs::model::thread::{Detail, Item};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use uuid::Uuid;

pub(crate) const HARNESS: &str = "codex";

const SHOT_MAX: u64 = 8 << 20;
const SHAKE: Duration = Duration::from_secs(60);
const STEER_TRIES: u8 = 3;
const QUIET: [&str; 11] = [
    "account/rateLimits/updated",
    "item/commandExecution/outputDelta",
    "item/commandExecution/terminalInteraction",
    "item/fileChange/outputDelta",
    "item/reasoning/textDelta",
    "mcpServer/startupStatus/updated",
    "remoteControl/status/changed",
    "skills/changed",
    "thread/tokenUsage/updated",
    "turn/diff/updated",
    "turn/moderationMetadata",
];

pub(crate) struct Running {
    process: Process,
    outbox: Option<UnboundedSender<String>>,
    stdout: Lines<BufReader<ChildStdout>>,
    thread: String,
    cwd: String,
    fresh: bool,
    read_only: bool,
    model: Option<String>,
    effort: Option<String>,
    asked: u64,
    pending: HashMap<u64, Pending>,
    turn: Option<String>,
    starting: bool,
    stopping: bool,
    held: VecDeque<Message>,
    cancelled: HashSet<Uuid>,
    delivered: HashSet<Uuid>,
    requests: HashMap<String, Request>,
    import: Import,
    ready: VecDeque<Frame>,
}

struct Message {
    id: Uuid,
    input: Value,
    service_tier: Option<String>,
    tries: u8,
}

enum Pending {
    Start(Message),
    Steer(Message, String),
    Other,
}

enum Request {
    Tool(Value),
    Command(Value),
    Change(Value),
    Permissions(Value, Value),
}

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
    if !spawn.dir.is_dir() {
        return Err(Error::Codex(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let mut running = start(&spawn.opts.codex, spawn.dir)?;
    match running.begin(&spawn).await {
        Ok(()) => Ok(running),
        Err(err) => {
            let stderr = running.finish(Duration::ZERO).await;
            let left = tail(&stderr, 2_000).0;
            Err(match err {
                Error::Codex(why) if why.is_empty() && !left.is_empty() => Error::Codex(left),
                Error::Codex(why) if why.is_empty() => {
                    Error::Codex("Codex exited before the turn began.".into())
                }
                err => err,
            })
        }
    }
}

fn start(codex: &Path, dir: &Path) -> Result<Running, Error> {
    let mut command = Command::new(codex);
    command.current_dir(dir).arg("app-server");
    let (process, mut stdin, stdout) = Process::spawn(command)
        .map_err(|err| Error::Codex(format!("couldn't start {}: {err}", codex.display())))?;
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
        thread: String::new(),
        cwd: dir.to_string_lossy().into_owned(),
        fresh: false,
        read_only: false,
        model: None,
        effort: None,
        asked: 0,
        pending: HashMap::new(),
        turn: None,
        starting: false,
        stopping: false,
        held: VecDeque::new(),
        cancelled: HashSet::new(),
        delivered: HashSet::new(),
        requests: HashMap::new(),
        import: Import::default(),
        ready: VecDeque::new(),
    })
}

pub async fn models(codex: &Path) -> Result<Vec<Model>, Error> {
    let mut running = start(codex, &std::env::temp_dir())?;
    let listed = async {
        running.handshake().await?;
        let mut models = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let page = running
                .call("model/list", json!({"cursor": cursor, "includeHidden": false}))
                .await?;
            let listed = page.get("data").and_then(Value::as_array);
            models.extend(listed.into_iter().flatten().filter_map(model));
            cursor = page.get("nextCursor").cloned().unwrap_or(Value::Null);
            if cursor.is_null() {
                return Ok(models);
            }
        }
    };
    let listed = listed.await;
    running.finish(Duration::ZERO).await;
    listed
}

fn model(listed: &Value) -> Option<Model> {
    let text = |key: &str| listed.get(key).and_then(Value::as_str).map(str::to_string);
    let efforts = listed
        .get("supportedReasoningEfforts")
        .and_then(Value::as_array);
    let effort = |option: &Value| option.get("reasoningEffort")?.as_str().map(str::to_string);
    let service_tiers = listed["serviceTiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tier| {
            let id = tier["id"].as_str()?;
            let name = tier["name"].as_str()?;
            if id.is_empty() || id == "default" || name.is_empty() {
                return None;
            }
            Some(ServiceTier { id: id.into(), name: name.into() })
        })
        .collect();
    Some(Model {
        id: text("id").or(text("model"))?,
        name: text("displayName").or(text("id"))?,
        description: text("description").filter(|d| !d.trim().is_empty()),
        efforts: efforts.into_iter().flatten().filter_map(effort).collect(),
        effort: text("defaultReasoningEffort"),
        service_tiers,
        default: listed.get("isDefault").and_then(Value::as_bool) == Some(true),
    })
}

fn permission(mode: Option<&str>) -> (&'static str, &'static str) {
    match mode {
        Some("read-only") => ("on-request", "read-only"),
        Some("full-access") => ("never", "danger-full-access"),
        _ => ("on-request", "workspace-write"),
    }
}

impl Running {
    async fn begin(&mut self, spawn: &Spawn<'_>) -> Result<(), Error> {
        self.handshake().await?;
        let account = self
            .call("account/read", json!({"refreshToken": false}))
            .await?;
        let signed_in = account
            .get("account")
            .is_some_and(|account| !account.is_null());
        let needs = account.get("requiresOpenaiAuth").and_then(Value::as_bool);
        if !signed_in && needs != Some(false) {
            return Err(Error::Codex(
                "Codex isn't signed in on this device. Run `codex login` in a terminal, then send \
                 again."
                    .into(),
            ));
        }
        let (tools, instructions) = match &spawn.opts.serve {
            Some(serve) => served(serve).await,
            None => (None, None),
        };
        self.model = spawn.model.map(str::to_string);
        self.effort = spawn.effort.map(str::to_string);
        let (approval, sandbox) = permission(spawn.permission_mode);
        self.read_only = sandbox == "read-only";
        let mut settings = json!({
            "cwd": spawn.dir,
            "approvalPolicy": approval,
            "sandbox": sandbox,
        });
        if let Some(model) = spawn.model {
            settings["model"] = json!(model);
        }
        if let Some(mut instructions) = instructions {
            if self.read_only {
                instructions.push_str("\n\nLockbook is read only. You can list, search, read and request read access.");
            }
            settings["developerInstructions"] = json!(instructions);
        }
        let new = |settings: &Value| {
            let mut params = settings.clone();
            if let Some(tools) = &tools {
                params["dynamicTools"] = tools.clone();
            }
            params
        };
        let begun = match spawn.session {
            Session::New(_) => {
                self.fresh = true;
                self.call("thread/start", new(&settings)).await?
            }
            Session::Resume(thread) => {
                let mut params = settings.clone();
                params["threadId"] = json!(thread);
                params["excludeTurns"] = json!(true);
                self.call("thread/resume", params).await?
            }
            Session::Fork { from, at, .. } => match self.before(from, at).await? {
                None => {
                    self.fresh = true;
                    self.call("thread/start", new(&settings)).await?
                }
                Some(turn) => {
                    let mut params = settings.clone();
                    params["threadId"] = json!(from);
                    params["beforeTurnId"] = json!(turn);
                    params["excludeTurns"] = json!(true);
                    self.call("thread/fork", params).await?
                }
            },
        };
        let text = |at: &str| begun.pointer(at).and_then(Value::as_str);
        let Some(thread) = text("/thread/id") else {
            return Err(Error::Codex("Codex began no thread".into()));
        };
        self.thread = thread.to_string();
        if let Some(cwd) = text("/thread/cwd").or(text("/cwd")) {
            self.cwd = cwd.to_string();
        }
        let given = spawn.dir.to_string_lossy().into_owned();
        let real = std::fs::canonicalize(spawn.dir).ok();
        let real = real.map(|real| real.to_string_lossy().into_owned());
        for root in [Some(self.cwd.clone()), Some(given), real]
            .into_iter()
            .flatten()
        {
            if !root.is_empty() && !self.import.roots.contains(&root) {
                self.import.roots.push(root);
            }
        }
        self.import.model = self
            .model
            .clone()
            .or(text("/model").map(str::to_string))
            .unwrap_or_default();
        Ok(())
    }

    async fn handshake(&mut self) -> Result<(), Error> {
        self.call(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "lockbook",
                    "title": "Lockbook",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "experimentalApi": true,
                    "requestAttestation": false,
                    "optOutNotificationMethods": QUIET,
                },
            }),
        )
        .await?;
        self.send(json!({"method": "initialized"}));
        Ok(())
    }

    async fn before(&mut self, thread: &str, message: &str) -> Result<Option<String>, Error> {
        let mut turns = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let params = json!({"threadId": thread, "cursor": cursor, "sortDirection": "asc"});
            let page = self.call("thread/turns/list", params).await?;
            let listed = page.get("data").and_then(Value::as_array);
            turns.extend(listed.into_iter().flatten().cloned());
            cursor = page.get("nextCursor").cloned().unwrap_or(Value::Null);
            if cursor.is_null() {
                break;
            }
        }
        let asked = |item: &Value| item.get("type").and_then(Value::as_str) == Some("userMessage");
        for (at, turn) in turns.iter().enumerate() {
            let items = turn.get("items").and_then(Value::as_array);
            let messages: Vec<&Value> = items.into_iter().flatten().filter(|i| asked(i)).collect();
            let sent =
                |item: &&Value| item.get("clientId").and_then(Value::as_str) == Some(message);
            match messages.iter().position(sent) {
                None => continue,
                Some(0) if at == 0 => return Ok(None),
                Some(0) => {
                    let id = turn.get("id").and_then(Value::as_str).unwrap_or_default();
                    return Ok(Some(id.to_string()));
                }
                Some(_) => {
                    return Err(Error::Codex(
                        "That message reached Codex while it was working, so Codex can't go back \
                         to it. Go back to an earlier one."
                            .into(),
                    ));
                }
            }
        }
        Err(Error::Codex("Codex's session no longer has that message to go back to.".into()))
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        let id = self.request(method, params, Pending::Other);
        self.pending.remove(&id);
        let answered = async {
            loop {
                let Some(line) = self.stdout.next_line().await? else { return Ok(None) };
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                match (message.get("method"), message.get("id")) {
                    (None, Some(answered)) if answered.as_u64() == Some(id) => {
                        return Ok(Some(message));
                    }
                    (Some(_), Some(asked)) => {
                        let why = "Lockbook can't answer that before the session begins";
                        self.reply_error(asked.clone(), why);
                    }
                    _ => {}
                }
            }
        };
        let answered: std::io::Result<Option<Value>> =
            match tokio::time::timeout(SHAKE, answered).await {
                Ok(answered) => answered,
                Err(_) => return Err(Error::Codex(format!("Codex didn't answer {method}"))),
            };
        let Some(message) = answered? else { return Err(Error::Codex(String::new())) };
        match message.get("error") {
            Some(error) => {
                let why = error.get("message").and_then(Value::as_str);
                Err(Error::Codex(why.unwrap_or("Codex refused the request").to_string()))
            }
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    fn send(&mut self, message: Value) -> bool {
        let mut line = message.to_string();
        line.push('\n');
        self.outbox
            .as_ref()
            .is_some_and(|outbox| outbox.send(line).is_ok())
    }

    fn request(&mut self, method: &str, params: Value, pending: Pending) -> u64 {
        self.asked += 1;
        let id = self.asked;
        self.pending.insert(id, pending);
        self.send(json!({"id": id, "method": method, "params": params}));
        id
    }

    fn reply(&mut self, id: Value, result: Value) {
        self.send(json!({"id": id, "result": result}));
    }

    fn reply_error(&mut self, id: Value, why: &str) {
        self.send(json!({"id": id, "error": {"code": -32601, "message": why}}));
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.pid()
    }

    pub(crate) fn fresh(&self) -> bool {
        self.fresh
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        loop {
            if !self.ready.is_empty() {
                return Ok(Some(self.ready.drain(..).collect()));
            }
            match self.stdout.next_line().await {
                Ok(Some(line)) => self.read(&line),
                Ok(None) => return Ok(None),
                Err(err) if err.kind() == ErrorKind::InvalidData => {}
                Err(err) => return Err(err),
            }
        }
    }

    pub(crate) fn say(
        &mut self, message: Uuid, text: &str, pictures: &[Picture], service_tier: Option<String>,
    ) -> Result<(), Error> {
        if self.outbox.is_none() {
            return Err(Error::Codex("Codex is no longer listening".into()));
        }
        let mut input = vec![json!({"type": "text", "text": text, "text_elements": []})];
        input.extend(pictures.iter().map(|picture| {
            let url = format!("data:{};base64,{}", picture.media, picture.data);
            json!({"type": "image", "url": url})
        }));
        self.deliver(Message { id: message, input: json!(input), service_tier, tries: 0 });
        Ok(())
    }

    /// A fork is tentative until Codex accepts its first turn. Keep any early
    /// notifications queued for the host, just as for an ordinary start.
    pub(crate) async fn replace(
        &mut self, message: Uuid, text: &str, pictures: &[Picture], service_tier: Option<String>,
    ) -> Result<(String, String), Error> {
        self.say(message, text, pictures, service_tier)?;
        let accepted = async {
            while self.starting {
                let Some(line) = self.stdout.next_line().await? else {
                    return Err(Error::Codex("Codex exited before accepting the edit.".into()));
                };
                self.read(&line);
            }
            if let Some(Frame::Refused { why, .. }) = self.ready.back() {
                return Err(Error::Codex(why.clone()));
            }
            Ok((self.thread.clone(), self.cwd.clone()))
        };
        tokio::time::timeout(SHAKE, accepted)
            .await
            .map_err(|_| Error::Codex("Codex didn't answer turn/start".into()))?
    }

    fn deliver(&mut self, message: Message) {
        match (self.turn.clone(), self.starting) {
            (Some(turn), _) => self.steer(message, turn),
            (None, true) => self.held.push_back(message),
            (None, false) => self.start(message),
        }
    }

    fn start(&mut self, message: Message) {
        self.starting = true;
        let mut params = json!({
            "threadId": self.thread,
            "clientUserMessageId": message.id,
            "input": message.input,
            "summary": "auto",
        });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
        // Keep the thread's own setting intact so choosing the default restores it.
        if let Some(tier) = &message.service_tier {
            params["serviceTierForTurn"] = json!(tier);
        }
        self.request("turn/start", params, Pending::Start(message));
    }

    fn steer(&mut self, mut message: Message, turn: String) {
        message.tries += 1;
        let params = json!({
            "threadId": self.thread,
            "clientUserMessageId": message.id,
            "input": message.input,
            "expectedTurnId": turn,
        });
        self.request("turn/steer", params, Pending::Steer(message, turn));
    }

    pub(crate) fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        let mut cancelled = false;
        if cancel_queued {
            for message in std::mem::take(&mut self.held) {
                let (message, state) = (message.id, Lifecycle::Cancelled);
                self.ready.push_back(Frame::Message { message, state });
                cancelled = true;
            }
            for pending in self.pending.values() {
                if let Pending::Steer(message, _) = pending {
                    self.cancelled.insert(message.id);
                    cancelled = true;
                }
            }
        }
        match (self.turn.clone(), self.starting) {
            (Some(turn), _) => {
                let params = json!({"threadId": self.thread, "turnId": turn});
                self.request("turn/interrupt", params, Pending::Other);
                Ok(())
            }
            (None, true) => {
                self.stopping = true;
                Ok(())
            }
            (None, false) if cancelled => Ok(()),
            (None, false) => Err(Error::Codex("Codex isn't working on anything".into())),
        }
    }

    pub(crate) fn unsend(&mut self, message: Uuid) {
        if let Some(at) = self.held.iter().position(|held| held.id == message) {
            self.held.remove(at);
            let state = Lifecycle::Cancelled;
            self.ready.push_back(Frame::Message { message, state });
        }
    }

    pub(crate) fn answer(&mut self, request: &str, reply: Option<Value>) -> Result<(), Error> {
        let Some(Request::Tool(id)) = self.requests.remove(request) else { return Ok(()) };
        let result = reply.as_ref().and_then(|reply| reply.get("result"));
        let error = reply
            .as_ref()
            .and_then(|reply| reply.pointer("/error/message"))
            .and_then(Value::as_str);
        let parts = result.and_then(|result| result.get("content"));
        let mut items: Vec<Value> = parts
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|part| {
                let text = |key: &str| part.get(key).and_then(Value::as_str);
                match text("type")? {
                    "text" => Some(json!({"type": "inputText", "text": text("text")?})),
                    "image" => {
                        let url = format!("data:{};base64,{}", text("mimeType")?, text("data")?);
                        Some(json!({"type": "inputImage", "imageUrl": url}))
                    }
                    _ => None,
                }
            })
            .collect();
        if let Some(error) = error {
            items.push(json!({"type": "inputText", "text": error}));
        }
        let failed = result.and_then(|result| result.get("isError")) == Some(&json!(true));
        let success = result.is_some() && error.is_none() && !failed;
        self.reply(id, json!({"contentItems": items, "success": success}));
        Ok(())
    }

    pub(crate) fn approve(&mut self, approval: &str, allow: bool) -> bool {
        let decision = if allow { "accept" } else { "decline" };
        let (id, result) = match self.requests.remove(approval) {
            Some(Request::Command(id) | Request::Change(id)) => (id, json!({"decision": decision})),
            Some(Request::Permissions(id, asked)) => {
                let granted = match allow {
                    true => granted(&asked),
                    false => json!({}),
                };
                (id, json!({"permissions": granted, "scope": "turn"}))
            }
            Some(tool @ Request::Tool(_)) => {
                self.requests.insert(approval.to_string(), tool);
                return false;
            }
            None => return false,
        };
        self.reply(id, result);
        true
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        std::mem::take(&mut self.import.shots)
    }

    pub(crate) async fn finish(mut self, grace: Duration) -> String {
        self.outbox = None;
        self.process.finish(grace).await
    }

    fn read(&mut self, line: &str) {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (message.get("method").and_then(Value::as_str), message.get("id")) {
            (Some(method), Some(id)) => self.requested(id.clone(), method, &params),
            (Some(method), None) => self.notified(method, &params),
            (None, Some(id)) => {
                let answered = match message.get("error") {
                    Some(error) => {
                        let why = error.get("message").and_then(Value::as_str);
                        Err(why.unwrap_or("Codex refused the message").to_string())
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
        match self.pending.remove(&id) {
            Some(Pending::Start(message)) => {
                self.starting = false;
                match answered {
                    Ok(result) => {
                        let turn = result.pointer("/turn/id").and_then(Value::as_str);
                        if let (None, Some(turn)) = (&self.turn, turn) {
                            self.turn = Some(turn.to_string());
                        }
                        if std::mem::take(&mut self.stopping) {
                            let _ = self.interrupt(false);
                        }
                        for held in std::mem::take(&mut self.held) {
                            self.deliver(held);
                        }
                    }
                    Err(why) => {
                        self.stopping = false;
                        self.ready
                            .push_back(Frame::Refused { message: message.id, why });
                        if let Some(next) = self.held.pop_front() {
                            self.deliver(next);
                        }
                    }
                }
            }
            Some(Pending::Steer(message, into)) => {
                let Err(why) = answered else { return };
                if self.cancelled.remove(&message.id) {
                    let (message, state) = (message.id, Lifecycle::Cancelled);
                    self.ready.push_back(Frame::Message { message, state });
                    return;
                }
                match self.turn.clone() {
                    _ if message.tries >= STEER_TRIES => {
                        self.ready
                            .push_back(Frame::Refused { message: message.id, why });
                    }
                    Some(turn) if turn != into => self.steer(message, turn),
                    Some(_) => self.held.push_back(message),
                    None => self.deliver(message),
                }
            }
            Some(Pending::Other) | None => {}
        }
    }

    fn requested(&mut self, id: Value, method: &str, params: &Value) {
        let key = id.to_string();
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let thread = text("threadId");
        let ours = thread == Some(self.thread.as_str())
            || thread.is_some_and(|thread| self.import.children.contains_key(thread));
        let item = text("itemId").unwrap_or_default().to_string();
        let reason = text("reason")
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(str::to_string);
        match method {
            "item/tool/call" => {
                let tool = text("tool").unwrap_or_default();
                if !ours || text("namespace") != Some(TOOLS) {
                    let said = format!("There's no tool called {tool} here.");
                    let failed = json!({"type": "inputText", "text": said});
                    self.reply(id, json!({"contentItems": [failed], "success": false}));
                    return;
                }
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                // Dynamic tools run in Lockbook, outside the app-server sandbox.
                // A resumed session may still advertise tools from a writable turn.
                if self.read_only && !allowed_read_only(tool, &arguments) {
                    let failed = json!({"type": "inputText", "text":
                        "Lockbook is read only. Ask the user to change permissions before writing."});
                    self.reply(id, json!({"contentItems": [failed], "success": false}));
                    return;
                }
                let message = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {"name": tool, "arguments": arguments},
                });
                self.requests.insert(key.clone(), Request::Tool(id));
                self.ready.push_back(Frame::Asks { request: key, message });
            }
            "item/commandExecution/requestApproval" if ours => {
                // Keep the exact shell invocation for review, including every line.
                let network = params
                    .pointer("/networkApprovalContext/host")
                    .and_then(Value::as_str);
                let raw_command = text("command").map(str::to_string);
                let mut asks = match (network, raw_command.as_deref()) {
                    (Some(host), Some(command)) => format!("connect to {host} and run `{command}`"),
                    (Some(host), None) => format!("connect to {host}"),
                    (None, Some(command)) => format!("run `{command}`"),
                    (None, None) => {
                        self.reply(id, json!({"decision": "decline"}));
                        return;
                    }
                };
                if let Some(extra) = params.get("additionalPermissions").filter(|p| !p.is_null()) {
                    asks.push_str(&format!("\nAdditional permissions: {extra}"));
                }
                self.ask(key, Request::Command(id), item, asks, raw_command, reason);
            }
            "item/fileChange/requestApproval" if ours => {
                let asks = match text("grantRoot") {
                    Some(root) => format!("write in {}", self.import.inside(root)),
                    None => self.import.changing(&item),
                };
                self.ask(key, Request::Change(id), item, asks, None, reason);
            }
            "item/permissions/requestApproval" if ours => {
                let asked = params.get("permissions").cloned().unwrap_or(json!({}));
                let asks = self.import.permissions(&asked);
                self.ask(key, Request::Permissions(id, asked), item, asks, None, reason);
            }
            "item/tool/requestUserInput" => self.reply(id, json!({"answers": {}})),
            "mcpServer/elicitation/request" => {
                self.reply(id, json!({"action": "decline", "content": null, "_meta": null}))
            }
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                self.reply(id, json!({"decision": "decline"}))
            }
            other => self.reply_error(id, &format!("Lockbook doesn't answer {other}")),
        }
    }

    fn ask(
        &mut self, key: String, request: Request, call: String, asks: String,
        command: Option<String>, reason: Option<String>,
    ) {
        self.requests.insert(key.clone(), request);
        let approval = Approval { id: key, call, asks, command, reason, wider: None };
        self.ready.push_back(Frame::Approval(approval));
    }

    fn notified(&mut self, method: &str, params: &Value) {
        let text = |at: &str| params.pointer(at).and_then(Value::as_str);
        let thread = text("/threadId");
        let ours = thread == Some(self.thread.as_str());
        let agent = thread.and_then(|thread| self.import.children.get(thread).cloned());
        if method == "serverRequest/resolved" {
            let request = params.get("requestId").map(Value::to_string);
            if let Some(request) = request
                && self.requests.remove(&request).is_some()
            {
                self.ready.push_back(Frame::Resolved(request));
            }
            return;
        }
        if !ours && agent.is_none() {
            return;
        }
        match method {
            "turn/started" if ours => {
                let Some(turn) = text("/turn/id") else { return };
                let expected = self.starting || self.turn.as_deref() == Some(turn);
                self.turn = Some(turn.to_string());
                if !expected {
                    let (session, cwd) = (self.thread.clone(), self.cwd.clone());
                    self.ready.push_back(Frame::Init { session, cwd });
                }
            }
            "turn/completed" if ours => {
                self.turn = None;
                self.stopping = false;
                let status = text("/turn/status");
                let error = text("/turn/error/message").map(str::to_string);
                let error = error.or(self.import.error.take());
                self.import.error = None;
                if self.import.writing.take().is_some() {
                    self.ready.push_back(Frame::Stream(Stream::End));
                }
                let failed = status == Some("failed");
                self.ready.push_back(Frame::Result(Turned {
                    is_error: failed,
                    text: error.filter(|_| failed),
                    aborted: status == Some("interrupted"),
                    messages: Vec::new(),
                }));
                if let Some(next) = self.held.pop_front() {
                    self.start(next);
                }
            }
            "item/started" | "item/completed" => {
                let Some(item) = params.get("item") else { return };
                let started = method == "item/started";
                if ours && item.get("type").and_then(Value::as_str) == Some("userMessage") {
                    self.asked_by(item);
                    return;
                }
                let frames = match started {
                    true => self.import.started(agent.as_deref(), item),
                    false => self.import.completed(agent.as_deref(), item),
                };
                self.ready.extend(frames);
            }
            "item/agentMessage/delta" | "item/reasoning/summaryTextDelta" if ours => {
                let Some(more) = self.import.more(params) else { return };
                self.ready.push_back(Frame::Stream(Stream::More(more)));
            }
            "turn/plan/updated" if ours => {
                let items = self.import.plan(params);
                self.ready.push_back(Frame::Items(items));
            }
            "model/rerouted" if ours => {
                if let Some(model) = text("/toModel") {
                    self.import.model = model.to_string();
                }
            }
            "error" if ours => {
                let retrying = params.get("willRetry").and_then(Value::as_bool) == Some(true);
                if !retrying {
                    self.import.error = text("/error/message").map(str::to_string);
                }
            }
            _ => {}
        }
    }

    fn asked_by(&mut self, item: &Value) {
        let client = item.get("clientId").and_then(Value::as_str);
        let Some(message) = client.and_then(|id| Uuid::parse_str(id).ok()) else { return };
        if !self.delivered.insert(message) {
            return;
        }
        let state = Lifecycle::Started;
        self.ready.push_back(Frame::Message { message, state });
        let (session, cwd) = (self.thread.clone(), self.cwd.clone());
        self.ready.push_back(Frame::Init { session, cwd });
    }
}

async fn served(serve: &Serve) -> (Option<Value>, Option<String>) {
    let serve = serve.clone();
    let asked = tokio::task::spawn_blocking(move || {
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "codex", "version": env!("CARGO_PKG_VERSION")},
            },
        });
        let begun = serve.handle(initialize);
        let listed = serve.handle(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
        (begun, listed)
    });
    let Ok((begun, listed)) = asked.await else { return (None, None) };
    let instructions = begun
        .as_ref()
        .and_then(|begun| begun.pointer("/result/instructions"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let listed = listed
        .as_ref()
        .and_then(|listed| listed.pointer("/result/tools"))
        .and_then(Value::as_array);
    let tools: Vec<Value> = listed
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            Some(json!({
                "type": "function",
                "name": tool.get("name")?.as_str()?,
                "description": tool.get("description").and_then(Value::as_str).unwrap_or_default(),
                "inputSchema": tool.get("inputSchema")?,
            }))
        })
        .collect();
    if tools.is_empty() {
        return (None, instructions);
    }
    let namespace = json!([{
        "type": "namespace",
        "name": TOOLS,
        "description": "The user's Lockbook, a vault of notes.",
        "tools": tools,
    }]);
    (Some(namespace), instructions)
}

fn granted(asked: &Value) -> Value {
    let mut granted = json!({});
    for key in ["network", "fileSystem"] {
        if let Some(value) = asked.get(key).filter(|value| !value.is_null()) {
            granted[key] = value.clone();
        }
    }
    granted
}

#[derive(Default)]
struct Import {
    roots: Vec<String>,
    model: String,
    calls: HashMap<String, Vec<String>>,
    writing: Option<String>,
    part: Option<i64>,
    children: HashMap<String, String>,
    reported: HashSet<String>,
    plans: usize,
    error: Option<String>,
    shots: Vec<Shot>,
}

enum Ran {
    Read,
    List,
    Search,
    Shell(String),
}

impl Import {
    fn inside(&self, path: &str) -> String {
        let within = |root: &String| path.strip_prefix(root.as_str())?.strip_prefix('/');
        self.roots
            .iter()
            .find_map(within)
            .unwrap_or(path)
            .to_string()
    }

    fn started(&mut self, agent: Option<&str>, item: &Value) -> Vec<Frame> {
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let Some(id) = text("id") else { return Vec::new() };
        match text("type") {
            Some("agentMessage") if agent.is_none() => {
                self.writing = Some(id.to_string());
                self.part = None;
                vec![Frame::Stream(Stream::Begin { thinking: false })]
            }
            Some("reasoning") if agent.is_none() => {
                self.writing = Some(id.to_string());
                self.part = None;
                vec![Frame::Stream(Stream::Begin { thinking: true })]
            }
            Some(
                "commandExecution"
                | "fileChange"
                | "mcpToolCall"
                | "dynamicToolCall"
                | "collabAgentToolCall",
            ) => self.call(agent, item),
            _ => Vec::new(),
        }
    }

    fn call(&mut self, agent: Option<&str>, item: &Value) -> Vec<Frame> {
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let Some(id) = text("id") else { return Vec::new() };
        if self.calls.contains_key(id) {
            return Vec::new();
        }
        let args = item.get("arguments").unwrap_or(&Value::Null);
        let called = match text("type").unwrap_or_default() {
            "commandExecution" => {
                let (name, target) = match self.ran(item) {
                    (Ran::Read, target) => ("read", target),
                    (Ran::List, target) => ("list", target),
                    (Ran::Search, target) => ("search", target),
                    (Ran::Shell(command), _) => ("shell", one_line(&command)),
                };
                vec![Item::call(id, name, target)]
            }
            "fileChange" => {
                let changes = item.get("changes").and_then(Value::as_array);
                let changes = changes.map(Vec::as_slice).unwrap_or_default();
                changes
                    .iter()
                    .enumerate()
                    .map(|(at, change)| {
                        let (name, target) = self.change(change);
                        Item::call(part(id, at), name, target)
                    })
                    .collect()
            }
            "mcpToolCall" => {
                let name = format!(
                    "mcp__{}__{}",
                    text("server").unwrap_or_default(),
                    text("tool").unwrap_or_default()
                );
                vec![Item::call(id, name, self.inside(&title(args)))]
            }
            "dynamicToolCall" => {
                let tool = text("tool").unwrap_or_default();
                let name = match text("namespace") {
                    Some(namespace) if namespace != TOOLS => format!("{namespace}__{tool}"),
                    _ => tool.to_string(),
                };
                let mut call = Item::call(id, name, self.inside(&title(args)));
                if let Item::Call { args: kept, .. } = &mut call
                    && tool == "request_access"
                {
                    *kept = args.clone();
                }
                vec![call]
            }
            "collabAgentToolCall" => {
                let prompt = text("prompt").unwrap_or_default();
                match text("tool") {
                    Some("spawnAgent") => {
                        self.adopt(id, item);
                        let title = one_line(prompt);
                        let prompt = prompt.to_string();
                        vec![Item::Subagent { agent: id.to_string(), title, prompt }]
                    }
                    tool => vec![Item::call(id, tool.unwrap_or("agent"), one_line(prompt))],
                }
            }
            _ => return Vec::new(),
        };
        let ids = called
            .iter()
            .filter_map(|item| match item {
                Item::Call { call, .. } => Some(call.clone()),
                Item::Subagent { agent, .. } => Some(agent.clone()),
                _ => None,
            })
            .collect();
        self.calls.insert(id.to_string(), ids);
        let agent = agent.map(str::to_string);
        vec![Frame::Items(
            called
                .into_iter()
                .map(|item| (agent.clone(), item))
                .collect(),
        )]
    }

    fn adopt(&mut self, id: &str, item: &Value) {
        let threads = item.get("receiverThreadIds").and_then(Value::as_array);
        for thread in threads.into_iter().flatten().filter_map(Value::as_str) {
            self.children.insert(thread.to_string(), id.to_string());
        }
    }

    fn ran(&self, item: &Value) -> (Ran, String) {
        let command = unwrapped(
            item.get("command")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let actions = item.get("commandActions").and_then(Value::as_array);
        let [action] = actions.map(Vec::as_slice).unwrap_or_default() else {
            return (Ran::Shell(command), String::new());
        };
        let text = |key: &str| {
            action
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        let said = text("command")
            .map(str::to_string)
            .unwrap_or(command.clone());
        match text("type") {
            Some("read") => match text("path") {
                Some(path) => (Ran::Read, self.inside(path)),
                None => (Ran::Shell(command), String::new()),
            },
            Some("listFiles") => (Ran::List, text("path").map_or(said, |path| self.inside(path))),
            Some("search") => (Ran::Search, text("query").map_or(said, str::to_string)),
            _ => (Ran::Shell(command), String::new()),
        }
    }

    fn change(&self, change: &Value) -> (&'static str, String) {
        let text = |at: &str| change.pointer(at).and_then(Value::as_str);
        let path = self.inside(text("/path").unwrap_or_default());
        match (text("/kind/type"), text("/kind/move_path")) {
            (Some("add"), _) => ("create", path),
            (Some("delete"), _) => ("delete", path),
            (_, Some(to)) => ("move", format!("{path} → {}", self.inside(to))),
            _ => ("edit", path),
        }
    }

    fn changing(&self, item: &str) -> String {
        match self.calls.get(item).map(Vec::len) {
            Some(1) => "change a file".to_string(),
            Some(n) if n > 1 => format!("change {n} files"),
            _ => "change files".to_string(),
        }
    }

    fn permissions(&self, asked: &Value) -> String {
        let mut asks = Vec::new();
        if asked.pointer("/network/enabled") == Some(&json!(true)) {
            asks.push("use the network".to_string());
        }
        let paths = |key: &str| -> Vec<String> {
            let listed = asked
                .pointer(&format!("/fileSystem/{key}"))
                .and_then(Value::as_array);
            let listed = listed.into_iter().flatten().filter_map(Value::as_str);
            listed.map(|path| self.inside(path)).collect()
        };
        let (write, read) = (paths("write"), paths("read"));
        if !write.is_empty() {
            asks.push(format!("write in {}", write.join(", ")));
        }
        if !read.is_empty() {
            asks.push(format!("read {}", read.join(", ")));
        }
        if let Some(entries) = asked
            .pointer("/fileSystem/entries")
            .and_then(Value::as_array)
            && !entries.is_empty()
        {
            asks.push(format!("use these file permissions: {}", json!(entries)));
        }
        match asks.is_empty() {
            true => "work outside its sandbox".to_string(),
            false => asks.join(" and "),
        }
    }

    fn more(&mut self, params: &Value) -> Option<String> {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        if self.writing.as_deref() != text("itemId") {
            return None;
        }
        let delta = text("delta")?.to_string();
        let Some(part) = params.get("summaryIndex").and_then(Value::as_i64) else {
            return Some(delta);
        };
        let gap = self.part.is_some_and(|seen| seen != part);
        self.part = Some(part);
        Some(if gap { format!("\n\n{delta}") } else { delta })
    }

    fn completed(&mut self, agent: Option<&str>, item: &Value) -> Vec<Frame> {
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let Some(id) = text("id") else { return Vec::new() };
        let streamed = agent.is_none() && self.writing.as_deref() == Some(id);
        if streamed {
            self.writing = None;
        }
        let agent_of = agent.map(str::to_string);
        let words = |item: Item| vec![Frame::Items(vec![(agent_of.clone(), item)])];
        let ended = || match streamed {
            true => vec![Frame::Stream(Stream::End)],
            false => Vec::new(),
        };
        match text("type").unwrap_or_default() {
            "agentMessage" | "plan" => {
                match text("text").map(str::trim).filter(|said| !said.is_empty()) {
                    Some(said) => {
                        words(Item::Said { text: said.to_string(), model: self.model.clone() })
                    }
                    None => ended(),
                }
            }
            "reasoning" => {
                let parts = |key: &str| -> Vec<String> {
                    let listed = item.get(key).and_then(Value::as_array);
                    let listed = listed.into_iter().flatten().filter_map(Value::as_str);
                    listed
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(str::to_string)
                        .collect()
                };
                let summary = parts("summary");
                let thought = match summary.is_empty() {
                    true => parts("content"),
                    false => summary,
                };
                match thought.is_empty() {
                    true => ended(),
                    false => words(Item::Thought { text: thought.join("\n\n") }),
                }
            }
            "contextCompaction" => words(Item::Compacted { before: None }),
            "webSearch" => {
                let action = item.get("action").unwrap_or(&Value::Null);
                let said = |key: &str| action.get(key).and_then(Value::as_str);
                let query = text("query").filter(|query| !query.is_empty());
                let (name, target) = match said("type") {
                    Some("openPage") => ("open_page", said("url").unwrap_or_default().to_string()),
                    Some("findInPage") => (
                        "find_in_page",
                        format!(
                            "{} in {}",
                            said("pattern").unwrap_or_default(),
                            said("url").unwrap_or_default()
                        ),
                    ),
                    _ => ("web_search", query.or(said("query")).unwrap_or_default().to_string()),
                };
                let call = Item::call(id, name, one_line(&target));
                let result = Item::Result { call: id.to_string(), ok: true, detail: Detail::None };
                vec![Frame::Items(vec![(agent_of.clone(), call), (agent_of, result)])]
            }
            "imageView" | "imageGeneration" => {
                let (name, target, path) = match text("type") {
                    Some("imageView") => {
                        let path = text("path").unwrap_or_default();
                        ("view_image", self.inside(path), Some(path))
                    }
                    _ => {
                        let prompt = text("revisedPrompt").unwrap_or_default();
                        ("generate_image", one_line(prompt), text("savedPath"))
                    }
                };
                let ok = text("status") != Some("failed")
                    && item.get("failure").is_none_or(Value::is_null);
                if agent.is_none()
                    && let Some(shot) = path.and_then(|path| shot(id, Path::new(path)))
                {
                    self.shots.push(shot);
                }
                let call = Item::call(id, name, target);
                let result = Item::Result { call: id.to_string(), ok, detail: Detail::None };
                vec![Frame::Items(vec![(agent_of.clone(), call), (agent_of, result)])]
            }
            "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "collabAgentToolCall" => {
                let mut frames = self.call(agent, item);
                let results = self.results(agent, item);
                if !results.is_empty() {
                    frames.push(Frame::Items(
                        results
                            .into_iter()
                            .map(|item| (agent_of.clone(), item))
                            .collect(),
                    ));
                }
                frames
            }
            _ => ended(),
        }
    }

    fn results(&mut self, agent: Option<&str>, item: &Value) -> Vec<Item> {
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let Some(id) = text("id") else { return Vec::new() };
        let status = text("status").unwrap_or_default();
        let declined = status == "declined";
        let result = |ok, detail| Item::Result { call: id.to_string(), ok, detail };
        match text("type").unwrap_or_default() {
            "commandExecution" => {
                let output = text("aggregatedOutput").unwrap_or_default();
                let exit = item.get("exitCode").and_then(Value::as_i64);
                let ran = self.ran(item).0;
                let unfound = matches!(ran, Ran::List | Ran::Search)
                    && exit == Some(1)
                    && output.trim().is_empty();
                let ok = !declined
                    && (unfound || status == "completed" && exit.is_none_or(|exit| exit == 0));
                let detail = match (declined, ran) {
                    (true, _) => declined_text(),
                    (false, Ran::Shell(command)) => {
                        let (output, clipped) = tail(output, OUTPUT_MAX);
                        Detail::Command { command, output, clipped }
                    }
                    (false, _) if !ok => said(output),
                    (false, _) => Detail::None,
                };
                vec![result(ok, detail)]
            }
            "fileChange" => {
                let changes = item.get("changes").and_then(Value::as_array);
                let changes = changes.map(Vec::as_slice).unwrap_or_default();
                changes
                    .iter()
                    .enumerate()
                    .map(|(at, change)| {
                        let call = part(id, at);
                        let ok = status == "completed";
                        let detail = match (declined, ok) {
                            (true, _) => declined_text(),
                            (false, false) => Detail::None,
                            (false, true) => self.diff(change),
                        };
                        Item::Result { call, ok, detail }
                    })
                    .collect()
            }
            "mcpToolCall" => {
                let error = item.pointer("/error/message").and_then(Value::as_str);
                let parts = item.pointer("/result/content").and_then(Value::as_array);
                let parts = parts.map(Vec::as_slice).unwrap_or_default();
                if agent.is_none() {
                    self.shots.extend(parts.iter().filter_map(|part| {
                        let text = |key: &str| part.get(key).and_then(Value::as_str);
                        if text("type")? != "image" {
                            return None;
                        }
                        pictured(id, text("mimeType")?, text("data")?)
                    }));
                }
                let ok = status == "completed" && error.is_none();
                let detail = match (ok, error) {
                    (true, _) => Detail::None,
                    (false, Some(error)) => said(error),
                    (false, None) => said(&texts(parts, "text")),
                };
                vec![result(ok, detail)]
            }
            "dynamicToolCall" => {
                let parts = item.get("contentItems").and_then(Value::as_array);
                let parts = parts.map(Vec::as_slice).unwrap_or_default();
                if agent.is_none() && text("namespace") != Some(TOOLS) {
                    self.shots.extend(parts.iter().filter_map(|part| {
                        let url = part.get("imageUrl")?.as_str()?;
                        let (media, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
                        pictured(id, media, data)
                    }));
                }
                let ok = item.get("success").and_then(Value::as_bool) == Some(true);
                let detail = match ok {
                    true => Detail::None,
                    false => said(&texts(parts, "text")),
                };
                vec![result(ok, detail)]
            }
            "collabAgentToolCall" => {
                let spawning = text("tool") == Some("spawnAgent");
                if spawning {
                    self.adopt(id, item);
                }
                let mut results = Vec::new();
                if !spawning || status != "completed" {
                    results.push(result(status == "completed", Detail::None));
                }
                let states = item.get("agentsStates").and_then(Value::as_object);
                for (thread, state) in states.into_iter().flatten() {
                    let Some(spawned) = self.children.get(thread) else { continue };
                    let said = |key: &str| state.get(key).and_then(Value::as_str);
                    let ok = match said("status") {
                        Some("completed") => true,
                        Some("errored" | "shutdown" | "interrupted" | "notFound") => false,
                        _ => continue,
                    };
                    if !self.reported.insert(spawned.clone()) {
                        continue;
                    }
                    let report = said("message")
                        .map(str::trim)
                        .filter(|said| !said.is_empty());
                    let detail = match report {
                        Some(report) => {
                            let (text, clipped) = head(report, REPORT_MAX);
                            Detail::Text { text, clipped }
                        }
                        None => Detail::None,
                    };
                    results.push(Item::Result { call: spawned.clone(), ok, detail });
                }
                results
            }
            _ => Vec::new(),
        }
    }

    fn diff(&self, change: &Value) -> Detail {
        let text = |at: &str| {
            change
                .pointer(at)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let path = self.inside(match text("/kind/move_path") {
            "" => text("/path"),
            to => to,
        });
        let (patch, added, removed) = patched(text("/kind/type"), text("/diff"));
        let (patch, clipped) = head(&patch, PATCH_MAX);
        Detail::Diff { path, added, removed, patch, clipped }
    }

    fn plan(&mut self, params: &Value) -> Vec<(Option<String>, Item)> {
        self.plans += 1;
        let call = format!("plan-{}", self.plans);
        let explained = params
            .get("explanation")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let steps = params.get("plan").and_then(Value::as_array);
        let steps: Vec<String> = steps
            .into_iter()
            .flatten()
            .filter_map(|step| {
                let mark = match step.get("status").and_then(Value::as_str) {
                    Some("completed") => "[x]",
                    Some("inProgress") => "[>]",
                    _ => "[ ]",
                };
                Some(format!("{mark} {}", step.get("step")?.as_str()?))
            })
            .collect();
        let (text, clipped) = head(&steps.join("\n"), TEXT_MAX);
        let detail = Detail::Text { text, clipped };
        vec![
            (None, Item::call(&call, "update_plan", one_line(explained))),
            (None, Item::Result { call, ok: true, detail }),
        ]
    }
}

fn part(item: &str, at: usize) -> String {
    match at {
        0 => item.to_string(),
        at => format!("{item}#{at}"),
    }
}

fn declined_text() -> Detail {
    Detail::Text { text: DECLINED.to_string(), clipped: false }
}

fn said(text: &str) -> Detail {
    let (text, clipped) = head(text, TEXT_MAX);
    Detail::Text { text, clipped }
}

fn texts(parts: &[Value], key: &str) -> String {
    let texts = parts
        .iter()
        .filter_map(|part| part.get(key).and_then(Value::as_str));
    texts.collect::<Vec<_>>().join("\n")
}

fn patched(kind: &str, diff: &str) -> (String, u32, u32) {
    let whole = |mark: char| {
        let lines: Vec<&str> = diff.lines().collect();
        let count = lines.len() as u32;
        let header = match mark {
            '+' => format!("@@ -0,0 +1,{count} @@\n"),
            _ => format!("@@ -1,{count} +0,0 @@\n"),
        };
        let body: String = lines.iter().map(|line| format!("{mark}{line}\n")).collect();
        (header + &body, count)
    };
    match kind {
        "add" => {
            let (patch, added) = whole('+');
            (patch, added, 0)
        }
        "delete" => {
            let (patch, removed) = whole('-');
            (patch, 0, removed)
        }
        _ => {
            let from = diff
                .lines()
                .position(|line| line.starts_with("@@"))
                .unwrap_or(0);
            let lines: Vec<&str> = diff.lines().skip(from).collect();
            let added = lines
                .iter()
                .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
                .count();
            let removed = lines
                .iter()
                .filter(|line| line.starts_with('-') && !line.starts_with("---"))
                .count();
            (lines.join("\n"), added as u32, removed as u32)
        }
    }
}

fn shot(call: &str, path: &Path) -> Option<Shot> {
    let extension = extension(path.extension()?.to_str()?)?;
    if std::fs::metadata(path).ok()?.len() > SHOT_MAX {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(Shot { call: call.to_string(), extension, data: base64::encode(bytes) })
}

fn pictured(call: &str, media: &str, data: &str) -> Option<Shot> {
    let extension = extension(media.strip_prefix("image/")?)?;
    Some(Shot { call: call.to_string(), extension, data: data.to_string() })
}

fn extension(kind: &str) -> Option<&'static str> {
    match kind.to_lowercase().as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "gif" => Some("gif"),
        "webp" => Some("webp"),
        _ => None,
    }
}

fn unwrapped(command: &str) -> String {
    for flag in [" -lc ", " -c "] {
        let Some((shell, rest)) = command.split_once(flag) else { continue };
        let name = Path::new(shell).file_name().and_then(|name| name.to_str());
        if matches!(name, Some("bash" | "zsh" | "sh" | "dash")) {
            return word(rest.trim()).unwrap_or_else(|| rest.trim().to_string());
        }
    }
    command.to_string()
}

fn word(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(next) = chars.next() {
        match next {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    inner => out.push(inner),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => {
                        let escaped = chars.next()?;
                        if !matches!(escaped, '"' | '\\' | '$' | '`') {
                            out.push('\\');
                        }
                        out.push(escaped);
                    }
                    inner => out.push(inner),
                }
            },
            '\\' => out.push(chars.next()?),
            space if space.is_whitespace() => return None,
            plain => out.push(plain),
        }
    }
    Some(out)
}

pub fn find() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let installed = [".local/bin/codex", ".npm-global/bin/codex", ".cargo/bin/codex"]
        .iter()
        .filter_map(|at| Some(home.as_ref()?.join(at)));
    let shared = [
        "/opt/homebrew/bin/codex",
        "/usr/local/bin/codex",
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
        "/Applications/Codex.app/Contents/Resources/codex",
    ]
    .iter()
    .map(PathBuf::from);
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join("codex"));
    on_path
        .chain(installed)
        .chain(shared)
        .find(|at| at.is_file())
        .unwrap_or_else(|| "codex".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import() -> Import {
        Import { roots: vec!["/w".into()], model: "gpt-6".into(), ..Default::default() }
    }

    fn items(frames: Vec<Frame>) -> Vec<Item> {
        frames
            .into_iter()
            .flat_map(|frame| match frame {
                Frame::Items(items) => items,
                other => panic!("not items: {other:?}"),
            })
            .map(|(agent, item)| {
                assert_eq!(agent, None);
                item
            })
            .collect()
    }

    fn result(call: &str, ok: bool, detail: Detail) -> Item {
        Item::Result { call: call.into(), ok, detail }
    }

    fn text(text: &str) -> Detail {
        Detail::Text { text: text.into(), clipped: false }
    }

    fn ran(id: &str, command: &str, actions: Value) -> Value {
        json!({"type": "commandExecution", "id": id, "command": command, "cwd": "/w",
            "commandActions": actions, "status": "inProgress"})
    }

    #[test]
    fn a_command_reads_as_the_shell_was_asked_to_run_it() {
        assert_eq!(unwrapped("/bin/zsh -lc 'git status --short'"), "git status --short");
        assert_eq!(unwrapped(r#"bash -lc "echo \"hi\" \$HOME""#), r#"echo "hi" $HOME"#);
        assert_eq!(unwrapped(r"/bin/zsh -lc 'it'\''s'"), "it's");
        assert_eq!(unwrapped("/bin/zsh -lc ls -la"), "ls -la");
        assert_eq!(unwrapped("python3 -c 'print(1)'"), "python3 -c 'print(1)'");
        assert_eq!(unwrapped("cargo test"), "cargo test");
    }

    #[test]
    fn a_command_that_only_reads_lists_or_searches_is_named_for_it() {
        let read = json!([{"type": "read", "command": "cat src/lib.rs", "name": "lib.rs",
            "path": "/w/src/lib.rs"}]);
        let list = json!([{"type": "listFiles", "command": "ls docs", "path": "docs"}]);
        let search =
            json!([{"type": "search", "command": "rg todo", "query": "todo", "path": null}]);
        let both = json!([read[0], search[0]]);
        let mut import = import();
        let mut started = |id: &str, actions: Value| {
            items(import.started(None, &ran(id, "/bin/zsh -lc 'some | thing'", actions)))
        };
        assert_eq!(started("c1", read), [Item::call("c1", "read", "src/lib.rs")]);
        assert_eq!(started("c2", list), [Item::call("c2", "list", "docs")]);
        assert_eq!(started("c3", search), [Item::call("c3", "search", "todo")]);
        assert_eq!(started("c4", both), [Item::call("c4", "shell", "some | thing")]);
        assert!(started("c4", json!([])).is_empty(), "a call begins once");
    }

    #[test]
    fn what_a_command_printed_is_kept_with_how_it_ended() {
        let shell = |status: &str, exit: Value, output: &str| {
            let actions = json!([{"type": "unknown", "command": "cargo test"}]);
            let mut item = ran("c1", "/bin/zsh -lc 'cargo test'", actions);
            item["status"] = json!(status);
            item["exitCode"] = exit;
            item["aggregatedOutput"] = json!(output);
            item
        };
        let printed = |output: &str| Detail::Command {
            command: "cargo test".into(),
            output: output.into(),
            clipped: false,
        };
        let called = Item::call("c1", "shell", "cargo test");

        let failed = shell("completed", json!(101), "1 failed\n");
        assert_eq!(
            items(import().completed(None, &failed)),
            [called.clone(), result("c1", false, printed("1 failed"))]
        );
        let declined = shell("declined", Value::Null, "");
        assert_eq!(
            items(import().completed(None, &declined)),
            [called, result("c1", false, text(DECLINED))]
        );

        let actions = json!([{"type": "read", "command": "cat gone.txt", "name": "gone.txt",
            "path": "/w/gone.txt"}]);
        let mut unread = ran("c2", "/bin/zsh -lc 'cat gone.txt'", actions);
        unread["status"] = json!("failed");
        unread["exitCode"] = json!(1);
        unread["aggregatedOutput"] = json!("cat: gone.txt: No such file\n");
        assert_eq!(
            items(import().completed(None, &unread)),
            [
                Item::call("c2", "read", "gone.txt"),
                result("c2", false, text("cat: gone.txt: No such file"))
            ]
        );
    }

    #[test]
    fn a_search_that_finds_nothing_still_searched() {
        let search = |exit: i64, output: &str| {
            let actions = json!([{"type": "search", "command": "rg todo", "query": "todo"}]);
            let mut item = ran("c1", "/bin/zsh -lc 'rg todo'", actions);
            item["status"] = json!("failed");
            item["exitCode"] = json!(exit);
            item["aggregatedOutput"] = json!(output);
            items(import().completed(None, &item)).pop()
        };
        assert_eq!(search(1, ""), Some(result("c1", true, Detail::None)));
        let broken = "rg: src: No such file or directory";
        assert_eq!(search(2, broken), Some(result("c1", false, text(broken))));
    }

    #[test]
    fn a_path_reads_from_the_folder_however_the_folder_was_named() {
        let mut import = import();
        import.roots.push("/private/w".into());
        assert_eq!(import.inside("/w/notes.txt"), "notes.txt");
        assert_eq!(import.inside("/private/w/notes.txt"), "notes.txt");
        assert_eq!(import.inside("/wide/notes.txt"), "/wide/notes.txt");
        assert_eq!(import.inside("notes.txt"), "notes.txt");
    }

    #[test]
    fn each_file_a_change_touches_is_a_step_with_its_diff() {
        let change = json!({"type": "fileChange", "id": "f1", "status": "inProgress", "changes": [
            {"path": "/w/a.rs", "kind": {"type": "update", "move_path": null},
                "diff": "--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-a\n+b\n"},
            {"path": "/w/b.rs", "kind": {"type": "update", "move_path": "/w/c.rs"},
                "diff": "@@ -1,2 +1,2 @@\n x\n-y\n+z\n"},
            {"path": "/w/gone.rs", "kind": {"type": "delete"}, "diff": "one\ntwo\n"},
        ]});
        let mut import = import();
        assert_eq!(
            items(import.started(None, &change)),
            [
                Item::call("f1", "edit", "a.rs"),
                Item::call("f1#1", "move", "b.rs → c.rs"),
                Item::call("f1#2", "delete", "gone.rs"),
            ]
        );
        assert_eq!(import.changing("f1"), "change 3 files");

        let diff = |path: &str, added, removed, patch: &str| Detail::Diff {
            path: path.into(),
            added,
            removed,
            patch: patch.into(),
            clipped: false,
        };
        let mut completed = change.clone();
        completed["status"] = json!("completed");
        assert_eq!(
            items(import.completed(None, &completed)),
            [
                result("f1", true, diff("a.rs", 1, 1, "@@ -1 +1 @@\n-a\n+b")),
                result("f1#1", true, diff("c.rs", 1, 1, "@@ -1,2 +1,2 @@\n x\n-y\n+z")),
                result("f1#2", true, diff("gone.rs", 0, 2, "@@ -1,2 +0,0 @@\n-one\n-two")),
            ]
        );

        let mut refused = change;
        refused["id"] = json!("f2");
        refused["status"] = json!("declined");
        let results = items(import.completed(None, &refused));
        assert_eq!(results.len(), 6, "the calls, then their results");
        assert_eq!(results[3], result("f2", false, text(DECLINED)));
    }

    #[test]
    fn a_thought_in_parts_streams_with_a_break_between_them() {
        let mut import = import();
        let reasoning = json!({"type": "reasoning", "id": "r1", "summary": [], "content": []});
        assert_eq!(
            import.started(None, &reasoning),
            [Frame::Stream(Stream::Begin { thinking: true })]
        );
        let delta =
            |part: i64, more: &str| json!({"itemId": "r1", "summaryIndex": part, "delta": more});
        assert_eq!(import.more(&delta(0, "Looking")).as_deref(), Some("Looking"));
        assert_eq!(import.more(&delta(0, " around.")).as_deref(), Some(" around."));
        assert_eq!(import.more(&delta(1, "Then")).as_deref(), Some("\n\nThen"));
        assert_eq!(import.more(&json!({"itemId": "other", "delta": "x"})), None);

        let thought = json!({"type": "reasoning", "id": "r1",
            "summary": ["Looking around.", "Then"], "content": ["raw"]});
        let said = Item::Thought { text: "Looking around.\n\nThen".into() };
        assert_eq!(items(import.completed(None, &thought)), [said]);

        let unsummarized = json!({"type": "reasoning", "id": "r2", "summary": [],
            "content": ["only the raw text"]});
        let said = Item::Thought { text: "only the raw text".into() };
        assert_eq!(items(import.completed(None, &unsummarized)), [said]);

        import.started(None, &json!({"type": "agentMessage", "id": "m1", "text": ""}));
        let silent = json!({"type": "agentMessage", "id": "m1", "text": "  "});
        assert_eq!(import.completed(None, &silent), [Frame::Stream(Stream::End)]);
    }

    #[test]
    fn an_agent_codex_spawns_reports_into_the_step_that_began_it() {
        let mut import = import();
        let spawn = json!({"type": "collabAgentToolCall", "id": "a1", "tool": "spawnAgent",
            "status": "inProgress", "senderThreadId": "t", "receiverThreadIds": ["child"],
            "prompt": "Look around.\nThen say.", "agentsStates": {}});
        let begun = Item::Subagent {
            agent: "a1".into(),
            title: "Look around.…".into(),
            prompt: "Look around.\nThen say.".into(),
        };
        assert_eq!(items(import.started(None, &spawn)), [begun]);
        let mut spawned = spawn;
        spawned["status"] = json!("completed");
        spawned["agentsStates"] = json!({"child": {"status": "running", "message": null}});
        assert!(items(import.completed(None, &spawned)).is_empty(), "the agent is still at work");

        let child = json!({"type": "commandExecution", "id": "c9", "command": "ls",
            "commandActions": [], "status": "inProgress"});
        let within = import.started(Some("a1"), &child);
        let item = (Some("a1".to_string()), Item::call("c9", "shell", "ls"));
        assert_eq!(within, [Frame::Items(vec![item])]);

        let wait = json!({"type": "collabAgentToolCall", "id": "w1", "tool": "wait",
            "status": "completed", "senderThreadId": "t", "receiverThreadIds": ["child"],
            "prompt": null, "agentsStates": {"child": {"status": "completed",
                "message": " the report "}}});
        assert_eq!(
            items(import.completed(None, &wait)),
            [
                Item::call("w1", "wait", ""),
                result("w1", true, Detail::None),
                result("a1", true, text("the report")),
            ]
        );
        let mut again = wait;
        again["id"] = json!("w2");
        let reported = items(import.completed(None, &again));
        assert_eq!(reported.len(), 2, "an agent reports once: {reported:?}");
    }

    #[test]
    fn the_plan_reads_as_a_checklist() {
        let mut import = import();
        let plan = json!({"explanation": "First, look.\nThen act.", "plan": [
            {"step": "look", "status": "completed"},
            {"step": "act", "status": "inProgress"},
            {"step": "say", "status": "pending"},
        ]});
        assert_eq!(
            import.plan(&plan),
            [
                (None, Item::call("plan-1", "update_plan", "First, look.…")),
                (None, result("plan-1", true, text("[x] look\n[>] act\n[ ] say"))),
            ]
        );
        assert_eq!(import.plan(&json!({"plan": []}))[0].1, Item::call("plan-2", "update_plan", ""));
    }

    #[test]
    fn read_only_allows_only_reads_and_requests_for_read_access() {
        for tool in ["read", "search", "list", "request_access"] {
            assert!(allowed_read_only(tool, &json!({})), "{tool}");
        }
        for tool in ["create", "move", "edit", "delete", "unknown"] {
            assert!(!allowed_read_only(tool, &json!({})), "{tool}");
        }
        assert!(allowed_read_only("request_access", &json!({"write": false})));
        assert!(!allowed_read_only("request_access", &json!({"write": true})));
    }

    #[test]
    fn what_codex_asks_leave_to_do_is_said_plainly() {
        let import = import();
        let asked = json!({"network": {"enabled": true},
            "fileSystem": {"write": ["/w/out", "/tmp"], "read": null}});
        assert_eq!(import.permissions(&asked), "use the network and write in out, /tmp");
        assert_eq!(import.permissions(&json!({})), "work outside its sandbox");
        assert_eq!(
            granted(&asked),
            json!({"network": {"enabled": true},
            "fileSystem": {"write": ["/w/out", "/tmp"], "read": null}})
        );
        assert_eq!(granted(&json!({"network": null})), json!({}));
    }

    #[test]
    fn a_web_search_and_a_picture_are_steps_that_are_already_done() {
        let mut import = import();
        let search = json!({"type": "webSearch", "id": "s1", "query": "",
            "action": {"type": "search", "query": "codex app server"}});
        assert_eq!(
            items(import.completed(None, &search)),
            [Item::call("s1", "web_search", "codex app server"), result("s1", true, Detail::None)]
        );
        let opened = json!({"type": "webSearch", "id": "s2", "query": "",
            "action": {"type": "openPage", "url": "https://example.com"}});
        assert_eq!(
            items(import.completed(None, &opened))[0],
            Item::call("s2", "open_page", "https://example.com")
        );
        let missing = json!({"type": "imageView", "id": "v1", "path": "/w/missing.png"});
        assert_eq!(
            items(import.completed(None, &missing)),
            [Item::call("v1", "view_image", "missing.png"), result("v1", true, Detail::None)]
        );
        assert!(import.shots.is_empty(), "a picture that isn't there isn't kept");
    }

    #[test]
    fn a_picture_read_from_the_vault_is_not_kept_again() {
        for (namespace, kept) in [(TOOLS, 0), ("other", 1)] {
            let mut import = import();
            let done = json!({"type": "dynamicToolCall", "id": "d1", "namespace": namespace,
                "tool": "read", "success": true, "contentItems": [
                    {"type": "inputImage", "imageUrl": "data:image/png;base64,AAAA"}]});
            import.completed(None, &done);
            assert_eq!(import.shots.len(), kept, "{namespace}");
        }
    }

    #[test]
    fn models_are_read_as_codex_lists_them() {
        let listed = json!({"id": "gpt-6", "model": "gpt-6", "displayName": "GPT-6",
            "isDefault": true, "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}]});
        assert_eq!(
            model(&listed),
            Some(Model {
                id: "gpt-6".into(),
                name: "GPT-6".into(),
                description: None,
                efforts: vec!["low".into(), "high".into()],
                effort: Some("medium".into()),
                service_tiers: vec![],
                default: true,
            })
        );
        assert_eq!(model(&json!({"displayName": "nameless"})), None);
    }
}
