//! Interactive file tree, sidebar shell, and tree-like widgets (shown on the
//! File Tree and Sidebar pages).
//!
//! Built strictly on top of [`super::file_row`] (`FileRow`, `FileChip`,
//! `FileCard`), [`super::button`], [`super::elements`], [`super::color`],
//! [`super::text`], and [`super::space`].
//!
//! Exposes five real Lockbook tree/hierarchy components:
//! - [`show_file_tree_shell`]: Full mini Lockbook split-pane window with
//!   dedicated titlebar sidebar toggle, in-sidebar nav (`Segmented` vs
//!   `Unified`), deep scrollable tree with live sticky ancestor headers,
//!   indent guides, Shift/Cmd multi-select (with flush contiguous corners),
//!   inline rename, right-click context menu, spring-loaded drag & drop,
//!   and Folder Home card grid / Editor workspace pane.
//! - [`show_folder_picker`]: Move/create folder-only destination picker with
//!   live filter and disabled forbidden targets.
//! - [`show_quick_open`]: Filterable Quick Open / Link Completion palette.
//! - [`show_document_outline`]: Collapsible heading hierarchy + Backlinks tree.
//! - [`show_shared_tree`]: Pending share banner + owner-grouped Shared tree.

use std::collections::{BTreeSet, HashSet};

use egui::{
    Area, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Modifiers, Order, PointerButton, Pos2,
    Rect, Sense, Shadow, Stroke, StrokeKind, Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::button::{Button, ButtonSize, ButtonStyle, Emphasis, SurfaceGround, activated};
use super::chrome::{SelectionChrome, indent_guide_hover_alpha, paint_indent_guides, rect_hovered};
use super::color::ColorSystem;
use super::elements::{DesignElements, paint_icon_centered};
use super::file_icons::FileIcon;
use super::file_row::{
    FileCard, FileChip, FileRow, FileRowState, FileStyle, RowGap, SidebarNav, paint_vault_icon,
    split_display_name,
};
use super::input::{InputSize, InputStyle, TextInput};
use super::scroll::{Extent, ScrollView};
use super::sidebar::SidebarGround;
use super::space::{Space, vgap};
use super::sticky::{RowGeom, StickyFlatRow, StickyViewportOpts, paint_sticky_viewport};
use super::surface::{hairline, surface_box};
use super::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom};

// ---------------------------------------------------------------------------
// Core Tree Data Model (shared by FileTreeShell, FolderPicker, QuickOpen)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TreeNode {
    pub id: u32,
    pub parent: Option<u32>,
    pub icon: FileIcon,
    pub name: String,
    pub shared: bool,
    pub pinned: bool,
    pub expanded: bool,
    pub updated: &'static str,
    pub body: String,
}

impl TreeNode {
    pub fn is_folder(&self) -> bool {
        self.icon == FileIcon::Folder
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleRow {
    pub id: u32,
    pub depth: usize,
    pub ancestors: Vec<u32>,
    pub is_folder: bool,
    pub expanded: bool,
}

#[derive(Clone, Debug)]
pub struct TreeModel {
    pub nodes: Vec<TreeNode>,
    pub next_id: u32,
}

impl Default for TreeModel {
    fn default() -> Self {
        Self::default_vault()
    }
}

impl TreeModel {
    pub fn default_vault() -> Self {
        let nodes = vec![
            TreeNode {
                id: 1,
                parent: None,
                icon: FileIcon::Folder,
                name: "Architecture".into(),
                shared: false,
                pinned: true,
                expanded: true,
                updated: "14m",
                body: "Core layout, tree interactions, Folder Home, and unified Settings RFCs.".into(),
            },
            TreeNode {
                id: 10,
                parent: Some(1),
                icon: FileIcon::Note,
                name: "Roadmap.md".into(),
                shared: false,
                pinned: true,
                expanded: false,
                updated: "14m",
                body: "File rows and tokens first, then full file tree with indent guides, sticky ancestor headers, inline rename, and a dedicated titlebar sidebar toggle.".into(),
            },
            TreeNode {
                id: 11,
                parent: Some(1),
                icon: FileIcon::Drawing,
                name: "Split Pane.draw".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "2h",
                body: "276pt Chrome sidebar beside a Canvas workspace. Click outside the sidebar to blur; Shift-click to select ranges without changing the open editor note.".into(),
            },
            TreeNode {
                id: 2,
                parent: Some(1),
                icon: FileIcon::Folder,
                name: "Design".into(),
                shared: false,
                pinned: false,
                expanded: true,
                updated: "Yesterday",
                body: "Color scales, type ramp, iconography, and motion curves.".into(),
            },
            TreeNode {
                id: 15,
                parent: Some(2),
                icon: FileIcon::Note,
                name: "Color Scales.md".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "Yesterday",
                body: "12-step OKLCH perceptual ramp with guaranteed APCA contrast across Dark and Light.".into(),
            },
            TreeNode {
                id: 16,
                parent: Some(2),
                icon: FileIcon::Image,
                name: "Icon Sheet.png".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "2d",
                body: "Phosphor 2.1 chrome glyphs paired with layered vault file icons.".into(),
            },
            TreeNode {
                id: 17,
                parent: Some(2),
                icon: FileIcon::Note,
                name: "Motion Curves.md".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "3d",
                body: "Closed-form asymmetric attack/settle easing that reverses cleanly mid-flight.".into(),
            },
            TreeNode {
                id: 3,
                parent: Some(2),
                icon: FileIcon::Folder,
                name: "Specs".into(),
                shared: true,
                pinned: false,
                expanded: true,
                updated: "3h",
                body: "Deep nested specifications — scroll the tree to watch Architecture › Design › Specs pin as sticky headers.".into(),
            },
            TreeNode {
                id: 12,
                parent: Some(3),
                icon: FileIcon::Pdf,
                name: "Sync Protocol.pdf".into(),
                shared: true,
                pinned: false,
                expanded: false,
                updated: "3h",
                body: "End-to-end encrypted key hierarchy, delta sync, and conflict resolution.".into(),
            },
            TreeNode {
                id: 13,
                parent: Some(3),
                icon: FileIcon::Code,
                name: "Tree Metrics.rs".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "5h",
                body: "Deterministic row height, chevron hit-testing, and sticky header clamping.".into(),
            },
            TreeNode {
                id: 14,
                parent: Some(3),
                icon: FileIcon::Note,
                name: "Focus Model.md".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "Yesterday",
                body: "Separating active open document from sidebar multi-selection and right-click context target.".into(),
            },
            TreeNode {
                id: 6,
                parent: None,
                icon: FileIcon::Folder,
                name: "Archive".into(),
                shared: false,
                pinned: false,
                expanded: true,
                updated: "1w",
                body: "Completed milestones and quarterly retrospectives. Drop files here to archive them.".into(),
            },
            TreeNode {
                id: 22,
                parent: Some(6),
                icon: FileIcon::Note,
                name: "Q1 Retro.md".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "1w",
                body: "What shipped cleanly and what we simplified before building the new component system.".into(),
            },
            TreeNode {
                id: 5,
                parent: None,
                icon: FileIcon::Folder,
                name: "Personal".into(),
                shared: false,
                pinned: false,
                expanded: true,
                updated: "1d",
                body: "Daily notes, reading list, and travel checklists.".into(),
            },
            TreeNode {
                id: 20,
                parent: Some(5),
                icon: FileIcon::Note,
                name: "Weekly Log.md".into(),
                shared: false,
                pinned: true,
                expanded: false,
                updated: "1d",
                body: "Weekly reflection and small wins across desktop craft and typography.".into(),
            },
            TreeNode {
                id: 21,
                parent: Some(5),
                icon: FileIcon::Note,
                name: "Reading List.md".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "4d",
                body: "Books and essays on typography, spatial interfaces, and local-first software.".into(),
            },
            TreeNode {
                id: 7,
                parent: None,
                icon: FileIcon::Folder,
                name: "Templates".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "2w",
                body: "Reusable RFC and diagram templates. Hover while dragging to spring-open.".into(),
            },
            TreeNode {
                id: 23,
                parent: Some(7),
                icon: FileIcon::Note,
                name: "RFC Template.md".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "2w",
                body: "Goals, constraints, alternatives considered, and concrete implementation map.".into(),
            },
            TreeNode {
                id: 24,
                parent: Some(7),
                icon: FileIcon::Drawing,
                name: "Diagram Frame.draw".into(),
                shared: false,
                pinned: false,
                expanded: false,
                updated: "2w",
                body: "16:10 canvas frame for crisp system diagrams.".into(),
            },
        ];
        Self { nodes, next_id: 200 }
    }

    pub fn node(&self, id: u32) -> Option<&TreeNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: u32) -> Option<&mut TreeNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn ancestors_of(&self, mut id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut guard = 0;
        while let Some(parent) = self.node(id).and_then(|n| n.parent) {
            out.push(parent);
            id = parent;
            guard += 1;
            if guard > 32 {
                break;
            }
        }
        out.reverse();
        out
    }

    pub fn is_descendant(&self, candidate: u32, ancestor: u32) -> bool {
        candidate == ancestor || self.ancestors_of(candidate).contains(&ancestor)
    }

    pub fn breadcrumb(&self, id: u32) -> String {
        let anc = self.ancestors_of(id);
        if anc.is_empty() {
            "Vault".into()
        } else {
            anc.iter()
                .filter_map(|&aid| self.node(aid).map(|n| n.name.as_str()))
                .collect::<Vec<_>>()
                .join(" › ")
        }
    }

    pub fn children_of(&self, parent: Option<u32>, folders_only: bool) -> Vec<u32> {
        let mut folders: Vec<(u32, &str)> = Vec::new();
        let mut files: Vec<(u32, &str)> = Vec::new();
        for n in &self.nodes {
            if n.parent != parent {
                continue;
            }
            if n.is_folder() {
                folders.push((n.id, &n.name));
            } else if !folders_only {
                files.push((n.id, &n.name));
            }
        }
        folders.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        files.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        folders.into_iter().chain(files).map(|(id, _)| id).collect()
    }

    pub fn visible_rows(&self, folders_only: bool) -> Vec<VisibleRow> {
        let mut out = Vec::new();
        let mut stack_anc = Vec::new();
        self.collect_visible(None, 0, folders_only, &mut stack_anc, &mut out);
        out
    }

    fn collect_visible(
        &self, parent: Option<u32>, depth: usize, folders_only: bool, anc: &mut Vec<u32>,
        out: &mut Vec<VisibleRow>,
    ) {
        for id in self.children_of(parent, folders_only) {
            let Some(n) = self.node(id) else { continue };
            let is_folder = n.is_folder();
            let expanded = n.expanded;
            out.push(VisibleRow { id, depth, ancestors: anc.clone(), is_folder, expanded });
            if is_folder && expanded {
                anc.push(id);
                self.collect_visible(Some(id), depth + 1, folders_only, anc, out);
                anc.pop();
            }
        }
    }

    pub fn can_move_to(&self, ids: &[u32], target_folder: Option<u32>) -> bool {
        if ids.is_empty() {
            return false;
        }
        let mut any_change = false;
        for &id in ids {
            let Some(n) = self.node(id) else { continue };
            if let Some(tf) = target_folder {
                if self.is_descendant(tf, id) {
                    return false;
                }
            }
            if n.parent != target_folder {
                any_change = true;
            }
        }
        any_change
    }

    pub fn move_items(&mut self, ids: &[u32], target_folder: Option<u32>) -> usize {
        if !self.can_move_to(ids, target_folder) {
            return 0;
        }
        let mut moved = 0;
        for &id in ids {
            if let Some(n) = self.node_mut(id) {
                if n.parent != target_folder {
                    n.parent = target_folder;
                    moved += 1;
                }
            }
        }
        if let Some(tf) = target_folder {
            if let Some(f) = self.node_mut(tf) {
                f.expanded = true;
            }
        }
        moved
    }

    pub fn add_item(&mut self, parent: Option<u32>, folder: bool) -> u32 {
        let base = if folder { "New Folder" } else { "Untitled" };
        let count = self
            .nodes
            .iter()
            .filter(|n| n.parent == parent && n.name.starts_with(base))
            .count();
        let name = if folder {
            if count == 0 { base.to_string() } else { format!("{base} {}", count + 1) }
        } else if count == 0 {
            format!("{base}.md")
        } else {
            format!("{base} {}.md", count + 1)
        };
        let id = self.next_id;
        self.next_id += 1;
        if let Some(pid) = parent {
            if let Some(f) = self.node_mut(pid) {
                f.expanded = true;
            }
        }
        let body = if folder {
            "Empty folder — click + or drag files here to organize.".into()
        } else {
            "Fresh note created inline. Press F2 or right-click to rename, or drag into any folder."
                .into()
        };
        self.nodes.push(TreeNode {
            id,
            parent,
            icon: if folder { FileIcon::Folder } else { FileIcon::Note },
            name,
            shared: false,
            pinned: false,
            expanded: folder,
            updated: "Just now",
            body,
        });
        id
    }

    pub fn delete_items(&mut self, ids: &BTreeSet<u32>) {
        let to_remove: HashSet<u32> = self
            .nodes
            .iter()
            .filter(|n| ids.iter().any(|&root| self.is_descendant(n.id, root)))
            .map(|n| n.id)
            .collect();
        self.nodes.retain(|n| !to_remove.contains(&n.id));
    }
}

/// Compute a Shift-click range across `visible` between `anchor` and `target`.
pub fn shift_range(visible: &[VisibleRow], anchor: u32, target: u32) -> BTreeSet<u32> {
    let a = visible.iter().position(|r| r.id == anchor);
    let b = visible.iter().position(|r| r.id == target);
    let mut set = BTreeSet::new();
    if let (Some(i), Some(j)) = (a, b) {
        let (lo, hi) = if i <= j { (i, j) } else { (j, i) };
        for r in &visible[lo..=hi] {
            set.insert(r.id);
        }
    } else {
        set.insert(target);
    }
    set
}

// ---------------------------------------------------------------------------
// Component 1: Interactive File Tree & Sidebar Shell (Section 03)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarTab {
    Files,
    Recents,
    Shared,
}

