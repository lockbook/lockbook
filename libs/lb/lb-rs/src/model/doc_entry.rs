use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::io::documents::diff::DiffOp;
use crate::io::documents::snapshot::Chunk;
use crate::io::documents::version::Version;
use crate::model::api::DocLogError;
use crate::model::crypto::{AESEncrypted, ECSigned};
use crate::model::errors::{LbResult, Unexpected};
use crate::model::file_metadata::DocumentHmac;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DocEntry {
    pub seq: u64,
    pub version: ECSigned<Version>,
    pub change: Change,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Change {
    Snapshot { chunks: Vec<Chunk>, total: u64 },
    Diff { doc_id: Uuid, ops: AESEncrypted<Vec<DiffOp>> },
}

impl DocEntry {
    pub fn hmac(&self) -> DocumentHmac {
        self.version.timestamped_value.value.hmac
    }

    pub fn is_snapshot(&self) -> bool {
        matches!(self.change, Change::Snapshot { .. })
    }

    pub fn chunks(&self) -> &[Chunk] {
        match &self.change {
            Change::Snapshot { chunks, .. } => chunks,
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

pub fn stored_bytes(entries: &[DocEntry]) -> LbResult<u64> {
    let entries = from_last_snapshot(entries);
    let mut bytes = match entries.first().map(|entry| &entry.change) {
        Some(Change::Snapshot { total, .. }) => *total,
        _ => 0,
    };
    for entry in entries {
        bytes += bincode::serialized_size(entry).map_unexpected()?;
    }
    Ok(bytes)
}

pub fn new_chunks(entries: &[DocEntry], chunks: &[Chunk]) -> HashSet<DocumentHmac> {
    let held = from_last_snapshot(entries)
        .iter()
        .flat_map(DocEntry::chunks);
    let held: HashSet<DocumentHmac> = held.map(|chunk| chunk.hmac).collect();
    let chunks = chunks.iter().map(|chunk| chunk.hmac);
    chunks.filter(|hmac| !held.contains(hmac)).collect()
}

pub fn snapshot_total(
    entries: &[DocEntry], chunks: &[Chunk], chunk_bytes: impl Fn(&DocumentHmac) -> LbResult<u64>,
) -> LbResult<u64> {
    let mut total = stored_bytes(entries)?;
    for hmac in new_chunks(entries, chunks) {
        total += chunk_bytes(&hmac)?;
    }
    Ok(total)
}

pub fn totals_match(
    state: &[DocEntry], entries: &[DocEntry], chunk_bytes: impl Fn(&DocumentHmac) -> LbResult<u64>,
) -> LbResult<bool> {
    if !entries.iter().any(DocEntry::is_snapshot) {
        return Ok(true);
    }
    let mut log = from_last_snapshot(state).to_vec();
    for entry in entries {
        if let Change::Snapshot { chunks, total } = &entry.change {
            if *total != snapshot_total(&log, chunks, &chunk_bytes)? {
                return Ok(false);
            }
        }
        append(&mut log, entry.clone());
    }
    Ok(true)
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
