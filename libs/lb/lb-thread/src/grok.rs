//! Grok Build's CLI as a child process, and what it prints read into a thread's own terms.
//!
//! A turn is `grok -p` with `--output-format streaming-messages-json`, which prints the frames
//! Claude Code's `stream-json` does: `init`, the conversation's messages as they're made, the
//! reply as it's written, and a `result`. The session stays Grok's, on this device; a first turn
//! names it with `--session-id` and later ones `--resume` it. Its permission modes are named as
//! Claude Code's are.
//!
//! Where it differs from Claude Code, as of `grok 1.0.92`, which this was last checked against:
//!
//! - A tool's result is a JSON account of what it did, in the result's own text: a command's
//!   output and exit code, an edit's old and new text with the lines around them. There is no
//!   patch, so one is made from the edit.
//! - A subagent's frames aren't marked as its. What comes between a `spawn_subagent` call and
//!   its result is taken for the subagent's, which holds while one runs at a time.
//! - A turn that couldn't begin still prints an `init`, naming no session.
//! - What a turn may do without asking also follows Grok's own configuration: with `yolo` set
//!   there, a thread left at default permissions is as good as bypassing them.

use crate::claude;
use crate::harness::{
    Frame, OUTPUT_MAX, PATCH_MAX, Session, Spawn, TEXT_MAX, head, on_this_device, one_line, tail,
};
use lb_rs::model::thread::{Detail, Item};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use tokio::process::Command;

/// A subagent's report is its whole answer.
const REPORT_MAX: usize = 4_000;

/// The tool that hands work to a subagent.
const SUBAGENT: &str = "spawn_subagent";

