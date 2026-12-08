//! Interactive Sidebar workbench page — sidebar ground (Tinted vs Pure White
//! vs Floating Dual Cards, saved per Light / Dark mode), open/close motion
//! (Push Slide, Overlay Drawer, Spring Reveal, Instant), collapsed accessibility
//! (Toggle Only, Edge Hover Peek, 44pt Icon Rail), draggable resize sash, and
//! sidebar navigation rhythm.

use std::collections::HashSet;

use egui::{
    Color32, CornerRadius, CursorIcon, Id, Rect, Sense, Shadow, Stroke, StrokeKind, Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::scaffold::context_label;
use super::scaffold::section_head;
use super::scaffold::{captioned, option_list};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, SurfaceGround, activated};
use crate::design_lab::kit::chrome::{indent_guide_hover_alpha, paint_indent_guides, rect_hovered};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::{DesignElements, paint_icon_centered};
use crate::design_lab::kit::file_icons::FileIcon;
use crate::design_lab::kit::file_row::{
    FileRow, FileRowState, FileStyle, SidebarNav, paint_vault_icon,
};
use crate::design_lab::kit::file_tree::show_file_tree_shell;
use crate::design_lab::kit::input::InputStyle;
use crate::design_lab::kit::sidebar::{
    CollapsedAccess, SidebarAnim, SidebarGround, SidebarMotion, SidebarResizeEdge, SidebarStyle,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::sticky::{
    RowGeom, StickyFlatRow, StickyViewportOpts, paint_sticky_viewport,
};
use crate::design_lab::kit::surface::surface_box;
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

pub enum SidebarPageAction {
    None,
    SwitchMode(Mode),
    CopyModeToOther,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SbTab {
    Files,
    Recents,
    Shared,
}

#[derive(Clone, Debug)]
struct SbNode {
    id: u32,
    parent: Option<u32>,
    icon: FileIcon,
    name: &'static str,
    body: &'static str,
}

impl SbNode {
    fn is_folder(&self) -> bool {
        self.icon == FileIcon::Folder
    }
}

fn sidebar_demo_nodes() -> Vec<SbNode> {
    vec![
        SbNode {
            id: 1,
            parent: None,
            icon: FileIcon::Folder,
            name: "Product",
            body: "Product architecture, design tokens, and interaction specs for Lockbook Desktop.",
        },
        SbNode {
            id: 2,
            parent: Some(1),
            icon: FileIcon::Folder,
            name: "Design System",
            body: "12-step neutral & accent scales, surface grounds, and shared component primitives.",
        },
        SbNode {
            id: 3,
            parent: Some(2),
            icon: FileIcon::Note,
            name: "Sidebar Ergonomics.md",
            body: "A sidebar should stay invisible while writing, glide open without reflowing its own labels, and stay reachable on demand via ⌘\\, left-edge peek, or a compact icon rail.",
        },
        SbNode {
            id: 4,
            parent: Some(2),
            icon: FileIcon::Note,
            name: "Sticky Folders.md",
            body: "Ancestor folders pin smoothly on scroll with boundary-push physics, a 7-row minimum viewport floor, and polarity-native contact shadows in Light mode.",
        },
        SbNode {
            id: 5,
            parent: Some(2),
            icon: FileIcon::Drawing,
            name: "Layout Split.svg",
            body: "Pure white sidebar vs tinted chrome vs dual floating cards on a subtle mat.",
        },
        SbNode {
            id: 6,
            parent: Some(2),
            icon: FileIcon::Image,
            name: "Icon Contrast.png",
            body: "Comparing vault icon pop on N1 pure white versus N2 tinted chrome.",
        },
        SbNode {
            id: 7,
            parent: Some(1),
            icon: FileIcon::Note,
            name: "Roadmap Q3.md",
            body: "Desktop v2 milestones: Design System, File Tree, Inputs, Sidebar, and Unified Settings.",
        },
        SbNode {
            id: 8,
            parent: None,
            icon: FileIcon::Folder,
            name: "Engineering",
            body: "Core sync engine, encryption, and cross-platform rendering internals.",
        },
        SbNode {
            id: 9,
            parent: Some(8),
            icon: FileIcon::Code,
            name: "sidebar_resize.rs",
            body: "Fixed-width slide-out clip, grab sash policy, and resting width persistence.",
        },
        SbNode {
            id: 10,
            parent: Some(8),
            icon: FileIcon::Pdf,
            name: "Sync Protocol.pdf",
            body: "End-to-end encrypted file tree synchronization specification.",
        },
        SbNode {
            id: 11,
            parent: None,
            icon: FileIcon::Folder,
            name: "Personal",
            body: "Daily notes, reading list, and travel drafts.",
        },
        SbNode {
            id: 12,
            parent: Some(11),
            icon: FileIcon::Note,
            name: "Reading List.md",
            body: "Interface essays, typography notes, and macOS HIG references.",
        },
    ]
}

fn flatten_sb(
    nodes: &[SbNode], expanded: &HashSet<u32>, parent: Option<u32>, depth: usize,
    out: &mut Vec<StickyFlatRow>,
) {
    for n in nodes.iter().filter(|n| n.parent == parent) {
        out.push(StickyFlatRow { id: n.id, depth, is_folder: n.is_folder() });
        if n.is_folder() && expanded.contains(&n.id) {
            flatten_sb(nodes, expanded, Some(n.id), depth + 1, out);
        }
    }
}

#[derive(Clone, Debug)]
struct SidebarPlaygroundState {
    open: bool,
    peeking: bool,
    peek_pinned_demo: bool,
    open_anim: SidebarAnim,
    peek_anim: SidebarAnim,
    width: f32,
    tab: SbTab,
    expanded: HashSet<u32>,
    selected_id: u32,
    seeded_scroll: bool,
    scroll_jump: Option<f32>,
}

impl Default for SidebarPlaygroundState {
    fn default() -> Self {
        Self {
            open: true,
            peeking: false,
            peek_pinned_demo: false,
            open_anim: SidebarAnim::settled(1.0),
            peek_anim: SidebarAnim::settled(0.0),
            width: 244.0,
            tab: SbTab::Files,
            expanded: [1, 2, 8, 11].into_iter().collect(),
            selected_id: 3,
            seeded_scroll: false,
            scroll_jump: None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: &mut FileStyle,
    sidebar_style: &mut SidebarStyle, input_style: InputStyle, left_x: f32, col_w: f32,
) -> SidebarPageAction {
    let mut action = SidebarPageAction::None;
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    let state_id = Id::unique("design_lab_sidebar_playground_state");
    let mut st = ui.ctx().data(|d| {
        d.get_temp::<SidebarPlaygroundState>(state_id)
            .unwrap_or_default()
    });

    if !st.seeded_scroll {
        st.seeded_scroll = true;
        let stride = file_style.density.single_height() + file_style.row_gap.pts();
        st.scroll_jump = Some(stride * 1.45);
    }

    // ---------------------------------------------------------------
    // Page Header + Per-Mode Persistence Banner
    // ---------------------------------------------------------------
    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Sidebar", col_w, 2);
    vgap(ui, Space::S12);

    let intro = "The sidebar is the way in to everything you have written. It should open easily, step aside fully, and never be hard to bring back. Press ⌘\\ to toggle the lab's own sidebar.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);

    vgap(ui, Space::S16);
    let mode_lbl = match cs.mode {
        Mode::Light => "Light",
        Mode::Dark => "Dark",
    };
    let other_mode = match cs.mode {
        Mode::Light => Mode::Dark,
        Mode::Dark => Mode::Light,
    };
    let other_lbl = match other_mode {
        Mode::Light => "Light",
        Mode::Dark => "Dark",
    };
    surface_box(
        ui,
        cs,
        btn_style.elements.surface,
        col_w,
        Space::S12.pts(),
        btn_style.elements.corner.surface_radius(),
        cs.neutral.subtle_bg(),
        cs.neutral.border_subtle(),
        |ui, w| {
            ui.horizontal(|ui| {
                ui.set_width(w);
                let msg = format!("Editing {mode_lbl} mode · sidebar ground saves per mode");
                paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, &msg, w - 210.0, 1);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                    let copy_lbl = format!("Copy to {other_lbl}");
                    let cp = Button::ghost(cs, &copy_lbl)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .id(Id::unique("sb_copy_mode"))
                        .show(ui);
                    if activated(&cp) {
                        action = SidebarPageAction::CopyModeToOther;
                    }
                    let sw_lbl = format!("Switch to {other_lbl}");
                    let sw = Button::secondary(cs, &sw_lbl)
                        .style(btn_style)
                        .size(ButtonSize::Compact)
                        .plate_fill(cs.neutral.subtle_bg())
                        .id(Id::unique("sb_switch_mode"))
                        .show(ui);
                    if activated(&sw) {
                        action = SidebarPageAction::SwitchMode(other_mode);
                    }
                });
            });
        },
    );

    // ---------------------------------------------------------------
    // 01 · Sidebar Options
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · SIDEBAR OPTIONS",
        "Ground, motion, collapsed state, divider, and view switch",
    );
    show_sidebar_options(ui, cs, btn_style, file_style, sidebar_style, col_w);

    // ---------------------------------------------------------------
    // 02 · Interactive Sidebar Playground
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · LIVE WINDOW",
        "A miniature window: toggle, peek at the edge, drag to resize",
    );
    show_playground(ui, cs, btn_style, *file_style, *sidebar_style, &mut st, col_w);

    // ---------------------------------------------------------------
    // 03 · Collapsed States Side-by-Side
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · COLLAPSED COMPARED",
        "Three collapsed behaviors, side by side",
    );
    show_collapsed_comparison(ui, cs, btn_style, *sidebar_style, col_w);

    // ---------------------------------------------------------------
    // 04 · The File Tree in the Shell
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · FULL SIDEBAR",
        "The complete, working file tree in its sidebar",
    );
    show_file_tree_shell(ui, cs, btn_style, *file_style, input_style, sidebar_style.ground, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
    action
}

