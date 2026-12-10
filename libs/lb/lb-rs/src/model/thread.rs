//! A thread: one Claude Code session that several people share through a document.
//!
//! A `.thread` document is JSON lines, only ever appended to. Whoever sends a message runs that
//! turn on their own device: their Claude Code resumes from the entries here and what it writes
//! is appended back. Three kinds of line make a turn:
//!
//! - `start` opens a turn and carries the prompt,
//! - `entries` carries transcript entries as Claude Code wrote them,
//! - `end` closes it.
//!
//! Sync keeps the lines in the order the server received them (see [`Buffer::merge`]), so every
//! device sees one order of turns without comparing clocks. Turns may overlap: each resumes from
//! the turns that had ended when it began, and [`Buffer::files`] joins them end to end into the
//! one conversation the next turn resumes.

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
    Entries {
        turn: Uuid,
        /// The transcript file these belong to, relative to the session's own: `None` is the
        /// session, anything else a subagent's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        entries: Vec<Value>,
    },
    End {
        turn: Uuid,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    /// Claude Code exited with an error.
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
    pub fn turn(&self) -> Uuid {
        match self {
            Body::Start { turn, .. } | Body::Entries { turn, .. } | Body::End { turn, .. } => *turn,
        }
    }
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
                Body::Entries { turn, .. } => {
                    if let Some(t) = turns.iter_mut().find(|t| t.id == *turn) {
                        t.last_activity = t.last_activity.max(line.ts);
                    }
                }
                Body::End { turn, outcome, .. } => {
                    if let Some(t) = turns.iter_mut().find(|t| t.id == *turn) {
                        // the first end stands: a turn ended by someone else stays ended
                        if t.end.is_none() {
                            t.end = Some((line, *outcome));
                        }
                        t.last_activity = t.last_activity.max(line.ts);
                    }
                }
            }
        }
        turns
    }

    pub fn turn(&self, id: Uuid) -> Option<Turn<'_>> {
        self.turns().into_iter().find(|t| t.id == id)
    }

    /// The session's transcript files as Claude Code needs them to resume, the session's own
    /// file being `None`. Only turns that have ended take part, one after another in the order
    /// they began: a turn that overlapped an earlier one resumed from before it, so its first
    /// entries are pointed at the end of the turn now ahead of it, which makes one chain of them.
    pub fn files(&self) -> Vec<(Option<&str>, Vec<Value>)> {
        let ended: Vec<Uuid> = self
            .turns()
            .iter()
            .filter(|t| !t.is_open())
            .map(|t| t.id)
            .collect();
        let mut main: Vec<Vec<&Value>> = vec![Vec::new(); ended.len()];
        let mut others: Vec<(Option<&str>, Vec<Value>)> = Vec::new();
        for line in self.lines() {
            let Body::Entries { turn, file, entries } = &line.body else { continue };
            let Some(at) = ended.iter().position(|id| id == turn) else { continue };
            match file.as_deref() {
                None => main[at].extend(entries),
                file => match others.iter_mut().find(|(f, _)| *f == file) {
                    Some((_, all)) => all.extend(entries.iter().cloned()),
                    None => others.push((file, entries.clone())),
                },
            }
        }

        let uuid = |entry: &Value| {
            entry
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let session = main
            .iter()
            .flatten()
            .find_map(|e| e.get("sessionId").and_then(Value::as_str))
            .map(str::to_string);
        let mut joined = Vec::new();
        let mut last: Option<String> = None;
        for entries in main {
            let own: HashSet<String> = entries.iter().filter_map(|e| uuid(e)).collect();
            for entry in &entries {
                let mut entry = (*entry).clone();
                let outside = entry
                    .get("parentUuid")
                    .and_then(Value::as_str)
                    .is_some_and(|parent| !own.contains(parent));
                if let (true, Some(last)) = (outside, &last) {
                    entry["parentUuid"] = Value::String(last.clone());
                }
                // two first turns begun at once each made a session; the file is one session
                if let (Some(session), Some(theirs)) = (&session, entry.get_mut("sessionId")) {
                    if theirs.as_str() != Some(session) {
                        *theirs = Value::String(session.clone());
                    }
                }
                joined.push(entry);
            }
            last = entries.iter().rev().find_map(|e| uuid(e)).or(last);
        }

        let mut files = Vec::new();
        if !joined.is_empty() {
            files.push((None, joined));
        }
        files.extend(others);
        files
    }

    /// The Claude Code session id the thread's entries carry, once a turn has ended.
    pub fn session_id(&self) -> Option<Uuid> {
        self.files().into_iter().find_map(|(file, entries)| {
            file.is_none().then_some(())?;
            entries.iter().find_map(|e| {
                e.get("sessionId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    fn entries(by: &str, turn: Uuid, entries: Vec<Value>) -> Line {
        line(by, Body::Entries { turn, file: None, entries })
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
    fn round_trips_a_line_without_rewriting_entries() {
        let entry = json!({"parentUuid": null, "type": "user", "zeta": 1, "alpha": [1.5, "x"]});
        let turn = Uuid::new_v4();
        let line = entries("a", turn, vec![entry.clone()]);
        let bytes = doc(&[&start("a", turn), &line, &end("a", turn, Outcome::Done)]);
        let buffer = Buffer::new(&bytes);
        assert_eq!(buffer.lines().nth(1), Some(&line));
        // key order survives, which Claude Code's own readers of the file rely on
        let files = buffer.files();
        assert_eq!(serde_json::to_string(&files[0].1[0]).unwrap(), entry.to_string());
    }

    #[test]
    fn merge_appends_local_additions_after_remote() {
        let (ta, tb) = (Uuid::new_v4(), Uuid::new_v4());
        let shared = start("a", ta);
        let a = entries("a", ta, vec![json!({"n": 1})]);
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

    fn chained(session: Uuid, id: &str, parent: Option<&str>) -> Value {
        json!({"uuid": id, "parentUuid": parent, "sessionId": session})
    }

    fn chain(files: &[(Option<&str>, Vec<Value>)]) -> Vec<(String, Option<String>)> {
        let text = |v: &Value| v.as_str().map(str::to_string);
        files[0]
            .1
            .iter()
            .filter_map(|e| Some((text(e.get("uuid")?)?, e.get("parentUuid").and_then(text))))
            .collect()
    }

    #[test]
    fn overlapping_turns_join_into_one_chain_in_the_order_they_began() {
        let (base, ta, tb) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let s = Uuid::new_v4();
        let first = entries("a", base, vec![chained(s, "1", None), chained(s, "2", Some("1"))]);
        // both resumed from "2", neither seeing the other
        let a1 =
            entries("a", ta, vec![json!({"type": "queue-operation"}), chained(s, "a1", Some("2"))]);
        let b1 = entries("b", tb, vec![chained(s, "b1", Some("2")), chained(s, "b2", Some("b1"))]);
        let a2 = entries("a", ta, vec![chained(s, "a2", Some("a1"))]);
        let bytes = doc(&[
            &start("a", base),
            &first,
            &end("a", base, Outcome::Done),
            &start("a", ta),
            &start("b", tb),
            &b1,
            &a1,
            &end("b", tb, Outcome::Done),
            &a2,
            &end("a", ta, Outcome::Done),
        ]);
        let pair = |id: &str, parent: Option<&str>| (id.to_string(), parent.map(str::to_string));
        let buffer = Buffer::new(&bytes);
        assert_eq!(
            chain(&buffer.files()),
            vec![
                pair("1", None),
                pair("2", Some("1")),
                pair("a1", Some("2")),
                pair("a2", Some("a1")),
                pair("b1", Some("a2")),
                pair("b2", Some("b1")),
            ]
        );
    }

    #[test]
    fn a_turn_still_running_is_left_out_of_what_the_next_resumes() {
        let (ta, tb) = (Uuid::new_v4(), Uuid::new_v4());
        let s = Uuid::new_v4();
        let a1 = entries("a", ta, vec![chained(s, "a1", None)]);
        let b1 = entries("b", tb, vec![chained(s, "b1", None)]);
        let bytes =
            doc(&[&start("a", ta), &start("b", tb), &a1, &b1, &end("b", tb, Outcome::Done)]);
        let buffer = Buffer::new(&bytes);
        assert_eq!(chain(&buffer.files()), vec![("b1".to_string(), None)]);
        assert_eq!(buffer.session_id(), Some(s));
    }

    #[test]
    fn a_break_in_the_chain_is_kept() {
        let (ta, tb) = (Uuid::new_v4(), Uuid::new_v4());
        let s = Uuid::new_v4();
        let a1 = entries("a", ta, vec![chained(s, "a1", None)]);
        // a summary Claude Code starts the conversation over from
        let b1 = entries("b", tb, vec![chained(s, "b1", None), chained(s, "b2", Some("b1"))]);
        let bytes = doc(&[
            &start("a", ta),
            &a1,
            &end("a", ta, Outcome::Done),
            &start("b", tb),
            &b1,
            &end("b", tb, Outcome::Done),
        ]);
        let buffer = Buffer::new(&bytes);
        assert_eq!(chain(&buffer.files())[1], ("b1".to_string(), None));
    }

    #[test]
    fn files_gather_entries_across_turns_and_keep_subagents_apart() {
        let (ta, tb) = (Uuid::new_v4(), Uuid::new_v4());
        let session = Uuid::new_v4();
        let one = entries("a", ta, vec![json!({"type": "mode"}), json!({"sessionId": session})]);
        let sub = line(
            "a",
            Body::Entries {
                turn: ta,
                file: Some("s/subagents/agent-1.jsonl".into()),
                entries: vec![json!({"n": "sub"})],
            },
        );
        let two = entries("b", tb, vec![json!({"n": 3})]);
        let bytes = doc(&[
            &start("a", ta),
            &one,
            &sub,
            &end("a", ta, Outcome::Done),
            &start("b", tb),
            &two,
            &end("b", tb, Outcome::Done),
        ]);
        let buffer = Buffer::new(&bytes);
        let files = buffer.files();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, None);
        assert_eq!(files[0].1.len(), 3);
        assert_eq!(files[1].0, Some("s/subagents/agent-1.jsonl"));
        assert_eq!(buffer.session_id(), Some(session));
    }
}