#[derive(Clone, Debug)]
struct CtxMenu {
    target_id: u32,
    pos: Pos2,
}

#[derive(Clone, Debug)]
struct RenameState {
    id: u32,
    draft: String,
    request_focus: bool,
}

#[derive(Clone, Debug)]
pub struct FileTreeShellState {
    pub model: TreeModel,
    pub dirty: bool,
    pub sidebar_open: bool,
    tab: SidebarTab,
    pinned_open: bool,
    vault_open: bool,
    shared_open: bool,
    /// Currently open item in the workspace pane (separate from multi-selection!).
    pub open_id: u32,
    history: Vec<u32>,
    history_idx: usize,
    /// Sidebar selection set (`Shift` / `Cmd` multi-select).
    pub selected_ids: BTreeSet<u32>,
    pub anchor_id: u32,
    pub sidebar_focused: bool,
    sidebar_keyboard_armed: bool,
    ctx_menu: Option<CtxMenu>,
    rename: Option<RenameState>,
    dragging_ids: Vec<u32>,
    spring_folder: Option<(u32, f64)>,
    last_sidebar_rect: Option<Rect>,
    last_tree_rect: Option<Rect>,
    last_menu_rect: Option<Rect>,
    last_row_rects: Vec<(u32, Rect)>,
    pub status_note: String,
}

impl Default for FileTreeShellState {
    fn default() -> Self {
        let mut selected = BTreeSet::new();
        selected.insert(14);
        Self {
            model: TreeModel::default_vault(),
            dirty: false,
            sidebar_open: true,
            tab: SidebarTab::Files,
            pinned_open: true,
            vault_open: true,
            shared_open: true,
            open_id: 14,
            history: vec![14],
            history_idx: 0,
            selected_ids: selected,
            anchor_id: 14,
            sidebar_focused: true,
            sidebar_keyboard_armed: false,
            ctx_menu: None,
            rename: None,
            dragging_ids: Vec::new(),
            spring_folder: None,
            last_sidebar_rect: None,
            last_tree_rect: None,
            last_menu_rect: None,
            last_row_rects: Vec::new(),
            status_note: "Shift/⌘-click · scroll for sticky headers · F2 rename".into(),
        }
    }
}

impl FileTreeShellState {
    fn reset(&mut self) {
        *self = Self::default();
        self.status_note = "Vault reset to default hierarchy".into();
    }

    fn open_item(&mut self, id: u32) {
        if self.open_id != id {
            self.history.truncate(self.history_idx + 1);
            self.history.push(id);
            self.history_idx = self.history.len() - 1;
            self.open_id = id;
        }
    }

    fn start_rename(&mut self, id: u32) {
        if let Some(n) = self.model.node(id) {
            self.rename = Some(RenameState { id, draft: n.name.clone(), request_focus: true });
            self.ctx_menu = None;
            self.status_note = format!("Renaming {} — Enter to save, Esc to cancel", n.name);
        }
    }

    fn commit_rename(&mut self) {
        if let Some(r) = self.rename.take() {
            let trimmed = r.draft.trim();
            if !trimmed.is_empty() {
                if let Some(n) = self.model.node_mut(r.id) {
                    if n.name != trimmed {
                        n.name = trimmed.to_string();
                        self.dirty = true;
                        self.status_note = format!("Renamed to {trimmed}");
                    }
                }
            }
        }
    }
}

