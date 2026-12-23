//! Lockbook's core 3-phase `checkbox` primitive (`checkbox::{Props, State, Layout, Output}`)
//! matched to the markdown editor's task checkbox motion and geometry.
//!
//! Built strictly from Tier 0 Foundations (`color`, `space`, `typography`,
//! `surface`) and Tier 1 `layout` + `interact` + `focus`:
//! - **Three check states**: [`CheckState::Unchecked`], [`CheckState::Checked`],
//!   and [`CheckState::Indeterminate`] (`Unchecked <-> Checked`,
//!   `Indeterminate -> Checked`).
//! - **Editor-matched motion** (`CheckboxAnim` / `CheckboxLook`): press shrink
//!   (`0.90x`), overshoot pop (`0.90 -> 1.10 -> 1.00` over `220ms`), centered
//!   fill bloom (`140ms`), delayed progressive checkmark/dash draw-in (`40ms`
//!   delay), collapsing uncheck fill, and faint hover ghost checkmark — sampled
//!   purely at `PaintCtx::time` with exact `valid_until` invalidation so idle
//!   frames consume zero CPU.
//! - **Zero ad-hoc color math**: every border, fill, checkmark ink, ghost
//!   preview, and disabled color resolves directly from [`ColorSystem`].
//! - **Strict 3-phase split**:
//!   - Input (`checkbox::handle_input` / `handle_input_focused`): `&mut State`
//!   - Measure & Layout (`checkbox::measure` / `layout` / `layout_in`): pure `&`
//!   - Paint (`checkbox::paint`): pure `&State`, `&Layout`

use egui::emath::GuiRounding as _;
use egui::emath::easing::{back_out, cubic_in, cubic_out};
use egui::{Color32, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, lerp, pos2, vec2};
use workspace_rs::theme::palette_v2::Mode;

use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::primitives::interact::Interact;
use crate::tokens::{
    ColorSystem, Contrast, ShapedText, Space, TextRole, lerp_color, paint_focus_halo, shape_role,
};

/// Visual checkbox square size (`16×16pt`, locked to the 4pt grid and editor task boxes).
pub const BOX_SIZE: f32 = 16.0;
/// Corner radius for the checkbox square (`4pt`, matching editor `Radius::Sm`).
pub const BOX_RADIUS: f32 = 4.0;
/// Horizontal gap between the 16pt checkbox square and its optional label (`8pt`).
pub const LABEL_GAP: f32 = Space::S8.pts();
/// Minimum vertical row height for a checkbox hit target (`24pt`, matching the 4pt grid).
pub const ROW_HEIGHT: f32 = Space::S24.pts();

/// Editor-matched pop & spring settle duration (`220ms`).
pub const POP_SECS: f32 = 0.22;
/// Editor-matched fill bloom / collapse & progressive mark draw duration (`140ms`).
pub const FILL_SECS: f32 = 0.14;
/// Delay after fill start before the checkmark/dash begins drawing in (`40ms`).
pub const CHECK_DELAY_SECS: f32 = 0.04;
/// Opacity multiplier for the faint ghost checkmark preview on unchecked hover.
pub const GHOST_ALPHA: f32 = 0.35;
/// Box scale factor while pointer is pressed down.
pub const PRESS_SCALE: f32 = 0.90;

/// Checkmark polyline in unit box coordinates (`0..=1`), matched to `markdown_editor::task_item`.
const CHECK_POLYLINE: [(f32, f32); 3] = [(0.27, 0.525), (0.44, 0.69), (0.74, 0.325)];
/// Indeterminate horizontal dash polyline in unit box coordinates (`0..=1`).
const DASH_POLYLINE: [(f32, f32); 2] = [(0.28, 0.50), (0.72, 0.50)];

/// Tri-state value of a checkbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CheckState {
    #[default]
    Unchecked,
    Checked,
    Indeterminate,
}

impl CheckState {
    #[inline]
    pub const fn from_bool(checked: bool) -> Self {
        if checked { Self::Checked } else { Self::Unchecked }
    }

    #[inline]
    pub const fn is_checked(self) -> bool {
        matches!(self, Self::Checked)
    }

    #[inline]
    pub const fn is_indeterminate(self) -> bool {
        matches!(self, Self::Indeterminate)
    }

    /// True when the box renders filled (`Checked` or `Indeterminate`).
    #[inline]
    pub const fn is_on(self) -> bool {
        !matches!(self, Self::Unchecked)
    }

    /// Next state on user activation (`Unchecked <-> Checked`, `Indeterminate -> Checked`).
    #[inline]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Unchecked | Self::Indeterminate => Self::Checked,
            Self::Checked => Self::Unchecked,
        }
    }
}

/// Pure declarative configuration for a checkbox (`checkbox::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub state: CheckState,
    pub label: Option<&'a str>,
    pub disabled: bool,
    pub text_role: TextRole,
}

