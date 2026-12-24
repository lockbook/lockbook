//! Value controls (switch, checkbox, radio, segmented, stepper, slider, select
//! trigger), floating menus with 1-level submenus, and settings-list layout for
//! Design Lab's `Controls` page.
//!
//! Nothing here owns a color, border, shadow, radius, or shortcut treatment.
//! Every control resolves its chrome from tokens other pages already decide:
//! - "on" fills come from [`PrimaryFill`](super::button::PrimaryFill) or
//!   [`SelectionSurface`](super::elements::SelectionSurface) via [`value_chrome`];
//! - empty channels and joined plates come from
//!   [`SecondaryStyle`](super::button::SecondaryStyle);
//! - field-shaped triggers come from [`InputStyle`];
//! - floating panels come from [`DesignElements::paint_overlay`](super::elements::DesignElements::paint_overlay);
//! - shortcuts, corners, focus rings, icon tone, and knob lift come from
//!   [`DesignElements`].
//!
//! [`ControlStyle`] therefore only holds the choices that are genuinely about
//! controls: which token an "on" state binds to, how value controls are shaped,
//! and how menus and settings lists are arranged.

use egui::emath::GuiRounding as _;
use egui::emath::easing::{back_out, cubic_in, cubic_out};
use egui::{
    Area, Color32, CornerRadius, CursorIcon, Frame, Id, Order, Painter, Pos2, Rect, Response,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, lerp, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use lb_ui::tokens::{
    ColorSystem, Ink, Space, SurfaceGround, TextRole, Weight, lerp_color, shortcut_tokens,
};

use crate::components::foundation::text_paint::{paint_on_baseline, paint_role, prepare_custom};

use super::button::{
    AnimChannel, ButtonSize, ButtonStyle, DangerRest, ElevationStyle, Emphasis, SecondaryStyle,
    Tone, button_chrome, keyboard_focus_visible, tactile_shadow,
};
use super::chrome::{SelectionChrome, step_hover_press};
use super::elements::{
    DesignElements, IconStyle, IconTone, MotionAttack, SelectionSurface, paint_icon_centered,
    viewport_reveal_sample,
};
use super::input::{
    InputFrameState, InputSize, InputStyle, KbdCaps, measure_kbd, paint_input_frame,
    paint_kbd_right_on,
};

/// Phosphor `plus` (not yet in the curated `phosphor` constant set).
const PLUS: &str = "\u{e3d4}";
/// Phosphor `caret-up-down` — the "this opens a list of values" affordance.
const CARET_UP_DOWN: &str = "\u{e140}";

// ---------------------------------------------------------------------------
// 1. Control tokens
// ---------------------------------------------------------------------------

/// Which system token an "on" value binds to — shared by switch, checkbox,
/// radio, slider fill, and the segmented underline so they always agree.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ValueInk {
    /// Same fill as the primary button — "on" reads as a commitment.
    #[default]
    Primary,
    /// Always the accent solid, even when primary buttons are restrained ink —
    /// reserves the accent for state rather than action.
    Accent,
    /// Same chrome as a selected row — "on" reads as a selection.
    Selection,
}

impl ValueInk {
    pub const ALL: [Self; 3] = [Self::Primary, Self::Accent, Self::Selection];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Primary => "Primary fill",
            Self::Accent => "Accent solid",
            Self::Selection => "Selection chrome",
        }
    }
}

/// Whether value controls keep their classic round forms or adopt the corner ramp.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ValueShape {
    /// Capsule switch, round knobs — familiar regardless of `CornerStyle`.
    #[default]
    Round,
    /// Track, knob, and box radii follow `CornerStyle` like every other control.
    Cornered,
}

impl ValueShape {
    pub const ALL: [Self; 2] = [Self::Round, Self::Cornered];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Round => "Round · classic",
            Self::Cornered => "Cornered · follows ramp",
        }
    }
}

/// Non-color state cue on switches (matters most when "on" ink is monochrome).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SwitchCue {
    /// Knob position and track fill only.
    #[default]
    Position,
    /// `I` / `O` marks inside the track.
    Marks,
    /// Checkmark inside the knob while on.
    KnobCheck,
}

impl SwitchCue {
    pub const ALL: [Self; 3] = [Self::Position, Self::Marks, Self::KnobCheck];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Position => "Position only",
            Self::Marks => "I / O marks",
            Self::KnobCheck => "Check in knob",
        }
    }
}

/// Visual structure of an inline 2–4 option segmented control.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SegmentedStyle {
    /// Secondary-style well with a raised sliding thumb.
    #[default]
    RaisedThumb,
    /// Secondary-style well with the active segment in selection chrome.
    SelectionFill,
    /// Borderless labels over a rule, active segment underlined in value ink.
    Underline,
}

impl SegmentedStyle {
    pub const ALL: [Self; 3] = [Self::RaisedThumb, Self::SelectionFill, Self::Underline];

    pub const fn label(self) -> &'static str {
        match self {
            Self::RaisedThumb => "Raised thumb",
            Self::SelectionFill => "Selection fill",
            Self::Underline => "Underline",
        }
    }
}

/// What a closed select looks like before it opens.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum PickerTrigger {
    /// A secondary button with a caret — choosing is an action.
    #[default]
    Button,
    /// An input frame with a caret — the value is a field.
    Field,
    /// Bare value text with up/down chevrons — the quietest, for dense lists.
    Inline,
}

impl PickerTrigger {
    pub const ALL: [Self; 3] = [Self::Button, Self::Field, Self::Inline];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Button => "Button",
            Self::Field => "Field",
            Self::Inline => "Inline value",
        }
    }
}

pub use super::elements::ListGrouping as SettingsGroup;

/// Where a color choice shows its options.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SwatchLayout {
    /// Every option visible as a row of swatches: one click, no names.
    #[default]
    Row,
    /// The swatch row with the chosen option's name beside it.
    Named,
    /// A select: one swatch and its name, the rest behind a click.
    Select,
}

impl SwatchLayout {
    pub const ALL: [Self; 3] = [Self::Row, Self::Named, Self::Select];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Row => "Swatch row",
            Self::Named => "Row + name",
            Self::Select => "Select",
        }
    }
}

/// What one color swatch looks like.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SwatchShape {
    /// A round dot of the solid color.
    #[default]
    Dot,
    /// A square of the solid color on the corner ramp.
    Chip,
    /// A tinted plate with text in the color: how the accent will actually
    /// appear, as a wash and as ink, instead of a bare paint chip.
    Sample,
}

impl SwatchShape {
    pub const ALL: [Self; 3] = [Self::Dot, Self::Chip, Self::Sample];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dot => "Dot",
            Self::Chip => "Chip · corner ramp",
            Self::Sample => "Sample · tint + ink",
        }
    }
}

/// How the chosen swatch is marked.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SwatchCue {
    /// An offset ring in the swatch's own color.
    #[default]
    Ring,
    /// A check mark inside the swatch.
    Check,
    /// The system selection plate behind the swatch.
    Plate,
}

impl SwatchCue {
    pub const ALL: [Self; 3] = [Self::Ring, Self::Check, Self::Plate];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ring => "Own-color ring",
            Self::Check => "Check mark",
            Self::Plate => "Selection plate",
        }
    }
}

/// What the hovered (or keyboard-highlighted) menu row looks like.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MenuHighlight {
    /// Neutral Step 4 wash — the menu stays quiet while you travel through it.
    #[default]
    Neutral,
    /// The same chrome as a selected row elsewhere in the app.
    Selection,
    /// The primary button fill — unmistakable, classic desktop menu.
    Solid,
}

impl MenuHighlight {
    pub const ALL: [Self; 3] = [Self::Neutral, Self::Selection, Self::Solid];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Neutral => "Neutral wash",
            Self::Selection => "Selection chrome",
            Self::Solid => "Primary fill",
        }
    }
}

/// Which menu rows carry a leading icon.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MenuIconStyle {
    /// Icons only on landmark actions; the rest align as text.
    #[default]
    Muted,
    /// No icons: label, checkmark, and shortcut only.
    Hidden,
    /// An icon on every row that has one.
    Full,
}

impl MenuIconStyle {
    pub const ALL: [Self; 3] = [Self::Muted, Self::Hidden, Self::Full];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Muted => "Landmarks only",
            Self::Hidden => "Text only",
            Self::Full => "Every row",
        }
    }
}

/// How a checked menu row (an active toggle or the current choice) is marked.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MenuCheck {
    /// Checkmark in the leading column, replacing the row's icon.
    #[default]
    Leading,
    /// Checkmark at the trailing edge; the row keeps its icon.
    Trailing,
    /// The whole row holds selection chrome; no glyph.
    Row,
}

impl MenuCheck {
    pub const ALL: [Self; 3] = [Self::Leading, Self::Trailing, Self::Row];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Leading => "Leading check",
            Self::Trailing => "Trailing check",
            Self::Row => "Selected row",
        }
    }
}

/// Row height rhythm inside menus and popovers.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MenuDensity {
    Compact,
    #[default]
    Default,
    Airy,
}

impl MenuDensity {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Default, Self::Airy];

    pub const fn row_h(self) -> f32 {
        match self {
            Self::Compact => 28.0,
            Self::Default => 30.0,
            Self::Airy => 34.0,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact · 28pt",
            Self::Default => "Default · 30pt",
            Self::Airy => "Airy · 34pt",
        }
    }
}

/// Where inline & block formatting lives in a toolbar-free markdown editor.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum EditorFormatSurface {
    #[default]
    Both,
    SelectionBubble,
    ContextSubmenu,
}

impl EditorFormatSurface {
    pub const ALL: [Self; 3] = [Self::Both, Self::SelectionBubble, Self::ContextSubmenu];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Both => "Both",
            Self::SelectionBubble => "Bubble",
            Self::ContextSubmenu => "Context menu",
        }
    }

    pub const fn shows_bubble(self) -> bool {
        matches!(self, Self::Both | Self::SelectionBubble)
    }

    pub const fn shows_context_submenus(self) -> bool {
        matches!(self, Self::Both | Self::ContextSubmenu)
    }
}

/// How pickers, dropdowns, and context menus enter and exit the screen.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MenuMotion {
    /// Zero-latency crisp pop (0ms).
    Instant,
    /// Quick 100ms opacity fade with no vertical shift.
    Fade,
    /// Physical paper settle: fade in while lowering (`-6pt → 0`, 140ms) and lower further on exit.
    #[default]
    #[serde(alias = "Glide")]
    Paper,
    /// Subtle upward settle (`+5pt → 0`, 130ms).
    Lift,
}

impl MenuMotion {
    pub const ALL: [Self; 4] = [Self::Instant, Self::Fade, Self::Paper, Self::Lift];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant · 0ms",
            Self::Fade => "Fade · 100ms",
            Self::Paper => "Paper · 140ms",
            Self::Lift => "Lift · 130ms",
        }
    }

    pub const fn duration_secs(self, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, super::elements::MotionAttack::Instant) {
            return 0.0;
        }
        match self {
            Self::Instant => 0.0,
            Self::Fade => 0.100,
            Self::Paper => 0.140,
            Self::Lift => 0.130,
        }
    }

    pub const fn exit_secs(self, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, super::elements::MotionAttack::Instant) {
            return 0.0;
        }
        match self {
            Self::Instant => 0.0,
            Self::Fade => 0.080,
            Self::Paper => 0.100,
            Self::Lift => 0.095,
        }
    }

    pub const fn offset_pts(self) -> f32 {
        match self {
            Self::Paper => 6.0,
            Self::Lift => 5.0,
            Self::Instant | Self::Fade => 0.0,
        }
    }

    /// Sample `(alpha, dy_pts)` during entrance (`u` in `0..=1`).
    pub fn enter_sample(self, u: f32) -> (f32, f32) {
        let u = u.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(4);
        match self {
            Self::Instant => (1.0, 0.0),
            Self::Fade => (ease, 0.0),
            Self::Paper => (ease, -(1.0 - ease) * self.offset_pts()),
            Self::Lift => (ease, (1.0 - ease) * self.offset_pts()),
        }
    }

    /// Sample `(alpha, dy_pts)` during exit (`u` in `0..=1`).
    pub fn exit_sample(self, u: f32) -> (f32, f32) {
        let u = u.clamp(0.0, 1.0);
        let ease_in = u * u;
        let alpha = 1.0 - ease_in;
        match self {
            Self::Instant => (0.0, 0.0),
            Self::Fade => (alpha, 0.0),
            Self::Paper | Self::Lift => (alpha, ease_in * (self.offset_pts() + 2.0)),
        }
    }
}

/// Control-specific choices; everything else is inherited from the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ControlStyle {
    pub value_ink: ValueInk,
    pub value_shape: ValueShape,
    pub switch_cue: SwitchCue,
    pub segmented: SegmentedStyle,
    pub picker: PickerTrigger,
    pub settings_group: SettingsGroup,
    pub swatch_layout: SwatchLayout,
    pub swatch_shape: SwatchShape,
    pub swatch_cue: SwatchCue,
    pub menu_highlight: MenuHighlight,
    pub menu_icons: MenuIconStyle,
    pub menu_check: MenuCheck,
    pub menu_density: MenuDensity,
    pub menu_motion: MenuMotion,
    pub editor_format: EditorFormatSurface,
}

