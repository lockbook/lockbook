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

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{Local, TimeZone};
use egui::{
    Align, Color32, CornerRadius, Id, Key, Layout, Mesh, Modifiers, Rect, Sense, Shape, Stroke, Ui,
    pos2, vec2,
};
use lb::Uuid;
use lb::model::file::{FileColor, ShareMode};
use lb::model::file_metadata::FileType;
use lb::search::{PathSearcher, SearchFilter};
use workspace_rs::file_cache::FilesExt;
use workspace_rs::search::{BrowseMode, SearchState};

use workspace_rs::show::DocType;
use workspace_rs::workspace::ThreadBadge;
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, SurfaceGround, activated},
    kit::controls::MenuEntry,
    kit::elements::{IconStyle, paint_icon_centered},
    kit::file_icons::{FileIcon, paint_thread_badge_dot},
    kit::file_row::{FileRow, FileRowState, paint_vault_icon},
    kit::input::{InputSize, TextInput},
    kit::scroll::{Edge, Extent, ScrollPort, ScrollView},
    kit::space::Space as DsSpace,
    kit::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, ThemeExt, claim, display_file_name, phosphor, place_at};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::commands::{
    Command, CommandId, CommandScope, Keymap, action_for_menu_id, commands_to_menu_entries,
    file_lifecycle_commands,
};
use crate::shell::ops::is_pinned_item;
use crate::shell::prefs::relative_modified;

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

/// Persistent UI state for the unified Folder / Recents / Shared / Search tab.
pub struct FolderViewState {
    pub layout: FolderLayout,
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
    /// Local session open timestamps (`unix_ms`) blended into Recents so
    /// recently *viewed* documents surface alongside recently edited ones.
    pub opened_at_ms: HashMap<Uuid, i64>,
    search_engine: MixedSearchState,
}

impl Default for FolderViewState {
    fn default() -> Self {
        Self {
            layout: FolderLayout::Grid,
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
            opened_at_ms: HashMap::new(),
            search_engine: MixedSearchState::default(),
        }
    }
}

impl FolderViewState {
    pub fn record_opened(&mut self, id: Uuid) {
        let now = chrono::Utc::now().timestamp_millis();
        self.opened_at_ms.insert(id, now);
    }

    pub fn reset_search_ui(&mut self) {
        self.preview_active = false;
        self.selected_idx = 0;
        self.scope_cleared = false;
        self.expanded_snippets.clear();
        self.browse_selected = None;
        self.browse_reveal = None;
        self.search_reveal = false;
    }
}

/// Paint the unified Folder / Recents / Shared / Mixed Search tab inside `rect`.
#[allow(clippy::too_many_arguments)]
pub fn show(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    search_state: SearchState, queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());

    if search_state.browse == BrowseMode::Shared
        && app
            .session
            .ready()
            .is_some_and(|r| r.workspace.has_unseen_shares())
    {
        queue.push(A::MarkSharesSeen);
    }

    let mut next_state = search_state.clone();
    let searching = !next_state.query.trim().is_empty();

    let (root_id, folder_id, folder_title) = {
        let Some(ready) = app.session.ready() else {
            claim(ui, rect);
            return;
        };
        let files = ready.workspace.files.read().unwrap();
        let root_id = files.root().id;
        let folder_id = if next_state.scope_path.is_empty() {
            root_id
        } else {
            files
                .by_path(&next_state.scope_path)
                .map(|f| f.id)
                .unwrap_or(root_id)
        };
        let title = match next_state.browse {
            BrowseMode::Recents => "Recents".to_string(),
            BrowseMode::Shared => "Shared".to_string(),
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
    let editor_max_w = editor_column_max_w(app);
    let (_, header_inner_w) = folder_column_metrics(rect.width(), editor_max_w);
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

        let (h_pad, inner_w) = folder_column_metrics(header_rect.width(), editor_max_w);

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
        if next_state.query.trim().is_empty() {
            app.folder_view.preview_active = false;
            app.folder_view.scope_cleared = false;
            if let Some(r) = app.session.ready_mut() {
                r.workspace.set_preview(None);
            }
        }
    }

    // ── Main Stage: Mixed Search (M3) when typing, else Folder / Recents / Shared ──
    if !next_state.query.trim().is_empty() {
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
        match next_state.browse {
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
        }
    }

    // Persist any query / scope / browse changes back onto the Workspace tab & history.
    if next_state != search_state {
        if let Some(r) = app.session.ready_mut() {
            r.workspace.update_active_browse_state(&next_state);
        }
    }

    claim(ui, rect);
}

