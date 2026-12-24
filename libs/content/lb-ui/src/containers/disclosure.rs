//! Collapsible section header with leading status atom, guide rail, and metadata slot.
//!
//! # Goals & Challenges
//!
//! Thread work traces, collapsed tool batches, script inspectors, and advanced
//! settings all need a quiet collapsible header that reveals indented details
//! without hand-rolling chevrons, hover fills, and guide lines in every view.
//!
//! # Approach
//!
//! Pair a compact single-row header (chevron, optional leading dot/spinner/icon,
//! title, muted inline summary, and right-aligned mono caption or pill badge)
//! with an indented body slot and optional hairline guide rail. Hover fills and
//! keyboard focus halos follow standard SurfaceGround and Contrast rules.
//!
//! # Implementation
//!
//! handle_input / handle_input_focused step pointer and Space/Enter activation;
//! layout computes header geometry and optional body_rect; paint_with_body draws
//! header, guide rail, and caller body content.
//!
//! ```ignore
//! let props = disclosure::Props::new("4 tool calls", open)
//!     .summary("Read 2, Searched 1, Listed 1")
//!     .meta_badge("82 ms · 4×", Tone::Neutral)
//!     .guide_line(true);
//! let lay = disclosure::layout(&props, origin, width, body_h, m);
//! disclosure::paint_with_body(&state, &props, &lay, cs, p, |rect, p| paint_rows(rect, p));
//! ```

use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use workspace_rs::style::phosphor;

use crate::core::{
    FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize, is_activate_key,
};
use crate::primitives::interact::Interact;
use crate::primitives::status::{Tone, badge, paint_spinner, paint_status_dot};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole,
    Weight, paint_focus_halo, paint_icon_centered, shape_role,
};

pub const HEADER_HEIGHT: f32 = 28.0;
pub const COMPACT_HEADER_HEIGHT: f32 = 24.0;
pub const BODY_INDENT: f32 = 20.0;

/// Optional leading status visual beside the disclosure chevron.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Leading {
    #[default]
    None,
    Dot(Tone),
    Spinner(Tone),
    Icon(&'static str, Tone),
}

/// Declarative configuration for a collapsible disclosure section.
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub title: &'a str,
    pub summary: Option<&'a str>,
    pub meta: Option<&'a str>,
    pub meta_tone: Tone,
    pub meta_as_badge: bool,
    pub leading: Leading,
    pub open: bool,
    pub guide_line: bool,
    pub compact: bool,
    pub ground: SurfaceGround,
    pub disabled: bool,
    pub body_gap: f32,
}

impl<'a> Props<'a> {
    pub const fn new(title: &'a str, open: bool) -> Self {
        Self {
            title,
            summary: None,
            meta: None,
            meta_tone: Tone::Neutral,
            meta_as_badge: false,
            leading: Leading::None,
            open,
            guide_line: false,
            compact: false,
            ground: SurfaceGround::Canvas,
            disabled: false,
            body_gap: Space::S4.pts(),
        }
    }

    pub const fn summary(mut self, summary: &'a str) -> Self {
        self.summary = Some(summary);
        self
    }

    pub const fn meta(mut self, meta: &'a str) -> Self {
        self.meta = Some(meta);
        self
    }

    pub const fn meta_badge(mut self, meta: &'a str, tone: Tone) -> Self {
        self.meta = Some(meta);
        self.meta_tone = tone;
        self.meta_as_badge = true;
        self
    }

    pub const fn leading(mut self, leading: Leading) -> Self {
        self.leading = leading;
        self
    }

    pub const fn guide_line(mut self, show: bool) -> Self {
        self.guide_line = show;
        self
    }

    pub const fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub const fn ground(mut self, ground: SurfaceGround) -> Self {
        self.ground = ground;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn body_gap(mut self, gap: f32) -> Self {
        self.body_gap = gap;
        self
    }
}

/// Persistent interaction state for a disclosure header.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub interact: Interact,
    show_focus_ring: bool,
}

impl State {
    pub const fn new() -> Self {
        Self { interact: Interact::new(), show_focus_ring: false }
    }
}

/// Per-frame output from [`handle_input`] / [`handle_input_focused`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub toggled: bool,
    pub next_open: bool,
    pub hovered: bool,
    pub effects: FrameEffects,
}

/// Measured & placed disclosure geometry for Phase 2 → Phase 3.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub header_rect: Rect,
    pub chevron_center: Pos2,
    pub leading_center: Option<Pos2>,
    pub title: (ShapedText, Pos2),
    pub summary: Option<(ShapedText, Pos2)>,
    pub meta_badge: Option<badge::Layout>,
    pub meta_text: Option<(ShapedText, Pos2)>,
    pub body_rect: Option<Rect>,
    pub guide_x: f32,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }

    pub fn body_origin(&self) -> Option<Pos2> {
        self.body_rect.map(|r| r.min)
    }

    pub fn body_width(&self) -> f32 {
        self.body_rect.map_or(0.0, |r| r.width())
    }
}

pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    handle_input_focused(state, props, layout, input, false)
}

pub fn handle_input_focused(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
    focused: bool,
) -> Output {
    state.show_focus_ring = focused && input.keyboard_focus_visible && !props.disabled;
    let step = state
        .interact
        .handle_input(layout.map(|l| l.header_rect), !props.disabled, focused, input);
    let kb_activate = focused && !props.disabled && is_activate_key(input);
    let toggled = step.clicked || kb_activate;
    let mut effects = step.effects;
    if toggled {
        effects.request_repaint();
    }
    Output {
        toggled,
        next_open: if toggled { !props.open } else { props.open },
        hovered: step.hovered,
        effects,
    }
}

/// Lay out the disclosure header at `origin` across `width`, reserving an indented
/// `body_height` slot underneath when `props.open` is true and `body_height > 0.0`.
pub fn layout(
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    body_height: f32,
    m: &MeasureCtx<'_>,
) -> Layout {
    let header_h = if props.compact { COMPACT_HEADER_HEIGHT } else { HEADER_HEIGHT };
    let header_rect = Rect::from_min_size(origin, vec2(width.max(40.0), header_h));
    let cy = header_rect.center().y;
    let pad_x = Space::S8.pts();

    let chevron_x = header_rect.left() + pad_x + 5.0;
    let chevron_center = pos2(chevron_x, cy);
    let mut x = chevron_x + 5.0 + Space::S8.pts();

    let leading_center = match props.leading {
        Leading::None => None,
        Leading::Dot(_) => {
            let c = pos2(x + 4.0, cy);
            x += 8.0 + Space::S8.pts();
            Some(c)
        }
        Leading::Spinner(_) => {
            let c = pos2(x + 6.0, cy);
            x += 12.0 + Space::S8.pts();
            Some(c)
        }
        Leading::Icon(_, _) => {
            let c = pos2(x + 6.5, cy);
            x += 13.0 + Space::S8.pts();
            Some(c)
        }
    };

    // Reserve right-aligned meta badge or caption before shaping title + summary.
    let mut right_edge = header_rect.right() - pad_x;
    let (meta_badge, meta_text) = match props.meta {
        Some(meta) if props.meta_as_badge => {
            let bp = badge::Props::new(meta, props.meta_tone);
            let measured = badge::measure(&bp, m);
            let bw = measured.rect.width();
            let bh = measured.rect.height();
            let bx = (right_edge - bw).max(x + 24.0);
            let placed = measured.at(pos2(bx, (cy - bh * 0.5).round()));
            right_edge = bx - Space::S8.pts();
            (Some(placed), None)
        }
        Some(meta) => {
            let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), meta, 160.0, 1);
            let mx = (right_edge - sh.width()).max(x + 24.0);
            let my = sh.metrics.box_top_for_optical_center(cy);
            right_edge = mx - Space::S8.pts();
            (None, Some((sh, pos2(mx, my))))
        }
        None => (None, None),
    };

    let avail = (right_edge - x).max(20.0);
    let title_role = if props.compact { TextRole::Caption } else { TextRole::Body };
    let title_sh = shape_role(m, title_role, Some(Weight::Strong), props.title, avail, 1);
    let title_pos = pos2(x, title_sh.metrics.box_top_for_optical_center(cy));
    let after_title = x + title_sh.width() + Space::S8.pts();

    let summary = props.summary.and_then(|text| {
        let rem = right_edge - after_title;
        if rem < 24.0 {
            return None;
        }
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), text, rem, 1);
        let pos = pos2(after_title, sh.metrics.box_top_for_optical_center(cy));
        Some((sh, pos))
    });

    let body_rect = if props.open && body_height > 0.0 {
        let bx = origin.x + BODY_INDENT;
        let bw = (width - BODY_INDENT).max(20.0);
        Some(Rect::from_min_size(pos2(bx, header_rect.bottom() + props.body_gap), vec2(bw, body_height)))
    } else {
        None
    };

    let total_h = match body_rect {
        Some(br) => br.bottom() - origin.y,
        None => header_h,
    };

    Layout {
        rect: Rect::from_min_size(origin, vec2(width.max(40.0), total_h)),
        header_rect,
        chevron_center,
        leading_center,
        title: (title_sh, title_pos),
        summary,
        meta_badge,
        meta_text,
        body_rect,
        guide_x: chevron_x.round(),
    }
}

