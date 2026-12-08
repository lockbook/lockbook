//! Interactive sticky-folders workbench: style options, a full tree, and the
//! small forms sticky headers take around the app.

use std::collections::HashSet;

use egui::{CornerRadius, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{captioned, context_label, option_list};
use crate::design_lab::kit::button::{ButtonStyle, SurfaceGround};
use crate::design_lab::kit::chrome::{indent_guide_hover_alpha, paint_indent_guides, rect_hovered};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::paint_icon_centered;
use crate::design_lab::kit::file_icons::FileIcon;
use crate::design_lab::kit::file_row::{
    FileRow, FileRowState, FileStyle, StickyBleed, StickyFolders, StickyStacking, StickySurface,
};
use crate::design_lab::kit::sidebar::SidebarGround;
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::sticky::*;
use crate::design_lab::kit::surface::surface_box;
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom,
};

// ---------------------------------------------------------------------------
// 2. Interactive Sticky Folders Workbench (Options + Full Tree + Small Forms)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct StickyNode {
    id: u32,
    parent: Option<u32>,
    icon: FileIcon,
    name: &'static str,
}

impl StickyNode {
    fn is_folder(&self) -> bool {
        self.icon == FileIcon::Folder
    }
}

fn flatten_nodes(
    nodes: &[StickyNode], expanded: &HashSet<u32>, folders_only: bool, parent: Option<u32>,
    depth: usize, out: &mut Vec<StickyFlatRow>,
) {
    for n in nodes.iter().filter(|n| n.parent == parent) {
        if folders_only && !n.is_folder() {
            continue;
        }
        out.push(StickyFlatRow { id: n.id, depth, is_folder: n.is_folder() });
        if n.is_folder() && expanded.contains(&n.id) {
            flatten_nodes(nodes, expanded, folders_only, Some(n.id), depth + 1, out);
        }
    }
}

fn full_vault_nodes() -> Vec<StickyNode> {
    vec![
        // Product (1) -> Design System (2) -> Components (3) -> Inputs (4)
        StickyNode { id: 1, parent: None, icon: FileIcon::Folder, name: "Product" },
        StickyNode { id: 2, parent: Some(1), icon: FileIcon::Folder, name: "Design System" },
        StickyNode { id: 3, parent: Some(2), icon: FileIcon::Folder, name: "Components" },
        StickyNode { id: 4, parent: Some(3), icon: FileIcon::Folder, name: "Inputs" },
        StickyNode { id: 5, parent: Some(4), icon: FileIcon::Note, name: "TextInput Spec.md" },
        StickyNode { id: 6, parent: Some(4), icon: FileIcon::Note, name: "Masking & Focus.md" },
        StickyNode { id: 7, parent: Some(4), icon: FileIcon::Note, name: "Ghost Autocomplete.md" },
        StickyNode { id: 8, parent: Some(4), icon: FileIcon::Code, name: "validation.rs" },
        StickyNode { id: 9, parent: Some(3), icon: FileIcon::Note, name: "Sticky Headers.md" },
        StickyNode { id: 10, parent: Some(3), icon: FileIcon::Note, name: "File Tree Rules.md" },
        StickyNode { id: 11, parent: Some(3), icon: FileIcon::Drawing, name: "Focus Rings.svg" },
        StickyNode { id: 12, parent: Some(2), icon: FileIcon::Note, name: "Color Scales.md" },
        StickyNode { id: 13, parent: Some(2), icon: FileIcon::Image, name: "Icon Sheet.png" },
        StickyNode { id: 14, parent: Some(1), icon: FileIcon::Note, name: "Roadmap Q3.md" },
        StickyNode { id: 15, parent: Some(1), icon: FileIcon::Note, name: "Launch Checklist.md" },
        // Engineering (20) -> Sync Engine (21) -> Conflicts (22)
        StickyNode { id: 20, parent: None, icon: FileIcon::Folder, name: "Engineering" },
        StickyNode { id: 21, parent: Some(20), icon: FileIcon::Folder, name: "Sync Engine" },
        StickyNode { id: 22, parent: Some(21), icon: FileIcon::Folder, name: "Conflicts" },
        StickyNode { id: 23, parent: Some(22), icon: FileIcon::Note, name: "Merge Policy.md" },
        StickyNode { id: 24, parent: Some(22), icon: FileIcon::Code, name: "three_way.rs" },
        StickyNode { id: 25, parent: Some(22), icon: FileIcon::Note, name: "Offline Queue.md" },
        StickyNode { id: 26, parent: Some(21), icon: FileIcon::Pdf, name: "Protocol v2.pdf" },
        StickyNode { id: 27, parent: Some(21), icon: FileIcon::Note, name: "Benchmarks.md" },
        StickyNode { id: 28, parent: Some(20), icon: FileIcon::Note, name: "Architecture.md" },
        // Personal (30) -> Journal (31)
        StickyNode { id: 30, parent: None, icon: FileIcon::Folder, name: "Personal" },
        StickyNode { id: 31, parent: Some(30), icon: FileIcon::Folder, name: "Journal" },
        StickyNode { id: 32, parent: Some(31), icon: FileIcon::Note, name: "2026-12.md" },
        StickyNode { id: 33, parent: Some(31), icon: FileIcon::Note, name: "2026-11.md" },
        StickyNode { id: 34, parent: Some(31), icon: FileIcon::Note, name: "Reading List.md" },
        StickyNode { id: 35, parent: Some(30), icon: FileIcon::Note, name: "Recipes.md" },
        StickyNode { id: 36, parent: None, icon: FileIcon::Folder, name: "Archive" },
    ]
}

