use std::fs;
use std::ops::Range;
use std::path::Path;

use db_rs::View;
use db_rs::config::Config;
use db_rs::errors::{Error, Result as DbResult};
use db_rs::log::Log;
use rayon::prelude::*;

use crate::model::crypto::AESKey;
use crate::model::errors::LbResult;
use crate::model::file_metadata::{DocumentHmac, Owner};
use crate::model::{pubkey, symkey};
use crate::service::documents::document_hmac;

use super::diff::DiffOp;
use super::doc_log::{DocEntry, DocOp, decode};
use super::document::{Side, read_snapshot};
use super::store::chunk_name;

const GAP: usize = 64 * 1024;
const HMAC_BUDGET: usize = 256 * 1024 * 1024;
const SNAPSHOT_DIFF_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
pub struct Journal {
    pub txs: Vec<(u64, Vec<(Side, DocOp)>)>,
    log: Option<Log>,
    last_modified: u64,
}

impl View for Journal {
    fn log(&self) -> &Log {
        self.log.as_ref().expect("view has no initialized log")
    }

    fn log_mut(&mut self) -> &mut Log {
        self.log.as_mut().expect("view has no initialized log")
    }

    fn set_log(&mut self, log: Log) {
        self.log = Some(log);
    }

    fn last_modified(&self) -> u64 {
        self.last_modified
    }

    fn handle_events(&mut self, seq_no: u64, events: &[u8]) -> DbResult<()> {
        self.txs.push((seq_no, decode(events)?));
        self.last_modified = seq_no;
        Ok(())
    }

    fn take_pending(&mut self, _seq_no: u64) -> Vec<u8> {
        vec![]
    }

    fn generate_snapshot(&mut self) -> DbResult<Vec<u8>> {
        Err(Error::ReadOnly)
    }
}

#[derive(Default)]
pub struct DocHistory {
    pub entries: Vec<Entry>,
    pub journal: Vec<(u64, Vec<(Side, DocOp)>)>,
    pub content: Vec<u8>,
    pub touched: Vec<u32>,
    pub problems: Vec<String>,
    pub hmacs_checked: usize,
    pub chunks_on_disk: usize,
    pub log_bytes: u64,
}

pub struct Entry {
    pub seq: u64,
    pub pushed: bool,
    pub author: Owner,
    pub name: String,
    pub signed_at: i64,
    pub hmac: DocumentHmac,
    pub change: Change,
}

pub enum Change {
    Snapshot { len: usize, chunks: usize, fold: bool },
    Diff { edits: Vec<Edit> },
}

pub struct Edit {
    pub at: usize,
    pub removed: Vec<u8>,
    pub inserted: Vec<u8>,
}

impl DocHistory {
    pub fn blame(&self) -> Vec<(usize, Range<usize>)> {
        let mut lines = vec![];
        let mut start = 0;
        while start < self.content.len() {
            let end = self.content[start..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|at| start + at + 1)
                .unwrap_or(self.content.len());
            let entry = self.touched[start..end].iter().copied().max().unwrap_or(0);
            lines.push((entry as usize, start..end));
            start = end;
        }
        lines
    }
}

