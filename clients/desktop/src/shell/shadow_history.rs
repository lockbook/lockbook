//! Local + E2EE sidecar shadow document history bridge.
//!
//! While dogfooding against `api.prod.lockbook.net` (v1 blobs only), this module
//! captures document snapshots strictly off the UI thread so `FA2` Activity,
//! `SC1` Video-Crop File History Diff, `B3` Info Popover, and Archived File Diffs
//! operate on real multi-revision, multi-author history without ever emitting v3
//! metadata or v3 document logs to production sync.
//!
//! ## Privacy boundary
//! - **Private files** (`!PresenceStore::is_file_shared(files, file_id)`): stored
//!   strictly locally under `<writeable_path>/shadow_history/<file_id>.jsonl`.
//!   Never uploaded to or queried from `dev_sidecar`.
//! - **Shared files** (`PresenceStore::is_file_shared(files, file_id)`): stored
//!   locally AND mirrored to `dev_sidecar` as AES-256-GCM ciphertext encrypted
//!   with the file's symmetric `AESKey` (`core.doc_key(file_id)`), with a keyed
//!   content hash so `dev_sidecar` sees neither plaintext nor unkeyed plaintext
//!   digests.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use lb::Uuid;
use lb::model::clock::get_time;
use lb::model::crypto::{AESEncrypted, AESKey};
use lb::model::symkey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};
use tracing::warn;
use workspace_rs::file_cache::FilesExt;

use crate::components::domain::file_history_view::reconstruct_all_snapshots;

use super::dev_sidecar::{
    DevDocHistoryAppendRequest, DevDocHistorySummary, PresenceStore, SidecarHistoryRemote,
};

/// Maximum number of local shadow revisions retained per document.
pub const MAX_SHADOW_ENTRIES_PER_FILE: usize = 500;
/// Skip shadow snapshotting for huge binary blobs (e.g. multi-MB media files).
pub const MAX_SHADOW_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
/// Timestamp proximity window for collapsing local + sidecar copies of the same save.
const DEDUP_WINDOW_MS: i64 = 5_000;

/// Compute lowercase hex SHA-256 digest of plaintext bytes (for local-only dedup).
pub fn content_hash(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

/// Compute a keyed lowercase hex SHA-256 digest using the file's symmetric `AESKey`
/// so `dev_sidecar` can deduplicate snapshots without learning unkeyed plaintext hashes.
pub fn keyed_content_hash(key: &AESKey, bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"lb-shadow-v1:");
    hasher.update(key);
    hasher.update(bytes);
    hex_digest(&hasher.finalize())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Encrypt raw document snapshot bytes with the file's symmetric `AESKey` using
/// Lockbook's AES-256-GCM primitive (`symkey::encrypt`).
///
/// Output is base64-encoded `[12-byte nonce][ciphertext + GCM tag]`.
pub fn encrypt_snapshot(key: &AESKey, plaintext: &[u8]) -> Result<String, String> {
    let encrypted = symkey::encrypt(key, &plaintext.to_vec())
        .map_err(|e| format!("snapshot encrypt failed: {e}"))?;
    let mut blob = Vec::with_capacity(encrypted.nonce.len() + encrypted.value.len());
    blob.extend_from_slice(&encrypted.nonce);
    blob.extend_from_slice(&encrypted.value);
    Ok(base64::encode(blob))
}

/// Decrypt a base64-encoded AES-256-GCM snapshot payload produced by [`encrypt_snapshot`].
pub fn decrypt_snapshot(key: &AESKey, payload_b64: &str) -> Result<Vec<u8>, String> {
    let blob =
        base64::decode(payload_b64).map_err(|e| format!("snapshot base64 decode failed: {e}"))?;
    if blob.len() < 12 {
        return Err("encrypted snapshot payload too short".to_string());
    }
    let (nonce, ciphertext) = blob.split_at(12);
    let encrypted = AESEncrypted::<Vec<u8>>::new(ciphertext, nonce);
    symkey::decrypt(key, &encrypted).map_err(|e| format!("snapshot decrypt failed: {e}"))
}

/// Build an encrypted `POST /dev/doc-history` payload ONLY when `is_shared` is true
/// and the file's `AESKey` is available.
///
/// Returns `None` for private files (strict privacy boundary) or when `key` is missing
/// (never uploads unencrypted plaintext).
pub fn prepare_sidecar_append_if_shared(
    is_shared: bool, file_id: Uuid, timestamp_ms: i64, bytes: &[u8], key: Option<&AESKey>,
) -> Option<(DevDocHistoryAppendRequest, String)> {
    if !is_shared {
        return None;
    }
    let key = key?;
    let payload_b64 = encrypt_snapshot(key, bytes).ok()?;
    let remote_hash = keyed_content_hash(key, bytes);
    Some((
        DevDocHistoryAppendRequest {
            file_id,
            timestamp_ms,
            content_hash: remote_hash.clone(),
            payload_b64,
            encrypted: true,
        },
        remote_hash,
    ))
}

/// Convenience wrapper applying [`PresenceStore::is_file_shared`] against `files`.
pub fn prepare_sidecar_append_for_file(
    files: &impl FilesExt, file_id: Uuid, timestamp_ms: i64, bytes: &[u8], key: Option<&AESKey>,
) -> Option<(DevDocHistoryAppendRequest, String)> {
    let is_shared = PresenceStore::is_file_shared(files, file_id);
    prepare_sidecar_append_if_shared(is_shared, file_id, timestamp_ms, bytes, key)
}

/// One locally persisted shadow revision entry in `<shadow_history>/<file_id>.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalShadowRecord {
    pub seq: u64,
    pub author: String,
    pub timestamp_ms: i64,
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_hash: Option<String>,
    pub payload_b64: String,
}

