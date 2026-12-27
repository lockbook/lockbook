//! Every color the app paints, worked out once per theme, mode and contrast.
//!
//! A theme is a [`Seed`]: for light and for dark, a page, a text color and six
//! colors. [`Colors::derive`] turns it into finished, solid colors named for
//! their jobs, with these tools:
//!
//! - **Step.** Backgrounds sit a fixed distance in lightness from the page, so
//!   they're as easy to tell apart on a tinted page as on a white one.
//! - **Slide.** A color used as text keeps its hue and saturation, and gets
//!   lighter or darker only until it reads ([`apca`]) on its background. One
//!   that already does is left alone.
//! - **Pick.** A label on a filled button is black or white, whichever reads
//!   better, so the fill is always the theme's own color.
//!
//! Nothing checks contrast while painting. Something that seems to need to is
//! missing a role. Choosing an accent picks one of the six and never changes a
//! color.

use egui::Color32;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub enum Contrast {
    /// The theme as its authors chose it, adjusted only where it can't be read.
    #[default]
    Standard,
    /// Black or white text, a black or very dark page in dark mode, and stronger
    /// outlines.
    High,
}

impl Contrast {
    /// The least that text scores ([`apca`]) on a background it's meant for.
    pub const fn target(self) -> f32 {
        match self {
            Self::Standard => 50.0,
            Self::High => 70.0,
        }
    }

    /// The outline's step.
    const fn outline(self) -> f32 {
        match self {
            Self::Standard => 0.20,
            Self::High => 0.35,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
}

impl Hue {
    pub const ALL: [Self; 6] =
        [Self::Red, Self::Green, Self::Yellow, Self::Blue, Self::Magenta, Self::Cyan];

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
}

/// What selection, links, the cursor and switched-on controls are painted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    /// The theme's own text color, for an app without a color accent.
    Mono,
    Hue(Hue),
}

impl Accent {
    pub const ALL: [Self; 7] = [
        Self::Mono,
        Self::Hue(Hue::Red),
        Self::Hue(Hue::Green),
        Self::Hue(Hue::Yellow),
        Self::Hue(Hue::Blue),
        Self::Hue(Hue::Magenta),
        Self::Hue(Hue::Cyan),
    ];
}

/// What a theme's author picks for one mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModeSeed {
    pub page: Color32,
    pub text: Color32,
    /// In [`Hue::ALL`] order. List a color as bright as it should be on a
    /// button; its text version is worked out.
    pub colors: [Color32; 6],
}

/// All a theme has to author.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seed {
    pub light: ModeSeed,
    pub dark: ModeSeed,
    pub accent: Accent,
}

/// The theme's greys, tinted like its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Neutral {
    /// Behind documents and other content.
    pub page: Color32,
    /// Behind the sidebar and code.
    pub panel: Color32,
    /// A control or a selected row; the same hovered; pressed.
    pub control: Color32,
    pub hovered: Color32,
    pub pressed: Color32,
    pub outline: Color32,
    pub text: Color32,
    /// Quieter text, for any background up to `control`, and any tint.
    pub muted: Color32,
}

/// One of the theme's colors, by job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HueColors {
    /// Text and icons on the page.
    pub on_page: Color32,
    /// Text and icons on a panel, a control or any tint.
    pub on_raised: Color32,
    /// Filled buttons and marks: the theme's own color.
    pub fill: Color32,
    pub fill_hovered: Color32,
    pub fill_pressed: Color32,
    /// Text on any of the fills.
    pub on_fill: Color32,
    /// Behind a tag, a pill or highlighted words.
    pub tint: Color32,
    /// Behind selected text.
    pub selection: Color32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub seed: Seed,
    pub mode: Mode,
    pub contrast: Contrast,
    /// Which colors [`Colors::accent`] returns.
    pub accent: Accent,
    pub neutral: Neutral,
    hues: [HueColors; 6],
    /// The neutrals in a hue's roles. Its fill is the text color, and the label
    /// on it the page's.
    mono: HueColors,
}

