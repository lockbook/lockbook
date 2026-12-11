//! Cross-component fundamental design elements shared across every control and
//! surface in Lockbook Desktop (`Button`, `Picker`, `Input`, `Sidebar`,
//! `FileRow`, dialogs, and menus).
//!
//! Captures the six foundational craft axes that surfaced during component
//! design:
//! 1. **Iconography** — Phosphor weight/style (`Thin`..`Duotone`), active-state
//!    icon morph (`Same` / `Fill` / `Duotone`), and resting icon ink contrast.
//! 2. **Selection & Quiet Toggles** — surface fill and border treatment when a
//!    quiet control, toggle, or row is active/selected.
//! 3. **Geometry & Corners** — 4pt-locked radius scale for controls and
//!    concentric surfaces.
//! 4. **Borders & Elevation** — hairline vs. tactile light-mode lift vs. tonal
//!    depth separation.
//! 5. **Shortcuts & Keyboard Focus** — chord formatting (`Inline`, `SingleCap`,
//!    `PerKey`) and keyboard-only `Accent 8` focus ring style.
//! 6. **Motion & Press Feel** — hover timing curve and physical press feedback.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{
    Color32, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect, Stroke,
    StrokeKind, pos2,
};

use super::color::ColorSystem;

static WEIGHTS_LOADED: AtomicBool = AtomicBool::new(false);
static DUOTONE_LOADED: AtomicBool = AtomicBool::new(false);

const BUNDLED_PHOSPHOR_DUOTONE: &[u8] =
    include_bytes!("../../../assets/fonts/Phosphor-Duotone.ttf");

const PHOSPHOR_THIN: &str = "phosphor-thin";
const PHOSPHOR_LIGHT: &str = "phosphor-light";
const PHOSPHOR_REGULAR: &str = "phosphor";
const PHOSPHOR_BOLD: &str = "phosphor-bold";
const PHOSPHOR_FILL: &str = "phosphor-fill";
const PHOSPHOR_DUOTONE: &str = "phosphor-duotone";

/// Register Phosphor 2.1 icon weight fonts at startup (before the UI loop).
///
/// `Duotone` (`"phosphor-duotone"`) is bundled unconditionally inside
/// `clients/desktop` so active-state Duotone icon morphs always work (including
/// fresh vaults and headless tests), while still honoring a disk override if
/// `{data_dir}/egui/phosphor/Phosphor-Duotone.ttf` exists. Optional `Thin`,
/// `Light`, `Bold`, and `Fill` weights load from `{data_dir}/egui/phosphor/`
/// when present and fall back seamlessly to the bundled `Regular` face.
pub fn register_phosphor_weights(fonts: &mut FontDefinitions) {
    let dir = crate::util::data_dir()
        .ok()
        .map(|d| PathBuf::from(d).join("egui").join("phosphor"));
    register_phosphor_weights_from(fonts, dir.as_deref());
}

fn register_phosphor_weights_from(fonts: &mut FontDefinitions, dir: Option<&Path>) {
    let optional_specs = [
        (PHOSPHOR_THIN, "Phosphor-Thin.ttf"),
        (PHOSPHOR_LIGHT, "Phosphor-Light.ttf"),
        (PHOSPHOR_BOLD, "Phosphor-Bold.ttf"),
        (PHOSPHOR_FILL, "Phosphor-Fill.ttf"),
    ];

    let mut loaded_any = false;
    for (family_name, filename) in optional_specs {
        let bytes = dir.and_then(|d| std::fs::read(d.join(filename)).ok());
        if let Some(bytes) = bytes {
            fonts
                .font_data
                .insert(family_name.to_owned(), FontData::from_owned(bytes).into());
            fonts.families.insert(
                FontFamily::Name(Arc::from(family_name)),
                vec![family_name.to_owned(), PHOSPHOR_REGULAR.to_owned()],
            );
            loaded_any = true;
        } else {
            fonts.families.insert(
                FontFamily::Name(Arc::from(family_name)),
                vec![PHOSPHOR_REGULAR.to_owned()],
            );
        }
    }

    // Always register `PHOSPHOR_DUOTONE`: allow a disk override if present, else
    // use the MIT-licensed Phosphor 2.1 Duotone font bundled with the binary.
    let duotone_data = dir
        .and_then(|d| std::fs::read(d.join("Phosphor-Duotone.ttf")).ok())
        .map(FontData::from_owned)
        .unwrap_or_else(|| FontData::from_static(BUNDLED_PHOSPHOR_DUOTONE));
    fonts
        .font_data
        .insert(PHOSPHOR_DUOTONE.to_owned(), duotone_data.into());
    fonts.families.insert(
        FontFamily::Name(Arc::from(PHOSPHOR_DUOTONE)),
        vec![PHOSPHOR_DUOTONE.to_owned(), PHOSPHOR_REGULAR.to_owned()],
    );

    WEIGHTS_LOADED.store(loaded_any, Ordering::Relaxed);
    DUOTONE_LOADED.store(true, Ordering::Relaxed);
}

/// Returns `true` if the additional Phosphor weight TTFs were loaded at startup.
pub fn phosphor_weights_loaded() -> bool {
    WEIGHTS_LOADED.load(Ordering::Relaxed)
}

/// Returns `true` specifically if `Phosphor-Duotone.ttf` was loaded at startup.
pub fn phosphor_duotone_loaded() -> bool {
    DUOTONE_LOADED.load(Ordering::Relaxed)
}

