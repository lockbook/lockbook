use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use db_rs::View;
use db_rs::config::Config;
use db_rs::log::Log;
use rayon::prelude::*;

use crate::model::crypto::AESKey;
use crate::model::doc_entry::{Change, DocEntry};
use crate::model::errors::LbResult;
use crate::model::{pubkey, symkey};
use crate::service::documents::document_hmac;

use super::diff::DiffOp;
use super::doc_content::read_chunks;
use super::doc_journal::DocJournal;
use super::doc_log::LogOp;
use super::gap::Gap;
use super::snapshot::Chunk;
use super::store::chunk_path;

const HMAC_BUDGET: usize = 256 * 1024 * 1024;
const SNAPSHOT_DIFF_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
pub struct DocHistory {
    pub entries: Vec<Replayed>,
    pub journal: Vec<(u64, Vec<LogOp>)>,
    pub content: Vec<u8>,
    pub touched: Vec<u32>,
    pub problems: Vec<String>,
    pub hmacs_checked: usize,
    pub chunks_on_disk: usize,
    pub log_bytes: u64,
}

pub struct Replayed {
    pub entry: DocEntry,
    pub pushed: bool,
    pub name: String,
    pub fold: bool,
    pub edits: Vec<Edit>,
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
        for line in self.content.split_inclusive(|byte| *byte == b'\n') {
            let end = start + line.len();
            let entry = self.touched[start..end].iter().copied().max().unwrap_or(0);
            lines.push((entry as usize, start..end));
            start = end;
        }
        lines
    }
}

pub fn replay(dir: &Path, key: &AESKey) -> LbResult<DocHistory> {
    let config = Config::default().read_only().log_location(dir.join("log"));
    if !fs::exists(&config.log_location)? || Log::find_latest(&config)?.is_none() {
        return Ok(DocHistory::default());
    }
    let DocJournal { transactions: journal, .. } = DocJournal::init(&config)?;
    let (mut entries, mut problems, mut hmacs_checked) = (vec![], vec![], 0);

    let (mut chain, mut local): (Vec<&DocEntry>, Vec<&DocEntry>) = (vec![], vec![]);
    for op in journal.iter().flat_map(|(_, ops)| ops) {
        match op {
            LogOp::Base(entry) => chain.push(entry),
            LogOp::Local(entry) if entry.is_snapshot() => local = vec![entry],
            LogOp::Local(entry) => local.push(entry),
            LogOp::Trim { through } => local.retain(|entry| entry.seq > *through),
            LogOp::Requires(_) => {}
        }
    }
    let pushed = chain.len();
    let base_head = chain.last().map_or(0, |entry| entry.seq);
    let stale = local.iter().filter(|entry| entry.seq <= base_head);
    let stale = stale.count();
    if stale > 0 {
        problems.push(format!("{stale} local entries sit at or below the pushed head {base_head}"));
    }
    chain.extend(local.iter().filter(|entry| entry.seq > base_head));

    let signed = |entry: &DocEntry| pubkey::verify_signature(&entry.version).is_ok();
    let unsigned = chain.par_iter().filter(|entry| !signed(entry));
    let unsigned: Vec<u64> = unsigned.map(|entry| entry.seq).collect();
    let problem = |seq: &u64| format!("the signature at position {seq} does not verify");
    problems.extend(unsigned.iter().map(problem));

    let (mut content, mut touched) = (Gap::default(), Gap::default());
    let mut budget = HMAC_BUDGET;
    let mut matches = true;
    for (index, entry) in chain.iter().enumerate() {
        let (seq, version) = (entry.seq, &entry.version.timestamped_value.value);
        let previous = index.checked_sub(1).map(|at| chain[at]);
        if let Some(prev) = previous {
            if seq != prev.seq + 1 {
                problems.push(format!("position {seq} follows position {}", prev.seq));
            }
            if version.base != Some(prev.hmac()) {
                problems.push(format!("position {seq} does not build on position {}", prev.seq));
            }
        }

        let snapshot = entry.is_snapshot();
        let fold = snapshot && previous.is_some_and(|prev| prev.hmac() == version.hmac);
        let lost = |chunk: &&Chunk| !chunk_path(dir, &chunk.hmac).exists();
        let missing = entry.chunks().iter().filter(lost).count();
        if missing > 0 {
            problems.push(format!("the snapshot at position {seq} is missing {missing} chunks"));
        }
        let ops = match &entry.change {
            Change::Diff { ops, .. } => symkey::decrypt(key, ops)?,
            Change::Snapshot(_) if fold || missing > 0 => vec![],
            Change::Snapshot(chunks) => {
                let (old, new) = (content.to_vec(), read_chunks(dir, key, chunks)?);
                if old.len().min(new.len()) > SNAPSHOT_DIFF_LIMIT {
                    vec![DiffOp::Replace { at: 0, len: old.len(), bytes: new }]
                } else {
                    DiffOp::diff(&old, &new)
                }
            }
        };
        let mut edits = vec![];
        for op in &ops {
            let Some(edit) = splice(&mut content, &mut touched, op, index as u32) else {
                problems.push(format!("the diff at position {seq} reaches past the document"));
                break;
            };
            if !snapshot {
                edits.push(edit);
            }
        }

        let last = index + 1 == chain.len() || index + 1 == pushed;
        if matches && (last || budget >= content.len()) {
            budget = budget.saturating_sub(content.len());
            hmacs_checked += 1;
            matches = document_hmac(key, &content.to_vec())? == version.hmac;
            if !matches {
                problems
                    .push(format!("content replayed to position {seq} does not match its hmac"));
            }
        }
        let (entry, pushed, name) = ((*entry).clone(), index < pushed, String::new());
        entries.push(Replayed { entry, pushed, name, fold, edits });
    }

    let chunks_on_disk = sizes(dir.join("chunks"), ".pending", false).count();
    let log_bytes = sizes(dir.join("log"), ".log", true).sum();
    let disk = DocHistory { chunks_on_disk, log_bytes, ..Default::default() };
    let (content, touched) = (content.finish(), touched.finish());
    Ok(DocHistory { entries, journal, content, touched, problems, hmacs_checked, ..disk })
}

