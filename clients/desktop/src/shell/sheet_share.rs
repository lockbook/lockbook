use egui::{Align, Area, CornerRadius, Id, Layout, Order, Sense, Stroke, StrokeKind, Ui, UiBuilder, vec2};
use lb::Uuid;
use lb_ui::controls::value::chip as lb_chip;
use lb_ui::primitives::status::Tone as StatusTone;
use lb_ui::tokens::{TextRole, Weight};
use workspace_rs::file_cache::FilesExt;

use crate::components::ds::DesktopDs;
use crate::components::foundation::scroll_host::{Edge, Extent, ScrollView};
use crate::components::foundation::ui_host::show_chip;
use crate::components::{
    EqualCells, Field, PersonRow, PersonTone, SheetFooterOpts, Space, Spacer, Theme,
    centered_sheet_origin, person_row_height, phosphor, sheet_dim, sheet_footer, sheet_panel_fit,
    sheet_title_muted, shortcut_return, ui_width,
};

use super::ShellApp;
use super::action::Action as A;
use super::action::{Action, Modal, ShareLookup, ShareStaged};
use super::text_helpers::{WRAP_LINES, show_lb_rich, show_lb_text};
use lb::model::file::ShareMode;

pub(crate) fn is_invite_open(
    app: &ShellApp, ctx: &egui::Context, id: Uuid, query: &str, staged_empty: bool,
) -> bool {
    if !query.trim().is_empty() || !staged_empty {
        return true;
    }
    let invite_open_key = Id::unique(("shell_share_invite_open", id));
    if let Some(open) = ctx.data(|d| d.get_temp::<bool>(invite_open_key)) {
        return open;
    }
    let has_others = share_access_rows(app, id).iter().any(|r| !r.is_owner);
    !has_others
}

