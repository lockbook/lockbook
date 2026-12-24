//! Sidebar sync footer (`F1 · QuietAtRest`) & anchored Sync Popover built on
//! Lockbook's Design System (`kit::feedback`, `lb_ui::primitives::button`, `kit::overlays`,
//! `lb_ui::tokens`).
//!
//! Usage bar stays inside the popover while healthy and surfaces above the
//! footer automatically when capacity passes [`BAR_WARN_FRAC`] (70%).

use egui::{Align2, Area, Color32, Id, Key, Order, Rect, Sense, Stroke, Ui, pos2, vec2};
use lb::model::api::FREE_TIER_USAGE_SIZE;
use lb::subscribers::status::Status;
use lb_ui::primitives::button::{Props as BtnProps, Size as ButtonSize, Variant as BtnVariant};
use lb_ui::tokens::{Ink, Space, SurfaceGround, TextRole, Weight};

use crate::components::ds::{
    self, DesktopDs,
    kit::feedback::{
        Badge, StatusTone, paint_progress_bar, paint_spinner, paint_status_dot, progress_bar,
    },
};
use crate::components::foundation::text_paint::{
    paint_custom, paint_on_baseline, paint_role, prepare_custom,
};
use crate::components::foundation::ui_host::{activated, show_button, show_icon_button};
use crate::components::{phosphor, ui_width};

use crate::shell::ShellApp;
use crate::shell::action::Action;
use crate::shell::action::Action as A;

/// Local chrome: hold last quiet message while syncing; spin arrows after tap;
/// track anchored Sync Popover open state.
#[derive(Default)]
pub struct SyncFooterState {
    stable_message: String,
    spin_until_idle: bool,
    pub popover_open: bool,
    popover_opened_at: f64,
    popover_opened_pass: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncIndicator {
    Synced,
    Pending,
    Syncing,
    Offline,
    OutOfSpace,
    UpdateRequired,
    SyncError,
}

impl SyncIndicator {
    fn from_status(status: &Status) -> Self {
        if status.offline {
            Self::Offline
        } else if status.out_of_space {
            Self::OutOfSpace
        } else if status.update_required {
            Self::UpdateRequired
        } else if status.unexpected_sync_problem.is_some() {
            Self::SyncError
        } else if status.syncing {
            Self::Syncing
        } else if !status.dirty_locally.is_empty() {
            Self::Pending
        } else {
            Self::Synced
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::Synced => "Up to date",
            Self::Pending => "Unsynced changes",
            Self::Syncing => "Syncing…",
            Self::Offline => "Offline",
            Self::OutOfSpace => "No space",
            Self::UpdateRequired => "Update required",
            Self::SyncError => "Sync error",
        }
    }

    fn durability_note(self) -> &'static str {
        match self {
            Self::Synced => "All changes synced",
            Self::Pending => "Saved locally · pending sync",
            Self::Syncing => "Saved locally · syncing changes",
            Self::Offline => "Saved on this device · will sync online",
            Self::OutOfSpace => "Edits still save locally · over data cap",
            Self::UpdateRequired => "Local edits stay safe until you update",
            Self::SyncError => "Edits are saved on this device and safe",
        }
    }

    fn tone(self) -> StatusTone {
        match self {
            Self::Synced => StatusTone::Neutral,
            Self::Pending => StatusTone::Info,
            Self::Syncing => StatusTone::Success,
            Self::Offline => StatusTone::Warning,
            Self::OutOfSpace | Self::UpdateRequired | Self::SyncError => StatusTone::Danger,
        }
    }

    fn popover_dot_tone(self) -> StatusTone {
        match self {
            Self::Synced => StatusTone::Success,
            other => other.tone(),
        }
    }
}

const V_PAD: f32 = 6.0;
const PAD_X: f32 = 8.0;
const ROW_H: f32 = ButtonSize::Compact.height();
const BAR_H: f32 = 4.0;
const BAR_WARN_FRAC: f32 = 0.7;

