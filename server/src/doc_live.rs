use crate::schema::ServerV6;
use futures::Stream;
use lb_rs::model::api::{LiveMessage, LivePeer, LiveSignal};
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::tree_like::TreeLike;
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
    consent: bool,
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
            if retain(watchers, |watcher| watcher.stream != self.stream) {
                send_peers(watchers);
            }
            if watchers.is_empty() {
                docs.remove(&self.id);
            }
        }
    }
}

impl DocLive {
    pub(crate) fn revalidate(&self, db: &ServerV6) {
        let mut tree = db.metas.as_lazy();
        self.docs.lock().unwrap().retain(|id, watchers| {
            let Ok(false) = tree.calculate_deleted(id) else { return false };
            let Ok(sources) = tree.access_sources(id) else { return false };
            if retain(watchers, |watcher| {
                let owner = &watcher.peer.owner;
                let Some(owned) = db.owned_files.get(owner) else { return false };
                let Some(shared) = db.shared_files.get(owner) else { return false };
                owned.contains(id) || !shared.is_disjoint(&sources)
            }) {
                send_peers(watchers);
            }
            !watchers.is_empty()
        });
    }

    pub fn join(&self, id: Uuid, owner: Owner, device: Uuid, consent: bool) -> LiveStream {
        let (sender, receiver) = channel(QUEUED_MESSAGES);
        let stream = Uuid::new_v4();
        let mut docs = self.docs.lock().unwrap();
        let watchers = docs.entry(id).or_default();
        let was_visible = retain(watchers, |w| (w.peer.owner, w.peer.device) != (owner, device));
        if !consent && !was_visible {
            let _ = sender.try_send(peers(watchers));
        }
        let peer = LivePeer { owner, device, signal: None };
        watchers.push(Watcher { stream, peer, consent, sender });
        if consent || was_visible {
            send_peers(watchers);
        }
        LiveStream { live: self.clone(), id, stream, receiver }
    }

    pub fn signal(&self, id: Uuid, owner: Owner, device: Uuid, signal: LiveSignal) {
        let mut docs = self.docs.lock().unwrap();
        let Some(watchers) = docs.get_mut(&id) else { return };
        let Some(watcher) = watchers.iter_mut().find(|watcher| {
            watcher.consent && watcher.peer.device == device && watcher.peer.owner == owner
        }) else {
            return;
        };
        watcher.peer.signal = Some(signal);
        let peer = watcher.peer.clone();
        send(watchers, LiveMessage::Signal(peer), device);
    }
}

// Only a visible departure changes the roster, including when a slow receiver falls behind.
fn retain(watchers: &mut Vec<Watcher>, mut keep: impl FnMut(&Watcher) -> bool) -> bool {
    let mut visible_left = false;
    watchers.retain(|watcher| {
        let keep = keep(watcher);
        visible_left |= !keep && watcher.consent;
        keep
    });
    visible_left
}

fn send(watchers: &mut Vec<Watcher>, message: LiveMessage, except: Uuid) {
    if retain(watchers, |watcher| {
        watcher.peer.device == except || watcher.sender.try_send(message.clone()).is_ok()
    }) {
        send_peers(watchers);
    }
}

fn peers(watchers: &[Watcher]) -> LiveMessage {
    let visible = watchers.iter().filter(|w| w.consent);
    LiveMessage::Peers(visible.map(|w| w.peer.clone()).collect())
}

fn send_peers(watchers: &mut Vec<Watcher>) {
    loop {
        let peers = peers(watchers);
        if !retain(watchers, |w| w.sender.try_send(peers.clone()).is_ok()) {
            return;
        }
    }
}
