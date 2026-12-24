//! Assistant reply frame wrapping a measured prose slot, optional error callout, and hover/touch Copy and Fork bar.
//!
//! # Goals & Challenges
//!
//! Assistant replies carry long-form markdown prose rendered by `MdEdit`, an
//! occasional partial-turn or provider error callout, and a quiet bottom action
//! bar (`Copy`, `Fork`) that should stay invisible while streaming or at rest
//! so the reading column stays completely calm.
//!
//! # Alternatives Considered
//!
//! Putting assistant prose inside a card box makes multi-paragraph answers feel
//! cramped and competes visually with user prompt bubbles.
//!
//! Keeping assistant prose directly on `Canvas`, embedding an optional
//! accent-rail `controls::callout` only when a turn fails, and fading compact
//! ghost `Copy` / `Fork` actions below the reply preserves document-grade
//! reading clarity.
//!
//! # Approach
//!
//! Accept a pre-measured `content_height: f32` (from `MdEdit::measure`) to
//! place `layout.content_rect` cleanly at full column width. Append an optional
//! `Tone::Danger` `callout` below the prose when `error_title` is set, followed
//! by a `PresenceStyle::FADE` bottom bar holding compact ghost `Copy` (with
//! width-locked checkmark feedback) and `Fork` buttons plus an optional
//! timestamp caption. While `streaming` is true, suppress the action bar so it
//! never distracts from incoming tokens.
//!
//! # Implementation
//!
//! Strict 3-phase `handle_input` -> `layout` -> `paint` / `paint_with_slot`
//! composes `primitives::button` and `controls::callout` with zero hardcoded
//! colors and zero-CPU idle frames once hover fades settle.
//!
//! ```ignore
//! let props = assistant_reply::Props::new(prose_h).timestamp("9:14 AM");
//! let out = assistant_reply::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = assistant_reply::layout(&props, origin, col_w, m);
//! assistant_reply::paint_with_slot(&state, &props, &lay, cs, p, |rect, p| paint_md(rect, p));
//! ```

use egui::{Pos2, Rect, pos2, vec2};

use crate::controls::callout;
use crate::core::{
    FrameEffects, FrameInput, MeasureCtx, PaintCtx, Presence, PresenceStyle, Size as BoxSize,
};
use crate::phosphor;
use crate::primitives::button::{self, Variant};
use crate::primitives::status::Tone;
use crate::tokens::{ColorSystem, Ink, ShapedText, Space, TextRole, Weight, shape_role};

const CALLOUT_GAP_Y: f32 = Space::S12.pts();
const FOOTER_GAP_Y: f32 = Space::S4.pts();
const BTN_GAP: f32 = Space::Micro.pts();

/// Declarative configuration for an assistant reply frame (`assistant_reply::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    /// Pre-measured prose height (for example from `MdEdit::measure`).
    pub content_height: f32,
    /// Optional fallback prose text painted when using [`paint`] without a slot callback.
    pub preview_text: Option<&'a str>,
    /// Optional error callout title shown underneath the reply (e.g. `"Response interrupted"`).
    pub error_title: Option<&'a str>,
    /// Optional error detail paragraph inside the error callout.
    pub error_detail: Option<&'a str>,
    /// Optional action label on the error callout (e.g. `"Retry"`).
    pub error_retry_label: Option<&'a str>,
    /// Optional subtle footer timestamp (e.g. `"9:14 AM"`).
    pub timestamp: Option<&'a str>,
    /// Suppresses the action bar while tokens are actively streaming in.
    pub streaming: bool,
    pub show_copy: bool,
    pub show_fork: bool,
    /// Keep the action bar visible without pointer hover (touch / active turn).
    pub touch_reveal: bool,
}

impl<'a> Props<'a> {
    pub const fn new(content_height: f32) -> Self {
        Self {
            content_height,
            preview_text: None,
            error_title: None,
            error_detail: None,
            error_retry_label: None,
            timestamp: None,
            streaming: false,
            show_copy: true,
            show_fork: true,
            touch_reveal: false,
        }
    }

    pub const fn preview_text(mut self, text: &'a str) -> Self {
        self.preview_text = Some(text);
        self
    }

    pub const fn error(
        mut self,
        title: &'a str,
        detail: Option<&'a str>,
        retry_label: Option<&'a str>,
    ) -> Self {
        self.error_title = Some(title);
        self.error_detail = detail;
        self.error_retry_label = retry_label;
        self
    }

    pub const fn timestamp(mut self, timestamp: &'a str) -> Self {
        self.timestamp = Some(timestamp);
        self
    }

