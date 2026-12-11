//! `U1` Document Comments & Unified Multi-Mode Right Sidecar (`Outline | Comments`).
//!
//! - Attachment-backed storage: each comment thread is stored as `.comment-<uuid>.lbcomment`
//!   inside the document's companion attachment folder (reusing `AT1`'s hidden companion folder
//!   and `dev_sidecar` `attachment_of` bridge — never touching `lb-rs`'s `ATTACHMENTS_FOLDERS`).
//! - Zero UI-thread IO: off-thread [`CommentsCache`] loads/parses `.lbcomment` files and
//!   persists creates/replies/resolves asynchronously while updating optimistic state immediately.
//! - W3C Text-Fragment anchors (`Fragment::TextFragment`): survives edits gracefully, highlights
//!   in warm amber inside the Markdown canvas, and offers an unboxed `Original text changed ·
//!   View at #seq →` (`Destination::FileHistory`) link when anchored text was edited away.
//! - `U1` GitHub Pure-Whitespace Aside: zero wall, zero tint, zero boxed cards — separated from
//!   prose by a `48pt` horizontal whitespace gutter (falling back to a `24pt`-inset `1px`
//!   vertical breath-rule only when too narrow for a `32pt` gutter).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{
    Color32, CornerRadius, CursorIcon, Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextEdit, Ui, UiBuilder, pos2, vec2,
};
use lb::Uuid;
use lb::blocking::Lb;
use lb::model::file::File;
use lb::model::file_metadata::FileType;
use serde::{Deserialize, Serialize};
use workspace_rs::tab::markdown_editor::{CommentSpanHighlight, OutlineHeading};
use workspace_rs::tab::{Fragment, build_text_fragment, resolve_text_fragment};
use workspace_rs::theme::palette_v2::username_color;

use crate::components::domain::attachments;
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::color::Hue,
    kit::elements::paint_icon_centered,
    kit::file_row::PresenceAvatar,
    kit::scroll::{Edge, Extent, ScrollView},
    kit::text::{TextRole, Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, phosphor};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};

pub const COMMENT_FILE_PREFIX: &str = ".comment-";
pub const COMMENT_FILE_EXT: &str = ".lbcomment";

const SIDECAR_TARGET_W: f32 = 312.0;
const SIDECAR_MIN_W: f32 = 256.0;
const SIDECAR_RIGHT_PAD: f32 = 24.0;
const IDEAL_GUTTER: f32 = 48.0;
const MIN_PURE_GUTTER: f32 = 32.0;
const NARROW_GUTTER: f32 = 16.0;
const BREATH_RULE_INSET_Y: f32 = 24.0;

const SELF_BUBBLE_CORNERS: CornerRadius = CornerRadius { nw: 12, ne: 12, sw: 12, se: 4 };
const OTHER_BUBBLE_CORNERS: CornerRadius = CornerRadius { nw: 12, ne: 12, sw: 4, se: 12 };

// ---------------------------------------------------------------------------
// Data Model & Pure Anchor / Sorting Helpers
// ---------------------------------------------------------------------------

/// Canonical filename for a comment thread inside a document's companion attachment folder.
pub fn comment_attachment_filename(thread_id: Uuid) -> String {
    format!("{COMMENT_FILE_PREFIX}{thread_id}{COMMENT_FILE_EXT}")
}

/// True when `name` is an internal `.lbcomment` thread file that must be hidden
/// from user-facing media attachment counts and popovers.
pub fn is_comment_attachment_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(COMMENT_FILE_EXT)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentAnchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub text_start: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    pub display_quote: String,
}

impl CommentAnchor {
    /// Capture a disambiguated W3C Text-Fragment anchor and concise display quote
    /// from `range` (UTF-8 byte range) inside `doc`.
    pub fn from_doc_range(doc: &str, range: Range<usize>) -> Option<Self> {
        let start = floor_char_boundary(doc, range.start.min(range.end));
        let end = ceil_char_boundary(doc, range.start.max(range.end));
        let selected = doc.get(start..end)?;
        let display_quote = compact_quote(selected, 120);
        if display_quote.is_empty() {
            return None;
        }
        match build_text_fragment(doc, start..end) {
            Fragment::TextFragment { prefix, text_start, text_end, suffix }
                if !text_start.is_empty() =>
            {
                Some(Self { prefix, text_start, text_end, suffix, display_quote })
            }
            _ => None,
        }
    }

    /// Resolve this anchor against current `doc` text into a UTF-8 byte range.
    /// Returns `None` when the anchored text was edited away or deleted.
    pub fn resolve(&self, doc: &str) -> Option<Range<usize>> {
        resolve_text_fragment(
            doc,
            self.prefix.as_deref(),
            &self.text_start,
            self.text_end.as_deref(),
            self.suffix.as_deref(),
        )
    }

    /// Convert back to a W3C [`Fragment::TextFragment`] for deep-linking or reveal.
    pub fn to_fragment(&self) -> Fragment {
        Fragment::TextFragment {
            prefix: self.prefix.clone(),
            text_start: self.text_start.clone(),
            text_end: self.text_end.clone(),
            suffix: self.suffix.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentThread {
    pub id: Uuid,
    pub doc_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<CommentAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_seq: Option<u64>,
    pub created_at_ms: i64,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub messages: Vec<CommentMessage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentMessage {
    pub id: Uuid,
    pub author: String,
    pub timestamp_ms: i64,
    pub body: String,
}

/// Live anchor resolution state for a thread against the current document text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnchorState {
    /// Document-level / general comment with no text selection anchor.
    General,
    /// Anchored cleanly to a live UTF-8 byte range in the current document text.
    Anchored(Range<usize>),
    /// Anchor text was edited away or deleted (`resolve_text_fragment` returned `None`).
    Stale,
}

#[derive(Clone, Debug)]
pub struct ResolvedThread<'a> {
    pub thread: &'a CommentThread,
    pub state: AnchorState,
}

/// Resolve each thread's anchor against `doc_text` and sort top-to-bottom:
/// 1. General / doc-level comments first (chronological),
/// 2. Anchored threads ordered by resolved start offset ascending,
/// 3. Stale / unanchored threads last (chronological).
pub fn resolve_and_sort_threads<'a>(
    threads: &'a [CommentThread], doc_text: &str,
) -> Vec<ResolvedThread<'a>> {
    let mut resolved: Vec<ResolvedThread<'a>> = threads
        .iter()
        .map(|thread| {
            let state = match &thread.anchor {
                None => AnchorState::General,
                Some(anchor) => match anchor.resolve(doc_text) {
                    Some(range) => AnchorState::Anchored(range),
                    None => AnchorState::Stale,
                },
            };
            ResolvedThread { thread, state }
        })
        .collect();

    resolved.sort_by(|a, b| {
        let key = |r: &ResolvedThread<'_>| match &r.state {
            AnchorState::General => (0u8, 0usize, 0usize, r.thread.created_at_ms, r.thread.id),
            AnchorState::Anchored(range) => {
                (1u8, range.start, range.end, r.thread.created_at_ms, r.thread.id)
            }
            AnchorState::Stale => (2u8, usize::MAX, usize::MAX, r.thread.created_at_ms, r.thread.id),
        };
        key(a).cmp(&key(b))
    });

    resolved
}

fn compact_quote(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn relative_time_short(ts_ms: i64, now_ms: i64) -> String {
    let diff_s = ((now_ms - ts_ms) / 1000).max(0);
    if diff_s < 60 {
        "now".to_string()
    } else if diff_s < 3600 {
        format!("{}m", diff_s / 60)
    } else if diff_s < 86_400 {
        format!("{}h", diff_s / 3600)
    } else if diff_s < 86_400 * 30 {
        format!("{}d", diff_s / 86_400)
    } else {
        format!("{}mo", (diff_s / (86_400 * 30)).max(1))
    }
}

fn format_participants_summary(messages: &[CommentMessage], current_user: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for m in messages {
        if seen.insert(m.author.as_str()) {
            if !current_user.is_empty() && m.author == current_user {
                names.push("you".to_string());
            } else {
                names.push(m.author.clone());
            }
        }
    }
    if names.len() > 3 {
        let extra = names.len() - 3;
        format!("{} + {extra}", names[..3].join(", "))
    } else {
        names.join(", ")
    }
}

// ---------------------------------------------------------------------------
// Off-Thread Comments Cache & Async Persistence (ZERO UI-Thread IO!)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct CachedDocComments {
    epoch: u64,
    loading: bool,
    threads: Vec<CommentThread>,
    /// `thread_id -> attachment File.id` for direct in-place rewrites.
    file_ids: HashMap<Uuid, Uuid>,
    /// Optimistic thread states waiting for off-thread persistence to finish.
    pending_writes: HashMap<Uuid, CommentThread>,
}

/// Off-thread comment loader & optimistic state cache keyed by `(doc_id, files_epoch)`.
#[derive(Clone, Default)]
pub struct CommentsCache {
    docs: Arc<Mutex<HashMap<Uuid, CachedDocComments>>>,
}

impl CommentsCache {
    pub fn clear(&self) {
        self.docs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn invalidate_doc(&self, doc_id: Uuid) {
        let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&doc_id) {
            entry.epoch = u64::MAX;
        }
    }

    /// Snapshot currently cached threads for `doc_id` (merging any optimistic writes).
    /// Performs ZERO disk/core IO.
    pub fn threads_for(&self, doc_id: Uuid) -> Vec<CommentThread> {
        let guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(&doc_id) else {
            return Vec::new();
        };
        merged_threads(&entry.threads, &entry.pending_writes)
    }

    /// Count of open (unresolved) comment threads for `doc_id` from in-memory cache.
    pub fn open_count(&self, doc_id: Uuid) -> usize {
        self.threads_for(doc_id)
            .into_iter()
            .filter(|t| !t.resolved)
            .count()
    }