fn picker_folder_nodes() -> Vec<StickyNode> {
    vec![
        StickyNode { id: 1, parent: None, icon: FileIcon::Folder, name: "Work" },
        StickyNode { id: 2, parent: Some(1), icon: FileIcon::Folder, name: "Product" },
        StickyNode { id: 3, parent: Some(2), icon: FileIcon::Folder, name: "Design System" },
        StickyNode { id: 4, parent: Some(3), icon: FileIcon::Folder, name: "Components" },
        StickyNode { id: 5, parent: Some(4), icon: FileIcon::Folder, name: "Inputs" },
        StickyNode { id: 6, parent: Some(3), icon: FileIcon::Folder, name: "Tokens" },
        StickyNode { id: 7, parent: Some(3), icon: FileIcon::Folder, name: "Icons" },
        StickyNode { id: 8, parent: Some(2), icon: FileIcon::Folder, name: "Specs" },
        StickyNode { id: 9, parent: Some(2), icon: FileIcon::Folder, name: "Research" },
        StickyNode { id: 10, parent: Some(1), icon: FileIcon::Folder, name: "Engineering" },
        StickyNode { id: 11, parent: Some(10), icon: FileIcon::Folder, name: "Sync Engine" },
        StickyNode { id: 12, parent: Some(10), icon: FileIcon::Folder, name: "Desktop Shell" },
        StickyNode { id: 13, parent: Some(10), icon: FileIcon::Folder, name: "Mobile Clients" },
        StickyNode { id: 14, parent: None, icon: FileIcon::Folder, name: "Personal" },
        StickyNode { id: 15, parent: Some(14), icon: FileIcon::Folder, name: "Journal" },
        StickyNode { id: 16, parent: Some(14), icon: FileIcon::Folder, name: "Trips" },
        StickyNode { id: 17, parent: None, icon: FileIcon::Folder, name: "Archive" },
    ]
}

fn delete_preview_nodes() -> Vec<StickyNode> {
    vec![
        StickyNode { id: 1, parent: None, icon: FileIcon::Folder, name: "Legacy Drafts" },
        StickyNode { id: 2, parent: Some(1), icon: FileIcon::Folder, name: "2024 Explorations" },
        StickyNode { id: 3, parent: Some(2), icon: FileIcon::Note, name: "Old Sidebar.md" },
        StickyNode { id: 4, parent: Some(2), icon: FileIcon::Note, name: "Modal Audit.md" },
        StickyNode { id: 5, parent: Some(2), icon: FileIcon::Drawing, name: "Wireframes.svg" },
        StickyNode { id: 6, parent: Some(2), icon: FileIcon::Image, name: "Mockup v1.png" },
        StickyNode { id: 7, parent: Some(1), icon: FileIcon::Folder, name: "Scratch Notes" },
        StickyNode { id: 8, parent: Some(7), icon: FileIcon::Note, name: "Meeting Jan.md" },
        StickyNode { id: 9, parent: Some(7), icon: FileIcon::Note, name: "Spike Ideas.md" },
        StickyNode { id: 10, parent: Some(7), icon: FileIcon::Note, name: "Bench Raw.md" },
        StickyNode { id: 11, parent: None, icon: FileIcon::Folder, name: "Exports" },
        StickyNode { id: 12, parent: Some(11), icon: FileIcon::Pdf, name: "Deck Old.pdf" },
        StickyNode { id: 13, parent: Some(11), icon: FileIcon::Note, name: "Summary.md" },
    ]
}

#[derive(Clone, Debug)]
struct StickyShowcaseState {
    // Full sidebar tree
    full_expanded: HashSet<u32>,
    full_selected: u32,
    full_jump: Option<f32>,
    // Move/save folder picker
    pick_expanded: HashSet<u32>,
    pick_selected: u32,
    pick_jump: Option<f32>,
    // Delete preview sheet
    del_expanded: HashSet<u32>,
    del_jump: Option<f32>,
    // Search scope popover
    scope_expanded: HashSet<u32>,
    scope_selected: u32,
    scope_jump: Option<f32>,
    seeded: bool,
}

impl Default for StickyShowcaseState {
    fn default() -> Self {
        Self {
            full_expanded: [1, 2, 3, 4, 20, 21, 22, 30, 31].into_iter().collect(),
            full_selected: 6,
            full_jump: None,
            pick_expanded: [1, 2, 3, 4, 10, 14].into_iter().collect(),
            pick_selected: 6,
            pick_jump: None,
            del_expanded: [1, 2, 7, 11].into_iter().collect(),
            del_jump: None,
            scope_expanded: [1, 2, 3, 10].into_iter().collect(),
            scope_selected: 8,
            scope_jump: None,
            seeded: false,
        }
    }
}

