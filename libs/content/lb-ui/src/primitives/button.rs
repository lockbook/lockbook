//! Six earned variants, two desktop sizes, circular pills, and compound Split buttons.
//!
//! # Goals & Challenges
//!
//! Buttons carry almost every commitment in a desktop app—from quiet sidebar
//! icons to destructive confirmations and split create menus. When a library
//! exposes an unconstrained Emphasis × Tone × Size grid, unused cells creep in
//! and dilute hierarchy; when loading or copy-confirmation swaps labels,
//! neighboring controls jump.
//!
//! # Alternatives Considered
//!
//! A full 9-cell Emphasis × Tone matrix plus a 38pt web-hero Large size went
//! unused across Lockbook Desktop—zero sites needed Secondary Accent, Secondary
//! Danger, Ghost Accent, or Large.
//!
//! Hand-drawing the Folder Home split button and circular composer send button
//! outside the primitive duplicated hit-testing and palette rules.
//!
//! Six explicit variants, two desktop heights, a pill flag, and a first-class
//! Split button cover 100% of real usage with zero dead combinations.
//!
//! # Approach
//!
//! Collapse to six earned variants—Primary (restrained ink), PrimaryAccent (rare
//! brand highlight / circular Send), PrimaryDanger (final modal confirmation),
//! Secondary (neutral plate), Ghost (quiet chrome & sidebar icon toggles with
//! Duotone icon_morph), and GhostDanger (quiet destructive triggers)—across two
//! desktop heights: Compact (30pt, ~85% of chrome) and Default (34pt, dialogs &
//! forms).
//!
//! button::split composes two independent Interact hit zones on one shared plate
//! with an inset hairline divider (Folder Home's New note | ▾). Checkmarks and
//! spinners stay width-locked, and Props::from_action binds title, shortcut
//! chord, and enabled state directly from ActionCatalog.
//!
//! # Implementation
//!
//! button::{Props, State, Layout, Output} and button::split::{Props, State,
//! Layout, Output} follow the strict 3-phase split with 100% pre-baked
//! ColorSystem roles: Secondary and Split buttons render as borderless tonal
//! plates (neutral.fill) in Standard contrast and add crisp 1pt borders in High
//! Contrast.
//!
//! ```ignore
//! let props = button::Props::from_action(Variant::Primary, &spec);
//! let out = button::handle_input_focused(&mut btn, &props, last.as_ref(), focused, act, input);
//! let split_lay = button::split::layout(&split_props, origin, m);
//! button::split::paint(&split_state, &split_props, &split_lay, cs, p);
//! ```

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use workspace_rs::style::phosphor;

use crate::core::{ActionSpec, FrameEffects, FrameInput, KeyChord, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::primitives::interact::Interact;
use crate::primitives::status::paint_spinner;
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Radii, SHORTCUT_TOKEN_GAP, ShapedText, Space, TextRole,
    Weight, lerp_color, measure_icon, paint_focus_halo, paint_icon_centered, shape_role,
    shape_shortcut_token, shortcut_tokens, tactile_shadow,
};

/// How long a copy/confirm checkmark stays visible before fading back.
pub const FEEDBACK_SECS: f64 = 1.25;
const KBD_INLINE_GAP: f32 = SHORTCUT_TOKEN_GAP;

/// Lockbook's 6 earned button variants.
///
/// Replaces a 9-cell `Emphasis × Tone` Cartesian product so unused styles
/// (`Secondary × Accent`, `Secondary × Danger`, `Ghost × Accent`) cannot leak
/// into product surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Variant {
    /// Restrained inverted neutral ink — single default commit in a region.
    Primary,
    /// Vivid accent solid — rare brand highlight (Upgrade, Publish, circular Composer Send).
    PrimaryAccent,
    /// Solid danger — final destructive confirmation modal only.
    PrimaryDanger,
    /// Tactile neutral plate + 1pt border — sibling actions, cards, and Split buttons.
    #[default]
    Secondary,
    /// Quiet frameless chrome — toolbars, sidebar icons, inline actions, dismiss.
    Ghost,
    /// Quiet destructive trigger in settings, archive bars, and rows before confirmation.
    GhostDanger,
}

impl Variant {
    #[inline]
    pub const fn is_primary(self) -> bool {
        matches!(self, Self::Primary | Self::PrimaryAccent | Self::PrimaryDanger)
    }

    #[inline]
    pub const fn is_ghost(self) -> bool {
        matches!(self, Self::Ghost | Self::GhostDanger)
    }
}

/// Optical-scale desktop button heights (`30 / 34pt`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Size {
    /// 30pt — toolbars, sidebar headers, object bar, dense chrome.
    Compact,
    /// 34pt — dialogs, forms, onboarding CTAs.
    #[default]
    Default,
}

impl Size {
    pub const fn height(self) -> f32 {
        match self {
            Self::Compact => 30.0,
            Self::Default => 34.0,
        }
    }

    pub const fn text_role(self) -> TextRole {
        TextRole::Body
    }

    pub const fn font_size(self) -> f32 {
        self.text_role().size()
    }

    pub const fn line_height(self) -> f32 {
        self.text_role().line_height()
    }

    pub const fn icon_size(self) -> f32 {
        16.0
    }

    pub const fn text_pad_x(self) -> f32 {
        Space::S12.pts()
    }

