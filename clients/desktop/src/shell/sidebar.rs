//! Sidebar: full-height bleed column (`E` · Search-First + Smart Rows),
//! `N4` equal-weight `Search ⌘O` + `+` pair, `Recents` / `Shared` smart rows,
//! permanent Pinned + Files tree, `F1` quiet footer, and `46pt` Mirror Icon Rail
//! with flush hover-to-expand overlay — built on Lockbook's Design System
//! (`design_lab::kit`).

use std::time::Duration;

use egui::{
    Align, Area, DragAndDrop, Frame, Id, Layout, Order, Rect, Sense, Stroke, Ui, UiBuilder, pos2,
    vec2,
};
use workspace_rs::style::layout::PadContent;
use workspace_rs::tab::Destination;

use crate::components::domain::footer;
use crate::components::domain::import_card::ImportCard;
use crate::components::domain::nudge_card::NudgeCard;
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, activated},
    kit::controls::MenuEntry,
    kit::feedback::{StatusTone, paint_spinner, paint_status_dot},
    kit::file_icons::FileIcon,
    kit::file_row::{FileRow, FileRowState},
    kit::sidebar::SidebarAnim,
    kit::space::{Space, vgap},
};
use crate::components::{
    LIST_PAD, Space as OldSpace, Spacer, Theme, phosphor, show_sync_footer, show_tree, ui_width,
    with_h_pad,
};
use crate::settings::CollapsedSidebarStyle;

use super::ShellApp;
use super::action::Action as A;
use super::action::{Action, CreateKind, WorkspaceSmartView};
use super::commands::{CommandId, Keymap};
use super::titlebar::HEADER_H;

pub use crate::components::domain::sidebar_resize::{
    PANEL_ID, WIDTH_DEFAULT, open_t, paint_split_line, panel_id, remember_resting_width,
    resize_over_workspace, resting_width, restore_panel_width_if_collapsed, sync_resizing_latch,
    width_max, width_min,
};

/// Resting width of the collapsed Mirror Icon Rail (`R1`).
pub const RAIL_WIDTH: f32 = 46.0;
/// Left-edge hover strip width when `CollapsedSidebarStyle::Hidden` is chosen.
const HIDDEN_EDGE_HIT_W: f32 = 14.0;
/// Dwell before hovering the left edge strip expands the drawer in `Hidden` mode.
const HOVER_ENTER_SECS: f64 = 0.08;
/// Grace before leaving the hover-expanded drawer collapses it back.
const HOVER_LEAVE_SECS: f64 = 0.18;

/// Hover-to-expand state while the sidebar is collapsed (`Hidden` mode only).
#[derive(Debug)]
pub struct SidebarHoverState {
    enter_since: Option<f64>,
    leave_since: Option<f64>,
    pub expanded: bool,
    /// Set when collapsing via toggle so a pointer already sitting at the left
    /// edge must leave once before hover-expand arms.
    require_reenter: bool,
    anim: SidebarAnim,
}

impl Default for SidebarHoverState {
    fn default() -> Self {
        Self {
            enter_since: None,
            leave_since: None,
            expanded: false,
            require_reenter: false,
            anim: SidebarAnim::settled(0.0),
        }
    }
}

impl SidebarHoverState {
    /// Reset immediately when docking the sidebar open or entering a modal.
    pub fn reset(&mut self) {
        self.enter_since = None;
        self.leave_since = None;
        self.expanded = false;
        self.require_reenter = false;
        self.anim = SidebarAnim::settled(0.0);
    }

    /// Collapse and require the pointer to leave the edge strip once
    /// before hover-expand re-arms (prevents immediate bounce-open on `⌘\`).
    pub fn arm_require_reenter(&mut self) {
        self.enter_since = None;
        self.leave_since = None;
        self.expanded = false;
        self.require_reenter = true;
        self.anim = SidebarAnim::settled(0.0);
    }

    /// Pure state transition for hover dwell + leave grace. Returns an optional
    /// wake delay so idle frames never spin continuously.
    pub fn tick(
        &mut self, now: f64, pointer_inside: bool, latched: bool, pointer_down: bool,
        enter_delay: f64,
    ) -> Option<Duration> {
        if !pointer_inside {
            self.require_reenter = false;
        }
        if latched {
            self.enter_since = None;
            self.leave_since = None;
            return None;
        }
        if pointer_inside {
            self.leave_since = None;
            if self.expanded {
                return None;
            }
            if self.require_reenter || pointer_down {
                self.enter_since = None;
                return None;
            }
            let t0 = *self.enter_since.get_or_insert(now);
            let rem = enter_delay - (now - t0);
            if rem <= 0.0 {
                self.expanded = true;
                self.enter_since = None;
                None
            } else {
                Some(Duration::from_secs_f64(rem.max(0.004)))
            }
        } else {
            self.enter_since = None;
            if !self.expanded {
                return None;
            }
            let t0 = *self.leave_since.get_or_insert(now);
            let rem = HOVER_LEAVE_SECS - (now - t0);
            if rem <= 0.0 {
                self.expanded = false;
                self.leave_since = None;
                None
            } else {
                Some(Duration::from_secs_f64(rem.max(0.004)))
            }
        }
    }
}

