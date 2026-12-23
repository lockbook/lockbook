//! Modal sheets: delete, share, create, move, help, onboard.

use egui::{Area, Id, Order};
use lb::Uuid;
use workspace_rs::file_cache::{Change, FilesExt};

use crate::components::{
    Field, SheetFooterOpts, Space, Spacer, Theme, TypeRole, centered_sheet_origin,
    display_file_name, sheet_dim, sheet_footer, sheet_panel_fit, sheet_title_muted, shortcut_enter,
    shortcut_return,
};

use super::ShellApp;
use super::action::Action as A;
use super::action::{Action, Modal};
use super::ops::is_saved_share;
use super::settings;

/// True when `q` has been stable for 100ms and verify should run.
pub(crate) fn debounce_query(
    ctx: &egui::Context, due_key: Id, q_key: Id, q: &str, settled_for: &str,
) -> bool {
    let now = ctx.input(|i| i.time);
    if q.is_empty() || q.eq_ignore_ascii_case(settled_for) {
        ctx.data_mut(|d| {
            d.remove::<f64>(due_key);
            d.remove::<String>(q_key);
        });
        return false;
    }
    let scheduled_q = ctx.data(|d| d.get_temp::<String>(q_key));
    if scheduled_q.as_deref() != Some(q) {
        ctx.data_mut(|d| {
            d.insert_temp(due_key, now + 0.1);
            d.insert_temp(q_key, q.to_owned());
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(20));
        return false;
    }
    let due = ctx.data(|d| d.get_temp::<f64>(due_key)).unwrap_or(now);
    if now >= due {
        ctx.data_mut(|d| {
            d.remove::<f64>(due_key);
            d.remove::<String>(q_key);
        });
        true
    } else {
        ctx.request_repaint_after(std::time::Duration::from_millis(20));
        false
    }
}

/// Discriminant only — never clone modal text fields (in-place modal fields).
#[derive(Clone, Copy)]
enum ModalKind {
    Settings,
    Delete,
    Share,
    Create,
    Move,
    Rename,
    AcceptShare,
    DeclineShare,
    ImportParent,
    BackupKey,
}

pub fn show_modals(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    let kind = match &app.modal {
        None => return,
        Some(Modal::Settings { .. }) => ModalKind::Settings,
        Some(Modal::Delete { .. }) => ModalKind::Delete,
        Some(Modal::Share { .. }) => ModalKind::Share,
        Some(Modal::Create { .. }) => ModalKind::Create,
        Some(Modal::Move { .. }) => ModalKind::Move,
        Some(Modal::Rename { .. }) => ModalKind::Rename,
        Some(Modal::AcceptShare { .. }) => ModalKind::AcceptShare,
        Some(Modal::DeclineShare { .. }) => ModalKind::DeclineShare,
        Some(Modal::ImportParent { .. }) => ModalKind::ImportParent,
        Some(Modal::BackupKey(_)) => ModalKind::BackupKey,
    };

    match kind {
        ModalKind::Settings => {
            settings::show(app, ctx, t, queue);
        }
        ModalKind::Delete => {
            let ids = match &app.modal {
                Some(Modal::Delete { ids }) => ids.clone(),
                _ => return,
            };
            show_delete(app, ctx, t, queue, &ids);
        }
        ModalKind::Share => super::sheet_share::show_share(app, ctx, t, queue),
        ModalKind::Create => super::sheet_create::show_create(app, ctx, t, queue),
        ModalKind::Move => {
            let (ids, dest) = match &app.modal {
                Some(Modal::Move { ids, dest }) => (ids.clone(), *dest),
                _ => return,
            };
            super::sheet_folder::show_move(app, ctx, t, queue, &ids, dest, false);
        }
        ModalKind::Rename => show_rename(app, ctx, t, queue),
        ModalKind::AcceptShare => {
            let (id, name, dest) = match &app.modal {
                Some(Modal::AcceptShare { id, name, dest }) => (*id, name.clone(), *dest),
                _ => return,
            };
            super::sheet_folder::show_accept_share(app, ctx, t, queue, id, &name, dest);
        }
        ModalKind::DeclineShare => {
            let (id, name) = match &app.modal {
                Some(Modal::DeclineShare { id, name }) => (*id, name.clone()),
                _ => return,
            };
            super::sheet_folder::show_decline_share(ctx, t, queue, id, &name);
        }
        ModalKind::ImportParent => {
            let (paths, dest, plan, planning) = match &app.modal {
                Some(Modal::ImportParent { paths, dest, plan, planning, .. }) => {
                    (paths.clone(), *dest, plan.clone(), planning.is_some())
                }
                _ => return,
            };
            super::sheet_folder::show_import_parent(
                app,
                ctx,
                t,
                queue,
                &paths,
                dest,
                plan.as_ref(),
                planning,
            );
        }
        ModalKind::BackupKey => super::sheet_backup_key::show_backup_key(app, ctx, t, queue),
    }
}

pub(crate) fn file_name(app: &ShellApp, id: Uuid) -> String {
    app.session
        .ready()
        .and_then(|r| {
            r.workspace
                .files
                .read()
                .unwrap()
                .get_by_id(id)
                .map(|f| display_file_name(&f.name).to_owned())
        })
        .unwrap_or_else(|| "item".into())
}

fn show_delete(
    app: &ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>, ids: &[Uuid],
) {
    // Expand state lives in temp memory (keyed by selection) so folders can
    // open without a Modal field / Action for every click.
    let exp_id = Id::unique("shell_delete_expanded").with(ids);
    let mut expanded: std::collections::HashSet<Uuid> =
        ctx.data(|d| d.get_temp(exp_id)).unwrap_or_default();

    let parts = delete_parts(app, ids);
    let remove_only = parts.owned.is_empty() && !parts.shares.is_empty();
    let all_archived = !parts.owned_ids.is_empty()
        && app.session.ready().is_some_and(|r| {
            let files = r.workspace.files.read().unwrap();
            parts
                .owned_ids
                .iter()
                .all(|id| app.is_effectively_archived(&*files, *id))
        });

    let layer = egui::LayerId::new(Order::Foreground, Id::unique("shell_delete"));
    if sheet_dim(ctx, Id::unique("shell_delete_dim"), layer) {
        queue.push(A::CloseModal);
    }

    let panel_w = if remove_only { 320.0 } else { 420.0 };
    let outer_w = panel_w + Space::Md.pts() * 2.0;
    let has_folder_tree = !parts.owned_ids.is_empty()
        && app.session.ready().is_some_and(|r| {
            let files = r.workspace.files.read().unwrap();
            parts
                .owned_ids
                .iter()
                .any(|id| files.get_by_id(*id).is_some_and(|f| f.is_folder()))
        });
    let est_h = if has_folder_tree { 310.0 } else { 180.0 };
    let origin = centered_sheet_origin(ctx.content_rect(), outer_w, est_h);
    Area::new(Id::unique("shell_delete"))
        .order(Order::Foreground)
        .fixed_pos(origin)
        .fade_in(false)
        .show(ctx, |ui| {
            sheet_panel_fit(ui, t, panel_w, |ui| {
                // Pure confirm: optional folder tree + item list + copy + calm footer.
                // Share links: Remove (not Delete) — opposite of Save to your files.
                let title = if remove_only { "Remove" } else { "Delete permanently" };
                if sheet_title_muted(ui, t, title) {
                    queue.push(A::CloseModal);
                }
                ui.add(Spacer::new(Space::Md));
                let showed_tree = !parts.owned_ids.is_empty()
                    && super::tree::show_delete_tree(app, ui, t, &parts.owned_ids, &mut expanded);
                if showed_tree {
                    ui.add(Spacer::new(Space::Md));
                } else if parts.owned_names.len() > 1 {
                    paint_delete_item_list(ui, t, &parts.owned_names);
                    ui.add(Spacer::new(Space::Sm));
                }
                paint_delete_parts(ui, t, &parts);
                let change = Change::Delete { ids: ids.to_vec() };
                super::sheet_links::show_link_plan(app, ui, t, queue, &change);
                ui.add(Spacer::new(Space::Md));
                if remove_only {
                    let foot = sheet_footer(
                        ui,
                        t,
                        "Remove",
                        SheetFooterOpts::default()
                            .danger(false)
                            .divider(false)
                            .primary_shortcut(shortcut_return()),
                    );
                    if foot.cancel {
                        queue.push(A::CloseModal);
                    }
                    if foot.primary {
                        queue.push(A::ConfirmDelete);
                    }
                } else {
                    // Calm Delete footer: Cancel on left, Archive / Keep in Archive off-ramp + Delete permanently on right.
                    use crate::components::{Button, control_height, ui_width};
                    let row_w = ui_width(ui);
                    let row_h = control_height();
                    ui.horizontal(|ui| {
                        ui.set_min_height(row_h);
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                        let cancel = Button::quiet(t, "Cancel").height(row_h).show(ui);
                        if cancel.clicked() {
                            queue.push(A::CloseModal);
                        }
                        let right_w = (row_w - cancel.rect.width() - Space::Sm.pts()).max(180.0);
                        ui.add(Spacer::new(Space::Sm).fill_cross(row_h));
                        ui.allocate_ui_with_layout(
                            egui::vec2(right_w, row_h),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                                if Button::primary(t, "Delete permanently")
                                    .danger()
                                    .shortcut(shortcut_return())
                                    .height(row_h)
                                    .show(ui)
                                    .clicked()
                                {
                                    queue.push(A::ConfirmDelete);
                                }
                                ui.add(Spacer::new(Space::Sm).fill_cross(row_h));
                                let offramp_lbl =
                                    if all_archived { "Keep in Archive" } else { "Archive" };
                                if Button::secondary(t, offramp_lbl)
                                    .height(row_h)
                                    .show(ui)
                                    .clicked()
                                {
                                    queue.push(A::CloseModal);
                                    if !all_archived {
                                        queue.push(A::ArchiveFiles(ids.to_vec()));
                                    }
                                }
                            },
                        );
                    });
                }
            });
        });

    ctx.data_mut(|d| d.insert_temp(exp_id, expanded));
}