// ---------------------------------------------------------------------------
// 2. Cascading control context
// ---------------------------------------------------------------------------

/// Everything a control needs to resolve its chrome, passed top-down so nested
/// surfaces override only the axis they introduce (`c.on(ground)`).
#[derive(Clone, Copy)]
pub struct Ctl<'a> {
    pub cs: &'a ColorSystem,
    pub btn: ButtonStyle,
    pub input: InputStyle,
    pub ctrl: ControlStyle,
    pub ground: SurfaceGround,
    pub disabled: bool,
    /// Paint the keyboard focus ring unconditionally (state specimens).
    pub force_focus: bool,
}

impl<'a> Ctl<'a> {
    pub fn new(
        cs: &'a ColorSystem, btn: ButtonStyle, input: InputStyle, ctrl: ControlStyle,
    ) -> Self {
        Self {
            cs,
            btn,
            input,
            ctrl,
            ground: SurfaceGround::Canvas,
            disabled: false,
            force_focus: false,
        }
    }

    pub fn el(&self) -> DesignElements {
        self.btn.elements
    }

    pub fn on(self, ground: SurfaceGround) -> Self {
        Self { ground, ..self }
    }

    /// The ground a `SurfaceStyle::card_fill` card presents to its children.
    pub fn on_card(self) -> Self {
        let ground = if self.el().surface.card_fill(self.cs) == self.cs.neutral.canvas {
            SurfaceGround::Canvas
        } else {
            SurfaceGround::Chrome
        };
        Self { ground, ..self }
    }

    /// Ground for controls sitting on a surface painted `fill`.
    pub fn on_fill(self, fill: Color32) -> Self {
        let ground = if fill == self.cs.neutral.canvas {
            SurfaceGround::Canvas
        } else {
            SurfaceGround::Chrome
        };
        Self { ground, ..self }
    }

    pub fn with(self, ctrl: ControlStyle) -> Self {
        Self { ctrl, ..self }
    }

    pub fn disabled(self, disabled: bool) -> Self {
        Self { disabled, ..self }
    }

    pub fn focused(self, force_focus: bool) -> Self {
        Self { force_focus, ..self }
    }

    fn shows_focus(&self, ui: &Ui, resp: &Response) -> bool {
        self.force_focus || (!self.disabled && resp.has_focus() && keyboard_focus_visible(ui.ctx()))
    }
}

// ---------------------------------------------------------------------------
// 3. Shared chrome resolvers
// ---------------------------------------------------------------------------

/// Resolved "on" chrome for any value control.
#[derive(Clone, Copy, Debug)]
pub struct ValueChrome {
    /// Track / box / dot-ring fill.
    pub fill: Color32,
    pub stroke: Stroke,
    /// Check, dash, and track-mark ink painted on `fill`.
    pub glyph: Color32,
    /// Switch knob and radio dot.
    pub knob: Color32,
    /// Thin indicators that sit on the ground rather than on `fill`
    /// (slider fill, segmented underline).
    pub indicator: Color32,
}

/// Resolve the "on" chrome from [`ValueInk`] × the tokens it points at.
pub fn value_chrome(c: &Ctl, hover_t: f32, press_t: f32) -> ValueChrome {
    let cs = c.cs;
    let neu = cs.neutral;
    if c.disabled {
        return ValueChrome {
            fill: neu.border_subtle,
            stroke: Stroke::NONE,
            glyph: neu.subtle,
            knob: neu.subtle,
            indicator: neu.border,
        };
    }
    let solid = |tone: Tone| {
        let b = button_chrome(
            cs,
            c.btn,
            Emphasis::Primary,
            tone,
            c.ground,
            false,
            false,
            hover_t,
            press_t,
        );
        ValueChrome {
            fill: b.fill,
            stroke: Stroke::NONE,
            glyph: b.label,
            knob: b.label,
            indicator: b.fill,
        }
    };
    match c.ctrl.value_ink {
        ValueInk::Primary => solid(c.btn.primary.tone()),
        ValueInk::Accent => solid(Tone::Accent),
        ValueInk::Selection => {
            let acc = cs.accent();
            let sc = SelectionChrome::resolve(cs, c.el(), c.ground, acc, hover_t, press_t);
            let (glyph, knob, indicator) = match c.el().selection_surface {
                SelectionSurface::AccentTint => (acc.ink, acc.solid, acc.solid),
                SelectionSurface::NeutralStep => {
                    (neu.text_primary, neu.text_primary, neu.text_secondary)
                }
                SelectionSurface::AccentSolid => (acc.on_solid, acc.on_solid, acc.solid),
            };
            ValueChrome { fill: sc.fill, stroke: sc.stroke, glyph, knob, indicator }
        }
    }
}

/// A fill with an optional 1pt inside stroke.
#[derive(Clone, Copy, Debug)]
pub struct PlateChrome {
    pub fill: Color32,
    pub stroke: Stroke,
}

impl PlateChrome {
    fn paint(self, painter: &Painter, rect: Rect, radius: f32) {
        if self.fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, radius, self.fill);
        }
        if self.stroke != Stroke::NONE {
            painter.rect_stroke(rect, radius, self.stroke, StrokeKind::Inside);
        }
    }
}

/// The empty channel behind a knob (switch off-track, slider rail). Follows
/// [`SecondaryStyle`] one step deeper than a button so a knob stays legible.
pub fn channel_chrome(c: &Ctl, hover_t: f32) -> PlateChrome {
    let neu = c.cs.neutral;
    if c.disabled {
        return match c.btn.secondary {
            SecondaryStyle::Outline => PlateChrome {
                fill: Color32::TRANSPARENT,
                stroke: Stroke::new(1.0, neu.border_subtle),
            },
            SecondaryStyle::Plate | SecondaryStyle::Bordered => {
                PlateChrome { fill: neu.fill, stroke: Stroke::NONE }
            }
        };
    }
    match c.btn.secondary {
        SecondaryStyle::Plate => PlateChrome {
            fill: lerp_color(neu.fill_active, neu.border_subtle, hover_t),
            stroke: Stroke::NONE,
        },
        SecondaryStyle::Bordered => PlateChrome {
            fill: lerp_color(neu.fill_hover, neu.fill_active, hover_t),
            stroke: Stroke::new(1.0, lerp_color(neu.border, neu.border_strong, hover_t)),
        },
        SecondaryStyle::Outline => PlateChrome {
            fill: if hover_t > 0.001 {
                neu.fill.gamma_multiply(hover_t)
            } else {
                Color32::TRANSPARENT
            },
            stroke: Stroke::new(1.0, lerp_color(neu.border, neu.border_strong, hover_t)),
        },
    }
}

/// The resting Secondary-button plate, reused as the well of a segmented
/// control and the body of a stepper.
pub fn plate_chrome(c: &Ctl) -> PlateChrome {
    let b = button_chrome(
        c.cs,
        c.btn,
        Emphasis::Secondary,
        Tone::Neutral,
        c.ground,
        false,
        c.disabled,
        0.0,
        0.0,
    );
    PlateChrome { fill: b.fill, stroke: b.border.map_or(Stroke::NONE, |col| Stroke::new(1.0, col)) }
}

/// Knob resting on an unfilled or neutral channel.
fn knob_rest(c: &Ctl) -> Color32 {
    let neu = c.cs.neutral;
    if c.disabled {
        return match c.cs.mode {
            Mode::Light => neu.canvas,
            Mode::Dark => neu.border_strong,
        };
    }
    if c.btn.secondary == SecondaryStyle::Outline {
        return neu.text_muted;
    }
    match c.cs.mode {
        Mode::Light => neu.canvas,
        Mode::Dark => neu.text_primary,
    }
}

/// Whether raised parts (knobs, thumbs, joined plates) cast the tactile contact shadow.
fn lifts(c: &Ctl) -> bool {
    !c.disabled
        && matches!(c.el().elevation, ElevationStyle::TactileLight | ElevationStyle::HoverGlow)
}

fn paint_knob(painter: &Painter, c: &Ctl, rect: Rect, radius: f32, fill: Color32) {
    if lifts(c) {
        painter.add(
            tactile_shadow(c.cs.mode, 0.0)
                .as_shape(rect, CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)),
        );
    }
    painter.rect_filled(rect, radius, fill);
}

/// How long a knob or thumb takes to travel, derived from the hover attack token.
fn travel_secs(el: DesignElements) -> f32 {
    let attack = el.motion_attack.duration_secs();
    if attack <= 0.001 { 0.0 } else { (attack + 0.08).min(0.24) }
}

/// Step a persisted scalar toward `target`, snapping on first sight so
/// controls never animate in from zero when a page first paints.
fn step_scalar(ui: &Ui, id: Id, target: f32, secs: f32) -> f32 {
    let now = ui.ctx().input(|i| i.time);
    let mut ch = ui
        .ctx()
        .data(|d| d.get_temp::<AnimChannel>(id))
        .unwrap_or_else(|| {
            let mut init = AnimChannel::default();
            init.snap(target, now);
            init
        });
    let (t, moving) = ch.step(target, now, secs);
    ui.ctx().data_mut(|d| d.insert_temp(id, ch));
    if moving {
        ui.ctx().request_repaint();
    }
    t
}

// ---------------------------------------------------------------------------
// 4. Text helpers (control typography)
// ---------------------------------------------------------------------------

/// Control label metrics shared with menus, choice rows, and compact inputs.
pub(crate) const LABEL_SIZE: f32 = 13.5;
pub(crate) const LABEL_LH: f32 = 18.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HAlign {
    Left,
    Center,
    Right,
}

/// Paint one line of text vertically centered on `cy`; returns its width.
#[allow(clippy::too_many_arguments)]
pub(crate) fn line(
    ui: &Ui, text: &str, size: f32, lh: f32, weight: Weight, color: Color32, x: f32, cy: f32,
    max_w: f32, mono: bool, align: HAlign,
) -> f32 {
    let sh = prepare_custom(ui.ctx(), text, size, lh, weight, max_w.max(16.0), 1, mono);
    let w = sh.width();
    let left = match align {
        HAlign::Left => x,
        HAlign::Center => x - w * 0.5,
        HAlign::Right => x - w,
    };
    paint_on_baseline(ui.painter(), &sh, left, cy + sh.metrics.ascender_h * 0.5, color);
    w
}

pub(crate) fn measure(ui: &Ui, text: &str, size: f32, lh: f32, weight: Weight, mono: bool) -> f32 {
    prepare_custom(ui.ctx(), text, size, lh, weight, 480.0, 1, mono).width()
}

// ---------------------------------------------------------------------------
// 5. Switch (instant-apply boolean)
// ---------------------------------------------------------------------------

pub const SWITCH_W: f32 = 38.0;
pub const SWITCH_H: f32 = 22.0;

/// Instant-apply switch. Returns `true` when toggled.
pub fn switch(ui: &mut Ui, c: &Ctl, id: Id, on: &mut bool) -> bool {
    let el = c.el();
    let sense = if c.disabled { Sense::hover() } else { Sense::click() };
    let (rect, _) = ui.allocate_exact_size(vec2(SWITCH_W, SWITCH_H), Sense::hover());
    let resp = ui.interact(rect, id, sense);
    let mut changed = false;
    if !c.disabled {
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            *on = !*on;
            changed = true;
        }
    }

    let radius = match c.ctrl.value_shape {
        ValueShape::Round => SWITCH_H * 0.5,
        ValueShape::Cornered => el.corner.control_radius(SWITCH_H).min(SWITCH_H * 0.5),
    };
    let t = step_scalar(ui, id.with("switch_t"), if *on { 1.0 } else { 0.0 }, travel_secs(el));
    let hp = step_hover_press(
        ui.ctx(),
        id,
        el,
        rect,
        radius,
        !c.disabled && resp.hovered(),
        !c.disabled && resp.is_pointer_button_down_on(),
        ui.ctx().input(|i| i.time),
    );

    let off = channel_chrome(c, hp.hover_t);
    let onc = value_chrome(c, hp.hover_t, hp.press_t);
    let painter = ui.painter();
    let fill = lerp_color(off.fill, onc.fill, t);
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    for (stroke, a) in [(off.stroke, 1.0 - t), (onc.stroke, t)] {
        if stroke != Stroke::NONE && a > 0.01 {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(stroke.width, stroke.color.gamma_multiply(a)),
                StrokeKind::Inside,
            );
        }
    }

    // Knob: stretches toward the far side while held, like a physical rocker.
    let pad = 2.5;
    let d = SWITCH_H - pad * 2.0;
    let knob_w = d + 3.0 * hp.press_t;
    let x_off = rect.left() + pad;
    let x_on = rect.right() - pad - knob_w;
    let knob_rect =
        Rect::from_min_size(pos2(x_off + (x_on - x_off) * t, rect.top() + pad), vec2(knob_w, d));
    let knob_r = match c.ctrl.value_shape {
        ValueShape::Round => d * 0.5,
        ValueShape::Cornered => (radius - pad).max(1.5),
    };

    if c.ctrl.switch_cue == SwitchCue::Marks {
        let cy = rect.center().y;
        if t > 0.01 {
            let x = rect.left() + pad + d * 0.5 + 0.5;
            painter.line_segment(
                [pos2(x, cy - 3.5), pos2(x, cy + 3.5)],
                Stroke::new(1.5, onc.glyph.gamma_multiply(t)),
            );
        }
        if t < 0.99 {
            let x = rect.right() - pad - d * 0.5 - 0.5;
            painter.circle_stroke(
                pos2(x, cy),
                2.75,
                Stroke::new(1.25, c.cs.neutral.text_secondary.gamma_multiply(1.0 - t)),
            );
        }
    }

    paint_knob(painter, c, knob_rect, knob_r, lerp_color(knob_rest(c), onc.knob, t));
    if c.ctrl.switch_cue == SwitchCue::KnobCheck && t > 0.01 {
        paint_icon_centered(
            painter,
            knob_rect.center(),
            phosphor::CHECK,
            10.5,
            el.icon_style,
            onc.fill.gamma_multiply(t),
        );
    }

    if c.shows_focus(ui, &resp) {
        el.focus_ring.paint(ui.painter(), rect, radius, c.cs);
    }
    changed
}

