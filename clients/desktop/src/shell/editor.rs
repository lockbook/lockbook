//! Shell tab strip + collapsed `44pt` Mirror Rail + Workspace / Smart Views.

use egui::{Align, Layout, Rect, Ui, pos2, vec2};

use crate::components::ds::{
    DesktopDs,
    kit::space::{Space, vgap},
    kit::surface::hairline,
    kit::text::{Ink, TextRole, paint_role},
};
use crate::components::{LIST_PAD, Theme, claim, place_at, show_recents, show_shared};
use crate::settings::CollapsedSidebarStyle;

use super::ShellApp;
use super::action::{Action, WorkspaceSmartView};
use super::{sidebar, tabs};

pub fn show(
    app: &mut ShellApp, ui: &mut Ui, t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    tabs::show(app, ui, t, queue);

    // Workspace (and the empty landing page) must not paint `max_rect` under
    // the titleband — that fill would cover traffic lights / seam controls.
    let mut rest = ui.available_rect_before_wrap();

    // Collapsed 44pt Mirror Icon Rail sits flush-left below HEADER_H so macOS
    // traffic lights span cleanly above it without a vertical seam slicing them.
    let show_rail = !app.sidebar_open
        && !app.settings.zen_mode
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
                app.sidebar_focused = false;
            }
        }
    }

    // Model 1: Recents & Shared open as roomy editorial views in the workspace
    // while the sidebar file tree stays permanently anchored. Keep workspace
    // saves, background tasks, and file-cache events ticking even while a smart
    // view hides the active tab body.
    if let Some(view) = app.workspace_view {
        let failures = if let Some(ready) = app.session.ready_mut() {
            ready.workspace.sidebar_open = app.sidebar_open;
            let out = ready.workspace.tick(ui.ctx());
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
        show_smart_view(app, ui, ds, rest, view, queue);
        claim(ui, rest);
        return;
    }

    let sidebar_open = app.sidebar_open;
    let failures = {
        let Some(ready) = app.session.ready_mut() else {
            return;
        };

        ready.workspace.desktop_tab_policy = true;
        ready.workspace.empty_vault_welcome = true;
        ready.workspace.sidebar_open = sidebar_open;
        ready.workspace.trackpad_history_swipe = trackpad_history_swipe();
        // Workspace create-dest follows the open tab. Tree `cursor` is selection
        // only — a folder right-click must not retarget ⌘N / landing create.
        ready.workspace.focused_parent = ready.workspace.current_tab_id();

        let (out, _) =
            place_at(ui, rest, Layout::top_down(Align::Min), |ui| ready.workspace.show(ui));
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

/// Roomy centered workspace canvas for Recents & Shared (`Model 1`).
fn show_smart_view(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rest: Rect, view: WorkspaceSmartView,
    queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rest, 0.0, ds.cs.neutral.app_bg());

    let max_col = 740.0_f32;
    let h_pad = Space::S32.pts();
    let col_w = (rest.width() - h_pad * 2.0).clamp(240.0, max_col);
    let col_left = rest.center().x - col_w * 0.5;
    let col_rect = Rect::from_min_max(
        pos2(col_left, rest.top() + Space::S24.pts()),
        pos2(col_left + col_w, rest.bottom()),
    );

    let _ = place_at(ui, col_rect, Layout::top_down(Align::Min), |ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let pad = LIST_PAD.pts();
        let text_w = (col_w - pad * 2.0).max(120.0);

        // Editorial header band (`TextRole::Title` + `TextRole::Ui` secondary).
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, Space::S4.pts());
                paint_role(ui, &ds.cs, TextRole::Title, Ink::Primary, None, view.title(), text_w, 1);
                paint_role(
                    ui,
                    &ds.cs,
                    TextRole::Ui,
                    Ink::Secondary,
                    None,
                    view.subtitle(),
                    text_w,
                    2,
                );
            });
        });

        vgap(ui, Space::S16);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            hairline(ui, &ds.cs, text_w);
        });
        vgap(ui, Space::S8);

        let list_rect = ui.available_rect_before_wrap();
        let _ = place_at(ui, list_rect, Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(list_rect.size());
            ui.set_max_size(list_rect.size());
            match view {
                WorkspaceSmartView::Recents => show_recents(app, ui, ds, queue),
                WorkspaceSmartView::Shared => show_shared(app, ui, ds, queue),
            }
        });
    });
}

#[cfg(target_os = "macos")]
fn trackpad_history_swipe() -> bool {
    unsafe { objc2_app_kit::NSEvent::isSwipeTrackingFromScrollEventsEnabled() }
}

#[cfg(not(target_os = "macos"))]
fn trackpad_history_swipe() -> bool {
    true
}
