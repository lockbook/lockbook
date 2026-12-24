//! Shared-with-me workspace view (`Model 1`): expandable share trees grouped
//! by sharer on `kit::file_row::FileRow` + `scroll_host::ScrollView` +
//! `MenuMotion::Paper` menus.

use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use lb::Uuid;
use workspace_rs::file_cache::FilesExt;

use lb_ui::tokens::{Space, SurfaceGround, TextRole, Weight};

use crate::components::ds::{
    self, DesktopDs,
    kit::file_row::{FileRow, FileRowState},
    kit::sticky::RowGeom,
};
use crate::components::foundation::scroll_host::{Edge, Extent, ScrollView};
use crate::components::foundation::menu::MenuEntry;
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::{LIST_PAD, phosphor, remaining_height, ui_width};
use crate::shell::ShellApp;
use crate::shell::action::Action;
use crate::shell::prefs::relative_modified;

use super::empty_state;

const SECTION_H_FIRST: f32 = 24.0;
const SECTION_H_NEXT: f32 = 38.0;

#[derive(Clone, Debug)]
struct SharedFlat {
    id: Uuid,
    name: String,
    depth: usize,
    is_folder: bool,
    is_root: bool,
    subtitle: Option<String>,
}

pub fn show_shared(app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, queue: &mut Vec<Action>) {
    app.ensure_shared_cache();
    if app
        .session
        .ready()
        .is_some_and(|r| r.workspace.has_unseen_shares())
    {
        queue.push(Action::MarkSharesSeen);
    }
    let pending = app.shared_cache.pending.clone();
    if pending.is_empty() {
        empty_state(ui, ds, "Nothing shared with you");
        return;
    }

    let single_h = ds.file.density.single_height();
    let sub_h = ds.file.density.subtitle_height();
    let row_gap = ds.file.row_gap.pts();

    let mut items: Vec<SharedItem> = Vec::with_capacity(pending.len() + 8);
    {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let files = ready.workspace.files.read().unwrap();
        let mut last_from = "";
        for (id, name, from, is_folder, modified) in &pending {
            if !from.eq_ignore_ascii_case(last_from) {
                let had_prior = !last_from.is_empty();
                items.push(SharedItem::Section {
                    title: from.clone(),
                    h: if had_prior { SECTION_H_NEXT } else { SECTION_H_FIRST },
                });
                last_from = from.as_str();
            }
            let subtitle = {
                let s = relative_modified(*modified as i64);
                (!s.is_empty()).then_some(s)
            };
            flatten_shared(
                &*files,
                &ready.expanded,
                *id,
                name.clone(),
                0,
                *is_folder,
                true,
                subtitle,
                single_h,
                sub_h,
                &mut items,
            );
        }
    }
    let heights: Vec<f32> = items.iter().map(|it| it.h()).collect();
    let geom = RowGeom::from_heights_with_gap(&heights, row_gap);

    let pad = LIST_PAD.pts();
    let full_w = ui_width(ui);
    let view_h = remaining_height(ui).max(sub_h);
    let scroll_id = ui.make_persistent_id("shell_shared_scroll");

    ScrollView::vertical(&ds.cs, scroll_id)
        .extent(Extent::Fixed(view_h))
        .cross(full_w)
        .ground(ds.cs.neutral.canvas)
        .edges(Edge::Open, Edge::Open)
        .tail(true)
        .row(single_h)
        .show(ui, |ui, port| {
            let viewport = port.viewport();
            let content_min = ui.max_rect().min;
            let view_screen = port.view;
            let view_clip = view_screen.intersect(ui.clip_rect());
            ui.set_clip_rect(view_clip);

            let total_h = (geom.total + pad * 2.0).max(view_screen.height());
            ui.allocate_exact_size(vec2(full_w, total_h), Sense::hover());

            let offset = viewport.min.y;
            let view_bot = offset + viewport.height();
            let inner_w = (full_w - pad * 2.0).max(1.0);
            let text_left = view_screen.left() + pad;

            for (i, item) in items.iter().enumerate() {
                let y0 = pad + geom.top(i);
                let y1 = y0 + item.h();
                if y1 < offset || y0 > view_bot {
                    continue;
                }
                let top = content_min.y + y0;
                match item {
                    SharedItem::Section { title, h } => {
                        paint_sharer_heading(ui, ds, title, text_left, top, *h, inner_w);
                    }
                    SharedItem::File { row, h } => {
                        let rect = Rect::from_min_size(pos2(text_left, top), vec2(inner_w, *h));
                        paint_shared_row(app, ui, ds, queue, row, rect, view_clip);
                    }
                }
            }
        });
}

