use futures::Stream;
use lb_rs::model::api::{LiveMessage, LivePeer, LiveSignal};
use lb_rs::model::file_metadata::Owner;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use uuid::Uuid;

const QUEUED_MESSAGES: usize = 256;

#[derive(Clone, Default)]
pub struct DocLive {
    docs: Arc<Mutex<HashMap<Uuid, Vec<Watcher>>>>,
}

struct Watcher {
    stream: Uuid,
    peer: LivePeer,
    sender: Sender<LiveMessage>,
}

pub struct LiveStream {
    live: DocLive,
    id: Uuid,
    stream: Uuid,
    receiver: Receiver<LiveMessage>,
}

impl Stream for LiveStream {
    type Item = LiveMessage;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<LiveMessage>> {
        self.receiver.poll_recv(cx)
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        let mut docs = self.live.docs.lock().unwrap();
        if let Some(watchers) = docs.get_mut(&self.id) {
            watchers.retain(|watcher| watcher.stream != self.stream);
            send_peers(watchers);
            if watchers.is_empty() {
                docs.remove(&self.id);
            }
        }
    }
}

impl DocLive {
    pub fn join(&self, id: Uuid, owner: Owner, device: Uuid) -> LiveStream {
        let (sender, receiver) = channel(QUEUED_MESSAGES);
        let stream = Uuid::new_v4();
        let mut docs = self.docs.lock().unwrap();
        let watchers = docs.entry(id).or_default();
        watchers.retain(|watcher| watcher.peer.device != device);
        watchers.push(Watcher { stream, peer: LivePeer { owner, device, signal: None }, sender });
        send_peers(watchers);
        LiveStream { live: self.clone(), id, stream, receiver }
    }

    pub fn head(&self, id: Uuid, head: u64) {
        let mut docs = self.docs.lock().unwrap();
        if let Some(watchers) = docs.get_mut(&id) {
            send(watchers, LiveMessage::Head(head), None);
        }
    }

    pub fn signal(&self, id: Uuid, owner: Owner, device: Uuid, signal: LiveSignal) {
        let mut docs = self.docs.lock().unwrap();
        let Some(watchers) = docs.get_mut(&id) else { return };
        let Some(watcher) = watchers
            .iter_mut()
            .find(|watcher| watcher.peer.device == device && watcher.peer.owner == owner)
        else {
            return;
        };
        watcher.peer.signal = Some(signal);
        let peer = watcher.peer.clone();
        send(watchers, LiveMessage::Signal(peer), Some(device));
    }
}

fn send(watchers: &mut Vec<Watcher>, message: LiveMessage, except: Option<Uuid>) {
    let before = watchers.len();
    watchers.retain(|watcher| {
        Some(watcher.peer.device) == except || watcher.sender.try_send(message.clone()).is_ok()
    });
    if watchers.len() != before {
        send_peers(watchers);
    }
}

fn send_peers(watchers: &mut Vec<Watcher>) {
    loop {
        let peers: Vec<LivePeer> = watchers
            .iter()
            .map(|watcher| watcher.peer.clone())
            .collect();
        let before = watchers.len();
        watchers.retain(|watcher| {
            watcher
                .sender
                .try_send(LiveMessage::Peers(peers.clone()))
                .is_ok()
        });
        if watchers.len() == before {
            return;
        }
    }
}