impl LocalShadowRecord {
    pub fn decode_bytes(&self) -> Option<Vec<u8>> {
        base64::decode(&self.payload_b64).ok()
    }
}

enum ShadowBackend {
    Disk(PathBuf),
    Memory(HashMap<Uuid, Vec<LocalShadowRecord>>),
}

/// Thread-safe local shadow history store (disk-backed JSONL per file, or in-memory for tests).
#[derive(Clone)]
pub struct ShadowHistoryStore {
    backend: Arc<Mutex<ShadowBackend>>,
}

impl ShadowHistoryStore {
    /// Open a disk-backed shadow history store under `dir`.
    pub fn open(dir: PathBuf) -> Self {
        Self { backend: Arc::new(Mutex::new(ShadowBackend::Disk(dir))) }
    }

    /// Create an isolated in-memory store (used when `writeable_path` is empty, e.g. headless tests).
    pub fn in_memory() -> Self {
        Self { backend: Arc::new(Mutex::new(ShadowBackend::Memory(HashMap::new()))) }
    }

    /// Resolve the shadow history directory from an initialized [`lb::blocking::Lb`].
    pub fn from_core(core: &lb::blocking::Lb) -> Self {
        let wp = core.get_config().writeable_path;
        if wp.trim().is_empty() {
            Self::in_memory()
        } else {
            Self::open(PathBuf::from(wp).join("shadow_history"))
        }
    }

    /// True if at least one local shadow record already exists for `file_id`.
    pub fn has_records(&self, file_id: Uuid) -> bool {
        let guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ShadowBackend::Disk(dir) => !read_disk_records(dir, file_id).is_empty(),
            ShadowBackend::Memory(map) => map.get(&file_id).is_some_and(|v| !v.is_empty()),
        }
    }

    /// Return the set of file IDs that currently have a local shadow history file/entry,
    /// using a single directory scan so batch queries skip non-existent files without
    /// thousands of per-file `open()` syscalls.
    pub fn existing_file_ids(&self) -> HashSet<Uuid> {
        let guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ShadowBackend::Disk(dir) => {
                let mut ids = HashSet::new();
                if let Ok(rd) = std::fs::read_dir(dir) {
                    for ent in rd.flatten() {
                        let path = ent.path();
                        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                            if let Some(id) = path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .and_then(|s| Uuid::parse_str(s).ok())
                            {
                                ids.insert(id);
                            }
                        }
                    }
                }
                ids
            }
            ShadowBackend::Memory(map) => map
                .iter()
                .filter_map(|(&id, v)| (!v.is_empty()).then_some(id))
                .collect(),
        }
    }

    /// Load all local shadow records for `file_id` in ascending `seq` order.
    pub fn load_records(&self, file_id: Uuid) -> Vec<LocalShadowRecord> {
        let guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ShadowBackend::Disk(dir) => read_disk_records(dir, file_id),
            ShadowBackend::Memory(map) => map.get(&file_id).cloned().unwrap_or_default(),
        }
    }

    /// Append a new snapshot for `file_id`, skipping consecutive identical `content_hash`.
    ///
    /// Returns `Ok(Some(record))` if a new entry was appended, or `Ok(None)` if deduplicated.
    pub fn append(
        &self, file_id: Uuid, author: String, timestamp_ms: i64, bytes: &[u8],
        remote_hash: Option<String>,
    ) -> Result<Option<LocalShadowRecord>, String> {
        let hash = content_hash(bytes);
        let mut guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *guard {
            ShadowBackend::Disk(dir) => {
                let mut records = read_disk_records(dir, file_id);
                if records.last().is_some_and(|r| r.content_hash == hash) {
                    return Ok(None);
                }
                let seq = records.last().map(|r| r.seq.saturating_add(1)).unwrap_or(1);
                let rec = LocalShadowRecord {
                    seq,
                    author,
                    timestamp_ms,
                    content_hash: hash,
                    remote_hash,
                    payload_b64: base64::encode(bytes),
                };
                records.push(rec.clone());
                if records.len() > MAX_SHADOW_ENTRIES_PER_FILE {
                    let drop_n = records.len() - MAX_SHADOW_ENTRIES_PER_FILE;
                    records.drain(..drop_n);
                }
                write_disk_records(dir, file_id, &records)?;
                Ok(Some(rec))
            }
            ShadowBackend::Memory(map) => {
                let records = map.entry(file_id).or_default();
                if records.last().is_some_and(|r| r.content_hash == hash) {
                    return Ok(None);
                }
                let seq = records.last().map(|r| r.seq.saturating_add(1)).unwrap_or(1);
                let rec = LocalShadowRecord {
                    seq,
                    author,
                    timestamp_ms,
                    content_hash: hash,
                    remote_hash,
                    payload_b64: base64::encode(bytes),
                };
                records.push(rec.clone());
                if records.len() > MAX_SHADOW_ENTRIES_PER_FILE {
                    let drop_n = records.len() - MAX_SHADOW_ENTRIES_PER_FILE;
                    records.drain(..drop_n);
                }
                Ok(Some(rec))
            }
        }
    }

    /// Seed an initial local baseline snapshot ONLY if `file_id` currently has no shadow records.
    pub fn seed_baseline_if_empty(
        &self, file_id: Uuid, author: String, timestamp_ms: i64, bytes: &[u8],
        remote_hash: Option<String>,
    ) -> Result<bool, String> {
        let mut guard = self.backend.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *guard {
            ShadowBackend::Disk(dir) => {
                if !read_disk_records(dir, file_id).is_empty() {
                    return Ok(false);
                }
                let rec = LocalShadowRecord {
                    seq: 1,
                    author,
                    timestamp_ms,
                    content_hash: content_hash(bytes),
                    remote_hash,
                    payload_b64: base64::encode(bytes),
                };
                write_disk_records(dir, file_id, &[rec])?;
                Ok(true)
            }
            ShadowBackend::Memory(map) => {
                let records = map.entry(file_id).or_default();
                if !records.is_empty() {
                    return Ok(false);
                }
                records.push(LocalShadowRecord {
                    seq: 1,
                    author,
                    timestamp_ms,
                    content_hash: content_hash(bytes),
                    remote_hash,
                    payload_b64: base64::encode(bytes),
                });
                Ok(true)
            }
        }
    }
}

