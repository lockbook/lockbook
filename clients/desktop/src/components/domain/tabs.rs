//! Attached canvas-plate tab strip driven by `Workspace::tab_strip`, powered by
//! Lockbook's Design System (`DesktopDs`).
//!
//! Always claims [`HEADER_H`] (40pt) flush to the panel top so traffic lights
//! and window chrome sit cleanly above the workspace. Active tab renders as an
//! attached canvas plate open seamlessly into the Universal Object Bar below.

use egui::{
    Align, Color32, CornerRadius, CursorIcon, DragAndDrop, Id, Layout, Mesh, Rect, Sense, Shape,
    Stroke, Ui, UiBuilder, epaint::Vertex, pos2, vec2,
};
use lb::Uuid;
use lb::model::meta::FileColor;
use workspace_rs::file_cache::{FileCache, FilesExt};
use crate::shell::ws_compat::BrowseMode;
use workspace_rs::tab::{Destination, Place, SessionId};
use workspace_rs::workspace::ThreadBadge;

use lb_ui::primitives::button::{Size as ButtonSize, Variant as BtnVariant};

use crate::components::ds::{self, DesktopDs};
use crate::components::foundation::menu::MenuEntry;
use crate::components::foundation::ui_host::{activated, show_icon_button};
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
const TAB_PAD_X_COMPRESSED: f32 = 8.0;
const TAB_MAX_W: f32 = 194.0;
const TAB_MIN_W: f32 = 92.0;
/// Minimum shrunk tab width before horizontal overflow scrolling begins (`M18`).
const TAB_SHRINK_MIN_W: f32 = 128.0;
const TAB_ICON_W: f32 = 16.0;
const TAB_ICON_GAP: f32 = 6.0;
const CLOSE_SLOT: f32 = 18.0;
const NEW_TAB_BTN_SLOT: f32 = 32.0;
const OVERFLOW_BTN_SLOT: f32 = 28.0;
/// Breathing room at the right end of the strip so the last tab's rounded hover plate
/// is never clipped flat against the viewport edge (`L21`).
const STRIP_END_PAD: f32 = 2.0;
/// Width of the subtle horizontal edge fade painted when the tab strip overflows.
const EDGE_FADE_W: f32 = 26.0;
/// Top air inside `HEADER_H` so attached canvas plates read as grounded tabs.
const TAB_TOP_AIR: f32 = 5.0;
/// Edge band + max speed for horizontal auto-scroll while reordering tabs.
const TAB_EDGE_BAND: f32 = 28.0;
const TAB_EDGE_SPEED: f32 = 900.0;

const TAB_OVERFLOW_IDS: [&str; 64] = [
    "tab_ov_0", "tab_ov_1", "tab_ov_2", "tab_ov_3", "tab_ov_4", "tab_ov_5", "tab_ov_6", "tab_ov_7",
    "tab_ov_8", "tab_ov_9", "tab_ov_10", "tab_ov_11", "tab_ov_12", "tab_ov_13", "tab_ov_14",
    "tab_ov_15", "tab_ov_16", "tab_ov_17", "tab_ov_18", "tab_ov_19", "tab_ov_20", "tab_ov_21",
    "tab_ov_22", "tab_ov_23", "tab_ov_24", "tab_ov_25", "tab_ov_26", "tab_ov_27", "tab_ov_28",
    "tab_ov_29", "tab_ov_30", "tab_ov_31", "tab_ov_32", "tab_ov_33", "tab_ov_34", "tab_ov_35",
    "tab_ov_36", "tab_ov_37", "tab_ov_38", "tab_ov_39", "tab_ov_40", "tab_ov_41", "tab_ov_42",
    "tab_ov_43", "tab_ov_44", "tab_ov_45", "tab_ov_46", "tab_ov_47", "tab_ov_48", "tab_ov_49",
    "tab_ov_50", "tab_ov_51", "tab_ov_52", "tab_ov_53", "tab_ov_54", "tab_ov_55", "tab_ov_56",
    "tab_ov_57", "tab_ov_58", "tab_ov_59", "tab_ov_60", "tab_ov_61", "tab_ov_62", "tab_ov_63",
];

fn tab_edge_scroll_id() -> Id {
    Id::unique("shell_tab_edge_scroll_x")
}