impl<'a> Props<'a> {
    pub const fn new(state: CheckState) -> Self {
        Self { state, label: None, disabled: false, text_role: TextRole::Body }
    }

    pub const fn unchecked() -> Self {
        Self::new(CheckState::Unchecked)
    }

    pub const fn checked() -> Self {
        Self::new(CheckState::Checked)
    }

    pub const fn indeterminate() -> Self {
        Self::new(CheckState::Indeterminate)
    }

    pub const fn from_bool(checked: bool) -> Self {
        Self::new(CheckState::from_bool(checked))
    }

    pub const fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn text_role(mut self, role: TextRole) -> Self {
        self.text_role = role;
        self
    }
}

/// Closed-form pose of the checkbox box, fill, and checkmark/dash at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CheckboxLook {
    /// Box scale (`0.90 -> 1.10 -> 1.00` during check pop; `1.0` at rest).
    pub scale: f32,
    /// Centered accent fill growth (`0.0` = empty outline, `1.0` = solid fill).
    pub fill: f32,
    /// Progressive polyline draw fraction (`0.0..=1.0`).
    pub draw: f32,
    /// Springy mark scale (`0.5..=1.0` via `back_out` during check pop).
    pub check_scale: f32,
}

impl CheckboxLook {
    /// Evaluate the editor-matched pose `secs` after a toggle (`None` = settled at rest).
    pub fn at(is_on: bool, secs: Option<f32>) -> Self {
        let s = secs.unwrap_or(f32::INFINITY);
        let ramp = |from: f32, len: f32| ((s - from) / len).clamp(0.0, 1.0);
        if is_on {
            // Pressed size -> overshoot past full -> settle
            let pop = ramp(0.0, POP_SECS);
            let scale = if pop < 0.55 {
                lerp(PRESS_SCALE..=1.1, cubic_out(pop / 0.55))
            } else {
                lerp(1.1..=1.0, cubic_out((pop - 0.55) / 0.45))
            };
            Self {
                scale,
                fill: cubic_out(ramp(0.0, FILL_SECS)),
                draw: cubic_out(ramp(CHECK_DELAY_SECS, FILL_SECS)),
                check_scale: lerp(
                    0.5..=1.0,
                    back_out(ramp(CHECK_DELAY_SECS, POP_SECS - CHECK_DELAY_SECS)),
                ),
            }
        } else {
            // Mark leaves with the collapsing fill
            Self {
                scale: 1.0,
                fill: 1.0 - cubic_in(ramp(0.0, FILL_SECS)),
                draw: 1.0,
                check_scale: 1.0,
            }
        }
    }
}

/// Closed-form animation rule for one checkbox instance.
///
/// Updated strictly during Phase 1 (`handle_input`), then sampled purely at
/// `PaintCtx::time` during Phase 3 (`paint`) with exact `valid_until` scheduling.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CheckboxAnim {
    last_state: Option<CheckState>,
    last_mark: CheckState,
    toggled_at: Option<f64>,
}

impl CheckboxAnim {
    pub const fn new() -> Self {
        Self { last_state: None, last_mark: CheckState::Checked, toggled_at: None }
    }

    /// Construct a settled rule with zero in-flight motion.
    pub const fn settled(state: CheckState) -> Self {
        let mark = if state.is_on() { state } else { CheckState::Checked };
        Self { last_state: Some(state), last_mark: mark, toggled_at: None }
    }

    /// Total motion duration for transitioning into `state`.
    #[inline]
    pub const fn duration_for(state: CheckState) -> f32 {
        if state.is_on() { POP_SECS } else { FILL_SECS }
    }

    /// Synchronize with an external `props.state` change during Phase 1.
    ///
    /// First observation initializes silently (zero mount flash); subsequent
    /// changes launch the editor-matched transition at `now` and return `true`.
    pub fn sync(&mut self, state: CheckState, now: f64) -> bool {
        match self.last_state {
            None => {
                self.last_state = Some(state);
                if state.is_on() {
                    self.last_mark = state;
                }
                false
            }
            Some(prev) if prev == state => false,
            Some(_) => {
                self.trigger(state, now);
                true
            }
        }
    }

    /// Immediately launch a transition into `next` at timestamp `now`.
    pub fn trigger(&mut self, next: CheckState, now: f64) {
        self.last_state = Some(next);
        if next.is_on() {
            self.last_mark = next;
        }
        self.toggled_at = Some(now);
    }

    /// Snap directly to `state` with zero animation.
    pub fn snap(&mut self, state: CheckState) {
        self.last_state = Some(state);
        if state.is_on() {
            self.last_mark = state;
        }
        self.toggled_at = None;
    }

    /// Seconds elapsed since toggle if the animation into `state` is still active.
    pub fn elapsed_at(&self, state: CheckState, now: f64) -> Option<f32> {
        if self.last_state != Some(state) {
            return None;
        }
        let at = self.toggled_at?;
        let elapsed = (now - at).max(0.0) as f32;
        (elapsed < Self::duration_for(state)).then_some(elapsed)
    }