impl Colors {
    pub fn derive(seed: Seed, mode: Mode, contrast: Contrast) -> Self {
        let own = match mode {
            Mode::Light => seed.light,
            Mode::Dark => seed.dark,
        };
        let steps = Steps::new(&own, mode, contrast);
        let target = contrast.target();
        let page = steps.page;
        let text = match (contrast, mode) {
            (Contrast::Standard, _) => own.text,
            (Contrast::High, Mode::Light) => Color32::BLACK,
            (Contrast::High, Mode::Dark) => Color32::WHITE,
        };

        let tints = own.colors.map(|c| steps.tint(c, CONTROL, TINT_SATURATION));
        let control = steps.grey(CONTROL);
        // text that reads on the background nearest to it reads on the others
        let hardest = tints.into_iter().fold(control, |hardest, tint| {
            if apca(text, tint) < apca(text, hardest) { tint } else { hardest }
        });

        let neutral = Neutral {
            page,
            panel: steps.grey(PANEL),
            control,
            hovered: steps.grey(HOVERED),
            pressed: steps.grey(PRESSED),
            outline: steps.grey(contrast.outline()),
            text,
            muted: quietest(text, page, hardest, target),
        };

        let mut tints = tints.into_iter();
        let hues = own.colors.map(|own| {
            let on_fill = label_on(own);
            // away from the label, so it only gets easier to read
            let away = if on_fill == Color32::WHITE { -1.0 } else { 1.0 };
            HueColors {
                on_page: readable(own, page, mode, target),
                on_raised: readable(own, hardest, mode, target),
                fill: own,
                fill_hovered: shifted(own, away * PANEL),
                fill_pressed: shifted(own, away * CONTROL),
                on_fill,
                tint: tints.next().expect("one for each color"),
                selection: steps.tint(own, SELECTION, SELECTION_SATURATION),
            }
        });
        let mono = HueColors {
            on_page: text,
            on_raised: text,
            fill: text,
            fill_hovered: shifted(text, -steps.away * CONTROL),
            fill_pressed: shifted(text, -steps.away * PRESSED),
            on_fill: page,
            tint: control,
            selection: steps.grey(SELECTION),
        };
        Self { seed, mode, contrast, accent: seed.accent, neutral, hues, mono }
    }

    pub fn with_mode(self, mode: Mode) -> Self {
        Self::derive(self.seed, mode, self.contrast).with_accent(self.accent)
    }

    pub fn with_accent(mut self, accent: Accent) -> Self {
        self.accent = accent;
        self
    }

    pub const fn hue(&self, hue: Hue) -> HueColors {
        self.hues[hue as usize]
    }

    pub const fn accent(&self) -> HueColors {
        match self.accent {
            Accent::Mono => self.mono,
            Accent::Hue(hue) => self.hue(hue),
        }
    }
}

// Derivation. Distances are in lightness, from 0 for black to 1 for white.

const PANEL: f32 = 0.03;
const CONTROL: f32 = 0.06;
const HOVERED: f32 = 0.09;
const PRESSED: f32 = 0.12;
const SELECTION: f32 = 0.12;
/// The most saturated a tint or a selection gets. Without a limit some turn
/// neon, on light pages above all.
const TINT_SATURATION: f32 = 0.05;
const SELECTION_SATURATION: f32 = 0.10;
/// Steps count from at least this light. Shades closer to black look the same
/// on a screen.
const DARKEST_START: f32 = 0.14;
/// The high contrast page of a dark theme with a tinted one.
const DEEP_PAGE: f32 = 0.10;

/// Backgrounds at chosen distances from a page.
struct Steps {
    page: Color32,
    /// Where steps count from, and the page's tint.
    start: Oklch,
    /// Toward the text: -1 on a light page, 1 on a dark one.
    away: f32,
}

impl Steps {
    fn new(seed: &ModeSeed, mode: Mode, contrast: Contrast) -> Self {
        let mut start = Oklch::from(seed.page);
        let mut page = seed.page;
        if start.c < 0.005 {
            // too faint to be meant
            start.c = 0.0;
        }
        if contrast == Contrast::High && mode == Mode::Dark {
            start.l = if start.c == 0.0 { 0.0 } else { DEEP_PAGE };
            page = start.color();
        }
        start.l = start.l.max(DARKEST_START);
        let away = match mode {
            Mode::Light => -1.0,
            Mode::Dark => 1.0,
        };
        Self { page, start, away }
    }

