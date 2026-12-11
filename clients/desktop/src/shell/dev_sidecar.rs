//! Background client for the lightweight `dev_sidecar` service:
//! - Real signed presence heartbeats (`POST /presence-heartbeat`) and live SSE
//!   updates (`GET /presence-events`), strictly gated to shared files/folders.
//! - Temporary meta overlay sync (`POST /dev/meta-overlay` + `GET /dev/meta-overlay-events`)
//!   so folder colors and archive flags stay synced across dogfooding vaults
//!   without touching production `api.prod.lockbook.net` sync.
//!
//! All network IO runs off the UI thread on a dedicated tokio runtime; incoming
//! events wake the UI immediately via `ctx.request_repaint()`.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use lb::Uuid;
use lb::model::account::Account;
use lb::model::api::{
    PeerPresence, PresenceActivity, PresenceEvent, PresenceEventsRequest,
    PresenceHeartbeatRequest, Request, RequestWrapper,
};
use lb::model::clock::get_time;
use lb::model::crypto::ECSigned;
use lb::model::file::FileColor;
use lb::model::pubkey;
use lb::model::wire::{WIRE_FORMAT_HEADER, WireFormat};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::mpsc as tokio_mpsc;
use workspace_rs::file_cache::FilesExt;

const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const CURSOR_DEBOUNCE: Duration = Duration::from_millis(250);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
pub const EDITING_HOLD: Duration = Duration::from_secs(4);
const SSE_READ_TIMEOUT: Duration = Duration::from_secs(45);

/// Per-file temporary overlay state mirrored from `dev_sidecar`.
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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SignedSidecarRequest<T> {
    signed_request: ECSigned<T>,
    client_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevMetaOverlayEvent {
    Snapshot(HashMap<Uuid, DevMetaOverlay>),
    Updated { file_id: Uuid, overlay: DevMetaOverlay },
}

/// One stored document history snapshot entry returned by `GET /dev/doc-history/:file_id`.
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

/// Lightweight document history summary (no payload) returned by `POST /dev/doc-history-summary`
/// and `GET /dev/doc-history-events`.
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

/// Live connection status surfaced quietly in Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SidecarStatus {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

impl SidecarStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Disconnected => "Off".to_string(),
            Self::Connecting => "Connecting…".to_string(),
            Self::Connected => "Connected".to_string(),
            Self::Error(e) => format!("Reconnecting ({e})"),
        }
    }
}

/// Client-side store of live collaborator presence (excluding self).
///
/// Enforces at most one active location per collaborator (`username`) and filters
/// reads strictly to `file_id`s present in the local `FileCache`.
#[derive(Clone, Debug, Default)]
pub struct PresenceStore {
    self_username: String,
    peers: HashMap<String, PeerPresence>,
}

impl PresenceStore {
    pub fn set_self_username(&mut self, username: impl Into<String>) {
        let me = username.into();
        if self.self_username != me {
            self.peers.remove(&me);
            self.self_username = me;
        }
    }