    pub const fn icon_pad_x(self) -> f32 {
        Space::S8.pts()
    }

    pub const fn icon_gap(self) -> f32 {
        match self {
            Self::Compact => Space::S4.pts(),
            Self::Default => Space::S8.pts(),
        }
    }
}

/// Shortcut badge displayed inside a button — either a static display string
/// (`"⌘S"`) or a platform-aware [`KeyChord`] pulled directly from an
/// [`ActionSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut<'a> {
    Text(&'a str),
    Chord(KeyChord),
}

/// Pure declarative configuration for a button (`button::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub variant: Variant,
    pub size: Size,
    pub label: Option<&'a str>,
    pub icon: Option<&'static str>,
    pub trailing_icon: Option<&'static str>,
    pub shortcut: Option<Shortcut<'a>>,
    pub selected: bool,
    /// Opt-in Duotone icon morph when `selected` is true (use for closed-silhouette
    /// object toggles like Pin/Star/Clock/Search/Compose, not open-stroke formatting icons).
    pub icon_morph: bool,
    /// Full pill/circular radius (`Radii::pill(h)` — used for circular Composer Send `↑`).
    pub pill: bool,
    pub disabled: bool,
    pub loading: bool,
    /// Trigger width-locked checkmark feedback on click.
    pub copy_feedback: bool,
    pub min_width: Option<f32>,
}

impl<'a> Props<'a> {
    /// Bind a button directly to an [`ActionSpec`] from [`crate::core::ActionCatalog`],
    /// inheriting its title, shortcut chord, and `enabled` state as a single source
    /// of truth.
    pub const fn from_action(variant: Variant, spec: &ActionSpec) -> Props<'static> {
        let mut p = Props::new(variant).label(spec.title).disabled(!spec.enabled);
        if let Some(chord) = spec.shortcut {
            p.shortcut = Some(Shortcut::Chord(chord));
        }
        p
    }

    pub const fn primary(label: &'a str) -> Self {
        Self::new(Variant::Primary).label(label)
    }

    pub const fn primary_accent(label: &'a str) -> Self {
        Self::new(Variant::PrimaryAccent).label(label)
    }

    pub const fn primary_danger(label: &'a str) -> Self {
        Self::new(Variant::PrimaryDanger).label(label)
    }

    pub const fn secondary(label: &'a str) -> Self {
        Self::new(Variant::Secondary).label(label)
    }

    pub const fn ghost(label: &'a str) -> Self {
        Self::new(Variant::Ghost).label(label)
    }

    pub const fn ghost_danger(label: &'a str) -> Self {
        Self::new(Variant::GhostDanger).label(label)
    }

    pub const fn icon_only(variant: Variant, icon: &'static str) -> Self {
        Self::new(variant).icon(icon)
    }

    pub const fn new(variant: Variant) -> Self {
        Self {
            variant,
            size: Size::Default,
            label: None,
            icon: None,
            trailing_icon: None,
            shortcut: None,
            selected: false,
            icon_morph: false,
            pill: false,
            disabled: false,
            loading: false,
            copy_feedback: false,
            min_width: None,
        }
    }

    pub const fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    pub const fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    pub const fn compact(mut self) -> Self {
        self.size = Size::Compact;
        self
    }

    pub const fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub const fn trailing_icon(mut self, icon: &'static str) -> Self {
        self.trailing_icon = Some(icon);
        self
    }

    pub const fn shortcut(mut self, shortcut: &'a str) -> Self {
        self.shortcut = Some(Shortcut::Text(shortcut));
        self
    }

    pub const fn shortcut_chord(mut self, chord: KeyChord) -> Self {
        self.shortcut = Some(Shortcut::Chord(chord));
        self
    }

    pub const fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub const fn icon_morph(mut self, enabled: bool) -> Self {
        self.icon_morph = enabled;
        self
    }

    pub const fn pill(mut self, enabled: bool) -> Self {
        self.pill = enabled;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub const fn copy_feedback(mut self, enabled: bool) -> Self {
        self.copy_feedback = enabled;
        self
    }

    pub const fn min_width(mut self, w: f32) -> Self {
        self.min_width = Some(w);
        self
    }

    #[inline]
    fn is_icon_only(&self) -> bool {
        self.label.is_none() && self.icon.is_some() && self.shortcut.is_none()
    }

    #[inline]
    fn icon_variant(&self) -> IconVariant {
        if self.selected && self.icon_morph {
            IconVariant::Duotone
        } else {
            IconVariant::Regular
        }
    }
}

/// Retained state for one button instance — mutated ONLY by [`handle_input`].
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub interact: Interact,
    show_focus_ring: bool,
    feedback_started: Option<f64>,
}

impl State {
    pub const fn new() -> Self {
        Self {
            interact: Interact::new(),
            show_focus_ring: false,
            feedback_started: None,
        }
    }

    /// Static preview snapshot (for component-library state strips).
    pub const fn preview(hover: f32, press: f32, show_focus_ring: bool) -> Self {
        Self {
            interact: Interact::preview(hover, press),
            show_focus_ring,
            feedback_started: None,
        }
    }

    pub fn trigger_feedback(&mut self, now: f64) {
        self.feedback_started = Some(now);
    }

