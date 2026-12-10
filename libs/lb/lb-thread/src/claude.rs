//! Claude Code as a child process, the way its Agent SDK drives it.
//!
//! Claude Code keeps a session in a JSONL file on the device that ran it and can only resume from
//! such a file. Two things make a session portable. Before a turn, the thread's entries are
//! written out as that file and passed with `--resume <path>`. During the turn, `--session-mirror`
//! has Claude Code print each batch of entries it writes as a `transcript_mirror` frame on stdout,
//! which is how they get back into the thread. `--thinking-display summarized` has it include
//! the text of its thinking, which it otherwise leaves out. Both flags are the SDK's own and not
//! in `--help`, so a Claude Code release can change them; `claude 2.1.337` is the version this
//! was written against.

use crate::Error;
use lb_rs::model::thread::Buffer;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Writes the thread's session where Claude Code can resume it, replacing what an earlier turn
/// left: the thread is the only copy that counts. Returns the session's file, or `None` when no
/// turn has ended yet.
pub(crate) fn materialize(
    cache: &Path, thread: Uuid, buffer: &Buffer,
) -> Result<Option<PathBuf>, Error> {
    let dir = cache.join(thread.to_string());
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    let Some(session) = buffer.session_id() else {
        return Ok(None);
    };
    let main = dir.join(format!("{session}.jsonl"));
    for (file, entries) in buffer.files() {
        let path = match file {
            None => main.clone(),
            // the name came from whoever wrote the line, so it gets no say outside `dir`
            Some(file) => dir.join(contained(file).ok_or_else(|| {
                Error::Thread(format!("the thread names a transcript outside its folder: {file}"))
            })?),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut jsonl = String::new();
        for entry in entries {
            jsonl.push_str(&entry.to_string());
            jsonl.push('\n');
        }
        std::fs::write(path, jsonl)?;
    }
    Ok(Some(main))
}

/// `file` as a path that stays inside the folder it's joined to.
fn contained(file: &str) -> Option<&Path> {
    let path = Path::new(file);
    let plain = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    (plain && !file.is_empty() && file.ends_with(".jsonl")).then_some(path)
}

/// Names the transcript files Claude Code reports writing, relative to the session's own.
#[derive(Default)]
pub(crate) struct Files {
    /// The folder holding the session's file, once a frame has named it.
    session_dir: Option<PathBuf>,
}

impl Files {
    /// `None` for the session's own file, otherwise the name to store the file's entries under.
    pub(crate) fn name(&mut self, file_path: &str) -> Option<String> {
        let path = Path::new(file_path);
        let in_subagents = path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|dir| dir == "subagents");
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        if !in_subagents && stem.is_some_and(|stem| Uuid::parse_str(stem).is_ok()) {
            self.session_dir = path.parent().map(Path::to_path_buf);
            return None;
        }
        let relative = self
            .session_dir
            .as_deref()
            .and_then(|dir| path.strip_prefix(dir).ok())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                // no session file seen yet: keep what a subagent path always ends with,
                // `<session>/subagents/<file>`, or failing that the file's name
                let parts: Vec<_> = path.components().collect();
                let keep = if in_subagents { 3 } else { 1 };
                parts[parts.len().saturating_sub(keep)..].iter().collect()
            });
        Some(relative.to_string_lossy().into_owned())
    }
}

pub(crate) struct Spawn<'a> {
    pub claude: &'a Path,
    pub dir: &'a Path,
    pub resume: Option<&'a Path>,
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
    let mut command = Command::new(spawn.claude);
    command.current_dir(spawn.dir).args([
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--session-mirror",
        "--include-partial-messages",
        "--thinking-display",
        "summarized",
    ]);
    if let Some(resume) = spawn.resume {
        command.arg("--resume").arg(resume);
    }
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

    pub(crate) async fn kill(mut self) {
        let _ = self.child.kill().await;
        self.stderr.abort();
    }
}

/// A line of Claude Code's stdout that matters here.
pub(crate) enum Frame {
    /// Entries it wrote to `file_path`.
    Mirror {
        file_path: String,
        entries: Vec<Value>,
    },
    /// How the turn came out, in its own words.
    Result {
        is_error: bool,
        text: Option<String>,
    },
    /// The reply as it's being written, ahead of the entry that will hold it.
    Stream(Stream),
    Other,
}

pub(crate) enum Stream {
    /// A block of the reply began: thinking, or words for the reader.
    Begin {
        thinking: bool,
    },
    More(String),
    /// The block is complete; its entry follows.
    End,
}