    /// When a frame drawn at `now` stops being valid:
    /// - `None` if settled (host sleeps until next input event),
    /// - `Some(toggled_at)` if scheduled in the future,
    /// - `Some(now)` while actively animating (redraw next display refresh).
    pub fn valid_until(&self, state: CheckState, now: f64) -> Option<f64> {
        if self.last_state != Some(state) {
            return None;
        }
        let at = self.toggled_at?;
        if now < at {
            return Some(at);
        }
        let elapsed = (now - at) as f32;
        (elapsed < Self::duration_for(state)).then_some(now)
    }

    /// Purely sample [`CheckboxLook`] for `state` at timestamp `now`.
    pub fn look_at(&self, state: CheckState, now: f64) -> CheckboxLook {
        CheckboxLook::at(state.is_on(), self.elapsed_at(state, now))
    }

    /// Which mark glyph (`Checked` checkmark vs `Indeterminate` dash) should
    /// paint while filled or collapsing out.
    #[inline]
    pub fn active_mark(&self, state: CheckState) -> CheckState {
        if state.is_on() {
            state
        } else if self.last_state == Some(state) && self.last_mark.is_on() {
            self.last_mark
        } else {
            CheckState::Checked
        }
    }
}

/// Retained state for one checkbox instance — mutated ONLY by [`handle_input`] /
/// [`handle_input_focused`].
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub interact: Interact,
    pub anim: CheckboxAnim,
    show_focus_ring: bool,
}

impl State {
    pub const fn new() -> Self {
        Self {
            interact: Interact::new(),
            anim: CheckboxAnim::new(),
            show_focus_ring: false,
        }
    }

    /// Construct a settled state for an initial [`CheckState`].
    pub const fn settled(state: CheckState) -> Self {
        Self {
            interact: Interact::new(),
            anim: CheckboxAnim::settled(state),
            show_focus_ring: false,
        }
    }

    /// Static preview snapshot (for brand-guide state matrices).
    pub const fn preview(hover: f32, press: f32, show_focus_ring: bool) -> Self {
        Self {
            interact: Interact::preview(hover, press),
            anim: CheckboxAnim::new(),
            show_focus_ring,
        }
    }

    #[inline]
    pub const fn show_focus_ring(&self) -> bool {
        self.show_focus_ring
    }
}

/// Output emitted by [`handle_input`] / [`handle_input_focused`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// True on the frame the user toggled this checkbox via click or keyboard.
    pub toggled: bool,
    /// Proposed next [`CheckState`] (`props.state.toggled()` when `toggled`, else `props.state`).
    pub next_state: CheckState,
    /// True on the frame the primary pointer pressed down inside this checkbox.
    /// Containers read this to move their [`crate::core::FocusSlot`] here.
    pub pressed_down: bool,
    pub hovered: bool,
    pub effects: FrameEffects,
}

/// Placed geometry and already-shaped label produced by [`measure`] /
/// [`layout`] / [`layout_in`]. Shared by [`paint`] and next-frame hit-testing.
#[derive(Clone)]
pub struct Layout {
    /// Full interactive hit rect (16pt box + optional gap + label, at least `ROW_HEIGHT` tall).
    pub rect: Rect,
    /// Placed `16×16pt` checkbox square (anchor for painting and focus halo).
    pub box_rect: Rect,
    /// Optional shaped label, its bounding rect, and first-line baseline Y.
    pub label: Option<(ShapedText, Rect, f32)>,
}

impl Layout {
    #[inline]
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }

    /// Translate the entire measured layout so its top-left lands at `origin`.
    pub fn at(mut self, origin: Pos2) -> Self {
        let delta = origin - self.rect.min;
        self.rect = self.rect.translate(delta);
        self.box_rect = self.box_rect.translate(delta);
        if let Some((_, r, base)) = &mut self.label {
            *r = r.translate(delta);
            *base += delta.y;
        }
        self
    }
}

/// **Phase 1 — Input (`&mut State`)** for standalone/unfocused checkboxes.
///
/// Mutates only `state` in response to events; never measures or paints.
/// For checkboxes participating in a container's [`crate::core::FocusSlot`],
/// call [`handle_input_focused`].
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    handle_input_focused(state, props, layout, false, false, input)
}

/// **Phase 1 — Input (`&mut State`)** with hierarchical focus state supplied
/// by the enclosing container's [`crate::core::FocusSlot`].
///
/// Pass `keyboard_activate = true` (e.g. via [`crate::core::is_activate_key`])
/// when the enclosing focus scope routed `Space` or `Enter` to this focused
/// checkbox. Activation triggers the editor-matched spring + draw-in transition
/// on the exact same frame without latching pointer press state.
pub fn handle_input_focused(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    focused: bool,
    keyboard_activate: bool,
    input: &FrameInput,
) -> Output {
    let interactive = !props.disabled;
    let hit_rect = layout.map(|l| l.rect);
    let res = state.interact.handle_input(hit_rect, interactive, focused, input);
    let mut effects = res.effects;

    if state.anim.sync(props.state, input.time) {
        effects.request_repaint();
    }

    if state.show_focus_ring != res.show_focus_ring {
        state.show_focus_ring = res.show_focus_ring;
        effects.request_repaint();
    }

    let toggled = interactive && (res.clicked || (focused && keyboard_activate));
    let next_state = if toggled { props.state.toggled() } else { props.state };

    if toggled {
        state.anim.trigger(next_state, input.time);
        effects.request_repaint();
    }

    Output {
        toggled,
        next_state,
        pressed_down: res.pressed_down,
        hovered: res.hovered,
        effects,
    }
}

