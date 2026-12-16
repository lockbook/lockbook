//! Persistent ACP (Agent Client Protocol, JSON-RPC 2.0 over stdio) child process host, shared by
//! Antigravity (`agy acp --stdio`) and Grok Build (`grok agent --no-leader stdio`).
//!
//! A session is one long-lived ACP child process kept alive across turns in [`crate::host`]:
//!
//! - Startup runs `initialize`, then `session/new` or `session/resume`, then applies model,
//!   thinking/reasoning effort (`configOptions` category `thought_level`), and permission mode
//!   (`session/set_mode`) where set.
//! - Each user turn sends `session/prompt` (text plus embedded images) and streams
//!   `session/update` notifications (`agent_thought_chunk`, `agent_message_chunk`, `tool_call`,
//!   `tool_call_update`, `usage_update`, `config_option_update`) until the `session/prompt`
//!   response arrives with `stopReason`.
//! - Any `tool_call` still `in_progress` when `session/prompt` returns `end_turn` is registered
//!   as a running background task ([`Frame::TaskBegan`]), keeping the host alive past its idle
//!   timeout. When `tool_call_update` later completes it while idle, [`Frame::TaskEnded`] and the
//!   final [`Item::Result`] are emitted; when the agent reactively wakes up to report on it,
//!   a background-origin turn is opened via [`Frame::Init`] and closed once the reply completes.
//! - `session/request_permission` requests surface as [`Frame::Approval`] and are answered via
//!   [`Running::approve`]. `session/cancel` interrupts an active turn without terminating the
//!   process.

use crate::claude::{OUTPUT_MAX, PATCH_MAX, TEXT_MAX, head, one_line, tail};
use crate::harness::{
    Approval, Frame, Lifecycle, Picture, Session, Shot, Spawn, Stream, TaskBegan, TaskEnded, Turned,
};
use crate::process::Process;
use crate::render::DECLINED;
use crate::{Error, TOOLS};
use lb_mcp::{allowed_read_only, is_tool};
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
use uuid::Uuid;

const SHAKE: Duration = Duration::from_secs(60);
const REPORT_MAX: usize = 4_000;

/// Harness-specific details for an ACP speaker.
#[derive(Clone, Copy)]
pub(crate) struct Dialect {
    pub(crate) label: &'static str,
    pub(crate) approval_prefix: &'static str,
    pub(crate) preserve_resume_error: bool,
}

impl Dialect {
    pub(crate) const fn antigravity() -> Self {
        Self { label: "Antigravity", approval_prefix: "agy", preserve_resume_error: false }
    }

    pub(crate) const fn grok() -> Self {
        Self { label: "Grok Build", approval_prefix: "grok", preserve_resume_error: true }
    }

    fn missing_session(&self, id: &str) -> String {
        format!("{} no longer has this thread's conversation ({id}) on this device.", self.label)
    }
}

pub(crate) struct Running {
    dialect: Dialect,
    process: Process,
    outbox: Option<UnboundedSender<String>>,
    stdout: Lines<BufReader<ChildStdout>>,
    session: String,
    cwd: String,
    roots: Vec<String>,
    fresh: bool,
    inited: bool,
    read_only: bool,
    mcp_attached: bool,
    model: String,
    asked: u64,
    active: Option<Active>,
    reactive: bool,
    held: VecDeque<Queued>,
    calls: HashMap<String, Called>,
    declined: HashSet<String>,
    subagents: Vec<String>,
    bg_tasks: HashSet<String>,
    /// `(thinking, agent, buffer)`. Subagent chunks aren't streamed to the main reply.
    writing: Option<(bool, Option<String>, String)>,
    approvals: HashMap<String, PendingApproval>,
    ready: VecDeque<Frame>,
}

struct Active {
    rpc_id: u64,
}

struct Queued {
    id: Uuid,
    prompt: Value,
}

struct Called {
    title: String,
    runs: TaskKind,
    command: Option<String>,
    path: Option<String>,
    agent: Option<String>,
    is_subagent: bool,
    reactive: bool,
}

struct PendingApproval {
    rpc_id: Value,
    allow_id: String,
    deny_id: String,
    call: String,
}

