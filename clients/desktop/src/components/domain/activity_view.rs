//! `FA2` Dominant-Folder Multi-Hue Activity View + Social Timeline.
//!
//! Rendered inside the main workspace canvas when `BrowseMode::FolderActivity` is
//! active. All `doc_history` reads and session clustering run off the UI thread,
//! keyed by `(folder_id, files_epoch)` with repaint notification on completion.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use chrono::{Duration as ChronoDuration, Local, NaiveDate, TimeZone};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Id, Layout, Pos2, Rect, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use lb::Uuid;
use lb::model::file::FileColor;
use lb::model::file_metadata::FileType;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::theme::palette_v2::{Mode, username_color};

use crate::components::ds::{
    self, DesktopDs,
    kit::color::Hue,
    kit::file_row::paint_vault_icon,
    kit::scroll::{Edge, Extent, ScrollView},
    kit::space::{Space as DsSpace, stable_centered_column_x, stable_content_center_x},
    kit::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, claim, display_file_name, place_at};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::prefs::relative_modified;

/// Idle gap threshold separating distinct human editing sessions (`15 minutes`).
pub const SESSION_IDLE_GAP_MS: i64 = 15 * 60 * 1000;
const GRID_WEEKS: usize = 16;
const GRID_DAYS: usize = GRID_WEEKS * 7;

/// Lightweight immutable snapshot of one descendant document handed to the worker thread.
#[derive(Clone, Debug)]
struct DocActivityInput {
    id: Uuid,
    name: String,
    rel_path: String,
    last_modified_ms: i64,
    last_modified_by: String,
    is_shared: bool,
    file_color: Option<FileColor>,
    governing_folder_id: Uuid,
    governing_folder_name: String,
    governing_folder_color: Option<FileColor>,
}

/// Raw edit point extracted from a v3 `Replayed` `DocEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawDocEdit {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub author: String,
    pub lines_added: usize,
    pub lines_removed: usize,
}

/// Human-readable grouped editing session (v3 `DocEntry` cluster or legacy v1/v2 fallback).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivitySession {
    pub file_id: Uuid,
    pub file_name: String,
    pub rel_path: String,
    pub author: String,
    pub from_seq: Option<u64>,
    pub to_seq: Option<u64>,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub edit_count: usize,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub governing_folder_id: Uuid,
    pub governing_folder_name: String,
    pub governing_folder_color: Option<FileColor>,
    pub file_color: Option<FileColor>,
    pub is_legacy: bool,
}

/// One cell in the 16-week × 7-day Dominant-Folder Multi-Hue Activity Grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayActivityCell {
    pub date: NaiveDate,
    pub edit_count: usize,
    pub session_count: usize,
    pub dominant_folder_id: Option<Uuid>,
    pub dominant_folder_name: Option<String>,
    pub dominant_color: Option<FileColor>,
    pub authors: Vec<String>,
}

/// Legend swatch summarizing a top active folder in the heatmap window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderLegendEntry {
    pub folder_id: Uuid,
    pub name: String,
    pub color: Option<FileColor>,
    pub total_edits: usize,
}

const TIMELINE_SEP_H: f32 = 16.0;
const TIMELINE_KICKER_H: f32 = 26.0;
const TIMELINE_ROW_H: f32 = 44.0;

#[derive(Clone, Debug)]
enum TimelineRowKind {
    Separator,
    BucketHeader(String),
    Session { idx: usize, is_today: bool },
}

#[derive(Clone, Debug)]
struct TimelineRow {
    y: f32,
    height: f32,
    kind: TimelineRowKind,
}

#[derive(Clone, Debug, Default)]
struct TimelineLayout {
    rows: Vec<TimelineRow>,
    total_height: f32,
}

impl TimelineLayout {
    fn build(
        sessions: &[ActivitySession], dates: &[Option<NaiveDate>], today: NaiveDate,
        filter_day: Option<NaiveDate>,
    ) -> Self {
        let mut rows = Vec::new();
        let mut y = 0.0f32;
        let mut current_bucket: Option<String> = None;

        for (idx, session) in sessions.iter().enumerate() {
            let date = dates.get(idx).copied().flatten();
            if let Some(day) = filter_day {
                if date != Some(day) {
                    continue;
                }
            }
            let bucket = bucket_label_from_date(date, today);
            let is_today = bucket == "TODAY";
            if current_bucket.as_deref() != Some(bucket.as_str()) {
                if current_bucket.is_some() {
                    rows.push(TimelineRow {
                        y,
                        height: TIMELINE_SEP_H,
                        kind: TimelineRowKind::Separator,
                    });
                    y += TIMELINE_SEP_H;
                }
                rows.push(TimelineRow {
                    y,
                    height: TIMELINE_KICKER_H,
                    kind: TimelineRowKind::BucketHeader(bucket.clone()),
                });
                y += TIMELINE_KICKER_H;
                current_bucket = Some(bucket);
            }
            rows.push(TimelineRow {
                y,
                height: TIMELINE_ROW_H,
                kind: TimelineRowKind::Session { idx, is_today },
            });
            y += TIMELINE_ROW_H;
            let _ = session;
        }
        Self { rows, total_height: y }
    }

    fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

#[derive(Clone, Debug, Default)]
struct ActivityDataset {
    scoped_folder_color: Option<FileColor>,
    sessions: Vec<ActivitySession>,
    session_dates: Vec<Option<NaiveDate>>,
    grid: Vec<DayActivityCell>,
    legend: Vec<FolderLegendEntry>,
    all_timeline: TimelineLayout,
    built_day: Option<NaiveDate>,
}

/// Cached asynchronous activity state stored on [`ShellApp`].
pub struct ActivityViewState {
    cached_key: Option<(Uuid, u64, u64)>,
    gen: Arc<AtomicU64>,
    loading: Arc<AtomicBool>,
    result: Arc<Mutex<Option<(u64, Arc<ActivityDataset>)>>>,
    dataset: Arc<ActivityDataset>,
    selected_day: Option<NaiveDate>,
    filtered_timeline: Option<(NaiveDate, TimelineLayout)>,
}

impl Default for ActivityViewState {
    fn default() -> Self {
        Self {
            cached_key: None,
            gen: Arc::new(AtomicU64::new(0)),
            loading: Arc::new(AtomicBool::new(false)),
            result: Arc::new(Mutex::new(None)),
            dataset: Arc::new(ActivityDataset::default()),
            selected_day: None,
            filtered_timeline: None,
        }
    }
}

impl ActivityViewState {
    /// Ensure background activity loading is scheduled for `(folder_id, files_epoch, history_epoch)`
    /// and absorb completed results with zero IO on the UI thread.
    #[allow(clippy::too_many_arguments)]
    fn sync_worker(
        &mut self, app_ready: &crate::shell::session::Ready,
        shadow_store: crate::shell::shadow_history::ShadowHistoryStore,
        remote: Option<crate::shell::dev_sidecar::SidecarHistoryRemote>, history_epoch: u64,
        local_colors: &BTreeMap<Uuid, FileColor>, local_archived: &BTreeSet<Uuid>,
        folder_id: Uuid, ctx: &egui::Context,
    ) {
        // Absorb any completed worker batch first.
        let active_gen = self.gen.load(Ordering::SeqCst);
        if let Ok(mut guard) = self.result.try_lock() {
            if let Some((done_gen, data)) = guard.take() {
                if done_gen == active_gen {
                    self.dataset = data;
                    self.filtered_timeline = None;
                }
            }
        }

        let key = (folder_id, app_ready.files_epoch, history_epoch);
        if self.cached_key == Some(key) {
            return;
        }
        let folder_changed = self.cached_key.is_none_or(|(prev_f, _, _)| prev_f != folder_id);
        self.cached_key = Some(key);
        if folder_changed {
            self.selected_day = None;
            self.filtered_timeline = None;
        }

        let next_gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.loading.store(true, Ordering::SeqCst);

        let fallback_user = app_ready.workspace.account.username.clone();
        let (scoped_folder_color, docs) = {
            let files = app_ready.workspace.files.read().unwrap();
            let scoped_color = ds::effective_file_color(&*files, local_colors, folder_id);
            let docs = collect_descendant_doc_inputs(
                &*files,
                local_colors,
                local_archived,
                folder_id,
                &fallback_user,
            );
            (scoped_color, docs)
        };

        let core = app_ready.workspace.core.clone();
        let ctx = ctx.clone();
        let gen_ref = Arc::clone(&self.gen);
        let loading_ref = Arc::clone(&self.loading);
        let result_ref = Arc::clone(&self.result);

        thread::spawn(move || {
            let query: Vec<(Uuid, bool, String)> = docs
                .iter()
                .map(|d| (d.id, d.is_shared, d.last_modified_by.clone()))
                .collect();
            let summaries_map = crate::shell::shadow_history::load_unified_summaries(
                &core,
                &shadow_store,
                remote.as_ref(),
                &query,
            );
            if gen_ref.load(Ordering::SeqCst) != next_gen {
                return;
            }

            let mut sessions = Vec::with_capacity(docs.len());
            for doc in docs {
                if gen_ref.load(Ordering::SeqCst) != next_gen {
                    return;
                }
                if let Some(summaries) = summaries_map.get(&doc.id).filter(|v| !v.is_empty()) {
                    let raw_edits: Vec<RawDocEdit> = summaries
                        .iter()
                        .map(|s| RawDocEdit {
                            seq: s.seq,
                            timestamp_ms: s.timestamp_ms,
                            author: s.author.clone(),
                            lines_added: s.lines_added,
                            lines_removed: s.lines_removed,
                        })
                        .collect();
                    let grouped = group_doc_entries_into_sessions(
                        doc.id,
                        &doc.name,
                        &doc.rel_path,
                        doc.governing_folder_id,
                        &doc.governing_folder_name,
                        doc.governing_folder_color,
                        doc.file_color,
                        &raw_edits,
                        SESSION_IDLE_GAP_MS,
                    );
                    sessions.extend(grouped);
                } else if doc.last_modified_ms > 0 {
                    sessions.push(ActivitySession {
                        file_id: doc.id,
                        file_name: doc.name,
                        rel_path: doc.rel_path,
                        author: doc.last_modified_by,
                        from_seq: None,
                        to_seq: None,
                        started_at_ms: doc.last_modified_ms,
                        ended_at_ms: doc.last_modified_ms,
                        edit_count: 1,
                        lines_added: 0,
                        lines_removed: 0,
                        governing_folder_id: doc.governing_folder_id,
                        governing_folder_name: doc.governing_folder_name,
                        governing_folder_color: doc.governing_folder_color,
                        file_color: doc.file_color,
                        is_legacy: true,
                    });
                }
            }

            sessions.sort_by(|a, b| {
                b.ended_at_ms
                    .cmp(&a.ended_at_ms)
                    .then_with(|| a.file_name.to_ascii_lowercase().cmp(&b.file_name.to_ascii_lowercase()))
            });

            let today = Local::now().date_naive();
            let session_dates: Vec<Option<NaiveDate>> = sessions
                .iter()
                .map(|s| local_date_from_ms(s.ended_at_ms))
                .collect();
            let (grid, legend) = build_dominant_folder_grid(&sessions, today, GRID_WEEKS);
            let all_timeline = TimelineLayout::build(&sessions, &session_dates, today, None);
            if gen_ref.load(Ordering::SeqCst) == next_gen {
                let dataset = Arc::new(ActivityDataset {
                    scoped_folder_color,
                    sessions,
                    session_dates,
                    grid,
                    legend,
                    all_timeline,
                    built_day: Some(today),
                });
                if let Ok(mut guard) = result_ref.lock() {
                    *guard = Some((next_gen, dataset));
                }
                loading_ref.store(false, Ordering::SeqCst);
                ctx.request_repaint();
            }
        });
    }
}

fn collect_descendant_doc_inputs(
    files: &workspace_rs::file_cache::FileCache, local_colors: &BTreeMap<Uuid, FileColor>,
    local_archived: &BTreeSet<Uuid>, folder_id: Uuid, fallback_user: &str,
) -> Vec<DocActivityInput> {
    let root_id = files.root().id;
    let pending_share_roots: HashSet<Uuid> = if folder_id == root_id {
        files.shared_roots.iter().map(|sr| sr.id).collect()
    } else {
        HashSet::new()
    };

    let is_archived = |f: &lb::model::file::File| f.is_archived || local_archived.contains(&f.id);

    let folder_name = files
        .get_by_id(folder_id)
        .map(|f| if f.is_root() { "Home".to_string() } else { f.name.clone() })
        .unwrap_or_else(|| "Home".to_string());
    let folder_eff_color = ds::effective_file_color(files, local_colors, folder_id);
    let folder_shared = crate::shell::dev_sidecar::PresenceStore::is_file_shared(files, folder_id);

    struct Frame {
        dir_id: Uuid,
        rel_path: String,
        gov_id: Uuid,
        gov_name: String,
        gov_color: Option<FileColor>,
        eff_color: Option<FileColor>,
        is_shared: bool,
        at_root_level: bool,
    }

    let mut stack = vec![Frame {
        dir_id: folder_id,
        rel_path: String::new(),
        gov_id: folder_id,
        gov_name: folder_name,
        gov_color: folder_eff_color,
        eff_color: folder_eff_color,
        is_shared: folder_shared,
        at_root_level: true,
    }];
    let mut visited = HashSet::new();
    visited.insert(folder_id);

    let mut out = Vec::new();
    while let Some(frame) = stack.pop() {
        for f in files.children(frame.dir_id) {
            if f.id == frame.dir_id
                || !visited.insert(f.id)
                || is_archived(f)
                || pending_share_roots.contains(&f.id)
            {
                continue;
            }
            let own_color = ds::own_file_color(f, local_colors);
            let eff_color = own_color.or(frame.eff_color);
            let is_shared = frame.is_shared || !f.shares.is_empty();

            if f.is_folder() {
                let child_rel = if frame.rel_path.is_empty() {
                    f.name.clone()
                } else {
                    format!("{} / {}", frame.rel_path, f.name)
                };
                let (gov_id, gov_name, gov_color) = if frame.at_root_level {
                    // Use only the subfolder's explicit own color (`M4`) so uncolored
                    // child folders inside a colored parent don't all collapse to the
                    // parent's inherited hue in the heatmap and legend.
                    (f.id, f.name.clone(), own_color)
                } else {
                    (frame.gov_id, frame.gov_name.clone(), frame.gov_color)
                };
                stack.push(Frame {
                    dir_id: f.id,
                    rel_path: child_rel,
                    gov_id,
                    gov_name,
                    gov_color,
                    eff_color,
                    is_shared,
                    at_root_level: false,
                });
            } else if f.file_type == FileType::Document {
                let author = if !f.last_modified_by.trim().is_empty() {
                    f.last_modified_by.clone()
                } else if !fallback_user.is_empty() {
                    fallback_user.to_string()
                } else {
                    "you".to_string()
                };
                out.push(DocActivityInput {
                    id: f.id,
                    name: f.name.clone(),
                    rel_path: frame.rel_path.clone(),
                    last_modified_ms: f.last_modified as i64,
                    last_modified_by: author,
                    is_shared,
                    file_color: eff_color,
                    governing_folder_id: frame.gov_id,
                    governing_folder_name: frame.gov_name.clone(),
                    governing_folder_color: frame.gov_color,
                });
            }
        }
    }
    out
}

/// Group consecutive document entries by `(file_id, author)` within `idle_gap_ms`
/// into discrete human-readable editing sessions.
#[allow(clippy::too_many_arguments)]
pub fn group_doc_entries_into_sessions(
    file_id: Uuid, file_name: &str, rel_path: &str, governing_folder_id: Uuid,
    governing_folder_name: &str, governing_folder_color: Option<FileColor>,
    file_color: Option<FileColor>, entries: &[RawDocEdit], idle_gap_ms: i64,
) -> Vec<ActivitySession> {
    if entries.is_empty() {
        return Vec::new();
    }

    let mut sessions: Vec<ActivitySession> = Vec::new();
    let mut prev_seq_before_current: Option<u64> = None;

    for (idx, edit) in entries.iter().enumerate() {
        let can_merge = sessions.last().is_some_and(|cur| {
            cur.author == edit.author
                && edit.timestamp_ms.saturating_sub(cur.ended_at_ms) <= idle_gap_ms
                && edit.timestamp_ms >= cur.ended_at_ms.saturating_sub(idle_gap_ms)
        });

        if can_merge {
            if let Some(cur) = sessions.last_mut() {
                cur.to_seq = Some(edit.seq);
                cur.ended_at_ms = cur.ended_at_ms.max(edit.timestamp_ms);
                cur.started_at_ms = cur.started_at_ms.min(edit.timestamp_ms);
                cur.edit_count += 1;
                cur.lines_added += edit.lines_added;
                cur.lines_removed += edit.lines_removed;
            }
        } else {
            let from_seq = if idx > 0 {
                prev_seq_before_current
            } else {
                Some(edit.seq)
            };
            sessions.push(ActivitySession {
                file_id,
                file_name: file_name.to_string(),
                rel_path: rel_path.to_string(),
                author: edit.author.clone(),
                from_seq,
                to_seq: Some(edit.seq),
                started_at_ms: edit.timestamp_ms,
                ended_at_ms: edit.timestamp_ms,
                edit_count: 1,
                lines_added: edit.lines_added,
                lines_removed: edit.lines_removed,
                governing_folder_id,
                governing_folder_name: governing_folder_name.to_string(),
                governing_folder_color,
                file_color,
                is_legacy: false,
            });
        }
        prev_seq_before_current = Some(edit.seq);
    }

    sessions
}

/// Compute the `weeks × 7`-day Dominant-Folder Multi-Hue Activity Grid ending on `today`,
/// plus a quiet legend of the top active folders in the window.
pub fn build_dominant_folder_grid(
    sessions: &[ActivitySession], today: NaiveDate, weeks: usize,
) -> (Vec<DayActivityCell>, Vec<FolderLegendEntry>) {
    let total_days = weeks * 7;
    // Align the rightmost column to end on Saturday (or today's week end) while including `today`.
    let start_date = today - ChronoDuration::days((total_days as i64) - 1);

    struct DayAccum {
        edit_count: usize,
        session_count: usize,
        /// folder_id -> (edit_count, latest_ts, name, color)
        by_folder: HashMap<Uuid, (usize, i64, String, Option<FileColor>)>,
        authors: Vec<String>,
    }

    let mut per_day: HashMap<NaiveDate, DayAccum> = HashMap::new();
    let mut folder_totals: HashMap<Uuid, (usize, String, Option<FileColor>)> = HashMap::new();

    for s in sessions {
        let Some(date) = local_date_from_ms(s.ended_at_ms) else {
            continue;
        };
        if date < start_date || date > today {
            continue;
        }
        let weight = s.edit_count.max(1);
        let acc = per_day.entry(date).or_insert_with(|| DayAccum {
            edit_count: 0,
            session_count: 0,
            by_folder: HashMap::new(),
            authors: Vec::new(),
        });
        acc.edit_count += weight;
        acc.session_count += 1;
        let f_entry = acc
            .by_folder
            .entry(s.governing_folder_id)
            .or_insert_with(|| (0, s.ended_at_ms, s.governing_folder_name.clone(), s.governing_folder_color));
        f_entry.0 += weight;
        f_entry.1 = f_entry.1.max(s.ended_at_ms);
        if !acc.authors.iter().any(|a| a == &s.author) {
            acc.authors.push(s.author.clone());
        }

        let tot = folder_totals
            .entry(s.governing_folder_id)
            .or_insert_with(|| (0, s.governing_folder_name.clone(), s.governing_folder_color));
        tot.0 += weight;
    }

    let mut grid = Vec::with_capacity(total_days);
    for offset in 0..total_days {
        let date = start_date + ChronoDuration::days(offset as i64);
        if let Some(acc) = per_day.remove(&date) {
            let dominant = acc
                .by_folder
                .into_iter()
                .max_by(|(_, a), (_, b)| {
                    a.0.cmp(&b.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| b.2.cmp(&a.2))
                });
            let (dom_id, dom_name, dom_color) = match dominant {
                Some((fid, (_, _, name, col))) => (Some(fid), Some(name), col),
                None => (None, None, None),
            };
            grid.push(DayActivityCell {
                date,
                edit_count: acc.edit_count,
                session_count: acc.session_count,
                dominant_folder_id: dom_id,
                dominant_folder_name: dom_name,
                dominant_color: dom_color,
                authors: acc.authors,
            });
        } else {
            grid.push(DayActivityCell {
                date,
                edit_count: 0,
                session_count: 0,
                dominant_folder_id: None,
                dominant_folder_name: None,
                dominant_color: None,
                authors: Vec::new(),
            });
        }
    }

    let mut legend: Vec<FolderLegendEntry> = folder_totals
        .into_iter()
        .map(|(folder_id, (total_edits, name, color))| FolderLegendEntry {
            folder_id,
            name,
            color,
            total_edits,
        })
        .collect();
    legend.sort_by(|a, b| {
        b.total_edits
            .cmp(&a.total_edits)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    (grid, legend)
}

fn local_date_from_ms(ms: i64) -> Option<NaiveDate> {
    Local.timestamp_millis_opt(ms).single().map(|dt| dt.date_naive())
}

/// Paint a single collaborator `O1` ring avatar using the canonical
/// `workspace_rs::theme::palette_v2::username_color` palette.
pub fn paint_username_ring_avatar(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, username: &str, ground: Color32,
) {
    let hue = Hue::from_palette(username_color(username));
    let scale = ds.cs.scale(hue);
    ui.painter().circle_filled(center, radius + 1.5, ground);
    ui.painter().circle_filled(center, radius, scale.ui_bg_hover());
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.5, scale.solid()));

    let initial: String = username
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let font_sz = (radius * 1.1).max(8.5);
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &initial,
        font_sz,
        font_sz * 1.2,
        Weight::Strong,
        scale.text_high(),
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

/// Paint the `FA2` Dominant-Folder Multi-Hue Activity View inside `rect`.
#[allow(clippy::too_many_arguments)]
pub fn show(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    folder_id: Uuid, root_id: Uuid, folder_title: &str, queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());

    let editor_max_w = app
        .session
        .ready()
        .map(|r| r.workspace.cfg.get_column_width())
        .unwrap_or(900.0);

    let shadow_store = app.shadow_history_store();
    let remote = app.sidecar_history_remote();
    let history_epoch = app.history_epoch;
    if let Some(ready) = app.session.ready() {
        let local_colors = &app.settings.local_file_colors;
        let local_archived = &app.settings.local_archived;
        app.activity_view.sync_worker(
            ready,
            shadow_store,
            remote,
            history_epoch,
            local_colors,
            local_archived,
            folder_id,
            ui.ctx(),
        );
    } else {
        claim(ui, rect);
        return;
    }

    let is_loading = app.activity_view.loading.load(Ordering::SeqCst);
    let dataset = Arc::clone(&app.activity_view.dataset);
    let mut selected_day = app.activity_view.selected_day;
    let is_root = folder_id == root_id;

    let anchor_cx = stable_content_center_x(ui.ctx());
    let min_pad = DsSpace::S24.pts();
    let max_col = editor_max_w.max(320.0);
    let inner_w = (rect.width() - min_pad * 2.0).min(max_col).max(160.0);
    let eff_pad = min_pad.min(((rect.width() - inner_w) * 0.5).max(0.0));
    let col_left = stable_centered_column_x(anchor_cx, rect, inner_w, eff_pad);
    let left_pad = (col_left - rect.left()).max(0.0);

    let scroll_id = Id::unique(("fa2_activity_scroll", folder_id));
    let mut hovered_day: Option<NaiveDate> = None;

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

                // ── Top editorial header ──
                let header_h = 68.0;
                let (h_rect, _) = ui.allocate_exact_size(vec2(rect.width(), header_h), Sense::hover());
                let row_l = h_rect.left() + left_pad;
                let row_r = row_l + inner_w;
                let cy = h_rect.top() + 36.0;

                let mut tx = row_l;
                if is_root {
                    ds::paint_lockbook_mark(ui, global_ds, pos2(tx + 11.0, cy), 22.0, false);
                } else {
                    paint_vault_icon(
                        ui,
                        pos2(tx + 11.0, cy),
                        22.0,
                        ds::kit::file_icons::FileIcon::Folder,
                        ds.el(),
                        &ds.cs,
                        false,
                        None,
                    );
                }
                tx += 30.0;

                let (t_sh, t_m) = prepare_custom(
                    ui.ctx(),
                    folder_title,
                    24.0,
                    30.0,
                    Weight::Strong,
                    ds.cs.neutral.text_high(),
                    (row_r - tx - 140.0).max(80.0),
                    1,
                    false,
                    false,
                );
                paint_on_baseline(ui.painter(), t_sh, t_m, tx, cy + t_m.ascender_h * 0.5);

                let status_label = if is_loading && dataset.sessions.is_empty() {
                    "Loading activity…".to_string()
                } else {
                    let n = dataset.sessions.len();
                    format!("{n} {} · {GRID_WEEKS} weeks", if n == 1 { "session" } else { "sessions" })
                };
                let (s_sh, s_m) = prepare_custom(
                    ui.ctx(),
                    &status_label,
                    12.0,
                    16.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    180.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    s_sh,
                    s_m,
                    row_r - s_m.box_rect.width(),
                    cy + s_m.ascender_h * 0.5,
                );

                // ── Dominant-Folder Multi-Hue Activity Grid block ──
                paint_heatmap_section(
                    ui,
                    ds,
                    rect.width(),
                    left_pad,
                    inner_w,
                    dataset.scoped_folder_color,
                    &dataset.grid,
                    &dataset.legend,
                    &mut selected_day,
                    &mut hovered_day,
                );

                // Subtle hairline separating heatmap from session feed.
                let (div_r, _) = ui.allocate_exact_size(vec2(rect.width(), 20.0), Sense::hover());
                ui.painter().hline(
                    (div_r.left() + left_pad)..=(div_r.left() + left_pad + inner_w),
                    div_r.center().y,
                    Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                );

                // Optional active day filter chip.
                if let Some(day) = selected_day {
                    let (chip_row, _) =
                        ui.allocate_exact_size(vec2(rect.width(), 32.0), Sense::hover());
                    let label = format!("Filtered to {}  ×", day.format("%a %b %-d"));
                    let (csh, cm) = prepare_custom(
                        ui.ctx(),
                        &label,
                        11.5,
                        15.0,
                        Weight::Strong,
                        ds.cs.accent().text_high(),
                        220.0,
                        1,
                        false,
                        false,
                    );
                    let chip_w = cm.box_rect.width() + 18.0;
                    let chip_r = Rect::from_min_size(
                        pos2(chip_row.left() + left_pad, chip_row.center().y - 12.0),
                        vec2(chip_w, 24.0),
                    );
                    let resp = ui.interact(
                        chip_r,
                        ui.scope_id().with("fa2_clear_day_filter"),
                        Sense::click(),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let fill = if resp.hovered() {
                        ds.cs.accent().ui_bg_hover()
                    } else {
                        ds.cs.accent().ui_bg()
                    };
                    ui.painter().rect_filled(chip_r, CornerRadius::same(6), fill);
                    paint_on_baseline(
                        ui.painter(),
                        csh,
                        cm,
                        chip_r.left() + 9.0,
                        chip_r.center().y + cm.ascender_h * 0.5,
                    );
                    if resp.clicked() {
                        selected_day = None;
                    }
                }

                // ── Social-Timeline Activity Feed (viewport-culled O(visible rows)) ──
                let active_timeline: &TimelineLayout = if let Some(day) = selected_day {
                    if app
                        .activity_view
                        .filtered_timeline
                        .as_ref()
                        .is_none_or(|(d, _)| *d != day)
                    {
                        let today = dataset
                            .built_day
                            .unwrap_or_else(|| Local::now().date_naive());
                        let built = TimelineLayout::build(
                            &dataset.sessions,
                            &dataset.session_dates,
                            today,
                            Some(day),
                        );
                        app.activity_view.filtered_timeline = Some((day, built));
                    }
                    &app.activity_view.filtered_timeline.as_ref().unwrap().1
                } else {
                    &dataset.all_timeline
                };

                if active_timeline.is_empty() {
                    let (empty_r, _) =
                        ui.allocate_exact_size(vec2(rect.width(), 96.0), Sense::hover());
                    let msg = if is_loading {
                        "Scanning document history…"
                    } else if selected_day.is_some() {
                        "No edits recorded on this day."
                    } else {
                        "No recent document activity in this folder yet."
                    };
                    let (esh, em) = prepare_custom(
                        ui.ctx(),
                        msg,
                        13.0,
                        18.0,
                        Weight::Regular,
                        ds.cs.muted_text,
                        inner_w,
                        2,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        esh,
                        em,
                        empty_r.left() + left_pad,
                        empty_r.center().y + em.ascender_h * 0.5,
                    );
                } else {
                    paint_session_timeline(
                        ui,
                        ds,
                        rect.width(),
                        left_pad,
                        inner_w,
                        &dataset.sessions,
                        active_timeline,
                        queue,
                    );
                }

                ui.allocate_exact_size(vec2(rect.width(), 32.0), Sense::hover());
            });
    });

    if app.activity_view.selected_day != selected_day {
        app.activity_view.selected_day = selected_day;
        if selected_day.is_none() {
            app.activity_view.filtered_timeline = None;
        }
    }
    claim(ui, rect);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BucketSwatch {
    solid: Color32,
    ui_bg_hover: Color32,
    text_low: Color32,
}

