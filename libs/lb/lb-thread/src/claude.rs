//! Claude Code as a child process, and what it prints read into a thread's own terms.
//!
//! A session is one `claude -p` with `--input-format stream-json` and `--output-format
//! stream-json`, kept running: messages go in as JSON lines on stdin, and one JSON frame a line
//! comes out for each message of the conversation as it's made. The session stays Claude Code's,
//! in its own files on this device; a first run names it with `--session-id` and later ones
//! `--resume` it. Nothing of its format is kept: [`Import`] turns the frames into [`Item`]s as
//! they pass.
//!
//! `--thinking-display summarized` has it include the text of its thinking, which it otherwise
//! leaves out. That flag isn't in `--help`; the rest are. `claude 2.1.341` is the version this
//! was last checked against.

use crate::harness::{
    Approval, Frame, Lifecycle, Model, Picture, Session, Shot, Spawn, Stream, TaskBegan, TaskEnded,
    Turned,
};
use crate::process::Process;
use crate::render::{DECLINED, model_name};
use crate::{Error, TOOLS};
use lb_rs::model::thread::{Detail, Item, TaskKind, TaskStatus};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};
use uuid::Uuid;

/// What the thread calls this harness.
pub(crate) const HARNESS: &str = "claude_code";

/// The most kept of a command's output, a patch, and anything else a result said.
const SHOTS_MAX: usize = 4;
pub(crate) const OUTPUT_MAX: usize = 2_000;
pub(crate) const PATCH_MAX: usize = 4_000;
pub(crate) const TEXT_MAX: usize = 1_000;
/// A subagent's report is its whole answer.
pub(crate) const REPORT_MAX: usize = 4_000;
const ARTIFACTS: &str = "CLAUDE_CODE_ARTIFACT";
const FAMILIES: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];
const LIST_WAIT: Duration = Duration::from_secs(20);
const SETTINGS_WAIT: Duration = Duration::from_secs(5);

fn config() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude")))
        .unwrap_or_default()
}

pub(crate) fn sessions() -> PathBuf {
    config().join("projects")
}

pub(crate) fn channel() -> &'static str {
    chosen(&config().join("settings.json"))
}

fn chosen(settings: &Path) -> &'static str {
    let kept = std::fs::read_to_string(settings)
        .ok()
        .and_then(|kept| serde_json::from_str::<Value>(&kept).ok());
    match kept
        .as_ref()
        .and_then(|kept| kept["autoUpdatesChannel"].as_str())
    {
        Some("stable") => "stable",
        _ => "latest",
    }
}

pub async fn models(claude: &Path) -> Result<Vec<Model>, Error> {
    let mut command = Command::new(claude);
    command.current_dir(std::env::temp_dir()).args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ]);
    let (process, stdin, stdout) = Process::spawn(command)
        .map_err(|err| Error::Claude(format!("couldn't start {}: {err}", claude.display())))?;
    let stdout = BufReader::new(stdout).lines();
    let import = Import::default();
    let mut running = Running { process, stdin: Some(stdin), stdout, import, fresh: false };
    let listed = tokio::time::timeout(LIST_WAIT, ask(&mut running, "initialize"))
        .await
        .unwrap_or_else(|_| Err(Error::Claude("Claude Code didn't list its models".into())));
    let settings = match &listed {
        Ok(_) => tokio::time::timeout(SETTINGS_WAIT, ask(&mut running, "get_settings"))
            .await
            .ok()
            .and_then(Result::ok),
        Err(_) => None,
    };
    running.finish(Duration::ZERO).await;
    let listed = listed?;
    let models = listed["models"].as_array().map_or(&[][..], Vec::as_slice);
    let applied = settings
        .as_ref()
        .and_then(|settings| settings.pointer("/applied/model")?.as_str());
    Ok(offered(models, applied))
}

async fn ask(running: &mut Running, subtype: &str) -> Result<Value, Error> {
    let asked = Uuid::new_v4().to_string();
    running
        .write(json!({
            "type": "control_request",
            "request_id": asked,
            "request": {"subtype": subtype},
        }))
        .await?;
    while let Some(line) = running.stdout.next_line().await? {
        let Ok(mut frame) = serde_json::from_str::<Value>(&line) else { continue };
        let response = &mut frame["response"];
        if response["request_id"] == asked.as_str() {
            return Ok(response["response"].take());
        }
    }
    Err(Error::Claude(format!("Claude Code ended before answering {subtype}")))
}

fn offered(listed: &[Value], applied: Option<&str>) -> Vec<Model> {
    let default = listed.iter().find(|entry| entry["value"] == "default");
    let default = default.map(|entry| match applied {
        Some(applied) if entry["resolvedModel"] != applied => listed
            .iter()
            .find(|entry| entry["resolvedModel"] == applied)
            .cloned()
            .unwrap_or_else(|| json!({"resolvedModel": applied})),
        _ => entry.clone(),
    });
    let newest = |family: &str| {
        let kin = |entry: &&Value| {
            let resolved = entry["resolvedModel"].as_str().unwrap_or_default();
            let mut parts = resolved.split('-').skip(1);
            parts.next() == Some(family) && !resolved.contains('[')
        };
        let alias = listed.iter().find(|entry| entry["value"] == family);
        alias.or_else(|| listed.iter().filter(kin).max_by_key(|entry| version(entry)))
    };
    let families = FAMILIES
        .into_iter()
        .filter_map(|family| Some(model(family, newest(family)?)));
    families
        .chain(default.map(|entry| model("default", &entry)))
        .collect()
}

fn version(listed: &Value) -> Vec<u32> {
    let resolved = listed["resolvedModel"].as_str().unwrap_or_default();
    let parts = resolved.split('-').filter(|part| part.len() < 8);
    parts.filter_map(|part| part.parse().ok()).collect()
}

fn model(id: &str, listed: &Value) -> Model {
    let resolved = listed["resolvedModel"].as_str().unwrap_or(id);
    let name = model_name(resolved.split('[').next().unwrap_or(resolved));
    let default = id == "default";
    let efforts = listed["supportedEffortLevels"].as_array();
    let efforts = efforts.into_iter().flatten().filter_map(Value::as_str);
    Model {
        id: id.to_string(),
        name: match default && resolved != id {
            true => format!("Default ({name})"),
            false => name,
        },
        description: listed["description"].as_str().map(str::to_string),
        efforts: efforts.map(str::to_string).collect(),
        effort: None,
        service_tiers: Vec::new(),
        default,
    }
}