    /// Progress fraction (`0.0..1.0`) of an active copy-checkmark animation at `now`,
    /// or `None` once finished. Pure `&self` — no `handle_input` ticking required.
    pub fn feedback_frac_at(&self, now: f64) -> Option<f32> {
        let started = self.feedback_started?;
        let elapsed = now - started;
        if (0.0..FEEDBACK_SECS).contains(&elapsed) {
            Some((elapsed / FEEDBACK_SECS) as f32)
        } else {
            None
        }
    }
}

/// Output emitted by [`handle_input`] / [`handle_input_focused`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Output {
    pub clicked: bool,
    /// True on the frame the primary pointer pressed down inside this button.
    /// Containers read this to move their [`crate::core::FocusSlot`] here.
    pub pressed_down: bool,
    pub hovered: bool,
    pub effects: FrameEffects,
}

/// Placed geometry and already-shaped text runs produced by [`measure`] /
/// [`layout`] / [`layout_in`]. Shared by [`paint`] and next-frame hit-testing.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub radius: f32,
    pub pad_l: f32,
    pub pad_r: f32,
    pub inner_w: f32,
    pub icon_rect: Option<Rect>,
    pub label: Option<(ShapedText, Rect, f32)>,
    pub shortcuts: Vec<(ShapedText, Rect, f32)>,
    pub trailing_rect: Option<Rect>,
}

impl Layout {
    #[inline]
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }

    /// Translate the entire measured layout so its top-left lands at `origin`.
    pub fn at(mut self, origin: Pos2) -> Self {
        let delta = origin - self.rect.min;
        self.translate_mut(delta);
        self
    }

    fn translate_mut(&mut self, delta: Vec2) {
        self.rect = self.rect.translate(delta);
        if let Some(r) = &mut self.icon_rect {
            *r = r.translate(delta);
        }
        if let Some((_, r, base)) = &mut self.label {
            *r = r.translate(delta);
            *base += delta.y;
        }
        for (_, r, base) in &mut self.shortcuts {
            *r = r.translate(delta);
            *base += delta.y;
        }
        if let Some(r) = &mut self.trailing_rect {
            *r = r.translate(delta);
        }
    }
}

/// **Phase 1 — Input (`&mut State`)** for standalone/unfocused buttons.
///
/// Mutates only `state` in response to events; never ticks animations,
/// measures, or paints. For buttons participating in a container's
/// [`crate::core::FocusSlot`], call [`handle_input_focused`].
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    handle_input_focused(state, props, layout, false, false, input)
}

/// **Phase 1 — Input (`&mut State`)** with hierarchical focus state
/// supplied by the enclosing container's [`crate::core::FocusSlot`].
///
/// Pass `keyboard_activate = true` when the enclosing focus scope routed an
/// activation key (`Enter`/`Space`) to this focused button; activation cuts
/// immediately (0ms) without latching pointer press animation.
pub fn handle_input_focused(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    focused: bool,
    keyboard_activate: bool,
    input: &FrameInput,
) -> Output {
    let interactive = !props.disabled && !props.loading;
    let hit_rect = layout.map(|l| l.rect);
    let res = state.interact.handle_input(hit_rect, interactive, focused, input);
    let mut effects = res.effects;

    if state.show_focus_ring != res.show_focus_ring {
        state.show_focus_ring = res.show_focus_ring;
        effects.request_repaint();
    }

    let clicked = res.clicked || (interactive && focused && keyboard_activate);
    if clicked {
        effects.request_repaint();
        if props.copy_feedback {
            state.trigger_feedback(input.time);
        }
    }

    Output {
        clicked,
        pressed_down: res.pressed_down,
        hovered: res.hovered,
        effects,
    }
}

/// **Phase 2a — Measure at natural intrinsic width (`&Props`, pure)**.
///
/// Uses `props.size.height()` and places at origin `(0, 0)`. Call `.at(pos)`
/// once the parent knows where to position it (e.g. right-aligned toolbars).
pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
    build_layout(props, Pos2::ZERO, None, None, m)
}

/// **Phase 2a — Measure with a width cap (`&Props`, pure)**.
///
/// Keeps natural intrinsic width when smaller than `max_w`, truncating the
/// label cleanly when wider.
pub fn measure_max_width(props: &Props<'_>, max_w: f32, m: &MeasureCtx<'_>) -> Layout {
    build_layout(props, Pos2::ZERO, None, Some(max_w), m)
}

/// **Phase 2b — Measure & place at `origin` (`&Props`, pure)**.
pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
    build_layout(props, origin, None, None, m)
}

/// **Phase 2b — Place directly into a parent-assigned `rect` (`&Props`, pure)**.
///
/// Fills `rect` exactly, respecting `props.spread` for left-aligned content
/// with right-aligned shortcut/trailing icons.
pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
    build_layout(
        props,
        rect.min,
        Some(BoxSize::new(rect.width(), rect.height())),
        Some(rect.width()),
        m,
    )
}

