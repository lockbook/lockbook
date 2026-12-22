//! Core interactive [`Button`] primitive built strictly out of our `4pt`
//! [`super::space`], [`super::text`], 12-step [`super::color`], and
//! [`super::elements`] primitives.
//!
//! Architecture:
//! - Button-specific axes: [`Emphasis`] (`Primary`, `Secondary`, `Ghost`) ×
//!   [`Tone`] (`Neutral`, `Accent`, `Danger`), [`ButtonSize`] (`30 / 34 / 38pt`),
//!   [`SurfaceGround`] (`Canvas`, `Chrome`, `Tinted`), plus [`PrimaryFill`] and
//!   [`SecondaryStyle`].
//! - Inherits all cross-cutting system tokens from [`DesignElements`] (icon
//!   weight & active morph, quiet-toggle selection surface/border, corner
//!   radius, elevation shadows, shortcut style, focus ring, hover motion, and
//!   press feel).

use std::f32::consts::TAU;

use egui::{
    Color32, CornerRadius, CursorIcon, Id, Key, Rect, Response, Sense, Shadow, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::color::{ColorSystem, Hue};
#[allow(unused_imports)]
pub use super::elements::{
    CornerStyle, DesignElements, ElevationStyle, FocusRingStyle, FolderIconStyle, GlowLift,
    IconActiveStyle, IconStyle, IconTone, KbdStyle, MotionAttack, MotionSettle, PressFeel,
    SelectionBorder, SelectionSurface, SurfaceBorder, SurfaceShadow, SurfaceStyle,
};
use super::elements::{measure_icon_width, paint_icon_centered, paint_icon_left};
use super::file_icons::{FileIcon, FileIconVariant, paint_file_icon};
use super::space::Space;
use super::text::{TextRole, Weight, paint_on_baseline, prepare_custom};

/// Per-glyph tracking gap between shortcut tokens (`⇧ ⌘ S`, `⌘ N`).
const KBD_INLINE_GAP: f32 = 2.0;
/// Gap between separate keycaps in `KbdStyle::PerKey` (`[⇧] [⌘] [S]`).
const KBD_CAP_GAP: f32 = 3.0;
/// How long a copy/confirm checkmark stays visible before fading back.
pub const FEEDBACK_SECS: f64 = 1.25;

/// Split a shortcut string into individual physical key tokens.
/// Space-delimited chords split on whitespace (`"⌘ Esc"` → `["⌘", "Esc"]`);
/// compact modifier chords split per character (`"⇧⌘S"` → `["⇧", "⌘", "S"]`).
pub(crate) fn shortcut_tokens(s: &str) -> Vec<&str> {
    if s.contains(' ') {
        s.split_whitespace().collect()
    } else if s.contains('+') && s.len() > 1 {
        s.split('+').filter(|p| !p.is_empty()).collect()
    } else if s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric()) {
        // Multi-character keycap name like `"Esc"`, `"Tab"`, `"Del"`, `"F12"`.
        vec![s]
    } else {
        s.char_indices()
            .map(|(i, c)| &s[i..i + c.len_utf8()])
            .collect()
    }
}

fn kbd_cap_height(button_h: f32) -> f32 {
    (button_h - 12.0).max(16.0)
}

fn kbd_cap_width(content_w: f32, cap_h: f32) -> f32 {
    (content_w + 8.0).max(cap_h)
}

/// Visual emphasis tier (how loudly the button asks to be clicked).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Emphasis {
    /// Single commitment in a region (solid fill).
    Primary,
    /// Important sibling action with a clear resting boundary.
    Secondary,
    /// Quiet toolbar / inline control — transparent at rest.
    Ghost,
}

/// Semantic intent / color voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    Neutral,
    Accent,
    Danger,
}

/// Optical-scale button heights (`30 / 34 / 38pt`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonSize {
    /// 30pt — toolbars, header triggers, dense chrome.
    Compact,
    /// 34pt — default forms, dialogs, Folder Home actions.
    #[default]
    Default,
    /// 38pt — prominent / hero CTAs.
    Large,
}

impl ButtonSize {
    pub const fn height(self) -> f32 {
        match self {
            Self::Compact => 30.0,
            Self::Default => 34.0,
            Self::Large => 38.0,
        }
    }

    pub const fn font_size(self) -> f32 {
        match self {
            Self::Compact => 13.0,
            Self::Default => TextRole::Ui.size(),
            Self::Large => 15.0,
        }
    }

    pub const fn line_height(self) -> f32 {
        match self {
            Self::Compact => 18.0,
            Self::Default => TextRole::Ui.line_height(),
            Self::Large => 22.0,
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            Self::Compact => 16.0,
            Self::Default => 16.5,
            Self::Large => 18.0,
        }
    }

    pub const fn text_pad_x(self) -> f32 {
        match self {
            Self::Compact => Space::S12.pts(),
            Self::Default => Space::S12.pts(),
            Self::Large => Space::S16.pts(),
        }
    }

    /// Tighter padding on the icon side to compensate for transparent glyph
    /// sidebearing so icon+label buttons look optically balanced.
    pub const fn icon_pad_x(self) -> f32 {
        match self {
            Self::Compact => Space::S8.pts(),
            Self::Default => 10.0,
            Self::Large => Space::S12.pts(),
        }
    }

    pub const fn icon_gap(self) -> f32 {
        match self {
            Self::Compact => 6.0,
            Self::Default => Space::S8.pts(),
            Self::Large => Space::S8.pts(),
        }
    }
}

/// Background surface the button sits on (affects subtle elevation/borders).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SurfaceGround {
    /// Neutral Step 1 (page / document canvas).
    #[default]
    Canvas,
    /// Neutral Step 2 (sidebar / toolbar / panel chrome).
    Chrome,
    /// Accent Step 1–2 (tinted hero / callout surface).
    Tinted,
}

/// Resting treatment options for `Emphasis::Secondary`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SecondaryStyle {
    /// Soft Step 3 fill, zero resting border (quiet macOS plate).
    Plate,
    /// Step 3 fill + subtle Step 6/7 hairline (balanced across Light & Dark).
    #[default]
    Bordered,
    /// Transparent rest + crisp Step 7 outline (Linear / GitHub style).
    Outline,
}

/// Primary commit fill treatment option.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum PrimaryFill {
    /// Inverted high-contrast neutral ink (`Step 12`) — calm, editorial, lets content lead.
    #[default]
    Restrained,
    /// Vivid chromatic `Accent 9` solid — unmistakable primary focal point.
    Accent,
}

impl PrimaryFill {
    pub const fn tone(self) -> Tone {
        match self {
            Self::Restrained => Tone::Neutral,
            Self::Accent => Tone::Accent,
        }
    }
}

/// Resting ink contrast for `Emphasis::Ghost` quiet buttons.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum GhostRest {
    /// Step 11 muted ink at rest, brightening to Step 12 on hover (quiet chrome).
    #[default]
    Muted,
    /// Step 12 full-contrast ink at rest — quiet only by having no box.
    Primary,
}

/// Resting treatment for non-confirmation destructive buttons (`Secondary` & `Ghost` Danger).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum DangerRest {
    /// Soft red plate/border + red ink at rest (highest warning salience).
    #[default]
    Tinted,
    /// Normal neutral surface/border at rest with red ink; red wash reveals on hover.
    RedInk,
    /// Reads completely neutral at rest; reveals red ink and red wash on hover.
    HoverRed,
}

/// Button-specific slot choices composed with cross-component [`DesignElements`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ButtonStyle {
    pub primary: PrimaryFill,
    pub secondary: SecondaryStyle,
    pub ghost_rest: GhostRest,
    pub danger_rest: DangerRest,
    pub elements: DesignElements,
}

/// Returns `true` when the button was triggered by pointer click or keyboard
/// `Enter` / `Space` while focused.
pub fn activated(resp: &Response) -> bool {
    resp.clicked() || resp.changed()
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
            // Mild proportional scaling when interrupting partway so a brief
            // partial hover settles smoothly without dragging out full duration.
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

#[derive(Clone, Copy, Debug, Default)]
struct AnimState {
    hover: AnimChannel,
    lift: AnimChannel,
    press: AnimChannel,
    feedback_until: Option<f64>,
    feedback_started: f64,
}

/// Track globally whether the last navigation input was keyboard (`Tab` / arrows)
/// vs. pointer click so focus rings appear cleanly ONLY for keyboard focus.
pub fn update_focus_modality(ctx: &egui::Context) {
    let key_nav = ctx.input(|i| {
        i.key_pressed(Key::Tab)
            || i.key_pressed(Key::ArrowUp)
            || i.key_pressed(Key::ArrowDown)
            || i.key_pressed(Key::ArrowLeft)
            || i.key_pressed(Key::ArrowRight)
    });
    let ptr_down = ctx.input(|i| i.pointer.any_pressed());
    let id = Id::unique("design_lab_kb_focus_visible");
    if key_nav {
        ctx.data_mut(|d| d.insert_temp(id, true));
    } else if ptr_down {
        ctx.data_mut(|d| d.insert_temp(id, false));
    }
}

pub(crate) fn keyboard_focus_visible(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<bool>(Id::unique("design_lab_kb_focus_visible"))
            .unwrap_or(false)
    })
}

