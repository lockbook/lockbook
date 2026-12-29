//! The color rules. A [`Theme`] supplies the colors, for light and dark apart:
//! a page, a text color, and six hues, as its author published them. The app
//! only decides how far things sit from the page.
//!
//! Every distance is in points of text contrast ([`apca`]), always measured
//! against the plain page. A color used as text must *score* enough points. A
//! background *costs* the text on it some, and costs any text the same, so no
//! code has to know what will sit on what.
//!
//! One point near black is a much bigger visible change than one near white,
//! which is why the modes have their own numbers. Lightness would even them
//! out, but steps of it vanish on a pure black page.
//!
//! Each number below says what bounds it. To change one, look at every theme
//! in both modes: most bounds come from the worst theme, not the default.

use crate::theme::palette_v2::Mode;
use egui::Color32;

pub use crate::theme::palette_v2::{Theme, ThemeExt};

/// A number for each mode.
pub struct PerMode {
    pub light: f32,
    pub dark: f32,
}

impl PerMode {
    pub fn of(&self, mode: Mode) -> f32 {
        match mode {
            Mode::Light => self.light,
            Mode::Dark => self.dark,
        }
    }
}

/// What colored text scores at least. Lower is more colorful, higher is easier
/// to read; standard contrast wants the most color that most people can read.
/// - Light, above: yellow is already browner at 55 and brown at 60.
/// - Dark, above: red and purple go pale, for little gain.
/// - Below: at 50, green, yellow and cyan are down to about 40 on a tint.
pub const TEXT: PerMode = PerMode { light: 50.0, dark: 50.0 };

/// What quiet grey text scores: anything secondary that must still be read or
/// found, so also placeholders, disabled icons, and checkbox outlines.
/// - Light, below: at 50 it looks disabled.
/// - Dark, above: at 60 it competes with body text, worst in VS Code.
/// - Dark, below: at 30 to 42 it was hard to read.
pub const QUIET: PerMode = PerMode { light: 60.0, dark: 50.0 };

/// What a line costs: every border, divider, and outline, and the track of a
/// switch or progress bar. A line separates things; what must be read or found
/// takes [`QUIET`] instead.
/// - Above: at 36 and 16, a table turns into a grid that competes with its text.
/// - Below: at 16 and 6, text fields and the selected segment of a switcher
///   lose their edges.
pub const LINE: PerMode = PerMode { light: 24.0, dark: 10.0 };

/// What one step off the page costs. Sidebars, code blocks, and chat messages
/// are one step off the page; a grey button, one step off what it sits on.
/// Smaller is calmer; it has to stay visible.
/// - Light, below: hover is lost at 1 and easy to miss at 2; 3 works, with
///   less margin on a poor screen.
/// - Light, above: at 8 the selected file is heavy, worst in Catppuccin.
/// - Dark, above: at 2 and up, the sidebar reads as a light grey panel.
/// - Dark, below: at 1, hover in Dracula is already faint.
pub const STEP: PerMode = PerMode { light: 4.0, dark: 1.0 };

/// Steps from an item's own rest while hovered.
pub const HOVER: f32 = 1.0;
/// Steps from an item's own rest while pressed, or for as long as it's
/// selected.
pub const PRESS: f32 = 2.0;

/// What a tint costs before its color is added: highlights, link pills, front
/// matter tags, and selection.
/// - Above: at 12, selection is intense; in dark, so is everything at 8, and
///   link text on a pill drops to 42.
/// - Light, below: tints fade, and at 8 selection is already faint on code.
/// - Dark, below: not explored; 4 is easy to see in every theme.
pub const TINT: PerMode = PerMode { light: 8.0, dark: 4.0 };

/// The OKLCH chroma added to a tint, up to the source color's own and to what
/// the screen can show there. It keeps hues and themes equally strong.
/// - Above: in light, green and cyan turn neon at 0.075. With no limit in dark,
///   IntelliJ's selection is a vivid royal blue.
/// - Below: Dracula's light highlight goes from gold to dull, and dark tints
///   turn grey by 0.03.
pub const TINT_COLOR: PerMode = PerMode { light: 0.05, dark: 0.075 };

/// OKLCH lightness per step of a solid fill, which is too far from the page to
/// count in points.
/// - Below: at 0.02, hover is lost on strong colors.
/// - Above: at 0.06, pressed reds turn maroon and dark accents turn pastel.
pub const SOLID_STEP: f32 = 0.04;

