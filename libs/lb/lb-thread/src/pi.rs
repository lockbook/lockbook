//! Pi's CLI as a persistent RPC (`pi --mode rpc`) child process, and its events read into a
//! thread's own terms.
//!
//! A session is one `pi --mode rpc` process kept alive across turns in [`crate::host`]:
//!
//! - Startup launches `pi --mode rpc` with `--session-id` (new) or `--session` (resume), plus
//!   `--model` and `--thinking` where set, and runs a `get_state` handshake to verify startup and
//!   confirm the session id.
//! - Each user turn sends `{"type":"prompt", ...}` (with optional base64 `images`) and streams
//!   `message_update`, `message_end`, `tool_execution_end`, and `agent_end` events.
//! - Stopping a turn sends `{"type":"abort"}`, which ends any running bash command cleanly and
//!   keeps the Pi process alive for subsequent turns.
//! - Pi asks leave for nothing: it has no permission modes, and a turn runs commands and edits
//!   files however the thread is set.
//!
//! Checked against `pi 1.8.0`.

use crate::Error;
use crate::claude::{self, OUTPUT_MAX, PATCH_MAX, TEXT_MAX, head, tail};
use crate::harness::{
    Frame, Lifecycle, Picture, Session, Shot, Spawn, Stream, Turned, on_this_device,
};
use crate::process::Process;
use lb_rs::model::thread::{Detail, Item};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use uuid::Uuid;

pub(crate) const HARNESS: &str = "pi";

const SHAKE: Duration = Duration::from_secs(60);

pub(crate) struct Running {
    process: Process,
    outbox: Option<UnboundedSender<String>>,
    stdout: Lines<BufReader<ChildStdout>>,
    session: String,
    cwd: String,
    roots: Vec<String>,
    fresh: bool,
    inited: bool,
    asked: u64,
    active: Option<Active>,
    held: VecDeque<Queued>,
    calls: HashMap<String, Value>,
    failed: Option<String>,
    aborted: bool,
    ready: VecDeque<Frame>,
}

struct Active {
    rpc_id: String,
    stopping: bool,
}

struct Queued {
    id: Uuid,
    text: String,
    images: Vec<Value>,
}

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
    if !spawn.dir.is_dir() {
        return Err(Error::Harness(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let (fresh, requested_id) = match spawn.session {
        Session::New(id) => (true, id.to_string()),
        Session::Resume(id) => (false, id.to_string()),
        Session::Fork { .. } => {
            return Err(Error::Harness("Pi doesn't support rewinding a session in place.".into()));
        }
    };
    let program = spawn.opts.program_for(crate::Harness::Pi).to_path_buf();
    let mut command = Command::new(&program);
    command.current_dir(spawn.dir).args(["--mode", "rpc"]);
    match spawn.session {
        Session::New(id) => {
            command.args(["--session-id", id]);
        }
        Session::Resume(id) => {
            command.args(["--session", id]);
        }
        Session::Fork { .. } => unreachable!(),
    }
    if let Some(model) = spawn.model {
        command.args(["--model", model]);
    }
    if let Some(effort) = spawn.effort {
        command.args(["--thinking", effort]);
    }

    let mut running = start(command, &program, spawn.dir, fresh, requested_id)?;
    match running.begin().await {
        Ok(()) => Ok(running),
        Err(err) => {
            let stderr = running.finish(Duration::ZERO).await;
            let left = tail(&stderr, 2_000).0;
            Err(match err {
                Error::Harness(why) if why.is_empty() && !left.is_empty() => Error::Harness(left),
                Error::Harness(why) if why.is_empty() => {
                    Error::Harness("Pi exited before the turn began.".into())
                }
                err => err,
            })
        }
    }
}

fn start(
    command: Command, program: &Path, dir: &Path, fresh: bool, requested_id: String,
) -> Result<Running, Error> {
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
        process,
        outbox: Some(outbox),
        stdout: BufReader::new(stdout).lines(),
        session: requested_id,
        cwd: given,
        roots,
        fresh,
        inited: false,
        asked: 0,
        active: None,
        held: VecDeque::new(),
        calls: HashMap::new(),
        failed: None,
        aborted: false,
        ready: VecDeque::new(),
    })
}

