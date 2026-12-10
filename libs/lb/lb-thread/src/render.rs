//! What a thread's lines show a reader. One line renders on its own, so a turn in progress and a
//! thread followed from another device read the same.

use lb_rs::model::thread::{Body, Buffer, Checkout, Line, Outcome};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    /// Someone claimed the thread with a message.
    Prompt { by: String, device: String, text: String, checkout: Option<Checkout> },
    /// The agent's words.
    Text(String),
    /// A tool the agent called.
    Tool { name: String, summary: String },
    /// A turn ended. `by` is who wrote the ending.
    End { by: String, outcome: Outcome, detail: Option<String> },
}

pub fn items(line: &Line) -> Vec<Item> {
    match &line.body {
        Body::Start { prompt, checkout, .. } => vec![Item::Prompt {
            by: line.by.clone(),
            device: line.device.clone(),
            text: prompt.clone(),
            checkout: checkout.clone(),
        }],
        // a subagent's transcript is its own conversation; the session shows its result
        Body::Entries { file: Some(_), .. } => vec![],
        Body::Entries { entries, .. } => entries.iter().flat_map(entry_items).collect(),
        Body::End { outcome, detail, .. } => {
            vec![Item::End { by: line.by.clone(), outcome: *outcome, detail: detail.clone() }]
        }
    }
}

/// The parts of one Claude Code transcript entry worth showing. The format is Claude Code's own
/// and not a promised one, so anything unrecognized shows nothing.
fn entry_items(entry: &Value) -> Vec<Item> {
    if entry.get("type").and_then(Value::as_str) != Some("assistant")
        || entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
        // Claude Code's own filler, e.g. the reply it writes in for a turn that was stopped
        || entry.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>")
    {
        return vec![];
    }
    let Some(blocks) = entry.pointer("/message/content").and_then(Value::as_array) else {
        return vec![];
    };
    blocks
        .iter()
        .filter_map(|block| match block.get("type").and_then(Value::as_str)? {
            "text" => {
                let text = block.get("text")?.as_str()?.trim();
                (!text.is_empty()).then(|| Item::Text(text.to_string()))
            }
            "tool_use" => Some(Item::Tool {
                name: block.get("name")?.as_str()?.to_string(),
                summary: block.get("input").map(tool_summary).unwrap_or_default(),
            }),
            _ => None,
        })
        .collect()
}