fn paint_delete_item_list(ui: &mut egui::Ui, t: &Theme, names: &[String]) {
    use workspace_rs::widgets::GlyphonLabel;
    let max_shown = 5;
    let max_w = crate::components::ui_width(ui).max(1.0);
    let ink = t.neutral_fg();
    let muted = t.neutral_fg_secondary();
    let fs = TypeRole::Caption.size();
    let lh = TypeRole::Caption.line_height();
    for name in names.iter().take(max_shown) {
        let line = format!("• {name}");
        ui.add(
            GlyphonLabel::new(&line, ink)
                .font_size(fs)
                .line_height(lh)
                .max_width(max_w),
        );
    }
    if names.len() > max_shown {
        let extra = names.len() - max_shown;
        let more = format!("and {extra} more");
        ui.add(
            GlyphonLabel::new(&more, muted)
                .font_size(fs)
                .line_height(lh)
                .max_width(max_w),
        );
    }
}

struct DeleteParts {
    owned_ids: Vec<Uuid>,
    owned_names: Vec<String>,
    owned: Vec<(String, bool)>,
    shares: Vec<(String, bool)>,
}

fn paint_delete_parts(ui: &mut egui::Ui, t: &Theme, parts: &DeleteParts) {
    let mixed = !parts.owned.is_empty() && !parts.shares.is_empty();
    if mixed {
        paint_delete_para(ui, t, &parts.owned);
        ui.add(Spacer::new(Space::Md));
        paint_delete_para(ui, t, &parts.shares);
    } else if !parts.owned.is_empty() {
        paint_delete_para(ui, t, &parts.owned);
    } else if !parts.shares.is_empty() {
        paint_delete_para(ui, t, &parts.shares);
    }
}

