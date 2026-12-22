//! Desktop-side compatibility helpers over the `workspace` crate's public API.
//!
//! Keeps `libs/content/workspace` completely untouched while giving the desktop
//! shell first-class Folder / Recents / Shared / Archive browse tabs, host
//! frame cache lifecycle, live `Presentation::Card` grid previews, and unified
//! native + local attachment lookup.

use std::collections::{HashMap, HashSet};
use std::mem;
use std::ops::Range;
use std::sync::{Arc, Mutex, mpsc};

use egui::ViewportCommand;
use lb::Uuid;
use lb::model::file::File;
use workspace_rs::file_cache::{FileCache, FilesExt};
use workspace_rs::output::Response;
use workspace_rs::search::{SearchState, SearchType};
use workspace_rs::show::DocType;
use workspace_rs::tab::{
    ContentState, Destination, Doc, ExtendedInput as _, Fragment, Place, Presentation, Reveal, Tab,
    TabContent,
};
use workspace_rs::widgets::diagram_cache::DiagramCache;
use workspace_rs::widgets::glyphon_cache::GlyphonCache;
use workspace_rs::widgets::math::MathCache;
use workspace_rs::workspace::Workspace;

/// Browse mode encoded inside `Destination::Search(SearchState)` for desktop's
/// unified Folder / Recents / Shared / Archive tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BrowseMode {
    #[default]
    Folder,
    Recents,
    Shared,
    Archive,
}

const SCOPE_RECENTS: &str = ":lb:recents";
const SCOPE_SHARED: &str = ":lb:shared";
const SCOPE_ARCHIVE: &str = ":lb:archive";
const SCOPE_ARCHIVE_PREFIX: &str = ":lb:archive:";

/// Encode `(browse, folder_scope_path)` into `SearchState.scope_path` so Back /
/// Forward history and persisted sessions survive round-trips with zero changes
/// to `workspace_rs::search::SearchState`.
pub fn encode_browse_scope(browse: BrowseMode, scope_path: &str) -> String {
    match browse {
        BrowseMode::Folder => scope_path.to_string(),
        BrowseMode::Recents => SCOPE_RECENTS.to_string(),
        BrowseMode::Shared => SCOPE_SHARED.to_string(),
        BrowseMode::Archive => {
            if scope_path.is_empty() {
                SCOPE_ARCHIVE.to_string()
            } else {
                format!("{SCOPE_ARCHIVE_PREFIX}{scope_path}")
            }
        }
    }
}

/// Decode `(BrowseMode, folder_scope_path)` from `SearchState.scope_path`.
pub fn decode_browse_scope(scope_path: &str) -> (BrowseMode, &str) {
    if scope_path == SCOPE_RECENTS {
        (BrowseMode::Recents, "")
    } else if scope_path == SCOPE_SHARED {
        (BrowseMode::Shared, "")
    } else if scope_path == SCOPE_ARCHIVE {
        (BrowseMode::Archive, "")
    } else if let Some(rest) = scope_path.strip_prefix(SCOPE_ARCHIVE_PREFIX) {
        (BrowseMode::Archive, rest)
    } else {
        (BrowseMode::Folder, scope_path)
    }
}

pub fn browse_mode_of(state: &SearchState) -> BrowseMode {
    decode_browse_scope(&state.scope_path).0
}

pub fn folder_scope_of(state: &SearchState) -> &str {
    decode_browse_scope(&state.scope_path).1
}

/// Begin a host-rendered workspace frame (when desktop renders a Folder /
/// Recents / Shared / Search tab directly instead of calling `Workspace::show`).
pub fn begin_host_frame(ws: &mut Workspace, ctx: &egui::Context) {
    if let Some(cache) = ws
        .ctx
        .data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(egui::Id::NULL))
    {
        cache.lock().unwrap().begin_frame();
    }
    workspace_rs::font::poll(ctx);
    ws.images.begin_frame();
    DiagramCache::of(ctx).begin_frame();
    MathCache::of(ctx).begin_frame();
    ws.tabs.begin_frame();
    for slot in &ws.tab_strip {
        ws.tabs.promote(&slot.id);
    }

    if ws.ctx.input(|inp| !inp.raw.events.is_empty()) || ws.ctx.has_events() {
        ws.core.app_foregrounded();
    }

    ws.process_bg_tasks();
    ws.process_lb_updates();
    ws.process_task_updates();
    ws.set_user_present();
}