fn build_layout(
    props: &Props<'_>,
    origin: Pos2,
    exact_size: Option<BoxSize>,
    max_w: Option<f32>,
    m: &MeasureCtx<'_>,
) -> Layout {
    let h = exact_size.map_or(props.size.height(), |s| s.h).max(16.0);
    let radius = if props.pill { Radii::pill(h) } else { Radii::control(h) };
    let icon_only = props.is_icon_only();
    let icon_var = props.icon_variant();

    let weight = if props.variant.is_primary() { Weight::Strong } else { Weight::Regular };

    let label_max_w = match max_w {
        Some(mw) if mw.is_finite() => (mw - props.size.text_pad_x() * 2.0).max(24.0),
        _ => 320.0,
    };

    let label_shaped = props.label.map(|txt| {
        shape_role(m, props.size.text_role(), Some(weight), txt, label_max_w, 1)
    });

    let icon_w = props.icon.map(|g| measure_icon(m, g, props.size.icon_size(), icon_var));
    let trail_w = props
        .trailing_icon
        .map(|g| measure_icon(m, g, 16.0, IconVariant::Regular));

    let owned_chord: Option<String> = match props.shortcut {
        Some(Shortcut::Chord(ch)) => Some(ch.display_label()),
        _ => None,
    };
    let sc_str: Option<&str> = match props.shortcut {
        Some(Shortcut::Text(t)) => Some(t),
        Some(Shortcut::Chord(_)) => owned_chord.as_deref(),
        None => None,
    };
    let sc_tokens = sc_str.map(shortcut_tokens).unwrap_or_default();
    let sc_shaped: Vec<ShapedText> = sc_tokens
        .iter()
        .map(|tok| shape_shortcut_token(m, tok))
        .collect();

    let pad_l = if icon_only {
        0.0
    } else if props.icon.is_some() {
        props.size.icon_pad_x()
    } else {
        props.size.text_pad_x()
    };
    let pad_r = if icon_only {
        0.0
    } else if props.trailing_icon.is_some() || props.shortcut.is_some() {
        props.size.icon_pad_x()
    } else {
        props.size.text_pad_x()
    };

    let mut inner_w = 0.0_f32;
    if !icon_only {
        if let Some(iw) = icon_w {
            inner_w += iw;
            if label_shaped.is_some() {
                inner_w += props.size.icon_gap();
            }
        }
        if let Some(sh) = &label_shaped {
            inner_w += sh.width();
        }
        if !sc_shaped.is_empty() {
            let tracked_w: f32 = sc_shaped.iter().map(ShapedText::width).sum::<f32>()
                + KBD_INLINE_GAP * (sc_shaped.len().saturating_sub(1) as f32);
            inner_w += Space::S8.pts() + tracked_w;
        }
        if let Some(tw) = trail_w {
            inner_w += 6.0 + tw;
        }
    }

    let natural_w = if icon_only { h } else { (pad_l + inner_w + pad_r).ceil().max(h) };
    let desired_w = props.min_width.map_or(natural_w, |mw| natural_w.max(mw));
    let final_w = match exact_size {
        Some(s) => s.w.max(0.0),
        None => match max_w {
            Some(mw) if mw.is_finite() => desired_w.min(mw),
            _ => desired_w,
        },
    };
    let rect = Rect::from_min_size(origin, vec2(final_w, h));
    let cy = rect.center().y;

    if icon_only {
        let icon_s = props.size.icon_size();
        let icon_rect = Some(Rect::from_center_size(rect.center(), vec2(icon_s, icon_s)));
        return Layout {
            rect,
            radius,
            pad_l,
            pad_r,
            inner_w,
            icon_rect,
            label: None,
            shortcuts: Vec::new(),
            trailing_rect: None,
        };
    }

    let extra_w = (final_w - (pad_l + inner_w + pad_r)).max(0.0);
    let mut x = origin.x + pad_l + extra_w * 0.5;

    let icon_rect = icon_w.map(|iw| {
        let isz = props.size.icon_size();
        let r = Rect::from_center_size(pos2(x + iw * 0.5, cy), vec2(iw, isz));
        x += iw + if label_shaped.is_some() { props.size.icon_gap() } else { 0.0 };
        r
    });

    let label = label_shaped.map(|sh| {
        let top = sh.metrics.box_top_for_optical_center(cy);
        let base = sh.metrics.baseline_y_from_top(top);
        let r = Rect::from_min_size(pos2(x, top), sh.size().to_vec2());
        x += sh.width();
        (sh, r, base)
    });

    if !sc_shaped.is_empty() {
        x += Space::S8.pts();
    }

    let mut shortcuts = Vec::with_capacity(sc_shaped.len());
    for (idx, sh) in sc_shaped.into_iter().enumerate() {
        let top = sh.metrics.box_top_for_optical_center(cy);
        let base = sh.metrics.baseline_y_from_top(top);
        let r = Rect::from_min_size(pos2(x, top), sh.size().to_vec2());
        x += sh.width();
        if idx + 1 < sc_tokens.len() {
            x += KBD_INLINE_GAP;
        }
        shortcuts.push((sh, r, base));
    }

    let trailing_rect = trail_w.map(|tw| {
        if !shortcuts.is_empty() || label.is_some() || icon_rect.is_some() {
            x += 6.0;
        }
        Rect::from_center_size(pos2(x + tw * 0.5, cy), vec2(tw, 12.5))
    });

    Layout {
        rect,
        radius,
        pad_l,
        pad_r,
        inner_w,
        icon_rect,
        label,
        shortcuts,
        trailing_rect,
    }
}