// ---------------------------------------------------------------------------
// 6. Checkbox & radio (deferred-commit choices)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    Unchecked,
    Checked,
    Indeterminate,
}

const MARK: f32 = 16.0;
const MARK_GAP: f32 = 8.0;
const CHOICE_ROW_H: f32 = 26.0;

/// Shared layout for a 16pt mark followed by an optional label.
fn choice_row(ui: &mut Ui, c: &Ctl, id: Id, label: &str) -> (Rect, Response) {
    let label_w = if label.is_empty() {
        0.0
    } else {
        MARK_GAP + measure(ui, label, LABEL_SIZE, LABEL_LH, Weight::Regular, false)
    };
    let sense = if c.disabled { Sense::hover() } else { Sense::click() };
    let (rect, _) =
        ui.allocate_exact_size(vec2((MARK + label_w).ceil(), CHOICE_ROW_H), Sense::hover());
    let resp = ui.interact(rect, id, sense);
    if !c.disabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if !label.is_empty() {
        let col = if c.disabled { c.cs.neutral.text_muted } else { c.cs.neutral.text_primary };
        line(
            ui,
            label,
            LABEL_SIZE,
            LABEL_LH,
            Weight::Regular,
            col,
            rect.left() + MARK + MARK_GAP,
            rect.center().y,
            480.0,
            false,
            HAlign::Left,
        );
    }
    (rect, resp)
}

fn mark_rect(row: Rect) -> Rect {
    Rect::from_min_size(pos2(row.left(), (row.center().y - MARK * 0.5).round()), vec2(MARK, MARK))
}

/// Empty box / ring for an unchecked checkbox or radio.
fn unchecked_chrome(c: &Ctl, hover_t: f32) -> PlateChrome {
    let neu = c.cs.neutral;
    if c.disabled {
        return PlateChrome { fill: neu.fill, stroke: Stroke::new(1.0, neu.border_subtle) };
    }
    PlateChrome {
        fill: if hover_t > 0.001 {
            neu.fill.gamma_multiply(hover_t)
        } else {
            Color32::TRANSPARENT
        },
        stroke: Stroke::new(1.0, lerp_color(neu.border, neu.border_strong, hover_t)),
    }
}

/// Editor-matched checkbox animation timings & geometry (from
/// `workspace::tab::markdown_editor::widget::block::container::task_item`).
const CB_POP_SECS: f32 = 0.22;
const CB_FILL_SECS: f32 = 0.14;
const CB_CHECK_DELAY_SECS: f32 = 0.04;
const CB_GHOST_ALPHA: f32 = 0.35;
const CB_PRESS_SCALE: f32 = 0.9;
const CB_CHECK: [(f32, f32); 3] = [(0.27, 0.525), (0.44, 0.69), (0.74, 0.325)];
const CB_DASH: [(f32, f32); 2] = [(0.28, 0.50), (0.72, 0.50)];

#[derive(Clone, Copy, Debug)]
struct CheckboxAnim {
    last_state: CheckState,
    last_mark: CheckState,
    toggled_at: Option<f64>,
}

struct CheckboxLook {
    scale: f32,
    fill: f32,
    draw: f32,
    check_scale: f32,
}

impl CheckboxLook {
    fn at(checked: bool, secs: Option<f32>) -> Self {
        let s = secs.unwrap_or(f32::INFINITY);
        let ramp = |from: f32, len: f32| ((s - from) / len).clamp(0.0, 1.0);
        if checked {
            // Pressed size, pop past full, settle
            let pop = ramp(0.0, CB_POP_SECS);
            let scale = if pop < 0.55 {
                lerp(CB_PRESS_SCALE..=1.1, cubic_out(pop / 0.55))
            } else {
                lerp(1.1..=1.0, cubic_out((pop - 0.55) / 0.45))
            };
            Self {
                scale,
                fill: cubic_out(ramp(0.0, CB_FILL_SECS)),
                draw: cubic_out(ramp(CB_CHECK_DELAY_SECS, CB_FILL_SECS)),
                check_scale: lerp(
                    0.5..=1.0,
                    back_out(ramp(CB_CHECK_DELAY_SECS, CB_POP_SECS - CB_CHECK_DELAY_SECS)),
                ),
            }
        } else {
            // Mark leaves with the collapsing fill
            Self {
                scale: 1.0,
                fill: 1.0 - cubic_in(ramp(0.0, CB_FILL_SECS)),
                draw: 1.0,
                check_scale: 1.0,
            }
        }
    }
}

fn partial_polyline(points: &[Pos2], draw: f32) -> Vec<Pos2> {
    let total: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    if total <= 0.0 {
        return points.to_vec();
    }
    let mut left = total * draw.clamp(0.0, 1.0);
    let mut out = vec![points[0]];
    for w in points.windows(2) {
        let len = w[0].distance(w[1]);
        if left >= len {
            out.push(w[1]);
            left -= len;
        } else {
            out.push(w[0] + (w[1] - w[0]) * (left / len));
            break;
        }
    }
    out
}

fn paint_checkbox_mark(
    painter: &Painter, box_rect: Rect, unit_pts: &[(f32, f32)], draw: f32, scale: f32,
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
    painter.add(Shape::line(
        partial_polyline(&points, draw),
        Stroke::new(box_rect.width() / 8.0, color),
    ));
}

/// Labeled checkbox matching the markdown editor's task checkbox (press shrink,
/// overshoot pop, centered fill bloom, delayed progressive check draw, and
/// faint ghost check on hover), extended with an indeterminate state. Returns
/// `true` when clicked.
pub fn checkbox(ui: &mut Ui, c: &Ctl, id: Id, state: CheckState, label: &str) -> bool {
    let el = c.el();
    let (row, resp) = choice_row(ui, c, id, label);
    let rect = mark_rect(row);
    let radius = match c.ctrl.value_shape {
        ValueShape::Round => 4.0,
        ValueShape::Cornered => (el.corner.control_radius(MARK) * 0.7).clamp(1.5, 5.0),
    };
    let hovered = !c.disabled && resp.hovered();
    let pressed = !c.disabled && resp.is_pointer_button_down_on();
    let is_on = state != CheckState::Unchecked;
    let instant = el.motion_attack == MotionAttack::Instant;
    let now = ui.ctx().input(|i| i.time);

    let anim_id = id.with("cb_anim");
    let mut anim = ui.ctx().data(|d| {
        d.get_temp::<CheckboxAnim>(anim_id)
            .unwrap_or(CheckboxAnim { last_state: state, last_mark: state, toggled_at: None })
    });
    if state != anim.last_state {
        anim.toggled_at = if instant { None } else { Some(now) };
        if is_on {
            anim.last_mark = state;
        }
        anim.last_state = state;
    }
    ui.ctx().data_mut(|d| d.insert_temp(anim_id, anim));

    let secs = if instant {
        None
    } else {
        anim.toggled_at.map(|at| (now - at).max(0.0) as f32)
    };
    if secs.is_some_and(|s| s < CB_POP_SECS) {
        ui.ctx().request_repaint();
    }

    let look = CheckboxLook::at(is_on, secs);
    let scale = if pressed { look.scale.min(CB_PRESS_SCALE) } else { look.scale };
    let box_rect = Rect::from_center_size(rect.center(), rect.size() * scale);
    let box_rect = if scale == 1.0 {
        box_rect.round_to_pixels(ui.ctx().pixels_per_point())
    } else {
        box_rect
    };

    let v = value_chrome(c, if hovered { 1.0 } else { 0.0 }, 0.0);
    let painter = ui.painter();

    if look.fill < 1.0 {
        let outline = if c.disabled {
            c.cs.neutral.border_subtle
        } else if hovered {
            v.indicator
        } else {
            c.cs.neutral.border_strong
        };
        painter.rect_stroke(box_rect, radius, Stroke::new(1.0, outline), StrokeKind::Inside);
    }
    if look.fill > 0.0 {
        let fill_rect = Rect::from_center_size(box_rect.center(), box_rect.size() * look.fill);
        let fill_r = radius * look.fill;
        painter.rect_filled(fill_rect, fill_r, v.fill);
        if v.stroke != Stroke::NONE {
            painter.rect_stroke(fill_rect, fill_r, v.stroke, StrokeKind::Inside);
        }
        let mark_pts: &[(f32, f32)] = if anim.last_mark == CheckState::Indeterminate {
            &CB_DASH
        } else {
            &CB_CHECK
        };
        paint_checkbox_mark(
            painter,
            box_rect,
            mark_pts,
            look.draw,
            look.check_scale,
            v.glyph.gamma_multiply(look.fill),
        );
    }
    if hovered && !is_on {
        let ghost = v.indicator.gamma_multiply(CB_GHOST_ALPHA * (1.0 - look.fill));
        paint_checkbox_mark(painter, box_rect, &CB_CHECK, 1.0, 1.0, ghost);
    }

    if c.shows_focus(ui, &resp) {
        el.focus_ring.paint(ui.painter(), rect, radius, c.cs);
    }
    !c.disabled && resp.clicked()
}

/// Labeled radio button. Returns `true` when clicked while unselected.
pub fn radio(ui: &mut Ui, c: &Ctl, id: Id, selected: bool, label: &str) -> bool {
    let el = c.el();
    let (row, resp) = choice_row(ui, c, id, label);
    let rect = mark_rect(row);
    let radius = MARK * 0.5;
    let hp = step_hover_press(
        ui.ctx(),
        id,
        el,
        rect,
        radius,
        !c.disabled && resp.hovered(),
        !c.disabled && resp.is_pointer_button_down_on(),
        ui.ctx().input(|i| i.time),
    );
    let t = step_scalar(ui, id.with("radio_t"), if selected { 1.0 } else { 0.0 }, travel_secs(el));
    let painter = ui.painter();
    if t < 0.99 {
        unchecked_chrome(c, hp.hover_t).paint(painter, hp.paint_rect, hp.paint_radius);
    }
    if t > 0.01 {
        let v = value_chrome(c, hp.hover_t, hp.press_t);
        PlateChrome {
            fill: v.fill.gamma_multiply(t),
            stroke: Stroke::new(v.stroke.width, v.stroke.color.gamma_multiply(t)),
        }
        .paint(painter, hp.paint_rect, hp.paint_radius);
        painter.circle_filled(hp.paint_rect.center(), 3.0 * t, v.knob);
    }
    if c.shows_focus(ui, &resp) {
        el.focus_ring.paint(ui.painter(), rect, radius, c.cs);
    }
    !c.disabled && resp.clicked() && !selected
}

// ---------------------------------------------------------------------------
// 7. Segmented control (2–4 mutually exclusive inline options)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Seg<'a> {
    pub icon: Option<&'static str>,
    pub label: &'a str,
}

/// Text-only segmented control. Returns `true` on selection change.
pub fn segmented(ui: &mut Ui, c: &Ctl, id: Id, labels: &[&str], selected: &mut usize) -> bool {
    let items: Vec<Seg> = labels
        .iter()
        .map(|l| Seg { icon: None, label: l })
        .collect();
    segmented_with(ui, c, id, &items, selected)
}

