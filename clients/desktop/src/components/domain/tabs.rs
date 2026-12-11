//! Attached canvas-plate tab strip driven by `Workspace::tab_strip`, powered by
//! Lockbook's Design System (`DesktopDs`).
//!
//! Always claims [`HEADER_H`] (40pt) flush to the panel top so traffic lights
//! and window chrome sit cleanly above the workspace. Active tab renders as an
//! attached canvas plate open seamlessly into the Universal Object Bar below.

use egui::{
    Align, CornerRadius, CursorIcon, DragAndDrop, Id, Layout, Rect, Sense, Stroke, Ui, pos2,
    scroll_area::ScrollBarVisibility, vec2,
};
use lb::Uuid;
use lb::model::file::FileColor;
use workspace_rs::file_cache::{FileCache, FilesExt};
use workspace_rs::search::BrowseMode;
use workspace_rs::tab::{Destination, Place};
use workspace_rs::workspace::ThreadBadge;

use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::controls::MenuEntry,
};
use crate::components::{
    Radius, STROKE_HAIRLINE, Space, TypeRole, claim, display_file_name, phosphor, place_at,
    tab_icon, ui_width,
};

use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::commands::{CommandId, Keymap};
use crate::shell::titlebar::{
    HEADER_H, block_window_drag, tab_drag_gap, tab_left_inset, tab_right_inset,
};

const TAB_PAD_X: f32 = 11.0;
const TAB_MAX_W: f32 = 194.0;
const TAB_MIN_W: f32 = 92.0;
const TAB_ICON_W: f32 = 16.0;
const TAB_ICON_GAP: f32 = 6.0;
const CLOSE_SLOT: f32 = 18.0;
const NEW_TAB_BTN_SLOT: f32 = 32.0;
/// Top air inside `HEADER_H` so attached canvas plates read as grounded tabs.
const TAB_TOP_AIR: f32 = 5.0;
/// Edge band + max speed for horizontal auto-scroll while reordering tabs.
const TAB_EDGE_BAND: f32 = 28.0;
const TAB_EDGE_SPEED: f32 = 900.0;

fn tab_edge_scroll_id() -> Id {
    Id::unique("shell_tab_edge_scroll_x")
}

/// Typed so tab reorder never collides with tree file DnD payloads.
#[derive(Clone, Copy, Debug)]
struct TabReorder(usize);