/// **Phase 3 — Paint (`&State`, `&Layout`, pure)**.
///
/// Draws strictly at the rects computed in Phase 2 with zero state mutation
/// and zero text re-shaping.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let hover_e = p.sample(state.interact.hover_channel());
    let press_e = p.sample(state.interact.press_channel());
    let palette = resolve_palette(props, cs, hover_e, press_e);
    let rect = layout.rect;
    let radius = layout.radius;

    // TactileLight contact lift shadow on opaque Primary & Secondary Plate buttons.
    let wants_shadow = !props.disabled
        && palette.fill.a() == 255
        && !props.variant.is_ghost();
    if wants_shadow {
        p.shadow(rect, radius, tactile_shadow(cs.mode, press_e));
    }

    p.rect_filled(rect, radius, palette.fill);
    if let Some(bdr) = palette.border {
        p.rect_stroke(rect, radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
    }

    if state.show_focus_ring {
        paint_focus_halo(p, rect, radius, cs);
    }

    p.with_clip(rect, |p| {
        if let Some(started) = state.feedback_started {
            let elapsed = p.time - started;
            if (0.0..FEEDBACK_SECS).contains(&elapsed) {
                let frac = (elapsed / FEEDBACK_SECS) as f32;
                let (alpha, pop) = if frac < 0.16 {
                    p.needs_next_frame();
                    (
                        crate::core::motion::ease_out_quart((frac / 0.14).min(1.0)),
                        0.85 + 0.15 * crate::core::motion::ease_out_quart(frac / 0.16),
                    )
                } else if frac < 0.78 {
                    // Holding steady at full alpha — sleep until fade-out begins!
                    p.invalid_after(started + FEEDBACK_SECS * 0.78);
                    (1.0, 1.0)
                } else {
                    p.needs_next_frame();
                    (1.0 - crate::core::motion::ease_out_quart((frac - 0.78) / 0.22), 1.0)
                };
                paint_icon_centered(
                    p,
                    rect.center(),
                    phosphor::CHECK,
                    props.size.icon_size() * pop,
                    IconVariant::Regular,
                    palette.label.gamma_multiply(alpha),
                );
                return;
            }
        }

        if props.loading {
            let track = (!props.variant.is_primary()).then_some(cs.neutral.border_subtle);
            paint_spinner(p, rect.center(), 5.5, p.time, palette.label, track);
            return;
        }

        if let (Some(glyph), Some(ir)) = (props.icon, layout.icon_rect) {
            paint_icon_centered(
                p,
                ir.center(),
                glyph,
                props.size.icon_size(),
                props.icon_variant(),
                palette.icon,
            );
        }

        if let Some((sh, lr, _)) = &layout.label {
            sh.paint_at(p, lr.min, palette.label);
        }

        for (sh, sr, _) in &layout.shortcuts {
            sh.paint_at(p, sr.min, palette.shortcut);
        }

        if let (Some(glyph), Some(tr)) = (props.trailing_icon, layout.trailing_rect) {
            paint_icon_centered(
                p,
                tr.center(),
                glyph,
                16.0,
                IconVariant::Regular,
                palette.shortcut,
            );
        }
    });
}

struct ButtonPalette {
    fill: Color32,
    border: Option<Color32>,
    label: Color32,
    icon: Color32,
    shortcut: Color32,
}

/// Locked button color resolution — strictly pre-baked [`ColorSystem`] palette
/// roles (zero ad-hoc runtime color mixing; `lerp_color` eases only between
/// adjacent palette steps along `hover_e` / `press_e`).
fn resolve_palette(props: &Props<'_>, cs: &ColorSystem, hover_e: f32, press_e: f32) -> ButtonPalette {
    let eng = hover_e.max(press_e);
    let hc = cs.contrast == Contrast::High;

    if props.disabled {
        let fill = if props.variant.is_ghost() {
            Color32::TRANSPARENT
        } else {
            cs.neutral.fill
        };
        let border = (hc && props.variant == Variant::Secondary).then_some(cs.neutral.border_subtle);
        let muted = if hc { cs.neutral.text_muted } else { cs.neutral.mid };
        return ButtonPalette { fill, border, label: muted, icon: muted, shortcut: muted };
    }

    match props.variant {
        Variant::Primary | Variant::PrimaryAccent | Variant::PrimaryDanger => {
            let s = match props.variant {
                Variant::Primary => cs.ink_accent,
                Variant::PrimaryAccent => cs.accent(),
                Variant::PrimaryDanger => cs.danger(),
                _ => unreachable!(),
            };
            let fill = lerp_color(lerp_color(s.solid, s.solid_hover, hover_e), s.solid_active, press_e);
            ButtonPalette {
                fill,
                border: None,
                label: s.on_solid,
                icon: s.on_solid,
                shortcut: s.on_solid.gamma_multiply(0.78),
            }
        }
        Variant::Secondary => {
            if props.selected {
                let s = cs.accent();
                return ButtonPalette {
                    fill: lerp_color(s.tint_fill, s.tint_hover, eng),
                    border: hc.then_some(s.border),
                    label: cs.neutral.text_primary,
                    icon: s.ink,
                    shortcut: cs.neutral.text_muted,
                };
            }
            let rest_fill = cs.neutral.fill;
            let hov_fill = cs.neutral.fill_hover;
            let fill = lerp_color(lerp_color(rest_fill, hov_fill, hover_e), cs.neutral.fill_active, press_e);
            let border = hc.then(|| lerp_color(cs.neutral.border, cs.neutral.border_strong, eng));
            ButtonPalette {
                fill,
                border,
                label: cs.neutral.text_primary,
                icon: lerp_color(cs.neutral.text_secondary, cs.neutral.text_primary, eng),
                shortcut: cs.neutral.text_muted,
            }
        }
        Variant::Ghost => {
            if props.selected {
                let s = cs.accent();
                return ButtonPalette {
                    fill: lerp_color(s.tint_fill, s.tint_hover, eng),
                    border: hc.then_some(s.border),
                    label: cs.neutral.text_primary,
                    icon: s.ink,
                    shortcut: s.ink,
                };
            }
            let fill = if eng < 0.005 {
                Color32::TRANSPARENT
            } else {
                let base = lerp_color(Color32::TRANSPARENT, cs.neutral.fill, hover_e);
                lerp_color(base, cs.neutral.fill_active, press_e)
            };
            ButtonPalette {
                fill,
                border: None,
                label: lerp_color(cs.neutral.text_secondary, cs.neutral.text_primary, eng),
                icon: lerp_color(cs.neutral.text_muted, cs.neutral.text_primary, eng),
                shortcut: cs.neutral.text_muted,
            }
        }
        Variant::GhostDanger => {
            let s = cs.danger();
            let fill = if eng < 0.005 {
                Color32::TRANSPARENT
            } else {
                let base = lerp_color(Color32::TRANSPARENT, s.tint_fill, hover_e);
                lerp_color(base, s.tint_active, press_e)
            };
            ButtonPalette {
                fill,
                border: None,
                label: s.ink,
                icon: s.ink,
                shortcut: cs.neutral.text_muted,
            }
        }
    }
}

