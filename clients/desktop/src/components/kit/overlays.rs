//! Overlays: transient toasts (with hover-pause, countdown hairline, and burst
//! coalescing), tooltips & rich hover cards, the clickable Sync Inspector
//! popover, and modal/sheet frames.
//!
//! Every overlay layer inherits [`SurfaceStyle`](super::elements::SurfaceStyle)
//! elevation and [`CornerStyle`](super::button::CornerStyle) geometry from
//! `Elements`, and never steals keyboard focus unless it is an explicit modal
//! sheet.

use std::collections::VecDeque;
use std::time::Duration;

use egui::{
    Area, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Modifiers, Order, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;
use workspace_rs::widgets::ShapedLabel;

use super::button::{AnimChannel, Button, ButtonSize, ButtonStyle, SurfaceGround, activated};
use super::color::ColorSystem;
pub use super::elements::OverlayBorder;
use super::elements::{DesignElements, RevealStyle, paint_icon_centered};
use super::feedback::{
    Badge, FeedbackStyle, StatusTone, UsageSegment, paint_spinner, paint_status_dot,
    paint_usage_bar, progress_bar, usage_legend,
};
use super::space::{Space, vgap};
use super::surface::hairline;
use super::text::{
    Ink, MeasuredText, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom,
};

// ---------------------------------------------------------------------------
// 1. Style options
// ---------------------------------------------------------------------------

/// How floating toast cards sit over the workspace.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ToastSurface {
    /// Elevated popover surface + hairline border + semantic icon (calm).
    #[default]
    ElevatedCard,
    /// High-contrast inverted pill (dark in Light mode, chalk in Dark mode).
    Inverted,
    /// Subtle semantic step-2 wash + semantic border (strongest color cue).
    Tinted,
}

impl ToastSurface {
    pub const ALL: [Self; 3] = [Self::ElevatedCard, Self::Inverted, Self::Tinted];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ElevatedCard => "Elevated card",
            Self::Inverted => "Inverted HUD",
            Self::Tinted => "Semantic wash",
        }
    }
}

/// Where the floating toast stack anchors inside the window.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ToastPosition {
    /// Centered near the bottom edge (current Lockbook desktop placement).
    #[default]
    BottomCenter,
    /// Bottom-right corner — keeps the bottom writing line clear.
    BottomRight,
}

impl ToastPosition {
    pub const ALL: [Self; 2] = [Self::BottomCenter, Self::BottomRight];

    pub const fn label(self) -> &'static str {
        match self {
            Self::BottomCenter => "Bottom center",
            Self::BottomRight => "Bottom right",
        }
    }
}

/// Visual polarity of compact chrome tooltips.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TooltipSurface {
    /// High-contrast dark pill in Light mode, bright elevated plate in Dark mode.
    #[default]
    Inverted,
    /// Matches popovers and cards with a subtle hairline border.
    Matched,
}

impl TooltipSurface {
    pub const ALL: [Self; 2] = [Self::Inverted, Self::Matched];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Inverted => "Inverted",
            Self::Matched => "Matched card",
        }
    }
}

/// Backdrop scrim density behind modal sheets.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ScrimStyle {
    /// Balanced neutral dim tuned per Light/Dark polarity.
    #[default]
    Dim,
    /// Deeper backdrop lock for high-stakes dialogs.
    Deep,
    /// Whisper-light veil that keeps the underlying workspace legible.
    Quiet,
}

impl ScrimStyle {
    pub const ALL: [Self; 3] = [Self::Dim, Self::Deep, Self::Quiet];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dim => "Balanced dim",
            Self::Deep => "Deep focus",
            Self::Quiet => "Quiet veil",
        }
    }

    pub const fn alpha(self, mode: Mode) -> u8 {
        match (self, mode) {
            (Self::Quiet, Mode::Light) => 18,
            (Self::Quiet, Mode::Dark) => 52,
            (Self::Dim, Mode::Light) => 44,
            (Self::Dim, Mode::Dark) => 112,
            (Self::Deep, Mode::Light) => 78,
            (Self::Deep, Mode::Dark) => 160,
        }
    }

    pub fn color(self, mode: Mode) -> Color32 {
        Color32::from_black_alpha(self.alpha(mode))
    }
}

/// Button placement in a modal sheet's footer.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ModalFooter {
    /// Quiet Cancel left of Primary on the right edge (macOS / current Lockbook).
    #[default]
    RightAligned,
    /// Secondary/helper action on the left; Cancel + Primary on the right.
    Split,
    /// Equal-width buttons spanning the sheet footer (clean for narrow confirms).
    FullWidth,
}

impl ModalFooter {
    pub const ALL: [Self; 3] = [Self::RightAligned, Self::Split, Self::FullWidth];

    pub const fn label(self) -> &'static str {
        match self {
            Self::RightAligned => "Right-aligned",
            Self::Split => "Split helper",
            Self::FullWidth => "Full width",
        }
    }
}

/// Entrance & exit motion for toasts, tooltips, and modal sheets.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum OverlayMotion {
    /// Zero-latency crisp appearance and dismissal (0ms).
    Instant,
    /// Pure opacity fade with zero positional travel (130ms in / 95ms out).
    Fade,
    /// Physical paper feel: fade in while lowering into place (`-dy → 0`, 170ms),
    /// then fade out while lowering further (`0 → +dy`, 120ms).
    #[default]
    #[serde(alias = "Glide")]
    Paper,
    /// Classic upward settle into place (`+dy → 0`, 160ms) and drop out (110ms).
    Lift,
}

impl OverlayMotion {
    pub const ALL: [Self; 4] = [Self::Instant, Self::Fade, Self::Paper, Self::Lift];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant · 0ms",
            Self::Fade => "Fade · 130/95ms",
            Self::Paper => "Paper · 170/120ms",
            Self::Lift => "Lift · 160/110ms",
        }
    }

    pub const fn reveal_style(self) -> RevealStyle {
        match self {
            Self::Instant => RevealStyle::Instant,
            Self::Fade => RevealStyle::Fade,
            Self::Paper => RevealStyle::Paper,
            Self::Lift => RevealStyle::Lift,
        }
    }

    pub const fn duration_secs(self, el: DesignElements) -> f32 {
        self.reveal_style().enter_secs(el)
    }

    pub const fn exit_secs(self, el: DesignElements) -> f32 {
        self.reveal_style().exit_secs(el)
    }

    pub fn enter_sample(self, u: f32, travel_pts: f32) -> (f32, f32) {
        self.reveal_style().enter_sample(u, travel_pts)
    }

    pub fn exit_sample(self, u: f32, travel_pts: f32) -> (f32, f32) {
        self.reveal_style().exit_sample(u, travel_pts)
    }

    pub const fn toast_offset_pts(self) -> f32 {
        match self {
            Self::Paper | Self::Lift => 9.0,
            Self::Instant | Self::Fade => 0.0,
        }
    }

    pub const fn modal_offset_pts(self) -> f32 {
        match self {
            Self::Paper | Self::Lift => 9.0,
            Self::Instant | Self::Fade => 0.0,
        }
    }

    pub const fn tooltip_offset_pts(self) -> f32 {
        match self {
            Self::Paper | Self::Lift => 4.0,
            Self::Instant | Self::Fade => 0.0,
        }
    }
}

/// Hover-intent delay before showing chrome tooltips (subsequent sibling hovers stay warm).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TooltipDelay {
    /// Appears on the first hover frame (0ms).
    Instant,
    /// Waits 350ms on first hover, then switches immediately across sibling icons (300ms warm window).
    #[default]
    Standard,
    /// Patient 600ms pause so tips appear only when you stop to look.
    Patient,
}

impl TooltipDelay {
    pub const ALL: [Self; 3] = [Self::Instant, Self::Standard, Self::Patient];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant · 0ms",
            Self::Standard => "Standard · 350ms",
            Self::Patient => "Patient · 600ms",
        }
    }

    pub const fn delay_secs(self) -> f32 {
        match self {
            Self::Instant => 0.0,
            Self::Standard => 0.35,
            Self::Patient => 0.60,
        }
    }
}

/// Persisted style choices for Overlays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OverlayStyle {
    pub border: OverlayBorder,
    pub toast_surface: ToastSurface,
    pub toast_position: ToastPosition,
    pub tooltip_surface: TooltipSurface,
    pub tooltip_delay: TooltipDelay,
    pub scrim: ScrimStyle,
    pub modal_footer: ModalFooter,
    pub motion: OverlayMotion,
}

// ---------------------------------------------------------------------------
// 2. Toasts & coalescing queue
// ---------------------------------------------------------------------------