pub fn show_file_tree_shell(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    input_style: InputStyle, sidebar_ground: SidebarGround, col_w: f32,
) {
    let state_id = Id::unique("design_lab_file_tree_shell_state");
    let mut st = ui.ctx().data(|d| {
        d.get_temp::<FileTreeShellState>(state_id)
            .unwrap_or_default()
    });

    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let chrome_fill = sidebar_ground.sidebar_fill(cs);
    let card_fill = surface.card_fill(cs);
    let now = ui.ctx().input(|i| i.time);

    // ---------------------------------------------------------------
    // 1. Pre-pass input handling (same-frame blur, Esc, drag drop, keys)
    // ---------------------------------------------------------------
    let has_esc_target =
        st.rename.is_some() || st.ctx_menu.is_some() || !st.dragging_ids.is_empty();
    if has_esc_target
        && ui
            .ctx()
            .input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        if st.rename.take().is_some() {
            st.status_note = "Rename cancelled".into();
        }
        if st.ctx_menu.take().is_some() {
            st.status_note = "Context menu dismissed".into();
        }
        if !st.dragging_ids.is_empty() {
            st.dragging_ids.clear();
            st.spring_folder = None;
            st.status_note = "Drag cancelled".into();
        }
    }

    let any_pressed = ui.ctx().input(|i| i.pointer.any_pressed());
    let press_pos = ui.ctx().input(|i| i.pointer.interact_pos());
    if any_pressed {
        if let Some(pos) = press_pos {
            let in_menu = st.last_menu_rect.is_some_and(|r| r.contains(pos));
            let in_sidebar = st.last_sidebar_rect.is_some_and(|r| r.contains(pos));
            if !in_menu && st.ctx_menu.is_some() {
                st.ctx_menu = None;
            }
            if !in_sidebar && !in_menu && st.sidebar_focused {
                st.sidebar_focused = false;
                st.sidebar_keyboard_armed = false;
                st.commit_rename();
                st.status_note = "Sidebar blurred — selected rows are Unfocused".into();
            }
        }
    }

    // Resolve live drag destination (folder or Vault Root) + spring-loaded expand + drop commit
    let pointer_pos = ui.ctx().pointer_latest_pos();
    let primary_down = ui.ctx().input(|i| i.pointer.primary_down());
    let mut drag_hover_target: Option<Option<u32>> = None; // Some(Some(fid)) = folder, Some(None) = root
    if !st.dragging_ids.is_empty() {
        if let Some(ptr) = pointer_pos {
            if let Some((hit_id, _)) = st.last_row_rects.iter().find(|(_, r)| r.contains(ptr)) {
                if let Some(hit) = st.model.node(*hit_id) {
                    let target_folder = if hit.is_folder() { Some(hit.id) } else { hit.parent };
                    drag_hover_target = Some(target_folder);

                    // Spring-load collapsed folders after hovering 0.45s
                    if let Some(fid) = target_folder {
                        let is_collapsed = st
                            .model
                            .node(fid)
                            .is_some_and(|f| f.is_folder() && !f.expanded);
                        if is_collapsed && st.model.can_move_to(&st.dragging_ids, Some(fid)) {
                            match st.spring_folder {
                                Some((prev, since)) if prev == fid => {
                                    if now - since >= 0.45 {
                                        if let Some(f) = st.model.node_mut(fid) {
                                            f.expanded = true;
                                        }
                                        st.spring_folder = None;
                                    } else {
                                        ui.ctx().request_repaint();
                                    }
                                }
                                _ => {
                                    st.spring_folder = Some((fid, now));
                                    ui.ctx().request_repaint();
                                }
                            }
                        } else {
                            st.spring_folder = None;
                        }
                    }
                }
            } else if st.last_tree_rect.is_some_and(|tr| tr.contains(ptr)) {
                drag_hover_target = Some(None); // Drop onto empty tree area → Vault Root
                st.spring_folder = None;
            } else {
                st.spring_folder = None;
            }
        }

        if !primary_down {
            if let Some(target_folder) = drag_hover_target {
                let ids = st.dragging_ids.clone();
                let count = st.model.move_items(&ids, target_folder);
                if count > 0 {
                    let dest = target_folder
                        .and_then(|fid| st.model.node(fid).map(|n| n.name.clone()))
                        .unwrap_or_else(|| "Vault root".into());
                    st.dirty = true;
                    st.sidebar_focused = true;
                    st.status_note = if count == 1 {
                        let nm = st
                            .model
                            .node(ids[0])
                            .map(|n| n.name.clone())
                            .unwrap_or_default();
                        format!("Moved {nm} → {dest}")
                    } else {
                        format!("Moved {count} items → {dest}")
                    };
                }
            }
            st.dragging_ids.clear();
            st.spring_folder = None;
            drag_hover_target = None;
        }
    }

    // Keyboard navigation when sidebar owns focus (and user clicked into it)
    let visible = st.model.visible_rows(false);
    if st.sidebar_open
        && st.sidebar_focused
        && st.sidebar_keyboard_armed
        && st.ctx_menu.is_none()
        && st.rename.is_none()
        && st.dragging_ids.is_empty()
    {
        let cur_id = st.anchor_id;
        let cur_idx = visible.iter().position(|r| r.id == cur_id);
        let shift = ui.ctx().input(|i| i.modifiers.shift);
        let down = ui.ctx().input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::ArrowDown)
                || i.consume_key(Modifiers::SHIFT, Key::ArrowDown)
        });
        let up = ui.ctx().input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::ArrowUp)
                || i.consume_key(Modifiers::SHIFT, Key::ArrowUp)
        });
        let right = ui
            .ctx()
            .input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight));
        let left = ui
            .ctx()
            .input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
        let enter = ui
            .ctx()
            .input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let f2 = ui
            .ctx()
            .input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2));

        if down {
            if let Some(i) = cur_idx.filter(|&i| i + 1 < visible.len()) {
                let next_id = visible[i + 1].id;
                if shift {
                    st.selected_ids.insert(next_id);
                    st.anchor_id = next_id;
                } else {
                    st.selected_ids.clear();
                    st.selected_ids.insert(next_id);
                    st.anchor_id = next_id;
                    st.open_item(next_id);
                }
            }
        } else if up {
            if let Some(i) = cur_idx.filter(|&i| i > 0) {
                let prev_id = visible[i - 1].id;
                if shift {
                    st.selected_ids.insert(prev_id);
                    st.anchor_id = prev_id;
                } else {
                    st.selected_ids.clear();
                    st.selected_ids.insert(prev_id);
                    st.anchor_id = prev_id;
                    st.open_item(prev_id);
                }
            }
        } else if right {
            if let Some(n) = st.model.node(cur_id).cloned() {
                if n.is_folder() && !n.expanded {
                    if let Some(f) = st.model.node_mut(n.id) {
                        f.expanded = true;
                    }
                } else if n.is_folder() {
                    if let Some(first) = st.model.children_of(Some(n.id), false).first().copied() {
                        st.selected_ids.clear();
                        st.selected_ids.insert(first);
                        st.anchor_id = first;
                        st.open_item(first);
                    }
                }
            }
        } else if left {
            if let Some(n) = st.model.node(cur_id).cloned() {
                if n.is_folder() && n.expanded {
                    if let Some(f) = st.model.node_mut(n.id) {
                        f.expanded = false;
                    }
                } else if let Some(pid) = n.parent {
                    st.selected_ids.clear();
                    st.selected_ids.insert(pid);
                    st.anchor_id = pid;
                    st.open_item(pid);
                }
            }
        } else if enter {
            st.sidebar_focused = false;
            st.sidebar_keyboard_armed = false;
            st.status_note = "Opened in editor — sidebar rows unfocused".into();
        } else if f2 {
            st.start_rename(cur_id);
        }
    }

    // ---------------------------------------------------------------
    // 2. Render Full Mini Lockbook Window (Titlebar + Collapsible Sidebar + Workspace)
    // ---------------------------------------------------------------
    let titlebar_h = 38.0_f32;
    let body_h = 388.0_f32;
    let sidebar_w = if st.sidebar_open { 276.0_f32 } else { 0.0 };
    let workspace_w = (col_w - sidebar_w).max(260.0);

    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let mut tb_idx = None;
    let mut sb_idx = None;
    let mut div_idx = None;

    let mut new_row_rects: Vec<(u32, Rect)> = Vec::new();
    let mut new_tree_rect: Option<Rect> = None;
    let mut deferred_add: Option<(Option<u32>, bool)> = None;
    let mut deferred_reset = false;
    let mut open_from_folder_home: Option<u32> = None;

    let is_dragging = !st.dragging_ids.is_empty();
    let menu_open = st.ctx_menu.is_some();

    let outer = Frame::new()
        .fill(card_fill)
        .stroke(surface.stroke(cs.neutral.border_subtle()))
        .corner_radius(surf_r)
        .show(ui, |ui| {
            tb_idx = Some(ui.painter().add(egui::Shape::Noop));
            sb_idx = Some(ui.painter().add(egui::Shape::Noop));
            div_idx = Some(ui.painter().add(egui::Shape::Noop));
            ui.set_width(col_w);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            // ---- Top Titlebar (Dedicated Sidebar Toggle + Nav + Active Tab) ----
            ui.allocate_ui_with_layout(
                vec2(col_w, titlebar_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(col_w, titlebar_h));
                    ui.set_max_size(vec2(col_w, titlebar_h));
                    ui.add_space(12.0);
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);

                    // Subtle macOS window dots (muted so they don't compete with accents)
                    let dot_col = cs.neutral.border();
                    let (dots_r, _) = ui.allocate_exact_size(vec2(44.0, 14.0), Sense::hover());
                    for i in 0..3 {
                        ui.painter().circle_filled(
                            pos2(dots_r.left() + 6.0 + i as f32 * 16.0, dots_r.center().y),
                            4.5,
                            dot_col,
                        );
                    }
                    ui.add_space(6.0);

                    // Dedicated Sidebar Toggle (solves the Zed click-active-tab confusion!)
                    let tog = Button::icon_only(cs, Emphasis::Ghost, phosphor::SIDEBAR_SIMPLE)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .selected(st.sidebar_open)
                        .id(Id::unique("ft_sidebar_toggle"))
                        .show(ui);
                    if activated(&tog) {
                        st.sidebar_open = !st.sidebar_open;
                        st.ctx_menu = None;
                        st.status_note = if st.sidebar_open {
                            "Sidebar opened via dedicated toggle".into()
                        } else {
                            "Sidebar collapsed — click toggle icon to restore".into()
                        };
                    }

                    // Back / Forward history controls
                    let can_back = st.history_idx > 0;
                    let can_fwd = st.history_idx + 1 < st.history.len();
                    let b_back = Button::icon_only(cs, Emphasis::Ghost, phosphor::ARROW_LEFT)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .disabled(!can_back)
                        .id(Id::unique("ft_nav_back"))
                        .show(ui);
                    if can_back && activated(&b_back) {
                        st.history_idx -= 1;
                        st.open_id = st.history[st.history_idx];
                    }
                    let b_fwd = Button::icon_only(cs, Emphasis::Ghost, phosphor::ARROW_RIGHT)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .disabled(!can_fwd)
                        .id(Id::unique("ft_nav_fwd"))
                        .show(ui);
                    if can_fwd && activated(&b_fwd) {
                        st.history_idx += 1;
                        st.open_id = st.history[st.history_idx];
                    }

                    ui.add_space(10.0);

                    // Active document tab pill in the workspace header band
                    if let Some(open_node) = st.model.node(st.open_id) {
                        let (stem, ext) = split_display_name(
                            &open_node.name,
                            open_node.is_folder(),
                            file_style.extension,
                        );
                        let tab_lbl = match ext {
                            Some(e) => format!("{stem}{e}"),
                            None => stem.to_string(),
                        };
                        let (t_sh, t_m) = prepare_custom(
                            ui.ctx(),
                            &tab_lbl,
                            12.5,
                            16.0,
                            Weight::Strong,
                            cs.neutral.text_high(),
                            180.0,
                            1,
                            false,
                            false,
                        );
                        let pill_w = (t_m.box_rect.width() + 34.0).clamp(80.0, 210.0);
                        let (tr, _) = ui.allocate_exact_size(vec2(pill_w, 26.0), Sense::hover());
                        let pr = el.corner.control_radius(26.0);
                        ui.painter().rect_filled(tr, pr, card_fill);
                        ui.painter().rect_stroke(
                            tr,
                            pr,
                            Stroke::new(1.0, cs.neutral.border_subtle()),
                            StrokeKind::Inside,
                        );
                        paint_vault_icon(
                            ui,
                            pos2(tr.left() + 14.0, tr.center().y),
                            13.5,
                            open_node.icon,
                            el,
                            cs,
                            false,
                            None,
                        );
                        paint_on_baseline(
                            ui.painter(),
                            t_sh,
                            t_m,
                            tr.left() + 26.0,
                            tr.center().y + t_m.ascender_h * 0.5,
                        );
                    }

                    // Right side: live multi-selection count pill or focus badge
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(12.0);
                        let badge = if st.selected_ids.len() > 1 {
                            (
                                format!("{} selected", st.selected_ids.len()),
                                cs.accent().ui_bg(),
                                cs.accent().text_low(),
                            )
                        } else if !st.sidebar_open {
                            ("Sidebar closed".into(), cs.neutral.ui_bg(), cs.muted_text)
                        } else if st.sidebar_focused {
                            ("Sidebar focused".into(), cs.accent().ui_bg(), cs.accent().text_low())
                        } else {
                            ("Editor focused".into(), cs.neutral.ui_bg(), cs.muted_text)
                        };
                        let (b_sh, b_m) = prepare_custom(
                            ui.ctx(),
                            &badge.0,
                            TextRole::Kicker.size(),
                            TextRole::Kicker.line_height(),
                            Weight::Regular,
                            badge.2,
                            130.0,
                            1,
                            true,
                            false,
                        );
                        let bw = b_m.box_rect.width() + 14.0;
                        let (br, _) = ui.allocate_exact_size(vec2(bw, 20.0), Sense::hover());
                        ui.painter().rect_filled(br, 4.0, badge.1);
                        paint_on_baseline(
                            ui.painter(),
                            b_sh,
                            b_m,
                            br.left() + 7.0,
                            br.center().y + b_m.ascender_h * 0.5,
                        );
                    });
                },
            );

            // ---- Main Split Body (Sidebar | Workspace) ----
            ui.horizontal_top(|ui| {
                ui.set_width(col_w);
                ui.set_min_height(body_h);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // ---- Left Pane: Collapsible Chrome Sidebar ----
                if st.sidebar_open {
                    ui.allocate_ui_with_layout(
                        vec2(sidebar_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_min_size(vec2(sidebar_w, body_h));
                            ui.set_max_size(vec2(sidebar_w, body_h));
                            let pad = Space::S8.pts();
                            let w_in = sidebar_w - pad * 2.0;

                            // Top sidebar header: Segmented nav OR Unified action bar
                            Frame::new()
                                .inner_margin(egui::Margin {
                                    left: pad as i8,
                                    right: pad as i8,
                                    top: 8,
                                    bottom: 6,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(w_in);
                                    if file_style.sidebar_nav == SidebarNav::Segmented {
                                        show_sidebar_segmented_bar(ui, cs, el, w_in, &mut st.tab);
                                        vgap(ui, Space::S8);
                                    }
                                    // Quiet action bar: New note + New folder + Collapse all
                                    ui.horizontal(|ui| {
                                        ui.set_width(w_in);
                                        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                                        let target_parent =
                                            st.model
                                                .node(st.open_id)
                                                .map(|n| {
                                                    if n.is_folder() {
                                                        Some(n.id)
                                                    } else {
                                                        n.parent
                                                    }
                                                })
                                                .unwrap_or(None);
                                        let b_note = Button::ghost(cs, "Note")
                                            .style(btn_style)
                                            .size(ButtonSize::Compact)
                                            .icon(phosphor::FILE_PLUS)
                                            .id(Id::unique("ft_act_note"))
                                            .show(ui);
                                        if activated(&b_note) {
                                            deferred_add = Some((target_parent, false));
                                        }
                                        let b_dir = Button::ghost(cs, "Folder")
                                            .style(btn_style)
                                            .size(ButtonSize::Compact)
                                            .icon(phosphor::FOLDER_PLUS)
                                            .id(Id::unique("ft_act_dir"))
                                            .show(ui);
                                        if activated(&b_dir) {
                                            deferred_add = Some((target_parent, true));
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if st.dirty {
                                                    let b_rst = Button::ghost(cs, "Reset")
                                                        .style(btn_style)
                                                        .size(ButtonSize::Compact)
                                                        .id(Id::unique("ft_act_reset"))
                                                        .show(ui);
                                                    if activated(&b_rst) {
                                                        deferred_reset = true;
                                                    }
                                                }
                                            },
                                        );
                                    });
                                });

                            hairline(ui, cs, sidebar_w);

                            // Scrollable middle region (fixed height so Sticky Folders work live!)
                            let scroll_h = if file_style.sidebar_nav == SidebarNav::Segmented {
                                body_h - 104.0
                            } else {
                                body_h - 74.0
                            };

                            let active_tab = match file_style.sidebar_nav {
                                SidebarNav::Segmented => st.tab,
                                SidebarNav::Unified => SidebarTab::Files,
                            };

                            let tree_area = if active_tab == SidebarTab::Files {
                                // Full-width scroll: sticky plates paint edge-to-edge while
                                // `content_h_pad` keeps in-flow rows & icons inset by `pad`.
                                Frame::new()
                                    .inner_margin(egui::Margin::ZERO)
                                    .show(ui, |ui| {
                                        ui.set_width(sidebar_w);
                                        ui.set_min_height(scroll_h);
                                        ui.set_max_height(scroll_h);
                                        show_scrollable_tree(
                                            ui,
                                            cs,
                                            btn_style,
                                            file_style,
                                            input_style,
                                            &mut st,
                                            sidebar_w,
                                            pad,
                                            scroll_h,
                                            sidebar_ground.surface_ground(),
                                            chrome_fill,
                                            is_dragging,
                                            menu_open,
                                            drag_hover_target,
                                            &mut new_row_rects,
                                            &mut deferred_add,
                                        );
                                    })
                            } else {
                                Frame::new()
                                    .inner_margin(egui::Margin::symmetric(pad as i8, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(w_in);
                                        ui.set_min_height(scroll_h - 12.0);
                                        ui.set_max_height(scroll_h - 12.0);
                                        match active_tab {
                                            SidebarTab::Recents => {
                                                show_sidebar_recents(
                                                    ui,
                                                    cs,
                                                    btn_style,
                                                    file_style,
                                                    &mut st,
                                                    w_in,
                                                    scroll_h - 12.0,
                                                    chrome_fill,
                                                );
                                            }
                                            SidebarTab::Shared => {
                                                show_sidebar_shared_list(
                                                    ui,
                                                    cs,
                                                    btn_style,
                                                    file_style,
                                                    &mut st,
                                                    w_in,
                                                    scroll_h - 12.0,
                                                    chrome_fill,
                                                );
                                            }
                                            SidebarTab::Files => unreachable!(),
                                        }
                                    })
                            };
                            new_tree_rect = Some(tree_area.response.rect);

                            // Bottom Sidebar Footer: Sync status + Settings icon
                            hairline(ui, cs, sidebar_w);
                            ui.allocate_ui_with_layout(
                                vec2(sidebar_w, 32.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_size(vec2(sidebar_w, 32.0));
                                    ui.add_space(10.0);
                                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                                    let (ic_r, _) =
                                        ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                                    paint_icon_centered(
                                        ui.painter(),
                                        ic_r.center(),
                                        phosphor::CHECK_CIRCLE,
                                        12.5,
                                        el.icon_style,
                                        cs.success().text_low(),
                                    );
                                    let sync_lbl =
                                        format!("Synced · {} items", st.model.nodes.len());
                                    paint_role(
                                        ui,
                                        cs,
                                        TextRole::Caption,
                                        Ink::Tertiary,
                                        None,
                                        &sync_lbl,
                                        160.0,
                                        1,
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(6.0);
                                            let b_set = Button::icon_only(
                                                cs,
                                                Emphasis::Ghost,
                                                phosphor::GEAR,
                                            )
                                            .style(btn_style)
                                            .size(ButtonSize::Compact)
                                            .id(Id::unique("ft_footer_settings"))
                                            .show(ui);
                                            if activated(&b_set) {
                                                st.status_note =
                                                    "Settings triggered from sidebar footer".into();
                                            }
                                        },
                                    );
                                },
                            );
                        },
                    );
                }

                // ---- Right Pane: Canvas Workspace (Editor for files, Folder Home grid for folders) ----
                ui.allocate_ui_with_layout(
                    vec2(workspace_w, body_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_size(vec2(workspace_w, body_h));
                        ui.set_max_size(vec2(workspace_w, body_h));
                        let pad = Space::S24.pts();
                        let w_in = workspace_w - pad * 2.0;

                        Frame::new()
                            .inner_margin(egui::Margin::same(pad as i8))
                            .show(ui, |ui| {
                                ui.set_width(w_in);
                                let open = st
                                    .model
                                    .node(st.open_id)
                                    .cloned()
                                    .or_else(|| st.model.nodes.first().cloned());

                                if let Some(item) = open {
                                    let crumb = if item.is_folder() {
                                        let count =
                                            st.model.children_of(Some(item.id), false).len();
                                        format!("{} · {count} items", st.model.breadcrumb(item.id))
                                    } else {
                                        st.model.breadcrumb(item.id)
                                    };

                                    // Vertically centered icon across title + breadcrumb
                                    ui.horizontal(|ui| {
                                        ui.set_width(w_in);
                                        ui.spacing_mut().item_spacing = vec2(Space::S12.pts(), 0.0);
                                        let (ic_r, _) = ui
                                            .allocate_exact_size(vec2(26.0, 44.0), Sense::hover());
                                        paint_vault_icon(
                                            ui,
                                            ic_r.center(),
                                            24.0,
                                            item.icon,
                                            el,
                                            cs,
                                            false,
                                            None,
                                        );
                                        let (stem, ext) = split_display_name(
                                            &item.name,
                                            item.is_folder(),
                                            file_style.extension,
                                        );
                                        let title = match ext {
                                            Some(e) => format!("{stem}{e}"),
                                            None => stem.to_string(),
                                        };
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing =
                                                vec2(0.0, file_style.subtitle_gap.header_pts());
                                            paint_role(
                                                ui,
                                                cs,
                                                TextRole::Heading,
                                                Ink::Primary,
                                                Some(Weight::Strong),
                                                &title,
                                                (w_in - 130.0).max(120.0),
                                                1,
                                            );
                                            paint_role(
                                                ui,
                                                cs,
                                                TextRole::Caption,
                                                Ink::Tertiary,
                                                None,
                                                &crumb,
                                                (w_in - 130.0).max(120.0),
                                                1,
                                            );
                                        });
                                    });
                                    vgap(ui, Space::S12);
                                    hairline(ui, cs, w_in);
                                    vgap(ui, Space::S16);

                                    if item.is_folder() {
                                        // Live Folder Home view with clickable FileCards!
                                        paint_role(
                                            ui,
                                            cs,
                                            TextRole::Prose,
                                            Ink::Secondary,
                                            None,
                                            &item.body,
                                            w_in,
                                            2,
                                        );
                                        vgap(ui, Space::S12);
                                        let kids: Vec<TreeNode> = st
                                            .model
                                            .children_of(Some(item.id), false)
                                            .into_iter()
                                            .filter_map(|cid| st.model.node(cid).cloned())
                                            .collect();
                                        let cols = if w_in >= 520.0 { 3 } else { 2 };
                                        let cgap = Space::S8.pts();
                                        let cw = ((w_in - cgap * (cols - 1) as f32) / cols as f32)
                                            .floor();
                                        for row_chunk in kids.chunks(cols).take(2) {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing = vec2(cgap, 0.0);
                                                for kid in row_chunk {
                                                    let meta = if kid.is_folder() {
                                                        let c = st
                                                            .model
                                                            .children_of(Some(kid.id), false)
                                                            .len();
                                                        format!("{c} items")
                                                    } else {
                                                        format!("Edited {}", kid.updated)
                                                    };
                                                    let r = FileCard::new(
                                                        cs, btn_style, file_style, kid.icon,
                                                        &kid.name, &kid.body, &meta,
                                                    )
                                                    .shared(kid.shared)
                                                    .id(Id::unique(("ft_fh_card", kid.id)))
                                                    .show(ui, cw, 92.0);
                                                    if r.clicked() {
                                                        open_from_folder_home = Some(kid.id);
                                                    }
                                                }
                                            });
                                            ui.add_space(cgap);
                                        }
                                    } else {
                                        let body_m = paint_role(
                                            ui,
                                            cs,
                                            TextRole::Prose,
                                            Ink::Secondary,
                                            None,
                                            &item.body,
                                            w_in,
                                            6,
                                        );
                                        if !st.sidebar_focused {
                                            let caret = Rect::from_min_max(
                                                pos2(
                                                    body_m.box_rect.left() - 9.0,
                                                    body_m.box_rect.top() + 3.0,
                                                ),
                                                pos2(
                                                    body_m.box_rect.left() - 7.0,
                                                    body_m.box_rect.top() + 21.0,
                                                ),
                                            );
                                            ui.painter().rect_filled(
                                                caret,
                                                1.0,
                                                cs.accent().solid(),
                                            );
                                        }
                                    }
                                }
                            });
                    },
                );
            });
        });

    // Paint shadow, titlebar band, Chrome sidebar ground, and split dividers
    let outer_rect = outer.response.rect;
    let r_u8 = (surf_r.round() as u8).saturating_sub(1);
    let tb_rect = Rect::from_min_max(
        pos2(outer_rect.left() + 1.0, outer_rect.top() + 1.0),
        pos2(outer_rect.right() - 1.0, outer_rect.top() + titlebar_h),
    );
    ui.painter()
        .set(bg_idx, surface.shadow_shape(outer_rect, surf_r, cs));
    if let Some(idx) = tb_idx {
        ui.painter().set(
            idx,
            egui::Shape::rect_filled(
                tb_rect,
                CornerRadius { nw: r_u8, ne: r_u8, sw: 0, se: 0 },
                chrome_fill,
            ),
        );
    }
    let full_sb_rect = if st.sidebar_open {
        Some(Rect::from_min_max(
            pos2(outer_rect.left() + 1.0, outer_rect.top() + titlebar_h),
            pos2(outer_rect.left() + sidebar_w, outer_rect.bottom() - 1.0),
        ))
    } else {
        None
    };
    if let (Some(idx), Some(sbr)) = (sb_idx, full_sb_rect) {
        ui.painter().set(
            idx,
            egui::Shape::rect_filled(
                sbr,
                CornerRadius { nw: 0, ne: 0, sw: r_u8, se: 0 },
                chrome_fill,
            ),
        );
    }
    if let Some(idx) = div_idx {
        let mut lines = vec![egui::Shape::line_segment(
            [
                pos2(outer_rect.left() + 1.0, outer_rect.top() + titlebar_h),
                pos2(outer_rect.right() - 1.0, outer_rect.top() + titlebar_h),
            ],
            Stroke::new(1.0, cs.neutral.border_subtle()),
        )];
        if let Some(sbr) = full_sb_rect {
            lines.push(egui::Shape::line_segment(
                [
                    pos2(sbr.right(), outer_rect.top() + titlebar_h),
                    pos2(sbr.right(), outer_rect.bottom() - 1.0),
                ],
                Stroke::new(1.0, cs.neutral.border_subtle()),
            ));
        }
        ui.painter().set(idx, egui::Shape::Vec(lines));
    }

    // Bottom live status bar inside workspace pane
    let ws_left = full_sb_rect.map_or(outer_rect.left(), |r| r.right());
    let footer_rect = Rect::from_min_max(
        pos2(ws_left + 24.0, outer_rect.bottom() - 36.0),
        pos2(outer_rect.right() - 24.0, outer_rect.bottom() - 2.0),
    );
    ui.painter().hline(
        footer_rect.left()..=footer_rect.right(),
        footer_rect.top(),
        Stroke::new(1.0, cs.neutral.border_subtle()),
    );
    let (st_sh, st_m) = prepare_custom(
        ui.ctx(),
        &st.status_note,
        11.0,
        14.0,
        Weight::Regular,
        cs.muted_text,
        footer_rect.width(),
        1,
        true,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        st_sh,
        st_m,
        footer_rect.left(),
        footer_rect.center().y + st_m.ascender_h * 0.5,
    );

    // Apply deferred mutations cleanly
    if deferred_reset {
        st.reset();
    }
    if let Some((parent, is_folder)) = deferred_add {
        let id = st.model.add_item(parent, is_folder);
        st.dirty = true;
        st.selected_ids.clear();
        st.selected_ids.insert(id);
        st.anchor_id = id;
        st.open_item(id);
        st.sidebar_focused = true;
        st.start_rename(id);
    }
    if let Some(id) = open_from_folder_home {
        st.open_item(id);
        st.selected_ids.clear();
        st.selected_ids.insert(id);
        st.anchor_id = id;
        st.sidebar_focused = false;
        st.sidebar_keyboard_armed = false;
        if let Some(n) = st.model.node(id) {
            st.status_note = format!("Opened {} from Folder Home", n.name);
        }
    }

    st.last_sidebar_rect = full_sb_rect;
    st.last_tree_rect = new_tree_rect;
    st.last_row_rects = new_row_rects;

    // Floating Drag Ghost (supports single item OR stacked multi-item count!)
    if !st.dragging_ids.is_empty() {
        if let Some(ptr) = pointer_pos {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let target_label = drag_hover_target.and_then(|tf| {
                if st.model.can_move_to(&st.dragging_ids, tf) {
                    Some(
                        tf.and_then(|fid| st.model.node(fid).map(|n| n.name.clone()))
                            .unwrap_or_else(|| "Vault root".into()),
                    )
                } else {
                    None
                }
            });
            paint_tree_drag_ghost(
                ui.ctx(),
                cs,
                el,
                file_style,
                &st.model,
                &st.dragging_ids,
                ptr,
                target_label.as_deref(),
            );
        }
    }

    // Floating Context Menu (adapts cleanly for single row vs multi-select)
    if let Some(cm) = st.ctx_menu.clone() {
        st.last_menu_rect = show_tree_context_menu(ui.ctx(), cs, el, file_style, &mut st, cm);
    } else {
        st.last_menu_rect = None;
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

fn show_sidebar_segmented_bar(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, w: f32, active: &mut SidebarTab,
) {
    let h = 26.0;
    let pad = 2.0;
    let r = el.corner.control_radius(h);
    let (track, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    ui.painter().rect_filled(track, r, cs.neutral.ui_bg());
    let tabs = [
        (SidebarTab::Files, "Files"),
        (SidebarTab::Recents, "Recents"),
        (SidebarTab::Shared, "Shared"),
    ];
    let seg_w = (track.width() - pad * 2.0) / tabs.len() as f32;
    let inner_r = (r - 2.0).max(2.0);
    for (idx, (tab, label)) in tabs.into_iter().enumerate() {
        let sr = Rect::from_min_size(
            pos2(track.left() + pad + idx as f32 * seg_w, track.top() + pad),
            vec2(seg_w, h - pad * 2.0),
        );
        let resp = ui.interact(sr, Id::unique(("ft_sb_seg", idx)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            *active = tab;
        }
        let is_on = *active == tab;
        if is_on {
            let fill = el.surface.card_fill(cs);
            ui.painter().rect_filled(sr, inner_r, fill);
            ui.painter().rect_stroke(
                sr,
                inner_r,
                Stroke::new(1.0, cs.neutral.border_subtle()),
                StrokeKind::Inside,
            );
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(sr, inner_r, cs.neutral.ui_bg_hover());
        }
        let col = if is_on { cs.neutral.text_high() } else { cs.neutral.text_low() };
        let (sh, m) = prepare_custom(
            ui.ctx(),
            label,
            12.0,
            16.0,
            if is_on { Weight::Strong } else { Weight::Regular },
            col,
            seg_w - 6.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            sr.center().x - m.box_rect.width() * 0.5,
            sr.center().y + m.ascender_h * 0.5,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn show_scrollable_tree(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    input_style: InputStyle, st: &mut FileTreeShellState, full_w: f32, pad: f32, max_h: f32,
    sb_ground: SurfaceGround, chrome_fill: Color32, is_dragging: bool, menu_open: bool,
    drag_hover_target: Option<Option<u32>>, row_rects: &mut Vec<(u32, Rect)>,
    deferred_add: &mut Option<(Option<u32>, bool)>,
) {
    let el = btn_style.elements;
    let w_in = (full_w - pad * 2.0).max(80.0);
    let indent_step = file_style.tree_indent.pts();
    let row_gap = file_style.row_gap.pts();
    let row_h = file_style.density.single_height();
    let active_ancestors: HashSet<u32> = st.model.ancestors_of(st.open_id).into_iter().collect();
    let tree_hovered = st
        .last_tree_rect
        .is_some_and(|r| ui.rect_contains_pointer(r));

    let mut remaining_h = max_h;

    // Unified mode: collapsible PINNED chip strip above VAULT
    if file_style.sidebar_nav == SidebarNav::Unified {
        let top_before = ui.cursor().min.y;
        Frame::new()
            .inner_margin(egui::Margin::symmetric(pad as i8, 4))
            .show(ui, |ui| {
                ui.set_width(w_in);
                if collapsible_section_head(ui, cs, el, w_in, "PINNED", st.pinned_open) {
                    st.pinned_open = !st.pinned_open;
                }
                if st.pinned_open {
                    let pinned: Vec<TreeNode> = st
                        .model
                        .nodes
                        .iter()
                        .filter(|n| n.pinned)
                        .cloned()
                        .collect();
                    let cgap = 6.0;
                    let cw = ((w_in - cgap) * 0.5).floor();
                    for pair in pinned.chunks(2) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(cgap, 0.0);
                            for n in pair {
                                let chip =
                                    FileChip::new(cs, btn_style, file_style, n.icon, &n.name)
                                        .selected(st.open_id == n.id)
                                        .id(Id::unique(("ft_uni_pin", n.id)))
                                        .show(ui, cw);
                                if chip.clicked() {
                                    st.open_item(n.id);
                                    st.selected_ids.clear();
                                    st.selected_ids.insert(n.id);
                                    st.anchor_id = n.id;
                                    st.sidebar_focused = true;
                                }
                            }
                        });
                        ui.add_space(4.0);
                    }
                }
                if collapsible_section_head(ui, cs, el, w_in, "VAULT", st.vault_open) {
                    st.vault_open = !st.vault_open;
                }
            });
        let used = (ui.cursor().min.y - top_before).max(0.0);
        remaining_h = (remaining_h - used).max(80.0);
    }

    let reserve_shared = if file_style.sidebar_nav == SidebarNav::Unified {
        if st.shared_open { 96.0 } else { 30.0 }
    } else {
        0.0
    };
    let tree_h = (remaining_h - reserve_shared).max(72.0);

    if file_style.sidebar_nav == SidebarNav::Segmented || st.vault_open {
        let visible = st.model.visible_rows(false);
        let flat: Vec<StickyFlatRow> = visible
            .iter()
            .map(|vr| StickyFlatRow {
                id: vr.id,
                depth: vr.depth,
                is_folder: st.model.node(vr.id).is_some_and(|n| n.is_folder()),
            })
            .collect();
        let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);
        let active_state = if st.sidebar_focused {
            FileRowState::SelectedFocused
        } else {
            FileRowState::SelectedUnfocused
        };
        let flush = file_style.row_gap == RowGap::Flush;

        let mut sticky_rects: Vec<(u32, Rect)> = Vec::new();
        let mut inflow_rects: Vec<(u32, Rect)> = Vec::new();
        let mut deferred_toggle: Option<u32> = None;
        let guide_alpha = indent_guide_hover_alpha(
            ui.ctx(),
            ui.make_persistent_id("ft_tree_guides"),
            btn_style.elements,
            file_style,
            tree_hovered,
        );

        paint_sticky_viewport(
            ui,
            cs,
            btn_style,
            file_style,
            "design_lab_file_tree_scroll",
            full_w,
            &flat,
            &geom,
            StickyViewportOpts {
                height: tree_h,
                bottom_pad: 0.0,
                tail_room: true,
                content_h_pad: pad,
                plate_top_radius: 0,
                ground: sb_ground,
                ground_fill: chrome_fill,
                scroll_to_offset: None,
            },
            |ui, rctx| {
                let vis_idx = rctx.index;
                let vrow = &visible[vis_idx];
                let Some(node) = st.model.node(vrow.id).cloned() else { return };
                let indent_px = vrow.depth as f32 * indent_step;
                let is_sel = st.selected_ids.contains(&node.id);
                let is_dragged = st.dragging_ids.contains(&node.id);
                let is_ctx = st
                    .ctx_menu
                    .as_ref()
                    .is_some_and(|cm| cm.target_id == node.id);

                let join_top = !rctx.is_sticky
                    && flush
                    && is_sel
                    && vis_idx > 0
                    && st.selected_ids.contains(&visible[vis_idx - 1].id);
                let join_bottom = !rctx.is_sticky
                    && flush
                    && is_sel
                    && vis_idx + 1 < visible.len()
                    && st.selected_ids.contains(&visible[vis_idx + 1].id);

                let is_drop_hover = is_dragging && drag_hover_target == Some(Some(node.id));
                let can_drop = st.model.can_move_to(&st.dragging_ids, Some(node.id));

                let (row_state, trailing_meta) = if is_drop_hover && !can_drop {
                    (FileRowState::Disabled, Some("Current"))
                } else if is_drop_hover {
                    (FileRowState::DropTarget, Some("Drop here"))
                } else if is_ctx && !is_sel {
                    (FileRowState::ContextTarget, None)
                } else if is_sel {
                    (active_state, None)
                } else {
                    (FileRowState::Rest, None)
                };

                if st.rename.as_ref().is_some_and(|r| r.id == node.id) {
                    let r_rect = show_inline_rename_row_at(
                        ui,
                        cs,
                        el,
                        file_style,
                        input_style,
                        &node,
                        indent_px,
                        rctx.content_inset,
                        rctx.paint_rect,
                        st,
                    );
                    if rctx.is_sticky {
                        sticky_rects.push((node.id, r_rect));
                    } else {
                        inflow_rects.push((node.id, r_rect));
                    }
                    return;
                }

                let multi_sel = st.selected_ids.len() > 1;
                let mut row = FileRow::new(cs, btn_style, file_style, node.icon, &node.name)
                    .ground(sb_ground)
                    .indent(indent_px)
                    .content_inset(rctx.content_inset)
                    .shared(node.shared)
                    .state(row_state)
                    .draggable(true)
                    .dimmed(is_dragged)
                    .suppress_hover(is_dragging || menu_open)
                    .join_corners(join_top, join_bottom)
                    .id(Id::unique(("ft_row", node.id, rctx.is_sticky)));

                if let Some(c) = rctx.corner_override {
                    row = row.corner_override(c);
                }
                if node.is_folder() {
                    row = row.chevron(node.expanded);
                    if !multi_sel {
                        row = row.hover_actions(&[phosphor::FILE_PLUS, phosphor::DOTS_THREE]);
                    }
                } else {
                    row = row.reserve_chevron(true);
                    if !multi_sel {
                        row = row.hover_actions(&[phosphor::DOTS_THREE]);
                    }
                }
                if let Some(m) = trailing_meta {
                    row = row.trailing_meta(m);
                }

                let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
                let r = rctx.hit_rect;
                if rctx.is_sticky {
                    sticky_rects.push((node.id, r));
                } else {
                    inflow_rects.push((node.id, r));
                }

                // Vertical indent guides aligned directly under each ancestor chevron
                if vrow.depth > 0 {
                    let spine_left = rctx.paint_rect.left() + rctx.content_inset;
                    paint_indent_guides(
                        ui.painter(),
                        cs,
                        file_style,
                        guide_alpha,
                        spine_left,
                        rctx.paint_rect.top() - row_gap * 0.5,
                        rctx.paint_rect.bottom() + row_gap * 0.5,
                        vrow.depth,
                        |d| {
                            vrow.ancestors.get(d).is_some_and(|anc_id| {
                                active_ancestors.contains(anc_id)
                                    || st.open_id == *anc_id
                                    || st.selected_ids.contains(anc_id)
                            })
                        },
                    );
                }

                // Pointer interactions (Shift/Cmd multi-select, drag, rename, menu)
                let mods = ui.ctx().input(|i| i.modifiers);
                if out.resp.drag_started_by(PointerButton::Primary)
                    && out.hover_action_clicked.is_none()
                {
                    if st.selected_ids.contains(&node.id) {
                        st.dragging_ids = st.selected_ids.iter().copied().collect();
                    } else {
                        st.dragging_ids = vec![node.id];
                    }
                    st.ctx_menu = None;
                    st.status_note = if st.dragging_ids.len() == 1 {
                        format!("Dragging {} — drop on a folder or empty area", node.name)
                    } else {
                        format!(
                            "Dragging {} items — drop on a folder or root",
                            st.dragging_ids.len()
                        )
                    };
                } else if node.is_folder() && out.hover_action_clicked == Some(0) {
                    *deferred_add = Some((Some(node.id), false));
                } else if out.hover_action_clicked.is_some() {
                    let pos = pos2(rctx.paint_rect.right() - 8.0, rctx.paint_rect.bottom() + 2.0);
                    st.ctx_menu = Some(CtxMenu { target_id: node.id, pos });
                    st.status_note = format!("Context target: {}", node.name);
                } else if out.resp.secondary_clicked() {
                    let pos = out
                        .resp
                        .interact_pointer_pos()
                        .unwrap_or(rctx.paint_rect.center());
                    st.ctx_menu = Some(CtxMenu { target_id: node.id, pos });
                    st.status_note = if st.selected_ids.contains(&node.id)
                        && st.selected_ids.len() > 1
                    {
                        format!("Bulk context menu ({} selected)", st.selected_ids.len())
                    } else {
                        format!("Right-click target: {} (active open note preserved)", node.name)
                    };
                } else if out.chevron_clicked {
                    deferred_toggle = Some(node.id);
                } else if out.resp.double_clicked() {
                    if node.is_folder() {
                        deferred_toggle = Some(node.id);
                    } else {
                        st.open_item(node.id);
                        st.selected_ids.clear();
                        st.selected_ids.insert(node.id);
                        st.anchor_id = node.id;
                        st.sidebar_focused = false;
                        st.sidebar_keyboard_armed = false;
                        st.status_note =
                            format!("Opened {} in editor — sidebar unfocused", node.name);
                    }
                } else if out.resp.clicked() {
                    st.ctx_menu = None;
                    st.sidebar_focused = true;
                    st.sidebar_keyboard_armed = true;
                    if mods.shift {
                        st.selected_ids = shift_range(&visible, st.anchor_id, node.id);
                        st.status_note = format!(
                            "Shift-selected {} rows (open file preserved)",
                            st.selected_ids.len()
                        );
                    } else if mods.command {
                        if st.selected_ids.contains(&node.id) && st.selected_ids.len() > 1 {
                            st.selected_ids.remove(&node.id);
                        } else {
                            st.selected_ids.insert(node.id);
                            st.anchor_id = node.id;
                        }
                        st.status_note = format!(
                            "Multi-select: {} rows (open file preserved)",
                            st.selected_ids.len()
                        );
                    } else {
                        st.selected_ids.clear();
                        st.selected_ids.insert(node.id);
                        st.anchor_id = node.id;
                        st.open_item(node.id);
                        st.status_note = format!(
                            "Focused {} · Shift/⌘-click for multi-select, F2 rename",
                            node.name
                        );
                    }
                }
            },
        );

        // Sticky headers first so drag-drop prefers topmost pinned header under pointer
        row_rects.extend(sticky_rects);
        row_rects.extend(inflow_rects);

        if let Some(tid) = deferred_toggle {
            if let Some(f) = st.model.node_mut(tid) {
                f.expanded = !f.expanded;
            }
        }
    }

    // Unified mode: collapsible SHARED section below the Vault tree
    if file_style.sidebar_nav == SidebarNav::Unified {
        Frame::new()
            .inner_margin(egui::Margin::symmetric(pad as i8, 4))
            .show(ui, |ui| {
                ui.set_width(w_in);
                if collapsible_section_head(ui, cs, el, w_in, "SHARED", st.shared_open) {
                    st.shared_open = !st.shared_open;
                }
                if st.shared_open {
                    let shared_nodes: Vec<TreeNode> = st
                        .model
                        .nodes
                        .iter()
                        .filter(|n| n.shared)
                        .cloned()
                        .collect();
                    ui.spacing_mut().item_spacing = vec2(0.0, row_gap);
                    for n in shared_nodes {
                        let out = FileRow::new(cs, btn_style, file_style, n.icon, &n.name)
                            .ground(SurfaceGround::Chrome)
                            .shared(true)
                            .state(if st.open_id == n.id {
                                if st.sidebar_focused {
                                    FileRowState::SelectedFocused
                                } else {
                                    FileRowState::SelectedUnfocused
                                }
                            } else {
                                FileRowState::Rest
                            })
                            .id(Id::unique(("ft_uni_sh", n.id)))
                            .show(ui, w_in);
                        if out.resp.clicked() {
                            st.open_item(n.id);
                            st.selected_ids.clear();
                            st.selected_ids.insert(n.id);
                            st.anchor_id = n.id;
                            st.sidebar_focused = true;
                        }
                    }
                }
            });
    }
}

fn collapsible_section_head(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, w: f32, title: &str, open: bool,
) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    paint_icon_centered(
        ui.painter(),
        pos2(r.left() + 8.0, r.center().y),
        if open { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT },
        10.0,
        el.icon_style,
        cs.muted_text,
    );
    let (sh, m) = prepare_custom(
        ui.ctx(),
        title,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        if resp.hovered() { cs.neutral.text_low() } else { cs.muted_text },
        w - 24.0,
        1,
        true,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, r.left() + 18.0, r.center().y + m.ascender_h * 0.5);
    resp.clicked()
}

#[allow(clippy::too_many_arguments)]
fn show_inline_rename_row_at(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, file_style: FileStyle,
    input_style: InputStyle, node: &TreeNode, indent_px: f32, content_inset: f32, rect: Rect,
    st: &mut FileTreeShellState,
) -> Rect {
    let pad_x = Space::S8.pts() + content_inset;
    let icon_x = rect.left() + pad_x + indent_px + 16.0;
    let icon_sz = file_style.density.icon_size();
    paint_vault_icon(
        ui,
        pos2(icon_x + icon_sz * 0.5, rect.center().y),
        icon_sz,
        node.icon,
        el,
        cs,
        false,
        None,
    );

    let field_x = icon_x + icon_sz + 4.0;
    let field_w = (rect.right() - content_inset - field_x).max(60.0);
    let field_rect = Rect::from_min_size(
        pos2(field_x, rect.center().y - InputSize::Compact.height() * 0.5),
        vec2(field_w, InputSize::Compact.height()),
    );
    let mut commit = false;
    let mut cancel = false;
    if let Some(ren) = st.rename.as_mut() {
        let req = ren.request_focus;
        ren.request_focus = false;
        let host_id = Id::unique(("ft_inline_ren", node.id));
        let edit_id = host_id.with("edit");
        let clicked_outside = !req
            && ui.ctx().input(|i| i.pointer.any_pressed())
            && ui
                .ctx()
                .pointer_interact_pos()
                .is_some_and(|p| !field_rect.contains(p));
        let esc = ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if esc {
            ui.memory_mut(|m| m.surrender_focus(edit_id));
            cancel = true;
        } else if clicked_outside {
            ui.memory_mut(|m| m.surrender_focus(edit_id));
            commit = true;
        } else {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(field_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let out = TextInput::new(cs, el, input_style, &mut ren.draft)
                .size(InputSize::Compact)
                .ground(SurfaceGround::Chrome)
                .select_all_on_focus(true)
                .request_focus(req)
                .id(host_id)
                .show(&mut child, field_w);
            if out.submitted {
                ui.memory_mut(|m| m.surrender_focus(out.edit_id));
                commit = true;
            } else if !req && !out.focused {
                ui.memory_mut(|m| m.surrender_focus(out.edit_id));
                commit = true;
            }
        }
    }
    if cancel {
        st.rename = None;
        st.status_note = "Rename cancelled".into();
    } else if commit {
        st.commit_rename();
    }
    rect
}

fn show_sidebar_recents(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    st: &mut FileTreeShellState, w_in: f32, max_h: f32, ground_fill: Color32,
) {
    let files: Vec<TreeNode> = st
        .model
        .nodes
        .iter()
        .filter(|n| !n.is_folder())
        .take(8)
        .cloned()
        .collect();
    ScrollView::vertical(cs, btn_style.elements, ui.make_persistent_id("ft_sb_recents_scroll"))
        .extent(Extent::Fixed(max_h))
        .ground(ground_fill)
        .show(ui, |ui, _| {
            ui.set_width(w_in);
            ui.spacing_mut().item_spacing = vec2(0.0, file_style.row_gap.pts());
            for n in files {
                let crumb = st.model.breadcrumb(n.id);
                let out = FileRow::new(cs, btn_style, file_style, n.icon, &n.name)
                    .ground(SurfaceGround::Chrome)
                    .subtitle(&crumb)
                    .trailing_meta(n.updated)
                    .shared(n.shared)
                    .state(if st.open_id == n.id {
                        if st.sidebar_focused {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::SelectedUnfocused
                        }
                    } else {
                        FileRowState::Rest
                    })
                    .id(Id::unique(("ft_rec", n.id)))
                    .show(ui, w_in);
                if out.resp.clicked() {
                    st.open_item(n.id);
                    st.selected_ids.clear();
                    st.selected_ids.insert(n.id);
                    st.anchor_id = n.id;
                    st.sidebar_focused = true;
                }
            }
        });
}

fn show_sidebar_shared_list(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    st: &mut FileTreeShellState, w_in: f32, max_h: f32, ground_fill: Color32,
) {
    let shared: Vec<TreeNode> = st
        .model
        .nodes
        .iter()
        .filter(|n| n.shared)
        .cloned()
        .collect();
    ScrollView::vertical(cs, btn_style.elements, ui.make_persistent_id("ft_sb_shared_scroll"))
        .extent(Extent::Fixed(max_h))
        .ground(ground_fill)
        .show(ui, |ui, _| {
            ui.set_width(w_in);
            ui.spacing_mut().item_spacing = vec2(0.0, file_style.row_gap.pts());
            for n in shared {
                let crumb = st.model.breadcrumb(n.id);
                let out = FileRow::new(cs, btn_style, file_style, n.icon, &n.name)
                    .ground(SurfaceGround::Chrome)
                    .subtitle(&crumb)
                    .shared(true)
                    .state(if st.open_id == n.id {
                        if st.sidebar_focused {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::SelectedUnfocused
                        }
                    } else {
                        FileRowState::Rest
                    })
                    .id(Id::unique(("ft_sh", n.id)))
                    .show(ui, w_in);
                if out.resp.clicked() {
                    st.open_item(n.id);
                    st.selected_ids.clear();
                    st.selected_ids.insert(n.id);
                    st.anchor_id = n.id;
                    st.sidebar_focused = true;
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn paint_tree_drag_ghost(
    ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, file_style: FileStyle,
    model: &TreeModel, ids: &[u32], ptr: Pos2, target_folder: Option<&str>,
) {
    let Some(first) = ids.first().and_then(|&id| model.node(id)) else { return };
    let r = el.corner.control_radius(30.0);
    let border =
        if target_folder.is_some() { cs.accent().border_hover() } else { cs.neutral.border() };
    let display = if ids.len() == 1 {
        let (stem, ext) = split_display_name(&first.name, first.is_folder(), file_style.extension);
        match ext {
            Some(e) => format!("{stem}{e}"),
            None => stem.to_string(),
        }
    } else {
        format!("{} items", ids.len())
    };

    Area::new(Id::unique("ft_drag_ghost"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(ptr + vec2(12.0, 10.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(el.surface.card_fill(cs))
                .stroke(Stroke::new(1.5, border))
                .corner_radius(r)
                .shadow(Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(
                        0,
                        0,
                        0,
                        match cs.mode {
                            Mode::Light => 28,
                            Mode::Dark => 96,
                        },
                    ),
                })
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let (ir, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                        paint_vault_icon(ui, ir.center(), 15.0, first.icon, el, cs, false, None);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Ui,
                            Ink::Primary,
                            Some(Weight::Strong),
                            &display,
                            180.0,
                            1,
                        );
                        if let Some(dest) = target_folder {
                            paint_role(
                                ui,
                                cs,
                                TextRole::Caption,
                                Ink::Accent,
                                Some(Weight::Strong),
                                &format!("→ {dest}"),
                                120.0,
                                1,
                            );
                        }
                    });
                });
        });
}

fn show_tree_context_menu(
    ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, file_style: FileStyle,
    st: &mut FileTreeShellState, cm: CtxMenu,
) -> Option<Rect> {
    let target = st.model.node(cm.target_id)?.clone();
    let bulk = st.selected_ids.contains(&target.id) && st.selected_ids.len() > 1;
    let action_ids: Vec<u32> =
        if bulk { st.selected_ids.iter().copied().collect() } else { vec![target.id] };

    let menu_w = 204.0_f32;
    let screen = ctx.content_rect();
    let pos = pos2(
        cm.pos
            .x
            .min(screen.right() - menu_w - 12.0)
            .max(screen.left() + 12.0),
        cm.pos
            .y
            .min(screen.bottom() - 230.0)
            .max(screen.top() + 12.0),
    );

    let mut close = false;
    let area = Area::new(Id::unique("ft_row_ctx_menu"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            Frame::new()
                .fill(el.surface.card_fill(cs))
                .stroke(el.surface.stroke(cs.neutral.border()))
                .corner_radius(CornerRadius::same(el.corner.surface_radius() as u8))
                .shadow(Shadow {
                    offset: [0, 6],
                    blur: 18,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(
                        0,
                        0,
                        0,
                        match cs.mode {
                            Mode::Light => 28,
                            Mode::Dark => 96,
                        },
                    ),
                })
                .inner_margin(Space::S4.pts())
                .show(ui, |ui| {
                    let w = menu_w - Space::S4.pts() * 2.0;
                    ui.set_width(w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);

                    let hdr = if bulk {
                        format!("{} selected items", action_ids.len())
                    } else {
                        let (stem, ext) = split_display_name(
                            &target.name,
                            target.is_folder(),
                            file_style.extension,
                        );
                        match ext {
                            Some(e) => format!("{stem}{e}"),
                            None => stem.to_string(),
                        }
                    };
                    let (hr, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
                    let (h_sh, h_m) = prepare_custom(
                        ui.ctx(),
                        &hdr,
                        11.0,
                        14.0,
                        Weight::Strong,
                        cs.muted_text,
                        w - 16.0,
                        1,
                        true,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        h_sh,
                        h_m,
                        hr.left() + 8.0,
                        hr.center().y + h_m.ascender_h * 0.5,
                    );
                    hairline(ui, cs, w);
                    ui.add_space(2.0);

                    if !bulk {
                        if ctx_menu_row(ui, cs, el, w, phosphor::PENCIL, "Rename (F2)", false) {
                            st.start_rename(target.id);
                            close = true;
                        }
                        if target.is_folder() {
                            if ctx_menu_row(
                                ui,
                                cs,
                                el,
                                w,
                                phosphor::FILE_PLUS,
                                "New note inside",
                                false,
                            ) {
                                let id = st.model.add_item(Some(target.id), false);
                                st.dirty = true;
                                st.open_item(id);
                                st.selected_ids.clear();
                                st.selected_ids.insert(id);
                                st.anchor_id = id;
                                st.start_rename(id);
                                close = true;
                            }
                        } else if ctx_menu_row(
                            ui,
                            cs,
                            el,
                            w,
                            phosphor::ARROW_SQUARE_OUT,
                            "Open in editor",
                            false,
                        ) {
                            st.open_item(target.id);
                            st.sidebar_focused = false;
                            st.sidebar_keyboard_armed = false;
                            st.status_note = format!("Opened {} in editor", target.name);
                            close = true;
                        }
                    }

                    // Quick Move to top-level Archive or Work
                    for dest_id in [6_u32, 1_u32] {
                        if st.model.can_move_to(&action_ids, Some(dest_id)) {
                            if let Some(dname) = st.model.node(dest_id).map(|n| n.name.clone()) {
                                let lbl = if bulk {
                                    format!("Move {} items → {dname}", action_ids.len())
                                } else {
                                    format!("Move to {dname}")
                                };
                                if ctx_menu_row(ui, cs, el, w, phosphor::FOLDER, &lbl, false) {
                                    let moved = st.model.move_items(&action_ids, Some(dest_id));
                                    st.dirty = true;
                                    st.status_note = format!("Moved {moved} item(s) → {dname}");
                                    close = true;
                                }
                            }
                        }
                    }

                    if !bulk {
                        let pin_lbl = if target.pinned { "Unpin" } else { "Pin to sidebar" };
                        if ctx_menu_row(ui, cs, el, w, phosphor::PUSH_PIN, pin_lbl, false) {
                            if let Some(n) = st.model.node_mut(target.id) {
                                n.pinned = !n.pinned;
                            }
                            st.dirty = true;
                            st.status_note = format!("{pin_lbl}: {}", target.name);
                            close = true;
                        }
                    }

                    ui.add_space(2.0);
                    hairline(ui, cs, w);
                    ui.add_space(2.0);
                    let del_lbl = if bulk {
                        format!("Delete {} items", action_ids.len())
                    } else {
                        "Delete".into()
                    };
                    if ctx_menu_row(ui, cs, el, w, phosphor::TRASH, &del_lbl, true) {
                        let set: BTreeSet<u32> = action_ids.into_iter().collect();
                        st.model.delete_items(&set);
                        st.selected_ids.retain(|id| st.model.node(*id).is_some());
                        if st.model.node(st.open_id).is_none() {
                            if let Some(first) = st.model.nodes.first().map(|n| n.id) {
                                st.open_id = first;
                                st.selected_ids.insert(first);
                                st.anchor_id = first;
                            }
                        }
                        st.dirty = true;
                        st.status_note = format!("Deleted ({del_lbl})");
                        close = true;
                    }
                });
        });

    if close {
        st.ctx_menu = None;
        None
    } else {
        Some(area.response.rect)
    }
}

fn ctx_menu_row(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, w: f32, icon: &str, label: &str,
    danger: bool,
) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let rad = el.corner.control_radius(26.0);
    if resp.hovered() {
        let fill = if danger {
            cs.danger().ui_bg()
        } else {
            match cs.mode {
                Mode::Light => cs.neutral.subtle_bg(),
                Mode::Dark => cs.neutral.ui_bg(),
            }
        };
        ui.painter().rect_filled(r, rad, fill);
    }
    let ink = if danger { cs.danger().text_low() } else { cs.neutral.text_high() };
    let icon_col = if danger { cs.danger().text_low() } else { cs.neutral.text_low() };
    paint_icon_centered(
        ui.painter(),
        pos2(r.left() + 14.0, r.center().y),
        icon,
        13.0,
        el.icon_style,
        icon_col,
    );
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        13.0,
        18.0,
        Weight::Regular,
        ink,
        w - 34.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, r.left() + 28.0, r.center().y + m.ascender_h * 0.5);
    resp.clicked()
}

// ---------------------------------------------------------------------------
// Component 2: Folder Picker Sheet (Move / Create / Import / Share accept)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct FolderPickerState {
    model: TreeModel,
    filter: String,
    moving_id: u32, // Moving "Architecture" (id 2) -> itself & "Specs" (id 3) & current parent "Work" (id 1) disabled
    selected_dest: Option<u32>,
    feedback: Option<String>,
}

impl Default for FolderPickerState {
    fn default() -> Self {
        Self {
            model: TreeModel::default_vault(),
            filter: String::new(),
            moving_id: 2,
            selected_dest: Some(6), // Archive
            feedback: None,
        }
    }
}

pub fn show_folder_picker(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    input_style: InputStyle, width: f32,
) {
    let state_id = Id::unique("design_lab_folder_picker_state");
    let mut st = ui.ctx().data(|d| {
        d.get_temp::<FolderPickerState>(state_id)
            .unwrap_or_default()
    });

    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let card_fill = surface.card_fill(cs);
    let indent_step = file_style.tree_indent.pts();
    let row_gap = file_style.row_gap.pts();

    surface_box(
        ui,
        cs,
        surface,
        width,
        Space::S12.pts(),
        surf_r,
        card_fill,
        cs.neutral.border(),
        |ui, w_in| {
            // Sheet header
            paint_role(
                ui,
                cs,
                TextRole::Ui,
                Ink::Primary,
                Some(Weight::Strong),
                "Move \"Design\" to…",
                w_in,
                1,
            );
            vgap(ui, Space::S8);

            // Live search filter input (governed by InputStyle)
            TextInput::new(cs, el, input_style, &mut st.filter)
                .size(InputSize::Compact)
                .ground(SurfaceGround::Canvas)
                .hint("Filter folders…")
                .leading(phosphor::SEARCH)
                .clearable(true)
                .id(Id::unique("fp_filter"))
                .show(ui, w_in);
            vgap(ui, Space::S8);

            let q = st.filter.trim().to_lowercase();
            let visible = st.model.visible_rows(true);
            let cur_parent = st.model.node(st.moving_id).and_then(|n| n.parent);
            let row_h = file_style.density.single_height();
            let plate_r = el.corner.control_radius(32.0).round().clamp(4.0, 12.0) as u8;
            let plate_cr = CornerRadius::same(plate_r);

            let filtered: Vec<_> = visible
                .iter()
                .filter(|vrow| {
                    q.is_empty()
                        || st
                            .model
                            .node(vrow.id)
                            .is_some_and(|n| n.name.to_lowercase().contains(&q))
                })
                .cloned()
                .collect();
            let flat: Vec<StickyFlatRow> = filtered
                .iter()
                .map(|vrow| StickyFlatRow {
                    id: vrow.id,
                    depth: if q.is_empty() { vrow.depth } else { 0 },
                    is_folder: true,
                })
                .collect();
            let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);
            let list_h = (7.0 * (row_h + row_gap)).round();
            let (slot, _) = ui.allocate_exact_size(vec2(w_in, list_h), Sense::hover());
            ui.painter()
                .rect_filled(slot, plate_cr, cs.neutral.app_bg());

            let mut deferred_toggle: Option<u32> = None;
            let mut eff_style = file_style;
            if !q.is_empty() {
                eff_style.sticky_folders = super::file_row::StickyFolders::Off;
            }
            let fp_hovered = rect_hovered(ui.ctx(), slot);
            let fp_guide_alpha = indent_guide_hover_alpha(
                ui.ctx(),
                ui.make_persistent_id("fp_tree_guides"),
                el,
                file_style,
                fp_hovered,
            );
            let fp_active_anc: HashSet<u32> = st
                .selected_dest
                .map(|sel_id| {
                    let mut s: HashSet<u32> = st.model.ancestors_of(sel_id).into_iter().collect();
                    s.insert(sel_id);
                    s
                })
                .unwrap_or_default();
            ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                paint_sticky_viewport(
                    ui,
                    cs,
                    btn_style,
                    eff_style,
                    "fp_tree_scroll",
                    w_in,
                    &flat,
                    &geom,
                    StickyViewportOpts {
                        height: list_h,
                        bottom_pad: 32.0,
                        tail_room: false,
                        content_h_pad: 4.0,
                        plate_top_radius: plate_r,
                        ground: SurfaceGround::Canvas,
                        ground_fill: cs.neutral.app_bg(),
                        scroll_to_offset: None,
                    },
                    |ui, rctx| {
                        let vrow = &filtered[rctx.index];
                        let Some(node) = st.model.node(vrow.id).cloned() else { return };
                        let forbidden = st.model.is_descendant(node.id, st.moving_id)
                            || cur_parent == Some(node.id);
                        let is_sel = !forbidden && st.selected_dest == Some(node.id);
                        let indent_px =
                            if q.is_empty() { vrow.depth as f32 * indent_step } else { 0.0 };
                        let has_subfolders = !st.model.children_of(Some(node.id), true).is_empty();
                        let state = if forbidden {
                            FileRowState::Disabled
                        } else if is_sel {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        };
                        let mut row =
                            FileRow::new(cs, btn_style, file_style, FileIcon::Folder, &node.name)
                                .ground(SurfaceGround::Canvas)
                                .indent(indent_px)
                                .content_inset(rctx.content_inset)
                                .state(state)
                                .id(ui.make_persistent_id(("fp_row", node.id, rctx.is_sticky)));
                        if let Some(c) = rctx.corner_override {
                            row = row.corner_override(c);
                        }
                        if q.is_empty() && has_subfolders {
                            row = row.chevron(node.expanded);
                        } else {
                            row = row.reserve_chevron(q.is_empty());
                        }
                        if forbidden {
                            let reason =
                                if cur_parent == Some(node.id) { "Current" } else { "Inside" };
                            row = row.trailing_meta(reason);
                        }
                        let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
                        if q.is_empty() && vrow.depth > 0 {
                            let spine_left = rctx.paint_rect.left() + rctx.content_inset;
                            paint_indent_guides(
                                ui.painter(),
                                cs,
                                file_style,
                                fp_guide_alpha,
                                spine_left,
                                rctx.paint_rect.top() - row_gap * 0.5,
                                rctx.paint_rect.bottom() + row_gap * 0.5,
                                vrow.depth,
                                |d| {
                                    vrow.ancestors
                                        .get(d)
                                        .is_some_and(|anc| fp_active_anc.contains(anc))
                                },
                            );
                        }
                        if out.chevron_clicked {
                            deferred_toggle = Some(node.id);
                        } else if !forbidden && out.resp.clicked() {
                            st.selected_dest = Some(node.id);
                            st.feedback = None;
                        }
                    },
                );
            });
            ui.painter().rect_stroke(
                slot,
                plate_cr,
                Stroke::new(1.0, cs.neutral.border_subtle()),
                StrokeKind::Outside,
            );
            if let Some(tid) = deferred_toggle {
                if let Some(f) = st.model.node_mut(tid) {
                    f.expanded = !f.expanded;
                }
            }

            vgap(ui, Space::S8);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S8);

            // Footer action bar
            ui.horizontal(|ui| {
                ui.set_width(w_in);
                let note = st.feedback.as_deref().unwrap_or("Invalid targets dimmed");
                paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, note, w_in - 148.0, 1);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    let dest_name = st
                        .selected_dest
                        .and_then(|id| st.model.node(id).map(|n| n.name.clone()));
                    let b_move = Button::primary(cs, "Move here")
                        .style(btn_style)
                        .tone(btn_style.primary.tone())
                        .size(ButtonSize::Compact)
                        .disabled(dest_name.is_none())
                        .id(ui.make_persistent_id("fp_move_btn"))
                        .show(ui);
                    if activated(&b_move) {
                        if let Some(dn) = dest_name {
                            st.feedback = Some(format!("Moved → {dn}"));
                        }
                    }
                    let b_can = Button::ghost(cs, "Cancel")
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .id(Id::unique("fp_cancel_btn"))
                        .show(ui);
                    if activated(&b_can) {
                        st.filter.clear();
                        st.feedback = Some("Cancelled".into());
                    }
                });
            });
        },
    );

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

