use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use uuid::Uuid;

use crate::io::documents::diff::DiffOp;
use crate::model::api::LiveMessage;
use crate::model::crypto::DecryptedDocument;
use crate::model::file_metadata::{DocumentHmac, Owner};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub owner: Owner,
    pub device: Uuid,
    pub name: String,
    pub signal: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveStatus {
    pub connected: bool,
    pub synced: bool,
}

#[derive(Debug)]
pub enum LiveEvent {
    Committed(DocumentHmac),
    Rejected,
    Changed(Option<DocumentHmac>, DecryptedDocument),
    Peers,
    Status,
}

pub struct LiveDoc {
    id: Uuid,
    device: Uuid,
    version: Option<DocumentHmac>,
    committing: bool,
    peers: Vec<Peer>,
    status: LiveStatus,
    commands: UnboundedSender<Command>,
    updates: UnboundedReceiver<Update>,
    signals: Arc<watch::Sender<Option<Vec<u8>>>>,
    #[cfg(not(target_family = "wasm"))]
    tasks: Vec<tokio::task::AbortHandle>,
}

enum Edit {
    Ops(Vec<DiffOp>),
    Content(DecryptedDocument),
}

enum Command {
    Commit { base: Option<DocumentHmac>, edit: Edit },
    Server(LiveMessage),
    Connected(bool),
    Synced(bool),
}

enum Update {
    Committed(DocumentHmac),
    Rejected,
    Changed { version: Option<DocumentHmac>, content: DecryptedDocument },
    Peers(Vec<Peer>),
    Status(LiveStatus),
}

impl LiveDoc {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn device(&self) -> Uuid {
        self.device
    }

    pub fn version(&self) -> Option<DocumentHmac> {
        self.version
    }

    pub fn committing(&self) -> bool {
        self.committing
    }

    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    pub fn status(&self) -> LiveStatus {
        self.status
    }

    pub fn commit(&mut self, ops: Vec<DiffOp>) {
        self.send(Edit::Ops(ops));
    }

    pub fn commit_bytes(&mut self, content: DecryptedDocument) {
        self.send(Edit::Content(content));
    }

    pub fn signal(&self, signal: Vec<u8>) {
        self.signals.send_replace(Some(signal));
    }

    pub fn poll(&mut self) -> Vec<LiveEvent> {
        let mut events = vec![];
        while let Ok(update) = self.updates.try_recv() {
            events.push(match update {
                Update::Committed(hmac) => {
                    self.version = Some(hmac);
                    self.committing = false;
                    LiveEvent::Committed(hmac)
                }
                Update::Rejected => {
                    self.committing = false;
                    LiveEvent::Rejected
                }
                Update::Changed { version, content } => {
                    self.version = version;
                    LiveEvent::Changed(version, content)
                }
                Update::Peers(peers) => {
                    self.peers = peers;
                    LiveEvent::Peers
                }
                Update::Status(status) => {
                    self.status = status;
                    LiveEvent::Status
                }
            });
        }
        events
    }