/// Paint the attached canvas-plate tab strip. Always claims [`HEADER_H`] so
/// the workspace and Universal Object Bar sit cleanly below the titleband.
pub fn show(app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, queue: &mut Vec<Action>) -> bool {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let pinned_folders = &app.settings.pinned_folders;

    let (tabs, can_reopen) = app
        .session
        .ready()
        .map(|ready| {
            let current = ready.workspace.current_tab;
            let can_reopen = ready.workspace.can_reopen_closed_tab();
            let files = ready.workspace.files.read().unwrap();
            let root = files.root().id;
            let in_files = |id| id == root || files.ancestors(id).last() == Some(&root);
            let tabs: Vec<TabInfo> = ready
                .workspace
                .tab_strip
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let title = tab_label(&files, &slot.place.dest);
                    let active = current == Some(slot.id);
                    let file_id = match &slot.place.dest {
                        Destination::File(id) | Destination::FileHistory { id, .. } => Some(*id),
                        _ => None,
                    };
                    let folder_id = match &slot.place.dest {
                        Destination::Search(st)
                            if matches!(st.browse, BrowseMode::Folder | BrowseMode::FolderActivity) =>
                        {
                            if st.scope_path.is_empty() {
                                Some(root)
                            } else {
                                files.by_path(&st.scope_path).map(|f| f.id)
                            }
                        }
                        Destination::MindMap(id) => Some(*id),
                        _ => None,
                    };
                    let pinned = file_id
                        .is_some_and(|id| crate::shell::ops::is_pinned(ready, id))
                        || folder_id.is_some_and(|id| pinned_folders.contains(&id));
                    let in_files = file_id.is_some_and(in_files);
                    let note = file_id.and_then(|id| files.get_by_id(id)).is_some_and(|f| {
                        workspace_rs::show::DocType::from_name(&f.name)
                            == workspace_rs::show::DocType::Markdown
                    });
                    let thread_badge = file_id
                        .map_or(ThreadBadge::None, |id| ready.workspace.thread_badge(id));
                    let is_root_browse = matches!(
                        &slot.place.dest,
                        Destination::Search(st)
                            if st.browse == BrowseMode::Folder && st.scope_path.is_empty()
                    );
                    let color_target =
                        file_id.or_else(|| (!is_root_browse).then_some(folder_id).flatten());
                    let local_colors = &app.settings.local_file_colors;
                    let effective_color = color_target
                        .and_then(|id| ds::effective_file_color(&*files, local_colors, id));
                    let explicit_color = color_target
                        .and_then(|id| files.get_by_id(id))
                        .and_then(|f| ds::own_file_color(f, local_colors));
                    let inherited_from = color_target
                        .and_then(|id| ds::inherited_color_source_name(&*files, local_colors, id));
                    TabInfo {
                        idx: i,
                        title,
                        active,
                        file_id,
                        folder_id,
                        pinned,
                        in_files,
                        note,
                        thread_badge,
                        is_root_browse,
                        effective_color,
                        explicit_color,
                        inherited_from,
                        place: slot.place.clone(),
                    }
                })
                .collect();
            (tabs, can_reopen)
        })
        .unwrap_or_default();
    let tab_count = tabs.len();

    let sidebar_w = ui.max_rect().left() - ui.ctx().content_rect().left();
    let left = tab_left_inset(sidebar_w);
    let right = tab_right_inset();
    let bar_w = ui_width(ui);
    let top_left = pos2(ui.max_rect().left(), ui.max_rect().top());
    let outer = Rect::from_min_size(top_left, vec2(bar_w, HEADER_H));

    // Chrome bar fill + bottom hairline seam (active tab breaks this seam cleanly).
    let chrome_bg = ds.cs.neutral.subtle_bg();
    ui.painter().rect_filled(outer, 0.0, chrome_bg);
    ui.painter().hline(
        outer.left()..=outer.right(),
        outer.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    if left > 0.0 {
        let _ = ui.allocate_rect(Rect::from_min_size(top_left, vec2(left, HEADER_H)), Sense::hover());
    }

    const TAB_GAP: f32 = 2.0;
    let mid_left = top_left.x + left;
    let tab_widths: Vec<f32> = tabs.iter().map(|tab| measure_tab_w(ui, &tab.title)).collect();
    let content_w: f32 = tab_widths.iter().sum::<f32>()
        + TAB_GAP * tab_count.saturating_sub(1) as f32;
    let reserve_add = if app.product_open() { NEW_TAB_BTN_SLOT + 4.0 } else { 0.0 };
    let scroll_w = tab_scroll_w(bar_w, left, right + reserve_add, content_w);

    // Track active tab index AND strip width so newly opened, switched, or narrowed tabs
    // stay scrolled cleanly into view.
    let active_idx = tabs.iter().position(|t| t.active);
    let last_active_id = Id::unique("shell_tab_strip_last_active");
    let last_width_id = Id::unique("shell_tab_strip_last_scroll_w");
    let prev_active: Option<usize> = ui.ctx().data(|d| d.get_temp(last_active_id)).flatten();
    let prev_scroll_w: f32 = ui.ctx().data(|d| d.get_temp(last_width_id)).unwrap_or(scroll_w);
    let width_changed = (scroll_w - prev_scroll_w).abs() > 1.0;
    let scroll_active_into_view = active_idx.is_some() && (active_idx != prev_active || width_changed);
    ui.ctx().data_mut(|d| {
        d.insert_temp(last_active_id, active_idx);
        d.insert_temp(last_width_id, scroll_w);
    });

    let mut any_tab_clicked = false;
    if tab_count > 0 && scroll_w > 0.5 {
        let scroll_rect = Rect::from_min_size(pos2(mid_left, top_left.y), vec2(scroll_w, HEADER_H));
        block_window_drag(ui.ctx(), scroll_rect);
        let _ = place_at(ui, scroll_rect, Layout::top_down(Align::Min), |ui| {
            ui.set_width(scroll_w);
            ui.set_height(HEADER_H);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let mut hscroll = egui::ScrollArea::horizontal()
                .id_salt("shell_tab_scroll")
                .max_width(scroll_w)
                .auto_shrink([false, false])
                .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
            if let Some(x) = ui
                .ctx()
                .data_mut(|d| d.remove_temp::<f32>(tab_edge_scroll_id()))
            {
                hscroll = hscroll.horizontal_scroll_offset(x);
            }
            let out = hscroll.show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.set_height(HEADER_H);
                let strip_tl = pos2(ui.max_rect().left(), ui.max_rect().top());
                let mut x = strip_tl.x;
                let reordering = DragAndDrop::has_payload_of_type::<TabReorder>(ui.ctx());
                if reordering {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                for (i, (tab, &w)) in tabs.iter().zip(tab_widths.iter()).enumerate() {
                    if i > 0 {
                        x += TAB_GAP;
                    }
                    let tab_r = Rect::from_min_size(pos2(x, strip_tl.y), vec2(w, HEADER_H));
                    if scroll_active_into_view && tab.active {
                        ui.scroll_to_rect(tab_r, None);
                    }
                    let (out, _) = place_at(ui, tab_r, Layout::top_down(Align::Min), |ui| {
                        tab_button(ui, ds, &keymap, tab, tab_count, can_reopen)
                    });
                    if out.clicked {
                        any_tab_clicked = true;
                    }
                    apply_tab_out(queue, tab, out);
                    x += w;
                }
                claim(ui, Rect::from_min_size(strip_tl, vec2(content_w.max(1.0), HEADER_H)));
            });

            // Translate vertical mouse-wheel over the tab strip into horizontal scroll.
            let max_off = (out.content_size.x - scroll_w).max(0.0);
            if max_off > 0.5 && ui.rect_contains_pointer(scroll_rect) {
                let wheel = ui.input(|i| i.smooth_scroll_delta);
                if wheel.y.abs() > 0.5 && wheel.x.abs() < 0.5 {
                    let next_off = (out.state.clamped_offset().x - wheel.y).clamp(0.0, max_off);
                    if (next_off - out.state.clamped_offset().x).abs() > 0.25 {
                        ui.ctx().data_mut(|d| d.insert_temp(tab_edge_scroll_id(), next_off));
                        ui.ctx().request_repaint();
                    }
                }
            }

            if DragAndDrop::has_payload_of_type::<TabReorder>(ui.ctx()) {
                if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                    let clip = scroll_rect;
                    if clip.width() >= TAB_EDGE_BAND * 2.0 {
                        let dt = ui.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.05);
                        let max_off = (out.content_size.x - scroll_w).max(0.0);
                        if max_off > 0.5 {
                            let mut off = out.state.clamped_offset().x;
                            let mut moved = false;
                            if pointer.x < clip.left() + TAB_EDGE_BAND {
                                let depth = ((clip.left() + TAB_EDGE_BAND - pointer.x)
                                    / TAB_EDGE_BAND)
                                    .clamp(0.0, 1.0);
                                off = (off - TAB_EDGE_SPEED * depth * dt).max(0.0);
                                moved = true;
                            } else if pointer.x > clip.right() - TAB_EDGE_BAND {
                                let depth = ((pointer.x - (clip.right() - TAB_EDGE_BAND))
                                    / TAB_EDGE_BAND)
                                    .clamp(0.0, 1.0);
                                off = (off + TAB_EDGE_SPEED * depth * dt).min(max_off);
                                moved = true;
                            }
                            if moved && (off - out.state.clamped_offset().x).abs() > 0.25 {
                                ui.ctx()
                                    .data_mut(|d| d.insert_temp(tab_edge_scroll_id(), off));
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                }
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
        });
    }
    drop(keymap);
    if any_tab_clicked {
        app.blur_sidebar(ui.ctx());
    }

    // Trailing `+` new folder tab button (always reachable right after the strip).
    if app.product_open() {
        let add_x = mid_left + if tab_count > 0 { scroll_w + 4.0 } else { 0.0 };
        let add_max_x = top_left.x + bar_w - right - NEW_TAB_BTN_SLOT;
        if add_x <= add_max_x + 2.0 {
            let add_slot = Rect::from_min_size(
                pos2(add_x, top_left.y + TAB_TOP_AIR),
                vec2(NEW_TAB_BTN_SLOT - 2.0, HEADER_H - TAB_TOP_AIR - 4.0),
            );
            block_window_drag(ui.ctx(), add_slot);
            let (resp, _) = place_at(
                ui,
                add_slot,
                Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PLUS)
                        .style(ds.btn)
                        .size(ButtonSize::Compact)
                        .ground(SurfaceGround::Chrome)
                        .id(ui.make_persistent_id("shell_new_folder_tab_btn"))
                        .show(ui)
                },
            );
            let tip_kbd = ds::cmd_shortcut("T");
            ds::show_tooltip(ui.ctx(), ds, &resp, "New folder tab", Some(&tip_kbd));
            if activated(&resp) {
                queue.push(A::NewFolderTab);
            }
        }
    }

    if right > 0.0 {
        let right_r =
            Rect::from_min_size(pos2(top_left.x + bar_w - right, top_left.y), vec2(right, HEADER_H));
        let _ = ui.allocate_rect(right_r, Sense::hover());
    }

    claim(ui, outer);
    true
}

