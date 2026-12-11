//! What a thread's lines show a reader. One line renders on its own, so a turn in progress and a
//! thread followed from another device read the same.

use lb_rs::model::thread::{self, Body, Buffer, Checkout, Detail, Line, Outcome};
use uuid::Uuid;

#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    /// Someone sent a message.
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
        // a subagent's work is its own conversation; the session shows its result
        Body::Item { agent: Some(_), .. } => vec![],
        Body::Item { item, .. } => match item {
            thread::Item::Said { text, .. } => vec![Item::Text(text.clone())],
            thread::Item::Call { name, title, .. } => {
                vec![Item::Tool { name: name.clone(), summary: title.clone() }]
            }
            thread::Item::Subagent { title, .. } => {
                vec![Item::Tool { name: "Task".into(), summary: title.clone() }]
            }
            _ => vec![],
        },
        Body::End { outcome, detail, .. } => {
            vec![Item::End { by: line.by.clone(), outcome: *outcome, detail: detail.clone() }]
        }
        Body::Fork { .. } | Body::Session { .. } => vec![],
    }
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
    /// The model that answered, as the harness names it, or the one asked for until it has.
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
    /// Something that happened to the session, in a few words.
    Note(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Tool {
    pub id: String,
    pub name: String,
    /// What the call was about: a path, a command, a pattern.
    pub target: String,
    /// Lines an edit added and took away.
    pub added: Option<u32>,
    pub removed: Option<u32>,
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
        // a subagent's work stays behind the step that began it
        let Body::Item { turn, agent: None, item } = &line.body else { continue };
        let Some(at) = views.iter().position(|view| view.id == *turn) else { continue };
        answered[at] |= follow(&mut views[at], item, answered[at]);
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

/// Adds what `item` shows to `view`. Returns whether the item named the model that answered.
fn follow(view: &mut TurnView, item: &thread::Item, answered: bool) -> bool {
    let tool = |id: &str, name: &str, target: &str| {
        Step::Tool(Tool {
            id: id.to_string(),
            name: name.to_string(),
            target: target.to_string(),
            added: None,
            removed: None,
            done: false,
            failed: false,
        })
    };
    match item {
        thread::Item::Said { text, model } => {
            // a harness that doesn't say which model answered leaves the one asked for
            if !answered && !model.is_empty() {
                view.model = Some(model.clone());
            }
            view.steps.push(Step::Said(text.clone()));
            return true;
        }
        thread::Item::Thought { text } => view.steps.push(Step::Thought(text.clone())),
        thread::Item::Call { call, name, title } => view.steps.push(tool(call, name, title)),
        thread::Item::Subagent { agent, title, .. } => view.steps.push(tool(agent, "Task", title)),
        thread::Item::Result { call, ok, detail } => {
            for step in &mut view.steps {
                if let Step::Tool(tool) = step
                    && tool.id == *call
                {
                    tool.done = true;
                    tool.failed = !ok;
                    if let Detail::Diff { added, removed, .. } = detail {
                        tool.added = Some(*added);
                        tool.removed = Some(*removed).filter(|removed| *removed > 0);
                    }
                }
            }
        }
        thread::Item::Compacted { .. } => view
            .steps
            .push(Step::Note("Summarized the conversation to make room".into())),
    }
    false
}

/// A model as people call it: `claude-sonnet-5-5` is "Sonnet 5.5", and `gemini-4-neon-high` is
/// "Gemini 4 Neon High".
pub fn model_name(id: &str) -> String {
    // Gemini's names read in the order they're written
    if id.starts_with("gemini-") {
        let words = id.split('-').map(|word| {
            let mut letters = word.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect::<String>(),
                None => String::new(),
            }
        });
        return words.collect::<Vec<_>>().join(" ");
    }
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

    fn line(body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: "a".into(), device: "d".into(), body }
    }

    fn call(id: &str, name: &str, title: &str) -> thread::Item {
        thread::Item::Call { call: id.into(), name: name.into(), title: title.into() }
    }

    fn said(text: &str) -> thread::Item {
        thread::Item::Said { text: text.into(), model: "claude-sonnet-5-5".into() }
    }

    #[test]
    fn a_line_shows_text_and_tools_and_skips_the_rest() {
        let turn = Uuid::new_v4();
        let shown = |agent: Option<&str>, item| {
            items(&line(Body::Item { turn, agent: agent.map(str::to_string), item }))
        };
        assert_eq!(shown(None, said("hello")), vec![Item::Text("hello".into())]);
        assert_eq!(
            shown(None, call("t", "Bash", "ls")),
            vec![Item::Tool { name: "Bash".into(), summary: "ls".into() }]
        );
        assert!(shown(None, thread::Item::Thought { text: "hm".into() }).is_empty());
        assert!(shown(Some("t"), said("subagent chatter")).is_empty());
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
                effort: Some("high".into()),
            })
        });
        let diff = Detail::Diff {
            path: "src/lib.rs".into(),
            added: 2,
            removed: 1,
            patch: String::new(),
            clipped: false,
        };
        let result = |id: &str, ok, detail| thread::Item::Result { call: id.into(), ok, detail };
        let work = [
            (None, thread::Item::Thought { text: "Looking at the claim.".into() }),
            (None, said("I'll read it first.")),
            (None, call("t1", "Read", "src/lib.rs")),
            (None, result("t1", true, Detail::None)),
            (None, call("t2", "Edit", "src/lib.rs")),
            (None, result("t2", true, diff)),
            (None, call("t3", "Bash", "cargo test")),
            (Some("t9"), said("a subagent's aside")),
            (None, thread::Item::Compacted { before: None }),
            (None, said("Fixed.")),
            (None, said("It now uses server order.")),
        ];
        for (agent, item) in work {
            buffer.push(line(Body::Item { turn, agent: agent.map(str::to_string), item }));
        }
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
        let tool = |id: &str, name: &str, target: &str, added, removed, done| {
            Step::Tool(Tool {
                id: id.into(),
                name: name.into(),
                target: target.into(),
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
                tool("t1", "Read", "src/lib.rs", None, None, true),
                tool("t2", "Edit", "src/lib.rs", Some(2), Some(1), true),
                tool("t3", "Bash", "cargo test", None, None, false),
                Step::Note("Summarized the conversation to make room".into()),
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
        assert_eq!(verbs, vec!["Read", "Edited", "Running"]);
    }

    #[test]
    fn names_models_and_lengths_of_time() {
        assert_eq!(model_name("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(model_name("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_name("opus"), "Opus");
        assert_eq!(model_name("gemini-4-neon-high"), "Gemini 4 Neon High");
        assert_eq!(duration(48_900), "48s");
        assert_eq!(duration(72_000), "1m 12s");
        assert_eq!(duration(7_500_000), "2h 5m");
        assert_eq!(duration(-5), "0s");
    }
}
