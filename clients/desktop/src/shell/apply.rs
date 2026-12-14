//! Single admission door: `Action` → mutate session / workspace / modals.

pub(crate) use super::apply_account::poll_upgrade;
use super::apply_account::*;
pub(crate) use super::apply_onboard::onboard_poll_uname;
use super::apply_onboard::*;
use super::apply_share::*;
pub(crate) use super::apply_share::{share_poll_network, share_shortest_prefix_match};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;

use egui::Context;
use lb::Uuid;
use lb::model::file::File;
use lb::model::file_metadata::FileType;
use rfd::FileDialog;
use workspace_rs::file_cache::{Change, FileCache, FilesExt};
use workspace_rs::tab::{ContentState, Destination, Place, TabSaveContent};

use super::ShellApp;
use super::action::{
    Action as A, BackupKeyState, CreateKind, CreateLoc, Modal, OnboardLookup, OnboardStep,
    SettingsCat, ShareLookup, UpgradeStage,
};
use super::ops::{is_pinned, note_files_changed, refresh_pinned};
use super::prefs::AccountPanel;
use super::session::Ready;
use crate::components::{set_mode_preference, set_theme_accent, set_theme_family};
use tracing::instrument;

#[instrument(level = "trace", skip_all, fields(action = action.name()))]
pub fn apply(app: &mut ShellApp, ctx: &Context, action: A) {
    let _sample = lb::service::perf::Sample::new();
    match action {
        A::ToggleSidebar => {
            crate::components::ds::close_popup(ctx);
            app.sync_footer.popover_open = false;
            if app.settings.zen_mode {
                let _ = app.settings.write_zen_mode(false);
                app.sidebar_open = true;
            } else {
                app.sidebar_open = !app.sidebar_open;
            }
            if !app.sidebar_open {
                app.sidebar_hover.arm_require_reenter();
            } else {
                app.sidebar_hover.reset();
            }
            if let Some(r) = app.session.ready_mut() {
                r.workspace.sidebar_open = app.sidebar_open;
            }
            persist_zen(app);
        }
        A::SelectFile(id) => {
            if let Some(r) = app.session.ready_mut() {
                r.select_only(id);
            }
        }
        A::SetSelection(ids) => {
            if let Some(r) = app.session.ready_mut() {
                if ids.is_empty() {
                    r.clear_selection();
                } else {
                    r.selected = ids.iter().copied().collect();
                    r.cursor = ids.last().copied();
                    r.anchor = r.cursor;
                }
            }
        }
        A::ToggleSelect(id) => {
            if let Some(r) = app.session.ready_mut() {
                r.toggle_select(id);
            }
        }
        A::SelectRange(id) => {
            if let Some(r) = app.session.ready_mut() {
                r.select_range_to(id);
            }
        }
        A::ToggleExpand(id) => {
            if let Some(r) = app.session.ready_mut() {
                if !r.expanded.insert(id) {
                    r.expanded.remove(&id);
                }
            }
        }
        A::ExpandSubtree(id) => expand_or_collapse(app, id, true),
        A::CollapseSubtree(id) => expand_or_collapse(app, id, false),
        A::OpenFile(id) => {
            app.workspace_view = None;
            app.folder_view.record_opened(id);
            open_documents(app, ctx, &[id], false);
        }
        A::OpenFileNewTab(id) => {
            app.workspace_view = None;
            app.folder_view.record_opened(id);
            open_documents(app, ctx, &[id], true);
        }
        A::OpenFileAtRange { id, range, new_tab } => {
            app.workspace_view = None;
            app.folder_view.record_opened(id);
            if let Some(r) = app.session.ready_mut() {
                // Use `Fragment::Text` so it highlights the match without popping the
                // floating formatting menu, while honoring `open_in_new_tab` via `open_place`.
                r.workspace.open_place(
                    Place::at(
                        Destination::File(id),
                        Some(workspace_rs::tab::Fragment::Text(range)),
                    ),
                    true,
                    new_tab,
                );
                r.select_only(id);
                super::reveal_and_scroll(r, id);
            }
        }
        A::FollowVaultLink { id, heading, new_tab } => {
            app.workspace_view = None;
            app.folder_view.record_opened(id);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.open_link(id, heading, new_tab);
                r.select_only(id);
                super::reveal_and_scroll(r, id);
            }
        }
        A::OpenFolderNewTab(id) => {
            open_folder_in_tab(app, id, true);
        }
        A::NewFolderTab => {
            app.blur_sidebar(ctx);
            let root = app
                .session
                .ready()
                .map(|r| r.workspace.files.read().unwrap().root().id);
            if let Some(root_id) = root {
                open_folder_in_tab(app, root_id, true);
                app.folder_view.focus_search = true;
            }
        }
        A::OpenLink(url) => {
            app.workspace_view = None;
            app.incoming_link = Some(IncomingLink::Waiting(url));
            // actions apply after the editor draws, so the next frame opens it
            ctx.request_repaint();
        }
        A::NavBack => {
            if app.workspace_view.take().is_none() {
                nav_history(app, true);
            }
        }
        A::ToggleSidecar => {
            let history_doc = app.session.ready().and_then(|r| match r.workspace.current_dest() {
                Some(Destination::FileHistory { id, .. }) => Some(*id),
                _ => None,
            });
            if let Some(id) = history_doc {
                open_documents(app, ctx, &[id], false);
                app.comments.sidecar_open = true;
                app.comments.active_tab =
                    crate::components::domain::comments::SidecarTab::Outline;
            } else if app
                .session
                .ready()
                .and_then(|r| r.workspace.current_tab_markdown())
                .is_some()
            {
                app.comments.toggle_outline();
            }
        }
        A::ToggleSource => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.toggle_source();
            }
        }
        A::NavForward => {
            app.workspace_view = None;
            nav_history(app, false);
        }
        A::OpenDocuments { ids, new_tab } => {
            app.workspace_view = None;
            open_documents(app, ctx, &ids, new_tab);
        }
        A::SelectTab(i) => {
            app.workspace_view = None;
            app.blur_sidebar(ctx);
            if let Some(r) = app.session.ready_mut() {
                // Prefer by-index; if content is still loading, still force the slot.
                if !r.workspace.make_current(i) {
                    if let Some(slot) = r.workspace.tab_strip.get(i).cloned() {
                        // Force current even when promote missed a frame.
                        r.workspace.current_tab = Some(slot.id);
                        r.workspace.current_tab_changed = true;
                        r.workspace.ctx.request_repaint();
                    }
                }
                r.sync_selection_to_current_tab(true);
            }
        }
        A::CloseTab(i) => {
            surrender_folder_search_focus(ctx);
            if let Some(r) = app.session.ready_mut() {
                if i < r.workspace.tab_strip.len() {
                    r.workspace.close_tab(i);
                }
                sync_selection_after_tab_close(r);
            }
        }
        A::CloseOtherTabs(keep) => {
            surrender_folder_search_focus(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.close_other_tabs(keep);
                sync_selection_after_tab_close(r);
            }
        }
        A::CloseTabsToLeft(i) => {
            surrender_folder_search_focus(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.close_tabs_to_left(i);
                sync_selection_after_tab_close(r);
            }
        }
        A::CloseTabsToRight(i) => {
            surrender_folder_search_focus(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.close_tabs_to_right(i);
                sync_selection_after_tab_close(r);
            }
        }
        A::CloseAllTabs => {
            surrender_folder_search_focus(ctx);
            if let Some(r) = app.session.ready_mut() {
                while !r.workspace.tab_strip.is_empty() {
                    r.workspace.close_tab(0);
                }
                sync_selection_after_tab_close(r);
            }
        }
        A::ReopenClosedTab => {
            app.workspace_view = None;
            app.blur_sidebar(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.reopen_closed_tab();
                r.sync_selection_to_current_tab(true);
            }
        }
        A::ReorderTab { src, dst } => {
            if let Some(r) = app.session.ready_mut() {
                let n = r.workspace.tab_strip.len();
                if src >= n || dst > n || dst == src || dst == src + 1 {
                    // no-op
                } else {
                    let tab = r.workspace.tab_strip.remove(src);
                    let insert_at = if dst > src { dst - 1 } else { dst };
                    r.workspace
                        .tab_strip
                        .insert(insert_at.min(r.workspace.tab_strip.len()), tab);
                }
            }
        }
        A::OpenSettings => {
            app.modal = Some(Modal::Settings { cat: SettingsCat::Account });
            spawn_billing_refresh(app, ctx);
        }
        A::CloseModal => {
            if matches!(app.modal, Some(Modal::BackupKey(_))) {
                clear_backup_key_secrets(app, ctx);
            }
            if matches!(app.modal, Some(Modal::Settings { .. })) {
                app.close_account_panel();
                super::settings::clear_shortcuts_capture(ctx);
            }
            if matches!(app.modal, Some(Modal::Move { .. })) {
                super::sheet_folder::clear_fuzzy_palette_state(ctx, "shell_move_palette");
            }
            if matches!(app.modal, Some(Modal::AcceptShare { .. })) {
                super::sheet_folder::clear_fuzzy_palette_state(ctx, "shell_accept_palette");
            }
            app.modal = None;
        }
        A::SetSettingsCat(cat) => {
            super::settings::clear_shortcuts_capture(ctx);
            if let Some(Modal::Settings { cat: c }) = &mut app.modal {
                *c = cat;
            }
            if cat == SettingsCat::Account {
                spawn_billing_refresh(app, ctx);
            } else {
                app.close_account_panel();
            }
        }
        A::OpenDelete(ids) => {
            if !ids.is_empty() {
                app.modal = Some(Modal::Delete { ids });
            }
        }
        A::ConfirmDelete => {
            if let Some(Modal::Delete { ids }) = app.modal.take() {
                let mut all_deleted = Vec::new();
                let mut archived_deleted = Vec::new();
                let mut cleared_attachment_folders: Vec<Uuid> = Vec::new();
                let mut reset_archive_scope = false;
                if let Some(r) = app.session.ready_mut() {
                    let companions = {
                        let files = r.workspace.files.read().unwrap();
                        for &id in &ids {
                            all_deleted.push(id);
                            for desc in files.descendents(id) {
                                all_deleted.push(desc.id);
                            }
                        }
                        for &id in &all_deleted {
                            if app.settings.local_archived.contains(&id)
                                || files.get_by_id(id).is_some_and(|f| f.is_archived)
                            {
                                archived_deleted.push(id);
                            }
                        }
                        if let Some(Destination::Search(st)) = r.workspace.current_dest() {
                            if st.browse == workspace_rs::search::BrowseMode::Archive
                                && !st.scope_path.is_empty()
                            {
                                if let Some(scoped) = files.by_path(&st.scope_path) {
                                    if all_deleted.contains(&scoped.id) {
                                        reset_archive_scope = true;
                                    }
                                }
                            }
                        }
                        super::attachments::companion_folders_for_subtree(
                            &files,
                            &app.settings.local_attachment_folders,
                            &ids,
                        )
                    };
                    let mut delete_ids = ids.clone();
                    for (fid, _) in &companions {
                        if !delete_ids.contains(fid) {
                            delete_ids.push(*fid);
                        }
                        if !all_deleted.contains(fid) {
                            all_deleted.push(*fid);
                        }
                        cleared_attachment_folders.push(*fid);
                    }
                    r.workspace
                        .make_change(Change::Delete { ids: delete_ids }, false);
                    for id in &all_deleted {
                        r.selected.remove(id);
                        app.folder_view.archive_selected.remove(id);
                    }
                    if reset_archive_scope {
                        r.workspace.open_browse_tab(
                            workspace_rs::search::BrowseMode::Archive,
                            String::new(),
                            false,
                        );
                    }
                    r.files_epoch = r.files_epoch.wrapping_add(1);
                    r.sync_selection_to_current_tab(false);
                }
                let mut settings_changed = false;
                for &id in &all_deleted {
                    if app.settings.local_archived.remove(&id) {
                        settings_changed = true;
                    }
                    if app.settings.local_file_colors.remove(&id).is_some() {
                        settings_changed = true;
                    }
                }
                if settings_changed {
                    let _ = app.settings.to_file();
                }
                if let Some(sidecar) = &app.dev_sidecar {
                    for &id in &archived_deleted {
                        sidecar.send_overlay_update(
                            super::dev_sidecar::DevMetaOverlayUpdateRequest {
                                file_id: id,
                                color: Some(None),
                                is_archived: Some(false),
                                attachment_of: None,
                            },
                        );
                    }
                }
                if !cleared_attachment_folders.is_empty() {
                    let mut settings_changed = false;
                    for &fid in &cleared_attachment_folders {
                        if app.settings.local_attachment_folders.remove(&fid).is_some() {
                            settings_changed = true;
                        }
                    }
                    if settings_changed {
                        let _ = app.settings.to_file();
                        app.sync_attachment_folders_to_cache();
                    }
                    app.attachments_cache.clear();
                    app.comments.cache.clear();
                    if let Some(sidecar) = &app.dev_sidecar {
                        for fid in cleared_attachment_folders {
                            sidecar.send_overlay_update(
                                super::dev_sidecar::DevMetaOverlayUpdateRequest {
                                    file_id: fid,
                                    color: None,
                                    is_archived: None,
                                    attachment_of: Some(None),
                                },
                            );
                        }
                    }
                }
            }
        }
        A::ArchiveFiles(ids) => {
            if ids.is_empty() {
                return;
            }
            let summary = match ids.as_slice() {
                [one] => format!("Archived \"{}\"", super::sheets::file_name(app, *one)),
                many => format!("Archived {} items", many.len()),
            };
            let mut local_changed = false;
            let mut sidecar_ids: Vec<Uuid> = ids.clone();
            if let Some(r) = app.session.ready_mut() {
                let (root_id, companions) = {
                    let files = r.workspace.files.read().unwrap();
                    let comps = super::attachments::companion_folders_for_subtree(
                        &files,
                        &app.settings.local_attachment_folders,
                        &ids,
                    );
                    (files.root().id, comps)
                };
                for (fid, _) in companions {
                    if !sidecar_ids.contains(&fid) {
                        sidecar_ids.push(fid);
                    }
                }
                for &id in &sidecar_ids {
                    if id == root_id {
                        continue;
                    }
                    // Use native v3 metadata when available; fall back to local desktop
                    // archive set for legacy v1/v2 metas until the vault upgrades to v3.
                    match r.workspace.core.set_file_archived(&id, true) {
                        Ok(()) => {
                            r.workspace
                                .files
                                .write()
                                .unwrap()
                                .set_file_archived_cached(id, true);
                        }
                        Err(_) => {
                            if app.settings.local_archived.insert(id) {
                                local_changed = true;
                            }
                        }
                    }
                    r.selected.remove(&id);
                    let to_close: Vec<Uuid> = {
                        let files = r.workspace.files.read().unwrap();
                        let mut stack = vec![id];
                        let mut idx = 0;
                        while idx < stack.len() {
                            let cur = stack[idx];
                            idx += 1;
                            for child in files.contents(cur) {
                                if child.id != cur {
                                    stack.push(child.id);
                                }
                            }
                        }
                        stack
                    };
                    for target_id in to_close {
                        r.workspace.close_tabs_for_dest(target_id);
                    }
                }
                r.files_epoch = r.files_epoch.wrapping_add(1);
                r.sync_selection_to_current_tab(false);
            }
            if local_changed {
                let _ = app.settings.to_file();
            }
            if let Some(sidecar) = &app.dev_sidecar {
                for &id in &sidecar_ids {
                    sidecar.send_overlay_update(super::dev_sidecar::DevMetaOverlayUpdateRequest {
                        file_id: id,
                        color: None,
                        is_archived: Some(true),
                        attachment_of: None,
                    });
                }
            }
            app.toasts
                .info_action(summary, "Undo", A::UnarchiveFiles(ids));
        }
        A::UnarchiveFiles(ids) => {
            if ids.is_empty() {
                return;
            }
            let summary = match ids.as_slice() {
                [one] => format!("Restored \"{}\"", super::sheets::file_name(app, *one)),
                many => format!("Restored {} items", many.len()),
            };
            let mut local_changed = false;
            let mut sidecar_ids: Vec<Uuid> = ids.clone();
            if let Some(r) = app.session.ready_mut() {
                let companions = {
                    let files = r.workspace.files.read().unwrap();
                    super::attachments::companion_folders_for_subtree(
                        &files,
                        &app.settings.local_attachment_folders,
                        &ids,
                    )
                };
                for (fid, _) in companions {
                    if !sidecar_ids.contains(&fid) {
                        sidecar_ids.push(fid);
                    }
                }
                for &id in &sidecar_ids {
                    if r.workspace.core.set_file_archived(&id, false).is_ok() {
                        r.workspace
                            .files
                            .write()
                            .unwrap()
                            .set_file_archived_cached(id, false);
                    }
                    if app.settings.local_archived.remove(&id) {
                        local_changed = true;
                    }
                    app.folder_view.archive_selected.remove(&id);
                }
                // If we were browsing inside one of the restored folders in Archive mode,
                // transition cleanly to normal Folder View for that folder.
                let restored_scope_path = match r.workspace.current_dest() {
                    Some(Destination::Search(st))
                        if st.browse == workspace_rs::search::BrowseMode::Archive
                            && !st.scope_path.is_empty() =>
                    {
                        let files = r.workspace.files.read().unwrap();
                        files
                            .by_path(&st.scope_path)
                            .filter(|f| {
                                !super::is_effectively_archived_in(
                                    &*files,
                                    &app.settings.local_archived,
                                    f.id,
                                )
                            })
                            .map(|_| st.scope_path.clone())
                    }
                    _ => None,
                };
                if let Some(path) = restored_scope_path {
                    r.workspace.open_browse_tab(
                        workspace_rs::search::BrowseMode::Folder,
                        path,
                        false,
                    );
                }
                r.files_epoch = r.files_epoch.wrapping_add(1);
            }
            if local_changed {
                let _ = app.settings.to_file();
            }
            if let Some(sidecar) = &app.dev_sidecar {
                for &id in &sidecar_ids {
                    sidecar.send_overlay_update(super::dev_sidecar::DevMetaOverlayUpdateRequest {
                        file_id: id,
                        color: None,
                        is_archived: Some(false),
                        attachment_of: None,
                    });
                }
            }
            app.toasts.info(summary);
        }
        A::RestoreToHome(ids) => {
            if ids.is_empty() {
                return;
            }
            let summary = match ids.as_slice() {
                [one] => format!("Restored \"{}\" to Home", super::sheets::file_name(app, *one)),
                many => format!("Restored {} items to Home", many.len()),
            };
            let mut local_changed = false;
            if let Some(r) = app.session.ready_mut() {
                let (root_id, to_move) = {
                    let files = r.workspace.files.read().unwrap();
                    let root_id = files.root().id;
                    let to_move: Vec<Uuid> = ids
                        .iter()
                        .copied()
                        .filter(|&id| {
                            id != root_id
                                && files.get_by_id(id).is_some_and(|f| f.parent != root_id)
                        })
                        .collect();
                    (root_id, to_move)
                };
                if !to_move.is_empty() {
                    r.workspace
                        .make_change(Change::Move { ids: to_move, to: root_id }, false);
                }
                for &id in &ids {
                    if r.workspace.core.set_file_archived(&id, false).is_ok() {
                        r.workspace
                            .files
                            .write()
                            .unwrap()
                            .set_file_archived_cached(id, false);
                    }
                    if app.settings.local_archived.remove(&id) {
                        local_changed = true;
                    }
                    app.folder_view.archive_selected.remove(&id);
                }
                r.files_epoch = r.files_epoch.wrapping_add(1);
            }
            if local_changed {
                let _ = app.settings.to_file();
            }
            if let Some(sidecar) = &app.dev_sidecar {
                for &id in &ids {
                    sidecar.send_overlay_update(super::dev_sidecar::DevMetaOverlayUpdateRequest {
                        file_id: id,
                        color: None,
                        is_archived: Some(false),
                        attachment_of: None,
                    });
                }
            }
            app.toasts.info(summary);
        }
        A::OpenArchivedFolder(id) => {
            app.workspace_view = None;
            app.sidebar_focused = false;
            app.folder_view.reset_search_ui();
            if let Some(r) = app.session.ready_mut() {
                let path = {
                    let files = r.workspace.files.read().unwrap();
                    if id == files.root().id {
                        String::new()
                    } else {
                        files.path(id)
                    }
                };
                r.workspace.open_browse_tab(
                    workspace_rs::search::BrowseMode::Archive,
                    path,
                    false,
                );
            }
        }
        A::SetFileColor(ids, color) => {
            if ids.is_empty() {
                return;
            }
            let mut local_changed = false;
            if let Some(r) = app.session.ready_mut() {
                let root_id = r.workspace.files.read().unwrap().root().id;
                for &id in &ids {
                    if id == root_id {
                        continue;
                    }
                    // Persist natively on v3 metadata when available; fall back to local desktop
                    // storage on legacy v1/v2 metas until upgraded.
                    match r.workspace.core.set_file_color(&id, color) {
                        Ok(()) => {
                            if app.settings.local_file_colors.remove(&id).is_some() {
                                local_changed = true;
                            }
                            r.workspace.files.write().unwrap().set_file_color_cached(id, color);
                        }
                        Err(_) => match color {
                            Some(c) => {
                                if app.settings.local_file_colors.insert(id, c) != Some(c) {
                                    local_changed = true;
                                }
                            }
                            None => {
                                if app.settings.local_file_colors.remove(&id).is_some() {
                                    local_changed = true;
                                }
                            }
                        },
                    }
                }
                r.files_epoch = r.files_epoch.wrapping_add(1);
            }
            if local_changed {
                let _ = app.settings.to_file();
            }
            if let Some(sidecar) = &app.dev_sidecar {
                for &id in &ids {
                    sidecar.send_overlay_update(super::dev_sidecar::DevMetaOverlayUpdateRequest {
                        file_id: id,
                        color: Some(color),
                        is_archived: None,
                        attachment_of: None,
                    });
                }
            }
            ctx.request_repaint();
        }
        A::SetDevSidecarUrl(url) => {
            let normalized = url
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty());
            if app.settings.dev_sidecar_url != normalized {
                app.settings.dev_sidecar_url = normalized;
                let _ = app.settings.to_file();
                // Drop current worker so `tick_dev_sidecar` cleanly reconnects or stays off.
                app.dev_sidecar = None;
                app.presence.clear();
            }
            ctx.request_repaint();
        }
        A::OpenShare(id) => {
            if let Some(r) = app.session.ready_mut() {
                r.refresh_known_usernames();
            }
            app.modal = Some(Modal::Share {
                id,
                query: String::new(),
                mode: 0,
                staged: Vec::new(),
                lookup: ShareLookup::Idle,
                lookup_for: String::new(),
                err: None,
            });
            ctx.data_mut(|d| {
                d.remove::<bool>(super::sheet_links::share_linked_id());
                d.insert_temp(egui::Id::unique("shell_share_need_focus"), true);
                d.remove::<String>(share_verify_inflight_key());
                d.remove::<Vec<ShareNetDone>>(share_verify_done_key());
            });
        }
        A::ShareQuery => share_query(app, ctx),
        A::ShareMode(m) => {
            if let Some(Modal::Share { mode, .. }) = &mut app.modal {
                *mode = m;
            }
        }
        A::ShareVerify => share_verify(app, ctx),
        A::ShareStageField => share_stage_field(app, ctx),
        A::ShareUnstage(user) => {
            if let Some(Modal::Share { staged, err, .. }) = &mut app.modal {
                staged.retain(|s| !s.username.eq_ignore_ascii_case(&user));
                *err = None;
            }
        }
        A::ShareInvite => share_invite(app, ctx),
        A::ShareRemove(user) => share_remove(app, &user),
        A::OpenCreate { folder, alongside, is_folder } => {
            let kind = if is_folder { CreateKind::Folder } else { CreateKind::Note };
            instant_create(app, ctx, folder, alongside, kind);
        }
        A::CreateAt { folder, alongside, kind } => {
            instant_create(app, ctx, folder, alongside, kind);
        }
        A::CreateSetKind(kind) => {
            let (parent, dirty) = match &app.modal {
                Some(Modal::Create { parent, name_dirty, .. }) => (*parent, *name_dirty),
                _ => return,
            };
            let suggested =
                if dirty { None } else { Some(suggested_create_name(app, parent, kind)) };
            if let Some(Modal::Create { kind: k, name, error, .. }) = &mut app.modal {
                *k = kind;
                *error = None;
                if let Some(s) = suggested {
                    *name = s;
                }
            }
        }
        A::CreateSetLoc(loc) => {
            let (alongside, kind, dirty, chosen) = match &app.modal {
                Some(Modal::Create { alongside, kind, name_dirty, chosen, .. }) => {
                    (alongside.clone(), *kind, *name_dirty, *chosen)
                }
                _ => return,
            };
            let root = app
                .session
                .ready()
                .map(|r| r.workspace.files.read().unwrap().root().id);
            let parent = match loc {
                CreateLoc::Root => root,
                CreateLoc::Alongside => alongside.as_ref().map(|(id, _)| *id).or(root),
                CreateLoc::Custom => chosen.or(root),
            };
            let suggested =
                if dirty { None } else { Some(suggested_create_name(app, parent, kind)) };
            if let Some(Modal::Create { loc: l, parent: p, picking, name, error, .. }) =
                &mut app.modal
            {
                *l = loc;
                *p = parent;
                // Simple location pick collapses the advanced browser.
                if !matches!(loc, CreateLoc::Custom) {
                    *picking = false;
                }
                *error = None;
                if let Some(s) = suggested {
                    *name = s;
                }
            }
        }
        A::CreateSetPicking(on) => {
            if let Some(Modal::Create { picking, .. }) = &mut app.modal {
                *picking = on;
            }
        }
        A::CreatePickFolder(id) => {
            let (kind, dirty, root) = match &app.modal {
                Some(Modal::Create { kind, name_dirty, .. }) => {
                    let root = app
                        .session
                        .ready()
                        .map(|r| r.workspace.files.read().unwrap().root().id);
                    (*kind, *name_dirty, root)
                }
                _ => return,
            };
            let suggested =
                if dirty { None } else { Some(suggested_create_name(app, Some(id), kind)) };
            if let Some(Modal::Create { picking, parent, loc, chosen, name, error, .. }) =
                &mut app.modal
            {
                // Collapse the browser after a pick.
                *picking = false;
                *parent = Some(id);
                if root == Some(id) {
                    *loc = CreateLoc::Root;
                    *chosen = None;
                } else {
                    *loc = CreateLoc::Custom;
                    *chosen = Some(id);
                }
                *error = None;
                if let Some(s) = suggested {
                    *name = s;
                }
            }
        }
        A::ConfirmCreate => confirm_create(app),
        A::OpenMove(ids) => {
            if !ids.is_empty() {
                // Prefer a shared parent as the initial dest so the tree can
                // expand to where the selection currently lives (not always root).
                let dest = app.session.ready().map(|r| {
                    let files = r.workspace.files.read().unwrap();
                    let parents: Vec<Uuid> = ids
                        .iter()
                        .filter_map(|id| files.get_by_id(*id).map(|f| f.parent))
                        .collect();
                    let shared = parents
                        .first()
                        .copied()
                        .filter(|p| parents.iter().all(|q| q == p));
                    shared.unwrap_or_else(|| files.root().id)
                });
                // Fresh expand + scroll-to-selected for this move session.
                ctx.data_mut(|d| {
                    d.remove::<std::collections::HashSet<Uuid>>(egui::Id::unique((
                        "shell_folder_pick_exp",
                        "shell_move",
                    )));
                    d.remove::<bool>(super::tree::folder_tree_scroll_key("shell_move"));
                });
                app.modal = Some(Modal::Move { ids, dest });
            }
        }
        A::MoveSelect(id) => {
            if let Some(Modal::Move { dest, .. }) = &mut app.modal {
                *dest = Some(id);
            }
        }
        A::ConfirmMove => {
            if let Some(Modal::Move { ids, dest }) = app.modal.take() {
                if let (Some(d), Some(r)) = (dest, app.session.ready_mut()) {
                    let companions = {
                        let files = r.workspace.files.read().unwrap();
                        super::attachments::companion_folders_for_move(
                            &files,
                            &app.settings.local_attachment_folders,
                            &ids,
                            d,
                        )
                    };
                    let mut move_ids = ids;
                    move_ids.extend(companions);
                    let update = r.workspace.cfg.get_update_links();
                    r.workspace.make_change(Change::Move { ids: move_ids, to: d }, update);
                    r.expanded.insert(d);
                }
            }
        }
        A::MoveToNewFolder { ids, parent, name } => {
            app.modal = None;
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            if let Some(r) = app.session.ready_mut() {
                match r.workspace.core.create_file(trimmed, &parent, FileType::Folder) {
                    Ok(folder) => {
                        let companions = {
                            let files = r.workspace.files.read().unwrap();
                            super::attachments::companion_folders_for_move(
                                &files,
                                &app.settings.local_attachment_folders,
                                &ids,
                                folder.id,
                            )
                        };
                        let mut move_ids = ids;
                        move_ids.extend(companions);
                        let update = r.workspace.cfg.get_update_links();
                        r.workspace
                            .make_change(Change::Move { ids: move_ids, to: folder.id }, update);
                        r.expanded.insert(parent);
                        r.expanded.insert(folder.id);
                    }
                    Err(e) => {
                        app.toasts.error(format!("Couldn’t create folder: {e}"));
                    }
                }
            }
        }
        A::OpenRename(id) => {
            let (stem, ext) = app
                .session
                .ready()
                .and_then(|r| {
                    r.workspace
                        .files
                        .read()
                        .unwrap()
                        .get_by_id(id)
                        .map(|f| rename_split_stem_ext(&f.name, f.is_folder()))
                })
                .unwrap_or_else(|| (String::new(), None));
            let is_active_in_object_bar = app.session.ready().is_some_and(|r| {
                if r.workspace.current_tab_id() == Some(id) {
                    return true;
                }
                if let Some(Destination::Search(st)) = r.workspace.current_dest() {
                    if st.browse == workspace_rs::search::BrowseMode::Folder
                        && !st.scope_path.is_empty()
                    {
                        let files = r.workspace.files.read().unwrap();
                        return files.by_path(&st.scope_path).is_some_and(|f| f.id == id);
                    }
                }
                false
            });
            // Drop markdown focus so the rename field can claim keys cleanly.
            if let Some(r) = app.session.ready_mut() {
                if let Some(md) = r.workspace.current_tab_markdown_mut() {
                    md.surrender_focus(ctx);
                }
            }
            if is_active_in_object_bar {
                // R1: Direct inline edit right in the Universal Object Bar leaf crumb.
                app.inline_rename = Some(super::InlineRenameState {
                    id,
                    stem,
                    ext,
                    need_focus: true,
                    from_create: false,
                    closing: false,
                });
            } else {
                app.modal = Some(Modal::Rename { id, name: stem, ext });
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique("shell_rename_need_focus"), true));
            }
        }
        A::CommitInlineRename => {
            if let Some(ren) = app.inline_rename.take() {
                ctx.memory_mut(|m| m.surrender_focus(super::InlineRenameState::edit_id(ren.id)));
                commit_rename(app, ctx, ren.id, &ren.stem, ren.ext.as_deref(), ren.from_create);
            }
        }
        A::CancelInlineRename => {
            if let Some(ren) = app.inline_rename.take() {
                ctx.memory_mut(|m| m.surrender_focus(super::InlineRenameState::edit_id(ren.id)));
            }
        }
        A::ConfirmRename => {
            if let Some(Modal::Rename { id, name, ext }) = app.modal.take() {
                commit_rename(app, ctx, id, &name, ext.as_deref(), false);
            }
        }
        A::UndoLastRename => {
            undo_last_rename(app);
        }
        A::OpenAcceptShare { id, name } => {
            let dest = app
                .session
                .ready()
                .map(|r| r.workspace.files.read().unwrap().root().id);
            ctx.data_mut(|d| {
                d.remove::<std::collections::HashSet<Uuid>>(egui::Id::unique((
                    "shell_folder_pick_exp",
                    "shell_accept",
                )));
                d.remove::<bool>(super::tree::folder_tree_scroll_key("shell_accept"));
            });
            app.modal = Some(Modal::AcceptShare { id, name, dest });
        }
        A::MarkSharesSeen => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.mark_shares_seen();
            }
        }
        A::AcceptShareDest(id) => {
            if let Some(Modal::AcceptShare { dest, .. }) = &mut app.modal {
                *dest = Some(id);
            }
        }
        A::ConfirmAcceptShare => {
            if let Some(Modal::AcceptShare { id, name, dest }) = app.modal.take() {
                if let (Some(parent), Some(r)) = (dest, app.session.ready_mut()) {
                    match r.workspace.core.create_file(
                        &name,
                        &parent,
                        FileType::Link { target: id },
                    ) {
                        Ok(_) => {
                            r.expanded.insert(parent);
                        }
                        Err(e) => {
                            app.toasts.error(format!("Couldn’t accept share: {e}"));
                        }
                    }
                }
            }
        }
        A::AcceptShareToNewFolder { id, share_name, parent, folder_name } => {
            app.modal = None;
            let trimmed = folder_name.trim();
            if trimmed.is_empty() {
                return;
            }
            if let Some(r) = app.session.ready_mut() {
                match r.workspace.core.create_file(trimmed, &parent, FileType::Folder) {
                    Ok(folder) => match r.workspace.core.create_file(
                        &share_name,
                        &folder.id,
                        FileType::Link { target: id },
                    ) {
                        Ok(_) => {
                            r.expanded.insert(parent);
                            r.expanded.insert(folder.id);
                        }
                        Err(e) => {
                            app.toasts.error(format!("Couldn’t accept share: {e}"));
                        }
                    },
                    Err(e) => {
                        app.toasts.error(format!("Couldn’t create folder: {e}"));
                    }
                }
            }
        }
        A::OpenDeclineShare { id, name } => {
            app.modal = Some(Modal::DeclineShare { id, name });
        }
        A::ConfirmDeclineShare(id) => {
            if let Some(r) = app.session.ready_mut() {
                match r.workspace.core.delete_pending_share(&id) {
                    Ok(()) => {
                        app.modal = None;
                    }
                    Err(e) => {
                        app.toasts.error(format!("Couldn’t decline share: {e}"));
                    }
                }
            }
        }
        A::OpenHelp => app.modal = Some(Modal::Settings { cat: SettingsCat::Shortcuts }),
        A::SetShortcut(cmd, chord) => {
            if chord == cmd.default_chord() {
                app.settings.keymap.remove(&cmd);
            } else {
                app.settings.keymap.insert(cmd, chord);
            }
            let _ = app.settings.to_file();
        }
        A::ResetShortcut(cmd) => {
            app.settings.keymap.remove(&cmd);
            let _ = app.settings.to_file();
        }
        A::ResetAllShortcuts => {
            app.settings.keymap.clear();
            let _ = app.settings.to_file();
        }
        A::OnboardSetStep(step) => {
            let leaving_look = app
                .onboard
                .as_ref()
                .is_some_and(|s| s.step == OnboardStep::Look && step != OnboardStep::Look);
            if let Some(s) = &app.onboard {
                if s.busy && step != OnboardStep::ImportSyncing {
                    return;
                }
            }
            if leaving_look {
                super::apply_onboard::clear_look_preview(app, ctx);
            }
            if let Some(s) = &mut app.onboard {
                s.step = step;
                s.err = None;
                s.pending_cross_import = None;
                if step == OnboardStep::Create {
                    s.uname_lookup = OnboardLookup::Idle;
                    s.uname_lookup_for.clear();
                }
                let compact = s.import_compact;
                match step {
                    OnboardStep::Create => {
                        ctx.data_mut(|d| {
                            d.insert_temp(egui::Id::unique("onboard_uname_need_focus"), true);
                        });
                    }
                    OnboardStep::Import => {
                        onboard_import_focus(ctx, compact);
                    }
                    OnboardStep::Welcome | OnboardStep::ImportSyncing | OnboardStep::Look => {}
                }
            }
        }
        A::OnboardToggleCompact(compact) => {
            if let Some(s) = &mut app.onboard {
                s.import_compact = compact;
                s.err = None;
                s.pending_cross_import = None;
            }
            onboard_import_focus(ctx, compact);
        }
        A::OnboardVerifyUname => onboard_verify_uname(app, ctx),
        A::OnboardSubmit => onboard_submit(app, ctx),
        A::OnboardFinishLook => onboard_finish_look(app, ctx),
        A::OnboardRetryImportSync => onboard_retry_import_sync(app, ctx),
        A::OpenBackupKey => {
            app.modal = Some(Modal::BackupKey(BackupKeyState::default()));
        }
        A::BackupKeySetTab(tab) => {
            if let Some(Modal::BackupKey(s)) = &mut app.modal {
                s.tab = tab;
            }
        }
        A::BackupKeyRevealQr => {
            if let Some(Modal::BackupKey(s)) = &mut app.modal {
                s.qr_revealed = true;
                s.qr_ever_revealed = true;
            }
            spawn_account_qr(app, ctx);
        }
        A::BackupKeyHideQr => {
            if let Some(Modal::BackupKey(s)) = &mut app.modal {
                s.qr_revealed = false;
            }
        }
        A::BackupKeyCopyCompactKey => {
            if let Some(r) = app.session.ready() {
                if let Ok(key) = r.workspace.core.export_account_private_key() {
                    ctx.copy_text(key);
                    app.clipboard_clear_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
                    app.toasts.info("Key copied — clipboard clears in 60s.");
                    if let Some(Modal::BackupKey(s)) = &mut app.modal {
                        s.compact_key_copied = true;
                    }
                }
            }
        }
        A::BackupKeyRevealPhrase => {
            if let Some(Modal::BackupKey(s)) = &mut app.modal {
                s.phrase_revealed = true;
                s.phrase_ever_revealed = true;
            }
        }
        A::BackupKeyHidePhrase => {
            if let Some(Modal::BackupKey(s)) = &mut app.modal {
                s.phrase_revealed = false;
            }
        }
        A::BackupKeyCopyPhrase => {
            if let Some(r) = app.session.ready() {
                if let Ok(p) = r.workspace.core.export_account_phrase() {
                    ctx.copy_text(p);
                    app.clipboard_clear_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
                    app.toasts.info("Phrase copied — clipboard clears in 60s.");
                    if let Some(Modal::BackupKey(s)) = &mut app.modal {
                        s.phrase_copied = true;
                    }
                }
            }
        }
        A::BackupKeyComplete => {
            let can_complete = matches!(&app.modal, Some(Modal::BackupKey(s)) if s.can_complete());
            if can_complete {
                if let Some(nudges) = &mut app.nudges {
                    nudges.complete();
                }
                clear_backup_key_secrets(app, ctx);
                app.modal = None;
            }
        }
        A::RequestSync => request_sync(app, ctx),
        A::TogglePin(id) => toggle_pins(app, &[id]),
        A::TogglePinMany(ids) => toggle_pins(app, &ids),
        A::MoveInto { ids, parent } => {
            if let Some(r) = app.session.ready_mut() {
                let ids: Vec<Uuid> = ids.into_iter().filter(|id| *id != parent).collect();
                let companions = {
                    let files = r.workspace.files.read().unwrap();
                    super::attachments::companion_folders_for_move(
                        &files,
                        &app.settings.local_attachment_folders,
                        &ids,
                        parent,
                    )
                };
                let mut move_ids = ids.clone();
                move_ids.extend(companions);
                let change = Change::Move { ids: move_ids, to: parent };
                // a drop that touches links asks first, in the move sheet
                if !r.workspace.link_plan(&change).is_empty() {
                    ctx.data_mut(|d| {
                        d.remove::<std::collections::HashSet<Uuid>>(egui::Id::unique((
                            "shell_folder_pick_exp",
                            "shell_move",
                        )));
                        d.remove::<bool>(super::tree::folder_tree_scroll_key("shell_move"));
                    });
                    app.modal = Some(Modal::Move { ids, dest: Some(parent) });
                    return;
                }
                r.workspace.make_change(change, false);
                r.expanded.insert(parent);
            }
        }
        A::Duplicate(ids) => duplicate_files(app, &ids),
        A::Export(ids) => export_files(app, ctx, &ids),
        A::ExportPdf(id) => export_pdf(app, ctx, id),
        A::CopyLink(place) => {
            if let Some(r) = app.session.ready() {
                let core = &r.workspace.core;
                if let Some(url) = place.to_url_with(|id| core.get_file_link_url(id).ok()) {
                    ctx.copy_text(url);
                    app.toasts.info("Link copied");
                }
            }
        }
        A::RevealInFiles(id) => {
            app.workspace_view = None;
            app.sidebar_open = true;
            if app.settings.zen_mode {
                let _ = app.settings.write_zen_mode(false);
            }
            if let Some(r) = app.session.ready_mut() {
                r.workspace.sidebar_open = true;
                r.select_only(id);
                super::reveal_and_scroll(r, id);
            }
            app.focus_sidebar(ctx);
            persist_zen(app);
        }
        A::Import => import_pick(app, ctx),
        A::ImportPaths { paths, parent } => {
            start_import_tray(app, ctx, paths, Some(parent));
        }
        A::OpenImportParent { paths } => {
            start_import_tray(app, ctx, paths, None);
        }
        A::ImportTraySetReplace { path, replace } => {
            if let Some(super::ImportTrayState::Conflicts { replace: map, .. }) = &mut app.import_tray {
                map.insert(path, replace);
            }
        }
        A::ImportTrayConfirm => {
            if let Some(super::ImportTrayState::Conflicts { mut plan, replace, .. }) =
                app.import_tray.take()
            {
                for entry in &mut plan.plan.entries {
                    if matches!(entry.action, lb::service::import_export::Action::Replace(_)) {
                        let do_replace = replace.get(&entry.disk_path).copied().unwrap_or(false);
                        entry.skip = !do_replace;
                    }
                }
                let updated = plan.plan.summary();
                if updated.new + updated.changed == 0 {
                    app.toasts.info("Kept existing files — nothing imported.");
                } else {
                    import_plan(app, ctx, plan);
                }
            }
        }
        A::ImportTrayCancel => {
            app.import_tray = None;
        }
        A::ImportParentSelect(id) => {
            if let Some(Modal::ImportParent { dest, .. }) = &mut app.modal {
                *dest = Some(id);
            }
            replan_import(app, ctx);
        }
        A::ImportSkipKind(kind) => {
            if let Some(Modal::ImportParent { plan: Some(plan), .. }) = &mut app.modal {
                plan.toggle_kind(kind);
            }
        }
        A::ConfirmImportParent => {
            // Only a settled plan that writes something and fits the account confirms.
            let ready = matches!(
                &app.modal,
                Some(Modal::ImportParent { plan: Some(plan), planning: None, .. })
                    if plan.writes() > 0 && plan.over_cap().is_none()
            );
            if ready {
                if let Some(Modal::ImportParent { plan: Some(plan), .. }) = app.modal.take() {
                    import_plan(app, ctx, plan);
                }
            }
        }
        A::ImportUpgrade => {
            // Held until the account is premium, then offered again with nothing left out.
            if let Some(Modal::ImportParent { paths, dest: Some(dest), plan, .. }) =
                app.modal.take()
            {
                let cap = plan.and_then(|p| p.room).map_or(0, |r| r.cap);
                app.import_after_upgrade = Some((paths, dest, cap));
            }
            apply(app, ctx, A::OpenUpgrade);
        }
        A::ImportShow(id) => {
            if let Some(r) = app.session.ready_mut() {
                r.expanded.insert(id);
                super::reveal_and_scroll(r, id);
                r.select_only(id);
            }
            app.import_job = None;
        }
        A::ImportDismiss => app.import_job = None,
        A::ImportPlanned(Ok(mut p)) => {
            if let Some(Modal::ImportParent { plan, planning, .. }) = &mut app.modal {
                // A new destination keeps what the person chose to skip.
                if let Some(old) = plan.take() {
                    p.skipping(old.skip);
                }
                *plan = Some(p);
                *planning = None;
            }
        }
        A::ImportPlanned(Err(e)) => {
            if matches!(app.modal, Some(Modal::ImportParent { .. })) {
                app.modal = None;
            }
            eprintln!("import plan: {e}");
            app.toasts.error("The import couldn’t be read.");
        }
        A::ImportResume => {
            if let Some((paths, dest, _)) = app.import_after_upgrade.take() {
                app.modal = Some(Modal::ImportParent {
                    paths,
                    dest: Some(dest),
                    plan: None,
                    planning: None,
                });
                replan_import(app, ctx);
            }
        }
        A::OpenSearch(search_type) => {
            app.workspace_view = None;
            app.blur_sidebar(ctx);
            app.folder_view.focus_search = true;
            app.folder_view.preview_active = false;
            // Sidebar "Search vault" / `⌘K` "Search Vault…" passes `None` → always vault-wide.
            let vault_wide = search_type.is_none();
            if vault_wide {
                app.folder_view.scope_cleared = true;
            }
            let already_browse = app.session.ready().is_some_and(|r| {
                matches!(r.workspace.current_dest(), Some(Destination::Search(_)))
            });
            if !already_browse {
                let scope_path = if vault_wide {
                    String::new()
                } else {
                    app.session
                        .ready()
                        .map(|r| {
                            let files = r.workspace.files.read().unwrap();
                            let root = files.root().id;
                            r.workspace
                                .current_tab_id()
                                .and_then(|id| files.get_by_id(id))
                                .map(|f| {
                                    if f.parent == root {
                                        String::new()
                                    } else {
                                        files.path(f.parent)
                                    }
                                })
                                .unwrap_or_default()
                        })
                        .unwrap_or_default()
                };
                if let Some(r) = app.session.ready_mut() {
                    r.workspace.open_browse_tab(
                        workspace_rs::search::BrowseMode::Folder,
                        scope_path,
                        false,
                    );
                }
            }
        }
        A::CancelSubscription => {
            ensure_settings_account(app);
            app.account_panel = AccountPanel::CancelSub;
        }
        A::SetThemeMode(pref) => {
            app.settings.theme_mode = pref;
            set_mode_preference(ctx, pref);
            let _ = app.settings.to_file();
        }
        A::SetThemeFamily(fam) => {
            app.settings.theme_family = fam;
            app.settings.theme_accent = None;
            set_theme_family(ctx, fam);
            let _ = app.settings.to_file();
        }
        A::PreviewThemeFamily(fam) => {
            match fam {
                Some(fam) => set_theme_family(ctx, fam),
                None => app.show_saved_theme(ctx),
            }
            ctx.request_repaint();
        }
        A::SetThemeAccent(accent) => {
            if let Some(s) = &mut app.onboard {
                s.preview_accent = None;
            }
            app.settings.theme_accent = Some(accent);
            set_theme_accent(ctx, accent);
            let _ = app.settings.to_file();
        }
        A::PreviewThemeAccent(accent) => {
            if let Some(s) = &mut app.onboard {
                s.preview_accent = accent;
            }
            match accent {
                Some(hue) => set_theme_accent(ctx, hue),
                None => app.show_saved_theme(ctx),
            }
            ctx.request_repaint();
        }
        A::SetTextFont(family) => {
            if let Some(s) = &mut app.onboard {
                s.preview_font = None;
            }
            app.settings.text_font = family;
            apply_fonts(app, ctx);
        }
        A::PreviewTextFont(family) => {
            if let Some(s) = &mut app.onboard {
                s.preview_font = family.clone();
            }
            match family {
                Some(choice) => {
                    workspace_rs::font::choose(choice.as_deref(), app.settings.code_font.as_deref())
                }
                None => workspace_rs::font::choose(
                    app.settings.text_font.as_deref(),
                    app.settings.code_font.as_deref(),
                ),
            }
            ctx.request_repaint();
        }
        A::SetCodeFont(family) => {
            app.settings.code_font = family;
            apply_fonts(app, ctx);
        }
        // Workspace prefs: single store on `workspace.cfg`.
        A::SetPrefUpdateLinks(v) => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.cfg.set_update_links(v);
            }
        }
        A::SetPrefLinkPreviews(v) => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.cfg.set_contact_linked_sites(v);
            }
        }
        A::SetPrefSpellCheck(v) => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.cfg.set_spell_check(v);
            }
        }
        A::SetPrefColumnWidth(v) => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.cfg.set_column_width(v);
            }
        }
        A::SetPrefOpenInNewTab(v) => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.cfg.set_open_in_new_tab(v);
            }
        }
        A::SetPrefSidebarUsage(v) => {
            app.settings.sidebar_usage = v;
            let _ = app.settings.to_file();
        }
        A::SetPrefCollapsedSidebar(style) => {
            app.settings.collapsed_sidebar = style;
            app.sidebar_hover.reset();
            let _ = app.settings.to_file();
        }

        A::SetPrefAllowWayland(v) => {
            #[cfg(target_os = "linux")]
            {
                app.settings.allow_wayland = v;
                let _ = app.settings.to_file();
            }
            let _ = v;
        }
        A::NudgeAccept => {
            if let Some(then) = app.nudges.as_mut().map(|n| n.accept()) {
                apply(app, ctx, then);
            }
        }
        A::RevealPhrase => {
            ensure_settings_account(app);
            app.account_panel = AccountPanel::Phrase;
        }
        A::OpenAccountQr => {
            ensure_settings_account(app);
            app.account_panel = AccountPanel::Qr;
            spawn_account_qr(app, ctx);
        }
        A::HideAccountKey => {
            app.close_account_panel();
        }
        A::CopyPhrase => {
            if let Some(r) = app.session.ready() {
                if let Ok(p) = r.workspace.core.export_account_phrase() {
                    ctx.copy_text(p);
                }
            }
        }
        A::CopyCompactKey => {
            if let Some(r) = app.session.ready() {
                if let Ok(key) = r.workspace.core.export_account_private_key() {
                    ctx.copy_text(key);
                }
            }
        }
        A::RevealDebugInfo => {
            app.debug_info_revealed = true;
            spawn_debug_info(app, ctx, false);
        }
        A::HideDebugInfo => {
            app.debug_info_revealed = false;
        }
        A::EnsureDebugInfo => spawn_debug_info(app, ctx, false),
        A::RefreshDebugInfo => spawn_debug_info(app, ctx, true),
        A::CopyDebugInfo => {
            let text = app.debug_info.lock().ok().and_then(|g| match &*g {
                super::DebugInfoCache::Ready(s) => Some(s.clone()),
                _ => None,
            });
            if let Some(s) = text {
                if !s.is_empty() {
                    ctx.copy_text(s);
                }
            }
        }
        A::OpenUpgrade => {
            // Stay in Settings → Account in-content (not a separate sheet).
            ensure_settings_account(app);
            app.account_panel = AccountPanel::Upgrade { stage: UpgradeStage::Choose };
        }
        A::UpgradeBack => match &mut app.account_panel {
            AccountPanel::Upgrade { stage: stage @ UpgradeStage::Browser } => {
                *stage = UpgradeStage::Choose;
                app.billing.stop_browser_poll();
            }
            _ => app.close_account_panel(),
        },
        A::UpgradeCheckout => upgrade_open_checkout(app, ctx),
        A::UpgradeDone => {
            app.close_account_panel();
            if app.import_after_upgrade.is_some() {
                app.modal = None;
            }
        }
        A::ManageBilling => open_billing_portal(app, ctx),
        A::OpenLogout => {
            ensure_settings_account(app);
            app.account_panel = AccountPanel::Logout { acked: false };
        }
        A::LogoutAck(on) => {
            if let AccountPanel::Logout { acked } = &mut app.account_panel {
                *acked = on;
            }
        }
        A::ConfirmLogout => {
            let ok = matches!(&app.account_panel, AccountPanel::Logout { acked: true });
            if !ok {
                return;
            }
            app.dev_sidecar = None;
            app.presence.clear();
            app.info_stats.clear();
            app.attachments_cache.clear();
            app.attach_workers.clear();
            app.comments = super::comments::CommentsState::default();
            app.attachment_overlay_synced = false;
            do_logout(app, ctx);
        }
        A::OpenDeleteAccount => {
            ensure_settings_account(app);
            app.account_panel = AccountPanel::DeleteAccount { typed: String::new() };
            ctx.data_mut(|d| {
                d.insert_temp(egui::Id::unique("shell_delete_account_need_focus"), true)
            });
        }
        A::ConfirmDeleteAccount => {
            let username = app
                .session
                .ready()
                .map(|r| r.workspace.account.username.clone())
                .unwrap_or_default();
            let typed = match &app.account_panel {
                AccountPanel::DeleteAccount { typed } => typed.trim().to_owned(),
                _ => String::new(),
            };
            if typed != username {
                return;
            }
            do_delete_account(app, ctx);
        }
        A::ConfirmCancelSub => {
            // Cancel → refresh usage + sub_info (Stripe standing is cap-based).
            app.close_account_panel();
            let Some(r) = app.session.ready_mut() else {
                return;
            };
            match r.workspace.core.cancel_subscription() {
                Ok(()) => {
                    if let Ok(usage) = r.workspace.core.get_usage() {
                        r.status.usage = usage;
                    }
                    r.sub_info = r.workspace.core.get_subscription_info().ok().flatten();
                }
                Err(e) => {
                    let msg = format!("{e}");
                    let lower = msg.to_lowercase();
                    let already = lower.contains("not premium")
                        || lower.contains("notpremium")
                        || lower.contains("already canceled")
                        || lower.contains("alreadycanceled");
                    if already {
                        if let Ok(usage) = r.workspace.core.refresh_usage() {
                            r.status.usage = usage;
                        }
                        r.sub_info = r.workspace.core.get_subscription_info().ok().flatten();
                    }
                }
            }
        }
        A::Create => {
            // C1: Instant Create + Inline Title — creates immediately in the active folder context.
            instant_create(app, ctx, None, None, CreateKind::Note);
        }
        A::OpenCreateKind(kind) => {
            instant_create(app, ctx, None, None, kind);
        }
        A::OpenWorkspaceView(view) => {
            app.workspace_view = None;
            app.folder_view.reset_search_ui();
            let browse = match view {
                super::action::WorkspaceSmartView::Recents => workspace_rs::search::BrowseMode::Recents,
                super::action::WorkspaceSmartView::Shared => workspace_rs::search::BrowseMode::Shared,
                super::action::WorkspaceSmartView::Archive => workspace_rs::search::BrowseMode::Archive,
            };
            if let Some(r) = app.session.ready_mut() {
                r.workspace.open_browse_tab(browse, String::new(), false);
                r.clear_selection();
            }
        }
        A::OpenFolder(id) => {
            open_folder_in_tab(app, id, false);
        }
        A::OpenFolderActivity(id) => {
            open_folder_activity_in_tab(app, id, false);
        }
        A::OpenFolderMindMap(id) => {
            app.workspace_view = None;
            app.blur_sidebar(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.open_folder_mind_map(id);
                r.select_only(id);
            }
        }
        A::OpenFileHistory { id, from, to } => {
            app.workspace_view = None;
            app.comments.close();
            app.blur_sidebar(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.open_file_history(id, from, to, false);
                r.select_only(id);
            }
        }
        A::CloseFileHistory(id) => {
            app.workspace_view = None;
            app.blur_sidebar(ctx);
            if let Some(r) = app.session.ready_mut() {
                r.workspace.close_file_history(id);
                r.select_only(id);
            }
        }
        A::RestoreFileRevision { id, bytes, prev_bytes, label } => {
            start_file_restore(app, ctx, id, bytes, Some((prev_bytes, label)));
        }
        A::UndoFileRestore { id, bytes } => {
            start_file_restore(app, ctx, id, bytes, None);
        }
        A::OpenParentFolder => {
            app.blur_sidebar(ctx);
            let parent = app.session.ready().and_then(|r| {
                let files = r.workspace.files.read().unwrap();
                let root = files.root().id;
                let current_id = match r.workspace.current_dest() {
                    Some(Destination::File(id))
                    | Some(Destination::FileHistory { id, .. })
                    | Some(Destination::MindMap(id)) => Some(*id),
                    Some(Destination::Search(st))
                        if matches!(
                            st.browse,
                            workspace_rs::search::BrowseMode::Folder
                                | workspace_rs::search::BrowseMode::FolderActivity
                        ) =>
                    {
                        if st.scope_path.is_empty() {
                            Some(root)
                        } else {
                            files.by_path(&st.scope_path).map(|f| f.id)
                        }
                    }
                    _ => None,
                }?;
                let f = files.get_by_id(current_id)?;
                if f.is_root() || f.parent == f.id { None } else { Some(f.parent) }
            });
            if let Some(pid) = parent {
                open_folder_in_tab(app, pid, false);
            }
        }
        A::ToggleFormattingBar => {
            app.settings.show_formatting_bar = !app.settings.show_formatting_bar;
            let _ = app.settings.to_file();
        }
        A::ToggleCommandPalette => {
            crate::components::ds::close_popup(ctx);
            crate::components::domain::object_bar::close_info_popover(ctx);
            crate::components::domain::attachments::close_popover(ctx);
            app.sync_footer.popover_open = false;
            if app.command_palette.open {
                app.command_palette.close();
            } else {
                app.command_palette.open_with(ctx, app.command_scopes.clone());
            }
        }
        A::ToggleActionsMenu(trigger) => {
            crate::components::ds::close_popup(ctx);
            crate::components::domain::object_bar::close_info_popover(ctx);
            crate::components::domain::attachments::close_popover(ctx);
            app.sync_footer.popover_open = false;
            if app.command_palette.open && app.command_palette.anchor.is_some() {
                app.command_palette.close();
            } else {
                app.command_palette
                    .open_anchored(ctx, trigger, app.command_scopes.clone());
            }
        }
        A::CloseWorkspaceView => {
            app.workspace_view = None;
        }
        A::AttachFilePick(doc_id) => {
            spawn_native_dialog(app, ctx, move || NativeDialogResult::Attach {
                doc_id,
                paths: FileDialog::new().pick_files(),
            });
        }
        A::AttachPaths { doc_id, paths, insert_link } => {
            spawn_attach_paths(app, ctx, doc_id, paths, insert_link);
        }
        A::AttachBytes { doc_id, name, bytes, insert_link } => {
            spawn_attach_bytes(app, ctx, doc_id, name, bytes, insert_link);
        }
        A::InsertAttachmentLink { doc_id, attachment_id } => {
            let link = app.session.ready().and_then(|r| {
                let files = r.workspace.files.read().unwrap();
                let f = files.get_by_id(attachment_id)?;
                Some(super::attachments::attachment_markdown_link(f))
            });
            if let Some(link) = link {
                crate::components::domain::attachments::close_popover(ctx);
                if !insert_markdown_into_open_doc(app, ctx, doc_id, &link) {
                    ctx.copy_text(link);
                    app.toasts.info("Copied attachment link to clipboard");
                }
            }
        }
        A::DeleteAttachment { doc_id, attachment_id } => {
            spawn_delete_attachments(app, ctx, doc_id, vec![attachment_id], false);
        }
        A::RemoveUnusedAttachments { doc_id, ids } => {
            if ids.is_empty() {
                return;
            }
            spawn_delete_attachments(app, ctx, doc_id, ids, true);
        }
        A::ToggleAttachmentsPopover(doc_id) => {
            crate::components::ds::close_popup(ctx);
            crate::components::domain::object_bar::close_info_popover(ctx);
            app.command_palette.close();
            app.sync_footer.popover_open = false;
            crate::components::domain::attachments::toggle_popover(ctx, doc_id);
        }
        A::ToggleComments => {
            let history_doc = app.session.ready().and_then(|r| match r.workspace.current_dest() {
                Some(Destination::FileHistory { id, .. }) => Some(*id),
                _ => None,
            });
            if let Some(id) = history_doc {
                open_documents(app, ctx, &[id], false);
                app.comments.sidecar_open = true;
                app.comments.active_tab =
                    crate::components::domain::comments::SidecarTab::Comments;
            } else if app
                .session
                .ready()
                .is_some_and(|r| {
                    r.workspace.current_tab_markdown().is_some()
                        || r.workspace.current_tab_thread().is_some()
                })
            {
                app.comments.toggle_comments();
                // On narrow `.thread` windows, opening comments expands the first open turn inline.
                if app.comments.is_comments_open() {
                    if let Some(thread_id) = app
                        .session
                        .ready()
                        .and_then(|r| r.workspace.current_tab_thread().map(|t| t.id))
                    {
                        if app.comments.inline_expanded_turn.is_none() {
                            if let Some(first_turn) = app
                                .comments
                                .cache
                                .threads_for(thread_id)
                                .into_iter()
                                .filter(|t| !t.resolved)
                                .find_map(|t| t.anchor.as_ref().and_then(|a| a.turn_id()))
                            {
                                app.comments.inline_expanded_turn = Some(first_turn);
                            }
                        }
                    }
                } else {
                    app.comments.inline_expanded_turn = None;
                }
            }
        }
        A::AddComment => {
            let md_target = app.session.ready().and_then(|r| {
                let md = r.workspace.current_tab_markdown()?;
                let doc_id = md.edit.file_id;
                let anchor = md.selected_byte_range().and_then(|range| {
                    super::comments::CommentAnchor::from_doc_range(
                        &md.edit.renderer.buffer.current.text,
                        range,
                    )
                });
                Some((doc_id, anchor))
            });
            if let Some((doc_id, anchor)) = md_target {
                if let Some(md) = app
                    .session
                    .ready_mut()
                    .and_then(|r| r.workspace.current_tab_markdown_mut())
                {
                    md.surrender_focus(ctx);
                }
                app.comments.start_new_comment(doc_id, anchor);
            } else {
                let thread_target = app.session.ready().and_then(|r| {
                    let t = r.workspace.current_tab_thread()?;
                    let doc_id = t.id;
                    let selected_turn = t.rows().iter().find_map(|row| {
                        if let Some(range) = row.answer.selected_byte_range() {
                            if let Some(anchor) = super::comments::CommentAnchor::from_thread_range(
                                row.view.id,
                                &row.view.answer,
                                range,
                            ) {
                                return Some(anchor);
                            }
                        }
                        if let Some(range) = row.prompt.selected_byte_range() {
                            if let Some(anchor) = super::comments::CommentAnchor::from_thread_range(
                                row.view.id,
                                &row.view.prompt,
                                range,
                            ) {
                                return Some(anchor);
                            }
                        }
                        None
                    });
                    let fallback_turn = t.rows().last().map(|row| {
                        let excerpt = if !row.view.answer.trim().is_empty() {
                            row.view.answer.as_str()
                        } else {
                            row.view.prompt.as_str()
                        };
                        super::comments::CommentAnchor::for_thread_turn(row.view.id, excerpt, None)
                    });
                    Some((doc_id, selected_turn.or(fallback_turn)))
                });
                if let Some((doc_id, anchor)) = thread_target {
                    let turn_id = anchor.as_ref().and_then(|a| a.turn_id());
                    app.comments.start_new_comment(doc_id, anchor);
                    app.comments.inline_expanded_turn = turn_id;
                }
            }
        }
        A::CopyThreadMessageLink { thread_id, turn_id, text_fragment } => {
            let has_span = text_fragment.is_some();
            let place = Place::at(
                Destination::File(thread_id),
                Some(workspace_rs::tab::Fragment::Message {
                    id: turn_id.to_string(),
                    quote: None,
                    text_fragment,
                }),
            );
            if let Some(url) = place.to_url() {
                ctx.copy_text(url);
                app.toasts
                    .info(if has_span { "Link to selection copied" } else { "Link copied" });
            }
        }
        A::JumpToThreadTurn { thread_id, turn_id } => {
            if let Some(r) = app.session.ready_mut() {
                if let Some(t) = r.workspace.current_tab_thread_mut() {
                    if t.id == thread_id {
                        t.jump_to_turn(turn_id, true);
                        ctx.request_repaint();
                    }
                }
            }
        }
        A::JumpToThreadTurnFragment { thread_id, turn_id, text_fragment } => {
            if let Some(r) = app.session.ready_mut() {
                if let Some(t) = r.workspace.current_tab_thread_mut() {
                    if t.id == thread_id {
                        t.jump_to_turn_fragment(turn_id, text_fragment, true);
                        ctx.request_repaint();
                    }
                }
            }
        }
        A::ClearActiveMessageLink => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.clear_current_fragment();
                ctx.request_repaint();
            }
        }
        A::SaveAll => {
            if let Some(r) = app.session.ready_mut() {
                r.workspace.save_all_tabs();
            }
        }
    }
}

