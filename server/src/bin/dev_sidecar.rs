use async_trait::async_trait;
use futures::StreamExt;
use lb_rs::model::api::{
    ErrorWrapper, GetUsernameError, GetUsernameRequest, GetUsernameResponse, PresenceError,
    Request, RequestWrapper,
};
use lb_rs::model::clock::{Timestamp, get_time};
use lb_rs::model::crypto::ECSigned;
use lb_rs::model::meta::FileColor;
use lb_rs::model::pubkey::{self, PublicKey, SecretKey};
use lb_rs::model::wire::{WIRE_FORMAT_HEADER, WireFormat};
use lockbook_server_lib::presence::{
    DEFAULT_PRESENCE_TTL_MS, PresenceHub, UsernameResolver, presence_routes,
};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::broadcast;
use tracing::{error, info, warn};
use uuid::Uuid;
use warp::Filter;
use warp::http::StatusCode;
use warp::hyper::body::Bytes;

const DEFAULT_BIND: &str = "0.0.0.0:8787";
const DEFAULT_UPSTREAM: &str = "https://api.prod.lockbook.net";
const DEFAULT_MAX_AUTH_DELAY_MS: u64 = 10 * 60 * 1000;
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_DOC_HISTORY_PER_FILE: usize = 500;
const MAX_DOC_HISTORY_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// Per-file temporary overlay state synced across dogfooding clients until prod v3 metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevMetaOverlay {
    pub color: Option<FileColor>,
    pub is_archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_of: Option<Uuid>,
    pub updated_at_ms: i64,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    if deserializer.is_human_readable() {
        Deserialize::deserialize(deserializer).map(Some)
    } else {
        Deserialize::deserialize(deserializer)
    }
}

/// Signed request payload for `POST /dev/meta-overlay`.
///
/// For `color` and `attachment_of`:
/// - `None` (omitted in JSON) leaves the stored value untouched.
/// - `Some(None)` (`null` in JSON) clears the value.
/// - `Some(Some(v))` sets the value to `v`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevMetaOverlayUpdateRequest {
    pub file_id: Uuid,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub color: Option<Option<FileColor>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_archived: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub attachment_of: Option<Option<Uuid>>,
}

/// Wrapper matching Lockbook's [`RequestWrapper`] wire shape for signed sidecar requests.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedSidecarRequest<T> {
    pub signed_request: ECSigned<T>,
    pub client_version: String,
}

/// Server-Sent Event payload emitted on `GET /dev/meta-overlay-events`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevMetaOverlayEvent {
    Snapshot(HashMap<Uuid, DevMetaOverlay>),
    Updated { file_id: Uuid, overlay: DevMetaOverlay },
}

/// One stored document history snapshot entry on `dev_sidecar`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevDocHistoryEntry {
    pub seq: u64,
    pub file_id: Uuid,
    pub author: String,
    pub timestamp_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
    pub payload_b64: String,
    pub encrypted: bool,
}

impl DevDocHistoryEntry {
    fn summary(&self) -> DevDocHistorySummary {
        DevDocHistorySummary {
            seq: self.seq,
            file_id: self.file_id,
            author: self.author.clone(),
            timestamp_ms: self.timestamp_ms,
            content_hash: self.content_hash.clone(),
        }
    }
}

/// Lightweight document history summary (no payload) for Activity grids & Info Popover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevDocHistorySummary {
    pub seq: u64,
    pub file_id: Uuid,
    pub author: String,
    pub timestamp_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
}

/// Signed request payload for `POST /dev/doc-history`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevDocHistoryAppendRequest {
    pub file_id: Uuid,
    pub timestamp_ms: i64,
    pub content_hash: String,
    pub payload_b64: String,
    pub encrypted: bool,
}

/// Signed request payload for `GET /dev/doc-history/:file_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevDocHistoryGetRequest {
    pub file_id: Uuid,
}

/// Signed request payload for `POST /dev/doc-history-summary`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevDocHistorySummaryRequest {
    pub file_ids: Vec<Uuid>,
}

/// Server-Sent Event payload emitted on `GET /dev/doc-history-events`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevDocHistoryEvent {
    Appended(DevDocHistorySummary),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HealthResponse {
    status: String,
    active_peers: usize,
    overlay_entries: usize,
    #[serde(default)]
    doc_history_files: usize,
}

/// Thread-safe overlay map with atomic JSON persistence and live SSE broadcast.
#[derive(Clone)]
struct MetaOverlayStore {
    state_file: PathBuf,
    entries: Arc<Mutex<HashMap<Uuid, DevMetaOverlay>>>,
    events_tx: broadcast::Sender<DevMetaOverlayEvent>,
}

