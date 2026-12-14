//! A thread: one coding agent's session, kept as a record others can follow and fork.
//!
//! Where the harness is a program of its own (Claude Code), the session lives with it, on one
//! device: the thread's host. A `.thread` document is what Lockbook keeps of it, as JSON lines
//! only ever appended to:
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
//! Lockbook's own harness keeps no session anywhere else: the thread is the session. Its items
//! carry what a turn goes on from (see [`Body::Item`]'s `whole`), so the thread has no host and
//! anyone it's shared with sends from any device.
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
        /// What `item` leaves out that the session goes on from, where the thread is the
        /// session: a call's arguments, a result past where it's cut. Its harness's to read;
        /// a session that lives with its harness writes none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        whole: Option<Box<Value>>,
    },
    End {
        turn: Uuid,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<EndReason>,
    },
    /// The harness took up a turn's message.
    Delivered {
        turn: Uuid,
    },
    /// Sets `turn` and everything after it aside so the next message takes its place.
    Rewind {
        turn: Uuid,
    },
    /// Whoever wrote the line lets their agent work in `path` for the rest of the thread.
    Grant {
        path: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        write: bool,
    },
    /// The standing of work the agent left running behind its turns.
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
    /// Anchors a human comment thread to a document selection, whole document, or `.thread` turn.
    Anchor {
        target: CommentTarget,
        quote: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_at_seq: Option<u64>,
    },
    /// A human chat message inside a comment thread (does not start an agent turn).
    Message { text: String },
    /// Append-only resolve/reopen state transition for a comment thread (latest line wins).
    Resolved { resolved: bool },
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
pub enum EndReason {
    /// A later message steered the session away from this turn before it finished.
    Steered,
    /// The host session closed before this turn finished.
    Lost,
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

/// What a comment thread is anchored to.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommentTarget {
    /// W3C Text-Fragment anchor inside a Markdown / text document.
    TextFragment {
        text_start: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_end: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix: Option<String>,
    },
    /// General document-level comment with no specific selection.
    Document,
    /// Anchored to a turn (`Start.turn`) inside a `.thread` conversation, optionally narrowed to a
    /// W3C Text-Fragment span within that turn's prompt or answer.
    ThreadMessage {
        turn: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote_offset: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_start: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_end: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix: Option<String>,
    },
}

/// One thing an agent did, written once it's settled.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    /// Words for the reader.
    Said { text: String, model: String },
    /// What it showed of its thinking.
    Thought { text: String },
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
    Result { call: String, ok: bool, detail: Detail },
    /// A picture returned by a tool call, stored beside the thread in the vault.
    Picture { call: String, path: String },
    /// Work it handed to a subagent, whose own items carry `agent`.
    Subagent { agent: String, title: String, prompt: String },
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
            | Body::Delivered { turn }
            | Body::Rewind { turn } => Some(*turn),
            Body::Task { turn, .. } => *turn,
            Body::Fork { .. }
            | Body::Session { .. }
            | Body::Grant { .. }
            | Body::Anchor { .. }
            | Body::Message { .. }
            | Body::Resolved { .. } => None,
        }
    }
}

/// Where a comment thread is anchored, from the buffer's first `anchor` line.
#[derive(Clone, PartialEq, Debug)]
pub struct Anchor<'a> {
    pub line: &'a Line,
    pub target: &'a CommentTarget,
    pub quote: &'a str,
    pub created_at_seq: Option<u64>,
}

