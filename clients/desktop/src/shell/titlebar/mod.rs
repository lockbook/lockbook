//! Frameless window top chrome: view toggles, tabs inset, window controls.
//!
//! | Platform | Window chrome |
//! |----------|---------------|
//! | macOS | Native traffic lights (host: fullsize content + transparent titlebar) |
//! | Windows | Full-height caption cells (min · max/restore · close) |
//! | Linux | Compact header icons, circular hover (min · max/restore · close) |
//!
//! View toggles (Files / Recents / Shared) stay top-left and stay visible with
//! the sidebar closed, once a session is ready. Back / forward sit as a second
//! group after them. Tab strip insets clear this cluster (and macOS lights) —
//! see [`tab_left_inset`] / [`tab_right_inset`].

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod linux;
mod metrics;
#[cfg(target_os = "windows")]
mod windows;

pub use metrics::{
    HEADER_CENTER, HEADER_H, TOGGLE_X, controls_right, tab_drag_gap, tab_left_inset,
    tab_right_inset, toolbar_cluster_w,
};

use metrics::sidecar_toggle_inset;

#[cfg(not(target_os = "macos"))]
use egui::Sense;
use egui::{Area, Id, Order, Rect, pos2, vec2};

use crate::components::{
    Theme, claim, icon_button_glyph, icon_plate, phosphor, phosphor_font_id, place_at, tip_text,
};
use egui::{Align, Layout};

use super::ShellApp;
use super::action::Action as A;
use super::action::{Action, SidebarPane};

use metrics::{group_gap, icon_hit_size, icon_size, left_chrome_w, titlebar_glyph, toolbar_gap};

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use linux::window_controls;
#[cfg(target_os = "windows")]
use windows::window_controls;

/// Temp-data id: rects where a primary drag must **not** move the OS window
/// (tabs, toolbar, window controls). Written during panel paint; read by
/// [`drag_strip`] after panels (shell root order).
fn window_drag_blockers_id() -> Id {
    Id::unique("shell_window_drag_blockers")
}

/// Exclude `rect` from the window-move drag band for this frame.
///
/// **Rule:** any new interactive header widget (tabs, pane icons, caption
/// buttons, …) must call this before [`show`]. Empty chrome is the drag
/// region — do not block the leftover after the last tab.
pub fn block_window_drag(ctx: &egui::Context, rect: Rect) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    ctx.data_mut(|d| {
        let list: &mut Vec<Rect> = d.get_temp_mut_or_default(window_drag_blockers_id());
        list.push(rect);
    });
}

fn take_window_drag_blockers(ctx: &egui::Context) -> Vec<Rect> {
    ctx.data_mut(|d| d.remove_temp::<Vec<Rect>>(window_drag_blockers_id()))
        .unwrap_or_default()
}

fn pointer_in_blockers(pos: egui::Pos2, blockers: &[Rect]) -> bool {
    blockers.iter().any(|r| r.contains(pos))
}

fn window_menu_request_id() -> Id {
    Id::unique("shell_window_menu_at")
}

fn request_window_menu(ctx: &egui::Context, pos: egui::Pos2) {
    ctx.data_mut(|d| d.insert_temp(window_menu_request_id(), pos));
}

/// Position of a titleband right-click, if any this frame. Host shows the
/// system window menu via `winit::Window::show_window_menu` (no-op on macOS
/// and X11).
pub fn take_window_menu_request(ctx: &egui::Context) -> Option<egui::Pos2> {
    ctx.data_mut(|d| d.remove_temp(window_menu_request_id()))
}

#[cfg(target_os = "macos")]
fn titlebar_double_click_request_id() -> Id {
    Id::unique("shell_titlebar_double_click")
}

#[cfg(target_os = "macos")]
fn request_titlebar_double_click(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(titlebar_double_click_request_id(), true));
}