/// APCA (0.0.98G-4g) lightness contrast of `text` on `background`, as |Lc|, 0
/// to about 106. It weighs which is text and which is ground, so light-on-dark
/// and dark-on-light score differently.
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

/// The first of `at`'s colors, from 0 to 1, that is far enough, for one that
/// only gets farther.
pub(crate) fn nearest(at: impl Fn(f32) -> Color32, enough: impl Fn(Color32) -> bool) -> Color32 {
    let (mut near, mut far) = (0.0f32, 1.0f32);
    for _ in 0..12 {
        let mid = (near + far) / 2.0;
        if enough(at(mid)) {
            far = mid;
        } else {
            near = mid;
        }
    }
    at(far)
}

/// `color` with only its lightness moved, away from `page`, just far enough to
/// score `points` on it. Mixing in white or black would fade it more.
pub(crate) fn score_on(color: Color32, page: Color32, points: f32) -> Color32 {
    if apca(color, page) >= points {
        return color;
    }
    let (l, c, h) = srgb_to_oklch(color);
    let end = if srgb_to_oklch(page).0 > 0.5 { 0.0 } else { 1.0 };
    nearest(|t| oklch_to_srgb(l + (end - l) * t, c, h), |color| apca(color, page) >= points)
}

// Old names, until the last of their callers is on the rules.
pub const FG_HOVER: f32 = Theme::HOVER_WASH;
pub const FG_PRESS: f32 = Theme::PRESS_WASH;
pub const QUIET_PLATE_HOVER: f32 = 0.12;
pub const QUIET_PLATE_PRESS: f32 = 0.18;
pub const BG_HOVER: f32 = 0.16;
pub const BG_PRESS: f32 = 0.24;
pub const CHIP_DISMISS_PRESS: f32 = 0.30;
pub const STROKE_EMPHASIS: f32 = 0.40;

pub fn hue_wash(theme: &Theme, p: crate::theme::palette_v2::Palette) -> Color32 {
    theme.tint(theme.ink(p))
}

pub fn readable_on(color: Color32, background: Color32) -> Color32 {
    score_on(color, background, TEXT.light)
}

// OKLCH ↔ sRGB (Björn Ottosson).

fn srgb_channel_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb_channel(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

// OKLab matrix coefficients from the reference transform (more digits than f32).
#[allow(clippy::excessive_precision)]
pub(crate) fn srgb_to_oklch(color: Color32) -> (f32, f32, f32) {
    let r = srgb_channel_to_linear(color.r() as f32 / 255.0);
    let g = srgb_channel_to_linear(color.g() as f32 / 255.0);
    let b = srgb_channel_to_linear(color.b() as f32 / 255.0);

    let l_ = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m_ = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s_ = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

    let l_ = l_.cbrt();
    let m_ = m_.cbrt();
    let s_ = s_.cbrt();

    let l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
    let a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
    let b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;

    let c = (a * a + b * b).sqrt();
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    (l, c, h)
}

#[allow(clippy::excessive_precision)]
fn oklch_to_linear(l: f32, c: f32, h_deg: f32) -> [f32; 3] {
    let h = h_deg.to_radians();
    let a = c * h.cos();
    let b = c * h.sin();

    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;

    let l_ = l_ * l_ * l_;
    let m_ = m_ * m_ * m_;
    let s_ = s_ * s_ * s_;

    [
        4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
    ]
}

/// The color at lightness `l` and hue `h_deg`, with as much of the chroma `c`
/// as the screen can show there.
pub(crate) fn oklch_to_srgb(l: f32, c: f32, h_deg: f32) -> Color32 {
    let l = l.clamp(0.0, 1.0);
    let shows = |c: f32| {
        oklch_to_linear(l, c, h_deg)
            .iter()
            .all(|v| (-0.0005..=1.0005).contains(v))
    };
    let c = if shows(c) {
        c
    } else {
        let (mut in_reach, mut out) = (0.0f32, c);
        for _ in 0..12 {
            let mid = (in_reach + out) / 2.0;
            if shows(mid) {
                in_reach = mid;
            } else {
                out = mid;
            }
        }
        in_reach
    };
    let [r, g, b] =
        oklch_to_linear(l, c, h_deg).map(|v| (linear_to_srgb_channel(v) * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}