/// Human-friendly tab label for any [`Destination`].
pub fn tab_label(files: &FileCache, dest: &Destination) -> String {
    match dest {
        Destination::File(id) | Destination::SpaceInspector(id) => files
            .get_by_id(*id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "Unknown".into()),
        Destination::FileHistory { id, .. } => {
            let name = files
                .get_by_id(*id)
                .map(|f| display_file_name(&f.name).to_string())
                .unwrap_or_else(|| "Unknown".into());
            format!("{name} · History")
        }
        Destination::MindMap(id) => {
            let name = files
                .get_by_id(*id)
                .map(|f| if f.is_root() { "Home".to_string() } else { f.name.clone() })
                .unwrap_or_else(|| "Home".into());
            format!("{name} · Mind Map")
        }
        Destination::Search(st) => {
            let folder_name = || {
                if st.scope_path.is_empty() {
                    "Home".to_string()
                } else {
                    files
                        .by_path(&st.scope_path)
                        .map(|f| if f.is_root() { "Home".to_string() } else { f.name.clone() })
                        .unwrap_or_else(|| {
                            st.scope_path
                                .trim_matches('/')
                                .rsplit('/')
                                .next()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Home")
                                .to_string()
                        })
                }
            };
            let base = match st.browse {
                BrowseMode::Recents => "Recents".to_string(),
                BrowseMode::Shared => "Shared".to_string(),
                BrowseMode::Archive => {
                    if st.scope_path.is_empty() {
                        "Archive".to_string()
                    } else {
                        files
                            .by_path(&st.scope_path)
                            .map(|f| f.name.clone())
                            .unwrap_or_else(|| {
                                st.scope_path
                                    .trim_matches('/')
                                    .rsplit('/')
                                    .next()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("Archive")
                                    .to_string()
                            })
                    }
                }
                BrowseMode::Folder => folder_name(),
                BrowseMode::FolderActivity => format!("{} · Activity", folder_name()),
            };
            let q = st.query.trim();
            if q.is_empty() {
                base
            } else {
                format!("{base}: “{q}”")
            }
        }
        Destination::Diagram(_) => "Diagram".into(),
        Destination::Formula(_) => "Formula".into(),
    }
}