/// Finish a host-rendered workspace frame started with [`begin_host_frame`].
pub fn end_host_frame(ws: &mut Workspace, ctx: &egui::Context) -> Response {
    let title = ws
        .current_tab_title()
        .unwrap_or_else(|| "Lockbook".to_string());
    if ws.last_set_title.as_ref() != Some(&title) {
        ws.last_set_title = Some(title.clone());
        ws.ctx.send_viewport_cmd(ViewportCommand::Title(title));
    }

    if ws.out.tabs_changed || ws.current_tab_changed {
        ws.cfg
            .set_tabs(&ws.tab_strip, &ws.current_tab, &ws.last_search);
        ws.current_tab_changed = false;
    }

    if let Some(cache) = ws
        .ctx
        .data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(egui::Id::NULL))
    {
        cache.lock().unwrap().end_frame();
    }
    ws.images.end_frame();
    DiagramCache::of(ctx).end_frame();
    MathCache::of(ctx).end_frame();
    ws.tabs.end_frame();

    mem::take(&mut ws.out)
}

/// Open or navigate a first-class Folder / Recents / Shared / Archive browse tab.
pub fn open_browse_tab(ws: &mut Workspace, browse: BrowseMode, scope_path: String, new_tab: bool) {
    let encoded = encode_browse_scope(browse, &scope_path);
    let state = SearchState {
        search_type: SearchType::Path,
        scope_path: encoded,
        query: String::new(),
    };
    ws.last_search = state.clone();
    let dest = Destination::Search(state);
    if new_tab {
        ws.open_place(Place::new(dest), true, true);
    } else if matches!(
        ws.current_dest(),
        Some(Destination::Search(_) | Destination::MindMap(_))
    ) {
        ws.navigate_to(dest);
    } else if let Some(idx) = ws.tab_strip.iter().position(|s| {
        matches!(&s.place.dest, Destination::Search(st) if st.scope_path == dest_scope(&dest))
    }) {
        ws.make_current(idx);
    } else {
        ws.open_place(Place::new(dest), true, true);
    }
}

fn dest_scope(dest: &Destination) -> &str {
    match dest {
        Destination::Search(st) => st.scope_path.as_str(),
        _ => "",
    }
}

/// Persist live query / scope edits on the active `Destination::Search` tab.
pub fn update_active_browse_state(ws: &mut Workspace, state: &SearchState) {
    if let Some(idx) = ws.current_slot_index() {
        if let Some(slot) = ws.tab_strip.get_mut(idx) {
            slot.place.dest = Destination::Search(state.clone());
            ws.out.tabs_changed = true;
        }
    }
    if let Some(tab) = ws.current_tab_mut() {
        tab.destination = Destination::Search(state.clone());
    }
    ws.last_search = state.clone();
}

/// Update read-only flag on the active tab (used when viewing an archived file).
pub fn set_current_tab_read_only(ws: &mut Workspace, read_only: bool) {
    if let Some(tab) = ws.current_tab_mut() {
        if tab.read_only != read_only {
            tab.read_only = read_only;
        }
    }
}

/// Request a live preview pane for search results, optionally scrolled to `range`.
pub fn set_preview_with_range(ws: &mut Workspace, target: Option<(Uuid, Option<Range<usize>>)>) {
    let id = target.as_ref().map(|(id, _)| *id);
    ws.set_preview(id);
    if let Some((_, Some(range))) = target {
        let reveal = Some(Reveal { fragment: Some(Fragment::Selection(range)), flash: true });
        if let Some(tab) = ws.preview_pending.as_mut() {
            tab.reveal = reveal.clone();
        }
        if let Some(tab) = ws.preview.as_mut() {
            tab.reveal = reveal;
        }
    }
}

