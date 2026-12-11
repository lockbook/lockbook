use async_trait::async_trait;
use futures::{Stream, StreamExt};
use lb_rs::model::api::{
    ErrorWrapper, PeerPresence, PresenceError, PresenceEvent, PresenceEventsRequest,
    PresenceHeartbeatRequest, PresenceHeartbeatResponse, Request, RequestWrapper,
};
use lb_rs::model::clock::{Timestamp, get_time};
use lb_rs::model::errors::{LbErrKind, SignError};
use lb_rs::model::pubkey::{self, PublicKey};
use lb_rs::model::wire::{WIRE_FORMAT_HEADER, WireFormat};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tracing::warn;
use warp::Filter;
use warp::http::StatusCode;
use warp::hyper::body::Bytes;

use crate::router_service::{build_response, method};

const QUEUED_EVENTS: usize = 256;

/// Default presence entry TTL before a silent peer is swept as offline.
pub const DEFAULT_PRESENCE_TTL_MS: i64 = 20_000;

/// Interval at which [`PresenceHub::spawn_sweeper`] checks for expired peers.
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);

struct Subscriber {
    username: String,
    tx: Sender<PresenceEvent>,
}

#[derive(Default)]
struct PresenceInner {
    /// Strictly at most one active presence entry per collaborator (`username`).
    active: HashMap<String, PeerPresence>,
    subscribers: HashMap<u64, Subscriber>,
    next_sub_id: u64,
}

impl PresenceInner {
    fn broadcast(&mut self, event: &PresenceEvent) {
        self.subscribers
            .retain(|_, sub| sub.tx.try_send(event.clone()).is_ok());
    }

    fn non_expired_snapshot(&self, now_ms: i64, ttl_ms: i64) -> Vec<PeerPresence> {
        let mut list: Vec<PeerPresence> = self
            .active
            .values()
            .filter(|p| now_ms.saturating_sub(p.updated_at_ms) < ttl_ms)
            .cloned()
            .collect();
        list.sort_by(|a, b| a.username.cmp(&b.username));
        list
    }
}

/// Real-time presence coordinator enforcing one active location per collaborator.
#[derive(Clone, Default)]
pub struct PresenceHub {
    inner: Arc<Mutex<PresenceInner>>,
}

impl PresenceHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently tracked live peers.
    pub fn active_count(&self) -> usize {
        self.inner.lock().unwrap().active.len()
    }

    /// Snapshot of all non-expired active peers sorted deterministically by username.
    pub fn snapshot(&self, now_ms: i64, ttl_ms: i64) -> Vec<PeerPresence> {
        self.inner.lock().unwrap().non_expired_snapshot(now_ms, ttl_ms)
    }

    /// Update or clear (`file_id: None`) the single active presence entry for `username`.
    pub fn heartbeat(&self, username: String, req: PresenceHeartbeatRequest, now_ms: i64) {
        let mut inner = self.inner.lock().unwrap();
        match req.file_id {
            Some(file_id) => {
                let entry = PeerPresence {
                    username: username.clone(),
                    file_id,
                    activity: req.activity,
                    cursor_offset: req.cursor_offset,
                    selection_end: req.selection_end,
                    updated_at_ms: now_ms,
                };
                inner.active.insert(username, entry.clone());
                inner.broadcast(&PresenceEvent::Updated(entry));
            }
            None => {
                if inner.active.remove(&username).is_some() {
                    inner.broadcast(&PresenceEvent::Removed { username });
                }
            }
        }
    }

    /// Subscribe to live presence updates.
    ///
    /// Immediately delivers a [`PresenceEvent::Snapshot`] of non-expired peers.
    /// When the returned stream is dropped and `username` has no remaining open
    /// streams, their active presence entry is cleared and `Removed` is broadcast.
    pub fn subscribe(
        &self, username: String, now_ms: i64, ttl_ms: i64,
    ) -> PresenceStream {
        let (tx, rx) = channel(QUEUED_EVENTS);
        let sub_id = {
            let mut inner = self.inner.lock().unwrap();
            let snapshot = inner.non_expired_snapshot(now_ms, ttl_ms);
            let _ = tx.try_send(PresenceEvent::Snapshot(snapshot));
            inner.subscribers.retain(|_, sub| !sub.tx.is_closed());
            let id = inner.next_sub_id;
            inner.next_sub_id = inner.next_sub_id.wrapping_add(1);
            inner
                .subscribers
                .insert(id, Subscriber { username: username.clone(), tx });
            id
        };
        PresenceStream { sub_id, username, rx, hub: self.clone() }
    }

    /// Remove peers whose `updated_at_ms` is older than `ttl_ms` and broadcast `Removed`.
    pub fn sweep_expired(&self, now_ms: i64, ttl_ms: i64) -> Vec<String> {
        let mut inner = self.inner.lock().unwrap();
        inner.subscribers.retain(|_, sub| !sub.tx.is_closed());
        let expired: Vec<String> = inner
            .active
            .iter()
            .filter(|(_, p)| now_ms.saturating_sub(p.updated_at_ms) >= ttl_ms)
            .map(|(u, _)| u.clone())
            .collect();
        for username in &expired {
            inner.active.remove(username);
            inner.broadcast(&PresenceEvent::Removed { username: username.clone() });
        }
        expired
    }

    /// Spawn a lightweight background task that periodically sweeps expired peers.
    pub fn spawn_sweeper(&self, ttl_ms: i64) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP_INTERVAL);
            loop {
                interval.tick().await;
                hub.sweep_expired(get_time().0, ttl_ms);
            }
        })
    }

    fn disconnect(&self, sub_id: u64, username: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.subscribers.remove(&sub_id);
        let still_connected = inner
            .subscribers
            .values()
            .any(|sub| sub.username == username && !sub.tx.is_closed());
        if !still_connected && inner.active.remove(username).is_some() {
            inner.broadcast(&PresenceEvent::Removed { username: username.to_string() });
        }
    }
}

