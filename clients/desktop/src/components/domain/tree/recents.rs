//! Recents workspace view (`Model 1`): two-line `kit::file_row::FileRow` rows
//! grouped by time buckets inside a `scroll_host::ScrollView`, with
//! `MenuMotion::Paper` context menus.

use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use lb::Uuid;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::style::home_crumb;
use workspace_rs::tab::{Destination, Place};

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
use crate::shell::ops::is_saved_share;
use crate::shell::prefs::{recents_bucket, relative_modified};

use super::empty_state;

const SECTION_H_FIRST: f32 = 24.0;
const SECTION_H_NEXT: f32 = 38.0;

pub fn show_recents(app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, queue: &mut Vec<Action>) {
    app.ensure_recents_cache();
    if app.session.ready().is_none() {
        return;
    }

    let docs = app.recents_cache.rows.clone();
    if docs.is_empty() {
        empty_state(ui, ds, "No recent documents");
        return;
    }

    let (selected_ids, cursor) = app
        .session
        .ready()
        .map(|r| (r.selected.clone(), r.cursor))
        .unwrap_or_default();

    let doc_h = ds.file.density.subtitle_height();
    let row_gap = ds.file.row_gap.pts();
    let mut items: Vec<RecentItem> = Vec::with_capacity(docs.len() + 8);
    let mut last_bucket = "";
    for (i, (_, _, modified, _, _)) in docs.iter().enumerate() {
        let bucket = recents_bucket(*modified);
        if bucket != last_bucket {
            let had_prior = !last_bucket.is_empty();
            items.push(RecentItem::Section {
                title: bucket,
                h: if had_prior { SECTION_H_NEXT } else { SECTION_H_FIRST },
            });
            last_bucket = bucket;
        }
        items.push(RecentItem::Doc { idx: i, h: doc_h });
    }
    let heights: Vec<f32> = items.iter().map(|it| it.h()).collect();
    let geom = RowGeom::from_heights_with_gap(&heights, row_gap);

    let pad = LIST_PAD.pts();
    let full_w = ui_width(ui);
    let view_h = remaining_height(ui).max(doc_h);
    let scroll_id = ui.make_persistent_id("shell_recents_scroll");

    ScrollView::vertical(&ds.cs, scroll_id)
        .extent(Extent::Fixed(view_h))
        .cross(full_w)
        .ground(ds.cs.neutral.canvas)
        .edges(Edge::Open, Edge::Open)
        .tail(true)
        .row(doc_h)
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

            let mut visible_doc_ids: Vec<Uuid> = Vec::new();
            for (i, item) in items.iter().enumerate() {
                let y0 = pad + geom.top(i);
                let y1 = y0 + item.h();
                if y1 < offset || y0 > view_bot {
                    continue;
                }
                if let RecentItem::Doc { idx, .. } = item {
                    visible_doc_ids.push(docs[*idx].0);
                }
            }
            let (saved_shares, eff_colors): (
                std::collections::HashMap<Uuid, bool>,
                std::collections::HashMap<Uuid, Option<lb::model::meta::FileColor>>,
            ) = app
                .session
                .ready()
                .map(|r| {
                    let me = r.workspace.account.username.as_str();
                    let files = r.workspace.files.read().unwrap();
                    let local = &app.settings.local_file_colors;
                    let mut shares = std::collections::HashMap::new();
                    let mut colors = std::collections::HashMap::new();
                    for id in &visible_doc_ids {
                        if let Some(f) = files.get_by_id(*id) {
                            shares.insert(*id, is_saved_share(f, files.get_by_id(f.parent), me));
                            colors.insert(*id, ds::effective_file_color(&*files, local, *id));
                        }
                    }
                    (shares, colors)
                })
                .unwrap_or_default();

            let any_menu = ds::is_any_popup_open(ui.ctx());
            for (i, item) in items.iter().enumerate() {
                let y0 = pad + geom.top(i);
                let y1 = y0 + item.h();
                if y1 < offset || y0 > view_bot {
                    continue;
                }
                let top = content_min.y + y0;
                match item {
                    RecentItem::Section { title, h } => {
                        paint_bucket_heading(ui, ds, title, text_left, top, *h, inner_w);
                    }
                    RecentItem::Doc { idx, h } => {
                        let (id, name, modified, crumbs, pinned) = &docs[*idx];
                        let selected = selected_ids.contains(id) || cursor == Some(*id);
                        let path = if crumbs.is_empty() { home_crumb() } else { crumbs.clone() };
                        let rel = relative_modified(*modified);
                        let rect = Rect::from_min_size(pos2(text_left, top), vec2(inner_w, *h));
                        let row_id = ui.make_persistent_id(("shell_recents_row", *id));
                        let menu_id = Id::unique(("shell_recents_menu", *id));
                        let menu_open = ds::is_popup_open(ui.ctx(), menu_id);

                        let state = if selected {
                            FileRowState::SelectedUnfocused
                        } else if menu_open {
                            FileRowState::ContextTarget
                        } else {
                            FileRowState::Rest
                        };

                        let row_ds = ds.with_file_color(eff_colors.get(id).copied().flatten());
                        let icon = ds::file_icon_for(name, false, false);
                        let badge = app.session.ready().map_or(
                            workspace_rs::workspace::ThreadBadge::None,
                            |r| r.workspace.thread_badge(*id),
                        );
                        let mut fr = FileRow::new(&row_ds.cs, ds.el(), ds.file, icon, name)
                            .ground(SurfaceGround::Canvas)
                            .subtitle(&path)
                            .pinned(*pinned)
                            .thread_badge(badge)
                            .state(state)
                            .hover_actions(&[phosphor::PUSH_PIN, phosphor::DOTS_THREE])
                            .suppress_hover(any_menu && !menu_open)
                            .id(row_id);
                        if !rel.is_empty() {
                            fr = fr.trailing_meta(&rel);
                        }
                        if *pinned {
                            fr = fr.hover_action_tint(0, ds.cs.warning().ink);
                        }

                        let out = fr.paint_at(ui, rect, rect.intersect(view_clip));

                        if let Some(act) = out.hover_action_clicked {
                            match act {
                                0 => queue.push(Action::TogglePin(*id)),
                                1 => {
                                    let trigger = out.hover_action_rect.unwrap_or(rect);
                                    let anchor = pos2(trigger.left(), trigger.bottom() + 4.0);
                                    ds::toggle_popup(ui.ctx(), menu_id, anchor, trigger);
                                }
                                _ => {}
                            }
                        } else if out.resp.clicked() && !out.resp.double_clicked() {
                            queue.push(Action::OpenFile(*id));
                        }
                        if out.resp.middle_clicked() {
                            queue.push(Action::OpenFileNewTab(*id));
                        }
                        if out.resp.secondary_clicked() {
                            let anchor = out
                                .resp
                                .interact_pointer_pos()
                                .unwrap_or_else(|| rect.center());
                            ds::open_popup(ui.ctx(), menu_id, anchor);
                        }

                        if ds::is_popup_open(ui.ctx(), menu_id) {
                            let saved_share = saved_shares.get(id).copied().unwrap_or(false);
                            let is_beta = app.is_beta();
                            let entries = build_recent_menu(*pinned, saved_share, is_beta);
                            if let Some(cmd) =
                                ds::show_popup_menu(ui.ctx(), ds, menu_id, 196.0, &entries)
                            {
                                match cmd {
                                    "open" => queue.push(Action::OpenFile(*id)),
                                    "open_tab" => queue.push(Action::OpenFileNewTab(*id)),
                                    "new_note" => queue.push(Action::CreateAt {
                                        folder: None,
                                        alongside: Some(*id),
                                        kind: crate::shell::action::CreateKind::Note,
                                    }),
                                    "new_thread" if is_beta => queue.push(Action::CreateAt {
                                        folder: None,
                                        alongside: Some(*id),
                                        kind: crate::shell::action::CreateKind::Thread,
                                    }),
                                    "rename" => queue.push(Action::OpenRename(*id)),
                                    "pin" => queue.push(Action::TogglePin(*id)),
                                    "move" => queue.push(Action::OpenMove(vec![*id])),
                                    "duplicate" => queue.push(Action::Duplicate(vec![*id])),
                                    "share" => queue.push(Action::OpenShare(*id)),
                                    "copy_link" => queue.push(Action::CopyLink(Place::new(
                                        Destination::File(*id),
                                    ))),
                                    "export" => queue.push(Action::Export(vec![*id])),
                                    "delete" => queue.push(Action::OpenDelete(vec![*id])),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        });
}

fn paint_bucket_heading(
    ui: &Ui, ds: &DesktopDs, title: &str, left: f32, top: f32, h: f32, max_w: f32,
) {
    let upper = title.to_ascii_uppercase();
    let sh = prepare_custom(
        ui.ctx(),
        &upper,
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

fn build_recent_menu(pinned: bool, saved_share: bool, is_beta: bool) -> Vec<MenuEntry> {
    let mut entries = vec![
        MenuEntry::item("open", Some(phosphor::ARROW_SQUARE_OUT), true, "Open", None),
        MenuEntry::item("open_tab", Some(phosphor::APP_WINDOW), false, "Open in New Tab", None),
        MenuEntry::Separator,
        MenuEntry::item("new_note", Some(phosphor::NOTE_PENCIL), true, "New Note", None),
    ];
    if is_beta {
        entries.push(MenuEntry::item("new_thread", Some(phosphor::CHATS), true, "New Thread", None));
    }
    entries.extend([
        MenuEntry::Separator,
        MenuEntry::item("rename", Some(phosphor::PENCIL), true, "Rename…", None),
        MenuEntry::item(
            "pin",
            Some(phosphor::PUSH_PIN),
            true,
            if pinned { "Unpin" } else { "Pin" },
            None,
        ),
        MenuEntry::item("move", Some(phosphor::FOLDERS), false, "Move…", None),
        MenuEntry::item("duplicate", Some(phosphor::COPY), false, "Duplicate", None),
        MenuEntry::Separator,
        MenuEntry::item("share", Some(phosphor::USERS), true, "Share…", None),
        MenuEntry::item("copy_link", Some(phosphor::LINK), false, "Copy Link", None),
        MenuEntry::item("export", Some(phosphor::DOWNLOAD_SIMPLE), false, "Export…", None),
        MenuEntry::Separator,
        if saved_share {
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

#[derive(Clone, Copy)]
enum RecentItem {
    Section { title: &'static str, h: f32 },
    Doc { idx: usize, h: f32 },
}

impl RecentItem {
    fn h(self) -> f32 {
        match self {
            Self::Section { h, .. } | Self::Doc { h, .. } => h,
        }
    }
}
