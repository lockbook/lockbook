//! Universal Object Bar (`40pt`) rendered directly below the attached tab strip
//! across Notes, Drawings, PDFs, Images, and Folder / Recents / Shared tabs.
//!
//! Combines clickable breadcrumbs (with the real Lockbook logo for Root), a
//! collaborator & info popover anchored to a calm `USERS` (+ count) trigger
//! when offline or an overlapping `O1` live presence ring stack when peers are
//! active, Pin toggle (files & folders), persisted `Aa` formatting bar toggle,
//! active `Source ×` exit pill, `Outline` toggle (when headings exist), and a
//! unified `•••` trigger that opens the searchable contextual Action Panel
//! (`⌘K`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use egui::{
    Area, Color32, CornerRadius, Id, Order, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2,
};
use lb::Uuid;
use lb::model::file::ShareMode;
use lb::model::meta::FileColor;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::show::DocType;

use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::file_icons::{FileIconVariant, paint_file_icon},
    kit::space::Space as DsSpace,
    kit::text::{Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, claim, display_file_name, phosphor};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::commands::{
    Command, CommandId, CommandScope, CommandScopeStack, Keymap, file_lifecycle_commands,
};
use crate::shell::ops::is_pinned_item;
use crate::shell::prefs::format_bytes;

/// Matches the `40pt` titleband cadence while giving uniform `30pt`
/// `ButtonSize::Compact` controls `5pt` of clean vertical air on both sides.
pub const OBJECT_BAR_H: f32 = 40.0;
const BAR_BTN_H: f32 = ButtonSize::Compact.height();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectBarTarget {
    /// Any document or folder (including vault root).
    File(Uuid),
    /// Unified Recents browse tab.
    Recents,
    /// Unified Shared browse tab (`by_me = true` when viewing outgoing shares).
    Shared { by_me: bool },
    /// Unified Archive browse tab (top-level).
    Archive,
    /// Inspecting an archived folder inside Archive browse mode.
    ArchiveFolder(Uuid),
}

#[derive(Clone)]
struct CrumbSeg {
    id: Option<Uuid>,
    label: String,
    is_root: bool,
    is_leaf: bool,
    /// Optional leading phosphor icon (e.g. `phosphor::ARCHIVE` on Archive root).
    leading_icon: Option<&'static str>,
    /// Clicking navigates back to top-level Archive view.
    nav_archive: bool,
}

#[derive(Clone)]
struct SharePerson {
    username: String,
    mode: ShareMode,
}

struct ObjectMeta {
    id: Option<Uuid>,
    name: String,
    is_folder: bool,
    is_root: bool,
    in_files: bool,
    is_markdown: bool,
    is_thread: bool,
    is_archived: bool,
    is_archive_hub: bool,
    archived_ancestor: Option<(Uuid, String)>,
    pinned: bool,
    updated_relative: String,
    last_modified_ms: i64,
    last_modified_by: String,
    direct_items: usize,
    direct_subfolders: usize,
    attachment_count: usize,
    size_bytes: u64,
    people: Vec<SharePerson>,
    crumbs: Vec<CrumbSeg>,
    explicit_color: Option<FileColor>,
    resolved_color: Option<ds::ResolvedFileColor>,
    color_source_name: Option<String>,
}

fn info_popover_id() -> Id {
    Id::unique("shell_object_info_popover")
}

/// Paint the Universal Object Bar inside `rect` and push the active object's
/// [`CommandScope`] onto `scopes`.
#[allow(clippy::too_many_arguments)]
pub fn show(
    app: &mut ShellApp, ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, rect: Rect,
    target: ObjectBarTarget, scopes: &mut CommandScopeStack, queue: &mut Vec<Action>,
) {
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let Some(meta) = resolve_meta(app, target) else {
        claim(ui, rect);
        return;
    };

    // Background + quiet bottom hairline separating chrome from canvas.
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // Read document-level view state (Source / Outline) when viewing a file tab.
    let (source_offered, source_on, outline_offered, outline_on) = if !meta.is_folder {
        app.session
            .ready()
            .map(|r| {
                let s_off = r.workspace.source_offered();
                let s_on = r.workspace.source_on();
                let (o_off, o_on) = r
                    .workspace
                    .current_tab_markdown()
                    .map(|md| (md.outline_offered, r.workspace.cfg.get_sidecar_open()))
                    .unwrap_or_default();
                (s_off, s_on, o_off, o_on)
            })
            .unwrap_or_default()
    } else {
        (false, false, false, false)
    };

    // Emit command scope for the unified `•••` / `⌘K` contextual Action Panel.
    let object_commands =
        build_object_commands(app, &meta, source_offered, source_on, outline_offered, outline_on);
    if !object_commands.is_empty() {
        let scope_title = if meta.is_root {
            "Home".to_string()
        } else if meta.is_folder {
            format!("Folder · {}", meta.name)
        } else {
            display_file_name(&meta.name).to_string()
        };
        scopes.push_inner(CommandScope {
            title: scope_title,
            tag: if meta.is_folder { "Folder".to_string() } else { "File".to_string() },
            commands: object_commands.clone(),
        });
    }

    let h_pad = DsSpace::S12.pts();
    let cy = rect.center().y;
    let gap = 2.0;

    // ── Right cluster (laid out right-to-left using each Button's exact measured size) ──
    let mut right_x = rect.right() - h_pad;
    let mut has_canvas_group = false;

    // 1) Unified `•••` trigger → opens the searchable contextual Action Panel (`⌘K`).
    if !object_commands.is_empty() {
        let actions_open = app.command_palette.open && app.command_palette.anchor.is_some();
        let cmdk_kbd = keymap
            .label(CommandId::NavCommandPalette)
            .unwrap_or_else(|| ds::cmd_shortcut("K"));
        let (slot, resp) = show_bar_button(
            ui,
            ds,
            &mut right_x,
            cy,
            gap,
            Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::DOTS_THREE)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .selected(actions_open)
                .id(ui.make_persistent_id("obj_actions_btn")),
            if actions_open { "" } else { "Actions" },
            if actions_open { None } else { Some(cmdk_kbd.as_str()) },
        );
        if activated(&resp) {
            queue.push(A::ToggleActionsMenu(slot));
        }
        has_canvas_group = true;
    }

    // 1b) `SW2` Animated Hybrid Expansion Folder View Switcher (`Files | Activity | Mind Map`).
    if let Some((folder_id, view_mode)) = super::view_switcher::active_folder_view(app, target) {
        super::view_switcher::show_in_bar(
            ui,
            ds,
            &mut right_x,
            cy,
            gap,
            folder_id,
            view_mode,
            queue,
        );
        has_canvas_group = true;
    }

    // 2) Outline toggle (shown when the document has headings; Duotone active morph).
    if outline_offered {
        let kbd = keymap.label(CommandId::ViewToggleOutline);
        let (_, resp) = show_bar_button(
            ui,
            ds,
            &mut right_x,
            cy,
            gap,
            Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::LIST_DASHES)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .selected(outline_on)
                .icon_morph(true)
                .id(ui.make_persistent_id("obj_outline_btn")),
            "Outline",
            kbd.as_deref(),
        );
        if activated(&resp) {
            queue.push(A::ToggleSidecar);
        }
        has_canvas_group = true;
    }

    // 3) Active `Source ×` exit pill (shown ONLY while Source mode is ON; otherwise in Actions).
    if source_offered && source_on {
        let kbd = keymap.label(CommandId::ViewToggleSource);
        let (_, resp) = show_bar_button(
            ui,
            ds,
            &mut right_x,
            cy,
            gap,
            Button::ghost(&ds.cs, "Source")
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .trailing_icon(phosphor::X)
                .selected(true)
                .id(ui.make_persistent_id("obj_source_exit_btn")),
            "Exit source mode",
            kbd.as_deref(),
        );
        if activated(&resp) {
            queue.push(A::ToggleSource);
        }
        has_canvas_group = true;
    }

    // 4) `AT1` Conditional `[ 📎 N ]` Note & Thread Attachments pill + unified popover.
    if let Some(id) = meta.id.filter(|_| !meta.is_folder && !meta.is_root) {
        if crate::components::domain::attachments::show_object_bar_control(
            app,
            ui,
            ds,
            id,
            meta.is_markdown,
            meta.is_thread,
            &mut right_x,
            cy,
            gap,
            rect.bottom(),
            queue,
        ) {
            has_canvas_group = true;
        }
    }

    // Subtle hairline divider between canvas/actions cluster and object metadata (`Pin` + `Share`).
    let has_meta_group = meta.id.is_some_and(|_| !meta.is_root && !meta.is_archived);
    if has_canvas_group && has_meta_group {
        right_x -= 4.0;
        ui.painter().vline(
            right_x,
            (cy - 7.0)..=(cy + 7.0),
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
        right_x -= 6.0;
    }

    // 5) Pin toggle (active documents & non-root folders in Files; Duotone active morph).
    if let Some(id) = meta.id.filter(|_| !meta.is_root && meta.in_files && !meta.is_archived) {
        let kbd = keymap.label(CommandId::FilePin);
        let btn = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PUSH_PIN)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .selected(meta.pinned)
            .icon_morph(true)
            .id(ui.make_persistent_id("obj_pin_btn"));
        let (_, resp) = show_bar_button(
            ui,
            ds,
            &mut right_x,
            cy,
            gap,
            btn,
            if meta.pinned { "Unpin" } else { "Pin" },
            kbd.as_deref(),
        );
        if activated(&resp) {
            queue.push(A::TogglePin(id));
        }
    }

    // 6) Collaborator / Info Popover trigger (`USERS` or `USERS + count` with Duotone active morph).
    let mut popover_anchor: Option<Pos2> = None;
    let mut popover_trigger: Option<Rect> = None;
    if let Some(id) = meta.id.filter(|_| !meta.is_root && !meta.is_archived) {
        let open = is_info_popover_open(ui.ctx(), id);
        let (slot, resp) = match resolve_share_trigger(0, meta.people.len()) {
            ShareTriggerKind::LivePresence | ShareTriggerKind::Unshared { .. } => {
                let tooltip = "Info & sharing";
                show_bar_button(
                    ui,
                    ds,
                    &mut right_x,
                    cy,
                    gap,
                    Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::USERS)
                        .style(ds.btn)
                        .size(ButtonSize::Compact)
                        .ground(SurfaceGround::Canvas)
                        .selected(open)
                        .icon_morph(true)
                        .id(ui.make_persistent_id("obj_share_info_btn")),
                    if open { "" } else { tooltip },
                    None,
                )
            }
            ShareTriggerKind::SharedQuiet { label, tooltip } => show_bar_button(
                ui,
                ds,
                &mut right_x,
                cy,
                gap,
                Button::ghost(&ds.cs, &label)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .icon(phosphor::USERS)
                    .selected(open)
                    .icon_morph(true)
                    .id(ui.make_persistent_id("obj_share_info_btn")),
                if open { "" } else { &tooltip },
                None,
            ),
        };
        if activated(&resp) {
            crate::components::domain::attachments::close_popover(ui.ctx());
            toggle_info_popover(ui.ctx(), id);
        }
        if is_info_popover_open(ui.ctx(), id) {
            popover_anchor = Some(pos2(slot.right(), slot.bottom() + 6.0));
            popover_trigger = Some(slot);
        }
    }

    // ── Left cluster: interactive breadcrumbs (with `C1`/`R1` inline leaf title edit) ──
    let crumbs_right = (right_x - 8.0).max(rect.left() + h_pad + 40.0);
    let crumbs_rect = Rect::from_min_max(
        pos2(rect.left() + h_pad, rect.top()),
        pos2(crumbs_right, rect.bottom()),
    );
    let _ = paint_breadcrumbs(
        &mut app.inline_rename,
        ui,
        global_ds,
        ds,
        &keymap,
        crumbs_rect,
        &meta.crumbs,
        meta.is_archived,
        queue,
    );

    // ── Render Collaborator & Info Popover if open ──
    if let (Some(id), Some(anchor), Some(trigger)) = (meta.id, popover_anchor, popover_trigger) {
        show_info_popover(app, ui.ctx(), global_ds, ds, &meta, id, anchor, trigger, queue);
    }

    claim(ui, rect);
}