/// Paint the disclosure header and optional guide rail, then invoke `paint_body`
/// inside the indented body rect when open.
pub fn paint_with_body(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
    paint_body: impl FnOnce(Rect, &mut PaintCtx<'_>),
) {
    paint_header(state, props, layout, cs, p);
    if let Some(body_rect) = layout.body_rect {
        if props.guide_line {
            let rail_top = layout.header_rect.bottom() + 2.0;
            let rail_bottom = body_rect.bottom() - 2.0;
            if rail_bottom > rail_top {
                let stroke_color = if cs.contrast == Contrast::High {
                    cs.neutral.border
                } else {
                    cs.neutral.border_subtle
                };
                p.line_segment(
                    [pos2(layout.guide_x, rail_top), pos2(layout.guide_x, rail_bottom)],
                    Stroke::new(1.0, stroke_color),
                );
            }
        }
        paint_body(body_rect, p);
    }
}

/// Paint only the disclosure header row.
pub fn paint_header(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let hovered = state.interact.hovered() && !props.disabled;
    let pressed = state.interact.pressed() && !props.disabled;
    let r = Radii::CHIP;

    if pressed {
        p.rect_filled(layout.header_rect, r, cs.neutral.fill_active);
    } else if hovered {
        let hover_fill = match props.ground {
            SurfaceGround::Elevated => cs.neutral.fill_hover,
            _ => cs.neutral.fill,
        };
        p.rect_filled(layout.header_rect, r, hover_fill);
    }
    if cs.contrast == Contrast::High && (hovered || pressed) {
        p.rect_stroke(layout.header_rect, r, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
    }

    let glyph = if props.open { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
    let chev_color = if props.disabled {
        Ink::Tertiary.resolve(cs)
    } else if hovered || props.open {
        Ink::Secondary.resolve(cs)
    } else {
        Ink::Tertiary.resolve(cs)
    };
    paint_icon_centered(p, layout.chevron_center, glyph, 11.0, IconVariant::Regular, chev_color);

    if let Some(c) = layout.leading_center {
        match props.leading {
            Leading::None => {}
            Leading::Dot(tone) => {
                paint_status_dot(p, c, 3.5, tone, cs);
            }
            Leading::Spinner(tone) => {
                let (_, _, _, solid) = tone.colors(cs);
                paint_spinner(p, c, 5.0, p.time, solid, Some(cs.neutral.border_subtle));
            }
            Leading::Icon(icon, tone) => {
                let (_, _, ink, _) = tone.colors(cs);
                paint_icon_centered(p, c, icon, 13.0, IconVariant::Regular, ink);
            }
        }
    }

    let title_color = if props.disabled {
        Ink::Tertiary.resolve(cs)
    } else if hovered || props.open {
        Ink::Primary.resolve(cs)
    } else {
        Ink::Secondary.resolve(cs)
    };
    layout.title.0.paint_at(p, layout.title.1, title_color);

    if let Some((sum_sh, sum_pos)) = &layout.summary {
        sum_sh.paint_at(p, *sum_pos, Ink::Tertiary.resolve(cs));
    }

    if let Some(badge_lay) = &layout.meta_badge {
        if let Some(meta) = props.meta {
            let bp = badge::Props::new(meta, props.meta_tone);
            badge::paint(&bp, badge_lay, cs, p);
        }
    } else if let Some((meta_sh, meta_pos)) = &layout.meta_text {
        meta_sh.paint_at(p, *meta_pos, Ink::Tertiary.resolve(cs));
    }

    if state.show_focus_ring {
        paint_focus_halo(p, layout.header_rect, r, cs);
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers, vec2};
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::tokens::ThemeSeed;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = workspace_rs::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn disclosure_toggles_on_click_and_keyboard_and_computes_body_rect() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let closed_props = Props::new("4 tool calls", false)
            .summary("Read 2, Searched 1, Listed 1")
            .meta("82 ms · 4×")
            .guide_line(true);
        let lay_closed = layout(&closed_props, pos2(10.0, 20.0), 360.0, 80.0, &m);
        assert!(lay_closed.body_rect.is_none());
        assert_eq!(lay_closed.rect.height(), HEADER_HEIGHT);

        let mut st = State::new();
        let click = FrameInput::idle(1.0, 0.016, vec2(500.0, 400.0))
            .with_primary_down(lay_closed.header_rect.center(), true);
        let _ = handle_input(&mut st, &closed_props, Some(&lay_closed), &click);
        let rel = FrameInput::idle(1.02, 0.016, vec2(500.0, 400.0))
            .with_primary_release(lay_closed.header_rect.center());
        let out = handle_input(&mut st, &closed_props, Some(&lay_closed), &rel);
        assert!(out.toggled);
        assert!(out.next_open);

        let open_props = Props::new("4 tool calls", true).guide_line(true);
        let lay_open = layout(&open_props, pos2(10.0, 20.0), 360.0, 80.0, &m);
        let body = lay_open.body_rect.expect("open disclosure reserves body rect");
        assert_eq!(body.left(), 10.0 + BODY_INDENT);
        assert_eq!(body.height(), 80.0);

        let kb = FrameInput::idle(1.1, 0.016, vec2(500.0, 400.0)).with_key(Key::Space, Modifiers::NONE);
        let out_kb = handle_input_focused(&mut st, &open_props, Some(&lay_open), &kb, true);
        assert!(out_kb.toggled);
        assert!(!out_kb.next_open);

        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("disc_smoke"),
        ));
        let mut p = PaintCtx::new(painter, 1.1);
        paint_with_body(&st, &open_props, &lay_open, &cs, &mut p, |_, _| {});
    }
}
