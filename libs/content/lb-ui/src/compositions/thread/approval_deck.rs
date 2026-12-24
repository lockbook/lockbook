//! Floating tool/permission approval deck sitting above the composer with queue badge, code-preview slot, and keyboard-hinted actions.
//!
//! # Goals & Challenges
//!
//! When an agent pauses on an `Ask`-policy vault action or shell command, users
//! need to inspect the target scope or code snippet and approve or deny in a
//! single glance—without modal dialogs blocking the transcript or stacked cards
//! swallowing the composer when multiple approvals queue up.
//!
//! # Alternatives Considered
//!
//! Showing a modal dialog interrupts scrolling back through the thread to check
//! context, while rendering every queued approval vertically pushes the whole
//! transcript out of view.
//!
//! A single floating elevated deck anchored above the composer with a `"1 of 3"`
//! queue pill, optional code-preview slot, and keyboard-hinted `Allow` /
//! `Allow always` / `Deny` buttons keeps context readable and decisions fast.
//!
//! # Approach
//!
//! Render on a borderless `paint_card` elevated surface (`Radii::SURFACE`,
//! automatic `1pt` border in High Contrast). The header pairs a subtle icon,
//! scannable 1-line title, scope subtitle, and an optional warning pill badge
//! whenever `queue_len > 1`. An optional recessed `SurfaceGround::Chrome` well
//! (`Radii::inner`) exposes `layout.code_slot` for pre-measured syntax-colored
//! diffs or renders `code_preview_text` directly. The footer composes Tier 1
//! `button` controls (`Primary` Allow, optional `Secondary` Allow always/folder,
//! and `GhostDanger` Deny) with optional `Return` / `Esc` keyboard shortcuts.
//!
//! # Implementation
//!
//! Strict 3-phase `handle_input` -> `layout` -> `paint` / `paint_with_code_slot`
//! returns a single typed `Option<Decision>` (`Allow`, `AllowAlways`, `Deny`)
//! and stays zero-CPU when idle.
//!
//! ```ignore
//! let props = approval_deck::Props::new("Edit note")
//!     .scope("/engineering/q4/sync-architecture.md")
//!     .queue(0, 3)
//!     .allow_always_label("Allow folder");
//! let out = approval_deck::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = approval_deck::layout(&props, origin, width, m);
//! approval_deck::paint(&state, &props, &lay, cs, p);
//! ```

use egui::{Key, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::phosphor;
use crate::primitives::button::{self, Variant};
use crate::primitives::status::{Tone, badge};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole,
    Weight, paint_card, paint_icon_centered, shape_role,
};

const PAD_X: f32 = Space::S16.pts();
const PAD_Y: f32 = Space::S12.pts();
const CODE_PAD: f32 = Space::S12.pts();
const ICON_SIZE: f32 = 16.0;

/// User decision emitted when an approval action is activated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    AllowAlways,
    Deny,
}

/// Declarative configuration for a floating approval deck (`approval_deck::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub title: &'a str,
    pub scope: Option<&'a str>,
    pub icon: &'static str,
    /// Zero-based index of the current approval in the queue.
    pub queue_index: usize,
    /// Total queued approvals (`<= 1` hides the count badge).
    pub queue_len: usize,
    /// Pre-measured height for an embedded host-rendered code/diff preview slot.
    pub code_preview_height: Option<f32>,
    /// Optional mono preview text painted inside the recessed well when no
    /// custom slot closure is supplied.
    pub code_preview_text: Option<&'a str>,
    pub allow_label: &'a str,
    pub allow_always_label: Option<&'a str>,
    pub deny_label: &'a str,
    pub allow_shortcut: Option<&'a str>,
    pub allow_always_shortcut: Option<&'a str>,
    pub deny_shortcut: Option<&'a str>,
    /// When true, `Enter` emits `Decision::Allow`, `Shift+Enter` emits
    /// `Decision::AllowAlways` (if enabled), and `Escape` emits `Decision::Deny`.
    pub keyboard_active: bool,
}

impl<'a> Props<'a> {
    pub const fn new(title: &'a str) -> Self {
        Self {
            title,
            scope: None,
            icon: phosphor::LOCK_SIMPLE,
            queue_index: 0,
            queue_len: 1,
            code_preview_height: None,
            code_preview_text: None,
            allow_label: "Allow",
            allow_always_label: None,
            deny_label: "Deny",
            allow_shortcut: Some("Return"),
            allow_always_shortcut: None,
            deny_shortcut: Some("Esc"),
            keyboard_active: false,
        }
    }