fn nav_history(app: &mut ShellApp, back: bool) {
    if let Some(r) = app.session.ready_mut() {
        if back {
            if r.workspace.can_back() {
                r.workspace.back();
            }
        } else if r.workspace.can_forward() {
            r.workspace.forward();
        }
        r.sync_selection_to_current_tab(true);
    }
}

/// After closing tabs: selection follows workspace current file/folder tab, or clears.
fn sync_selection_after_tab_close(r: &mut Ready) {
    r.sync_selection_to_current_tab(false);
}

fn surrender_folder_search_focus(ctx: &egui::Context) {
    let search_edit_id = egui::Id::unique("folder_tab_search_input").with("edit");
    if ctx.memory(|m| m.has_focus(search_edit_id)) {
        ctx.memory_mut(|m| m.surrender_focus(search_edit_id));
    }
}

/// Document → (parent, name) for the Alongside plate. Folders yield None.
fn file_alongside(r: &Ready, id: Uuid) -> Option<(Uuid, String)> {
    let files = r.workspace.files.read().unwrap();
    let f = files.get_by_id(id)?;
    if f.is_folder() { None } else { Some((f.parent, f.name.clone())) }
}

/// Open document tab → (parent, name). Tree `cursor` is not read.
fn open_doc_alongside(r: &Ready) -> Option<(Uuid, String)> {
    file_alongside(r, r.workspace.current_tab_id()?)
}