// ---------------------------------------------------------------------------
// 01 · Sidebar Options
// ---------------------------------------------------------------------------

fn show_sidebar_options(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: &mut FileStyle,
    sb: &mut SidebarStyle, col_w: f32,
) {
    let el = btn_style.elements;
    let cur = *sb;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Sidebar ground (Per Light / Dark)
        list.choice(
            ui,
            "Sidebar ground",
            "Per Light / Dark",
            104.0,
            &mut sb.ground,
            &captioned(SidebarGround::ALL, SidebarGround::label),
            |ui, c, g| {
                let win = Rect::from_center_size(
                    c.preview_rect.center(),
                    vec2((c.preview_rect.width() - 20.0).min(156.0), 62.0),
                );
                paint_ground_mini(ui, cs, el, win, g);
                false
            },
        );

        // 2. Open / close motion
        list.choice(
            ui,
            "Open / close",
            "Motion model",
            104.0,
            &mut sb.motion,
            &captioned(SidebarMotion::ALL, SidebarMotion::label),
            |ui, c, m| {
                let win = Rect::from_center_size(
                    c.preview_rect.center(),
                    vec2((c.preview_rect.width() - 14.0).min(120.0), 58.0),
                );
                paint_motion_mini(ui, cs, win, cur.ground, m);
                false
            },
        );

        // 3. Collapsed access
        list.choice(
            ui,
            "While collapsed",
            "Reachability",
            104.0,
            &mut sb.collapsed_access,
            &captioned(CollapsedAccess::ALL, CollapsedAccess::label),
            |ui, c, ca| {
                let win = Rect::from_center_size(
                    c.preview_rect.center(),
                    vec2((c.preview_rect.width() - 20.0).min(156.0), 62.0),
                );
                paint_collapsed_mini(ui, cs, el, win, cur.ground, ca);
                false
            },
        );

        // 4. Resize divider
        list.choice(
            ui,
            "Resize divider",
            "Hover & drag",
            104.0,
            &mut sb.resize_edge,
            &captioned(SidebarResizeEdge::ALL, SidebarResizeEdge::label),
            |ui, c, re| {
                let win = Rect::from_center_size(
                    c.preview_rect.center(),
                    vec2((c.preview_rect.width() - 20.0).min(156.0), 62.0),
                );
                let split_x = win.left() + win.width() * 0.42;
                let left_r = Rect::from_min_max(win.min, pos2(split_x, win.bottom()));
                ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
                ui.painter().rect_filled(
                    left_r,
                    CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 },
                    cur.ground.sidebar_fill(cs),
                );
                match re {
                    SidebarResizeEdge::HairlineGlow => {
                        ui.painter().vline(
                            split_x,
                            (win.top() + 1.0)..=(win.bottom() - 1.0),
                            Stroke::new(2.0, cs.accent().solid()),
                        );
                    }
                    SidebarResizeEdge::PillHandle => {
                        ui.painter().vline(
                            split_x,
                            (win.top() + 1.0)..=(win.bottom() - 1.0),
                            Stroke::new(1.0, cs.neutral.border_subtle()),
                        );
                        let pill =
                            Rect::from_center_size(pos2(split_x, win.center().y), vec2(4.0, 22.0));
                        ui.painter()
                            .rect_filled(pill, 2.0, cs.neutral.border_hover());
                    }
                    SidebarResizeEdge::MinimalCursor => {
                        ui.painter().vline(
                            split_x,
                            (win.top() + 1.0)..=(win.bottom() - 1.0),
                            Stroke::new(1.0, cs.neutral.border_subtle()),
                        );
                        paint_icon_centered(
                            ui.painter(),
                            pos2(split_x, win.center().y),
                            phosphor::ARROWS_HORIZONTAL,
                            12.0,
                            el.icon_style,
                            cs.neutral.text_low(),
                        );
                    }
                }
                ui.painter().rect_stroke(
                    win,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                false
            },
        );

        // 5. Sidebar nav (stored on FileStyle, where the tree shell reads it)
        list.choice(
            ui,
            "Sidebar nav",
            "Views inside",
            104.0,
            &mut file_style.sidebar_nav,
            &captioned(SidebarNav::ALL, SidebarNav::label),
            |ui, c, nav| {
                let win = Rect::from_center_size(
                    c.preview_rect.center(),
                    vec2((c.preview_rect.width() - 28.0).min(196.0), 62.0),
                );
                ui.painter()
                    .rect_filled(win, 5.0, cur.ground.sidebar_fill(cs));
                ui.painter().rect_stroke(
                    win,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                match nav {
                    SidebarNav::Segmented => {
                        let seg = Rect::from_min_size(
                            pos2(win.left() + 8.0, win.top() + 7.0),
                            vec2(win.width() - 16.0, 17.0),
                        );
                        ui.painter().rect_filled(seg, 4.0, cs.neutral.ui_bg());
                        let pill = Rect::from_min_size(
                            pos2(seg.left() + 2.0, seg.top() + 2.0),
                            vec2(seg.width() / 3.0 - 2.0, seg.height() - 4.0),
                        );
                        ui.painter().rect_filled(pill, 3.0, cs.neutral.app_bg());
                        for (i, lbl) in ["Files", "Recents", "Shared"].iter().enumerate() {
                            let cx = seg.left() + (i as f32 + 0.5) * (seg.width() / 3.0);
                            let (sh, m) = prepare_custom(
                                ui.ctx(),
                                lbl,
                                9.5,
                                12.0,
                                if i == 0 { Weight::Strong } else { Weight::Regular },
                                if i == 0 { cs.neutral.text_high() } else { cs.muted_text },
                                56.0,
                                1,
                                false,
                                false,
                            );
                            paint_on_baseline(
                                ui.painter(),
                                sh,
                                m,
                                cx - m.box_rect.width() * 0.5,
                                seg.center().y + m.ascender_h * 0.5,
                            );
                        }
                        for row in 0..2 {
                            let bar = Rect::from_min_size(
                                pos2(
                                    win.left() + 12.0 + row as f32 * 10.0,
                                    win.top() + 32.0 + row as f32 * 12.0,
                                ),
                                vec2(78.0 - row as f32 * 12.0, 5.0),
                            );
                            ui.painter().rect_filled(bar, 2.5, cs.neutral.border());
                        }
                    }
                    SidebarNav::Unified => {
                        for (i, lbl) in ["PINNED", "VAULT", "SHARED"].iter().enumerate() {
                            let y = win.top() + 8.0 + i as f32 * 17.0;
                            let (sh, m) = prepare_custom(
                                ui.ctx(),
                                lbl,
                                9.0,
                                11.0,
                                Weight::Strong,
                                cs.muted_text,
                                60.0,
                                1,
                                true,
                                false,
                            );
                            paint_on_baseline(ui.painter(), sh, m, win.left() + 10.0, y + 8.0);
                            let bar = Rect::from_min_size(
                                pos2(win.left() + 62.0, y + 3.0),
                                vec2(win.width() - 74.0 - i as f32 * 14.0, 5.0),
                            );
                            ui.painter().rect_filled(bar, 2.5, cs.neutral.border());
                        }
                    }
                }
                false
            },
        );
    });
}