// ---------------------------------------------------------------------------
// Component 3: Quick Open / Link Completion Palette (⌘K & [[)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct QuickOpenState {
    query: String,
    selected_idx: usize,
    picked: Option<String>,
}

impl Default for QuickOpenState {
    fn default() -> Self {
        Self { query: String::new(), selected_idx: 0, picked: None }
    }
}

pub fn show_quick_open(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    input_style: InputStyle, width: f32,
) {
    let state_id = Id::unique("design_lab_quick_open_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<QuickOpenState>(state_id).unwrap_or_default());

    let model = TreeModel::default_vault();
    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let card_fill = surface.card_fill(cs);

    surface_box(
        ui,
        cs,
        surface,
        width,
        Space::S12.pts(),
        surf_r,
        card_fill,
        cs.neutral.border(),
        |ui, w_in| {
            TextInput::new(cs, el, input_style, &mut st.query)
                .size(InputSize::Default)
                .ground(SurfaceGround::Canvas)
                .hint("Search notes, folders, or paths…")
                .leading(phosphor::SEARCH)
                .trailing_kbd(&["⌘", "K"])
                .clearable(true)
                .id(Id::unique("qo_query"))
                .show(ui, w_in);
            vgap(ui, Space::S8);

            let q = st.query.trim().to_lowercase();
            let matches: Vec<(&TreeNode, String)> = model
                .nodes
                .iter()
                .filter(|n| !n.is_folder())
                .map(|n| (n, model.breadcrumb(n.id)))
                .filter(|(n, crumb)| {
                    q.is_empty()
                        || n.name.to_lowercase().contains(&q)
                        || crumb.to_lowercase().contains(&q)
                })
                .take(4)
                .collect();

            if st.selected_idx >= matches.len().max(1) {
                st.selected_idx = 0;
            }

            ui.spacing_mut().item_spacing = vec2(0.0, file_style.row_gap.pts());
            if matches.is_empty() {
                paint_role(
                    ui,
                    cs,
                    TextRole::Caption,
                    Ink::Tertiary,
                    None,
                    "No matching files — press Create below",
                    w_in,
                    1,
                );
            } else {
                for (idx, (node, crumb)) in matches.iter().enumerate() {
                    let out = FileRow::new(cs, btn_style, file_style, node.icon, &node.name)
                        .ground(SurfaceGround::Canvas)
                        .subtitle(crumb)
                        .trailing_meta(node.updated)
                        .shared(node.shared)
                        .state(if st.selected_idx == idx {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .id(Id::unique(("qo_row", node.id)))
                        .show(ui, w_in);
                    if out.resp.clicked() {
                        st.selected_idx = idx;
                        st.picked = Some(format!("Opened {}", node.name));
                    }
                }
            }

            vgap(ui, Space::S8);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S8);

            ui.horizontal(|ui| {
                ui.set_width(w_in);
                let create_lbl = if q.is_empty() {
                    "Create new note in Work".to_string()
                } else {
                    format!("Create \"{}\" in Work", st.query.trim())
                };
                let b_cr = Button::ghost(cs, &create_lbl)
                    .style(btn_style)
                    .size(ButtonSize::Compact)
                    .icon(phosphor::FILE_PLUS)
                    .id(Id::unique("qo_create"))
                    .show(ui);
                if activated(&b_cr) {
                    st.picked = Some(create_lbl);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (role, hint) = match st.picked.as_deref() {
                        Some(msg) => (TextRole::Caption, msg),
                        None => (TextRole::Code, "↑↓ · ⏎"),
                    };
                    paint_role(ui, cs, role, Ink::Tertiary, None, hint, 150.0, 1);
                });
            });
        },
    );

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

// ---------------------------------------------------------------------------
// Component 4: Document Outline & Backlinks Tree (Editor Sidecar)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct OutlineState {
    collapsed: HashSet<usize>,
    active_heading: usize,
    backlinks_open: bool,
    active_backlink: Option<usize>,
}

impl Default for OutlineState {
    fn default() -> Self {
        Self {
            collapsed: HashSet::new(),
            active_heading: 1,
            backlinks_open: true,
            active_backlink: None,
        }
    }
}

pub fn show_document_outline(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, width: f32,
) {
    let state_id = Id::unique("design_lab_doc_outline_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<OutlineState>(state_id).unwrap_or_default());

    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let chrome_fill = cs.neutral.subtle_bg();
    let indent_step = file_style.tree_indent.pts();
    let row_gap = file_style.row_gap.pts();

    // (id, depth, parent_idx, has_children, label)
    let headings: &[(usize, usize, Option<usize>, bool, &str)] = &[
        (0, 0, None, true, "Desktop v2 Roadmap"),
        (1, 1, Some(0), true, "File Tree & Sidebar"),
        (2, 2, Some(1), false, "Focus & Multi-select"),
        (3, 2, Some(1), false, "Sticky Ancestor Headers"),
        (4, 1, Some(0), false, "Folder Home Grid"),
        (5, 1, Some(0), false, "Unified Settings"),
    ];

    surface_box(
        ui,
        cs,
        surface,
        width,
        Space::S12.pts(),
        surf_r,
        chrome_fill,
        cs.neutral.border_subtle(),
        |ui, w_in| {
            paint_role(
                ui,
                cs,
                TextRole::Caption,
                Ink::Tertiary,
                Some(Weight::Strong),
                "Outline",
                w_in,
                1,
            );
            vgap(ui, Space::S8);
            ui.spacing_mut().item_spacing = vec2(0.0, row_gap);

            let row_h = file_style.density.single_height();
            let rad = el.corner.control_radius(row_h.min(32.0));
            let outline_hovered = rect_hovered(ui.ctx(), ui.max_rect());
            let outline_guide_alpha = indent_guide_hover_alpha(
                ui.ctx(),
                ui.make_persistent_id("outline_tree_guides"),
                el,
                file_style,
                outline_hovered,
            );
            let mut active_outline_anc = HashSet::new();
            let mut walk = Some(st.active_heading);
            while let Some(i) = walk {
                active_outline_anc.insert(i);
                walk = headings.get(i).and_then(|h| h.2);
            }

            for &(idx, depth, parent, has_kids, title) in headings {
                // Skip if any ancestor is collapsed + collect ancestor chain
                let mut hidden = false;
                let mut anc_chain: Vec<usize> = Vec::with_capacity(depth);
                let mut cur_p = parent;
                while let Some(p) = cur_p {
                    if st.collapsed.contains(&p) {
                        hidden = true;
                        break;
                    }
                    anc_chain.push(p);
                    cur_p = headings[p].2;
                }
                if hidden {
                    continue;
                }
                anc_chain.reverse();

                let indent_px = depth as f32 * indent_step;
                let (rect, resp) = ui.allocate_exact_size(vec2(w_in, row_h), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let active = st.active_heading == idx;
                let expanded = !st.collapsed.contains(&idx);
                let chevron_rect = Rect::from_min_size(
                    pos2(rect.left() + Space::S8.pts() + indent_px - 2.0, rect.top()),
                    vec2(18.0, row_h),
                );
                let chev_clicked = has_kids
                    && resp.clicked()
                    && resp
                        .interact_pointer_pos()
                        .is_some_and(|p| chevron_rect.contains(p));
                if chev_clicked {
                    if expanded {
                        st.collapsed.insert(idx);
                    } else {
                        st.collapsed.remove(&idx);
                    }
                } else if resp.clicked() {
                    st.active_heading = idx;
                }

                // Background using shared SelectionChrome
                let (ink, meta_col) = if active {
                    let sc =
                        SelectionChrome::resolve_static(cs, el, SurfaceGround::Chrome, cs.accent());
                    sc.paint(ui.painter(), rect, rad);
                    (sc.text, sc.meta)
                } else {
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, rad, cs.neutral.ui_bg());
                    }
                    let ink =
                        if depth == 0 { cs.neutral.text_high() } else { cs.neutral.text_low() };
                    (ink, cs.muted_text)
                };

                // Indent guides using shared renderer (None / Hover / ActiveBranch / Always)
                if depth > 0 {
                    paint_indent_guides(
                        ui.painter(),
                        cs,
                        file_style,
                        outline_guide_alpha,
                        rect.left(),
                        rect.top() - row_gap * 0.5,
                        rect.bottom() + row_gap * 0.5,
                        depth,
                        |d| {
                            anc_chain
                                .get(d)
                                .is_some_and(|anc| active_outline_anc.contains(anc))
                        },
                    );
                }

                let mut x = rect.left() + Space::S8.pts() + indent_px;
                if has_kids {
                    paint_icon_centered(
                        ui.painter(),
                        pos2(x + 6.0, rect.center().y),
                        if expanded { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT },
                        10.5,
                        el.icon_style,
                        meta_col,
                    );
                }
                x += 16.0;
                paint_icon_centered(
                    ui.painter(),
                    pos2(x + 6.0, rect.center().y),
                    phosphor::HASH,
                    11.5,
                    el.icon_style,
                    meta_col,
                );
                x += 18.0;
                let (sh, m) = prepare_custom(
                    ui.ctx(),
                    title,
                    file_style.density.font_size(),
                    (file_style.density.font_size() + 5.0).round(),
                    if depth == 0 { Weight::Strong } else { Weight::Regular },
                    ink,
                    (rect.right() - 8.0 - x).max(24.0),
                    1,
                    false,
                    false,
                );
                paint_on_baseline(ui.painter(), sh, m, x, rect.center().y + m.ascender_h * 0.5);
            }

            vgap(ui, Space::S12);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S8);

            if collapsible_section_head(ui, cs, el, w_in, "BACKLINKS · 2", st.backlinks_open) {
                st.backlinks_open = !st.backlinks_open;
            }
            if st.backlinks_open {
                vgap(ui, Space::S4);
                let backlinks: &[(FileIcon, &str, &str)] = &[
                    (FileIcon::Note, "Focus Model.md", "Work › Architecture › Specs"),
                    (FileIcon::Note, "Q1 Retro.md", "Archive"),
                ];
                ui.spacing_mut().item_spacing = vec2(0.0, row_gap);
                for (i, &(icon, name, crumb)) in backlinks.iter().enumerate() {
                    let out = FileRow::new(cs, btn_style, file_style, icon, name)
                        .ground(SurfaceGround::Chrome)
                        .subtitle(crumb)
                        .state(if st.active_backlink == Some(i) {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .id(Id::unique(("out_bl", i)))
                        .show(ui, w_in);
                    if out.resp.clicked() {
                        st.active_backlink =
                            if st.active_backlink == Some(i) { None } else { Some(i) };
                    }
                }
            }
        },
    );

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

// ---------------------------------------------------------------------------
// Component 5: Shared With Me Tree (Pending banner + Owner-grouped folders)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SharedTreeState {
    pending_visible: bool,
    pending_status: Option<String>,
    alex_open: bool,
    sam_open: bool,
    selected: Option<usize>,
}

impl Default for SharedTreeState {
    fn default() -> Self {
        Self {
            pending_visible: true,
            pending_status: None,
            alex_open: true,
            sam_open: true,
            selected: Some(1),
        }
    }
}

pub fn show_shared_tree(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, width: f32,
) {
    let state_id = Id::unique("design_lab_shared_tree_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<SharedTreeState>(state_id).unwrap_or_default());

    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let chrome_fill = cs.neutral.subtle_bg();
    let card_fill = surface.card_fill(cs);
    let indent_step = file_style.tree_indent.pts();
    let row_gap = file_style.row_gap.pts();

    surface_box(
        ui,
        cs,
        surface,
        width,
        Space::S12.pts(),
        surf_r,
        chrome_fill,
        cs.neutral.border_subtle(),
        |ui, w_in| {
            // Pending Share card at top of Shared pane
            if st.pending_visible {
                let inner_r = (surf_r - 2.0).max(4.0);
                surface_box(
                    ui,
                    cs,
                    surface,
                    w_in,
                    Space::S12.pts(),
                    inner_r,
                    card_fill,
                    cs.neutral.border_subtle(),
                    |ui, pw| {
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Accent,
                            Some(Weight::Strong),
                            "Pending share · @alex",
                            pw,
                            1,
                        );
                        vgap(ui, Space::S4);
                        FileRow::new(
                            cs,
                            btn_style,
                            file_style,
                            FileIcon::Folder,
                            "Q3 Design Review",
                        )
                        .ground(SurfaceGround::Canvas)
                        .trailing_meta("Write")
                        .interactive(false)
                        .id(Id::unique("sh_pend_hdr"))
                        .show(ui, pw);
                        vgap(ui, Space::S8);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                            let b_acc = Button::primary(cs, "Accept")
                                .style(btn_style)
                                .tone(btn_style.primary.tone())
                                .size(ButtonSize::Compact)
                                .id(ui.make_persistent_id("sh_pend_accept"))
                                .show(ui);
                            if activated(&b_acc) {
                                st.pending_visible = false;
                                st.pending_status = Some("Accepted Q3 Design Review".into());
                            }
                            let b_dis = Button::ghost(cs, "Reject")
                                .style(btn_style)
                                .size(ButtonSize::Compact)
                                .id(Id::unique("sh_pend_reject"))
                                .show(ui);
                            if activated(&b_dis) {
                                st.pending_visible = false;
                                st.pending_status = Some("Rejected share invite".into());
                            }
                        });
                    },
                );
                vgap(ui, Space::S12);
            } else if let Some(msg) = st.pending_status.clone() {
                ui.horizontal(|ui| {
                    ui.set_width(w_in);
                    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &msg, w_in - 70.0, 1);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let b_rst = Button::ghost(cs, "Undo")
                            .style(btn_style)
                            .size(ButtonSize::Compact)
                            .id(Id::unique("sh_pend_undo"))
                            .show(ui);
                        if activated(&b_rst) {
                            st.pending_visible = true;
                            st.pending_status = None;
                        }
                    });
                });
                vgap(ui, Space::S8);
            }

            // Owner group 1: @alex
            if collapsible_section_head(ui, cs, el, w_in, "@alex · WRITE", st.alex_open) {
                st.alex_open = !st.alex_open;
            }
            if st.alex_open {
                let sh_hovered = rect_hovered(ui.ctx(), ui.max_rect());
                let sh_guide_alpha = indent_guide_hover_alpha(
                    ui.ctx(),
                    ui.make_persistent_id("shared_tree_guides"),
                    el,
                    file_style,
                    sh_hovered,
                );
                let alex_active = matches!(st.selected, Some(0 | 1 | 2));
                ui.spacing_mut().item_spacing = vec2(0.0, row_gap);
                let items: &[(usize, usize, FileIcon, &str, bool)] = &[
                    (0, 0, FileIcon::Folder, "Specs", true),
                    (1, 1, FileIcon::Pdf, "Sync Protocol.pdf", false),
                    (2, 1, FileIcon::Note, "API Contract.md", false),
                ];
                for &(idx, depth, icon, name, is_dir) in items {
                    let mut row = FileRow::new(cs, btn_style, file_style, icon, name)
                        .ground(SurfaceGround::Chrome)
                        .indent(depth as f32 * indent_step)
                        .state(if st.selected == Some(idx) {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .id(ui.make_persistent_id(("sh_alex", idx)));
                    row = if is_dir { row.chevron(true) } else { row.reserve_chevron(true) };
                    let out = row.show(ui, w_in);
                    if depth > 0 {
                        let r = out.resp.rect;
                        paint_indent_guides(
                            ui.painter(),
                            cs,
                            file_style,
                            sh_guide_alpha,
                            r.left(),
                            r.top() - row_gap * 0.5,
                            r.bottom() + row_gap * 0.5,
                            depth,
                            |_| alex_active,
                        );
                    }
                    if out.resp.clicked() {
                        st.selected = Some(idx);
                    }
                }
            }

            vgap(ui, Space::S8);

            // Owner group 2: @sam
            if collapsible_section_head(ui, cs, el, w_in, "@sam · READ ONLY", st.sam_open) {
                st.sam_open = !st.sam_open;
            }
            if st.sam_open {
                ui.spacing_mut().item_spacing = vec2(0.0, row_gap);
                let out =
                    FileRow::new(cs, btn_style, file_style, FileIcon::Drawing, "Brand Kit.draw")
                        .ground(SurfaceGround::Chrome)
                        .reserve_chevron(true)
                        .trailing_meta("Read")
                        .state(if st.selected == Some(3) {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .id(Id::unique("sh_sam_0"))
                        .show(ui, w_in);
                if out.resp.clicked() {
                    st.selected = Some(3);
                }
            }
        },
    );

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_model_guards_cycles_and_computes_shift_ranges() {
        let mut model = TreeModel::default_vault();
        // Work (1) -> Architecture (2) -> Specs (3)
        assert!(model.is_descendant(3, 1));
        assert!(model.is_descendant(3, 2));
        assert!(!model.is_descendant(1, 3));

        // Cannot move a folder into itself or its descendant
        assert!(!model.can_move_to(&[2], Some(2)));
        assert!(!model.can_move_to(&[2], Some(3)));
        // Moving Roadmap (10, parent=2) into Archive (6) succeeds and expands Archive
        assert!(model.can_move_to(&[10], Some(6)));
        assert_eq!(model.move_items(&[10], Some(6)), 1);
        assert_eq!(model.node(10).unwrap().parent, Some(6));

        // Shift range spans visible rows inclusively in either direction
        let visible = model.visible_rows(false);
        let a = visible[1].id;
        let b = visible[4].id;
        let forward = shift_range(&visible, a, b);
        let reverse = shift_range(&visible, b, a);
        assert_eq!(forward.len(), 4);
        assert_eq!(forward, reverse);
    }
}