    pub const fn scope(mut self, scope: &'a str) -> Self {
        self.scope = Some(scope);
        self
    }

    pub const fn icon(mut self, icon: &'static str) -> Self {
        self.icon = icon;
        self
    }

    pub const fn queue(mut self, index: usize, len: usize) -> Self {
        self.queue_index = index;
        self.queue_len = len;
        self
    }

    pub const fn code_preview_height(mut self, height: f32) -> Self {
        self.code_preview_height = Some(height);
        self
    }

    pub const fn code_preview_text(mut self, text: &'a str) -> Self {
        self.code_preview_text = Some(text);
        self
    }

    pub const fn allow_label(mut self, label: &'a str) -> Self {
        self.allow_label = label;
        self
    }

    pub const fn allow_always_label(mut self, label: &'a str) -> Self {
        self.allow_always_label = Some(label);
        self
    }

    pub const fn deny_label(mut self, label: &'a str) -> Self {
        self.deny_label = label;
        self
    }

    pub const fn shortcuts(
        mut self,
        allow: Option<&'a str>,
        allow_always: Option<&'a str>,
        deny: Option<&'a str>,
    ) -> Self {
        self.allow_shortcut = allow;
        self.allow_always_shortcut = allow_always;
        self.deny_shortcut = deny;
        self
    }

    pub const fn keyboard_active(mut self, active: bool) -> Self {
        self.keyboard_active = active;
        self
    }

    fn allow_props(&self) -> button::Props<'a> {
        let mut p = button::Props::new(Variant::Primary).label(self.allow_label).compact();
        if let Some(sc) = self.allow_shortcut {
            p = p.shortcut(sc);
        }
        p
    }

    fn allow_always_props(&self) -> Option<button::Props<'a>> {
        let label = self.allow_always_label?;
        let mut p = button::Props::new(Variant::Secondary).label(label).compact();
        if let Some(sc) = self.allow_always_shortcut {
            p = p.shortcut(sc);
        }
        Some(p)
    }

    fn deny_props(&self) -> button::Props<'a> {
        let mut p = button::Props::new(Variant::GhostDanger).label(self.deny_label).compact();
        if let Some(sc) = self.deny_shortcut {
            p = p.shortcut(sc);
        }
        p
    }
}

/// Persistent button states for an approval deck.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub allow_btn: button::State,
    pub allow_always_btn: button::State,
    pub deny_btn: button::State,
}

impl State {
    pub const fn new() -> Self {
        Self {
            allow_btn: button::State::new(),
            allow_always_btn: button::State::new(),
            deny_btn: button::State::new(),
        }
    }
}

/// Per-frame output emitted by [`handle_input`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub decision: Option<Decision>,
    pub consumed_keyboard: bool,
    pub effects: FrameEffects,
}

/// Measured & placed layout for an approval deck.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub icon_center: Pos2,
    pub title: (ShapedText, Pos2),
    pub scope: Option<(ShapedText, Pos2)>,
    pub queue_badge: Option<(String, badge::Layout)>,
    pub code_well: Option<Rect>,
    /// Inner measured rect for a host-painted code or diff preview.
    pub code_slot: Option<Rect>,
    pub code_preview: Option<(ShapedText, Pos2)>,
    pub allow_btn: button::Layout,
    pub allow_always_btn: Option<button::Layout>,
    pub deny_btn: button::Layout,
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

    let r_allow = button::handle_input(
        &mut state.allow_btn,
        &props.allow_props(),
        layout.map(|l| &l.allow_btn),
        input,
    );
    out.effects.merge(r_allow.effects);
    if r_allow.clicked {
        out.decision = Some(Decision::Allow);
    }

    if let Some(aa_props) = props.allow_always_props() {
        let r_aa = button::handle_input(
            &mut state.allow_always_btn,
            &aa_props,
            layout.and_then(|l| l.allow_always_btn.as_ref()),
            input,
        );
        out.effects.merge(r_aa.effects);
        if r_aa.clicked && out.decision.is_none() {
            out.decision = Some(Decision::AllowAlways);
        }
    }

    let r_deny = button::handle_input(
        &mut state.deny_btn,
        &props.deny_props(),
        layout.map(|l| &l.deny_btn),
        input,
    );
    out.effects.merge(r_deny.effects);
    if r_deny.clicked && out.decision.is_none() {
        out.decision = Some(Decision::Deny);
    }

    if props.keyboard_active && out.decision.is_none() {
        if input.key_pressed(Key::Escape) {
            out.decision = Some(Decision::Deny);
            out.consumed_keyboard = true;
            out.effects.request_repaint();
        } else if props.allow_always_label.is_some()
            && input
                .keys
                .iter()
                .any(|k| k.key == Key::Enter && k.modifiers.shift && !k.modifiers.command && !k.modifiers.alt)
        {
            out.decision = Some(Decision::AllowAlways);
            out.consumed_keyboard = true;
            out.effects.request_repaint();
        } else if input.key_pressed(Key::Enter) {
            out.decision = Some(Decision::Allow);
            out.consumed_keyboard = true;
            out.effects.request_repaint();
        }
    }

    out
}