pub struct PresenceStream {
    sub_id: u64,
    username: String,
    rx: Receiver<PresenceEvent>,
    hub: PresenceHub,
}

impl Stream for PresenceStream {
    type Item = PresenceEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for PresenceStream {
    fn drop(&mut self) {
        self.hub.disconnect(self.sub_id, &self.username);
    }
}

/// Resolves a verified Lockbook [`PublicKey`] to its canonical username.
#[async_trait]
pub trait UsernameResolver: Send + Sync + 'static {
    async fn resolve_username(&self, public_key: PublicKey) -> Result<String, PresenceError>;
}

/// Deserialize a Lockbook [`RequestWrapper`] and verify its ECDSA signature and clock skew.
pub fn verify_signed_request<Req>(
    body: &[u8], wire_format: WireFormat, max_auth_delay_ms: u64, request_time: Timestamp,
) -> Result<RequestWrapper<Req>, ErrorWrapper<Req::Error>>
where
    Req: Request + DeserializeOwned + Serialize,
{
    let request: RequestWrapper<Req> = wire_format.deserialize(body).map_err(|err| {
        warn!("presence request parse failure ({wire_format:?}): {err}");
        ErrorWrapper::BadRequest
    })?;

    pubkey::verify(
        &request.signed_request.public_key,
        &request.signed_request,
        max_auth_delay_ms,
        max_auth_delay_ms,
        request_time.0,
    )
    .map_err(|err| match err.kind {
        LbErrKind::Sign(SignError::SignatureExpired(_))
        | LbErrKind::Sign(SignError::SignatureInTheFuture(_)) => ErrorWrapper::ExpiredAuth,
        _ => ErrorWrapper::InvalidAuth,
    })?;

    Ok(request)
}

