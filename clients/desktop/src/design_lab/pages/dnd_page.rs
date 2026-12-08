//! Drag & Drop workbench (`LabPage::DragDrop`).
//!
//! A live cross-view Lockbook mini-app exercising the shared [`kit::dnd`]
//! engine across every surface:
//! - File Tree → File Tree (reparent, insertion rail, cycle guard, multi-select
//!   decks, and spring-loaded collapsed folders);
//! - File Tree or Tab → Pinned section (pin & reorder);
//! - File Tree → Tab bar / Workspace (open in workspace);
//! - File Tree → Folder View cards (move directly into a folder tile);
//! - Tab bar live-displacement reordering;
//! - Formatting toolbar style pills → individual words in Note View.

use std::collections::{HashMap, HashSet};

use egui::{CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{captioned, option_list, section_head};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, SurfaceGround, activated};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::controls::{ControlStyle, Ctl, segmented};
use crate::design_lab::kit::dnd::{
    CancelMotion, DndStyle, DragController, DragGlowStyle, DragPayload, DragPreviewStyle,
    DropAction, DropTargetStyle, DropZoneHit, OriginSlotStyle, WordStyleKind, paint_dashed_rect,
    paint_drag_preview_card, paint_drop_container, paint_insertion_rail, paint_origin_slot,
    paint_spring_progress, row_drop_zone, tab_reorder_offset,
};
use crate::design_lab::kit::elements::{DesignElements, paint_icon_centered};
use crate::design_lab::kit::file_icons::FileIcon;
use crate::design_lab::kit::file_row::{FileStyle, paint_vault_icon};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::{hairline, surface_box};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

// ---------------------------------------------------------------------------
// Demo data model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct DndNode {
    id: u32,
    parent: Option<u32>,
    icon: FileIcon,
    name: String,
}

impl DndNode {
    fn is_folder(&self) -> bool {
        self.icon == FileIcon::Folder
    }
}

#[derive(Clone, Debug)]
struct DndSnapshot {
    nodes: Vec<DndNode>,
    pinned: Vec<u32>,
    tabs: Vec<u32>,
    active_tab: u32,
    word_styles: HashMap<usize, WordStyleKind>,
}

#[derive(Clone, Debug)]
struct DndDemoState {
    nodes: Vec<DndNode>,
    expanded: HashSet<u32>,
    selected: HashSet<u32>,
    pinned: Vec<u32>,
    tabs: Vec<u32>,
    active_tab: u32,
    /// `0` = Folder View, `1` = Note View (with draggable style chips).
    workspace_mode: usize,
    /// Folder currently inspected in Folder View (`None` = root).
    folder_view_root: Option<u32>,
    word_styles: HashMap<usize, WordStyleKind>,
    drag: DragController,
    undo_stack: Vec<DndSnapshot>,
    status_note: String,
}

impl Default for DndDemoState {
    fn default() -> Self {
        let nodes = vec![
            DndNode { id: 1, parent: None, icon: FileIcon::Folder, name: "Product".into() },
            DndNode {
                id: 2,
                parent: Some(1),
                icon: FileIcon::Folder,
                name: "Design System".into(),
            },
            DndNode {
                id: 3,
                parent: Some(2),
                icon: FileIcon::Note,
                name: "Drag & Drop.md".into(),
            },
            DndNode {
                id: 4,
                parent: Some(2),
                icon: FileIcon::Note,
                name: "Paper Motion.md".into(),
            },
            DndNode { id: 5, parent: Some(2), icon: FileIcon::Drawing, name: "Drop Zones.svg".into() },
            DndNode { id: 6, parent: Some(1), icon: FileIcon::Note, name: "Roadmap Q3.md".into() },
            DndNode { id: 7, parent: None, icon: FileIcon::Folder, name: "Archive".into() },
            DndNode { id: 8, parent: Some(7), icon: FileIcon::Note, name: "Q2 Retro.md".into() },
            DndNode { id: 9, parent: Some(7), icon: FileIcon::Image, name: "Wireframes.png".into() },
            DndNode { id: 10, parent: None, icon: FileIcon::Note, name: "Journal 2026.md".into() },
        ];
        // Leave `Archive` (7) collapsed so users can feel spring-loaded folder expansion
        let expanded = HashSet::from([1, 2]);
        let selected = HashSet::from([3]);
        let mut word_styles = HashMap::new();
        word_styles.insert(4, WordStyleKind::Bold);
        word_styles.insert(10, WordStyleKind::Highlight);
        word_styles.insert(19, WordStyleKind::Code);
        Self {
            nodes,
            expanded,
            selected,
            pinned: vec![6, 10],
            tabs: vec![3, 4, 6],
            active_tab: 3,
            workspace_mode: 0,
            folder_view_root: Some(1),
            word_styles,
            drag: DragController::default(),
            undo_stack: Vec::new(),
            status_note:
                "Drag files across views, hover Archive to spring-load open, or drag styles onto words in Note View."
                    .into(),
        }
    }
}

impl DndDemoState {
    fn snapshot(&self) -> DndSnapshot {
        DndSnapshot {
            nodes: self.nodes.clone(),
            pinned: self.pinned.clone(),
            tabs: self.tabs.clone(),
            active_tab: self.active_tab,
            word_styles: self.word_styles.clone(),
        }
    }

    fn push_undo(&mut self) {
        let snap = self.snapshot();
        self.undo_stack.push(snap);
        if self.undo_stack.len() > 24 {
            self.undo_stack.remove(0);
        }
    }

    fn undo(&mut self) {
        if let Some(snap) = self.undo_stack.pop() {
            self.nodes = snap.nodes;
            self.pinned = snap.pinned;
            self.tabs = snap.tabs;
            self.active_tab = snap.active_tab;
            self.word_styles = snap.word_styles;
            self.status_note = "Undid last drag action.".into();
        }
    }

    fn node(&self, id: u32) -> Option<&DndNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    fn node_name(&self, id: u32) -> String {
        self.node(id).map(|n| n.name.clone()).unwrap_or_default()
    }

    fn is_descendant(&self, candidate: u32, ancestor: u32) -> bool {
        let mut cur = self.node(candidate).and_then(|n| n.parent);
        let mut guard = 0;
        while let Some(pid) = cur {
            if pid == ancestor {
                return true;
            }
            cur = self.node(pid).and_then(|n| n.parent);
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        false
    }

    fn can_move_into(&self, ids: &[u32], target_folder: Option<u32>) -> Result<(), &'static str> {
        for &id in ids {
            if let Some(tf) = target_folder {
                if id == tf {
                    return Err("Can't move into itself");
                }
                if self.is_descendant(tf, id) {
                    return Err("Can't move into descendant");
                }
            }
        }
        Ok(())
    }