/// Paint a calm read-only Universal Object Bar for an external `Destination::LocalFile`
/// showing its filename, parent path, Read-only badge, and Reveal / Open in OS buttons.
pub fn show_local_file(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, path: &std::path::Path, queue: &mut Vec<Action>,
) {
    ui.painter().rect_filled(rect, 0.0, ds.cs.neutral.app_bg());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let h_pad = DsSpace::S12.pts();
    let cy = rect.center().y;
    let gap = 4.0;
    let mut right_x = rect.right() - h_pad;

    let open_label = "Open in OS";
    let (_, open_resp) = show_bar_button(
        ui,
        ds,
        &mut right_x,
        cy,
        gap,
        Button::ghost(&ds.cs, open_label)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(phosphor::ARROW_SQUARE_OUT)
            .id(ui.make_persistent_id("obj_local_open_os_btn")),
        "Open in default application",
        None,
    );
    if activated(&open_resp) {
        queue.push(A::OpenLocalFileExternal(path.to_path_buf()));
    }

    let reveal_label = if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else {
        "Reveal in Files"
    };
    let (_, reveal_resp) = show_bar_button(
        ui,
        ds,
        &mut right_x,
        cy,
        gap,
        Button::ghost(&ds.cs, reveal_label)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(phosphor::FOLDER_OPEN)
            .id(ui.make_persistent_id("obj_local_reveal_btn")),
        reveal_label,
        None,
    );
    if activated(&reveal_resp) {
        queue.push(A::RevealLocalFile(path.to_path_buf()));
    }

    // DS "Read-only" badge pill before the action buttons.
    let badge = ds::kit::feedback::Badge::new("Read-only")
        .tone(ds::kit::feedback::StatusTone::Neutral)
        .style(ds.feedback);
    let badge_w = badge.measure_width(ui, &ds.cs);
    let badge_h = ds::kit::feedback::Badge::height();
    let badge_r = Rect::from_center_size(pos2(right_x - badge_w * 0.5 - 4.0, cy), vec2(badge_w, badge_h));
    let _ = crate::components::place_at(
        ui,
        badge_r,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| badge.show(ui, &ds.cs, ds.el()),
    );
    right_x = badge_r.left() - 10.0;

    // Left cluster: parent path (muted, $HOME -> ~, start/middle-elided so leaf parent stays visible)
    // + caret + filename (strong).
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string());
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from);
    let parent_display = path
        .parent()
        .map(|p| shorten_local_parent_path(p, home_dir.as_deref()))
        .filter(|s| !s.is_empty());

    let mut x = rect.left() + h_pad;
    let max_right = (right_x - 4.0).max(x + 40.0);
    let el = ds.el();

    let (leaf_sh, leaf_m) = prepare_custom(
        ui.ctx(),
        &file_name,
        13.0,
        18.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        (max_right - x).max(40.0),
        1,
        false,
        false,
    );
    let leaf_w = leaf_m.box_rect.width();

    if let Some(parent_str) = parent_display {
        let sep_w = 15.0;
        let avail_parent_w = (max_right - x - leaf_w - sep_w - 8.0).max(0.0);
        if avail_parent_w >= 48.0 {
            let fitted_parent =
                fit_local_parent_path(ui.ctx(), &parent_str, avail_parent_w, ds.cs.neutral.text_low());
            let (par_sh, par_m) = prepare_custom(
                ui.ctx(),
                &fitted_parent,
                12.5,
                18.0,
                Weight::Regular,
                ds.cs.neutral.text_low(),
                avail_parent_w,
                1,
                false,
                false,
            );
            let par_w = par_m.box_rect.width().min(avail_parent_w);
            paint_on_baseline(ui.painter(), par_sh, par_m, x, cy + par_m.ascender_h * 0.5);
            x += par_w;

            ds::kit::elements::paint_icon_centered(
                ui.painter(),
                pos2(x + sep_w * 0.5, cy),
                phosphor::CARET_RIGHT,
                11.0,
                el.icon_style,
                ds.cs.muted_text,
            );
            x += sep_w;
        }
    }

    let rem_leaf_w = (max_right - x).max(24.0);
    let (final_leaf_sh, final_leaf_m) = if leaf_w > rem_leaf_w {
        prepare_custom(
            ui.ctx(),
            &file_name,
            13.0,
            18.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            rem_leaf_w,
            1,
            false,
            false,
        )
    } else {
        (leaf_sh, leaf_m)
    };
    paint_on_baseline(
        ui.painter(),
        final_leaf_sh,
        final_leaf_m,
        x,
        cy + final_leaf_m.ascender_h * 0.5,
    );

    claim(ui, rect);
}

/// Replace a leading `$HOME` prefix with `~` for calmer local file breadcrumbs.
fn shorten_local_parent_path(parent: &std::path::Path, home: Option<&std::path::Path>) -> String {
    if let Some(h) = home {
        if let Ok(rel) = parent.strip_prefix(h) {
            let rel_str = rel.display().to_string();
            return if rel_str.is_empty() {
                "~".to_owned()
            } else {
                format!("~/{}", rel_str.trim_start_matches(['/', '\\']))
            };
        }
    }
    parent.display().to_string()
}

/// Start/middle-elide a local parent path so the immediate parent folder(s)
/// remain legible when the Object Bar is narrow (e.g. `…/crates/lockbook-desktop/src`).
fn fit_local_parent_path(ctx: &egui::Context, path: &str, max_w: f32, color: Color32) -> String {
    let measure = |s: &str| -> f32 {
        let (_, m) =
            prepare_custom(ctx, s, 12.5, 18.0, Weight::Regular, color, f32::MAX, 1, false, false);
        m.box_rect.width()
    };
    if measure(path) <= max_w {
        return path.to_owned();
    }
    let sep = if path.contains('\\') && !path.contains('/') { '\\' } else { '/' };
    let segs: Vec<&str> = path.split(sep).filter(|s| !s.is_empty()).collect();
    if segs.len() <= 1 {
        return path.to_owned();
    }
    let lead_tilde = segs.first() == Some(&"~");
    let tail_start = usize::from(lead_tilde);
    let tail_segs = &segs[tail_start..];

    // Prefer keeping the longest suffix of folders (`~/…/a/b` or `…/a/b`) that fits.
    for keep in (1..tail_segs.len()).rev() {
        let suffix = tail_segs[tail_segs.len() - keep..].join(&sep.to_string());
        let cand = if lead_tilde {
            format!("~{sep}…{sep}{suffix}")
        } else {
            format!("…{sep}{suffix}")
        };
        if measure(&cand) <= max_w {
            return cand;
        }
    }

    // Even `~/…/<leaf>` didn't fit; try bare `…/<leaf>` before letting Glyphon ellipsis clip it.
    let leaf = tail_segs.last().copied().unwrap_or("");
    let short_leaf = format!("…{sep}{leaf}");
    if measure(&short_leaf) <= max_w {
        short_leaf
    } else {
        leaf.to_owned()
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_breadcrumbs(
    inline_rename: &mut Option<crate::shell::InlineRenameState>, ui: &mut Ui,
    global_ds: &DesktopDs, ds: &DesktopDs, keymap: &Keymap<'_>, bounds: Rect, crumbs: &[CrumbSeg],
    read_only_leaf: bool, queue: &mut Vec<Action>,
) -> f32 {
    let mut x = bounds.left();
    let cy = bounds.center().y;
    let sep_w = 15.0;
    let el = ds.el();
    let compact_root = crumbs.len() > 1;

    // Middle-elide intermediate ancestor segments when the trail would otherwise
    // squeeze out the active file/folder leaf at narrow widths.
    let mut visible_crumbs: Vec<CrumbSeg> = crumbs.to_vec();
    if visible_crumbs.len() > 2 {
        let est_seg_w = |seg: &CrumbSeg| -> f32 {
            if seg.is_root && compact_root {
                BAR_BTN_H
            } else {
                let icon_reserve = if seg.is_root || seg.leading_icon.is_some() { 22.0 } else { 0.0 };
                let (_, m) = prepare_custom(
                    ui.ctx(),
                    &seg.label,
                    13.0,
                    18.0,
                    if seg.is_leaf { Weight::Strong } else { Weight::Regular },
                    ds.cs.neutral.text_high(),
                    320.0,
                    1,
                    false,
                    false,
                );
                icon_reserve + m.box_rect.width() + 12.0
            }
        };
        let total_w = |list: &[CrumbSeg]| -> f32 {
            list.iter().map(est_seg_w).sum::<f32>()
                + sep_w * list.len().saturating_sub(1) as f32
        };
        if total_w(&visible_crumbs) > bounds.width() {
            let mut collapsed = false;
            while visible_crumbs.len() > 3 && total_w(&visible_crumbs) > bounds.width() {
                visible_crumbs.remove(1);
                collapsed = true;
            }
            if collapsed {
                visible_crumbs.insert(
                    1,
                    CrumbSeg {
                        label: "…".to_owned(),
                        id: None,
                        is_root: false,
                        is_leaf: false,
                        leading_icon: None,
                        nav_archive: false,
                    },
                );
            } else if visible_crumbs.len() == 3 && total_w(&visible_crumbs) > bounds.width() {
                visible_crumbs[1] = CrumbSeg {
                    label: "…".to_owned(),
                    id: None,
                    is_root: false,
                    is_leaf: false,
                    leading_icon: None,
                    nav_archive: false,
                };
            }
        }
    }

    for (i, seg) in visible_crumbs.iter().enumerate() {
        if i > 0 {
            if x + sep_w > bounds.right() {
                break;
            }
            ds::kit::elements::paint_icon_centered(
                ui.painter(),
                pos2(x + sep_w * 0.5, cy),
                phosphor::CARET_RIGHT,
                11.0,
                el.icon_style,
                ds.cs.muted_text,
            );
            x += sep_w;
        }

        let rem = (bounds.right() - x).max(0.0);
        if rem < 20.0 {
            break;
        }

        let clickable = (seg.nav_archive && !seg.is_leaf)
            || (seg.id.is_some()
                && !(seg.is_leaf && (seg.is_root || read_only_leaf)));

        // `L1`: When nested inside a folder or note, Root sits as a clean 30×30
        // icon-only Lockbook home button (`-0.5pt` optical y-nudge). When viewing
        // Root itself, pair the mark with `"Lockbook"`.
        if seg.is_root && compact_root {
            let pill_r =
                Rect::from_center_size(pos2(x + BAR_BTN_H * 0.5, cy), vec2(BAR_BTN_H, BAR_BTN_H));
            let resp = ui.interact(
                pill_r,
                ui.scope_id().with(("obj_crumb_root", i, seg.id)),
                Sense::click(),
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                let r = el.corner.control_radius(BAR_BTN_H).round() as u8;
                ui.painter()
                    .rect_filled(pill_r, CornerRadius::same(r), ds.cs.neutral.ui_bg_hover());
            }
            ds::paint_lockbook_mark(ui, global_ds, pos2(pill_r.center().x, cy - 0.5), 18.0, false);
            ds::show_tooltip_below(ui.ctx(), ds, &resp, "Home", None);
            if resp.clicked() {
                if let Some(id) = seg.id {
                    queue.push(A::OpenFolder(id));
                }
            }
            x += BAR_BTN_H;
            continue;
        }

        // `C1` / `R1`: Direct inline title edit right in the leaf breadcrumb slot.
        if seg.is_leaf
            && !seg.is_root
            && seg.id.is_some()
            && inline_rename
                .as_ref()
                .is_some_and(|r| !r.closing && Some(r.id) == seg.id)
        {
            if let Some(ren) = inline_rename.as_mut() {
                let edit_w = rem.clamp(120.0, 260.0);
                let slot = Rect::from_center_size(
                    pos2(x + edit_w * 0.5, cy),
                    vec2(edit_w, BAR_BTN_H),
                );
                let host_id = crate::shell::InlineRenameState::host_id(ren.id);
                let edit_id = crate::shell::InlineRenameState::edit_id(ren.id);
                let req_focus = ren.need_focus;

                // Check Escape and outside-click BEFORE `TextInput::show` so `GlyphonTextEdit`
                // cannot swallow Escape and clicking away (e.g. straight into a thread composer)
                // surrenders focus and unlocks keyboard input on this exact same frame.
                let esc = ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                let clicked_outside = !req_focus
                    && ui.ctx().input(|i| i.pointer.any_pressed())
                    && ui
                        .ctx()
                        .pointer_interact_pos()
                        .is_some_and(|p| !slot.contains(p));

                if esc {
                    ui.memory_mut(|m| m.surrender_focus(edit_id));
                    ren.closing = true;
                    queue.push(A::CancelInlineRename);
                } else if clicked_outside {
                    ui.memory_mut(|m| m.surrender_focus(edit_id));
                    ren.closing = true;
                    queue.push(A::CommitInlineRename);
                } else {
                    let (out, _) = crate::components::place_at(
                        ui,
                        slot,
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            crate::components::ds::kit::input::TextInput::new(
                                &ds.cs,
                                el,
                                ds.input,
                                &mut ren.stem,
                            )
                            .id(host_id)
                            .size(crate::components::ds::kit::input::InputSize::Compact)
                            .ground(SurfaceGround::Canvas)
                            .hint("Untitled")
                            .select_all_on_focus(true)
                            .request_focus(req_focus)
                            .show(ui, edit_w)
                        },
                    );
                    if req_focus && out.focused {
                        ren.need_focus = false;
                    }
                    if out.submitted || (!ren.need_focus && !out.focused) {
                        ui.memory_mut(|m| m.surrender_focus(out.edit_id));
                        ren.closing = true;
                        queue.push(A::CommitInlineRename);
                    }
                }
                x += edit_w;
                continue;
            }
        }

        let icon_reserve = if seg.is_root || seg.leading_icon.is_some() { 22.0 } else { 0.0 };
        let pad_x = 6.0;
        let max_text_w = (rem - pad_x * 2.0 - icon_reserve).max(12.0);
        let weight = if seg.is_leaf { Weight::Strong } else { Weight::Regular };
        let ink = if seg.is_leaf { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &seg.label,
            13.0,
            18.0,
            weight,
            ink,
            max_text_w,
            1,
            false,
            false,
        );
        let pill_w = (icon_reserve + m.box_rect.width() + pad_x * 2.0).min(rem);
        let pill_r = Rect::from_center_size(pos2(x + pill_w * 0.5, cy), vec2(pill_w, BAR_BTN_H));
        let resp = if clickable {
            ui.interact(pill_r, ui.scope_id().with(("obj_crumb", i, seg.id)), Sense::click())
        } else {
            ui.interact(pill_r, ui.scope_id().with(("obj_crumb_static", i)), Sense::hover())
        };
        if clickable && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let r = el.corner.control_radius(BAR_BTN_H).round() as u8;
            ui.painter()
                .rect_filled(pill_r, CornerRadius::same(r), ds.cs.neutral.ui_bg_hover());
        }

        let mut tx = pill_r.left() + pad_x;
        if seg.is_root {
            ds::paint_lockbook_mark(ui, global_ds, pos2(tx + 8.0, cy - 0.5), 17.0, false);
            tx += icon_reserve;
        } else if let Some(glyph) = seg.leading_icon {
            ds::kit::elements::paint_icon_centered(
                ui.painter(),
                pos2(tx + 7.0, cy),
                glyph,
                14.0,
                el.icon_style,
                ds.cs.neutral.text_low(),
            );
            tx += icon_reserve;
        }
        paint_on_baseline(ui.painter(), sh, m, tx, cy + m.ascender_h * 0.5);

        if clickable {
            if seg.nav_archive {
                ds::show_tooltip_below(ui.ctx(), ds, &resp, "Open Archive", None);
                if resp.clicked() {
                    queue.push(A::OpenWorkspaceView(crate::shell::action::WorkspaceSmartView::Archive));
                }
            } else if seg.is_leaf && !seg.is_root {
                let kbd = keymap.label(CommandId::FileRename);
                ds::show_tooltip_below(ui.ctx(), ds, &resp, "Rename", kbd.as_deref());
                if resp.clicked() {
                    if let Some(id) = seg.id {
                        queue.push(A::OpenRename(id));
                    }
                }
            } else if let Some(id) = seg.id {
                ds::show_tooltip_below(ui.ctx(), ds, &resp, "Open folder", None);
                if resp.clicked() {
                    if read_only_leaf {
                        queue.push(A::OpenArchivedFolder(id));
                    } else {
                        queue.push(A::OpenFolder(id));
                    }
                }
            }
        }

        x += pill_w;
    }
    x
}