fn record_path(dir: &Path, file_id: Uuid) -> PathBuf {
    dir.join(format!("{file_id}.jsonl"))
}

fn read_disk_records(dir: &Path, file_id: Uuid) -> Vec<LocalShadowRecord> {
    let path = record_path(dir, file_id);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut records: Vec<LocalShadowRecord> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<LocalShadowRecord>(line).ok())
        .collect();
    records.sort_by_key(|r| r.seq);
    if records.len() > MAX_SHADOW_ENTRIES_PER_FILE {
        let drop_n = records.len() - MAX_SHADOW_ENTRIES_PER_FILE;
        records.drain(..drop_n);
    }
    records
}

fn write_disk_records(
    dir: &Path, file_id: Uuid, records: &[LocalShadowRecord],
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create shadow_history dir: {e}"))?;
    let path = record_path(dir, file_id);
    let mut buf = Vec::new();
    for rec in records {
        serde_json::to_writer(&mut buf, rec).map_err(|e| e.to_string())?;
        buf.push(b'\n');
    }
    let tmp = path.with_extension("jsonl.tmp");
    std::fs::write(&tmp, &buf).map_err(|e| format!("write shadow tmp: {e}"))?;
    #[cfg(windows)]
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename shadow tmp: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Off-Thread Background Recorder Worker
// ---------------------------------------------------------------------------

enum RecorderCmd {
    DocumentWritten {
        file_id: Uuid,
        is_local_user: bool,
        author: String,
        timestamp_ms: i64,
        is_shared: bool,
    },
    SeedBaseline {
        file_id: Uuid,
        author: String,
        timestamp_ms: i64,
        is_shared: bool,
    },
    Shutdown,
}

/// Completed shadow record notification sent back to `ShellApp`.
pub struct ShadowRecordedEvent {
    pub file_id: Uuid,
    /// Present ONLY for locally authored saves on shared files (already AES-256-GCM encrypted).
    pub sidecar_append: Option<DevDocHistoryAppendRequest>,
}

/// Dedicated off-thread worker that snapshots document saves into [`ShadowHistoryStore`]
/// and prepares encrypted sidecar mirror requests for shared files.
pub struct ShadowHistoryRecorder {
    tx: mpsc::Sender<RecorderCmd>,
    done_rx: mpsc::Receiver<ShadowRecordedEvent>,
}

impl ShadowHistoryRecorder {
    pub fn start(
        core: lb::blocking::Lb, store: ShadowHistoryStore, ctx: egui::Context,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("shadow-history-recorder".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        RecorderCmd::DocumentWritten {
                            file_id,
                            is_local_user,
                            author,
                            timestamp_ms,
                            is_shared,
                        } => {
                            // Native v3 documents record every edit directly in their per-document
                            // log (and sync/fetch chunks via `doc_history`), so skip shadow and
                            // sidecar snapshotting to avoid redundant IO during live 150ms edits.
                            if core.is_v3(file_id).unwrap_or(false) {
                                continue;
                            }
                            let bytes = match core.read_document(file_id) {
                                Ok(b) if b.len() <= MAX_SHADOW_SNAPSHOT_BYTES => b,
                                _ => continue,
                            };

                            let (resolved_author, resolved_ts) = if is_local_user {
                                let ts = if timestamp_ms > 0 { timestamp_ms } else { get_time().0 };
                                (author, ts)
                            } else {
                                // Sync pull: fetch fresh metadata off-thread for accurate author & time.
                                match core.get_file_by_id(file_id) {
                                    Ok(f) => {
                                        let a = if !f.last_modified_by.trim().is_empty() {
                                            f.last_modified_by
                                        } else {
                                            author
                                        };
                                        let ts = if f.last_modified > 0 {
                                            f.last_modified as i64
                                        } else if timestamp_ms > 0 {
                                            timestamp_ms
                                        } else {
                                            get_time().0
                                        };
                                        (a, ts)
                                    }
                                    Err(_) => {
                                        let ts = if timestamp_ms > 0 {
                                            timestamp_ms
                                        } else {
                                            get_time().0
                                        };
                                        (author, ts)
                                    }
                                }
                            };

                            let key = if is_shared { core.doc_key(file_id).ok() } else { None };
                            let (sidecar_append, remote_hash) = if is_local_user {
                                match prepare_sidecar_append_if_shared(
                                    is_shared,
                                    file_id,
                                    resolved_ts,
                                    &bytes,
                                    key.as_ref(),
                                ) {
                                    Some((req, rhash)) => (Some(req), Some(rhash)),
                                    None => (None, None),
                                }
                            } else {
                                // Sync pulls are never re-uploaded under our PublicKey,
                                // but computing remote_hash lets unified dedup match sidecar entries.
                                let rhash = key.as_ref().map(|k| keyed_content_hash(k, &bytes));
                                (None, rhash)
                            };

                            match store.append(
                                file_id,
                                resolved_author,
                                resolved_ts,
                                &bytes,
                                remote_hash,
                            ) {
                                Ok(Some(_)) => {
                                    let _ = done_tx.send(ShadowRecordedEvent {
                                        file_id,
                                        sidecar_append,
                                    });
                                    ctx.request_repaint();
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    warn!(?file_id, %err, "failed to persist local shadow history");
                                }
                            }
                        }
                        RecorderCmd::SeedBaseline { file_id, author, timestamp_ms, is_shared } => {
                            if store.has_records(file_id) || core.is_v3(file_id).unwrap_or(false) {
                                continue;
                            }
                            let bytes = match core.read_document(file_id) {
                                Ok(b) if b.len() <= MAX_SHADOW_SNAPSHOT_BYTES => b,
                                _ => continue,
                            };
                            let remote_hash = if is_shared {
                                core.doc_key(file_id)
                                    .ok()
                                    .map(|k| keyed_content_hash(&k, &bytes))
                            } else {
                                None
                            };
                            let ts = if timestamp_ms > 0 { timestamp_ms } else { get_time().0 };
                            if let Ok(true) = store.seed_baseline_if_empty(
                                file_id,
                                author,
                                ts,
                                &bytes,
                                remote_hash,
                            ) {
                                let _ = done_tx.send(ShadowRecordedEvent {
                                    file_id,
                                    sidecar_append: None,
                                });
                                ctx.request_repaint();
                            }
                        }
                        RecorderCmd::Shutdown => break,
                    }
                }
            });
        Self { tx, done_rx }
    }

    pub fn enqueue_document_written(
        &self, file_id: Uuid, is_local_user: bool, author: String, timestamp_ms: i64,
        is_shared: bool,
    ) {
        let _ = self.tx.send(RecorderCmd::DocumentWritten {
            file_id,
            is_local_user,
            author,
            timestamp_ms,
            is_shared,
        });
    }

    pub fn enqueue_seed_baseline(
        &self, file_id: Uuid, author: String, timestamp_ms: i64, is_shared: bool,
    ) {
        let _ = self.tx.send(RecorderCmd::SeedBaseline {
            file_id,
            author,
            timestamp_ms,
            is_shared,
        });
    }

    pub fn drain_recorded(&self) -> Vec<ShadowRecordedEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.done_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for ShadowHistoryRecorder {
    fn drop(&mut self) {
        let _ = self.tx.send(RecorderCmd::Shutdown);
    }
}