/// Compound split button (`[ ✎ New note | ▾ ]`) sharing one unified plate with
/// two independent [`Interact`] hit targets and an inset vertical hairline divider.
///
/// Follows the exact module-scoped 3-phase vocabulary (`split::{Props, State,
/// Layout, Output, handle_input, handle_input_focused, measure, layout, paint}`).
pub mod split {
    use super::*;

    const MENU_CAP_W: f32 = 28.0;
    const DIVIDER_INSET_Y: f32 = 6.0;

    /// Declarative configuration for a split button.
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub variant: Variant,
        pub size: Size,
        pub label: &'a str,
        pub icon: Option<&'static str>,
        pub menu_icon: &'static str,
        /// Latch the right dropdown cap visually while its popup menu is open.
        pub menu_open: bool,
        pub disabled: bool,
    }

    impl<'a> Props<'a> {
        pub const fn secondary(label: &'a str) -> Self {
            Self::new(Variant::Secondary, label)
        }

        pub const fn primary(label: &'a str) -> Self {
            Self::new(Variant::Primary, label)
        }

        pub const fn primary_accent(label: &'a str) -> Self {
            Self::new(Variant::PrimaryAccent, label)
        }

        pub const fn new(variant: Variant, label: &'a str) -> Self {
            Self {
                variant,
                size: Size::Compact,
                label,
                icon: None,
                menu_icon: phosphor::CARET_DOWN,
                menu_open: false,
                disabled: false,
            }
        }

        pub const fn size(mut self, size: Size) -> Self {
            self.size = size;
            self
        }

        pub const fn compact(mut self) -> Self {
            self.size = Size::Compact;
            self
        }

        pub const fn default_size(mut self) -> Self {
            self.size = Size::Default;
            self
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn menu_open(mut self, open: bool) -> Self {
            self.menu_open = open;
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }
    }

    /// Retained per-instance state for the two independent segments of a split button.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct State {
        pub main: Interact,
        pub menu: Interact,
        show_main_focus: bool,
        show_menu_focus: bool,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                main: Interact::new(),
                menu: Interact::new(),
                show_main_focus: false,
                show_menu_focus: false,
            }
        }
    }

    /// Output emitted by [`handle_input`] / [`handle_input_focused`].
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Output {
        pub main_clicked: bool,
        pub menu_clicked: bool,
        pub main_pressed_down: bool,
        pub menu_pressed_down: bool,
        pub effects: FrameEffects,
    }

    /// Placed geometry for both halves of a split button.
    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub main_rect: Rect,
        pub menu_rect: Rect,
        pub divider_x: f32,
        pub radius: f32,
        pub icon_rect: Option<Rect>,
        pub label: (ShapedText, Rect, f32),
        pub menu_icon_center: Pos2,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            self.main_rect = self.main_rect.translate(delta);
            self.menu_rect = self.menu_rect.translate(delta);
            self.divider_x += delta.x;
            if let Some(r) = &mut self.icon_rect {
                *r = r.translate(delta);
            }
            self.label.1 = self.label.1.translate(delta);
            self.label.2 += delta.y;
            self.menu_icon_center += delta;
            self
        }
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_focused(state, props, layout, false, false, false, input)
    }

    pub fn handle_input_focused(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        main_focused: bool,
        menu_focused: bool,
        keyboard_activate: bool,
        input: &FrameInput,
    ) -> Output {
        let interactive = !props.disabled;
        let main_r = layout.map(|l| l.main_rect);
        let menu_r = layout.map(|l| l.menu_rect);

        let r_main = state.main.handle_input(main_r, interactive, main_focused, input);
        let r_menu = state.menu.handle_input(menu_r, interactive, menu_focused, input);

        let mut effects = r_main.effects;
        effects.merge(r_menu.effects);

        if state.show_main_focus != r_main.show_focus_ring {
            state.show_main_focus = r_main.show_focus_ring;
            effects.request_repaint();
        }
        if state.show_menu_focus != r_menu.show_focus_ring {
            state.show_menu_focus = r_menu.show_focus_ring;
            effects.request_repaint();
        }

        let main_clicked = r_main.clicked || (interactive && main_focused && keyboard_activate);
        let menu_clicked = r_menu.clicked || (interactive && menu_focused && keyboard_activate);
        if main_clicked || menu_clicked {
            effects.request_repaint();
        }

        Output {
            main_clicked,
            menu_clicked,
            main_pressed_down: r_main.pressed_down,
            menu_pressed_down: r_menu.pressed_down,
            effects,
        }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        let h = props.size.height();
        let radius = Radii::control(h);
        let weight = if props.variant.is_primary() { Weight::Strong } else { Weight::Regular };
        let pad_l = if props.icon.is_some() { props.size.icon_pad_x() } else { props.size.text_pad_x() };
        let pad_r = Space::S12.pts();

        let icon_w = props.icon.map(|g| measure_icon(m, g, props.size.icon_size(), IconVariant::Regular));
        let label_sh = shape_role(m, props.size.text_role(), Some(weight), props.label, 240.0, 1);

        let mut inner_w = label_sh.width();
        if let Some(iw) = icon_w {
            inner_w += iw + props.size.icon_gap();
        }
        let main_w = (pad_l + inner_w + pad_r).ceil().max(h);
        let total_w = main_w + MENU_CAP_W;

        let rect = Rect::from_min_size(Pos2::ZERO, vec2(total_w, h));
        let main_rect = Rect::from_min_size(Pos2::ZERO, vec2(main_w, h));
        let menu_rect = Rect::from_min_size(pos2(main_w, 0.0), vec2(MENU_CAP_W, h));
        let cy = h * 0.5;

        let mut x = pad_l;
        let icon_rect = icon_w.map(|iw| {
            let isz = props.size.icon_size();
            let r = Rect::from_center_size(pos2(x + iw * 0.5, cy), vec2(iw, isz));
            x += iw + props.size.icon_gap();
            r
        });

        let top = label_sh.metrics.box_top_for_optical_center(cy);
        let base = label_sh.metrics.baseline_y_from_top(top);
        let label_rect = Rect::from_min_size(pos2(x, top), label_sh.size().to_vec2());

        Layout {
            rect,
            main_rect,
            menu_rect,
            divider_x: main_w,
            radius,
            icon_rect,
            label: (label_sh, label_rect, base),
            menu_icon_center: menu_rect.center(),
        }
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        measure(props, m).at(origin)
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let main_h = p.sample(state.main.hover_channel());
        let main_p = p.sample(state.main.press_channel());
        let menu_h = if props.menu_open { 1.0 } else { p.sample(state.menu.hover_channel()) };
        let menu_p = p.sample(state.menu.press_channel());
        let any_p = main_p.max(menu_p);

        let rad_u8 = layout.radius.round() as u8;
        let left_corners = CornerRadius { nw: rad_u8, ne: 0, sw: rad_u8, se: 0 };
        let right_corners = CornerRadius { nw: 0, ne: rad_u8, sw: 0, se: rad_u8 };

        let hc = cs.contrast == Contrast::High;
        let (rest_fill, hov_fill, press_fill, border, divider, ink, rest_caret) = if props.disabled {
            let muted = if hc { cs.neutral.text_muted } else { cs.neutral.mid };
            (
                cs.neutral.fill,
                cs.neutral.fill,
                cs.neutral.fill,
                hc.then_some(cs.neutral.border_subtle),
                cs.neutral.border_subtle,
                muted,
                muted,
            )
        } else if props.variant.is_primary() {
            let s = match props.variant {
                Variant::Primary => cs.ink_accent,
                Variant::PrimaryAccent => cs.accent(),
                Variant::PrimaryDanger => cs.danger(),
                _ => unreachable!(),
            };
            (
                s.solid,
                s.solid_hover,
                s.solid_active,
                None,
                s.on_solid.gamma_multiply(0.28),
                s.on_solid,
                s.on_solid,
            )
        } else {
            let eng = main_h.max(main_p).max(menu_h).max(menu_p);
            (
                cs.neutral.fill,
                cs.neutral.fill_hover,
                cs.neutral.fill_active,
                hc.then(|| lerp_color(cs.neutral.border, cs.neutral.border_strong, eng)),
                cs.neutral.border,
                cs.neutral.text_primary,
                cs.neutral.text_muted,
            )
        };

        if !props.disabled {
            p.shadow(layout.rect, layout.radius, tactile_shadow(cs.mode, any_p));
        }

        // Unified base plate
        p.rect_filled(layout.rect, layout.radius, rest_fill);

        // Per-half hover / press / menu-open washes with outer corners only
        if !props.disabled && (main_h > 0.005 || main_p > 0.005) {
            let f = lerp_color(lerp_color(rest_fill, hov_fill, main_h), press_fill, main_p);
            p.rect_filled(layout.main_rect, left_corners, f);
        }
        if !props.disabled && (menu_h > 0.005 || menu_p > 0.005) {
            let f = lerp_color(lerp_color(rest_fill, hov_fill, menu_h), press_fill, menu_p);
            p.rect_filled(layout.menu_rect, right_corners, f);
        }

        if let Some(bdr) = border {
            p.rect_stroke(layout.rect, layout.radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }

        // 6pt-inset hairline divider between main action and menu cap
        p.line_segment(
            [
                pos2(layout.divider_x, layout.rect.top() + DIVIDER_INSET_Y),
                pos2(layout.divider_x, layout.rect.bottom() - DIVIDER_INSET_Y),
            ],
            Stroke::new(1.0, divider),
        );

        if state.show_main_focus {
            paint_focus_halo(p, layout.main_rect, layout.radius, cs);
        } else if state.show_menu_focus {
            paint_focus_halo(p, layout.menu_rect, layout.radius, cs);
        }

        if let (Some(glyph), Some(ir)) = (props.icon, layout.icon_rect) {
            let icon_ink = if props.variant.is_primary() || props.disabled {
                ink
            } else {
                lerp_color(cs.neutral.text_secondary, ink, main_h.max(main_p))
            };
            paint_icon_centered(p, ir.center(), glyph, props.size.icon_size(), IconVariant::Regular, icon_ink);
        }

        layout.label.0.paint_at(p, layout.label.1.min, ink);

        let caret_ink = lerp_color(rest_caret, ink, menu_h.max(menu_p));
        paint_icon_centered(
            p,
            layout.menu_icon_center,
            props.menu_icon,
            12.0,
            IconVariant::Regular,
            caret_ink,
        );
    }
}

