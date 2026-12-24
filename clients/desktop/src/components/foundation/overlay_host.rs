//! Lean desktop overlay & surface host backed directly by `lb_ui::containers::overlay`
//! and `lb_ui::tokens` (`Radii`, `SurfaceGround`, `contact_shadow`, `paint_focus_halo`,
//! `paint_icon_centered`).
//!
//! Replaces the legacy `kit/overlays.rs` and `kit/elements.rs` experiment layers
//! with Lockbook's locked production tokens:
//! - Soft concentric radii (`lb_ui::tokens::Radii`),
//! - Borderless + Contact/Ambient shadow in Standard contrast, upgrading to 1pt
//!   hairlines in High Contrast,
//! - Delayed floating tooltips (`0.45s` hover dwell + `0.20s` warm-group instant
//!   handoff, zero-CPU idle scheduling) backed by `lb_ui::containers::overlay::tooltip`.

use std::time::Duration;

use egui::{
    Area, Color32, Context, CornerRadius, Id, Order, Painter, Pos2, Rect, Sense, Shadow, Shape,
    Stroke, StrokeKind, pos2, vec2,
};
use lb_ui::containers::overlay::tooltip as lb_tooltip;
use lb_ui::core::{MeasureCtx, PaintCtx};
use lb_ui::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, TextRole, Weight, contact_shadow,
    paint_focus_halo as lb_paint_focus_halo, paint_icon_centered as lb_paint_icon_centered,
};
use workspace_rs::theme::palette_v2::Mode;

use super::text_paint::{paint_on_baseline, prepare_custom};
use super::ui_host::schedule_valid_until;

// ---------------------------------------------------------------------------
// Locked motion timings & Paper reveal curves
// ---------------------------------------------------------------------------

/// Locked hover-in attack duration (`Smooth` = 160ms).
pub const HOVER_ATTACK_SECS: f32 = 0.160;
/// Locked press-down attack duration (`Smooth` = 65ms).
pub const PRESS_ATTACK_SECS: f32 = 0.065;
/// Locked hover-out / press-release settle duration (`Gradual` = 320ms).
pub const MOTION_SETTLE_SECS: f32 = 0.320;
/// Locked `Paper` overlay entrance duration (170ms).
pub const PAPER_ENTER_SECS: f32 = 0.170;
/// Locked `Paper` overlay exit duration (120ms).
pub const PAPER_EXIT_SECS: f32 = 0.120;

/// Sample `(alpha, dy_pts)` during a `Paper` entrance (`u` in `0.0..=1.0`).
/// Starts above resting position (`-travel_pts`) and lowers smoothly into place.
#[inline]
pub fn paper_enter_sample(u: f32, travel_pts: f32) -> (f32, f32) {
    let u = u.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - u).powi(4);
    (ease, -(1.0 - ease) * travel_pts)
}

/// Sample `(alpha, dy_pts)` during a `Paper` exit (`u` in `0.0..=1.0`).
/// Continues lowering (`0 → +travel_pts`) as opacity fades out.
#[inline]
pub fn paper_exit_sample(u: f32, travel_pts: f32) -> (f32, f32) {
    let u = u.clamp(0.0, 1.0);
    let ease_in = u * u;
    (1.0 - ease_in, ease_in * travel_pts)
}

// ---------------------------------------------------------------------------
// Locked surface fills, shadows, hairlines & scrim
// ---------------------------------------------------------------------------

/// Mode-asymmetric elevated card/popover fill:
/// - Light mode: pure canvas (`neutral.canvas`) over shadowed/chrome ground.
/// - Dark mode: stepped-up `neutral.subtle` over dark canvas.
#[inline]
pub fn card_fill(cs: &ColorSystem) -> Color32 {
    match cs.mode {
        Mode::Light => cs.neutral.canvas,
        Mode::Dark => cs.neutral.subtle,
    }
}

/// Hover step over [`card_fill`].
#[inline]
pub fn card_hover_fill(cs: &ColorSystem) -> Color32 {
    match cs.mode {
        Mode::Light => cs.neutral.subtle,
        Mode::Dark => cs.neutral.fill,
    }
}

/// Borderless in Standard contrast; crisp `1pt` `color` hairline in High Contrast.
#[inline]
pub fn card_stroke(cs: &ColorSystem, color: Color32) -> Stroke {
    match cs.contrast {
        Contrast::Standard => Stroke::NONE,
        Contrast::High => Stroke::new(1.0, color),
    }
}

/// Floating overlay edge stroke (`Stroke::NONE` Standard, `1pt neutral.border` High Contrast).
#[inline]
pub fn overlay_stroke(cs: &ColorSystem) -> Stroke {
    card_stroke(cs, cs.neutral.border)
}