/// Host: run the Mac system titlebar double-click action this frame.
#[cfg(target_os = "macos")]
pub fn take_titlebar_double_click(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(titlebar_double_click_request_id()))
        .unwrap_or(false)
}

fn titleband_last_click_id() -> Id {
    Id::unique("shell_titleband_last_click")
}

fn titleband_double_click_interval() -> f64 {
    #[cfg(target_os = "macos")]
    {
        crate::shell::macos_window::double_click_interval_secs()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0.5
    }
}

/// Paint drag strip, resize edges, floating toolbar, and window controls.
/// Call once per frame from the shell root (after panels so tab blockers exist).
pub fn show(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    // Chrome first so its rects are in the blocker list before drag_strip.
    // Pane / history icons are workspace chrome — hide them on onboard.
    if app.product_open() {
        floating_toolbar(app, ctx, t, queue);
        sidecar_toggle(app, ctx, t, queue);
        source_toggle(app, ctx, t, queue);
    }

    #[cfg(not(target_os = "macos"))]
    {
        window_resize_edges(ctx);
        window_controls(ctx, t);
    }

    // macOS: fullsize + transparent titlebar still needs app-driven `StartDrag`
    // (content view owns mouseDown). Win/Linux: frameless — same path.
    // Runs last: tabs (central panel) + toolbar blockers already registered.
    drag_strip(ctx);
}

/// Full-width band of height [`HEADER_H`] (40 = `HEADER_CENTER * 2`).
///
/// Does **not** allocate a hit-target over the whole band (that would steal
/// tab clicks / tab reorder DnD). Instead: if the press originated in the
/// header, outside registered blockers, and the pointer is decidedly
/// dragging — and nothing else owns a drag / DnD payload — send
/// `ViewportCommand::StartDrag`.
///
/// On macOS, automatic titlebar-band move is disabled (`macos_window`); only
/// this explicit path moves the window.
fn drag_strip(ctx: &egui::Context) {
    use egui::{DragAndDrop, PointerButton, ViewportCommand};

    let screen = ctx.content_rect();
    let header = Rect::from_min_size(screen.min, vec2(screen.width(), HEADER_H));
    let blockers = take_window_drag_blockers(ctx);
    let free = |pos: egui::Pos2| header.contains(pos) && !pointer_in_blockers(pos, &blockers);

    // Always clear the one-shot arm when the primary button is up.
    let armed_id = Id::unique("shell_window_drag_armed");
    if !ctx.input(|i| i.pointer.primary_down()) {
        ctx.data_mut(|d| d.insert_temp(armed_id, false));
    }

    // Tab reorder / tree DnD / any payload: never steal the gesture.
    if DragAndDrop::has_any_payload(ctx) {
        return;
    }
    // A widget already owns this drag (e.g. tab `click_and_drag` mid-gesture).
    if ctx.dragged_id().is_some() {
        return;
    }

    // Right-click empty chrome → system window menu (host; no-op where unsupported).
    if ctx.input(|i| i.pointer.button_clicked(PointerButton::Secondary)) {
        if let Some(pos) = ctx.pointer_interact_pos() {
            if free(pos) {
                request_window_menu(ctx, pos);
            }
        }
    }

    // Clicks are reported on *release*, and egui clears `press_origin` that same
    // frame — so this must run before the press_origin early-return. Two clicks
    // in the OS double-click interval (not egui's 0.3s) count.
    if ctx.input(|i| i.pointer.button_clicked(PointerButton::Primary)) {
        let last_id = titleband_last_click_id();
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos())) {
            if !free(pos) {
                ctx.data_mut(|d| d.remove_temp::<(f64, egui::Pos2)>(last_id));
            } else {
                let time = ctx.input(|i| i.time);
                let last = ctx.data(|d| d.get_temp::<(f64, egui::Pos2)>(last_id));
                let is_double = last.is_some_and(|(t, p)| {
                    (time - t) < titleband_double_click_interval() && p.distance(pos) <= 6.0
                });
                if is_double {
                    ctx.data_mut(|d| d.remove_temp::<(f64, egui::Pos2)>(last_id));
                    #[cfg(target_os = "macos")]
                    request_titlebar_double_click(ctx);
                    #[cfg(not(target_os = "macos"))]
                    {
                        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                    }
                    return;
                }
                ctx.data_mut(|d| d.insert_temp(last_id, (time, pos)));
            }
        } else {
            ctx.data_mut(|d| d.remove_temp::<(f64, egui::Pos2)>(last_id));
        }
    }

    let Some(origin) = ctx.input(|i| i.pointer.press_origin()) else {
        return;
    };
    if !free(origin) {
        return;
    }

    let decided = ctx.input(|i| i.pointer.primary_down() && i.pointer.is_decidedly_dragging());
    if !decided {
        return;
    }

    let already = ctx.data(|d| d.get_temp::<bool>(armed_id).unwrap_or(false));
    if already {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(armed_id, true));
    ctx.data_mut(|d| d.remove_temp::<(f64, egui::Pos2)>(titleband_last_click_id()));
    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
}