pub const TOAST_MAX_VISIBLE: usize = 3;
pub const TOAST_MAX_QUEUE: usize = 8;

/// One toast entry in a live queue or static specimen.
#[derive(Clone, Debug)]
pub struct ToastItem {
    pub id: u64,
    pub tone: StatusTone,
    pub title: String,
    pub detail: Option<String>,
    pub action_label: Option<String>,
    /// Key used to coalesce rapid burst events into one counted toast.
    pub coalesce_key: Option<String>,
    pub count: usize,
    pub duration_secs: f32,
    pub elapsed_secs: f32,
    pub show_countdown: bool,
}

impl ToastItem {
    pub fn new(tone: StatusTone, title: impl Into<String>) -> Self {
        Self {
            id: 0,
            tone,
            title: title.into(),
            detail: None,
            action_label: None,
            coalesce_key: None,
            count: 1,
            duration_secs: 4.5,
            elapsed_secs: 0.0,
            show_countdown: false,
        }
    }

    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }

    pub fn action(mut self, label: impl Into<String>) -> Self {
        self.action_label = Some(label.into());
        self
    }

    pub fn coalesce(mut self, key: impl Into<String>) -> Self {
        self.coalesce_key = Some(key.into());
        self
    }

    pub fn countdown(mut self, secs: f32) -> Self {
        self.duration_secs = secs;
        self.show_countdown = true;
        self
    }

    pub fn remaining_frac(&self) -> f32 {
        if self.duration_secs <= 0.0 {
            return 0.0;
        }
        (1.0 - self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0)
    }
}

/// A toast currently playing its exit animation before leaving the screen.
#[derive(Clone, Debug)]
pub struct ExitingToast {
    pub item: ToastItem,
    pub base_y: f32,
    pub started_at: f64,
}

/// Non-focusable toast queue with burst coalescing, hover-pause timers, and exit animations.
#[derive(Clone, Debug, Default)]
pub struct ToastQueue {
    next_id: u64,
    pub items: VecDeque<ToastItem>,
    pub exiting: Vec<ExitingToast>,
    pub last_event: Option<String>,
}

impl ToastQueue {
    pub fn push(&mut self, mut item: ToastItem) -> u64 {
        if let Some(key) = &item.coalesce_key {
            if let Some(existing) = self
                .items
                .iter_mut()
                .find(|t| t.coalesce_key.as_deref() == Some(key.as_str()))
            {
                existing.count += item.count.max(1);
                existing.elapsed_secs = 0.0;
                existing.title = item.title;
                if item.detail.is_some() {
                    existing.detail = item.detail;
                }
                return existing.id;
            }
        }
        self.next_id += 1;
        item.id = self.next_id;
        if self.items.len() >= TOAST_MAX_QUEUE {
            self.items.pop_front();
        }
        let id = item.id;
        self.items.push_back(item);
        id
    }

    /// Advance timers for every non-hovered visible toast and return expired ones.
    pub fn drain_expired(&mut self, dt_secs: f32, hovered_id: Option<u64>) -> Vec<ToastItem> {
        let dt = dt_secs.clamp(0.0, 0.25);
        for item in self.items.iter_mut().take(TOAST_MAX_VISIBLE) {
            if hovered_id != Some(item.id) {
                item.elapsed_secs += dt;
            }
        }
        let mut expired = Vec::new();
        let mut kept = VecDeque::with_capacity(self.items.len());
        while let Some(item) = self.items.pop_front() {
            if item.elapsed_secs < item.duration_secs {
                kept.push_back(item);
            } else {
                expired.push(item);
            }
        }
        self.items = kept;
        expired
    }

    /// Advance timers for every non-hovered visible toast and retire expired ones.
    pub fn tick(&mut self, dt_secs: f32, hovered_id: Option<u64>) {
        let _ = self.drain_expired(dt_secs, hovered_id);
    }

    pub fn dismiss(&mut self, id: u64) -> Option<ToastItem> {
        let pos = self.items.iter().position(|t| t.id == id)?;
        self.items.remove(pos)
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.exiting.clear();
    }
}

pub struct ToastCardResponse {
    pub action_clicked: bool,
    pub dismissed: bool,
    pub hovered: bool,
}