/// The command a turn runs, and the prompt for its stdin, where its text can't be taken for a
/// flag or a command of Grok's own.
pub(crate) fn command(spawn: &Spawn<'_>) -> (Command, Option<String>) {
    let mut command = Command::new(spawn.program);
    command.args(["--output-format", "streaming-messages-json", "--include-partial-messages"]);
    match spawn.session {
        Session::New(id) => command.args(["--session-id", id]),
        Session::Resume(id) => command.args(["--resume", id]),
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
    // last, so that no flag's value can be taken for the prompt
    command.arg("-p");
    (command, Some(spawn.prompt.to_string()))
}

/// Reads frames into items, remembering each call until its result comes.
#[derive(Default)]
pub(crate) struct Import {
    /// The folder the session works in, which paths are shown from.
    cwd: String,
    calls: HashMap<String, Called>,
    /// The subagents at work, by the calls that began them, oldest first.
    subagents: Vec<String>,
}

struct Called {
    name: String,
    input: Value,
    /// The subagent that made the call.
    by: Option<String>,
}

impl Import {
    pub(crate) fn frame(&mut self, line: &str) -> Frame {
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return Frame::Other;
        };
        let text = |at: &str| frame.pointer(at).and_then(Value::as_str);
        match (text("/type"), text("/subtype")) {
            (Some("system"), Some("init")) => {
                let (Some(session), Some(cwd)) = (text("/session_id"), text("/cwd")) else {
                    return Frame::Other;
                };
                // a turn that couldn't begin has no session; its result says why
                if session.is_empty() {
                    return Frame::Other;
                }
                self.cwd = cwd.to_string();
                Frame::Init { session: session.to_string(), cwd: cwd.to_string() }
            }
            (Some("system"), Some("compact_boundary")) => {
                let before = frame
                    .pointer("/compact_metadata/pre_tokens")
                    .and_then(Value::as_u64);
                Frame::Items(vec![(None, Item::Compacted { before })])
            }
            (Some("assistant"), _) => self.assistant(&frame).map_or(Frame::Other, Frame::Items),
            (Some("user"), _) => self.user(&frame).map_or(Frame::Other, Frame::Items),
            (Some("result"), _) => claude::result(&frame),
            // a subagent's reply isn't the session's
            (Some("stream_event"), _) if self.subagents.is_empty() => {
                claude::stream(&frame).map_or(Frame::Other, Frame::Stream)
            }
            _ => Frame::Other,
        }
    }

    fn assistant(&mut self, frame: &Value) -> Option<Vec<(Option<String>, Item)>> {
        let model = frame.pointer("/message/model")?.as_str()?;
        // the latest to begin, where several are at work: a guess, but it keeps their words
        // out of the session's answer
        let agent = self.subagents.last().cloned();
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
                Some("tool_use") => self.call(block, &agent),
                _ => None,
            };
            items.extend(item.map(|item| (agent.clone(), item)));
        }
        (!items.is_empty()).then_some(items)
    }

    fn call(&mut self, block: &Value, by: &Option<String>) -> Option<Item> {
        let id = block.get("id")?.as_str()?.to_string();
        let name = block.get("name")?.as_str()?.to_string();
        let input = block.get("input").cloned().unwrap_or(Value::Null);
        let text = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default();
        let item = if name == SUBAGENT {
            self.subagents.push(id.clone());
            Item::Subagent {
                agent: id.clone(),
                title: one_line(text("description")),
                prompt: text("prompt").to_string(),
            }
        } else {
            Item::Call {
                call: id.clone(),
                name: name.clone(),
                title: self.inside(&claude::title(&input)),
            }
        };
        self.calls
            .insert(id, Called { name, input, by: by.clone() });
        Some(item)
    }

    fn user(&mut self, frame: &Value) -> Option<Vec<(Option<String>, Item)>> {
        let blocks = frame.pointer("/message/content")?.as_array()?;
        let mut items = Vec::new();
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(call) = block.get("tool_use_id").and_then(Value::as_str) else { continue };
            let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
            let said = claude::said(block.get("content").unwrap_or(&Value::Null));
            self.subagents.retain(|agent| agent != call);
            let (by, ok, detail) = match self.calls.remove(call) {
                Some(called) => {
                    let (ok, detail) = self.detail(&called, !failed, &said);
                    (called.by, ok, detail)
                }
                None => (self.subagents.last().cloned(), !failed, Detail::None),
            };
            items.push((by, Item::Result { call: call.to_string(), ok, detail }));
        }
        (!items.is_empty()).then_some(items)
    }

    /// Whether a call succeeded and what's worth keeping of its result, which is Grok's account
    /// of it as JSON, or a plain line where the call never ran.
    fn detail(&self, called: &Called, ok: bool, said: &str) -> (bool, Detail) {
        let account = serde_json::from_str::<Value>(said).unwrap_or(Value::Null);
        let text = |at: &str| account.pointer(at).and_then(Value::as_str);
        let words = |max: usize, words: &str| {
            let (text, clipped) = head(words, max);
            Detail::Text { text, clipped }
        };
        if called.name == SUBAGENT {
            return (ok, words(REPORT_MAX, text("/output").unwrap_or(said)));
        }
        if let Some(command) = called.input.get("command").and_then(Value::as_str) {
            // what the model was shown begins with the exit code, which is kept apart
            let printed = text("/output_for_prompt").unwrap_or(said);
            let printed = match printed.split_once('\n') {
                Some((first, rest)) if first.starts_with("exit: ") => rest,
                _ => printed,
            };
            let exited = account.get("exit_code").and_then(Value::as_i64);
            let (output, clipped) = tail(printed, OUTPUT_MAX);
            let detail = Detail::Command { command: command.to_string(), output, clipped };
            return (ok && exited.is_none_or(|code| code == 0), detail);
        }
        if !ok {
            return (false, words(TEXT_MAX, said));
        }
        if let Some(edited) = account.get("EditsApplied") {
            let at = edited.get("absolute_path").and_then(Value::as_str);
            let at = at.or(called.input.get("file_path").and_then(Value::as_str));
            let (patch, added, removed) = patch(edited);
            let (patch, clipped) = head(&patch, PATCH_MAX);
            let path = self.inside(at.unwrap_or_default());
            return (true, Detail::Diff { path, added, removed, patch, clipped });
        }
        (true, Detail::None)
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

/// A unified patch out of the edits Grok says it applied, with the lines added and taken away.
/// Each edit gives its old and new text, the line each begins on, what of that line came before
/// it, and the lines around. Nothing says what followed it on its last line, so an edit inside a
/// line shows that line cut short there.
fn patch(edited: &Value) -> (String, u32, u32) {
    let edits = edited.pointer("/edits/details").and_then(Value::as_array);
    let (mut patch, mut added, mut removed) = (String::new(), 0, 0);
    for edit in edits.into_iter().flatten() {
        let text = |key: &str| edit.get(key).and_then(Value::as_str).unwrap_or_default();
        let line = |key: &str| edit.get(key).and_then(Value::as_u64).unwrap_or(1);
        let lines = |text: &str, prefixed: bool| -> Vec<String> {
            let whole = match prefixed {
                true => format!("{}{text}", edit["line_prefix"].as_str().unwrap_or_default()),
                false => text.to_string(),
            };
            match text.is_empty() {
                true => vec![],
                false => whole.lines().map(str::to_string).collect(),
            }
        };
        let (before, after) =
            (lines(text("context_before"), false), lines(text("context_after"), false));
        let (old, new) = (lines(text("old_string"), true), lines(text("new_string"), true));
        let around = (before.len() + after.len()) as u64;
        let lead = before.len() as u64;
        patch.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            line("old_line").saturating_sub(lead).max(1),
            old.len() as u64 + around,
            line("new_line").saturating_sub(lead).max(1),
            new.len() as u64 + around,
        ));
        let marked = [(' ', &before), ('-', &old), ('+', &new), (' ', &after)];
        for (mark, lines) in marked {
            for line in lines {
                patch.push_str(&format!("{mark}{line}\n"));
            }
        }
        added += new.len() as u32;
        removed += old.len() as u32;
    }
    (patch, added, removed)
}