/// Import dest follows the highlighted folder so drop/import land where you are.
fn dest_folder_for_import(r: &Ready) -> Uuid {
    let files = r.workspace.files.read().unwrap();
    let root = files.root().id;
    let cursor = r.cursor.and_then(|id| {
        let f = files.get_by_id(id)?;
        Some((id, f.is_folder(), f.parent))
    });
    let tab_parent = r.workspace.current_tab_id().and_then(|id| {
        files
            .get_by_id(id)
            .and_then(|f| if f.is_folder() { None } else { Some(f.parent) })
    });
    import_dest_id(root, cursor, tab_parent)
}

fn import_dest_id(
    root: Uuid, cursor: Option<(Uuid, bool, Uuid)>, tab_parent: Option<Uuid>,
) -> Uuid {
    if let Some((id, is_folder, parent)) = cursor {
        return if is_folder { id } else { parent };
    }
    tab_parent.unwrap_or(root)
}

struct CreateSheetPlan {
    loc: CreateLoc,
    parent: Option<Uuid>,
    alongside: Option<(Uuid, String)>,
    chosen: Option<Uuid>,
}

/// Home is always a plate. Alongside is offered whenever `alongside` is Some
/// (open document tab, or file-context Create). `chosen_folder` is the
/// independent Choose… slot (folder-context Create / a later pick).
///
/// Default loc: explicit folder (root → Home, else Choose) > alongside > Home.
fn create_sheet_plan(
    root: Uuid, chosen_folder: Option<Uuid>, alongside: Option<(Uuid, String)>,
) -> CreateSheetPlan {
    let chosen = chosen_folder.filter(|id| *id != root);
    // Folder-context (including root → Home) wins over Alongside.
    let loc = match chosen_folder {
        Some(id) if id == root => CreateLoc::Root,
        Some(_) => CreateLoc::Custom,
        None if alongside.is_some() => CreateLoc::Alongside,
        None => CreateLoc::Root,
    };
    let parent = match loc {
        CreateLoc::Root => Some(root),
        CreateLoc::Alongside => alongside.as_ref().map(|(p, _)| *p).or(Some(root)),
        CreateLoc::Custom => chosen.or(Some(root)),
    };
    CreateSheetPlan { loc, parent, alongside, chosen }
}