/// Phosphor 2.1 icon weight / visual style.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum IconStyle {
    Thin,
    Light,
    #[default]
    Regular,
    Bold,
    Fill,
    Duotone,
}

impl IconStyle {
    pub const ALL: [Self; 6] =
        [Self::Thin, Self::Light, Self::Regular, Self::Bold, Self::Fill, Self::Duotone];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Thin => "Thin",
            Self::Light => "Light",
            Self::Regular => "Regular",
            Self::Bold => "Bold",
            Self::Fill => "Fill",
            Self::Duotone => "Duotone",
        }
    }

    pub fn font_id(self, size: f32) -> FontId {
        let fam = match self {
            Self::Thin => PHOSPHOR_THIN,
            Self::Light => PHOSPHOR_LIGHT,
            Self::Regular => PHOSPHOR_REGULAR,
            Self::Bold => PHOSPHOR_BOLD,
            Self::Fill => PHOSPHOR_FILL,
            Self::Duotone => PHOSPHOR_DUOTONE,
        };
        FontId::new(size, FontFamily::Name(Arc::from(fam)))
    }
}

/// How an icon morphs when its control or nav row is active / toggled on.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum IconActiveStyle {
    /// Keep the resting icon weight/style.
    Same,
    /// Switch to solid `Fill` when active (Apple SF Symbols / Things style).
    Fill,
    /// Switch to two-layer `Duotone` wash when active.
    #[default]
    Duotone,
}

impl IconActiveStyle {
    pub const fn resolve(self, base: IconStyle, active: bool) -> IconStyle {
        if !active {
            return base;
        }
        match self {
            Self::Same => base,
            Self::Fill => IconStyle::Fill,
            Self::Duotone => IconStyle::Duotone,
        }
    }
}

/// Resting contrast of icons relative to adjacent label ink inside neutral controls.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum IconTone {
    /// Step 11 icon paired with Step 12 label — reduces icon visual heaviness.
    #[default]
    Muted,
    /// Step 12 icon matching label ink — sharper, uniform contrast.
    Matched,
}

/// Visual style for vault object / file-type icons across nav rows and file lists.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FolderIconStyle {
    /// Standard Phosphor 2.1 monochrome / duotone glyphs.
    Phosphor,
    /// Multi-layer 24×24 SVG with paper borders, creases, and full semantic palette.
    #[default]
    #[serde(alias = "MiniTwoLayer")]
    TwoTone,
}

/// Color assignment across vault file-type icons.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FileIconPalette {
    /// Draw every file-type icon in the active theme's `Accent` hue scale.
    Accent,
    /// Assign each file type its own semantic hue (Folder: Accent, Note: Neutral,
    /// Drawing: Magenta, Image: Green, PDF: Red, Code: Blue).
    #[default]
    PerType,
}

/// Background fill treatment for active / selected quiet controls and toggles.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SelectionSurface {
    /// Accent Step 3 soft wash + Accent Step 12 ink.
    #[default]
    AccentTint,
    /// Neutral Step 4 surface + Neutral Step 12 ink — calm monochrome.
    NeutralStep,
    /// Vivid Accent Step 9 solid + `on_solid` ink — punchy, high-salience.
    AccentSolid,
}

/// Resting border treatment for active / selected quiet toggles and controls.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SelectionBorder {
    /// No resting border — quiet wash only.
    None,
    /// Whisper Step 6 hairline.
    #[default]
    Subtle,
    /// Crisp Step 7 boundary.
    Crisp,
}

/// System-wide corner radius ramp on the 4pt grid.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum CornerStyle {
    /// 4pt default · 3pt compact · 6pt surfaces — sharp editorial craft.
    Sharp,
    /// 6pt default · 5pt compact · 8pt surfaces — classic native desktop.
    #[default]
    Crisp,
    /// 8pt default · 6pt compact · 12pt surfaces — softer modern touch.
    Soft,
    /// Full capsule controls (`height / 2`) · 12pt surfaces.
    Pill,
}

impl CornerStyle {
    pub fn control_radius(self, height: f32) -> f32 {
        match self {
            Self::Sharp => {
                if height <= 30.0 {
                    3.0
                } else if height >= 38.0 {
                    5.0
                } else {
                    4.0
                }
            }
            Self::Crisp => {
                if height <= 30.0 {
                    5.0
                } else if height >= 38.0 {
                    8.0
                } else {
                    6.0
                }
            }
            Self::Soft => {
                if height <= 30.0 {
                    6.0
                } else if height >= 38.0 {
                    10.0
                } else {
                    8.0
                }
            }
            Self::Pill => height * 0.5,
        }
    }

    /// Concentric outer surface radius paired with control radius.
    pub const fn surface_radius(self) -> f32 {
        match self {
            Self::Sharp => 6.0,
            Self::Crisp => 8.0,
            Self::Soft | Self::Pill => 12.0,
        }
    }
}

/// How interactive controls sit in light and cast shadows on hover/press.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ElevationStyle {
    /// Crisp 1pt hairlines, zero drop shadows in either polarity.
    FlatHairline,
    /// 1pt hairlines + crisp 1px contact lift shadow in Light mode.
    #[default]
    TactileLight,
    /// Quiet surface stepping (Step 1 → 2 → 3) with minimal borders and no shadows.
    Tonal,
    /// Hover lift: rises smoothly on hover while a wide hue-tinted underglow
    /// blooms into the stretched shadow (even on white); depresses flush on
    /// click until the shadow disappears completely.
    HoverGlow,
}