fn floating_toolbar(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    let y = HEADER_CENTER - icon_size() / 2.0;
    // Pane cluster always sits on titleband chrome (tab strip / sidebar head).
    let ground = t.neutral_bg_secondary();
    let cluster_w = left_chrome_w();
    let cluster_h = icon_size();
    // Same-frame blocker: drag_strip runs after this in `show`.
    block_window_drag(ctx, Rect::from_min_size(pos2(TOGGLE_X, y), vec2(cluster_w, cluster_h)));

    let (can_back, can_fwd) = app
        .session
        .ready()
        .map(|r| (r.workspace.can_back(), r.workspace.can_forward()))
        .unwrap_or((false, false));
    let unseen_shares = app
        .session
        .ready()
        .is_some_and(|r| r.workspace.has_unseen_shares());

    Area::new(Id::unique("shell_sidebar_toolbar"))
        .enabled(app.modal.is_none())
        .order(Order::Foreground)
        .fixed_pos(pos2(TOGGLE_X, y))
        .show(ctx, |ui| {
            // Absolute place: icon slots at fixed x (no horizontal placer).
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let origin = ui.cursor().min;
            let mut x = origin.x;
            for (i, pane) in SidebarPane::ALL.iter().enumerate() {
                if i > 0 {
                    x += toolbar_gap();
                }
                let slot = Rect::from_min_size(pos2(x, origin.y), vec2(icon_size(), cluster_h));
                let active = app.sidebar_open && app.pane == *pane;
                let (resp, _) = place_at(ui, slot, Layout::top_down(Align::Min), |ui| {
                    titlebar_icon(ui, t, pane.icon(), active, true, ground, pane.title())
                });
                // An open pane marks its shares seen after the titlebar draws.
                if *pane == SidebarPane::Shared && unseen_shares && !active {
                    paint_badge(ui, t, resp.rect, pane.icon(), icon_plate(ui, t, &resp, ground));
                }
                if resp.clicked() {
                    queue.push(A::SelectPane(*pane));
                }
                x += icon_size();
            }
            x += group_gap();
            let nav = [
                (phosphor::ARROW_LEFT, can_back, A::NavBack, "Back"),
                (phosphor::ARROW_RIGHT, can_fwd, A::NavForward, "Forward"),
            ];
            for (i, (icon, enabled, action, tip)) in nav.into_iter().enumerate() {
                if i > 0 {
                    x += toolbar_gap();
                }
                let slot = Rect::from_min_size(pos2(x, origin.y), vec2(icon_size(), cluster_h));
                let (resp, _) = place_at(ui, slot, Layout::top_down(Align::Min), |ui| {
                    titlebar_icon(ui, t, icon, false, enabled, ground, tip)
                });
                if enabled && resp.clicked() {
                    queue.push(action);
                }
                x += icon_size();
            }
            claim(ui, Rect::from_min_size(origin, vec2(cluster_w, cluster_h)));
        });
}

