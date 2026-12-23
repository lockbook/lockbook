//! `AT1` Note Attachments — conditional `[ 📎 N ]` Object Bar pill, airy popover,
//! off-thread attachment IO & metadata cache, companion folder lifecycle helpers,
//! and OS drag-and-drop disambiguation (`Attach to <NoteName>` vs. `Import to <FolderName>`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::DateTime;
use egui::{
    Area, Color32, ColorImage, CornerRadius, Id, Order, Pos2, Rect, Sense, Stroke, TextureHandle,
    TextureOptions, Ui, pos2, vec2,
};
use lb::Uuid;
use lb::blocking::Lb;
use lb::model::file::File;
use lb::model::file_metadata::FileType;
use workspace_rs::file_cache::{FileCache, FilesExt, encode_link_path};
use workspace_rs::show::DocType;
use workspace_rs::tab::{Destination, Place};

use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::controls::{CheckState, checkbox, switch},
    kit::feedback::{Badge, StatusTone},
    kit::file_icons::{FileIconVariant, paint_file_icon},
    kit::scroll::{Edge, Extent, ScrollView},
    kit::text::{TextRole, Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, phosphor, place_at};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::prefs::format_bytes;

const POPOVER_W: f32 = 368.0;
const THREAD_POPOVER_W: f32 = 424.0;
const ROW_H: f32 = 48.0;
const THREAD_REF_ROW_H: f32 = 46.0;
const MAX_VISIBLE_ROWS: usize = 6;
const MAX_THUMB_BYTES: usize = 8 * 1024 * 1024;
const THUMB_PX: u32 = 72;

// ---------------------------------------------------------------------------
// Core Pure & Off-Thread Attachment Helpers
// ---------------------------------------------------------------------------

/// Deterministic sibling folder name for a document's attachments while `lb-rs`
/// keeps `ATTACHMENTS_FOLDERS = false` against production sync.
pub fn attachment_folder_name(doc_id: Uuid) -> String {
    let hex = doc_id.simple().to_string();
    format!(".lb-attachments-{}", &hex[..8])
}

/// True when `name` is an image that should embed inline as `![name](lb://<id>)`.
pub fn is_image_attachment(name: &str) -> bool {
    DocType::from_name(name) == DocType::Image
}

/// Short human-readable kind label shown in the popover metadata subtitle.
pub fn attachment_kind_label(name: &str) -> &'static str {
    match DocType::from_name(name) {
        DocType::Image | DocType::ImageUnsupported => "Image",
        DocType::PDF => "PDF",
        DocType::SVG => "Drawing",
        DocType::Code => "Code",
        DocType::Markdown => "Markdown",
        DocType::PlainText => "Text",
        DocType::Thread => "Thread",
        DocType::Unknown => "File",
    }
}

/// Build the canonical Markdown reference for an attached file (`![name](lb://<id>)`
/// for images, `[name](lb://<id>)` for non-image files).
pub fn attachment_markdown_link(file: &File) -> String {
    let label = file
        .name
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]");
    if is_image_attachment(&file.name) {
        format!("![{label}](lb://{})", file.id)
    } else {
        format!("[{label}](lb://{})", file.id)
    }
}

/// Sanitize a filename and deduplicate collisions inside an attachment folder
/// (`photo.png` → `photo (2).png` → `photo (3).png`).
pub fn unique_attachment_name(desired: &str, existing: &[String]) -> String {
    let sanitized: String = desired
        .chars()
        .map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c })
        .collect();
    let trimmed = sanitized.trim().trim_start_matches('.');
    let clean = if trimmed.is_empty() { "attachment".to_string() } else { trimmed.to_string() };

    let taken: HashSet<&str> = existing.iter().map(String::as_str).collect();
    if !taken.contains(clean.as_str()) {
        return clean;
    }

    let (stem, ext) = match clean.rfind('.') {
        Some(i) if i > 0 && i + 1 < clean.len() => (&clean[..i], Some(&clean[i + 1..])),
        _ => (clean.as_str(), None),
    };

    for n in 2..10_000 {
        let candidate = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
    }
    format!("{stem} ({})", Uuid::new_v4().simple())
}

/// Generate a timestamped filename when pasting unnamed image bytes from the clipboard.
pub fn default_pasted_image_name(data: &[u8]) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let ts = DateTime::from_timestamp(secs, 0)
        .map(|dt| dt.format("%Y-%m-%d_%H-%M-%S").to_string())
        .unwrap_or_else(|| "image".to_string());
    let ext = image::guess_format(data)
        .ok()
        .and_then(|fmt| fmt.extensions_str().first().copied())
        .unwrap_or("png");
    format!("pasted_image_{ts}.{ext}")
}

/// True if attachment `(id, name)` is referenced in `doc_text` (by `lb://<id>`,
/// `/open/<id>`, raw UUID, filename, or URL-encoded filename).
pub fn is_attachment_referenced(doc_text: &str, id: Uuid, name: &str) -> bool {
    if doc_text.is_empty() {
        return false;
    }
    let lower = doc_text.to_ascii_lowercase();
    let id_str = id.to_string().to_ascii_lowercase();
    if lower.contains(&id_str) {
        return true;
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let name_lower = trimmed.to_ascii_lowercase();
    if lower.contains(&name_lower) {
        return true;
    }
    let encoded_path = encode_link_path(trimmed).to_ascii_lowercase();
    if encoded_path != name_lower && lower.contains(&encoded_path) {
        return true;
    }
    let url_encoded = percent_encode_component(trimmed).to_ascii_lowercase();
    if url_encoded != name_lower && lower.contains(&url_encoded) {
        return true;
    }
    false
}

fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Result of attaching a single file off the UI thread.
#[derive(Clone, Debug)]
pub struct AttachResult {
    pub doc_id: Uuid,
    pub folder: File,
    pub file: File,
    pub markdown_link: String,
    pub folder_created: bool,
}

/// Batch completion emitted from background attachment worker threads back to `ShellApp`.
#[derive(Clone, Debug)]
pub struct AttachWorkerResult {
    pub doc_id: Uuid,
    pub insert_link: bool,
    pub restored: bool,
    pub attached: Vec<AttachResult>,
    pub skipped_dirs: usize,
    pub errors: Vec<String>,
}

/// Batch completion emitted from background `.thread` artifact import workers back to `ShellApp`.
pub struct ThreadImportWorkerResult {
    pub doc_id: Uuid,
    pub refreshed_cache: Option<FileCache>,
    pub imported: usize,
    pub reused: usize,
    pub conflicts: usize,
    pub errors: Vec<String>,
}

/// Prepend a separating space (for inline links) or newline (for image embeds) when
/// inserting an attachment link immediately after non-whitespace text.
pub fn format_attachment_insertion(doc_text: &str, start_byte: usize, markdown: &str) -> String {
    let clamped = start_byte.min(doc_text.len());
    let prev = doc_text.get(..clamped).and_then(|s| s.chars().next_back());
    if prev.is_some_and(|c| !c.is_whitespace()) {
        if markdown.starts_with("![") {
            format!("\n{markdown}")
        } else {
            format!(" {markdown}")
        }
    } else {
        markdown.to_string()
    }
}

/// Attach `bytes` as `filename` to `doc_id` using a regular v1 sibling folder
/// `.lb-attachments-<short-8-hex>` (never emitting `Meta::V2`).
///
/// Must ONLY be called off the UI thread.
pub fn attach_bytes_to_doc(
    core: &Lb, doc_id: Uuid, filename: &str, bytes: &[u8], known_folder_id: Option<Uuid>,
) -> Result<AttachResult, String> {
    let doc = core
        .get_file_by_id(doc_id)
        .map_err(|e| format!("Could not find note: {e}"))?;
    if !doc.is_document() {
        return Err("Attachments can only be added to documents".to_string());
    }

    let (folder, folder_created) = resolve_or_create_attachment_folder(core, &doc, known_folder_id)?;

    let children = core
        .get_children(&folder.id)
        .map_err(|e| format!("Could not read attachment folder: {e}"))?;
    let existing: Vec<String> = children.into_iter().map(|f| f.name).collect();
    let chosen = unique_attachment_name(filename, &existing);

    let file = core
        .create_file(&chosen, &folder.id, FileType::Document)
        .map_err(|e| format!("Could not create attachment \"{chosen}\": {e}"))?;
    if let Err(err) = core.write_document(file.id, bytes) {
        let _ = core.delete_file(&file.id);
        return Err(format!("Could not write attachment \"{chosen}\": {err}"));
    }

    let markdown_link = attachment_markdown_link(&file);
    Ok(AttachResult { doc_id, folder, file, markdown_link, folder_created })
}

pub(crate) fn resolve_or_create_attachment_folder(
    core: &Lb, doc: &File, known_folder_id: Option<Uuid>,
) -> Result<(File, bool), String> {
    if let Ok(Some(native)) = core.get_attachments_folder(&doc.id) {
        return Ok((native, false));
    }
    if let Some(fid) = known_folder_id {
        if let Ok(existing) = core.get_file_by_id(fid) {
            if existing.is_folder() {
                return Ok((existing, false));
            }
        }
    }
    let target_name = attachment_folder_name(doc.id);
    if let Ok(siblings) = core.get_children(&doc.parent) {
        if let Some(existing) = siblings
            .into_iter()
            .find(|f| f.is_folder() && f.name == target_name)
        {
            return Ok((existing, false));
        }
    }
    let created = core
        .create_file(&target_name, &doc.parent, FileType::Folder)
        .map_err(|e| format!("Could not create attachment folder: {e}"))?;
    Ok((created, true))
}

/// Read local disk `paths` and attach each regular file to `doc_id`.
///
/// Must ONLY be called off the UI thread.
pub fn attach_paths_to_doc(
    core: &Lb, doc_id: Uuid, paths: &[PathBuf], known_folder_id: Option<Uuid>, insert_link: bool,
) -> AttachWorkerResult {
    let mut attached = Vec::new();
    let mut errors = Vec::new();
    let mut skipped_dirs = 0usize;
    let mut folder_id = known_folder_id;

    for path in paths {
        if path.is_dir() {
            skipped_dirs += 1;
            continue;
        }
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("attachment");
        match std::fs::read(path) {
            Ok(bytes) => match attach_bytes_to_doc(core, doc_id, filename, &bytes, folder_id) {
                Ok(res) => {
                    folder_id = Some(res.folder.id);
                    attached.push(res);
                }
                Err(err) => errors.push(err),
            },
            Err(err) => errors.push(format!("Could not read \"{}\": {err}", path.display())),
        }
    }

    AttachWorkerResult { doc_id, insert_link, restored: false, attached, skipped_dirs, errors }
}

// ---------------------------------------------------------------------------
// Companion Attachment Folder Lifecycle Helpers
// ---------------------------------------------------------------------------

/// User-facing attachment files for `doc_id` (excluding soft-archived attachments
/// awaiting Undo toast expiry, while keeping an archived note's attachments visible).
pub fn user_attachment_files<'a>(
    files: &'a FileCache, local_folders: &HashMap<Uuid, Uuid>, local_archived: &BTreeSet<Uuid>,
    doc_id: Uuid,
) -> Vec<&'a File> {
    crate::shell::ws_compat::attachment_files(files, local_folders, doc_id)
        .into_iter()
        .filter(|f| !local_archived.contains(&f.id))
        .collect()
}

/// Find `doc_id`'s companion attachment folder from `FileCache` or the persisted local map.
pub fn companion_attachment_folder(
    files: &FileCache, local_map: &HashMap<Uuid, Uuid>, doc_id: Uuid,
) -> Option<Uuid> {
    if let Some(fid) = files.attachments_folder(doc_id) {
        if files.get_by_id(fid).is_some() {
            return Some(fid);
        }
    }
    local_map
        .iter()
        .find_map(|(&fid, &owner)| (owner == doc_id && files.get_by_id(fid).is_some()).then_some(fid))
}

/// Companion attachment folders that should move alongside direct `ids` being moved to `dest_parent`.
pub fn companion_folders_for_move(
    files: &FileCache, local_map: &HashMap<Uuid, Uuid>, ids: &[Uuid], dest_parent: Uuid,
) -> Vec<Uuid> {
    let moving: HashSet<Uuid> = ids.iter().copied().collect();
    let mut out = Vec::new();
    for &id in ids {
        if let Some(fid) = companion_attachment_folder(files, local_map, id) {
            if !moving.contains(&fid)
                && !out.contains(&fid)
                && files.get_by_id(fid).is_some_and(|f| f.parent != dest_parent)
            {
                out.push(fid);
            }
        }
    }
    out
}