struct Layout {
    track: Option<(f32, f32)>,
    row: f32,
    height: f32,
}

fn usage_frac(status: &Status) -> Option<f32> {
    let usage = &status.usage;
    let cap = usage.data_cap.as_ref()?.exact;
    (cap != 0).then(|| (usage.local.exact as f64 / cap as f64).min(1.0) as f32)
}

fn layout(app: &ShellApp) -> Option<Layout> {
    let ready = app.session.ready()?;
    let warn_frac = usage_frac(&ready.status)
        .filter(|&f| app.settings.sidebar_usage && (f >= BAR_WARN_FRAC || ready.status.out_of_space));
    let mut y = V_PAD + 1.0; // +1 for top hairline
    let track = warn_frac.map(|frac| {
        let top = y + 2.0;
        y = top + BAR_H + 6.0;
        (top, frac)
    });
    let row = y;
    y += ROW_H + V_PAD;
    Some(Layout { track, row, height: y })
}

/// QuietAtRest status tone for the collapsed `44pt` Mirror Icon Rail.
pub fn status_tone(app: &ShellApp) -> (StatusTone, bool) {
    app.session
        .ready()
        .map(|r| {
            let ind = SyncIndicator::from_status(&r.status);
            let ring = matches!(
                ind,
                SyncIndicator::OutOfSpace | SyncIndicator::UpdateRequired | SyncIndicator::SyncError
            );
            (ind.tone(), ring)
        })
        .unwrap_or((StatusTone::Neutral, false))
}

pub fn is_syncing(app: &ShellApp) -> bool {
    app.session
        .ready()
        .is_some_and(|r| r.status.syncing || app.sync_footer.spin_until_idle)
}

pub fn status_tooltip(app: &ShellApp) -> String {
    app.session
        .ready()
        .map(|r| {
            let ind = SyncIndicator::from_status(&r.status);
            match ind {
                SyncIndicator::Pending => format_unsynced_count(r.status.dirty_locally.len()),
                SyncIndicator::Synced => r
                    .status
                    .msg()
                    .filter(|m| !m.is_empty())
                    .map(|m| compact_sync_label(&m))
                    .unwrap_or_else(|| ind.short_label().to_string()),
                _ => ind.short_label().to_string(),
            }
        })
        .unwrap_or_else(|| "Up to date".to_string())
}

fn format_unsynced_count(n: usize) -> String {
    format!("{n} change{} unsynced", if n == 1 { "" } else { "s" })
}

/// Shorten `"Last synced: 20 minutes ago"` to `"Synced 20m ago"` so the
/// sidebar footer never truncates at the default `252pt` width (`L14`).
fn compact_sync_label(raw: &str) -> String {
    let mut rest = raw.trim();
    let mut stripped_prefix = false;
    while let Some(next) = rest
        .strip_prefix("Last synced:")
        .or_else(|| rest.strip_prefix("last synced:"))
    {
        stripped_prefix = true;
        rest = next.trim();
    }
    if !stripped_prefix {
        return rest.to_string();
    }
    if rest.is_empty() {
        return "Up to date".to_string();
    }
    if rest.eq_ignore_ascii_case("never") {
        return "Never synced".to_string();
    }
    let lower = rest.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "just now" | "now" | "a few seconds ago" | "moments ago" | "less than a minute ago" | "0 seconds ago"
    ) {
        return "Synced just now".to_string();
    }
    if let Some(stem) = lower.strip_suffix(" ago") {
        let mut parts = stem.split_whitespace();
        if let (Some(num_tok), Some(unit_tok), None) = (parts.next(), parts.next(), parts.next()) {
            let n_str = match num_tok {
                "a" | "an" => Some("1"),
                other if other.chars().all(|c| c.is_ascii_digit()) => Some(other),
                _ => None,
            };
            let unit = match unit_tok {
                "second" | "seconds" | "sec" | "secs" | "s" => Some("s"),
                "minute" | "minutes" | "min" | "mins" | "m" => Some("m"),
                "hour" | "hours" | "hr" | "hrs" | "h" => Some("h"),
                "day" | "days" | "d" => Some("d"),
                "week" | "weeks" | "wk" | "wks" | "w" => Some("w"),
                "month" | "months" | "mo" | "mos" => Some("mo"),
                "year" | "years" | "yr" | "yrs" | "y" => Some("y"),
                _ => None,
            };
            if let (Some(n), Some(u)) = (n_str, unit) {
                return format!("Synced {n}{u} ago");
            }
        }
    }
    format!("Synced {rest}")
}

