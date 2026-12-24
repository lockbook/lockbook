//! Peak-aligned 12-step OKLCH palettes + APCA-verified semantic role layer.
//!
//! # Goals & Challenges
//!
//! Lockbook supports multiple themes, light and dark modes, custom accents, and
//! per-folder colors. Every surface, border, button, icon, and label must stay
//! readable across all of them—and no component or icon should ever have to
//! invent ad-hoc color mixes.
//!
//! Two optical traps get in the way. First, pure sRGB hues peak in saturation at
//! very different lightnesses (yellow peaks near 0.83, while red peaks near
//! 0.63): forcing every hue onto identical brightness numbers turns red into
//! pastel salmon or yellow into olive. Second, letting text-contrast rules bend
//! the underlying palette can invert icon lighting or flatten two-tone folders
//! on non-OLED screens.
//!
//! # Alternatives Considered
//!
//! Hand-picking every shade gives full control, but each new theme means
//! maintaining dozens of colors across both modes.
//!
//! Solving standalone roles without a shared ladder works for flat text and
//! buttons, but forces icons and multi-tone graphics into runtime color mixing
//! and causes lighting inversions when button contrast pushes solid fills darker
//! than borders.
//!
//! Splitting the system into a tidy monotonic 12-step palette computed once up
//! front, with semantic role assignments layered on top, gives every component
//! clean pre-baked tones and keeps contrast rules isolated.
//!
//! # Approach
//!
//! Each theme supplies only a tiny seed: canvas and ink poles for light and dark
//! mode, six canonical hue colors, and an accent. From that seed plus a Contrast
//! setting (Standard for calm non-OLED comfort, High for pitch-black OLED and
//! crisp edges), ColorSystem builds two layers.
//!
//! Layer 1 computes a strictly monotonic 12-step OKLCH ramp (1 = background pole
//! to 12 = foreground pole) for neutral and each hue. Every chromatic ramp
//! centers its vibrant core on that hue's natural sRGB chroma band—purely from
//! gamut math, with zero hardcoded hue names. Layer 2 assigns named roles
//! directly to steps of that ladder: APCA selects readable text, ink, and
//! solid/on_solid button pairs (raising contrast floors under High without
//! cranking neon saturation), while icon lighting roles pick strictly ordered
//! steps so lit faces stay brighter than shaded sides in every hue.
//!
//! # Implementation
//!
//! Peak lightness is scanned directly against the sRGB gamut boundary for any
//! hue angle, then interpolated monotonically to both poles. Role assignment
//! picks exact indices from Scale12 and verifies APCA contrast across all 6
//! theme presets and monochrome Ink.
//!
//! ```ignore
//! let pal = cs.accent();
//! let step9 = pal.scale.step(9);      // Layer 1: monotonic 12-step palette
//! let fill = pal.solid;               // Layer 2: APCA-verified role
//! let (top, side) = (pal.icon_front, pal.icon_back);
//! ```

use egui::Color32;
use crate::palette_v2::{Mode, Palette, Theme, apca, translucent_over};

/// Minimum APCA contrast for neutral `text_primary` on `canvas` (Standard / High).
pub const TARGET_PRIMARY_TEXT_LC: f32 = 90.0;
pub const TARGET_PRIMARY_TEXT_HIGH_LC: f32 = 100.0;
/// Minimum APCA contrast for neutral `text_secondary` on `subtle` (Dark / Light).
pub const TARGET_SECONDARY_TEXT_DARK_LC: f32 = 60.0;
pub const TARGET_SECONDARY_TEXT_DARK_HIGH_LC: f32 = 78.0;
pub const TARGET_SECONDARY_TEXT_LIGHT_LC: f32 = 82.0;
pub const TARGET_SECONDARY_TEXT_LIGHT_HIGH_LC: f32 = 92.0;
/// Minimum APCA contrast for `text_muted` captions / metadata (Dark on `canvas`, Light on `subtle`).
pub const TARGET_MUTED_TEXT_DARK_LC: f32 = 44.0;
pub const TARGET_MUTED_TEXT_DARK_HIGH_LC: f32 = 60.0;
pub const TARGET_MUTED_TEXT_LIGHT_LC: f32 = 66.0;
pub const TARGET_MUTED_TEXT_LIGHT_HIGH_LC: f32 = 78.0;
/// Minimum APCA contrast for chromatic `ink` on `canvas` / `subtle` / `tint_fill`.
pub const TARGET_HUE_INK_DARK_LC: (f32, f32, f32) = (60.0, 55.0, 48.0);
pub const TARGET_HUE_INK_DARK_HIGH_LC: (f32, f32, f32) = (66.0, 60.0, 54.0);
pub const TARGET_HUE_INK_LIGHT_LC: (f32, f32, f32) = (72.0, 65.0, 54.0);
pub const TARGET_HUE_INK_LIGHT_HIGH_LC: (f32, f32, f32) = (84.0, 78.0, 68.0);
/// Minimum APCA contrast for `on_solid` over `solid`.
pub const TARGET_SOLID_ON_LC: f32 = 65.0;
pub const TARGET_SOLID_ON_HIGH_LC: f32 = 74.0;
/// Upper OKLCH chroma cap for chromatic ink roles.
pub const MAX_INK_CHROMA: f32 = 0.20;

/// User-facing contrast preference (orthogonal to theme flavor and light/dark mode).
///
/// - [`Contrast::Standard`]: comfortable modern desktop dynamic range with low
///   bloom on non-OLED LCDs and quiet borderless cards.
/// - [`Contrast::High`]: OLED-grade deep blacks / crisp pure ink, raised APCA
///   floors across every text and icon role, and explicit card outlines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Contrast {
    #[default]
    Standard,
    High,
}

impl Contrast {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::High => "High",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Standard => Self::High,
            Self::High => Self::Standard,
        }
    }
}

/// A tidy, strictly monotonic 12-step perceptual palette (`1` = background pole → `12` = foreground pole).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale12(pub [Color32; 12]);

impl Scale12 {
    /// 1-based step lookup (`1..=12`).
    #[inline]
    pub const fn step(&self, n: usize) -> Color32 {
        self.0[n - 1]
    }

    #[inline]
    pub const fn steps(&self) -> [Color32; 12] {
        self.0
    }
}

/// The 6 chromatic hue slots available in every theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Hue {
    Red = 0,
    Green = 1,
    Yellow = 2,
    Blue = 3,
    Magenta = 4,
    Cyan = 5,
}

impl Hue {
    pub const ALL: [Self; 6] =
        [Self::Red, Self::Green, Self::Yellow, Self::Blue, Self::Magenta, Self::Cyan];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Yellow => "Yellow",
            Self::Blue => "Blue",
            Self::Magenta => "Magenta",
            Self::Cyan => "Cyan",
        }
    }

    pub const fn from_palette(p: Palette) -> Self {
        match p {
            Palette::Red => Self::Red,
            Palette::Green => Self::Green,
            Palette::Yellow => Self::Yellow,
            Palette::Blue | Palette::Black | Palette::White => Self::Blue,
            Palette::Magenta => Self::Magenta,
            Palette::Cyan => Self::Cyan,
        }
    }

    pub const fn to_palette(self) -> Palette {
        match self {
            Self::Red => Palette::Red,
            Self::Green => Palette::Green,
            Self::Yellow => Palette::Yellow,
            Self::Blue => Palette::Blue,
            Self::Magenta => Palette::Magenta,
            Self::Cyan => Palette::Cyan,
        }
    }
}

