use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use crate::model::file_metadata::Owner;
use crate::{Lb, LbResult};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Default)]
pub struct Presence {
    pub connected: bool,
    pub activity: Arc<HashMap<Uuid, Vec<Owner>>>,
    pub active_doc: Option<Uuid>,
    pub cursors: Arc<HashMap<Owner, Vec<u8>>>,
    pub names: Arc<HashMap<Owner, String>>,
}

#[derive(Default)]
pub(crate) struct Live {
    #[cfg(not(target_family = "wasm"))]
    started: std::sync::atomic::AtomicBool,
    #[cfg(not(target_family = "wasm"))]
    focus: tokio::sync::watch::Sender<Option<native::Focus>>,
    view: Mutex<Presence>,
    wake: Mutex<Option<Wake>>,
}

impl Live {
    pub(crate) fn cache_username(&self, owner: Owner, username: &str) {
        let mut view = self.view.lock().unwrap();
        if view.connected {
            Arc::make_mut(&mut view.names).insert(owner, username.to_owned());
        }
    }
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub fn presence(&self) -> Presence {
        self.live.view.lock().unwrap().clone()
    }

    pub fn on_presence(&self, wake: Wake) {
        *self.live.wake.lock().unwrap() = Some(wake);
    }

    pub(crate) fn start_live_if_enabled(&self) {
        if self.config.background_work {
            self.start_live();
        }
    }
}

#[cfg(target_family = "wasm")]
impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub fn start_live(&self) {}

    pub async fn set_active_document(&self, _: Option<Uuid>) -> LbResult<()> {
        Ok(())
    }

    pub fn publish_cursor(&self, _: Uuid, _: Vec<u8>) {}
}

#[cfg(not(target_family = "wasm"))]
mod native {
    use super::*;
    use crate::io::server::LiveConnection;
    use crate::model::api::{
        ClientMessage, DocumentActivity, LIVE_LEASE, LiveSignal, MAX_SIGNAL_BYTES, ServerMessage,
    };
    use crate::model::crypto::AESKey;
    use crate::model::symkey;
    use futures::future::{FusedFuture, FutureExt};
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering;
    use tokio::sync::watch;
    use tokio::time::{Duration, Instant, sleep, sleep_until, timeout, timeout_at};

    #[derive(Clone)]
    pub(super) struct Focus {
        id: Uuid,
        doc: Uuid,
        seen: Instant,
        key: AESKey,
        cursor: Option<Vec<u8>>,
    }

    const IDLE: Duration = Duration::from_secs(60);
    const CURSOR_SPACING: Duration = Duration::from_millis(40);
    const IO_TIMEOUT: Duration = Duration::from_secs(15);

    async fn focus_changed(
        focus: &mut watch::Receiver<Option<Focus>>, refresh: Option<Instant>,
    ) -> bool {
        match refresh {
            Some(when) => timeout_at(when, focus.changed()).await.is_ok(),
            None => focus.changed().await.is_ok(),
        }
    }

    impl<S: Server, D: LocalDocuments> Lb<S, D> {
        pub async fn set_active_document(&self, id: Option<Uuid>) -> LbResult<()> {
            let focus = match id {
                Some(id) => {
                    let (doc, key, _) = self.v3_doc(id).await?;
                    self.start_live();
                    Some(Focus { id, doc, key, cursor: None, seen: Instant::now() })
                }
                None => None,
            };
            self.live.focus.send_replace(focus);
            Ok(())
        }

        pub fn publish_cursor(&self, doc: Uuid, cursor: Vec<u8>) {
            self.live.focus.send_if_modified(|focus| {
                let Some(focus) = focus else { return false };
                if focus.id != doc || focus.cursor.as_ref() == Some(&cursor) {
                    return false;
                }
                focus.seen = Instant::now();
                focus.cursor = Some(cursor);
                true
            });
        }

        pub fn start_live(&self) {
            if self.config.read_only
                || self.get_account().is_err()
                || self.live.started.swap(true, Ordering::Relaxed)
            {
                return;
            }
            let lb = self.clone();
            tokio::spawn(async move {
                let mut failures = 0;
                loop {
                    let Ok(account) = lb.get_account() else { break };
                    if let Ok(Ok(mut socket)) = timeout(IO_TIMEOUT, lb.client.live(account)).await {
                        failures = 0;
                        lb.follow_live(&mut socket).await;
                        lb.live.update(|view| *view = Presence::default());
                    }
                    let delay = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..2.0);
                    sleep(Duration::from_secs_f64(delay * f64::from(1 << failures))).await;
                    failures = (failures + 1).min(6);
                }
            });
        }