/// Segmented control whose segments may carry an icon, a label, or both.
pub fn segmented_with(ui: &mut Ui, c: &Ctl, id: Id, items: &[Seg], selected: &mut usize) -> bool {
    if items.is_empty() {
        return false;
    }
    *selected = (*selected).min(items.len() - 1);
    let el = c.el();
    let cs = c.cs;
    let neu = cs.neutral;
    let style = c.ctrl.segmented;
    let size = ButtonSize::Compact;
    let h = size.height();
    let pad = if style == SegmentedStyle::Underline { 0.0 } else { 2.0 };

    let seg_w = items
        .iter()
        .map(|it| {
            let icon_w = if it.icon.is_some() { size.icon_size() } else { 0.0 };
            let label_w = if it.label.is_empty() {
                0.0
            } else {
                measure(ui, it.label, size.font_size(), size.line_height(), Weight::Strong, false)
            };
            let gap = if it.icon.is_some() && !it.label.is_empty() { size.icon_gap() } else { 0.0 };
            (icon_w + gap + label_w + 20.0).max(if it.label.is_empty() { 32.0 } else { 48.0 })
        })
        .fold(0.0_f32, f32::max)
        .ceil();
    let total_w = seg_w * items.len() as f32 + pad * 2.0;
    let (track, _) = ui.allocate_exact_size(vec2(total_w, h), Sense::hover());
    let track_r = el.corner.control_radius(h);
    let inner_r = (track_r - pad).max(2.0);
    let inner_h = h - pad * 2.0;
    let cell = |idx: usize| {
        Rect::from_min_size(
            pos2(track.left() + pad + idx as f32 * seg_w, track.top() + pad),
            vec2(seg_w, inner_h),
        )
    };

    let plate = plate_chrome(c);
    match style {
        SegmentedStyle::RaisedThumb | SegmentedStyle::SelectionFill => {
            plate.paint(ui.painter(), track, track_r);
        }
        SegmentedStyle::Underline => {
            ui.painter().hline(
                track.left()..=track.right(),
                track.bottom() - 0.5,
                Stroke::new(1.0, neu.border_subtle),
            );
        }
    }

    let slide = step_scalar(ui, id.with("seg_slide"), *selected as f32, travel_secs(el));
    let thumb = Rect::from_min_size(
        pos2(track.left() + pad + slide * seg_w, track.top() + pad),
        vec2(seg_w, inner_h),
    );
    let sel = SelectionChrome::resolve_static(cs, el, c.ground, cs.accent());
    let active_ink = match style {
        SegmentedStyle::RaisedThumb => {
            let (fill, stroke) = if plate.fill == Color32::TRANSPARENT {
                (neu.fill_hover, Stroke::new(1.0, neu.border))
            } else {
                let fill = match cs.mode {
                    Mode::Light => neu.canvas,
                    Mode::Dark => neu.fill_active,
                };
                let stroke =
                    if lifts(c) { Stroke::NONE } else { Stroke::new(1.0, neu.border_subtle) };
                (fill, stroke)
            };
            paint_knob(ui.painter(), c, thumb, inner_r, fill);
            if stroke != Stroke::NONE {
                ui.painter()
                    .rect_stroke(thumb, inner_r, stroke, StrokeKind::Inside);
            }
            neu.text_primary
        }
        SegmentedStyle::SelectionFill => {
            sel.paint(ui.painter(), thumb, inner_r);
            sel.text
        }
        SegmentedStyle::Underline => {
            let ink = value_chrome(c, 0.0, 0.0).indicator;
            ui.painter().hline(
                (thumb.left() + 8.0)..=(thumb.right() - 8.0),
                track.bottom() - 1.0,
                Stroke::new(2.0, ink),
            );
            neu.text_primary
        }
    };

    let mut changed = false;
    for (idx, it) in items.iter().enumerate() {
        let r = cell(idx);
        let sense = if c.disabled { Sense::hover() } else { Sense::click() };
        let resp = ui.interact(r, id.with(("seg", idx)), sense);
        if !c.disabled && resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if !c.disabled && resp.clicked() && *selected != idx {
            *selected = idx;
            changed = true;
        }
        let active = *selected == idx;
        let ink = if c.disabled {
            neu.text_muted
        } else if active {
            active_ink
        } else if resp.hovered() {
            neu.text_primary
        } else {
            neu.text_secondary
        };
        let label_w = if it.label.is_empty() {
            0.0
        } else {
            let weight = if active { Weight::Strong } else { Weight::Regular };
            measure(ui, it.label, size.font_size(), size.line_height(), weight, false)
        };
        let icon_w = if it.icon.is_some() { size.icon_size() } else { 0.0 };
        let gap = if it.icon.is_some() && !it.label.is_empty() { size.icon_gap() } else { 0.0 };
        let mut x = r.center().x - (icon_w + gap + label_w) * 0.5;
        if let Some(glyph) = it.icon {
            paint_icon_centered(
                ui.painter(),
                pos2(x + icon_w * 0.5, r.center().y),
                glyph,
                size.icon_size(),
                el.icon_active.resolve(el.icon_style, active),
                ink,
            );
            x += icon_w + gap;
        }
        if !it.label.is_empty() {
            line(
                ui,
                it.label,
                size.font_size(),
                size.line_height(),
                if active { Weight::Strong } else { Weight::Regular },
                ink,
                x,
                r.center().y,
                seg_w,
                false,
                HAlign::Left,
            );
        }
        if c.shows_focus(ui, &resp) && (resp.has_focus() || (c.force_focus && active)) {
            el.focus_ring.paint(ui.painter(), r, inner_r, cs);
        }
    }
    changed
}

// ---------------------------------------------------------------------------
// 8. Stepper & discrete slider (exact, repeatable numbers)
// ---------------------------------------------------------------------------

/// Joined `− | value | +` stepper on the 28pt control ladder.
#[allow(clippy::too_many_arguments)]
pub fn stepper(
    ui: &mut Ui, c: &Ctl, id: Id, value: &mut i32, min: i32, max: i32, step: i32, suffix: &str,
) -> bool {
    let el = c.el();
    let cs = c.cs;
    let h = ButtonSize::Compact.height();
    let btn_w = h;
    let val_w = 52.0;
    let (rect, _) = ui.allocate_exact_size(vec2(btn_w * 2.0 + val_w, h), Sense::hover());
    let r = el.corner.control_radius(h);

    let plate = plate_chrome(c);
    if lifts(c) && plate.fill.a() == 255 {
        ui.painter().add(
            tactile_shadow(cs.mode, 0.0)
                .as_shape(rect, CornerRadius::same(r.round().clamp(0.0, 255.0) as u8)),
        );
    }
    plate.paint(ui.painter(), rect, r);

    let dec = Rect::from_min_size(rect.min, vec2(btn_w, h));
    let val = Rect::from_min_size(pos2(dec.right(), rect.top()), vec2(val_w, h));
    let inc = Rect::from_min_size(pos2(val.right(), rect.top()), vec2(btn_w, h));
    let now = ui.ctx().input(|i| i.time);

    let mut changed = false;
    for (cell, delta, glyph, in_range, tag) in
        [(dec, -step, phosphor::MINUS, *value > min, "dec"), (inc, step, PLUS, *value < max, "inc")]
    {
        let enabled = in_range && !c.disabled;
        let cell_id = id.with(tag);
        let resp =
            ui.interact(cell, cell_id, if enabled { Sense::click() } else { Sense::hover() });
        if enabled && resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if enabled && resp.clicked() {
            *value = (*value + delta).clamp(min, max);
            changed = true;
        }
        let inner = cell.shrink(2.0);
        let hp = step_hover_press(
            ui.ctx(),
            cell_id,
            el,
            inner,
            (r - 2.0).max(2.0),
            enabled && resp.hovered(),
            enabled && resp.is_pointer_button_down_on(),
            now,
        );
        // A quiet button sitting on the plate: Ghost chrome on a chrome ground.
        let ghost = button_chrome(
            cs,
            c.btn,
            Emphasis::Ghost,
            Tone::Neutral,
            SurfaceGround::Chrome,
            false,
            !enabled,
            hp.hover_t,
            hp.press_t,
        );
        if ghost.fill != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(hp.paint_rect, hp.paint_radius, ghost.fill);
        }
        paint_icon_centered(
            ui.painter(),
            pos2(cell.center().x, cell.center().y + hp.press_dy),
            glyph,
            14.0,
            el.icon_style,
            ghost.icon,
        );
        if c.shows_focus(ui, &resp) && resp.has_focus() {
            el.focus_ring
                .paint(ui.painter(), inner, (r - 2.0).max(2.0), cs);
        }
    }

    for x in [dec.right(), val.right()] {
        ui.painter().vline(
            x,
            (rect.top() + 6.0)..=(rect.bottom() - 6.0),
            Stroke::new(1.0, cs.neutral.border_subtle),
        );
    }
    let txt = format!("{}{}", *value, suffix);
    line(
        ui,
        &txt,
        13.0,
        18.0,
        Weight::Strong,
        if c.disabled { cs.neutral.text_muted } else { cs.neutral.text_primary },
        val.center().x,
        val.center().y,
        val_w,
        true,
        HAlign::Center,
    );
    changed
}

/// Snapped-stop slider with a tabular value readout.
#[allow(clippy::too_many_arguments)]
pub fn slider(
    ui: &mut Ui, c: &Ctl, id: Id, track_w: f32, value: &mut i32, stops: &[i32], suffix: &str,
) -> bool {
    if stops.len() < 2 {
        return false;
    }
    let el = c.el();
    let cs = c.cs;
    let val_w = 44.0;
    let h = ButtonSize::Compact.height();
    let (rect, _) = ui.allocate_exact_size(vec2(track_w + 10.0 + val_w, h), Sense::hover());
    let hit = Rect::from_min_size(rect.min, vec2(track_w, h));
    let sense = if c.disabled { Sense::hover() } else { Sense::click_and_drag() };
    let resp = ui.interact(hit, id, sense);
    let engaged = !c.disabled && (resp.hovered() || resp.dragged());
    if engaged {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let pad_x = 8.0;
    let x0 = hit.left() + pad_x;
    let x1 = hit.right() - pad_x;
    let span = (x1 - x0).max(1.0);
    let n = stops.len() - 1;
    let idx_of = |v: i32| stops.iter().position(|&s| s == v).unwrap_or(0);

    let mut changed = false;
    if !c.disabled {
        let mut next = None;
        if resp.clicked() || resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let frac = ((p.x - x0) / span).clamp(0.0, 1.0);
                next = Some(stops[((frac * n as f32).round() as usize).min(n)]);
            }
        }
        if resp.has_focus() {
            let cur = idx_of(*value);
            let (left, right) = ui.ctx().input(|i| {
                (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight))
            });
            if left && cur > 0 {
                next = Some(stops[cur - 1]);
            } else if right && cur < n {
                next = Some(stops[cur + 1]);
            }
        }
        if let Some(v) = next {
            if v != *value {
                *value = v;
                changed = true;
            }
        }
    }

    let hp = step_hover_press(
        ui.ctx(),
        id,
        el,
        hit,
        4.0,
        engaged,
        !c.disabled && resp.is_pointer_button_down_on(),
        ui.ctx().input(|i| i.time),
    );
    let active = idx_of(*value);
    let thumb_x = x0 + span * (active as f32 / n as f32);
    let cy = hit.center().y;
    let rail = Rect::from_min_max(pos2(x0 - 2.0, cy - 2.0), pos2(x1 + 2.0, cy + 2.0));
    let rail_r = match c.ctrl.value_shape {
        ValueShape::Round => 2.0,
        ValueShape::Cornered => el.corner.control_radius(8.0).min(2.0),
    };
    let v = value_chrome(c, hp.hover_t, hp.press_t);
    channel_chrome(c, 0.0).paint(ui.painter(), rail, rail_r);
    ui.painter().rect_filled(
        Rect::from_min_max(rail.min, pos2(thumb_x, rail.max.y)),
        rail_r,
        v.indicator,
    );
    for i in (active + 1)..=n {
        let tx = x0 + span * (i as f32 / n as f32);
        ui.painter()
            .circle_filled(pos2(tx, cy), 1.5, cs.neutral.border_strong);
    }

    let grow = hp.hover_t.max(hp.press_t);
    let (thumb, thumb_r) = match c.ctrl.value_shape {
        ValueShape::Round => {
            let d = 14.0 + 2.0 * grow;
            (Rect::from_center_size(pos2(thumb_x, cy), vec2(d, d)), d * 0.5)
        }
        ValueShape::Cornered => {
            let size = vec2(10.0, 18.0 + 2.0 * grow);
            (
                Rect::from_center_size(pos2(thumb_x, cy), size),
                el.corner.control_radius(size.y).min(size.x * 0.5),
            )
        }
    };
    let knob = match cs.mode {
        Mode::Light => cs.neutral.canvas,
        Mode::Dark => cs.neutral.text_primary,
    };
    paint_knob(ui.painter(), c, thumb, thumb_r, if c.disabled { knob_rest(c) } else { knob });
    ui.painter().rect_stroke(
        thumb,
        thumb_r,
        Stroke::new(1.0, lerp_color(cs.neutral.border, cs.neutral.border_strong, grow)),
        StrokeKind::Inside,
    );
    if c.shows_focus(ui, &resp) {
        el.focus_ring.paint(ui.painter(), thumb, thumb_r, cs);
    }

    let txt = format!("{}{}", *value, suffix);
    line(
        ui,
        &txt,
        12.0,
        16.0,
        Weight::Strong,
        if c.disabled { cs.neutral.text_muted } else { cs.neutral.text_primary },
        rect.right(),
        cy,
        val_w,
        true,
        HAlign::Right,
    );
    changed
}