/// Accent choice: either achromatic theme ink (`Ink` — elite monochrome) or one
/// of the 6 chromatic hue scales.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Accent {
    Ink,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
}

impl Accent {
    pub const fn from_hue(hue: Hue) -> Self {
        match hue {
            Hue::Red => Self::Red,
            Hue::Green => Self::Green,
            Hue::Yellow => Self::Yellow,
            Hue::Blue => Self::Blue,
            Hue::Magenta => Self::Magenta,
            Hue::Cyan => Self::Cyan,
        }
    }

    pub const fn hue(self) -> Option<Hue> {
        match self {
            Self::Ink => None,
            Self::Red => Some(Hue::Red),
            Self::Green => Some(Hue::Green),
            Self::Yellow => Some(Hue::Yellow),
            Self::Blue => Some(Hue::Blue),
            Self::Magenta => Some(Hue::Magenta),
            Self::Cyan => Some(Hue::Cyan),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Ink => "Ink",
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Yellow => "Yellow",
            Self::Blue => "Blue",
            Self::Magenta => "Magenta",
            Self::Cyan => "Cyan",
        }
    }
}

/// Minimal neutral anchor for one polarity mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModePole {
    pub canvas: Color32,
    pub ink: Color32,
}

/// Minimal theme input: neutral poles per mode + 6 hue angles & natural chromas + chosen accent.
#[derive(Clone, Copy, Debug)]
pub struct ThemeSeed {
    pub name: &'static str,
    pub light: ModePole,
    pub dark: ModePole,
    /// OKLCH hue angles in degrees for `[Red, Green, Yellow, Blue, Magenta, Cyan]`.
    pub hues: [f32; 6],
    /// Editorial OKLCH chroma targets (`[0.105, 0.155]`) preserving each theme's saturation character.
    pub chromas: [f32; 6],
    pub accent: Accent,
}

impl ThemeSeed {
    /// Construct a [`ThemeSeed`] directly from canonical RGB hexes without any
    /// intermediate `.readable()` gamma distortion.
    fn from_canonical(
        name: &'static str,
        light: ModePole,
        dark: ModePole,
        palette: [Color32; 6],
        accent: Accent,
    ) -> Self {
        let mut hues = [0.0_f32; 6];
        let mut chromas = [0.13_f32; 6];
        for (i, c) in palette.into_iter().enumerate() {
            let lch = srgb_to_oklch(c);
            hues[i] = lch.h;
            // Preserve each theme's authentic saturation (muted Darcula / pastel
            // Catppuccin / editorial Mnemonic / crisp Apple) within a calm ceiling.
            chromas[i] = lch.c.clamp(0.095, 0.155);
        }
        Self { name, light, dark, hues, chromas, accent }
    }

    /// Lockbook's default theme: strictly achromatic (`C = 0`) neutrals paired
    /// with Mnemonic's signature hue angles and editorial saturation.
    pub fn mnemonic() -> Self {
        Self::from_canonical(
            "Mnemonic",
            ModePole { canvas: Color32::from_rgb(0xFF, 0xFF, 0xFF), ink: Color32::from_rgb(0x14, 0x14, 0x14) },
            ModePole { canvas: Color32::from_rgb(0x14, 0x14, 0x14), ink: Color32::from_rgb(0xEE, 0xEE, 0xEE) },
            [
                Color32::from_rgb(0xD8, 0x32, 0x46), // Red
                Color32::from_rgb(0x00, 0xB3, 0x71), // Green
                Color32::from_rgb(0xCD, 0x99, 0x00), // Yellow
                Color32::from_rgb(0x20, 0x7F, 0xDF), // Blue
                Color32::from_rgb(0x78, 0x55, 0xAA), // Magenta
                Color32::from_rgb(0x00, 0xB1, 0xC2), // Cyan
            ],
            Accent::Yellow,
        )
    }

    /// Extract a clean [`ThemeSeed`] from any existing Lockbook [`Theme`].
    pub fn from_lb_theme(name: &'static str, theme: &Theme) -> Self {
        let mut hues = [0.0_f32; 6];
        let mut chromas = [0.14_f32; 6];
        for h in Hue::ALL {
            let p = h.to_palette();
            let a = srgb_to_oklch(theme.dim.get_color(p));
            let b = srgb_to_oklch(theme.bright.get_color(p));
            let pick = if b.c >= a.c { b } else { a };
            hues[h.index()] = pick.h;
            chromas[h.index()] = pick.c.clamp(0.095, 0.155);
        }
        Self {
            name,
            light: ModePole { canvas: theme.bright.white, ink: theme.bright.black },
            dark: ModePole { canvas: theme.dim.black, ink: theme.dim.white },
            hues,
            chromas,
            accent: Accent::from_hue(Hue::from_palette(theme.accent_hue)),
        }
    }