/// Paint one toast card (usable both inline as a specimen and inside a floating stack).
#[allow(clippy::too_many_arguments)]
pub fn paint_toast_card(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle, item: &ToastItem,
    width: f32, id_salt: Id,
) -> ToastCardResponse {
    paint_toast_card_alpha(ui, cs, btn_style, ov, item, width, id_salt, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn paint_toast_card_alpha(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle, item: &ToastItem,
    width: f32, id_salt: Id, alpha: f32,
) -> ToastCardResponse {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha < 0.999 {
        ui.multiply_opacity(alpha);
    }
    let el = btn_style.elements;
    let radius = el.corner.surface_radius();
    let pad_x = 12.0;
    let pad_y = 10.0;

    let inverted = ov.toast_surface == ToastSurface::Inverted;
    let (fill, stroke, title_ink, detail_ink, icon_ink, badge_bg, badge_ink) =
        match ov.toast_surface {
            ToastSurface::ElevatedCard => (
                el.surface.card_fill(cs),
                ov.border.stroke(el.surface, cs.neutral.border()),
                cs.neutral.text_high(),
                cs.neutral.text_low(),
                item.tone.ink(cs),
                item.tone.tint_bg(cs),
                item.tone.ink(cs),
            ),
            ToastSurface::Inverted => {
                // High-contrast HUD polarity flip
                let (bg, fg, sub) = match cs.mode {
                    Mode::Light => (
                        Color32::from_rgb(24, 25, 29),
                        Color32::from_rgb(246, 247, 249),
                        Color32::from_rgb(174, 179, 190),
                    ),
                    Mode::Dark => (
                        Color32::from_rgb(242, 244, 247),
                        Color32::from_rgb(18, 20, 24),
                        Color32::from_rgb(88, 94, 106),
                    ),
                };
                let ic = match item.tone {
                    StatusTone::Neutral => fg,
                    _ => item.tone.solid(cs),
                };
                (
                    bg,
                    ov.border.stroke(el.surface, fg.gamma_multiply(0.14)),
                    fg,
                    sub,
                    ic,
                    fg.gamma_multiply(0.14),
                    fg,
                )
            }
            ToastSurface::Tinted => (
                item.tone.soft_bg(cs),
                ov.border.stroke(el.surface, item.tone.border_subtle(cs)),
                cs.neutral.text_high(),
                cs.neutral.text_low(),
                item.tone.ink(cs),
                item.tone.tint_bg(cs),
                item.tone.ink(cs),
            ),
        };
    let (title_ink, detail_ink, icon_ink, badge_ink) = if alpha < 0.999 {
        (
            title_ink.gamma_multiply(alpha),
            detail_ink.gamma_multiply(alpha),
            icon_ink.gamma_multiply(alpha),
            badge_ink.gamma_multiply(alpha),
        )
    } else {
        (title_ink, detail_ink, icon_ink, badge_ink)
    };

    let mut action_clicked = false;
    let mut dismissed = false;

    let bg_idx = ui.painter().add(Shape::Noop);
    let frame_resp = Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(radius.round() as u8))
        .inner_margin(egui::Margin::symmetric(pad_x as i8, pad_y as i8))
        .show(ui, |ui| {
            let w_in = (width - pad_x * 2.0).max(160.0);
            ui.set_width(w_in);
            ui.set_max_width(w_in);

            let has_action = item.action_label.is_some();
            let action_w = if let Some(lbl) = &item.action_label {
                let (_, m) = prepare_custom(
                    ui.ctx(),
                    lbl,
                    13.0,
                    18.0,
                    Weight::Strong,
                    title_ink,
                    100.0,
                    1,
                    false,
                    false,
                );
                m.box_rect.width() + 24.0
            } else {
                0.0
            };
            let count_w = if item.count > 1 { 34.0 } else { 0.0 };
            let close_w = 22.0;
            let icon_w = 22.0;
            let text_w = (w_in - icon_w - count_w - action_w - close_w - 8.0).max(80.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);

                // Semantic icon
                let (ir, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                paint_icon_centered(
                    ui.painter(),
                    ir.center(),
                    item.tone.icon(),
                    16.5,
                    el.icon_style,
                    icon_ink,
                );

                // Title + optional quiet detail
                ui.allocate_ui_with_layout(
                    vec2(text_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(text_w);
                        let (t_sh, t_m) = prepare_custom(
                            ui.ctx(),
                            &item.title,
                            13.5,
                            18.0,
                            Weight::Strong,
                            title_ink,
                            text_w,
                            1,
                            false,
                            false,
                        );
                        let (tr, _) =
                            ui.allocate_exact_size(vec2(text_w, t_m.box_rect.height()), Sense::hover());
                        paint_on_baseline(ui.painter(), t_sh, t_m, tr.left(), tr.top() + t_m.ascender_h);

                        if let Some(detail) = &item.detail {
                            ui.add_space(2.0);
                            let (d_sh, d_m) = prepare_custom(
                                ui.ctx(),
                                detail,
                                TextRole::Caption.size(),
                                TextRole::Caption.line_height(),
                                Weight::Regular,
                                detail_ink,
                                text_w,
                                2,
                                false,
                                false,
                            );
                            let (dr, _) = ui.allocate_exact_size(
                                vec2(text_w, d_m.box_rect.height()),
                                Sense::hover(),
                            );
                            paint_on_baseline(
                                ui.painter(),
                                d_sh,
                                d_m,
                                dr.left(),
                                dr.top() + d_m.ascender_h,
                            );
                        }
                    },
                );

                // Right cluster: coalesced count + action button + dismiss X
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);

                    // Dismiss X (24pt desktop hit floor)
                    let (xr, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                    let x_resp = ui.interact(xr, id_salt.with("close"), Sense::click());
                    if x_resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().rect_filled(xr, 4.0, title_ink.gamma_multiply(0.10));
                    }
                    paint_icon_centered(
                        ui.painter(),
                        xr.center(),
                        phosphor::X,
                        13.0,
                        el.icon_style,
                        if x_resp.hovered() { title_ink } else { detail_ink },
                    );
                    if x_resp.clicked() {
                        dismissed = true;
                    }

                    // Optional action button (Undo / Retry / Show)
                    if let Some(lbl) = &item.action_label {
                        if inverted {
                            let (a_sh, a_m) = prepare_custom(
                                ui.ctx(),
                                lbl,
                                13.0,
                                18.0,
                                Weight::Strong,
                                title_ink,
                                96.0,
                                1,
                                false,
                                false,
                            );
                            let bw = (a_m.box_rect.width() + 16.0).ceil();
                            let (br, _) = ui.allocate_exact_size(vec2(bw, 24.0), Sense::hover());
                            let resp = ui.interact(br, id_salt.with("act"), Sense::click());
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let act_bg = if resp.hovered() {
                                title_ink.gamma_multiply(0.22)
                            } else {
                                title_ink.gamma_multiply(0.14)
                            };
                            ui.painter().rect_filled(
                                br,
                                CornerRadius::same(el.corner.control_radius(24.0).round() as u8),
                                act_bg,
                            );
                            paint_on_baseline(
                                ui.painter(),
                                a_sh,
                                a_m,
                                br.center().x - a_m.box_rect.width() * 0.5,
                                br.center().y + a_m.ascender_h * 0.5,
                            );
                            if resp.clicked() {
                                action_clicked = true;
                            }
                        } else {
                            let b = Button::secondary(cs, lbl)
                                .style(btn_style)
                                .ground(SurfaceGround::Chrome)
                                .size(ButtonSize::Compact)
                                .id(id_salt.with("act"))
                                .show(ui);
                            if activated(&b) {
                                action_clicked = true;
                            }
                        }
                    }

                    // Coalesced count pill (e.g. ×4)
                    if item.count > 1 {
                        let txt = format!("×{}", item.count);
                        let (c_sh, c_m) = prepare_custom(
                            ui.ctx(),
                            &txt,
                            TextRole::Kicker.size(),
                            TextRole::Kicker.line_height(),
                            Weight::Strong,
                            badge_ink,
                            40.0,
                            1,
                            true,
                            false,
                        );
                        let cw = (c_m.box_rect.width() + 12.0).ceil();
                        let (cr_rect, _) = ui.allocate_exact_size(vec2(cw, 18.0), Sense::hover());
                        ui.painter().rect_filled(cr_rect, CornerRadius::same(9), badge_bg);
                        paint_on_baseline(
                            ui.painter(),
                            c_sh,
                            c_m,
                            cr_rect.center().x - c_m.box_rect.width() * 0.5,
                            cr_rect.center().y + c_m.ascender_h * 0.5,
                        );
                    }

                    let _ = has_action;
                });
            });
        });

    let rect = frame_resp.response.rect;
    ui.painter()
        .set(bg_idx, el.surface.overlay_shadow_shape(rect, radius, cs));

    // Optional quiet 2pt countdown hairline along the bottom edge (for Undo toasts)
    if item.show_countdown {
        let frac = item.remaining_frac();
        if frac > 0.01 {
            let bar_r = Rect::from_min_max(
                pos2(rect.left() + 2.0, rect.bottom() - 2.5),
                pos2(rect.left() + 2.0 + (rect.width() - 4.0) * frac, rect.bottom() - 0.5),
            );
            let bar_col = if inverted {
                title_ink.gamma_multiply(0.45)
            } else {
                item.tone.solid(cs).gamma_multiply(0.65)
            };
            ui.painter()
                .with_clip_rect(rect)
                .rect_filled(bar_r, 1.0, bar_col);
        }
    }

    let hovered = ui.rect_contains_pointer(rect);
    ToastCardResponse { action_clicked, dismissed, hovered }
}

#[derive(Clone, Copy, Debug, Default)]
struct ToastSlotAnim {
    started_at: f64,
    y: AnimChannel,
    initialized: bool,
}