/// Paint the docked sidebar at resting width with its **right** edge on this
/// ui's right (`PushSlide` in/out). Clip so the left runs off-screen.
pub fn show_sliding(
    app: &mut ShellApp, ui: &mut Ui, t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
    full_w: f32,
) {
    let vis = ui.max_rect();
    ui.set_clip_rect(vis.intersect(ui.clip_rect()));
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let full_w = full_w.max(vis.width());
    let full =
        Rect::from_min_size(pos2(vis.right() - full_w, vis.top()), vec2(full_w, vis.height()));
    ui.scope_builder(
        UiBuilder::new()
            .id_salt((PANEL_ID, "slide_body"))
            .max_rect(full)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_min_size(full.size());
            ui.set_max_size(full.size());
            ui.set_clip_rect(vis.intersect(ui.clip_rect()));
            show_content(app, ui, t, ds, queue, true, "docked");
        },
    );
}

/// Shared sidebar content used by both the docked column (`include_traffic_pad = true`)
/// and the flush hover-expanded drawer (`include_traffic_pad = false`).
pub fn show_content(
    app: &mut ShellApp, ui: &mut Ui, t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
    include_traffic_pad: bool, id_tag: &'static str,
) {
    app.ensure_shared_cache();
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));

    // Register a real focusable widget for `ShellApp::sidebar_focus_id()` so egui
    // retains sidebar focus across frames (including on Folder Home).
    let sb_rect = ui.max_rect();
    ui.interact(sb_rect, ShellApp::sidebar_focus_id(), Sense::focusable_noninteractive());

    let side_fill = ds.sidebar_fill();
    let pending_shares = app.shared_cache.pending.len();
    let (search_active, recents_active, shared_active, archive_active, has_tree_selection) = app
        .session
        .ready()
        .map(|r| {
            let has_sel = !r.selected.is_empty() || r.cursor.is_some();
            match r.workspace.current_dest() {
                Some(Destination::Search(st)) => {
                    let browse = crate::shell::ws_compat::browse_mode_of(st);
                    (
                        !st.query.trim().is_empty(),
                        browse == crate::shell::ws_compat::BrowseMode::Recents,
                        browse == crate::shell::ws_compat::BrowseMode::Shared,
                        browse == crate::shell::ws_compat::BrowseMode::Archive,
                        has_sel,
                    )
                }
                _ => (false, false, false, false, has_sel),
            }
        })
        .unwrap_or((false, false, false, false, false));
    let smart_focused = app.sidebar_focused && !has_tree_selection;
    let mut focus_sidebar_after = false;

    egui::Panel::top(("shell_sidebar_head", id_tag))
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(side_fill).inner_margin(0.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let w = ui_width(ui);

            // Top band: pure macOS traffic-light clearance when docked, compact air in hover drawer.
            let top_h = if include_traffic_pad { HEADER_H } else { Space::S8.pts() };
            let (clear_rect, _) = ui.allocate_exact_size(vec2(w, top_h), Sense::hover());
            ui.painter().rect_filled(clear_rect, 0.0, side_fill);

            // 1) N4 Action Pair: borderless Plate `Search ⌘O` + square `+` button.
            paint_n4_action_row(app, ui, ds, search_active, id_tag, queue);
            vgap(ui, Space::S4);

            // 2) Smart Rows: `Recents` & `Shared` (`Model 1`: open in Workspace).
            let badge_txt = (pending_shares > 0).then(|| pending_shares.to_string());
            paint_smart_row(
                ui,
                ds,
                phosphor::CLOCK,
                "Recents",
                None,
                recents_active,
                smart_focused,
                Id::unique(("smart_recents", id_tag)),
                || {
                    focus_sidebar_after = true;
                    queue.push(A::OpenWorkspaceView(WorkspaceSmartView::Recents));
                },
            );
            let row_gap = ds.file.row_gap.pts();
            if row_gap > 0.0 {
                ui.add_space(row_gap);
            }
            paint_smart_row(
                ui,
                ds,
                phosphor::USERS,
                "Shared",
                badge_txt.as_deref(),
                shared_active,
                smart_focused,
                Id::unique(("smart_shared", id_tag)),
                || {
                    focus_sidebar_after = true;
                    queue.push(A::OpenWorkspaceView(WorkspaceSmartView::Shared));
                },
            );
            if row_gap > 0.0 {
                ui.add_space(row_gap);
            }
            paint_smart_row(
                ui,
                ds,
                phosphor::ARCHIVE,
                "Archive",
                None,
                archive_active,
                smart_focused,
                Id::unique(("smart_archive", id_tag)),
                || {
                    focus_sidebar_after = true;
                    queue.push(A::OpenWorkspaceView(WorkspaceSmartView::Archive));
                },
            );

            // 3) Quiet hairline divider separating Smart Rows from Pinned & Files.
            let (div_r, _) = ui.allocate_exact_size(vec2(w, 12.0), Sense::hover());
            let pad = LIST_PAD.pts() + Space::S4.pts();
            ui.painter().hline(
                (div_r.left() + pad)..=(div_r.right() - pad),
                div_r.center().y.round() + 0.5,
                Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            );
        });
    if focus_sidebar_after {
        app.focus_sidebar(ui.ctx());
    }

    // Bottom stack: ImportCard + NudgeCard + F1 Quiet Sync Footer.
    let import = app.import_job.as_ref().map(|j| j.view());
    let nudge = app.nudges.as_ref().is_some_and(|n| n.showing());
    let has_files = app.session.ready().is_some_and(|r| {
        let files = r.workspace.files.read().unwrap();
        !workspace_rs::file_cache::FilesExt::children(&*files, files.root.id).is_empty()
    });
    let card_w = (ui_width(ui) - 2.0 * OldSpace::Sm.pts()).max(0.0);
    let import_h = import
        .clone()
        .map_or(0.0, |view| OldSpace::Sm.pts() + ImportCard { view, t, queue }.measure(ui, card_w));
    let nudge_h = match nudge {
        true => OldSpace::Sm.pts() + NudgeCard { t, has_files, queue }.measure(ui, card_w),
        false => 0.0,
    };
    egui::Panel::bottom(("shell_sidebar_foot", id_tag))
        .exact_size(import_h + nudge_h + footer::measure(app))
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(side_fill).inner_margin(0.0))
        .show(ui, |ui| {
            ui.set_min_width(ui_width(ui));
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            if let Some(view) = import {
                ui.add(Spacer::new(OldSpace::Sm));
                with_h_pad(ui, OldSpace::Sm, &mut ImportCard { view, t, queue });
            }
            if nudge {
                ui.add(Spacer::new(OldSpace::Sm));
                with_h_pad(ui, OldSpace::Sm, &mut NudgeCard { t, has_files, queue });
            }
            show_sync_footer(app, ui, ds, queue);
        });

    // Middle: permanent Pinned + Files tree (never swapped out).
    egui::CentralPanel::default()
        .frame(Frame::new().fill(side_fill).inner_margin(0.0))
        .show(ui, |ui| {
            let body = ui.max_rect();
            ui.set_clip_rect(body.intersect(ui.clip_rect()));
            ui.set_min_size(body.size());
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            show_tree(app, ui, t, ds, queue);
        });
}