pub fn replay(dir: &Path, key: &AESKey) -> LbResult<DocHistory> {
    let mut history = DocHistory::default();
    let config = Config::default().read_only().log_location(dir.join("log"));
    if !fs::exists(&config.log_location)? || Log::find_latest(&config)?.is_none() {
        return Ok(history);
    }
    let journal = Journal::init(&config)?;

    let mut pushed: Vec<DocEntry> = vec![];
    let mut local: Vec<DocEntry> = vec![];
    for (_, ops) in &journal.txs {
        for (side, op) in ops {
            let entries = if *side == Side::Base { &mut pushed } else { &mut local };
            match op {
                DocOp::SnapshotWritten(snapshot) => {
                    if *side == Side::Local {
                        entries.clear();
                    }
                    entries.push(DocEntry::Snapshot(snapshot.clone()));
                }
                DocOp::DiffWritten(diff) => entries.push(DocEntry::Diff(diff.clone())),
                DocOp::Trimmed { through } if *side == Side::Local => {
                    entries.retain(|entry| entry.seq() > *through);
                }
                DocOp::Trimmed { .. } => {}
            }
        }
    }
    let base_head = pushed.last().map(DocEntry::seq).unwrap_or(0);
    let stale = local
        .iter()
        .filter(|entry| entry.seq() <= base_head)
        .count();
    if stale > 0 {
        history
            .problems
            .push(format!("{stale} local entries sit at or below the pushed head {base_head}"));
    }
    let pushed_len = pushed.len();
    let chain: Vec<DocEntry> = pushed
        .into_iter()
        .chain(local.into_iter().filter(|entry| entry.seq() > base_head))
        .collect();

    let unsigned: Vec<u64> = chain
        .par_iter()
        .filter(|entry| pubkey::verify_signature(entry.version()).is_err())
        .map(DocEntry::seq)
        .collect();
    for seq in unsigned {
        history
            .problems
            .push(format!("the signature at position {seq} does not verify"));
    }

    let chunks = dir.join("chunks");
    let mut content = Track::<u8>::default();
    let mut touched = Track::<u32>::default();
    let mut previous: Option<(u64, DocumentHmac)> = None;
    let mut budget = HMAC_BUDGET;
    let mut matches = true;
    for (index, entry) in chain.iter().enumerate() {
        let version = &entry.version().timestamped_value;
        let (seq, hmac) = (entry.seq(), version.value.hmac);
        if let Some((prev_seq, prev_hmac)) = previous {
            if seq != prev_seq + 1 {
                history
                    .problems
                    .push(format!("position {seq} follows position {prev_seq}"));
            }
            if version.value.base != Some(prev_hmac) {
                history
                    .problems
                    .push(format!("position {seq} does not build on position {prev_seq}"));
            }
        }

        let change = match entry {
            DocEntry::Snapshot(snapshot) => {
                let fold = previous.is_some_and(|(_, prev_hmac)| prev_hmac == hmac);
                let missing = snapshot
                    .chunks
                    .iter()
                    .filter(|chunk| !chunks.join(chunk_name(&chunk.hmac)).exists())
                    .count();
                if missing > 0 {
                    history.problems.push(format!(
                        "the snapshot at position {seq} is missing {missing} chunks"
                    ));
                } else if !fold {
                    let new = read_snapshot(&chunks, key, snapshot)?;
                    let old = content.to_vec();
                    let ops = if old.len().min(new.len()) > SNAPSHOT_DIFF_LIMIT {
                        vec![DiffOp::Replace { at: 0, len: old.len(), bytes: new }]
                    } else {
                        DiffOp::diff(&old, &new)
                    };
                    for op in &ops {
                        splice(&mut content, &mut touched, op, index as u32);
                    }
                }
                Change::Snapshot {
                    len: snapshot.chunks.iter().map(|chunk| chunk.len).sum(),
                    chunks: snapshot.chunks.len(),
                    fold,
                }
            }
            DocEntry::Diff(diff) => {
                let ops: Vec<DiffOp> = symkey::decrypt(key, &diff.ops)?;
                let mut edits = vec![];
                for op in &ops {
                    match splice(&mut content, &mut touched, op, index as u32) {
                        Some(edit) => edits.push(edit),
                        None => {
                            history.problems.push(format!(
                                "the diff at position {seq} reaches past the document"
                            ));
                            break;
                        }
                    }
                }
                Change::Diff { edits }
            }
        };

        let last = index + 1 == chain.len() || index + 1 == pushed_len;
        if matches && (last || budget >= content.len()) {
            budget = budget.saturating_sub(content.len());
            history.hmacs_checked += 1;
            if document_hmac(key, &content.to_vec())? != hmac {
                matches = false;
                history
                    .problems
                    .push(format!("content replayed to position {seq} does not match its hmac"));
            }
        }

        previous = Some((seq, hmac));
        history.entries.push(Entry {
            seq,
            pushed: index < pushed_len,
            author: Owner(entry.version().public_key),
            name: String::new(),
            signed_at: version.timestamp,
            hmac,
            change,
        });
    }

    history.content = content.to_vec();
    history.touched = touched.to_vec();
    history.journal = journal.txs;
    history.chunks_on_disk = fs::read_dir(&chunks)
        .map(|dir| {
            dir.flatten()
                .filter(|file| !file.file_name().to_string_lossy().ends_with(".pending"))
                .count()
        })
        .unwrap_or(0);
    history.log_bytes = fs::read_dir(&config.log_location)?
        .flatten()
        .filter(|file| file.file_name().to_string_lossy().ends_with(".log"))
        .filter_map(|file| file.metadata().ok())
        .map(|metadata| metadata.len())
        .sum();
    Ok(history)
}