fn sizes(dir: PathBuf, suffix: &str, wanted: bool) -> impl Iterator<Item = u64> + '_ {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let named = move |file: &fs::DirEntry| file.file_name().to_string_lossy().ends_with(suffix);
    let files = files.filter(move |file| named(file) == wanted);
    files.filter_map(|file| Some(file.metadata().ok()?.len()))
}

fn splice(content: &mut Gap<u8>, touched: &mut Gap<u32>, op: &DiffOp, entry: u32) -> Option<Edit> {
    let (at, remove, insert) = op.parts();
    if at.checked_add(remove).is_none_or(|end| end > content.len()) {
        return None;
    }
    let removed = content.slice(at..at + remove);
    let whole_lines = removed.ends_with(b"\n") && (at == 0 || content.slice(at - 1..at) == b"\n");
    content.splice(at, remove, insert).ok()?;
    touched
        .splice(at, remove, &vec![entry; insert.len()])
        .ok()?;
    if remove > 0 && insert.is_empty() && !whole_lines && touched.len() > 0 {
        let last = at.min(touched.len() - 1);
        touched.splice(last, 1, &[entry]).ok()?;
    }
    Some(Edit { at, removed, inserted: insert.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blamed(start: &str, ops: &[(u32, DiffOp)]) -> Option<String> {
        let (mut content, mut touched) = (Gap::new(vec![]), Gap::new(vec![]));
        let whole = (0, DiffOp::Insert { at: 0, bytes: start.as_bytes().to_vec() });
        for (entry, op) in [whole].iter().chain(ops) {
            splice(&mut content, &mut touched, op, *entry)?;
        }
        let (content, touched) = (content.finish(), touched.finish());
        let history = DocHistory { content, touched, ..Default::default() };
        let line = |(entry, line): (usize, Range<usize>)| {
            format!("{entry} {}", String::from_utf8_lossy(&history.content[line]))
        };
        Some(history.blame().into_iter().map(line).collect())
    }

    #[test]
    fn a_line_belongs_to_the_newest_entry_that_touched_it() {
        let ops = [
            (1, DiffOp::Insert { at: 4, bytes: b"t".to_vec() }),
            (2, DiffOp::Delete { at: 12, len: 2 }),
            (3, DiffOp::Replace { at: 13, len: 4, bytes: b"4".to_vec() }),
        ];
        let lines = blamed("one\ntwo\nthree\nfour\n", &ops).unwrap();
        assert_eq!(lines, "0 one\n1 ttwo\n2 thr\n3 4\n");
    }

    #[test]
    fn deleting_whole_lines_leaves_their_neighbours_alone() {
        let ops = [(1, DiffOp::Delete { at: 4, len: 4 })];
        assert_eq!(blamed("one\ntwo\nthree\n", &ops).unwrap(), "0 one\n0 three\n");
    }

    #[test]
    fn joining_two_lines_touches_the_joined_line() {
        let ops = [(1, DiffOp::Delete { at: 3, len: 1 })];
        assert_eq!(blamed("one\ntwo\n", &ops).unwrap(), "1 onetwo\n");
    }

    #[test]
    fn an_edit_past_the_end_is_refused() {
        assert_eq!(blamed("", &[(1, DiffOp::Delete { at: 0, len: 1 })]), None);
    }
}
