//! Feedback & status atoms: semantic tones, status dots, badges/pills,
//! determinate/indeterminate/stacked progress bars, loading cues (spinner,
//! pulse dots, skeletons), inline callouts, and empty/error states.
//!
//! Design principles:
//! - **Calm by default**: silent when operations finish quickly (<150ms),
//!   peripheral when background work runs (sync arrows, debounced tree dots),
//!   unmistakable only when the user must act (over cap, sync failure, offline).
//! - **Shape + color redundancy**: every semantic tone pairs hue with a
//!   distinct icon or geometry so status never relies on color alone.
//! - **Token-driven**: every fill, ink, and border resolves through
//!   [`ColorSystem`] so Light, Dark, and all 7 accents stay legible.

use std::f32::consts::TAU;

use egui::{
    Color32, CornerRadius, CursorIcon, Id, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::button::{
    AnimChannel, Button, ButtonSize, ButtonStyle, SurfaceGround, activated, lerp_color,
};
use super::color::{ColorSystem, Hue, Scale12};
use super::elements::{DesignElements, MotionAttack, paint_icon_centered};
use super::space::{Space, vgap};
use super::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom};

// ---------------------------------------------------------------------------
// 1. Semantic tone & style options
// ---------------------------------------------------------------------------

/// Shared semantic meaning for status dots, badges, progress fills, and callouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StatusTone {
    #[default]
    Neutral,
    Accent,
    Info,
    Success,
    Warning,
    Danger,
}

impl StatusTone {
    pub const ALL: [Self; 6] =
        [Self::Neutral, Self::Accent, Self::Info, Self::Success, Self::Warning, Self::Danger];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Neutral => "Neutral",
            Self::Accent => "Accent",
            Self::Info => "Info",
            Self::Success => "Success",
            Self::Warning => "Warning",
            Self::Danger => "Danger",
        }
    }

    pub fn scale(self, cs: &ColorSystem) -> Scale12 {
        match self {
            Self::Neutral => cs.neutral,
            Self::Accent => cs.accent(),
            Self::Info => cs.scale(Hue::Blue),
            Self::Success => cs.success(),
            Self::Warning => cs.warning(),
            Self::Danger => cs.danger(),
        }
    }

    /// Vivid solid fill (step 9) for dots, bars, and solid badges.
    pub fn solid(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Neutral => cs.neutral.text_low(),
            _ => self.scale(cs).solid(),
        }
    }

    /// Legible ink on canvas / tinted backgrounds (step 11).
    pub fn ink(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Neutral => cs.neutral.text_low(),
            _ => self.scale(cs).text_low(),
        }
    }

    /// Soft tinted surface (step 3) for badges and icon wells.
    pub fn tint_bg(self, cs: &ColorSystem) -> Color32 {
        self.scale(cs).ui_bg()
    }

    /// Subtle background wash (step 2) for inline callouts.
    pub fn soft_bg(self, cs: &ColorSystem) -> Color32 {
        self.scale(cs).subtle_bg()
    }

    /// Quiet semantic border (step 6).
    pub fn border_subtle(self, cs: &ColorSystem) -> Color32 {
        self.scale(cs).border_subtle()
    }

    /// Stronger semantic border (step 7) for outlined badges.
    pub fn border(self, cs: &ColorSystem) -> Color32 {
        self.scale(cs).border()
    }

    /// Ink paired with [`Self::solid`].
    pub fn on_solid(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Neutral => cs.neutral.app_bg(),
            _ => self.scale(cs).on_solid,
        }
    }

    /// Default Phosphor glyph pairing shape with color.
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Neutral | Self::Accent | Self::Info => phosphor::INFO,
            Self::Success => phosphor::CHECK_CIRCLE,
            Self::Warning => phosphor::WARNING,
            Self::Danger => phosphor::WARNING_CIRCLE,
        }
    }
}

/// How status badges and pills carry semantic color.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum BadgeStyle {
    /// Soft semantic wash with legible chromatic ink, no border.
    #[default]
    Tinted,
    /// Subtle wash with a crisp 1pt semantic hairline.
    Outlined,
    /// Step-9 solid fill with high-contrast `on_solid` ink.
    Solid,
}

impl BadgeStyle {
    pub const ALL: [Self; 3] = [Self::Tinted, Self::Outlined, Self::Solid];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tinted => "Tinted wash",
            Self::Outlined => "Outlined",
            Self::Solid => "Solid fill",
        }
    }
}

/// Geometry and thickness of determinate, indeterminate, and stacked progress bars.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ProgressShape {
    /// Quiet 4pt inline / 8pt stacked pill track.
    #[default]
    Hairline,
    /// 6pt inline / 10pt stacked pill track for faster visual scan.
    Medium,
    /// Crisp 5pt inline / 9pt stacked with 2pt gaps between segments.
    Segmented,
}

impl ProgressShape {
    pub const ALL: [Self; 3] = [Self::Hairline, Self::Medium, Self::Segmented];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Hairline => "Hairline · 4pt",
            Self::Medium => "Medium · 6pt",
            Self::Segmented => "Segmented",
        }
    }

    pub const fn bar_height(self) -> f32 {
        match self {
            Self::Hairline => 4.0,
            Self::Medium => 6.0,
            Self::Segmented => 5.0,
        }
    }

    pub const fn usage_height(self) -> f32 {
        match self {
            Self::Hairline => 8.0,
            Self::Medium => 10.0,
            Self::Segmented => 9.0,
        }
    }

    pub const fn radius(self, height: f32) -> f32 {
        match self {
            Self::Hairline | Self::Medium => height * 0.5,
            Self::Segmented => 2.5,
        }
    }
}

/// How normal-range progress and capacity bars are inked before warning/danger thresholds.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ProgressFill {
    /// Uses the theme's accent; escalates to Warning (≥80%) and Danger (≥100%).
    #[default]
    Accent,
    /// Monochrome neutral ink at rest; color appears only at Warning/Danger.
    Neutral,
}