impl MetaOverlayStore {
    fn load(state_file: PathBuf) -> Self {
        let initial = match std::fs::read(&state_file) {
            Ok(bytes) => serde_json::from_slice::<HashMap<Uuid, DevMetaOverlay>>(&bytes)
                .unwrap_or_else(|err| {
                    warn!(
                        path = %state_file.display(),
                        ?err,
                        "failed to parse existing overlay state; starting empty"
                    );
                    HashMap::new()
                }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(err) => {
                warn!(
                    path = %state_file.display(),
                    ?err,
                    "failed to read overlay state; starting empty"
                );
                HashMap::new()
            }
        };
        let (events_tx, _) = broadcast::channel(256);
        Self {
            state_file,
            entries: Arc::new(Mutex::new(initial)),
            events_tx,
        }
    }

    fn snapshot(&self) -> HashMap<Uuid, DevMetaOverlay> {
        self.entries.lock().unwrap().clone()
    }

    fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    fn apply_update(
        &self, req: DevMetaOverlayUpdateRequest, now_ms: i64,
    ) -> Result<DevMetaOverlay, String> {
        let (updated, snapshot_bytes) = {
            let mut map = self.entries.lock().unwrap();
            let entry = map.entry(req.file_id).or_default();
            if let Some(color_patch) = req.color {
                entry.color = color_patch;
            }
            if let Some(archived) = req.is_archived {
                entry.is_archived = Some(archived);
            }
            if let Some(attachment_patch) = req.attachment_of {
                entry.attachment_of = attachment_patch;
            }
            entry.updated_at_ms = now_ms;
            let updated = entry.clone();
            if entry.color.is_none()
                && entry.is_archived.is_none()
                && entry.attachment_of.is_none()
            {
                map.remove(&req.file_id);
            }
            let bytes = serde_json::to_vec_pretty(&*map).map_err(|e| e.to_string())?;
            (updated, bytes)
        };

        atomic_write(&self.state_file, &snapshot_bytes)?;
        let _ = self.events_tx.send(DevMetaOverlayEvent::Updated {
            file_id: req.file_id,
            overlay: updated.clone(),
        });
        Ok(updated)
    }

    fn subscribe(&self) -> impl futures::Stream<Item = DevMetaOverlayEvent> {
        let rx = self.events_tx.subscribe();
        let initial = DevMetaOverlayEvent::Snapshot(self.snapshot());
        let initial_stream = futures::stream::once(async move { initial });
        let live_stream = futures::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => return Some((ev, rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
        initial_stream.chain(live_stream)
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
        }
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write tmp: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename tmp: {e}"))?;
    Ok(())
}

fn doc_history_dir_for(state_file: &Path) -> PathBuf {
    if state_file.file_name().and_then(|s| s.to_str()) == Some("overlay.json") {
        state_file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("doc_history")
    } else {
        state_file.with_extension("doc_history")
    }
}

/// Thread-safe per-file document history store backed by atomic JSONL files and SSE broadcast.
#[derive(Clone)]
struct DocHistoryStore {
    dir: PathBuf,
    files: Arc<Mutex<HashMap<Uuid, Vec<DevDocHistoryEntry>>>>,
    events_tx: broadcast::Sender<DevDocHistoryEvent>,
}

impl DocHistoryStore {
    fn load(dir: PathBuf) -> Self {
        let mut loaded: HashMap<Uuid, Vec<DevDocHistoryEntry>> = HashMap::new();
        if let Ok(read_dir) = std::fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Ok(file_id) = Uuid::parse_str(stem) else {
                    continue;
                };
                let Ok(raw) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let mut entries: Vec<DevDocHistoryEntry> = raw
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|line| match serde_json::from_str::<DevDocHistoryEntry>(line) {
                        Ok(e) => Some(e),
                        Err(err) => {
                            warn!(path = %path.display(), ?err, "skipping malformed doc history line");
                            None
                        }
                    })
                    .collect();
                entries.sort_by_key(|e| e.seq);
                if entries.len() > MAX_DOC_HISTORY_PER_FILE {
                    let drop_n = entries.len() - MAX_DOC_HISTORY_PER_FILE;
                    entries.drain(..drop_n);
                }
                if !entries.is_empty() {
                    loaded.insert(file_id, entries);
                }
            }
        }
        let (events_tx, _) = broadcast::channel(512);
        Self { dir, files: Arc::new(Mutex::new(loaded)), events_tx }
    }

    fn file_count(&self) -> usize {
        self.files.lock().unwrap().len()
    }

    fn get_file(&self, file_id: Uuid) -> Vec<DevDocHistoryEntry> {
        self.files
            .lock()
            .unwrap()
            .get(&file_id)
            .cloned()
            .unwrap_or_default()
    }

    fn summaries_for(&self, file_ids: &[Uuid]) -> HashMap<Uuid, Vec<DevDocHistorySummary>> {
        let guard = self.files.lock().unwrap();
        let mut out = HashMap::new();
        for &id in file_ids {
            if let Some(entries) = guard.get(&id) {
                if !entries.is_empty() {
                    out.insert(id, entries.iter().map(DevDocHistoryEntry::summary).collect());
                }
            }
        }
        out
    }

    fn append(
        &self, req: DevDocHistoryAppendRequest, author: String, now_ms: i64,
    ) -> Result<DevDocHistorySummary, String> {
        let (summary, jsonl_bytes, is_new) = {
            let mut map = self.files.lock().unwrap();
            let list = map.entry(req.file_id).or_default();

            if !req.content_hash.is_empty()
                && list
                    .last()
                    .is_some_and(|last| last.content_hash == req.content_hash)
            {
                return Ok(list.last().unwrap().summary());
            }

            let seq = list.last().map(|e| e.seq.saturating_add(1)).unwrap_or(1);
            let timestamp_ms = if req.timestamp_ms > 0 { req.timestamp_ms } else { now_ms };
            let entry = DevDocHistoryEntry {
                seq,
                file_id: req.file_id,
                author,
                timestamp_ms,
                content_hash: req.content_hash,
                payload_b64: req.payload_b64,
                encrypted: req.encrypted,
            };
            let summary = entry.summary();
            list.push(entry);
            if list.len() > MAX_DOC_HISTORY_PER_FILE {
                let drop_n = list.len() - MAX_DOC_HISTORY_PER_FILE;
                list.drain(..drop_n);
            }

            let mut buf = Vec::new();
            for item in list.iter() {
                serde_json::to_writer(&mut buf, item).map_err(|e| e.to_string())?;
                buf.push(b'\n');
            }
            (summary, buf, true)
        };

        if is_new {
            let file_path = self.dir.join(format!("{}.jsonl", req.file_id));
            atomic_write(&file_path, &jsonl_bytes)?;
            let _ = self
                .events_tx
                .send(DevDocHistoryEvent::Appended(summary.clone()));
        }
        Ok(summary)
    }

    fn subscribe(&self) -> impl futures::Stream<Item = DevDocHistoryEvent> {
        let rx = self.events_tx.subscribe();
        futures::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => return Some((ev, rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        })
    }
}

/// Resolves `PublicKey -> Username` against an upstream Lockbook API server and caches results.
struct UpstreamUsernameResolver {
    upstream: String,
    client: reqwest::Client,
    ephemeral_sk: SecretKey,
    cache: RwLock<HashMap<[u8; 33], String>>,
}

