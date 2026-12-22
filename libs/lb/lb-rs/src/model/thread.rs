//! A thread: one agent's session, kept as a record others can follow and fork.
//!
//! A harness such as Claude Code keeps the session itself, on one device: the thread's host. A
//! `.thread` document is what Lockbook keeps of it, as JSON lines only ever appended to:
//!
//! - `session` names the harness's session and, by who wrote it, the host,
//! - `start` opens a turn and carries the prompt,
//! - `item` is one thing the agent did in a turn, in Lockbook's own terms,
//! - `end` closes the turn,
//! - `delivered` says the harness took a turn's message up,
//! - `rewind` sets a turn and everything after it aside, so the next one takes its place,
//! - `task` is the standing of work the agent left running behind its turns,
//! - `fork` opens a thread begun from another one's record.
//!
//! Only the host sends messages, resuming its own session. Anyone else reads, and continues by
//! forking: a new thread on their device whose agent starts from a summary of this one. Nothing
//! here is the harness's own format, and nothing is ever fed back to it as its history.
//!
//! Lockbook's own agent keeps no session but the thread. Each of its turns reads the lines and
//! goes on from them, so its calls say what they were asked and its results are kept whole, and
//! anyone the thread is shared with sends from any device.
//!
//! Sync keeps the lines in the order the server received them (see [`Buffer::merge`]).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Line {
    pub id: Uuid,
    /// Milliseconds since the epoch on the writer's clock. For display, and to notice a turn
    /// whose device went away; never for ordering.
    pub ts: i64,
    /// The account that wrote the line.
    pub by: String,
    /// The device that wrote it, by the name its owner knows it by.
    pub device: String,
    #[serde(flatten)]
    pub body: Body,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    /// The thread was begun from another's record. `seed` is that record as the agent here is
    /// told it, kept because it's all the agent knows of what came before.
    Fork {
        thread: Uuid,
        /// The last line of the other thread the seed covers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        through: Option<Uuid>,
        seed: String,
    },
    /// The harness's session. Whoever wrote the thread's first is its host; a later one from
    /// the host says the session has a new id.
    Session {
        harness: String,
        /// The session as the harness names it.
        native: String,
        /// The folder on the host the session works in.
        cwd: String,
    },
    Start {
        turn: Uuid,
        prompt: String,
        /// The code the turn ran against, where the device ran it in a git checkout.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkout: Option<Checkout>,
        /// The model and effort the sender asked for, where they asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Origin>,
    },
    Item {
        turn: Uuid,
        /// The subagent whose work this is, by the id of the [`Item::Subagent`] that began it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        item: Item,
    },
    End {
        turn: Uuid,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Delivered {
        turn: Uuid,
    },
    Rewind {
        turn: Uuid,
    },
    /// Whoever wrote the line lets their agent work in `path` for the rest of the thread.
    Grant {
        path: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        write: bool,
    },
    Task {
        task: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<String>,
        runs: TaskKind,
        title: String,
        status: TaskStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    /// A local file captured into the vault so readers on any device can open it.
    Artifact {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rel_path: Option<String>,
        file_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u64>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Task,
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Command,
    Agent,
    #[serde(other)]
    Other,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Done,
    Failed,
    Stopped,
    Lost,
    #[serde(other)]
    Unknown,
}

/// One thing an agent did, written once it's settled.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    /// Words for the reader.
    Said {
        text: String,
        model: String,
    },
    /// What it showed of its thinking.
    Thought {
        text: String,
    },
    /// A tool it called. Its [`Item::Result`] follows; a call left without one was cut short.
    Call {
        call: String,
        /// The tool as the harness names it.
        name: String,
        /// What the call was about, on one line: a path, a command, a pattern.
        title: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        args: Value,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        served: bool,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        echo: Value,
    },
    /// How a call or a subagent came out.
    Result {
        call: String,
        ok: bool,
        detail: Detail,
    },
    Picture {
        call: String,
        path: String,
    },
    /// Work it handed to a subagent, whose own items carry `agent`.
    Subagent {
        agent: String,
        title: String,
        prompt: String,
    },
    /// The harness summarized the conversation so far to make room.
    Compacted {
        /// Tokens in context before it did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
    },
    #[serde(other)]
    Unknown,
}

/// What a result is worth keeping of. A harness's is cut to size when written, since nothing
/// resumes from it: `clipped` says some was left out.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Detail {
    #[default]
    None,
    Text {
        text: String,
        clipped: bool,
    },
    Diff {
        path: String,
        added: u32,
        removed: u32,
        patch: String,
        clipped: bool,
    },
    /// The end of what a command printed.
    Command {
        command: String,
        output: String,
        clipped: bool,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    /// The harness exited with an error.
    Failed,
    /// The person running the turn stopped it.
    Stopped,
    Steered,
    Lost,
    /// An ending this build doesn't know.
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Checkout {
    pub branch: String,
    pub commit: String,
    /// There were uncommitted changes.
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
}

impl Item {
    pub fn call(
        call: impl Into<String>, name: impl Into<String>, title: impl Into<String>,
    ) -> Self {
        Item::Call {
            call: call.into(),
            name: name.into(),
            title: title.into(),
            args: Value::Null,
            served: false,
            echo: Value::Null,
        }
    }
}

impl Body {
    /// The turn the line belongs to, where it belongs to one.
    pub fn turn(&self) -> Option<Uuid> {
        match self {
            Body::Start { turn, .. }
            | Body::Item { turn, .. }
            | Body::End { turn, .. }
            | Body::Delivered { turn } => Some(*turn),
            Body::Task { turn, .. } | Body::Artifact { turn, .. } => *turn,
            Body::Fork { .. } | Body::Session { .. } | Body::Rewind { .. } | Body::Grant { .. } => {
                None
            }
        }
    }
}

/// Where a thread's session lives.
#[derive(Clone, PartialEq, Debug)]
pub struct Session<'a> {
    /// The host: the account and device that run the session.
    pub by: &'a str,
    pub device: &'a str,
    pub harness: &'a str,
    pub native: &'a str,
    pub cwd: &'a str,
}

/// The thread a thread was forked from, and what its agent was told of it.
#[derive(Clone, PartialEq, Debug)]
pub struct Fork<'a> {
    pub thread: Uuid,
    pub seed: &'a str,
}

