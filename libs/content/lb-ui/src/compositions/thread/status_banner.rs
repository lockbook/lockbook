//! Queued-message bar, error/offline/auth status banners, and centered session/model divider rules for threads.
//!
//! # Goals & Challenges
//!
//! Between turns and above the composer, threads surface three distinct
//! lightweight status strips: a queued follow-up message waiting for the active
//! turn to finish (`Queued · Send now · Remove`), inline error/offline/auth
//! banners with a direct recovery button, and subtle centered rules marking a
//! session or model switch.
//!
//! # Alternatives Considered
//!
//! Rendering queued messages as fake user bubbles blurs what the agent has
//! already received versus what is still staged locally, while using full-card
//! alerts for session switches adds visual noise to long transcripts.
//!
//! Separating interactive status banners (`BannerKind::Queued` and
//! `BannerKind::Notice(Tone)`) from a pure 2-phase centered `divider` rule keeps
//! every thread boundary scannable in one line.
//!
//! # Approach
//!
//! `StatusBanner` uses a borderless tonal plate (`SurfaceGround::Elevated` /
//! `paint_card` for queued follow-ups, tinted accent-rail fill for notices;
//! `1pt` border under High Contrast) with compact Tier 1 `button` actions
//! (`Send now`, `Remove`, `Retry`, `Sign in`, or dismiss `X`). `divider` draws
//! a centered `TextRole::Caption` label (with optional icon) flanked by
//! `hairline(cs)` rules.
//!
//! # Implementation
//!
//! Top-level 3-phase `handle_input` -> `layout` -> `paint` serves queued and
//! notice banners, while `status_banner::divider` (re-exported as
//! `session_divider`) provides a zero-state 2-phase `layout` -> `paint` rule.
//!
//! ```ignore
//! let queued = status_banner::Props::queued("Also include the 30s cache TTL rationale.");
//! let out = status_banner::handle_input(&mut state, &queued, lay.as_ref(), input);
//! let div_p = status_banner::divider::Props::new("New session · Claude Sonnet 4.6");
//! let div = status_banner::divider::layout(&div_p, origin, width, m);
//! status_banner::divider::paint(&div_p, &div, cs, p);
//! ```

use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use crate::controls::callout;
use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::phosphor;
use crate::primitives::button::{self, Variant};
use crate::primitives::status::{Tone, paint_status_dot};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole,
    Weight, paint_card, paint_icon_centered, shape_role,
};

const PAD_X: f32 = Space::S12.pts();
const PAD_Y: f32 = Space::S8.pts();
const RAIL_W: f32 = 3.0;
const ICON_SIZE: f32 = 16.0;

/// Visual archetype for a thread [`StatusBanner`](Props).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerKind {
    /// Staged follow-up prompt waiting for the active turn (`Queued · Send now · Remove`).
    Queued,
    /// Tone-tinted accent-rail callout banner (error, offline, auth, or info).
    Notice(Tone),
}

/// Declarative configuration for a thread status banner (`status_banner::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub kind: BannerKind,
    pub title: &'a str,
    pub detail: Option<&'a str>,
    pub icon: Option<&'static str>,
    pub primary_label: Option<&'a str>,
    pub secondary_label: Option<&'a str>,
    pub dismissible: bool,
}

impl<'a> Props<'a> {
    /// Queued follow-up bar (`Queued` + 1-line prompt preview + `Send now` / `Remove`).
    pub const fn queued(preview: &'a str) -> Self {
        Self {
            kind: BannerKind::Queued,
            title: "Queued",
            detail: Some(preview),
            icon: None,
            primary_label: Some("Send now"),
            secondary_label: Some("Remove"),
            dismissible: false,
        }
    }

    /// Error, offline, auth, or info notice banner with a tone-matched default icon.
    pub const fn notice(tone: Tone, title: &'a str) -> Self {
        Self {
            kind: BannerKind::Notice(tone),
            title,
            detail: None,
            icon: Some(callout::callout::default_icon(tone)),
            primary_label: None,
            secondary_label: None,
            dismissible: false,
        }
    }

    pub const fn detail(mut self, detail: &'a str) -> Self {
        self.detail = Some(detail);
        self
    }

    pub const fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub const fn primary_action(mut self, label: &'a str) -> Self {
        self.primary_label = Some(label);
        self
    }

    pub const fn secondary_action(mut self, label: &'a str) -> Self {
        self.secondary_label = Some(label);
        self
    }

    pub const fn dismissible(mut self, dismissible: bool) -> Self {
        self.dismissible = dismissible;
        self
    }