/// SB3 top workspace header (no icon): clean `"Lockbook"` title on the left
/// paired with quiet `30×30` Ghost `Search` (`⌘O`) and `New…` icon buttons on
/// the right, replacing the input-like search button.
fn paint_n4_action_row(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, search_active: bool, id_tag: &'static str,
    queue: &mut Vec<Action>,
) {
    let pad = LIST_PAD.pts();
    let full_w = ui_width(ui);
    let h = ButtonSize::Compact.height();
    let gap = Space::S4.pts();
    let kbd = ds::cmd_shortcut("O");

    let menu_id = Id::unique(("n4_plus_menu", id_tag));
    let menu_open = ds::is_popup_open(ui.ctx(), menu_id);

    let (row_r, _) = ui.allocate_exact_size(vec2(full_w, h), Sense::hover());
    let cy = row_r.center().y;

    let plus_r = Rect::from_center_size(pos2(row_r.right() - pad - h * 0.5, cy), vec2(h, h));
    let search_r = Rect::from_center_size(pos2(plus_r.left() - gap - h * 0.5, cy), vec2(h, h));

    let tx = row_r.left() + pad + Space::S8.pts();
    let max_title_w = (search_r.left() - tx - Space::S8.pts()).max(32.0);
    let (sh, m) = crate::components::ds::kit::text::prepare_custom(
        ui.ctx(),
        "Lockbook",
        14.5,
        20.0,
        crate::components::ds::kit::text::Weight::Strong,
        ds.cs.neutral.text_high(),
        max_title_w,
        1,
        false,
        false,
    );
    crate::components::ds::kit::text::paint_on_baseline(
        ui.painter(),
        sh,
        m,
        tx,
        cy + m.ascender_h * 0.5,
    );

    let (search_resp, _) = crate::components::place_at(
        ui,
        search_r,
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::SEARCH)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(ds.sidebar_ground())
                .selected(search_active)
                .icon_morph(true)
                .id(ui.make_persistent_id(("n4_search_btn", id_tag)))
                .show(ui)
        },
    );
    ds::show_tooltip(ui.ctx(), ds, &search_resp, "Search vault", Some(&kbd));
    if activated(&search_resp) {
        queue.push(A::OpenSearch(None));
    }

    let (plus_resp, _) = crate::components::place_at(
        ui,
        plus_r,
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::NOTE_PENCIL)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(ds.sidebar_ground())
                .selected(menu_open)
                .icon_morph(true)
                .id(ui.make_persistent_id(("n4_plus_btn", id_tag)))
                .show(ui)
        },
    );
    let plus_tip = if app.is_beta() {
        "New note, thread, folder, drawing, or import"
    } else {
        "New note, folder, drawing, or import"
    };
    ds::show_tooltip(ui.ctx(), ds, &plus_resp, plus_tip, None);
    if activated(&plus_resp) {
        ds::toggle_popup(
            ui.ctx(),
            menu_id,
            pos2(plus_r.left(), plus_r.bottom() + 4.0),
            plus_r,
        );
    }

    show_new_menu(app, ui.ctx(), ds, menu_id, queue);
}

