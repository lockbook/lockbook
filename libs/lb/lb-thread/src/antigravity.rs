//! Antigravity's CLI as a child process, and what it prints read into a thread's own terms.
//!
//! A turn is `antigravity -p=<prompt>` with `--output-format stream-json`: one JSON event a
//! line. `init` names the conversation, `step_update` reports each step of the turn as it
//! begins and ends, and `result` says how the turn came out. The conversation stays
//! Antigravity's, on this device; it names a new one itself, and `--conversation` resumes it.
//!
//! Where it differs from Claude Code, as of `antigravity 1.5.14`, which this was last checked
//! against:
//!
//! - The prompt is an argument. Attached to its flag, it can't be taken for another.
//! - A conversation that isn't there is no error: it warns on stderr and begins a new one. The
//!   `init` naming a conversation other than the one asked for is how that's told, and the
//!   turn is stopped there ([`Frame::Gone`]).
//! - An edit is reported by its path alone, so the file is read as the edit begins and again as
//!   it ends, and the patch is the difference. A new file's step can end before the file is
//!   there, so an edit that seems to have changed nothing is read once more when the next event
//!   comes, and its result waits till then.
//! - Its thinking isn't in the stream, only the words of its answer.
//! - Without a terminal it can't ask for permission, and denies what it would have asked
//!   about. A turn that came to nothing for that reason is reported as failed.
//! - Interrupted, it exits but leaves a command it was running to finish on its own.

use crate::harness::{
    Frame, OUTPUT_MAX, PATCH_MAX, Session, Spawn, Stream, TEXT_MAX, head, on_this_device, one_line,
    tail,
};
use lb_rs::model::thread::{Detail, Item};
use serde_json::Value;
use similar::{ChangeTag, TextDiff};
use std::collections::HashMap;
use std::path::PathBuf;
use tokio::process::Command;

/// The largest file read for an edit's patch.
const READ_MAX: u64 = 1_000_000;

/// The command a turn runs. Nothing is typed to it.
pub(crate) fn command(spawn: &Spawn<'_>) -> (Command, Option<String>) {
    let mut command = Command::new(spawn.program);
    command.args(["--output-format", "stream-json"]);
    if let Session::Resume(id) = spawn.session {
        command.args(["--conversation", id]);
    }
    if let Some(model) = spawn.model {
        command.args(["--model", model]);
    }
    if let Some(effort) = spawn.effort {
        command.args(["--effort", effort]);
    }
    // a thread's permission modes are kept as Claude Code names them
    match spawn.permission_mode {
        Some("bypassPermissions") => command.arg("--dangerously-skip-permissions"),
        Some("acceptEdits") => command.args(["--mode", "accept-edits"]),
        Some("plan") => command.args(["--mode", "plan"]),
        Some("auto") => command.args(["--mode", "auto"]),
        _ => &mut command,
    };
    command.arg(format!("-p={}", spawn.prompt));
    (command, None)
}

/// Reads events into frames, remembering each step until it ends.
pub(crate) struct Import {
    /// The conversation the turn was to resume.
    resuming: Option<String>,
    /// The folder the session works in, which paths are shown from.
    cwd: String,
    /// The model answering: as `init` names it, or else the one asked for.
    model: String,
    /// The step whose answer is being written, and the answer so far.
    writing: Option<(u64, String)>,
    calls: HashMap<u64, Called>,
    /// The turn has said something for the reader.
    said: bool,
    /// Edits that had changed nothing as they ended, by call, whose results are yet to be given.
    late: Vec<(String, Called)>,
}

struct Called {
    parameters: Value,
    /// The file an edit is about to change, as it was: `None` where there was none.
    before: Option<Option<String>>,
}