/// `C1` Instant Create + Inline Title: creates the document or folder immediately in the
/// active folder context, opens it, starts inline title edit in the Universal Object Bar,
/// and shows a quiet `"Created in <folder>"` + `[Move…]` toast only when created outside
/// an explicit folder view.
fn instant_create(
    app: &mut ShellApp, ctx: &Context, explicit_folder: Option<Uuid>, alongside_file: Option<Uuid>,
    kind: CreateKind,
) {
    let (parent_id, parent_label, in_explicit_folder) = {
        let Some(r) = app.session.ready() else {
            return;
        };
        let files = r.workspace.files.read().unwrap();
        let root = files.root().id;

        let active_folder_tab: Option<Uuid> = match r.workspace.current_dest() {
            Some(Destination::Search(st))
                if matches!(
                    st.browse,
                    workspace_rs::search::BrowseMode::Folder
                        | workspace_rs::search::BrowseMode::FolderActivity
                ) =>
            {
                if st.scope_path.is_empty() {
                    Some(root)
                } else {
                    files.by_path(&st.scope_path).map(|f| f.id).or(Some(root))
                }
            }
            Some(Destination::MindMap(id)) => {
                if files.get_by_id(*id).is_some_and(|f| f.is_folder()) {
                    Some(*id)
                } else {
                    None
                }
            }
            _ => None,
        };

        let (pid, explicit) = if let Some(f) = explicit_folder {
            (f, true)
        } else if let Some(f) = active_folder_tab {
            (f, true)
        } else if let Some((p, _)) = alongside_file
            .and_then(|id| file_alongside(r, id))
            .or_else(|| open_doc_alongside(r))
        {
            (p, false)
        } else {
            (root, false)
        };

        let lbl = if pid == root {
            "Home".to_owned()
        } else {
            files
                .get_by_id(pid)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "Home".to_owned())
        };
        (pid, lbl, explicit)
    };

    let stem = suggested_create_name(app, Some(parent_id), kind);
    let is_folder = kind == CreateKind::Folder;
    let full_name = match kind.ext() {
        Some(ext) if !stem.ends_with(ext) => format!("{stem}{ext}"),
        _ => stem.clone(),
    };

    let created = {
        let Some(r) = app.session.ready_mut() else {
            return;
        };
        let file_type = if is_folder { FileType::Folder } else { FileType::Document };
        let update = r.workspace.cfg.get_update_links();
        r.workspace
            .create_file_at(parent_id, &full_name, file_type, update)
    };

    match created {
        Ok(file) => {
            if let Some(r) = app.session.ready_mut() {
                note_files_changed(r);
                r.expanded.insert(parent_id);
                r.select_only(file.id);
                if !is_folder {
                    r.workspace.open_file(file.id, true, false);
                    if let Some(md) = r.workspace.current_tab_markdown_mut() {
                        md.surrender_focus(ctx);
                    }
                }
            }
            if is_folder {
                open_folder_in_tab(app, file.id, false);
            } else {
                app.workspace_view = None;
            }
            let (edit_stem, ext) = rename_split_stem_ext(&file.name, is_folder);
            app.inline_rename = Some(super::InlineRenameState {
                id: file.id,
                stem: edit_stem,
                ext,
                need_focus: true,
                from_create: true,
                closing: false,
            });
            if !in_explicit_folder {
                app.toasts.info_action(
                    format!("Created in {parent_label}"),
                    "Move…",
                    A::OpenMove(vec![file.id]),
                );
            }
        }
        Err(e) => {
            app.toasts.error(format!("Couldn’t create: {e}"));
        }
    }
}