    fn move_files_into(&mut self, ids: &[u32], target_folder: Option<u32>) {
        if self.can_move_into(ids, target_folder).is_err() {
            return;
        }
        self.push_undo();
        for node in &mut self.nodes {
            if ids.contains(&node.id) {
                node.parent = target_folder;
            }
        }
        if let Some(tf) = target_folder {
            self.expanded.insert(tf);
            let fname = self.node_name(tf);
            self.status_note = if ids.len() == 1 {
                format!("Moved \"{}\" → {fname}", self.node_name(ids[0]))
            } else {
                format!("Moved {} items → {fname}", ids.len())
            };
        } else {
            self.status_note = format!("Moved {} item(s) → Vault root", ids.len());
        }
    }

    fn reorder_file_relative(&mut self, ids: &[u32], anchor_id: u32, after: bool) {
        let anchor_parent = self.node(anchor_id).and_then(|n| n.parent);
        if self.can_move_into(ids, anchor_parent).is_err() || ids.contains(&anchor_id) {
            return;
        }
        self.push_undo();
        let mut moved = Vec::new();
        self.nodes.retain(|n| {
            if ids.contains(&n.id) {
                let mut cloned = n.clone();
                cloned.parent = anchor_parent;
                moved.push(cloned);
                false
            } else {
                true
            }
        });
        let pos = self
            .nodes
            .iter()
            .position(|n| n.id == anchor_id)
            .map(|p| if after { p + 1 } else { p })
            .unwrap_or(self.nodes.len());
        for (i, item) in moved.into_iter().enumerate() {
            self.nodes.insert(pos + i, item);
        }
        let target_label = anchor_parent
            .map(|p| self.node_name(p))
            .unwrap_or_else(|| "Vault root".into());
        self.status_note = format!("Reordered {} item(s) inside {target_label}", ids.len());
    }

    fn pin_files(&mut self, ids: &[u32]) {
        self.push_undo();
        let mut added = 0usize;
        for &id in ids {
            if !self.pinned.contains(&id) {
                self.pinned.push(id);
                added += 1;
            }
        }
        self.status_note = if added == 0 {
            "Already pinned.".into()
        } else if ids.len() == 1 {
            format!("Pinned \"{}\"", self.node_name(ids[0]))
        } else {
            format!("Pinned {added} item(s)")
        };
    }

    fn open_file_in_workspace(&mut self, id: u32) {
        if let Some(node) = self.node(id).cloned() {
            if node.is_folder() {
                self.folder_view_root = Some(id);
                self.workspace_mode = 0;
                self.status_note = format!("Opened folder \"{}\" in Folder View", node.name);
            } else {
                self.push_undo();
                if !self.tabs.contains(&id) {
                    self.tabs.push(id);
                }
                self.active_tab = id;
                self.workspace_mode = 1;
                self.status_note = format!("Opened \"{}\" in Workspace", node.name);
            }
        }
    }