/// Companion attachment folders for `ids` and any descendant documents under folders in `ids`
/// (used when archiving, unarchiving, or permanently deleting).
pub fn companion_folders_for_subtree(
    files: &FileCache, local_map: &HashMap<Uuid, Uuid>, ids: &[Uuid],
) -> Vec<(Uuid, Uuid)> {
    let mut affected_docs: Vec<Uuid> = Vec::new();
    let mut visited: HashSet<Uuid> = HashSet::new();
    let mut stack: Vec<Uuid> = ids.to_vec();

    while let Some(cur) = stack.pop() {
        if !visited.insert(cur) {
            continue;
        }
        if let Some(f) = files.get_by_id(cur) {
            if f.is_document() {
                affected_docs.push(cur);
            } else if f.is_folder() {
                for child in files.children(cur) {
                    if child.id != cur {
                        stack.push(child.id);
                    }
                }
            }
        } else {
            // Even if already removed from cache (e.g. during unarchive/cleanup), still check doc id.
            affected_docs.push(cur);
        }
    }

    let mut out: Vec<(Uuid, Uuid)> = Vec::new();
    let mut seen_folders: HashSet<Uuid> = HashSet::new();
    for doc_id in affected_docs {
        if let Some(fid) = companion_attachment_folder(files, local_map, doc_id) {
            if seen_folders.insert(fid) {
                out.push((fid, doc_id));
            }
        } else {
            for (&fid, &owner) in local_map {
                if owner == doc_id && seen_folders.insert(fid) {
                    out.push((fid, doc_id));
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// OS Drag-and-Drop Disambiguation
// ---------------------------------------------------------------------------

/// Resolved destination for an OS file hover / drop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsDropTarget {
    /// Hovering over an open document canvas → attach dropped files to this note.
    AttachToDoc { doc_id: Uuid, doc_name: String },
    /// Hovering over the sidebar or a folder browse tab → import into folder.
    ImportToFolder { folder_id: Uuid, folder_name: String },
}

impl OsDropTarget {
    /// Crisp verb + target label (no explanatory subtitle).
    pub fn pill_label(&self) -> String {
        match self {
            Self::AttachToDoc { doc_name, .. } => format!("Attach to {doc_name}"),
            Self::ImportToFolder { folder_name, .. } => format!("Import to {folder_name}"),
        }
    }
}

/// Geometry for painting the OS drop target outline and floating pill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OsDropVisual {
    /// Exact target rect to outline (hovered sidebar folder row, sidebar, or canvas).
    pub highlight_rect: Rect,
    /// True when highlighting a single sidebar tree row (compact radius, no 10pt shrink).
    pub is_row_highlight: bool,
    /// Container within which the `"Attach to …"` / `"Import to …"` pill is positioned.
    pub pill_container: Rect,
    /// Anchor the pill near the bottom of `pill_container` so sidebar rows under the
    /// pointer remain completely visible.
    pub pill_at_bottom: bool,
}

/// Classify where an OS file drop at `pointer_pos` should land.
///
/// Priority:
/// 1. Hovering inside the sidebar → `ImportToFolder` targeting the hovered sidebar row's
///    folder (highlighting that exact row, pill anchored near bottom of sidebar), or
///    `default_import_folder` when over empty sidebar space.
/// 2. Hovering inside an open document canvas (or unknown pointer with a document open) → `AttachToDoc`
/// 3. Hovering a folder browse tab → `ImportToFolder(folder_canvas)`
/// 4. Over any non-droppable view (Archive, Recents, Shared, History, Tab Strip) → `None`
pub fn classify_os_drop_target(
    pointer_pos: Option<Pos2>,
    sidebar_rect: Option<Rect>,
    hovered_sidebar_folder: Option<(Uuid, String, Rect)>,
    doc_canvas: Option<(Uuid, String, Rect)>,
    folder_canvas: Option<(Uuid, String, Rect)>,
    default_import_folder: (Uuid, String),
) -> Option<(OsDropTarget, OsDropVisual)> {
    if let (Some(pos), Some(sb_rect)) = (pointer_pos, sidebar_rect) {
        if sb_rect.contains(pos) {
            return if let Some((folder_id, folder_name, row_rect)) = hovered_sidebar_folder {
                Some((
                    OsDropTarget::ImportToFolder { folder_id, folder_name },
                    OsDropVisual {
                        highlight_rect: row_rect,
                        is_row_highlight: true,
                        pill_container: sb_rect,
                        pill_at_bottom: true,
                    },
                ))
            } else {
                Some((
                    OsDropTarget::ImportToFolder {
                        folder_id: default_import_folder.0,
                        folder_name: default_import_folder.1,
                    },
                    OsDropVisual {
                        highlight_rect: sb_rect,
                        is_row_highlight: false,
                        pill_container: sb_rect,
                        pill_at_bottom: true,
                    },
                ))
            };
        }
    }

    if let Some((doc_id, doc_name, doc_rect)) = doc_canvas {
        if pointer_pos.is_none_or(|p| doc_rect.contains(p)) {
            return Some((
                OsDropTarget::AttachToDoc { doc_id, doc_name },
                OsDropVisual {
                    highlight_rect: doc_rect,
                    is_row_highlight: false,
                    pill_container: doc_rect,
                    pill_at_bottom: false,
                },
            ));
        }
    }

    if let Some((folder_id, folder_name, folder_rect)) = folder_canvas {
        if pointer_pos.is_none_or(|p| folder_rect.contains(p)) {
            return Some((
                OsDropTarget::ImportToFolder { folder_id, folder_name },
                OsDropVisual {
                    highlight_rect: folder_rect,
                    is_row_highlight: false,
                    pill_container: folder_rect,
                    pill_at_bottom: false,
                },
            ));
        }
    }

    None
}

/// Bottom clearance keeping the sidebar OS-drop pill cleanly above the sync
/// footer (`43pt` standard footer + `12pt` air; also clears the `55pt` warning-bar state) (`N21`).
const SIDEBAR_DROP_PILL_BOTTOM_CLEARANCE: f32 = 56.0;

fn os_drop_pill_center(container: Rect, pill_h: f32, pill_at_bottom: bool) -> Pos2 {
    if pill_at_bottom {
        pos2(
            container.center().x,
            (container.bottom() - SIDEBAR_DROP_PILL_BOTTOM_CLEARANCE - pill_h * 0.5)
                .max(container.top() + pill_h * 0.5 + 8.0),
        )
    } else {
        container.center()
    }
}

/// Paint the calm drop cue pill (`Attach to <NoteName>` or `Import to <FolderName>`)
/// with a subtle accent border wash around `visual.highlight_rect`.
pub fn paint_os_drop_overlay(
    ctx: &egui::Context, ds: &DesktopDs, target: &OsDropTarget, visual: OsDropVisual,
) {
    let el = ds.el();
    let accent = ds.cs.accent().solid();
    let wash = accent.gamma_multiply(0.10);
    let border = accent.gamma_multiply(0.70);
    let card_fill = el.surface.card_fill(&ds.cs);
    let label = target.pill_label();
    let icon = match target {
        OsDropTarget::AttachToDoc { .. } => phosphor::PAPERCLIP,
        OsDropTarget::ImportToFolder { .. } => phosphor::FOLDER,
    };

    let bounds = visual.highlight_rect.union(visual.pill_container);
    Area::new(Id::unique("shell_os_drop_disambiguation"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(bounds.min)
        .fade_in(false)
        .show(ctx, |ui| {
            let _ = ui.allocate_exact_size(bounds.size(), Sense::hover());

            if visual.is_row_highlight {
                let hr = visual.highlight_rect;
                if hr.width() > 8.0 && hr.height() > 8.0 {
                    let r = CornerRadius::same(7);
                    ui.painter().rect_filled(hr, r, wash);
                    ui.painter().rect_stroke(
                        hr,
                        r,
                        Stroke::new(1.5, border),
                        egui::StrokeKind::Inside,
                    );
                }
            } else {
                let inset_rect = visual.highlight_rect.shrink(10.0);
                if inset_rect.width() > 32.0 && inset_rect.height() > 32.0 {
                    let r = CornerRadius::same(12);
                    ui.painter().rect_filled(inset_rect, r, wash);
                    ui.painter().rect_stroke(
                        inset_rect,
                        r,
                        Stroke::new(1.5, border),
                        egui::StrokeKind::Inside,
                    );
                }
            }

            let container = visual.pill_container;
            let max_text_w = (container.width() - 72.0).clamp(96.0, 420.0);
            let (sh, m) = prepare_custom(
                ctx,
                &label,
                14.0,
                18.0,
                Weight::Strong,
                ds.cs.neutral.text_high(),
                max_text_w,
                1,
                false,
                false,
            );
            let icon_w = 18.0;
            let gap = 8.0;
            let pad_x = if visual.pill_at_bottom { 14.0 } else { 18.0 };
            let pill_h = 40.0;
            let pill_w = (pad_x * 2.0 + icon_w + gap + m.box_rect.width())
                .min((container.width() - 20.0).max(80.0));
            let pill_center = os_drop_pill_center(container, pill_h, visual.pill_at_bottom);
            let pill_rect = Rect::from_center_size(pill_center, vec2(pill_w, pill_h));
            let pill_radius = 12.0;
            let corners = CornerRadius::same(pill_radius as u8);

            let mut shapes = vec![
                el.surface.overlay_shadow_shape(pill_rect, pill_radius, &ds.cs),
                egui::Shape::rect_filled(pill_rect, corners, card_fill),
            ];
            let card_stroke = el.overlay_stroke(&ds.cs);
            if card_stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(
                    pill_rect,
                    corners,
                    card_stroke,
                    egui::StrokeKind::Inside,
                ));
            }
            ui.painter().add(egui::Shape::Vec(shapes));

            let cy = pill_rect.center().y;
            let ix = pill_rect.left() + pad_x + icon_w * 0.5;
            ds::kit::elements::paint_icon_centered(
                ui.painter(),
                pos2(ix, cy),
                icon,
                16.0,
                el.icon_style,
                accent,
            );
            let tx = pill_rect.left() + pad_x + icon_w + gap;
            paint_on_baseline(ui.painter(), sh, m, tx, cy + m.ascender_h * 0.5);
        });
}

// ---------------------------------------------------------------------------
// Off-Thread Popover Metadata & Thumbnail Cache (Zero UI-Thread IO)
// ---------------------------------------------------------------------------

/// Collect direct files from `<thread-stem>-attachments` sibling folder in `FileCache` (if present).
pub fn thread_sibling_attachment_files<'a>(
    files: &'a FileCache, local_archived: &BTreeSet<Uuid>, doc_id: Uuid,
) -> Vec<&'a File> {
    let Some(doc) = files.get_by_id(doc_id) else {
        return Vec::new();
    };
    let stem = doc.name.strip_suffix(".thread").unwrap_or(&doc.name);
    if stem.is_empty() {
        return Vec::new();
    }
    let target_name = format!("{stem}-attachments");
    let Some(folder) = files
        .children(doc.parent)
        .into_iter()
        .find(|f| f.is_folder() && f.name == target_name)
    else {
        return Vec::new();
    };
    files
        .children(folder.id)
        .into_iter()
        .filter(|f| f.is_document() && !local_archived.contains(&f.id))
        .collect()
}

/// Semantic DS status badge classification for a local file referenced in a `.thread`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadRefBadge {
    Embed,
    Updated,
    Conflict,
    Tracked,
    Missing,
    TooLarge,
}

impl ThreadRefBadge {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Embed => "Embed",
            Self::Updated => "Updated",
            Self::Conflict => "Conflict (creates copy)",
            Self::Tracked => "Tracked",
            Self::Missing => "Missing",
            Self::TooLarge => "Too large",
        }
    }

    pub const fn tone(self) -> StatusTone {
        match self {
            Self::Embed => StatusTone::Accent,
            Self::Updated => StatusTone::Info,
            Self::Conflict => StatusTone::Warning,
            Self::Tracked => StatusTone::Neutral,
            Self::Missing => StatusTone::Neutral,
            Self::TooLarge => StatusTone::Danger,
        }
    }
}

/// Determine the primary semantic DS badge(s) for a referenced local artifact candidate.
pub fn thread_candidate_badges(candidate: &lb_thread::ArtifactCandidate) -> Vec<ThreadRefBadge> {
    let mut out = Vec::new();
    if candidate.size_bytes.is_none() {
        out.push(ThreadRefBadge::Missing);
        return out;
    }
    if candidate
        .size_bytes
        .is_some_and(|b| b > lb_thread::MAX_ARTIFACT_BYTES)
    {
        out.push(ThreadRefBadge::TooLarge);
        return out;
    }
    if candidate.vault_conflict {
        out.push(ThreadRefBadge::Conflict);
    } else if candidate.updated_since_import {
        out.push(ThreadRefBadge::Updated);
    }
    if candidate.is_embed {
        out.push(ThreadRefBadge::Embed);
    } else if candidate.is_git_tracked && out.is_empty() {
        out.push(ThreadRefBadge::Tracked);
    }
    out
}

/// True when a local candidate can be checked and imported into the vault.
pub fn is_thread_candidate_selectable(candidate: &lb_thread::ArtifactCandidate) -> bool {
    let too_large = candidate
        .size_bytes
        .is_some_and(|b| b > lb_thread::MAX_ARTIFACT_BYTES);
    let up_to_date =
        candidate.already_imported && !candidate.updated_since_import && !candidate.vault_conflict;
    candidate.size_bytes.is_some() && !too_large && !up_to_date
}