fn measure_tab_w(ui: &Ui, name: &str) -> f32 {
    let nw = crate::components::measure_file_name(ui, display_file_name(name));
    let icon_w = TAB_ICON_W + TAB_ICON_GAP;
    (TAB_PAD_X + icon_w + nw + Space::Xs.pts() + CLOSE_SLOT + TAB_PAD_X + 2.0)
        .ceil()
        .clamp(TAB_MIN_W, TAB_MAX_W)
}

/// Visible tab-scroll width. Never consumes [`tab_drag_gap`] or the caption inset.
fn tab_scroll_w(bar_w: f32, left: f32, right: f32, content_w: f32) -> f32 {
    let chrome = left + right.max(0.0);
    let with_gap = (bar_w - chrome - tab_drag_gap()).max(0.0);
    let available = if with_gap >= TAB_MIN_W { with_gap } else { (bar_w - chrome).max(0.0) };
    content_w.min(available)
}

struct TabInfo {
    idx: usize,
    title: String,
    active: bool,
    file_id: Option<Uuid>,
    folder_id: Option<Uuid>,
    pinned: bool,
    in_files: bool,
    note: bool,
    thread_badge: ThreadBadge,
    is_root_browse: bool,
    effective_color: Option<FileColor>,
    explicit_color: Option<FileColor>,
    inherited_from: Option<String>,
    place: Place,
}

const PDF_EXPORT_ENABLED: bool = false;

struct TabOut {
    clicked: bool,
    select: bool,
    close: bool,
    reorder: Option<(usize, usize)>,
    menu_cmd: Option<&'static str>,
}

