use std::path::PathBuf;
use std::{fs, io};

use db_rs::View;
use db_rs::config::Config;
use db_rs::errors::{Error, Result as DbResult};
use db_rs::log::Log;
use serde::{Deserialize, Serialize};

use crate::model::doc_entry::{DocEntry, append, from_last_snapshot, latest};
use crate::model::errors::{LbErr, LbErrKind, LbResult};
use crate::model::file_metadata::DocumentHmac;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum LogOp {
    Base(DocEntry),
    Local(DocEntry),
    Trim { through: u64 },
    Requires(LbVersion),
}

pub type LbVersion = (u32, u32, u32);

pub fn lb_version() -> LbVersion {
    let part = |part: &str| part.parse().expect("crate version part");
    let major = part(env!("CARGO_PKG_VERSION_MAJOR"));
    (major, part(env!("CARGO_PKG_VERSION_MINOR")), part(env!("CARGO_PKG_VERSION_PATCH")))
}

#[derive(Default)]
pub struct DocLog {
    pub dir: PathBuf,
    pub base: Vec<DocEntry>,
    pub local: Vec<DocEntry>,
    pub requires: Option<LbVersion>,
    pending: Vec<LogOp>,
    log: Option<Log>,
    last_modified: u64,
}

impl View for DocLog {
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

    fn handle_events(&mut self, seq_no: u64, mut events: &[u8]) -> DbResult<()> {
        let count: u64 = bincode::deserialize_from(&mut events).map_err(invalid)?;
        for _ in 0..count {
            self.apply(bincode::deserialize_from(&mut events).map_err(invalid)?);
            if self.requires > Some(lb_version()) {
                return Err(Error::Io(io::ErrorKind::Unsupported.into()));
            }
        }
        self.last_modified = seq_no;
        Ok(())
    }

    fn take_pending(&mut self, seq_no: u64) -> Vec<u8> {
        if self.pending.is_empty() {
            return vec![];
        }
        self.last_modified = seq_no;
        bincode::serialize(&std::mem::take(&mut self.pending)).expect("doc ops encode")
    }

    fn generate_snapshot(&mut self) -> DbResult<Vec<u8>> {
        let requires = self.requires.map(LogOp::Requires).into_iter();
        let base = self.base.iter().cloned().map(LogOp::Base);
        let local = self.local.iter().cloned().map(LogOp::Local);
        bincode::serialize(&requires.chain(base).chain(local).collect::<Vec<_>>()).map_err(invalid)
    }
}

impl DocLog {
    pub fn init(dir: PathBuf, config: Config, create: bool) -> LbResult<Self> {
        if create {
            fs::create_dir_all(dir.join("chunks"))?;
            fs::create_dir_all(dir.join("log"))?;
        } else if !fs::exists(dir.join("log"))? {
            return Ok(Self { dir, ..Default::default() });
        }
        let log = <Self as View>::init(&config.log_location(dir.join("log")));
        let mut log = log.map_err(|err| match err {
            Error::Io(err) if err.kind() == io::ErrorKind::Unsupported => {
                LbErrKind::ClientUpdateRequired.into()
            }
            err => LbErr::from(err),
        })?;
        log.dir = dir;
        Ok(log)
    }

    pub fn latest(&self) -> Option<DocumentHmac> {
        latest(&self.local).or(latest(&self.base))
    }

    pub fn compact_if(&mut self, snapshotted: bool) {
        if snapshotted {
            if let Err(err) = self.snapshot() {
                warn!("compacting {:?} failed: {err:?}", self.dir);
            }
        }
    }

    pub fn since_snapshot(&self) -> (&[DocEntry], &[DocEntry]) {
        let local = from_last_snapshot(&self.local);
        let snapshot = local.first().is_some_and(DocEntry::is_snapshot);
        (if snapshot { &[] } else { &self.base }, local)
    }

    pub fn push(&mut self, ops: impl IntoIterator<Item = LogOp>) {
        for op in ops {
            self.pending.push(op.clone());
            self.apply(op);
        }
    }

    fn apply(&mut self, op: LogOp) {
        match op {
            LogOp::Base(entry) => append(&mut self.base, entry),
            LogOp::Local(entry) => {
                self.local.retain(|local| local.seq < entry.seq);
                self.local.push(entry);
            }
            LogOp::Trim { through } => self.local.retain(|entry| entry.seq > through),
            LogOp::Requires(version) => self.requires = self.requires.max(Some(version)),
        }
    }
}

pub(super) fn invalid(err: bincode::Error) -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reopened_after_requiring(version: LbVersion) -> LbResult<DocLog> {
        let dir = tempfile::tempdir().unwrap();
        let mut log = DocLog::init(dir.path().into(), Config::default(), true).unwrap();
        let tx = log.write_tx().unwrap();
        log.push([LogOp::Requires(version)]);
        tx.end_tx(&mut log).unwrap();
        drop(log);
        DocLog::init(dir.path().into(), Config::default(), true)
    }

    #[test]
    fn a_log_that_requires_a_newer_version_asks_for_an_update() {
        let (major, minor, patch) = lb_version();
        let current = reopened_after_requiring((major, minor, patch));
        assert_eq!(current.unwrap().requires, Some(lb_version()));

        let newer = reopened_after_requiring((major + 1, 0, 0));
        assert_eq!(newer.err().unwrap().kind, LbErrKind::ClientUpdateRequired);
    }
}