impl Running {
    async fn begin(&mut self) -> Result<(), Error> {
        let id = self.next_id();
        self.send(json!({ "type": "get_state", "id": id }));
        let answered = async {
            loop {
                let Some(line) = self.stdout.next_line().await? else { return Ok(None) };
                let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                if event.get("type").and_then(Value::as_str) == Some("response")
                    && event.get("id").and_then(Value::as_str) == Some(id.as_str())
                {
                    return Ok(Some(event));
                }
            }
        };
        let answered: std::io::Result<Option<Value>> =
            match tokio::time::timeout(SHAKE, answered).await {
                Ok(answered) => answered,
                Err(_) => return Err(Error::Harness("Pi didn't answer get_state".into())),
            };
        let Some(event) = answered? else { return Err(Error::Harness(String::new())) };
        if event.get("success").and_then(Value::as_bool) != Some(true) {
            let why = event
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Pi refused get_state");
            return Err(Error::Harness(why.to_string()));
        }
        if let Some(session_id) = event.pointer("/data/sessionId").and_then(Value::as_str)
            && !session_id.is_empty()
        {
            self.session = session_id.to_string();
        }
        Ok(())
    }

    fn next_id(&mut self) -> String {
        self.asked += 1;
        format!("lb-{}", self.asked)
    }