/// A line as stored. The text is kept as written so that a merge never rewrites a line, including
/// one of a kind this build doesn't know.
#[derive(Clone, PartialEq, Debug)]
struct Row {
    raw: String,
    id: Option<Uuid>,
    line: Option<Line>,
}

impl Row {
    fn parse(raw: &str) -> Self {
        #[derive(Deserialize)]
        struct Id {
            id: Uuid,
        }
        let id = serde_json::from_str::<Id>(raw).ok().map(|i| i.id);
        let line = serde_json::from_str(raw).ok();
        Self { raw: raw.to_string(), id, line }
    }

    /// What makes two rows the same line: its id, or its text where it has none.
    fn key(&self) -> Key<'_> {
        match self.id {
            Some(id) => Key::Id(id),
            None => Key::Raw(&self.raw),
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Key<'a> {
    Id(Uuid),
    Raw(&'a str),
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Buffer {
    rows: Vec<Row>,
}

/// A turn as the lines so far describe it.
#[derive(Clone, PartialEq, Debug)]
pub struct Turn<'a> {
    pub id: Uuid,
    pub start: &'a Line,
    pub prompt: &'a str,
    pub checkout: Option<&'a Checkout>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub permission: Option<&'a str>,
    pub from: Option<Origin>,
    pub delivered: Option<i64>,
    pub end: Option<(&'a Line, Outcome)>,
    /// The latest time any line of the turn was written.
    pub last_activity: i64,
}

impl Turn<'_> {
    pub fn is_open(&self) -> bool {
        self.end.is_none()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Task<'a> {
    pub id: &'a str,
    pub by: &'a str,
    pub device: &'a str,
    pub turn: Option<Uuid>,
    pub call: Option<&'a str>,
    pub runs: TaskKind,
    pub title: &'a str,
    pub status: TaskStatus,
    pub summary: Option<&'a str>,
    pub started: i64,
    pub updated: i64,
}

impl Buffer {
    pub fn new(bytes: &[u8]) -> Self {
        let rows = String::from_utf8_lossy(bytes)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(Row::parse)
            .collect();
        Self { rows }
    }

    /// The three-way merge for threads: everything `remote` has, in its order, then what `local`
    /// added. Each push is therefore the server's lines plus new ones at the end, which keeps the
    /// order of lines the same on every device and equal to the order the server received them.
    pub fn merge(base: &[u8], local: &[u8], remote: &[u8]) -> Vec<u8> {
        let base = Self::new(base);
        let local = Self::new(local);
        let mut merged = Self::new(remote);

        let mut seen: HashSet<Key> = merged.rows.iter().map(Row::key).collect();
        // a line in `base` that `remote` lacks was removed there; it stays removed
        seen.extend(base.rows.iter().map(Row::key));
        let added: Vec<Row> = local
            .rows
            .iter()
            .filter(|row| seen.insert(row.key()))
            .cloned()
            .collect();
        drop(seen);

        merged.rows.extend(added);
        merged.serialize()
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut out = String::new();
        for row in &self.rows {
            out.push_str(&row.raw);
            out.push('\n');
        }
        out.into_bytes()
    }

    pub fn push(&mut self, line: Line) {
        // a line always serializes: its only free-form part is JSON already
        let raw = serde_json::to_string(&line).unwrap_or_default();
        self.rows
            .push(Row { raw, id: Some(line.id), line: Some(line) });
    }

    /// Lines of the kinds this build knows, in order.
    pub fn lines(&self) -> impl Iterator<Item = &Line> {
        self.rows.iter().filter_map(|row| row.line.as_ref())
    }

    /// Every turn, in the order they began.
    pub fn turns(&self) -> Vec<Turn<'_>> {
        let mut turns: Vec<Turn> = Vec::new();
        for line in self.lines() {
            match &line.body {
                Body::Start { turn, prompt, checkout, model, effort, permission, from } => {
                    if turns.iter().all(|t| t.id != *turn) {
                        turns.push(Turn {
                            id: *turn,
                            start: line,
                            prompt,
                            checkout: checkout.as_ref(),
                            model: model.as_deref(),
                            effort: effort.as_deref(),
                            permission: permission.as_deref(),
                            from: *from,
                            delivered: None,
                            end: None,
                            last_activity: line.ts,
                        });
                    }
                }
                Body::Item { turn, .. } => {
                    if let Some(t) = turns.iter_mut().find(|t| t.id == *turn) {
                        t.last_activity = t.last_activity.max(line.ts);
                    }
                }
                Body::End { turn, outcome, .. } => {
                    if let Some(t) = turns.iter_mut().find(|t| t.id == *turn) {
                        // the first end stands
                        if t.end.is_none() {
                            t.end = Some((line, *outcome));
                        }
                        t.last_activity = t.last_activity.max(line.ts);
                    }
                }
                Body::Delivered { turn } => {
                    if let Some(t) = turns.iter_mut().find(|t| t.id == *turn) {
                        t.delivered.get_or_insert(line.ts);
                        t.last_activity = t.last_activity.max(line.ts);
                    }
                }
                Body::Rewind { turn } => {
                    if let Some(at) = turns.iter().position(|t| t.id == *turn) {
                        turns.truncate(at);
                    }
                }
                Body::Fork { .. }
                | Body::Session { .. }
                | Body::Grant { .. }
                | Body::Task { .. }
                | Body::Artifact { .. } => {}
            }
        }
        turns
    }

    pub fn tasks(&self) -> Vec<Task<'_>> {
        let mut tasks: Vec<Task> = Vec::new();
        for line in self.lines() {
            let Body::Task { task, turn, call, runs, title, status, summary } = &line.body else {
                continue;
            };
            match tasks.iter_mut().find(|t| t.id == task) {
                Some(known) => {
                    known.status = *status;
                    known.updated = line.ts;
                    known.summary = summary.as_deref().or(known.summary);
                    if !title.is_empty() {
                        known.title = title;
                    }
                }
                None => tasks.push(Task {
                    id: task,
                    by: &line.by,
                    device: &line.device,
                    turn: *turn,
                    call: call.as_deref(),
                    runs: *runs,
                    title,
                    status: *status,
                    summary: summary.as_deref(),
                    started: line.ts,
                    updated: line.ts,
                }),
            }
        }
        tasks
    }

    pub fn turn(&self, id: Uuid) -> Option<Turn<'_>> {
        self.turns().into_iter().find(|t| t.id == id)
    }

