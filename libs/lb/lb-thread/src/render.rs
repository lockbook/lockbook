//! What a thread's lines show a reader. One line renders on its own, so a turn in progress and a
//! thread followed from another device read the same.

use std::collections::HashMap;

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
        Body::Fork { .. }
        | Body::Session { .. }
        | Body::Anchor { .. }
        | Body::Message { .. }
        | Body::Resolved { .. } => vec![],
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
    let mut requested: Vec<Option<String>> = Vec::new();
    let mut views: Vec<TurnView> = buffer
        .turns()
        .into_iter()
        .map(|turn| {
            requested.push(turn.model.map(str::to_string));
            TurnView {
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
            }
        })
        .collect();
    let mut answered: Vec<bool> = vec![false; views.len()];
    for line in buffer.lines() {
        // a subagent's work stays behind the step that began it
        let Body::Item { turn, agent: None, item, .. } = &line.body else { continue };
        let Some(at) = views.iter().position(|view| view.id == *turn) else { continue };
        answered[at] |= follow(&mut views[at], item, answered[at]);
    }
    resolve_unanswered_models(&mut views, &requested, &answered);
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

/// Upgrades turns that haven't received a resolved model ID yet (e.g. still thinking/running tools,
/// stopped early, or tool-only) using the resolved model IDs already observed in the same thread so
/// sibling turns don't mix bare aliases (`"Fable"`) with resolved versions (`"Fable 5.2"`).
fn resolve_unanswered_models(
    views: &mut [TurnView], requested: &[Option<String>], answered: &[bool],
) {
    let mut alias_map: HashMap<String, String> = HashMap::new();
    let mut family_map: HashMap<String, String> = HashMap::new();
    let mut default_resolved: Option<String> = None;

    for (i, view) in views.iter().enumerate() {
        if !answered[i] {
            continue;
        }
        let Some(resolved) = view.model.as_deref() else { continue };
        match requested[i].as_deref() {
            Some(req) if !req.eq_ignore_ascii_case(resolved) => {
                alias_map.insert(req.to_ascii_lowercase(), resolved.to_string());
            }
            None => {
                default_resolved = Some(resolved.to_string());
            }
            _ => {}
        }
        if let Some(family) = claude_family(resolved) {
            family_map.insert(family, resolved.to_string());
        }
    }

    for (i, view) in views.iter_mut().enumerate() {
        if answered[i] {
            continue;
        }
        match view.model.as_deref() {
            Some(req) => {
                let key = req.to_ascii_lowercase();
                if let Some(resolved) = alias_map.get(&key).or_else(|| family_map.get(&key)) {
                    view.model = Some(resolved.clone());
                }
            }
            None => {
                if let Some(resolved) = &default_resolved {
                    view.model = Some(resolved.clone());
                }
            }
        }
    }
}

/// Extracts the bare family alias (e.g. `"fable"`, `"sonnet"`, `"haiku"`, `"opus"`) from a
/// resolved Claude model ID such as `"claude-fable-5-2"` or `"claude-3-5-haiku-20241022"`.
fn claude_family(id: &str) -> Option<String> {
    let rest = id.strip_prefix("claude-")?;
    let base = rest.split('[').next().unwrap_or(rest);
    let words: Vec<&str> = base
        .split('-')
        .filter(|part| !part.is_empty() && !part.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if words.len() == 1 { Some(words[0].to_ascii_lowercase()) } else { None }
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
            let named = !model.is_empty();
            if !answered && named {
                view.model = Some(model.clone());
            }
            view.steps.push(Step::Said(text.clone()));
            return named;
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
/// "Gemini 4 Neon High". One named with whose it is, as `anthropic/claude-sonnet-5-5`, is called
/// the same.
pub fn model_name(id: &str) -> String {
    let id = id.rsplit('/').next().unwrap_or(id);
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
    let base = id.split('[').next().unwrap_or(id);
    let parts: Vec<&str> = base
        .trim_start_matches("claude-")
        .split('-')
        // drop 8-digit release dates such as `20241022`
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
            items(&line(Body::Item { turn, agent: agent.map(str::to_string), item, whole: None }))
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
            buffer.push(line(Body::Item {
                turn,
                agent: agent.map(str::to_string),
                item,
                whole: None,
            }));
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
        assert_eq!(model_name("claude-fable-5-2[1m]"), "Fable 5.2");
        assert_eq!(model_name("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_name("opus"), "Opus");
        assert_eq!(model_name("gemini-4-neon-high"), "Gemini 4 Neon High");
        assert_eq!(model_name("anthropic/claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_name("openrouter/google/gemini-4-neon"), "Gemini 4 Neon");
        assert_eq!(duration(48_900), "48s");
        assert_eq!(duration(72_000), "1m 12s");
        assert_eq!(duration(7_500_000), "2h 5m");
        assert_eq!(duration(-5), "0s");
    }

    #[test]
    fn unanswered_and_empty_model_turns_resolve_consistently_within_thread() {
        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        let t3 = Uuid::new_v4();
        let t4 = Uuid::new_v4();
        let mut buffer = Buffer::default();

        // Turn 1: requested "fable", stopped before answering (tool-only)
        buffer.push(Line {
            ts: 1_000,
            ..line(Body::Start {
                turn: t1,
                prompt: "first".into(),
                checkout: None,
                model: Some("fable".into()),
                effort: None,
            })
        });
        buffer.push(line(Body::Item {
            turn: t1,
            agent: None,
            item: call("c1", "Bash", "ls"),
            whole: None,
        }));
        buffer.push(Line {
            ts: 2_000,
            ..line(Body::End { turn: t1, outcome: Outcome::Stopped, detail: None })
        });

        // Turn 2: requested Default (None), emits an empty-model Said then resolved claude-fable-5-2
        buffer.push(Line {
            ts: 3_000,
            ..line(Body::Start {
                turn: t2,
                prompt: "second".into(),
                checkout: None,
                model: None,
                effort: None,
            })
        });
        buffer.push(line(Body::Item {
            turn: t2,
            agent: None,
            item: thread::Item::Said { text: "preamble".into(), model: String::new() },
            whole: None,
        }));
        buffer.push(line(Body::Item {
            turn: t2,
            agent: None,
            item: thread::Item::Said { text: "done".into(), model: "claude-fable-5-2".into() },
            whole: None,
        }));
        buffer.push(Line {
            ts: 4_000,
            ..line(Body::End { turn: t2, outcome: Outcome::Done, detail: None })
        });

        // Turn 3: in-flight Default (None) turn (no Said yet)
        buffer.push(Line {
            ts: 5_000,
            ..line(Body::Start {
                turn: t3,
                prompt: "third".into(),
                checkout: None,
                model: None,
                effort: None,
            })
        });

        // Turn 4: explicitly requested "opus" (different family) — must stay "opus"
        buffer.push(Line {
            ts: 6_000,
            ..line(Body::Start {
                turn: t4,
                prompt: "fourth".into(),
                checkout: None,
                model: Some("opus".into()),
                effort: None,
            })
        });

        let views = turns(&buffer);
        assert_eq!(views[0].model.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(views[1].model.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(views[2].model.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(views[3].model.as_deref(), Some("opus"));
    }
}