    fn send(&mut self, edit: Edit) {
        self.committing = self
            .commands
            .send(Command::Commit { base: self.version, edit })
            .is_ok();
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for LiveDoc {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[cfg(target_family = "wasm")]
impl<S: crate::io::server::Server, D: crate::io::docs::LocalDocuments> crate::Lb<S, D> {
    pub async fn open_live_doc(&self, _: Uuid, _: Wake) -> crate::LbResult<LiveDoc> {
        Err(crate::LbErrKind::Unexpected("live documents need a native runtime".into()).into())
    }
}

#[cfg(not(target_family = "wasm"))]
mod task {
    use std::collections::HashMap;
    use std::pin::pin;
    use std::sync::Arc;
    use std::time::Duration;

    use futures::StreamExt;
    use tokio::sync::broadcast::error::RecvError;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use tokio::sync::{Notify, watch};
    use uuid::Uuid;

    use super::{Command, Edit, LiveDoc, LiveStatus, Peer, Update, Wake};
    use crate::Lb;
    use crate::io::docs::LocalDocuments;
    use crate::io::documents::diff::DiffOp;
    use crate::io::documents::doc_log::DocLog;
    use crate::io::documents::gap::Gap;
    use crate::io::server::Server;
    use crate::model::api::{
        DocLiveRequest, DocSignalRequest, GetUsernameRequest, LiveMessage, LivePeer,
    };
    use crate::model::crypto::{AESKey, DecryptedDocument};
    use crate::model::doc_entry::{after, head};
    use crate::model::errors::{LbErrKind, LbResult};
    use crate::model::file_metadata::{DocumentHmac, Owner};
    use crate::model::symkey;
    use crate::service::events::{Actor, Event};

    const RETRY: Duration = Duration::from_secs(2);
    const SIGNAL_SPACING: Duration = Duration::from_millis(40);

    struct Task<S: Server, D: LocalDocuments> {
        lb: Lb<S, D>,
        id: Uuid,
        key: AESKey,
        device: Uuid,
        content: DecryptedDocument,
        version: Option<DocumentHmac>,
        status: LiveStatus,
        peers: Vec<LivePeer>,
        names: HashMap<Owner, String>,
        updates: UnboundedSender<Update>,
        sync: Arc<Notify>,
        wake: Wake,
    }

    impl<S: Server, D: LocalDocuments> Lb<S, D> {
        pub async fn open_live_doc(&self, id: Uuid, wake: Wake) -> LbResult<LiveDoc> {
            let (id, key, _) = self.v3_doc(id).await?;

            let device = Uuid::new_v4();
            let (commands, received) = unbounded_channel();
            let (updates, updated) = unbounded_channel();
            let (signals, signalled) = watch::channel(None);
            let signals = Arc::new(signals);
            let sync = Arc::new(Notify::new());

            let task = Task {
                lb: self.clone(),
                id,
                key,
                device,
                content: vec![],
                version: None,
                status: LiveStatus::default(),
                peers: vec![],
                names: HashMap::new(),
                updates,
                sync: sync.clone(),
                wake,
            };
            tokio::spawn(keep_synced(self.clone(), id, sync.clone(), commands.clone()));
            let tasks = vec![
                tokio::spawn(task.run(received)).abort_handle(),
                tokio::spawn(follow(
                    self.clone(),
                    DocLiveRequest { id, device },
                    sync,
                    commands.clone(),
                    signals.clone(),
                ))
                .abort_handle(),
                tokio::spawn(send_signals(self.clone(), id, key, device, signalled)).abort_handle(),
            ];

            Ok(LiveDoc {
                id,
                device,
                version: None,
                committing: false,
                peers: vec![],
                status: LiveStatus::default(),
                commands,
                updates: updated,
                signals,
                tasks,
            })
        }
    }

    impl<S: Server, D: LocalDocuments> Task<S, D> {
        async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
            let mut events = self.lb.subscribe();
            self.read(true);
            loop {
                tokio::select! {
                    command = commands.recv() => match command {
                        Some(command) => self.handle(command).await,
                        None => return,
                    },
                    event = events.recv() => match event {
                        Ok(Event::DocumentWritten(id, actor, _))
                            if id == self.id && actor != Actor::User(Some(self.device)) =>
                        {
                            self.refresh();
                            if actor != Actor::Sync {
                                self.sync.notify_one();
                            }
                        }
                        Ok(Event::IpcChangesApplied(_)) | Err(RecvError::Lagged(_)) => self.refresh(),
                        Err(RecvError::Closed) => return,
                        Ok(_) => {}
                    },
                }
            }
        }

        async fn handle(&mut self, command: Command) {
            match command {
                Command::Commit { base, edit } => self.commit(base, edit),
                Command::Server(LiveMessage::Head(head)) => {
                    if self.lb.base_head(self.id).is_ok_and(|base| base < head) {
                        self.sync.notify_one();
                    }
                }
                Command::Server(LiveMessage::Peers(peers)) => {
                    self.peers = peers;
                    self.send_peers().await;
                }
                Command::Server(LiveMessage::Signal(signalled)) => {
                    for peer in &mut self.peers {
                        if peer.device == signalled.device && peer.owner == signalled.owner {
                            peer.signal = signalled.signal.clone();
                        }
                    }
                    self.send_peers().await;
                }
                Command::Connected(connected) => {
                    self.status.connected = connected;
                    self.send(Update::Status(self.status));
                    if !connected && !self.peers.is_empty() {
                        self.peers.clear();
                        self.send(Update::Peers(vec![]));
                    }
                }
                Command::Synced(synced) => {
                    let pushed = |doc: DocLog| after(&doc.local, head(&doc.base)).is_empty();
                    self.status.synced =
                        synced && self.lb.open_doc(self.id, false).is_ok_and(pushed);
                    self.send(Update::Status(self.status));
                }
            }
        }

        fn commit(&mut self, base: Option<DocumentHmac>, edit: Edit) {
            if base != self.version {
                self.send(Update::Rejected);
                return;
            }
            let written = self.edited(edit).and_then(|(ops, content)| {
                if let (true, Some(version)) = (content == self.content, self.version) {
                    return Ok(version);
                }
                let (lb, origin) = (&self.lb, Some(self.device));
                let hmac =
                    lb.write_ops_v3(self.id, &self.key, self.version, &ops, &content, origin)?;
                self.content = content;
                self.version = Some(hmac);
                self.status.synced = false;
                self.sync.notify_one();
                Ok(hmac)
            });
            match written {
                Ok(hmac) => {
                    self.send(Update::Committed(hmac));
                    self.send(Update::Status(self.status));
                }
                Err(err) => {
                    if err.kind != LbErrKind::ReReadRequired {
                        error!("live doc {} could not commit: {err:?}", self.id);
                    }
                    self.refresh();
                    self.send(Update::Rejected);
                }
            }
        }

        fn edited(&self, edit: Edit) -> LbResult<(Vec<DiffOp>, DecryptedDocument)> {
            Ok(match edit {
                Edit::Ops(ops) => {
                    let mut gap = Gap::new(self.content.clone());
                    gap.apply(&ops)?;
                    (ops, gap.finish())
                }
                Edit::Content(content) => (DiffOp::diff(&self.content, &content), content),
            })
        }

        fn refresh(&mut self) {
            self.read(false);
        }

        fn read(&mut self, first: bool) {
            match self.lb.read_v3(self.id, &self.key) {
                Ok((version, content)) if first || version != self.version => {
                    self.version = version;
                    self.content = content.clone();
                    self.send(Update::Changed { version, content });
                }
                Ok(_) => {}
                Err(err) => error!("live doc {} could not be read: {err:?}", self.id),
            }
        }

        async fn send_peers(&mut self) {
            let mut peers = vec![];
            for peer in self.peers.clone() {
                if peer.device == self.device {
                    continue;
                }
                peers.push(Peer {
                    owner: peer.owner,
                    device: peer.device,
                    name: self.name(peer.owner).await,
                    signal: peer
                        .signal
                        .and_then(|signal| symkey::decrypt(&self.key, &signal).ok()),
                });
            }
            self.send(Update::Peers(peers));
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

        fn send(&self, update: Update) {
            if self.updates.send(update).is_ok() {
                (self.wake)();
            }
        }
    }

    async fn keep_synced<S: Server, D: LocalDocuments>(
        lb: Lb<S, D>, id: Uuid, sync: Arc<Notify>, commands: UnboundedSender<Command>,
    ) {
        loop {
            let closed = tokio::select! {
                _ = sync.notified() => false,
                _ = commands.closed() => true,
            };
            let synced = match lb.sync_doc_v3(id).await {
                Ok(()) => true,
                Err(err) => {
                    debug!("live doc {id} could not sync: {err:?}");
                    false
                }
            };
            if closed || commands.send(Command::Synced(synced)).is_err() {
                return;
            }
            if !synced {
                tokio::time::sleep(RETRY).await;
                sync.notify_one();
            }
        }
    }

    async fn follow<S: Server, D: LocalDocuments>(
        lb: Lb<S, D>, request: DocLiveRequest, sync: Arc<Notify>,
        commands: UnboundedSender<Command>, signals: Arc<watch::Sender<Option<Vec<u8>>>>,
    ) {
        loop {
            if let Ok(account) = lb.get_account() {
                if let Ok(messages) = lb.client.doc_live(account, request.clone()).await {
                    if commands.send(Command::Connected(true)).is_err() {
                        return;
                    }
                    sync.notify_one();
                    signals.send_modify(|_| {});
                    let mut messages = pin!(messages);
                    while let Some(message) = messages.next().await {
                        if commands.send(Command::Server(message)).is_err() {
                            return;
                        }
                    }
                }
            }
            if commands.send(Command::Connected(false)).is_err() {
                return;
            }
            tokio::time::sleep(RETRY).await;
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