    fn grey(&self, distance: f32) -> Color32 {
        Oklch { l: self.start.l + self.away * distance, ..self.start }.color()
    }

    fn tint(&self, color: Color32, distance: f32, most_saturated: f32) -> Color32 {
        let Oklch { c, h, .. } = color.into();
        let l = self.start.l + self.away * distance;
        Oklch { l, c: c.min(most_saturated), h }.color()
    }
}

/// `own`, or the same color just light or dark enough to read on `background`.
fn readable(own: Color32, background: Color32, mode: Mode, target: f32) -> Color32 {
    if apca(own, background) >= target {
        return own;
    }
    let own = Oklch::from(own);
    let to = match mode {
        Mode::Light => 0.0,
        Mode::Dark => 1.0,
    };
    first_readable(own.l, to, |l| Oklch { l, ..own }.color(), background, target)
}

/// The version of `text` nearest to `page` that reads on `background`.
fn quietest(text: Color32, page: Color32, background: Color32, target: f32) -> Color32 {
    let (text, page) = (Oklch::from(text), Oklch::from(page));
    first_readable(page.l, text.l, |l| Oklch { l, ..text }.color(), background, target)
}

/// The first color to reach `target` as its lightness goes `from` one value `to`
/// another, or the last if none does.
fn first_readable(
    from: f32, to: f32, at: impl Fn(f32) -> Color32, background: Color32, target: f32,
) -> Color32 {
    let (mut short, mut enough) = (from, to);
    for _ in 0..16 {
        let mid = (short + enough) / 2.0;
        if apca(at(mid), background) >= target { enough = mid } else { short = mid }
    }
    at(enough)
}

fn shifted(color: Color32, by: f32) -> Color32 {
    let color = Oklch::from(color);
    Oklch { l: color.l + by, ..color }.color()
}