fn splice(
    content: &mut Track<u8>, touched: &mut Track<u32>, op: &DiffOp, entry: u32,
) -> Option<Edit> {
    let (at, remove, insert): (usize, usize, &[u8]) = match op {
        DiffOp::Delete { at, len } => (*at, *len, &[]),
        DiffOp::Insert { at, bytes } => (*at, 0, bytes),
        DiffOp::Replace { at, len, bytes } => (*at, *len, bytes),
    };
    if at.checked_add(remove).is_none_or(|end| end > content.len()) {
        return None;
    }
    let removed = content.range(at..at + remove);
    let whole_lines = removed.last() == Some(&b'\n') && (at == 0 || content.get(at - 1) == b'\n');
    content.splice(at, remove, insert);
    touched.splice(at, remove, &vec![entry; insert.len()]);
    if remove > 0 && insert.is_empty() && !whole_lines && touched.len() > 0 {
        touched.set(at.min(touched.len() - 1), entry);
    }
    Some(Edit { at, removed, inserted: insert.to_vec() })
}

#[derive(Default)]
struct Track<T> {
    buf: Vec<T>,
    start: usize,
    end: usize,
}

impl<T: Copy + Default> Track<T> {
    fn len(&self) -> usize {
        self.buf.len() - (self.end - self.start)
    }

    fn slot(&self, at: usize) -> usize {
        if at < self.start { at } else { at + self.end - self.start }
    }

    fn get(&self, at: usize) -> T {
        self.buf[self.slot(at)]
    }

    fn set(&mut self, at: usize, value: T) {
        let slot = self.slot(at);
        self.buf[slot] = value;
    }

    fn range(&self, range: Range<usize>) -> Vec<T> {
        range.map(|at| self.get(at)).collect()
    }

    fn to_vec(&self) -> Vec<T> {
        [&self.buf[..self.start], &self.buf[self.end..]].concat()
    }

    fn splice(&mut self, at: usize, remove: usize, insert: &[T]) {
        let gap = self.end - self.start;
        if at < self.start {
            self.buf.copy_within(at..self.start, at + gap);
        } else {
            self.buf.copy_within(self.end..at + gap, self.start);
        }
        self.start = at;
        self.end = at + gap + remove;
        if self.end - self.start < insert.len() {
            let grow = insert.len() + GAP;
            let tail = self.end..self.buf.len();
            self.buf.resize(self.buf.len() + grow, T::default());
            self.buf.copy_within(tail, self.end + grow);
            self.end += grow;
        }
        self.buf[self.start..self.start + insert.len()].copy_from_slice(insert);
        self.start += insert.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replayed(start: &str, ops: &[(u32, DiffOp)]) -> Vec<(u32, String)> {
        let mut content = Track::<u8>::default();
        let mut touched = Track::<u32>::default();
        let whole = DiffOp::Insert { at: 0, bytes: start.as_bytes().to_vec() };
        splice(&mut content, &mut touched, &whole, 0).unwrap();
        for (entry, op) in ops {
            splice(&mut content, &mut touched, op, *entry).unwrap();
        }
        let history = DocHistory {
            content: content.to_vec(),
            touched: touched.to_vec(),
            ..Default::default()
        };
        history
            .blame()
            .into_iter()
            .map(|(entry, line)| {
                (entry as u32, String::from_utf8_lossy(&history.content[line]).into_owned())
            })
            .collect()
    }

    #[test]
    fn a_line_belongs_to_the_newest_entry_that_touched_it() {
        let lines = replayed(
            "one\ntwo\nthree\nfour\n",
            &[
                (1, DiffOp::Insert { at: 4, bytes: b"t".to_vec() }),
                (2, DiffOp::Delete { at: 12, len: 2 }),
                (3, DiffOp::Replace { at: 13, len: 4, bytes: b"4".to_vec() }),
            ],
        );
        assert_eq!(
            lines,
            vec![
                (0, "one\n".to_string()),
                (1, "ttwo\n".to_string()),
                (2, "thr\n".to_string()),
                (3, "4\n".to_string()),
            ]
        );
    }

    #[test]
    fn deleting_whole_lines_leaves_their_neighbours_alone() {
        let lines = replayed("one\ntwo\nthree\n", &[(1, DiffOp::Delete { at: 4, len: 4 })]);
        assert_eq!(lines, vec![(0, "one\n".to_string()), (0, "three\n".to_string())]);
    }

    #[test]
    fn joining_two_lines_touches_the_joined_line() {
        let lines = replayed("one\ntwo\n", &[(1, DiffOp::Delete { at: 3, len: 1 })]);
        assert_eq!(lines, vec![(1, "onetwo\n".to_string())]);
    }

    #[test]
    fn an_edit_past_the_end_is_refused() {
        let mut content = Track::<u8>::default();
        let mut touched = Track::<u32>::default();
        assert!(splice(&mut content, &mut touched, &DiffOp::Delete { at: 0, len: 1 }, 0).is_none());
    }
}