/// Measure a DS `Button`, carve an exact right-aligned uniform-height slot, and
/// render it strictly inside `slot` via [`Button::show_in`] so bar controls can
/// never overflow or misalign across icon, text, and toggle buttons.
#[allow(clippy::too_many_arguments)]
fn show_bar_button(
    ui: &mut Ui, ds: &DesktopDs, right_x: &mut f32, cy: f32, gap: f32, btn: Button<'_>, tip: &str,
    shortcut: Option<&str>,
) -> (Rect, egui::Response) {
    let sz = btn.measure_size(ui);
    let slot = Rect::from_center_size(pos2(*right_x - sz.x * 0.5, cy), vec2(sz.x, BAR_BTN_H));
    let resp = btn.show_in(ui, slot);
    if !tip.is_empty() {
        ds::show_tooltip_below(ui.ctx(), ds, &resp, tip, shortcut);
    }
    *right_x = slot.left() - gap;
    (slot, resp)
}

/// Visual mode for the Object Bar's Share / Collaborators / Presence trigger.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ShareTriggerKind {
    /// Active peers viewing or editing right now → bright `O1` Live Ring Stack.
    LivePresence,
    /// Shared with collaborators, nobody live right now → calm ghost `USERS` + count pill.
    SharedQuiet { label: String, tooltip: String },
    /// Unshared, nobody live → quiet icon-only ghost `USERS` button.
    Unshared { tooltip: &'static str },
}

fn resolve_share_trigger(live_peer_count: usize, collaborator_count: usize) -> ShareTriggerKind {
    if live_peer_count > 0 {
        ShareTriggerKind::LivePresence
    } else if collaborator_count == 0 {
        ShareTriggerKind::Unshared { tooltip: "Share & info" }
    } else {
        let tooltip = if collaborator_count == 1 {
            "Shared with 1 person · Info".to_string()
        } else {
            format!("Shared with {collaborator_count} people · Info")
        };
        ShareTriggerKind::SharedQuiet { label: collaborator_count.to_string(), tooltip }
    }
}

#[allow(dead_code)]
fn avatar_colors(ds: &DesktopDs, name: &str) -> (Color32, Color32) {
    let scale = ds.cs.scale(ds::peer_hue(name));
    (scale.solid(), scale.on_solid)
}

#[cfg(test)]
fn avatar_color(ds: &DesktopDs, name: &str) -> Color32 {
    avatar_colors(ds, name).0
}

// ---------------------------------------------------------------------------
// Off-Thread Info Popover Stats Loader & Cache (Zero UI-Thread IO)
// ---------------------------------------------------------------------------

/// Asynchronously computed document metrics for the Tonal Property Sheet Info Popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocInfoStats {
    Text {
        words: usize,
        reading_mins: usize,
        chars: usize,
        lines: usize,
        paragraphs: usize,
        size_bytes: u64,
    },
    Image {
        dims: Option<(u32, u32)>,
        format: String,
        size_bytes: u64,
    },
    Other {
        kind: String,
        size_bytes: u64,
    },
}

/// Asynchronously computed metrics for the Info Popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoStats {
    Document(DocInfoStats),
    Folder {
        total_docs: usize,
        total_subfolders: usize,
        total_bytes: u64,
    },
}

#[derive(Clone, Debug)]
enum InfoStatsState {
    Loading,
    Ready(InfoStats),
}

enum InfoStatsRequest {
    Document {
        id: Uuid,
        name: String,
    },
    Folder {
        total_docs: usize,
        total_subfolders: usize,
        total_bytes: u64,
    },
}

/// Off-thread cache for Info Popover metrics, keyed by `(id, files_epoch)`.
///
/// Spawns a background worker when the popover opens and wakes egui with
/// `ctx.request_repaint()` on completion so `core.read_document` never executes
/// on the UI thread.
#[derive(Clone, Default)]
pub struct InfoStatsCache {
    entries: Arc<Mutex<HashMap<(Uuid, u64), InfoStatsState>>>,
}

impl InfoStatsCache {
    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn get_or_spawn(
        &self, app: &ShellApp, ctx: &egui::Context, id: Uuid, name: &str, is_folder: bool,
    ) -> Option<InfoStats> {
        let ready = app.session.ready()?;
        let key = (id, ready.files_epoch);

        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(&key) {
                Some(InfoStatsState::Ready(stats)) => return Some(stats.clone()),
                Some(InfoStatsState::Loading) => return None,
                None => {
                    if guard.len() >= 32 {
                        guard.clear();
                    }
                    guard.insert(key, InfoStatsState::Loading);
                }
            }
        }

        // Snapshot metadata strictly from the in-memory file cache (zero IO on UI thread).
        let req = {
            let files = ready.workspace.files.read().unwrap();
            if is_folder {
                let local_att = &app.settings.local_attachment_folders;
                let (total_docs, total_subfolders, total_bytes) =
                    collect_folder_descendant_stats(&*files, id, |f| {
                        app.is_archived_file(f)
                            || crate::shell::ws_compat::is_attachment_hidden(&files, local_att, f.id)
                    });
                InfoStatsRequest::Folder { total_docs, total_subfolders, total_bytes }
            } else {
                InfoStatsRequest::Document { id, name: name.to_owned() }
            }
        };

        let core = ready.workspace.core.clone();
        let entries = Arc::clone(&self.entries);
        let ctx = ctx.clone();

        let spawned = std::thread::Builder::new()
            .name("info-stats".into())
            .spawn(move || {
                let stats = compute_info_stats(&core, req);
                {
                    let mut guard = entries.lock().unwrap_or_else(|e| e.into_inner());
                    guard.insert(key, InfoStatsState::Ready(stats));
                }
                ctx.request_repaint();
            });

        if spawned.is_err() {
            self.entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }

        None
    }
}

fn collect_folder_descendant_stats(
    files: &impl FilesExt, folder_id: Uuid, is_archived: impl Fn(&lb::model::file::File) -> bool,
) -> (usize, usize, u64) {
    let mut stack = vec![folder_id];
    let mut visited = HashSet::new();
    visited.insert(folder_id);
    let mut total_docs = 0usize;
    let mut total_subfolders = 0usize;
    let mut total_bytes = 0u64;

    while let Some(cur) = stack.pop() {
        for child in files.children(cur) {
            if child.id == cur || child.is_root() || !visited.insert(child.id) || is_archived(child)
            {
                continue;
            }
            if child.is_folder() {
                total_subfolders += 1;
                stack.push(child.id);
            } else {
                total_docs += 1;
                total_bytes = total_bytes.saturating_add(child.size_bytes);
            }
        }
    }
    (total_docs, total_subfolders, total_bytes)
}

fn compute_info_stats(core: &lb::blocking::Lb, req: InfoStatsRequest) -> InfoStats {
    match req {
        InfoStatsRequest::Document { id, name } => {
            let bytes = core.read_document(id).unwrap_or_default();
            InfoStats::Document(compute_doc_info_stats(&name, &bytes))
        }
        InfoStatsRequest::Folder { total_docs, total_subfolders, total_bytes } => {
            InfoStats::Folder { total_docs, total_subfolders, total_bytes }
        }
    }
}

fn count_paragraphs(text: &str) -> usize {
    let mut paragraphs = 0usize;
    let mut in_para = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            in_para = false;
        } else if !in_para {
            paragraphs += 1;
            in_para = true;
        }
    }
    paragraphs
}

fn image_format_label(name: &str, bytes: &[u8]) -> String {
    if let Ok(fmt) = image::guess_format(bytes) {
        return match fmt {
            image::ImageFormat::Png => "PNG".into(),
            image::ImageFormat::Jpeg => "JPEG".into(),
            image::ImageFormat::Gif => "GIF".into(),
            image::ImageFormat::WebP => "WebP".into(),
            image::ImageFormat::Bmp => "BMP".into(),
            image::ImageFormat::Ico => "ICO".into(),
            image::ImageFormat::Tiff => "TIFF".into(),
            image::ImageFormat::Avif => "AVIF".into(),
            _ => format_ext_upper(name).unwrap_or_else(|| "Image".into()),
        };
    }
    format_ext_upper(name).unwrap_or_else(|| "Image".into())
}

fn format_ext_upper(name: &str) -> Option<String> {
    name.rsplit_once('.')
        .map(|(_, e)| e.trim())
        .filter(|e| !e.is_empty() && e.len() <= 6)
        .map(|e| e.to_ascii_uppercase())
}

fn compute_doc_info_stats(name: &str, bytes: &[u8]) -> DocInfoStats {
    let size_bytes = bytes.len() as u64;
    match DocType::from_name(name) {
        DocType::Markdown | DocType::PlainText | DocType::Code => {
            let text = String::from_utf8_lossy(bytes);
            let words = text.split_whitespace().count();
            let reading_mins = words.div_ceil(200).max(1);
            let chars = text.chars().count();
            let lines = if text.is_empty() { 0 } else { text.lines().count() };
            let paragraphs = count_paragraphs(&text);
            DocInfoStats::Text { words, reading_mins, chars, lines, paragraphs, size_bytes }
        }
        DocType::Image | DocType::ImageUnsupported => {
            let dims = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok());
            let format = image_format_label(name, bytes);
            DocInfoStats::Image { dims, format, size_bytes }
        }
        DocType::PDF => DocInfoStats::Other { kind: "PDF".into(), size_bytes },
        DocType::SVG => DocInfoStats::Other { kind: "Drawing".into(), size_bytes },
        DocType::Thread => DocInfoStats::Other { kind: "Thread".into(), size_bytes },
        DocType::Unknown => {
            let kind = format_ext_upper(name).unwrap_or_else(|| "File".into());
            DocInfoStats::Other { kind, size_bytes }
        }
    }
}

fn format_kind_privacy_subtitle(
    name: &str, is_folder: bool, is_root: bool, shared: bool,
) -> String {
    if is_root {
        return "Vault Root".into();
    }
    let kind = if is_folder {
        "Folder".to_string()
    } else {
        match DocType::from_name(name) {
            DocType::Markdown => "Markdown".into(),
            DocType::PlainText => "Plain Text".into(),
            DocType::Code => format_ext_upper(name)
                .map(|ext| format!("{ext} Code"))
                .unwrap_or_else(|| "Code".into()),
            DocType::PDF => "PDF Document".into(),
            DocType::SVG => "Drawing".into(),
            DocType::Thread => "Thread".into(),
            DocType::Image | DocType::ImageUnsupported => format_ext_upper(name)
                .map(|ext| format!("{ext} Image"))
                .unwrap_or_else(|| "Image".into()),
            DocType::Unknown => format_ext_upper(name)
                .map(|ext| format!("{ext} File"))
                .unwrap_or_else(|| "File".into()),
        }
    };
    let privacy = if shared { "Shared" } else { "Private" };
    format!("{kind} · {privacy}")
}