pub fn is_popover_open(app: &ShellApp) -> bool {
    app.sync_footer.popover_open
}

pub fn open_popover(app: &mut ShellApp, ctx: &egui::Context) {
    app.sync_footer.popover_open = true;
    app.sync_footer.popover_opened_at = ctx.input(|i| i.time);
    app.sync_footer.popover_opened_pass = ctx.cumulative_pass_nr();
    ds::set_sync_popover_open(ctx, true);
    ctx.request_repaint();
}

pub fn toggle_popover(app: &mut ShellApp, ctx: &egui::Context) {
    if app.sync_footer.popover_open {
        app.sync_footer.popover_open = false;
        ds::set_sync_popover_open(ctx, false);
    } else {
        open_popover(app, ctx);
    }
}

/// Paint the Sync & Storage popover anchored just to the right of the collapsed
/// `44pt` Icon Rail when opened via its sync dot button.
pub fn show_popover_for_rail(
    app: &mut ShellApp, ctx: &egui::Context, ds: &DesktopDs, rail_rect: Rect, trigger_rect: Rect,
    queue: &mut Vec<Action>,
) {
    if !app.sync_footer.popover_open {
        return;
    }
    let Some(ready) = app.session.ready() else {
        return;
    };
    let status = ready.status.clone();
    let username = ready.workspace.account.username.clone();
    if !status.syncing {
        match status.msg() {
            Some(msg) if !msg.is_empty() => app.sync_footer.stable_message = msg,
            _ if status.dirty_locally.is_empty() => app.sync_footer.stable_message.clear(),
            _ => {}
        }
        app.sync_footer.spin_until_idle = false;
    }
    let raw = SyncIndicator::from_status(&status);
    let tier_free = status
        .usage
        .data_cap
        .as_ref()
        .map(|cap| cap.exact <= FREE_TIER_USAGE_SIZE)
        .unwrap_or(true);
    let offer_upgrade = raw == SyncIndicator::OutOfSpace && tier_free;
    let message = match raw {
        SyncIndicator::OutOfSpace => "No space".to_string(),
        SyncIndicator::Offline => "Offline".to_string(),
        SyncIndicator::UpdateRequired => "Update required".to_string(),
        SyncIndicator::SyncError => "Sync error".to_string(),
        SyncIndicator::Syncing => "Syncing…".to_string(),
        SyncIndicator::Pending => format_unsynced_count(status.dirty_locally.len()),
        SyncIndicator::Synced => {
            if !app.sync_footer.stable_message.is_empty() {
                compact_sync_label(&app.sync_footer.stable_message)
            } else {
                raw.short_label().to_string()
            }
        }
    };
    let spinning = status.syncing || app.sync_footer.spin_until_idle;
    if spinning {
        ctx.request_repaint();
    }
    let usage_info = usage_frac(&status).and_then(|frac| {
        let usage = &status.usage;
        Some((usage.local.readable.clone(), usage.data_cap.as_ref()?.readable.clone(), frac))
    });
    let anchor_rect = Rect::from_min_max(
        pos2(rail_rect.right(), rail_rect.bottom() - 2.0),
        pos2(rail_rect.right() + 256.0, rail_rect.bottom()),
    );
    show_sync_popover(
        app,
        ctx,
        ds,
        anchor_rect,
        trigger_rect,
        raw,
        &message,
        spinning,
        usage_info.as_ref(),
        &username,
        tier_free,
        offer_upgrade,
        queue,
    );
}