impl ProgressFill {
    pub const ALL: [Self; 2] = [Self::Accent, Self::Neutral];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Accent => "Accent fill",
            Self::Neutral => "Quiet neutral",
        }
    }
}

/// Visual treatment for inline warning, error, info, and success callouts.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum CalloutStyle {
    /// Subtle semantic step-2 wash with a semantic hairline border.
    #[default]
    SoftWash,
    /// Neutral card surface anchored by a 3pt semantic left accent rail.
    AccentRail,
    /// Standard neutral card with only the leading semantic icon colored.
    QuietCard,
}

impl CalloutStyle {
    pub const ALL: [Self; 3] = [Self::SoftWash, Self::AccentRail, Self::QuietCard];

    pub const fn label(self) -> &'static str {
        match self {
            Self::SoftWash => "Soft wash",
            Self::AccentRail => "Accent rail",
            Self::QuietCard => "Quiet card",
        }
    }
}

/// Preferred loading cue when waiting on async work (>150ms).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum LoadingCue {
    /// Smooth arc spinner on a quiet circular track.
    #[default]
    Spinner,
    /// Calm low-contrast structural placeholder bars.
    Skeleton,
    /// Three staggered pulsing dots for inline & compact contexts.
    PulseDots,
}

impl LoadingCue {
    pub const ALL: [Self; 3] = [Self::Spinner, Self::Skeleton, Self::PulseDots];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Spinner => "Arc spinner",
            Self::Skeleton => "Skeleton bars",
            Self::PulseDots => "Pulse dots",
        }
    }
}

/// How the sidebar sync footer looks while healthy and idle.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum HealthyCue {
    /// Muted neutral dot & ink at rest; green appears briefly after a sync lands.
    #[default]
    QuietAtRest,
    /// Persistent green dot while healthy (current Lockbook desktop behavior).
    AlwaysGreen,
}

impl HealthyCue {
    pub const ALL: [Self; 2] = [Self::QuietAtRest, Self::AlwaysGreen];

    pub const fn label(self) -> &'static str {
        match self {
            Self::QuietAtRest => "Quiet at rest",
            Self::AlwaysGreen => "Always green",
        }
    }
}

/// How determinate progress bars respond when their fill value changes.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ProgressMotion {
    /// Fill width and threshold color glide smoothly to each new value.
    #[default]
    Smooth,
    /// Fill width snaps immediately to the latest reported value.
    Instant,
}

impl ProgressMotion {
    pub const ALL: [Self; 2] = [Self::Smooth, Self::Instant];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth · glide",
            Self::Instant => "Instant · snap",
        }
    }

    pub const fn duration_secs(self, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, MotionAttack::Instant) {
            return 0.0;
        }
        match self {
            Self::Smooth => {
                let d = el.motion_attack.duration_secs() + 0.14;
                if d > 0.32 { 0.32 } else { d }
            }
            Self::Instant => 0.0,
        }
    }
}

/// Persisted style choices for the Feedback & Status primitives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FeedbackStyle {
    pub healthy_cue: HealthyCue,
    pub badge: BadgeStyle,
    pub progress_shape: ProgressShape,
    pub progress_fill: ProgressFill,
    pub progress_motion: ProgressMotion,
    pub callout: CalloutStyle,
    pub loading: LoadingCue,
}

// ---------------------------------------------------------------------------
// 2. Status dots
// ---------------------------------------------------------------------------

/// Paint a crisp status dot (sync indicator, tree row mark, unseen badge).
///
/// `ring` adds a subtle soft halo around the dot; `pulse_phase` (`0.0..1.0`)
/// animates an expanding ring for live activity without flickering the core dot.
pub fn paint_status_dot(
    painter: &Painter, center: Pos2, radius: f32, cs: &ColorSystem, tone: StatusTone, ring: bool,
    pulse_phase: Option<f32>,
) {
    let solid = tone.solid(cs);
    if let Some(p) = pulse_phase {
        let p = p.fract();
        let alpha = ((1.0 - p) * 0.40).clamp(0.0, 0.40);
        let r = radius + radius * 1.45 * p;
        painter.circle_filled(center, r, solid.gamma_multiply(alpha));
    } else if ring {
        let halo_alpha = if cs.mode == Mode::Dark { 0.24 } else { 0.18 };
        painter.circle_filled(center, radius + 2.5, solid.gamma_multiply(halo_alpha));
    }
    painter.circle_filled(center, radius, solid);
}

// ---------------------------------------------------------------------------
// 3. Badges & pills
// ---------------------------------------------------------------------------

/// Leading ornament inside a [`Badge`].
#[derive(Clone, Copy, Debug, Default)]
pub enum BadgeLead<'a> {
    #[default]
    None,
    Dot(StatusTone),
    Icon(&'a str),
}

pub struct BadgeResponse {
    pub response: Response,
    pub dismissed: bool,
}

/// Compact pill or tag carrying a status label, optional leading dot/icon,
/// optional muted count/meta, and optional dismiss button.
pub struct Badge<'a> {
    label: &'a str,
    tone: StatusTone,
    lead: BadgeLead<'a>,
    meta: Option<&'a str>,
    mono: bool,
    pill: bool,
    dismiss_id: Option<Id>,
    style: FeedbackStyle,
}