pub(crate) fn show_share(
    app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>,
) {
    // Drain background username checks (never block the UI thread on network).
    super::apply::share_poll_network(app, ctx);

    let id = match &app.modal {
        Some(Modal::Share { id, .. }) => *id,
        _ => return,
    };

    let subject = super::sheets::file_name(app, id);
    let layer = egui::LayerId::new(Order::Foreground, Id::unique("shell_share"));
    if sheet_dim(ctx, Id::unique("shell_share_dim"), layer) {
        queue.push(A::CloseModal);
    }

    // Copy-cheap / display snapshots — Field edits Modal::Share.query in place.
    let (mode_buf_init, lookup, lookup_for, err, staged_snap) = match &app.modal {
        Some(Modal::Share { mode, lookup, lookup_for, err, staged, .. }) => {
            (*mode, lookup.clone(), lookup_for.clone(), err.clone(), staged.clone())
        }
        _ => return,
    };
    let mut mode_buf = mode_buf_init;
    let staged = staged_snap;
    let edit_id = Id::unique("shell_share_field").with("edit");
    let need_focus = ctx.data(|d| {
        d.get_temp::<bool>(Id::unique("shell_share_need_focus"))
            .unwrap_or(false)
    });

    // Network verify only: 100ms quiet after a local miss. Known usernames are
    // stamped Found in share_query (instant). Staged tokens verify off-thread.
    let (q_before, q_for_debounce) = match &app.modal {
        Some(Modal::Share { query, .. }) => (query.clone(), query.trim().to_owned()),
        _ => return,
    };
    if super::sheets::debounce_query(
        ctx,
        Id::unique("shell_share_verify_due"),
        Id::unique("shell_share_verify_q"),
        &q_for_debounce,
        &lookup_for,
    ) {
        queue.push(A::ShareVerify);
    }

    let access = share_access_rows(app, id);
    let access_n = access.len();

    // Share if any staged Found, or a settled Found field token.
    let field_ok = !q_for_debounce.is_empty()
        && q_for_debounce == lookup_for
        && matches!(lookup, ShareLookup::Found);
    let staged_found = staged
        .iter()
        .filter(|s| matches!(s.lookup, ShareLookup::Found))
        .count();
    let staged_checking = staged
        .iter()
        .any(|s| matches!(s.lookup, ShareLookup::Checking));
    let can_share = (staged_found > 0 || field_ok) && !staged_checking;

    let share_names = share_summary_names(&staged, q_for_debounce.as_str(), &lookup, &lookup_for);
    let show_summary = !share_names.is_empty();

    // S4 Audit-First Access Card: default to auditing existing collaborators when
    // others already have access; expand the invite form on "+ Invite" (or immediately
    // when only the owner has access or usernames are staged/typed).
    let invite_open_key = Id::unique(("shell_share_invite_open", id));
    let has_others = access.iter().any(|r| !r.is_owner);
    let mut invite_open = ctx
        .data(|d| d.get_temp::<bool>(invite_open_key))
        .unwrap_or(!has_others);
    if !q_for_debounce.is_empty() || !staged.is_empty() {
        invite_open = true;
    }

    // Compact audit height when collapsed; generous list when expanded.
    let access_visible = (access_n.clamp(1, 5)) as f32;

    let share_origin =
        centered_sheet_origin(ctx.content_rect(), 380.0 + Space::Md.pts() * 2.0, 360.0);
    Area::new(Id::unique("shell_share"))
        .order(Order::Foreground)
        .fixed_pos(share_origin)
        .fade_in(false)
        .show(ctx, |ui| {
            sheet_panel_fit(ui, t, 380.0, |ui| {
                // Header: "People with access" + "+ Invite" toggle + close ×.
                use crate::components::{Button, control_height, ui_width};
                let head_w = ui_width(ui);
                let head_h = control_height();
                ui.horizontal(|ui| {
                    ui.set_min_height(head_h);
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    let title = if access_n > 1 {
                        format!("People with access ({access_n})")
                    } else {
                        "People with access".to_owned()
                    };
                    let lbl = show_lb_text(
                        ui,
                        TextRole::Heading,
                        Some(Weight::Regular),
                        &title,
                        t.neutral_fg(),
                        1,
                    );
                    let right_w = (head_w - lbl.rect.width() - Space::Sm.pts()).max(96.0);
                    ui.add(Spacer::new(Space::Sm).fill_cross(head_h));
                    ui.allocate_ui_with_layout(
                        egui::vec2(right_w, head_h),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(Space::Xs.pts(), 0.0);
                            if crate::components::icon_button(ui, t, phosphor::X, false, t.neutral_bg())
                                .clicked()
                            {
                                queue.push(A::CloseModal);
                            }
                            let toggle_label = if invite_open { "Hide invite" } else { "+ Invite" };
                            let btn = if invite_open {
                                Button::quiet(t, toggle_label).height(26.0).show(ui)
                            } else {
                                Button::secondary(t, toggle_label).height(26.0).show(ui)
                            };
                            if btn.clicked() {
                                invite_open = !invite_open;
                                if invite_open {
                                    ui.ctx().data_mut(|d| {
                                        d.insert_temp(Id::unique("shell_share_need_focus"), true);
                                    });
                                }
                            }
                        },
                    );
                });
                let _ = sheet_title_muted;

                // ── 1. Who already has access (audit first) ──────────────
                ui.add(Spacer::new(Space::Sm));
                let access_list_h = access_visible * person_row_height(ui, true);
                share_access_list(ui, Id::unique("shell_share_access"), access_list_h, |ui| {
                    if access.is_empty() {
                        show_lb_text(
                            ui,
                            TextRole::Body,
                            None,
                            "Only you have access.",
                            t.neutral_fg_secondary(),
                            WRAP_LINES,
                        );
                    } else {
                        for row in &access {
                            let status = if row.is_owner {
                                "Owner".to_owned()
                            } else if let Some(via) = &row.via {
                                format!("{} · Via {via}", row.mode_label())
                            } else {
                                row.mode_label().to_owned()
                            };
                            // Icon = permission role; inheritance stays in status (“Via …”).
                            let icon = if row.is_owner {
                                Some(phosphor::USER)
                            } else {
                                match row.mode {
                                    Some(ShareMode::Write) => Some(phosphor::PENCIL_CIRCLE),
                                    Some(ShareMode::Read) => Some(phosphor::EYE),
                                    None => Some(phosphor::USER),
                                }
                            };
                            let tone =
                                if row.is_owner { PersonTone::Ok } else { PersonTone::Neutral };
                            let mut person = PersonRow::new(t, &row.username)
                                .icon(icon)
                                .status(status)
                                .tone(tone);
                            let removable = !row.is_owner && row.via.is_none();
                            if removable {
                                person = person.trailing(
                                    phosphor::TRASH,
                                    format!("Stop sharing with {}", row.username),
                                );
                            }
                            if person.show(ui).trailing_clicked {
                                queue.push(A::ShareRemove(row.username.clone()));
                            }
                        }
                    }
                });

                if !invite_open {
                    ui.add(Spacer::new(Space::Md));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::secondary(t, "Done")
                            .height(control_height())
                            .show(ui)
                            .clicked()
                        {
                            queue.push(A::CloseModal);
                        }
                    });
                    return;
                }

                // ── 2. Add people (expanded via + Invite) ────────────────
                ui.add(Spacer::new(Space::Md));
                show_lb_text(ui, TextRole::Body, None, "Invite", t.neutral_fg_secondary(), 1);
                ui.add(Spacer::new(Space::Xs));
                // Lookup icon: keep last result while typing; mute until debounce
                // settles (avoids USER ↔ check/x flicker). Settled = full accent/danger.
                let field_dirty = !q_for_debounce.is_empty() && q_for_debounce != lookup_for;
                let (lead_icon, lead_ink) = match &lookup {
                    ShareLookup::Found => (
                        phosphor::USER_CHECK,
                        if field_dirty { t.neutral_fg_secondary() } else { t.accent() },
                    ),
                    ShareLookup::NotFound | ShareLookup::Error(_) => (
                        phosphor::X_CIRCLE,
                        if field_dirty { t.neutral_fg_secondary() } else { t.danger() },
                    ),
                    // Idle: empty / not yet verified. Checking is staged-only.
                    ShareLookup::Idle | ShareLookup::Checking => {
                        (phosphor::USER, t.neutral_fg_secondary())
                    }
                };

                // Ghost + Tab: shortest known prefix (from pre-edit debounce snap).
                let complete_full =
                    super::apply::share_shortest_prefix_match(app, q_for_debounce.as_str());
                let ghost_suffix = complete_full
                    .as_ref()
                    .and_then(|full| share_completion_ghost(q_for_debounce.as_str(), full));

                // Field edits Modal::Share.query in place (in-place modal fields).
                let query_changed = {
                    let Some(Modal::Share { query, .. }) = &mut app.modal else {
                        return;
                    };
                    let mut field = Field::new(t, query)
                        .hint("Username")
                        .leading(lead_icon)
                        .leading_ink(lead_ink)
                        .clearable(true)
                        .id(egui::Id::unique("shell_share_field"));
                    if let Some(suffix) = ghost_suffix {
                        field = field.completion_suffix(suffix);
                    }
                    if let Some(full) = complete_full {
                        field = field.completion_full(full);
                    }
                    let _ = field.show(ui);
                    if need_focus {
                        ui.memory_mut(|m| m.request_focus(edit_id));
                        if ui.memory(|m| m.has_focus(edit_id)) {
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(Id::unique("shell_share_need_focus"), false);
                            });
                        }
                    }
                    *query != q_before
                };
                // Comma-stage + local-known stamp (apply reads modal.query).
                if query_changed {
                    queue.push(A::ShareQuery);
                }

                // Staged batch: wrap spacing from EqualCells gap only (one plan).
                if !staged.is_empty() {
                    let ds = DesktopDs::resolve(ui.ctx());
                    ui.add(Spacer::new(Space::Xs));
                    let gap = EqualCells::gap_pts();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                        for s in &staged {
                            let tone = match &s.lookup {
                                ShareLookup::Found | ShareLookup::Idle => StatusTone::Neutral,
                                ShareLookup::NotFound | ShareLookup::Error(_) => StatusTone::Danger,
                                ShareLookup::Checking => StatusTone::Warning,
                            };
                            let props = lb_chip::Props::new(&s.username)
                                .tone(tone)
                                .dismissible(true);
                            let out = show_chip(
                                ui,
                                ui.make_persistent_id(("share_staged_chip", &s.username)),
                                &props,
                                &ds.cs,
                            );
                            if out.dismissed {
                                queue.push(A::ShareUnstage(s.username.clone()));
                            }
                        }
                    });
                }
                if let Some(e) = err.as_deref().filter(|e| !e.is_empty()) {
                    ui.add(Spacer::new(Space::Xs));
                    show_lb_text(ui, TextRole::Body, None, e, t.danger(), WRAP_LINES);
                }

                ui.add(Spacer::new(Space::Sm));
                show_lb_text(ui, TextRole::Body, None, "Access", t.neutral_fg_secondary(), 1);
                ui.add(Spacer::new(Space::Xs));
                let labels = ["Can edit", "Can view"];
                let ds = crate::components::ds::DesktopDs::resolve(ui.ctx());
                if crate::components::foundation::ui_host::show_segmented(
                    ui,
                    ui.make_persistent_id("share_access_seg"),
                    &labels,
                    &mut mode_buf,
                    true,
                    &ds.cs,
                )
                .changed()
                {
                    queue.push(A::ShareMode(mode_buf));
                }

                // Commit block (footer spacing): always Xl from Access; summary
                // when anyone is in the batch (stage or settled Found field);
                // Md groups copy with the footer.
                ui.add(Spacer::new(Space::Xl));
                if show_summary {
                    paint_share_summary(ui, t, &subject, &share_names, mode_buf == 0);
                    super::sheet_links::show_share_check(app, ui, t, id, &share_names);
                    ui.add(Spacer::new(Space::Md));
                }

                // ── Footer: Cancel + primary Share ───────────────────────
                // ⌘⏎ commits; plain ⏎ stages the field token (ShareStageField).
                let foot = sheet_footer(
                    ui,
                    t,
                    "Share",
                    SheetFooterOpts::default()
                        .divider(false)
                        .accent(true)
                        .primary_enabled(can_share)
                        .primary_shortcut(shortcut_return()),
                );
                if foot.cancel {
                    queue.push(A::CloseModal);
                }
                if foot.primary {
                    queue.push(A::ShareInvite);
                }
            });
        });
    ctx.data_mut(|d| d.insert_temp(invite_open_key, invite_open));
}