pub(crate) async fn spawn(
    command: Command, program: &Path, spawn: Spawn<'_>, dialect: Dialect,
) -> Result<Running, Error> {
    if !spawn.dir.is_dir() {
        return Err(Error::Harness(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let mut running = start(command, program, spawn.dir, dialect)?;
    match running.begin(&spawn).await {
        Ok(()) => Ok(running),
        Err(err) => {
            let stderr = running.finish(Duration::ZERO).await;
            let left = tail(&stderr, 2_000).0;
            Err(match err {
                Error::Harness(why) if why.is_empty() && !left.is_empty() => Error::Harness(left),
                Error::Harness(why) if why.is_empty() => {
                    Error::Harness(format!("{} exited before the turn began.", dialect.label))
                }
                err => err,
            })
        }
    }
}

fn start(command: Command, program: &Path, dir: &Path, dialect: Dialect) -> Result<Running, Error> {
    let (process, mut stdin, stdout) = Process::spawn(command)
        .map_err(|err| Error::Harness(format!("couldn't start {}: {err}", program.display())))?;
    let (outbox, mut lines) = unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    let given = dir.to_string_lossy().into_owned();
    let real = std::fs::canonicalize(dir)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let mut roots = Vec::new();
    for root in [Some(given.clone()), real].into_iter().flatten() {
        if !root.is_empty() && !roots.contains(&root) {
            roots.push(root);
        }
    }
    Ok(Running {
        dialect,
        process,
        outbox: Some(outbox),
        stdout: BufReader::new(stdout).lines(),
        session: String::new(),
        cwd: given,
        roots,
        fresh: false,
        inited: false,
        read_only: false,
        mcp_attached: false,
        model: String::new(),
        asked: 0,
        active: None,
        reactive: false,
        held: VecDeque::new(),
        calls: HashMap::new(),
        declined: HashSet::new(),
        subagents: Vec::new(),
        bg_tasks: HashSet::new(),
        writing: None,
        approvals: HashMap::new(),
        ready: VecDeque::new(),
    })
}

impl Running {
    async fn begin(&mut self, spawn: &Spawn<'_>) -> Result<(), Error> {
        self.call(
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

        self.read_only = spawn.permission_mode == Some("read-only");
        let mut mcp_servers = Vec::new();
        let mut system_append = String::new();
        if let Some(spec) = mcp_server_spec(spawn, self.read_only) {
            self.mcp_attached = true;
            mcp_servers.push(spec);
            system_append.push_str(
                "These tools work in the user's Lockbook, a vault of notes. Check Lockbook tools \
                 when asked about the user's notes.",
            );
            if self.read_only {
                system_append.push_str(
                    "\n\nLockbook is read only. You can list, search, read and request read access.",
                );
            }
        }
        let mut params = json!({ "cwd": self.cwd, "mcpServers": mcp_servers });
        if !system_append.is_empty() {
            params["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": { "append": system_append }
                }
            });
        }

        let begun = match spawn.session {
            Session::New(_) => {
                self.fresh = true;
                self.call("session/new", params).await?
            }
            Session::Resume(id) => {
                self.fresh = false;
                params["sessionId"] = json!(id);
                self.call("session/resume", params)
                    .await
                    .map_err(|err| match err {
                        Error::Harness(why) if why.is_empty() => Error::Harness(why),
                        Error::Harness(why)
                            if self.dialect.preserve_resume_error
                                && !why.is_empty()
                                && why != "Path not found." =>
                        {
                            Error::Harness(why)
                        }
                        _ => Error::Harness(self.dialect.missing_session(id)),
                    })?
            }
            Session::Fork { .. } => {
                return Err(Error::Harness(format!(
                    "{} doesn't support rewinding a session in place.",
                    self.dialect.label
                )));
            }
        };

        let Some(session_id) = begun.get("sessionId").and_then(Value::as_str) else {
            return Err(Error::Harness(format!("{} began no session.", self.dialect.label)));
        };
        self.session = session_id.to_string();

        let model_options = config_option_values(&begun, "model");
        if let Some(current) = config_option_current(&begun, "model").or_else(|| {
            begun
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
        }) {
            self.model = current.to_string();
        }

        if let Some(requested) = spawn.model {
            let set_via_config =
                model_options.iter().any(|v| v == requested) || spawn.effort.is_some();
            if set_via_config {
                let res = self
                    .call(
                        "session/set_config_option",
                        json!({
                            "sessionId": self.session,
                            "configId": "model",
                            "value": requested,
                        }),
                    )
                    .await;
                if let Ok(val) = res {
                    self.model = config_option_current(&val, "model")
                        .unwrap_or(requested)
                        .to_string();
                } else {
                    let _ = self
                        .call(
                            "session/set_model",
                            json!({ "sessionId": self.session, "modelId": requested }),
                        )
                        .await;
                    self.model = requested.to_string();
                }
            } else {
                let res = self
                    .call(
                        "session/set_model",
                        json!({ "sessionId": self.session, "modelId": requested }),
                    )
                    .await;
                if res.is_err() {
                    let _ = self
                        .call(
                            "session/set_config_option",
                            json!({
                                "sessionId": self.session,
                                "configId": "model",
                                "value": requested,
                            }),
                        )
                        .await;
                }
                self.model = requested.to_string();
            }
        }

        if let Some(effort) = spawn.effort {
            let level = acp_thought_level(effort);
            let config_id = effort_config_id(&begun).unwrap_or("thought_level");
            let _ = self
                .call(
                    "session/set_config_option",
                    json!({
                        "sessionId": self.session,
                        "configId": config_id,
                        "value": level,
                    }),
                )
                .await;
        }

        if let Some(mode) = spawn.permission_mode.and_then(acp_mode) {
            self.call("session/set_mode", json!({ "sessionId": self.session, "modeId": mode }))
                .await?;
        }

        Ok(())
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        let id = self.next_id();
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let answered = async {
            loop {
                let Some(line) = self.stdout.next_line().await? else { return Ok(None) };
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                match (message.get("method"), message.get("id")) {
                    (None, Some(answered)) if answered.as_u64() == Some(id) => {
                        return Ok(Some(message));
                    }
                    (Some(_), Some(asked)) => {
                        self.reply_error(
                            asked.clone(),
                            -32601,
                            "Lockbook can't answer that before the session begins",
                        );
                    }
                    _ => {}
                }
            }
        };
        let answered: std::io::Result<Option<Value>> =
            match tokio::time::timeout(SHAKE, answered).await {
                Ok(answered) => answered,
                Err(_) => {
                    return Err(Error::Harness(format!(
                        "{} didn't answer {method}",
                        self.dialect.label
                    )));
                }
            };
        let Some(message) = answered? else { return Err(Error::Harness(String::new())) };
        match message.get("error") {
            Some(error) => {
                let code = error.get("code").and_then(Value::as_i64);
                let why = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{} refused the request", self.dialect.label));
                if code == Some(-32000) || why.to_lowercase().contains("authentication required") {
                    return Err(Error::Harness(format!(
                        "{} isn't signed in on this device. Sign in from a terminal, then send again.",
                        self.dialect.label
                    )));
                }
                Err(Error::Harness(why))
            }
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    fn next_id(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }

    fn send(&mut self, message: Value) -> bool {
        let mut line = message.to_string();
        line.push('\n');
        self.outbox
            .as_ref()
            .is_some_and(|outbox| outbox.send(line).is_ok())
    }

    fn reply(&mut self, id: Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn reply_error(&mut self, id: Value, code: i64, message: &str) {
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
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
        &mut self, message: Uuid, text: &str, pictures: &[Picture],
    ) -> Result<(), Error> {
        if self.outbox.is_none() {
            return Err(Error::Harness(format!("{} is no longer listening", self.dialect.label)));
        }
        let mut prompt = vec![json!({ "type": "text", "text": text })];
        for picture in pictures {
            prompt.push(json!({
                "type": "image",
                "mimeType": picture.media,
                "data": picture.data,
            }));
        }
        let queued = Queued { id: message, prompt: json!(prompt) };
        if self.active.is_some() {
            self.held.push_back(queued);
            return Ok(());
        }
        if self.reactive {
            self.finish_reactive();
        }
        self.start_prompt(queued);
        Ok(())
    }

    fn start_prompt(&mut self, msg: Queued) {
        let rpc_id = self.next_id();
        self.send(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": {
                "sessionId": self.session,
                "prompt": msg.prompt,
            },
        }));
        self.active = Some(Active { rpc_id });
        self.ready
            .push_back(Frame::Message { message: msg.id, state: Lifecycle::Started });
        if !self.inited {
            self.inited = true;
            self.ready
                .push_back(Frame::Init { session: self.session.clone(), cwd: self.cwd.clone() });
        }
    }

    pub(crate) fn send_now(&mut self) -> bool {
        if (self.active.is_none() && !self.reactive) || self.held.is_empty() {
            return false;
        }
        self.interrupt(false).is_ok()
    }

    pub(crate) fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        let mut cancelled = false;
        if cancel_queued {
            for queued in std::mem::take(&mut self.held) {
                self.ready
                    .push_back(Frame::Message { message: queued.id, state: Lifecycle::Cancelled });
                cancelled = true;
            }
        }
        self.cancel_pending_approvals();
        if self.active.is_some() || self.reactive {
            self.send(json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": self.session },
            }));
            if self.reactive && self.active.is_none() {
                self.finish_reactive_with(true);
            }
            return Ok(());
        }
        if cancelled {
            Ok(())
        } else {
            Err(Error::Harness(format!("{} isn't working on anything", self.dialect.label)))
        }
    }

    pub(crate) fn unsend(&mut self, message: Uuid) {
        if let Some(at) = self.held.iter().position(|queued| queued.id == message) {
            self.held.remove(at);
            self.ready
                .push_back(Frame::Message { message, state: Lifecycle::Cancelled });
        }
    }

    pub(crate) fn approve(&mut self, approval: &str, allow: bool) -> bool {
        let Some(pending) = self.approvals.remove(approval) else { return false };
        if !allow && !pending.call.is_empty() {
            self.declined.insert(pending.call);
        }
        let chosen = if allow { pending.allow_id } else { pending.deny_id };
        self.reply(
            pending.rpc_id,
            json!({ "outcome": { "outcome": "selected", "optionId": chosen } }),
        );
        true
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        Vec::new()
    }

    pub(crate) async fn finish(mut self, grace: Duration) -> String {
        self.outbox.take();
        self.process.finish(grace).await
    }

    fn cancel_pending_approvals(&mut self) {
        let pending: Vec<(String, PendingApproval)> = self.approvals.drain().collect();
        for (id, approval) in pending {
            self.reply(approval.rpc_id, json!({ "outcome": { "outcome": "cancelled" } }));
            self.ready.push_back(Frame::Resolved(id));
        }
    }

    pub(crate) fn read(&mut self, line: &str) {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();

        match (method, id) {
            (None, Some(answered)) => self.on_response(&answered, &message),
            (Some(method), Some(asked)) => {
                let params = message.get("params").unwrap_or(&Value::Null);
                self.on_request(method, asked, params);
            }
            (Some("session/update"), None) => {
                if let Some(update) = message.pointer("/params/update") {
                    self.on_update(update);
                }
            }
            (Some("_x.ai/session/prompt_complete"), None)
                if self.reactive
                    && self.active.is_none()
                    && !self.calls.values().any(|c| c.reactive) =>
            {
                self.finish_reactive();
            }
            _ => {}
        }
    }

    fn on_response(&mut self, id: &Value, message: &Value) {
        let Some(active) = &self.active else { return };
        if id.as_u64() != Some(active.rpc_id) {
            return;
        }
        self.active = None;
        self.flush_writing();
        self.subagents.clear();
        self.cancel_pending_approvals();

        let (is_error, text, aborted) = if let Some(error) = message.get("error") {
            let why = error
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} turn failed", self.dialect.label));
            (true, Some(why), false)
        } else {
            let stop_reason = message
                .pointer("/result/stopReason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match stop_reason {
                "cancelled" => (false, None, true),
                "refusal" => {
                    (true, Some(format!("{} refused the request.", self.dialect.label)), false)
                }
                _ => (false, None, false),
            }
        };

        if aborted || is_error {
            self.calls.retain(|id, _| self.bg_tasks.contains(id));
        } else {
            self.promote_background_tasks();
        }

        self.ready.push_back(Frame::Result(Turned {
            is_error,
            text,
            aborted,
            messages: Vec::new(),
        }));

        if let Some(next) = self.held.pop_front() {
            self.start_prompt(next);
        }
    }

    fn on_request(&mut self, method: &str, id: Value, params: &Value) {
        if method != "session/request_permission" {
            self.reply_error(id, -32601, &format!("unsupported method: {method}"));
            return;
        }
        let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
        let raw_name = tool_call
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let call = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let input = tool_call
            .get("rawInput")
            .or_else(|| tool_call.get("args"))
            .unwrap_or(&Value::Null);
        let options = params.get("options").and_then(Value::as_array);
        let allow_id = options
            .into_iter()
            .flatten()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some("allow_once"))
            .or_else(|| {
                options.into_iter().flatten().find(|o| {
                    o.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.starts_with("allow"))
                })
            })
            .and_then(|o| o.get("optionId").and_then(Value::as_str))
            .unwrap_or("allow")
            .to_string();
        let deny_id = options
            .into_iter()
            .flatten()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some("reject_once"))
            .or_else(|| {
                options.into_iter().flatten().find(|o| {
                    o.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.starts_with("reject"))
                })
            })
            .and_then(|o| o.get("optionId").and_then(Value::as_str))
            .unwrap_or("deny")
            .to_string();

        let lockbook_prefix = format!("mcp_{TOOLS}_");
        if self.mcp_attached
            && let Some(tool) = raw_name.strip_prefix(&lockbook_prefix)
            && is_tool(tool)
        {
            let allowed = !self.read_only || allowed_read_only(tool, input);
            if !allowed && !call.is_empty() {
                self.declined.insert(call);
            }
            let chosen = if allowed { allow_id } else { deny_id };
            self.reply(id, json!({ "outcome": { "outcome": "selected", "optionId": chosen } }));
            return;
        }

        let asks = if let Some(cmd) = input_command(input) {
            format!("run `{cmd}`")
        } else if let Some(path) = input_path(input, tool_call) {
            format!("edit {}", self.inside(path))
        } else {
            format!("use {}", self.tool_title(tool_call))
        };

        let id_str = match &id {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let approval_id = format!("{}-{id_str}", self.dialect.approval_prefix);
        self.approvals.insert(
            approval_id.clone(),
            PendingApproval { rpc_id: id, allow_id, deny_id, call: call.clone() },
        );
        self.ready.push_back(Frame::Approval(Approval {
            id: approval_id,
            call,
            asks,
            reason: None,
        }));
    }

    fn on_update(&mut self, update: &Value) {
        let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else { return };
        match kind {
            "agent_thought_chunk" => {
                let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
                    return;
                };
                if text.is_empty() {
                    return;
                }
                self.ensure_turn_open();
                self.push_writing(true, text);
            }
            "agent_message_chunk" => {
                let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
                    return;
                };
                if text.is_empty() {
                    return;
                }
                self.ensure_turn_open();
                self.push_writing(false, text);
            }
            "tool_call" => {
                self.ensure_turn_open();
                self.flush_writing();
                self.on_tool_call(update);
            }
            "tool_call_update" => {
                self.on_tool_call_update(update);
            }
            "usage_update" => {
                // During an idle reactive wakeup (no user `session/prompt` in flight), ACP has no
                // JSON-RPC `result` response; a `usage_update` emitted after streamed answer text
                // with no in-progress reactive tool calls marks the end of the wakeup reply.
                if self.reactive
                    && self.active.is_none()
                    && matches!(self.writing, Some((false, None, _)))
                    && !self.calls.values().any(|c| c.reactive)
                {
                    self.finish_reactive();
                }
            }
            "config_option_update" => {
                if let Some(model) = config_option_current(update, "model") {
                    self.model = model.to_string();
                }
            }
            _ => {}
        }
    }

    fn ensure_turn_open(&mut self) {
        if self.active.is_some() || self.reactive {
            return;
        }
        self.reactive = true;
        self.inited = true;
        self.ready
            .push_back(Frame::Init { session: self.session.clone(), cwd: self.cwd.clone() });
    }

    fn push_writing(&mut self, thinking: bool, text: &str) {
        let agent = self.subagents.last().cloned();
        if let Some((was_thinking, was_agent, _)) = &self.writing
            && (*was_thinking != thinking || *was_agent != agent)
        {
            self.flush_writing();
        }
        if self.writing.is_none() {
            let stream = agent.is_none();
            self.writing = Some((thinking, agent, String::new()));
            if stream {
                self.ready
                    .push_back(Frame::Stream(Stream::Begin { thinking }));
            }
        }
        let stream = self.writing.as_ref().is_some_and(|(_, a, _)| a.is_none());
        if let Some((_, _, buf)) = &mut self.writing {
            buf.push_str(text);
        }
        if stream {
            self.ready
                .push_back(Frame::Stream(Stream::More(text.to_string())));
        }
    }

    fn flush_writing(&mut self) {
        let Some((thinking, agent, text)) = self.writing.take() else { return };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            if agent.is_none() {
                self.ready.push_back(Frame::Stream(Stream::End));
            }
            return;
        }
        let item = if thinking {
            Item::Thought { text: trimmed.to_string() }
        } else {
            Item::Said { text: trimmed.to_string(), model: self.model.clone() }
        };
        self.ready.push_back(Frame::Items(vec![(agent, item)]));
    }

    fn finish_reactive(&mut self) {
        self.finish_reactive_with(false);
    }

    fn finish_reactive_with(&mut self, aborted: bool) {
        if !self.reactive {
            return;
        }
        self.reactive = false;
        self.flush_writing();
        self.subagents.clear();
        if aborted {
            self.calls.retain(|id, _| self.bg_tasks.contains(id));
        } else {
            self.promote_background_tasks();
        }
        self.ready.push_back(Frame::Result(Turned {
            is_error: false,
            text: None,
            aborted,
            messages: Vec::new(),
        }));
    }

    fn promote_background_tasks(&mut self) {
        let pending: Vec<(String, TaskKind, String)> = self
            .calls
            .iter_mut()
            .filter(|(id, _)| !self.bg_tasks.contains(id.as_str()))
            .map(|(id, called)| {
                called.reactive = false;
                (id.clone(), called.runs, called.title.clone())
            })
            .collect();
        for (call_id, runs, title) in pending {
            self.bg_tasks.insert(call_id.clone());
            self.ready.push_back(Frame::TaskBegan(TaskBegan {
                task: call_id.clone(),
                call: Some(call_id),
                runs,
                title,
                background: true,
            }));
        }
    }

    fn register_tool_call(&mut self, call_id: &str, update: &Value) {
        let (called, item) = self.parse_called(call_id, update, self.reactive);
        let agent = called.agent.clone();
        if called.is_subagent {
            self.subagents.push(call_id.to_string());
        }
        self.ready.push_back(Frame::Items(vec![(agent, item)]));
        self.calls.insert(call_id.to_string(), called);
    }

    fn on_tool_call(&mut self, update: &Value) {
        let Some(call_id) = update.get("toolCallId").and_then(Value::as_str) else { return };
        let call_id = call_id.to_string();
        if !self.calls.contains_key(&call_id) {
            self.register_tool_call(&call_id, update);
        }
        let status = update
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if matches!(status, "completed" | "failed") {
            self.finish_tool_call(&call_id, status == "completed", update);
        }
    }

    fn on_tool_call_update(&mut self, update: &Value) {
        let Some(call_id) = update.get("toolCallId").and_then(Value::as_str) else { return };
        let call_id = call_id.to_string();
        let status = update
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();

        if !self.calls.contains_key(&call_id) {
            self.ensure_turn_open();
            self.flush_writing();
            self.register_tool_call(&call_id, update);
        } else if let Some(called) = self.calls.get_mut(&call_id) {
            let input = update
                .get("rawInput")
                .or_else(|| update.get("args"))
                .unwrap_or(&Value::Null);
            if called.command.is_none() {
                called.command = input_command(input).map(str::to_string);
            }
            if called.path.is_none() {
                called.path = input_path(input, update).map(str::to_string);
            }
        }

        if matches!(status, "completed" | "failed") {
            self.finish_tool_call(&call_id, status == "completed", update);
        }
    }

    fn finish_tool_call(&mut self, call_id: &str, completed: bool, update: &Value) {
        let Some(called) = self.calls.remove(call_id) else { return };
        if called.is_subagent {
            self.flush_writing();
            self.subagents.retain(|id| id != call_id);
        }
        let (ok, detail, summary) = if self.declined.remove(call_id) {
            (false, Detail::Text { text: DECLINED.into(), clipped: false }, DECLINED.into())
        } else {
            self.tool_detail(&called, completed, update)
        };
        self.ready.push_back(Frame::Items(vec![(
            called.agent,
            Item::Result { call: call_id.to_string(), ok, detail },
        )]));
        if self.bg_tasks.remove(call_id) {
            let status = if ok { TaskStatus::Done } else { TaskStatus::Failed };
            self.ready.push_back(Frame::TaskEnded(TaskEnded {
                task: call_id.to_string(),
                call: Some(call_id.to_string()),
                status,
                summary,
                report: false,
                output: None,
            }));
        }
    }

    fn parse_called(&self, call_id: &str, update: &Value, reactive: bool) -> (Called, Item) {
        let name = update
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| {
                update
                    .pointer("/_meta/x.ai~1tool/name")
                    .and_then(Value::as_str)
            })
            .or_else(|| update.get("title").and_then(Value::as_str))
            .unwrap_or("tool")
            .to_string();
        let kind = update
            .get("kind")
            .and_then(Value::as_str)
            .or_else(|| {
                update
                    .pointer("/_meta/x.ai~1tool/kind")
                    .and_then(Value::as_str)
            })
            .unwrap_or_default();
        let input = update
            .get("rawInput")
            .or_else(|| update.get("args"))
            .unwrap_or(&Value::Null);
        let command = input_command(input).map(str::to_string);
        let path = input_path(input, update).map(str::to_string);
        let title = self.tool_title(update);
        let is_subagent = name == "spawn_subagent" || kind == "subagent";
        let runs = if is_subagent
            || name == "invoke_subagent"
            || name == "swarm"
            || name == "run_workflow"
        {
            TaskKind::Agent
        } else if command.is_some() || kind == "execute" {
            TaskKind::Command
        } else {
            TaskKind::Other
        };
        let agent = self.subagents.last().cloned();
        let lockbook_prefix = format!("mcp_{TOOLS}_");
        let item = if is_subagent {
            let sub_title = input
                .get("description")
                .and_then(Value::as_str)
                .map(one_line)
                .unwrap_or_else(|| title.clone());
            let prompt = input
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            Item::Subagent { agent: call_id.to_string(), title: sub_title, prompt }
        } else if self.mcp_attached
            && let Some(tool) = name.strip_prefix(&lockbook_prefix)
            && is_tool(tool)
        {
            let target = self.inside(&crate::claude::title(input));
            let mut call = Item::call(call_id.to_string(), tool.to_string(), target);
            if let Item::Call { args: kept, .. } = &mut call
                && tool == "request_access"
            {
                *kept = input.clone();
            }
            call
        } else if let Some(rest) = name.strip_prefix("mcp_")
            && let Some((server, tool)) = rest.split_once('_')
        {
            Item::call(call_id.to_string(), format!("mcp__{server}__{tool}"), title.clone())
        } else {
            Item::call(call_id.to_string(), name.clone(), title.clone())
        };
        (Called { title, runs, command, path, agent, is_subagent, reactive }, item)
    }

    fn tool_title(&self, update: &Value) -> String {
        let input = update
            .get("rawInput")
            .or_else(|| update.get("args"))
            .unwrap_or(&Value::Null);
        if let Some(cmd) = input_command(input) {
            return one_line(cmd);
        }
        if let Some(path) = input_path(input, update) {
            return one_line(&self.inside(path));
        }
        if let Some(role) = input
            .get("Role")
            .or_else(|| input.get("description"))
            .and_then(Value::as_str)
        {
            return one_line(role);
        }
        if let Some(title) = update.get("title").and_then(Value::as_str)
            && !title.is_empty()
        {
            return one_line(&self.inside(title));
        }
        if let Some(first) = input
            .as_object()
            .and_then(|map| map.values().find_map(Value::as_str))
        {
            return one_line(&self.inside(first));
        }
        update
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| {
                update
                    .pointer("/_meta/x.ai~1tool/name")
                    .and_then(Value::as_str)
            })
            .unwrap_or("tool")
            .to_string()
    }

    fn tool_detail(
        &self, called: &Called, completed: bool, update: &Value,
    ) -> (bool, Detail, String) {
        if let Some(diff) = update
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|c| c.get("type").and_then(Value::as_str) == Some("diff"))
        {
            let path = diff
                .get("path")
                .and_then(Value::as_str)
                .or(called.path.as_deref())
                .unwrap_or_default();
            let before = diff
                .get("oldText")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let after = diff
                .get("newText")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let (patch_text, added, removed) = patch(before, after);
            let (patch_text, clipped) = head(&patch_text, PATCH_MAX);
            let shown = self.inside(path);
            let detail =
                Detail::Diff { path: shown.clone(), added, removed, patch: patch_text, clipped };
            return (completed, detail, shown);
        }

        let raw_output = update.get("rawOutput").unwrap_or(&Value::Null);
        let is_error = raw_output
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let completed = completed && !is_error;
        let content_text = update
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|c| c.pointer("/content/text").and_then(Value::as_str));
        let output_text = raw_output
            .get("output")
            .and_then(Value::as_str)
            .or(content_text)
            .or_else(|| raw_output.get("output_for_prompt").and_then(Value::as_str));

        if called.is_subagent {
            let report = output_text.unwrap_or_default();
            let (text, clipped) = head(report, REPORT_MAX);
            let detail =
                if text.is_empty() { Detail::None } else { Detail::Text { text, clipped } };
            return (completed, detail, called.title.clone());
        }

        if let Some(command) = &called.command {
            let raw = output_text.unwrap_or_default();
            let (parsed_ok, printed_text) = printed(raw);
            let exit_ok = raw_output
                .get("exit_code")
                .and_then(Value::as_i64)
                .map(|c| c == 0);
            let ok = completed && exit_ok.unwrap_or(parsed_ok);
            let (output, clipped) = tail(&printed_text, OUTPUT_MAX);
            let summary = one_line(command);
            return (ok, Detail::Command { command: command.clone(), output, clipped }, summary);
        }

        if !completed {
            let err = raw_output
                .get("error")
                .and_then(Value::as_str)
                .or(output_text)
                .unwrap_or_default();
            let (text, clipped) = head(err, TEXT_MAX);
            return (false, Detail::Text { text, clipped }, called.title.clone());
        }

        (true, Detail::None, called.title.clone())
    }

    fn inside(&self, path: &str) -> String {
        for root in &self.roots {
            let root = root.trim_end_matches('/');
            if let Some(rest) = path.strip_prefix(root).and_then(|r| r.strip_prefix('/')) {
                return rest.to_string();
            }
        }
        path.to_string()
    }

    #[cfg(test)]
    pub(crate) fn test_instance(
        cwd: &str, model: &str, dialect: Dialect,
    ) -> (Self, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let cmd = Command::new("/usr/bin/true");
        let (process, _stdin, stdout) = Process::spawn(cmd).unwrap();
        let (tx, rx) = unbounded_channel();
        let running = Self {
            dialect,
            process,
            outbox: Some(tx),
            stdout: BufReader::new(stdout).lines(),
            session: "sess-1".into(),
            cwd: cwd.into(),
            roots: vec![cwd.into()],
            fresh: true,
            inited: false,
            read_only: false,
            mcp_attached: false,
            model: model.into(),
            asked: 0,
            active: None,
            reactive: false,
            held: VecDeque::new(),
            calls: HashMap::new(),
            declined: HashSet::new(),
            subagents: Vec::new(),
            bg_tasks: HashSet::new(),
            writing: None,
            approvals: HashMap::new(),
            ready: VecDeque::new(),
        };
        (running, rx)
    }

    #[cfg(test)]
    pub(crate) fn drain_ready(&mut self) -> Vec<Frame> {
        self.ready.drain(..).collect()
    }

    #[cfg(test)]
    pub(crate) fn set_read_only_for_test(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    #[cfg(test)]
    pub(crate) fn set_mcp_attached_for_test(&mut self, attached: bool) {
        self.mcp_attached = attached;
    }
}