    /// Existing attachment file id for `thread_id`, if already persisted.
    pub fn file_id_for(&self, doc_id: Uuid, thread_id: Uuid) -> Option<Uuid> {
        let guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&doc_id)
            .and_then(|e| e.file_ids.get(&thread_id).copied())
    }

    /// Apply an optimistic thread create/update immediately so the UI feels instant.
    pub fn apply_optimistic(&self, doc_id: Uuid, thread: CommentThread) {
        let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(doc_id).or_default();
        entry.pending_writes.insert(thread.id, thread);
    }

    /// Mark an optimistic write as persisted (or rolled back on error).
    fn finish_write(
        &self, doc_id: Uuid, thread_id: Uuid, persisted: Option<(Uuid, CommentThread)>,
    ) {
        let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(doc_id).or_default();
        if let Some((file_id, thread)) = persisted {
            entry.file_ids.insert(thread_id, file_id);
            if let Some(existing) = entry.threads.iter_mut().find(|t| t.id == thread_id) {
                *existing = thread.clone();
            } else {
                entry.threads.push(thread.clone());
            }
            // Only clear pending if no newer optimistic edit superseded this write.
            if entry
                .pending_writes
                .get(&thread_id)
                .is_some_and(|p| p.messages.len() <= thread.messages.len() && p.resolved == thread.resolved)
            {
                entry.pending_writes.remove(&thread_id);
            }
        } else {
            entry.pending_writes.remove(&thread_id);
        }
    }

    /// Ensure comments for `doc_id` are loaded for the current `files_epoch`.
    /// Spawns a background worker when stale; NEVER performs IO on the UI thread.
    pub fn ensure_loaded(&self, app: &ShellApp, ctx: &egui::Context, doc_id: Uuid) {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let epoch = ready.files_epoch;

        // Fast path: already loaded or in flight for this epoch (avoids acquiring `files.read()`).
        {
            let guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get(&doc_id) {
                if entry.epoch == epoch || entry.loading {
                    return;
                }
            }
        }

        // Read comment attachment file ids strictly from in-memory FileCache.
        let comment_files: Vec<(Uuid, String)> = {
            let files = ready.workspace.files.read().unwrap();
            files
                .attachment_files(doc_id)
                .into_iter()
                .filter(|f| is_comment_attachment_name(&f.name))
                .map(|f| (f.id, f.name.clone()))
                .collect()
        };

        {
            let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.entry(doc_id).or_default();
            if entry.epoch == epoch {
                return;
            }
            if comment_files.is_empty() {
                entry.epoch = epoch;
                entry.loading = false;
                entry.threads.clear();
                entry.file_ids.clear();
                return;
            }
            if entry.loading {
                return;
            }
            entry.loading = true;
        }

        let core = ready.workspace.core.clone();
        let docs = Arc::clone(&self.docs);
        let ctx = ctx.clone();

        let spawned = std::thread::Builder::new()
            .name("comments-load".into())
            .spawn(move || {
                let mut loaded_threads = Vec::new();
                let mut file_ids = HashMap::new();
                for (file_id, _name) in comment_files {
                    if let Ok(bytes) = core.read_document(file_id) {
                        if let Ok(thread) = serde_json::from_slice::<CommentThread>(&bytes) {
                            file_ids.insert(thread.id, file_id);
                            loaded_threads.push(thread);
                        }
                    }
                }
                {
                    let mut guard = docs.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = guard.entry(doc_id).or_default();
                    entry.epoch = epoch;
                    entry.loading = false;
                    entry.threads = loaded_threads;
                    entry.file_ids = file_ids;
                }
                ctx.request_repaint();
            });

        if spawned.is_err() {
            let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&doc_id) {
                entry.loading = false;
            }
        }
    }
}

fn merged_threads(
    persisted: &[CommentThread], pending: &HashMap<Uuid, CommentThread>,
) -> Vec<CommentThread> {
    let mut by_id: HashMap<Uuid, CommentThread> =
        persisted.iter().cloned().map(|t| (t.id, t)).collect();
    for (id, t) in pending {
        by_id.insert(*id, t.clone());
    }
    by_id.into_values().collect()
}

/// Completion packet emitted by a background `"comments-write"` thread back to `ShellApp`.
pub struct CommentWriteResult {
    pub doc_id: Uuid,
    pub thread_id: Uuid,
    pub result: Result<(File, File, CommentThread), String>,
}

/// Off-thread worker: persist a [`CommentThread`] as `.comment-<uuid>.lbcomment`
/// inside `doc_id`'s companion attachment folder.
///
/// Must ONLY be called off the UI thread.
fn persist_comment_thread_off_thread(
    core: &Lb, doc_id: Uuid, mut thread: CommentThread, existing_file_id: Option<Uuid>,
    known_folder_id: Option<Uuid>, capture_seq: bool,
) -> Result<(File, File, CommentThread), String> {
    let doc = core
        .get_file_by_id(doc_id)
        .map_err(|e| format!("Could not find note for comment: {e}"))?;
    if !doc.is_document() {
        return Err("Comments can only be added to documents".to_string());
    }

    if capture_seq && thread.created_at_seq.is_none() {
        thread.created_at_seq = core
            .doc_history(doc_id)
            .ok()
            .and_then(|h| h.entries.last().map(|e| e.entry.seq));
    }

    let (folder, _) =
        attachments::resolve_or_create_attachment_folder(core, &doc, known_folder_id)?;

    let filename = comment_attachment_filename(thread.id);
    let file = if let Some(fid) = existing_file_id {
        match core.get_file_by_id(fid) {
            Ok(f) => f,
            Err(_) => find_or_create_comment_file(core, folder.id, &filename)?,
        }
    } else {
        find_or_create_comment_file(core, folder.id, &filename)?
    };

    let bytes = serde_json::to_vec_pretty(&thread)
        .map_err(|e| format!("Could not serialize comment thread: {e}"))?;
    core.write_document(file.id, &bytes)
        .map_err(|e| format!("Could not save comment thread: {e}"))?;

    Ok((folder, file, thread))
}

fn find_or_create_comment_file(core: &Lb, folder_id: Uuid, filename: &str) -> Result<File, String> {
    if let Ok(children) = core.get_children(&folder_id) {
        if let Some(existing) = children
            .into_iter()
            .find(|f| f.is_document() && f.name == filename)
        {
            return Ok(existing);
        }
    }
    core.create_file(filename, &folder_id, FileType::Document)
        .map_err(|e| format!("Could not create comment file: {e}"))
}