impl<'a> Badge<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            tone: StatusTone::Neutral,
            lead: BadgeLead::None,
            meta: None,
            mono: false,
            pill: true,
            dismiss_id: None,
            style: FeedbackStyle::default(),
        }
    }

    pub fn tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn lead(mut self, lead: BadgeLead<'a>) -> Self {
        self.lead = lead;
        self
    }

    pub fn meta(mut self, meta: &'a str) -> Self {
        self.meta = Some(meta);
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    pub fn pill(mut self, pill: bool) -> Self {
        self.pill = pill;
        self
    }

    pub fn dismissible(mut self, id: Id) -> Self {
        self.dismiss_id = Some(id);
        self
    }

    pub fn style(mut self, style: FeedbackStyle) -> Self {
        self.style = style;
        self
    }

    pub fn height() -> f32 {
        20.0
    }

    pub fn measure_width(&self, ui: &Ui, cs: &ColorSystem) -> f32 {
        let pad_x = if self.pill { 8.0 } else { 6.0 };
        let lead_w = match self.lead {
            BadgeLead::None => 0.0,
            BadgeLead::Dot(_) => 6.0 + 5.0,
            BadgeLead::Icon(_) => 12.0 + 4.0,
        };
        let close_w = if self.dismiss_id.is_some() { 14.0 } else { 0.0 };
        let font_size = if self.mono { 11.0 } else { 11.5 };
        let (_, lbl_m) = prepare_custom(
            ui.ctx(),
            self.label,
            font_size,
            14.0,
            Weight::Strong,
            cs.neutral.text_high(),
            240.0,
            1,
            self.mono,
            false,
        );
        let meta_w = self
            .meta
            .map(|m| {
                let (_, mm) = prepare_custom(
                    ui.ctx(),
                    m,
                    11.0,
                    14.0,
                    Weight::Regular,
                    cs.neutral.text_low(),
                    80.0,
                    1,
                    true,
                    false,
                );
                5.0 + mm.box_rect.width()
            })
            .unwrap_or(0.0);
        (pad_x * 2.0 + lead_w + lbl_m.box_rect.width() + meta_w + close_w).ceil()
    }

    pub fn show(self, ui: &mut Ui, cs: &ColorSystem, el: DesignElements) -> BadgeResponse {
        let h = Self::height();
        let pad_x = if self.pill { 8.0 } else { 6.0 };
        let lead_w = match self.lead {
            BadgeLead::None => 0.0,
            BadgeLead::Dot(_) => 6.0 + 5.0,
            BadgeLead::Icon(_) => 12.0 + 4.0,
        };
        let close_w = if self.dismiss_id.is_some() { 14.0 } else { 0.0 };

        let (fill, border, ink, meta_ink) = match self.style.badge {
            BadgeStyle::Tinted => (
                self.tone.tint_bg(cs),
                None,
                self.tone.ink(cs),
                self.tone.ink(cs).gamma_multiply(0.72),
            ),
            BadgeStyle::Outlined => (
                self.tone.soft_bg(cs),
                Some(self.tone.border(cs)),
                self.tone.ink(cs),
                self.tone.ink(cs).gamma_multiply(0.72),
            ),
            BadgeStyle::Solid => (
                self.tone.solid(cs),
                None,
                self.tone.on_solid(cs),
                self.tone.on_solid(cs).gamma_multiply(0.78),
            ),
        };

        let font_size = if self.mono { 11.0 } else { 11.5 };
        let (lbl_sh, lbl_m) = prepare_custom(
            ui.ctx(),
            self.label,
            font_size,
            14.0,
            Weight::Strong,
            ink,
            240.0,
            1,
            self.mono,
            false,
        );
        let meta_shaped = self.meta.map(|m| {
            prepare_custom(ui.ctx(), m, 11.0, 14.0, Weight::Regular, meta_ink, 80.0, 1, true, false)
        });
        let meta_w = meta_shaped
            .as_ref()
            .map(|(_, m)| 5.0 + m.box_rect.width())
            .unwrap_or(0.0);

        let total_w = (pad_x * 2.0 + lead_w + lbl_m.box_rect.width() + meta_w + close_w).ceil();
        let (rect, response) = ui.allocate_exact_size(vec2(total_w, h), Sense::hover());

        let radius = if self.pill { h * 0.5 } else { el.corner.control_radius(h).min(6.0) };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(radius.round() as u8), fill);
        if let Some(stroke_col) = border {
            painter.rect_stroke(
                rect,
                CornerRadius::same(radius.round() as u8),
                Stroke::new(1.0, stroke_col),
                StrokeKind::Inside,
            );
        }

        let cy = rect.center().y;
        let mut x = rect.left() + pad_x;
        match self.lead {
            BadgeLead::None => {}
            BadgeLead::Dot(dot_tone) => {
                let dot_color = if self.style.badge == BadgeStyle::Solid {
                    self.tone.on_solid(cs)
                } else {
                    dot_tone.solid(cs)
                };
                painter.circle_filled(pos2(x + 3.0, cy), 3.0, dot_color);
                x += lead_w;
            }
            BadgeLead::Icon(glyph) => {
                paint_icon_centered(painter, pos2(x + 6.0, cy), glyph, 11.5, el.icon_style, ink);
                x += lead_w;
            }
        }

        paint_on_baseline(painter, lbl_sh, lbl_m, x, cy + lbl_m.ascender_h * 0.5);
        x += lbl_m.box_rect.width();

        if let Some((m_sh, m_m)) = meta_shaped {
            x += 5.0;
            paint_on_baseline(painter, m_sh, m_m, x, cy + m_m.ascender_h * 0.5);
        }

        let mut dismissed = false;
        if let Some(cid) = self.dismiss_id {
            let close_center = pos2(rect.right() - pad_x - 4.0, cy);
            let close_hit = Rect::from_center_size(close_center, vec2(24.0, 24.0));
            let c_resp = ui.interact(close_hit, cid, Sense::click());
            if c_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                painter.circle_filled(close_center, 7.0, ink.gamma_multiply(0.14));
            }
            let close_ink = if c_resp.hovered() { ink } else { ink.gamma_multiply(0.68) };
            paint_icon_centered(
                painter,
                close_center,
                phosphor::X,
                9.5,
                el.icon_style,
                close_ink,
            );
            dismissed = c_resp.clicked();
        }

        BadgeResponse { response, dismissed }
    }
}

// ---------------------------------------------------------------------------
// 4. Progress & capacity bars
// ---------------------------------------------------------------------------

