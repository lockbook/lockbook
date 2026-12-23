//! Unified First-Class Folder / Recents / Shared / Mixed Search (M3) Tab.
//!
//! Renders inside the main workspace whenever the active tab is a
//! `Destination::Search(SearchState)`:
//! - Empty query (`BrowseMode::Folder`): quiet folder title, single `+ New ▾`,
//!   prominent search bar, `A–Z | Recent`, `List | Grid`, compact subfolder
//!   chips above files, live `Presentation::Card` tab-preview grid cards, and
//!   an optional inline `README.md` preview.
//! - Empty query (`BrowseMode::Recents`): time-bucketed (`Today`, `Yesterday`,
//!   `Previous 7 Days`, `Earlier`) cross-vault timeline with clickable parent
//!   folder crumbs.
//! - Empty query (`BrowseMode::Shared`): Lockbook-faithful `With me | By me`
//!   hub (open unfiled shares immediately, quiet unseen dot, optional
//!   `Add to Files…`, filed shares stay visible with `in <Folder>` crumb,
//!   `View only` badge, `Recent | By person` grouping).
//! - Non-empty query (Mixed Search M3): compact header on type, matching folder
//!   chips at top, deduplicated ranked file feed with 1 highlighted snippet +
//!   `+N more` inline expand, `Titles only` filter, scoped-miss widen, and zero
//!   split preview until `↓` reveals the live document preview scrolled to the
//!   matched occurrence.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{Datelike, Local, TimeZone};
use egui::{
    Align, Color32, CornerRadius, Id, Key, Layout, Mesh, Modifiers, Rect, Sense, Shape, Stroke, Ui,
    pos2, vec2,
};
use lb::Uuid;
use lb::model::file::ShareMode;
use lb::model::meta::FileColor;
use lb::model::file_metadata::FileType;
use lb::search::{PathSearcher, SearchFilter};
use workspace_rs::file_cache::FilesExt;
use workspace_rs::search::SearchState;
use crate::shell::ws_compat::BrowseMode;

use workspace_rs::show::DocType;
use workspace_rs::workspace::ThreadBadge;
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SecondaryStyle, SurfaceGround, activated},
    kit::controls::MenuEntry,
    kit::elements::{SelectionBorder, SurfaceShadow, SurfaceStyle, paint_icon_centered},
    kit::file_icons::{FileIcon, paint_thread_badge_dot},
    kit::file_row::{paint_vault_icon, split_display_name},
    kit::input::{InputSize, TextInput},
    kit::scroll::{Edge, Extent, ScrollPort, ScrollView},
    kit::space::{Space as DsSpace, stable_centered_column_x, stable_content_center_x},
    kit::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, ThemeExt, claim, display_file_name, phosphor, place_at};
use crate::shell::{
    ShellApp,
    action::{Action, Action as A},
    archived_ancestor_in,
    commands::{
        Command, CommandId, CommandScope, Keymap, action_for_menu_id, commands_to_menu_entries,
        file_lifecycle_commands,
    },
    is_effectively_archived_in, is_explicitly_archived_in,
    ops::is_pinned_item,
    prefs::relative_modified,
};

/// Phosphor `squares-four` glyph for the List | Grid switcher.
const SQUARES_FOUR: &str = "\u{e464}";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderLayout {
    List,
    #[default]
    Grid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderSort {
    #[default]
    Alphabetical,
    Recent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SharedDirection {
    #[default]
    WithMe,
    ByMe,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SharedGroup {
    #[default]
    Recent,
    ByPerson,
}

#[derive(Clone, Debug)]
struct SnippetHit {
    range: Range<usize>,
    prefix: String,
    matched: String,
    suffix: String,
}

#[derive(Clone, Debug)]
struct ContentFileMatch {
    id: Uuid,
    filename: String,
    parent_path: String,
    snippets: Vec<SnippetHit>,
}

/// Asynchronous mixed search engine running `PathSearcher` inline and
/// `ContentSearcher` on a background worker so the UI thread never blocks.
struct MixedSearchState {
    epoch: u64,
    path_searcher: Option<PathSearcher>,
    /// Cached `ContentSearcher` reused across keystrokes until `files_epoch` changes,
    /// avoiding repeated full-vault decryption/reads on every typed character.
    content_searcher: Arc<Mutex<Option<(u64, lb::search::ContentSearcher)>>>,
    last_query: String,
    last_scope: String,
    content_gen: Arc<AtomicU64>,
    content_results: Arc<Mutex<(u64, Vec<ContentFileMatch>)>>,
    content_loading: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for MixedSearchState {
    fn default() -> Self {
        Self {
            epoch: u64::MAX,
            path_searcher: None,
            content_searcher: Arc::new(Mutex::new(None)),
            last_query: String::new(),
            last_scope: String::new(),
            content_gen: Arc::new(AtomicU64::new(0)),
            content_results: Arc::new(Mutex::new((0, Vec::new()))),
            content_loading: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

struct CachedFolderBrowse {
    key: (u64, Uuid, FolderSort),
    subfolders: Vec<FolderEntry>,
    docs: Vec<FolderEntry>,
    readme_id: Option<Uuid>,
}

struct CachedRecentsBrowse {
    key: (u64, u64, chrono::NaiveDate),
    buckets: Vec<(&'static str, Vec<FolderEntry>)>,
    extras: HashMap<Uuid, CardExtra>,
}

struct CachedSharedBrowse {
    key: (u64, SharedDirection, usize),
    folders: Vec<FolderEntry>,
    docs: Vec<FolderEntry>,
    extras: HashMap<Uuid, CardExtra>,
}

struct CachedArchiveBrowse {
    key: (u64, Option<Uuid>, String, chrono::NaiveDate),
    grouped: Vec<(String, Vec<FolderEntry>)>,
    extras: HashMap<Uuid, CardExtra>,
    flat_ids: Vec<Uuid>,
}

fn browse_state_fingerprint(app: &ShellApp, ready: &crate::shell::session::Ready) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ready.files_epoch.hash(&mut h);
    ready.pinned.len().hash(&mut h);
    for id in &ready.pinned {
        id.hash(&mut h);
    }
    app.settings.pinned_folders.len().hash(&mut h);
    for id in &app.settings.pinned_folders {
        id.hash(&mut h);
    }
    app.settings.local_file_colors.len().hash(&mut h);
    for (id, col) in &app.settings.local_file_colors {
        id.hash(&mut h);
        (*col as u8).hash(&mut h);
    }
    app.settings.local_archived.len().hash(&mut h);
    for id in &app.settings.local_archived {
        id.hash(&mut h);
    }
    app.settings.local_attachment_folders.len().hash(&mut h);
    let mut att_ids: Vec<Uuid> = app.settings.local_attachment_folders.keys().copied().collect();
    att_ids.sort_unstable();
    for id in att_ids {
        id.hash(&mut h);
    }
    h.finish()
}

/// Persistent UI state for the unified Folder / Recents / Shared / Archive / Search tab.
pub struct FolderViewState {
    pub layout: FolderLayout,
    pub archive_layout: FolderLayout,
    pub sort: FolderSort,
    pub shared_dir: SharedDirection,
    pub shared_group: SharedGroup,
    pub scope_cleared: bool,
    pub focus_search: bool,
    pub preview_active: bool,
    pub selected_idx: usize,
    pub expanded_snippets: HashSet<Uuid>,
    /// Keyboard-selected item in Folder / Recents / Shared browse mode.
    pub browse_selected: Option<Uuid>,
    /// One-shot scroll reveal when keyboard moves `browse_selected`.
    browse_reveal: Option<Uuid>,
    /// One-shot scroll reveal when keyboard moves `selected_idx` in mixed search.
    search_reveal: bool,
    pub show_archived_in_search: bool,
    pub archive_selected: HashSet<Uuid>,
    pub archive_anchor: Option<Uuid>,
    /// Local session open timestamps (`unix_ms`) blended into Recents so
    /// recently *viewed* documents surface alongside recently edited ones.
    pub opened_at_ms: HashMap<Uuid, i64>,
    opened_at_version: u64,
    folder_cache: Option<Arc<CachedFolderBrowse>>,
    recents_cache: Option<Arc<CachedRecentsBrowse>>,
    shared_cache: Option<Arc<CachedSharedBrowse>>,
    archive_cache: Option<Arc<CachedArchiveBrowse>>,
    search_engine: MixedSearchState,
}

impl Default for FolderViewState {
    fn default() -> Self {
        Self {
            layout: FolderLayout::Grid,
            archive_layout: FolderLayout::List,
            sort: FolderSort::Alphabetical,
            shared_dir: SharedDirection::WithMe,
            shared_group: SharedGroup::Recent,
            scope_cleared: false,
            focus_search: false,
            preview_active: false,
            selected_idx: 0,
            expanded_snippets: HashSet::new(),
            browse_selected: None,
            browse_reveal: None,
            search_reveal: false,
            show_archived_in_search: false,
            archive_selected: HashSet::new(),
            archive_anchor: None,
            opened_at_ms: HashMap::new(),
            opened_at_version: 0,
            folder_cache: None,
            recents_cache: None,
            shared_cache: None,
            archive_cache: None,
            search_engine: MixedSearchState::default(),
        }
    }
}

impl FolderViewState {
    pub fn record_opened(&mut self, id: Uuid) {
        let now = chrono::Utc::now().timestamp_millis();
        self.opened_at_ms.insert(id, now);
        self.opened_at_version = self.opened_at_version.wrapping_add(1);
    }

    pub fn reset_search_ui(&mut self) {
        self.preview_active = false;
        self.selected_idx = 0;
        self.scope_cleared = false;
        self.expanded_snippets.clear();
        self.browse_selected = None;
        self.browse_reveal = None;
        self.search_reveal = false;
        self.show_archived_in_search = false;
    }

    pub fn clear_archive_selection(&mut self) {
        self.archive_selected.clear();
        self.archive_anchor = None;
    }
}

/// Paint the unified Folder / Recents / Shared / Mixed Search tab inside `rect`.
#[allow(clippy::too_many_arguments)]
pub fn show(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    search_state: SearchState, queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());

    let search_browse = crate::shell::ws_compat::browse_mode_of(&search_state);
    if search_browse == BrowseMode::Shared
        && app
            .session
            .ready()
            .is_some_and(|r| r.workspace.has_unseen_shares())
    {
        queue.push(A::MarkSharesSeen);
    }

    let mut next_state = search_state.clone();
    let (next_browse, next_scope_owned) = {
        let (b, s) = crate::shell::ws_compat::decode_browse_scope(&next_state.scope_path);
        (b, s.to_string())
    };
    // Archive filters inline inside its own calm view instead of switching to active-vault M3 search.
    let searching = next_browse != BrowseMode::Archive && !next_state.query.trim().is_empty();

    let (root_id, folder_id, folder_title) = {
        let Some(ready) = app.session.ready() else {
            claim(ui, rect);
            return;
        };
        let files = ready.workspace.files.read().unwrap();
        let root_id = files.root().id;
        let folder_id = if next_scope_owned.is_empty() {
            root_id
        } else {
            files
                .by_path(&next_scope_owned)
                .map(|f| f.id)
                .unwrap_or(root_id)
        };
        let title = match next_browse {
            BrowseMode::Recents => "Recents".to_string(),
            BrowseMode::Shared => "Shared".to_string(),
            BrowseMode::Archive => {
                if next_scope_owned.is_empty() || folder_id == root_id {
                    "Archive".to_string()
                } else {
                    files
                        .get_by_id(folder_id)
                        .map(|f| f.name.clone())
                        .unwrap_or_else(|| "Archive".to_string())
                }
            }
            BrowseMode::Folder => {
                if folder_id == root_id {
                    "Home".to_string()
                } else {
                    files
                        .get_by_id(folder_id)
                        .map(|f| f.name.clone())
                        .unwrap_or_else(|| "Home".to_string())
                }
            }
        };
        (root_id, folder_id, title)
    };

    let nav_search_kbd = Keymap::with_overrides(&app.settings.keymap).label(CommandId::NavSearch);
    let anchor_cx = stable_content_center_x(ui.ctx());
    let editor_max_w = editor_column_max_w(app);
    let (_, header_inner_w) = folder_column_metrics(anchor_cx, rect, editor_max_w);
    let stacked_header = !searching && header_inner_w < 540.0;

    // ── Header + Search Bar (Single Horizon when wide; stacks cleanly when narrow; compacts on type!) ──
    let header_h = if searching {
        56.0
    } else if stacked_header {
        112.0
    } else {
        76.0
    };
    let header_rect = Rect::from_min_size(rect.min, vec2(rect.width(), header_h));
    let body_rect = Rect::from_min_max(pos2(rect.left(), header_rect.bottom()), rect.max);

    let search_edit_id = Id::unique("folder_tab_search_input");
    let query_before = next_state.query.clone();
    let mut search_submitted = false;

    let _ = place_at(ui, header_rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(header_rect.width());
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let (h_pad, inner_w) = folder_column_metrics(anchor_cx, header_rect, editor_max_w);

        if !searching {
            let row_r = Rect::from_min_size(
                pos2(header_rect.left() + h_pad, header_rect.top() + if stacked_header { 20.0 } else { 26.0 }),
                vec2(inner_w, if stacked_header { 80.0 } else { 34.0 }),
            );
            paint_single_horizon_header(
                app,
                ui,
                global_ds,
                ds,
                nav_search_kbd.as_deref(),
                row_r,
                stacked_header,
                search_edit_id,
                &mut next_state,
                folder_id,
                folder_id == root_id,
                &folder_title,
                queue,
            );
        } else {
            let row_r = Rect::from_min_size(
                pos2(header_rect.left() + h_pad, header_rect.top() + 11.0),
                vec2(inner_w, 34.0),
            );
            search_submitted = paint_search_bar_row(
                app,
                ui,
                ds,
                row_r,
                search_edit_id,
                &mut next_state,
                &folder_title,
                folder_id == root_id,
            );
            ui.painter().hline(
                header_rect.left()..=header_rect.right(),
                header_rect.bottom() - 0.5,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            );
        }
    });

    if next_state.query != query_before {
        app.folder_view.selected_idx = 0;
        app.folder_view.show_archived_in_search = false;
        if next_state.query.trim().is_empty() {
            app.folder_view.preview_active = false;
            app.folder_view.scope_cleared = false;
            if let Some(r) = app.session.ready_mut() {
                r.workspace.set_preview(None);
            }
        }
    }

    // ── Main Stage: Mixed Search (M3) when typing in active views, else Folder / Recents / Shared / Archive ──
    if searching {
        show_mixed_search_stage(
            app,
            ui,
            global_ds,
            ds,
            body_rect,
            search_edit_id.with("edit"),
            search_submitted,
            &mut next_state,
            root_id,
            folder_id,
            &folder_title,
            queue,
        );
    } else {
        // Clear any leftover split preview once query returns to empty.
        if app.folder_view.preview_active {
            app.folder_view.preview_active = false;
            if let Some(r) = app.session.ready_mut() {
                r.workspace.set_preview(None);
            }
        }
        match next_browse {
            BrowseMode::Folder => {
                show_folder_browse(
                    app,
                    ui,
                    global_ds,
                    ds,
                    body_rect,
                    search_edit_id.with("edit"),
                    folder_id,
                    root_id,
                    &mut next_state,
                    queue,
                );
            }
            BrowseMode::Recents => {
                show_recents_browse(
                    app,
                    ui,
                    global_ds,
                    ds,
                    body_rect,
                    search_edit_id.with("edit"),
                    root_id,
                    queue,
                );
            }
            BrowseMode::Shared => {
                show_shared_browse(
                    app,
                    ui,
                    global_ds,
                    ds,
                    body_rect,
                    search_edit_id.with("edit"),
                    root_id,
                    queue,
                );
            }
            BrowseMode::Archive => {
                let scoped_folder = if next_state.scope_path.is_empty() || folder_id == root_id {
                    None
                } else {
                    Some(folder_id)
                };
                show_archive_browse(
                    app,
                    ui,
                    global_ds,
                    ds,
                    body_rect,
                    root_id,
                    scoped_folder,
                    &mut next_state,
                    queue,
                );
            }
        }
    }

    // Persist any query / scope / browse changes back onto the Workspace tab & history.
    if next_state != search_state {
        if let Some(r) = app.session.ready_mut() {
            crate::shell::ws_compat::update_active_browse_state(&mut r.workspace, &next_state);
        }
    }

    claim(ui, rect);
}

fn paint_split_new_button(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, right_x: f32, cy: f32, folder_id: Uuid,
    queue: &mut Vec<Action>,
) -> f32 {
    // F1 split primary button: 1-click `✎ New note` on the left, `▾` menu cap on the right.
    let h = ButtonSize::Compact.height();
    let main_w = 104.0;
    let drop_w = 28.0;
    let total_w = main_w + drop_w;
    let full_r = Rect::from_center_size(pos2(right_x - total_w * 0.5, cy), vec2(total_w, h));
    let main_r = Rect::from_min_size(full_r.min, vec2(main_w, h));
    let drop_r = Rect::from_min_size(pos2(main_r.right(), full_r.top()), vec2(drop_w, h));
    let menu_id = Id::unique(("folder_new_menu", folder_id));
    let menu_open = ds::is_popup_open(ui.ctx(), menu_id);

    let main_resp =
        ui.interact(main_r, ui.scope_id().with(("folder_new_note", folder_id)), Sense::click());
    let drop_resp =
        ui.interact(drop_r, ui.scope_id().with(("folder_new_drop", folder_id)), Sense::click());
    if main_resp.hovered() || drop_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let rad = ds.el().corner.control_radius(h).round() as u8;
    let corners = CornerRadius::same(rad);
    ui.painter().rect_filled(full_r, corners, ds.cs.neutral.ui_bg());
    if main_resp.hovered() {
        ui.painter().rect_filled(
            main_r,
            CornerRadius { nw: rad, ne: 0, sw: rad, se: 0 },
            ds.cs.neutral.ui_bg_hover(),
        );
    }
    if drop_resp.hovered() || menu_open {
        ui.painter().rect_filled(
            drop_r,
            CornerRadius { nw: 0, ne: rad, sw: 0, se: rad },
            ds.cs.neutral.ui_bg_hover(),
        );
    }
    if ds.btn.secondary != SecondaryStyle::Plate {
        ui.painter().rect_stroke(
            full_r,
            corners,
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            egui::StrokeKind::Inside,
        );
    }
    ui.painter().vline(
        main_r.right(),
        (full_r.top() + 6.0)..=(full_r.bottom() - 6.0),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border()),
    );

    paint_icon_centered(
        ui.painter(),
        pos2(main_r.left() + 16.0, cy),
        phosphor::NOTE_PENCIL,
        15.0,
        ds.el().icon_style,
        ds.cs.neutral.text_high(),
    );
    let (lsh, lm) = prepare_custom(
        ui.ctx(),
        "New note",
        ButtonSize::Compact.font_size(),
        ButtonSize::Compact.line_height(),
        Weight::Strong,
        ds.cs.neutral.text_high(),
        main_w - 30.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), lsh, lm, main_r.left() + 28.0, cy + lm.ascender_h * 0.5);

    paint_icon_centered(
        ui.painter(),
        drop_r.center(),
        phosphor::CARET_DOWN,
        12.0,
        ds.el().icon_style,
        if drop_resp.hovered() || menu_open {
            ds.cs.neutral.text_high()
        } else {
            ds.cs.neutral.text_low()
        },
    );

    let note_kbd = Keymap::with_overrides(&app.settings.keymap).label(CommandId::AppNewNote);
    ds::show_tooltip(ui.ctx(), ds, &main_resp, "New note in this folder", note_kbd.as_deref());
    ds::show_tooltip(ui.ctx(), ds, &drop_resp, "New folder, drawing, or import", None);

    if main_resp.clicked() {
        queue.push(A::OpenCreate { folder: Some(folder_id), alongside: None, is_folder: false });
    }
    const MENU_W: f32 = 196.0;
    if drop_resp.clicked() {
        ds::toggle_popup(
            ui.ctx(),
            menu_id,
            pos2(full_r.right() - MENU_W, full_r.bottom() + 4.0),
            drop_r,
        );
    }
    if ds::is_popup_open(ui.ctx(), menu_id) {
        let is_beta = app.is_beta();
        let thread_kbd =
            Keymap::with_overrides(&app.settings.keymap).label(CommandId::AppNewThread);
        let mut entries = Vec::with_capacity(5);
        if is_beta {
            entries.push(MenuEntry::item(
                "new_thread",
                Some(phosphor::CHATS),
                true,
                "New Thread",
                thread_kbd.as_deref(),
            ));
        }
        entries.push(MenuEntry::item(
            "new_folder",
            Some(phosphor::FOLDER_PLUS),
            true,
            "New Folder",
            None,
        ));
        entries.push(MenuEntry::item(
            "new_drawing",
            Some(phosphor::PAINT_BRUSH),
            true,
            "New Drawing",
            None,
        ));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::item(
            "import",
            Some(phosphor::DOWNLOAD_SIMPLE),
            false,
            "Import…",
            None,
        ));
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, MENU_W, &entries) {
            match cmd {
                "new_thread" if is_beta => queue.push(A::CreateAt {
                    folder: Some(folder_id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Thread,
                }),
                "new_folder" => queue.push(A::CreateAt {
                    folder: Some(folder_id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Folder,
                }),
                "new_drawing" => queue.push(A::CreateAt {
                    folder: Some(folder_id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Drawing,
                }),
                "import" => queue.push(A::Import),
                _ => {}
            }
        }
    }
    full_r.left()
}

/// Single-horizon header (`L2`): `[Logo] Home` on the left; compact search +
/// quiet ghost sort/layout controls + split `New note | ▾` button on the right.
/// When `stacked` is true (narrow viewport), search drops cleanly onto row 2.
#[allow(clippy::too_many_arguments)]
fn paint_single_horizon_header(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs,
    nav_search_kbd: Option<&str>, rect: Rect, stacked: bool, host_id: Id, state: &mut SearchState,
    folder_id: Uuid, is_root: bool, title: &str, queue: &mut Vec<Action>,
) {
    let state_browse = crate::shell::ws_compat::browse_mode_of(state);
    let row1_h = 34.0;
    let cy = rect.top() + row1_h * 0.5;
    let mut tx = rect.left();
    if state_browse == BrowseMode::Folder {
        if is_root {
            ds::paint_lockbook_mark(ui, global_ds, pos2(tx + 11.0, cy), 22.0, false);
        } else {
            paint_vault_icon(
                ui,
                pos2(tx + 11.0, cy),
                22.0,
                FileIcon::Folder,
                ds.el(),
                &ds.cs,
                false,
                None,
            );
        }
        tx += 30.0;
    }

    let mut right_edge = rect.right();
    if state_browse == BrowseMode::Folder {
        right_edge = paint_split_new_button(app, ui, ds, right_edge, cy, folder_id, queue) - 8.0;
    } else if state_browse == BrowseMode::Archive && is_root {
        let all_archived_ids = app
            .session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                app.top_level_archived_ids(&files)
            })
            .unwrap_or_default();
        let has_archived = !all_archived_ids.is_empty();
        let menu_id = Id::unique("l2_archive_overflow_menu");
        let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
        let more_r = Rect::from_center_size(pos2(right_edge - 14.0, cy), vec2(28.0, 28.0));
        let (more_resp, _) = place_at(
            ui,
            more_r,
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::DOTS_THREE)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .selected(menu_open)
                    .disabled(!has_archived)
                    .id(ui.make_persistent_id("l2_archive_more_btn"))
                    .show(ui)
            },
        );
        ds::show_tooltip(
            ui.ctx(),
            ds,
            &more_resp,
            if has_archived { "Archive options" } else { "Archive is empty" },
            None,
        );
        if has_archived && activated(&more_resp) {
            ds::toggle_popup(
                ui.ctx(),
                menu_id,
                pos2(more_r.right() - 180.0, more_r.bottom() + 4.0),
                more_r,
            );
        }
        if menu_open && has_archived {
            let entries = [MenuEntry::danger(
                "empty_archive",
                Some(phosphor::TRASH),
                "Empty archive…",
                None,
            )];
            if let Some("empty_archive") = ds::show_popup_menu(ui.ctx(), ds, menu_id, 180.0, &entries) {
                queue.push(A::OpenDelete(all_archived_ids));
            }
        }
        right_edge = more_r.left() - 4.0;
    }

    // Quiet ghost layout toggle (no bordered segmented chrome)
    let active_layout = if state_browse == BrowseMode::Archive {
        app.folder_view.archive_layout
    } else {
        app.folder_view.layout
    };
    let btn_h = ButtonSize::Compact.height();
    let lay_r = Rect::from_center_size(pos2(right_edge - btn_h * 0.5, cy), vec2(btn_h, btn_h));
    let (lay_resp, _) = place_at(ui, lay_r, Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
        Button::icon_only(
            &ds.cs,
            Emphasis::Ghost,
            if active_layout == FolderLayout::Grid {
                SQUARES_FOUR
            } else {
                phosphor::LIST_BULLETS
            },
        )
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id(("l2_layout_btn", state_browse as u8)))
        .show(ui)
    });
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &lay_resp,
        if active_layout == FolderLayout::Grid {
            "Switch to list view"
        } else {
            "Switch to grid view"
        },
        None,
    );
    if activated(&lay_resp) {
        let next = if active_layout == FolderLayout::Grid {
            FolderLayout::List
        } else {
            FolderLayout::Grid
        };
        if state_browse == BrowseMode::Archive {
            app.folder_view.archive_layout = next;
        } else {
            app.folder_view.layout = next;
        }
    }
    right_edge = lay_r.left() - 4.0;

    match state_browse {
        BrowseMode::Folder => {
            let sort_lbl = match app.folder_view.sort {
                FolderSort::Alphabetical => "A–Z",
                FolderSort::Recent => "Recent",
            };
            let sort_menu_id = Id::unique("l2_sort_menu");
            let sort_open = ds::is_popup_open(ui.ctx(), sort_menu_id);
            let sort_w = 72.0;
            let sort_r = Rect::from_center_size(pos2(right_edge - sort_w * 0.5, cy), vec2(sort_w, btn_h));
            let (sort_resp, _) = place_at(ui, sort_r, Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                Button::ghost(&ds.cs, sort_lbl)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .trailing_icon(phosphor::CARET_DOWN)
                    .selected(sort_open)
                    .id(ui.make_persistent_id("l2_sort_btn"))
                    .show(ui)
            });
            if activated(&sort_resp) {
                ds::toggle_popup(ui.ctx(), sort_menu_id, pos2(sort_r.left(), sort_r.bottom() + 4.0), sort_r);
            }
            if sort_open {
                let entries = vec![
                    MenuEntry::item(
                        "az",
                        (app.folder_view.sort == FolderSort::Alphabetical).then_some(phosphor::CHECK),
                        true,
                        "Alphabetical (A–Z)",
                        None,
                    ),
                    MenuEntry::item(
                        "recent",
                        (app.folder_view.sort == FolderSort::Recent).then_some(phosphor::CHECK),
                        true,
                        "Recently modified",
                        None,
                    ),
                ];
                if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, sort_menu_id, 176.0, &entries) {
                    app.folder_view.sort = match cmd {
                        "recent" => FolderSort::Recent,
                        _ => FolderSort::Alphabetical,
                    };
                }
            }
            right_edge = sort_r.left() - 8.0;
        }
        BrowseMode::Shared => {
            if app.folder_view.shared_dir == SharedDirection::WithMe {
                let grp_lbl = match app.folder_view.shared_group {
                    SharedGroup::Recent => "Recent",
                    SharedGroup::ByPerson => "By person",
                };
                let grp_menu_id = Id::unique("l2_shared_grp_menu");
                let grp_open = ds::is_popup_open(ui.ctx(), grp_menu_id);
                let grp_w = 94.0;
                let grp_r = Rect::from_center_size(pos2(right_edge - grp_w * 0.5, cy), vec2(grp_w, btn_h));
                let (grp_resp, _) = place_at(ui, grp_r, Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                    Button::ghost(&ds.cs, grp_lbl)
                        .style(ds.btn)
                        .size(ButtonSize::Compact)
                        .ground(SurfaceGround::Canvas)
                        .trailing_icon(phosphor::CARET_DOWN)
                        .selected(grp_open)
                        .id(ui.make_persistent_id("l2_shared_grp_btn"))
                        .show(ui)
                });
                if activated(&grp_resp) {
                    ds::toggle_popup(ui.ctx(), grp_menu_id, pos2(grp_r.left(), grp_r.bottom() + 4.0), grp_r);
                }
                if grp_open {
                    let entries = vec![
                        MenuEntry::item(
                            "recent",
                            (app.folder_view.shared_group == SharedGroup::Recent).then_some(phosphor::CHECK),
                            true,
                            "Recent",
                            None,
                        ),
                        MenuEntry::item(
                            "person",
                            (app.folder_view.shared_group == SharedGroup::ByPerson).then_some(phosphor::CHECK),
                            true,
                            "By person",
                            None,
                        ),
                    ];
                    if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, grp_menu_id, 148.0, &entries) {
                        app.folder_view.shared_group = match cmd {
                            "person" => SharedGroup::ByPerson,
                            _ => SharedGroup::Recent,
                        };
                    }
                }
                right_edge = grp_r.left() - 4.0;
            }
            let dir_lbl = match app.folder_view.shared_dir {
                SharedDirection::WithMe => "With me",
                SharedDirection::ByMe => "By me",
            };
            let dir_menu_id = Id::unique("l2_shared_dir_menu");
            let dir_open = ds::is_popup_open(ui.ctx(), dir_menu_id);
            let dir_w = 88.0;
            let dir_r = Rect::from_center_size(pos2(right_edge - dir_w * 0.5, cy), vec2(dir_w, btn_h));
            let (dir_resp, _) = place_at(ui, dir_r, Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                Button::ghost(&ds.cs, dir_lbl)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .trailing_icon(phosphor::CARET_DOWN)
                    .selected(dir_open)
                    .id(ui.make_persistent_id("l2_shared_dir_btn"))
                    .show(ui)
            });
            if activated(&dir_resp) {
                ds::toggle_popup(ui.ctx(), dir_menu_id, pos2(dir_r.left(), dir_r.bottom() + 4.0), dir_r);
            }
            if dir_open {
                let entries = vec![
                    MenuEntry::item(
                        "with_me",
                        (app.folder_view.shared_dir == SharedDirection::WithMe).then_some(phosphor::CHECK),
                        true,
                        "Shared with me",
                        None,
                    ),
                    MenuEntry::item(
                        "by_me",
                        (app.folder_view.shared_dir == SharedDirection::ByMe).then_some(phosphor::CHECK),
                        true,
                        "Shared by me",
                        None,
                    ),
                ];
                if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, dir_menu_id, 160.0, &entries) {
                    app.folder_view.shared_dir = match cmd {
                        "by_me" => SharedDirection::ByMe,
                        _ => SharedDirection::WithMe,
                    };
                }
            }
            right_edge = dir_r.left() - 8.0;
        }
        BrowseMode::Recents | BrowseMode::Archive => {}
    }

    let title_max_w = if stacked {
        (right_edge - tx - 8.0).max(60.0)
    } else {
        (right_edge - tx - 140.0).clamp(60.0, 220.0)
    };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        title,
        24.0,
        30.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        title_max_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, tx, cy + m.ascender_h * 0.5);

    let (search_r, search_w) = if stacked {
        let w = rect.width().max(120.0);
        let r = Rect::from_min_size(pos2(rect.left(), rect.top() + row1_h + 12.0), vec2(w, 30.0));
        (r, w)
    } else {
        let avail = (right_edge - (tx + m.box_rect.width() + 20.0)).max(96.0);
        let w = avail.min(220.0);
        let r = Rect::from_center_size(pos2(right_edge - w * 0.5, cy), vec2(w, 30.0));
        (r, w)
    };
    let hint = match state_browse {
        BrowseMode::Recents => "Search recent…".to_string(),
        BrowseMode::Shared => "Search shared…".to_string(),
        BrowseMode::Archive => "Search archive…".to_string(),
        BrowseMode::Folder => format!("Search {title}…"),
    };
    let req_focus = std::mem::take(&mut app.folder_view.focus_search);
    let _ = place_at(ui, search_r, Layout::left_to_right(Align::Center), |ui| {
        let mut inp = TextInput::new(&ds.cs, ds.el(), ds.input, &mut state.query)
            .id(host_id)
            .size(InputSize::Compact)
            .ground(SurfaceGround::Canvas)
            .leading(phosphor::SEARCH)
            .clearable(true)
            .hint(&hint)
            .request_focus(req_focus);
        if state_browse != BrowseMode::Archive {
            if let Some(kbd) = nav_search_kbd {
                inp = inp.trailing_meta(kbd);
            }
        }
        let out = inp.show(ui, search_w);
        if out.cleared {
            app.folder_view.reset_search_ui();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_search_bar_row(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, host_id: Id,
    state: &mut SearchState, folder_title: &str, is_root: bool,
) -> bool {
    let state_browse = crate::shell::ws_compat::browse_mode_of(state);
    let show_scope_chip =
        state_browse == BrowseMode::Folder && !is_root && !app.folder_view.scope_cleared;
    let scope_chip_lbl = format!("in {folder_title}");
    let hint = if show_scope_chip {
        "Search files & content…".to_string()
    } else {
        match state_browse {
            BrowseMode::Recents => "Search recent files…".to_string(),
            BrowseMode::Shared => "Search shared files…".to_string(),
            BrowseMode::Archive => "Search archive…".to_string(),
            BrowseMode::Folder => "Search Lockbook…".to_string(),
        }
    };

    let req_focus = std::mem::take(&mut app.folder_view.focus_search);
    let input_w = rect.width().max(120.0);
    let mut submitted = false;

    let _ = place_at(ui, rect, Layout::left_to_right(Align::Center), |ui| {
        let mut inp = TextInput::new(&ds.cs, ds.el(), ds.input, &mut state.query)
            .id(host_id)
            .size(InputSize::Default)
            .ground(SurfaceGround::Canvas)
            .leading(phosphor::SEARCH)
            .clearable(true)
            .hint(&hint)
            .request_focus(req_focus);
        if show_scope_chip {
            inp = inp.leading_chip(&scope_chip_lbl);
        }
        let out = inp.show(ui, input_w);
        if out.submitted {
            submitted = true;
        }
        if out.chip_dismissed {
            app.folder_view.scope_cleared = true;
            app.folder_view.selected_idx = 0;
        }
        if out.cleared {
            app.folder_view.reset_search_ui();
        }
    });
    submitted
}

// ---------------------------------------------------------------------------
// BrowseMode::Folder — Subfolder Chips + Optional README + Live Card Grid / List
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FolderEntry {
    id: Uuid,
    name: String,
    is_folder: bool,
    last_modified: i64,
    pinned: bool,
    shared: bool,
    child_count: usize,
    effective_color: Option<FileColor>,
    explicit_color: Option<FileColor>,
    inherited_from: Option<String>,
}

fn folder_chip_cols(max_w: f32) -> usize {
    if max_w >= 540.0 { 3 } else if max_w >= 320.0 { 2 } else { 1 }
}

fn card_grid_cols(max_w: f32) -> usize {
    if max_w >= 420.0 { 2 } else { 1 }
}

fn push_chunked_rows(rows: &mut Vec<Vec<(Uuid, bool)>>, items: &[FolderEntry], cols: usize) {
    let cols = cols.max(1);
    for chunk in items.chunks(cols) {
        rows.push(chunk.iter().map(|e| (e.id, e.is_folder)).collect());
    }
}

/// Keyboard navigation for Folder / Recents / Shared browse views (`L2`):
/// - While the empty search input is focused: `Esc` blurs it; `↓` blurs it and selects the first item.
/// - Otherwise (when no modal/palette/popup/sidebar owns focus): `↑`/`↓`/`←`/`→` move across the
///   2D chip/card grid or 1D list, `Enter`/`⌘Enter` opens the selected item, and `Esc` clears selection.
fn process_browse_keys(
    app: &mut ShellApp, ui: &mut Ui, search_edit_id: Id, rows: &[Vec<(Uuid, bool)>],
    queue: &mut Vec<Action>,
) {
    if app.modal.is_some()
        || app.command_palette.open
        || app.sidebar_focused
        || app.inline_rename.is_some()
        || ds::is_any_popup_open(ui.ctx())
    {
        return;
    }

    let search_focused = ui.memory(|m| m.has_focus(search_edit_id));
    if search_focused {
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            ui.memory_mut(|m| m.surrender_focus(search_edit_id));
            return;
        }
        if !rows.is_empty() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            ui.memory_mut(|m| m.surrender_focus(search_edit_id));
            if let Some(&(first_id, _)) = rows.first().and_then(|r| r.first()) {
                app.folder_view.browse_selected = Some(first_id);
                app.folder_view.browse_reveal = Some(first_id);
            }
        }
        return;
    }

    // Ignore when another text input owns focus.
    if ui.memory(|m| m.focused().is_some()) {
        return;
    }

    let flat: Vec<(Uuid, bool)> = rows.iter().flat_map(|r| r.iter().copied()).collect();
    if let Some(sel) = app.folder_view.browse_selected {
        if !flat.iter().any(|(id, _)| *id == sel) {
            app.folder_view.browse_selected = None;
        }
    }

    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.folder_view.browse_selected = None;
        app.folder_view.browse_reveal = None;
        return;
    }
    if flat.is_empty() {
        return;
    }

    let down = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
    let up = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
    let right = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight));
    let left = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
    let cmd_enter = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    let enter = !cmd_enter && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));

    if down || up || right || left {
        let cur = app.folder_view.browse_selected;
        let next_id = if let Some(sel) = cur {
            if right || left {
                let idx = flat.iter().position(|(id, _)| *id == sel).unwrap_or(0);
                let next_idx = if right {
                    (idx + 1).min(flat.len() - 1)
                } else {
                    idx.saturating_sub(1)
                };
                flat[next_idx].0
            } else {
                let mut pos = (0usize, 0usize);
                'find: for (ri, row) in rows.iter().enumerate() {
                    for (ci, (id, _)) in row.iter().enumerate() {
                        if *id == sel {
                            pos = (ri, ci);
                            break 'find;
                        }
                    }
                }
                let next_ri = if down {
                    (pos.0 + 1).min(rows.len() - 1)
                } else {
                    pos.0.saturating_sub(1)
                };
                let target_row = &rows[next_ri];
                let next_ci = pos.1.min(target_row.len() - 1);
                target_row[next_ci].0
            }
        } else if up || left {
            flat.last().unwrap().0
        } else {
            flat[0].0
        };
        app.folder_view.browse_selected = Some(next_id);
        app.folder_view.browse_reveal = Some(next_id);
        return;
    }

    if enter || cmd_enter {
        if let Some(sel) = app.folder_view.browse_selected {
            if let Some(&(_, is_folder)) = flat.iter().find(|(id, _)| *id == sel) {
                if is_folder {
                    queue.push(if cmd_enter { A::OpenFolderNewTab(sel) } else { A::OpenFolder(sel) });
                } else {
                    queue.push(if cmd_enter { A::OpenFileNewTab(sel) } else { A::OpenFile(sel) });
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_folder_browse(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    search_edit_id: Id, folder_id: Uuid, root_id: Uuid, _state: &mut SearchState,
    queue: &mut Vec<Action>,
) {
    let sort = app.folder_view.sort;
    let cached = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let key = (browse_state_fingerprint(app, ready), folder_id, sort);
        if let Some(hit) = app.folder_view.folder_cache.as_ref().filter(|c| c.key == key) {
            Arc::clone(hit)
        } else {
            let files = ready.workspace.files.read().unwrap();
            let local = &app.settings.local_file_colors;
            let local_hidden = crate::shell::ws_compat::local_hidden_set(
                &files,
                &app.settings.local_attachment_folders,
            );
            let mut subs = Vec::new();
            let mut docs = Vec::new();
            let mut readme = None;
            for f in files.children(folder_id) {
                if files.is_hidden(f.id)
                    || local_hidden.contains(&f.id)
                    || app.is_effectively_archived(&*files, f.id)
                {
                    continue;
                }
                let pinned = is_pinned_item(app, f.id);
                let shared = !f.shares.is_empty();
                let child_count = if f.is_folder() {
                    files
                        .children(f.id)
                        .into_iter()
                        .filter(|c| {
                            !files.is_hidden(c.id)
                                && !local_hidden.contains(&c.id)
                                && !app.is_effectively_archived(&*files, c.id)
                        })
                        .count()
                } else {
                    0
                };
                let entry = FolderEntry {
                    id: f.id,
                    name: f.name.clone(),
                    is_folder: f.is_folder(),
                    last_modified: f.last_modified as i64,
                    pinned,
                    shared,
                    child_count,
                    effective_color: ds::effective_file_color(&*files, local, f.id),
                    explicit_color: ds::own_file_color(f, local),
                    inherited_from: ds::inherited_color_source_name(&*files, local, f.id),
                };
                if f.is_folder() {
                    subs.push(entry);
                } else {
                    if f.name.eq_ignore_ascii_case("README.md") {
                        readme = Some(f.id);
                    }
                    docs.push(entry);
                }
            }
            subs.sort_by_key(|a| a.name.to_ascii_lowercase());
            match sort {
                FolderSort::Alphabetical => {
                    docs.sort_by_key(|a| a.name.to_ascii_lowercase());
                }
                FolderSort::Recent => {
                    docs.sort_by_key(|d| std::cmp::Reverse(d.last_modified));
                }
            }
            let built = Arc::new(CachedFolderBrowse {
                key,
                subfolders: subs,
                docs,
                readme_id: readme,
            });
            app.folder_view.folder_cache = Some(Arc::clone(&built));
            built
        }
    };
    let subfolders = &cached.subfolders;
    let docs = &cached.docs;
    let readme_id = cached.readme_id;

    let layout = app.folder_view.layout;
    let sort = app.folder_view.sort;
    let anchor_cx = stable_content_center_x(ui.ctx());
    let (h_pad, inner_w) = folder_column_metrics(anchor_cx, rect, editor_column_max_w(app));

    let grid_docs: Vec<FolderEntry> = docs
        .iter()
        .filter(|d| Some(d.id) != readme_id)
        .cloned()
        .collect();
    let mut nav_rows: Vec<Vec<(Uuid, bool)>> = Vec::new();
    match layout {
        FolderLayout::Grid => {
            if sort == FolderSort::Alphabetical && !subfolders.is_empty() {
                push_chunked_rows(&mut nav_rows, subfolders, folder_chip_cols(inner_w));
            }
            if let Some(rid) = readme_id {
                nav_rows.push(vec![(rid, false)]);
            }
            if !docs.is_empty() {
                if !grid_docs.is_empty() {
                    push_chunked_rows(&mut nav_rows, &grid_docs, card_grid_cols(inner_w));
                }
            } else if sort == FolderSort::Recent && !subfolders.is_empty() {
                push_chunked_rows(&mut nav_rows, subfolders, folder_chip_cols(inner_w));
            }
        }
        FolderLayout::List => {
            if let Some(rid) = readme_id {
                nav_rows.push(vec![(rid, false)]);
            }
            let mut combined: Vec<FolderEntry> =
                Vec::with_capacity(subfolders.len() + docs.len());
            match sort {
                FolderSort::Alphabetical => {
                    combined.extend(subfolders.iter().cloned());
                    combined.extend(docs.iter().cloned());
                }
                FolderSort::Recent => {
                    combined.extend(docs.iter().cloned());
                    combined.extend(subfolders.iter().cloned());
                    combined.sort_by_key(|e| std::cmp::Reverse(e.last_modified));
                }
            }
            push_chunked_rows(&mut nav_rows, &combined, 1);
        }
    }
    process_browse_keys(app, ui, search_edit_id, &nav_rows, queue);

    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ScrollView::vertical(&ds.cs, ds.el(), Id::unique(("folder_browse_scroll", folder_id)))
            .extent(Extent::Fixed(rect.height()))
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::ChromeRuled, Edge::Open)
            .keyboard_nav(false)
            .show(ui, |ui, port| {
                ui.set_width(rect.width());

                ui.horizontal(|ui| {
                    ui.add_space(h_pad);
                    ui.vertical(|ui| {
                        ui.set_width(inner_w);
                        let section_gap = 22.0;
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        ui.add_space(18.0);

                        if subfolders.is_empty() && docs.is_empty() {
                            paint_empty_folder(ui, ds, inner_w, folder_id, folder_id == root_id, queue);
                            return;
                        }

                        let mut painted_any = false;

                        match layout {
                            FolderLayout::Grid => {
                                // Soft 3-column subfolder tiles above files in A–Z mode
                                if sort == FolderSort::Alphabetical && !subfolders.is_empty() {
                                    paint_folder_chips(
                                        app, ui, port, global_ds, ds, inner_w, subfolders, queue,
                                    );
                                    painted_any = true;
                                }

                                // Optional quiet inline borderless README.md editorial rail
                                if let Some(rid) = readme_id {
                                    if painted_any {
                                        ui.add_space(section_gap);
                                    }
                                    paint_inline_readme(app, ui, port, ds, inner_w, rid, queue);
                                    painted_any = true;
                                }

                                // Spacious 2-column live preview grid. Omit `readme_id` when
                                // already rendered in the inline README rail above.
                                if !docs.is_empty() {
                                    let grid_docs: Vec<FolderEntry> = docs
                                        .iter()
                                        .filter(|d| Some(d.id) != readme_id)
                                        .cloned()
                                        .collect();
                                    if !grid_docs.is_empty() {
                                        if painted_any {
                                            ui.add_space(section_gap);
                                        }
                                        paint_card_grid(
                                            app, ui, port, global_ds, ds, inner_w, &grid_docs,
                                            None, None, queue,
                                        );
                                    }
                                } else if sort == FolderSort::Recent && !subfolders.is_empty() {
                                    if painted_any {
                                        ui.add_space(section_gap);
                                    }
                                    paint_folder_chips(
                                        app, ui, port, global_ds, ds, inner_w, subfolders, queue,
                                    );
                                }
                            }
                            FolderLayout::List => {
                                // Optional quiet inline borderless README.md editorial rail
                                if let Some(rid) = readme_id {
                                    paint_inline_readme(app, ui, port, ds, inner_w, rid, queue);
                                    painted_any = true;
                                }

                                // Unified airy A3-3 two-line list: subfolders + files flow seamlessly.
                                let mut combined: Vec<FolderEntry> =
                                    Vec::with_capacity(subfolders.len() + docs.len());
                                match sort {
                                    FolderSort::Alphabetical => {
                                        combined.extend(subfolders.iter().cloned());
                                        combined.extend(docs.iter().cloned());
                                    }
                                    FolderSort::Recent => {
                                        combined.extend(docs.iter().cloned());
                                        combined.extend(subfolders.iter().cloned());
                                        combined.sort_by_key(|e| std::cmp::Reverse(e.last_modified));
                                    }
                                }
                                if !combined.is_empty() {
                                    if painted_any {
                                        ui.add_space(section_gap);
                                    }
                                    paint_file_list(
                                        app,
                                        ui,
                                        port,
                                        global_ds,
                                        ds,
                                        inner_w,
                                        &combined,
                                        None,
                                        ListStyle::Folder,
                                        None,
                                        queue,
                                    );
                                }
                            }
                        }

                        ui.add_space(28.0);
                    });
                });
            });
    });
}