pub(crate) fn before(sessions: &Path, session: &str, message: Uuid) -> Option<Option<String>> {
    let name = format!("{session}.jsonl");
    let file = std::fs::read_dir(sessions)
        .ok()?
        .flatten()
        .map(|project| project.path().join(&name))
        .find(|file| file.exists())?;
    let wanted = message.to_string();
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .filter(|line| line.contains(&wanted))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|entry| entry.get("uuid").and_then(Value::as_str) == Some(&wanted))
        .map(|entry| {
            entry
                .get("parentUuid")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

pub(crate) struct Running {
    process: Process,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
    import: Import,
    fresh: bool,
}

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
    // without this a missing folder reads as a missing Claude Code
    if !spawn.dir.is_dir() {
        return Err(Error::Claude(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let claude = &spawn.opts.claude;
    let serve = spawn.opts.serve.is_some();
    let mut command = Command::new(claude);
    command.current_dir(spawn.dir).args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--thinking-display",
        "summarized",
        "--permission-prompt-tool",
        "stdio",
        "--disallowedTools",
        "AskUserQuestion,EnterPlanMode,ExitPlanMode",
    ]);
    let fresh = matches!(spawn.session, Session::New(_));
    match spawn.session {
        Session::New(id) => command.args(["--session-id", id]),
        Session::Resume(id) => command.args(["--resume", id]),
        Session::Fork { from, at, id } => command.args([
            "--resume",
            from,
            "--fork-session",
            "--session-id",
            id,
            "--resume-session-at",
            at,
        ]),
    };
    if let Some(model) = spawn.model {
        command.args(["--model", model]);
    }
    if let Some(effort) = spawn.effort {
        command.args(["--effort", effort]);
    }
    if let Some(mode) = spawn.permission_mode {
        command.args(["--permission-mode", mode]);
    }
    if std::env::var_os(ARTIFACTS).is_none() {
        command.env(ARTIFACTS, "1");
    }
    if serve {
        let served = json!({ "mcpServers": { TOOLS: { "type": "sdk", "name": TOOLS } } });
        command.args(["--mcp-config", &served.to_string()]);
        command.args(["--allowedTools", &format!("mcp__{TOOLS}")]);
    }
    let (process, stdin, stdout) = Process::spawn(command)
        .map_err(|err| Error::Claude(format!("couldn't start {}: {err}", claude.display())))?;
    let stdin = Some(stdin);
    let stdout = BufReader::new(stdout).lines();
    let import = Import::default();
    let mut running = Running { process, stdin, stdout, import, fresh };
    if serve {
        running
            .control(json!({"subtype": "initialize", "sdkMcpServers": [TOOLS]}))
            .await?;
    }
    Ok(running)
}

impl Running {
    pub(crate) fn pid(&self) -> Option<u32> {
        self.process.pid()
    }

    pub(crate) fn fresh(&self) -> bool {
        self.fresh
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        match self.stdout.next_line().await {
            Ok(Some(line)) => Ok(Some(vec![self.import.frame(&line)])),
            Ok(None) => Ok(None),
            Err(err) if err.kind() == ErrorKind::InvalidData => Ok(Some(Vec::new())),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        self.import.shots()
    }

    pub(crate) fn finished(&mut self, call: &str, output: &str) -> Option<Detail> {
        self.import.finished(call, output)
    }

    async fn write(&mut self, frame: Value) -> Result<(), Error> {
        let Some(stdin) = &mut self.stdin else {
            return Err(Error::Claude("Claude Code is no longer listening".into()));
        };
        let mut line = frame.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    pub(crate) async fn say(
        &mut self, message: Uuid, text: &str, pictures: &[Picture],
    ) -> Result<(), Error> {
        let content = match pictures.is_empty() {
            true => json!(text),
            false => {
                let mut blocks = vec![json!({"type": "text", "text": text})];
                blocks.extend(pictures.iter().map(|picture| {
                    json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": picture.media,
                            "data": picture.data,
                        },
                    })
                }));
                json!(blocks)
            }
        };
        self.write(json!({
            "type": "user",
            "uuid": message,
            "priority": "next",
            "parent_tool_use_id": null,
            "message": {"role": "user", "content": content},
        }))
        .await
    }

    pub(crate) async fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        self.control(json!({"subtype": "interrupt", "cancel_queued": cancel_queued}))
            .await
    }

    pub(crate) async fn unsend(&mut self, message: Uuid) -> Result<(), Error> {
        self.control(json!({"subtype": "cancel_async_message", "message_uuid": message}))
            .await
    }

    pub(crate) async fn stop_task(&mut self, task: &str) -> Result<(), Error> {
        self.control(json!({"subtype": "stop_task", "task_id": task}))
            .await
    }

    pub(crate) async fn answer(
        &mut self, request: &str, reply: Option<Value>,
    ) -> Result<(), Error> {
        let reply = reply.unwrap_or_else(|| json!({"jsonrpc": "2.0", "id": 0, "result": {}}));
        self.respond(request, json!({"mcp_response": reply})).await
    }

    pub(crate) async fn approve(&mut self, approval: &str, allow: bool) -> bool {
        let Some(input) = self.import.asked.remove(approval) else { return false };
        let answer = match allow {
            true => json!({"behavior": "allow", "updatedInput": input}),
            false => json!({"behavior": "deny", "message": DECLINED}),
        };
        self.respond(approval, answer).await.is_ok()
    }

    async fn respond(&mut self, request: &str, response: Value) -> Result<(), Error> {
        self.write(json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request,
                "response": response,
            },
        }))
        .await
    }

    async fn control(&mut self, request: Value) -> Result<(), Error> {
        self.write(json!({
            "type": "control_request",
            "request_id": Uuid::new_v4(),
            "request": request,
        }))
        .await
    }

    pub(crate) async fn finish(mut self, grace: Duration) -> String {
        self.stdin = None;
        self.process.finish(grace).await
    }
}

