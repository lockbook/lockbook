//! Pi's CLI as a child process, and what it prints read into a thread's own terms.
//!
//! A turn is `pi -p --mode json`, which prints an event a line: the `session`, each message as
//! it's written and once it's whole, each tool as it runs and what came of it, and `agent_end`.
//! The session stays Pi's, on this device, kept by the folder it works in; a first turn names it
//! with `--session-id` and later ones open it with `--session`, which fails where it's gone
//! rather than beginning another. The model is one of those Pi is set up with, as
//! `provider/model`.
//!
//! What to know of it, as of `pi 1.8.0`, which this was last checked against:
//!
//! - Pi asks leave for nothing: it has no permission modes, and a turn runs commands and edits
//!   files however the thread is set.
//! - A turn the model's provider refused still ends well as far as the process goes. The
//!   message it was answered with says why.
//! - An edit's result has its patch. A written file's has nothing, so what was written is shown
//!   as added, whether or not there was a file before.
//! - Interrupted as Ctrl-C would, it dies and leaves the command it was running; asked to
//!   terminate, it ends the command first. So that is how it's stopped.

use crate::claude;
use crate::harness::{
    Frame, OUTPUT_MAX, PATCH_MAX, Session, Spawn, Stream, TEXT_MAX, head, on_this_device, tail,
};
use lb_rs::model::thread::{Detail, Item};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// The command a turn runs, and the prompt for its stdin, where its text can't be taken for a
/// flag or a file to attach.
pub(crate) fn command(spawn: &Spawn<'_>) -> (Command, Option<String>) {
    let mut command = Command::new(spawn.program);
    command.args(["-p", "--mode", "json"]);
    match spawn.session {
        Session::New(id) => command.args(["--session-id", id]),
        Session::Resume(id) => command.args(["--session", id]),
    };
    if let Some(model) = spawn.model {
        command.args(["--model", model]);
    }
    if let Some(effort) = spawn.effort {
        command.args(["--thinking", effort]);
    }
    (command, Some(spawn.prompt.to_string()))
}

/// Reads events into items, remembering each call until its result comes.
#[derive(Default)]
pub(crate) struct Import {
    /// The folder the session works in, which paths are shown from.
    cwd: String,
    /// What each call was asked, by its id.
    calls: HashMap<String, Value>,
    /// Why the model's last answer never came, if it didn't.
    failed: Option<String>,
}

impl Import {
    pub(crate) fn frames(&mut self, line: &str) -> Vec<Frame> {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        let text = |at: &str| event.pointer(at).and_then(Value::as_str);
        match text("/type") {
            Some("session") => {
                let (Some(session), Some(cwd)) = (text("/id"), text("/cwd")) else {
                    return vec![];
                };
                self.cwd = cwd.to_string();
                vec![Frame::Init { session: session.to_string(), cwd: cwd.to_string() }]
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
                    _ => return vec![],
                };
                vec![Frame::Stream(part)]
            }
            Some("message_end") if text("/message/role") == Some("assistant") => {
                // an answer that came after one that didn't is Pi having tried again
                self.failed = match text("/message/stopReason") {
                    Some("error" | "aborted") => Some(
                        text("/message/errorMessage")
                            .unwrap_or_default()
                            .to_string(),
                    ),
                    _ => None,
                };
                let items = self.assistant(&event["message"]);
                if items.is_empty() { vec![] } else { vec![Frame::Items(items)] }
            }
            Some("tool_execution_end") => self
                .result(&event)
                .map(|item| vec![Frame::Items(vec![(None, item)])])
                .unwrap_or_default(),
            // it says so before trying again too
            Some("agent_end") if event.get("willRetry").and_then(Value::as_bool) != Some(true) => {
                let why = self.failed.take();
                let text = why.clone().filter(|why| !why.trim().is_empty());
                vec![Frame::Result { is_error: why.is_some(), text }]
            }
            _ => vec![],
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
        Some(Item::Call { call: id, name, title })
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
        path.strip_prefix(&self.cwd)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|_| !self.cwd.is_empty())
            .unwrap_or(path)
            .to_string()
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
    use crate::harness::Harness;
    use serde_json::json;

    fn import() -> Import {
        let mut import = Import::default();
        let session = json!({"type": "session", "version": 3, "id": "s", "cwd": "/w"});
        assert_eq!(
            import.frames(&session.to_string()),
            [Frame::Init { session: "s".into(), cwd: "/w".into() }]
        );
        import
    }

    fn items(import: &mut Import, event: Value) -> Vec<Item> {
        match import.frames(&event.to_string()).pop() {
            Some(Frame::Items(items)) => items.into_iter().map(|(_, item)| item).collect(),
            other => panic!("not items: {other:?}"),
        }
    }