/// Black or white, whichever reads better.
fn label_on(fill: Color32) -> Color32 {
    if apca(Color32::BLACK, fill) >= apca(Color32::WHITE, fill) {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

// Measurement

/// How well `text` reads on `background`, from 0 to about 106 (APCA 0.0.98G-4g).
/// Which one is the text matters: light on dark scores differently from dark on
/// light.
pub fn apca(text: Color32, background: Color32) -> f32 {
    fn luminance(c: Color32) -> f32 {
        let channel = |v: u8| (v as f32 / 255.0).powf(2.4);
        let y = 0.2126729 * channel(c.r()) + 0.7151522 * channel(c.g()) + 0.072175 * channel(c.b());
        // soft clamp near black
        if y < 0.022 { y + (0.022 - y).powf(1.414) } else { y }
    }
    let (t, b) = (luminance(text), luminance(background));
    let c = if b > t {
        (b.powf(0.56) - t.powf(0.57)) * 1.14
    } else {
        (b.powf(0.65) - t.powf(0.62)) * 1.14
    };
    if c.abs() < 0.1 { 0.0 } else { (c.abs() - 0.027) * 100.0 }
}

/// Lightness (0 to 1), saturation, and hue in degrees, on a scale where equal
/// steps look equal (Björn Ottosson).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklch {
    pub l: f32,
    pub c: f32,
    pub h: f32,
}

impl From<Color32> for Oklch {
    #[allow(clippy::excessive_precision)]
    fn from(color: Color32) -> Self {
        let [r, g, b] = [color.r(), color.g(), color.b()].map(to_linear);
        let l_ = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m_ = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s_ = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
        let a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
        let b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;
        Self { l, c: a.hypot(b), h: b.atan2(a).to_degrees().rem_euclid(360.0) }
    }
}

impl Oklch {
    /// The nearest color a screen can show, giving up saturation first.
    pub fn color(self) -> Color32 {
        let l = self.l.clamp(0.0, 1.0);
        let c = if in_gamut(linear_rgb(l, self.c, self.h)) {
            self.c
        } else {
            max_chroma(l, self.h).min(self.c)
        };
        let [r, g, b] = linear_rgb(l, c, self.h).map(from_linear);
        Color32::from_rgb(r, g, b)
    }
}

#[allow(clippy::excessive_precision)]
fn linear_rgb(l: f32, c: f32, h: f32) -> [f32; 3] {
    let (sin, cos) = h.to_radians().sin_cos();
    let (a, b) = (c * cos, c * sin);
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    [
        4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
    ]
}

fn in_gamut(rgb: [f32; 3]) -> bool {
    rgb.iter().all(|v| (-0.0005..=1.0005).contains(v))
}

fn max_chroma(l: f32, h: f32) -> f32 {
    let (mut lo, mut hi) = (0.0, 0.36);
    for _ in 0..14 {
        let mid = (lo + hi) / 2.0;
        if in_gamut(linear_rgb(l, mid, h)) { lo = mid } else { hi = mid }
    }
    lo
}

fn to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

// Themes

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const fn mode(page: u32, text: u32, h: [u32; 6]) -> ModeSeed {
    let colors = [rgb(h[0]), rgb(h[1]), rgb(h[2]), rgb(h[3]), rgb(h[4]), rgb(h[5])];
    ModeSeed { page: rgb(page), text: rgb(text), colors }
}

const MNEMONIC: [u32; 6] = [0xD83246, 0x00B371, 0xFFBF00, 0x207FDF, 0x7855AA, 0x00B1C2];

impl Seed {
    /// Lockbook's own, with the same colors in both modes.
    pub const MNEMONIC: Self = Self {
        light: mode(0xFFFFFF, 0x141414, MNEMONIC),
        dark: mode(0x1E1E1E, 0xEEEEEE, MNEMONIC),
        accent: Accent::Hue(Hue::Blue),
    };
    /// Apple's system colors.
    pub const APPLE: Self = Self {
        light: mode(
            0xFFFFFF,
            0x1D1D1F,
            [0xFF383C, 0x34C759, 0xFFCC00, 0x0088FF, 0xCB30E0, 0x00C0E8],
        ),
        dark: mode(
            0x1E1E1E,
            0xF5F5F7,
            [0xFF4245, 0x30D158, 0xFFD600, 0x0091FF, 0xDB34F2, 0x3CD3FE],
        ),
        accent: Accent::Hue(Hue::Blue),
    };
    /// Dracula, and Alucard for light mode. It has no blue; its purple stands in.
    pub const DRACULA: Self = Self {
        light: mode(
            0xFFFBEB,
            0x1F1F1F,
            [0xCB3A2A, 0x14710A, 0x846E15, 0x644AC9, 0xA3144D, 0x036A96],
        ),
        dark: mode(
            0x282A36,
            0xF8F8F2,
            [0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD],
        ),
        accent: Accent::Hue(Hue::Blue),
    };
    /// JetBrains' light and dark themes.
    pub const INTELLIJ: Self = Self {
        light: mode(
            0xFFFFFF,
            0x080808,
            [0xDB3B4B, 0x208A3C, 0xFFAF0F, 0x3574F0, 0x834DF0, 0x039BA1],
        ),
        dark: mode(
            0x1E1F22,
            0xDFE1E5,
            [0xDB5C5C, 0x57965C, 0xF2C55C, 0x3574F0, 0xA571E6, 0x24A394],
        ),
        accent: Accent::Hue(Hue::Blue),
    };
    /// Light Modern and Dark Modern.
    pub const VS_CODE: Self = Self {
        light: mode(
            0xFFFFFF,
            0x3B3B3B,
            [0xE51400, 0x007100, 0xBF8803, 0x005FB8, 0xAF00DB, 0x267F99],
        ),
        dark: mode(
            0x1F1F1F,
            0xCCCCCC,
            [0xF14C4C, 0x73C991, 0xCCA700, 0x0078D4, 0xC586C0, 0x4EC9B0],
        ),
        accent: Accent::Hue(Hue::Blue),
    };
    /// Latte and Mocha.
    pub const CATPPUCCIN: Self = Self {
        light: mode(
            0xEFF1F5,
            0x4C4F69,
            [0xD20F39, 0x40A02B, 0xDF8E1D, 0x1E66F5, 0x8839EF, 0x179299],
        ),
        dark: mode(
            0x1E1E2E,
            0xCDD6F4,
            [0xF38BA8, 0xA6E3A1, 0xF9E2AF, 0x89B4FA, 0xCBA6F7, 0x94E2D5],
        ),
        accent: Accent::Hue(Hue::Magenta),
    };

    pub const ALL: [(&'static str, Self); 6] = [
        ("Mnemonic", Self::MNEMONIC),
        ("Apple", Self::APPLE),
        ("Dracula", Self::DRACULA),
        ("IntelliJ", Self::INTELLIJ),
        ("VS Code", Self::VS_CODE),
        ("Catppuccin", Self::CATPPUCCIN),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The finished colors of every theme, in each mode and contrast.
    fn every_table() -> Vec<(String, Colors)> {
        let mut tables = vec![];
        for (name, seed) in Seed::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                for contrast in [Contrast::Standard, Contrast::High] {
                    let label = format!("{name} {mode:?} {contrast:?}");
                    tables.push((label, Colors::derive(seed, mode, contrast)));
                }
            }
        }
        tables
    }

    /// Every pair of text and background the roles promise.
    #[test]
    fn text_reads_on_its_backgrounds() {
        for (table, c) in every_table() {
            let (n, target) = (c.neutral, c.contrast.target());
            let check = |what: &str, text: Color32, background: Color32, least: f32| {
                let got = apca(text, background);
                // a little less for rounding
                assert!(got >= least - 0.1, "{table} {what}: {got:.1} is under {least}");
            };
            let hues = Hue::ALL.map(|h| (h.name(), c.hue(h)));
            let tints = hues.map(|(_, p)| p.tint);
            let raised: Vec<_> = [n.panel, n.control].into_iter().chain(tints).collect();

            for background in [n.page].iter().chain(&raised) {
                check("text", n.text, *background, target);
                check("muted", n.muted, *background, target);
            }
            for (name, p) in hues {
                check(name, p.on_page, n.page, target);
                for background in &raised {
                    check(name, p.on_raised, *background, target);
                }
                check(name, n.text, p.selection, target);
                // black or white on a color we don't change, so never less
                // than this but not always the high contrast target
                for fill in [p.fill, p.fill_hovered, p.fill_pressed] {
                    check(name, p.on_fill, fill, 50.0);
                }
            }
        }
    }

    #[test]
    fn colors_that_read_are_the_themes_own() {
        for (table, c) in every_table() {
            let own = match c.mode {
                Mode::Light => c.seed.light.colors,
                Mode::Dark => c.seed.dark.colors,
            };
            for (hue, own) in Hue::ALL.into_iter().zip(own) {
                let p = c.hue(hue);
                let reads = apca(own, c.neutral.page) >= c.contrast.target();
                assert_eq!(p.on_page == own, reads, "{table} {}", hue.name());
                assert_eq!(p.fill, own, "{table} {}", hue.name());
            }
        }
    }

    /// The same distances in every theme and mode, tinted page or not.
    #[test]
    fn backgrounds_are_evenly_spaced() {
        for (table, c) in every_table() {
            let n = c.neutral;
            let l = |color: Color32| Oklch::from(color).l;
            let start = l(n.page).max(DARKEST_START);
            for (color, step) in [
                (n.panel, PANEL),
                (n.control, CONTROL),
                (n.hovered, HOVERED),
                (n.pressed, PRESSED),
                (n.outline, c.contrast.outline()),
            ]
            .into_iter()
            .chain(Hue::ALL.map(|h| (c.hue(h).tint, CONTROL)))
            .chain(Hue::ALL.map(|h| (c.hue(h).selection, SELECTION)))
            {
                let got = (l(color) - start).abs();
                assert!((got - step).abs() < 0.006, "{table} {color:?}: {got:.3}, not {step}");
            }
        }
    }

    #[test]
    fn muted_text_is_quieter_than_text() {
        for (table, c) in every_table() {
            let [muted, text] =
                [c.neutral.muted, c.neutral.text].map(|text| apca(text, c.neutral.page));
            assert!(muted + 5.0 <= text, "{table}: {muted:.0} and {text:.0}");
        }
    }
}