    /// All built-in Lockbook theme seeds, authored from each theme's canonical palette.
    pub fn presets() -> [Self; 6] {
        let apple = Self::from_canonical(
            "Apple",
            ModePole { canvas: Color32::from_rgb(0xFF, 0xFF, 0xFF), ink: Color32::from_rgb(0x1D, 0x1D, 0x1F) },
            ModePole { canvas: Color32::from_rgb(0x1E, 0x1E, 0x1E), ink: Color32::from_rgb(0xF5, 0xF5, 0xF7) },
            [
                Color32::from_rgb(0xFF, 0x3B, 0x30), // macOS System Red
                Color32::from_rgb(0x34, 0xC7, 0x59), // macOS System Green
                Color32::from_rgb(0xFF, 0xCC, 0x00), // macOS System Yellow
                Color32::from_rgb(0x00, 0x7A, 0xFF), // macOS System Blue
                Color32::from_rgb(0xAF, 0x52, 0xDE), // macOS System Purple
                Color32::from_rgb(0x32, 0xAD, 0xE6), // macOS System Cyan
            ],
            Accent::Blue,
        );

        let darcula = Self::from_canonical(
            "Darcula",
            // Clean, cool-neutral paper Light counterpart (distinct from IntelliJ's pure white,
            // without the legacy `#FFFBEB` yellow-cream tint).
            ModePole { canvas: Color32::from_rgb(0xF4, 0xF4, 0xF6), ink: Color32::from_rgb(0x2B, 0x2B, 0x2B) },
            ModePole { canvas: Color32::from_rgb(0x2B, 0x2B, 0x2B), ink: Color32::from_rgb(0xA9, 0xB7, 0xC6) },
            [
                Color32::from_rgb(0xBC, 0x3F, 0x3C), // Darcula Error Red
                Color32::from_rgb(0x6A, 0x87, 0x59), // Darcula String Sage Green
                Color32::from_rgb(0xFF, 0xC6, 0x6D), // Darcula Method Honey Yellow
                Color32::from_rgb(0x68, 0x97, 0xBB), // Darcula Number Steel Blue
                Color32::from_rgb(0x98, 0x76, 0xAA), // Darcula Constant Lavender
                Color32::from_rgb(0x29, 0x99, 0x99), // Darcula Muted Teal
            ],
            Accent::Blue,
        );

        let intellij = Self::from_canonical(
            "IntelliJ",
            ModePole { canvas: Color32::from_rgb(0xFF, 0xFF, 0xFF), ink: Color32::from_rgb(0x08, 0x08, 0x08) },
            ModePole { canvas: Color32::from_rgb(0x1E, 0x1F, 0x22), ink: Color32::from_rgb(0xDF, 0xE1, 0xE5) },
            [
                Color32::from_rgb(0xDB, 0x58, 0x60), // IntelliJ New UI Red
                Color32::from_rgb(0x59, 0xA8, 0x69), // IntelliJ New UI Green
                Color32::from_rgb(0xF2, 0xC5, 0x5C), // IntelliJ New UI Yellow
                Color32::from_rgb(0x35, 0x74, 0xF0), // IntelliJ New UI Blue
                Color32::from_rgb(0xB3, 0x7F, 0xEB), // IntelliJ New UI Purple
                Color32::from_rgb(0x2A, 0xAC, 0xB8), // IntelliJ New UI Teal
            ],
            Accent::Blue,
        );

        let vscode = Self::from_canonical(
            "VS Code",
            ModePole { canvas: Color32::from_rgb(0xFF, 0xFF, 0xFF), ink: Color32::from_rgb(0x1F, 0x1F, 0x1F) },
            ModePole { canvas: Color32::from_rgb(0x1F, 0x1F, 0x1F), ink: Color32::from_rgb(0xCC, 0xCC, 0xCC) },
            [
                Color32::from_rgb(0xF1, 0x4C, 0x4C), // VS Code Error Red
                Color32::from_rgb(0x73, 0xC9, 0x91), // VS Code Git Added Green
                Color32::from_rgb(0xCC, 0xA7, 0x00), // VS Code Warning Gold
                Color32::from_rgb(0x00, 0x7A, 0xCC), // VS Code Brand Blue
                Color32::from_rgb(0xC5, 0x86, 0xC0), // VS Code Control-Flow Orchid
                Color32::from_rgb(0x4E, 0xC9, 0xB0), // VS Code Type Teal
            ],
            Accent::Blue,
        );

        let catppuccin = Self::from_canonical(
            "Catppuccin",
            ModePole { canvas: Color32::from_rgb(0xEF, 0xF1, 0xF5), ink: Color32::from_rgb(0x4C, 0x4F, 0x69) },
            ModePole { canvas: Color32::from_rgb(0x1E, 0x1E, 0x2E), ink: Color32::from_rgb(0xCD, 0xD6, 0xF4) },
            [
                Color32::from_rgb(0xF3, 0x8B, 0xA8), // Mocha Red
                Color32::from_rgb(0xA6, 0xE3, 0xA1), // Mocha Green
                Color32::from_rgb(0xF9, 0xE2, 0xAF), // Mocha Yellow
                Color32::from_rgb(0x89, 0xB4, 0xFA), // Mocha Blue
                Color32::from_rgb(0xCB, 0xA6, 0xF7), // Mocha Mauve
                Color32::from_rgb(0x94, 0xE2, 0xD5), // Mocha Teal
            ],
            Accent::Magenta,
        );

        [Self::mnemonic(), apple, darcula, intellij, vscode, catppuccin]
    }
}

/// Neutral UI palette: strictly monotonic 12-step ramp + semantic role assignments.
#[derive(Clone, Copy, Debug)]
pub struct NeutralPalette {
    /// Underlying monotonic 12-step ladder (`1` = canvas → `12` = primary ink).
    pub scale: Scale12,
    // Surfaces (Steps 1–2)
    pub canvas: Color32,
    pub subtle: Color32,
    // Control fills (Steps 3–5)
    pub fill: Color32,
    pub fill_hover: Color32,
    pub fill_active: Color32,
    // Borders (Steps 6–8)
    pub border_subtle: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    // Mid neutral for icon secondary lines (Step 9)
    pub mid: Color32,
    // Text hierarchy (Steps 10–12, APCA-verified)
    pub text_muted: Color32,
    pub text_secondary: Color32,
    pub text_primary: Color32,
}

impl NeutralPalette {
    pub const ROLES: [&'static str; 12] = [
        "1 · canvas",
        "2 · subtle",
        "3 · fill",
        "4 · fill_hover",
        "5 · fill_active",
        "6 · border_subtle",
        "7 · border",
        "8 · border_strong",
        "9 · mid",
        "10 · text_muted",
        "11 · text_secondary",
        "12 · text_primary",
    ];

    /// All 12 monotonic steps in ramp order (`1..=12`).
    pub const fn swatches(&self) -> [Color32; 12] {
        self.scale.steps()
    }
}

/// Chromatic hue (or monochrome `Accent::Ink`) palette:
/// strictly monotonic peak-aligned 12-step ramp + semantic role assignments.
#[derive(Clone, Copy, Debug)]
pub struct HuePalette {
    /// Underlying monotonic 12-step ladder (`1` = subtle tint → `12` = foreground pole).
    pub scale: Scale12,
    /// 1-based step index assigned to `solid` (for component-library visualization).
    pub solid_step: usize,
    /// 1-based step index assigned to `ink` (for component-library visualization).
    pub ink_step: usize,
    // Tinted surfaces & controls (Steps 1–4)
    pub tint_bg: Color32,
    pub tint_fill: Color32,
    pub tint_hover: Color32,
    pub tint_active: Color32,
    // Borders (Steps 5–6 in Dark, Steps 6 & 8 in Light)
    pub border: Color32,
    pub border_strong: Color32,
    // Solid button fills + APCA-selected label ink
    pub solid: Color32,
    pub solid_hover: Color32,
    pub solid_active: Color32,
    /// Guaranteed high-contrast label ink (`Lc >= 65`) over `solid`.
    pub on_solid: Color32,
    // Foreground ink & UI chrome icons (APCA-selected step from `scale`)
    pub ink: Color32,
    // Strictly ordered icon lighting tones (always `L(front) > L(mid) > L(back)` in both modes)
    pub icon_back: Color32,
    pub icon_mid: Color32,
    pub icon_front: Color32,
    /// High-contrast mark ink over `icon_front` (e.g. `PDF` letters on accent pill).
    pub icon_on_front: Color32,
    pub icon_highlight: Color32,
    pub icon_deep: Color32,
}

impl HuePalette {
    /// All 12 monotonic steps in ramp order (`1..=12`).
    pub const fn swatches(&self) -> [Color32; 12] {
        self.scale.steps()
    }
}

/// Complete two-layer color system resolved once for one [`ThemeSeed`] + [`Mode`] + [`Contrast`].
#[derive(Clone, Copy)]
pub struct ColorSystem {
    pub seed: ThemeSeed,
    pub mode: Mode,
    pub contrast: Contrast,
    pub neutral: NeutralPalette,
    /// Dedicated monochrome accent palette derived strictly from `neutral.scale`.
    pub ink_accent: HuePalette,
    pub hues: [HuePalette; 6],
    /// Optional custom accent palette derived from an arbitrary OS accent color
    /// (e.g. macOS System Accent Color).
    custom_accent: Option<(HuePalette, Option<f32>)>,
}

impl ColorSystem {
    pub fn derive(seed: ThemeSeed, mode: Mode) -> Self {
        Self::derive_with_contrast(seed, mode, Contrast::Standard)
    }

