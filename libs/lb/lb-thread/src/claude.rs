//! Claude Code as a child process, and what it prints read into a thread's own terms.
//!
//! A turn is `claude -p` with `--output-format stream-json`: one JSON frame a line, for each
//! message of the conversation as it's made. The session stays Claude Code's, in its own files
//! on this device; a first turn names it with `--session-id` and later ones `--resume` it.
//! Nothing of its format is kept: [`Import`] turns the frames into [`Item`]s as they pass.
//!
//! `--thinking-display summarized` has it include the text of its thinking, which it otherwise
//! leaves out. That flag isn't in `--help`; the rest are. `claude 2.1.341` is the version this
//! was last checked against.

use crate::Error;
use lb_rs::model::thread::{Detail, Item};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
#[cfg(unix)]
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;

/// What the thread calls this harness.
pub(crate) const HARNESS: &str = "claude_code";

/// The most kept of a command's output, a patch, and anything else a result said.
const OUTPUT_MAX: usize = 2_000;
const PATCH_MAX: usize = 4_000;
const TEXT_MAX: usize = 1_000;
/// A subagent's report is its whole answer.
const REPORT_MAX: usize = 4_000;

/// How long Claude Code has to wind down once it's told to stop. It takes about half a second.
#[cfg(unix)]
const STOP_GRACE: Duration = Duration::from_secs(5);

/// Which session a turn runs in.
pub(crate) enum Session<'a> {
    /// A new one, to be known by this id.
    New(&'a str),
    Resume(&'a str),
}

pub(crate) struct Spawn<'a> {
    pub claude: &'a Path,
    pub dir: &'a Path,
    pub session: Session<'a>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub permission_mode: Option<&'a str>,
    pub prompt: &'a str,
}

pub(crate) struct Running {
    pub child: Child,
    pub stdout: Lines<BufReader<ChildStdout>>,
    stderr: JoinHandle<String>,
}

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
    // without this a missing folder reads as a missing Claude Code
    if !spawn.dir.is_dir() {
        return Err(Error::Claude(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let mut command = Command::new(spawn.claude);
    command.current_dir(spawn.dir).args([
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--thinking-display",
        "summarized",
    ]);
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
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| {
            Error::Claude(format!("couldn't start {}: {err}", spawn.claude.display()))
        })?;

    // the prompt goes over stdin, where its text can't be taken for a flag
    let mut stdin = child.stdin.take().expect("stdin is piped");
    stdin.write_all(spawn.prompt.as_bytes()).await?;
    drop(stdin);

    let stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let stderr = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    Ok(Running { child, stdout, stderr })
}

impl Running {
    /// Waits for Claude Code to exit. Returns whether it succeeded and what it left on stderr.
    pub(crate) async fn finish(mut self) -> Result<(bool, String), Error> {
        let status = self.child.wait().await?;
        let stderr = self.stderr.await.unwrap_or_default();
        Ok((status.success(), stderr))
    }

    /// Stops Claude Code the way Ctrl-C does, which has it end the command it's running, and
    /// kills it if it won't go. Killed outright, it would leave that command running.
    pub(crate) async fn stop(mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // SAFETY: signals a child this process started and hasn't waited for, so the id is
            // still that child's
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) };
            // what it prints on its way out isn't kept, but is read so that it can go
            let gone = async {
                while let Ok(Some(_)) = self.stdout.next_line().await {}
                self.child.wait().await
            };
            if tokio::time::timeout(STOP_GRACE, gone).await.is_ok() {
                self.stderr.abort();
                return;
            }
        }
        let _ = self.child.kill().await;
        self.stderr.abort();
    }
}

/// A line of Claude Code's stdout that matters here.
#[derive(PartialEq, Debug)]
pub(crate) enum Frame {
    /// The session the turn is running in, and the folder it works in.
    Init {
        session: String,
        cwd: String,
    },
    /// What the agent did, each with the subagent that did it where one did.
    Items(Vec<(Option<String>, Item)>),
    /// The reply as it's being written, ahead of the item that will hold it.
    Stream(Stream),
    /// How the turn came out, in its own words.
    Result {
        is_error: bool,
        text: Option<String>,
    },
    Other,
}

#[derive(PartialEq, Debug)]
pub(crate) enum Stream {
    /// A block of the reply began: thinking, or words for the reader.
    Begin {
        thinking: bool,
    },
    More(String),
    /// The block is complete; its item follows.
    End,
}

/// Reads frames into items, remembering each call until its result comes.
#[derive(Default)]
pub(crate) struct Import {
    /// The folder the session works in, which paths are shown from.
    cwd: String,
    calls: HashMap<String, Called>,
}

struct Called {
    name: String,
    input: Value,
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
            (Some("result"), _) => {
                // an answer, or an error from the API, is in `result`; a turn that couldn't
                // run lists why in `errors` instead
                let said = text("/result").map(str::to_string);
                let errors = frame.get("errors").and_then(Value::as_array).map(|errors| {
                    let errors: Vec<&str> = errors.iter().filter_map(Value::as_str).collect();
                    errors.join("\n")
                });
                let worth = |text: &String| !text.trim().is_empty();
                Frame::Result {
                    is_error: frame
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    text: said.filter(worth).or(errors.filter(worth)),
                }
            }
            (Some("stream_event"), _) => stream(&frame).map_or(Frame::Other, Frame::Stream),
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
        let item = match name.as_str() {
            "Task" | "Agent" => Item::Subagent {
                agent: id.clone(),
                title: one_line(text("description")),
                prompt: text("prompt").to_string(),
            },
            _ => Item::Call {
                call: id.clone(),
                name: name.clone(),
                title: self.inside(&title(&input)),
            },
        };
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
        let text = |max: usize| {
            let (text, clipped) = head(said, max);
            Detail::Text { text, clipped }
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
                let report = self::said(own.get("content").unwrap_or(&Value::Null));
                let report = if report.trim().is_empty() { said } else { report.as_str() };
                let (text, clipped) = head(report, REPORT_MAX);
                Detail::Text { text, clipped }
            }
            _ if !ok => text(TEXT_MAX),
            _ => Detail::None,
        }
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

/// The subagent a frame is from, by the call that began it.
fn agent(frame: &Value) -> Option<String> {
    frame
        .get("parent_tool_use_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The one argument that says what a tool call was about, on a line.
fn title(input: &Value) -> String {
    const KEYS: [&str; 10] = [
        "file_path",
        "notebook_path",
        "path",
        "command",
        "pattern",
        "query",
        "url",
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

fn one_line(text: &str) -> String {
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
fn head(text: &str, max: usize) -> (String, bool) {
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
        let call =
            Item::Call { call: "t1".into(), name: "Read".into(), title: "src/lib.rs".into() };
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
    fn a_command_keeps_the_end_of_what_it_printed() {
        let mut import = import();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Bash",
            "input": {"command": "cargo test\necho done"}}]);
        let called = items(&mut import, assistant(None, call));
        let title =
            Item::Call { call: "t1".into(), name: "Bash".into(), title: "cargo test…".into() };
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
        assert_eq!(
            import.frame(&result.to_string()),
            Frame::Result { is_error: true, text: Some("nope".into()) }
        );
        // a turn that couldn't begin, as when the session to resume is gone
        let unrun = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "errors": ["No conversation found with session ID: s"],
            "startup_failure_reason": "resume_target_not_found"});
        let why = "No conversation found with session ID: s";
        assert_eq!(
            import.frame(&unrun.to_string()),
            Frame::Result { is_error: true, text: Some(why.into()) }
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
}
