//! Pure `DH3` File History & Real-Editor Diff View (`Destination::FileHistory`).
//!
//! Renders inside the document tab below the normal `40pt` Object Bar (never a
//! full-screen wall). Pairs Lockbook's real read-only [`MarkdownEditor`] (clean
//! `Version` or merged inline `Changes` with semantic span washes, strikethrough,
//! left-gutter change rails, and full-row code-block diff tints) with an unframed
//! `U1` pure-whitespace right revision rail (`Version | Changes`, compact `SC1`
//! QuickTime dimmed-mask uniform-tick scrubber, and human-grouped editing
//! sessions with a `Before ↔ After` range spine).
//!
//! All `doc_history` / `ShadowHistoryStore` / sidecar IO, snapshot replay,
//! session clustering, and 1-line session summaries execute off the UI thread.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use chrono::{Datelike, Local, TimeZone};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Id, Layout, Pos2, Rect, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use lb::Uuid;
use lb::model::file::FileColor;
use similar::{ChangeTag, TextDiff};
use workspace_rs::file_cache::FilesExt;
use workspace_rs::show::DocType;
use workspace_rs::tab::markdown_editor::{
    DiffLineOverlay, DiffRailKind, DiffSpanKind, DiffSpanOverlay, Editor as MarkdownEditor,
};
use workspace_rs::theme::palette_v2::{Mode, username_color};

use crate::components::domain::activity_view::SESSION_IDLE_GAP_MS;
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, PrimaryFill, SecondaryStyle, SurfaceGround, activated},
    kit::color::{Hue, contrast_label_on},
    kit::elements::{IconStyle, paint_icon_centered},
    kit::scroll::{Edge, Extent, ScrollView},
    kit::space::{
        Space as DsSpace, stable_centered_column_rect, stable_content_center_x,
    },
    kit::text::{Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{ThemeExt, claim, phosphor, place_at};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};

const RAIL_W: f32 = 268.0;
const RAIL_GUTTER: f32 = 48.0;
const RAIL_RIGHT_PAD: f32 = 24.0;
const WIDE_BREAKPOINT: f32 = 840.0;
const CONTEXT_STRIP_H: f32 = 46.0;

const COMPACT_TRACK_H: f32 = 30.0;
const COMPACT_TICK_H: f32 = 14.0;
const TICK_STROKE_W: f32 = 1.5;
const COMPACT_HANDLE_W: f32 = 8.0;
const COMPACT_TRACK_INSET_X: f32 = 10.0;

/// Strict 2-state view mode inside `DH3` (NO side-by-side split).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HistoryViewMode {
    /// Clean target revision rendered in Lockbook's real read-only Markdown editor.
    Version,
    /// Inline word/span + block + code-row diff rendered in the real Markdown editor.
    #[default]
    Changes,
}

impl HistoryViewMode {
    const ALL: [Self; 2] = [Self::Version, Self::Changes];

    const fn label(self) -> &'static str {
        match self {
            Self::Version => "Version",
            Self::Changes => "Changes",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Version => phosphor::FILE_TEXT,
            Self::Changes => phosphor::SWAP,
        }
    }
}

/// One replayed document revision snapshot.
#[derive(Clone, Debug)]
pub struct HistoryRevision {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub author: String,
    pub bytes: Vec<u8>,
    pub text: Option<Arc<str>>,
}

/// Human-grouped editing session (15-min idle gap per author, newest-first in UI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistorySession {
    /// Inclusive oldest revision index in `LoadedHistory::revisions`.
    pub first_rev_idx: usize,
    /// Inclusive newest revision index in `LoadedHistory::revisions`.
    pub last_rev_idx: usize,
    /// Revision index immediately before this session (`None` for the initial session).
    pub baseline_rev_idx: Option<usize>,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub author: String,
    pub edit_count: usize,
    pub lines_added: usize,
    pub lines_removed: usize,
    /// Cached 1-line summary of the first changed heading or line (computed off-thread).
    pub summary: String,
}

#[derive(Clone, Debug)]
struct LoadedHistory {
    file_id: Uuid,
    revisions: Vec<HistoryRevision>,
    /// Clustered editing sessions ordered **newest-first** for the right rail.
    sessions: Vec<HistorySession>,
    is_legacy: bool,
    load_error: Option<String>,
}

/// Pure clamped `[from..to]` revision index range for the `SC1` scrubber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubRange {
    pub from: usize,
    pub to: usize,
}

impl ScrubRange {
    /// Resolve optional sequence numbers against `seqs` (ordered oldest → newest)
    /// into valid clamped indices. Guarantees `from < to` whenever `seqs.len() >= 2`.
    pub fn resolve(seqs: &[u64], from_seq: Option<u64>, to_seq: Option<u64>) -> Self {
        let len = seqs.len();
        if len <= 1 {
            return Self { from: 0, to: 0 };
        }
        let find_idx = |target: u64| -> usize {
            if let Some(exact) = seqs.iter().position(|&s| s == target) {
                exact
            } else {
                seqs.iter().rposition(|&s| s <= target).unwrap_or(0)
            }
        };
        let mut to = to_seq.map(find_idx).unwrap_or(len - 1).min(len - 1);
        if to == 0 && from_seq.is_some() {
            to = 1;
        }
        let from = match from_seq {
            Some(f) => find_idx(f).min(to.saturating_sub(1)),
            None => to.saturating_sub(1),
        };
        Self { from, to }
    }

    /// Drag the left bracket handle toward `target`, clamping `0 <= from < to`.
    pub fn drag_left(self, target: usize, len: usize) -> Self {
        if len <= 1 {
            return Self { from: 0, to: 0 };
        }
        let to = self.to.clamp(1, len - 1);
        let from = target.min(to - 1);
        Self { from, to }
    }

    /// Drag the right bracket handle toward `target`, clamping `from < to < len`.
    pub fn drag_right(self, target: usize, len: usize) -> Self {
        if len <= 1 {
            return Self { from: 0, to: 0 };
        }
        let from = self.from.min(len - 2);
        let to = target.clamp(from + 1, len - 1);
        Self { from, to }
    }

    /// Pan the whole bracket by `delta` revisions while preserving `span = to - from`.
    pub fn pan(self, delta: isize, len: usize) -> Self {
        if len <= 1 {
            return Self { from: 0, to: 0 };
        }
        let span = self.to.saturating_sub(self.from).clamp(1, len - 1);
        let max_from = (len - 1 - span) as isize;
        let next_from = (self.from as isize + delta).clamp(0, max_from) as usize;
        Self { from: next_from, to: next_from + span }
    }
}

/// Compute horizontal tick X positions in `[left, right]` from revision timestamps,
/// preserving horizontal clustering while preventing overlapping ticks.
pub fn compute_tick_xs(timestamps: &[i64], left: f32, right: f32, min_gap: f32) -> Vec<f32> {
    let n = timestamps.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![(left + right) * 0.5];
    }
    let width = (right - left).max(1.0);
    let min_t = timestamps.iter().copied().min().unwrap_or(0);
    let max_t = timestamps.iter().copied().max().unwrap_or(min_t);
    let span_t = (max_t - min_t).max(0) as f64;

    let mut xs: Vec<f32> = if span_t < 1.0 {
        (0..n)
            .map(|i| left + width * (i as f32) / ((n - 1) as f32))
            .collect()
    } else {
        timestamps
            .iter()
            .map(|&t| {
                let u = ((t - min_t) as f64 / span_t).clamp(0.0, 1.0) as f32;
                left + u * width
            })
            .collect()
    };

    let eff_gap = min_gap.min(width / ((n - 1) as f32));
    for i in 1..n {
        if xs[i] < xs[i - 1] + eff_gap {
            xs[i] = xs[i - 1] + eff_gap;
        }
    }
    if xs[n - 1] > right {
        let excess = xs[n - 1] - right;
        xs[n - 1] = right;
        for i in (0..n - 1).rev() {
            let ceiling = xs[i + 1] - eff_gap;
            if xs[i] > ceiling {
                xs[i] = ceiling.max(left);
            } else if excess > 0.0 && xs[i] > left {
                break;
            }
        }
    }
    xs
}

/// Merged inline-diff document ready to feed into Lockbook's real read-only
/// [`MarkdownEditor`] with exact UTF-8 byte span overlays and per-line rails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltInlineDiff {
    pub markdown: String,
    pub diff_spans: Vec<DiffSpanOverlay>,
    pub diff_lines: BTreeMap<usize, DiffLineOverlay>,
    pub lines_added: usize,
    pub lines_removed: usize,
}

#[derive(Clone, Debug)]
struct CachedInlineDiff {
    key: (Uuid, usize, usize, bool),
    built: BuiltInlineDiff,
}

struct CachedHistoryEditor {
    file_id: Uuid,
    ext: String,
    content_key: Option<(Uuid, usize, usize, HistoryViewMode, bool)>,
    editor: MarkdownEditor,
}

#[derive(Clone, Copy, Debug)]
enum ScrubDrag {
    Left,
    Right,
    Pan { anchor_x: f32, orig: ScrubRange },
    VersionPlayhead,
}

/// Persistent UI + async worker state for `Destination::FileHistory`, stored on [`ShellApp`].
pub struct FileHistoryViewState {
    cached_key: Option<(Uuid, u64, u64)>,
    gen: Arc<AtomicU64>,
    loading: Arc<AtomicBool>,
    result: Arc<Mutex<Option<(u64, LoadedHistory)>>>,
    loaded: Option<LoadedHistory>,
    pub mode: HistoryViewMode,
    range: ScrubRange,
    synced_dest: Option<(Uuid, Option<u64>, Option<u64>)>,
    drag: Option<ScrubDrag>,
    cached_diff: Option<CachedInlineDiff>,
    cached_editor: Option<CachedHistoryEditor>,
}

impl Default for FileHistoryViewState {
    fn default() -> Self {
        Self {
            cached_key: None,
            gen: Arc::new(AtomicU64::new(0)),
            loading: Arc::new(AtomicBool::new(false)),
            result: Arc::new(Mutex::new(None)),
            loaded: None,
            mode: HistoryViewMode::Changes,
            range: ScrubRange { from: 0, to: 0 },
            synced_dest: None,
            drag: None,
            cached_diff: None,
            cached_editor: None,
        }
    }
}

impl FileHistoryViewState {
    #[allow(clippy::too_many_arguments)]
    fn sync_worker(
        &mut self, ready: &crate::shell::session::Ready,
        shadow_store: crate::shell::shadow_history::ShadowHistoryStore,
        remote: Option<crate::shell::dev_sidecar::SidecarHistoryRemote>, history_epoch: u64,
        file_id: Uuid, from_seq: Option<u64>, to_seq: Option<u64>, ctx: &egui::Context,
    ) {
        // Absorb any completed off-thread history load first.
        let active_gen = self.gen.load(Ordering::SeqCst);
        let mut newly_loaded = false;
        if let Ok(mut guard) = self.result.try_lock() {
            if let Some((done_gen, hist)) = guard.take() {
                if done_gen == active_gen {
                    self.loaded = Some(hist);
                    self.cached_diff = None;
                    if let Some(ed) = self.cached_editor.as_mut() {
                        ed.content_key = None;
                    }
                    newly_loaded = true;
                }
            }
        }

        let key = (file_id, ready.files_epoch, history_epoch);
        if self.cached_key != Some(key) {
            self.cached_key = Some(key);
            self.synced_dest = None;
            self.drag = None;
            self.cached_diff = None;
            if self.loaded.as_ref().is_some_and(|l| l.file_id != file_id) {
                self.loaded = None;
            }
            if self.cached_editor.as_ref().is_some_and(|e| e.file_id != file_id) {
                self.cached_editor = None;
            }

            let next_gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
            self.loading.store(true, Ordering::SeqCst);

            let (fallback_ts, fallback_author, is_shared) = {
                let files = ready.workspace.files.read().unwrap();
                let acct = ready.workspace.account.username.clone();
                let shared =
                    crate::shell::dev_sidecar::PresenceStore::is_file_shared(&*files, file_id);
                let (ts, author) = files
                    .get_by_id(file_id)
                    .map(|f| {
                        let author = if !f.last_modified_by.trim().is_empty() {
                            f.last_modified_by.clone()
                        } else if !acct.is_empty() {
                            acct.clone()
                        } else {
                            "you".to_string()
                        };
                        (f.last_modified as i64, author)
                    })
                    .unwrap_or((0, acct));
                (ts, author, shared)
            };

            let core = ready.workspace.core.clone();
            let ctx = ctx.clone();
            let gen_ref = Arc::clone(&self.gen);
            let loading_ref = Arc::clone(&self.loading);
            let result_ref = Arc::clone(&self.result);

            thread::spawn(move || {
                let loaded = load_history_off_thread(
                    &core,
                    &shadow_store,
                    remote.as_ref(),
                    file_id,
                    is_shared,
                    fallback_ts,
                    &fallback_author,
                );
                if gen_ref.load(Ordering::SeqCst) == next_gen {
                    if let Ok(mut guard) = result_ref.lock() {
                        *guard = Some((next_gen, loaded));
                    }
                    loading_ref.store(false, Ordering::SeqCst);
                    ctx.request_repaint();
                }
            });
        }

        // Sync `range` and initial mode whenever destination or loaded revisions change.
        let dest_key = (file_id, from_seq, to_seq);
        if newly_loaded || self.synced_dest != Some(dest_key) {
            if let Some(loaded) = &self.loaded {
                if loaded.file_id == file_id {
                    let seqs: Vec<u64> = loaded.revisions.iter().map(|r| r.seq).collect();
                    if from_seq.is_none() && to_seq.is_none() && loaded.sessions.len() >= 2 {
                        // Default on fresh open: compare the latest session against the previous session.
                        let latest = &loaded.sessions[0];
                        let from = latest
                            .baseline_rev_idx
                            .unwrap_or(latest.first_rev_idx.saturating_sub(1));
                        let to = latest.last_rev_idx;
                        self.range = if from < to {
                            ScrubRange { from, to }
                        } else {
                            ScrubRange::resolve(&seqs, from_seq, to_seq)
                        };
                    } else {
                        self.range = ScrubRange::resolve(&seqs, from_seq, to_seq);
                    }
                    if loaded.revisions.len() <= 1 || (self.range.to == 0 && from_seq.is_none()) {
                        self.mode = HistoryViewMode::Version;
                    } else if from_seq.is_none() && to_seq.is_some() {
                        self.mode = HistoryViewMode::Version;
                    } else if from_seq.is_some() || newly_loaded {
                        self.mode = HistoryViewMode::Changes;
                    }
                    self.synced_dest = Some(dest_key);
                }
            }
        }
    }
}

