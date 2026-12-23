//! What a thread's lines show a reader. One line renders on its own, so a turn in progress and a
//! thread followed from another device read the same.

use lb_rs::model::thread::{self, Body, Buffer, Detail, Outcome, TaskKind, TaskStatus};
use uuid::Uuid;

pub const DECLINED: &str = "Declined when asked.";

/// A turn as a reader follows it: the message, what the agent did, and what it answered.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct TurnView {
    pub id: Uuid,
    pub by: String,
    pub device: String,
    pub prompt: String,
    pub from_task: bool,
    pub delivered: Option<i64>,
    /// When it was sent, in milliseconds since the epoch on the sender's clock.
    pub started: i64,
    pub ended: Option<Ended>,
    /// The latest time any line of the turn was written.
    pub last_activity: i64,
    /// The model that answered, as the harness names it, or the one asked for until it has.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission: Option<String>,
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
    Tool(Box<Tool>),
    /// Something that happened to the session, in a few words.
    Note(String),
}

#[derive(Clone, Default, PartialEq, Debug)]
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
    pub background: Option<TaskStatus>,
    pub prompt: Option<String>,
    pub inner: Vec<String>,
    pub pictures: Vec<String>,
    pub detail: Detail,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Part {
    pub label: Option<&'static str>,
    pub text: String,
    pub prose: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct TaskView {
    pub id: String,
    pub runs: TaskKind,
    pub title: String,
    pub status: TaskStatus,
    pub summary: Option<String>,
    pub started: i64,
    pub updated: i64,
}

pub fn tasks(buffer: &Buffer) -> Vec<TaskView> {
    let view = |task: thread::Task| TaskView {
        id: task.id.to_string(),
        runs: task.runs,
        title: task.title.to_string(),
        status: task.status,
        summary: task.summary.map(str::to_string),
        started: task.started,
        updated: task.updated,
    };
    buffer.tasks().into_iter().map(view).collect()
}

impl Tool {
    pub fn has_more(&self) -> bool {
        let body = match &self.detail {
            Detail::Text { text, .. } => text.as_str(),
            Detail::Diff { patch, .. } => patch.as_str(),
            Detail::Command { output, .. } => output.as_str(),
            Detail::None | Detail::Unknown => "",
        };
        !body.trim().is_empty()
            || self.prompt.is_some()
            || !self.inner.is_empty()
            || self.whole().is_some()
    }

    fn whole(&self) -> Option<&str> {
        let whole = match &self.detail {
            Detail::Command { command, .. } if !command.is_empty() => command.as_str(),
            _ => self.target.as_str(),
        };
        let whole = whole.trim();
        (whole.contains('\n') || whole.chars().count() > 60).then_some(whole)
    }

    pub fn more(&self) -> Vec<Part> {
        let delegated = matches!(self.name.as_str(), "Task" | "Agent");
        let part = |label, text: &str, prose| Part { label, text: text.trim_end().into(), prose };
        let mut parts = Vec::new();
        if let Some(whole) = self.whole() {
            parts.push(part(None, whole, false));
        }
        if let Some(prompt) = &self.prompt {
            parts.push(part(Some("Asked"), prompt.trim(), true));
        }
        if !self.inner.is_empty() {
            parts.push(part(Some("Did"), &self.inner.join("\n"), false));
        }
        let (body, clipped, kept_end) = match &self.detail {
            Detail::Text { text, clipped } => (text.as_str(), *clipped, false),
            Detail::Diff { patch, clipped, .. } => (patch.as_str(), *clipped, false),
            Detail::Command { output, clipped, .. } => (output.as_str(), *clipped, true),
            Detail::None | Detail::Unknown => ("", false, false),
        };
        if !body.trim().is_empty() {
            let label = match (delegated, clipped, kept_end) {
                (true, false, _) => Some("Reported"),
                (true, true, _) => Some("Reported, in part"),
                (false, true, true) => Some("The end of the output"),
                (false, true, false) => Some("The start of it"),
                (false, false, _) if !parts.is_empty() => Some("Output"),
                (false, false, _) => None,
            };
            parts.push(part(label, body, delegated));
        }
        parts
    }

    /// What the call did, in a word, or is doing while its result is out.
    pub fn verb(&self) -> String {
        self.word(self.done)
    }

    pub fn verb_after(&self) -> String {
        self.word(true)
    }

    fn word(&self, done: bool) -> String {
        let (done_word, doing, to) = match self.name.as_str() {
            "Read" | "read" => ("Read", "Reading", "read"),
            "Edit" | "MultiEdit" | "NotebookEdit" | "edit" => ("Edited", "Editing", "edit"),
            "Write" => ("Wrote", "Writing", "write"),
            "Bash" | "code" | "shell" => ("Ran", "Running", "run"),
            "run_script" => ("Ran script", "Running script", "run script"),
            "Grep" | "WebSearch" | "search" | "web_search" => ("Searched", "Searching", "search"),
            "Glob" | "list" => ("Listed", "Listing", "list"),
            "WebFetch" | "fetch" => ("Fetched", "Fetching", "fetch"),
            "Agent" | "Task" => ("Delegated", "Delegating", "delegate"),
            "create" => ("Created", "Creating", "create"),
            "move" => ("Moved", "Moving", "move"),
            "delete" => ("Deleted", "Deleting", "delete"),
            "download" => ("Downloaded", "Downloading", "download"),
            "Skill" => ("Used", "Using", "use"),
            "view_image" => ("Viewed", "Viewing", "view"),
            "generate_image" => ("Generated", "Generating", "generate"),
            "open_page" => ("Opened", "Opening", "open"),
            "TodoWrite" => return "Updated todos".into(),
            "update_plan" => return "Updated the plan".into(),
            "ToolSearch" => return "Looked up tools".into(),
            name => return plain(name),
        };
        let ran =
            matches!(self.name.as_str(), "Bash" | "Agent" | "Task" | "code" | "shell" | "run_script");
        match (done && !self.behind(), self.failed) {
            (false, _) => doing.into(),
            (true, true) if self.refused() => format!("Not allowed to {to}"),
            (true, true) if !ran => format!("Couldn't {to}"),
            (true, _) => done_word.into(),
        }
    }

    pub fn refused(&self) -> bool {
        let said = match &self.detail {
            Detail::Text { text, .. } => text.as_str(),
            Detail::Command { output, .. } => output.as_str(),
            _ => "",
        };
        self.failed && (said.contains("haven't granted it yet") || said == DECLINED)
    }

    pub fn behind(&self) -> bool {
        self.background == Some(TaskStatus::Running)
    }
}

fn plain(name: &str) -> String {
    let last = name.rsplit("__").next().unwrap_or(name);
    let mut words = String::new();
    for (at, letter) in last.chars().enumerate() {
        match letter {
            '_' | '-' => words.push(' '),
            letter if letter.is_uppercase() && at > 0 => {
                words.push(' ');
                words.extend(letter.to_lowercase());
            }
            letter if at == 0 => words.extend(letter.to_uppercase()),
            letter => words.push(letter),
        }
    }
    words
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
            from_task: turn.from.is_some(),
            delivered: turn.delivered,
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
            permission: turn.permission.map(str::to_string),
            steps: Vec::new(),
            answer: String::new(),
        })
        .collect();
    let mut answered: Vec<bool> = vec![false; views.len()];
    for line in buffer.lines() {
        let Body::Item { turn, agent, item } = &line.body else { continue };
        let Some(at) = views.iter().position(|view| view.id == *turn) else { continue };
        match agent {
            None => answered[at] |= follow(&mut views[at], item, answered[at]),
            // a subagent's work stays behind the step that began it
            Some(agent) => within(&mut views[at], agent, item),
        }
    }
    for task in buffer.tasks() {
        let Some(call) = task.call else { continue };
        let steps = views.iter_mut().flat_map(|view| view.steps.iter_mut());
        for step in steps {
            if let Step::Tool(tool) = step
                && tool.id == call
            {
                tool.background = Some(task.status);
                tool.done |= task.status != TaskStatus::Running;
            }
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

fn within(view: &mut TurnView, agent: &str, item: &thread::Item) {
    let thread::Item::Call { name, title, .. } = item else { return };
    let call = Tool { name: name.clone(), target: title.clone(), done: true, ..Default::default() };
    for step in &mut view.steps {
        if let Step::Tool(tool) = step
            && tool.id == agent
        {
            tool.inner.push(format!("{} {}", call.verb(), call.target));
        }
    }
}

/// Adds what `item` shows to `view`. Returns whether the item named the model that answered.
fn follow(view: &mut TurnView, item: &thread::Item, answered: bool) -> bool {
    let tool = |id: &str, name: &str, target: &str| {
        let (id, name, target) = (id.to_string(), name.to_string(), target.to_string());
        Step::Tool(Box::new(Tool { id, name, target, ..Default::default() }))
    };
    match item {
        thread::Item::Said { text, model } => {
            if !answered && !model.is_empty() {
                view.model = Some(model.clone());
            }
            view.steps.push(Step::Said(text.clone()));
            return !model.is_empty();
        }
        thread::Item::Thought { text } => view.steps.push(Step::Thought(text.clone())),
        thread::Item::Call { call, name, title, args, .. } => {
            let mut step = tool(call, name, title);
            if name == "run_script"
                && let Some(code) = args.get("code").and_then(serde_json::Value::as_str)
                && !code.trim().is_empty()
                && let Step::Tool(tool) = &mut step
            {
                tool.detail = Detail::Command {
                    command: code.to_string(),
                    output: String::new(),
                    clipped: false,
                };
            }
            view.steps.push(step);
        }
        thread::Item::Subagent { agent, title, prompt } => {
            let mut step = tool(agent, "Task", title);
            if let Step::Tool(tool) = &mut step {
                tool.prompt = Some(prompt.clone()).filter(|prompt| !prompt.trim().is_empty());
            }
            view.steps.push(step);
        }
        thread::Item::Result { call, ok, detail } => {
            for step in &mut view.steps {
                if let Step::Tool(tool) = step
                    && tool.id == *call
                {
                    tool.done = true;
                    tool.failed = !ok;
                    match (&mut tool.detail, detail) {
                        (
                            Detail::Command { command, .. },
                            Detail::Text { text, clipped },
                        ) if tool.name == "run_script" && !command.is_empty() => {
                            let cmd = std::mem::take(command);
                            tool.detail = Detail::Command {
                                command: cmd,
                                output: text.clone(),
                                clipped: *clipped,
                            };
                        }
                        _ => {
                            tool.detail = detail.clone();
                        }
                    }
                    if let Detail::Diff { added, removed, .. } = detail {
                        tool.added = Some(*added);
                        tool.removed = Some(*removed).filter(|removed| *removed > 0);
                    }
                }
            }
        }
        thread::Item::Picture { call, path } => {
            for step in &mut view.steps {
                if let Step::Tool(tool) = step
                    && tool.id == *call
                {
                    tool.pictures.push(path.clone());
                }
            }
        }
        thread::Item::Compacted { .. } => view
            .steps
            .push(Step::Note("Summarized the conversation to make room".into())),
        thread::Item::Unknown => {}
    }
    false
}

/// A model as people call it: `claude-sonnet-5-5` is "Sonnet 5.5".
pub fn model_name(id: &str) -> String {
    match id {
        "apple-on-device" => return "Apple on device".into(),
        "apple-private-cloud" => return "Apple Private Cloud".into(),
        _ => {}
    }
    if let Some(named) = id.strip_prefix("gpt-") {
        let capital = |part: &str| {
            let mut letters = part.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect(),
                None => String::new(),
            }
        };
        let parts: Vec<String> = named.split('-').map(capital).collect();
        return format!("GPT-{}", parts.join("-"));
    }
    if let Some(named) = id.strip_prefix("gemini-") {
        let capital = |part: &str| {
            let mut letters = part.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect(),
                None => String::new(),
            }
        };
        let parts: Vec<&str> = named.split('-').collect();
        let mut out = vec!["Gemini".to_string()];
        let mut at = 0;
        while at < parts.len() {
            if !parts[at].is_empty() && parts[at].chars().all(|c| c.is_ascii_digit()) {
                let start = at;
                while at < parts.len()
                    && !parts[at].is_empty()
                    && parts[at].chars().all(|c| c.is_ascii_digit())
                {
                    at += 1;
                }
                out.push(parts[start..at].join("."));
            } else {
                out.push(capital(parts[at]));
                at += 1;
            }
        }
        return out.join(" ");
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
    use lb_rs::model::thread::Line;

    fn line(body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: "a".into(), device: "d".into(), body }
    }

    fn call(id: &str, name: &str, title: &str) -> thread::Item {
        thread::Item::call(id, name, title)
    }

    fn said(text: &str) -> thread::Item {
        thread::Item::Said { text: text.into(), model: "claude-sonnet-5-5".into() }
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
                permission: None,
                from: None,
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
            (None, result("t2", true, diff.clone())),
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
            let detail = if id == "t2" { diff.clone() } else { Detail::None };
            let (id, name, target) = (id.into(), name.into(), target.into());
            let tool =
                Tool { id, name, target, added, removed, done, detail, ..Default::default() };
            Step::Tool(Box::new(tool))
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
        let verbs: Vec<String> = view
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
    fn work_left_running_shows_on_the_call_that_began_it() {
        let turn = Uuid::new_v4();
        let mut buffer = Buffer::default();
        let start = Body::Start {
            turn,
            prompt: "watch the build".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        };
        let task = |status| Body::Task {
            task: "b1".into(),
            turn: Some(turn),
            call: Some("t1".into()),
            runs: TaskKind::Command,
            title: "cargo watch".into(),
            status,
            summary: None,
        };
        let ran = thread::Item::Result { call: "t1".into(), ok: true, detail: Detail::None };
        for body in [
            start,
            Body::Delivered { turn },
            Body::Item { turn, agent: None, item: call("t1", "Bash", "cargo watch") },
            task(TaskStatus::Running),
            Body::Item { turn, agent: None, item: ran },
            Body::End { turn, outcome: Outcome::Done, detail: None },
        ] {
            buffer.push(line(body));
        }
        let running = turns(&buffer);
        let Step::Tool(tool) = &running[0].steps[0] else { panic!("not a tool") };
        assert_eq!((tool.verb().as_str(), tool.behind()), ("Running", true));
        assert_eq!(running[0].delivered, Some(0));
        assert_eq!(tasks(&buffer)[0].status, TaskStatus::Running);

        buffer.push(line(task(TaskStatus::Done)));
        let done = turns(&buffer);
        let Step::Tool(tool) = &done[0].steps[0] else { panic!("not a tool") };
        assert_eq!((tool.verb().as_str(), tool.behind()), ("Ran", false));
    }

    #[test]
    fn a_call_opens_to_what_it_was_asked_what_it_did_and_what_came_back() {
        let turn = Uuid::new_v4();
        let mut buffer = Buffer::default();
        let start = Body::Start {
            turn,
            prompt: "look around".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        };
        let handed = thread::Item::Subagent {
            agent: "a1".into(),
            title: "survey".into(),
            prompt: "List what's here.".into(),
        };
        let report = Detail::Text { text: "Two files.".into(), clipped: false };
        let refusal = Detail::Text {
            text: "Claude requested permissions to write to x, but you haven't granted it yet."
                .into(),
            clipped: false,
        };
        let result =
            |call: &str, ok, detail| thread::Item::Result { call: call.into(), ok, detail };
        let inside = Some("a1".to_string());
        for body in [
            start,
            Body::Item { turn, agent: None, item: handed },
            Body::Item { turn, agent: inside.clone(), item: call("i1", "Glob", "**/*.rs") },
            Body::Item { turn, agent: inside, item: call("i2", "Read", "src/lib.rs") },
            Body::Item { turn, agent: None, item: result("a1", true, report) },
            Body::Item { turn, agent: None, item: call("t1", "Write", "x") },
            Body::Item { turn, agent: None, item: result("t1", false, refusal) },
            Body::Item { turn, agent: None, item: call("t2", "Read", "missing") },
            Body::Item { turn, agent: None, item: result("t2", false, Detail::None) },
            Body::Item { turn, agent: None, item: call("t3", "mcp__notes__add_page", "") },
            Body::Item { turn, agent: None, item: call("t4", "ExitPlanMode", "") },
            Body::Item { turn, agent: None, item: call("t5", "web_search", "rust") },
            Body::Item { turn, agent: None, item: result("t5", true, Detail::None) },
            Body::Item { turn, agent: None, item: call("t6", "create", "/a.md") },
            Body::Item { turn, agent: None, item: result("t6", false, Detail::None) },
        ] {
            buffer.push(line(body));
        }
        let views = turns(&buffer);
        let tools: Vec<&Tool> = views[0]
            .steps
            .iter()
            .filter_map(|step| match step {
                Step::Tool(tool) => Some(&**tool),
                _ => None,
            })
            .collect();
        let verbs: Vec<String> = tools.iter().map(|tool| tool.verb()).collect();
        assert_eq!(
            verbs,
            [
                "Delegated",
                "Not allowed to write",
                "Couldn't read",
                "Add page",
                "Exit plan mode",
                "Searched",
                "Couldn't create"
            ]
        );
        let part = |label, text: &str, prose| Part { label, text: text.into(), prose };
        assert_eq!(
            tools[0].more(),
            vec![
                part(Some("Asked"), "List what's here.", true),
                part(Some("Did"), "Listed **/*.rs\nRead src/lib.rs", false),
                part(Some("Reported"), "Two files.", true),
            ]
        );
        assert!(tools[1].has_more() && !tools[2].has_more());
    }

    #[test]
    fn names_models_and_lengths_of_time() {
        assert_eq!(model_name("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(model_name("claude-3-5-haiku-20241022"), "Haiku 3.5");
        assert_eq!(model_name("opus"), "Opus");
        assert_eq!(model_name("gemini-4-neon"), "Gemini 4 Neon");
        assert_eq!(model_name("gemini-2-5-pro"), "Gemini 2.5 Pro");
        assert_eq!(duration(48_900), "48s");
        assert_eq!(duration(72_000), "1m 12s");
        assert_eq!(duration(7_500_000), "2h 5m");
        assert_eq!(duration(-5), "0s");
    }

    #[test]
    fn run_script_shows_verb_code_and_output() {
        let turn = Uuid::new_v4();
        let code = "const hits = await lb.search(\"latency\");\nreturn hits.length;";
        let mut buf = Buffer::default();
        buf.push(line(Body::Start {
            turn,
            prompt: "count".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buf.push(line(Body::Item {
            turn,
            agent: None,
            item: thread::Item::Call {
                call: "rs1".into(),
                name: "run_script".into(),
                title: "const hits = await lb.search(\"latency\");".into(),
                args: serde_json::json!({ "code": code }),
                served: false,
                echo: serde_json::Value::Null,
            },
        }));
        let running = turns(&buf);
        let Step::Tool(in_flight) = &running[0].steps[0] else { panic!("expected tool") };
        assert_eq!(in_flight.verb(), "Running script");

        buf.push(line(Body::Item {
            turn,
            agent: None,
            item: thread::Item::Result {
                call: "rs1".into(),
                ok: true,
                detail: Detail::Text { text: "{\"value\":10}".into(), clipped: false },
            },
        }));
        let settled = turns(&buf);
        let Step::Tool(done) = &settled[0].steps[0] else { panic!("expected tool") };
        assert_eq!(done.verb(), "Ran script");
        assert_eq!(
            done.more(),
            vec![
                Part { label: None, text: code.into(), prose: false },
                Part { label: Some("Output"), text: "{\"value\":10}".into(), prose: false },
            ]
        );
    }
}
