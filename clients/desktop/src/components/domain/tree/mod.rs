//! Files tree built on Lockbook's Design System (`design_lab::kit`):
//! Pinned list (`pins::show`), virtualized boundary-push sticky folder headers
//! (`kit::sticky::paint_sticky_viewport`), Two-Tone SVG folders & Per-Type file
//! icons (`kit::file_row::FileRow`), smooth hover indent guides
//! (`kit::chrome::paint_indent_guides`), uniform right-aligned hover actions,
//! `Paper`-motion popup menus, and `HoverGlow` drag & drop (`kit::dnd`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use egui::{Area, CursorIcon, DragAndDrop, Id, Order, PointerButton, Rect, Ui, pos2, vec2};
use lb::Uuid;
use lb::model::file::FileColor;
use workspace_rs::file_cache::{FileCache, FilesExt};
use workspace_rs::style::{FlatRow, flatten};
use workspace_rs::tab::{Destination, Place};

use crate::components::domain::pins;
use crate::components::ds::{
    self, DesktopDs,
    kit::chrome::{indent_guide_hover_alpha, paint_indent_guides},
    kit::controls::MenuEntry,
    kit::dnd::{
        DragPayload, DropAction, SPRING_FOLDER_DELAY_SECS, paint_drag_preview_card,
        paint_drop_container,
    },
    kit::file_icons::FileIcon,
    kit::file_row::{FileRow, FileRowState, split_display_name},
    kit::space::{Space, vgap},
    kit::sticky::{
        RowGeom, StickyFlatRow, StickyRowCtx, StickyViewportOpts, Stuck, paint_sticky_viewport_kb,
        sticky_layout, viewport_sticky_cap,
    },
    kit::text::{Ink, TextRole, paint_role},
};
use crate::components::{LIST_PAD, Theme, phosphor, remaining_height, ui_width};
use crate::shell::ShellApp;
use crate::shell::action::Action;
use crate::shell::ops::ids_are_saved_shares;

pub(crate) mod folder;
pub(crate) mod recents;
pub(crate) mod shared;

pub use folder::{
    expand_ancestors_of, folder_tree_default_height, folder_tree_scroll_key,
    is_forbidden_move_dest, show_delete_tree, show_folder_tree,
};
pub use recents::show_recents;
pub use shared::show_shared;

struct TreeFlatSnapshot {
    key: (u64, (usize, u128, u128), (usize, u128, u128)),
    root: Uuid,
    flat: Vec<FlatRow>,
    sticky_rows: Vec<StickyFlatRow>,
}

/// Per-epoch cache for the flattened sidebar Files tree so expanded large vaults
/// avoid walking thousands of nodes and reallocating `nav_order`/`sticky_rows` every frame.
#[derive(Default)]
pub struct TreeFlatCache {
    snap: Option<Arc<TreeFlatSnapshot>>,
}

fn uuid_set_fingerprint(ids: impl ExactSizeIterator<Item = Uuid>) -> (usize, u128, u128) {
    let len = ids.len();
    let mut xor = 0u128;
    let mut sum = 0u128;
    for id in ids {
        let v = id.as_u128().wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835);
        xor ^= v;
        sum = sum.wrapping_add(v);
    }
    (len, xor, sum)
}

/// Viewport edge band that drives auto-scroll while dragging.
const DROP_EDGE_BAND: f32 = 28.0;
/// Max edge-scroll speed (points / second) at full band penetration.
const DROP_EDGE_SPEED: f32 = 900.0;

// ── Reveal scroll animator (tab open / keyboard nav → into view) ─────────────
const SCROLL_SNAP_PX: f32 = 4.0;
const SCROLL_PPS: f32 = 1200.0;
const SCROLL_DUR_MIN: f32 = 0.08;
const SCROLL_DUR_MAX: f32 = 0.22;

#[derive(Clone, Copy, Debug)]
struct TreeScrollAnim {
    id: Uuid,
    from: f32,
    to: f32,
    t0: f64,
    duration: f32,
}

impl Default for TreeScrollAnim {
    fn default() -> Self {
        Self { id: Uuid::nil(), from: 0.0, to: 0.0, t0: 0.0, duration: 0.0 }
    }
}

fn tree_scroll_anim_id() -> Id {
    Id::unique("shell_tree_scroll_anim")
}

fn tree_scroll_last_y_id(scope: Id) -> Id {
    scope.with("shell_tree_scroll_last_y")
}

fn clear_tree_scroll_anim(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove_temp::<TreeScrollAnim>(tree_scroll_anim_id());
    });
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

fn scroll_duration(dist: f32) -> f32 {
    if dist < SCROLL_SNAP_PX {
        0.0
    } else {
        (dist / SCROLL_PPS).clamp(SCROLL_DUR_MIN, SCROLL_DUR_MAX)
    }
}

/// Cumulative height of ancestor folders pinned above row `i` (capped by `StickyFolders`).
fn sticky_band_above(
    flat: &[FlatRow], geom: &RowGeom, i: usize, max_slots: Option<usize>,
) -> f32 {
    let cap = max_slots.unwrap_or(usize::MAX);
    let mut h = 0.0_f32;
    let mut slots = 0usize;
    let mut want_depth = flat[i].depth;
    if want_depth == 0 || cap == 0 {
        return 0.0;
    }
    let mut j = i;
    while j > 0 && want_depth > 0 {
        j -= 1;
        if flat[j].depth < want_depth {
            if flat[j].is_folder && slots < cap {
                h += geom.height(j);
                slots += 1;
            }
            want_depth = flat[j].depth;
        }
    }
    h
}

/// Scroll offset that reveals row `i` in the free viewport beneath sticky pins.
fn offset_reveal_row(
    flat: &[FlatRow], geom: &RowGeom, i: usize, band_h: f32, max_off: f32, cur_off: f32,
    max_slots: Option<usize>,
) -> f32 {
    let sticky_h = sticky_band_above(flat, geom, i, max_slots);
    let row_h = geom.height(i);
    let row_top = geom.top(i);
    let row_bot = row_top + row_h;
    let pad = Space::S4.pts();
    let vis_top = cur_off + sticky_h + pad;
    let vis_bot = cur_off + band_h - pad;
    let free_h = (band_h - sticky_h - 2.0 * pad).max(0.0);
    if row_h >= free_h {
        return (row_top - sticky_h - pad).clamp(0.0, max_off);
    }
    if row_top >= vis_top && row_bot <= vis_bot {
        return cur_off.clamp(0.0, max_off);
    }
    if row_top < vis_top {
        return (row_top - sticky_h - pad).clamp(0.0, max_off);
    }
    (row_bot - band_h + pad).clamp(0.0, max_off)
}

#[derive(Clone, Debug)]
pub(crate) struct DragIds(pub Vec<Uuid>);

#[derive(Clone, Copy, Debug)]
struct DropHitRow {
    id: Uuid,
    is_folder: bool,
    parent_for_alongside: Uuid,
    hit_rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ResolvedDrop {
    MoveInto { parent: Uuid, name: String, on_home_row: bool },
    NoOp,
    Forbidden(&'static str),
}

fn resolve_tree_drop_target(
    files: &FileCache, drag_ids: &[Uuid], hover: Option<DropHitRow>, below_tree: bool, root: Uuid,
) -> Option<ResolvedDrop> {
    let dest_parent = if let Some(h) = hover {
        Some(drop_dest_parent(h))
    } else if below_tree {
        Some(root)
    } else {
        None
    }?;

    let on_home_row = hover.is_some_and(|h| h.id == root);
    let ok = move_into_ok(files, drag_ids, dest_parent);
    if !ok {
        return Some(ResolvedDrop::Forbidden("Can't move into itself"));
    }
    let all_already = drag_ids
        .iter()
        .all(|&id| files.get_by_id(id).is_some_and(|f| f.parent == dest_parent));
    if all_already {
        return Some(ResolvedDrop::NoOp);
    }
    let name = if dest_parent == root {
        "Home".to_string()
    } else {
        files
            .get_by_id(dest_parent)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "Folder".into())
    };
    Some(ResolvedDrop::MoveInto { parent: dest_parent, name, on_home_row })
}

fn drop_dwell_id() -> Id {
    Id::unique("shell_tree_drop_dwell")
}

fn drop_edge_scroll_id() -> Id {
    Id::unique("shell_tree_edge_scroll_y")
}

fn clear_drop_dwell(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove_temp::<(Uuid, f64)>(drop_dwell_id());
    });
}