fn wire_reply<T: Serialize, E: Serialize>(
    wire_format: WireFormat, result: &Result<T, ErrorWrapper<E>>, status: StatusCode,
) -> warp::reply::Response {
    match wire_format.serialize(result) {
        Ok(body) => build_response(body, status),
        Err(_) => build_response(Vec::new(), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// Reusable `warp` filters for `/presence-heartbeat` (`POST`) and `/presence-events` (`GET` SSE).
///
/// Mounted in `dev_sidecar` today and ready to mount directly in `server/src/router_service.rs`.
pub fn presence_routes<R: UsernameResolver>(
    hub: PresenceHub, resolver: Arc<R>, max_auth_delay_ms: u64, ttl_ms: i64,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)> {
    let hb_hub = hub.clone();
    let hb_resolver = resolver.clone();
    let heartbeat = method(PresenceHeartbeatRequest::METHOD)
        .and(warp::path(&PresenceHeartbeatRequest::ROUTE[1..]))
        .and(warp::path::end())
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .and(warp::header::optional::<String>(WIRE_FORMAT_HEADER))
        .then(move |time: Timestamp, body: Bytes, wire: Option<String>| {
            let hub = hb_hub.clone();
            let resolver = hb_resolver.clone();
            async move {
                let now_ms = time.0;
                let wire = WireFormat::from_header(wire.as_deref());
                let req = match verify_signed_request::<PresenceHeartbeatRequest>(
                    &body,
                    wire,
                    max_auth_delay_ms,
                    time,
                ) {
                    Ok(req) => req,
                    Err(err) => {
                        return wire_reply::<PresenceHeartbeatResponse, _>(
                            wire,
                            &Err(err),
                            StatusCode::BAD_REQUEST,
                        );
                    }
                };
                let pk = req.signed_request.public_key;
                let username = match resolver.resolve_username(pk).await {
                    Ok(u) => u,
                    Err(err) => {
                        return wire_reply::<PresenceHeartbeatResponse, _>(
                            wire,
                            &Err(ErrorWrapper::Endpoint(err)),
                            StatusCode::UNAUTHORIZED,
                        );
                    }
                };
                hub.heartbeat(username, req.signed_request.timestamped_value.value, now_ms);
                wire_reply::<_, PresenceError>(
                    wire,
                    &Ok(PresenceHeartbeatResponse {}),
                    StatusCode::OK,
                )
            }
        });

    let ev_hub = hub;
    let ev_resolver = resolver;
    let events = method(PresenceEventsRequest::METHOD)
        .and(warp::path(&PresenceEventsRequest::ROUTE[1..]))
        .and(warp::path::end())
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .and(warp::header::optional::<String>(WIRE_FORMAT_HEADER))
        .then(move |time: Timestamp, body: Bytes, wire: Option<String>| {
            let hub = ev_hub.clone();
            let resolver = ev_resolver.clone();
            async move {
                let now_ms = time.0;
                let wire = WireFormat::from_header(wire.as_deref());
                let req = match verify_signed_request::<PresenceEventsRequest>(
                    &body,
                    wire,
                    max_auth_delay_ms,
                    time,
                ) {
                    Ok(req) => req,
                    Err(err) => {
                        return wire_reply::<(), _>(wire, &Err(err), StatusCode::BAD_REQUEST);
                    }
                };
                let pk = req.signed_request.public_key;
                let username = match resolver.resolve_username(pk).await {
                    Ok(u) => u,
                    Err(err) => {
                        return wire_reply::<(), _>(
                            wire,
                            &Err(ErrorWrapper::Endpoint(err)),
                            StatusCode::UNAUTHORIZED,
                        );
                    }
                };
                let stream = hub
                    .subscribe(username, now_ms, ttl_ms)
                    .map(|event| warp::sse::Event::default().json_data(event));
                let reply = warp::sse::reply(
                    warp::sse::keep_alive()
                        .interval(Duration::from_secs(15))
                        .stream(stream),
                );
                warp::Reply::into_response(reply)
            }
        });

    heartbeat
        .or(events)
        .map(warp::Reply::into_response)
        .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::api::PresenceActivity;
    use uuid::Uuid;

    #[tokio::test]
    async fn enforces_single_entry_per_collaborator_and_streams_updates() {
        let hub = PresenceHub::new();
        let file_a = Uuid::new_v4();
        let file_b = Uuid::new_v4();

        let mut travis_stream = hub.subscribe("travis".into(), 1_000, DEFAULT_PRESENCE_TTL_MS);
        assert_eq!(travis_stream.next().await, Some(PresenceEvent::Snapshot(vec![])));

        hub.heartbeat(
            "parth".into(),
            PresenceHeartbeatRequest {
                file_id: Some(file_a),
                activity: PresenceActivity::Editing,
                cursor_offset: Some(12),
                selection_end: None,
            },
            1_500,
        );
        assert_eq!(
            travis_stream.next().await,
            Some(PresenceEvent::Updated(PeerPresence {
                username: "parth".into(),
                file_id: file_a,
                activity: PresenceActivity::Editing,
                cursor_offset: Some(12),
                selection_end: None,
                updated_at_ms: 1_500,
            }))
        );

        // Moving to file_b replaces parth's previous entry immediately.
        hub.heartbeat(
            "parth".into(),
            PresenceHeartbeatRequest {
                file_id: Some(file_b),
                activity: PresenceActivity::Viewing,
                cursor_offset: None,
                selection_end: None,
            },
            2_000,
        );
        assert_eq!(
            travis_stream.next().await,
            Some(PresenceEvent::Updated(PeerPresence {
                username: "parth".into(),
                file_id: file_b,
                activity: PresenceActivity::Viewing,
                cursor_offset: None,
                selection_end: None,
                updated_at_ms: 2_000,
            }))
        );

        let snap = hub.snapshot(2_500, DEFAULT_PRESENCE_TTL_MS);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].username, "parth");
        assert_eq!(snap[0].file_id, file_b);

        // Clearing with file_id: None removes parth and emits Removed.
        hub.heartbeat(
            "parth".into(),
            PresenceHeartbeatRequest {
                file_id: None,
                activity: PresenceActivity::Viewing,
                cursor_offset: None,
                selection_end: None,
            },
            3_000,
        );
        assert_eq!(
            travis_stream.next().await,
            Some(PresenceEvent::Removed { username: "parth".into() })
        );
        assert_eq!(hub.active_count(), 0);
    }

    #[tokio::test]
    async fn disconnect_clears_presence_only_when_last_stream_drops() {
        let hub = PresenceHub::new();
        let file_a = Uuid::new_v4();

        let mut travis_stream = hub.subscribe("travis".into(), 1_000, DEFAULT_PRESENCE_TTL_MS);
        let _ = travis_stream.next().await; // initial Snapshot

        let parth_s1 = hub.subscribe("parth".into(), 1_000, DEFAULT_PRESENCE_TTL_MS);
        let parth_s2 = hub.subscribe("parth".into(), 1_000, DEFAULT_PRESENCE_TTL_MS);
        hub.heartbeat(
            "parth".into(),
            PresenceHeartbeatRequest {
                file_id: Some(file_a),
                activity: PresenceActivity::Viewing,
                cursor_offset: None,
                selection_end: None,
            },
            1_100,
        );
        let _ = travis_stream.next().await; // Updated

        // Dropping one of two streams keeps parth active.
        drop(parth_s1);
        assert_eq!(hub.active_count(), 1);

        // Dropping the last stream clears parth and broadcasts Removed.
        drop(parth_s2);
        assert_eq!(hub.active_count(), 0);
        assert_eq!(
            travis_stream.next().await,
            Some(PresenceEvent::Removed { username: "parth".into() })
        );
    }

    #[tokio::test]
    async fn sweep_expired_removes_stale_peers_and_broadcasts() {
        let hub = PresenceHub::new();
        let file_a = Uuid::new_v4();

        let mut travis_stream = hub.subscribe("travis".into(), 1_000, DEFAULT_PRESENCE_TTL_MS);
        let _ = travis_stream.next().await;

        hub.heartbeat(
            "adam".into(),
            PresenceHeartbeatRequest {
                file_id: Some(file_a),
                activity: PresenceActivity::Editing,
                cursor_offset: Some(3),
                selection_end: None,
            },
            1_000,
        );
        let _ = travis_stream.next().await;

        assert!(hub.sweep_expired(15_000, DEFAULT_PRESENCE_TTL_MS).is_empty());
        assert_eq!(hub.active_count(), 1);

        let removed = hub.sweep_expired(21_000, DEFAULT_PRESENCE_TTL_MS);
        assert_eq!(removed, vec!["adam".to_string()]);
        assert_eq!(hub.active_count(), 0);
        assert_eq!(
            travis_stream.next().await,
            Some(PresenceEvent::Removed { username: "adam".into() })
        );
    }
}