/// Commit a rename (`R1`), snapshotting any rewritten wiki-link documents (preferring v3
/// `DocHistory` entry counts with byte-snapshot fallback for v1/v2 docs) and popping a
/// calm `[Undo]` toast.
fn commit_rename(
    app: &mut ShellApp, ctx: &Context, id: Uuid, raw_stem: &str, ext: Option<&str>,
    from_create: bool,
) {
    let full = rename_join_name(raw_stem.trim(), ext);
    if full.is_empty() || rename_validate_name(&full).is_err() {
        if !from_create {
            app.toasts.error("Invalid name");
        }
        return;
    }

    let rename_result = {
        let Some(r) = app.session.ready_mut() else {
            return;
        };
        let old_name = r
            .workspace
            .files
            .read()
            .unwrap()
            .get_by_id(id)
            .map(|f| f.name.clone());
        let Some(old_name) = old_name else {
            return;
        };
        if old_name == full {
            // Focus drops cleanly into the new note body after accepting default name.
            let _ = ctx;
            return;
        }
        if rename_name_taken(r, id, &full) {
            app.toasts.error("A file with that name already exists");
            return;
        }

        let update = r.workspace.cfg.get_update_links();
        let change = Change::Rename { id, name: full.clone() };
        let plan = r.workspace.link_plan(&change);
        let mended_count = if update { plan.mends.len() } else { 0 };
        let rewritten_docs: Vec<super::RenameUndoDoc> = if update {
            plan.mended_notes()
                .into_iter()
                .filter_map(|doc_id| {
                    let prev_v3_entries = r
                        .workspace
                        .core
                        .doc_history(doc_id)
                        .ok()
                        .filter(|h| !h.entries.is_empty())
                        .map(|h| h.entries.len());
                    let fallback_bytes = r
                        .workspace
                        .core
                        .read_document(doc_id)
                        .unwrap_or_default();
                    Some(super::RenameUndoDoc { id: doc_id, prev_v3_entries, fallback_bytes })
                })
                .collect()
        } else {
            Vec::new()
        };

        r.workspace.make_change(change, update);
        note_files_changed(r);
        Some((old_name, mended_count, rewritten_docs))
    };

    if let Some((old_name, mended_count, rewritten_docs)) = rename_result {
        app.last_rename_undo = Some(super::RenameUndo { id, old_name, rewritten_docs });
        if !from_create || mended_count > 0 {
            let msg = if mended_count > 0 {
                format!(
                    "Renamed · updated {} {}",
                    mended_count,
                    if mended_count == 1 { "link" } else { "links" }
                )
            } else {
                format!("Renamed to \"{}\"", crate::components::display_file_name(&full))
            };
            app.toasts.info_action(msg, "Undo", A::UndoLastRename);
        }
    }
}

/// Invert a sequence of `DocHistory` edit slices on `content` in reverse order.
fn rewind_edit_slices<'a>(
    content: &[u8], slices: impl DoubleEndedIterator<Item = &'a [lb::io::documents::history::Edit]>,
) -> Option<Vec<u8>> {
    let mut buf = content.to_vec();
    for edits in slices.rev() {
        for edit in edits.iter().rev() {
            let end = edit.at.checked_add(edit.inserted.len())?;
            if end > buf.len() || &buf[edit.at..end] != edit.inserted.as_slice() {
                return None;
            }
            buf.splice(edit.at..end, edit.removed.iter().copied());
        }
    }
    Some(buf)
}

/// Invert `hist.entries[target_len..]` on `hist.content` to recover the exact document
/// bytes before the rewrite straight from v3 `DocHistory`.
fn rewind_doc_history_to(
    hist: &lb::io::documents::history::DocHistory, target_len: usize,
) -> Option<Vec<u8>> {
    if hist.entries.len() <= target_len {
        return None;
    }
    rewind_edit_slices(
        &hist.content,
        hist.entries[target_len..].iter().map(|e| e.edits.as_slice()),
    )
}

fn undo_last_rename(app: &mut ShellApp) {
    let Some(undo) = app.last_rename_undo.take() else {
        return;
    };
    let display = crate::components::display_file_name(&undo.old_name).to_owned();
    if let Some(r) = app.session.ready_mut() {
        r.workspace
            .make_change(Change::Rename { id: undo.id, name: undo.old_name.clone() }, false);
        for doc in &undo.rewritten_docs {
            let restored = doc
                .prev_v3_entries
                .and_then(|target_len| {
                    r.workspace
                        .core
                        .doc_history(doc.id)
                        .ok()
                        .and_then(|h| rewind_doc_history_to(&h, target_len))
                })
                .unwrap_or_else(|| doc.fallback_bytes.clone());
            let _ = r.workspace.core.write_document(doc.id, &restored);
        }
        note_files_changed(r);
    }
    app.toasts.info(format!("Restored \"{display}\""));
}