/// Resting border edge for cards, panels, and grouped chrome surfaces.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SurfaceBorder {
    /// Borderless — surfaces separate by tone, shadow, and/or top light alone.
    None,
    /// Crisp 1pt Step 6 hairline edge.
    #[default]
    Hairline,
}

/// Drop shadow depth for elevated cards, panels, and popovers.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SurfaceShadow {
    /// Flat — no surface drop shadow.
    #[default]
    None,
    /// Tight 1–2pt grounded contact shadow.
    Contact,
    /// Soft wider ambient elevation shadow (pairs cleanly with Borderless on Light).
    Ambient,
}

/// Orthogonal surface-distinction recipe (border × shadow).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(default)]
pub struct SurfaceStyle {
    pub border: SurfaceBorder,
    pub shadow: SurfaceShadow,
}

impl SurfaceStyle {
    pub const fn default_dark() -> Self {
        Self { border: SurfaceBorder::Hairline, shadow: SurfaceShadow::None }
    }

    pub const fn default_light() -> Self {
        Self { border: SurfaceBorder::None, shadow: SurfaceShadow::Ambient }
    }

    pub fn stroke(self, border_color: Color32) -> Stroke {
        match self.border {
            SurfaceBorder::None => Stroke::NONE,
            SurfaceBorder::Hairline => Stroke::new(1.0, border_color),
        }
    }

    pub fn shadow(self, cs: &ColorSystem) -> egui::Shadow {
        use workspace_rs::theme::palette_v2::Mode;
        match self.shadow {
            SurfaceShadow::None => egui::Shadow::NONE,
            SurfaceShadow::Contact => match cs.mode {
                Mode::Light => egui::Shadow {
                    offset: [0, 1],
                    blur: 4,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 24),
                },
                Mode::Dark => egui::Shadow {
                    offset: [0, 2],
                    blur: 6,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 68),
                },
            },
            SurfaceShadow::Ambient => match cs.mode {
                Mode::Light => egui::Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 20),
                },
                Mode::Dark => egui::Shadow {
                    offset: [0, 6],
                    blur: 18,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 108),
                },
            },
        }
    }

    /// Build a composite shadow `Shape` — in Light mode `Ambient` pairs a tight
    /// contact skirt with the wider ambient cushion so pure-white borderless
    /// cards stay crisply defined against a pure-white canvas.
    pub fn shadow_shape(self, rect: egui::Rect, radius: f32, cs: &ColorSystem) -> egui::Shape {
        use workspace_rs::theme::palette_v2::Mode;
        let sh = self.shadow(cs);
        if sh == egui::Shadow::NONE {
            return egui::Shape::Noop;
        }
        let cr = egui::CornerRadius::same(radius.round() as u8);
        if self.shadow == SurfaceShadow::Ambient && cs.mode == Mode::Light {
            let contact = egui::Shadow {
                offset: [0, 1],
                blur: 3,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 18),
            };
            egui::Shape::Vec(vec![
                egui::Shape::from(contact.as_shape(rect, cr)),
                egui::Shape::from(sh.as_shape(rect, cr)),
            ])
        } else {
            egui::Shape::from(sh.as_shape(rect, cr))
        }
    }

    /// Paint the surface shadow onto `painter`.
    pub fn paint_shadow(
        self, painter: &egui::Painter, rect: egui::Rect, radius: f32, cs: &ColorSystem,
    ) {
        let shape = self.shadow_shape(rect, radius, cs);
        if !matches!(shape, egui::Shape::Noop) {
            painter.add(shape);
        }
    }

    /// Mode-asymmetric elevated surface fill:
    /// - Light mode: pure white (`app_bg`) whenever a shadow or hairline defines
    ///   the card edge; falls back to `subtle_bg` when borderless and shadowless.
    /// - Dark mode: lighter elevated step (`subtle_bg`) over the darker canvas.
    pub fn card_fill(self, cs: &ColorSystem) -> Color32 {
        use workspace_rs::theme::palette_v2::Mode;
        match cs.mode {
            Mode::Light => {
                if self.shadow != SurfaceShadow::None || self.border == SurfaceBorder::Hairline {
                    cs.neutral.app_bg()
                } else {
                    cs.neutral.subtle_bg()
                }
            }
            Mode::Dark => cs.neutral.subtle_bg(),
        }
    }

    pub fn card_hover_fill(self, cs: &ColorSystem) -> Color32 {
        use workspace_rs::theme::palette_v2::Mode;
        match cs.mode {
            Mode::Light => {
                if self.card_fill(cs) == cs.neutral.app_bg() {
                    cs.neutral.subtle_bg()
                } else {
                    cs.neutral.ui_bg()
                }
            }
            Mode::Dark => cs.neutral.ui_bg(),
        }
    }

    /// Floating overlays (menus, popovers, selection bubbles) sit one tier above
    /// cards: they always cast the `Ambient` shadow, whatever the card recipe.
    pub fn overlay_shadow_shape(
        self, rect: egui::Rect, radius: f32, cs: &ColorSystem,
    ) -> egui::Shape {
        Self { shadow: SurfaceShadow::Ambient, ..self }.shadow_shape(rect, radius, cs)
    }

    /// Build an `egui::Frame` combining the active border and shadow rules.
    pub fn frame(
        self, cs: &ColorSystem, fill: Color32, border_color: Color32, radius: f32, pad: f32,
    ) -> egui::Frame {
        egui::Frame::new()
            .fill(fill)
            .stroke(self.stroke(border_color))
            .shadow(self.shadow(cs))
            .corner_radius(radius)
            .inner_margin(egui::Margin::same(pad as i8))
    }
}