pub fn measure(app: &ShellApp) -> f32 {
    layout(app).map_or(0.0, |l| l.height)
}

pub fn show(app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, queue: &mut Vec<Action>) {
    let Some(layout) = layout(app) else {
        return;
    };
    let Some(ready) = app.session.ready() else {
        return;
    };

    let status = ready.status.clone();
    let username = ready.workspace.account.username.clone();
    let settings_on = matches!(app.modal, Some(crate::shell::Modal::Settings { .. }));

    if !status.syncing {
        match status.msg() {
            Some(msg) if !msg.is_empty() => app.sync_footer.stable_message = msg,
            _ if status.dirty_locally.is_empty() => app.sync_footer.stable_message.clear(),
            _ => {}
        }
        app.sync_footer.spin_until_idle = false;
    }

    let raw = SyncIndicator::from_status(&status);
    let tier_free = status
        .usage
        .data_cap
        .as_ref()
        .map(|cap| cap.exact <= FREE_TIER_USAGE_SIZE)
        .unwrap_or(true);
    let offer_upgrade = raw == SyncIndicator::OutOfSpace && tier_free;

    let message = match raw {
        SyncIndicator::OutOfSpace => "No space".to_string(),
        SyncIndicator::Offline => "Offline".to_string(),
        SyncIndicator::UpdateRequired => "Update required".to_string(),
        SyncIndicator::SyncError => "Sync error".to_string(),
        SyncIndicator::Syncing => "Syncing…".to_string(),
        SyncIndicator::Pending => format_unsynced_count(status.dirty_locally.len()),
        SyncIndicator::Synced => {
            if !app.sync_footer.stable_message.is_empty() {
                compact_sync_label(&app.sync_footer.stable_message)
            } else {
                raw.short_label().to_string()
            }
        }
    };

    let spinning = status.syncing || app.sync_footer.spin_until_idle;
    if spinning {
        ui.ctx().request_repaint();
    }

    let usage_info = usage_frac(&status).and_then(|frac| {
        let usage = &status.usage;
        Some((usage.local.readable.clone(), usage.data_cap.as_ref()?.readable.clone(), frac))
    });

    let full_w = ui_width(ui);
    let (footer_rect, _) = ui.allocate_exact_size(vec2(full_w, layout.height), Sense::hover());

    // Crisp 1px top hairline across the full sidebar width.
    ui.painter().hline(
        footer_rect.left()..=footer_rect.right(),
        footer_rect.top() + 0.5,
        Stroke::new(1.0, ds.cs.neutral.border_subtle),
    );

    // Inline capacity bar only surfaces above 70% or out-of-space.
    if let Some((top, frac)) = layout.track {
        let track = Rect::from_min_size(
            pos2(footer_rect.left() + PAD_X, footer_rect.top() + top),
            vec2((footer_rect.width() - 2.0 * PAD_X).max(0.0), BAR_H),
        );
        let tone_override = (raw == SyncIndicator::OutOfSpace).then_some(StatusTone::Danger);
        paint_progress_bar(ui, &ds.cs, ds.feedback, track, Some(frac), tone_override, true);
    }

    let row_rect = Rect::from_min_size(
        pos2(footer_rect.left() + PAD_X, footer_rect.top() + layout.row),
        vec2((footer_rect.width() - 2.0 * PAD_X).max(1.0), ROW_H),
    );
    let gear_rect =
        Rect::from_min_size(pos2(row_rect.right() - ROW_H, row_rect.top()), vec2(ROW_H, ROW_H));
    let status_rect = Rect::from_min_max(
        row_rect.min,
        pos2((gear_rect.left() - Space::S4.pts()).max(row_rect.left() + 24.0), row_rect.bottom()),
    );

    // Status button (click toggles Sync Popover).
    let status_id = ui.make_persistent_id("sync_footer_btn");
    let status_resp = ui.interact(status_rect, status_id, Sense::click());
    if status_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let hot = status_resp.hovered() || app.sync_footer.popover_open;
    let hov_t = ui
        .ctx()
        .animate_bool_with_time(status_id.with("hov"), hot, ds.el().motion_attack.duration_secs());

    let radius = ds.el().corner.control_radius(ROW_H);
    let bg_fill = match raw {
        SyncIndicator::Offline => StatusTone::Warning.tint_bg(&ds.cs),
        SyncIndicator::OutOfSpace | SyncIndicator::UpdateRequired | SyncIndicator::SyncError => {
            StatusTone::Danger.tint_bg(&ds.cs)
        }
        SyncIndicator::Synced | SyncIndicator::Pending | SyncIndicator::Syncing => {
            if hov_t > 0.01 {
                let hover_base = match ds.sidebar_ground() {
                    SurfaceGround::Canvas => ds.cs.neutral.subtle,
                    SurfaceGround::Chrome | SurfaceGround::Elevated => ds.cs.neutral.fill,
                    SurfaceGround::Tinted => ds.cs.accent().tint_fill,
                };
                hover_base.gamma_multiply(hov_t)
            } else {
                Color32::TRANSPARENT
            }
        }
    };
    if bg_fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(status_rect, radius, bg_fill);
    }

    let cy = status_rect.center().y;
    let mut x = status_rect.left() + Space::S8.pts();
    if spinning {
        let now = ui.ctx().input(|i| i.time);
        paint_spinner(
            ui.painter(),
            pos2(x + 5.0, cy),
            4.75,
            now,
            ds.cs.success().solid,
            ds.cs.neutral.border_subtle,
        );
        x += 17.0;
    } else {
        let dot_tone = raw.tone();
        let ring = matches!(
            raw,
            SyncIndicator::OutOfSpace | SyncIndicator::UpdateRequired | SyncIndicator::SyncError
        );
        let dot_center = pos2(x + 3.5, cy);
        if raw == SyncIndicator::Synced {
            ui.painter()
                .circle_filled(dot_center, 3.25, ds.cs.neutral.text_muted);
        } else {
            paint_status_dot(ui.painter(), dot_center, 3.25, &ds.cs, dot_tone, ring, None);
        }
        x += 14.0;
    }

    let msg_ink = match raw {
        SyncIndicator::Offline => StatusTone::Warning.ink(&ds.cs),
        SyncIndicator::OutOfSpace | SyncIndicator::UpdateRequired | SyncIndicator::SyncError => {
            StatusTone::Danger.ink(&ds.cs)
        }
        SyncIndicator::Synced | SyncIndicator::Pending | SyncIndicator::Syncing => {
            if hot { ds.cs.neutral.text_primary } else { ds.cs.neutral.text_secondary }
        }
    };
    let msg_max = (status_rect.right() - 6.0 - x).max(0.0);
    if msg_max > 8.0 {
        let sh = prepare_custom(
            ui.ctx(),
            &message,
            ButtonSize::Compact.font_size(),
            ButtonSize::Compact.line_height(),
            Weight::Regular,
            msg_max,
            1,
            false,
        );
        paint_on_baseline(ui.painter(), &sh, x, cy + sh.metrics.ascender_h * 0.5, msg_ink);
    }

    if !app.sync_footer.popover_open {
        ds::show_tooltip(ui.ctx(), ds, &status_resp, "Sync & storage", None);
    }
    if status_resp.clicked() {
        toggle_popover(app, ui.ctx());
    }

    // Settings gear button (`lb_ui::primitives::button` Ghost icon-only).
    let settings_kbd = ds::cmd_shortcut(",");
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(gear_rect)
            .layout(egui::Layout::centered_and_justified(egui::Direction::TopDown)),
        |ui| {
            let gear = show_icon_button(
                ui,
                ui.make_persistent_id("footer_settings_btn"),
                BtnVariant::Ghost,
                phosphor::GEAR,
                ButtonSize::Compact,
                settings_on,
                true,
                false,
                &ds.cs,
            );
            if !app.sync_footer.popover_open {
                ds::show_tooltip(ui.ctx(), ds, &gear, "Settings", Some(&settings_kbd));
            }
            if activated(&gear) {
                app.sync_footer.popover_open = false;
                ds::set_sync_popover_open(ui.ctx(), false);
                if settings_on {
                    queue.push(A::CloseModal);
                } else {
                    queue.push(A::OpenSettings);
                }
            }
        },
    );

    if app.sync_footer.popover_open {
        show_sync_popover(
            app,
            ui.ctx(),
            ds,
            footer_rect,
            footer_rect,
            raw,
            &message,
            spinning,
            usage_info.as_ref(),
            &username,
            tier_free,
            offer_upgrade,
            queue,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn show_sync_popover(
    app: &mut ShellApp, ctx: &egui::Context, ds: &DesktopDs, anchor_rect: Rect,
    trigger_rect: Rect, raw: SyncIndicator, message: &str, spinning: bool,
    usage_info: Option<&(String, String, f32)>, username: &str, tier_free: bool,
    offer_upgrade: bool, queue: &mut Vec<Action>,
) {
    let el = ds.el();
    let now = ctx.input(|i| i.time);
    let motion = ds.overlays.motion;
    let dur = motion.duration_secs(el);
    let u = if dur <= 0.001 {
        1.0
    } else {
        (((now - app.sync_footer.popover_opened_at) as f32) / dur).clamp(0.0, 1.0)
    };
    if u < 1.0 {
        ctx.request_repaint();
    }
    let (alpha, dy) = motion.enter_sample(u, 8.0);

    let pop_w = (anchor_rect.width() - 16.0).clamp(236.0, 320.0);
    let pop_x = (anchor_rect.left() + 8.0)
        .min((ctx.content_rect().right() - pop_w - 8.0).max(8.0));
    let pad = 14.0;
    let radius = el.corner.surface_radius();
    let pop_id = Id::unique("shell_sync_popover");

    let area_resp = Area::new(pop_id)
        .order(Order::Foreground)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(pop_x, anchor_rect.top() - 6.0 + dy))
        .fade_in(false)
        .show(ctx, |ui| {
            if alpha < 0.999 {
                ui.multiply_opacity(alpha);
            }
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let inner = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(pad as i8))
                .show(ui, |ui| {
                    let w_in = (pop_w - pad * 2.0).max(160.0);
                    ui.set_width(w_in);
                    ui.set_max_width(w_in);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    // Header: dot/spinner + title + durability reassurance.
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        let (mr, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                        if spinning {
                            paint_spinner(
                                ui.painter(),
                                mr.center(),
                                5.5,
                                now,
                                ds.cs.success().solid,
                                ds.cs.neutral.border_subtle,
                            );
                        } else {
                            let ring = matches!(
                                raw,
                                SyncIndicator::OutOfSpace
                                    | SyncIndicator::UpdateRequired
                                    | SyncIndicator::SyncError
                            );
                            paint_status_dot(
                                ui.painter(),
                                mr.center(),
                                3.75,
                                &ds.cs,
                                raw.popover_dot_tone(),
                                ring,
                                None,
                            );
                        }
                        ui.vertical(|ui| {
                            let tw = (w_in - 24.0).max(120.0);
                            ui.set_width(tw);
                            paint_role(
                                ui,
                                &ds.cs,
                                TextRole::Body,
                                Ink::Primary,
                                Some(Weight::Strong),
                                message,
                                tw,
                                1,
                            );
                            ui.add_space(2.0);
                            paint_custom(
                                ui,
                                raw.durability_note(),
                                13.0,
                                18.0,
                                Weight::Regular,
                                Ink::Secondary.resolve(&ds.cs),
                                tw,
                                2,
                                false,
                            );
                        });
                    });

                    ui.add_space(Space::S12.pts());
                    let (hr, _) = ui.allocate_exact_size(vec2(w_in, 1.0), Sense::hover());
                    ui.painter().hline(
                        hr.left()..=hr.right(),
                        hr.center().y,
                        lb_ui::tokens::hairline(&ds.cs),
                    );
                    ui.add_space(Space::S12.pts());

                    // Storage bar (always shown inside popover).
                    if let Some((used, cap, frac)) = usage_info {
                        let pct = (*frac * 100.0).round().clamp(0.0, 100.0) as i32;
                        let usage_label = format!("{used} / {cap} ({pct}%)");
                        let usage_sh = prepare_custom(
                            ui.ctx(),
                            &usage_label,
                            TextRole::Mono.size(),
                            TextRole::Mono.line_height(),
                            Weight::Regular,
                            w_in,
                            1,
                            true,
                        );
                        let inline_max = (w_in - 64.0).max(0.0);
                        if usage_sh.width() <= inline_max {
                            ui.horizontal(|ui| {
                                ui.set_width(w_in);
                                paint_custom(
                                    ui,
                                    "Storage",
                                    13.0,
                                    18.0,
                                    Weight::Strong,
                                    Ink::Secondary.resolve(&ds.cs),
                                    60.0,
                                    1,
                                    false,
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        paint_role(
                                            ui,
                                            &ds.cs,
                                            TextRole::Mono,
                                            Ink::Primary,
                                            None,
                                            &usage_label,
                                            inline_max + 2.0,
                                            1,
                                        );
                                    },
                                );
                            });
                        } else {
                            paint_custom(
                                ui,
                                "Storage",
                                13.0,
                                18.0,
                                Weight::Strong,
                                Ink::Secondary.resolve(&ds.cs),
                                w_in,
                                1,
                                false,
                            );
                            ui.add_space(2.0);
                            paint_role(
                                ui,
                                &ds.cs,
                                TextRole::Mono,
                                Ink::Primary,
                                None,
                                &usage_label,
                                w_in,
                                1,
                            );
                        }
                        ui.add_space(Space::S8.pts());
                        let tone_override =
                            (raw == SyncIndicator::OutOfSpace).then_some(StatusTone::Danger);
                        progress_bar(ui, &ds.cs, ds.feedback, w_in, Some(*frac), tone_override, true);
                        ui.add_space(Space::S12.pts());
                    }

                    // Account + plan badge.
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        let handle = format!("@{username}");
                        paint_custom(
                            ui,
                            &handle,
                            13.0,
                            18.0,
                            Weight::Regular,
                            Ink::Tertiary.resolve(&ds.cs),
                            (w_in - 60.0).max(80.0),
                            1,
                            false,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            Badge::new(if tier_free { "FREE" } else { "PRO" })
                                .tone(if tier_free { StatusTone::Neutral } else { StatusTone::Accent })
                                .mono(true)
                                .pill(false)
                                .style(ds.feedback)
                                .show(ui, &ds.cs, el);
                        });
                    });

                    ui.add_space(Space::S12.pts());

                    // Action row: Sync now (+ Upgrade when free & out-of-space).
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                        let sync_w = if offer_upgrade {
                            (w_in - Space::S8.pts()) * 0.5
                        } else {
                            w_in
                        };
                        let sync_props = BtnProps::secondary(if spinning {
                            "Syncing…"
                        } else {
                            "Sync now"
                        })
                        .compact()
                        .icon(phosphor::ARROWS_CLOCKWISE)
                        .loading(spinning)
                        .min_width(sync_w);
                        let sync_btn = show_button(
                            ui,
                            ui.make_persistent_id("sync_popover_now_btn"),
                            &sync_props,
                            &ds.cs,
                        );
                        if activated(&sync_btn) {
                            app.sync_footer.spin_until_idle = true;
                            queue.push(A::RequestSync);
                        }

                        if offer_upgrade {
                            let upg_w = (w_in - sync_w - Space::S8.pts()).max(72.0);
                            let upg_props = BtnProps::primary_accent("Upgrade")
                                .compact()
                                .min_width(upg_w);
                            let upg_btn = show_button(
                                ui,
                                ui.make_persistent_id("sync_popover_upgrade_btn"),
                                &upg_props,
                                &ds.cs,
                            );
                            if activated(&upg_btn) {
                                app.sync_footer.popover_open = false;
                                ds::set_sync_popover_open(ctx, false);
                                queue.push(A::OpenUpgrade);
                            }
                        }
                    });
                });

            // Paint unified Design System overlay shadow + surface + border underneath the frame.
            let card_rect = inner.response.rect;
            let card_fill = el.surface.card_fill(&ds.cs);
            let card_stroke = el.overlay_stroke(&ds.cs);
            let corners = egui::CornerRadius::same(radius.round() as u8);
            let mut shapes = vec![
                el.surface.overlay_shadow_shape(card_rect, radius, &ds.cs),
                egui::Shape::rect_filled(card_rect, corners, card_fill),
            ];
            if card_stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(
                    card_rect,
                    corners,
                    card_stroke,
                    egui::StrokeKind::Inside,
                ));
            }
            ui.painter().set(bg_idx, egui::Shape::Vec(shapes));
        });

    let same_pass = app.sync_footer.popover_opened_pass == ctx.cumulative_pass_nr();
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    let clicked_outside = !same_pass
        && ctx.input(|i| i.pointer.any_pressed())
        && ctx.pointer_interact_pos().is_some_and(|p| {
            !area_resp.response.rect.contains(p) && !trigger_rect.contains(p)
        });
    if esc || clicked_outside {
        app.sync_footer.popover_open = false;
        ds::set_sync_popover_open(ctx, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb::Uuid;

    #[test]
    fn sync_indicator_does_not_claim_synced_when_local_changes_pending() {
        let mut status = Status::default();
        status.dirty_locally.push(Uuid::new_v4());

        let ind = SyncIndicator::from_status(&status);
        assert_eq!(ind, SyncIndicator::Pending);
        assert_ne!(
            ind.popover_dot_tone(),
            StatusTone::Success,
            "unsynced local changes must not show a green Success dot"
        );
        assert_ne!(
            ind.durability_note(),
            "All changes synced",
            "unsynced local changes must not claim all changes are synced"
        );
        assert_eq!(ind.short_label(), "Unsynced changes");
        assert_eq!(ind.durability_note(), "Saved locally · pending sync");
        assert_eq!(format_unsynced_count(1), "1 change unsynced");
        assert_eq!(format_unsynced_count(3), "3 changes unsynced");

        status.dirty_locally.clear();
        let synced = SyncIndicator::from_status(&status);
        assert_eq!(synced, SyncIndicator::Synced);
        assert_eq!(synced.popover_dot_tone(), StatusTone::Success);
        assert_eq!(synced.durability_note(), "All changes synced");
    }

    #[test]
    fn compact_sync_label_shortens_relative_times() {
        assert_eq!(compact_sync_label("Last synced: 20 minutes ago"), "Synced 20m ago");
        assert_eq!(compact_sync_label("Last synced: 1 minute ago"), "Synced 1m ago");
        assert_eq!(compact_sync_label("Last synced: a minute ago"), "Synced 1m ago");
        assert_eq!(compact_sync_label("Last synced: an hour ago"), "Synced 1h ago");
        assert_eq!(compact_sync_label("Last synced: 3 hours ago"), "Synced 3h ago");
        assert_eq!(compact_sync_label("Last synced: 2 days ago"), "Synced 2d ago");
        assert_eq!(compact_sync_label("Last synced: a few seconds ago"), "Synced just now");
        assert_eq!(compact_sync_label("Last synced: just now"), "Synced just now");
        assert_eq!(compact_sync_label("Last synced: never"), "Never synced");
        assert_eq!(
            compact_sync_label("Last synced: Last synced: 2 minutes ago"),
            "Synced 2m ago"
        );
        assert_eq!(compact_sync_label("Up to date"), "Up to date");
    }
}