/// Capacity warning threshold (80%, matching `settings_storage.rs`).
pub const CAPACITY_WARN_FRAC: f32 = 0.80;
/// Capacity over-limit threshold (100%).
pub const CAPACITY_DANGER_FRAC: f32 = 1.00;

/// Resolve the semantic tone of a capacity bar from its fill fraction.
pub const fn capacity_tone(fraction: f32, default_fill: ProgressFill) -> StatusTone {
    if fraction >= CAPACITY_DANGER_FRAC {
        StatusTone::Danger
    } else if fraction >= CAPACITY_WARN_FRAC {
        StatusTone::Warning
    } else {
        match default_fill {
            ProgressFill::Accent => StatusTone::Accent,
            ProgressFill::Neutral => StatusTone::Neutral,
        }
    }
}

/// Paint a determinate or indeterminate progress bar inside `rect`.
///
/// Pass `fraction = None` for an indeterminate indicator (static at rest unless
/// animated via [`paint_progress_bar_animated`]).
#[allow(clippy::too_many_arguments)]
pub fn paint_progress_bar(
    ui: &Ui, cs: &ColorSystem, fb: FeedbackStyle, rect: Rect, fraction: Option<f32>,
    tone_override: Option<StatusTone>, capacity_thresholds: bool,
) {
    paint_progress_bar_animated(
        ui,
        cs,
        DesignElements::default(),
        fb,
        rect,
        None,
        fraction,
        tone_override,
        capacity_thresholds,
        false,
    );
}

/// Paint a progress bar with optional `AnimChannel` smoothing on determinate
/// updates (obeying `fb.progress_motion`) and explicit `animate_indeterminate`
/// gating so idle specimens never spin CPU repaints.
#[allow(clippy::too_many_arguments)]
pub fn paint_progress_bar_animated(
    ui: &Ui, cs: &ColorSystem, el: DesignElements, fb: FeedbackStyle, rect: Rect,
    anim_id: Option<Id>, fraction: Option<f32>, tone_override: Option<StatusTone>,
    capacity_thresholds: bool, animate_indeterminate: bool,
) {
    let h = rect.height().max(2.0);
    let r = fb.progress_shape.radius(h);
    let cr = CornerRadius::same(r.round() as u8);
    let painter = ui.painter();

    painter.rect_filled(rect, cr, cs.neutral.ui_bg_active());

    match fraction {
        Some(raw) => {
            let display_raw = if let Some(id) = anim_id {
                let dur = fb.progress_motion.duration_secs(el);
                let now = ui.ctx().input(|i| i.time);
                let mut ch = ui.ctx().data(|d| d.get_temp::<AnimChannel>(id)).unwrap_or_else(|| {
                    let mut init = AnimChannel::default();
                    init.snap(raw, now);
                    init
                });
                let (val, moving) = ch.step(raw, now, dur);
                ui.ctx().data_mut(|d| d.insert_temp(id, ch));
                if moving {
                    ui.ctx().request_repaint();
                }
                val
            } else {
                raw
            };
            let clamped = display_raw.clamp(0.0, 1.0);
            let tone = tone_override.unwrap_or_else(|| {
                if capacity_thresholds {
                    capacity_tone(display_raw, fb.progress_fill)
                } else {
                    match fb.progress_fill {
                        ProgressFill::Accent => StatusTone::Accent,
                        ProgressFill::Neutral => StatusTone::Neutral,
                    }
                }
            });
            let fill_color = tone.solid(cs);
            let fill_w = rect.width() * clamped;
            if fill_w > 0.5 {
                let min_w = fill_w.max(h.min(rect.width()));
                let fill_rect = Rect::from_min_size(rect.min, vec2(min_w, h));
                painter.with_clip_rect(rect).rect_filled(fill_rect, cr, fill_color);
            }
        }
        None => {
            let t = if animate_indeterminate {
                let now = ui.ctx().input(|i| i.time);
                ui.ctx().request_repaint();
                let cycle = ((now * 0.65) % 1.0) as f32;
                // Smooth cubic ease across [-0.32, 1.0] so the bar glides cleanly in and out.
                cycle * cycle * (3.0 - 2.0 * cycle)
            } else {
                0.50
            };
            let seg_w = rect.width() * 0.32;
            let x0 = rect.left() - seg_w + (rect.width() + seg_w) * t;
            let seg = Rect::from_min_size(pos2(x0, rect.top()), vec2(seg_w, h));
            let tone = tone_override.unwrap_or(match fb.progress_fill {
                ProgressFill::Accent => StatusTone::Accent,
                ProgressFill::Neutral => StatusTone::Neutral,
            });
            painter.with_clip_rect(rect).rect_filled(seg, cr, tone.solid(cs));
        }
    }
}

/// Allocate and paint a horizontal progress bar at `width`.
#[allow(clippy::too_many_arguments)]
pub fn progress_bar(
    ui: &mut Ui, cs: &ColorSystem, fb: FeedbackStyle, width: f32, fraction: Option<f32>,
    tone_override: Option<StatusTone>, capacity_thresholds: bool,
) -> Rect {
    let h = fb.progress_shape.bar_height();
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(16.0), h), Sense::hover());
    paint_progress_bar(ui, cs, fb, rect, fraction, tone_override, capacity_thresholds);
    rect
}

/// Allocate and paint a tracked progress bar that glides between determinate values
/// according to `fb.progress_motion` and gates indeterminate sweep repaints on `animate`.
#[allow(clippy::too_many_arguments)]
pub fn progress_bar_tracked(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, fb: FeedbackStyle, id: Id, width: f32,
    fraction: Option<f32>, tone_override: Option<StatusTone>, capacity_thresholds: bool,
    animate_indeterminate: bool,
) -> Rect {
    let h = fb.progress_shape.bar_height();
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(16.0), h), Sense::hover());
    paint_progress_bar_animated(
        ui,
        cs,
        el,
        fb,
        rect,
        Some(id),
        fraction,
        tone_override,
        capacity_thresholds,
        animate_indeterminate,
    );
    rect
}