impl BucketSwatch {
    fn from_scale(scale: ds::kit::color::Scale12) -> Self {
        Self {
            solid: scale.solid(),
            ui_bg_hover: scale.ui_bg_hover(),
            text_low: scale.text_low(),
        }
    }

    fn blend(base: Self, target: Self, t: f32) -> Self {
        Self {
            solid: base.solid.lerp_to_gamma(target.solid, t),
            ui_bg_hover: base.ui_bg_hover.lerp_to_gamma(target.ui_bg_hover, t),
            text_low: base.text_low.lerp_to_gamma(target.text_low, t),
        }
    }

    fn cell_fill(self, level: u8) -> Color32 {
        match level {
            1 => self.ui_bg_hover.lerp_to_gamma(self.solid, 0.28),
            2 => self.ui_bg_hover.lerp_to_gamma(self.solid, 0.56),
            3 => self.ui_bg_hover.lerp_to_gamma(self.solid, 0.80),
            _ => self.solid,
        }
    }
}

fn file_color_to_hue(color: FileColor) -> Option<Hue> {
    match color {
        FileColor::Mono => None,
        FileColor::Red => Some(Hue::Red),
        FileColor::Green => Some(Hue::Green),
        FileColor::Yellow => Some(Hue::Yellow),
        FileColor::Blue => Some(Hue::Blue),
        FileColor::Magenta => Some(Hue::Magenta),
        FileColor::Cyan => Some(Hue::Cyan),
    }
}