    fn primary_props(&self) -> Option<button::Props<'a>> {
        self.primary_label.map(|l| button::Props::secondary(l).compact())
    }

    fn secondary_props(&self) -> Option<button::Props<'a>> {
        let label = self.secondary_label?;
        let variant = match self.kind {
            BannerKind::Queued => Variant::GhostDanger,
            BannerKind::Notice(_) => Variant::Ghost,
        };
        Some(button::Props::new(variant).label(label).compact())
    }

    fn dismiss_props(&self) -> Option<button::Props<'static>> {
        self.dismissible
            .then(|| button::Props::icon_only(Variant::Ghost, phosphor::X).compact())
    }
}

/// Persistent button state for a status banner.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub primary_btn: button::State,
    pub secondary_btn: button::State,
    pub dismiss_btn: button::State,
}

impl State {
    pub const fn new() -> Self {
        Self {
            primary_btn: button::State::new(),
            secondary_btn: button::State::new(),
            dismiss_btn: button::State::new(),
        }
    }
}

/// Per-frame events emitted by [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// Fired when the primary action (`Send now`, `Retry`, `Sign in`) is clicked.
    pub primary_clicked: bool,
    /// Fired when the secondary action (`Remove`) is clicked.
    pub secondary_clicked: bool,
    /// Fired when the trailing dismiss `X` button is clicked.
    pub dismissed: bool,
    pub effects: FrameEffects,
}

/// Measured & placed layout for a status banner.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub rail_rect: Option<Rect>,
    pub dot_center: Option<Pos2>,
    pub icon_center: Option<Pos2>,
    pub title: (ShapedText, Pos2),
    pub detail: Option<(ShapedText, Pos2)>,
    pub primary_btn: Option<button::Layout>,
    pub secondary_btn: Option<button::Layout>,
    pub dismiss_btn: Option<button::Layout>,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }
}

/// **Phase 1 — Input (`&mut State`)**.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    let mut out = Output::default();

    if let Some(p) = props.primary_props() {
        let r = button::handle_input(
            &mut state.primary_btn,
            &p,
            layout.and_then(|l| l.primary_btn.as_ref()),
            input,
        );
        out.effects.merge(r.effects);
        out.primary_clicked = r.clicked;
    }
    if let Some(p) = props.secondary_props() {
        let r = button::handle_input(
            &mut state.secondary_btn,
            &p,
            layout.and_then(|l| l.secondary_btn.as_ref()),
            input,
        );
        out.effects.merge(r.effects);
        out.secondary_clicked = r.clicked;
    }
    if let Some(p) = props.dismiss_props() {
        let r = button::handle_input(
            &mut state.dismiss_btn,
            &p,
            layout.and_then(|l| l.dismiss_btn.as_ref()),
            input,
        );
        out.effects.merge(r.effects);
        out.dismissed = r.clicked;
    }

    out
}