/// Edge stroke rule for floating overlays (toasts, tooltips, popovers, menus,
/// and modal sheets) across the app.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum OverlayBorder {
    /// Follow the active card `SurfaceBorder` rule from Elements without a hidden override.
    #[default]
    MatchSurface,
    /// Always outline floating layers with a 1pt hairline, even when cards are borderless.
    Hairline,
    /// Pure elevation and shadow separation — no border on any floating overlay.
    None,
}

impl OverlayBorder {
    pub const ALL: [Self; 3] = [Self::MatchSurface, Self::Hairline, Self::None];

    pub const fn label(self) -> &'static str {
        match self {
            Self::MatchSurface => "Match cards",
            Self::Hairline => "Hairline",
            Self::None => "None",
        }
    }

    /// Resolve a 1pt stroke in `color` (or `Stroke::NONE`) against `surface`.
    pub fn stroke(self, surface: SurfaceStyle, color: Color32) -> Stroke {
        match self {
            Self::MatchSurface => surface.stroke(color),
            Self::Hairline => Stroke::new(1.0, color),
            Self::None => Stroke::NONE,
        }
    }
}

/// Keyboard shortcut display treatment inside buttons and menus.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum KbdStyle {
    /// Quiet per-glyph tracked shortcut tokens (`⇧ ⌘ S`, `⌘ N`).
    #[default]
    Inline,
    /// Single recessed micro-keycap around the tracked chord (`[⇧ ⌘ S]`).
    SingleCap,
    /// Individual square micro-keycap per physical key (`[⇧] [⌘] [S]`).
    PerKey,
}

/// Keyboard-only `Accent 8` focus ring geometry.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FocusRingStyle {
    /// 2pt `Accent 8` ring with a 1.5pt breathing offset outside the control.
    #[default]
    OffsetRing,
    /// 2pt `Accent 8` ring hugging the control edge with zero gap.
    FlushRing,
    /// 1.5pt `Accent 8` inside stroke — zero outer footprint in dense toolbars.
    InnerBorder,
    /// 1pt `Accent 8` edge inside a soft 3pt `Accent 3` halo: the same
    /// geometry and steps as a focused text input's `Accent · Halo`, so a
    /// focused button and a focused field read as one treatment.
    Halo,
}

impl FocusRingStyle {
    pub const ALL: [Self; 4] = [Self::OffsetRing, Self::FlushRing, Self::InnerBorder, Self::Halo];

    pub const fn label(self) -> &'static str {
        match self {
            Self::OffsetRing => "Offset · 1.5pt",
            Self::FlushRing => "Flush · 0pt",
            Self::InnerBorder => "Inner · inside",
            Self::Halo => "Halo · like inputs",
        }
    }

    pub fn paint(self, painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem) {
        let col = cs.accent().border_hover();
        match self {
            Self::Halo => {
                paint_focus_halo(painter, rect, radius, cs.accent().ui_bg());
                painter.rect_stroke(rect, radius, Stroke::new(1.0, col), StrokeKind::Inside);
            }
            Self::OffsetRing => {
                painter.rect_stroke(
                    rect.expand(1.5),
                    radius + 1.5,
                    Stroke::new(2.0, col),
                    StrokeKind::Outside,
                );
            }
            Self::FlushRing => {
                painter.rect_stroke(rect, radius, Stroke::new(2.0, col), StrokeKind::Outside);
            }
            Self::InnerBorder => {
                painter.rect_stroke(rect, radius, Stroke::new(1.5, col), StrokeKind::Inside);
            }
        }
    }
}

/// The soft outer halo shared by focused text inputs and
/// [`FocusRingStyle::Halo`]: a 3pt band starting 1.5pt outside the control,
/// so it never shifts layout.
pub fn paint_focus_halo(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    painter.rect_stroke(
        rect.expand(1.5),
        radius + 1.5,
        Stroke::new(3.0, color),
        StrokeKind::Outside,
    );
}

/// Physical `z` lift height & glow spread for `HoverGlow` and `Button::glow_shadow`.
///
/// Controls both the resting & hovered `z` elevations and the resulting glow
/// ellipse spread / shadow blur radius. Pressing always drops all the way to `z = 0`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum GlowLift {
    /// Tight whisper halo: `z = 1.5` rest → `3.0` hover → `0` click.
    Subtle,
    /// Restrained balanced glow: `z = 2.0` rest → `3.5` hover → `0` click.
    #[default]
    Balanced,
    /// Original `glow-button.md` heights: `z = 3.0` rest → `5.0` hover → `0` click.
    #[serde(alias = "Expressive")]
    Classic,
}

impl GlowLift {
    pub const ALL: [Self; 3] = [Self::Subtle, Self::Balanced, Self::Classic];

    /// `(z_rest, z_hover)` shared by both `HoverGlow` controls and hero
    /// Glow-Shadow buttons so the `Glow lift (z)` readout is exact everywhere.
    pub const fn z_heights(self) -> (f32, f32) {
        match self {
            Self::Subtle => (1.5, 3.0),
            Self::Balanced => (2.0, 3.5),
            Self::Classic => (3.0, 5.0),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Subtle => "Subtle · 1.5→3",
            Self::Balanced => "Balanced · 2→3.5",
            Self::Classic => "Classic · 3→5",
        }
    }

    pub const fn z_labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Subtle => ("1.5", "3"),
            Self::Balanced => ("2", "3.5"),
            Self::Classic => ("3", "5"),
        }
    }
}

