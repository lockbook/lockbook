//! Pinned section: quiet single-column list built on `kit::file_row::FileRow`
//! with right-aligned parent folder hints and uniform hover actions
//! (`[ pin ] [ … ]`).
//!
//! Hidden completely when no documents are pinned.

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use lb::Uuid;
use lb::model::meta::FileColor;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::style::file_row::CRUMB_SEP;
use workspace_rs::style::{display_file_name, home_crumb};
use workspace_rs::tab::{Destination, Place};
use workspace_rs::workspace::ThreadBadge;

use lb_ui::tokens::Space;

use crate::components::ds::{
    self, DesktopDs,
    kit::file_row::{FileRow, FileRowState},
};
use crate::components::foundation::scroll_host::{Edge, Extent, ScrollView};
use crate::components::foundation::menu::MenuEntry;
use crate::components::{LIST_PAD, phosphor, ui_width};

use crate::shell::action::Action;
use crate::shell::action::Action as A;
use crate::shell::ops::is_saved_share;

const MAX_VISIBLE_ROWS: usize = 6;

struct PinRow {
    id: Uuid,
    parent: Uuid,
    name: String,
    is_folder: bool,
    /// Immediate parent folder hint (or disambiguating trail when duplicated).
    folder: Option<String>,
    saved_share: bool,
    thread_badge: ThreadBadge,
    presence_peers: Vec<(String, bool)>,
    effective_color: Option<FileColor>,
    explicit_color: Option<FileColor>,
    inherited_from: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, ds: &DesktopDs, files: &workspace_rs::file_cache::FileCache,
    local_colors: &BTreeMap<Uuid, FileColor>, local_attachment_folders: &HashMap<Uuid, Uuid>,
    pinned: &[Uuid], selected_ids: &HashSet<Uuid>, cursor: Option<Uuid>, accent_sel: bool,
    is_beta: bool, me: &str, badge_for: impl Fn(Uuid) -> ThreadBadge, queue: &mut Vec<Action>,
) -> bool {
    let mut rows: Vec<PinRow> = pinned
        .iter()
        .filter_map(|id| {
            let f = files.get_by_id(*id)?;
            if f.is_root()
                || crate::shell::ws_compat::is_attachment_hidden(files, local_attachment_folders, *id)
            {
                return None;
            }
            Some(PinRow {
                id: *id,
                parent: f.parent,
                name: f.name.clone(),
                is_folder: f.is_folder(),
                folder: None,
                saved_share: is_saved_share(f, files.get_by_id(f.parent), me),
                thread_badge: badge_for(*id),
                presence_peers: Vec::new(),
                effective_color: ds::effective_file_color(files, local_colors, *id),
                explicit_color: ds::own_file_color(f, local_colors),
                inherited_from: ds::inherited_color_source_name(files, local_colors, *id),
            })
        })
        .collect();
    if rows.is_empty() {
        return false;
    }
    rows.sort_by_key(|a| a.name.to_lowercase());
    let resolved_folders: Vec<Option<String>> = {
        let pins: Vec<(&str, Vec<String>)> = rows
            .iter()
            .map(|r| (display_file_name(&r.name), folder_crumbs(&files.path(r.parent))))
            .collect();
        let disambig = disambiguating_folders(&pins);
        disambig
            .into_iter()
            .zip(pins)
            .map(|(dis, (_, crumbs))| {
                dis.or_else(|| crumbs.last().filter(|c| *c != &home_crumb()).cloned())
            })
            .collect()
    };
    for (row, folder) in rows.iter_mut().zip(resolved_folders) {
        row.folder = folder;
    }

    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let pad = LIST_PAD.pts();
    ds::paint_section_kicker(ui, ds, pad, "Pinned");

    let full_w = ui_width(ui);
    let inner_w = (full_w - 2.0 * pad).max(1.0);
    let row_h = ds.file.density.single_height();
    let gap = ds.file.row_gap.pts();
    let use_scroll = rows.len() > MAX_VISIBLE_ROWS;
    let visible_n = rows.len().min(MAX_VISIBLE_ROWS);
    let list_h = visible_n as f32 * row_h + visible_n.saturating_sub(1) as f32 * gap;

    let mut focused_sidebar = false;
    let mut draw_rows = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        for (i, row) in rows.iter().enumerate() {
            if i > 0 && gap > 0.0 {
                ui.add_space(gap);
            }
            let (outer, _) = ui.allocate_exact_size(vec2(full_w, row_h), Sense::hover());
            let rect = Rect::from_min_size(pos2(outer.left() + pad, outer.top()), vec2(inner_w, row_h));
            let selected = selected_ids.contains(&row.id) || cursor == Some(row.id);
            paint_pin_row(
                ui,
                ds,
                row,
                rect,
                selected,
                accent_sel,
                is_beta,
                &mut focused_sidebar,
                queue,
            );
        }
    };

    if use_scroll {
        let scroll_id = ui.make_persistent_id("pinned_list_scroll");
        ScrollView::vertical(&ds.cs, scroll_id)
            .extent(Extent::Fixed(list_h))
            .cross(full_w)
            .ground(ds.sidebar_fill())
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .row(row_h)
            .show(ui, |ui, _| {
                draw_rows(ui);
            });
    } else {
        draw_rows(ui);
    }

    ui.add_space(Space::S8.pts());
    focused_sidebar
}