    fn assistant(content: Value) -> Value {
        json!({"type": "message_end", "message": {"role": "assistant", "content": content,
            "provider": "cerebras", "model": "gpt-oss-120b", "stopReason": "toolUse"}})
    }

    fn call(id: &str, name: &str, asked: Value) -> Value {
        json!({"type": "toolCall", "id": id, "name": name, "arguments": asked})
    }

    fn done(id: &str, name: &str, result: Value, error: bool) -> Value {
        json!({"type": "tool_execution_end", "toolCallId": id, "toolName": name,
            "result": result, "isError": error})
    }

    #[test]
    fn asks_for_a_turn_as_the_thread_is_set() {
        let mut spawn = Spawn {
            harness: Harness::Pi,
            program: Path::new("pi"),
            dir: Path::new("/w"),
            session: Session::New("n"),
            model: None,
            effort: None,
            // Pi has no such thing, and isn't told
            permission_mode: Some("acceptEdits"),
            prompt: "@notes.txt isn't a file to attach",
        };
        let args = |spawn: &Spawn| {
            let (command, typed) = command(spawn);
            assert_eq!(typed.as_deref(), Some(spawn.prompt));
            let args = command.as_std().get_args();
            args.map(|arg| arg.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(args(&spawn), "-p --mode json --session-id n");
        spawn.session = Session::Resume("s");
        spawn.model = Some("cerebras/gpt-oss-120b");
        spawn.effort = Some("high");
        assert_eq!(
            args(&spawn),
            "-p --mode json --session s --model cerebras/gpt-oss-120b --thinking high"
        );
    }

    #[test]
    fn reads_what_the_agent_thought_said_and_ran() {
        let mut import = import();
        // the prompt, and the system's, are messages too
        let asked = json!({"type": "message_end", "message": {"role": "user",
            "content": [{"type": "text", "text": "look"}]}});
        assert_eq!(import.frames(&asked.to_string()), []);

        let read = items(
            &mut import,
            assistant(json!([
                {"type": "thinking", "thinking": "hm\n", "thinkingSignature": "reasoning"},
                {"type": "text", "text": "I'll look."},
                call("c0", "bash", json!({"command": "ls"})),
                call("c1", "read", json!({"path": "/w/notes.txt", "limit": 200})),
            ])),
        );
        let said = Item::Said { text: "I'll look.".into(), model: "gpt-oss-120b".into() };
        let listed = Item::Call { call: "c0".into(), name: "bash".into(), title: "ls".into() };
        let opened =
            Item::Call { call: "c1".into(), name: "read".into(), title: "notes.txt".into() };
        assert_eq!(read, [Item::Thought { text: "hm".into() }, said, listed, opened]);

        let result = json!({"content": [{"type": "text", "text": "notes.txt\n"}],
            "structuredContent": {"output": "notes.txt\n", "exit_code": 0}});
        let detail =
            Detail::Command { command: "ls".into(), output: "notes.txt".into(), clipped: false };
        assert_eq!(
            items(&mut import, done("c0", "bash", result, false)),
            [Item::Result { call: "c0".into(), ok: true, detail }]
        );
        // a read's result is the file, which the thread has no use for
        let result = json!({"content": [{"type": "text", "text": "one\n"}]});
        assert_eq!(
            items(&mut import, done("c1", "read", result, false)),
            [Item::Result { call: "c1".into(), ok: true, detail: Detail::None }]
        );
    }

    #[test]
    fn a_command_that_failed_keeps_what_it_printed_and_another_tool_what_it_said() {
        let mut import = import();
        let ran = json!([
            call("c0", "bash", json!({"command": "ls /none"})),
            call("c1", "edit", json!({"path": "notes.txt", "edits": []})),
        ]);
        items(&mut import, assistant(ran));
        let printed = "ls: /none: No such file or directory\n";
        let result = json!({"content": [{"type": "text",
                "text": format!("{printed}\n\nCommand exited with code 1")}],
            "structuredContent": {"output": printed, "exit_code": 1}, "isError": true});
        let detail = Detail::Command {
            command: "ls /none".into(),
            output: printed.trim().into(),
            clipped: false,
        };
        assert_eq!(
            items(&mut import, done("c0", "bash", result, true)),
            [Item::Result { call: "c0".into(), ok: false, detail }]
        );

        let result = json!({"content": [{"type": "text", "text": "Could not find the text."}]});
        let detail = Detail::Text { text: "Could not find the text.".into(), clipped: false };
        assert_eq!(
            items(&mut import, done("c1", "edit", result, true)),
            [Item::Result { call: "c1".into(), ok: false, detail }]
        );
    }

    #[test]
    fn an_edit_is_its_patch_and_a_written_file_is_all_added() {
        let mut import = import();
        let edit = json!({"path": "/w/notes.txt", "edits": [{"oldText": "two", "newText": "2"}]});
        let write = json!({"path": "made.txt", "content": "a\nb\n"});
        items(
            &mut import,
            assistant(json!([call("c0", "edit", edit), call("c1", "write", write)])),
        );

        let result = json!({"content": [{"type": "text", "text": "Successfully replaced 1 block(s)."}],
            "details": {"diff": " 1 one\n-2 two\n+2 2\n 3 three", "firstChangedLine": 2,
                "patch": "--- notes.txt\n+++ notes.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n"}});
        let detail = Detail::Diff {
            path: "notes.txt".into(),
            added: 1,
            removed: 1,
            patch: "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three".into(),
            clipped: false,
        };
        assert_eq!(
            items(&mut import, done("c0", "edit", result, false)),
            [Item::Result { call: "c0".into(), ok: true, detail }]
        );

        let result =
            json!({"content": [{"type": "text", "text": "Successfully wrote to made.txt"}]});
        let detail = Detail::Diff {
            path: "made.txt".into(),
            added: 2,
            removed: 0,
            patch: "@@ -1,0 +1,2 @@\n+a\n+b".into(),
            clipped: false,
        };
        assert_eq!(
            items(&mut import, done("c1", "write", result, false)),
            [Item::Result { call: "c1".into(), ok: true, detail }]
        );
    }

    #[test]
    fn the_reply_is_read_as_its_written() {
        let mut import = import();
        let part = |part: Value| {
            json!({"type": "message_update", "usage": {}, "assistantMessageEvent": part})
                .to_string()
        };
        let stream = |part| vec![Frame::Stream(part)];
        let mut read = |event: Value| import.frames(&part(event));
        assert_eq!(
            read(json!({"type": "thinking_start"})),
            stream(Stream::Begin { thinking: true })
        );
        assert_eq!(
            read(json!({"type": "thinking_delta", "delta": "We"})),
            stream(Stream::More("We".into()))
        );
        assert_eq!(read(json!({"type": "thinking_end", "content": "We"})), stream(Stream::End));
        assert_eq!(read(json!({"type": "text_start"})), stream(Stream::Begin { thinking: false }));
        assert_eq!(
            read(json!({"type": "text_delta", "delta": "ok"})),
            stream(Stream::More("ok".into()))
        );
        assert_eq!(read(json!({"type": "text_end", "content": "ok"})), stream(Stream::End));
        // a call being written isn't the reply
        assert_eq!(read(json!({"type": "toolcall_start", "toolName": "read"})), []);
        assert_eq!(read(json!({"type": "toolcall_delta", "delta": "{"})), []);
    }

    #[test]
    fn a_turn_ends_as_its_last_answer_did() {
        let mut import = import();
        let ended = |retry: bool| json!({"type": "agent_end", "messages": [], "willRetry": retry});
        let refused = json!({"type": "message_end", "message": {"role": "assistant",
            "content": [], "model": "gpt-oss-120b", "stopReason": "error",
            "errorMessage": "401: Wrong API Key"}});
        assert_eq!(import.frames(&refused.to_string()), []);
        assert_eq!(
            import.frames(&ended(false).to_string()),
            [Frame::Result { is_error: true, text: Some("401: Wrong API Key".into()) }]
        );

        // tried again, what came of the first try isn't how the turn ended
        assert_eq!(import.frames(&refused.to_string()), []);
        assert_eq!(import.frames(&ended(true).to_string()), []);
        let answered = json!({"type": "message_end", "message": {"role": "assistant",
            "content": [{"type": "text", "text": "ok"}], "model": "gpt-oss-120b",
            "stopReason": "stop"}});
        assert_eq!(items(&mut import, answered).len(), 1);
        assert_eq!(
            import.frames(&ended(false).to_string()),
            [Frame::Result { is_error: false, text: None }]
        );
        assert_eq!(import.frames("not json"), []);
    }

    #[test]
    fn lists_the_models_pi_is_set_up_with() {
        let table = "provider    model           context  max-out  thinking  images\n\
                     cerebras    gpt-oss-120b    131.1K   41.0K    yes       no    \n\
                     mac-studio  qwen3.8:27b     262.1K   32.8K    yes       yes   \n";
        assert_eq!(listing(table), ["cerebras/gpt-oss-120b", "mac-studio/qwen3.8:27b"]);
        assert_eq!(listing("No models available.\n"), Vec::<String>::new());
    }
}