fn input_command(input: &Value) -> Option<&str> {
    input
        .get("CommandLine")
        .or_else(|| input.get("command"))
        .and_then(Value::as_str)
}

fn input_path<'a>(input: &'a Value, update: &'a Value) -> Option<&'a str> {
    input
        .get("Path")
        .or_else(|| input.get("file_path"))
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
        .or_else(|| update.pointer("/locations/0/path").and_then(Value::as_str))
}

fn config_option_current<'a>(value: &'a Value, id: &str) -> Option<&'a str> {
    value
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|opt| opt.get("id").and_then(Value::as_str) == Some(id))?
        .get("currentValue")
        .and_then(Value::as_str)
}

fn config_option_values(value: &Value, id: &str) -> Vec<String> {
    value
        .get("configOptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|opt| opt.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|opt| opt.get("options").and_then(Value::as_array))
        .into_iter()
        .flatten()
        .filter_map(|opt| opt.get("value").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn effort_config_id(value: &Value) -> Option<&str> {
    value
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|opt| {
            opt.get("category").and_then(Value::as_str) == Some("thought_level")
                || matches!(
                    opt.get("id").and_then(Value::as_str),
                    Some("thought_level" | "reasoning_effort")
                )
        })?
        .get("id")
        .and_then(Value::as_str)
}

pub(crate) fn acp_thought_level(effort: &str) -> &str {
    match effort {
        "max" => "xhigh",
        other => other,
    }
}

fn acp_mode(permission_mode: &str) -> Option<&'static str> {
    match permission_mode {
        "acceptEdits" => Some("accept-edits"),
        "plan" => Some("plan"),
        "auto" => Some("auto"),
        "default" | "read-only" => Some("default"),
        "bypassPermissions" => None,
        _ => None,
    }
}

/// Builds the ACP `stdio` MCP server entry pointing at `lockbook mcp` sharing the vault data
/// directory over `lb-rs` IPC.
fn mcp_server_spec(spawn: &Spawn<'_>, read_only: bool) -> Option<Value> {
    let data_dir = spawn.data_dir?;
    let bin = &spawn.opts.mcp;
    if !bin.is_file() {
        return None;
    }
    let mut args = vec![
        "mcp".to_string(),
        format!("--data-dir={}", data_dir.to_string_lossy()),
        format!("--thread={}", spawn.thread),
    ];
    if read_only {
        args.push("--read-only".to_string());
    }
    Some(json!({
        "name": TOOLS,
        "command": bin.to_string_lossy(),
        "args": args,
        "env": [],
    }))
}

/// Locates the `lockbook` CLI binary (alongside the current executable, on `PATH`, or in standard
/// user/Homebrew install directories) to serve `lockbook mcp` for ACP sessions.
pub fn find_mcp() -> PathBuf {
    let exe = std::env::current_exe().ok();
    let exe_dir = exe.as_deref().and_then(Path::parent);
    let exe_parent = exe_dir.and_then(Path::parent);
    let beside = [exe_dir, exe_parent]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("lockbook"));

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join("lockbook"));
    let installed = [".cargo/bin/lockbook", ".local/bin/lockbook"]
        .iter()
        .filter_map(|at| Some(home.as_ref()?.join(at)));
    let shared = ["/opt/homebrew/bin/lockbook", "/usr/local/bin/lockbook"]
        .iter()
        .map(PathBuf::from);

    beside
        .chain(on_path)
        .chain(installed)
        .chain(shared)
        .find(|at| at.is_file())
        .unwrap_or_else(|| "lockbook".into())
}

/// What a command printed, out of the account a harness gives of running it, and whether it
/// succeeded.
fn printed(output: &str) -> (bool, String) {
    let code = output
        .split_once("Command exited with code ")
        .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit() && c != '-').next())
        .and_then(|code| code.parse::<i32>().ok());
    let printed = match output.split_once("Command output:\n") {
        Some((_, printed)) => printed,
        None => output,
    };
    (code.is_none_or(|code| code == 0), printed.replace("\r\n", "\n"))
}

/// A unified patch from `before` to `after`, with the lines it added and took away.
pub(crate) fn patch(before: &str, after: &str) -> (String, u32, u32) {
    let diff = TextDiff::from_lines(before, after);
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    (diff.unified_diff().to_string(), added, removed)
}