/// Resolve a distinct visual swatch for each folder bucket in the heatmap and
/// legend (`M4`).
///
/// - On Home (`scoped_folder_color == None`), colored folders keep their
///   explicit `FileColor` and uncolored folders stay calm neutral slate.
/// - Inside a colored scoped folder (e.g. Cyan `/Engineering`), direct edits
///   keep the scoped folder's accent, explicitly colored subfolders keep their
///   own `FileColor`, and uncolored child subfolders that only inherited the
///   parent's hue receive distinct deterministic neutral / muted chart tones so
///   sibling buckets remain genuinely distinguishable.
fn resolve_bucket_swatch_map(
    cs: &ds::kit::color::ColorSystem, scoped_folder_color: Option<FileColor>,
    legend: &[FolderLegendEntry],
) -> HashMap<Uuid, BucketSwatch> {
    let neutral = BucketSwatch::from_scale(cs.neutral);
    let mut out = HashMap::with_capacity(legend.len());

    let mut used_hues: Vec<Hue> = Vec::new();
    if let Some(h) = scoped_folder_color.and_then(file_color_to_hue) {
        used_hues.push(h);
    }
    for entry in legend {
        if let Some(c) = entry.color {
            if let Some(h) = file_color_to_hue(c) {
                if !used_hues.contains(&h) {
                    used_hues.push(h);
                }
            }
            out.insert(
                entry.folder_id,
                BucketSwatch::from_scale(cs.accent_scale(ds::accent_from_file_color(c))),
            );
        }
    }

    let fallback_hues: Vec<Hue> =
        [Hue::Blue, Hue::Green, Hue::Yellow, Hue::Magenta, Hue::Cyan, Hue::Red]
            .into_iter()
            .filter(|h| !used_hues.contains(h))
            .collect();

    let mut uncolored_idx = 0usize;
    for entry in legend {
        if entry.color.is_some() {
            continue;
        }
        let swatch = if scoped_folder_color.is_some() {
            if uncolored_idx == 0 {
                neutral
            } else if let Some(&hue) = fallback_hues.get(uncolored_idx - 1) {
                let hue_swatch = BucketSwatch::from_scale(cs.scale(hue));
                BucketSwatch::blend(neutral, hue_swatch, 0.65)
            } else {
                let step_t =
                    (((uncolored_idx - 1 - fallback_hues.len()) % 3) + 1) as f32 * 0.22;
                BucketSwatch {
                    solid: neutral.solid.lerp_to_gamma(cs.neutral.text_high(), step_t),
                    ui_bg_hover: neutral.ui_bg_hover,
                    text_low: neutral.text_low,
                }
            }
        } else {
            neutral
        };
        uncolored_idx += 1;
        out.insert(entry.folder_id, swatch);
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn paint_heatmap_section(
    ui: &mut Ui, ds: &DesktopDs, full_w: f32, left_pad: f32, inner_w: f32,
    scoped_folder_color: Option<FileColor>, grid: &[DayActivityCell], legend: &[FolderLegendEntry],
    selected_day: &mut Option<NaiveDate>, hovered_day: &mut Option<NaiveDate>,
) {
    let neutral_swatch = BucketSwatch::from_scale(ds.cs.neutral);
    let swatches = resolve_bucket_swatch_map(&ds.cs, scoped_folder_color, legend);
    let swatch_for = |folder_id: Option<Uuid>, color: Option<FileColor>| -> BucketSwatch {
        if let Some(fid) = folder_id {
            if let Some(&sw) = swatches.get(&fid) {
                return sw;
            }
        }
        color
            .map(|c| BucketSwatch::from_scale(ds.cs.accent_scale(ds::accent_from_file_color(c))))
            .unwrap_or(neutral_swatch)
    };
    // Top kicker + dominant-folder color legend row.
    let (kicker_r, _) = ui.allocate_exact_size(vec2(full_w, 24.0), Sense::hover());
    let row_l = kicker_r.left() + left_pad;
    let row_r = row_l + inner_w;
    let kcy = kicker_r.center().y;

    let (ksh, km) = prepare_custom(
        ui.ctx(),
        "ACTIVITY · DOMINANT FOLDER PER DAY",
        10.5,
        14.0,
        Weight::Strong,
        ds.cs.muted_text,
        280.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), ksh, km, row_l, kcy + km.ascender_h * 0.5);

    // Right-aligned legend dots for up to 5 top folders + quiet `+N more` overflow.
    const MAX_LEGEND_ITEMS: usize = 5;
    let legend_budget = (row_r - (row_l + km.box_rect.width() + 16.0)).max(0.0);
    if !legend.is_empty() && legend_budget > 24.0 {
        let cap = legend.len().min(MAX_LEGEND_ITEMS);
        let mut shaped_items = Vec::with_capacity(cap);
        for entry in legend.iter().take(cap) {
            let (lsh, lm) = prepare_custom(
                ui.ctx(),
                &entry.name,
                11.0,
                14.0,
                Weight::Regular,
                ds.cs.neutral.text_low(),
                120.0,
                1,
                false,
                false,
            );
            let item_w = 10.0 + lm.box_rect.width();
            shaped_items.push((entry.folder_id, entry.color, lsh, lm, item_w));
        }

        // Fit as many top folders as fit alongside `+N more` when any folders remain hidden.
        let mut shown = shaped_items.len();
        let overflow_shaped = loop {
            let hidden = legend.len().saturating_sub(shown);
            let more = if hidden > 0 {
                let more_txt = format!("+{hidden} more");
                let (msh, mm) = prepare_custom(
                    ui.ctx(),
                    &more_txt,
                    11.0,
                    14.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    80.0,
                    1,
                    false,
                    false,
                );
                let mw = mm.box_rect.width();
                Some((msh, mm, mw))
            } else {
                None
            };
            let items_w: f32 = shaped_items[..shown].iter().map(|(_, _, _, _, w)| *w).sum::<f32>()
                + 12.0 * shown.saturating_sub(1) as f32;
            let more_w = more
                .as_ref()
                .map(|(_, _, mw)| if shown > 0 { 12.0 + *mw } else { *mw })
                .unwrap_or(0.0);
            if items_w + more_w <= legend_budget || shown == 0 {
                break more;
            }
            shown -= 1;
        };

        let items_w: f32 = shaped_items[..shown].iter().map(|(_, _, _, _, w)| *w).sum::<f32>()
            + 12.0 * shown.saturating_sub(1) as f32;
        let more_w = overflow_shaped
            .as_ref()
            .map(|(_, _, mw)| if shown > 0 { 12.0 + *mw } else { *mw })
            .unwrap_or(0.0);
        let total_w = items_w + more_w;
        if total_w <= legend_budget {
            let mut lx = row_r - total_w;
            for (idx, (folder_id, color, lsh, lm, item_w)) in
                shaped_items.into_iter().take(shown).enumerate()
            {
                if idx > 0 {
                    lx += 12.0;
                }
                let dot_col = swatch_for(Some(folder_id), color).solid;
                ui.painter()
                    .circle_filled(pos2(lx + 3.5, kcy), 3.0, dot_col);
                paint_on_baseline(ui.painter(), lsh, lm, lx + 10.0, kcy + lm.ascender_h * 0.5);
                lx += item_w;
            }
            if let Some((msh, mm, _)) = overflow_shaped {
                if shown > 0 {
                    lx += 12.0;
                }
                paint_on_baseline(ui.painter(), msh, mm, lx, kcy + mm.ascender_h * 0.5);
            }
        }
    }

    // Heatmap dot matrix (16 cols × 7 rows) + contextual day summary readout.
    let cell_sz = 12.0;
    let cell_gap = 3.5;
    let grid_w = (GRID_WEEKS as f32) * cell_sz + ((GRID_WEEKS.saturating_sub(1)) as f32) * cell_gap;
    let grid_h = 7.0 * cell_sz + 6.0 * cell_gap;
    let side_summary = inner_w >= grid_w + 170.0;
    let block_h = if side_summary { grid_h + 12.0 } else { grid_h + 62.0 };

    let (block_r, _) = ui.allocate_exact_size(vec2(full_w, block_h), Sense::hover());
    let origin = pos2(block_r.left() + left_pad, block_r.top() + 6.0);

    let max_edits = grid.iter().map(|c| c.edit_count).max().unwrap_or(1).max(1);
    let empty_fill = if ds.cs.mode == Mode::Dark {
        ds.cs.neutral.ui_bg().gamma_multiply(0.55)
    } else {
        ds.cs.neutral.subtle_bg()
    };

    for (idx, cell) in grid.iter().enumerate().take(GRID_DAYS) {
        let col = idx / 7;
        let row = idx % 7;
        let cx = origin.x + (col as f32) * (cell_sz + cell_gap);
        let cy = origin.y + (row as f32) * (cell_sz + cell_gap);
        let cr = Rect::from_min_size(pos2(cx, cy), vec2(cell_sz, cell_sz));

        let resp = ui.interact(cr, ui.scope_id().with(("fa2_cell", idx)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            *hovered_day = Some(cell.date);
        }
        if resp.clicked() {
            if *selected_day == Some(cell.date) {
                *selected_day = None;
            } else {
                *selected_day = Some(cell.date);
            }
        }

        let fill = if cell.edit_count == 0 {
            empty_fill
        } else {
            let sw = swatch_for(cell.dominant_folder_id, cell.dominant_color);
            let level = intensity_step(cell.edit_count, max_edits);
            sw.cell_fill(level)
        };

        ui.painter().rect_filled(cr, CornerRadius::same(3), fill);

        let is_selected = *selected_day == Some(cell.date);
        if is_selected || resp.hovered() {
            let ring_col = if is_selected {
                ds.cs.neutral.text_high()
            } else {
                ds.cs.neutral.text_low()
            };
            ui.painter().rect_stroke(
                cr.expand(1.5),
                CornerRadius::same(4),
                Stroke::new(1.5, ring_col),
                StrokeKind::Outside,
            );
        }
    }

    // Live day readout (hovered > selected > most recent active day).
    let focus_cell = hovered_day
        .or(*selected_day)
        .and_then(|d| grid.iter().find(|c| c.date == d))
        .or_else(|| grid.iter().rev().find(|c| c.edit_count > 0));

    if let Some(cell) = focus_cell {
        let sum_pos = if side_summary {
            pos2(origin.x + grid_w + 20.0, origin.y + 4.0)
        } else {
            pos2(origin.x, origin.y + grid_h + 12.0)
        };
        let sum_w = if side_summary {
            (row_r - sum_pos.x).max(120.0)
        } else {
            inner_w
        };

        let date_str = cell.date.format("%a %b %-d").to_string();
        let (dsh, dm) = prepare_custom(
            ui.ctx(),
            &date_str,
            13.0,
            18.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            sum_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), dsh, dm, sum_pos.x, sum_pos.y + dm.ascender_h);

        let sub_text = if cell.edit_count == 0 {
            "No edits".to_string()
        } else {
            let folder = cell.dominant_folder_name.as_deref().unwrap_or("Folder");
            format!(
                "{} {} · mostly {folder}",
                cell.session_count,
                if cell.session_count == 1 { "session" } else { "sessions" }
            )
        };
        let sub_col = if cell.edit_count == 0 {
            ds.cs.muted_text
        } else {
            swatch_for(cell.dominant_folder_id, cell.dominant_color).text_low
        };
        let (ssh, sm) = prepare_custom(
            ui.ctx(),
            &sub_text,
            12.0,
            17.0,
            Weight::Regular,
            sub_col,
            sum_w,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            ssh,
            sm,
            sum_pos.x,
            sum_pos.y + 20.0 + sm.ascender_h,
        );

        if !cell.authors.is_empty() {
            let authors_str = cell.authors.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
            let (ash, am) = prepare_custom(
                ui.ctx(),
                &authors_str,
                11.5,
                16.0,
                Weight::Regular,
                ds.cs.muted_text,
                sum_w,
                1,
                false,
                false,
            );
            paint_on_baseline(
                ui.painter(),
                ash,
                am,
                sum_pos.x,
                sum_pos.y + 40.0 + am.ascender_h,
            );
        }
    }
}

fn intensity_step(edits: usize, max_edits: usize) -> u8 {
    if edits == 0 {
        return 0;
    }
    let ratio = (edits as f32) / (max_edits.max(4) as f32);
    if ratio <= 0.25 {
        1
    } else if ratio <= 0.55 {
        2
    } else if ratio <= 0.80 {
        3
    } else {
        4
    }
}

fn bucket_label_from_date(date: Option<NaiveDate>, today: NaiveDate) -> String {
    let Some(date) = date else {
        return "EARLIER".to_string();
    };
    let days_ago = today.signed_duration_since(date).num_days();
    if days_ago <= 0 {
        "TODAY".to_string()
    } else if days_ago < 7 {
        "THIS WEEK".to_string()
    } else if days_ago < 120 {
        date.format("%B %Y").to_string().to_uppercase()
    } else {
        "EARLIER".to_string()
    }
}

fn format_clock_time(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%-I:%M %p").to_string())
        .unwrap_or_else(|| relative_modified(ms))
}

fn format_session_duration(started_ms: i64, ended_ms: i64) -> Option<String> {
    let dur_s = (ended_ms - started_ms).max(0) / 1000;
    if dur_s < 60 {
        None
    } else if dur_s < 3600 {
        Some(format!("{}m", dur_s / 60))
    } else {
        Some(format!("{}h {}m", dur_s / 3600, (dur_s % 3600) / 60))
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_session_timeline(
    ui: &mut Ui, ds: &DesktopDs, full_w: f32, left_pad: f32, inner_w: f32,
    sessions: &[ActivitySession], timeline: &TimelineLayout, queue: &mut Vec<Action>,
) {
    let (area_r, _) = ui.allocate_exact_size(vec2(full_w, timeline.total_height), Sense::hover());
    let clip = ui.clip_rect().expand(80.0);
    let vis_top = clip.top() - area_r.top();
    let vis_bot = clip.bottom() - area_r.top();

    let first_idx = timeline
        .rows
        .partition_point(|r| r.y + r.height < vis_top);

    for row in &timeline.rows[first_idx..] {
        if row.y > vis_bot {
            break;
        }
        let top_y = area_r.top() + row.y;
        match &row.kind {
            TimelineRowKind::Separator => {
                let cy = top_y + row.height * 0.5;
                ui.painter().hline(
                    (area_r.left() + left_pad)..=(area_r.left() + left_pad + inner_w),
                    cy,
                    Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                );
            }
            TimelineRowKind::BucketHeader(bucket) => {
                let _ = place_at(
                    ui,
                    Rect::from_min_size(
                        pos2(area_r.left() + left_pad, top_y + 6.0),
                        vec2(inner_w, 16.0),
                    ),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        paint_role(
                            ui,
                            &ds.cs,
                            TextRole::Kicker,
                            Ink::Tertiary,
                            Some(Weight::Strong),
                            bucket,
                            inner_w,
                            1,
                        );
                    },
                );
            }
            TimelineRowKind::Session { idx: session_idx, is_today } => {
                let session = &sessions[*session_idx];
                let row_h = TIMELINE_ROW_H;
                let row_r =
                    Rect::from_min_size(pos2(area_r.left() + left_pad, top_y), vec2(inner_w, row_h));
                let resp = ui.interact(
                    row_r,
                    ui.scope_id().with((
                        "fa2_session_row",
                        *session_idx,
                        session.file_id,
                        session.ended_at_ms,
                    )),
                    Sense::click(),
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }

                let ground = if resp.hovered() {
                    let rad = ds.el().corner.control_radius(row_h).min(8.0).round() as u8;
                    let fill = ds.cs.neutral.ui_bg_hover();
                    ui.painter()
                        .rect_filled(row_r.expand2(vec2(8.0, 0.0)), CornerRadius::same(rad), fill);
                    fill
                } else {
                    ds.cs.neutral.app_bg()
                };

                let cy = row_r.center().y;
                let mut x = row_r.left() + 4.0;

                // 1) Collaborator `O1` ring avatar using canonical `username_color`.
                paint_username_ring_avatar(ui, ds, pos2(x + 10.0, cy), 10.0, &session.author, ground);
                x += 28.0;

                // 2) File icon painted in its effective file color.
                let file_ds = ds.with_file_color(session.file_color);
                let file_icon = ds::file_icon_for(&session.file_name, false, false);
                paint_vault_icon(
                    ui,
                    pos2(x + 8.0, cy),
                    15.0,
                    file_icon,
                    ds.el(),
                    &file_ds.cs,
                    false,
                    None,
                );
                x += 24.0;

                // Right-aligned timestamp first so we know exact remaining width for the summary.
                // Inside TODAY, show clock time (`2:14 PM`) instead of redundant `"Today"`.
                let ts_label = if *is_today {
                    format_clock_time(session.ended_at_ms)
                } else {
                    relative_modified(session.ended_at_ms)
                };
                let (tsh, tm) = prepare_custom(
                    ui.ctx(),
                    &ts_label,
                    11.5,
                    16.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    110.0,
                    1,
                    false,
                    false,
                );
                let ts_x = row_r.right() - tm.box_rect.width() - 4.0;
                paint_on_baseline(ui.painter(), tsh, tm, ts_x, cy + tm.ascender_h * 0.5);

                // Main summary line: `<author> edited <file> · <rel_path> · <duration> +N -M`
                let max_summary_right = (ts_x - 12.0).max(x + 40.0);
                let display_name = display_file_name(&session.file_name);
                let verb = if session.is_legacy { " updated " } else { " edited " };

                let paint_seg = |ui: &Ui, cur_x: &mut f32, text: &str, weight: Weight, col: Color32| {
                    let rem = (max_summary_right - *cur_x).max(0.0);
                    if rem < 10.0 || text.is_empty() {
                        return;
                    }
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        text,
                        13.0,
                        18.0,
                        weight,
                        col,
                        rem,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(ui.painter(), sh, m, *cur_x, cy + m.ascender_h * 0.5);
                    *cur_x += m.box_rect.width();
                };

                paint_seg(ui, &mut x, &session.author, Weight::Strong, ds.cs.neutral.text_high());
                paint_seg(ui, &mut x, verb, Weight::Regular, ds.cs.neutral.text_low());
                paint_seg(ui, &mut x, display_name, Weight::Strong, ds.cs.neutral.text_high());

                if !session.rel_path.is_empty() {
                    let crumb = format!(" · {}", session.rel_path);
                    paint_seg(ui, &mut x, &crumb, Weight::Regular, ds.cs.muted_text);
                }
                if let Some(dur) = format_session_duration(session.started_at_ms, session.ended_at_ms)
                {
                    let dur_s = format!(" · {dur}");
                    paint_seg(ui, &mut x, &dur_s, Weight::Regular, ds.cs.muted_text);
                }
                if session.lines_added > 0 {
                    let add_s = format!("  +{}", session.lines_added);
                    paint_seg(ui, &mut x, &add_s, Weight::Strong, ds.cs.success().text_low());
                }
                if session.lines_removed > 0 {
                    let del_s = format!(" -{}", session.lines_removed);
                    paint_seg(ui, &mut x, &del_s, Weight::Strong, ds.cs.danger().text_low());
                }

                if resp.clicked() {
                    queue.push(A::OpenFileHistory {
                        id: session.file_id,
                        from: session.from_seq,
                        to: session.to_seq,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_consecutive_edits_within_15_min_idle_gap() {
        let fid = Uuid::from_u128(10);
        let folder = Uuid::from_u128(20);
        let base = 1_700_000_000_000i64;
        let min = 60 * 1000i64;
        let edits = vec![
            RawDocEdit { seq: 1, timestamp_ms: base, author: "parth".into(), lines_added: 5, lines_removed: 0 },
            RawDocEdit { seq: 2, timestamp_ms: base + 4 * min, author: "parth".into(), lines_added: 10, lines_removed: 2 },
            RawDocEdit { seq: 3, timestamp_ms: base + 14 * min, author: "parth".into(), lines_added: 3, lines_removed: 1 },
            // > 15-min idle gap splits into a new session
            RawDocEdit { seq: 4, timestamp_ms: base + 40 * min, author: "parth".into(), lines_added: 2, lines_removed: 0 },
            // Different author within 15 min splits into its own session
            RawDocEdit { seq: 5, timestamp_ms: base + 42 * min, author: "travis".into(), lines_added: 7, lines_removed: 4 },
        ];

        let sessions = group_doc_entries_into_sessions(
            fid,
            "architecture.md",
            "Engineering",
            folder,
            "Engineering",
            Some(FileColor::Cyan),
            Some(FileColor::Cyan),
            &edits,
            SESSION_IDLE_GAP_MS,
        );

        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions[0].author, "parth");
        assert_eq!(sessions[0].from_seq, Some(1));
        assert_eq!(sessions[0].to_seq, Some(3));
        assert_eq!(sessions[0].edit_count, 3);
        assert_eq!(sessions[0].lines_added, 18);
        assert_eq!(sessions[0].lines_removed, 3);

        assert_eq!(sessions[1].author, "parth");
        assert_eq!(sessions[1].from_seq, Some(3));
        assert_eq!(sessions[1].to_seq, Some(4));
        assert_eq!(sessions[1].edit_count, 1);

        assert_eq!(sessions[2].author, "travis");
        assert_eq!(sessions[2].from_seq, Some(4));
        assert_eq!(sessions[2].to_seq, Some(5));
        assert_eq!(sessions[2].lines_added, 7);
        assert_eq!(sessions[2].lines_removed, 4);
    }

    #[test]
    fn dominant_folder_color_per_day_picks_highest_activity_subfolder() {
        let eng = Uuid::from_u128(1);
        let secrets = Uuid::from_u128(2);
        let plain = Uuid::from_u128(3);
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let today_noon_ms = Local
            .from_local_datetime(&today.and_hms_opt(12, 0, 0).unwrap())
            .single()
            .unwrap()
            .timestamp_millis();
        let yday_noon_ms = Local
            .from_local_datetime(
                &(today - ChronoDuration::days(1))
                    .and_hms_opt(12, 0, 0)
                    .unwrap(),
            )
            .single()
            .unwrap()
            .timestamp_millis();

        let mk = |gov_id, gov_name: &str, col, edits, ts| ActivitySession {
            file_id: Uuid::from_u128(99),
            file_name: "doc.md".into(),
            rel_path: gov_name.into(),
            author: "parth".into(),
            from_seq: Some(1),
            to_seq: Some(2),
            started_at_ms: ts,
            ended_at_ms: ts,
            edit_count: edits,
            lines_added: edits,
            lines_removed: 0,
            governing_folder_id: gov_id,
            governing_folder_name: gov_name.into(),
            governing_folder_color: col,
            file_color: col,
            is_legacy: false,
        };

        let sessions = vec![
            mk(eng, "Engineering", Some(FileColor::Cyan), 3, today_noon_ms),
            mk(secrets, "Secrets", Some(FileColor::Red), 9, today_noon_ms),
            mk(plain, "Inbox", None, 4, yday_noon_ms),
        ];

        let (grid, legend) = build_dominant_folder_grid(&sessions, today, 12);
        assert_eq!(grid.len(), 12 * 7);

        let today_cell = grid.iter().find(|c| c.date == today).unwrap();
        assert_eq!(today_cell.edit_count, 12);
        assert_eq!(today_cell.session_count, 2);
        assert_eq!(today_cell.dominant_folder_id, Some(secrets));
        assert_eq!(today_cell.dominant_color, Some(FileColor::Red));

        let yday_cell = grid
            .iter()
            .find(|c| c.date == today - ChronoDuration::days(1))
            .unwrap();
        assert_eq!(yday_cell.dominant_folder_id, Some(plain));
        assert_eq!(yday_cell.dominant_color, None, "uncolored folder falls back to global accent");

        assert_eq!(legend[0].name, "Secrets");
        assert_eq!(legend[0].total_edits, 9);
    }

    #[test]
    fn timeline_layout_tracks_monotonic_bounds_and_day_filter() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let yday = today - ChronoDuration::days(1);
        let mk_ts = |d: NaiveDate, h: u32| {
            Local
                .from_local_datetime(&d.and_hms_opt(h, 0, 0).unwrap())
                .single()
                .unwrap()
                .timestamp_millis()
        };
        let mk = |ts| ActivitySession {
            file_id: Uuid::from_u128(1),
            file_name: "doc.md".into(),
            rel_path: "Sub".into(),
            author: "travis".into(),
            from_seq: Some(1),
            to_seq: Some(2),
            started_at_ms: ts,
            ended_at_ms: ts,
            edit_count: 1,
            lines_added: 1,
            lines_removed: 0,
            governing_folder_id: Uuid::from_u128(2),
            governing_folder_name: "Sub".into(),
            governing_folder_color: None,
            file_color: None,
            is_legacy: false,
        };

        let sessions = vec![mk(mk_ts(today, 14)), mk(mk_ts(today, 10)), mk(mk_ts(yday, 9))];
        let dates: Vec<Option<NaiveDate>> = vec![Some(today), Some(today), Some(yday)];

        let full = TimelineLayout::build(&sessions, &dates, today, None);
        assert_eq!(full.rows.len(), 6); // 2 day headers + 1 separator + 3 sessions
        assert!(matches!(full.rows[3].kind, TimelineRowKind::Separator));
        let mut cursor = 0.0_f32;
        for row in &full.rows {
            assert!(row.y >= cursor, "timeline rows must be strictly monotonic");
            assert!(row.height > 0.0);
            cursor = row.y + row.height;
        }
        assert!((full.total_height - cursor).abs() < 0.01);

        let filtered = TimelineLayout::build(&sessions, &dates, today, Some(yday));
        assert_eq!(filtered.rows.len(), 2); // 1 day header + 1 session
        assert!(matches!(
            filtered.rows[1].kind,
            TimelineRowKind::Session { idx: 2, is_today: false }
        ));
        assert!(matches!(
            full.rows[1].kind,
            TimelineRowKind::Session { idx: 0, is_today: true }
        ));
    }

    #[test]
    fn today_clock_time_and_legend_retains_more_than_five_folders() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let ts = Local
            .from_local_datetime(&today.and_hms_opt(14, 14, 0).unwrap())
            .single()
            .unwrap()
            .timestamp_millis();
        assert_eq!(format_clock_time(ts), "2:14 PM");

        let sessions: Vec<ActivitySession> = (0..7)
            .map(|i| ActivitySession {
                file_id: Uuid::from_u128(100 + i as u128),
                file_name: format!("doc_{i}.md"),
                rel_path: format!("Folder {i}"),
                author: "travis".into(),
                from_seq: Some(1),
                to_seq: Some(2),
                started_at_ms: ts,
                ended_at_ms: ts,
                edit_count: 10 - i,
                lines_added: 1,
                lines_removed: 0,
                governing_folder_id: Uuid::from_u128(1 + i as u128),
                governing_folder_name: format!("Folder {i}"),
                governing_folder_color: None,
                file_color: None,
                is_legacy: false,
            })
            .collect();
        let (_grid, legend) = build_dominant_folder_grid(&sessions, today, 4);
        assert_eq!(legend.len(), 7, "full legend should be preserved so UI can render +N more");
    }

    #[test]
    fn scoped_colored_folder_buckets_resolve_to_distinct_rgbs() {
        let eng = Uuid::from_u128(10);
        let infra = Uuid::from_u128(11);
        let imports = Uuid::from_u128(12);
        let secrets = Uuid::from_u128(13);

        // Inside Cyan `/Engineering`:
        // - Direct `/Engineering` edits keep Cyan
        // - Explicit Red `Secrets` keeps Red
        // - Uncolored subfolders `Infra` and `imports` have `color: None` (not inherited Cyan)
        let legend = vec![
            FolderLegendEntry {
                folder_id: eng,
                name: "Engineering".into(),
                color: Some(FileColor::Cyan),
                total_edits: 10,
            },
            FolderLegendEntry {
                folder_id: infra,
                name: "Infra".into(),
                color: None,
                total_edits: 6,
            },
            FolderLegendEntry {
                folder_id: imports,
                name: "imports".into(),
                color: None,
                total_edits: 4,
            },
            FolderLegendEntry {
                folder_id: secrets,
                name: "Secrets".into(),
                color: Some(FileColor::Red),
                total_edits: 2,
            },
        ];

        for (mode_name, mode) in [("Dark", Mode::Dark), ("Light", Mode::Light)] {
            let cs = ds::kit::color::ColorSystem::derive(ds::kit::color::ThemeSeed::mnemonic(), mode);
            let swatches = resolve_bucket_swatch_map(&cs, Some(FileColor::Cyan), &legend);

            let c_eng = swatches[&eng].solid;
            let c_infra = swatches[&infra].solid;
            let c_imports = swatches[&imports].solid;
            let c_secrets = swatches[&secrets].solid;

            assert_eq!(c_eng, cs.accent_scale(ds::accent_from_file_color(FileColor::Cyan)).solid());
            assert_eq!(
                c_secrets,
                cs.accent_scale(ds::accent_from_file_color(FileColor::Red)).solid()
            );
            assert_ne!(c_eng, c_infra, "Infra must not collapse to parent Cyan ({mode_name})");
            assert_ne!(c_eng, c_imports, "imports must not collapse to parent Cyan ({mode_name})");
            assert_ne!(c_infra, c_imports, "uncolored siblings must be distinct ({mode_name})");
            assert_ne!(c_imports, c_secrets, "imports must not collide with explicit Red ({mode_name})");
        }
    }
}
