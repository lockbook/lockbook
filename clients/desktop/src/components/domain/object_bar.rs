//! Universal Object Bar (`38pt`) rendered directly below the attached tab strip
//! across Notes, Drawings, PDFs, Images, and Folder / Recents / Shared tabs.
//!
//! Combines clickable breadcrumbs (with the real Lockbook logo for Root), a
//! collaborator & info popover anchored to an overlapping avatar stack (ready
//! for live presence indicators), Pin toggle (files & folders), persisted `Aa`
//! formatting bar toggle, active `Source ×` exit pill, `Outline` toggle (when
//! headings exist), and a unified `•••` trigger that opens the searchable
//! contextual Action Panel (`⌘K`).

use egui::{
    Area, Color32, CornerRadius, Id, Order, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2,
};
use lb::Uuid;
use lb::model::file::{FileColor, ShareMode};
use workspace_rs::file_cache::FilesExt;
use workspace_rs::show::DocType;

use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::space::Space as DsSpace,
    kit::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, claim, display_file_name, phosphor};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::commands::{
    Command, CommandId, CommandScope, CommandScopeStack, Keymap, file_lifecycle_commands,
};
use crate::shell::ops::is_pinned_item;
use crate::shell::prefs::relative_modified;

/// Subordinate to the `40pt` titleband above while giving uniform `28pt`
/// `ButtonSize::Compact` controls `5pt` of clean vertical air on both sides.
pub const OBJECT_BAR_H: f32 = 38.0;
const BAR_BTN_H: f32 = ButtonSize::Compact.height();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectBarTarget {
    /// Any document or folder (including vault root).
    File(Uuid),
    /// Unified Recents browse tab.
    Recents,
    /// Unified Shared browse tab (`by_me = true` when viewing outgoing shares).
    Shared { by_me: bool },
}