/// Partition thread vault attachments and scanned local candidates into the two
/// unified popover sections:
/// 1. **Attached to this thread** — deduplicated live vault files (companion folder +
///    `<stem>-attachments` + recorded `Body::Artifact` file IDs), excluding soft-archived IDs.
/// 2. **Referenced on this device** — local files that are unimported, updated on disk, or
///    conflicting with vault edits (omitting already up-to-date imported files so there is zero
///    duplication between the two sections).
pub fn partition_thread_sections(
    folder_files: Vec<(Uuid, String, u64)>,
    artifact_vault_files: Vec<(Uuid, String, u64)>,
    local_archived: &BTreeSet<Uuid>,
    candidates: Vec<lb_thread::ArtifactCandidate>,
) -> (Vec<(Uuid, String, u64)>, Vec<lb_thread::ArtifactCandidate>) {
    let mut attached = Vec::new();
    let mut seen_ids = HashSet::new();
    for item in folder_files.into_iter().chain(artifact_vault_files) {
        if !local_archived.contains(&item.0) && seen_ids.insert(item.0) {
            attached.push(item);
        }
    }
    attached.sort_by_key(|a| a.1.to_ascii_lowercase());

    let referenced: Vec<lb_thread::ArtifactCandidate> = candidates
        .into_iter()
        .filter(|c| {
            let up_to_date = c.already_imported && !c.updated_since_import && !c.vault_conflict;
            !up_to_date
        })
        .collect();

    (attached, referenced)
}

/// Visual state of the Object Bar `[ 📎 N ]` Attachments pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentPillMode {
    /// Hide the pill completely (0 attachments on a non-thread note with popover closed).
    Hidden,
    /// Anchor popover without a visible pill (opened via `⌘K` on an attachment-free note).
    PopoverOnly,
    /// Quiet icon-only paperclip pill (`📎`, shown on `.thread` tabs when 0 attached & 0 local).
    IconOnly,
    /// Paperclip + count pill (`📎 N`).
    Count(usize),
}

/// Resolve how the Object Bar Attachments control should render for a document tab.
pub fn resolve_object_bar_pill_mode(
    is_thread: bool, attached_count: usize, referenced_local_count: usize, popover_open: bool,
) -> AttachmentPillMode {
    if is_thread {
        if attached_count > 0 {
            AttachmentPillMode::Count(attached_count)
        } else if referenced_local_count > 0 {
            AttachmentPillMode::Count(referenced_local_count)
        } else {
            AttachmentPillMode::IconOnly
        }
    } else if attached_count > 0 {
        AttachmentPillMode::Count(attached_count)
    } else if popover_open {
        AttachmentPillMode::PopoverOnly
    } else {
        AttachmentPillMode::Hidden
    }
}

/// Snapshot produced off-thread for a `.thread` document's unified Attachments popover.
#[derive(Clone)]
pub struct ThreadAttachmentsSnapshot {
    pub scan_id: u64,
    pub attached: Vec<AttachmentRowMeta>,
    pub total_attached_bytes: u64,
    pub referenced: Vec<lb_thread::ArtifactCandidate>,
}

#[derive(Clone)]
enum ThreadCacheEntry {
    Loading,
    Ready(ThreadAttachmentsSnapshot),
}

type ThreadEntriesMap = HashMap<(Uuid, u64), ThreadCacheEntry>;

/// Unified attachment count for Info Popover / Object Bar (zero UI-thread IO).
pub fn attachment_count_for_doc_in(
    files: &FileCache, local_folders: &HashMap<Uuid, Uuid>, local_archived: &BTreeSet<Uuid>,
    cache: &AttachmentsPopoverCache, doc_id: Uuid, is_thread: bool,
) -> usize {
    let mut ids: HashSet<Uuid> = user_attachment_files(files, local_folders, local_archived, doc_id)
        .into_iter()
        .map(|f| f.id)
        .collect();
    if is_thread {
        for f in thread_sibling_attachment_files(files, local_archived, doc_id) {
            ids.insert(f.id);
        }
        if let Some(snap) = cache.cached_thread_snapshot(doc_id) {
            for row in &snap.attached {
                if !local_archived.contains(&row.id) {
                    ids.insert(row.id);
                }
            }
        }
    }
    ids.len()
}

#[derive(Clone)]
pub struct AttachmentRowMeta {
    pub id: Uuid,
    pub name: String,
    pub size_bytes: u64,
    pub referenced: bool,
    pub thumbnail: Option<Arc<ColorImage>>,
}

#[derive(Clone)]
pub struct AttachmentsSnapshot {
    pub rows: Vec<AttachmentRowMeta>,
    pub total_bytes: u64,
    pub unused_count: usize,
}

#[derive(Clone)]
enum CacheEntry {
    Loading,
    Ready(AttachmentsSnapshot),
}

struct LoadAttachmentInput {
    id: Uuid,
    name: String,
    cached_size_bytes: u64,
}

type AttachmentEntriesMap = HashMap<(Uuid, u64, u64), CacheEntry>;

/// Off-thread metadata + thumbnail + `.thread` artifact scanner cache for the `AT1` Attachments popover.
///
/// Keyed by `(doc_id, files_epoch, text_seq)` for notes and `(doc_id, files_epoch)` for threads
/// so `core.read_document`, `lb_thread::scan_thread_artifacts_with_vault`, and image decoding
/// NEVER execute on the UI thread.
#[derive(Clone, Default)]
pub struct AttachmentsPopoverCache {
    entries: Arc<Mutex<AttachmentEntriesMap>>,
    thread_entries: Arc<Mutex<ThreadEntriesMap>>,
    thread_scan_seq: Arc<std::sync::atomic::AtomicU64>,
    textures: Arc<Mutex<HashMap<Uuid, TextureHandle>>>,
}

impl AttachmentsPopoverCache {
    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.thread_entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.textures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn invalidate_doc(&self, doc_id: Uuid) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&(id, _, _), _| id != doc_id);
        self.thread_entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&(id, _), _| id != doc_id);
    }

    pub fn cached_thread_snapshot(&self, doc_id: Uuid) -> Option<ThreadAttachmentsSnapshot> {
        let guard = self.thread_entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().find_map(|(&(id, _), v)| {
            if id == doc_id {
                match v {
                    ThreadCacheEntry::Ready(snap) => Some(snap.clone()),
                    ThreadCacheEntry::Loading => None,
                }
            } else {
                None
            }
        })
    }

    fn get_or_spawn_thread(
        &self, app: &ShellApp, ctx: &egui::Context, doc_id: Uuid,
    ) -> (Option<ThreadAttachmentsSnapshot>, bool) {
        let Some(ready) = app.session.ready() else {
            return (None, false);
        };
        let epoch = ready.files_epoch;
        let key = (doc_id, epoch);

        {
            let mut guard = self.thread_entries.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(&key) {
                Some(ThreadCacheEntry::Ready(snap)) => return (Some(snap.clone()), false),
                Some(ThreadCacheEntry::Loading) => {
                    let prev = guard
                        .iter()
                        .filter(|(&(id, _), _)| id == doc_id)
                        .find_map(|(_, v)| match v {
                            ThreadCacheEntry::Ready(snap) => Some(snap.clone()),
                            ThreadCacheEntry::Loading => None,
                        });
                    return (prev, true);
                }
                None => {
                    if guard.len() >= 24 {
                        guard.clear();
                    }
                    guard.insert(key, ThreadCacheEntry::Loading);
                }
            }
        }

        // Snapshot folder files & lookup table strictly from in-memory FileCache (zero UI-thread IO).
        let (folder_files, file_lookup) = {
            let files = ready.workspace.files.read().unwrap();
            let mut list: Vec<(Uuid, String, u64)> = user_attachment_files(
                &files,
                &app.settings.local_attachment_folders,
                &app.settings.local_archived,
                doc_id,
            )
            .into_iter()
            .map(|f| (f.id, f.name.clone(), f.size_bytes))
            .collect();
            for f in thread_sibling_attachment_files(&files, &app.settings.local_archived, doc_id) {
                if !list.iter().any(|(id, _, _)| *id == f.id) {
                    list.push((f.id, f.name.clone(), f.size_bytes));
                }
            }
            let lookup: HashMap<Uuid, (String, u64)> = files
                .all_files()
                .filter(|f| f.is_document())
                .map(|f| (f.id, (f.name.clone(), f.size_bytes)))
                .collect();
            (list, lookup)
        };

        let local_archived = app.settings.local_archived.clone();
        let cwd = ready.workspace.cfg.get_thread_prefs(doc_id).dir;
        let core = ready.workspace.core.clone();
        let thread_entries = Arc::clone(&self.thread_entries);
        let scan_id = self
            .thread_scan_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let ctx = ctx.clone();

        let spawned = std::thread::Builder::new()
            .name("thread-attachments-scan".into())
            .spawn(move || {
                let snap = load_thread_attachments_snapshot(
                    &core,
                    doc_id,
                    scan_id,
                    cwd,
                    folder_files,
                    file_lookup,
                    &local_archived,
                );
                {
                    let mut guard = thread_entries.lock().unwrap_or_else(|e| e.into_inner());
                    guard.retain(|&(id, ep), _| id != doc_id || ep == epoch);
                    guard.insert(key, ThreadCacheEntry::Ready(snap));
                }
                ctx.request_repaint();
            });

        if spawned.is_err() {
            self.thread_entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            return (None, false);
        }

        (None, true)
    }

    fn texture_for(
        &self, ctx: &egui::Context, id: Uuid, img: &ColorImage,
    ) -> TextureHandle {
        let mut guard = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tex) = guard.get(&id) {
            return tex.clone();
        }
        if guard.len() >= 64 {
            guard.clear();
        }
        let handle = ctx.load_texture(
            format!("att_thumb_{id}"),
            img.clone(),
            TextureOptions::LINEAR,
        );
        guard.insert(id, handle.clone());
        handle
    }

    fn get_or_spawn(
        &self, app: &ShellApp, ctx: &egui::Context, doc_id: Uuid, live_text: Option<(u64, String)>,
    ) -> Option<AttachmentsSnapshot> {
        let ready = app.session.ready()?;
        let epoch = ready.files_epoch;
        let text_seq = live_text.as_ref().map(|(seq, _)| *seq).unwrap_or(0);
        let key = (doc_id, epoch, text_seq);

        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(&key) {
                Some(CacheEntry::Ready(snap)) => return Some(snap.clone()),
                Some(CacheEntry::Loading) => {
                    // Fall back to the most recent ready snapshot for this doc so the list
                    // doesn't flicker while typing updates `text_seq`.
                    return guard
                        .iter()
                        .filter(|(&(id, _, _), _)| id == doc_id)
                        .find_map(|(_, v)| match v {
                            CacheEntry::Ready(snap) => Some(snap.clone()),
                            CacheEntry::Loading => None,
                        });
                }
                None => {
                    if guard.len() >= 32 {
                        guard.clear();
                    }
                    guard.insert(key, CacheEntry::Loading);
                }
            }
        }

        // Snapshot attachment list strictly from in-memory FileCache (zero UI-thread IO).
        let inputs: Vec<LoadAttachmentInput> = {
            let files = ready.workspace.files.read().unwrap();
            user_attachment_files(
                &files,
                &app.settings.local_attachment_folders,
                &app.settings.local_archived,
                doc_id,
            )
            .into_iter()
                .map(|f| LoadAttachmentInput {
                    id: f.id,
                    name: f.name.clone(),
                    cached_size_bytes: f.size_bytes,
                })
                .collect()
        };

        let core = ready.workspace.core.clone();
        let entries = Arc::clone(&self.entries);
        let ctx = ctx.clone();
        let live_doc_text = live_text.map(|(_, s)| s);

        let spawned = std::thread::Builder::new()
            .name("attachments-meta".into())
            .spawn(move || {
                let snap = load_attachments_snapshot(&core, doc_id, inputs, live_doc_text);
                {
                    let mut guard = entries.lock().unwrap_or_else(|e| e.into_inner());
                    // Prune older entries for the same doc to keep memory bounded.
                    guard.retain(|&(id, ep, seq), _| id != doc_id || (ep == epoch && seq == text_seq));
                    guard.insert(key, CacheEntry::Ready(snap));
                }
                ctx.request_repaint();
            });

        if spawned.is_err() {
            self.entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }

        None
    }
}

