use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use lb_rs::Uuid;
use lb_thread::Command;

use super::Run;

pub type Threads = Arc<Mutex<Supervisor>>;

#[derive(Default)]
pub struct Supervisor {
    parked: HashMap<Uuid, Run>,
}

impl Supervisor {
    pub fn of(ctx: &egui::Context) -> Threads {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Threads>(egui::Id::NULL).clone())
    }

    pub(super) fn park(&mut self, id: Uuid, run: Run) {
        self.parked.insert(id, run);
    }

    pub(super) fn claim(&mut self, id: Uuid) -> Option<Run> {
        self.parked.remove(&id)
    }

    pub fn running(&self, id: Uuid) -> bool {
        let running = |run: &Run| !run.done && !run.open.is_empty();
        self.parked.get(&id).is_some_and(running)
    }

    pub fn poll_runs(&mut self) -> Vec<Uuid> {
        let finished = |(id, run): (&Uuid, &mut Run)| run.listen().then_some(*id);
        self.parked.iter_mut().filter_map(finished).collect()
    }

    pub fn shut_down(&mut self) -> Vec<JoinHandle<()>> {
        let close = |run: &mut Run| {
            let _ = run.commands.send(Command::Close);
            run.hosting.take()
        };
        self.parked.values_mut().filter_map(close).collect()
    }
}