/// Closed-form quartic ease-out duration for hover-in and press-down.
///
/// Evaluated directly from timestamps via `1 - (1 - u)^4` so motion departs at
/// 4× initial slope and lands at exact `target` in finite time.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MotionAttack {
    /// Immediate 0ms engage on hover-in and press-down.
    Instant,
    /// Snappy 90ms hover-in / 45ms press-down (closed-form ease-out quartic).
    #[default]
    Snappy,
    /// Smooth 160ms hover-in / 65ms press-down.
    Smooth,
    /// Gentle 240ms hover-in / 90ms press-down.
    Gentle,
}

impl MotionAttack {
    pub const ALL: [Self; 4] = [Self::Instant, Self::Snappy, Self::Smooth, Self::Gentle];

    /// Total finite duration in seconds for hover-in.
    pub const fn duration_secs(self) -> f32 {
        match self {
            Self::Instant => 0.0,
            Self::Snappy => 0.090,
            Self::Smooth => 0.160,
            Self::Gentle => 0.240,
        }
    }

    /// Shorter finite duration in seconds for press-down so clicks engage immediately.
    pub const fn press_duration_secs(self) -> f32 {
        match self {
            Self::Instant => 0.0,
            Self::Snappy => 0.045,
            Self::Smooth => 0.065,
            Self::Gentle => 0.090,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant · 0ms",
            Self::Snappy => "Snappy · 90ms",
            Self::Smooth => "Smooth · 160ms",
            Self::Gentle => "Gentle · 240ms",
        }
    }
}

/// Closed-form quartic ease-out duration for hover-out and press-release.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum MotionSettle {
    /// Immediate 0ms snap back to rest.
    Instant,
    /// Brisk 180ms glide back to rest.
    Brisk,
    /// Gradual 320ms glide back to rest.
    #[default]
    Gradual,
    /// Long, lingering 520ms settle.
    Lingering,
}

impl MotionSettle {
    pub const ALL: [Self; 4] = [Self::Instant, Self::Brisk, Self::Gradual, Self::Lingering];

    /// Total finite duration in seconds for hover-out & press-release.
    pub const fn duration_secs(self) -> f32 {
        match self {
            Self::Instant => 0.0,
            Self::Brisk => 0.180,
            Self::Gradual => 0.320,
            Self::Lingering => 0.520,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant · 0ms",
            Self::Brisk => "Brisk · 180ms",
            Self::Gradual => "Gradual · 320ms",
            Self::Lingering => "Lingering · 520ms",
        }
    }
}

/// Physical feedback while a pointer button or Enter/Space holds a control down.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum PressFeel {
    /// Pure color/border deepening — control never moves.
    ColorOnly,
    /// Subtle 0.5pt downward key settle while held.
    #[default]
    Settle,
    /// Tactile 0.75pt inward micro-squeeze while held.
    MicroScale,
}

/// How surfaces, panels, and revealed items enter and leave the screen.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum RevealStyle {
    /// Zero-latency cut (0ms in / 0ms out).
    Instant,
    /// Pure opacity crossfade (130ms in / 95ms out), zero vertical shift.
    Fade,
    /// Physical paper feel: fade in while lowering into place (`-dy → 0`, 170ms
    /// air-cushion ease-out), then fade out while lowering further (`0 → +dy`,
    /// 120ms gravity ease-in).
    #[default]
    #[serde(alias = "Glide")]
    Paper,
    /// Classic rise-up into place (`+dy → 0`, 160ms) and drop back on exit (110ms).
    Lift,
}

impl RevealStyle {
    pub const ALL: [Self; 4] = [Self::Instant, Self::Fade, Self::Paper, Self::Lift];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Instant => "Instant · 0ms",
            Self::Fade => "Fade · 130/95ms",
            Self::Paper => "Paper · 170/120ms",
            Self::Lift => "Lift · 160/110ms",
        }
    }

    pub const fn enter_secs(self, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, MotionAttack::Instant) {
            return 0.0;
        }
        match self {
            Self::Instant => 0.0,
            Self::Fade => 0.130,
            Self::Paper => 0.170,
            Self::Lift => 0.160,
        }
    }

    pub const fn exit_secs(self, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, MotionAttack::Instant) {
            return 0.0;
        }
        match self {
            Self::Instant => 0.0,
            Self::Fade => 0.095,
            Self::Paper => 0.120,
            Self::Lift => 0.110,
        }
    }

    /// Sample `(alpha, dy_pts)` during entrance (`u` in `0.0..=1.0`, `0` = start, `1` = at rest).
    /// Negative `dy` means starting above final position and lowering downward into place.
    pub fn enter_sample(self, u: f32, travel_pts: f32) -> (f32, f32) {
        let u = u.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(4);
        match self {
            Self::Instant => (1.0, 0.0),
            Self::Fade => (ease, 0.0),
            Self::Paper => (ease, -(1.0 - ease) * travel_pts),
            Self::Lift => (ease, (1.0 - ease) * travel_pts),
        }
    }

    /// Sample `(alpha, dy_pts)` during exit (`u` in `0.0..=1.0`, `0` = at rest, `1` = gone).
    /// Under [`Self::Paper`], items continue lowering further downward (`0 → +travel_pts`)
    /// with gravity acceleration as they fade out.
    pub fn exit_sample(self, u: f32, travel_pts: f32) -> (f32, f32) {
        let u = u.clamp(0.0, 1.0);
        let ease_in = u * u;
        let alpha = 1.0 - ease_in;
        match self {
            Self::Instant => (0.0, 0.0),
            Self::Fade => (alpha, 0.0),
            Self::Paper | Self::Lift => (alpha, ease_in * travel_pts),
        }
    }
}