/// One segment in a stacked capacity bar (e.g. Synced / Unsynced / Freed / Over cap).
#[derive(Clone, Copy, Debug)]
pub struct UsageSegment<'a> {
    /// Share of the full bar width (`0.0..=1.0`).
    pub fraction: f32,
    pub tone: StatusTone,
    /// Render with a translucent step so reclaimed/freed space reads as ghostly.
    pub soft: bool,
    pub label: &'a str,
    pub value: &'a str,
}

impl<'a> UsageSegment<'a> {
    pub fn color(&self, cs: &ColorSystem) -> Color32 {
        let base = self.tone.solid(cs);
        if self.soft { base.gamma_multiply(0.35) } else { base }
    }
}

/// Compute non-overlapping horizontal pixel intervals `[left, right]` for stacked
/// usage segments, optionally separated by a gap.
pub fn layout_usage_segments(
    track: Rect, segments: &[UsageSegment<'_>], gap: f32,
) -> Vec<(usize, Rect)> {
    let total_w = track.width().max(0.0);
    let mut out = Vec::with_capacity(segments.len());
    let mut cursor = track.left();
    let max_right = track.right();

    for (idx, seg) in segments.iter().enumerate() {
        let frac = seg.fraction.clamp(0.0, 1.0);
        if frac <= 0.0 || cursor >= max_right {
            continue;
        }
        let seg_w = (total_w * frac).min(max_right - cursor);
        if seg_w < 1.0 {
            continue;
        }
        let right = (cursor + seg_w).min(max_right);
        out.push((idx, Rect::from_min_max(pos2(cursor, track.top()), pos2(right, track.bottom()))));
        cursor = (right + gap).min(max_right);
    }
    out
}

/// Paint a stacked multi-segment capacity bar with an optional vertical cap marker
/// (used when local usage exceeds the account quota).
pub fn paint_usage_bar(
    ui: &Ui, cs: &ColorSystem, fb: FeedbackStyle, track: Rect, segments: &[UsageSegment<'_>],
    cap_fraction: Option<f32>,
) {
    let h = track.height().max(4.0);
    let r = fb.progress_shape.radius(h);
    let cr = CornerRadius::same(r.round() as u8);
    let painter = ui.painter();

    painter.rect_filled(track, cr, cs.neutral.ui_bg_active());

    let gap = if fb.progress_shape == ProgressShape::Segmented { 2.0 } else { 0.0 };
    let rects = layout_usage_segments(track, segments, gap);
    if rects.is_empty() {
        return;
    }

    if fb.progress_shape == ProgressShape::Segmented {
        let seg_cr = CornerRadius::same(2);
        for (idx, seg_r) in rects {
            painter.rect_filled(seg_r, seg_cr, segments[idx].color(cs));
        }
    } else {
        // Clip each slice against the full filled pill so outer corners stay crisp.
        let filled_right = rects.last().map(|(_, r)| r.right()).unwrap_or(track.left());
        let filled_pill = Rect::from_min_max(track.min, pos2(filled_right, track.bottom()));
        for (idx, seg_r) in rects {
            painter
                .with_clip_rect(seg_r.intersect(track))
                .rect_filled(filled_pill, cr, segments[idx].color(cs));
        }
    }

    if let Some(cap_frac) = cap_fraction {
        if cap_frac > 0.0 && cap_frac < 1.0 {
            let cx = track.left() + track.width() * cap_frac;
            painter.vline(
                cx,
                (track.top() - 3.0)..=(track.bottom() + 3.0),
                Stroke::new(1.5, cs.neutral.text_high()),
            );
        }
    }
}

/// Wrapping horizontal legend pairing swatches, labels, and tabular values.
pub fn usage_legend(ui: &mut Ui, cs: &ColorSystem, width: f32, segments: &[UsageSegment<'_>]) {
    let swatch = 8.0;
    let gap = 6.0;
    let item_gap = Space::S16.pts();
    let row_h = 18.0;

    let mut shaped = Vec::with_capacity(segments.len());
    for seg in segments {
        let (l_sh, l_m) = prepare_custom(
            ui.ctx(),
            seg.label,
            12.0,
            16.0,
            Weight::Regular,
            cs.neutral.text_low(),
            160.0,
            1,
            false,
            false,
        );
        let (v_sh, v_m) = prepare_custom(
            ui.ctx(),
            seg.value,
            12.0,
            16.0,
            Weight::Strong,
            cs.neutral.text_high(),
            100.0,
            1,
            true,
            false,
        );
        let item_w = swatch + gap + l_m.box_rect.width() + gap + v_m.box_rect.width();
        shaped.push((seg.color(cs), l_sh, l_m, v_sh, v_m, item_w));
    }

    let mut places = Vec::with_capacity(shaped.len());
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    for (_, _, _, _, _, item_w) in &shaped {
        if x > 0.0 && x + item_w > width {
            x = 0.0;
            y += row_h + 4.0;
        }
        places.push(pos2(x, y));
        x += item_w + item_gap;
    }

    let total_h = y + row_h;
    let (rect, _) = ui.allocate_exact_size(vec2(width, total_h), Sense::hover());
    let painter = ui.painter();

    for ((col, l_sh, l_m, v_sh, v_m, _), at) in shaped.into_iter().zip(places) {
        let cy = rect.top() + at.y + row_h * 0.5;
        let mut cx = rect.left() + at.x;
        let sw_r = Rect::from_center_size(pos2(cx + swatch * 0.5, cy), vec2(swatch, swatch));
        painter.rect_filled(sw_r, CornerRadius::same(2), col);
        cx += swatch + gap;
        paint_on_baseline(painter, l_sh, l_m, cx, cy + l_m.ascender_h * 0.5);
        cx += l_m.box_rect.width() + gap;
        paint_on_baseline(painter, v_sh, v_m, cx, cy + v_m.ascender_h * 0.5);
    }
}

// ---------------------------------------------------------------------------
// 5. Loading cues: Spinner, Pulse Dots, Skeleton Bars
// ---------------------------------------------------------------------------

/// Smooth arc spinner over a subtle circular track.
pub fn paint_spinner(
    painter: &Painter, center: Pos2, radius: f32, now: f64, color: Color32, track_color: Color32,
) {
    let stroke_w = (radius * 0.24).clamp(1.5, 2.25);
    painter.circle_stroke(center, radius, Stroke::new(stroke_w, track_color));

    let start = (now as f32 * 5.0) % TAU;
    let sweep = TAU * 0.34;
    let segments = 16;
    let pts: Vec<Pos2> = (0..=segments)
        .map(|i| {
            let a = start + sweep * (i as f32 / segments as f32);
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    painter.add(Shape::line(pts, Stroke::new(stroke_w, color)));
}

/// Three horizontal pulsing dots for compact inline loading cues.
pub fn paint_pulse_dots(
    painter: &Painter, center: Pos2, dot_radius: f32, now: f64, color: Color32,
) {
    let spacing = dot_radius * 3.1;
    for i in 0..3 {
        let phase = (now as f32 * 3.6 - i as f32 * 0.75).sin() * 0.5 + 0.5;
        let alpha = 0.28 + 0.72 * phase;
        let r = dot_radius * (0.82 + 0.22 * phase);
        let x = center.x + (i as f32 - 1.0) * spacing;
        painter.circle_filled(pos2(x, center.y), r, color.gamma_multiply(alpha));
    }
}

/// Single low-contrast shimmer skeleton bar.
pub fn paint_skeleton_bar(
    painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem, now: f64,
) {
    let pulse = ((now as f32 * 2.2).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
    let base = cs.neutral.ui_bg();
    let peak = cs.neutral.ui_bg_hover();
    let fill = lerp_color(base, peak, pulse * 0.75);
    painter.rect_filled(rect, CornerRadius::same(radius.round() as u8), fill);
}

/// Structured file-list loading skeleton (`rows` lines of icon + primary/meta bars).
pub fn skeleton_list(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, width: f32, rows: usize, animate: bool,
) {
    let now = if animate {
        ui.ctx().request_repaint();
        ui.ctx().input(|i| i.time)
    } else {
        0.35
    };

    let row_h = 28.0;
    let total_h = rows as f32 * row_h;
    let (rect, _) = ui.allocate_exact_size(vec2(width, total_h), Sense::hover());
    let painter = ui.painter();
    let rad = el.corner.control_radius(10.0).min(4.0);
    const WIDTH_FRACS: [f32; 5] = [0.62, 0.44, 0.74, 0.52, 0.38];

    for i in 0..rows {
        let cy = rect.top() + (i as f32 + 0.5) * row_h;
        let icon_r = Rect::from_center_size(pos2(rect.left() + 8.0, cy), vec2(14.0, 14.0));
        paint_skeleton_bar(painter, icon_r, rad, cs, now - i as f64 * 0.14);

        let bar_x = rect.left() + 24.0;
        let max_bar = (width - 28.0).max(40.0);
        let bar_w = max_bar * WIDTH_FRACS[i % WIDTH_FRACS.len()];
        let bar_r = Rect::from_min_size(pos2(bar_x, cy - 5.0), vec2(bar_w, 10.0));
        paint_skeleton_bar(painter, bar_r, rad, cs, now - i as f64 * 0.14);
    }
}

/// Structured note/document loading skeleton (heading + 3 prose lines).
pub fn skeleton_document(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, width: f32, animate: bool,
) {
    let now = if animate {
        ui.ctx().request_repaint();
        ui.ctx().input(|i| i.time)
    } else {
        0.35
    };

    let total_h = 84.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, total_h), Sense::hover());
    let painter = ui.painter();
    let rad = el.corner.control_radius(10.0).min(4.0);

    let title_r = Rect::from_min_size(rect.min, vec2((width * 0.48).max(80.0), 16.0));
    paint_skeleton_bar(painter, title_r, rad, cs, now);

    let lines = [(28.0, 0.94), (48.0, 0.86), (68.0, 0.62)];
    for (idx, (dy, frac)) in lines.into_iter().enumerate() {
        let lr = Rect::from_min_size(
            pos2(rect.left(), rect.top() + dy),
            vec2((width * frac).max(60.0), 10.0),
        );
        paint_skeleton_bar(painter, lr, rad, cs, now - (idx as f64 + 1.0) * 0.12);
    }
}

// ---------------------------------------------------------------------------
// 6. Inline callout (banner / notice)
// ---------------------------------------------------------------------------

pub struct CalloutResponse {
    pub action_clicked: bool,
    pub dismissed: bool,
}

/// Inline status notice (storage warning, over cap, offline, confirmation).
pub struct Callout<'a> {
    tone: StatusTone,
    icon: &'a str,
    title: &'a str,
    body: Option<&'a str>,
    action: Option<(&'a str, Id)>,
    dismiss_id: Option<Id>,
}

impl<'a> Callout<'a> {
    pub fn new(tone: StatusTone, title: &'a str) -> Self {
        Self {
            tone,
            icon: tone.icon(),
            title,
            body: None,
            action: None,
            dismiss_id: None,
        }
    }

    pub fn icon(mut self, icon: &'a str) -> Self {
        self.icon = icon;
        self
    }

    pub fn body(mut self, body: &'a str) -> Self {
        self.body = Some(body);
        self
    }

    pub fn action(mut self, label: &'a str, id: Id) -> Self {
        self.action = Some((label, id));
        self
    }

    pub fn dismissible(mut self, id: Id) -> Self {
        self.dismiss_id = Some(id);
        self
    }

    pub fn show(
        self, ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, fb: FeedbackStyle, width: f32,
    ) -> CalloutResponse {
        let el = btn_style.elements;
        let pad_x = 14.0;
        let pad_y = 12.0;
        let radius = el.corner.surface_radius();
        let (fill, border, ground) = match fb.callout {
            CalloutStyle::SoftWash => {
                (self.tone.soft_bg(cs), self.tone.border_subtle(cs), SurfaceGround::Tinted)
            }
            CalloutStyle::AccentRail | CalloutStyle::QuietCard => {
                (el.surface.card_fill(cs), cs.neutral.border_subtle(), SurfaceGround::Chrome)
            }
        };

        let mut action_clicked = false;
        let mut dismissed = false;

        let bg_idx = ui.painter().add(Shape::Noop);
        let resp = egui::Frame::new()
            .fill(fill)
            .stroke(el.surface.stroke(border))
            .corner_radius(radius)
            .inner_margin(egui::Margin::symmetric(pad_x as i8, pad_y as i8))
            .show(ui, |ui| {
                let inner_w = (width - pad_x * 2.0).max(160.0);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);

                // Reserve space for optional trailing action button & dismiss button.
                let action_btn = self.action.map(|(lbl, id)| {
                    let base = Button::secondary(cs, lbl);
                    let b = match self.tone {
                        StatusTone::Danger => base.danger(),
                        _ => base,
                    }
                    .style(btn_style)
                    .ground(ground)
                    .size(ButtonSize::Compact)
                    .id(id);
                    let sz = b.measure_size(ui);
                    (b, sz)
                });
                let action_w = action_btn.as_ref().map(|(_, s)| s.x + 12.0).unwrap_or(0.0);
                let close_w = if self.dismiss_id.is_some() { 26.0 } else { 0.0 };
                let icon_col_w = 24.0;
                let text_w = (inner_w - icon_col_w - action_w - close_w).max(100.0);

                let has_body = self.body.is_some();
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    // Leading semantic icon
                    let (icon_r, _) = ui.allocate_exact_size(vec2(icon_col_w, 20.0), Sense::hover());
                    paint_icon_centered(
                        ui.painter(),
                        pos2(icon_r.left() + 8.0, icon_r.center().y),
                        self.icon,
                        16.0,
                        el.icon_style,
                        self.tone.ink(cs),
                    );

                    // Title + optional body
                    ui.allocate_ui_with_layout(
                        vec2(text_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(text_w);
                            paint_role(
                                ui,
                                cs,
                                TextRole::Ui,
                                Ink::Primary,
                                Some(Weight::Strong),
                                self.title,
                                text_w,
                                2,
                            );
                            if let Some(body) = self.body {
                                vgap(ui, Space::S4);
                                paint_role(
                                    ui,
                                    cs,
                                    TextRole::Caption,
                                    Ink::Secondary,
                                    None,
                                    body,
                                    text_w,
                                    3,
                                );
                            }
                        },
                    );

                    // Trailing action + dismiss (nudge down slightly to center beside 2-line copy)
                    if action_btn.is_some() || self.dismiss_id.is_some() {
                        ui.vertical(|ui| {
                            if has_body {
                                ui.add_space(6.0);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                                if let Some(did) = self.dismiss_id {
                                    let x_btn = Button::ghost(cs, "")
                                        .style(btn_style)
                                        .ground(ground)
                                        .size(ButtonSize::Compact)
                                        .icon(phosphor::X)
                                        .id(did)
                                        .show(ui);
                                    if activated(&x_btn) {
                                        dismissed = true;
                                    }
                                }
                                if let Some((btn, _)) = action_btn {
                                    if activated(&btn.show(ui)) {
                                        action_clicked = true;
                                    }
                                }
                            });
                        });
                    }
                });
            });

        let rect = resp.response.rect;
        ui.painter()
            .set(bg_idx, el.surface.shadow_shape(rect, radius, cs));

        if fb.callout == CalloutStyle::AccentRail {
            let rail = Rect::from_min_max(
                pos2(rect.left() + 1.0, rect.top() + 1.0),
                pos2(rect.left() + 4.0, rect.bottom() - 1.0),
            );
            let cr = CornerRadius {
                nw: (radius - 1.0).max(0.0).round() as u8,
                sw: (radius - 1.0).max(0.0).round() as u8,
                ne: 0,
                se: 0,
            };
            ui.painter().rect_filled(rail, cr, self.tone.solid(cs));
        }

        CalloutResponse { action_clicked, dismissed }
    }
}