// ---------------------------------------------------------------------------
// Unified History Readers (Native v3 + Local Shadow + Encrypted Sidecar)
// ---------------------------------------------------------------------------

/// One merged, decrypted revision snapshot with stable 1-based `seq`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedRevision {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub author: String,
    pub bytes: Vec<u8>,
    pub content_hash: String,
}

/// One lightweight merged history summary point (no full bytes) with stable 1-based `seq`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedHistorySummary {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub author: String,
    pub content_hash: String,
    pub lines_added: usize,
    pub lines_removed: usize,
}

/// Raw summary input fed into [`merge_summaries`] before chronological sorting & dedup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawSummaryInput {
    pub timestamp_ms: i64,
    pub author: String,
    pub content_hash: String,
    pub remote_hash: Option<String>,
    pub lines_added: usize,
    pub lines_removed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SourcePriority {
    Native = 0,
    Remote = 1,
    Local = 2,
}

/// Merge native v3, local shadow, and decrypted remote sidecar revisions into a single
/// chronologically sorted, deduplicated sequence with stable 1-based `seq` numbers.
pub fn merge_revisions(
    native: Vec<UnifiedRevision>, local: Vec<UnifiedRevision>, remote: Vec<UnifiedRevision>,
) -> Vec<UnifiedRevision> {
    let mut tagged: Vec<(SourcePriority, usize, UnifiedRevision)> =
        Vec::with_capacity(native.len() + local.len() + remote.len());
    for (idx, r) in native.into_iter().enumerate() {
        tagged.push((SourcePriority::Native, idx, r));
    }
    for (idx, r) in remote.into_iter().enumerate() {
        tagged.push((SourcePriority::Remote, idx, r));
    }
    for (idx, r) in local.into_iter().enumerate() {
        tagged.push((SourcePriority::Local, idx, r));
    }

    tagged.sort_by(|a, b| {
        a.2.timestamp_ms
            .cmp(&b.2.timestamp_ms)
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.content_hash.cmp(&b.2.content_hash))
    });

    let mut out: Vec<UnifiedRevision> = Vec::with_capacity(tagged.len());
    for (_, _, rev) in tagged {
        let is_dup = out.last().is_some_and(|prev| {
            // Exact same timestamp + content, or consecutive identical content snapshot.
            (prev.timestamp_ms == rev.timestamp_ms && prev.content_hash == rev.content_hash)
                || (!rev.content_hash.is_empty() && prev.content_hash == rev.content_hash)
        });
        if is_dup {
            continue;
        }
        out.push(rev);
    }

    for (idx, rev) in out.iter_mut().enumerate() {
        rev.seq = (idx + 1) as u64;
    }
    out
}