    fn flat_tree(&self) -> Vec<(u32, usize)> {
        fn walk(
            nodes: &[DndNode], expanded: &HashSet<u32>, parent: Option<u32>, depth: usize,
            out: &mut Vec<(u32, usize)>,
        ) {
            for n in nodes.iter().filter(|n| n.parent == parent) {
                out.push((n.id, depth));
                if n.is_folder() && expanded.contains(&n.id) {
                    walk(nodes, expanded, Some(n.id), depth + 1, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.nodes, &self.expanded, None, 0, &mut out);
        out
    }
}

// ---------------------------------------------------------------------------
// Page entry
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, input_style: crate::design_lab::kit::input::InputStyle,
    ctrl_style: ControlStyle, _file_style: FileStyle, dnd: &mut DndStyle, left_x: f32, col_w: f32,
) {
    let el = btn_style.elements;
    let c = Ctl::new(cs, btn_style, input_style, ctrl_style);
    let prose_w =
        (measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false)
            * 65.0)
            .min(col_w);

    paint_role(
        ui,
        cs,
        TextRole::Display,
        Ink::Primary,
        Some(Weight::Strong),
        "Drag & Drop",
        col_w,
        2,
    );
    vgap(ui, Space::S12);
    let intro = "Dragging should feel like lifting a sheet above the desk without blinding where it lands. The same typed drag engine carries files, tabs, pins, and formatting chips across every view.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, prose_w, 5);

    vgap(ui, Space::S24);
    show_options(ui, cs, el, dnd, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · CROSS-VIEW WORKBENCH",
        "Drag files into folders, Pinned, tabs, or Folder View — or drag styles onto words in Note View",
    );
    show_workbench(ui, &c, *dnd, col_w);
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

fn show_options(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, dnd: &mut DndStyle, col_w: f32,
) {
    let card_h = 88.0;
    let sample_payload = DragPayload::Files {
        ids: vec![1, 2],
        primary_name: "Roadmap.md".into(),
        primary_icon: FileIcon::Note,
    };

    option_list(ui, cs, el, col_w, |ui, list| {
        let cur_glow = dnd.glow;
        list.choice(
            ui,
            "Drag preview",
            "What travels with the pointer",
            card_h,
            &mut dnd.preview,
            &captioned(DragPreviewStyle::ALL, DragPreviewStyle::label),
            |ui, card, mode| {
                let sample_style = DndStyle { preview: mode, glow: cur_glow, ..*dnd };
                let r = card.preview_rect;
                let inner_w = match mode {
                    DragPreviewStyle::MinimalChip => 134.0,
                    DragPreviewStyle::CompactPill => 144.0,
                    DragPreviewStyle::LiftedCard => 148.0,
                };
                let mut inner = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_center_size(r.center(), vec2(inner_w, 36.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                paint_drag_preview_card(
                    &mut inner,
                    cs,
                    el,
                    sample_style,
                    &sample_payload,
                    None,
                    1.0,
                    1.0,
                );
                false
            },
        );

        let cur_preview = dnd.preview;
        list.choice(
            ui,
            "Drag glow",
            "Hover glow & target spotlight",
            card_h,
            &mut dnd.glow,
            &captioned(DragGlowStyle::ALL, DragGlowStyle::label),
            |ui, card, mode| {
                let r = card.preview_rect;
                if mode.spotlights_eligible_zones() {
                    let zone = Rect::from_center_size(r.center(), vec2((r.width() - 18.0).max(80.0), 46.0));
                    paint_dashed_rect(
                        ui.painter(),
                        zone,
                        6.0,
                        Stroke::new(1.0, cs.accent().border_subtle()),
                    );
                }
                let sample_style = DndStyle { preview: cur_preview, glow: mode, ..*dnd };
                let small_payload = DragPayload::Files {
                    ids: vec![1],
                    primary_name: "Sync.md".into(),
                    primary_icon: FileIcon::Note,
                };
                let mut inner = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_center_size(r.center(), vec2(96.0, 36.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                paint_drag_preview_card(
                    &mut inner,
                    cs,
                    el,
                    sample_style,
                    &small_payload,
                    None,
                    1.0,
                    1.0,
                );
                false
            },
        );

        list.choice(
            ui,
            "Drop target",
            "How a hovered target reacts",
            card_h,
            &mut dnd.target,
            &captioned(DropTargetStyle::ALL, DropTargetStyle::label),
            |ui, card, mode| {
                let r = card.preview_rect;
                let target_r =
                    Rect::from_center_size(r.center(), vec2((r.width() - 22.0).max(74.0), 34.0));
                let sample = DndStyle { target: mode, ..*dnd };
                paint_drop_container(
                    ui.painter(),
                    target_r,
                    6.0,
                    cs,
                    el,
                    sample,
                    true,
                    true,
                    true,
                );
                let mut tui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(target_r)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                paint_vault_icon(
                    &mut tui,
                    pos2(target_r.left() + 16.0, target_r.center().y),
                    15.0,
                    FileIcon::Folder,
                    el,
                    cs,
                    false,
                    None,
                );
                let bar = Rect::from_min_size(
                    pos2(target_r.left() + 29.0, target_r.center().y - 2.5),
                    vec2((target_r.width() - 42.0).max(24.0), 5.0),
                );
                ui.painter()
                    .rect_filled(bar, 2.5, cs.neutral.text_high().gamma_multiply(0.55));
                false
            },
        );

        list.choice(
            ui,
            "Origin slot",
            "What stays behind at source",
            card_h,
            &mut dnd.origin,
            &captioned(OriginSlotStyle::ALL, OriginSlotStyle::label),
            |ui, card, mode| {
                let r = card.preview_rect;
                let slot = Rect::from_center_size(r.center(), vec2((r.width() - 28.0).max(76.0), 26.0));
                paint_origin_slot(ui.painter(), slot, 5.0, cs, mode);
                let text_alpha = match mode {
                    OriginSlotStyle::Ghost => 0.36,
                    OriginSlotStyle::DashedWell => 0.22,
                    OriginSlotStyle::KeepFull => 1.0,
                };
                let dot = pos2(slot.left() + 12.0, slot.center().y);
                ui.painter()
                    .circle_filled(dot, 3.0, cs.accent().solid().gamma_multiply(text_alpha));
                let bar = Rect::from_min_size(
                    pos2(slot.left() + 22.0, slot.center().y - 2.5),
                    vec2((slot.width() - 34.0).max(24.0), 5.0),
                );
                ui.painter()
                    .rect_filled(bar, 2.5, cs.neutral.text_high().gamma_multiply(0.65 * text_alpha));
                false
            },
        );

        list.choice(
            ui,
            "Cancel motion",
            "Hover to preview cancel",
            card_h,
            &mut dnd.cancel,
            &captioned(CancelMotion::ALL, CancelMotion::label),
            |ui, card, mode| {
                let r = card.preview_rect;
                let stage = Rect::from_center_size(r.center(), vec2((r.width() - 24.0).max(90.0), 44.0));
                ui.painter().rect_filled(stage, 5.0, cs.neutral.app_bg());
                ui.painter().rect_stroke(
                    stage,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                let origin = Rect::from_min_size(pos2(stage.left() + 8.0, stage.top() + 11.0), vec2(32.0, 14.0));
                paint_dashed_rect(
                    ui.painter(),
                    origin,
                    3.5,
                    Stroke::new(1.0, cs.neutral.border()),
                );
                let (pill_center, alpha) = if card.hovered {
                    ui.ctx().request_repaint();
                    let now = ui.ctx().input(|i| i.time);
                    let phase = (now % 1.35) as f32;
                    let start = pos2(stage.right() - 28.0, stage.center().y - 2.0);
                    if phase < 0.35 {
                        (start, 1.0)
                    } else if phase < 0.85 {
                        let u = ((phase - 0.35) / 0.50).clamp(0.0, 1.0);
                        match mode {
                            CancelMotion::ReturnFlight => {
                                let e = 1.0 - (1.0 - u).powi(4);
                                let end = origin.center();
                                (
                                    pos2(start.x + (end.x - start.x) * e, start.y + (end.y - start.y) * e),
                                    1.0 - 0.3 * e,
                                )
                            }
                            CancelMotion::PaperDrop => {
                                let (a, dy) = crate::design_lab::kit::elements::RevealStyle::Paper
                                    .exit_sample(u, 14.0);
                                (pos2(start.x, start.y + dy), a)
                            }
                        }
                    } else {
                        (start, 0.0)
                    }
                } else {
                    (pos2(stage.right() - 28.0, stage.center().y), 1.0)
                };
                if alpha > 0.01 {
                    let clip = ui.painter().with_clip_rect(stage.shrink(1.0));
                    let pr = Rect::from_center_size(pill_center, vec2(36.0, 16.0));
                    clip.rect_filled(pr, 4.0, cs.accent().solid().gamma_multiply(alpha));
                }
                false
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 01 · Interactive Cross-View Lockbook Workbench
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum PendingDrop {
    TreeInto(u32),
    TreeRelative { anchor_id: u32, after: bool },
    PinFiles,
    ReorderPin(usize),
    OpenWorkspace,
    ReorderTab(usize),
    ApplyStyle { word_idx: usize, kind: WordStyleKind },
}

fn show_workbench(ui: &mut Ui, c: &Ctl, dnd: DndStyle, col_w: f32) {
    let cs = c.cs;
    let el = c.el();
    let ctx = ui.ctx().clone();
    let state_id = ui.make_persistent_id("design_lab_dnd_workbench_state_v1");
    let mut st = ctx.data(|d| d.get_temp::<DndDemoState>(state_id).unwrap_or_default());

    st.drag.begin_frame(&ctx, dnd);
    let dragging = st.drag.is_dragging();
    let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
    let active_payload = st.drag.active.as_ref().map(|a| a.payload.clone());

    let mut drop_candidate: Option<PendingDrop> = None;
    let mut hovered_collapsed_folder: Option<(u32, Rect)> = None;

    let sidebar_w = 236.0;
    let gap = Space::S12.pts();
    let ws_w = (col_w - sidebar_w - gap).max(320.0);
    let rad = el.corner.surface_radius();
    let card_fill = el.surface.card_fill(cs);

    // Pre-step spring-loaded folder timer on hover if we know last frame's target
    let now = ctx.input(|i| i.time);

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // ===================================================================
        // LEFT: Sidebar (Pinned drop zone + Hierarchical File Tree)
        // ===================================================================
        ui.vertical(|ui| {
            ui.set_width(sidebar_w);
            surface_box(
                ui,
                cs,
                el.surface,
                sidebar_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    // --- PINNED SECTION (Drop zone for Files, Tabs, & Pin reorder) ---
                    let can_accept_pin = matches!(
                        &active_payload,
                        Some(DragPayload::Files { .. } | DragPayload::Tab { .. } | DragPayload::Pin { .. })
                    );
                    let pin_start_y = ui.cursor().top();

                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_icon_centered(
                            ui.painter(),
                            pos2(ui.cursor().left() + 7.0, ui.cursor().top() + 8.0),
                            phosphor::PUSH_PIN,
                            11.5,
                            el.icon_style,
                            cs.muted_text,
                        );
                        ui.add_space(16.0);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Tertiary,
                            Some(Weight::Strong),
                            "PINNED",
                            80.0,
                            1,
                        );
                    });
                    vgap(ui, Space::S4);

                    let mut unpin_id = None;
                    let pins_snapshot = st.pinned.clone();
                    let mut pin_drop_idx: Option<usize> = None;

                    for (p_idx, &fid) in pins_snapshot.iter().enumerate() {
                        let Some(node) = st.node(fid).cloned() else { continue };
                        let (row_r, resp) = ui.allocate_exact_size(vec2(w_in, 26.0), Sense::click_and_drag());
                        let is_origin = matches!(&active_payload, Some(DragPayload::Pin { file_id, .. }) if *file_id == fid);
                        if resp.hovered() && !dragging {
                            ui.ctx().set_cursor_icon(CursorIcon::Grab);
                        }
                        if resp.is_pointer_button_down_on() && st.drag.pending.is_none() && !dragging {
                            if let Some(p) = pointer {
                                st.drag.arm(
                                    p,
                                    row_r,
                                    DragPayload::Pin {
                                        file_id: fid,
                                        name: node.name.clone(),
                                        icon: node.icon,
                                    },
                                );
                            }
                        }
                        if resp.clicked() && !dragging {
                            st.open_file_in_workspace(fid);
                        }

                        if is_origin {
                            paint_origin_slot(ui.painter(), row_r, 5.0, cs, dnd.origin);
                        } else if resp.hovered() && !dragging {
                            ui.painter().rect_filled(row_r, 5.0, cs.neutral.ui_bg());
                        }
                        let alpha = if is_origin {
                            match dnd.origin {
                                OriginSlotStyle::Ghost => 0.38,
                                OriginSlotStyle::DashedWell => 0.18,
                                OriginSlotStyle::KeepFull => 1.0,
                            }
                        } else {
                            1.0
                        };
                        let mut rui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(row_r)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        if alpha < 0.999 {
                            rui.multiply_opacity(alpha);
                        }
                        paint_vault_icon(
                            &mut rui,
                            pos2(row_r.left() + 14.0, row_r.center().y),
                            14.0,
                            node.icon,
                            el,
                            cs,
                            false,
                            None,
                        );
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            &node.name,
                            12.5,
                            16.0,
                            Weight::Regular,
                            cs.neutral.text_high().gamma_multiply(alpha),
                            (w_in - 48.0).max(60.0),
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(
                            rui.painter(),
                            sh,
                            m,
                            row_r.left() + 26.0,
                            row_r.center().y + m.ascender_h * 0.5,
                        );

                        // Subtle unpin X on hover
                        if resp.hovered() && !dragging {
                            let xr = Rect::from_center_size(
                                pos2(row_r.right() - 12.0, row_r.center().y),
                                vec2(18.0, 18.0),
                            );
                            let xresp = ui.interact(xr, Id::unique(("dnd_unpin", fid)), Sense::click());
                            paint_icon_centered(
                                ui.painter(),
                                xr.center(),
                                phosphor::X,
                                10.5,
                                el.icon_style,
                                if xresp.hovered() { cs.neutral.text_high() } else { cs.muted_text },
                            );
                            if xresp.clicked() {
                                unpin_id = Some(fid);
                            }
                        }

                        // Pin reorder insertion rail
                        if matches!(&active_payload, Some(DragPayload::Pin { .. })) {
                            if let Some(p) = pointer {
                                if row_r.contains(p) {
                                    let after = p.y > row_r.center().y;
                                    let y = if after { row_r.bottom() } else { row_r.top() };
                                    paint_insertion_rail(ui.painter(), row_r.left() + 4.0, row_r.right() - 4.0, y, cs);
                                    pin_drop_idx = Some(if after { p_idx + 1 } else { p_idx });
                                }
                            }
                        }
                    }

                    if let Some(fid) = unpin_id {
                        st.push_undo();
                        st.pinned.retain(|&id| id != fid);
                        st.status_note = format!("Unpinned \"{}\"", st.node_name(fid));
                    }

                    if st.pinned.is_empty() {
                        let (er, _) = ui.allocate_exact_size(vec2(w_in, 26.0), Sense::hover());
                        paint_dashed_rect(
                            ui.painter(),
                            er,
                            5.0,
                            Stroke::new(1.0, cs.neutral.border_subtle()),
                        );
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            "Drop files or tabs here",
                            11.5,
                            16.0,
                            Weight::Regular,
                            cs.muted_text,
                            w_in - 16.0,
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(
                            ui.painter(),
                            sh,
                            m,
                            er.center().x - m.box_rect.width() * 0.5,
                            er.center().y + m.ascender_h * 0.5,
                        );
                    }

                    let pin_zone_rect = Rect::from_min_max(
                        pos2(ui.min_rect().left() - 4.0, pin_start_y - 4.0),
                        pos2(ui.min_rect().left() + w_in + 4.0, ui.cursor().top() + 4.0),
                    );
                    let pin_hovered =
                        can_accept_pin && pointer.is_some_and(|p| pin_zone_rect.contains(p));
                    if pin_hovered {
                        if let Some(idx) = pin_drop_idx {
                            st.drag.set_hovered_action(DropAction::Reorder);
                            drop_candidate = Some(PendingDrop::ReorderPin(idx));
                        } else if !matches!(&active_payload, Some(DragPayload::Pin { .. })) {
                            st.drag.set_hovered_action(DropAction::Pin);
                            drop_candidate = Some(PendingDrop::PinFiles);
                        }
                    }
                    if can_accept_pin {
                        paint_drop_container(
                            ui.painter(),
                            pin_zone_rect,
                            6.0,
                            cs,
                            el,
                            dnd,
                            true,
                            pin_hovered && pin_drop_idx.is_none(),
                            true,
                        );
                    }

                    vgap(ui, Space::S12);
                    hairline(ui, cs, w_in);
                    vgap(ui, Space::S12);

                    // --- FILE TREE (Drag source + hierarchical Move / Reorder target) ---
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Tertiary,
                            Some(Weight::Strong),
                            "FILES · ⌘-click multi",
                            w_in,
                            1,
                        );
                    });
                    vgap(ui, Space::S4);

                    let flat = st.flat_tree();
                    let can_drop_tree = matches!(&active_payload, Some(DragPayload::Files { .. }));
                    let dragged_ids: Vec<u32> = match &active_payload {
                        Some(DragPayload::Files { ids, .. }) => ids.clone(),
                        _ => Vec::new(),
                    };

                    for (fid, depth) in flat {
                        let Some(node) = st.node(fid).cloned() else { continue };
                        let (row_r, resp) = ui.allocate_exact_size(vec2(w_in, 26.0), Sense::click_and_drag());
                        let indent = depth as f32 * 14.0;
                        let is_selected = st.selected.contains(&fid);
                        let is_origin = can_drop_tree && dragged_ids.contains(&fid);

                        if resp.hovered() && !dragging {
                            ui.ctx().set_cursor_icon(CursorIcon::Grab);
                        }
                        if resp.clicked() && !dragging {
                            let cmd = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
                            if cmd {
                                if !st.selected.remove(&fid) {
                                    st.selected.insert(fid);
                                }
                            } else {
                                st.selected.clear();
                                st.selected.insert(fid);
                                if node.is_folder() {
                                    if !st.expanded.remove(&fid) {
                                        st.expanded.insert(fid);
                                    }
                                    st.folder_view_root = Some(fid);
                                } else {
                                    st.open_file_in_workspace(fid);
                                }
                            }
                        }

                        if resp.is_pointer_button_down_on() && st.drag.pending.is_none() && !dragging {
                            if let Some(p) = pointer {
                                let ids = if st.selected.contains(&fid) && st.selected.len() > 1 {
                                    let mut v: Vec<u32> = st.selected.iter().copied().collect();
                                    v.sort_unstable();
                                    v
                                } else {
                                    vec![fid]
                                };
                                st.drag.arm(
                                    p,
                                    row_r,
                                    DragPayload::Files {
                                        ids,
                                        primary_name: node.name.clone(),
                                        primary_icon: node.icon,
                                    },
                                );
                            }
                        }

                        // Background: origin slot, selection plate, or hover wash
                        if is_origin {
                            paint_origin_slot(ui.painter(), row_r, 5.0, cs, dnd.origin);
                        } else if is_selected {
                            ui.painter().rect_filled(row_r, 5.0, cs.accent().ui_bg());
                        } else if resp.hovered() && !dragging {
                            ui.painter().rect_filled(row_r, 5.0, cs.neutral.ui_bg());
                        }

                        let alpha = if is_origin {
                            match dnd.origin {
                                OriginSlotStyle::Ghost => 0.36,
                                OriginSlotStyle::DashedWell => 0.16,
                                OriginSlotStyle::KeepFull => 1.0,
                            }
                        } else {
                            1.0
                        };

                        let mut rui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(row_r)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        if alpha < 0.999 {
                            rui.multiply_opacity(alpha);
                        }

                        // Chevron for folders
                        let base_x = row_r.left() + 6.0 + indent;
                        if node.is_folder() {
                            let caret = if st.expanded.contains(&fid) {
                                phosphor::CARET_DOWN
                            } else {
                                phosphor::CARET_RIGHT
                            };
                            paint_icon_centered(
                                rui.painter(),
                                pos2(base_x + 5.0, row_r.center().y),
                                caret,
                                9.5,
                                el.icon_style,
                                cs.muted_text.gamma_multiply(alpha),
                            );
                        }
                        paint_vault_icon(
                            &mut rui,
                            pos2(base_x + 19.0, row_r.center().y),
                            14.5,
                            node.icon,
                            el,
                            cs,
                            false,
                            None,
                        );
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            &node.name,
                            12.5,
                            16.0,
                            if node.is_folder() { Weight::Strong } else { Weight::Regular },
                            cs.neutral.text_high().gamma_multiply(alpha),
                            (row_r.right() - (base_x + 30.0) - 6.0).max(40.0),
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(
                            rui.painter(),
                            sh,
                            m,
                            base_x + 30.0,
                            row_r.center().y + m.ascender_h * 0.5,
                        );

                        // Drop target evaluation for this tree row
                        if can_drop_tree {
                            if let Some(p) = pointer {
                                if row_r.contains(p) {
                                    let hit = row_drop_zone(row_r, p.y, node.is_folder());
                                    match hit {
                                        DropZoneHit::Into => {
                                            match st.can_move_into(&dragged_ids, Some(fid)) {
                                                Ok(()) => {
                                                    paint_drop_container(
                                                        ui.painter(),
                                                        row_r,
                                                        5.0,
                                                        cs,
                                                        el,
                                                        dnd,
                                                        true,
                                                        true,
                                                        true,
                                                    );
                                                    st.drag.set_hovered_action(DropAction::MoveInto(
                                                        node.name.clone(),
                                                    ));
                                                    drop_candidate = Some(PendingDrop::TreeInto(fid));
                                                    if !st.expanded.contains(&fid) {
                                                        hovered_collapsed_folder = Some((fid, row_r));
                                                    }
                                                }
                                                Err(reason) => {
                                                    paint_drop_container(
                                                        ui.painter(),
                                                        row_r,
                                                        5.0,
                                                        cs,
                                                        el,
                                                        dnd,
                                                        true,
                                                        true,
                                                        false,
                                                    );
                                                    st.drag.set_hovered_action(
                                                        DropAction::Forbidden(reason),
                                                    );
                                                }
                                            }
                                        }
                                        DropZoneHit::Above | DropZoneHit::Below => {
                                            let after = hit == DropZoneHit::Below;
                                            if !dragged_ids.contains(&fid)
                                                && st
                                                    .can_move_into(&dragged_ids, node.parent)
                                                    .is_ok()
                                            {
                                                let rail_y = if after {
                                                    row_r.bottom()
                                                } else {
                                                    row_r.top()
                                                };
                                                paint_insertion_rail(
                                                    ui.painter(),
                                                    base_x + 6.0,
                                                    row_r.right() - 4.0,
                                                    rail_y,
                                                    cs,
                                                );
                                                st.drag.set_hovered_action(DropAction::Reorder);
                                                drop_candidate = Some(PendingDrop::TreeRelative {
                                                    anchor_id: fid,
                                                    after,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Advance spring-loaded folder timer once per frame
                    let (open_now, frac) = st
                        .drag
                        .spring_folder
                        .step(hovered_collapsed_folder.map(|(f, _)| f), now);
                    if open_now {
                        if let Some((fid, _)) = hovered_collapsed_folder {
                            st.expanded.insert(fid);
                            st.status_note = format!("Spring-loaded folder \"{}\"", st.node_name(fid));
                        }
                    } else if let Some((_, frect)) = hovered_collapsed_folder {
                        if frac > 0.0 {
                            paint_spring_progress(ui.painter(), frect, frac, cs);
                        }
                        ctx.request_repaint();
                    }
                },
            );
        });

        // ===================================================================
        // RIGHT: Workspace (Live-displacement Tab Bar + Folder View / Note View)
        // ===================================================================
        ui.vertical(|ui| {
            ui.set_width(ws_w);
            surface_box(
                ui,
                cs,
                el.surface,
                ws_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    // --- TAB BAR (live-displacement reorder + drag out to Pinned + drop file to open) ---
                    let tab_h = 30.0;
                    let (tab_strip_r, _) = ui.allocate_exact_size(vec2(w_in, tab_h), Sense::hover());
                    let dragging_tab_idx = match &active_payload {
                        Some(DragPayload::Tab { file_id, .. }) => {
                            st.tabs.iter().position(|t| t == file_id)
                        }
                        _ => None,
                    };
                    let tab_count = st.tabs.len().max(1);
                    let tab_w = ((w_in - 6.0 * (tab_count.saturating_sub(1) as f32))
                        / tab_count as f32)
                        .clamp(92.0, 148.0);
                    let tab_stride = tab_w + 6.0;

                    let target_tab_idx = if let (Some(d_idx), Some(p)) = (dragging_tab_idx, pointer) {
                        if tab_strip_r.expand(18.0).contains(p) {
                            let rel_x = (p.x - tab_strip_r.left()).max(0.0);
                            let idx = ((rel_x / tab_stride) as usize).min(st.tabs.len().saturating_sub(1));
                            if idx != d_idx {
                                st.drag.set_hovered_action(DropAction::Reorder);
                                drop_candidate = Some(PendingDrop::ReorderTab(idx));
                            }
                            Some(idx)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let tabs_copy = st.tabs.clone();
                    for (t_idx, &fid) in tabs_copy.iter().enumerate() {
                        let Some(node) = st.node(fid).cloned() else { continue };
                        let base_rect = Rect::from_min_size(
                            pos2(tab_strip_r.left() + t_idx as f32 * tab_stride, tab_strip_r.top()),
                            vec2(tab_w, tab_h),
                        );
                        let disp = match (dragging_tab_idx, target_tab_idx) {
                            (Some(d), Some(t)) => tab_reorder_offset(t_idx, d, t, tab_stride),
                            _ => vec2(0.0, 0.0),
                        };
                        let tr = base_rect.translate(disp);
                        let resp = ui.interact(tr, Id::unique(("dnd_tab", fid)), Sense::click_and_drag());
                        let is_active = st.active_tab == fid;
                        let is_origin = dragging_tab_idx == Some(t_idx);

                        if resp.hovered() && !dragging {
                            ui.ctx().set_cursor_icon(CursorIcon::Grab);
                        }
                        if resp.clicked() && !dragging {
                            st.active_tab = fid;
                            st.workspace_mode = 1;
                        }
                        if resp.is_pointer_button_down_on() && st.drag.pending.is_none() && !dragging {
                            if let Some(p) = pointer {
                                st.drag.arm(
                                    p,
                                    tr,
                                    DragPayload::Tab {
                                        file_id: fid,
                                        name: node.name.clone(),
                                        icon: node.icon,
                                    },
                                );
                            }
                        }

                        if is_origin {
                            paint_origin_slot(ui.painter(), tr, 6.0, cs, dnd.origin);
                        } else {
                            let bg = if is_active {
                                cs.neutral.app_bg()
                            } else if resp.hovered() && !dragging {
                                cs.neutral.ui_bg()
                            } else {
                                cs.neutral.subtle_bg()
                            };
                            ui.painter().rect_filled(tr, 6.0, bg);
                            if is_active {
                                ui.painter().rect_stroke(
                                    tr,
                                    6.0,
                                    Stroke::new(1.0, cs.neutral.border_subtle()),
                                    StrokeKind::Inside,
                                );
                            }
                        }

                        let alpha = if is_origin {
                            match dnd.origin {
                                OriginSlotStyle::Ghost => 0.36,
                                OriginSlotStyle::DashedWell => 0.16,
                                OriginSlotStyle::KeepFull => 1.0,
                            }
                        } else {
                            1.0
                        };
                        let mut tui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(tr)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        if alpha < 0.999 {
                            tui.multiply_opacity(alpha);
                        }
                        paint_vault_icon(
                            &mut tui,
                            pos2(tr.left() + 14.0, tr.center().y),
                            13.0,
                            node.icon,
                            el,
                            cs,
                            false,
                            None,
                        );
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            &node.name,
                            12.0,
                            15.0,
                            if is_active { Weight::Strong } else { Weight::Regular },
                            if is_active { cs.neutral.text_high() } else { cs.neutral.text_low() }
                                .gamma_multiply(alpha),
                            (tab_w - 30.0).max(40.0),
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(
                            tui.painter(),
                            sh,
                            m,
                            tr.left() + 25.0,
                            tr.center().y + m.ascender_h * 0.5,
                        );
                    }

                    vgap(ui, Space::S12);

                    // Workspace view switcher: Folder View vs Note View
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        const MODES: [&str; 2] = ["Folder view", "Note view · drag styles"];
                        segmented(
                            ui,
                            c,
                            ui.make_persistent_id("dnd_ws_mode_seg"),
                            &MODES,
                            &mut st.workspace_mode,
                        );
                    });

                    vgap(ui, Space::S12);

                    // --- WORKSPACE BODY ---
                    let body_h = 266.0;
                    let (ws_rect, _) = ui.allocate_exact_size(vec2(w_in, body_h), Sense::hover());
                    ui.painter().rect_filled(ws_rect, 7.0, cs.neutral.app_bg());
                    ui.painter().rect_stroke(
                        ws_rect,
                        7.0,
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                        StrokeKind::Inside,
                    );

                    let mut card_claimed_drop = false;
                    let mut body_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(ws_rect.shrink(12.0))
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    let bw = (ws_rect.width() - 24.0).max(160.0);

                    if st.workspace_mode == 0 {
                        // ===== FOLDER VIEW: grid of subfolders & files accepting cross-view drops =====
                        let cur_root = st.folder_view_root;
                        let root_label = cur_root
                            .map(|id| st.node_name(id))
                            .unwrap_or_else(|| "Vault root".into());

                        body_ui.horizontal(|ui| {
                            ui.set_width(bw);
                            paint_role(
                                ui,
                                cs,
                                TextRole::Ui,
                                Ink::Primary,
                                Some(Weight::Strong),
                                &root_label,
                                bw - 90.0,
                                1,
                            );
                            if cur_root.is_some() {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if activated(
                                        &Button::ghost(cs, "Up")
                                            .style(c.btn)
                                            .ground(SurfaceGround::Canvas)
                                            .size(ButtonSize::Compact)
                                            .id(ui.make_persistent_id("dnd_fv_up"))
                                            .show(ui),
                                    ) {
                                        st.folder_view_root =
                                            cur_root.and_then(|id| st.node(id)).and_then(|n| n.parent);
                                    }
                                });
                            }
                        });
                        vgap(&mut body_ui, Space::S8);

                        let children: Vec<DndNode> = st
                            .nodes
                            .iter()
                            .filter(|n| n.parent == cur_root)
                            .cloned()
                            .collect();
                        let col_gap = 8.0;
                        let tile_w = ((bw - col_gap) * 0.5).floor();
                        let tile_h = 48.0;
                        let can_drop_files = matches!(&active_payload, Some(DragPayload::Files { .. }));
                        let dragged_ids: Vec<u32> = match &active_payload {
                            Some(DragPayload::Files { ids, .. }) => ids.clone(),
                            _ => Vec::new(),
                        };

                        for pair in children.chunks(2) {
                            body_ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = vec2(col_gap, 0.0);
                                for child in pair {
                                    let (tr, resp) =
                                        ui.allocate_exact_size(vec2(tile_w, tile_h), Sense::click_and_drag());
                                    let is_origin = can_drop_files && dragged_ids.contains(&child.id);
                                    if resp.hovered() && !dragging {
                                        ui.ctx().set_cursor_icon(CursorIcon::Grab);
                                    }
                                    if resp.clicked() && !dragging {
                                        st.open_file_in_workspace(child.id);
                                    }
                                    if resp.is_pointer_button_down_on()
                                        && st.drag.pending.is_none()
                                        && !dragging
                                    {
                                        if let Some(p) = pointer {
                                            st.drag.arm(
                                                p,
                                                tr,
                                                DragPayload::Files {
                                                    ids: vec![child.id],
                                                    primary_name: child.name.clone(),
                                                    primary_icon: child.icon,
                                                },
                                            );
                                        }
                                    }

                                    if is_origin {
                                        paint_origin_slot(ui.painter(), tr, 6.0, cs, dnd.origin);
                                    } else {
                                        el.surface.paint_shadow(ui.painter(), tr, 6.0, cs);
                                        ui.painter().rect_filled(tr, 6.0, card_fill);
                                        let stroke = el.surface.stroke(cs.neutral.border_subtle());
                                        if stroke != Stroke::NONE {
                                            ui.painter().rect_stroke(tr, 6.0, stroke, StrokeKind::Inside);
                                        }
                                    }

                                    let mut tile_ui = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(tr)
                                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                    );
                                    paint_vault_icon(
                                        &mut tile_ui,
                                        pos2(tr.left() + 18.0, tr.center().y),
                                        18.0,
                                        child.icon,
                                        el,
                                        cs,
                                        false,
                                        None,
                                    );
                                    let (sh, m) = prepare_custom(
                                        ui.ctx(),
                                        &child.name,
                                        12.5,
                                        16.0,
                                        if child.is_folder() { Weight::Strong } else { Weight::Regular },
                                        cs.neutral.text_high(),
                                        (tile_w - 42.0).max(40.0),
                                        1,
                                        false,
                                        false,
                                    );
                                    paint_on_baseline(
                                        tile_ui.painter(),
                                        sh,
                                        m,
                                        tr.left() + 34.0,
                                        tr.center().y + m.ascender_h * 0.5,
                                    );

                                    // Folder card drop zone!
                                    if child.is_folder() && can_drop_files {
                                        let valid = st.can_move_into(&dragged_ids, Some(child.id));
                                        let hov = pointer.is_some_and(|p| tr.contains(p));
                                        paint_drop_container(
                                            ui.painter(),
                                            tr,
                                            6.0,
                                            cs,
                                            el,
                                            dnd,
                                            valid.is_ok(),
                                            hov,
                                            valid.is_ok(),
                                        );
                                        if hov {
                                            card_claimed_drop = true;
                                            match valid {
                                                Ok(()) => {
                                                    st.drag.set_hovered_action(DropAction::MoveInto(
                                                        child.name.clone(),
                                                    ));
                                                    drop_candidate =
                                                        Some(PendingDrop::TreeInto(child.id));
                                                }
                                                Err(reason) => {
                                                    st.drag.set_hovered_action(
                                                        DropAction::Forbidden(reason),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            });
                            vgap(&mut body_ui, Space::S8);
                        }
                    } else {
                        // ===== NOTE VIEW: Draggable Style Chips → drop directly onto words! =====
                        let note_title = st.node_name(st.active_tab);
                        body_ui.horizontal(|ui| {
                            ui.set_width(bw);
                            paint_role(
                                ui,
                                cs,
                                TextRole::Ui,
                                Ink::Primary,
                                Some(Weight::Strong),
                                &note_title,
                                bw - 92.0,
                                1,
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if activated(
                                    &Button::ghost(cs, "Clear styles")
                                        .style(c.btn)
                                        .ground(SurfaceGround::Canvas)
                                        .size(ButtonSize::Compact)
                                        .id(ui.make_persistent_id("dnd_clear_word_styles"))
                                        .show(ui),
                                ) {
                                    st.push_undo();
                                    st.word_styles.clear();
                                    st.status_note = "Cleared word styles.".into();
                                }
                            });
                        });
                        vgap(&mut body_ui, Space::S8);

                        // Draggable formatting toolbar
                        body_ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for kind in WordStyleKind::ALL {
                                let (sh, m) = prepare_custom(
                                    ui.ctx(),
                                    kind.label(),
                                    11.5,
                                    15.0,
                                    Weight::Strong,
                                    cs.neutral.text_high(),
                                    80.0,
                                    1,
                                    false,
                                    false,
                                );
                                let chip_w = (26.0 + m.box_rect.width() + 10.0).ceil();
                                let (cr, resp) =
                                    ui.allocate_exact_size(vec2(chip_w, 24.0), Sense::click_and_drag());
                                if resp.hovered() && !dragging {
                                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                                }
                                if resp.is_pointer_button_down_on()
                                    && st.drag.pending.is_none()
                                    && !dragging
                                {
                                    if let Some(p) = pointer {
                                        st.drag.arm(p, cr, DragPayload::StyleChip { kind });
                                    }
                                }
                                let bg = if resp.hovered() {
                                    cs.neutral.ui_bg_hover()
                                } else {
                                    cs.neutral.ui_bg()
                                };
                                ui.painter().rect_filled(cr, 5.0, bg);
                                ui.painter().rect_stroke(
                                    cr,
                                    5.0,
                                    Stroke::new(1.0, cs.neutral.border_subtle()),
                                    StrokeKind::Inside,
                                );
                                paint_icon_centered(
                                    ui.painter(),
                                    pos2(cr.left() + 12.0, cr.center().y),
                                    kind.icon(),
                                    11.5,
                                    el.icon_style,
                                    kind.glow_hue(cs),
                                );
                                paint_on_baseline(
                                    ui.painter(),
                                    sh,
                                    m,
                                    cr.left() + 23.0,
                                    cr.center().y + m.ascender_h * 0.5,
                                );
                            }
                        });

                        vgap(&mut body_ui, Space::S12);
                        hairline(&mut body_ui, cs, bw);
                        vgap(&mut body_ui, Space::S12);

                        // Interactive word-wrapped paragraph where every word is a live drop target
                        const WORDS: [&str; 26] = [
                            "Drag", "any", "style", "chip", "above", "and", "drop", "it", "onto",
                            "a", "word", "here", "to", "paint", "format", "directly", "—", "or",
                            "drag", "notes", "from", "the", "tree", "to", "open", "them.",
                        ];
                        let dragging_style = match &active_payload {
                            Some(DragPayload::StyleChip { kind }) => Some(*kind),
                            _ => None,
                        };
                        let mut wx = body_ui.cursor().left();
                        let mut wy = body_ui.cursor().top();
                        let max_x = wx + bw;
                        let line_h = 26.0;

                        for (w_idx, &word) in WORDS.iter().enumerate() {
                            let applied = st.word_styles.get(&w_idx).copied();
                            let is_code = applied == Some(WordStyleKind::Code);
                            let is_bold = applied == Some(WordStyleKind::Bold);
                            let ink = match applied {
                                Some(WordStyleKind::Accent) => cs.accent().text_low(),
                                Some(WordStyleKind::Strike) => cs.muted_text,
                                _ => cs.neutral.text_high(),
                            };
                            let (sh, m) = prepare_custom(
                                body_ui.ctx(),
                                word,
                                if is_code { 12.5 } else { 14.0 },
                                20.0,
                                if is_bold { Weight::Strong } else { Weight::Regular },
                                ink,
                                bw,
                                1,
                                is_code,
                                !is_code,
                            );
                            let pad_x = if applied.is_some() { 4.0 } else { 1.0 };
                            let ww = m.box_rect.width() + pad_x * 2.0;
                            if wx + ww > max_x && wx > body_ui.cursor().left() {
                                wx = body_ui.cursor().left();
                                wy += line_h;
                            }
                            let wr = Rect::from_min_size(pos2(wx, wy), vec2(ww, 22.0));

                            // Applied style backdrop
                            match applied {
                                Some(WordStyleKind::Highlight) => {
                                    body_ui.painter().rect_filled(wr, 4.0, cs.warning().ui_bg());
                                }
                                Some(WordStyleKind::Code) => {
                                    body_ui.painter().rect_filled(wr, 4.0, cs.neutral.ui_bg());
                                    body_ui.painter().rect_stroke(
                                        wr,
                                        4.0,
                                        Stroke::new(1.0, cs.neutral.border_subtle()),
                                        StrokeKind::Inside,
                                    );
                                }
                                _ => {}
                            }

                            // Word drop target hover glow when carrying a style chip!
                            if let Some(kind) = dragging_style {
                                if pointer.is_some_and(|p| wr.expand(3.0).contains(p)) {
                                    card_claimed_drop = true;
                                    paint_drop_container(
                                        body_ui.painter(),
                                        wr.expand(2.0),
                                        4.0,
                                        cs,
                                        el,
                                        dnd,
                                        true,
                                        true,
                                        true,
                                    );
                                    st.drag.set_hovered_action(DropAction::ApplyStyle(kind.label()));
                                    drop_candidate =
                                        Some(PendingDrop::ApplyStyle { word_idx: w_idx, kind });
                                }
                            }

                            paint_on_baseline(
                                body_ui.painter(),
                                sh,
                                m,
                                wr.left() + pad_x,
                                wr.center().y + m.ascender_h * 0.5,
                            );
                            if applied == Some(WordStyleKind::Strike) {
                                body_ui.painter().hline(
                                    (wr.left() + pad_x)..=(wr.right() - pad_x),
                                    wr.center().y + 1.0,
                                    Stroke::new(1.25, cs.muted_text),
                                );
                            }
                            wx += ww + 5.0;
                        }
                    }

                    // Whole workspace drop zone for opening a dragged file from the sidebar!
                    if !card_claimed_drop {
                        if let Some(DragPayload::Files { ids, .. }) = &active_payload {
                            if ids.len() == 1 {
                                let ws_hov = pointer.is_some_and(|p| {
                                    ws_rect.contains(p) || tab_strip_r.contains(p)
                                });
                                paint_drop_container(
                                    ui.painter(),
                                    ws_rect,
                                    7.0,
                                    cs,
                                    el,
                                    dnd,
                                    true,
                                    ws_hov,
                                    true,
                                );
                                if ws_hov {
                                    st.drag.set_hovered_action(DropAction::OpenTab);
                                    drop_candidate = Some(PendingDrop::OpenWorkspace);
                                }
                            }
                        }
                    }
                },
            );
        });
    });

    // Commit or cancel on pointer release
    if st.drag.released_this_frame(&ctx) {
        let valid_drop = drop_candidate.is_some();
        if let Some(payload) = st.drag.finish_release(&ctx, dnd, valid_drop) {
            if let Some(target) = drop_candidate {
                match (payload, target) {
                    (DragPayload::Files { ids, .. }, PendingDrop::TreeInto(folder)) => {
                        st.move_files_into(&ids, Some(folder));
                    }
                    (
                        DragPayload::Files { ids, .. },
                        PendingDrop::TreeRelative { anchor_id, after },
                    ) => {
                        st.reorder_file_relative(&ids, anchor_id, after);
                    }
                    (DragPayload::Files { ids, .. }, PendingDrop::PinFiles) => {
                        st.pin_files(&ids);
                    }
                    (DragPayload::Tab { file_id, .. }, PendingDrop::PinFiles) => {
                        st.pin_files(&[file_id]);
                    }
                    (DragPayload::Pin { file_id, .. }, PendingDrop::ReorderPin(mut idx)) => {
                        if let Some(cur) = st.pinned.iter().position(|&id| id == file_id) {
                            st.push_undo();
                            st.pinned.remove(cur);
                            if cur < idx {
                                idx = idx.saturating_sub(1);
                            }
                            let idx = idx.min(st.pinned.len());
                            st.pinned.insert(idx, file_id);
                            st.status_note = format!("Reordered pin \"{}\"", st.node_name(file_id));
                        }
                    }
                    (DragPayload::Files { ids, .. }, PendingDrop::OpenWorkspace) => {
                        if let Some(&first) = ids.first() {
                            st.open_file_in_workspace(first);
                        }
                    }
                    (DragPayload::Tab { file_id, .. }, PendingDrop::ReorderTab(target_idx)) => {
                        if let Some(cur) = st.tabs.iter().position(|&id| id == file_id) {
                            if cur != target_idx {
                                st.push_undo();
                                st.tabs.remove(cur);
                                let dst = target_idx.min(st.tabs.len());
                                st.tabs.insert(dst, file_id);
                                st.status_note =
                                    format!("Reordered tab \"{}\"", st.node_name(file_id));
                            }
                        }
                    }
                    (
                        DragPayload::StyleChip { .. },
                        PendingDrop::ApplyStyle { word_idx, kind },
                    ) => {
                        st.push_undo();
                        st.word_styles.insert(word_idx, kind);
                        st.status_note = format!("Applied {} to word", kind.label());
                    }
                    _ => {}
                }
            }
        } else {
            st.status_note = "Cancelled drop — nothing moved.".into();
        }
    }

    // Floating drag preview / cancel flight overlay (painted last, above everything)
    st.drag.paint_overlay(&ctx, cs, el, dnd);

    // Status + Undo / Reset footer bar
    vgap(ui, Space::S12);
    ui.horizontal(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        if !st.undo_stack.is_empty()
            && activated(
                &Button::secondary(cs, "Undo")
                    .style(c.btn)
                    .ground(SurfaceGround::Canvas)
                    .size(ButtonSize::Compact)
                    .id(ui.make_persistent_id("dnd_undo_btn"))
                    .show(ui),
            )
        {
            st.undo();
        }
        if activated(
            &Button::ghost(cs, "Reset")
                .style(c.btn)
                .ground(SurfaceGround::Canvas)
                .size(ButtonSize::Compact)
                .icon(phosphor::ARROWS_CLOCKWISE)
                .id(ui.make_persistent_id("dnd_reset_btn"))
                .show(ui),
        ) {
            st = DndDemoState::default();
        }
        paint_role(
            ui,
            cs,
            TextRole::Caption,
            Ink::Tertiary,
            None,
            &st.status_note,
            (col_w - 170.0).max(180.0),
            1,
        );
    });

    ctx.data_mut(|d| d.insert_temp(state_id, st));
}