fn paint_inline_readme(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, ds: &DesktopDs, width: f32,
    readme_id: Uuid, queue: &mut Vec<Action>,
) {
    // Editorial borderless README: calm 2px left rail, quiet header line, live preview, soft fade.
    let h = 104.0;
    let head_h = 20.0;
    let (card_r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let kb_selected = app.folder_view.browse_selected == Some(readme_id);
    if app.folder_view.browse_reveal == Some(readme_id) {
        port.reveal(card_r);
        app.folder_view.browse_reveal = None;
    }
    let body_bg = ds.cs.neutral.app_bg();

    let rail_col = if kb_selected { ds.cs.accent().solid() } else { ds.cs.neutral.border() };
    ui.painter().rect_filled(
        Rect::from_min_max(
            pos2(card_r.left(), card_r.top() + 2.0),
            pos2(card_r.left() + 2.0, card_r.bottom() - 2.0),
        ),
        CornerRadius::same(1),
        rail_col,
    );

    let content_x = card_r.left() + 14.0;
    let head_r = Rect::from_min_size(
        pos2(content_x, card_r.top()),
        vec2((width - 14.0).max(40.0), head_h),
    );
    let (sh, m) = prepare_custom(
        ui.ctx(),
        "README",
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.muted_text,
        120.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, head_r.left(), head_r.center().y + m.ascender_h * 0.5);

    let open_r = Rect::from_min_size(pos2(head_r.right() - 78.0, head_r.top()), vec2(78.0, head_h));
    let open_resp =
        ui.interact(open_r, ui.make_persistent_id(("readme_open", readme_id)), Sense::click());
    if open_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let (osh, om) = prepare_custom(
        ui.ctx(),
        "Open →",
        11.0,
        14.0,
        Weight::Strong,
        if open_resp.hovered() { ds.cs.accent().text_high() } else { ds.cs.accent().text_low() },
        78.0,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        osh,
        om,
        open_r.right() - om.box_rect.width(),
        open_r.center().y + om.ascender_h * 0.5,
    );
    if open_resp.clicked() {
        queue.push(A::OpenFile(readme_id));
    }

    let body_r = Rect::from_min_max(
        pos2(content_x, head_r.bottom() + 6.0),
        pos2(card_r.right(), card_r.bottom()),
    );
    let readme_color = app.session.ready().and_then(|r| {
        let files = r.workspace.files.read().unwrap();
        ds::effective_file_color(&*files, &app.settings.local_file_colors, readme_id)
    });
    if let Some(ready) = app.session.ready_mut() {
        let saved = readme_color.map(|c| {
            let s = ui.ctx().get_lb_theme();
            ui.ctx()
                .set_lb_theme(s.with_accent(ds::palette_from_file_color(c)));
            s
        });
        let card_previews = &mut app.card_previews;
        let _ = place_at(ui, body_r, Layout::top_down(Align::Min), |ui| {
            ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
            let _ = card_previews.show(&mut ready.workspace, ui, readme_id);
        });
        if let Some(s) = saved {
            ui.ctx().set_lb_theme(s);
        }
    }
    let fade_r = Rect::from_min_max(
        pos2(content_x, (card_r.bottom() - 24.0).max(body_r.top())),
        pos2(card_r.right(), card_r.bottom()),
    );
    paint_bottom_fade(ui.painter(), fade_r, body_bg);
}

#[allow(clippy::too_many_arguments)]
fn paint_folder_chips(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    max_w: f32, folders: &[FolderEntry], queue: &mut Vec<Action>,
) {
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let cols = folder_chip_cols(max_w);
    let col_gap = 14.0;
    let row_gap = 10.0;
    let tile_h = 42.0;
    let tile_w = ((max_w - col_gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
    let rows = folders.len().div_ceil(cols);
    let total_h = rows as f32 * tile_h + rows.saturating_sub(1) as f32 * row_gap;
    let (area_r, _) = ui.allocate_exact_size(vec2(max_w, total_h), Sense::hover());
    let clip = ui.clip_rect().expand(80.0);

    for (idx, f) in folders.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let r = Rect::from_min_size(
            pos2(
                area_r.left() + col as f32 * (tile_w + col_gap),
                area_r.top() + row as f32 * (tile_h + row_gap),
            ),
            vec2(tile_w, tile_h),
        );
        let kb_selected = app.folder_view.browse_selected == Some(f.id);
        if app.folder_view.browse_reveal == Some(f.id) {
            port.reveal(r);
            app.folder_view.browse_reveal = None;
        }
        if !r.intersects(clip) {
            continue;
        }
        let resp = ui.interact(r, ui.scope_id().with(("fchip", f.id)), Sense::click());
        let menu_id = Id::unique(("fchip_menu", f.id));
        let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
        let hovered = resp.hovered() || menu_open;
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let item_ds = global_ds.with_file_color(f.effective_color);
        let el = ds.el();
        let chip_r = CornerRadius::same(el.corner.control_radius(tile_h).round() as u8);
        let fill = if kb_selected {
            item_ds.cs.accent().ui_bg()
        } else if hovered {
            ds.cs.neutral.ui_bg_hover()
        } else {
            ds.cs.neutral.subtle_bg()
        };
        ui.painter().rect_filled(r, chip_r, fill);
        if kb_selected {
            let sel_stroke = match el.selection_border {
                SelectionBorder::None => Stroke::NONE,
                SelectionBorder::Subtle => Stroke::new(1.0, item_ds.cs.accent().border_subtle()),
                SelectionBorder::Crisp => Stroke::new(1.0, item_ds.cs.accent().border()),
            };
            if sel_stroke != Stroke::NONE {
                ui.painter()
                    .rect_stroke(r, chip_r, sel_stroke, egui::StrokeKind::Inside);
            }
        }

        let cy = r.center().y;
        paint_vault_icon(
            ui,
            pos2(r.left() + 24.0, cy),
            20.0,
            FileIcon::Folder,
            el,
            &item_ds.cs,
            false,
            None,
        );

        let mut right_edge = r.right() - 14.0;
        let count_str = format_item_count(f.child_count);
        let count_ink = if kb_selected { item_ds.cs.accent().text_low() } else { ds.cs.muted_text };
        let (csh, cm) = prepare_custom(
            ui.ctx(),
            &count_str,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            count_ink,
            64.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            csh,
            cm,
            right_edge - cm.box_rect.width(),
            cy + cm.ascender_h * 0.5,
        );
        right_edge -= cm.box_rect.width() + 8.0;

        if f.pinned {
            paint_icon_centered(
                ui.painter(),
                pos2(right_edge - 6.0, cy),
                phosphor::PUSH_PIN,
                12.5,
                el.icon_active.resolve(el.icon_style, true),
                item_ds.cs.accent().text_low(),
            );
            right_edge -= 18.0;
        }

        let name_x = r.left() + 42.0;
        let name_w = (right_edge - name_x).max(32.0);
        let name_ink =
            if kb_selected { item_ds.cs.accent().text_high() } else { ds.cs.neutral.text_high() };
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &f.name,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Strong,
            name_ink,
            name_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), sh, m, name_x, cy + m.ascender_h * 0.5);

        if resp.clicked() {
            if ui.input(|i| i.modifiers.command) {
                queue.push(A::OpenFolderNewTab(f.id));
            } else {
                queue.push(A::OpenFolder(f.id));
            }
        }
        if resp.middle_clicked() {
            queue.push(A::OpenFolderNewTab(f.id));
        }
        if resp.secondary_clicked() {
            let anchor = resp.interact_pointer_pos().unwrap_or_else(|| r.center());
            ds::open_popup(ui.ctx(), menu_id, anchor);
        }
        if ds::is_popup_open(ui.ctx(), menu_id) {
            let mut cmds = vec![Command::new(
                CommandId::FileOpen,
                "Open Folder",
                Some(phosphor::FOLDER_OPEN),
                true,
                "open folder directory",
                A::OpenFolder(f.id),
            )];
            cmds.extend(file_lifecycle_commands(
                f.id, &f.name, true, false, false, f.pinned, true, false, None, app.is_beta(),
            ));
            let mut entries = commands_to_menu_entries(&cmds, &keymap);
            ds::insert_color_swatches_before(
                &mut entries,
                CommandId::FileShare.as_str(),
                ds::file_color_menu_entry(
                    &global_ds.cs,
                    f.explicit_color,
                    f.explicit_color.is_some(),
                    f.inherited_from.as_deref(),
                ),
            );
            if let Some(cmd_id) = ds::show_popup_menu(ui.ctx(), global_ds, menu_id, 196.0, &entries) {
                if let Some(color) = ds::parse_file_color_menu_cmd(cmd_id) {
                    queue.push(A::SetFileColor(vec![f.id], color));
                } else if let Some(act) = action_for_menu_id(&cmds, cmd_id) {
                    queue.push(act);
                }
            }
        }
    }
}

/// Optional per-item metadata for Recents / Shared / Archive views.
#[derive(Clone, Default)]
struct CardExtra {
    crumb: String,
    crumb_folder: Option<Uuid>,
    read_only: bool,
    unseen: bool,
    unfiled_share: bool,
    from_user: Option<String>,
    archived: bool,
    /// Nearest strict archived ancestor `(id, name)` when an item lives inside an archived folder.
    archived_ancestor: Option<(Uuid, String)>,
    /// Pre-formatted Line 2 structural metadata override (no prose snippets).
    line2: Option<String>,
}

/// Which surface owns a `paint_file_list` call, controlling Line 2 metadata and hover actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListStyle {
    Folder,
    Recents,
    Shared,
    Archive,
}

fn human_doc_kind(name: &str) -> &'static str {
    match DocType::from_name(name) {
        DocType::Markdown => "Markdown",
        DocType::Thread => "Thread",
        DocType::SVG => "Drawing",
        DocType::PDF => "PDF",
        DocType::Image | DocType::ImageUnsupported => "Image",
        DocType::Code => "Code",
        DocType::PlainText => "Plain text",
        DocType::Unknown => "File",
    }
}

fn format_item_count(count: usize) -> String {
    match count {
        0 => "Empty".into(),
        1 => "1 item".into(),
        n => format!("{n} items"),
    }
}

/// Quiet right-aligned timestamp matching `A3-3` (`2m ago`, `3d ago`, `Yesterday`, `Nov 18`, `Oct 12`).
fn format_list_date(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let now = Local::now();
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return relative_modified(ts_ms);
    };
    let days = (now.date_naive() - dt.date_naive()).num_days();
    if days <= 0 {
        let secs = (now.timestamp() - dt.timestamp()).max(0);
        if secs < 60 {
            "Just now".into()
        } else if secs < 3600 {
            format!("{}m ago", secs / 60)
        } else {
            format!("{}h ago", secs / 3600)
        }
    } else if days == 1 {
        "Yesterday".into()
    } else if days <= 6 {
        format!("{days}d ago")
    } else if dt.year() == now.year() {
        dt.format("%b %-d").to_string()
    } else {
        dt.format("%b %-d, %Y").to_string()
    }
}

fn build_list_line2(item: &FolderEntry, extra: Option<&CardExtra>, style: ListStyle) -> String {
    if let Some(ex) = extra {
        if let Some(custom) = &ex.line2 {
            return custom.clone();
        }
    }
    let mut parts: Vec<String> = Vec::new();
    match style {
        ListStyle::Folder => {
            if item.is_folder {
                parts.push(format_item_count(item.child_count));
            } else {
                parts.push(human_doc_kind(&item.name).into());
            }
            if item.shared {
                parts.push("Shared".into());
            }
            if item.pinned {
                parts.push("Pinned".into());
            }
        }
        ListStyle::Recents => {
            if let Some(ex) = extra {
                if !ex.crumb.is_empty() {
                    parts.push(ex.crumb.clone());
                }
            }
            if item.shared {
                parts.push("Shared".into());
            }
            if item.pinned {
                parts.push("Pinned".into());
            }
        }
        ListStyle::Shared => {
            if let Some(ex) = extra {
                if let Some(from) = &ex.from_user {
                    parts.push(format!("from {from}"));
                }
                if !ex.crumb.is_empty() {
                    parts.push(ex.crumb.clone());
                }
                if item.is_folder {
                    parts.push(format_item_count(item.child_count));
                }
                if ex.read_only {
                    parts.push("View only".into());
                }
                if ex.unfiled_share {
                    parts.push("Not in Files".into());
                }
            }
        }
        ListStyle::Archive => {
            if let Some(ex) = extra {
                if !ex.crumb.is_empty() {
                    parts.push(ex.crumb.clone());
                }
            }
            if item.is_folder {
                parts.push(format_item_count(item.child_count));
            }
        }
    }
    parts.join(" · ")
}

