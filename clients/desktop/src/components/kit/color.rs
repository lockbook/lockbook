//! 12-step OKLCH + APCA color system (Radix-style functional steps derived
//! programmatically from a minimal [`ThemeSeed`]).
//!
//! Every scale—Neutral plus each of the 6 chromatic hues—defines 12 exact steps:
//! - **1–2 · Backgrounds**: `1` App / page bg, `2` Subtle bg (sidebar, tinted section)
//! - **3–5 · UI States**: `3` Element rest, `4` Hover, `5` Active / selected
//! - **6–8 · Borders**: `6` Subtle hairline, `7` Element border, `8` Hover / focus border
//! - **9–10 · Solid Fills**: `9` Solid primary (`+ on_solid`), `10` Solid hover
//! - **11–12 · Text / Ink**: `11` Low-contrast / link ink, `12` High-contrast ink

use egui::Color32;
use workspace_rs::theme::palette_v2::{Mode, Palette, Theme, apca, translucent_over};

/// Minimum APCA contrast for neutral Step 12 (`text_high`) on Step 1.
pub const TARGET_HIGH_TEXT_LC: f32 = 90.0;
pub const TARGET_HIGH_TEXT_HIGH_LC: f32 = 100.0;
/// Minimum APCA contrast for neutral Step 11 (`text_low`) on Step 2 (Dark).
pub const TARGET_LOW_TEXT_LC: f32 = 60.0;
pub const TARGET_LOW_TEXT_HIGH_LC: f32 = 78.0;
/// Minimum APCA contrast for neutral Step 11 (`text_low`) on Step 2 (Light),
/// keeping secondary text clearly darker than WCAG-AA `muted_text`.
pub const TARGET_LOW_TEXT_LIGHT_LC: f32 = 82.0;
pub const TARGET_LOW_TEXT_LIGHT_HIGH_LC: f32 = 92.0;
/// Target APCA contrast for quiet metadata / eyebrow captions (Dark).
pub const TARGET_MUTED_TEXT_LC: f32 = 44.0;
pub const TARGET_MUTED_TEXT_HIGH_LC: f32 = 60.0;
/// Target APCA contrast for quiet metadata / eyebrow captions (Light).
pub const TARGET_MUTED_TEXT_LIGHT_LC: f32 = 72.0;
pub const TARGET_MUTED_TEXT_LIGHT_HIGH_LC: f32 = 82.0;

/// User-facing contrast preference (orthogonal to theme flavor and light/dark mode).
///
/// - [`Contrast::Standard`]: comfortable modern desktop dynamic range with quiet
///   borderless tonal plates.
/// - [`Contrast::High`]: OLED-grade deep blacks / crisp pure ink, raised APCA
///   floors across text & border steps, and explicit `1pt` borders on secondary
///   buttons and cards.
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
/// Minimum WCAG 2.1 AA contrast for Light `muted_text` over `app_bg`,
/// `subtle_bg`, and `ui_bg` tinted surfaces.
pub const TARGET_MUTED_TEXT_LIGHT_WCAG: f32 = 4.5;
/// Minimum WCAG 2.1 AA contrast for Light chromatic Step 11 (`text_low`) on
/// `app_bg` (`4.5:1`) and tinted `subtle_bg` / inline-code chips (`4.2:1`).
pub const TARGET_HUE_TEXT_LIGHT_CANVAS_WCAG: f32 = 4.5;
pub const TARGET_HUE_TEXT_LIGHT_SUBTLE_WCAG: f32 = 4.2;
/// Minimum APCA contrast for chromatic Step 11 (`text_low`) on neutral Step 1.
pub const TARGET_HUE_TEXT_CANVAS_LC: f32 = 60.0;
/// Minimum APCA contrast for chromatic Step 11 on neutral/tinted Step 2.
pub const TARGET_HUE_TEXT_SUBTLE_LC: f32 = 55.0;
/// Minimum APCA contrast for chromatic Step 11 on tinted Step 3.
pub const TARGET_HUE_TEXT_UI_LC: f32 = 48.0;
/// Minimum APCA contrast for `on_solid` over Step 9 (`solid`).
pub const TARGET_SOLID_ON_LC: f32 = 65.0;
/// Upper OKLCH chroma bound for chromatic text (`Step 11`) so strokes don't buzz.
pub const MAX_TEXT_CHROMA: f32 = 0.20;
pub const TARGET_TEXT_CHROMA: f32 = 0.16;
pub const TARGET_SOLID_CHROMA: f32 = 0.19;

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

/// Minimal theme input: neutral poles per mode + 6 hue angles + chosen accent.
#[derive(Clone, Copy, Debug)]
pub struct ThemeSeed {
    pub name: &'static str,
    pub light: ModePole,
    pub dark: ModePole,
    /// OKLCH hue angles in degrees for `[Red, Green, Yellow, Blue, Magenta, Cyan]`.
    pub hues: [f32; 6],
    pub accent: Accent,
}

impl ThemeSeed {
    /// Lockbook's default theme: strictly achromatic (`C = 0`) neutrals paired
    /// with Mnemonic's signature hue angles.
    pub fn mnemonic() -> Self {
        let base = Theme::mnemonic(Mode::Dark);
        let mut seed = Self::from_lb_theme("Mnemonic", &base);
        seed.light = ModePole {
            canvas: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            ink: Color32::from_rgb(0x14, 0x14, 0x14),
        };
        seed.dark = ModePole {
            canvas: Color32::from_rgb(0x10, 0x10, 0x10),
            ink: Color32::from_rgb(0xF2, 0xF2, 0xF2),
        };
        seed
    }