// ---------------------------------------------------------------------------
// 7. Empty, Error & Loading state block
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateKind {
    Empty,
    Error,
    Loading,
}

pub struct StateViewResponse {
    pub primary_clicked: bool,
}

/// Calm centered state block for empty panes, zero search results, errors, or loading.
pub struct StateView<'a> {
    kind: StateKind,
    icon: &'a str,
    title: &'a str,
    body: Option<&'a str>,
    action: Option<(&'a str, Id)>,
    min_height: f32,
    animate: bool,
}

impl<'a> StateView<'a> {
    pub fn new(kind: StateKind, icon: &'a str, title: &'a str) -> Self {
        Self { kind, icon, title, body: None, action: None, min_height: 164.0, animate: true }
    }

    pub fn body(mut self, body: &'a str) -> Self {
        self.body = Some(body);
        self
    }

    pub fn action(mut self, label: &'a str, id: Id) -> Self {
        self.action = Some((label, id));
        self
    }

    pub fn min_height(mut self, h: f32) -> Self {
        self.min_height = h;
        self
    }

    pub fn animate(mut self, on: bool) -> Self {
        self.animate = on;
        self
    }

    pub fn show(
        self, ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, width: f32,
    ) -> StateViewResponse {
        let el = btn_style.elements;
        let mut primary_clicked = false;
        let now = if self.kind == StateKind::Loading && self.animate {
            ui.ctx().request_repaint();
            ui.ctx().input(|i| i.time)
        } else {
            0.35
        };

        let tone = match self.kind {
            StateKind::Empty | StateKind::Loading => StatusTone::Neutral,
            StateKind::Error => StatusTone::Danger,
        };

        ui.allocate_ui_with_layout(
            vec2(width, self.min_height),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.set_min_size(vec2(width, self.min_height));
                ui.set_max_width(width);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                let top_pad = if self.action.is_some() { 18.0 } else { 28.0 };
                ui.add_space(top_pad);

                // Mark well
                let well_size = 36.0;
                let (well_r, _) =
                    ui.allocate_exact_size(vec2(well_size, well_size), Sense::hover());
                let well_cr = el.corner.control_radius(well_size).min(10.0);
                ui.painter().rect_filled(
                    well_r,
                    CornerRadius::same(well_cr.round() as u8),
                    tone.tint_bg(cs),
                );
                if self.kind == StateKind::Loading {
                    paint_spinner(
                        ui.painter(),
                        well_r.center(),
                        8.5,
                        now,
                        cs.accent().solid(),
                        cs.neutral.border_subtle(),
                    );
                } else {
                    paint_icon_centered(
                        ui.painter(),
                        well_r.center(),
                        self.icon,
                        18.0,
                        el.icon_style,
                        tone.ink(cs),
                    );
                }

                vgap(ui, Space::S12);
                let text_w = (width - 24.0).max(100.0);

                // Centered title
                let (t_sh, t_m) = prepare_custom(
                    ui.ctx(),
                    self.title,
                    13.5,
                    18.0,
                    Weight::Strong,
                    cs.neutral.text_high(),
                    text_w,
                    2,
                    false,
                    false,
                );
                let (tr, _) = ui.allocate_exact_size(vec2(width, t_m.box_rect.height()), Sense::hover());
                paint_on_baseline(
                    ui.painter(),
                    t_sh,
                    t_m,
                    tr.center().x - t_m.box_rect.width() * 0.5,
                    tr.top() + t_m.ascender_h,
                );

                // Centered caption (wrapped line-by-line so every line centers cleanly)
                if let Some(body) = self.body {
                    vgap(ui, Space::S4);
                    paint_centered_wrapped(
                        ui,
                        body,
                        12.0,
                        16.5,
                        Weight::Regular,
                        cs.neutral.text_low(),
                        width,
                        text_w,
                    );
                }

                if let Some((label, id)) = self.action {
                    vgap(ui, Space::S12);
                    let btn = Button::secondary(cs, label)
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .id(id)
                        .show(ui);
                    if activated(&btn) {
                        primary_clicked = true;
                    }
                    ui.add_space(6.0);
                }
            },
        );