fn apply_archive_multiselect_click(
    fv: &mut FolderViewState, id: Uuid, order: &[Uuid], cmd: bool, shift: bool,
) -> bool {
    if shift {
        if let Some(anchor) = fv.archive_anchor {
            if let (Some(a), Some(b)) = (
                order.iter().position(|&x| x == anchor),
                order.iter().position(|&x| x == id),
            ) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                if !cmd {
                    fv.archive_selected.clear();
                }
                for &x in &order[lo..=hi] {
                    fv.archive_selected.insert(x);
                }
                return true;
            }
        }
        fv.archive_selected.insert(id);
        fv.archive_anchor = Some(id);
        return true;
    }
    if cmd {
        if !fv.archive_selected.remove(&id) {
            fv.archive_selected.insert(id);
        }
        fv.archive_anchor = Some(id);
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn paint_card_grid(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    max_w: f32, items: &[FolderEntry], extras: Option<&HashMap<Uuid, CardExtra>>,
    archive_order: Option<&[Uuid]>, queue: &mut Vec<Action>,
) {
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let cols = card_grid_cols(max_w);
    let col_gap = 22.0;
    let row_gap = 22.0;
    let preview_h = 156.0;
    let cap_h = 38.0;
    let card_w = ((max_w - col_gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
    let card_h = preview_h + cap_h;

    let rows = items.len().div_ceil(cols);
    let total_h = rows as f32 * card_h + rows.saturating_sub(1) as f32 * row_gap;
    let (grid_r, _) = ui.allocate_exact_size(vec2(max_w, total_h), Sense::hover());
    let clip = ui.clip_rect();
    let any_popup = ds::is_any_popup_open(ui.ctx());

    for (idx, item) in items.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let x = grid_r.left() + col as f32 * (card_w + col_gap);
        let y = grid_r.top() + row as f32 * (card_h + row_gap);
        let card_r = Rect::from_min_size(pos2(x, y), vec2(card_w, card_h));
        let kb_selected = app.folder_view.browse_selected == Some(item.id);
        if app.folder_view.browse_reveal == Some(item.id) {
            port.reveal(card_r);
            app.folder_view.browse_reveal = None;
        }

        // Viewport-culled: only paint & request Presentation::Card previews for visible cards!
        if !card_r.intersects(clip.expand(80.0)) {
            continue;
        }

        let extra = extras.and_then(|e| e.get(&item.id));
        let is_archived = extra.is_some_and(|e| e.archived);
        let is_selected = archive_order.is_some() && app.folder_view.archive_selected.contains(&item.id);
        let menu_id = Id::unique(("fcard_menu", item.id));
        let restore_menu_id = Id::unique(("fcard_restore_menu", item.id));
        let menu_open = ds::is_popup_open(ui.ctx(), menu_id) || ds::is_popup_open(ui.ctx(), restore_menu_id);
        let icon = ds::file_icon_for(&item.name, item.is_folder, false);
        let is_visual_media = !item.is_folder && matches!(icon, FileIcon::Drawing | FileIcon::Image);

        let vp_r = Rect::from_min_size(card_r.min, vec2(card_w, preview_h));
        let cap_r = Rect::from_min_max(pos2(card_r.left(), vp_r.bottom()), card_r.max);

        // Hover quick-actions tucked in the bottom-right fade zone of the preview stage so they
        // never occlude the document's opening heading or the footer caption.
        let act_sz = 24.0;
        let act_gap = 4.0;
        let more_r = Rect::from_min_size(
            pos2(vp_r.right() - 8.0 - act_sz, vp_r.bottom() - 8.0 - act_sz),
            vec2(act_sz, act_sz),
        );
        let pin_r = Rect::from_min_size(
            pos2(more_r.left() - act_gap - act_sz, more_r.top()),
            vec2(act_sz, act_sz),
        );
        let hovered = (!any_popup && ui.rect_contains_pointer(card_r)) || menu_open;
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let el = ds.el();
        let item_ds = global_ds.with_file_color(item.effective_color);
        let selected = is_selected || kb_selected;
        let card_radius = el.corner.surface_radius();
        let card_rad_u8 = card_radius.round() as u8;
        let card_corners = CornerRadius::same(card_rad_u8);
        let card_surface = if hovered || selected {
            SurfaceStyle { shadow: SurfaceShadow::Ambient, ..el.surface }
        } else {
            el.surface
        };
        card_surface.paint_shadow(ui.painter(), card_r, card_radius, &ds.cs);

        let vp_bg = el.surface.card_fill(&ds.cs);
        let footer_bg = if selected {
            item_ds.cs.accent().ui_bg()
        } else if hovered {
            el.surface.card_hover_fill(&ds.cs)
        } else {
            ds.cs.neutral.subtle_bg()
        };
        ui.painter().rect_filled(card_r, card_corners, footer_bg);

        // Live Presentation::Card preview stage: full-bleed for visual media (drawings/images),
        // crisp 14×13pt inset + 28pt soft bottom fade for miniature Markdown/text documents.
        ui.painter().rect_filled(
            vp_r,
            CornerRadius { nw: card_rad_u8, ne: card_rad_u8, sw: 0, se: 0 },
            vp_bg,
        );
        let painted_live = if !item.is_folder {
            if let Some(ready) = app.session.ready_mut() {
                let content_vp = if is_visual_media {
                    vp_r
                } else {
                    Rect::from_min_max(
                        pos2(vp_r.left() + 14.0, vp_r.top() + 13.0),
                        pos2(vp_r.right() - 14.0, vp_r.bottom()),
                    )
                };
                let saved = item.effective_color.map(|c| {
                    let s = ui.ctx().get_lb_theme();
                    ui.ctx()
                        .set_lb_theme(s.with_accent(ds::palette_from_file_color(c)));
                    s
                });
                let card_previews = &mut app.card_previews;
                let (ok, _) = place_at(ui, content_vp, Layout::top_down(Align::Min), |ui| {
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    card_previews.show(&mut ready.workspace, ui, item.id)
                });
                if let Some(s) = saved {
                    ui.ctx().set_lb_theme(s);
                }
                if ok && is_visual_media {
                    paint_top_corner_masks(ui.painter(), vp_r, card_radius, ds.cs.neutral.app_bg());
                }
                ok
            } else {
                false
            }
        } else {
            false
        };
        if painted_live && !is_visual_media {
            let fade_r = Rect::from_min_max(
                pos2(vp_r.left() + 1.0, (vp_r.bottom() - 28.0).max(vp_r.top())),
                pos2(vp_r.right() - 1.0, vp_r.bottom()),
            );
            paint_bottom_fade(ui.painter(), fade_r, vp_bg);
        } else if !painted_live {
            paint_vault_icon(
                ui,
                pos2(vp_r.center().x, vp_r.center().y - if item.is_folder { 8.0 } else { 0.0 }),
                if item.is_folder { 32.0 } else { 26.0 },
                icon,
                ds.el(),
                &item_ds.cs,
                false,
                None,
            );
            if item.is_folder {
                let cnt = format_item_count(item.child_count);
                let (csh, cm) = prepare_custom(
                    ui.ctx(),
                    &cnt,
                    11.5,
                    15.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    card_w - 24.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    csh,
                    cm,
                    vp_r.center().x - cm.box_rect.width() * 0.5,
                    vp_r.center().y + 22.0 + cm.ascender_h * 0.5,
                );
            }
        }

        // Allocate the card's click interaction *after* `show_card_preview` so internal
        // preview widgets (e.g. MarkdownEditor scroll/canvas blocks) never swallow card clicks,
        // and *before* Pin / Restore / More / Crumb controls so those sit cleanly on top.
        let resp = ui.interact(card_r, ui.scope_id().with(("fcard", item.id)), Sense::click());

        // Hover quick-actions pill (`Restore` + `•••` in Archive, else `Pin` + `•••`)
        let chip_rad = CornerRadius::same(el.corner.control_radius(act_sz).round() as u8);
        let mut quick_action_clicked = false;
        if is_archived {
            if hovered {
                let res_resp = ui.interact(
                    pin_r,
                    ui.scope_id().with(("fcard_restore", item.id)),
                    Sense::click(),
                );
                let res_hot = res_resp.hovered() || ds::is_popup_open(ui.ctx(), restore_menu_id);
                let res_fill = if res_hot {
                    ds.cs.neutral.ui_bg_hover()
                } else {
                    ds.cs.neutral.ui_bg()
                };
                let res_ink = if res_hot {
                    ds.cs.neutral.text_high()
                } else {
                    ds.cs.neutral.text_low()
                };
                ui.painter().rect_filled(pin_r, chip_rad, res_fill);
                paint_icon_centered(
                    ui.painter(),
                    pin_r.center(),
                    phosphor::ARROW_COUNTER_CLOCKWISE,
                    12.5,
                    el.icon_style,
                    res_ink,
                );
                if res_resp.hovered() {
                    ds::show_tooltip(ui.ctx(), ds, &res_resp, "Restore", None);
                }
                if res_resp.clicked() {
                    quick_action_clicked = true;
                    if extra.and_then(|e| e.archived_ancestor.as_ref()).is_some() {
                        ds::toggle_popup(
                            ui.ctx(),
                            restore_menu_id,
                            pos2(pin_r.right() - 210.0, pin_r.bottom() + 4.0),
                            pin_r,
                        );
                    } else {
                        queue.push(A::UnarchiveFiles(vec![item.id]));
                    }
                }
            }
        } else if hovered {
            let pin_resp =
                ui.interact(pin_r, ui.scope_id().with(("fcard_pin", item.id)), Sense::click());
            let pin_fill = if item.pinned {
                if pin_resp.hovered() {
                    item_ds.cs.accent().ui_bg_hover()
                } else {
                    item_ds.cs.accent().ui_bg()
                }
            } else if pin_resp.hovered() {
                ds.cs.neutral.ui_bg_hover()
            } else {
                ds.cs.neutral.ui_bg()
            };
            let pin_ink = if item.pinned {
                item_ds.cs.accent().text_high()
            } else if pin_resp.hovered() {
                ds.cs.neutral.text_high()
            } else {
                ds.cs.neutral.text_low()
            };
            ui.painter().rect_filled(pin_r, chip_rad, pin_fill);
            paint_icon_centered(
                ui.painter(),
                pin_r.center(),
                phosphor::PUSH_PIN,
                13.0,
                el.icon_active.resolve(el.icon_style, item.pinned),
                pin_ink,
            );
            if pin_resp.hovered() {
                ds::show_tooltip(
                    ui.ctx(),
                    ds,
                    &pin_resp,
                    if item.pinned { "Unpin" } else { "Pin" },
                    None,
                );
            }
            if pin_resp.clicked() {
                quick_action_clicked = true;
                queue.push(A::TogglePin(item.id));
            }
        }
        if hovered {
            let more_resp =
                ui.interact(more_r, ui.scope_id().with(("fcard_more", item.id)), Sense::click());
            let more_hot = more_resp.hovered() || ds::is_popup_open(ui.ctx(), menu_id);
            let more_fill = if more_hot {
                ds.cs.neutral.ui_bg_hover()
            } else {
                ds.cs.neutral.ui_bg()
            };
            ui.painter().rect_filled(more_r, chip_rad, more_fill);
            paint_icon_centered(
                ui.painter(),
                more_r.center(),
                phosphor::DOTS_THREE,
                13.5,
                el.icon_style,
                if more_hot {
                    ds.cs.neutral.text_high()
                } else {
                    ds.cs.neutral.text_low()
                },
            );
            if more_resp.clicked() {
                quick_action_clicked = true;
                ds::toggle_popup(
                    ui.ctx(),
                    menu_id,
                    pos2(more_r.right() - 196.0, more_r.bottom() + 4.0),
                    more_r,
                );
            }
        }

        // Defense-in-depth: repaint the opaque footer plate after live card previews
        // so preview text/strokes can never bleed into the caption band.
        ui.painter().rect_filled(
            cap_r,
            CornerRadius { nw: 0, ne: 0, sw: card_rad_u8, se: card_rad_u8 },
            footer_bg,
        );
        // Hairline divider between preview stage and slim 1-line footer
        ui.painter().hline(
            card_r.left()..=card_r.right(),
            vp_r.bottom(),
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );

        // Slim 1-line footer (`icon · filename · right-aligned date / crumb / badge`)
        let cy = cap_r.center().y;
        let footer_icon_center = pos2(cap_r.left() + 18.0, cy);
        paint_vault_icon(
            ui,
            footer_icon_center,
            16.5,
            icon,
            el,
            &item_ds.cs,
            false,
            None,
        );
        let thread_badge = app
            .session
            .ready()
            .map_or(ThreadBadge::None, |r| r.workspace.thread_badge(item.id));
        if thread_badge != ThreadBadge::None {
            paint_thread_badge_dot(
                ui,
                footer_icon_center,
                16.5,
                thread_badge,
                footer_bg,
                &ds.cs,
            );
        }

        let mod_str = format_list_date(item.last_modified);
        let meta_str = if let Some(ex) = extra {
            if ex.archived {
                if !ex.crumb.is_empty() {
                    ex.crumb.clone()
                } else {
                    mod_str.clone()
                }
            } else {
                let mut parts: Vec<String> = Vec::new();
                if ex.read_only {
                    parts.push("View only".into());
                } else if let Some(from) = &ex.from_user {
                    parts.push(format!("from {from}"));
                }
                if !ex.crumb.is_empty() {
                    parts.push(ex.crumb.clone());
                }
                if parts.is_empty() {
                    mod_str.clone()
                } else {
                    parts.join(" · ")
                }
            }
        } else {
            mod_str.clone()
        };

        let mut right_edge = cap_r.right() - 14.0;
        if extra.is_some_and(|ex| ex.unseen) {
            ui.painter()
                .circle_filled(pos2(right_edge - 3.0, cy), 3.0, ds.cs.accent().solid());
            right_edge -= 12.0;
        }
        if item.pinned && !is_archived {
            paint_icon_centered(
                ui.painter(),
                pos2(right_edge - 6.0, cy),
                phosphor::PUSH_PIN,
                12.5,
                el.icon_active.resolve(el.icon_style, true),
                item_ds.cs.accent().text_low(),
            );
            right_edge -= 18.0;
        }

        let mut crumb_clicked = false;
        let max_meta_w = (card_w * 0.44).clamp(48.0, 140.0);
        if !meta_str.is_empty() {
            let meta_is_ro = extra.is_some_and(|ex| ex.read_only);
            let meta_ink = if meta_is_ro {
                ds.cs.warning().text_low()
            } else if selected {
                item_ds.cs.accent().text_low()
            } else {
                ds.cs.muted_text
            };
            let (msh, mm) = prepare_custom(
                ui.ctx(),
                &meta_str,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                meta_ink,
                max_meta_w,
                1,
                false,
                false,
            );
            let mw = mm.box_rect.width();
            let mx = right_edge - mw;
            if let Some(cf) = extra.and_then(|ex| ex.crumb_folder) {
                let cr = Rect::from_min_size(pos2(mx - 2.0, cap_r.top() + 5.0), vec2(mw + 4.0, cap_h - 10.0));
                let cresp =
                    ui.interact(cr, ui.scope_id().with(("fcard_crumb", item.id)), Sense::click());
                if cresp.hovered() {
                    let (hsh, hm) = prepare_custom(
                        ui.ctx(),
                        &meta_str,
                        TextRole::Kicker.size(),
                        TextRole::Kicker.line_height(),
                        Weight::Regular,
                        ds.cs.accent().text_low(),
                        max_meta_w,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(ui.painter(), hsh, hm, mx, cy + hm.ascender_h * 0.5);
                } else {
                    paint_on_baseline(ui.painter(), msh, mm, mx, cy + mm.ascender_h * 0.5);
                }
                if cresp.clicked() {
                    crumb_clicked = true;
                    queue.push(A::OpenFolder(cf));
                }
            } else {
                paint_on_baseline(ui.painter(), msh, mm, mx, cy + mm.ascender_h * 0.5);
            }
            right_edge = mx - 8.0;
        }

        let name_x = cap_r.left() + 34.0;
        let name_w = (right_edge - name_x).max(24.0);
        let (stem, ext) = split_display_name(&item.name, item.is_folder, ds.file.extension);
        let disp_name: std::borrow::Cow<'_, str> = match ext {
            Some(ext_s) => std::borrow::Cow::Owned(format!("{stem}{ext_s}")),
            None => std::borrow::Cow::Borrowed(stem),
        };
        let name_ink =
            if selected { item_ds.cs.accent().text_high() } else { ds.cs.neutral.text_high() };
        let (nsh, nm) = prepare_custom(
            ui.ctx(),
            &disp_name,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Strong,
            name_ink,
            name_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), nsh, nm, name_x, cy + nm.ascender_h * 0.5);

        let card_stroke = if selected {
            match el.selection_border {
                SelectionBorder::None => Stroke::NONE,
                SelectionBorder::Subtle => Stroke::new(1.0, item_ds.cs.accent().border_subtle()),
                SelectionBorder::Crisp => Stroke::new(1.0, item_ds.cs.accent().border()),
            }
        } else {
            el.surface.stroke(if hovered {
                ds.cs.neutral.border_hover()
            } else {
                ds.cs.neutral.border_subtle()
            })
        };
        if card_stroke != Stroke::NONE {
            ui.painter().rect_stroke(
                card_r,
                card_corners,
                card_stroke,
                egui::StrokeKind::Inside,
            );
        }

        if resp.clicked() && !crumb_clicked && !quick_action_clicked {
            let (cmd, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
            let handled_sel = archive_order.is_some_and(|ord| {
                apply_archive_multiselect_click(&mut app.folder_view, item.id, ord, cmd, shift)
            });
            if !handled_sel {
                if archive_order.is_some() {
                    app.folder_view.clear_archive_selection();
                }
                if is_archived && item.is_folder {
                    queue.push(A::OpenArchivedFolder(item.id));
                } else if cmd {
                    queue.push(A::OpenFileNewTab(item.id));
                } else {
                    queue.push(A::OpenFile(item.id));
                }
            }
        }
        if resp.middle_clicked() && !item.is_folder {
            queue.push(A::OpenFileNewTab(item.id));
        }
        if resp.secondary_clicked() {
            let anchor = resp.interact_pointer_pos().unwrap_or_else(|| card_r.center());
            ds::open_popup(ui.ctx(), menu_id, anchor);
        }

        if ds::is_popup_open(ui.ctx(), restore_menu_id) {
            if let Some((anc_id, anc_name)) = extra.and_then(|e| e.archived_ancestor.as_ref()) {
                show_archived_parent_restore_popup(
                    ui, global_ds, restore_menu_id, item.id, *anc_id, anc_name, queue,
                );
            }
        }
        if ds::is_popup_open(ui.ctx(), menu_id) {
            if is_archived {
                show_archived_item_context_menu(
                    ui,
                    global_ds,
                    menu_id,
                    item,
                    extra.and_then(|e| e.archived_ancestor.as_ref()),
                    queue,
                );
            } else {
                let unfiled = extra.is_some_and(|e| e.unfiled_share);
                show_item_context_menu(
                    ui,
                    global_ds,
                    &keymap,
                    menu_id,
                    item,
                    unfiled,
                    app.is_beta(),
                    queue,
                );
            }
        }
    }
}

/// Unified calm, airy `A3-3` two-line list craft (zero prose snippets, zero
/// row-to-row dividers inside a group) shared across Folder View, Recents,
/// Shared, and Archive.
#[allow(clippy::too_many_arguments)]
fn paint_file_list(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    max_w: f32, items: &[FolderEntry], extras: Option<&HashMap<Uuid, CardExtra>>, style: ListStyle,
    archive_order: Option<&[Uuid]>, queue: &mut Vec<Action>,
) {
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let row_h = 54.0;
    let row_gap = 2.0;
    let pad_x = 12.0;
    let icon_sz = 21.0;
    let act_sz = 28.0;
    let act_gap = 6.0;
    let any_popup = ds::is_any_popup_open(ui.ctx());
    if items.is_empty() {
        return;
    }
    let pitch = row_h + row_gap;
    let total_h = items.len() as f32 * row_h + items.len().saturating_sub(1) as f32 * row_gap;
    let (list_r, _) = ui.allocate_exact_size(vec2(max_w, total_h), Sense::hover());
    let clip = ui.clip_rect().expand(80.0);

    // Handle keyboard reveal even if target row is currently offscreen.
    if let Some(rev_id) = app.folder_view.browse_reveal {
        if let Some(idx) = items.iter().position(|it| it.id == rev_id) {
            let r = Rect::from_min_size(pos2(list_r.left(), list_r.top() + idx as f32 * pitch), vec2(max_w, row_h));
            port.reveal(r);
            app.folder_view.browse_reveal = None;
        }
    }

    let first_idx = (((clip.top() - list_r.top()) / pitch).floor().max(0.0) as usize).min(items.len());
    let last_idx = (((clip.bottom() - list_r.top()) / pitch).ceil().max(0.0) as usize).min(items.len());

    for (offset, item) in items[first_idx..last_idx].iter().enumerate() {
        let idx = first_idx + offset;
        let r = Rect::from_min_size(
            pos2(list_r.left(), list_r.top() + idx as f32 * pitch),
            vec2(max_w, row_h),
        );
        let extra = extras.and_then(|e| e.get(&item.id));
        let is_archived = style == ListStyle::Archive || extra.is_some_and(|e| e.archived);
        let is_selected = archive_order.is_some()
            && app.folder_view.archive_selected.contains(&item.id);
        let line2 = build_list_line2(item, extra, style);

        let kb_selected = app.folder_view.browse_selected == Some(item.id);

        let menu_id = Id::unique(("flist_menu", style as u8, item.id));
        let restore_menu_id = Id::unique(("flist_restore_menu", style as u8, item.id));
        let menu_open =
            ds::is_popup_open(ui.ctx(), menu_id) || ds::is_popup_open(ui.ctx(), restore_menu_id);

        let resp = ui.interact(
            r,
            ui.scope_id().with(("flist_row", style as u8, item.id)),
            Sense::click(),
        );
        let hovered = (!any_popup && ui.rect_contains_pointer(r)) || menu_open;
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let el = ds.el();
        let item_ds = global_ds.with_file_color(item.effective_color);
        let selected = is_selected || kb_selected;
        let row_corners = CornerRadius::same(el.corner.control_radius(row_h.min(34.0)).round() as u8);

        // SelectionSurface::AccentTint (Step 3 wash scoped to the item's effective color),
        // SelectionBorder::None (zero resting stroke); completely clean at rest.
        let row_fill = if selected {
            if hovered {
                item_ds.cs.accent().ui_bg_hover()
            } else {
                item_ds.cs.accent().ui_bg()
            }
        } else if hovered {
            ds.cs.neutral.subtle_bg()
        } else {
            Color32::TRANSPARENT
        };
        if row_fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(r, row_corners, row_fill);
        }
        if selected {
            let sel_stroke = match el.selection_border {
                SelectionBorder::None => Stroke::NONE,
                SelectionBorder::Subtle => Stroke::new(1.0, item_ds.cs.accent().border_subtle()),
                SelectionBorder::Crisp => Stroke::new(1.0, item_ds.cs.accent().border()),
            };
            if sel_stroke != Stroke::NONE {
                ui.painter()
                    .rect_stroke(r, row_corners, sel_stroke, egui::StrokeKind::Inside);
            }
        }
        let ground_bg = if row_fill == Color32::TRANSPARENT {
            ds.cs.neutral.app_bg()
        } else {
            row_fill
        };

        // Left: vertically centered accented file/folder icon + ThreadBadge::Unseen dot.
        let icon = ds::file_icon_for(&item.name, item.is_folder, false);
        let icon_center = pos2(r.left() + pad_x + icon_sz * 0.5, r.center().y);
        paint_vault_icon(ui, icon_center, icon_sz, icon, el, &item_ds.cs, false, None);

        let (thread_badge, row_presence): (ThreadBadge, Vec<(String, bool)>) = if is_archived {
            (ThreadBadge::None, Vec::new())
        } else {
            app.session
                .ready()
                .map(|r| (r.workspace.thread_badge(item.id), Vec::new()))
                .unwrap_or((ThreadBadge::None, Vec::new()))
        };
        if thread_badge != ThreadBadge::None {
            paint_thread_badge_dot(ui, icon_center, icon_sz, thread_badge, ground_bg, &ds.cs);
        }

        let tx = r.left() + pad_x + icon_sz + 13.0;
        let y1 = r.top() + 18.0;
        let y2 = r.top() + 37.5;

        // Right cluster (comfortably >= 12pt from right edge):
        // Hover swaps timestamp cleanly for subtle `•••` (or `Restore` + `•••` in Archive).
        let mut right_edge = r.right() - pad_x;
        let mut action_clicked = false;
        let cy = r.center().y;

        if hovered {
            let act_corners = CornerRadius::same(el.corner.control_radius(act_sz).round() as u8);
            let more_r = Rect::from_center_size(
                pos2(right_edge - act_sz * 0.5, cy),
                vec2(act_sz, act_sz),
            );
            let more_resp = ui.interact(
                more_r,
                ui.scope_id().with(("flist_more", style as u8, item.id)),
                Sense::click(),
            );
            let more_hot = more_resp.hovered() || ds::is_popup_open(ui.ctx(), menu_id);
            let more_fill = if more_hot {
                ds.cs.neutral.ui_bg_hover()
            } else {
                ds.cs.neutral.ui_bg()
            };
            ui.painter().rect_filled(more_r, act_corners, more_fill);
            paint_icon_centered(
                ui.painter(),
                more_r.center(),
                phosphor::DOTS_THREE,
                14.0,
                el.icon_style,
                if more_hot { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() },
            );
            if more_resp.hovered() {
                ds::show_tooltip(ui.ctx(), ds, &more_resp, "More actions", None);
            }
            if more_resp.clicked() {
                action_clicked = true;
                ds::toggle_popup(
                    ui.ctx(),
                    menu_id,
                    pos2(more_r.right() - 200.0, more_r.bottom() + 4.0),
                    more_r,
                );
            }
            right_edge = more_r.left() - act_gap;

            if is_archived {
                let res_r = Rect::from_center_size(
                    pos2(right_edge - act_sz * 0.5, cy),
                    vec2(act_sz, act_sz),
                );
                let res_resp = ui.interact(
                    res_r,
                    ui.scope_id().with(("flist_restore", style as u8, item.id)),
                    Sense::click(),
                );
                let res_hot =
                    res_resp.hovered() || ds::is_popup_open(ui.ctx(), restore_menu_id);
                let res_fill = if res_hot {
                    ds.cs.neutral.ui_bg_hover()
                } else {
                    ds.cs.neutral.ui_bg()
                };
                ui.painter().rect_filled(res_r, act_corners, res_fill);
                paint_icon_centered(
                    ui.painter(),
                    res_r.center(),
                    phosphor::ARROW_COUNTER_CLOCKWISE,
                    14.0,
                    el.icon_style,
                    if res_hot { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() },
                );
                if res_resp.hovered() {
                    ds::show_tooltip(ui.ctx(), ds, &res_resp, "Restore", None);
                }
                if res_resp.clicked() {
                    action_clicked = true;
                    if extra.and_then(|e| e.archived_ancestor.as_ref()).is_some() {
                        ds::toggle_popup(
                            ui.ctx(),
                            restore_menu_id,
                            pos2(res_r.right() - 210.0, res_r.bottom() + 4.0),
                            res_r,
                        );
                    } else {
                        queue.push(A::UnarchiveFiles(vec![item.id]));
                    }
                }
                right_edge = res_r.left() - 10.0;
            } else {
                right_edge -= 4.0;
            }
        } else {
            if extra.is_some_and(|ex| ex.unseen) {
                ui.painter()
                    .circle_filled(pos2(right_edge - 3.0, y1), 3.0, ds.cs.accent().solid());
                right_edge -= 12.0;
            }
            let date_str = format_list_date(item.last_modified);
            if !date_str.is_empty() {
                let (dsh, dm) = prepare_custom(
                    ui.ctx(),
                    &date_str,
                    12.0,
                    16.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    96.0,
                    1,
                    false,
                    false,
                );
                let dx = right_edge - dm.box_rect.width();
                paint_on_baseline(ui.painter(), dsh, dm, dx, y1 + dm.ascender_h * 0.5);
                right_edge = dx - 12.0;
            }
        }

        // Live `O1` presence ring stack sits cleanly to the left of date / hover actions.
        if !row_presence.is_empty() {
            let avatars: Vec<ds::kit::file_row::PresenceAvatar<'_>> = row_presence
                .iter()
                .map(|(u, editing)| ds::kit::file_row::PresenceAvatar {
                    username: u.as_str(),
                    editing: *editing,
                })
                .collect();
            let pw = ds::paint_presence_ring_stack(
                ui,
                ds,
                right_edge,
                if hovered { cy } else { y1 },
                7.5,
                &avatars,
                ground_bg,
                Some(ui.scope_id().with(("flist_presence", style as u8, item.id))),
            );
            right_edge -= pw + 10.0;
        }

        // Line 1: Crisp title (14pt medium) honoring user extension preference.
        let line1_max_w = (right_edge - tx).max(40.0);
        let (stem, ext) = split_display_name(&item.name, item.is_folder, ds.file.extension);
        let title_ink =
            if selected { item_ds.cs.accent().text_high() } else { ds.cs.neutral.text_high() };
        let sub_ink =
            if selected { item_ds.cs.accent().text_low() } else { ds.cs.muted_text };
        let (tsh, tm) = prepare_custom(
            ui.ctx(),
            stem,
            14.0,
            18.0,
            Weight::Strong,
            title_ink,
            line1_max_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), tsh, tm, tx, y1 + tm.ascender_h * 0.5);
        if let Some(ext_s) = ext {
            let ext_x = tx + tm.box_rect.width();
            let ext_rem = (right_edge - ext_x).max(0.0);
            if ext_rem > 12.0 {
                let (esh, em) = prepare_custom(
                    ui.ctx(),
                    ext_s,
                    14.0,
                    18.0,
                    Weight::Strong,
                    title_ink,
                    ext_rem,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(ui.painter(), esh, em, ext_x, y1 + em.ascender_h * 0.5);
            }
        }

        // Line 2: Quiet structural path/kind metadata (12pt muted, zero prose snippets).
        if !line2.is_empty() {
            let line2_right = if hovered { right_edge } else { r.right() - pad_x };
            let line2_w = (line2_right - tx).max(40.0);
            let (ssh, sm) = prepare_custom(
                ui.ctx(),
                &line2,
                12.0,
                16.0,
                Weight::Regular,
                sub_ink,
                line2_w,
                1,
                false,
                false,
            );
            paint_on_baseline(ui.painter(), ssh, sm, tx, y2 + sm.ascender_h * 0.5);
        }

        if !action_clicked && resp.clicked() {
            let (cmd, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
            let handled_sel = archive_order.is_some_and(|ord| {
                apply_archive_multiselect_click(&mut app.folder_view, item.id, ord, cmd, shift)
            });
            if !handled_sel {
                if archive_order.is_some() {
                    app.folder_view.clear_archive_selection();
                }
                if is_archived && item.is_folder {
                    queue.push(A::OpenArchivedFolder(item.id));
                } else if item.is_folder {
                    if cmd {
                        queue.push(A::OpenFolderNewTab(item.id));
                    } else {
                        queue.push(A::OpenFolder(item.id));
                    }
                } else if cmd {
                    queue.push(A::OpenFileNewTab(item.id));
                } else {
                    queue.push(A::OpenFile(item.id));
                }
            }
        }
        if resp.middle_clicked() {
            if item.is_folder && !is_archived {
                queue.push(A::OpenFolderNewTab(item.id));
            } else if !item.is_folder {
                queue.push(A::OpenFileNewTab(item.id));
            }
        }
        if resp.secondary_clicked() {
            let anchor = resp.interact_pointer_pos().unwrap_or_else(|| r.center());
            ds::open_popup(ui.ctx(), menu_id, anchor);
        }
        if ds::is_popup_open(ui.ctx(), restore_menu_id) {
            if let Some((anc_id, anc_name)) = extra.and_then(|e| e.archived_ancestor.as_ref()) {
                show_archived_parent_restore_popup(
                    ui, global_ds, restore_menu_id, item.id, *anc_id, anc_name, queue,
                );
            }
        }
        if ds::is_popup_open(ui.ctx(), menu_id) {
            if is_archived {
                show_archived_item_context_menu(
                    ui,
                    global_ds,
                    menu_id,
                    item,
                    extra.and_then(|e| e.archived_ancestor.as_ref()),
                    queue,
                );
            } else {
                let unfiled = extra.is_some_and(|e| e.unfiled_share);
                show_item_context_menu(
                    ui,
                    global_ds,
                    &keymap,
                    menu_id,
                    item,
                    unfiled,
                    app.is_beta(),
                    queue,
                );
            }
        }
    }
}

fn show_archived_parent_restore_popup(
    ui: &Ui, ds: &DesktopDs, menu_id: Id, item_id: Uuid, anc_id: Uuid, anc_name: &str,
    queue: &mut Vec<Action>,
) {
    let entries = [
        MenuEntry::item(
            "restore_home",
            Some(phosphor::ARROW_COUNTER_CLOCKWISE),
            true,
            "Restore to Home",
            None,
        ),
        MenuEntry::item(
            "restore_parent",
            Some(phosphor::FOLDER_OPEN),
            true,
            format!("Restore \"{anc_name}\""),
            None,
        ),
    ];
    if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 212.0, &entries) {
        match cmd {
            "restore_home" => queue.push(A::RestoreToHome(vec![item_id])),
            "restore_parent" => queue.push(A::UnarchiveFiles(vec![anc_id, item_id])),
            _ => {}
        }
    }
}

fn show_archived_item_context_menu(
    ui: &Ui, ds: &DesktopDs, menu_id: Id, item: &FolderEntry,
    archived_ancestor: Option<&(Uuid, String)>, queue: &mut Vec<Action>,
) {
    let mut entries = vec![MenuEntry::item(
        "open_ro",
        Some(if item.is_folder { phosphor::FOLDER_OPEN } else { phosphor::EYE }),
        true,
        if item.is_folder { "Open folder" } else { "Open read-only" },
        None,
    )];
    entries.push(MenuEntry::Separator);
    if let Some((_, anc_name)) = archived_ancestor {
        entries.push(MenuEntry::item(
            "restore_home",
            Some(phosphor::ARROW_COUNTER_CLOCKWISE),
            true,
            "Restore to Home",
            None,
        ));
        entries.push(MenuEntry::item(
            "restore_parent",
            Some(phosphor::FOLDER_OPEN),
            true,
            format!("Restore \"{anc_name}\""),
            None,
        ));
    } else {
        entries.push(MenuEntry::item(
            "restore",
            Some(phosphor::ARROW_COUNTER_CLOCKWISE),
            true,
            "Restore",
            None,
        ));
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::danger(
        "delete_perm",
        Some(phosphor::TRASH),
        "Delete permanently…",
        None,
    ));

    if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 212.0, &entries) {
        match cmd {
            "open_ro" => {
                if item.is_folder {
                    queue.push(A::OpenArchivedFolder(item.id));
                } else {
                    queue.push(A::OpenFile(item.id));
                }
            }
            "restore" => queue.push(A::UnarchiveFiles(vec![item.id])),
            "restore_home" => queue.push(A::RestoreToHome(vec![item.id])),
            "restore_parent" => {
                if let Some((anc_id, _)) = archived_ancestor {
                    queue.push(A::UnarchiveFiles(vec![*anc_id, item.id]));
                }
            }
            "delete_perm" => queue.push(A::OpenDelete(vec![item.id])),
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_item_context_menu(
    ui: &Ui, ds: &DesktopDs, keymap: &Keymap<'_>, menu_id: Id, item: &FolderEntry,
    unfiled_share: bool, is_beta: bool, queue: &mut Vec<Action>,
) {
    if unfiled_share {
        let entries = vec![
            MenuEntry::item("open", Some(phosphor::ARROW_SQUARE_OUT), true, "Open", None),
            MenuEntry::item("open_tab", Some(phosphor::APP_WINDOW), false, "Open in New Tab", None),
            MenuEntry::Separator,
            MenuEntry::item("add_files", Some(phosphor::FOLDER_PLUS), true, "Add to Files…", None),
            MenuEntry::Separator,
            MenuEntry::danger("leave", Some(phosphor::TRASH), "Leave Share…", None),
        ];
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 196.0, &entries) {
            match cmd {
                "open" => queue.push(A::OpenFile(item.id)),
                "open_tab" => queue.push(A::OpenFileNewTab(item.id)),
                "add_files" => {
                    queue.push(A::OpenAcceptShare { id: item.id, name: item.name.clone() })
                }
                "leave" => {
                    queue.push(A::OpenDeclineShare { id: item.id, name: item.name.clone() })
                }
                _ => {}
            }
        }
        return;
    }

    let is_note = !item.is_folder && DocType::from_name(&item.name) == DocType::Markdown;
    let cmds = file_lifecycle_commands(
        item.id,
        &item.name,
        item.is_folder,
        false,
        is_note,
        item.pinned,
        true,
        false,
        None,
        is_beta,
    );
    let mut entries = commands_to_menu_entries(&cmds, keymap);
    ds::insert_color_swatches_before(
        &mut entries,
        CommandId::FileShare.as_str(),
        ds::file_color_menu_entry(
            &ds.cs,
            item.explicit_color,
            item.explicit_color.is_some(),
            item.inherited_from.as_deref(),
        ),
    );
    if let Some(cmd_id) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 200.0, &entries) {
        if let Some(color) = ds::parse_file_color_menu_cmd(cmd_id) {
            queue.push(A::SetFileColor(vec![item.id], color));
        } else if let Some(act) = action_for_menu_id(&cmds, cmd_id) {
            queue.push(act);
        }
    }
}

fn paint_empty_folder(
    ui: &mut Ui, ds: &DesktopDs, width: f32, folder_id: Uuid, is_root: bool, queue: &mut Vec<Action>,
) {
    ui.add_space(48.0);
    let title = if is_root { "Your vault is empty" } else { "This folder is empty" };
    let sub = format!(
        "Create a note, drawing, or subfolder — or press {} for actions.",
        crate::components::ds::cmd_shortcut("K")
    );
    ui.vertical_centered(|ui| {
        ui.set_width(width);
        paint_role(ui, &ds.cs, TextRole::Heading, Ink::Primary, None, title, width, 1);
        ui.add_space(4.0);
        paint_role(ui, &ds.cs, TextRole::Ui, Ink::Tertiary, None, &sub, width, 2);
        ui.add_space(14.0);
        let resp = Button::secondary(&ds.cs, "+ New Note")
            .style(ds.btn)
            .size(ButtonSize::Default)
            .ground(SurfaceGround::Canvas)
            .id(ui.make_persistent_id(("empty_folder_new_note", folder_id)))
            .show(ui);
        if activated(&resp) {
            queue.push(A::OpenCreate { folder: Some(folder_id), alongside: None, is_folder: false });
        }
    });
}

// ---------------------------------------------------------------------------
// BrowseMode::Recents — Temporal Buckets + Clickable Parent Folder Crumbs
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn show_recents_browse(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    search_edit_id: Id, root_id: Uuid, queue: &mut Vec<Action>,
) {
    let cached = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let now = Local::now();
        let today = now.date_naive();
        let key = (
            browse_state_fingerprint(app, ready),
            app.folder_view.opened_at_version,
            today,
        );
        if let Some(hit) = app.folder_view.recents_cache.as_ref().filter(|c| c.key == key) {
            Arc::clone(hit)
        } else {
            let files = ready.workspace.files.read().unwrap();
            let local = &app.settings.local_file_colors;
            let local_hidden = crate::shell::ws_compat::local_hidden_set(
                &files,
                &app.settings.local_attachment_folders,
            );

            // Fast first pass: collect lightweight (id, sort_ts) for all non-archived docs
            // and pick the top 60 BEFORE formatting paths or resolving colors/pins.
            let has_any_archived = !app.settings.local_archived.is_empty();
            let mut ranked: Vec<(Uuid, i64)> = files
                .iter_files()
                .filter(|f| {
                    f.file_type == FileType::Document
                        && !files.is_hidden(f.id)
                        && !local_hidden.contains(&f.id)
                        && (!has_any_archived || !app.is_effectively_archived(&*files, f.id))
                })
                .map(|f| {
                    let opened = app.folder_view.opened_at_ms.get(&f.id).copied().unwrap_or(0);
                    let sort_ts = (f.last_modified as i64).max(opened);
                    (f.id, sort_ts)
                })
                .collect();
            if ranked.len() > 60 {
                ranked.select_nth_unstable_by(60, |a, b| b.1.cmp(&a.1));
                ranked.truncate(60);
            }
            ranked.sort_by_key(|item| std::cmp::Reverse(item.1));

            let mut b_today = Vec::new();
            let mut b_yest = Vec::new();
            let mut b_week = Vec::new();
            let mut b_earlier = Vec::new();
            let mut ex_map = HashMap::with_capacity(ranked.len());

            for (id, sort_ts) in ranked {
                let Some(f) = files.get_by_id(id) else {
                    continue;
                };
                let parent_id = f.parent;
                let crumb = home_prefixed_parent_path(&*files, f.parent, root_id);
                let entry = FolderEntry {
                    id: f.id,
                    name: f.name.clone(),
                    is_folder: false,
                    last_modified: sort_ts,
                    pinned: is_pinned_item(app, f.id),
                    shared: !f.shares.is_empty(),
                    child_count: 0,
                    effective_color: ds::effective_file_color(&*files, local, f.id),
                    explicit_color: ds::own_file_color(f, local),
                    inherited_from: ds::inherited_color_source_name(&*files, local, f.id),
                };
                let extra = CardExtra {
                    crumb,
                    crumb_folder: Some(parent_id),
                    ..Default::default()
                };
                ex_map.insert(entry.id, extra);
                let days_ago = Local
                    .timestamp_millis_opt(sort_ts)
                    .single()
                    .map(|dt| (today - dt.date_naive()).num_days())
                    .unwrap_or(99);
                if days_ago <= 0 {
                    b_today.push(entry);
                } else if days_ago == 1 {
                    b_yest.push(entry);
                } else if days_ago <= 7 {
                    b_week.push(entry);
                } else {
                    b_earlier.push(entry);
                }
            }

            let mut buckets: Vec<(&'static str, Vec<FolderEntry>)> = Vec::new();
            if !b_today.is_empty() {
                buckets.push(("Today", b_today));
            }
            if !b_yest.is_empty() {
                buckets.push(("Yesterday", b_yest));
            }
            if !b_week.is_empty() {
                buckets.push(("Previous 7 Days", b_week));
            }
            if !b_earlier.is_empty() {
                buckets.push(("Earlier", b_earlier));
            }
            let built = Arc::new(CachedRecentsBrowse { key, buckets, extras: ex_map });
            app.folder_view.recents_cache = Some(Arc::clone(&built));
            built
        }
    };
    let buckets = &cached.buckets;
    let extras = &cached.extras;

    let layout = app.folder_view.layout;
    let anchor_cx = stable_content_center_x(ui.ctx());
    let (h_pad, inner_w) = folder_column_metrics(anchor_cx, rect, editor_column_max_w(app));

    let cols = match layout {
        FolderLayout::Grid => card_grid_cols(inner_w),
        FolderLayout::List => 1,
    };
    let mut nav_rows: Vec<Vec<(Uuid, bool)>> = Vec::new();
    for (_, items) in buckets {
        push_chunked_rows(&mut nav_rows, items, cols);
    }
    process_browse_keys(app, ui, search_edit_id, &nav_rows, queue);

    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ScrollView::vertical(&ds.cs, ds.el(), Id::unique("recents_browse_scroll"))
            .extent(Extent::Fixed(rect.height()))
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::ChromeRuled, Edge::Open)
            .keyboard_nav(false)
            .show(ui, |ui, port| {
                ui.set_width(rect.width());
                ui.horizontal(|ui| {
                    ui.add_space(h_pad);
                    ui.vertical(|ui| {
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        ui.add_space(8.0);

                        if buckets.is_empty() {
                            ui.add_space(48.0);
                            paint_role(
                                ui,
                                &ds.cs,
                                TextRole::Ui,
                                Ink::Tertiary,
                                None,
                                "No recent documents yet.",
                                inner_w,
                                1,
                            );
                            return;
                        }

                        for (gi, (label, items)) in buckets.iter().enumerate() {
                            match layout {
                                FolderLayout::Grid => {
                                    if gi > 0 {
                                        ui.add_space(16.0);
                                    }
                                    paint_bucket_heading(ui, ds, inner_w, label, None);
                                    ui.add_space(10.0);
                                    paint_card_grid(
                                        app, ui, port, global_ds, ds, inner_w, items,
                                        Some(extras), None, queue,
                                    );
                                }
                                FolderLayout::List => {
                                    paint_journal_group_header(ui, ds, inner_w, label, gi > 0);
                                    paint_file_list(
                                        app,
                                        ui,
                                        port,
                                        global_ds,
                                        ds,
                                        inner_w,
                                        items,
                                        Some(extras),
                                        ListStyle::Recents,
                                        None,
                                        queue,
                                    );
                                }
                            }
                        }
                        ui.add_space(28.0);
                    });
                });
            });
    });
}

