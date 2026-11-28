use std::io;

use db_rs::View;
use db_rs::errors::{Error, Result};
use db_rs::log::Log;
use serde::{Deserialize, Serialize};

use crate::model::file_metadata::DocumentHmac;

use super::diff::Diff;
use super::snapshot::Snapshot;
use super::version::SignedVersion;

#[derive(Default)]
pub struct DocView {
    pub head: u64,
    pub last_snapshot: Option<Snapshot>,
    pub latest: Option<DocumentHmac>,
    pub diffs: Vec<(u64, DocumentHmac)>,
    pub pending: Vec<DocOp>,
    pub log: Option<Log>,
    pub last_modified: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum DocOp {
    SnapshotWritten(Snapshot),
    DiffWritten { seq: u64, hmac: DocumentHmac },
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
            DocEntry::Diff(diff) => DocOp::DiffWritten {
                seq: diff.seq,
                hmac: diff.version.timestamped_value.value.hmac,
            },
        }
    }
}

impl DocView {
    pub fn push(&mut self, op: DocOp) {
        self.apply(&op);
        self.pending.push(op);
    }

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
                .find(|(s, _)| *s == seq)
                .map(|(_, hmac)| *hmac),
        }
    }

    pub fn ops(&self) -> Vec<DocOp> {
        self.last_snapshot
            .clone()
            .map(DocOp::SnapshotWritten)
            .into_iter()
            .chain(
                self.diffs
                    .iter()
                    .map(|&(seq, hmac)| DocOp::DiffWritten { seq, hmac }),
            )
            .collect()
    }

    fn apply(&mut self, op: &DocOp) {
        match op {
            DocOp::SnapshotWritten(snapshot) => {
                self.head = snapshot.seq;
                self.latest = Some(snapshot.version.timestamped_value.value.hmac);
                self.last_snapshot = Some(snapshot.clone());
                self.diffs.clear();
            }
            DocOp::DiffWritten { seq, hmac } => {
                self.head = *seq;
                self.latest = Some(*hmac);
                self.diffs.push((*seq, *hmac));
            }
            DocOp::Trimmed { through } => {
                if self
                    .last_snapshot
                    .as_ref()
                    .is_some_and(|s| s.seq <= *through)
                {
                    self.last_snapshot = None;
                }
                self.diffs.retain(|(seq, _)| seq > through);
                if self.is_empty() {
                    self.latest = None;
                }
            }
        }
    }
}

impl View for DocView {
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

    fn handle_events(&mut self, seq_no: u64, events: &[u8]) -> Result<()> {
        let ops: Vec<DocOp> = decode(events)?;
        for op in &ops {
            self.apply(op);
        }
        self.last_modified = seq_no;
        Ok(())
    }

    fn take_pending(&mut self, seq_no: u64) -> Vec<u8> {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return vec![];
        }
        self.last_modified = seq_no;
        bincode::serialize(&pending).expect("encoding doc ops cannot fail")
    }

    fn generate_snapshot(&mut self) -> Result<Vec<u8>> {
        bincode::serialize(&self.ops())
            .map_err(|err| Error::Io(io::Error::new(io::ErrorKind::InvalidData, err)))
    }
}

fn decode<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T> {
    bincode::deserialize(bytes)
        .map_err(|err| Error::Io(io::Error::new(io::ErrorKind::InvalidData, err)))
}