#[derive(Clone)]
struct CrumbSeg {
    id: Option<Uuid>,
    label: String,
    is_root: bool,
    is_leaf: bool,
    /// Set on the single crumb (ancestor or leaf) that originates the active item's color.
    origin_color: Option<FileColor>,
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
    pinned: bool,
    location: String,
    modified: String,
    people: Vec<SharePerson>,
    live_peers: Vec<lb::model::api::PeerPresence>,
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
                    .map(|md| (md.outline_offered, md.outline_open()))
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
            "Actions",
            Some(&cmdk_kbd),
        );
        if activated(&resp) {
            queue.push(A::ToggleActionsMenu(slot));
        }
        has_canvas_group = true;
    }

    // 2) Outline toggle (only when the document has headings).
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

    // 4) `Aa` persisted formatting bar toggle (Markdown documents only).
    if meta.is_markdown {
        let kbd = keymap.label(CommandId::ViewToggleFormattingBar);
        let (_, resp) = show_bar_button(
            ui,
            ds,
            &mut right_x,
            cy,
            gap,
            Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::TEXT_AA)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .selected(app.settings.show_formatting_bar)
                .id(ui.make_persistent_id("obj_aa_toggle")),
            if app.settings.show_formatting_bar {
                "Hide formatting bar"
            } else {
                "Show formatting bar"
            },
            kbd.as_deref(),
        );
        if activated(&resp) {
            queue.push(A::ToggleFormattingBar);
        }
        has_canvas_group = true;
    }

    // Subtle hairline divider between canvas/actions cluster and object metadata (`Pin` + `Share`).
    let has_meta_group = meta.id.is_some_and(|_| !meta.is_root);
    if has_canvas_group && has_meta_group {
        right_x -= 4.0;
        ui.painter().vline(
            right_x,
            (cy - 7.0)..=(cy + 7.0),
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
        right_x -= 6.0;
    }

    // 5) Pin toggle (documents & non-root folders in Files).
    if let Some(id) = meta.id.filter(|_| !meta.is_root && meta.in_files) {
        let kbd = keymap.label(CommandId::FilePin);
        let mut btn = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PUSH_PIN)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .id(ui.make_persistent_id("obj_pin_btn"));
        if meta.pinned {
            btn = btn.icon_tint(ds.cs.warning().text_low());
        }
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

    // 6) Collaborator Avatar Stack (`O1 · Live Ring Stack` when live peers are active) / Share button + Info Popover.
    let mut popover_anchor: Option<Pos2> = None;
    let mut popover_trigger: Option<Rect> = None;
    if let Some(id) = meta.id.filter(|_| !meta.is_root) {
        let open = is_info_popover_open(ui.ctx(), id);
        let (slot, resp) = if !meta.live_peers.is_empty() {
            let live_refs: Vec<&lb::model::api::PeerPresence> = meta.live_peers.iter().collect();
            let avatars = ds::presence_avatars(&live_refs);
            let stack_w = (ds::presence_ring_stack_width(9.5, avatars.len()) + 12.0).max(BAR_BTN_H);
            let slot = Rect::from_center_size(
                pos2(right_x - stack_w * 0.5, cy),
                vec2(stack_w, BAR_BTN_H),
            );
            let resp = ui.interact(slot, ui.make_persistent_id("obj_live_ring_stack"), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let bg_active = open || resp.hovered();
            if bg_active {
                let r = ds.el().corner.control_radius(slot.height()).round() as u8;
                ui.painter()
                    .rect_filled(slot, CornerRadius::same(r), ds.cs.neutral.ui_bg_hover());
            }
            let ground = if bg_active { ds.cs.neutral.ui_bg_hover() } else { ds.cs.neutral.app_bg() };
            let _ = ds::paint_presence_ring_stack(
                ui,
                ds,
                slot.right() - 6.0,
                slot.center().y,
                9.5,
                &avatars,
                ground,
                None,
            );
            let tip = avatars
                .iter()
                .map(|p| format!("{} · {}", p.username, if p.editing { "Editing" } else { "Viewing" }))
                .collect::<Vec<_>>()
                .join("\n");
            ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
            right_x = slot.left() - gap;
            (slot, resp)
        } else if meta.people.is_empty() {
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
                    .id(ui.make_persistent_id("obj_share_info_btn")),
                "Share & info",
                None,
            )
        } else {
            let shown = meta.people.len().min(3);
            let stack_w = (19.0 + (shown.saturating_sub(1) as f32) * 14.0 + 12.0).max(BAR_BTN_H);
            let slot = Rect::from_center_size(
                pos2(right_x - stack_w * 0.5, cy),
                vec2(stack_w, BAR_BTN_H),
            );
            let resp = avatar_stack_btn(ui, ds, slot, &meta.people, open);
            ds::show_tooltip(ui.ctx(), ds, &resp, "Collaborators & info", None);
            right_x = slot.left() - gap;
            (slot, resp)
        };
        if activated(&resp) {
            toggle_info_popover(ui.ctx(), id);
        }
        if is_info_popover_open(ui.ctx(), id) {
            popover_anchor = Some(pos2(slot.right(), slot.bottom() + 6.0));
            popover_trigger = Some(slot);
        }
    }

    // ── Left cluster: interactive breadcrumbs (with `C1`/`R1` inline leaf title edit) ──
    let crumbs_rect = Rect::from_min_max(
        pos2(rect.left() + h_pad, rect.top()),
        pos2((right_x - 8.0).max(rect.left() + h_pad + 40.0), rect.bottom()),
    );
    paint_breadcrumbs(
        &mut app.inline_rename,
        ui,
        global_ds,
        ds,
        &keymap,
        crumbs_rect,
        &meta.crumbs,
        queue,
    );

    // ── Render Collaborator & Info Popover if open ──
    if let (Some(id), Some(anchor), Some(trigger)) = (meta.id, popover_anchor, popover_trigger) {
        show_info_popover(ui.ctx(), ds, &meta, id, anchor, trigger, queue);
    }

    claim(ui, rect);
}