fn load_attachments_snapshot(
    core: &Lb, doc_id: Uuid, inputs: Vec<LoadAttachmentInput>, live_doc_text: Option<String>,
) -> AttachmentsSnapshot {
    let doc_text = live_doc_text.unwrap_or_else(|| {
        core.read_document(doc_id)
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    });

    let mut rows = Vec::with_capacity(inputs.len());
    let mut total_bytes = 0u64;
    let mut unused_count = 0usize;

    for item in inputs {
        let is_img = is_image_attachment(&item.name);
        let need_bytes =
            item.cached_size_bytes == 0 || (is_img && item.cached_size_bytes as usize <= MAX_THUMB_BYTES);
        let bytes = if need_bytes { core.read_document(item.id).ok() } else { None };
        let size_bytes = bytes
            .as_ref()
            .map(|b| b.len() as u64)
            .filter(|&n| n > 0)
            .unwrap_or(item.cached_size_bytes);
        let thumbnail = if is_img {
            bytes
                .as_deref()
                .filter(|b| !b.is_empty() && b.len() <= MAX_THUMB_BYTES)
                .and_then(decode_square_thumbnail)
        } else {
            None
        };
        let referenced = is_attachment_referenced(&doc_text, item.id, &item.name);
        if !referenced {
            unused_count += 1;
        }
        total_bytes = total_bytes.saturating_add(size_bytes);
        rows.push(AttachmentRowMeta {
            id: item.id,
            name: item.name,
            size_bytes,
            referenced,
            thumbnail,
        });
    }

    AttachmentsSnapshot { rows, total_bytes, unused_count }
}

fn decode_square_thumbnail(bytes: &[u8]) -> Option<Arc<ColorImage>> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.resize_to_fill(THUMB_PX, THUMB_PX, image::imageops::FilterType::Triangle);
    let rgba = thumb.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(Arc::new(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw())))
}

fn load_thread_attachments_snapshot(
    core: &Lb, doc_id: Uuid, scan_id: u64, cwd: Option<PathBuf>,
    folder_files: Vec<(Uuid, String, u64)>, file_lookup: HashMap<Uuid, (String, u64)>,
    local_archived: &BTreeSet<Uuid>,
) -> ThreadAttachmentsSnapshot {
    let bytes = core.read_document(doc_id).unwrap_or_default();
    let buffer = lb::model::thread::Buffer::new(&bytes);

    let active_turns: HashSet<Uuid> = buffer.turns().into_iter().map(|t| t.id).collect();
    let artifact_vault_files: Vec<(Uuid, String, u64)> = buffer
        .artifacts()
        .into_iter()
        .filter(|a| a.turn.is_none_or(|t| active_turns.contains(&t)))
        .filter_map(|a| {
            let (name, cached_sz) = file_lookup.get(&a.file_id)?;
            Some((a.file_id, name.clone(), *cached_sz))
        })
        .collect();

    let async_lb = core.async_lb().clone();
    let candidates = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(lb_thread::scan_thread_artifacts_with_vault(
            &async_lb,
            &buffer,
            cwd.as_deref(),
        )),
        Err(_) => lb_thread::scan_thread_artifacts(&buffer, cwd.as_deref()),
    };

    let (attached_inputs, referenced) =
        partition_thread_sections(folder_files, artifact_vault_files, local_archived, candidates);

    let mut attached = Vec::with_capacity(attached_inputs.len());
    let mut total_attached_bytes = 0u64;
    for (id, name, cached_size_bytes) in attached_inputs {
        let is_img = is_image_attachment(&name);
        let need_bytes =
            cached_size_bytes == 0 || (is_img && cached_size_bytes as usize <= MAX_THUMB_BYTES);
        let raw = if need_bytes { core.read_document(id).ok() } else { None };
        let size_bytes = raw
            .as_ref()
            .map(|b| b.len() as u64)
            .filter(|&n| n > 0)
            .unwrap_or(cached_size_bytes);
        let thumbnail = if is_img {
            raw.as_deref()
                .filter(|b| !b.is_empty() && b.len() <= MAX_THUMB_BYTES)
                .and_then(decode_square_thumbnail)
        } else {
            None
        };
        total_attached_bytes = total_attached_bytes.saturating_add(size_bytes);
        attached.push(AttachmentRowMeta {
            id,
            name,
            size_bytes,
            referenced: true,
            thumbnail,
        });
    }

    ThreadAttachmentsSnapshot { scan_id, attached, total_attached_bytes, referenced }
}

// ---------------------------------------------------------------------------
// `AT1` Conditional Paperclip Pill & Airy Popover State + UI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct OpenAttachmentsPopover {
    doc_id: Uuid,
    opened_pass: u64,
}

fn attachments_popover_id() -> Id {
    Id::unique("shell_attachments_popover")
}

pub fn is_popover_open(ctx: &egui::Context, doc_id: Uuid) -> bool {
    ctx.data(|d| {
        d.get_temp::<OpenAttachmentsPopover>(attachments_popover_id())
            .is_some_and(|p| p.doc_id == doc_id)
    })
}

pub fn is_any_popover_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<OpenAttachmentsPopover>(attachments_popover_id())
            .is_some()
    })
}

pub fn toggle_popover(ctx: &egui::Context, doc_id: Uuid) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        if d.get_temp::<OpenAttachmentsPopover>(attachments_popover_id())
            .is_some_and(|p| p.doc_id == doc_id)
        {
            d.remove_temp::<OpenAttachmentsPopover>(attachments_popover_id());
        } else {
            d.insert_temp(
                attachments_popover_id(),
                OpenAttachmentsPopover { doc_id, opened_pass: pass },
            );
        }
    });
}

pub fn close_popover(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove_temp::<OpenAttachmentsPopover>(attachments_popover_id()));
}

/// Conditional Object Bar `[ 📎 N ]` pill and anchored `AT1` popover.
///
/// For Markdown/other documents, renders ZERO chrome when `doc_id` has 0 attachments
/// (unless explicitly opened via `Attachments…` in `⌘K` / `•••`).
/// For `.thread` tabs, always surfaces the unified Attachments & Artifacts pill (`📎` or `📎 N`).
///
/// Returns `true` if a visible control was painted in the Object Bar.
#[allow(clippy::too_many_arguments)]
pub fn show_object_bar_control(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, is_markdown: bool, is_thread: bool,
    right_x: &mut f32, cy: f32, gap: f32, bar_bottom: f32, queue: &mut Vec<Action>,
) -> bool {
    let thread_scan = if is_thread {
        Some(app.attachments_cache.get_or_spawn_thread(app, ui.ctx(), doc_id))
    } else {
        None
    };

    let attached_count = app
        .session
        .ready()
        .map(|r| {
            let files = r.workspace.files.read().unwrap();
            attachment_count_for_doc_in(
                &files,
                &app.settings.local_attachment_folders,
                &app.settings.local_archived,
                &app.attachments_cache,
                doc_id,
                is_thread,
            )
        })
        .unwrap_or(0);
    let referenced_local_count = thread_scan
        .as_ref()
        .and_then(|(snap, _)| snap.as_ref())
        .map(|s| s.referenced.iter().filter(|c| is_thread_candidate_selectable(c)).count())
        .unwrap_or(0);
    let open = is_popover_open(ui.ctx(), doc_id);

    let mode =
        resolve_object_bar_pill_mode(is_thread, attached_count, referenced_local_count, open);
    if mode == AttachmentPillMode::Hidden {
        return false;
    }

    let mut painted_control = false;
    let (trigger_rect, anchor) = match mode {
        AttachmentPillMode::Count(n) => {
            painted_control = true;
            let label = n.to_string();
            let btn = Button::ghost(&ds.cs, &label)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .icon(phosphor::PAPERCLIP)
                .selected(open)
                .icon_morph(true)
                .id(ui.make_persistent_id(("obj_attachments_pill", doc_id)));
            let sz = btn.measure_size(ui);
            let h = ButtonSize::Compact.height();
            let slot = Rect::from_center_size(pos2(*right_x - sz.x * 0.5, cy), vec2(sz.x, h));
            let resp = btn.show_in(ui, slot);
            let tip = if is_thread {
                if attached_count > 0 && referenced_local_count > 0 {
                    format!(
                        "{attached_count} attached · {referenced_local_count} referenced on this device"
                    )
                } else if attached_count > 0 {
                    if attached_count == 1 {
                        "1 attachment".to_string()
                    } else {
                        format!("{attached_count} attachments")
                    }
                } else if referenced_local_count == 1 {
                    "1 local file referenced · Import".to_string()
                } else {
                    format!("{referenced_local_count} local files referenced · Import")
                }
            } else if n == 1 {
                "1 attachment".to_string()
            } else {
                format!("{n} attachments")
            };
            if !open {
                ds::show_tooltip_below(ui.ctx(), ds, &resp, &tip, None);
            }
            if activated(&resp) {
                crate::components::domain::object_bar::close_info_popover(ui.ctx());
                toggle_popover(ui.ctx(), doc_id);
            }
            *right_x = slot.left() - gap;
            (slot, pos2(slot.right(), slot.bottom() + 6.0))
        }
        AttachmentPillMode::IconOnly => {
            painted_control = true;
            let btn = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PAPERCLIP)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .selected(open)
                .icon_morph(true)
                .id(ui.make_persistent_id(("obj_attachments_pill", doc_id)));
            let sz = btn.measure_size(ui);
            let h = ButtonSize::Compact.height();
            let slot = Rect::from_center_size(pos2(*right_x - sz.x * 0.5, cy), vec2(sz.x, h));
            let resp = btn.show_in(ui, slot);
            if !open {
                ds::show_tooltip_below(ui.ctx(), ds, &resp, "Attachments & artifacts", None);
            }
            if activated(&resp) {
                crate::components::domain::object_bar::close_info_popover(ui.ctx());
                toggle_popover(ui.ctx(), doc_id);
            }
            *right_x = slot.left() - gap;
            (slot, pos2(slot.right(), slot.bottom() + 6.0))
        }
        AttachmentPillMode::PopoverOnly => {
            let anchor_rect =
                Rect::from_min_size(pos2(*right_x - 28.0, bar_bottom - 28.0), vec2(28.0, 28.0));
            (anchor_rect, pos2(*right_x, bar_bottom + 6.0))
        }
        AttachmentPillMode::Hidden => unreachable!(),
    };

    if is_popover_open(ui.ctx(), doc_id) {
        if is_thread {
            let (snap, scanning) = thread_scan.unwrap_or((None, false));
            show_thread_attachments_popover(
                app,
                ui.ctx(),
                ds,
                doc_id,
                snap,
                scanning,
                anchor,
                trigger_rect,
                queue,
            );
        } else {
            show_attachments_popover(
                app,
                ui.ctx(),
                ds,
                doc_id,
                is_markdown,
                anchor,
                trigger_rect,
                queue,
            );
        }
    }

    painted_control
}

#[derive(Clone, Default)]
struct ThreadRefSelectionState {
    scan_id: u64,
    selected: HashSet<PathBuf>,
}

fn thread_ref_selection_id(doc_id: Uuid) -> Id {
    Id::unique(("thread_att_ref_sel", doc_id))
}