/// Selection edge stroke (`Stroke::NONE` Standard, `1pt color` High Contrast).
#[inline]
pub fn selection_stroke(cs: &ColorSystem, color: Color32) -> Stroke {
    card_stroke(cs, color)
}

/// Grounded Contact shadow shape from `lb_ui::tokens::contact_shadow`.
pub fn contact_shadow_shape(rect: Rect, radius: f32, cs: &ColorSystem) -> Shape {
    let cr = CornerRadius::same(radius.round() as u8);
    Shape::from(contact_shadow(cs.mode).as_shape(rect, cr))
}

/// Paint a grounded Contact shadow onto `painter`.
pub fn paint_contact_shadow(painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem) {
    painter.add(contact_shadow_shape(rect, radius, cs));
}

/// Floating overlay ambient shadow shape (menus, popovers, modals, drawers, toasts).
pub fn overlay_shadow_shape(rect: Rect, radius: f32, cs: &ColorSystem) -> Shape {
    let cr = CornerRadius::same(radius.round() as u8);
    match cs.mode {
        Mode::Light => {
            let contact = Shadow {
                offset: [0, 1],
                blur: 3,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 18),
            };
            let ambient = Shadow {
                offset: [0, 4],
                blur: 14,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 20),
            };
            Shape::Vec(vec![
                Shape::from(contact.as_shape(rect, cr)),
                Shape::from(ambient.as_shape(rect, cr)),
            ])
        }
        Mode::Dark => {
            let ambient = Shadow {
                offset: [0, 6],
                blur: 18,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 108),
            };
            Shape::from(ambient.as_shape(rect, cr))
        }
    }
}

/// Paint a complete floating overlay plate: ambient shadow + [`card_fill`] + [`overlay_stroke`].
pub fn paint_overlay_plate(painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem) {
    painter.add(overlay_shadow_shape(rect, radius, cs));
    painter.rect_filled(rect, radius, card_fill(cs));
    let stroke = overlay_stroke(cs);
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
}

/// Locked Quiet modal scrim alpha per Light/Dark polarity.
#[inline]
pub const fn scrim_alpha(mode: Mode) -> u8 {
    match mode {
        Mode::Light => 30,
        Mode::Dark => 52,
    }
}

/// Locked Quiet modal backdrop scrim color.
#[inline]
pub fn scrim_color(mode: Mode) -> Color32 {
    Color32::from_black_alpha(scrim_alpha(mode))
}

// ---------------------------------------------------------------------------
// Painter adapters for `lb_ui::tokens` icons & focus halo
// ---------------------------------------------------------------------------

/// Paint a Phosphor Regular or 2-layer Duotone icon centered on `center`,
/// delegating directly to [`lb_ui::tokens::paint_icon_centered`].
#[inline]
pub fn paint_icon_centered(
    painter: &Painter, center: Pos2, glyph: &str, size: f32, variant: IconVariant, color: Color32,
) {
    let mut p = PaintCtx::new(painter.clone(), 0.0);
    lb_paint_icon_centered(&mut p, center, glyph, size, variant, color);
}

/// Paint Lockbook's shared keyboard Focus Halo, delegating directly to
/// [`lb_ui::tokens::paint_focus_halo`].
#[inline]
pub fn paint_focus_halo(painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem) {
    let mut p = PaintCtx::new(painter.clone(), 0.0);
    lb_paint_focus_halo(&mut p, rect, radius, cs);
}

/// Paint the soft outer 3pt focus halo band with an explicit (animated) color.
#[inline]
pub fn paint_focus_halo_color(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    painter.rect_stroke(
        rect.expand(1.5),
        radius + 1.5,
        Stroke::new(3.0, color),
        StrokeKind::Outside,
    );
}

// ---------------------------------------------------------------------------
// Floating Tooltips (backed by `lb_ui::containers::overlay::tooltip`)
// ---------------------------------------------------------------------------

/// Preferred anchor side for floating chrome tooltips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TooltipPlacement {
    /// Center horizontally above `host`, flipping below when near the top edge.
    #[default]
    AutoVertical,
    /// Anchor to the right of `host` vertically centered (for collapsed icon rails).
    Right,
    /// Anchor below `host`, flipping above only when there is no room below.
    PreferBelow,
}

const TOOLTIP_DELAY_SECS: f64 = lb_tooltip::HOVER_DELAY_SECS; // 0.45s
const TOOLTIP_WARM_WINDOW_SECS: f64 = 0.20;
const TOOLTIP_PAD_X: f32 = 8.0;
const TOOLTIP_PAD_Y: f32 = 5.0;
const TOOLTIP_MAX_LINES: usize = 8;