// ---------------------------------------------------------------------------
// BrowseMode::Shared — Lockbook-Faithful With Me | By Me Hub
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn show_shared_browse(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    search_edit_id: Id, root_id: Uuid, queue: &mut Vec<Action>,
) {
    let dir = app.folder_view.shared_dir;
    let group = app.folder_view.shared_group;
    let layout = app.folder_view.layout;

    let cached = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let seen_ids_vec = ready.workspace.cfg.get_seen_pending_shares();
        let key = (browse_state_fingerprint(app, ready), dir, seen_ids_vec.len());
        if let Some(hit) = app.folder_view.shared_cache.as_ref().filter(|c| c.key == key) {
            Arc::clone(hit)
        } else {
            let me = ready.workspace.account.username.clone();
            let seen_ids: HashSet<Uuid> = seen_ids_vec.into_iter().collect();
            let files = ready.workspace.files.read().unwrap();
            let local = &app.settings.local_file_colors;

            let mut folders = Vec::new();
            let mut docs = Vec::new();
            let mut ex_map: HashMap<Uuid, CardExtra> = HashMap::new();
            let mut seen_entry_ids: HashSet<Uuid> = HashSet::new();

            match dir {
                SharedDirection::WithMe => {
                    // 1) Unfiled incoming shares (`shared_roots`) — openable immediately!
                    let local_hidden = crate::shell::ws_compat::local_hidden_set(
                        &files,
                        &app.settings.local_attachment_folders,
                    );
                    for f in &files.shared_roots {
                        if files.is_hidden(f.id)
                            || local_hidden.contains(&f.id)
                            || app.is_effectively_archived(&*files, f.id)
                            || !seen_entry_ids.insert(f.id)
                        {
                            continue;
                        }
                        let share = f.shares.iter().find(|s| s.shared_with == me).or(f.shares.first());
                        let from = share
                            .map(|s| s.shared_by.clone())
                            .unwrap_or_else(|| "someone".into());
                        let read_only = share.is_some_and(|s| s.mode == ShareMode::Read);
                        let entry = FolderEntry {
                            id: f.id,
                            name: f.name.clone(),
                            is_folder: f.is_folder(),
                            last_modified: f.last_modified as i64,
                            pinned: is_pinned_item(app, f.id),
                            shared: true,
                            child_count: if f.is_folder() {
                                files
                                    .children(f.id)
                                    .into_iter()
                                    .filter(|c| !files.is_hidden(c.id) && !local_hidden.contains(&c.id))
                                    .count()
                            } else {
                                0
                            },
                            effective_color: ds::effective_file_color(&*files, local, f.id),
                            explicit_color: ds::own_file_color(f, local),
                            inherited_from: ds::inherited_color_source_name(&*files, local, f.id),
                        };
                        ex_map.insert(
                            f.id,
                            CardExtra {
                                read_only,
                                unseen: !seen_ids.contains(&f.id),
                                unfiled_share: true,
                                from_user: Some(from),
                                ..Default::default()
                            },
                        );
                        if f.is_folder() {
                            folders.push(entry);
                        } else {
                            docs.push(entry);
                        }
                    }

                    // 2) Already-filed incoming shares (links in the user's own tree) so shares never vanish!
                    for link in files.iter_files() {
                        let FileType::Link { target } = link.file_type else {
                            continue;
                        };
                        if files.is_hidden(link.id)
                            || local_hidden.contains(&link.id)
                            || app.is_effectively_archived(&*files, link.id)
                        {
                            continue;
                        }
                        let Some(tfile) = files.get_by_id(target) else {
                            continue;
                        };
                        if files.is_hidden(tfile.id)
                            || local_hidden.contains(&tfile.id)
                            || app.is_effectively_archived(&*files, tfile.id)
                            || !seen_entry_ids.insert(tfile.id)
                        {
                            continue;
                        }
                        let share = tfile
                            .shares
                            .iter()
                            .find(|s| s.shared_with == me)
                            .or(tfile.shares.first());
                        let from = share
                            .map(|s| s.shared_by.clone())
                            .unwrap_or_else(|| "someone".into());
                        let read_only = share.is_some_and(|s| s.mode == ShareMode::Read);
                        let crumb = home_prefixed_parent_path(&*files, link.parent, root_id);
                        let entry = FolderEntry {
                            id: tfile.id,
                            name: tfile.name.clone(),
                            is_folder: tfile.is_folder(),
                            last_modified: tfile.last_modified as i64,
                            pinned: is_pinned_item(app, tfile.id),
                            shared: true,
                            child_count: if tfile.is_folder() {
                                files
                                    .children(tfile.id)
                                    .into_iter()
                                    .filter(|c| !files.is_hidden(c.id) && !local_hidden.contains(&c.id))
                                    .count()
                            } else {
                                0
                            },
                            effective_color: ds::effective_file_color(&*files, local, tfile.id),
                            explicit_color: ds::own_file_color(tfile, local),
                            inherited_from: ds::inherited_color_source_name(&*files, local, tfile.id),
                        };
                        ex_map.insert(
                            tfile.id,
                            CardExtra {
                                crumb,
                                crumb_folder: Some(link.parent),
                                read_only,
                                from_user: Some(from),
                                ..Default::default()
                            },
                        );
                        if tfile.is_folder() {
                            folders.push(entry);
                        } else {
                            docs.push(entry);
                        }
                    }
                }
                SharedDirection::ByMe => {
                    let local_hidden = crate::shell::ws_compat::local_hidden_set(
                        &files,
                        &app.settings.local_attachment_folders,
                    );
                    for f in files.iter_files() {
                        if f.is_root()
                            || f.shares.is_empty()
                            || files.is_hidden(f.id)
                            || local_hidden.contains(&f.id)
                            || app.is_effectively_archived(&*files, f.id)
                        {
                            continue;
                        }
                        let outgoing: Vec<String> = f
                            .shares
                            .iter()
                            .filter(|s| s.shared_by == me && s.shared_with != me)
                            .map(|s| s.shared_with.clone())
                            .collect();
                        if outgoing.is_empty() || !seen_entry_ids.insert(f.id) {
                            continue;
                        }
                        let entry = FolderEntry {
                            id: f.id,
                            name: f.name.clone(),
                            is_folder: f.is_folder(),
                            last_modified: f.last_modified as i64,
                            pinned: is_pinned_item(app, f.id),
                            shared: true,
                            child_count: if f.is_folder() {
                                files
                                    .children(f.id)
                                    .into_iter()
                                    .filter(|c| !files.is_hidden(c.id) && !local_hidden.contains(&c.id))
                                    .count()
                            } else {
                                0
                            },
                            effective_color: ds::effective_file_color(&*files, local, f.id),
                            explicit_color: ds::own_file_color(f, local),
                            inherited_from: ds::inherited_color_source_name(&*files, local, f.id),
                        };
                        let people_lbl = if outgoing.len() <= 2 {
                            outgoing.join(", ")
                        } else {
                            format!("{}", outgoing.len())
                        };
                        let path_lbl = home_prefixed_parent_path(&*files, f.parent, root_id);
                        ex_map.insert(
                            f.id,
                            CardExtra {
                                crumb: format!("Shared with {people_lbl} · {path_lbl}"),
                                ..Default::default()
                            },
                        );
                        if f.is_folder() {
                            folders.push(entry);
                        } else {
                            docs.push(entry);
                        }
                    }
                }
            }

            docs.sort_by_key(|d| std::cmp::Reverse(d.last_modified));
            folders.sort_by_key(|a| a.name.to_ascii_lowercase());
            let built = Arc::new(CachedSharedBrowse { key, folders, docs, extras: ex_map });
            app.folder_view.shared_cache = Some(Arc::clone(&built));
            built
        }
    };
    let folders = &cached.folders;
    let files_list = &cached.docs;
    let extras = &cached.extras;

    let anchor_cx = stable_content_center_x(ui.ctx());
    let (h_pad, inner_w) = folder_column_metrics(anchor_cx, rect, editor_column_max_w(app));

    let chip_cols = folder_chip_cols(inner_w);
    let doc_cols = match layout {
        FolderLayout::Grid => card_grid_cols(inner_w),
        FolderLayout::List => 1,
    };
    let mut nav_rows: Vec<Vec<(Uuid, bool)>> = Vec::new();
    if dir == SharedDirection::WithMe && group == SharedGroup::ByPerson {
        let mut people: Vec<String> = Vec::new();
        for item in folders.iter().chain(files_list.iter()) {
            if let Some(from) = extras.get(&item.id).and_then(|e| e.from_user.as_ref()) {
                if !people.contains(from) {
                    people.push(from.clone());
                }
            }
        }
        people.sort_by_key(|p| p.to_ascii_lowercase());
        for person in &people {
            let p_folders: Vec<FolderEntry> = folders
                .iter()
                .filter(|f| {
                    extras.get(&f.id).and_then(|e| e.from_user.as_deref()) == Some(person.as_str())
                })
                .cloned()
                .collect();
            let p_docs: Vec<FolderEntry> = files_list
                .iter()
                .filter(|f| {
                    extras.get(&f.id).and_then(|e| e.from_user.as_deref()) == Some(person.as_str())
                })
                .cloned()
                .collect();
            push_chunked_rows(&mut nav_rows, &p_folders, chip_cols);
            push_chunked_rows(&mut nav_rows, &p_docs, doc_cols);
        }
    } else {
        push_chunked_rows(&mut nav_rows, folders, chip_cols);
        push_chunked_rows(&mut nav_rows, files_list, doc_cols);
    }
    process_browse_keys(app, ui, search_edit_id, &nav_rows, queue);

    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ScrollView::vertical(
            &ds.cs,
            ds.el(),
            Id::unique(("shared_browse_scroll", dir as u8, group as u8)),
        )
        .extent(Extent::Fixed(rect.height()))
        .cross(rect.width())
        .ground(ds.cs.neutral.app_bg())
        .edges(Edge::ChromeRuled, Edge::Open)
        .keyboard_nav(false)
        .show(ui, |ui, port| {
            ui.set_width(rect.width());
            ui.horizontal(|ui| {
                ui.add_space(h_pad);
                ui.vertical(|ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(8.0);

                    if folders.is_empty() && files_list.is_empty() {
                        ui.add_space(48.0);
                        let msg = match dir {
                            SharedDirection::WithMe => "Nothing shared with you yet.",
                            SharedDirection::ByMe => "You haven’t shared any files yet.",
                        };
                        paint_role(ui, &ds.cs, TextRole::Ui, Ink::Tertiary, None, msg, inner_w, 1);
                        return;
                    }

                    if dir == SharedDirection::WithMe && group == SharedGroup::ByPerson {
                        // Group incoming shares by `@sharer`.
                        let mut people: Vec<String> = Vec::new();
                        for item in folders.iter().chain(files_list.iter()) {
                            if let Some(from) = extras.get(&item.id).and_then(|e| e.from_user.as_ref()) {
                                if !people.contains(from) {
                                    people.push(from.clone());
                                }
                            }
                        }
                        people.sort_by_key(|p| p.to_ascii_lowercase());
                        for (pi, person) in people.iter().enumerate() {
                            let p_folders: Vec<FolderEntry> = folders
                                .iter()
                                .filter(|f| {
                                    extras
                                        .get(&f.id)
                                        .and_then(|e| e.from_user.as_deref())
                                        == Some(person.as_str())
                                })
                                .cloned()
                                .collect();
                            let p_docs: Vec<FolderEntry> = files_list
                                .iter()
                                .filter(|f| {
                                    extras
                                        .get(&f.id)
                                        .and_then(|e| e.from_user.as_deref())
                                        == Some(person.as_str())
                                })
                                .cloned()
                                .collect();
                            match layout {
                                FolderLayout::Grid => {
                                    if pi > 0 {
                                        ui.add_space(16.0);
                                    }
                                    paint_bucket_heading(
                                        ui,
                                        ds,
                                        inner_w,
                                        &format!("@{person}"),
                                        None,
                                    );
                                    ui.add_space(10.0);
                                    if !p_folders.is_empty() {
                                        paint_folder_chips(
                                            app, ui, port, global_ds, ds, inner_w, &p_folders,
                                            queue,
                                        );
                                        if !p_docs.is_empty() {
                                            ui.add_space(14.0);
                                        }
                                    }
                                    if !p_docs.is_empty() {
                                        paint_card_grid(
                                            app,
                                            ui,
                                            port,
                                            global_ds,
                                            ds,
                                            inner_w,
                                            &p_docs,
                                            Some(extras),
                                            None,
                                            queue,
                                        );
                                    }
                                }
                                FolderLayout::List => {
                                    paint_journal_group_header(
                                        ui,
                                        ds,
                                        inner_w,
                                        &format!("@{person}"),
                                        pi > 0,
                                    );
                                    let mut combined = p_folders;
                                    combined.extend(p_docs);
                                    paint_file_list(
                                        app,
                                        ui,
                                        port,
                                        global_ds,
                                        ds,
                                        inner_w,
                                        &combined,
                                        Some(extras),
                                        ListStyle::Shared,
                                        None,
                                        queue,
                                    );
                                }
                            }
                        }
                    } else {
                        match layout {
                            FolderLayout::Grid => {
                                if !folders.is_empty() {
                                    paint_folder_chips(
                                        app, ui, port, global_ds, ds, inner_w, folders, queue,
                                    );
                                    if !files_list.is_empty() {
                                        ui.add_space(18.0);
                                    }
                                }
                                if !files_list.is_empty() {
                                    paint_card_grid(
                                        app,
                                        ui,
                                        port,
                                        global_ds,
                                        ds,
                                        inner_w,
                                        files_list,
                                        Some(extras),
                                        None,
                                        queue,
                                    );
                                }
                            }
                            FolderLayout::List => {
                                let mut combined = folders.clone();
                                combined.extend(files_list.iter().cloned());
                                paint_file_list(
                                    app,
                                    ui,
                                    port,
                                    global_ds,
                                    ds,
                                    inner_w,
                                    &combined,
                                    Some(extras),
                                    ListStyle::Shared,
                                    None,
                                    queue,
                                );
                            }
                        }
                    }

                    ui.add_space(28.0);
                });
            });
        });
    });
}

// ---------------------------------------------------------------------------
// BrowseMode::Archive — Soft Two-Line Journal List (A3-3, No Prose Snippets) + Grid Toggle
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ArchiveBucketKey {
    ThisWeek,
    /// Negative year/month ordering achieved via custom comparator or Reverse in grouping.
    Month { year: i32, month: u32 },
    Earlier,
}

impl ArchiveBucketKey {
    fn label(self) -> String {
        match self {
            Self::ThisWeek => "THIS WEEK".into(),
            Self::Month { year, month } => {
                let mname = match month {
                    1 => "JANUARY",
                    2 => "FEBRUARY",
                    3 => "MARCH",
                    4 => "APRIL",
                    5 => "MAY",
                    6 => "JUNE",
                    7 => "JULY",
                    8 => "AUGUST",
                    9 => "SEPTEMBER",
                    10 => "OCTOBER",
                    11 => "NOVEMBER",
                    12 => "DECEMBER",
                    _ => "EARLIER",
                };
                format!("{mname} {year}")
            }
            Self::Earlier => "EARLIER".into(),
        }
    }