/// Render the live floating toast stack in the window without stealing focus.
pub fn show_floating_toasts(
    ctx: &egui::Context, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle,
    queue: &mut ToastQueue,
) {
    if queue.items.is_empty() && queue.exiting.is_empty() {
        return;
    }
    let el = btn_style.elements;
    let now = ctx.input(|i| i.time);
    let dt = ctx.input(|i| i.unstable_dt).min(0.1);
    let screen = ctx.content_rect();
    let toast_w = 352.0_f32.min(screen.width() - 32.0);
    let margin = 20.0;
    let gap = 8.0;
    let enter_dur = ov.motion.duration_secs(el);
    let exit_dur = ov.motion.exit_secs(el);
    let travel = ov.motion.toast_offset_pts();

    let visible: Vec<ToastItem> = queue
        .items
        .iter()
        .rev()
        .take(TOAST_MAX_VISIBLE)
        .cloned()
        .collect();

    let mut hovered_id = None;
    let mut to_dismiss: Vec<(u64, f32)> = Vec::new();
    let mut action_fired: Option<(u64, f32, String)> = None;
    let mut last_y_by_id: Vec<(u64, f32)> = Vec::with_capacity(visible.len());

    let x = match ov.toast_position {
        ToastPosition::BottomCenter => screen.center().x - toast_w * 0.5,
        ToastPosition::BottomRight => screen.right() - margin - toast_w,
    };

    // Paint exiting toasts behind active ones as they fade out & lower further
    let mut still_exiting = Vec::with_capacity(queue.exiting.len());
    for ex in queue.exiting.drain(..) {
        if exit_dur <= 0.001 {
            continue;
        }
        let u = ((now - ex.started_at) as f32 / exit_dur).clamp(0.0, 1.0);
        if u >= 1.0 {
            continue;
        }
        let (alpha, dy) = ov.motion.exit_sample(u, travel + 2.0);
        let id = Id::unique(("design_lab_live_toast_exit", ex.item.id));
        Area::new(id)
            .order(Order::Foreground)
            .interactable(false)
            .fade_in(false)
            .fixed_pos(pos2(x, ex.base_y + dy))
            .show(ctx, |ui| {
                paint_toast_card_alpha(ui, cs, btn_style, ov, &ex.item, toast_w, id, alpha);
            });
        still_exiting.push(ex);
    }
    queue.exiting = still_exiting;

    // Paint bottom-up from the bottom margin with smooth entrance & stack reflow
    let mut bottom_y = screen.bottom() - margin;
    for item in &visible {
        let est_h = if item.detail.is_some() { 58.0 } else { 42.0 };
        let target_y = (bottom_y - est_h).max(screen.top() + margin);
        let id = Id::unique(("design_lab_live_toast", item.id));
        let anim_key = id.with("slot_anim");
        let mut slot = ctx.data(|d| d.get_temp::<ToastSlotAnim>(anim_key)).unwrap_or_default();
        if !slot.initialized {
            slot.initialized = true;
            slot.started_at = now;
            slot.y.snap(target_y, now);
        }
        let u = if enter_dur <= 0.001 {
            1.0
        } else {
            ((now - slot.started_at) as f32 / enter_dur).clamp(0.0, 1.0)
        };
        let (alpha, slide_dy) = ov.motion.enter_sample(u, travel);
        let (cur_y, _) = slot.y.step(target_y, now, enter_dur);
        ctx.data_mut(|d| d.insert_temp(anim_key, slot));
        last_y_by_id.push((item.id, cur_y));

        let out = Area::new(id)
            .order(Order::Foreground)
            .interactable(true)
            .fade_in(false)
            .fixed_pos(pos2(x, cur_y + slide_dy))
            .show(ctx, |ui| {
                paint_toast_card_alpha(ui, cs, btn_style, ov, item, toast_w, id, alpha)
            });
        if out.inner.hovered {
            hovered_id = Some(item.id);
        }
        if out.inner.dismissed {
            to_dismiss.push((item.id, cur_y));
        }
        if out.inner.action_clicked {
            let act = item.action_label.clone().unwrap_or_else(|| "Action".into());
            action_fired = Some((item.id, cur_y, format!("{act} → \"{}\"", item.title)));
        }
        bottom_y = target_y - gap;
    }

    let push_exit = |exiting: &mut Vec<ExitingToast>, item: ToastItem, base_y: f32| {
        if exit_dur > 0.001 {
            exiting.push(ExitingToast { item, base_y, started_at: now });
        }
    };

    if let Some((id, y, msg)) = action_fired {
        queue.last_event = Some(msg);
        if let Some(item) = queue.dismiss(id) {
            push_exit(&mut queue.exiting, item, y);
        }
    }
    for (id, y) in to_dismiss {
        if let Some(item) = queue.dismiss(id) {
            push_exit(&mut queue.exiting, item, y);
        }
    }
    for expired in queue.drain_expired(dt, hovered_id) {
        let base_y = last_y_by_id
            .iter()
            .find(|(id, _)| *id == expired.id)
            .map(|(_, y)| *y)
            .unwrap_or(screen.bottom() - margin - 48.0);
        push_exit(&mut queue.exiting, expired, base_y);
    }
    if !queue.items.is_empty() || !queue.exiting.is_empty() {
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------------------
// 3. Tooltips & Rich Hover Cards
// ---------------------------------------------------------------------------

/// Paint a compact 1-line chrome tooltip with optional keyboard shortcut cap.
pub fn paint_tooltip_inline(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, ov: OverlayStyle, text: &str,
    shortcut: Option<&str>,
) -> Rect {
    paint_tooltip_inline_alpha(ui, cs, el, ov, text, shortcut, 1.0, TOOLTIP_INLINE_ROOM)
}

const TOOLTIP_PAD_X: f32 = 9.0;
const TOOLTIP_PAD_Y: f32 = 6.0;
const TOOLTIP_MAX_LINES: usize = 8;
/// The room a tooltip drawn in place, outside any window's bounds, shapes
/// to. A floating one has its window's width, and is cut only at its edge.
const TOOLTIP_INLINE_ROOM: f32 = 640.0;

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

struct TooltipShape {
    lines: Vec<(ShapedLabel, MeasuredText)>,
    kbd: Option<(ShapedLabel, MeasuredText)>,
    /// The whole tooltip's width and height.
    w: f32,
    h: f32,
    line_h: f32,
}

/// A tooltip's text (single- or multi-line) and shortcut cap, shaped to fit `room` points across.
fn shape_tooltip(
    ctx: &egui::Context, text: &str, shortcut: Option<&str>, ink: Color32, kbd_ink: Color32,
    room: f32,
) -> TooltipShape {
    let kbd = shortcut.map(|s| {
        prepare_custom(
            ctx,
            s,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            kbd_ink,
            140.0,
            1,
            true,
            false,
        )
    });
    let kbd_w = kbd
        .as_ref()
        .map(|(_, m)| 8.0 + m.box_rect.width() + 10.0)
        .unwrap_or(0.0);
    let line_h = TextRole::Caption.line_height();
    let raw_lines: Vec<&str> = if text.contains('\n') {
        text.lines().take(TOOLTIP_MAX_LINES).collect()
    } else {
        vec![text]
    };
    let line_count = raw_lines.len().max(1);
    let mut lines = Vec::with_capacity(line_count);
    let mut max_line_w = 0.0_f32;
    for (idx, line) in raw_lines.into_iter().enumerate() {
        let row_kbd_w = if idx == 0 { kbd_w } else { 0.0 };
        let text_room = (room - TOOLTIP_PAD_X * 2.0 - row_kbd_w).max(48.0);
        let shaped = prepare_custom(
            ctx,
            line,
            TextRole::Caption.size(),
            line_h,
            Weight::Regular,
            ink,
            text_room,
            1,
            false,
            false,
        );
        max_line_w = max_line_w.max(shaped.1.box_rect.width() + row_kbd_w);
        lines.push(shaped);
    }
    let w = (TOOLTIP_PAD_X * 2.0 + max_line_w).ceil();
    let h = if lines.len() <= 1 {
        28.0
    } else {
        (TOOLTIP_PAD_Y * 2.0 + lines.len() as f32 * line_h).ceil().max(28.0)
    };
    TooltipShape { lines, kbd, w, h, line_h }
}

fn paint_tooltip_inline_alpha(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, ov: OverlayStyle, text: &str,
    shortcut: Option<&str>, alpha: f32, room: f32,
) -> Rect {
    let alpha = alpha.clamp(0.0, 1.0);
    let (fill, stroke, ink, kbd_bg, kbd_ink) = match ov.tooltip_surface {
        TooltipSurface::Inverted => match cs.mode {
            Mode::Light => {
                let fg = Color32::from_rgb(246, 247, 249);
                (
                    Color32::from_rgb(24, 25, 29),
                    ov.border.stroke(el.surface, fg.gamma_multiply(0.14)),
                    fg,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                    Color32::from_rgb(212, 216, 224),
                )
            }
            Mode::Dark => {
                let fg = Color32::from_rgb(18, 20, 24);
                (
                    Color32::from_rgb(240, 242, 246),
                    ov.border.stroke(el.surface, fg.gamma_multiply(0.14)),
                    fg,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 22),
                    Color32::from_rgb(70, 76, 86),
                )
            }
        },
        TooltipSurface::Matched => (
            el.surface.card_fill(cs),
            ov.border.stroke(el.surface, cs.neutral.border()),
            cs.neutral.text_high(),
            cs.neutral.ui_bg(),
            cs.neutral.text_low(),
        ),
    };
    let fill = fill.gamma_multiply(alpha);
    let stroke = Stroke::new(stroke.width, stroke.color.gamma_multiply(alpha));
    let ink = ink.gamma_multiply(alpha);
    let kbd_bg = kbd_bg.gamma_multiply(alpha);
    let kbd_ink = kbd_ink.gamma_multiply(alpha);

    let TooltipShape { lines, kbd, w, h, line_h } =
        shape_tooltip(ui.ctx(), text, shortcut, ink, kbd_ink, room);
    let pad_x = TOOLTIP_PAD_X;
    let rad = el.corner.control_radius(28.0).min(7.0);

    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let painter = ui.painter();
    if alpha > 0.25 {
        painter.add(el.surface.overlay_shadow_shape(rect, rad, cs));
    }
    painter.rect_filled(rect, CornerRadius::same(rad.round() as u8), fill);
    if stroke != Stroke::NONE {
        painter.rect_stroke(
            rect,
            CornerRadius::same(rad.round() as u8),
            stroke,
            StrokeKind::Inside,
        );
    }

    let is_multi = lines.len() > 1;
    let first_line_cy = if is_multi {
        rect.top() + TOOLTIP_PAD_Y + line_h * 0.5
    } else {
        rect.center().y
    };
    let mut first_line_w = 0.0_f32;
    for (idx, (t_sh, t_m)) in lines.into_iter().enumerate() {
        if idx == 0 {
            first_line_w = t_m.box_rect.width();
        }
        let row_cy = if is_multi {
            rect.top() + TOOLTIP_PAD_Y + (idx as f32 + 0.5) * line_h
        } else {
            rect.center().y
        };
        paint_on_baseline(painter, t_sh, t_m, rect.left() + pad_x, row_cy + t_m.ascender_h * 0.5);
    }

    if let Some((k_sh, k_m)) = kbd {
        let kx = rect.left() + pad_x + first_line_w + 8.0;
        let kw = (k_m.box_rect.width() + 10.0).ceil();
        let kr = Rect::from_center_size(pos2(kx + kw * 0.5, first_line_cy), vec2(kw, 18.0));
        painter.rect_filled(kr, CornerRadius::same(4), kbd_bg);
        paint_on_baseline(
            painter,
            k_sh,
            k_m,
            kr.center().x - k_m.box_rect.width() * 0.5,
            kr.center().y + k_m.ascender_h * 0.5,
        );
    }

    rect
}

#[derive(Clone, Copy, Debug, Default)]
struct TooltipGate {
    active_id: Option<Id>,
    hover_since: f64,
    warm_until: f64,
    last_pass: u64,
    enter: AnimChannel,
    was_shown: bool,
}

const TOOLTIP_WARM_WINDOW_SECS: f64 = 0.30;

/// Show a floating chrome tooltip anchored above `host` while hovered, honoring
/// `ov.tooltip_delay` (with a warm sibling-switch window) and `ov.motion`.
#[allow(clippy::too_many_arguments)]
pub fn show_floating_tooltip(
    ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, ov: OverlayStyle, host: Rect,
    id: Id, text: &str, shortcut: Option<&str>,
) {
    show_floating_tooltip_placed(
        ctx,
        cs,
        el,
        ov,
        host,
        id,
        text,
        shortcut,
        TooltipPlacement::AutoVertical,
    );
}

/// Show a floating chrome tooltip anchored below `host` (flipping above only if
/// there is no room below), honoring `ov.tooltip_delay` and `ov.motion`.
#[allow(clippy::too_many_arguments)]
pub fn show_floating_tooltip_below(
    ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, ov: OverlayStyle, host: Rect,
    id: Id, text: &str, shortcut: Option<&str>,
) {
    show_floating_tooltip_placed(
        ctx,
        cs,
        el,
        ov,
        host,
        id,
        text,
        shortcut,
        TooltipPlacement::PreferBelow,
    );
}

/// Show a floating chrome tooltip with explicit [`TooltipPlacement`].
#[allow(clippy::too_many_arguments)]
pub fn show_floating_tooltip_placed(
    ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, ov: OverlayStyle, host: Rect,
    id: Id, text: &str, shortcut: Option<&str>, placement: TooltipPlacement,
) {
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let delay = ov.tooltip_delay.delay_secs();
    let gate_id = Id::unique("design_lab_tooltip_gate");
    let mut gate = ctx.data(|d| d.get_temp::<TooltipGate>(gate_id)).unwrap_or_default();

    let fresh_host = gate.active_id != Some(id) || pass.saturating_sub(gate.last_pass) > 2;
    if fresh_host {
        let warm = now <= gate.warm_until;
        gate.active_id = Some(id);
        gate.hover_since = if warm || delay <= 0.001 { now - delay as f64 } else { now };
        gate.was_shown = false;
    }
    gate.last_pass = pass;

    let elapsed = (now - gate.hover_since) as f32;
    if elapsed < delay {
        let wait = (delay - elapsed).max(0.016) as f64;
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        ctx.data_mut(|d| d.insert_temp(gate_id, gate));
        return;
    }

    gate.warm_until = now + TOOLTIP_WARM_WINDOW_SECS;
    let dur = ov.motion.duration_secs(el);
    if !gate.was_shown {
        gate.was_shown = true;
        gate.enter.snap(if dur > 0.001 { 0.0 } else { 1.0 }, now);
    }
    let (enter_t, moving) = gate.enter.step(1.0, now, dur);
    ctx.data_mut(|d| d.insert_temp(gate_id, gate));
    if moving {
        ctx.request_repaint();
    }

    let (alpha, dy) = if dur <= 0.001 {
        (1.0, 0.0)
    } else {
        // `enter_t` is already quartic-eased; apply directional sign cleanly
        let dy = match ov.motion {
            OverlayMotion::Paper => -(1.0 - enter_t) * ov.motion.tooltip_offset_pts(),
            OverlayMotion::Lift => (1.0 - enter_t) * ov.motion.tooltip_offset_pts(),
            OverlayMotion::Fade | OverlayMotion::Instant => 0.0,
        };
        (enter_t, dy)
    };
    // Placed by the size it will draw at, and cut only where the window is
    // narrower than what it says.
    let screen = ctx.content_rect();
    let room = (screen.width() - 16.0).max(64.0);
    let shape = shape_tooltip(ctx, text, shortcut, Color32::PLACEHOLDER, Color32::PLACEHOLDER, room);
    let (w, h) = (shape.w, shape.h);
    let (x, y) = match placement {
        TooltipPlacement::AutoVertical => {
            let x = (host.center().x - w * 0.5)
                .min(screen.right() - w - 8.0)
                .max(screen.left() + 8.0);
            // Flip below `host` when there isn't room above (e.g. titlebar buttons).
            let y = if host.top() - (h + 8.0) >= screen.top() + 4.0 {
                host.top() - h - 6.0 + dy
            } else {
                (host.bottom() + 6.0 - dy).min((screen.bottom() - h - 4.0).max(screen.top() + 4.0))
            };
            (x, y)
        }
        TooltipPlacement::PreferBelow => {
            let x = (host.center().x - w * 0.5)
                .min(screen.right() - w - 8.0)
                .max(screen.left() + 8.0);
            let y = if host.bottom() + (h + 8.0) <= screen.bottom() - 4.0 {
                host.bottom() + 6.0 - dy
            } else {
                (host.top() - h - 6.0 + dy).max(screen.top() + 4.0)
            };
            (x, y)
        }
        TooltipPlacement::Right => {
            let dx = if dur <= 0.001 {
                0.0
            } else {
                match ov.motion {
                    OverlayMotion::Paper | OverlayMotion::Lift => {
                        -(1.0 - enter_t) * ov.motion.tooltip_offset_pts()
                    }
                    OverlayMotion::Fade | OverlayMotion::Instant => 0.0,
                }
            };
            let right_x = host.right() + 8.0;
            let x = if right_x + w <= screen.right() - 8.0 {
                right_x + dx
            } else {
                (host.left() - w - 8.0 - dx).max(screen.left() + 8.0)
            };
            let y = (host.center().y - h * 0.5)
                .clamp(screen.top() + 4.0, (screen.bottom() - h - 4.0).max(screen.top() + 4.0));
            (x, y)
        }
    };
    // Always salt the Area id so passing a widget's `resp.id` never collides
    // with the widget itself in egui's `WidgetRects` / `Ui::new`.
    Area::new(id.with("ds_floating_tooltip_area"))
        .order(Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            paint_tooltip_inline_alpha(ui, cs, el, ov, text, shortcut, alpha, room);
        });
}