    /// Where the session lives, once a turn has begun one. The first `session` line names the
    /// host, whoever else writes one; the host's latest names the session.
    pub fn session(&self) -> Option<Session<'_>> {
        let mut found: Option<Session> = None;
        for line in self.lines() {
            let Body::Session { harness, native, cwd } = &line.body else { continue };
            match &mut found {
                None => {
                    found =
                        Some(Session { by: &line.by, device: &line.device, harness, native, cwd })
                }
                Some(session) if session.by == line.by && session.device == line.device => {
                    (session.harness, session.native, session.cwd) = (harness, native, cwd);
                }
                Some(_) => {}
            }
        }
        found
    }

    /// The most recent `session` line in the thread, regardless of which account or device wrote
    /// it. Reflects cross-device and cross-user handoffs.
    pub fn latest_session(&self) -> Option<Session<'_>> {
        let mut found: Option<Session> = None;
        for line in self.lines() {
            let Body::Session { harness, native, cwd } = &line.body else { continue };
            found = Some(Session { by: &line.by, device: &line.device, harness, native, cwd });
        }
        found
    }

    /// What the thread was forked from, if it was.
    pub fn fork(&self) -> Option<Fork<'_>> {
        self.lines().find_map(|line| match &line.body {
            Body::Fork { thread, seed, .. } => Some(Fork { thread: *thread, seed }),
            _ => None,
        })
    }

    /// Captured local-file artifacts recorded in the thread, in line order.
    pub fn artifacts(&self) -> Vec<Artifact<'_>> {
        self.lines()
            .filter_map(|line| match &line.body {
                Body::Artifact { path, rel_path, file_id, turn, sha256, version } => {
                    Some(Artifact {
                        path,
                        rel_path: rel_path.as_deref(),
                        file_id: *file_id,
                        turn: *turn,
                        sha256: sha256.as_deref(),
                        version: *version,
                    })
                }
                _ => None,
            })
            .collect()
    }
}