fn paint_sharer_heading(
    ui: &Ui, ds: &DesktopDs, title: &str, left: f32, top: f32, h: f32, max_w: f32,
) {
    let label = format!("FROM @{title}");
    let sh = prepare_custom(
        ui.ctx(),
        &label,
        TextRole::Caption.size(),
        TextRole::Caption.line_height(),
        Weight::Strong,
        max_w,
        1,
        false,
    );
    let baseline_y = top + h - Space::S8.pts();
    paint_on_baseline(
        ui.painter(),
        &sh,
        left + Space::S8.pts(),
        baseline_y,
        ds.cs.neutral.text_muted,
    );
}

fn paint_shared_row(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, queue: &mut Vec<Action>, row: &SharedFlat,
    rect: Rect, view_clip: Rect,
) {
    let expanded = app
        .session
        .ready()
        .is_some_and(|r| r.expanded.contains(&row.id));
    let kids_empty = shared_folder_empty(app, row.id, row.is_folder);
    let row_id = ui.make_persistent_id(("shell_shared_row", row.id, row.is_root));
    let menu_id = Id::unique(("shell_shared_menu", row.id, row.is_root));
    let menu_open = ds::is_popup_open(ui.ctx(), menu_id);
    let any_menu = ds::is_any_popup_open(ui.ctx());

    let eff_color = app.session.ready().and_then(|r| {
        let files = r.workspace.files.read().unwrap();
        ds::effective_file_color(&*files, &app.settings.local_file_colors, row.id)
    });
    let row_ds = ds.with_file_color(eff_color);
    let state = if menu_open { FileRowState::ContextTarget } else { FileRowState::Rest };
    let icon = ds::file_icon_for(&row.name, row.is_folder, expanded);
    let indent_px = row.depth as f32 * ds.file.tree_indent.pts();

    let badge = app.session.ready().map_or(
        workspace_rs::workspace::ThreadBadge::None,
        |r| r.workspace.thread_badge(row.id),
    );
    let mut fr = FileRow::new(&row_ds.cs, ds.el(), ds.file, icon, &row.name)
        .ground(SurfaceGround::Canvas)
        .indent(indent_px)
        .thread_badge(badge)
        .state(state)
        .suppress_hover(any_menu && !menu_open)
        .id(row_id);

    if row.is_folder {
        fr = fr.chevron(expanded);
    } else if row.depth > 0 {
        fr = fr.reserve_chevron(true);
    }
    if let Some(sub) = &row.subtitle {
        fr = fr.subtitle(sub);
    }
    if row.is_root {
        fr = fr.hover_actions(&[phosphor::FOLDER_PLUS, phosphor::DOTS_THREE]);
    } else {
        fr = fr.hover_actions(&[phosphor::DOTS_THREE]);
    }

    let out = fr.paint_at(ui, rect, rect.intersect(view_clip));

    if let Some(act) = out.hover_action_clicked {
        if row.is_root && act == 0 {
            queue.push(Action::OpenAcceptShare { id: row.id, name: row.name.clone() });
        } else {
            let trigger = out.hover_action_rect.unwrap_or(rect);
            let anchor = pos2(trigger.left(), trigger.bottom() + 4.0);
            ds::toggle_popup(ui.ctx(), menu_id, anchor, trigger);
        }
    } else if out.chevron_clicked {
        queue.push(Action::ToggleExpand(row.id));
    } else if out.resp.clicked() && !out.resp.double_clicked() {
        if row.is_folder {
            queue.push(Action::ToggleExpand(row.id));
        } else {
            queue.push(Action::OpenFile(row.id));
        }
    }
    if out.resp.middle_clicked() && !row.is_folder {
        queue.push(Action::OpenFileNewTab(row.id));
    }
    if out.resp.secondary_clicked() {
        let anchor = out
            .resp
            .interact_pointer_pos()
            .unwrap_or_else(|| rect.center());
        ds::open_popup(ui.ctx(), menu_id, anchor);
    }

    if ds::is_popup_open(ui.ctx(), menu_id) {
        let entries = build_shared_menu(row.is_root, row.is_folder, kids_empty);
        if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, menu_id, 196.0, &entries) {
            match cmd {
                "open" => queue.push(Action::OpenFile(row.id)),
                "open_tab" => queue.push(Action::OpenFileNewTab(row.id)),
                "expand_all" => queue.push(Action::ExpandSubtree(row.id)),
                "collapse_all" => queue.push(Action::CollapseSubtree(row.id)),
                "save" => queue.push(Action::OpenAcceptShare { id: row.id, name: row.name.clone() }),
                "decline" => {
                    queue.push(Action::OpenDeclineShare { id: row.id, name: row.name.clone() })
                }
                _ => {}
            }
        }
    }
}

