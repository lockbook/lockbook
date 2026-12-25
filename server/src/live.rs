use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use lb_rs::io::server::{ApiResult, LiveConnection};
use lb_rs::model::api::*;
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::tree_like::TreeLike;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::time::{Instant, interval, timeout, timeout_at};
use uuid::Uuid;
use warp::ws::{Message, WebSocket};

use crate::billing::app_store_client::AppStoreClient;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::doc_log_service::DocResult;
use crate::document_service::DocumentService;
use crate::schema::{ServerDb, ServerV6};
use crate::{ServerError, ServerState};

const HEARTBEAT: Duration = Duration::from_secs(15);
const MAX_PENDING: usize = 1024;

type SessionId = Uuid;

#[derive(Default)]
pub struct LiveState {
    sessions: HashMap<SessionId, LiveSession>,
    documents: HashMap<Uuid, ActiveDocument>,
}

struct ActiveDocument {
    /// set of owners who may access this document
    readers: HashSet<Owner>,

    /// websockets that are watching this session
    members: HashMap<SessionId, Owner>,
    cursors: HashMap<Owner, PublishedCursor>,
}

struct PublishedCursor {
    publisher: SessionId,
    encrypted: LiveSignal,
}

struct LiveSession {
    owner: Owner,
    active_doc: Option<Uuid>,
    wake: Arc<Notify>,
    pending: Pending,
}

#[derive(Default)]
struct Pending {
    snapshot: bool,
    revoked: BTreeSet<Uuid>,
    changes: BTreeMap<Uuid, u64>,
    activity: BTreeSet<Uuid>,
    cursors: HashSet<Owner>,
}

pub(crate) struct Connection {
    id: SessionId,
    index: Arc<AsyncMutex<ServerDb>>,
    lease: Option<Instant>,
    live: Arc<Mutex<LiveState>>,
    wake: Arc<Notify>,
}

impl<S: StripeClient, A: AppStoreClient, G: GooglePlayClient, D: DocumentService>
    ServerState<S, A, G, D>
{
    pub(crate) async fn open_live(&self, owner: Owner) -> DocResult<Connection> {
        let index = self.index_db.lock().await;
        let db = &index.schema;
        if db.accounts.get(&owner).is_none()
            || db.owned_files.get(&owner).is_none()
            || (self.config.features.v3_admins_only
                && !Self::is_admin(db, &owner.0, &self.config.admin.admins)?)
        {
            return Err(ServerError::ClientError(DocLogError::NotPermissioned));
        }

        let id = Uuid::new_v4();
        let wake = Arc::new(Notify::new());
        let session = LiveSession {
            owner,
            active_doc: None,
            wake: wake.clone(),
            pending: Pending { snapshot: true, ..Default::default() },
        };
        self.live.lock().unwrap().sessions.insert(id, session);
        Ok(Connection {
            id,
            lease: None,
            index: self.index_db.clone(),
            live: self.live.clone(),
            wake,
        })
    }
}

pub(crate) fn readers(db: &ServerV6, doc: Uuid) -> HashSet<Owner> {
    let mut readers = HashSet::new();
    let Some(file) = db.metas.get(&doc) else { return readers };
    if !file.file.timestamped_value.value.is_v3_document()
        || crate::file_service::deleted(&db.metas, file)
    {
        return readers;
    }
    let tree = db.metas.as_lazy();
    let Ok(sources) = tree.access_sources(&doc) else { return readers };
    if db
        .owned_files
        .get(&file.owner())
        .is_some_and(|ids| ids.contains(&doc))
    {
        readers.insert(file.owner());
    }
    for source in sources {
        let Some(meta) = db.metas.get(&source) else { continue };
        for key in meta.user_access_keys().iter().filter(|key| !key.deleted) {
            let owner = Owner(key.encrypted_for);
            if db.owned_files.get(&owner).is_some()
                && db
                    .shared_files
                    .get(&owner)
                    .is_some_and(|ids| ids.contains(&source))
            {
                readers.insert(owner);
            }
        }
    }
    readers
}

impl LiveState {
    pub(crate) fn changed(&mut self, readers: &HashSet<Owner>, doc: Uuid, head: u64) {
        for session in self
            .sessions
            .values_mut()
            .filter(|s| readers.contains(&s.owner))
        {
            let pending = session.pending.changes.entry(doc).or_default();
            *pending = (*pending).max(head);
            session.wake.notify_one();
        }
    }

