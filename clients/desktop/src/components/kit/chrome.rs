//! Shared visual-chrome, interaction-motion, cascading-surface, and tree-guide
//! primitives for Design Lab.
//!
//! Centralizes cross-cutting patterns that were previously duplicated across
//! `mod.rs`, `button.rs`, `file_row.rs`, `file_tree.rs`, `sticky.rs`, and
//! `sidebar_page.rs`:
//! - [`SurfaceCtx`]: top-down cascading surface context (inspired by the
//!   markdown editor's `Format { ..parent }` pattern) so nested controls inherit
//!   ground and disabled state cleanly.
//! - [`SelectionChrome`]: single source of truth for `SelectionSurface` ×
//!   `SelectionBorder` × `IconTone` resolution.
//! - [`step_hover_press`]: shared `AnimChannel` hover/press + `PressFeel`
//!   geometry step.
//! - [`indent_guide_hover_alpha`] + [`paint_indent_guides`]: single source of
//!   truth for `IndentGuides` (`None` / `Hover` / `ActiveBranch` / `Always`)
//!   with smooth hover easing across every tree widget.

use egui::{Color32, Context, Id, Painter, Rect, Stroke, StrokeKind};
use lb_ui::tokens::{ColorSystem, HuePalette, SurfaceGround, lerp_color};

use super::elements::{DesignElements, IconTone, PressFeel, SelectionBorder, SelectionSurface};
use super::file_row::{FileStyle, IndentGuides, chevron_center_x};
use super::sidebar::SidebarGround;

// ---------------------------------------------------------------------------
// 1. Cascading Surface Context
// ---------------------------------------------------------------------------

/// Top-down surface context passed into nested containers and controls.
///
/// Mirrors the markdown editor's `Format { field, ..parent }` inheritance:
/// containers override only the axis they introduce (`ctx.on(SurfaceGround::Chrome)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceCtx {
    pub ground: SurfaceGround,
    pub sidebar_ground: SidebarGround,
    pub disabled: bool,
}

impl SurfaceCtx {
    pub const fn new(ground: SurfaceGround, sidebar_ground: SidebarGround) -> Self {
        Self { ground, sidebar_ground, disabled: false }
    }

    pub const fn on(self, ground: SurfaceGround) -> Self {
        Self { ground, ..self }
    }

    pub const fn disabled(self, disabled: bool) -> Self {
        Self { disabled, ..self }
    }