    pub const fn streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }

    pub const fn actions(mut self, copy: bool, fork: bool) -> Self {
        self.show_copy = copy;
        self.show_fork = fork;
        self
    }

    pub const fn touch_reveal(mut self, reveal: bool) -> Self {
        self.touch_reveal = reveal;
        self
    }

    pub const fn has_actions(&self) -> bool {
        !self.streaming && (self.show_copy || self.show_fork)
    }

    fn error_callout_props(&self) -> Option<callout::Props<'a>> {
        let title = self.error_title?;
        let mut p = callout::Props::new(Tone::Danger, title).with_default_icon();
        if let Some(body) = self.error_detail {
            p = p.body(body);
        }
        if let Some(act) = self.error_retry_label {
            p = p.action_label(act);
        }
        Some(p)
    }
}

/// Persistent hover, action button, and error-callout state across frames.
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub hovered: bool,
    pub rail_presence: Presence,
    pub copy_btn: button::State,
    pub fork_btn: button::State,
    pub error_callout: callout::State,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub const fn new() -> Self {
        Self {
            hovered: false,
            rail_presence: Presence::new(false, PresenceStyle::FADE),
            copy_btn: button::State::new(),
            fork_btn: button::State::new(),
            error_callout: callout::State::new(),
        }
    }
}

/// Per-frame events emitted by [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub copy_clicked: bool,
    pub fork_clicked: bool,
    pub retry_clicked: bool,
    pub hovered: bool,
    pub effects: FrameEffects,
}

/// Placed geometry produced by [`layout`] for Phase 3 paint and hit-testing.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub content_rect: Rect,
    pub preview: Option<(ShapedText, Pos2)>,
    pub error_callout: Option<callout::Layout>,
    pub footer_rect: Rect,
    pub copy_btn: Option<button::Layout>,
    pub fork_btn: Option<button::Layout>,
    pub timestamp: Option<(ShapedText, Pos2)>,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }
}

fn copy_props() -> button::Props<'static> {
    button::Props::icon_only(Variant::Ghost, phosphor::COPY)
        .compact()
        .copy_feedback(true)
}

fn fork_props() -> button::Props<'static> {
    button::Props::icon_only(Variant::Ghost, phosphor::GIT_BRANCH).compact()
}

/// **Phase 1 — Input (`&mut State`)**.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    let mut out = Output::default();

    let prev_hovered = state.hovered;
    state.hovered = layout
        .zip(input.pointer.pos)
        .is_some_and(|(l, pt)| l.rect.contains(pt));
    out.hovered = state.hovered;
    if state.hovered != prev_hovered {
        out.effects.request_repaint();
    }

    if let Some(co_props) = props.error_callout_props() {
        let r = callout::handle_input(
            &mut state.error_callout,
            &co_props,
            layout.and_then(|l| l.error_callout.as_ref()),
            input,
        );
        out.effects.merge(r.effects);
        out.retry_clicked = r.action_clicked;
    }

    let rail_open = props.has_actions() && (state.hovered || props.touch_reveal);
    let was_open = state.rail_presence.is_open();
    state.rail_presence.set_open(rail_open, input.time);
    if rail_open != was_open {
        out.effects.request_repaint();
    }

    let btn_input = if rail_open {
        input.clone()
    } else {
        input.occlude_pointer()
    };

    if !props.streaming && props.show_copy {
        let r = button::handle_input(
            &mut state.copy_btn,
            &copy_props(),
            layout.and_then(|l| l.copy_btn.as_ref()),
            &btn_input,
        );
        out.effects.merge(r.effects);
        out.copy_clicked = r.clicked;
    }
    if !props.streaming && props.show_fork {
        let r = button::handle_input(
            &mut state.fork_btn,
            &fork_props(),
            layout.and_then(|l| l.fork_btn.as_ref()),
            &btn_input,
        );
        out.effects.merge(r.effects);
        out.fork_clicked = r.clicked;
    }

    out
}