/// Trigger a transient checkmark feedback animation on the button owning `id`.
pub fn trigger_feedback(ctx: &egui::Context, id: Id) {
    let now = ctx.input(|i| i.time);
    let anim_id = id.with("btn_anim");
    ctx.data_mut(|d| {
        let mut st = d.get_temp::<AnimState>(anim_id).unwrap_or_default();
        st.feedback_started = now;
        st.feedback_until = Some(now + FEEDBACK_SECS);
        d.insert_temp(anim_id, st);
    });
    ctx.request_repaint();
}

/// Builder for a Lockbook design-system button.
pub struct Button<'a> {
    cs: &'a ColorSystem,
    style: ButtonStyle,
    emphasis: Emphasis,
    tone: Tone,
    size: ButtonSize,
    ground: SurfaceGround,
    label: Option<&'a str>,
    icon: Option<&'static str>,
    icon_tint: Option<Color32>,
    file_icon: Option<FileIcon>,
    trailing_icon: Option<&'static str>,
    shortcut: Option<&'a str>,
    selected: bool,
    /// Opt-in active icon morphing (`Fill` / `Duotone`) for closed-silhouette
    /// object toggles (`Pin`, `Clock`, `Folder`). Off by default so open-stroke
    /// formatting icons (`B`, `I`, `List`, `Code`, `Table`) keep clean strokes.
    icon_morph: bool,
    disabled: bool,
    loading: bool,
    copy_feedback: bool,
    /// Surface-matched borderless hero button with `z=3` rest / `z=5` hover /
    /// `z=0` click radial glow-shadow + `plus-lighter` core (from `glow-button.md`).
    glow_hero: bool,
    plate_fill: Option<Color32>,
    force_focus_ring: bool,
    force_hover: bool,
    force_pressed: bool,
    id_salt: Option<Id>,
    min_width: Option<f32>,
    /// Left-align icon + label and push shortcut / trailing icon to the right edge.
    spread: bool,
}

impl<'a> Button<'a> {
    pub fn primary(cs: &'a ColorSystem, label: &'a str) -> Self {
        Self::new(cs, Emphasis::Primary).label(label)
    }

    pub fn secondary(cs: &'a ColorSystem, label: &'a str) -> Self {
        Self::new(cs, Emphasis::Secondary).label(label)
    }

    pub fn ghost(cs: &'a ColorSystem, label: &'a str) -> Self {
        Self::new(cs, Emphasis::Ghost).label(label)
    }

    pub fn icon_only(cs: &'a ColorSystem, emphasis: Emphasis, icon: &'static str) -> Self {
        Self::new(cs, emphasis).icon(icon)
    }

    /// Situational hero Glow-Shadow button (`glow-button.md`): flat surface-matched
    /// borderless plate resting at `z=3`, lifting to `z=5` on hover as its hue
    /// glow and `plus-lighter` white core bloom into its shadow, and dropping to
    /// `z=0` silence on click.
    pub fn glow_shadow(cs: &'a ColorSystem, label: &'a str) -> Self {
        let mut s = Self::new(cs, Emphasis::Primary)
            .label(label)
            .size(ButtonSize::Large);
        s.glow_hero = true;
        s.style.elements.elevation = ElevationStyle::HoverGlow;
        s
    }

    pub fn new(cs: &'a ColorSystem, emphasis: Emphasis) -> Self {
        Self {
            cs,
            style: ButtonStyle::default(),
            emphasis,
            tone: Tone::Neutral,
            size: ButtonSize::Default,
            ground: SurfaceGround::Canvas,
            label: None,
            icon: None,
            icon_tint: None,
            file_icon: None,
            trailing_icon: None,
            shortcut: None,
            selected: false,
            icon_morph: false,
            disabled: false,
            loading: false,
            copy_feedback: false,
            glow_hero: false,
            plate_fill: None,
            force_focus_ring: false,
            force_hover: false,
            force_pressed: false,
            id_salt: None,
            min_width: None,
            spread: false,
        }
    }

    pub fn style(mut self, style: ButtonStyle) -> Self {
        self.style = style;
        self
    }