/// Ghost after the typed buffer: remainder of `full` once `query` is a
/// case-insensitive prefix. Empty query / exact match → no ghost.
fn share_completion_ghost(query: &str, full: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    let q_chars: Vec<char> = query.chars().collect();
    let f_chars: Vec<char> = full.chars().collect();
    if f_chars.len() <= q_chars.len() {
        return None;
    }
    let prefix_ok = q_chars
        .iter()
        .zip(f_chars.iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b));
    if !prefix_ok {
        return None;
    }
    Some(f_chars[q_chars.len()..].iter().collect())
}

/// Found usernames for the commit summary (stage + settled field token).
///
/// Field counts only when verify has settled on that exact text (`lookup_for`)
/// — not while typing with a stale Found from a previous name.
fn share_summary_names(
    staged: &[ShareStaged], field: &str, field_lookup: &ShareLookup, lookup_for: &str,
) -> Vec<String> {
    let mut names: Vec<String> = staged
        .iter()
        .filter(|s| matches!(s.lookup, ShareLookup::Found))
        .map(|s| s.username.clone())
        .collect();
    let field_settled =
        !field.is_empty() && field == lookup_for && matches!(field_lookup, ShareLookup::Found);
    if field_settled && !names.iter().any(|n| n.eq_ignore_ascii_case(field)) {
        names.push(field.to_owned());
    }
    names
}