    fn sort_rank(self) -> (u8, i32, u32) {
        match self {
            Self::ThisWeek => (0, 0, 0),
            Self::Month { year, month } => (1, -year, 13u32.saturating_sub(month)),
            Self::Earlier => (2, 0, 0),
        }
    }
}

fn archive_date_bucket(ts_ms: i64, now: chrono::DateTime<Local>) -> ArchiveBucketKey {
    if ts_ms <= 0 {
        return ArchiveBucketKey::Earlier;
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return ArchiveBucketKey::Earlier;
    };
    let days_ago = (now.date_naive() - dt.date_naive()).num_days();
    if days_ago <= 7 {
        ArchiveBucketKey::ThisWeek
    } else if days_ago <= 90 {
        ArchiveBucketKey::Month { year: dt.year(), month: dt.month() }
    } else {
        ArchiveBucketKey::Earlier
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArchivedItemSpec {
    id: Uuid,
    name: String,
    is_folder: bool,
    last_modified: i64,
    descendant_count: usize,
    archived_ancestor: Option<(Uuid, String)>,
    line2: String,
    card_crumb: String,
}

/// Build the `Home`-prefixed original path for `parent_id`, annotating any
/// archived ancestor segment with ` (archived)` when `annotate_archived` is true.
fn archive_parent_path(
    files: &impl FilesExt, local_archived: &BTreeSet<Uuid>, parent_id: Uuid, root_id: Uuid,
    annotate_archived: bool,
) -> String {
    if parent_id == root_id {
        return "Home".into();
    }
    let mut parts = Vec::new();
    let mut cur = Some(parent_id);
    for _ in 0..64 {
        let Some(id) = cur else { break };
        let Some(f) = files.get_by_id(id) else { break };
        if f.is_root() {
            break;
        }
        let seg = if annotate_archived && is_explicitly_archived_in(f, local_archived) {
            format!("{} (archived)", f.name)
        } else {
            f.name.clone()
        };
        parts.push(seg);
        cur = if f.parent == f.id { None } else { Some(f.parent) };
    }
    parts.reverse();
    if parts.is_empty() {
        "Home".into()
    } else {
        format!("Home / {}", parts.join(" / "))
    }
}

/// Collect archived items for Archive View:
/// - Top-level empty query: explicitly archived items (no implicit children of archived folders,
///   though an explicitly archived child inside an archived folder still surfaces with its
///   `(archived)` parent hint).
/// - Top-level non-empty query: all effectively archived items matching name or path.
/// - Inside an archived folder (`scoped_folder = Some(fid)`): direct children of `fid`.
fn collect_archive_specs(
    files: &impl FilesExt, local_archived: &BTreeSet<Uuid>, local_att: &HashMap<Uuid, Uuid>,
    root_id: Uuid, scoped_folder: Option<Uuid>, query: &str,
) -> Vec<ArchivedItemSpec> {
    let q_low = query.trim().to_ascii_lowercase();
    let mut specs = Vec::new();

    let candidates: Vec<&lb::model::file::File> = if let Some(fid) = scoped_folder {
        files
            .children(fid)
            .into_iter()
            .filter(|f| !crate::shell::ws_compat::is_attachment_hidden_in(files, local_att, f.id))
            .collect()
    } else if !q_low.is_empty() {
        files
            .iter_files()
            .filter(|f| {
                !f.is_root()
                    && !crate::shell::ws_compat::is_attachment_hidden_in(files, local_att, f.id)
                    && is_effectively_archived_in(files, local_archived, f.id)
            })
            .collect()
    } else {
        files
            .iter_files()
            .filter(|f| {
                !f.is_root()
                    && !crate::shell::ws_compat::is_attachment_hidden_in(files, local_att, f.id)
                    && is_explicitly_archived_in(f, local_archived)
            })
            .collect()
    };

    for f in candidates {
        let archived_ancestor = archived_ancestor_in(files, local_archived, f.id)
            .and_then(|aid| files.get_by_id(aid).map(|a| (aid, a.name.clone())));
        let annotated_path =
            archive_parent_path(files, local_archived, f.parent, root_id, true);
        if !q_low.is_empty() {
            let name_low = f.name.to_ascii_lowercase();
            let disp_low = display_file_name(&f.name).to_ascii_lowercase();
            let path_low = annotated_path.to_ascii_lowercase();
            if !name_low.contains(&q_low)
                && !disp_low.contains(&q_low)
                && !path_low.contains(&q_low)
            {
                continue;
            }
        }
        let descendant_count = if f.is_folder() {
            files
                .descendents(f.id)
                .into_iter()
                .filter(|c| {
                    !crate::shell::ws_compat::is_attachment_hidden_in(files, local_att, c.id)
                })
                .count()
        } else {
            0
        };
        let line2 = if archived_ancestor.is_some() {
            if f.is_folder() {
                format!("{annotated_path} · {}", format_item_count(descendant_count))
            } else {
                annotated_path.clone()
            }
        } else if f.is_folder() {
            format!("{annotated_path} · {}", format_item_count(descendant_count))
        } else {
            annotated_path.clone()
        };
        specs.push(ArchivedItemSpec {
            id: f.id,
            name: f.name.clone(),
            is_folder: f.is_folder(),
            last_modified: f.last_modified as i64,
            descendant_count,
            archived_ancestor,
            line2,
            card_crumb: annotated_path,
        });
    }

    specs.sort_by(|a, b| {
        b.last_modified
            .cmp(&a.last_modified)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    specs
}

fn group_archive_specs(
    specs: Vec<ArchivedItemSpec>, now: chrono::DateTime<Local>,
) -> Vec<(String, Vec<ArchivedItemSpec>)> {
    let mut map: BTreeMap<(u8, i32, u32), (String, Vec<ArchivedItemSpec>)> = BTreeMap::new();
    for sp in specs {
        let key = archive_date_bucket(sp.last_modified, now);
        map.entry(key.sort_rank())
            .or_insert_with(|| (key.label(), Vec::new()))
            .1
            .push(sp);
    }
    map.into_values().collect()
}

/// Partition a batch of selected archived IDs into `(unarchive_in_place, restore_to_home)`.
/// Any item whose nearest archived ancestor is NOT also being restored is moved to Home
/// so it never stays hidden inside an archived folder.
fn partition_archive_restore_batch(
    files: &impl FilesExt, local_archived: &BTreeSet<Uuid>, ids: &[Uuid],
) -> (Vec<Uuid>, Vec<Uuid>) {
    let id_set: HashSet<Uuid> = ids.iter().copied().collect();
    let mut in_place = Vec::new();
    let mut to_home = Vec::new();
    for &id in ids {
        match archived_ancestor_in(files, local_archived, id) {
            Some(anc) if !id_set.contains(&anc) => to_home.push(id),
            _ => in_place.push(id),
        }
    }
    (in_place, to_home)
}

#[allow(clippy::too_many_arguments)]
fn show_archive_browse(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    root_id: Uuid, scoped_folder: Option<Uuid>, state: &mut SearchState, queue: &mut Vec<Action>,
) {
    // Esc clears archive search query first, otherwise clears multi-select.
    if app.modal.is_none()
        && !app.command_palette.open
        && (!state.query.is_empty() || !app.folder_view.archive_selected.is_empty())
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        if !state.query.is_empty() {
            state.query.clear();
        } else {
            app.folder_view.clear_archive_selection();
        }
    }

    let query = state.query.trim().to_string();
    let cached = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let now = Local::now();
        let today = now.date_naive();
        let key = (browse_state_fingerprint(app, ready), scoped_folder, query.clone(), today);
        if let Some(hit) = app.folder_view.archive_cache.as_ref().filter(|c| c.key == key) {
            Arc::clone(hit)
        } else {
            let files = ready.workspace.files.read().unwrap();
            let local_colors = &app.settings.local_file_colors;
            let specs = collect_archive_specs(
                &*files,
                &app.settings.local_archived,
                &app.settings.local_attachment_folders,
                root_id,
                scoped_folder,
                &query,
            );
            let grouped_specs = if scoped_folder.is_some() {
                if specs.is_empty() {
                    Vec::new()
                } else {
                    vec![(String::new(), specs)]
                }
            } else {
                group_archive_specs(specs, now)
            };

            let mut grouped = Vec::with_capacity(grouped_specs.len());
            let mut ex_map = HashMap::new();
            let mut flat = Vec::new();
            for (label, list) in grouped_specs {
                let mut entries = Vec::with_capacity(list.len());
                for sp in list {
                    flat.push(sp.id);
                    let f_opt = files.get_by_id(sp.id);
                    let entry = FolderEntry {
                        id: sp.id,
                        name: sp.name,
                        is_folder: sp.is_folder,
                        last_modified: sp.last_modified,
                        pinned: false,
                        shared: f_opt.is_some_and(|f| !f.shares.is_empty()),
                        child_count: sp.descendant_count,
                        effective_color: ds::effective_file_color(&*files, local_colors, sp.id),
                        explicit_color: f_opt.and_then(|f| ds::own_file_color(f, local_colors)),
                        inherited_from: ds::inherited_color_source_name(&*files, local_colors, sp.id),
                    };
                    ex_map.insert(
                        sp.id,
                        CardExtra {
                            crumb: sp.card_crumb,
                            archived: true,
                            archived_ancestor: sp.archived_ancestor,
                            line2: Some(sp.line2),
                            ..Default::default()
                        },
                    );
                    entries.push(entry);
                }
                grouped.push((label, entries));
            }
            let built = Arc::new(CachedArchiveBrowse {
                key,
                grouped,
                extras: ex_map,
                flat_ids: flat,
            });
            app.folder_view.archive_cache = Some(Arc::clone(&built));
            built
        }
    };
    let grouped_entries = &cached.grouped;
    let extras = &cached.extras;
    let flat_ids = &cached.flat_ids;

    // Drop any selected IDs that are no longer visible in Archive.
    let visible_set: HashSet<Uuid> = flat_ids.iter().copied().collect();
    app.folder_view
        .archive_selected
        .retain(|id| visible_set.contains(id));

    let layout = app.folder_view.archive_layout;
    let has_selection = !app.folder_view.archive_selected.is_empty();
    let anchor_cx = stable_content_center_x(ui.ctx());
    let (h_pad, inner_w) = folder_column_metrics(anchor_cx, rect, editor_column_max_w(app));

    let _ = place_at(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(rect.width());
        ScrollView::vertical(
            &ds.cs,
            ds.el(),
            Id::unique(("archive_browse_scroll", scoped_folder)),
        )
        .extent(Extent::Fixed(rect.height()))
        .cross(rect.width())
        .ground(ds.cs.neutral.app_bg())
        .edges(Edge::ChromeRuled, Edge::Open)
        .show(ui, |ui, port| {
            ui.set_width(rect.width());
            ui.horizontal(|ui| {
                ui.add_space(h_pad);
                ui.vertical(|ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(8.0);

                    if grouped_entries.is_empty() {
                        paint_empty_archive(ui, ds, inner_w, &query, scoped_folder.is_some());
                        return;
                    }

                    for (gi, (label, items)) in grouped_entries.iter().enumerate() {
                        if !label.is_empty() {
                            match layout {
                                FolderLayout::List => {
                                    paint_journal_group_header(ui, ds, inner_w, label, gi > 0);
                                }
                                FolderLayout::Grid => {
                                    if gi > 0 {
                                        ui.add_space(16.0);
                                    }
                                    paint_bucket_heading(ui, ds, inner_w, label, None);
                                    ui.add_space(10.0);
                                }
                            }
                        }
                        match layout {
                            FolderLayout::List => {
                                paint_file_list(
                                    app,
                                    ui,
                                    port,
                                    global_ds,
                                    ds,
                                    inner_w,
                                    items,
                                    Some(extras),
                                    ListStyle::Archive,
                                    Some(flat_ids),
                                    queue,
                                );
                            }
                            FolderLayout::Grid => {
                                paint_card_grid(
                                    app,
                                    ui,
                                    port,
                                    global_ds,
                                    ds,
                                    inner_w,
                                    items,
                                    Some(extras),
                                    Some(flat_ids),
                                    queue,
                                );
                            }
                        }
                    }

                    // Bottom clearance so the floating triage pill never obscures the last row.
                    ui.add_space(if has_selection { 84.0 } else { 32.0 });
                });
            });
        });
    });

    if has_selection {
        paint_archive_triage_pill(app, ui, ds, rect, flat_ids, queue);
    }
}

fn paint_empty_archive(
    ui: &mut Ui, ds: &DesktopDs, width: f32, query: &str, inside_folder: bool,
) {
    ui.add_space(56.0);
    ui.vertical_centered(|ui| {
        ui.set_width(width);
        let (ir, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
        paint_icon_centered(
            ui.painter(),
            ir.center(),
            phosphor::ARCHIVE,
            26.0,
            ds.el().icon_style,
            ds.cs.muted_text,
        );
        ui.add_space(10.0);
        let title = if !query.is_empty() {
            format!("No archived matches for “{query}”")
        } else if inside_folder {
            "This archived folder is empty".into()
        } else {
            "Archive is empty".into()
        };
        paint_role(ui, &ds.cs, TextRole::Heading, Ink::Primary, None, &title, width, 2);
        if query.is_empty() && !inside_folder {
            ui.add_space(4.0);
            paint_role(
                ui,
                &ds.cs,
                TextRole::Ui,
                Ink::Tertiary,
                None,
                "Archived files and folders stay out of your way until you restore or permanently delete them.",
                width.min(360.0),
                2,
            );
        }
    });
}

/// Minimal floating contextual triage pill (`N selected | Restore | Delete permanently | ×`)
/// pinned cleanly at the bottom of the Archive stage when 1+ items are selected.
fn paint_archive_triage_pill(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, bounds: Rect, flat_ids: &[Uuid],
    queue: &mut Vec<Action>,
) {
    let selected_ids: Vec<Uuid> = flat_ids
        .iter()
        .copied()
        .filter(|id| app.folder_view.archive_selected.contains(id))
        .collect();
    if selected_ids.is_empty() {
        return;
    }

    let count_lbl = format!("{} selected", selected_ids.len());
    let (_, cm) = prepare_custom(
        ui.ctx(),
        &count_lbl,
        12.5,
        16.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        120.0,
        1,
        false,
        false,
    );
    let restore_btn = Button::ghost(&ds.cs, "Restore")
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Chrome)
        .icon(phosphor::ARROW_COUNTER_CLOCKWISE)
        .id(ui.make_persistent_id("arch_triage_restore"));
    let del_btn = Button::ghost(&ds.cs, "Delete permanently")
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Chrome)
        .danger()
        .icon(phosphor::TRASH)
        .id(ui.make_persistent_id("arch_triage_delete"));
    let clear_btn = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::X)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Chrome)
        .id(ui.make_persistent_id("arch_triage_clear"));

    let r_sz = restore_btn.measure_size(ui);
    let d_sz = del_btn.measure_size(ui);
    let c_sz = clear_btn.measure_size(ui);
    let btn_h = ButtonSize::Compact.height();
    let pill_h = 40.0;
    let pad_x = 14.0;
    let sep_space = 16.0;
    let gap = 4.0;
    let pill_w = (pad_x + cm.box_rect.width() + sep_space + r_sz.x + gap + d_sz.x + gap + c_sz.x + 8.0)
        .min((bounds.width() - 24.0).max(200.0));

    let pill_left =
        stable_centered_column_x(stable_content_center_x(ui.ctx()), bounds, pill_w, 12.0);
    let pill_r = Rect::from_center_size(
        pos2(pill_left + pill_w * 0.5, bounds.bottom() - 20.0 - pill_h * 0.5),
        vec2(pill_w, pill_h),
    );
    let el = ds.el();
    let rad = 12.0;
    let corners = CornerRadius::same(rad as u8);
    ui.painter()
        .add(el.surface.overlay_shadow_shape(pill_r, rad, &ds.cs));
    ui.painter()
        .rect_filled(pill_r, corners, el.surface.card_fill(&ds.cs));
    let stroke = el.overlay_stroke(&ds.cs);
    if stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(pill_r, corners, stroke, egui::StrokeKind::Inside);
    }

    let cy = pill_r.center().y;
    let mut x = pill_r.left() + pad_x;
    let (csh, cm2) = prepare_custom(
        ui.ctx(),
        &count_lbl,
        12.5,
        16.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        120.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), csh, cm2, x, cy + cm2.ascender_h * 0.5);
    x += cm2.box_rect.width() + sep_space * 0.5;
    ui.painter().vline(
        x,
        (cy - 8.0)..=(cy + 8.0),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );
    x += sep_space * 0.5;

    let res_r = Rect::from_center_size(pos2(x + r_sz.x * 0.5, cy), vec2(r_sz.x, btn_h));
    if activated(&restore_btn.show_in(ui, res_r)) {
        if let Some(ready) = app.session.ready() {
            let files = ready.workspace.files.read().unwrap();
            let (in_place, to_home) = partition_archive_restore_batch(
                &*files,
                &app.settings.local_archived,
                &selected_ids,
            );
            if !in_place.is_empty() {
                queue.push(A::UnarchiveFiles(in_place));
            }
            if !to_home.is_empty() {
                queue.push(A::RestoreToHome(to_home));
            }
        }
        app.folder_view.clear_archive_selection();
    }
    x = res_r.right() + gap;

    let del_r = Rect::from_center_size(pos2(x + d_sz.x * 0.5, cy), vec2(d_sz.x, btn_h));
    if activated(&del_btn.show_in(ui, del_r)) {
        queue.push(A::OpenDelete(selected_ids));
    }
    x = del_r.right() + gap;

    let clr_r = Rect::from_center_size(pos2(x + c_sz.x * 0.5, cy), vec2(c_sz.x, btn_h));
    let clr_resp = clear_btn.show_in(ui, clr_r);
    ds::show_tooltip(ui.ctx(), ds, &clr_resp, "Clear selection", Some("Esc"));
    if activated(&clr_resp) {
        app.folder_view.clear_archive_selection();
    }
}

/// Calm `A3-3` journal group header: hairline separator ONLY between groups
/// (`show_top_divider = true` for groups after the first), zero underline under
/// the kicker text, zero dividers between rows inside a group.
fn paint_journal_group_header(
    ui: &mut Ui, ds: &DesktopDs, width: f32, label: &str, show_top_divider: bool,
) {
    if show_top_divider {
        ui.add_space(16.0);
        let (hr, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
        ui.painter().hline(
            (hr.left() + 12.0)..=(hr.right() - 12.0),
            hr.center().y,
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
        ui.add_space(16.0);
    } else {
        ui.add_space(6.0);
    }
    let (r, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    let upper = label.to_ascii_uppercase();
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &upper,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.muted_text,
        (width - 24.0).max(40.0),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, r.left() + 12.0, r.center().y + m.ascender_h * 0.5);
    ui.add_space(4.0);
}

// ---------------------------------------------------------------------------
// Mixed Search (M3): Matching Folder Chips + Deduplicated Ranked File Feed
// + Zero Preview Until `↓` → Live Split Preview
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct MixedFolderHit {
    id: Uuid,
    name: String,
    parent_path: String,
}

#[derive(Clone, Debug)]
struct MixedFileHit {
    id: Uuid,
    name: String,
    parent_path: String,
    snippets: Vec<SnippetHit>,
    last_modified: i64,
}

#[derive(Clone)]
enum FlatSearchTarget {
    Folder(Uuid),
    File { id: Uuid, range: Option<Range<usize>> },
}

fn partition_by_scope(
    folders: Vec<MixedFolderHit>, files: Vec<MixedFileHit>, in_scope: impl Fn(Uuid) -> bool,
) -> (Vec<MixedFolderHit>, Vec<MixedFileHit>, Vec<MixedFolderHit>, Vec<MixedFileHit>) {
    let (in_folders, out_folders): (Vec<_>, Vec<_>) =
        folders.into_iter().partition(|f| in_scope(f.id));
    let (in_files, out_files): (Vec<_>, Vec<_>) =
        files.into_iter().partition(|f| in_scope(f.id));
    (in_folders, in_files, out_folders, out_files)
}

fn paint_scope_divider(ui: &mut Ui, ds: &DesktopDs, width: f32, label: &str) {
    ui.add_space(6.0);
    let (r, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let cy = r.center().y;
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.muted_text,
        (width - 48.0).max(60.0),
        1,
        false,
        false,
    );
    let pill_w = m.box_rect.width() + 18.0;
    let pill_r = Rect::from_center_size(pos2(r.center().x, cy), vec2(pill_w, 20.0));
    let line_col = ds.cs.neutral.border_subtle();
    if pill_r.left() > r.left() + 8.0 {
        ui.painter().hline(r.left()..=(pill_r.left() - 8.0), cy, Stroke::new(1.0, line_col));
    }
    if pill_r.right() < r.right() - 8.0 {
        ui.painter().hline((pill_r.right() + 8.0)..=r.right(), cy, Stroke::new(1.0, line_col));
    }
    ui.painter()
        .rect_filled(pill_r, CornerRadius::same(10), ds.cs.neutral.subtle_bg());
    ui.painter().rect_stroke(
        pill_r,
        CornerRadius::same(10),
        Stroke::new(1.0, line_col),
        egui::StrokeKind::Inside,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        pill_r.center().x - m.box_rect.width() * 0.5,
        cy + m.ascender_h * 0.5,
    );
    ui.add_space(2.0);
}

#[allow(clippy::too_many_arguments)]
fn show_mixed_search_stage(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    search_edit_id: Id, search_submitted: bool, state: &mut SearchState, root_id: Uuid,
    folder_id: Uuid, folder_title: &str, queue: &mut Vec<Action>,
) {
    let query = state.query.trim().to_string();
    let is_scoped = crate::shell::ws_compat::browse_mode_of(state) == BrowseMode::Folder
        && folder_id != root_id
        && !app.folder_view.scope_cleared;

    // Always search the full vault; when in a subfolder with its scope chip active,
    // rank in-folder matches strictly above out-of-folder matches with a clear divider.
    sync_mixed_search(app, ui.ctx(), &query, "");

    // Collect interleaved & deduplicated title + content hits
    let (all_folders, all_files) = collect_mixed_hits(app, &query);
    let (in_folders, in_files, out_folders, out_files) = if is_scoped {
        let in_scope_ids: HashSet<Uuid> = app
            .session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                let mut set = HashSet::new();
                for f in all_folders.iter().map(|h| h.id).chain(all_files.iter().map(|h| h.id)) {
                    if f == folder_id || files.ancestors(f).contains(&folder_id) {
                        set.insert(f);
                    }
                }
                set
            })
            .unwrap_or_default();
        partition_by_scope(all_folders, all_files, |id| in_scope_ids.contains(&id))
    } else {
        (all_folders, all_files, Vec::new(), Vec::new())
    };

    // Build flat keyboard selection list strictly in display order:
    // In-folder matches first, then Elsewhere matches below the divider.
    let mut flat: Vec<FlatSearchTarget> = Vec::new();
    for (folders, files) in [(&in_folders, &in_files), (&out_folders, &out_files)] {
        for fh in folders {
            flat.push(FlatSearchTarget::Folder(fh.id));
        }
        for f in files {
            let first_range = f.snippets.first().map(|s| s.range.clone());
            flat.push(FlatSearchTarget::File { id: f.id, range: first_range });
            if app.folder_view.expanded_snippets.contains(&f.id) {
                for s in f.snippets.iter().skip(1) {
                    flat.push(FlatSearchTarget::File { id: f.id, range: Some(s.range.clone()) });
                }
            }
        }
    }

    if !flat.is_empty() && app.folder_view.selected_idx >= flat.len() {
        app.folder_view.selected_idx = flat.len() - 1;
    }

    // Keyboard navigation when palette/modals/popups/sidebar are not holding focus.
    // `search_submitted` captures Enter already consumed by the search TextInput so
    // the very first Return opens the top/highlighted result immediately.
    if app.modal.is_none()
        && !app.command_palette.open
        && !app.sidebar_focused
        && app.inline_rename.is_none()
        && !ds::is_any_popup_open(ui.ctx())
    {
        let down = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
        let cmd_enter = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let enter = search_submitted
            || (!cmd_enter && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)));
        let esc = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

        if down && !flat.is_empty() {
            if !app.folder_view.preview_active {
                app.folder_view.preview_active = true;
                app.folder_view.selected_idx = 0;
            } else {
                app.folder_view.selected_idx = (app.folder_view.selected_idx + 1) % flat.len();
            }
            app.folder_view.search_reveal = true;
        } else if up && !flat.is_empty() {
            if !app.folder_view.preview_active {
                app.folder_view.preview_active = true;
                app.folder_view.selected_idx = flat.len() - 1;
            } else {
                app.folder_view.selected_idx =
                    (app.folder_view.selected_idx + flat.len() - 1) % flat.len();
            }
            app.folder_view.search_reveal = true;
        } else if (enter || cmd_enter) && !flat.is_empty() {
            let idx = if app.folder_view.preview_active { app.folder_view.selected_idx } else { 0 };
            if let Some(target) = flat.get(idx) {
                activate_search_target(target, cmd_enter, state, app, queue);
                return;
            }
        } else if esc {
            if app.folder_view.preview_active {
                app.folder_view.preview_active = false;
                ui.memory_mut(|m| m.request_focus(search_edit_id));
            } else {
                state.query.clear();
                app.folder_view.reset_search_ui();
            }
            return;
        }
    }

    // Emit `CommandScope` for the currently highlighted search hit so `⌘K` acts on it!
    if app.folder_view.preview_active {
        if let Some(target) = flat.get(app.folder_view.selected_idx) {
            let (tid, is_folder) = match target {
                FlatSearchTarget::Folder(id) => (*id, true),
                FlatSearchTarget::File { id, .. } => (*id, false),
            };
            let title = app
                .session
                .ready()
                .and_then(|r| r.workspace.files.read().unwrap().get_by_id(tid).map(|f| f.name.clone()))
                .unwrap_or_else(|| "Selected Result".into());
            let pinned = is_pinned_item(app, tid);
            let is_note = !is_folder && DocType::from_name(&title) == DocType::Markdown;
            let mut cmds = file_lifecycle_commands(
                tid,
                &title,
                is_folder,
                false,
                is_note,
                pinned,
                true,
                false,
                None,
                app.is_beta(),
            );
            if !is_folder {
                cmds.insert(
                    0,
                    Command::new(
                        CommandId::FileOpenNewTab,
                        "Open in New Tab",
                        Some(phosphor::APP_WINDOW),
                        false,
                        "open new tab",
                        A::OpenFileNewTab(tid),
                    ),
                );
                cmds.insert(
                    0,
                    Command::new(
                        CommandId::FileOpen,
                        "Open",
                        Some(phosphor::ARROW_SQUARE_OUT),
                        true,
                        "open file",
                        A::OpenFile(tid),
                    ),
                );
            }
            app.command_scopes.push_inner(CommandScope {
                title: format!("Result · {}", display_file_name(&title)),
                tag: "Search Result".to_string(),
                commands: cmds,
            });
        }
    }

    let show_split = app.folder_view.preview_active && !flat.is_empty() && rect.width() >= 560.0;
    let (list_rect, preview_rect) = if show_split {
        let split_x = rect.left() + (rect.width() * 0.48).round();
        (
            Rect::from_min_max(rect.min, pos2(split_x, rect.bottom())),
            Some(Rect::from_min_max(pos2(split_x, rect.top()), rect.max)),
        )
    } else {
        (rect, None)
    };

    // Sync live preview pane target when split is open
    if show_split {
        if let Some(target) = flat.get(app.folder_view.selected_idx) {
            match target {
                FlatSearchTarget::File { id, range } => {
                    if let Some(r) = app.session.ready_mut() {
                        crate::shell::ws_compat::set_preview_with_range(
                            &mut r.workspace,
                            Some((*id, range.clone())),
                        );
                    }
                }
                FlatSearchTarget::Folder(_) => {
                    if let Some(r) = app.session.ready_mut() {
                        r.workspace.set_preview(None);
                    }
                }
            }
        }
    }

    let mut activate_now: Option<(FlatSearchTarget, bool)> = None;
    let mut flat_cursor = 0usize;

    // Quiet escape hatch: collect archived matches by name/path while keeping
    // active search results strictly free of archived items by default.
    let (archived_match_entries, archived_match_extras) = {
        app.session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                let local_colors = &app.settings.local_file_colors;
                let specs = collect_archive_specs(
                    &*files,
                    &app.settings.local_archived,
                    &app.settings.local_attachment_folders,
                    root_id,
                    None,
                    &query,
                );
                let mut entries = Vec::with_capacity(specs.len());
                let mut ex_map = HashMap::new();
                for sp in specs {
                    let f_opt = files.get_by_id(sp.id);
                    entries.push(FolderEntry {
                        id: sp.id,
                        name: sp.name,
                        is_folder: sp.is_folder,
                        last_modified: sp.last_modified,
                        pinned: false,
                        shared: f_opt.is_some_and(|f| !f.shares.is_empty()),
                        child_count: sp.descendant_count,
                        effective_color: ds::effective_file_color(&*files, local_colors, sp.id),
                        explicit_color: f_opt.and_then(|f| ds::own_file_color(f, local_colors)),
                        inherited_from: ds::inherited_color_source_name(&*files, local_colors, sp.id),
                    });
                    ex_map.insert(
                        sp.id,
                        CardExtra {
                            crumb: sp.card_crumb,
                            archived: true,
                            archived_ancestor: sp.archived_ancestor,
                            line2: Some(sp.line2),
                            ..Default::default()
                        },
                    );
                }
                (entries, ex_map)
            })
            .unwrap_or_default()
    };

    // ── Left (or full-width) Results Column ──
    let _ = place_at(ui, list_rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(list_rect.width());
        ScrollView::vertical(&ds.cs, ds.el(), Id::unique("mixed_search_results_scroll"))
            .extent(Extent::Fixed(list_rect.height()))
            .cross(list_rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::ChromeRuled, Edge::Open)
            .keyboard_nav(false)
            .show(ui, |ui, port| {
                ui.set_width(list_rect.width());
                let (h_pad, inner_w) = if show_split {
                    (14.0, (list_rect.width() - 28.0).max(140.0))
                } else {
                    folder_column_metrics(
                        stable_content_center_x(ui.ctx()),
                        list_rect,
                        editor_column_max_w(app),
                    )
                };

                ui.horizontal(|ui| {
                    ui.add_space(h_pad);
                    ui.vertical(|ui| {
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 8.0);
                        ui.add_space(6.0);

                        let any_in = !in_folders.is_empty() || !in_files.is_empty();
                        let any_out = !out_folders.is_empty() || !out_files.is_empty();
                        if !any_in && !any_out {
                            paint_search_miss(ui, ds, inner_w, &query);
                            if !archived_match_entries.is_empty() {
                                ui.add_space(16.0);
                                paint_search_archived_escape_hatch(
                                    app,
                                    ui,
                                    port,
                                    global_ds,
                                    ds,
                                    inner_w,
                                    &query,
                                    &archived_match_entries,
                                    &archived_match_extras,
                                    queue,
                                );
                            }
                            return;
                        }

                        let right_hint = if show_split {
                            "↑↓ preview · ⏎ open"
                        } else {
                            "Press ↓ to preview"
                        };

                        if any_in {
                            let scope_tag = if is_scoped { Some(folder_title) } else { None };
                            paint_search_result_group(
                                app,
                                ui,
                                port,
                                global_ds,
                                ds,
                                inner_w,
                                &query,
                                &in_folders,
                                &in_files,
                                scope_tag,
                                Some(right_hint),
                                show_split,
                                &mut flat_cursor,
                                &mut activate_now,
                                "in",
                            );
                        } else if is_scoped && any_out {
                            let (mr, _) = ui.allocate_exact_size(vec2(inner_w, 26.0), Sense::hover());
                            let msg = format!("No matches in {folder_title}");
                            let (sh, m) = prepare_custom(
                                ui.ctx(),
                                &msg,
                                12.0,
                                16.0,
                                Weight::Regular,
                                ds.cs.muted_text,
                                inner_w,
                                1,
                                false,
                                false,
                            );
                            paint_on_baseline(ui.painter(), sh, m, mr.left() + 2.0, mr.center().y + m.ascender_h * 0.5);
                        }

                        if is_scoped && any_out {
                            let out_total = out_folders.len() + out_files.len();
                            paint_scope_divider(
                                ui,
                                ds,
                                inner_w,
                                &format!("ELSEWHERE IN LOCKBOOK · {out_total}"),
                            );
                            paint_search_result_group(
                                app,
                                ui,
                                port,
                                global_ds,
                                ds,
                                inner_w,
                                &query,
                                &out_folders,
                                &out_files,
                                None,
                                if any_in { None } else { Some(right_hint) },
                                show_split,
                                &mut flat_cursor,
                                &mut activate_now,
                                "out",
                            );
                        }

                        if !archived_match_entries.is_empty() {
                            ui.add_space(10.0);
                            paint_search_archived_escape_hatch(
                                app,
                                ui,
                                port,
                                global_ds,
                                ds,
                                inner_w,
                                &query,
                                &archived_match_entries,
                                &archived_match_extras,
                                queue,
                            );
                        }

                        ui.add_space(16.0);
                    });
                });
            });
    });

    // ── Right Live Preview Column (only after `↓` or row click!) ──
    if let Some(prev_r) = preview_rect {
        ui.painter().vline(
            prev_r.left(),
            prev_r.top()..=prev_r.bottom(),
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
        ui.painter()
            .rect_filled(prev_r, 0.0, ds.cs.neutral.subtle_bg());

        if let Some(target) = flat.get(app.folder_view.selected_idx).cloned() {
            match target {
                FlatSearchTarget::Folder(fid) => {
                    paint_folder_mini_preview(app, ui, global_ds, ds, prev_r, fid, &mut activate_now);
                }
                FlatSearchTarget::File { id, range } => {
                    let head_r = Rect::from_min_size(prev_r.min, vec2(prev_r.width(), 34.0));
                    let content_r = Rect::from_min_max(pos2(prev_r.left(), head_r.bottom()), prev_r.max);
                    let (crumb, preview_color) = app
                        .session
                        .ready()
                        .map(|r| {
                            let files = r.workspace.files.read().unwrap();
                            let c = files
                                .get_by_id(id)
                                .map(|f| parent_crumb_label(&files, f.parent, root_id))
                                .unwrap_or_default();
                            let col = ds::effective_file_color(
                                &*files,
                                &app.settings.local_file_colors,
                                id,
                            );
                            (c, col)
                        })
                        .unwrap_or_default();
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        &crumb,
                        11.5,
                        15.0,
                        Weight::Regular,
                        ds.cs.muted_text,
                        (head_r.width() - 96.0).max(40.0),
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        head_r.left() + 14.0,
                        head_r.center().y + m.ascender_h * 0.5,
                    );
                    let open_btn = Button::secondary(&ds.cs, "Open ⏎")
                        .style(ds.btn)
                        .size(ButtonSize::Compact)
                        .ground(SurfaceGround::Chrome)
                        .id(ui.make_persistent_id("search_preview_open_btn"));
                    let open_sz = open_btn.measure_size(ui);
                    let open_w = open_sz.x.max(72.0);
                    let open_h = open_sz.y.max(24.0);
                    let open_r = Rect::from_center_size(
                        pos2(head_r.right() - 10.0 - open_w * 0.5, head_r.center().y),
                        vec2(open_w, open_h),
                    );
                    let oresp = open_btn.show_in(ui, open_r);
                    if activated(&oresp) {
                        activate_now = Some((FlatSearchTarget::File { id, range }, false));
                    }
                    ui.painter().hline(
                        head_r.left()..=head_r.right(),
                        head_r.bottom() - 0.5,
                        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                    );
                    if let Some(r) = app.session.ready_mut() {
                        let saved = preview_color.map(|c| {
                            let s = ui.ctx().get_lb_theme();
                            ui.ctx()
                                .set_lb_theme(s.with_accent(ds::palette_from_file_color(c)));
                            s
                        });
                        let _ = place_at(ui, content_r, Layout::top_down(Align::Min), |ui| {
                            crate::shell::ws_compat::show_preview_pane(&mut r.workspace, ui);
                        });
                        if let Some(s) = saved {
                            ui.ctx().set_lb_theme(s);
                        }
                    }
                }
            }
        }
    }

    if let Some((target, new_tab)) = activate_now {
        activate_search_target(&target, new_tab, state, app, queue);
    }
    let _ = folder_id;
}