#[derive(Clone, Copy, Debug, Default)]
struct TooltipGate {
    active_id: Option<Id>,
    warm_until: f64,
    last_pass: u64,
    state: lb_tooltip::State,
}

/// Show a floating chrome tooltip anchored above `host` while hovered.
pub fn show_floating_tooltip(
    ctx: &Context, cs: &ColorSystem, host: Rect, id: Id, text: &str, shortcut: Option<&str>,
) {
    show_floating_tooltip_placed(
        ctx,
        cs,
        host,
        id,
        text,
        shortcut,
        TooltipPlacement::AutoVertical,
    );
}

/// Show a floating chrome tooltip anchored below `host` (flipping above when needed).
#[allow(dead_code)]
pub fn show_floating_tooltip_below(
    ctx: &Context, cs: &ColorSystem, host: Rect, id: Id, text: &str, shortcut: Option<&str>,
) {
    show_floating_tooltip_placed(
        ctx,
        cs,
        host,
        id,
        text,
        shortcut,
        TooltipPlacement::PreferBelow,
    );
}

/// Show a floating chrome tooltip backed by `lb_ui::containers::overlay::tooltip`
/// with `0.45s` hover delay, `0.20s` warm-group instant handoff, and zero-CPU
/// idle wake scheduling.
#[allow(clippy::too_many_arguments)]
pub fn show_floating_tooltip_placed(
    ctx: &Context, cs: &ColorSystem, host: Rect, id: Id, text: &str, shortcut: Option<&str>,
    placement: TooltipPlacement,
) {
    if text.is_empty() {
        return;
    }

    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let gate_id = Id::unique("desktop_tooltip_gate");
    let mut gate = ctx.data(|d| d.get_temp::<TooltipGate>(gate_id)).unwrap_or_default();

    let fresh_host = gate.active_id != Some(id) || pass.saturating_sub(gate.last_pass) > 2;
    if fresh_host {
        let warm = now <= gate.warm_until;
        gate.active_id = Some(id);
        gate.state = lb_tooltip::State::new();
        if warm {
            gate.state.hovered_since = Some(now - TOOLTIP_DELAY_SECS);
            gate.state.presence.snap_open(true);
        } else {
            gate.state.hovered_since = Some(now);
        }
    }
    gate.last_pass = pass;

    let since = gate.state.hovered_since.unwrap_or(now);
    let elapsed = now - since;
    if elapsed < TOOLTIP_DELAY_SECS {
        let wait = (TOOLTIP_DELAY_SECS - elapsed).max(0.016);
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        ctx.data_mut(|d| d.insert_temp(gate_id, gate));
        return;
    }

    gate.warm_until = now + TOOLTIP_WARM_WINDOW_SECS;
    if !gate.state.presence.is_open() {
        gate.state.presence.set_open(true, now);
    }
    let state = gate.state;
    ctx.data_mut(|d| d.insert_temp(gate_id, gate));

    let screen = ctx.content_rect();

    // Multi-line tooltips (e.g. presence peer lists or stat breakdowns) preserve all
    // explicit `\n` lines; standard tooltips use `lb_ui::containers::overlay::tooltip` directly.
    if text.contains('\n') {
        show_multiline_tooltip(ctx, cs, &state, host, screen, id, text, placement, now);
        return;
    }

    let mut props = lb_tooltip::Props::new(text, host, screen)
        .prefer_above(placement != TooltipPlacement::PreferBelow)
        .delay_secs(TOOLTIP_DELAY_SECS);
    if let Some(sc) = shortcut {
        props = props.shortcut(sc);
    }

    let m = MeasureCtx::new(ctx, now);
    let mut lay = lb_tooltip::layout(&props, &m);
    if placement == TooltipPlacement::Right {
        let size = lay.rect.size();
        let right_x = host.right() + 8.0;
        let x = if right_x + size.x <= screen.right() - 8.0 {
            right_x
        } else {
            (host.left() - size.x - 8.0).max(screen.left() + 8.0)
        };
        let y = (host.center().y - size.y * 0.5)
            .clamp(screen.top() + 4.0, (screen.bottom() - size.y - 4.0).max(screen.top() + 4.0));
        let delta = pos2(x.round(), y.round()) - lay.rect.min;
        lay.rect = lay.rect.translate(delta);
        lay.label.1 += delta;
        if let Some((_, sx)) = &mut lay.shortcut {
            *sx += delta.x;
        }
    }

    let mut valid_until = m.valid_until();
    // Always salt the Area id so passing a widget's `resp.id` never collides
    // with the widget itself in egui's `WidgetRects` / `Ui::new`.
    Area::new(id.with("ds_floating_tooltip_area"))
        .order(Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .fixed_pos(lay.rect.min)
        .show(ctx, |ui| {
            ui.allocate_exact_size(lay.rect.size(), Sense::hover());
            let mut pctx = PaintCtx::new(ui.painter().clone(), now);
            lb_tooltip::paint(&state, &props, &lay, cs, &mut pctx);
            valid_until = lb_ui::core::earliest_time(valid_until, pctx.valid_until);
        });

    schedule_valid_until(ctx, now, valid_until);
}

#[allow(clippy::too_many_arguments)]
fn show_multiline_tooltip(
    ctx: &Context, cs: &ColorSystem, state: &lb_tooltip::State, host: Rect, screen: Rect, id: Id,
    text: &str, placement: TooltipPlacement, now: f64,
) {
    let line_h = TextRole::Caption.line_height();
    let room = (screen.width() - 16.0 - TOOLTIP_PAD_X * 2.0).max(48.0);
    let lines: Vec<_> = text
        .lines()
        .take(TOOLTIP_MAX_LINES)
        .map(|line| {
            prepare_custom(
                ctx,
                line,
                TextRole::Caption.size(),
                line_h,
                Weight::Regular,
                room,
                1,
                false,
            )
        })
        .collect();
    if lines.is_empty() {
        return;
    }

    let max_w = lines.iter().map(|s| s.width()).fold(0.0_f32, f32::max);
    let w = (TOOLTIP_PAD_X * 2.0 + max_w).ceil();
    let h = (TOOLTIP_PAD_Y * 2.0 + lines.len() as f32 * line_h).ceil().max(28.0);
    let (x, y) = match placement {
        TooltipPlacement::AutoVertical => {
            let x = (host.center().x - w * 0.5)
                .clamp(screen.left() + 8.0, (screen.right() - w - 8.0).max(screen.left() + 8.0));
            let y = if host.top() - (h + 8.0) >= screen.top() + 4.0 {
                host.top() - h - 6.0
            } else {
                (host.bottom() + 6.0).min((screen.bottom() - h - 4.0).max(screen.top() + 4.0))
            };
            (x.round(), y.round())
        }
        TooltipPlacement::PreferBelow => {
            let x = (host.center().x - w * 0.5)
                .clamp(screen.left() + 8.0, (screen.right() - w - 8.0).max(screen.left() + 8.0));
            let y = if host.bottom() + (h + 8.0) <= screen.bottom() - 4.0 {
                host.bottom() + 6.0
            } else {
                (host.top() - h - 6.0).max(screen.top() + 4.0)
            };
            (x.round(), y.round())
        }
        TooltipPlacement::Right => {
            let right_x = host.right() + 8.0;
            let x = if right_x + w <= screen.right() - 8.0 {
                right_x
            } else {
                (host.left() - w - 8.0).max(screen.left() + 8.0)
            };
            let y = (host.center().y - h * 0.5)
                .clamp(screen.top() + 4.0, (screen.bottom() - h - 4.0).max(screen.top() + 4.0));
            (x.round(), y.round())
        }
    };

    let pose = state.presence.pose(now);
    if !pose.visible || pose.alpha <= 0.001 {
        schedule_valid_until(ctx, now, pose.valid_until);
        return;
    }

    let alpha = pose.alpha;
    let fill = lb_ui::tokens::SurfaceGround::Elevated.fill(cs).gamma_multiply(alpha);
    let ink = Ink::Primary.resolve(cs).gamma_multiply(alpha);
    let rad = Radii::CHIP;

    Area::new(id.with("ds_floating_tooltip_area"))
        .order(Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let painter = ui.painter();
            if alpha > 0.25 {
                painter.add(contact_shadow_shape(rect, rad, cs));
            }
            painter.rect_filled(rect, rad, fill);
            if cs.contrast == Contrast::High {
                painter.rect_stroke(
                    rect,
                    rad,
                    Stroke::new(1.0, cs.neutral.border_strong.gamma_multiply(alpha)),
                    StrokeKind::Inside,
                );
            }
            for (idx, sh) in lines.iter().enumerate() {
                let row_cy = rect.top() + TOOLTIP_PAD_Y + (idx as f32 + 0.5) * line_h;
                paint_on_baseline(
                    painter,
                    sh,
                    rect.left() + TOOLTIP_PAD_X,
                    row_cy + sh.metrics.ascender_h * 0.5,
                    ink,
                );
            }
        });

    schedule_valid_until(ctx, now, pose.valid_until);
}