/// **Phase 2 — Measure & Layout (`&Props`, pure)**.
pub fn layout(props: &Props<'_>, origin: Pos2, width: f32, m: &MeasureCtx<'_>) -> Layout {
    let w = width.max(240.0);
    let inner_x = origin.x + PAD_X;
    let inner_w = (w - PAD_X * 2.0).max(160.0);
    let mut y = origin.y + PAD_Y;

    // Header row: leading icon + title/scope + optional "1 of 3" queue pill badge.
    let queue_badge = if props.queue_len > 1 {
        let label = format!("{} of {}", props.queue_index + 1, props.queue_len);
        let bp = badge::Props::new(&label, Tone::Warning).with_dot();
        let bm = badge::measure(&bp, m);
        let bx = (inner_x + inner_w - bm.rect.width()).max(inner_x + 80.0);
        Some((label, bm.at(pos2(bx, y))))
    } else {
        None
    };

    let text_left = inner_x + ICON_SIZE + Space::S8.pts();
    let title_right = queue_badge
        .as_ref()
        .map_or(inner_x + inner_w, |(_, bl)| bl.rect.left() - Space::S8.pts());
    let title_w = (title_right - text_left).max(60.0);

    let title_sh = shape_role(m, TextRole::Body, Some(Weight::Strong), props.title, title_w, 1);
    let title_h = title_sh.height();
    let icon_center = pos2(inner_x + ICON_SIZE * 0.5, y + title_h * 0.5);
    let title = (title_sh, pos2(text_left, y));
    y += title_h;

    let scope = props.scope.filter(|s| !s.is_empty()).map(|s| {
        y += Space::Micro.pts();
        let scope_w = (inner_x + inner_w - text_left).max(60.0);
        let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), s, scope_w, 2);
        let pos = pos2(text_left, y);
        y += sh.height();
        (sh, pos)
    });

    if let Some((_, bl)) = &queue_badge {
        y = y.max(bl.rect.bottom());
    }

    // Optional code/diff preview well.
    let (code_well, code_slot, code_preview) =
        if props.code_preview_height.is_some() || props.code_preview_text.is_some() {
            y += Space::S12.pts();
            let slot_w = (inner_w - CODE_PAD * 2.0).max(80.0);
            let preview_sh = props.code_preview_text.map(|txt| {
                shape_role(m, TextRole::Mono, Some(Weight::Regular), txt, slot_w, 10)
            });
            let slot_h = props
                .code_preview_height
                .unwrap_or_else(|| preview_sh.as_ref().map_or(36.0, |s| s.height()))
                .max(24.0);
            let well = Rect::from_min_size(pos2(inner_x, y), vec2(inner_w, slot_h + CODE_PAD * 2.0));
            let slot = Rect::from_min_size(pos2(inner_x + CODE_PAD, y + CODE_PAD), vec2(slot_w, slot_h));
            let preview = preview_sh.map(|s| (s, slot.min));
            y = well.bottom();
            (Some(well), Some(slot), preview)
        } else {
            (None, None, None)
        };

    // Action row: Allow, optional Allow always, and right-aligned Deny (wrapping cleanly if narrow).
    y += Space::S12.pts();
    let allow_m = button::measure(&props.allow_props(), m);
    let allow_always_m = props.allow_always_props().map(|p| button::measure(&p, m));
    let deny_m = button::measure(&props.deny_props(), m);

    let gap = Space::S8.pts();
    let allow_btn = allow_m.at(pos2(inner_x, y));
    let mut row_x = allow_btn.rect.right() + gap;
    let mut row_y = y;

    let allow_always_btn = allow_always_m.map(|bm| {
        if row_x + bm.rect.width() > inner_x + inner_w {
            row_x = inner_x;
            row_y += button::Size::Compact.height() + Space::S4.pts();
        }
        let placed = bm.at(pos2(row_x, row_y));
        row_x = placed.rect.right() + gap;
        placed
    });

    let deny_w = deny_m.rect.width();
    let deny_btn = if row_x + deny_w <= inner_x + inner_w {
        deny_m.at(pos2((inner_x + inner_w - deny_w).max(row_x), row_y))
    } else {
        row_y += button::Size::Compact.height() + Space::S4.pts();
        deny_m.at(pos2(inner_x, row_y))
    };

    let bottom = deny_btn
        .rect
        .bottom()
        .max(allow_btn.rect.bottom())
        .max(allow_always_btn.as_ref().map_or(0.0, |b| b.rect.bottom()))
        + PAD_Y;

    Layout {
        rect: Rect::from_min_max(origin, pos2(origin.x + w, bottom)),
        icon_center,
        title,
        scope,
        queue_badge,
        code_well,
        code_slot,
        code_preview,
        allow_btn,
        allow_always_btn,
        deny_btn,
    }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** with a caller-owned