    pub fn clear(&mut self) {
        self.peers.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn apply_event(&mut self, ev: PresenceEvent) {
        match ev {
            PresenceEvent::Snapshot(list) => {
                self.peers.clear();
                for peer in list {
                    if peer.username != self.self_username {
                        self.peers.insert(peer.username.clone(), peer);
                    }
                }
            }
            PresenceEvent::Updated(peer) => {
                if peer.username != self.self_username {
                    self.peers.insert(peer.username.clone(), peer);
                }
            }
            PresenceEvent::Removed { username } => {
                self.peers.remove(&username);
            }
        }
    }

    /// Live peers currently on `file_id` (only when `file_id` exists in `files`),
    /// sorted deterministically by username.
    pub fn peers_on_file(&self, files: &impl FilesExt, file_id: Uuid) -> Vec<&PeerPresence> {
        if files.get_by_id(file_id).is_none() {
            return Vec::new();
        }
        let mut out: Vec<&PeerPresence> = self
            .peers
            .values()
            .filter(|p| p.file_id == file_id)
            .collect();
        out.sort_by(|a, b| a.username.cmp(&b.username));
        out
    }

    /// Live peers currently on `folder_id` itself OR any descendant under it
    /// (used for collapsed folder rollups, pins, and subfolder chips), sorted by username.
    pub fn peers_under_folder(&self, files: &impl FilesExt, folder_id: Uuid) -> Vec<&PeerPresence> {
        if files.get_by_id(folder_id).is_none() {
            return Vec::new();
        }
        let mut out: Vec<&PeerPresence> = self
            .peers
            .values()
            .filter(|p| {
                if files.get_by_id(p.file_id).is_none() {
                    return false;
                }
                if p.file_id == folder_id {
                    return true;
                }
                is_descendant_of(files, p.file_id, folder_id)
            })
            .collect();
        out.sort_by(|a, b| a.username.cmp(&b.username));
        out
    }

    /// Privacy gate: true iff `file_id` itself OR any ancestor folder up to root
    /// has non-empty `shares`. Private unshared notes NEVER emit heartbeats.
    pub fn is_file_shared(files: &impl FilesExt, file_id: Uuid) -> bool {
        let mut cur = file_id;
        for _ in 0..256 {
            let Some(f) = files.get_by_id(cur) else {
                return false;
            };
            if !f.shares.is_empty() {
                return true;
            }
            if f.parent == f.id {
                break;
            }
            cur = f.parent;
        }
        false
    }
}

fn is_descendant_of(files: &impl FilesExt, id: Uuid, ancestor: Uuid) -> bool {
    let mut cur = id;
    for _ in 0..256 {
        let Some(f) = files.get_by_id(cur) else {
            return false;
        };
        if f.parent == ancestor {
            return true;
        }
        if f.parent == f.id {
            return false;
        }
        cur = f.parent;
    }
    false
}

/// Desired presence state sampled on a UI frame (already privacy-gated).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalPresenceSample {
    pub file_id: Uuid,
    pub activity: PresenceActivity,
    pub cursor_offset: Option<usize>,
    pub selection_end: Option<usize>,
}

/// Debounce + keepalive + shared→private clear scheduler for outgoing heartbeats.
#[derive(Default)]
struct HeartbeatScheduler {
    last_sent: Option<LocalPresenceSample>,
    last_sent_at: Option<Instant>,
    pending_cursor: Option<(LocalPresenceSample, Instant)>,
}

impl HeartbeatScheduler {
    /// Decide whether a heartbeat should be emitted at `now`, plus an optional
    /// repaint delay so debounced cursor updates and keepalives wake reliably.
    fn tick(
        &mut self, sample: Option<LocalPresenceSample>, now: Instant,
    ) -> (Option<PresenceHeartbeatRequest>, Option<Duration>) {
        match sample {
            None => {
                self.pending_cursor = None;
                if self.last_sent.take().is_some() {
                    self.last_sent_at = Some(now);
                    return (
                        Some(PresenceHeartbeatRequest {
                            file_id: None,
                            activity: PresenceActivity::Viewing,
                            cursor_offset: None,
                            selection_end: None,
                        }),
                        None,
                    );
                }
                (None, None)
            }
            Some(cur) => {
                let immediate = match self.last_sent {
                    None => true,
                    Some(prev) => prev.file_id != cur.file_id || prev.activity != cur.activity,
                };
                if immediate {
                    self.last_sent = Some(cur);
                    self.last_sent_at = Some(now);
                    self.pending_cursor = None;
                    return (Some(to_heartbeat(cur)), Some(KEEPALIVE_INTERVAL));
                }

                let prev = self.last_sent.unwrap();
                let cursor_changed = prev.cursor_offset != cur.cursor_offset
                    || prev.selection_end != cur.selection_end;
                if cursor_changed {
                    let started = match self.pending_cursor {
                        Some((_, t0)) => t0,
                        None => now,
                    };
                    self.pending_cursor = Some((cur, started));
                    let elapsed = now.saturating_duration_since(started);
                    if elapsed >= CURSOR_DEBOUNCE {
                        self.last_sent = Some(cur);
                        self.last_sent_at = Some(now);
                        self.pending_cursor = None;
                        return (Some(to_heartbeat(cur)), Some(KEEPALIVE_INTERVAL));
                    }
                    return (None, Some(CURSOR_DEBOUNCE.saturating_sub(elapsed)));
                }

                self.pending_cursor = None;
                let since_last = self
                    .last_sent_at
                    .map(|t| now.saturating_duration_since(t))
                    .unwrap_or(KEEPALIVE_INTERVAL);
                if since_last >= KEEPALIVE_INTERVAL {
                    self.last_sent = Some(cur);
                    self.last_sent_at = Some(now);
                    return (Some(to_heartbeat(cur)), Some(KEEPALIVE_INTERVAL));
                }
                (None, Some(KEEPALIVE_INTERVAL.saturating_sub(since_last)))
            }
        }
    }
}