#[allow(clippy::too_many_arguments)]
fn show_thread_attachments_popover(
    app: &ShellApp, ctx: &egui::Context, ds: &DesktopDs, doc_id: Uuid,
    snap: Option<ThreadAttachmentsSnapshot>, scanning: bool, anchor: Pos2, trigger: Rect,
    queue: &mut Vec<Action>,
) {
    let opened_pass = ctx
        .data(|d| {
            d.get_temp::<OpenAttachmentsPopover>(attachments_popover_id())
                .map(|p| p.opened_pass)
        })
        .unwrap_or(0);
    let pass = ctx.cumulative_pass_nr();

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        close_popover(ctx);
        return;
    }

    let fallback_attached: Vec<AttachmentRowMeta> = if snap.is_none() {
        app.session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                let mut rows = Vec::new();
                let mut seen = HashSet::new();
                for f in user_attachment_files(
                    &files,
                    &app.settings.local_attachment_folders,
                    &app.settings.local_archived,
                    doc_id,
                )
                .into_iter()
                .chain(thread_sibling_attachment_files(
                    &files,
                    &app.settings.local_archived,
                    doc_id,
                )) {
                    if seen.insert(f.id) {
                        rows.push(AttachmentRowMeta {
                            id: f.id,
                            name: f.name.clone(),
                            size_bytes: f.size_bytes,
                            referenced: true,
                            thumbnail: None,
                        });
                    }
                }
                rows
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let attached_rows: Vec<AttachmentRowMeta> = match &snap {
        Some(s) => s
            .attached
            .iter()
            .filter(|r| !app.settings.local_archived.contains(&r.id))
            .cloned()
            .collect(),
        None => fallback_attached,
    };
    let total_attached_bytes: u64 = attached_rows.iter().map(|r| r.size_bytes).sum();
    let referenced_list: Vec<lb_thread::ArtifactCandidate> =
        snap.as_ref().map(|s| s.referenced.clone()).unwrap_or_default();
    let scan_id = snap.as_ref().map(|s| s.scan_id).unwrap_or(0);

    // Sync checkbox selection state whenever a fresh scan completes.
    let sel_id = thread_ref_selection_id(doc_id);
    let mut sel_state = ctx
        .data(|d| d.get_temp::<ThreadRefSelectionState>(sel_id))
        .unwrap_or_default();
    if scan_id != 0 && sel_state.scan_id != scan_id {
        let mut init = HashSet::new();
        for c in &referenced_list {
            if is_thread_candidate_selectable(c) && c.recommended() {
                init.insert(c.local_path.clone());
            }
        }
        sel_state = ThreadRefSelectionState { scan_id, selected: init };
    }
    // Prune any non-selectable paths.
    let selectable_paths: HashSet<&PathBuf> = referenced_list
        .iter()
        .filter(|c| is_thread_candidate_selectable(c))
        .map(|c| &c.local_path)
        .collect();
    sel_state
        .selected
        .retain(|p| selectable_paths.contains(p));

    let auto_attach_embeds = app
        .session
        .ready()
        .map(|r| r.workspace.cfg.get_thread_prefs(doc_id).auto_attach_embeds)
        .unwrap_or(true);
    let importing = app.importing_thread_artifacts.contains(&doc_id);

    let pad = 14.0;
    let inner_w = THREAD_POPOVER_W - pad * 2.0;
    let screen = ctx.content_rect();
    let left = (anchor.x - THREAD_POPOVER_W)
        .clamp(screen.left() + 8.0, (screen.right() - THREAD_POPOVER_W - 8.0).max(8.0));
    let top = anchor
        .y
        .clamp(screen.top() + 8.0, (screen.bottom() - 280.0).max(8.0));

    let el = ds.el();
    let card_fill = el.surface.card_fill(&ds.cs);
    let pop_radius = ds::kit::controls::overlay_radius(el);

    let area_resp = Area::new(Id::unique("shell_attachments_popover_area"))
        .order(Order::Foreground)
        .fixed_pos(pos2(left, top))
        .fade_in(false)
        .show(ctx, |ui| {
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let frame = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(pad as i8));

            let inner = frame.show(ui, |ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // ── Section 1: Attached to this thread ──
                let att_summary = if attached_rows.is_empty() {
                    "0 files".to_string()
                } else {
                    let noun = if attached_rows.len() == 1 { "file" } else { "files" };
                    if total_attached_bytes > 0 {
                        format!("{} {noun} · {}", attached_rows.len(), format_bytes(total_attached_bytes))
                    } else {
                        format!("{} {noun}", attached_rows.len())
                    }
                };
                paint_section_header(ui, ds, inner_w, "Attached to this thread", &att_summary);
                ui.add_space(6.0);

                if attached_rows.is_empty() {
                    paint_quiet_empty_line(ui, ds, inner_w, "No files attached yet");
                } else {
                    let row_gap = 2.0;
                    let mut paint_attached = |ui: &mut Ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for (idx, row) in attached_rows.iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(row_gap);
                            }
                            paint_attachment_row(app, ui, ds, doc_id, false, row, inner_w, queue);
                        }
                    };
                    if attached_rows.len() > 4 {
                        let list_h = 4.0 * ROW_H + 3.0 * row_gap;
                        let scroll_id = ui.make_persistent_id(("thread_att_attached_scroll", doc_id));
                        ScrollView::vertical(&ds.cs, el, scroll_id)
                            .extent(Extent::Fixed(list_h))
                            .cross(inner_w)
                            .ground(card_fill)
                            .edges(Edge::Bare, Edge::Open)
                            .tail(false)
                            .row(ROW_H)
                            .show(ui, |ui, _| paint_attached(ui));
                    } else {
                        paint_attached(ui);
                    }
                }

                // ── Hairline separator between sections ──
                ui.add_space(10.0);
                let (hr1, _) = ui.allocate_exact_size(vec2(inner_w, 1.0), Sense::hover());
                ui.painter().hline(
                    hr1.left()..=hr1.right(),
                    hr1.center().y,
                    Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                );
                ui.add_space(10.0);

                // ── Section 2: Referenced on this device ──
                let ref_summary = if scanning && snap.is_none() {
                    "Scanning…".to_string()
                } else if referenced_list.is_empty() {
                    "All synced".to_string()
                } else if referenced_list.len() == 1 {
                    "1 file".to_string()
                } else {
                    format!("{} files", referenced_list.len())
                };
                paint_section_header(ui, ds, inner_w, "Referenced on this device", &ref_summary);
                ui.add_space(6.0);

                if scanning && snap.is_none() {
                    paint_quiet_empty_line(ui, ds, inner_w, "Scanning referenced local files…");
                } else if referenced_list.is_empty() {
                    paint_quiet_empty_line(
                        ui,
                        ds,
                        inner_w,
                        "No unimported local files referenced",
                    );
                } else {
                    let row_gap = 2.0;
                    let mut paint_refs = |ui: &mut Ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for (idx, cand) in referenced_list.iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(row_gap);
                            }
                            paint_thread_referenced_row(
                                ui,
                                ds,
                                doc_id,
                                idx,
                                cand,
                                &mut sel_state.selected,
                                inner_w,
                            );
                        }
                    };
                    if referenced_list.len() > MAX_VISIBLE_ROWS {
                        let vis = MAX_VISIBLE_ROWS as f32;
                        let list_h = vis * THREAD_REF_ROW_H + (vis - 1.0) * row_gap;
                        let scroll_id = ui.make_persistent_id(("thread_att_ref_scroll", doc_id));
                        ScrollView::vertical(&ds.cs, el, scroll_id)
                            .extent(Extent::Fixed(list_h))
                            .cross(inner_w)
                            .ground(card_fill)
                            .edges(Edge::Bare, Edge::Open)
                            .tail(false)
                            .row(THREAD_REF_ROW_H)
                            .show(ui, |ui, _| paint_refs(ui));
                    } else {
                        paint_refs(ui);
                    }
                }

                // ── Footer: Auto-attach embeds toggle + Attach file… + Primary Import selected ──
                ui.add_space(10.0);
                let (hr2, _) = ui.allocate_exact_size(vec2(inner_w, 1.0), Sense::hover());
                ui.painter().hline(
                    hr2.left()..=hr2.right(),
                    hr2.center().y,
                    Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                );
                ui.add_space(8.0);

                // Row 1: Auto-attach embeds switch
                let (toggle_rect, _) = ui.allocate_exact_size(vec2(inner_w, 28.0), Sense::hover());
                let tcy = toggle_rect.center().y;
                let (tsh, tm) = prepare_custom(
                    ctx,
                    "Auto-attach embeds",
                    12.5,
                    16.0,
                    Weight::Regular,
                    ds.cs.neutral.text_high(),
                    inner_w - 52.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    tsh,
                    tm,
                    toggle_rect.left(),
                    tcy + tm.ascender_h * 0.5,
                );
                let mut auto_on = auto_attach_embeds;
                let sw_rect = Rect::from_center_size(
                    pos2(toggle_rect.right() - 20.0, tcy),
                    vec2(40.0, 26.0),
                );
                let ctl = ds.ctl();
                let (sw_changed, _) = place_at(
                    ui,
                    sw_rect,
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        switch(
                            ui,
                            &ctl,
                            ui.make_persistent_id(("thread_auto_attach_sw", doc_id)),
                            &mut auto_on,
                        )
                    },
                );
                if sw_changed {
                    queue.push(A::SetThreadAutoAttachEmbeds { doc_id, enabled: auto_on });
                }

                ui.add_space(8.0);

                // Row 2: Quiet `Attach file…` left, Primary `Import selected` right
                let footer_h = ButtonSize::Compact.height();
                let (footer_rect, _) =
                    ui.allocate_exact_size(vec2(inner_w, footer_h), Sense::hover());
                let fcy = footer_rect.center().y;

                let attach_btn = Button::ghost(&ds.cs, "Attach file…")
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Chrome)
                    .icon(phosphor::PLUS)
                    .id(ui.make_persistent_id(("att_thread_footer_attach", doc_id)));
                let attach_sz = attach_btn.measure_size(ui);
                let attach_slot = Rect::from_min_size(
                    pos2(footer_rect.left(), fcy - footer_h * 0.5),
                    vec2(attach_sz.x, footer_h),
                );
                let attach_resp = attach_btn.show_in(ui, attach_slot);
                if activated(&attach_resp) {
                    close_popover(ctx);
                    queue.push(A::AttachFilePick(doc_id));
                }

                let selected_candidates: Vec<lb_thread::ArtifactCandidate> = referenced_list
                    .iter()
                    .filter(|c| sel_state.selected.contains(&c.local_path))
                    .cloned()
                    .collect();
                let sel_count = selected_candidates.len();
                let import_label = if importing {
                    "Importing…".to_string()
                } else if sel_count > 0 {
                    format!("Import selected ({sel_count})")
                } else {
                    "Import selected".to_string()
                };
                let import_btn = Button::primary(&ds.cs, &import_label)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Chrome)
                    .disabled(importing || sel_count == 0)
                    .id(ui.make_persistent_id(("att_thread_import_selected", doc_id)));
                let import_sz = import_btn.measure_size(ui);
                let import_slot = Rect::from_min_size(
                    pos2(footer_rect.right() - import_sz.x, fcy - footer_h * 0.5),
                    vec2(import_sz.x, footer_h),
                );
                let import_resp = import_btn.show_in(ui, import_slot);
                if !importing && sel_count > 0 && activated(&import_resp) {
                    queue.push(A::ImportThreadArtifacts {
                        doc_id,
                        candidates: selected_candidates,
                    });
                }
            });

            let pop_rect = inner.response.rect;
            let corners = CornerRadius::same(pop_radius.round() as u8);
            let card_stroke = el.overlay_stroke(&ds.cs);
            let mut shapes = vec![
                el.surface.overlay_shadow_shape(pop_rect, pop_radius, &ds.cs),
                egui::Shape::rect_filled(pop_rect, corners, card_fill),
            ];
            if card_stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(
                    pop_rect,
                    corners,
                    card_stroke,
                    egui::StrokeKind::Inside,
                ));
            }
            ui.painter().set(bg_idx, egui::Shape::Vec(shapes));
        });

    ctx.data_mut(|d| d.insert_temp(sel_id, sel_state));

    if pass > opened_pass && ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area_resp.response.rect.contains(pos)
                && !trigger.contains(pos)
                && !crate::shell::toasts::point_in_toast(ctx, pos)
            {
                close_popover(ctx);
            }
        }
    }
}

fn paint_section_header(
    ui: &mut Ui, ds: &DesktopDs, inner_w: f32, title: &str, right_summary: &str,
) {
    let (hdr_rect, _) = ui.allocate_exact_size(vec2(inner_w, 20.0), Sense::hover());
    let cy = hdr_rect.center().y;
    let (t_sh, t_m) = prepare_custom(
        ui.ctx(),
        title,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.neutral.text_low(),
        inner_w * 0.65,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), t_sh, t_m, hdr_rect.left(), cy + t_m.ascender_h * 0.5);

    let (s_sh, s_m) = prepare_custom(
        ui.ctx(),
        right_summary,
        11.5,
        15.0,
        Weight::Regular,
        ds.cs.muted_text,
        inner_w * 0.4,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        s_sh,
        s_m,
        hdr_rect.right() - s_m.box_rect.width(),
        cy + s_m.ascender_h * 0.5,
    );
}

fn paint_quiet_empty_line(ui: &mut Ui, ds: &DesktopDs, inner_w: f32, msg: &str) {
    let (er, _) = ui.allocate_exact_size(vec2(inner_w, 30.0), Sense::hover());
    let (esh, em) = prepare_custom(
        ui.ctx(),
        msg,
        12.5,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        inner_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), esh, em, er.left(), er.center().y + em.ascender_h * 0.5);
}