fn paint_folder_mini_preview(
    app: &ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect, fid: Uuid,
    activate_now: &mut Option<(FlatSearchTarget, bool)>,
) {
    let (name, kids) = app
        .session
        .ready()
        .map(|r| {
            let files = r.workspace.files.read().unwrap();
            let local = &app.settings.local_file_colors;
            let name = files
                .get_by_id(fid)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "Folder".into());
            let local_hidden = crate::shell::ws_compat::local_hidden_set(
                &files,
                &app.settings.local_attachment_folders,
            );
            let mut kids: Vec<(Uuid, String, bool, Option<FileColor>)> = files
                .children(fid)
                .into_iter()
                .filter(|f| {
                    !files.is_hidden(f.id)
                        && !local_hidden.contains(&f.id)
                        && !app.is_effectively_archived(&*files, f.id)
                })
                .map(|f| {
                    (
                        f.id,
                        f.name.clone(),
                        f.is_folder(),
                        ds::effective_file_color(&*files, local, f.id),
                    )
                })
                .collect();
            kids.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase())));
            kids.truncate(14);
            (name, kids)
        })
        .unwrap_or_default();

    let pad = 16.0;
    let inner = rect.shrink2(vec2(pad, 14.0));
    let _ = place_at(ui, inner, Layout::top_down(Align::Min), |ui| {
        ui.set_width(inner.width());
        ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
        ui.horizontal(|ui| {
            paint_role(ui, &ds.cs, TextRole::Heading, Ink::Primary, None, &name, inner.width() - 96.0, 1);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let resp = Button::secondary(&ds.cs, "Open ⏎")
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Chrome)
                    .id(ui.make_persistent_id(("preview_open_folder", fid)))
                    .show(ui);
                if activated(&resp) {
                    *activate_now = Some((FlatSearchTarget::Folder(fid), false));
                }
            });
        });
        paint_role(
            ui,
            &ds.cs,
            TextRole::Caption,
            Ink::Tertiary,
            None,
            "Press Return to move this tab’s working directory here.",
            inner.width(),
            2,
        );
        ui.add_space(4.0);
        if kids.is_empty() {
            paint_role(ui, &ds.cs, TextRole::Ui, Ink::Tertiary, None, "Empty folder", inner.width(), 1);
        } else {
            for (kid, kname, kfolder, kcolor) in kids {
                let (rr, _) = ui.allocate_exact_size(vec2(inner.width(), 24.0), Sense::hover());
                let icon = ds::file_icon_for(&kname, kfolder, false);
                let icon_center = pos2(rr.left() + 11.0, rr.center().y);
                let kid_ds = global_ds.with_file_color(kcolor);
                paint_vault_icon(
                    ui,
                    icon_center,
                    14.5,
                    icon,
                    ds.el(),
                    &kid_ds.cs,
                    false,
                    None,
                );
                if !kfolder {
                    let badge = app
                        .session
                        .ready()
                        .map_or(ThreadBadge::None, |r| r.workspace.thread_badge(kid));
                    if badge != ThreadBadge::None {
                        paint_thread_badge_dot(
                            ui,
                            icon_center,
                            14.5,
                            badge,
                            ds.cs.neutral.app_bg(),
                            &ds.cs,
                        );
                    }
                }
                let (sh, m) = prepare_custom(
                    ui.ctx(),
                    if kfolder { &kname } else { display_file_name(&kname) },
                    12.0,
                    16.0,
                    Weight::Regular,
                    ds.cs.neutral.text_high(),
                    inner.width() - 28.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(ui.painter(), sh, m, rr.left() + 24.0, rr.center().y + m.ascender_h * 0.5);
            }
        }
    });
}