        StateViewResponse { primary_clicked }
    }
}

/// Greedy word-wrap + per-line horizontal centering for short calm state copy.
#[allow(clippy::too_many_arguments)]
fn paint_centered_wrapped(
    ui: &mut Ui, text: &str, size: f32, lh: f32, weight: Weight, color: Color32, col_w: f32,
    max_w: f32,
) {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        let (_, m) =
            prepare_custom(ui.ctx(), &candidate, size, lh, weight, color, max_w * 2.0, 1, false, false);
        if !current.is_empty() && m.box_rect.width() > max_w {
            lines.push(current);
            current = word.to_owned();
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }

    for line_text in lines {
        let (sh, m) =
            prepare_custom(ui.ctx(), &line_text, size, lh, weight, color, max_w, 1, false, false);
        let (r, _) = ui.allocate_exact_size(vec2(col_w, lh), Sense::hover());
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            r.center().x - m.box_rect.width() * 0.5,
            r.center().y + m.ascender_h * 0.5,
        );
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_tone_escalates_at_warn_and_danger_thresholds() {
        assert_eq!(capacity_tone(0.0, ProgressFill::Accent), StatusTone::Accent);
        assert_eq!(capacity_tone(0.79, ProgressFill::Accent), StatusTone::Accent);
        assert_eq!(capacity_tone(0.79, ProgressFill::Neutral), StatusTone::Neutral);
        assert_eq!(capacity_tone(0.80, ProgressFill::Accent), StatusTone::Warning);
        assert_eq!(capacity_tone(0.80, ProgressFill::Neutral), StatusTone::Warning);
        assert_eq!(capacity_tone(0.99, ProgressFill::Neutral), StatusTone::Warning);
        assert_eq!(capacity_tone(1.00, ProgressFill::Accent), StatusTone::Danger);
        assert_eq!(capacity_tone(1.25, ProgressFill::Neutral), StatusTone::Danger);
    }

    #[test]
    fn usage_segment_layout_clamps_to_track_and_skips_empty_slices() {
        let track = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 8.0));
        let segs = [
            UsageSegment {
                fraction: 0.5,
                tone: StatusTone::Accent,
                soft: false,
                label: "Synced",
                value: "15 GB",
            },
            UsageSegment {
                fraction: 0.0,
                tone: StatusTone::Warning,
                soft: false,
                label: "Empty",
                value: "0 B",
            },
            UsageSegment {
                fraction: 0.75,
                tone: StatusTone::Danger,
                soft: false,
                label: "Over",
                value: "22 GB",
            },
        ];

        let rects = layout_usage_segments(track, &segs, 2.0);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].0, 0);
        assert!((rects[0].1.left() - 10.0).abs() < 1e-3);
        assert!((rects[0].1.width() - 100.0).abs() < 1e-3);
        assert_eq!(rects[1].0, 2);
        assert!((rects[1].1.left() - 112.0).abs() < 1e-3);
        assert!((rects[1].1.right() - 210.0).abs() < 1e-3);
    }

    #[test]
    fn feedback_style_deserializes_partial_json_to_defaults() {
        let partial: FeedbackStyle =
            serde_json::from_str(r#"{"callout":"AccentRail"}"#).unwrap();
        assert_eq!(partial.callout, CalloutStyle::AccentRail);
        assert_eq!(partial.badge, BadgeStyle::Tinted);
        assert_eq!(partial.progress_shape, ProgressShape::Hairline);
        assert_eq!(partial.progress_fill, ProgressFill::Accent);
        assert_eq!(partial.loading, LoadingCue::Spinner);
    }
}