fn format_exact_local_timestamp(modified_ms: i64) -> Option<String> {
    if modified_ms <= 0 {
        return None;
    }
    let utc = chrono::DateTime::from_timestamp_millis(modified_ms)?;
    let local = utc.with_timezone(&chrono::Local);
    Some(local.format("%b %-d, %Y at %-I:%M %p").to_string())
}

fn format_updated_row_value(updated_relative: &str, last_modified_by: &str) -> String {
    let who = last_modified_by.trim();
    if updated_relative.is_empty() {
        who.to_string()
    } else if who.is_empty() {
        updated_relative.to_string()
    } else {
        format!("{updated_relative} · {who}")
    }
}

fn format_count(n: usize) -> String {
    let s = n.to_string();
    let len = s.len();
    if len <= 3 {
        return s;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn relative_time_compact(modified_ms: i64, now_ms: i64) -> String {
    use chrono::{Datelike, Local};

    let Some(utc) = chrono::DateTime::from_timestamp_millis(modified_ms) else {
        return String::new();
    };
    let delta_secs = ((now_ms - modified_ms) / 1000).max(0);
    if delta_secs < 60 {
        return "just now".into();
    }
    let delta_mins = delta_secs / 60;
    if delta_mins < 60 {
        return format!("{delta_mins}m ago");
    }
    let delta_hours = delta_mins / 60;
    if delta_hours < 24 {
        return format!("{delta_hours}h ago");
    }
    let local = utc.with_timezone(&Local);
    let now_local = chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|u| u.with_timezone(&Local))
        .unwrap_or_else(Local::now);
    let days = (now_local.date_naive() - local.date_naive()).num_days();
    if days <= 1 {
        "yesterday".into()
    } else if days < 7 {
        format!("{days}d ago")
    } else if local.year() == now_local.year() {
        format!("{} {}", local.format("%b"), local.day())
    } else {
        format!("{} {}, {}", local.format("%b"), local.day(), local.year())
    }
}

fn format_collaborator_summary(live: &[&str], offline: &[&str]) -> String {
    if live.is_empty() && offline.is_empty() {
        return "Only you".into();
    }
    if !live.is_empty() {
        let shown = live.len().min(2);
        let rest = (live.len() - shown) + offline.len();
        let names = live[..shown].join(", ");
        if rest > 0 { format!("{names} + {rest}") } else { names }
    } else {
        let shown = offline.len().min(2);
        let rest = offline.len() - shown;
        let names = offline[..shown].join(", ");
        if rest > 0 { format!("{names} + {rest}") } else { names }
    }
}

// ---------------------------------------------------------------------------
// `B3` Split Hero File & Folder Info Popover
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct OpenInfoPopover {
    file_id: Uuid,
    opened_pass: u64,
}

fn is_info_popover_open(ctx: &egui::Context, file_id: Uuid) -> bool {
    ctx.data(|d| {
        d.get_temp::<OpenInfoPopover>(info_popover_id())
            .is_some_and(|p| p.file_id == file_id)
    })
}

pub(crate) fn toggle_info_popover(ctx: &egui::Context, file_id: Uuid) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        if d.get_temp::<OpenInfoPopover>(info_popover_id())
            .is_some_and(|p| p.file_id == file_id)
        {
            d.remove_temp::<OpenInfoPopover>(info_popover_id());
        } else {
            d.insert_temp(info_popover_id(), OpenInfoPopover { file_id, opened_pass: pass });
        }
    });
}

pub fn is_any_info_popover_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<OpenInfoPopover>(info_popover_id()).is_some())
}

pub fn close_info_popover(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove_temp::<OpenInfoPopover>(info_popover_id()));
}

#[allow(clippy::too_many_arguments)]
fn show_info_popover(
    app: &ShellApp, ctx: &egui::Context, global_ds: &DesktopDs, ds: &DesktopDs, meta: &ObjectMeta,
    id: Uuid, anchor: Pos2, trigger: Rect, queue: &mut Vec<Action>,
) {
    let opened_pass = ctx
        .data(|d| d.get_temp::<OpenInfoPopover>(info_popover_id()).map(|p| p.opened_pass))
        .unwrap_or(0);
    let pass = ctx.cumulative_pass_nr();

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        close_info_popover(ctx);
        return;
    }

    let stats = app
        .info_stats
        .get_or_spawn(app, ctx, id, &meta.name, meta.is_folder);

    let pop_w = 328.0;
    let pad = 16.0;
    let inner_w = pop_w - pad * 2.0;
    let screen = ctx.content_rect();
    let left = (anchor.x - pop_w).clamp(screen.left() + 8.0, (screen.right() - pop_w - 8.0).max(8.0));
    let top = anchor.y.clamp(screen.top() + 8.0, (screen.bottom() - 260.0).max(8.0));

    let el = ds.el();
    let card_fill = el.surface.card_fill(&ds.cs);
    let pop_radius = ds::kit::controls::overlay_radius(el);

    let area_resp = Area::new(Id::unique("shell_object_info_popover_area"))
        .order(Order::Foreground)
        .fixed_pos(pos2(left, top))
        .fade_in(false)
        .show(ctx, |ui| {
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let frame = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(pad as i8));

            let inner = frame.show(ui, |ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // 1) Identity Header: 22pt layered icon + 15pt Strong title (2-line clamp)
                //    + quiet trailing `Copy link` icon button + muted kind/privacy subtitle.
                paint_popover_identity(ui, global_ds, ds, meta, id, inner_w, queue);

                ui.add_space(12.0);

                // 2) Single Tonal Stat Bar (`subtle_bg()` plate, 8pt radius, 1px border in High Contrast).
                paint_popover_stat_bar(ui, ds, meta, id, stats.as_ref(), inner_w);

                ui.add_space(10.0);

                // 3) Aligned 28pt Key-Value Property Rows (`74pt` fixed muted left key `12pt`,
                //    crisp aligned value `12.5pt`).
                paint_popover_location_row(ui, ds, meta, id, inner_w, queue);
                paint_popover_sharing_row(ui, ds, meta, id, inner_w, card_fill, queue);
                if !meta.is_root {
                    paint_popover_color_row(ui, ds, id, meta, inner_w, queue);
                }
                if !meta.updated_relative.is_empty() || !meta.last_modified_by.trim().is_empty() {
                    paint_popover_updated_row(ui, ds, meta, id, inner_w);
                }
                if !meta.is_folder && !meta.is_root && meta.attachment_count > 0 {
                    paint_popover_attachments_row(ui, ds, id, meta.attachment_count, inner_w, queue);
                }
            });

            let pop_rect = inner.response.rect;
            let corners = CornerRadius::same(pop_radius.round() as u8);
            let card_stroke = el.overlay_stroke(&ds.cs);
            let mut shapes = vec![
                el.surface.overlay_shadow_shape(pop_rect, pop_radius, &ds.cs),
                egui::Shape::rect_filled(pop_rect, corners, card_fill),
            ];
            if card_stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(
                    pop_rect,
                    corners,
                    card_stroke,
                    egui::StrokeKind::Inside,
                ));
            }
            ui.painter().set(bg_idx, egui::Shape::Vec(shapes));
        });

    // Outside click dismisses (after opening frame), ignoring clicks inside active toasts (`N19`).
    if pass > opened_pass && ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area_resp.response.rect.contains(pos)
                && !trigger.contains(pos)
                && !crate::shell::toasts::point_in_toast(ctx, pos)
            {
                close_info_popover(ctx);
            }
        }
    }
}

fn paint_popover_identity(
    ui: &mut Ui, global_ds: &DesktopDs, ds: &DesktopDs, meta: &ObjectMeta, id: Uuid, inner_w: f32,
    queue: &mut Vec<Action>,
) {
    let icon_col_w = 24.0;
    let icon_gap = 10.0;
    let copy_btn_sz = 26.0;
    let copy_gap = 6.0;
    let text_w = (inner_w - icon_col_w - icon_gap - copy_btn_sz - copy_gap).max(80.0);
    let title_str = if meta.is_root {
        "Home"
    } else if meta.is_folder {
        meta.name.as_str()
    } else {
        display_file_name(&meta.name)
    };

    let (title_sh, title_m) = prepare_custom(
        ui.ctx(),
        title_str,
        15.0,
        20.0,
        Weight::Strong,
        ds.cs.neutral.text_high(),
        text_w,
        2,
        false,
        false,
    );
    let title_h = title_m.box_rect.height().max(20.0);

    let subtitle = format_kind_privacy_subtitle(
        &meta.name,
        meta.is_folder,
        meta.is_root,
        !meta.people.is_empty(),
    );
    let (sub_sh, sub_m) = prepare_custom(
        ui.ctx(),
        &subtitle,
        12.0,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        text_w,
        1,
        false,
        false,
    );

    let total_h = (title_h + 2.0 + 16.0).max(38.0);
    let (rect, _) = ui.allocate_exact_size(vec2(inner_w, total_h), Sense::hover());
    let el = ds.el();

    // Leading 22pt layered file icon (or Lockbook mark for Root), optically centered on header.
    let icon_center = pos2(rect.left() + 11.0, rect.top() + 19.0);
    if meta.is_root {
        ds::paint_lockbook_mark(ui, global_ds, icon_center, 22.0, false);
    } else {
        let icon = ds::file_icon_for(&meta.name, meta.is_folder, false);
        paint_file_icon(
            ui,
            icon_center,
            22.0,
            icon,
            FileIconVariant::LayeredSvg,
            el.file_icon_palette,
            &ds.cs,
        );
    }

    // Middle: 15pt Strong title (2-line clamp) + muted kind/privacy subtitle.
    let tx = rect.left() + icon_col_w + icon_gap;
    paint_on_baseline(
        ui.painter(),
        title_sh,
        title_m,
        tx,
        rect.top() + title_m.first_baseline_offset,
    );
    paint_on_baseline(
        ui.painter(),
        sub_sh,
        sub_m,
        tx,
        rect.top() + title_h + 2.0 + sub_m.first_baseline_offset,
    );

    // Quiet trailing `Copy link` icon button (`phosphor::LINK_SIMPLE`, copies `lb://<id>`).
    let copy_r = Rect::from_min_size(
        pos2(rect.right() - copy_btn_sz, rect.top() + 1.0),
        vec2(copy_btn_sz, copy_btn_sz),
    );
    let copy_resp =
        ui.interact(copy_r, ui.scope_id().with(("info_copy_link", id)), Sense::click());
    if copy_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let rad = el.corner.control_radius(copy_btn_sz).round() as u8;
        ui.painter()
            .rect_filled(copy_r, CornerRadius::same(rad), ds.cs.neutral.ui_bg_hover());
    }
    ds::kit::elements::paint_icon_centered(
        ui.painter(),
        copy_r.center(),
        phosphor::LINK_SIMPLE,
        15.0,
        el.icon_style,
        if copy_resp.hovered() { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() },
    );
    ds::show_tooltip(ui.ctx(), ds, &copy_resp, "Copy link", None);
    if copy_resp.clicked() {
        queue.push(A::CopyText { text: format!("lb://{id}"), toast: "Link copied" });
    }
}

struct StatCell {
    value: String,
    label: String,
}