#[allow(dead_code)]
fn open_create_sheet(
    app: &mut ShellApp, ctx: &Context, folder: Option<Uuid>, alongside_file: Option<Uuid>,
    prefer_folder: bool,
) {
    let Some(r) = app.session.ready() else {
        return;
    };
    let root = r.workspace.files.read().unwrap().root().id;
    let alongside = match alongside_file {
        Some(id) => file_alongside(r, id),
        None => open_doc_alongside(r),
    };
    let plan = create_sheet_plan(root, folder, alongside);

    let kind = if prefer_folder { CreateKind::Folder } else { CreateKind::Note };
    let name = suggested_create_name(app, plan.parent, kind);
    app.modal = Some(Modal::Create {
        name,
        kind,
        parent: plan.parent,
        loc: plan.loc,
        alongside: plan.alongside,
        chosen: plan.chosen,
        picking: false,
        error: None,
        name_dirty: false,
    });
    // Focus name field + select-all; clear height lock + folder wizard state.
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique("shell_create_need_focus"), true);
        d.remove::<std::collections::HashSet<Uuid>>(egui::Id::unique("shell_create_folder_exp"));
        d.remove::<bool>(super::tree::folder_tree_scroll_key("shell_create_folder_tree"));
        d.remove::<f32>(egui::Id::unique("shell_create_inner_h"));
        d.remove::<f32>(egui::Id::unique("shell_create_last_h"));
    });
}

// ── Rename helpers (stem + static extension, proactive validation) ───────────

/// Split display name into editable stem + static trailing extension.
///
/// Folders and names without a mid-dot keep the full string as stem.
/// Leading-dot names (`.gitignore`) stay whole — no extension plate.
pub(crate) fn rename_split_stem_ext(full: &str, is_folder: bool) -> (String, Option<String>) {
    if is_folder {
        return (full.to_owned(), None);
    }
    match full.rfind('.') {
        Some(i) if i > 0 && i + 1 < full.len() => {
            (full[..i].to_owned(), Some(full[i..].to_owned()))
        }
        _ => (full.to_owned(), None),
    }
}

/// Rejoin stem + optional extension (create-style: skip append if stem already ends with it).
pub(crate) fn rename_join_name(stem: &str, ext: Option<&str>) -> String {
    let stem = stem.trim();
    match ext {
        Some(e) if !e.is_empty() && !stem.ends_with(e) => format!("{stem}{e}"),
        _ => stem.to_owned(),
    }
}

/// Core filename rules (`validate::file_name` + length).
pub(crate) fn rename_validate_name(full: &str) -> Result<(), String> {
    if full.is_empty() {
        return Err("Name required".into());
    }
    if full.contains('/') {
        return Err("A file name cannot contain slashes".into());
    }
    if full.len() > lb::model::filename::MAX_FILENAME_LENGTH {
        return Err("That file name is too long".into());
    }
    Ok(())
}

fn create_name_taken(r: &Ready, parent: Uuid, full: &str) -> bool {
    r.workspace
        .files
        .read()
        .unwrap()
        .children(parent)
        .into_iter()
        .any(|c| c.name == full)
}

/// Another sibling under the same parent already has `full` (case-sensitive, core path rules).
pub(crate) fn rename_name_taken(r: &Ready, id: Uuid, full: &str) -> bool {
    let files = r.workspace.files.read().unwrap();
    let Some(f) = files.get_by_id(id) else {
        return false;
    };
    files
        .children(f.parent)
        .into_iter()
        .any(|c| c.id != id && c.name == full)
}

/// Live check for the rename sheet (error copy + whether primary is enabled).
pub(crate) fn rename_live_status(
    app: &ShellApp, id: Uuid, stem: &str, ext: Option<&str>,
) -> RenameLive {
    let full = rename_join_name(stem, ext);
    if let Err(msg) = rename_validate_name(&full) {
        return RenameLive { error: Some(msg), can_commit: false };
    }
    if let Some(r) = app.session.ready() {
        if rename_name_taken(r, id, &full) {
            return RenameLive {
                error: Some("A file with that name already exists".into()),
                can_commit: false,
            };
        }
    }
    RenameLive { error: None, can_commit: true }
}

pub(crate) struct RenameLive {
    pub error: Option<String>,
    pub can_commit: bool,
}

/// Suggested create name: local calendar date, numbered until no file
/// under `parent` has it, via [`lb::model::filename::NameComponents`].
fn suggested_create_name(app: &ShellApp, parent: Option<Uuid>, kind: CreateKind) -> String {
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let ext = kind.ext().unwrap_or("");
    let desired = format!("{date}{ext}");
    let Some(r) = app.session.ready() else {
        return date;
    };
    let files = r.workspace.files.read().unwrap();
    let parent = parent.unwrap_or_else(|| files.root().id);
    let kids: Vec<_> = files.children(parent).into_iter().cloned().collect();
    let full = lb::model::filename::NameComponents::from(&desired).free_number_in(&kids);
    // Sheet shows stem; extension is a static trailing label.
    if let Some(e) = kind.ext() { full.strip_suffix(e).unwrap_or(&full).to_owned() } else { full }
}

#[instrument(level = "trace", skip_all)]
fn confirm_create(app: &mut ShellApp) {
    let (name, kind, parent) = match &app.modal {
        Some(Modal::Create { name, kind, parent, .. }) => (name.trim().to_owned(), *kind, *parent),
        _ => return,
    };
    if name.is_empty() {
        if let Some(Modal::Create { error, .. }) = &mut app.modal {
            *error = Some("Name required".into());
        }
        return;
    }
    let is_folder = kind == CreateKind::Folder;
    let full_name = match kind.ext() {
        Some(ext) if !name.ends_with(ext) => format!("{name}{ext}"),
        _ => name,
    };
    let outcome = {
        let Some(r) = app.session.ready_mut() else {
            return;
        };
        let parent_id = parent.unwrap_or_else(|| r.workspace.effective_focused_parent());
        if create_name_taken(r, parent_id, &full_name) {
            Err("A file with that name already exists".into())
        } else {
            let file_type = if is_folder { FileType::Folder } else { FileType::Document };
            let update = r.workspace.cfg.get_update_links();
            let result = r
                .workspace
                .create_file_at(parent_id, &full_name, file_type, update);
            match result {
                Ok(file) => {
                    note_files_changed(r);
                    r.expanded.insert(parent_id);
                    r.select_only(file.id);
                    if !is_folder {
                        r.workspace.open_file(file.id, true, false);
                    }
                    Ok(file.name)
                }
                // Display, not Debug: Debug dumps the lb-rs backtrace into the sheet.
                Err(e) => Err(e.to_string()),
            }
        }
    };
    match outcome {
        Ok(_) => {
            app.modal = None;
            if !is_folder {
                app.workspace_view = None;
            }
        }
        Err(e) => {
            if let Some(Modal::Create { error, .. }) = &mut app.modal {
                *error = Some(e);
            }
        }
    }
}

/// Open documents. Folders in `ids` are skipped except a sole folder (toggle expand).
/// Multi open without `new_tab`: first reuses tab path, rest open as new tabs.
#[instrument(level = "trace", skip_all)]
fn open_documents(app: &mut ShellApp, ctx: &egui::Context, ids: &[Uuid], new_tab: bool) {
    let keep_sidebar_focus = app.sidebar_focused;
    let Some(r) = app.session.ready_mut() else {
        return;
    };
    if ids.is_empty() {
        return;
    }
    // Single folder (e.g. Enter): toggle expand — not a document open.
    if ids.len() == 1 {
        let id = ids[0];
        let is_folder = r
            .workspace
            .files
            .read()
            .unwrap()
            .get_by_id(id)
            .map(|f| f.is_folder())
            .unwrap_or(false);
        if is_folder {
            r.select_only(id);
            if !r.expanded.insert(id) {
                r.expanded.remove(&id);
            }
            r.workspace.focused_parent = Some(id);
            return;
        }
    }
    let docs: Vec<Uuid> = {
        let files = r.workspace.files.read().unwrap();
        ids.iter()
            .copied()
            .filter(|id| {
                files
                    .get_by_id(*id)
                    .map(|f| f.is_document())
                    .unwrap_or(false)
            })
            .collect()
    };
    if docs.is_empty() {
        return;
    }
    for (i, id) in docs.iter().enumerate() {
        let nt = new_tab || i > 0;
        r.workspace.open_file(*id, true, nt);
    }
    // When opening a document via a sidebar click, keep keyboard focus on the
    // sidebar tree instead of letting `workspace.open_file` steal focus into
    // the Markdown editor (so ↑/↓ and Delete/Backspace keep working in the tree).
    if keep_sidebar_focus {
        if let Some(md) = r.workspace.current_tab_markdown_mut() {
            md.surrender_focus(ctx);
        }
    }
    let last = *docs.last().unwrap();
    if docs.len() > 1 {
        r.selected = docs.iter().copied().collect();
        r.cursor = Some(last);
        r.anchor = Some(last);
    } else {
        r.select_only(last);
    }
    super::reveal_and_scroll(r, last);
}

fn open_folder_in_tab(app: &mut ShellApp, id: Uuid, new_tab: bool) {
    app.workspace_view = None;
    app.folder_view.reset_search_ui();
    if let Some(r) = app.session.ready_mut() {
        let path = {
            let files = r.workspace.files.read().unwrap();
            let root = files.root().id;
            if id == root { String::new() } else { files.path(id) }
        };
        r.workspace
            .open_browse_tab(workspace_rs::search::BrowseMode::Folder, path, new_tab);
        r.select_only(id);
    }
}

fn open_folder_activity_in_tab(app: &mut ShellApp, id: Uuid, new_tab: bool) {
    app.workspace_view = None;
    app.sidebar_focused = false;
    app.folder_view.reset_search_ui();
    if let Some(r) = app.session.ready_mut() {
        let path = {
            let files = r.workspace.files.read().unwrap();
            let root = files.root().id;
            if id == root { String::new() } else { files.path(id) }
        };
        r.workspace.open_browse_tab(
            workspace_rs::search::BrowseMode::FolderActivity,
            path,
            new_tab,
        );
        r.select_only(id);
    }
}

pub(crate) struct FileRestoreDone {
    pub id: Uuid,
    pub display_name: String,
    pub undo: Option<(Vec<u8>, String)>,
    pub result: Result<(), String>,
}

fn start_file_restore(
    app: &mut ShellApp, ctx: &Context, id: Uuid, bytes: Vec<u8>,
    undo: Option<(Vec<u8>, String)>,
) {
    let Some(r) = app.session.ready() else {
        return;
    };
    let display_name = {
        let files = r.workspace.files.read().unwrap();
        files
            .get_by_id(id)
            .map(|f| crate::components::display_file_name(&f.name).to_string())
            .unwrap_or_else(|| "Document".to_string())
    };
    let core = r.workspace.core.clone();
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::channel();
    app.file_restore_rx = Some(rx);
    thread::spawn(move || {
        let result = core.write_document(id, &bytes).map_err(|e| e.to_string());
        let _ = tx.send(FileRestoreDone { id, display_name, undo, result });
        ctx.request_repaint();
    });
}

pub(crate) fn poll_file_restore(app: &mut ShellApp) {
    let Some(rx) = &app.file_restore_rx else {
        return;
    };
    let done = match rx.try_recv() {
        Ok(done) => done,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => {
            app.file_restore_rx = None;
            return;
        }
    };
    app.file_restore_rx = None;

    match done.result {
        Ok(()) => {
            if let Some(r) = app.session.ready_mut() {
                note_files_changed(r);
                r.workspace.open_file(done.id, true, false);
                r.select_only(done.id);
            }
            if let Some((prev_bytes, label)) = done.undo {
                app.toasts.info_action(
                    format!("Restored \"{}\" to {label}", done.display_name),
                    "Undo",
                    A::UndoFileRestore { id: done.id, bytes: prev_bytes },
                );
            } else {
                app.toasts
                    .info(format!("Reverted restore of \"{}\"", done.display_name));
            }
        }
        Err(err) => {
            app.toasts.error(format!("Couldn’t restore document: {err}"));
        }
    }
}

fn toggle_pins(app: &mut ShellApp, ids: &[Uuid]) {
    let mut folders_changed = false;
    let mut docs_changed = false;
    let (docs, folders): (Vec<Uuid>, Vec<Uuid>) = {
        let Some(r) = app.session.ready() else {
            return;
        };
        let files = r.workspace.files.read().unwrap();
        let mut d = Vec::new();
        let mut f = Vec::new();
        for &id in ids {
            if let Some(file) = files.get_by_id(id) {
                if file.is_document() {
                    d.push(id);
                } else if file.is_folder() && !file.is_root() {
                    f.push(id);
                }
            }
        }
        (d, f)
    };

    for id in folders {
        if let Some(pos) = app.settings.pinned_folders.iter().position(|&p| p == id) {
            app.settings.pinned_folders.remove(pos);
        } else {
            app.settings.pinned_folders.push(id);
        }
        folders_changed = true;
    }
    if folders_changed {
        let _ = app.settings.to_file();
    }

    if let Some(r) = app.session.ready_mut() {
        for id in docs {
            let was = is_pinned(r, id);
            let res =
                if was { r.workspace.core.unpin_file(id) } else { r.workspace.core.pin_file(id) };
            let _ = res;
            docs_changed = true;
        }
        if docs_changed {
            refresh_pinned(r);
            note_files_changed(r);
        }
    }
}

#[instrument(level = "trace", skip_all)]
fn duplicate_files(app: &mut ShellApp, ids: &[Uuid]) {
    let mut created = Vec::new();
    let mut opened_doc = false;
    if let Some(r) = app.session.ready_mut() {
        for id in ids {
            match r.workspace.core.duplicate_file(id) {
                Ok(f) => created.push(f),
                Err(_) => {
                    // Folders → FileNotDocument; skip quietly when multi.
                }
            }
        }
        if !created.is_empty() {
            let last = created.last().unwrap().id;
            for (i, f) in created.iter().enumerate() {
                if f.is_document() {
                    r.workspace.open_file(f.id, true, i > 0);
                    opened_doc = true;
                }
            }
            if created.len() > 1 {
                r.selected = created.iter().map(|f| f.id).collect();
                r.cursor = Some(last);
            } else {
                r.select_only(last);
            }
        }
    }
    if opened_doc {
        app.workspace_view = None;
    }
}

fn expand_or_collapse(app: &mut ShellApp, id: Uuid, expand: bool) {
    let Some(r) = app.session.ready_mut() else {
        return;
    };
    let mut stack = vec![id];
    let files = r.workspace.files.read().unwrap();
    let root_id = files.root().id;
    while let Some(cur) = stack.pop() {
        if expand {
            r.expanded.insert(cur);
        } else if cur != root_id {
            // Keep `Home` expanded on "Collapse All" so top-level items stay visible;
            // collapsing `Home` itself is done directly via its chevron or `Left`.
            r.expanded.remove(&cur);
        }
        for kid in files.children(cur) {
            if kid.is_folder() {
                stack.push(kid.id);
            }
        }
    }
}

/// Result of a system file/folder picker that ran off the UI thread.
pub(crate) enum NativeDialogResult {
    Import(Option<Vec<PathBuf>>),
    Attach {
        doc_id: Uuid,
        paths: Option<Vec<PathBuf>>,
    },
    Export {
        files: Vec<File>,
        dest: Option<PathBuf>,
    },
    /// Where to write note `id` as a PDF, from `text`; no `dest` when the user canceled.
    ExportPdf {
        id: Uuid,
        text: Option<String>,
        dest: Option<PathBuf>,
    },
}

/// NSOpenPanel's nested modal often synthesizes `CloseRequested` on cancel.
/// Host ignores window-close while this is set; cleared when the result is polled.
static NATIVE_FILE_DIALOG: AtomicBool = AtomicBool::new(false);