    /// Extract a clean [`ThemeSeed`] from any existing Lockbook [`Theme`].
    pub fn from_lb_theme(name: &'static str, theme: &Theme) -> Self {
        let mut hues = [0.0_f32; 6];
        for h in Hue::ALL {
            let p = h.to_palette();
            let a = srgb_to_oklch(theme.dim.get_color(p));
            let b = srgb_to_oklch(theme.bright.get_color(p));
            hues[h.index()] = if b.c >= a.c { b.h } else { a.h };
        }
        // Guard against upstream preset palettes where semantic hues collapse
        // (e.g., VS Code magenta/cyan or IntelliJ orange-shifted yellow).
        let hue_dist = |a: f32, b: f32| {
            let d = (a - b).abs() % 360.0;
            d.min(360.0 - d)
        };
        if hue_dist(hues[Hue::Red.index()], hues[Hue::Magenta.index()]) < 35.0 {
            hues[Hue::Magenta.index()] = srgb_to_oklch(Color32::from_rgb(0xAF, 0x00, 0xDB)).h;
        }
        if hue_dist(hues[Hue::Blue.index()], hues[Hue::Cyan.index()]) < 20.0 {
            hues[Hue::Cyan.index()] = srgb_to_oklch(Color32::from_rgb(0x26, 0x7F, 0x99)).h;
        }
        if !(65.0..=115.0).contains(&hues[Hue::Yellow.index()]) {
            hues[Hue::Yellow.index()] = srgb_to_oklch(Color32::from_rgb(0xC2, 0x8F, 0x17)).h;
        }
        Self {
            name,
            light: ModePole { canvas: theme.bright.white, ink: theme.bright.black },
            dark: ModePole { canvas: theme.dim.black, ink: theme.dim.white },
            hues,
            accent: Accent::from_hue(Hue::from_palette(theme.accent_hue)),
        }
    }

    /// All built-in Lockbook theme seeds.
    pub fn presets() -> [Self; 6] {
        [
            Self::mnemonic(),
            Self::from_lb_theme("Apple", &Theme::apple(Mode::Dark)),
            Self::from_lb_theme("Darcula", &Theme::darcula(Mode::Dark)),
            Self::from_lb_theme("IntelliJ", &Theme::intellij(Mode::Dark)),
            Self::from_lb_theme("VS Code", &Theme::vscode(Mode::Dark)),
            Self::from_lb_theme("Catppuccin", &Theme::catppuccin(Mode::Dark)),
        ]
    }
}

/// A complete 12-step perceptual scale (`1..=12`), following Radix's step roles.
#[derive(Clone, Copy, Debug)]
pub struct Scale12 {
    pub steps: [Color32; 12],
    /// Guaranteed high-contrast label ink (`Lc >= 65`) over Step 9 (`solid`).
    pub on_solid: Color32,
}

impl Scale12 {
    /// 1-indexed step accessor (`1..=12`).
    pub const fn step(&self, n: usize) -> Color32 {
        self.steps[n - 1]
    }

    /// Step 1 — App / page canvas background.
    pub const fn app_bg(&self) -> Color32 {
        self.steps[0]
    }
    /// Step 2 — Subtle background (sidebar, recessed section, tinted card).
    pub const fn subtle_bg(&self) -> Color32 {
        self.steps[1]
    }
    /// Step 3 — Interactive UI element resting fill.
    pub const fn ui_bg(&self) -> Color32 {
        self.steps[2]
    }
    /// Step 4 — Interactive UI element hover fill.
    pub const fn ui_bg_hover(&self) -> Color32 {
        self.steps[3]
    }
    /// Step 5 — Interactive UI element active / pressed / selected fill.
    pub const fn ui_bg_active(&self) -> Color32 {
        self.steps[4]
    }
    /// Step 6 — Subtle border / hairline divider on Steps 1–2.
    pub const fn border_subtle(&self) -> Color32 {
        self.steps[5]
    }
    /// Step 7 — Interactive UI element border.
    pub const fn border(&self) -> Color32 {
        self.steps[6]
    }
    /// Step 8 — Hovered / focused / emphasized border.
    pub const fn border_hover(&self) -> Color32 {
        self.steps[7]
    }
    /// Step 9 — Solid primary fill (buttons, switches, strong indicators).
    pub const fn solid(&self) -> Color32 {
        self.steps[8]
    }
    /// Step 10 — Hovered solid fill.
    pub const fn solid_hover(&self) -> Color32 {
        self.steps[9]
    }
    /// Step 11 — Low-contrast text (secondary copy, links, icons).
    pub const fn text_low(&self) -> Color32 {
        self.steps[10]
    }
    /// Step 12 — High-contrast text (primary reading, headlines, ink on tinted bg).
    pub const fn text_high(&self) -> Color32 {
        self.steps[11]
    }
}

/// Short role label for each 1-indexed step `1..=12`.
pub const STEP_ROLES: [&str; 12] = [
    "App bg",
    "Subtle bg",
    "UI rest",
    "UI hover",
    "UI active",
    "Subtle bdr",
    "UI border",
    "Focus bdr",
    "Solid",
    "Solid hov",
    "Low text",
    "High text",
];

/// Complete 12-step color system resolved for one [`ThemeSeed`] + [`Mode`] + [`Contrast`].
#[derive(Clone, Copy)]
pub struct ColorSystem {
    pub seed: ThemeSeed,
    pub mode: Mode,
    pub contrast: Contrast,
    pub neutral: Scale12,
    /// Dedicated monochrome accent scale derived from theme ink (`Accent::Ink`).
    pub ink_accent: Scale12,
    /// Quiet caption/eyebrow ink (`Lc ~44` Dark, `Lc ~72` / WCAG AA `>= 4.5:1` Light) for tertiary metadata.
    pub muted_text: Color32,
    pub scales: [Scale12; 6],
    /// Optional OS system accent scale (e.g. macOS `NSColor.controlAccentColor`).
    pub custom_accent: Option<Scale12>,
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

        // Preserve neutral tint for tinted themes (Catppuccin, Darcula),
        // keep strictly achromatic (C = 0) when canvas is neutral (Mnemonic),
        // and cap derived UI-step chroma so warm-paper canvases (e.g. Alucard
        // `#FFFBEB`) keep their authentic Step 1 canvas without turning Steps
        // 2–8 khaki/mustard.
        let neutral_c = if raw_canvas_lch.c < 0.005 { 0.0 } else { raw_canvas_lch.c.min(0.009) };
        let neutral_h = raw_canvas_lch.h;
        let ink_c = if raw_ink_lch.c < 0.005 { 0.0 } else { raw_ink_lch.c.min(0.03) };
        let ink_h = if ink_c > 0.0 { raw_ink_lch.h } else { neutral_h };