fn load_history_off_thread(
    core: &lb::blocking::Lb, shadow_store: &crate::shell::shadow_history::ShadowHistoryStore,
    remote: Option<&crate::shell::dev_sidecar::SidecarHistoryRemote>, file_id: Uuid,
    is_shared: bool, fallback_ts: i64, fallback_author: &str,
) -> LoadedHistory {
    let mut unified = crate::shell::shadow_history::load_unified_revisions(
        core,
        shadow_store,
        remote,
        file_id,
        is_shared,
        fallback_author,
    );

    if !unified.is_empty() {
        if let Ok(current_bytes) = core.read_document(file_id) {
            let cur_hash = crate::shell::shadow_history::content_hash(&current_bytes);
            if unified.last().is_some_and(|last| last.content_hash != cur_hash) {
                let next_seq = unified.last().map(|r| r.seq + 1).unwrap_or(1);
                let ts = fallback_ts.max(unified.last().map(|r| r.timestamp_ms).unwrap_or(0));
                unified.push(crate::shell::shadow_history::UnifiedRevision {
                    seq: next_seq,
                    timestamp_ms: ts,
                    author: fallback_author.to_string(),
                    bytes: current_bytes,
                    content_hash: cur_hash,
                });
            }
        }
        let revisions: Vec<HistoryRevision> = unified
            .into_iter()
            .map(|u| {
                let text = std::str::from_utf8(&u.bytes).ok().map(Arc::<str>::from);
                HistoryRevision {
                    seq: u.seq,
                    timestamp_ms: u.timestamp_ms,
                    author: u.author,
                    bytes: u.bytes,
                    text,
                }
            })
            .collect();
        let sessions = cluster_revisions_into_sessions(&revisions, SESSION_IDLE_GAP_MS);
        return LoadedHistory { file_id, revisions, sessions, is_legacy: false, load_error: None };
    }

    match core.read_document(file_id) {
        Ok(bytes) => {
            let text = std::str::from_utf8(&bytes).ok().map(Arc::<str>::from);
            let revisions = vec![HistoryRevision {
                seq: 0,
                timestamp_ms: fallback_ts,
                author: fallback_author.to_string(),
                bytes,
                text,
            }];
            let sessions = cluster_revisions_into_sessions(&revisions, SESSION_IDLE_GAP_MS);
            LoadedHistory { file_id, revisions, sessions, is_legacy: true, load_error: None }
        }
        Err(err) => LoadedHistory {
            file_id,
            revisions: Vec::new(),
            sessions: Vec::new(),
            is_legacy: true,
            load_error: Some(format!("Couldn’t load document history: {err}")),
        },
    }
}

/// Rewind backward from `hist.content` across `hist.entries` to reconstruct the exact
/// document bytes at every revision index `0..hist.entries.len()`.
pub fn reconstruct_all_snapshots(hist: &lb::io::documents::history::DocHistory) -> Vec<Vec<u8>> {
    let n = hist.entries.len();
    if n == 0 {
        return Vec::new();
    }
    let mut snapshots = vec![Vec::new(); n];
    let mut cur = hist.content.clone();
    snapshots[n - 1] = cur.clone();

    for i in (1..n).rev() {
        let edits = &hist.entries[i].edits;
        for edit in edits.iter().rev() {
            if let Some(end) = edit.at.checked_add(edit.inserted.len()) {
                if end <= cur.len() && &cur[edit.at..end] == edit.inserted.as_slice() {
                    cur.splice(edit.at..end, edit.removed.iter().copied());
                }
            }
        }
        snapshots[i - 1] = cur.clone();
    }
    snapshots
}

/// Cluster granular document revisions (ordered oldest → newest) into human-readable
/// editing sessions using the same per-author `idle_gap_ms` rule as `activity_view.rs`,
/// computing cached diff line stats and 1-line summaries off-thread.
///
/// Returned ordered **newest-first** so index `0` is the latest session at the top of the rail.
pub fn cluster_revisions_into_sessions(
    revisions: &[HistoryRevision], idle_gap_ms: i64,
) -> Vec<HistorySession> {
    if revisions.is_empty() {
        return Vec::new();
    }

    // Group chronologically first (oldest -> newest).
    struct RawCluster {
        first_rev_idx: usize,
        last_rev_idx: usize,
        baseline_rev_idx: Option<usize>,
        started_at_ms: i64,
        ended_at_ms: i64,
        author: String,
        edit_count: usize,
    }

    let mut clusters: Vec<RawCluster> = Vec::new();
    for (idx, rev) in revisions.iter().enumerate() {
        let can_merge = clusters.last().is_some_and(|cur| {
            cur.author == rev.author
                && rev.timestamp_ms.saturating_sub(cur.ended_at_ms) <= idle_gap_ms
                && rev.timestamp_ms >= cur.ended_at_ms.saturating_sub(idle_gap_ms)
        });
        if can_merge {
            if let Some(cur) = clusters.last_mut() {
                cur.last_rev_idx = idx;
                cur.ended_at_ms = cur.ended_at_ms.max(rev.timestamp_ms);
                cur.started_at_ms = cur.started_at_ms.min(rev.timestamp_ms);
                cur.edit_count += 1;
            }
        } else {
            let baseline_rev_idx = clusters.last().map(|prev| prev.last_rev_idx);
            clusters.push(RawCluster {
                first_rev_idx: idx,
                last_rev_idx: idx,
                baseline_rev_idx,
                started_at_ms: rev.timestamp_ms,
                ended_at_ms: rev.timestamp_ms,
                author: rev.author.clone(),
                edit_count: 1,
            });
        }
    }

    let mut sessions: Vec<HistorySession> = clusters
        .into_iter()
        .map(|c| {
            let before_text = c
                .baseline_rev_idx
                .and_then(|i| revisions[i].text.as_deref())
                .unwrap_or("");
            let after_text = revisions[c.last_rev_idx].text.as_deref();
            let (lines_added, lines_removed, summary) = match after_text {
                Some(after) => summarize_session_diff(before_text, after, c.baseline_rev_idx.is_none()),
                None => (0, 0, "Updated binary content".to_string()),
            };
            HistorySession {
                first_rev_idx: c.first_rev_idx,
                last_rev_idx: c.last_rev_idx,
                baseline_rev_idx: c.baseline_rev_idx,
                started_at_ms: c.started_at_ms,
                ended_at_ms: c.ended_at_ms,
                author: c.author,
                edit_count: c.edit_count,
                lines_added,
                lines_removed,
                summary,
            }
        })
        .collect();

    sessions.reverse();
    sessions
}

fn summarize_session_diff(old_text: &str, new_text: &str, is_initial: bool) -> (usize, usize, String) {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut first_inserted_heading: Option<String> = None;
    let mut first_inserted_line: Option<String> = None;
    let mut first_deleted_line: Option<String> = None;

    for change in diff.iter_all_changes() {
        let raw = change.value().trim_end_matches(['\r', '\n']);
        match change.tag() {
            ChangeTag::Insert => {
                added += 1;
                let trimmed = raw.trim();
                if !trimmed.is_empty() && !trimmed.starts_with("```") && !trimmed.starts_with("~~~") {
                    if first_inserted_heading.is_none() && trimmed.starts_with('#') {
                        let clean = clean_summary_snippet(trimmed);
                        if !clean.is_empty() {
                            first_inserted_heading = Some(clean);
                        }
                    } else if first_inserted_line.is_none() {
                        let clean = clean_summary_snippet(trimmed);
                        if !clean.is_empty() {
                            first_inserted_line = Some(clean);
                        }
                    }
                }
            }
            ChangeTag::Delete => {
                removed += 1;
                let trimmed = raw.trim();
                if first_deleted_line.is_none()
                    && !trimmed.is_empty()
                    && !trimmed.starts_with("```")
                    && !trimmed.starts_with("~~~")
                {
                    let clean = clean_summary_snippet(trimmed);
                    if !clean.is_empty() {
                        first_deleted_line = Some(clean);
                    }
                }
            }
            ChangeTag::Equal => {}
        }
    }

    let summary = if let Some(h) = first_inserted_heading {
        if is_initial {
            format!("Initial · {h}")
        } else {
            h
        }
    } else if let Some(line) = first_inserted_line {
        line
    } else if let Some(del) = first_deleted_line {
        format!("Removed · {del}")
    } else if is_initial {
        "Initial version".to_string()
    } else {
        "Minor formatting update".to_string()
    };

    (added, removed, summary)
}