fn show_new_menu(
    app: &ShellApp, ctx: &egui::Context, ds: &DesktopDs, menu_id: Id, queue: &mut Vec<Action>,
) {
    if !ds::is_popup_open(ctx, menu_id) {
        return;
    }
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let note_kbd = keymap.label(CommandId::AppNewNote);
    let thread_kbd = keymap.label(CommandId::AppNewThread);
    let mut entries = vec![MenuEntry::item(
        "note",
        Some(phosphor::NOTE_PENCIL),
        true,
        "New Note",
        note_kbd.as_deref(),
    )];
    if app.is_beta() {
        entries.push(MenuEntry::item(
            "thread",
            Some(phosphor::CHATS),
            true,
            "New Thread",
            thread_kbd.as_deref(),
        ));
    }
    entries.extend([
        MenuEntry::item("folder", Some(phosphor::FOLDER_PLUS), true, "New Folder", None),
        MenuEntry::item("drawing", Some(phosphor::PAINT_BRUSH), true, "New Drawing", None),
        MenuEntry::Separator,
        MenuEntry::item("import", Some(phosphor::DOWNLOAD_SIMPLE), true, "Import…", None),
    ]);
    if let Some(cmd) = ds::show_popup_menu(ctx, ds, menu_id, 188.0, &entries) {
        match cmd {
            "note" => queue.push(A::OpenCreateKind(CreateKind::Note)),
            "thread" if app.is_beta() => queue.push(A::OpenCreateKind(CreateKind::Thread)),
            "folder" => queue.push(A::OpenCreateKind(CreateKind::Folder)),
            "drawing" => queue.push(A::OpenCreateKind(CreateKind::Drawing)),
            "import" => queue.push(A::Import),
            _ => {}
        }
    }
}

/// Equal-weight smart destination row (`Recents` / `Shared`) built on
/// `kit::file_row::FileRow` with `Duotone` active glyph morph and tinted accent
/// count pill badge.
#[allow(clippy::too_many_arguments)]
fn paint_smart_row(
    ui: &mut Ui, ds: &DesktopDs, icon: &'static str, label: &str, badge: Option<&str>, active: bool,
    accent_sel: bool, id: Id, on_click: impl FnOnce(),
) {
    let pad = LIST_PAD.pts();
    let full_w = ui_width(ui);
    let row_h = ds.file.density.single_height();
    let (outer, _) = ui.allocate_exact_size(vec2(full_w, row_h), Sense::hover());
    let rect = Rect::from_min_size(
        pos2(outer.left() + pad, outer.top()),
        vec2((full_w - 2.0 * pad).max(1.0), row_h),
    );
    let any_menu = ds::is_any_popup_open(ui.ctx());
    let state = if active {
        if accent_sel { FileRowState::SelectedFocused } else { FileRowState::SelectedUnfocused }
    } else {
        FileRowState::Rest
    };
    let mut row = FileRow::new(&ds.cs, ds.btn, ds.file, FileIcon::Note, label)
        .ground(ds.sidebar_ground())
        .glyph(icon)
        .state(state)
        .suppress_hover(any_menu)
        .id(id);
    if let Some(b) = badge {
        row = row.trailing_badge(b, StatusTone::Accent);
    }
    let out = row.paint_at(ui, rect, rect.intersect(ui.clip_rect()));
    if out.resp.clicked() {
        on_click();
    }
}