#[allow(clippy::too_many_arguments)]
fn paint_breadcrumbs(
    inline_rename: &mut Option<crate::shell::InlineRenameState>, ui: &mut Ui,
    global_ds: &DesktopDs, ds: &DesktopDs, keymap: &Keymap<'_>, bounds: Rect, crumbs: &[CrumbSeg],
    queue: &mut Vec<Action>,
) {
    let mut x = bounds.left();
    let cy = bounds.center().y;
    let sep_w = 14.0;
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
                let icon_reserve = if seg.is_root { 21.0 } else { 0.0 };
                let dot_reserve = if seg.origin_color.is_some() { 9.0 } else { 0.0 };
                let (_, m) = prepare_custom(
                    ui.ctx(),
                    &seg.label,
                    12.0,
                    16.0,
                    if seg.is_leaf { Weight::Strong } else { Weight::Regular },
                    ds.cs.neutral.text_high(),
                    320.0,
                    1,
                    false,
                    false,
                );
                icon_reserve + dot_reserve + m.box_rect.width() + 12.0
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
                        origin_color: None,
                    },
                );
            } else if visible_crumbs.len() == 3 && total_w(&visible_crumbs) > bounds.width() {
                visible_crumbs[1] = CrumbSeg {
                    label: "…".to_owned(),
                    id: None,
                    is_root: false,
                    is_leaf: false,
                    origin_color: None,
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
                10.0,
                el.icon_style,
                ds.cs.muted_text,
            );
            x += sep_w;
        }

        let rem = (bounds.right() - x).max(0.0);
        if rem < 20.0 {
            break;
        }

        let clickable = seg.id.is_some() && !(seg.is_leaf && seg.is_root);

        // `L1`: When nested inside a folder or note, Root sits as a clean 28×28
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
            ds::paint_lockbook_mark(ui, global_ds, pos2(pill_r.center().x, cy - 0.5), 17.0, false);
            ds::show_tooltip(ui.ctx(), ds, &resp, "Home", None);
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
            && inline_rename.as_ref().is_some_and(|r| Some(r.id) == seg.id)
        {
            if let Some(ren) = inline_rename.as_mut() {
                let edit_w = rem.clamp(120.0, 260.0);
                let slot = Rect::from_center_size(
                    pos2(x + edit_w * 0.5, cy),
                    vec2(edit_w, BAR_BTN_H),
                );
                let host_id = Id::unique(("obj_inline_rename", ren.id));
                let req_focus = ren.need_focus;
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
                        .request_focus(req_focus)
                        .show(ui, edit_w)
                    },
                );
                if req_focus && ui.memory(|m| m.has_focus(out.edit_id)) {
                    ren.need_focus = false;
                    // Select the entire editable stem on initial focus so typing replaces immediately.
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), out.edit_id) {
                        let len = ren.stem.chars().count();
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(len),
                        )));
                        state.store(ui.ctx(), out.edit_id);
                    }
                }
                if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                    queue.push(A::CancelInlineRename);
                } else if out.submitted
                    || (!ren.need_focus && out.resp.lost_focus())
                {
                    queue.push(A::CommitInlineRename);
                }
                x += edit_w;
                continue;
            }
        }

        let icon_reserve = if seg.is_root { 21.0 } else { 0.0 };
        let dot_reserve = if seg.origin_color.is_some() { 9.0 } else { 0.0 };
        let pad_x = 6.0;
        let max_text_w = (rem - pad_x * 2.0 - icon_reserve - dot_reserve).max(12.0);
        let weight = if seg.is_leaf { Weight::Strong } else { Weight::Regular };
        let ink = if seg.is_leaf { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &seg.label,
            12.0,
            16.0,
            weight,
            ink,
            max_text_w,
            1,
            false,
            false,
        );
        let pill_w = (icon_reserve + dot_reserve + m.box_rect.width() + pad_x * 2.0).min(rem);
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
            ds::paint_lockbook_mark(ui, global_ds, pos2(tx + 7.5, cy - 0.5), 16.0, false);
            tx += icon_reserve;
        }
        if let Some(col) = seg.origin_color {
            let dot_col = ds.cs.accent_scale(ds::accent_from_file_color(col)).solid();
            ui.painter().circle_filled(pos2(tx + 2.0, cy), 1.75, dot_col);
            tx += dot_reserve;
        }
        paint_on_baseline(ui.painter(), sh, m, tx, cy + m.ascender_h * 0.5);

        if clickable {
            if seg.is_leaf && !seg.is_root {
                let kbd = keymap.label(CommandId::FileRename);
                ds::show_tooltip(ui.ctx(), ds, &resp, "Rename", kbd.as_deref());
                if resp.clicked() {
                    if let Some(id) = seg.id {
                        queue.push(A::OpenRename(id));
                    }
                }
            } else if let Some(id) = seg.id {
                ds::show_tooltip(ui.ctx(), ds, &resp, "Open folder", None);
                if resp.clicked() {
                    queue.push(A::OpenFolder(id));
                }
            }
        }

        x += pill_w;
    }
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
    ds::show_tooltip(ui.ctx(), ds, &resp, tip, shortcut);
    *right_x = slot.left() - gap;
    (slot, resp)
}