/// Merge native v3, local shadow, and remote sidecar summaries into a chronologically sorted,
/// deduplicated sequence whose 1-based `seq` numbers align with [`merge_revisions`].
pub fn merge_summaries(
    native: Vec<RawSummaryInput>, local: Vec<RawSummaryInput>, remote: Vec<RawSummaryInput>,
) -> Vec<UnifiedHistorySummary> {
    struct Candidate {
        prio: SourcePriority,
        idx: usize,
        item: RawSummaryInput,
    }

    let mut tagged: Vec<Candidate> =
        Vec::with_capacity(native.len() + local.len() + remote.len());
    for (idx, item) in native.into_iter().enumerate() {
        tagged.push(Candidate { prio: SourcePriority::Native, idx, item });
    }
    for (idx, item) in remote.into_iter().enumerate() {
        tagged.push(Candidate { prio: SourcePriority::Remote, idx, item });
    }
    for (idx, item) in local.into_iter().enumerate() {
        tagged.push(Candidate { prio: SourcePriority::Local, idx, item });
    }

    tagged.sort_by(|a, b| {
        a.item
            .timestamp_ms
            .cmp(&b.item.timestamp_ms)
            .then_with(|| a.prio.cmp(&b.prio))
            .then_with(|| a.idx.cmp(&b.idx))
            .then_with(|| a.item.content_hash.cmp(&b.item.content_hash))
    });

    let mut kept: Vec<Candidate> = Vec::with_capacity(tagged.len());
    for cand in tagged {
        let is_dup = kept.last().is_some_and(|prev| {
            let same_plain_hash = !cand.item.content_hash.is_empty()
                && prev.item.content_hash == cand.item.content_hash;
            let same_remote_hash = match (&prev.item.remote_hash, &cand.item.remote_hash) {
                (Some(a), Some(b)) if !a.is_empty() => a == b,
                _ => false,
            };
            let cross_source_same_save = prev.prio != cand.prio
                && prev.item.author == cand.item.author
                && (prev.item.timestamp_ms - cand.item.timestamp_ms).abs() <= DEDUP_WINDOW_MS;
            same_plain_hash || same_remote_hash || cross_source_same_save
        });
        if is_dup {
            // Preserve local line-count metrics when a Remote entry won tie-break over Local.
            if let Some(prev) = kept.last_mut() {
                if prev.item.lines_added == 0 && prev.item.lines_removed == 0 {
                    prev.item.lines_added = cand.item.lines_added;
                    prev.item.lines_removed = cand.item.lines_removed;
                }
                if prev.item.remote_hash.is_none() {
                    prev.item.remote_hash = cand.item.remote_hash;
                }
            }
            continue;
        }
        kept.push(cand);
    }

    kept.into_iter()
        .enumerate()
        .map(|(idx, c)| UnifiedHistorySummary {
            seq: (idx + 1) as u64,
            timestamp_ms: c.item.timestamp_ms,
            author: c.item.author,
            content_hash: c.item.content_hash,
            lines_added: c.item.lines_added,
            lines_removed: c.item.lines_removed,
        })
        .collect()
}

/// Load full unified document revisions (native v3 + local shadow + decrypted sidecar for shared files).
///
/// Must ONLY be called off the UI thread.
pub fn load_unified_revisions(
    core: &lb::blocking::Lb, store: &ShadowHistoryStore, remote: Option<&SidecarHistoryRemote>,
    file_id: Uuid, is_shared: bool, fallback_author: &str,
) -> Vec<UnifiedRevision> {
    let mut native_revs = Vec::new();
    if let Ok(hist) = core.doc_history(file_id) {
        if !hist.entries.is_empty() {
            let snapshots = reconstruct_all_snapshots(&hist);
            for (replayed, bytes) in hist.entries.iter().zip(snapshots) {
                let author = if !replayed.name.trim().is_empty() {
                    replayed.name.clone()
                } else {
                    fallback_author.to_string()
                };
                let hash = content_hash(&bytes);
                native_revs.push(UnifiedRevision {
                    seq: replayed.entry.seq,
                    timestamp_ms: replayed.entry.version.timestamped_value.timestamp,
                    author,
                    bytes,
                    content_hash: hash,
                });
            }
        }
    }

    let local_revs: Vec<UnifiedRevision> = store
        .load_records(file_id)
        .into_iter()
        .filter_map(|rec| {
            let bytes = rec.decode_bytes()?;
            let hash = if rec.content_hash.is_empty() {
                content_hash(&bytes)
            } else {
                rec.content_hash
            };
            let author = if rec.author.trim().is_empty() {
                fallback_author.to_string()
            } else {
                rec.author
            };
            Some(UnifiedRevision {
                seq: rec.seq,
                timestamp_ms: rec.timestamp_ms,
                author,
                bytes,
                content_hash: hash,
            })
        })
        .collect();

    let is_v3 = core.is_v3(file_id).unwrap_or(false);
    // Privacy boundary: NEVER query `dev_sidecar` for private files, and let native v3
    // documents rely on their own synced per-document log (`doc_history` auto-fetches chunks).
    let mut remote_revs = Vec::new();
    if is_shared && !is_v3 {
        if let Some(remote_client) = remote {
            if let Ok(entries) = remote_client.fetch_file_history(file_id) {
                let file_key = core.doc_key(file_id).ok();
                for entry in entries {
                    let bytes = if entry.encrypted {
                        let Some(ref key) = file_key else {
                            continue;
                        };
                        match decrypt_snapshot(key, &entry.payload_b64) {
                            Ok(b) => b,
                            Err(err) => {
                                warn!(?file_id, seq = entry.seq, %err, "failed to decrypt sidecar history snapshot");
                                continue;
                            }
                        }
                    } else {
                        match base64::decode(&entry.payload_b64) {
                            Ok(b) => b,
                            Err(_) => continue,
                        }
                    };
                    let hash = content_hash(&bytes);
                    let author = if entry.author.trim().is_empty() {
                        fallback_author.to_string()
                    } else {
                        entry.author
                    };
                    remote_revs.push(UnifiedRevision {
                        seq: entry.seq,
                        timestamp_ms: entry.timestamp_ms,
                        author,
                        bytes,
                        content_hash: hash,
                    });
                }
            }
        }
    }

    merge_revisions(native_revs, local_revs, remote_revs)
}