fn to_heartbeat(sample: LocalPresenceSample) -> PresenceHeartbeatRequest {
    PresenceHeartbeatRequest {
        file_id: Some(sample.file_id),
        activity: sample.activity,
        cursor_offset: sample.cursor_offset,
        selection_end: sample.selection_end,
    }
}

enum SidecarCommand {
    Heartbeat(PresenceHeartbeatRequest),
    OverlayUpdate(DevMetaOverlayUpdateRequest),
    DocHistoryAppend(DevDocHistoryAppendRequest),
    Shutdown,
}

pub enum SidecarEvent {
    Status(SidecarStatus),
    Presence(PresenceEvent),
    OverlaySnapshot(HashMap<Uuid, DevMetaOverlay>),
    OverlayUpdated { file_id: Uuid, overlay: DevMetaOverlay },
    DocHistoryAppended(DevDocHistorySummary),
}

/// Cloneable connection handle for off-thread document history HTTP queries
/// (`GET /dev/doc-history/:file_id` and `POST /dev/doc-history-summary`).
#[derive(Clone)]
pub struct SidecarHistoryRemote {
    pub base_url: String,
    pub account: Account,
}

impl SidecarHistoryRemote {
    /// Fetch all encrypted document history entries for a single shared file (off-thread only).
    pub fn fetch_file_history(&self, file_id: Uuid) -> Result<Vec<DevDocHistoryEntry>, String> {
        let body = sign_sidecar_json(&self.account, DevDocHistoryGetRequest { file_id })?;
        let url = format!("{}/dev/doc-history/{file_id}", self.base_url);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio runtime: {e}"))?;
        rt.block_on(async move {
            let http = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(5))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = http
                .get(&url)
                .header("Content-Type", "application/json")
                .body(body)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            resp.json::<Vec<DevDocHistoryEntry>>()
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Fetch lightweight history summaries (no payloads) for a batch of shared file IDs (off-thread only).
    pub fn fetch_batch_summaries(
        &self, file_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<DevDocHistorySummary>>, String> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let body = sign_sidecar_json(
            &self.account,
            DevDocHistorySummaryRequest { file_ids: file_ids.to_vec() },
        )?;
        let url = format!("{}/dev/doc-history-summary", self.base_url);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio runtime: {e}"))?;
        rt.block_on(async move {
            let http = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(5))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = http
                .post(&url)
                .header("Content-Type", "application/json")
                .body(body)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            resp.json::<HashMap<Uuid, Vec<DevDocHistorySummary>>>()
                .await
                .map_err(|e| e.to_string())
        })
    }
}

/// Handle to the background `dev_sidecar` worker thread.
pub struct DevSidecarClient {
    url: String,
    account: Account,
    cmd_tx: tokio_mpsc::UnboundedSender<SidecarCommand>,
    ev_rx: mpsc::Receiver<SidecarEvent>,
    pub status: SidecarStatus,
    scheduler: HeartbeatScheduler,
}

impl DevSidecarClient {
    pub fn start(url: String, account: Account, ctx: egui::Context) -> Self {
        let base_url = url.trim().trim_end_matches('/').to_string();
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::channel();

        let worker_url = base_url.clone();
        let worker_account = account.clone();
        let _ = std::thread::Builder::new()
            .name("dev-sidecar".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ev_tx.send(SidecarEvent::Status(SidecarStatus::Error(
                            err.to_string(),
                        )));
                        ctx.request_repaint();
                        return;
                    }
                };
                rt.block_on(run_worker(worker_url, worker_account, ctx, cmd_rx, ev_tx));
            });

        Self {
            url: base_url,
            account,
            cmd_tx,
            ev_rx,
            status: SidecarStatus::Connecting,
            scheduler: HeartbeatScheduler::default(),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Returns a remote query handle when the sidecar connection is live.
    pub fn history_remote(&self) -> Option<SidecarHistoryRemote> {
        if self.status == SidecarStatus::Connected {
            Some(SidecarHistoryRemote {
                base_url: self.url.clone(),
                account: self.account.clone(),
            })
        } else {
            None
        }
    }

    pub fn drain_events(&mut self) -> Vec<SidecarEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.ev_rx.try_recv() {
            if let SidecarEvent::Status(ref st) = ev {
                self.status = st.clone();
            }
            out.push(ev);
        }
        out
    }

    pub fn send_overlay_update(&self, req: DevMetaOverlayUpdateRequest) {
        let _ = self.cmd_tx.send(SidecarCommand::OverlayUpdate(req));
    }

    pub fn send_doc_history_append(&self, req: DevDocHistoryAppendRequest) {
        let _ = self.cmd_tx.send(SidecarCommand::DocHistoryAppend(req));
    }

    /// Evaluate the current privacy-gated presence sample and enqueue a heartbeat
    /// if due. Returns an optional wake delay for debounce / keepalive timers.
    pub fn tick_heartbeat(
        &mut self, sample: Option<LocalPresenceSample>, now: Instant,
    ) -> Option<Duration> {
        let (hb, wake) = self.scheduler.tick(sample, now);
        if let Some(req) = hb {
            let _ = self.cmd_tx.send(SidecarCommand::Heartbeat(req));
        }
        wake
    }
}