fn avatar_color(ds: &DesktopDs, name: &str) -> Color32 {
    ds.cs.scale(ds::peer_hue(name)).solid()
}

fn paint_avatar_circle(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, username: &str,
) {
    let bg = avatar_color(ds, username);
    ui.painter().circle_filled(center, radius, bg);
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.5, ds.cs.neutral.app_bg()));
    let initial: String = username
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &initial,
        radius * 1.05,
        radius * 1.3,
        Weight::Strong,
        Color32::WHITE,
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

fn avatar_stack_btn(
    ui: &mut Ui, ds: &DesktopDs, slot: Rect, people: &[SharePerson], open: bool,
) -> egui::Response {
    let resp = ui.interact(slot, ui.make_persistent_id("obj_avatar_stack"), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if open || resp.hovered() {
        let r = ds.el().corner.control_radius(slot.height()).round() as u8;
        ui.painter()
            .rect_filled(slot, CornerRadius::same(r), ds.cs.neutral.ui_bg_hover());
    }
    let r = 9.5;
    let mut cx = slot.left() + r + 6.0;
    for person in people.iter().take(3) {
        paint_avatar_circle(ui, ds, pos2(cx, slot.center().y), r, &person.username);
        cx += 14.0;
    }
    resp
}

// ---------------------------------------------------------------------------
// Collaborator & Folder/File Info Popover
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

fn toggle_info_popover(ctx: &egui::Context, file_id: Uuid) {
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

pub fn close_info_popover(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove_temp::<OpenInfoPopover>(info_popover_id()));
}

fn show_info_popover(
    ctx: &egui::Context, ds: &DesktopDs, meta: &ObjectMeta, id: Uuid, anchor: Pos2,
    trigger: Rect, queue: &mut Vec<Action>,
) {
    let opened_pass = ctx
        .data(|d| d.get_temp::<OpenInfoPopover>(info_popover_id()).map(|p| p.opened_pass))
        .unwrap_or(0);
    let pass = ctx.cumulative_pass_nr();

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close_info_popover(ctx);
        return;
    }

    let pop_w = 284.0;
    let screen = ctx.content_rect();
    let left = (anchor.x - pop_w).clamp(screen.left() + 8.0, (screen.right() - pop_w - 8.0).max(8.0));
    let top = anchor.y.clamp(screen.top() + 8.0, (screen.bottom() - 180.0).max(8.0));

    let el = ds.el();
    let pop_radius = ds::kit::controls::overlay_radius(el);
    let area_resp = Area::new(Id::unique("shell_object_info_popover_area"))
        .order(Order::Foreground)
        .fixed_pos(pos2(left, top))
        .show(ctx, |ui| {
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let frame = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(12));

            let inner = frame.show(ui, |ui| {
                ui.set_width(pop_w - 24.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 8.0);

                // Header
                ui.horizontal(|ui| {
                    let title = if meta.is_folder {
                        meta.name.as_str()
                    } else {
                        display_file_name(&meta.name)
                    };
                    paint_role(
                        ui,
                        &ds.cs,
                        TextRole::Ui,
                        Ink::Primary,
                        Some(Weight::Strong),
                        title,
                        196.0,
                        1,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let status = if !meta.live_peers.is_empty() {
                            format!("{} live", meta.live_peers.len())
                        } else if meta.people.is_empty() {
                            "Private".to_string()
                        } else if meta.people.len() == 1 {
                            "1 person".to_string()
                        } else {
                            format!("{} people", meta.people.len())
                        };
                        paint_role(
                            ui,
                            &ds.cs,
                            TextRole::Caption,
                            Ink::Tertiary,
                            None,
                            &status,
                            70.0,
                            1,
                        );
                    });
                });

                // Collaborators list: live peers first with live rings & status, then offline shares.
                let card_fill = el.surface.card_fill(&ds.cs);
                if !meta.live_peers.is_empty() || !meta.people.is_empty() {
                    for peer in &meta.live_peers {
                        let editing =
                            peer.activity == lb::model::api::PresenceActivity::Editing;
                        ui.horizontal(|ui| {
                            let (av_r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                            ds::paint_presence_ring_avatar(
                                ui,
                                ds,
                                av_r.center(),
                                9.0,
                                ds::kit::file_row::PresenceAvatar {
                                    username: &peer.username,
                                    editing,
                                },
                                card_fill,
                            );
                            ui.add_space(6.0);
                            paint_role(
                                ui,
                                &ds.cs,
                                TextRole::Ui,
                                Ink::Primary,
                                Some(Weight::Strong),
                                &peer.username,
                                126.0,
                                1,
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let status_str = if editing { "Editing now" } else { "Viewing now" };
                                    let status_col = if editing {
                                        ds.cs.scale(ds::peer_hue(&peer.username)).text_low()
                                    } else {
                                        ds.cs.neutral.text_low()
                                    };
                                    let (sh, m) = prepare_custom(
                                        ui.ctx(),
                                        status_str,
                                        11.0,
                                        14.0,
                                        if editing { Weight::Strong } else { Weight::Regular },
                                        status_col,
                                        76.0,
                                        1,
                                        false,
                                        false,
                                    );
                                    let (sr, _) = ui.allocate_exact_size(
                                        vec2(m.box_rect.width(), 16.0),
                                        Sense::hover(),
                                    );
                                    paint_on_baseline(
                                        ui.painter(),
                                        sh,
                                        m,
                                        sr.left(),
                                        sr.center().y + m.ascender_h * 0.5,
                                    );
                                },
                            );
                        });
                    }
                    for person in &meta.people {
                        if meta
                            .live_peers
                            .iter()
                            .any(|lp| lp.username == person.username)
                        {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let (av_r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                            paint_avatar_circle(ui, ds, av_r.center(), 9.0, &person.username);
                            ui.add_space(6.0);
                            paint_role(
                                ui,
                                &ds.cs,
                                TextRole::Ui,
                                Ink::Primary,
                                None,
                                &person.username,
                                130.0,
                                1,
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let role = match person.mode {
                                        ShareMode::Write => "Can edit",
                                        ShareMode::Read => "View only",
                                    };
                                    paint_role(
                                        ui,
                                        &ds.cs,
                                        TextRole::Caption,
                                        Ink::Tertiary,
                                        None,
                                        role,
                                        64.0,
                                        1,
                                    );
                                },
                            );
                        });
                    }
                    let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().hline(
                        hr.left()..=hr.right(),
                        hr.center().y,
                        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                    );
                }

                // Location, Updated & Color provenance metadata
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 5.0);
                    meta_line(ui, ds, "Location", &meta.location, 3);
                    if !meta.modified.is_empty() {
                        meta_line(ui, ds, "Updated", &meta.modified, 1);
                    }
                    let color_prov = if let Some(c) = meta.explicit_color {
                        ds::file_color_name(c).to_string()
                    } else if let (Some(resolved), Some(src)) =
                        (meta.resolved_color, meta.color_source_name.as_deref())
                    {
                        format!("{} · from {src}", ds::file_color_name(resolved.color))
                    } else {
                        "Default".to_string()
                    };
                    meta_line(ui, ds, "Color", &color_prov, 1);
                    paint_popover_color_swatches(ui, ds, id, meta, queue);
                });

                // Manage sharing CTA
                let btn_resp = Button::secondary(&ds.cs, "Manage sharing…")
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Chrome)
                    .min_width(pop_w - 24.0)
                    .id(ui.make_persistent_id("obj_popover_manage_share"))
                    .show(ui);
                if activated(&btn_resp) {
                    close_info_popover(ctx);
                    queue.push(A::OpenShare(id));
                }
            });
            let pop_rect = inner.response.rect;
            let corners = CornerRadius::same(pop_radius.round() as u8);
            let card_fill = el.surface.card_fill(&ds.cs);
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

    // Outside click dismisses (after opening frame).
    if pass > opened_pass && ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area_resp.response.rect.contains(pos) && !trigger.contains(pos) {
                close_info_popover(ctx);
            }
        }
    }
}