#[allow(clippy::too_many_arguments)]
fn paint_pin_row(
    ui: &mut Ui, ds: &DesktopDs, row: &PinRow, rect: Rect, selected: bool, accent_sel: bool,
    is_beta: bool, request_sidebar_focus: &mut bool, queue: &mut Vec<Action>,
) {
    let row_id = ui.make_persistent_id(("shell_pin_row", row.id));
    let menu_id = Id::unique(("shell_pin_menu", row.id));
    let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
    let any_menu = ds::is_any_popup_open(ui.ctx());

    let state = if selected {
        if accent_sel { FileRowState::SelectedFocused } else { FileRowState::SelectedUnfocused }
    } else if menu_open {
        FileRowState::ContextTarget
    } else {
        FileRowState::Rest
    };

    let row_ds = ds.with_file_color(row.effective_color);
    let icon = ds::file_icon_for(&row.name, row.is_folder, false);
    let avatars: Vec<ds::kit::file_row::PresenceAvatar<'_>> = row
        .presence_peers
        .iter()
        .map(|(u, editing)| ds::kit::file_row::PresenceAvatar { username: u.as_str(), editing: *editing })
        .collect();
    let mut fr = FileRow::new(&row_ds.cs, ds.el(), ds.file, icon, &row.name)
        .ground(ds.sidebar_ground())
        .thread_badge(row.thread_badge)
        .presence_peers(&avatars)
        .overlays(ds.overlays)
        .state(state)
        .hover_actions(&[phosphor::PUSH_PIN, phosphor::DOTS_THREE])
        .hover_action_tint(0, ds.cs.warning().ink)
        .suppress_hover(any_menu && !menu_open)
        .id(row_id);
    if let Some(folder) = &row.folder {
        fr = fr.trailing_meta(folder);
    }

    let out = fr.paint_at(ui, rect, rect.intersect(ui.clip_rect()));

    if let Some(act_idx) = out.hover_action_clicked {
        *request_sidebar_focus = true;
        match act_idx {
            0 => queue.push(A::TogglePin(row.id)),
            1 => {
                let trigger = out.hover_action_rect.unwrap_or(rect);
                let anchor = pos2(trigger.left(), trigger.bottom() + 4.0);
                ds::toggle_popup(ui.ctx(), menu_id, anchor, trigger);
            }
            _ => {}
        }
    } else if out.resp.clicked() && !out.resp.double_clicked() {
        *request_sidebar_focus = true;
        if row.is_folder {
            queue.push(A::OpenFolder(row.id));
        } else {
            queue.push(A::OpenFile(row.id));
        }
    }
    if out.resp.middle_clicked() {
        *request_sidebar_focus = true;
        if row.is_folder {
            queue.push(A::OpenFolderNewTab(row.id));
        } else {
            queue.push(A::OpenFileNewTab(row.id));
        }
    }
    if out.resp.secondary_clicked() {
        *request_sidebar_focus = true;
        if !selected {
            queue.push(A::SelectFile(row.id));
        }
        let anchor = out
            .resp
            .interact_pointer_pos()
            .unwrap_or_else(|| rect.center());
        ds::open_popup(ui.ctx(), menu_id, anchor);
    }

    if ds::is_popup_open(ui.ctx(), menu_id) {
        let entries = build_pin_menu_entries(ds, row, is_beta);
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 196.0, &entries) {
            if let Some(color) = ds::parse_file_color_menu_cmd(cmd) {
                queue.push(A::SetFileColor(vec![row.id], color));
            } else {
                match cmd {
                    "open" => {
                        if row.is_folder {
                            queue.push(A::OpenFolder(row.id));
                        } else {
                            queue.push(A::OpenFile(row.id));
                        }
                    }
                    "open_tab" => {
                        if row.is_folder {
                            queue.push(A::OpenFolderNewTab(row.id));
                        } else {
                            queue.push(A::OpenFileNewTab(row.id));
                        }
                    }
                    "new_note" | "new_thread" | "new_folder" | "new_drawing" => {
                        let kind = match cmd {
                            "new_thread" if is_beta => crate::shell::action::CreateKind::Thread,
                            "new_thread" => return,
                            "new_folder" => crate::shell::action::CreateKind::Folder,
                            "new_drawing" => crate::shell::action::CreateKind::Drawing,
                            _ => crate::shell::action::CreateKind::Note,
                        };
                        if row.is_folder {
                            queue.push(A::CreateAt { folder: Some(row.id), alongside: None, kind });
                        } else {
                            queue.push(A::CreateAt { folder: None, alongside: Some(row.id), kind });
                        }
                    }
                    "rename" => queue.push(A::OpenRename(row.id)),
                    "unpin" => queue.push(A::TogglePin(row.id)),
                    "move" => queue.push(A::OpenMove(vec![row.id])),
                    "duplicate" => queue.push(A::Duplicate(vec![row.id])),
                    "share" => queue.push(A::OpenShare(row.id)),
                    "copy_link" => queue.push(A::CopyLink(Place::new(Destination::File(row.id)))),
                    "export" => queue.push(A::Export(vec![row.id])),
                    "delete" => queue.push(A::OpenDelete(vec![row.id])),
                    _ => {}
                }
            }
        }
    }
}