        async fn follow_live(&self, socket: &mut impl LiveConnection) {
            let mut pending = BTreeMap::<Uuid, u64>::new();
            let mut pull = async {
                if let Err(err) = self.catch_up_docs().await {
                    debug!("live document catch-up failed: {err:?}");
                }
            }
            .boxed()
            .fuse();
            let mut focus = self.live.focus.subscribe();
            focus.mark_changed();
            let mut active = None;
            let mut refresh = None;
            let mut next_send = Instant::now();
            let mut send_cursor = false;
            loop {
                if pull.is_terminated() {
                    if let Some((doc, head)) = pending.pop_first() {
                        pull = self.pull_if_behind(doc, head).boxed().fuse();
                    }
                }
                let outgoing = tokio::select! {
                    _ = &mut pull => continue,
                    changed = focus_changed(&mut focus, refresh) => {
                        let current = focus.borrow_and_update().as_ref()
                            .filter(|f| f.seen.elapsed() < IDLE)
                            .map(|f| (f.doc, f.cursor.is_some(), f.seen));
                        let doc = current.map(|(doc, ..)| doc);
                        if changed || doc != active {
                            send_cursor = current.is_some_and(|(_, cursor, _)| cursor);
                        }
                        if doc != active {
                            active = doc;
                            self.live.update(|view| {
                                view.active_doc = doc;
                                view.cursors = Default::default();
                            });
                        } else if changed {
                            continue;
                        }
                        refresh = current.map(|(.., seen)| (seen + IDLE).min(Instant::now() + LIVE_LEASE / 2));
                        ClientMessage::SetActiveDocument(doc)
                    }
                    _ = sleep_until(next_send), if send_cursor => {
                        send_cursor = false;
                        let Some(focus) = focus.borrow().clone() else { continue };
                        if active != Some(focus.doc) { continue }
                        let Some(cursor) = focus.cursor else { continue };
                        let Ok(encrypted) = symkey::encrypt(&focus.key, &cursor) else { continue };
                        if encrypted.value.len() > MAX_SIGNAL_BYTES { continue }
                        next_send = Instant::now() + CURSOR_SPACING;
                        ClientMessage::Cursor { doc: focus.doc, encrypted }
                    }
                    message = socket.recv() => {
                        let Some(message) = message else { break };
                        match message {
                            ServerMessage::DocChanged { doc, head } => {
                                let entry = pending.entry(doc).or_default();
                                *entry = (*entry).max(head);
                            }
                            ServerMessage::ActivitySnapshot(docs) => self.apply_activity(docs, true).await,
                            ServerMessage::Activity(doc) => self.apply_activity(vec![doc], false).await,
                            ServerMessage::Cursor { doc, owner, encrypted } => {
                                if active == Some(doc) {
                                    self.live.apply_cursor(doc, owner, encrypted);
                                }
                            }
                            ServerMessage::Revoked { doc } => {
                                pending.remove(&doc);
                                self.live.revoke(doc);
                            }
                        }
                        continue;
                    }
                };
                if !matches!(timeout(IO_TIMEOUT, socket.send(outgoing)).await, Ok(Ok(()))) {
                    break;
                }
            }
        }

        async fn apply_activity(&self, docs: Vec<DocumentActivity>, snapshot: bool) {
            let names: HashMap<_, _> = {
                let tx = self.ro_tx().await;
                let names = &tx.db().pub_key_lookup;
                docs.iter()
                    .flat_map(|d| &d.accounts)
                    .filter_map(|owner| names.get(owner).map(|name| (*owner, name.clone())))
                    .collect()
            };
            self.live.update(|view| {
                if snapshot {
                    view.connected = true;
                    view.activity = Default::default();
                }
                Arc::make_mut(&mut view.names).extend(names);
                let activity = Arc::make_mut(&mut view.activity);
                for DocumentActivity { doc, accounts } in docs {
                    if view.active_doc == Some(doc) {
                        Arc::make_mut(&mut view.cursors)
                            .retain(|owner, _| accounts.contains(owner));
                    }
                    if accounts.is_empty() {
                        activity.remove(&doc);
                    } else {
                        activity.insert(doc, accounts);
                    }
                }
            });
        }
    }

    impl Live {
        pub(crate) fn touch(&self) {
            self.focus.send_if_modified(|focus| {
                let Some(focus) = focus else { return false };
                let idle = focus.seen.elapsed() >= IDLE;
                focus.seen = Instant::now();
                idle
            });
        }

        fn apply_cursor(&self, doc: Uuid, owner: Owner, encrypted: Option<LiveSignal>) {
            let key = self
                .focus
                .borrow()
                .as_ref()
                .filter(|f| f.doc == doc)
                .map(|f| f.key);
            let Some(key) = key else { return };
            let cursor = encrypted.and_then(|c| symkey::decrypt(&key, &c).ok());
            self.update(|view| {
                let cursors = Arc::make_mut(&mut view.cursors);
                if let Some(cursor) = cursor {
                    cursors.insert(owner, cursor);
                } else {
                    cursors.remove(&owner);
                }
            });
        }

        fn revoke(&self, doc: Uuid) {
            self.focus.send_if_modified(|focus| {
                if focus.as_ref().is_some_and(|f| f.doc == doc) {
                    *focus = None;
                    return true;
                }
                false
            });
            self.update(|view| {
                Arc::make_mut(&mut view.activity).remove(&doc);
                if view.active_doc == Some(doc) {
                    view.active_doc = None;
                    view.cursors = Default::default();
                }
            });
        }

        fn update(&self, update: impl FnOnce(&mut Presence)) {
            update(&mut self.view.lock().unwrap());
            let wake = self.wake.lock().unwrap().clone();
            if let Some(wake) = wake {
                wake();
            }
        }
    }
}
