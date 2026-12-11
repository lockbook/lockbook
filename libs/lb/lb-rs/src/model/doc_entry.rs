use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::io::documents::diff::DiffOp;
use crate::io::documents::snapshot::Chunk;
use crate::io::documents::version::Version;
use crate::model::api::DocLogError;
use crate::model::crypto::{AESEncrypted, ECSigned};
use crate::model::file_metadata::DocumentHmac;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DocEntry {
    pub seq: u64,
    pub version: ECSigned<Version>,
    pub change: Change,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Change {
    Snapshot(Vec<Chunk>),
    Diff { doc_id: Uuid, ops: AESEncrypted<Vec<DiffOp>> },
}

impl DocEntry {
    pub fn hmac(&self) -> DocumentHmac {
        self.version.timestamped_value.value.hmac
    }

    pub fn is_snapshot(&self) -> bool {
        matches!(self.change, Change::Snapshot(_))
    }

    pub fn chunks(&self) -> &[Chunk] {
        match &self.change {
            Change::Snapshot(chunks) => chunks,
            Change::Diff { .. } => &[],
        }
    }
}

pub fn head(entries: &[DocEntry]) -> u64 {
    entries.last().map_or(0, |entry| entry.seq)
}

pub fn latest(entries: &[DocEntry]) -> Option<DocumentHmac> {
    entries.last().map(DocEntry::hmac)
}

pub fn after(entries: &[DocEntry], seq: u64) -> Vec<DocEntry> {
    let newer = entries.iter().filter(|entry| entry.seq > seq);
    newer.cloned().collect()
}

pub fn from_last_snapshot(entries: &[DocEntry]) -> &[DocEntry] {
    let start = entries.iter().rposition(DocEntry::is_snapshot);
    &entries[start.unwrap_or(0)..]
}

pub fn append(entries: &mut Vec<DocEntry>, entry: DocEntry) {
    if entry.is_snapshot() {
        entries.clear();
    }
    entries.push(entry);
}

pub fn check(
    state: &[DocEntry], id: Uuid, entries: &[DocEntry], has_chunk: impl Fn(&DocumentHmac) -> bool,
) -> Result<(), DocLogError> {
    let (mut seq, mut hmac) = (head(state), latest(state));
    for entry in entries {
        let version = &entry.version.timestamped_value.value;
        match &entry.change {
            _ if entry.seq != seq + 1 => return Err(DocLogError::Behind { head: head(state) }),
            _ if version.base != hmac => return Err(DocLogError::BaseMismatch),
            Change::Diff { doc_id, .. } if *doc_id != id => return Err(DocLogError::WrongDocument),
            _ => {}
        }
        let missing = entry.chunks().iter().map(|chunk| chunk.hmac);
        let missing: Vec<DocumentHmac> = missing.filter(|hmac| !has_chunk(hmac)).collect();
        if !missing.is_empty() {
            return Err(DocLogError::ChunksMissing(missing));
        }
        (seq, hmac) = (entry.seq, Some(version.hmac));
    }
    Ok(())
}