fn clean_summary_snippet(line: &str) -> String {
    let mut s = line.trim();
    // Skip pure Markdown table divider rows like `| --- | :---: |`.
    if s.contains('|')
        && s.chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
    {
        return String::new();
    }
    // Strip Markdown table pipes (`| col1 | col2 |` -> `col1 · col2`).
    let table_joined;
    if s.contains('|') {
        let cells: Vec<&str> = s
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect();
        if cells.is_empty() {
            return String::new();
        }
        table_joined = cells.join(" · ");
        s = &table_joined;
    }
    // Strip common leading Markdown block syntax.
    s = s.trim_start_matches('#').trim_start();
    for p in ["- [x] ", "- [X] ", "- [ ] ", "- ", "* ", "+ ", "> "] {
        if let Some(rest) = s.strip_prefix(p) {
            s = rest.trim_start();
            break;
        }
    }
    // Strip simple inline markers for readable 1-line summary.
    let cleaned: String = s
        .replace("**", "")
        .replace("__", "")
        .replace(['`', '|'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    truncate_chars(&cleaned, 54)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

/// Pure selection transition for clicking (or Shift-clicking) a session row in the
/// right revision rail.
pub fn select_session_click(
    sessions: &[HistorySession], clicked_idx: usize, cur_range: ScrubRange,
    cur_mode: HistoryViewMode, rev_count: usize, shift: bool,
) -> (ScrubRange, HistoryViewMode) {
    let Some(clicked) = sessions.get(clicked_idx) else {
        return (cur_range, cur_mode);
    };
    if rev_count <= 1 {
        return (ScrubRange { from: 0, to: 0 }, HistoryViewMode::Version);
    }

    if shift {
        // Shift-click sets a `Before..After` range between the current `to` anchor and the clicked session.
        let anchor_rev = cur_range.to.min(rev_count - 1);
        let clicked_rev = clicked.last_rev_idx.min(rev_count - 1);
        if clicked_rev == anchor_rev {
            // Shift-clicking the same session compares that session against its baseline.
            let from = clicked
                .baseline_rev_idx
                .unwrap_or(clicked.first_rev_idx.saturating_sub(1));
            if from < clicked_rev {
                return (ScrubRange { from, to: clicked_rev }, HistoryViewMode::Changes);
            }
            return (ScrubRange { from: 0, to: clicked_rev }, HistoryViewMode::Version);
        }
        let (from, to) = if clicked_rev < anchor_rev {
            (clicked_rev, anchor_rev)
        } else {
            (anchor_rev, clicked_rev)
        };
        return (ScrubRange { from, to }, HistoryViewMode::Changes);
    }

    // Plain click inspects this session's endpoint (or diffs it against its predecessor when in `Changes`).
    let to = clicked.last_rev_idx.min(rev_count - 1);
    if to == 0 {
        // Initial revision has no predecessor to diff against.
        return (ScrubRange { from: 0, to: 0 }, HistoryViewMode::Version);
    }
    let from = clicked
        .baseline_rev_idx
        .unwrap_or(clicked.first_rev_idx.saturating_sub(1))
        .min(to.saturating_sub(1));
    (ScrubRange { from, to }, cur_mode)
}

// ---------------------------------------------------------------------------
// Merged Inline-Diff Markdown Builder + Exact UTF-8 Byte Span Mapping
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FenceMarker {
    ch: u8,
    len: usize,
}

fn parse_fence_line(line: &str) -> Option<(FenceMarker, bool)> {
    let trimmed = line.trim_start();
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    let is_closing_only = rest.is_empty();
    Some((FenceMarker { ch: first, len: count }, is_closing_only))
}

fn closes_fence(line: &str, active: FenceMarker) -> bool {
    parse_fence_line(line)
        .is_some_and(|(m, is_closing_only)| is_closing_only && m.ch == active.ch && m.len >= active.len)
}

/// Extract a leading Markdown block prefix (`## `, `- [x] `, `- `, `1. `, `> `, etc.)
/// so inline diff highlights hug the visible body text instead of syntax markers.
fn split_markdown_block_prefix(line: &str) -> (&str, &str) {
    let bytes = line.as_bytes();
    let mut i = 0;

    // Leading indentation.
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    // Optional blockquote prefixes (`> `).
    while i < bytes.len() && bytes[i] == b'>' {
        i += 1;
        if i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
    }
    // ATX headings (`# ` .. `###### `).
    if i < bytes.len() && bytes[i] == b'#' {
        let start = i;
        while i < bytes.len() && bytes[i] == b'#' && i - start < 6 {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b' ' {
            i += 1;
            return (&line[..i], &line[i..]);
        }
        i = start;
    }
    // Unordered list + optional task checkbox (`- [ ] `, `- [x] `, `- `, `* `, `+ `).
    if i + 1 < bytes.len() && matches!(bytes[i], b'-' | b'*' | b'+') && bytes[i + 1] == b' ' {
        i += 2;
        if i + 4 <= bytes.len()
            && bytes[i] == b'['
            && matches!(bytes[i + 1], b' ' | b'x' | b'X')
            && bytes[i + 2] == b']'
            && bytes[i + 3] == b' '
        {
            i += 4;
        }
        return (&line[..i], &line[i..]);
    }
    // Ordered list (`1. ` or `1) `).
    let num_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > num_start && i + 1 < bytes.len() && matches!(bytes[i], b'.' | b')') && bytes[i + 1] == b' '
    {
        i += 2;
        return (&line[..i], &line[i..]);
    }
    i = num_start;
    (&line[..i], &line[i..])
}

fn is_special_non_inline_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    if parse_fence_line(t).is_some() {
        return true;
    }
    if t.starts_with('|') && t.ends_with('|') {
        return true;
    }
    if t.starts_with("![") {
        return true;
    }
    // Thematic breaks (`---`, `***`, `___`).
    if t.len() >= 3
        && (t.bytes().all(|b| b == b'-' || b == b' ')
            || t.bytes().all(|b| b == b'*' || b == b' ')
            || t.bytes().all(|b| b == b'_' || b == b' '))
    {
        return true;
    }
    false
}

/// Tokenize inline Markdown text into diffable chunks while keeping atomic inline
/// constructs (`` `code` ``, `**bold**`, `*italic*`, `~~strike~~`, `[text](url)`,
/// `[[wikilink]]`) intact so inline merges never produce broken Markdown syntax.
fn tokenize_markdown_inline(s: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0;

    while i < n {
        let b = bytes[i];

        // 1) Inline code span (`...` or ``...``).
        if b == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_rel) = find_closing_ticks(&bytes[i + ticks..], ticks) {
                let end = i + ticks + close_rel + ticks;
                tokens.push(&s[i..end]);
                i = end;
                continue;
            }
        }

        // 2) Wikilink `[[...]]`.
        if b == b'[' && i + 1 < n && bytes[i + 1] == b'[' {
            if let Some(rel) = s[i + 2..].find("]]") {
                let end = i + 2 + rel + 2;
                tokens.push(&s[i..end]);
                i = end;
                continue;
            }
        }

        // 3) Inline link / image `[label](url)` or `![alt](url)`.
        if b == b'[' || (b == b'!' && i + 1 < n && bytes[i + 1] == b'[') {
            if let Some(end) = find_markdown_link_end(s, i) {
                tokens.push(&s[i..end]);
                i = end;
                continue;
            }
        }

        // 4) Balanced strong/strikethrough/highlight/italic runs (`**..**`, `~~..~~`, `==..==`, `*..*`).
        if (b == b'*' || b == b'~' || b == b'=') && i + 1 < n && bytes[i + 1] == b {
            let delim = &s[i..i + 2];
            if let Some(rel) = s[i + 2..].find(delim) {
                if rel > 0 {
                    let end = i + 2 + rel + 2;
                    tokens.push(&s[i..end]);
                    i = end;
                    continue;
                }
            }
        } else if b == b'*' && i + 1 < n && !bytes[i + 1].is_ascii_whitespace() {
            if let Some(rel) = s[i + 1..].find('*') {
                if rel > 0 && !s[i + 1..i + 1 + rel].ends_with(char::is_whitespace) {
                    let end = i + 1 + rel + 1;
                    tokens.push(&s[i..end]);
                    i = end;
                    continue;
                }
            }
        }

        // 5) Whitespace run.
        let ch = s[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < n {
                let c = s[i..].chars().next().unwrap();
                if !c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            }
            tokens.push(&s[start..i]);
            continue;
        }

        // 6) Word run (Unicode alphanumeric / underscore / hyphen inside identifiers).
        if ch.is_alphanumeric() || ch == '_' {
            let start = i;
            i += ch.len_utf8();
            while i < n {
                let c = s[i..].chars().next().unwrap();
                if c.is_alphanumeric() || c == '_' || c == '-' || c == '\'' {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            tokens.push(&s[start..i]);
            continue;
        }

        // 7) Single punctuation / symbol character.
        let end = i + ch.len_utf8();
        tokens.push(&s[i..end]);
        i = end;
    }

    tokens
}

fn find_closing_ticks(haystack: &[u8], ticks: usize) -> Option<usize> {
    let mut i = 0;
    while i + ticks <= haystack.len() {
        if haystack[i] == b'`' {
            let run = haystack[i..].iter().take_while(|&&c| c == b'`').count();
            if run == ticks {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn find_markdown_link_end(s: &str, start: usize) -> Option<usize> {
    let after_open = if s.as_bytes()[start] == b'!' { start + 2 } else { start + 1 };
    let close_bracket = s[after_open..].find("](")?;
    let url_start = after_open + close_bracket + 2;
    let close_paren = s[url_start..].find(')')?;
    Some(url_start + close_paren + 1)
}

fn push_trimmed_span(
    markdown: &str, start: usize, end: usize, kind: DiffSpanKind, out: &mut Vec<DiffSpanOverlay>,
) {
    if start >= end || end > markdown.len() {
        return;
    }
    let slice = &markdown[start..end];
    let lead_ws = slice.len() - slice.trim_start().len();
    let trail_ws = slice.len() - slice.trim_end().len();
    let s = start + lead_ws;
    let e = end.saturating_sub(trail_ws);
    if s < e && markdown.is_char_boundary(s) && markdown.is_char_boundary(e) {
        out.push(DiffSpanOverlay { range: s..e, kind });
    }
}

/// Build a merged inline-diff Markdown (or source) document plus exact UTF-8 byte
/// span overlays and per-line rails for rendering inside Lockbook's real
/// [`MarkdownEditor`].
pub fn build_inline_diff_document(
    old_text: &str, new_text: &str, is_markdown: bool,
) -> BuiltInlineDiff {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut markdown = String::with_capacity(old_text.len().max(new_text.len()) + 256);
    let mut diff_spans: Vec<DiffSpanOverlay> = Vec::new();
    let mut diff_lines: BTreeMap<usize, DiffLineOverlay> = BTreeMap::new();
    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    let mut line_idx = 0usize;
    let mut out_fence: Option<FenceMarker> = None;

    let mut del_buf: Vec<String> = Vec::new();
    let mut ins_buf: Vec<String> = Vec::new();

    let emit_line_raw = |markdown: &mut String, line_idx: &mut usize, line: &str| -> (usize, usize) {
        if *line_idx > 0 {
            markdown.push('\n');
        }
        let start = markdown.len();
        markdown.push_str(line);
        let cur_idx = *line_idx;
        *line_idx += 1;
        (cur_idx, start)
    };

    let emit_whole_line = |markdown: &mut String,
                           diff_spans: &mut Vec<DiffSpanOverlay>,
                           diff_lines: &mut BTreeMap<usize, DiffLineOverlay>,
                           line_idx: &mut usize,
                           out_fence: &mut Option<FenceMarker>,
                           line: &str,
                           kind: DiffSpanKind| {
        let was_in_fence = out_fence.is_some();
        let fence_line = is_markdown && parse_fence_line(line).is_some();
        let (cur_idx, line_start) = emit_line_raw(markdown, line_idx, line);
        let line_end = markdown.len();

        let rail_kind = match kind {
            DiffSpanKind::Added => DiffRailKind::Added,
            DiffSpanKind::Removed => DiffRailKind::Removed,
        };

        if !is_markdown {
            diff_lines.insert(
                cur_idx,
                DiffLineOverlay { line_idx: cur_idx, kind: rail_kind, is_code_line: true },
            );
            return;
        }

        if let Some(active) = *out_fence {
            if closes_fence(line, active) {
                *out_fence = None;
                return;
            }
            diff_lines.insert(
                cur_idx,
                DiffLineOverlay { line_idx: cur_idx, kind: rail_kind, is_code_line: true },
            );
            return;
        } else if let Some((marker, _)) = parse_fence_line(line) {
            *out_fence = Some(marker);
            return;
        }

        if was_in_fence || fence_line || line.trim().is_empty() {
            return;
        }

        // Table rows: highlight each cell's inner text so pipe borders stay intact.
        let trimmed = line.trim();
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            if !is_table_separator_row(trimmed) {
                let mut cursor = line_start;
                for part in line.split('|') {
                    let part_end = cursor + part.len();
                    push_trimmed_span(markdown, cursor, part_end, kind, diff_spans);
                    cursor = part_end + 1;
                }
                diff_lines.insert(
                    cur_idx,
                    DiffLineOverlay { line_idx: cur_idx, kind: rail_kind, is_code_line: false },
                );
            }
            return;
        }

        let (prefix, _body) = split_markdown_block_prefix(line);
        let body_start = line_start + prefix.len();
        if !is_special_non_inline_line(line) {
            push_trimmed_span(markdown, body_start, line_end, kind, diff_spans);
        }
        diff_lines.insert(
            cur_idx,
            DiffLineOverlay { line_idx: cur_idx, kind: rail_kind, is_code_line: false },
        );
    };

    let flush_hunk = |del: &mut Vec<String>,
                      ins: &mut Vec<String>,
                      markdown: &mut String,
                      diff_spans: &mut Vec<DiffSpanOverlay>,
                      diff_lines: &mut BTreeMap<usize, DiffLineOverlay>,
                      line_idx: &mut usize,
                      out_fence: &mut Option<FenceMarker>| {
        if del.is_empty() && ins.is_empty() {
            return;
        }

        // Inside a fenced code block or non-Markdown source file, always show clean
        // full-row deletions followed by full-row additions (matching `DH3`).
        if !is_markdown || out_fence.is_some() {
            for line in del.drain(..) {
                emit_whole_line(
                    markdown,
                    diff_spans,
                    diff_lines,
                    line_idx,
                    out_fence,
                    &line,
                    DiffSpanKind::Removed,
                );
            }
            for line in ins.drain(..) {
                emit_whole_line(
                    markdown,
                    diff_spans,
                    diff_lines,
                    line_idx,
                    out_fence,
                    &line,
                    DiffSpanKind::Added,
                );
            }
            return;
        }

        let pairs = del.len().min(ins.len());
        for i in 0..pairs {
            let old_line = &del[i];
            let new_line = &ins[i];
            let (old_prefix, old_body) = split_markdown_block_prefix(old_line);
            let (new_prefix, new_body) = split_markdown_block_prefix(new_line);

            let can_inline_merge = old_prefix == new_prefix
                && !is_special_non_inline_line(old_line)
                && !is_special_non_inline_line(new_line)
                && !old_body.trim().is_empty()
                && !new_body.trim().is_empty();

            if can_inline_merge {
                let old_toks = tokenize_markdown_inline(old_body);
                let new_toks = tokenize_markdown_inline(new_body);
                let td = TextDiff::from_slices(&old_toks, &new_toks);

                // Merge inline only when lines share at least one non-whitespace token,
                // or when both lines are short headings/bullets.
                let has_shared = td.iter_all_changes().any(|c| {
                    c.tag() == ChangeTag::Equal && c.value().chars().any(|ch| !ch.is_whitespace())
                });
                let short_same_block = old_body.len() <= 96 && new_body.len() <= 96;

                if has_shared || short_same_block {
                    if *line_idx > 0 {
                        markdown.push('\n');
                    }
                    let cur_idx = *line_idx;
                    *line_idx += 1;
                    markdown.push_str(old_prefix);

                    let prefix_end = markdown.len();
                    let raw_ops = td.ops();
                    let mut segments: Vec<(bool, std::ops::Range<usize>, std::ops::Range<usize>)> =
                        Vec::with_capacity(raw_ops.len());
                    for op in raw_ops {
                        let (is_eq, or, nr) = match *op {
                            similar::DiffOp::Equal { old_index, new_index, len } => {
                                (true, old_index..old_index + len, new_index..new_index + len)
                            }
                            similar::DiffOp::Delete { old_index, old_len, new_index } => {
                                (false, old_index..old_index + old_len, new_index..new_index)
                            }
                            similar::DiffOp::Insert { old_index, new_index, new_len } => {
                                (false, old_index..old_index, new_index..new_index + new_len)
                            }
                            similar::DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                                (false, old_index..old_index + old_len, new_index..new_index + new_len)
                            }
                        };
                        segments.push((is_eq, or, nr));
                    }

                    // Coalesce whitespace-only `Equal` bridges flanked by changed ops so
                    // multi-word replacements stay one clean red phrase + one clean green phrase
                    // instead of interleaving word-by-word on shared spaces.
                    for idx in 1..segments.len().saturating_sub(1) {
                        if segments[idx].0
                            && !segments[idx - 1].0
                            && !segments[idx + 1].0
                            && old_toks[segments[idx].1.clone()]
                                .iter()
                                .all(|t| t.chars().all(char::is_whitespace))
                        {
                            segments[idx].0 = false;
                        }
                    }

                    let mut merged_segs: Vec<(bool, std::ops::Range<usize>, std::ops::Range<usize>)> =
                        Vec::with_capacity(segments.len());
                    for seg in segments {
                        if let Some(last) = merged_segs.last_mut() {
                            if !last.0 && !seg.0 {
                                last.1.end = seg.1.end;
                                last.2.end = seg.2.end;
                                continue;
                            }
                        }
                        merged_segs.push(seg);
                    }

                    for (is_eq, or, nr) in merged_segs {
                        if is_eq {
                            for tok in &old_toks[or] {
                                markdown.push_str(tok);
                            }
                            continue;
                        }
                        let old_str = old_toks[or].concat();
                        let new_str = new_toks[nr].concat();
                        let old_trimmed = old_str.trim();
                        let new_trimmed = new_str.trim();

                        let leads_ws = old_str.chars().next().is_some_and(char::is_whitespace)
                            || new_str.chars().next().is_some_and(char::is_whitespace);
                        let trails_ws = old_str.chars().next_back().is_some_and(char::is_whitespace)
                            || new_str.chars().next_back().is_some_and(char::is_whitespace);

                        if leads_ws
                            && markdown.len() > prefix_end
                            && !markdown.ends_with(char::is_whitespace)
                        {
                            markdown.push(' ');
                        }
                        if !old_trimmed.is_empty() {
                            let s = markdown.len();
                            markdown.push_str(old_trimmed);
                            push_trimmed_span(
                                markdown,
                                s,
                                markdown.len(),
                                DiffSpanKind::Removed,
                                diff_spans,
                            );
                        }
                        if !old_trimmed.is_empty() && !new_trimmed.is_empty() {
                            markdown.push(' ');
                        }
                        if !new_trimmed.is_empty() {
                            let s = markdown.len();
                            markdown.push_str(new_trimmed);
                            push_trimmed_span(
                                markdown,
                                s,
                                markdown.len(),
                                DiffSpanKind::Added,
                                diff_spans,
                            );
                        }
                        if trails_ws && !markdown.ends_with(char::is_whitespace) {
                            markdown.push(' ');
                        }
                    }

                    diff_lines.insert(
                        cur_idx,
                        DiffLineOverlay {
                            line_idx: cur_idx,
                            kind: DiffRailKind::Modified,
                            is_code_line: false,
                        },
                    );
                    continue;
                }
            }

            // Fallback: emit removed line followed by added line.
            emit_whole_line(
                markdown,
                diff_spans,
                diff_lines,
                line_idx,
                out_fence,
                old_line,
                DiffSpanKind::Removed,
            );
            emit_whole_line(
                markdown,
                diff_spans,
                diff_lines,
                line_idx,
                out_fence,
                new_line,
                DiffSpanKind::Added,
            );
        }

        for line in del.drain(..).skip(pairs) {
            emit_whole_line(
                markdown,
                diff_spans,
                diff_lines,
                line_idx,
                out_fence,
                &line,
                DiffSpanKind::Removed,
            );
        }
        for line in ins.drain(..).skip(pairs) {
            emit_whole_line(
                markdown,
                diff_spans,
                diff_lines,
                line_idx,
                out_fence,
                &line,
                DiffSpanKind::Added,
            );
        }
    };

    for change in diff.iter_all_changes() {
        let line = change.value().trim_end_matches(['\r', '\n']).to_string();
        match change.tag() {
            ChangeTag::Equal => {
                flush_hunk(
                    &mut del_buf,
                    &mut ins_buf,
                    &mut markdown,
                    &mut diff_spans,
                    &mut diff_lines,
                    &mut line_idx,
                    &mut out_fence,
                );
                let _ = emit_line_raw(&mut markdown, &mut line_idx, &line);
                if is_markdown {
                    if let Some(active) = out_fence {
                        if closes_fence(&line, active) {
                            out_fence = None;
                        }
                    } else if let Some((marker, _)) = parse_fence_line(&line) {
                        out_fence = Some(marker);
                    }
                }
            }
            ChangeTag::Delete => {
                lines_removed += 1;
                del_buf.push(line);
            }
            ChangeTag::Insert => {
                lines_added += 1;
                ins_buf.push(line);
            }
        }
    }
    flush_hunk(
        &mut del_buf,
        &mut ins_buf,
        &mut markdown,
        &mut diff_spans,
        &mut diff_lines,
        &mut line_idx,
        &mut out_fence,
    );

    // Guarantee balanced fences so a half-deleted fence never swallows trailing content.
    if is_markdown {
        if let Some(marker) = out_fence {
            let closing: String = std::iter::repeat_n(marker.ch as char, marker.len).collect();
            let _ = emit_line_raw(&mut markdown, &mut line_idx, &closing);
        }
    }

    BuiltInlineDiff { markdown, diff_spans, diff_lines, lines_added, lines_removed }
}

fn is_table_separator_row(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && trimmed
            .bytes()
            .all(|b| matches!(b, b'|' | b'-' | b':' | b' '))
        && trimmed.contains('-')
}

// ---------------------------------------------------------------------------
// Main Render Entry Point (`DH3`: Grounded Document + Unframed `U1` Rail)
// ---------------------------------------------------------------------------

/// Paint the Pure `DH3` File History & Real-Editor Diff View inside `rect`
/// (directly below the `40pt` Object Bar).
#[allow(clippy::too_many_arguments)]
pub fn show(
    app: &mut ShellApp, ui: &mut Ui, _global_ds: &DesktopDs, ds: &DesktopDs,
    active_color: Option<FileColor>, rect: Rect, file_id: Uuid, from_seq: Option<u64>,
    to_seq: Option<u64>, queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());

    let shadow_store = app.shadow_history_store();
    let remote = app.sidecar_history_remote();
    let history_epoch = app.history_epoch;
    let (file_name, editor_max_w, tab_resources) = {
        let Some(ready) = app.session.ready() else {
            claim(ui, rect);
            return;
        };
        app.file_history.sync_worker(
            ready,
            shadow_store,
            remote,
            history_epoch,
            file_id,
            from_seq,
            to_seq,
            ui.ctx(),
        );
        let files = ready.workspace.files.read().unwrap();
        let name = files
            .get_by_id(file_id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "Document".to_string());
        (name, ready.workspace.cfg.get_column_width(), ready.workspace.resources())
    };

    let loading = app.file_history.loading.load(Ordering::SeqCst);
    let Some(loaded) = app.file_history.loaded.clone().filter(|l| l.file_id == file_id) else {
        paint_centered_message(
            ui,
            ds,
            rect,
            if loading { "Loading version history…" } else { "Preparing history…" },
        );
        claim(ui, rect);
        return;
    };

    if let Some(err) = &loaded.load_error {
        paint_centered_message(ui, ds, rect, err);
        claim(ui, rect);
        return;
    }

    if loaded.revisions.is_empty() {
        paint_centered_message(ui, ds, rect, "No revisions recorded for this document yet.");
        claim(ui, rect);
        return;
    }

    let n = loaded.revisions.len();
    let multi = n >= 2;
    if !multi {
        app.file_history.mode = HistoryViewMode::Version;
    }

    let doc_type = DocType::from_name(&file_name);
    let is_markdown = doc_type == DocType::Markdown;
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let editor_ext = if is_markdown { "md".to_string() } else { ext };

    let prev_range = app.file_history.range;
    let prev_mode = app.file_history.mode;

    // Responsive geometry: wide uses pure-whitespace `U1` right rail; narrow collapses
    // controls into a compact top strip so prose never squishes.
    let wide = rect.width() >= WIDE_BREAKPOINT;
    let (doc_pane_rect, rail_rect, compact_top_rect) = if wide {
        let rail_right = rect.right() - RAIL_RIGHT_PAD;
        let rail_left = rail_right - RAIL_W;
        let doc_right = (rail_left - RAIL_GUTTER).max(rect.left() + 320.0);
        (
            Rect::from_min_max(rect.min, pos2(doc_right, rect.bottom())),
            Some(Rect::from_min_max(pos2(rail_left, rect.top()), pos2(rail_right, rect.bottom()))),
            None,
        )
    } else {
        let top_h = 102.0;
        let top_r = Rect::from_min_size(rect.min, vec2(rect.width(), top_h));
        let doc_r = Rect::from_min_max(pos2(rect.left(), top_r.bottom()), rect.max);
        (doc_r, None, Some(top_r))
    };

    // Paint the right revision rail (or narrow top strip) first so clicks/drags apply
    // to the document in the very same frame (zero extra frame to settle!).
    if let Some(rr) = rail_rect {
        paint_u1_right_rail(app, ui, ds, rr, &loaded);
    } else if let Some(top_r) = compact_top_rect {
        paint_narrow_top_strip(app, ui, ds, top_r, &loaded);
    }

    // Re-clamp range after rail interactions.
    let range = ScrubRange {
        from: app.file_history.range.from.min(n - 1),
        to: app.file_history.range.to.min(n - 1),
    };
    app.file_history.range = range;
    let mode = if !multi || (app.file_history.mode == HistoryViewMode::Changes && range.from >= range.to) {
        HistoryViewMode::Version
    } else {
        app.file_history.mode
    };
    app.file_history.mode = mode;

    let from_rev = &loaded.revisions[range.from];
    let to_rev = &loaded.revisions[range.to];
    let latest_rev = loaded.revisions.last().unwrap();

    // Compute or reuse cached inline diff for `(file_id, from_idx, to_idx, is_markdown)`.
    let diff_key = (file_id, range.from, range.to, is_markdown);
    if mode == HistoryViewMode::Changes
        && app
            .file_history
            .cached_diff
            .as_ref()
            .is_none_or(|c| c.key != diff_key)
    {
        let built = match (&from_rev.text, &to_rev.text) {
            (Some(old_t), Some(new_t)) => build_inline_diff_document(old_t, new_t, is_markdown),
            _ => BuiltInlineDiff {
                markdown: String::new(),
                diff_spans: Vec::new(),
                diff_lines: BTreeMap::new(),
                lines_added: 0,
                lines_removed: 0,
            },
        };
        app.file_history.cached_diff = Some(CachedInlineDiff { key: diff_key, built });
    }
    let (lines_added, lines_removed) = if mode == HistoryViewMode::Changes {
        app.file_history
            .cached_diff
            .as_ref()
            .map(|c| (c.built.lines_added, c.built.lines_removed))
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };

    // Compute exact prose column alignment matching `MarkdownEditor::show_scrollable_editor`,
    // anchored to the full window center so toggling History or the left sidebar keeps
    // both the comparison strip and the document prose visually locked in place.
    let anchor_cx = stable_content_center_x(ui.ctx());
    let editor_margin = app
        .file_history
        .cached_editor
        .as_ref()
        .map(|e| e.editor.edit.renderer.layout.margin)
        .unwrap_or(45.0);
    let col_rect =
        stable_centered_column_rect(anchor_cx, doc_pane_rect, editor_max_w, editor_margin);
    let (col_left, col_right) = if col_rect.width() >= 160.0 {
        (col_rect.left(), col_rect.right())
    } else {
        let pad = 16.0_f32.min(doc_pane_rect.width() * 0.5);
        (doc_pane_rect.left() + pad, doc_pane_rect.right() - pad)
    };

    let strip_rect = Rect::from_min_max(
        pos2(col_left, doc_pane_rect.top() + 10.0),
        pos2(col_right, doc_pane_rect.top() + 10.0 + CONTEXT_STRIP_H),
    );
    let editor_rect = Rect::from_min_max(
        pos2(doc_pane_rect.left(), strip_rect.bottom()),
        doc_pane_rect.max,
    );

    // ── Top Inline Context Strip over Prose Column (`DH3`) ──
    let mut clear_compare = false;
    paint_inline_context_strip(
        ui,
        ds,
        strip_rect,
        file_id,
        from_rev,
        to_rev,
        latest_rev,
        mode == HistoryViewMode::Changes,
        lines_added,
        lines_removed,
        &mut clear_compare,
        queue,
    );
    if clear_compare {
        app.file_history.mode = HistoryViewMode::Version;
    }

    // Sync URL / tab destination whenever range or mode changed this frame.
    if app.file_history.range != prev_range || app.file_history.mode != prev_mode {
        let cur_r = app.file_history.range;
        let next_from = if multi && app.file_history.mode == HistoryViewMode::Changes {
            Some(loaded.revisions[cur_r.from].seq)
        } else {
            None
        };
        let next_to = Some(loaded.revisions[cur_r.to].seq);
        app.file_history.synced_dest = Some((file_id, next_from, next_to));
        if let Some(ready) = app.session.ready_mut() {
            ready
                .workspace
                .update_active_file_history(file_id, next_from, next_to);
        }
    }

    // ── Real Read-Only `MarkdownEditor` Document / Inline Diff Canvas ──
    let effective_mode = app.file_history.mode;
    let is_supported_text = to_rev.text.is_some()
        && matches!(
            doc_type,
            DocType::Markdown | DocType::PlainText | DocType::Code | DocType::Unknown
        );

    if !is_supported_text {
        let msg = if doc_type == DocType::Thread {
            "Inline visual diff is available for notes and text documents. You can still restore this thread snapshot."
        } else {
            "Visual diff is available for text and Markdown notes. You can still restore this snapshot."
        };
        paint_centered_message(ui, ds, editor_rect, msg);
    } else {
        let desired_content_key = (file_id, range.from, range.to, effective_mode, is_markdown);
        let need_new_editor = app
            .file_history
            .cached_editor
            .as_ref()
            .is_none_or(|c| c.file_id != file_id || c.ext != editor_ext);

        if need_new_editor {
            let initial_text = match effective_mode {
                HistoryViewMode::Version => to_rev.text.as_deref().unwrap_or(""),
                HistoryViewMode::Changes => app
                    .file_history
                    .cached_diff
                    .as_ref()
                    .map(|c| c.built.markdown.as_str())
                    .unwrap_or_else(|| to_rev.text.as_deref().unwrap_or("")),
            };
            let editor = MarkdownEditor::new_readonly_from_resources(
                initial_text,
                file_id,
                editor_ext.clone(),
                Id::unique(("dh3_file_history_editor", file_id)),
                &tab_resources,
            );
            app.file_history.cached_editor = Some(CachedHistoryEditor {
                file_id,
                ext: editor_ext,
                content_key: None,
                editor,
            });
        }

        if let Some(cached) = app.file_history.cached_editor.as_mut() {
            if cached.content_key != Some(desired_content_key) {
                match effective_mode {
                    HistoryViewMode::Version => {
                        let text = to_rev.text.as_deref().unwrap_or("");
                        cached.editor.edit.set_text(text);
                        cached.editor.edit.diff_spans.clear();
                        cached.editor.edit.renderer.diff_lines.clear();
                    }
                    HistoryViewMode::Changes => {
                        if let Some(diff) = app.file_history.cached_diff.as_ref() {
                            cached.editor.edit.set_text(&diff.built.markdown);
                            cached.editor.edit.diff_spans = diff.built.diff_spans.clone();
                            cached.editor.edit.renderer.diff_lines = diff.built.diff_lines.clone();
                        } else {
                            let text = to_rev.text.as_deref().unwrap_or("");
                            cached.editor.edit.set_text(text);
                            cached.editor.edit.diff_spans.clear();
                            cached.editor.edit.renderer.diff_lines.clear();
                        }
                    }
                }
                cached.content_key = Some(desired_content_key);
            }

            // Keep the read-only history editor stably anchored to the exact same
            // full-window center as the live note editor and comparison strip above.
            cached.editor.anchor_center_x = Some(anchor_cx);

            // Apply the document's hierarchical folder accent while rendering the real editor,
            // restoring global theme immediately afterward (same pattern as `shell/editor.rs`).
            let saved_theme = active_color.map(|c| {
                let saved = ui.ctx().get_lb_theme();
                ui.ctx()
                    .set_lb_theme(saved.with_accent(ds::palette_from_file_color(c)));
                saved
            });
            let _ = place_at(ui, editor_rect, Layout::top_down(Align::Min), |ui| {
                cached.editor.show(ui)
            });
            if let Some(saved) = saved_theme {
                ui.ctx().set_lb_theme(saved);
            }
        }
    }

    claim(ui, rect);
}

// ---------------------------------------------------------------------------
// Top Inline Context Strip (`Dec 10, 4:16 PM  [vs 4:02 PM +38 −6 ×]  [Restore] [Done]`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_inline_context_strip(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, file_id: Uuid, from_rev: &HistoryRevision,
    to_rev: &HistoryRevision, latest_rev: &HistoryRevision, comparing: bool, lines_added: usize,
    lines_removed: usize, clear_compare: &mut bool, queue: &mut Vec<Action>,
) {
    let cy = rect.center().y;
    let mut rx = rect.right();

    // 1) `Done` — Secondary with Plate + crisp border, exits cleanly to `Destination::File(id)`.
    let mut done_style = ds.btn;
    done_style.secondary = SecondaryStyle::Plate;
    let done_btn = Button::secondary(&ds.cs, "Done")
        .style(done_style)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id(("dh3_done_btn", file_id)));
    let done_sz = done_btn.measure_size(ui);
    let done_slot = Rect::from_center_size(pos2(rx - done_sz.x * 0.5, cy), done_sz);
    let done_resp = done_btn.show_in(ui, done_slot);
    let done_r = ds.el().corner.control_radius(done_slot.height()).round() as u8;
    ui.painter().rect_stroke(
        done_slot,
        CornerRadius::same(done_r),
        Stroke::new(1.0, ds.cs.neutral.border()),
        StrokeKind::Inside,
    );
    if activated(&done_resp) {
        queue.push(A::CloseFileHistory(file_id));
    }
    rx = done_slot.left() - 8.0;

    // 2) `Restore` — Primary with `PrimaryFill::Restrained`, unmistakable commit action.
    let mut restore_style = ds.btn;
    restore_style.primary = PrimaryFill::Restrained;
    let restore_btn = Button::primary(&ds.cs, "Restore")
        .style(restore_style)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .icon(phosphor::ARROW_COUNTER_CLOCKWISE)
        .id(ui.make_persistent_id(("dh3_restore_btn", file_id)));
    let res_sz = restore_btn.measure_size(ui);
    let res_slot = Rect::from_center_size(pos2(rx - res_sz.x * 0.5, cy), res_sz);
    let res_resp = restore_btn.show_in(ui, res_slot);
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &res_resp,
        "Restore document to this version as a new revision",
        None,
    );
    if activated(&res_resp) {
        queue.push(A::RestoreFileRevision {
            id: file_id,
            bytes: to_rev.bytes.clone(),
            prev_bytes: latest_rev.bytes.clone(),
            label: format_short_timestamp(to_rev.timestamp_ms),
        });
    }
    rx = res_slot.left() - 12.0;

    // 3) Left side: selected timestamp + removable comparison pill (`vs 4:02 PM +38 −6 ×`).
    let mut lx = rect.left();
    let ts_label = format_short_timestamp(to_rev.timestamp_ms);
    let avail_ts = (rx - lx).max(20.0);
    let (ts_sh, ts_m) = prepare_custom(
        ui.ctx(),
        &ts_label,
        13.5,
        18.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        avail_ts,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), ts_sh, ts_m, lx, cy + ts_m.ascender_h * 0.5);
    lx += ts_m.box_rect.width() + 10.0;

    if comparing && lx + 80.0 < rx {
        let now_local = Local::now();
        let add_str = (lines_added > 0).then(|| format!("+{lines_added}"));
        let rem_str = (lines_removed > 0).then(|| format!("−{lines_removed}"));

        let add_p = add_str.as_deref().map(|s| {
            prepare_custom(
                ui.ctx(),
                s,
                12.0,
                16.0,
                Weight::Strong,
                ds.cs.success().text_low(),
                60.0,
                1,
                false,
                false,
            )
        });
        let rem_p = rem_str.as_deref().map(|s| {
            prepare_custom(
                ui.ctx(),
                s,
                12.0,
                16.0,
                Weight::Strong,
                ds.cs.danger().text_low(),
                60.0,
                1,
                false,
                false,
            )
        });

        let icon_w = 14.0;
        let close_w = 18.0;
        let mut fixed_inner_w = icon_w + 5.0 + 6.0 + close_w;
        if let Some((_, m)) = &add_p {
            fixed_inner_w += 7.0 + m.box_rect.width();
        }
        if let Some((_, m)) = &rem_p {
            fixed_inner_w += 5.0 + m.box_rect.width();
        }
        let max_pill_w = (rx - lx).max(60.0);
        let avail_vs_w = (max_pill_w - 18.0 - fixed_inner_w).max(32.0);

        let full_vs = format!(
            "vs {}",
            format_comparison_timestamp(from_rev.timestamp_ms, to_rev.timestamp_ms, now_local)
        );
        let (full_sh, full_m) = prepare_custom(
            ui.ctx(),
            &full_vs,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_high(),
            f32::INFINITY,
            1,
            false,
            false,
        );
        // When narrow (e.g. 780pt), prefer a compact `vs Dec 10` chip so `+N −M` stats stay visible.
        let (vs_sh, vs_m) = if full_m.box_rect.width() <= avail_vs_w {
            (full_sh, full_m)
        } else {
            let compact_vs = format!(
                "vs {}",
                format_compact_comparison_timestamp(from_rev.timestamp_ms, to_rev.timestamp_ms)
            );
            prepare_custom(
                ui.ctx(),
                &compact_vs,
                12.0,
                16.0,
                Weight::Regular,
                ds.cs.neutral.text_high(),
                avail_vs_w,
                1,
                false,
                false,
            )
        };

        let inner_w = fixed_inner_w + vs_m.box_rect.width();
        let pill_w = (inner_w + 18.0).min(max_pill_w);
        let pill_r = Rect::from_center_size(pos2(lx + pill_w * 0.5, cy), vec2(pill_w, 26.0));
        let pill_fill = if ds.cs.mode == Mode::Dark {
            ds.cs.accent().ui_bg().gamma_multiply(0.85)
        } else {
            ds.cs.accent().ui_bg()
        };
        let pill_border = if ds.cs.mode == Mode::Dark {
            ds.cs.accent().border_subtle()
        } else {
            ds.cs.accent().border()
        };
        ui.painter()
            .rect_filled(pill_r, CornerRadius::same(13), pill_fill);
        ui.painter().rect_stroke(
            pill_r,
            CornerRadius::same(13),
            Stroke::new(1.0, pill_border),
            StrokeKind::Inside,
        );

        let mut px = pill_r.left() + 10.0;
        paint_icon_centered(
            ui.painter(),
            pos2(px + icon_w * 0.5, cy),
            phosphor::SWAP,
            12.5,
            IconStyle::Duotone,
            ds.cs.accent().text_low(),
        );
        px += icon_w + 5.0;
        paint_on_baseline(ui.painter(), vs_sh, vs_m, px, cy + vs_m.ascender_h * 0.5);
        px += vs_m.box_rect.width();

        if let Some((sh, m)) = add_p {
            px += 7.0;
            if px + m.box_rect.width() <= pill_r.right() - close_w - 6.0 {
                paint_on_baseline(ui.painter(), sh, m, px, cy + m.ascender_h * 0.5);
                px += m.box_rect.width();
            }
        }
        if let Some((sh, m)) = rem_p {
            px += 5.0;
            if px + m.box_rect.width() <= pill_r.right() - close_w - 6.0 {
                paint_on_baseline(ui.painter(), sh, m, px, cy + m.ascender_h * 0.5);
            }
        }

        // Removable `×` button — switches straight to clean `Version`.
        let x_rect = Rect::from_center_size(pos2(pill_r.right() - 13.0, cy), vec2(18.0, 18.0));
        let x_resp = ui.interact(
            x_rect,
            ui.scope_id().with(("dh3_clear_compare", file_id)),
            Sense::click(),
        );
        if x_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .circle_filled(x_rect.center(), 8.5, ds.cs.accent().ui_bg_hover());
        }
        paint_icon_centered(
            ui.painter(),
            x_rect.center(),
            phosphor::X,
            10.5,
            ds.el().icon_style,
            if x_resp.hovered() {
                ds.cs.accent().text_high()
            } else {
                ds.cs.accent().text_low()
            },
        );
        ds::show_tooltip(ui.ctx(), ds, &x_resp, "Hide inline changes", None);
        if x_resp.clicked() {
            *clear_compare = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Unframed `U1` Right Revision Rail (`DH3`)
// ---------------------------------------------------------------------------

fn paint_u1_right_rail(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rail_rect: Rect, loaded: &LoadedHistory,
) {
    let multi = loaded.revisions.len() >= 2;
    let footer_h = 34.0;
    let mut y = rail_rect.top() + 18.0;
    let w = rail_rect.width();

    // 1) Rail Header: `History` (14pt Strong) + quiet `N sessions` on the right.
    let header_h = 24.0;
    let header_cy = y + header_h * 0.5;
    let (h_sh, h_m) = prepare_custom(
        ui.ctx(),
        "History",
        14.0,
        18.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        w * 0.6,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), h_sh, h_m, rail_rect.left(), header_cy + h_m.ascender_h * 0.5);

    let count_label = if loaded.is_legacy {
        "1 version".to_string()
    } else if loaded.sessions.len() == 1 {
        "1 session".to_string()
    } else {
        format!("{} sessions", loaded.sessions.len())
    };
    let (c_sh, c_m) = prepare_custom(
        ui.ctx(),
        &count_label,
        12.0,
        16.0,
        Weight::Regular,
        ds.cs.muted_text,
        w * 0.5,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        c_sh,
        c_m,
        rail_rect.right() - c_m.box_rect.width(),
        header_cy + c_m.ascender_h * 0.5,
    );
    y += header_h + 10.0;

    // 2) Clear 2-State Segmented Pill (`Version` vs `Changes`) with Duotone active icon.
    let seg_r = Rect::from_min_size(pos2(rail_rect.left(), y), vec2(w, 32.0));
    paint_mode_segmented_pill(app, ui, ds, seg_r, multi);
    y = seg_r.bottom() + 10.0;

    // 3) Compact `SC1` QuickTime Dimmed-Mask Uniform-Tick Scrubber + quiet inline
    //    single-line scrub readout (`N20` — never overlaps `Version | Changes` or
    //    the first session card below).
    let scrub_r = Rect::from_min_size(pos2(rail_rect.left(), y), vec2(w, COMPACT_TRACK_H));
    let hovered_tick = paint_compact_sc1_scrubber(app, ui, ds, scrub_r, loaded);
    let readout_r = Rect::from_min_size(pos2(rail_rect.left(), scrub_r.bottom() + 4.0), vec2(w, 16.0));
    paint_scrubber_readout(app, ui, ds, readout_r, loaded, hovered_tick);
    y = readout_r.bottom() + 8.0;

    // 4) Human-Grouped Editing Sessions List with `DH3` Range Spine.
    let list_bottom = (rail_rect.bottom() - footer_h).max(y + 40.0);
    let list_rect = Rect::from_min_max(pos2(rail_rect.left(), y), pos2(rail_rect.right(), list_bottom));
    paint_sessions_list(app, ui, ds, list_rect, loaded);

    // 5) Quiet Footer Hint (`Click a version · Shift-click to compare`).
    if rail_rect.bottom() - list_bottom >= 20.0 {
        let footer_r = Rect::from_min_max(pos2(rail_rect.left(), list_bottom), rail_rect.max);
        let hint = if multi {
            "Click a version · Shift-click to compare"
        } else {
            "Edits going forward appear as sessions here"
        };
        let (f_sh, f_m) = prepare_custom(
            ui.ctx(),
            hint,
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.muted_text,
            w,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            f_sh,
            f_m,
            footer_r.left(),
            footer_r.center().y + f_m.ascender_h * 0.5,
        );
    }
}

/// Narrow-window fallback (`< 840pt`): compact borderless top strip above the context
/// strip + editor so prose stays comfortably wide.
fn paint_narrow_top_strip(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, strip_rect: Rect, loaded: &LoadedHistory,
) {
    let pad_x = DsSpace::S16.pts();
    let multi = loaded.revisions.len() >= 2;
    let row1_h = 34.0;
    let row1_y = strip_rect.top() + 8.0;
    let row1_cy = row1_y + row1_h * 0.5;

    // Left: `History · N sessions`
    let title = format!(
        "History · {}",
        if loaded.sessions.len() == 1 {
            "1 session".to_string()
        } else {
            format!("{} sessions", loaded.sessions.len())
        }
    );
    let (t_sh, t_m) = prepare_custom(
        ui.ctx(),
        &title,
        13.0,
        18.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        220.0,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        t_sh,
        t_m,
        strip_rect.left() + pad_x,
        row1_cy + t_m.ascender_h * 0.5,
    );

    // Right: compact 2-state `Version | Changes` segmented pill.
    let pill_w = 188.0_f32.min((strip_rect.width() - pad_x * 2.0 - t_m.box_rect.width() - 12.0).max(120.0));
    let seg_r = Rect::from_center_size(
        pos2(strip_rect.right() - pad_x - pill_w * 0.5, row1_cy),
        vec2(pill_w, 28.0),
    );
    paint_mode_segmented_pill(app, ui, ds, seg_r, multi);

    // Row 2: Compact `SC1` scrubber spanning the strip + quiet inline readout (`N20`).
    let scrub_w = (strip_rect.width() - pad_x * 2.0).max(80.0);
    let scrub_r = Rect::from_min_size(
        pos2(strip_rect.left() + pad_x, row1_y + row1_h + 6.0),
        vec2(scrub_w, COMPACT_TRACK_H),
    );
    let hovered_tick = paint_compact_sc1_scrubber(app, ui, ds, scrub_r, loaded);
    let readout_r = Rect::from_min_size(
        pos2(strip_rect.left() + pad_x, scrub_r.bottom() + 4.0),
        vec2(scrub_w, 16.0),
    );
    paint_scrubber_readout(app, ui, ds, readout_r, loaded, hovered_tick);
}

fn paint_mode_segmented_pill(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, multi: bool,
) {
    let corners = CornerRadius::same(8);
    ui.painter()
        .rect_filled(rect, corners, ds.cs.neutral.subtle_bg());
    ui.painter().rect_stroke(
        rect,
        corners,
        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );

    let mode = app.file_history.mode;
    let inner = rect.shrink(2.0);
    let half_w = inner.width() * 0.5;

    for (idx, m) in HistoryViewMode::ALL.into_iter().enumerate() {
        let sr = Rect::from_min_size(
            pos2(inner.left() + idx as f32 * half_w, inner.top()),
            vec2(half_w, inner.height()),
        );
        let active = m == mode;
        let disabled = !multi && m == HistoryViewMode::Changes;
        let resp = ui.interact(
            sr,
            ui.scope_id().with(("dh3_mode_seg", m)),
            if disabled { Sense::hover() } else { Sense::click() },
        );
        if !disabled && resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if active {
            ui.painter()
                .rect_filled(sr, CornerRadius::same(6), ds.cs.accent().ui_bg());
            let stroke_col = if ds.cs.mode == Mode::Dark {
                ds.cs.accent().border_subtle()
            } else {
                ds.cs.accent().border()
            };
            ui.painter().rect_stroke(
                sr,
                CornerRadius::same(6),
                Stroke::new(1.0, stroke_col),
                StrokeKind::Inside,
            );
        } else if !disabled && resp.hovered() {
            ui.painter()
                .rect_filled(sr, CornerRadius::same(6), ds.cs.neutral.ui_bg_hover());
        }

        let ink = if active {
            ds.cs.accent().text_high()
        } else if disabled {
            ds.cs.muted_text.gamma_multiply(0.55)
        } else {
            ds.cs.neutral.text_low()
        };
        let icon_style = if active { IconStyle::Duotone } else { ds.el().icon_style };
        let (sh, tm) = prepare_custom(
            ui.ctx(),
            m.label(),
            12.5,
            16.0,
            if active { Weight::Strong } else { Weight::Regular },
            ink,
            (sr.width() - 28.0).max(20.0),
            1,
            false,
            false,
        );
        let icon_sz = 13.5;
        let gap = 5.0;
        let total_w = icon_sz + gap + tm.box_rect.width();
        let start_x = sr.center().x - total_w * 0.5;
        paint_icon_centered(
            ui.painter(),
            pos2(start_x + icon_sz * 0.5, sr.center().y),
            m.icon(),
            icon_sz,
            icon_style,
            ink,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            tm,
            start_x + icon_sz + gap,
            sr.center().y + tm.ascender_h * 0.5,
        );

        if disabled {
            ds::show_tooltip(
                ui.ctx(),
                ds,
                &resp,
                "Need at least 2 versions to compare changes",
                None,
            );
        } else if resp.clicked() && !active {
            app.file_history.mode = m;
            // Ensure a valid `from < to` window when entering `Changes`.
            if m == HistoryViewMode::Changes {
                let r = app.file_history.range;
                if r.to == 0 {
                    app.file_history.range = ScrubRange { from: 0, to: 1 };
                } else if r.from >= r.to {
                    app.file_history.range = ScrubRange { from: r.to - 1, to: r.to };
                }
            }
        }
    }
}

fn paint_compact_sc1_scrubber(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, track: Rect, loaded: &LoadedHistory,
) -> Option<usize> {
    let corners = CornerRadius::same(7);
    ui.painter()
        .rect_filled(track, corners, ds.cs.neutral.subtle_bg());
    ui.painter().rect_stroke(
        track,
        corners,
        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );

    let n = loaded.revisions.len();
    let timestamps: Vec<i64> = loaded.revisions.iter().map(|r| r.timestamp_ms).collect();
    let tick_left = track.left() + COMPACT_TRACK_INSET_X;
    let tick_right = track.right() - COMPACT_TRACK_INSET_X;
    let xs = compute_tick_xs(&timestamps, tick_left, tick_right, 3.5);

    // 100% uniform vertical ticks — horizontal clustering alone conveys density.
    let tick_col = if ds.cs.mode == Mode::Dark {
        ds.cs.neutral.text_high().gamma_multiply(0.76)
    } else {
        ds.cs.neutral.text_high().gamma_multiply(0.62)
    };
    let tick_top = track.center().y - COMPACT_TICK_H * 0.5;
    let tick_bot = track.center().y + COMPACT_TICK_H * 0.5;
    for &x in &xs {
        ui.painter()
            .vline(x, tick_top..=tick_bot, Stroke::new(TICK_STROKE_W, tick_col));
    }

    let range = app.file_history.range;
    let multi = n >= 2;
    let is_version_mode = app.file_history.mode == HistoryViewMode::Version || !multi;

    let from_x = xs.get(range.from).copied().unwrap_or(tick_left);
    let to_x = xs.get(range.to).copied().unwrap_or(tick_right);

    let bracket_left = (from_x - COMPACT_HANDLE_W - 1.0).max(track.left());
    let bracket_right = (to_x + COMPACT_HANDLE_W + 1.0).min(track.right());
    let bracket_rect = Rect::from_min_max(
        pos2(bracket_left, track.top()),
        pos2(
            bracket_right.max(bracket_left + COMPACT_HANDLE_W * 2.0 + 4.0).min(track.right()),
            track.bottom(),
        ),
    );
    let left_handle = Rect::from_min_max(
        bracket_rect.min,
        pos2(bracket_rect.left() + COMPACT_HANDLE_W, bracket_rect.bottom()),
    );
    let right_handle = Rect::from_min_max(
        pos2(bracket_rect.right() - COMPACT_HANDLE_W, bracket_rect.top()),
        bracket_rect.max,
    );

    let mask_col = if ds.cs.mode == Mode::Dark {
        Color32::from_black_alpha(128)
    } else {
        Color32::from_white_alpha(140)
    };
    let accent = ds.cs.accent().solid();

    if !is_version_mode {
        if bracket_rect.left() > track.left() + 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_max(track.min, pos2(bracket_rect.left(), track.bottom())),
                CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 },
                mask_col,
            );
        }
        if bracket_rect.right() < track.right() - 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(bracket_rect.right(), track.top()), track.max),
                CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 },
                mask_col,
            );
        }

        let inner_sel = Rect::from_min_max(
            pos2(left_handle.right(), track.top() + 2.0),
            pos2(right_handle.left(), track.bottom() - 2.0),
        );
        if inner_sel.width() > 1.0 {
            ui.painter()
                .rect_filled(inner_sel, 0.0, ds.cs.accent().ui_bg().gamma_multiply(0.35));
        }

        // Top & bottom bracket rails.
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(left_handle.right() - 1.0, track.top()),
                pos2(right_handle.left() + 1.0, track.top() + 2.5),
            ),
            0.0,
            accent,
        );
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(left_handle.right() - 1.0, track.bottom() - 2.5),
                pos2(right_handle.left() + 1.0, track.bottom()),
            ),
            0.0,
            accent,
        );

        let grip_ink = contrast_label_on(accent);
        paint_compact_handle(ui, left_handle, true, accent, grip_ink);
        paint_compact_handle(ui, right_handle, false, accent, grip_ink);
    } else {
        if to_x + 3.0 < track.right() {
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(to_x + 3.0, track.top()), track.max),
                CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 },
                mask_col,
            );
        }
        let head = Rect::from_center_size(
            pos2(to_x, track.center().y),
            vec2(3.5, COMPACT_TRACK_H - 4.0),
        );
        ui.painter().rect_filled(head, CornerRadius::same(2), accent);
    }

    let track_resp = ui.interact(
        track,
        ui.scope_id().with(("dh3_sc1_track", loaded.file_id)),
        Sense::click_and_drag(),
    );

    let nearest_tick = |px: f32| -> usize {
        xs.iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                ((**a) - px)
                    .abs()
                    .partial_cmp(&((**b) - px).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0)
    };

    if let Some(pointer) = ui.ctx().pointer_latest_pos() {
        if track_resp.hovered() || app.file_history.drag.is_some() {
            if !is_version_mode {
                let over_l = left_handle.expand2(vec2(4.0, 0.0)).contains(pointer);
                let over_r = right_handle.expand2(vec2(4.0, 0.0)).contains(pointer);
                let over_mid = bracket_rect.contains(pointer) && !over_l && !over_r;
                if over_l
                    || over_r
                    || matches!(app.file_history.drag, Some(ScrubDrag::Left | ScrubDrag::Right))
                {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                } else if matches!(app.file_history.drag, Some(ScrubDrag::Pan { .. })) {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                } else if over_mid {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                } else if track.contains(pointer) {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
            } else if track.contains(pointer) {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
    }

    if multi {
        if track_resp.drag_started() {
            if let Some(pos) = track_resp.interact_pointer_pos() {
                if is_version_mode {
                    app.file_history.drag = Some(ScrubDrag::VersionPlayhead);
                } else if left_handle.expand2(vec2(5.0, 0.0)).contains(pos) {
                    app.file_history.drag = Some(ScrubDrag::Left);
                } else if right_handle.expand2(vec2(5.0, 0.0)).contains(pos) {
                    app.file_history.drag = Some(ScrubDrag::Right);
                } else if bracket_rect.contains(pos) {
                    app.file_history.drag = Some(ScrubDrag::Pan { anchor_x: pos.x, orig: range });
                } else {
                    let dl = (pos.x - from_x).abs();
                    let dr = (pos.x - to_x).abs();
                    app.file_history.drag =
                        Some(if dl <= dr { ScrubDrag::Left } else { ScrubDrag::Right });
                }
            }
        }
        if track_resp.dragged() {
            if let (Some(drag), Some(pos)) =
                (app.file_history.drag, track_resp.interact_pointer_pos())
            {
                match drag {
                    ScrubDrag::Left => {
                        app.file_history.range = range.drag_left(nearest_tick(pos.x), n);
                    }
                    ScrubDrag::Right => {
                        app.file_history.range = range.drag_right(nearest_tick(pos.x), n);
                    }
                    ScrubDrag::Pan { anchor_x, orig } => {
                        let start_idx = nearest_tick(anchor_x) as isize;
                        let cur_idx = nearest_tick(pos.x) as isize;
                        app.file_history.range = orig.pan(cur_idx - start_idx, n);
                    }
                    ScrubDrag::VersionPlayhead => {
                        let idx = nearest_tick(pos.x).min(n - 1);
                        app.file_history.range = ScrubRange { from: idx.saturating_sub(1), to: idx };
                    }
                }
            }
        }
        if track_resp.drag_stopped() {
            app.file_history.drag = None;
        }
        if track_resp.clicked() {
            if let Some(pos) = track_resp.interact_pointer_pos() {
                let idx = nearest_tick(pos.x);
                if is_version_mode {
                    app.file_history.range = ScrubRange { from: idx.saturating_sub(1), to: idx };
                } else {
                    let dl = (pos.x - from_x).abs();
                    let dr = (pos.x - to_x).abs();
                    if dl < dr && idx < range.to {
                        app.file_history.range = range.drag_left(idx, n);
                    } else if idx > range.from {
                        app.file_history.range = range.drag_right(idx, n);
                    }
                }
            }
        }
    }

    if track_resp.hovered() && app.file_history.drag.is_none() {
        ui.ctx().pointer_latest_pos().map(|pos| nearest_tick(pos.x))
    } else {
        None
    }
}

fn format_scrubber_tick_label(rev: &HistoryRevision, is_legacy: bool) -> String {
    if is_legacy {
        format!("{} · {}", format_short_timestamp(rev.timestamp_ms), rev.author)
    } else {
        format!("#{} · {} · {}", rev.seq, format_short_timestamp(rev.timestamp_ms), rev.author)
    }
}

fn format_scrubber_readout(
    loaded: &LoadedHistory, mode: HistoryViewMode, range: ScrubRange, hovered_idx: Option<usize>,
) -> (String, bool) {
    if let Some(rev) = hovered_idx.and_then(|idx| loaded.revisions.get(idx)) {
        return (format_scrubber_tick_label(rev, loaded.is_legacy), true);
    }
    let n = loaded.revisions.len();
    if n == 0 {
        return (String::new(), false);
    }
    let from_idx = range.from.min(n - 1);
    let to_idx = range.to.min(n - 1);
    let from_rev = &loaded.revisions[from_idx];
    let to_rev = &loaded.revisions[to_idx];
    if mode == HistoryViewMode::Changes && n >= 2 && from_idx < to_idx {
        let label = if loaded.is_legacy {
            format!(
                "{} – {}",
                format_short_timestamp(from_rev.timestamp_ms),
                format_short_timestamp(to_rev.timestamp_ms),
            )
        } else {
            format!(
                "#{} → #{} · {} – {}",
                from_rev.seq,
                to_rev.seq,
                format_short_timestamp(from_rev.timestamp_ms),
                format_short_timestamp(to_rev.timestamp_ms),
            )
        };
        (label, false)
    } else {
        (format_scrubber_tick_label(to_rev, loaded.is_legacy), false)
    }
}

/// Quiet single-line inline scrub readout directly under the scrubber track (`N20`).
fn paint_scrubber_readout(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, loaded: &LoadedHistory,
    hovered_idx: Option<usize>,
) {
    let (label, is_hover) =
        format_scrubber_readout(loaded, app.file_history.mode, app.file_history.range, hovered_idx);
    if label.is_empty() {
        return;
    }
    let ink = if is_hover { ds.cs.neutral.text_low() } else { ds.cs.muted_text };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &label,
        11.0,
        15.0,
        Weight::Regular,
        ink,
        rect.width().max(24.0),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, rect.left() + 2.0, rect.center().y + m.ascender_h * 0.5);
}

fn paint_compact_handle(ui: &Ui, rect: Rect, is_left: bool, fill: Color32, grip_ink: Color32) {
    let corners = if is_left {
        CornerRadius { nw: 5, sw: 5, ne: 0, se: 0 }
    } else {
        CornerRadius { nw: 0, sw: 0, ne: 5, se: 5 }
    };
    ui.painter().rect_filled(rect, corners, fill);
    let cy = rect.center().y;
    let cx = rect.center().x;
    let stroke = Stroke::new(1.1, grip_ink.gamma_multiply(0.85));
    ui.painter().vline(cx, (cy - 4.5)..=(cy + 4.5), stroke);
}

fn session_index_for_rev(sessions: &[HistorySession], rev_idx: usize) -> Option<usize> {
    sessions
        .iter()
        .position(|s| rev_idx >= s.first_rev_idx && rev_idx <= s.last_rev_idx)
}

fn paint_sessions_list(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, loaded: &LoadedHistory,
) {
    let sessions = &loaded.sessions;
    if sessions.is_empty() {
        return;
    }

    let n_revs = loaded.revisions.len();
    let multi = n_revs >= 2;
    let mode = app.file_history.mode;
    let range = app.file_history.range;

    let after_s_idx = session_index_for_rev(sessions, range.to);
    let before_s_idx = if mode == HistoryViewMode::Changes && multi {
        session_index_for_rev(sessions, range.from)
    } else {
        None
    };

    // Since `sessions` is newest-first, `after_s_idx <= before_s_idx`.
    let sel_band: Option<(usize, usize)> = match (after_s_idx, before_s_idx) {
        (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
        (Some(a), None) => Some((a, a)),
        _ => None,
    };

    let row_h = 72.0;
    let spine_x_offset = 14.0;
    let scroll_id = Id::unique(("dh3_sessions_scroll", loaded.file_id));
    let mut clicked_event: Option<(usize, bool)> = None;

    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ui.set_height(rect.height());
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fixed(rect.height()))
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Open, Edge::Open)
            .show(ui, |ui, _| {
                ui.set_width(rect.width());
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Allocate full list height upfront so we can paint the unified
                // range highlight wash + continuous vertical timeline spine behind rows.
                let total_h = sessions.len() as f32 * row_h + 12.0;
                let (list_r, _) = ui.allocate_exact_size(vec2(rect.width(), total_h), Sense::hover());

                let spine_x = list_r.left() + spine_x_offset;
                let dot_y = |idx: usize| -> f32 { list_r.top() + idx as f32 * row_h + 19.0 };

                // 1) Unified subtle tonal wash enclosing the selected session / `After..Before` range.
                if let Some((top_i, bot_i)) = sel_band {
                    let band_r = Rect::from_min_max(
                        pos2(list_r.left(), list_r.top() + top_i as f32 * row_h + 2.0),
                        pos2(list_r.right(), list_r.top() + (bot_i + 1) as f32 * row_h - 4.0),
                    );
                    let wash = if ds.cs.mode == Mode::Dark {
                        ds.cs.accent().ui_bg().gamma_multiply(0.36)
                    } else {
                        ds.cs.accent().ui_bg().gamma_multiply(0.55)
                    };
                    let bdr = if ds.cs.mode == Mode::Dark {
                        ds.cs.accent().border_subtle()
                    } else {
                        ds.cs.accent().border()
                    };
                    ui.painter()
                        .rect_filled(band_r, CornerRadius::same(10), wash);
                    ui.painter().rect_stroke(
                        band_r,
                        CornerRadius::same(10),
                        Stroke::new(1.0, bdr),
                        StrokeKind::Inside,
                    );
                }

                // 2) Continuous quiet neutral timeline spine behind all session dots.
                if sessions.len() >= 2 {
                    let y0 = dot_y(0);
                    let y1 = dot_y(sessions.len() - 1);
                    ui.painter().vline(
                        spine_x,
                        y0..=y1,
                        Stroke::new(1.5, ds.cs.neutral.border_subtle()),
                    );
                }

                // 3) Accent vertical range spine connecting `After` dot down to `Before` dot.
                if let (Some(a), Some(b)) = (after_s_idx, before_s_idx) {
                    if a != b {
                        let y_top = dot_y(a.min(b));
                        let y_bot = dot_y(a.max(b));
                        ui.painter().vline(
                            spine_x,
                            y_top..=y_bot,
                            Stroke::new(2.0, ds.cs.accent().solid()),
                        );
                    }
                }

                // 4) Paint each session row + interact hit box.
                let now_local = Local::now();
                for (i, session) in sessions.iter().enumerate() {
                    let row_r = Rect::from_min_size(
                        pos2(list_r.left(), list_r.top() + i as f32 * row_h),
                        vec2(list_r.width(), row_h),
                    );
                    let resp = ui.interact(
                        row_r,
                        ui.scope_id().with(("dh3_session_row", loaded.file_id, i)),
                        Sense::click(),
                    );
                    let in_band = sel_band.is_some_and(|(t, b)| i >= t && i <= b);
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        if !in_band {
                            ui.painter().rect_filled(
                                row_r.shrink2(vec2(0.0, 2.0)),
                                CornerRadius::same(8),
                                ds.cs.neutral.ui_bg_hover().gamma_multiply(0.55),
                            );
                        }
                    }

                    if resp.clicked() {
                        let shift = ui.input(|inp| inp.modifiers.shift);
                        clicked_event = Some((i, shift));
                    }

                    let is_after = after_s_idx == Some(i);
                    let is_before = before_s_idx == Some(i) && !is_after;
                    let cy = dot_y(i);

                    // Node marker on the timeline spine.
                    if is_after {
                        ui.painter()
                            .circle_filled(pos2(spine_x, cy), 4.0, ds.cs.accent().solid());
                    } else if is_before {
                        ui.painter().circle_filled(
                            pos2(spine_x, cy),
                            4.2,
                            ds.cs.neutral.app_bg(),
                        );
                        ui.painter().circle_stroke(
                            pos2(spine_x, cy),
                            4.2,
                            Stroke::new(2.0, ds.cs.accent().solid()),
                        );
                    } else if in_band {
                        ui.painter().circle_filled(
                            pos2(spine_x, cy),
                            3.0,
                            ds.cs.accent().solid().gamma_multiply(0.75),
                        );
                    } else {
                        ui.painter()
                            .circle_filled(pos2(spine_x, cy), 3.0, ds.cs.neutral.border_hover());
                    }

                    // Content column right of spine.
                    let content_x = list_r.left() + 28.0;
                    let content_right = list_r.right() - 10.0;

                    // Optional right-aligned `After` / `Before` pill badge.
                    let mut badge_left = content_right;
                    if mode == HistoryViewMode::Changes && multi {
                        if is_after {
                            let pill_w = paint_role_pill(
                                ui,
                                ds,
                                pos2(content_right, cy),
                                "After",
                                true,
                            );
                            badge_left = content_right - pill_w - 6.0;
                        } else if is_before {
                            let pill_w = paint_role_pill(
                                ui,
                                ds,
                                pos2(content_right, cy),
                                "Before",
                                false,
                            );
                            badge_left = content_right - pill_w - 6.0;
                        }
                    }

                    // Line 1: Timestamp (`Today, 4:16 PM`, `Dec 8, 11:20 AM`).
                    let ts_str = format_session_timestamp(session.ended_at_ms, now_local);
                    let ts_ink = if is_after || is_before {
                        ds.cs.neutral.text_high()
                    } else {
                        ds.cs.neutral.text_low()
                    };
                    let (t_sh, t_m) = prepare_custom(
                        ui.ctx(),
                        &ts_str,
                        12.5,
                        16.0,
                        if is_after || is_before { Weight::Strong } else { Weight::Regular },
                        ts_ink,
                        (badge_left - content_x).max(40.0),
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(ui.painter(), t_sh, t_m, content_x, cy + t_m.ascender_h * 0.5);

                    // Line 2: Canonical `username_color` `O1` mini-avatar + author + `+N −M`.
                    let line2_cy = cy + 19.0;
                    let mut mx = content_x;
                    paint_o1_mini_avatar(ui, ds, pos2(mx + 6.5, line2_cy), 6.5, &session.author);
                    mx += 17.0;

                    let author_rem = (content_right - mx).max(24.0);
                    let (a_sh, a_m) = prepare_custom(
                        ui.ctx(),
                        &session.author,
                        12.0,
                        15.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        author_rem,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        a_sh,
                        a_m,
                        mx,
                        line2_cy + a_m.ascender_h * 0.5,
                    );
                    mx += a_m.box_rect.width() + 7.0;

                    if session.lines_added > 0 {
                        let s = format!("+{}", session.lines_added);
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            &s,
                            11.5,
                            15.0,
                            Weight::Strong,
                            ds.cs.success().text_low(),
                            50.0,
                            1,
                            false,
                            false,
                        );
                        if mx + m.box_rect.width() <= content_right {
                            paint_on_baseline(
                                ui.painter(),
                                sh,
                                m,
                                mx,
                                line2_cy + m.ascender_h * 0.5,
                            );
                            mx += m.box_rect.width() + 5.0;
                        }
                    }
                    if session.lines_removed > 0 {
                        let s = format!("−{}", session.lines_removed);
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            &s,
                            11.5,
                            15.0,
                            Weight::Strong,
                            ds.cs.danger().text_low(),
                            50.0,
                            1,
                            false,
                            false,
                        );
                        if mx + m.box_rect.width() <= content_right {
                            paint_on_baseline(
                                ui.painter(),
                                sh,
                                m,
                                mx,
                                line2_cy + m.ascender_h * 0.5,
                            );
                        }
                    }

                    // Line 3: 1-line summary of the first changed heading/line.
                    let line3_cy = line2_cy + 17.5;
                    let (s_sh, s_m) = prepare_custom(
                        ui.ctx(),
                        &session.summary,
                        11.5,
                        15.0,
                        Weight::Regular,
                        ds.cs.muted_text,
                        (content_right - content_x).max(40.0),
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        s_sh,
                        s_m,
                        content_x,
                        line3_cy + s_m.ascender_h * 0.5,
                    );
                }
            });
    });

    if let Some((clicked_idx, shift)) = clicked_event {
        let (next_range, next_mode) = select_session_click(
            sessions,
            clicked_idx,
            app.file_history.range,
            app.file_history.mode,
            n_revs,
            shift,
        );
        app.file_history.range = next_range;
        app.file_history.mode = next_mode;
    }
}