    pub fn derive_with_contrast(seed: ThemeSeed, mode: Mode, contrast: Contrast) -> Self {
        let raw_pole = match mode {
            Mode::Light => seed.light,
            Mode::Dark => seed.dark,
        };
        let raw_canvas_lch = srgb_to_oklch(raw_pole.canvas);
        let raw_ink_lch = srgb_to_oklch(raw_pole.ink);

        // Preserve subtle tint on tinted themes (Catppuccin, Darcula), keep strictly
        // achromatic (`C = 0`) when canvas is neutral (Mnemonic, Apple), and cap chroma
        // so warm-paper canvases never turn controls khaki/mustard.
        let neutral_c = if raw_canvas_lch.c < 0.005 { 0.0 } else { raw_canvas_lch.c.min(0.009) };
        let neutral_h = raw_canvas_lch.h;
        let ink_c = if raw_ink_lch.c < 0.005 { 0.0 } else { raw_ink_lch.c.min(0.03) };
        let ink_h = if ink_c > 0.0 { raw_ink_lch.h } else { neutral_h };

        // High Contrast deepens Dark canvases toward pitch-black OLED (preserving subtle
        // hue tint on tinted themes) and pushes Light/Dark poles to full dynamic range.
        let pole = match (mode, contrast) {
            (_, Contrast::Standard) => raw_pole,
            (Mode::Dark, Contrast::High) => {
                let canvas = if neutral_c == 0.0 {
                    Color32::BLACK
                } else {
                    oklch_to_srgb_gamut((raw_canvas_lch.l - 0.14).max(0.06), neutral_c, neutral_h)
                };
                let ink = if ink_c == 0.0 {
                    Color32::WHITE
                } else {
                    oklch_to_srgb_gamut(0.985, ink_c * 0.5, ink_h)
                };
                ModePole { canvas, ink }
            }
            (Mode::Light, Contrast::High) => {
                let canvas = if neutral_c == 0.0 {
                    Color32::WHITE
                } else {
                    oklch_to_srgb_gamut((raw_canvas_lch.l + 0.03).min(0.995), neutral_c, neutral_h)
                };
                let ink = if ink_c == 0.0 {
                    Color32::BLACK
                } else {
                    oklch_to_srgb_gamut(0.06, ink_c * 0.5, ink_h)
                };
                ModePole { canvas, ink }
            }
        };

        let canvas_l = srgb_to_oklch(pole.canvas).l;
        let neutral = derive_neutral_palette(
            mode,
            contrast,
            pole,
            NeutralTint { canvas_l, nc: neutral_c, nh: neutral_h, ink_c, ink_h },
        );
        let ink_accent = derive_ink_accent_palette(neutral, mode);
        let hues = Hue::ALL.map(|hue| {
            derive_hue_palette(
                seed.hues[hue.index()],
                seed.chromas[hue.index()],
                mode,
                contrast,
                neutral,
                canvas_l,
            )
        });

        Self { seed, mode, contrast, neutral, ink_accent, hues, custom_accent: None }
    }

    pub fn with_mode(&self, mode: Mode) -> Self {
        Self::derive_with_contrast(self.seed, mode, self.contrast)
    }

    pub fn with_contrast(&self, contrast: Contrast) -> Self {
        Self::derive_with_contrast(self.seed, self.mode, contrast)
    }

    /// Zero-cost copy with a different active accent (all 6 chromatic palettes
    /// and `ink_accent` are already derived on `self`).
    pub fn with_accent(&self, accent: Accent) -> Self {
        let mut out = *self;
        out.seed.accent = accent;
        out.custom_accent = None;
        out
    }

    /// Derive an accent palette from an arbitrary sRGB color (e.g. macOS System
    /// Accent Color). Achromatic colors (such as macOS Graphite) map to `ink_accent`.
    pub fn with_custom_accent(&self, rgb: Color32) -> Self {
        let mut out = *self;
        let lch = srgb_to_oklch(rgb);
        let custom = if lch.c < 0.02 {
            (self.ink_accent, None)
        } else {
            let canvas_l = srgb_to_oklch(self.neutral.canvas).l;
            let pal = derive_hue_palette(
                lch.h,
                lch.c.clamp(0.08, 0.24),
                self.mode,
                self.contrast,
                self.neutral,
                canvas_l,
            );
            (pal, Some(lch.h))
        };
        out.custom_accent = Some(custom);
        out
    }

    pub fn hue(&self, hue: Hue) -> HuePalette {
        self.hues[hue.index()]
    }

    /// The [`HuePalette`] a given accent choice resolves to.
    pub fn accent_palette(&self, accent: Accent) -> HuePalette {
        match accent.hue() {
            Some(h) => self.hue(h),
            None => self.ink_accent,
        }
    }

    pub fn accent(&self) -> HuePalette {
        self.custom_accent
            .map(|(p, _)| p)
            .unwrap_or_else(|| self.accent_palette(self.seed.accent))
    }

    pub fn danger(&self) -> HuePalette {
        self.hue(Hue::Red)
    }

    pub fn warning(&self) -> HuePalette {
        self.hue(Hue::Yellow)
    }

    pub fn success(&self) -> HuePalette {
        self.hue(Hue::Green)
    }

    pub fn accent_hue_deg(&self) -> Option<f32> {
        if let Some((_, deg)) = self.custom_accent {
            return deg;
        }
        self.seed.accent.hue().map(|h| self.seed.hues[h.index()])
    }

    /// Inverse-alpha translucent code pill that composites to `neutral.subtle`
    /// over `neutral.canvas`, while letting a selection highlight bleed through.
    pub fn code_pill_translucent(&self) -> Color32 {
        translucent_over(self.neutral.subtle, self.neutral.canvas, 0.50)
    }
}

/// Monochrome accent palette mapped directly onto `neutral.scale` (zero custom mixing).
fn derive_ink_accent_palette(neutral: NeutralPalette, mode: Mode) -> HuePalette {
    let s = neutral.scale;
    match mode {
        Mode::Light => HuePalette {
            scale: s,
            solid_step: 12,
            ink_step: 12,
            tint_bg: s.step(2),
            tint_fill: s.step(3),
            tint_hover: s.step(4),
            tint_active: s.step(5),
            border: s.step(7),
            border_strong: s.step(10),
            solid: s.step(12),
            solid_hover: s.step(11),
            solid_active: s.step(10),
            on_solid: s.step(1),
            ink: s.step(12),
            // Strictly descending in Light mode: L(front=9) > L(mid=10) > L(back=11)
            icon_front: s.step(9),
            icon_mid: s.step(10),
            icon_back: s.step(11),
            icon_on_front: s.step(1),
            icon_highlight: s.step(6),
            icon_deep: s.step(12),
        },
        Mode::Dark => HuePalette {
            scale: s,
            solid_step: 12,
            ink_step: 12,
            tint_bg: s.step(3),
            tint_fill: s.step(4),
            tint_hover: s.step(5),
            tint_active: s.step(6),
            border: s.step(8),
            border_strong: s.step(10),
            solid: s.step(12),
            solid_hover: s.step(11),
            solid_active: s.step(10),
            on_solid: s.step(1),
            ink: s.step(12),
            // Strictly ascending in Dark mode: L(back=7) < L(mid=8) < L(front=10) < L(hi=12)
            icon_back: s.step(7),
            icon_mid: s.step(8),
            icon_front: s.step(10),
            icon_on_front: s.step(1),
            icon_highlight: s.step(12),
            icon_deep: s.step(1),
        },
    }
}

#[derive(Clone, Copy)]
struct NeutralTint {
    canvas_l: f32,
    nc: f32,
    nh: f32,
    ink_c: f32,
    ink_h: f32,
}