    fn send(&mut self, message: Value) -> bool {
        let mut line = message.to_string();
        line.push('\n');
        self.outbox
            .as_ref()
            .is_some_and(|outbox| outbox.send(line).is_ok())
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
            return Err(Error::Harness("Pi is no longer listening".into()));
        }
        let images: Vec<Value> = pictures
            .iter()
            .map(|p| json!({ "type": "image", "data": p.data, "mimeType": p.media }))
            .collect();
        let queued = Queued { id: message, text: text.to_string(), images };
        if self.active.is_some() {
            self.held.push_back(queued);
            return Ok(());
        }
        self.start_prompt(queued);
        Ok(())
    }

    fn start_prompt(&mut self, msg: Queued) {
        let rpc_id = self.next_id();
        let mut payload = json!({
            "type": "prompt",
            "id": rpc_id,
            "message": msg.text,
        });
        if !msg.images.is_empty() {
            payload["images"] = Value::Array(msg.images);
        }
        self.send(payload);
        self.active = Some(Active { rpc_id, stopping: false });
        self.failed = None;
        self.aborted = false;
        self.ready
            .push_back(Frame::Message { message: msg.id, state: Lifecycle::Started });
        if !self.inited {
            self.inited = true;
            self.ready
                .push_back(Frame::Init { session: self.session.clone(), cwd: self.cwd.clone() });
        }
    }

    pub(crate) fn send_now(&mut self) -> bool {
        if self.active.is_none() || self.held.is_empty() {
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
        if let Some(active) = &mut self.active {
            active.stopping = true;
            let id = self.next_id();
            self.send(json!({ "type": "abort", "id": id }));
            return Ok(());
        }
        if cancelled { Ok(()) } else { Err(Error::Harness("Pi isn't working on anything".into())) }
    }

    pub(crate) fn unsend(&mut self, message: Uuid) {
        if let Some(at) = self.held.iter().position(|queued| queued.id == message) {
            self.held.remove(at);
            self.ready
                .push_back(Frame::Message { message, state: Lifecycle::Cancelled });
        }
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        Vec::new()
    }

    pub(crate) async fn finish(mut self, grace: Duration) -> String {
        self.outbox.take();
        self.process.finish(grace).await
    }

    fn read(&mut self, line: &str) {
        let Ok(event) = serde_json::from_str::<Value>(line) else { return };
        let text = |at: &str| event.pointer(at).and_then(Value::as_str);
        match text("/type") {
            Some("response") => {
                if text("/command") == Some("prompt")
                    && event.get("success").and_then(Value::as_bool) == Some(false)
                    && self
                        .active
                        .as_ref()
                        .is_some_and(|a| text("/id") == Some(a.rpc_id.as_str()))
                {
                    let why = text("/error")
                        .unwrap_or("Pi refused the prompt")
                        .to_string();
                    self.active = None;
                    self.calls.clear();
                    self.ready.push_back(Frame::Result(Turned {
                        is_error: true,
                        text: Some(why),
                        aborted: false,
                        messages: Vec::new(),
                    }));
                    if let Some(next) = self.held.pop_front() {
                        self.start_prompt(next);
                    }
                }
            }
            Some("message_update") => {
                let part = match text("/assistantMessageEvent/type") {
                    Some("thinking_start") => Stream::Begin { thinking: true },
                    Some("text_start") => Stream::Begin { thinking: false },
                    Some("thinking_delta" | "text_delta") => Stream::More(
                        text("/assistantMessageEvent/delta")
                            .unwrap_or_default()
                            .into(),
                    ),
                    Some("thinking_end" | "text_end") => Stream::End,
                    _ => return,
                };
                self.ready.push_back(Frame::Stream(part));
            }
            Some("message_end") if text("/message/role") == Some("assistant") => {
                // an answer that came after one that didn't is Pi having tried again
                match text("/message/stopReason") {
                    Some("aborted") => {
                        self.aborted = true;
                        self.failed = None;
                    }
                    Some("error") => {
                        self.aborted = false;
                        self.failed = Some(
                            text("/message/errorMessage")
                                .unwrap_or_default()
                                .to_string(),
                        );
                    }
                    _ => {
                        self.aborted = false;
                        self.failed = None;
                    }
                }
                let items = self.assistant(&event["message"]);
                if !items.is_empty() {
                    self.ready.push_back(Frame::Items(items));
                }
            }
            Some("tool_execution_end") => {
                if let Some(item) = self.result(&event) {
                    self.ready.push_back(Frame::Items(vec![(None, item)]));
                }
            }
            // it says so before trying again too
            Some("agent_end")
                if event.get("willRetry").and_then(Value::as_bool) != Some(true)
                    && self.active.is_some() =>
            {
                let active = self.active.take().unwrap();
                self.calls.clear();
                let aborted = active.stopping || self.aborted;
                self.aborted = false;
                let why = self.failed.take();
                let (is_error, text) = if aborted {
                    (false, None)
                } else {
                    (why.is_some(), why.filter(|why| !why.trim().is_empty()))
                };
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
            _ => {}
        }
    }

    fn assistant(&mut self, message: &Value) -> Vec<(Option<String>, Item)> {
        let model = message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let blocks = message.get("content").and_then(Value::as_array);
        let mut items = Vec::new();
        for block in blocks.into_iter().flatten() {
            let text = |key: &str| block.get(key).and_then(Value::as_str);
            let worth = |text: &str| Some(text.trim().to_string()).filter(|text| !text.is_empty());
            let item = match text("type") {
                Some("thinking") => text("thinking")
                    .and_then(worth)
                    .map(|text| Item::Thought { text }),
                Some("text") => text("text")
                    .and_then(worth)
                    .map(|text| Item::Said { text, model: model.to_string() }),
                Some("toolCall") => self.call(block),
                _ => None,
            };
            items.extend(item.map(|item| (None, item)));
        }
        items
    }

    fn call(&mut self, block: &Value) -> Option<Item> {
        let id = block.get("id")?.as_str()?.to_string();
        let name = block.get("name")?.as_str()?.to_string();
        let asked = block.get("arguments").cloned().unwrap_or(Value::Null);
        let title = self.inside(&claude::title(&asked));
        self.calls.insert(id.clone(), asked);
        Some(Item::call(id, name, title))
    }

    /// What came of a call, and what's worth keeping of it.
    fn result(&mut self, event: &Value) -> Option<Item> {
        let call = event.get("toolCallId")?.as_str()?.to_string();
        let ok = event.get("isError").and_then(Value::as_bool) != Some(true);
        let asked = self.calls.remove(&call).unwrap_or(Value::Null);
        let asked = |key: &str| asked.get(key).and_then(Value::as_str);
        let said = |at: &str| event.pointer(at).and_then(Value::as_str);
        let shown = said("/result/content/0/text").unwrap_or_default();

        let detail = if let Some(command) = asked("command") {
            // what the model was shown ends in the exit code where the command failed
            let printed = said("/result/structuredContent/output").unwrap_or(shown);
            let (output, clipped) = tail(printed, OUTPUT_MAX);
            Detail::Command { command: command.to_string(), output, clipped }
        } else if !ok {
            let (text, clipped) = head(shown, TEXT_MAX);
            Detail::Text { text, clipped }
        } else if let Some(patch) = said("/result/details/patch") {
            self.diff(asked("path").unwrap_or_default(), hunks(patch))
        } else if let (Some("write"), Some(written)) =
            (event.get("toolName").and_then(Value::as_str), asked("content"))
        {
            let lines: Vec<String> = written.lines().map(|line| format!("+{line}")).collect();
            let patch = format!("@@ -1,0 +1,{} @@\n{}", lines.len(), lines.join("\n"));
            self.diff(asked("path").unwrap_or_default(), &patch)
        } else {
            Detail::None
        };
        Some(Item::Result { call, ok, detail })
    }

    fn diff(&self, path: &str, patch: &str) -> Detail {
        let marked = |mark: char| {
            let lines = patch.lines().filter(|line| line.starts_with(mark));
            lines.count() as u32
        };
        let (added, removed) = (marked('+'), marked('-'));
        let (patch, clipped) = head(patch, PATCH_MAX);
        Detail::Diff { path: self.inside(path), added, removed, patch, clipped }
    }

    /// `path` from the folder the session works in, where it's inside it.
    fn inside(&self, path: &str) -> String {
        for root in &self.roots {
            if let Some(rest) = path
                .strip_prefix(root.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
            {
                return rest.to_string();
            }
        }
        path.to_string()
    }
}

/// A patch from its first hunk on, without the lines that name its files.
fn hunks(patch: &str) -> &str {
    match patch.find("@@") {
        Some(at) if at == 0 || patch[..at].ends_with('\n') => &patch[at..],
        _ => patch,
    }
}

/// The Pi CLI on this device.
pub(crate) fn find() -> PathBuf {
    on_this_device("pi", &[".local/bin/pi", ".bun/bin/pi", ".npm-global/bin/pi"])
}

/// The models the Pi at `program` is set up with, each as `provider/model`, which is how a turn
/// asks for one. Empty where Pi can't be asked. This runs Pi, and waits for it.
pub fn models(program: &Path) -> Vec<String> {
    let listed = std::process::Command::new(program)
        .arg("--list-models")
        .stdin(std::process::Stdio::null())
        .output();
    match listed {
        Ok(listed) if listed.status.success() => listing(&String::from_utf8_lossy(&listed.stdout)),
        _ => vec![],
    }
}

/// The models in what `pi --list-models` prints: a table, headed, with a model's provider and
/// id first in its row.
fn listing(table: &str) -> Vec<String> {
    let rows = table.lines().skip_while(|row| !row.starts_with("provider"));
    rows.skip(1)
        .filter_map(|row| {
            let mut cells = row.split_whitespace();
            Some(format!("{}/{}", cells.next()?, cells.next()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_running(cwd: &str) -> (Running, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let cmd = Command::new("/usr/bin/true");
        let (process, _stdin, stdout) = Process::spawn(cmd).unwrap();
        let (tx, rx) = unbounded_channel();
        let running = Running {
            process,
            outbox: Some(tx),
            stdout: BufReader::new(stdout).lines(),
            session: "s".into(),
            cwd: cwd.into(),
            roots: vec![cwd.into()],
            fresh: true,
            inited: false,
            asked: 0,
            active: None,
            held: VecDeque::new(),
            calls: HashMap::new(),
            failed: None,
            aborted: false,
            ready: VecDeque::new(),
        };
        (running, rx)
    }

    #[tokio::test]
    async fn the_reply_is_read_as_its_written() {
        let (mut r, _rx) = test_running("/w");
        let part = |said: Value| json!({"type": "message_update", "assistantMessageEvent": said});
        let lines = [
            part(json!({"type": "thinking_start"})),
            part(json!({"type": "thinking_delta", "delta": "hmm"})),
            part(json!({"type": "thinking_end"})),
            part(json!({"type": "text_start"})),
            part(json!({"type": "text_delta", "delta": "hi"})),
            part(json!({"type": "text_end"})),
            part(json!({"type": "toolcall_delta", "delta": "{}"})),
        ];
        for line in lines {
            r.read(&line.to_string());
        }
        let frames: Vec<_> = r.ready.drain(..).collect();
        assert_eq!(
            frames,
            [
                Frame::Stream(Stream::Begin { thinking: true }),
                Frame::Stream(Stream::More("hmm".into())),
                Frame::Stream(Stream::End),
                Frame::Stream(Stream::Begin { thinking: false }),
                Frame::Stream(Stream::More("hi".into())),
                Frame::Stream(Stream::End),
            ]
        );
    }

    #[tokio::test]
    async fn reads_what_the_agent_thought_said_and_ran() {
        let (mut r, _rx) = test_running("/w");
        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "model": "gpt-oss-120b", "stopReason": "toolUse",
                "content": [
                    {"type": "thinking", "thinking": "check it"},
                    {"type": "toolCall", "id": "c1", "name": "bash",
                     "arguments": {"command": "ls"}},
                ],
            }})
            .to_string(),
        );
        r.read(
            &json!({"type": "tool_execution_end", "toolCallId": "c1", "toolName": "bash",
                "isError": false,
                "result": {"content": [{"type": "text", "text": "a.rs\n"}],
                           "structuredContent": {"output": "a.rs\n", "exit_code": 0}}})
            .to_string(),
        );
        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "model": "gpt-oss-120b", "stopReason": "stop",
                "content": [{"type": "text", "text": "a.rs"}],
            }})
            .to_string(),
        );
        let frames: Vec<_> = r.ready.drain(..).collect();
        assert_eq!(
            frames,
            [
                Frame::Items(vec![
                    (None, Item::Thought { text: "check it".into() }),
                    (None, Item::call("c1", "bash", "ls")),
                ]),
                Frame::Items(vec![(
                    None,
                    Item::Result {
                        call: "c1".into(),
                        ok: true,
                        detail: Detail::Command {
                            command: "ls".into(),
                            output: "a.rs".into(),
                            clipped: false,
                        },
                    },
                )]),
                Frame::Items(vec![(
                    None,
                    Item::Said { text: "a.rs".into(), model: "gpt-oss-120b".into() },
                )]),
            ]
        );
    }

    #[tokio::test]
    async fn a_command_that_failed_keeps_what_it_printed_and_another_tool_what_it_said() {
        let (mut r, _rx) = test_running("/w");
        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "model": "m", "stopReason": "toolUse",
                "content": [
                    {"type": "toolCall", "id": "c1", "name": "bash",
                     "arguments": {"command": "false"}},
                    {"type": "toolCall", "id": "c2", "name": "read",
                     "arguments": {"path": "/w/missing"}},
                ],
            }})
            .to_string(),
        );
        r.ready.clear();
        r.read(
            &json!({"type": "tool_execution_end", "toolCallId": "c1", "toolName": "bash",
                "isError": true,
                "result": {"content": [{"type": "text", "text": "boom\n\nCommand exited with code 1"}],
                           "structuredContent": {"output": "boom\n", "exit_code": 1}}})
            .to_string(),
        );
        r.read(
            &json!({"type": "tool_execution_end", "toolCallId": "c2", "toolName": "read",
                "isError": true,
                "result": {"content": [{"type": "text", "text": "ENOENT: no such file"}]}})
            .to_string(),
        );
        let frames: Vec<_> = r.ready.drain(..).collect();
        assert_eq!(
            frames,
            [
                Frame::Items(vec![(
                    None,
                    Item::Result {
                        call: "c1".into(),
                        ok: false,
                        detail: Detail::Command {
                            command: "false".into(),
                            output: "boom".into(),
                            clipped: false,
                        },
                    },
                )]),
                Frame::Items(vec![(
                    None,
                    Item::Result {
                        call: "c2".into(),
                        ok: false,
                        detail: Detail::Text {
                            text: "ENOENT: no such file".into(),
                            clipped: false
                        },
                    },
                )]),
            ]
        );
    }

    #[tokio::test]
    async fn an_edit_is_its_patch_and_a_written_file_is_all_added() {
        let (mut r, _rx) = test_running("/w");
        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "model": "m", "stopReason": "toolUse",
                "content": [
                    {"type": "toolCall", "id": "e1", "name": "edit",
                     "arguments": {"path": "/w/a.txt"}},
                    {"type": "toolCall", "id": "w1", "name": "write",
                     "arguments": {"path": "/w/b.txt", "content": "one\ntwo\n"}},
                ],
            }})
            .to_string(),
        );
        r.ready.clear();
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-old\n+new";
        r.read(
            &json!({"type": "tool_execution_end", "toolCallId": "e1", "toolName": "edit",
                "isError": false,
                "result": {"content": [{"type": "text", "text": "ok"}],
                           "details": {"patch": patch}}})
            .to_string(),
        );
        r.read(
            &json!({"type": "tool_execution_end", "toolCallId": "w1", "toolName": "write",
                "isError": false,
                "result": {"content": [{"type": "text", "text": "ok"}]}})
            .to_string(),
        );
        let frames: Vec<_> = r.ready.drain(..).collect();
        assert_eq!(
            frames,
            [
                Frame::Items(vec![(
                    None,
                    Item::Result {
                        call: "e1".into(),
                        ok: true,
                        detail: Detail::Diff {
                            path: "a.txt".into(),
                            added: 1,
                            removed: 1,
                            patch: "@@ -1,1 +1,1 @@\n-old\n+new".into(),
                            clipped: false,
                        },
                    },
                )]),
                Frame::Items(vec![(
                    None,
                    Item::Result {
                        call: "w1".into(),
                        ok: true,
                        detail: Detail::Diff {
                            path: "b.txt".into(),
                            added: 2,
                            removed: 0,
                            patch: "@@ -1,0 +1,2 @@\n+one\n+two".into(),
                            clipped: false,
                        },
                    },
                )]),
            ]
        );
    }

    #[tokio::test]
    async fn a_turn_ends_as_its_last_answer_did_and_abort_ends_stopped() {
        let (mut r, mut rx) = test_running("/w");
        r.say(Uuid::new_v4(), "try", &[]).unwrap();
        let _ = rx.try_recv().unwrap();
        r.ready.clear();

        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "stopReason": "error", "errorMessage": "429", "content": []
            }})
            .to_string(),
        );
        // retrying: not the end yet
        r.read(&json!({"type": "agent_end", "willRetry": true}).to_string());
        assert!(r.ready.is_empty());
        // tried again and answered
        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "model": "m", "stopReason": "stop",
                "content": [{"type": "text", "text": "ok"}],
            }})
            .to_string(),
        );
        r.ready.clear();
        r.read(&json!({"type": "agent_end"}).to_string());
        assert_eq!(
            r.ready.drain(..).collect::<Vec<_>>(),
            [Frame::Result(Turned {
                is_error: false,
                text: None,
                aborted: false,
                messages: vec![],
            })]
        );

        // Turn 2: aborted via interrupt()
        r.say(Uuid::new_v4(), "slow", &[]).unwrap();
        let _ = rx.try_recv().unwrap();
        r.ready.clear();
        r.interrupt(true).unwrap();
        let abort_msg: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(abort_msg["type"], "abort");
        r.read(
            &json!({"type": "message_end", "message": {
                "role": "assistant", "stopReason": "aborted", "errorMessage": "This operation was aborted", "content": []
            }})
            .to_string(),
        );
        r.read(&json!({"type": "agent_end"}).to_string());
        assert_eq!(
            r.ready.drain(..).collect::<Vec<_>>(),
            [Frame::Result(Turned {
                is_error: false,
                text: None,
                aborted: true,
                messages: vec![],
            })]
        );
    }

    #[test]
    fn lists_the_models_pi_is_set_up_with() {
        let table = "\
provider   model                  context  max-out  thinking  images
cerebras   gpt-oss-120b           128K     40K      yes       no
mac-studio qwen3.8:27b            256K     32K      yes       yes
";
        assert_eq!(listing(table), ["cerebras/gpt-oss-120b", "mac-studio/qwen3.8:27b"]);
        assert!(listing("").is_empty());
    }
}