/// **Phase 2a — Measure at natural intrinsic width (`&Props`, pure)**.
pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
    build_layout(props, Pos2::ZERO, None, None, m)
}

/// **Phase 2a — Measure with a width cap (`&Props`, pure)**.
pub fn measure_max_width(props: &Props<'_>, max_w: f32, m: &MeasureCtx<'_>) -> Layout {
    build_layout(props, Pos2::ZERO, None, Some(max_w), m)
}

/// **Phase 2b — Measure & place at `origin` (`&Props`, pure)**.
pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
    build_layout(props, origin, None, None, m)
}

/// **Phase 2b — Place directly into a parent-assigned `rect` (`&Props`, pure)**.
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
    let label_shaped = props.label.map(|txt| {
        let label_max_w = match max_w {
            Some(mw) if mw.is_finite() => (mw - BOX_SIZE - LABEL_GAP).max(16.0),
            _ => 360.0,
        };
        shape_role(m, props.text_role, None, txt, label_max_w, 1)
    });

    let natural_w = match &label_shaped {
        Some(sh) => (BOX_SIZE + LABEL_GAP + sh.width()).ceil(),
        None => BOX_SIZE,
    };
    let natural_h = match &label_shaped {
        Some(sh) => ROW_HEIGHT.max(sh.height().ceil()),
        None => ROW_HEIGHT,
    };

    let final_w = match exact_size {
        Some(s) => s.w.max(BOX_SIZE),
        None => match max_w {
            Some(mw) if mw.is_finite() => natural_w.min(mw).max(BOX_SIZE),
            _ => natural_w,
        },
    };
    let final_h = exact_size.map_or(natural_h, |s| s.h.max(BOX_SIZE));

    let rect = Rect::from_min_size(origin, vec2(final_w, final_h));
    let cy = rect.center().y;
    let box_y = (cy - BOX_SIZE * 0.5).round();
    let box_x = if label_shaped.is_some() {
        rect.left()
    } else {
        (rect.center().x - BOX_SIZE * 0.5).round()
    };
    let box_rect = Rect::from_min_size(pos2(box_x, box_y), vec2(BOX_SIZE, BOX_SIZE));

    let label = label_shaped.map(|sh| {
        let label_x = box_rect.right() + LABEL_GAP;
        let top = sh.metrics.box_top_for_optical_center(cy);
        let base = sh.metrics.baseline_y_from_top(top);
        let r = Rect::from_min_size(pos2(label_x, top), sh.size().to_vec2());
        (sh, r, base)
    });

    Layout { rect, box_rect, label }
}

/// Resolved checkbox colors derived strictly from [`ColorSystem`] roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub unchecked_fill: Color32,
    pub unchecked_border: Color32,
    pub checked_fill: Color32,
    pub checked_border: Option<Color32>,
    pub mark: Color32,
    pub ghost_mark: Color32,
    pub label: Color32,
}

/// Resolve every checkbox color token strictly from pre-baked [`ColorSystem`]
/// roles (zero ad-hoc color mixing; `lerp_color` eases only between adjacent
/// palette steps along `hover_e` / `press_e`).
pub fn resolve_palette(props: &Props<'_>, cs: &ColorSystem, hover_e: f32, press_e: f32) -> Palette {
    let hc = cs.contrast == Contrast::High;

    if props.disabled {
        let muted = if hc { cs.neutral.text_muted } else { cs.neutral.mid };
        let disabled_border = if hc { cs.neutral.border } else { cs.neutral.border_subtle };
        return Palette {
            unchecked_fill: cs.neutral.subtle,
            unchecked_border: disabled_border,
            checked_fill: cs.neutral.fill,
            checked_border: Some(disabled_border),
            mark: muted,
            ghost_mark: Color32::TRANSPARENT,
            label: muted,
        };
    }

    let acc = cs.accent();
    let hover_border = if hc { acc.ink } else { acc.solid };
    let unchecked_fill = if hover_e > 0.001 {
        cs.neutral.fill.gamma_multiply(hover_e)
    } else {
        Color32::TRANSPARENT
    };
    let unchecked_border = lerp_color(cs.neutral.border_strong, hover_border, hover_e);
    let checked_fill =
        lerp_color(lerp_color(acc.solid, acc.solid_hover, hover_e), acc.solid_active, press_e);
    let checked_border = (hc && cs.mode == Mode::Light).then_some(acc.border_strong);

    Palette {
        unchecked_fill,
        unchecked_border,
        checked_fill,
        checked_border,
        mark: acc.on_solid,
        ghost_mark: acc.ink,
        label: cs.neutral.text_primary,
    }
}

