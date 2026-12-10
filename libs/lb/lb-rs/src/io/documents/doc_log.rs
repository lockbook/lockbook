use std::path::PathBuf;
use std::{fs, io};

use db_rs::View;
use db_rs::config::Config;
use db_rs::errors::{Error, Result as DbResult};
use db_rs::log::Log;
use serde::{Deserialize, Serialize};

use crate::model::doc_entry::{DocEntry, append, latest};
use crate::model::errors::LbResult;
use crate::model::file_metadata::DocumentHmac;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum LogOp {
    Base(DocEntry),
    Local(DocEntry),
    Trim { through: u64 },
}

#[derive(Default)]
pub struct DocLog {
    pub dir: PathBuf,
    pub base: Vec<DocEntry>,
    pub local: Vec<DocEntry>,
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

    fn handle_events(&mut self, seq_no: u64, events: &[u8]) -> DbResult<()> {
        let ops: Vec<LogOp> = bincode::deserialize(events).map_err(invalid)?;
        ops.into_iter().for_each(|op| self.apply(op));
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
        let base = self.base.iter().cloned().map(LogOp::Base);
        let local = self.local.iter().cloned().map(LogOp::Local);
        bincode::serialize(&base.chain(local).collect::<Vec<_>>()).map_err(invalid)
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
        let mut log = <Self as View>::init(&config.log_location(dir.join("log")))?;
        log.dir = dir;
        Ok(log)
    }

    pub fn latest(&self) -> Option<DocumentHmac> {
        latest(&self.local).or(latest(&self.base))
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
            LogOp::Local(entry) => append(&mut self.local, entry),
            LogOp::Trim { through } => self.local.retain(|entry| entry.seq > through),
        }
    }
}

fn invalid(err: bincode::Error) -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, err))
}