fn tree_edge_scroll(ctx: &egui::Context, view_rect: Rect, offset: f32, content_total: f32) {
    let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let in_x = pointer.x >= view_rect.left() - 24.0 && pointer.x <= view_rect.right() + 24.0;
    if !in_x || view_rect.height() < DROP_EDGE_BAND * 2.0 {
        return;
    }
    let dt = ctx.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.05);
    let max_off = (content_total - view_rect.height()).max(0.0);
    if max_off <= 0.5 {
        return;
    }
    let mut off = offset;
    let mut moved = false;
    if pointer.y < view_rect.top() + DROP_EDGE_BAND {
        let depth = ((view_rect.top() + DROP_EDGE_BAND - pointer.y) / DROP_EDGE_BAND).clamp(0.0, 1.0);
        off = (off - DROP_EDGE_SPEED * depth * dt).max(0.0);
        moved = true;
    } else if pointer.y > view_rect.bottom() - DROP_EDGE_BAND {
        let depth =
            ((pointer.y - (view_rect.bottom() - DROP_EDGE_BAND)) / DROP_EDGE_BAND).clamp(0.0, 1.0);
        off = (off + DROP_EDGE_SPEED * depth * dt).min(max_off);
        moved = true;
    }
    if moved && (off - offset).abs() > 0.25 {
        ctx.data_mut(|d| d.insert_temp(drop_edge_scroll_id(), off));
        ctx.request_repaint();
    }
}

fn try_drop_expand(ctx: &egui::Context, candidate: Option<Uuid>, already_expanded: bool) -> Option<Uuid> {
    let folder_id = candidate?;
    if already_expanded {
        clear_drop_dwell(ctx);
        return None;
    }
    let now = ctx.input(|i| i.time);
    let dwell = f64::from(SPRING_FOLDER_DELAY_SECS);
    let (fire, started) = ctx.data_mut(|d| {
        let st = d.get_temp_mut_or_insert_with(drop_dwell_id(), || (folder_id, now));
        if st.0 != folder_id {
            *st = (folder_id, now);
            (false, now)
        } else {
            (now - st.1 >= dwell, st.1)
        }
    });
    if fire {
        clear_drop_dwell(ctx);
        ctx.request_repaint();
        Some(folder_id)
    } else {
        let remaining = (dwell - (now - started)).max(0.0);
        ctx.request_repaint_after(Duration::from_secs_f64(remaining.max(1.0 / 120.0)));
        None
    }
}

fn is_under_or_eq(files: &FileCache, id: Uuid, ancestor: Uuid) -> bool {
    if id == ancestor {
        return true;
    }
    let mut cur = id;
    for _ in 0..256 {
        let Some(f) = files.get_by_id(cur) else {
            return false;
        };
        if f.parent == ancestor {
            return true;
        }
        if f.parent == cur {
            return false;
        }
        cur = f.parent;
    }
    false
}

fn move_into_ok(files: &FileCache, ids: &[Uuid], parent: Uuid) -> bool {
    for &id in ids {
        if id == parent || is_under_or_eq(files, parent, id) {
            return false;
        }
    }
    true
}

fn drop_dest_parent(row: DropHitRow) -> Uuid {
    if row.is_folder { row.id } else { row.parent_for_alongside }
}

fn folder_flat_span(flat: &[FlatRow], folder_id: Uuid) -> Option<(usize, usize)> {
    let start = flat.iter().position(|r| r.id == folder_id)?;
    let d = flat[start].depth;
    let mut end = start;
    for (j, row) in flat.iter().enumerate().skip(start + 1) {
        if row.depth <= d {
            break;
        }
        end = j;
    }
    Some((start, end))
}

fn row_abs_top(
    i: usize, geom: &RowGeom, sticky: &[Stuck], content_top: f32, view_top: f32,
) -> f32 {
    if let Some(s) = sticky.iter().find(|s| s.index == i) {
        view_top + s.vy
    } else {
        content_top + geom.top(i)
    }
}

fn row_abs_bottom(
    i: usize, geom: &RowGeom, sticky: &[Stuck], content_top: f32, view_top: f32,
) -> f32 {
    if let Some(s) = sticky.iter().find(|s| s.index == i) {
        view_top + s.vy + s.h
    } else {
        content_top + geom.bottom(i)
    }
}

fn drop_group_outline(
    flat: &[FlatRow], geom: &RowGeom, sticky: &[Stuck], parent: Uuid, content_top: f32,
    view_screen: Rect, content_pad: f32,
) -> Option<Rect> {
    let (start, end) = folder_flat_span(flat, parent)?;
    let view_top = view_screen.top();
    let top = row_abs_top(start, geom, sticky, content_top, view_top);
    let bot = row_abs_bottom(end, geom, sticky, content_top, view_top);
    let left = view_screen.left() + content_pad;
    let right = view_screen.right() - content_pad;
    if right <= left + 1.0 {
        return None;
    }
    Some(Rect::from_min_max(pos2(left, top), pos2(right, bot.max(top + 1.0))))
}

fn pointer_below_tree(
    pointer: egui::Pos2, clip: Rect, flat: &[FlatRow], geom: &RowGeom, sticky: &[Stuck],
    content_top: f32, view_screen: Rect,
) -> bool {
    if !clip.contains(pointer) {
        return false;
    }
    if flat.is_empty() {
        return true;
    }
    let last = flat.len() - 1;
    let last_bot = row_abs_bottom(last, geom, sticky, content_top, view_screen.top());
    pointer.y >= last_bot
}

fn root_drop_outline(view_screen: Rect, content_pad: f32) -> Option<Rect> {
    let left = view_screen.left() + content_pad;
    let right = view_screen.right() - content_pad;
    if right <= left + 1.0 || view_screen.height() < 4.0 {
        return None;
    }
    Some(Rect::from_min_max(pos2(left, view_screen.top()), pos2(right, view_screen.bottom())))
}

/// Complete the active drag frame: render `kit::dnd` floating preview pill +
/// grounded drop container outline, handle spring-load folder expand, and commit
/// `Action::MoveInto` on release.
#[allow(clippy::too_many_arguments)]
fn finish_tree_drop(
    ui: &Ui, ds: &DesktopDs, queue: &mut Vec<Action>, files: &FileCache,
    local_colors: &BTreeMap<Uuid, FileColor>, flat: &[FlatRow], sticky_rows: &[StickyFlatRow],
    geom: &RowGeom, hits: &[DropHitRow], home_row_rect: Option<Rect>, offset: f32,
    view_screen: Rect, content_pad: f32, content_total: f32,
    expanded: &std::collections::HashSet<Uuid>, root: Uuid,
) -> Option<Uuid> {
    let ctx = ui.ctx();
    let Some(payload) = DragAndDrop::payload::<DragIds>(ctx) else {
        clear_drop_dwell(ctx);
        return None;
    };
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        DragAndDrop::clear_payload(ctx);
        clear_drop_dwell(ctx);
        return None;
    }
    ctx.set_cursor_icon(CursorIcon::Grabbing);

    let released = ctx.input(|i| i.pointer.any_released());
    let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) else {
        if released {
            DragAndDrop::clear_payload(ctx);
            clear_drop_dwell(ctx);
        }
        return None;
    };

    let content_top = view_screen.top() - offset;
    let clip = view_screen.intersect(ui.clip_rect());
    let sticky = sticky_layout(sticky_rows, geom, offset, view_screen.height(), ds.file.sticky_folders);

    // Sticky rows push last in paint order -> reverse search prefers topmost visible hit.
    let hover = hits.iter().rev().find(|r| r.hit_rect.contains(pointer)).copied();
    if !hover.is_some_and(|h| h.id == root) {
        tree_edge_scroll(ctx, view_screen, offset, content_total);
    }

    let expand_candidate = hover.and_then(|h| {
        if !h.is_folder || h.id == root {
            return None;
        }
        let parent = drop_dest_parent(h);
        move_into_ok(files, &payload.0, parent).then_some(h.id)
    });
    let already = expand_candidate.is_some_and(|id| expanded.contains(&id));
    let expand = try_drop_expand(ctx, expand_candidate, already);

    let below_tree = pointer_below_tree(pointer, clip, flat, geom, &sticky, content_top, view_screen);
    let resolved = resolve_tree_drop_target(files, &payload.0, hover, below_tree, root);

    let mut drop_action: Option<DropAction> = None;
    let mut commit_parent: Option<Uuid> = None;

    match resolved {
        Some(ResolvedDrop::MoveInto { parent, name, on_home_row }) => {
            drop_action = Some(DropAction::MoveInto(name));
            commit_parent = Some(parent);

            let radius = ds.el().corner.control_radius(ds.file.density.single_height());
            if on_home_row {
                if let Some(home_r) = home_row_rect {
                    let p = ui.painter().with_clip_rect(ui.clip_rect());
                    paint_drop_container(
                        &p,
                        home_r,
                        radius,
                        &ds.cs,
                        ds.el(),
                        ds.dnd,
                        true,
                        true,
                        true,
                    );
                }
            } else {
                let group = if parent == root {
                    root_drop_outline(view_screen, content_pad)
                } else {
                    drop_group_outline(
                        flat,
                        geom,
                        &sticky,
                        parent,
                        content_top,
                        view_screen,
                        content_pad,
                    )
                };
                if let Some(group) = group {
                    let p = ui.painter().with_clip_rect(clip);
                    paint_drop_container(&p, group, radius, &ds.cs, ds.el(), ds.dnd, true, true, true);
                }
            }
        }
        Some(ResolvedDrop::Forbidden(msg)) => {
            drop_action = Some(DropAction::Forbidden(msg));
        }
        Some(ResolvedDrop::NoOp) | None => {}
    }

    // Floating `CompactPill` + `HoverGlow` preview following the pointer.
    if let Some(&first_id) = payload.0.first() {
        let drag_ds = ds.with_file_color(ds::effective_file_color(files, local_colors, first_id));
        let (primary_name, primary_icon) = files
            .get_by_id(first_id)
            .map(|f| {
                let (stem, ext) = split_display_name(&f.name, f.is_folder(), ds.file.extension);
                let disp = match ext {
                    Some(e) => format!("{stem}{e}"),
                    None => stem.to_string(),
                };
                (disp, ds::file_icon_for(&f.name, f.is_folder(), false))
            })
            .unwrap_or_else(|| ("Item".into(), ds::file_icon_for("Item.md", false, false)));
        let drag_payload = DragPayload::Files {
            ids: (0..payload.0.len() as u32).collect(),
            primary_name,
            primary_icon,
        };
        Area::new(Id::unique("shell_dnd_preview"))
            .order(Order::Tooltip)
            .interactable(false)
            .fixed_pos(pointer + vec2(14.0, 12.0))
            .show(ctx, |ui| {
                paint_drag_preview_card(
                    ui,
                    &drag_ds.cs,
                    ds.el(),
                    ds.dnd,
                    &drag_payload,
                    drop_action.as_ref(),
                    1.0,
                    1.0,
                );
            });
    }

    if released {
        if let Some(parent) = commit_parent {
            queue.push(Action::MoveInto { ids: payload.0.clone(), parent });
        }
        DragAndDrop::clear_payload(ctx);
        clear_drop_dwell(ctx);
    }
    expand
}