fn derive_neutral_palette(
    mode: Mode, contrast: Contrast, pole: ModePole, tint: NeutralTint,
) -> NeutralPalette {
    let NeutralTint { canvas_l, nc, nh, ink_c, ink_h } = tint;
    let make_n = |l: f32| oklch_to_srgb_gamut(l.clamp(0.0, 1.0), nc, nh);
    let make_ink = |l: f32, c_scale: f32| oklch_to_srgb_gamut(l.clamp(0.0, 1.0), ink_c * c_scale, ink_h);

    let canvas = pole.canvas;
    let primary_lc = match contrast {
        Contrast::Standard => TARGET_PRIMARY_TEXT_LC,
        Contrast::High => TARGET_PRIMARY_TEXT_HIGH_LC,
    };

    // 1. Solve APCA-verified text poles (Steps 10, 11, 12) so every theme meets contrast.
    let target_l = if mode == Mode::Dark { 1.0 } else { 0.0 };
    let primary_l = solve_l(srgb_to_oklch(pole.ink).l, target_l, |l| {
        apca(make_ink(l, 1.0), canvas) >= primary_lc
    });

    // Preliminary subtle/fill anchors for APCA secondary & muted checks.
    // On pitch-black `#000000` (`canvas_l = 0`), step smoothly out of sRGB's near-black dead zone.
    let base_l = if mode == Mode::Dark { canvas_l.max(0.14) } else { canvas_l };
    let (subtle_est_l, fill_est_l) = match mode {
        Mode::Dark => (base_l + 0.036, base_l + 0.072),
        Mode::Light => (canvas_l - 0.024, canvas_l - 0.050),
    };
    let subtle_est = make_n(subtle_est_l);
    let fill_est = make_n(fill_est_l);

    let (sec_lc, muted_lc) = match (mode, contrast) {
        (Mode::Dark, Contrast::Standard) => (TARGET_SECONDARY_TEXT_DARK_LC, TARGET_MUTED_TEXT_DARK_LC),
        (Mode::Dark, Contrast::High) => (TARGET_SECONDARY_TEXT_DARK_HIGH_LC, TARGET_MUTED_TEXT_DARK_HIGH_LC),
        (Mode::Light, Contrast::Standard) => (TARGET_SECONDARY_TEXT_LIGHT_LC, TARGET_MUTED_TEXT_LIGHT_LC),
        (Mode::Light, Contrast::High) => (TARGET_SECONDARY_TEXT_LIGHT_HIGH_LC, TARGET_MUTED_TEXT_LIGHT_HIGH_LC),
    };

    let mut sec_l = solve_l(canvas_l, primary_l, |l| apca(make_ink(l, 0.7), subtle_est) >= sec_lc);
    let mut muted_l = solve_l(canvas_l, primary_l, |l| {
        let c = make_ink(l, 0.5);
        match mode {
            Mode::Dark => apca(c, canvas) >= muted_lc,
            Mode::Light => apca(c, subtle_est) >= muted_lc && apca(c, fill_est) >= 60.0,
        }
    });

    // Guarantee clean perceptual gaps between Steps 10 (muted), 11 (secondary), 12 (primary)
    // by nudging toward the foreground pole (never loosening APCA contrast).
    match mode {
        Mode::Dark => {
            sec_l = sec_l.max(muted_l + 0.050);
            let pri_l = primary_l.max(sec_l + 0.050).min(1.0);
            sec_l = sec_l.min(pri_l - 0.040);
            muted_l = muted_l.min(sec_l - 0.040);
        }
        Mode::Light => {
            sec_l = sec_l.min(muted_l - 0.050);
            let pri_l = primary_l.min(sec_l - 0.050).max(0.0);
            sec_l = sec_l.max(pri_l + 0.040);
            muted_l = muted_l.max(sec_l + 0.040);
        }
    }

    // 2. Interpolate Steps 1..=9 smoothly from `base_l` to just before `muted_l`.
    //    High Contrast shifts border steps (6, 7, 8) further out for crisp GitHub/Apple edges.
    let (step9_l, fracs): (f32, [f32; 9]) = match (mode, contrast) {
        (Mode::Dark, Contrast::Standard) => (
            (muted_l - 0.050).max(base_l + 0.24),
            [0.00, 0.09, 0.18, 0.28, 0.38, 0.49, 0.62, 0.78, 1.00],
        ),
        (Mode::Dark, Contrast::High) => (
            (muted_l - 0.045).max(base_l + 0.30),
            [0.00, 0.08, 0.18, 0.29, 0.41, 0.56, 0.70, 0.85, 1.00],
        ),
        (Mode::Light, Contrast::Standard) => (
            (muted_l + 0.085).min(canvas_l - 0.24),
            [0.00, 0.065, 0.135, 0.20, 0.27, 0.34, 0.47, 0.68, 1.00],
        ),
        (Mode::Light, Contrast::High) => (
            (muted_l + 0.070).min(canvas_l - 0.30),
            [0.00, 0.07, 0.15, 0.24, 0.34, 0.48, 0.63, 0.80, 1.00],
        ),
    };

    let mut steps = [canvas; 12];
    for i in 1..9 {
        let l = base_l + fracs[i] * (step9_l - base_l);
        steps[i] = make_n(l);
    }
    // Re-verify `text_secondary` and `text_muted` against the actual finalized `subtle` / `fill`.
    let subtle = steps[1];
    let fill = steps[2];
    let final_sec_l = solve_l(sec_l, target_l, |l| apca(make_ink(l, 0.7), subtle) >= sec_lc);
    let final_muted_l = solve_l(muted_l, final_sec_l, |l| {
        let c = make_ink(l, 0.5);
        match mode {
            Mode::Dark => apca(c, canvas) >= muted_lc,
            Mode::Light => apca(c, subtle) >= muted_lc && apca(c, fill) >= 60.0,
        }
    });
    let final_pri_l = match mode {
        Mode::Dark => primary_l.max(final_sec_l + 0.035).min(1.0),
        Mode::Light => primary_l.min(final_sec_l - 0.035).max(0.0),
    };
    steps[9] = make_ink(final_muted_l, 0.5);
    steps[10] = make_ink(final_sec_l, 0.7);
    steps[11] = if contrast == Contrast::High && ink_c == 0.0 {
        if mode == Mode::Dark { Color32::WHITE } else { Color32::BLACK }
    } else {
        make_ink(final_pri_l, 1.0)
    };

    let scale = Scale12(steps);
    NeutralPalette {
        scale,
        canvas: scale.step(1),
        subtle: scale.step(2),
        fill: scale.step(3),
        fill_hover: scale.step(4),
        fill_active: scale.step(5),
        border_subtle: scale.step(6),
        border: scale.step(7),
        border_strong: scale.step(8),
        mid: scale.step(9),
        text_muted: scale.step(10),
        text_secondary: scale.step(11),
        text_primary: scale.step(12),
    }
}

