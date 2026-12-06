use serde::{Deserialize, Serialize};

use crate::model::file_metadata::DocumentHmac;

use super::diff::Diff;
use super::snapshot::Snapshot;
use super::version::SignedVersion;

#[derive(Default)]
pub struct DocState {
    pub head: u64,
    pub last_snapshot: Option<Snapshot>,
    pub latest: Option<DocumentHmac>,
    pub diffs: Vec<Diff>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum DocOp {
    SnapshotWritten(Snapshot),
    DiffWritten(Diff),
    Trimmed { through: u64 },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum DocEntry {
    Snapshot(Snapshot),
    Diff(Diff),
}

impl DocEntry {
    pub fn seq(&self) -> u64 {
        match self {
            DocEntry::Snapshot(snapshot) => snapshot.seq,
            DocEntry::Diff(diff) => diff.seq,
        }
    }

    pub fn version(&self) -> &SignedVersion {
        match self {
            DocEntry::Snapshot(snapshot) => &snapshot.version,
            DocEntry::Diff(diff) => &diff.version,
        }
    }

    pub fn op(&self) -> DocOp {
        match self {
            DocEntry::Snapshot(snapshot) => DocOp::SnapshotWritten(snapshot.clone()),
            DocEntry::Diff(diff) => DocOp::DiffWritten(diff.clone()),
        }
    }
}

impl DocState {
    pub fn is_empty(&self) -> bool {
        self.last_snapshot.is_none() && self.diffs.is_empty()
    }

    pub fn hmac_at(&self, seq: u64) -> Option<DocumentHmac> {
        match &self.last_snapshot {
            Some(snapshot) if snapshot.seq == seq => {
                Some(snapshot.version.timestamped_value.value.hmac)
            }
            _ => self
                .diffs
                .iter()
                .find(|diff| diff.seq == seq)
                .map(|diff| diff.version.timestamped_value.value.hmac),
        }
    }

    pub fn ops(&self) -> Vec<DocOp> {
        self.last_snapshot
            .clone()
            .map(DocOp::SnapshotWritten)
            .into_iter()
            .chain(self.diffs.iter().cloned().map(DocOp::DiffWritten))
            .collect()
    }

    pub fn apply(&mut self, op: &DocOp) {
        match op {
            DocOp::SnapshotWritten(snapshot) => {
                self.head = snapshot.seq;
                self.latest = Some(snapshot.version.timestamped_value.value.hmac);
                self.last_snapshot = Some(snapshot.clone());
                self.diffs.clear();
            }
            DocOp::DiffWritten(diff) => {
                self.head = diff.seq;
                self.latest = Some(diff.version.timestamped_value.value.hmac);
                self.diffs.push(diff.clone());
            }
            DocOp::Trimmed { through } => {
                if self
                    .last_snapshot
                    .as_ref()
                    .is_some_and(|s| s.seq <= *through)
                {
                    self.last_snapshot = None;
                }
                self.diffs.retain(|diff| diff.seq > *through);
                if self.is_empty() {
                    self.latest = None;
                }
            }
        }
    }
}
