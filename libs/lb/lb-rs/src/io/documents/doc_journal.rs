use std::fs;
use std::path::Path;

use db_rs::View;
use db_rs::config::Config;
use db_rs::errors::{Error, Result as DbResult};
use db_rs::log::Log;

use crate::model::doc_entry::DocEntry;
use crate::model::errors::LbResult;

use super::doc_log::{LogOp, invalid};

#[derive(Default)]
pub struct DocJournal {
    pub transactions: Vec<(u64, Vec<LogOp>)>,
    log: Option<Log>,
}

impl View for DocJournal {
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
        self.transactions.last().map_or(0, |(seq_no, _)| *seq_no)
    }

    fn handle_events(&mut self, seq_no: u64, events: &[u8]) -> DbResult<()> {
        self.transactions
            .push((seq_no, bincode::deserialize(events).map_err(invalid)?));
        Ok(())
    }

    fn take_pending(&mut self, _: u64) -> Vec<u8> {
        vec![]
    }

    fn generate_snapshot(&mut self) -> DbResult<Vec<u8>> {
        Err(Error::ReadOnly)
    }
}

impl DocJournal {
    pub fn open(dir: &Path) -> LbResult<Self> {
        let config = Config::default().read_only().from_start();
        let config = config.log_location(dir.join("log"));
        if !fs::exists(&config.log_location)? || Log::find_latest(&config)?.is_none() {
            return Ok(Self::default());
        }
        Ok(Self::init(&config)?)
    }

    pub fn pushed(&self) -> Vec<DocEntry> {
        let ops = self.transactions.iter().flat_map(|(_, ops)| ops);
        let pushed = ops.filter_map(|op| match op {
            LogOp::Base(entry) => Some(entry.clone()),
            _ => None,
        });
        pushed.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::documents::doc_log::DocLog;

    #[test]
    fn a_compaction_hides_nothing_from_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = DocLog::init(dir.path().into(), Config::default(), true).unwrap();
        for version in [(1, 0, 0), (2, 0, 0)] {
            let tx = log.write_tx().unwrap();
            log.push([LogOp::Requires(version)]);
            tx.end_tx(&mut log).unwrap();
            log.snapshot().unwrap();
        }

        let journal = DocJournal::open(dir.path()).unwrap();
        let ops = journal.transactions.iter().flat_map(|(_, ops)| ops);
        let versions = ops.map(|op| match op {
            LogOp::Requires(version) => *version,
            op => panic!("unexpected {op:?}"),
        });
        assert_eq!(versions.collect::<Vec<_>>(), [(1, 0, 0), (2, 0, 0)]);
    }
}