#[cfg(test)]
mod tests {
    use egui::Vec2;

    use super::*;

    #[test]
    fn button_input_works_without_layout_or_paint() {
        let mut state = State::new();
        let props = Props::primary("Save").copy_feedback(true);

        let mut input = FrameInput::idle(1.0, 0.016, Vec2::ZERO)
            .with_key(egui::Key::Enter, egui::Modifiers::NONE);
        input.keyboard_focus_visible = true;

        let activate = crate::core::is_activate_key(&input);
        let out = handle_input_focused(&mut state, &props, None, true, activate, &input);
        assert!(out.clicked);
        assert_eq!(state.interact.press_channel().target(), 0.0);
        assert_eq!(state.feedback_frac_at(1.0), Some(0.0));
        assert!(out.effects.needs_repaint);

        // Feedback advances and finishes purely from `now` — zero extra input calls!
        assert!(state.feedback_frac_at(1.5).is_some());
        assert_eq!(state.feedback_frac_at(3.0), None);
    }

    #[test]
    fn button_from_action_inherits_title_chord_and_enabled() {
        use crate::core::{ActionId, ScopeId};
        let spec = ActionSpec::new(ActionId("file.rename"), ScopeId("tree"), "File Tree", "Rename")
            .shortcut(KeyChord::key(egui::Key::F2))
            .enabled(false);

        let props = Props::from_action(Variant::Secondary, &spec);
        assert_eq!(props.label, Some("Rename"));
        assert_eq!(props.shortcut, Some(Shortcut::Chord(KeyChord::key(egui::Key::F2))));
        assert!(props.disabled);
    }