/// The sidecar toggle at the titleband's right, before the window controls:
/// the current note's outline, docked beside its text. Muted where there's
/// no note to outline.
fn sidecar_toggle(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    let size = icon_size();
    let y = HEADER_CENTER - size / 2.0;
    let right = ctx.content_rect().right() - sidecar_toggle_inset();
    let rect = Rect::from_min_size(pos2(right - size, y), vec2(size, size));
    block_window_drag(ctx, rect);
    let (enabled, active) = app
        .session
        .ready()
        .and_then(|r| r.workspace.current_tab_markdown())
        .map(|md| (md.outline_offered, md.outline_open()))
        .unwrap_or_default();
    let ground = t.neutral_bg_secondary();
    Area::new(Id::unique("shell_sidecar_toggle"))
        .enabled(app.modal.is_none())
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            let resp = titlebar_icon(ui, t, phosphor::INFO, active, enabled, ground, "Outline");
            if enabled && resp.clicked() {
                queue.push(A::ToggleSidecar);
            }
        });
}

/// The source toggle, left of the sidecar toggle: files with a rendered form
/// shown as their text. Muted where the file has no rendered form.
fn source_toggle(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    let size = icon_size();
    let y = HEADER_CENTER - size / 2.0;
    let right = ctx.content_rect().right() - sidecar_toggle_inset() - size;
    let rect = Rect::from_min_size(pos2(right - size, y), vec2(size, size));
    block_window_drag(ctx, rect);
    let (enabled, active) = app
        .session
        .ready()
        .map(|r| (r.workspace.source_offered(), r.workspace.source_on()))
        .unwrap_or_default();
    let ground = t.neutral_bg_secondary();
    Area::new(Id::unique("shell_source_toggle"))
        .enabled(app.modal.is_none())
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            let resp = titlebar_icon(ui, t, phosphor::CODE, active, enabled, ground, "Source");
            if enabled && resp.clicked() {
                queue.push(A::ToggleSource);
            }
        });
}

/// Titleband icon: pane toggles (accent when selected) and back/forward
/// (foreground when enabled; muted, no hover, when disabled).
fn titlebar_icon(
    ui: &mut egui::Ui, t: &Theme, icon: &'static str, active: bool, enabled: bool,
    ground: egui::Color32, tip: &str,
) -> egui::Response {
    let hit = icon_hit_size();
    if enabled {
        let resp = icon_button_glyph(ui, t, icon, active, ground, hit, titlebar_glyph());
        tip_text(ui.ctx(), &resp, tip);
        resp
    } else {
        let (rect, resp) = ui.allocate_exact_size(vec2(hit, hit), egui::Sense::hover());
        let color = t.neutral_fg_secondary();
        let g = ui
            .painter()
            .layout_no_wrap(icon.into(), phosphor_font_id(titlebar_glyph()), color);
        ui.painter()
            .galley(rect.center() - g.size() / 2.0, g, color);
        tip_text(ui.ctx(), &resp, tip);
        resp
    }
}

/// Accent dot on the top-right corner of `icon`'s glyph inside `hit`, ringed
/// in `plate` so it reads as cut out of the glyph.
fn paint_badge(ui: &egui::Ui, t: &Theme, hit: Rect, icon: &'static str, plate: egui::Color32) {
    const R: f32 = 3.0;
    const RING: f32 = 1.5;
    let painter = ui.painter();
    let g = painter.layout_no_wrap(
        icon.into(),
        phosphor_font_id(titlebar_glyph()),
        egui::Color32::PLACEHOLDER,
    );
    // Drawn ink, not the line box: placed the way icon_button_glyph places it.
    let ink = g
        .mesh_bounds
        .translate((hit.center() - g.size() / 2.0).to_vec2());
    let c = ink.right_top();
    painter.circle_filled(c, R + RING, plate);
    painter.circle_filled(c, R, t.accent_fill());
}