fn build_stat_cells(meta: &ObjectMeta, stats: Option<&InfoStats>) -> (Vec<StatCell>, Option<String>) {
    if meta.is_folder {
        let items_lbl = if meta.direct_items == 1 { "item" } else { "items" };
        let sub_lbl = if meta.direct_subfolders == 1 { "subfolder" } else { "subfolders" };
        let (total_val, tip) = match stats {
            Some(InfoStats::Folder { total_docs, total_subfolders, total_bytes }) => {
                let tooltip = (*total_docs > 0 || *total_subfolders > meta.direct_subfolders).then(|| {
                    let doc_noun = if *total_docs == 1 { "file" } else { "files" };
                    let sub_noun = if *total_subfolders == 1 { "subfolder" } else { "subfolders" };
                    format!(
                        "{} {doc_noun} · {} {sub_noun} total",
                        format_count(*total_docs),
                        format_count(*total_subfolders)
                    )
                });
                (format_bytes(*total_bytes), tooltip)
            }
            _ => ("—".into(), None),
        };
        return (
            vec![
                StatCell { value: format_count(meta.direct_items), label: items_lbl.into() },
                StatCell { value: format_count(meta.direct_subfolders), label: sub_lbl.into() },
                StatCell { value: total_val, label: "total".into() },
            ],
            tip,
        );
    }

    let fallback_size = if meta.size_bytes > 0 { format_bytes(meta.size_bytes) } else { "—".into() };
    match stats {
        Some(InfoStats::Document(DocInfoStats::Text {
            words,
            reading_mins,
            chars,
            lines,
            paragraphs,
            size_bytes,
        })) => {
            let word_lbl = if *words == 1 { "word" } else { "words" };
            let char_lbl = if *chars == 1 { "char" } else { "chars" };
            let line_lbl = if *lines == 1 { "line" } else { "lines" };
            let para_lbl = if *paragraphs == 1 { "paragraph" } else { "paragraphs" };
            let tip = format!(
                "{} {char_lbl} · {} {line_lbl} · {} {para_lbl}",
                format_count(*chars),
                format_count(*lines),
                format_count(*paragraphs),
            );
            (
                vec![
                    StatCell { value: format_count(*words), label: word_lbl.into() },
                    StatCell { value: format!("{reading_mins} min"), label: "read".into() },
                    StatCell { value: format_bytes(*size_bytes), label: "size".into() },
                ],
                Some(tip),
            )
        }
        Some(InfoStats::Document(DocInfoStats::Image { dims, format, size_bytes })) => {
            let dim_val = match dims {
                Some((w, h)) => format!("{w}×{h}"),
                None => "—".into(),
            };
            (
                vec![
                    StatCell { value: dim_val, label: "pixels".into() },
                    StatCell { value: format.clone(), label: "format".into() },
                    StatCell { value: format_bytes(*size_bytes), label: "size".into() },
                ],
                None,
            )
        }
        Some(InfoStats::Document(DocInfoStats::Other { kind, size_bytes })) => (
            vec![
                StatCell { value: kind.clone(), label: "kind".into() },
                StatCell { value: format_bytes(*size_bytes), label: "size".into() },
            ],
            None,
        ),
        _ => match DocType::from_name(&meta.name) {
            DocType::Markdown | DocType::PlainText | DocType::Code => (
                vec![
                    StatCell { value: "—".into(), label: "words".into() },
                    StatCell { value: "—".into(), label: "read".into() },
                    StatCell { value: fallback_size, label: "size".into() },
                ],
                None,
            ),
            DocType::Image | DocType::ImageUnsupported => (
                vec![
                    StatCell { value: "—".into(), label: "pixels".into() },
                    StatCell {
                        value: format_ext_upper(&meta.name).unwrap_or_else(|| "Image".into()),
                        label: "format".into(),
                    },
                    StatCell { value: fallback_size, label: "size".into() },
                ],
                None,
            ),
            DocType::PDF => (
                vec![
                    StatCell { value: "PDF".into(), label: "kind".into() },
                    StatCell { value: fallback_size, label: "size".into() },
                ],
                None,
            ),
            DocType::SVG => (
                vec![
                    StatCell { value: "Drawing".into(), label: "kind".into() },
                    StatCell { value: fallback_size, label: "size".into() },
                ],
                None,
            ),
            DocType::Thread => (
                vec![
                    StatCell { value: "Thread".into(), label: "kind".into() },
                    StatCell { value: fallback_size, label: "size".into() },
                ],
                None,
            ),
            DocType::Unknown => (
                vec![
                    StatCell {
                        value: format_ext_upper(&meta.name).unwrap_or_else(|| "File".into()),
                        label: "kind".into(),
                    },
                    StatCell { value: fallback_size, label: "size".into() },
                ],
                None,
            ),
        },
    }
}

/// Resolve a tonal surface fill for the Info Popover stat bar that always steps
/// cleanly off the popover's `card_fill` in both Light (`subtle_bg` on `app_bg`)
/// and Dark (`ui_bg` on `subtle_bg`) modes.
fn popover_stat_bar_fill(ds: &DesktopDs) -> Color32 {
    let card_fill = ds.el().surface.card_fill(&ds.cs);
    if card_fill == ds.cs.neutral.subtle_bg() {
        ds.cs.neutral.ui_bg()
    } else {
        ds.cs.neutral.subtle_bg()
    }
}

fn paint_popover_stat_bar(
    ui: &mut Ui, ds: &DesktopDs, meta: &ObjectMeta, id: Uuid, stats: Option<&InfoStats>,
    inner_w: f32,
) {
    let (cells, tooltip) = build_stat_cells(meta, stats);
    let bar_h = 50.0;
    let (rect, _) = ui.allocate_exact_size(vec2(inner_w, bar_h), Sense::hover());
    let corners = CornerRadius::same(8);

    ui.painter()
        .rect_filled(rect, corners, popover_stat_bar_fill(ds));
    if ds.cs.contrast == ds::kit::color::Contrast::High {
        ui.painter().rect_stroke(
            rect,
            corners,
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            egui::StrokeKind::Inside,
        );
    }

    let count = cells.len().max(1);
    let col_w = inner_w / count as f32;
    for (i, cell) in cells.iter().enumerate() {
        let col_left = rect.left() + i as f32 * col_w;
        if i > 0 {
            ui.painter().vline(
                col_left,
                (rect.top() + 9.0)..=(rect.bottom() - 9.0),
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            );
        }
        let pad_x = 8.0;
        let max_w = (col_w - pad_x * 2.0).max(24.0);
        let val_size = if cell.value.len() >= 9 { 12.5 } else { 14.0 };
        let (vsh, vm) = prepare_custom(
            ui.ctx(),
            &cell.value,
            val_size,
            18.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            max_w,
            1,
            false,
            false,
        );
        let cx = col_left + col_w * 0.5;
        paint_on_baseline(
            ui.painter(),
            vsh,
            vm,
            cx - vm.box_rect.width() * 0.5,
            rect.top() + 8.0 + vm.first_baseline_offset,
        );

        let (lsh, lm) = prepare_custom(
            ui.ctx(),
            &cell.label,
            11.0,
            14.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            max_w,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            lsh,
            lm,
            cx - lm.box_rect.width() * 0.5,
            rect.top() + 28.0 + lm.first_baseline_offset,
        );
    }

    if let Some(tip) = tooltip {
        let resp = ui.interact(rect, ui.scope_id().with(("info_stat_bar_tip", id)), Sense::hover());
        ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
    }
}

const KV_ROW_H: f32 = 28.0;
const KV_KEY_W: f32 = 74.0;

fn allocate_kv_row(ui: &mut Ui, ds: &DesktopDs, inner_w: f32, key: &str) -> (Rect, Rect) {
    let (row, _) = ui.allocate_exact_size(vec2(inner_w, KV_ROW_H), Sense::hover());
    let cy = row.center().y;
    let (ksh, km) = prepare_custom(
        ui.ctx(),
        key,
        12.0,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        KV_KEY_W - 6.0,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), ksh, km, row.left(), cy + km.ascender_h * 0.5);
    let val_rect = Rect::from_min_max(pos2(row.left() + KV_KEY_W, row.top()), row.max);
    (row, val_rect)
}

fn paint_kv_trailing_action(
    ui: &mut Ui, ds: &DesktopDs, val_rect: Rect, id: Id, label: &str,
) -> (Rect, egui::Response) {
    let cy = val_rect.center().y;
    let el = ds.el();
    let (_, m) = prepare_custom(
        ui.ctx(),
        label,
        12.5,
        16.0,
        Weight::Strong,
        ds.cs.accent().text_low(),
        100.0,
        1,
        false,
        false,
    );
    let chevron_w = 12.0;
    let pad_x = 4.0;
    let btn_w = m.box_rect.width() + chevron_w + pad_x * 2.0;
    let btn_rect = Rect::from_min_max(
        pos2(val_rect.right() - btn_w + pad_x, val_rect.top() + 2.0),
        pos2(val_rect.right() + pad_x, val_rect.bottom() - 2.0),
    );
    let resp = ui.interact(btn_rect, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(btn_rect, CornerRadius::same(5), ds.cs.neutral.ui_bg_hover());
    }
    let ink = if resp.hovered() {
        ds.cs.accent().text_high()
    } else {
        ds.cs.accent().text_low()
    };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        12.5,
        16.0,
        Weight::Strong,
        ink,
        100.0,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        btn_rect.left() + pad_x,
        cy + m.ascender_h * 0.5,
    );
    ds::kit::elements::paint_icon_centered(
        ui.painter(),
        pos2(btn_rect.right() - pad_x - 4.0, cy + 0.5),
        phosphor::CARET_RIGHT,
        11.0,
        el.icon_style,
        ink,
    );
    (btn_rect, resp)
}

fn format_location_trail(meta: &ObjectMeta) -> (String, String) {
    if meta.is_root || meta.crumbs.len() <= 1 {
        return ("Home".into(), "/".into());
    }
    let ancestors = &meta.crumbs[..meta.crumbs.len() - 1];
    let non_root: Vec<&str> = ancestors
        .iter()
        .filter(|c| !c.is_root)
        .map(|c| c.label.as_str())
        .collect();
    let display = if non_root.is_empty() {
        "Home".to_string()
    } else {
        non_root.join(" › ")
    };
    let copy_path = if non_root.is_empty() {
        format!("/{}", meta.name)
    } else {
        format!("/{}/{}", non_root.join("/"), meta.name)
    };
    (display, copy_path)
}

fn paint_popover_location_row(
    ui: &mut Ui, ds: &DesktopDs, meta: &ObjectMeta, id: Uuid, inner_w: f32, queue: &mut Vec<Action>,
) {
    let (_, val_rect) = allocate_kv_row(ui, ds, inner_w, "Location");
    let cy = val_rect.center().y;
    let can_move = !meta.is_root && meta.in_files;

    let mut trail_right = val_rect.right();
    if can_move {
        let (move_r, move_resp) = paint_kv_trailing_action(
            ui,
            ds,
            val_rect,
            ui.scope_id().with(("info_move_cta", id)),
            "Move",
        );
        if move_resp.clicked() {
            close_info_popover(ui.ctx());
            queue.push(A::OpenMove(vec![id]));
        }
        trail_right = (move_r.left() - 6.0).max(val_rect.left() + 32.0);
    }

    let (trail_display, copy_path) = format_location_trail(meta);
    let max_trail_w = (trail_right - val_rect.left()).max(24.0);
    let (_, probe_m) = prepare_custom(
        ui.ctx(),
        &trail_display,
        12.5,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_high(),
        max_trail_w,
        1,
        false,
        false,
    );
    let pill_w = (probe_m.box_rect.width() + 8.0).min(max_trail_w + 4.0);
    let pill_r = Rect::from_min_max(
        pos2(val_rect.left() - 4.0, val_rect.top() + 2.0),
        pos2(val_rect.left() - 4.0 + pill_w, val_rect.bottom() - 2.0),
    );
    let resp = ui.interact(pill_r, ui.scope_id().with(("info_loc_trail", id)), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(pill_r, CornerRadius::same(5), ds.cs.neutral.ui_bg_hover());
    }
    let (tsh, tm) = prepare_custom(
        ui.ctx(),
        &trail_display,
        12.5,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_high(),
        max_trail_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), tsh, tm, val_rect.left(), cy + tm.ascender_h * 0.5);
    ds::show_tooltip(ui.ctx(), ds, &resp, &format!("Copy path · {copy_path}"), None);
    if resp.clicked() {
        queue.push(A::CopyText { text: copy_path, toast: "Path copied" });
    }
}

fn paint_offline_avatar_circle(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, username: &str, ground: Color32,
) {
    ui.painter().circle_filled(center, radius + 1.5, ground);
    ui.painter()
        .circle_filled(center, radius, ds.cs.neutral.ui_bg_hover());
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.25, ds.cs.neutral.border()));
    let initial: String = username
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let font_sz = (radius * 1.15).max(8.5);
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &initial,
        font_sz,
        font_sz * 1.2,
        Weight::Strong,
        ds.cs.neutral.text_low(),
        radius * 2.0,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        center.x - m.box_rect.width() * 0.5,
        center.y + m.ascender_h * 0.5,
    );
}