    fn try_set_active(
        &mut self, id: SessionId, next: Option<Uuid>, index: Option<&ServerV6>,
    ) -> Option<bool> {
        let Some(session) = self.sessions.get(&id) else { return Some(false) };
        if session.active_doc == next {
            return Some(true);
        }
        let owner = session.owner;
        let Some(doc) = next else {
            self.leave(id);
            return Some(true);
        };
        match self.documents.entry(doc) {
            Entry::Occupied(entry) => {
                if !entry.get().readers.contains(&owner) {
                    return Some(false);
                }
            }
            Entry::Vacant(entry) => {
                let readers = readers(index?, doc);
                if !readers.contains(&owner) {
                    return Some(false);
                }
                entry.insert(ActiveDocument {
                    readers,
                    members: HashMap::new(),
                    cursors: HashMap::new(),
                });
            }
        }
        self.leave(id);
        let active = self.documents.get_mut(&doc).unwrap();
        let new_account = !active.members.values().any(|&member| member == owner);
        active.members.insert(id, owner);
        let session = self.sessions.get_mut(&id).unwrap();
        session.active_doc = Some(doc);
        for &owner in active.cursors.keys() {
            session.queue_cursor(owner);
        }
        if new_account {
            self.publish_activity(doc);
        }
        Some(true)
    }

    fn leave(&mut self, id: SessionId) {
        let Some(session) = self.sessions.get_mut(&id) else { return };
        let Some(doc) = session.active_doc.take() else { return };
        session.pending.cursors.clear();
        let owner = session.owner;
        let active = self.documents.get_mut(&doc).unwrap();
        active.members.remove(&id);
        if active
            .cursors
            .get(&owner)
            .is_some_and(|cursor| cursor.publisher == id)
        {
            active.cursors.remove(&owner);
            for other in active.members.keys() {
                self.sessions.get_mut(other).unwrap().queue_cursor(owner);
            }
        }
        let empty = active.members.is_empty();
        if !active.members.values().any(|&member| member == owner) {
            self.publish_activity(doc);
        }
        if empty {
            self.documents.remove(&doc);
        }
    }

    fn publish_activity(&mut self, doc: Uuid) {
        let readers = &self.documents[&doc].readers;
        for session in self
            .sessions
            .values_mut()
            .filter(|s| readers.contains(&s.owner))
        {
            if session.pending.activity.insert(doc) {
                session.wake.notify_one();
            }
        }
    }

    fn cursor(&mut self, id: SessionId, doc: Uuid, encrypted: LiveSignal) {
        let Some(session) = self.sessions.get_mut(&id) else { return };
        if session.active_doc != Some(doc) || !valid_live_signal(&encrypted) {
            return;
        }
        let owner = session.owner;
        session.pending.cursors.remove(&owner);
        let active = self.documents.get_mut(&doc).unwrap();
        active
            .cursors
            .insert(owner, PublishedCursor { publisher: id, encrypted });
        for other in active.members.keys().filter(|&&other| other != id) {
            self.sessions.get_mut(other).unwrap().queue_cursor(owner);
        }
    }

    pub(crate) fn revalidate(&mut self, db: &ServerV6) {
        let mut docs: HashSet<_> = self.documents.keys().copied().collect();
        for session in self.sessions.values() {
            docs.extend(session.pending.changes.keys());
            docs.extend(&session.pending.activity);
        }
        for doc in docs {
            let allowed = readers(db, doc);
            let mut removed = Vec::new();
            let active = self.documents.get(&doc);
            for (&id, session) in &mut self.sessions {
                let was_visible = active.is_some_and(|d| d.readers.contains(&session.owner));
                if allowed.contains(&session.owner) {
                    if active.is_some() && !was_visible {
                        session.pending.activity.insert(doc);
                        session.wake.notify_one();
                    }
                    continue;
                }
                session.pending.changes.remove(&doc);
                let queued = session.pending.activity.remove(&doc);
                if session.active_doc == Some(doc) {
                    removed.push(id);
                }
                if was_visible || queued {
                    session.pending.revoked.insert(doc);
                    session.wake.notify_one();
                }
            }
            if let Some(active) = self.documents.get_mut(&doc) {
                active.readers = allowed;
            }
            for id in removed {
                self.leave(id);
            }
        }
    }