/// The Grok Build CLI on this device.
pub(crate) fn find() -> PathBuf {
    on_this_device("grok", &[".grok/bin/grok", ".local/bin/grok"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Harness, Stream};
    use serde_json::json;
    use std::path::Path;

    fn import() -> Import {
        let mut import = Import::default();
        let init = json!({"type": "system", "subtype": "init", "session_id": "s", "cwd": "/w",
            "model": "grok-4.7"});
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

    fn assistant(content: Value) -> Value {
        json!({"type": "assistant", "parent_tool_use_id": null, "session_id": "s",
            "message": {"model": "grok-4.7", "content": content}})
    }

    /// A result as Grok gives one: its account of the call as JSON, in the result's text.
    fn result(call: &str, account: Value, error: bool) -> Value {
        let content = match account {
            Value::String(plain) => plain,
            account => account.to_string(),
        };
        json!({"type": "user", "parent_tool_use_id": null, "session_id": "s",
            "message": {"content": [{"type": "tool_result", "tool_use_id": call,
                "content": content, "is_error": error}]}})
    }

    fn call(id: &str, name: &str, input: Value) -> Value {
        json!({"type": "tool_use", "id": id, "name": name, "input": input})
    }

    #[test]
    fn asks_for_a_turn_as_the_thread_is_set() {
        let mut spawn = Spawn {
            harness: Harness::GrokBuild,
            program: Path::new("grok"),
            dir: Path::new("/w"),
            session: Session::New("n"),
            model: None,
            effort: None,
            permission_mode: None,
            prompt: "update the changelog",
        };
        let args = |spawn: &Spawn| {
            let (command, typed) = command(spawn);
            // typed, a prompt's first word can't be taken for a command such as `update`
            assert_eq!(typed.as_deref(), Some(spawn.prompt));
            let args = command.as_std().get_args();
            args.map(|arg| arg.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let format = "--output-format streaming-messages-json --include-partial-messages";
        assert_eq!(args(&spawn), format!("{format} --session-id n -p"));
        spawn.session = Session::Resume("s");
        spawn.model = Some("grok-4.7");
        spawn.effort = Some("high");
        spawn.permission_mode = Some("bypassPermissions");
        assert_eq!(
            args(&spawn),
            format!(
                "{format} --resume s --model grok-4.7 --effort high --permission-mode \
                 bypassPermissions -p"
            )
        );
    }

    #[test]
    fn reads_what_the_agent_thought_said_and_ran() {
        let mut import = import();
        let ran = json!({"command": "ls /w", "description": "List the workspace"});
        let read = items(
            &mut import,
            assistant(json!([
                {"type": "thinking", "thinking": "hm\n", "signature": "c2ln"},
                {"type": "text", "text": "I'll look."},
                call("c0", "run_terminal_command", ran),
                call("c1", "read_file", json!({"target_file": "/w/notes.txt"})),
            ])),
        );
        let said = Item::Said { text: "I'll look.".into(), model: "grok-4.7".into() };
        let listed = Item::Call {
            call: "c0".into(),
            name: "run_terminal_command".into(),
            title: "ls /w".into(),
        };
        let opened =
            Item::Call { call: "c1".into(), name: "read_file".into(), title: "notes.txt".into() };
        assert_eq!(
            read,
            vec![
                (None, Item::Thought { text: "hm".into() }),
                (None, said),
                (None, listed),
                (None, opened)
            ]
        );

        let account = json!({"type": "Bash", "output": [110], "exit_code": 0, "command": "ls /w",
            "output_for_prompt": "exit: 0\nnotes.txt\n"});
        let detail =
            Detail::Command { command: "ls /w".into(), output: "notes.txt".into(), clipped: false };
        assert_eq!(
            items(&mut import, result("c0", account, false)),
            vec![(None, Item::Result { call: "c0".into(), ok: true, detail })]
        );
        // a read's result is the file, which the thread has no use for
        let account = json!({"type": "ReadFile", "FileContent": {"raw_output": "one\n"}});
        assert_eq!(
            items(&mut import, result("c1", account, false)),
            vec![(None, Item::Result { call: "c1".into(), ok: true, detail: Detail::None })]
        );
    }

    #[test]
    fn a_command_that_exits_with_an_error_failed_and_one_cut_short_says_so() {
        let mut import = import();
        let ran = |id: &str| {
            assistant(json!([call(id, "run_terminal_command", json!({"command": "ls /none"}))]))
        };
        items(&mut import, ran("c0"));
        // the result isn't marked as an error; the exit code is what says it failed
        let account = json!({"type": "Bash", "exit_code": 1,
            "output_for_prompt": "exit: 1\nls: /none: No such file or directory\n"});
        let done = items(&mut import, result("c0", account, false));
        let detail = Detail::Command {
            command: "ls /none".into(),
            output: "ls: /none: No such file or directory".into(),
            clipped: false,
        };
        assert_eq!(done, vec![(None, Item::Result { call: "c0".into(), ok: false, detail })]);

        items(&mut import, ran("c1"));
        let cut = items(&mut import, result("c1", json!("tool call did not complete"), true));
        let detail = Detail::Command {
            command: "ls /none".into(),
            output: "tool call did not complete".into(),
            clipped: false,
        };
        assert_eq!(cut, vec![(None, Item::Result { call: "c1".into(), ok: false, detail })]);
    }

    #[test]
    fn an_edit_is_a_patch_made_from_what_it_replaced() {
        let mut import = import();
        let edit =
            json!({"file_path": "/w/notes.txt", "old_string": "two", "new_string": "2\n2.5"});
        items(&mut import, assistant(json!([call("c0", "search_replace", edit)])));
        let account = json!({"type": "SearchReplace", "EditsApplied": {
            "absolute_path": "/w/notes.txt",
            "edits": {"details": [{"old_string": "two", "old_line": 2, "new_string": "2\n2.5",
                "new_line": 2, "context_before": "one\n", "context_after": "three\n",
                "line_prefix": ""}]}}});
        let detail = Detail::Diff {
            path: "notes.txt".into(),
            added: 2,
            removed: 1,
            patch: "@@ -1,3 +1,4 @@\n one\n-two\n+2\n+2.5\n three".into(),
            clipped: false,
        };
        assert_eq!(
            items(&mut import, result("c0", account, false)),
            vec![(None, Item::Result { call: "c0".into(), ok: true, detail })]
        );

        // a new file, by either tool, is all added
        let write = json!({"file_path": "/w/made.txt", "content": "a\nb\n"});
        items(&mut import, assistant(json!([call("c1", "write", write)])));
        let account = json!({"type": "SearchReplace", "EditsApplied": {
            "absolute_path": "/w/made.txt",
            "edits": {"details": [{"old_string": "", "old_line": 1, "new_string": "a\nb\n",
                "new_line": 1, "context_before": "", "context_after": "", "line_prefix": ""}]}}});
        let detail = Detail::Diff {
            path: "made.txt".into(),
            added: 2,
            removed: 0,
            patch: "@@ -1,0 +1,2 @@\n+a\n+b".into(),
            clipped: false,
        };
        assert_eq!(
            items(&mut import, result("c1", account, false)),
            vec![(None, Item::Result { call: "c1".into(), ok: true, detail })]
        );

        // an edit inside a line keeps what came before it on the line
        let account = json!({"edits": {"details": [{"old_string": "1", "old_line": 4,
            "new_string": "2", "new_line": 4, "context_before": "", "context_after": "",
            "line_prefix": "let x = "}]}});
        assert_eq!(patch(&account), ("@@ -4,1 +4,1 @@\n-let x = 1\n+let x = 2\n".into(), 1, 1));
    }

    #[test]
    fn what_comes_between_a_subagent_and_its_report_is_its_own() {
        let mut import = import();
        let handed = json!({"description": "Find the race", "prompt": "Look in sync."});
        let began = items(&mut import, assistant(json!([call("c0", SUBAGENT, handed)])));
        let subagent = Item::Subagent {
            agent: "c0".into(),
            title: "Find the race".into(),
            prompt: "Look in sync.".into(),
        };
        assert_eq!(began, vec![(None, subagent)]);

        // its frames come as the session's do, with nothing to say whose they are
        let inner = items(
            &mut import,
            assistant(json!([
                {"type": "text", "text": "It's in claim()."},
                call("c1", "run_terminal_command", json!({"command": "echo hi"})),
            ])),
        );
        assert!(
            inner
                .iter()
                .all(|(agent, _)| agent.as_deref() == Some("c0")),
            "{inner:?}"
        );
        let writing = json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "content_block_start", "content_block": {"type": "text"}}});
        assert_eq!(import.frame(&writing.to_string()), Frame::Other);
        let account = json!({"type": "Bash", "exit_code": 0, "output_for_prompt": "exit: 0\nhi\n"});
        let ran = items(&mut import, result("c1", account, false));
        assert_eq!(ran[0].0.as_deref(), Some("c0"));

        let account = json!({"type": "SubagentCompleted", "output": "It's in claim().",
            "subagent_id": "a1", "turns": 1});
        let detail = Detail::Text { text: "It's in claim().".into(), clipped: false };
        assert_eq!(
            items(&mut import, result("c0", account, false)),
            vec![(None, Item::Result { call: "c0".into(), ok: true, detail })]
        );
        // and the session's words are its own again
        let after = items(&mut import, assistant(json!([{"type": "text", "text": "Found."}])));
        assert_eq!(after[0].0, None);
        assert_eq!(
            import.frame(&writing.to_string()),
            Frame::Stream(Stream::Begin { thinking: false })
        );
    }

    #[test]
    fn a_turn_that_could_not_begin_names_no_session_and_says_why() {
        let mut import = Import::default();
        let init = json!({"type": "system", "subtype": "init", "session_id": "", "cwd": "",
            "model": "unknown"});
        assert_eq!(import.frame(&init.to_string()), Frame::Other);
        let why = "No saved copy of session s was found remotely.";
        let unrun = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "errors": [why], "session_id": ""});
        assert_eq!(
            import.frame(&unrun.to_string()),
            Frame::Result { is_error: true, text: Some(why.into()) }
        );
        // stopped, it says so and nothing else
        let stopped = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "stop_reason": "cancelled", "errors": ["cancelled"]});
        assert_eq!(
            import.frame(&stopped.to_string()),
            Frame::Result { is_error: true, text: Some("cancelled".into()) }
        );
        assert_eq!(import.frame("not json"), Frame::Other);
    }
}