/// Paint a right-aligned `After` (solid accent pill) or `Before` (quiet neutral pill)
/// badge centered vertically at `right_center.y`, returning its width.
fn paint_role_pill(
    ui: &Ui, ds: &DesktopDs, right_center: Pos2, label: &str, solid_accent: bool,
) -> f32 {
    let (bg, fg) = if solid_accent {
        let solid = ds.cs.accent().solid();
        (solid, contrast_label_on(solid))
    } else {
        (ds.cs.neutral.ui_bg(), ds.cs.neutral.text_low())
    };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        10.5,
        14.0,
        Weight::Strong,
        fg,
        64.0,
        1,
        false,
        false,
    );
    let w = (m.box_rect.width() + 14.0).ceil();
    let h = 19.0;
    let r = Rect::from_center_size(pos2(right_center.x - w * 0.5, right_center.y), vec2(w, h));
    ui.painter().rect_filled(r, CornerRadius::same(10), bg);
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        r.center().x - m.box_rect.width() * 0.5,
        r.center().y + m.ascender_h * 0.5,
    );
    w
}

/// Paint a compact `O1` mini-avatar circle tinted with the author's canonical `username_color`.
fn paint_o1_mini_avatar(ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, author: &str) {
    let hue = Hue::from_palette(username_color(author));
    let scale = ds.cs.scale(hue);
    let fill = scale.ui_bg();
    let ring = scale.solid();
    let ink = scale.text_high();

    ui.painter().circle_filled(center, radius, fill);
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.25, ring));

    let initial: String = author
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &initial,
        radius * 1.15,
        radius * 1.4,
        Weight::Strong,
        ink,
        radius * 2.0,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        center.x - m.box_rect.width() * 0.5,
        center.y + m.ascender_h * 0.5,
    );
}