/// Natural editorial OKLCH lightness sweet-spot for hue `h_deg` at target chroma
/// `peak_c`: finds the lightness band `[l_lo, l_hi]` where sRGB comfortably holds
/// `peak_c` and picks its center (falling back to the gamut chroma peak if needed).
/// Automatically lands yellow near warm gold (~0.81), emerald/teal near ~0.70, and
/// crimson/blue/violet near ~0.62–0.65 with zero hardcoded hue names.
fn sweet_spot_l(h_deg: f32, peak_c: f32) -> f32 {
    // Probe the sRGB gamut at a standard reference chroma so muted themes
    // (Catppuccin, Darcula) still land on each hue's true lightness band
    // rather than drifting dark/khaki when their own chroma is gentle.
    let probe_c = peak_c.max(0.145);
    let mut lo: Option<f32> = None;
    let mut hi: Option<f32> = None;
    let mut best_l = 0.65_f32;
    let mut best_c = 0.0_f32;
    for i in 40..=88 {
        let l = i as f32 / 100.0;
        let c = max_srgb_chroma(l, h_deg);
        if c > best_c {
            best_c = c;
            best_l = l;
        }
        if c >= probe_c {
            if lo.is_none() {
                lo = Some(l);
            }
            hi = Some(l);
        }
    }
    let l = match (lo, hi) {
        (Some(a), Some(b)) => 0.5 * (a + b),
        _ => best_l,
    };
    l.clamp(0.62, 0.82)
}

/// Pick dark (`#111111`) or light (`#FFFFFF`) foreground ink with the higher APCA
/// contrast against `bg`, returning `(ink, lc)`.
fn best_on_solid(bg: Color32) -> (Color32, f32) {
    let dark = Color32::from_rgb(0x11, 0x11, 0x11);
    let light = Color32::WHITE;
    let lc_dark = apca(dark, bg);
    let lc_light = apca(light, bg);
    if lc_dark >= lc_light { (dark, lc_dark) } else { (light, lc_light) }
}

fn derive_hue_palette(
    h_deg: f32, peak_c: f32, mode: Mode, contrast: Contrast, neutral: NeutralPalette, canvas_l: f32,
) -> HuePalette {
    let pk = sweet_spot_l(h_deg, peak_c);

    // 1. Layer 1: strictly monotonic sweet-spot-aligned 12-step OKLCH ladder.
    //    Chroma stays calm in High Contrast—we boost luminance & edge separation, not neon glare.
    let mut steps = [Color32::TRANSPARENT; 12];
    match mode {
        Mode::Dark => {
            // Steps 1..=9 ascend from dark tint base -> hue's sweet-spot `pk`.
            // Steps 10..=12 ascend smoothly from `pk` -> near-white tint (0.95 / 0.97 in High).
            let base = (canvas_l.max(0.14) + 0.04).min(pk - 0.34);
            const T_LOW: [f32; 9] = [0.00, 0.08, 0.16, 0.25, 0.35, 0.45, 0.56, 0.76, 1.00];
            const C_LOW_F: [f32; 9] = [0.16, 0.26, 0.36, 0.46, 0.60, 0.74, 0.88, 0.96, 1.00];
            for i in 0..9 {
                let l = base + T_LOW[i] * (pk - base);
                steps[i] = oklch_to_srgb_gamut(l, peak_c * C_LOW_F[i], h_deg);
            }
            let top = if contrast == Contrast::High { 0.97 } else { 0.95 };
            // In High Contrast Dark, keep Step 11 near the chromatic APCA knee
            // with full chroma so Red/Danger retains unmistakable red identity
            // instead of desaturating to pale near-white.
            let t_hi: [(f32, f32); 3] = if contrast == Contrast::High {
                [(0.34, 0.88), (0.55, 0.92), (1.00, 0.32)]
            } else {
                [(0.34, 0.88), (0.68, 0.64), (1.00, 0.32)]
            };
            for (k, (t, cf)) in t_hi.into_iter().enumerate() {
                let l = pk + t * (top - pk);
                steps[9 + k] = oklch_to_srgb_gamut(l, peak_c * cf, h_deg);
            }
        }
        Mode::Light => {
            // Steps 1..=8 descend from light tint top -> hue's sweet-spot `pk8`.
            // Steps 9..=12 descend smoothly from `pk8` -> deep ink (0.25 / 0.19 in High).
            let top = (canvas_l - 0.015).clamp(0.90, 0.985);
            let pk8 = pk.clamp(0.65, 0.82);
            const T_HI: [f32; 8] = [0.00, 0.10, 0.21, 0.34, 0.48, 0.64, 0.82, 1.00];
            const C_HI_F: [f32; 8] = [0.10, 0.22, 0.35, 0.48, 0.62, 0.76, 0.90, 1.00];
            for i in 0..8 {
                let l = top - T_HI[i] * (top - pk8);
                steps[i] = oklch_to_srgb_gamut(l, peak_c * C_HI_F[i], h_deg);
            }
            let bot = if contrast == Contrast::High { 0.19 } else { 0.25 };
            const T_LOW: [(f32, f32); 4] = [(0.22, 0.96), (0.46, 0.86), (0.72, 0.70), (1.00, 0.48)];
            for (k, (t, cf)) in T_LOW.into_iter().enumerate() {
                let l = pk8 - t * (pk8 - bot);
                steps[8 + k] = oklch_to_srgb_gamut(l, peak_c * cf, h_deg);
            }
        }
    }

    let scale = Scale12(steps);
    let tint_bg = scale.step(1);
    let tint_fill = scale.step(2);
    let tint_hover = scale.step(3);
    let tint_active = scale.step(4);

    // 2. Layer 2: APCA-verified role assignments on top of `scale`.
    let solid_target_lc = match contrast {
        Contrast::Standard => TARGET_SOLID_ON_LC,
        Contrast::High => TARGET_SOLID_ON_HIGH_LC,
    };
    let (solid_candidates, ink_range, (ink_canvas_lc, ink_subtle_lc, ink_tint_lc)): (
        [usize; 4],
        std::ops::RangeInclusive<usize>,
        (f32, f32, f32),
    ) = match (mode, contrast) {
        (Mode::Dark, Contrast::Standard) => ([9, 8, 10, 7], 9..=12, TARGET_HUE_INK_DARK_LC),
        (Mode::Dark, Contrast::High) => ([9, 8, 10, 7], 9..=12, TARGET_HUE_INK_DARK_HIGH_LC),
        (Mode::Light, Contrast::Standard) => ([8, 9, 10, 11], 9..=12, TARGET_HUE_INK_LIGHT_LC),
        (Mode::Light, Contrast::High) => ([8, 9, 10, 11], 9..=12, TARGET_HUE_INK_LIGHT_HIGH_LC),
    };

    let solid_step = solid_candidates
        .into_iter()
        .find(|&st| best_on_solid(scale.step(st)).1 >= solid_target_lc)
        .unwrap_or(solid_candidates[1]);
    let solid = scale.step(solid_step);
    let (on_solid, _) = best_on_solid(solid);

    // Choose hover & active steps adjacent to `solid_step` while preserving strong label contrast.
    let (pref_hover, alt_hover) = ((solid_step + 1).min(12), solid_step.saturating_sub(1).max(1));
    let (hover_step, solid_hover) = if apca(on_solid, scale.step(pref_hover)) >= solid_target_lc - 5.0 {
        (pref_hover, scale.step(pref_hover))
    } else {
        (alt_hover, scale.step(alt_hover))
    };
    let active_candidates: [usize; 2] = match mode {
        // Dark: deepen on press (step down toward canvas); Light: deepen further (step up toward ink).
        Mode::Dark => [solid_step.saturating_sub(1).max(1), hover_step],
        Mode::Light => [(hover_step + 1).min(12), solid_step.saturating_sub(1).max(1)],
    };
    let solid_active = active_candidates
        .into_iter()
        .map(|st| scale.step(st))
        .find(|&c| apca(on_solid, c) >= solid_target_lc - 10.0)
        .unwrap_or(solid_hover);

    let ink_step = ink_range
        .into_iter()
        .find(|&st| {
            let c = scale.step(st);
            apca(c, neutral.canvas) >= ink_canvas_lc
                && apca(c, neutral.subtle) >= ink_subtle_lc
                && apca(c, tint_bg) >= ink_subtle_lc
                && apca(c, tint_fill) >= ink_tint_lc
        })
        .unwrap_or(12);
    let ink = scale.step(ink_step);

    // Uniform icon lighting roles across ALL hues: always `L(front) > L(mid) > L(back)`.
    // High Contrast widens border & container step separation for crisp edges.
    let (border, border_strong, icon_back, icon_mid, icon_front, icon_highlight, icon_deep) =
        match (mode, contrast) {
            (Mode::Dark, Contrast::Standard) => (
                scale.step(5),
                scale.step(6),
                scale.step(7),
                scale.step(8),
                scale.step(9),
                scale.step(11),
                scale.step(1),
            ),
            (Mode::Dark, Contrast::High) => (
                scale.step(6),
                scale.step(7),
                scale.step(6),
                scale.step(8),
                scale.step(9),
                scale.step(11),
                scale.step(1),
            ),
            (Mode::Light, Contrast::Standard) => (
                scale.step(6),
                scale.step(8),
                scale.step(10),
                scale.step(9),
                scale.step(8),
                scale.step(5),
                scale.step(12),
            ),
            (Mode::Light, Contrast::High) => (
                scale.step(7),
                scale.step(9),
                scale.step(10),
                scale.step(9),
                scale.step(8),
                scale.step(5),
                scale.step(12),
            ),
        };
    let (icon_on_front, _) = best_on_solid(icon_front);

    HuePalette {
        scale,
        solid_step,
        ink_step,
        tint_bg,
        tint_fill,
        tint_hover,
        tint_active,
        border,
        border_strong,
        solid,
        solid_hover,
        solid_active,
        on_solid,
        ink,
        icon_back,
        icon_mid,
        icon_front,
        icon_on_front,
        icon_highlight,
        icon_deep,
    }
}