fn paint_popover_color_swatches(
    ui: &mut Ui, ds: &DesktopDs, id: Uuid, meta: &ObjectMeta, queue: &mut Vec<Action>,
) {
    let cell = 22.0;
    let gap = 3.0;
    let reset_gap = 8.0;
    let row_h = 26.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
    let mut x = rect.left();
    let cy = rect.center().y;
    let cell_r = ds.el().corner.control_radius(cell).min(5.0);

    for c in ds::ALL_FILE_COLORS {
        let r = Rect::from_center_size(pos2(x + cell * 0.5, cy), vec2(cell, cell));
        let resp = ui.interact(r, ui.scope_id().with(("info_color_sw", id, c)), Sense::click());
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(r, cell_r, ds.cs.neutral.ui_bg_hover());
        } else if meta.explicit_color == Some(c) {
            ui.painter().rect_filled(r, cell_r, ds.cs.neutral.ui_bg());
        }
        let col = ds.cs.accent_scale(ds::accent_from_file_color(c)).solid();
        let dot_r = if hovered { 6.25 } else { 5.5 };
        ui.painter().circle_filled(r.center(), dot_r, col);
        if meta.explicit_color == Some(c) {
            ui.painter()
                .circle_stroke(r.center(), 8.25, Stroke::new(1.5, col));
        }
        ds::show_tooltip(ui.ctx(), ds, &resp, ds::file_color_name(c), None);
        if resp.clicked() {
            queue.push(A::SetFileColor(vec![id], Some(c)));
        }
        x += cell + gap;
    }

    x -= gap;
    let div_x = x + reset_gap * 0.5;
    ui.painter().vline(
        div_x,
        (cy - 6.0)..=(cy + 6.0),
        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
    );
    x += reset_gap;

    let can_clear = meta.explicit_color.is_some();
    let r = Rect::from_center_size(pos2(x + cell * 0.5, cy), vec2(cell, cell));
    let resp = ui.interact(
        r,
        ui.scope_id().with(("info_color_clear", id)),
        if can_clear { Sense::click() } else { Sense::hover() },
    );
    let hovered = resp.hovered();
    if can_clear && hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(r, cell_r, ds.cs.neutral.ui_bg_hover());
    }
    let ink = if !can_clear {
        ds.cs.muted_text.gamma_multiply(0.45)
    } else if hovered {
        ds.cs.neutral.text_high()
    } else {
        ds.cs.neutral.text_low()
    };
    let cp = r.center();
    let rad = 5.5;
    ui.painter().circle_stroke(cp, rad, Stroke::new(1.3, ink));
    let d = rad * 0.707;
    ui.painter().line_segment(
        [pos2(cp.x - d, cp.y + d), pos2(cp.x + d, cp.y - d)],
        Stroke::new(1.3, ink),
    );
    let clear_tip = match (can_clear, meta.color_source_name.as_deref()) {
        (true, Some(src)) => format!("Inherit from {src}"),
        (true, None) => "Reset to default".to_string(),
        (false, Some(src)) => format!("Inheriting from {src}"),
        (false, None) => "Default".to_string(),
    };
    ds::show_tooltip(ui.ctx(), ds, &resp, &clear_tip, None);
    if can_clear && resp.clicked() {
        queue.push(A::SetFileColor(vec![id], None));
    }
}