fn approval(id: &str, call: &str, tool: &str, input: &Value) -> Approval {
    let known = ["command", "description", "timeout", "run_in_background"];
    let internal = |key: &str| tool == "Artifact" && key.starts_with("__artifact");
    let args = || {
        let args = input.as_object().into_iter().flatten();
        args.filter(|(key, _)| !internal(key))
    };
    let plain = tool == "Bash" && args().all(|(key, _)| known.contains(&key.as_str()));
    let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_string);
    let command = text("command").filter(|_| plain);
    let asks = match &command {
        Some(command) => format!("run `{command}`"),
        None => args().fold(tool.to_string(), |asks, (key, value)| match value.as_str() {
            Some(value) if value.contains('\n') => format!("{asks}\n{key}:\n{value}"),
            Some(value) => format!("{asks}\n{key}: {value}"),
            None => format!("{asks}\n{key}: {value}"),
        }),
    };
    let reason = text("description").filter(|_| command.is_some());
    Approval { id: id.into(), call: call.into(), asks, command, reason, wider: None }
}

/// Reads frames into items, remembering each call until its result comes.
#[derive(Default)]
pub(crate) struct Import {
    /// The folder the session works in, which paths are shown from.
    cwd: String,
    calls: HashMap<String, Called>,
    asked: HashMap<String, Value>,
    shots: Vec<Shot>,
}

struct Called {
    name: String,
    input: Value,
}