// ---------------------------------------------------------------------------
// 9. Swatch group (pick one color)
// ---------------------------------------------------------------------------

/// One option of a [`swatch_group`].
#[derive(Clone, Copy, Debug)]
pub struct Swatch {
    /// The color itself.
    pub solid: Color32,
    /// Ink that reads on `solid`.
    pub on_solid: Color32,
    /// The color as a background wash.
    pub tint: Color32,
    /// The color as text on `tint`.
    pub ink: Color32,
}

/// Hit cell of one swatch; the swatch itself is drawn smaller inside it.
const SWATCH_CELL: f32 = 24.0;
const SWATCH_SAMPLE_W: f32 = 32.0;

/// A row of color swatches, exactly one chosen. Shape and selected cue follow
/// [`ControlStyle`]. Lays out along the parent's main direction in reading
/// order. Returns `true` when the choice changes.
pub fn swatch_group(
    ui: &mut Ui, c: &Ctl, id: Id, swatches: &[Swatch], selected: &mut usize,
) -> bool {
    let el = c.el();
    let cs = c.cs;
    let shape = c.ctrl.swatch_shape;
    let cue = c.ctrl.swatch_cue;
    let cell_w = if shape == SwatchShape::Sample { SWATCH_SAMPLE_W } else { SWATCH_CELL };
    let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
    let mut changed = false;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
        for n in 0..swatches.len() {
            // Keep reading order under right-to-left parents.
            let idx = if rtl { swatches.len() - 1 - n } else { n };
            let sw = swatches[idx];
            let (cell, _) = ui.allocate_exact_size(vec2(cell_w, SWATCH_CELL), Sense::hover());
            let sense = if c.disabled { Sense::hover() } else { Sense::click() };
            let resp = ui.interact(cell, id.with(idx), sense);
            let hovered = !c.disabled && resp.hovered();
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if !c.disabled && resp.clicked() && *selected != idx {
                *selected = idx;
                changed = true;
            }
            let active = *selected == idx;
            let hover_t = step_scalar(
                ui,
                id.with(("swatch_hover", idx)),
                if hovered { 1.0 } else { 0.0 },
                if hovered {
                    el.motion_attack.duration_secs()
                } else {
                    el.motion_settle.duration_secs()
                },
            );
            let fade = |color: Color32| if c.disabled { color.gamma_multiply(0.4) } else { color };
            let center = cell.center();
            let cell_r = el.corner.control_radius(SWATCH_CELL);

            if active && cue == SwatchCue::Plate {
                SelectionChrome::resolve_static(cs, el, c.ground, cs.accent()).paint(
                    ui.painter(),
                    cell,
                    cell_r,
                );
            } else if hover_t > 0.01 && cue == SwatchCue::Plate {
                ui.painter().rect_filled(
                    cell,
                    cell_r,
                    cs.neutral.fill_hover.gamma_multiply(hover_t),
                );
            }

            // The swatch body, and the rect a ring would hug.
            let body = match shape {
                SwatchShape::Dot => {
                    let r = 6.5 + hover_t;
                    ui.painter().circle_filled(center, r, fade(sw.solid));
                    Rect::from_center_size(center, vec2(13.0, 13.0))
                }
                SwatchShape::Chip => {
                    let side = 14.0 + hover_t * 2.0;
                    let rect = Rect::from_center_size(center, vec2(side, side));
                    let r = el.corner.control_radius(side).min(side * 0.5);
                    ui.painter().rect_filled(rect, r, fade(sw.solid));
                    Rect::from_center_size(center, vec2(14.0, 14.0))
                }
                SwatchShape::Sample => {
                    let rect = Rect::from_center_size(center, vec2(cell_w - 4.0, 18.0));
                    let r = el.corner.control_radius(18.0);
                    ui.painter().rect_filled(rect, r, fade(sw.tint));
                    if !(active && cue == SwatchCue::Check) {
                        line(
                            ui,
                            "Aa",
                            11.0,
                            14.0,
                            Weight::Strong,
                            fade(sw.ink),
                            center.x,
                            center.y,
                            cell_w,
                            false,
                            HAlign::Center,
                        );
                    }
                    rect
                }
            };

            if active {
                match cue {
                    SwatchCue::Ring => {
                        let (ring, r) = match shape {
                            SwatchShape::Dot => (body.expand(2.5), body.width() * 0.5 + 2.5),
                            SwatchShape::Chip => {
                                (body.expand(2.5), el.corner.control_radius(14.0).min(7.0) + 2.5)
                            }
                            SwatchShape::Sample => {
                                (body.expand(2.0), el.corner.control_radius(18.0) + 2.0)
                            }
                        };
                        ui.painter().rect_stroke(
                            ring,
                            r,
                            Stroke::new(1.5, fade(sw.solid)),
                            StrokeKind::Inside,
                        );
                    }
                    SwatchCue::Check => {
                        let ink = if shape == SwatchShape::Sample { sw.ink } else { sw.on_solid };
                        paint_icon_centered(
                            ui.painter(),
                            center,
                            phosphor::CHECK,
                            if shape == SwatchShape::Sample { 12.0 } else { 9.5 },
                            IconStyle::Bold,
                            fade(ink),
                        );
                    }
                    SwatchCue::Plate => {}
                }
            }
            if c.shows_focus(ui, &resp) {
                el.focus_ring.paint(ui.painter(), cell, cell_r, cs);
            }
        }
    });
    changed
}

// ---------------------------------------------------------------------------
// 9b. Select trigger
// ---------------------------------------------------------------------------

fn paint_swatch(painter: &Painter, cs: &ColorSystem, center: Pos2, pair: (Color32, Color32)) {
    let sr = Rect::from_center_size(center, vec2(12.0, 12.0));
    let mid = sr.center().x;
    painter.rect_filled(
        Rect::from_min_max(sr.min, pos2(mid, sr.max.y)),
        CornerRadius { nw: 3, sw: 3, ne: 0, se: 0 },
        pair.0,
    );
    painter.rect_filled(
        Rect::from_min_max(pos2(mid, sr.min.y), sr.max),
        CornerRadius { nw: 0, sw: 0, ne: 3, se: 3 },
        pair.1,
    );
    painter.rect_stroke(sr, 3.0, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
}

/// `(leading pad, caret column, minimum width)` per trigger kind.
fn picker_metrics(kind: PickerTrigger) -> (f32, f32, f32) {
    let size = ButtonSize::Compact;
    match kind {
        PickerTrigger::Button => (size.text_pad_x(), 24.0, 128.0),
        PickerTrigger::Field => (InputSize::Compact.pad_x() + 2.0, 24.0, 128.0),
        PickerTrigger::Inline => (size.icon_pad_x(), 20.0, 0.0),
    }
}

fn picker_font(kind: PickerTrigger) -> (f32, f32) {
    match kind {
        PickerTrigger::Field => (InputSize::Compact.font_size(), InputSize::Compact.line_height()),
        PickerTrigger::Button | PickerTrigger::Inline => {
            (ButtonSize::Compact.font_size(), ButtonSize::Compact.line_height())
        }
    }
}

/// Width [`picker_trigger`] will allocate for `label`.
pub fn picker_trigger_width(ui: &Ui, c: &Ctl, label: &str, swatch: bool) -> f32 {
    let (font, lh) = picker_font(c.ctrl.picker);
    let (pad_l, caret_w, min_w) = picker_metrics(c.ctrl.picker);
    let label_w = measure(ui, label, font, lh, Weight::Regular, false);
    (pad_l + if swatch { 18.0 } else { 0.0 } + label_w + caret_w)
        .max(min_w)
        .ceil()
}

/// The closed face of a select / combobox. Returns its rect (the popover
/// anchor) and whether it was clicked.
pub fn picker_trigger(
    ui: &mut Ui, c: &Ctl, id: Id, label: &str, swatch: Option<(Color32, Color32)>, is_open: bool,
) -> (Rect, bool) {
    let el = c.el();
    let cs = c.cs;
    let kind = c.ctrl.picker;
    let size = ButtonSize::Compact;
    let h = size.height();
    let (font, lh) = picker_font(kind);
    let sw_w = if swatch.is_some() { 18.0 } else { 0.0 };
    let (pad_l, caret_w, _) = picker_metrics(kind);
    let w = picker_trigger_width(ui, c, label, swatch.is_some());
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let sense = if c.disabled { Sense::hover() } else { Sense::click() };
    let resp = ui.interact(rect, id, sense);
    if !c.disabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let r = el.corner.control_radius(h);
    let hp = step_hover_press(
        ui.ctx(),
        id,
        el,
        rect,
        r,
        !c.disabled && resp.hovered(),
        !c.disabled && resp.is_pointer_button_down_on(),
        ui.ctx().input(|i| i.time),
    );

    let (label_ink, caret_ink) = match kind {
        PickerTrigger::Button | PickerTrigger::Inline => {
            let emphasis =
                if kind == PickerTrigger::Button { Emphasis::Secondary } else { Emphasis::Ghost };
            let b = button_chrome(
                cs,
                c.btn,
                emphasis,
                Tone::Neutral,
                c.ground,
                is_open,
                c.disabled,
                hp.hover_t,
                hp.press_t,
            );
            if kind == PickerTrigger::Button
                && lifts(c)
                && b.fill.a() == 255
                && c.btn.secondary != SecondaryStyle::Outline
            {
                ui.painter()
                    .add(tactile_shadow(cs.mode, hp.press_t).as_shape(
                        hp.paint_rect,
                        CornerRadius::same(hp.paint_radius.round().clamp(0.0, 255.0) as u8),
                    ));
            }
            PlateChrome {
                fill: b.fill,
                stroke: b.border.map_or(Stroke::NONE, |col| Stroke::new(1.0, col)),
            }
            .paint(ui.painter(), hp.paint_rect, hp.paint_radius);
            // Inline values read as content, so they keep full ink at rest.
            let label_ink = if kind == PickerTrigger::Inline && !c.disabled && !is_open {
                cs.neutral.text_primary
            } else {
                b.label
            };
            (label_ink, b.icon)
        }
        PickerTrigger::Field => {
            let focus_t = step_scalar(
                ui,
                id.with("picker_open"),
                if is_open { 1.0 } else { 0.0 },
                if is_open {
                    el.motion_attack.duration_secs()
                } else {
                    el.motion_settle.duration_secs()
                },
            );
            paint_input_frame(
                ui.painter(),
                cs,
                el,
                c.input,
                c.ground,
                rect,
                r,
                InputFrameState {
                    hover_t: hp.hover_t,
                    focus_t,
                    disabled: c.disabled,
                    ..Default::default()
                },
            );
            (
                if c.disabled { cs.neutral.text_muted } else { cs.neutral.text_primary },
                cs.neutral.text_muted,
            )
        }
    };

    let cy = hp.paint_rect.center().y + hp.press_dy;
    let mut x = hp.paint_rect.left() + pad_l;
    if let Some(pair) = swatch {
        paint_swatch(ui.painter(), cs, pos2(x + 6.0, cy), pair);
        x += sw_w;
    }
    line(ui, label, font, lh, Weight::Regular, label_ink, x, cy, 240.0, false, HAlign::Left);
    let (glyph, glyph_size) = match kind {
        PickerTrigger::Inline => (CARET_UP_DOWN, 13.0),
        PickerTrigger::Button | PickerTrigger::Field => (phosphor::CARET_DOWN, 12.5),
    };
    paint_icon_centered(
        ui.painter(),
        pos2(hp.paint_rect.right() - caret_w * 0.5 - 1.0, cy),
        glyph,
        glyph_size,
        el.icon_style,
        caret_ink,
    );
    if c.shows_focus(ui, &resp) {
        el.focus_ring.paint(ui.painter(), rect, r, cs);
    }
    (rect, !c.disabled && resp.clicked())
}

// ---------------------------------------------------------------------------
// 10. Floating overlays & menu rows
// ---------------------------------------------------------------------------

/// Inner padding between an overlay's edge and its rows.
pub const OVERLAY_PAD: f32 = 4.0;

pub fn overlay_radius(el: DesignElements) -> f32 {
    el.corner.surface_radius()
}

/// Row radius concentric with the overlay corner.
pub fn overlay_row_radius(el: DesignElements) -> f32 {
    (overlay_radius(el) - OVERLAY_PAD).max(3.0)
}

/// Show a floating popover at `pos` using the shared overlay surface recipe.
/// Returns the closure result and the popover's response (for click-away).
#[derive(Clone, Copy, Debug, Default)]
struct OverlayOpenAnim {
    last_pass: u64,
    anim: AnimChannel,
}

fn step_overlay_open(ctx: &egui::Context, id: Id, dur: f32) -> f32 {
    if dur <= 0.001 {
        return 1.0;
    }
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let key = id.with("ov_open_anim");
    let mut st = ctx.data(|d| d.get_temp::<OverlayOpenAnim>(key)).unwrap_or_default();
    if st.last_pass == 0 || pass.saturating_sub(st.last_pass) > 2 {
        st.anim.snap(0.0, now);
    }
    st.last_pass = pass;
    let (t, moving) = st.anim.step(1.0, now, dur);
    ctx.data_mut(|d| d.insert_temp(key, st));
    if moving {
        ctx.request_repaint();
    }
    t
}

pub fn overlay_area<R>(
    ctx: &egui::Context, c: &Ctl, id: Id, pos: Pos2, width: f32,
    add: impl FnOnce(&mut Ui, f32) -> R,
) -> (R, Response) {
    let el = c.el();
    let radius = overlay_radius(el);
    let motion = c.ctrl.menu_motion;
    let open_t = step_overlay_open(ctx, id, motion.duration_secs(el));
    let dy = match motion {
        MenuMotion::Paper => -(1.0 - open_t) * motion.offset_pts(),
        MenuMotion::Lift => (1.0 - open_t) * motion.offset_pts(),
        MenuMotion::Instant | MenuMotion::Fade => 0.0,
    };
    let out = Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(pos2(pos.x, pos.y + dy))
        .fade_in(false)
        .show(ctx, |ui| {
            if open_t < 0.999 {
                ui.multiply_opacity(open_t);
            }
            let bg = ui.painter().add(egui::Shape::Noop);
            let inner = Frame::new()
                .fill(el.surface.card_fill(c.cs))
                .stroke(el.overlay_stroke(c.cs))
                .corner_radius(CornerRadius::same(radius.round() as u8))
                .inner_margin(OVERLAY_PAD)
                .show(ui, |ui| {
                    let w_in = width - OVERLAY_PAD * 2.0;
                    ui.set_width(w_in);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    add(ui, w_in)
                });
            ui.painter().set(
                bg,
                el.surface
                    .overlay_shadow_shape(inner.response.rect, radius, c.cs),
            );
            inner.inner
        });
    (out.inner, out.response)
}

#[derive(Clone, Copy, Debug)]
pub enum RowLead {
    None,
    Icon(&'static str),
    Swatch(Color32, Color32),
}

#[derive(Clone, Copy, Debug)]
pub enum RowTrail<'a> {
    None,
    Shortcut(&'a str),
    Meta(&'a str),
    Submenu,
}

/// One row of a menu, select list, or combobox.
#[derive(Clone, Copy, Debug)]
pub struct MenuRow<'a> {
    pub lead: RowLead,
    pub label: &'a str,
    pub trail: RowTrail<'a>,
    pub checked: bool,
    pub danger: bool,
    /// Reserve the leading column (so labels in a list share one left edge).
    pub lead_col: bool,
    /// Reserve a trailing check column (`MenuCheck::Trailing` lists).
    pub check_col: bool,
}

impl<'a> MenuRow<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            lead: RowLead::None,
            label,
            trail: RowTrail::None,
            checked: false,
            danger: false,
            lead_col: false,
            check_col: false,
        }
    }

    /// A row in a single-choice list: every row reserves whichever check
    /// column the active [`MenuCheck`] uses.
    pub fn choice(c: &Ctl, label: &'a str, checked: bool) -> Self {
        Self {
            checked,
            lead_col: c.ctrl.menu_check == MenuCheck::Leading,
            check_col: c.ctrl.menu_check == MenuCheck::Trailing,
            ..Self::new(label)
        }
    }

    pub fn lead(mut self, lead: RowLead) -> Self {
        self.lead = lead;
        self
    }

    pub fn trail(mut self, trail: RowTrail<'a>) -> Self {
        self.trail = trail;
        self
    }
}