/// **Phase 3 — Paint (`&State`, `&Layout`, pure)**.
///
/// Draws strictly at the rects computed in Phase 2 with zero state mutation
/// and zero text re-shaping. Samples `Interact` springs and `CheckboxAnim` at
/// `p.time` and registers exact `valid_until` invalidation automatically.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let hover_e = p.sample(state.interact.hover_channel());
    let press_e = p.sample(state.interact.press_channel());
    if let Some(at) = state.anim.valid_until(props.state, p.time) {
        p.invalid_after(at);
    }

    let palette = resolve_palette(props, cs, hover_e, press_e);
    let look = state.anim.look_at(props.state, p.time);
    let press_scale = lerp(1.0..=PRESS_SCALE, press_e);
    let scale = if props.disabled { 1.0 } else { look.scale.min(press_scale) };

    // Keep resting boxes snapped to the pixel grid; avoid rounding wobble mid-pop.
    let scaled_rect =
        Rect::from_center_size(layout.box_rect.center(), layout.box_rect.size() * scale);
    let box_rect = if (scale - 1.0).abs() < 1e-4 {
        scaled_rect.round_to_pixels(p.painter().pixels_per_point())
    } else {
        scaled_rect
    };

    if look.fill < 1.0 {
        if palette.unchecked_fill != Color32::TRANSPARENT {
            p.rect_filled(box_rect, BOX_RADIUS, palette.unchecked_fill);
        }
        p.rect_stroke(
            box_rect,
            BOX_RADIUS,
            Stroke::new(1.0, palette.unchecked_border),
            StrokeKind::Inside,
        );
    }

    if look.fill > 0.0 {
        let fill_rect = Rect::from_center_size(box_rect.center(), box_rect.size() * look.fill);
        let fill_r = BOX_RADIUS * look.fill;
        p.rect_filled(fill_rect, fill_r, palette.checked_fill);
        if let Some(bdr) = palette.checked_border {
            p.rect_stroke(fill_rect, fill_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }
        let mark_pts: &[(f32, f32)] = if state.anim.active_mark(props.state).is_indeterminate() {
            &DASH_POLYLINE
        } else {
            &CHECK_POLYLINE
        };
        // Blend opaquely against `checked_fill` rather than using partial alpha so
        // egui's 2-segment `Shape::line` never double-blends at the checkmark elbow.
        let mark_color = lerp_color(palette.checked_fill, palette.mark, look.fill);
        paint_mark(
            p,
            box_rect,
            mark_pts,
            look.draw,
            look.check_scale,
            mark_color,
        );
    }

    if !props.disabled && !props.state.is_on() && hover_e > 0.01 && look.fill < 0.99 {
        // Resolve an opaque color against the hovered box fill instead of using partial
        // opacity so the 2-segment checkmark never stacks darker at its bottom corner.
        let interior = lerp_color(cs.neutral.subtle, cs.neutral.fill, hover_e);
        let ghost = lerp_color(
            interior,
            palette.ghost_mark,
            GHOST_ALPHA * hover_e * (1.0 - look.fill),
        );
        paint_mark(p, box_rect, &CHECK_POLYLINE, 1.0, 1.0, ghost);
    }

    if state.show_focus_ring {
        paint_focus_halo(p, layout.box_rect, BOX_RADIUS, cs);
    }

    if let Some((sh, lr, _)) = &layout.label {
        sh.paint_at(p, lr.min, palette.label);
    }
}

/// First `draw` fraction (`0..=1`) along a polyline's arc length.
fn partial_polyline(points: &[Pos2], draw: f32) -> Vec<Pos2> {
    let total: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    if total <= 0.0 {
        return points.to_vec();
    }
    let mut left = total * draw.clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(points.len());
    out.push(points[0]);
    for w in points.windows(2) {
        let len = w[0].distance(w[1]);
        if left >= len {
            out.push(w[1]);
            left -= len;
        } else if len > 0.0 {
            out.push(w[0] + (w[1] - w[0]) * (left / len));
            break;
        }
    }
    out
}