impl Import {
    fn frame(&mut self, line: &str) -> Frame {
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return Frame::Other;
        };
        let text = |at: &str| frame.pointer(at).and_then(Value::as_str);
        match (text("/type"), text("/subtype")) {
            (Some("system"), Some("init")) => {
                let (Some(session), Some(cwd)) = (text("/session_id"), text("/cwd")) else {
                    return Frame::Other;
                };
                self.cwd = cwd.to_string();
                Frame::Init { session: session.to_string(), cwd: cwd.to_string() }
            }
            (Some("system"), Some("compact_boundary")) => {
                let before = frame
                    .pointer("/compact_metadata/pre_tokens")
                    .and_then(Value::as_u64);
                Frame::Items(vec![(None, Item::Compacted { before })])
            }
            (Some("system"), Some("task_started")) => {
                let owned = frame.get("owned_by_subagent").and_then(Value::as_bool);
                match task(&frame) {
                    Some(began) if owned != Some(true) => Frame::TaskBegan(began),
                    _ => Frame::Other,
                }
            }
            (Some("system"), Some("background_tasks_changed")) => {
                let listed = frame.get("tasks").and_then(Value::as_array);
                let background = |task: TaskBegan| TaskBegan { background: true, ..task };
                Frame::Tasks(
                    listed
                        .into_iter()
                        .flatten()
                        .filter_map(task)
                        .map(background)
                        .collect(),
                )
            }
            (Some("system"), Some("task_notification")) => {
                let Some(task) = text("/task_id") else { return Frame::Other };
                let status = match text("/status") {
                    Some("completed") => TaskStatus::Done,
                    Some("failed") => TaskStatus::Failed,
                    Some("stopped") => TaskStatus::Stopped,
                    _ => TaskStatus::Unknown,
                };
                Frame::TaskEnded(TaskEnded {
                    task: task.to_string(),
                    call: text("/tool_use_id").map(str::to_string),
                    status,
                    summary: text("/summary").unwrap_or_default().to_string(),
                    report: frame.get("summary_is_report").and_then(Value::as_bool) == Some(true),
                    output: text("/output_file")
                        .filter(|path| !path.is_empty())
                        .map(PathBuf::from),
                })
            }
            (Some("command_lifecycle"), _) => {
                let message = text("/command_uuid").and_then(|id| Uuid::parse_str(id).ok());
                let state = match text("/state") {
                    Some("started") => Some(Lifecycle::Started),
                    Some("cancelled") => Some(Lifecycle::Cancelled),
                    _ => None,
                };
                match (message, state) {
                    (Some(message), Some(state)) => Frame::Message { message, state },
                    _ => Frame::Other,
                }
            }
            (Some("assistant"), _) => self.assistant(&frame).map_or(Frame::Other, Frame::Items),
            (Some("user"), _) => self.user(&frame).map_or(Frame::Other, Frame::Items),
            (Some("result"), _) => {
                // an answer, or an error from the API, is in `result`; a turn that couldn't
                // run lists why in `errors` instead
                let said = text("/result").map(str::to_string);
                let errors = frame.get("errors").and_then(Value::as_array).map(|errors| {
                    let errors: Vec<&str> = errors.iter().filter_map(Value::as_str).collect();
                    errors.join("\n")
                });
                let worth = |text: &String| !text.trim().is_empty();
                let messages = frame.get("user_message_uuids").and_then(Value::as_array);
                Frame::Result(Turned {
                    is_error: frame
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    text: said.filter(worth).or(errors.filter(worth)),
                    aborted: text("/terminal_reason").is_some_and(|why| why.starts_with("aborted")),
                    messages: messages
                        .into_iter()
                        .flatten()
                        .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
                        .collect(),
                })
            }
            (Some("stream_event"), _) => stream(&frame).map_or(Frame::Other, Frame::Stream),
            (Some("control_cancel_request"), _) => {
                let Some(request) = text("/request_id") else { return Frame::Other };
                match self.asked.remove(request) {
                    Some(_) => Frame::Resolved(request.to_string()),
                    None => Frame::Other,
                }
            }
            (Some("control_request"), _) if text("/request/subtype") == Some("can_use_tool") => {
                let asked = (text("/request_id"), text("/request/tool_name"));
                let ((Some(id), Some(tool)), Some(input)) =
                    (asked, frame.pointer("/request/input"))
                else {
                    return Frame::Other;
                };
                self.asked.insert(id.to_string(), input.clone());
                let call = text("/request/tool_use_id").unwrap_or_default();
                let mut approval = approval(id, call, tool, input);
                if tool == "Artifact" {
                    approval.reason = text("/request/decision_reason").map(str::to_string);
                }
                Frame::Approval(approval)
            }
            (Some("control_request"), _) => {
                let ours = text("/request/subtype") == Some("mcp_message")
                    && text("/request/server_name") == Some(TOOLS);
                match (text("/request_id"), frame.pointer("/request/message")) {
                    (Some(request), Some(message)) if ours => {
                        Frame::Asks { request: request.to_string(), message: message.clone() }
                    }
                    _ => Frame::Other,
                }
            }
            _ => Frame::Other,
        }
    }

    fn assistant(&mut self, frame: &Value) -> Option<Vec<(Option<String>, Item)>> {
        let model = frame.pointer("/message/model")?.as_str()?;
        // Claude Code's own filler, e.g. the reply it writes in for a turn that was stopped
        if model == "<synthetic>" {
            return None;
        }
        let agent = agent(frame);
        let blocks = frame.pointer("/message/content")?.as_array()?;
        let mut items = Vec::new();
        for block in blocks {
            let text = |key: &str| block.get(key).and_then(Value::as_str);
            let item = match text("type") {
                Some("thinking") => text("thinking")
                    .map(str::trim)
                    .filter(|thought| !thought.is_empty())
                    .map(|thought| Item::Thought { text: thought.to_string() }),
                Some("text") => text("text")
                    .map(str::trim)
                    .filter(|said| !said.is_empty())
                    .map(|said| Item::Said { text: said.to_string(), model: model.to_string() }),
                Some("tool_use") => self.call(block),
                _ => None,
            };
            items.extend(item.map(|item| (agent.clone(), item)));
        }
        (!items.is_empty()).then_some(items)
    }

    fn call(&mut self, block: &Value) -> Option<Item> {
        let id = block.get("id")?.as_str()?.to_string();
        let name = block.get("name")?.as_str()?.to_string();
        let input = block.get("input").cloned().unwrap_or(Value::Null);
        let text = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default();
        let mut item = match name.as_str() {
            "Task" | "Agent" => Item::Subagent {
                agent: id.clone(),
                title: one_line(text("description")),
                prompt: text("prompt").to_string(),
            },
            _ => Item::call(&id, &name, self.inside(&title(&input))),
        };
        if let Item::Call { args, .. } = &mut item
            && name == "mcp__lockbook__request_access"
        {
            *args = input.clone();
        }
        self.calls.insert(id, Called { name, input });
        Some(item)
    }

    fn user(&mut self, frame: &Value) -> Option<Vec<(Option<String>, Item)>> {
        let agent = agent(frame);
        let blocks = frame.pointer("/message/content")?.as_array()?;
        let results: Vec<&Value> = blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
            .collect();
        // Claude Code's own account of a result, there when the frame carries just the one
        let own = frame
            .get("tool_use_result")
            .filter(|_| results.len() == 1)
            .unwrap_or(&Value::Null);
        let mut items = Vec::new();
        for block in results {
            let Some(call) = block.get("tool_use_id").and_then(Value::as_str) else { continue };
            let ok = block.get("is_error").and_then(Value::as_bool) != Some(true);
            if own.get("status").and_then(Value::as_str) == Some("async_launched") {
                continue;
            }
            if ok && own.get("backgroundTaskId").is_some_and(Value::is_string) {
                continue;
            }
            let ours = self
                .calls
                .get(call)
                .and_then(|called| called.name.strip_prefix("mcp__")?.strip_prefix(TOOLS))
                .is_some_and(|tool| tool.starts_with("__"));
            if agent.is_none() && !ours {
                let shown = shown(call, block.get("content").unwrap_or(&Value::Null));
                self.shots.extend(shown);
            }
            let said = said(block.get("content").unwrap_or(&Value::Null));
            let detail = match self.calls.remove(call) {
                Some(called) => self.detail(&called, ok, &said, own),
                None => Detail::None,
            };
            items.push((agent.clone(), Item::Result { call: call.to_string(), ok, detail }));
        }
        (!items.is_empty()).then_some(items)
    }

    fn detail(&self, called: &Called, ok: bool, said: &str, own: &Value) -> Detail {
        let input = |key: &str| {
            let value = called.input.get(key).and_then(Value::as_str);
            value.unwrap_or_default()
        };
        match called.name.as_str() {
            "Bash" => {
                let (output, clipped) = tail(said, OUTPUT_MAX);
                Detail::Command { command: input("command").to_string(), output, clipped }
            }
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" if ok => {
                let path = match input("file_path") {
                    "" => input("notebook_path"),
                    path => path,
                };
                let (patch, mut added, removed) = patch(own);
                if patch.is_empty() && called.name == "Write" {
                    added = input("content").lines().count() as u32;
                }
                let (patch, clipped) = head(&patch, PATCH_MAX);
                Detail::Diff { path: self.inside(path), added, removed, patch, clipped }
            }
            "Task" | "Agent" => {
                // what the session is handed wraps the report in notes of Claude Code's own;
                // its own account of the result has the subagent's words alone
                let own = self::said(own.get("content").unwrap_or(&Value::Null));
                text(if own.trim().is_empty() { said } else { &own }, REPORT_MAX)
            }
            _ if !ok => text(said, TEXT_MAX),
            _ => Detail::None,
        }
    }

    fn shots(&mut self) -> Vec<Shot> {
        std::mem::take(&mut self.shots)
    }

    fn finished(&mut self, call: &str, output: &str) -> Option<Detail> {
        let called = self.calls.remove(call)?;
        let command = called.input.get("command").and_then(Value::as_str);
        let (output, clipped) = tail(output, OUTPUT_MAX);
        Some(Detail::Command { command: command.unwrap_or_default().to_string(), output, clipped })
    }

    /// `path` from the folder the session works in, where it's inside it.
    fn inside(&self, path: &str) -> String {
        path.strip_prefix(&self.cwd)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|_| !self.cwd.is_empty())
            .unwrap_or(path)
            .to_string()
    }
}

pub(crate) fn ending(path: &Path) -> String {
    let read = || {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(4 * OUTPUT_MAX as u64)))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        std::io::Result::Ok(bytes)
    };
    String::from_utf8_lossy(&read().unwrap_or_default()).into_owned()
}

pub(crate) fn report(summary: &str) -> Detail {
    text(summary, REPORT_MAX)
}

fn text(text: &str, max: usize) -> Detail {
    let (text, clipped) = head(text, max);
    Detail::Text { text, clipped }
}

pub(crate) fn summary(summary: &str) -> Option<String> {
    let (text, _) = head(summary, TEXT_MAX);
    Some(text).filter(|text| !text.is_empty())
}