/// Scan `<writeable_path>/documents_v3` once so batch history queries skip v1-only
/// documents without calling `core.doc_history(id)` (and acquiring DB transactions)
/// thousands of times. Returns `None` when `writeable_path` is empty (in-memory tests).
fn v3_history_file_ids(core: &lb::blocking::Lb) -> Option<HashSet<Uuid>> {
    let wp = core.get_config().writeable_path;
    if wp.trim().is_empty() {
        return None;
    }
    let dir = PathBuf::from(wp).join("documents_v3");
    let mut ids = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            if let Some(id) = ent
                .file_name()
                .to_str()
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                ids.insert(id);
            }
        }
    }
    Some(ids)
}

/// Load lightweight unified history summaries for a batch of documents (native v3 + local shadow
/// + ONE batched `POST /dev/doc-history-summary` call strictly for shared files).
///
/// Must ONLY be called off the UI thread.
pub fn load_unified_summaries(
    core: &lb::blocking::Lb, store: &ShadowHistoryStore, remote: Option<&SidecarHistoryRemote>,
    docs: &[(Uuid, bool, String)],
) -> HashMap<Uuid, Vec<UnifiedHistorySummary>> {
    // Privacy boundary: only shared file IDs are ever sent to `dev_sidecar`.
    let remote_map: HashMap<Uuid, Vec<DevDocHistorySummary>> = match remote {
        Some(remote_client) => {
            let shared_ids: Vec<Uuid> = docs
                .iter()
                .filter_map(|(id, is_shared, _)| is_shared.then_some(*id))
                .collect();
            if shared_ids.is_empty() {
                HashMap::new()
            } else {
                remote_client
                    .fetch_batch_summaries(&shared_ids)
                    .unwrap_or_default()
            }
        }
        None => HashMap::new(),
    };

    // Pre-scan local v3 and shadow directories once per batch so large v1 vaults
    // never do thousands of redundant DB/filesystem lookups.
    let v3_ids = v3_history_file_ids(core);
    let shadow_ids = store.existing_file_ids();

    let mut out = HashMap::new();
    for (file_id, is_shared, fallback_author) in docs {
        let has_v3 = v3_ids.as_ref().is_none_or(|set| set.contains(file_id));
        let has_shadow = shadow_ids.contains(file_id);
        let has_remote = *is_shared && remote_map.contains_key(file_id);
        if !has_v3 && !has_shadow && !has_remote {
            continue;
        }

        let mut native_inputs = Vec::new();
        if has_v3 {
            if let Ok(hist) = core.doc_history(*file_id) {
                if !hist.entries.is_empty() {
                    let snapshots = reconstruct_all_snapshots(&hist);
                    for (replayed, bytes) in hist.entries.iter().zip(snapshots) {
                        let author = if !replayed.name.trim().is_empty() {
                            replayed.name.clone()
                        } else {
                            fallback_author.clone()
                        };
                        let (added, removed) = count_v3_edit_lines(&replayed.edits);
                        native_inputs.push(RawSummaryInput {
                            timestamp_ms: replayed.entry.version.timestamped_value.timestamp,
                            author,
                            content_hash: content_hash(&bytes),
                            remote_hash: None,
                            lines_added: added,
                            lines_removed: removed,
                        });
                    }
                }
            }
        }

        let local_records = if has_shadow { store.load_records(*file_id) } else { Vec::new() };
        let mut local_inputs = Vec::with_capacity(local_records.len());
        let mut prev_text: Option<String> = None;
        for rec in local_records {
            let decoded_text = rec
                .decode_bytes()
                .and_then(|b| String::from_utf8(b).ok());
            let (added, removed) = match (&prev_text, &decoded_text) {
                (Some(old_t), Some(new_t)) => count_text_line_delta(old_t, new_t),
                (None, Some(new_t)) if !new_t.is_empty() => (new_t.lines().count(), 0),
                _ => (0, 0),
            };
            if decoded_text.is_some() {
                prev_text = decoded_text;
            }
            let author = if rec.author.trim().is_empty() {
                fallback_author.clone()
            } else {
                rec.author
            };
            local_inputs.push(RawSummaryInput {
                timestamp_ms: rec.timestamp_ms,
                author,
                content_hash: rec.content_hash,
                remote_hash: rec.remote_hash,
                lines_added: added,
                lines_removed: removed,
            });
        }

        let remote_inputs: Vec<RawSummaryInput> = if *is_shared {
            remote_map
                .get(file_id)
                .map(|list| {
                    list.iter()
                        .map(|s| {
                            let author = if s.author.trim().is_empty() {
                                fallback_author.clone()
                            } else {
                                s.author.clone()
                            };
                            RawSummaryInput {
                                timestamp_ms: s.timestamp_ms,
                                author,
                                content_hash: String::new(),
                                remote_hash: (!s.content_hash.is_empty())
                                    .then(|| s.content_hash.clone()),
                                lines_added: 0,
                                lines_removed: 0,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let merged = merge_summaries(native_inputs, local_inputs, remote_inputs);
        if !merged.is_empty() {
            out.insert(*file_id, merged);
        }
    }
    out
}

fn count_v3_edit_lines(edits: &[lb::io::documents::history::Edit]) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for edit in edits {
        if !edit.inserted.is_empty() {
            let nl = edit.inserted.iter().filter(|&&b| b == b'\n').count();
            added += nl.max(1);
        }
        if !edit.removed.is_empty() {
            let nl = edit.removed.iter().filter(|&&b| b == b'\n').count();
            removed += nl.max(1);
        }
    }
    (added, removed)
}

fn count_text_line_delta(old_text: &str, new_text: &str) -> (usize, usize) {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut added = 0usize;
    let mut removed = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    (added, removed)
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

    fn temp_shadow_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lb-shadow-history-test-{tag}-{}", Uuid::new_v4()))
    }

    #[test]
    fn local_store_append_dedup_restore_and_disk_reload() {
        let dir = temp_shadow_dir("reload");
        let store = ShadowHistoryStore::open(dir.clone());
        let file_id = Uuid::new_v4();

        // Append rev 1.
        let r1 = store
            .append(file_id, "travis".into(), 10_000, b"# Draft\n\nv1", None)
            .unwrap()
            .expect("rev 1 appended");
        assert_eq!(r1.seq, 1);

        // Consecutive duplicate is skipped.
        let dup = store
            .append(file_id, "travis".into(), 11_000, b"# Draft\n\nv1", None)
            .unwrap();
        assert!(dup.is_none());

        // Append rev 2.
        let r2 = store
            .append(file_id, "travis".into(), 20_000, b"# Draft\n\nv2", None)
            .unwrap()
            .expect("rev 2 appended");
        assert_eq!(r2.seq, 2);

        // Restoring back to v1 (non-consecutive) appends rev 3.
        let r3 = store
            .append(file_id, "travis".into(), 30_000, b"# Draft\n\nv1", None)
            .unwrap()
            .expect("rev 3 restore appended");
        assert_eq!(r3.seq, 3);

        // Reload fresh handle from disk.
        let reloaded = ShadowHistoryStore::open(dir.clone());
        let recs = reloaded.load_records(file_id);
        assert_eq!(recs.len(), 3);
        assert_eq!(recs.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(recs[0].decode_bytes().unwrap(), b"# Draft\n\nv1");
        assert_eq!(recs[1].decode_bytes().unwrap(), b"# Draft\n\nv2");
        assert_eq!(recs[2].decode_bytes().unwrap(), b"# Draft\n\nv1");

        // Next append after reload continues monotonically at seq 4.
        let r4 = reloaded
            .append(file_id, "parth".into(), 40_000, b"# Draft\n\nv4", None)
            .unwrap()
            .expect("rev 4 appended");
        assert_eq!(r4.seq, 4);

        // Seeding baseline on a non-empty file is a no-op.
        assert!(
            !reloaded
                .seed_baseline_if_empty(file_id, "travis".into(), 5_000, b"baseline", None)
                .unwrap()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aes_gcm_snapshot_encrypt_decrypt_roundtrip_and_wrong_key_rejection() {
        let key = symkey::generate_key();
        let wrong_key = symkey::generate_key();
        let plaintext = b"# Shared RFC\n\nEnd-to-end encrypted shadow snapshot.";

        let c1 = encrypt_snapshot(&key, plaintext).expect("encrypt 1");
        let c2 = encrypt_snapshot(&key, plaintext).expect("encrypt 2");

        // Fresh random nonce guarantees non-deterministic ciphertext.
        assert_ne!(c1, c2);
        assert!(!c1.contains("Shared RFC"));

        let dec1 = decrypt_snapshot(&key, &c1).expect("decrypt 1");
        let dec2 = decrypt_snapshot(&key, &c2).expect("decrypt 2");
        assert_eq!(dec1, plaintext);
        assert_eq!(dec2, plaintext);

        // Wrong key or tampered payload fails GCM authentication cleanly.
        assert!(decrypt_snapshot(&wrong_key, &c1).is_err());
        assert!(decrypt_snapshot(&key, "AAAA").is_err());
    }

    #[test]
    fn privacy_gate_blocks_private_files_and_encrypts_shared_files() {
        let root = Uuid::new_v4();
        let private_doc = Uuid::new_v4();
        let shared_folder = Uuid::new_v4();
        let shared_child_doc = Uuid::new_v4();

        let files = vec![
            mk_file(root, root, "travis", FileType::Folder, false),
            mk_file(private_doc, root, "Journal.md", FileType::Document, false),
            mk_file(shared_folder, root, "Engineering", FileType::Folder, true),
            mk_file(shared_child_doc, shared_folder, "Spec.md", FileType::Document, false),
        ];

        let key = symkey::generate_key();
        let secret_note = b"Private diary entry -- must stay strictly local";
        let shared_note = b"Shared architecture spec -- mirrored encrypted";

        // Private file NEVER produces a sidecar upload request.
        assert!(
            prepare_sidecar_append_for_file(&files, private_doc, 1_000, secret_note, Some(&key))
                .is_none()
        );

        // Shared child file without a key NEVER uploads plaintext.
        assert!(
            prepare_sidecar_append_for_file(&files, shared_child_doc, 2_000, shared_note, None)
                .is_none()
        );

        // Shared child file with key produces an encrypted sidecar request + keyed hash.
        let (req, rhash) = prepare_sidecar_append_for_file(
            &files,
            shared_child_doc,
            2_000,
            shared_note,
            Some(&key),
        )
        .expect("shared doc should produce encrypted sidecar request");

        assert!(req.encrypted);
        assert_eq!(req.file_id, shared_child_doc);
        assert_eq!(req.timestamp_ms, 2_000);
        assert_eq!(req.content_hash, rhash);
        // Keyed hash differs from raw unkeyed SHA-256 of plaintext.
        assert_ne!(req.content_hash, content_hash(shared_note));
        assert_eq!(decrypt_snapshot(&key, &req.payload_b64).unwrap(), shared_note);
    }

    #[test]
    fn unified_merge_sorts_chronologically_dedups_and_assigns_stable_seq() {
        let b1 = b"v1".to_vec();
        let b2 = b"v2".to_vec();
        let b3 = b"v3".to_vec();
        let b4 = b"v1".to_vec(); // intentional restore to v1

        let h1 = content_hash(&b1);
        let h2 = content_hash(&b2);
        let h3 = content_hash(&b3);
        let h4 = content_hash(&b4);

        let local = vec![
            UnifiedRevision {
                seq: 1,
                timestamp_ms: 10_000,
                author: "travis".into(),
                bytes: b1.clone(),
                content_hash: h1.clone(),
            },
            UnifiedRevision {
                seq: 2,
                timestamp_ms: 30_000,
                author: "travis".into(),
                bytes: b3.clone(),
                content_hash: h3.clone(),
            },
            UnifiedRevision {
                seq: 3,
                timestamp_ms: 40_000,
                author: "travis".into(),
                bytes: b4.clone(),
                content_hash: h4.clone(),
            },
        ];

        // Remote has duplicate of rev 1 (travis at 10_000) + interleaved teammate edit (parth at 20_000).
        let remote = vec![
            UnifiedRevision {
                seq: 1,
                timestamp_ms: 10_000,
                author: "travis".into(),
                bytes: b1.clone(),
                content_hash: h1.clone(),
            },
            UnifiedRevision {
                seq: 2,
                timestamp_ms: 20_000,
                author: "parth".into(),
                bytes: b2.clone(),
                content_hash: h2.clone(),
            },
        ];

        let merged = merge_revisions(Vec::new(), local, remote);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        assert_eq!(
            merged.iter().map(|r| r.timestamp_ms).collect::<Vec<_>>(),
            vec![10_000, 20_000, 30_000, 40_000]
        );
        assert_eq!(
            merged.iter().map(|r| r.author.as_str()).collect::<Vec<_>>(),
            vec!["travis", "parth", "travis", "travis"]
        );
        assert_eq!(merged[3].bytes, b"v1");

        // Verify matching summary merge assigns identical 1-based seq & preserves local line counts.
        let key = symkey::generate_key();
        let rh1 = keyed_content_hash(&key, &b1);
        let rh2 = keyed_content_hash(&key, &b2);

        let local_sum = vec![
            RawSummaryInput {
                timestamp_ms: 10_000,
                author: "travis".into(),
                content_hash: h1.clone(),
                remote_hash: Some(rh1.clone()),
                lines_added: 3,
                lines_removed: 0,
            },
            RawSummaryInput {
                timestamp_ms: 30_000,
                author: "travis".into(),
                content_hash: h3.clone(),
                remote_hash: None,
                lines_added: 2,
                lines_removed: 1,
            },
            RawSummaryInput {
                timestamp_ms: 40_000,
                author: "travis".into(),
                content_hash: h4.clone(),
                remote_hash: None,
                lines_added: 1,
                lines_removed: 2,
            },
        ];
        let remote_sum = vec![
            RawSummaryInput {
                timestamp_ms: 10_000,
                author: "travis".into(),
                content_hash: String::new(),
                remote_hash: Some(rh1),
                lines_added: 0,
                lines_removed: 0,
            },
            RawSummaryInput {
                timestamp_ms: 20_000,
                author: "parth".into(),
                content_hash: String::new(),
                remote_hash: Some(rh2),
                lines_added: 0,
                lines_removed: 0,
            },
        ];

        let summaries = merge_summaries(Vec::new(), local_sum, remote_sum);
        assert_eq!(summaries.len(), 4);
        assert_eq!(summaries.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        assert_eq!(
            summaries.iter().map(|s| s.author.as_str()).collect::<Vec<_>>(),
            vec!["travis", "parth", "travis", "travis"]
        );
        // Local line delta preserved even though Remote tied on timestamp 10_000.
        assert_eq!(summaries[0].lines_added, 3);
    }

    #[test]
    fn existing_file_ids_lists_memory_and_disk_entries() {
        let id_a = Uuid::new_v4();
        let id_b = Uuid::new_v4();

        let mem = ShadowHistoryStore::in_memory();
        assert!(mem.existing_file_ids().is_empty());
        mem.append(id_a, "travis".into(), 1_000, b"hello", None).unwrap();
        let mem_ids = mem.existing_file_ids();
        assert!(mem_ids.contains(&id_a));
        assert!(!mem_ids.contains(&id_b));

        let tmp = std::env::temp_dir().join(format!("lb_shadow_ids_{}", Uuid::new_v4()));
        let disk = ShadowHistoryStore::open(tmp.clone());
        disk.append(id_b, "travis".into(), 2_000, b"world", None).unwrap();
        // Non-UUID files must be ignored safely.
        let _ = std::fs::write(tmp.join("not-a-uuid.jsonl"), b"ignore");
        let _ = std::fs::write(tmp.join(format!("{id_a}.tmp")), b"ignore");
        let disk_ids = disk.existing_file_ids();
        assert!(disk_ids.contains(&id_b));
        assert!(!disk_ids.contains(&id_a));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