/// Cascade cadence when a vertical stack of items appears together (folder
/// switches, search results, settings sections).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum StackStagger {
    /// Whole stack appears simultaneously (0ms stagger).
    None,
    /// Crisp 24ms cascade per row (capped at 160ms total) inheriting `RevealStyle`.
    #[default]
    #[serde(alias = "Wave")]
    Tight,
    /// Unhurried 48ms cascade per row (capped at 340ms total) with deeper 10pt paper settle.
    Relaxed,
}

impl StackStagger {
    pub const ALL: [Self; 3] = [Self::None, Self::Tight, Self::Relaxed];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "Simultaneous",
            Self::Tight => "Tight · 24ms/row",
            Self::Relaxed => "Relaxed · 48ms/row",
        }
    }

    /// `(step_secs, cap_secs)` per staggered row.
    pub const fn step_and_cap(self) -> (f32, f32) {
        match self {
            Self::None => (0.0, 0.0),
            Self::Tight => (0.024, 0.160),
            Self::Relaxed => (0.048, 0.340),
        }
    }

    /// Delay in seconds before row `index` (out of `total`) begins its entrance.
    pub fn row_delay_secs(self, index: usize, total: usize, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, MotionAttack::Instant)
            || matches!(el.reveal, RevealStyle::Instant)
            || total <= 1
        {
            return 0.0;
        }
        let (step, cap) = self.step_and_cap();
        if step <= 0.0 {
            return 0.0;
        }
        let raw = index as f32 * step;
        let max_raw = (total - 1) as f32 * step;
        if max_raw > cap {
            cap * (index as f32 / (total - 1) as f32)
        } else {
            raw
        }
    }

    /// Vertical travel in points for a staggered row (0 for `None`).
    pub const fn travel_pts(self) -> f32 {
        match self {
            Self::Tight => 7.0,
            Self::Relaxed => 10.0,
            Self::None => 0.0,
        }
    }
}

/// Entrance treatment when elements first scroll into the visible viewport.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ScrollReveal {
    /// Already visible; no scroll-triggered reveal.
    Off,
    /// Pure opacity fade-in (160ms) as an element crosses into the viewport.
    Fade,
    /// Physical paper settle: fade in while lowering into position (`-10pt → 0pt`, 190ms).
    #[default]
    Paper,
}