        // High Contrast deepens Dark canvases toward pitch-black OLED and pushes
        // Light/Dark poles to full dynamic range (matching `lb-ui`).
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
        let canvas_lch = srgb_to_oklch(pole.canvas);

        let mut neutral = derive_neutral_scale(
            mode,
            contrast,
            pole,
            canvas_lch.l,
            neutral_c,
            neutral_h,
            ink_c,
            ink_h,
        );

        let primary_l = srgb_to_oklch(neutral.text_high()).l;
        let muted_dark_lc = match contrast {
            Contrast::Standard => TARGET_MUTED_TEXT_LC,
            Contrast::High => TARGET_MUTED_TEXT_HIGH_LC,
        };
        let muted_light_lc = match contrast {
            Contrast::Standard => TARGET_MUTED_TEXT_LIGHT_LC,
            Contrast::High => TARGET_MUTED_TEXT_LIGHT_HIGH_LC,
        };
        let muted_text = match mode {
            Mode::Dark => solve_neutral_ink(
                canvas_lch.l,
                primary_l,
                ink_c * 0.5,
                ink_h,
                neutral.app_bg(),
                muted_dark_lc,
            ),
            Mode::Light => solve_neutral_ink_where(
                canvas_lch.l,
                primary_l,
                ink_c * 0.5,
                ink_h,
                |c| {
                    apca(c, neutral.app_bg()) >= muted_light_lc
                        && wcag_contrast(c, neutral.app_bg()) >= TARGET_MUTED_TEXT_LIGHT_WCAG
                        && wcag_contrast(c, neutral.subtle_bg()) >= TARGET_MUTED_TEXT_LIGHT_WCAG
                        && wcag_contrast(c, neutral.ui_bg()) >= TARGET_MUTED_TEXT_LIGHT_WCAG
                },
            ),
        };
        if mode == Mode::Light {
            // Keep secondary copy (`text_low`) clearly darker than `muted_text` even on
            // tinted light canvases where `ui_bg` pulls `muted_text` deeper.
            let muted_l = srgb_to_oklch(muted_text).l;
            let low_l = srgb_to_oklch(neutral.text_low()).l;
            if low_l > muted_l - 0.04 {
                let target_l = (muted_l - 0.06).max(primary_l + 0.03).min(muted_l - 0.02);
                neutral.steps[10] = oklch_to_srgb_gamut(target_l, ink_c * 0.7, ink_h);
            }
        }

        let ink_accent = derive_ink_accent_scale(neutral, mode, neutral_c, neutral_h);

        let scales = Hue::ALL.map(|hue| {
            derive_hue_scale(
                seed.hues[hue.index()],
                mode,
                contrast,
                neutral.app_bg(),
                neutral.subtle_bg(),
                canvas_lch.l,
            )
        });

        Self { seed, mode, contrast, neutral, ink_accent, muted_text, scales, custom_accent: None }
    }

    pub fn with_mode(&self, mode: Mode) -> Self {
        Self::derive_with_contrast(self.seed, mode, self.contrast)
    }

    pub fn with_contrast(&self, contrast: Contrast) -> Self {
        Self::derive_with_contrast(self.seed, self.mode, contrast)
    }

    /// Zero-cost copy with a different active accent (all 6 chromatic scales
    /// and `ink_accent` are already derived on `self`).
    pub fn with_accent(&self, accent: Accent) -> Self {
        let mut out = *self;
        out.seed.accent = accent;
        out.custom_accent = None;
        out
    }

    /// Derive an accent scale from an arbitrary sRGB color (e.g. macOS System
    /// Accent Color). Achromatic colors (such as macOS Graphite) map to `ink_accent`.
    pub fn with_custom_accent(&self, rgb: Color32) -> Self {
        let mut out = *self;
        let lch = srgb_to_oklch(rgb);
        let scale = if lch.c < 0.02 {
            self.ink_accent
        } else {
            let canvas_l = srgb_to_oklch(self.neutral.app_bg()).l;
            derive_hue_scale(
                lch.h,
                self.mode,
                self.contrast,
                self.neutral.app_bg(),
                self.neutral.subtle_bg(),
                canvas_l,
            )
        };
        out.custom_accent = Some(scale);
        out
    }

    pub fn scale(&self, hue: Hue) -> Scale12 {
        self.scales[hue.index()]
    }

    /// The 12-step scale a given accent choice resolves to.
    pub fn accent_scale(&self, accent: Accent) -> Scale12 {
        match accent.hue() {
            Some(h) => self.scale(h),
            None => self.ink_accent,
        }
    }

    pub fn accent(&self) -> Scale12 {
        if let Some(custom) = self.custom_accent {
            return custom;
        }
        match self.seed.accent.hue() {
            Some(h) => self.scale(h),
            None => self.ink_accent,
        }
    }

    pub fn danger(&self) -> Scale12 {
        self.scale(Hue::Red)
    }

    pub fn warning(&self) -> Scale12 {
        self.scale(Hue::Yellow)
    }

    pub fn success(&self) -> Scale12 {
        self.scale(Hue::Green)
    }

    pub fn accent_hue_deg(&self) -> Option<f32> {
        self.seed.accent.hue().map(|h| self.seed.hues[h.index()])
    }

    /// Inverse-alpha translucent code pill that composites to Neutral Step 2
    /// over Step 1, while letting a selection highlight bleed through.
    pub fn code_pill_translucent(&self) -> Color32 {
        translucent_over(self.neutral.subtle_bg(), self.neutral.app_bg(), 0.50)
    }
}

