//! Shell attached tab strip + collapsed `44pt` Mirror Rail + Universal Object Bar
//! + Unified Folder / Recents / Shared / Archive / Search Tab or live Document Workspace.

use egui::{Align, Layout, Rect, Stroke, Ui, pos2, vec2};
use lb::Uuid;
use lb::model::access_info::UserAccessMode;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::tab::Destination;

use crate::components::domain::{folder_view, object_bar};
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, SurfaceGround, activated},
    kit::elements::paint_icon_centered,
    kit::text::{Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, Theme, ThemeExt, claim, phosphor, place_at};
use crate::settings::CollapsedSidebarStyle;

use super::ShellApp;
use super::action::{Action, Action as A};
use super::ws_compat::{self, BrowseMode};
use super::{sidebar, tabs};

/// Extra bottom clearance for toasts when an active `.thread` tab is open so
/// toasts float cleanly above the bottom composer dock instead of overlapping it.
const THREAD_COMPOSER_TOAST_CLEARANCE: f32 = 140.0;

pub fn show(
    app: &mut ShellApp, ui: &mut Ui, _t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    tabs::show(app, ui, ds, queue);

    // Workspace must not paint `max_rect` under the titleband — that fill would
    // cover traffic lights / seam controls.
    let mut rest = ui.available_rect_before_wrap();

    // Collapsed 44pt Mirror Icon Rail sits flush-left below HEADER_H so macOS
    // traffic lights span cleanly above it without a vertical seam slicing them.
    let show_rail = !app.sidebar_open
        && app.docked_sidebar_w <= 0.5
        && app.settings.collapsed_sidebar == CollapsedSidebarStyle::IconRail
        && rest.width() > sidebar::RAIL_WIDTH + 64.0;
    if show_rail {
        let rail_rect =
            Rect::from_min_max(rest.min, pos2(rest.left() + sidebar::RAIL_WIDTH, rest.bottom()));
        rest.min.x = rail_rect.right();
        sidebar::show_collapsed_rail(app, ui, ds, rail_rect, queue);
    }

    // Clicking into the workspace canvas relaxes sidebar focus → NeutralWash
    // (ignore presses over hover drawer / popups on higher egui layers).
    if ui.input(|i| i.pointer.primary_pressed()) {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            let occluded = ui
                .ctx()
                .layer_id_at(pos)
                .is_some_and(|top| top != ui.layer_id());
            if rest.contains(pos) && !occluded {
                app.blur_sidebar(ui.ctx());
            }
        }
    }

    // Inspect the current first-class tab destination and resolve its effective
    // hierarchical file/folder color (nearest colored ancestor wins; uncolored
    // and Recents/Shared smart views stay on the user's global theme accent).
    let active_dest = app
        .session
        .ready()
        .and_then(|r| r.workspace.current_dest().cloned());
    let active_target_id = app.session.ready().and_then(|r| {
        let files = r.workspace.files.read().unwrap();
        match active_dest.as_ref()? {
            Destination::File(id) | Destination::MindMap(id) => Some(*id),
            Destination::Search(st) if ws_compat::browse_mode_of(st) == BrowseMode::Folder => {
                let scope = ws_compat::folder_scope_of(st);
                if scope.is_empty() {
                    Some(files.root().id)
                } else {
                    files.by_path(scope).map(|f| f.id)
                }
            }
            _ => None,
        }
    });
    // If an inline Object Bar rename was open on a file/folder that is no longer
    // the active tab destination (e.g. user switched/closed tabs mid-rename),
    // commit and release focus immediately so it can never orphan and block input.
    if let Some(ren) = app.inline_rename.as_mut().filter(|r| !r.closing) {
        if active_target_id != Some(ren.id) {
            ui.memory_mut(|m| m.surrender_focus(super::InlineRenameState::edit_id(ren.id)));
            ren.closing = true;
            queue.push(A::CommitInlineRename);
        }
    }
    let active_color = app.session.ready().and_then(|r| {
        let files = r.workspace.files.read().unwrap();
        let id = active_target_id?;
        ds::effective_file_color(&*files, &app.settings.local_file_colors, id)
    });
    let content_ds = ds.with_file_color(active_color);
    app.command_palette.anchored_color = active_color;

    // Evaluated AFTER `object_bar::show` so clicking away from an active inline
    // rename directly into the workspace unlocks keys on the same frame.
    let overlay_open = |app: &ShellApp, ctx: &egui::Context| {
        app.modal.is_some()
            || app.command_palette.open
            || app.inline_rename_active()
            || app.folder_view.lightbox_file.is_some()
            || ds::is_any_popup_open(ctx)
    };
    let should_withhold_workspace_keys =
        |app: &ShellApp, ctx: &egui::Context| overlay_open(app, ctx) || app.sidebar_focused;

    // ── Case 1: Unified First-Class Folder / Recents / Shared / Archive / Mixed Search Tab ──
    if let Some(Destination::Search(search_state)) = active_dest {
        if let Some(ready) = app.session.ready_mut() {
            ready.workspace.sidebar_open = app.sidebar_open;
            ws_compat::begin_host_frame(&mut ready.workspace, ui.ctx());
        }

        let (browse, scope) = ws_compat::decode_browse_scope(&search_state.scope_path);
        let folder_id = app
            .session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                let root_id = files.root().id;
                if scope.is_empty() {
                    root_id
                } else {
                    files.by_path(scope).map(|f| f.id).unwrap_or(root_id)
                }
            })
            .unwrap_or_default();

        let (target, archived_folder_banner_id) = match browse {
            BrowseMode::Recents => (object_bar::ObjectBarTarget::Recents, None),
            BrowseMode::Shared => (
                object_bar::ObjectBarTarget::Shared {
                    by_me: app.folder_view.shared_dir == folder_view::SharedDirection::ByMe,
                },
                None,
            ),
            BrowseMode::Archive => {
                if scope.is_empty() {
                    (object_bar::ObjectBarTarget::Archive, None)
                } else {
                    let fid = app.session.ready().and_then(|r| {
                        let files = r.workspace.files.read().unwrap();
                        files.by_path(scope).map(|f| f.id)
                    });
                    match fid {
                        Some(id) => (object_bar::ObjectBarTarget::ArchiveFolder(id), Some(id)),
                        None => (object_bar::ObjectBarTarget::Archive, None),
                    }
                }
            }
            BrowseMode::Folder => (object_bar::ObjectBarTarget::File(folder_id), None),
        };

        let bar_rect = Rect::from_min_size(rest.min, vec2(rest.width(), object_bar::OBJECT_BAR_H));
        let mut body_rect = Rect::from_min_max(pos2(rest.left(), bar_rect.bottom()), rest.max);
        if let object_bar::ObjectBarTarget::File(fid) = target {
            app.last_folder_canvas_rect = Some((fid, body_rect));
        }

        let mut scopes = std::mem::take(&mut app.command_scopes);
        object_bar::show(app, ui, ds, &content_ds, bar_rect, target, &mut scopes, queue);
        app.command_scopes = scopes;

        if let Some(afid) = archived_folder_banner_id {
            if let Some(banner_h) =
                maybe_paint_archived_banner(app, ui, &content_ds, body_rect, afid, true, queue)
            {
                body_rect = Rect::from_min_max(
                    pos2(body_rect.left(), body_rect.top() + banner_h),
                    body_rect.max,
                );
            }
        }

        let saved_events =
            withhold_keyboard_events(ui.ctx(), should_withhold_workspace_keys(app, ui.ctx()));
        folder_view::show(app, ui, ds, &content_ds, body_rect, search_state, queue);
        restore_keyboard_events(ui.ctx(), saved_events);

        let failures = if let Some(ready) = app.session.ready_mut() {
            let out = ws_compat::end_host_frame(&mut ready.workspace, ui.ctx());
            if out.file_cache_updated {
                super::ops::note_files_changed(ready);
            }
            out.failure_messages
        } else {
            Vec::new()
        };
        for msg in failures {
            app.toasts.error(msg);
        }

        claim(ui, rest);
        return;
    }

    // ── Case 2: Document, Thread (Pretty Threads), Mind Map, LocalFile, or Empty Welcome ──
    let mut workspace_rect = rest;
    let mut force_read_only: Option<bool> = None;
    let mut is_thread_tab = false;
    if let Some(Destination::File(file_id) | Destination::MindMap(file_id)) = active_dest {
        let bar_rect = Rect::from_min_size(rest.min, vec2(rest.width(), object_bar::OBJECT_BAR_H));
        workspace_rect = Rect::from_min_max(pos2(rest.left(), bar_rect.bottom()), rest.max);
        let (is_doc, is_thread) = app
            .session
            .ready()
            .and_then(|r| {
                r.workspace
                    .files
                    .read()
                    .unwrap()
                    .get_by_id(file_id)
                    .map(|f| {
                        (
                            f.is_document(),
                            f.is_document()
                                && workspace_rs::show::DocType::from_name(&f.name)
                                    == workspace_rs::show::DocType::Thread,
                        )
                    })
            })
            .unwrap_or((false, false));
        is_thread_tab = is_thread;
        if is_doc {
            app.last_doc_canvas_rect = Some((file_id, workspace_rect));
        }
        let mut scopes = std::mem::take(&mut app.command_scopes);
        object_bar::show(
            app,
            ui,
            ds,
            &content_ds,
            bar_rect,
            object_bar::ObjectBarTarget::File(file_id),
            &mut scopes,
            queue,
        );
        app.command_scopes = scopes;

        if let Some(banner_h) = maybe_paint_archived_banner(
            app,
            ui,
            &content_ds,
            workspace_rect,
            file_id,
            false,
            queue,
        ) {
            workspace_rect = Rect::from_min_max(
                pos2(workspace_rect.left(), workspace_rect.top() + banner_h),
                workspace_rect.max,
            );
            force_read_only = Some(true);
        } else if let Some(ready) = app.session.ready() {
            let files = ready.workspace.files.read().unwrap();
            let ro = files.get_by_id(file_id).is_some()
                && files.access(file_id, &ready.workspace.account) == UserAccessMode::Read;
            force_read_only = Some(ro);
        }
    } else if let Some(Destination::LocalFile(ref local_path)) = active_dest {
        let bar_rect = Rect::from_min_size(rest.min, vec2(rest.width(), object_bar::OBJECT_BAR_H));
        workspace_rect = Rect::from_min_max(pos2(rest.left(), bar_rect.bottom()), rest.max);
        object_bar::show_local_file(ui, ds, bar_rect, local_path, queue);
    }

    if is_thread_tab
        || app
            .session
            .ready()
            .and_then(|r| r.workspace.current_tab())
            .is_some_and(|tab| tab.thread().is_some())
    {
        app.toast_bottom_clearance = THREAD_COMPOSER_TOAST_CLEARANCE;
    }

    let sidebar_open = app.sidebar_open;
    let sidebar_focused = app.sidebar_focused;
    let has_overlay_open = overlay_open(app, ui.ctx());
    let prefer_in_app_local_files = app.settings.prefer_in_app_local_files;
    let withhold_doc_keys = should_withhold_workspace_keys(app, ui.ctx());
    let failures = {
        let Some(ready) = app.session.ready_mut() else {
            return;
        };

        if let Some(ro) = force_read_only {
            ws_compat::set_current_tab_read_only(&mut ready.workspace, ro);
        }

        ready.workspace.desktop_tab_policy = true;
        ready.workspace.empty_vault_welcome = true;
        ready.workspace.sidebar_open = sidebar_open;
        ready.workspace.prefer_in_app_local_files = prefer_in_app_local_files;
        ready.workspace.trackpad_history_swipe = trackpad_history_swipe();
        ready.workspace.focused_parent = ready.workspace.current_tab_id();

        let saved_events = withhold_keyboard_events(ui.ctx(), withhold_doc_keys);

        // Temporarily override workspace theme accent to match `content_ds`
        // (folder accent + DesktopDs readable `text_low()` ink), restoring the
        // user's global theme immediately after so global chrome stays on the
        // global accent.
        let saved_theme = push_editor_accent_theme(ui.ctx(), active_color, &content_ds);
        let focus_before_ws = has_overlay_open
            .then(|| ui.ctx().memory(|m| m.focused()))
            .flatten();
        let (out, _) = place_at(ui, workspace_rect, Layout::top_down(Align::Min), |ui| {
            ready.workspace.show(ui)
        });
        ui.ctx().set_lb_theme(saved_theme);

        // Prevent a newly loaded Markdown/Thread tab's first-frame `self.focus()` from
        // stealing keyboard focus away from an active overlay (modal, palette, inline rename,
        // or popup) or from a focused sidebar tree.
        if has_overlay_open {
            if let Some(tab) = ready.workspace.current_tab_mut() {
                if let Some(md) = tab.markdown_mut() {
                    md.surrender_focus(ui.ctx());
                } else if let Some(thread) = tab.thread_mut() {
                    let comp_id = egui::Id::unique(thread.composer.file_id).with("thread_composer");
                    ui.ctx().memory_mut(|m| m.surrender_focus(comp_id));
                }
            }
            if let Some(prev_id) = focus_before_ws {
                if ui.ctx().memory(|m| m.focused()) != Some(prev_id) {
                    ui.ctx().memory_mut(|m| m.request_focus(prev_id));
                }
            }
        } else if sidebar_focused {
            if let Some(tab) = ready.workspace.current_tab_mut() {
                if let Some(md) = tab.markdown_mut() {
                    md.surrender_focus(ui.ctx());
                } else if let Some(thread) = tab.thread_mut() {
                    let comp_id = egui::Id::unique(thread.composer.file_id).with("thread_composer");
                    ui.ctx().memory_mut(|m| m.surrender_focus(comp_id));
                }
            }
            ui.ctx()
                .memory_mut(|m| m.request_focus(ShellApp::sidebar_focus_id()));
        }

        restore_keyboard_events(ui.ctx(), saved_events);

        claim(ui, rest);

        if out.file_cache_updated {
            super::ops::note_files_changed(ready);
        }

        if let Some(Ok(file)) = out.file_created {
            if file.is_document() {
                ready.select_only(file.id);
                super::reveal_and_scroll(ready, file.id);
            }
        }

        if let Some(id) = out.selected_file {
            ready.select_only(id);
            super::reveal_and_scroll(ready, id);
        }

        if out.open_import {
            queue.push(Action::Import);
        }

        out.failure_messages
    };
    for msg in failures {
        app.toasts.error(msg);
    }
}

