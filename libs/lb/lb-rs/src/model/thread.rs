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
    },
    /// How a call or a subagent came out.
    Result { call: String, ok: bool, detail: Detail },
    /// Work it handed to a subagent, whose own items carry `agent`.
    Subagent { agent: String, title: String, prompt: String },
    /// The harness summarized the conversation so far to make room.
    Compacted {
        /// Tokens in context before it did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
    },
}

/// What a result is worth keeping of. Text is cut to size when written, since nothing resumes
/// from it: `clipped` says some was left out.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Detail {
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

impl Body {
    /// The turn the line belongs to, where it belongs to one.
    pub fn turn(&self) -> Option<Uuid> {
        match self {
            Body::Start { turn, .. } | Body::Item { turn, .. } | Body::End { turn, .. } => {
                Some(*turn)
            }
            Body::Fork { .. } | Body::Session { .. } => None,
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
    pub end: Option<(&'a Line, Outcome)>,
    /// The latest time any line of the turn was written.
    pub last_activity: i64,
}

impl Turn<'_> {
    pub fn is_open(&self) -> bool {
        self.end.is_none()
    }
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
                Body::Start { turn, prompt, checkout, model, effort } => {
                    if turns.iter().all(|t| t.id != *turn) {
                        turns.push(Turn {
                            id: *turn,
                            start: line,
                            prompt,
                            checkout: checkout.as_ref(),
                            model: model.as_deref(),
                            effort: effort.as_deref(),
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
                Body::Fork { .. } | Body::Session { .. } => {}
            }
        }
        turns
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
            Body::Start { turn, prompt: "hi".into(), checkout: None, model: None, effort: None },
        )
    }

    fn end(by: &str, turn: Uuid, outcome: Outcome) -> Line {
        line(by, Body::End { turn, outcome, detail: None })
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
            item(Item::Call { call: "c".into(), name: "Bash".into(), title: "ls".into() }),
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
            end("a", turn, Outcome::Done),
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
}