/// Bisect OKLCH lightness from `from_l` toward `to_l`, returning the value
/// closest to `from_l` where `passes(l)` holds.
fn solve_l(from_l: f32, to_l: f32, passes: impl Fn(f32) -> bool) -> f32 {
    if passes(from_l) {
        return from_l;
    }
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if passes(from_l + (to_l - from_l) * mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    from_l + (to_l - from_l) * hi
}

// ---------------------------------------------------------------------------
// Perceptual color math (OKLCH ↔ gamut-safe sRGB, APCA)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Oklch {
    pub l: f32,
    pub c: f32,
    pub h: f32,
}

fn srgb_channel_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb_u8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Convert sRGB [`Color32`] to OKLCH (Björn Ottosson reference transform).
#[allow(clippy::excessive_precision)]
pub fn srgb_to_oklch(color: Color32) -> Oklch {
    let r = srgb_channel_to_linear(color.r());
    let g = srgb_channel_to_linear(color.g());
    let b = srgb_channel_to_linear(color.b());

    let l_ = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m_ = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s_ = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();

    let l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
    let a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
    let b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;

    let c = (a * a + b * b).sqrt();
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    Oklch { l, c, h }
}

#[allow(clippy::excessive_precision)]
fn oklch_to_linear_rgb(l: f32, c: f32, h_deg: f32) -> (f32, f32, f32) {
    let h = h_deg.to_radians();
    let a = c * h.cos();
    let b = c * h.sin();

    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;

    let l_ = l_ * l_ * l_;
    let m_ = m_ * m_ * m_;
    let s_ = s_ * s_ * s_;

    let r = 4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_;
    let g = -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_;
    let b = -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_;
    (r, g, b)
}

fn in_srgb_gamut(r: f32, g: f32, b: f32) -> bool {
    const EPS: f32 = -0.0005;
    const HI: f32 = 1.0005;
    (EPS..=HI).contains(&r) && (EPS..=HI).contains(&g) && (EPS..=HI).contains(&b)
}