// ---------------------------------------------------------------------------
// 4. Sync Inspector Popover (Lockbook's real sync & recovery hub)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncInspectorMode {
    Healthy,
    Syncing,
    Offline,
    OutOfSpaceOwn,
    OutOfSpaceShared,
    Error,
    UpdateRequired,
}

impl SyncInspectorMode {
    pub const ALL: [Self; 7] = [
        Self::Healthy,
        Self::Syncing,
        Self::Offline,
        Self::OutOfSpaceOwn,
        Self::OutOfSpaceShared,
        Self::Error,
        Self::UpdateRequired,
    ];

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Healthy => "Synced",
            Self::Syncing => "Uploading",
            Self::Offline => "Offline",
            Self::OutOfSpaceOwn => "My cap",
            Self::OutOfSpaceShared => "Shared cap",
            Self::Error => "Error",
            Self::UpdateRequired => "Update",
        }
    }
}

pub struct SyncInspectorResponse {
    pub clicked_action: Option<&'static str>,
}

/// Structured Sync & Vault Inspector popover — answers "is my work safe?",
/// "what's in flight or stuck?", and "what's my next step?" in one calm panel.
#[allow(clippy::too_many_arguments)]
pub fn show_sync_inspector(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, fb: FeedbackStyle,
    mode: SyncInspectorMode, show_diag: &mut bool, width: f32,
) -> SyncInspectorResponse {
    let el = btn_style.elements;
    let radius = el.corner.surface_radius();
    let pad = 14.0;
    let now = ui.ctx().input(|i| i.time);
    let insp_rect_id = ui.make_persistent_id("sync_inspector_hover_rect");
    let insp_hovered = ui
        .ctx()
        .data(|d| d.get_temp::<Rect>(insp_rect_id))
        .is_some_and(|r| ui.rect_contains_pointer(r));
    let mut clicked_action: Option<&'static str> = None;

    let bg_idx = ui.painter().add(Shape::Noop);
    let resp = Frame::new()
        .fill(el.surface.card_fill(cs))
        .stroke(el.overlay_stroke(cs))
        .corner_radius(CornerRadius::same(radius.round() as u8))
        .inner_margin(egui::Margin::same(pad as i8))
        .show(ui, |ui| {
            let w_in = (width - pad * 2.0).max(220.0);
            ui.set_width(w_in);
            ui.set_max_width(w_in);

            let (tone, headline, durability, primary_cta) = match mode {
                SyncInspectorMode::Healthy => (
                    StatusTone::Success,
                    "Up to date",
                    "All changes encrypted & synced · 2m ago",
                    "Sync now",
                ),
                SyncInspectorMode::Syncing => (
                    StatusTone::Accent,
                    "Syncing 3 files…",
                    "Saved locally · uploading encrypted chunks",
                    "Hide",
                ),
                SyncInspectorMode::Offline => (
                    StatusTone::Neutral,
                    "Working offline",
                    "Saved on this device · 3 changes waiting",
                    "Retry now",
                ),
                SyncInspectorMode::OutOfSpaceOwn => (
                    StatusTone::Danger,
                    "Sync paused — over data cap",
                    "Edits still save locally · free 2.4 GB or upgrade",
                    "Upgrade plan",
                ),
                SyncInspectorMode::OutOfSpaceShared => (
                    StatusTone::Warning,
                    "A shared folder is full",
                    "Your own storage has room (18.4 / 30 GB)",
                    "Inspect shared",
                ),
                SyncInspectorMode::Error => (
                    StatusTone::Danger,
                    "Couldn't reach Lockbook",
                    "Edits are saved on this device and safe",
                    "Retry sync",
                ),
                SyncInspectorMode::UpdateRequired => (
                    StatusTone::Danger,
                    "Update required to sync",
                    "Local edits stay safe until you update",
                    "Update Lockbook",
                ),
            };

            // Header row: status mark + title + durability reassurance
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                let (mr, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                if mode == SyncInspectorMode::Syncing {
                    let spin_t = if insp_hovered {
                        ui.ctx().request_repaint();
                        now
                    } else {
                        0.35
                    };
                    paint_spinner(
                        ui.painter(),
                        mr.center(),
                        6.5,
                        spin_t,
                        cs.accent().solid(),
                        cs.neutral.border_subtle(),
                    );
                } else {
                    paint_status_dot(
                        ui.painter(),
                        mr.center(),
                        4.0,
                        cs,
                        tone,
                        mode == SyncInspectorMode::Error || mode == SyncInspectorMode::OutOfSpaceOwn,
                        None,
                    );
                }
                ui.vertical(|ui| {
                    let tw = (w_in - 26.0).max(120.0);
                    ui.set_width(tw);
                    paint_role(ui, cs, TextRole::Ui, Ink::Primary, Some(Weight::Strong), headline, tw, 1);
                    ui.add_space(2.0);
                    paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, durability, tw, 2);
                });
            });

            vgap(ui, Space::S12);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S12);

            // Middle contextual body
            match mode {
                SyncInspectorMode::Healthy => {
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(ui, cs, TextRole::Caption, Ink::Secondary, Some(Weight::Strong), "Storage", 72.0, 1);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            paint_role(ui, cs, TextRole::Code, Ink::Primary, None, "18.4 GB of 30 GB", 140.0, 1);
                        });
                    });
                    vgap(ui, Space::S8);
                    progress_bar(ui, cs, fb, w_in, Some(18.4 / 30.0), None, true);
                    vgap(ui, Space::S12);
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, "@travis · encrypted vault", 170.0, 1);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            Badge::new("PRO")
                                .tone(StatusTone::Accent)
                                .mono(true)
                                .pill(false)
                                .style(fb)
                                .show(ui, cs, el);
                        });
                    });
                }
                SyncInspectorMode::Syncing => {
                    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, Some(Weight::Strong), "In flight", w_in, 1);
                    vgap(ui, Space::S8);
                    paint_inspector_file_row(ui, cs, el, w_in, "demo-recording.mov", "Uploading · 64%", StatusTone::Accent);
                    vgap(ui, Space::S4);
                    progress_bar(ui, cs, fb, w_in, Some(0.64), Some(StatusTone::Accent), false);
                    vgap(ui, Space::S8);
                    paint_inspector_file_row(ui, cs, el, w_in, "Roadmap Q3.md", "Pushing", StatusTone::Success);
                    paint_inspector_file_row(ui, cs, el, w_in, "Design Review.md", "Pulling", StatusTone::Info);
                }
                SyncInspectorMode::Offline => {
                    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, Some(Weight::Strong), "Waiting to sync", w_in, 1);
                    vgap(ui, Space::S8);
                    paint_inspector_file_row(ui, cs, el, w_in, "Feedback Spec.md", "Edited 2m ago", StatusTone::Warning);
                    paint_inspector_file_row(ui, cs, el, w_in, "Status Flow.svg", "Edited 9m ago", StatusTone::Warning);
                    paint_inspector_file_row(ui, cs, el, w_in, "Meeting notes.md", "New file", StatusTone::Warning);
                }
                SyncInspectorMode::OutOfSpaceOwn => {
                    let segs = [
                        UsageSegment {
                            fraction: 0.72,
                            tone: StatusTone::Accent,
                            soft: false,
                            label: "Synced",
                            value: "25.4 GB",
                        },
                        UsageSegment {
                            fraction: 0.13,
                            tone: StatusTone::Warning,
                            soft: false,
                            label: "Unsynced",
                            value: "+4.6 GB",
                        },
                        UsageSegment {
                            fraction: 0.08,
                            tone: StatusTone::Danger,
                            soft: false,
                            label: "Over",
                            value: "2.4 GB",
                        },
                    ];
                    let uh = fb.progress_shape.usage_height();
                    let (track, _) = ui.allocate_exact_size(vec2(w_in, uh), Sense::hover());
                    paint_usage_bar(ui, cs, fb, track, &segs, Some(0.85));
                    vgap(ui, Space::S8);
                    usage_legend(ui, cs, w_in, &segs);
                }
                SyncInspectorMode::OutOfSpaceShared => {
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Secondary,
                        None,
                        "Edits inside \"Client Assets\" (owned by @maya) can't upload until @maya frees space. Your private folders still sync normally.",
                        w_in,
                        4,
                    );
                }
                SyncInspectorMode::Error => {
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Secondary,
                        None,
                        "The server returned a temporary error while pushing 2 files. Lockbook will retry automatically in 30s.",
                        w_in,
                        3,
                    );
                    vgap(ui, Space::S8);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let toggle = Button::ghost(cs, if *show_diag { "Hide details" } else { "Technical details" })
                            .style(btn_style)
                            .ground(SurfaceGround::Chrome)
                            .size(ButtonSize::Compact)
                            .icon(if *show_diag { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT })
                            .id(ui.make_persistent_id("sync_insp_diag_toggle"))
                            .show(ui);
                        if activated(&toggle) {
                            *show_diag = !*show_diag;
                        }
                        let copy_btn = Button::ghost(cs, "Copy")
                            .style(btn_style)
                            .ground(SurfaceGround::Chrome)
                            .size(ButtonSize::Compact)
                            .icon(phosphor::COPY)
                            .copy_feedback(ui.make_persistent_id("sync_insp_copy_diag"))
                            .show(ui);
                        if activated(&copy_btn) {
                            clicked_action = Some("Copied diagnostic report");
                        }
                    });
                    if *show_diag {
                        vgap(ui, Space::S8);
                        Frame::new()
                            .fill(cs.neutral.subtle_bg())
                            .stroke(el.surface.stroke(cs.neutral.border_subtle()))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                let dw = (w_in - 16.0).max(120.0);
                                ui.set_width(dw);
                                paint_role(
                                    ui,
                                    cs,
                                    TextRole::Code,
                                    Ink::Tertiary,
                                    None,
                                    "POST /v2/upsert → 503 Service Unavailable\nfile: 8f3a…2c91 · client v26.12.4",
                                    dw,
                                    3,
                                );
                            });
                    }
                }
                SyncInspectorMode::UpdateRequired => {
                    paint_role(
                        ui,
                        cs,
                        TextRole::Caption,
                        Ink::Secondary,
                        None,
                        "Lockbook v27.0 is required by the sync server. Your notes remain encrypted on this device until you install the update.",
                        w_in,
                        3,
                    );
                }
            }

            vgap(ui, Space::S12);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S8);

            // Footer action strip
            ui.horizontal(|ui| {
                ui.set_width(w_in);
                let secondary_lbl = match mode {
                    SyncInspectorMode::OutOfSpaceOwn => Some("Manage storage"),
                    SyncInspectorMode::Healthy | SyncInspectorMode::Offline => Some("Storage…"),
                    _ => None,
                };
                if let Some(sec) = secondary_lbl {
                    let sb = Button::ghost(cs, sec)
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id(("sync_insp_sec", mode as u8)))
                        .show(ui);
                    if activated(&sb) {
                        clicked_action = Some(sec);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let is_primary = matches!(
                        mode,
                        SyncInspectorMode::OutOfSpaceOwn
                            | SyncInspectorMode::Error
                            | SyncInspectorMode::UpdateRequired
                    );
                    let btn = if is_primary {
                        Button::primary(cs, primary_cta)
                            .tone(btn_style.primary.tone())
                    } else {
                        Button::secondary(cs, primary_cta)
                    }
                    .style(btn_style)
                    .ground(SurfaceGround::Chrome)
                    .size(ButtonSize::Compact)
                    .id(ui.make_persistent_id(("sync_insp_pri", mode as u8)))
                    .show(ui);
                    if activated(&btn) {
                        clicked_action = Some(primary_cta);
                    }
                });
            });
        });

    ui.painter()
        .set(bg_idx, el.surface.overlay_shadow_shape(resp.response.rect, radius, cs));
    ui.ctx()
        .data_mut(|d| d.insert_temp(insp_rect_id, resp.response.rect));

    SyncInspectorResponse { clicked_action }
}