// ---------------------------------------------------------------------------
// Sidecar UI State on ShellApp
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidecarTab {
    Outline,
    #[default]
    Comments,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommentsFilter {
    #[default]
    Open,
    Resolved,
}

#[derive(Default)]
pub struct CommentsState {
    pub cache: CommentsCache,
    pub sidecar_open: bool,
    pub active_tab: SidecarTab,
    pub filter: CommentsFilter,
    /// Active doc id the sidecar UI state (focused thread / draft) belongs to.
    pub active_doc: Option<Uuid>,
    /// Currently focused thread in the drill-down view (`None` = list view or new draft).
    pub focused_thread: Option<Uuid>,
    /// Active "new comment" composer mode (`Some(None)` = doc-level, `Some(Some(anchor))` = anchored).
    pub drafting_new: Option<Option<CommentAnchor>>,
    /// Draft text in the bottom hairline-top composer (shared across new-thread & reply).
    pub composer_text: String,
    /// Focus the bottom composer on the next draw pass.
    pub composer_focus_requested: bool,
    /// Scroll the thread conversation to the newest message on the next draw pass.
    pub scroll_to_bottom: bool,
    /// In-flight off-thread comment persistence workers.
    pub write_workers: Vec<mpsc::Receiver<CommentWriteResult>>,
}

impl CommentsState {
    pub fn composer_id() -> Id {
        Id::unique("u1_comments_composer")
    }

    pub fn is_outline_open(&self) -> bool {
        self.sidecar_open && self.active_tab == SidecarTab::Outline
    }

    pub fn is_comments_open(&self) -> bool {
        self.sidecar_open && self.active_tab == SidecarTab::Comments
    }

    pub fn close(&mut self) {
        self.sidecar_open = false;
        self.focused_thread = None;
        self.drafting_new = None;
        self.composer_focus_requested = false;
    }

    pub fn toggle_outline(&mut self) {
        if self.sidecar_open && self.active_tab == SidecarTab::Outline {
            self.sidecar_open = false;
        } else {
            self.sidecar_open = true;
            self.active_tab = SidecarTab::Outline;
        }
    }

    pub fn toggle_comments(&mut self) {
        if self.sidecar_open && self.active_tab == SidecarTab::Comments {
            self.sidecar_open = false;
        } else {
            self.sidecar_open = true;
            self.active_tab = SidecarTab::Comments;
        }
    }

    pub fn open_thread(&mut self, doc_id: Uuid, thread_id: Uuid) {
        self.sync_doc(doc_id);
        self.sidecar_open = true;
        self.active_tab = SidecarTab::Comments;
        self.drafting_new = None;
        if self.focused_thread != Some(thread_id) {
            self.composer_text.clear();
        }
        self.focused_thread = Some(thread_id);
        self.scroll_to_bottom = true;
    }

    pub fn start_new_comment(&mut self, doc_id: Uuid, anchor: Option<CommentAnchor>) {
        self.sync_doc(doc_id);
        self.sidecar_open = true;
        self.active_tab = SidecarTab::Comments;
        self.focused_thread = None;
        self.drafting_new = Some(anchor);
        self.composer_text.clear();
        self.composer_focus_requested = true;
    }

    pub fn sync_doc(&mut self, doc_id: Uuid) {
        if self.active_doc != Some(doc_id) {
            self.active_doc = Some(doc_id);
            self.focused_thread = None;
            self.drafting_new = None;
            self.composer_text.clear();
            self.composer_focus_requested = false;
        }
    }

    pub fn composer_has_focus(&self, ctx: &egui::Context) -> bool {
        self.sidecar_open
            && self.active_tab == SidecarTab::Comments
            && (self.focused_thread.is_some() || self.drafting_new.is_some())
            && ctx.memory(|m| m.has_focus(Self::composer_id()))
    }
}

/// Spawn an off-thread comment persistence job after applying optimistic state.
pub fn submit_thread_write(
    app: &mut ShellApp, ctx: &egui::Context, doc_id: Uuid, thread: CommentThread,
    capture_seq: bool,
) {
    let thread_id = thread.id;
    app.comments.cache.apply_optimistic(doc_id, thread.clone());

    let Some(ready) = app.session.ready() else {
        return;
    };
    let core = ready.workspace.core.clone();
    let existing_file_id = app.comments.cache.file_id_for(doc_id, thread_id);
    let known_folder_id = {
        let files = ready.workspace.files.read().unwrap();
        attachments::companion_attachment_folder(
            &files,
            &app.settings.local_attachment_folders,
            doc_id,
        )
    };

    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("comments-write".into())
        .spawn(move || {
            let result = persist_comment_thread_off_thread(
                &core,
                doc_id,
                thread,
                existing_file_id,
                known_folder_id,
                capture_seq,
            );
            let _ = tx.send(CommentWriteResult { doc_id, thread_id, result });
            ctx.request_repaint();
        });
    if spawned.is_ok() {
        app.comments.write_workers.push(rx);
    } else {
        app.comments.cache.finish_write(doc_id, thread_id, None);
        app.toasts.error("Could not start comment save");
    }
}

/// Poll finished off-thread comment writers, register companion folders in
/// `local_attachment_folders` + `FileCache` + `dev_sidecar`, and surface errors.
pub fn poll_comment_workers(app: &mut ShellApp, ctx: &egui::Context) {
    if app.comments.write_workers.is_empty() {
        return;
    }
    let mut completed = Vec::new();
    let mut still_running = Vec::new();
    for rx in app.comments.write_workers.drain(..) {
        match rx.try_recv() {
            Ok(res) => completed.push(res),
            Err(mpsc::TryRecvError::Empty) => still_running.push(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }
    app.comments.write_workers = still_running;

    let mut settings_changed = false;
    let mut sidecar_folders: Vec<(Uuid, Uuid)> = Vec::new();
    let mut created_files: Vec<File> = Vec::new();

    for packet in completed {
        match packet.result {
            Ok((folder, file, thread)) => {
                if app
                    .settings
                    .local_attachment_folders
                    .insert(folder.id, packet.doc_id)
                    != Some(packet.doc_id)
                {
                    settings_changed = true;
                }
                if !sidecar_folders.contains(&(folder.id, packet.doc_id)) {
                    sidecar_folders.push((folder.id, packet.doc_id));
                }
                created_files.push(folder);
                created_files.push(file.clone());
                app.comments
                    .cache
                    .finish_write(packet.doc_id, packet.thread_id, Some((file.id, thread)));
            }
            Err(err) => {
                app.comments
                    .cache
                    .finish_write(packet.doc_id, packet.thread_id, None);
                app.toasts.error(err);
            }
        }
    }

    if settings_changed {
        let _ = app.settings.to_file();
    }
    if !sidecar_folders.is_empty() {
        app.sync_attachment_folders_to_cache();
        if let Some(sidecar) = &app.dev_sidecar {
            for (folder_id, owner_doc_id) in sidecar_folders {
                sidecar.send_overlay_update(crate::shell::dev_sidecar::DevMetaOverlayUpdateRequest {
                    file_id: folder_id,
                    color: None,
                    is_archived: None,
                    attachment_of: Some(Some(owner_doc_id)),
                });
            }
        }
    }
    if !created_files.is_empty() {
        if let Some(r) = app.session.ready_mut() {
            {
                let mut files = r.workspace.files.write().unwrap();
                for f in created_files {
                    files.insert_created_file(f);
                }
            }
            crate::shell::ops::note_files_changed(r);
        }
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------------------
// Object Bar `[ 💬 N ]` Ghost Trigger
// ---------------------------------------------------------------------------

/// Paint the quiet `[ 💬 N ]` (or icon-only `[ 💬 ]` when `N == 0`) Object Bar
/// ghost trigger for Markdown documents. Activates in the effective folder accent
/// when the Comments sidecar is open.
#[allow(clippy::too_many_arguments)]
pub fn show_object_bar_control(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, right_x: &mut f32, cy: f32,
    gap: f32, queue: &mut Vec<Action>,
) -> bool {
    app.comments.cache.ensure_loaded(app, ui.ctx(), doc_id);
    let count = app.comments.cache.open_count(doc_id);
    let in_file_history = app.session.ready().is_some_and(|r| {
        matches!(
            r.workspace.current_dest(),
            Some(workspace_rs::tab::Destination::FileHistory { .. })
        )
    });
    let open = !in_file_history && app.comments.is_comments_open();

    let count_str = count.to_string();
    let btn = if count > 0 {
        Button::ghost(&ds.cs, &count_str)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(phosphor::CHAT)
            .selected(open)
            .icon_morph(true)
            .id(ui.make_persistent_id(("obj_comments_btn", doc_id)))
    } else {
        Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CHAT)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .selected(open)
            .icon_morph(true)
            .id(ui.make_persistent_id(("obj_comments_btn", doc_id)))
    };

    let sz = btn.measure_size(ui);
    let h = ButtonSize::Compact.height();
    let slot = Rect::from_center_size(pos2(*right_x - sz.x * 0.5, cy), vec2(sz.x, h));
    let resp = btn.show_in(ui, slot);
    let tip = if count == 0 {
        "Comments".to_string()
    } else if count == 1 {
        "1 open comment".to_string()
    } else {
        format!("{count} open comments")
    };
    ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
    if activated(&resp) {
        queue.push(A::ToggleComments);
    }
    *right_x = slot.left() - gap;
    true
}

// ---------------------------------------------------------------------------
// Frame Layout Prep & Markdown Editor Bridge
// ---------------------------------------------------------------------------

/// Computed geometry for the active Markdown document + `U1` right sidecar.
#[derive(Clone, Copy)]
pub struct MarkdownSidecarLayout {
    pub full_rect: Rect,
    pub editor_rect: Rect,
    pub sidecar_rect: Option<Rect>,
    /// `Some(x)` only when the window is too narrow for a `32pt` pure-whitespace gutter.
    pub breath_rule_x: Option<f32>,
}

/// Prepare `workspace_rect` and synchronize `comment_spans` + `suppress_builtin_outline`
/// onto the active Markdown editor BEFORE `workspace.show(ui)` runs.
pub fn prepare_markdown_frame(
    app: &mut ShellApp, ui: &Ui, doc_id: Uuid, workspace_rect: Rect,
) -> MarkdownSidecarLayout {
    app.comments.sync_doc(doc_id);
    app.comments.cache.ensure_loaded(app, ui.ctx(), doc_id);

    let threads = app.comments.cache.threads_for(doc_id);
    let focused_id = if app.comments.is_comments_open() {
        app.comments.focused_thread
    } else {
        None
    };
    let draft_anchor = if app.comments.is_comments_open() {
        app.comments.drafting_new.as_ref().and_then(|a| a.as_ref())
    } else {
        None
    };

    if let Some(md) = app
        .session
        .ready_mut()
        .and_then(|r| r.workspace.current_tab_markdown_mut())
    {
        md.suppress_builtin_outline = true;
        let doc_text = &md.edit.renderer.buffer.current.text;
        let mut spans: Vec<CommentSpanHighlight> = Vec::new();
        for t in &threads {
            if t.resolved {
                continue;
            }
            if let Some(anchor) = &t.anchor {
                if let Some(range) = anchor.resolve(doc_text) {
                    spans.push(CommentSpanHighlight {
                        thread_id: t.id,
                        range,
                        active: focused_id == Some(t.id),
                    });
                }
            }
        }
        if let Some(anchor) = draft_anchor {
            if let Some(range) = anchor.resolve(doc_text) {
                spans.push(CommentSpanHighlight {
                    thread_id: Uuid::nil(),
                    range,
                    active: true,
                });
            }
        }
        md.edit.comment_spans = spans;
    }

    compute_sidecar_layout(workspace_rect, app.comments.sidecar_open)
}

fn compute_sidecar_layout(workspace_rect: Rect, sidecar_open: bool) -> MarkdownSidecarLayout {
    if !sidecar_open || workspace_rect.width() < 520.0 {
        return MarkdownSidecarLayout {
            full_rect: workspace_rect,
            editor_rect: workspace_rect,
            sidecar_rect: None,
            breath_rule_x: None,
        };
    }

    let sidecar_w = (workspace_rect.width() * 0.34).clamp(SIDECAR_MIN_W, SIDECAR_TARGET_W);
    let sidecar_right = workspace_rect.right() - SIDECAR_RIGHT_PAD;
    let sidecar_left = sidecar_right - sidecar_w;
    let avail_doc_and_gutter = sidecar_left - workspace_rect.left();

    let (gutter, breath_rule_x) = if avail_doc_and_gutter >= 480.0 + IDEAL_GUTTER {
        (IDEAL_GUTTER, None)
    } else if avail_doc_and_gutter >= 400.0 + MIN_PURE_GUTTER {
        let g = (avail_doc_and_gutter - 400.0).clamp(MIN_PURE_GUTTER, IDEAL_GUTTER);
        (g, None)
    } else {
        (NARROW_GUTTER, Some(sidecar_left - NARROW_GUTTER * 0.5))
    };

    let editor_right = (sidecar_left - gutter).max(workspace_rect.left() + 200.0);
    let editor_rect =
        Rect::from_min_max(workspace_rect.min, pos2(editor_right, workspace_rect.bottom()));
    let sidecar_rect = Rect::from_min_max(
        pos2(sidecar_left, workspace_rect.top()),
        pos2(sidecar_right, workspace_rect.bottom()),
    );

    MarkdownSidecarLayout {
        full_rect: workspace_rect,
        editor_rect,
        sidecar_rect: Some(sidecar_rect),
        breath_rule_x,
    }
}

// ---------------------------------------------------------------------------
// Post-Editor Signal Consumption + Resting OL1 Micro-Rail + Open U1 Sidecar
// ---------------------------------------------------------------------------

/// Consume editor-emitted comment interactions (`clicked_comment_thread`,
/// `comment_requested_range`) and render either the resting `OL1` micro-rail
/// (when closed) or the open `U1` GitHub Pure-Whitespace Aside (`Outline | Comments`).
pub fn show_for_markdown(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid,
    layout: MarkdownSidecarLayout, queue: &mut Vec<Action>,
) {
    // 1. Drain clicks on highlighted comment spans and `SM4` `Comment ⌘⇧M` triggers.
    let (clicked_thread, requested_range, doc_text, headings, current_heading, current_user) = {
        let Some(ready) = app.session.ready_mut() else {
            return;
        };
        let username = ready.workspace.account.username.clone();
        let Some(md) = ready.workspace.current_tab_markdown_mut() else {
            return;
        };
        let clicked = md.edit.clicked_comment_thread.take();
        let requested = md.comment_requested_range.take();
        let text = md.edit.renderer.buffer.current.text.clone();
        let (headings, current_h) = md.headings();
        (clicked, requested, text, headings, current_h, username)
    };

    if let Some(range) = requested_range {
        let anchor = CommentAnchor::from_doc_range(&doc_text, range);
        app.comments.start_new_comment(doc_id, anchor);
        ui.ctx().request_repaint();
    } else if let Some(thread_id) = clicked_thread {
        if !thread_id.is_nil() {
            app.comments.open_thread(doc_id, thread_id);
            ui.ctx().request_repaint();
        }
    }

    let threads = app.comments.cache.threads_for(doc_id);
    let open_count = threads.iter().filter(|t| !t.resolved).count();

    // 2. Closed state: paint the ultra-quiet unframed `OL1` micro-rail in the right margin.
    let Some(sidecar_rect) = layout.sidecar_rect else {
        paint_resting_ol1_micro_rail(
            app,
            ui,
            ds,
            layout.full_rect,
            &headings,
            current_heading,
            open_count,
        );
        return;
    };

    // 3. Open state (`U1` GitHub Pure-Whitespace Aside): paint `app_bg` over the gutter + aside.
    let aside_cover = Rect::from_min_max(
        pos2(layout.editor_rect.right(), layout.full_rect.top()),
        layout.full_rect.max,
    );
    ui.painter().rect_filled(aside_cover, 0.0, ds.cs.neutral.app_bg());

    if let Some(rule_x) = layout.breath_rule_x {
        let top = (layout.full_rect.top() + BREATH_RULE_INSET_Y).min(layout.full_rect.center().y);
        let bot =
            (layout.full_rect.bottom() - BREATH_RULE_INSET_Y).max(layout.full_rect.center().y);
        ui.painter().vline(
            rule_x,
            top..=bot,
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
    }

    let mut jump_to_range: Option<Range<usize>> = None;
    let mut jump_to_heading: Option<(String, (lb::model::text::offset_types::Grapheme, lb::model::text::offset_types::Grapheme))> = None;
    let mut pending_write: Option<(CommentThread, bool)> = None;

    ui.scope_builder(UiBuilder::new().max_rect(sidecar_rect), |ui| {
        ui.set_clip_rect(sidecar_rect.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let focused_or_draft = app.comments.active_tab == SidecarTab::Comments
            && (app.comments.focused_thread.is_some() || app.comments.drafting_new.is_some());

        if focused_or_draft {
            paint_focused_thread_or_draft(
                app,
                ui,
                ds,
                doc_id,
                sidecar_rect,
                &threads,
                &doc_text,
                &current_user,
                &mut jump_to_range,
                &mut pending_write,
                queue,
            );
        } else {
            paint_sidecar_header(app, ui, ds, doc_id, sidecar_rect.width(), open_count);
            let body_top = ui.cursor().min.y;
            let body_rect = Rect::from_min_max(
                pos2(sidecar_rect.left(), body_top),
                sidecar_rect.max,
            );
            match app.comments.active_tab {
                SidecarTab::Outline => {
                    paint_outline_tab(
                        ui,
                        ds,
                        doc_id,
                        body_rect,
                        &headings,
                        current_heading,
                        &mut jump_to_heading,
                    );
                }
                SidecarTab::Comments => {
                    paint_comments_list_tab(
                        app,
                        ui,
                        ds,
                        doc_id,
                        body_rect,
                        &threads,
                        &doc_text,
                        &current_user,
                        &mut jump_to_range,
                        queue,
                    );
                }
            }
        }
    });

    // Apply post-render editor scroll jumps & off-thread comment writes.
    if let Some(range) = jump_to_range {
        if let Some(md) = app
            .session
            .ready_mut()
            .and_then(|r| r.workspace.current_tab_markdown_mut())
        {
            md.open_at_text(range);
        }
        ui.ctx().request_repaint();
    }
    if let Some((slug, span)) = jump_to_heading {
        if let Some(md) = app
            .session
            .ready_mut()
            .and_then(|r| r.workspace.current_tab_markdown_mut())
        {
            md.jump_to_outline_heading(&slug, span);
        }
        ui.ctx().request_repaint();
    }
    if let Some((thread, capture_seq)) = pending_write {
        submit_thread_write(app, ui.ctx(), doc_id, thread, capture_seq);
    }
}

// ---------------------------------------------------------------------------
// Resting `OL1` Micro-Rail (Sidecar Closed)
// ---------------------------------------------------------------------------

fn paint_resting_ol1_micro_rail(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, canvas: Rect, headings: &[OutlineHeading],
    current_heading: Option<usize>, open_comment_count: usize,
) {
    let visible: Vec<(usize, u8)> = headings
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.hidden)
        .map(|(i, h)| (i, h.level))
        .collect();

    if (visible.is_empty() && open_comment_count == 0)
        || canvas.width() < 240.0
        || canvas.height() < 96.0
    {
        return;
    }

    let right_x = canvas.right() - 14.0;
    let mut y = canvas.top() + 92.0;

    // 1. Ultra-quiet unframed heading ticks.
    if !visible.is_empty() {
        let current_shown =
            current_heading.and_then(|c| visible.iter().rposition(|&(i, _)| i <= c));
        let max_ticks = (((canvas.height() - 180.0) / 8.0).floor().max(1.0) as usize).min(18);
        let count = visible.len().min(max_ticks);
        let step = 8.0_f32;
        let stack_h = (count as f32 - 1.0) * step + 2.0;
        let hit_rect = Rect::from_min_max(
            pos2(right_x - 24.0, y - 8.0),
            pos2(canvas.right() - 4.0, y + stack_h + 8.0),
        );
        let resp = ui.interact(hit_rect, Id::unique("ol1_micro_rail_headings"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let idle_col = if resp.hovered() {
            ds.cs.neutral.text_low()
        } else {
            ds.cs.neutral.text_low().gamma_multiply(0.45)
        };
        let active_col = ds.cs.neutral.text_high();

        for (pos, &(_, level)) in visible.iter().take(count).enumerate() {
            let w = match level {
                1 => 16.0,
                2 => 11.0,
                _ => 7.0,
            };
            let ty = y + pos as f32 * step;
            let r = Rect::from_min_size(pos2(right_x - w, ty), vec2(w, 2.0));
            let col = if current_shown == Some(pos) { active_col } else { idle_col };
            ui.painter().rect_filled(r, 1.0, col);
        }

        ds::show_tooltip(ui.ctx(), ds, &resp, "Open outline", None);
        if resp.clicked() {
            app.comments.sidecar_open = true;
            app.comments.active_tab = SidecarTab::Outline;
            ui.ctx().request_repaint();
        }

        y += stack_h + 26.0;
    }

    // 2. Subtle comment count micro-trigger (`💬` + warm-amber dot + count) when `N > 0`.
    if open_comment_count > 0 && y + 36.0 < canvas.bottom() {
        let badge_rect = Rect::from_min_size(pos2(right_x - 22.0, y), vec2(26.0, 38.0));
        let resp = ui.interact(badge_rect, Id::unique("ol1_micro_rail_comments"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(badge_rect, CornerRadius::same(8), ds.cs.neutral.ui_bg_hover());
        }
        let icon_center = pos2(badge_rect.center().x, badge_rect.top() + 12.0);
        let ink = if resp.hovered() { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
        paint_icon_centered(
            ui.painter(),
            icon_center,
            phosphor::CHAT,
            15.0,
            ds.el().icon_style,
            ink,
        );
        // Tiny warm-amber activity dot at top-right of the comment icon.
        let amber = warm_amber(ds);
        ui.painter()
            .circle_filled(pos2(icon_center.x + 6.0, icon_center.y - 5.5), 2.5, amber);

        let count_str = open_comment_count.to_string();
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &count_str,
            11.0,
            14.0,
            Weight::Strong,
            ink,
            24.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            badge_rect.center().x - m.box_rect.width() * 0.5,
            badge_rect.top() + 29.0 + m.ascender_h * 0.35,
        );

        let tip = if open_comment_count == 1 {
            "1 open comment".to_string()
        } else {
            format!("{open_comment_count} open comments")
        };
        ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
        if resp.clicked() {
            app.comments.sidecar_open = true;
            app.comments.active_tab = SidecarTab::Comments;
            ui.ctx().request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------
// Open `U1` Header: Borderless Inline Tabs (`Outline | Comments N`) + `+` / `×`
// ---------------------------------------------------------------------------

fn paint_sidecar_header(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, width: f32, open_count: usize,
) {
    ui.add_space(16.0);
    let header_h = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
    let cy = rect.center().y - 2.0;

    // Bottom full-width 1px hairline.
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // Right-aligned quiet `+` (new doc-level comment) and `×` (close sidecar).
    let btn_sz = 26.0;
    let mut rx = rect.right();

    let close_slot = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
    let close_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::X)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id("u1_sidecar_close"))
        .show_in(ui, close_slot);
    ds::show_tooltip(ui.ctx(), ds, &close_resp, "Close sidecar", None);
    if activated(&close_resp) {
        app.comments.sidecar_open = false;
    }
    rx = close_slot.left() - 2.0;

    let plus_slot = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
    let plus_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PLUS)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id("u1_sidecar_new_comment"))
        .show_in(ui, plus_slot);
    ds::show_tooltip(ui.ctx(), ds, &plus_resp, "New document comment", None);
    if activated(&plus_resp) {
        app.comments.start_new_comment(doc_id, None);
    }

    // Left inline tabs: `Outline` | `Comments N` with 2px accent underline on active tab.
    let mut x = rect.left();
    let outline_active = app.comments.active_tab == SidecarTab::Outline;
    let comments_active = app.comments.active_tab == SidecarTab::Comments;

    let outline_w = paint_inline_tab(
        ui,
        ds,
        pos2(x, rect.top()),
        header_h,
        "Outline",
        None,
        outline_active,
        Id::unique("u1_tab_outline"),
    );
    if outline_w.1 {
        app.comments.active_tab = SidecarTab::Outline;
    }
    x += outline_w.0 + 18.0;

    let count_badge = (open_count > 0).then(|| open_count.to_string());
    let comments_w = paint_inline_tab(
        ui,
        ds,
        pos2(x, rect.top()),
        header_h,
        "Comments",
        count_badge.as_deref(),
        comments_active,
        Id::unique("u1_tab_comments"),
    );
    if comments_w.1 {
        app.comments.active_tab = SidecarTab::Comments;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_inline_tab(
    ui: &mut Ui, ds: &DesktopDs, origin: Pos2, height: f32, label: &str, count: Option<&str>,
    active: bool, id: Id,
) -> (f32, bool) {
    let weight = if active { Weight::Strong } else { Weight::Regular };
    let ink = if active { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        13.5,
        18.0,
        weight,
        ink,
        140.0,
        1,
        false,
        false,
    );
    let count_prepared = count.map(|c| {
        prepare_custom(
            ui.ctx(),
            c,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            40.0,
            1,
            false,
            false,
        )
    });
    let total_w = m.box_rect.width()
        + count_prepared
            .as_ref()
            .map_or(0.0, |(_, cm)| 5.0 + cm.box_rect.width());
    let tab_rect = Rect::from_min_size(origin, vec2(total_w, height));
    let resp = ui.interact(tab_rect, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let cy = tab_rect.center().y - 2.0;
    paint_on_baseline(ui.painter(), sh, m, tab_rect.left(), cy + m.ascender_h * 0.5);
    if let Some((csh, cm)) = count_prepared {
        paint_on_baseline(
            ui.painter(),
            csh,
            cm,
            tab_rect.left() + m.box_rect.width() + 5.0,
            cy + cm.ascender_h * 0.5,
        );
    }

    if active {
        ui.painter().hline(
            tab_rect.left()..=tab_rect.right(),
            tab_rect.bottom() - 1.0,
            Stroke::new(2.0, ds.cs.accent().solid()),
        );
    }

    (total_w, resp.clicked())
}

// ---------------------------------------------------------------------------
// `Outline` Tab (Borderless Indented Heading List)
// ---------------------------------------------------------------------------

fn paint_outline_tab(
    ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect, headings: &[OutlineHeading],
    current_heading: Option<usize>,
    jump_to_heading: &mut Option<(String, (lb::model::text::offset_types::Grapheme, lb::model::text::offset_types::Grapheme))>,
) {
    let visible: Vec<(usize, &OutlineHeading)> = headings
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.hidden)
        .collect();

    if visible.is_empty() {
        ui.add_space(24.0);
        let (r, _) = ui.allocate_exact_size(vec2(rect.width(), 40.0), Sense::hover());
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "No headings yet. Start a line with # to add one.",
            12.5,
            18.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            rect.width(),
            2,
            false,
            false,
        );
        sh.paint(ui.painter(), r.min);
        let _ = m;
        return;
    }

    let min_level = visible.iter().map(|(_, h)| h.level).min().unwrap_or(1);
    let scroll_id = Id::unique(("u1_outline_scroll", doc_id));
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fill)
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .show(ui, |ui, _| {
                ui.add_space(12.0);
                for (orig_idx, h) in &visible {
                    let depth = h.level.saturating_sub(min_level).min(4) as f32;
                    let indent = depth * 14.0;
                    let is_current = current_heading == Some(*orig_idx);
                    let row_h = 28.0;
                    let (row_rect, resp) =
                        ui.allocate_exact_size(vec2(rect.width(), row_h), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().rect_filled(
                            row_rect,
                            CornerRadius::same(6),
                            ds.cs.neutral.ui_bg_hover(),
                        );
                    }
                    if is_current {
                        ui.painter().vline(
                            row_rect.left() + 1.0,
                            (row_rect.top() + 5.0)..=(row_rect.bottom() - 5.0),
                            Stroke::new(2.0, ds.cs.accent().solid()),
                        );
                    }
                    let ink = if is_current {
                        ds.cs.accent().text_high()
                    } else if resp.hovered() {
                        ds.cs.neutral.text_high()
                    } else {
                        ds.cs.neutral.text_low()
                    };
                    let weight = if is_current || h.level == 1 {
                        Weight::Strong
                    } else {
                        Weight::Regular
                    };
                    let text_x = row_rect.left() + 10.0 + indent;
                    let max_w = (row_rect.right() - text_x - 6.0).max(40.0);
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        &h.text,
                        13.0,
                        18.0,
                        weight,
                        ink,
                        max_w,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        text_x,
                        row_rect.center().y + m.ascender_h * 0.5,
                    );
                    if resp.clicked() {
                        *jump_to_heading = Some((h.slug.clone(), h.span));
                    }
                }
                ui.add_space(16.0);
            });
    });
}

// ---------------------------------------------------------------------------
// `Comments` List View (Unboxed Hairline-Separated Rows)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_comments_list_tab(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect,
    threads: &[CommentThread], doc_text: &str, current_user: &str,
    jump_to_range: &mut Option<Range<usize>>, queue: &mut Vec<Action>,
) {
    let resolved_all = resolve_and_sort_threads(threads, doc_text);
    let open_count = resolved_all.iter().filter(|r| !r.thread.resolved).count();
    let resolved_count = resolved_all.len() - open_count;

    let filter = app.comments.filter;
    let filtered: Vec<&ResolvedThread<'_>> = resolved_all
        .iter()
        .filter(|r| match filter {
            CommentsFilter::Open => !r.thread.resolved,
            CommentsFilter::Resolved => r.thread.resolved,
        })
        .collect();

    let now_ms = now_unix_ms();
    let scroll_id = Id::unique(("u1_comments_list_scroll", doc_id));
    let mut clicked_thread: Option<(Uuid, Option<Range<usize>>)> = None;

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fill)
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(14.0);

                // Quiet inline `Open` | `Resolved N` filter links.
                let (filt_r, _) = ui.allocate_exact_size(vec2(rect.width(), 22.0), Sense::hover());
                let fcy = filt_r.center().y;
                let mut fx = filt_r.left();

                let open_active = app.comments.filter == CommentsFilter::Open;
                let open_lbl = if open_count > 0 && !open_active {
                    format!("Open {open_count}")
                } else {
                    "Open".to_string()
                };
                let (o_w, o_clicked) = paint_filter_link(
                    ui,
                    ds,
                    pos2(fx, filt_r.top()),
                    22.0,
                    fcy,
                    &open_lbl,
                    open_active,
                    Id::unique("u1_filter_open"),
                );
                if o_clicked {
                    app.comments.filter = CommentsFilter::Open;
                }
                fx += o_w + 14.0;

                let res_active = app.comments.filter == CommentsFilter::Resolved;
                let res_lbl = if resolved_count > 0 {
                    format!("Resolved {resolved_count}")
                } else {
                    "Resolved".to_string()
                };
                let (_, r_clicked) = paint_filter_link(
                    ui,
                    ds,
                    pos2(fx, filt_r.top()),
                    22.0,
                    fcy,
                    &res_lbl,
                    res_active,
                    Id::unique("u1_filter_resolved"),
                );
                if r_clicked {
                    app.comments.filter = CommentsFilter::Resolved;
                }

                ui.add_space(14.0);

                if filtered.is_empty() {
                    let msg = match app.comments.filter {
                        CommentsFilter::Open => {
                            "No open comments yet. Select text and press ⌘⇧M, or click + above."
                        }
                        CommentsFilter::Resolved => "No resolved comments yet.",
                    };
                    let (er, _) =
                        ui.allocate_exact_size(vec2(rect.width(), 44.0), Sense::hover());
                    let (sh, _) = prepare_custom(
                        ui.ctx(),
                        msg,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        rect.width(),
                        3,
                        false,
                        false,
                    );
                    sh.paint(ui.painter(), er.min);
                    return;
                }

                for (idx, item) in filtered.iter().enumerate() {
                    if idx > 0 {
                        let (hr, _) =
                            ui.allocate_exact_size(vec2(rect.width(), 1.0), Sense::hover());
                        ui.painter().hline(
                            hr.left()..=hr.right(),
                            hr.center().y,
                            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                        );
                        ui.add_space(16.0);
                    }
                    if paint_comment_list_row(
                        ui,
                        ds,
                        doc_id,
                        rect.width(),
                        item,
                        current_user,
                        now_ms,
                        queue,
                    ) {
                        let range = match &item.state {
                            AnchorState::Anchored(r) => Some(r.clone()),
                            _ => None,
                        };
                        clicked_thread = Some((item.thread.id, range));
                    }
                    ui.add_space(16.0);
                }
            });
    });

    if let Some((thread_id, range)) = clicked_thread {
        app.comments.open_thread(doc_id, thread_id);
        if let Some(r) = range {
            *jump_to_range = Some(r);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_filter_link(
    ui: &mut Ui, ds: &DesktopDs, origin: Pos2, h: f32, cy: f32, label: &str, active: bool, id: Id,
) -> (f32, bool) {
    let weight = if active { Weight::Strong } else { Weight::Regular };
    let ink = if active { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        12.5,
        16.0,
        weight,
        ink,
        140.0,
        1,
        false,
        false,
    );
    let r = Rect::from_min_size(origin, vec2(m.box_rect.width(), h));
    let resp = ui.interact(r, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    paint_on_baseline(ui.painter(), sh, m, r.left(), cy + m.ascender_h * 0.5);
    (r.width(), resp.clicked())
}

#[allow(clippy::too_many_arguments)]
fn paint_comment_list_row(
    ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, width: f32, item: &ResolvedThread<'_>,
    current_user: &str, now_ms: i64, queue: &mut Vec<Action>,
) -> bool {
    let thread = item.thread;
    let is_stale = matches!(item.state, AnchorState::Stale);
    let amber = warm_amber(ds);

    let start_pos = ui.cursor().min;
    let mut history_clicked = false;

    // 1. Anchor quote row (`2px` warm-amber vertical rail + quoted span + subtle hover chevron).
    let (quote_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let qcy = quote_r.center().y;
    let rail_col = if is_stale { ds.cs.neutral.text_low().gamma_multiply(0.5) } else { amber };
    ui.painter().vline(
        quote_r.left() + 1.0,
        (quote_r.top() + 2.0)..=(quote_r.bottom() - 2.0),
        Stroke::new(2.0, rail_col),
    );
    let quote_text = match &thread.anchor {
        Some(a) => format!("\"{}\"", a.display_quote),
        None => "General comment".to_string(),
    };
    let quote_ink = if is_stale {
        ds.cs.neutral.text_low().gamma_multiply(0.75)
    } else {
        ds.cs.neutral.text_low()
    };
    let (q_sh, q_m) = prepare_custom(
        ui.ctx(),
        &quote_text,
        12.5,
        16.0,
        Weight::Regular,
        quote_ink,
        (width - 26.0).max(60.0),
        1,
        false,
        false,
    );
    let qx = quote_r.left() + 10.0;
    paint_on_baseline(ui.painter(), q_sh, q_m, qx, qcy + q_m.ascender_h * 0.5);
    if is_stale {
        ui.painter().hline(
            qx..=(qx + q_m.box_rect.width()),
            qcy + 0.5,
            Stroke::new(1.0, quote_ink),
        );
    }

    // 2. Stale anchor inline notice (`Original text changed · View at #seq →`).
    if is_stale {
        ui.add_space(6.0);
        let (st_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let scy = st_r.center().y;
        paint_icon_centered(
            ui.painter(),
            pos2(st_r.left() + 6.5, scy),
            phosphor::CLOCK,
            12.0,
            ds.el().icon_style,
            amber,
        );
        let (lead_sh, lead_m) = prepare_custom(
            ui.ctx(),
            "Original text changed · ",
            11.5,
            15.0,
            Weight::Regular,
            amber,
            width * 0.62,
            1,
            false,
            false,
        );
        let lead_x = st_r.left() + 16.0;
        paint_on_baseline(ui.painter(), lead_sh, lead_m, lead_x, scy + lead_m.ascender_h * 0.5);

        let link_lbl = match thread.created_at_seq {
            Some(seq) => format!("View at #{seq} →"),
            None => "View history →".to_string(),
        };
        let (lk_sh, lk_m) = prepare_custom(
            ui.ctx(),
            &link_lbl,
            11.5,
            15.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            (st_r.right() - (lead_x + lead_m.box_rect.width())).max(60.0),
            1,
            false,
            false,
        );
        let lk_x = lead_x + lead_m.box_rect.width();
        let lk_rect = Rect::from_min_size(pos2(lk_x, st_r.top()), vec2(lk_m.box_rect.width() + 4.0, 18.0));
        let lk_resp = ui.interact(lk_rect, Id::unique(("u1_stale_hist", thread.id)), Sense::click());
        if lk_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        paint_on_baseline(ui.painter(), lk_sh, lk_m, lk_x, scy + lk_m.ascender_h * 0.5);
        if lk_resp.clicked() {
            history_clicked = true;
            queue.push(A::OpenFileHistory { id: doc_id, from: None, to: thread.created_at_seq });
        }
    }

    // 3. Author header (`O1` ring avatar + `@author · time`).
    if let Some(first) = thread.messages.first() {
        ui.add_space(9.0);
        let (auth_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let acy = auth_r.center().y;
        paint_user_ring_avatar(ui, ds, pos2(auth_r.left() + 8.0, acy), 7.5, &first.author);

        let handle = format!("@{}", first.author);
        let (h_sh, h_m) = prepare_custom(
            ui.ctx(),
            &handle,
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            width * 0.6,
            1,
            false,
            false,
        );
        let hx = auth_r.left() + 22.0;
        paint_on_baseline(ui.painter(), h_sh, h_m, hx, acy + h_m.ascender_h * 0.5);

        let ago = format!(" · {}", relative_time_short(first.timestamp_ms, now_ms));
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &ago,
            11.5,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            width * 0.35,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            t_sh,
            t_m,
            hx + h_m.box_rect.width(),
            acy + t_m.ascender_h * 0.5,
        );

        // 4. 2-line body preview.
        ui.add_space(6.0);
        let (b_sh, b_m) = prepare_custom(
            ui.ctx(),
            &first.body,
            13.0,
            19.0,
            Weight::Regular,
            ds.cs.neutral.text_high().gamma_multiply(0.92),
            width,
            2,
            false,
            false,
        );
        let (body_r, _) =
            ui.allocate_exact_size(vec2(width, b_m.box_rect.height().max(19.0)), Sense::hover());
        b_sh.paint(ui.painter(), body_r.min);
    }

    // 5. Reply count + participants (`2 replies · parth, you, smail`).
    let reply_count = thread.messages.len().saturating_sub(1);
    if reply_count > 0 {
        ui.add_space(8.0);
        let (rep_r, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
        let rcy = rep_r.center().y;
        let reply_str = if reply_count == 1 {
            "1 reply".to_string()
        } else {
            format!("{reply_count} replies")
        };
        let (r_sh, r_m) = prepare_custom(
            ui.ctx(),
            &reply_str,
            12.0,
            16.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            width * 0.4,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), r_sh, r_m, rep_r.left(), rcy + r_m.ascender_h * 0.5);

        let who = format!(" · {}", format_participants_summary(&thread.messages, current_user));
        let (w_sh, w_m) = prepare_custom(
            ui.ctx(),
            &who,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            (width - r_m.box_rect.width()).max(40.0),
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            w_sh,
            w_m,
            rep_r.left() + r_m.box_rect.width(),
            rcy + w_m.ascender_h * 0.5,
        );
    }

    let end_y = ui.cursor().min.y;
    let row_rect = Rect::from_min_max(start_pos, pos2(start_pos.x + width, end_y));
    let row_resp = ui.interact(row_rect, Id::unique(("u1_thread_row", thread.id)), Sense::click());
    if row_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        paint_icon_centered(
            ui.painter(),
            pos2(quote_r.right() - 6.0, qcy),
            phosphor::CARET_RIGHT,
            11.0,
            ds.el().icon_style,
            ds.cs.accent().solid(),
        );
    }

    row_resp.clicked() && !history_clicked
}

// ---------------------------------------------------------------------------
// Focused Thread Drill-Down & New Comment Draft View
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_focused_thread_or_draft(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect,
    threads: &[CommentThread], doc_text: &str, current_user: &str,
    jump_to_range: &mut Option<Range<usize>>, pending_write: &mut Option<(CommentThread, bool)>,
    queue: &mut Vec<Action>,
) {
    let width = rect.width();
    let resolved_all = resolve_and_sort_threads(threads, doc_text);
    let open_ordered: Vec<&ResolvedThread<'_>> =
        resolved_all.iter().filter(|r| !r.thread.resolved).collect();

    let is_draft = app.comments.drafting_new.is_some();
    let active_resolved = app
        .comments
        .focused_thread
        .and_then(|id| resolved_all.iter().find(|r| r.thread.id == id));

    // If focused thread disappeared (e.g. deleted remotely), return gracefully to list.
    if !is_draft && active_resolved.is_none() {
        app.comments.focused_thread = None;
        return;
    }

    // Escape cancels draft or returns from thread drill-down to list.
    if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.comments.drafting_new = None;
        app.comments.focused_thread = None;
        app.comments.composer_text.clear();
        return;
    }

    // ── 1. Drill-down Header (`← Comments` + `‹` `›` steppers | `✓ Resolve` / `Reopen`) ──
    ui.add_space(16.0);
    let header_h = 34.0;
    let (hdr_r, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
    let hcy = hdr_r.center().y - 2.0;

    ui.painter().hline(
        hdr_r.left()..=hdr_r.right(),
        hdr_r.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // Back button (`← Comments`)
    let back_btn = Button::ghost(&ds.cs, "Comments")
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .icon(phosphor::ARROW_LEFT)
        .id(ui.make_persistent_id("u1_thread_back"));
    let back_sz = back_btn.measure_size(ui);
    let back_slot = Rect::from_min_size(
        pos2(hdr_r.left() - 6.0, hcy - ButtonSize::Compact.height() * 0.5),
        vec2(back_sz.x, ButtonSize::Compact.height()),
    );
    let back_resp = back_btn.show_in(ui, back_slot);
    if activated(&back_resp) {
        app.comments.drafting_new = None;
        app.comments.focused_thread = None;
        app.comments.composer_text.clear();
        return;
    }

    // Quiet `‹` `›` prev/next thread steppers (walking open threads in document order).
    if let Some(cur) = active_resolved {
        if open_ordered.len() > 1 {
            if let Some(pos) = open_ordered.iter().position(|r| r.thread.id == cur.thread.id) {
                let mut sx = back_slot.right() + 4.0;
                let step_sz = 24.0;

                let prev_slot = Rect::from_center_size(pos2(sx + step_sz * 0.5, hcy), vec2(step_sz, step_sz));
                let prev_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CARET_LEFT)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .id(ui.make_persistent_id("u1_thread_prev"))
                    .show_in(ui, prev_slot);
                ds::show_tooltip(ui.ctx(), ds, &prev_resp, "Previous open thread", None);
                if activated(&prev_resp) {
                    let prev_idx = if pos == 0 { open_ordered.len() - 1 } else { pos - 1 };
                    let target = open_ordered[prev_idx];
                    app.comments.open_thread(doc_id, target.thread.id);
                    if let AnchorState::Anchored(r) = &target.state {
                        *jump_to_range = Some(r.clone());
                    }
                    return;
                }
                sx = prev_slot.right() + 1.0;

                let next_slot = Rect::from_center_size(pos2(sx + step_sz * 0.5, hcy), vec2(step_sz, step_sz));
                let next_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CARET_RIGHT)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .id(ui.make_persistent_id("u1_thread_next"))
                    .show_in(ui, next_slot);
                ds::show_tooltip(ui.ctx(), ds, &next_resp, "Next open thread", None);
                if activated(&next_resp) {
                    let next_idx = (pos + 1) % open_ordered.len();
                    let target = open_ordered[next_idx];
                    app.comments.open_thread(doc_id, target.thread.id);
                    if let AnchorState::Anchored(r) = &target.state {
                        *jump_to_range = Some(r.clone());
                    }
                    return;
                }
            }
        }
    }

    // Right side of header: `✓ Resolve` / `Reopen` (or `New` caption for draft).
    if let Some(cur) = active_resolved {
        let is_resolved = cur.thread.resolved;
        let lbl = if is_resolved { "Reopen" } else { "Resolve" };
        let icon = if is_resolved {
            phosphor::ARROW_COUNTER_CLOCKWISE
        } else {
            phosphor::CHECK_CIRCLE
        };
        let res_btn = Button::ghost(&ds.cs, lbl)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(icon)
            .id(ui.make_persistent_id(("u1_thread_resolve", cur.thread.id)));
        let rsz = res_btn.measure_size(ui);
        let rslot = Rect::from_min_size(
            pos2(hdr_r.right() - rsz.x, hcy - ButtonSize::Compact.height() * 0.5),
            vec2(rsz.x, ButtonSize::Compact.height()),
        );
        let rresp = res_btn.show_in(ui, rslot);
        if activated(&rresp) {
            let mut updated = cur.thread.clone();
            updated.resolved = !updated.resolved;
            *pending_write = Some((updated, false));
            if !is_resolved {
                // Resolving an open thread returns cleanly to the list.
                app.comments.focused_thread = None;
                app.comments.composer_text.clear();
            }
            return;
        }
    } else {
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "New thread",
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            96.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            hdr_r.right() - m.box_rect.width(),
            hcy + m.ascender_h * 0.5,
        );
    }

    // ── 2. Pinned Anchor Quote Strip (`2px` amber rail + italic quote + `Jump ↗` / `View at #seq →`) ──
    let (anchor_opt, anchor_state, created_at_seq) = if let Some(cur) = active_resolved {
        (cur.thread.anchor.as_ref(), cur.state.clone(), cur.thread.created_at_seq)
    } else {
        let draft_a = app.comments.drafting_new.as_ref().and_then(|a| a.as_ref());
        let st = match draft_a {
            Some(a) => match a.resolve(doc_text) {
                Some(r) => AnchorState::Anchored(r),
                None => AnchorState::Stale,
            },
            None => AnchorState::General,
        };
        (draft_a, st, None)
    };

    ui.add_space(12.0);
    let (qstrip_r, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let qcy = qstrip_r.center().y;
    let amber = warm_amber(ds);
    let is_stale = matches!(anchor_state, AnchorState::Stale);

    // Right-aligned action (`Jump ↗` or `View at #seq →`).
    let mut quote_right = qstrip_r.right();
    match &anchor_state {
        AnchorState::Anchored(range) => {
            let (j_sh, j_m) = prepare_custom(
                ui.ctx(),
                "Jump ↗",
                12.5,
                16.0,
                Weight::Strong,
                ds.cs.accent().text_low(),
                72.0,
                1,
                false,
                false,
            );
            let jr = Rect::from_min_size(
                pos2(qstrip_r.right() - j_m.box_rect.width() - 4.0, qstrip_r.top()),
                vec2(j_m.box_rect.width() + 4.0, 24.0),
            );
            let jresp = ui.interact(jr, Id::unique("u1_quote_jump"), Sense::click());
            if jresp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            paint_on_baseline(ui.painter(), j_sh, j_m, jr.left() + 2.0, qcy + j_m.ascender_h * 0.5);
            if jresp.clicked() {
                *jump_to_range = Some(range.clone());
            }
            quote_right = jr.left() - 8.0;
        }
        AnchorState::Stale => {
            let lbl = match created_at_seq {
                Some(seq) => format!("View at #{seq} →"),
                None => "View history →".to_string(),
            };
            let (h_sh, h_m) = prepare_custom(
                ui.ctx(),
                &lbl,
                12.0,
                16.0,
                Weight::Strong,
                ds.cs.accent().text_low(),
                120.0,
                1,
                false,
                false,
            );
            let hr = Rect::from_min_size(
                pos2(qstrip_r.right() - h_m.box_rect.width() - 4.0, qstrip_r.top()),
                vec2(h_m.box_rect.width() + 4.0, 24.0),
            );
            let hresp = ui.interact(hr, Id::unique("u1_quote_stale_history"), Sense::click());
            if hresp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            paint_on_baseline(ui.painter(), h_sh, h_m, hr.left() + 2.0, qcy + h_m.ascender_h * 0.5);
            if hresp.clicked() {
                queue.push(A::OpenFileHistory { id: doc_id, from: None, to: created_at_seq });
            }
            quote_right = hr.left() - 8.0;
        }
        AnchorState::General => {}
    }

    let rail_col = if is_stale { ds.cs.neutral.text_low().gamma_multiply(0.5) } else { amber };
    ui.painter().vline(
        qstrip_r.left() + 1.0,
        (qstrip_r.top() + 3.0)..=(qstrip_r.bottom() - 3.0),
        Stroke::new(2.0, rail_col),
    );
    let q_str = match anchor_opt {
        Some(a) => format!("\"{}\"", a.display_quote),
        None => "General comment".to_string(),
    };
    let q_ink = ds.cs.neutral.text_low();
    let qx = qstrip_r.left() + 10.0;
    let q_max_w = (quote_right - qx).max(40.0);
    let (q_sh, q_m) = prepare_custom(
        ui.ctx(),
        &q_str,
        12.5,
        16.0,
        Weight::Regular,
        q_ink,
        q_max_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), q_sh, q_m, qx, qcy + q_m.ascender_h * 0.5);
    if is_stale {
        ui.painter().hline(
            qx..=(qx + q_m.box_rect.width()),
            qcy + 0.5,
            Stroke::new(1.0, q_ink),
        );
    }

    ui.add_space(12.0);
    let (qhr, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().hline(
        qhr.left()..=qhr.right(),
        qhr.center().y,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // ── 3. Reserve Bottom Borderless Hairline-Top Composer & Scrollable Conversation Above ──
    let composer_lines = app.comments.composer_text.lines().count().clamp(1, 5);
    let composer_h = (28.0 + composer_lines as f32 * 20.0).clamp(52.0, 136.0);
    let composer_top = (rect.bottom() - composer_h - 10.0).max(qhr.bottom() + 60.0);
    let conv_rect =
        Rect::from_min_max(pos2(rect.left(), qhr.bottom() + 1.0), pos2(rect.right(), composer_top));
    let composer_rect = Rect::from_min_max(
        pos2(rect.left(), composer_top),
        pos2(rect.right(), rect.bottom() - 8.0),
    );

    // Scrollable conversation (mirrored ~80% `S3` chat bubbles).
    let now_ms = now_unix_ms();
    let to_bottom = std::mem::take(&mut app.comments.scroll_to_bottom);
    let conv_scroll_id = Id::unique((
        "u1_thread_conv_scroll",
        active_resolved.map(|r| r.thread.id).unwrap_or_else(Uuid::nil),
    ));

    ui.scope_builder(UiBuilder::new().max_rect(conv_rect), |ui| {
        ui.set_clip_rect(conv_rect.intersect(ui.clip_rect()));
        ScrollView::vertical(&ds.cs, ds.el(), conv_scroll_id)
            .extent(Extent::Fill)
            .cross(conv_rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .stick_end(true)
            .scroll_to(to_bottom.then_some(f32::INFINITY))
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(16.0);

                if let Some(cur) = active_resolved {
                    for (idx, msg) in cur.thread.messages.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(16.0);
                        }
                        paint_comment_bubble(ui, ds, conv_rect.width(), msg, current_user, now_ms);
                    }
                } else {
                    let prompt = if anchor_opt.is_some() {
                        "Start a thread on this selection."
                    } else {
                        "Add a comment to this note."
                    };
                    let (er, _) =
                        ui.allocate_exact_size(vec2(conv_rect.width(), 32.0), Sense::hover());
                    let (sh, _) = prepare_custom(
                        ui.ctx(),
                        prompt,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        conv_rect.width(),
                        2,
                        false,
                        false,
                    );
                    sh.paint(ui.painter(), er.min);
                }

                ui.add_space(16.0);
            });
    });

    // ── 4. Single Borderless Hairline-Top Composer Pinned at Bottom ──
    let hint = if is_draft { "Add a comment…" } else { "Reply…" };
    let submitted = paint_bottom_composer(app, ui, ds, composer_rect, hint);
    if submitted {
        let body = app.comments.composer_text.trim().to_string();
        if !body.is_empty() {
            let author = if current_user.is_empty() {
                "you".to_string()
            } else {
                current_user.to_string()
            };
            let ts = now_unix_ms();
            let msg = CommentMessage { id: Uuid::new_v4(), author, timestamp_ms: ts, body };

            if let Some(cur) = active_resolved {
                let mut updated = cur.thread.clone();
                updated.messages.push(msg);
                *pending_write = Some((updated, false));
                app.comments.composer_text.clear();
                app.comments.scroll_to_bottom = true;
            } else if let Some(draft_anchor) = app.comments.drafting_new.take() {
                let new_id = Uuid::new_v4();
                let new_thread = CommentThread {
                    id: new_id,
                    doc_id,
                    anchor: draft_anchor,
                    created_at_seq: None,
                    created_at_ms: ts,
                    resolved: false,
                    messages: vec![msg],
                };
                *pending_write = Some((new_thread, true));
                app.comments.focused_thread = Some(new_id);
                app.comments.composer_text.clear();
                app.comments.scroll_to_bottom = true;
            }
        }
    }
}

/// Paint one message bubble using mirrored ~80% `S3` chat bubbles.
fn paint_comment_bubble(
    ui: &mut Ui, ds: &DesktopDs, col_w: f32, msg: &CommentMessage, current_user: &str, now_ms: i64,
) {
    let is_self = !current_user.is_empty() && msg.author == current_user;
    let ago = relative_time_short(msg.timestamp_ms, now_ms);

    // Attribution line above bubble.
    let (meta_r, _) = ui.allocate_exact_size(vec2(col_w, 18.0), Sense::hover());
    let mcy = meta_r.center().y;

    if is_self {
        let lbl = format!("you · {ago}");
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &lbl,
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            col_w * 0.7,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            meta_r.right() - m.box_rect.width() - 2.0,
            mcy + m.ascender_h * 0.5,
        );
    } else {
        paint_user_ring_avatar(ui, ds, pos2(meta_r.left() + 8.0, mcy), 7.5, &msg.author);
        let handle = format!("@{}", msg.author);
        let (h_sh, h_m) = prepare_custom(
            ui.ctx(),
            &handle,
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            col_w * 0.6,
            1,
            false,
            false,
        );
        let hx = meta_r.left() + 22.0;
        paint_on_baseline(ui.painter(), h_sh, h_m, hx, mcy + h_m.ascender_h * 0.5);

        let ago_str = format!(" · {ago}");
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &ago_str,
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            col_w * 0.35,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            t_sh,
            t_m,
            hx + h_m.box_rect.width(),
            mcy + t_m.ascender_h * 0.5,
        );
    }

    ui.add_space(6.0);

    // Content-sized mirrored bubble (~80% max width).
    let pad_x = 12.0;
    let pad_y = 9.0;
    let max_bubble_w = (col_w * 0.84).max(120.0).min(col_w);
    let max_text_w = (max_bubble_w - pad_x * 2.0).max(60.0);

    let (b_sh, b_m) = prepare_custom(
        ui.ctx(),
        &msg.body,
        TextRole::Ui.size(),
        20.0,
        Weight::Regular,
        ds.cs.neutral.text_high(),
        max_text_w,
        40,
        false,
        false,
    );
    let bubble_w = (b_m.box_rect.width().ceil() + pad_x * 2.0).clamp(64.0, max_bubble_w);
    let bubble_h = pad_y * 2.0 + b_m.box_rect.height().max(20.0);

    let (row_r, _) = ui.allocate_exact_size(vec2(col_w, bubble_h), Sense::hover());
    let bubble_r = if is_self {
        Rect::from_min_max(pos2(row_r.right() - bubble_w, row_r.top()), row_r.max)
    } else {
        Rect::from_min_size(row_r.min, vec2(bubble_w, bubble_h))
    };

    let (fill, corners) = if is_self {
        (ds.cs.accent().ui_bg(), SELF_BUBBLE_CORNERS)
    } else {
        (ds.cs.neutral.subtle_bg(), OTHER_BUBBLE_CORNERS)
    };
    ui.painter().rect_filled(bubble_r, corners, fill);
    if is_self {
        ui.painter().rect_stroke(
            bubble_r,
            corners,
            Stroke::new(STROKE_HAIRLINE, ds.cs.accent().border_subtle()),
            StrokeKind::Inside,
        );
    }

    b_sh.paint(ui.painter(), pos2(bubble_r.left() + pad_x, bubble_r.top() + pad_y));
}