fn build_pin_menu_entries(ds: &DesktopDs, row: &PinRow, is_beta: bool) -> Vec<MenuEntry> {
    let mut entries = vec![
        MenuEntry::item("open", Some(phosphor::ARROW_SQUARE_OUT), true, "Open", None),
        MenuEntry::item("open_tab", Some(phosphor::APP_WINDOW), false, "Open in New Tab", None),
        MenuEntry::Separator,
        MenuEntry::item("new_note", Some(phosphor::NOTE_PENCIL), true, "New Note", None),
    ];
    if is_beta {
        entries.push(MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread", None));
    }
    if row.is_folder {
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
    entries.extend([
        MenuEntry::Separator,
        MenuEntry::item("rename", Some(phosphor::PENCIL), true, "Rename…", None),
        MenuEntry::item("unpin", Some(phosphor::PUSH_PIN), true, "Unpin", None),
        MenuEntry::item("move", Some(phosphor::FOLDERS), false, "Move…", None),
        MenuEntry::item("duplicate", Some(phosphor::COPY), false, "Duplicate", None),
        MenuEntry::Separator,
        ds::file_color_menu_entry(
            &ds.cs,
            row.explicit_color,
            row.explicit_color.is_some(),
            row.inherited_from.as_deref(),
        ),
        MenuEntry::Separator,
        MenuEntry::item("share", Some(phosphor::USERS), true, "Share…", None),
        MenuEntry::item("copy_link", Some(phosphor::LINK), false, "Copy Link", None),
        MenuEntry::item("export", Some(phosphor::DOWNLOAD_SIMPLE), false, "Export…", None),
        MenuEntry::Separator,
        if row.saved_share {
            MenuEntry::item(
                "delete",
                Some(phosphor::FOLDER_MINUS),
                true,
                "Remove from Files…",
                None,
            )
        } else {
            MenuEntry::danger("delete", Some(phosphor::TRASH), "Delete…", None)
        },
    ]);
    entries
}

/// A folder path's crumbs, outermost first; own-tree paths start at Home.
fn folder_crumbs(path: &str) -> Vec<String> {
    let home = path.starts_with('/').then(home_crumb);
    home.into_iter()
        .chain(path.split('/').filter(|p| !p.is_empty()).map(str::to_owned))
        .collect()
}

/// For each `(name, folder crumbs)` pin, the fewest innermost crumbs that
/// set it apart from every other pin of the same name; `None` when no
/// same-named pin lives in another folder.
fn disambiguating_folders(pins: &[(&str, Vec<String>)]) -> Vec<Option<String>> {
    let trail = |crumbs: &[String], k: usize| crumbs[crumbs.len().saturating_sub(k)..].to_vec();
    pins.iter()
        .enumerate()
        .map(|(i, (name, crumbs))| {
            let twins: Vec<&Vec<String>> = pins
                .iter()
                .enumerate()
                .filter(|(j, (other, c))| *j != i && other == name && c != crumbs)
                .map(|(_, (_, c))| c)
                .collect();
            if twins.is_empty() {
                return None;
            }
            let k = (1..=crumbs.len())
                .find(|&k| twins.iter().all(|c| trail(c, k) != trail(crumbs, k)))
                .unwrap_or(crumbs.len());
            Some(trail(crumbs, k).join(CRUMB_SEP))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin<'a>(name: &'a str, folder: &str) -> (&'a str, Vec<String>) {
        (name, folder_crumbs(folder))
    }

    #[test]
    fn same_named_pins_walk_up_until_they_differ() {
        let pins = [
            pin("todo", "/"),
            pin("todo", "/work/"),
            pin("notes", "/a/x/y/"),
            pin("notes", "/b/x/y/"),
            pin("plan", "/work/"),
            pin("plan", "/work/"), // plan.md beside plan.pdf
        ];
        assert_eq!(
            disambiguating_folders(&pins),
            [
                Some(home_crumb()),
                Some("work".into()),
                Some("a/x/y".into()),
                Some("b/x/y".into()),
                None,
                None,
            ]
        );
    }
}