/// A human message inside a comment thread.
#[derive(Clone, PartialEq, Debug)]
pub struct Message<'a> {
    pub line: &'a Line,
    pub text: &'a str,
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

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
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
                | Body::Anchor { .. }
                | Body::Message { .. }
                | Body::Resolved { .. } => {}
            }
        }
        turns
    }

    /// Background tasks reported by the harness, each standing as its latest line says.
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
                    if summary.is_some() {
                        known.summary = summary.as_deref();
                    }
                    if known.turn.is_none() {
                        known.turn = *turn;
                    }
                    if known.call.is_none() {
                        known.call = call.as_deref();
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

    /// What the thread was forked from, if it was.
    pub fn fork(&self) -> Option<Fork<'_>> {
        self.lines().find_map(|line| match &line.body {
            Body::Fork { thread, seed, .. } => Some(Fork { thread: *thread, seed }),
            _ => None,
        })
    }

    /// What a comment thread is anchored to (first `anchor` line stands).
    pub fn anchor(&self) -> Option<Anchor<'_>> {
        self.lines().find_map(|line| match &line.body {
            Body::Anchor { target, quote, created_at_seq } => {
                Some(Anchor { line, target, quote, created_at_seq: *created_at_seq })
            }
            _ => None,
        })
    }

    /// Human chat messages inside a comment thread, in buffer order.
    pub fn messages(&self) -> Vec<Message<'_>> {
        self.lines()
            .filter_map(|line| match &line.body {
                Body::Message { text } => Some(Message { line, text }),
                _ => None,
            })
            .collect()
    }

    /// Current resolved state of a comment thread (latest `resolved` line wins; defaults to `false`).
    pub fn is_resolved(&self) -> bool {
        let mut resolved = false;
        for line in self.lines() {
            if let Body::Resolved { resolved: state } = &line.body {
                resolved = *state;
            }
        }
        resolved
    }

    /// True when this `.thread` document carries comment-thread lines (`anchor` or `message`)
    /// rather than an agent session.
    pub fn is_comment_thread(&self) -> bool {
        self.anchor().is_some()
            || self
                .lines()
                .any(|l| matches!(l.body, Body::Message { .. }))
    }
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
        line(by, Body::End { turn, outcome, detail: None, reason: None })
    }

    fn said(by: &str, turn: Uuid, text: &str) -> Line {
        let item = Item::Said { text: text.into(), model: "m".into() };
        line(by, Body::Item { turn, agent: None, item, whole: None })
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
        let item =
            |item| line("a", Body::Item { turn, agent: Some("t1".into()), item, whole: None });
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
            item(Item::Picture { call: "c".into(), path: "imports/shot.png".into() }),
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
            line(
                "a",
                Body::End {
                    turn,
                    outcome: Outcome::Stopped,
                    detail: None,
                    reason: Some(EndReason::Steered),
                },
            ),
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
    fn comment_line_kinds_round_trip_and_accessors_work() {
        let turn_id = Uuid::new_v4();
        let text_anchor = line(
            "parth",
            Body::Anchor {
                target: CommentTarget::TextFragment {
                    text_start: "server epoch watermark".into(),
                    text_end: None,
                    prefix: Some("past the ".into()),
                    suffix: Some(".".into()),
                },
                quote: "server epoch watermark".into(),
                created_at_seq: Some(42),
            },
        );
        let doc_anchor = line(
            "travis",
            Body::Anchor {
                target: CommentTarget::Document,
                quote: String::new(),
                created_at_seq: None,
            },
        );
        let msg_anchor = line(
            "parth",
            Body::Anchor {
                target: CommentTarget::ThreadMessage {
                    turn: turn_id,
                    quote_offset: Some(12),
                    prefix: Some("past the ".into()),
                    text_start: Some("server epoch watermark".into()),
                    text_end: None,
                    suffix: Some(".".into()),
                },
                quote: "server epoch watermark".into(),
                created_at_seq: Some(4),
            },
        );
        let m1 = line("parth", Body::Message { text: "Cap lag at 30 days?".into() });
        let m2 = line("travis", Body::Message { text: "Good catch — adding that cap.".into() });
        let resolved = line("travis", Body::Resolved { resolved: true });
        let reopened = line("parth", Body::Resolved { resolved: false });

        let all = [&text_anchor, &doc_anchor, &msg_anchor, &m1, &m2, &resolved, &reopened];
        let bytes = doc(&all);
        let parsed = Buffer::new(&bytes);
        assert_eq!(
            parsed.lines().cloned().collect::<Vec<_>>(),
            all.iter().map(|l| (*l).clone()).collect::<Vec<_>>()
        );
        assert!(parsed.is_comment_thread());
        assert!(parsed.turns().is_empty());
        assert_eq!(parsed.anchor().unwrap().line.id, text_anchor.id);
        assert_eq!(parsed.anchor().unwrap().created_at_seq, Some(42));
        assert_eq!(
            parsed.messages().iter().map(|m| m.text).collect::<Vec<_>>(),
            vec!["Cap lag at 30 days?", "Good catch — adding that cap."]
        );
        assert!(!parsed.is_resolved());
    }

    #[test]
    fn merge_keeps_concurrent_offline_comment_replies_and_latest_resolved_state() {
        let turn_id = Uuid::new_v4();
        let anchor = line(
            "parth",
            Body::Anchor {
                target: CommentTarget::ThreadMessage {
                    turn: turn_id,
                    quote_offset: None,
                    prefix: None,
                    text_start: None,
                    text_end: None,
                    suffix: None,
                },
                quote: "server epoch watermark".into(),
                created_at_seq: None,
            },
        );
        let initial = line("parth", Body::Message { text: "Initial question".into() });
        let remote_reply = line("smail", Body::Message { text: "Reply from smail offline".into() });
        let remote_resolve = line("smail", Body::Resolved { resolved: true });
        let local_reply = line("travis", Body::Message { text: "Reply from travis offline".into() });
        let local_reopen = line("travis", Body::Resolved { resolved: false });

        let base = doc(&[&anchor, &initial]);
        let remote = doc(&[&anchor, &initial, &remote_reply, &remote_resolve]);
        let local = doc(&[&anchor, &initial, &local_reply, &local_reopen]);

        let merged_bytes = Buffer::merge(&base, &local, &remote);
        let merged = Buffer::new(&merged_bytes);

        // Both collaborators' offline replies survive in deterministic remote-then-local order.
        assert_eq!(
            merged.messages().iter().map(|m| m.line.id).collect::<Vec<_>>(),
            vec![initial.id, remote_reply.id, local_reply.id]
        );
        // Latest `Resolved` line in merged order (local_reopen appended after remote_resolve) wins.
        assert!(!merged.is_resolved());

        // If local did not reopen, remote's resolve stands.
        let local_reply_only = doc(&[&anchor, &initial, &local_reply]);
        let merged_resolved = Buffer::new(&Buffer::merge(&base, &local_reply_only, &remote));
        assert_eq!(merged_resolved.messages().len(), 3);
        assert!(merged_resolved.is_resolved());
    }

    #[test]
    fn comment_lines_coexist_cleanly_with_agent_turns() {
        let t = Uuid::new_v4();
        let s = start("travis", t);
        let reply = said("travis", t, "Patched.");
        let e = end("travis", t, Outcome::Done);
        let note = line("parth", Body::Message { text: "Side note".into() });
        let res = line("parth", Body::Resolved { resolved: true });

        let buffer = Buffer::new(&doc(&[&s, &reply, &note, &e, &res]));
        let turns = buffer.turns();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].id, t);
        assert_eq!(turns[0].end.unwrap().1, Outcome::Done);
        assert_eq!(buffer.messages().len(), 1);
        assert_eq!(buffer.messages()[0].text, "Side note");
        assert!(buffer.is_resolved());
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
        let bytes = format!("{start}\n{item}\n{detail}\n{task}\n").into_bytes();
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
    fn delivered_and_rewind_update_turns() {
        let (t1, t2, t3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let a = start("a", t1);
        let taken = Line { ts: 5, ..line("a", Body::Delivered { turn: t1 }) };
        let b = start("a", t2);
        let c = start("a", t3);
        let rewound = line("a", Body::Rewind { turn: t2 });

        let before = Buffer::new(&doc(&[&a, &taken, &b, &c]));
        assert_eq!(before.turns().len(), 3);
        assert_eq!(before.turn(t1).unwrap().delivered, Some(5));
        assert_eq!(before.turn(t2).unwrap().delivered, None);

        let after = Buffer::new(&doc(&[&a, &taken, &b, &c, &rewound]));
        assert_eq!(after.turns().iter().map(|t| t.id).collect::<Vec<_>>(), vec![t1]);
    }

    #[test]
    fn legacy_thread_message_comment_anchor_without_text_fragment_still_parses() {
        let turn_id = Uuid::new_v4();
        let raw = format!(
            r#"{{"id":"{}","ts":10,"by":"parth","device":"mac","kind":"anchor","target":{{"type":"thread_message","turn":"{turn_id}","quote_offset":7}},"quote":"hello world"}}"#,
            Uuid::new_v4()
        );
        let parsed = Buffer::new(format!("{raw}\n").as_bytes());
        let anchor = parsed.anchor().expect("legacy anchor should parse");
        assert_eq!(
            anchor.target,
            &CommentTarget::ThreadMessage {
                turn: turn_id,
                quote_offset: Some(7),
                prefix: None,
                text_start: None,
                text_end: None,
                suffix: None,
            }
        );
    }
}