    pub fn elements(mut self, elements: DesignElements) -> Self {
        self.style.elements = elements;
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn accent(mut self) -> Self {
        self.tone = Tone::Accent;
        self
    }

    pub fn danger(mut self) -> Self {
        self.tone = Tone::Danger;
        self
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn ground(mut self, ground: SurfaceGround) -> Self {
        self.ground = ground;
        self
    }

    pub fn plate_fill(mut self, fill: Color32) -> Self {
        self.plate_fill = Some(fill);
        self
    }

    pub fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Override the icon glyph ink when the button is enabled (e.g., warning-tinted
    /// pinned indicator) while keeping standard DS button geometry and chrome.
    pub fn icon_tint(mut self, color: Color32) -> Self {
        self.icon_tint = Some(color);
        self
    }

    /// Explicit vault file-type icon slot (obeys `DesignElements::folder_icon`
    /// and `file_icon_palette`), keeping `icon(phosphor::*)` strictly Phosphor.
    pub fn file_icon(mut self, icon: FileIcon) -> Self {
        self.file_icon = Some(icon);
        self
    }

    pub fn trailing_icon(mut self, icon: &'static str) -> Self {
        self.trailing_icon = Some(icon);
        self
    }

    pub fn shortcut(mut self, shortcut: &'a str) -> Self {
        self.shortcut = Some(shortcut);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Opt into `DesignElements::icon_active` morphing (`Fill` / `Duotone`) when
    /// `selected` is true. Use on closed-silhouette object toggles (`Pin`, `Clock`,
    /// `Bookmark`); leave off for open-stroke formatting icons (`B`, `I`, `List`).
    pub fn icon_morph(mut self, enabled: bool) -> Self {
        self.icon_morph = enabled;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// Automatically morph into a width-locked checkmark for `1.25s` on click.
    pub fn copy_feedback(mut self, id: Id) -> Self {
        self.copy_feedback = true;
        self.id_salt = Some(id);
        self
    }

    /// Always paint the active focus ring (used on the Elements showcase).
    pub fn force_focus_ring(mut self, show: bool) -> Self {
        self.force_focus_ring = show;
        self
    }

    /// Preview the hovered state statically (used on the Elements anatomy strip).
    pub fn force_hover(mut self, hover: bool) -> Self {
        self.force_hover = hover;
        self
    }

    /// Preview the depressed state statically (used on the Elements anatomy strip).
    pub fn force_pressed(mut self, pressed: bool) -> Self {
        self.force_pressed = pressed;
        self
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id_salt = Some(id);
        self
    }

    pub fn min_width(mut self, w: f32) -> Self {
        self.min_width = Some(w);
        self
    }

    /// Left-align leading icon + label and right-align shortcut / trailing icon
    /// when `min_width` exceeds the natural button width (e.g. sidebar Search bar).
    pub fn spread(mut self, spread: bool) -> Self {
        self.spread = spread;
        self
    }

    pub fn measure_size(&self, ui: &Ui) -> egui::Vec2 {
        let el = self.style.elements;
        let h = self.size.height();
        let icon_only = self.label.is_none()
            && (self.icon.is_some() || self.file_icon.is_some())
            && self.shortcut.is_none();
        let icon_style = el
            .icon_active
            .resolve(el.icon_style, self.selected && self.icon_morph);
        let weight = match self.emphasis {
            Emphasis::Primary => Weight::Strong,
            Emphasis::Secondary | Emphasis::Ghost => Weight::Regular,
        };
        let label_w = self.label.map(|txt| {
            let (_, m) = prepare_custom(
                ui.ctx(),
                txt,
                self.size.font_size(),
                self.size.line_height(),
                weight,
                Color32::WHITE,
                320.0,
                1,
                false,
                false,
            );
            m.box_rect.width()
        });
        let icon_w = if self.file_icon.is_some() {
            Some(self.size.icon_size())
        } else {
            self.icon
                .map(|g| measure_icon_width(ui.painter(), g, self.size.icon_size(), icon_style))
        };
        let trail_w = self
            .trailing_icon
            .map(|g| measure_icon_width(ui.painter(), g, 12.5, el.icon_style));
        let sc_tokens: Vec<&str> = self.shortcut.map(shortcut_tokens).unwrap_or_default();
        let sc_measured: Vec<f32> = sc_tokens
            .iter()
            .map(|tok| {
                let (_, m) = prepare_custom(
                    ui.ctx(),
                    tok,
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Regular,
                    Color32::WHITE,
                    80.0,
                    1,
                    false,
                    false,
                );
                m.box_rect.width()
            })
            .collect();
        let pad_l = if self.icon.is_some() || self.file_icon.is_some() {
            self.size.icon_pad_x()
        } else {
            self.size.text_pad_x()
        };
        let pad_r = if self.trailing_icon.is_some() || self.shortcut.is_some() {
            self.size.icon_pad_x()
        } else {
            self.size.text_pad_x()
        };
        let natural_w = if icon_only {
            h
        } else {
            let mut inner_w = 0.0_f32;
            if let Some(iw) = icon_w {
                inner_w += iw;
                if label_w.is_some() {
                    inner_w += self.size.icon_gap();
                }
            }
            if let Some(lw) = label_w {
                inner_w += lw;
            }
            if !sc_measured.is_empty() {
                let cap_h = kbd_cap_height(h);
                let tracked_w = sc_measured.iter().sum::<f32>()
                    + KBD_INLINE_GAP * (sc_measured.len().saturating_sub(1) as f32);
                let sc_total_w = match el.kbd {
                    KbdStyle::Inline => tracked_w,
                    KbdStyle::SingleCap => kbd_cap_width(tracked_w, cap_h),
                    KbdStyle::PerKey => {
                        sc_measured
                            .iter()
                            .map(|&gw| kbd_cap_width(gw, cap_h))
                            .sum::<f32>()
                            + KBD_CAP_GAP * (sc_measured.len().saturating_sub(1) as f32)
                    }
                };
                inner_w += Space::S8.pts() + sc_total_w;
            }
            if let Some(tw) = trail_w {
                inner_w += 6.0 + tw;
            }
            (pad_l + inner_w + pad_r).ceil()
        };
        let desired_w = natural_w.max(h);
        let desired_w = self.min_width.map_or(desired_w, |mw| desired_w.max(mw));
        vec2(desired_w, h)
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        self.show_inner(ui, None)
    }

    /// Render and interact strictly within `slot`, clamping height to `slot.height()`
    /// so toolbar/bar controls never overflow their container or misalign siblings.
    pub fn show_in(self, ui: &mut Ui, slot: Rect) -> Response {
        self.show_inner(ui, Some(slot))
    }

    fn show_inner(self, ui: &mut Ui, slot: Option<Rect>) -> Response {
        let el = self.style.elements;
        let base_h = self.size.height();
        let h = slot.map_or(base_h, |r| r.height().min(base_h).max(16.0));
        let icon_scale = (h / base_h).clamp(0.75, 1.0);
        let eff_icon_size = self.size.icon_size() * icon_scale;
        let radius = el.corner.control_radius(h);
        let icon_only = self.label.is_none()
            && (self.icon.is_some() || self.file_icon.is_some())
            && self.shortcut.is_none();
        let icon_style = el
            .icon_active
            .resolve(el.icon_style, self.selected && self.icon_morph);

        let id = self.id_salt.unwrap_or_else(|| {
            ui.make_persistent_id((
                "ds_btn",
                self.label.unwrap_or(""),
                self.icon.unwrap_or(""),
                self.emphasis,
                self.tone,
            ))
        });
        let anim_id = id.with("btn_anim");
        let now = ui.ctx().input(|i| i.time);
        let mut anim = ui
            .ctx()
            .data(|d| d.get_temp::<AnimState>(anim_id).unwrap_or_default());

        // -------------------------------------------------------------------
        // 1. Measure phase (exact width computed from rest content so feedback
        //    / loading / toggling NEVER jitter adjacent sibling controls)
        // -------------------------------------------------------------------
        let weight = match self.emphasis {
            Emphasis::Primary => Weight::Strong,
            Emphasis::Secondary | Emphasis::Ghost => Weight::Regular,
        };

        let label_measured = self.label.map(|txt| {
            prepare_custom(
                ui.ctx(),
                txt,
                self.size.font_size(),
                self.size.line_height(),
                weight,
                Color32::WHITE,
                320.0,
                1,
                false,
                false,
            )
        });
        let icon_w = if self.file_icon.is_some() {
            Some(eff_icon_size)
        } else {
            self.icon
                .map(|g| measure_icon_width(ui.painter(), g, eff_icon_size, icon_style))
        };
        let trail_w = self
            .trailing_icon
            .map(|g| measure_icon_width(ui.painter(), g, 12.5, el.icon_style));
        let sc_tokens: Vec<&str> = self.shortcut.map(shortcut_tokens).unwrap_or_default();
        let sc_shaped_measured: Vec<_> = sc_tokens
            .iter()
            .map(|tok| {
                prepare_custom(
                    ui.ctx(),
                    tok,
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Regular,
                    Color32::WHITE,
                    80.0,
                    1,
                    false,
                    false,
                )
            })
            .collect();

        let pad_l = if self.icon.is_some() || self.file_icon.is_some() {
            self.size.icon_pad_x()
        } else {
            self.size.text_pad_x()
        };
        let pad_r = if self.trailing_icon.is_some() || self.shortcut.is_some() {
            self.size.icon_pad_x()
        } else {
            self.size.text_pad_x()
        };

        let mut inner_w = 0.0_f32;
        let natural_w = if icon_only {
            h
        } else {
            if let Some(iw) = icon_w {
                inner_w += iw;
                if label_measured.is_some() {
                    inner_w += self.size.icon_gap();
                }
            }
            if let Some((_, m)) = &label_measured {
                inner_w += m.box_rect.width();
            }
            if !sc_shaped_measured.is_empty() {
                let cap_h = kbd_cap_height(h);
                let tracked_w: f32 = sc_shaped_measured
                    .iter()
                    .map(|(_, m)| m.box_rect.width())
                    .sum::<f32>()
                    + KBD_INLINE_GAP * (sc_shaped_measured.len().saturating_sub(1) as f32);
                let sc_total_w = match el.kbd {
                    KbdStyle::Inline => tracked_w,
                    KbdStyle::SingleCap => kbd_cap_width(tracked_w, cap_h),
                    KbdStyle::PerKey => {
                        sc_shaped_measured
                            .iter()
                            .map(|(_, m)| kbd_cap_width(m.box_rect.width(), cap_h))
                            .sum::<f32>()
                            + KBD_CAP_GAP * (sc_shaped_measured.len().saturating_sub(1) as f32)
                    }
                };
                inner_w += Space::S8.pts() + sc_total_w;
            }
            if let Some(tw) = trail_w {
                inner_w += 6.0 + tw;
            }
            (pad_l + inner_w + pad_r).ceil()
        };
        let desired_w = natural_w.max(h);
        let desired_w = self.min_width.map_or(desired_w, |mw| desired_w.max(mw));

        // -------------------------------------------------------------------
        // 2. Input phase (same-frame sensing + keyboard focus + asymmetric anim)
        // -------------------------------------------------------------------
        let interactive = !self.disabled && !self.loading;
        let sense = if interactive { Sense::click() } else { Sense::hover() };
        let (rect, mut resp) = if let Some(slot_r) = slot {
            let r = Rect::from_center_size(slot_r.center(), vec2(slot_r.width().max(1.0), h));
            let resp = ui.interact(r, id, sense);
            (r, resp)
        } else {
            ui.allocate_exact_size(vec2(desired_w, h), sense)
        };

        let mut kb_activated = false;
        if interactive && resp.has_focus() {
            let activate = ui
                .ctx()
                .input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
            if activate {
                kb_activated = true;
                resp.mark_changed();
            }
        }
        let clicked = (resp.clicked() || kb_activated) && interactive;
        if clicked && self.copy_feedback {
            anim.feedback_started = now;
            anim.feedback_until = Some(now + FEEDBACK_SECS);
            ui.ctx().request_repaint();
        }
        if interactive && resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let feedback_frac: Option<f32> = anim.feedback_until.and_then(|until| {
            if now < until {
                let elapsed = (now - anim.feedback_started) as f32;
                let total = (until - anim.feedback_started).max(0.01) as f32;
                Some((elapsed / total).clamp(0.0, 1.0))
            } else {
                None
            }
        });
        if feedback_frac.is_none() && anim.feedback_until.is_some() {
            anim.feedback_until = None;
        }

        let hovered = interactive && (resp.hovered() || self.force_hover);
        let pressed =
            interactive && (resp.is_pointer_button_down_on() || kb_activated || self.force_pressed);
        let target_hover = if hovered || pressed { 1.0 } else { 0.0 };
        let target_lift = if hovered && !pressed { 1.0 } else { 0.0 };
        let target_press = if pressed { 1.0 } else { 0.0 };

        // Closed-form quartic ease-out (`1 - (1 - u)^4`) with asymmetric finite
        // durations: fast departure on hover/press, gradual glide back to rest.
        let dur_attack = el.motion_attack.duration_secs();
        let dur_press = el.motion_attack.press_duration_secs();
        let dur_settle = el.motion_settle.duration_secs();

        let (hover_e, lift_e, press_e) = if self.force_hover || self.force_pressed {
            (
                anim.hover.snap(target_hover, now),
                anim.lift.snap(target_lift, now),
                anim.press.snap(target_press, now),
            )
        } else {
            let hover_dur = if target_hover > anim.hover.value { dur_attack } else { dur_settle };
            let lift_dur = if target_lift > anim.lift.value {
                dur_attack
            } else if pressed {
                dur_press
            } else {
                dur_settle
            };
            let press_dur = if target_press > anim.press.value { dur_press } else { dur_settle };

            let (h_val, moving_h) = anim.hover.step(target_hover, now, hover_dur);
            let (l_val, moving_l) = anim.lift.step(target_lift, now, lift_dur);
            let (p_val, moving_p) = anim.press.step(target_press, now, press_dur);
            if moving_h || moving_l || moving_p {
                ui.ctx().request_repaint();
            }
            (h_val, l_val, p_val)
        };

        if feedback_frac.is_some() || self.loading {
            ui.ctx().request_repaint();
        }
        ui.ctx().data_mut(|d| d.insert_temp(anim_id, anim));

        // -------------------------------------------------------------------
        // 3. Resolve 12-step colors from (Emphasis × Tone × Surface × Elements × State)
        // -------------------------------------------------------------------
        let mut palette = self.resolve_colors(hover_e, press_e);
        if !self.disabled {
            if let Some(col) = self.icon_tint {
                palette.icon = col;
            }
        }

        // -------------------------------------------------------------------
        // 4. Paint phase
        // -------------------------------------------------------------------
        let hover_glow = !self.disabled
            && (self.glow_hero
                || (el.elevation == ElevationStyle::HoverGlow && self.emphasis != Emphasis::Ghost));

        // Physical `z` height model from `glow-button.md`, parameterized by `GlowLift`:
        // rests at `z_rest`, lifts to `z_hover` on hover, drops to `z=0` on press.
        let (z_rest, z_hover) = el.glow_lift.z_heights();
        let z = if hover_glow {
            let unpressed_z = lerp_f32(z_rest, z_hover, lift_e);
            unpressed_z * (1.0 - press_e)
        } else {
            0.0
        };

        let (paint_rect, press_dy) = if hover_glow {
            // Project z height into vertical screen offset relative to resting z
            let y_shift = -(z - z_rest) * 0.85;
            let r = rect.translate(vec2(0.0, y_shift));
            let r = if el.press_feel == PressFeel::MicroScale && press_e > 0.005 {
                r.shrink(0.5 * press_e)
            } else {
                r
            };
            (r, 0.0)
        } else if press_e > 0.005 {
            match el.press_feel {
                PressFeel::ColorOnly => (rect, 0.0),
                PressFeel::Settle => (rect, 0.5 * press_e),
                PressFeel::MicroScale => (rect.shrink(0.75 * press_e), 0.0),
            }
        } else {
            (rect, 0.0)
        };
        let paint_radius = (radius - (rect.height() - paint_rect.height()) * 0.5).max(1.0);

        if hover_glow {
            if z > 0.05 {
                let glow_rgb = self.resolve_glow_hue(hover_e.max(press_e));
                paint_glow_shadow(
                    ui.painter(),
                    paint_rect,
                    paint_radius,
                    z,
                    glow_rgb,
                    self.cs.mode,
                );
            }
        } else {
            let wants_shadow = !self.disabled
                && el.elevation == ElevationStyle::TactileLight
                && palette.fill.a() == 255
                && match self.emphasis {
                    Emphasis::Primary => true,
                    Emphasis::Secondary => self.style.secondary != SecondaryStyle::Outline,
                    Emphasis::Ghost => false,
                };
            if wants_shadow {
                ui.painter().add(
                    tactile_shadow(self.cs.mode, press_e)
                        .as_shape(paint_rect, CornerRadius::same(paint_radius.round() as u8)),
                );
            }
        }

        // Fill: both `glow_hero` and `HoverGlow` Secondary neutral/red-ink buttons
        // render as a flat surface-matched borderless plate floating on the glow
        // shadow (white on white / charcoal on charcoal) so `Button depth -> Hover
        // glow` matches the `Glow lift (z)` model directly; on press (`z=0`), the
        // glow and shadow vanish into silence with no outline.
        let surface_glow_plate = self.glow_hero
            || (hover_glow
                && self.emphasis == Emphasis::Secondary
                && !self.selected
                && (self.tone != Tone::Danger || self.style.danger_rest != DangerRest::Tinted));

        let effective_fill = if surface_glow_plate {
            let base = self.plate_fill.unwrap_or_else(|| match self.ground {
                SurfaceGround::Canvas => self.cs.neutral.app_bg(),
                SurfaceGround::Chrome => self.cs.neutral.subtle_bg(),
                SurfaceGround::Tinted => self.cs.accent().subtle_bg(),
            });
            if self.tone == Tone::Danger && self.style.danger_rest != DangerRest::Tinted {
                let eng = hover_e.max(press_e);
                lerp_color(base, self.cs.scale(Hue::Red).subtle_bg(), eng * 0.65)
            } else {
                base
            }
        } else if hover_glow && palette.fill.a() < 255 {
            let ground_bg = self.plate_fill.unwrap_or_else(|| match self.ground {
                SurfaceGround::Canvas => self.cs.neutral.app_bg(),
                SurfaceGround::Chrome => self.cs.neutral.subtle_bg(),
                SurfaceGround::Tinted => self.cs.accent().app_bg(),
            });
            if palette.fill == Color32::TRANSPARENT {
                ground_bg
            } else {
                lerp_color(ground_bg, palette.fill, hover_e.max(press_e))
            }
        } else {
            palette.fill
        };

        if effective_fill != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(paint_rect, paint_radius, effective_fill);
        }

        if !hover_glow {
            if let Some(bdr) = palette.border {
                ui.painter().rect_stroke(
                    paint_rect,
                    paint_radius,
                    Stroke::new(1.0, bdr),
                    StrokeKind::Inside,
                );
            }
        }

        let show_focus = self.force_focus_ring
            || (interactive && resp.has_focus() && keyboard_focus_visible(ui.ctx()));
        if show_focus {
            el.focus_ring
                .paint(ui.painter(), paint_rect, paint_radius, self.cs);
        }

        let content_cy = paint_rect.center().y + press_dy;
        let content_painter = ui.painter_at(paint_rect);

        if let Some(frac) = feedback_frac {
            let alpha = if frac < 0.14 {
                ease_out(frac / 0.14)
            } else if frac > 0.78 {
                1.0 - ease_out((frac - 0.78) / 0.22)
            } else {
                1.0
            };
            let pop = if frac < 0.16 { 0.85 + 0.15 * ease_out(frac / 0.16) } else { 1.0 };
            let chk_col = palette.label.gamma_multiply(alpha);
            paint_icon_centered(
                &content_painter,
                pos2(paint_rect.center().x, content_cy),
                phosphor::CHECK,
                eff_icon_size * pop,
                el.icon_style,
                chk_col,
            );
        } else if self.loading {
            paint_spinner(
                &content_painter,
                pos2(paint_rect.center().x, content_cy),
                5.5 * icon_scale,
                now,
                palette.label,
            );
        } else if icon_only {
            if let Some(fi) = self.file_icon {
                let variant = match el.folder_icon {
                    FolderIconStyle::Phosphor => None,
                    FolderIconStyle::TwoTone => Some(FileIconVariant::LayeredSvg),
                };
                if let Some(variant) = variant {
                    paint_file_icon(
                        ui,
                        pos2(paint_rect.center().x, content_cy),
                        eff_icon_size + 1.0,
                        fi,
                        variant,
                        el.file_icon_palette,
                        self.cs,
                    );
                } else {
                    paint_icon_centered(
                        &content_painter,
                        pos2(paint_rect.center().x, content_cy),
                        fi.phosphor_glyph(),
                        eff_icon_size,
                        icon_style,
                        if self.disabled {
                            palette.icon
                        } else {
                            fi.phosphor_color(self.cs, el.file_icon_palette)
                        },
                    );
                }
            } else if let Some(glyph) = self.icon {
                paint_icon_centered(
                    &content_painter,
                    pos2(paint_rect.center().x, content_cy),
                    glyph,
                    eff_icon_size,
                    icon_style,
                    palette.icon,
                );
            }
        } else {
            let extra_w = (paint_rect.width() - (pad_l + inner_w + pad_r)).max(0.0);
            let mut x = if self.spread {
                paint_rect.left() + pad_l
            } else {
                paint_rect.left() + pad_l + extra_w * 0.5
            };

            let label_shaped = label_measured.map(|(sh, m)| (sh.with_color(palette.label), m));

            let cap_mid_y = content_cy;
            let text_base_y = label_shaped
                .as_ref()
                .map(|(_, m)| cap_mid_y + m.ascender_h * 0.5)
                .unwrap_or(cap_mid_y + 4.5);

            if let Some(fi) = self.file_icon {
                let variant = match el.folder_icon {
                    FolderIconStyle::Phosphor => None,
                    FolderIconStyle::TwoTone => Some(FileIconVariant::LayeredSvg),
                };
                let sz = eff_icon_size;
                let iw = if let Some(variant) = variant {
                    paint_file_icon(
                        ui,
                        pos2(x + sz * 0.5, cap_mid_y),
                        sz + 1.0,
                        fi,
                        variant,
                        el.file_icon_palette,
                        self.cs,
                    );
                    sz
                } else {
                    paint_icon_left(
                        &content_painter,
                        x,
                        cap_mid_y,
                        fi.phosphor_glyph(),
                        sz,
                        icon_style,
                        if self.disabled {
                            palette.icon
                        } else {
                            fi.phosphor_color(self.cs, el.file_icon_palette)
                        },
                    )
                };
                x += iw + self.size.icon_gap();
            } else if let Some(glyph) = self.icon {
                let iw = paint_icon_left(
                    &content_painter,
                    x,
                    cap_mid_y,
                    glyph,
                    eff_icon_size,
                    icon_style,
                    palette.icon,
                );
                x += iw + self.size.icon_gap();
            }

            if let Some((shaped, m)) = label_shaped {
                let placed = paint_on_baseline(&content_painter, shaped, m, x, text_base_y);
                x = placed.box_rect.right();
            }

            if self.spread {
                x += extra_w;
            }

            if !sc_shaped_measured.is_empty() {
                x += Space::S8.pts();
                let cap_h = kbd_cap_height(h);
                let shaped_tokens: Vec<_> = sc_shaped_measured
                    .into_iter()
                    .map(|(sh, m)| (sh.with_color(palette.kbd_text), m))
                    .collect();

                let cap_radius = match el.corner {
                    CornerStyle::Sharp => 2.5,
                    CornerStyle::Crisp => 3.5,
                    CornerStyle::Soft => 4.5,
                    CornerStyle::Pill => cap_h * 0.5,
                };
                let draw_cap_bdr = self.style.secondary != SecondaryStyle::Plate;
                match el.kbd {
                    KbdStyle::Inline => {
                        for (idx, (sc_shaped, sc_m)) in shaped_tokens.into_iter().enumerate() {
                            if idx > 0 {
                                x += KBD_INLINE_GAP;
                            }
                            let sw = sc_m.box_rect.width();
                            paint_on_baseline(
                                ui.painter(),
                                sc_shaped,
                                sc_m,
                                x,
                                cap_mid_y + sc_m.ascender_h * 0.5 + 0.5,
                            );
                            x += sw;
                        }
                    }
                    KbdStyle::SingleCap => {
                        let tracked_w: f32 = shaped_tokens
                            .iter()
                            .map(|(_, m)| m.box_rect.width())
                            .sum::<f32>()
                            + KBD_INLINE_GAP * (shaped_tokens.len().saturating_sub(1) as f32);
                        let cap_w = kbd_cap_width(tracked_w, cap_h);
                        let cap_r = Rect::from_center_size(
                            pos2(x + cap_w * 0.5, cap_mid_y),
                            vec2(cap_w, cap_h),
                        );
                        ui.painter().rect_filled(cap_r, cap_radius, palette.kbd_bg);
                        if draw_cap_bdr {
                            if let Some(kb_bdr) = palette.kbd_border {
                                ui.painter().rect_stroke(
                                    cap_r,
                                    cap_radius,
                                    Stroke::new(1.0, kb_bdr),
                                    StrokeKind::Inside,
                                );
                            }
                        }
                        let mut gx = cap_r.center().x - tracked_w * 0.5;
                        for (idx, (sc_shaped, sc_m)) in shaped_tokens.into_iter().enumerate() {
                            if idx > 0 {
                                gx += KBD_INLINE_GAP;
                            }
                            let sw = sc_m.box_rect.width();
                            paint_on_baseline(
                                ui.painter(),
                                sc_shaped,
                                sc_m,
                                gx,
                                cap_r.center().y + sc_m.ascender_h * 0.5 + 0.5,
                            );
                            gx += sw;
                        }
                        x += cap_w;
                    }
                    KbdStyle::PerKey => {
                        for (idx, (sc_shaped, sc_m)) in shaped_tokens.into_iter().enumerate() {
                            if idx > 0 {
                                x += KBD_CAP_GAP;
                            }
                            let sw = sc_m.box_rect.width();
                            let cap_w = kbd_cap_width(sw, cap_h);
                            let cap_r = Rect::from_center_size(
                                pos2(x + cap_w * 0.5, cap_mid_y),
                                vec2(cap_w, cap_h),
                            );
                            ui.painter().rect_filled(cap_r, cap_radius, palette.kbd_bg);
                            if draw_cap_bdr {
                                if let Some(kb_bdr) = palette.kbd_border {
                                    ui.painter().rect_stroke(
                                        cap_r,
                                        cap_radius,
                                        Stroke::new(1.0, kb_bdr),
                                        StrokeKind::Inside,
                                    );
                                }
                            }
                            paint_on_baseline(
                                ui.painter(),
                                sc_shaped,
                                sc_m,
                                cap_r.center().x - sw * 0.5,
                                cap_r.center().y + sc_m.ascender_h * 0.5 + 0.5,
                            );
                            x += cap_w;
                        }
                    }
                }
            }

            if let Some(tg_glyph) = self.trailing_icon {
                let tw = trail_w.unwrap_or(12.5);
                let tx = (paint_rect.right() - self.size.icon_pad_x() - tw).max(x + 4.0);
                paint_icon_left(
                    ui.painter(),
                    tx,
                    cap_mid_y,
                    tg_glyph,
                    12.5,
                    el.icon_style,
                    palette.icon,
                );
            }
        }

        resp
    }

    fn resolve_glow_hue(&self, eng: f32) -> Color32 {
        let raw = match self.tone {
            Tone::Danger => {
                if self.emphasis != Emphasis::Primary
                    && self.style.danger_rest == DangerRest::HoverRed
                {
                    lerp_color(self.cs.accent().solid(), self.cs.scale(Hue::Red).solid(), eng)
                } else {
                    self.cs.scale(Hue::Red).solid()
                }
            }
            Tone::Accent | Tone::Neutral => self.cs.accent().solid(),
        };
        // Lift dark text-safe solid steps (e.g. Light-mode forest green) so the
        // emissive light source stays vibrant and clean in both polarities.
        let max_c = raw.r().max(raw.g()).max(raw.b()).max(1) as f32;
        let target_max = 242.0;
        if max_c < target_max {
            let k = target_max / max_c;
            Color32::from_rgb(
                (raw.r() as f32 * k).min(255.0).round() as u8,
                (raw.g() as f32 * k).min(255.0).round() as u8,
                (raw.b() as f32 * k).min(255.0).round() as u8,
            )
        } else {
            raw
        }
    }

    fn resolve_colors(&self, hover_t: f32, press_t: f32) -> ResolvedButtonColors {
        let cs = self.cs;
        let el = self.style.elements;
        let neu = cs.neutral;
        let acc = cs.accent();
        let red = cs.scale(Hue::Red);

        let tone_scale = match self.tone {
            Tone::Neutral => match self.ground {
                SurfaceGround::Tinted => acc,
                SurfaceGround::Canvas | SurfaceGround::Chrome => neu,
            },
            Tone::Accent => acc,
            Tone::Danger => red,
        };

        if self.glow_hero {
            let text = neu.text_high();
            let fill = self.plate_fill.unwrap_or_else(|| match self.ground {
                SurfaceGround::Canvas => neu.app_bg(),
                SurfaceGround::Chrome => neu.subtle_bg(),
                SurfaceGround::Tinted => acc.ui_bg(),
            });
            return ResolvedButtonColors {
                fill,
                border: None,
                label: text,
                icon: text,
                kbd_text: neu.text_low(),
                kbd_bg: neu.ui_bg(),
                kbd_border: Some(neu.border_subtle()),
            };
        }

        if self.disabled {
            let (fill, border, text) = match self.emphasis {
                Emphasis::Primary => (neu.ui_bg(), None, cs.muted_text),
                Emphasis::Secondary => match self.style.secondary {
                    SecondaryStyle::Plate => (neu.subtle_bg(), None, cs.muted_text),
                    SecondaryStyle::Bordered => {
                        (neu.subtle_bg(), Some(neu.border_subtle()), cs.muted_text)
                    }
                    SecondaryStyle::Outline => {
                        (Color32::TRANSPARENT, Some(neu.border_subtle()), cs.muted_text)
                    }
                },
                Emphasis::Ghost => (Color32::TRANSPARENT, None, cs.muted_text),
            };
            return ResolvedButtonColors {
                fill,
                border,
                label: text,
                icon: text,
                kbd_text: text,
                kbd_bg: neu.ui_bg(),
                kbd_border: None,
            };
        }

        // Selected (toggled-on) state on Secondary / Ghost buttons — obeys
        // `DesignElements::selection_surface` & `selection_border`.
        if self.selected && self.emphasis != Emphasis::Primary {
            let sel_scale = match self.tone {
                Tone::Danger => red,
                Tone::Neutral | Tone::Accent => acc,
            };
            let sc = super::chrome::SelectionChrome::resolve(
                cs,
                el,
                self.ground,
                sel_scale,
                hover_t,
                press_t,
            );
            return ResolvedButtonColors {
                fill: sc.fill,
                border: if sc.stroke == Stroke::NONE { None } else { Some(sc.stroke.color) },
                label: sc.text,
                icon: sc.icon,
                kbd_text: sc.meta,
                kbd_bg: sc.kbd_bg,
                kbd_border: sc.kbd_border,
            };
        }

        match self.emphasis {
            Emphasis::Primary => {
                let (rest, hov, act, on_fill) = match self.tone {
                    Tone::Neutral => {
                        let base = tone_scale.text_high();
                        // Near-white buttons (Dark mode Restrained) are much more
                        // sensitive to luminance drops than near-black buttons (Light mode).
                        let (h_amt, p_amt) = match cs.mode {
                            Mode::Dark => (0.12, 0.24),
                            Mode::Light => (0.24, 0.40),
                        };
                        let h_col = lerp_color(base, tone_scale.text_low(), h_amt);
                        let p_col = lerp_color(base, tone_scale.text_low(), p_amt);
                        (base, h_col, p_col, tone_scale.app_bg())
                    }
                    Tone::Accent | Tone::Danger => {
                        let base = tone_scale.solid();
                        let h_col = tone_scale.solid_hover();
                        let p_col = solid_press_fill(
                            base,
                            h_col,
                            tone_scale.border_hover(),
                            tone_scale.text_low(),
                        );
                        (base, h_col, p_col, tone_scale.on_solid)
                    }
                };
                let fill = lerp_color(lerp_color(rest, hov, hover_t), act, press_t);
                ResolvedButtonColors {
                    fill,
                    border: None,
                    label: on_fill,
                    icon: match el.icon_tone {
                        IconTone::Muted => on_fill.gamma_multiply(0.90),
                        IconTone::Matched => on_fill,
                    },
                    kbd_text: on_fill.gamma_multiply(0.68),
                    kbd_bg: lerp_color(fill, on_fill, 0.16),
                    kbd_border: None,
                }
            }
            Emphasis::Secondary => {
                let is_danger = self.tone == Tone::Danger;
                let rest_scale = if is_danger && self.style.danger_rest != DangerRest::Tinted {
                    match self.ground {
                        SurfaceGround::Tinted => acc,
                        SurfaceGround::Canvas | SurfaceGround::Chrome => neu,
                    }
                } else {
                    tone_scale
                };
                let bdr_for = |sc: super::color::Scale12| match el.elevation {
                    ElevationStyle::Tonal => sc.border_subtle(),
                    ElevationStyle::FlatHairline
                    | ElevationStyle::TactileLight
                    | ElevationStyle::HoverGlow => sc.border(),
                };
                let (rest_bg, hov_bg, act_bg, rest_bdr, hov_bdr) = match self.style.secondary {
                    SecondaryStyle::Plate => {
                        let hov = if is_danger && self.style.danger_rest != DangerRest::Tinted {
                            red.ui_bg()
                        } else {
                            tone_scale.ui_bg_hover()
                        };
                        let act = if is_danger && self.style.danger_rest != DangerRest::Tinted {
                            red.ui_bg_hover()
                        } else {
                            tone_scale.ui_bg_active()
                        };
                        (rest_scale.ui_bg(), hov, act, None, None)
                    }
                    SecondaryStyle::Bordered => {
                        let hov = if is_danger && self.style.danger_rest != DangerRest::Tinted {
                            red.ui_bg()
                        } else {
                            tone_scale.ui_bg_hover()
                        };
                        let act = if is_danger && self.style.danger_rest != DangerRest::Tinted {
                            red.ui_bg_hover()
                        } else {
                            tone_scale.ui_bg_active()
                        };
                        (
                            rest_scale.ui_bg(),
                            hov,
                            act,
                            Some(bdr_for(rest_scale)),
                            Some(tone_scale.border_hover()),
                        )
                    }
                    SecondaryStyle::Outline => {
                        let (hov, act) =
                            if is_danger && self.style.danger_rest != DangerRest::Tinted {
                                if cs.mode == Mode::Light {
                                    (red.subtle_bg(), red.ui_bg())
                                } else {
                                    (red.ui_bg(), red.ui_bg_hover())
                                }
                            } else if cs.mode == Mode::Light
                                && self.tone == Tone::Neutral
                                && self.ground == SurfaceGround::Canvas
                            {
                                (tone_scale.subtle_bg(), tone_scale.ui_bg())
                            } else {
                                (tone_scale.ui_bg(), tone_scale.ui_bg_hover())
                            };
                        (
                            Color32::TRANSPARENT,
                            hov,
                            act,
                            Some(rest_scale.border()),
                            Some(tone_scale.border_hover()),
                        )
                    }
                };

                let eng = hover_t.max(press_t);
                let fill = if rest_bg == Color32::TRANSPARENT {
                    if eng <= 0.001 {
                        Color32::TRANSPARENT
                    } else {
                        lerp_color(hov_bg, act_bg, press_t).gamma_multiply(eng)
                    }
                } else {
                    lerp_color(lerp_color(rest_bg, hov_bg, hover_t), act_bg, press_t)
                };
                let border = match (rest_bdr, hov_bdr) {
                    (Some(rb), Some(hb)) => Some(lerp_color(rb, hb, eng)),
                    _ => None,
                };
                let (label, icon) = if is_danger {
                    match self.style.danger_rest {
                        DangerRest::Tinted => {
                            let lbl = red.text_high();
                            let ic = match el.icon_tone {
                                IconTone::Muted => lerp_color(red.text_low(), lbl, eng),
                                IconTone::Matched => lbl,
                            };
                            (lbl, ic)
                        }
                        DangerRest::RedInk => {
                            let lbl = lerp_color(
                                red.text_low(),
                                red.text_high(),
                                (hover_t * 0.5).max(press_t),
                            );
                            (lbl, lbl)
                        }
                        DangerRest::HoverRed => {
                            let rest_lbl = rest_scale.text_high();
                            let hov_lbl = lerp_color(red.text_low(), red.text_high(), press_t);
                            let lbl = lerp_color(rest_lbl, hov_lbl, eng);
                            let rest_ic = match el.icon_tone {
                                IconTone::Muted => rest_scale.text_low(),
                                IconTone::Matched => rest_lbl,
                            };
                            let ic = lerp_color(rest_ic, hov_lbl, eng);
                            (lbl, ic)
                        }
                    }
                } else {
                    let lbl = tone_scale.text_high();
                    let ic = match el.icon_tone {
                        IconTone::Muted => lerp_color(tone_scale.text_low(), lbl, eng),
                        IconTone::Matched => lbl,
                    };
                    (lbl, ic)
                };
                let kbd_scale = rest_scale;
                ResolvedButtonColors {
                    fill,
                    border,
                    label,
                    icon,
                    kbd_text: kbd_scale.text_low(),
                    kbd_bg: kbd_scale.ui_bg_active(),
                    kbd_border: Some(kbd_scale.border_subtle()),
                }
            }
            Emphasis::Ghost => {
                let is_danger = self.tone == Tone::Danger;
                let hov_bg = match self.ground {
                    SurfaceGround::Chrome => tone_scale.ui_bg_hover(),
                    SurfaceGround::Canvas | SurfaceGround::Tinted => tone_scale.ui_bg(),
                };
                let act_bg = match self.ground {
                    SurfaceGround::Chrome => tone_scale.ui_bg_active(),
                    SurfaceGround::Canvas | SurfaceGround::Tinted => tone_scale.ui_bg_hover(),
                };
                let eng = hover_t.max(press_t);
                let fill = if eng <= 0.001 {
                    Color32::TRANSPARENT
                } else {
                    lerp_color(hov_bg, act_bg, press_t).gamma_multiply(eng)
                };
                let (label, icon) = if is_danger {
                    match self.style.danger_rest {
                        DangerRest::Tinted | DangerRest::RedInk => {
                            let rest_lbl = match self.style.ghost_rest {
                                GhostRest::Muted => red.text_low(),
                                GhostRest::Primary => {
                                    lerp_color(red.text_low(), red.text_high(), 0.25)
                                }
                            };
                            let lbl = lerp_color(rest_lbl, red.text_high(), eng);
                            (lbl, lbl)
                        }
                        DangerRest::HoverRed => {
                            let base_scale = match self.ground {
                                SurfaceGround::Tinted => acc,
                                SurfaceGround::Canvas | SurfaceGround::Chrome => neu,
                            };
                            let rest_lbl = match self.style.ghost_rest {
                                GhostRest::Muted => base_scale.text_low(),
                                GhostRest::Primary => base_scale.text_high(),
                            };
                            let rest_ic = match (self.style.ghost_rest, el.icon_tone) {
                                (GhostRest::Primary, IconTone::Matched) => base_scale.text_high(),
                                _ => base_scale.text_low(),
                            };
                            let target_red = lerp_color(red.text_low(), red.text_high(), press_t);
                            (
                                lerp_color(rest_lbl, target_red, eng),
                                lerp_color(rest_ic, target_red, eng),
                            )
                        }
                    }
                } else {
                    match self.style.ghost_rest {
                        GhostRest::Muted => {
                            let lbl =
                                lerp_color(tone_scale.text_low(), tone_scale.text_high(), eng);
                            (lbl, lbl)
                        }
                        GhostRest::Primary => {
                            let lbl = tone_scale.text_high();
                            let ic = match el.icon_tone {
                                IconTone::Muted => lerp_color(tone_scale.text_low(), lbl, eng),
                                IconTone::Matched => lbl,
                            };
                            (lbl, ic)
                        }
                    }
                };
                ResolvedButtonColors {
                    fill,
                    border: None,
                    label,
                    icon,
                    kbd_text: cs.muted_text,
                    kbd_bg: tone_scale.ui_bg(),
                    kbd_border: Some(tone_scale.border_subtle()),
                }
            }
        }
    }
}

pub(crate) struct ResolvedButtonColors {
    pub(crate) fill: Color32,
    pub(crate) border: Option<Color32>,
    pub(crate) label: Color32,
    pub(crate) icon: Color32,
    pub(crate) kbd_text: Color32,
    pub(crate) kbd_bg: Color32,
    pub(crate) kbd_border: Option<Color32>,
}

/// Resolve the exact colors a [`Button`] of `emphasis` × `tone` paints with, so
/// sibling controls (select triggers, steppers, switches, menu rows) share one
/// source of truth for Primary / Secondary / Ghost chrome instead of re-deriving it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn button_chrome(
    cs: &ColorSystem, style: ButtonStyle, emphasis: Emphasis, tone: Tone, ground: SurfaceGround,
    selected: bool, disabled: bool, hover_t: f32, press_t: f32,
) -> ResolvedButtonColors {
    Button::new(cs, emphasis)
        .style(style)
        .tone(tone)
        .ground(ground)
        .selected(selected)
        .disabled(disabled)
        .resolve_colors(hover_t, press_t)
}

/// 1pt contact lift under opaque controls when `ElevationStyle::TactileLight`
/// is active; flattens as the control is pressed.
pub(crate) fn tactile_shadow(mode: Mode, press_t: f32) -> Shadow {
    let alpha = match mode {
        Mode::Light => lerp_f32(18.0, 8.0, press_t).round() as u8,
        Mode::Dark => lerp_f32(64.0, 28.0, press_t).round() as u8,
    };
    Shadow {
        offset: [0, if press_t > 0.5 { 0 } else { 1 }],
        blur: if press_t > 0.5 { 1 } else { 2 },
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
    }
}

/// Render Travis's Glow-Shadow lighting stack (`glow-button.md`):
///
/// 1. Full-width soft ambient shadow (shifted down with `z`), giving the flat
///    borderless button its lifted silhouette on left/right edges while staying
///    restrained above the top edge.
/// 2. Centered elliptical luminous **Glow** field (height reaching `~2×` button
///    height at `z=5`) with smooth Gaussian falloff so the accent hue blooms
///    cleanly above and below the center without muddying the top edge.
/// 3. Centered circular **White-Hot Core** blended with true hardware
///    `plus-lighter` additive premultiplied alpha
///    (`Color32::from_rgba_premultiplied(r, g, b, 0)`): in Dark mode it creates
///    the incandescent core peeking above/below center; in Light mode it
///    brightens only the darkened shadow beneath the button and clamps cleanly
///    to pure white outside it.
pub fn paint_glow_shadow(
    painter: &egui::Painter, rect: Rect, radius: f32, z: f32, hue: Color32, mode: Mode,
) {
    // Map z in [0, 5] cleanly across Subtle (1.5→3), Balanced (2→3.5), and Classic (3→5).
    let s = (z / 5.0).clamp(0.0, 1.0);
    let s_gain = s;
    let intensity = 1.0_f32;

    // 1. Soft full-width ambient shadow framing the flat borderless plate
    let (sh_alpha, sh_dy, sh_blur) = match mode {
        Mode::Light => (
            (36.0 * (0.25 + 0.75 * s_gain) * intensity).round() as u8,
            (z * 0.95).round() as i8,
            (z * 2.6).round().max(1.0) as u8,
        ),
        Mode::Dark => (
            (168.0 * (0.35 + 0.65 * s_gain) * intensity).round() as u8,
            (z * 0.85).round() as i8,
            (z * 2.6).round().max(1.0) as u8,
        ),
    };
    if sh_alpha > 0 {
        let sh = Shadow {
            offset: [0, sh_dy],
            blur: sh_blur,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, sh_alpha),
        };
        painter.add(sh.as_shape(rect, CornerRadius::same(radius.round() as u8)));
    }

    // 2. Centered elliptical luminous Glow field (restrained, strictly proportional to z)
    let center = pos2(rect.center().x, rect.center().y + z * 0.70);
    let rx = (rect.width() * (0.28 + 0.14 * s)).min(rect.width() * 0.48);
    let ry = rect.height() * (0.44 + 0.44 * s);

    let (glow_col, peak_a) = match mode {
        Mode::Light => {
            (lerp_color(hue, Color32::WHITE, 0.14), 116.0 * (0.28 + 0.72 * s_gain) * intensity)
        }
        Mode::Dark => (hue, 152.0 * (0.32 + 0.68 * s_gain) * intensity),
    };
    let gstop = |w: f32| -> Color32 {
        let a = (peak_a * w).clamp(0.0, 255.0).round() as u8;
        Color32::from_rgba_unmultiplied(glow_col.r(), glow_col.g(), glow_col.b(), a)
    };
    paint_radial_ellipse(
        painter,
        center,
        rx,
        ry,
        &[
            (0.00, gstop(1.00)),
            (0.32, gstop(0.84)),
            (0.56, gstop(0.46)),
            (0.78, gstop(0.16)),
            (1.00, Color32::TRANSPARENT),
        ],
    );

    // 3. White-hot Core blended with hardware `plus-lighter` additive premultiplied alpha
    let core_center = pos2(rect.center().x, rect.center().y + z * 0.35);
    let core_rx = (rect.height() * (0.44 + 0.38 * s)).min(rect.width() * 0.34);
    let core_ry = rect.height() * (0.40 + 0.34 * s);

    // Premultiplied `(r, g, b, 0)` executes exact `dst + src` (`plus-lighter`) in egui-wgpu!
    let add_white = |strength: f32| -> Color32 {
        let w = (255.0 * strength.clamp(0.0, 1.0)).round() as u8;
        Color32::from_rgba_premultiplied(w, w, w, 0)
    };
    let add_tint = |strength: f32| -> Color32 {
        let t = lerp_color(hue, Color32::WHITE, 0.62);
        let k = strength.clamp(0.0, 1.0);
        Color32::from_rgba_premultiplied(
            (t.r() as f32 * k).round() as u8,
            (t.g() as f32 * k).round() as u8,
            (t.b() as f32 * k).round() as u8,
            0,
        )
    };

    let core_peak = match mode {
        Mode::Light => 0.44 * (0.35 + 0.65 * s_gain) * intensity,
        Mode::Dark => 0.62 * (0.40 + 0.60 * s_gain) * intensity,
    };
    paint_radial_ellipse(
        painter,
        core_center,
        core_rx,
        core_ry,
        &[
            (0.00, add_white(core_peak)),
            (0.36, add_tint(core_peak * 0.72)),
            (0.66, add_tint(core_peak * 0.28)),
            (0.86, add_tint(core_peak * 0.08)),
            (1.00, Color32::from_rgba_premultiplied(0, 0, 0, 0)),
        ],
    );
}

/// GPU-rasterized smooth elliptical radial gradient mesh.
fn paint_radial_ellipse(
    painter: &egui::Painter, center: egui::Pos2, rx: f32, ry: f32, stops: &[(f32, Color32)],
) {
    if rx <= 0.5 || ry <= 0.5 || stops.len() < 2 {
        return;
    }
    const SEGS: usize = 48;
    const RINGS: usize = 12;

    let sample_stop = |t: f32| -> Color32 {
        let t = t.clamp(0.0, 1.0);
        for w in stops.windows(2) {
            let (t0, c0) = w[0];
            let (t1, c1) = w[1];
            if t <= t1 {
                let u = if (t1 - t0).abs() > 1e-5 {
                    ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                // Smoothstep within stop for buttery optical falloff
                let u = u * u * (3.0 - 2.0 * u);
                // Direct premultiplied RGBA channel lerp (preserves `a == 0` additive colors!)
                let r = lerp_f32(c0.r() as f32, c1.r() as f32, u).round() as u8;
                let g = lerp_f32(c0.g() as f32, c1.g() as f32, u).round() as u8;
                let b = lerp_f32(c0.b() as f32, c1.b() as f32, u).round() as u8;
                let a = lerp_f32(c0.a() as f32, c1.a() as f32, u).round() as u8;
                return Color32::from_rgba_premultiplied(r, g, b, a);
            }
        }
        stops.last().unwrap().1
    };

    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, sample_stop(0.0));

    for ring in 1..=RINGS {
        let t = ring as f32 / RINGS as f32;
        let col = sample_stop(t);
        for seg in 0..SEGS {
            let angle = (seg as f32 / SEGS as f32) * TAU;
            let p = pos2(center.x + rx * t * angle.cos(), center.y + ry * t * angle.sin());
            mesh.colored_vertex(p, col);
        }
    }

    // Center fan (ring 0 -> ring 1)
    for seg in 0..SEGS {
        let a = 1 + seg as u32;
        let b = 1 + ((seg + 1) % SEGS) as u32;
        mesh.add_triangle(0, a, b);
    }

    // Outer quads (ring r -> ring r+1)
    for ring in 1..RINGS {
        let base0 = 1 + ((ring - 1) * SEGS) as u32;
        let base1 = 1 + (ring * SEGS) as u32;
        for seg in 0..SEGS {
            let next = (seg + 1) % SEGS;
            let i00 = base0 + seg as u32;
            let i01 = base0 + next as u32;
            let i10 = base1 + seg as u32;
            let i11 = base1 + next as u32;
            mesh.add_triangle(i00, i10, i11);
            mesh.add_triangle(i00, i11, i01);
        }
    }

    painter.add(egui::Shape::mesh(mesh));
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

pub(crate) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// Press fill for solid Step-9 buttons: bright/white solids (Dark `Ink`, Light
/// `Yellow`) step subtly past hover instead of plunging toward dark gray.
pub(crate) fn solid_press_fill(
    base: Color32, hov: Color32, border_hover: Color32, _text_low: Color32,
) -> Color32 {
    let lum = (0.299 * base.r() as f32 + 0.587 * base.g() as f32 + 0.114 * base.b() as f32) / 255.0;
    if lum >= 0.78 {
        lerp_color(hov, border_hover, 0.16)
    } else {
        lerp_color(base, border_hover, 0.35)
    }
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

fn paint_spinner(
    painter: &egui::Painter, center: egui::Pos2, radius: f32, now: f64, color: Color32,
) {
    let start = (now as f32 * 5.2) % TAU;
    let sweep = TAU * 0.68;
    let segments = 16;
    let pts: Vec<egui::Pos2> = (0..=segments)
        .map(|i| {
            let a = start + sweep * (i as f32 / segments as f32);
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(1.75, color)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_form_channel_eases_out_both_ways_and_reverses_continuously() {
        let mut ch = AnimChannel::default();

        // Engage 0 -> 1 over 100ms
        let (v0, m0) = ch.step(1.0, 1.000, 0.100);
        assert!(m0);
        assert!((v0 - 0.0).abs() < 1e-5);

        // At 20% elapsed, quartic ease-out `1 - 0.8^4 = 0.5904` (fast start)
        let (v20, m20) = ch.step(1.0, 1.020, 0.100);
        assert!(m20);
        assert!((v20 - 0.5904).abs() < 1e-3);

        // Exact finish at 100ms with no asymptotic tail
        let (v100, m100) = ch.step(1.0, 1.100, 0.100);
        assert!(!m100);
        assert_eq!(v100, 1.0);

        // Release 1 -> 0 over 300ms: ALSO eases out (fast initial drop, gradual landing)
        let (r0, mr0) = ch.step(0.0, 2.000, 0.300);
        assert!(mr0);
        assert_eq!(r0, 1.0);

        let (r20, mr20) = ch.step(0.0, 2.060, 0.300);
        assert!(mr20);
        assert!((r20 - (1.0 - 0.5904)).abs() < 1e-3);

        // Mid-flight reversal back to 1.0 starts continuously from `r20` (no jump)
        let (rev0, mrev) = ch.step(1.0, 2.060, 0.100);
        assert!(mrev);
        assert!((rev0 - r20).abs() < 1e-5);

        // Exact finish after scaled reversal duration
        let (rev_end, mrev_end) = ch.step(1.0, 2.200, 0.100);
        assert!(!mrev_end);
        assert_eq!(rev_end, 1.0);
    }

    #[test]
    fn show_in_clamps_tight_slot_without_overflow() {
        let ctx = egui::Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let cs = ColorSystem::derive(super::super::color::ThemeSeed::mnemonic(), Mode::Dark);

        let tight = Rect::from_min_size(pos2(10.0, 10.0), vec2(22.0, 22.0));
        let btn_h = ButtonSize::Compact.height();
        let standard = Rect::from_min_size(pos2(40.0, 10.0), vec2(btn_h, btn_h));
        let mut r_tight = Rect::NOTHING;
        let mut r_std = Rect::NOTHING;

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            r_tight = Button::icon_only(&cs, Emphasis::Ghost, phosphor::PUSH_PIN)
                .size(ButtonSize::Compact)
                .show_in(ui, tight)
                .rect;
            r_std = Button::icon_only(&cs, Emphasis::Ghost, phosphor::DOTS_THREE)
                .size(ButtonSize::Compact)
                .show_in(ui, standard)
                .rect;
        });
        out.textures_delta.clear();

        assert!(tight.contains_rect(r_tight), "tight={tight:?} r_tight={r_tight:?}");
        assert_eq!(r_tight.height(), 22.0);
        assert_eq!(r_std, standard);
    }

    #[test]
    fn shortcut_tokens_keeps_named_keys_and_splits_chords() {
        assert_eq!(shortcut_tokens("Esc"), vec!["Esc"]);
        assert_eq!(shortcut_tokens("Ctrl+K"), vec!["Ctrl", "K"]);
        assert_eq!(shortcut_tokens("⌘K"), vec!["⌘", "K"]);
        assert_eq!(shortcut_tokens("⌘ ⇧ P"), vec!["⌘", "⇧", "P"]);
    }
}