/// code/diff slot closure (`|code_slot, p|`).
pub fn paint_with_code_slot(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
    paint_code: impl FnOnce(Rect, &mut PaintCtx<'_>),
) {
    let radius = Radii::SURFACE;
    paint_card(p, layout.rect, radius, SurfaceGround::Elevated.fill(cs), cs);

    paint_icon_centered(
        p,
        layout.icon_center,
        props.icon,
        ICON_SIZE,
        IconVariant::Regular,
        cs.warning().ink,
    );
    layout.title.0.paint_at(p, layout.title.1, Ink::Primary.resolve(cs));
    if let Some((sh, pos)) = &layout.scope {
        sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
    }
    if let Some((lbl, bl)) = &layout.queue_badge {
        let bp = badge::Props::new(lbl, Tone::Warning).with_dot();
        badge::paint(&bp, bl, cs, p);
    }

    if let (Some(well), Some(slot)) = (layout.code_well, layout.code_slot) {
        let inner_r = Radii::inner(radius, Space::S4.pts());
        p.rect_filled(well, inner_r, SurfaceGround::Chrome.fill(cs));
        if cs.contrast == Contrast::High {
            p.rect_stroke(
                well,
                inner_r,
                Stroke::new(1.0, cs.neutral.border),
                StrokeKind::Inside,
            );
        }
        paint_code(slot, p);
    }

    button::paint(&state.allow_btn, &props.allow_props(), &layout.allow_btn, cs, p);
    if let (Some(aa_props), Some(aa_lay)) = (props.allow_always_props(), &layout.allow_always_btn) {
        button::paint(&state.allow_always_btn, &aa_props, aa_lay, cs, p);
    }
    button::paint(&state.deny_btn, &props.deny_props(), &layout.deny_btn, cs, p);
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** rendering
/// `props.code_preview_text` inside the recessed well when provided.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    paint_with_code_slot(state, props, layout, cs, p, |_, p| {
        if let Some((sh, pos)) = &layout.code_preview {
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
    fn queue_badge_code_slot_and_all_three_decisions_work() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let props = Props::new("Delete note")
            .scope("/engineering/drafts/old-notes.md")
            .queue(0, 3)
            .code_preview_text("await lb.delete(\"/engineering/drafts/old-notes.md\");")
            .allow_always_label("Allow folder")
            .keyboard_active(true);

        let lay = layout(&props, pos2(16.0, 16.0), 440.0, &m);
        assert_eq!(lay.queue_badge.as_ref().map(|(s, _)| s.as_str()), Some("1 of 3"));
        assert!(lay.code_slot.is_some());
        assert!(lay.allow_always_btn.is_some());

        let mut st = State::new();
        // Click Allow folder.
        let aa_c = lay.allow_always_btn.as_ref().unwrap().rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.0, 0.016, vec2(600.0, 400.0)).with_primary_down(aa_c, true),
        );
        let o1 = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.05, 0.016, vec2(600.0, 400.0)).with_primary_release(aa_c),
        );
        assert_eq!(o1.decision, Some(Decision::AllowAlways));

        // Keyboard Enter approves; Escape denies.
        let o_enter = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.1, 0.016, vec2(600.0, 400.0))
                .with_key(Key::Enter, egui::Modifiers::NONE),
        );
        assert_eq!(o_enter.decision, Some(Decision::Allow));
        assert!(o_enter.consumed_keyboard);

        let o_esc = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.2, 0.016, vec2(600.0, 400.0))
                .with_key(Key::Escape, egui::Modifiers::NONE),
        );
        assert_eq!(o_esc.decision, Some(Decision::Deny));
        assert!(o_esc.consumed_keyboard);
    }
}