fn paint_ground_mini(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, win: Rect, ground: SidebarGround,
) {
    let mat = ground.mat_fill(cs);
    ui.painter().rect_filled(win, 5.0, mat);

    let (sb_r, ed_r, r_pane) = match ground {
        SidebarGround::FloatingCard => {
            let p = 5.0;
            let gap = 5.0;
            let sw = (win.width() - p * 2.0 - gap) * 0.40;
            let sb = Rect::from_min_size(
                pos2(win.left() + p, win.top() + p),
                vec2(sw, win.height() - p * 2.0),
            );
            let ed = Rect::from_min_max(
                pos2(sb.right() + gap, win.top() + p),
                pos2(win.right() - p, win.bottom() - p),
            );
            (sb, ed, 4.0)
        }
        SidebarGround::Tinted | SidebarGround::PureWhite => {
            let split = win.left() + win.width() * 0.42;
            let sb = Rect::from_min_max(win.min, pos2(split, win.bottom()));
            let ed = Rect::from_min_max(pos2(split, win.top()), win.max);
            (sb, ed, 0.0)
        }
    };

    if ground == SidebarGround::FloatingCard {
        let shadow = Shadow {
            offset: [0, 1],
            blur: 4,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(
                0,
                0,
                0,
                if cs.mode == Mode::Light { 18 } else { 70 },
            ),
        };
        ui.painter().add(shadow.as_shape(sb_r, r_pane));
        ui.painter().add(shadow.as_shape(ed_r, r_pane));
        ui.painter()
            .rect_filled(sb_r, r_pane, ground.sidebar_fill(cs));
        ui.painter().rect_filled(ed_r, r_pane, cs.neutral.app_bg());
        ui.painter().rect_stroke(
            sb_r,
            r_pane,
            Stroke::new(1.0, cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
        ui.painter().rect_stroke(
            ed_r,
            r_pane,
            Stroke::new(1.0, cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(
            sb_r,
            CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 },
            ground.sidebar_fill(cs),
        );
        ui.painter().rect_filled(
            ed_r,
            CornerRadius { nw: 0, ne: 5, sw: 0, se: 5 },
            cs.neutral.app_bg(),
        );
        ui.painter().vline(
            sb_r.right(),
            (win.top() + 1.0)..=(win.bottom() - 1.0),
            Stroke::new(1.0, cs.neutral.border_subtle()),
        );
    }

    // Colored folder icons inside mini sidebar so icon pop is directly comparable!
    for i in 0..3 {
        let y = sb_r.top() + 11.0 + i as f32 * 14.0;
        if i == 1 {
            let sel = Rect::from_min_size(
                pos2(sb_r.left() + 4.0, y - 5.5),
                vec2(sb_r.width() - 8.0, 11.0),
            );
            ui.painter().rect_filled(sel, 3.0, cs.accent().ui_bg());
        }
        paint_vault_icon(
            ui,
            pos2(sb_r.left() + 11.0, y),
            9.0,
            if i < 2 { FileIcon::Folder } else { FileIcon::Note },
            el,
            cs,
            false,
            None,
        );
        let bar = Rect::from_min_size(
            pos2(sb_r.left() + 19.0, y - 2.0),
            vec2((sb_r.width() - 26.0).max(10.0), 4.0),
        );
        ui.painter().rect_filled(
            bar,
            2.0,
            if i == 1 { cs.accent().text_low() } else { cs.neutral.border_hover() },
        );
    }

    // Mini editorial prose lines on right
    let ex = ed_r.left() + 10.0;
    let ew = (ed_r.width() - 20.0).max(16.0);
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(ex, ed_r.top() + 10.0), vec2(ew * 0.65, 5.5)),
        2.5,
        cs.neutral.text_high().gamma_multiply(0.75),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(ex, ed_r.top() + 22.0), vec2(ew, 3.5)),
        1.5,
        cs.neutral.border(),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(ex, ed_r.top() + 30.0), vec2(ew * 0.85, 3.5)),
        1.5,
        cs.neutral.border(),
    );

    ui.painter().rect_stroke(
        win,
        5.0,
        Stroke::new(1.0, cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
}

fn paint_motion_mini(
    ui: &Ui, cs: &ColorSystem, win: Rect, ground: SidebarGround, motion: SidebarMotion,
) {
    ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
    let sb_w = win.width() * 0.44;
    let sb_r = Rect::from_min_size(win.min, vec2(sb_w, win.height()));

    match motion {
        SidebarMotion::PushSlide => {
            ui.painter().rect_filled(
                sb_r,
                CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 },
                ground.sidebar_fill(cs),
            );
            ui.painter().vline(
                sb_r.right(),
                (win.top() + 1.0)..=(win.bottom() - 1.0),
                Stroke::new(1.0, cs.neutral.border()),
            );
            // Pushed editor lines shifted right with arrow cue
            let ax = sb_r.right() + 7.0;
            ui.painter().hline(
                ax..=(ax + 12.0),
                win.center().y,
                Stroke::new(1.5, cs.accent().solid()),
            );
            ui.painter().line_segment(
                [pos2(ax + 8.0, win.center().y - 3.5), pos2(ax + 12.0, win.center().y)],
                Stroke::new(1.5, cs.accent().solid()),
            );
            ui.painter().line_segment(
                [pos2(ax + 8.0, win.center().y + 3.5), pos2(ax + 12.0, win.center().y)],
                Stroke::new(1.5, cs.accent().solid()),
            );
            for row in 0..3 {
                let y = win.top() + 14.0 + row as f32 * 13.0;
                ui.painter().rect_filled(
                    Rect::from_min_size(pos2(ax + 18.0, y), vec2(26.0, 4.0)),
                    2.0,
                    cs.neutral.border(),
                );
            }
        }
        SidebarMotion::OverlayDrawer => {
            // Stationary full-width prose lines extending underneath drawer
            for row in 0..3 {
                let y = win.top() + 14.0 + row as f32 * 13.0;
                ui.painter().rect_filled(
                    Rect::from_min_size(pos2(win.left() + 14.0, y), vec2(win.width() - 28.0, 4.0)),
                    2.0,
                    cs.neutral.border(),
                );
            }
            // Elevated overlay drawer with cast shadow over the text
            let sh = Shadow {
                offset: [3, 0],
                blur: 8,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    if cs.mode == Mode::Light { 34 } else { 120 },
                ),
            };
            let clip = win.shrink(1.0);
            ui.painter()
                .with_clip_rect(clip)
                .add(sh.as_shape(sb_r, CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 }));
            ui.painter().rect_filled(
                sb_r,
                CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 },
                ground.sidebar_fill(cs),
            );
            ui.painter().vline(
                sb_r.right(),
                (win.top() + 1.0)..=(win.bottom() - 1.0),
                Stroke::new(1.0, cs.accent().border()),
            );
        }
        SidebarMotion::SpringReveal => {
            ui.painter().rect_filled(
                sb_r,
                CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 },
                ground.sidebar_fill(cs),
            );
            ui.painter().vline(
                sb_r.right(),
                (win.top() + 1.0)..=(win.bottom() - 1.0),
                Stroke::new(1.0, cs.neutral.border()),
            );
            // Smooth eased curve graphic in right pane
            let x0 = sb_r.right() + 9.0;
            let x1 = win.right() - 9.0;
            let y0 = win.bottom() - 13.0;
            let y1 = win.top() + 13.0;
            let mut pts = Vec::with_capacity(14);
            for i in 0..=12 {
                let u = i as f32 / 12.0;
                let e = SidebarMotion::SpringReveal.ease(u);
                pts.push(pos2(x0 + (x1 - x0) * u, y0 + (y1 - y0) * e));
            }
            ui.painter()
                .add(egui::Shape::line(pts, Stroke::new(1.75, cs.accent().solid())));
        }
        SidebarMotion::Instant => {
            ui.painter().rect_filled(
                sb_r,
                CornerRadius { nw: 5, ne: 0, sw: 5, se: 0 },
                ground.sidebar_fill(cs),
            );
            ui.painter().vline(
                sb_r.right(),
                (win.top() + 1.0)..=(win.bottom() - 1.0),
                Stroke::new(1.0, cs.neutral.border()),
            );
            // Crisp step wave (0ms snap)
            let x0 = sb_r.right() + 10.0;
            let xm = (x0 + win.right() - 10.0) * 0.5;
            let x1 = win.right() - 10.0;
            let y0 = win.bottom() - 14.0;
            let y1 = win.top() + 14.0;
            ui.painter().add(egui::Shape::line(
                vec![pos2(x0, y0), pos2(xm, y0), pos2(xm, y1), pos2(x1, y1)],
                Stroke::new(1.75, cs.accent().solid()),
            ));
        }
    }
    ui.painter().rect_stroke(
        win,
        5.0,
        Stroke::new(1.0, cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
}

fn paint_collapsed_mini(
    ui: &Ui, cs: &ColorSystem, el: DesignElements, win: Rect, ground: SidebarGround,
    ca: CollapsedAccess,
) {
    ui.painter().rect_filled(win, 5.0, cs.neutral.app_bg());
    // Mini titlebar
    let tb_h = 14.0;
    ui.painter().hline(
        win.left()..=win.right(),
        win.top() + tb_h,
        Stroke::new(1.0, cs.neutral.border_subtle()),
    );
    let tog = Rect::from_min_size(pos2(win.left() + 6.0, win.top() + 3.0), vec2(12.0, 8.0));
    ui.painter().rect_filled(
        tog,
        2.0,
        if ca == CollapsedAccess::ToggleOnly { cs.accent().ui_bg() } else { cs.neutral.ui_bg() },
    );
    ui.painter().rect_stroke(
        tog,
        2.0,
        Stroke::new(
            1.0,
            if ca == CollapsedAccess::ToggleOnly {
                cs.accent().border()
            } else {
                cs.neutral.border_subtle()
            },
        ),
        StrokeKind::Inside,
    );

    match ca {
        CollapsedAccess::ToggleOnly => {
            // Centered wide writing measure
            let mx = win.center().x - 38.0;
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 23.0), vec2(48.0, 5.0)),
                2.5,
                cs.neutral.text_high().gamma_multiply(0.7),
            );
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 34.0), vec2(76.0, 3.5)),
                1.5,
                cs.neutral.border(),
            );
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 42.0), vec2(64.0, 3.5)),
                1.5,
                cs.neutral.border(),
            );
        }
        CollapsedAccess::EdgePeek => {
            // Subtle accent left-edge hover trigger + peeking translucent drawer shadow
            let peek_r = Rect::from_min_max(
                pos2(win.left() + 1.0, win.top() + tb_h + 1.0),
                pos2(win.left() + 46.0, win.bottom() - 1.0),
            );
            let sh = Shadow {
                offset: [3, 0],
                blur: 8,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    if cs.mode == Mode::Light { 28 } else { 110 },
                ),
            };
            ui.painter()
                .with_clip_rect(win.shrink(1.0))
                .add(sh.as_shape(peek_r, 0.0));
            ui.painter().rect_filled(
                peek_r,
                CornerRadius { nw: 0, ne: 0, sw: 4, se: 0 },
                ground.sidebar_fill(cs),
            );
            ui.painter().vline(
                win.left() + 2.0,
                (win.top() + tb_h + 8.0)..=(win.bottom() - 8.0),
                Stroke::new(2.0, cs.accent().solid()),
            );
            ui.painter().vline(
                peek_r.right(),
                (win.top() + tb_h + 1.0)..=(win.bottom() - 1.0),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
            for i in 0..3 {
                let y = peek_r.top() + 9.0 + i as f32 * 11.0;
                ui.painter().rect_filled(
                    Rect::from_min_size(
                        pos2(peek_r.left() + 8.0, y),
                        vec2(28.0 - i as f32 * 4.0, 3.5),
                    ),
                    1.5,
                    cs.neutral.border_hover(),
                );
            }
            let mx = peek_r.right() + 14.0;
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 24.0), vec2(44.0, 5.0)),
                2.5,
                cs.neutral.text_high().gamma_multiply(0.6),
            );
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 35.0), vec2(68.0, 3.5)),
                1.5,
                cs.neutral.border(),
            );
        }
        CollapsedAccess::IconRail => {
            let rail = Rect::from_min_max(
                pos2(win.left() + 1.0, win.top() + tb_h + 1.0),
                pos2(win.left() + 20.0, win.bottom() - 1.0),
            );
            ui.painter().rect_filled(
                rail,
                CornerRadius { nw: 0, ne: 0, sw: 4, se: 0 },
                ground.sidebar_fill(cs),
            );
            ui.painter().vline(
                rail.right(),
                (win.top() + tb_h + 1.0)..=(win.bottom() - 1.0),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
            for (i, ic) in [phosphor::FOLDER, phosphor::CLOCK, phosphor::USERS]
                .iter()
                .enumerate()
            {
                paint_icon_centered(
                    ui.painter(),
                    pos2(rail.center().x, rail.top() + 10.0 + i as f32 * 12.0),
                    ic,
                    8.5,
                    el.icon_style,
                    if i == 0 { cs.accent().solid() } else { cs.muted_text },
                );
            }
            let mx = rail.right() + 22.0;
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 24.0), vec2(50.0, 5.0)),
                2.5,
                cs.neutral.text_high().gamma_multiply(0.7),
            );
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(mx, win.top() + 35.0), vec2(74.0, 3.5)),
                1.5,
                cs.neutral.border(),
            );
        }
    }
    ui.painter().rect_stroke(
        win,
        5.0,
        Stroke::new(1.0, cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
}

// ---------------------------------------------------------------------------
// 02 · Interactive Sidebar Playground
// ---------------------------------------------------------------------------

fn show_playground(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, sb: SidebarStyle,
    st: &mut SidebarPlaygroundState, col_w: f32,
) {
    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let now = ui.ctx().input(|i| i.time);
    let nodes = sidebar_demo_nodes();

    // Advance open & peek animations
    let (open_t, moving_o) = st
        .open_anim
        .step(if st.open { 1.0 } else { 0.0 }, now, sb.motion);
    let peek_target = if !st.open
        && sb.collapsed_access == CollapsedAccess::EdgePeek
        && (st.peeking || st.peek_pinned_demo)
    {
        1.0
    } else {
        0.0
    };
    let (peek_t, moving_p) = st
        .peek_anim
        .step(peek_target, now, SidebarMotion::OverlayDrawer);
    if moving_o || moving_p {
        ui.ctx().request_repaint();
    }

    let win_h = 446.0;
    let tb_h = 38.0;
    let mat_fill = sb.ground.mat_fill(cs);

    surface_box(ui, cs, surface, col_w, 0.0, surf_r, mat_fill, cs.neutral.border(), |ui, w| {
        let win_min = ui.cursor().min;
        let win_rect = Rect::from_min_size(win_min, vec2(w, win_h));
        ui.allocate_exact_size(vec2(w, win_h), Sense::hover());

        // ── 1. Titlebar ─────────────────────────────────────────────────
        let tb_rect = Rect::from_min_size(win_min, vec2(w, tb_h));
        let tb_fill = match sb.ground {
            SidebarGround::Tinted => cs.neutral.subtle_bg(),
            SidebarGround::PureWhite => cs.neutral.app_bg(),
            SidebarGround::FloatingCard => cs.neutral.subtle_bg(),
        };
        let top_cr =
            CornerRadius { nw: surf_r.round() as u8, ne: surf_r.round() as u8, sw: 0, se: 0 };
        ui.painter().rect_filled(tb_rect, top_cr, tb_fill);
        if sb.ground != SidebarGround::FloatingCard {
            ui.painter().hline(
                tb_rect.left()..=tb_rect.right(),
                tb_rect.bottom(),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
        }

        // Traffic lights
        for i in 0..3 {
            ui.painter().circle_filled(
                pos2(tb_rect.left() + 16.0 + i as f32 * 14.0, tb_rect.center().y),
                4.5,
                cs.neutral.border(),
            );
        }

        // Dedicated Sidebar Toggle button (never ambiguous!)
        let tog_rect = Rect::from_center_size(
            pos2(tb_rect.left() + 72.0, tb_rect.center().y),
            vec2(26.0, 24.0),
        );
        let tog_resp = ui.interact(tog_rect, Id::unique("sb_pg_toggle"), Sense::click());
        if tog_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if tog_resp.clicked() {
            st.open = !st.open;
            st.peeking = false;
            st.peek_pinned_demo = false;
        }
        let tog_r = el.corner.control_radius(24.0);
        if st.open {
            ui.painter()
                .rect_filled(tog_rect, tog_r, cs.accent().ui_bg());
        } else if tog_resp.hovered() {
            ui.painter()
                .rect_filled(tog_rect, tog_r, cs.neutral.ui_bg_hover());
        }
        paint_icon_centered(
            ui.painter(),
            tog_rect.center(),
            phosphor::SIDEBAR_SIMPLE,
            14.5,
            el.icon_style,
            if st.open { cs.accent().text_high() } else { cs.neutral.text_low() },
        );

        // Active document title centered-left
        let active_node = nodes
            .iter()
            .find(|n| n.id == st.selected_id)
            .unwrap_or(&nodes[2]);
        let (tsh, tm) = prepare_custom(
            ui.ctx(),
            active_node.name,
            12.5,
            16.0,
            Weight::Strong,
            cs.neutral.text_high(),
            220.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            tsh,
            tm,
            tb_rect.left() + 102.0,
            tb_rect.center().y + tm.ascender_h * 0.5,
        );

        // Live state pill + quick test buttons on titlebar right
        let state_text = if st.open {
            format!("Open · {}pt", st.width.round() as i32)
        } else if peek_t > 0.05 {
            "Peeking · Hover".into()
        } else if sb.collapsed_access == CollapsedAccess::IconRail {
            "Collapsed · Rail 44pt".into()
        } else if sb.collapsed_access == CollapsedAccess::EdgePeek {
            "Collapsed · Hover left edge".into()
        } else {
            "Collapsed · ⌘\\".into()
        };
        let mut rx = tb_rect.right() - 10.0;
        // Quick "Test Peek" button when EdgePeek is active
        if sb.collapsed_access == CollapsedAccess::EdgePeek {
            let lbl = if st.peek_pinned_demo { "Dismiss peek" } else { "Preview peek" };
            let (pw, clicked) = paint_tb_pill(
                ui,
                cs,
                el,
                rx,
                tb_rect.center().y,
                lbl,
                st.peek_pinned_demo,
                "sb_pg_peek_btn",
            );
            if clicked {
                if st.peek_pinned_demo {
                    st.peek_pinned_demo = false;
                    st.peeking = false;
                } else {
                    st.open = false;
                    st.peek_pinned_demo = true;
                }
            }
            rx -= pw + 6.0;
        }
        let (cw, c_clicked) = paint_tb_pill(
            ui,
            cs,
            el,
            rx,
            tb_rect.center().y,
            if st.open { "Collapse" } else { "Expand" },
            false,
            "sb_pg_collapse_btn",
        );
        if c_clicked {
            st.open = !st.open;
            st.peeking = false;
            st.peek_pinned_demo = false;
        }
        rx -= cw + 10.0;

        let (ssh, sm) = prepare_custom(
            ui.ctx(),
            &state_text,
            11.0,
            14.0,
            Weight::Regular,
            cs.muted_text,
            180.0,
            1,
            true,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            ssh,
            sm,
            rx - sm.box_rect.width(),
            tb_rect.center().y + sm.ascender_h * 0.5,
        );

        // ── 2. Body Geometry (FloatingCard vs Flat Split) ───────────────
        let body_rect = Rect::from_min_max(pos2(win_rect.left(), tb_rect.bottom()), win_rect.max);
        let floating = sb.ground == SidebarGround::FloatingCard;
        let mat_pad = if floating { 8.0 } else { 0.0 };
        let card_gap = if floating { 8.0 } else { 0.0 };
        let card_r = if floating { (surf_r - 2.0).max(6.0) } else { 0.0 };
        let inner_body = Rect::from_min_max(
            pos2(body_rect.left() + mat_pad, body_rect.top() + if floating { 2.0 } else { 0.0 }),
            pos2(body_rect.right() - mat_pad, body_rect.bottom() - mat_pad),
        );

        let rail_w = if sb.collapsed_access == CollapsedAccess::IconRail { 44.0 } else { 0.0 };
        let overlay_mode = sb.motion == SidebarMotion::OverlayDrawer;

        // Layout width pushed into the editor (0 in OverlayDrawer mode!)
        let layout_sb_w = if overlay_mode { rail_w } else { rail_w + (st.width - rail_w) * open_t };
        let gap_eff = if layout_sb_w > 1.0 {
            card_gap * (layout_sb_w / st.width.max(1.0)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let editor_rect = Rect::from_min_max(
            pos2(inner_body.left() + layout_sb_w + gap_eff, inner_body.top()),
            inner_body.max,
        );

        // Paint Editor Canvas first (so overlay drawer / peek drawer floats cleanly on top!)
        paint_editor_pane(ui, cs, el, editor_rect, card_r, floating, active_node, sb);

        // ── 3. Edge-Peek Hover Trigger (when collapsed + EdgePeek) ──────
        if !st.open && sb.collapsed_access == CollapsedAccess::EdgePeek {
            let trigger_r = Rect::from_min_size(inner_body.min, vec2(14.0, inner_body.height()));
            let drawer_hit =
                Rect::from_min_size(inner_body.min, vec2(st.width + 10.0, inner_body.height()));
            if let Some(ptr) = ui.ctx().pointer_latest_pos() {
                if trigger_r.contains(ptr) {
                    st.peeking = true;
                } else if st.peeking && !drawer_hit.contains(ptr) && !st.peek_pinned_demo {
                    st.peeking = false;
                }
            }
            // Quiet vertical edge cue while collapsed & idle so user discovers hover-to-peek
            if peek_t < 0.05 {
                let cue = Rect::from_center_size(
                    pos2(inner_body.left() + 4.0, inner_body.center().y),
                    vec2(3.0, 36.0),
                );
                ui.painter().rect_filled(cue, 1.5, cs.accent().border());
            }
        }

        // ── 4. Collapsed 44pt Icon Rail (when IconRail & closed) ────────
        let show_rail = sb.collapsed_access == CollapsedAccess::IconRail && open_t < 0.35;
        if show_rail {
            let rail_rect = Rect::from_min_size(inner_body.min, vec2(44.0, inner_body.height()));
            paint_icon_rail(ui, cs, el, rail_rect, card_r, floating, sb.ground, st);
        }

        // ── 5. Sidebar Panel (Push / Spring / Overlay / Hover Peek) ─────
        let is_peek_drawer = !st.open && peek_t > 0.01;
        let is_overlay_open = overlay_mode && open_t > 0.01;
        let is_docked_open = !overlay_mode && open_t > 0.01 && (!show_rail || open_t >= 0.35);

        if is_docked_open {
            let vis_w = layout_sb_w.max(1.0);
            let vis_rect = Rect::from_min_size(inner_body.min, vec2(vis_w, inner_body.height()));
            // Fixed resting width anchored to vis_rect.right() (Lockbook's `show_sliding`:
            // zero internal text wrap/reflow during animation!).
            let full_rect = Rect::from_min_size(
                pos2(vis_rect.right() - st.width, vis_rect.top()),
                vec2(st.width, vis_rect.height()),
            );
            paint_sidebar_pane(
                ui, cs, btn_style, file_style, sb, st, &nodes, vis_rect, full_rect, card_r,
                floating, false, false,
            );

            // Draggable resize divider when fully open
            if open_t > 0.98 {
                let split_x = vis_rect.right() + gap_eff * 0.5;
                let hit = Rect::from_center_size(
                    pos2(split_x, vis_rect.center().y),
                    vec2(8.0, vis_rect.height()),
                );
                let resp = ui.interact(hit, Id::unique("sb_pg_resize"), Sense::click_and_drag());
                let active = resp.hovered() || resp.dragged();
                if active {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if resp.dragged() {
                    st.width = (st.width + resp.drag_delta().x).clamp(184.0, 320.0);
                }
                if resp.double_clicked() {
                    st.width = 244.0;
                }
                // Paint divider affordance
                if !floating {
                    ui.painter().vline(
                        vis_rect.right(),
                        vis_rect.top()..=vis_rect.bottom(),
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                    );
                }
                if active {
                    match sb.resize_edge {
                        SidebarResizeEdge::HairlineGlow => {
                            ui.painter().vline(
                                split_x,
                                (vis_rect.top() + 4.0)..=(vis_rect.bottom() - 4.0),
                                Stroke::new(2.0, cs.accent().solid()),
                            );
                        }
                        SidebarResizeEdge::PillHandle => {
                            let pill = Rect::from_center_size(
                                pos2(split_x, vis_rect.center().y),
                                vec2(4.0, 34.0),
                            );
                            ui.painter()
                                .rect_filled(pill, 2.0, cs.neutral.border_hover());
                        }
                        SidebarResizeEdge::MinimalCursor => {}
                    }
                }
            }
        } else if is_overlay_open || is_peek_drawer {
            let t = if is_peek_drawer { peek_t } else { open_t };
            // Subtle backdrop dim for OverlayDrawer (skip on EdgePeek so reading stays effortless)
            if is_overlay_open && !is_peek_drawer {
                let scrim_a = (if cs.mode == Mode::Light { 18.0 } else { 54.0 } * t) as u8;
                ui.painter().rect_filled(
                    inner_body,
                    0.0,
                    Color32::from_rgba_unmultiplied(0, 0, 0, scrim_a),
                );
            }
            let drawer_inset = if is_peek_drawer && !floating { 8.0 } else { 0.0 };
            let drawer_h = inner_body.height() - drawer_inset * 2.0;
            let slide_x = inner_body.left() + drawer_inset - st.width * (1.0 - t);
            let full_rect = Rect::from_min_size(
                pos2(slide_x, inner_body.top() + drawer_inset),
                vec2(st.width, drawer_h),
            );
            let vis_rect = full_rect.intersect(inner_body);
            let drawer_r = if floating || is_peek_drawer { (surf_r - 2.0).max(8.0) } else { 0.0 };

            // Cast elevated drawer shadow over stationary editor
            let sh = Shadow {
                offset: [4, 2],
                blur: 18,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    ((if cs.mode == Mode::Light { 34.0 } else { 130.0 }) * t) as u8,
                ),
            };
            ui.painter()
                .with_clip_rect(inner_body)
                .add(sh.as_shape(full_rect, drawer_r));

            paint_sidebar_pane(
                ui,
                cs,
                btn_style,
                file_style,
                sb,
                st,
                &nodes,
                vis_rect,
                full_rect,
                drawer_r,
                floating || is_peek_drawer,
                true,
                is_peek_drawer,
            );
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_sidebar_pane(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, sb: SidebarStyle,
    st: &mut SidebarPlaygroundState, nodes: &[SbNode], vis_rect: Rect, full_rect: Rect,
    card_r: f32, framed: bool, is_drawer: bool, show_pin_btn: bool,
) {
    let el = btn_style.elements;
    let fill = sb.ground.sidebar_fill(cs);
    let ground = sb.ground.surface_ground();
    let clip = vis_rect.intersect(ui.clip_rect());

    if framed {
        if !is_drawer && sb.ground == SidebarGround::FloatingCard {
            let sh = Shadow {
                offset: [0, 1],
                blur: 6,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    if cs.mode == Mode::Light { 16 } else { 75 },
                ),
            };
            ui.painter()
                .with_clip_rect(clip)
                .add(sh.as_shape(full_rect, card_r));
        }
        ui.painter()
            .with_clip_rect(clip)
            .rect_filled(full_rect, card_r, fill);
    } else {
        ui.painter()
            .with_clip_rect(clip)
            .rect_filled(full_rect, 0.0, fill);
    }

    let prev_clip = ui.clip_rect();
    ui.set_clip_rect(clip);

    ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt(("sb_pg_pane_body", is_drawer))
            .max_rect(full_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_width(full_rect.width());
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            // Top sidebar header (Segmented tabs or Unified label + optional Pin button)
            let top_h = 36.0;
            let (tr, _) = ui.allocate_exact_size(vec2(full_rect.width(), top_h), Sense::hover());
            if file_style.sidebar_nav == SidebarNav::Segmented {
                let seg_right = if show_pin_btn { tr.right() - 36.0 } else { tr.right() - 8.0 };
                let seg_r = Rect::from_min_max(
                    pos2(tr.left() + 8.0, tr.top() + 6.0),
                    pos2(seg_right, tr.bottom() - 6.0),
                );
                let bg = match ground {
                    SurfaceGround::Canvas => cs.neutral.subtle_bg(),
                    _ => cs.neutral.ui_bg(),
                };
                ui.painter()
                    .rect_filled(seg_r, el.corner.control_radius(24.0), bg);
                let tw = seg_r.width() / 3.0;
                for (i, (tab, lbl)) in [
                    (SbTab::Files, "Files"),
                    (SbTab::Recents, "Recents"),
                    (SbTab::Shared, "Shared"),
                ]
                .iter()
                .enumerate()
                {
                    let tab_r = Rect::from_min_size(
                        pos2(seg_r.left() + i as f32 * tw + 2.0, seg_r.top() + 2.0),
                        vec2(tw - 4.0, seg_r.height() - 4.0),
                    );
                    let resp =
                        ui.interact(tab_r, Id::unique(("sb_pg_tab", i, is_drawer)), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        st.tab = *tab;
                    }
                    let act = st.tab == *tab;
                    if act {
                        ui.painter().rect_filled(
                            tab_r,
                            (el.corner.control_radius(20.0) - 1.0).max(2.0),
                            cs.neutral.app_bg(),
                        );
                    }
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        lbl,
                        11.0,
                        14.0,
                        if act { Weight::Strong } else { Weight::Regular },
                        if act { cs.neutral.text_high() } else { cs.muted_text },
                        tw,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        tab_r.center().x - m.box_rect.width() * 0.5,
                        tab_r.center().y + m.ascender_h * 0.5,
                    );
                }
            } else {
                let (sh, m) = prepare_custom(
                    ui.ctx(),
                    "VAULT",
                    10.5,
                    14.0,
                    Weight::Strong,
                    cs.muted_text,
                    80.0,
                    1,
                    true,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    sh,
                    m,
                    tr.left() + 12.0,
                    tr.center().y + m.ascender_h * 0.5,
                );
            }

            if show_pin_btn {
                let pin_r = Rect::from_center_size(
                    pos2(tr.right() - 18.0, tr.center().y),
                    vec2(22.0, 22.0),
                );
                let presp = ui.interact(pin_r, Id::unique("sb_pg_pin_peek"), Sense::click());
                if presp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    ui.painter().rect_filled(
                        pin_r,
                        el.corner.control_radius(22.0),
                        cs.neutral.ui_bg_hover(),
                    );
                }
                paint_icon_centered(
                    ui.painter(),
                    pin_r.center(),
                    phosphor::PUSH_PIN,
                    12.5,
                    el.icon_style,
                    if presp.hovered() { cs.accent().solid() } else { cs.neutral.text_low() },
                );
                if presp.clicked() {
                    st.open = true;
                    st.peeking = false;
                    st.peek_pinned_demo = false;
                }
            }

            ui.painter().hline(
                tr.left()..=tr.right(),
                tr.bottom(),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );

            // Middle: live sticky folder tree powered by `sticky::paint_sticky_viewport`
            let foot_h = 32.0;
            let list_h = (full_rect.height() - top_h - foot_h).max(120.0);
            let mut flat = Vec::new();
            flatten_sb(nodes, &st.expanded, None, 0, &mut flat);
            let row_h = file_style.density.single_height();
            let row_gap = file_style.row_gap.pts();
            let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);
            let indent_step = file_style.tree_indent.pts();

            let mut clicked: Option<(u32, bool)> = None;
            let jump = st.scroll_jump.take();
            let sb_hovered = rect_hovered(ui.ctx(), vis_rect);
            let sb_guide_alpha = indent_guide_hover_alpha(
                ui.ctx(),
                ui.make_persistent_id(("sb_pg_tree_guides", is_drawer)),
                el,
                file_style,
                sb_hovered,
            );
            let mut active_anc = HashSet::new();
            let mut walk = Some(st.selected_id);
            while let Some(id) = walk {
                active_anc.insert(id);
                walk = nodes.iter().find(|n| n.id == id).and_then(|n| n.parent);
            }
            paint_sticky_viewport(
                ui,
                cs,
                btn_style,
                file_style,
                ("sb_pg_tree_scroll", is_drawer),
                full_rect.width(),
                &flat,
                &geom,
                StickyViewportOpts {
                    height: list_h,
                    bottom_pad: 0.0,
                    tail_room: true,
                    content_h_pad: Space::S8.pts(),
                    plate_top_radius: 0,
                    ground,
                    ground_fill: fill,
                    scroll_to_offset: jump,
                },
                |ui, rctx| {
                    let Some(node) = nodes.iter().find(|n| n.id == rctx.row.id) else { return };
                    let is_open = st.expanded.contains(&node.id);
                    let is_sel = st.selected_id == node.id;
                    let mut row = FileRow::new(cs, btn_style, file_style, node.icon, node.name)
                        .ground(ground)
                        .indent(rctx.row.depth as f32 * indent_step)
                        .content_inset(rctx.content_inset)
                        .state(if is_sel {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .id(ui.make_persistent_id(("sb_pg_r", node.id, rctx.is_sticky, is_drawer)));
                    if let Some(c) = rctx.corner_override {
                        row = row.corner_override(c);
                    }
                    if node.is_folder() {
                        row = row.chevron(is_open);
                    } else {
                        row = row.reserve_chevron(true);
                    }
                    let out = row.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
                    if rctx.row.depth > 0 {
                        let mut row_anc = Vec::with_capacity(rctx.row.depth);
                        let mut p = node.parent;
                        while let Some(pid) = p {
                            row_anc.push(pid);
                            p = nodes.iter().find(|n| n.id == pid).and_then(|n| n.parent);
                        }
                        row_anc.reverse();
                        let spine = rctx.paint_rect.left() + rctx.content_inset;
                        paint_indent_guides(
                            ui.painter(),
                            cs,
                            file_style,
                            sb_guide_alpha,
                            spine,
                            rctx.paint_rect.top() - row_gap * 0.5,
                            rctx.paint_rect.bottom() + row_gap * 0.5,
                            rctx.row.depth,
                            |d| row_anc.get(d).is_some_and(|anc| active_anc.contains(anc)),
                        );
                    }
                    if out.chevron_clicked {
                        clicked = Some((node.id, true));
                    } else if out.resp.clicked() {
                        clicked = Some((node.id, false));
                    }
                },
            );
            if let Some((id, toggle)) = clicked {
                if toggle {
                    if !st.expanded.insert(id) {
                        st.expanded.remove(&id);
                    }
                } else {
                    st.selected_id = id;
                }
            }

            // Bottom sync status footer
            let (fr, _) = ui.allocate_exact_size(vec2(full_rect.width(), foot_h), Sense::hover());
            ui.painter().hline(
                fr.left()..=fr.right(),
                fr.top(),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
            paint_icon_centered(
                ui.painter(),
                pos2(fr.left() + 14.0, fr.center().y),
                phosphor::CHECK_CIRCLE,
                13.0,
                el.icon_style,
                cs.success().solid(),
            );
            let (fsh, fm) = prepare_custom(
                ui.ctx(),
                "Synced · 12 items",
                11.0,
                14.0,
                Weight::Regular,
                cs.muted_text,
                150.0,
                1,
                true,
                false,
            );
            paint_on_baseline(
                ui.painter(),
                fsh,
                fm,
                fr.left() + 26.0,
                fr.center().y + fm.ascender_h * 0.5,
            );
            paint_icon_centered(
                ui.painter(),
                pos2(fr.right() - 16.0, fr.center().y),
                phosphor::GEAR,
                13.5,
                el.icon_style,
                cs.muted_text,
            );
        },
    );

    if framed {
        ui.painter().with_clip_rect(clip).rect_stroke(
            full_rect,
            card_r,
            Stroke::new(1.0, cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
    }
    ui.set_clip_rect(prev_clip);
}

#[allow(clippy::too_many_arguments)]
fn paint_icon_rail(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, rect: Rect, card_r: f32, framed: bool,
    ground: SidebarGround, st: &mut SidebarPlaygroundState,
) {
    let fill = ground.sidebar_fill(cs);
    ui.painter().rect_filled(rect, card_r, fill);
    if framed {
        ui.painter().rect_stroke(
            rect,
            card_r,
            Stroke::new(1.0, cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().vline(
            rect.right(),
            rect.top()..=rect.bottom(),
            Stroke::new(1.0, cs.neutral.border_subtle()),
        );
    }

    let items: [(Option<SbTab>, &'static str, &str); 5] = [
        (Some(SbTab::Files), phosphor::FOLDER, "rail_files"),
        (Some(SbTab::Recents), phosphor::CLOCK, "rail_recents"),
        (Some(SbTab::Shared), phosphor::USERS, "rail_shared"),
        (None, phosphor::SEARCH, "rail_search"),
        (None, phosphor::FILE_PLUS, "rail_new"),
    ];
    let r = el.corner.control_radius(28.0);
    for (i, (tab, glyph, salt)) in items.iter().enumerate() {
        let ir = Rect::from_center_size(
            pos2(rect.center().x, rect.top() + 22.0 + i as f32 * 34.0),
            vec2(30.0, 28.0),
        );
        let resp = ui.interact(ir, Id::unique(*salt), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let act = tab.is_some_and(|t| st.tab == t);
        if act {
            ui.painter().rect_filled(ir, r, cs.accent().ui_bg());
        } else if resp.hovered() {
            ui.painter().rect_filled(ir, r, cs.neutral.ui_bg_hover());
        }
        paint_icon_centered(
            ui.painter(),
            ir.center(),
            glyph,
            15.0,
            el.icon_style,
            if act { cs.accent().text_high() } else { cs.neutral.text_low() },
        );
        if resp.clicked() {
            if let Some(t) = tab {
                st.tab = *t;
            }
            st.open = true;
        }
    }

    // Bottom sync dot + settings gear
    ui.painter().circle_filled(
        pos2(rect.center().x, rect.bottom() - 46.0),
        3.5,
        cs.success().solid(),
    );
    paint_icon_centered(
        ui.painter(),
        pos2(rect.center().x, rect.bottom() - 20.0),
        phosphor::GEAR,
        14.5,
        el.icon_style,
        cs.muted_text,
    );
}

fn paint_editor_pane(
    ui: &Ui, cs: &ColorSystem, _el: DesignElements, rect: Rect, card_r: f32, floating: bool,
    node: &SbNode, sb: SidebarStyle,
) {
    if floating {
        let sh = Shadow {
            offset: [0, 1],
            blur: 6,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(
                0,
                0,
                0,
                if cs.mode == Mode::Light { 16 } else { 75 },
            ),
        };
        ui.painter().add(sh.as_shape(rect, card_r));
        ui.painter().rect_filled(rect, card_r, cs.neutral.app_bg());
        ui.painter().rect_stroke(
            rect,
            card_r,
            Stroke::new(1.0, cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(rect, 0.0, cs.neutral.app_bg());
    }

    // Centered editorial measure inside editor canvas
    let clip = rect.shrink(1.0);
    let p = ui.painter().with_clip_rect(clip);
    let text_w = (rect.width() - 64.0).clamp(160.0, 440.0);
    let x = rect.center().x - text_w * 0.5;
    let mut y = rect.top() + 34.0;

    let crumb = match node.parent {
        Some(1) => "Product",
        Some(2) => "Product › Design System",
        Some(8) => "Engineering",
        Some(11) => "Personal",
        _ => "Vault",
    };
    let (csh, cm) = prepare_custom(
        ui.ctx(),
        crumb,
        11.5,
        16.0,
        Weight::Regular,
        cs.muted_text,
        text_w,
        1,
        true,
        false,
    );
    paint_on_baseline(&p, csh, cm, x, y);
    y += 28.0;

    let title = node.name.strip_suffix(".md").unwrap_or(node.name);
    let (tsh, tm) = prepare_custom(
        ui.ctx(),
        title,
        22.0,
        28.0,
        Weight::Strong,
        cs.neutral.text_high(),
        text_w,
        2,
        false,
        false,
    );
    paint_on_baseline(&p, tsh, tm, x, y);
    y += 32.0;

    let (bsh, bm) = prepare_custom(
        ui.ctx(),
        node.body,
        14.0,
        22.0,
        Weight::Regular,
        cs.neutral.text_low(),
        text_w,
        6,
        false,
        false,
    );
    paint_on_baseline(&p, bsh, bm, x, y);
    y += bm.box_rect.height() + 26.0;

    // Live style summary note right inside the canvas
    let note = format!(
        "Ground: {}  ·  Motion: {}  ·  Collapsed: {}",
        sb.ground.label(),
        sb.motion.label(),
        sb.collapsed_access.label()
    );
    let (nsh, nm) = prepare_custom(
        ui.ctx(),
        &note,
        11.0,
        16.0,
        Weight::Regular,
        cs.muted_text,
        text_w,
        2,
        true,
        false,
    );
    paint_on_baseline(&p, nsh, nm, x, y);
}

#[allow(clippy::too_many_arguments)]
fn paint_tb_pill(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, right_x: f32, cy: f32, label: &str,
    active: bool, salt: &str,
) -> (f32, bool) {
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        11.0,
        14.0,
        Weight::Regular,
        if active { cs.accent().text_high() } else { cs.neutral.text_low() },
        110.0,
        1,
        true,
        false,
    );
    let w = (m.box_rect.width() + 14.0).ceil();
    let h = 22.0;
    let r = Rect::from_min_size(pos2(right_x - w, cy - h * 0.5), vec2(w, h));
    let resp = ui.interact(r, Id::unique(salt), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let rad = el.corner.control_radius(h);
    let bg = if active {
        cs.accent().ui_bg()
    } else if resp.hovered() {
        cs.neutral.ui_bg_hover()
    } else {
        cs.neutral.ui_bg()
    };
    ui.painter().rect_filled(r, rad, bg);
    ui.painter().rect_stroke(
        r,
        rad,
        Stroke::new(1.0, if active { cs.accent().border() } else { cs.neutral.border_subtle() }),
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
// 03 · Collapsed States Side-by-Side Comparison
// ---------------------------------------------------------------------------

fn show_collapsed_comparison(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, sb: SidebarStyle, col_w: f32,
) {
    let el = btn_style.elements;
    let surface = el.surface;
    let surf_r = el.corner.surface_radius();
    let card_fill = surface.card_fill(cs);
    let gap = Space::S12.pts();
    let cw = ((col_w - gap * 2.0) / 3.0).floor();

    let specs: [(CollapsedAccess, &str, &str, &str); 3] = [
        (
            CollapsedAccess::ToggleOnly,
            "Toggle only",
            "⌘\\ in titlebar",
            "Zero edge hover traps; widest writing canvas.",
        ),
        (
            CollapsedAccess::EdgePeek,
            "Edge hover peek",
            "Arc / Notion",
            "Hover left edge to float tree without shifting text.",
        ),
        (
            CollapsedAccess::IconRail,
            "Icon rail",
            "44pt strip",
            "One-click Files, Recents, Shared, Search & Sync.",
        ),
    ];

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        for (ca, title, sub, desc) in specs {
            ui.vertical(|ui| {
                ui.set_width(cw);
                context_label(ui, cs, title, sub);
                surface_box(
                    ui,
                    cs,
                    surface,
                    cw,
                    Space::S12.pts(),
                    surf_r,
                    card_fill,
                    if sb.collapsed_access == ca {
                        cs.accent().border()
                    } else {
                        cs.neutral.border_subtle()
                    },
                    |ui, w_in| {
                        let (stage, _) = ui.allocate_exact_size(vec2(w_in, 88.0), Sense::hover());
                        paint_collapsed_mini(ui, cs, el, stage, sb.ground, ca);
                        vgap(ui, Space::S8);
                        paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, desc, w_in, 2);
                    },
                );
            });
        }
    });
}
