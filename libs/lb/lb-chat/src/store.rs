//! Where the `.thread` lines live. A line is only ever added, and a sync
//! landing between the read and the write is merged with.

use std::sync::Arc;

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::thread::{Buffer, Line};
use tokio::runtime::Runtime;
use tokio::sync::Notify;

pub trait Store {
    fn load(&self) -> Result<Buffer, String>;
    fn append(&self, line: &Line) -> Result<(), String>;
}

pub struct LbStore {
    lb: Lb,
    id: Uuid,
    wrote: Arc<Notify>,
}

impl LbStore {
    pub fn new(lb: Lb, id: Uuid, rt: &Runtime) -> Self {
        let wrote = Arc::new(Notify::new());
        let (written, core) = (wrote.clone(), lb.async_lb().clone());
        rt.spawn(async move {
            loop {
                written.notified().await;
                let _ = core.sync().await;
            }
        });
        Self { lb, id, wrote }
    }
}

impl Store for LbStore {
    fn load(&self) -> Result<Buffer, String> {
        let bytes = self.lb.read_document(self.id).map_err(|e| e.to_string())?;
        Ok(Buffer::new(&bytes))
    }

    fn append(&self, line: &Line) -> Result<(), String> {
        let base = self.lb.read_document(self.id).map_err(|e| e.to_string())?;
        let mut buffer = Buffer::new(&base);
        buffer.push(line.clone());
        self.lb
            .write_from_base(self.id, &base, buffer.serialize(), None)
            .map_err(|e| e.to_string())?;
        self.wrote.notify_one();
        Ok(())
    }
}