fn task(frame: &Value) -> Option<TaskBegan> {
    let text = |key: &str| frame.get(key).and_then(Value::as_str);
    let runs = match text("task_type") {
        Some("local_bash") => TaskKind::Command,
        Some("local_agent") | Some("remote_agent") => TaskKind::Agent,
        _ => TaskKind::Other,
    };
    Some(TaskBegan {
        task: text("task_id")?.to_string(),
        call: text("tool_use_id").map(str::to_string),
        runs,
        title: one_line(text("description").unwrap_or_default()),
        background: frame.get("is_backgrounded").and_then(Value::as_bool) == Some(true),
    })
}

/// The subagent a frame is from, by the call that began it.
fn agent(frame: &Value) -> Option<String> {
    frame
        .get("parent_tool_use_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The one argument that says what a tool call was about, on a line.
pub(crate) fn title(input: &Value) -> String {
    const KEYS: [&str; 10] = [
        "file_path",
        "notebook_path",
        "command",
        "pattern",
        "query",
        "url",
        "path",
        "description",
        "prompt",
        "skill",
    ];
    let value = KEYS
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .unwrap_or_default();
    one_line(value)
}

pub(crate) fn one_line(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    let mut line: String = first.chars().take(200).collect();
    if line.len() < text.trim_end().len() {
        line.push('…');
    }
    line
}

/// What a tool result said: its text, or the text parts of it.
fn said(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn shown(call: &str, content: &Value) -> Vec<Shot> {
    let parts = content.as_array().map(Vec::as_slice).unwrap_or_default();
    let shot = |part: &Value| {
        let text = |at: &str| part.pointer(at).and_then(Value::as_str);
        if text("/type") != Some("image") || text("/source/type") != Some("base64") {
            return None;
        }
        let extension = match text("/source/media_type")? {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => return None,
        };
        Some(Shot { call: call.to_string(), extension, data: text("/source/data")?.to_string() })
    };
    parts.iter().filter_map(shot).take(SHOTS_MAX).collect()
}

/// The patch Claude Code reports for an edit, with the lines it added and took away.
fn patch(own: &Value) -> (String, u32, u32) {
    let hunks = own.get("structuredPatch").and_then(Value::as_array);
    let (mut patch, mut added, mut removed) = (String::new(), 0, 0);
    for hunk in hunks.into_iter().flatten() {
        let at = |key: &str| hunk.get(key).and_then(Value::as_u64).unwrap_or_default();
        patch.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            at("oldStart"),
            at("oldLines"),
            at("newStart"),
            at("newLines")
        ));
        let lines = hunk.get("lines").and_then(Value::as_array);
        for line in lines.into_iter().flatten().filter_map(Value::as_str) {
            added += u32::from(line.starts_with('+'));
            removed += u32::from(line.starts_with('-'));
            patch.push_str(line);
            patch.push('\n');
        }
    }
    (patch, added, removed)
}

/// The first `max` characters of `text`, and whether that left any out.
pub(crate) fn head(text: &str, max: usize) -> (String, bool) {
    let text = text.trim();
    let kept: String = text.chars().take(max).collect();
    let clipped = kept.len() < text.len();
    (kept, clipped)
}

/// The last `max` characters of `text`, and whether that left any out.
pub(crate) fn tail(text: &str, max: usize) -> (String, bool) {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(max);
    (text.chars().skip(skip).collect(), skip > 0)
}

fn stream(frame: &Value) -> Option<Stream> {
    // a subagent's reply isn't the session's
    if !frame.get("parent_tool_use_id").is_none_or(Value::is_null) {
        return None;
    }
    let event = frame.get("event")?;
    let text = |at: &str| event.pointer(at).and_then(Value::as_str);
    match text("/type")? {
        "content_block_start" => match text("/content_block/type")? {
            "thinking" => Some(Stream::Begin { thinking: true }),
            "text" => Some(Stream::Begin { thinking: false }),
            _ => None,
        },
        "content_block_delta" => match text("/delta/type")? {
            "thinking_delta" => text("/delta/thinking").map(|more| Stream::More(more.into())),
            "text_delta" => text("/delta/text").map(|more| Stream::More(more.into())),
            _ => None,
        },
        "content_block_stop" => Some(Stream::End),
        _ => None,
    }
}

/// The Claude Code on this device: on the `PATH`, or where its installers put it. An app opened
/// from a desktop doesn't get the `PATH` a shell would.
pub fn find() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let installed = [".local/bin/claude", ".claude/local/claude", ".npm-global/bin/claude"]
        .iter()
        .filter_map(|at| Some(home.as_ref()?.join(at)));
    let shared = ["/opt/homebrew/bin/claude", "/usr/local/bin/claude"]
        .iter()
        .map(PathBuf::from);
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join("claude"));
    on_path
        .chain(installed)
        .chain(shared)
        .find(|at| at.is_file())
        .unwrap_or_else(|| "claude".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn import() -> Import {
        let mut import = Import::default();
        let init = json!({"type": "system", "subtype": "init", "session_id": "s", "cwd": "/w"});
        assert_eq!(
            import.frame(&init.to_string()),
            Frame::Init { session: "s".into(), cwd: "/w".into() }
        );
        import
    }

    fn items(import: &mut Import, frame: Value) -> Vec<(Option<String>, Item)> {
        match import.frame(&frame.to_string()) {
            Frame::Items(items) => items,
            other => panic!("not items: {other:?}"),
        }
    }

    fn assistant(parent: Option<&str>, content: Value) -> Value {
        json!({"type": "assistant", "parent_tool_use_id": parent,
            "message": {"model": "claude-haiku-5-5", "content": content}})
    }

    fn result(parent: Option<&str>, call: &str, content: &str, error: bool, own: Value) -> Value {
        json!({"type": "user", "parent_tool_use_id": parent, "tool_use_result": own,
            "message": {"content": [{"type": "tool_result", "tool_use_id": call,
                "content": content, "is_error": error}]}})
    }

    #[test]
    fn reads_what_the_agent_thought_said_and_called() {
        let mut import = import();
        let read = items(
            &mut import,
            assistant(
                None,
                json!([
                    {"type": "thinking", "thinking": " hm \n"},
                    {"type": "thinking", "thinking": ""},
                    {"type": "text", "text": "I'll look."},
                    {"type": "tool_use", "id": "t1", "name": "Read",
                        "input": {"file_path": "/w/src/lib.rs"}},
                ]),
            ),
        );
        let said = Item::Said { text: "I'll look.".into(), model: "claude-haiku-5-5".into() };
        let call = Item::call("t1", "Read", "src/lib.rs");
        assert_eq!(
            read,
            vec![(None, Item::Thought { text: "hm".into() }), (None, said), (None, call)]
        );
        // a read's result is the file, which the thread has no use for
        let done = items(&mut import, result(None, "t1", "1\tfn main", false, json!({})));
        let kept = Item::Result { call: "t1".into(), ok: true, detail: Detail::None };
        assert_eq!(done, vec![(None, kept)]);
    }

    #[test]
    fn keeps_lockbook_access_requests_for_the_approval_prompt() {
        let input = json!({"path": "/plans/", "reason": "update the plan", "write": true});
        let call = json!([{"type": "tool_use", "id": "t1", "name": "mcp__lockbook__request_access",
            "input": input}]);
        let called = items(&mut import(), assistant(None, call));
        let [(None, Item::Call { args, .. })] = called.as_slice() else { panic!() };
        assert_eq!(args, &input);
    }

    #[test]
    fn a_picture_read_from_the_vault_is_not_kept_again() {
        let mut import = import();
        let picture = json!([{"type": "image",
            "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]);
        for (name, kept) in [("mcp__lockbook__read", 0), ("mcp__lockbook_admin__read", 1)] {
            let call = json!([{"type": "tool_use", "id": "t1", "name": name, "input": {}}]);
            items(&mut import, assistant(None, call));
            let done = json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": picture}]}});
            import.frame(&done.to_string());
            assert_eq!(import.shots().len(), kept, "{name}");
        }
    }

    #[test]
    fn a_command_keeps_the_end_of_what_it_printed() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Bash",
            "input": {"command": "cargo test\necho done"}}]);
        let called = items(&mut import, assistant(None, call));
        let title = Item::call("t1", "Bash", "cargo test…");
        assert_eq!(called, vec![(None, title)]);

        let long = format!("{}the verdict", "x".repeat(OUTPUT_MAX));
        let done = items(&mut import, result(None, "t1", &long, true, json!({})));
        let [
            (
                None,
                Item::Result {
                    ok: false,
                    detail: Detail::Command { command, output, clipped },
                    ..
                },
            ),
        ] = &done[..]
        else {
            panic!("not a command's result: {done:?}")
        };
        assert_eq!(command, "cargo test\necho done");
        assert!(output.ends_with("the verdict") && output.chars().count() == OUTPUT_MAX);
        assert!(clipped);
    }

    #[test]
    fn an_edit_keeps_its_patch_and_counts() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Edit",
            "input": {"file_path": "/w/notes.txt", "old_string": "two", "new_string": "2"}}]);
        items(&mut import, assistant(None, call));
        let own = json!({"structuredPatch": [{"oldStart": 1, "oldLines": 3, "newStart": 1,
            "newLines": 4, "lines": [" one", "-two", "+2", "+2.5", " three"]}]});
        let done = items(&mut import, result(None, "t1", "updated", false, own));
        let detail = Detail::Diff {
            path: "notes.txt".into(),
            added: 2,
            removed: 1,
            patch: "@@ -1,3 +1,4 @@\n one\n-two\n+2\n+2.5\n three".into(),
            clipped: false,
        };
        assert_eq!(done, vec![(None, Item::Result { call: "t1".into(), ok: true, detail })]);
    }

    #[test]
    fn a_new_file_counts_the_lines_written() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Write",
            "input": {"file_path": "/elsewhere/a.txt", "content": "a\nb\nc\n"}}]);
        items(&mut import, assistant(None, call));
        let own = json!({"type": "create", "structuredPatch": []});
        let done = items(&mut import, result(None, "t1", "created", false, own));
        let [(_, Item::Result { detail: Detail::Diff { path, added: 3, removed: 0, .. }, .. })] =
            &done[..]
        else {
            panic!("not a new file's result: {done:?}")
        };
        assert_eq!(path, "/elsewhere/a.txt");
    }

    #[test]
    fn a_failure_keeps_why() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Edit",
            "input": {"file_path": "/w/a.txt"}}]);
        items(&mut import, assistant(None, call));
        let done = items(&mut import, result(None, "t1", "String not found", true, json!(null)));
        let detail = Detail::Text { text: "String not found".into(), clipped: false };
        assert_eq!(done, vec![(None, Item::Result { call: "t1".into(), ok: false, detail })]);
    }

    #[test]
    fn a_subagent_is_its_own_item_and_its_work_is_marked_as_its() {
        let mut import = import();
        let call = |id: &str, name: &str| {
            json!([{"type": "tool_use", "id": id, "name": name,
                "input": {"description": "Find the race", "prompt": "Look in sync."}}])
        };
        let began = items(&mut import, assistant(None, call("t1", "Agent")));
        let subagent = Item::Subagent {
            agent: "t1".into(),
            title: "Find the race".into(),
            prompt: "Look in sync.".into(),
        };
        assert_eq!(began, vec![(None, subagent)]);

        let inner =
            items(&mut import, assistant(Some("t1"), json!([{"type": "text", "text": "x"}])));
        assert_eq!(inner[0].0.as_deref(), Some("t1"));

        // the session is handed the report inside notes of Claude Code's own, which aren't it
        let handed = "[Subagent hand-back] The report follows:\n  It's in claim().\nagentId: a1 \
                      (use SendMessage to continue this agent)\n<usage>tool_uses: 1</usage>";
        let report = json!({"type": "user", "parent_tool_use_id": null,
            "tool_use_result": {"status": "completed", "agentId": "a1",
                "content": [{"type": "text", "text": "It's in claim()."}]},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "t1",
                "content": [{"type": "text", "text": handed}]}]}});
        let detail = Detail::Text { text: "It's in claim().".into(), clipped: false };
        assert_eq!(
            items(&mut import, report),
            vec![(None, Item::Result { call: "t1".into(), ok: true, detail })]
        );

        // where Claude Code gives no account of its own, what was handed back is the report
        items(&mut import, assistant(None, call("t2", "Task")));
        let detail = Detail::Text { text: "Nothing found.".into(), clipped: false };
        assert_eq!(
            items(&mut import, result(None, "t2", "Nothing found.", false, json!(null))),
            vec![(None, Item::Result { call: "t2".into(), ok: true, detail })]
        );
    }

    #[test]
    fn reads_how_the_turn_came_out_and_skips_the_rest() {
        let mut import = import();
        let result = json!({"type": "result", "is_error": true, "result": "nope"});
        let turned = |text: &str, aborted, messages| {
            Frame::Result(Turned { is_error: true, text: Some(text.into()), aborted, messages })
        };
        assert_eq!(import.frame(&result.to_string()), turned("nope", false, vec![]));
        // a turn that couldn't begin, as when the session to resume is gone
        let unrun = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "errors": ["No conversation found with session ID: s"],
            "startup_failure_reason": "resume_target_not_found"});
        let why = "No conversation found with session ID: s";
        assert_eq!(import.frame(&unrun.to_string()), turned(why, false, vec![]));
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let stopped = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "errors": ["cut short"], "terminal_reason": "aborted_streaming",
            "user_message_uuid": first, "user_message_uuids": [first, second]});
        assert_eq!(
            import.frame(&stopped.to_string()),
            turned("cut short", true, vec![first, second])
        );
        let compacted = json!({"type": "system", "subtype": "compact_boundary",
            "compact_metadata": {"trigger": "auto", "pre_tokens": 90000}});
        assert_eq!(
            import.frame(&compacted.to_string()),
            Frame::Items(vec![(None, Item::Compacted { before: Some(90000) })])
        );
        let filler = json!({"type": "assistant", "message": {"model": "<synthetic>",
            "content": [{"type": "text", "text": "No response requested."}]}});
        assert_eq!(import.frame(&filler.to_string()), Frame::Other);
        // a prompt, as Claude Code echoes it
        let prompt = json!({"type": "user", "message": {"content": "hi"}});
        assert_eq!(import.frame(&prompt.to_string()), Frame::Other);
        assert_eq!(import.frame("{\"type\":\"rate_limit_event\"}"), Frame::Other);
        assert_eq!(import.frame("not json"), Frame::Other);
    }

    #[test]
    fn reads_which_message_is_being_worked_on() {
        let mut import = import();
        let message = Uuid::new_v4();
        let lifecycle = |state: &str| {
            json!({"type": "command_lifecycle", "command_uuid": message, "state": state})
                .to_string()
        };
        assert_eq!(
            import.frame(&lifecycle("started")),
            Frame::Message { message, state: Lifecycle::Started }
        );
        assert_eq!(
            import.frame(&lifecycle("cancelled")),
            Frame::Message { message, state: Lifecycle::Cancelled }
        );
        assert_eq!(import.frame(&lifecycle("requeued")), Frame::Other);
    }

    #[test]
    fn reads_work_left_running_behind_a_turn() {
        let mut import = import();
        let began = json!({"type": "system", "subtype": "task_started", "task_id": "b1",
            "tool_use_id": "t1", "description": "Sleep then echo", "is_backgrounded": true,
            "task_type": "local_bash"});
        let task = TaskBegan {
            task: "b1".into(),
            call: Some("t1".into()),
            runs: TaskKind::Command,
            title: "Sleep then echo".into(),
            background: true,
        };
        assert_eq!(import.frame(&began.to_string()), Frame::TaskBegan(task.clone()));
        let inner = json!({"type": "system", "subtype": "task_started", "task_id": "b2",
            "owned_by_subagent": true, "is_backgrounded": false, "task_type": "local_bash"});
        assert_eq!(import.frame(&inner.to_string()), Frame::Other);

        let listed = json!({"type": "system", "subtype": "background_tasks_changed",
            "tasks": [{"task_id": "b1", "task_type": "local_bash",
                "description": "Sleep then echo"}]});
        assert_eq!(
            import.frame(&listed.to_string()),
            Frame::Tasks(vec![TaskBegan { call: None, ..task }])
        );

        let ended = json!({"type": "system", "subtype": "task_notification", "task_id": "a1",
            "tool_use_id": "t2", "status": "completed", "summary": "It's in claim().",
            "summary_is_report": true, "output_file": "/tmp/a1.output"});
        assert_eq!(
            import.frame(&ended.to_string()),
            Frame::TaskEnded(TaskEnded {
                task: "a1".into(),
                call: Some("t2".into()),
                status: TaskStatus::Done,
                summary: "It's in claim().".into(),
                report: true,
                output: Some("/tmp/a1.output".into()),
            })
        );
    }

    #[test]
    fn a_command_left_running_has_no_result_until_it_ends() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Bash",
            "input": {"command": "cargo watch", "run_in_background": true}}]);
        items(&mut import, assistant(None, call));
        let launched = json!({"stdout": "", "stderr": "", "backgroundTaskId": "b1"});
        let said = "Command running in background with ID: b1.";
        let frame = result(None, "t1", said, false, launched).to_string();
        assert_eq!(import.frame(&frame), Frame::Other);
        assert_eq!(
            import.finished("t1", "built\n"),
            Some(Detail::Command {
                command: "cargo watch".into(),
                output: "built".into(),
                clipped: false
            })
        );
        assert_eq!(import.finished("t1", ""), None);
    }

    #[test]
    fn an_agent_left_running_has_no_result_until_it_reports() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Agent",
            "input": {"description": "Find the race", "prompt": "Look in sync."}}]);
        items(&mut import, assistant(None, call));
        let launched = json!({"isAsync": true, "status": "async_launched", "agentId": "a1"});
        let frame = result(None, "t1", "Async agent launched successfully.", false, launched);
        assert_eq!(import.frame(&frame.to_string()), Frame::Other);
    }

    #[test]
    fn reads_the_reply_as_it_is_written() {
        let mut import = import();
        let mut event = |event: Value| {
            import.frame(
                &json!({"type": "stream_event", "parent_tool_use_id": null, "event": event})
                    .to_string(),
            )
        };
        let begin =
            event(json!({"type": "content_block_start", "content_block": {"type": "thinking"}}));
        assert_eq!(begin, Frame::Stream(Stream::Begin { thinking: true }));
        let more = event(
            json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}}),
        );
        assert_eq!(more, Frame::Stream(Stream::More("hi".into())));
        assert_eq!(event(json!({"type": "content_block_stop"})), Frame::Stream(Stream::End));
        // a tool call's arguments and a subagent's reply aren't the session's words
        let args =
            event(json!({"type": "content_block_delta", "delta": {"type": "input_json_delta"}}));
        assert_eq!(args, Frame::Other);
        let sub = json!({"type": "stream_event", "parent_tool_use_id": "toolu_1",
            "event": {"type": "content_block_stop"}});
        assert_eq!(import.frame(&sub.to_string()), Frame::Other);
    }

    #[test]
    fn updates_come_from_the_channel_claude_code_was_told_to_follow() {
        let dir = std::env::temp_dir().join(format!("lb-claude-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        assert_eq!(chosen(&settings), "latest");
        std::fs::write(&settings, r#"{"autoUpdatesChannel": "stable"}"#).unwrap();
        assert_eq!(chosen(&settings), "stable");
        std::fs::write(&settings, r#"{"autoUpdatesChannel": "latest"}"#).unwrap();
        assert_eq!(chosen(&settings), "latest");
        std::fs::write(&settings, "not settings").unwrap();
        assert_eq!(chosen(&settings), "latest");
    }

    #[test]
    fn the_newest_model_of_each_family_is_offered_under_its_alias() {
        let entry =
            |value: &str, resolved: &str| json!({"value": value, "resolvedModel": resolved});
        let named = |listed: &[Value]| -> Vec<(String, String)> {
            let models = offered(listed, None).into_iter();
            models.map(|model| (model.id, model.name)).collect()
        };
        let own = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
            let rows = rows.iter();
            rows.map(|(id, name)| (id.to_string(), name.to_string()))
                .collect()
        };
        let signed_in = [
            entry("default", "claude-opus-5-6"),
            entry("opus", "claude-opus-5-6"),
            entry("claude-opus-5-5", "claude-opus-5-5"),
            entry("claude-fable-5", "claude-fable-5"),
            entry("claude-fable-5-2", "claude-fable-5-2"),
            entry("claude-fable-5-1", "claude-fable-5-1"),
            entry("sonnet", "claude-sonnet-5-6"),
            entry("claude-haiku-4-5-20251001", "claude-haiku-4-5-20251001"),
            entry("haiku", "claude-haiku-5-5"),
        ];
        let expected = own(&[
            ("fable", "Fable 5.2"),
            ("opus", "Opus 5.6"),
            ("sonnet", "Sonnet 5.6"),
            ("haiku", "Haiku 5.5"),
            ("default", "Default (Opus 5.6)"),
        ]);
        assert_eq!(named(&signed_in), expected);

        let sparse = [
            entry("claude-haiku-4-5-20251001", "claude-haiku-4-5-20251001"),
            entry("sonnet[1m]", "claude-sonnet-5-6[1m]"),
            entry("custom", "my-proxy-model"),
            json!({"displayName": "No value"}),
        ];
        assert_eq!(named(&sparse), own(&[("haiku", "Haiku 4.5")]));
    }

    fn asks(import: &mut Import, tool: &str, input: Value) -> Approval {
        let frame = json!({"type": "control_request", "request_id": "r1",
            "request": {"subtype": "can_use_tool", "tool_name": tool, "tool_use_id": "t1",
                "description": "a.txt", "input": input}});
        match import.frame(&frame.to_string()) {
            Frame::Approval(approval) => approval,
            other => panic!("not an approval: {other:?}"),
        }
    }

    #[test]
    fn a_command_asks_with_what_it_runs_and_why() {
        let input = json!({"command": "touch a", "description": "Make a", "timeout": 2000});
        let asked = asks(&mut import(), "Bash", input);
        assert_eq!((asked.id.as_str(), asked.call.as_str()), ("r1", "t1"));
        assert_eq!(asked.command.as_deref(), Some("touch a"));
        assert_eq!(asked.reason.as_deref(), Some("Make a"));
    }

    #[test]
    fn whatever_else_a_tool_is_given_is_shown() {
        let input = json!({"file_path": "/w/a.txt", "old_string": "hi\nbye", "new_string": "yo",
            "replace_all": false});
        let asked = asks(&mut import(), "Edit", input);
        let shown =
            "Edit\nfile_path: /w/a.txt\nold_string:\nhi\nbye\nnew_string: yo\nreplace_all: false";
        assert_eq!((asked.asks.as_str(), asked.command, asked.reason), (shown, None, None));

        let input = json!({"command": "touch a", "dangerouslyDisableSandbox": true});
        let asked = asks(&mut import(), "Bash", input);
        assert_eq!(asked.asks, "Bash\ncommand: touch a\ndangerouslyDisableSandbox: true");
        assert_eq!(asked.command, None);
    }

    #[test]
    fn a_withdrawn_request_is_resolved_once() {
        let mut import = import();
        asks(&mut import, "Bash", json!({"command": "touch a"}));
        let cancel = json!({"type": "control_cancel_request", "request_id": "r1"}).to_string();
        assert_eq!(import.frame(&cancel), Frame::Resolved("r1".into()));
        assert_eq!(import.frame(&cancel), Frame::Other);
    }

    #[test]
    fn the_default_is_named_for_the_model_that_will_run() {
        let listed = [
            json!({"value": "default", "resolvedModel": "claude-opus-5-6", "description": "O"}),
            json!({"value": "claude-fable-5-2", "resolvedModel": "claude-fable-5-2",
                "description": "F"}),
        ];
        let default = |applied: Option<&str>| {
            let model = offered(&listed, applied).pop().unwrap();
            assert!(model.default);
            (model.id, model.name, model.description)
        };
        let row = |name: &str, description: Option<&str>| {
            ("default".to_string(), name.to_string(), description.map(str::to_string))
        };
        assert_eq!(default(Some("claude-fable-5-2")), row("Default (Fable 5.2)", Some("F")));
        assert_eq!(default(Some("claude-opus-5-6")), row("Default (Opus 5.6)", Some("O")));
        assert_eq!(default(Some("claude-sonnet-5-6[1m]")), row("Default (Sonnet 5.6)", None));
        assert_eq!(default(None), row("Default (Opus 5.6)", Some("O")));
    }
}
