use lb_rs::model::api::DocEvent;
use lb_rs::model::file_metadata::Owner;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{Receiver, Sender, channel};

const QUEUED_EVENTS: usize = 256;

#[derive(Clone, Default)]
pub struct DocEvents {
    subscribers: Arc<Mutex<HashMap<Owner, Vec<Sender<DocEvent>>>>>,
}

impl DocEvents {
    pub fn subscribe(&self, owner: Owner) -> Receiver<DocEvent> {
        let (sender, receiver) = channel(QUEUED_EVENTS);
        let mut subscribers = self.subscribers.lock().unwrap();
        let senders = subscribers.entry(owner).or_default();
        senders.retain(|sender| !sender.is_closed());
        senders.push(sender);
        receiver
    }

    pub fn publish(&self, watchers: &HashSet<Owner>, event: DocEvent) {
        let mut subscribers = self.subscribers.lock().unwrap();
        for owner in watchers {
            if let Some(senders) = subscribers.get_mut(owner) {
                senders.retain(|sender| sender.try_send(event).is_ok());
                if senders.is_empty() {
                    subscribers.remove(owner);
                }
            }
        }
    }
}