/// Paint the active search preview pane (`ws.preview`) inside `ui`.
pub fn show_preview_pane(ws: &mut Workspace, ui: &mut egui::Ui) {
    ws.promote_preview();
    if let Some(tab) = ws.preview.as_mut() {
        tab.show(ui);
    }
}

// ---------------------------------------------------------------------------
// Unified Native + Local Attachment Helpers
// ---------------------------------------------------------------------------

/// Return `note`'s attachments folder id, checking both native `FileCache`
/// attachment folders and desktop's local companion folder map.
pub fn attachments_folder_for(
    files: &impl FilesExt, local_folders: &HashMap<Uuid, Uuid>, note: Uuid,
) -> Option<Uuid> {
    files.attachments_folder(note).or_else(|| {
        local_folders
            .iter()
            .find_map(|(&folder_id, &owner)| (owner == note).then_some(folder_id))
            .filter(|fid| files.get_by_id(*fid).is_some())
    })
}

/// Direct non-folder attachment files inside `note`'s attachments folder.
pub fn attachment_files<'a>(
    files: &'a impl FilesExt, local_folders: &HashMap<Uuid, Uuid>, note: Uuid,
) -> Vec<&'a File> {
    let Some(folder_id) = attachments_folder_for(files, local_folders, note) else {
        return Vec::new();
    };
    files
        .contents(folder_id)
        .into_iter()
        .filter(|f| f.is_document())
        .collect()
}

/// True when `id` is a native hidden attachment or inside a desktop local
/// companion attachment folder.
pub fn is_attachment_hidden(
    files: &FileCache, local_folders: &HashMap<Uuid, Uuid>, id: Uuid,
) -> bool {
    if files.is_hidden(id) || local_folders.contains_key(&id) {
        return true;
    }
    if local_folders.is_empty() {
        return false;
    }
    let mut cur = id;
    for _ in 0..32 {
        let Some(f) = files.get_by_id(cur) else {
            return false;
        };
        if local_folders.contains_key(&f.parent) {
            return true;
        }
        if f.parent == f.id {
            return false;
        }
        cur = f.parent;
    }
    false
}