/// **file** will be shared with **alice** and **bob** with **edit access**.
///
/// Body fg; bold on the variable bits (subject, people, access). Glyphon for
/// emoji-safe names — same stack as create/move summaries.
fn paint_share_summary(ui: &mut egui::Ui, t: &Theme, subject: &str, names: &[String], edit: bool) {
    let access = if edit { "edit access" } else { "view access" };
    let ink = t.neutral_fg();

    // (text, bold)
    let mut spans: Vec<(String, bool)> = Vec::new();
    spans.push((subject.to_owned(), true));
    spans.push((" will be shared with ".into(), false));

    match names {
        [] => {}
        [one] => spans.push((one.clone(), true)),
        [a, b] => {
            spans.push((a.clone(), true));
            spans.push((" and ".into(), false));
            spans.push((b.clone(), true));
        }
        many if many.len() <= 4 => {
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
        many => {
            spans.push((format!("{} people", many.len()), true));
        }
    }

    spans.push((" with ".into(), false));
    spans.push((access.into(), true));
    spans.push((".".into(), false));

    let rich: Vec<(&str, bool)> = spans.iter().map(|(s, b)| (s.as_str(), *b)).collect();
    show_lb_rich(ui, TextRole::Body, &rich, ink, WRAP_LINES);
}

#[derive(Clone, Debug)]
struct ShareAccessRow {
    username: String,
    mode: Option<ShareMode>,
    /// Folder path if access is only via an ancestor share.
    via: Option<String>,
    is_owner: bool,
}

impl ShareAccessRow {
    fn mode_label(&self) -> &'static str {
        match self.mode {
            Some(ShareMode::Write) => "Can edit",
            Some(ShareMode::Read) => "Can view",
            None if self.is_owner => "Owner",
            None => "Access",
        }
    }
}