pub(crate) fn native_file_dialog_open() -> bool {
    NATIVE_FILE_DIALOG.load(Ordering::SeqCst)
}

pub(crate) enum IncomingLink {
    /// Waits for the account to load.
    Waiting(String),
    /// Syncs to find a file this device hasn't seen.
    Syncing(mpsc::Receiver<LinkSynced>),
}

pub(crate) struct LinkSynced {
    place: Place,
    synced: Result<(), String>,
}

/// Opens the place the incoming link names once the account is ready and
/// the file it's in, if any, is known here.
pub(crate) fn poll_incoming_link(app: &mut ShellApp, ctx: &Context) {
    let Some(r) = app.session.ready_mut() else {
        return;
    };
    let known = |r: &Ready, place: &Place| {
        place
            .dest
            .backing_file()
            .is_none_or(|id| r.workspace.files.read().unwrap().get_by_id(id).is_some())
    };
    match app.incoming_link.take() {
        None => {}
        Some(IncomingLink::Waiting(url)) => {
            // Bare `lb://` just brings the app to the front and refreshes billing.
            let trimmed = url.trim();
            if trimmed.eq_ignore_ascii_case("lb://")
                || trimmed.eq_ignore_ascii_case("lb:///")
                || trimmed.eq_ignore_ascii_case("lb:")
            {
                spawn_billing_refresh(app, ctx);
                return;
            }
            match Place::from_url(&url) {
                Some(place) if known(r, &place) => open_incoming_link(r, place),
                Some(place) => {
                    app.incoming_link = Some(IncomingLink::Syncing(sync_for_link(r, ctx, place)))
                }
                None => app
                    .toasts
                    .error("This link doesn't name a note or a search."),
            }
        }
        Some(IncomingLink::Syncing(rx)) => match rx.try_recv() {
            Ok(LinkSynced { place, synced }) => {
                note_files_changed(r);
                match (known(r, &place), synced) {
                    (true, _) => open_incoming_link(r, place),
                    (false, Ok(())) => app
                        .toasts
                        .error("This note was deleted or isn't shared with you."),
                    (false, Err(err)) => app
                        .toasts
                        .error(format!("Couldn't sync to find this note: {err}")),
                }
            }
            Err(mpsc::TryRecvError::Empty) => app.incoming_link = Some(IncomingLink::Syncing(rx)),
            Err(mpsc::TryRecvError::Disconnected) => {}
        },
    }
}

fn sync_for_link(r: &Ready, ctx: &Context, place: Place) -> mpsc::Receiver<LinkSynced> {
    let (tx, rx) = mpsc::channel();
    let (core, files, ctx) = (r.workspace.core.clone(), r.workspace.files.clone(), ctx.clone());
    thread::spawn(move || {
        let synced = core.sync().map_err(|err| err.to_string());
        // the cache's own refresh runs on another thread, so the check after this can't wait for it
        if let Ok(cache) = FileCache::new(&core) {
            files.write().unwrap().replace(cache);
        }
        let _ = tx.send(LinkSynced { place, synced });
        ctx.request_repaint();
    });
    rx
}

/// Opens `place`. A note link also selects and reveals the note in the tree;
/// a folder link only selects and reveals the folder.
fn open_incoming_link(r: &mut Ready, place: Place) {
    let Destination::File(id) = place.dest else {
        r.workspace.open_place(place, true, false);
        return;
    };
    let is_document = r
        .workspace
        .files
        .read()
        .unwrap()
        .get_by_id(id)
        .is_some_and(|f| f.is_document());
    if is_document {
        r.workspace.open_place(place, true, false);
    }
    r.select_only(id);
    super::reveal_and_scroll(r, id);
}

/// Poll a finished system picker. Cancel (`None`) is a no-op.
pub(crate) fn poll_native_dialog(app: &mut ShellApp, ctx: &Context) {
    let Some(rx) = &app.native_dialog_rx else {
        return;
    };
    let result = match rx.try_recv() {
        Ok(r) => r,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => {
            app.native_dialog_rx = None;
            NATIVE_FILE_DIALOG.store(false, Ordering::SeqCst);
            return;
        }
    };
    app.native_dialog_rx = None;
    NATIVE_FILE_DIALOG.store(false, Ordering::SeqCst);
    match result {
        NativeDialogResult::Import(Some(paths)) if !paths.is_empty() => {
            open_import_parent_sheet(app, ctx, paths);
        }
        NativeDialogResult::Attach { doc_id, paths: Some(paths) } if !paths.is_empty() => {
            spawn_attach_paths(app, ctx, doc_id, paths, true);
        }
        NativeDialogResult::Export { files, dest: Some(dest) } => {
            finish_export(app, files, dest);
        }
        NativeDialogResult::ExportPdf { id, text, dest: Some(dest) } => {
            write_pdf(app, ctx, id, text, dest);
        }
        _ => {}
    }
}

fn known_attachment_folder_for(app: &ShellApp, doc_id: Uuid) -> Option<Uuid> {
    app.session.ready().and_then(|r| {
        let files = r.workspace.files.read().unwrap();
        super::attachments::companion_attachment_folder(
            &files,
            &app.settings.local_attachment_folders,
            doc_id,
        )
    })
}

fn spawn_attach_paths(
    app: &mut ShellApp, ctx: &Context, doc_id: Uuid, paths: Vec<PathBuf>, insert_link: bool,
) {
    if paths.is_empty() {
        return;
    }
    let Some(r) = app.session.ready() else {
        return;
    };
    let core = r.workspace.core.clone();
    let known_folder = known_attachment_folder_for(app, doc_id);
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::channel();
    app.attach_workers.push(rx);
    let _ = thread::Builder::new().name("attach-paths".into()).spawn(move || {
        let res = super::attachments::attach_paths_to_doc(
            &core,
            doc_id,
            &paths,
            known_folder,
            insert_link,
        );
        let _ = tx.send(res);
        ctx.request_repaint();
    });
}

fn spawn_attach_bytes(
    app: &mut ShellApp, ctx: &Context, doc_id: Uuid, name: Option<String>, bytes: Vec<u8>,
    insert_link: bool,
) {
    let Some(r) = app.session.ready() else {
        return;
    };
    let core = r.workspace.core.clone();
    let known_folder = known_attachment_folder_for(app, doc_id);
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::channel();
    app.attach_workers.push(rx);
    let _ = thread::Builder::new().name("attach-bytes".into()).spawn(move || {
        let filename = name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| super::attachments::default_pasted_image_name(&bytes));
        let res = match super::attachments::attach_bytes_to_doc(
            &core,
            doc_id,
            &filename,
            &bytes,
            known_folder,
        ) {
            Ok(item) => super::attachments::AttachWorkerResult {
                doc_id,
                insert_link,
                restored: false,
                attached: vec![item],
                skipped_dirs: 0,
                errors: Vec::new(),
            },
            Err(err) => super::attachments::AttachWorkerResult {
                doc_id,
                insert_link,
                restored: false,
                attached: Vec::new(),
                skipped_dirs: 0,
                errors: vec![err],
            },
        };
        let _ = tx.send(res);
        ctx.request_repaint();
    });
}

