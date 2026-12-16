use std::sync::Arc;

use tokio::sync::watch;
use uuid::Uuid;

use crate::model::file_metadata::Owner;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub owner: Owner,
    pub device: Uuid,
    pub name: String,
    pub signal: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Room {
    pub connected: bool,
    pub peers: Vec<Peer>,
}

pub struct Presence {
    room: watch::Receiver<Room>,
    signals: Arc<watch::Sender<Option<Vec<u8>>>>,
    #[cfg(not(target_family = "wasm"))]
    tasks: Vec<tokio::task::AbortHandle>,
}

impl Presence {
    pub fn room(&self) -> Room {
        self.room.borrow().clone()
    }

    pub fn signal(&self, signal: Vec<u8>) {
        let _ = self.signals.send(Some(signal));
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for Presence {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[cfg(target_family = "wasm")]
impl<S: crate::io::server::Server, D: crate::io::docs::LocalDocuments> crate::Lb<S, D> {
    pub async fn open_presence(&self, _: Uuid, _: Wake) -> crate::LbResult<Presence> {
        Err(crate::LbErrKind::Unexpected("presence needs a native runtime".into()).into())
    }
}

#[cfg(not(target_family = "wasm"))]
mod task {
    use std::collections::HashMap;
    use std::pin::pin;
    use std::sync::Arc;
    use std::time::Duration;

    use futures::StreamExt;
    use tokio::sync::watch;
    use uuid::Uuid;

    use super::{Peer, Presence, Room, Wake};
    use crate::Lb;
    use crate::io::docs::LocalDocuments;
    use crate::io::server::Server;
    use crate::model::api::{
        DocLiveRequest, DocSignalRequest, GetUsernameRequest, LiveMessage, LivePeer,
    };
    use crate::model::crypto::AESKey;
    use crate::model::errors::LbResult;
    use crate::model::file_metadata::Owner;
    use crate::model::symkey;

    const RETRY: Duration = Duration::from_secs(2);
    const SIGNAL_SPACING: Duration = Duration::from_millis(40);

    impl<S: Server, D: LocalDocuments> Lb<S, D> {
        pub async fn open_presence(&self, id: Uuid, wake: Wake) -> LbResult<Presence> {
            let (id, key, _) = self.v3_doc(id).await?;
            let consent = self.get_account()?.is_dev();
            let device = Uuid::new_v4();
            let (room, watched) = watch::channel(Room::default());
            let (signals, signalled) = watch::channel(None);
            let signals = Arc::new(signals);
            let follow = Follow {
                lb: self.clone(),
                id,
                key,
                device,
                consent,
                room,
                signals: signals.clone(),
                names: HashMap::new(),
                wake,
            };
            let mut tasks = vec![tokio::spawn(follow.run()).abort_handle()];
            if consent {
                let send = send_signals(self.clone(), id, key, device, signalled);
                tasks.push(tokio::spawn(send).abort_handle());
            }
            Ok(Presence { room: watched, signals, tasks })
        }
    }

    struct Follow<S: Server, D: LocalDocuments> {
        lb: Lb<S, D>,
        id: Uuid,
        key: AESKey,
        device: Uuid,
        consent: bool,
        room: watch::Sender<Room>,
        signals: Arc<watch::Sender<Option<Vec<u8>>>>,
        names: HashMap<Owner, String>,
        wake: Wake,
    }

    impl<S: Server, D: LocalDocuments> Follow<S, D> {
        async fn run(mut self) {
            loop {
                let request =
                    DocLiveRequest { id: self.id, device: self.device, consent: self.consent };
                let lb = self.lb.clone();
                let messages = match lb.get_account() {
                    Ok(account) => lb.client.doc_live(account, request).await.ok(),
                    Err(_) => None,
                };
                if let Some(messages) = messages {
                    self.show(Room { connected: true, peers: vec![] });
                    self.signals.send_modify(|_| {});
                    let mut peers: Vec<LivePeer> = vec![];
                    let mut messages = pin!(messages);
                    while let Some(message) = messages.next().await {
                        match message {
                            LiveMessage::Peers(all) => peers = all,
                            LiveMessage::Signal(signalled) => {
                                for peer in &mut peers {
                                    if (peer.owner, peer.device)
                                        == (signalled.owner, signalled.device)
                                    {
                                        peer.signal = signalled.signal.clone();
                                    }
                                }
                            }
                        }
                        let peers = self.peers(&peers).await;
                        self.show(Room { connected: true, peers });
                    }
                }
                self.show(Room::default());
                tokio::time::sleep(RETRY).await;
            }
        }

        fn show(&self, room: Room) {
            self.room.send_replace(room);
            (self.wake)();
        }

        async fn peers(&mut self, peers: &[LivePeer]) -> Vec<Peer> {
            let mut shown = vec![];
            for peer in peers {
                if peer.device == self.device {
                    continue;
                }
                let name = self.name(peer.owner).await;
                let signal = peer.signal.as_ref();
                let signal = signal.and_then(|signal| symkey::decrypt(&self.key, signal).ok());
                shown.push(Peer { owner: peer.owner, device: peer.device, name, signal });
            }
            shown
        }

        async fn name(&mut self, owner: Owner) -> String {
            if let Some(name) = self.names.get(&owner) {
                return name.clone();
            }
            match self.username(owner).await {
                Some(name) => {
                    self.names.insert(owner, name.clone());
                    name
                }
                None => owner.0.serialize_compressed()[1..5]
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            }
        }

        async fn username(&self, owner: Owner) -> Option<String> {
            let account = self.lb.get_account().ok()?;
            if account.public_key() == owner.0 {
                return Some(account.username.clone());
            }
            {
                let tx = self.lb.ro_tx().await;
                if let Some(name) = tx.db().pub_key_lookup.get(&owner) {
                    return Some(name.clone());
                }
            }
            self.lb
                .client
                .get_username(account, GetUsernameRequest { key: owner.0 })
                .await
                .ok()
                .map(|response| response.username)
        }
    }

    async fn send_signals<S: Server, D: LocalDocuments>(
        lb: Lb<S, D>, id: Uuid, key: AESKey, device: Uuid,
        mut signals: watch::Receiver<Option<Vec<u8>>>,
    ) {
        while signals.changed().await.is_ok() {
            let Some(signal) = signals.borrow_and_update().clone() else { continue };
            let Ok(account) = lb.get_account() else { continue };
            let Ok(signal) = symkey::encrypt(&key, &signal) else { continue };
            let _ = lb
                .client
                .doc_signal(account, DocSignalRequest { id, device, signal })
                .await;
            tokio::time::sleep(SIGNAL_SPACING).await;
        }
    }
}