fn build_shared_menu(is_root: bool, is_folder: bool, kids_empty: bool) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if !is_folder {
        entries.push(MenuEntry::item("open", Some(phosphor::ARROW_SQUARE_OUT), true, "Open", None));
        entries.push(MenuEntry::item(
            "open_tab",
            Some(phosphor::APP_WINDOW),
            false,
            "Open in New Tab",
            None,
        ));
    }
    if is_folder && !kids_empty {
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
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
    if is_root {
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        entries.push(MenuEntry::item(
            "save",
            Some(phosphor::FOLDER_PLUS),
            true,
            "Save to Your Files…",
            None,
        ));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::danger("decline", Some(phosphor::TRASH), "Decline…", None));
    }
    entries
}

fn shared_folder_empty(app: &ShellApp, id: Uuid, is_folder: bool) -> bool {
    if !is_folder {
        return true;
    }
    app.session
        .ready()
        .map(|r| r.workspace.files.read().unwrap().children(id).is_empty())
        .unwrap_or(true)
}

#[allow(clippy::too_many_arguments)]
fn flatten_shared(
    files: &impl FilesExt, expanded: &std::collections::HashSet<Uuid>, id: Uuid, name: String,
    depth: usize, is_folder: bool, is_root: bool, subtitle: Option<String>, single_h: f32,
    sub_h: f32, out: &mut Vec<SharedItem>,
) {
    let h = if subtitle.is_some() { sub_h } else { single_h };
    out.push(SharedItem::File {
        row: SharedFlat { id, name, depth, is_folder, is_root, subtitle },
        h,
    });
    if !is_folder || !expanded.contains(&id) {
        return;
    }
    for kid in files.children(id) {
        if kid.id == id {
            continue;
        }
        flatten_shared(
            files,
            expanded,
            kid.id,
            kid.name.clone(),
            depth + 1,
            kid.is_folder(),
            false,
            None,
            single_h,
            sub_h,
            out,
        );
    }
}

enum SharedItem {
    Section { title: String, h: f32 },
    File { row: SharedFlat, h: f32 },
}

impl SharedItem {
    fn h(&self) -> f32 {
        match self {
            Self::Section { h, .. } | Self::File { h, .. } => *h,
        }
    }
}