fn tab_last_scroll_off_id() -> Id {
    Id::unique("shell_tab_last_scroll_off_x")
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
                        Destination::File(id) => Some(*id),
                        _ => None,
                    };
                    let folder_id = match &slot.place.dest {
                        Destination::Search(st)
                            if crate::shell::ws_compat::browse_mode_of(st) == BrowseMode::Folder =>
                        {
                            let scope = crate::shell::ws_compat::folder_scope_of(st);
                            if scope.is_empty() {
                                Some(root)
                            } else {
                                files.by_path(scope).map(|f| f.id)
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
                            if crate::shell::ws_compat::browse_mode_of(st) == BrowseMode::Folder
                                && crate::shell::ws_compat::folder_scope_of(st).is_empty()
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
                    let tooltip = tab_tooltip(&files, &slot.place.dest, &title);
                    TabInfo {
                        idx: i,
                        slot_id: slot.id,
                        title,
                        tooltip,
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
    let chrome_bg = ds.cs.neutral.subtle;
    ui.painter().rect_filled(outer, 0.0, chrome_bg);
    ui.painter().hline(
        outer.left()..=outer.right(),
        outer.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle),
    );

    if left > 0.0 {
        let _ = ui.allocate_rect(Rect::from_min_size(top_left, vec2(left, HEADER_H)), Sense::hover());
    }

    const TAB_GAP: f32 = 2.0;
    let mid_left = top_left.x + left;
    let preferred_widths: Vec<f32> = tabs
        .iter()
        .map(|tab| measure_tab_w(ui, tab_display_label(tab)))
        .collect();
    let reserve_add = if app.product_open() { NEW_TAB_BTN_SLOT + 4.0 } else { 0.0 };

    // Shrink tabs gracefully before overflowing; if they still exceed the strip,
    // reserve the compact `▾` overflow trigger beside `+` and recompute widths.
    let avail_no_ov = tab_available_w(bar_w, left, right + reserve_add);
    let widths_no_ov = layout_tab_widths(&preferred_widths, avail_no_ov, TAB_GAP);
    let content_no_ov = strip_content_w(&widths_no_ov, TAB_GAP);
    let is_overflowing = tab_count > 0 && content_no_ov > avail_no_ov + 0.5;
    let reserve_ov = if is_overflowing { OVERFLOW_BTN_SLOT + 2.0 } else { 0.0 };
    let (tab_widths, content_w, scroll_w) = if is_overflowing {
        let avail = tab_available_w(bar_w, left, right + reserve_add + reserve_ov);
        let widths = layout_tab_widths(&preferred_widths, avail, TAB_GAP);
        let cw = strip_content_w(&widths, TAB_GAP);
        (widths, cw, cw.min(avail))
    } else {
        (widths_no_ov, content_no_ov, tab_scroll_w(bar_w, left, right + reserve_add, content_no_ov))
    };

    // Track active tab identity, count, AND strip width so newly opened, switched,
    // or narrowed tabs snap cleanly into view on the same frame (`M18`).
    let active_idx = tabs.iter().position(|t| t.active);
    let active_slot = active_idx.map(|i| tabs[i].slot_id);
    let last_active_id = Id::unique("shell_tab_strip_last_active_slot");
    let last_count_id = Id::unique("shell_tab_strip_last_count");
    let last_width_id = Id::unique("shell_tab_strip_last_scroll_w");
    let prev_active: Option<SessionId> = ui.ctx().data(|d| d.get_temp(last_active_id)).flatten();
    let prev_count: usize = ui.ctx().data(|d| d.get_temp(last_count_id)).unwrap_or(tab_count);
    let prev_scroll_w: f32 = ui.ctx().data(|d| d.get_temp(last_width_id)).unwrap_or(scroll_w);
    let prev_scroll_off: f32 =
        ui.ctx().data(|d| d.get_temp(tab_last_scroll_off_id())).unwrap_or(0.0);
    let width_changed = (scroll_w - prev_scroll_w).abs() > 1.0;
    let scroll_active_into_view = active_idx.is_some()
        && (active_slot != prev_active || width_changed || tab_count != prev_count);
    ui.ctx().data_mut(|d| {
        d.insert_temp(last_active_id, active_slot);
        d.insert_temp(last_count_id, tab_count);
        d.insert_temp(last_width_id, scroll_w);
    });

    let mut any_tab_clicked = false;
    let max_off = (content_w - scroll_w).max(0.0);
    let explicit_scroll_x = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<f32>(tab_edge_scroll_id()));
    let mut current_scroll_off = if let Some(x) = explicit_scroll_x {
        x.clamp(0.0, max_off)
    } else if scroll_active_into_view {
        if let Some(idx) = active_idx {
            compute_active_tab_scroll_offset(
                &tab_widths,
                TAB_GAP,
                idx,
                prev_scroll_off,
                scroll_w,
                content_w,
            )
        } else {
            prev_scroll_off.clamp(0.0, max_off)
        }
    } else {
        prev_scroll_off.clamp(0.0, max_off)
    };

    if tab_count > 0 && scroll_w > 0.5 {
        let scroll_rect = Rect::from_min_size(pos2(mid_left, top_left.y), vec2(scroll_w, HEADER_H));
        block_window_drag(ui.ctx(), scroll_rect);

        // Apply horizontal/vertical mouse-wheel scrolling on the same frame before layout.
        if max_off > 0.5 && ui.rect_contains_pointer(scroll_rect) {
            let wheel = ui.input(|i| i.smooth_scroll_delta);
            let delta = if wheel.x.abs() > 0.25 {
                wheel.x
            } else if wheel.y.abs() > 0.25 {
                wheel.y
            } else {
                0.0
            };
            if delta != 0.0 {
                current_scroll_off = (current_scroll_off - delta).clamp(0.0, max_off);
            }
        }
        ui.ctx()
            .data_mut(|d| d.insert_temp(tab_last_scroll_off_id(), current_scroll_off));

        let _ = ui.scope_builder(
            UiBuilder::new()
                .max_rect(scroll_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(scroll_rect.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let mut x = scroll_rect.left() - current_scroll_off;
                let reordering = DragAndDrop::has_payload_of_type::<TabReorder>(ui.ctx());
                if reordering {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                for (i, (tab, &w)) in tabs.iter().zip(tab_widths.iter()).enumerate() {
                    if i > 0 {
                        x += TAB_GAP;
                    }
                    let tab_r = Rect::from_min_size(pos2(x, scroll_rect.top()), vec2(w, HEADER_H));
                    let (out, _) = place_at(ui, tab_r, Layout::top_down(Align::Min), |ui| {
                        tab_button(ui, ds, &keymap, tab, w, tab_count, can_reopen)
                    });
                    if out.clicked {
                        any_tab_clicked = true;
                    }
                    apply_tab_out(queue, tab, out);
                    x += w;
                }

                if reordering {
                    if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                        let clip = scroll_rect;
                        if clip.width() >= TAB_EDGE_BAND * 2.0 && max_off > 0.5 {
                            let dt = ui.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.05);
                            let mut off = current_scroll_off;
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
                            if moved && (off - current_scroll_off).abs() > 0.25 {
                                ui.ctx()
                                    .data_mut(|d| d.insert_temp(tab_edge_scroll_id(), off));
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
            },
        );

        // Subtle horizontal edge fades when scrolled or overflowing (`M18`).
        if max_off > 0.5 {
            let fade_top = scroll_rect.top();
            let fade_bot = scroll_rect.bottom() - 1.0;
            if current_scroll_off > 1.0 {
                let r = Rect::from_min_max(
                    pos2(scroll_rect.left(), fade_top),
                    pos2((scroll_rect.left() + EDGE_FADE_W).min(scroll_rect.right()), fade_bot),
                );
                paint_h_edge_fade(ui.painter(), r, chrome_bg, true);
            }
            if current_scroll_off < max_off - 1.0 {
                let r = Rect::from_min_max(
                    pos2((scroll_rect.right() - EDGE_FADE_W).max(scroll_rect.left()), fade_top),
                    pos2(scroll_rect.right(), fade_bot),
                );
                paint_h_edge_fade(ui.painter(), r, chrome_bg, false);
            }
        }
    } else {
        ui.ctx().data_mut(|d| d.insert_temp(tab_last_scroll_off_id(), 0.0_f32));
    }
    if any_tab_clicked {
        app.blur_sidebar(ui.ctx());
    }

    // Compact overflow menu button (`▾`) with Unseen dot / Running ring when tabs overflow (`M18`).
    let mut trailing_x = mid_left + if tab_count > 0 { scroll_w + 2.0 } else { 0.0 };
    if is_overflowing {
        let ov_slot = Rect::from_min_size(
            pos2(trailing_x, top_left.y + TAB_TOP_AIR),
            vec2(OVERFLOW_BTN_SLOT, HEADER_H - TAB_TOP_AIR - 4.0),
        );
        let ov_menu_id = Id::unique("shell_tab_overflow_menu");
        let ov_open = ds::is_popup_open(ui.ctx(), ov_menu_id);
        block_window_drag(ui.ctx(), ov_slot);

        let mut has_hidden_unseen = false;
        let mut has_hidden_running = false;
        let mut tx = 0.0_f32;
        for (i, (tab, &w)) in tabs.iter().zip(tab_widths.iter()).enumerate() {
            if i > 0 {
                tx += TAB_GAP;
            }
            let hidden =
                tx + w < current_scroll_off + 8.0 || tx > current_scroll_off + scroll_w - 8.0;
            if hidden {
                match tab.thread_badge {
                    ThreadBadge::Unseen => has_hidden_unseen = true,
                    ThreadBadge::Running => has_hidden_running = true,
                    ThreadBadge::None => {}
                }
            }
            tx += w;
        }

        let (ov_resp, _) = place_at(
            ui,
            ov_slot,
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                show_icon_button(
                    ui,
                    ui.make_persistent_id("shell_tab_overflow_btn"),
                    BtnVariant::Ghost,
                    phosphor::CARET_DOWN,
                    ButtonSize::Compact,
                    ov_open,
                    false,
                    false,
                    &ds.cs,
                )
            },
        );
        if has_hidden_unseen {
            let dot_c = pos2(ov_slot.right() - 5.5, ov_slot.top() + 5.5);
            ui.painter().circle_filled(dot_c, 4.2, chrome_bg);
            ui.painter().circle_filled(dot_c, 3.0, ds.cs.accent().solid);
        } else if has_hidden_running {
            let dot_c = pos2(ov_slot.right() - 5.5, ov_slot.top() + 5.5);
            ui.painter().circle_filled(dot_c, 4.2, chrome_bg);
            ui.painter()
                .circle_stroke(dot_c, 2.5, Stroke::new(1.5, ds.cs.accent().solid));
        }
        let ov_tip = match (has_hidden_unseen, has_hidden_running) {
            (true, true) => format!("All open tabs ({tab_count}) · unseen & running threads"),
            (true, false) => format!("All open tabs ({tab_count}) · unseen activity"),
            (false, true) => format!("All open tabs ({tab_count}) · running thread"),
            (false, false) => format!("All open tabs ({tab_count})"),
        };
        ds::show_tooltip(ui.ctx(), ds, &ov_resp, &ov_tip, None);
        if activated(&ov_resp) {
            ds::toggle_popup(
                ui.ctx(),
                ov_menu_id,
                pos2(ov_slot.left(), ov_slot.bottom() + 4.0),
                ov_slot,
            );
        }
        if ds::is_popup_open(ui.ctx(), ov_menu_id) {
            let entries: Vec<MenuEntry> = tabs
                .iter()
                .take(TAB_OVERFLOW_IDS.len())
                .map(|tab| {
                    let lbl = tab_display_label(tab).to_string();
                    let icon = overflow_menu_icon(tab);
                    let badge = match tab.thread_badge {
                        ThreadBadge::Unseen => Some("Unseen"),
                        ThreadBadge::Running => Some("Running"),
                        ThreadBadge::None => None,
                    };
                    MenuEntry::toggle(TAB_OVERFLOW_IDS[tab.idx], Some(icon), lbl, badge, tab.active)
                })
                .collect();
            if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, ov_menu_id, 220.0, &entries) {
                if let Some(idx) = TAB_OVERFLOW_IDS.iter().position(|&id| id == cmd) {
                    queue.push(A::SelectTab(idx));
                }
            }
        }
        trailing_x = ov_slot.right() + 2.0;
    }

    // Trailing `+` new folder tab button (always reachable right after the strip).
    if app.product_open() {
        let add_x = if is_overflowing {
            trailing_x
        } else {
            mid_left + if tab_count > 0 { scroll_w + 4.0 } else { 0.0 }
        };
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
                    show_icon_button(
                        ui,
                        ui.make_persistent_id("shell_new_folder_tab_btn"),
                        BtnVariant::Ghost,
                        phosphor::PLUS,
                        ButtonSize::Compact,
                        false,
                        false,
                        false,
                        &ds.cs,
                    )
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
        Destination::MindMap(id) => {
            let name = files
                .get_by_id(*id)
                .map(|f| if f.is_root() { "Home".to_string() } else { f.name.clone() })
                .unwrap_or_else(|| "Home".into());
            format!("{name} · Mind Map")
        }
        Destination::Search(st) => {
            let (browse, scope) = crate::shell::ws_compat::decode_browse_scope(&st.scope_path);
            let folder_name = || {
                if scope.is_empty() {
                    "Home".to_string()
                } else {
                    files
                        .by_path(scope)
                        .map(|f| if f.is_root() { "Home".to_string() } else { f.name.clone() })
                        .unwrap_or_else(|| {
                            scope
                                .trim_matches('/')
                                .rsplit('/')
                                .next()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Home")
                                .to_string()
                        })
                }
            };
            let base = match browse {
                BrowseMode::Recents => "Recents".to_string(),
                BrowseMode::Shared => "Shared".to_string(),
                BrowseMode::Archive => {
                    if scope.is_empty() {
                        "Archive".to_string()
                    } else {
                        files
                            .by_path(scope)
                            .map(|f| f.name.clone())
                            .unwrap_or_else(|| {
                                scope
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
        Destination::LocalFile(path) => path
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned()),
    }
}

fn tab_display_label(tab: &TabInfo) -> &str {
    if matches!(tab.place.dest, Destination::File(_)) {
        display_file_name(&tab.title)
    } else {
        tab.title.as_str()
    }
}

fn measure_tab_w(ui: &Ui, display_label: &str) -> f32 {
    let nw = crate::components::measure_file_name(ui, display_label);
    let icon_w = TAB_ICON_W + TAB_ICON_GAP;
    (TAB_PAD_X + icon_w + nw + Space::Xs.pts() + CLOSE_SLOT + TAB_PAD_X + 2.0)
        .ceil()
        .clamp(TAB_MIN_W, TAB_MAX_W)
}

fn tab_available_w(bar_w: f32, left: f32, right: f32) -> f32 {
    let chrome = left + right.max(0.0);
    let with_gap = (bar_w - chrome - tab_drag_gap()).max(0.0);
    if with_gap >= TAB_MIN_W { with_gap } else { (bar_w - chrome).max(0.0) }
}

/// Visible tab-scroll width. Never consumes [`tab_drag_gap`] or the caption inset.
fn tab_scroll_w(bar_w: f32, left: f32, right: f32, content_w: f32) -> f32 {
    content_w.min(tab_available_w(bar_w, left, right))
}

fn strip_content_w(widths: &[f32], gap: f32) -> f32 {
    if widths.is_empty() {
        return 0.0;
    }
    widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32 + STRIP_END_PAD
}

/// Shrink tabs gracefully (water-filling longest tabs first down to [`TAB_SHRINK_MIN_W`])
/// so more tabs remain visible before horizontal scrolling begins (`M18`).
fn layout_tab_widths(preferred: &[f32], available_w: f32, gap: f32) -> Vec<f32> {
    if preferred.is_empty() {
        return Vec::new();
    }
    if strip_content_w(preferred, gap) <= available_w + 0.5 {
        return preferred.to_vec();
    }
    let budget =
        (available_w - gap * preferred.len().saturating_sub(1) as f32 - STRIP_END_PAD).max(0.0);
    let floor_sum: f32 = preferred.iter().map(|&w| w.min(TAB_SHRINK_MIN_W)).sum();
    if floor_sum > budget {
        return preferred.iter().map(|&w| w.min(TAB_SHRINK_MIN_W)).collect();
    }
    let (mut lo, mut hi) = (TAB_SHRINK_MIN_W, TAB_MAX_W);
    for _ in 0..20 {
        let mid = (lo + hi) * 0.5;
        let sum: f32 = preferred.iter().map(|&w| w.min(mid)).sum();
        if sum <= budget {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    preferred
        .iter()
        .map(|&w| w.min(lo).floor().max(w.min(TAB_SHRINK_MIN_W)))
        .collect()
}

/// Compute the minimum scroll offset adjustment that brings `active_idx` fully
/// into the unobstructed viewport (clear of both left/right edge fades and the
/// trailing overflow button).
fn compute_active_tab_scroll_offset(
    widths: &[f32], gap: f32, active_idx: usize, cur_off: f32, scroll_w: f32, content_w: f32,
) -> f32 {
    let max_off = (content_w - scroll_w).max(0.0);
    if active_idx >= widths.len() || max_off <= 0.5 {
        return 0.0;
    }
    let tab_left: f32 =
        widths[..active_idx].iter().sum::<f32>() + gap * active_idx as f32;
    let tab_w = widths[active_idx];
    let tab_right = tab_left + tab_w;
    let cur = cur_off.clamp(0.0, max_off);
    let safe_fade = EDGE_FADE_W.min(((scroll_w - tab_w) * 0.5).max(0.0));
    let left_inset = if active_idx > 0 { safe_fade } else { 0.0 };
    let right_inset = if active_idx + 1 < widths.len() { safe_fade } else { STRIP_END_PAD };
    let next = if tab_left < cur + left_inset {
        (tab_left - left_inset).max(0.0)
    } else if tab_right + right_inset > cur + scroll_w {
        tab_right + right_inset - scroll_w
    } else {
        cur
    };
    next.clamp(0.0, max_off)
}

fn paint_h_edge_fade(painter: &egui::Painter, rect: Rect, bg: Color32, fade_left: bool) {
    if rect.width() <= 0.5 || rect.height() <= 0.5 {
        return;
    }
    let solid = bg;
    let clear = Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), 0);
    let (c_left, c_right) = if fade_left { (solid, clear) } else { (clear, solid) };
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: c_left });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: c_right });
    mesh.vertices
        .push(Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: c_right });
    mesh.vertices
        .push(Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: c_left });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

fn overflow_menu_icon(tab: &TabInfo) -> &'static str {
    if tab.is_root_browse {
        return phosphor::HOUSE;
    }
    match &tab.place.dest {
        Destination::File(_) => ds::file_icon_for(&tab.title, false, false).phosphor_glyph(),
        Destination::Search(st) => match crate::shell::ws_compat::browse_mode_of(st) {
            BrowseMode::Folder => phosphor::FOLDER,
            BrowseMode::Recents => phosphor::CLOCK,
            BrowseMode::Shared => phosphor::USERS,
            BrowseMode::Archive => phosphor::ARCHIVE,
        },
        other => tab_icon(other, &tab.title),
    }
}

/// Full display title + folder path tooltip for a tab (`L21`).
fn tab_tooltip(files: &FileCache, dest: &Destination, title: &str) -> String {
    let root = files.root().id;
    let ancestor_path = |id: Uuid| -> Option<String> {
        let mut parts: Vec<&str> = files
            .ancestors(id)
            .into_iter()
            .filter(|&a| a != root)
            .filter_map(|a| files.get_by_id(a).map(|f| f.name.as_str()))
            .collect();
        parts.reverse();
        if parts.is_empty() { None } else { Some(parts.join(" / ")) }
    };
    match dest {
        Destination::File(id) => {
            let clean = display_file_name(title);
            match ancestor_path(*id) {
                Some(path) => format!("{clean}\n{path}"),
                None => clean.to_string(),
            }
        }
        Destination::MindMap(id) => {
            match ancestor_path(*id) {
                Some(path) => format!("{title}\n{path}"),
                None => title.to_string(),
            }
        }
        Destination::Search(st) => {
            let (browse, scope) = crate::shell::ws_compat::decode_browse_scope(&st.scope_path);
            if browse == BrowseMode::Folder && !scope.is_empty() {
                if let Some(f) = files.by_path(scope) {
                    if let Some(path) = ancestor_path(f.id) {
                        return format!("{title}\n{path}");
                    }
                }
            }
            title.to_string()
        }
        Destination::LocalFile(path) => format!("{title}\n{}", path.display()),
        _ => title.to_string(),
    }
}

struct TabInfo {
    idx: usize,
    slot_id: SessionId,
    title: String,
    tooltip: String,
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

/// Shared vertical center for tab icons, labels, and close button regardless of
/// active state so activating a tab causes 0.0pt vertical shift (`N10`).
fn tab_content_center_y(body: Rect) -> f32 {
    let top = body.top() + TAB_TOP_AIR;
    let bottom = body.bottom() - 1.0;
    (top + bottom) * 0.5
}

/// Gracefully tighten horizontal padding on compressed tabs so shrunk titles
/// keep extra readable characters before ellipsis kicks in.
fn tab_pad_x(width: f32) -> f32 {
    let t = ((width - TAB_SHRINK_MIN_W) / 28.0).clamp(0.0, 1.0);
    TAB_PAD_X_COMPRESSED + t * (TAB_PAD_X - TAB_PAD_X_COMPRESSED)
}

/// Consistent label width reserving the close slot at rest, hover, and active
/// so hovering an inactive tab never re-truncates or reflows its title (`N10`).
fn tab_label_max_width(body: Rect, text_start_x: f32) -> f32 {
    let pad_x = tab_pad_x(body.width());
    let close_reserve = CLOSE_SLOT + 2.0;
    (body.right() - pad_x - close_reserve - text_start_x).max(8.0)
}

fn tab_button(
    ui: &mut Ui, ds: &DesktopDs, keymap: &Keymap<'_>, tab: &TabInfo, w: f32, tab_count: usize,
    can_reopen: bool,
) -> TabOut {
    let name = &tab.title;
    let active = tab.active;
    let index = tab.idx;
    let h = HEADER_H;
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let id = ui.scope_id().with("shell_tab").with(index);
    let resp = ui.interact(rect, id, Sense::click_and_drag());

    let menu_id = Id::unique(("shell_tab_menu", index));
    let menu_open = ds::is_popup_open(ui.ctx(), menu_id);

    let dragging = DragAndDrop::has_any_payload(ui.ctx()) || ui.ctx().dragged_id().is_some();
    let over = !dragging
        && (resp.hovered()
            || menu_open
            || ui.ctx().rect_contains_pointer(ui.layer_id(), rect.intersect(ui.clip_rect())));
    let hover_t = ui.ctx().animate_bool(resp.id.with("hov"), over);

    resp.dnd_set_drag_payload(TabReorder(index));

    let radius = CornerRadius { nw: Radius::Control.pts(), ne: Radius::Control.pts(), sw: 0, se: 0 };
    let body = rect;
    let chrome = tab_chrome_rect(body, active);
    let canvas = ds.cs.neutral.canvas;

    if active {
        ui.painter().rect_filled(chrome, radius, canvas);
        // Subtle border framing the attached top/left/right edges of the active plate.
        let border = Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle);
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
        let wash = ds.cs.neutral.subtle.lerp_to_gamma(ds.cs.neutral.fill_hover, hover_t);
        ui.painter().rect_filled(chrome, radius, wash);
    }

    let ink = if active {
        ds.cs.neutral.text_primary
    } else {
        ds.cs.neutral.text_secondary.lerp_to_gamma(ds.cs.neutral.text_primary, hover_t * 0.75)
    };

    let cy = tab_content_center_y(body);
    let pad_x = tab_pad_x(body.width());
    let mut cx = body.left() + pad_x;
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
                    &tab_ds.cs,
                    !active,
                    None,
                );
                if tab.thread_badge != ThreadBadge::None {
                    let tab_ground = if active {
                        canvas
                    } else if hover_t > 0.0 {
                        ds.cs.neutral.subtle.lerp_to_gamma(ds.cs.neutral.fill_hover, hover_t)
                    } else {
                        ds.cs.neutral.subtle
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
            Destination::Search(st)
                if crate::shell::ws_compat::browse_mode_of(st) == BrowseMode::Folder =>
            {
                ds::kit::file_row::paint_vault_icon(
                    ui,
                    pos2(cx + icon_w * 0.5, cy),
                    16.0,
                    ds::kit::file_icons::FileIcon::Folder,
                    &tab_ds.cs,
                    !active,
                    None,
                );
            }
            other => {
                let icon = match other {
                    Destination::Search(st) => match crate::shell::ws_compat::browse_mode_of(st) {
                        BrowseMode::Folder => phosphor::FOLDER,
                        BrowseMode::Recents => phosphor::CLOCK,
                        BrowseMode::Shared => phosphor::USERS,
                        BrowseMode::Archive => phosphor::ARCHIVE,
                    },
                    _ => tab_icon(other, name),
                };
                let icon_variant = if tab.active {
                    lb_ui::tokens::IconVariant::Duotone
                } else {
                    lb_ui::tokens::IconVariant::Regular
                };
                let glyph_ink = if tab.active { tab_ds.cs.accent().ink } else { ink };
                crate::components::foundation::overlay_host::paint_icon_centered(
                    ui.painter(),
                    pos2(cx + icon_w * 0.5, cy),
                    icon,
                    15.0,
                    icon_variant,
                    glyph_ink,
                );
            }
        }
    }
    cx += icon_w + TAB_ICON_GAP;

    let label = tab_display_label(tab);
    let show_close = over || active;
    let text_max = tab_label_max_width(body, cx);
    let name_lh = TypeRole::Body.line_height();
    let name_slot = Rect::from_min_size(pos2(cx, cy - name_lh / 2.0), vec2(text_max, name_lh));
    if !active && !over && ds::kit::emoji_gray::contains_emoji(label) {
        ds::kit::emoji_gray::paint_inactive_file_name(
            ui,
            label,
            ink,
            ds.cs.neutral.text_muted,
            ds.cs.mode == workspace_rs::theme::palette_v2::Mode::Dark,
            name_slot,
        );
    } else {
        crate::components::paint_file_name(ui, label, ink, name_slot);
    }

    let mut close = false;
    let mut close_over = false;
    if show_close {
        let close_center = pos2(body.right() - pad_x - CLOSE_SLOT / 2.0, cy);
        let close_vis = Rect::from_center_size(close_center, vec2(20.0, 20.0));
        let close_hit = Rect::from_center_size(close_center, vec2(24.0, 24.0));
        let close_id = ui.scope_id().with("shell_tab_close").with(index);
        let close_resp = ui.interact(close_hit, close_id, Sense::click());
        close_over = ui.ctx().rect_contains_pointer(ui.layer_id(), close_hit);
        let close_h = ui.ctx().animate_bool(close_resp.id, close_over);
        if close_h > 0.0 || close_over {
            let fill = if close_resp.is_pointer_button_down_on() {
                ds.cs.neutral.fill_active
            } else {
                ds.cs.neutral.fill_hover
            };
            ui.painter()
                .rect_filled(close_vis, Radius::Sm.corner(), fill);
        }
        let x_color = ds.cs.neutral.text_muted.lerp_to_gamma(ds.cs.neutral.text_primary, close_h);
        crate::components::foundation::overlay_host::paint_icon_centered(
            ui.painter(),
            close_vis.center(),
            phosphor::X,
            12.5,
            lb_ui::tokens::IconVariant::Regular,
            x_color,
        );
        if close_resp.clicked() {
            close = true;
        }
    }

    if resp.hovered() && !close_over && !menu_open && !dragging {
        ds::show_tooltip(ui.ctx(), ds, &resp, &tab.tooltip, None);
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
                    Stroke::new(2.0, ds.cs.accent().solid),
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

    #[test]
    fn tabs_shrink_gracefully_before_overflowing_and_keep_active_in_view() {
        let pref = vec![180.0, 180.0, 180.0, 180.0, 180.0, 180.0, 180.0];
        let gap = 2.0;

        // 7 tabs at 180pt = 1274pt preferred; in 1000pt strip they shrink to fit without scrolling.
        let shrunk = layout_tab_widths(&pref, 1000.0, gap);
        assert!(strip_content_w(&shrunk, gap) <= 1000.0);
        assert!(shrunk.iter().all(|&w| w >= TAB_SHRINK_MIN_W));

        // In 760pt strip, 7 tabs cannot fit at TAB_SHRINK_MIN_W (128pt) -> true overflow.
        let overflowed = layout_tab_widths(&pref, 760.0, gap);
        let cw = strip_content_w(&overflowed, gap);
        assert!(cw > 760.0);
        assert!(overflowed.iter().all(|&w| (w - TAB_SHRINK_MIN_W).abs() < 0.5));

        // Activating the last tab scrolls it completely into view.
        let off = compute_active_tab_scroll_offset(&overflowed, gap, 6, 0.0, 400.0, cw);
        let last_left: f32 = overflowed[..6].iter().sum::<f32>() + gap * 6.0;
        let last_right = last_left + overflowed[6];
        assert!(last_left >= off && last_right <= off + 400.0 + 0.5);

        // Activating the first tab scrolls back to 0.
        let off0 = compute_active_tab_scroll_offset(&overflowed, gap, 0, off, 400.0, cw);
        assert!(off0 <= 0.5);
    }

    #[test]
    fn appending_tab_to_overflowing_strip_reveals_full_right_edge_on_frame_0() {
        let gap = 2.0;
        let scroll_w = 420.0;

        // Frame 0: 8 overflowing tabs, active at tail (index 7), scrolled to tail.
        let pref8 = vec![160.0; 8];
        let w8 = layout_tab_widths(&pref8, scroll_w, gap);
        let cw8 = strip_content_w(&w8, gap);
        assert!(cw8 > scroll_w);
        let off8 = compute_active_tab_scroll_offset(&w8, gap, 7, 0.0, scroll_w, cw8);
        let max_off8 = (cw8 - scroll_w).max(0.0);
        assert!((off8 - max_off8).abs() < 0.01);

        // Frame 1 (immediate frame after appending tab 8 at tail): scroll uses the
        // NEW strip width (`cw9`) directly, never clamped to `cw8`, so tab 8's full
        // right edge is 100% unobstructed and right fade is off (`off9 == max_off9`).
        let pref9 = vec![160.0; 9];
        let w9 = layout_tab_widths(&pref9, scroll_w, gap);
        let cw9 = strip_content_w(&w9, gap);
        let max_off9 = (cw9 - scroll_w).max(0.0);
        let off9 = compute_active_tab_scroll_offset(&w9, gap, 8, off8, scroll_w, cw9);
        assert!(
            (off9 - max_off9).abs() < 0.01,
            "appended tail tab should snap to new max_off={max_off9:.1}, got {off9:.1}"
        );
        let tail_left: f32 = w9[..8].iter().sum::<f32>() + gap * 8.0;
        let tail_right = tail_left + w9[8];
        assert!(tail_left >= off9, "tail tab left edge should be inside viewport");
        assert!(
            tail_right + STRIP_END_PAD <= off9 + scroll_w + 0.01,
            "tail tab right edge ({tail_right:.1}) must clear viewport end ({:.1})",
            off9 + scroll_w
        );

        // Middle tab scrolled from left must clear the right edge fade too.
        let off_mid = compute_active_tab_scroll_offset(&w9, gap, 5, 0.0, scroll_w, cw9);
        let mid_right: f32 = w9[..=5].iter().sum::<f32>() + gap * 5.0;
        assert!(
            mid_right + EDGE_FADE_W <= off_mid + scroll_w + 0.01,
            "middle active tab right edge ({mid_right:.1}) must clear right fade ({EDGE_FADE_W:.1})"
        );
    }

    #[test]
    fn tab_content_center_y_and_label_width_invariant_across_active_and_hover() {
        let body = Rect::from_min_size(pos2(100.0, 0.0), vec2(128.0, HEADER_H));
        let active_chrome = tab_chrome_rect(body, true);
        let inactive_chrome = tab_chrome_rect(body, false);
        assert!(
            active_chrome.height() > inactive_chrome.height(),
            "active plate intentionally breaks bottom hairline"
        );

        // Content vertical center depends only on `body`, never active chrome height.
        let cy_active = tab_content_center_y(body);
        let cy_inactive = tab_content_center_y(body);
        assert_eq!(cy_active, cy_inactive);
        assert_eq!(cy_active, inactive_chrome.center().y);

        // Label max width is constant regardless of hover or active state.
        let pad_x = tab_pad_x(body.width());
        let text_start_x = body.left() + pad_x + TAB_ICON_W + TAB_ICON_GAP;
        let w_rest = tab_label_max_width(body, text_start_x);
        let w_hover = tab_label_max_width(body, text_start_x);
        assert_eq!(w_rest, w_hover);
        let close_left = body.right() - pad_x - CLOSE_SLOT - 2.0;
        assert!(
            text_start_x + w_rest <= close_left + 0.01,
            "label must stay clear of the reserved close button slot at rest and hover"
        );
    }

    #[test]
    fn local_file_tab_display_label_preserves_extension_for_measurement_and_render() {
        let make_tab = |title: &str, dest: Destination| TabInfo {
            idx: 0,
            slot_id: SessionId::new(),
            title: title.to_string(),
            tooltip: title.to_string(),
            active: false,
            file_id: None,
            folder_id: None,
            pinned: false,
            in_files: false,
            note: false,
            thread_badge: ThreadBadge::None,
            is_root_browse: false,
            effective_color: None,
            explicit_color: None,
            inherited_from: None,
            place: Place::new(dest),
        };

        let local_tab = make_tab(
            "notes.md",
            Destination::LocalFile(std::path::PathBuf::from("/tmp/notes.md")),
        );
        assert_eq!(
            tab_display_label(&local_tab),
            "notes.md",
            "LocalFile tabs must keep their extension in the shared display/measurement label"
        );

        let vault_tab = make_tab("notes.md", Destination::File(Uuid::new_v4()));
        assert_eq!(
            tab_display_label(&vault_tab),
            "notes",
            "vault markdown tabs must strip .md in the shared display/measurement label"
        );
    }
}