pub(crate) fn frame(line: &str) -> Frame {
    let Ok(mut value) = serde_json::from_str::<Value>(line) else {
        return Frame::Other;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("transcript_mirror") => {
            let file_path = value.get("filePath").and_then(Value::as_str);
            let Some(file_path) = file_path.map(str::to_string) else {
                return Frame::Other;
            };
            match value.get_mut("entries").map(Value::take) {
                Some(Value::Array(entries)) => Frame::Mirror { file_path, entries },
                _ => Frame::Other,
            }
        }
        Some("result") => Frame::Result {
            is_error: value
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text: value
                .get("result")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        Some("stream_event") => stream(&value).map_or(Frame::Other, Frame::Stream),
        _ => Frame::Other,
    }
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

/// Takes out of Claude Code's entries what a thread has no use for, which is most of their
/// size: its record of each request, the snapshot of its prompt and skills it writes again
/// every turn, and the second copy of each tool result it keeps for its own display. None of it
/// is read on resume.
#[derive(Default)]
pub(crate) struct Slim {
    /// Entries left out, with the entry each followed, for joining the chain across them.
    dropped: HashMap<String, Option<String>>,
}

impl Slim {
    pub(crate) fn apply(&mut self, entries: Vec<Value>) -> Vec<Value> {
        let text = |entry: &Value, at: &str| {
            entry
                .pointer(at)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let mut kept = Vec::with_capacity(entries.len());
        for mut entry in entries {
            let kind = text(&entry, "/type").unwrap_or_default();
            let rewritten_each_turn = kind == "attachment"
                && matches!(
                    text(&entry, "/attachment/type").as_deref(),
                    Some("prompt_snapshot" | "skill_listing")
                );
            if kind.starts_with("api-request") || rewritten_each_turn {
                if let Some(uuid) = text(&entry, "/uuid") {
                    self.dropped.insert(uuid, text(&entry, "/parentUuid"));
                }
                continue;
            }
            let mut parent = text(&entry, "/parentUuid");
            let mut moved = false;
            while let Some(above) = parent.as_ref().and_then(|p| self.dropped.get(p)) {
                parent = above.clone();
                moved = true;
            }
            if let Some(fields) = entry.as_object_mut() {
                fields.remove("toolUseResult");
                if moved {
                    fields.insert("parentUuid".into(), parent.map_or(Value::Null, Value::String));
                }
            }
            kept.push(entry);
        }
        kept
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
    use lb_rs::model::thread::{Body, Line, Outcome};
    use serde_json::json;

    fn line(body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: "a".into(), device: "d".into(), body }
    }

    fn entries(file: Option<&str>, entries: Vec<Value>) -> Line {
        line(Body::Entries { turn: Uuid::nil(), file: file.map(str::to_string), entries })
    }

    /// A thread of one ended turn that wrote `lines`.
    fn ended(lines: Vec<Line>) -> Buffer {
        let turn = Uuid::nil();
        let mut buffer = Buffer::default();
        buffer.push(line(Body::Start {
            turn,
            prompt: "p".into(),
            checkout: None,
            model: None,
            effort: None,
        }));
        for line in lines {
            buffer.push(line);
        }
        buffer.push(line(Body::End { turn, outcome: Outcome::Done, detail: None }));
        buffer
    }

    fn cache() -> PathBuf {
        std::env::temp_dir().join(format!("lb-thread-test-{}", Uuid::new_v4()))
    }

    #[test]
    fn materializes_the_session_and_its_subagents() {
        let session = Uuid::new_v4();
        let sub = format!("{session}/subagents/agent-1.jsonl");
        let buffer = ended(vec![
            entries(None, vec![json!({"type": "user", "sessionId": session})]),
            entries(Some(&sub), vec![json!({"n": 1})]),
            entries(None, vec![json!({"type": "assistant"})]),
        ]);

        let (cache, thread) = (cache(), Uuid::new_v4());
        let main = materialize(&cache, thread, &buffer).unwrap().unwrap();
        assert_eq!(
            main,
            cache
                .join(thread.to_string())
                .join(format!("{session}.jsonl"))
        );
        assert_eq!(
            std::fs::read_to_string(&main).unwrap(),
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"{session}\"}}\n{{\"type\":\"assistant\"}}\n"
            )
        );
        let sub = cache.join(thread.to_string()).join(sub);
        assert_eq!(std::fs::read_to_string(sub).unwrap(), "{\"n\":1}\n");
        std::fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    fn a_thread_without_entries_has_nothing_to_resume() {
        let (cache, thread) = (cache(), Uuid::new_v4());
        assert_eq!(materialize(&cache, thread, &Buffer::default()).unwrap(), None);
    }

    #[test]
    fn refuses_a_transcript_name_that_leaves_the_folder() {
        for name in ["../../evil.jsonl", "/etc/evil.jsonl", "a/../../b.jsonl", "notes.txt", ""] {
            let buffer = ended(vec![
                entries(None, vec![json!({"sessionId": Uuid::new_v4()})]),
                entries(Some(name), vec![json!({})]),
            ]);
            let result = materialize(&cache(), Uuid::new_v4(), &buffer);
            assert!(matches!(result, Err(Error::Thread(_))), "{name:?} was accepted");
        }
    }

    #[test]
    fn names_files_relative_to_the_session() {
        let session = Uuid::new_v4();
        let mut files = Files::default();
        let sub = format!("/x/projects/key/{session}/subagents/agent-7.jsonl");
        // before the session's file is known, a subagent path keeps its usual tail
        assert_eq!(files.name(&sub), Some(format!("{session}/subagents/agent-7.jsonl")));
        assert_eq!(files.name(&format!("/x/projects/key/{session}.jsonl")), None);
        assert_eq!(files.name(&sub), Some(format!("{session}/subagents/agent-7.jsonl")));
        assert_eq!(files.name("/elsewhere/odd.jsonl"), Some("odd.jsonl".into()));
    }

    #[test]
    fn reads_the_frames_that_matter() {
        let mirror = json!({"type": "transcript_mirror", "filePath": "/a/b.jsonl",
            "entries": [{"type": "user"}]});
        match frame(&mirror.to_string()) {
            Frame::Mirror { file_path, entries } => {
                assert_eq!(file_path, "/a/b.jsonl");
                assert_eq!(entries, vec![json!({"type": "user"})]);
            }
            _ => panic!("not a mirror frame"),
        }
        let result = json!({"type": "result", "is_error": true, "result": "nope"});
        assert!(matches!(
            frame(&result.to_string()),
            Frame::Result { is_error: true, text: Some(text) } if text == "nope"
        ));
        assert!(matches!(frame("{\"type\":\"assistant\"}"), Frame::Other));
        assert!(matches!(frame("not json"), Frame::Other));
    }

    #[test]
    fn reads_the_reply_as_it_is_written() {
        let event = |event: Value| {
            frame(
                &json!({"type": "stream_event", "parent_tool_use_id": null, "event": event})
                    .to_string(),
            )
        };
        let begin =
            event(json!({"type": "content_block_start", "content_block": {"type": "thinking"}}));
        assert!(matches!(begin, Frame::Stream(Stream::Begin { thinking: true })));
        let more = event(
            json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}}),
        );
        assert!(matches!(more, Frame::Stream(Stream::More(text)) if text == "hi"));
        assert!(matches!(event(json!({"type": "content_block_stop"})), Frame::Stream(Stream::End)));
        // a tool call's arguments and a subagent's reply aren't the session's words
        let args =
            event(json!({"type": "content_block_delta", "delta": {"type": "input_json_delta"}}));
        assert!(matches!(args, Frame::Other));
        let sub = json!({"type": "stream_event", "parent_tool_use_id": "toolu_1",
            "event": {"type": "content_block_stop"}});
        assert!(matches!(frame(&sub.to_string()), Frame::Other));
    }

    #[test]
    fn slims_entries_and_joins_the_chain_across_what_it_drops() {
        let mut slim = Slim::default();
        let first = slim.apply(vec![
            json!({"type": "user", "uuid": "1", "parentUuid": null}),
            json!({"type": "attachment", "uuid": "2", "parentUuid": "1",
                "attachment": {"type": "prompt_snapshot"}}),
            json!({"type": "attachment", "uuid": "3", "parentUuid": "2",
                "attachment": {"type": "skill_listing"}}),
            json!({"type": "api-request-blob", "message": "big"}),
        ]);
        assert_eq!(first, vec![json!({"type": "user", "uuid": "1", "parentUuid": null})]);
        // the next batch follows an entry dropped from the one before
        let second = slim.apply(vec![
            json!({"type": "attachment", "uuid": "4", "parentUuid": "3",
                "attachment": {"type": "date"}}),
            json!({"type": "user", "uuid": "5", "parentUuid": "4", "toolUseResult": {"file": "big"},
                "message": {"content": [{"type": "tool_result", "content": "kept"}]}}),
        ]);
        assert_eq!(
            second,
            vec![
                json!({"type": "attachment", "uuid": "4", "parentUuid": "1",
                    "attachment": {"type": "date"}}),
                json!({"type": "user", "uuid": "5", "parentUuid": "4",
                    "message": {"content": [{"type": "tool_result", "content": "kept"}]}}),
            ]
        );
    }
}