fn max_srgb_chroma(l: f32, h_deg: f32) -> f32 {
    let (mut lo, mut hi) = (0.0_f32, 0.36_f32);
    for _ in 0..14 {
        let mid = (lo + hi) * 0.5;
        let (r, g, b) = oklch_to_linear_rgb(l, mid, h_deg);
        if in_srgb_gamut(r, g, b) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Convert OKLCH to sRGB while clamping chroma to the sRGB gamut boundary,
/// preserving exact perceptual lightness `L` and hue `H`.
pub fn oklch_to_srgb_gamut(l: f32, c: f32, h_deg: f32) -> Color32 {
    let l = l.clamp(0.0, 1.0);
    let c = c.max(0.0);
    let (r, g, b) = oklch_to_linear_rgb(l, c, h_deg);
    if in_srgb_gamut(r, g, b) {
        return Color32::from_rgb(linear_to_srgb_u8(r), linear_to_srgb_u8(g), linear_to_srgb_u8(b));
    }
    let clamped_c = max_srgb_chroma(l, h_deg).min(c);
    let (r, g, b) = oklch_to_linear_rgb(l, clamped_c, h_deg);
    Color32::from_rgb(linear_to_srgb_u8(r), linear_to_srgb_u8(g), linear_to_srgb_u8(b))
}

/// APCA (0.0.98G-4g) lightness contrast `|Lc|` of `fg` over `bg`.
pub fn apca_lc(fg: Color32, bg: Color32) -> f32 {
    apca(fg, bg)
}

/// Pick crisp dark or light text with the higher APCA contrast over `bg`.
pub fn contrast_label_on(bg: Color32) -> Color32 {
    let dark = Color32::from_rgb(0x14, 0x14, 0x14);
    let light = Color32::WHITE;
    if apca(dark, bg) >= apca(light, bg) { dark } else { light }
}

/// Uppercase `#RRGGBB` string for a [`Color32`].
pub fn hex(c: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_seeds() -> Vec<ThemeSeed> {
        ThemeSeed::presets().to_vec()
    }

    #[test]
    fn mnemonic_neutral_palette_is_strictly_achromatic() {
        for mode in [Mode::Dark, Mode::Light] {
            for contrast in [Contrast::Standard, Contrast::High] {
                let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                for (role, color) in NeutralPalette::ROLES.iter().zip(cs.neutral.swatches()) {
                    let lch = srgb_to_oklch(color);
                    assert!(lch.c < 0.002, "neutral.{role} ({contrast:?}) chroma {} != 0", lch.c);
                }
            }
        }
    }

    #[test]
    fn every_seed_satisfies_palette_ramps_and_contrast_contracts() {
        for seed in all_seeds() {
            for mode in [Mode::Dark, Mode::Light] {
                for contrast in [Contrast::Standard, Contrast::High] {
                    let cs = ColorSystem::derive_with_contrast(seed, mode, contrast);
                    let mode_name = match mode {
                        Mode::Dark => "Dark",
                        Mode::Light => "Light",
                    };

                    // All 12 steps of Neutral scale stay strictly monotonic.
                    for (i, w) in cs.neutral.scale.steps().windows(2).enumerate() {
                        let (a, b) = (srgb_to_oklch(w[0]).l, srgb_to_oklch(w[1]).l);
                        match mode {
                            Mode::Dark => assert!(
                                a < b,
                                "{} Dark ({contrast:?}) neutral step {}->{}: {a:.3} vs {b:.3}",
                                seed.name,
                                i + 1,
                                i + 2
                            ),
                            Mode::Light => assert!(
                                a > b,
                                "{} Light ({contrast:?}) neutral step {}->{}: {a:.3} vs {b:.3}",
                                seed.name,
                                i + 1,
                                i + 2
                            ),
                        }
                    }

                    let primary_lc = match contrast {
                        Contrast::Standard => TARGET_PRIMARY_TEXT_LC,
                        Contrast::High => TARGET_PRIMARY_TEXT_HIGH_LC,
                    };
                    let (sec_lc, muted_lc, (ink_canvas_lc, ink_subtle_lc, ink_tint_lc)) =
                        match (mode, contrast) {
                            (Mode::Dark, Contrast::Standard) => (
                                TARGET_SECONDARY_TEXT_DARK_LC,
                                TARGET_MUTED_TEXT_DARK_LC,
                                TARGET_HUE_INK_DARK_LC,
                            ),
                            (Mode::Dark, Contrast::High) => (
                                TARGET_SECONDARY_TEXT_DARK_HIGH_LC,
                                TARGET_MUTED_TEXT_DARK_HIGH_LC,
                                TARGET_HUE_INK_DARK_HIGH_LC,
                            ),
                            (Mode::Light, Contrast::Standard) => (
                                TARGET_SECONDARY_TEXT_LIGHT_LC,
                                TARGET_MUTED_TEXT_LIGHT_LC,
                                TARGET_HUE_INK_LIGHT_LC,
                            ),
                            (Mode::Light, Contrast::High) => (
                                TARGET_SECONDARY_TEXT_LIGHT_HIGH_LC,
                                TARGET_MUTED_TEXT_LIGHT_HIGH_LC,
                                TARGET_HUE_INK_LIGHT_HIGH_LC,
                            ),
                        };
                    assert!(
                        apca_lc(cs.neutral.text_primary, cs.neutral.canvas) >= primary_lc - 1.0,
                        "{} {mode_name} ({contrast:?}) text_primary failed APCA",
                        seed.name
                    );
                    assert!(
                        apca_lc(cs.neutral.text_secondary, cs.neutral.subtle) >= sec_lc - 1.0,
                        "{} {mode_name} ({contrast:?}) text_secondary failed APCA",
                        seed.name
                    );
                    let muted_ground = match mode {
                        Mode::Dark => cs.neutral.canvas,
                        Mode::Light => cs.neutral.subtle,
                    };
                    assert!(
                        apca_lc(cs.neutral.text_muted, muted_ground) >= muted_lc - 1.0,
                        "{} {mode_name} ({contrast:?}) text_muted {} failed APCA",
                        seed.name,
                        hex(cs.neutral.text_muted)
                    );

                    // Every chromatic hue + monochrome Ink accent
                    for accent in [
                        Accent::Red,
                        Accent::Green,
                        Accent::Yellow,
                        Accent::Blue,
                        Accent::Magenta,
                        Accent::Cyan,
                        Accent::Ink,
                    ] {
                        let p = cs.accent_palette(accent);

                        // All 12 steps strictly monotonic.
                        for (i, w) in p.scale.steps().windows(2).enumerate() {
                            let (a, b) = (srgb_to_oklch(w[0]).l, srgb_to_oklch(w[1]).l);
                            match mode {
                                Mode::Dark => assert!(
                                    a < b,
                                    "{} Dark ({contrast:?}) {} step {}->{}: {a:.3} vs {b:.3}",
                                    seed.name,
                                    accent.name(),
                                    i + 1,
                                    i + 2
                                ),
                                Mode::Light => assert!(
                                    a > b,
                                    "{} Light ({contrast:?}) {} step {}->{}: {a:.3} vs {b:.3}",
                                    seed.name,
                                    accent.name(),
                                    i + 1,
                                    i + 2
                                ),
                            }
                        }

                        // Icon lighting invariant: top/front is ALWAYS strictly brighter than mid > back,
                        // with clear separation (`>= 0.14`) so folders & books read on non-OLED LCDs.
                        let l_front = srgb_to_oklch(p.icon_front).l;
                        let l_mid = srgb_to_oklch(p.icon_mid).l;
                        let l_back = srgb_to_oklch(p.icon_back).l;
                        assert!(
                            l_front > l_mid && l_mid > l_back && (l_front - l_back) >= 0.14,
                            "{} {mode_name} ({contrast:?}) {} icon lighting broken: front={l_front:.3}, mid={l_mid:.3}, back={l_back:.3}",
                            seed.name,
                            accent.name()
                        );

                        // APCA contracts for ink & solid button roles.
                        assert!(
                            srgb_to_oklch(p.ink).c <= MAX_INK_CHROMA + 0.005,
                            "{} {} ink chroma exceeded cap",
                            seed.name,
                            accent.name()
                        );
                        assert!(
                            apca_lc(p.ink, cs.neutral.canvas) >= ink_canvas_lc - 1.0,
                            "{} {mode_name} ({contrast:?}) {} ink on canvas failed",
                            seed.name,
                            accent.name()
                        );
                        assert!(
                            apca_lc(p.ink, cs.neutral.subtle) >= ink_subtle_lc - 1.0,
                            "{} {mode_name} ({contrast:?}) {} ink on subtle failed",
                            seed.name,
                            accent.name()
                        );
                        assert!(
                            apca_lc(p.ink, p.tint_bg) >= ink_subtle_lc - 1.0,
                            "{} {mode_name} ({contrast:?}) {} ink on tint_bg failed",
                            seed.name,
                            accent.name()
                        );
                        assert!(
                            apca_lc(p.ink, p.tint_fill) >= ink_tint_lc - 1.0,
                            "{} {mode_name} ({contrast:?}) {} ink on tint_fill failed",
                            seed.name,
                            accent.name()
                        );
                        assert!(
                            apca_lc(p.on_solid, p.solid) >= TARGET_SOLID_ON_LC - 1.0,
                            "{} {mode_name} ({contrast:?}) {} on_solid on solid failed ({:.1})",
                            seed.name,
                            accent.name(),
                            apca_lc(p.on_solid, p.solid)
                        );
                        if accent == Accent::Yellow
                            && mode == Mode::Dark
                            && contrast == Contrast::Standard
                        {
                            let c_ink = srgb_to_oklch(p.ink).c;
                            let min_c = seed.chromas[Hue::Yellow.index()] * 0.82;
                            assert!(
                                c_ink >= min_c,
                                "{} Dark Yellow ink {} washed out (C={c_ink:.3} < {min_c:.3})",
                                seed.name,
                                hex(p.ink)
                            );
                        }
                        if accent == Accent::Red
                            && mode == Mode::Dark
                            && contrast == Contrast::High
                        {
                            let c_ink = srgb_to_oklch(p.ink).c;
                            assert!(
                                c_ink >= 0.10,
                                "{} High Contrast Dark Red ink {} washed out (C={c_ink:.3} < 0.10)",
                                seed.name,
                                hex(p.ink)
                            );
                        }
                    }
                }
            }
        }
    }
}