/// Render the `04 · STICKY FOLDERS` section on the `Files` page:
/// 5 live sticky style option rows + Full-Size Sidebar Tree + 3 Small-Size
/// Lockbook sheet/popover forms, all driven by the shared sticky engine.
pub fn show_sticky_showcase(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: &mut FileStyle,
    sidebar_ground: SidebarGround, col_w: f32,
) {
    let state_id = Id::unique("design_lab_sticky_showcase_state");
    let mut st = ui.ctx().data(|d| {
        d.get_temp::<StickyShowcaseState>(state_id)
            .unwrap_or_default()
    });

    let row_h = file_style.density.single_height();
    let row_gap = file_style.row_gap.pts();
    let stride = row_h + row_gap;

    // Seed initial pre-scrolled offsets once so stacked sticky headers are
    // immediately visible on first paint & in static snapshots.
    if !st.seeded {
        st.seeded = true;
        st.full_jump = Some(stride * 3.6); // 3-deep stack: Product › Design System › Components
        st.pick_jump = Some(stride * 2.45); // 2-deep stack: Work › Product in rounded sheet
        st.del_jump = Some(stride * 2.35); // Legacy Drafts › 2024 Explorations
        st.scope_jump = Some(stride * 2.45); // Work › Product in tight popover
    }

    // ---------------------------------------------------------------
    // A. Sticky Style Options (5 orthogonal controls)
    // ---------------------------------------------------------------
    show_sticky_style_options(ui, cs, btn_style, file_style, col_w);
    vgap(ui, Space::S12);
    let edge_note = "The cue beneath a pinned folder is the scroll-under cue, chosen on Scroll.";
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, edge_note, col_w, 2);

    vgap(ui, Space::S24);

    // ---------------------------------------------------------------
    // B. Full-Size File Tree (left) + 3 Small-Size Forms (right)
    // ---------------------------------------------------------------
    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let plate_r = el.corner.control_radius(32.0).round().clamp(4.0, 12.0) as u8;
    let card_fill = surface.card_fill(cs);
    let sb_fill = sidebar_ground.sidebar_fill(cs);
    let sb_ground = sidebar_ground.surface_ground();
    let indent_step = file_style.tree_indent.pts();
    let gap = Space::S12.pts();
    let left_w = 278.0;
    let right_w = (col_w - left_w - gap).max(320.0);
    // System viewport floor: ≥ 7 visible rows for any sticky tree (matches Lockbook's
    // Delete Preview 7-row floor & Folder Picker 8–10 row sheets); Full Tree matches exact height.
    let pick_list_h = (8.0 * stride).round();
    let compact_list_h = (7.0 * stride).round();
    let full_tree_h = 54.0 + pick_list_h + compact_list_h;

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // LEFT: Full-Height File Tree (Sidebar scale, active SidebarGround)
        ui.vertical(|ui| {
            ui.set_width(left_w);
            let sb_sub = match sidebar_ground {
                SidebarGround::Tinted => "Sidebar · Tinted",
                SidebarGround::PureWhite => "Sidebar · Pure white",
                SidebarGround::FloatingCard => "Sidebar · Floating",
            };
            context_label(ui, cs, "Full file tree", sb_sub);
            surface_box(
                ui,
                cs,
                surface,
                left_w,
                0.0,
                surf_r,
                sb_fill,
                cs.neutral.border(),
                |ui, w| {
                    let nodes = full_vault_nodes();
                    let mut flat = Vec::new();
                    flatten_nodes(&nodes, &st.full_expanded, false, None, 0, &mut flat);
                    let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);

                    // Compute exact mid-push offset where `Engineering` (id 20) pushes
                    // `Design System` + `Components` upward under `Product`.
                    let push_offset = flat
                        .iter()
                        .position(|r| r.id == 20)
                        .map(|eng_i| (geom.top(eng_i) - row_h * 1.48).max(0.0))
                        .unwrap_or(stride * 10.0);

                    // Top scrub header bar
                    let header_h = 34.0;
                    let (hr, _) = ui.allocate_exact_size(vec2(w, header_h), Sense::hover());
                    ui.painter().hline(
                        hr.left()..=hr.right(),
                        hr.bottom(),
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                    );
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        "VAULT",
                        10.5,
                        14.0,
                        Weight::Strong,
                        cs.muted_text,
                        60.0,
                        1,
                        true,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        hr.left() + 12.0,
                        hr.center().y + m.ascender_h * 0.5,
                    );

                    // Scrub pills right-aligned inside header
                    let mut px = hr.right() - 8.0;
                    for (lbl, target_y, salt) in [
                        ("Push!", push_offset, "full_p_push"),
                        ("3-deep", stride * 3.6, "full_p_deep"),
                        ("Top", 0.0, "full_p_top"),
                    ] {
                        let pw = paint_scrub_pill(ui, cs, el, px, hr.center().y, lbl, salt);
                        if pw.1 {
                            st.full_jump = Some(target_y);
                        }
                        px -= pw.0 + 4.0;
                    }

                    // Live sticky viewport
                    let mut clicked_row: Option<(u32, bool)> = None;
                    let tree_h = full_tree_h;
                    let jump = st.full_jump.take();
                    let tree_hovered = rect_hovered(ui.ctx(), ui.max_rect());
                    let guide_alpha = indent_guide_hover_alpha(
                        ui.ctx(),
                        ui.make_persistent_id("sticky_demo_full_guides"),
                        el,
                        *file_style,
                        tree_hovered,
                    );
                    let mut active_anc = HashSet::new();
                    let mut walk = Some(st.full_selected);
                    while let Some(id) = walk {
                        active_anc.insert(id);
                        walk = nodes.iter().find(|n| n.id == id).and_then(|n| n.parent);
                    }
                    let vout = paint_sticky_viewport(
                        ui,
                        cs,
                        btn_style,
                        *file_style,
                        "sticky_demo_full_tree",
                        w,
                        &flat,
                        &geom,
                        StickyViewportOpts {
                            height: tree_h,
                            bottom_pad: 88.0,
                            tail_room: false,
                            content_h_pad: Space::S8.pts(),
                            plate_top_radius: 0,
                            ground: sb_ground,
                            ground_fill: sb_fill,
                            scroll_to_offset: jump,
                        },
                        |ui, rctx| {
                            let Some(node) = nodes.iter().find(|n| n.id == rctx.row.id) else {
                                return;
                            };
                            let is_open = st.full_expanded.contains(&node.id);
                            let is_sel = st.full_selected == node.id;
                            let mut row =
                                FileRow::new(cs, btn_style, *file_style, node.icon, node.name)
                                    .ground(sb_ground)
                                    .indent(rctx.row.depth as f32 * indent_step)
                                    .content_inset(rctx.content_inset)
                                    .state(if is_sel {
                                        FileRowState::SelectedFocused
                                    } else {
                                        FileRowState::Rest
                                    })
                                    .id(ui.make_persistent_id((
                                        "sd_full_r",
                                        node.id,
                                        rctx.is_sticky,
                                    )));
                            if let Some(c) = rctx.corner_override {
                                row = row.corner_override(c);
                            }
                            if node.is_folder() {
                                row = row.chevron(is_open);
                            } else {
                                row = row.reserve_chevron(true);
                            }
                            let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);

                            // Indent guides under expanded branches
                            if rctx.row.depth > 0 {
                                let mut row_anc = Vec::with_capacity(rctx.row.depth);
                                let mut p = node.parent;
                                while let Some(pid) = p {
                                    row_anc.push(pid);
                                    p = nodes.iter().find(|n| n.id == pid).and_then(|n| n.parent);
                                }
                                row_anc.reverse();
                                let spine_left = rctx.paint_rect.left() + rctx.content_inset;
                                paint_indent_guides(
                                    ui.painter(),
                                    cs,
                                    *file_style,
                                    guide_alpha,
                                    spine_left,
                                    rctx.paint_rect.top() - row_gap * 0.5,
                                    rctx.paint_rect.bottom() + row_gap * 0.5,
                                    rctx.row.depth,
                                    |d| row_anc.get(d).is_some_and(|anc| active_anc.contains(anc)),
                                );
                            }

                            if out.chevron_clicked {
                                clicked_row = Some((node.id, true));
                            } else if out.resp.clicked() {
                                clicked_row = Some((node.id, false));
                            }
                        },
                    );

                    if let Some((id, toggle)) = clicked_row {
                        if toggle {
                            if !st.full_expanded.insert(id) {
                                st.full_expanded.remove(&id);
                            }
                        } else {
                            st.full_selected = id;
                        }
                    }

                    // Live telemetry footer
                    let foot_h = 28.0;
                    let (fr, _) = ui.allocate_exact_size(vec2(w, foot_h), Sense::hover());
                    ui.painter().hline(
                        fr.left()..=fr.right(),
                        fr.top(),
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                    );
                    let status = if file_style.sticky_folders == StickyFolders::Off {
                        "Sticky off · scrolling naturally".to_owned()
                    } else if vout.pushing {
                        format!("{} stuck · boundary-pushing", vout.stuck_count)
                    } else if vout.stuck_count > 0 {
                        format!("{} pinned · scroll-under active", vout.stuck_count)
                    } else {
                        "At top · scroll down to pin".to_owned()
                    };
                    let (fsh, fm) = prepare_custom(
                        ui.ctx(),
                        &status,
                        11.0,
                        14.0,
                        Weight::Regular,
                        if vout.pushing { cs.accent().text_low() } else { cs.muted_text },
                        w - 20.0,
                        1,
                        true,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        fsh,
                        fm,
                        fr.left() + 10.0,
                        fr.center().y + fm.ascender_h * 0.5,
                    );
                },
            );
        });

        // RIGHT: Small-Size Sticky Forms across Lockbook (Canvas rounded plates)
        ui.vertical(|ui| {
            ui.set_width(right_w);

            // 1. Move / Save / Import Folder Picker Sheet (rounded plate + top-only sticky corners)
            context_label(ui, cs, "Folder picker · sheet", "Move · Save · 8 rows");
            surface_box(
                ui,
                cs,
                surface,
                right_w,
                Space::S12.pts(),
                surf_r,
                card_fill,
                cs.neutral.border(),
                |ui, w_in| {
                    let nodes = picker_folder_nodes();
                    let mut flat = Vec::new();
                    flatten_nodes(&nodes, &st.pick_expanded, true, None, 0, &mut flat);
                    let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);
                    let push_y = flat
                        .iter()
                        .position(|r| r.id == 10)
                        .map(|i| (geom.top(i) - row_h * 1.48).max(0.0))
                        .unwrap_or(stride * 5.0);

                    // Header row + presets
                    let (hr, _) = ui.allocate_exact_size(vec2(w_in, 22.0), Sense::hover());
                    let (tsh, tm) = prepare_custom(
                        ui.ctx(),
                        "Move \"Inputs\" to…",
                        TextRole::Ui.size(),
                        TextRole::Ui.line_height(),
                        Weight::Strong,
                        cs.neutral.text_high(),
                        180.0,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        tsh,
                        tm,
                        hr.left(),
                        hr.center().y + tm.ascender_h * 0.5,
                    );
                    let mut px = hr.right();
                    for (lbl, target_y, salt) in [
                        ("Push!", push_y, "pick_p_push"),
                        ("Pinned", stride * 2.45, "pick_p_pin"),
                        ("Top", 0.0, "pick_p_top"),
                    ] {
                        let pw = paint_scrub_pill(ui, cs, el, px, hr.center().y, lbl, salt);
                        if pw.1 {
                            st.pick_jump = Some(target_y);
                        }
                        px -= pw.0 + 4.0;
                    }
                    vgap(ui, Space::S8);

                    // Rounded inner list plate with StrokeKind::Outside so flush stickies never erase its border
                    let list_h = pick_list_h;
                    let (slot, _) = ui.allocate_exact_size(vec2(w_in, list_h), Sense::hover());
                    let plate_cr = CornerRadius::same(plate_r);
                    ui.painter()
                        .rect_filled(slot, plate_cr, cs.neutral.app_bg());

                    let mut clicked_pick: Option<(u32, bool)> = None;
                    let jump = st.pick_jump.take();
                    ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                        ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                        paint_sticky_viewport(
                            ui,
                            cs,
                            btn_style,
                            *file_style,
                            "sticky_demo_picker",
                            w_in,
                            &flat,
                            &geom,
                            StickyViewportOpts {
                                height: list_h,
                                bottom_pad: 36.0,
                                tail_room: false,
                                content_h_pad: 4.0,
                                plate_top_radius: plate_r,
                                ground: SurfaceGround::Canvas,
                                ground_fill: cs.neutral.app_bg(),
                                scroll_to_offset: jump,
                            },
                            |ui, rctx| {
                                let Some(node) = nodes.iter().find(|n| n.id == rctx.row.id) else {
                                    return;
                                };
                                let forbidden = node.id == 4 || node.id == 5;
                                let is_open = st.pick_expanded.contains(&node.id);
                                let has_kids = nodes.iter().any(|c| c.parent == Some(node.id));
                                let state = if forbidden {
                                    FileRowState::Disabled
                                } else if st.pick_selected == node.id {
                                    FileRowState::SelectedFocused
                                } else {
                                    FileRowState::Rest
                                };
                                let mut row = FileRow::new(
                                    cs,
                                    btn_style,
                                    *file_style,
                                    FileIcon::Folder,
                                    node.name,
                                )
                                .ground(SurfaceGround::Canvas)
                                .indent(rctx.row.depth as f32 * indent_step)
                                .content_inset(rctx.content_inset)
                                .state(state)
                                .id(Id::unique((
                                    "sd_pick_r",
                                    node.id,
                                    rctx.is_sticky,
                                )));
                                if let Some(c) = rctx.corner_override {
                                    row = row.corner_override(c);
                                }
                                if has_kids {
                                    row = row.chevron(is_open);
                                } else {
                                    row = row.reserve_chevron(true);
                                }
                                if node.id == 4 {
                                    row = row.trailing_meta("Current");
                                } else if node.id == 5 {
                                    row = row.trailing_meta("Moving");
                                }
                                let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
                                if out.chevron_clicked {
                                    clicked_pick = Some((node.id, true));
                                } else if !forbidden && out.resp.clicked() {
                                    clicked_pick = Some((node.id, false));
                                }
                            },
                        );
                    });
                    // Paint Outside border AFTER viewport so flush sticky plates never cover it
                    ui.painter().rect_stroke(
                        slot,
                        plate_cr,
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                        StrokeKind::Outside,
                    );

                    if let Some((id, toggle)) = clicked_pick {
                        if toggle {
                            if !st.pick_expanded.insert(id) {
                                st.pick_expanded.remove(&id);
                            }
                        } else {
                            st.pick_selected = id;
                        }
                    }
                },
            );

            vgap(ui, Space::S16);

            // 2. Bottom row: Delete Preview Sheet (left) & Compact Search Scope Popover (right)
            let half_r = ((right_w - gap) * 0.5).floor();
            ui.horizontal_top(|ui| {
                ui.set_width(right_w);
                ui.spacing_mut().item_spacing = vec2(gap, 0.0);

                // Delete Confirmation Preview (tree/folder.rs pattern)
                ui.vertical(|ui| {
                    ui.set_width(half_r);
                    context_label(ui, cs, "Delete preview", "7-row sheet");
                    surface_box(
                        ui,
                        cs,
                        surface,
                        half_r,
                        Space::S12.pts(),
                        surf_r,
                        card_fill,
                        cs.neutral.border(),
                        |ui, w_in| {
                            let nodes = delete_preview_nodes();
                            let mut flat = Vec::new();
                            flatten_nodes(&nodes, &st.del_expanded, false, None, 0, &mut flat);
                            let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);

                            let list_h = compact_list_h;
                            let (slot, _) =
                                ui.allocate_exact_size(vec2(w_in, list_h), Sense::hover());
                            let plate_cr = CornerRadius::same(plate_r);
                            ui.painter()
                                .rect_filled(slot, plate_cr, cs.neutral.app_bg());

                            let mut toggle_del = None;
                            let jump = st.del_jump.take();
                            ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                                ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                                paint_sticky_viewport(
                                    ui,
                                    cs,
                                    btn_style,
                                    *file_style,
                                    "sticky_demo_delete",
                                    w_in,
                                    &flat,
                                    &geom,
                                    StickyViewportOpts {
                                        height: list_h,
                                        bottom_pad: 24.0,
                                        tail_room: false,
                                        content_h_pad: 4.0,
                                        plate_top_radius: plate_r,
                                        ground: SurfaceGround::Canvas,
                                        ground_fill: cs.neutral.app_bg(),
                                        scroll_to_offset: jump,
                                    },
                                    |ui, rctx| {
                                        let Some(node) = nodes.iter().find(|n| n.id == rctx.row.id)
                                        else {
                                            return;
                                        };
                                        let is_open = st.del_expanded.contains(&node.id);
                                        let mut row = FileRow::new(
                                            cs,
                                            btn_style,
                                            *file_style,
                                            node.icon,
                                            node.name,
                                        )
                                        .ground(SurfaceGround::Canvas)
                                        .indent(
                                            rctx.row.depth as f32 * (indent_step * 0.85).round(),
                                        )
                                        .content_inset(rctx.content_inset)
                                        .interactive(node.is_folder())
                                        .id(Id::unique(("sd_del_r", node.id, rctx.is_sticky)));
                                        if let Some(c) = rctx.corner_override {
                                            row = row.corner_override(c);
                                        }
                                        if node.is_folder() {
                                            row = row.chevron(is_open);
                                        } else {
                                            row = row.reserve_chevron(true);
                                        }
                                        let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
                                        if node.is_folder()
                                            && (out.chevron_clicked || out.resp.clicked())
                                        {
                                            toggle_del = Some(node.id);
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
                            if let Some(id) = toggle_del {
                                if !st.del_expanded.insert(id) {
                                    st.del_expanded.remove(&id);
                                }
                            }
                        },
                    );
                });

                // Search Scope / Accept Share Compact Popover (search/mod.rs pattern)
                ui.vertical(|ui| {
                    ui.set_width(half_r);
                    context_label(ui, cs, "Scope popover", "7-row floor");
                    surface_box(
                        ui,
                        cs,
                        surface,
                        half_r,
                        Space::S12.pts(),
                        surf_r,
                        card_fill,
                        cs.neutral.border(),
                        |ui, w_in| {
                            let nodes = picker_folder_nodes();
                            let mut flat = Vec::new();
                            flatten_nodes(&nodes, &st.scope_expanded, true, None, 0, &mut flat);
                            let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);

                            let list_h = compact_list_h;
                            let (slot, _) =
                                ui.allocate_exact_size(vec2(w_in, list_h), Sense::hover());
                            let plate_cr = CornerRadius::same(plate_r);
                            ui.painter()
                                .rect_filled(slot, plate_cr, cs.neutral.app_bg());

                            let mut clicked_sc: Option<(u32, bool)> = None;
                            let jump = st.scope_jump.take();
                            ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                                ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                                paint_sticky_viewport(
                                    ui,
                                    cs,
                                    btn_style,
                                    *file_style,
                                    "sticky_demo_scope",
                                    w_in,
                                    &flat,
                                    &geom,
                                    StickyViewportOpts {
                                        height: list_h,
                                        bottom_pad: 24.0,
                                        tail_room: false,
                                        content_h_pad: 4.0,
                                        plate_top_radius: plate_r,
                                        ground: SurfaceGround::Canvas,
                                        ground_fill: cs.neutral.app_bg(),
                                        scroll_to_offset: jump,
                                    },
                                    |ui, rctx| {
                                        let Some(node) = nodes.iter().find(|n| n.id == rctx.row.id)
                                        else {
                                            return;
                                        };
                                        let is_open = st.scope_expanded.contains(&node.id);
                                        let has_kids =
                                            nodes.iter().any(|c| c.parent == Some(node.id));
                                        let mut row = FileRow::new(
                                            cs,
                                            btn_style,
                                            *file_style,
                                            FileIcon::Folder,
                                            node.name,
                                        )
                                        .ground(SurfaceGround::Canvas)
                                        .indent(
                                            rctx.row.depth as f32 * (indent_step * 0.85).round(),
                                        )
                                        .content_inset(rctx.content_inset)
                                        .state(if st.scope_selected == node.id {
                                            FileRowState::SelectedFocused
                                        } else {
                                            FileRowState::Rest
                                        })
                                        .id(Id::unique(("sd_sc_r", node.id, rctx.is_sticky)));
                                        if let Some(c) = rctx.corner_override {
                                            row = row.corner_override(c);
                                        }
                                        if has_kids {
                                            row = row.chevron(is_open);
                                        } else {
                                            row = row.reserve_chevron(true);
                                        }
                                        let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
                                        if out.chevron_clicked {
                                            clicked_sc = Some((node.id, true));
                                        } else if out.resp.clicked() {
                                            clicked_sc = Some((node.id, false));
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
                            if let Some((id, toggle)) = clicked_sc {
                                if toggle {
                                    if !st.scope_expanded.insert(id) {
                                        st.scope_expanded.remove(&id);
                                    }
                                } else {
                                    st.scope_selected = id;
                                }
                            }
                        },
                    );
                });
            });
        });
    });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