/// Collect all folder + child ids belonging to `local_folders` so tree/folder
/// listings skip them cleanly in O(1).
pub fn local_hidden_set(files: &FileCache, local_folders: &HashMap<Uuid, Uuid>) -> HashSet<Uuid> {
    let mut out = HashSet::new();
    for &folder_id in local_folders.keys() {
        out.insert(folder_id);
        for child in files.contents(folder_id) {
            out.insert(child.id);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Live `Presentation::Card` Grid Preview Cache (Desktop-Side)
// ---------------------------------------------------------------------------

enum CardPreviewState {
    Loading(mpsc::Receiver<Result<Doc, String>>),
    Open(Box<Tab>),
    Failed,
}

struct CardPreviewEntry {
    last_modified: u64,
    last_used: u64,
    state: CardPreviewState,
}

#[derive(Default)]
pub struct CardPreviewCache {
    entries: HashMap<Uuid, CardPreviewEntry>,
    tick: u64,
    open_pass: u64,
    opens_this_pass: u8,
}

impl CardPreviewCache {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Render a live `Presentation::Card` preview for document `id` inside `ui`.
    /// Returns `true` when painted, `false` when still loading or unsupported.
    pub fn show(&mut self, ws: &mut Workspace, ui: &mut egui::Ui, id: Uuid) -> bool {
        const MAX_CARD_PREVIEWS: usize = 24;
        const MAX_CARD_OPENS_PER_FRAME: u8 = 2;
        const MAX_UNKNOWN_CARD_BYTES: u64 = 256 * 1024;
        const MAX_TEXT_PREVIEW_BYTES: usize = 4096;

        let pass = ui.ctx().cumulative_pass_nr();
        if self.open_pass != pass {
            self.open_pass = pass;
            self.opens_this_pass = 0;
        }

        let (is_doc, last_modified, doc_type, size_bytes) = {
            let files = ws.files.read().unwrap();
            match files.get_by_id(id) {
                Some(f) if f.is_document() => {
                    (true, f.last_modified, DocType::from_name(&f.name), f.size_bytes)
                }
                _ => (false, 0, DocType::Unknown, 0),
            }
        };
        if !is_doc {
            return false;
        }

        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;

        let stale = self
            .entries
            .get(&id)
            .is_some_and(|e| e.last_modified != last_modified);
        if stale {
            self.entries.remove(&id);
        }

        if !self.entries.contains_key(&id) {
            while self.entries.len() >= MAX_CARD_PREVIEWS {
                let Some(evict) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| *k)
                else {
                    break;
                };
                self.entries.remove(&evict);
            }

            let res = ws.resources();
            let dest = Destination::File(id);
            if matches!(doc_type, DocType::Image) {
                let salt = egui::Id::unique(("card_preview", id));
                let state = match TabContent::open(&dest, None, &res, salt, true) {
                    Ok(content) => {
                        let mut tab = Tab::new(dest, ContentState::Open(content), salt, true);
                        tab.presentation = Presentation::Card;
                        CardPreviewState::Open(Box::new(tab))
                    }
                    Err(_) => CardPreviewState::Failed,
                };
                self.entries
                    .insert(id, CardPreviewEntry { last_modified, last_used: tick, state });
            } else if matches!(doc_type, DocType::Unknown | DocType::ImageUnsupported)
                && size_bytes > MAX_UNKNOWN_CARD_BYTES
            {
                self.entries.insert(
                    id,
                    CardPreviewEntry {
                        last_modified,
                        last_used: tick,
                        state: CardPreviewState::Failed,
                    },
                );
            } else {
                let (tx, rx) = mpsc::channel();
                let ctx = ws.ctx.clone();
                std::thread::spawn(move || {
                    let loaded = res.load(id).map_err(|e| format!("{e:?}")).map(|mut doc| {
                        let dt = DocType::from_name(&doc.name);
                        if matches!(dt, DocType::Markdown | DocType::PlainText | DocType::Code)
                            && doc.bytes.len() > MAX_TEXT_PREVIEW_BYTES
                        {
                            let mut cut = MAX_TEXT_PREVIEW_BYTES;
                            while cut > 0 && !std::str::from_utf8(&doc.bytes[..cut]).is_ok() {
                                cut -= 1;
                            }
                            doc.bytes.truncate(cut);
                        }
                        doc
                    });
                    let _ = tx.send(loaded);
                    ctx.request_repaint();
                });
                self.entries.insert(
                    id,
                    CardPreviewEntry {
                        last_modified,
                        last_used: tick,
                        state: CardPreviewState::Loading(rx),
                    },
                );
            }
        }

        if let Some(entry) = self.entries.get_mut(&id) {
            entry.last_used = tick;
            if let CardPreviewState::Loading(rx) = &entry.state {
                if self.opens_this_pass < MAX_CARD_OPENS_PER_FRAME {
                    if let Ok(result) = rx.try_recv() {
                        self.opens_this_pass += 1;
                        let res = ws.resources();
                        let dest = Destination::File(id);
                        let salt = egui::Id::unique(("card_preview", id));
                        entry.state = match result.and_then(|doc| {
                            TabContent::open(&dest, Some(doc), &res, salt, true)
                                .map_err(|e| format!("{e:?}"))
                        }) {
                            Ok(content) => {
                                let mut tab =
                                    Tab::new(dest, ContentState::Open(content), salt, true);
                                tab.presentation = Presentation::Card;
                                CardPreviewState::Open(Box::new(tab))
                            }
                            Err(_) => CardPreviewState::Failed,
                        };
                    }
                } else {
                    ui.ctx().request_repaint();
                }
            }

            if let CardPreviewState::Open(tab) = &mut entry.state {
                tab.show(ui);
                return true;
            }
        }
        false
    }
}