fn paint_mark(
    p: &mut PaintCtx<'_>,
    box_rect: Rect,
    unit_pts: &[(f32, f32)],
    draw: f32,
    scale: f32,
    color: Color32,
) {
    if draw <= 0.0 || color.a() == 0 {
        return;
    }
    let size = box_rect.width() * scale;
    let corner = box_rect.center() - Vec2::splat(size * 0.5);
    let points: Vec<Pos2> = unit_pts
        .iter()
        .map(|&(x, y)| corner + vec2(x, y) * size)
        .collect();
    let stroke_w = box_rect.width() / 8.0;
    p.add_shape(Shape::line(
        partial_polyline(&points, draw),
        Stroke::new(stroke_w, p.apply_opacity(color)),
    ));
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers, Vec2};
    use workspace_rs::theme::palette_v2::{Mode, apca};

    use super::*;
    use crate::core::is_activate_key;
    use crate::tokens::{Accent, ThemeSeed};

    fn synthetic_layout(origin: Pos2, width: f32) -> Layout {
        let rect = Rect::from_min_size(origin, vec2(width, ROW_HEIGHT));
        let box_y = (rect.center().y - BOX_SIZE * 0.5).round();
        let box_rect = Rect::from_min_size(pos2(rect.left(), box_y), vec2(BOX_SIZE, BOX_SIZE));
        Layout { rect, box_rect, label: None }
    }

    #[test]
    fn check_state_transitions_cover_unchecked_checked_and_indeterminate() {
        assert_eq!(CheckState::Unchecked.toggled(), CheckState::Checked);
        assert_eq!(CheckState::Checked.toggled(), CheckState::Unchecked);
        assert_eq!(CheckState::Indeterminate.toggled(), CheckState::Checked);

        assert!(!CheckState::Unchecked.is_on());
        assert!(CheckState::Checked.is_on());
        assert!(CheckState::Indeterminate.is_on());
    }

    #[test]
    fn layout_geometry_places_16pt_box_and_label_cleanly() {
        let ctx = egui::Context::default();
        let _font_system = workspace_rs::register_font_system(&ctx);
        let m = MeasureCtx::new(&ctx, 0.0);

        // Standalone (unlabeled) checkbox
        let solo = layout(&Props::unchecked(), pos2(12.0, 20.0), &m);
        assert_eq!(solo.rect.min, pos2(12.0, 20.0));
        assert_eq!(solo.rect.width(), BOX_SIZE);
        assert_eq!(solo.rect.height(), ROW_HEIGHT);
        assert_eq!(solo.box_rect.size(), vec2(BOX_SIZE, BOX_SIZE));
        assert_eq!(solo.box_rect.left(), 12.0);
        assert_eq!(solo.box_rect.top(), 24.0); // centered in 24pt row: 20 + (24-16)/2
        assert!(solo.label.is_none());

        // Labeled checkbox aligns box at exact same X and places label after 8pt gap
        let labeled = layout(&Props::checked().label("Encrypt vault locally"), pos2(12.0, 20.0), &m);
        assert_eq!(labeled.box_rect, solo.box_rect);
        let (_, label_rect, baseline) = labeled.label.as_ref().expect("label should be shaped");
        assert_eq!(label_rect.left(), labeled.box_rect.right() + LABEL_GAP);
        assert!(labeled.rect.width() >= BOX_SIZE + LABEL_GAP + label_rect.width() - 1.0);
        assert!(baseline > &label_rect.top());

        // Translating via `.at(...)` shifts rect, box_rect, and label identically
        let moved = labeled.clone().at(pos2(100.0, 60.0));
        assert_eq!(moved.rect.min, pos2(100.0, 60.0));
        assert_eq!(moved.box_rect.min, pos2(100.0, 64.0));
        assert_eq!(
            moved.label.as_ref().unwrap().1.min,
            label_rect.min + vec2(88.0, 40.0)
        );
        assert_eq!(moved.label.as_ref().unwrap().2, baseline + 40.0);

        // `layout_in` centers standalone box inside parent-assigned cell
        let cell = Rect::from_min_size(pos2(10.0, 10.0), vec2(32.0, 32.0));
        let placed = layout_in(&Props::indeterminate(), cell, &m);
        assert_eq!(placed.rect, cell);
        assert_eq!(placed.box_rect, Rect::from_min_size(pos2(18.0, 18.0), vec2(16.0, 16.0)));
    }

    #[test]
    fn pointer_click_toggles_unchecked_checked_indeterminate_and_disabled_is_noop() {
        let lay = synthetic_layout(pos2(10.0, 10.0), 140.0);
        let center = lay.rect.center();

        // Unchecked -> Checked -> Unchecked
        let mut st = State::settled(CheckState::Unchecked);
        let props_off = Props::unchecked().label("Task");
        let down = FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(center, true);
        let o_down = handle_input(&mut st, &props_off, Some(&lay), &down);
        assert!(!o_down.toggled);
        assert!(o_down.pressed_down);
        assert_eq!(o_down.next_state, CheckState::Unchecked);

        let up = FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(center);
        let o_up = handle_input(&mut st, &props_off, Some(&lay), &up);
        assert!(o_up.toggled);
        assert_eq!(o_up.next_state, CheckState::Checked);
        assert!(o_up.effects.needs_repaint);

        let props_on = Props::checked().label("Task");
        let down2 = FrameInput::idle(2.0, 0.016, Vec2::ZERO).with_primary_down(center, true);
        handle_input(&mut st, &props_on, Some(&lay), &down2);
        let up2 = FrameInput::idle(2.05, 0.016, Vec2::ZERO).with_primary_release(center);
        let o_up2 = handle_input(&mut st, &props_on, Some(&lay), &up2);
        assert!(o_up2.toggled);
        assert_eq!(o_up2.next_state, CheckState::Unchecked);

        // Indeterminate -> Checked
        let mut st_ind = State::settled(CheckState::Indeterminate);
        let props_ind = Props::indeterminate().label("Select all");
        handle_input(&mut st_ind, &props_ind, Some(&lay), &down);
        let o_ind = handle_input(&mut st_ind, &props_ind, Some(&lay), &up);
        assert!(o_ind.toggled);
        assert_eq!(o_ind.next_state, CheckState::Checked);

        // Disabled is a strict no-op for both pointer and keyboard
        let mut st_dis = State::settled(CheckState::Unchecked);
        let props_dis = Props::unchecked().label("Locked").disabled(true);
        let o_dis_down = handle_input(&mut st_dis, &props_dis, Some(&lay), &down);
        let o_dis_up = handle_input(&mut st_dis, &props_dis, Some(&lay), &up);
        assert!(!o_dis_down.pressed_down && !o_dis_down.toggled);
        assert!(!o_dis_up.toggled && o_dis_up.next_state == CheckState::Unchecked);

        let mut space_in =
            FrameInput::idle(3.0, 0.016, Vec2::ZERO).with_key(Key::Space, Modifiers::NONE);
        space_in.keyboard_focus_visible = true;
        let o_dis_key = handle_input_focused(
            &mut st_dis,
            &props_dis,
            Some(&lay),
            true,
            is_activate_key(&space_in),
            &space_in,
        );
        assert!(!o_dis_key.toggled);
        assert!(!st_dis.show_focus_ring());
    }

    #[test]
    fn keyboard_space_and_enter_toggle_when_focused_and_show_focus_ring() {
        let mut st = State::settled(CheckState::Unchecked);
        let props_off = Props::unchecked().label("Sync offline");

        let mut space_in =
            FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_key(Key::Space, Modifiers::NONE);
        space_in.keyboard_focus_visible = true;
        let out_space = handle_input_focused(
            &mut st,
            &props_off,
            None,
            true,
            is_activate_key(&space_in),
            &space_in,
        );
        assert!(out_space.toggled);
        assert_eq!(out_space.next_state, CheckState::Checked);
        assert!(st.show_focus_ring());
        assert_eq!(st.interact.press_channel().target(), 0.0);

        let props_on = Props::checked().label("Sync offline");
        let mut enter_in =
            FrameInput::idle(2.0, 0.016, Vec2::ZERO).with_key(Key::Enter, Modifiers::NONE);
        enter_in.keyboard_focus_visible = true;
        let out_enter = handle_input_focused(
            &mut st,
            &props_on,
            None,
            true,
            is_activate_key(&enter_in),
            &enter_in,
        );
        assert!(out_enter.toggled);
        assert_eq!(out_enter.next_state, CheckState::Unchecked);

        // Unfocused ignores keyboard activation
        let out_unfocused = handle_input_focused(
            &mut st,
            &props_off,
            None,
            false,
            is_activate_key(&space_in),
            &space_in,
        );
        assert!(!out_unfocused.toggled);
    }

    #[test]
    fn animation_pops_draws_in_and_settles_with_exact_valid_until() {
        let mut anim = CheckboxAnim::settled(CheckState::Unchecked);
        assert_eq!(anim.valid_until(CheckState::Unchecked, 0.0), None);
        let rest_off = anim.look_at(CheckState::Unchecked, 0.0);
        assert_eq!(rest_off.scale, 1.0);
        assert_eq!(rest_off.fill, 0.0);

        // Trigger Unchecked -> Checked at t = 1.0
        anim.trigger(CheckState::Checked, 1.0);
        assert_eq!(anim.valid_until(CheckState::Checked, 1.0), Some(1.0));
        let start = anim.look_at(CheckState::Checked, 1.0);
        assert!((start.scale - PRESS_SCALE).abs() < 1e-4);
        assert_eq!(start.fill, 0.0);
        assert_eq!(start.draw, 0.0);

        // Mid-pop: box overshoots past 1.0, fill is growing, check is drawing in
        let mid = anim.look_at(CheckState::Checked, 1.11);
        assert_eq!(anim.valid_until(CheckState::Checked, 1.11), Some(1.11));
        assert!(mid.scale > 1.0, "expected overshoot pop, got {}", mid.scale);
        assert!(mid.fill > 0.5 && mid.fill < 1.0);
        assert!(mid.draw > 0.0 && mid.draw < 1.0);

        // Settled once >= POP_SECS (0.22s) elapsed
        assert_eq!(anim.valid_until(CheckState::Checked, 1.25), None);
        let done = anim.look_at(CheckState::Checked, 1.25);
        assert_eq!(done.scale, 1.0);
        assert_eq!(done.fill, 1.0);
        assert_eq!(done.draw, 1.0);
        assert_eq!(done.check_scale, 1.0);

        // Uncheck collapses fill over FILL_SECS (0.14s), remembering the last mark
        anim.trigger(CheckState::Indeterminate, 2.0);
        anim.trigger(CheckState::Unchecked, 3.0);
        assert_eq!(anim.active_mark(CheckState::Unchecked), CheckState::Indeterminate);
        assert_eq!(anim.valid_until(CheckState::Unchecked, 3.07), Some(3.07));
        let collapsing = anim.look_at(CheckState::Unchecked, 3.07);
        assert!(collapsing.fill > 0.0 && collapsing.fill < 1.0);
        assert_eq!(anim.valid_until(CheckState::Unchecked, 3.15), None);
        assert_eq!(anim.look_at(CheckState::Unchecked, 3.15).fill, 0.0);
    }

    #[test]
    fn palette_tokens_respect_standard_and_high_contrast_across_modes_and_accents() {
        let presets = ThemeSeed::presets();
        for mut seed in presets {
            for accent in [Accent::Yellow, Accent::Blue, Accent::Ink, Accent::Red] {
                seed.accent = accent;
                for mode in [Mode::Dark, Mode::Light] {
                    let std_cs = ColorSystem::derive_with_contrast(seed, mode, Contrast::Standard);
                    let hc_cs = ColorSystem::derive_with_contrast(seed, mode, Contrast::High);

                    let p_std = resolve_palette(&Props::checked(), &std_cs, 0.0, 0.0);
                    let p_hc = resolve_palette(&Props::checked(), &hc_cs, 0.0, 0.0);

                    let mode_name = if mode == Mode::Dark { "Dark" } else { "Light" };
                    // Checked mark over solid fill always meets ColorSystem APCA floors
                    assert!(
                        apca(p_std.mark, p_std.checked_fill) >= 64.0,
                        "Standard checked mark APCA too low for {} {:?} {mode_name}",
                        seed.name,
                        accent
                    );
                    assert!(
                        apca(p_hc.mark, p_hc.checked_fill) >= 73.0,
                        "High Contrast checked mark APCA too low for {} {:?} {mode_name}",
                        seed.name,
                        accent
                    );

                    // Unchecked resting border maps strictly to neutral.border_strong
                    assert_eq!(p_std.unchecked_border, std_cs.neutral.border_strong);
                    assert_eq!(p_hc.unchecked_border, hc_cs.neutral.border_strong);

                    // Disabled state uses stronger border & text_muted in High Contrast
                    let d_std = resolve_palette(&Props::checked().disabled(true), &std_cs, 0.0, 0.0);
                    let d_hc = resolve_palette(&Props::checked().disabled(true), &hc_cs, 0.0, 0.0);
                    assert_eq!(d_std.unchecked_border, std_cs.neutral.border_subtle);
                    assert_eq!(d_hc.unchecked_border, hc_cs.neutral.border);
                    assert_eq!(d_std.mark, std_cs.neutral.mid);
                    assert_eq!(d_hc.mark, hc_cs.neutral.text_muted);
                    assert_eq!(d_hc.label, hc_cs.neutral.text_muted);
                    assert!(d_hc.checked_border.is_some());
                }
            }
        }
    }

    #[test]
    fn paint_registers_valid_until_while_animating_and_goes_idle_when_settled() {
        let ctx = egui::Context::default();
        let _font_system = workspace_rs::register_font_system(&ctx);
        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, Contrast::Standard);
        let m = MeasureCtx::new(&ctx, 1.0);

        let mut st = State::settled(CheckState::Unchecked);
        let props_off = Props::unchecked().label("Publish draft");
        let lay = layout(&props_off, pos2(8.0, 8.0), &m);

        // Toggle via Space while focused at t = 1.0
        let mut space_in =
            FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_key(Key::Space, Modifiers::NONE);
        space_in.keyboard_focus_visible = true;
        let out = handle_input_focused(&mut st, &props_off, Some(&lay), true, is_activate_key(&space_in), &space_in);
        assert!(out.toggled);
        let props_on = Props::new(out.next_state).label("Publish draft");

        // Mid-animation paint at t = 1.08 requests next frame
        let mut p_mid = PaintCtx::new(ctx.layer_painter(egui::LayerId::background()), 1.08);
        paint(&st, &props_on, &lay, &cs, &mut p_mid);
        assert_eq!(p_mid.valid_until, Some(1.08));
        assert!(p_mid.stats.total() > 0);

        // Settled paint at t = 1.30 leaves valid_until = None (completely idle)
        let mut p_done = PaintCtx::new(ctx.layer_painter(egui::LayerId::background()), 1.30);
        paint(&st, &props_on, &lay, &cs, &mut p_done);
        assert_eq!(p_done.valid_until, None);
        assert!(p_done.stats.total() > 0);
    }
}
