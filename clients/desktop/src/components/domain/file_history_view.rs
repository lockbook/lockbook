//! Video-Crop File History & Rendered Diff View (`Destination::FileHistory`).
//!
//! Pairs the `SC1` QuickTime Dimmed-Mask Bracket Scrubber (uniform vertical edit ticks
//! where horizontal clustering is the sole density signal) with a flat, hairline-separated
//! rendered diff canvas (`Snapshot | Inline | Split`). All `doc_history` / `read_document`
//! IO and snapshot replay run off the UI thread so scrubbing runs at 60fps.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use chrono::{Datelike, Local, TimeZone};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Layout, Rect, Sense, Stroke,
    StrokeKind, Ui, pos2, text::LayoutJob, vec2,
};
use lb::Uuid;
use similar::{ChangeTag, TextDiff};
use workspace_rs::file_cache::FilesExt;
use workspace_rs::tab::{Destination, Place};
use workspace_rs::theme::palette_v2::{Mode, username_color};

use crate::components::ds::{
    self, DesktopDs,
    kit::color::{Hue, contrast_label_on},
    kit::file_row::paint_vault_icon,
    kit::scroll::{Edge, Extent, ScrollView},
    kit::space::Space as DsSpace,
    kit::text::{Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, claim, display_file_name, place_at};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};

const TRACK_H: f32 = 40.0;
const TICK_H: f32 = 20.0;
const TICK_STROKE_W: f32 = 1.5;
const HANDLE_W: f32 = 12.0;
const TRACK_INSET_X: f32 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DiffViewMode {
    Snapshot,
    Inline,
    #[default]
    Split,
}

impl DiffViewMode {
    const ALL: [Self; 3] = [Self::Snapshot, Self::Inline, Self::Split];