/// **Phase 2 — Measure & Layout (`&Props`, pure)**.
pub fn layout(props: &Props<'_>, origin: Pos2, width: f32, m: &MeasureCtx<'_>) -> Layout {
    let w = width.max(180.0);
    let pad_l = match props.kind {
        BannerKind::Queued => PAD_X,
        BannerKind::Notice(_) => Space::S16.pts(),
    };
    let pad_r = PAD_X;
    let gap = Space::S8.pts();

    let dismiss_m = props.dismiss_props().map(|p| button::measure(&p, m));
    let secondary_m = props.secondary_props().map(|p| button::measure(&p, m));
    let primary_m = props.primary_props().map(|p| button::measure(&p, m));

    let actions_w = primary_m.as_ref().map_or(0.0, |b| b.rect.width())
        + secondary_m.as_ref().map_or(0.0, |b| b.rect.width() + Space::S4.pts())
        + dismiss_m.as_ref().map_or(0.0, |b| b.rect.width() + Space::S4.pts());
    let inline_actions = actions_w > 0.0 && (w - pad_l - pad_r - actions_w) >= 130.0;

    let mut text_left = origin.x + pad_l;
    let has_dot = matches!(props.kind, BannerKind::Queued) && props.icon.is_none();
    if has_dot {
        text_left += 8.0 + Space::S8.pts();
    } else if props.icon.is_some() {
        text_left += ICON_SIZE + Space::S8.pts();
    }

    let text_right = origin.x + w - pad_r
        - if inline_actions { actions_w + gap } else { 0.0 };
    let text_w = (text_right - text_left).max(60.0);

    match props.kind {
        BannerKind::Queued => {
            // Compact single-line queued strip: [•] Queued  <preview>   [Send now] [Remove]
            let title_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), props.title, text_w * 0.4, 1);
            let detail_sh = props.detail.filter(|d| !d.is_empty()).map(|d| {
                let dw = (text_w - title_sh.width() - Space::S8.pts()).max(40.0);
                shape_role(m, TextRole::Caption, Some(Weight::Regular), d, dw, 1)
            });

            let row_h = button::Size::Compact.height().max(title_sh.height());
            let first_cy = origin.y + PAD_Y + row_h * 0.5;
            let title_pos = pos2(text_left, title_sh.metrics.box_top_for_optical_center(first_cy));
            let detail = detail_sh.map(|ds| {
                let dx = text_left + title_sh.width() + Space::S8.pts();
                let dy = ds.metrics.box_top_for_optical_center(first_cy);
                (ds, pos2(dx, dy))
            });

            let (primary_btn, secondary_btn, dismiss_btn, content_bottom) = place_actions(
                origin,
                w,
                pad_r,
                text_left,
                origin.y + PAD_Y,
                first_cy,
                inline_actions,
                primary_m,
                secondary_m,
                dismiss_m,
            );

            let total_h = (content_bottom + PAD_Y - origin.y).max(row_h + PAD_Y * 2.0);
            let rect = Rect::from_min_size(origin, vec2(w, total_h));
            let dot_center = has_dot.then(|| pos2(origin.x + pad_l + 4.0, first_cy));
            let icon_center = props.icon.map(|_| pos2(origin.x + pad_l + ICON_SIZE * 0.5, first_cy));

            Layout {
                rect,
                rail_rect: None,
                dot_center,
                icon_center,
                title: (title_sh, title_pos),
                detail,
                primary_btn,
                secondary_btn,
                dismiss_btn,
            }
        }
        BannerKind::Notice(_) => {
            let mut y = origin.y + Space::S12.pts();
            let title_sh = shape_role(m, TextRole::Body, Some(Weight::Strong), props.title, text_w, 2);
            let title_pos = pos2(text_left, y);
            let icon_cy = y + TextRole::Body.line_height() * 0.5;
            y += title_sh.height();

            let detail = props.detail.filter(|d| !d.is_empty()).map(|d| {
                y += Space::Micro.pts();
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), d, text_w, 4);
                let pos = pos2(text_left, y);
                y += sh.height();
                (sh, pos)
            });

            let text_bottom = y;
            let block_cy = (origin.y + Space::S12.pts() + text_bottom) * 0.5;
            let (primary_btn, secondary_btn, dismiss_btn, actions_bottom) = place_actions(
                origin,
                w,
                pad_r,
                text_left,
                text_bottom + Space::S8.pts(),
                block_cy,
                inline_actions,
                primary_m,
                secondary_m,
                dismiss_m,
            );

            let bottom = text_bottom.max(actions_bottom) + Space::S12.pts();
            let rect = Rect::from_min_max(origin, pos2(origin.x + w, bottom));
            let rail_rect = Some(Rect::from_min_size(rect.min, vec2(RAIL_W, rect.height())));
            let icon_center = props.icon.map(|_| pos2(origin.x + pad_l + ICON_SIZE * 0.5, icon_cy));

            Layout {
                rect,
                rail_rect,
                dot_center: None,
                icon_center,
                title: (title_sh, title_pos),
                detail,
                primary_btn,
                secondary_btn,
                dismiss_btn,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn place_actions(
    origin: Pos2,
    width: f32,
    pad_r: f32,
    stacked_left: f32,
    stacked_top: f32,
    inline_cy: f32,
    inline: bool,
    primary_m: Option<button::Layout>,
    secondary_m: Option<button::Layout>,
    dismiss_m: Option<button::Layout>,
) -> (
    Option<button::Layout>,
    Option<button::Layout>,
    Option<button::Layout>,
    f32,
) {
    let btn_gap = Space::S4.pts();
    if inline {
        let mut rx = origin.x + width - pad_r;
        let dismiss = dismiss_m.map(|b| {
            let w = b.rect.width();
            let h = b.rect.height();
            rx -= w;
            let lay = b.at(pos2(rx, (inline_cy - h * 0.5).round()));
            rx -= btn_gap;
            lay
        });
        let secondary = secondary_m.map(|b| {
            let w = b.rect.width();
            let h = b.rect.height();
            rx -= w;
            let lay = b.at(pos2(rx, (inline_cy - h * 0.5).round()));
            rx -= btn_gap;
            lay
        });
        let primary = primary_m.map(|b| {
            let w = b.rect.width();
            let h = b.rect.height();
            rx -= w;
            b.at(pos2(rx, (inline_cy - h * 0.5).round()))
        });
        let bottom = primary
            .as_ref()
            .map_or(0.0, |b| b.rect.bottom())
            .max(secondary.as_ref().map_or(0.0, |b| b.rect.bottom()))
            .max(dismiss.as_ref().map_or(0.0, |b| b.rect.bottom()));
        (primary, secondary, dismiss, bottom)
    } else {
        let mut x = stacked_left;
        let primary = primary_m.map(|b| {
            let lay = b.at(pos2(x, stacked_top));
            x = lay.rect.right() + btn_gap;
            lay
        });
        let secondary = secondary_m.map(|b| {
            let lay = b.at(pos2(x, stacked_top));
            x = lay.rect.right() + btn_gap;
            lay
        });
        let dismiss = dismiss_m.map(|b| b.at(pos2(x, stacked_top)));
        let bottom = primary
            .as_ref()
            .map_or(0.0, |b| b.rect.bottom())
            .max(secondary.as_ref().map_or(0.0, |b| b.rect.bottom()))
            .max(dismiss.as_ref().map_or(0.0, |b| b.rect.bottom()));
        (primary, secondary, dismiss, bottom)
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)**.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let radius = Radii::SURFACE;
    match props.kind {
        BannerKind::Queued => {
            paint_card(p, layout.rect, radius, SurfaceGround::Elevated.fill(cs), cs);
            if let Some(dc) = layout.dot_center {
                paint_status_dot(p, dc, 3.5, Tone::Accent, cs);
            }
            if let (Some(glyph), Some(ic)) = (props.icon, layout.icon_center) {
                paint_icon_centered(p, ic, glyph, ICON_SIZE, IconVariant::Regular, cs.accent().ink);
            }
            layout.title.0.paint_at(p, layout.title.1, Ink::Primary.resolve(cs));
            if let Some((sh, pos)) = &layout.detail {
                sh.paint_at(p, *pos, Ink::Secondary.resolve(cs));
            }
        }
        BannerKind::Notice(tone) => {
            let (tint_fill, border, ink, solid) = tone.colors(cs);
            p.rect_filled(layout.rect, radius, tint_fill);
            if cs.contrast == Contrast::High {
                p.rect_stroke(layout.rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
            }
            if let Some(rail) = layout.rail_rect {
                let r_u8 = radius.round() as u8;
                p.rect_filled(
                    rail,
                    egui::CornerRadius { nw: r_u8, sw: r_u8, ne: 0, se: 0 },
                    solid,
                );
            }
            if let (Some(glyph), Some(ic)) = (props.icon, layout.icon_center) {
                paint_icon_centered(p, ic, glyph, ICON_SIZE, IconVariant::Regular, ink);
            }
            layout.title.0.paint_at(p, layout.title.1, Ink::Primary.resolve(cs));
            if let Some((sh, pos)) = &layout.detail {
                sh.paint_at(p, *pos, Ink::Secondary.resolve(cs));
            }
        }
    }

    if let (Some(bp), Some(bl)) = (props.primary_props(), &layout.primary_btn) {
        button::paint(&state.primary_btn, &bp, bl, cs, p);
    }
    if let (Some(bp), Some(bl)) = (props.secondary_props(), &layout.secondary_btn) {
        button::paint(&state.secondary_btn, &bp, bl, cs, p);
    }
    if let (Some(bp), Some(bl)) = (props.dismiss_props(), &layout.dismiss_btn) {
        button::paint(&state.dismiss_btn, &bp, bl, cs, p);
    }
}

/// Pure 2-phase centered session or model divider rule (`─── New session · Claude Sonnet 4.6 ───`).
pub mod divider {
    use egui::{Pos2, Rect, pos2, vec2};

    use crate::core::{MeasureCtx, PaintCtx, Size as BoxSize};
    use crate::tokens::{
        ColorSystem, IconVariant, Ink, ShapedText, Space, TextRole, Weight, hairline,
        measure_icon, paint_icon_centered, shape_role,
    };

    const ICON_SIZE: f32 = 12.0;
    const RULE_GAP: f32 = Space::S12.pts();

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub label: &'a str,
        pub icon: Option<&'static str>,
    }

    impl<'a> Props<'a> {
        pub const fn new(label: &'a str) -> Self {
            Self { label, icon: None }
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub left_rule: Option<(Pos2, Pos2)>,
        pub right_rule: Option<(Pos2, Pos2)>,
        pub icon_center: Option<Pos2>,
        pub label: (ShapedText, Pos2),
    }

    impl Layout {
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, width: f32, m: &MeasureCtx<'_>) -> Layout {
        let w = width.max(80.0);
        let h = Space::S24.pts();
        let cy = origin.y + h * 0.5;
        let max_lbl_w = (w - RULE_GAP * 2.0 - 40.0).max(48.0);
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), props.label, max_lbl_w, 1);

        let icon_w = props.icon.map(|g| measure_icon(m, g, ICON_SIZE, IconVariant::Regular));
        let group_w = sh.width() + icon_w.map_or(0.0, |iw| iw + Space::S4.pts());
        let group_left = origin.x + (w - group_w) * 0.5;
        let group_right = group_left + group_w;

        let (icon_center, label_x) = if let Some(iw) = icon_w {
            (Some(pos2(group_left + iw * 0.5, cy)), group_left + iw + Space::S4.pts())
        } else {
            (None, group_left)
        };
        let label_y = sh.metrics.box_top_for_optical_center(cy);

        let rule_y = cy.round();
        let left_end = group_left - RULE_GAP;
        let left_rule = (left_end > origin.x + 8.0).then_some((pos2(origin.x, rule_y), pos2(left_end, rule_y)));
        let right_start = group_right + RULE_GAP;
        let right_rule = (origin.x + w > right_start + 8.0)
            .then_some((pos2(right_start, rule_y), pos2(origin.x + w, rule_y)));

        Layout {
            rect: Rect::from_min_size(origin, vec2(w, h)),
            left_rule,
            right_rule,
            icon_center,
            label: (sh, pos2(label_x, label_y)),
        }
    }

    pub fn paint(props: &Props<'_>, layout: &Layout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
        let stroke = hairline(cs);
        if let Some((a, b)) = layout.left_rule {
            p.line_segment([a, b], stroke);
        }
        if let Some((a, b)) = layout.right_rule {
            p.line_segment([a, b], stroke);
        }
        if let (Some(glyph), Some(ic)) = (props.icon, layout.icon_center) {
            paint_icon_centered(p, ic, glyph, ICON_SIZE, IconVariant::Regular, Ink::Tertiary.resolve(cs));
        }
        layout.label.0.paint_at(p, layout.label.1, Ink::Tertiary.resolve(cs));
    }
}