fn paint_centered_message(ui: &Ui, ds: &DesktopDs, rect: Rect, msg: &str) {
    let (sh, m) = prepare_custom(
        ui.ctx(),
        msg,
        13.0,
        18.0,
        Weight::Regular,
        ds.cs.muted_text,
        (rect.width() - 48.0).max(160.0),
        3,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        rect.center().x - m.box_rect.width() * 0.5,
        rect.center().y + m.ascender_h * 0.5,
    );
}

// ---------------------------------------------------------------------------
// Timestamp Formatting Helpers
// ---------------------------------------------------------------------------

fn format_short_timestamp(ms: i64) -> String {
    format_session_timestamp(ms, Local::now())
}

fn format_comparison_timestamp(from_ms: i64, to_ms: i64, now: chrono::DateTime<Local>) -> String {
    match (
        Local.timestamp_millis_opt(from_ms).single(),
        Local.timestamp_millis_opt(to_ms).single(),
    ) {
        (Some(a), Some(b))
            if a.year() == b.year() && a.month() == b.month() && a.day() == b.day() =>
        {
            a.format("%-I:%M %p").to_string()
        }
        (Some(_), _) => format_session_timestamp(from_ms, now),
        _ => "previous".to_string(),
    }
}

fn format_compact_comparison_timestamp(from_ms: i64, to_ms: i64) -> String {
    match (
        Local.timestamp_millis_opt(from_ms).single(),
        Local.timestamp_millis_opt(to_ms).single(),
    ) {
        (Some(a), Some(b))
            if a.year() == b.year() && a.month() == b.month() && a.day() == b.day() =>
        {
            a.format("%-I:%M %p").to_string()
        }
        (Some(a), _) => a.format("%b %-d").to_string(),
        _ => "prev".to_string(),
    }
}