pub fn show_tree(app: &mut ShellApp, ui: &mut Ui, t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>) {
    let mut root_id_opt: Option<Uuid> = None;
    let mut pins_focused_sidebar = false;
    let mut home_selected = false;
    let accent_sel = app.sidebar_focused && app.workspace_view.is_none();
    if let Some(ready) = app.session.ready() {
        let mut pins = ready.pinned.clone();
        for &fid in &app.settings.pinned_folders {
            if !pins.contains(&fid) {
                pins.push(fid);
            }
        }
        let files = ready.workspace.files.read().unwrap();
        let root_id = files.root().id;
        root_id_opt = Some(root_id);
        home_selected = ready.selected.contains(&root_id) || ready.cursor == Some(root_id);
        let active_pins: Vec<Uuid> = pins
            .into_iter()
            .filter(|id| !app.is_effectively_archived(&*files, *id))
            .collect();
        pins_focused_sidebar = pins::show(
            ui,
            ds,
            &*files,
            &app.settings.local_file_colors,
            &app.presence,
            &active_pins,
            &ready.selected,
            ready.cursor,
            accent_sel,
            &ready.workspace.account.username,
            |id| ready.workspace.thread_badge(id),
            queue,
        );
    }
    if pins_focused_sidebar {
        app.focus_sidebar(ui.ctx());
    }

    let pad = LIST_PAD.pts();
    ds::paint_section_kicker(ui, ds, pad, "Files");

    let dragging = DragAndDrop::has_payload_of_type::<DragIds>(ui.ctx());
    let mut drop_hits: Vec<DropHitRow> = Vec::new();
    let mut home_row_rect: Option<Rect> = None;

    // First-class `'Home'` root row built on `FileRow` — obeys DS focus/selection
    // tokens, supports hover actions & context menu, and acts as a real drag target
    // moving dragged items into `root_id`.
    if let Some(root_id) = root_id_opt {
        let row_h = ds.file.density.single_height();
        let full_w = ui_width(ui);
        let (outer, _) = ui.allocate_exact_size(vec2(full_w, row_h), egui::Sense::hover());
        let r = Rect::from_min_size(
            pos2(outer.left() + pad, outer.top()),
            vec2((full_w - 2.0 * pad).max(1.0), row_h),
        );
        let home_menu_id = Id::unique("shell_tree_root_menu");
        let home_plus_menu_id = Id::unique("shell_tree_root_plus_menu");
        let home_dots_open = ds::is_popup_open(ui.ctx(), home_menu_id);
        let home_plus_open = ds::is_popup_open(ui.ctx(), home_plus_menu_id);
        let home_menu_open = home_dots_open || home_plus_open;
        let any_menu = ds::is_any_popup_open(ui.ctx());
        let home_state = if home_selected {
            if accent_sel { FileRowState::SelectedFocused } else { FileRowState::SelectedUnfocused }
        } else if home_menu_open {
            FileRowState::ContextTarget
        } else {
            FileRowState::Rest
        };

        let mut fr = FileRow::new(&ds.cs, ds.btn, ds.file, FileIcon::Lockbook, "Home")
            .ground(ds.sidebar_ground())
            .overlays(ds.overlays)
            .state(home_state)
            .suppress_hover(dragging || (any_menu && !home_menu_open))
            .id(ui.make_persistent_id("shell_tree_root_row"));
        if !dragging {
            fr = fr.hover_actions(&[phosphor::PLUS, phosphor::DOTS_THREE]);
            if home_plus_open {
                fr = fr.active_hover_action(Some(0));
            } else if home_dots_open {
                fr = fr.active_hover_action(Some(1));
            }
        }
        let out = fr.paint_at(ui, r, r.intersect(ui.clip_rect()));

        home_row_rect = Some(r);
        ui.ctx()
            .data_mut(|d| d.insert_temp(Id::unique("shell_tree_root_row_rect"), r));
        if dragging {
            drop_hits.push(DropHitRow {
                id: root_id,
                is_folder: true,
                parent_for_alongside: root_id,
                hit_rect: r.intersect(ui.clip_rect()),
            });
        }

        if let Some(act_idx) = out.hover_action_clicked {
            app.focus_sidebar(ui.ctx());
            match act_idx {
                0 => {
                    let trigger = out.hover_action_rect.unwrap_or(r);
                    let anchor = pos2(trigger.left(), trigger.bottom() + 4.0);
                    ds::toggle_popup(ui.ctx(), home_plus_menu_id, anchor, trigger);
                }
                1 => {
                    if !home_selected {
                        queue.push(Action::SelectFile(root_id));
                    }
                    let trigger = out.hover_action_rect.unwrap_or(r);
                    let anchor = pos2(trigger.left(), trigger.bottom() + 4.0);
                    ds::toggle_popup(ui.ctx(), home_menu_id, anchor, trigger);
                }
                _ => {}
            }
        } else if out.resp.clicked() && !out.resp.double_clicked() {
            app.focus_sidebar(ui.ctx());
            queue.push(Action::SelectFile(root_id));
            queue.push(Action::OpenFolder(root_id));
        } else if out.resp.double_clicked() {
            app.blur_sidebar(ui.ctx());
            queue.push(Action::OpenFolder(root_id));
        }
        if out.resp.middle_clicked() {
            app.focus_sidebar(ui.ctx());
            queue.push(Action::OpenFolderNewTab(root_id));
        }
        if out.resp.secondary_clicked() {
            app.focus_sidebar(ui.ctx());
            if !home_selected {
                queue.push(Action::SelectFile(root_id));
            }
            let anchor = out
                .resp
                .interact_pointer_pos()
                .unwrap_or_else(|| r.center());
            ds::open_popup(ui.ctx(), home_menu_id, anchor);
        }
        show_folder_create_popup(ui.ctx(), ds, home_plus_menu_id, root_id, queue);
        if ds::is_popup_open(ui.ctx(), home_menu_id) {
            let entries = [
                MenuEntry::item(
                    "open_home",
                    Some(phosphor::FOLDER_OPEN),
                    true,
                    "Open Home",
                    None,
                ),
                MenuEntry::item(
                    "open_home_tab",
                    Some(phosphor::APP_WINDOW),
                    false,
                    "Open in New Tab",
                    None,
                ),
                MenuEntry::Separator,
                MenuEntry::item("new_note", Some(phosphor::NOTE_PENCIL), true, "New Note", None),
                MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread", None),
                MenuEntry::item(
                    "new_folder",
                    Some(phosphor::FOLDER_PLUS),
                    false,
                    "New Folder",
                    None,
                ),
                MenuEntry::item(
                    "new_drawing",
                    Some(phosphor::PAINT_BRUSH),
                    false,
                    "New Drawing",
                    None,
                ),
                MenuEntry::Separator,
                MenuEntry::item(
                    "expand_all",
                    Some(phosphor::CARET_DOWN),
                    false,
                    "Expand All",
                    None,
                ),
                MenuEntry::item(
                    "collapse_all",
                    Some(phosphor::CARET_LEFT),
                    false,
                    "Collapse All",
                    None,
                ),
            ];
            if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, home_menu_id, 184.0, &entries) {
                match cmd {
                    "open_home" => queue.push(Action::OpenFolder(root_id)),
                    "open_home_tab" => queue.push(Action::OpenFolderNewTab(root_id)),
                    "new_note" => queue.push(Action::CreateAt {
                        folder: Some(root_id),
                        alongside: None,
                        kind: crate::shell::action::CreateKind::Note,
                    }),
                    "new_thread" => queue.push(Action::CreateAt {
                        folder: Some(root_id),
                        alongside: None,
                        kind: crate::shell::action::CreateKind::Thread,
                    }),
                    "new_folder" => queue.push(Action::CreateAt {
                        folder: Some(root_id),
                        alongside: None,
                        kind: crate::shell::action::CreateKind::Folder,
                    }),
                    "new_drawing" => queue.push(Action::CreateAt {
                        folder: Some(root_id),
                        alongside: None,
                        kind: crate::shell::action::CreateKind::Drawing,
                    }),
                    "expand_all" => queue.push(Action::ExpandSubtree(root_id)),
                    "collapse_all" => queue.push(Action::CollapseSubtree(root_id)),
                    _ => {}
                }
            }
        }
        if ds.file.row_gap.pts() > 0.0 {
            ui.add_space(ds.file.row_gap.pts());
        }
    }

    let snap = {
        let Some(ready) = app.session.ready_mut() else {
            return;
        };
        let root_id_known = root_id_opt;
        if let Some(rid) = root_id_known {
            ready.expanded.insert(rid);
        }
        let exp_fp = uuid_set_fingerprint(ready.expanded.iter().copied());
        let arch_fp = uuid_set_fingerprint(app.settings.local_archived.iter().copied());
        let key = (ready.files_epoch, exp_fp, arch_fp);

        if let Some(hit) = app.tree_flat_cache.snap.as_ref().filter(|s| s.key == key) {
            Arc::clone(hit)
        } else {
            let files = ready.workspace.files.read().unwrap();
            let root = files.root().id;
            ready.expanded.insert(root);
            let mut flat = Vec::new();
            flatten(&*files, &ready.expanded, root, 0, &mut flat, true);
            // Hide archived items (and any descendants of an archived folder) from the main tree.
            let mut filtered = Vec::with_capacity(flat.len());
            let mut skip_depth: Option<usize> = None;
            for row in flat {
                if let Some(d) = skip_depth {
                    if row.depth > d {
                        continue;
                    }
                    skip_depth = None;
                }
                let archived = app.settings.local_archived.contains(&row.id)
                    || files.get_by_id(row.id).is_some_and(|f| f.is_archived);
                if archived {
                    skip_depth = Some(row.depth);
                    continue;
                }
                filtered.push(row);
            }
            let flat = filtered;
            ready.nav_order = flat.iter().map(|r| r.id).collect();
            let sticky_rows: Vec<StickyFlatRow> = flat
                .iter()
                .enumerate()
                .map(|(i, r)| StickyFlatRow { id: i as u32, depth: r.depth, is_folder: r.is_folder })
                .collect();
            let key = (
                ready.files_epoch,
                uuid_set_fingerprint(ready.expanded.iter().copied()),
                arch_fp,
            );
            let built = Arc::new(TreeFlatSnapshot { key, root, flat, sticky_rows });
            app.tree_flat_cache.snap = Some(Arc::clone(&built));
            built
        }
    };
    let root = snap.root;
    let flat = &snap.flat;
    let sticky_rows = &snap.sticky_rows;

    if flat.is_empty() {
        empty_state(ui, ds, "No files yet");
        return;
    }

    if let Some(ready) = app.session.ready() {
        let files = ready.workspace.files.read().unwrap();
        app.sync_dots
            .refresh(ui.ctx(), &ready.status, &ready.expanded, &*files);
    }

    let row_h = ds.file.density.single_height();
    let row_gap = ds.file.row_gap.pts();
    let geom = RowGeom::uniform_with_gap(flat.len(), row_h, row_gap);

    let band_w = ui_width(ui);
    let band_h = remaining_height(ui).max(row_h);
    if band_w < 1.0 || band_h < 1.0 {
        return;
    }

    // Match ScrollView tail room when computing programmatic scroll bounds.
    let tail_h = ds.scroll.tail.pts(band_h, row_h);
    let content_total = geom.total + tail_h;
    let max_off = (content_total - band_h).max(0.0);
    let now = ui.input(|i| i.time);
    let last_y_id = tree_scroll_last_y_id(ui.scope_id());
    let cur_y = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(last_y_id))
        .unwrap_or(0.0);
    let user_scroll = ui.input(|i| i.smooth_scroll_delta.y != 0.0);

    let mut scroll_to_offset: Option<f32> = None;

    // 1) DnD edge scroll wins, cancelling any reveal animation.
    if let Some(y) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<f32>(drop_edge_scroll_id()))
    {
        clear_tree_scroll_anim(ui.ctx());
        if let Some(r) = app.session.ready_mut() {
            r.tree_scroll = None;
        }
        scroll_to_offset = Some(y);
    } else if user_scroll {
        clear_tree_scroll_anim(ui.ctx());
        if let Some(r) = app.session.ready_mut() {
            r.tree_scroll = None;
        }
    } else {
        let max_slots = Some(viewport_sticky_cap(ds.file.sticky_folders, band_h, row_h + row_gap));
        let intent = app.session.ready().and_then(|r| r.tree_scroll);
        if let Some(id) = intent {
            if let Some(i) = flat.iter().position(|r| r.id == id) {
                let from = cur_y;
                let to = offset_reveal_row(&flat, &geom, i, band_h, max_off, from, max_slots);
                let dist = (to - from).abs();
                if dist >= SCROLL_SNAP_PX {
                    let duration = scroll_duration(dist);
                    let prev = ui
                        .ctx()
                        .data(|d| d.get_temp::<TreeScrollAnim>(tree_scroll_anim_id()));
                    let retarget = prev.is_none_or(|a| a.id != id || (a.to - to).abs() > 1.0);
                    if retarget {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(
                                tree_scroll_anim_id(),
                                TreeScrollAnim { id, from, to, t0: now, duration },
                            );
                        });
                    }
                }
                if let Some(r) = app.session.ready_mut() {
                    r.tree_scroll = None;
                }
            }
        }

        let anim = ui
            .ctx()
            .data(|d| d.get_temp::<TreeScrollAnim>(tree_scroll_anim_id()));
        if let Some(mut anim) = anim {
            if let Some(i) = flat.iter().position(|r| r.id == anim.id) {
                anim.to = offset_reveal_row(&flat, &geom, i, band_h, max_off, anim.from, max_slots);
                let y = if anim.duration <= 0.0 {
                    anim.to
                } else {
                    let frac = ((now - anim.t0) / f64::from(anim.duration)) as f32;
                    if frac >= 1.0 {
                        anim.to
                    } else {
                        anim.from + (anim.to - anim.from) * ease_in_out_cubic(frac)
                    }
                };
                let done = anim.duration <= 0.0
                    || (now - anim.t0) >= f64::from(anim.duration)
                    || (y - anim.to).abs() < 0.5;
                if done {
                    clear_tree_scroll_anim(ui.ctx());
                    scroll_to_offset = Some(anim.to);
                } else {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(tree_scroll_anim_id(), anim));
                    ui.ctx().request_repaint();
                    scroll_to_offset = Some(y);
                }
            } else {
                clear_tree_scroll_anim(ui.ctx());
            }
        }
    }

    let tree_band_rect = Rect::from_min_size(ui.cursor().min, vec2(band_w, band_h));
    let tree_hovered = ui
        .ctx()
        .rect_contains_pointer(ui.layer_id(), tree_band_rect.intersect(ui.clip_rect()));
    let guide_alpha = indent_guide_hover_alpha(
        ui.ctx(),
        ui.make_persistent_id("shell_tree_indent_guides"),
        ds.el(),
        ds.file,
        tree_hovered,
    );

    let vout = paint_sticky_viewport_kb(
        ui,
        &ds.cs,
        ds.btn,
        ds.file,
        "shell_tree_scroll",
        band_w,
        &sticky_rows,
        &geom,
        StickyViewportOpts {
            height: band_h,
            bottom_pad: 0.0,
            tail_room: true,
            content_h_pad: pad,
            plate_top_radius: 0,
            ground: ds.sidebar_ground(),
            ground_fill: ds.sidebar_fill(),
            scroll_to_offset,
        },
        app.sidebar_focused,
        |ui, rctx| {
            let row = flat[rctx.index];
            paint_row(
                app,
                ui,
                t,
                ds,
                queue,
                row,
                rctx,
                guide_alpha,
                row_gap,
                dragging,
                &mut drop_hits,
            );
        },
    );

    ui.ctx().data_mut(|d| d.insert_temp(last_y_id, vout.offset));

    let expand_id = if dragging {
        if let Some(ready) = app.session.ready() {
            let expanded = ready.expanded.clone();
            let files = ready.workspace.files.read().unwrap();
            finish_tree_drop(
                ui,
                ds,
                queue,
                &files,
                &app.settings.local_file_colors,
                flat,
                sticky_rows,
                &geom,
                &drop_hits,
                home_row_rect,
                vout.offset,
                vout.viewport_rect,
                pad,
                content_total,
                &expanded,
                root,
            )
        } else {
            clear_drop_dwell(ui.ctx());
            None
        }
    } else {
        clear_drop_dwell(ui.ctx());
        None
    };
    if let Some(id) = expand_id {
        if let Some(r) = app.session.ready_mut() {
            r.expanded.insert(id);
        }
    }

    if vout.bg_resp.clicked() {
        app.focus_sidebar(ui.ctx());
        queue.push(Action::SetSelection(vec![]));
    }
    let bg_menu_id = Id::unique("shell_tree_bg_menu");
    if vout.bg_resp.secondary_clicked() {
        app.focus_sidebar(ui.ctx());
        let anchor = vout
            .bg_resp
            .interact_pointer_pos()
            .unwrap_or_else(|| vout.viewport_rect.center());
        ds::open_popup(ui.ctx(), bg_menu_id, anchor);
    }
    if ds::is_popup_open(ui.ctx(), bg_menu_id) {
        let mut bg_entries = vec![
            MenuEntry::item("new_note", Some(phosphor::NOTE_PENCIL), true, "New Note", None),
            MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread", None),
            MenuEntry::item("new_folder", Some(phosphor::FOLDER_PLUS), false, "New Folder", None),
            MenuEntry::item("new_drawing", Some(phosphor::PAINT_BRUSH), false, "New Drawing", None),
        ];
        if flat.iter().any(|r| r.is_folder) {
            bg_entries.push(MenuEntry::Separator);
            bg_entries.push(MenuEntry::item(
                "expand_all",
                Some(phosphor::CARET_DOWN),
                false,
                "Expand All",
                None,
            ));
            bg_entries.push(MenuEntry::item(
                "collapse_all",
                Some(phosphor::CARET_LEFT),
                false,
                "Collapse All",
                None,
            ));
        }
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, bg_menu_id, 176.0, &bg_entries) {
            match cmd {
                "new_note" => queue.push(Action::CreateAt {
                    folder: Some(root),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Note,
                }),
                "new_thread" => queue.push(Action::CreateAt {
                    folder: Some(root),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Thread,
                }),
                "new_folder" => queue.push(Action::CreateAt {
                    folder: Some(root),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Folder,
                }),
                "new_drawing" => queue.push(Action::CreateAt {
                    folder: Some(root),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Drawing,
                }),
                "expand_all" => queue.push(Action::ExpandSubtree(root)),
                "collapse_all" => queue.push(Action::CollapseSubtree(root)),
                _ => {}
            }
        }
    }
}