pub use divider as session_divider;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        crate::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = crate::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn queued_banner_emits_send_now_and_remove() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::queued("Also include the 30s search cache TTL rationale.");
        let lay = layout(&props, pos2(0.0, 0.0), 460.0, &m);
        assert!(lay.primary_btn.is_some());
        assert!(lay.secondary_btn.is_some());

        let mut st = State::new();
        let send_c = lay.primary_btn.as_ref().unwrap().rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.0, 0.016, vec2(600.0, 400.0)).with_primary_down(send_c, true),
        );
        let o1 = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.05, 0.016, vec2(600.0, 400.0)).with_primary_release(send_c),
        );
        assert!(o1.primary_clicked);

        let rm_c = lay.secondary_btn.as_ref().unwrap().rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.1, 0.016, vec2(600.0, 400.0)).with_primary_down(rm_c, true),
        );
        let o2 = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.15, 0.016, vec2(600.0, 400.0)).with_primary_release(rm_c),
        );
        assert!(o2.secondary_clicked);
    }

    #[test]
    fn notice_banner_dismiss_and_session_divider_layout_cleanly() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::notice(Tone::Warning, "Offline — changes will sync when reconnected")
            .primary_action("Retry")
            .dismissible(true);
        let lay = layout(&props, pos2(0.0, 0.0), 460.0, &m);
        assert!(lay.rail_rect.is_some());
        assert!(lay.dismiss_btn.is_some());

        let mut st = State::new();
        let x_c = lay.dismiss_btn.as_ref().unwrap().rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.0, 0.016, vec2(600.0, 400.0)).with_primary_down(x_c, true),
        );
        let out = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.05, 0.016, vec2(600.0, 400.0)).with_primary_release(x_c),
        );
        assert!(out.dismissed);

        let d_props = divider::Props::new("New session · Claude Sonnet 4.6").icon(phosphor::CHATS);
        let d_lay = divider::layout(&d_props, pos2(0.0, 100.0), 460.0, &m);
        assert!(d_lay.left_rule.is_some());
        assert!(d_lay.right_rule.is_some());
    }
}