    #[test]
    fn split_button_routes_main_and_menu_independently_and_cancels_cross_drag() {
        let mut state = split::State::new();
        let props = split::Props::secondary("New note");
        let main_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 30.0));
        let menu_rect = Rect::from_min_size(pos2(100.0, 0.0), vec2(28.0, 30.0));
        let main_pt = main_rect.center();
        let menu_pt = menu_rect.center();

        // Directly exercise the two independent Interact slots via a synthetic Layout.
        // Main click fires only main_clicked.
        let r1 = state.main.handle_input(
            Some(main_rect),
            true,
            false,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_primary_down(main_pt, true),
        );
        let r1_menu = state.menu.handle_input(
            Some(menu_rect),
            true,
            false,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_primary_down(main_pt, true),
        );
        assert!(r1.pressed_down && !r1_menu.pressed_down);

        let r2 = state.main.handle_input(
            Some(main_rect),
            true,
            false,
            &FrameInput::idle(0.15, 0.016, Vec2::ZERO).with_primary_release(main_pt),
        );
        let r2_menu = state.menu.handle_input(
            Some(menu_rect),
            true,
            false,
            &FrameInput::idle(0.15, 0.016, Vec2::ZERO).with_primary_release(main_pt),
        );
        assert!(r2.clicked && !r2_menu.clicked);

        // Press on main, drag onto menu cap, release -> NEITHER fires.
        state.main.handle_input(
            Some(main_rect),
            true,
            false,
            &FrameInput::idle(0.2, 0.016, Vec2::ZERO).with_primary_down(main_pt, true),
        );
        state.menu.handle_input(
            Some(menu_rect),
            true,
            false,
            &FrameInput::idle(0.2, 0.016, Vec2::ZERO).with_primary_down(main_pt, true),
        );
        let drag_main = state.main.handle_input(
            Some(main_rect),
            true,
            false,
            &FrameInput::idle(0.25, 0.016, Vec2::ZERO).with_primary_release(menu_pt),
        );
        let drag_menu = state.menu.handle_input(
            Some(menu_rect),
            true,
            false,
            &FrameInput::idle(0.25, 0.016, Vec2::ZERO).with_primary_release(menu_pt),
        );
        assert!(!drag_main.clicked && !drag_menu.clicked);
        assert_eq!(props.size, Size::Compact);
    }
}