/// Collapsed `46pt` Mirror Icon Rail (`R1`): renders below `HEADER_H` so macOS
/// traffic lights stay completely unobstructed across the top band.
pub fn show_collapsed_rail(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, queue: &mut Vec<Action>,
) {
    app.ensure_shared_cache();
    let side_fill = ds.sidebar_fill();
    ui.painter().rect_filled(rect, 0.0, side_fill);

    // 1px top + right hairline seams below the full-width titlebar.
    let rule = ds.cs.neutral.border_subtle();
    ui.painter()
        .hline(rect.left()..=rect.right(), rect.top() + 0.5, Stroke::new(1.0, rule));
    ui.painter()
        .vline(rect.right() - 0.5, rect.top()..=rect.bottom(), Stroke::new(1.0, rule));

    let pending_shares = app.shared_cache.pending.len();
    let search_active = app
        .session
        .ready()
        .is_some_and(|r| match r.workspace.current_dest() {
            Some(Destination::Search(st)) => !st.query.trim().is_empty(),
            _ => false,
        });
    let settings_on = matches!(app.modal, Some(crate::shell::Modal::Settings { .. }));

    let btn_sz = ButtonSize::Compact.height(); // 30pt
    let cx = rect.center().x;
    let mut y = rect.top() + Space::S8.pts();
    let search_kbd = ds::cmd_shortcut("O");
    let settings_kbd = ds::cmd_shortcut(",");

    // Search + New plate icon buttons.
    let r_search = Rect::from_center_size(pos2(cx, y + btn_sz * 0.5), vec2(btn_sz, btn_sz));
    let search_resp = paint_rail_button(
        ui,
        ds,
        r_search,
        Emphasis::Secondary,
        phosphor::SEARCH,
        search_active,
        true,
        "rail_search_btn",
        "Search vault",
        Some(&search_kbd),
    );
    if activated(&search_resp) {
        queue.push(A::OpenSearch(None));
    }
    y += btn_sz + Space::S4.pts();

    let plus_menu_id = Id::unique("rail_plus_menu");
    let r_plus = Rect::from_center_size(pos2(cx, y + btn_sz * 0.5), vec2(btn_sz, btn_sz));
    // Keep `phosphor::PLUS` in Regular weight even when open (`N13`): Phosphor's
    // Duotone `PLUS` glyph adds a filled square around the plus.
    let plus_resp = paint_rail_button(
        ui,
        ds,
        r_plus,
        Emphasis::Secondary,
        phosphor::PLUS,
        ds::is_popup_open(ui.ctx(), plus_menu_id),
        false,
        "rail_plus_btn",
        "New",
        None,
    );
    if activated(&plus_resp) {
        ds::toggle_popup(
            ui.ctx(),
            plus_menu_id,
            pos2(r_plus.right() + 6.0, r_plus.top()),
            r_plus,
        );
    }
    show_new_menu(app, ui.ctx(), ds, plus_menu_id, queue);
    y += btn_sz + Space::S8.pts();

    // Subtle 20pt divider.
    ui.painter()
        .hline((cx - 10.0)..=(cx + 10.0), y, Stroke::new(1.0, rule));
    y += Space::S8.pts() + 1.0;

    // Lockbook Root, Recents, Shared & Archive icons on the collapsed 46pt Mirror Rail.
    let (root_id_opt, root_active, rec_active, shared_active, archive_active) = app
        .session
        .ready()
        .map(|r| {
            let root_id = r.workspace.files.read().unwrap().root.id;
            match r.workspace.current_dest() {
                Some(Destination::Search(st)) => {
                    let (browse, scope) =
                        crate::shell::ws_compat::decode_browse_scope(&st.scope_path);
                    (
                        Some(root_id),
                        browse == crate::shell::ws_compat::BrowseMode::Folder
                            && scope.is_empty()
                            && st.query.trim().is_empty(),
                        browse == crate::shell::ws_compat::BrowseMode::Recents,
                        browse == crate::shell::ws_compat::BrowseMode::Shared,
                        browse == crate::shell::ws_compat::BrowseMode::Archive,
                    )
                }
                _ => (Some(root_id), false, false, false, false),
            }
        })
        .unwrap_or((None, false, false, false, false));

    if let Some(root_id) = root_id_opt {
        let r_root = Rect::from_center_size(pos2(cx, y + btn_sz * 0.5), vec2(btn_sz, btn_sz));
        let root_resp = ui.interact(r_root, ui.make_persistent_id("rail_root_btn"), Sense::click());
        if root_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if root_active {
            let fill = if root_resp.hovered() {
                ds.cs.accent().ui_bg_hover()
            } else {
                ds.cs.accent().ui_bg()
            };
            ui.painter()
                .rect_filled(r_root, ds.el().corner.control_radius(btn_sz), fill);
        } else if root_resp.hovered() {
            ui.painter().rect_filled(
                r_root,
                ds.el().corner.control_radius(btn_sz),
                ds.cs.neutral.ui_bg_hover(),
            );
        }
        ds::paint_lockbook_mark(ui, ds, r_root.center(), 18.0, false);
        ds::show_tooltip_right(ui.ctx(), ds, &root_resp, "Home", None);
        if root_resp.clicked() {
            app.blur_sidebar(ui.ctx());
            queue.push(A::OpenFolder(root_id));
        }
        y += btn_sz + Space::S4.pts();
    }

    let r_rec = Rect::from_center_size(pos2(cx, y + btn_sz * 0.5), vec2(btn_sz, btn_sz));
    let rec_resp = paint_rail_button(
        ui,
        ds,
        r_rec,
        Emphasis::Ghost,
        phosphor::CLOCK,
        rec_active,
        true,
        "rail_recents_btn",
        "Recents",
        None,
    );
    if activated(&rec_resp) {
        app.blur_sidebar(ui.ctx());
        queue.push(A::OpenWorkspaceView(WorkspaceSmartView::Recents));
    }
    y += btn_sz + Space::S4.pts();

    let r_shr = Rect::from_center_size(pos2(cx, y + btn_sz * 0.5), vec2(btn_sz, btn_sz));
    let shr_resp = paint_rail_button(
        ui,
        ds,
        r_shr,
        Emphasis::Ghost,
        phosphor::USERS,
        shared_active,
        true,
        "rail_shared_btn",
        "Shared",
        None,
    );
    if pending_shares > 0 && !shared_active {
        ui.painter().circle_filled(
            pos2(r_shr.right() - 5.5, r_shr.top() + 5.5),
            3.0,
            ds.cs.accent().solid(),
        );
    }
    if activated(&shr_resp) {
        app.blur_sidebar(ui.ctx());
        queue.push(A::OpenWorkspaceView(WorkspaceSmartView::Shared));
    }
    y += btn_sz + Space::S4.pts();

    let r_arc = Rect::from_center_size(pos2(cx, y + btn_sz * 0.5), vec2(btn_sz, btn_sz));
    let arc_resp = paint_rail_button(
        ui,
        ds,
        r_arc,
        Emphasis::Ghost,
        phosphor::ARCHIVE,
        archive_active,
        true,
        "rail_archive_btn",
        "Archive",
        None,
    );
    if activated(&arc_resp) {
        app.blur_sidebar(ui.ctx());
        queue.push(A::OpenWorkspaceView(WorkspaceSmartView::Archive));
    }

    // Bottom anchor: Settings gear + Sync dot/spinner.
    let gear_r = Rect::from_center_size(
        pos2(cx, rect.bottom() - Space::S8.pts() - btn_sz * 0.5),
        vec2(btn_sz, btn_sz),
    );
    let gear_resp = paint_rail_button(
        ui,
        ds,
        gear_r,
        Emphasis::Ghost,
        phosphor::GEAR,
        settings_on,
        true,
        "rail_settings_btn",
        "Settings",
        Some(&settings_kbd),
    );
    if activated(&gear_resp) {
        if settings_on {
            queue.push(A::CloseModal);
        } else {
            queue.push(A::OpenSettings);
        }
    }

    let dot_r = Rect::from_center_size(
        pos2(cx, gear_r.top() - Space::S4.pts() - btn_sz * 0.5),
        vec2(btn_sz, btn_sz),
    );
    let dot_resp = ui.interact(dot_r, ui.make_persistent_id("rail_sync_dot"), Sense::click());
    if dot_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let hov_fill = match ds.sidebar_ground() {
            ds::kit::button::SurfaceGround::Canvas => ds.cs.neutral.subtle_bg(),
            ds::kit::button::SurfaceGround::Chrome => ds.cs.neutral.ui_bg(),
            ds::kit::button::SurfaceGround::Tinted => ds.cs.accent().ui_bg(),
        };
        ui.painter()
            .rect_filled(dot_r, ds.el().corner.control_radius(btn_sz), hov_fill);
    }
    if footer::is_syncing(app) {
        let now = ui.ctx().input(|i| i.time);
        ui.ctx().request_repaint();
        paint_spinner(
            ui.painter(),
            dot_r.center(),
            5.0,
            now,
            ds.cs.success().solid(),
            ds.cs.neutral.border_subtle(),
        );
    } else {
        let (tone, ring) = footer::status_tone(app);
        if tone == StatusTone::Neutral {
            ui.painter()
                .circle_filled(dot_r.center(), 3.5, ds.cs.muted_text);
        } else {
            paint_status_dot(ui.painter(), dot_r.center(), 3.5, &ds.cs, tone, ring, None);
        }
    }
    if !footer::is_popover_open(app) {
        let tip = footer::status_tooltip(app);
        ds::show_tooltip_right(ui.ctx(), ds, &dot_resp, &tip, None);
    }
    if dot_resp.clicked() {
        footer::toggle_popover(app, ui.ctx());
    }
    footer::show_popover_for_rail(app, ui.ctx(), ds, rect, dot_r, queue);
}