/// Poll finished off-thread attachment workers, register companion folders locally +
/// in `dev_sidecar`, refresh `FileCache` hiding, and insert Markdown links if requested.
pub(crate) fn poll_attach_workers(app: &mut ShellApp, ctx: &Context) {
    if app.attach_workers.is_empty() {
        return;
    }
    let mut completed = Vec::new();
    let mut still_running = Vec::new();
    for rx in app.attach_workers.drain(..) {
        match rx.try_recv() {
            Ok(res) => completed.push(res),
            Err(mpsc::TryRecvError::Empty) => still_running.push(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }
    app.attach_workers = still_running;

    for batch in completed {
        let mut settings_changed = false;
        let mut sidecar_folders: Vec<(Uuid, Uuid)> = Vec::new();

        for item in &batch.attached {
            if app
                .settings
                .local_attachment_folders
                .insert(item.folder.id, item.doc_id)
                != Some(item.doc_id)
            {
                settings_changed = true;
            }
            if !sidecar_folders.contains(&(item.folder.id, item.doc_id)) {
                sidecar_folders.push((item.folder.id, item.doc_id));
            }
        }

        if settings_changed {
            let _ = app.settings.to_file();
        }
        if !sidecar_folders.is_empty() {
            app.sync_attachment_folders_to_cache();
            if let Some(sidecar) = &app.dev_sidecar {
                for (folder_id, owner_doc_id) in sidecar_folders {
                    sidecar.send_overlay_update(super::dev_sidecar::DevMetaOverlayUpdateRequest {
                        file_id: folder_id,
                        color: None,
                        is_archived: None,
                        attachment_of: Some(Some(owner_doc_id)),
                    });
                }
            }
        }

        if !batch.attached.is_empty() {
            if let Some(r) = app.session.ready_mut() {
                {
                    let mut files = r.workspace.files.write().unwrap();
                    for item in &batch.attached {
                        files.insert_created_file(item.folder.clone());
                        files.insert_created_file(item.file.clone());
                    }
                }
                note_files_changed(r);
            }
            app.attachments_cache.invalidate_doc(batch.doc_id);

            if batch.insert_link {
                let joined = batch
                    .attached
                    .iter()
                    .map(|a| a.markdown_link.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let _ = insert_markdown_into_open_doc(app, ctx, batch.doc_id, &joined);
            }

            let msg = if batch.restored {
                match batch.attached.as_slice() {
                    [one] => format!("Restored \"{}\"", one.file.name),
                    many => format!("Restored {} attachments", many.len()),
                }
            } else {
                match batch.attached.as_slice() {
                    [one] => format!("Attached \"{}\"", one.file.name),
                    many => format!("Attached {} files", many.len()),
                }
            };
            app.toasts.info(msg);
        }

        if batch.skipped_dirs > 0 {
            let msg = if batch.skipped_dirs == 1 {
                "Skipped 1 folder — drop folders onto the sidebar to import".to_string()
            } else {
                format!(
                    "Skipped {} folders — drop folders onto the sidebar to import",
                    batch.skipped_dirs
                )
            };
            app.toasts.info(msg);
        }

        for err in batch.errors {
            app.toasts.error(err);
        }
    }
}

/// Capture attachment bytes off-thread before deleting them so `[Undo]` on the toast
/// can losslessly restore the removed file(s) (`M10`).
fn spawn_delete_attachments(
    app: &mut ShellApp, ctx: &Context, doc_id: Uuid, ids: Vec<Uuid>, is_unused_batch: bool,
) {
    if ids.is_empty() {
        return;
    }
    let Some(r) = app.session.ready() else {
        return;
    };
    let core = r.workspace.core.clone();
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::channel();
    app.delete_attachment_workers.push(rx);
    let _ = thread::Builder::new()
        .name("delete-attachments".into())
        .spawn(move || {
            let res = super::attachments::capture_attachment_backups(
                &core,
                doc_id,
                &ids,
                is_unused_batch,
            );
            let _ = tx.send(res);
            ctx.request_repaint();
        });
}

/// Poll finished attachment-backup capture jobs, perform the delete, and show a calm
/// `[Undo]` toast holding the captured restore payload (`M10`).
pub(crate) fn poll_delete_attachment_workers(app: &mut ShellApp, ctx: &Context) {
    if app.delete_attachment_workers.is_empty() {
        return;
    }
    let mut completed = Vec::new();
    let mut still_running = Vec::new();
    for rx in app.delete_attachment_workers.drain(..) {
        match rx.try_recv() {
            Ok(res) => completed.push(res),
            Err(mpsc::TryRecvError::Empty) => still_running.push(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }
    app.delete_attachment_workers = still_running;

    for res in completed {
        let fallback_name = app
            .session
            .ready()
            .and_then(|r| {
                let files = r.workspace.files.read().unwrap();
                res.ids
                    .first()
                    .and_then(|id| files.get_by_id(*id))
                    .map(|f| f.name.clone())
            })
            .unwrap_or_else(|| "attachment".to_string());

        let count = res.ids.len();
        if let Some(r) = app.session.ready_mut() {
            for &att_id in &res.ids {
                r.workspace.close_tabs_for_dest(att_id);
            }
            r.workspace
                .make_change(Change::Delete { ids: res.ids }, false);
            note_files_changed(r);
        }
        app.attachments_cache.invalidate_doc(res.doc_id);

        let msg = if res.is_unused_batch {
            if count == 1 {
                "Removed 1 unused attachment".to_string()
            } else {
                format!("Removed {count} unused attachments")
            }
        } else {
            let name = res
                .backups
                .first()
                .map(|b| b.name.as_str())
                .unwrap_or(fallback_name.as_str());
            format!("Removed \"{name}\"")
        };

        if !res.backups.is_empty() {
            app.toasts
                .info_restore_attachments(msg, "Undo", res.backups);
        } else {
            app.toasts.info(msg);
        }
        ctx.request_repaint();
    }
}

/// Recreate deleted attachment file(s) off-thread from an `[Undo]` toast payload (`M10`).
pub(crate) fn spawn_restore_attachments(
    app: &mut ShellApp, ctx: &Context, backups: Vec<super::attachments::DeletedAttachmentBackup>,
) {
    if backups.is_empty() {
        return;
    }
    let Some(r) = app.session.ready() else {
        return;
    };
    let core = r.workspace.core.clone();
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::channel();
    app.attach_workers.push(rx);
    let _ = thread::Builder::new()
        .name("restore-attachments".into())
        .spawn(move || {
            let res = super::attachments::restore_deleted_attachments(&core, &backups);
            let _ = tx.send(res);
            ctx.request_repaint();
        });
}

/// Push a Markdown text insertion into `doc_id` if it is the active writable Markdown or Thread tab.
fn insert_markdown_into_open_doc(
    app: &mut ShellApp, ctx: &Context, doc_id: Uuid, markdown: &str,
) -> bool {
    use workspace_rs::tab::ExtendedInput as _;
    use workspace_rs::tab::markdown_editor::{Event, Syntax, input::Region};

    let formatted_md = app.session.ready().and_then(|r| {
        let md = r.workspace.current_tab_markdown()?;
        if md.edit.file_id != doc_id
            || md.edit.renderer.readonly
            || md.edit.renderer.kind != Syntax::Markdown
        {
            return None;
        }
        let buf = &md.edit.renderer.buffer.current;
        let lo = buf.selection.0.min(buf.selection.1);
        let start_byte = buf.segs.offset_to_byte(lo).0;
        Some(super::attachments::format_attachment_insertion(
            &buf.text,
            start_byte,
            markdown,
        ))
    });
    if let Some(text) = formatted_md {
        ctx.push_markdown_event(Event::Replace {
            region: Region::Selection,
            text,
            advance_cursor: true,
        });
        ctx.request_repaint();
        return true;
    }

    if let Some(t) = app
        .session
        .ready_mut()
        .and_then(|r| r.workspace.current_tab_thread_mut())
    {
        if t.id == doc_id
            && !t.embedded
            && !matches!(t.host(), workspace_rs::tab::thread::Host::Elsewhere { .. })
        {
            let formatted = {
                let buf = &t.composer().renderer.buffer.current;
                let lo = buf.selection.0.min(buf.selection.1);
                let start_byte = buf.segs.offset_to_byte(lo).0;
                super::attachments::format_attachment_insertion(&buf.text, start_byte, markdown)
            };
            t.composer_mut().apply_platform_event(Event::Replace {
                region: Region::Selection,
                text: formatted,
                advance_cursor: true,
            });
            app.comments.thread_composer_focus_requested = true;
            ctx.request_repaint();
            return true;
        }
    }

    false
}

fn spawn_native_dialog(
    app: &mut ShellApp, ctx: &Context, work: impl FnOnce() -> NativeDialogResult + Send + 'static,
) {
    if app.native_dialog_rx.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    app.native_dialog_rx = Some(rx);
    let ctx = ctx.clone();
    // Set on the UI thread so a cancel-close during thread start is ignored.
    NATIVE_FILE_DIALOG.store(true, Ordering::SeqCst);
    thread::spawn(move || {
        let result = work();
        let _ = tx.send(result);
        ctx.request_repaint();
    });
}

fn export_files(app: &mut ShellApp, ctx: &Context, ids: &[Uuid]) {
    if ids.is_empty() {
        return;
    }
    let Some(r) = app.session.ready() else {
        return;
    };
    let files: Vec<_> = {
        let cache = r.workspace.files.read().unwrap();
        ids.iter()
            .filter_map(|id| cache.get_by_id(*id).cloned())
            .collect()
    };
    if files.is_empty() {
        return;
    }
    spawn_native_dialog(app, ctx, move || NativeDialogResult::Export {
        files,
        dest: FileDialog::new().pick_folder(),
    });
}

/// Asks where to save note `id` as a PDF, with any edits its open tab hasn't saved yet.
fn export_pdf(app: &mut ShellApp, ctx: &Context, id: Uuid) {
    if app.pdf_export_rx.is_some() {
        return;
    }
    let Some(r) = app.session.ready() else {
        return;
    };
    let Some(name) = r
        .workspace
        .files
        .read()
        .unwrap()
        .get_by_id(id)
        .map(|f| f.name.clone())
    else {
        return;
    };
    let text = r
        .workspace
        .tab_strip
        .iter()
        .filter(|session| session.place.dest == Destination::File(id))
        .find_map(|session| match &r.workspace.tabs.get(&session.id)?.content {
            ContentState::Open(content) => match content.clone_content()? {
                TabSaveContent::String(text) => Some(text),
                _ => None,
            },
            _ => None,
        });
    let stem = name.strip_suffix(".md").unwrap_or(&name).to_string();
    spawn_native_dialog(app, ctx, move || {
        let dest = FileDialog::new()
            .set_file_name(format!("{stem}.pdf"))
            .add_filter("PDF", &["pdf"])
            .save_file();
        NativeDialogResult::ExportPdf { id, text, dest }
    });
}

/// Draws note `id` as a PDF and writes it to `dest`, off the UI thread.
fn write_pdf(app: &mut ShellApp, ctx: &Context, id: Uuid, text: Option<String>, dest: PathBuf) {
    let Some(r) = app.session.ready() else {
        return;
    };
    let res = r.workspace.resources();
    let (tx, rx) = mpsc::channel();
    app.pdf_export_rx = Some(rx);
    let ctx = ctx.clone();
    thread::spawn(move || {
        let paper = workspace_rs::preview::pdf::Paper::of_locale();
        let written = workspace_rs::preview::pdf::render_pdf(&res, id, text, paper)
            .and_then(|pdf| std::fs::write(&dest, pdf).map_err(|e| e.to_string()));
        let _ = tx.send(written);
        ctx.request_repaint();
    });
}

pub(crate) fn poll_pdf_export(app: &mut ShellApp) {
    let Some(rx) = &app.pdf_export_rx else {
        return;
    };
    let written = match rx.try_recv() {
        Ok(written) => written,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => Err("the export stopped".into()),
    };
    app.pdf_export_rx = None;
    match written {
        Ok(()) => app.toasts.info("Exported as PDF"),
        Err(e) => {
            eprintln!("export pdf: {e}");
            app.toasts.error("Couldn’t export as PDF");
        }
    }
}

fn finish_export(app: &mut ShellApp, files: Vec<File>, dest: PathBuf) {
    let Some(r) = app.session.ready() else {
        return;
    };
    let core = r.workspace.core.clone();
    let mut failed = 0usize;
    for f in &files {
        if let Err(e) = core.export_files(f.id, dest.clone(), true, &None) {
            failed += 1;
            eprintln!("export {}: {e:?}", f.name);
        }
    }
    if failed > 0 {
        let msg = if failed == 1 {
            "Couldn’t export 1 file".into()
        } else {
            format!("Couldn’t export {failed} files")
        };
        app.toasts.error(msg);
    } else {
        app.toasts.info(format!(
            "Exported {} {}",
            files.len(),
            if files.len() == 1 { "item" } else { "items" }
        ));
    }
}

fn import_pick(app: &mut ShellApp, ctx: &Context) {
    // Off-thread: blocking NSOpenPanel inside the egui/wgpu frame crashes/quits
    // on cancel (spurious window-close). Same pattern as the old linux client.
    #[cfg(target_os = "macos")]
    let pick = super::macos_window::pick_files_and_folders;
    #[cfg(not(target_os = "macos"))]
    let pick = || FileDialog::new().pick_files();
    spawn_native_dialog(app, ctx, move || NativeDialogResult::Import(pick()));
}

/// Start `I2` non-blocking Transfer Tray planning in the background without opening a modal.
/// Clean drops/imports start automatically; colliding files surface inline Replace / Keep
/// rows in the bottom-right Transfer Tray; over-cap imports fall back to the capacity sheet.
fn start_import_tray(
    app: &mut ShellApp, ctx: &Context, paths: Vec<PathBuf>, explicit_dest: Option<Uuid>,
) {
    let Some((core, status, dest, dest_label)) = app.session.ready().map(|r| {
        let dest = explicit_dest.unwrap_or_else(|| dest_folder_for_import(r));
        let files = r.workspace.files.read().unwrap();
        let root = files.root().id;
        let lbl = if dest == root {
            "Home".to_owned()
        } else {
            files
                .get_by_id(dest)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "Home".to_owned())
        };
        (r.workspace.core.clone(), r.status.clone(), dest, lbl)
    }) else {
        return;
    };
    app.import_after_upgrade = None;
    let rx = workspace_rs::import::plan_in_background(core, paths.clone(), dest, status, ctx.clone());
    app.import_tray = Some(super::ImportTrayState::Planning { dest, dest_label, paths, rx });
}

/// Poll background `I2` Transfer Tray planning and either start clean imports immediately,
/// reveal inline collision rows, or escalate over-cap imports to the upgrade sheet.
pub(crate) fn poll_import_tray(app: &mut ShellApp, ctx: &Context) {
    let finished = match &app.import_tray {
        Some(super::ImportTrayState::Planning { rx, .. }) => rx.try_recv().ok(),
        _ => None,
    };
    let Some(res) = finished else {
        return;
    };
    let Some(super::ImportTrayState::Planning { dest, dest_label, paths, .. }) =
        app.import_tray.take()
    else {
        return;
    };

    match res {
        Err(e) => {
            eprintln!("import plan: {e}");
            app.toasts.error("The import couldn’t be read.");
        }
        Ok(plan) => {
            if plan.over_cap().is_some() {
                // Escalate over-cap imports to the full capacity/skip/upgrade modal.
                app.modal = Some(Modal::ImportParent {
                    paths,
                    dest: Some(dest),
                    plan: Some(plan),
                    planning: None,
                });
                return;
            }
            if plan.writes() == 0 {
                let msg = if plan.found_anything() {
                    "Already up to date."
                } else {
                    "Nothing to import."
                };
                app.toasts.info(msg);
                return;
            }
            let collisions: std::collections::HashMap<PathBuf, bool> = plan
                .plan
                .entries
                .iter()
                .filter(|e| matches!(e.action, lb::service::import_export::Action::Replace(_)))
                .map(|e| (e.disk_path.clone(), false))
                .collect();
            if collisions.is_empty() {
                import_plan(app, ctx, plan);
            } else {
                app.import_tray = Some(super::ImportTrayState::Conflicts {
                    plan,
                    dest_label,
                    replace: collisions,
                });
            }
        }
    }
}

/// Open the Import folder-picker sheet. Seeds `dest` from tree selection
/// (folder, or parent of a selected file), then the open tab, then home.
#[allow(dead_code)]
fn open_import_parent_sheet(app: &mut ShellApp, ctx: &Context, paths: Vec<PathBuf>) {
    let dest = app.session.ready().map(dest_folder_for_import);
    ctx.data_mut(|d| {
        d.remove::<std::collections::HashSet<Uuid>>(egui::Id::unique((
            "shell_folder_pick_exp",
            "shell_import_parent",
        )));
        d.remove::<bool>(super::tree::folder_tree_scroll_key("shell_import_parent"));
    });
    app.import_after_upgrade = None;
    app.modal = Some(Modal::ImportParent { paths, dest, plan: None, planning: None });
    replan_import(app, ctx);
}

/// Plan the open import again off the UI thread.
fn replan_import(app: &mut ShellApp, ctx: &Context) {
    let Some((core, status)) = app
        .session
        .ready()
        .map(|r| (r.workspace.core.clone(), r.status.clone()))
    else {
        return;
    };
    if let Some(Modal::ImportParent { paths, dest: Some(dest), planning, .. }) = &mut app.modal {
        *planning = Some(workspace_rs::import::plan_in_background(
            core,
            paths.clone(),
            *dest,
            status,
            ctx.clone(),
        ));
    }
}

/// A finished plan for the open sheet, or a held import the account now has room for.
pub(crate) fn import_event(app: &ShellApp) -> Option<A> {
    if let Some(Modal::ImportParent { planning: Some(rx), .. }) = &app.modal {
        return rx.try_recv().ok().map(A::ImportPlanned);
    }
    let (_, _, waiting_on) = app.import_after_upgrade.as_ref()?;
    let cap = app.session.ready()?.status.usage.data_cap.as_ref()?.exact;
    (cap > *waiting_on && app.modal.is_none()).then_some(A::ImportResume)
}

fn import_plan(app: &mut ShellApp, ctx: &Context, plan: workspace_rs::import::ImportPlan) {
    let Some(r) = app.session.ready_mut() else {
        return;
    };
    r.expanded.insert(plan.dest());
    let (core, status) = (r.workspace.core.clone(), r.status.clone());
    app.import_job = Some(workspace_rs::import::ImportJob::start(core, plan, status, ctx.clone()));
}

fn request_sync(app: &mut ShellApp, ctx: &Context) {
    if let Some(r) = app.session.ready_mut() {
        r.syncing = true;
        r.status_msg = "Syncing…".into();
        let core = r.workspace.core.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = core.sync();
            ctx.request_repaint();
        });
    }
}
fn persist_zen(app: &mut ShellApp) {
    // Disk: zen = sidebar collapsed at next launch.
    let _ = app.settings.write_zen_mode(!app.sidebar_open);
}

#[cfg(test)]
mod create_sheet_plan_tests {
    use super::{CreateLoc, create_sheet_plan};
    use lb::Uuid;

    fn ids() -> (Uuid, Uuid, Uuid) {
        (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3))
    }

    #[test]
    fn cmd_n_follows_open_tab() {
        let (root, _folder, doc_parent) = ids();
        let plan = create_sheet_plan(root, None, Some((doc_parent, "note.md".into())));
        assert_eq!(plan.loc, CreateLoc::Alongside);
        assert_eq!(plan.parent, Some(doc_parent));
        assert!(plan.alongside.is_some());
        assert!(plan.chosen.is_none());
    }

    #[test]
    fn folder_context_selects_chosen_and_keeps_alongside() {
        let (root, folder, doc_parent) = ids();
        let plan = create_sheet_plan(root, Some(folder), Some((doc_parent, "note.md".into())));
        assert_eq!(plan.loc, CreateLoc::Custom);
        assert_eq!(plan.parent, Some(folder));
        assert_eq!(plan.chosen, Some(folder));
        assert!(plan.alongside.is_some());
    }

    #[test]
    fn cmd_n_without_open_doc_is_root() {
        let (root, _, _) = ids();
        let plan = create_sheet_plan(root, None, None);
        assert_eq!(plan.loc, CreateLoc::Root);
        assert_eq!(plan.parent, Some(root));
        assert!(plan.alongside.is_none());
        assert!(plan.chosen.is_none());
    }

    #[test]
    fn file_context_selects_alongside_choose_unchosen() {
        let (root, _, doc_parent) = ids();
        let plan = create_sheet_plan(root, None, Some((doc_parent, "note.md".into())));
        assert_eq!(plan.loc, CreateLoc::Alongside);
        assert_eq!(plan.parent, Some(doc_parent));
        assert!(plan.alongside.is_some());
        assert!(plan.chosen.is_none());
    }

    #[test]
    fn folder_context_on_root_is_home() {
        let (root, _, doc_parent) = ids();
        let plan = create_sheet_plan(root, Some(root), Some((doc_parent, "note.md".into())));
        assert_eq!(plan.loc, CreateLoc::Root);
        assert_eq!(plan.parent, Some(root));
        assert!(plan.chosen.is_none());
        assert!(plan.alongside.is_some());
    }

    #[test]
    fn folder_context_without_open_doc_is_custom() {
        let (root, folder, _) = ids();
        let plan = create_sheet_plan(root, Some(folder), None);
        assert_eq!(plan.loc, CreateLoc::Custom);
        assert_eq!(plan.parent, Some(folder));
        assert_eq!(plan.chosen, Some(folder));
        assert!(plan.alongside.is_none());
    }
}

#[cfg(test)]
mod import_dest_tests {
    use super::import_dest_id;
    use lb::Uuid;

    fn ids() -> (Uuid, Uuid, Uuid) {
        (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3))
    }

    #[test]
    fn selected_folder_wins() {
        let (root, folder, tab_parent) = ids();
        assert_eq!(import_dest_id(root, Some((folder, true, root)), Some(tab_parent)), folder);
    }

    #[test]
    fn selected_file_uses_parent() {
        let (root, folder, file) = ids();
        assert_eq!(import_dest_id(root, Some((file, false, folder)), None), folder);
    }

    #[test]
    fn open_tab_when_nothing_selected() {
        let (root, _, tab_parent) = ids();
        assert_eq!(import_dest_id(root, None, Some(tab_parent)), tab_parent);
    }

    #[test]
    fn home_when_no_context() {
        let (root, _, _) = ids();
        assert_eq!(import_dest_id(root, None, None), root);
    }
}

#[cfg(test)]
mod rename_undo_tests {
    #[test]
    fn rewind_doc_history_to_inverts_rename_link_mend_cleanly() {
        use lb::io::documents::history::Edit;
        let orig = b"See [[Old Name]] for details.\n".to_vec();
        let after = b"See [[New Name]] for details.\n".to_vec();
        let edits = vec![Edit {
            at: 6,
            removed: b"Old Name".to_vec(),
            inserted: b"New Name".to_vec(),
        }];
        assert_eq!(super::rewind_edit_slices(&after, std::iter::once(edits.as_slice())), Some(orig));
    }
}

fn apply_fonts(app: &mut ShellApp, ctx: &Context) {
    let settings = &app.settings;
    workspace_rs::font::choose(settings.text_font.as_deref(), settings.code_font.as_deref());
    ctx.request_repaint();
    let _ = settings.to_file();
}

fn clear_backup_key_secrets(app: &mut ShellApp, ctx: &Context) {
    if let Ok(mut g) = app.account_qr.lock() {
        *g = super::AccountQrCache::Idle;
    }
    super::settings_account::clear_account_qr_texture(ctx);
}