#[allow(clippy::too_many_arguments)]
fn paint_thread_referenced_row(
    ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, idx: usize,
    cand: &lb_thread::ArtifactCandidate, selected: &mut HashSet<PathBuf>, inner_w: f32,
) {
    let selectable = is_thread_candidate_selectable(cand);
    let is_checked = selectable && selected.contains(&cand.local_path);
    let (rect, _) = ui.allocate_exact_size(vec2(inner_w, THREAD_REF_ROW_H), Sense::hover());
    let hovered = selectable
        && ui
            .ctx()
            .input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p)));
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), ds.cs.neutral.ui_bg_hover());
    }

    let cy = rect.center().y;
    let pad_x = 6.0;
    let cb_rect = Rect::from_center_size(pos2(rect.left() + pad_x + 10.0, cy), vec2(20.0, 26.0));
    let mut ctl = ds.ctl();
    ctl.disabled = !selectable;
    let cb_state = if is_checked { CheckState::Checked } else { CheckState::Unchecked };
    let (cb_clicked, _) = place_at(
        ui,
        cb_rect,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            checkbox(
                ui,
                &ctl,
                ui.make_persistent_id(("thread_ref_cb", doc_id, idx)),
                cb_state,
                "",
            )
        },
    );

    // Semantic DS status badge(s) on the right.
    let badges = thread_candidate_badges(cand);
    let mut rx = rect.right() - pad_x;
    for badge_kind in badges.iter().rev() {
        let b = Badge::new(badge_kind.label())
            .tone(badge_kind.tone())
            .style(ds.feedback);
        let bw = b.measure_width(ui, &ds.cs);
        let bh = Badge::height();
        let br = Rect::from_center_size(pos2(rx - bw * 0.5, cy), vec2(bw, bh));
        let _ = place_at(
            ui,
            br,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| b.show(ui, &ds.cs, ds.el()),
        );
        rx = br.left() - 6.0;
    }

    // Two-line file path & size metadata in the middle.
    let text_left = cb_rect.right() + 6.0;
    let text_w = (rx - text_left).max(40.0);
    let display_name = cand
        .rel_path
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            cand.local_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| cand.local_path.display().to_string())
        });
    let name_ink = if selectable { ds.cs.neutral.text_high() } else { ds.cs.muted_text };
    let (nsh, nm) = prepare_custom(
        ui.ctx(),
        &display_name,
        12.5,
        16.0,
        Weight::Strong,
        name_ink,
        text_w,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        nsh,
        nm,
        text_left,
        rect.top() + 7.0 + nm.first_baseline_offset,
    );

    let sub = match cand.size_bytes {
        Some(bytes) => format!(
            "{} · {}",
            format_bytes(bytes),
            attachment_kind_label(&display_name)
        ),
        None => "File not found on this device".to_string(),
    };
    let (ssh, sm) = prepare_custom(
        ui.ctx(),
        &sub,
        11.5,
        14.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        text_w,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        ssh,
        sm,
        text_left,
        rect.top() + 25.0 + sm.first_baseline_offset,
    );

    let body_rect = Rect::from_min_max(pos2(text_left, rect.top()), pos2(rect.right(), rect.bottom()));
    let body_resp = ui.interact(
        body_rect,
        ui.scope_id().with(("thread_ref_row", doc_id, idx)),
        if selectable { Sense::click() } else { Sense::hover() },
    );
    if selectable && body_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let full_path = cand.local_path.display().to_string();
    ds::show_tooltip(ui.ctx(), ds, &body_resp, &full_path, None);

    if selectable
        && (cb_clicked || body_resp.clicked())
        && !selected.remove(&cand.local_path)
    {
        selected.insert(cand.local_path.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn show_attachments_popover(
    app: &ShellApp, ctx: &egui::Context, ds: &DesktopDs, doc_id: Uuid, is_markdown: bool,
    anchor: Pos2, trigger: Rect, queue: &mut Vec<Action>,
) {
    let opened_pass = ctx
        .data(|d| {
            d.get_temp::<OpenAttachmentsPopover>(attachments_popover_id())
                .map(|p| p.opened_pass)
        })
        .unwrap_or(0);
    let pass = ctx.cumulative_pass_nr();

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        close_popover(ctx);
        return;
    }

    // Grab live in-memory Markdown text if this doc is active (zero IO!), so `Unused`
    // reflects edits immediately even before save.
    let live_text: Option<(u64, String)> = app.session.ready().and_then(|r| {
        let md = r.workspace.current_tab_markdown()?;
        if md.edit.file_id == doc_id {
            Some((md.edit.renderer.text_seq, md.edit.renderer.buffer.current.text.clone()))
        } else {
            None
        }
    });

    let snap = app.attachments_cache.get_or_spawn(app, ctx, doc_id, live_text);
    // Fallback list directly from in-memory FileCache while the background worker loads sizes/thumbs.
    let fallback_rows: Vec<(Uuid, String, u64)> = if snap.is_none() {
        app.session
            .ready()
            .map(|r| {
                user_attachment_files(
                    &r.workspace.files.read().unwrap(),
                    &app.settings.local_attachment_folders,
                    &app.settings.local_archived,
                    doc_id,
                )
                .into_iter()
                .map(|f| (f.id, f.name.clone(), f.size_bytes))
                .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let pad = 14.0;
    let inner_w = POPOVER_W - pad * 2.0;
    let screen = ctx.content_rect();
    let left = (anchor.x - POPOVER_W)
        .clamp(screen.left() + 8.0, (screen.right() - POPOVER_W - 8.0).max(8.0));
    let top = anchor
        .y
        .clamp(screen.top() + 8.0, (screen.bottom() - 220.0).max(8.0));

    let el = ds.el();
    let card_fill = el.surface.card_fill(&ds.cs);
    let pop_radius = ds::kit::controls::overlay_radius(el);

    let area_resp = Area::new(Id::unique("shell_attachments_popover_area"))
        .order(Order::Foreground)
        .fixed_pos(pos2(left, top))
        .fade_in(false)
        .show(ctx, |ui| {
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let frame = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(pad as i8));

            let inner = frame.show(ui, |ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // ── Header: `Attachments` + right-aligned `<N> files · <total_size>` ──
                let (count, total_bytes, unused_ids) = match &snap {
                    Some(s) => (
                        s.rows.len(),
                        s.total_bytes,
                        s.rows
                            .iter()
                            .filter(|r| !r.referenced)
                            .map(|r| r.id)
                            .collect::<Vec<_>>(),
                    ),
                    None => (
                        fallback_rows.len(),
                        fallback_rows.iter().map(|(_, _, sz)| *sz).sum(),
                        Vec::new(),
                    ),
                };

                let (hdr_rect, _) = ui.allocate_exact_size(vec2(inner_w, 22.0), Sense::hover());
                let hdr_cy = hdr_rect.center().y;
                let (t_sh, t_m) = prepare_custom(
                    ctx,
                    "Attachments",
                    14.0,
                    18.0,
                    Weight::Strong,
                    ds.cs.neutral.text_high(),
                    inner_w * 0.55,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(ui.painter(), t_sh, t_m, hdr_rect.left(), hdr_cy + t_m.ascender_h * 0.5);

                let summary = if count == 0 {
                    "0 files".to_string()
                } else {
                    let noun = if count == 1 { "file" } else { "files" };
                    if total_bytes > 0 {
                        format!("{count} {noun} · {}", format_bytes(total_bytes))
                    } else {
                        format!("{count} {noun}")
                    }
                };
                let (s_sh, s_m) = prepare_custom(
                    ctx,
                    &summary,
                    12.0,
                    16.0,
                    Weight::Regular,
                    ds.cs.neutral.text_low(),
                    inner_w * 0.5,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    s_sh,
                    s_m,
                    hdr_rect.right() - s_m.box_rect.width(),
                    hdr_cy + s_m.ascender_h * 0.5,
                );

                ui.add_space(10.0);

                // ── Attachment Rows (or calm empty state) ──
                if count == 0 {
                    let (er, _) = ui.allocate_exact_size(vec2(inner_w, 36.0), Sense::hover());
                    let (esh, em) = prepare_custom(
                        ctx,
                        "No attachments yet",
                        12.5,
                        16.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        inner_w,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        esh,
                        em,
                        er.left(),
                        er.center().y + em.ascender_h * 0.5,
                    );
                } else {
                    let rows_to_draw: Vec<AttachmentRowMeta> = match &snap {
                        Some(s) => s.rows.clone(),
                        None => fallback_rows
                            .iter()
                            .map(|(id, name, size_bytes)| AttachmentRowMeta {
                                id: *id,
                                name: name.clone(),
                                size_bytes: *size_bytes,
                                referenced: true,
                                thumbnail: None,
                            })
                            .collect(),
                    };

                    let row_gap = 2.0;
                    let mut paint_rows = |ui: &mut Ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for (idx, row) in rows_to_draw.iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(row_gap);
                            }
                            paint_attachment_row(
                                app,
                                ui,
                                ds,
                                doc_id,
                                is_markdown,
                                row,
                                inner_w,
                                queue,
                            );
                        }
                    };

                    if rows_to_draw.len() > MAX_VISIBLE_ROWS {
                        let vis = MAX_VISIBLE_ROWS as f32;
                        let list_h = vis * ROW_H + (vis - 1.0) * row_gap;
                        let scroll_id = ui.make_persistent_id(("attachments_scroll", doc_id));
                        ScrollView::vertical(&ds.cs, el, scroll_id)
                            .extent(Extent::Fixed(list_h))
                            .cross(inner_w)
                            .ground(card_fill)
                            .edges(Edge::Bare, Edge::Open)
                            .tail(false)
                            .row(ROW_H)
                            .show(ui, |ui, _| paint_rows(ui));
                    } else {
                        paint_rows(ui);
                    }
                }

                // ── Hairline + Footer (`+ Attach file…` and conditional `Remove unused`) ──
                ui.add_space(10.0);
                let (hr, _) = ui.allocate_exact_size(vec2(inner_w, 1.0), Sense::hover());
                ui.painter().hline(
                    hr.left()..=hr.right(),
                    hr.center().y,
                    Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                );
                ui.add_space(10.0);

                let footer_h = ButtonSize::Compact.height();
                let (footer_rect, _) = ui.allocate_exact_size(vec2(inner_w, footer_h), Sense::hover());
                let fcy = footer_rect.center().y;

                let attach_btn = Button::ghost(&ds.cs, "Attach file…")
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Chrome)
                    .icon(phosphor::PLUS)
                    .id(ui.make_persistent_id(("att_footer_attach", doc_id)));
                let attach_sz = attach_btn.measure_size(ui);
                let attach_slot = Rect::from_min_size(
                    pos2(footer_rect.left(), fcy - footer_h * 0.5),
                    vec2(attach_sz.x, footer_h),
                );
                let attach_resp = attach_btn.show_in(ui, attach_slot);
                if activated(&attach_resp) {
                    close_popover(ctx);
                    queue.push(A::AttachFilePick(doc_id));
                }

                if !unused_ids.is_empty() {
                    let (_, rm_m) = prepare_custom(
                        ctx,
                        "Remove unused",
                        12.0,
                        16.0,
                        Weight::Strong,
                        ds.cs.warning().text_low(),
                        160.0,
                        1,
                        false,
                        false,
                    );
                    let rm_pad_x = 10.0;
                    let rm_w = rm_m.box_rect.width() + rm_pad_x * 2.0;
                    let rm_slot = Rect::from_min_size(
                        pos2(footer_rect.right() - rm_w, fcy - footer_h * 0.5),
                        vec2(rm_w, footer_h),
                    );
                    let rm_resp = ui.interact(
                        rm_slot,
                        ui.scope_id().with(("att_remove_unused", doc_id)),
                        Sense::click(),
                    );
                    if rm_resp.hovered() {
                        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let rm_bg = if rm_resp.hovered() {
                        ds.cs.warning().ui_bg_hover()
                    } else {
                        ds.cs.warning().ui_bg()
                    };
                    let rm_r = el.corner.control_radius(footer_h).round() as u8;
                    ui.painter()
                        .rect_filled(rm_slot, CornerRadius::same(rm_r), rm_bg);
                    let rm_ink = if rm_resp.hovered() {
                        ds.cs.warning().text_high()
                    } else {
                        ds.cs.warning().text_low()
                    };
                    let (rm_sh, rm_m) = prepare_custom(
                        ctx,
                        "Remove unused",
                        12.0,
                        16.0,
                        Weight::Strong,
                        rm_ink,
                        rm_w,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        rm_sh,
                        rm_m,
                        rm_slot.left() + rm_pad_x,
                        fcy + rm_m.ascender_h * 0.5,
                    );
                    if rm_resp.clicked() {
                        queue.push(A::RemoveUnusedAttachments { doc_id, ids: unused_ids });
                    }
                }
            });

            let pop_rect = inner.response.rect;
            let corners = CornerRadius::same(pop_radius.round() as u8);
            let card_stroke = el.overlay_stroke(&ds.cs);
            let mut shapes = vec![
                el.surface.overlay_shadow_shape(pop_rect, pop_radius, &ds.cs),
                egui::Shape::rect_filled(pop_rect, corners, card_fill),
            ];
            if card_stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(
                    pop_rect,
                    corners,
                    card_stroke,
                    egui::StrokeKind::Inside,
                ));
            }
            ui.painter().set(bg_idx, egui::Shape::Vec(shapes));
        });

    // Outside click dismisses (after opening frame), ignoring clicks on active
    // toasts so clicking `Undo` restores right into the still-open popover (`N19`).
    if pass > opened_pass && ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area_resp.response.rect.contains(pos)
                && !trigger.contains(pos)
                && !crate::shell::toasts::point_in_toast(ctx, pos)
            {
                close_popover(ctx);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_attachment_row(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, is_markdown: bool,
    row: &AttachmentRowMeta, inner_w: f32, queue: &mut Vec<Action>,
) {
    let el = ds.el();
    let (rect, _) = ui.allocate_exact_size(vec2(inner_w, ROW_H), Sense::hover());
    let row_hovered = ui
        .ctx()
        .input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p)));

    if row_hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), ds.cs.neutral.ui_bg_hover());
    }

    let cy = rect.center().y;
    let pad_x = 8.0;
    let thumb_sz = 32.0;
    let thumb_rect = Rect::from_min_size(
        pos2(rect.left() + pad_x, cy - thumb_sz * 0.5),
        vec2(thumb_sz, thumb_sz),
    );

    // Left thumbnail or layered accented FileIcon.
    if let Some(img) = &row.thumbnail {
        let tex = app.attachments_cache.texture_for(ui.ctx(), row.id, img);
        egui::Image::from_texture(&tex)
            .corner_radius(CornerRadius::same(6))
            .paint_at(ui, thumb_rect);
        ui.painter().rect_stroke(
            thumb_rect,
            CornerRadius::same(6),
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            egui::StrokeKind::Inside,
        );
    } else {
        ui.painter()
            .rect_filled(thumb_rect, CornerRadius::same(6), ds.cs.neutral.ui_bg());
        let icon = ds::file_icon_for(&row.name, false, false);
        paint_file_icon(
            ui,
            thumb_rect.center(),
            18.0,
            icon,
            FileIconVariant::LayeredSvg,
            el.file_icon_palette,
            &ds.cs,
        );
    }

    // Right side: hover actions + persistent quiet `Unused` status badge beside them (`L17`).
    let mut rx = rect.right() - pad_x;
    let mut action_clicked = false;

    if row_hovered {
        let btn_h = 24.0;
        let icon_w = 24.0;
        let btn_gap = 2.0;
        rx = rect.right() - 6.0;

        // Delete
        let del_slot = Rect::from_center_size(pos2(rx - icon_w * 0.5, cy), vec2(icon_w, btn_h));
        let del_resp = paint_row_icon_action(
            ui,
            ds,
            del_slot,
            ui.scope_id().with(("att_del", row.id)),
            phosphor::TRASH,
            true,
            "Delete",
        );
        if del_resp.clicked() {
            action_clicked = true;
            queue.push(A::DeleteAttachment { doc_id, attachment_id: row.id });
        }
        rx = del_slot.left() - btn_gap;

        // Copy link
        let copy_slot = Rect::from_center_size(pos2(rx - icon_w * 0.5, cy), vec2(icon_w, btn_h));
        let copy_resp = paint_row_icon_action(
            ui,
            ds,
            copy_slot,
            ui.scope_id().with(("att_copy", row.id)),
            phosphor::LINK,
            false,
            "Copy link",
        );
        if copy_resp.clicked() {
            action_clicked = true;
            queue.push(A::CopyLink(Place::new(Destination::File(row.id))));
        }
        rx = copy_slot.left() - btn_gap;

        // Open
        let open_slot = Rect::from_center_size(pos2(rx - icon_w * 0.5, cy), vec2(icon_w, btn_h));
        let open_resp = paint_row_icon_action(
            ui,
            ds,
            open_slot,
            ui.scope_id().with(("att_open", row.id)),
            phosphor::ARROW_SQUARE_OUT,
            false,
            "Open in tab",
        );
        if open_resp.clicked() {
            action_clicked = true;
            close_popover(ui.ctx());
            queue.push(A::OpenFileNewTab(row.id));
        }
        rx = open_slot.left() - btn_gap - 2.0;

        // Insert (for Markdown notes)
        if is_markdown {
            let (_, ins_m) = prepare_custom(
                ui.ctx(),
                "Insert",
                11.5,
                15.0,
                Weight::Strong,
                ds.cs.accent().text_low(),
                64.0,
                1,
                false,
                false,
            );
            let ins_pad_x = 8.0;
            let ins_w = ins_m.box_rect.width() + ins_pad_x * 2.0;
            let ins_slot = Rect::from_center_size(pos2(rx - ins_w * 0.5, cy), vec2(ins_w, btn_h));
            let ins_resp =
                ui.interact(ins_slot, ui.scope_id().with(("att_insert", row.id)), Sense::click());
            if ins_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let bg = if ins_resp.hovered() {
                ds.cs.accent().ui_bg_hover()
            } else {
                ds.cs.accent().ui_bg()
            };
            ui.painter()
                .rect_filled(ins_slot, CornerRadius::same(6), bg);
            let ink = if ins_resp.hovered() {
                ds.cs.accent().text_high()
            } else {
                ds.cs.accent().text_low()
            };
            let (ins_sh, ins_m) = prepare_custom(
                ui.ctx(),
                "Insert",
                11.5,
                15.0,
                Weight::Strong,
                ink,
                ins_w,
                1,
                false,
                false,
            );
            paint_on_baseline(
                ui.painter(),
                ins_sh,
                ins_m,
                ins_slot.left() + ins_pad_x,
                cy + ins_m.ascender_h * 0.5,
            );
            ds::show_tooltip(ui.ctx(), ds, &ins_resp, "Insert into note", None);
            if ins_resp.clicked() {
                action_clicked = true;
                queue.push(A::InsertAttachmentLink { doc_id, attachment_id: row.id });
            }
            rx = ins_slot.left() - 6.0;
        }
    }

    if !row.referenced {
        let (_, m) = prepare_custom(
            ui.ctx(),
            "Unused",
            11.0,
            14.0,
            Weight::Strong,
            ds.cs.warning().text_low(),
            64.0,
            1,
            false,
            false,
        );
        let badge_pad_x = 7.0;
        let badge_w = m.box_rect.width() + badge_pad_x * 2.0;
        let badge_h = 20.0;
        let badge_rect =
            Rect::from_center_size(pos2(rx - badge_w * 0.5, cy), vec2(badge_w, badge_h));
        ui.painter()
            .rect_filled(badge_rect, CornerRadius::same(6), ds.cs.warning().ui_bg());
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "Unused",
            11.0,
            14.0,
            Weight::Strong,
            ds.cs.warning().text_low(),
            badge_w,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            badge_rect.left() + badge_pad_x,
            cy + m.ascender_h * 0.5,
        );
        rx = badge_rect.left() - 8.0;
    }

    let text_right = rx;

    // Middle two-line metadata (filename + `<size> · <kind>`).
    let text_left = thumb_rect.right() + 10.0;
    let text_w = (text_right - text_left).max(40.0);

    let (name_sh, name_m) = prepare_custom(
        ui.ctx(),
        &row.name,
        13.0,
        16.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        text_w,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        name_sh,
        name_m,
        text_left,
        rect.top() + 8.0 + name_m.first_baseline_offset,
    );

    let sub = if row.size_bytes > 0 {
        format!("{} · {}", format_bytes(row.size_bytes), attachment_kind_label(&row.name))
    } else {
        attachment_kind_label(&row.name).to_string()
    };
    let (sub_sh, sub_m) = prepare_custom(
        ui.ctx(),
        &sub,
        11.5,
        15.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        text_w,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sub_sh,
        sub_m,
        text_left,
        rect.top() + 26.0 + sub_m.first_baseline_offset,
    );

    // Clicking the body of the row (left of hover actions) opens the attachment in a tab.
    let body_rect = Rect::from_min_max(rect.min, pos2(text_right.max(text_left), rect.bottom()));
    let body_resp = ui.interact(body_rect, ui.scope_id().with(("att_row_open", row.id)), Sense::click());
    if body_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if body_resp.clicked() && !action_clicked {
        close_popover(ui.ctx());
        queue.push(A::OpenFileNewTab(row.id));
    }
}