fn show_folder_create_popup(
    ctx: &egui::Context, ds: &DesktopDs, popup_id: Id, folder_id: Uuid, queue: &mut Vec<Action>,
) {
    if !ds::is_popup_open(ctx, popup_id) {
        return;
    }
    let entries = [
        MenuEntry::item("new_note", Some(phosphor::NOTE_PENCIL), true, "New Note", None),
        MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread", None),
        MenuEntry::item("new_folder", Some(phosphor::FOLDER_PLUS), false, "New Folder", None),
        MenuEntry::item("new_drawing", Some(phosphor::PAINT_BRUSH), false, "New Drawing", None),
    ];
    if let Some(cmd) = ds::show_popup_menu(ctx, ds, popup_id, 172.0, &entries) {
        let kind = match cmd {
            "new_note" => Some(crate::shell::action::CreateKind::Note),
            "new_thread" => Some(crate::shell::action::CreateKind::Thread),
            "new_folder" => Some(crate::shell::action::CreateKind::Folder),
            "new_drawing" => Some(crate::shell::action::CreateKind::Drawing),
            _ => None,
        };
        if let Some(kind) = kind {
            queue.push(Action::CreateAt { folder: Some(folder_id), alongside: None, kind });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_row(
    app: &mut ShellApp, ui: &mut Ui, t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
    row: FlatRow, rctx: StickyRowCtx, guide_alpha: f32, row_gap: f32, dragging: bool,
    drop_hits: &mut Vec<DropHitRow>,
) {
    let Some(ready) = app.session.ready() else {
        return;
    };
    let kids_empty = row.kids_empty;
    let selected = ready.selected.contains(&row.id) || ready.cursor == Some(row.id);
    let expanded = ready.expanded.contains(&row.id);
    let pinned = crate::shell::ops::is_pinned_item(app, row.id);
    let multi = ready.selection_vec();
    let (
        name,
        create_parent,
        is_shared,
        targets_are_saved_shares,
        effective_color,
        menu_explicit_color,
        menu_can_clear,
        menu_inherited_from,
        row_presence,
    ) = {
        let files = ready.workspace.files.read().unwrap();
        let Some(f) = files.get_by_id(row.id) else {
            return;
        };
        let local_colors = &app.settings.local_file_colors;
        let parent = if row.is_folder { row.id } else { f.parent };
        let shared = !f.shares.is_empty();
        let targets =
            if multi.len() > 1 && multi.contains(&row.id) { &multi[..] } else { &[row.id][..] };
        let links = ids_are_saved_shares(&*files, targets, &ready.workspace.account.username);
        let eff = ds::effective_file_color(&*files, local_colors, row.id);
        let (explicit, can_clear, inherited_from) = if targets.len() == 1 {
            let own = ds::own_file_color(f, local_colors);
            let inh = ds::inherited_color_source_name(&*files, local_colors, row.id);
            (own, own.is_some(), inh)
        } else {
            let owns: Vec<Option<FileColor>> = targets
                .iter()
                .map(|id| files.get_by_id(*id).and_then(|tf| ds::own_file_color(tf, local_colors)))
                .collect();
            let first = owns.first().copied().flatten();
            let uniform = first.filter(|c| owns.iter().all(|o| *o == Some(*c)));
            let any_set = owns.iter().any(Option::is_some);
            (uniform, any_set, None)
        };
        // Collapsed folders roll up descendants; expanded folders only show peers directly on
        // the folder itself so each collaborator appears once on their active child row.
        let live = if row.is_folder && !expanded {
            app.presence.peers_under_folder(&*files, row.id)
        } else {
            app.presence.peers_on_file(&*files, row.id)
        };
        let row_presence: Vec<(String, bool)> = live
            .into_iter()
            .map(|p| {
                (
                    p.username.clone(),
                    p.activity == lb::model::api::PresenceActivity::Editing,
                )
            })
            .collect();
        (
            f.name.clone(),
            parent,
            shared,
            links,
            eff,
            explicit,
            can_clear,
            inherited_from,
            row_presence,
        )
    };
    let sync_dot = app.sync_dots.color_for(row.id, t);
    let thread_badge = ready.workspace.thread_badge(row.id);

    let row_id = ui.make_persistent_id(("shell_tree_row", row.id, rctx.elevated));
    let menu_id = Id::unique(("shell_tree_menu", row.id));
    let plus_menu_id = Id::unique(("shell_tree_plus_menu", row.id));
    let dots_open = ds::is_popup_open(ui.ctx(), menu_id);
    let plus_open = row.is_folder && ds::is_popup_open(ui.ctx(), plus_menu_id);
    let menu_open = dots_open || plus_open;
    let any_menu = ds::is_any_popup_open(ui.ctx());
    let is_dragged = dragging
        && DragAndDrop::payload::<DragIds>(ui.ctx()).is_some_and(|p| p.0.contains(&row.id));

    let accent_sel = app.sidebar_focused && app.workspace_view.is_none();
    let row_state = if selected {
        if accent_sel { FileRowState::SelectedFocused } else { FileRowState::SelectedUnfocused }
    } else if menu_open {
        FileRowState::ContextTarget
    } else {
        FileRowState::Rest
    };

    let indent_px = row.depth as f32 * ds.file.tree_indent.pts();
    let icon = ds::file_icon_for(&name, row.is_folder, expanded);
    let multi_sel = multi.len() > 1;
    let row_ds = ds.with_file_color(effective_color);

    let avatars: Vec<ds::kit::file_row::PresenceAvatar<'_>> = row_presence
        .iter()
        .map(|(u, editing)| ds::kit::file_row::PresenceAvatar { username: u.as_str(), editing: *editing })
        .collect();
    let mut fr = FileRow::new(&row_ds.cs, ds.btn, ds.file, icon, &name)
        .ground(ds.sidebar_ground())
        .indent(indent_px)
        .content_inset(rctx.content_inset)
        .pinned(pinned)
        .shared(is_shared)
        .sync_dot(sync_dot)
        .thread_badge(thread_badge)
        .presence_peers(&avatars)
        .overlays(ds.overlays)
        .state(row_state)
        .draggable(true)
        .dimmed(is_dragged)
        .suppress_hover(dragging || (any_menu && !menu_open))
        .id(row_id);

    if let Some(c) = rctx.corner_override {
        fr = fr.corner_override(c);
    }

    // Uniform right-aligned hover action columns (T2 locked):
    //   Folders: [ + ] [ … ]
    //   Files:   [ pin ] [ … ]
    if row.is_folder {
        fr = fr.chevron(expanded);
        if !multi_sel {
            fr = fr.hover_actions(&[phosphor::PLUS, phosphor::DOTS_THREE]);
            if plus_open {
                fr = fr.active_hover_action(Some(0));
            } else if dots_open {
                fr = fr.active_hover_action(Some(1));
            }
        }
    } else {
        fr = fr.reserve_chevron(true);
        if !multi_sel {
            fr = fr.hover_actions(&[phosphor::PUSH_PIN, phosphor::DOTS_THREE]);
            if pinned {
                fr = fr.hover_action_tint(0, ds.cs.warning().text_low());
            }
            if dots_open {
                fr = fr.active_hover_action(Some(1));
            }
        }
    }

    let out = fr.paint_at(ui, rctx.paint_rect, rctx.hit_rect);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(Id::unique(("shell_tree_row_rect", row.id)), rctx.hit_rect));

    // Smooth vertical hover indent guides aligned directly under each ancestor chevron.
    // Clip to the viewport clip rect (not `rctx.paint_rect`) so the half-gap extensions
    // bridge continuously across the 2pt inter-row gap without dashed breaks.
    if row.depth > 0 && !rctx.elevated {
        let spine_left = rctx.paint_rect.left() + rctx.content_inset;
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        paint_indent_guides(
            &painter,
            &ds.cs,
            ds.file,
            guide_alpha,
            spine_left,
            rctx.paint_rect.top() - row_gap * 0.5,
            rctx.paint_rect.bottom() + row_gap * 0.5,
            row.depth,
            |_| false,
        );
    }

    if dragging {
        let parent_for_alongside = if row.is_folder { row.id } else { create_parent };
        drop_hits.push(DropHitRow {
            id: row.id,
            is_folder: row.is_folder,
            parent_for_alongside,
            hit_rect: rctx.hit_rect.intersect(ui.clip_rect()),
        });
    }

    // Interactions: drag start, hover action buttons, chevron, click, middle-click, right-click.
    if out.resp.drag_started_by(PointerButton::Primary) && out.hover_action_clicked.is_none() {
        let ids =
            if multi.contains(&row.id) && multi.len() > 1 { multi.clone() } else { vec![row.id] };
        DragAndDrop::set_payload(ui.ctx(), DragIds(ids));
    } else if let Some(act_idx) = out.hover_action_clicked {
        app.focus_sidebar(ui.ctx());
        match (row.is_folder, act_idx) {
            (true, 0) => {
                let trigger = out.hover_action_rect.unwrap_or(rctx.paint_rect);
                let anchor = out
                    .hover_action_rect
                    .map(|ar| pos2(ar.left(), ar.bottom() + 4.0))
                    .unwrap_or_else(|| {
                        pos2(rctx.paint_rect.right() - 8.0, rctx.paint_rect.bottom() + 4.0)
                    });
                ds::toggle_popup(ui.ctx(), plus_menu_id, anchor, trigger);
            }
            (false, 0) => queue.push(Action::TogglePin(row.id)),
            (_, 1) => {
                if !selected {
                    queue.push(Action::SelectFile(row.id));
                }
                let trigger = out.hover_action_rect.unwrap_or(rctx.paint_rect);
                let anchor = out
                    .hover_action_rect
                    .map(|ar| pos2(ar.left(), ar.bottom() + 4.0))
                    .unwrap_or_else(|| {
                        pos2(rctx.paint_rect.right() - 8.0, rctx.paint_rect.bottom() + 4.0)
                    });
                ds::toggle_popup(ui.ctx(), menu_id, anchor, trigger);
            }
            _ => {}
        }
    } else if out.chevron_clicked {
        app.focus_sidebar(ui.ctx());
        queue.push(Action::ToggleExpand(row.id));
    } else if out.resp.double_clicked() && row.is_folder {
        app.blur_sidebar(ui.ctx());
        queue.push(Action::OpenFolder(row.id));
    } else if out.resp.clicked() && !out.resp.double_clicked() {
        app.focus_sidebar(ui.ctx());
        let modifiers = ui.input(|i| i.modifiers);
        if modifiers.shift {
            queue.push(Action::SelectRange(row.id));
        } else if modifiers.command {
            queue.push(Action::ToggleSelect(row.id));
        } else if row.is_folder {
            // Single-click folder opens its Folder Tab; chevron toggles tree expansion.
            queue.push(Action::SelectFile(row.id));
            queue.push(Action::OpenFolder(row.id));
        } else {
            queue.push(Action::OpenFile(row.id));
        }
    }

    if out.resp.middle_clicked() {
        app.focus_sidebar(ui.ctx());
        if row.is_folder {
            queue.push(Action::OpenFolderNewTab(row.id));
        } else {
            queue.push(Action::OpenFileNewTab(row.id));
        }
    }
    if out.resp.secondary_clicked() {
        app.focus_sidebar(ui.ctx());
        if !selected {
            queue.push(Action::SelectFile(row.id));
        }
        let anchor = out
            .resp
            .interact_pointer_pos()
            .unwrap_or_else(|| rctx.paint_rect.center());
        ds::open_popup(ui.ctx(), menu_id, anchor);
    }

    if row.is_folder {
        show_folder_create_popup(ui.ctx(), ds, plus_menu_id, row.id, queue);
    }

    if ds::is_popup_open(ui.ctx(), menu_id) {
        let targets =
            if multi.len() > 1 && multi.contains(&row.id) { multi.clone() } else { vec![row.id] };
        let multi_targets = targets.len() > 1;
        let entries = build_tree_row_menu(
            ds,
            row.is_folder,
            kids_empty,
            multi_targets,
            pinned,
            targets_are_saved_shares,
            menu_explicit_color,
            menu_can_clear,
            menu_inherited_from.as_deref(),
        );
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 196.0, &entries) {
            if let Some(color) = ds::parse_file_color_menu_cmd(cmd) {
                queue.push(Action::SetFileColor(targets.clone(), color));
            } else {
                match cmd {
                    "open_folder" => queue.push(Action::OpenFolder(row.id)),
                    "open" => {
                        queue.push(Action::OpenDocuments { ids: targets.clone(), new_tab: false })
                    }
                    "open_tab" => {
                        queue.push(Action::OpenDocuments { ids: targets.clone(), new_tab: true })
                    }
                    "new_note" | "new_thread" | "new_folder" | "new_drawing" => {
                        let kind = match cmd {
                            "new_thread" => crate::shell::action::CreateKind::Thread,
                            "new_folder" => crate::shell::action::CreateKind::Folder,
                            "new_drawing" => crate::shell::action::CreateKind::Drawing,
                            _ => crate::shell::action::CreateKind::Note,
                        };
                        if row.is_folder {
                            queue.push(Action::CreateAt {
                                folder: Some(row.id),
                                alongside: None,
                                kind,
                            });
                        } else {
                            queue.push(Action::CreateAt {
                                folder: None,
                                alongside: Some(row.id),
                                kind,
                            });
                        }
                    }
                    "expand_all" => queue.push(Action::ExpandSubtree(row.id)),
                    "collapse_all" => queue.push(Action::CollapseSubtree(row.id)),
                    "rename" => queue.push(Action::OpenRename(row.id)),
                    "pin" => {
                        if multi_targets {
                            queue.push(Action::TogglePinMany(targets.clone()));
                        } else {
                            queue.push(Action::TogglePin(row.id));
                        }
                    }
                    "move" => queue.push(Action::OpenMove(targets.clone())),
                    "duplicate" => queue.push(Action::Duplicate(targets.clone())),
                    "share" => queue.push(Action::OpenShare(row.id)),
                    "view_history" => queue.push(Action::OpenFileHistory {
                        id: row.id,
                        from: None,
                        to: None,
                    }),
                    "copy_link" => {
                        queue.push(Action::CopyLink(Place::new(Destination::File(row.id))))
                    }
                    "export" => queue.push(Action::Export(targets.clone())),
                    "archive" => queue.push(Action::ArchiveFiles(targets.clone())),
                    "delete" => queue.push(Action::OpenDelete(targets.clone())),
                    _ => {}
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_tree_row_menu(
    ds: &DesktopDs, is_folder: bool, kids_empty: bool, multi_sel: bool, pinned: bool,
    saved_share: bool, explicit_color: Option<FileColor>, can_clear_color: bool,
    inherited_from: Option<&str>,
) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if is_folder && !multi_sel {
        entries.push(MenuEntry::item(
            "open_folder",
            Some(phosphor::FOLDER_OPEN),
            true,
            "Open Folder View",
            None,
        ));
        entries.push(MenuEntry::Separator);
    } else if !is_folder {
        entries.push(MenuEntry::item("open", Some(phosphor::ARROW_SQUARE_OUT), true, "Open", None));
        entries.push(MenuEntry::item(
            "open_tab",
            Some(phosphor::APP_WINDOW),
            false,
            "Open in New Tab",
            None,
        ));
        if !multi_sel {
            entries.push(MenuEntry::item(
                "view_history",
                Some(phosphor::CLOCK_COUNTER_CLOCKWISE),
                true,
                "View History",
                None,
            ));
        }
        entries.push(MenuEntry::Separator);
    }
    entries.push(MenuEntry::item("new_note", Some(phosphor::NOTE_PENCIL), true, "New Note", None));
    entries.push(MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread", None));
    if is_folder {
        entries.push(MenuEntry::item(
            "new_folder",
            Some(phosphor::FOLDER_PLUS),
            false,
            "New Folder",
            None,
        ));
        entries.push(MenuEntry::item(
            "new_drawing",
            Some(phosphor::PAINT_BRUSH),
            false,
            "New Drawing",
            None,
        ));
    }
    if is_folder && !kids_empty {
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::item(
            "expand_all",
            Some(phosphor::CARET_DOWN),
            false,
            "Expand All",
            None,
        ));
        entries.push(MenuEntry::item(
            "collapse_all",
            Some(phosphor::CARET_LEFT),
            false,
            "Collapse All",
            None,
        ));
    }
    entries.push(MenuEntry::Separator);
    if !multi_sel {
        entries.push(MenuEntry::item("rename", Some(phosphor::PENCIL), true, "Rename…", None));
    }
    entries.push(MenuEntry::item(
        "pin",
        Some(phosphor::PUSH_PIN),
        true,
        if pinned { "Unpin" } else { "Pin" },
        None,
    ));
    entries.push(MenuEntry::item("move", Some(phosphor::FOLDERS), false, "Move…", None));
    if !is_folder {
        entries.push(MenuEntry::item("duplicate", Some(phosphor::COPY), false, "Duplicate", None));
    }
    entries.push(MenuEntry::Separator);
    entries.push(ds::file_color_menu_entry(
        &ds.cs,
        explicit_color,
        can_clear_color,
        inherited_from,
    ));
    entries.push(MenuEntry::Separator);
    if !multi_sel {
        entries.push(MenuEntry::item("share", Some(phosphor::USERS), true, "Share…", None));
        if !is_folder {
            entries.push(MenuEntry::item("copy_link", Some(phosphor::LINK), false, "Copy Link", None));
        }
    }
    if !is_folder {
        entries.push(MenuEntry::item(
            "export",
            Some(phosphor::DOWNLOAD_SIMPLE),
            false,
            "Export…",
            None,
        ));
    }
    entries.push(MenuEntry::Separator);
    if saved_share {
        entries.push(MenuEntry::item(
            "delete",
            Some(phosphor::FOLDER_MINUS),
            true,
            "Remove from Files…",
            None,
        ));
    } else {
        entries.push(MenuEntry::item(
            "archive",
            Some(phosphor::FOLDER_MINUS),
            true,
            "Archive",
            Some(if cfg!(target_os = "macos") { "⌫" } else { "Bksp" }),
        ));
        entries.push(MenuEntry::danger("delete", Some(phosphor::TRASH), "Delete…", None));
    }
    entries
}

pub(crate) fn empty_state(ui: &mut Ui, ds: &DesktopDs, msg: &str) {
    vgap(ui, Space::S24);
    let w = ui.available_width().max(1.0);
    ui.vertical_centered(|ui| {
        paint_role(ui, &ds.cs, TextRole::Ui, Ink::Secondary, None, msg, w, 2);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers};
    use crate::shell::action::{Action as A, WorkspaceSmartView};
    use crate::shell::test_harness::HeadlessShell;

    #[test]
    fn home_row_accepts_nested_drag_and_rejects_noop_root_drag() {
        let h = HeadlessShell::new();
        let files = h.ready().workspace.files.read().unwrap();
        let root = h.vault.root_id;
        let home_hit = DropHitRow {
            id: root,
            is_folder: true,
            parent_for_alongside: root,
            hit_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 28.0)),
        };

        // Nested file -> valid MoveInto("Home") on the Home row.
        assert_eq!(
            resolve_tree_drop_target(&files, &[h.vault.spec_id], Some(home_hit), false, root),
            Some(ResolvedDrop::MoveInto {
                parent: root,
                name: "Home".into(),
                on_home_row: true,
            })
        );

        // Nested subfolder -> valid MoveInto("Home") on the Home row.
        assert_eq!(
            resolve_tree_drop_target(&files, &[h.vault.sub_id], Some(home_hit), false, root),
            Some(ResolvedDrop::MoveInto {
                parent: root,
                name: "Home".into(),
                on_home_row: true,
            })
        );

        // File already directly under root -> rejected as NoOp.
        assert_eq!(
            resolve_tree_drop_target(&files, &[h.vault.alpha_id], Some(home_hit), false, root),
            Some(ResolvedDrop::NoOp)
        );

        // Multiple root-level items -> rejected as NoOp.
        assert_eq!(
            resolve_tree_drop_target(
                &files,
                &[h.vault.alpha_id, h.vault.projects_id],
                Some(home_hit),
                false,
                root,
            ),
            Some(ResolvedDrop::NoOp)
        );

        // Mixed root + nested items -> valid MoveInto("Home") because at least one item moves.
        assert_eq!(
            resolve_tree_drop_target(
                &files,
                &[h.vault.alpha_id, h.vault.spec_id],
                Some(home_hit),
                false,
                root,
            ),
            Some(ResolvedDrop::MoveInto {
                parent: root,
                name: "Home".into(),
                on_home_row: true,
            })
        );

        // Folder dragged into its own descendant -> Forbidden.
        let sub_hit = DropHitRow {
            id: h.vault.sub_id,
            is_folder: true,
            parent_for_alongside: h.vault.sub_id,
            hit_rect: Rect::from_min_size(pos2(0.0, 40.0), vec2(200.0, 28.0)),
        };
        assert!(matches!(
            resolve_tree_drop_target(&files, &[h.vault.projects_id], Some(sub_hit), false, root),
            Some(ResolvedDrop::Forbidden(_))
        ));
    }

    #[test]
    fn home_row_headless_drag_drop_moves_nested_file_to_root() {
        let mut h = HeadlessShell::new();
        let projects_id = h.vault.projects_id;
        let spec_id = h.vault.spec_id;
        let alpha_id = h.vault.alpha_id;
        let root_id = h.vault.root_id;

        // Expand `Projects` so `Spec.md` is visible in the Files tree.
        h.ready_mut().expanded.insert(projects_id);
        h.step(vec![]);
        h.step(vec![]);

        let home_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(Id::unique("shell_tree_root_row_rect")))
            .expect("Home row rect recorded");
        let spec_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(Id::unique(("shell_tree_row_rect", spec_id))))
            .expect("Spec.md row rect recorded");
        assert_eq!(
            h.ready()
                .workspace
                .files
                .read()
                .unwrap()
                .get_by_id(spec_id)
                .unwrap()
                .parent,
            projects_id
        );

        // Real end-to-end pointer drag from `Spec.md` up onto `'Home'`, then release.
        let start = spec_rect.center();
        let mid = pos2(start.x, start.y - 12.0);
        let center = home_rect.center();
        h.step(vec![Event::PointerMoved(start)]);
        h.step(vec![Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![Event::PointerMoved(mid)]);
        let dragged = DragAndDrop::payload::<DragIds>(&h.ctx)
            .expect("dragging a tree row must set DragIds payload");
        assert_eq!(dragged.0, vec![spec_id], "drag payload must contain Spec.md (home={home_rect:?}, spec={spec_rect:?})");
        h.step(vec![Event::PointerMoved(center)]);
        assert!(
            DragAndDrop::has_payload_of_type::<DragIds>(&h.ctx),
            "drag payload must stay active while hovering 'Home' (home={home_rect:?}, spec={spec_rect:?})"
        );
        h.step(vec![Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![]);

        let moved_parent = h
            .ready()
            .workspace
            .files
            .read()
            .unwrap()
            .get_by_id(spec_id)
            .unwrap()
            .parent;
        assert_eq!(
            moved_parent, root_id,
            "dropping nested file onto 'Home' row must move it into root"
        );
        assert!(h.app.modal.is_none());
        assert!(
            !DragAndDrop::has_payload_of_type::<DragIds>(&h.ctx),
            "drag payload must clear on release"
        );

        // Dragging an already-root file (`Alpha.md`) onto `'Home'` and releasing is a no-op.
        let alpha_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(Id::unique(("shell_tree_row_rect", alpha_id))))
            .expect("Alpha.md row rect recorded");
        let a_start = alpha_rect.center();
        h.step(vec![Event::PointerMoved(a_start)]);
        h.step(vec![Event::PointerButton {
            pos: a_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![Event::PointerMoved(pos2(a_start.x, a_start.y - 12.0))]);
        assert!(DragAndDrop::has_payload_of_type::<DragIds>(&h.ctx));
        h.step(vec![Event::PointerMoved(center)]);
        h.step(vec![Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![]);
        assert_eq!(
            h.ready()
                .workspace
                .files
                .read()
                .unwrap()
                .get_by_id(alpha_id)
                .unwrap()
                .parent,
            root_id
        );
        assert!(h.app.modal.is_none());

        // Real drag onto `'Home'` cancelled with Esc clears payload cleanly.
        h.step(vec![Event::PointerMoved(a_start)]);
        h.step(vec![Event::PointerButton {
            pos: a_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![Event::PointerMoved(pos2(a_start.x, a_start.y - 12.0))]);
        assert!(DragAndDrop::has_payload_of_type::<DragIds>(&h.ctx));
        h.step(vec![Event::PointerMoved(center)]);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(
            !DragAndDrop::has_payload_of_type::<DragIds>(&h.ctx),
            "Escape must cancel an active tree drag"
        );
        h.step(vec![Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
    }

    #[test]
    fn focus_selection_multiselect_and_tab_sync_regressions() {
        let mut h = HeadlessShell::new();

        // Clicking `'Home'` in sidebar focuses sidebar and selects `root_id` without clobbering focus.
        let home_rect = h
            .ctx
            .data(|d| d.get_temp::<Rect>(Id::unique("shell_tree_root_row_rect")))
            .expect("Home row rect");
        let p = home_rect.center();
        h.step(vec![Event::PointerMoved(p)]);
        h.step(vec![Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        h.step(vec![]);
        assert!(h.app.sidebar_focused, "clicking 'Home' must keep sidebar focused");
        assert_eq!(h.ready().cursor, Some(h.vault.root_id));
        assert_eq!(h.ready().selected.len(), 1);
        assert!(h.ready().selected.contains(&h.vault.root_id));

        // Selecting another file while Home tab is open clears root from selection (no double highlight).
        h.app.push(A::SelectFile(h.vault.alpha_id));
        h.step(vec![]);
        assert!(!h.ready().selected.contains(&h.vault.root_id));
        assert!(h.ready().selected.contains(&h.vault.alpha_id));

        // Cmd+Click multi-select and clearing last item clears anchor too.
        h.app.push(A::ToggleSelect(h.vault.beta_id));
        h.step(vec![]);
        assert!(h.ready().selected.contains(&h.vault.alpha_id));
        assert!(h.ready().selected.contains(&h.vault.beta_id));
        h.app.push(A::ToggleSelect(h.vault.alpha_id));
        h.app.push(A::ToggleSelect(h.vault.beta_id));
        h.step(vec![]);
        assert!(h.ready().selected.is_empty());
        assert_eq!(h.ready().cursor, None);
        assert_eq!(h.ready().anchor, None);

        // Shift-range select works across visible `nav_order` and never includes root.
        h.app.push(A::SelectFile(h.vault.journal_id));
        h.app.push(A::SelectRange(h.vault.beta_id));
        h.step(vec![]);
        assert!(h.ready().selected.len() >= 2);
        assert!(!h.ready().selected.contains(&h.vault.root_id));

        // Switching to Recents clears tree selection (no ghost highlight).
        h.app.push(A::OpenWorkspaceView(WorkspaceSmartView::Recents));
        h.step(vec![]);
        assert!(h.ready().selected.is_empty());
        assert_eq!(h.ready().cursor, None);

        // Open a file tab + a folder tab, then switch tabs and verify selection syncs both ways.
        h.app.push(A::OpenFileNewTab(h.vault.alpha_id));
        h.app.push(A::OpenFolderNewTab(h.vault.projects_id));
        h.step(vec![]);
        assert_eq!(h.ready().cursor, Some(h.vault.projects_id));

        let alpha_idx = h
            .ready()
            .workspace
            .tab_strip
            .iter()
            .position(|s| s.place.dest == Destination::File(h.vault.alpha_id))
            .expect("Alpha tab present");
        let projects_idx = h
            .ready()
            .workspace
            .tab_strip
            .iter()
            .position(|s| {
                matches!(
                    &s.place.dest,
                    Destination::Search(st)
                        if st.browse == workspace_rs::search::BrowseMode::Folder
                            && st.scope_path.contains("Projects")
                )
            })
            .expect("Projects folder tab present");

        h.app.focus_sidebar(&h.ctx);
        h.app.push(A::SelectTab(alpha_idx));
        h.step(vec![]);
        assert!(!h.app.sidebar_focused, "switching tabs must blur sidebar focus");
        assert_eq!(h.ready().cursor, Some(h.vault.alpha_id));

        h.app.push(A::SelectTab(projects_idx));
        h.step(vec![]);
        assert_eq!(
            h.ready().cursor,
            Some(h.vault.projects_id),
            "switching to a folder tab must sync tree selection to that folder"
        );
    }

    #[test]
    fn sidebar_tree_keyboard_navigation_and_archive() {
        let mut h = HeadlessShell::new();
        let root_id = h.vault.root_id;
        let projects_id = h.vault.projects_id;
        let alpha_id = h.vault.alpha_id;
        let beta_id = h.vault.beta_id;
        // Open Alpha.md in the background to ensure MarkdownEditor does not steal sidebar focus.
        h.app.push(A::OpenFile(alpha_id));
        h.step(vec![]);
        h.step(vec![]);

        // Focus sidebar on `'Home'`.
        h.ready_mut().select_only(root_id);
        h.app.focus_sidebar(&h.ctx);
        h.step(vec![]);
        assert!(h.app.sidebar_focused);

        // Down from `'Home'` moves to first row in `nav_order` (`Journal` or `Projects`).
        let first_row = h.ready().nav_order[0];
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.ready().cursor, Some(first_row));

        // Up from first row returns to `'Home'`.
        h.press_key(Key::ArrowUp, Modifiers::NONE);
        assert_eq!(h.ready().cursor, Some(root_id));

        // Navigate onto `Projects` folder and test `→` expand, `→` enter child, `←` parent, `←` collapse.
        h.ready_mut().select_only(projects_id);
        h.step(vec![]);
        assert!(!h.ready().expanded.contains(&projects_id));
        h.press_key(Key::ArrowRight, Modifiers::NONE);
        assert!(h.ready().expanded.contains(&projects_id), "Right must expand folder");
        // Next Right moves into first child (`Sub` or `Spec.md`).
        h.press_key(Key::ArrowRight, Modifiers::NONE);
        let child = h.ready().cursor.unwrap();
        assert_ne!(child, projects_id);
        // Left from child jumps to parent `Projects`.
        h.press_key(Key::ArrowLeft, Modifiers::NONE);
        assert_eq!(h.ready().cursor, Some(projects_id));
        // Left on expanded `Projects` collapses it.
        h.press_key(Key::ArrowLeft, Modifiers::NONE);
        assert!(!h.ready().expanded.contains(&projects_id));
        // Left on collapsed top-level folder jumps to `'Home'`.
        h.press_key(Key::ArrowLeft, Modifiers::NONE);
        assert_eq!(h.ready().cursor, Some(root_id));

        // Shift+Down multi-select, then Esc collapses to single selection, second Esc blurs sidebar.
        h.ready_mut().select_only(alpha_id);
        h.step(vec![]);
        h.press_key(Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(h.ready().selected.len(), 2);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.ready().selected.len(), 1, "first Esc collapses multi-select");
        assert!(h.app.sidebar_focused);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(!h.app.sidebar_focused, "second Esc blurs sidebar focus");

        // Re-focus sidebar on `Beta.md` and verify Cmd+Backspace archives even while a doc tab is open.
        h.ready_mut().select_only(beta_id);
        h.app.focus_sidebar(&h.ctx);
        h.step(vec![]);
        h.press_key(Key::Backspace, Modifiers::COMMAND);
        let beta_archived = h.app.settings.local_archived.contains(&beta_id)
            || h.ready()
                .workspace
                .files
                .read()
                .unwrap()
                .get_by_id(beta_id)
                .is_some_and(|f| f.is_archived);
        assert!(beta_archived, "Cmd+Backspace in focused sidebar must archive selected file");

        // Enter on `Alpha.md` opens it and relaxes sidebar focus back to workspace.
        h.ready_mut().select_only(alpha_id);
        h.app.focus_sidebar(&h.ctx);
        h.step(vec![]);
        h.press_key(Key::Enter, Modifiers::NONE);
        assert!(!h.app.sidebar_focused, "Enter on tree item must hand focus to workspace");
        assert_eq!(h.ready().workspace.current_tab_id(), Some(alpha_id));
    }
}