impl ScrollReveal {
    pub const ALL: [Self; 3] = [Self::Off, Self::Fade, Self::Paper];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off · static",
            Self::Fade => "Quiet fade · 160ms",
            Self::Paper => "Paper settle · 190ms",
        }
    }

    pub const fn duration_secs(self, el: DesignElements) -> f32 {
        if matches!(el.motion_attack, MotionAttack::Instant)
            || matches!(el.reveal, RevealStyle::Instant)
        {
            return 0.0;
        }
        match self {
            Self::Off => 0.0,
            Self::Fade => 0.160,
            Self::Paper => 0.190,
        }
    }

    pub const fn travel_pts(self) -> f32 {
        match self {
            Self::Paper => 10.0,
            Self::Off | Self::Fade => 0.0,
        }
    }

    /// Sample `(alpha, dy_pts)` for `u` in `0..=1` (`Paper` lowers from `-travel_pts` to `0`).
    pub fn sample(self, u: f32) -> (f32, f32) {
        let u = u.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(4);
        match self {
            Self::Off => (1.0, 0.0),
            Self::Fade => (ease, 0.0),
            Self::Paper => (ease, -(1.0 - ease) * self.travel_pts()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RevealScope {
    scope_id: egui::Id,
    epoch: u64,
    entered_at: f64,
    last_pass: u64,
    batch_count: usize,
    last_scroll_reveal: ScrollReveal,
    rearm_offscreen_pass: u64,
}

#[derive(Clone, Copy, Debug)]
struct RowRevealState {
    epoch: u64,
    started_at: f64,
    delay_secs: f32,
    is_scroll_entry: bool,
}

const REVEAL_SCOPE_KEY: &str = "design_lab_viewport_reveal_scope";

/// Begin or update the active reveal scope for a page or scrollable view.
///
/// Switching `scope_id` (e.g. changing pages) bumps the reveal epoch so
/// visible rows cascade in cleanly and below-the-fold rows arm for scroll
/// reveal. Changing `scroll_reveal` on the current page re-arms off-screen
/// rows without flashing anything already visible.
pub fn begin_reveal_scope(
    ctx: &egui::Context, scope_id: egui::Id, scroll_reveal: ScrollReveal,
) {
    let key = egui::Id::unique(REVEAL_SCOPE_KEY);
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let mut scope = ctx.data(|d| d.get_temp::<RevealScope>(key)).unwrap_or(RevealScope {
        scope_id,
        epoch: 1,
        entered_at: now,
        last_pass: pass,
        batch_count: 0,
        last_scroll_reveal: scroll_reveal,
        rearm_offscreen_pass: 0,
    });
    if scope.scope_id != scope_id {
        scope.scope_id = scope_id;
        scope.epoch = scope.epoch.wrapping_add(1);
        scope.entered_at = now;
        scope.batch_count = 0;
    } else if scope.last_pass != pass {
        scope.batch_count = 0;
    }
    if scope.last_scroll_reveal != scroll_reveal {
        scope.last_scroll_reveal = scroll_reveal;
        scope.rearm_offscreen_pass = pass;
    }
    scope.last_pass = pass;
    ctx.data_mut(|d| d.insert_temp(key, scope));
}

/// Evaluate `(alpha, dy_pts)` for one stacked row (`option_row`, settings row,
/// etc.) inside the active reveal scope.
///
/// - Visible rows on initial page entry cascade via `el.stack_stagger` × `el.reveal`.
/// - Rows that start off-screen wait silently (zero idle repaints) and reveal
///   the first time they intersect `clip_rect`, obeying `el.scroll_reveal`.
pub fn viewport_reveal_sample(
    ctx: &egui::Context, row_id: egui::Id, slot_rect: egui::Rect, clip_rect: egui::Rect,
    el: DesignElements,
) -> (f32, f32) {
    let scope_key = egui::Id::unique(REVEAL_SCOPE_KEY);
    let Some(mut scope) = ctx.data(|d| d.get_temp::<RevealScope>(scope_key)) else {
        return (1.0, 0.0);
    };

    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let in_view =
        slot_rect.bottom() > clip_rect.top() + 4.0 && slot_rect.top() < clip_rect.bottom() - 4.0;
    let row_key = row_id.with("vp_row_reveal");

    // Re-arm off-screen rows when the user switches `ScrollReveal` on the current page
    if scope.rearm_offscreen_pass == pass && !in_view {
        ctx.data_mut(|d| d.remove::<RowRevealState>(row_key));
        return if el.scroll_reveal == ScrollReveal::Off { (1.0, 0.0) } else { (0.0, 0.0) };
    }

    let existing = ctx
        .data(|d| d.get_temp::<RowRevealState>(row_key))
        .filter(|st| st.epoch == scope.epoch);

    let st = match existing {
        Some(st) => st,
        None => {
            if !in_view {
                return if el.scroll_reveal == ScrollReveal::Off { (1.0, 0.0) } else { (0.0, 0.0) };
            }
            let batch_idx = scope.batch_count;
            scope.batch_count += 1;
            ctx.data_mut(|d| d.insert_temp(scope_key, scope));

            let is_scroll_entry = (now - scope.entered_at) >= 0.08;
            let delay_secs = if matches!(el.motion_attack, MotionAttack::Instant)
                || matches!(el.reveal, RevealStyle::Instant)
            {
                0.0
            } else {
                let (step, cap) = el.stack_stagger.step_and_cap();
                if step <= 0.0 { 0.0 } else { (batch_idx as f32 * step).min(cap) }
            };
            let fresh =
                RowRevealState { epoch: scope.epoch, started_at: now, delay_secs, is_scroll_entry };
            ctx.data_mut(|d| d.insert_temp(row_key, fresh));
            fresh
        }
    };

    if st.is_scroll_entry {
        if el.scroll_reveal == ScrollReveal::Off {
            return (1.0, 0.0);
        }
        let dur = el.scroll_reveal.duration_secs(el);
        if dur <= 0.001 {
            return (1.0, 0.0);
        }
        let elapsed = (now - st.started_at).max(0.0) as f32;
        if elapsed < st.delay_secs {
            ctx.request_repaint();
            return (0.0, -el.scroll_reveal.travel_pts());
        }
        let u = ((elapsed - st.delay_secs) / dur).clamp(0.0, 1.0);
        if u < 1.0 {
            ctx.request_repaint();
        }
        el.scroll_reveal.sample(u)
    } else {
        if el.stack_stagger == StackStagger::None && el.scroll_reveal == ScrollReveal::Off {
            return (1.0, 0.0);
        }
        let dur = el.reveal.enter_secs(el);
        if dur <= 0.001 {
            return (1.0, 0.0);
        }
        let elapsed = (now - st.started_at).max(0.0) as f32;
        if elapsed < st.delay_secs {
            ctx.request_repaint();
            return (0.0, 0.0);
        }
        let u = ((elapsed - st.delay_secs) / dur).clamp(0.0, 1.0);
        if u < 1.0 {
            ctx.request_repaint();
        }
        let travel = match el.stack_stagger {
            StackStagger::None => 8.0,
            StackStagger::Tight | StackStagger::Relaxed => el.stack_stagger.travel_pts(),
        };
        el.reveal.enter_sample(u, travel)
    }
}

/// System-wide fundamental design tokens inherited by every component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DesignElements {
    pub icon_style: IconStyle,
    pub icon_active: IconActiveStyle,
    pub icon_tone: IconTone,
    pub folder_icon: FolderIconStyle,
    pub file_icon_palette: FileIconPalette,
    pub selection_surface: SelectionSurface,
    pub selection_border: SelectionBorder,
    pub corner: CornerStyle,
    pub elevation: ElevationStyle,
    pub glow_lift: GlowLift,
    pub surface: SurfaceStyle,
    pub kbd: KbdStyle,
    pub focus_ring: FocusRingStyle,
    pub motion_attack: MotionAttack,
    pub motion_settle: MotionSettle,
    pub press_feel: PressFeel,
    pub reveal: RevealStyle,
    pub stack_stagger: StackStagger,
    pub scroll_reveal: ScrollReveal,
    pub list_grouping: ListGrouping,
    pub overlay_border: OverlayBorder,
    pub scroll: super::scroll::ScrollStyle,
    /// The cue where content scrolls under pinned chrome, saved per mode.
    pub scroll_under: super::scroll::ScrollUnderCue,
}

impl DesignElements {
    /// Edge stroke for a standard neutral floating overlay panel.
    pub fn overlay_stroke(self, cs: &ColorSystem) -> Stroke {
        self.overlay_border.stroke(self.surface, cs.neutral.border())
    }

    /// Edge stroke for a semantic or inverted floating overlay using `color`.
    pub fn overlay_stroke_with(self, color: Color32) -> Stroke {
        self.overlay_border.stroke(self.surface, color)
    }

    /// Paint a complete floating overlay panel (ambient shadow + card fill + overlay border).
    pub fn paint_overlay(
        self, painter: &Painter, rect: egui::Rect, radius: f32, cs: &ColorSystem,
    ) {
        painter.add(self.surface.overlay_shadow_shape(rect, radius, cs));
        painter.rect_filled(rect, radius, self.surface.card_fill(cs));
        let stroke = self.overlay_stroke(cs);
        if stroke != Stroke::NONE {
            painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        }
    }
}

/// How a list of rows is grouped and separated: settings rows, and the option
/// rows on every lab page.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ListGrouping {
    /// One card per section, rows split by hairlines.
    #[default]
    Card,
    /// No card: rows sit on the canvas under a section heading, split by hairlines.
    Open,
    /// Every row is its own tile, split by space.
    Tiles,
}

impl ListGrouping {
    pub const ALL: [Self; 3] = [Self::Card, Self::Open, Self::Tiles];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Card => "Grouped card",
            Self::Open => "Open rules",
            Self::Tiles => "Row tiles",
        }
    }
}