fn paint_split_new_button(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, right_x: f32, cy: f32, folder_id: Uuid,
    queue: &mut Vec<Action>,
) -> f32 {
    // F1 split primary button: 1-click `✎ New note` on the left, `▾` menu cap on the right.
    let h = 28.0;
    let main_w = 96.0;
    let drop_w = 26.0;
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
    ui.painter().rect_stroke(
        full_r,
        corners,
        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
        egui::StrokeKind::Inside,
    );
    ui.painter().vline(
        main_r.right(),
        (full_r.top() + 6.0)..=(full_r.bottom() - 6.0),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border()),
    );

    paint_icon_centered(
        ui.painter(),
        pos2(main_r.left() + 15.0, cy),
        phosphor::NOTE_PENCIL,
        13.0,
        ds.el().icon_style,
        ds.cs.neutral.text_high(),
    );
    let (lsh, lm) = prepare_custom(
        ui.ctx(),
        "New note",
        12.0,
        16.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        main_w - 28.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), lsh, lm, main_r.left() + 26.0, cy + lm.ascender_h * 0.5);

    paint_icon_centered(
        ui.painter(),
        drop_r.center(),
        phosphor::CARET_DOWN,
        11.0,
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
    if drop_resp.clicked() {
        ds::toggle_popup(
            ui.ctx(),
            menu_id,
            pos2(full_r.right() - 184.0, full_r.bottom() + 4.0),
            drop_r,
        );
    }
    if ds::is_popup_open(ui.ctx(), menu_id) {
        let entries = vec![
            MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread…", None),
            MenuEntry::item("new_folder", Some(phosphor::FOLDER_PLUS), true, "New Folder…", None),
            MenuEntry::item("new_drawing", Some(phosphor::PAINT_BRUSH), true, "New Drawing…", None),
            MenuEntry::Separator,
            MenuEntry::item("import", Some(phosphor::DOWNLOAD_SIMPLE), false, "Import…", None),
        ];
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 184.0, &entries) {
            match cmd {
                "new_thread" => {
                    queue.push(A::OpenCreateKind(crate::shell::action::CreateKind::Thread));
                }
                "new_folder" => queue.push(A::OpenCreate {
                    folder: Some(folder_id),
                    alongside: None,
                    is_folder: true,
                }),
                "new_drawing" => {
                    queue.push(A::OpenCreateKind(crate::shell::action::CreateKind::Drawing));
                }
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
    let row1_h = 34.0;
    let cy = rect.top() + row1_h * 0.5;
    let mut tx = rect.left();
    if state.browse == BrowseMode::Folder {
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
    if state.browse == BrowseMode::Folder {
        right_edge = paint_split_new_button(app, ui, ds, right_edge, cy, folder_id, queue) - 8.0;
    }

    // Quiet ghost layout toggle (no bordered segmented chrome)
    let lay_r = Rect::from_center_size(pos2(right_edge - 14.0, cy), vec2(28.0, 28.0));
    let (lay_resp, _) = place_at(ui, lay_r, Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
        Button::icon_only(
            &ds.cs,
            crate::components::ds::kit::button::Emphasis::Ghost,
            if app.folder_view.layout == FolderLayout::Grid {
                SQUARES_FOUR
            } else {
                phosphor::LIST_BULLETS
            },
        )
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id("l2_layout_btn"))
        .show(ui)
    });
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &lay_resp,
        if app.folder_view.layout == FolderLayout::Grid {
            "Switch to list view"
        } else {
            "Switch to grid view"
        },
        None,
    );
    if activated(&lay_resp) {
        app.folder_view.layout = if app.folder_view.layout == FolderLayout::Grid {
            FolderLayout::List
        } else {
            FolderLayout::Grid
        };
    }
    right_edge = lay_r.left() - 4.0;

    match state.browse {
        BrowseMode::Folder => {
            let sort_lbl = match app.folder_view.sort {
                FolderSort::Alphabetical => "A–Z",
                FolderSort::Recent => "Recent",
            };
            let sort_menu_id = Id::unique("l2_sort_menu");
            let sort_open = ds::is_popup_open(ui.ctx(), sort_menu_id);
            let sort_w = 66.0;
            let sort_r = Rect::from_center_size(pos2(right_edge - sort_w * 0.5, cy), vec2(sort_w, 28.0));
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
                let grp_w = 88.0;
                let grp_r = Rect::from_center_size(pos2(right_edge - grp_w * 0.5, cy), vec2(grp_w, 28.0));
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
            let dir_w = 82.0;
            let dir_r = Rect::from_center_size(pos2(right_edge - dir_w * 0.5, cy), vec2(dir_w, 28.0));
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
        BrowseMode::Recents => {}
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
    let hint = match state.browse {
        BrowseMode::Recents => "Search recent…".to_string(),
        BrowseMode::Shared => "Search shared…".to_string(),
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
        if let Some(kbd) = nav_search_kbd {
            inp = inp.trailing_meta(kbd);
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
    let show_scope_chip =
        state.browse == BrowseMode::Folder && !is_root && !app.folder_view.scope_cleared;
    let scope_chip_lbl = format!("in {folder_title}");
    let hint = if show_scope_chip {
        "Search files & content…".to_string()
    } else {
        match state.browse {
            BrowseMode::Recents => "Search recent files…".to_string(),
            BrowseMode::Shared => "Search shared files…".to_string(),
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
    let (mut subfolders, mut docs, readme_id) = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let files = ready.workspace.files.read().unwrap();
        let local = &app.settings.local_file_colors;
        let mut subs = Vec::new();
        let mut docs = Vec::new();
        let mut readme = None;
        for f in files.children(folder_id) {
            if app.is_archived_file(f) {
                continue;
            }
            let pinned = is_pinned_item(app, f.id);
            let shared = !f.shares.is_empty();
            let child_count = if f.is_folder() {
                files
                    .children(f.id)
                    .into_iter()
                    .filter(|c| !app.is_archived_file(c))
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
        subs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        match app.folder_view.sort {
            FolderSort::Alphabetical => {
                docs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
            }
            FolderSort::Recent => {
                docs.sort_by_key(|d| std::cmp::Reverse(d.last_modified));
            }
        }
        (subs, docs, readme)
    };

    let layout = app.folder_view.layout;
    let sort = app.folder_view.sort;
    let (h_pad, inner_w) = folder_column_metrics(rect.width(), editor_column_max_w(app));

    let grid_docs: Vec<FolderEntry> = docs
        .iter()
        .filter(|d| Some(d.id) != readme_id)
        .cloned()
        .collect();
    let mut nav_rows: Vec<Vec<(Uuid, bool)>> = Vec::new();
    if sort == FolderSort::Alphabetical && !subfolders.is_empty() {
        push_chunked_rows(&mut nav_rows, &subfolders, folder_chip_cols(inner_w));
    }
    if let Some(rid) = readme_id {
        if layout == FolderLayout::Grid {
            nav_rows.push(vec![(rid, false)]);
        }
    }
    if !docs.is_empty() {
        match layout {
            FolderLayout::Grid => {
                if !grid_docs.is_empty() {
                    push_chunked_rows(&mut nav_rows, &grid_docs, card_grid_cols(inner_w));
                }
            }
            FolderLayout::List => {
                push_chunked_rows(&mut nav_rows, &docs, 1);
            }
        }
    } else if sort == FolderSort::Recent && !subfolders.is_empty() {
        push_chunked_rows(&mut nav_rows, &subfolders, folder_chip_cols(inner_w));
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

                        // Soft 3-column subfolder tiles above files in A–Z mode
                        if sort == FolderSort::Alphabetical && !subfolders.is_empty() {
                            paint_folder_chips(
                                app, ui, port, global_ds, ds, inner_w, &subfolders, queue,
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

                        // Files (Spacious 2-column live preview grid, or List).
                        // In Grid mode, omit `readme_id` when already rendered in the
                        // inline README rail above so we neither duplicate the card
                        // nor render the same live preview widget twice in one frame.
                        if !docs.is_empty() {
                            match layout {
                                FolderLayout::Grid => {
                                    if !grid_docs.is_empty() {
                                        if painted_any {
                                            ui.add_space(section_gap);
                                        }
                                        paint_card_grid(
                                            app, ui, port, global_ds, ds, inner_w, &grid_docs,
                                            None, queue,
                                        );
                                    }
                                }
                                FolderLayout::List => {
                                    if painted_any {
                                        ui.add_space(section_gap);
                                    }
                                    paint_file_list(
                                        app, ui, port, global_ds, ds, inner_w, &docs, None, queue,
                                    );
                                }
                            }
                        } else if sort == FolderSort::Recent && !subfolders.is_empty() {
                            if painted_any {
                                ui.add_space(section_gap);
                            }
                            paint_folder_chips(
                                app, ui, port, global_ds, ds, inner_w, &subfolders, queue,
                            );
                        }

                        let _ = (&mut subfolders, &mut docs);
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
        let _ = place_at(ui, body_r, Layout::top_down(Align::Min), |ui| {
            let _ = ready.workspace.show_card_preview(ui, readme_id);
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
        let resp = ui.interact(r, ui.scope_id().with(("fchip", f.id)), Sense::click());
        let menu_id = Id::unique(("fchip_menu", f.id));
        let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
        let hovered = resp.hovered() || menu_open;
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let fill = if kb_selected {
            ds.cs.accent().subtle_bg()
        } else if hovered {
            ds.cs.neutral.ui_bg_hover()
        } else {
            ds.cs.neutral.subtle_bg()
        };
        ui.painter().rect_filled(r, CornerRadius::same(10), fill);
        if kb_selected {
            ui.painter().rect_stroke(
                r,
                CornerRadius::same(10),
                Stroke::new(1.5, ds.cs.accent().border()),
                egui::StrokeKind::Inside,
            );
        }

        let cy = r.center().y;
        let item_ds = global_ds.with_file_color(f.effective_color);
        paint_vault_icon(
            ui,
            pos2(r.left() + 24.0, cy),
            20.0,
            FileIcon::Folder,
            ds.el(),
            &item_ds.cs,
            false,
            None,
        );

        let mut right_edge = r.right() - 14.0;
        let count_str = if f.child_count == 1 {
            "1 item".to_string()
        } else {
            format!("{}", f.child_count)
        };
        let (csh, cm) = prepare_custom(
            ui.ctx(),
            &count_str,
            11.0,
            14.0,
            Weight::Regular,
            ds.cs.muted_text,
            48.0,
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

        if let Some(ready) = app.session.ready() {
            let files = ready.workspace.files.read().unwrap();
            let live = app.presence.peers_under_folder(&*files, f.id);
            if !live.is_empty() {
                let avatars = ds::presence_avatars(&live);
                let pw = ds::paint_presence_ring_stack(
                    ui,
                    ds,
                    right_edge,
                    cy,
                    7.0,
                    &avatars,
                    fill,
                    Some(ui.scope_id().with(("fchip_presence", f.id))),
                );
                right_edge -= pw + 8.0;
            }
        }

        if f.pinned {
            paint_icon_centered(
                ui.painter(),
                pos2(right_edge - 6.0, cy),
                phosphor::PUSH_PIN,
                11.0,
                ds.el().icon_style,
                ds.cs.warning().text_low(),
            );
            right_edge -= 16.0;
        }

        let name_x = r.left() + 42.0;
        let name_w = (right_edge - name_x).max(32.0);
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &f.name,
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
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
                f.id, &f.name, true, false, false, f.pinned, true, false, None,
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

/// Optional per-card metadata for Recents/Shared views (parent folder crumb + provenance).
struct CardExtra {
    crumb: String,
    crumb_folder: Option<Uuid>,
    read_only: bool,
    unseen: bool,
    unfiled_share: bool,
    from_user: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn paint_card_grid(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    max_w: f32, items: &[FolderEntry], extras: Option<&HashMap<Uuid, CardExtra>>,
    queue: &mut Vec<Action>,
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

        let menu_id = Id::unique(("fcard_menu", item.id));
        let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
        let icon = ds::file_icon_for(&item.name, false, false);
        let is_visual_media = matches!(icon, FileIcon::Drawing | FileIcon::Image);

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
        let hovered = ui.rect_contains_pointer(card_r) || menu_open;
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let border_col = if kb_selected {
            ds.cs.accent().border()
        } else if hovered {
            ds.cs.neutral.border_hover()
        } else {
            ds.cs.neutral.border_subtle()
        };
        let border_w = if kb_selected { 1.5 } else { 1.0 };
        ui.painter()
            .rect_filled(card_r, CornerRadius::same(10), ds.cs.neutral.subtle_bg());

        // Live Presentation::Card preview stage: full-bleed for visual media (drawings/images),
        // crisp 14×13pt inset + 28pt soft bottom fade for miniature Markdown/text documents.
        let vp_bg = ds.cs.neutral.app_bg();
        ui.painter().rect_filled(
            vp_r,
            CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 },
            vp_bg,
        );
        let item_ds = global_ds.with_file_color(item.effective_color);
        let painted_live = if let Some(ready) = app.session.ready_mut() {
            let content_vp = if is_visual_media {
                vp_r.shrink(1.0)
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
            let (ok, _) = place_at(ui, content_vp, Layout::top_down(Align::Min), |ui| {
                ready.workspace.show_card_preview(ui, item.id)
            });
            if let Some(s) = saved {
                ui.ctx().set_lb_theme(s);
            }
            ok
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
            paint_vault_icon(ui, vp_r.center(), 26.0, icon, ds.el(), &item_ds.cs, false, None);
        }

        // Allocate the card's click interaction *after* `show_card_preview` so internal
        // preview widgets (e.g. MarkdownEditor scroll/canvas blocks) never swallow card clicks,
        // and *before* Pin / More / Crumb controls so those sit cleanly on top.
        let resp = ui.interact(card_r, ui.scope_id().with(("fcard", item.id)), Sense::click());

        // Hover quick-actions pill (`Pin` + `•••`) in bottom-right of preview stage
        let mut quick_action_clicked = false;
        if hovered || item.pinned {
            let pin_resp =
                ui.interact(pin_r, ui.scope_id().with(("fcard_pin", item.id)), Sense::click());
            let pin_fill = if pin_resp.hovered() {
                ds.cs.neutral.ui_bg_hover()
            } else {
                ds.cs.neutral.subtle_bg()
            };
            let pin_ink = if item.pinned {
                ds.cs.accent().text_low()
            } else if pin_resp.hovered() {
                ds.cs.neutral.text_high()
            } else {
                ds.cs.neutral.text_low()
            };
            ui.painter().rect_filled(pin_r, CornerRadius::same(6), pin_fill);
            ui.painter().rect_stroke(
                pin_r,
                CornerRadius::same(6),
                Stroke::new(1.0, ds.cs.neutral.border()),
                egui::StrokeKind::Inside,
            );
            paint_icon_centered(
                ui.painter(),
                pin_r.center(),
                phosphor::PUSH_PIN,
                12.0,
                if item.pinned { IconStyle::Fill } else { ds.el().icon_style },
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
            let more_fill = if more_resp.hovered() || menu_open {
                ds.cs.neutral.ui_bg_hover()
            } else {
                ds.cs.neutral.subtle_bg()
            };
            ui.painter().rect_filled(more_r, CornerRadius::same(6), more_fill);
            ui.painter().rect_stroke(
                more_r,
                CornerRadius::same(6),
                Stroke::new(1.0, ds.cs.neutral.border()),
                egui::StrokeKind::Inside,
            );
            paint_icon_centered(
                ui.painter(),
                more_r.center(),
                phosphor::DOTS_THREE,
                13.5,
                ds.el().icon_style,
                if more_resp.hovered() || menu_open {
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
            ds.el(),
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
                ds.cs.neutral.subtle_bg(),
                &ds.cs,
            );
        }

        let extra = extras.and_then(|e| e.get(&item.id));
        let mod_str = relative_modified(item.last_modified);
        let meta_str = if let Some(ex) = extra {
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
        } else {
            mod_str.clone()
        };

        let mut right_edge = cap_r.right() - 14.0;
        if extra.is_some_and(|ex| ex.unseen) {
            ui.painter()
                .circle_filled(pos2(right_edge - 3.0, cy), 3.0, ds.cs.accent().solid());
            right_edge -= 12.0;
        }

        let mut crumb_clicked = false;
        let max_meta_w = (card_w * 0.42).clamp(48.0, 128.0);
        if !meta_str.is_empty() {
            let meta_is_ro = extra.is_some_and(|ex| ex.read_only);
            let meta_ink =
                if meta_is_ro { ds.cs.warning().text_low() } else { ds.cs.muted_text };
            let (msh, mm) = prepare_custom(
                ui.ctx(),
                &meta_str,
                11.0,
                14.0,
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
                        11.0,
                        14.0,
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

        if let Some(ready) = app.session.ready() {
            let files = ready.workspace.files.read().unwrap();
            let live = app.presence.peers_on_file(&*files, item.id);
            if !live.is_empty() {
                let avatars = ds::presence_avatars(&live);
                let pw = ds::paint_presence_ring_stack(
                    ui,
                    ds,
                    right_edge,
                    cy,
                    7.0,
                    &avatars,
                    ds.cs.neutral.subtle_bg(),
                    Some(ui.scope_id().with(("fcard_presence", item.id))),
                );
                right_edge -= pw + 8.0;
            }
        }

        let name_x = cap_r.left() + 34.0;
        let name_w = (right_edge - name_x).max(24.0);
        let (nsh, nm) = prepare_custom(
            ui.ctx(),
            display_file_name(&item.name),
            12.0,
            15.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            name_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), nsh, nm, name_x, cy + nm.ascender_h * 0.5);

        ui.painter().rect_stroke(
            card_r,
            CornerRadius::same(10),
            Stroke::new(border_w, border_col),
            egui::StrokeKind::Inside,
        );

        if resp.clicked() && !crumb_clicked && !quick_action_clicked {
            if ui.input(|i| i.modifiers.command) {
                queue.push(A::OpenFileNewTab(item.id));
            } else {
                queue.push(A::OpenFile(item.id));
            }
        }
        if resp.middle_clicked() {
            queue.push(A::OpenFileNewTab(item.id));
        }
        if resp.secondary_clicked() {
            let anchor = resp.interact_pointer_pos().unwrap_or_else(|| card_r.center());
            ds::open_popup(ui.ctx(), menu_id, anchor);
        }

        if ds::is_popup_open(ui.ctx(), menu_id) {
            let unfiled = extra.is_some_and(|e| e.unfiled_share);
            show_item_context_menu(ui, global_ds, &keymap, menu_id, item, unfiled, queue);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_file_list(
    app: &mut ShellApp, ui: &mut Ui, port: &mut ScrollPort, global_ds: &DesktopDs, ds: &DesktopDs,
    max_w: f32, items: &[FolderEntry], extras: Option<&HashMap<Uuid, CardExtra>>,
    queue: &mut Vec<Action>,
) {
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let single_h = ds.file.density.single_height();
    let sub_h = ds.file.density.subtitle_height();
    let row_gap = ds.file.row_gap.pts();

    for item in items {
        let extra = extras.and_then(|e| e.get(&item.id));
        let subtitle = extra
            .map(|ex| {
                let mut parts = Vec::new();
                if let Some(from) = &ex.from_user {
                    parts.push(format!("from {from}"));
                }
                if !ex.crumb.is_empty() {
                    parts.push(ex.crumb.clone());
                }
                if ex.read_only {
                    parts.push("View only".into());
                }
                let m = relative_modified(item.last_modified);
                if !m.is_empty() {
                    parts.push(m);
                }
                parts.join(" · ")
            })
            .unwrap_or_else(|| relative_modified(item.last_modified));

        let h = if subtitle.is_empty() { single_h } else { sub_h };
        let (r, _) = ui.allocate_exact_size(vec2(max_w, h), Sense::hover());
        ui.add_space(row_gap);

        let kb_selected = app.folder_view.browse_selected == Some(item.id);
        if app.folder_view.browse_reveal == Some(item.id) {
            port.reveal(r);
            app.folder_view.browse_reveal = None;
        }

        let menu_id = Id::unique(("flist_menu", item.id));
        let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
        let icon = ds::file_icon_for(&item.name, item.is_folder, false);
        let item_ds = global_ds.with_file_color(item.effective_color);

        let (thread_badge, row_presence) = app
            .session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                let live = if item.is_folder {
                    app.presence.peers_under_folder(&*files, item.id)
                } else {
                    app.presence.peers_on_file(&*files, item.id)
                };
                let peers: Vec<(String, bool)> = live
                    .into_iter()
                    .map(|p| {
                        (
                            p.username.clone(),
                            p.activity == lb::model::api::PresenceActivity::Editing,
                        )
                    })
                    .collect();
                (r.workspace.thread_badge(item.id), peers)
            })
            .unwrap_or((ThreadBadge::None, Vec::new()));
        let avatars: Vec<ds::kit::file_row::PresenceAvatar<'_>> = row_presence
            .iter()
            .map(|(u, editing)| ds::kit::file_row::PresenceAvatar {
                username: u.as_str(),
                editing: *editing,
            })
            .collect();

        let row_state = if kb_selected {
            FileRowState::SelectedFocused
        } else if menu_open {
            FileRowState::ContextTarget
        } else {
            FileRowState::Rest
        };
        let mut fr = FileRow::new(&item_ds.cs, ds.btn, ds.file, icon, &item.name)
            .ground(SurfaceGround::Canvas)
            .pinned(item.pinned)
            .shared(item.shared)
            .thread_badge(thread_badge)
            .presence_peers(&avatars)
            .overlays(ds.overlays)
            .state(row_state)
            .hover_actions(&[phosphor::DOTS_THREE])
            .id(ui.make_persistent_id(("flist_row", item.id)));
        if !subtitle.is_empty() {
            fr = fr.subtitle(&subtitle);
        }
        let out = fr.paint_at(ui, r, r);

        if out.hover_action_clicked.is_some() {
            let trig = out.hover_action_rect.unwrap_or(r);
            ds::toggle_popup(ui.ctx(), menu_id, pos2(trig.left() - 160.0, trig.bottom() + 4.0), trig);
        } else if out.resp.clicked() {
            if ui.input(|i| i.modifiers.command) {
                queue.push(A::OpenFileNewTab(item.id));
            } else {
                queue.push(A::OpenFile(item.id));
            }
        }
        if out.resp.middle_clicked() {
            queue.push(A::OpenFileNewTab(item.id));
        }
        if out.resp.secondary_clicked() {
            let anchor = out.resp.interact_pointer_pos().unwrap_or_else(|| r.center());
            ds::open_popup(ui.ctx(), menu_id, anchor);
        }
        if ds::is_popup_open(ui.ctx(), menu_id) {
            let unfiled = extra.is_some_and(|e| e.unfiled_share);
            show_item_context_menu(ui, global_ds, &keymap, menu_id, item, unfiled, queue);
        }
    }
}

fn show_item_context_menu(
    ui: &Ui, ds: &DesktopDs, keymap: &Keymap<'_>, menu_id: Id, item: &FolderEntry,
    unfiled_share: bool, queue: &mut Vec<Action>,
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
    let (buckets, extras) = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let files = ready.workspace.files.read().unwrap();
        let local = &app.settings.local_file_colors;
        let mut docs: Vec<(FolderEntry, i64, CardExtra)> = files
            .iter_files()
            .filter(|f| f.file_type == FileType::Document)
            .map(|f| {
                let opened = app.folder_view.opened_at_ms.get(&f.id).copied().unwrap_or(0);
                let sort_ts = (f.last_modified as i64).max(opened);
                let parent_id = f.parent;
                let crumb = parent_crumb_label(&*files, f.parent, root_id);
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
                    read_only: false,
                    unseen: false,
                    unfiled_share: false,
                    from_user: None,
                };
                (entry, sort_ts, extra)
            })
            .collect();
        docs.sort_by_key(|(_, ts, _)| std::cmp::Reverse(*ts));
        docs.truncate(60);

        let now = Local::now();
        let today = now.date_naive();
        let mut b_today = Vec::new();
        let mut b_yest = Vec::new();
        let mut b_week = Vec::new();
        let mut b_earlier = Vec::new();
        let mut ex_map = HashMap::new();

        for (entry, ts, ex) in docs {
            ex_map.insert(entry.id, ex);
            let days_ago = Local
                .timestamp_millis_opt(ts)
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
        (buckets, ex_map)
    };

    let layout = app.folder_view.layout;
    let (h_pad, inner_w) = folder_column_metrics(rect.width(), editor_column_max_w(app));

    let cols = match layout {
        FolderLayout::Grid => card_grid_cols(inner_w),
        FolderLayout::List => 1,
    };
    let mut nav_rows: Vec<Vec<(Uuid, bool)>> = Vec::new();
    for (_, items) in &buckets {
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
                        ui.spacing_mut().item_spacing = vec2(0.0, 10.0);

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

                        for (label, items) in &buckets {
                            paint_bucket_heading(ui, ds, inner_w, label, None);
                            match layout {
                                FolderLayout::Grid => {
                                    paint_card_grid(
                                        app, ui, port, global_ds, ds, inner_w, items,
                                        Some(&extras), queue,
                                    );
                                }
                                FolderLayout::List => {
                                    paint_file_list(
                                        app, ui, port, global_ds, ds, inner_w, items,
                                        Some(&extras), queue,
                                    );
                                }
                            }
                            ui.add_space(6.0);
                        }
                        ui.add_space(20.0);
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

    let (folders, files_list, extras) = {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let me = ready.workspace.account.username.clone();
        let seen_ids: HashSet<Uuid> = ready
            .workspace
            .cfg
            .get_seen_pending_shares()
            .into_iter()
            .collect();
        let files = ready.workspace.files.read().unwrap();
        let local = &app.settings.local_file_colors;

        let mut folders = Vec::new();
        let mut docs = Vec::new();
        let mut ex_map: HashMap<Uuid, CardExtra> = HashMap::new();
        let mut seen_entry_ids: HashSet<Uuid> = HashSet::new();

        match dir {
            SharedDirection::WithMe => {
                // 1) Unfiled incoming shares (`shared_roots`) — openable immediately!
                for f in &files.shared_roots {
                    if !seen_entry_ids.insert(f.id) {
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
                        child_count: if f.is_folder() { files.children(f.id).len() } else { 0 },
                        effective_color: ds::effective_file_color(&*files, local, f.id),
                        explicit_color: ds::own_file_color(f, local),
                        inherited_from: ds::inherited_color_source_name(&*files, local, f.id),
                    };
                    ex_map.insert(
                        f.id,
                        CardExtra {
                            crumb: String::new(),
                            crumb_folder: None,
                            read_only,
                            unseen: !seen_ids.contains(&f.id),
                            unfiled_share: true,
                            from_user: Some(from),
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
                    let Some(tfile) = files.get_by_id(target) else {
                        continue;
                    };
                    if !seen_entry_ids.insert(tfile.id) {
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
                    let crumb = format!("in {}", parent_crumb_label(&*files, link.parent, root_id));
                    let entry = FolderEntry {
                        id: tfile.id,
                        name: tfile.name.clone(),
                        is_folder: tfile.is_folder(),
                        last_modified: tfile.last_modified as i64,
                        pinned: is_pinned_item(app, tfile.id),
                        shared: true,
                        child_count: if tfile.is_folder() { files.children(tfile.id).len() } else { 0 },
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
                            unseen: false,
                            unfiled_share: false,
                            from_user: Some(from),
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
                for f in files.iter_files() {
                    if f.is_root() || f.shares.is_empty() {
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
                        child_count: if f.is_folder() { files.children(f.id).len() } else { 0 },
                        effective_color: ds::effective_file_color(&*files, local, f.id),
                        explicit_color: ds::own_file_color(f, local),
                        inherited_from: ds::inherited_color_source_name(&*files, local, f.id),
                    };
                    let people_lbl = if outgoing.len() <= 2 {
                        outgoing.join(", ")
                    } else {
                        format!("{}, +{}", outgoing[0], outgoing.len() - 1)
                    };
                    ex_map.insert(
                        f.id,
                        CardExtra {
                            crumb: format!("with {people_lbl}"),
                            crumb_folder: None,
                            read_only: false,
                            unseen: false,
                            unfiled_share: false,
                            from_user: None,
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
        folders.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        (folders, docs, ex_map)
    };

    let (h_pad, inner_w) = folder_column_metrics(rect.width(), editor_column_max_w(app));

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
        push_chunked_rows(&mut nav_rows, &folders, chip_cols);
        push_chunked_rows(&mut nav_rows, &files_list, doc_cols);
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
                        ui.spacing_mut().item_spacing = vec2(0.0, 10.0);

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
                            for person in people {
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
                                paint_bucket_heading(ui, ds, inner_w, &format!("@{person}"), None);
                                if !p_folders.is_empty() {
                                    paint_folder_chips(
                                        app, ui, port, global_ds, ds, inner_w, &p_folders, queue,
                                    );
                                }
                                if !p_docs.is_empty() {
                                    match layout {
                                        FolderLayout::Grid => paint_card_grid(
                                            app,
                                            ui,
                                            port,
                                            global_ds,
                                            ds,
                                            inner_w,
                                            &p_docs,
                                            Some(&extras),
                                            queue,
                                        ),
                                        FolderLayout::List => paint_file_list(
                                            app,
                                            ui,
                                            port,
                                            global_ds,
                                            ds,
                                            inner_w,
                                            &p_docs,
                                            Some(&extras),
                                            queue,
                                        ),
                                    }
                                }
                                ui.add_space(6.0);
                            }
                        } else {
                            if !folders.is_empty() {
                                paint_folder_chips(
                                    app, ui, port, global_ds, ds, inner_w, &folders, queue,
                                );
                            }
                            if !files_list.is_empty() {
                                match layout {
                                    FolderLayout::Grid => paint_card_grid(
                                        app,
                                        ui,
                                        port,
                                        global_ds,
                                        ds,
                                        inner_w,
                                        &files_list,
                                        Some(&extras),
                                        queue,
                                    ),
                                    FolderLayout::List => paint_file_list(
                                        app,
                                        ui,
                                        port,
                                        global_ds,
                                        ds,
                                        inner_w,
                                        &files_list,
                                        Some(&extras),
                                        queue,
                                    ),
                                }
                            }
                        }

                        ui.add_space(20.0);
                    });
                });
            });
    });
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
    let is_scoped =
        state.browse == BrowseMode::Folder && folder_id != root_id && !app.folder_view.scope_cleared;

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
                tid, &title, is_folder, false, is_note, pinned, true, false, None,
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
                        r.workspace.set_preview_with_range(Some(*id), range.clone());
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
                    folder_column_metrics(list_rect.width(), editor_column_max_w(app))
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
                                .map(|f| parent_crumb_label(&*files, f.parent, root_id))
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
                            r.workspace.show_preview_pane(ui);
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
            let mut kids: Vec<(Uuid, String, bool, Option<FileColor>)> = files
                .children(fid)
                .into_iter()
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
                state.browse = BrowseMode::Folder;
                state.scope_path = path;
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
        engine.path_searcher = Some(core.path_searcher());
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
        flat.trim_start_matches(|c: char| matches!(c, '#' | '*' | '>' | '-' | ' '))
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
                    files.get_by_id(*id).is_none_or(|f| !app.is_archived_file(f))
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
                .filter(|c| files.get_by_id(c.id).is_none_or(|f| !app.is_archived_file(f)))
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

/// Centered horizontal inset and column width matching the editor's `Text width`
/// setting (`Narrow 600 / Medium 900 / Wide 1200`) with at least `S24` margin.
fn folder_column_metrics(avail_w: f32, editor_max_w: f32) -> (f32, f32) {
    let min_pad = DsSpace::S24.pts();
    let max_col = editor_max_w.max(320.0);
    let inner_w = (avail_w - min_pad * 2.0).min(max_col).max(120.0);
    let left_pad = ((avail_w - inner_w) * 0.5).max(min_pad);
    (left_pad, inner_w)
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

        // List mode keyboard navigation + Esc clears selection.
        h.app.push(A::OpenFolderNewTab(h.vault.root_id));
        h.step(vec![]);
        h.app.blur_sidebar(&h.ctx);
        h.app.folder_view.layout = FolderLayout::List;
        h.step(vec![]);
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.folder_view.browse_selected, Some(h.vault.journal_id));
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

        use crate::design_lab::kit::elements;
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
                    crate::design_lab::kit::color::ColorSystem::derive(
                        crate::design_lab::kit::color::ThemeSeed::mnemonic(),
                        Mode::Dark,
                    ),
                );
                let light_ds = DesktopDs::from_color_system(
                    crate::design_lab::kit::color::ColorSystem::derive(
                        crate::design_lab::kit::color::ThemeSeed::mnemonic(),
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
                                    crate::design_lab::kit::file_icons::FileIconVariant::LayeredSvg
                                } else {
                                    crate::design_lab::kit::file_icons::FileIconVariant::LayeredSvgNeutral
                                };
                                crate::design_lab::kit::file_icons::paint_file_icon(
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
                                crate::design_lab::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x - 14.0, cr.top() + 36.0),
                                    28.0,
                                    *icon,
                                    crate::design_lab::kit::file_icons::FileIconVariant::LayeredSvg,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );
                                crate::design_lab::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x + 20.0, cr.top() + 40.0),
                                    15.0,
                                    *icon,
                                    crate::design_lab::kit::file_icons::FileIconVariant::LayeredSvg,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );

                                ui.painter().hline((cr.left() + 10.0)..=(cr.right() - 10.0), cr.top() + 68.0, Stroke::new(1.0, ds_m.cs.neutral.border_subtle()));

                                // Inactive (neutral)
                                crate::design_lab::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x - 14.0, cr.top() + 102.0),
                                    28.0,
                                    *icon,
                                    crate::design_lab::kit::file_icons::FileIconVariant::LayeredSvgNeutral,
                                    ds_m.el().file_icon_palette,
                                    &ds_m.cs,
                                );
                                crate::design_lab::kit::file_icons::paint_file_icon(
                                    ui,
                                    pos2(cr.center().x + 20.0, cr.top() + 106.0),
                                    15.0,
                                    *icon,
                                    crate::design_lab::kit::file_icons::FileIconVariant::LayeredSvgNeutral,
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