fn paint_inspector_file_row(
    ui: &mut Ui, cs: &ColorSystem, _el: DesignElements, width: f32, name: &str, status: &str,
    tone: StatusTone,
) {
    let h = 24.0;
    let (r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let cy = r.center().y;
    paint_status_dot(ui.painter(), pos2(r.left() + 4.0, cy), 3.0, cs, tone, false, None);

    let (n_sh, n_m) = prepare_custom(
        ui.ctx(),
        name,
        13.0,
        18.0,
        Weight::Regular,
        cs.neutral.text_high(),
        (width - 116.0).max(60.0),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), n_sh, n_m, r.left() + 14.0, cy + n_m.ascender_h * 0.5);

    let (s_sh, s_m) = prepare_custom(
        ui.ctx(),
        status,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Regular,
        cs.muted_text,
        100.0,
        1,
        true,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        s_sh,
        s_m,
        r.right() - s_m.box_rect.width(),
        cy + s_m.ascender_h * 0.5,
    );
}

// ---------------------------------------------------------------------------
// 5. Modal & Sheet Frame
// ---------------------------------------------------------------------------

pub struct ModalSpec<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub cancel_label: &'a str,
    pub commit_label: &'a str,
    pub helper_label: Option<&'a str>,
    pub danger: bool,
    pub commit_enabled: bool,
}