/// Elite monochrome accent scale anchored on the theme's own primary ink:
/// - Light mode: porcelain/graphite washes, deep charcoal focus ring, pure ink
///   Step 9 solid (`#141414` + crisp white `on_solid`).
/// - Dark mode: stepped-up slate washes (so selected cards separate clearly from
///   `subtle_bg` unselected cards), crisp silver focus ring, pure chalk Step 9
///   solid (`#F2F2F2` + obsidian `on_solid`).
fn derive_ink_accent_scale(neutral: Scale12, mode: Mode, nc: f32, nh: f32) -> Scale12 {
    let make = |l: f32| oklch_to_srgb_gamut(l.clamp(0.0, 1.0), nc, nh);
    let ink = neutral.text_high();
    let ink_l = srgb_to_oklch(ink).l;
    match mode {
        Mode::Light => {
            let s8 = make(0.36); // Crisp dark-graphite keyboard focus ring
            let s9 = ink;
            let s10 = make((ink_l + 0.10).min(0.32));
            let s11 = make((ink_l + 0.14).min(0.36));
            Scale12 {
                steps: [
                    neutral.app_bg(),
                    neutral.subtle_bg(),
                    neutral.ui_bg(),
                    neutral.ui_bg_hover(),
                    neutral.ui_bg_active(),
                    neutral.border_subtle(),
                    neutral.border(),
                    s8,
                    s9,
                    s10,
                    s11,
                    ink,
                ],
                on_solid: neutral.app_bg(),
            }
        }
        Mode::Dark => {
            let act_l = srgb_to_oklch(neutral.ui_bg_active()).l;
            let s5 = make((act_l + 0.045).min(0.45));
            let s8 = make(0.76); // Crisp silver keyboard focus ring
            let s9 = ink;
            let s10 = make((ink_l - 0.042).max(0.84));
            let s11 = make((ink_l - 0.12).max(0.76));
            Scale12 {
                steps: [
                    neutral.app_bg(),
                    neutral.ui_bg(),
                    neutral.ui_bg_hover(),
                    neutral.ui_bg_active(),
                    s5,
                    neutral.border(),
                    neutral.border_hover(),
                    s8,
                    s9,
                    s10,
                    s11,
                    ink,
                ],
                on_solid: neutral.app_bg(),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn derive_neutral_scale(
    mode: Mode, contrast: Contrast, pole: ModePole, canvas_l: f32, nc: f32, nh: f32, ink_c: f32,
    ink_h: f32,
) -> Scale12 {
    let make = |l: f32| oklch_to_srgb_gamut(l, nc, nh);
    let (s1, s2, s3, s4, s5, s6, s7, s8, s9, s10) = match (mode, contrast) {
        (Mode::Dark, Contrast::Standard) => {
            // Floor base at L = 0.15 so pitch-black (#000000) themes step cleanly
            // out of sRGB's near-black quantization dead zone.
            let b = canvas_l.max(0.15);
            (
                pole.canvas,     // 1: App bg
                make(b + 0.035), // 2: Subtle bg (sidebar)
                make(b + 0.068), // 3: UI rest
                make(b + 0.098), // 4: UI hover
                make(b + 0.126), // 5: UI active
                make(b + 0.154), // 6: Subtle border
                make(b + 0.205), // 7: UI border
                make(b + 0.285), // 8: Focus/hover border
                make(0.535),     // 9: Neutral solid
                make(0.585),     // 10: Neutral solid hover
            )
        }
        (Mode::Dark, Contrast::High) => {
            // High Contrast shifts border steps (6, 7, 8) outward for crisp OLED outlines.
            let b = canvas_l.max(0.14);
            (
                pole.canvas,     // 1: App bg (pitch black on neutral themes)
                make(b + 0.042), // 2: Subtle bg
                make(b + 0.082), // 3: UI rest
                make(b + 0.120), // 4: UI hover
                make(b + 0.158), // 5: UI active
                make(b + 0.215), // 6: Subtle border (sharper)
                make(b + 0.290), // 7: UI border (crisp 1pt button/card boundary)
                make(b + 0.375), // 8: Focus/hover border
                make(0.570),     // 9: Neutral solid
                make(0.625),     // 10: Neutral solid hover
            )
        }
        (Mode::Light, Contrast::Standard) => (
            pole.canvas,            // 1: App bg
            make(canvas_l - 0.024), // 2: Subtle bg (sidebar)
            make(canvas_l - 0.048), // 3: UI rest
            make(canvas_l - 0.072), // 4: UI hover
            make(canvas_l - 0.096), // 5: UI active
            make(canvas_l - 0.122), // 6: Subtle border
            make(canvas_l - 0.165), // 7: UI border
            make(canvas_l - 0.235), // 8: Focus/hover border
            make(0.535),            // 9: Neutral solid
            make(0.480),            // 10: Neutral solid hover
        ),
        (Mode::Light, Contrast::High) => (
            pole.canvas,            // 1: App bg (pure white on neutral themes)
            make(canvas_l - 0.030), // 2: Subtle bg
            make(canvas_l - 0.062), // 3: UI rest
            make(canvas_l - 0.095), // 4: UI hover
            make(canvas_l - 0.128), // 5: UI active
            make(canvas_l - 0.185), // 6: Subtle border (sharper)
            make(canvas_l - 0.265), // 7: UI border (crisp 1pt button/card boundary)
            make(canvas_l - 0.355), // 8: Focus/hover border
            make(0.490),            // 9: Neutral solid
            make(0.430),            // 10: Neutral solid hover
        ),
    };

    let high_lc = match contrast {
        Contrast::Standard => TARGET_HIGH_TEXT_LC,
        Contrast::High => TARGET_HIGH_TEXT_HIGH_LC,
    };
    let s12 = if contrast == Contrast::High && ink_c == 0.0 {
        if mode == Mode::Dark { Color32::WHITE } else { Color32::BLACK }
    } else {
        ensure_neutral_contrast(pole.ink, s1, mode, high_lc, ink_c, ink_h)
    };
    let high_l = srgb_to_oklch(s12).l;
    let low_target_lc = match (mode, contrast) {
        (Mode::Dark, Contrast::Standard) => TARGET_LOW_TEXT_LC,
        (Mode::Dark, Contrast::High) => TARGET_LOW_TEXT_HIGH_LC,
        (Mode::Light, Contrast::Standard) => TARGET_LOW_TEXT_LIGHT_LC,
        (Mode::Light, Contrast::High) => TARGET_LOW_TEXT_LIGHT_HIGH_LC,
    };
    let s11 = solve_neutral_ink(canvas_l, high_l, ink_c * 0.7, ink_h, s2, low_target_lc);

    Scale12 { steps: [s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12], on_solid: Color32::WHITE }
}

fn derive_hue_scale(
    h_deg: f32, mode: Mode, contrast: Contrast, neutral_1: Color32, neutral_2: Color32,
    canvas_l: f32,
) -> Scale12 {
    let border_boost = if contrast == Contrast::High { 0.055 } else { 0.0 };
    let spec: [(f32, f32); 8] = match mode {
        Mode::Dark => {
            let b = canvas_l.max(0.15);
            [
                (b + 0.012, 0.020),                  // 1: Tinted app bg
                (b + 0.044, 0.034),                  // 2: Tinted subtle bg / card
                (b + 0.082, 0.054),                  // 3: UI rest (chip / selected row)
                (b + 0.118, 0.072),                  // 4: UI hover
                (b + 0.154, 0.088),                  // 5: UI active / press
                (b + 0.192 + border_boost, 0.095),   // 6: Subtle border
                (b + 0.242 + border_boost, 0.112),   // 7: UI border
                (b + 0.305 + border_boost, 0.138),   // 8: Focus / hover border
            ]
        }
        Mode::Light => [
            (canvas_l - 0.008, 0.008),                // 1: Tinted app bg
            (canvas_l - 0.026, 0.020),                // 2: Tinted subtle bg / card
            (canvas_l - 0.052, 0.042),                // 3: UI rest (chip / selected row)
            (canvas_l - 0.082, 0.062),                // 4: UI hover
            (canvas_l - 0.114, 0.080),                // 5: UI active / press
            (canvas_l - 0.148 - border_boost, 0.092), // 6: Subtle border
            (canvas_l - 0.195 - border_boost, 0.110), // 7: UI border
            (canvas_l - 0.258 - border_boost, 0.138), // 8: Focus / hover border
        ],
    };

    let s1 = oklch_to_srgb_gamut(spec[0].0, spec[0].1, h_deg);
    let s2 = oklch_to_srgb_gamut(spec[1].0, spec[1].1, h_deg);
    let s3 = oklch_to_srgb_gamut(spec[2].0, spec[2].1, h_deg);
    let s4 = oklch_to_srgb_gamut(spec[3].0, spec[3].1, h_deg);
    let s5 = oklch_to_srgb_gamut(spec[4].0, spec[4].1, h_deg);
    let s6 = oklch_to_srgb_gamut(spec[5].0, spec[5].1, h_deg);
    let s7 = oklch_to_srgb_gamut(spec[6].0, spec[6].1, h_deg);
    let s8 = oklch_to_srgb_gamut(spec[7].0, spec[7].1, h_deg);

    // Steps 9 & 10: Solid fill + solid hover
    let (s9, s10, on_solid) = solve_chromatic_solid(h_deg, mode);

    // Step 11: Low-contrast chromatic text (links, icons, secondary text on tinted bg)
    let s11 = solve_chromatic_text_low(h_deg, mode, contrast, neutral_1, neutral_2, s2, s3);

    // Step 12: High-contrast hue-matched text on tinted backgrounds (1, 2, 3)
    let s12 = solve_chromatic_text_high(h_deg, mode, s2, s3);

    Scale12 { steps: [s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12], on_solid }
}

fn solve_chromatic_text_low(
    h_deg: f32, mode: Mode, contrast: Contrast, neutral_1: Color32, neutral_2: Color32,
    subtle_2: Color32, ui_3: Color32,
) -> Color32 {
    // In Dark High Contrast, pair a balanced APCA boost (+6 Lc -> >=66 on canvas)
    // with full chromatic allowance (`MAX_TEXT_CHROMA`) so low-luminance hues like
    // Red preserve unmistakable crimson/coral identity instead of desaturating to
    // pale near-white along the top of the sRGB gamut.
    let lc_boost = match (mode, contrast) {
        (_, Contrast::Standard) => 0.0,
        (Mode::Dark, Contrast::High) => 6.0,
        (Mode::Light, Contrast::High) => 12.0,
    };
    let target_c = match (mode, contrast) {
        (Mode::Dark, Contrast::High) => MAX_TEXT_CHROMA,
        _ => TARGET_TEXT_CHROMA,
    };
    let passes = |l: f32| {
        let c = oklch_to_srgb_gamut(l, target_c, h_deg);
        let apca_ok = apca(c, neutral_1) >= TARGET_HUE_TEXT_CANVAS_LC + lc_boost
            && apca(c, neutral_2) >= TARGET_HUE_TEXT_SUBTLE_LC + lc_boost
            && apca(c, subtle_2) >= TARGET_HUE_TEXT_SUBTLE_LC + lc_boost
            && apca(c, ui_3) >= TARGET_HUE_TEXT_UI_LC + lc_boost;
        match mode {
            Mode::Dark => apca_ok,
            Mode::Light => {
                apca_ok
                    && wcag_contrast(c, neutral_1) >= TARGET_HUE_TEXT_LIGHT_CANVAS_WCAG
                    && wcag_contrast(c, neutral_2) >= TARGET_HUE_TEXT_LIGHT_SUBTLE_WCAG
            }
        }
    };

    match mode {
        Mode::Dark => {
            if passes(0.72) {
                return oklch_to_srgb_gamut(0.72, target_c, h_deg);
            }
            let (mut lo, mut hi) = (0.72_f32, 0.98_f32);
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                if passes(mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            oklch_to_srgb_gamut(hi, target_c, h_deg)
        }
        Mode::Light => {
            if passes(0.56) {
                return oklch_to_srgb_gamut(0.56, target_c, h_deg);
            }
            let (mut lo, mut hi) = (0.18_f32, 0.56_f32);
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                if passes(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            oklch_to_srgb_gamut(lo, target_c, h_deg)
        }
    }
}

fn solve_chromatic_text_high(h_deg: f32, mode: Mode, subtle_2: Color32, ui_3: Color32) -> Color32 {
    let passes = |l: f32, c: f32| {
        let col = oklch_to_srgb_gamut(l, c, h_deg);
        apca(col, subtle_2) >= 88.0 && apca(col, ui_3) >= 82.0
    };

    match mode {
        Mode::Dark => {
            let c = 0.045;
            if passes(0.94, c) {
                return oklch_to_srgb_gamut(0.94, c, h_deg);
            }
            let (mut lo, mut hi) = (0.94_f32, 0.99_f32);
            for _ in 0..14 {
                let mid = (lo + hi) * 0.5;
                if passes(mid, c) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            oklch_to_srgb_gamut(hi, c, h_deg)
        }
        Mode::Light => {
            let c = 0.075;
            if passes(0.28, c) {
                return oklch_to_srgb_gamut(0.28, c, h_deg);
            }
            let (mut lo, mut hi) = (0.10_f32, 0.28_f32);
            for _ in 0..14 {
                let mid = (lo + hi) * 0.5;
                if passes(mid, c) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            oklch_to_srgb_gamut(lo, c, h_deg)
        }
    }
}

fn solve_chromatic_solid(h_deg: f32, mode: Mode) -> (Color32, Color32, Color32) {
    let white = Color32::WHITE;
    let dark_ink = Color32::from_rgb(0x11, 0x11, 0x11);

    // Bright yellow/gold exception: darkening below ~0.80 turns yellow muddy ochre
    // and drops dark-ink legibility, so keep solid yellow bright (Lc >= 78 at rest
    // and >= 72 on hover) with crisp deep ink.
    if (65.0..=115.0).contains(&h_deg) {
        let target_yellow_lc = 78.0_f32;
        let start_l = match mode {
            Mode::Dark => 0.85_f32,
            Mode::Light => 0.86_f32,
        };
        let c = 0.165;
        let init = oklch_to_srgb_gamut(start_l, c, h_deg);
        let solid = if apca(dark_ink, init) >= target_yellow_lc {
            init
        } else {
            let (mut lo, mut hi) = (start_l, 0.96_f32);
            for _ in 0..14 {
                let mid = (lo + hi) * 0.5;
                if apca(dark_ink, oklch_to_srgb_gamut(mid, c, h_deg)) >= target_yellow_lc {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            oklch_to_srgb_gamut(hi, c, h_deg)
        };
        let l9 = srgb_to_oklch(solid).l;
        let hover_l = match mode {
            Mode::Dark => (l9 + 0.04).min(0.95),
            Mode::Light => (l9 - 0.035).max(0.81),
        };
        let hover = oklch_to_srgb_gamut(hover_l, c, h_deg);
        return (solid, hover, dark_ink);
    }

    let start_l = match mode {
        Mode::Dark => 0.56_f32,
        Mode::Light => 0.53_f32,
    };
    let init = oklch_to_srgb_gamut(start_l, TARGET_SOLID_CHROMA, h_deg);
    let solid = if apca(white, init) >= TARGET_SOLID_ON_LC {
        init
    } else {
        let (mut lo, mut hi) = (0.28_f32, start_l);
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            if apca(white, oklch_to_srgb_gamut(mid, TARGET_SOLID_CHROMA, h_deg))
                >= TARGET_SOLID_ON_LC
            {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        oklch_to_srgb_gamut(lo, TARGET_SOLID_CHROMA, h_deg)
    };
    let l9 = srgb_to_oklch(solid).l;
    let hover_l = match mode {
        Mode::Dark => (l9 + 0.05).min(0.92),
        Mode::Light => (l9 - 0.05).max(0.20),
    };
    let hover = oklch_to_srgb_gamut(hover_l, TARGET_SOLID_CHROMA, h_deg);
    (solid, hover, white)
}

fn ensure_neutral_contrast(
    ink: Color32, bg: Color32, mode: Mode, min_lc: f32, c: f32, h: f32,
) -> Color32 {
    if apca(ink, bg) >= min_lc {
        return ink;
    }
    let start_l = srgb_to_oklch(ink).l;
    let end_l = match mode {
        Mode::Dark => 1.0_f32,
        Mode::Light => 0.0_f32,
    };
    solve_neutral_ink(start_l, end_l, c, h, bg, min_lc)
}

fn solve_neutral_ink(
    from_l: f32, to_l: f32, c: f32, h: f32, ground: Color32, target_lc: f32,
) -> Color32 {
    solve_neutral_ink_where(from_l, to_l, c, h, |candidate| apca(candidate, ground) >= target_lc)
}

fn solve_neutral_ink_where(
    from_l: f32, to_l: f32, c: f32, h: f32, passes: impl Fn(Color32) -> bool,
) -> Color32 {
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..18 {
        let mid = (lo + hi) * 0.5;
        let l = from_l + (to_l - from_l) * mid;
        let candidate = oklch_to_srgb_gamut(l, c, h);
        if passes(candidate) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let l = from_l + (to_l - from_l) * hi;
    oklch_to_srgb_gamut(l, c, h)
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

/// Convert OKLCH to sRGB while clamping chroma to the sRGB gamut boundary,
/// preserving exact perceptual lightness `L` and hue `H`.
pub fn oklch_to_srgb_gamut(l: f32, c: f32, h_deg: f32) -> Color32 {
    let l = l.clamp(0.0, 1.0);
    let c = c.max(0.0);
    let (r, g, b) = oklch_to_linear_rgb(l, c, h_deg);
    if in_srgb_gamut(r, g, b) {
        return Color32::from_rgb(linear_to_srgb_u8(r), linear_to_srgb_u8(g), linear_to_srgb_u8(b));
    }
    let (mut lo, mut hi) = (0.0_f32, c);
    for _ in 0..14 {
        let mid = (lo + hi) * 0.5;
        let (mr, mg, mb) = oklch_to_linear_rgb(l, mid, h_deg);
        if in_srgb_gamut(mr, mg, mb) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (r, g, b) = oklch_to_linear_rgb(l, lo, h_deg);
    Color32::from_rgb(linear_to_srgb_u8(r), linear_to_srgb_u8(g), linear_to_srgb_u8(b))
}

/// APCA (0.0.98G-4g) lightness contrast `|Lc|` of `fg` over `bg`.
pub fn apca_lc(fg: Color32, bg: Color32) -> f32 {
    apca(fg, bg)
}

/// WCAG 2.1 relative-luminance contrast ratio of `fg` over `bg` (`1.0..=21.0`).
pub fn wcag_contrast(fg: Color32, bg: Color32) -> f32 {
    let rel_lum = |c: Color32| {
        0.2126 * srgb_channel_to_linear(c.r())
            + 0.7152 * srgb_channel_to_linear(c.g())
            + 0.0722 * srgb_channel_to_linear(c.b())
    };
    let (l1, l2) = (rel_lum(fg), rel_lum(bg));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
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
        vec![
            ThemeSeed::mnemonic(),
            ThemeSeed::from_lb_theme("Apple", &Theme::apple(Mode::Dark)),
            ThemeSeed::from_lb_theme("Darcula", &Theme::darcula(Mode::Dark)),
            ThemeSeed::from_lb_theme("IntelliJ", &Theme::intellij(Mode::Dark)),
            ThemeSeed::from_lb_theme("VS Code", &Theme::vscode(Mode::Dark)),
            ThemeSeed::from_lb_theme("Catppuccin", &Theme::catppuccin(Mode::Dark)),
        ]
    }

    #[test]
    fn mnemonic_neutral_scale_is_strictly_achromatic() {
        for mode in [Mode::Dark, Mode::Light] {
            let cs = ColorSystem::derive(ThemeSeed::mnemonic(), mode);
            for step in 1..=12 {
                let lch = srgb_to_oklch(cs.neutral.step(step));
                assert!(lch.c < 0.002, "neutral step {step} chroma {} != 0", lch.c);
            }
        }
    }

    #[test]
    fn every_seed_satisfies_12_step_monotonicity_and_apca_contracts() {
        for seed in all_seeds() {
            for mode in [Mode::Dark, Mode::Light] {
                let cs = ColorSystem::derive(seed, mode);

                // Neutral steps 1..=8 strictly monotonic in lightness
                for n in 1..8 {
                    let a = srgb_to_oklch(cs.neutral.step(n)).l;
                    let b = srgb_to_oklch(cs.neutral.step(n + 1)).l;
                    match mode {
                        Mode::Dark => {
                            assert!(a < b, "{} neutral {n}->{}: {a} vs {b}", seed.name, n + 1)
                        }
                        Mode::Light => {
                            assert!(a > b, "{} neutral {n}->{}: {a} vs {b}", seed.name, n + 1)
                        }
                    }
                }
                assert!(
                    apca_lc(cs.neutral.text_high(), cs.neutral.app_bg())
                        >= TARGET_HIGH_TEXT_LC - 1.0
                );
                assert!(
                    apca_lc(cs.neutral.text_low(), cs.neutral.subtle_bg())
                        >= TARGET_LOW_TEXT_LC - 1.0
                );

                // Every chromatic 12-step scale
                for hue in Hue::ALL {
                    let sc = cs.scale(hue);
                    for n in 1..8 {
                        let a = srgb_to_oklch(sc.step(n)).l;
                        let b = srgb_to_oklch(sc.step(n + 1)).l;
                        match mode {
                            Mode::Dark => assert!(
                                a < b,
                                "{} {} {n}->{}: {a} vs {b}",
                                seed.name,
                                hue.name(),
                                n + 1
                            ),
                            Mode::Light => assert!(
                                a > b,
                                "{} {} {n}->{}: {a} vs {b}",
                                seed.name,
                                hue.name(),
                                n + 1
                            ),
                        }
                    }
                    assert!(
                        srgb_to_oklch(sc.text_low()).c <= MAX_TEXT_CHROMA + 0.003,
                        "{} {} step 11 chroma exceeded cap",
                        seed.name,
                        hue.name()
                    );
                    assert!(
                        apca_lc(sc.text_low(), cs.neutral.app_bg())
                            >= TARGET_HUE_TEXT_CANVAS_LC - 1.0,
                        "{} {} step 11 on neutral 1 failed",
                        seed.name,
                        hue.name()
                    );
                    assert!(
                        apca_lc(sc.text_low(), sc.subtle_bg()) >= TARGET_HUE_TEXT_SUBTLE_LC - 1.0,
                        "{} {} step 11 on tinted 2 failed",
                        seed.name,
                        hue.name()
                    );
                    assert!(
                        apca_lc(sc.text_low(), sc.ui_bg()) >= TARGET_HUE_TEXT_UI_LC - 1.0,
                        "{} {} step 11 on tinted 3 failed",
                        seed.name,
                        hue.name()
                    );
                    assert!(
                        apca_lc(sc.text_high(), sc.subtle_bg()) >= 86.0,
                        "{} {} step 12 on tinted 2 Lc = {}",
                        seed.name,
                        hue.name(),
                        apca_lc(sc.text_high(), sc.subtle_bg())
                    );
                    assert!(
                        apca_lc(sc.on_solid, sc.solid()) >= TARGET_SOLID_ON_LC - 1.0,
                        "{} {} on_solid on step 9 failed",
                        seed.name,
                        hue.name()
                    );
                    if hue == Hue::Yellow {
                        assert!(
                            apca_lc(sc.on_solid, sc.solid()) >= 76.0,
                            "{} Yellow on_solid rest Lc = {}",
                            seed.name,
                            apca_lc(sc.on_solid, sc.solid())
                        );
                        assert!(
                            apca_lc(sc.on_solid, sc.solid_hover()) >= 68.0,
                            "{} Yellow on_solid hover Lc = {}",
                            seed.name,
                            apca_lc(sc.on_solid, sc.solid_hover())
                        );
                    }
                }
            }
            let hue_dist = |a: f32, b: f32| {
                let d = (a - b).abs() % 360.0;
                d.min(360.0 - d)
            };
            let red_h = seed.hues[Hue::Red.index()];
            let mag_h = seed.hues[Hue::Magenta.index()];
            let blu_h = seed.hues[Hue::Blue.index()];
            let cyn_h = seed.hues[Hue::Cyan.index()];
            let yel_h = seed.hues[Hue::Yellow.index()];
            assert!(
                hue_dist(red_h, mag_h) >= 35.0,
                "{}: Red ({red_h:.1}°) and Magenta ({mag_h:.1}°) collapsed",
                seed.name
            );
            assert!(
                hue_dist(blu_h, cyn_h) >= 20.0,
                "{}: Blue ({blu_h:.1}°) and Cyan ({cyn_h:.1}°) collapsed",
                seed.name
            );
            assert!(
                (65.0..=115.0).contains(&yel_h),
                "{}: Yellow ({yel_h:.1}°) fell outside yellow band",
                seed.name
            );
        }
    }

    #[test]
    fn light_muted_text_meets_wcag_aa_and_preserves_hierarchy() {
        for seed in all_seeds() {
            let light = ColorSystem::derive(seed, Mode::Light);
            for (label, bg) in [
                ("app_bg", light.neutral.app_bg()),
                ("subtle_bg", light.neutral.subtle_bg()),
                ("ui_bg", light.neutral.ui_bg()),
            ] {
                let ratio = wcag_contrast(light.muted_text, bg);
                assert!(
                    ratio >= 4.5,
                    "{} Light muted_text {} on {label} {} has WCAG {ratio:.2}:1 (< 4.5:1)",
                    seed.name,
                    hex(light.muted_text),
                    hex(bg)
                );
            }
            let lc = apca_lc(light.muted_text, light.neutral.app_bg());
            assert!(
                lc >= 60.0,
                "{} Light muted_text {} on {} has APCA Lc={lc:.1} (< 60.0)",
                seed.name,
                hex(light.muted_text),
                hex(light.neutral.app_bg())
            );
            let high_l = srgb_to_oklch(light.neutral.text_high()).l;
            let low_l = srgb_to_oklch(light.neutral.text_low()).l;
            let muted_l = srgb_to_oklch(light.muted_text).l;
            assert!(
                high_l < low_l && low_l < muted_l,
                "{} Light ink hierarchy broken: text_high {} ({high_l:.3}) < text_low {} ({low_l:.3}) < muted_text {} ({muted_l:.3})",
                seed.name,
                hex(light.neutral.text_high()),
                hex(light.neutral.text_low()),
                hex(light.muted_text)
            );
            for hue in Hue::ALL {
                let ink = light.scale(hue).text_low();
                let page_ratio = wcag_contrast(ink, light.neutral.app_bg());
                let subtle_ratio = wcag_contrast(ink, light.neutral.subtle_bg());
                assert!(
                    page_ratio >= 4.5,
                    "{} Light {} text_low {} on app_bg {} has WCAG {page_ratio:.2}:1 (< 4.5:1)",
                    seed.name,
                    hue.name(),
                    hex(ink),
                    hex(light.neutral.app_bg())
                );
                assert!(
                    subtle_ratio >= 4.2,
                    "{} Light {} text_low {} on subtle_bg {} has WCAG {subtle_ratio:.2}:1 (< 4.2:1)",
                    seed.name,
                    hue.name(),
                    hex(ink),
                    hex(light.neutral.subtle_bg())
                );
            }
        }

        let dark = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);
        let dark_ratio = wcag_contrast(dark.muted_text, dark.neutral.app_bg());
        assert!(
            dark_ratio >= 6.0,
            "Mnemonic Dark muted_text {} on {} regressed to {dark_ratio:.2}:1",
            hex(dark.muted_text),
            hex(dark.neutral.app_bg())
        );
    }

    #[test]
    fn high_contrast_dark_danger_preserves_chromatic_red_identity() {
        for seed in all_seeds() {
            let cs = ColorSystem::derive_with_contrast(seed, Mode::Dark, Contrast::High);
            let red = cs.danger().text_low();
            let lch = srgb_to_oklch(red);
            let lc = apca_lc(red, cs.neutral.app_bg());
            assert!(
                lch.c >= 0.10,
                "{} High Contrast Dark danger text_low {} washed out (C={:.3} < 0.10)",
                seed.name,
                hex(red),
                lch.c
            );
            assert!(
                lc >= 65.0,
                "{} High Contrast Dark danger text_low {} APCA Lc={lc:.1} < 65.0",
                seed.name,
                hex(red)
            );
        }
    }

    #[test]
    fn custom_system_accent_preserves_contrast_maps_graphite_and_yields_to_file_accent() {
        let macos_accents = [
            Color32::from_rgb(0xFF, 0x7A, 0x00), // Orange
            Color32::from_rgb(0xA5, 0x50, 0xA7), // Purple
            Color32::from_rgb(0xF7, 0x4F, 0x9E), // Pink
            Color32::from_rgb(0x62, 0xBA, 0x46), // Green
        ];
        for mode in [Mode::Light, Mode::Dark] {
            for contrast in [Contrast::Standard, Contrast::High] {
                let base = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                for rgb in macos_accents {
                    let custom = base.with_custom_accent(rgb);
                    assert!(custom.custom_accent.is_some());
                    let sc = custom.accent();
                    assert!(apca_lc(sc.on_solid, sc.solid()) >= TARGET_SOLID_ON_LC - 0.5);
                    if mode == Mode::Light {
                        assert!(wcag_contrast(sc.text_low(), custom.neutral.app_bg()) >= 4.5);
                    }
                    // Per-file accent overrides custom OS accent cleanly.
                    let overridden = custom.with_accent(Accent::Red);
                    assert!(overridden.custom_accent.is_none());
                    assert_eq!(overridden.accent().solid(), overridden.scale(Hue::Red).solid());
                }
                // macOS Graphite (achromatic) maps directly to `ink_accent`.
                let graphite = base.with_custom_accent(Color32::from_rgb(0x8C, 0x8C, 0x8C));
                assert_eq!(graphite.accent().solid(), base.ink_accent.solid());
            }
        }
    }
}