impl Drop for DevSidecarClient {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SidecarCommand::Shutdown);
    }
}

fn sign_request_json<T: Request>(account: &Account, req: T) -> Result<Vec<u8>, String> {
    let signed_request = pubkey::sign(&account.private_key, &account.public_key(), req, get_time)
        .map_err(|e| format!("sign failed: {e:?}"))?;
    let wrapper = RequestWrapper {
        signed_request,
        client_version: CLIENT_VERSION.to_string(),
    };
    WireFormat::Json
        .serialize(&wrapper)
        .map_err(|e| format!("serialize failed: {e}"))
}

fn sign_sidecar_json<T: Serialize>(account: &Account, req: T) -> Result<Vec<u8>, String> {
    let signed_request = pubkey::sign(&account.private_key, &account.public_key(), req, get_time)
        .map_err(|e| format!("sign failed: {e:?}"))?;
    serde_json::to_vec(&SignedSidecarRequest {
        signed_request,
        client_version: CLIENT_VERSION.to_string(),
    })
    .map_err(|e| format!("serialize failed: {e}"))
}

fn sign_overlay_json(
    account: &Account, req: DevMetaOverlayUpdateRequest,
) -> Result<Vec<u8>, String> {
    sign_sidecar_json(account, req)
}

async fn run_worker(
    base_url: String, account: Account, ctx: egui::Context,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<SidecarCommand>, ev_tx: mpsc::Sender<SidecarEvent>,
) {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default();

    let (stop_tx, _) = tokio::sync::broadcast::channel::<()>(1);

    // Task 1: Presence SSE stream (auto-reconnect with bounded backoff).
    let presence_task = {
        let http = http.clone();
        let base_url = base_url.clone();
        let account = account.clone();
        let ctx = ctx.clone();
        let ev_tx = ev_tx.clone();
        let mut stop_rx = stop_tx.subscribe();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                let _ = ev_tx.send(SidecarEvent::Status(SidecarStatus::Connecting));
                ctx.request_repaint();

                let body = match sign_request_json(&account, PresenceEventsRequest {}) {
                    Ok(b) => b,
                    Err(err) => {
                        let _ = ev_tx.send(SidecarEvent::Status(SidecarStatus::Error(err)));
                        ctx.request_repaint();
                        return;
                    }
                };
                let url = format!("{base_url}{}", PresenceEventsRequest::ROUTE);
                let connect = http
                    .get(&url)
                    .header("Accept-Version", CLIENT_VERSION)
                    .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
                    .body(body)
                    .send();

                let resp = tokio::select! {
                    _ = stop_rx.recv() => return,
                    res = connect => res,
                };

                match resp {
                    Ok(resp) if resp.status().is_success() => {
                        backoff = Duration::from_secs(1);
                        let _ = ev_tx.send(SidecarEvent::Status(SidecarStatus::Connected));
                        ctx.request_repaint();

                        let mut stream = resp.bytes_stream();
                        let mut buf = Vec::new();
                        loop {
                            let next = tokio::select! {
                                _ = stop_rx.recv() => return,
                                chunk = tokio::time::timeout(SSE_READ_TIMEOUT, stream.next()) => chunk,
                            };
                            match next {
                                Ok(Some(Ok(bytes))) => {
                                    buf.extend_from_slice(&bytes);
                                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                                        let line: Vec<u8> = buf.drain(..=pos).collect();
                                        if let Some(rest) = line.strip_prefix(b"data:") {
                                            if let Ok(ev) =
                                                serde_json::from_slice::<PresenceEvent>(rest)
                                            {
                                                let _ = ev_tx.send(SidecarEvent::Presence(ev));
                                                ctx.request_repaint();
                                            }
                                        }
                                    }
                                }
                                _ => break,
                            }
                        }
                    }
                    Ok(resp) => {
                        let _ = ev_tx.send(SidecarEvent::Status(SidecarStatus::Error(format!(
                            "HTTP {}",
                            resp.status().as_u16()
                        ))));
                        ctx.request_repaint();
                    }
                    Err(err) => {
                        let _ = ev_tx.send(SidecarEvent::Status(SidecarStatus::Error(
                            short_err(&err),
                        )));
                        ctx.request_repaint();
                    }
                }

                tokio::select! {
                    _ = stop_rx.recv() => return,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        })
    };

    // Task 2: Meta overlay SSE stream (auto-reconnect with bounded backoff).
    let overlay_task = {
        let http = http.clone();
        let base_url = base_url.clone();
        let ctx = ctx.clone();
        let ev_tx = ev_tx.clone();
        let mut stop_rx = stop_tx.subscribe();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                let url = format!("{base_url}/dev/meta-overlay-events");
                let connect = http.get(&url).send();
                let resp = tokio::select! {
                    _ = stop_rx.recv() => return,
                    res = connect => res,
                };
                if let Ok(resp) = resp {
                    if resp.status().is_success() {
                        backoff = Duration::from_secs(1);
                        let mut stream = resp.bytes_stream();
                        let mut buf = Vec::new();
                        loop {
                            let next = tokio::select! {
                                _ = stop_rx.recv() => return,
                                chunk = tokio::time::timeout(SSE_READ_TIMEOUT, stream.next()) => chunk,
                            };
                            match next {
                                Ok(Some(Ok(bytes))) => {
                                    buf.extend_from_slice(&bytes);
                                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                                        let line: Vec<u8> = buf.drain(..=pos).collect();
                                        if let Some(rest) = line.strip_prefix(b"data:") {
                                            if let Ok(ev) =
                                                serde_json::from_slice::<DevMetaOverlayEvent>(rest)
                                            {
                                                let mapped = match ev {
                                                    DevMetaOverlayEvent::Snapshot(map) => {
                                                        SidecarEvent::OverlaySnapshot(map)
                                                    }
                                                    DevMetaOverlayEvent::Updated {
                                                        file_id,
                                                        overlay,
                                                    } => SidecarEvent::OverlayUpdated {
                                                        file_id,
                                                        overlay,
                                                    },
                                                };
                                                let _ = ev_tx.send(mapped);
                                                ctx.request_repaint();
                                            }
                                        }
                                    }
                                }
                                _ => break,
                            }
                        }
                    }
                }
                tokio::select! {
                    _ = stop_rx.recv() => return,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        })
    };

    // Task 3: Document history SSE stream (auto-reconnect with bounded backoff).
    let doc_history_sse_task = {
        let http = http.clone();
        let base_url = base_url.clone();
        let ctx = ctx.clone();
        let ev_tx = ev_tx.clone();
        let mut stop_rx = stop_tx.subscribe();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                let url = format!("{base_url}/dev/doc-history-events");
                let connect = http.get(&url).send();
                let resp = tokio::select! {
                    _ = stop_rx.recv() => return,
                    res = connect => res,
                };
                if let Ok(resp) = resp {
                    if resp.status().is_success() {
                        backoff = Duration::from_secs(1);
                        let mut stream = resp.bytes_stream();
                        let mut buf = Vec::new();
                        loop {
                            let next = tokio::select! {
                                _ = stop_rx.recv() => return,
                                chunk = tokio::time::timeout(SSE_READ_TIMEOUT, stream.next()) => chunk,
                            };
                            match next {
                                Ok(Some(Ok(bytes))) => {
                                    buf.extend_from_slice(&bytes);
                                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                                        let line: Vec<u8> = buf.drain(..=pos).collect();
                                        if let Some(rest) = line.strip_prefix(b"data:") {
                                            if let Ok(DevDocHistoryEvent::Appended(summary)) =
                                                serde_json::from_slice::<DevDocHistoryEvent>(rest)
                                            {
                                                let _ = ev_tx.send(
                                                    SidecarEvent::DocHistoryAppended(summary),
                                                );
                                                ctx.request_repaint();
                                            }
                                        }
                                    }
                                }
                                _ => break,
                            }
                        }
                    }
                }
                tokio::select! {
                    _ = stop_rx.recv() => return,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        })
    };

    // Task 4: FIFO document history publisher so snapshot uploads never stall presence heartbeats.
    let (doc_push_tx, mut doc_push_rx) =
        tokio_mpsc::unbounded_channel::<DevDocHistoryAppendRequest>();
    let doc_history_push_task = {
        let http = http.clone();
        let base_url = base_url.clone();
        let account = account.clone();
        let mut stop_rx = stop_tx.subscribe();
        tokio::spawn(async move {
            loop {
                let req = tokio::select! {
                    _ = stop_rx.recv() => return,
                    item = doc_push_rx.recv() => match item {
                        Some(r) => r,
                        None => return,
                    },
                };
                if let Ok(body) = sign_sidecar_json(&account, req) {
                    let url = format!("{base_url}/dev/doc-history");
                    let _ = http
                        .post(&url)
                        .timeout(Duration::from_secs(10))
                        .header("Content-Type", "application/json")
                        .body(body)
                        .send()
                        .await;
                }
            }
        })
    };

    // Main worker loop: publish heartbeats, overlay updates, and forward doc history appends.
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            SidecarCommand::Heartbeat(req) => {
                if let Ok(body) = sign_request_json(&account, req) {
                    let url = format!("{base_url}{}", PresenceHeartbeatRequest::ROUTE);
                    let _ = http
                        .post(&url)
                        .timeout(Duration::from_secs(5))
                        .header("Accept-Version", CLIENT_VERSION)
                        .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
                        .body(body)
                        .send()
                        .await;
                }
            }
            SidecarCommand::OverlayUpdate(req) => {
                if let Ok(body) = sign_overlay_json(&account, req) {
                    let url = format!("{base_url}/dev/meta-overlay");
                    let _ = http
                        .post(&url)
                        .timeout(Duration::from_secs(5))
                        .header("Content-Type", "application/json")
                        .body(body)
                        .send()
                        .await;
                }
            }
            SidecarCommand::DocHistoryAppend(req) => {
                let _ = doc_push_tx.send(req);
            }
            SidecarCommand::Shutdown => {
                let clear = PresenceHeartbeatRequest {
                    file_id: None,
                    activity: PresenceActivity::Viewing,
                    cursor_offset: None,
                    selection_end: None,
                };
                if let Ok(body) = sign_request_json(&account, clear) {
                    let url = format!("{base_url}{}", PresenceHeartbeatRequest::ROUTE);
                    let _ = http
                        .post(&url)
                        .timeout(Duration::from_secs(1))
                        .header("Accept-Version", CLIENT_VERSION)
                        .header(WIRE_FORMAT_HEADER, WireFormat::Json.as_str())
                        .body(body)
                        .send()
                        .await;
                }
                break;
            }
        }
    }

    let _ = stop_tx.send(());
    presence_task.abort();
    overlay_task.abort();
    doc_history_sse_task.abort();
    doc_history_push_task.abort();
}