fn paint_overflow_avatar_circle(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, extra: usize, ground: Color32,
) {
    ui.painter().circle_filled(center, radius + 1.5, ground);
    ui.painter()
        .circle_filled(center, radius, ds.cs.neutral.ui_bg_hover());
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.25, ds.cs.neutral.border()));
    let label = format!("+{extra}");
    let font_sz = (radius * 0.92).max(8.0);
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &label,
        font_sz,
        font_sz * 1.2,
        Weight::Strong,
        ds.cs.neutral.text_low(),
        radius * 2.4,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        center.x - m.box_rect.width() * 0.5,
        center.y + m.ascender_h * 0.5,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_popover_sharing_row(
    ui: &mut Ui, ds: &DesktopDs, meta: &ObjectMeta, id: Uuid, inner_w: f32, card_fill: Color32,
    queue: &mut Vec<Action>,
) {
    let (_, val_rect) = allocate_kv_row(ui, ds, inner_w, "Sharing");
    let cy = val_rect.center().y;

    let (share_rect, share_resp) = paint_kv_trailing_action(
        ui,
        ds,
        val_rect,
        ui.scope_id().with(("info_share_cta", id)),
        "Share",
    );
    if share_resp.clicked() {
        close_info_popover(ui.ctx());
        queue.push(A::OpenShare(id));
    }

    let live_names: Vec<&str> = Vec::new();
    let offline_people: Vec<&SharePerson> = meta.people.iter().collect();
    let offline_names: Vec<&str> = offline_people.iter().map(|p| p.username.as_str()).collect();
    let total = offline_names.len();
    let left_max_x = (share_rect.left() - 6.0).max(val_rect.left() + 36.0);

    let mut text_x = val_rect.left();
    if total > 0 {
        let r = 8.5;
        let step = r * 1.4;
        let mut cx = val_rect.left() + r + 1.0;
        for (painted, person) in offline_people.iter().enumerate() {
            if painted >= 3 {
                break;
            }
            paint_offline_avatar_circle(ui, ds, pos2(cx, cy), r, &person.username, card_fill);
            cx += step;
        }
        if total > 3 {
            paint_overflow_avatar_circle(ui, ds, pos2(cx, cy), r, total - 3, card_fill);
            cx += step;
        }
        let stack_right = cx - step + r + 1.0;
        text_x = stack_right + 7.0;
    }

    let summary = format_collaborator_summary(&live_names, &offline_names);
    let summary_max_w = (left_max_x - text_x).max(20.0);
    let summary_ink = if total > 0 { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
    let (sum_sh, sum_m) = prepare_custom(
        ui.ctx(),
        &summary,
        12.5,
        16.0,
        Weight::Regular,
        summary_ink,
        summary_max_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sum_sh, sum_m, text_x, cy + sum_m.ascender_h * 0.5);

    if total > 0 {
        let left_rect = Rect::from_min_max(val_rect.min, pos2(left_max_x, val_rect.bottom()));
        let tip_resp = ui.interact(
            left_rect,
            ui.scope_id().with(("info_collab_tip", id)),
            Sense::hover(),
        );
        if tip_resp.hovered() {
            let mut lines = Vec::with_capacity(total);
            for person in &offline_people {
                let role = match person.mode {
                    ShareMode::Write => "Can edit",
                    ShareMode::Read => "View only",
                };
                lines.push(format!("{} · {role}", person.username));
            }
            ds::show_tooltip(ui.ctx(), ds, &tip_resp, &lines.join("\n"), None);
        }
    }
}

fn paint_popover_color_row(
    ui: &mut Ui, ds: &DesktopDs, id: Uuid, meta: &ObjectMeta, inner_w: f32,
    queue: &mut Vec<Action>,
) {
    let (_, val_rect) = allocate_kv_row(ui, ds, inner_w, "Color");
    let cy = val_rect.center().y;
    let dot_r = 6.0;
    let ring_r = 8.5;
    let pitch = 20.0;
    let start_x = val_rect.left() + ring_r;

    for (i, c) in ds::ALL_FILE_COLORS.into_iter().enumerate() {
        let center = pos2(start_x + i as f32 * pitch, cy);
        let hit = Rect::from_center_size(center, vec2(19.0, 22.0));
        let resp = ui.interact(hit, ui.scope_id().with(("info_color_sw", id, c)), Sense::click());
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let col = ds.cs.accent_scale(ds::accent_from_file_color(c)).solid();
        let is_explicit = meta.explicit_color == Some(c);
        let is_inherited =
            meta.explicit_color.is_none() && meta.resolved_color.is_some_and(|r| r.color == c);

        let r = if hovered && !is_explicit && !is_inherited { dot_r + 0.65 } else { dot_r };
        ui.painter().circle_filled(center, r, col);

        if is_explicit {
            ui.painter()
                .circle_stroke(center, ring_r, Stroke::new(1.75, col));
        } else if is_inherited {
            ui.painter()
                .circle_stroke(center, ring_r, Stroke::new(1.35, col.gamma_multiply(0.55)));
        } else if hovered {
            ui.painter()
                .circle_stroke(center, ring_r, Stroke::new(1.2, ds.cs.neutral.border_hover()));
        }

        ds::show_tooltip(ui.ctx(), ds, &resp, ds::file_color_name(c), None);
        if resp.clicked() {
            queue.push(A::SetFileColor(vec![id], Some(c)));
        }
    }

    // Right-aligned provenance / Reset on the same 28pt row.
    let right_left = start_x + (ds::ALL_FILE_COLORS.len() - 1) as f32 * pitch + ring_r + 8.0;
    let avail_right = (val_rect.right() - right_left).max(36.0);

    if meta.explicit_color.is_some() {
        let (_, m) = prepare_custom(
            ui.ctx(),
            "Reset",
            12.0,
            16.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            avail_right,
            1,
            false,
            false,
        );
        let pad_x = 4.0;
        let reset_w = m.box_rect.width() + pad_x * 2.0;
        let reset_rect = Rect::from_min_max(
            pos2(val_rect.right() - reset_w + pad_x, val_rect.top() + 2.0),
            pos2(val_rect.right() + pad_x, val_rect.bottom() - 2.0),
        );
        let resp =
            ui.interact(reset_rect, ui.scope_id().with(("info_color_reset", id)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(reset_rect, CornerRadius::same(5), ds.cs.neutral.ui_bg_hover());
        }
        let ink = if resp.hovered() {
            ds.cs.accent().text_high()
        } else {
            ds.cs.accent().text_low()
        };
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "Reset",
            12.0,
            16.0,
            Weight::Strong,
            ink,
            avail_right,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            reset_rect.left() + pad_x,
            cy + m.ascender_h * 0.5,
        );
        let tip = match meta.color_source_name.as_deref() {
            Some(src) => format!("Inherit from {src}"),
            None => "Reset to default".into(),
        };
        ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
        if resp.clicked() {
            queue.push(A::SetFileColor(vec![id], None));
        }
    } else if let (Some(_), Some(src)) = (meta.resolved_color, meta.color_source_name.as_deref()) {
        let label = format!("From {src}");
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &label,
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            avail_right,
            1,
            false,
            false,
        );
        let tx = (val_rect.right() - m.box_rect.width()).max(right_left);
        paint_on_baseline(ui.painter(), sh, m, tx, cy + m.ascender_h * 0.5);
        let prov_rect =
            Rect::from_min_max(pos2(tx, val_rect.top()), pos2(val_rect.right(), val_rect.bottom()));
        let resp = ui.interact(
            prov_rect,
            ui.scope_id().with(("info_color_prov", id)),
            Sense::hover(),
        );
        ds::show_tooltip(ui.ctx(), ds, &resp, &format!("Inherited from {src}"), None);
    } else {
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "Default",
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.muted_text,
            avail_right,
            1,
            false,
            false,
        );
        let tx = (val_rect.right() - m.box_rect.width()).max(right_left);
        paint_on_baseline(ui.painter(), sh, m, tx, cy + m.ascender_h * 0.5);
    }
}

fn paint_popover_updated_row(
    ui: &mut Ui, ds: &DesktopDs, meta: &ObjectMeta, id: Uuid, inner_w: f32,
) {
    let (_, val_rect) = allocate_kv_row(ui, ds, inner_w, "Updated");
    let cy = val_rect.center().y;
    let value = format_updated_row_value(&meta.updated_relative, &meta.last_modified_by);
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &value,
        12.5,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_high(),
        val_rect.width(),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), sh, m, val_rect.left(), cy + m.ascender_h * 0.5);
    if let Some(exact) = format_exact_local_timestamp(meta.last_modified_ms) {
        let resp = ui.interact(
            val_rect,
            ui.scope_id().with(("info_updated_tip", id)),
            Sense::hover(),
        );
        ds::show_tooltip(ui.ctx(), ds, &resp, &exact, None);
    }
}

fn paint_popover_attachments_row(
    ui: &mut Ui, ds: &DesktopDs, id: Uuid, count: usize, inner_w: f32, queue: &mut Vec<Action>,
) {
    let (_, val_rect) = allocate_kv_row(ui, ds, inner_w, "Attachments");
    let label = if count == 1 { "1 file".to_string() } else { format!("{count} files") };
    let (_, resp) = paint_kv_trailing_action(
        ui,
        ds,
        val_rect,
        ui.scope_id().with(("info_attachments_cta", id)),
        &label,
    );
    if resp.clicked() {
        close_info_popover(ui.ctx());
        queue.push(A::ToggleAttachmentsPopover(id));
    }
}

fn resolve_meta(app: &ShellApp, target: ObjectBarTarget) -> Option<ObjectMeta> {
    let ready = app.session.ready()?;
    let files = ready.workspace.files.read().unwrap();
    let root_id = files.root().id;

    match target {
        ObjectBarTarget::Recents => Some(ObjectMeta {
            id: None,
            name: "Recents".into(),
            is_folder: true,
            is_root: false,
            in_files: false,
            is_markdown: false,
            is_thread: false,
            is_archived: false,
            is_archive_hub: false,
            archived_ancestor: None,
            pinned: false,
            updated_relative: String::new(),
            last_modified_ms: 0,
            last_modified_by: String::new(),
            direct_items: 0,
            direct_subfolders: 0,
            attachment_count: 0,
            size_bytes: 0,
            people: Vec::new(),
            crumbs: vec![
                CrumbSeg {
                    id: Some(root_id),
                    label: "Home".into(),
                    is_root: true,
                    is_leaf: false,
                    leading_icon: None,
                    nav_archive: false,
                },
                CrumbSeg {
                    id: None,
                    label: "Recents".into(),
                    is_root: false,
                    is_leaf: true,
                    leading_icon: None,
                    nav_archive: false,
                },
            ],
            explicit_color: None,
            resolved_color: None,
            color_source_name: None,
        }),
        ObjectBarTarget::Shared { by_me } => Some(ObjectMeta {
            id: None,
            name: if by_me { "Shared by me" } else { "Shared with me" }.into(),
            is_folder: true,
            is_root: false,
            in_files: false,
            is_markdown: false,
            is_thread: false,
            is_archived: false,
            is_archive_hub: false,
            archived_ancestor: None,
            pinned: false,
            updated_relative: String::new(),
            last_modified_ms: 0,
            last_modified_by: String::new(),
            direct_items: 0,
            direct_subfolders: 0,
            attachment_count: 0,
            size_bytes: 0,
            people: Vec::new(),
            crumbs: vec![
                CrumbSeg {
                    id: Some(root_id),
                    label: "Home".into(),
                    is_root: true,
                    is_leaf: false,
                    leading_icon: None,
                    nav_archive: false,
                },
                CrumbSeg {
                    id: None,
                    label: if by_me { "Shared by me" } else { "Shared with me" }.into(),
                    is_root: false,
                    is_leaf: true,
                    leading_icon: None,
                    nav_archive: false,
                },
            ],
            explicit_color: None,
            resolved_color: None,
            color_source_name: None,
        }),
        ObjectBarTarget::Archive => Some(ObjectMeta {
            id: None,
            name: "Archive".into(),
            is_folder: true,
            is_root: false,
            in_files: false,
            is_markdown: false,
            is_thread: false,
            is_archived: true,
            is_archive_hub: true,
            archived_ancestor: None,
            pinned: false,
            updated_relative: String::new(),
            last_modified_ms: 0,
            last_modified_by: String::new(),
            direct_items: 0,
            direct_subfolders: 0,
            attachment_count: 0,
            size_bytes: 0,
            people: Vec::new(),
            crumbs: vec![CrumbSeg {
                id: None,
                label: "Archive".into(),
                is_root: false,
                is_leaf: true,
                leading_icon: Some(phosphor::ARCHIVE),
                nav_archive: true,
            }],
            explicit_color: None,
            resolved_color: None,
            color_source_name: None,
        }),
        ObjectBarTarget::ArchiveFolder(id) => {
            let f = files.get_by_id(id)?;
            let anc = app
                .archived_ancestor(&*files, id)
                .and_then(|aid| files.get_by_id(aid).map(|a| (aid, a.name.clone())));
            let mut crumbs = vec![CrumbSeg {
                id: None,
                label: "Archive".into(),
                is_root: false,
                is_leaf: false,
                leading_icon: Some(phosphor::ARCHIVE),
                nav_archive: true,
            }];
            crumbs.push(CrumbSeg {
                id: Some(f.id),
                label: f.name.clone(),
                is_root: false,
                is_leaf: true,
                leading_icon: None,
                nav_archive: false,
            });
            let now_ms = chrono::Utc::now().timestamp_millis();
            let updated_relative = if f.last_modified > 0 {
                relative_time_compact(f.last_modified as i64, now_ms)
            } else {
                String::new()
            };
            let local_att = &app.settings.local_attachment_folders;
            let visible_children: Vec<_> = files
                .children(f.id)
                .into_iter()
                .filter(|c| !crate::shell::ws_compat::is_attachment_hidden(&files, local_att, c.id))
                .collect();
            let direct_items = visible_children.len();
            let direct_subfolders = visible_children.iter().filter(|c| c.is_folder()).count();
            Some(ObjectMeta {
                id: Some(f.id),
                name: f.name.clone(),
                is_folder: true,
                is_root: false,
                in_files: false,
                is_markdown: false,
                is_thread: false,
                is_archived: true,
                is_archive_hub: false,
                archived_ancestor: anc,
                pinned: false,
                updated_relative,
                last_modified_ms: f.last_modified as i64,
                last_modified_by: f.last_modified_by.clone(),
                direct_items,
                direct_subfolders,
                attachment_count: 0,
                size_bytes: f.size_bytes,
                people: Vec::new(),
                crumbs,
                explicit_color: None,
                resolved_color: None,
                color_source_name: None,
            })
        }
        ObjectBarTarget::File(id) => {
            let f = files.get_by_id(id)?;
            let is_root = f.is_root();
            let is_folder = f.is_folder();
            let in_files = is_root || files.ancestors(id).last() == Some(&root_id);
            let doc_type = DocType::from_name(&f.name);
            let is_markdown = !is_folder && doc_type == DocType::Markdown;
            let is_thread = !is_folder && doc_type == DocType::Thread;
            let is_archived = app.is_effectively_archived(&*files, id);
            let archived_ancestor = app
                .archived_ancestor(&*files, id)
                .and_then(|aid| files.get_by_id(aid).map(|a| (aid, a.name.clone())));
            let pinned = is_pinned_item(app, id);
            let local = &app.settings.local_file_colors;
            let explicit_color = ds::own_file_color(f, local);
            let resolved_color = ds::resolve_file_color(&*files, local, id);
            let color_source_name = ds::inherited_color_source_name(&*files, local, id);

            // Collect direct & inherited collaborators (excluding self) so files inside
            // shared folders reflect everyone with access.
            let me = &ready.workspace.account.username;
            let mut people: Vec<SharePerson> = Vec::new();
            let mut seen_people: HashSet<String> = HashSet::new();
            seen_people.insert(me.to_ascii_lowercase());
            if !f.owner.is_empty() && seen_people.insert(f.owner.to_ascii_lowercase()) {
                people.push(SharePerson { username: f.owner.clone(), mode: ShareMode::Write });
            }
            let mut cur_id = Some(f.id);
            for _ in 0..256 {
                let Some(cid) = cur_id else {
                    break;
                };
                let Some(cf) = files.get_by_id(cid) else {
                    break;
                };
                for s in &cf.shares {
                    let other = if s.shared_with.eq_ignore_ascii_case(me) {
                        &s.shared_by
                    } else {
                        &s.shared_with
                    };
                    if seen_people.insert(other.to_ascii_lowercase()) {
                        people.push(SharePerson { username: other.clone(), mode: s.mode });
                    }
                }
                if cf.is_root() || cf.parent == cf.id {
                    break;
                }
                cur_id = Some(cf.parent);
            }

            // Build ancestor chain from root → leaf.
            let mut ancestors: Vec<Uuid> = files.ancestors(id).into_iter().rev().collect();
            let mut crumbs = Vec::new();
            if is_archived {
                crumbs.push(CrumbSeg {
                    id: None,
                    label: "Archive".into(),
                    is_root: false,
                    is_leaf: false,
                    leading_icon: Some(phosphor::ARCHIVE),
                    nav_archive: true,
                });
                if let Some((anc_id, anc_name)) = &archived_ancestor {
                    crumbs.push(CrumbSeg {
                        id: Some(*anc_id),
                        label: anc_name.clone(),
                        is_root: false,
                        is_leaf: false,
                        leading_icon: None,
                        nav_archive: false,
                    });
                }
                crumbs.push(CrumbSeg {
                    id: Some(f.id),
                    label: if is_folder {
                        f.name.clone()
                    } else {
                        display_file_name(&f.name).to_string()
                    },
                    is_root: false,
                    is_leaf: true,
                    leading_icon: None,
                    nav_archive: false,
                });
            } else if is_root {
                crumbs.push(CrumbSeg {
                    id: Some(root_id),
                    label: "Home".into(),
                    is_root: true,
                    is_leaf: true,
                    leading_icon: None,
                    nav_archive: false,
                });
            } else {
                if !in_files {
                    crumbs.push(CrumbSeg {
                        id: Some(root_id),
                        label: "Home".into(),
                        is_root: true,
                        is_leaf: false,
                        leading_icon: None,
                        nav_archive: false,
                    });
                }
                for anc_id in ancestors.drain(..) {
                    if let Some(anc) = files.get_by_id(anc_id) {
                        crumbs.push(CrumbSeg {
                            id: Some(anc.id),
                            label: if anc.is_root() {
                                "Home".into()
                            } else {
                                anc.name.clone()
                            },
                            is_root: anc.is_root(),
                            is_leaf: false,
                            leading_icon: None,
                            nav_archive: false,
                        });
                    }
                }
                crumbs.push(CrumbSeg {
                    id: Some(f.id),
                    label: if is_folder {
                        f.name.clone()
                    } else {
                        display_file_name(&f.name).to_string()
                    },
                    is_root: false,
                    is_leaf: true,
                    leading_icon: None,
                    nav_archive: false,
                });
            }

            let local_att = &app.settings.local_attachment_folders;
            let (direct_items, direct_subfolders) = if is_folder {
                let children: Vec<_> = files
                    .children(id)
                    .into_iter()
                    .filter(|c| {
                        c.id != id
                            && !c.is_root()
                            && !app.is_archived_file(c)
                            && !crate::shell::ws_compat::is_attachment_hidden(&files, local_att, c.id)
                    })
                    .collect();
                (children.len(), children.iter().filter(|c| c.is_folder()).count())
            } else {
                (0, 0)
            };
            let attachment_count = if !is_folder && !is_root {
                crate::components::domain::attachments::attachment_count_for_doc_in(
                    &files,
                    local_att,
                    &app.settings.local_archived,
                    &app.attachments_cache,
                    id,
                    is_thread,
                )
            } else {
                0
            };

            let now_ms = chrono::Utc::now().timestamp_millis();
            let updated_relative = if f.last_modified > 0 {
                relative_time_compact(f.last_modified as i64, now_ms)
            } else {
                String::new()
            };

            Some(ObjectMeta {
                id: Some(f.id),
                name: f.name.clone(),
                is_folder,
                is_root,
                in_files,
                is_markdown,
                is_thread,
                is_archived,
                is_archive_hub: false,
                archived_ancestor,
                pinned,
                updated_relative,
                last_modified_ms: f.last_modified as i64,
                last_modified_by: f.last_modified_by.clone(),
                direct_items,
                direct_subfolders,
                attachment_count,
                size_bytes: f.size_bytes,
                people,
                crumbs,
                explicit_color,
                resolved_color,
                color_source_name,
            })
        }
    }
}