fn apply_tab_out(queue: &mut Vec<Action>, tab: &TabInfo, out: TabOut) {
    if let Some((src, dst)) = out.reorder {
        queue.push(A::ReorderTab { src, dst });
        return;
    }
    if let Some(cmd) = out.menu_cmd {
        if let Some(color) = ds::parse_file_color_menu_cmd(cmd) {
            let target =
                tab.file_id.or_else(|| (!tab.is_root_browse).then_some(tab.folder_id).flatten());
            if let Some(id) = target {
                queue.push(A::SetFileColor(vec![id], color));
            }
            return;
        }
        match cmd {
            "close" => queue.push(A::CloseTab(tab.idx)),
            "close_others" => queue.push(A::CloseOtherTabs(tab.idx)),
            "close_left" => queue.push(A::CloseTabsToLeft(tab.idx)),
            "close_right" => queue.push(A::CloseTabsToRight(tab.idx)),
            "close_all" => queue.push(A::CloseAllTabs),
            "reopen_closed" => queue.push(A::ReopenClosedTab),
            "reveal" => queue.extend(tab.file_id.or(tab.folder_id).map(A::RevealInFiles)),
            "rename" => queue.extend(tab.file_id.map(A::OpenRename)),
            "pin" => queue.extend(tab.file_id.or(tab.folder_id).map(A::TogglePin)),
            "move" => queue.extend(tab.file_id.map(|id| A::OpenMove(vec![id]))),
            "duplicate" => queue.extend(tab.file_id.map(|id| A::Duplicate(vec![id]))),
            "share" => queue.extend(tab.file_id.or(tab.folder_id).map(A::OpenShare)),
            "view_history" => queue.extend(tab.file_id.map(|id| A::OpenFileHistory {
                id,
                from: None,
                to: None,
            })),
            "copy_link" => queue.push(A::CopyLink(tab.place.clone())),
            "export" => queue.extend(tab.file_id.map(|id| A::Export(vec![id]))),
            "export_pdf" => queue.extend(tab.file_id.map(A::ExportPdf)),
            "delete" => queue.extend(tab.file_id.map(|id| A::OpenDelete(vec![id]))),
            _ => {}
        }
        return;
    }
    if out.close {
        queue.push(A::CloseTab(tab.idx));
    } else if out.select {
        queue.push(A::SelectTab(tab.idx));
    }
}

fn tab_chrome_rect(body: Rect, active: bool) -> Rect {
    let top = body.top() + TAB_TOP_AIR;
    let bottom = if active { body.bottom() + STROKE_HAIRLINE } else { body.bottom() - 1.0 };
    Rect::from_min_max(pos2(body.left(), top), pos2(body.right(), bottom.max(top + 1.0)))
}