#[cfg(not(target_os = "macos"))]
fn window_resize_edges(ctx: &egui::Context) {
    use egui::{CursorIcon, PointerButton, ResizeDirection, ViewportCommand};
    // A resize on a maximized or fullscreen window never starts, and on Windows
    // winit then refuses every later resize and title-bar drag.
    let sized_by_os = ctx.input(|i| {
        i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
    });
    if sized_by_os {
        return;
    }
    let r = ctx.content_rect();
    let b = 6.0;
    let zones = [
        (
            "shell_rz_n",
            egui::Rect::from_min_max(pos2(r.left() + b, r.top()), pos2(r.right() - b, r.top() + b)),
            ResizeDirection::North,
            CursorIcon::ResizeNorth,
        ),
        (
            "shell_rz_s",
            egui::Rect::from_min_max(
                pos2(r.left() + b, r.bottom() - b),
                pos2(r.right() - b, r.bottom()),
            ),
            ResizeDirection::South,
            CursorIcon::ResizeSouth,
        ),
        (
            "shell_rz_w",
            egui::Rect::from_min_max(
                pos2(r.left(), r.top() + b),
                pos2(r.left() + b, r.bottom() - b),
            ),
            ResizeDirection::West,
            CursorIcon::ResizeWest,
        ),
        (
            "shell_rz_e",
            egui::Rect::from_min_max(
                pos2(r.right() - b, r.top() + b),
                pos2(r.right(), r.bottom() - b),
            ),
            ResizeDirection::East,
            CursorIcon::ResizeEast,
        ),
        (
            "shell_rz_nw",
            egui::Rect::from_min_max(r.min, pos2(r.left() + b, r.top() + b)),
            ResizeDirection::NorthWest,
            CursorIcon::ResizeNwSe,
        ),
        (
            "shell_rz_ne",
            egui::Rect::from_min_max(pos2(r.right() - b, r.top()), pos2(r.right(), r.top() + b)),
            ResizeDirection::NorthEast,
            CursorIcon::ResizeNeSw,
        ),
        (
            "shell_rz_sw",
            egui::Rect::from_min_max(
                pos2(r.left(), r.bottom() - b),
                pos2(r.left() + b, r.bottom()),
            ),
            ResizeDirection::SouthWest,
            CursorIcon::ResizeNeSw,
        ),
        (
            "shell_rz_se",
            egui::Rect::from_min_max(pos2(r.right() - b, r.bottom() - b), r.max),
            ResizeDirection::SouthEast,
            CursorIcon::ResizeNwSe,
        ),
    ];
    // One resize per press, sent once the press is decidedly a drag, so its
    // release (which the window manager keeps) never counts as a click.
    let armed_id = Id::unique("shell_window_resize_armed");
    if !ctx.input(|i| i.pointer.primary_down()) {
        ctx.data_mut(|d| d.insert_temp(armed_id, false));
    }
    let decided = ctx.input(|i| i.pointer.is_decidedly_dragging());
    for (id, rect, dir, cursor) in zones {
        Area::new(Id::unique(id))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                let resp = ui
                    .allocate_response(rect.size(), Sense::drag())
                    .on_hover_cursor(cursor);
                let armed = ui.data(|d| d.get_temp::<bool>(armed_id).unwrap_or(false));
                if resp.dragged_by(PointerButton::Primary) && decided && !armed {
                    ui.data_mut(|d| d.insert_temp(armed_id, true));
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::BeginResize(dir));
                }
            });
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::metrics::{caption_cluster_w, window_controls_inset};

    #[test]
    fn caption_inset_matches_cluster() {
        assert!((window_controls_inset() - caption_cluster_w()).abs() < 0.01);
    }
}