pub struct ModalResponse {
    pub committed: bool,
    pub cancelled: bool,
    pub helper_clicked: bool,
}

/// Paint a modal/sheet panel obeying [`OverlayStyle::modal_footer`],
/// [`SurfaceStyle`](super::elements::SurfaceStyle), and [`ButtonStyle`].
#[allow(clippy::too_many_arguments)]
pub fn show_modal_panel(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle, spec: &ModalSpec<'_>,
    width: f32, id_salt: Id, body: impl FnOnce(&mut Ui, f32),
) -> ModalResponse {
    let el = btn_style.elements;
    let radius = el.corner.surface_radius();
    let pad = 16.0;

    let mut committed = false;
    let mut cancelled = false;
    let mut helper_clicked = false;

    let bg_idx = ui.painter().add(Shape::Noop);
    let resp = Frame::new()
        .fill(el.surface.card_fill(cs))
        .stroke(ov.border.stroke(el.surface, cs.neutral.border()))
        .corner_radius(CornerRadius::same(radius.round() as u8))
        .inner_margin(egui::Margin::same(pad as i8))
        .show(ui, |ui| {
            let w_in = (width - pad * 2.0).max(200.0);
            ui.set_width(w_in);
            ui.set_max_width(w_in);

            // Header: title + close X
            ui.horizontal_top(|ui| {
                ui.set_width(w_in);
                ui.vertical(|ui| {
                    let tw = (w_in - 32.0).max(120.0);
                    ui.set_width(tw);
                    paint_role(
                        ui,
                        cs,
                        TextRole::UiHeading,
                        Ink::Primary,
                        Some(Weight::Strong),
                        spec.title,
                        tw,
                        1,
                    );
                    if let Some(sub) = spec.subtitle {
                        ui.add_space(2.0);
                        paint_role(ui, cs, TextRole::Caption, Ink::Secondary, None, sub, tw, 2);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let close = Button::ghost(cs, "")
                        .style(btn_style)
                        .ground(SurfaceGround::Chrome)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::X)
                        .id(id_salt.with("close_x"))
                        .show(ui);
                    if activated(&close) {
                        cancelled = true;
                    }
                });
            });

            vgap(ui, Space::S12);
            body(ui, w_in);
            vgap(ui, Space::S16);
            hairline(ui, cs, w_in);
            vgap(ui, Space::S12);

            // Footer obeying ModalFooter
            let make_commit = || {
                let b = if spec.danger {
                    Button::secondary(cs, spec.commit_label).danger()
                } else {
                    Button::primary(cs, spec.commit_label).tone(btn_style.primary.tone())
                };
                b.style(btn_style)
                    .ground(SurfaceGround::Chrome)
                    .size(ButtonSize::Compact)
                    .disabled(!spec.commit_enabled)
                    .id(id_salt.with("commit"))
            };
            let make_cancel = || {
                Button::ghost(cs, spec.cancel_label)
                    .style(btn_style)
                    .ground(SurfaceGround::Chrome)
                    .size(ButtonSize::Compact)
                    .id(id_salt.with("cancel"))
            };

            match ov.modal_footer {
                ModalFooter::RightAligned => {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        if activated(&make_commit().show(ui)) {
                            committed = true;
                        }
                        if activated(&make_cancel().show(ui)) {
                            cancelled = true;
                        }
                    });
                }
                ModalFooter::Split => {
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        if let Some(helper) = spec.helper_label {
                            let hb = Button::ghost(cs, helper)
                                .style(btn_style)
                                .ground(SurfaceGround::Chrome)
                                .size(ButtonSize::Compact)
                                .id(id_salt.with("helper"))
                                .show(ui);
                            if activated(&hb) {
                                helper_clicked = true;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                            if activated(&make_commit().show(ui)) {
                                committed = true;
                            }
                            if activated(&make_cancel().show(ui)) {
                                cancelled = true;
                            }
                        });
                    });
                }
                ModalFooter::FullWidth => {
                    let gap = 8.0;
                    let half = ((w_in - gap) * 0.5).floor();
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                        if activated(&make_cancel().min_width(half).show(ui)) {
                            cancelled = true;
                        }
                        if activated(&make_commit().min_width(half).show(ui)) {
                            committed = true;
                        }
                    });
                }
            }
        });

    ui.painter()
        .set(bg_idx, el.surface.overlay_shadow_shape(resp.response.rect, radius, cs));

    ModalResponse { committed, cancelled, helper_clicked }
}

/// Show a full-window modal sheet with a scrim backdrop, outside-click dismissal,
/// targeted `Escape` dismissal, and asymmetric enter/exit animations (stays
/// mounted non-interactively during its exit transition after `open` turns `false`).
#[derive(Clone, Copy, Debug, Default)]
struct ModalOpenAnim {
    was_open: bool,
    open_started: f64,
    close_started: Option<f64>,
}