/// Borderless hairline-top bottom composer: `Enter` submits, `Shift+Enter` inserts newline.
fn paint_bottom_composer(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, hint: &str,
) -> bool {
    // Top hairline separator.
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let composer_id = CommentsState::composer_id();
    let has_focus = ui.memory(|m| m.has_focus(composer_id));
    let mut submit = false;

    // Intercept plain `Enter` (without Shift) before TextEdit consumes it so `Shift+Enter`
    // naturally inserts a newline while `Enter` submits cleanly.
    if has_focus {
        let enter_without_shift = ui.ctx().input_mut(|i| {
            if !i.modifiers.shift && !i.modifiers.command && !i.modifiers.alt {
                i.consume_key(Modifiers::NONE, Key::Enter)
            } else {
                false
            }
        });
        if enter_without_shift {
            submit = true;
        }
    }

    let send_d = 28.0;
    let content_top = rect.top() + 10.0;
    let text_rect = Rect::from_min_max(
        pos2(rect.left(), content_top),
        pos2((rect.right() - send_d - 10.0).max(rect.left() + 80.0), rect.bottom()),
    );

    ui.scope_builder(UiBuilder::new().max_rect(text_rect), |ui| {
        let resp = ui.add_sized(
            text_rect.size(),
            TextEdit::multiline(&mut app.comments.composer_text)
                .id(composer_id)
                .frame(egui::Frame::NONE)
                .desired_width(text_rect.width())
                .desired_rows(1)
                .hint_text(hint)
                .font(egui::FontId::proportional(13.5))
                .text_color(ds.cs.neutral.text_high()),
        );
        if std::mem::take(&mut app.comments.composer_focus_requested) {
            resp.request_focus();
        }
    });

    // Right-aligned circular send icon button (`↑`).
    let can_send = !app.comments.composer_text.trim().is_empty();
    let send_center = pos2(rect.right() - send_d * 0.5, content_top + 14.0);
    let send_rect = Rect::from_center_size(send_center, vec2(send_d, send_d));
    let send_resp = ui.interact(send_rect, Id::unique("u1_composer_send"), Sense::click());
    if can_send && send_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let circle_fill = if can_send {
        if send_resp.hovered() {
            ds.cs.accent().solid_hover()
        } else {
            ds.cs.accent().solid()
        }
    } else {
        ds.cs.neutral.ui_bg()
    };
    let arrow_ink = if can_send { ds.cs.accent().on_solid } else { ds.cs.neutral.text_low() };
    ui.painter()
        .circle_filled(send_center, send_d * 0.5, circle_fill);
    paint_icon_centered(
        ui.painter(),
        send_center,
        phosphor::ARROW_UP,
        14.0,
        ds.el().icon_style,
        arrow_ink,
    );
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &send_resp,
        if can_send { "Send · Enter" } else { "Type a comment" },
        None,
    );

    if can_send && send_resp.clicked() {
        submit = true;
    }

    submit
}