impl Import {
    pub(crate) fn new(spawn: &Spawn<'_>) -> Self {
        Self {
            resuming: match spawn.session {
                Session::Resume(id) => Some(id.to_string()),
                Session::New(_) => None,
            },
            cwd: String::new(),
            model: spawn.model.unwrap_or_default().to_string(),
            writing: None,
            calls: HashMap::new(),
            said: false,
            late: Vec::new(),
        }
    }

    pub(crate) fn frames(&mut self, line: &str) -> Vec<Frame> {
        let mut frames: Vec<Frame> = self.settle().into_iter().collect();
        frames.extend(self.event(line));
        frames
    }

    /// The results of edits that waited for their files.
    fn settle(&mut self) -> Option<Frame> {
        let late = std::mem::take(&mut self.late);
        let items: Vec<_> = late
            .into_iter()
            .map(|(call, called)| {
                let detail = self.diff(&called).unwrap_or(Detail::None);
                (None, Item::Result { call, ok: true, detail })
            })
            .collect();
        (!items.is_empty()).then_some(Frame::Items(items))
    }

    fn event(&mut self, line: &str) -> Vec<Frame> {
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        let text = |at: &str| frame.pointer(at).and_then(Value::as_str);
        match text("/event") {
            Some("init") => {
                let (Some(session), Some(cwd)) = (text("/conversation_id"), text("/init/cwd"))
                else {
                    return vec![];
                };
                if let Some(asked) = self.resuming.as_deref().filter(|asked| *asked != session) {
                    return vec![Frame::Gone(format!(
                        "Antigravity no longer has this thread's conversation ({asked}) on this \
                         device."
                    ))];
                }
                self.cwd = cwd.to_string();
                if let Some(model) = text("/init/model") {
                    self.model = model.to_string();
                }
                vec![Frame::Init { session: session.to_string(), cwd: cwd.to_string() }]
            }
            Some("step_update") => match frame.get("step_update") {
                Some(step) => self.step(step),
                None => vec![],
            },
            Some("result") => match frame.get("result") {
                Some(result) => self.result(result),
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn step(&mut self, step: &Value) -> Vec<Frame> {
        let text = |key: &str| step.get(key).and_then(Value::as_str);
        let Some(index) = step.get("step_index").and_then(Value::as_u64) else {
            return vec![];
        };
        let state = text("state").unwrap_or_default();
        match text("step_type") {
            Some("agent_response") => {
                let mut frames = Vec::new();
                if let Some(more) = text("text_delta") {
                    if self.writing.as_ref().is_none_or(|(step, _)| *step != index) {
                        self.writing = Some((index, String::new()));
                        frames.push(Frame::Stream(Stream::Begin { thinking: false }));
                    }
                    if let Some((_, written)) = &mut self.writing {
                        written.push_str(more);
                    }
                    frames.push(Frame::Stream(Stream::More(more.to_string())));
                }
                // the step's last words come with its ending
                if state != "ACTIVE"
                    && let Some((_, written)) = self.writing.take_if(|(step, _)| *step == index)
                {
                    frames.extend(self.say(&written));
                }
                frames
            }
            Some("tool") => self.tool(index, state, step),
            _ => vec![],
        }
    }

    fn say(&mut self, text: &str) -> Option<Frame> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.said = true;
        let said = Item::Said { text: text.to_string(), model: self.model.clone() };
        Some(Frame::Items(vec![(None, said)]))
    }

    fn tool(&mut self, index: u64, state: &str, step: &Value) -> Vec<Frame> {
        let info = step.get("tool_info").unwrap_or(&Value::Null);
        let call = index.to_string();
        let mut items = Vec::new();
        if !self.calls.contains_key(&index) {
            let name = step
                .get("tool_name")
                .or(info.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let parameters = info.get("parameters").cloned().unwrap_or(Value::Null);
            let title = self.inside(&title(&parameters));
            // an edit that is already over when first heard of has no before to read
            let before =
                (state == "ACTIVE" && edits(&name)).then(|| path(&parameters).and_then(read));
            items.push((None, Item::Call { call: call.clone(), name, title }));
            self.calls.insert(index, Called { parameters, before });
        }
        if matches!(state, "DONE" | "ERROR")
            && let Some(called) = self.calls.remove(&index)
        {
            let (ok, detail) = self.detail(&called, state == "DONE", info);
            match detail {
                Detail::Diff { added: 0, removed: 0, .. } => self.late.push((call, called)),
                detail => items.push((None, Item::Result { call, ok, detail })),
            }
        }
        if items.is_empty() { vec![] } else { vec![Frame::Items(items)] }
    }

    fn detail(&self, called: &Called, done: bool, info: &Value) -> (bool, Detail) {
        let text = |max: usize, text: &str| {
            let (text, clipped) = head(text, max);
            Detail::Text { text, clipped }
        };
        if !done {
            let why = info.pointer("/error/message").and_then(Value::as_str);
            return (false, text(TEXT_MAX, why.unwrap_or_default()));
        }
        let output = info.get("output").and_then(Value::as_str);
        if let Some(command) = called.parameters.get("CommandLine").and_then(Value::as_str) {
            let (ok, printed) = printed(output.unwrap_or_default());
            let (output, clipped) = tail(&printed, OUTPUT_MAX);
            return (ok, Detail::Command { command: command.to_string(), output, clipped });
        }
        (true, self.diff(called).unwrap_or(Detail::None))
    }

    /// What an edit has done to its file since it began.
    fn diff(&self, called: &Called) -> Option<Detail> {
        let (before, at) = (called.before.as_ref()?, path(&called.parameters)?);
        let before = before.as_deref().unwrap_or_default();
        let after = read(at).unwrap_or_default();
        let (patch, added, removed) = patch(before, &after);
        let (patch, clipped) = head(&patch, PATCH_MAX);
        Some(Detail::Diff { path: self.inside(at), added, removed, patch, clipped })
    }

    fn result(&mut self, result: &Value) -> Vec<Frame> {
        let text = |key: &str| {
            let value = result.get(key).and_then(Value::as_str);
            value.map(str::trim).filter(|text| !text.is_empty())
        };
        let mut frames = Vec::new();
        // an answer that was never streamed is still the answer
        if !self.said
            && let Some(answer) = text("response")
        {
            frames.extend(self.say(answer));
        }
        let denied: Vec<&str> = result
            .get("denied_actions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|action| action.get("display_name").and_then(Value::as_str))
            .collect();
        let failed = text("status") != Some("SUCCESS");
        let frame = if failed {
            Frame::Result { is_error: true, text: text("error").map(str::to_string) }
        } else if !self.said && !denied.is_empty() {
            let why = format!(
                "Antigravity stopped without an answer: it wasn't allowed to use {}. This \
                 thread's permissions decide what it may do without asking.",
                denied.join(", ")
            );
            Frame::Result { is_error: true, text: Some(why) }
        } else {
            Frame::Result { is_error: false, text: text("response").map(str::to_string) }
        };
        frames.push(frame);
        frames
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

/// Whether a tool, as a step names it, changes the file at its path. Steps name tools their own
/// way (`edit_file`, `write_file`), not as the model is offered them.
fn edits(name: &str) -> bool {
    ["edit", "write", "replace", "sed"]
        .iter()
        .any(|verb| name.contains(verb))
}

/// The file a call is about.
fn path(parameters: &Value) -> Option<&str> {
    parameters.get("Path").and_then(Value::as_str)
}

/// A file's text, where there is one of a size worth showing changes to.
fn read(path: &str) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    (size <= READ_MAX)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
}

/// The one argument that says what a tool call was about, on a line: the command or the path
/// where it has one, and else the first it was given in words.
fn title(parameters: &Value) -> String {
    let known = ["CommandLine", "Path"]
        .iter()
        .find_map(|key| parameters.get(key).and_then(Value::as_str));
    let first = || {
        let given = parameters.as_object()?;
        given.values().find_map(Value::as_str)
    };
    one_line(known.or_else(first).unwrap_or_default())
}

/// What a command printed, out of the account Antigravity gives of running it, and whether it
/// succeeded. It ran in a terminal, whose line endings these are.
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

/// The Antigravity CLI on this device.
pub(crate) fn find() -> PathBuf {
    on_this_device("agy", &[".local/bin/agy", ".antigravity/bin/agy"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Harness;
    use serde_json::json;
    use std::path::Path;

    fn spawn<'a>(session: Session<'a>, model: Option<&'a str>) -> Spawn<'a> {
        Spawn {
            harness: Harness::Antigravity,
            program: Path::new("agy"),
            dir: Path::new("/w"),
            session,
            model,
            effort: None,
            permission_mode: None,
            prompt: "hi",
        }
    }

    fn import() -> Import {
        let mut import = Import::new(&spawn(Session::New("unused"), None));
        let init = json!({"event": "init", "conversation_id": "c",
            "init": {"model": "gemini-4-neon-high", "cwd": "/w"}});
        assert_eq!(
            import.frames(&init.to_string()),
            [Frame::Init { session: "c".into(), cwd: "/w".into() }]
        );
        import
    }

    fn step(import: &mut Import, step: Value) -> Vec<Frame> {
        import.frames(&json!({"event": "step_update", "step_update": step}).to_string())
    }

    fn tool(index: u64, state: &str, name: &str, info: Value) -> Value {
        json!({"step_index": index, "state": state, "step_type": "tool", "tool_name": name,
            "tool_info": info})
    }

    #[test]
    fn asks_for_a_turn_as_the_thread_is_set() {
        let args = |spawn: &Spawn| {
            let (command, typed) = command(spawn);
            assert_eq!(typed, None);
            let args = command.as_std().get_args();
            args.map(|arg| arg.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(args(&spawn(Session::New("n"), None)), "--output-format stream-json -p=hi");
        let mut resumed = spawn(Session::Resume("c"), Some("gemini-4-neon"));
        resumed.effort = Some("high");
        resumed.permission_mode = Some("bypassPermissions");
        resumed.prompt = "--help me";
        assert_eq!(
            args(&resumed),
            "--output-format stream-json --conversation c --model gemini-4-neon --effort high \
             --dangerously-skip-permissions -p=--help me"
        );
        let mut edits = spawn(Session::New("n"), None);
        edits.permission_mode = Some("acceptEdits");
        assert!(args(&edits).contains("--mode accept-edits"));
    }

    #[test]
    fn a_conversation_that_is_gone_is_told_by_the_one_begun_instead() {
        let mut import = Import::new(&spawn(Session::Resume("c"), None));
        let init = |id: &str| {
            json!({"event": "init", "conversation_id": id, "init": {"cwd": "/w"}}).to_string()
        };
        let [Frame::Gone(why)] = &import.frames(&init("other"))[..] else {
            panic!("a new conversation passed for the one resumed")
        };
        assert!(why.contains("(c)"), "{why}");
        assert_eq!(
            import.frames(&init("c")),
            [Frame::Init { session: "c".into(), cwd: "/w".into() }]
        );
    }

    #[test]
    fn an_answer_is_written_and_then_said() {
        let mut import = import();
        let answer = |state: &str, more: &str| {
            json!({"step_index": 5, "state": state, "step_type": "agent_response",
                "text_delta": more})
        };
        // a response that only calls a tool says nothing
        let silent = json!({"step_index": 1, "state": "DONE", "step_type": "agent_response"});
        assert_eq!(step(&mut import, silent), []);
        assert_eq!(
            step(&mut import, answer("ACTIVE", "All ")),
            [
                Frame::Stream(Stream::Begin { thinking: false }),
                Frame::Stream(Stream::More("All ".into()))
            ]
        );
        assert_eq!(
            step(&mut import, answer("ACTIVE", "done.")),
            [Frame::Stream(Stream::More("done.".into()))]
        );
        let said = Item::Said { text: "All done.".into(), model: "gemini-4-neon-high".into() };
        assert_eq!(
            step(&mut import, answer("DONE", "\n")),
            [Frame::Stream(Stream::More("\n".into())), Frame::Items(vec![(None, said)])]
        );
        // and the result doesn't say it again
        let result = json!({"event": "result",
            "result": {"status": "SUCCESS", "response": "All done.\n"}});
        assert_eq!(
            import.frames(&result.to_string()),
            [Frame::Result { is_error: false, text: Some("All done.".into()) }]
        );
    }

    #[test]
    fn a_command_keeps_what_it_printed_and_whether_it_succeeded() {
        let mut import = import();
        let ran = |output: &str| {
            json!({"name": "run_command", "output": output,
            "parameters": {"CommandLine": "ls /w"}})
        };
        let began = step(&mut import, tool(2, "ACTIVE", "run_command", ran("")));
        let call =
            Item::Call { call: "2".into(), name: "run_command".into(), title: "ls /w".into() };
        assert_eq!(began, [Frame::Items(vec![(None, call)])]);

        let account = "Created At: 2026-12-10T23:16:07-05:00\nCommand exited with code 0.\n\n\
                       Command output:\nnotes.txt\r\nmade.txt\r\n";
        let done = step(&mut import, tool(2, "DONE", "run_command", ran(account)));
        let detail = Detail::Command {
            command: "ls /w".into(),
            output: "notes.txt\nmade.txt".into(),
            clipped: false,
        };
        let result = Item::Result { call: "2".into(), ok: true, detail };
        assert_eq!(done, [Frame::Items(vec![(None, result)])]);

        step(&mut import, tool(3, "ACTIVE", "run_command", ran("")));
        let account = "Command exited with code 2.\n\nCommand output:\nno such file\r\n";
        let failed = step(&mut import, tool(3, "DONE", "run_command", ran(account)));
        let [Frame::Items(items)] = &failed[..] else { panic!("not items: {failed:?}") };
        assert!(matches!(items[0].1, Item::Result { ok: false, .. }));
    }

    #[test]
    fn a_denied_call_keeps_why() {
        let mut import = import();
        let info = json!({"parameters": {"CommandLine": "rm -rf /"},
            "error": {"type": "TOOL_ERROR", "message": "user denied permission"}});
        // heard of only as it ended
        let denied = step(&mut import, tool(9, "ERROR", "run_command", info));
        let call =
            Item::Call { call: "9".into(), name: "run_command".into(), title: "rm -rf /".into() };
        let detail = Detail::Text { text: "user denied permission".into(), clipped: false };
        let result = Item::Result { call: "9".into(), ok: false, detail };
        assert_eq!(denied, [Frame::Items(vec![(None, call), (None, result)])]);
    }

    #[test]
    fn an_edit_is_the_difference_it_made_to_the_file() {
        let dir = std::env::temp_dir().join(format!("lb-thread-agy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = dir.to_str().unwrap();
        let mut import = Import::new(&spawn(Session::New("unused"), None));
        let init = json!({"event": "init", "conversation_id": "c", "init": {"cwd": cwd}});
        import.frames(&init.to_string());

        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "one\ntwo\nthree\n").unwrap();
        let info = json!({"name": "edit_file", "parameters": {"Path": notes.to_str().unwrap()}});
        let began = step(&mut import, tool(4, "ACTIVE", "edit_file", info.clone()));
        let call =
            Item::Call { call: "4".into(), name: "edit_file".into(), title: "notes.txt".into() };
        assert_eq!(began, [Frame::Items(vec![(None, call)])]);
        std::fs::write(&notes, "one\n2\n2.5\nthree\n").unwrap();
        let done = step(&mut import, tool(4, "DONE", "edit_file", info));
        let detail = Detail::Diff {
            path: "notes.txt".into(),
            added: 2,
            removed: 1,
            patch: "@@ -1,3 +1,4 @@\n one\n-two\n+2\n+2.5\n three".into(),
            clipped: false,
        };
        let result = Item::Result { call: "4".into(), ok: true, detail };
        assert_eq!(done, [Frame::Items(vec![(None, result)])]);

        // a new file is all added
        let made = dir.join("made.txt");
        let info = json!({"name": "write_file", "parameters": {"Path": made.to_str().unwrap()}});
        step(&mut import, tool(5, "ACTIVE", "write_file", info.clone()));
        std::fs::write(&made, "a\nb\nc\n").unwrap();
        let done = step(&mut import, tool(5, "DONE", "write_file", info));
        let [Frame::Items(items)] = &done[..] else { panic!("not items: {done:?}") };
        let Item::Result { detail: Detail::Diff { path, added: 3, removed: 0, .. }, .. } =
            &items[0].1
        else {
            panic!("not a new file's result: {items:?}")
        };
        assert_eq!(path, "made.txt");

        // a file that isn't there yet as its step ends is read when the next event comes
        let late = dir.join("late.txt");
        let info = json!({"name": "write_file", "parameters": {"Path": late.to_str().unwrap()}});
        step(&mut import, tool(7, "ACTIVE", "write_file", info.clone()));
        assert_eq!(step(&mut import, tool(7, "DONE", "write_file", info)), []);
        std::fs::write(&late, "a\nb\n").unwrap();
        let next = json!({"step_index": 8, "state": "DONE", "step_type": "agent_response"});
        let settled = step(&mut import, next);
        let [Frame::Items(items)] = &settled[..] else { panic!("not items: {settled:?}") };
        assert!(matches!(
            &items[0].1,
            Item::Result { call, detail: Detail::Diff { added: 2, removed: 0, .. }, .. }
                if call == "7"
        ));

        // a read is a call with a path too, and changes nothing
        let info = json!({"name": "read_file", "parameters": {"Path": notes.to_str().unwrap()},
            "output": "4 lines"});
        step(&mut import, tool(6, "ACTIVE", "read_file", info.clone()));
        let done = step(&mut import, tool(6, "DONE", "read_file", info));
        let result = Item::Result { call: "6".into(), ok: true, detail: Detail::None };
        assert_eq!(done, [Frame::Items(vec![(None, result)])]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_how_the_turn_came_out() {
        let result = |result: Value| json!({"event": "result", "result": result}).to_string();
        let failed = result(json!({"status": "ERROR", "response": "", "error": "interrupted",
            "finished_reason": "interrupted"}));
        assert_eq!(
            import().frames(&failed),
            [Frame::Result { is_error: true, text: Some("interrupted".into()) }]
        );

        // a turn that was denied what it needed and said nothing reports success
        let denied = result(json!({"status": "SUCCESS", "response": "",
            "denied_actions": [{"action": "command", "display_name": "Bash"}]}));
        let [Frame::Result { is_error: true, text: Some(why) }] = &import().frames(&denied)[..]
        else {
            panic!("a turn denied its work passed for done")
        };
        assert!(why.contains("Bash"), "{why}");

        // an answer that wasn't streamed is said from the result
        let unstreamed = result(json!({"status": "SUCCESS", "response": "Hi!\n"}));
        let said = Item::Said { text: "Hi!".into(), model: "gemini-4-neon-high".into() };
        assert_eq!(
            import().frames(&unstreamed),
            [
                Frame::Items(vec![(None, said)]),
                Frame::Result { is_error: false, text: Some("Hi!".into()) }
            ]
        );
        assert_eq!(import().frames("not json"), []);
        assert_eq!(import().frames("{\"event\":\"something_new\"}"), []);
    }
}