#[allow(clippy::too_many_arguments)]
fn paint_rail_button(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, emphasis: Emphasis, glyph: &'static str,
    selected: bool, icon_morph: bool, id_salt: &'static str, tip: &str, shortcut: Option<&str>,
) -> egui::Response {
    let mut out = None;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        |ui| {
            let mut btn_style = ds.btn;
            if !icon_morph && glyph == phosphor::PLUS {
                btn_style.elements.icon_style = ds::kit::elements::IconStyle::Regular;
            }
            let r = Button::icon_only(&ds.cs, emphasis, glyph)
                .style(btn_style)
                .size(ButtonSize::Compact)
                .ground(ds.sidebar_ground())
                .selected(selected)
                .icon_morph(icon_morph)
                .id(ui.make_persistent_id(id_salt))
                .show(ui);
            ds::show_tooltip_right(ui.ctx(), ds, &r, tip, shortcut);
            out = Some(r);
        },
    );
    out.expect("rail button painted")
}

/// Flush hover-to-expand overlay (`Hidden` collapsed sidebar mode only): hovering
/// the `14pt` left edge strip smoothly widens the real sidebar flush at
/// `left = 0, top = HEADER_H..bottom` over the stationary workspace canvas.
///
/// In `CollapsedSidebarStyle::IconRail`, the `44pt` rail is a true clickable
/// toolbar and never auto-expands on hover so rail icons never shift under the
/// pointer.
pub fn show_hover_drawer(
    app: &mut ShellApp, ctx: &egui::Context, t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
) {
    if !app.product_open()
        || app.sidebar_open
        || app.modal.is_some()
        || app.settings.collapsed_sidebar == CollapsedSidebarStyle::IconRail
    {
        app.sidebar_hover.reset();
        return;
    }

    let screen = ctx.content_rect();
    let full_w = resting_width(ctx);
    let base_w = 0.0;
    let rest_hit_w = HIDDEN_EDGE_HIT_W;
    let active_w = if app.sidebar_hover.expanded { full_w } else { rest_hit_w };
    let hit_zone = Rect::from_min_max(
        pos2(screen.left(), screen.top() + HEADER_H),
        pos2(screen.left() + active_w, screen.bottom()),
    );
    let ptr = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.latest_pos()));
    let inside = ptr.is_some_and(|p| hit_zone.contains(p));
    let latched = ds::is_any_popup_open(ctx)
        || footer::is_popover_open(app)
        || DragAndDrop::has_any_payload(ctx);

    let pointer_down = ctx.input(|i| i.pointer.any_down());
    let now = ctx.input(|i| i.time);
    if let Some(wake) = app
        .sidebar_hover
        .tick(now, inside, latched, pointer_down, HOVER_ENTER_SECS)
    {
        ctx.request_repaint_after(wake);
    }

    let target = if app.sidebar_hover.expanded { 1.0 } else { 0.0 };
    let (hover_t, moving) = app.sidebar_hover.anim.step(target, now, ds.sidebar.motion);
    if moving {
        ctx.request_repaint();
    }
    if hover_t <= 0.005 {
        return;
    }

    let side_fill = ds.sidebar_fill();
    let drawer_w = base_w + (full_w - base_w) * hover_t;
    let drawer_rect = Rect::from_min_max(
        pos2(screen.left(), screen.top() + HEADER_H),
        pos2(screen.left() + drawer_w, screen.bottom()),
    );

    let drawer_surface = ds::kit::elements::SurfaceStyle {
        shadow: ds::kit::elements::SurfaceShadow::Ambient,
        ..ds.el().surface
    };

    // Flush full-height drawer (`left = 0`, square corners, 1px top & right hairlines)
    // on `Order::Middle`: above the workspace (`Background`), cleanly below titlebar,
    // popup menus, sync popover, and toasts (`Foreground`).
    Area::new(Id::unique("shell_sidebar_hover_drawer"))
        .order(Order::Middle)
        .fixed_pos(drawer_rect.min)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_min_size(drawer_rect.size());
            ui.set_max_size(drawer_rect.size());

            // Soft rightward cast shadow on the drawer's own Middle layer using the DS
            // surface shadow token so it never paints over Foreground popups or toasts.
            let shadow_clip = Rect::from_min_max(
                drawer_rect.min,
                pos2((drawer_rect.right() + 24.0).min(screen.right()), drawer_rect.bottom()),
            );
            let shadow_painter = ui.painter().with_clip_rect(shadow_clip);
            drawer_surface.paint_shadow(&shadow_painter, drawer_rect, 0.0, &ds.cs);

            ui.set_clip_rect(drawer_rect);
            ui.painter().rect_filled(drawer_rect, 0.0, side_fill);

            // Left-anchored so expanding from the 44pt rail reveals content smoothly
            // rightward without shifting buttons sideways under the cursor.
            let full_rect = Rect::from_min_size(
                pos2(drawer_rect.left(), drawer_rect.top()),
                vec2(full_w, drawer_rect.height()),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt((PANEL_ID, "hover_body"))
                    .max_rect(full_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_min_size(full_rect.size());
                    ui.set_max_size(full_rect.size());
                    ui.set_clip_rect(drawer_rect);
                    show_content(app, ui, t, ds, queue, false, "hover");
                },
            );

            let rule = ds.cs.neutral.border();
            ui.painter().hline(
                drawer_rect.left()..=drawer_rect.right(),
                drawer_rect.top() + 0.5,
                Stroke::new(1.0, rule),
            );
            ui.painter().vline(
                drawer_rect.right() - 0.5,
                drawer_rect.top()..=drawer_rect.bottom(),
                Stroke::new(1.0, rule),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_state_respects_dwell_grace_and_latch() {
        let mut s = SidebarHoverState::default();
        assert!(s.tick(1.0, true, false, false, HOVER_ENTER_SECS).is_some());
        assert!(!s.expanded);
        assert!(
            s.tick(1.0 + HOVER_ENTER_SECS + 0.01, true, false, false, HOVER_ENTER_SECS)
                .is_none()
        );
        assert!(s.expanded);
        assert!(s.tick(2.0, false, false, false, HOVER_ENTER_SECS).is_some());
        assert!(s.expanded);
        assert!(s.tick(5.0, false, true, false, HOVER_ENTER_SECS).is_none());
        assert!(s.expanded);
        assert!(s.tick(6.0, false, false, false, HOVER_ENTER_SECS).is_some());
        assert!(
            s.tick(6.0 + HOVER_LEAVE_SECS + 0.01, false, false, false, HOVER_ENTER_SECS)
                .is_none()
        );
        assert!(!s.expanded);
    }

    #[test]
    fn hover_state_requires_reenter_after_collapse_and_ignores_press() {
        let mut s = SidebarHoverState::default();
        s.arm_require_reenter();
        // Pointer still inside after collapse does not re-expand.
        assert!(s.tick(1.0, true, false, false, HOVER_ENTER_SECS).is_none());
        assert!(s.tick(2.0, true, false, false, HOVER_ENTER_SECS).is_none());
        assert!(!s.expanded);
        // Leaving disarms `require_reenter`.
        assert!(s.tick(2.1, false, false, false, HOVER_ENTER_SECS).is_none());
        // Pressing cancels dwell.
        assert!(s.tick(2.2, true, false, true, HOVER_ENTER_SECS).is_none());
        assert!(!s.expanded);
        // Hovering without press expands after dwell.
        assert!(s.tick(3.0, true, false, false, HOVER_ENTER_SECS).is_some());
        assert!(
            s.tick(3.0 + HOVER_ENTER_SECS + 0.01, true, false, false, HOVER_ENTER_SECS)
                .is_none()
        );
        assert!(s.expanded);
    }
}
