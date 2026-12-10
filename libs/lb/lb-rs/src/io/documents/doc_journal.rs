use db_rs::View;
use db_rs::errors::{Error, Result as DbResult};
use db_rs::log::Log;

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