impl UpstreamUsernameResolver {
    fn new(upstream: String) -> Self {
        let upstream = upstream.trim_end_matches('/').to_string();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("build reqwest client");
        Self {
            upstream,
            client,
            ephemeral_sk: pubkey::generate_key(),
            cache: RwLock::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl UsernameResolver for UpstreamUsernameResolver {
    async fn resolve_username(&self, public_key: PublicKey) -> Result<String, PresenceError> {
        let key_bytes = public_key.serialize_compressed();
        if let Some(cached) = self.cache.read().unwrap().get(&key_bytes) {
            return Ok(cached.clone());
        }

        let ephemeral_pk = PublicKey::from_secret_key(&self.ephemeral_sk);
        let signed_request = pubkey::sign(
            &self.ephemeral_sk,
            &ephemeral_pk,
            GetUsernameRequest { key: public_key },
            get_time,
        )
        .map_err(|_| PresenceError::Unauthenticated)?;

        let wrapper = RequestWrapper {
            signed_request,
            client_version: CLIENT_VERSION.to_string(),
        };
        let wire = WireFormat::Json;
        let body = wire
            .serialize(&wrapper)
            .map_err(|_| PresenceError::Unauthenticated)?;

        let url = format!("{}{}", self.upstream, GetUsernameRequest::ROUTE);
        let resp = self
            .client
            .request(reqwest::Method::GET, &url)
            .header("Accept-Version", CLIENT_VERSION)
            .header(WIRE_FORMAT_HEADER, wire.as_str())
            .body(body)
            .send()
            .await
            .map_err(|err| {
                warn!(?err, "upstream get-username request failed");
                PresenceError::Unauthenticated
            })?;

        let resp_bytes = resp.bytes().await.map_err(|err| {
            warn!(?err, "upstream get-username body read failed");
            PresenceError::Unauthenticated
        })?;

        let parsed: Result<GetUsernameResponse, ErrorWrapper<GetUsernameError>> = wire
            .deserialize(&resp_bytes)
            .map_err(|err| {
                warn!(?err, "upstream get-username deserialize failed");
                PresenceError::Unauthenticated
            })?;

        match parsed {
            Ok(GetUsernameResponse { username }) => {
                info!(username = %username, "verified collaborator via upstream");
                self.cache
                    .write()
                    .unwrap()
                    .insert(key_bytes, username.clone());
                Ok(username)
            }
            Err(err) => {
                warn!(?err, "upstream rejected public key lookup");
                Err(PresenceError::Unauthenticated)
            }
        }
    }
}

fn verify_signed_sidecar<T: Serialize + serde::de::DeserializeOwned>(
    body: &[u8], max_auth_delay_ms: u64, time: Timestamp,
) -> Result<SignedSidecarRequest<T>, StatusCode> {
    let req: SignedSidecarRequest<T> = serde_json::from_slice(body).map_err(|err| {
        warn!(?err, "invalid signed sidecar json");
        StatusCode::BAD_REQUEST
    })?;
    pubkey::verify(
        &req.signed_request.public_key,
        &req.signed_request,
        max_auth_delay_ms,
        max_auth_delay_ms,
        time.0,
    )
    .map_err(|err| {
        warn!(?err, "sidecar signature verify failed");
        StatusCode::UNAUTHORIZED
    })?;
    Ok(req)
}

fn verify_signed_overlay(
    body: &[u8], max_auth_delay_ms: u64, time: Timestamp,
) -> Result<SignedSidecarRequest<DevMetaOverlayUpdateRequest>, StatusCode> {
    verify_signed_sidecar(body, max_auth_delay_ms, time)
}

fn build_routes<R: UsernameResolver>(
    hub: PresenceHub, overlay: MetaOverlayStore, doc_history: DocHistoryStore, resolver: Arc<R>,
    max_auth_delay_ms: u64, ttl_ms: i64,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)> {
    let presence = presence_routes(hub.clone(), resolver.clone(), max_auth_delay_ms, ttl_ms);

    let get_overlay_store = overlay.clone();
    let get_overlay = warp::get()
        .and(warp::path!("dev" / "meta-overlay"))
        .and(warp::path::end())
        .map(move || warp::reply::json(&get_overlay_store.snapshot()));

    let post_overlay_store = overlay.clone();
    let post_overlay_resolver = resolver.clone();
    let post_overlay = warp::post()
        .and(warp::path!("dev" / "meta-overlay"))
        .and(warp::path::end())
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .then(move |time: Timestamp, body: Bytes| {
            let store = post_overlay_store.clone();
            let resolver = post_overlay_resolver.clone();
            async move {
                let now_ms = time.0;
                let req = match verify_signed_overlay(&body, max_auth_delay_ms, time) {
                    Ok(r) => r,
                    Err(code) => {
                        return warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": code.as_str() })),
                            code,
                        );
                    }
                };
                let pk = req.signed_request.public_key;
                if resolver.resolve_username(pk).await.is_err() {
                    return warp::reply::with_status(
                        warp::reply::json(&serde_json::json!({ "error": "unauthenticated" })),
                        StatusCode::UNAUTHORIZED,
                    );
                }
                match store.apply_update(req.signed_request.timestamped_value.value, now_ms) {
                    Ok(updated) => {
                        warp::reply::with_status(warp::reply::json(&updated), StatusCode::OK)
                    }
                    Err(err) => {
                        error!(?err, "failed to persist meta overlay update");
                        warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": err })),
                            StatusCode::INTERNAL_SERVER_ERROR,
                        )
                    }
                }
            }
        });

    let events_overlay_store = overlay.clone();
    let overlay_events = warp::get()
        .and(warp::path!("dev" / "meta-overlay-events"))
        .and(warp::path::end())
        .map(move || {
            let stream = events_overlay_store
                .subscribe()
                .map(|event| warp::sse::Event::default().json_data(event));
            warp::sse::reply(
                warp::sse::keep_alive()
                    .interval(Duration::from_secs(15))
                    .stream(stream),
            )
        });

    let post_history_store = doc_history.clone();
    let post_history_resolver = resolver.clone();
    let post_doc_history = warp::post()
        .and(warp::path!("dev" / "doc-history"))
        .and(warp::path::end())
        .and(warp::body::content_length_limit(MAX_DOC_HISTORY_BODY_BYTES))
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .then(move |time: Timestamp, body: Bytes| {
            let store = post_history_store.clone();
            let resolver = post_history_resolver.clone();
            async move {
                let now_ms = time.0;
                let req = match verify_signed_sidecar::<DevDocHistoryAppendRequest>(
                    &body,
                    max_auth_delay_ms,
                    time,
                ) {
                    Ok(r) => r,
                    Err(code) => {
                        return warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": code.as_str() })),
                            code,
                        );
                    }
                };
                let pk = req.signed_request.public_key;
                let author = match resolver.resolve_username(pk).await {
                    Ok(u) => u,
                    Err(_) => {
                        return warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": "unauthenticated" })),
                            StatusCode::UNAUTHORIZED,
                        );
                    }
                };
                match store.append(req.signed_request.timestamped_value.value, author, now_ms) {
                    Ok(summary) => {
                        warp::reply::with_status(warp::reply::json(&summary), StatusCode::OK)
                    }
                    Err(err) => {
                        error!(?err, "failed to persist doc history entry");
                        warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": err })),
                            StatusCode::INTERNAL_SERVER_ERROR,
                        )
                    }
                }
            }
        });

    let get_history_store = doc_history.clone();
    let get_history_resolver = resolver.clone();
    let get_doc_history = warp::get()
        .and(warp::path!("dev" / "doc-history" / Uuid))
        .and(warp::path::end())
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .then(move |file_id: Uuid, time: Timestamp, body: Bytes| {
            let store = get_history_store.clone();
            let resolver = get_history_resolver.clone();
            async move {
                let req = match verify_signed_sidecar::<DevDocHistoryGetRequest>(
                    &body,
                    max_auth_delay_ms,
                    time,
                ) {
                    Ok(r) => r,
                    Err(code) => {
                        return warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": code.as_str() })),
                            code,
                        );
                    }
                };
                if req.signed_request.timestamped_value.value.file_id != file_id {
                    return warp::reply::with_status(
                        warp::reply::json(&serde_json::json!({ "error": "file_id mismatch" })),
                        StatusCode::BAD_REQUEST,
                    );
                }
                let pk = req.signed_request.public_key;
                if resolver.resolve_username(pk).await.is_err() {
                    return warp::reply::with_status(
                        warp::reply::json(&serde_json::json!({ "error": "unauthenticated" })),
                        StatusCode::UNAUTHORIZED,
                    );
                }
                let entries = store.get_file(file_id);
                warp::reply::with_status(warp::reply::json(&entries), StatusCode::OK)
            }
        });

    let summary_history_store = doc_history.clone();
    let summary_history_resolver = resolver;
    let post_doc_history_summary = warp::post()
        .and(warp::path!("dev" / "doc-history-summary"))
        .and(warp::path::end())
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .then(move |time: Timestamp, body: Bytes| {
            let store = summary_history_store.clone();
            let resolver = summary_history_resolver.clone();
            async move {
                let req = match verify_signed_sidecar::<DevDocHistorySummaryRequest>(
                    &body,
                    max_auth_delay_ms,
                    time,
                ) {
                    Ok(r) => r,
                    Err(code) => {
                        return warp::reply::with_status(
                            warp::reply::json(&serde_json::json!({ "error": code.as_str() })),
                            code,
                        );
                    }
                };
                let pk = req.signed_request.public_key;
                if resolver.resolve_username(pk).await.is_err() {
                    return warp::reply::with_status(
                        warp::reply::json(&serde_json::json!({ "error": "unauthenticated" })),
                        StatusCode::UNAUTHORIZED,
                    );
                }
                let summaries =
                    store.summaries_for(&req.signed_request.timestamped_value.value.file_ids);
                warp::reply::with_status(warp::reply::json(&summaries), StatusCode::OK)
            }
        });

    let events_history_store = doc_history.clone();
    let doc_history_events = warp::get()
        .and(warp::path!("dev" / "doc-history-events"))
        .and(warp::path::end())
        .map(move || {
            let stream = events_history_store
                .subscribe()
                .map(|event| warp::sse::Event::default().json_data(event));
            warp::sse::reply(
                warp::sse::keep_alive()
                    .interval(Duration::from_secs(15))
                    .stream(stream),
            )
        });

    let health_hub = hub;
    let health_overlay = overlay;
    let health_history = doc_history;
    let health = warp::get()
        .and(warp::path("health"))
        .and(warp::path::end())
        .map(move || {
            warp::reply::json(&HealthResponse {
                status: "ok".to_string(),
                active_peers: health_hub.active_count(),
                overlay_entries: health_overlay.len(),
                doc_history_files: health_history.file_count(),
            })
        });

    presence
        .or(get_overlay)
        .or(post_overlay)
        .or(overlay_events)
        .or(post_doc_history)
        .or(get_doc_history)
        .or(post_doc_history_summary)
        .or(doc_history_events)
        .or(health)
        .map(warp::Reply::into_response)
        .boxed()
}

