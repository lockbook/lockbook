//! SidePanel resize grab vs overlay scrollbar policy.
//!
//! egui store width from content; resize chrome and the floating bar fight over
//! the right edge. These helpers codify grab size, latch, and content-side half.

use crate::components::compounds::scroll::SIDEBAR_RESIZING_LATCH;
use crate::components::ds::DesktopDs;

/// Must match the [`egui::Panel::left`] id salt in the shell.
pub const PANEL_ID: &str = "shell_sidebar";
/// Keep in sync with the Panel's `.default_size` in the shell.
pub const WIDTH_DEFAULT: f32 = 252.0;
/// Compact floor for the refreshed sidebar (no longer stretched by 5 titlebar icons).
pub fn width_min() -> f32 {
    204.0
}

/// `max(min, half the window)`. Never below min, even on a narrow window.
pub fn width_max(ctx: &egui::Context) -> f32 {
    width_min().max(ctx.content_rect().width() * 0.5)
}
/// Into each side of the edge (default egui is 5). Smaller = less fight with the bar.
pub const RESIZE_GRAB: f32 = 3.0;

/// Open/close t (0 closed, 1 open). Stable id — not [`egui::Id::with`] (call-site unique).
pub fn animation_id() -> egui::Id {
    egui::Id::unique((PANEL_ID, "animation"))
}

/// 0 = closed, 1 = open. First call at a target snaps (no launch animation).
pub fn open_t(ctx: &egui::Context, open: bool) -> f32 {
    ctx.animate_bool_responsive(animation_id(), open)
}

fn resting_width_id() -> egui::Id {
    egui::Id::unique((PANEL_ID, "resting_width"))
}

/// The shell shows the panel in the root `Ui`, which salts its id.
pub fn panel_id(ctx: &egui::Context) -> egui::Id {
    ctx.viewport_id().root_ui_id().with(PANEL_ID)
}

/// User's sidebar width. Independent of the slide so `exact_width` during
/// the wipe does not persist a shrinking panel.
pub fn resting_width(ctx: &egui::Context) -> f32 {
    ctx.data_mut(|d| d.get_persisted::<f32>(resting_width_id()))
        .unwrap_or(WIDTH_DEFAULT)
        .clamp(width_min(), width_max(ctx))
}

pub fn remember_resting_width(ctx: &egui::Context, w: f32) {
    let w = w.clamp(width_min(), width_max(ctx));
    ctx.data_mut(|d| d.insert_persisted(resting_width_id(), w));
}

/// After a close/open slide, [`PANEL_ID`] may still be 1px wide. Restore the
/// last resting width. No-op when already in range (live resize).
pub fn restore_panel_width_if_collapsed(ctx: &egui::Context) {
    let id = panel_id(ctx);
    let Some(mut state) = egui::containers::panel::PanelState::load(ctx, id) else {
        return;
    };
    if state.outer_rect.width() >= width_min() - 0.5 {
        return;
    }
    let w = resting_width(ctx);
    state.outer_rect.set_right(state.outer_rect.left() + w);
    ctx.data_mut(|d| d.insert_persisted(id, state));
}

fn resize_drag_ids(ctx: &egui::Context) -> (egui::Id, egui::Id) {
    (
        panel_id(ctx).with("__resize"),
        // Must not equal Area id (widget + Area same id → bad drag/hover).
        egui::Id::unique("shell_sidebar_resize_content").with("drag"),
    )
}

fn resize_area_id() -> egui::Id {
    egui::Id::unique("shell_sidebar_resize_content")
}

/// Sticky "separator is resizing" until primary is released.
pub fn sync_resizing_latch(ctx: &egui::Context) {
    let latch = egui::Id::unique(SIDEBAR_RESIZING_LATCH);
    if !ctx.input(|i| i.pointer.primary_down()) {
        ctx.data_mut(|d| d.insert_temp(latch, false));
        return;
    }
    let (panel_resize, content_resize) = resize_drag_ids(ctx);
    if ctx.is_being_dragged(panel_resize) || ctx.is_being_dragged(content_resize) {
        ctx.data_mut(|d| d.insert_temp(latch, true));
    }
}

fn resize_cursor(width: f32, max: f32) -> egui::CursorIcon {
    if width <= width_min() + 0.5 {
        egui::CursorIcon::ResizeEast
    } else if width >= max - 0.5 {
        egui::CursorIcon::ResizeWest
    } else {
        egui::CursorIcon::ResizeHorizontal
    }
}