fn tab_button(
    ui: &mut Ui, ds: &DesktopDs, keymap: &Keymap<'_>, tab: &TabInfo, tab_count: usize,
    can_reopen: bool,
) -> TabOut {
    let name = &tab.title;
    let active = tab.active;
    let index = tab.idx;
    let w = measure_tab_w(ui, name);
    let h = HEADER_H;
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let id = ui.scope_id().with("shell_tab").with(index);
    let resp = ui.interact(rect, id, Sense::click_and_drag());

    let menu_id = Id::unique(("shell_tab_menu", index));
    let menu_open = ds::is_popup_open(ui.ctx(), menu_id);

    let dragging = DragAndDrop::has_any_payload(ui.ctx()) || ui.ctx().dragged_id().is_some();
    let over = !dragging
        && (resp.hovered() || menu_open || ui.ctx().rect_contains_pointer(ui.layer_id(), rect));
    let hover_t = ui.ctx().animate_bool(resp.id.with("hov"), over);

    resp.dnd_set_drag_payload(TabReorder(index));

    let radius = CornerRadius { nw: Radius::Control.pts(), ne: Radius::Control.pts(), sw: 0, se: 0 };
    let body = rect;
    let chrome = tab_chrome_rect(body, active);
    let canvas = ds.cs.neutral.app_bg();

    if active {
        ui.painter().rect_filled(chrome, radius, canvas);
        // Subtle border framing the attached top/left/right edges of the active plate.
        let border = Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle());
        ui.painter().rect_stroke(chrome, radius, border, egui::StrokeKind::Inside);
        // Erase the bottom stroke so the plate opens cleanly into the Object Bar below.
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(chrome.left() + 1.0, chrome.bottom() - 2.0),
                pos2(chrome.right() - 1.0, chrome.bottom() + 1.0),
            ),
            0.0,
            canvas,
        );
    } else if hover_t > 0.0 {
        let wash = ds.cs.neutral.subtle_bg().lerp_to_gamma(ds.cs.neutral.ui_bg_hover(), hover_t);
        ui.painter().rect_filled(chrome, radius, wash);
    }

    let ink = if active {
        ds.cs.neutral.text_high()
    } else {
        ds.cs.neutral.text_low().lerp_to_gamma(ds.cs.neutral.text_high(), hover_t * 0.75)
    };
    let icon_ink = if active && matches!(&tab.place.dest, Destination::Search(_)) {
        ds.cs.accent().text_low()
    } else {
        ink
    };

    let cy = chrome.center().y;
    let mut cx = body.left() + TAB_PAD_X;
    let icon_w = TAB_ICON_W;

    let tab_ds = ds.with_file_color(tab.effective_color);
    if tab.is_root_browse {
        ds::paint_lockbook_mark(ui, ds, pos2(cx + icon_w * 0.5, cy), 16.5, !active);
    } else {
        match &tab.place.dest {
            Destination::File(_) => {
                let icon = ds::file_icon_for(name, false, false);
                let icon_center = pos2(cx + icon_w * 0.5, cy);
                ds::kit::file_row::paint_vault_icon(
                    ui,
                    icon_center,
                    16.0,
                    icon,
                    ds.el(),
                    &tab_ds.cs,
                    !active,
                    None,
                );
                if tab.thread_badge != ThreadBadge::None {
                    let tab_ground = if active {
                        canvas
                    } else if hover_t > 0.0 {
                        ds.cs.neutral.subtle_bg().lerp_to_gamma(ds.cs.neutral.ui_bg_hover(), hover_t)
                    } else {
                        ds.cs.neutral.subtle_bg()
                    };
                    ds::kit::file_icons::paint_thread_badge_dot(
                        ui,
                        icon_center,
                        16.0,
                        tab.thread_badge,
                        tab_ground,
                        &ds.cs,
                    );
                }
            }
            Destination::Search(st) if st.browse == BrowseMode::Folder => {
                ds::kit::file_row::paint_vault_icon(
                    ui,
                    pos2(cx + icon_w * 0.5, cy),
                    16.0,
                    ds::kit::file_icons::FileIcon::Folder,
                    ds.el(),
                    &tab_ds.cs,
                    !active,
                    None,
                );
            }
            other => {
                let icon = match other {
                    Destination::Search(st) => match st.browse {
                        BrowseMode::Folder => phosphor::FOLDER,
                        BrowseMode::FolderActivity => phosphor::PULSE,
                        BrowseMode::Recents => phosphor::CLOCK,
                        BrowseMode::Shared => phosphor::USERS,
                        BrowseMode::Archive => phosphor::ARCHIVE,
                    },
                    _ => tab_icon(other, name),
                };
                ds::kit::elements::paint_icon_centered(
                    ui.painter(),
                    pos2(cx + icon_w * 0.5, cy),
                    icon,
                    15.0,
                    ds.el().icon_style,
                    if matches!(other, Destination::FileHistory { .. }) && active {
                        tab_ds.cs.accent().text_low()
                    } else {
                        icon_ink
                    },
                );
            }
        }
    }
    cx += icon_w + TAB_ICON_GAP;

    let label = if matches!(tab.place.dest, Destination::File(_)) {
        display_file_name(name)
    } else {
        name.as_str()
    };
    let show_close = over || active;
    let close_reserve = if show_close { CLOSE_SLOT + 2.0 } else { 0.0 };
    let text_max = (body.right() - TAB_PAD_X - close_reserve - cx).max(8.0);
    let name_lh = TypeRole::Body.line_height();
    crate::components::paint_file_name(
        ui,
        label,
        ink,
        Rect::from_min_size(pos2(cx, cy - name_lh / 2.0), vec2(text_max, name_lh)),
    );

    let mut close = false;
    if show_close {
        let close_center = pos2(body.right() - TAB_PAD_X - CLOSE_SLOT / 2.0, cy);
        let close_vis = Rect::from_center_size(close_center, vec2(20.0, 20.0));
        let close_hit = Rect::from_center_size(close_center, vec2(24.0, 24.0));
        let close_id = ui.scope_id().with("shell_tab_close").with(index);
        let close_resp = ui.interact(close_hit, close_id, Sense::click());
        let close_over = ui.ctx().rect_contains_pointer(ui.layer_id(), close_hit);
        let close_h = ui.ctx().animate_bool(close_resp.id, close_over);
        if close_h > 0.0 || close_over {
            let fill = if close_resp.is_pointer_button_down_on() {
                ds.cs.neutral.ui_bg_active()
            } else {
                ds.cs.neutral.ui_bg_hover()
            };
            ui.painter()
                .rect_filled(close_vis, Radius::Sm.corner(), fill);
        }
        let x_color = ds.cs.muted_text.lerp_to_gamma(ds.cs.neutral.text_high(), close_h);
        let xg = ui.painter().layout_no_wrap(
            phosphor::X.into(),
            egui::FontId::new(12.5, egui::FontFamily::Name(std::sync::Arc::from("phosphor"))),
            x_color,
        );
        ui.painter()
            .galley(close_vis.center() - xg.size() / 2.0, xg, x_color);
        if close_resp.clicked() {
            close = true;
        }
    }

    // Drop target indicator for tab reordering.
    let mut reorder = None;
    if let (Some(pointer), Some(payload)) =
        (ui.input(|i| i.pointer.interact_pos()), DragAndDrop::payload::<TabReorder>(ui.ctx()))
    {
        if body.contains(pointer) {
            let drop_left = pointer.x < body.center().x;
            let dst = if drop_left { index } else { index + 1 };
            let src = payload.0;
            let is_noop = dst == src || dst == src + 1;
            if !is_noop {
                let x = if drop_left { body.left() } else { body.right() };
                let layer = egui::LayerId::new(
                    egui::Order::Foreground,
                    Id::unique("shell_tab_reorder_drop"),
                );
                let painter = ui.ctx().layer_painter(layer);
                painter.vline(
                    x,
                    chrome.top()..=chrome.bottom(),
                    Stroke::new(2.0, ds.cs.accent().solid()),
                );
                if let Some(src) = resp.dnd_release_payload::<TabReorder>() {
                    reorder = Some((src.0, dst));
                }
            }
        }
    }

    if resp.secondary_clicked() {
        let anchor = resp
            .interact_pointer_pos()
            .unwrap_or_else(|| pos2(body.left() + 8.0, body.bottom() + 2.0));
        ds::open_popup(ui.ctx(), menu_id, anchor);
    }

    let mut menu_cmd = None;
    if ds::is_popup_open(ui.ctx(), menu_id) {
        let entries = build_tab_menu(ds, tab, tab_count, can_reopen, keymap);
        menu_cmd = ds::show_popup_menu(ui.ctx(), ds, menu_id, 210.0, &entries);
    }

    let middle_close = resp.middle_clicked();
    let primary = resp.clicked() && !close && reorder.is_none() && menu_cmd.is_none();
    let select = primary && !active;

    TabOut { clicked: primary, select, close: close || middle_close, reorder, menu_cmd }
}