/// Temporarily override the workspace editor theme so its active accent ink
/// matches `content_ds.cs.accent().text_low()` (for both colored folders and
/// uncolored files using the global accent).
fn push_editor_accent_theme(
    ctx: &egui::Context, active_color: Option<lb::model::meta::FileColor>, content_ds: &DesktopDs,
) -> Theme {
    use workspace_rs::theme::palette_v2::{Mode, Palette};

    let saved = ctx.get_lb_theme();
    let mut themed = match active_color {
        Some(c) => saved.with_accent(ds::palette_from_file_color(c)),
        None => saved,
    };
    let is_ink = (content_ds.cs.custom_accent.is_none()
        && content_ds.cs.seed.accent == ds::kit::color::Accent::Ink)
        || matches!(themed.accent_hue, Palette::Black | Palette::White);
    if is_ink {
        themed.accent_hue = match themed.current {
            Mode::Light => Palette::Black,
            Mode::Dark => Palette::White,
        };
    }
    let unified = if is_ink {
        content_ds.cs.ink_accent.text_low()
    } else {
        content_ds.cs.accent().text_low()
    };
    match themed.current {
        Mode::Light => *themed.dim.get_color_mut(themed.accent_hue) = unified,
        Mode::Dark => *themed.bright.get_color_mut(themed.accent_hue) = unified,
    }
    ctx.set_lb_theme(themed);
    saved
}