/// For Phosphor 2.1 Duotone, every even PUA codepoint `cp` is the translucent
/// fill layer and `cp + 1` is the crisp foreground outline stroke.
fn duotone_foreground(glyph: &str) -> Option<String> {
    let ch = glyph.chars().next()?;
    let next = char::from_u32(ch as u32 + 1)?;
    Some(next.to_string())
}

/// Measure a Phosphor icon's rendered advance width at `size` in `style`.
pub fn measure_icon_width(painter: &Painter, glyph: &str, size: f32, style: IconStyle) -> f32 {
    let font = style.font_id(size);
    let g = painter.layout_no_wrap(glyph.to_owned(), font, Color32::WHITE);
    g.size().x
}

/// Paint a Phosphor icon centered vertically on `center.y` and horizontally on
/// `center.x`, supporting all 6 Phosphor 2.1 weights including 2-layer Duotone.
pub fn paint_icon_centered(
    painter: &Painter, center: Pos2, glyph: &str, size: f32, style: IconStyle, color: Color32,
) {
    let font = style.font_id(size);
    if style == IconStyle::Duotone && phosphor_duotone_loaded() {
        let wash = color.gamma_multiply(0.24);
        let bg_g = painter.layout_no_wrap(glyph.to_owned(), font.clone(), wash);
        let pos = pos2(center.x - bg_g.size().x * 0.5, center.y - bg_g.size().y * 0.5);
        painter.galley(pos, bg_g, wash);
        if let Some(fg_glyph) = duotone_foreground(glyph) {
            let fg_g = painter.layout_no_wrap(fg_glyph, font, color);
            let fg_pos = pos2(center.x - fg_g.size().x * 0.5, center.y - fg_g.size().y * 0.5);
            painter.galley(fg_pos, fg_g, color);
        }
    } else {
        let g = painter.layout_no_wrap(glyph.to_owned(), font, color);
        painter.galley(pos2(center.x - g.size().x * 0.5, center.y - g.size().y * 0.5), g, color);
    }
}

/// Paint a Phosphor icon starting at left edge `x`, centered vertically on `cy`.
/// Returns the rendered icon width.
pub fn paint_icon_left(
    painter: &Painter, x: f32, cy: f32, glyph: &str, size: f32, style: IconStyle, color: Color32,
) -> f32 {
    let font = style.font_id(size);
    if style == IconStyle::Duotone && phosphor_duotone_loaded() {
        let wash = color.gamma_multiply(0.24);
        let bg_g = painter.layout_no_wrap(glyph.to_owned(), font.clone(), wash);
        let w = bg_g.size().x;
        let h = bg_g.size().y;
        painter.galley(pos2(x, cy - h * 0.5), bg_g, wash);
        if let Some(fg_glyph) = duotone_foreground(glyph) {
            let fg_g = painter.layout_no_wrap(fg_glyph, font, color);
            let fh = fg_g.size().y;
            painter.galley(pos2(x, cy - fh * 0.5), fg_g, color);
        }
        w
    } else {
        let g = painter.layout_no_wrap(glyph.to_owned(), font, color);
        let w = g.size().x;
        let h = g.size().y;
        painter.galley(pos2(x, cy - h * 0.5), g, color);
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_phosphor_weights_always_loads_bundled_duotone_without_disk_files() {
        let mut fonts = FontDefinitions::default();
        register_phosphor_weights_from(&mut fonts, None);

        assert!(
            phosphor_duotone_loaded(),
            "PHOSPHOR_DUOTONE must be loaded from bundled bytes even when no disk files exist"
        );
        assert!(
            fonts.font_data.contains_key(PHOSPHOR_DUOTONE),
            "FontDefinitions must contain bundled phosphor-duotone font data"
        );
        let fam = fonts
            .families
            .get(&FontFamily::Name(Arc::from(PHOSPHOR_DUOTONE)))
            .expect("phosphor-duotone family registered");
        assert_eq!(fam.first().map(String::as_str), Some(PHOSPHOR_DUOTONE));
    }
}
