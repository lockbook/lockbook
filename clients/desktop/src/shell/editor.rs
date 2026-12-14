//! Shell attached tab strip + collapsed `44pt` Mirror Rail + Universal Object Bar
//! + Unified Folder / Recents / Shared / Search Tab or live Document Workspace.

use egui::{Align, Layout, Rect, Stroke, Ui, pos2, vec2};
use lb::Uuid;
use lb::model::access_info::UserAccessMode;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::search::BrowseMode;
use workspace_rs::tab::{ContentState, Destination, TabContent};

use crate::components::domain::{
    activity_view, file_history_view, folder_view, object_bar, thread_view,
};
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
use super::{sidebar, tabs};

pub fn show(
    app: &mut ShellApp, ui: &mut Ui, _t: &Theme, ds: &DesktopDs, queue: &mut Vec<Action>,
) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    tabs::show(app, ui, ds, queue);

    // Publish the full-window horizontal center so primary centered content
    // columns (Markdown notes, File History, Folder/Activity views, and
    // Threads) stay visually anchored when sidebars or sidecars toggle.
    let anchor_cx = ds::kit::space::stable_content_center_x(ui.ctx());
    workspace_rs::workspace::Workspace::set_content_anchor_center_x(ui.ctx(), Some(anchor_cx));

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
            Destination::File(id)
            | Destination::FileHistory { id, .. }
            | Destination::MindMap(id) => Some(*id),
            Destination::Search(st)
                if matches!(st.browse, BrowseMode::Folder | BrowseMode::FolderActivity) =>
            {
                if st.scope_path.is_empty() {
                    Some(files.root().id)
                } else {
                    files.by_path(&st.scope_path).map(|f| f.id)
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

    // Helper evaluated AFTER `object_bar::show` so clicking away from an active
    // inline rename directly into the workspace/composer unlocks keys on the same frame.
    let should_withhold_workspace_keys = |app: &ShellApp, ctx: &egui::Context| {
        app.modal.is_some()
            || app.command_palette.open
            || app.inline_rename_active()
            || app.sidebar_focused
            || app.comments.composer_has_focus(ctx)
    };

    // ── Case 1: Unified First-Class Folder / Activity / Recents / Shared / Mixed Search Tab ──
    if let Some(Destination::Search(search_state)) = active_dest {
        if let Some(ready) = app.session.ready_mut() {
            ready.workspace.sidebar_open = app.sidebar_open;
            ready.workspace.show_markdown_toolbar = app.settings.show_formatting_bar;
            ready.workspace.begin_host_frame(ui.ctx());
        }

        let (root_id, folder_id, folder_title) = app
            .session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                let root_id = files.root().id;
                let fid = if search_state.scope_path.is_empty() {
                    root_id
                } else {
                    files
                        .by_path(&search_state.scope_path)
                        .map(|f| f.id)
                        .unwrap_or(root_id)
                };
                let title = if fid == root_id {
                    "Home".to_string()
                } else {
                    files
                        .get_by_id(fid)
                        .map(|f| f.name.clone())
                        .unwrap_or_else(|| "Home".to_string())
                };
                (root_id, fid, title)
            })
            .unwrap_or_else(|| (Default::default(), Default::default(), "Home".to_string()));

        let (target, archived_folder_banner_id) = match search_state.browse {
            BrowseMode::Recents => (object_bar::ObjectBarTarget::Recents, None),
            BrowseMode::Shared => (
                object_bar::ObjectBarTarget::Shared {
                    by_me: app.folder_view.shared_dir == folder_view::SharedDirection::ByMe,
                },
                None,
            ),
            BrowseMode::Archive => {
                if search_state.scope_path.is_empty() {
                    (object_bar::ObjectBarTarget::Archive, None)
                } else {
                    let fid = app.session.ready().and_then(|r| {
                        let files = r.workspace.files.read().unwrap();
                        files.by_path(&search_state.scope_path).map(|f| f.id)
                    });
                    match fid {
                        Some(id) => (object_bar::ObjectBarTarget::ArchiveFolder(id), Some(id)),
                        None => (object_bar::ObjectBarTarget::Archive, None),
                    }
                }
            }
            BrowseMode::Folder | BrowseMode::FolderActivity => {
                (object_bar::ObjectBarTarget::File(folder_id), None)
            }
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
                body_rect =
                    Rect::from_min_max(pos2(body_rect.left(), body_rect.top() + banner_h), body_rect.max);
            }
        }

        let saved_events =
            withhold_keyboard_events(ui.ctx(), should_withhold_workspace_keys(app, ui.ctx()));
        if search_state.browse == BrowseMode::FolderActivity
            && search_state.query.trim().is_empty()
        {
            activity_view::show(
                app,
                ui,
                ds,
                &content_ds,
                body_rect,
                folder_id,
                root_id,
                &folder_title,
                queue,
            );
        } else {
            folder_view::show(app, ui, ds, &content_ds, body_rect, search_state, queue);
        }
        restore_keyboard_events(ui.ctx(), saved_events);

        let failures = if let Some(ready) = app.session.ready_mut() {
            let out = ready.workspace.end_host_frame(ui.ctx());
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

    // ── Case 1b: Pure `DH3` File History & Real-Editor Diff View (`Destination::FileHistory`) ──
    if let Some(Destination::FileHistory { id, from, to }) = active_dest {
        if let Some(ready) = app.session.ready_mut() {
            ready.workspace.sidebar_open = app.sidebar_open;
            ready.workspace.show_markdown_toolbar = app.settings.show_formatting_bar;
            ready.workspace.begin_host_frame(ui.ctx());
        }

        let bar_rect = Rect::from_min_size(rest.min, vec2(rest.width(), object_bar::OBJECT_BAR_H));
        let body_rect = Rect::from_min_max(pos2(rest.left(), bar_rect.bottom()), rest.max);

        let mut scopes = std::mem::take(&mut app.command_scopes);
        object_bar::show(
            app,
            ui,
            ds,
            &content_ds,
            bar_rect,
            object_bar::ObjectBarTarget::File(id),
            &mut scopes,
            queue,
        );
        app.command_scopes = scopes;

        let saved_events =
            withhold_keyboard_events(ui.ctx(), should_withhold_workspace_keys(app, ui.ctx()));
        let saved_theme = push_editor_accent_theme(ui.ctx(), active_color, &content_ds);
        file_history_view::show(
            app,
            ui,
            ds,
            &content_ds,
            active_color,
            body_rect,
            id,
            from,
            to,
            queue,
        );
        ui.ctx().set_lb_theme(saved_theme);
        restore_keyboard_events(ui.ctx(), saved_events);

        let failures = if let Some(ready) = app.session.ready_mut() {
            let out = ready.workspace.end_host_frame(ui.ctx());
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

    // ── Case 2: Design-System Thread Tab (`.thread` harness session, including `Loading`) ──
    // Route `.thread` files directly to `thread_view` even while `ContentState::Loading` so
    // `workspace.show` NEVER paints the legacy thread UI for a single frame (`M15`).
    let is_thread_dest = match active_dest {
        Some(Destination::File(file_id)) => app.session.ready().is_some_and(|r| {
            let is_open = r.workspace.current_tab().is_some_and(|t| {
                matches!(t.content, ContentState::Open(TabContent::Thread(_)))
            });
            if is_open {
                return true;
            }
            let files = r.workspace.files.read().unwrap();
            files.get_by_id(file_id).is_some_and(|f| {
                f.is_document()
                    && workspace_rs::show::DocType::from_name(&f.name)
                        == workspace_rs::show::DocType::Thread
            })
        }),
        _ => false,
    };
    if let (Some(Destination::File(file_id)), true) = (active_dest.clone(), is_thread_dest) {
        if let Some(ready) = app.session.ready_mut() {
            ready.workspace.sidebar_open = app.sidebar_open;
            ready.workspace.show_markdown_toolbar = app.settings.show_formatting_bar;
            ready.workspace.begin_host_frame(ui.ctx());
        }

        let bar_rect = Rect::from_min_size(rest.min, vec2(rest.width(), object_bar::OBJECT_BAR_H));
        let mut body_rect = Rect::from_min_max(pos2(rest.left(), bar_rect.bottom()), rest.max);
        app.last_doc_canvas_rect = Some((file_id, body_rect));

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

        if let Some(banner_h) =
            maybe_paint_archived_banner(app, ui, &content_ds, body_rect, file_id, false, queue)
        {
            body_rect =
                Rect::from_min_max(pos2(body_rect.left(), body_rect.top() + banner_h), body_rect.max);
        }

        let col_pref = app
            .session
            .ready()
            .map(|r| r.workspace.cfg.get_column_width())
            .unwrap_or(900.0);
        let current_user = app
            .session
            .ready()
            .map(|r| r.workspace.account.username.clone())
            .unwrap_or_default();
        let wide_sidecar_capable =
            body_rect.width() >= crate::components::domain::comments::THREAD_SIDECAR_MIN_W;
        let thread_sidecar_layout = crate::components::domain::comments::prepare_thread_frame(
            app, ui, file_id, body_rect,
        );
        let thread_rect = thread_sidecar_layout.editor_rect;

        // Only withhold keys from the thread canvas if a shell overlay OR the wide/inline
        // comment composer holds focus (on narrow inline mode, the inline composer renders
        // inside `thread_view::show` and needs keyboard events directly!).
        let withhold_for_thread = app.modal.is_some()
            || app.command_palette.open
            || app.inline_rename_active()
            || app.sidebar_focused
            || (wide_sidecar_capable && app.comments.composer_has_focus(ui.ctx()));
        let saved_events = withhold_keyboard_events(ui.ctx(), withhold_for_thread);
        let mut turn_numbers: std::collections::HashMap<Uuid, usize> =
            std::collections::HashMap::new();
        let mut thread_view_out = thread_view::ThreadViewOutput::default();
        let mut thread_user_scrolled = false;
        // Temporarily override workspace theme accent to match `content_ds` so
        // the composer caret, composer inline code, selection wash, and assistant
        // inline code/links all share one crisp hue with the comment composer (`N2`).
        let saved_theme = push_editor_accent_theme(ui.ctx(), active_color, &content_ds);
        if let Some(ready) = app.session.ready_mut() {
            if let Some(tab) = ready.workspace.current_tab_mut() {
                tab.apply_reveal();
                match &mut tab.content {
                    ContentState::Open(TabContent::Thread(thread)) => {
                        thread_view_out = thread_view::show(
                            ui,
                            &content_ds,
                            thread,
                            &mut app.comments,
                            &current_user,
                            wide_sidecar_capable,
                            thread_rect,
                            col_pref,
                            queue,
                        );
                        thread_user_scrolled = thread.user_scrolled;
                        for (idx, row) in thread.rows().iter().enumerate() {
                            turn_numbers.insert(row.view.id, idx + 1);
                        }
                    }
                    ContentState::Loading(_) => {
                        thread_view::show_loading(ui, &content_ds, thread_rect, col_pref);
                    }
                    ContentState::Failed(err) => {
                        thread_view::show_failed(
                            ui,
                            &content_ds,
                            thread_rect,
                            col_pref,
                            &format!("{err:?}"),
                        );
                    }
                    ContentState::Open(_) => {}
                }
            }
            if thread_user_scrolled {
                ready.workspace.note_fragment_left(true);
            }
        }
        ui.ctx().set_lb_theme(saved_theme);
        restore_keyboard_events(ui.ctx(), saved_events);
        app.toast_bottom_clearance = thread_view_out.dock_clearance;

        for (op, optimistic) in thread_view_out.comment_writes {
            crate::components::domain::comments::submit_comment_op(
                app,
                ui.ctx(),
                file_id,
                op,
                optimistic,
            );
        }

        if thread_sidecar_layout.sidecar_rect.is_some() {
            crate::components::domain::comments::show_for_thread(
                app,
                ui,
                &content_ds,
                file_id,
                thread_sidecar_layout,
                &turn_numbers,
                queue,
            );
        }

        let failures = if let Some(ready) = app.session.ready_mut() {
            let out = ready.workspace.end_host_frame(ui.ctx());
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

    // ── Case 3: Document or Mind Map Tab (with Universal Object Bar directly above) or Empty Welcome ──
    let mut workspace_rect = rest;
    let mut force_read_only: Option<bool> = None;
    if let Some(Destination::File(file_id) | Destination::MindMap(file_id)) = active_dest {
        let bar_rect = Rect::from_min_size(rest.min, vec2(rest.width(), object_bar::OBJECT_BAR_H));
        workspace_rect = Rect::from_min_max(pos2(rest.left(), bar_rect.bottom()), rest.max);
        let is_doc = app
            .session
            .ready()
            .and_then(|r| {
                r.workspace
                    .files
                    .read()
                    .unwrap()
                    .get_by_id(file_id)
                    .map(|f| f.is_document())
            })
            .unwrap_or(false);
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

        if let Some(banner_h) =
            maybe_paint_archived_banner(app, ui, &content_ds, workspace_rect, file_id, false, queue)
        {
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
    }

    let sidebar_open = app.sidebar_open;
    let show_formatting_bar = app.settings.show_formatting_bar;
    let sidebar_focused = app.sidebar_focused;
    // Collect live remote collaborator cursors for the active Markdown document (`C2` gutter + carets).
    // Native v3 live cursors take precedence over `dev_sidecar` presence heartbeats for the same
    // collaborator so v3 live tabs and `dev_sidecar` never double-paint or fight over cursors.
    let live_v3_peers: Vec<workspace_rs::tab::live::PeerCursor> = match (&active_dest, app.session.ready()) {
        (Some(Destination::File(file_id)), Some(r)) => r
            .workspace
            .current_tab()
            .filter(|tab| tab.destination.backing_file() == Some(*file_id))
            .and_then(|tab| {
                let live = tab.live.as_ref()?;
                let md = tab.markdown()?;
                Some(live.cursors(ui.ctx(), &md.edit.renderer.buffer.current))
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let sidecar_md_peers: Vec<workspace_rs::tab::markdown_editor::RemotePeerCursor> =
        if app.presence.is_empty() {
            Vec::new()
        } else {
            match (&active_dest, app.session.ready()) {
                (Some(Destination::File(file_id)), Some(r)) => {
                    let files = r.workspace.files.read().unwrap();
                    app.presence
                        .peers_on_file(&*files, *file_id)
                        .into_iter()
                        .filter_map(|p| {
                            let offset = p.cursor_offset?;
                            Some(workspace_rs::tab::markdown_editor::RemotePeerCursor {
                                username: p.username.clone(),
                                offset,
                                selection_end: p.selection_end,
                                editing: p.activity == lb::model::api::PresenceActivity::Editing,
                            })
                        })
                        .collect()
                }
                _ => Vec::new(),
            }
        };
    let remote_md_peers = merge_remote_peer_cursors(live_v3_peers, sidecar_md_peers);
    let active_md_doc = match active_dest {
        Some(Destination::File(file_id))
            if app
                .session
                .ready()
                .and_then(|r| r.workspace.current_tab_markdown())
                .is_some_and(|md| md.edit.file_id == file_id) =>
        {
            Some(file_id)
        }
        _ => None,
    };
    let md_sidecar_layout = active_md_doc.map(|file_id| {
        crate::components::domain::comments::prepare_markdown_frame(app, ui, file_id, workspace_rect)
    });
    let effective_ws_rect = md_sidecar_layout
        .map(|l| l.editor_rect)
        .unwrap_or(workspace_rect);

    let withhold_doc_keys = should_withhold_workspace_keys(app, ui.ctx());
    let failures = {
        let Some(ready) = app.session.ready_mut() else {
            return;
        };

        if let Some(ro) = force_read_only {
            ready.workspace.set_current_tab_read_only(ro);
        }
        if let Some(md) = ready.workspace.current_tab_markdown_mut() {
            md.edit.remote_peers = remote_md_peers;
            md.use_host_peer_carets = true;
            md.anchor_center_x = Some(anchor_cx);
            md.suppress_selection_toolbar =
                md_sidecar_layout.is_some_and(|l| l.is_overlay && l.sidecar_rect.is_some());
        }

        ready.workspace.desktop_tab_policy = true;
        ready.workspace.empty_vault_welcome = true;
        ready.workspace.delegate_clip_attachments = true;
        ready.workspace.sidebar_open = sidebar_open;
        ready.workspace.show_markdown_toolbar = show_formatting_bar;
        ready.workspace.trackpad_history_swipe = trackpad_history_swipe();
        ready.workspace.focused_parent = ready.workspace.current_tab_id();

        let saved_events = withhold_keyboard_events(ui.ctx(), withhold_doc_keys);

        // Temporarily override workspace theme accent to match `content_ds`
        // (folder accent + DesktopDs readable `text_low()` ink), restoring the
        // user's global theme immediately after so global chrome, modals,
        // sidebar, and subsequent frames stay on the global accent (`N2`).
        let saved_theme = push_editor_accent_theme(ui.ctx(), active_color, &content_ds);
        let (out, _) = place_at(ui, effective_ws_rect, Layout::top_down(Align::Min), |ui| {
            ready.workspace.show(ui)
        });
        ui.ctx().set_lb_theme(saved_theme);

        // If the sidebar still owns focus (e.g. a document was just opened by
        // clicking a tree row and initialized on this frame), prevent the editor's
        // first-frame `self.focus()` from stealing keyboard focus away from the tree.
        if sidebar_focused {
            if let Some(md) = ready.workspace.current_tab_markdown_mut() {
                md.surrender_focus(ui.ctx());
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

        for pasted in out.pasted_attachments {
            match pasted {
                workspace_rs::output::PastedAttachment::Bytes { doc_id, name, data } => {
                    queue.push(Action::AttachBytes {
                        doc_id,
                        name,
                        bytes: data,
                        insert_link: true,
                    });
                }
                workspace_rs::output::PastedAttachment::Paths { doc_id, paths } => {
                    queue.push(Action::AttachPaths { doc_id, paths, insert_link: true });
                }
            }
        }

        out.failure_messages
    };
    if let (Some(file_id), Some(sidecar_layout)) = (active_md_doc, md_sidecar_layout) {
        crate::components::domain::comments::show_for_markdown(
            app,
            ui,
            &content_ds,
            file_id,
            sidecar_layout,
            queue,
        );
    }
    for msg in failures {
        app.toasts.error(msg);
    }
}

/// Temporarily override the workspace editor theme so its active accent ink
/// matches `content_ds.cs.accent().text_low()` (for both colored folders and
/// uncolored files using the global accent), keeping Markdown notes, `.thread`
/// composers, File History, and comment composers on one crisp hue (`N2`).
fn push_editor_accent_theme(
    ctx: &egui::Context, active_color: Option<lb::model::file::FileColor>, content_ds: &DesktopDs,
) -> Theme {
    use workspace_rs::theme::palette_v2::{Mode, Palette};

    let saved = ctx.get_lb_theme();
    let mut themed = match active_color {
        Some(c) => saved.with_accent(ds::palette_from_file_color(c)),
        None => saved,
    };
    if content_ds.cs.seed.accent != ds::kit::color::Accent::Ink
        && !matches!(themed.accent_hue, Palette::Black | Palette::White)
    {
        let unified = content_ds.cs.accent().text_low();
        match themed.current {
            Mode::Light => *themed.dim.get_color_mut(themed.accent_hue) = unified,
            Mode::Dark => *themed.bright.get_color_mut(themed.accent_hue) = unified,
        }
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

    if !is_folder {
        let hist_btn = Button::ghost(&ds.cs, "History")
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(ground)
            .icon(phosphor::CLOCK_COUNTER_CLOCKWISE)
            .id(ui.make_persistent_id(("arch_banner_history", file_id)));
        let hist_sz = hist_btn.measure_size(ui);
        let hist_r = Rect::from_center_size(
            pos2(right_x - hist_sz.x * 0.5, cy),
            vec2(hist_sz.x, btn_h),
        );
        let hist_resp = hist_btn.show_in(ui, hist_r);
        if activated(&hist_resp) {
            queue.push(A::OpenFileHistory { id: file_id, from: None, to: None });
        }
        right_x = hist_r.left() - 12.0;
    } else {
        right_x -= 6.0;
    }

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

/// Merge native v3 live peer cursors with `dev_sidecar` presence cursors for
/// Desktop's unified `C2` margin gutter + flagless caret renderer.
///
/// Live v3 cursors take precedence over sidecar heartbeats for the same
/// collaborator username so both sources never fight or double-paint.
fn merge_remote_peer_cursors(
    live_peers: Vec<workspace_rs::tab::live::PeerCursor>,
    sidecar_peers: Vec<workspace_rs::tab::markdown_editor::RemotePeerCursor>,
) -> Vec<workspace_rs::tab::markdown_editor::RemotePeerCursor> {
    let mut merged: Vec<workspace_rs::tab::markdown_editor::RemotePeerCursor> = live_peers
        .into_iter()
        .map(|peer| {
            let (anchor, head) = peer.selection;
            workspace_rs::tab::markdown_editor::RemotePeerCursor {
                username: peer.name,
                offset: head.0,
                selection_end: (anchor != head).then_some(anchor.0),
                editing: peer.moved.elapsed().as_secs_f32() < 4.0,
            }
        })
        .collect();
    for peer in sidecar_peers {
        if !merged.iter().any(|live| live.username == peer.username) {
            merged.push(peer);
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb::model::file::FileColor;
    use lb::model::text::offset_types::Grapheme;
    use workspace_rs::tab::live::PeerCursor;
    use workspace_rs::tab::markdown_editor::RemotePeerCursor;
    use workspace_rs::theme::palette_v2::Mode;

    #[test]
    fn merge_remote_peer_cursors_prefers_live_v3_and_preserves_sidecar_only_peers() {
        let now = std::time::Instant::now();
        let live = vec![PeerCursor {
            name: "parth".into(),
            color: egui::Color32::from_rgb(0, 200, 120),
            selection: (Grapheme(3), Grapheme(11)),
            moved: now,
        }];
        let sidecar = vec![
            RemotePeerCursor {
                username: "parth".into(),
                offset: 1,
                selection_end: None,
                editing: false,
            },
            RemotePeerCursor {
                username: "smail".into(),
                offset: 42,
                selection_end: Some(48),
                editing: true,
            },
        ];

        let merged = merge_remote_peer_cursors(live, sidecar);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].username, "parth");
        assert_eq!(merged[0].offset, 11);
        assert_eq!(merged[0].selection_end, Some(3));
        assert!(merged[0].editing);
        assert_eq!(merged[1].username, "smail");
        assert_eq!(merged[1].offset, 42);
        assert_eq!(merged[1].selection_end, Some(48));
        assert!(merged[1].editing);
    }

    #[test]
    fn editor_accent_theme_unifies_with_desktop_ds_text_low() {
        for (label, mode) in [("light", Mode::Light), ("dark", Mode::Dark)] {
            let ctx = egui::Context::default();
            ctx.set_lb_theme(Theme::default(mode));
            let base_ds = DesktopDs::resolve(&ctx);
            for color in ds::ALL_FILE_COLORS {
                let content_ds = base_ds.with_file_color(Some(color));
                let saved = push_editor_accent_theme(&ctx, Some(color), &content_ds);
                let active = ctx.get_lb_theme();
                if color == FileColor::Mono {
                    assert_eq!(active.accent(), active.neutral_fg());
                } else {
                    assert_eq!(
                        active.accent(),
                        content_ds.cs.accent().text_low(),
                        "{label} {color:?} editor accent must match DesktopDs text_low()"
                    );
                }
                ctx.set_lb_theme(saved);
                assert_eq!(ctx.get_lb_theme().accent_hue, saved.accent_hue);
            }
        }
    }
}