fn build_object_commands(
    app: &ShellApp, meta: &ObjectMeta, source_offered: bool, source_on: bool,
    outline_offered: bool, outline_on: bool,
) -> Vec<Command> {
    if meta.is_archive_hub {
        let all_ids = app
            .session
            .ready()
            .map(|r| {
                let files = r.workspace.files.read().unwrap();
                app.top_level_archived_ids(&files)
            })
            .unwrap_or_default();
        if all_ids.is_empty() {
            return Vec::new();
        }
        return vec![
            Command::new(
                CommandId::FileDelete,
                "Empty archive…",
                Some(phosphor::TRASH),
                false,
                "empty clear archive delete permanently",
                A::OpenDelete(all_ids),
            )
            .destructive(),
        ];
    }

    let Some(id) = meta.id else {
        return Vec::new();
    };
    if meta.is_archived {
        let mut cmds = Vec::new();
        if let Some((anc_id, anc_name)) = &meta.archived_ancestor {
            cmds.push(Command::new(
                CommandId::FileArchive,
                "Restore to Home",
                Some(phosphor::ARROW_COUNTER_CLOCKWISE),
                true,
                "restore unarchive home root",
                A::RestoreToHome(vec![id]),
            ));
            cmds.push(Command::new(
                CommandId::FileArchive,
                format!("Restore \"{anc_name}\""),
                Some(phosphor::FOLDER_OPEN),
                true,
                "restore parent folder unarchive",
                A::UnarchiveFiles(vec![*anc_id, id]),
            ));
        } else {
            cmds.push(Command::new(
                CommandId::FileArchive,
                "Restore",
                Some(phosphor::ARROW_COUNTER_CLOCKWISE),
                true,
                "restore unarchive recover",
                A::UnarchiveFiles(vec![id]),
            ));
        }
        cmds.push(Command::new(
            CommandId::NavArchive,
            "Open Archive",
            Some(phosphor::ARCHIVE),
            false,
            "archive list",
            A::OpenWorkspaceView(crate::shell::action::WorkspaceSmartView::Archive),
        ));
        cmds.push(
            Command::new(
                CommandId::FileDelete,
                "Delete permanently…",
                Some(phosphor::TRASH),
                false,
                "delete permanently erase remove",
                A::OpenDelete(vec![id]),
            )
            .with_separator()
            .destructive(),
        );
        return cmds;
    }
    if meta.is_root {
        let mut root_cmds = vec![Command::new(
            CommandId::FolderNewNote,
            "New Note in Home",
            Some(phosphor::NOTE_PENCIL),
            true,
            "create note document home",
            A::CreateAt {
                folder: Some(id),
                alongside: None,
                kind: crate::shell::action::CreateKind::Note,
            },
        )];
        if app.is_beta() {
            root_cmds.push(Command::new(
                CommandId::FolderNewThread,
                "New Thread in Home",
                Some(phosphor::CHATS),
                true,
                "create thread agent chat session home",
                A::CreateAt {
                    folder: Some(id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Thread,
                },
            ));
        }
        root_cmds.extend([
            Command::new(
                CommandId::FolderNewFolder,
                "New Folder in Home",
                Some(phosphor::FOLDER_PLUS),
                false,
                "create folder directory home",
                A::CreateAt {
                    folder: Some(id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Folder,
                },
            ),
            Command::new(
                CommandId::FolderNewDrawing,
                "New Drawing in Home",
                Some(phosphor::PAINT_BRUSH),
                false,
                "create drawing sketch svg home",
                A::CreateAt {
                    folder: Some(id),
                    alongside: None,
                    kind: crate::shell::action::CreateKind::Drawing,
                },
            ),
            Command::new(
                CommandId::FolderImport,
                "Import into Home…",
                Some(phosphor::DOWNLOAD_SIMPLE),
                false,
                "import upload file home",
                A::Import,
            ),
        ]);
        return root_cmds;
    }

    let parent_id = meta
        .crumbs
        .len()
        .checked_sub(2)
        .and_then(|idx| meta.crumbs.get(idx))
        .and_then(|c| c.id);
    let mut cmds = file_lifecycle_commands(
        id,
        &meta.name,
        meta.is_folder,
        meta.is_root,
        meta.is_markdown,
        meta.pinned,
        meta.in_files,
        false,
        parent_id,
        app.is_beta(),
    );

    let mut added_view_sep = false;
    if !meta.is_folder && !meta.is_root {
        let mut attach_cmd = Command::new(
            CommandId::AttachFile,
            "Attach file…",
            Some(phosphor::PAPERCLIP),
            false,
            "attach file image pdf upload insert media",
            A::AttachFilePick(id),
        );
        attach_cmd = attach_cmd.with_separator();
        added_view_sep = true;
        cmds.push(attach_cmd);
        cmds.push(Command::new(
            CommandId::ManageAttachments,
            "Attachments…",
            Some(phosphor::PAPERCLIP),
            false,
            "attachments files media unused popover",
            A::ToggleAttachmentsPopover(id),
        ));
    }
    if source_offered {
        let mut cmd = Command::new(
            CommandId::ViewToggleSource,
            if source_on { "Exit Source Mode" } else { "View Source Mode" },
            Some(phosphor::CODE),
            false,
            "source raw markdown code view",
            A::ToggleSource,
        );
        if !added_view_sep {
            cmd = cmd.with_separator();
            added_view_sep = true;
        }
        cmds.push(cmd);
    }
    if outline_offered {
        let mut cmd = Command::new(
            CommandId::ViewToggleOutline,
            if outline_on { "Hide Outline" } else { "Show Outline" },
            Some(phosphor::LIST_DASHES),
            false,
            "outline headings toc table of contents",
            A::ToggleSidecar,
        );
        if !added_view_sep {
            cmd = cmd.with_separator();
        }
        cmds.push(cmd);
    }

    // Color commands searchable from `⌘K` / `•••`.
    let color_specs: [(FileColor, &'static str); 7] = [
        (FileColor::Foreground, "color accent mono monochrome ink neutral grey gray"),
        (FileColor::Red, "color accent red crimson rose"),
        (FileColor::Green, "color accent green emerald"),
        (FileColor::Yellow, "color accent yellow gold amber"),
        (FileColor::Blue, "color accent blue azure"),
        (FileColor::Magenta, "color accent magenta purple violet pink"),
        (FileColor::Cyan, "color accent cyan teal aqua"),
    ];
    for (ci, (c, kw)) in color_specs.into_iter().enumerate() {
        let mut cmd = Command::new(
            CommandId::FileSetColor,
            format!("Color: {}", ds::file_color_name(c)),
            Some(phosphor::PALETTE),
            false,
            kw,
            A::SetFileColor(vec![id], Some(c)),
        );
        if ci == 0 {
            cmd = cmd.with_separator();
        }
        cmds.push(cmd);
    }
    cmds.push(Command::new(
        CommandId::FileSetColor,
        "Color: Inherit (clear)",
        Some(phosphor::PALETTE),
        false,
        "color accent inherit clear reset default none",
        A::SetFileColor(vec![id], None),
    ));

    cmds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_count_inserts_thousands_commas() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(12), "12");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1240), "1,240");
        assert_eq!(format_count(1_000_000), "1,000,000");
    }

    #[test]
    fn collaborator_summary_matches_b3_spec() {
        assert_eq!(format_collaborator_summary(&[], &[]), "Only you");
        assert_eq!(format_collaborator_summary(&["parth", "smail"], &["adam"]), "parth, smail + 1");
        assert_eq!(
            format_collaborator_summary(&["parth"], &["smail", "adam", "bob"]),
            "parth + 3"
        );
        assert_eq!(format_collaborator_summary(&["parth"], &[]), "parth");
        assert_eq!(format_collaborator_summary(&[], &["parth", "smail", "adam"]), "parth, smail + 1");
        assert_eq!(format_collaborator_summary(&[], &["parth"]), "parth");
    }

    #[test]
    fn relative_time_compact_formats_minutes_hours_and_days() {
        let now = 1_760_000_000_000_i64;
        assert_eq!(relative_time_compact(now - 10_000, now), "just now");
        assert_eq!(relative_time_compact(now - 2 * 60_000, now), "2m ago");
        assert_eq!(relative_time_compact(now - 18 * 60_000, now), "18m ago");
        assert_eq!(relative_time_compact(now - 3 * 3_600_000, now), "3h ago");
        assert_eq!(relative_time_compact(now - 4 * 86_400_000, now), "4d ago");
    }

    #[test]
    fn doc_info_stats_computes_reading_time_counts_and_zero_duplicate_bytes() {
        let md = b"# Keys\n\nRotate every quarter.\n\nSecond paragraph here.\n";
        let stats = compute_doc_info_stats("prod-keys.md", md);
        assert_eq!(
            stats,
            DocInfoStats::Text {
                words: 8,
                reading_mins: 1,
                chars: md.len(),
                lines: 5,
                paragraphs: 3,
                size_bytes: md.len() as u64,
            }
        );

        // 401 words -> ((401 + 199) / 200).max(1) == 3 min read.
        let long_md = vec!["word"; 401].join(" ");
        match compute_doc_info_stats("essay.md", long_md.as_bytes()) {
            DocInfoStats::Text { words, reading_mins, .. } => {
                assert_eq!(words, 401);
                assert_eq!(reading_mins, 3);
            }
            other => panic!("expected Text stats, got {other:?}"),
        }

        // Binary / non-text types report 2-up kind + size with ZERO duplicate byte count.
        assert_eq!(
            compute_doc_info_stats("diagram.svg", b"<svg></svg>"),
            DocInfoStats::Other { kind: "Drawing".into(), size_bytes: 11 }
        );
        assert_eq!(
            compute_doc_info_stats("spec.pdf", b"%PDF-1.7"),
            DocInfoStats::Other { kind: "PDF".into(), size_bytes: 8 }
        );
        assert_eq!(
            compute_doc_info_stats("sync.thread", b"{}"),
            DocInfoStats::Other { kind: "Thread".into(), size_bytes: 2 }
        );

        // PNG image reports pixel dimensions, format, and size.
        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::new(32, 16);
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .expect("encode png");
        assert_eq!(
            compute_doc_info_stats("shot.png", &png_bytes),
            DocInfoStats::Image {
                dims: Some((32, 16)),
                format: "PNG".into(),
                size_bytes: png_bytes.len() as u64,
            }
        );
    }

    #[test]
    fn tonal_stat_bar_cells_have_expected_arity_and_no_duplicate_bytes() {
        let mk_meta = |name: &str, is_folder: bool| ObjectMeta {
            id: Some(Uuid::new_v4()),
            name: name.into(),
            is_folder,
            is_root: false,
            in_files: true,
            is_markdown: name.ends_with(".md"),
            is_thread: name.ends_with(".thread"),
            is_archived: false,
            is_archive_hub: false,
            archived_ancestor: None,
            pinned: false,
            updated_relative: "4d ago".into(),
            last_modified_ms: 1_760_000_000_000,
            last_modified_by: "travis".into(),
            direct_items: 14,
            direct_subfolders: 3,
            attachment_count: 0,
            size_bytes: 14_540,
            people: Vec::new(),
            crumbs: Vec::new(),
            explicit_color: None,
            resolved_color: None,
            color_source_name: None,
        };

        // Markdown -> 3-up + exact chars/lines/paragraphs tooltip.
        let (md_cells, md_tip) = build_stat_cells(
            &mk_meta("roadmap.md", false),
            Some(&InfoStats::Document(DocInfoStats::Text {
                words: 1240,
                reading_mins: 7,
                chars: 7400,
                lines: 90,
                paragraphs: 22,
                size_bytes: 8600,
            })),
        );
        assert_eq!(md_cells.len(), 3);
        assert_eq!(md_cells[0].value, "1,240");
        assert_eq!(md_cells[0].label, "words");
        assert_eq!(md_cells[1].value, "7 min");
        assert_eq!(md_cells[1].label, "read");
        assert_eq!(md_cells[2].label, "size");
        assert!(md_tip.as_deref().unwrap().contains("7,400 chars"));
        assert!(md_tip.as_deref().unwrap().contains("90 lines"));
        assert!(md_tip.as_deref().unwrap().contains("22 paragraphs"));

        // PDF -> 2-up (kind | size) with zero duplicate byte string.
        let (pdf_cells, _) = build_stat_cells(
            &mk_meta("spec.pdf", false),
            Some(&InfoStats::Document(DocInfoStats::Other {
                kind: "PDF".into(),
                size_bytes: 14_540,
            })),
        );
        assert_eq!(pdf_cells.len(), 2);
        assert_eq!(pdf_cells[0].value, "PDF");
        assert_eq!(pdf_cells[0].label, "kind");
        assert_eq!(pdf_cells[1].label, "size");
        assert!(!pdf_cells[0].label.contains("KB") && !pdf_cells[0].label.contains("B"));

        // Folder -> 3-up (items | subfolders | total).
        let (dir_cells, _) = build_stat_cells(
            &mk_meta("Engineering", true),
            Some(&InfoStats::Folder {
                total_docs: 11,
                total_subfolders: 3,
                total_bytes: 2_516_582,
            }),
        );
        assert_eq!(dir_cells.len(), 3);
        assert_eq!(dir_cells[0].value, "14");
        assert_eq!(dir_cells[0].label, "items");
        assert_eq!(dir_cells[1].value, "3");
        assert_eq!(dir_cells[1].label, "subfolders");
        assert_eq!(dir_cells[2].label, "total");

        // Kind + privacy subtitle and Updated row formatting.
        assert_eq!(format_kind_privacy_subtitle("note.md", false, false, false), "Markdown · Private");
        assert_eq!(format_kind_privacy_subtitle("hero.png", false, false, true), "PNG Image · Shared");
        assert_eq!(format_kind_privacy_subtitle("Docs", true, false, false), "Folder · Private");
        assert_eq!(format_updated_row_value("4d ago", "travis"), "4d ago · travis");
        assert_eq!(format_updated_row_value("4d ago", ""), "4d ago");
        assert!(format_exact_local_timestamp(1_760_000_000_000).is_some());
    }

    #[test]
    fn avatar_color_uses_canonical_username_color_hue() {
        use crate::components::ds::kit::color::{ColorSystem, Hue, ThemeSeed};
        use workspace_rs::theme::palette_v2::{Mode, username_color};

        let ds = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));
        for name in ["travis", "parth", "smail", "adam", "alice", "bob"] {
            let expected = ds.cs.scale(Hue::from_palette(username_color(name))).solid();
            assert_eq!(avatar_color(&ds, name), expected);
        }
    }

    #[test]
    fn avatar_initial_ink_uses_on_solid_for_high_contrast_on_yellow() {
        use crate::components::ds::kit::color::{ColorSystem, Hue, ThemeSeed};
        use workspace_rs::theme::palette_v2::Mode;

        // Find a username that hashes to `Hue::Yellow` so we test the exact S2 failure case.
        let yellow_user = (0..256)
            .map(|i| format!("user_{i}"))
            .find(|name| ds::peer_hue(name) == Hue::Yellow)
            .expect("should find a username hashing to Hue::Yellow");

        for mode in [Mode::Dark, Mode::Light] {
            let ds =
                DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), mode));
            let scale = ds.cs.scale(Hue::Yellow);
            let (bg, fg) = avatar_colors(&ds, &yellow_user);
            assert_eq!(bg, scale.solid());
            assert_eq!(fg, scale.on_solid);
            assert_ne!(
                fg,
                Color32::WHITE,
                "Yellow avatar solid must use dark on_solid ink, never hardcoded WHITE"
            );
        }
    }

    #[test]
    fn share_trigger_reserves_colored_presence_stack_for_live_peers_only() {
        // Unshared, nobody live → quiet icon-only button.
        assert_eq!(
            resolve_share_trigger(0, 0),
            ShareTriggerKind::Unshared { tooltip: "Share & info" }
        );

        // Shared with 1 collaborator, nobody live → calm ghost count button, never live stack.
        assert_eq!(
            resolve_share_trigger(0, 1),
            ShareTriggerKind::SharedQuiet {
                label: "1".into(),
                tooltip: "Shared with 1 person · Info".into(),
            }
        );

        // Shared with multiple collaborators, nobody live → calm ghost count button.
        assert_eq!(
            resolve_share_trigger(0, 3),
            ShareTriggerKind::SharedQuiet {
                label: "3".into(),
                tooltip: "Shared with 3 people · Info".into(),
            }
        );

        // Live peers present → colored O1 Live Ring Stack (whether or not static list is larger).
        assert_eq!(resolve_share_trigger(1, 0), ShareTriggerKind::LivePresence);
        assert_eq!(resolve_share_trigger(2, 4), ShareTriggerKind::LivePresence);
    }

    #[test]
    fn inline_rename_click_away_and_escape_surrender_focus_immediately() {
        use crate::components::ds::kit::color::{ColorSystem, ThemeSeed};
        use crate::shell::InlineRenameState;
        use workspace_rs::theme::palette_v2::{Mode, Theme, ThemeExt};

        let ctx = egui::Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        ctx.set_lb_theme(Theme::default(Mode::Dark));
        let ds = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));
        let km = Keymap::default();

        let file_id = Uuid::new_v4();
        let edit_id = InlineRenameState::edit_id(file_id);
        let crumbs = vec![CrumbSeg {
            id: Some(file_id),
            label: "sync-chat".into(),
            is_root: false,
            is_leaf: true,
            leading_icon: None,
            nav_archive: false,
        }];
        let bounds = Rect::from_min_size(pos2(12.0, 0.0), vec2(500.0, OBJECT_BAR_H));

        // 1. Click away commits and immediately releases focus + marks `closing`.
        let mut rename = Some(InlineRenameState {
            id: file_id,
            stem: "sync-chat".into(),
            ext: Some("thread".into()),
            need_focus: true,
            from_create: false,
            closing: false,
        });
        let mut queue = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    paint_breadcrumbs(&mut rename, ui, &ds, &ds, &km, bounds, &crumbs, false, &mut queue);
                });
            },
        );
        out.textures_delta.clear();
        assert!(ctx.memory(|m| m.has_focus(edit_id)), "rename field should claim focus on open");
        assert!(queue.is_empty());

        let click_away_pos = pos2(400.0, 420.0);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
                events: vec![egui::Event::PointerButton {
                    pos: click_away_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    paint_breadcrumbs(&mut rename, ui, &ds, &ds, &km, bounds, &crumbs, false, &mut queue);
                });
            },
        );
        out.textures_delta.clear();
        assert!(
            !ctx.memory(|m| m.has_focus(edit_id)),
            "clicking away must immediately surrender rename focus"
        );
        assert!(rename.as_ref().is_some_and(|r| r.closing));
        assert!(matches!(queue.as_slice(), [Action::CommitInlineRename]));

        // 2. Escape cancels and immediately releases focus + marks `closing`.
        let mut rename = Some(InlineRenameState {
            id: file_id,
            stem: "sync-chat".into(),
            ext: Some("thread".into()),
            need_focus: true,
            from_create: false,
            closing: false,
        });
        queue.clear();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    paint_breadcrumbs(&mut rename, ui, &ds, &ds, &km, bounds, &crumbs, false, &mut queue);
                });
            },
        );
        out.textures_delta.clear();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    paint_breadcrumbs(&mut rename, ui, &ds, &ds, &km, bounds, &crumbs, false, &mut queue);
                });
            },
        );
        out.textures_delta.clear();
        assert!(!ctx.memory(|m| m.has_focus(edit_id)));
        assert!(rename.as_ref().is_some_and(|r| r.closing));
        assert!(matches!(queue.as_slice(), [Action::CancelInlineRename]));
    }

    #[test]
    fn local_parent_path_shortens_home_and_middle_elides_keeping_leaf_folder() {
        let ctx = egui::Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let home = std::path::Path::new("/Users/travis");
        let deep = std::path::Path::new("/Users/travis/Code/lockbook/clients/desktop/src");
        let shortened = shorten_local_parent_path(deep, Some(home));
        assert_eq!(shortened, "~/Code/lockbook/clients/desktop/src");

        let fitted = fit_local_parent_path(&ctx, &shortened, 150.0, Color32::WHITE);
        assert!(
            fitted.ends_with("/src") && fitted.contains('…'),
            "narrow local path must start/middle-elide while keeping leaf folder, got {fitted:?}"
        );
    }

    #[test]
    fn popover_stat_bar_fill_steps_off_card_fill_in_light_dark_and_high_contrast() {
        use crate::components::kit::color::{ColorSystem, Contrast, ThemeSeed};
        use workspace_rs::theme::palette_v2::Mode;

        for (mode, mode_name) in [(Mode::Dark, "Dark"), (Mode::Light, "Light")] {
            for contrast in [Contrast::Standard, Contrast::High] {
                let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                let ds = DesktopDs::from_color_system(cs);
                let card = ds.el().surface.card_fill(&ds.cs);
                let stat = popover_stat_bar_fill(&ds);
                assert_ne!(
                    stat, card,
                    "stat bar tonal plate must contrast with popover card_fill in {mode_name}/{contrast:?}"
                );
            }
        }
    }
}