fn meta_line(ui: &mut Ui, ds: &DesktopDs, key: &str, value: &str, max_lines: usize) {
    let key_w = 58.0;
    let val_w = (ui.available_width() - key_w - 8.0).max(120.0);
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        let (kr, _) = ui.allocate_exact_size(vec2(key_w, 16.0), Sense::hover());
        let (sh, m) = prepare_custom(
            ui.ctx(),
            key,
            11.0,
            16.0,
            Weight::Regular,
            ds.cs.muted_text,
            key_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), sh, m, kr.left(), kr.center().y + m.ascender_h * 0.5);
        paint_role(ui, &ds.cs, TextRole::Caption, Ink::Secondary, None, value, val_w, max_lines);
    });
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
            pinned: false,
            location: "Home".into(),
            modified: String::new(),
            people: Vec::new(),
            live_peers: Vec::new(),
            crumbs: vec![
                CrumbSeg {
                    id: Some(root_id),
                    label: "Home".into(),
                    is_root: true,
                    is_leaf: false,
                    origin_color: None,
                },
                CrumbSeg {
                    id: None,
                    label: "Recents".into(),
                    is_root: false,
                    is_leaf: true,
                    origin_color: None,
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
            pinned: false,
            location: "Home".into(),
            modified: String::new(),
            people: Vec::new(),
            live_peers: Vec::new(),
            crumbs: vec![
                CrumbSeg {
                    id: Some(root_id),
                    label: "Home".into(),
                    is_root: true,
                    is_leaf: false,
                    origin_color: None,
                },
                CrumbSeg {
                    id: None,
                    label: if by_me { "Shared by me" } else { "Shared with me" }.into(),
                    is_root: false,
                    is_leaf: true,
                    origin_color: None,
                },
            ],
            explicit_color: None,
            resolved_color: None,
            color_source_name: None,
        }),
        ObjectBarTarget::File(id) => {
            let f = files.get_by_id(id)?;
            let is_root = f.is_root();
            let is_folder = f.is_folder();
            let in_files = is_root || files.ancestors(id).last() == Some(&root_id);
            let is_markdown = !is_folder && DocType::from_name(&f.name) == DocType::Markdown;
            let pinned = is_pinned_item(app, id);
            let local = &app.settings.local_file_colors;
            let explicit_color = ds::own_file_color(f, local);
            let resolved_color = ds::resolve_file_color(&*files, local, id);
            let color_source_name = ds::inherited_color_source_name(&*files, local, id);
            let origin_for = |seg_id: Uuid| {
                resolved_color
                    .filter(|r| r.source_id == seg_id)
                    .map(|r| r.color)
            };

            let me = &ready.workspace.account.username;
            let mut people: Vec<SharePerson> = Vec::new();
            for s in &f.shares {
                let other = if s.shared_with == *me { &s.shared_by } else { &s.shared_with };
                if other != me && !people.iter().any(|p| p.username == *other) {
                    people.push(SharePerson { username: other.clone(), mode: s.mode });
                }
            }

            // Build ancestor chain from root → leaf.
            let mut ancestors: Vec<Uuid> = files.ancestors(id).into_iter().rev().collect();
            let mut crumbs = Vec::new();
            if is_root {
                crumbs.push(CrumbSeg {
                    id: Some(root_id),
                    label: "Home".into(),
                    is_root: true,
                    is_leaf: true,
                    origin_color: None,
                });
            } else {
                if !in_files {
                    crumbs.push(CrumbSeg {
                        id: Some(root_id),
                        label: "Home".into(),
                        is_root: true,
                        is_leaf: false,
                        origin_color: None,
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
                            origin_color: if anc.is_root() { None } else { origin_for(anc.id) },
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
                    origin_color: origin_for(f.id),
                });
            }

            let location = if is_root {
                "Vault Root".into()
            } else {
                let parts: Vec<String> = crumbs
                    .iter()
                    .take(crumbs.len().saturating_sub(1))
                    .map(|c| c.label.clone())
                    .collect();
                if parts.is_empty() { "Home".into() } else { parts.join(" / ") }
            };

            let live_peers: Vec<lb::model::api::PeerPresence> = app
                .presence
                .peers_on_file(&*files, id)
                .into_iter()
                .cloned()
                .collect();

            Some(ObjectMeta {
                id: Some(f.id),
                name: f.name.clone(),
                is_folder,
                is_root,
                in_files,
                is_markdown,
                pinned,
                location,
                modified: relative_modified(f.last_modified as i64),
                people,
                live_peers,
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
    let Some(id) = meta.id else {
        return Vec::new();
    };
    if meta.is_root {
        return vec![
            Command::new(
                CommandId::FolderNewNote,
                "New Note",
                Some(phosphor::NOTE_PENCIL),
                true,
                "create note document",
                A::OpenCreate { folder: Some(id), alongside: None, is_folder: false },
            ),
            Command::new(
                CommandId::FolderNewFolder,
                "New Folder",
                Some(phosphor::FOLDER_PLUS),
                false,
                "create folder directory",
                A::OpenCreate { folder: Some(id), alongside: None, is_folder: true },
            ),
            Command::new(
                CommandId::FolderImport,
                "Import…",
                Some(phosphor::DOWNLOAD_SIMPLE),
                false,
                "import upload file",
                A::Import,
            ),
        ];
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
    );

    let mut added_view_sep = false;
    if meta.is_markdown {
        let mut cmd = Command::new(
            CommandId::ViewToggleFormattingBar,
            if app.settings.show_formatting_bar {
                "Hide Formatting Bar"
            } else {
                "Show Formatting Bar"
            },
            Some(phosphor::TEXT_T),
            false,
            "formatting toolbar markdown aa",
            A::ToggleFormattingBar,
        );
        if !added_view_sep {
            cmd = cmd.with_separator();
            added_view_sep = true;
        }
        cmds.push(cmd);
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
        (FileColor::Mono, "color accent mono monochrome ink neutral grey gray"),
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