#[allow(clippy::too_many_arguments)]
pub fn show_live_modal(
    ctx: &egui::Context, cs: &ColorSystem, btn_style: ButtonStyle, ov: OverlayStyle, open: bool,
    spec: &ModalSpec<'_>, panel_width: f32, id: Id, body: impl FnOnce(&mut Ui, f32),
) -> ModalResponse {
    let el = btn_style.elements;
    let now = ctx.input(|i| i.time);
    let enter_dur = ov.motion.duration_secs(el);
    let exit_dur = ov.motion.exit_secs(el);
    let travel = ov.motion.modal_offset_pts();
    let scrim_id = id.with("scrim");
    let sheet_id = id.with("sheet");
    let sheet_layer = egui::LayerId::new(Order::Foreground, sheet_id);
    let key = sheet_id.with("modal_open_anim");

    let mut st = ctx.data(|d| d.get_temp::<ModalOpenAnim>(key)).unwrap_or_default();
    let (alpha, dy, interactive) = if open {
        if !st.was_open {
            st.was_open = true;
            st.open_started = now;
            st.close_started = None;
        }
        let u = if enter_dur <= 0.001 {
            1.0
        } else {
            ((now - st.open_started) as f32 / enter_dur).clamp(0.0, 1.0)
        };
        if u < 1.0 {
            ctx.request_repaint();
        }
        let (a, d) = ov.motion.enter_sample(u, travel);
        (a, d, true)
    } else {
        if st.was_open {
            st.was_open = false;
            st.close_started = if exit_dur > 0.001 { Some(now) } else { None };
        }
        let Some(close_at) = st.close_started else {
            ctx.data_mut(|d| d.insert_temp(key, st));
            return ModalResponse { committed: false, cancelled: false, helper_clicked: false };
        };
        let u = if exit_dur <= 0.001 {
            1.0
        } else {
            ((now - close_at) as f32 / exit_dur).clamp(0.0, 1.0)
        };
        if u >= 1.0 {
            st.close_started = None;
            ctx.data_mut(|d| d.insert_temp(key, st));
            return ModalResponse { committed: false, cancelled: false, helper_clicked: false };
        }
        ctx.request_repaint();
        let (a, d) = ov.motion.exit_sample(u, travel + 3.0);
        (a, d, false)
    };
    ctx.data_mut(|d| d.insert_temp(key, st));

    let screen = ctx.content_rect();
    let mut outside_clicked = false;
    Area::new(scrim_id)
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .default_size(screen.size())
        .fade_in(false)
        .interactable(interactive)
        .sense(if interactive { Sense::click() } else { Sense::hover() })
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(
                screen.size(),
                if interactive { Sense::click() } else { Sense::hover() },
            );
            ui.painter()
                .rect_filled(rect, 0.0, ov.scrim.color(cs.mode).gamma_multiply(alpha));
            if interactive && resp.clicked() {
                let on_sheet = ctx
                    .pointer_interact_pos()
                    .is_some_and(|p| ctx.layer_id_at(p) == Some(sheet_layer));
                if !on_sheet {
                    outside_clicked = true;
                }
            }
        });

    let esc = interactive && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let w = panel_width.min(screen.width() - 32.0);
    let pos = pos2(
        screen.center().x - w * 0.5,
        (screen.center().y - 140.0).max(screen.top() + 48.0) + dy,
    );
    let out = Area::new(sheet_id)
        .order(Order::Foreground)
        .interactable(interactive)
        .fade_in(false)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            if alpha < 0.999 {
                ui.multiply_opacity(alpha);
            }
            show_modal_panel(ui, cs, btn_style, ov, spec, w, sheet_id, body)
        });

    if !interactive {
        return ModalResponse { committed: false, cancelled: false, helper_clicked: false };
    }
    let mut res = out.inner;
    if outside_clicked || esc {
        res.cancelled = true;
    }
    res
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_queue_coalesces_matching_keys_and_respects_max_queue() {
        let mut q = ToastQueue::default();
        let id1 = q.push(ToastItem::new(StatusTone::Danger, "1 file didn't import").coalesce("imp"));
        let id2 = q.push(ToastItem::new(StatusTone::Danger, "2 files didn't import").coalesce("imp"));
        assert_eq!(id1, id2);
        assert_eq!(q.items.len(), 1);
        assert_eq!(q.items[0].count, 2);

        for i in 0..12 {
            q.push(ToastItem::new(StatusTone::Info, format!("Note {i}")));
        }
        assert!(q.items.len() <= TOAST_MAX_QUEUE);
    }

    #[test]
    fn toast_queue_pauses_hovered_toast_and_retires_expired() {
        let mut q = ToastQueue::default();
        let id1 = q.push(ToastItem::new(StatusTone::Info, "Undo move").countdown(2.0));
        let id2 = q.push(ToastItem::new(StatusTone::Success, "Exported").countdown(2.0));

        // Hover id1 across 10 steps of 0.25s: id2 expires, id1 stays alive at elapsed=0
        for _ in 0..10 {
            q.tick(0.25, Some(id1));
        }
        assert_eq!(q.items.len(), 1);
        assert_eq!(q.items[0].id, id1);
        assert_eq!(q.items[0].elapsed_secs, 0.0);
        assert!(q.items.iter().all(|t| t.id != id2));
    }

    #[test]
    fn scrim_alpha_scales_by_polarity_and_intensity() {
        for style in ScrimStyle::ALL {
            assert!(style.alpha(Mode::Dark) > style.alpha(Mode::Light));
        }
        assert!(ScrimStyle::Quiet.alpha(Mode::Light) < ScrimStyle::Dim.alpha(Mode::Light));
        assert!(ScrimStyle::Dim.alpha(Mode::Light) < ScrimStyle::Deep.alpha(Mode::Light));
    }

    #[test]
    fn overlay_style_deserializes_partial_json_to_defaults() {
        let partial: OverlayStyle =
            serde_json::from_str(r#"{"toast_surface":"Inverted","scrim":"Deep"}"#).unwrap();
        assert_eq!(partial.toast_surface, ToastSurface::Inverted);
        assert_eq!(partial.scrim, ScrimStyle::Deep);
        assert_eq!(partial.border, OverlayBorder::MatchSurface);
        assert_eq!(partial.toast_position, ToastPosition::BottomCenter);
        assert_eq!(partial.tooltip_surface, TooltipSurface::Inverted);
        assert_eq!(partial.tooltip_delay, TooltipDelay::Standard);
        assert_eq!(partial.modal_footer, ModalFooter::RightAligned);
        assert_eq!(partial.motion, OverlayMotion::Paper);

        // Legacy "Glide" alias deserializes cleanly to Paper
        let legacy: OverlayStyle = serde_json::from_str(r#"{"motion":"Glide"}"#).unwrap();
        assert_eq!(legacy.motion, OverlayMotion::Paper);
    }

    #[test]
    fn paper_reveal_lowers_in_and_lowers_further_out() {
        let (a_in, dy_in) = RevealStyle::Paper.enter_sample(0.0, 10.0);
        assert!(a_in <= 0.001);
        assert!(dy_in < -9.0, "Paper enter should start above resting position");

        let (a_rest, dy_rest) = RevealStyle::Paper.enter_sample(1.0, 10.0);
        assert!((a_rest - 1.0).abs() < 0.001);
        assert!(dy_rest.abs() < 0.001);

        let (a_out, dy_out) = RevealStyle::Paper.exit_sample(0.5, 10.0);
        assert!(a_out > 0.0 && a_out < 1.0);
        assert!(dy_out > 0.0, "Paper exit should continue lowering below resting position");
    }

    #[test]
    fn overlay_border_obeys_surface_or_explicit_override() {
        use super::super::elements::{SurfaceBorder, SurfaceShadow, SurfaceStyle};

        let hairline_surface =
            SurfaceStyle { border: SurfaceBorder::Hairline, shadow: SurfaceShadow::Contact };
        let borderless_surface =
            SurfaceStyle { border: SurfaceBorder::None, shadow: SurfaceShadow::Ambient };
        let col = Color32::from_rgb(120, 120, 128);

        assert_eq!(OverlayBorder::MatchSurface.stroke(hairline_surface, col), Stroke::new(1.0, col));
        assert_eq!(OverlayBorder::MatchSurface.stroke(borderless_surface, col), Stroke::NONE);
        assert_eq!(OverlayBorder::Hairline.stroke(borderless_surface, col), Stroke::new(1.0, col));
        assert_eq!(OverlayBorder::None.stroke(hairline_surface, col), Stroke::NONE);
    }

    #[test]
    fn instant_attack_zeroes_overlay_menu_and_progress_motion() {
        use super::super::elements::MotionAttack;
        let mut el = DesignElements::default();
        assert!(OverlayMotion::Paper.duration_secs(el) > 0.0);
        assert!(OverlayMotion::Paper.exit_secs(el) > 0.0);
        assert!(super::super::controls::MenuMotion::Paper.duration_secs(el) > 0.0);
        assert!(super::super::feedback::ProgressMotion::Smooth.duration_secs(el) > 0.0);

        el.motion_attack = MotionAttack::Instant;
        assert_eq!(OverlayMotion::Paper.duration_secs(el), 0.0);
        assert_eq!(OverlayMotion::Paper.exit_secs(el), 0.0);
        assert_eq!(OverlayMotion::Fade.duration_secs(el), 0.0);
        assert_eq!(super::super::controls::MenuMotion::Paper.duration_secs(el), 0.0);
        assert_eq!(super::super::feedback::ProgressMotion::Smooth.duration_secs(el), 0.0);
    }
}