// ---------------------------------------------------------------------------
// Shared Visual Primitives (`O1` Canonical Ring Avatar & Warm Amber)
// ---------------------------------------------------------------------------

fn warm_amber(ds: &DesktopDs) -> Color32 {
    ds.cs.scale(Hue::Yellow).solid()
}

/// Paint a canonical `O1` ring avatar using `workspace_rs::theme::palette_v2::username_color`.
fn paint_user_ring_avatar(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, username: &str,
) {
    let _canonical_pal = username_color(username);
    ds::paint_presence_ring_avatar(
        ui,
        ds,
        center,
        radius,
        PresenceAvatar { username, editing: true },
        ds.cs.neutral.app_bg(),
    );
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_rs::file_cache::FileCache;

    fn mk_file(id: Uuid, parent: Uuid, name: &str, file_type: FileType) -> File {
        File {
            id,
            parent,
            name: name.to_string(),
            file_type,
            last_modified: 0,
            last_modified_by: "travis".to_string(),
            owner: "travis".to_string(),
            shares: Vec::new(),
            size_bytes: 0,
            color: None,
            is_archived: false,
        }
    }

    #[test]
    fn comment_thread_json_serialization_round_trip() {
        let doc_id = Uuid::new_v4();
        let thread_id = Uuid::new_v4();
        let doc = "Clients push encrypted deltas via server-ordered sequence numbers rather than local clocks.";
        let start = doc.find("server-ordered sequence numbers").unwrap();
        let anchor = CommentAnchor::from_doc_range(doc, start..(start + 31)).unwrap();

        let thread = CommentThread {
            id: thread_id,
            doc_id,
            anchor: Some(anchor),
            created_at_seq: Some(38),
            created_at_ms: 1_760_000_000_000,
            resolved: false,
            messages: vec![
                CommentMessage {
                    id: Uuid::new_v4(),
                    author: "parth".to_string(),
                    timestamp_ms: 1_760_000_000_000,
                    body: "Should sequence IDs reset per epoch?".to_string(),
                },
                CommentMessage {
                    id: Uuid::new_v4(),
                    author: "travis".to_string(),
                    timestamp_ms: 1_760_000_120_000,
                    body: "Monotonic per file.".to_string(),
                },
            ],
        };

        let json = serde_json::to_string_pretty(&thread).unwrap();
        let parsed: CommentThread = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, thread);
        assert_eq!(
            comment_attachment_filename(thread_id),
            format!(".comment-{thread_id}.lbcomment")
        );
    }

    #[test]
    fn document_order_sorting_and_stale_anchor_detection() {
        let doc = "Alpha section has first phrase here.\n\nBeta section has second phrase here.";
        let doc_id = Uuid::new_v4();

        let p1 = doc.find("first phrase").unwrap();
        let p2 = doc.find("second phrase").unwrap();

        let t_second = CommentThread {
            id: Uuid::from_u128(1),
            doc_id,
            anchor: CommentAnchor::from_doc_range(doc, p2..(p2 + "second phrase".len())),
            created_at_seq: Some(12),
            created_at_ms: 100,
            resolved: false,
            messages: vec![],
        };
        let t_stale = CommentThread {
            id: Uuid::from_u128(2),
            doc_id,
            anchor: Some(CommentAnchor {
                prefix: Some("before ".into()),
                text_start: "optimistic lease expiry after 90s".into(),
                text_end: None,
                suffix: None,
                display_quote: "optimistic lease expiry after 90s".into(),
            }),
            created_at_seq: Some(38),
            created_at_ms: 50,
            resolved: false,
            messages: vec![],
        };
        let t_general = CommentThread {
            id: Uuid::from_u128(3),
            doc_id,
            anchor: None,
            created_at_seq: Some(40),
            created_at_ms: 300,
            resolved: false,
            messages: vec![],
        };
        let t_first = CommentThread {
            id: Uuid::from_u128(4),
            doc_id,
            anchor: CommentAnchor::from_doc_range(doc, p1..(p1 + "first phrase".len())),
            created_at_seq: Some(10),
            created_at_ms: 200,
            resolved: false,
            messages: vec![],
        };

        let threads = vec![t_second, t_stale, t_general, t_first];
        let ordered = resolve_and_sort_threads(&threads, doc);

        // Order must be: General -> Anchored(first) -> Anchored(second) -> Stale.
        assert_eq!(ordered[0].thread.id, Uuid::from_u128(3));
        assert_eq!(ordered[0].state, AnchorState::General);

        assert_eq!(ordered[1].thread.id, Uuid::from_u128(4));
        assert_eq!(ordered[1].state, AnchorState::Anchored(p1..(p1 + "first phrase".len())));

        assert_eq!(ordered[2].thread.id, Uuid::from_u128(1));
        assert_eq!(ordered[2].state, AnchorState::Anchored(p2..(p2 + "second phrase".len())));

        assert_eq!(ordered[3].thread.id, Uuid::from_u128(2));
        assert_eq!(ordered[3].state, AnchorState::Stale);
    }

    #[test]
    fn lbcomment_files_are_filtered_out_of_user_attachments() {
        let root = Uuid::new_v4();
        let note = Uuid::new_v4();
        let att_dir = Uuid::new_v4();
        let img = Uuid::new_v4();
        let pdf = Uuid::new_v4();
        let comment = Uuid::new_v4();
        let thread_id = Uuid::new_v4();

        let mut cache = FileCache::from_owned_and_shared(
            mk_file(root, root, "root", FileType::Folder),
            [
                mk_file(note, root, "architecture.md", FileType::Document),
                mk_file(
                    att_dir,
                    root,
                    &attachments::attachment_folder_name(note),
                    FileType::Folder,
                ),
                mk_file(img, att_dir, "hero.png", FileType::Document),
                mk_file(pdf, att_dir, "spec.pdf", FileType::Document),
                mk_file(
                    comment,
                    att_dir,
                    &comment_attachment_filename(thread_id),
                    FileType::Document,
                ),
            ],
            [],
        );
        cache.set_overlay_attachment_folders([(att_dir, note)]);

        // Raw attachment_files contains all 3 companion files (so lifecycle moves/deletes include comments).
        assert_eq!(cache.attachment_files(note).len(), 3);

        // User-facing attachments exclude `.lbcomment` threads cleanly.
        let user_atts = attachments::user_attachment_files(&cache, note);
        let ids: Vec<Uuid> = user_atts.iter().map(|f| f.id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&img));
        assert!(ids.contains(&pdf));
        assert!(!ids.contains(&comment));
        assert!(is_comment_attachment_name(&comment_attachment_filename(thread_id)));
        assert!(!is_comment_attachment_name("hero.png"));
    }
}