/// Owner + direct shares on `id` + inherited shares from ancestor folders.
fn share_access_rows(app: &ShellApp, id: Uuid) -> Vec<ShareAccessRow> {
    let Some(ready) = app.session.ready() else {
        return Vec::new();
    };
    let files = ready.workspace.files.read().unwrap();
    let Some(file) = files.get_by_id(id) else {
        return Vec::new();
    };
    let me = ready
        .workspace
        .core
        .get_account()
        .map(|a| a.username.clone())
        .unwrap_or_default();

    let mut rows: Vec<ShareAccessRow> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    // Owner (shown as "you" when it's the signed-in account).
    let owner = file.owner.clone();
    seen.insert(owner.to_lowercase());
    rows.push(ShareAccessRow {
        username: if owner.eq_ignore_ascii_case(&me) { "you".into() } else { owner },
        mode: None,
        via: None,
        is_owner: true,
    });

    // Direct shares on this file.
    for s in &file.shares {
        let key = s.shared_with.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        rows.push(ShareAccessRow {
            username: s.shared_with.clone(),
            mode: Some(s.mode),
            via: None,
            is_owner: false,
        });
    }

    // Inherited: walk parents; first time we see a sharee wins as "via" that folder.
    let mut cur = if file.is_root() { None } else { Some(file.parent) };
    while let Some(pid) = cur {
        let Some(p) = files.get_by_id(pid) else {
            break;
        };
        let via_path = {
            let path = files.path(pid);
            if path.is_empty() || path == "/" {
                "/".to_owned()
            } else {
                let t = path.trim_matches('/');
                format!("/{t}/")
            }
        };
        for s in &p.shares {
            let key = s.shared_with.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            rows.push(ShareAccessRow {
                username: s.shared_with.clone(),
                mode: Some(s.mode),
                via: Some(via_path.clone()),
                is_owner: false,
            });
        }
        if p.is_root() {
            break;
        }
        cur = Some(p.parent);
    }

    // Owner → Can edit → Can view; alphabetical within each band.
    rows.sort_by(|a, b| {
        fn band(r: &ShareAccessRow) -> u8 {
            if r.is_owner {
                0
            } else {
                match r.mode {
                    Some(ShareMode::Write) => 1,
                    Some(ShareMode::Read) => 2,
                    None => 3,
                }
            }
        }
        band(a)
            .cmp(&band(b))
            .then_with(|| a.username.to_lowercase().cmp(&b.username.to_lowercase()))
    });
    rows
}

fn share_access_list<R>(
    ui: &mut Ui, id: Id, height: f32, add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let ds = DesktopDs::resolve(ui.ctx());
    let el = ds.el();
    let h = height.max(1.0);
    let w = ui_width(ui).max(1.0);
    let radius = el.corner.control_radius(32.0);
    let corners = CornerRadius::same(radius.round() as u8);
    let fill = ds.cs.neutral.canvas;

    ui.allocate_ui_with_layout(vec2(w, h), Layout::top_down(Align::Min), |ui| {
        ui.set_width(w);
        ui.set_height(h);
        ui.set_max_height(h);
        let (slot, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        ui.painter().rect_filled(slot, corners, fill);
        let inner = ui
            .scope_builder(UiBuilder::new().max_rect(slot), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                ScrollView::vertical(&ds.cs, id)
                    .extent(Extent::Fixed(h))
                    .cross(w)
                    .ground(fill)
                    .edges(Edge::Open, Edge::Open)
                    .tail(false)
                    .show(ui, |ui, _| {
                        ui.set_width(w);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        add_contents(ui)
                    })
                    .inner
            })
            .inner;
        ui.painter().rect_stroke(
            slot,
            corners,
            Stroke::new(1.0, ds.cs.neutral.border_subtle),
            StrokeKind::Inside,
        );
        inner
    })
    .inner
}