/// Resize handle straddling the split. The Panel's built-in grab is off.
pub fn resize_over_workspace(ctx: &egui::Context, ds: &DesktopDs, _header_h: f32) {
    let panel_id = panel_id(ctx);
    let Some(state) = egui::containers::panel::PanelState::load(ctx, panel_id) else {
        return;
    };

    let edge_x = state.outer_rect.right();
    let grab_w = RESIZE_GRAB.max(1.0);
    let rect = egui::Rect::from_min_max(
        egui::pos2(edge_x - grab_w, state.outer_rect.top()),
        egui::pos2(edge_x + grab_w, state.outer_rect.bottom()),
    );
    let max_w = width_max(ctx);
    let cursor = resize_cursor(state.outer_rect.width(), max_w);
    let drag_id = resize_drag_ids(ctx).1;
    let diag = std::env::var_os("LOCKBOOK_RESIZE_DIAG").is_some();

    egui::Area::new(resize_area_id())
        .order(egui::Order::Middle)
        .fixed_pos(rect.min)
        .default_size(rect.size())
        .fade_in(false)
        .sense(egui::Sense::click_and_drag())
        .show(ctx, |ui| {
            ui.set_min_size(rect.size());
            ui.set_max_size(rect.size());
            let resp = ui
                .interact(ui.max_rect(), drag_id, egui::Sense::click_and_drag())
                .on_hover_cursor(cursor);
            let active = resp.hovered() || resp.dragged();
            if active {
                ui.ctx().set_cursor_icon(cursor);
            }

            // HairlineGlow seam: quiet 1px border_subtle at rest, soft accent glow on hover/drag.
            let glow_t = ui
                .ctx()
                .animate_bool_with_time(drag_id.with("glow"), active, 0.12);
            let painter = ui.painter();
            let seam_x = edge_x - 0.5;
            let rest_rule = ds.cs.neutral.border_subtle();
            let accent = ds.cs.accent().solid();
            if glow_t > 0.01 {
                let halo = accent.gamma_multiply(0.22 * glow_t);
                painter.vline(
                    seam_x,
                    state.outer_rect.top()..=state.outer_rect.bottom(),
                    egui::Stroke::new(3.0, halo),
                );
                let line = rest_rule.lerp_to_gamma(accent, 0.85 * glow_t);
                painter.vline(
                    seam_x,
                    state.outer_rect.top()..=state.outer_rect.bottom(),
                    egui::Stroke::new(1.5, line),
                );
            } else {
                painter.vline(
                    seam_x,
                    state.outer_rect.top()..=state.outer_rect.bottom(),
                    egui::Stroke::new(1.0, rest_rule),
                );
            }

            if resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let new_w = (p.x - state.outer_rect.left()).clamp(width_min(), max_w);
                    if diag {
                        eprintln!(
                            "[resize] drag edge={edge_x:.1} ptr.x={:.1} w {:.1}→{new_w:.1}",
                            p.x,
                            state.outer_rect.width(),
                        );
                    }
                    let mut new_rect = state.outer_rect;
                    new_rect.set_right(state.outer_rect.left() + new_w);
                    ui.ctx().data_mut(|d| {
                        d.insert_persisted(
                            panel_id,
                            egui::containers::panel::PanelState { outer_rect: new_rect },
                        );
                    });
                    ui.ctx().request_repaint();
                }
            } else if diag && active {
                eprintln!(
                    "[resize] hover={} dragged={} w={:.1}",
                    resp.hovered(),
                    resp.dragged(),
                    state.outer_rect.width(),
                );
            }
        });
    sync_resizing_latch(ctx);
}

/// Quiet 1px hairline seam during slide transitions.
pub fn paint_split_line(ctx: &egui::Context, ds: &DesktopDs, _header_h: f32) {
    let Some(state) = egui::containers::panel::PanelState::load(ctx, panel_id(ctx)) else {
        return;
    };
    let seam_x = state.outer_rect.right() - 0.5;
    let rule = ds.cs.neutral.border_subtle();
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::unique("shell_sidebar_split_line"),
    ))
    .vline(
        seam_x,
        state.outer_rect.top()..=state.outer_rect.bottom(),
        egui::Stroke::new(1.0, rule),
    );
}