    const fn label(self) -> &'static str {
        match self {
            Self::Snapshot => "Snapshot",
            Self::Inline => "Inline",
            Self::Split => "Split",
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

#[derive(Clone, Debug)]
struct LoadedHistory {
    file_id: Uuid,
    revisions: Vec<HistoryRevision>,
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
                seqs.iter()
                    .rposition(|&s| s <= target)
                    .unwrap_or(0)
            }
        };
        let mut to = to_seq.map(find_idx).unwrap_or(len - 1).min(len - 1);
        if to == 0 {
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

    // Raw time-normalized positions (fallback to even spacing if all timestamps equal).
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

    // Enforce minimum pixel separation so bursts of rapid edits fan out cleanly without stacking.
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

#[derive(Clone, Copy, Debug)]
enum ScrubDrag {
    Left,
    Right,
    Pan { anchor_x: f32, orig: ScrubRange },
    SnapshotPlayhead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WordSpan {
    text: String,
    changed: bool,
}

#[derive(Clone, Debug)]
enum DiffRow {
    Equal(String),
    Delete(String),
    Insert(String),
    Replace {
        old_line: String,
        new_line: String,
        old_spans: Vec<WordSpan>,
        new_spans: Vec<WordSpan>,
    },
}

#[derive(Clone, Debug)]
struct CachedDiff {
    key: (Uuid, usize, usize),
    rows: Vec<DiffRow>,
    lines_added: usize,
    lines_removed: usize,
}

/// Persistent UI + async worker state for `Destination::FileHistory`, stored on [`ShellApp`].
pub struct FileHistoryViewState {
    cached_key: Option<(Uuid, u64, u64)>,
    gen: Arc<AtomicU64>,
    loading: Arc<AtomicBool>,
    result: Arc<Mutex<Option<(u64, Arc<LoadedHistory>)>>>,
    loaded: Option<Arc<LoadedHistory>>,
    pub mode: DiffViewMode,
    range: ScrubRange,
    synced_dest: Option<(Uuid, Option<u64>, Option<u64>)>,
    drag: Option<ScrubDrag>,
    cached_diff: Option<Arc<CachedDiff>>,
}

impl Default for FileHistoryViewState {
    fn default() -> Self {
        Self {
            cached_key: None,
            gen: Arc::new(AtomicU64::new(0)),
            loading: Arc::new(AtomicBool::new(false)),
            result: Arc::new(Mutex::new(None)),
            loaded: None,
            mode: DiffViewMode::Split,
            range: ScrubRange { from: 0, to: 0 },
            synced_dest: None,
            drag: None,
            cached_diff: None,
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
        // Absorb any completed load first.
        let active_gen = self.gen.load(Ordering::SeqCst);
        let mut newly_loaded = false;
        if let Ok(mut guard) = self.result.try_lock() {
            if let Some((done_gen, hist)) = guard.take() {
                if done_gen == active_gen {
                    self.loaded = Some(hist);
                    self.cached_diff = None;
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

            let next_gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
            self.loading.store(true, Ordering::SeqCst);

            let (fallback_ts, fallback_author, is_shared) = {
                let files = ready.workspace.files.read().unwrap();
                let acct = ready.workspace.account.username.clone();
                let shared = crate::shell::dev_sidecar::PresenceStore::is_file_shared(&*files, file_id);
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
                        *guard = Some((next_gen, Arc::new(loaded)));
                    }
                    loading_ref.store(false, Ordering::SeqCst);
                    ctx.request_repaint();
                }
            });
        }

        // Sync `from_idx` / `to_idx` whenever the destination range or loaded revisions change.
        let dest_key = (file_id, from_seq, to_seq);
        if newly_loaded || self.synced_dest != Some(dest_key) {
            if let Some(loaded) = &self.loaded {
                if loaded.file_id == file_id {
                    let seqs: Vec<u64> = loaded.revisions.iter().map(|r| r.seq).collect();
                    self.range = ScrubRange::resolve(&seqs, from_seq, to_seq);
                    if loaded.revisions.len() <= 1 {
                        self.mode = DiffViewMode::Snapshot;
                    } else if newly_loaded && from_seq.is_none() && to_seq.is_some() {
                        self.mode = DiffViewMode::Snapshot;
                    } else if newly_loaded && self.mode == DiffViewMode::Snapshot && from_seq.is_some() {
                        self.mode = DiffViewMode::Split;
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
        // Ensure the latest on-disk content is represented if a save is still settling.
        if let Ok(current_bytes) = core.read_document(file_id) {
            let cur_hash = crate::shell::shadow_history::content_hash(&current_bytes);
            if unified.last().is_some_and(|last| last.content_hash != cur_hash) {
                let next_seq = unified.last().map(|r| r.seq + 1).unwrap_or(1);
                let ts = fallback_ts
                    .max(unified.last().map(|r| r.timestamp_ms).unwrap_or(0));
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
        return LoadedHistory { file_id, revisions, is_legacy: false, load_error: None };
    }

    match core.read_document(file_id) {
        Ok(bytes) => {
            let text = std::str::from_utf8(&bytes).ok().map(Arc::<str>::from);
            LoadedHistory {
                file_id,
                revisions: vec![HistoryRevision {
                    seq: 0,
                    timestamp_ms: fallback_ts,
                    author: fallback_author.to_string(),
                    bytes,
                    text,
                }],
                is_legacy: true,
                load_error: None,
            }
        }
        Err(err) => LoadedHistory {
            file_id,
            revisions: Vec::new(),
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

fn compute_diff_rows(old_text: &str, new_text: &str) -> (Vec<DiffRow>, usize, usize) {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut rows = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;

    let mut del_buf: Vec<String> = Vec::new();
    let mut ins_buf: Vec<String> = Vec::new();

    let flush_buffers = |del: &mut Vec<String>, ins: &mut Vec<String>, out: &mut Vec<DiffRow>| {
        let pairs = del.len().min(ins.len());
        for i in 0..pairs {
            let (old_spans, new_spans) = word_diff_spans(&del[i], &ins[i]);
            out.push(DiffRow::Replace {
                old_line: del[i].clone(),
                new_line: ins[i].clone(),
                old_spans,
                new_spans,
            });
        }
        for line in del.drain(..).skip(pairs) {
            out.push(DiffRow::Delete(line));
        }
        for line in ins.drain(..).skip(pairs) {
            out.push(DiffRow::Insert(line));
        }
    };

    for change in diff.iter_all_changes() {
        let line = change
            .value()
            .trim_end_matches('\n')
            .trim_end_matches('\r')
            .to_string();
        match change.tag() {
            ChangeTag::Equal => {
                flush_buffers(&mut del_buf, &mut ins_buf, &mut rows);
                rows.push(DiffRow::Equal(line));
            }
            ChangeTag::Delete => {
                removed += 1;
                del_buf.push(line);
            }
            ChangeTag::Insert => {
                added += 1;
                ins_buf.push(line);
            }
        }
    }
    flush_buffers(&mut del_buf, &mut ins_buf, &mut rows);

    (rows, added, removed)
}

fn word_diff_spans(old_line: &str, new_line: &str) -> (Vec<WordSpan>, Vec<WordSpan>) {
    let diff = TextDiff::from_words(old_line, new_line);
    let mut old_spans = Vec::new();
    let mut new_spans = Vec::new();
    for ch in diff.iter_all_changes() {
        let txt = ch.value().to_string();
        match ch.tag() {
            ChangeTag::Equal => {
                old_spans.push(WordSpan { text: txt.clone(), changed: false });
                new_spans.push(WordSpan { text: txt, changed: false });
            }
            ChangeTag::Delete => {
                old_spans.push(WordSpan { text: txt, changed: true });
            }
            ChangeTag::Insert => {
                new_spans.push(WordSpan { text: txt, changed: true });
            }
        }
    }
    (old_spans, new_spans)
}

/// Paint the Video-Crop File History & Rendered Diff View inside `rect`.
#[allow(clippy::too_many_arguments)]
pub fn show(
    app: &mut ShellApp, ui: &mut Ui, _global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    file_id: Uuid, from_seq: Option<u64>, to_seq: Option<u64>, queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());

    let shadow_store = app.shadow_history_store();
    let remote = app.sidecar_history_remote();
    let history_epoch = app.history_epoch;
    let (file_name, editor_max_w) = {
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
        (name, ready.workspace.cfg.get_column_width())
    };

    let loading = app.file_history.loading.load(Ordering::SeqCst);
    let Some(loaded) = app
        .file_history
        .loaded
        .as_ref()
        .filter(|l| l.file_id == file_id)
        .cloned()
    else {
        paint_loading_state(ui, ds, rect, if loading { "Loading version history…" } else { "Preparing history…" });
        claim(ui, rect);
        return;
    };

    if let Some(err) = &loaded.load_error {
        paint_loading_state(ui, ds, rect, err);
        claim(ui, rect);
        return;
    }

    if loaded.revisions.is_empty() {
        paint_loading_state(ui, ds, rect, "No revisions recorded for this document yet.");
        claim(ui, rect);
        return;
    }

    let n = loaded.revisions.len();
    let multi = n >= 2;
    if !multi {
        app.file_history.mode = DiffViewMode::Snapshot;
    }
    let range = app.file_history.range;
    let from_rev = &loaded.revisions[range.from.min(n - 1)];
    let to_rev = &loaded.revisions[range.to.min(n - 1)];

    // Compute or reuse cached diff for `(file_id, from_idx, to_idx)`.
    let diff_key = (file_id, range.from.min(n - 1), range.to.min(n - 1));
    if app
        .file_history
        .cached_diff
        .as_ref()
        .is_none_or(|c| c.key != diff_key)
    {
        let (rows, lines_added, lines_removed) = match (&from_rev.text, &to_rev.text) {
            (Some(old_t), Some(new_t)) if multi => compute_diff_rows(old_t, new_t),
            _ => (Vec::new(), 0, 0),
        };
        app.file_history.cached_diff =
            Some(Arc::new(CachedDiff { key: diff_key, rows, lines_added, lines_removed }));
    }
    let cached_diff = app.file_history.cached_diff.as_ref().cloned().unwrap();

    // ── Top SC1 Header + QuickTime Dimmed-Mask Bracket Scrubber ──
    let header_h = 44.0;
    let track_band_h = TRACK_H + 26.0;
    let scrubber_total_h = header_h + track_band_h + 6.0;
    let header_rect = Rect::from_min_size(rect.min, vec2(rect.width(), header_h));
    let track_band_rect = Rect::from_min_size(
        pos2(rect.left(), header_rect.bottom()),
        vec2(rect.width(), track_band_h + 6.0),
    );
    let canvas_rect =
        Rect::from_min_max(pos2(rect.left(), rect.top() + scrubber_total_h), rect.max);

    paint_sc1_header(
        app,
        ui,
        ds,
        header_rect,
        file_id,
        &file_name,
        &loaded,
        from_rev,
        to_rev,
        cached_diff.lines_added,
        cached_diff.lines_removed,
        queue,
    );

    let prev_range = app.file_history.range;
    paint_sc1_scrubber(app, ui, ds, track_band_rect, &loaded);
    if app.file_history.range != prev_range {
        let new_r = app.file_history.range;
        let next_from = if multi && app.file_history.mode != DiffViewMode::Snapshot {
            Some(loaded.revisions[new_r.from].seq)
        } else {
            None
        };
        let next_to = Some(loaded.revisions[new_r.to].seq);
        app.file_history.synced_dest = Some((file_id, next_from, next_to));
        if let Some(ready) = app.session.ready_mut() {
            ready
                .workspace
                .update_active_file_history(file_id, next_from, next_to);
        }
    }

    // Bottom hairline separating the scrubber from the diff canvas.
    ui.painter().hline(
        rect.left()..=rect.right(),
        canvas_rect.top() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // ── Rendered Diff Canvas (Snapshot | Inline | Split) ──
    if to_rev.text.is_none() {
        paint_loading_state(
            ui,
            ds,
            canvas_rect,
            "Visual diff is available for text and Markdown notes. You can still restore this snapshot.",
        );
    } else {
        match app.file_history.mode {
            DiffViewMode::Snapshot => {
                paint_snapshot_canvas(
                    ui,
                    ds,
                    canvas_rect,
                    file_id,
                    to_rev,
                    loaded.is_legacy,
                    editor_max_w,
                );
            }
            DiffViewMode::Inline => {
                paint_inline_diff_canvas(
                    ui,
                    ds,
                    canvas_rect,
                    file_id,
                    from_rev,
                    to_rev,
                    &cached_diff.rows,
                    editor_max_w,
                );
            }
            DiffViewMode::Split => {
                paint_split_diff_canvas(
                    ui,
                    ds,
                    canvas_rect,
                    file_id,
                    from_rev,
                    to_rev,
                    &cached_diff.rows,
                );
            }
        }
    }

    claim(ui, rect);
}

#[allow(clippy::too_many_arguments)]
fn paint_sc1_header(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, file_id: Uuid, file_name: &str,
    loaded: &LoadedHistory, from_rev: &HistoryRevision, to_rev: &HistoryRevision,
    lines_added: usize, lines_removed: usize, queue: &mut Vec<Action>,
) {
    let pad_x = DsSpace::S16.pts();
    let cy = rect.center().y;
    let multi = loaded.revisions.len() >= 2;
    let mode = app.file_history.mode;

    // ── Right cluster (right-to-left) ──
    let mut rx = rect.right() - pad_x;

    // 1) `Done ×`
    let (done_sh, done_m) = prepare_custom(
        ui.ctx(),
        "Done ×",
        12.5,
        16.0,
        Weight::Strong,
        ds.cs.accent().text_low(),
        80.0,
        1,
        false,
        false,
    );
    let done_w = done_m.box_rect.width() + 14.0;
    let done_r = Rect::from_center_size(pos2(rx - done_w * 0.5, cy), vec2(done_w, 28.0));
    let done_resp = ui.interact(done_r, ui.scope_id().with("sc1_done_btn"), Sense::click());
    if done_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(done_r, CornerRadius::same(6), ds.cs.accent().ui_bg());
    }
    paint_on_baseline(
        ui.painter(),
        done_sh,
        done_m,
        done_r.left() + 7.0,
        cy + done_m.ascender_h * 0.5,
    );
    if done_resp.clicked() {
        let can_back = app
            .session
            .ready()
            .is_some_and(|r| r.workspace.can_back());
        if can_back {
            queue.push(A::NavBack);
        } else {
            queue.push(A::OpenFile(file_id));
        }
    }
    rx = done_r.left() - 8.0;

    // 2) `Restore`
    let latest_rev = loaded.revisions.last().unwrap();
    let (res_sh, res_m) = prepare_custom(
        ui.ctx(),
        "Restore",
        12.5,
        16.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        80.0,
        1,
        false,
        false,
    );
    let res_w = res_m.box_rect.width() + 16.0;
    let res_r = Rect::from_center_size(pos2(rx - res_w * 0.5, cy), vec2(res_w, 28.0));
    let res_resp = ui.interact(res_r, ui.scope_id().with("sc1_restore_btn"), Sense::click());
    if res_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(res_r, CornerRadius::same(6), ds.cs.neutral.ui_bg_hover());
    }
    paint_on_baseline(
        ui.painter(),
        res_sh,
        res_m,
        res_r.left() + 8.0,
        cy + res_m.ascender_h * 0.5,
    );
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &res_resp,
        "Restore document to this snapshot as a new revision",
        None,
    );
    if res_resp.clicked() {
        queue.push(A::RestoreFileRevision {
            id: file_id,
            bytes: to_rev.bytes.clone(),
            prev_bytes: latest_rev.bytes.clone(),
            label: format_short_timestamp(to_rev.timestamp_ms),
        });
    }
    rx = res_r.left() - 6.0;

    // 3) Quiet `Copy link`
    let (cp_sh, cp_m) = prepare_custom(
        ui.ctx(),
        "Copy link",
        12.0,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        80.0,
        1,
        false,
        false,
    );
    let cp_w = cp_m.box_rect.width() + 14.0;
    let cp_r = Rect::from_center_size(pos2(rx - cp_w * 0.5, cy), vec2(cp_w, 28.0));
    let cp_resp = ui.interact(cp_r, ui.scope_id().with("sc1_copy_link_btn"), Sense::click());
    if cp_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(cp_r, CornerRadius::same(6), ds.cs.neutral.ui_bg_hover());
    }
    paint_on_baseline(
        ui.painter(),
        cp_sh,
        cp_m,
        cp_r.left() + 7.0,
        cy + cp_m.ascender_h * 0.5,
    );
    if cp_resp.clicked() {
        let dest = Destination::FileHistory {
            id: file_id,
            from: (multi && mode != DiffViewMode::Snapshot).then_some(from_rev.seq),
            to: Some(to_rev.seq),
        };
        queue.push(A::CopyLink(Place::new(dest)));
    }
    rx = cp_r.left() - 10.0;

    // 4) `[Snapshot | Inline | Split]` segmented control
    let mut seg_metrics = Vec::with_capacity(3);
    let mut seg_w_sum = 0.0f32;
    for m in DiffViewMode::ALL {
        let active = m == mode;
        let disabled = !multi && m != DiffViewMode::Snapshot;
        let ink = if active {
            ds.cs.accent().text_high()
        } else if disabled {
            ds.cs.muted_text.gamma_multiply(0.5)
        } else {
            ds.cs.neutral.text_low()
        };
        let (sh, tm) = prepare_custom(
            ui.ctx(),
            m.label(),
            12.0,
            16.0,
            if active { Weight::Strong } else { Weight::Regular },
            ink,
            80.0,
            1,
            false,
            false,
        );
        let w = tm.box_rect.width() + 18.0;
        seg_w_sum += w;
        seg_metrics.push((m, disabled, w, sh, tm));
    }
    let seg_track_w = seg_w_sum + 4.0;
    let seg_track_r =
        Rect::from_center_size(pos2(rx - seg_track_w * 0.5, cy), vec2(seg_track_w, 28.0));
    ui.painter()
        .rect_filled(seg_track_r, CornerRadius::same(7), ds.cs.neutral.subtle_bg());
    ui.painter().rect_stroke(
        seg_track_r,
        CornerRadius::same(7),
        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );

    let mut sx = seg_track_r.left() + 2.0;
    for (m, disabled, w, sh, tm) in seg_metrics {
        let sr = Rect::from_min_size(pos2(sx, seg_track_r.top() + 2.0), vec2(w, 24.0));
        let active = m == mode;
        let resp = ui.interact(
            sr,
            ui.scope_id().with(("sc1_mode", m)),
            if disabled { Sense::hover() } else { Sense::click() },
        );
        if !disabled && resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if active {
            ui.painter()
                .rect_filled(sr, CornerRadius::same(5), ds.cs.accent().ui_bg());
            let stroke_col = if ds.cs.mode == Mode::Dark {
                ds.cs.accent().border_subtle()
            } else {
                ds.cs.accent().border()
            };
            ui.painter()
                .rect_stroke(sr, CornerRadius::same(5), Stroke::new(1.0, stroke_col), StrokeKind::Inside);
        } else if !disabled && resp.hovered() {
            ui.painter()
                .rect_filled(sr, CornerRadius::same(5), ds.cs.neutral.ui_bg_hover());
        }
        paint_on_baseline(
            ui.painter(),
            sh,
            tm,
            sr.center().x - tm.box_rect.width() * 0.5,
            sr.center().y + tm.ascender_h * 0.5,
        );
        if !disabled && resp.clicked() && !active {
            app.file_history.mode = m;
        }
        sx += w;
    }
    rx = seg_track_r.left() - 14.0;

    // ── Left cluster: file icon + title · time range · author +added -removed ──
    let mut lx = rect.left() + pad_x;
    let file_icon = ds::file_icon_for(file_name, false, false);
    paint_vault_icon(ui, pos2(lx + 8.0, cy), 15.0, file_icon, ds.el(), &ds.cs, false, None);
    lx += 22.0;

    let paint_part = |ui: &Ui, cur_x: &mut f32, text: &str, size: f32, weight: Weight, col: Color32| {
        let rem = (rx - *cur_x).max(0.0);
        if rem < 12.0 || text.is_empty() {
            return;
        }
        let (sh, m) = prepare_custom(ui.ctx(), text, size, 18.0, weight, col, rem, 1, false, false);
        paint_on_baseline(ui.painter(), sh, m, *cur_x, cy + m.ascender_h * 0.5);
        *cur_x += m.box_rect.width();
    };

    let title = display_file_name(file_name);
    paint_part(ui, &mut lx, title, 13.5, Weight::Strong, ds.cs.neutral.text_high());

    let range_text = if multi && mode != DiffViewMode::Snapshot {
        format!("  ·  {}", format_time_range(from_rev.timestamp_ms, to_rev.timestamp_ms))
    } else {
        format!("  ·  {}", format_short_timestamp(to_rev.timestamp_ms))
    };
    paint_part(ui, &mut lx, &range_text, 12.5, Weight::Regular, ds.cs.neutral.text_low());

    // Author badge tinted with canonical `username_color`.
    if !to_rev.author.is_empty() {
        let author_hue = Hue::from_palette(username_color(&to_rev.author));
        let author_col = ds.cs.scale(author_hue).text_low();
        let author_str = format!("   {}", to_rev.author);
        paint_part(ui, &mut lx, &author_str, 12.0, Weight::Regular, author_col);
    }

    if multi && mode != DiffViewMode::Snapshot {
        if lines_added > 0 {
            let add_s = format!("  +{lines_added}");
            paint_part(ui, &mut lx, &add_s, 12.0, Weight::Strong, ds.cs.success().text_low());
        }
        if lines_removed > 0 {
            let del_s = format!(" -{lines_removed}");
            paint_part(ui, &mut lx, &del_s, 12.0, Weight::Strong, ds.cs.danger().text_low());
        }
    }
}

fn paint_sc1_scrubber(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, band: Rect, loaded: &LoadedHistory,
) {
    let pad_x = DsSpace::S16.pts();
    let track = Rect::from_min_size(
        pos2(band.left() + pad_x, band.top() + 2.0),
        vec2((band.width() - pad_x * 2.0).max(80.0), TRACK_H),
    );
    let track_corners = CornerRadius::same(7);
    ui.painter()
        .rect_filled(track, track_corners, ds.cs.neutral.subtle_bg());
    ui.painter().rect_stroke(
        track,
        track_corners,
        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );

    let n = loaded.revisions.len();
    let timestamps: Vec<i64> = loaded.revisions.iter().map(|r| r.timestamp_ms).collect();
    let tick_left = track.left() + TRACK_INSET_X;
    let tick_right = track.right() - TRACK_INSET_X;
    let xs = compute_tick_xs(&timestamps, tick_left, tick_right, 5.0);

    // 1) Paint ALL ticks with 100% UNIFORM height, stroke width, and base brightness.
    //    Horizontal clustering alone communicates edit density!
    let tick_col = if ds.cs.mode == Mode::Dark {
        ds.cs.neutral.text_high().gamma_multiply(0.82)
    } else {
        ds.cs.neutral.text_high().gamma_multiply(0.68)
    };
    let tick_top = track.center().y - TICK_H * 0.5;
    let tick_bot = track.center().y + TICK_H * 0.5;
    for &x in &xs {
        ui.painter()
            .vline(x, tick_top..=tick_bot, Stroke::new(TICK_STROKE_W, tick_col));
    }

    let range = app.file_history.range;
    let multi = n >= 2;
    let is_snapshot_mode = app.file_history.mode == DiffViewMode::Snapshot || !multi;

    // 2) Compute bracket / playhead geometry & handle pointer interactions.
    let from_x = xs.get(range.from).copied().unwrap_or(tick_left);
    let to_x = xs.get(range.to).copied().unwrap_or(tick_right);

    let bracket_left = (from_x - HANDLE_W - 2.0).max(track.left());
    let bracket_right = (to_x + HANDLE_W + 2.0).min(track.right());
    let bracket_rect = Rect::from_min_max(
        pos2(bracket_left, track.top()),
        pos2(bracket_right.max(bracket_left + HANDLE_W * 2.0 + 4.0), track.bottom()),
    );

    let left_handle = Rect::from_min_max(
        bracket_rect.min,
        pos2(bracket_rect.left() + HANDLE_W, bracket_rect.bottom()),
    );
    let right_handle = Rect::from_min_max(
        pos2(bracket_rect.right() - HANDLE_W, bracket_rect.top()),
        bracket_rect.max,
    );

    // Subtle dimmed negative-space mask outside the selected bracket (QuickTime crop look).
    let mask_col = if ds.cs.mode == Mode::Dark {
        Color32::from_black_alpha(125)
    } else {
        Color32::from_white_alpha(135)
    };
    if !is_snapshot_mode {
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

        // Accent wash inside selected range (re-tint behind crisp top/bottom rails).
        let inner_sel = Rect::from_min_max(
            pos2(left_handle.right(), track.top() + 2.5),
            pos2(right_handle.left(), track.bottom() - 2.5),
        );
        if inner_sel.width() > 1.0 {
            ui.painter().rect_filled(
                inner_sel,
                0.0,
                ds.cs.accent().ui_bg().gamma_multiply(0.32),
            );
        }

        let accent = ds.cs.accent().solid();
        // Top & bottom bracket rails.
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(left_handle.right() - 1.0, track.top()),
                pos2(right_handle.left() + 1.0, track.top() + 3.0),
            ),
            0.0,
            accent,
        );
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(left_handle.right() - 1.0, track.bottom() - 3.0),
                pos2(right_handle.left() + 1.0, track.bottom()),
            ),
            0.0,
            accent,
        );

        // Top-center subtle pan grab bar pill inside bracket.
        if inner_sel.width() >= 48.0 {
            let pill_w = (inner_sel.width() * 0.22).clamp(24.0, 44.0);
            let pill = Rect::from_center_size(
                pos2(inner_sel.center().x, track.top() + 6.5),
                vec2(pill_w, 2.5),
            );
            ui.painter()
                .rect_filled(pill, CornerRadius::same(2), accent.gamma_multiply(0.65));
        }

        // Left & right QuickTime `||` grip handles.
        let grip_ink = contrast_label_on(accent);
        paint_bracket_handle(ui, left_handle, true, accent, grip_ink);
        paint_bracket_handle(ui, right_handle, false, accent, grip_ink);
    } else {
        // Snapshot mode: crisp playhead pill at `to_x` with dimmed future region to the right.
        if to_x + 4.0 < track.right() {
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(to_x + 4.0, track.top()), track.max),
                CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 },
                mask_col,
            );
        }
        let accent = ds.cs.accent().solid();
        let head = Rect::from_center_size(pos2(to_x, track.center().y), vec2(4.0, TRACK_H - 4.0));
        ui.painter().rect_filled(head, CornerRadius::same(2), accent);
    }

    // 3) Track pointer interaction (handles + interior pan + click-to-jump + tick tooltip).
    let track_resp = ui.interact(
        track,
        ui.scope_id().with(("sc1_track", loaded.file_id)),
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
            if !is_snapshot_mode {
                let over_l = left_handle.expand2(vec2(4.0, 0.0)).contains(pointer);
                let over_r = right_handle.expand2(vec2(4.0, 0.0)).contains(pointer);
                let over_mid = bracket_rect.contains(pointer) && !over_l && !over_r;
                if over_l || over_r || matches!(app.file_history.drag, Some(ScrubDrag::Left | ScrubDrag::Right)) {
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
                if is_snapshot_mode {
                    app.file_history.drag = Some(ScrubDrag::SnapshotPlayhead);
                } else if left_handle.expand2(vec2(5.0, 0.0)).contains(pos) {
                    app.file_history.drag = Some(ScrubDrag::Left);
                } else if right_handle.expand2(vec2(5.0, 0.0)).contains(pos) {
                    app.file_history.drag = Some(ScrubDrag::Right);
                } else if bracket_rect.contains(pos) {
                    app.file_history.drag = Some(ScrubDrag::Pan { anchor_x: pos.x, orig: range });
                } else {
                    // Drag started outside bracket: grab whichever handle is closer.
                    let dl = (pos.x - from_x).abs();
                    let dr = (pos.x - to_x).abs();
                    app.file_history.drag = Some(if dl <= dr { ScrubDrag::Left } else { ScrubDrag::Right });
                }
            }
        }
        if track_resp.dragged() {
            if let (Some(drag), Some(pos)) = (app.file_history.drag, track_resp.interact_pointer_pos()) {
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
                    ScrubDrag::SnapshotPlayhead => {
                        let idx = nearest_tick(pos.x).min(n - 1);
                        let new_from = idx.saturating_sub(1);
                        app.file_history.range = ScrubRange { from: new_from, to: idx };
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
                if is_snapshot_mode {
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

    // Hover tooltip on the nearest tick under the pointer.
    if track_resp.hovered() && app.file_history.drag.is_none() {
        if let Some(pos) = ui.ctx().pointer_latest_pos() {
            let idx = nearest_tick(pos.x);
            if let Some(rev) = loaded.revisions.get(idx) {
                let tip = if loaded.is_legacy {
                    format!("{} · {}", format_short_timestamp(rev.timestamp_ms), rev.author)
                } else {
                    format!(
                        "#{} · {} · {}",
                        rev.seq,
                        format_short_timestamp(rev.timestamp_ms),
                        rev.author
                    )
                };
                ds::show_tooltip(ui.ctx(), ds, &track_resp, &tip, None);
            }
        }
    }

    // 4) Quiet date anchor labels below the track without overlap.
    let label_y = track.bottom() + 6.0;
    let mut last_label_right = f32::NEG_INFINITY;
    let mut last_date_key = String::new();
    for (i, &x) in xs.iter().enumerate() {
        let label = format_date_anchor(loaded.revisions[i].timestamp_ms);
        if label == last_date_key && i + 1 < n {
            continue;
        }
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &label,
            11.0,
            14.0,
            Weight::Regular,
            ds.cs.muted_text,
            80.0,
            1,
            false,
            false,
        );
        let lx = (x - m.box_rect.width() * 0.5)
            .clamp(track.left(), (track.right() - m.box_rect.width()).max(track.left()));
        if lx >= last_label_right + 22.0 {
            paint_on_baseline(ui.painter(), sh, m, lx, label_y + m.ascender_h);
            last_label_right = lx + m.box_rect.width();
            last_date_key = label;
        }
    }
}

fn paint_bracket_handle(ui: &Ui, rect: Rect, is_left: bool, fill: Color32, grip_ink: Color32) {
    let corners = if is_left {
        CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }
    } else {
        CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 }
    };
    ui.painter().rect_filled(rect, corners, fill);
    let cy = rect.center().y;
    let cx = rect.center().x;
    let stroke = Stroke::new(1.25, grip_ink.gamma_multiply(0.88));
    ui.painter().vline(cx - 1.75, (cy - 5.5)..=(cy + 5.5), stroke);
    ui.painter().vline(cx + 1.75, (cy - 5.5)..=(cy + 5.5), stroke);
}

fn paint_loading_state(ui: &Ui, ds: &DesktopDs, rect: Rect, msg: &str) {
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

#[derive(Clone, Copy)]
enum BlockStyle {
    H1,
    H2,
    H3,
    Bullet,
    Task,
    Quote,
    Code,
    Paragraph,
}

fn classify_markdown_line(line: &str, in_code_fence: &mut bool) -> (BlockStyle, String) {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") {
        *in_code_fence = !*in_code_fence;
        return (BlockStyle::Code, line.to_string());
    }
    if *in_code_fence {
        return (BlockStyle::Code, line.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("### ") {
        return (BlockStyle::H3, rest.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("## ") {
        return (BlockStyle::H2, rest.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("# ") {
        return (BlockStyle::H1, rest.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("- [x] ").or_else(|| trimmed.strip_prefix("- [X] ")) {
        return (BlockStyle::Task, format!("☑  {rest}"));
    }
    if let Some(rest) = trimmed.strip_prefix("- [ ] ") {
        return (BlockStyle::Task, format!("☐  {rest}"));
    }
    if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
        return (BlockStyle::Bullet, format!("•  {rest}"));
    }
    if let Some(rest) = trimmed.strip_prefix("> ") {
        return (BlockStyle::Quote, rest.to_string());
    }
    (BlockStyle::Paragraph, line.to_string())
}

fn estimate_styled_line_height(style: BlockStyle, text: &str, max_w: f32) -> f32 {
    let (font_size, char_w_factor) = match style {
        BlockStyle::H1 => (21.0, 0.56),
        BlockStyle::H2 => (17.5, 0.56),
        BlockStyle::H3 => (15.0, 0.56),
        BlockStyle::Code => (12.5, 0.62),
        BlockStyle::Quote | BlockStyle::Bullet | BlockStyle::Task | BlockStyle::Paragraph => {
            (13.5, 0.54)
        }
    };
    let line_h = font_size * 1.35;
    let chars_per_line = (max_w.max(60.0) / (font_size * char_w_factor)).max(8.0);
    let wrapped = ((text.chars().count().max(1) as f32) / chars_per_line).ceil().max(1.0);
    wrapped * line_h
}

fn layout_styled_line(
    ui: &Ui, ds: &DesktopDs, style: BlockStyle, text: &str, spans: Option<&[WordSpan]>,
    span_bg: Color32, strikethrough: bool, max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let (font_size, family, base_col) = match style {
        BlockStyle::H1 => (21.0, FontFamily::Proportional, ds.cs.neutral.text_high()),
        BlockStyle::H2 => (17.5, FontFamily::Proportional, ds.cs.neutral.text_high()),
        BlockStyle::H3 => (15.0, FontFamily::Proportional, ds.cs.neutral.text_high()),
        BlockStyle::Code => (12.5, FontFamily::Monospace, ds.cs.neutral.text_high()),
        BlockStyle::Quote => (13.5, FontFamily::Proportional, ds.cs.neutral.text_low()),
        BlockStyle::Bullet | BlockStyle::Task | BlockStyle::Paragraph => {
            (13.5, FontFamily::Proportional, ds.cs.neutral.text_high())
        }
    };

    let mut job = LayoutJob::default();
    job.wrap.max_width = max_w.max(60.0);
    let font_id = FontId::new(font_size, family);

    if let Some(word_spans) = spans {
        for sp in word_spans {
            let mut fmt = egui::TextFormat::simple(font_id.clone(), base_col);
            if sp.changed {
                fmt.background = span_bg;
                if strikethrough {
                    fmt.strikethrough = Stroke::new(1.0, base_col.gamma_multiply(0.6));
                }
            }
            job.append(&sp.text, 0.0, fmt);
        }
    } else {
        let mut fmt = egui::TextFormat::simple(font_id, base_col);
        if strikethrough {
            fmt.strikethrough = Stroke::new(1.0, base_col.gamma_multiply(0.55));
        }
        job.append(if text.is_empty() { " " } else { text }, 0.0, fmt);
    }

    ui.fonts_mut(|f| f.layout_job(job))
}

#[allow(clippy::too_many_arguments)]
fn paint_snapshot_canvas(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, file_id: Uuid, rev: &HistoryRevision,
    is_legacy: bool, editor_max_w: f32,
) {
    let min_pad = DsSpace::S24.pts();
    let max_col = editor_max_w.max(320.0);
    let inner_w = (rect.width() - min_pad * 2.0).min(max_col).max(160.0);
    let left_pad = ((rect.width() - inner_w) * 0.5).max(min_pad);
    let text = rev.text.as_deref().unwrap_or("");

    let scroll_id = Id::unique(("sc1_snap_scroll", file_id));
    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ui.set_height(rect.height());
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fixed(rect.height()))
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::ChromeRuled, Edge::Open)
            .show(ui, |ui, _| {
                ui.set_width(rect.width());
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Quiet snapshot caption header.
                let (cap_r, _) = ui.allocate_exact_size(vec2(rect.width(), 34.0), Sense::hover());
                let cap_text = if is_legacy {
                    format!(
                        "Single snapshot · {} · Version history records edits going forward",
                        format_short_timestamp(rev.timestamp_ms)
                    )
                } else {
                    format!(
                        "Snapshot · #{} · {} · {}",
                        rev.seq,
                        format_short_timestamp(rev.timestamp_ms),
                        rev.author
                    )
                };
                let (csh, cm) = prepare_custom(
                    ui.ctx(),
                    &cap_text,
                    11.5,
                    16.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    inner_w,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    csh,
                    cm,
                    cap_r.left() + left_pad,
                    cap_r.center().y + cm.ascender_h * 0.5,
                );

                let clip = ui.clip_rect().expand(140.0);
                let mut in_fence = false;
                for line in text.lines() {
                    let (style, display) = classify_markdown_line(line, &mut in_fence);
                    let pad_y = match style {
                        BlockStyle::H1 | BlockStyle::H2 => 6.0,
                        _ => 3.0,
                    };
                    let cursor_y = ui.cursor().top();
                    let est_h = (estimate_styled_line_height(style, &display, inner_w - 16.0)
                        + pad_y * 2.0)
                        .max(20.0);
                    if cursor_y + est_h < clip.top() || cursor_y > clip.bottom() {
                        ui.allocate_exact_size(vec2(rect.width(), est_h), Sense::hover());
                        continue;
                    }
                    let galley = layout_styled_line(
                        ui,
                        ds,
                        style,
                        &display,
                        None,
                        Color32::TRANSPARENT,
                        false,
                        inner_w - 16.0,
                    );
                    let row_h = (galley.size().y + pad_y * 2.0).max(20.0);
                    let (row_r, _) = ui.allocate_exact_size(vec2(rect.width(), row_h), Sense::hover());
                    let content_r =
                        Rect::from_min_size(pos2(row_r.left() + left_pad, row_r.top()), vec2(inner_w, row_h));
                    if matches!(style, BlockStyle::Code) {
                        ui.painter()
                            .rect_filled(content_r, CornerRadius::same(4), ds.cs.neutral.subtle_bg());
                    } else if matches!(style, BlockStyle::Quote) {
                        ui.painter().vline(
                            content_r.left() + 4.0,
                            (content_r.top() + 3.0)..=(content_r.bottom() - 3.0),
                            Stroke::new(2.0, ds.cs.neutral.border()),
                        );
                    }
                    let indent = match style {
                        BlockStyle::Quote => 14.0,
                        BlockStyle::Bullet | BlockStyle::Task => 8.0,
                        BlockStyle::Code => 10.0,
                        _ => 0.0,
                    };
                    ui.painter().galley(
                        pos2(content_r.left() + indent, content_r.top() + pad_y),
                        galley,
                        ds.cs.neutral.text_high(),
                    );
                }

                ui.allocate_exact_size(vec2(rect.width(), 40.0), Sense::hover());
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_inline_diff_canvas(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, file_id: Uuid, from_rev: &HistoryRevision,
    to_rev: &HistoryRevision, rows: &[DiffRow], editor_max_w: f32,
) {
    let min_pad = DsSpace::S24.pts();
    let max_col = editor_max_w.max(320.0);
    let inner_w = (rect.width() - min_pad * 2.0).min(max_col).max(160.0);
    let left_pad = ((rect.width() - inner_w) * 0.5).max(min_pad);

    let scroll_id = Id::unique(("sc1_inline_scroll", file_id));
    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ui.set_height(rect.height());
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fixed(rect.height()))
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::ChromeRuled, Edge::Open)
            .show(ui, |ui, _| {
                ui.set_width(rect.width());
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Quiet range caption
                let (cap_r, _) = ui.allocate_exact_size(vec2(rect.width(), 34.0), Sense::hover());
                let cap = format!(
                    "Inline diff · #{} → #{} · {}",
                    from_rev.seq,
                    to_rev.seq,
                    format_time_range(from_rev.timestamp_ms, to_rev.timestamp_ms)
                );
                let (csh, cm) = prepare_custom(
                    ui.ctx(),
                    &cap,
                    11.5,
                    16.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    inner_w,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    csh,
                    cm,
                    cap_r.left() + left_pad,
                    cap_r.center().y + cm.ascender_h * 0.5,
                );

                let mut in_fence = false;
                for row in rows {
                    match row {
                        DiffRow::Equal(line) => {
                            let (style, display) = classify_markdown_line(line, &mut in_fence);
                            paint_inline_row(
                                ui,
                                ds,
                                rect.width(),
                                left_pad,
                                inner_w,
                                style,
                                &display,
                                None,
                                None,
                                None,
                                false,
                            );
                        }
                        DiffRow::Delete(line) => {
                            let (style, display) = classify_markdown_line(line, &mut in_fence);
                            paint_inline_row(
                                ui,
                                ds,
                                rect.width(),
                                left_pad,
                                inner_w,
                                style,
                                &display,
                                None,
                                Some(ds.cs.danger().subtle_bg()),
                                Some(ds.cs.danger().solid()),
                                true,
                            );
                        }
                        DiffRow::Insert(line) => {
                            let (style, display) = classify_markdown_line(line, &mut in_fence);
                            paint_inline_row(
                                ui,
                                ds,
                                rect.width(),
                                left_pad,
                                inner_w,
                                style,
                                &display,
                                None,
                                Some(ds.cs.success().subtle_bg()),
                                Some(ds.cs.success().solid()),
                                false,
                            );
                        }
                        DiffRow::Replace { old_line, new_line, old_spans, new_spans } => {
                            let mut f1 = in_fence;
                            let (s_old, d_old) = classify_markdown_line(old_line, &mut f1);
                            paint_inline_row(
                                ui,
                                ds,
                                rect.width(),
                                left_pad,
                                inner_w,
                                s_old,
                                &d_old,
                                Some(old_spans.as_slice()),
                                Some(ds.cs.danger().subtle_bg()),
                                Some(ds.cs.danger().solid()),
                                true,
                            );
                            let (s_new, d_new) = classify_markdown_line(new_line, &mut in_fence);
                            paint_inline_row(
                                ui,
                                ds,
                                rect.width(),
                                left_pad,
                                inner_w,
                                s_new,
                                &d_new,
                                Some(new_spans.as_slice()),
                                Some(ds.cs.success().subtle_bg()),
                                Some(ds.cs.success().solid()),
                                false,
                            );
                        }
                    }
                }

                ui.allocate_exact_size(vec2(rect.width(), 40.0), Sense::hover());
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_inline_row(
    ui: &mut Ui, ds: &DesktopDs, full_w: f32, left_pad: f32, inner_w: f32, style: BlockStyle,
    display: &str, spans: Option<&[WordSpan]>, wash: Option<Color32>, rail: Option<Color32>,
    is_removed: bool,
) {
    let pad_y = if wash.is_some() { 5.0 } else { 3.0 };
    let clip = ui.clip_rect().expand(140.0);
    let cursor_y = ui.cursor().top();
    let est_h = (estimate_styled_line_height(style, display, inner_w - 22.0) + pad_y * 2.0).max(22.0);
    if cursor_y + est_h < clip.top() || cursor_y > clip.bottom() {
        ui.allocate_exact_size(vec2(full_w, est_h), Sense::hover());
        return;
    }

    let span_bg = if is_removed {
        ds.cs.danger().ui_bg_hover()
    } else {
        ds.cs.success().ui_bg_hover()
    };
    let galley = layout_styled_line(
        ui,
        ds,
        style,
        display,
        spans,
        span_bg,
        is_removed,
        inner_w - 22.0,
    );
    let row_h = (galley.size().y + pad_y * 2.0).max(22.0);
    let (row_r, _) = ui.allocate_exact_size(vec2(full_w, row_h), Sense::hover());
    let content_r =
        Rect::from_min_size(pos2(row_r.left() + left_pad, row_r.top() + 1.0), vec2(inner_w, row_h - 2.0));

    if let Some(bg) = wash {
        ui.painter()
            .rect_filled(content_r, CornerRadius::same(4), bg);
    }
    if let Some(rc) = rail {
        ui.painter().rect_filled(
            Rect::from_min_size(content_r.min, vec2(2.5, content_r.height())),
            CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 },
            rc,
        );
    }
    ui.painter().galley(
        pos2(content_r.left() + 12.0, content_r.top() + pad_y - 1.0),
        galley,
        ds.cs.neutral.text_high(),
    );
}

/// Flat hairline-separated two-column `Before | After` rendered diff (matching
/// `02_refined_activity_and_diff.png` — zero raised nested cards).
fn paint_split_diff_canvas(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, file_id: Uuid, from_rev: &HistoryRevision,
    to_rev: &HistoryRevision, rows: &[DiffRow],
) {
    let col_w = (rect.width() * 0.5).max(160.0);
    let mid_x = rect.left() + col_w;
    let pad_x = DsSpace::S24.pts();
    let subheader_h = 30.0;

    // Flat column subheaders directly on canvas.
    let sub_r = Rect::from_min_size(rect.min, vec2(rect.width(), subheader_h));
    let before_lbl = format!(
        "Before · #{} · {}",
        from_rev.seq,
        format_clock_only(from_rev.timestamp_ms)
    );
    let after_lbl = format!(
        "After · #{} · {}",
        to_rev.seq,
        format_clock_only(to_rev.timestamp_ms)
    );
    let (bsh, bm) = prepare_custom(
        ui.ctx(),
        &before_lbl,
        11.5,
        16.0,
        Weight::Regular,
        ds.cs.muted_text,
        (col_w - pad_x * 2.0).max(80.0),
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        bsh,
        bm,
        sub_r.left() + pad_x,
        sub_r.center().y + bm.ascender_h * 0.5,
    );

    let (ash, am) = prepare_custom(
        ui.ctx(),
        &after_lbl,
        11.5,
        16.0,
        Weight::Strong,
        ds.cs.accent().text_low(),
        (col_w - pad_x * 2.0).max(80.0),
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        ash,
        am,
        mid_x + pad_x,
        sub_r.center().y + am.ascender_h * 0.5,
    );

    // Subtle hairline separating subheaders from split scroll body + continuous center divider.
    ui.painter().hline(
        rect.left()..=rect.right(),
        sub_r.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );
    ui.painter().vline(
        mid_x,
        rect.top()..=rect.bottom(),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let body_rect = Rect::from_min_max(pos2(rect.left(), sub_r.bottom()), rect.max);
    let scroll_id = Id::unique(("sc1_split_scroll", file_id));
    let text_w = (col_w - pad_x * 2.0 - 20.0).max(80.0);

    let _ = place_at(ui, body_rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(body_rect.width());
        ui.set_height(body_rect.height());
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fixed(body_rect.height()))
            .cross(body_rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::ChromeRuled, Edge::Open)
            .show(ui, |ui, _| {
                ui.set_width(body_rect.width());
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                ui.allocate_exact_size(vec2(body_rect.width(), 10.0), Sense::hover());

                let clip = ui.clip_rect().expand(140.0);
                let mut left_fence = false;
                let mut right_fence = false;

                for row in rows {
                    let (left_cell, right_cell) = match row {
                        DiffRow::Equal(line) => {
                            let (sl, dl) = classify_markdown_line(line, &mut left_fence);
                            let (sr, dr) = classify_markdown_line(line, &mut right_fence);
                            (
                                Some((sl, dl, None, false, false)),
                                Some((sr, dr, None, false, false)),
                            )
                        }
                        DiffRow::Delete(line) => {
                            let (sl, dl) = classify_markdown_line(line, &mut left_fence);
                            (Some((sl, dl, None, true, true)), None)
                        }
                        DiffRow::Insert(line) => {
                            let (sr, dr) = classify_markdown_line(line, &mut right_fence);
                            (None, Some((sr, dr, None, true, false)))
                        }
                        DiffRow::Replace { old_line, new_line, old_spans, new_spans } => {
                            let (sl, dl) = classify_markdown_line(old_line, &mut left_fence);
                            let (sr, dr) = classify_markdown_line(new_line, &mut right_fence);
                            (
                                Some((sl, dl, Some(old_spans.as_slice()), true, true)),
                                Some((sr, dr, Some(new_spans.as_slice()), true, false)),
                            )
                        }
                    };

                    let highlighted = left_cell.as_ref().is_some_and(|c| c.3)
                        || right_cell.as_ref().is_some_and(|c| c.3);
                    let pad_y = if highlighted { 6.0 } else { 3.5 };
                    let cursor_y = ui.cursor().top();
                    let est_lh = left_cell
                        .as_ref()
                        .map_or(0.0, |(st, disp, ..)| estimate_styled_line_height(*st, disp, text_w));
                    let est_rh = right_cell
                        .as_ref()
                        .map_or(0.0, |(st, disp, ..)| estimate_styled_line_height(*st, disp, text_w));
                    let est_h = (est_lh.max(est_rh) + pad_y * 2.0).max(22.0);
                    if cursor_y + est_h < clip.top() || cursor_y > clip.bottom() {
                        ui.allocate_exact_size(vec2(body_rect.width(), est_h), Sense::hover());
                        continue;
                    }

                    let left_galley = left_cell.as_ref().map(|(st, disp, sp, _, is_del)| {
                        layout_styled_line(
                            ui,
                            ds,
                            *st,
                            disp,
                            *sp,
                            ds.cs.danger().ui_bg_hover(),
                            *is_del,
                            text_w,
                        )
                    });
                    let right_galley = right_cell.as_ref().map(|(st, disp, sp, _, _)| {
                        layout_styled_line(
                            ui,
                            ds,
                            *st,
                            disp,
                            *sp,
                            ds.cs.success().ui_bg_hover(),
                            false,
                            text_w,
                        )
                    });

                    let lh = left_galley.as_ref().map_or(0.0, |g| g.size().y);
                    let rh = right_galley.as_ref().map_or(0.0, |g| g.size().y);
                    let row_h = (lh.max(rh) + pad_y * 2.0).max(22.0);

                    let (row_r, _) =
                        ui.allocate_exact_size(vec2(body_rect.width(), row_h), Sense::hover());

                    // Keep the flat vertical center hairline continuous through the scrolled area.
                    ui.painter().vline(
                        mid_x,
                        row_r.top()..=row_r.bottom(),
                        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                    );

                    if let (Some((_, _, _, is_hi, _)), Some(galley)) = (left_cell, left_galley) {
                        let cell_r = Rect::from_min_size(
                            pos2(row_r.left() + pad_x, row_r.top() + 1.5),
                            vec2((col_w - pad_x * 2.0).max(60.0), row_h - 3.0),
                        );
                        if is_hi {
                            ui.painter().rect_filled(
                                cell_r,
                                CornerRadius::same(4),
                                ds.cs.danger().subtle_bg(),
                            );
                            ui.painter().rect_filled(
                                Rect::from_min_size(cell_r.min, vec2(2.5, cell_r.height())),
                                CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 },
                                ds.cs.danger().solid(),
                            );
                        }
                        let x_off = if is_hi { 11.0 } else { 0.0 };
                        ui.painter().galley(
                            pos2(cell_r.left() + x_off, cell_r.top() + pad_y - 1.5),
                            galley,
                            ds.cs.neutral.text_high(),
                        );
                    }

                    if let (Some((_, _, _, is_hi, _)), Some(galley)) = (right_cell, right_galley) {
                        let cell_r = Rect::from_min_size(
                            pos2(mid_x + pad_x, row_r.top() + 1.5),
                            vec2((col_w - pad_x * 2.0).max(60.0), row_h - 3.0),
                        );
                        if is_hi {
                            ui.painter().rect_filled(
                                cell_r,
                                CornerRadius::same(4),
                                ds.cs.success().subtle_bg(),
                            );
                            ui.painter().rect_filled(
                                Rect::from_min_size(cell_r.min, vec2(2.5, cell_r.height())),
                                CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 },
                                ds.cs.success().solid(),
                            );
                        }
                        let x_off = if is_hi { 11.0 } else { 0.0 };
                        ui.painter().galley(
                            pos2(cell_r.left() + x_off, cell_r.top() + pad_y - 1.5),
                            galley,
                            ds.cs.neutral.text_high(),
                        );
                    }
                }

                ui.allocate_exact_size(vec2(body_rect.width(), 40.0), Sense::hover());
            });
    });
}

fn format_short_timestamp(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%b %-d, %-I:%M %p").to_string(),
        None => "Unknown".to_string(),
    }
}

fn format_clock_only(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%-I:%M %p").to_string(),
        None => "—".to_string(),
    }
}

fn format_date_anchor(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%b %-d").to_string(),
        None => String::new(),
    }
}

fn format_time_range(from_ms: i64, to_ms: i64) -> String {
    match (
        Local.timestamp_millis_opt(from_ms).single(),
        Local.timestamp_millis_opt(to_ms).single(),
    ) {
        (Some(a), Some(b))
            if a.year() == b.year() && a.month() == b.month() && a.day() == b.day() =>
        {
            format!("{} → {}", a.format("%b %-d, %-I:%M %p"), b.format("%-I:%M %p"))
        }
        (Some(a), Some(b)) => {
            format!("{} → {}", a.format("%b %-d, %-I:%M %p"), b.format("%b %-d, %-I:%M %p"))
        }
        _ => format_short_timestamp(to_ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_range_clamps_handles_pan_and_legacy_single_entry() {
        // Empty & single-entry legacy fallback stay safely at (0, 0).
        assert_eq!(ScrubRange::resolve(&[], None, None), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange::resolve(&[0], None, None), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange { from: 0, to: 0 }.drag_left(5, 1), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange { from: 0, to: 0 }.drag_right(5, 1), ScrubRange { from: 0, to: 0 });
        assert_eq!(ScrubRange { from: 0, to: 0 }.pan(3, 1), ScrubRange { from: 0, to: 0 });

        // Multi-revision range resolution from sequences.
        let seqs = [10, 11, 12, 13, 14, 15];
        assert_eq!(
            ScrubRange::resolve(&seqs, Some(11), Some(14)),
            ScrubRange { from: 1, to: 4 }
        );
        // `from >= to` clamps strictly to `from < to`.
        assert_eq!(
            ScrubRange::resolve(&seqs, Some(15), Some(12)),
            ScrubRange { from: 1, to: 2 }
        );
        // `to: None` selects latest with 1-step window.
        assert_eq!(ScrubRange::resolve(&seqs, None, None), ScrubRange { from: 4, to: 5 });

        // Left & right handle drags never invert or cross.
        let r = ScrubRange { from: 2, to: 4 };
        assert_eq!(r.drag_left(5, 6), ScrubRange { from: 3, to: 4 });
        assert_eq!(r.drag_left(0, 6), ScrubRange { from: 0, to: 4 });
        assert_eq!(r.drag_right(1, 6), ScrubRange { from: 2, to: 3 });
        assert_eq!(r.drag_right(99, 6), ScrubRange { from: 2, to: 5 });

        // Panning preserves span width and clamps at both ends.
        assert_eq!(r.pan(-10, 6), ScrubRange { from: 0, to: 2 });
        assert_eq!(r.pan(10, 6), ScrubRange { from: 3, to: 5 });
        assert_eq!(r.pan(1, 6), ScrubRange { from: 3, to: 5 });
    }

    #[test]
    fn tick_positions_stay_monotonic_and_within_track_bounds() {
        let ts = [1000, 1000, 1001, 50000, 50001, 100000];
        let xs = compute_tick_xs(&ts, 16.0, 500.0, 5.0);
        assert_eq!(xs.len(), ts.len());
        for w in xs.windows(2) {
            assert!(w[1] > w[0], "ticks must be strictly monotonic: {xs:?}");
        }
        assert!(*xs.first().unwrap() >= 16.0 - 0.01);
        assert!(*xs.last().unwrap() <= 500.0 + 0.01);
    }

    #[test]
    fn diff_rows_count_additions_removals_and_word_spans() {
        let old = "# Sync\nSnapshots replace the whole blob.\n";
        let new = "# Sync\nEach edit appends a signed DocEntry.\nVerify HMAC chain.\n";
        let (rows, added, removed) = compute_diff_rows(old, new);
        assert_eq!(added, 2);
        assert_eq!(removed, 1);
        assert!(matches!(rows[0], DiffRow::Equal(_)));
        assert!(matches!(rows[1], DiffRow::Replace { .. }));
        assert!(matches!(rows[2], DiffRow::Insert(_)));
    }
}