fn build_tab_menu(
    ds: &DesktopDs, tab: &TabInfo, tab_count: usize, can_reopen: bool, keymap: &Keymap<'_>,
) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let close_kbd = keymap.label(CommandId::TabClose);
    entries.push(MenuEntry::item(
        "close",
        Some(phosphor::X),
        true,
        "Close",
        close_kbd.as_deref(),
    ));
    if tab_count >= 2 {
        entries.push(MenuEntry::item(
            "close_others",
            Some(phosphor::X_CIRCLE),
            false,
            "Close Others",
            None,
        ));
    }
    if tab.idx > 0 {
        entries.push(MenuEntry::item(
            "close_left",
            Some(phosphor::CARET_LEFT),
            false,
            "Close to the Left",
            None,
        ));
    }
    if tab.idx + 1 < tab_count {
        entries.push(MenuEntry::item(
            "close_right",
            Some(phosphor::CARET_RIGHT),
            false,
            "Close to the Right",
            None,
        ));
    }
    entries.push(MenuEntry::item(
        "close_all",
        Some(phosphor::TABS),
        false,
        "Close All",
        None,
    ));

    let is_file = tab.file_id.is_some();
    let has_link = tab.place.to_url().is_some();
    if is_file || has_link || can_reopen {
        entries.push(MenuEntry::Separator);
    }
    if is_file {
        if tab.in_files {
            entries.push(MenuEntry::item(
                "reveal",
                Some(phosphor::FOLDER),
                true,
                "Reveal in Files",
                None,
            ));
            entries.push(MenuEntry::Separator);
        }
        let rename_kbd = keymap.label(CommandId::FileRename);
        entries.push(MenuEntry::item(
            "rename",
            Some(phosphor::PENCIL),
            true,
            "Rename…",
            rename_kbd.as_deref(),
        ));
        if tab.in_files {
            let pin_kbd = keymap.label(CommandId::FilePin);
            entries.push(MenuEntry::item(
                "pin",
                Some(phosphor::PUSH_PIN),
                true,
                if tab.pinned { "Unpin" } else { "Pin" },
                pin_kbd.as_deref(),
            ));
            let move_kbd = keymap.label(CommandId::FileMove);
            entries.push(MenuEntry::item(
                "move",
                Some(phosphor::FOLDERS),
                false,
                "Move…",
                move_kbd.as_deref(),
            ));
            entries.push(MenuEntry::item(
                "duplicate",
                Some(phosphor::COPY),
                false,
                "Duplicate",
                None,
            ));
        }
        entries.push(MenuEntry::Separator);
        entries.push(ds::file_color_menu_entry(
            &ds.cs,
            tab.explicit_color,
            tab.explicit_color.is_some(),
            tab.inherited_from.as_deref(),
        ));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::item(
            "share",
            Some(phosphor::USERS),
            true,
            "Share…",
            None,
        ));
        if matches!(tab.place.dest, Destination::File(_)) {
            entries.push(MenuEntry::item(
                "view_history",
                Some(phosphor::CLOCK_COUNTER_CLOCKWISE),
                true,
                "View History",
                None,
            ));
        }
    } else if tab.folder_id.is_some() && !tab.is_root_browse {
        let pin_kbd = keymap.label(CommandId::FilePin);
        entries.push(MenuEntry::item(
            "pin",
            Some(phosphor::PUSH_PIN),
            true,
            if tab.pinned { "Unpin Folder" } else { "Pin Folder" },
            pin_kbd.as_deref(),
        ));
        entries.push(MenuEntry::Separator);
        entries.push(ds::file_color_menu_entry(
            &ds.cs,
            tab.explicit_color,
            tab.explicit_color.is_some(),
            tab.inherited_from.as_deref(),
        ));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::item("share", Some(phosphor::USERS), true, "Share…", None));
    }

    if has_link {
        let link_kbd = keymap.label(CommandId::FileCopyLink);
        entries.push(MenuEntry::item(
            "copy_link",
            Some(phosphor::LINK),
            false,
            "Copy Link",
            link_kbd.as_deref(),
        ));
    }
    if is_file {
        entries.push(MenuEntry::item(
            "export",
            Some(phosphor::DOWNLOAD_SIMPLE),
            false,
            "Export…",
            None,
        ));
        if PDF_EXPORT_ENABLED && tab.note {
            entries.push(MenuEntry::item(
                "export_pdf",
                Some(phosphor::FILE_PDF),
                false,
                "Export as PDF…",
                None,
            ));
        }
        entries.push(MenuEntry::Separator);
        let del_kbd = keymap.label(CommandId::FileDelete);
        entries.push(MenuEntry::danger(
            "delete",
            Some(phosphor::TRASH),
            "Delete…",
            del_kbd.as_deref(),
        ));
    }
    if can_reopen {
        entries.push(MenuEntry::Separator);
        let reopen_kbd = keymap.label(CommandId::TabReopenClosed);
        entries.push(MenuEntry::item(
            "reopen_closed",
            Some(phosphor::ARROWS_CLOCKWISE),
            false,
            "Reopen Closed Tab",
            reopen_kbd.as_deref(),
        ));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::install;
    use crate::shell::ShellApp;
    use egui::{CentralPanel, Context, Pos2, RawInput, Rect, Vec2};

    #[test]
    fn empty_strip_still_claims_titleband() {
        let mut app = ShellApp::default();
        let ctx = Context::default();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        };
        ctx.run_pass(input.clone(), |ctx| {
            install(ctx);
        })
        .textures_delta
        .clear();
        let mut claimed_h = 0.0_f32;
        ctx.run_pass(input, |ctx| {
            install(ctx);
            let ds = DesktopDs::resolve(ctx);
            ctx.root_ui(|ui| {
                CentralPanel::default().show(ui, |ui| {
                    let top = ui.max_rect().top();
                    let mut queue = Vec::new();
                    assert!(show(&mut app, ui, &ds, &mut queue));
                    claimed_h = ui.cursor().top() - top;
                })
            });
        })
        .textures_delta
        .clear();
        assert!(
            (claimed_h - HEADER_H).abs() < 0.5,
            "empty strip claimed {claimed_h:.1}, want HEADER_H={HEADER_H:.1}"
        );
    }

    #[test]
    fn overflowing_tabs_leave_drag_gap() {
        let bar = 800.0;
        let left = 0.0;
        let right = 10.0;
        let content = 5000.0;
        let w = tab_scroll_w(bar, left, right, content);
        let leftover = bar - left - w - right;
        assert!(
            leftover + 0.01 >= tab_drag_gap(),
            "leftover={leftover:.1} want ≥ drag gap {}",
            tab_drag_gap()
        );
        assert!((leftover - tab_drag_gap()).abs() < 0.5);
    }

    #[test]
    fn few_tabs_scroll_matches_content() {
        let w = tab_scroll_w(800.0, 0.0, 10.0, 200.0);
        assert!((w - 200.0).abs() < 0.5);
    }

    #[test]
    fn narrow_bar_keeps_drag_gap() {
        let gap = tab_drag_gap();
        let bar = 200.0;
        let left = 40.0;
        let right = 20.0;
        let w = tab_scroll_w(bar, left, right, 500.0);
        assert!((w - (bar - left - right - gap)).abs() < 0.5);
        assert!(w >= 0.0);
        assert!(bar - left - w - right + 0.01 >= gap);
    }
}