fn format_session_timestamp(ms: i64, now: chrono::DateTime<Local>) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ms).single() else {
        return "Unknown".to_string();
    };
    let d = dt.date_naive();
    let today = now.date_naive();
    if d == today {
        format!("Today, {}", dt.format("%-I:%M %p"))
    } else if Some(d) == today.pred_opt() {
        format!("Yesterday, {}", dt.format("%-I:%M %p"))
    } else {
        dt.format("%b %-d, %-I:%M %p").to_string()
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_rev(seq: u64, timestamp_ms: i64, author: &str, text: &str) -> HistoryRevision {
        HistoryRevision {
            seq,
            timestamp_ms,
            author: author.to_string(),
            bytes: text.as_bytes().to_vec(),
            text: Some(Arc::from(text)),
        }
    }

    #[test]
    fn scrub_range_clamps_handles_pan_and_legacy_single_entry() {
        assert_eq!(ScrubRange::resolve(&[], None, None), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange::resolve(&[0], None, None), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange { from: 0, to: 0 }.drag_left(5, 1), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange { from: 0, to: 0 }.drag_right(5, 1), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange { from: 0, to: 0 }.pan(3, 1), ScrubRange { from: 0, to: 0 });

        let seqs = [10, 11, 12, 13, 14, 15];
        assert_eq!(
            ScrubRange::resolve(&seqs, Some(11), Some(14)),
            ScrubRange { from: 1, to: 4 }
        );
        assert_eq!(
            ScrubRange::resolve(&seqs, Some(15), Some(12)),
            ScrubRange { from: 1, to: 2 }
        );
        assert_eq!(ScrubRange::resolve(&seqs, None, None), ScrubRange { from: 4, to: 5 });

        let r = ScrubRange { from: 2, to: 4 };
        assert_eq!(r.drag_left(5, 6), ScrubRange { from: 3, to: 4 });
        assert_eq!(r.drag_left(0, 6), ScrubRange { from: 0, to: 4 });
        assert_eq!(r.drag_right(1, 6), ScrubRange { from: 2, to: 3 });
        assert_eq!(r.drag_right(99, 6), ScrubRange { from: 2, to: 5 });

        assert_eq!(r.pan(-10, 6), ScrubRange { from: 0, to: 2 });
        assert_eq!(r.pan(10, 6), ScrubRange { from: 3, to: 5 });
        assert_eq!(r.pan(1, 6), ScrubRange { from: 3, to: 5 });
    }

    #[test]
    fn tick_positions_stay_monotonic_and_within_track_bounds() {
        let ts = [1000, 1000, 1001, 50000, 50001, 100000];
        let xs = compute_tick_xs(&ts, 10.0, 250.0, 3.5);
        assert_eq!(xs.len(), ts.len());
        for w in xs.windows(2) {
            assert!(w[1] > w[0], "ticks must be strictly monotonic: {xs:?}");
        }
        assert!(*xs.first().unwrap() >= 10.0 - 0.01);
        assert!(*xs.last().unwrap() <= 250.0 + 0.01);
    }

    #[test]
    fn inline_diff_preserves_markdown_constructs_and_valid_byte_spans() {
        let old = "\
# Sync Engine Architecture

## Sync Protocol

Clients upload full snapshots on save and resolve concurrent edits via `wall_clock_ms` rather than local device clocks.

- Verify content `HMAC-SHA256` chain before applying remote deltas

```rust
pub struct DocEntry {
    pub seq: u64,
    pub blob: Vec<u8>,
}
```";

        let new = "\
# Sync Engine Architecture

## Sync Protocol

Clients append signed `DocEntry` deltas locally and resolve concurrent edits via **server-ordered sequence numbers** rather than local device clocks.

- Replay any `seq` range locally to reconstruct exact history and blame
- Verify content `HMAC-SHA256` chain before applying remote deltas
- [x] Prune obsolete CRDT tombstones once every peer advances past the watermark

```rust
pub struct DocEntry {
    pub seq: u64,
    pub ops: Vec<DiffOp>,
}
```";

        let built = build_inline_diff_document(old, new, true);
        assert!(built.lines_added >= 4);
        assert!(built.lines_removed >= 2);

        // Every span must be strictly inside valid UTF-8 char boundaries.
        for sp in &built.diff_spans {
            assert!(sp.range.start < sp.range.end);
            assert!(sp.range.end <= built.markdown.len());
            assert!(built.markdown.is_char_boundary(sp.range.start));
            assert!(built.markdown.is_char_boundary(sp.range.end));
        }

        // Inline code and bold tokens stay intact (never split mid-delimiter).
        let removed_slices: Vec<&str> = built
            .diff_spans
            .iter()
            .filter(|s| s.kind == DiffSpanKind::Removed)
            .map(|s| &built.markdown[s.range.clone()])
            .collect();
        let added_slices: Vec<&str> = built
            .diff_spans
            .iter()
            .filter(|s| s.kind == DiffSpanKind::Added)
            .map(|s| &built.markdown[s.range.clone()])
            .collect();

        assert!(
            removed_slices.iter().any(|s| s.contains("upload full snapshots on save")),
            "expected removed prose span, got: {removed_slices:?}"
        );
        assert!(
            removed_slices.iter().any(|s| s.contains("`wall_clock_ms`")),
            "expected intact removed inline code token, got: {removed_slices:?}"
        );
        assert!(
            added_slices.iter().any(|s| s.contains("append signed `DocEntry` deltas locally")),
            "expected added span with inline code, got: {added_slices:?}"
        );
        assert!(
            added_slices
                .iter()
                .any(|s| s.contains("**server-ordered sequence numbers**")),
            "expected intact added bold span, got: {added_slices:?}"
        );

        // Bullet and checkbox prefixes stay outside the highlight span so markers stay crisp.
        assert!(
            added_slices
                .iter()
                .any(|s| *s == "Replay any `seq` range locally to reconstruct exact history and blame"),
            "expected bullet body without `- ` prefix, got: {added_slices:?}"
        );
        assert!(
            added_slices
                .iter()
                .any(|s| *s == "Prune obsolete CRDT tombstones once every peer advances past the watermark"),
            "expected task body without `- [x] ` prefix, got: {added_slices:?}"
        );

        // Fenced code block lines get full-row `is_code_line` overlays (red + green).
        let code_lines: Vec<(&str, &DiffLineOverlay)> = built
            .diff_lines
            .iter()
            .filter(|(_, ov)| ov.is_code_line)
            .filter_map(|(&idx, ov)| built.markdown.lines().nth(idx).map(|l| (l, ov)))
            .collect();
        assert!(
            code_lines
                .iter()
                .any(|(l, ov)| l.contains("pub blob: Vec<u8>,") && ov.kind == DiffRailKind::Removed),
            "expected removed code line overlay, got: {code_lines:?}"
        );
        assert!(
            code_lines
                .iter()
                .any(|(l, ov)| l.contains("pub ops: Vec<DiffOp>,") && ov.kind == DiffRailKind::Added),
            "expected added code line overlay, got: {code_lines:?}"
        );
    }

    #[test]
    fn inline_diff_handles_multibyte_utf8_headings_and_unbalanced_fences_safely() {
        let old = "# Café — 設計プラン 🚀\n\nOld naïve résumé text.\n\n```rust\nlet x = \"こんにちは\";\n";
        let new = "# Café — 設計プラン v2 🚀\n\nNew naïve résumé text with 日本語.\n\n```rust\nlet x = \"さようなら\";\n```";

        let built = build_inline_diff_document(old, new, true);
        for sp in &built.diff_spans {
            assert!(sp.range.start < sp.range.end);
            assert!(built.markdown.is_char_boundary(sp.range.start));
            assert!(built.markdown.is_char_boundary(sp.range.end));
            // Must slice cleanly without panicking.
            let _ = &built.markdown[sp.range.clone()];
        }
        // Headings keep `# ` outside inline diff spans.
        assert!(built.markdown.starts_with("# "));
        // Fence parity is balanced (even number of ``` lines).
        let fence_count = built
            .markdown
            .lines()
            .filter(|l| l.trim_start().starts_with("```"))
            .count();
        assert_eq!(fence_count % 2, 0, "fences must stay balanced:\n{}", built.markdown);
    }

    #[test]
    fn inline_diff_round_trips_identical_text_with_zero_overlays() {
        let md = "# Title\n\nBody with `code` and **bold**.\n";
        let built = build_inline_diff_document(md, md, true);
        assert_eq!(built.markdown, md.trim_end_matches('\n'));
        assert!(built.diff_spans.is_empty());
        assert!(built.diff_lines.is_empty());
        assert_eq!(built.lines_added, 0);
        assert_eq!(built.lines_removed, 0);
    }

    #[test]
    fn session_clustering_and_click_shift_click_transitions() {
        let min = 60_000i64;
        let revs = vec![
            mk_rev(1, 0, "travis", "# Sync\nInitial outline.\n"),
            mk_rev(2, 5 * min, "travis", "# Sync\nInitial outline.\nAdded intro.\n"),
            // Same author after 30 min -> new session
            mk_rev(3, 35 * min, "travis", "# Sync\nInitial outline.\nAdded intro.\n## Protocol\n"),
            // Different author within 2 min -> new session
            mk_rev(
                4,
                37 * min,
                "parth",
                "# Sync\nInitial outline.\nAdded intro.\n## Protocol\nDelta ops.\n",
            ),
            mk_rev(
                5,
                40 * min,
                "parth",
                "# Sync\nInitial outline.\nAdded intro.\n## Protocol\nDelta ops.\nHMAC chain.\n",
            ),
        ];

        let sessions = cluster_revisions_into_sessions(&revisions_clone(&revs), SESSION_IDLE_GAP_MS);
        // Ordered newest-first: parth (3..=4), travis (2..=2), travis (0..=1).
        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions[0].author, "parth");
        assert_eq!((sessions[0].first_rev_idx, sessions[0].last_rev_idx), (3, 4));
        assert_eq!(sessions[0].baseline_rev_idx, Some(2));
        assert_eq!(sessions[0].lines_added, 2);

        assert_eq!(sessions[1].author, "travis");
        assert_eq!((sessions[1].first_rev_idx, sessions[1].last_rev_idx), (2, 2));
        assert_eq!(sessions[1].baseline_rev_idx, Some(1));
        assert!(sessions[1].summary.contains("Protocol"));

        assert_eq!(sessions[2].author, "travis");
        assert_eq!((sessions[2].first_rev_idx, sessions[2].last_rev_idx), (0, 1));
        assert_eq!(sessions[2].baseline_rev_idx, None);

        // Plain click on middle session while in Changes compares it against its baseline (1..2).
        let (r1, m1) = select_session_click(
            &sessions,
            1,
            ScrubRange { from: 2, to: 4 },
            HistoryViewMode::Changes,
            revs.len(),
            false,
        );
        assert_eq!(r1, ScrubRange { from: 1, to: 2 });
        assert_eq!(m1, HistoryViewMode::Changes);

        // Shift-click on newest session (idx 0, rev 4) compares 2..4 in Changes mode.
        let (r2, m2) = select_session_click(&sessions, 0, r1, HistoryViewMode::Version, revs.len(), true);
        assert_eq!(r2, ScrubRange { from: 2, to: 4 });
        assert_eq!(m2, HistoryViewMode::Changes);

        // Shift-click on oldest session (idx 2, rev 1) compares 1..4 in Changes mode.
        let (r3, m3) = select_session_click(&sessions, 2, r2, m2, revs.len(), true);
        assert_eq!(r3, ScrubRange { from: 1, to: 4 });
        assert_eq!(m3, HistoryViewMode::Changes);
    }

    #[test]
    fn clean_summary_snippet_strips_table_pipes_and_skips_dividers() {
        assert_eq!(clean_summary_snippet("| --- | :---: | ---: |"), "");
        assert_eq!(
            clean_summary_snippet("| `documents_v3` | Chunked snapshots and WAL |"),
            "documents_v3 · Chunked snapshots and WAL"
        );
        assert!(!clean_summary_snippet("| a | b |").contains('|'));
    }

    #[test]
    fn timestamps_unify_today_and_compact_comparison_stays_short() {
        let now = Local::now();
        let now_ms = now.timestamp_millis();
        assert_eq!(format_short_timestamp(now_ms), format_session_timestamp(now_ms, now));
        assert!(format_short_timestamp(now_ms).starts_with("Today, "));

        let earlier_day_ms = now_ms - 36 * 3_600_000;
        let compact = format_compact_comparison_timestamp(earlier_day_ms, now_ms);
        assert!(!compact.contains(':'), "compact cross-day label should drop time: {compact}");
        assert!(compact.len() <= 8, "compact cross-day label should fit narrow chip: {compact}");
    }

    fn revisions_clone(r: &[HistoryRevision]) -> Vec<HistoryRevision> {
        r.to_vec()
    }
}