fn activate_search_target(
    target: &FlatSearchTarget, new_tab: bool, state: &mut SearchState, app: &mut ShellApp,
    queue: &mut Vec<Action>,
) {
    match target {
        FlatSearchTarget::Folder(fid) => {
            if new_tab {
                queue.push(A::OpenFolderNewTab(*fid));
            } else {
                let path = app
                    .session
                    .ready()
                    .map(|r| {
                        let files = r.workspace.files.read().unwrap();
                        if *fid == files.root().id { String::new() } else { files.path(*fid) }
                    })
                    .unwrap_or_default();
                state.scope_path =
                    crate::shell::ws_compat::encode_browse_scope(BrowseMode::Folder, &path);
                state.query.clear();
                app.folder_view.reset_search_ui();
            }
        }
        FlatSearchTarget::File { id, range } => {
            if let Some(range) = range {
                queue.push(A::OpenFileAtRange { id: *id, range: range.clone(), new_tab });
            } else if new_tab {
                queue.push(A::OpenFileNewTab(*id));
            } else {
                queue.push(A::OpenFile(*id));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_search_result_group(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    inner_w: f32, query: &str, folder_hits: &[MixedFolderHit], file_hits: &[MixedFileHit],
    scope_label: Option<&str>, right_hint: Option<&str>, show_split: bool,
    flat_cursor: &mut usize, activate_now: &mut Option<(FlatSearchTarget, bool)>, salt: &str,
) {
    let eff_colors: HashMap<Uuid, Option<FileColor>> = app
        .session
        .ready()
        .map(|r| {
            let files = r.workspace.files.read().unwrap();
            let local = &app.settings.local_file_colors;
            folder_hits
                .iter()
                .map(|fh| fh.id)
                .chain(file_hits.iter().map(|f| f.id))
                .map(|id| (id, ds::effective_file_color(&*files, local, id)))
                .collect()
        })
        .unwrap_or_default();
    // 1) Matching Folder Chips
    if !folder_hits.is_empty() {
        let heading = match scope_label {
            Some(sc) => format!("Folders in {sc}"),
            None => "Matching Folders".to_string(),
        };
        paint_bucket_heading(ui, ds, inner_w, &heading, Some("Click or ⏎ to open folder"));
        let chip_h = 30.0;
        let gap = 6.0;
        let mut x = ui.cursor().left();
        let mut y = ui.cursor().top();
        let start_y = y;
        let mut line_h = chip_h;
        let row_left = x;

        for fh in folder_hits {
            let my_idx = *flat_cursor;
            *flat_cursor += 1;
            let selected = show_split && app.folder_view.selected_idx == my_idx;

            let (_, nm) = prepare_custom(
                ui.ctx(),
                &fh.name,
                12.0,
                16.0,
                Weight::Strong,
                ds.cs.neutral.text_high(),
                180.0,
                1,
                false,
                false,
            );
            let w = (36.0 + nm.box_rect.width() + 12.0).min(inner_w);
            if x > row_left && x + w > row_left + inner_w {
                x = row_left;
                y += chip_h + gap;
            }
            let r = Rect::from_min_size(pos2(x, y), vec2(w, chip_h));
            if selected && app.folder_view.search_reveal {
                port.reveal(r);
                app.folder_view.search_reveal = false;
            }
            let resp = ui.interact(r, ui.scope_id().with(("sfchip", salt, fh.id)), Sense::click());
            let fill = if selected {
                ds.cs.accent().subtle_bg()
            } else if resp.hovered() {
                ds.cs.neutral.ui_bg_hover()
            } else {
                ds.cs.neutral.subtle_bg()
            };
            let stroke = if selected {
                ds.cs.accent().border()
            } else {
                ds.cs.neutral.border_subtle()
            };
            ui.painter().rect_filled(r, CornerRadius::same(8), fill);
            ui.painter().rect_stroke(
                r,
                CornerRadius::same(8),
                Stroke::new(1.0, stroke),
                egui::StrokeKind::Inside,
            );
            let fh_ds = global_ds.with_file_color(eff_colors.get(&fh.id).copied().flatten());
            paint_vault_icon(
                ui,
                pos2(r.left() + 17.0, r.center().y),
                15.0,
                FileIcon::Folder,
                ds.el(),
                &fh_ds.cs,
                false,
                None,
            );
            paint_highlighted_text(
                ui,
                ds,
                &fh.name,
                query,
                12.0,
                Weight::Strong,
                ds.cs.neutral.text_high(),
                pos2(r.left() + 30.0, r.center().y),
                w - 38.0,
            );
            if !fh.parent_path.is_empty() {
                ds::show_tooltip(
                    ui.ctx(),
                    ds,
                    &resp,
                    &format!("in {}", fh.parent_path.trim_matches('/')),
                    None,
                );
            }
            if resp.clicked() {
                *activate_now = Some((
                    FlatSearchTarget::Folder(fh.id),
                    ui.input(|i| i.modifiers.command),
                ));
            }
            x += w + gap;
            line_h = y - start_y + chip_h;
        }
        ui.allocate_exact_size(vec2(inner_w, line_h), Sense::hover());
    }

    // 2) Deduplicated Ranked File Feed
    if !file_hits.is_empty() {
        let show_file_heading = salt != "out" || !folder_hits.is_empty();
        if show_file_heading {
            let heading = match scope_label {
                Some(sc) => format!("In {sc} · {}", file_hits.len()),
                None => format!("Files · {}", file_hits.len()),
            };
            paint_bucket_heading(ui, ds, inner_w, &heading, right_hint);
        }

        for f in file_hits {
            let my_idx = *flat_cursor;
            *flat_cursor += 1;
            let selected = show_split && app.folder_view.selected_idx == my_idx;
            let has_snip = !f.snippets.is_empty();
            let extra_count = if has_snip {
                f.snippets.len().saturating_sub(1)
            } else {
                0
            };
            let is_expanded = app.folder_view.expanded_snippets.contains(&f.id);

            let row_h = if has_snip { 50.0 } else { 36.0 };
            let (r, _) = ui.allocate_exact_size(vec2(inner_w, row_h), Sense::hover());
            if selected && app.folder_view.search_reveal {
                port.reveal(r);
                app.folder_view.search_reveal = false;
            }
            let resp = ui.interact(r, ui.scope_id().with(("sfile", salt, f.id)), Sense::click());
            let fill = if selected {
                ds.cs.accent().subtle_bg()
            } else if resp.hovered() {
                ds.cs.neutral.subtle_bg()
            } else {
                Color32::TRANSPARENT
            };
            if fill != Color32::TRANSPARENT {
                ui.painter().rect_filled(r, CornerRadius::same(7), fill);
            }
            if selected {
                ui.painter().rect_stroke(
                    r,
                    CornerRadius::same(7),
                    Stroke::new(1.0, ds.cs.accent().border()),
                    egui::StrokeKind::Inside,
                );
            }

            let icon = ds::file_icon_for(&f.name, false, false);
            let f_ds = global_ds.with_file_color(eff_colors.get(&f.id).copied().flatten());
            // Unified vertical spine across both 1-line and 2-line search results.
            let (icon_sz, icon_cx, tx) = (20.0, r.left() + 20.0, r.left() + 38.0);
            let icon_center = pos2(icon_cx, r.center().y);
            paint_vault_icon(
                ui,
                icon_center,
                icon_sz,
                icon,
                ds.el(),
                &f_ds.cs,
                false,
                None,
            );
            let thread_badge = app
                .session
                .ready()
                .map_or(ThreadBadge::None, |r| r.workspace.thread_badge(f.id));
            if thread_badge != ThreadBadge::None {
                let row_ground =
                    if fill == Color32::TRANSPARENT { ds.cs.neutral.app_bg() } else { fill };
                paint_thread_badge_dot(ui, icon_center, icon_sz, thread_badge, row_ground, &ds.cs);
            }

            // Trailing `+N more` pill + modified time
            let mut right_edge = r.right() - 12.0;
            let mod_s = relative_modified(f.last_modified);
            if !mod_s.is_empty() {
                let (msh, mm) = prepare_custom(
                    ui.ctx(),
                    &mod_s,
                    11.0,
                    14.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    72.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    msh,
                    mm,
                    right_edge - mm.box_rect.width(),
                    r.top() + 20.0,
                );
                right_edge -= mm.box_rect.width() + 8.0;
            }

            let mut toggle_expand = false;
            if extra_count > 0 {
                let lbl = if is_expanded {
                    "Hide".to_string()
                } else {
                    format!("+{extra_count} more")
                };
                let (psh, pm) = prepare_custom(
                    ui.ctx(),
                    &lbl,
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Strong,
                    if is_expanded {
                        ds.cs.accent().text_low()
                    } else {
                        ds.cs.neutral.text_low()
                    },
                    78.0,
                    1,
                    false,
                    false,
                );
                let pw = pm.box_rect.width() + 12.0;
                let pr = Rect::from_center_size(
                    pos2(right_edge - pw * 0.5, r.top() + 16.0),
                    vec2(pw, 20.0),
                );
                let hit_r = Rect::from_center_size(pr.center(), vec2(pw.max(24.0), 24.0));
                let presp =
                    ui.interact(hit_r, ui.scope_id().with(("sexp", salt, f.id)), Sense::click());
                ui.painter().rect_filled(
                    pr,
                    CornerRadius::same(10),
                    if is_expanded {
                        ds.cs.accent().subtle_bg()
                    } else {
                        ds.cs.neutral.ui_bg_hover()
                    },
                );
                paint_on_baseline(
                    ui.painter(),
                    psh,
                    pm,
                    pr.left() + 6.0,
                    pr.center().y + pm.ascender_h * 0.5,
                );
                if presp.clicked() {
                    toggle_expand = true;
                }
                right_edge = pr.left() - 6.0;
            }

            let parent_crumb = f.parent_path.trim_matches('/');
            if !parent_crumb.is_empty() && right_edge - tx > 160.0 {
                let (cm_sh, cm) = prepare_custom(
                    ui.ctx(),
                    parent_crumb,
                    11.0,
                    14.0,
                    Weight::Regular,
                    ds.cs.muted_text,
                    124.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    cm_sh,
                    cm,
                    right_edge - cm.box_rect.width(),
                    r.top() + 20.0,
                );
                right_edge -= cm.box_rect.width() + 8.0;
            }

            let max_name_w = (right_edge - tx).max(40.0);
            paint_highlighted_text(
                ui,
                ds,
                display_file_name(&f.name),
                query,
                12.5,
                Weight::Strong,
                ds.cs.neutral.text_high(),
                pos2(tx, r.top() + 17.0),
                max_name_w,
            );

            if has_snip {
                let s = &f.snippets[0];
                paint_snippet_line(
                    ui,
                    ds,
                    s,
                    pos2(tx, r.top() + 36.0),
                    (r.right() - 12.0 - tx).max(40.0),
                );
            }

            if toggle_expand {
                if !app.folder_view.expanded_snippets.insert(f.id) {
                    app.folder_view.expanded_snippets.remove(&f.id);
                }
            } else if resp.double_clicked() {
                *activate_now = Some((
                    FlatSearchTarget::File {
                        id: f.id,
                        range: f.snippets.first().map(|s| s.range.clone()),
                    },
                    ui.input(|i| i.modifiers.command),
                ));
            } else if resp.clicked() {
                if show_split && app.folder_view.selected_idx == my_idx {
                    *activate_now = Some((
                        FlatSearchTarget::File {
                            id: f.id,
                            range: f.snippets.first().map(|s| s.range.clone()),
                        },
                        ui.input(|i| i.modifiers.command),
                    ));
                } else {
                    app.folder_view.selected_idx = my_idx;
                    app.folder_view.preview_active = true;
                }
            }

            // Expanded inline extra snippet rows
            if has_snip && is_expanded {
                for (si, s) in f.snippets.iter().enumerate().skip(1) {
                    let s_idx = *flat_cursor;
                    *flat_cursor += 1;
                    let s_sel = show_split && app.folder_view.selected_idx == s_idx;
                    let (sr, _) = ui.allocate_exact_size(vec2(inner_w, 24.0), Sense::hover());
                    if s_sel && app.folder_view.search_reveal {
                        port.reveal(sr);
                        app.folder_view.search_reveal = false;
                    }
                    let sresp =
                        ui.interact(sr, ui.scope_id().with(("ssnip", salt, f.id, si)), Sense::click());
                    if s_sel {
                        ui.painter().rect_filled(
                            sr,
                            CornerRadius::same(6),
                            ds.cs.accent().subtle_bg(),
                        );
                    } else if sresp.hovered() {
                        ui.painter().rect_filled(
                            sr,
                            CornerRadius::same(6),
                            ds.cs.neutral.subtle_bg(),
                        );
                    }
                    ui.painter().vline(
                        sr.left() + 14.0,
                        (sr.top() + 3.0)..=(sr.bottom() - 3.0),
                        Stroke::new(
                            1.5,
                            if s_sel {
                                ds.cs.accent().solid()
                            } else {
                                ds.cs.neutral.border_subtle()
                            },
                        ),
                    );
                    paint_snippet_line(
                        ui,
                        ds,
                        s,
                        pos2(sr.left() + 28.0, sr.center().y),
                        (sr.right() - 12.0 - (sr.left() + 28.0)).max(40.0),
                    );
                    if sresp.double_clicked() {
                        *activate_now = Some((
                            FlatSearchTarget::File { id: f.id, range: Some(s.range.clone()) },
                            ui.input(|i| i.modifiers.command),
                        ));
                    } else if sresp.clicked() {
                        app.folder_view.selected_idx = s_idx;
                        app.folder_view.preview_active = true;
                    }
                }
            }
        }
    }
}

fn paint_search_miss(ui: &mut Ui, ds: &DesktopDs, width: f32, query: &str) {
    ui.add_space(40.0);
    let title = format!("No matches for “{query}”");
    ui.vertical_centered(|ui| {
        ui.set_width(width);
        paint_role(ui, &ds.cs, TextRole::Heading, Ink::Primary, None, &title, width, 2);
    });
}

/// Quiet collapsed strip at the bottom of active search results revealing archived
/// matches on demand without polluting default active search.
#[allow(clippy::too_many_arguments)]
fn paint_search_archived_escape_hatch(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    width: f32, query: &str, entries: &[FolderEntry], extras: &HashMap<Uuid, CardExtra>,
    queue: &mut Vec<Action>,
) {
    let n = entries.len();
    let noun = if n == 1 { "match" } else { "matches" };
    let expanded = app.folder_view.show_archived_in_search;

    let (r, _) = ui.allocate_exact_size(vec2(width, 38.0), Sense::hover());
    let resp = ui.interact(
        r,
        ui.make_persistent_id("search_archived_escape_strip"),
        Sense::click(),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let bg = if resp.hovered() {
        ds.cs.neutral.ui_bg()
    } else {
        ds.cs.neutral.subtle_bg()
    };
    ui.painter().rect_filled(r, CornerRadius::same(8), bg);
    ui.painter().rect_stroke(
        r,
        CornerRadius::same(8),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        egui::StrokeKind::Inside,
    );

    let cy = r.center().y;
    paint_icon_centered(
        ui.painter(),
        pos2(r.left() + 18.0, cy),
        phosphor::ARCHIVE,
        14.0,
        ds.el().icon_style,
        ds.cs.muted_text,
    );

    let toggle_lbl = if expanded { "Hide archived" } else { "Show archived" };
    let (tsh, tm) = prepare_custom(
        ui.ctx(),
        toggle_lbl,
        12.0,
        16.0,
        Weight::Strong,
        ds.cs.accent().text_low(),
        120.0,
        1,
        false,
        false,
    );
    let tx_right = r.right() - 12.0 - tm.box_rect.width();
    paint_on_baseline(ui.painter(), tsh, tm, tx_right, cy + tm.ascender_h * 0.5);

    let left_x = r.left() + 34.0;
    let max_left_w = (tx_right - left_x - 12.0).max(40.0);
    let summary = format!("{n} archived {noun} for “{query}”");
    let (ssh, sm) = prepare_custom(
        ui.ctx(),
        &summary,
        12.0,
        16.0,
        Weight::Regular,
        ds.cs.muted_text,
        max_left_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), ssh, sm, left_x, cy + sm.ascender_h * 0.5);

    if resp.clicked() {
        app.folder_view.show_archived_in_search = !expanded;
    }

    if app.folder_view.show_archived_in_search {
        ui.add_space(4.0);
        paint_file_list(
            app,
            ui,
            port,
            global_ds,
            ds,
            width,
            entries,
            Some(extras),
            ListStyle::Archive,
            None,
            queue,
        );
    }
}

fn sync_mixed_search(app: &mut ShellApp, ctx: &egui::Context, query: &str, scope_path: &str) {
    let Some(ready) = app.session.ready() else {
        return;
    };
    let epoch = ready.files_epoch;
    let core = ready.workspace.core.clone();
    let engine = &mut app.folder_view.search_engine;

    let need_rebuild = engine.path_searcher.is_none() || engine.epoch != epoch;
    let need_dispatch = need_rebuild || engine.last_query != query || engine.last_scope != scope_path;

    if need_rebuild {
        // Build PathSearcher strictly from the in-memory FileCache so search
        // never performs blocking DB IO on the UI thread, and exclude hidden
        // companion attachment folders right at index time.
        let files = ready.workspace.files.read().unwrap();
        let local_hidden = crate::shell::ws_compat::local_hidden_set(
            &files,
            &app.settings.local_attachment_folders,
        );
        let entries: Vec<(lb::model::file::File, String)> = files
            .iter_files()
            .filter(|f| !files.is_hidden(f.id) && !local_hidden.contains(&f.id))
            .map(|f| (f.clone(), files.path(f.id)))
            .collect();
        engine.path_searcher = Some(PathSearcher::from_files(entries));
        engine.epoch = epoch;
    }

    if need_dispatch {
        let filter = if scope_path.is_empty() {
            None
        } else {
            Some(SearchFilter::Path(scope_path.to_string()))
        };
        if let Some(ps) = engine.path_searcher.as_mut() {
            ps.update_filter(filter.clone());
            ps.query(query);
        }
        engine.last_query = query.to_string();
        engine.last_scope = scope_path.to_string();

        // Dispatch ContentSearcher off the UI thread with generation cancellation,
        // reusing the cached ContentSearcher across keystrokes until `files_epoch` changes.
        let gen = engine.content_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_ref = Arc::clone(&engine.content_gen);
        let res_ref = Arc::clone(&engine.content_results);
        let loading_ref = Arc::clone(&engine.content_loading);
        let cached_cs_ref = Arc::clone(&engine.content_searcher);
        let q = query.to_string();
        let ctx_c = ctx.clone();
        loading_ref.store(true, Ordering::SeqCst);
        std::thread::spawn(move || {
            if gen_ref.load(Ordering::SeqCst) != gen {
                return;
            }
            let Ok(mut cs_slot) = cached_cs_ref.lock() else {
                return;
            };
            if gen_ref.load(Ordering::SeqCst) != gen {
                return;
            }
            let cs = match cs_slot.as_mut() {
                Some((cached_ep, cs)) if *cached_ep == epoch => cs,
                _ => {
                    *cs_slot = Some((epoch, core.content_searcher()));
                    &mut cs_slot.as_mut().unwrap().1
                }
            };
            cs.update_filter(filter);
            cs.query(&q);
            if gen_ref.load(Ordering::SeqCst) != gen {
                return;
            }
            let hits: Vec<ContentFileMatch> = cs
                .results()
                .iter()
                .take(40)
                .map(|r| {
                    let snippets = r
                        .content_matches
                        .iter()
                        .take(8)
                        .filter_map(|cm| {
                            let (pre, mat, suf) = cs.snippet(r.id, &cm.range, 32)?;
                            Some(SnippetHit {
                                range: cm.range.clone(),
                                prefix: clean_snippet_fragment(pre, true),
                                matched: clean_snippet_fragment(mat, false),
                                suffix: clean_snippet_fragment(suf, false),
                            })
                        })
                        .collect();
                    ContentFileMatch {
                        id: r.id,
                        filename: r.filename.clone(),
                        parent_path: r.parent_path.clone(),
                        snippets,
                    }
                })
                .collect();
            drop(cs_slot);
            if gen_ref.load(Ordering::SeqCst) == gen {
                if let Ok(mut guard) = res_ref.lock() {
                    *guard = (gen, hits);
                }
                loading_ref.store(false, Ordering::SeqCst);
                ctx_c.request_repaint();
            }
        });
    }
}

/// Normalize newlines and strip raw Markdown heading/emphasis punctuation from
/// search snippets so previews read cleanly instead of exposing `# ` / `**`.
fn clean_snippet_fragment(s: &str, strip_leading_md: bool) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    let trimmed = if strip_leading_md {
        flat.trim_start_matches(['#', '*', '>', '-', ' '])
    } else {
        flat.as_str()
    };
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_space = false;
    for ch in trimmed.chars() {
        if matches!(ch, '*' | '`') {
            continue;
        }
        if ch == ' ' {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn collect_mixed_hits(app: &ShellApp, query: &str) -> (Vec<MixedFolderHit>, Vec<MixedFileHit>) {
    let Some(ready) = app.session.ready() else {
        return (Vec::new(), Vec::new());
    };
    let files = ready.workspace.files.read().unwrap();
    let local_att = &app.settings.local_attachment_folders;

    let path_hits: Vec<(Uuid, String, String, bool)> = app
        .folder_view
        .search_engine
        .path_searcher
        .as_ref()
        .map(|ps| {
            ps.results()
                .iter()
                .take(40)
                .map(|r| (r.id, r.filename.clone(), r.parent_path.clone(), r.is_folder))
                .filter(|(id, _, _, _)| {
                    !crate::shell::ws_compat::is_attachment_hidden(&files, local_att, *id)
                        && !app.is_effectively_archived(&*files, *id)
                })
                .collect()
        })
        .unwrap_or_default();

    let content_hits: Vec<ContentFileMatch> = app
        .folder_view
        .search_engine
        .content_results
        .lock()
        .map(|g| {
            g.1.iter()
                .filter(|c| {
                    !crate::shell::ws_compat::is_attachment_hidden(&files, local_att, c.id)
                        && !app.is_effectively_archived(&*files, c.id)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    merge_mixed_hits(query, &path_hits, content_hits, |id| {
        files.get_by_id(id).map(|f| f.last_modified as i64).unwrap_or(0)
    })
}

/// Rank how strongly a filename/path matches `q_low` so real substring/prefix title
/// matches and body content hits always outrank scattered subsequence noise.
fn path_match_tier(q_low: &str, name: &str, parent_path: &str) -> u8 {
    if q_low.is_empty() {
        return 3;
    }
    let stem = display_file_name(name).to_ascii_lowercase();
    let full_name = name.to_ascii_lowercase();
    if stem == q_low || stem.starts_with(q_low) || full_name.starts_with(q_low) {
        return 4;
    }
    if stem.contains(q_low) || full_name.contains(q_low) {
        return 3;
    }
    let full_path = format!("{}/{}", parent_path.trim_matches('/'), full_name).to_ascii_lowercase();
    if full_path.contains(q_low) {
        return 2;
    }
    // For 3+ char queries, require at least one contiguous 2-char bigram inside the
    // filename to keep weak fuzzy hits; otherwise drop scattered-char path noise.
    if q_low.len() >= 3 {
        let chars: Vec<char> = q_low.chars().collect();
        let has_bigram = chars.windows(2).any(|w| {
            let mut bi = String::with_capacity(8);
            bi.push(w[0]);
            bi.push(w[1]);
            stem.contains(&bi)
        });
        if !has_bigram {
            return 0;
        }
    }
    1
}

/// Merge path (title/folder) hits and content hits into a single interleaved,
/// deduplicated feed ranked by relevance:
/// 4: exact/prefix title match · 3: substring title or dual title+content ·
/// 2: content body match (or full-path substring) · 1: weak fuzzy filename match.
fn merge_mixed_hits(
    query: &str, path_hits: &[(Uuid, String, String, bool)], content_hits: Vec<ContentFileMatch>,
    modified_of: impl Fn(Uuid) -> i64,
) -> (Vec<MixedFolderHit>, Vec<MixedFileHit>) {
    let q_low = query.trim().to_ascii_lowercase();
    let mut content_map: HashMap<Uuid, ContentFileMatch> = HashMap::new();
    let mut content_order: Vec<Uuid> = Vec::new();
    for hit in content_hits {
        content_order.push(hit.id);
        content_map.insert(hit.id, hit);
    }

    let mut folder_hits: Vec<(u8, usize, MixedFolderHit)> = Vec::new();
    let mut file_hits: Vec<(u8, usize, MixedFileHit)> = Vec::new();
    let mut seen_files: HashSet<Uuid> = HashSet::new();

    for (ord, (id, name, parent_path, is_folder)) in path_hits.iter().enumerate() {
        let tier = path_match_tier(&q_low, name, parent_path);
        if *is_folder {
            if tier > 0 {
                folder_hits.push((
                    tier,
                    ord,
                    MixedFolderHit {
                        id: *id,
                        name: name.clone(),
                        parent_path: parent_path.clone(),
                    },
                ));
            }
        } else if seen_files.insert(*id) {
            let snippets = content_map
                .remove(id)
                .map(|c| c.snippets)
                .unwrap_or_default();
            let has_content = !snippets.is_empty();
            // Drop pure scattered-character path noise when there is no content hit.
            if tier == 0 && !has_content {
                continue;
            }
            let effective_tier = if tier >= 4 {
                4
            } else if tier == 3 || (tier >= 1 && has_content) {
                3
            } else if has_content {
                2
            } else {
                // Weak fuzzy path-only hits rank strictly below real content hits.
                1
            };
            file_hits.push((
                effective_tier,
                ord,
                MixedFileHit {
                    id: *id,
                    name: name.clone(),
                    parent_path: parent_path.clone(),
                    snippets,
                    last_modified: modified_of(*id),
                },
            ));
        }
    }

    let base_ord = path_hits.len();
    for (idx, id) in content_order.into_iter().enumerate() {
        if seen_files.insert(id) {
            if let Some(c) = content_map.remove(&id) {
                file_hits.push((
                    2,
                    base_ord + idx,
                    MixedFileHit {
                        id: c.id,
                        name: c.filename,
                        parent_path: c.parent_path,
                        snippets: c.snippets,
                        last_modified: modified_of(id),
                    },
                ));
            }
        }
    }

    folder_hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    file_hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    (
        folder_hits.into_iter().map(|(_, _, h)| h).collect(),
        file_hits.into_iter().map(|(_, _, h)| h).collect(),
    )
}

// ---------------------------------------------------------------------------
// Shared Drawing Primitives
// ---------------------------------------------------------------------------

fn paint_bucket_heading(
    ui: &mut Ui, ds: &DesktopDs, width: f32, left: &str, right: Option<&str>,
) {
    let (r, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    let upper = left.to_ascii_uppercase();
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &upper,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.muted_text,
        width * 0.6,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, r.left() + 2.0, r.bottom() - 5.0);
    if let Some(rt) = right {
        let (rsh, rm) = prepare_custom(
            ui.ctx(),
            rt,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            ds.cs.muted_text,
            width * 0.45,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), rsh, rm, r.right() - 2.0 - rm.box_rect.width(), r.bottom() - 5.0);
    }
    ui.painter().hline(
        r.left()..=r.right(),
        r.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );
}

/// Paint a smooth vertical gradient scrim fading from transparent at `rect.top()`
/// into opaque `bg` at `rect.bottom()`, so card document previews dissolve cleanly
/// instead of slicing mid-glyph.
fn paint_bottom_fade(painter: &egui::Painter, rect: Rect, bg: Color32) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let clear = Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), 0);
    let mut mesh = Mesh::default();
    let v = |pos: egui::Pos2, color: Color32| egui::epaint::Vertex {
        pos,
        uv: egui::epaint::WHITE_UV,
        color,
    };
    mesh.vertices.push(v(rect.left_top(), clear));
    mesh.vertices.push(v(rect.right_top(), clear));
    mesh.vertices.push(v(rect.right_bottom(), bg));
    mesh.vertices.push(v(rect.left_bottom(), bg));
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

/// Mask the top-left and top-right corners of a full-bleed card preview viewport so
/// preview content never squares off over the card's rounded corners before the card
/// border stroke paints on top.
fn paint_top_corner_masks(painter: &egui::Painter, rect: Rect, radius: f32, mask_color: Color32) {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    if r <= 0.5 {
        return;
    }
    const SEGMENTS: usize = 12;
    let mut mesh = Mesh::default();
    let v = |pos: egui::Pos2| egui::epaint::Vertex {
        pos,
        uv: egui::epaint::WHITE_UV,
        color: mask_color,
    };

    // Top-left concave corner wedge (`rect.left_top()` -> arc from PI to 1.5*PI).
    let nw_base = mesh.vertices.len() as u32;
    mesh.vertices.push(v(rect.left_top()));
    let nw_center = pos2(rect.left() + r, rect.top() + r);
    for k in 0..=SEGMENTS {
        let theta = std::f32::consts::PI + (std::f32::consts::FRAC_PI_2 * k as f32 / SEGMENTS as f32);
        mesh.vertices
            .push(v(pos2(nw_center.x + r * theta.cos(), nw_center.y + r * theta.sin())));
    }
    for k in 0..SEGMENTS as u32 {
        mesh.indices
            .extend_from_slice(&[nw_base, nw_base + 1 + k, nw_base + 2 + k]);
    }

    // Top-right concave corner wedge (`rect.right_top()` -> arc from 1.5*PI to 2*PI).
    let ne_base = mesh.vertices.len() as u32;
    mesh.vertices.push(v(rect.right_top()));
    let ne_center = pos2(rect.right() - r, rect.top() + r);
    for k in 0..=SEGMENTS {
        let theta = 1.5 * std::f32::consts::PI
            + (std::f32::consts::FRAC_PI_2 * k as f32 / SEGMENTS as f32);
        mesh.vertices
            .push(v(pos2(ne_center.x + r * theta.cos(), ne_center.y + r * theta.sin())));
    }
    for k in 0..SEGMENTS as u32 {
        mesh.indices
            .extend_from_slice(&[ne_base, ne_base + 1 + k, ne_base + 2 + k]);
    }

    painter.add(Shape::mesh(mesh));
}

fn paint_highlighted_text(
    ui: &Ui, ds: &DesktopDs, text: &str, query: &str, size: f32, weight: Weight, base_ink: Color32,
    left_center: egui::Pos2, max_w: f32,
) {
    let q_low = query.to_ascii_lowercase();
    let t_low = text.to_ascii_lowercase();
    if let Some(pos) = (!q_low.is_empty()).then(|| t_low.find(&q_low)).flatten() {
        let end = (pos + q_low.len()).min(text.len());
        if text.is_char_boundary(pos) && text.is_char_boundary(end) {
            let pre = &text[..pos];
            let mat = &text[pos..end];
            let suf = &text[end..];
            let mut x = left_center.x;
            let right = left_center.x + max_w;
            for (seg, is_hit) in [(pre, false), (mat, true), (suf, false)] {
                if seg.is_empty() || x >= right {
                    continue;
                }
                let rem = (right - x).max(4.0);
                let ink = if is_hit { ds.cs.warning().text_low() } else { base_ink };
                let w = if is_hit { Weight::Strong } else { weight };
                let (sh, m) = prepare_custom(ui.ctx(), seg, size, size + 4.0, w, ink, rem, 1, false, false);
                if is_hit {
                    let pill = Rect::from_center_size(
                        pos2(x + m.box_rect.width() * 0.5, left_center.y),
                        vec2(m.box_rect.width() + 4.0, size + 4.0),
                    );
                    ui.painter()
                        .rect_filled(pill, CornerRadius::same(3), ds.cs.warning().subtle_bg());
                }
                paint_on_baseline(ui.painter(), sh, m, x, left_center.y + m.ascender_h * 0.5);
                x += m.box_rect.width();
            }
            return;
        }
    }
    let (sh, m) =
        prepare_custom(ui.ctx(), text, size, size + 4.0, weight, base_ink, max_w, 1, false, false);
    paint_on_baseline(ui.painter(), sh, m, left_center.x, left_center.y + m.ascender_h * 0.5);
}

fn paint_snippet_line(
    ui: &Ui, ds: &DesktopDs, s: &SnippetHit, left_center: egui::Pos2, max_w: f32,
) {
    let mut x = left_center.x;
    let right = left_center.x + max_w;
    for (seg, is_hit) in [(&s.prefix, false), (&s.matched, true), (&s.suffix, false)] {
        if seg.is_empty() || x >= right {
            continue;
        }
        let rem = (right - x).max(4.0);
        let ink = if is_hit { ds.cs.warning().text_low() } else { ds.cs.muted_text };
        let w = if is_hit { Weight::Strong } else { Weight::Regular };
        let (sh, m) = prepare_custom(ui.ctx(), seg, 11.0, 15.0, w, ink, rem, 1, false, false);
        if is_hit {
            let pill = Rect::from_center_size(
                pos2(x + m.box_rect.width() * 0.5, left_center.y),
                vec2(m.box_rect.width() + 4.0, 14.0),
            );
            ui.painter()
                .rect_filled(pill, CornerRadius::same(3), ds.cs.warning().subtle_bg());
        }
        paint_on_baseline(ui.painter(), sh, m, x, left_center.y + m.ascender_h * 0.5);
        x += m.box_rect.width();
    }
}

fn editor_column_max_w(app: &ShellApp) -> f32 {
    app.session
        .ready()
        .map(|r| r.workspace.cfg.get_column_width())
        .unwrap_or(900.0)
}

/// Horizontally anchored inset (relative to `avail_rect.left()`) and column width
/// matching the editor's `Text width` setting (`Narrow 600 / Medium 900 / Wide 1200`)
/// with at least `S24` margin. Locks to `anchor_center_x` and only shifts when a
/// side panel actually encroaches.
fn folder_column_metrics(
    anchor_center_x: f32, avail_rect: Rect, editor_max_w: f32,
) -> (f32, f32) {
    let min_pad = DsSpace::S24.pts();
    let max_col = editor_max_w.max(320.0);
    let inner_w = (avail_rect.width() - min_pad * 2.0).min(max_col).max(120.0);
    let eff_pad = min_pad.min(((avail_rect.width() - inner_w) * 0.5).max(0.0));
    let col_left = stable_centered_column_x(anchor_center_x, avail_rect, inner_w, eff_pad);
    let left_pad = (col_left - avail_rect.left()).max(0.0);
    (left_pad, inner_w)
}

/// `Home`-prefixed structural parent path (`Home` or `Home / Engineering / RFCs`).
pub(crate) fn home_prefixed_parent_path(
    files: &impl FilesExt, parent_id: Uuid, root_id: Uuid,
) -> String {
    if parent_id == root_id {
        return "Home".into();
    }
    let mut parts = Vec::new();
    let mut cur = Some(parent_id);
    for _ in 0..32 {
        let Some(id) = cur else { break };
        let Some(f) = files.get_by_id(id) else { break };
        if f.is_root() {
            break;
        }
        parts.push(f.name.clone());
        cur = if f.parent == f.id { None } else { Some(f.parent) };
    }
    parts.reverse();
    if parts.is_empty() {
        "Home".into()
    } else {
        format!("Home / {}", parts.join(" / "))
    }
}

fn parent_crumb_label(
    files: &workspace_rs::file_cache::FileCache, parent_id: Uuid, root_id: Uuid,
) -> String {
    if parent_id == root_id {
        return "Home".into();
    }
    let mut parts = Vec::new();
    let mut cur = Some(parent_id);
    for _ in 0..32 {
        let Some(id) = cur else { break };
        let Some(f) = files.get_by_id(id) else { break };
        if f.is_root() {
            break;
        }
        parts.push(f.name.clone());
        cur = if f.parent == f.id { None } else { Some(f.parent) };
    }
    parts.reverse();
    if parts.is_empty() {
        "Home".into()
    } else {
        parts.join(" / ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snippet(text: &str) -> SnippetHit {
        SnippetHit {
            prefix: String::new(),
            matched: text.to_string(),
            suffix: String::new(),
            range: 0..text.len(),
        }
    }

    #[test]
    fn mixed_search_deduplicates_dual_hits_and_interleaves() {
        let folder_id = Uuid::new_v4();
        let both_id = Uuid::new_v4();
        let title_only_id = Uuid::new_v4();
        let body_only_id = Uuid::new_v4();

        let path_hits = vec![
            (folder_id, "Q4 Planning".into(), "/Work".into(), true),
            (both_id, "Q4 Roadmap.md".into(), "/Work/Q4 Planning".into(), false),
            (title_only_id, "Q4 Notes.md".into(), "/Work".into(), false),
        ];
        let content_hits = vec![
            ContentFileMatch {
                id: both_id,
                filename: "Q4 Roadmap.md".into(),
                parent_path: "/Work/Q4 Planning".into(),
                snippets: vec![snippet("Q4 launch target")],
            },
            ContentFileMatch {
                id: body_only_id,
                filename: "Meeting.md".into(),
                parent_path: "/Notes".into(),
                snippets: vec![snippet("discussed Q4 goals")],
            },
        ];

        let (folders, files) = merge_mixed_hits("Q4", &path_hits, content_hits, |_| 42);
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].id, folder_id);
        // Dual-matched file appears once, keeps title-first position, and retains its snippet.
        let ids: Vec<Uuid> = files.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![both_id, title_only_id, body_only_id]);
        assert_eq!(files[0].snippets.len(), 1);
        assert!(files[1].snippets.is_empty());
        assert_eq!(files[2].snippets.len(), 1);
    }

    #[test]
    fn content_matches_outrank_scattered_path_subsequence_noise() {
        let noisy_id = Uuid::new_v4();
        let body_id = Uuid::new_v4();
        let path_hits = vec![(noisy_id, "Archive Notes.md".into(), "/Work/Old".into(), false)];
        let content_hits = vec![ContentFileMatch {
            id: body_id,
            filename: "Quarterly Plan.md".into(),
            parent_path: "/Work".into(),
            snippets: vec![snippet("ship roadmap milestone")],
        }];
        let (_folders, files) = merge_mixed_hits("roadmap", &path_hits, content_hits, |_| 10);
        let ids: Vec<Uuid> = files.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![body_id]);
    }

    #[test]
    fn scoped_search_ranks_in_folder_strictly_above_elsewhere() {
        let in_f = Uuid::new_v4();
        let out_f = Uuid::new_v4();
        let in_doc = Uuid::new_v4();
        let out_doc1 = Uuid::new_v4();
        let out_doc2 = Uuid::new_v4();

        let folders = vec![
            MixedFolderHit { id: out_f, name: "Sync Archive".into(), parent_path: "/Archive".into() },
            MixedFolderHit { id: in_f, name: "Sync Specs".into(), parent_path: "/Projects".into() },
        ];
        let files = vec![
            MixedFileHit {
                id: out_doc1,
                name: "Sync Global.md".into(),
                parent_path: "/".into(),
                snippets: vec![],
                last_modified: 100,
            },
            MixedFileHit {
                id: in_doc,
                name: "Sync Engine.md".into(),
                parent_path: "/Projects".into(),
                snippets: vec![],
                last_modified: 90,
            },
            MixedFileHit {
                id: out_doc2,
                name: "Meeting Notes.md".into(),
                parent_path: "/".into(),
                snippets: vec![snippet("weekly sync")],
                last_modified: 80,
            },
        ];

        let (in_fo, in_fi, out_fo, out_fi) =
            partition_by_scope(folders, files, |id| id == in_f || id == in_doc);
        assert_eq!(in_fo.iter().map(|x| x.id).collect::<Vec<_>>(), vec![in_f]);
        assert_eq!(out_fo.iter().map(|x| x.id).collect::<Vec<_>>(), vec![out_f]);
        assert_eq!(in_fi.iter().map(|x| x.id).collect::<Vec<_>>(), vec![in_doc]);
        assert_eq!(out_fi.iter().map(|x| x.id).collect::<Vec<_>>(), vec![out_doc1, out_doc2]);
    }

    fn test_file(
        id: Uuid, parent: Uuid, name: &str, is_folder: bool, last_modified: u64,
    ) -> lb::model::file::File {
        lb::model::file::File {
            id,
            parent,
            name: name.into(),
            file_type: if is_folder { FileType::Folder } else { FileType::Document },
            last_modified,
            last_modified_by: "alice".into(),
            owner: "alice".into(),
            shares: Vec::new(),
            size_bytes: 0,
        }
    }

    #[test]
    fn archive_grouping_buckets_this_week_month_year_and_earlier() {
        let now = Local.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).unwrap();
        let ts_3d = (now - chrono::Duration::days(3)).timestamp_millis();
        let ts_nov = Local.with_ymd_and_hms(2026, 11, 18, 9, 0, 0).unwrap().timestamp_millis();
        let ts_oct = Local.with_ymd_and_hms(2026, 10, 12, 9, 0, 0).unwrap().timestamp_millis();
        let ts_old = Local.with_ymd_and_hms(2025, 6, 1, 9, 0, 0).unwrap().timestamp_millis();

        assert_eq!(archive_date_bucket(ts_3d, now), ArchiveBucketKey::ThisWeek);
        assert_eq!(
            archive_date_bucket(ts_nov, now),
            ArchiveBucketKey::Month { year: 2026, month: 11 }
        );
        assert_eq!(
            archive_date_bucket(ts_oct, now),
            ArchiveBucketKey::Month { year: 2026, month: 10 }
        );
        assert_eq!(archive_date_bucket(ts_old, now), ArchiveBucketKey::Earlier);

        let make_spec = |name: &str, ts: i64| ArchivedItemSpec {
            id: Uuid::new_v4(),
            name: name.into(),
            is_folder: false,
            last_modified: ts,
            descendant_count: 0,
            archived_ancestor: None,
            line2: "Home".into(),
            card_crumb: "Home".into(),
        };
        let grouped = group_archive_specs(
            vec![
                make_spec("Recent.md", ts_3d),
                make_spec("Nov.md", ts_nov),
                make_spec("Oct.md", ts_oct),
                make_spec("Old.md", ts_old),
            ],
            now,
        );
        let labels: Vec<&str> = grouped.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, vec!["THIS WEEK", "NOVEMBER 2026", "OCTOBER 2026", "EARLIER"]);
    }

    #[test]
    fn archive_hierarchy_parent_detection_and_restore_partition() {
        let root_id = Uuid::new_v4();
        let projects_id = Uuid::new_v4();
        let q3_id = Uuid::new_v4();
        let implicit_child_id = Uuid::new_v4();
        let explicit_child_id = Uuid::new_v4();
        let solo_doc_id = Uuid::new_v4();
        let active_doc_id = Uuid::new_v4();

        let files = vec![
            test_file(root_id, root_id, "root", true, 100),
            test_file(projects_id, root_id, "Projects", true, 200),
            test_file(q3_id, projects_id, "Q3 Migration", true, 500),
            test_file(implicit_child_id, q3_id, "Checklist.md", false, 450),
            test_file(explicit_child_id, q3_id, "Legacy Auth.md", false, 400),
            test_file(solo_doc_id, projects_id, "Sync Engine v1.md", false, 600),
            test_file(active_doc_id, projects_id, "Active Roadmap.md", false, 700),
        ];
        let mut local_archived = BTreeSet::new();
        local_archived.insert(q3_id);
        local_archived.insert(explicit_child_id);
        local_archived.insert(solo_doc_id);

        let no_att = HashMap::new();
        // Top-level Archive (empty query): includes explicitly archived items only
        // (`Sync Engine v1.md`, `Q3 Migration`, and explicitly archived `Legacy Auth.md`),
        // NOT implicit `Checklist.md` and NOT active `Active Roadmap.md`.
        let top = collect_archive_specs(&files, &local_archived, &no_att, root_id, None, "");
        let top_ids: Vec<Uuid> = top.iter().map(|s| s.id).collect();
        assert_eq!(top_ids, vec![solo_doc_id, q3_id, explicit_child_id]);

        // Line 2 metadata checks (zero prose snippets):
        assert_eq!(top[0].line2, "Home / Projects");
        assert!(top[0].archived_ancestor.is_none());
        assert_eq!(top[1].line2, "Home / Projects · 2 items");
        assert!(top[1].archived_ancestor.is_none());
        assert_eq!(top[2].line2, "Home / Projects / Q3 Migration (archived)");
        assert_eq!(top[2].archived_ancestor, Some((q3_id, "Q3 Migration".into())));

        // Browsing inside archived folder `Q3 Migration` shows both its direct children.
        let inside = collect_archive_specs(&files, &local_archived, &no_att, root_id, Some(q3_id), "");
        let inside_ids: HashSet<Uuid> = inside.iter().map(|s| s.id).collect();
        assert!(inside_ids.contains(&implicit_child_id));
        assert!(inside_ids.contains(&explicit_child_id));

        // Restore partition:
        // - Restoring `explicit_child_id` alone routes to RestoreToHome so it doesn't stay hidden.
        // - Restoring `solo_doc_id` routes to UnarchiveFiles in place.
        let (in_place, to_home) =
            partition_archive_restore_batch(&files, &local_archived, &[solo_doc_id, explicit_child_id]);
        assert_eq!(in_place, vec![solo_doc_id]);
        assert_eq!(to_home, vec![explicit_child_id]);

        // - Restoring BOTH `q3_id` and `explicit_child_id` restores both in place!
        let (in_place2, to_home2) =
            partition_archive_restore_batch(&files, &local_archived, &[q3_id, explicit_child_id]);
        assert_eq!(in_place2, vec![q3_id, explicit_child_id]);
        assert!(to_home2.is_empty());
    }

    #[test]
    fn search_archived_escape_hatch_matches_explicit_and_implicit_archived_only() {
        let root_id = Uuid::new_v4();
        let eng_id = Uuid::new_v4();
        let old_folder_id = Uuid::new_v4();
        let nested_doc_id = Uuid::new_v4();
        let archived_doc_id = Uuid::new_v4();
        let active_doc_id = Uuid::new_v4();

        let files = vec![
            test_file(root_id, root_id, "root", true, 100),
            test_file(eng_id, root_id, "Engineering", true, 200),
            test_file(old_folder_id, eng_id, "Old Sync", true, 300),
            test_file(nested_doc_id, old_folder_id, "Sync Protocol.md", false, 350),
            test_file(archived_doc_id, eng_id, "Sync Bench.md", false, 400),
            test_file(active_doc_id, eng_id, "Sync Live.md", false, 500),
        ];
        let mut local_archived = BTreeSet::new();
        local_archived.insert(old_folder_id);
        local_archived.insert(archived_doc_id);

        let no_att = HashMap::new();
        // Searching "sync" finds archived folder, archived file, AND implicit nested doc inside
        // archived folder — never the active `Sync Live.md`.
        let hits = collect_archive_specs(&files, &local_archived, &no_att, root_id, None, "sync");
        let hit_ids: HashSet<Uuid> = hits.iter().map(|h| h.id).collect();
        assert_eq!(hit_ids.len(), 3);
        assert!(hit_ids.contains(&old_folder_id));
        assert!(hit_ids.contains(&nested_doc_id));
        assert!(hit_ids.contains(&archived_doc_id));
        assert!(!hit_ids.contains(&active_doc_id));

        // Path match also works ("engineering" matches archived items under Engineering).
        let path_hits =
            collect_archive_specs(&files, &local_archived, &no_att, root_id, None, "engineering");
        assert_eq!(path_hits.len(), 3);

        // Non-matching query returns 0 archived matches.
        let miss = collect_archive_specs(
            &files,
            &local_archived,
            &no_att,
            root_id,
            None,
            "zzzz-nonexistent",
        );
        assert!(miss.is_empty());
    }

    #[test]
    fn archive_specs_hide_companion_attachment_folders_and_descendants() {
        let root_id = Uuid::new_v4();
        let folder_id = Uuid::new_v4();
        let note_id = Uuid::new_v4();
        let att_dir_id = Uuid::new_v4();
        let att_img_id = Uuid::new_v4();

        let files = vec![
            test_file(root_id, root_id, "root", true, 100),
            test_file(folder_id, root_id, "Old Project", true, 200),
            test_file(note_id, folder_id, "Brief.md", false, 300),
            test_file(att_dir_id, folder_id, ".lb-attachments-a1b2c3d4", true, 310),
            test_file(att_img_id, att_dir_id, "hero.png", false, 320),
        ];
        let mut local_archived = BTreeSet::new();
        local_archived.insert(folder_id);
        local_archived.insert(att_dir_id);
        let mut local_att = HashMap::new();
        local_att.insert(att_dir_id, note_id);

        let top = collect_archive_specs(&files, &local_archived, &local_att, root_id, None, "");
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].id, folder_id);
        // Descendant count excludes companion attachment folder and its image.
        assert_eq!(top[0].descendant_count, 1);

        let inside = collect_archive_specs(
            &files,
            &local_archived,
            &local_att,
            root_id,
            Some(folder_id),
            "",
        );
        assert_eq!(inside.iter().map(|s| s.id).collect::<Vec<_>>(), vec![note_id]);

        let search_hits =
            collect_archive_specs(&files, &local_archived, &local_att, root_id, None, "hero");
        assert!(search_hits.is_empty());
    }

    #[test]
    fn folder_view_keyboard_nav_browse_search_and_cmd_w_close() {
        use crate::shell::test_harness::HeadlessShell;

        let mut h = HeadlessShell::new();
        h.app.push(A::OpenFolderNewTab(h.vault.root_id));
        h.step(vec![]);
        h.app.blur_sidebar(&h.ctx);
        h.step(vec![]);

        // Empty search input focused -> Esc blurs it cleanly.
        let search_edit_id = Id::unique("folder_tab_search_input").with("edit");
        h.ctx.memory_mut(|m| m.request_focus(search_edit_id));
        h.step(vec![]);
        assert!(h.ctx.memory(|m| m.has_focus(search_edit_id)));
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(
            !h.ctx.memory(|m| m.has_focus(search_edit_id)),
            "Esc must blur empty folder search input"
        );

        // Focused empty search input -> ArrowDown blurs search and selects first folder chip (`Journal`).
        h.ctx.memory_mut(|m| m.request_focus(search_edit_id));
        h.step(vec![]);
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert!(!h.ctx.memory(|m| m.has_focus(search_edit_id)));
        assert_eq!(h.app.folder_view.browse_selected, Some(h.vault.journal_id));

        // ArrowRight steps to next folder chip (`Projects`); ArrowDown jumps into doc cards row (`Beta.md` or `Alpha.md`).
        h.press_key(Key::ArrowRight, Modifiers::NONE);
        assert_eq!(h.app.folder_view.browse_selected, Some(h.vault.projects_id));
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert!(
            matches!(h.app.folder_view.browse_selected, Some(id) if id == h.vault.alpha_id || id == h.vault.beta_id),
            "ArrowDown from folder chips row must step into document grid row"
        );
        let picked_doc = h.app.folder_view.browse_selected.unwrap();
        h.press_key(Key::Enter, Modifiers::NONE);
        assert_eq!(
            h.ready().workspace.current_tab_id(),
            Some(picked_doc),
            "Enter on selected L2 card must open the document"
        );

        // List mode keyboard navigation visits every folder sequentially without skipping,
        // and Esc clears selection.
        h.app.push(A::OpenFolderNewTab(h.vault.root_id));
        h.step(vec![]);
        h.app.blur_sidebar(&h.ctx);
        h.app.folder_view.layout = FolderLayout::List;
        h.step(vec![]);
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.folder_view.browse_selected, Some(h.vault.journal_id));
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(
            h.app.folder_view.browse_selected,
            Some(h.vault.projects_id),
            "ArrowDown in List view must visit sibling folder Projects instead of skipping it"
        );
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert!(
            matches!(h.app.folder_view.browse_selected, Some(id) if id == h.vault.alpha_id || id == h.vault.beta_id),
            "ArrowDown after last folder in List view must step into first document"
        );
        h.press_key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.folder_view.browse_selected, None);

        // Mixed search keyboard flow: type query, ↓ activates preview, ↑ cycles, Esc dismisses preview then clears query.
        h.ctx.memory_mut(|m| m.request_focus(search_edit_id));
        h.step(vec![]);
        h.type_text("a");
        h.step(vec![]);
        assert!(!h.app.folder_view.preview_active);
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert!(h.app.folder_view.preview_active);
        let first_idx = h.app.folder_view.selected_idx;
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert_ne!(h.app.folder_view.selected_idx, first_idx);
        h.press_key(Key::ArrowUp, Modifiers::NONE);
        assert_eq!(h.app.folder_view.selected_idx, first_idx);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(!h.app.folder_view.preview_active, "first Esc closes search preview");
        h.press_key(Key::Escape, Modifiers::NONE);
        let query_after_esc = match h.ready().workspace.current_dest() {
            Some(workspace_rs::tab::Destination::Search(st)) => st.query.clone(),
            _ => String::new(),
        };
        assert!(query_after_esc.is_empty(), "second Esc clears search query");

        // Cmd+W closes Folder Tab BOTH while search input is focused and while unfocused.
        let tabs_before = h.ready().workspace.tab_strip.len();
        h.ctx.memory_mut(|m| m.request_focus(search_edit_id));
        h.step(vec![]);
        assert!(h.ctx.memory(|m| m.has_focus(search_edit_id)));
        h.press_key(Key::W, Modifiers::COMMAND);
        assert_eq!(
            h.ready().workspace.tab_strip.len(),
            tabs_before - 1,
            "Cmd+W must close folder tab even while search input is focused"
        );

        h.app.push(A::OpenFolderNewTab(h.vault.root_id));
        h.step(vec![]);
        let tabs_before_unfocused = h.ready().workspace.tab_strip.len();
        h.ctx.memory_mut(|m| m.surrender_focus(search_edit_id));
        h.step(vec![]);
        h.press_key(Key::W, Modifiers::COMMAND);
        assert_eq!(
            h.ready().workspace.tab_strip.len(),
            tabs_before_unfocused - 1,
            "Cmd+W must close folder tab while search input is unfocused"
        );
    }

    #[test]
    #[ignore]
    fn render_folder_view_gallery_snapshots() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::path::PathBuf;
        use std::sync::{Arc, Mutex};
        use std::task::{Context as TaskContext, Poll, Wake, Waker};
        use std::thread::{self, Thread};
        use std::time::{Duration, Instant};

        use egui::{Context, FontDefinitions, RawInput, ViewportId};
        use egui_wgpu_renderer::egui_wgpu::{self, RendererOptions};
        use egui_wgpu_renderer::{OFFSCREEN_FORMAT, OffscreenFrame, render_offscreen};
        use lb::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
        use lb::model::core_config::{ClientType, Config};
        use lb::model::wire::WireFormat;
        use workspace_rs::file_cache::FileCache;
        use workspace_rs::theme::palette_v2::Mode;
        use workspace_rs::widgets::glyphon_cache::GlyphonCache;

        use crate::components::kit::elements;
        use crate::shell::session::{Ready, Session};

        struct ThreadWaker(Thread);
        impl Wake for ThreadWaker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        fn block_on<F: std::future::Future>(fut: F) -> F::Output {
            let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
            let mut cx = TaskContext::from_waker(&waker);
            let mut fut = std::pin::pin!(fut);
            loop {
                match fut.as_mut().poll(&mut cx) {
                    Poll::Ready(val) => return val,
                    Poll::Pending => thread::park(),
                }
            }
        }

        // 1) Spin up a 1-request local stub for `new-account-v2` so we get a 100% isolated in-memory Lb vault.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let addr = listener.local_addr().unwrap();
        let stub = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp_bytes = WireFormat::CLIENT_DEFAULT
                    .serialize(&Ok::<NewAccountResponse, ErrorWrapper<NewAccountError>>(
                        NewAccountResponse { last_synced: 1 },
                    ))
                    .unwrap();
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_bytes.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&resp_bytes);
                let _ = stream.flush();
            }
        });

        let cfg = Config {
            logs: false,
            stdout_logs: false,
            colored_logs: false,
            background_work: false,
            client_name: "desktop-gallery".into(),
            build_info: None,
            client_type: ClientType::Unknown,
            ..Default::default()
        };
        let net = lb::io::network::Network { client_type: cfg.client_type, ..Default::default() };
        let core = lb::blocking::Lb::in_memory(cfg, net).expect("in-memory lb");
        core.create_account("travis", &format!("http://{addr}"), false)
            .expect("create local account");
        let _ = stub.join();

        let root_id = core.get_root().unwrap().id;
        let f_projects = core.create_file("Projects", &root_id, FileType::Folder).unwrap();
        let f_journal = core.create_file("Journal", &root_id, FileType::Folder).unwrap();
        let f_archive = core.create_file("Archive", &root_id, FileType::Folder).unwrap();

        for n in ["Desktop Redesign.md", "Sync Engine.md", "Mobile Parity.md", "Canvas Perf.md"] {
            let d = core.create_file(n, &f_projects.id, FileType::Document).unwrap();
            core.write_document(d.id, format!("# {n}\n\nActive milestone tracking.").as_bytes())
                .unwrap();
        }
        for n in ["2026-12-08.md", "2026-12-09.md", "2026-12-10.md"] {
            let d = core.create_file(n, &f_journal.id, FileType::Document).unwrap();
            core.write_document(d.id, b"# Daily Notes\n\n- Reviewed folder view hierarchy").unwrap();
        }
        for n in ["2024 Retro.md", "2025 Q1.md", "2025 Q2.md", "Legacy Tokens.md", "Old Ideas.md"] {
            let d = core.create_file(n, &f_archive.id, FileType::Document).unwrap();
            core.write_document(d.id, b"# Archived\n\nKept for reference.").unwrap();
        }

        let readme = core.create_file("README.md", &root_id, FileType::Document).unwrap();
        core.write_document(
            readme.id,
            b"# Home Workspace\n\nWelcome to Lockbook. Everything in this folder is end-to-end encrypted and synced locally across your devices.\n\n- Keep active initiatives under **Projects** and daily captures in **Journal**.\n- Press `Cmd+K` from anywhere for contextual actions or `Cmd+O` to search titles and body text.\n",
        )
        .unwrap();

        let roadmap = core.create_file("Q4 Roadmap.md", &root_id, FileType::Document).unwrap();
        core.write_document(
            roadmap.id,
            b"# Q4 Desktop Roadmap\n\nShip the unified folder home, contextual command palette, and floating selection formatting.\n\n- [x] Unified Folder & Search tab\n- [x] Contextual Cmd+K command palette\n- [x] Layered isometric brand icon\n- [ ] Airy editorial folder layout\n- [ ] Inline collaboration presence\n",
        )
        .unwrap();

        let ds_notes = core
            .create_file("Design System Notes.md", &root_id, FileType::Document)
            .unwrap();
        core.write_document(
            ds_notes.id,
            b"# Design System Principles\n\nHierarchy comes from **spacing, typography, and subtle surface shifts** rather than stacked borders.\n\n## Rhythm\n- Outer canvas uses `app_bg` with `subtle_bg` for quiet elevation.\n- Keep resting controls borderless unless primary.\n- Match folder max width to editor column width.\n",
        )
        .unwrap();

        let arch_svg = core
            .create_file("Architecture.svg", &root_id, FileType::Document)
            .unwrap();
        core.write_document(
            arch_svg.id,
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 360 220">
  <path fill="none" stroke="#e5a93b" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round" d="M 38 44 L 136 44 L 136 96 L 38 96 Z"/>
  <path fill="none" stroke="#6ea8fe" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round" d="M 218 44 L 322 44 L 322 96 L 218 96 Z"/>
  <path fill="none" stroke="#a6b3c6" stroke-width="2.6" stroke-linecap="round" d="M 138 70 L 212 70 M 202 61 L 214 70 L 202 79"/>
  <path fill="none" stroke="#7bd88f" stroke-width="3.0" stroke-linecap="round" stroke-linejoin="round" d="M 118 140 L 244 140 L 244 190 L 118 190 Z"/>
  <path fill="none" stroke="#a6b3c6" stroke-width="2.4" stroke-linecap="round" d="M 88 98 C 88 128 118 164 116 164"/>
  <path fill="none" stroke="#a6b3c6" stroke-width="2.4" stroke-linecap="round" d="M 270 98 C 270 128 244 164 246 164"/>
  <path fill="none" stroke="#e5a93b" stroke-width="2.2" stroke-linecap="round" d="M 54 66 L 118 66 M 54 78 L 96 78"/>
  <path fill="none" stroke="#6ea8fe" stroke-width="2.2" stroke-linecap="round" d="M 234 66 L 304 66 M 234 78 L 284 78"/>
  <path fill="none" stroke="#7bd88f" stroke-width="2.2" stroke-linecap="round" d="M 136 162 L 226 162 M 136 174 L 198 174"/>
</svg>"##,
        )
        .unwrap();

        // Crisp procedural landscape PNG for live ImageViewer card preview
        let (pw, ph) = (360u32, 220u32);
        let mut img_rgba = vec![0u8; (pw * ph * 4) as usize];
        for y in 0..ph {
            for x in 0..pw {
                let u = x as f32 / pw as f32;
                let v = y as f32 / ph as f32;
                // Warm twilight sky gradient with sun glow + layered mountain silhouettes
                let sun_dx = u - 0.68;
                let sun_dy = (v - 0.36) * (ph as f32 / pw as f32);
                let sun_d = (sun_dx * sun_dx + sun_dy * sun_dy).sqrt();
                let glow = (1.0 - (sun_d / 0.34).min(1.0)).powf(2.2);
                let mut r = 24.0 + 46.0 * v + 195.0 * glow;
                let mut g = 28.0 + 36.0 * v + 128.0 * glow;
                let mut b = 44.0 + 34.0 * (1.0 - v) + 42.0 * glow;
                if sun_d < 0.055 {
                    r = 250.0;
                    g = 216.0;
                    b = 148.0;
                }
                let ridge1 = 0.56 + 0.07 * (u * 5.2).sin() + 0.03 * (u * 13.0).cos();
                let ridge2 = 0.67 + 0.08 * (u * 3.8 + 1.4).sin() + 0.025 * (u * 11.0).sin();
                let ridge3 = 0.79 + 0.05 * (u * 6.5 + 2.7).sin();
                if v > ridge3 {
                    r = 16.0;
                    g = 18.0;
                    b = 24.0;
                } else if v > ridge2 {
                    r = 28.0 + 18.0 * glow;
                    g = 30.0 + 12.0 * glow;
                    b = 40.0;
                } else if v > ridge1 {
                    r = 46.0 + 30.0 * glow;
                    g = 44.0 + 18.0 * glow;
                    b = 58.0;
                }
                let idx = ((y * pw + x) * 4) as usize;
                img_rgba[idx] = r.clamp(0.0, 255.0) as u8;
                img_rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
                img_rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
                img_rgba[idx + 3] = 255;
            }
        }
        let png_bytes = workspace_rs::preview::encode_png(img_rgba, [pw, ph]).unwrap();
        let hero_png = core.create_file("Mountain Dawn.png", &root_id, FileType::Document).unwrap();
        core.write_document(hero_png.id, &png_bytes).unwrap();

        let checklist = core
            .create_file("Release Checklist.md", &root_id, FileType::Document)
            .unwrap();
        core.write_document(
            checklist.id,
            b"# v26.12 Release Checklist\n\nVerify desktop gates before cutting the release build.\n\n1. Verify `Cmd+W` closes folder & search tabs\n2. Check Retina preview crispness on external monitors\n3. Confirm offline sync badge stays quiet\n",
        )
        .unwrap();

        let meeting = core
            .create_file("Meeting Notes.md", &root_id, FileType::Document)
            .unwrap();
        core.write_document(
            meeting.id,
            b"# Weekly Product Sync\n\n**Attendees:** Travis, Parth, Smail\n\n- Folder view should feel calm like Notion or Apple Pages, not a cramped dashboard.\n- Keep live previews crisp and legible without competing borders.\n",
        )
        .unwrap();

        let _ = core.pin_file(roadmap.id);
        let _ = core.pin_file(f_projects.id);

        // 2) Set up headless 2× Retina WGPU + Glyphon renderer (same pipeline as design_lab/snapshots.rs).
        let out_dir = std::env::var("FOLDER_GALLERY_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp/folder_gallery"));
        std::fs::create_dir_all(&out_dir).expect("create output dir");

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("headless wgpu adapter");
        let (device, wgpu_queue) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("headless wgpu device");

        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        elements::register_phosphor_weights(&mut fonts);
        ctx.set_fonts(fonts);
        ctx.data_mut(|d| d.insert_temp(Id::unique("design_fonts_installed"), ()));
        egui_extras::install_image_loaders(&ctx);
        let font_system = workspace_rs::register_font_system(&ctx);

        let samples = 4u32;
        let mut egui_renderer = egui_wgpu::Renderer::new(
            &device,
            OFFSCREEN_FORMAT,
            RendererOptions { msaa_samples: samples, ..Default::default() },
        );
        workspace_rs::register_render_callback_resources(
            &device,
            &wgpu_queue,
            OFFSCREEN_FORMAT,
            &mut egui_renderer,
            Arc::clone(&font_system),
            samples,
        );

        let spec_pdf = core.create_file("Spec.pdf", &root_id, FileType::Document).unwrap();
        let parser_rs = core.create_file("Parser.rs", &root_id, FileType::Document).unwrap();
        core.write_document(parser_rs.id, b"fn main() { println!(\"hello\"); }\n").unwrap();

        let files = FileCache::new(&core).expect("init file cache");
        let ready = Ready::new(core, files, &ctx, None);
        let mut app = ShellApp::default();
        app.settings.theme_mode = crate::components::ModePreference::Dark;
        app.settings.zen_mode = false;
        app.settings.pinned_folders = vec![f_projects.id];
        app.sidebar_open = true;
        app.session = Session::Ready(Box::new(ready));
        // Open tabs of every icon kind so we can review active + inactive neutral layered SVG icons in the tab strip!
        app.push(A::OpenFile(roadmap.id));
        app.push(A::OpenFileNewTab(arch_svg.id));
        app.push(A::OpenFileNewTab(hero_png.id));
        app.push(A::OpenFileNewTab(spec_pdf.id));
        app.push(A::OpenFileNewTab(parser_rs.id));
        app.push(A::OpenFolderNewTab(f_projects.id));
        app.push(A::OpenFolderNewTab(root_id));

        let ppp = 2.0_f32;
        let points = vec2(1240.0, 860.0);
        let started = Instant::now();
        let glyphon = ctx.data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(Id::NULL));

        let render_frame = |ctx: &Context,
                                egui_renderer: &mut egui_wgpu::Renderer,
                                app: &mut ShellApp,
                                pts: egui::Vec2,
                                frames: usize,
                                click_pos: Option<egui::Pos2>,
                                filename: Option<&str>| {
            let mut last_out = None;
            for f in 0..frames {
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), pts)),
                    time: Some(started.elapsed().as_secs_f64()),
                    focused: true,
                    ..Default::default()
                };
                if let Some(p) = click_pos {
                    if f == 1 {
                        input.events.push(egui::Event::PointerMoved(p));
                    } else if f == 2 {
                        input.events.push(egui::Event::PointerButton {
                            pos: p,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        });
                    } else if f == 3 {
                        input.events.push(egui::Event::PointerButton {
                            pos: p,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
                input
                    .viewports
                    .entry(ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);

                if let Some(cache) = &glyphon {
                    cache.lock().unwrap().begin_frame();
                }
                let mut out = ctx.run_pass(input, |ctx| app.ui(ctx));
                if let Some(cache) = &glyphon {
                    cache.lock().unwrap().end_frame();
                }

                if f + 1 == frames {
                    last_out = Some(out);
                } else {
                    for (id, deltas) in out.textures_delta.set.drain() {
                        for delta in &deltas {
                            egui_renderer.update_texture(&device, &wgpu_queue, id, delta);
                        }
                    }
                    for id in out.textures_delta.free.drain() {
                        egui_renderer.free_texture(&id);
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
            if let (Some(fname), Some(final_out)) = (filename, last_out) {
                let size_px = [(pts.x * ppp).round() as u32, (pts.y * ppp).round() as u32];
                let ds = DesktopDs::resolve(ctx);
                let clear = ds.cs.neutral.app_bg().to_normalized_gamma_f32();
                let frame = OffscreenFrame {
                    paint_jobs: ctx.tessellate(final_out.shapes, final_out.pixels_per_point),
                    textures: final_out.textures_delta,
                    size_in_pixels: size_px,
                    pixels_per_point: final_out.pixels_per_point,
                    clear: wgpu::Color {
                        r: clear[0] as f64,
                        g: clear[1] as f64,
                        b: clear[2] as f64,
                        a: 1.0,
                    },
                };
                let mut pixels =
                    render_offscreen(&device, &wgpu_queue, egui_renderer, frame, samples)
                        .expect("offscreen render failed");
                for px in pixels.chunks_mut(4) {
                    px[3] = 255;
                }
                let png = workspace_rs::preview::encode_png(pixels, size_px).expect("encode png");
                let path = out_dir.join(fname);
                std::fs::write(&path, png).expect("write png");
                println!("wrote {}", path.display());
            }
        };

        // 1) Render L2 Home view with full multi-type tab strip (active + neutral inactive layered SVG icons!)
        render_frame(&ctx, &mut egui_renderer, &mut app, points, 26, None, Some("l2_home_final.png"));

        // 2) Verify clicking the center of the Markdown grid card (`Design System Notes`, col 1 row 0) OPENS it!
        //    In L2 at 1240x860 with ~240pt sidebar, right pane starts ~240..1240 (1000pt), centered 900pt column = 290..1190.
        //    Col 1 card sits around x=760..1190, y=380..570 -> center (960, 450).
        render_frame(&ctx, &mut egui_renderer, &mut app, points, 8, Some(pos2(960.0, 450.0)), None);
        let opened_dest = app
            .session
            .ready()
            .and_then(|r| r.workspace.current_dest().cloned());
        assert_eq!(
            opened_dest,
            Some(workspace_rs::tab::Destination::File(ds_notes.id)),
            "clicking a Markdown grid tile must open that Markdown document!"
        );

        // 3) Render Scoped-first + Elsewhere-below search inside `Projects` searching "Sync"
        //    with the search input focused so both the `in Projects ×` chip and `SoftGlow` focus halo show!
        app.push(A::OpenFolder(f_projects.id));
        render_frame(&ctx, &mut egui_renderer, &mut app, points, 4, None, None);
        if let Some(r) = app.session.ready_mut() {
            if let Some(tid) = r.workspace.current_tab {
                if let Some(slot) = r.workspace.tab_strip.iter_mut().find(|s| s.id == tid) {
                    if let workspace_rs::tab::Destination::Search(st) = &mut slot.place.dest {
                        st.query = "Sync".to_string();
                    }
                }
            }
        }
        app.folder_view.focus_search = true;
        render_frame(&ctx, &mut egui_renderer, &mut app, points, 18, None, Some("search_chip_and_halo.png"));

        // 4) Collapse sidebar via `ToggleSidebar` (which persists `zen_mode = true`) and verify
        //    the 44pt Mirror Icon Rail renders cleanly when collapsed!
        app.push(A::OpenFolder(root_id));
        app.push(A::ToggleSidebar);
        render_frame(&ctx, &mut egui_renderer, &mut app, points, 24, None, Some("icon_rail_collapsed.png"));
        assert!(!app.sidebar_open, "sidebar must be collapsed");
        assert!(app.docked_sidebar_w <= 0.5, "collapsed sidebar must settle to docked_w = 0");

        // 4) Render dedicated 2× Retina Layered SVG Active vs Inactive Neutral Icon Review Sheet (Dark + Light!)
        let sheet_pts = vec2(920.0, 560.0);
        let icons_all = [
            FileIcon::Lockbook,
            FileIcon::Folder,
            FileIcon::FolderOpen,
            FileIcon::Note,
            FileIcon::Drawing,
            FileIcon::Image,
            FileIcon::Pdf,
            FileIcon::Code,
        ];
        let mut sheet_out = None;
        for f in 0..4 {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), sheet_pts)),
                time: Some(started.elapsed().as_secs_f64()),
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .entry(ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(ppp);
            if let Some(cache) = &glyphon {
                cache.lock().unwrap().begin_frame();
            }
            let mut out = ctx.run_pass(input, |ctx| {
                let dark_ds = DesktopDs::from_color_system(
                    crate::components::kit::color::ColorSystem::derive(
                        crate::components::kit::color::ThemeSeed::mnemonic(),
                        Mode::Dark,
                    ),
                );
                let light_ds = DesktopDs::from_color_system(
                    crate::components::kit::color::ColorSystem::derive(
                        crate::components::kit::color::ThemeSeed::mnemonic(),
                        Mode::Light,
                    ),
                );
                ctx.root_ui(|root| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(root, |ui| {
                        let full = ui.max_rect();
                        let half_h = full.height() * 0.5;
                        for (mi, (ds_m, title)) in [(dark_ds, "DARK MODE"), (light_ds, "LIGHT MODE")].iter().enumerate() {
                            let band = Rect::from_min_size(
                                pos2(full.left(), full.top() + mi as f32 * half_h),
                                vec2(full.width(), half_h),
                            );
                            ui.painter().rect_filled(band, 0.0, ds_m.cs.neutral.app_bg());
                            if mi == 1 {
                                ui.painter().hline(
                                    band.left()..=band.right(),
                                    band.top(),
                                    Stroke::new(1.0, ds_m.cs.neutral.border_subtle()),
                                );
                            }
                            let (hsh, hm) = prepare_custom(
                                ui.ctx(),
                                title,
                                11.0,
                                14.0,
                                Weight::Strong,
                                ds_m.cs.muted_text,
                                200.0,
                                1,
                                false,
                                false,
                            );
                            paint_on_baseline(ui.painter(), hsh, hm, band.left() + 24.0, band.top() + 28.0);

                            // Simulated realistic tab strip preview row (first tab active, rest inactive neutral)
                            let strip = Rect::from_min_size(
                                pos2(band.left() + 24.0, band.top() + 42.0),
                                vec2(band.width() - 48.0, 36.0),
                            );
                            ui.painter().rect_filled(strip, CornerRadius::same(8), ds_m.cs.neutral.subtle_bg());
                            ui.painter().rect_stroke(strip, CornerRadius::same(8), Stroke::new(1.0, ds_m.cs.neutral.border_subtle()), egui::StrokeKind::Inside);
                            let tab_w = (strip.width() - 8.0) / icons_all.len() as f32;
                            for (ti, icon) in icons_all.iter().enumerate() {
                                let tr = Rect::from_min_size(
                                    pos2(strip.left() + 4.0 + ti as f32 * tab_w, strip.top() + 4.0),
                                    vec2(tab_w - 2.0, 28.0),
                                );
                                let is_act = ti == 0 || ti == 4;
                                if is_act {
                                    ui.painter().rect_filled(tr, CornerRadius::same(6), ds_m.cs.neutral.app_bg());
                                    ui.painter().rect_stroke(tr, CornerRadius::same(6), Stroke::new(1.0, ds_m.cs.neutral.border_subtle()), egui::StrokeKind::Inside);
                                }
                                let variant = if is_act {
                                    crate::components::kit::file_icons::FileIconVariant::LayeredSvg
                                } else {
                                    crate::components::kit::file_icons::FileIconVariant::LayeredSvgNeutral
                                };
                                crate::components::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(tr.left() + 15.0, tr.center().y),
                                    15.0,
                                    *icon,
                                    variant,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );
                                let (tsh, tm) = prepare_custom(
                                    ui.ctx(),
                                    icon.label(),
                                    11.5,
                                    14.0,
                                    if is_act { Weight::Strong } else { Weight::Regular },
                                    if is_act { ds_m.cs.neutral.text_high() } else { ds_m.cs.neutral.text_low() },
                                    tab_w - 30.0,
                                    1,
                                    false,
                                    false,
                                );
                                paint_on_baseline(ui.painter(), tsh, tm, tr.left() + 27.0, tr.center().y + tm.ascender_h * 0.5);
                            }

                            // 8-column detail cards comparing Active (top) vs Inactive Neutral (bottom) at 28pt + 16pt
                            let col_w = (band.width() - 48.0 - 7.0 * 10.0) / 8.0;
                            for (ci, icon) in icons_all.iter().enumerate() {
                                let cr = Rect::from_min_size(
                                    pos2(band.left() + 24.0 + ci as f32 * (col_w + 10.0), band.top() + 92.0),
                                    vec2(col_w, 162.0),
                                );
                                ui.painter().rect_filled(cr, CornerRadius::same(10), ds_m.cs.neutral.subtle_bg());
                                ui.painter().rect_stroke(cr, CornerRadius::same(10), Stroke::new(1.0, ds_m.cs.neutral.border_subtle()), egui::StrokeKind::Inside);

                                // Active (color)
                                crate::components::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x - 14.0, cr.top() + 36.0),
                                    28.0,
                                    *icon,
                                    crate::components::kit::file_icons::FileIconVariant::LayeredSvg,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );
                                crate::components::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x + 20.0, cr.top() + 40.0),
                                    15.0,
                                    *icon,
                                    crate::components::kit::file_icons::FileIconVariant::LayeredSvg,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );

                                ui.painter().hline((cr.left() + 10.0)..=(cr.right() - 10.0), cr.top() + 68.0, Stroke::new(1.0, ds_m.cs.neutral.border_subtle()));

                                // Inactive (neutral)
                                crate::components::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x - 14.0, cr.top() + 102.0),
                                    28.0,
                                    *icon,
                                    crate::components::kit::file_icons::FileIconVariant::LayeredSvgNeutral,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );
                                crate::components::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x + 20.0, cr.top() + 106.0),
                                    15.0,
                                    *icon,
                                    crate::components::kit::file_icons::FileIconVariant::LayeredSvgNeutral,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );

                                let (lsh, lm) = prepare_custom(
                                    ui.ctx(),
                                    icon.label(),
                                    11.0,
                                    14.0,
                                    Weight::Strong,
                                    ds_m.cs.neutral.text_high(),
                                    col_w - 8.0,
                                    1,
                                    false,
                                    false,
                                );
                                paint_on_baseline(ui.painter(), lsh, lm, cr.center().x - lm.box_rect.width() * 0.5, cr.bottom() - 14.0);
                            }
                        }
                    });
                });
            });
            if let Some(cache) = &glyphon {
                cache.lock().unwrap().end_frame();
            }
            if f == 3 {
                sheet_out = Some(out);
            } else {
                for (id, deltas) in out.textures_delta.set.drain() {
                    for delta in &deltas {
                        egui_renderer.update_texture(&device, &wgpu_queue, id, delta);
                    }
                }
                for id in out.textures_delta.free.drain() {
                    egui_renderer.free_texture(&id);
                }
            }
        }
        if let Some(final_out) = sheet_out {
            let size_px = [(sheet_pts.x * ppp).round() as u32, (sheet_pts.y * ppp).round() as u32];
            let frame = OffscreenFrame {
                paint_jobs: ctx.tessellate(final_out.shapes, final_out.pixels_per_point),
                textures: final_out.textures_delta,
                size_in_pixels: size_px,
                pixels_per_point: final_out.pixels_per_point,
                clear: wgpu::Color::BLACK,
            };
            let mut pixels =
                render_offscreen(&device, &wgpu_queue, &mut egui_renderer, frame, samples)
                    .expect("offscreen render failed");
            for px in pixels.chunks_mut(4) {
                px[3] = 255;
            }
            let png = workspace_rs::preview::encode_png(pixels, size_px).expect("encode png");
            let path = out_dir.join("tab_icons_review.png");
            std::fs::write(&path, png).expect("write png");
            println!("wrote {}", path.display());
        }
    }
}