fn paint_row_icon_action(
    ui: &mut Ui, ds: &DesktopDs, slot: Rect, id: Id, icon: &'static str, danger: bool, tip: &str,
) -> egui::Response {
    let resp = ui.interact(slot, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let fill = if danger {
            ds.cs.danger().ui_bg_hover()
        } else {
            ds.cs.neutral.ui_bg_active()
        };
        ui.painter().rect_filled(slot, CornerRadius::same(6), fill);
    }
    let ink = if resp.hovered() && danger {
        ds.cs.danger().text_low()
    } else if resp.hovered() {
        ds.cs.neutral.text_high()
    } else {
        ds.cs.neutral.text_low()
    };
    ds::kit::elements::paint_icon_centered(
        ui.painter(),
        slot.center(),
        icon,
        14.0,
        ds.el().icon_style,
        ink,
    );
    ds::show_tooltip(ui.ctx(), ds, &resp, tip, None);
    resp
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
        }
    }

    #[test]
    fn attachment_folder_name_and_unique_dedup_and_markdown_links() {
        let doc_id = Uuid::parse_str("12345678-9abc-def0-1234-56789abcdef0").unwrap();
        assert_eq!(attachment_folder_name(doc_id), ".lb-attachments-12345678");

        let existing = vec!["photo.png".to_string(), "photo (2).png".to_string()];
        assert_eq!(unique_attachment_name("photo.png", &existing), "photo (3).png");
        assert_eq!(unique_attachment_name("spec.pdf", &existing), "spec.pdf");
        assert_eq!(unique_attachment_name("../sub/report.pdf", &[]), "_sub_report.pdf");

        let img_id = Uuid::new_v4();
        let pdf_id = Uuid::new_v4();
        let img = mk_file(img_id, Uuid::new_v4(), "hero.png", FileType::Document);
        let pdf = mk_file(pdf_id, Uuid::new_v4(), "q4-spec.pdf", FileType::Document);
        assert_eq!(attachment_markdown_link(&img), format!("![hero.png](lb://{img_id})"));
        assert_eq!(attachment_markdown_link(&pdf), format!("[q4-spec.pdf](lb://{pdf_id})"));
        // Inline links must never append file size.
        assert!(!attachment_markdown_link(&pdf).contains("KB"));
        assert!(!attachment_markdown_link(&pdf).contains("MB"));
    }

    #[test]
    fn unused_reference_detection_matches_uuid_filename_and_encoded_paths() {
        let img_id = Uuid::new_v4();
        let pdf_id = Uuid::new_v4();
        let unused_id = Uuid::new_v4();

        let md = format!(
            "# Roadmap\n\n![hero](lb://{img_id})\n\nSee [spec](.lb-attachments-12345678/q4%20spec.pdf).\n"
        );
        assert!(is_attachment_referenced(&md, img_id, "hero-banner.png"));
        assert!(is_attachment_referenced(&md, pdf_id, "q4 spec.pdf"));
        assert!(!is_attachment_referenced(&md, unused_id, "migration.rs"));
    }

    #[test]
    fn companion_lifecycle_helpers_cover_move_archive_and_delete() {
        let root = Uuid::new_v4();
        let eng = Uuid::new_v4();
        let design = Uuid::new_v4();
        let note = Uuid::new_v4();
        let att_dir = Uuid::new_v4();
        let att_file = Uuid::new_v4();

        let cache = FileCache::from_owned_and_shared(
            mk_file(root, root, "root", FileType::Folder),
            [
                mk_file(eng, root, "Engineering", FileType::Folder),
                mk_file(design, root, "Design", FileType::Folder),
                mk_file(note, eng, "Roadmap.md", FileType::Document),
                mk_file(att_dir, eng, &attachment_folder_name(note), FileType::Folder),
                mk_file(att_file, att_dir, "hero.png", FileType::Document),
            ],
            [],
        );
        let mut local_map = HashMap::new();
        local_map.insert(att_dir, note);

        // Attachment folder and child are hidden via desktop attachment lookup.
        assert!(crate::shell::ws_compat::is_attachment_hidden(&cache, &local_map, att_dir));
        assert!(crate::shell::ws_compat::is_attachment_hidden(&cache, &local_map, att_file));
        let empty_archived = BTreeSet::new();
        assert_eq!(
            user_attachment_files(&cache, &local_map, &empty_archived, note)
                .iter()
                .map(|f| f.id)
                .collect::<Vec<_>>(),
            vec![att_file]
        );
        // Archiving the companion folder (when note is archived) keeps its attachments visible,
        // while soft-archiving an individual attachment hides only that attachment.
        let mut archived_folder_only = BTreeSet::new();
        archived_folder_only.insert(att_dir);
        assert_eq!(
            user_attachment_files(&cache, &local_map, &archived_folder_only, note).len(),
            1
        );
        let mut archived_att = BTreeSet::new();
        archived_att.insert(att_file);
        assert!(user_attachment_files(&cache, &local_map, &archived_att, note).is_empty());

        // Moving `note` to `design` brings `att_dir` along.
        assert_eq!(companion_folders_for_move(&cache, &local_map, &[note], design), vec![att_dir]);
        // Moving to same parent `eng` is a no-op.
        assert!(companion_folders_for_move(&cache, &local_map, &[note], eng).is_empty());

        // Deleting/archiving parent folder `eng` finds descendant `note`'s companion folder too.
        assert_eq!(
            companion_folders_for_subtree(&cache, &local_map, &[eng]),
            vec![(att_dir, note)]
        );
        assert_eq!(
            companion_folders_for_subtree(&cache, &local_map, &[note]),
            vec![(att_dir, note)]
        );
    }

    #[test]
    fn os_drop_classification_disambiguates_canvas_vs_sidebar_and_folder() {
        let doc_id = Uuid::new_v4();
        let folder_id = Uuid::new_v4();
        let journal_id = Uuid::new_v4();
        let root_id = Uuid::new_v4();

        let sidebar = Rect::from_min_max(pos2(0.0, 0.0), pos2(240.0, 800.0));
        let journal_row = Rect::from_min_max(pos2(8.0, 286.0), pos2(232.0, 314.0));
        let canvas = Rect::from_min_max(pos2(240.0, 78.0), pos2(1200.0, 800.0));

        // Hovering over open document canvas -> Attach to <NoteName> (no subtitle).
        let (target, visual) = classify_os_drop_target(
            Some(pos2(600.0, 400.0)),
            Some(sidebar),
            None,
            Some((doc_id, "Q4 Roadmap".into(), canvas)),
            None,
            (folder_id, "Engineering".into()),
        )
        .expect("doc canvas drop target");
        assert_eq!(
            target,
            OsDropTarget::AttachToDoc { doc_id, doc_name: "Q4 Roadmap".into() }
        );
        assert_eq!(target.pill_label(), "Attach to Q4 Roadmap");
        assert!(!target.pill_label().contains('\n'));
        assert_eq!(visual.highlight_rect, canvas);
        assert!(!visual.is_row_highlight);
        assert!(!visual.pill_at_bottom);

        // Hovering over a specific folder row in the sidebar -> targets THAT folder row,
        // NOT the cursor's default folder (`M11`), with pill anchored near bottom of sidebar.
        let (target, visual) = classify_os_drop_target(
            Some(pos2(120.0, 300.0)),
            Some(sidebar),
            Some((journal_id, "Journal".into(), journal_row)),
            Some((doc_id, "Q4 Roadmap".into(), canvas)),
            None,
            (folder_id, "Engineering".into()),
        )
        .expect("sidebar hovered folder drop target");
        assert_eq!(
            target,
            OsDropTarget::ImportToFolder { folder_id: journal_id, folder_name: "Journal".into() }
        );
        assert_eq!(target.pill_label(), "Import to Journal");
        assert_eq!(visual.highlight_rect, journal_row);
        assert!(visual.is_row_highlight);
        assert_eq!(visual.pill_container, sidebar);
        assert!(visual.pill_at_bottom);

        // Hovering over empty sidebar space -> falls back to default folder with bottom pill.
        let (target, visual) = classify_os_drop_target(
            Some(pos2(120.0, 700.0)),
            Some(sidebar),
            None,
            Some((doc_id, "Q4 Roadmap".into(), canvas)),
            None,
            (folder_id, "Engineering".into()),
        )
        .expect("sidebar fallback drop target");
        assert_eq!(
            target,
            OsDropTarget::ImportToFolder { folder_id, folder_name: "Engineering".into() }
        );
        assert_eq!(visual.highlight_rect, sidebar);
        assert!(!visual.is_row_highlight);
        assert!(visual.pill_at_bottom);

        // Hovering over folder browse tab -> Import to <FolderName>.
        let (target, visual) = classify_os_drop_target(
            Some(pos2(600.0, 400.0)),
            Some(sidebar),
            None,
            None,
            Some((folder_id, "Engineering".into(), canvas)),
            (root_id, "Home".into()),
        )
        .expect("folder canvas drop target");
        assert_eq!(
            target,
            OsDropTarget::ImportToFolder { folder_id, folder_name: "Engineering".into() }
        );
        assert_eq!(target.pill_label(), "Import to Engineering");
        assert_eq!(visual.highlight_rect, canvas);

        // Hovering over a non-droppable view (e.g. Archive or tab strip) -> None (`L18`).
        let archive_drop = classify_os_drop_target(
            Some(pos2(600.0, 400.0)),
            Some(sidebar),
            None,
            None,
            None,
            (root_id, "Home".into()),
        );
        assert!(archive_drop.is_none());

        let tab_strip_drop = classify_os_drop_target(
            Some(pos2(600.0, 20.0)),
            Some(sidebar),
            None,
            Some((doc_id, "Q4 Roadmap".into(), canvas)),
            None,
            (root_id, "Home".into()),
        );
        assert!(tab_strip_drop.is_none());
    }

    #[test]
    fn attachment_insertion_separates_non_whitespace_preceding_text() {
        let link = "[old-diagram.svg](lb://123)";
        let img = "![hero.png](lb://456)";

        assert_eq!(
            format_attachment_insertion("See them.", 9, link),
            " [old-diagram.svg](lb://123)"
        );
        assert_eq!(
            format_attachment_insertion("See them. ", 10, link),
            "[old-diagram.svg](lb://123)"
        );
        assert_eq!(format_attachment_insertion("", 0, link), "[old-diagram.svg](lb://123)");
        assert_eq!(
            format_attachment_insertion("Paragraph ends.", 15, img),
            "\n![hero.png](lb://456)"
        );
        assert_eq!(
            format_attachment_insertion("Line one\n", 9, img),
            "![hero.png](lb://456)"
        );
    }

    #[test]
    fn soft_archive_attachment_undo_preserves_uuid_and_expiry_finalizes_delete() {
        let mut h = crate::shell::test_harness::HeadlessShell::new();
        let core = h.ready().workspace.core.clone();
        let note_id = h.vault.spec_id;
        let original_bytes = b"threat model notes payload\n".to_vec();
        let attached =
            attach_bytes_to_doc(&core, note_id, "threat-model-notes.txt", &original_bytes, None)
                .expect("attach file");
        let orig_id = attached.file.id;
        let folder_id = attached.folder.id;

        // Register companion folder and populate workspace cache (matching `poll_attach_workers`).
        h.app.settings.local_attachment_folders.insert(folder_id, note_id);
        {
            let mut files = h.ready().workspace.files.write().unwrap();
            files.insert_created_file(attached.folder.clone());
            files.insert_created_file(attached.file.clone());
        }
        h.ready_mut().files_epoch = h.ready().files_epoch.wrapping_add(1);

        // 1. Delete attachment -> soft-archived immediately, hidden from UI, UUID & bytes still intact!
        h.apply(A::DeleteAttachment { doc_id: note_id, attachment_id: orig_id });
        assert!(h.app.settings.local_archived.contains(&orig_id));
        {
            let files = h.ready().workspace.files.read().unwrap();
            assert!(
                user_attachment_files(
                    &files,
                    &h.app.settings.local_attachment_folders,
                    &h.app.settings.local_archived,
                    note_id,
                )
                .is_empty(),
                "soft-archived attachment must disappear immediately from attachment listings"
            );
        }
        assert_eq!(
            core.get_file_by_id(orig_id).expect("original UUID still live during undo window").id,
            orig_id
        );
        assert_eq!(core.read_document(orig_id).unwrap(), original_bytes);

        // 2. Undo -> restores EXACT original UUID (no new UUID created!) and bytes/history intact.
        h.apply(A::RestoreAttachments { doc_id: note_id, ids: vec![orig_id] });
        assert!(!h.app.settings.local_archived.contains(&orig_id));
        {
            let files = h.ready().workspace.files.read().unwrap();
            let list = user_attachment_files(
                &files,
                &h.app.settings.local_attachment_folders,
                &h.app.settings.local_archived,
                note_id,
            );
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].id, orig_id, "Undo must preserve exact original Uuid");
        }
        assert_eq!(core.read_document(orig_id).unwrap(), original_bytes);

        // 3. A stale FinalizeDeletedAttachments after Undo must be a safe no-op!
        h.apply(A::FinalizeDeletedAttachments { doc_id: note_id, ids: vec![orig_id] });
        assert!(
            core.get_file_by_id(orig_id).is_ok(),
            "stale finalize after Undo must not delete restored attachment"
        );

        // 4. Delete again and let Undo expire -> FinalizeDeletedAttachments permanently deletes it.
        h.apply(A::DeleteAttachment { doc_id: note_id, attachment_id: orig_id });
        assert!(h.app.settings.local_archived.contains(&orig_id));
        h.apply(A::FinalizeDeletedAttachments { doc_id: note_id, ids: vec![orig_id] });
        assert!(!h.app.settings.local_archived.contains(&orig_id));
        assert!(
            core.get_file_by_id(orig_id).is_err(),
            "finalizing expired attachment delete must remove it from core"
        );
    }

    #[test]
    fn sidebar_os_drop_pill_clears_footer_sync_label() {
        let sb_rect = Rect::from_min_max(pos2(0.0, 40.0), pos2(252.0, 860.0));
        let pill_h = 40.0;
        let center = os_drop_pill_center(sb_rect, pill_h, true);
        let pill_rect = Rect::from_center_size(center, vec2(180.0, pill_h));
        let standard_footer_top = sb_rect.bottom() - (ButtonSize::Compact.height() + 13.0);
        assert!(
            pill_rect.bottom() <= standard_footer_top - 12.0 + 0.01,
            "sidebar drop pill bottom ({:.1}) must sit cleanly above footer top ({:.1})",
            pill_rect.bottom(),
            standard_footer_top
        );
    }

    #[test]
    fn thread_object_bar_always_shows_attachments_pill_while_markdown_hides_at_zero() {
        // Markdown: zero chrome when 0 and closed; count pill when > 0; PopoverOnly when opened via ⌘K.
        assert_eq!(resolve_object_bar_pill_mode(false, 0, 0, false), AttachmentPillMode::Hidden);
        assert_eq!(resolve_object_bar_pill_mode(false, 0, 0, true), AttachmentPillMode::PopoverOnly);
        assert_eq!(resolve_object_bar_pill_mode(false, 3, 0, false), AttachmentPillMode::Count(3));

        // Thread: ALWAYS visible in the Object Bar!
        assert_eq!(resolve_object_bar_pill_mode(true, 0, 0, false), AttachmentPillMode::IconOnly);
        assert_eq!(resolve_object_bar_pill_mode(true, 0, 2, false), AttachmentPillMode::Count(2));
        assert_eq!(resolve_object_bar_pill_mode(true, 4, 2, false), AttachmentPillMode::Count(4));
    }

    #[test]
    fn thread_attachments_popover_partitions_attached_and_referenced_sections_cleanly() {
        let a1 = Uuid::new_v4();
        let a2 = Uuid::new_v4();
        let archived_id = Uuid::new_v4();
        let turn = Uuid::new_v4();

        let mk_cand = |path: &str,
                       is_embed: bool,
                       is_git_tracked: bool,
                       already_imported: bool,
                       updated: bool,
                       conflict: bool,
                       size_bytes: Option<u64>| lb_thread::ArtifactCandidate {
            local_path: PathBuf::from(path),
            rel_path: Some(path.trim_start_matches("/tmp/").to_string()),
            turn,
            is_embed,
            size_bytes,
            is_git_tracked,
            already_imported,
            updated_since_import: updated,
            existing_file_id: already_imported.then_some(a2),
            recorded_sha256: already_imported.then_some("deadbeef".into()),
            vault_conflict: conflict,
        };

        let folder_files = vec![
            (a1, "diagram.png".to_string(), 4096),
            (archived_id, "deleted.png".to_string(), 1024),
        ];
        // `a1` appears in both folder and Body::Artifact -> must deduplicate cleanly.
        let artifact_vault_files = vec![
            (a1, "diagram.png".to_string(), 4096),
            (a2, "report.pdf".to_string(), 8192),
        ];
        let mut local_archived = BTreeSet::new();
        local_archived.insert(archived_id);

        let candidates = vec![
            // Up-to-date imported file -> belongs ONLY in Section 1, omitted from Section 2.
            mk_cand("/tmp/diagram.png", true, false, true, false, false, Some(4096)),
            // New inline embed -> Section 2 with Embed badge.
            mk_cand("/tmp/chart.png", true, false, false, false, false, Some(2048)),
            // Updated on disk since import -> Section 2 with Updated badge.
            mk_cand("/tmp/report.pdf", false, false, true, true, false, Some(9000)),
            // Vault conflict -> Section 2 with Conflict (creates copy) badge.
            mk_cand("/tmp/notes.md", false, false, true, true, true, Some(512)),
            // Git-tracked source file -> Section 2 with Tracked badge (unchecked by default).
            mk_cand("/tmp/src/parser.rs", false, true, false, false, false, Some(2048)),
            // Missing on disk -> Section 2 with Missing badge (not selectable).
            mk_cand("/tmp/tmp/old_trace.json", false, false, false, false, false, None),
        ];

        let (attached, referenced) = partition_thread_sections(
            folder_files,
            artifact_vault_files,
            &local_archived,
            candidates,
        );

        assert_eq!(attached.len(), 2);
        assert_eq!(attached[0].0, a1);
        assert_eq!(attached[1].0, a2);
        assert!(!attached.iter().any(|(id, _, _)| *id == archived_id));

        assert_eq!(referenced.len(), 5);
        assert_eq!(thread_candidate_badges(&referenced[0]), vec![ThreadRefBadge::Embed]);
        assert_eq!(thread_candidate_badges(&referenced[1]), vec![ThreadRefBadge::Updated]);
        assert_eq!(thread_candidate_badges(&referenced[2]), vec![ThreadRefBadge::Conflict]);
        assert_eq!(thread_candidate_badges(&referenced[3]), vec![ThreadRefBadge::Tracked]);
        assert_eq!(thread_candidate_badges(&referenced[4]), vec![ThreadRefBadge::Missing]);
        assert_eq!(ThreadRefBadge::Conflict.label(), "Conflict (creates copy)");
        assert_eq!(ThreadRefBadge::Tracked.label(), "Tracked");
        assert!(referenced[..4].iter().all(is_thread_candidate_selectable));
        assert!(!is_thread_candidate_selectable(&referenced[4]));
    }
}