fn short_err(err: &reqwest::Error) -> String {
    if err.is_connect() {
        "unreachable".to_string()
    } else if err.is_timeout() {
        "timeout".to_string()
    } else {
        "offline".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb::model::file::{File, Share, ShareMode};
    use lb::model::file_metadata::FileType;

    fn mk_file(id: Uuid, parent: Uuid, name: &str, file_type: FileType, shared: bool) -> File {
        File {
            id,
            parent,
            name: name.to_string(),
            file_type,
            last_modified: 0,
            last_modified_by: "travis".to_string(),
            owner: "travis".to_string(),
            shares: if shared {
                vec![Share {
                    shared_by: "travis".to_string(),
                    shared_with: "parth".to_string(),
                    mode: ShareMode::Write,
                }]
            } else {
                Vec::new()
            },
            size_bytes: 0,
            color: None,
            is_archived: false,
        }
    }

    #[test]
    fn presence_store_enforces_single_entry_filters_unknown_and_rolls_up_folders() {
        let root = Uuid::new_v4();
        let eng = Uuid::new_v4();
        let sub = Uuid::new_v4();
        let note = Uuid::new_v4();
        let unknown = Uuid::new_v4();

        let files = vec![
            mk_file(root, root, "travis", FileType::Folder, false),
            mk_file(eng, root, "Engineering", FileType::Folder, true),
            mk_file(sub, eng, "Specs", FileType::Folder, false),
            mk_file(note, sub, "RFC.md", FileType::Document, false),
        ];

        assert!(!PresenceStore::is_file_shared(&files, root));
        assert!(PresenceStore::is_file_shared(&files, eng));
        assert!(PresenceStore::is_file_shared(&files, sub));
        assert!(PresenceStore::is_file_shared(&files, note));

        let mut store = PresenceStore::default();
        store.set_self_username("travis");

        // Self is excluded; unknown file_id is hidden on lookup.
        store.apply_event(PresenceEvent::Snapshot(vec![
            PeerPresence {
                username: "travis".into(),
                file_id: note,
                activity: PresenceActivity::Editing,
                cursor_offset: Some(1),
                selection_end: None,
                updated_at_ms: 100,
            },
            PeerPresence {
                username: "parth".into(),
                file_id: note,
                activity: PresenceActivity::Editing,
                cursor_offset: Some(5),
                selection_end: None,
                updated_at_ms: 100,
            },
            PeerPresence {
                username: "adam".into(),
                file_id: unknown,
                activity: PresenceActivity::Viewing,
                cursor_offset: None,
                selection_end: None,
                updated_at_ms: 100,
            },
        ]));

        assert_eq!(store.peers_on_file(&files, note).len(), 1);
        assert_eq!(store.peers_on_file(&files, note)[0].username, "parth");
        assert!(store.peers_on_file(&files, unknown).is_empty());

        // Collapsed parent folder rolls up descendants.
        let rolled = store.peers_under_folder(&files, eng);
        assert_eq!(rolled.len(), 1);
        assert_eq!(rolled[0].username, "parth");

        // Moving parth to `eng` removes them from `note` (one instance per collaborator).
        store.apply_event(PresenceEvent::Updated(PeerPresence {
            username: "parth".into(),
            file_id: eng,
            activity: PresenceActivity::Viewing,
            cursor_offset: None,
            selection_end: None,
            updated_at_ms: 200,
        }));
        assert!(store.peers_on_file(&files, note).is_empty());
        assert_eq!(store.peers_on_file(&files, eng).len(), 1);

        // Removing parth clears them everywhere.
        store.apply_event(PresenceEvent::Removed { username: "parth".into() });
        assert!(store.peers_under_folder(&files, eng).is_empty());
    }

    #[test]
    fn heartbeat_scheduler_respects_privacy_debounce_and_keepalive() {
        let mut sched = HeartbeatScheduler::default();
        let t0 = Instant::now();
        let shared = Uuid::new_v4();

        // Private file -> never emits while starting private.
        let (hb, _) = sched.tick(None, t0);
        assert!(hb.is_none());

        // Entering shared file -> emits immediately.
        let s1 = LocalPresenceSample {
            file_id: shared,
            activity: PresenceActivity::Viewing,
            cursor_offset: Some(10),
            selection_end: None,
        };
        let (hb, _) = sched.tick(Some(s1), t0);
        assert_eq!(hb.unwrap().file_id, Some(shared));

        // Cursor move within debounce window -> held.
        let s2 = LocalPresenceSample { cursor_offset: Some(14), ..s1 };
        let (hb, wake) = sched.tick(Some(s2), t0 + Duration::from_millis(50));
        assert!(hb.is_none());
        assert!(wake.is_some());

        // After 250ms debounce -> emits latest cursor offset.
        let (hb, _) = sched.tick(Some(s2), t0 + Duration::from_millis(310));
        assert_eq!(hb.unwrap().cursor_offset, Some(14));

        // Keepalive after 10s.
        let (hb, _) = sched.tick(Some(s2), t0 + Duration::from_secs(11));
        assert_eq!(hb.unwrap().file_id, Some(shared));

        // Switching to private file -> emits exactly ONE clear, then stays silent.
        let (hb, _) = sched.tick(None, t0 + Duration::from_secs(12));
        assert_eq!(hb.unwrap().file_id, None);
        let (hb, _) = sched.tick(None, t0 + Duration::from_secs(13));
        assert!(hb.is_none());
    }
}