pub(crate) const ROW_PAD_X: f32 = 8.0;
pub(crate) const ROW_LEAD_W: f32 = 24.0;
pub(crate) const ROW_CHECK_W: f32 = 22.0;

/// Paint a menu row at `rect`. `hot` is the hovered / open-submenu highlight.
pub fn paint_menu_row(ui: &Ui, c: &Ctl, rect: Rect, row: &MenuRow, hot: bool) {
    let cs = c.cs;
    let el = c.el();
    let neu = cs.neutral;
    let acc = cs.accent();
    let radius = overlay_row_radius(el);
    let selected_row = row.checked && c.ctrl.menu_check == MenuCheck::Row;

    struct RowInk {
        fill: Color32,
        stroke: Stroke,
        text: Color32,
        icon: Color32,
        meta: Color32,
        check: Color32,
        caps: KbdCaps,
    }
    let rest_caps = KbdCaps { fill: neu.fill, border: Some(neu.border_subtle) };
    let rest_icon = match el.icon_tone {
        IconTone::Muted => neu.text_secondary,
        IconTone::Matched => neu.text_primary,
    };
    let from_selection = |scale| {
        let sc = SelectionChrome::resolve_static(cs, el, SurfaceGround::Chrome, scale);
        RowInk {
            fill: sc.fill,
            stroke: sc.stroke,
            text: sc.text,
            icon: sc.icon,
            meta: sc.meta,
            check: sc.text,
            caps: KbdCaps { fill: sc.kbd_bg, border: sc.kbd_border },
        }
    };
    let from_primary = |tone| {
        let b = button_chrome(
            cs,
            c.btn,
            Emphasis::Primary,
            tone,
            SurfaceGround::Chrome,
            false,
            false,
            0.0,
            0.0,
        );
        RowInk {
            fill: b.fill,
            stroke: Stroke::NONE,
            text: b.label,
            icon: b.icon,
            meta: b.kbd_text,
            check: b.label,
            caps: KbdCaps { fill: b.kbd_bg, border: b.kbd_border },
        }
    };

    let ink = if row.danger {
        let red = cs.danger();
        if hot {
            match c.ctrl.menu_highlight {
                MenuHighlight::Solid => from_primary(Tone::Danger),
                MenuHighlight::Neutral | MenuHighlight::Selection => RowInk {
                    fill: red.tint_fill,
                    stroke: Stroke::NONE,
                    text: red.ink,
                    icon: red.ink,
                    meta: red.ink,
                    check: red.ink,
                    caps: rest_caps,
                },
            }
        } else {
            // Menus have no plate to tint, so `Tinted` and `RedInk` both rest in red ink.
            let (text, icon) = match c.btn.danger_rest {
                DangerRest::Tinted | DangerRest::RedInk => (red.ink, red.ink),
                DangerRest::HoverRed => (neu.text_primary, rest_icon),
            };
            RowInk {
                fill: Color32::TRANSPARENT,
                stroke: Stroke::NONE,
                text,
                icon,
                meta: neu.text_muted,
                check: text,
                caps: rest_caps,
            }
        }
    } else if hot {
        match c.ctrl.menu_highlight {
            MenuHighlight::Neutral if selected_row => from_selection(acc),
            MenuHighlight::Neutral => RowInk {
                fill: neu.fill_hover,
                stroke: Stroke::NONE,
                text: neu.text_primary,
                icon: neu.text_primary,
                meta: neu.text_muted,
                check: acc.ink,
                caps: KbdCaps { fill: neu.fill_active, border: Some(neu.border_subtle) },
            },
            MenuHighlight::Selection => from_selection(acc),
            MenuHighlight::Solid => from_primary(c.btn.primary.tone()),
        }
    } else if selected_row {
        from_selection(acc)
    } else {
        RowInk {
            fill: Color32::TRANSPARENT,
            stroke: Stroke::NONE,
            text: neu.text_primary,
            icon: rest_icon,
            meta: neu.text_muted,
            check: acc.ink,
            caps: rest_caps,
        }
    };

    PlateChrome { fill: ink.fill, stroke: ink.stroke }.paint(ui.painter(), rect, radius);

    let cy = rect.center().y;
    let mut left = rect.left() + ROW_PAD_X;
    let mut right = rect.right() - ROW_PAD_X;

    let leading_check = row.checked && c.ctrl.menu_check == MenuCheck::Leading;
    if row.lead_col || leading_check || !matches!(row.lead, RowLead::None) {
        let lead_c = pos2(left + 8.0, cy);
        if leading_check {
            paint_icon_centered(
                ui.painter(),
                lead_c,
                phosphor::CHECK,
                14.5,
                el.icon_style,
                ink.check,
            );
        } else {
            match row.lead {
                RowLead::None => {}
                RowLead::Icon(glyph) => {
                    paint_icon_centered(ui.painter(), lead_c, glyph, 15.5, el.icon_style, ink.icon);
                }
                RowLead::Swatch(a, b) => paint_swatch(ui.painter(), cs, lead_c, (a, b)),
            }
        }
        left += ROW_LEAD_W;
    }

    if row.check_col || (row.checked && c.ctrl.menu_check == MenuCheck::Trailing) {
        if row.checked {
            paint_icon_centered(
                ui.painter(),
                pos2(right - 7.0, cy),
                phosphor::CHECK,
                14.5,
                el.icon_style,
                ink.check,
            );
        }
        right -= ROW_CHECK_W;
    }

    match row.trail {
        RowTrail::None => {}
        RowTrail::Shortcut(chord) => {
            let tokens = shortcut_tokens(chord);
            paint_kbd_right_on(ui, el.kbd, &tokens, right, cy, rect.height(), ink.meta, ink.caps);
        }
        RowTrail::Meta(text) => {
            line(
                ui,
                text,
                TextRole::Caption.size(),
                TextRole::Caption.line_height(),
                Weight::Regular,
                ink.meta,
                right,
                cy,
                120.0,
                false,
                HAlign::Right,
            );
        }
        RowTrail::Submenu => {
            paint_icon_centered(
                ui.painter(),
                pos2(right - 4.0, cy),
                phosphor::CARET_RIGHT,
                12.0,
                el.icon_style,
                ink.meta,
            );
        }
    }

    line(
        ui,
        row.label,
        LABEL_SIZE,
        LABEL_LH,
        Weight::Regular,
        ink.text,
        left,
        cy,
        // Menus size themselves to their widest row; a label that still does
        // not fit should overflow rather than wrap onto the next row.
        480.0,
        false,
        HAlign::Left,
    );
}

/// Allocate, sense, and paint a clickable row inside a popover list.
pub fn menu_row(ui: &mut Ui, c: &Ctl, id: Id, width: f32, row: &MenuRow) -> Response {
    let (rect, _) =
        ui.allocate_exact_size(vec2(width, c.ctrl.menu_density.row_h()), Sense::hover());
    let resp = ui.interact(rect, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    paint_menu_row(ui, c, rect, row, resp.hovered());
    resp
}

/// Quiet all-caps section label inside a menu or popover list.
pub fn menu_section_label(ui: &mut Ui, c: &Ctl, width: f32, title: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(width, SECTION_H), Sense::hover());
    paint_section_label(ui, c, r, title);
}

fn paint_section_label(ui: &Ui, c: &Ctl, rect: Rect, title: &str) {
    line(
        ui,
        title,
        TextRole::Caption.size(),
        TextRole::Caption.line_height(),
        Weight::Strong,
        c.cs.neutral.text_muted,
        rect.left() + ROW_PAD_X,
        rect.center().y + 1.0,
        rect.width() - ROW_PAD_X * 2.0,
        true,
        HAlign::Left,
    );
}

/// Inset hairline between groups of rows.
pub fn menu_separator(ui: &mut Ui, c: &Ctl, width: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(width, SEPARATOR_H), Sense::hover());
    paint_separator(ui.painter(), c, r);
}

fn paint_separator(painter: &Painter, c: &Ctl, rect: Rect) {
    painter.hline(
        (rect.left() + 2.0)..=(rect.right() - 2.0),
        rect.center().y,
        Stroke::new(1.0, c.cs.neutral.border_subtle),
    );
}

pub(crate) const SECTION_H: f32 = 24.0;
pub(crate) const SEPARATOR_H: f32 = 9.0;
pub(crate) const MENU_SWATCH_ROW_H: f32 = 30.0;
const MENU_SWATCH_CELL: f32 = 21.0;
const MENU_SWATCH_GAP: f32 = 2.0;
const MENU_SWATCH_RESET_GAP: f32 = 7.0;
const SUBMENU_MIN_W: f32 = 176.0;
/// Minimum gap between a label and its trailing shortcut.
const ROW_TRAIL_GAP: f32 = 20.0;

// ---------------------------------------------------------------------------
// 11. Menu engine (stage-painted, with live 1-level submenus)
// ---------------------------------------------------------------------------

/// One clickable color dot inside [`MenuEntry::ColorSwatches`].
#[derive(Clone, Debug)]
pub struct MenuSwatch {
    pub id: &'static str,
    pub color: Color32,
    pub label: String,
    pub selected: bool,
}