struct SidecarConfig {
    bind: SocketAddr,
    upstream: String,
    state_file: PathBuf,
}

fn default_state_file() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local/share/lockbook-dev-sidecar/overlay.json")
}

fn parse_config() -> Result<SidecarConfig, String> {
    let mut bind_str = std::env::var("LB_SIDECAR_BIND").unwrap_or_else(|_| DEFAULT_BIND.to_string());
    let mut upstream =
        std::env::var("LB_SIDECAR_UPSTREAM").unwrap_or_else(|_| DEFAULT_UPSTREAM.to_string());
    let mut state_file = std::env::var("LB_SIDECAR_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_state_file());

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bind" => {
                bind_str = args.next().ok_or("--bind requires an address")?;
            }
            "--upstream" => {
                upstream = args.next().ok_or("--upstream requires a URL")?;
            }
            "--state-file" => {
                state_file = PathBuf::from(args.next().ok_or("--state-file requires a path")?);
            }
            "-h" | "--help" => {
                println!(
                    "Usage: dev_sidecar [--bind 0.0.0.0:8787] [--upstream https://api.prod.lockbook.net] [--state-file ~/.local/share/lockbook-dev-sidecar/overlay.json]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let bind: SocketAddr = bind_str
        .parse()
        .map_err(|e| format!("invalid --bind address `{bind_str}`: {e}"))?;
    Ok(SidecarConfig { bind, upstream, state_file })
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    let cfg = match parse_config() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    let hub = PresenceHub::new();
    let _sweeper = hub.spawn_sweeper(DEFAULT_PRESENCE_TTL_MS);
    let overlay = MetaOverlayStore::load(cfg.state_file.clone());
    let history_dir = doc_history_dir_for(&cfg.state_file);
    let doc_history = DocHistoryStore::load(history_dir.clone());
    let resolver = Arc::new(UpstreamUsernameResolver::new(cfg.upstream.clone()));

    let routes = build_routes(
        hub,
        overlay,
        doc_history,
        resolver,
        DEFAULT_MAX_AUTH_DELAY_MS,
        DEFAULT_PRESENCE_TTL_MS,
    );

    info!(
        bind = %cfg.bind,
        upstream = %cfg.upstream,
        state_file = %cfg.state_file.display(),
        doc_history_dir = %history_dir.display(),
        "lockbook dev_sidecar listening"
    );

    warp::serve(routes).run(cfg.bind).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::api::{
        PeerPresence, PresenceActivity, PresenceEvent, PresenceEventsRequest,
        PresenceHeartbeatRequest, PresenceHeartbeatResponse,
    };
    use serde::de::DeserializeOwned;

    struct MapUsernameResolver {
        users: HashMap<[u8; 33], String>,
    }

    impl MapUsernameResolver {
        fn new(entries: Vec<(PublicKey, &str)>) -> Self {
            Self {
                users: entries
                    .into_iter()
                    .map(|(pk, name)| (pk.serialize_compressed(), name.to_string()))
                    .collect(),
            }
        }
    }

    #[async_trait]
    impl UsernameResolver for MapUsernameResolver {
        async fn resolve_username(&self, public_key: PublicKey) -> Result<String, PresenceError> {
            self.users
                .get(&public_key.serialize_compressed())
                .cloned()
                .ok_or(PresenceError::Unauthenticated)
        }
    }

    fn temp_state_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "lockbook-dev-sidecar-test-{}-{}.json",
            tag,
            Uuid::new_v4()
        ))
    }

    struct SseReader {
        resp: reqwest::Response,
        buf: Vec<u8>,
    }

    impl SseReader {
        fn new(resp: reqwest::Response) -> Self {
            Self { resp, buf: Vec::new() }
        }

        async fn next_json<T: DeserializeOwned>(&mut self) -> T {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = self.buf.drain(..=pos).collect();
                        if let Some(rest) = line.strip_prefix(b"data:") {
                            let trimmed = std::str::from_utf8(rest).unwrap().trim();
                            if !trimmed.is_empty() {
                                return serde_json::from_str::<T>(trimmed).unwrap();
                            }
                        }
                        continue;
                    }
                    let chunk = self
                        .resp
                        .chunk()
                        .await
                        .expect("sse chunk read")
                        .expect("sse stream ended unexpectedly");
                    self.buf.extend_from_slice(&chunk);
                }
            })
            .await
            .expect("timed out waiting for SSE event")
        }
    }

    fn spawn_test_server(
        hub: PresenceHub, state_file: PathBuf, resolver: Arc<MapUsernameResolver>, ttl_ms: i64,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let history_dir = doc_history_dir_for(&state_file);
        let overlay = MetaOverlayStore::load(state_file);
        let doc_history = DocHistoryStore::load(history_dir);
        let routes = build_routes(
            hub,
            overlay,
            doc_history,
            resolver,
            DEFAULT_MAX_AUTH_DELAY_MS,
            ttl_ms,
        );
        let (addr, server) = warp::serve(routes).bind_ephemeral(([127, 0, 0, 1], 0));
        let handle = tokio::spawn(server);
        (addr, handle)
    }

    fn sign_sidecar_request<T: Serialize>(sk: &SecretKey, req: T) -> Vec<u8> {
        let pk = PublicKey::from_secret_key(sk);
        let signed = pubkey::sign(sk, &pk, req, get_time).unwrap();
        serde_json::to_vec(&SignedSidecarRequest {
            signed_request: signed,
            client_version: CLIENT_VERSION.to_string(),
        })
        .unwrap()
    }

    fn sign_request_wrapper<T: Request>(sk: &SecretKey, req: T) -> Vec<u8> {
        let pk = PublicKey::from_secret_key(sk);
        let signed = pubkey::sign(sk, &pk, req, get_time).unwrap();
        let wrapper = RequestWrapper {
            signed_request: signed,
            client_version: CLIENT_VERSION.to_string(),
        };
        WireFormat::Json.serialize(&wrapper).unwrap()
    }

    fn sign_overlay_request(sk: &SecretKey, req: DevMetaOverlayUpdateRequest) -> Vec<u8> {
        let pk = PublicKey::from_secret_key(sk);
        let signed = pubkey::sign(sk, &pk, req, get_time).unwrap();
        serde_json::to_vec(&SignedSidecarRequest {
            signed_request: signed,
            client_version: CLIENT_VERSION.to_string(),
        })
        .unwrap()
    }

    #[test]
    fn double_option_overlay_json_and_signature_roundtrip() {
        let sk = pubkey::generate_key();
        let file_id = Uuid::new_v4();
        let doc_id = Uuid::new_v4();

        for (color, is_archived, attachment_of) in [
            (None, Some(true), None),
            (Some(None), None, Some(None)),
            (Some(Some(FileColor::Cyan)), Some(false), Some(Some(doc_id))),
            (None, None, Some(Some(doc_id))),
        ] {
            let req = DevMetaOverlayUpdateRequest { file_id, color, is_archived, attachment_of };
            let bytes = sign_overlay_request(&sk, req.clone());
            let verified =
                verify_signed_overlay(&bytes, DEFAULT_MAX_AUTH_DELAY_MS, get_time()).unwrap();
            assert_eq!(verified.signed_request.timestamped_value.value, req);
        }

        // Legacy overlay.json without `attachment_of` deserializes cleanly.
        let legacy_json = r#"{"color":"Cyan","is_archived":null,"updated_at_ms":123}"#;
        let parsed: DevMetaOverlay = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.color, Some(FileColor::Cyan));
        assert_eq!(parsed.is_archived, None);
        assert_eq!(parsed.attachment_of, None);
        assert_eq!(parsed.updated_at_ms, 123);
    }

    #[tokio::test]
    async fn meta_overlay_persists_and_streams_across_collaborators() {
        let travis_sk = pubkey::generate_key();
        let parth_sk = pubkey::generate_key();
        let resolver = Arc::new(MapUsernameResolver::new(vec![
            (PublicKey::from_secret_key(&travis_sk), "travis"),
            (PublicKey::from_secret_key(&parth_sk), "parth"),
        ]));

        let state_file = temp_state_path("overlay");
        let hub = PresenceHub::new();
        let (addr, server_handle) =
            spawn_test_server(hub, state_file.clone(), resolver, DEFAULT_PRESENCE_TTL_MS);
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // Parth opens SSE stream for meta overlay events.
        let sse_resp = client
            .get(format!("{base}/dev/meta-overlay-events"))
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let mut parth_sse = SseReader::new(sse_resp);

        let snap: DevMetaOverlayEvent = parth_sse.next_json().await;
        assert_eq!(snap, DevMetaOverlayEvent::Snapshot(HashMap::new()));

        let engineering_id = Uuid::new_v4();

        // Travis sets Engineering color to Cyan.
        let resp = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &travis_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: engineering_id,
                    color: Some(Some(FileColor::Cyan)),
                    is_archived: None,
                    attachment_of: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Parth receives SSE update immediately.
        let ev: DevMetaOverlayEvent = parth_sse.next_json().await;
        match ev {
            DevMetaOverlayEvent::Updated { file_id, overlay } => {
                assert_eq!(file_id, engineering_id);
                assert_eq!(overlay.color, Some(FileColor::Cyan));
                assert_eq!(overlay.is_archived, None);
            }
            other => panic!("expected Updated, got {other:?}"),
        }

        // Fresh GET /dev/meta-overlay sees Cyan, and disk file persisted it.
        let fresh: HashMap<Uuid, DevMetaOverlay> = client
            .get(format!("{base}/dev/meta-overlay"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(fresh[&engineering_id].color, Some(FileColor::Cyan));

        let on_disk: HashMap<Uuid, DevMetaOverlay> =
            serde_json::from_slice(&std::fs::read(&state_file).unwrap()).unwrap();
        assert_eq!(on_disk[&engineering_id].color, Some(FileColor::Cyan));

        // Archive toggle preserves Cyan color.
        let resp = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &parth_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: engineering_id,
                    color: None,
                    is_archived: Some(true),
                    attachment_of: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let ev: DevMetaOverlayEvent = parth_sse.next_json().await;
        match ev {
            DevMetaOverlayEvent::Updated { file_id, overlay } => {
                assert_eq!(file_id, engineering_id);
                assert_eq!(overlay.color, Some(FileColor::Cyan));
                assert_eq!(overlay.is_archived, Some(true));
            }
            other => panic!("expected Updated, got {other:?}"),
        }

        // Clearing color to None propagates over SSE and GET.
        let resp = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &travis_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: engineering_id,
                    color: Some(None),
                    is_archived: None,
                    attachment_of: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let ev: DevMetaOverlayEvent = parth_sse.next_json().await;
        match ev {
            DevMetaOverlayEvent::Updated { file_id, overlay } => {
                assert_eq!(file_id, engineering_id);
                assert_eq!(overlay.color, None);
                assert_eq!(overlay.is_archived, Some(true));
            }
            other => panic!("expected Updated, got {other:?}"),
        }

        let fresh: HashMap<Uuid, DevMetaOverlay> = client
            .get(format!("{base}/dev/meta-overlay"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(fresh[&engineering_id].color, None);
        assert_eq!(fresh[&engineering_id].is_archived, Some(true));

        // Health reflects overlay count.
        let health: HealthResponse = client
            .get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health.status, "ok");
        assert_eq!(health.overlay_entries, 1);

        server_handle.abort();
        let _ = std::fs::remove_file(&state_file);
    }

    #[tokio::test]
    async fn attachment_of_persists_across_reload_streams_sse_and_prunes_on_clear() {
        let travis_sk = pubkey::generate_key();
        let parth_sk = pubkey::generate_key();
        let resolver = Arc::new(MapUsernameResolver::new(vec![
            (PublicKey::from_secret_key(&travis_sk), "travis"),
            (PublicKey::from_secret_key(&parth_sk), "parth"),
        ]));

        let state_file = temp_state_path("attachment_of");
        let hub = PresenceHub::new();
        let (addr, server_handle) =
            spawn_test_server(hub, state_file.clone(), resolver.clone(), DEFAULT_PRESENCE_TTL_MS);
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // Parth subscribes to overlay SSE events.
        let sse_resp = client
            .get(format!("{base}/dev/meta-overlay-events"))
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let mut parth_sse = SseReader::new(sse_resp);
        assert_eq!(
            parth_sse.next_json::<DevMetaOverlayEvent>().await,
            DevMetaOverlayEvent::Snapshot(HashMap::new())
        );

        let folder_id = Uuid::new_v4();
        let note_id = Uuid::new_v4();

        // Travis marks `folder_id` as attachment folder of `note_id`.
        let resp = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &travis_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: folder_id,
                    color: None,
                    is_archived: None,
                    attachment_of: Some(Some(note_id)),
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        match parth_sse.next_json::<DevMetaOverlayEvent>().await {
            DevMetaOverlayEvent::Updated { file_id, overlay } => {
                assert_eq!(file_id, folder_id);
                assert_eq!(overlay.attachment_of, Some(note_id));
                assert_eq!(overlay.color, None);
                assert_eq!(overlay.is_archived, None);
            }
            other => panic!("expected Updated with attachment_of, got {other:?}"),
        }

        // Reloading MetaOverlayStore from disk retains `attachment_of`.
        let reloaded = MetaOverlayStore::load(state_file.clone());
        assert_eq!(
            reloaded.snapshot().get(&folder_id).and_then(|o| o.attachment_of),
            Some(note_id)
        );

        // Sending `attachment_of: None` (omitted) leaves it unchanged while setting `is_archived`.
        let resp = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &parth_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: folder_id,
                    color: None,
                    is_archived: Some(true),
                    attachment_of: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        match parth_sse.next_json::<DevMetaOverlayEvent>().await {
            DevMetaOverlayEvent::Updated { file_id, overlay } => {
                assert_eq!(file_id, folder_id);
                assert_eq!(overlay.attachment_of, Some(note_id));
                assert_eq!(overlay.is_archived, Some(true));
            }
            other => panic!("expected Updated preserving attachment_of, got {other:?}"),
        }

        // Clearing `attachment_of` on an entry with no color/is_archived prunes it from disk.
        let empty_folder_id = Uuid::new_v4();
        let _ = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &travis_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: empty_folder_id,
                    color: None,
                    is_archived: None,
                    attachment_of: Some(Some(note_id)),
                },
            ))
            .send()
            .await
            .unwrap();
        let _ = parth_sse.next_json::<DevMetaOverlayEvent>().await;

        let resp = client
            .post(format!("{base}/dev/meta-overlay"))
            .body(sign_overlay_request(
                &travis_sk,
                DevMetaOverlayUpdateRequest {
                    file_id: empty_folder_id,
                    color: None,
                    is_archived: None,
                    attachment_of: Some(None),
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        match parth_sse.next_json::<DevMetaOverlayEvent>().await {
            DevMetaOverlayEvent::Updated { file_id, overlay } => {
                assert_eq!(file_id, empty_folder_id);
                assert_eq!(overlay.attachment_of, None);
            }
            other => panic!("expected Updated clearing attachment_of, got {other:?}"),
        }

        // Pruned entry is absent from fresh snapshot and reloaded store.
        let fresh: HashMap<Uuid, DevMetaOverlay> = client
            .get(format!("{base}/dev/meta-overlay"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!fresh.contains_key(&empty_folder_id));
        assert_eq!(fresh[&folder_id].attachment_of, Some(note_id));

        let reloaded2 = MetaOverlayStore::load(state_file.clone());
        assert!(!reloaded2.snapshot().contains_key(&empty_folder_id));
        assert_eq!(
            reloaded2.snapshot().get(&folder_id).and_then(|o| o.attachment_of),
            Some(note_id)
        );

        server_handle.abort();
        let _ = std::fs::remove_file(&state_file);
    }

    #[tokio::test]
    async fn presence_enforces_one_instance_per_collaborator_and_handles_removal() {
        let travis_sk = pubkey::generate_key();
        let parth_sk = pubkey::generate_key();
        let unknown_sk = pubkey::generate_key();
        let resolver = Arc::new(MapUsernameResolver::new(vec![
            (PublicKey::from_secret_key(&travis_sk), "travis"),
            (PublicKey::from_secret_key(&parth_sk), "parth"),
        ]));

        let state_file = temp_state_path("presence");
        let hub = PresenceHub::new();
        let (addr, server_handle) =
            spawn_test_server(hub.clone(), state_file.clone(), resolver, DEFAULT_PRESENCE_TTL_MS);
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // Unknown key is rejected cleanly.
        let bad_resp = client
            .post(format!("{base}/presence-heartbeat"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(
                &unknown_sk,
                PresenceHeartbeatRequest {
                    file_id: Some(Uuid::new_v4()),
                    activity: PresenceActivity::Viewing,
                    cursor_offset: None,
                    selection_end: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::UNAUTHORIZED);

        // Travis subscribes to presence SSE.
        let travis_sse_resp = client
            .get(format!("{base}/presence-events"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(&travis_sk, PresenceEventsRequest {}))
            .send()
            .await
            .unwrap();
        assert_eq!(travis_sse_resp.status(), StatusCode::OK);
        let mut travis_sse = SseReader::new(travis_sse_resp);

        let init: PresenceEvent = travis_sse.next_json().await;
        assert_eq!(init, PresenceEvent::Snapshot(vec![]));

        let file_a = Uuid::new_v4();
        let file_b = Uuid::new_v4();

        // Parth sends heartbeat on file_a.
        let hb1 = client
            .post(format!("{base}/presence-heartbeat"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(
                &parth_sk,
                PresenceHeartbeatRequest {
                    file_id: Some(file_a),
                    activity: PresenceActivity::Editing,
                    cursor_offset: Some(42),
                    selection_end: Some(48),
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(hb1.status(), StatusCode::OK);
        let _: Result<PresenceHeartbeatResponse, ErrorWrapper<PresenceError>> =
            serde_json::from_slice(&hb1.bytes().await.unwrap()).unwrap();

        let ev1: PresenceEvent = travis_sse.next_json().await;
        match ev1 {
            PresenceEvent::Updated(PeerPresence {
                username,
                file_id,
                activity,
                cursor_offset,
                selection_end,
                ..
            }) => {
                assert_eq!(username, "parth");
                assert_eq!(file_id, file_a);
                assert_eq!(activity, PresenceActivity::Editing);
                assert_eq!(cursor_offset, Some(42));
                assert_eq!(selection_end, Some(48));
            }
            other => panic!("expected Updated on file_a, got {other:?}"),
        }

        // Parth moves to file_b -> replaces previous entry immediately.
        let hb2 = client
            .post(format!("{base}/presence-heartbeat"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(
                &parth_sk,
                PresenceHeartbeatRequest {
                    file_id: Some(file_b),
                    activity: PresenceActivity::Viewing,
                    cursor_offset: None,
                    selection_end: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(hb2.status(), StatusCode::OK);

        let ev2: PresenceEvent = travis_sse.next_json().await;
        match ev2 {
            PresenceEvent::Updated(PeerPresence { username, file_id, activity, .. }) => {
                assert_eq!(username, "parth");
                assert_eq!(file_id, file_b);
                assert_eq!(activity, PresenceActivity::Viewing);
            }
            other => panic!("expected Updated on file_b, got {other:?}"),
        }

        // A fresh subscriber snapshot contains ONLY 1 entry for parth (on file_b).
        let snap_resp = client
            .get(format!("{base}/presence-events"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(&parth_sk, PresenceEventsRequest {}))
            .send()
            .await
            .unwrap();
        let mut parth_sse = SseReader::new(snap_resp);
        let parth_snap: PresenceEvent = parth_sse.next_json().await;
        match parth_snap {
            PresenceEvent::Snapshot(list) => {
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].username, "parth");
                assert_eq!(list[0].file_id, file_b);
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }

        // Health reports 1 active peer.
        let health: HealthResponse = client
            .get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health.active_peers, 1);

        // Parth clears presence explicitly (`file_id: None`) -> Travis receives Removed.
        let hb3 = client
            .post(format!("{base}/presence-heartbeat"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(
                &parth_sk,
                PresenceHeartbeatRequest {
                    file_id: None,
                    activity: PresenceActivity::Viewing,
                    cursor_offset: None,
                    selection_end: None,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(hb3.status(), StatusCode::OK);

        let ev3: PresenceEvent = travis_sse.next_json().await;
        assert_eq!(ev3, PresenceEvent::Removed { username: "parth".into() });

        // Re-heartbeat then sweep TTL -> Travis receives Removed.
        let _ = client
            .post(format!("{base}/presence-heartbeat"))
            .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
            .body(sign_request_wrapper(
                &parth_sk,
                PresenceHeartbeatRequest {
                    file_id: Some(file_a),
                    activity: PresenceActivity::Viewing,
                    cursor_offset: None,
                    selection_end: None,
                },
            ))
            .send()
            .await
            .unwrap();
        let _ = travis_sse.next_json::<PresenceEvent>().await;

        hub.sweep_expired(get_time().0 + DEFAULT_PRESENCE_TTL_MS + 1_000, DEFAULT_PRESENCE_TTL_MS);
        let ev4: PresenceEvent = travis_sse.next_json().await;
        assert_eq!(ev4, PresenceEvent::Removed { username: "parth".into() });

        drop(parth_sse);
        server_handle.abort();
        let _ = std::fs::remove_file(&state_file);
    }

    #[tokio::test]
    async fn doc_history_append_dedup_summary_reload_and_sse() {
        let travis_sk = pubkey::generate_key();
        let parth_sk = pubkey::generate_key();
        let unknown_sk = pubkey::generate_key();
        let resolver = Arc::new(MapUsernameResolver::new(vec![
            (PublicKey::from_secret_key(&travis_sk), "travis"),
            (PublicKey::from_secret_key(&parth_sk), "parth"),
        ]));

        let state_file = temp_state_path("doc_history");
        let history_dir = doc_history_dir_for(&state_file);
        let hub = PresenceHub::new();
        let (addr, server_handle) =
            spawn_test_server(hub, state_file.clone(), resolver.clone(), DEFAULT_PRESENCE_TTL_MS);
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        let file_a = Uuid::new_v4();
        let file_b = Uuid::new_v4();
        let file_missing = Uuid::new_v4();

        // Unknown signer is rejected cleanly on all authenticated endpoints.
        let unauth_post = client
            .post(format!("{base}/dev/doc-history"))
            .body(sign_sidecar_request(
                &unknown_sk,
                DevDocHistoryAppendRequest {
                    file_id: file_a,
                    timestamp_ms: 1_000,
                    content_hash: "h1".into(),
                    payload_b64: "Y2lwaGVyMQ==".into(),
                    encrypted: true,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_post.status(), StatusCode::UNAUTHORIZED);

        let unauth_get = client
            .get(format!("{base}/dev/doc-history/{file_a}"))
            .body(sign_sidecar_request(&unknown_sk, DevDocHistoryGetRequest { file_id: file_a }))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_get.status(), StatusCode::UNAUTHORIZED);

        let unauth_sum = client
            .post(format!("{base}/dev/doc-history-summary"))
            .body(sign_sidecar_request(
                &unknown_sk,
                DevDocHistorySummaryRequest { file_ids: vec![file_a] },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_sum.status(), StatusCode::UNAUTHORIZED);

        // Parth opens SSE stream for doc history events.
        let sse_resp = client
            .get(format!("{base}/dev/doc-history-events"))
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), StatusCode::OK);
        let mut parth_sse = SseReader::new(sse_resp);

        // 1) Travis appends rev 1 to file_a.
        let resp1 = client
            .post(format!("{base}/dev/doc-history"))
            .body(sign_sidecar_request(
                &travis_sk,
                DevDocHistoryAppendRequest {
                    file_id: file_a,
                    timestamp_ms: 10_000,
                    content_hash: "hash-v1".into(),
                    payload_b64: "ZW5jLXYx".into(),
                    encrypted: true,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp1.status(), StatusCode::OK);
        let sum1: DevDocHistorySummary = resp1.json().await.unwrap();
        assert_eq!(sum1.seq, 1);
        assert_eq!(sum1.file_id, file_a);
        assert_eq!(sum1.author, "travis");
        assert_eq!(sum1.timestamp_ms, 10_000);
        assert_eq!(sum1.content_hash, "hash-v1");

        assert_eq!(
            parth_sse.next_json::<DevDocHistoryEvent>().await,
            DevDocHistoryEvent::Appended(sum1.clone())
        );

        // 2) Consecutive duplicate content_hash is deduped (returns seq 1, no SSE).
        let resp_dup = client
            .post(format!("{base}/dev/doc-history"))
            .body(sign_sidecar_request(
                &travis_sk,
                DevDocHistoryAppendRequest {
                    file_id: file_a,
                    timestamp_ms: 11_000,
                    content_hash: "hash-v1".into(),
                    payload_b64: "ZW5jLXYx".into(),
                    encrypted: true,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp_dup.status(), StatusCode::OK);
        let sum_dup: DevDocHistorySummary = resp_dup.json().await.unwrap();
        assert_eq!(sum_dup.seq, 1);

        // 3) Parth appends rev 2 -> seq 2 + SSE broadcast.
        let resp2 = client
            .post(format!("{base}/dev/doc-history"))
            .body(sign_sidecar_request(
                &parth_sk,
                DevDocHistoryAppendRequest {
                    file_id: file_a,
                    timestamp_ms: 20_000,
                    content_hash: "hash-v2".into(),
                    payload_b64: "ZW5jLXYy".into(),
                    encrypted: true,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let sum2: DevDocHistorySummary = resp2.json().await.unwrap();
        assert_eq!(sum2.seq, 2);
        assert_eq!(sum2.author, "parth");
        assert_eq!(
            parth_sse.next_json::<DevDocHistoryEvent>().await,
            DevDocHistoryEvent::Appended(sum2.clone())
        );

        // 4) Travis restores back to hash-v1 (non-consecutive) -> seq 3!
        let resp3 = client
            .post(format!("{base}/dev/doc-history"))
            .body(sign_sidecar_request(
                &travis_sk,
                DevDocHistoryAppendRequest {
                    file_id: file_a,
                    timestamp_ms: 30_000,
                    content_hash: "hash-v1".into(),
                    payload_b64: "ZW5jLXYxLXJlc3RvcmU=".into(),
                    encrypted: true,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp3.status(), StatusCode::OK);
        let sum3: DevDocHistorySummary = resp3.json().await.unwrap();
        assert_eq!(sum3.seq, 3);
        assert_eq!(sum3.author, "travis");
        assert_eq!(
            parth_sse.next_json::<DevDocHistoryEvent>().await,
            DevDocHistoryEvent::Appended(sum3.clone())
        );

        // 5) Append one entry to file_b.
        let resp_b = client
            .post(format!("{base}/dev/doc-history"))
            .body(sign_sidecar_request(
                &parth_sk,
                DevDocHistoryAppendRequest {
                    file_id: file_b,
                    timestamp_ms: 40_000,
                    content_hash: "hash-b1".into(),
                    payload_b64: "ZW5jLWIx".into(),
                    encrypted: true,
                },
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp_b.status(), StatusCode::OK);
        let sum_b: DevDocHistorySummary = resp_b.json().await.unwrap();
        assert_eq!(sum_b.seq, 1);
        assert_eq!(
            parth_sse.next_json::<DevDocHistoryEvent>().await,
            DevDocHistoryEvent::Appended(sum_b.clone())
        );

        // GET /dev/doc-history/:file_id returns ascending seq order.
        let entries: Vec<DevDocHistoryEntry> = client
            .get(format!("{base}/dev/doc-history/{file_a}"))
            .body(sign_sidecar_request(&parth_sk, DevDocHistoryGetRequest { file_id: file_a }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(entries[0].author, "travis");
        assert_eq!(entries[1].author, "parth");
        assert_eq!(entries[2].author, "travis");
        assert!(entries.iter().all(|e| e.encrypted));

        // Batch summary returns lightweight summaries for file_a & file_b only.
        let summaries: HashMap<Uuid, Vec<DevDocHistorySummary>> = client
            .post(format!("{base}/dev/doc-history-summary"))
            .body(sign_sidecar_request(
                &travis_sk,
                DevDocHistorySummaryRequest { file_ids: vec![file_a, file_b, file_missing] },
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[&file_a].len(), 3);
        assert_eq!(summaries[&file_b].len(), 1);
        assert!(!summaries.contains_key(&file_missing));

        // Health reflects 2 files with history.
        let health: HealthResponse = client
            .get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health.doc_history_files, 2);

        // Reloading DocHistoryStore from disk retains all entries & continues monotonic seq.
        let reloaded = DocHistoryStore::load(history_dir.clone());
        let reloaded_a = reloaded.get_file(file_a);
        assert_eq!(reloaded_a.len(), 3);
        assert_eq!(reloaded_a.last().unwrap().seq, 3);
        let sum4 = reloaded
            .append(
                DevDocHistoryAppendRequest {
                    file_id: file_a,
                    timestamp_ms: 50_000,
                    content_hash: "hash-v4".into(),
                    payload_b64: "ZW5jLXY0".into(),
                    encrypted: true,
                },
                "parth".into(),
                50_000,
            )
            .unwrap();
        assert_eq!(sum4.seq, 4);

        drop(parth_sse);
        server_handle.abort();
        let _ = std::fs::remove_file(&state_file);
        let _ = std::fs::remove_dir_all(&history_dir);
    }

    #[test]
    fn doc_history_store_caps_per_file_entries_and_preserves_monotonic_seq() {
        let state_file = temp_state_path("doc_history_cap");
        let history_dir = doc_history_dir_for(&state_file);
        let store = DocHistoryStore::load(history_dir.clone());
        let file_id = Uuid::new_v4();

        for i in 0..(MAX_DOC_HISTORY_PER_FILE + 15) {
            let sum = store
                .append(
                    DevDocHistoryAppendRequest {
                        file_id,
                        timestamp_ms: 1_000 + i as i64,
                        content_hash: format!("h-{i}"),
                        payload_b64: "AA==".into(),
                        encrypted: true,
                    },
                    "travis".into(),
                    1_000 + i as i64,
                )
                .unwrap();
            assert_eq!(sum.seq, (i + 1) as u64);
        }

        let entries = store.get_file(file_id);
        assert_eq!(entries.len(), MAX_DOC_HISTORY_PER_FILE);
        assert_eq!(entries.first().unwrap().seq, 16);
        assert_eq!(entries.last().unwrap().seq, (MAX_DOC_HISTORY_PER_FILE + 15) as u64);

        let _ = std::fs::remove_dir_all(&history_dir);
    }
}