/// The one argument that says what a tool call was about.
fn tool_summary(input: &Value) -> String {
    const KEYS: [&str; 9] = [
        "file_path",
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
    let mut line: String = value
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(100)
        .collect();
    if line.len() < value.len() {
        line.push('…');
    }
    line
}

/// A turn as a reader follows it: the message, what the agent did, and what it answered.
#[derive(Clone, PartialEq, Debug)]
pub struct TurnView {
    pub id: Uuid,
    pub by: String,
    pub device: String,
    pub prompt: String,
    /// When it was sent, in milliseconds since the epoch on the sender's clock.
    pub started: i64,
    pub ended: Option<Ended>,
    /// The latest time any line of the turn was written.
    pub last_activity: i64,
    /// The model that answered, as Claude Code names it, or the one asked for until it has.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The thinking, tool calls and passing remarks on the way to the answer, in order.
    pub steps: Vec<Step>,
    /// What the agent said last: the answer once the turn has ended.
    pub answer: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Ended {
    pub at: i64,
    pub outcome: Outcome,
    pub detail: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Step {
    Thought(String),
    Said(String),
    Tool(Tool),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Tool {
    pub id: String,
    pub name: String,
    /// What the call was about: a path, a command, a pattern.
    pub target: String,
    /// Lines an edit added and took away.
    pub added: Option<usize>,
    pub removed: Option<usize>,
    /// Its result is in.
    pub done: bool,
    pub failed: bool,
}

impl Tool {
    /// What the call did, in a word, or is doing while its result is out.
    pub fn verb(&self) -> &str {
        let (done, doing) = match self.name.as_str() {
            "Read" => ("Read", "Reading"),
            "Edit" | "MultiEdit" | "NotebookEdit" => ("Edited", "Editing"),
            "Write" => ("Wrote", "Writing"),
            "Bash" => ("Ran", "Running"),
            "Grep" | "WebSearch" => ("Searched", "Searching"),
            "Glob" => ("Listed", "Listing"),
            "WebFetch" => ("Fetched", "Fetching"),
            "Agent" | "Task" => ("Delegated", "Delegating"),
            "Skill" => ("Used", "Using"),
            "TodoWrite" => ("Updated todos", "Updating todos"),
            name => (name, name),
        };
        if self.done { done } else { doing }
    }
}

/// Every turn of the thread, in the order they began.
pub fn turns(buffer: &Buffer) -> Vec<TurnView> {
    let mut views: Vec<TurnView> = buffer
        .turns()
        .into_iter()
        .map(|turn| TurnView {
            id: turn.id,
            by: turn.start.by.clone(),
            device: turn.start.device.clone(),
            prompt: turn.prompt.to_string(),
            started: turn.start.ts,
            ended: turn.end.map(|(line, outcome)| Ended {
                at: line.ts,
                outcome,
                detail: match &line.body {
                    Body::End { detail, .. } => detail.clone(),
                    _ => None,
                },
            }),
            last_activity: turn.last_activity,
            model: turn.model.map(str::to_string),
            effort: turn.effort.map(str::to_string),
            steps: Vec::new(),
            answer: String::new(),
        })
        .collect();
    let mut answered: Vec<bool> = vec![false; views.len()];
    for line in buffer.lines() {
        let Body::Entries { turn, file: None, entries } = &line.body else { continue };
        let Some(at) = views.iter().position(|view| view.id == *turn) else { continue };
        for entry in entries {
            answered[at] |= follow(&mut views[at], entry, answered[at]);
        }
    }
    for view in &mut views {
        let said = view
            .steps
            .iter()
            .rev()
            .take_while(|step| matches!(step, Step::Said(_)))
            .count();
        let answer: Vec<String> = view
            .steps
            .drain(view.steps.len() - said..)
            .filter_map(|step| match step {
                Step::Said(text) => Some(text),
                _ => None,
            })
            .collect();
        view.answer = answer.join("\n\n");
    }
    views
}

/// Adds what `entry` shows to `view`. Returns whether the entry named the model that answered.
fn follow(view: &mut TurnView, entry: &Value, answered: bool) -> bool {
    fn text<'a>(value: &'a Value, at: &str) -> Option<&'a str> {
        value.pointer(at).and_then(Value::as_str).map(str::trim)
    }
    if entry.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let blocks = entry.pointer("/message/content").and_then(Value::as_array);
    match (text(entry, "/type"), blocks) {
        (Some("user"), Some(blocks)) => {
            for block in blocks {
                if text(block, "/type") != Some("tool_result") {
                    continue;
                }
                let id = text(block, "/tool_use_id").unwrap_or_default();
                for step in &mut view.steps {
                    if let Step::Tool(tool) = step
                        && tool.id == id
                    {
                        tool.done = true;
                        tool.failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
                    }
                }
            }
            false
        }
        (Some("assistant"), Some(blocks)) => {
            let model = text(entry, "/message/model");
            if model == Some("<synthetic>") {
                return false;
            }
            if let (false, Some(model)) = (answered, model) {
                view.model = Some(model.to_string());
            }
            if let Some(effort) = text(entry, "/effort") {
                view.effort = Some(effort.to_string());
            }
            let cwd = text(entry, "/cwd").unwrap_or_default();
            for block in blocks {
                let step = match text(block, "/type") {
                    Some("thinking") => text(block, "/thinking")
                        .filter(|thought| !thought.is_empty())
                        .map(|thought| Step::Thought(thought.to_string())),
                    Some("text") => text(block, "/text")
                        .filter(|said| !said.is_empty())
                        .map(|said| Step::Said(said.to_string())),
                    Some("tool_use") => tool(block, cwd).map(Step::Tool),
                    _ => None,
                };
                view.steps.extend(step);
            }
            model.is_some()
        }
        _ => false,
    }
}

fn tool(block: &Value, cwd: &str) -> Option<Tool> {
    let name = block.get("name")?.as_str()?.to_string();
    let input = block.get("input").unwrap_or(&Value::Null);
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let (added, removed) = match name.as_str() {
        "Edit" => {
            changed(text("old_string").unwrap_or_default(), text("new_string").unwrap_or_default())
        }
        "MultiEdit" => input
            .get("edits")
            .and_then(Value::as_array)
            .map(|edits| {
                edits.iter().fold((0, 0), |(added, removed), edit| {
                    let part =
                        |key: &str| edit.get(key).and_then(Value::as_str).unwrap_or_default();
                    let (a, r) = changed(part("old_string"), part("new_string"));
                    (added + a, removed + r)
                })
            })
            .unwrap_or_default(),
        "Write" => (text("content").unwrap_or_default().lines().count(), 0),
        _ => (0, 0),
    };
    let edits = matches!(name.as_str(), "Edit" | "MultiEdit" | "Write");
    let mut target = tool_summary(input);
    // a path inside the folder the turn ran in reads better from there
    if let Some(inside) = target
        .strip_prefix(cwd)
        .and_then(|rest| rest.strip_prefix('/'))
        && !cwd.is_empty()
    {
        target = inside.to_string();
    }
    Some(Tool {
        id: block
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        name,
        target,
        added: edits.then_some(added),
        removed: (edits && removed > 0).then_some(removed),
        done: false,
        failed: false,
    })
}

/// How many lines replacing `old` with `new` adds and takes away, not counting the lines the
/// two begin and end with alike.
fn changed(old: &str, new: &str) -> (usize, usize) {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let same = |a: (&&str, &&str)| a.0 == a.1;
    let head = old.iter().zip(&new).take_while(|&a| same(a)).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|&a| same(a))
        .count();
    (new.len() - head - tail, old.len() - head - tail)
}

/// A model as people call it: `claude-sonnet-5-5` is "Sonnet 5.5".
pub fn model_name(id: &str) -> String {
    let parts: Vec<&str> = id
        .trim_start_matches("claude-")
        .split('-')
        // a release date, or a variant tag such as `[1m]`
        .filter(|part| !(part.len() == 8 && part.chars().all(|c| c.is_ascii_digit())))
        .collect();
    let numeric = |part: &str| part.chars().all(|c| c.is_ascii_digit());
    let words: Vec<String> = parts
        .iter()
        .filter(|part| !numeric(part))
        .map(|word| {
            let mut letters = word.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect(),
                None => String::new(),
            }
        })
        .collect();
    let version: Vec<&str> = parts.iter().copied().filter(|part| numeric(part)).collect();
    [words.join(" "), version.join(".")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A length of time as a status line states it: "48s", "1m 12s", "2h 5m".
pub fn duration(ms: i64) -> String {
    let secs = (ms.max(0) / 1000) as u64;
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: "a".into(), device: "d".into(), body }
    }

    #[test]
    fn shows_text_and_tools_and_skips_the_rest() {
        let entries = vec![
            json!({"type": "attachment", "content": "noise"}),
            json!({"type": "user", "message": {"role": "user", "content": "hi"}}),
            json!({"type": "assistant", "message": {"content": [
                {"type": "thinking", "thinking": "hm"},
                {"type": "text", "text": " hello \n"},
                {"type": "tool_use", "name": "Bash", "input": {"command": "ls\npwd"}},
            ]}}),
            json!({"type": "assistant", "isSidechain": true, "message": {"content": [
                {"type": "text", "text": "subagent chatter"},
            ]}}),
            json!({"type": "assistant", "message": {"model": "<synthetic>", "content": [
                {"type": "text", "text": "No response requested."},
            ]}}),
        ];
        let shown = items(&line(Body::Entries { turn: Uuid::new_v4(), file: None, entries }));
        assert_eq!(
            shown,
            vec![
                Item::Text("hello".into()),
                Item::Tool { name: "Bash".into(), summary: "ls…".into() },
            ]
        );
    }

    #[test]
    fn subagent_files_show_nothing() {
        let entries = vec![json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "inner"},
        ]}})];
        let file = Some("s/subagents/agent-1.jsonl".to_string());
        assert!(items(&line(Body::Entries { turn: Uuid::new_v4(), file, entries })).is_empty());
    }

    #[test]
    fn a_turn_reads_as_steps_and_an_answer() {
        let turn = Uuid::new_v4();
        let mut buffer = Buffer::default();
        buffer.push(Line {
            ts: 1_000,
            ..line(Body::Start {
                turn,
                prompt: "fix it".into(),
                checkout: None,
                model: Some("sonnet".into()),
                effort: None,
            })
        });
        let assistant = |content: Value| {
            json!({"type": "assistant", "cwd": "/work/repo", "effort": "high",
                "message": {"model": "claude-sonnet-5-5", "content": content}})
        };
        let entries = vec![
            assistant(json!([{"type": "thinking", "thinking": "Looking at the claim.\n\n"}])),
            assistant(json!([{"type": "text", "text": "I'll read it first."}])),
            assistant(json!([{"type": "tool_use", "id": "t1", "name": "Read",
                "input": {"file_path": "/work/repo/src/lib.rs"}}])),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "…"}]}}),
            assistant(json!([{"type": "tool_use", "id": "t2", "name": "Edit", "input": {
                "file_path": "/work/repo/src/lib.rs",
                "old_string": "a\nb\nc", "new_string": "a\nx\ny\nc"}}])),
            assistant(json!([{"type": "text", "text": "Fixed."}])),
            assistant(json!([{"type": "text", "text": "It now uses server order."}])),
        ];
        buffer.push(line(Body::Entries { turn, file: None, entries }));
        buffer.push(Line {
            ts: 73_000,
            ..line(Body::End { turn, outcome: Outcome::Done, detail: None })
        });

        let views = turns(&buffer);
        let view = &views[0];
        assert_eq!(view.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(view.effort.as_deref(), Some("high"));
        assert_eq!(view.answer, "Fixed.\n\nIt now uses server order.");
        assert_eq!(view.ended.as_ref().map(|e| e.at - view.started), Some(72_000));
        let tool = |id: &str, name: &str, added, removed, done| {
            Step::Tool(Tool {
                id: id.into(),
                name: name.into(),
                target: "src/lib.rs".into(),
                added,
                removed,
                done,
                failed: false,
            })
        };
        assert_eq!(
            view.steps,
            vec![
                Step::Thought("Looking at the claim.".into()),
                Step::Said("I'll read it first.".into()),
                tool("t1", "Read", None, None, true),
                tool("t2", "Edit", Some(2), Some(1), false),
            ]
        );
        let verbs: Vec<&str> = view
            .steps
            .iter()
            .filter_map(|step| match step {
                Step::Tool(tool) => Some(tool.verb()),
                _ => None,
            })
            .collect();
        assert_eq!(verbs, vec!["Read", "Editing"]);
    }

    #[test]
    fn names_models_and_lengths_of_time() {
        assert_eq!(model_name("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(model_name("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_name("opus"), "Opus");
        assert_eq!(duration(48_900), "48s");
        assert_eq!(duration(72_000), "1m 12s");
        assert_eq!(duration(7_500_000), "2h 5m");
        assert_eq!(duration(-5), "0s");
    }
}