fn paint_delete_para(ui: &mut egui::Ui, t: &Theme, spans: &[(String, bool)]) {
    use workspace_rs::widgets::GlyphonLabel;
    if spans.is_empty() {
        return;
    }
    let ink = t.neutral_fg();
    let fs = TypeRole::Body.size();
    let lh = TypeRole::Body.line_height();
    let max_w = crate::components::ui_width(ui).max(1.0);
    let rich: Vec<(&str, bool)> = spans.iter().map(|(s, b)| (s.as_str(), *b)).collect();
    ui.add(
        GlyphonLabel::new_rich(rich, ink)
            .font_size(fs)
            .line_height(lh)
            .max_width(max_w),
    );
}

fn delete_parts(app: &ShellApp, ids: &[Uuid]) -> DeleteParts {
    let undo = "This cannot be undone.";
    let empty = DeleteParts {
        owned_ids: Vec::new(),
        owned_names: Vec::new(),
        owned: vec![(undo.into(), false)],
        shares: Vec::new(),
    };
    let Some(ready) = app.session.ready() else {
        return empty;
    };
    let me = ready.workspace.account.username.as_str();
    let files = ready.workspace.files.read().unwrap();

    // Folder covers its selected kids — same roots as the delete tree.
    let roots: Vec<Uuid> = ids
        .iter()
        .copied()
        .filter(|&id| {
            !ids.iter()
                .any(|&other| other != id && delete_is_strict_ancestor(&*files, other, id))
        })
        .collect();
    if roots.is_empty() {
        return empty;
    }

    let mut cascade = 0usize;
    let mut bytes = 0u64;
    let mut any_folder = false;
    let mut owned_ids = Vec::new();
    let mut names: Vec<String> = Vec::with_capacity(roots.len());
    let mut link_names: Vec<String> = Vec::new();
    for id in &roots {
        let Some(f) = files.get_by_id(*id) else {
            continue;
        };
        let shown = display_file_name(&f.name).to_owned();
        if is_saved_share(f, files.get_by_id(f.parent), me) {
            link_names.push(shown);
            continue;
        }
        let is_folder = f.is_folder();
        any_folder |= is_folder;
        cascade += 1 + files.descendents(*id).len();
        bytes += files.size_bytes_recursive.get(id).copied().unwrap_or(0);
        names.push(shown);
        owned_ids.push(*id);
    }

    let shares = if link_names.is_empty() { Vec::new() } else { delete_link_spans(&link_names) };
    if names.is_empty() {
        return DeleteParts { owned_ids, owned_names: Vec::new(), owned: Vec::new(), shares };
    }

    // Descendants only (excludes the folder row itself).
    let inside = cascade.saturating_sub(1);
    let size = delete_size_paren(bytes);
    let mut spans: Vec<(String, bool)> = Vec::new();

    match (names.len(), any_folder, cascade) {
        (1, false, _) => {
            if let Some(n) = names.first() {
                spans.push((n.clone(), true));
                spans.push((" will be removed from your vault".into(), false));
            } else {
                spans.push(("This file will be removed from your vault".into(), false));
            }
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
        (1, true, 1) => {
            if let Some(n) = names.first() {
                spans.push((n.clone(), true));
                spans.push((" will be removed from your vault".into(), false));
            } else {
                spans.push(("This empty folder will be removed from your vault".into(), false));
            }
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
        (1, true, _) => {
            if let Some(n) = names.first() {
                spans.push((n.clone(), true));
                spans.push((" and ".into(), false));
            } else {
                spans.push(("This folder and ".into(), false));
            }
            spans.push((delete_count_noun(inside, "item", "items"), true));
            spans.push((" in it will be removed from your vault".into(), false));
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
        // Few named roots, no cascade (docs and/or empty folders): list names.
        (n, _, c) if n <= 4 && c == names.len() && names.len() == n => {
            delete_push_name_list(&mut spans, &names);
            spans.push((" will be removed from your vault".into(), false));
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
        // Docs-only multi (too many to name): **3 files** …
        (_, false, n) => {
            spans.push((delete_count_noun(n, "file", "files"), true));
            spans.push((" will be removed from your vault".into(), false));
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
        // Multi with folder(s), no extra descendants.
        (_, true, n) if n == names.len() => {
            spans.push((delete_count_noun(n, "item", "items"), true));
            spans.push((" will be removed from your vault".into(), false));
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
        // Cascade: **8 items** will be removed from your vault, including folder contents.
        (_, true, n) => {
            spans.push((delete_count_noun(n, "item", "items"), true));
            spans.push((" will be removed from your vault, including folder contents".into(), false));
            if !size.is_empty() {
                spans.push((size.clone(), true));
            }
            spans.push((".".into(), false));
        }
    }

    let all_archived = !owned_ids.is_empty()
        && owned_ids
            .iter()
            .all(|id| app.is_effectively_archived(&*files, *id));
    if all_archived {
        spans.push((format!(" {undo}"), false));
    } else {
        spans.push((" Archive instead to keep it recoverable.".into(), false));
    }
    DeleteParts { owned_ids, owned_names: names, owned: spans, shares }
}

/// Removing an accepted share from Files — not a real delete.
fn delete_link_spans(names: &[String]) -> Vec<(String, bool)> {
    let mut spans = Vec::new();
    delete_push_name_list(&mut spans, names);
    spans.push((
        " will be removed from files. You'll still have access through Shared with me.".into(),
        false,
    ));
    spans
}

/// **a**, **b**, and **c** (share-style list, bold names).
fn delete_push_name_list(spans: &mut Vec<(String, bool)>, names: &[String]) {
    match names {
        [] => {}
        [one] => spans.push((one.clone(), true)),
        [a, b] => {
            spans.push((a.clone(), true));
            spans.push((" and ".into(), false));
            spans.push((b.clone(), true));
        }
        many => {
            for (i, n) in many.iter().enumerate() {
                if i > 0 {
                    if i + 1 == many.len() {
                        spans.push((", and ".into(), false));
                    } else {
                        spans.push((", ".into(), false));
                    }
                }
                spans.push((n.clone(), true));
            }
        }
    }
}

/// ` (12.4 MB)` when size is ≥ 1 MB; otherwise empty.
pub(crate) fn delete_size_paren(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!(" ({})", super::prefs::format_bytes(bytes))
    } else {
        String::new()
    }
}

pub(crate) fn delete_count_noun(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

pub(crate) fn delete_is_strict_ancestor(
    files: &impl FilesExt, ancestor: Uuid, descendant: Uuid,
) -> bool {
    let mut cur = files.get_by_id(descendant).map(|f| f.parent);
    while let Some(p) = cur {
        if p == ancestor {
            return true;
        }
        let Some(f) = files.get_by_id(p) else {
            break;
        };
        if f.id == f.parent {
            break;
        }
        cur = Some(f.parent);
    }
    false
}

fn show_rename(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    let layer = egui::LayerId::new(Order::Foreground, Id::unique("shell_rename"));
    if sheet_dim(ctx, Id::unique("shell_rename_dim"), layer) {
        queue.push(A::CloseModal);
    }
    // Must match Field::id("shell_rename_field") → host.with("edit").
    let edit_id = Id::unique("shell_rename_field").with("edit");
    let need_focus = ctx.data(|d| {
        d.get_temp::<bool>(Id::unique("shell_rename_need_focus"))
            .unwrap_or(false)
    });

    let (id, ext_owned) = match &app.modal {
        Some(Modal::Rename { id, ext, .. }) => (*id, ext.clone()),
        _ => return,
    };
    let ext = ext_owned.as_deref();

    let rename_origin = centered_sheet_origin(
        ctx.content_rect(),
        320.0 + Space::Md.pts() * 2.0,
        180.0,
    );
    Area::new(Id::unique("shell_rename"))
        .order(Order::Foreground)
        .fixed_pos(rename_origin)
        .fade_in(false)
        .show(ctx, |ui| {
            sheet_panel_fit(ui, t, 320.0, |ui| {
                if sheet_title_muted(ui, t, "Rename") {
                    queue.push(A::CloseModal);
                }
                ui.add(Spacer::new(Space::Md));
                // Stem editable in place on Modal::Rename.name (in-place modal fields).
                {
                    let Some(Modal::Rename { name, .. }) = &mut app.modal else {
                        return;
                    };
                    let mut field = Field::new(t, name)
                        .hint("Name")
                        .id(egui::Id::unique("shell_rename_field"))
                        .select_all_on_focus(true)
                        .request_focus(need_focus);
                    if let Some(e) = ext.filter(|e| !e.is_empty()) {
                        field = field.trailing_static(e);
                    }
                    let _ = field.show(ui);
                    if need_focus && ui.memory(|m| m.has_focus(edit_id)) {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(Id::unique("shell_rename_need_focus"), false);
                        });
                    }
                }
                // Snapshot name for validation only (not the Field buffer).
                let (name_snap, ext_snap) = match &app.modal {
                    Some(Modal::Rename { name, ext, .. }) => (name.clone(), ext.clone()),
                    _ => return,
                };
                let live =
                    super::apply::rename_live_status(app, id, &name_snap, ext_snap.as_deref());
                let can_commit = live.can_commit;
                let live_err = live.error;
                if let Some(err) = live_err.as_deref().filter(|e| !e.is_empty()) {
                    ui.add(Spacer::new(Space::Xs));
                    ui.label(TypeRole::Body.rich(err).color(t.danger()));
                }
                if can_commit {
                    let name =
                        super::apply::rename_join_name(name_snap.trim(), ext_snap.as_deref());
                    let change = Change::Rename { id, name };
                    super::sheet_links::show_link_plan(app, ui, t, queue, &change);
                }
                ui.add(Spacer::new(Space::Md));
                let foot = sheet_footer(
                    ui,
                    t,
                    "Rename",
                    SheetFooterOpts::default()
                        .primary_enabled(can_commit)
                        .divider(false)
                        .primary_shortcut(shortcut_enter()),
                );
                if foot.cancel {
                    queue.push(A::CloseModal);
                }
                if foot.primary {
                    queue.push(A::ConfirmRename);
                }
            });
        });
}

#[cfg(test)]
mod delete_link_copy_tests {
    use super::{delete_link_spans, delete_push_name_list};

    fn text(spans: &[(String, bool)]) -> String {
        spans.iter().map(|(s, _)| s.as_str()).collect()
    }

    #[test]
    fn single_link_is_not_permanent_delete() {
        let t = text(&delete_link_spans(&["Notes".into()]));
        assert_eq!(
            t,
            "Notes will be removed from files. You'll still have access through Shared with me."
        );
        assert!(!t.to_ascii_lowercase().contains("delete"));
        assert!(!t.contains("lose access"));
        assert!(!t.contains("cannot be undone"));
    }

    #[test]
    fn multiple_links_pluralize() {
        let t = text(&delete_link_spans(&["A".into(), "B".into()]));
        assert_eq!(
            t,
            "A and B will be removed from files. You'll still have access through Shared with me."
        );
        assert!(!t.to_ascii_lowercase().contains("delete"));
    }

    #[test]
    fn name_list_three() {
        let mut spans = Vec::new();
        delete_push_name_list(&mut spans, &["a".into(), "b".into(), "c".into()]);
        assert_eq!(text(&spans), "a, b, and c");
    }
}
