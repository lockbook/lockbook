use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use lb_rs::Uuid;
use lb_rs::model::thread::Body;
use lb_thread::{Command, Event};

use super::{Ran, Run};
use crate::workspace::{ThreadBadge, WsPersistentStore};

pub type Threads = Arc<Mutex<Supervisor>>;

pub(super) struct Parked {
    pub run: Run,
    pub backlog: VecDeque<Ran>,
    done: bool,
}

#[derive(Default)]
pub struct Supervisor {
    parked: HashMap<Uuid, Parked>,
    unseen: HashSet<Uuid>,
    persistence: Option<WsPersistentStore>,
}

impl Supervisor {
    pub fn new(persistence: WsPersistentStore) -> Self {
        let unseen = persistence.get_unseen_threads().into_iter().collect();
        Self { parked: HashMap::new(), unseen, persistence: Some(persistence) }
    }

    pub(super) fn park(&mut self, id: Uuid, run: Run, backlog: VecDeque<Ran>) {
        let done = backlog.iter().any(|ran| matches!(ran, Ran::Done(_)));
        self.parked.insert(id, Parked { run, backlog, done });
    }

    pub(super) fn claim(&mut self, id: Uuid) -> Option<Parked> {
        self.parked.remove(&id)
    }

    pub fn badge(&self, id: Uuid) -> ThreadBadge {
        let running = |parked: &Parked| !parked.done && !parked.run.open.is_empty();
        if self.parked.get(&id).is_some_and(running) {
            ThreadBadge::Running
        } else if self.unseen.contains(&id) {
            ThreadBadge::Unseen
        } else {
            ThreadBadge::None
        }
    }

    pub fn mark_seen(&mut self, id: Uuid) {
        if self.unseen.remove(&id) {
            self.persist();
        }
    }

    pub fn mark_unseen(&mut self, id: Uuid) {
        if self.unseen.insert(id) {
            self.persist();
        }
    }

    fn persist(&mut self) {
        if let Some(persistence) = &mut self.persistence {
            let mut unseen: Vec<Uuid> = self.unseen.iter().copied().collect();
            unseen.sort();
            persistence.set_unseen_threads(unseen);
        }
    }

    pub fn pump(&mut self) {
        let mut finished = Vec::new();
        for (id, parked) in &mut self.parked {
            while !parked.done {
                let ran = match parked.run.rx.try_recv() {
                    Ok(ran) => ran,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        Ran::Done(Err("The session stopped without saying why.".into()))
                    }
                };
                let writing = |ran: &Ran| match ran {
                    Ran::Event(event) => matches!(**event, Event::Writing(_)),
                    Ran::Done(_) => false,
                };
                if writing(&ran) {
                    parked.backlog.retain(|earlier| !writing(earlier));
                }
                match &ran {
                    Ran::Event(event) => {
                        if let Event::Line(line) = &**event {
                            match &line.body {
                                Body::Start { turn, .. } => {
                                    parked.run.open.insert(*turn);
                                }
                                Body::End { turn, .. } => {
                                    parked.run.open.remove(turn);
                                    if parked.run.open.is_empty() {
                                        finished.push(*id);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Ran::Done(result) => {
                        parked.done = true;
                        if result.is_err() {
                            finished.push(*id);
                        }
                    }
                }
                parked.backlog.push_back(ran);
            }
        }
        for id in finished {
            self.mark_unseen(id);
        }
    }

    pub fn shut_down(&mut self) -> Vec<JoinHandle<()>> {
        let close = |parked: &mut Parked| {
            let _ = parked.run.commands.send(Command::Close);
            parked.run.hosting.take()
        };
        self.parked.values_mut().filter_map(close).collect()
    }
}