/// A local file captured into Lockbook and recorded on the thread.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Artifact<'a> {
    pub path: &'a str,
    pub rel_path: Option<&'a str>,
    pub file_id: Uuid,
    pub turn: Option<Uuid>,
    pub sha256: Option<&'a str>,
    pub version: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(by: &str, body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 1, by: by.into(), device: format!("{by}-mac"), body }
    }

    fn start(by: &str, turn: Uuid) -> Line {
        line(
            by,
            Body::Start {
                turn,
                prompt: "hi".into(),
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                from: None,
            },
        )
    }

    fn end(by: &str, turn: Uuid, outcome: Outcome) -> Line {
        line(by, Body::End { turn, outcome, detail: None })
    }

    fn said(by: &str, turn: Uuid, text: &str) -> Line {
        let item = Item::Said { text: text.into(), model: "m".into() };
        line(by, Body::Item { turn, agent: None, item })
    }

    fn session(by: &str, native: &str) -> Line {
        line(
            by,
            Body::Session {
                harness: "claude_code".into(),
                native: native.into(),
                cwd: "/w".into(),
            },
        )
    }

    fn doc(lines: &[&Line]) -> Vec<u8> {
        let mut buffer = Buffer::default();
        for line in lines {
            buffer.push((*line).clone());
        }
        buffer.serialize()
    }

    fn ids(bytes: &[u8]) -> Vec<Uuid> {
        Buffer::new(bytes).lines().map(|l| l.id).collect()
    }

    #[test]
    fn every_kind_of_line_reads_back_as_written() {
        let turn = Uuid::new_v4();
        let item = |item| line("a", Body::Item { turn, agent: Some("t1".into()), item });
        let lines = [
            line("a", Body::Fork { thread: Uuid::new_v4(), through: None, seed: "s".into() }),
            session("a", "n"),
            start("a", turn),
            said("a", turn, "hello"),
            item(Item::Thought { text: "hm".into() }),
            item(Item::call("c", "Bash", "ls")),
            item(Item::Result { call: "c".into(), ok: true, detail: Detail::None }),
            item(Item::Result {
                call: "c".into(),
                ok: false,
                detail: Detail::Command { command: "ls".into(), output: "x".into(), clipped: true },
            }),
            item(Item::Result {
                call: "c".into(),
                ok: true,
                detail: Detail::Diff {
                    path: "a.rs".into(),
                    added: 2,
                    removed: 1,
                    patch: "-a\n+b".into(),
                    clipped: false,
                },
            }),
            item(Item::Subagent { agent: "t1".into(), title: "look".into(), prompt: "p".into() }),
            item(Item::Compacted { before: Some(9) }),
            line("a", Body::Delivered { turn }),
            line(
                "a",
                Body::Task {
                    task: "b1".into(),
                    turn: Some(turn),
                    call: Some("c".into()),
                    runs: TaskKind::Command,
                    title: "sleep 60".into(),
                    status: TaskStatus::Running,
                    summary: None,
                },
            ),
            line(
                "a",
                Body::Start {
                    turn: Uuid::new_v4(),
                    prompt: "a task finished".into(),
                    checkout: None,
                    model: None,
                    effort: None,
                    permission: Some("acceptEdits".into()),
                    from: Some(Origin::Task),
                },
            ),
            end("a", turn, Outcome::Steered),
        ];
        let bytes = doc(&lines.iter().collect::<Vec<_>>());
        assert_eq!(Buffer::new(&bytes).lines().cloned().collect::<Vec<_>>(), lines);
    }

    #[test]
    fn merge_appends_local_additions_after_remote() {
        let (ta, tb) = (Uuid::new_v4(), Uuid::new_v4());
        let shared = start("a", ta);
        let a = said("a", ta, "one");
        let b = start("b", tb);
        let base = doc(&[&shared]);
        let remote = doc(&[&shared, &a]);
        let local = doc(&[&shared, &b]);
        assert_eq!(ids(&Buffer::merge(&base, &local, &remote)), vec![shared.id, a.id, b.id]);
    }

    #[test]
    fn merge_is_a_no_op_when_local_added_nothing() {
        let t = Uuid::new_v4();
        let (one, two) = (start("a", t), end("a", t, Outcome::Done));
        let base = doc(&[&one]);
        let remote = doc(&[&one, &two]);
        assert_eq!(Buffer::merge(&base, &base, &remote), remote);
    }

    #[test]
    fn merge_does_not_duplicate_a_line_both_sides_have() {
        let t = Uuid::new_v4();
        let (one, two) = (start("a", t), end("a", t, Outcome::Done));
        let both = doc(&[&one, &two]);
        assert_eq!(ids(&Buffer::merge(&doc(&[&one]), &both, &both)), vec![one.id, two.id]);
    }

    #[test]
    fn merge_keeps_lines_of_unknown_kinds() {
        let known = start("a", Uuid::new_v4());
        let unknown = format!(
            r#"{{"id":"{}","ts":2,"by":"a","device":"d","kind":"from_the_future","x":1}}"#,
            Uuid::new_v4()
        );
        let local = [doc(&[&known]), format!("{unknown}\n").into_bytes()].concat();
        let merged = Buffer::merge(b"", &local, b"");
        assert_eq!(merged, local);
        assert_eq!(Buffer::new(&merged).lines().count(), 1);
    }

    #[test]
    fn the_first_end_of_a_turn_stands() {
        let t = Uuid::new_v4();
        let (a, stopped, late) =
            (start("a", t), end("a", t, Outcome::Stopped), end("a", t, Outcome::Done));
        let bytes = doc(&[&a, &stopped, &late]);
        assert_eq!(Buffer::new(&bytes).turn(t).unwrap().end.unwrap().1, Outcome::Stopped);
    }

    #[test]
    fn an_ending_from_a_newer_build_still_ends_the_turn() {
        let t = Uuid::new_v4();
        let ending = format!(
            r#"{{"id":"{}","ts":2,"by":"a","device":"d","kind":"end","turn":"{t}","outcome":"superseded"}}"#,
            Uuid::new_v4()
        );
        let bytes = [doc(&[&start("a", t)]), format!("{ending}\n").into_bytes()].concat();
        assert_eq!(Buffer::new(&bytes).turn(t).unwrap().end.unwrap().1, Outcome::Unknown);
    }

    #[test]
    fn kinds_from_a_newer_build_read_as_unknown_and_keep_their_line() {
        let t = Uuid::new_v4();
        let raw = |rest: &str| {
            format!(
                r#"{{"id":"{}","ts":2,"by":"a","device":"d","turn":"{t}",{rest}}}"#,
                Uuid::new_v4()
            )
        };
        let item = raw(r#""kind":"item","item":{"kind":"asked","question":"which?"}"#);
        let detail = raw(
            r#""kind":"item","item":{"kind":"result","call":"c","ok":false,"detail":{"kind":"image","at":"x"}}"#,
        );
        let start = raw(r#""kind":"start","prompt":"p","from":"schedule""#);
        let task =
            raw(r#""kind":"task","task":"w1","runs":"workflow","title":"t","status":"paused""#);
        let bytes = format!(
            "{start}
{item}
{detail}
{task}
"
        )
        .into_bytes();
        let buffer = Buffer::new(&bytes);
        let bodies: Vec<&Body> = buffer.lines().map(|line| &line.body).collect();
        assert!(matches!(bodies[0], Body::Start { from: Some(Origin::Unknown), .. }));
        assert!(matches!(bodies[1], Body::Item { item: Item::Unknown, .. }));
        assert!(matches!(
            bodies[2],
            Body::Item { item: Item::Result { ok: false, detail: Detail::Unknown, .. }, .. }
        ));
        let tasks = buffer.tasks();
        assert_eq!((tasks[0].runs, tasks[0].status), (TaskKind::Other, TaskStatus::Unknown));
        assert_eq!(buffer.serialize(), bytes);
    }

    #[test]
    fn a_task_stands_as_its_latest_line_says() {
        let turn = Uuid::new_v4();
        let task = |status, summary: Option<&str>| {
            line(
                "a",
                Body::Task {
                    task: "b1".into(),
                    turn: Some(turn),
                    call: Some("c".into()),
                    runs: TaskKind::Agent,
                    title: "look".into(),
                    status,
                    summary: summary.map(str::to_string),
                },
            )
        };
        let (began, ended) = (task(TaskStatus::Running, None), task(TaskStatus::Done, Some("ok")));
        let bytes = doc(&[&began, &Line { ts: 9, ..ended }]);
        let buffer = Buffer::new(&bytes);
        let tasks = buffer.tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!((tasks[0].status, tasks[0].summary), (TaskStatus::Done, Some("ok")));
        assert_eq!((tasks[0].started, tasks[0].updated), (1, 9));
    }

    #[test]
    fn a_turn_is_delivered_once_the_harness_took_its_message() {
        let t = Uuid::new_v4();
        let (a, taken) = (start("a", t), Line { ts: 5, ..line("a", Body::Delivered { turn: t }) });
        assert_eq!(Buffer::new(&doc(&[&a])).turn(t).unwrap().delivered, None);
        assert_eq!(Buffer::new(&doc(&[&a, &taken])).turn(t).unwrap().delivered, Some(5));
    }

    #[test]
    fn the_first_session_names_the_host_and_its_latest_the_session() {
        assert_eq!(Buffer::default().session(), None);
        let bytes = doc(&[&session("a", "one"), &session("b", "theirs"), &session("a", "two")]);
        let buffer = Buffer::new(&bytes);
        let found = buffer.session().unwrap();
        assert_eq!((found.by, found.device, found.native), ("a", "a-mac", "two"));
    }

    #[test]
    fn a_fork_says_where_it_came_from() {
        let from = Uuid::new_v4();
        let fork = line("a", Body::Fork { thread: from, through: None, seed: "before".into() });
        let buffer = Buffer::new(&doc(&[&fork]));
        assert_eq!(buffer.fork(), Some(Fork { thread: from, seed: "before" }));
        assert_eq!(Buffer::default().fork(), None);
    }

    #[test]
    fn checkout_serde_is_backwards_compatible() {
        let legacy = r#"{"branch":"main","commit":"abc1234","dirty":false}"#;
        let parsed: Checkout = serde_json::from_str(legacy).unwrap();
        assert_eq!(
            parsed,
            Checkout {
                branch: "main".into(),
                commit: "abc1234".into(),
                dirty: false,
                full_commit: None,
                remote_url: None,
                repo_root: None,
            }
        );
        // Optional fields are omitted when None.
        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized.contains("full_commit"));
        assert!(!serialized.contains("remote_url"));
        assert!(!serialized.contains("repo_root"));

        let enriched = Checkout {
            branch: "feat".into(),
            commit: "abc1234".into(),
            dirty: true,
            full_commit: Some("abc1234567890abcdef1234567890abcdef12345".into()),
            remote_url: Some("https://github.com/lockbook/lockbook".into()),
            repo_root: Some("/Users/travis/Code/lockbook/lockbook".into()),
        };
        let roundtrip: Checkout =
            serde_json::from_str(&serde_json::to_string(&enriched).unwrap()).unwrap();
        assert_eq!(roundtrip, enriched);
    }

    #[test]
    fn artifact_lines_round_trip_and_query() {
        let turn = Uuid::new_v4();
        let file_id = Uuid::new_v4();
        let artifact = line(
            "a",
            Body::Artifact {
                path: "/Users/travis/Code/lockbook/plan.md".into(),
                rel_path: Some("plan.md".into()),
                file_id,
                turn: Some(turn),
                sha256: Some("deadbeef".into()),
                version: Some(1),
            },
        );
        assert_eq!(artifact.body.turn(), Some(turn));
        let bytes = doc(&[&start("a", turn), &artifact]);
        let buffer = Buffer::new(&bytes);
        let artifacts = buffer.artifacts();
        assert_eq!(
            artifacts,
            vec![Artifact {
                path: "/Users/travis/Code/lockbook/plan.md",
                rel_path: Some("plan.md"),
                file_id,
                turn: Some(turn),
                sha256: Some("deadbeef"),
                version: Some(1),
            }]
        );

        // Minimal JSON without optional fields deserializes cleanly.
        let minimal = format!(
            r#"{{"id":"{}","ts":1,"by":"a","device":"d","kind":"artifact","path":"/tmp/x.png","file_id":"{file_id}"}}"#,
            Uuid::new_v4()
        );
        let parsed: Line = serde_json::from_str(&minimal).unwrap();
        assert_eq!(
            parsed.body,
            Body::Artifact {
                path: "/tmp/x.png".into(),
                rel_path: None,
                file_id,
                turn: None,
                sha256: None,
                version: None,
            }
        );
    }
}