/// **Phase 2 — Measure & Layout (`&Props`, pure)**.
pub fn layout(props: &Props<'_>, origin: Pos2, width: f32, m: &MeasureCtx<'_>) -> Layout {
    let w = width.max(120.0);
    let mut y = origin.y;

    let preview_shaped = props.preview_text.map(|txt| {
        shape_role(m, TextRole::Body, Some(Weight::Regular), txt, w, 24)
    });
    let prose_h = if props.content_height > 0.5 {
        props.content_height
    } else {
        preview_shaped.as_ref().map_or(0.0, |s| s.height())
    };
    let content_rect = Rect::from_min_size(pos2(origin.x, y), vec2(w, prose_h));
    let preview = preview_shaped.map(|sh| (sh, content_rect.min));
    y = content_rect.bottom();

    let error_callout = props.error_callout_props().map(|co_props| {
        if prose_h > 0.5 {
            y += CALLOUT_GAP_Y;
        }
        let co = callout::layout(&co_props, pos2(origin.x, y), w, m);
        y = co.rect.bottom();
        co
    });

    let has_actions = props.has_actions();
    let footer_top = y + FOOTER_GAP_Y;
    let btn_h = button::Size::Compact.height();
    let mut x = origin.x;

    let copy_btn = if has_actions && props.show_copy {
        let lay = button::measure(&copy_props(), m).at(pos2(x, footer_top));
        x = lay.rect.right() + BTN_GAP;
        Some(lay)
    } else {
        None
    };

    let fork_btn = if has_actions && props.show_fork {
        let lay = button::measure(&fork_props(), m).at(pos2(x, footer_top));
        x = lay.rect.right() + BTN_GAP;
        Some(lay)
    } else {
        None
    };

    let timestamp = props.timestamp.filter(|t| !t.is_empty()).map(|t| {
        let tx = if has_actions { x + Space::S8.pts() } else { origin.x };
        let max_tw = (origin.x + w - tx).max(40.0);
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), t, max_tw, 1);
        let cy = if has_actions { footer_top + btn_h * 0.5 } else { footer_top + sh.height() * 0.5 };
        let ty = sh.metrics.box_top_for_optical_center(cy);
        (sh, pos2(tx, ty))
    });

    let footer_h = if has_actions {
        btn_h
    } else if let Some((sh, _)) = &timestamp {
        sh.height()
    } else {
        0.0
    };
    let footer_rect = Rect::from_min_size(pos2(origin.x, footer_top), vec2(w, footer_h));
    let bottom = if footer_h > 0.0 { footer_rect.bottom() } else { y };

    Layout {
        rect: Rect::from_min_max(origin, pos2(origin.x + w, bottom)),
        content_rect,
        preview,
        error_callout,
        footer_rect,
        copy_btn,
        fork_btn,
        timestamp,
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** with a caller-owned
/// prose slot closure (`|content_rect, p|`).
pub fn paint_with_slot(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
    paint_slot: impl FnOnce(Rect, &mut PaintCtx<'_>),
) {
    paint_slot(layout.content_rect, p);

    if let (Some(co_props), Some(co_lay)) = (props.error_callout_props(), &layout.error_callout) {
        callout::paint(&state.error_callout, &co_props, co_lay, cs, p);
    }

    if props.has_actions() {
        p.with_presence(&state.rail_presence, |p| {
            if let Some(bl) = &layout.copy_btn {
                button::paint(&state.copy_btn, &copy_props(), bl, cs, p);
            }
            if let Some(bl) = &layout.fork_btn {
                button::paint(&state.fork_btn, &fork_props(), bl, cs, p);
            }
        });
    }

    if let Some((sh, pos)) = &layout.timestamp {
        sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** rendering
/// `props.preview_text` (when provided) inside `layout.content_rect`.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    paint_with_slot(state, props, layout, cs, p, |_, p| {
        if let Some((sh, pos)) = &layout.preview {
            sh.paint_at(p, *pos, Ink::Primary.resolve(cs));
        }
    });
}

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
    fn hover_reveals_copy_and_fork_and_error_callout_retries() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::new(68.0)
            .error("Stream interrupted", Some("Connection reset by peer."), Some("Retry"))
            .timestamp("9:14 AM");
        let lay = layout(&props, pos2(16.0, 20.0), 460.0, &m);
        assert_eq!(lay.content_rect.height(), 68.0);
        assert!(lay.error_callout.is_some());
        assert!(lay.copy_btn.is_some());
        assert!(lay.fork_btn.is_some());

        let mut st = State::new();
        let hover_in = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0))
            .with_pointer(lay.content_rect.center());
        let o1 = handle_input(&mut st, &props, Some(&lay), &hover_in);
        assert!(o1.hovered);
        assert!(st.rail_presence.is_open());

        // Click Copy button.
        let copy_c = lay.copy_btn.as_ref().unwrap().rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.05, 0.016, vec2(800.0, 600.0)).with_primary_down(copy_c, true),
        );
        let o2 = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0)).with_primary_release(copy_c),
        );
        assert!(o2.copy_clicked);

        // Click Retry on the embedded error callout.
        let retry_c = lay
            .error_callout
            .as_ref()
            .unwrap()
            .action_btn
            .as_ref()
            .unwrap()
            .rect
            .center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.2, 0.016, vec2(800.0, 600.0)).with_primary_down(retry_c, true),
        );
        let o3 = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.25, 0.016, vec2(800.0, 600.0)).with_primary_release(retry_c),
        );
        assert!(o3.retry_clicked);
    }

    #[test]
    fn streaming_suppresses_action_bar() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::new(40.0).streaming(true);
        let lay = layout(&props, pos2(0.0, 0.0), 400.0, &m);
        assert!(lay.copy_btn.is_none());
        assert!(lay.fork_btn.is_none());
        assert_eq!(lay.rect.height(), 40.0);
    }
}