    fn take_pending_message(&mut self, id: SessionId) -> Option<ServerMessage> {
        let session = self.sessions.get_mut(&id)?;
        let pending = &mut session.pending;
        if std::mem::take(&mut pending.snapshot) {
            pending.activity.clear();
            let docs = self
                .documents
                .iter()
                .filter(|(_, d)| d.readers.contains(&session.owner))
                .map(|(&doc, d)| d.activity(doc))
                .collect();
            return Some(ServerMessage::ActivitySnapshot(docs));
        }
        if let Some(doc) = pending.revoked.pop_first() {
            return Some(ServerMessage::Revoked { doc });
        }
        if let Some((doc, head)) = pending.changes.pop_first() {
            return Some(ServerMessage::DocChanged { doc, head });
        }
        if let Some(doc) = pending.activity.pop_first() {
            let activity = match self.documents.get(&doc) {
                Some(active) => active.activity(doc),
                None => DocumentActivity { doc, accounts: Vec::new() },
            };
            return Some(ServerMessage::Activity(activity));
        }
        let doc = session.active_doc?;
        let owner = pending.cursors.iter().next().copied()?;
        pending.cursors.remove(&owner);
        let encrypted = self
            .documents
            .get(&doc)?
            .cursors
            .get(&owner)
            .map(|c| c.encrypted.clone());
        Some(ServerMessage::Cursor { doc, owner, encrypted })
    }
}

impl ActiveDocument {
    fn activity(&self, doc: Uuid) -> DocumentActivity {
        let accounts: HashSet<_> = self.members.values().copied().collect();
        DocumentActivity { doc, accounts: accounts.into_iter().collect() }
    }
}

impl LiveSession {
    fn queue_cursor(&mut self, owner: Owner) {
        if self.pending.cursors.insert(owner) {
            self.wake.notify_one();
        }
    }
}

impl LiveConnection for Connection {
    async fn send(&mut self, message: ClientMessage) -> ApiResult<LiveRequest> {
        self.handle_client_message(message).await
    }

    async fn recv(&mut self) -> Option<ServerMessage> {
        self.next_outbound().await
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut live = self.live.lock().unwrap();
        live.leave(self.id);
        live.sessions.remove(&self.id);
    }
}

impl Connection {
    async fn handle_client_message(&mut self, message: ClientMessage) -> ApiResult<LiveRequest> {
        match message {
            ClientMessage::SetActiveDocument(next) => {
                let cached = self
                    .live
                    .lock()
                    .unwrap()
                    .try_set_active(self.id, next, None);
                let accepted = match cached {
                    Some(accepted) => accepted,
                    None => {
                        let index = self.index.lock().await;
                        self.live
                            .lock()
                            .unwrap()
                            .try_set_active(self.id, next, Some(&index.schema))
                            .expect("the index is available")
                    }
                };
                if accepted {
                    self.lease = next.map(|_| Instant::now() + LIVE_LEASE);
                }
            }
            ClientMessage::Cursor { doc, encrypted } => {
                if self.lease.is_some_and(|until| Instant::now() < until) {
                    self.live.lock().unwrap().cursor(self.id, doc, encrypted);
                }
            }
        }
        Ok(())
    }

    async fn next_outbound(&mut self) -> Option<ServerMessage> {
        loop {
            if self.lease.is_some_and(|until| Instant::now() >= until) {
                self.handle_client_message(ClientMessage::SetActiveDocument(None))
                    .await
                    .ok()?;
            }
            {
                let mut live = self.live.lock().unwrap();
                let pending = &live.sessions.get(&self.id)?.pending;
                if pending.changes.len() + pending.activity.len() + pending.revoked.len()
                    > MAX_PENDING
                {
                    return None;
                }
                if let Some(message) = live.take_pending_message(self.id) {
                    return Some(message);
                }
            }
            if let Some(until) = self.lease {
                let _ = timeout_at(until, self.wake.notified()).await;
            } else {
                self.wake.notified().await;
            }
        }
    }

    pub(crate) async fn serve(mut self, mut socket: WebSocket) {
        let mut heartbeat = interval(HEARTBEAT);
        let mut last_read = Instant::now();
        loop {
            let outgoing = tokio::select! {
                frame = socket.next() => {
                    let Some(Ok(frame)) = frame else { break };
                    last_read = Instant::now();
                    if frame.is_ping() || frame.is_pong() {
                        continue;
                    }
                    if !frame.is_binary() { break }
                    let Ok(message) = bincode::deserialize(frame.as_bytes()) else { break };
                    if self.handle_client_message(message).await.is_err() { break }
                    continue;
                }
                message = self.next_outbound() => {
                    let Some(message) = message else { break };
                    let Ok(bytes) = bincode::serialize(&message) else { break };
                    Message::binary(bytes)
                }
                _ = heartbeat.tick() => {
                    if last_read.elapsed() >= 3 * HEARTBEAT { break }
                    Message::ping(Vec::new())
                }
            };
            if !matches!(timeout(HEARTBEAT, socket.send(outgoing)).await, Ok(Ok(()))) {
                break;
            }
        }
        if self.lease.is_some() {
            let _ = self
                .handle_client_message(ClientMessage::SetActiveDocument(None))
                .await;
        }
    }
}