    /// Resolved background fill for this surface level.
    pub fn bg_fill(self, cs: &ColorSystem) -> Color32 {
        match self.ground {
            SurfaceGround::Canvas => cs.neutral.canvas,
            SurfaceGround::Chrome => self.sidebar_ground.sidebar_fill(cs),
            SurfaceGround::Elevated => SurfaceGround::Elevated.fill(cs),
            SurfaceGround::Tinted => cs.accent().tint_bg,
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Unified Selection Chrome (`SelectionSurface` × `SelectionBorder`)
// ---------------------------------------------------------------------------

/// Resolved colors for any selected / active surface (buttons, rows, sidebar
/// nav items, top menu triggers, popover rows, icon rail buttons).
#[derive(Clone, Copy, Debug)]
pub struct SelectionChrome {
    pub fill: Color32,
    pub stroke: Stroke,
    pub text: Color32,
    pub icon: Color32,
    pub meta: Color32,
    pub kbd_bg: Color32,
    pub kbd_border: Option<Color32>,
}

impl SelectionChrome {
    /// Resolve selection chrome for an interactive control with live `hover_t`
    /// and `press_t` channels in `0.0..=1.0`.
    pub fn resolve(
        cs: &ColorSystem, el: DesignElements, ground: SurfaceGround, sel_scale: HuePalette,
        hover_t: f32, press_t: f32,
    ) -> Self {
        let eng = hover_t.max(press_t);
        match el.selection_surface {
            SelectionSurface::AccentTint => {
                let base = lerp_color(sel_scale.tint_fill, sel_scale.tint_hover, hover_t);
                let fill = lerp_color(base, sel_scale.tint_active, press_t);
                let stroke = match el.selection_border {
                    SelectionBorder::None => Stroke::NONE,
                    SelectionBorder::Subtle => Stroke::new(1.0, sel_scale.border),
                    SelectionBorder::Crisp => Stroke::new(
                        1.0,
                        lerp_color(sel_scale.border, sel_scale.border_strong, eng),
                    ),
                };
                let text = sel_scale.ink;
                let icon = text;
                Self {
                    fill,
                    stroke,
                    text,
                    icon,
                    meta: sel_scale.ink,
                    kbd_bg: sel_scale.tint_active,
                    kbd_border: Some(sel_scale.border),
                }
            }
            SelectionSurface::NeutralStep => {
                let (rest_bg, act_bg, bdr_sub, bdr, bdr_hi, text, text_lo) = match ground {
                    SurfaceGround::Tinted => {
                        let a = cs.accent();
                        (
                            a.tint_hover,
                            a.tint_active,
                            a.border,
                            a.border,
                            a.border_strong,
                            a.ink,
                            a.ink,
                        )
                    }
                    SurfaceGround::Canvas | SurfaceGround::Chrome | SurfaceGround::Elevated => {
                        let n = cs.neutral;
                        (
                            n.fill_hover,
                            n.fill_active,
                            n.border_subtle,
                            n.border,
                            n.border_strong,
                            n.text_primary,
                            n.text_secondary,
                        )
                    }
                };
                let base = lerp_color(rest_bg, act_bg, hover_t * 0.6);
                let fill = lerp_color(base, act_bg, press_t);
                let stroke = match el.selection_border {
                    SelectionBorder::None => Stroke::NONE,
                    SelectionBorder::Subtle => Stroke::new(1.0, lerp_color(bdr_sub, bdr, eng)),
                    SelectionBorder::Crisp => Stroke::new(1.0, lerp_color(bdr, bdr_hi, eng)),
                };
                let icon = match el.icon_tone {
                    IconTone::Muted => lerp_color(text_lo, text, eng),
                    IconTone::Matched => text,
                };
                Self {
                    fill,
                    stroke,
                    text,
                    icon,
                    meta: text_lo,
                    kbd_bg: act_bg,
                    kbd_border: Some(bdr_sub),
                }
            }
            SelectionSurface::AccentSolid => {
                let base = sel_scale.solid;
                let hov = sel_scale.solid_hover;
                let act = sel_scale.solid_active;
                let fill = lerp_color(lerp_color(base, hov, hover_t), act, press_t);
                let on_fill = sel_scale.on_solid;
                Self {
                    fill,
                    stroke: Stroke::NONE,
                    text: on_fill,
                    icon: on_fill,
                    meta: on_fill.gamma_multiply(0.72),
                    kbd_bg: lerp_color(fill, on_fill, 0.16),
                    kbd_border: None,
                }
            }
        }
    }

    /// Resolve resting (unhovered, unpressed) selection chrome.
    pub fn resolve_static(
        cs: &ColorSystem, el: DesignElements, ground: SurfaceGround, sel_scale: HuePalette,
    ) -> Self {
        Self::resolve(cs, el, ground, sel_scale, 0.0, 0.0)
    }

    /// Paint the fill and optional inside border at `rect` with corner `radius`.
    pub fn paint(&self, painter: &Painter, rect: Rect, radius: f32) {
        if self.fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, radius, self.fill);
        }
        if self.stroke != Stroke::NONE {
            painter.rect_stroke(rect, radius, self.stroke, StrokeKind::Inside);
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Shared Hover / Press Motion + PressFeel Geometry
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct HoverPressOut {
    pub hover_t: f32,
    pub press_t: f32,
    pub engaged: f32,
    pub paint_rect: Rect,
    pub paint_radius: f32,
    pub press_dy: f32,
}

/// Step paired hover & press [`AnimChannel`]s and compute the [`PressFeel`]
/// transform for any interactive rect.
#[allow(clippy::too_many_arguments)]
pub fn step_hover_press(
    ctx: &Context, id: Id, el: DesignElements, rect: Rect, radius: f32, hovered: bool,
    pressed: bool, now: f64,
) -> HoverPressOut {
    let h_id = id.with("hp_hover");
    let mut hch = ctx.data(|d| d.get_temp::<AnimChannel>(h_id).unwrap_or_default());
    let h_target = if hovered || pressed { 1.0 } else { 0.0 };
    let h_dur = if h_target > 0.5 {
        el.motion_attack.duration_secs()
    } else {
        el.motion_settle.duration_secs()
    };
    let (hover_t, moving_h) = hch.step(h_target, now, h_dur);
    ctx.data_mut(|d| d.insert_temp(h_id, hch));

    let p_id = id.with("hp_press");
    let mut pch = ctx.data(|d| d.get_temp::<AnimChannel>(p_id).unwrap_or_default());
    let p_target = if pressed { 1.0 } else { 0.0 };
    let p_dur = if pressed {
        el.motion_attack.press_duration_secs()
    } else {
        el.motion_settle.duration_secs()
    };
    let (press_t, moving_p) = pch.step(p_target, now, p_dur);
    ctx.data_mut(|d| d.insert_temp(p_id, pch));

    if moving_h || moving_p {
        ctx.request_repaint();
    }

    let (paint_rect, press_dy) = if press_t > 0.005 {
        match el.press_feel {
            PressFeel::ColorOnly => (rect, 0.0),
            PressFeel::Settle => (rect, 0.5 * press_t),
            PressFeel::MicroScale => (rect.shrink(0.6 * press_t), 0.0),
        }
    } else {
        (rect, 0.0)
    };
    let paint_radius = (radius - (rect.height() - paint_rect.height()) * 0.5).max(1.0);
    HoverPressOut {
        hover_t,
        press_t,
        engaged: hover_t.max(press_t),
        paint_rect,
        paint_radius,
        press_dy,
    }
}

// ---------------------------------------------------------------------------
// 4. Unified Tree Indent Guides (all 4 modes + smooth hover fade)
// ---------------------------------------------------------------------------

/// Step the per-tree hover opacity channel once per frame.
///
/// Returns `0.0` for `IndentGuides::None`, an eased `0.0..=1.0` scalar for
/// `IndentGuides::Hover`, and `1.0` for `ActiveBranch` / `Always`.
pub fn indent_guide_hover_alpha(
    ctx: &Context, tree_id: Id, el: DesignElements, file_style: FileStyle, tree_hovered: bool,
) -> f32 {
    match file_style.indent_guides {
        IndentGuides::None => 0.0,
        IndentGuides::Hover => {
            let now = ctx.input(|i| i.time);
            let ch_id = tree_id.with("indent_guide_hover_ch");
            let mut ch = ctx.data(|d| d.get_temp::<AnimChannel>(ch_id).unwrap_or_default());
            let target = if tree_hovered { 1.0 } else { 0.0 };
            let dur = if target > 0.5 {
                el.motion_attack.duration_secs()
            } else {
                el.motion_settle.duration_secs()
            };
            let (alpha, moving) = ch.step(target, now, dur);
            ctx.data_mut(|d| d.insert_temp(ch_id, ch));
            if moving {
                ctx.request_repaint();
            }
            alpha
        }
        IndentGuides::ActiveBranch | IndentGuides::Always => 1.0,
    }
}

/// Paint vertical indent guide rails for a single tree row at `depth`.
///
/// - `None`: no rails.
/// - `Hover`: smooth `hover_alpha`-eased `1pt` subtle rails while hovering the tree.
/// - `ActiveBranch`: shows only active-branch ancestor rails — outer ancestors in
///   subtle neutral `1pt`, deepest active branch rail accented in `1.5pt`.
/// - `Always`: subtle `1pt` rails at every ancestor depth.
///
/// `is_active_depth(d)` reports whether ancestor level `d` (`0..depth`) belongs
/// to the currently active/selected branch; `deepest_active_depth` is the highest
/// active depth on this row (if any) so it receives the accent highlight.
#[allow(clippy::too_many_arguments)]
pub fn paint_indent_guides(
    painter: &Painter, cs: &ColorSystem, file_style: FileStyle, hover_alpha: f32, spine_left: f32,
    y_top: f32, y_bot: f32, depth: usize, is_active_depth: impl Fn(usize) -> bool,
) {
    if depth == 0 || hover_alpha <= 0.005 {
        return;
    }
    let indent_step = file_style.tree_indent.pts();
    match file_style.indent_guides {
        IndentGuides::None => {}
        IndentGuides::Hover => {
            let col = cs.neutral.border_subtle.gamma_multiply(hover_alpha);
            for d in 0..depth {
                let gx = chevron_center_x(spine_left, d as f32 * indent_step);
                painter.vline(gx, y_top..=y_bot, Stroke::new(1.0, col));
            }
        }
        IndentGuides::ActiveBranch => {
            let deepest_active = (0..depth).rev().find(|&d| is_active_depth(d));
            let Some(deepest) = deepest_active else {
                return;
            };
            for d in 0..depth {
                if !is_active_depth(d) {
                    continue;
                }
                let gx = chevron_center_x(spine_left, d as f32 * indent_step);
                let (w, col) = if d == deepest {
                    (1.5, cs.accent().border_strong)
                } else {
                    (1.0, cs.neutral.border_subtle)
                };
                painter.vline(gx, y_top..=y_bot, Stroke::new(w, col));
            }
        }
        IndentGuides::Always => {
            let col = cs.neutral.border_subtle;
            for d in 0..depth {
                let gx = chevron_center_x(spine_left, d as f32 * indent_step);
                painter.vline(gx, y_top..=y_bot, Stroke::new(1.0, col));
            }
        }
    }
}

/// Closed-form animated scalar (`1 - (1 - u)^4` quartic ease-out) evaluated
/// purely from `(now - start_time) / duration`.
///
/// Capturing `from = self.value` on every target change guarantees true ease-out
/// in both directions (fast initial departure, gradual landing), exact finite
/// completion with zero infinite tail, frame-rate independence, and seamless
/// mid-flight reversals.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AnimChannel {
    from: f32,
    to: f32,
    start_time: f64,
    duration: f32,
    value: f32,
}

impl AnimChannel {
    pub(crate) fn snap(&mut self, target: f32, now: f64) -> f32 {
        self.from = target;
        self.to = target;
        self.start_time = now;
        self.duration = 0.0;
        self.value = target;
        target
    }

    pub(crate) fn step(&mut self, target: f32, now: f64, duration: f32) -> (f32, bool) {
        if (target - self.to).abs() > 1e-4 {
            let delta = (target - self.value).abs();
            if duration <= 0.001 || delta <= 1e-4 {
                return (self.snap(target, now), false);
            }
            let scaled_dur = duration * delta.sqrt().clamp(0.35, 1.0);
            self.from = self.value;
            self.to = target;
            self.start_time = now;
            self.duration = scaled_dur;
        }

        if self.duration <= 0.001 {
            self.value = self.to;
            return (self.value, false);
        }

        let u = (((now - self.start_time) as f32) / self.duration).clamp(0.0, 1.0);
        if u >= 1.0 {
            self.value = self.to;
            self.from = self.to;
            self.duration = 0.0;
            (self.value, false)
        } else {
            let inv = 1.0 - u;
            let eased = 1.0 - inv * inv * inv * inv;
            self.value = self.from + (self.to - self.from) * eased;
            (self.value, true)
        }
    }
}

/// Convenience helper for checking pointer hover over a known rect without
/// interfering with child click/drag hit-testing.
pub fn rect_hovered(ctx: &Context, rect: Rect) -> bool {
    ctx.pointer_hover_pos()
        .is_some_and(|pos| rect.contains(pos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_ui::tokens::ThemeSeed;
    use workspace_rs::theme::palette_v2::Mode;

    #[test]
    fn closed_form_channel_eases_out_both_ways_and_reverses_continuously() {
        let mut ch = AnimChannel::default();

        let (v0, m0) = ch.step(1.0, 1.000, 0.100);
        assert!(m0);
        assert!((v0 - 0.0).abs() < 1e-5);

        let (v20, m20) = ch.step(1.0, 1.020, 0.100);
        assert!(m20);
        assert!((v20 - 0.5904).abs() < 1e-3);

        let (v100, m100) = ch.step(1.0, 1.100, 0.100);
        assert!(!m100);
        assert_eq!(v100, 1.0);

        let (r0, mr0) = ch.step(0.0, 2.000, 0.300);
        assert!(mr0);
        assert_eq!(r0, 1.0);

        let (r20, mr20) = ch.step(0.0, 2.060, 0.300);
        assert!(mr20);
        assert!((r20 - (1.0 - 0.5904)).abs() < 1e-3);

        let (rev0, mrev) = ch.step(1.0, 2.060, 0.100);
        assert!(mrev);
        assert!((rev0 - r20).abs() < 1e-5);

        let (rev_end, mrev_end) = ch.step(1.0, 2.200, 0.100);
        assert!(!mrev_end);
        assert_eq!(rev_end, 1.0);
    }

    #[test]
    fn surface_ctx_cascades_overrides_and_selection_chrome_resolves_all_modes() {
        let root = SurfaceCtx::new(SurfaceGround::Canvas, SidebarGround::PureWhite);
        let nested = root.on(SurfaceGround::Chrome).disabled(true);
        assert_eq!(nested.ground, SurfaceGround::Chrome);
        assert_eq!(nested.sidebar_ground, SidebarGround::PureWhite);
        assert!(nested.disabled);

        for mode in [Mode::Dark, Mode::Light] {
            let cs = ColorSystem::derive(ThemeSeed::mnemonic(), mode);
            for surf in [
                SelectionSurface::AccentTint,
                SelectionSurface::NeutralStep,
                SelectionSurface::AccentSolid,
            ] {
                let el = DesignElements { selection_surface: surf, ..Default::default() };
                let sc =
                    SelectionChrome::resolve(&cs, el, SurfaceGround::Chrome, cs.accent(), 0.5, 0.0);
                assert_ne!(sc.fill, Color32::TRANSPARENT);
                assert_ne!(sc.text, sc.fill);
            }
        }
    }
}