fn withhold_keyboard_events(ctx: &egui::Context, active: bool) -> Vec<egui::Event> {
    if !active {
        return Vec::new();
    }
    ctx.input_mut(|i| {
        let mut kept = Vec::with_capacity(i.events.len());
        let mut withheld = Vec::new();
        for ev in i.events.drain(..) {
            match ev {
                egui::Event::Key { .. }
                | egui::Event::Text(_)
                | egui::Event::Paste(_)
                | egui::Event::Cut
                | egui::Event::Copy
                | egui::Event::Ime(_) => withheld.push(ev),
                other => kept.push(other),
            }
        }
        i.events = kept;
        withheld
    })
}

fn restore_keyboard_events(ctx: &egui::Context, saved: Vec<egui::Event>) {
    if !saved.is_empty() {
        ctx.input_mut(|i| i.events.extend(saved));
    }
}

#[cfg(target_os = "macos")]
fn trackpad_history_swipe() -> bool {
    unsafe { objc2_app_kit::NSEvent::isSwipeTrackingFromScrollEventsEnabled() }
}

#[cfg(not(target_os = "macos"))]
fn trackpad_history_swipe() -> bool {
    true
}

/// Calm top banner painted directly below the Object Bar when inspecting an
/// archived document or archived folder. Returns the height consumed (`None`
/// when `file_id` is not archived).
fn maybe_paint_archived_banner(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, bounds: Rect, file_id: Uuid, is_folder: bool,
    queue: &mut Vec<Action>,
) -> Option<f32> {
    let info = app.session.ready().and_then(|r| {
        let files = r.workspace.files.read().unwrap();
        if !app.is_effectively_archived(&*files, file_id) {
            return None;
        }
        let f = files.get_by_id(file_id)?;
        let root_id = files.root().id;
        let parent_path = folder_view::home_prefixed_parent_path(&*files, f.parent, root_id);
        let archived_anc = app
            .archived_ancestor(&*files, file_id)
            .and_then(|aid| files.get_by_id(aid).map(|a| (aid, a.name.clone())));
        Some((parent_path, archived_anc))
    })?;

    let (parent_path, archived_anc) = info;
    let banner_h = 40.0;
    let rect = Rect::from_min_size(bounds.min, vec2(bounds.width(), banner_h));
    let cy = rect.center().y;
    let pad_x = 14.0;
    let has_archived_anc = archived_anc.is_some();

    let (bg, border, icon_glyph, icon_ink) = if has_archived_anc {
        (
            ds.cs.warning().subtle_bg(),
            ds.cs.warning().border_subtle(),
            phosphor::WARNING,
            ds.cs.warning().text_low(),
        )
    } else {
        (
            ds.cs.neutral.subtle_bg(),
            ds.cs.neutral.border_subtle(),
            phosphor::ARCHIVE,
            ds.cs.neutral.text_low(),
        )
    };
    let ground = if has_archived_anc { SurfaceGround::Tinted } else { SurfaceGround::Chrome };

    ui.painter().rect_filled(rect, 0.0, bg);
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, border),
    );

    // Right-aligned action cluster laid out right-to-left so buttons never collide with text.
    let mut right_x = rect.right() - pad_x;
    let gap = 6.0;
    let btn_h = ButtonSize::Compact.height();

    let del_btn = Button::ghost(&ds.cs, "Delete permanently")
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(ground)
        .id(ui.make_persistent_id(("arch_banner_del", file_id)));
    let del_sz = del_btn.measure_size(ui);
    let del_r = Rect::from_center_size(pos2(right_x - del_sz.x * 0.5, cy), vec2(del_sz.x, btn_h));
    let del_resp = del_btn.show_in(ui, del_r);
    if activated(&del_resp) {
        queue.push(A::OpenDelete(vec![file_id]));
    }
    right_x = del_r.left() - gap;

    if let Some((anc_id, anc_name)) = archived_anc.as_ref() {
        let short_parent = if anc_name.chars().count() > 22 {
            let cut: String = anc_name.chars().take(21).collect();
            format!("Restore \"{cut}…\"")
        } else {
            format!("Restore \"{anc_name}\"")
        };
        let parent_btn = Button::secondary(&ds.cs, &short_parent)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(ground)
            .id(ui.make_persistent_id(("arch_banner_restore_parent", file_id)));
        let p_sz = parent_btn.measure_size(ui);
        let p_r = Rect::from_center_size(pos2(right_x - p_sz.x * 0.5, cy), vec2(p_sz.x, btn_h));
        let p_resp = parent_btn.show_in(ui, p_r);
        if activated(&p_resp) {
            queue.push(A::UnarchiveFiles(vec![*anc_id, file_id]));
        }
        right_x = p_r.left() - gap;

        let home_btn = Button::secondary(&ds.cs, "Restore to Home")
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(ground)
            .icon(phosphor::ARROW_COUNTER_CLOCKWISE)
            .id(ui.make_persistent_id(("arch_banner_restore_home", file_id)));
        let h_sz = home_btn.measure_size(ui);
        let h_r = Rect::from_center_size(pos2(right_x - h_sz.x * 0.5, cy), vec2(h_sz.x, btn_h));
        let h_resp = home_btn.show_in(ui, h_r);
        if activated(&h_resp) {
            queue.push(A::RestoreToHome(vec![file_id]));
        }
        right_x = h_r.left() - gap;
    } else {
        let lbl = if is_folder { "Restore folder" } else { "Restore" };
        let res_btn = Button::secondary(&ds.cs, lbl)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(ground)
            .icon(phosphor::ARROW_COUNTER_CLOCKWISE)
            .id(ui.make_persistent_id(("arch_banner_restore", file_id)));
        let r_sz = res_btn.measure_size(ui);
        let r_r = Rect::from_center_size(pos2(right_x - r_sz.x * 0.5, cy), vec2(r_sz.x, btn_h));
        let r_resp = res_btn.show_in(ui, r_r);
        if activated(&r_resp) {
            queue.push(A::UnarchiveFiles(vec![file_id]));
        }
        right_x = r_r.left() - gap;
    }

    right_x -= 6.0;

    // Left icon + calm explanation copy.
    let icon_x = rect.left() + pad_x + 7.0;
    paint_icon_centered(
        ui.painter(),
        pos2(icon_x, cy),
        icon_glyph,
        14.0,
        ds.el().icon_style,
        icon_ink,
    );
    let text_x = rect.left() + pad_x + 22.0;
    let text_w = (right_x - text_x).max(40.0);
    let msg = if let Some((_, anc_name)) = &archived_anc {
        format!("Parent folder \"{anc_name}\" is archived · Read-only")
    } else if is_folder {
        format!("Archived folder · Restores to {parent_path}")
    } else {
        format!("Archived · Restores to {parent_path}")
    };
    let text_ink = if has_archived_anc {
        ds.cs.warning().text_high()
    } else {
        ds.cs.neutral.text_low()
    };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &msg,
        12.0,
        16.0,
        Weight::Regular,
        text_ink,
        text_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, text_x, cy + m.ascender_h * 0.5);

    Some(banner_h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb::model::meta::FileColor;
    use workspace_rs::theme::palette_v2::Mode;

    #[test]
    fn editor_accent_theme_unifies_with_desktop_ds_text_low() {
        use crate::components::{ModePreference, set_mode_preference, set_theme_accent};
        use workspace_rs::theme::palette_v2::Palette;

        for (label, mode, pref) in [
            ("light", Mode::Light, ModePreference::Light),
            ("dark", Mode::Dark, ModePreference::Dark),
        ] {
            let ctx = egui::Context::default();
            set_mode_preference(&ctx, pref);
            ctx.set_lb_theme(Theme::default(mode));
            let base_ds = DesktopDs::resolve(&ctx);
            for color in ds::ALL_FILE_COLORS {
                let content_ds = base_ds.with_file_color(Some(color));
                let saved = push_editor_accent_theme(&ctx, Some(color), &content_ds);
                let active = ctx.get_lb_theme();
                assert_eq!(
                    active.accent(),
                    content_ds.cs.accent().text_low(),
                    "{label} {color:?} editor accent must match DesktopDs text_low()"
                );
                if color == FileColor::Foreground {
                    let expected_hue = match mode {
                        Mode::Light => Palette::Black,
                        Mode::Dark => Palette::White,
                    };
                    assert_eq!(active.accent_hue, expected_hue);
                    let lc_ink = ds::kit::color::apca_lc(active.accent(), active.neutral_bg());
                    let lc_bg = ds::kit::color::apca_lc(active.accent_bg(), active.neutral_bg());
                    assert!(
                        lc_ink >= 60.0 && lc_bg >= 60.0,
                        "{label} Ink accent must keep high contrast for links (Lc={lc_ink:.1}) and highlights (Lc={lc_bg:.1})"
                    );
                }
                ctx.set_lb_theme(saved);
                assert_eq!(ctx.get_lb_theme().accent_hue, saved.accent_hue);
            }

            // Also verify global Monochrome / Ink accent (Palette::Black or White) with no folder color.
            for raw_ink in [Palette::Black, Palette::White] {
                set_theme_accent(&ctx, raw_ink);
                ctx.set_lb_theme(Theme::default(mode).with_accent(raw_ink));
                let ink_ds = DesktopDs::resolve(&ctx);
                let saved = push_editor_accent_theme(&ctx, None, &ink_ds);
                let active = ctx.get_lb_theme();
                let lc_ink = ds::kit::color::apca_lc(active.accent(), active.neutral_bg());
                let lc_bg = ds::kit::color::apca_lc(active.accent_bg(), active.neutral_bg());
                assert!(
                    lc_ink >= 60.0 && lc_bg >= 60.0,
                    "{label} global {raw_ink:?} Ink must keep high contrast for links (Lc={lc_ink:.1}) and highlights (Lc={lc_bg:.1})"
                );
                ctx.set_lb_theme(saved);
            }
        }
    }
}