#[derive(Clone, Debug)]
pub enum MenuEntry {
    Item {
        id: &'static str,
        icon: Option<&'static str>,
        /// Landmark icons survive `MenuIconStyle::Muted`; the rest show only in `Full`.
        landmark: bool,
        label: String,
        shortcut: Option<String>,
        checked: bool,
        danger: bool,
    },
    Submenu {
        id: &'static str,
        icon: Option<&'static str>,
        label: String,
        children: Vec<MenuEntry>,
    },
    /// Compact single-row color swatch strip (no header label), with an
    /// optional trailing reset/inherit circle-slash button `(id, tooltip, enabled)`.
    ColorSwatches {
        swatches: Vec<MenuSwatch>,
        reset: Option<(&'static str, String, bool)>,
    },
    Section(&'static str),
    Separator,
}

impl MenuEntry {
    pub fn item(
        id: &'static str, icon: Option<&'static str>, landmark: bool, label: impl Into<String>,
        shortcut: Option<&str>,
    ) -> Self {
        Self::Item {
            id,
            icon,
            landmark,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked: false,
            danger: false,
        }
    }

    pub fn toggle(
        id: &'static str, icon: Option<&'static str>, label: impl Into<String>,
        shortcut: Option<&str>, checked: bool,
    ) -> Self {
        Self::Item {
            id,
            icon,
            landmark: true,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked,
            danger: false,
        }
    }

    pub fn danger(
        id: &'static str, icon: Option<&'static str>, label: impl Into<String>,
        shortcut: Option<&str>,
    ) -> Self {
        Self::Item {
            id,
            icon,
            landmark: true,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked: false,
            danger: true,
        }
    }

    pub fn submenu(
        id: &'static str, icon: Option<&'static str>, label: impl Into<String>,
        children: Vec<MenuEntry>,
    ) -> Self {
        Self::Submenu { id, icon, label: label.into(), children }
    }
}

/// Remove leading/trailing separators and collapse duplicate separator runs.
pub fn normalize_menu_entries(entries: &[MenuEntry]) -> Vec<MenuEntry> {
    let mut out = Vec::with_capacity(entries.len());
    let mut pending_sep = false;
    let mut saw_item = false;
    for e in entries {
        match e {
            MenuEntry::Separator => {
                if saw_item {
                    pending_sep = true;
                }
            }
            other => {
                if pending_sep {
                    out.push(MenuEntry::Separator);
                    pending_sep = false;
                }
                out.push(other.clone());
                saw_item = true;
            }
        }
    }
    out
}

pub struct MenuOut {
    pub clicked_id: Option<&'static str>,
    pub clicked_label: Option<String>,
    pub root_rect: Rect,
    pub submenu_rect: Option<Rect>,
}

fn entry_height(e: &MenuEntry, density: MenuDensity) -> f32 {
    match e {
        MenuEntry::Item { .. } | MenuEntry::Submenu { .. } => density.row_h(),
        MenuEntry::ColorSwatches { .. } => MENU_SWATCH_ROW_H,
        MenuEntry::Section(_) => SECTION_H,
        MenuEntry::Separator => SEPARATOR_H,
    }
}

/// Height of a menu panel holding `entries` (after normalization).
pub fn measure_menu_height(entries: &[MenuEntry], density: MenuDensity) -> f32 {
    OVERLAY_PAD * 2.0
        + normalize_menu_entries(entries)
            .iter()
            .map(|e| entry_height(e, density))
            .sum::<f32>()
}

/// Which rows of a menu box carry a leading icon under the active [`MenuIconStyle`].
fn shows_icon(c: &Ctl, icon: &Option<&'static str>, landmark: bool) -> bool {
    match c.ctrl.menu_icons {
        MenuIconStyle::Hidden => false,
        MenuIconStyle::Muted => icon.is_some() && landmark,
        MenuIconStyle::Full => icon.is_some(),
    }
}

/// `(leading column, trailing check column)` a menu box reserves on every row.
fn menu_columns(c: &Ctl, entries: &[MenuEntry]) -> (bool, bool) {
    let any_check = entries
        .iter()
        .any(|e| matches!(e, MenuEntry::Item { checked: true, .. }));
    let lead_col = (any_check && c.ctrl.menu_check == MenuCheck::Leading)
        || entries.iter().any(|e| match e {
            MenuEntry::Item { icon, landmark, .. } => shows_icon(c, icon, *landmark),
            MenuEntry::Submenu { icon, .. } => shows_icon(c, icon, true),
            MenuEntry::ColorSwatches { .. } | MenuEntry::Section(_) | MenuEntry::Separator => false,
        });
    (lead_col, any_check && c.ctrl.menu_check == MenuCheck::Trailing)
}

/// Width a menu needs so no label wraps: the widest row's label plus its
/// columns and trailing slot, never narrower than `min_w`.
pub fn menu_width(ui: &Ui, c: &Ctl, entries: &[MenuEntry], min_w: f32) -> f32 {
    let (lead_col, check_col) = menu_columns(c, entries);
    let row_h = c.ctrl.menu_density.row_h();
    let fixed = OVERLAY_PAD * 2.0
        + ROW_PAD_X * 2.0
        + if lead_col { ROW_LEAD_W } else { 0.0 }
        + if check_col { ROW_CHECK_W } else { 0.0 };
    entries
        .iter()
        .map(|e| match e {
            MenuEntry::Item { label, shortcut, .. } => {
                let trail = shortcut.as_deref().map_or(0.0, |chord| {
                    measure_kbd(ui, c.el().kbd, &shortcut_tokens(chord), row_h) + ROW_TRAIL_GAP
                });
                fixed + measure(ui, label, LABEL_SIZE, LABEL_LH, Weight::Regular, false) + trail
            }
            MenuEntry::Submenu { label, .. } => {
                fixed + measure(ui, label, LABEL_SIZE, LABEL_LH, Weight::Regular, false) + 20.0
            }
            MenuEntry::ColorSwatches { swatches, reset } => {
                let n = swatches.len();
                let sw_w = n as f32 * MENU_SWATCH_CELL
                    + n.saturating_sub(1) as f32 * MENU_SWATCH_GAP;
                let reset_w =
                    if reset.is_some() { MENU_SWATCH_RESET_GAP + MENU_SWATCH_CELL } else { 0.0 };
                OVERLAY_PAD * 2.0 + ROW_PAD_X * 2.0 + sw_w + reset_w
            }
            MenuEntry::Section(_) | MenuEntry::Separator => 0.0,
        })
        .fold(min_w, f32::max)
        .ceil()
}

fn submenu_origin(root: Rect, row_top: f32, size: egui::Vec2, bounds: Rect) -> Pos2 {
    let right_x = root.right() + 4.0;
    let x = if right_x + size.x <= bounds.right() {
        right_x
    } else {
        (root.left() - size.x - 4.0).max(bounds.left() + 4.0)
    };
    let h = size.y;
    let y = (row_top - OVERLAY_PAD)
        .min(bounds.bottom() - h - 4.0)
        .max(bounds.top() + 4.0);
    pos2(x, y)
}

/// Paint a menu panel at `origin` with live 1-level submenus, at least
/// `min_width` wide and otherwise as wide as its widest row. The open submenu
/// is persisted in egui temp data keyed by `menu_id`.
#[allow(clippy::too_many_arguments)]
pub fn paint_menu_at(
    ui: &mut Ui, c: &Ctl, menu_id: Id, origin: Pos2, min_width: f32, entries: &[MenuEntry],
    bounds: Rect, kb_selected: Option<usize>,
) -> MenuOut {
    let density = c.ctrl.menu_density;
    let norm = normalize_menu_entries(entries);
    let width = menu_width(ui, c, &norm, min_width);
    let root_rect = Rect::from_min_size(origin, vec2(width, measure_menu_height(&norm, density)));

    let sub_state_id = menu_id.with("open_sub");
    let open_sub: Option<&'static str> =
        ui.ctx().data(|d| d.get_temp(sub_state_id)).unwrap_or(None);

    let mut next_open = open_sub;
    let mut clicked: Option<(&'static str, String)> = None;
    paint_menu_box(ui, c, menu_id, root_rect, &norm, open_sub, kb_selected, |ev| match ev {
        MenuRowEvent::HoverItem => next_open = None,
        MenuRowEvent::HoverSubmenu(sub_id) => next_open = Some(sub_id),
        MenuRowEvent::Click { id, label } => {
            clicked = Some((id, label));
            next_open = None;
        }
    });

    // Mount whichever submenu is hovered now, or still open from last frame
    // while the pointer travels into it.
    let mut submenu_rect = None;
    if let Some(sub_id) = next_open.or(open_sub) {
        let mut y = root_rect.top() + OVERLAY_PAD;
        for e in &norm {
            if let MenuEntry::Submenu { id, children, .. } = e {
                if *id == sub_id {
                    let sub_norm = normalize_menu_entries(children);
                    let size = vec2(
                        menu_width(ui, c, &sub_norm, SUBMENU_MIN_W),
                        measure_menu_height(&sub_norm, density),
                    );
                    let sub_r =
                        Rect::from_min_size(submenu_origin(root_rect, y, size, bounds), size);
                    submenu_rect = Some(sub_r);
                    if ui
                        .ctx()
                        .pointer_hover_pos()
                        .is_some_and(|p| sub_r.expand(6.0).contains(p))
                    {
                        next_open = Some(sub_id);
                    }
                    paint_menu_box(
                        ui,
                        c,
                        menu_id.with(("sub", sub_id)),
                        sub_r,
                        &sub_norm,
                        None,
                        None,
                        |ev| {
                            if let MenuRowEvent::Click { id, label } = ev {
                                clicked = Some((id, label));
                                next_open = None;
                            }
                        },
                    );
                    break;
                }
            }
            y += entry_height(e, density);
        }
    }

    if let Some(ptr) = ui.ctx().pointer_hover_pos() {
        let in_root = root_rect.expand(4.0).contains(ptr);
        let in_sub = submenu_rect.is_some_and(|r| r.expand(8.0).contains(ptr));
        if !in_root && !in_sub {
            next_open = None;
        }
    }
    ui.ctx()
        .data_mut(|d| d.insert_temp(sub_state_id, next_open));

    let (clicked_id, clicked_label) = clicked.map_or((None, None), |(i, l)| (Some(i), Some(l)));
    MenuOut { clicked_id, clicked_label, root_rect, submenu_rect }
}

enum MenuRowEvent {
    HoverItem,
    HoverSubmenu(&'static str),
    Click { id: &'static str, label: String },
}

/// Paint a small live menu panel for option cards. `rest_hot` is the row that
/// shows the highlight while the pointer is elsewhere, so the highlight
/// treatment is visible at rest. Returns `true` when any row is clicked.
pub fn paint_menu_specimen(
    ui: &mut Ui, c: &Ctl, id: Id, origin: Pos2, width: f32, entries: &[MenuEntry],
    rest_hot: Option<usize>,
) -> bool {
    let rect =
        Rect::from_min_size(origin, vec2(width, measure_menu_height(entries, c.ctrl.menu_density)));
    let pointer_inside = ui.rect_contains_pointer(rect);
    let mut clicked = false;
    paint_menu_box(
        ui,
        c,
        id,
        rect,
        &normalize_menu_entries(entries),
        None,
        if pointer_inside { None } else { rest_hot },
        |ev| clicked |= matches!(ev, MenuRowEvent::Click { .. }),
    );
    clicked
}

#[allow(clippy::too_many_arguments)]
fn paint_menu_box(
    ui: &mut Ui, c: &Ctl, box_id: Id, rect: Rect, entries: &[MenuEntry],
    open_sub: Option<&'static str>, rest_hot: Option<usize>,
    mut on_event: impl FnMut(MenuRowEvent),
) {
    let el = c.el();
    el.paint_overlay(ui.painter(), rect, overlay_radius(el), c.cs);

    let (lead_col, check_col) = menu_columns(c, entries);

    let mut y = rect.top() + OVERLAY_PAD;
    let x = rect.left() + OVERLAY_PAD;
    let w = rect.width() - OVERLAY_PAD * 2.0;
    for (idx, entry) in entries.iter().enumerate() {
        let h = entry_height(entry, c.ctrl.menu_density);
        let rr = Rect::from_min_size(pos2(x, y), vec2(w, h));
        match entry {
            MenuEntry::Section(title) => paint_section_label(ui, c, rr, title),
            MenuEntry::Separator => paint_separator(ui.painter(), c, rr),
            MenuEntry::Item { id, icon, landmark, label, shortcut, checked, danger } => {
                let resp = ui.interact(rr, box_id.with(("item", idx, *id)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    on_event(MenuRowEvent::HoverItem);
                }
                if resp.clicked() {
                    on_event(MenuRowEvent::Click { id, label: label.clone() });
                }
                let row = MenuRow {
                    lead: match icon {
                        Some(g) if shows_icon(c, icon, *landmark) => RowLead::Icon(g),
                        _ => RowLead::None,
                    },
                    label,
                    trail: shortcut.as_deref().map_or(RowTrail::None, RowTrail::Shortcut),
                    checked: *checked,
                    danger: *danger,
                    lead_col,
                    check_col,
                };
                paint_menu_row(ui, c, rr, &row, resp.hovered() || rest_hot == Some(idx));
            }
            MenuEntry::Submenu { id, icon, label, .. } => {
                let resp = ui.interact(rr, box_id.with(("sub", idx, *id)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    on_event(MenuRowEvent::HoverSubmenu(id));
                }
                let row = MenuRow {
                    lead: match icon {
                        Some(g) if shows_icon(c, icon, true) => RowLead::Icon(g),
                        _ => RowLead::None,
                    },
                    label,
                    trail: RowTrail::Submenu,
                    checked: false,
                    danger: false,
                    lead_col,
                    check_col,
                };
                paint_menu_row(ui, c, rr, &row, resp.hovered() || open_sub == Some(*id));
            }
            MenuEntry::ColorSwatches { swatches, reset } => {
                paint_menu_swatch_row(ui, c, box_id.with(("swatches", idx)), rr, swatches, reset, &mut on_event);
            }
        }
        y += h;
    }
}

fn paint_menu_swatch_row(
    ui: &mut Ui, c: &Ctl, row_id: Id, rect: Rect, swatches: &[MenuSwatch],
    reset: &Option<(&'static str, String, bool)>, on_event: &mut impl FnMut(MenuRowEvent),
) {
    let cs = c.cs;
    let el = c.el();
    let n = swatches.len();
    let sw_w = n as f32 * MENU_SWATCH_CELL + n.saturating_sub(1) as f32 * MENU_SWATCH_GAP;
    let reset_w = if reset.is_some() { MENU_SWATCH_RESET_GAP + MENU_SWATCH_CELL } else { 0.0 };
    let total_w = sw_w + reset_w;
    let mut x = (rect.center().x - total_w * 0.5).max(rect.left() + ROW_PAD_X);
    let cy = rect.center().y;
    let cell_r = el.corner.control_radius(MENU_SWATCH_CELL).min(5.0);
    let ov = super::overlays::OverlayStyle {
        tooltip_surface: super::overlays::TooltipSurface::Matched,
        ..super::overlays::OverlayStyle::default()
    };

    for (si, sw) in swatches.iter().enumerate() {
        let cell = Rect::from_center_size(
            pos2(x + MENU_SWATCH_CELL * 0.5, cy),
            vec2(MENU_SWATCH_CELL, MENU_SWATCH_CELL),
        );
        let cell_id = row_id.with(("dot", si, sw.id));
        let resp = ui.interact(cell, cell_id, Sense::click());
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            on_event(MenuRowEvent::HoverItem);
            super::overlays::show_floating_tooltip(
                ui.ctx(),
                cs,
                el,
                ov,
                cell,
                cell_id.with("tip"),
                &sw.label,
                None,
            );
        }
        if hovered {
            ui.painter()
                .rect_filled(cell, cell_r, cs.neutral.fill_hover);
        } else if sw.selected {
            ui.painter().rect_filled(cell, cell_r, cs.neutral.fill);
        }
        let center = cell.center();
        let dot_r = if hovered { 6.25 } else { 5.5 };
        ui.painter().circle_filled(center, dot_r, sw.color);
        if sw.selected {
            ui.painter()
                .circle_stroke(center, 8.25, Stroke::new(1.5, sw.color));
        }
        if resp.clicked() {
            on_event(MenuRowEvent::Click { id: sw.id, label: sw.label.clone() });
        }
        x += MENU_SWATCH_CELL + MENU_SWATCH_GAP;
    }

    if let Some((reset_id, tip, enabled)) = reset {
        if n > 0 {
            x -= MENU_SWATCH_GAP;
        }
        let div_x = x + MENU_SWATCH_RESET_GAP * 0.5;
        ui.painter().vline(
            div_x,
            (cy - 6.0)..=(cy + 6.0),
            Stroke::new(1.0, cs.neutral.border_subtle),
        );
        x += MENU_SWATCH_RESET_GAP;

        let cell = Rect::from_center_size(
            pos2(x + MENU_SWATCH_CELL * 0.5, cy),
            vec2(MENU_SWATCH_CELL, MENU_SWATCH_CELL),
        );
        let btn_id = row_id.with(("reset", *reset_id));
        let sense = if *enabled { Sense::click() } else { Sense::hover() };
        let resp = ui.interact(cell, btn_id, sense);
        let hovered = resp.hovered();
        if hovered {
            if *enabled {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            on_event(MenuRowEvent::HoverItem);
            super::overlays::show_floating_tooltip(
                ui.ctx(),
                cs,
                el,
                ov,
                cell,
                btn_id.with("tip"),
                tip,
                None,
            );
        }
        if *enabled && hovered {
            ui.painter()
                .rect_filled(cell, cell_r, cs.neutral.fill_hover);
        }
        let ink = if !*enabled {
            cs.neutral.text_muted.gamma_multiply(0.45)
        } else if hovered {
            cs.neutral.text_primary
        } else {
            cs.neutral.text_secondary
        };
        let c_pos = cell.center();
        let r = 5.5;
        ui.painter()
            .circle_stroke(c_pos, r, Stroke::new(1.3, ink));
        let d = r * 0.707;
        ui.painter().line_segment(
            [pos2(c_pos.x - d, c_pos.y + d), pos2(c_pos.x + d, c_pos.y - d)],
            Stroke::new(1.3, ink),
        );
        if *enabled && resp.clicked() {
            on_event(MenuRowEvent::Click { id: reset_id, label: tip.clone() });
        }
    }
}

// ---------------------------------------------------------------------------
// 12. Settings list
// ---------------------------------------------------------------------------

/// Row sink handed to a [`settings_section`] body; applies the active
/// [`SettingsGroup`] separation between rows.
pub struct SettingsList<'c, 'a> {
    c: Ctl<'a>,
    outer: &'c Ctl<'a>,
    w: f32,
    rows: usize,
}

impl SettingsList<'_, '_> {
    /// Add a row: label (+ optional detail) on the left, `trailing` control
    /// right-aligned. The control receives a [`Ctl`] grounded on the row's surface.
    pub fn row(
        &mut self, ui: &mut Ui, label: &str, detail: Option<&str>,
        trailing: impl FnOnce(&mut Ui, &Ctl),
    ) {
        let cs = self.c.cs;
        let first = self.rows == 0;
        self.rows += 1;
        match self.outer.ctrl.settings_group {
            SettingsGroup::Card | SettingsGroup::Open => {
                if !first {
                    let (r, _) = ui.allocate_exact_size(vec2(self.w, 1.0), Sense::hover());
                    ui.painter().hline(
                        r.left()..=r.right(),
                        r.center().y,
                        Stroke::new(1.0, cs.neutral.border_subtle),
                    );
                }
                paint_settings_row(ui, &self.c, self.w, label, detail, trailing);
            }
            SettingsGroup::Tiles => {
                if !first {
                    ui.add_space(Space::S8.pts());
                }
                let el = self.c.el();
                let c = self.c;
                let pad = Space::S12.pts();
                let radius = el.corner.surface_radius();
                let inner_w = (self.w - pad * 2.0).max(160.0);
                let bg_idx = ui.painter().add(Shape::Noop);
                let resp = Frame::new()
                    .fill(el.surface.card_fill(cs))
                    .stroke(el.surface.stroke(cs.neutral.border_subtle))
                    .corner_radius(radius)
                    .inner_margin(egui::Margin::same(pad as i8))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            paint_settings_row(ui, &c, inner_w, label, detail, trailing);
                        });
                    });
                ui.painter()
                    .set(bg_idx, el.surface.shadow_shape(resp.response.rect, radius, cs));
            }
        }
    }
}

fn paint_settings_row(
    ui: &mut Ui, c: &Ctl, w: f32, label: &str, detail: Option<&str>,
    trailing: impl FnOnce(&mut Ui, &Ctl),
) {
    let cs = c.cs;
    let el = c.el();
    let tiles = c.ctrl.settings_group == SettingsGroup::Tiles;
    let row_h = match (detail.is_some(), tiles) {
        (true, false) => 54.0,
        (false, false) => 42.0,
        (true, true) => 42.0,
        (false, true) => 30.0,
    };
    let (slot, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
    let row_id = ui.make_persistent_id(("settings_row_reveal", label));
    let (alpha, dy) = viewport_reveal_sample(ui.ctx(), row_id, slot, ui.clip_rect(), el);
    if alpha <= 0.01 {
        return;
    }
    let rect = slot.translate(vec2(0.0, dy));
    let mut row_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    if alpha < 0.999 {
        row_ui.multiply_opacity(alpha);
    }
    let label_w = (w * 0.56).max(160.0);
    let role = TextRole::Body;
    let cy = rect.center().y;
    let label_cy = if detail.is_some() { cy - 9.0 } else { cy };
    line(
        &row_ui,
        label,
        role.size(),
        role.line_height(),
        Weight::Regular,
        cs.neutral.text_primary,
        rect.left(),
        label_cy,
        label_w,
        false,
        HAlign::Left,
    );
    if let Some(det) = detail {
        line(
            &row_ui,
            det,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Regular,
            cs.neutral.text_secondary,
            rect.left(),
            cy + 10.0,
            label_w,
            false,
            HAlign::Left,
        );
    }
    let trail_rect = Rect::from_min_max(pos2(rect.left() + label_w, rect.top()), rect.max);
    let mut child = row_ui.new_child(
        egui::UiBuilder::new()
            .max_rect(trail_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
    trailing(&mut child, c);
}

/// A titled group of settings rows, separated per [`SettingsGroup`].
pub fn settings_section(
    ui: &mut Ui, c: &Ctl, w: f32, title: &str, body: impl FnOnce(&mut Ui, &mut SettingsList),
) {
    let cs = c.cs;
    let el = c.el();
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, Some(Weight::Strong), title, w, 1);
    match c.ctrl.settings_group {
        SettingsGroup::Card => {
            ui.add_space(Space::S8.pts());
            let inner = c.on_card();
            // Rows carry their own vertical padding, so the card pads only
            // enough to keep the first and last rows off its corners.
            let pad_x = Space::S16.pts();
            let radius = el.corner.surface_radius();
            let bg = ui.painter().add(egui::Shape::Noop);
            let resp = Frame::new()
                .fill(el.surface.card_fill(cs))
                .stroke(el.surface.stroke(cs.neutral.border_subtle))
                .corner_radius(radius)
                .inner_margin(egui::Margin::symmetric(pad_x as i8, Space::S4.pts() as i8))
                .show(ui, |ui| {
                    let w_in = w - pad_x * 2.0;
                    ui.vertical(|ui| {
                        ui.set_width(w_in);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let mut list = SettingsList { c: inner, outer: c, w: w_in, rows: 0 };
                        body(ui, &mut list);
                    });
                });
            ui.painter()
                .set(bg, el.surface.shadow_shape(resp.response.rect, radius, cs));
        }
        SettingsGroup::Open => {
            ui.add_space(Space::S4.pts());
            let (r, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
            ui.painter().hline(
                r.left()..=r.right(),
                r.center().y,
                Stroke::new(1.0, cs.neutral.border),
            );
            let mut list = SettingsList { c: *c, outer: c, w, rows: 0 };
            body(ui, &mut list);
        }
        SettingsGroup::Tiles => {
            ui.add_space(Space::S8.pts());
            let mut list = SettingsList { c: c.on_card(), outer: c, w, rows: 0 };
            body(ui, &mut list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::kit::button::PrimaryFill;
    use lb_ui::tokens::ThemeSeed;

    #[test]
    fn normalize_menu_entries_strips_leading_trailing_and_duplicate_separators() {
        let raw = vec![
            MenuEntry::Separator,
            MenuEntry::item("a", None, false, "Alpha", None),
            MenuEntry::Separator,
            MenuEntry::Separator,
            MenuEntry::item("b", None, false, "Beta", None),
            MenuEntry::Separator,
        ];
        let norm = normalize_menu_entries(&raw);
        assert_eq!(norm.len(), 3);
        assert!(matches!(norm[0], MenuEntry::Item { id: "a", .. }));
        assert!(matches!(norm[1], MenuEntry::Separator));
        assert!(matches!(norm[2], MenuEntry::Item { id: "b", .. }));
    }

    /// Value controls own no colors: changing the tokens they point at must
    /// change what they paint.
    #[test]
    fn value_chrome_follows_the_token_it_binds_to() {
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);
        let mut btn = ButtonStyle::default();
        let mut ctrl = ControlStyle::default();
        let fill = |btn: ButtonStyle, ctrl: ControlStyle| {
            value_chrome(&Ctl::new(&cs, btn, InputStyle::default(), ctrl), 0.0, 0.0).fill
        };

        btn.primary = PrimaryFill::Restrained;
        let restrained = fill(btn, ctrl);
        btn.primary = PrimaryFill::Accent;
        let accent_primary = fill(btn, ctrl);
        assert_eq!(restrained, cs.neutral.text_primary);
        assert_eq!(accent_primary, cs.accent().solid);

        btn.primary = PrimaryFill::Restrained;
        ctrl.value_ink = ValueInk::Accent;
        assert_eq!(fill(btn, ctrl), cs.accent().solid);

        ctrl.value_ink = ValueInk::Selection;
        btn.elements.selection_surface = SelectionSurface::AccentTint;
        let tint = fill(btn, ctrl);
        btn.elements.selection_surface = SelectionSurface::NeutralStep;
        assert_ne!(tint, fill(btn, ctrl));
    }
}