fn paint_scrub_pill(
    ui: &mut Ui, cs: &ColorSystem, el: crate::design_lab::kit::elements::DesignElements,
    right_x: f32, cy: f32, label: &str, salt: &str,
) -> (f32, bool) {
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        10.5,
        14.0,
        Weight::Regular,
        cs.neutral.text_low(),
        60.0,
        1,
        true,
        false,
    );
    let w = (m.box_rect.width() + 12.0).ceil();
    let h = 20.0;
    let r = Rect::from_min_size(pos2(right_x - w, cy - h * 0.5), vec2(w, h));
    let resp = ui.interact(r, Id::unique(salt), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let rad = el.corner.control_radius(h);
    let bg = if resp.hovered() { cs.neutral.ui_bg_hover() } else { cs.neutral.ui_bg() };
    ui.painter().rect_filled(r, rad, bg);
    ui.painter().rect_stroke(
        r,
        rad,
        Stroke::new(1.0, cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        r.center().x - m.box_rect.width() * 0.5,
        r.center().y + m.ascender_h * 0.5,
    );
    (w, resp.clicked())
}

// ---------------------------------------------------------------------------
// 3. Sticky Style Option Cards (5 orthogonal tokens)
// ---------------------------------------------------------------------------

fn show_sticky_style_options(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: &mut FileStyle, col_w: f32,
) {
    let cur = *file_style;
    let el = btn_style.elements;
    let chrome = cs.neutral.subtle_bg();

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Sticky depth cap (Off / Max 3 / Unlimited)
        list.choice(
            ui,
            "Sticky depth",
            "Pin stack cap",
            104.0,
            &mut file_style.sticky_folders,
            &captioned(StickyFolders::ALL, StickyFolders::label),
            |ui, c, sf| {
                let stage = c.preview_rect;
                let preview = Rect::from_center_size(
                    stage.center(),
                    vec2((stage.width() - 20.0).min(144.0), 62.0),
                );
                ui.painter().rect_filled(preview, 5.0, chrome);
                ui.painter().rect_stroke(
                    preview,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                let rows: &[(&str, f32, bool)] = match sf {
                    StickyFolders::Off => &[
                        ("Tokens.md", 14.0, false),
                        ("Inputs.md", 14.0, false),
                        ("Roadmap.md", 4.0, false),
                    ],
                    StickyFolders::Max3 => {
                        &[("Product", 0.0, true), ("Design", 7.0, true), ("Tokens.md", 14.0, false)]
                    }
                    StickyFolders::Unlimited => {
                        &[("Product", 0.0, true), ("Design", 6.0, true), ("Inputs", 12.0, true)]
                    }
                };
                let rh = 19.0;
                let mut last_stuck_y = None;
                for (i, (lbl, ind, stuck)) in rows.iter().enumerate() {
                    let rr = Rect::from_min_size(
                        pos2(preview.left() + 1.0, preview.top() + 2.0 + i as f32 * rh),
                        vec2(preview.width() - 2.0, rh),
                    );
                    if *stuck {
                        let pf = resolve_sticky_plate_fill(
                            cs,
                            cur.sticky_surface,
                            SurfaceGround::Chrome,
                            chrome,
                        );
                        ui.painter().rect_filled(rr, 0.0, pf);
                        last_stuck_y = Some(rr.bottom());
                    }
                    paint_mini_row(ui, cs, btn_style, rr, *ind, *stuck, lbl);
                }
                if let Some(sy) = last_stuck_y {
                    ui.painter().hline(
                        (preview.left() + 1.0)..=(preview.right() - 1.0),
                        sy,
                        Stroke::new(1.0, cs.neutral.border()),
                    );
                }
                false
            },
        );

        // 2. Sticky surface (MatchGround / Elevated / Frosted — saved per Light / Dark mode)
        list.choice(
            ui,
            "Sticky surface",
            "Per Light / Dark",
            104.0,
            &mut file_style.sticky_surface,
            &captioned(StickySurface::ALL, StickySurface::label),
            |ui, c, ss| {
                let stage = c.preview_rect;
                let preview = Rect::from_center_size(
                    stage.center(),
                    vec2((stage.width() - 20.0).min(144.0), 62.0),
                );
                ui.painter().rect_filled(preview, 5.0, chrome);
                let ghost_r = Rect::from_min_size(
                    pos2(preview.left() + 14.0, preview.top() + 10.0),
                    vec2(preview.width() - 28.0, 12.0),
                );
                if ss == StickySurface::Frosted {
                    ui.painter().rect_filled(
                        ghost_r,
                        3.0,
                        cs.neutral.text_high().gamma_multiply(0.28),
                    );
                }
                let hdr = Rect::from_min_size(
                    pos2(preview.left() + 1.0, preview.top() + 1.0),
                    vec2(preview.width() - 2.0, 24.0),
                );
                let hc = CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
                let pf = resolve_sticky_plate_fill(cs, ss, SurfaceGround::Chrome, chrome);
                ui.painter().rect_filled(hdr, hc, pf);
                paint_mini_row(ui, cs, btn_style, hdr, 0.0, true, "Design");
                let kid = Rect::from_min_size(
                    pos2(preview.left() + 1.0, hdr.bottom() + 4.0),
                    vec2(preview.width() - 2.0, 20.0),
                );
                paint_mini_row(ui, cs, btn_style, kid, 10.0, false, "Tokens.md");
                paint_sticky_edge_cue(
                    ui,
                    cs,
                    cur.sticky_separator,
                    hdr,
                    hc,
                    pf,
                    preview.shrink(1.0),
                    false,
                );
                ui.painter().rect_stroke(
                    preview,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                false
            },
        );

        // 4. Sticky bleed (Full-bleed vs Inset)
        list.choice(
            ui,
            "Sticky bleed",
            "Plate width",
            104.0,
            &mut file_style.sticky_bleed,
            &captioned(StickyBleed::ALL, StickyBleed::label),
            |ui, c, sb| {
                let stage = c.preview_rect;
                let preview = Rect::from_center_size(
                    stage.center(),
                    vec2((stage.width() - 24.0).min(196.0), 62.0),
                );
                ui.painter().rect_filled(preview, 5.0, chrome);
                let pf = resolve_sticky_plate_fill(
                    cs,
                    cur.sticky_surface,
                    SurfaceGround::Chrome,
                    chrome,
                );
                let hdr = match sb {
                    StickyBleed::FullBleed => Rect::from_min_size(
                        pos2(preview.left() + 1.0, preview.top() + 1.0),
                        vec2(preview.width() - 2.0, 23.0),
                    ),
                    StickyBleed::Inset => Rect::from_min_size(
                        pos2(preview.left() + 8.0, preview.top() + 5.0),
                        vec2(preview.width() - 16.0, 21.0),
                    ),
                };
                let hc = match sb {
                    StickyBleed::FullBleed => CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 },
                    StickyBleed::Inset => CornerRadius::same(4),
                };
                ui.painter().rect_filled(hdr, hc, pf);
                let inset_x = if sb == StickyBleed::FullBleed { 7.0 } else { 0.0 };
                paint_mini_row(ui, cs, btn_style, hdr, inset_x, true, "Design System");
                paint_sticky_edge_cue(
                    ui,
                    cs,
                    cur.sticky_separator,
                    hdr,
                    hc,
                    pf,
                    preview.shrink(1.0),
                    false,
                );
                let kid = Rect::from_min_size(
                    pos2(preview.left() + 8.0, hdr.bottom() + 5.0),
                    vec2(preview.width() - 16.0, 18.0),
                );
                ui.painter().rect_filled(kid, 4.0, cs.accent().ui_bg());
                paint_mini_row(ui, cs, btn_style, kid, 8.0, false, "TextInput Spec");
                ui.painter().rect_stroke(
                    preview,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                false
            },
        );

        // 5. Stack rhythm (Unified block vs Layered sheets)
        list.choice(
            ui,
            "Stack rhythm",
            "2+ pinned rows",
            104.0,
            &mut file_style.sticky_stacking,
            &captioned(StickyStacking::ALL, StickyStacking::label),
            |ui, c, ss| {
                let stage = c.preview_rect;
                let preview = Rect::from_center_size(
                    stage.center(),
                    vec2((stage.width() - 24.0).min(196.0), 62.0),
                );
                ui.painter().rect_filled(preview, 5.0, chrome);
                let pf = resolve_sticky_plate_fill(
                    cs,
                    cur.sticky_surface,
                    SurfaceGround::Chrome,
                    chrome,
                );
                let r1 = Rect::from_min_size(
                    pos2(preview.left() + 1.0, preview.top() + 1.0),
                    vec2(preview.width() - 2.0, 19.0),
                );
                let r2 = Rect::from_min_size(
                    pos2(preview.left() + 1.0, r1.bottom()),
                    vec2(preview.width() - 2.0, 19.0),
                );
                let c1 = CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
                ui.painter().rect_filled(r2, CornerRadius::ZERO, pf);
                paint_mini_row(ui, cs, btn_style, r2, 10.0, true, "Design System");
                ui.painter().rect_filled(r1, c1, pf);
                paint_mini_row(ui, cs, btn_style, r1, 0.0, true, "Product");
                if ss == StickyStacking::Layered {
                    paint_sticky_edge_cue(
                        ui,
                        cs,
                        cur.sticky_separator,
                        r1,
                        c1,
                        pf,
                        preview.shrink(1.0),
                        true,
                    );
                }
                paint_sticky_edge_cue(
                    ui,
                    cs,
                    cur.sticky_separator,
                    r2,
                    CornerRadius::ZERO,
                    pf,
                    preview.shrink(1.0),
                    false,
                );
                let kid = Rect::from_min_size(
                    pos2(preview.left() + 1.0, r2.bottom() + 3.0),
                    vec2(preview.width() - 2.0, 17.0),
                );
                paint_mini_row(ui, cs, btn_style, kid, 20.0, false, "TextInput.md");
                ui.painter().rect_stroke(
                    preview,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                false
            },
        );
    });
}

fn paint_mini_row(
    ui: &Ui, cs: &ColorSystem, btn_style: ButtonStyle, rect: Rect, indent: f32, is_folder: bool,
    label: &str,
) {
    let cy = rect.center().y;
    let x = rect.left() + 7.0 + indent;
    let glyph = if is_folder { phosphor::FOLDER_OPEN } else { phosphor::FILE_TEXT };
    let icon_col = if is_folder { cs.neutral.text_low() } else { cs.muted_text };
    paint_icon_centered(
        ui.painter(),
        pos2(x + 4.0, cy),
        glyph,
        10.5,
        btn_style.elements.icon_style,
        icon_col,
    );
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        10.5,
        13.0,
        if is_folder { Weight::Strong } else { Weight::Regular },
        if is_folder { cs.neutral.text_high() } else { cs.neutral.text_low() },
        (rect.right() - x - 14.0).max(20.0),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, x + 13.0, cy + m.ascender_h * 0.5);
}
