use egui::{
    Color32, Id, Stroke, Visuals,
    style::{self},
};
use epaint::hex_color;
use serde::{Deserialize, Serialize};

fn srgb_channel_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb_channel(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

// OKLab matrix coefficients from the reference transform (more digits than f32).
#[allow(clippy::excessive_precision)]
pub fn srgb_to_oklch(color: Color32) -> (f32, f32, f32) {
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
pub fn oklch_to_srgb(l: f32, c: f32, h_deg: f32) -> Color32 {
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

    Color32::from_rgb(
        (linear_to_srgb_channel(r) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8,
        (linear_to_srgb_channel(g) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8,
        (linear_to_srgb_channel(b) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8,
    )
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Theme {
    #[serde(skip)]
    pub current: Mode,

    pub dim: ThemeVariant,
    pub bright: ThemeVariant,

    /// The hue behind selection, the cursor, links, and checked boxes.
    pub accent_hue: Palette,

    /// Raised-contrast mode: pure OLED black (`#000000`) in Dark, pure white
    /// (`#FFFFFF`) in Light, and crisper surface/border separation.
    #[serde(default)]
    pub high_contrast: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct ThemeVariant {
    #[serde(with = "color32_hex")]
    pub black: Color32,
    #[serde(with = "color32_hex")]
    pub grey: Color32,
    #[serde(with = "color32_hex")]
    pub red: Color32,
    #[serde(with = "color32_hex")]
    pub green: Color32,
    #[serde(with = "color32_hex")]
    pub yellow: Color32,
    #[serde(with = "color32_hex")]
    pub blue: Color32,
    #[serde(with = "color32_hex")]
    pub magenta: Color32,
    #[serde(with = "color32_hex")]
    pub cyan: Color32,
    #[serde(with = "color32_hex")]
    pub white: Color32,
}

mod color32_hex {
    use egui::Color32;
    use serde::{self, Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(color: &Color32, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let hex = format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b());
        serializer.serialize_str(&hex)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Color32, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let s = s.trim_start_matches('#');
        if s.len() != 6 {
            return Err(serde::de::Error::custom("expected 6 hex digits"));
        }
        let r = u8::from_str_radix(&s[0..2], 16).map_err(serde::de::Error::custom)?;
        let g = u8::from_str_radix(&s[2..4], 16).map_err(serde::de::Error::custom)?;
        let b = u8::from_str_radix(&s[4..6], 16).map_err(serde::de::Error::custom)?;
        Ok(Color32::from_rgb(r, g, b))
    }
}

impl Theme {
    pub fn fg(&self) -> ThemeVariant {
        match self.current {
            Mode::Light => self.dim,
            Mode::Dark => self.bright,
        }
    }

    /// Accent ink (selection, folders, links).
    pub fn accent(&self) -> Color32 {
        match (self.current, self.accent_hue) {
            (Mode::Dark, Palette::Black) | (Mode::Light, Palette::White) => self.neutral_fg(),
            _ => self.fg().get_color(self.accent_hue),
        }
    }

    /// Accent from the background pole, for washes and tints under content.
    pub fn accent_bg(&self) -> Color32 {
        match (self.current, self.accent_hue) {
            (Mode::Dark, Palette::Black) | (Mode::Light, Palette::White) => self.neutral_fg(),
            _ => self.bg().get_color(self.accent_hue),
        }
    }

    /// Destructive ink — theme red.
    pub fn danger(&self) -> Color32 {
        self.fg().red
    }

    pub fn bg(&self) -> ThemeVariant {
        match self.current {
            Mode::Light => self.bright,
            Mode::Dark => self.dim,
        }
    }

    pub fn light(&self) -> bool {
        match self.current {
            Mode::Light => true,
            Mode::Dark => false,
        }
    }

    pub fn dark(&self) -> bool {
        !self.light()
    }

    /// Returns the foreground neutral color i.e. black in light mode, white in
    /// dark mode. Used for text and icons.
    pub fn neutral_fg(&self) -> Color32 {
        match (self.current, self.high_contrast) {
            (Mode::Light, true) => Color32::BLACK,
            (Mode::Dark, true) => Color32::WHITE,
            (Mode::Light, false) => self.bright.black,
            (Mode::Dark, false) => self.dim.white,
        }
    }

    /// Returns the secondary foreground neutral color i.e. off-black in light
    /// mode, off-white in dark mode. Used for de-emphasized foreground elements
    /// like markdown list markers and file tree icons.
    pub fn neutral_fg_secondary(&self) -> Color32 {
        match (self.current, self.high_contrast) {
            (Mode::Light, true) => self.bright.grey.lerp_to_gamma(Color32::BLACK, 0.72),
            (Mode::Dark, true) => self.dim.grey.lerp_to_gamma(Color32::WHITE, 0.72),
            (Mode::Light, false) => self.bright.grey.lerp_to_gamma(self.bright.black, 0.5),
            (Mode::Dark, false) => self.dim.grey.lerp_to_gamma(self.dim.white, 0.5),
        }
    }

    /// Mid neutral (grey) — borders / strokes.
    pub fn neutral(&self) -> Color32 {
        match (self.current, self.high_contrast) {
            (Mode::Light, true) => self.bright.grey.lerp_to_gamma(Color32::BLACK, 0.48),
            (Mode::Dark, true) => self.dim.grey.lerp_to_gamma(Color32::WHITE, 0.45),
            (Mode::Light, false) => self.bright.grey.lerp_to_gamma(self.bright.black, 0.3),
            (Mode::Dark, false) => self.dim.grey.lerp_to_gamma(self.dim.white, 0.25),
        }
    }

    /// Wash amount: rest → `neutral_fg` on hover.
    pub const HOVER_WASH: f32 = 0.05;
    /// Wash amount: rest → `neutral_fg` while pressed.
    pub const PRESS_WASH: f32 = 0.10;

    /// `rest` blended toward `neutral_fg` by `amount` (clamped 0..=1).
    pub fn wash_toward_neutral_fg(&self, rest: Color32, amount: f32) -> Color32 {
        rest.lerp_to_gamma(self.neutral_fg(), amount.clamp(0.0, 1.0))
    }

    /// Tertiary background — controls / raised plates on secondary bg.
    pub fn neutral_bg_tertiary(&self) -> Color32 {
        match (self.current, self.high_contrast) {
            (Mode::Light, true) => self.bright.grey.lerp_to_gamma(Color32::BLACK, 0.32),
            (Mode::Dark, true) => self.dim.grey.lerp_to_gamma(Color32::WHITE, 0.30),
            (Mode::Light, false) => self.bright.grey.lerp_to_gamma(self.bright.black, 0.15),
            (Mode::Dark, false) => self.dim.grey.lerp_to_gamma(self.dim.white, 0.15),
        }
    }

    /// Secondary background — panels / chrome.
    pub fn neutral_bg_secondary(&self) -> Color32 {
        match (self.current, self.high_contrast) {
            (Mode::Light, true) => self.bright.grey.lerp_to_gamma(Color32::BLACK, 0.04),
            (Mode::Dark, true) => self.dim.grey.lerp_to_gamma(Color32::WHITE, 0.05),
            (Mode::Light, false) => self.bright.grey,
            (Mode::Dark, false) => self.dim.grey,
        }
    }

    /// Primary background — editable content / extreme bg.
    pub fn neutral_bg(&self) -> Color32 {
        match (self.current, self.high_contrast) {
            (Mode::Light, true) => Color32::WHITE,
            (Mode::Dark, true) => Color32::BLACK,
            (Mode::Light, false) => self.bright.white,
            (Mode::Dark, false) => self.dim.black,
        }
    }
}

/// Returns the color that, painted at opacity `alpha` over `background`,
/// composites to `target` (`target = alpha·x + (1−alpha)·background`,
/// solved for `x`). Painting the result over a *different* background lets
/// that background show through while keeping the `target` look over
/// `background` — e.g. a code pill that matches its opaque appearance over
/// the page yet lets a selection behind it bleed through. Solved in egui's
/// gamma (sRGB-byte) blend space; channels clamp to `[0, 255]`, so an
/// `alpha` too low to reach `target` degrades gracefully.
pub fn translucent_over(target: Color32, background: Color32, alpha: f32) -> Color32 {
    let a = alpha.clamp(f32::EPSILON, 1.0);
    let solve = |t: u8, b: u8| {
        (((t as f32) - (1.0 - a) * (b as f32)) / a)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        solve(target.r(), background.r()),
        solve(target.g(), background.g()),
        solve(target.b(), background.b()),
        (a * 255.0).round() as u8,
    )
}

/// Accents must reach this APCA lightness contrast (|Lc|) against their
/// mode's page to read as text.
pub const MIN_TEXT_LC: f32 = 50.0;

/// APCA (0.0.98G-4g) lightness contrast of `text` on `background`, as
/// |Lc|, 0 to about 106. Unlike WCAG's ratio it weighs which is text and
/// which is ground, so light-on-dark and dark-on-light score differently.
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

/// Accents keep at most this OKLCH chroma; a tint made for a filled
/// control is too saturated for text.
pub const MAX_TEXT_CHROMA: f32 = 0.20;

/// `color` with its OKLCH chroma capped at `max`, hue and lightness kept.
pub fn capped_chroma(color: Color32, max: f32) -> Color32 {
    let (l, c, h) = srgb_to_oklch(color);
    if c <= max { color } else { oklch_to_srgb(l, max, h) }
}

/// `color`, moved toward black or white (whichever reads better on
/// `background`) just far enough to read as text on it.
pub fn readable_on(color: Color32, background: Color32) -> Color32 {
    let lc = MIN_TEXT_LC;
    if apca(color, background) >= lc {
        return color;
    }
    let target = if apca(Color32::BLACK, background) >= apca(Color32::WHITE, background) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if apca(color.lerp_to_gamma(target, mid), background) >= lc {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    color.lerp_to_gamma(target, hi)
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Palette {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
}

impl ThemeVariant {
    pub fn get_color(&self, p: Palette) -> Color32 {
        match p {
            Palette::Black => self.black,
            Palette::Red => self.red,
            Palette::Green => self.green,
            Palette::Yellow => self.yellow,
            Palette::Blue => self.blue,
            Palette::Magenta => self.magenta,
            Palette::Cyan => self.cyan,
            Palette::White => self.white,
        }
    }

    pub fn get_color_mut(&mut self, p: Palette) -> &mut Color32 {
        match p {
            Palette::Black => &mut self.black,
            Palette::Red => &mut self.red,
            Palette::Green => &mut self.green,
            Palette::Yellow => &mut self.yellow,
            Palette::Blue => &mut self.blue,
            Palette::Magenta => &mut self.magenta,
            Palette::Cyan => &mut self.cyan,
            Palette::White => &mut self.white,
        }
    }
}

impl TryFrom<&str> for Palette {
    type Error = ();

    fn try_from(name: &str) -> Result<Self, Self::Error> {
        match name {
            "black" => Ok(Palette::Black),
            "red" => Ok(Palette::Red),
            "green" => Ok(Palette::Green),
            "yellow" => Ok(Palette::Yellow),
            "blue" => Ok(Palette::Blue),
            "magenta" => Ok(Palette::Magenta),
            "cyan" => Ok(Palette::Cyan),
            "white" => Ok(Palette::White),
            _ => Err(()),
        }
    }
}

impl Theme {
    pub fn default(current: Mode) -> Self {
        Self::mnemonic(current)
    }

    pub fn from_android_material(
        current: Mode, dim: ThemeVariant, bright: ThemeVariant, accent_hue: Palette,
    ) -> Self {
        Self { current, dim, bright, accent_hue, high_contrast: false }.readable()
    }

    /// The theme with each accent moved just far enough to read as text on
    /// its mode's page ([`readable_on`]): `dim` is light mode's ink on
    /// `bright.white`, `bright` dark mode's on `dim.black`.
    pub fn readable(mut self) -> Self {
        let read_on = |v: &mut ThemeVariant, ground: Color32| {
            for c in
                [&mut v.red, &mut v.green, &mut v.yellow, &mut v.blue, &mut v.magenta, &mut v.cyan]
            {
                *c = readable_on(capped_chroma(*c, MAX_TEXT_CHROMA), ground);
            }
        };
        let (light_page, dark_page) = if self.high_contrast {
            (Color32::WHITE, Color32::BLACK)
        } else {
            (self.bright.white, self.dim.black)
        };
        read_on(&mut self.dim, light_page);
        read_on(&mut self.bright, dark_page);
        self
    }

    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.current = mode;
        self
    }

    pub fn with_accent(mut self, accent_hue: Palette) -> Self {
        self.accent_hue = accent_hue;
        self
    }

    pub fn set_high_contrast(&mut self, high: bool) {
        self.high_contrast = high;
    }

    pub fn with_high_contrast(mut self, high: bool) -> Self {
        self.high_contrast = high;
        self
    }

    /// Lockbook's own theme, and the default.
    pub fn mnemonic(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#101010"),
                red: hex_color!("#D83246"),
                green: hex_color!("#00B371"),
                yellow: hex_color!("#CD9900"),
                blue: hex_color!("#207FDF"),
                magenta: hex_color!("#7855AA"),
                cyan: hex_color!("#00B1C2"),
                white: hex_color!("#FFFFFF"),
                grey: hex_color!("#1D1D1D"),
            },
            accent_hue: Palette::Blue,
            bright: ThemeVariant {
                black: hex_color!("#101010"),
                grey: hex_color!("#F6F6F6"),
                red: hex_color!("#FF6E86"),
                green: hex_color!("#67E4B6"),
                yellow: hex_color!("#FFDB70"),
                blue: hex_color!("#66B2FF"),
                magenta: hex_color!("#B092DB"),
                cyan: hex_color!("#6EECF7"),
                white: hex_color!("#FFFFFF"),
            },
            high_contrast: false,
        }
        .readable()
    }

    pub fn apple(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#000000"),
                grey: hex_color!("#1D1D1D"),
                white: hex_color!("#FFFFFF"),
                red: hex_color!("#FF383C"),
                green: hex_color!("#34C759"),
                yellow: hex_color!("#FFCC00"),
                blue: hex_color!("#006BC9"),
                magenta: hex_color!("#CB30E0"),
                cyan: hex_color!("#00C0E8"),
            },
            accent_hue: Palette::Blue,
            bright: ThemeVariant {
                black: hex_color!("#000000"),
                grey: hex_color!("#F6F6F6"),
                white: hex_color!("#FFFFFF"),
                red: hex_color!("#FF4245"),
                green: hex_color!("#30D158"),
                yellow: hex_color!("#FFD600"),
                blue: hex_color!("#0091FF"),
                magenta: hex_color!("#DB34F2"),
                cyan: hex_color!("#3CD3FE"),
            },
            high_contrast: false,
        }
        .readable()
    }

    pub fn apple_macos(current: Mode) -> Self {
        let mut theme = Self::apple(current);
        theme.dim.black = hex_color!("#101010");
        theme.readable()
    }

    pub fn darcula(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#1C1B22"),
                grey: hex_color!("#353745"),
                white: hex_color!("#FFFFFF"),
                red: hex_color!("#CB3A2A"),
                green: hex_color!("#14710A"),
                yellow: hex_color!("#FFB86C"),
                blue: hex_color!("#644AC9"),
                magenta: hex_color!("#A3144D"),
                cyan: hex_color!("#036A96"),
            },
            bright: ThemeVariant {
                black: hex_color!("#1F1F1F"),
                white: hex_color!("#FFFBEB"),
                grey: hex_color!("#CFCFDE"),
                red: hex_color!("#FF5555"),
                green: hex_color!("#50FA7B"),
                yellow: hex_color!("#F1FA8C"),
                blue: hex_color!("#BD93F9"),
                magenta: hex_color!("#FF79C6"),
                cyan: hex_color!("#8BE9FD"),
            },
            accent_hue: Palette::Blue,
            high_contrast: false,
        }
        .readable()
    }

    pub fn intellij(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#1E1F22"),
                grey: hex_color!("#2B2D30"),
                white: hex_color!("#DFE1E5"),
                red: hex_color!("#DB5860"),
                green: hex_color!("#59A869"),
                yellow: hex_color!("#C56823"),
                blue: hex_color!("#3574F0"),
                magenta: hex_color!("#871094"),
                cyan: hex_color!("#00627A"),
            },
            bright: ThemeVariant {
                black: hex_color!("#27282E"),
                grey: hex_color!("#EBECF0"),
                white: hex_color!("#FFFFFF"),
                red: hex_color!("#FF6B68"),
                green: hex_color!("#A5C261"),
                yellow: hex_color!("#CC7832"),
                blue: hex_color!("#6897BB"),
                magenta: hex_color!("#9876AA"),
                cyan: hex_color!("#A9B7C6"),
            },
            accent_hue: Palette::Blue,
            high_contrast: false,
        }
        .readable()
    }

    pub fn vscode(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#1E1E1E"),
                grey: hex_color!("#333333"),
                white: hex_color!("#ffffff"),
                red: hex_color!("#D0372D"),
                green: hex_color!("#377E22"),
                yellow: hex_color!("#6F5529"),
                blue: hex_color!("#0000F5"),
                magenta: hex_color!("#96261F"),
                cyan: hex_color!("#3478C6"),
            },
            bright: ThemeVariant {
                black: hex_color!("#000000"),
                grey: hex_color!("#F3F3F3"),
                white: hex_color!("#FFFFFF"),
                red: hex_color!("#D0372D"),
                green: hex_color!("#6BA456"),
                yellow: hex_color!("#DCDCAF"),
                blue: hex_color!("#679BD1"),
                magenta: hex_color!("#C5947C"),
                cyan: hex_color!("#3478C6"),
            },
            accent_hue: Palette::Cyan,
            high_contrast: false,
        }
        .readable()
    }

    pub fn catppuccin(current: Mode) -> Self {
        Self {
            current,
            bright: ThemeVariant {
                black: hex_color!("#4c4f69"),
                grey: hex_color!("#e6e9ef"),
                white: hex_color!("#eff1f5"),
                red: hex_color!("#f38ba8"),
                green: hex_color!("#a6e3a1"),
                yellow: hex_color!("#f9e2af"),
                blue: hex_color!("#89b4fa"),
                magenta: hex_color!("#eba0ac"),
                cyan: hex_color!("#94e2d5"),
            },
            dim: ThemeVariant {
                black: hex_color!("#11111b"),
                grey: hex_color!("#1e1e2e"),
                white: hex_color!("#cdd6f4"),
                red: hex_color!("#d20f39"),
                green: hex_color!("#40a02b"),
                yellow: hex_color!("#df8e1d"),
                blue: hex_color!("#1e66f5"),
                magenta: hex_color!("#e64553"),
                cyan: hex_color!("#179299"),
            },
            accent_hue: Palette::Red,
            high_contrast: false,
        }
        .readable()
    }
}

pub trait ThemeExt {
    fn set_lb_theme(&self, t: Theme);
    fn get_lb_theme(&self) -> Theme;
}

impl ThemeExt for egui::Context {
    fn set_lb_theme(&self, t: Theme) {
        self.memory_mut(|m| m.data.insert_temp(Id::unique("theme"), t));
        self.set_visuals(t.base_visuals());
    }

    fn get_lb_theme(&self) -> Theme {
        self.memory_mut(|m| m.data.get_temp(Id::unique("theme")))
            .unwrap()
    }
}

impl Theme {
    fn base_visuals(&self) -> egui::Visuals {
        let mut base = egui::Visuals {
            dark_mode: self.current == Mode::Dark,
            override_text_color: None,
            window_fill: self.neutral_bg_secondary(),
            extreme_bg_color: self.neutral_bg(),
            selection: {
                let accent = self.accent();
                let paper = self.neutral_bg();
                style::Selection {
                    bg_fill: paper.lerp_to_gamma(accent, 0.25),
                    // In egui, `selection.stroke.color` is painted as the
                    // selected text color (and TextEdit caret), so it needs
                    // full foreground contrast over `bg_fill`.
                    stroke: Stroke::new(1.0_f32, self.neutral_fg()),
                }
            },
            hyperlink_color: self.accent(),
            faint_bg_color: self.neutral_bg_secondary(),
            code_bg_color: self.neutral_bg_secondary(),
            warn_fg_color: self.fg().yellow,
            error_fg_color: self.fg().red,
            panel_fill: self.neutral_bg_secondary(),
            ..if self.current == Mode::Light { Visuals::light() } else { Visuals::dark() }
        };

        base.widgets.noninteractive.bg_fill = self.neutral_bg_tertiary();
        base.widgets.noninteractive.weak_bg_fill = self.neutral_bg_tertiary();
        base.widgets.noninteractive.fg_stroke.color = self.neutral_fg();
        base.widgets.noninteractive.bg_stroke.color = self.neutral();

        base.widgets.inactive.bg_fill = self.neutral_bg_tertiary();
        base.widgets.inactive.weak_bg_fill = self.neutral_bg_tertiary();
        base.widgets.inactive.fg_stroke.color = self.neutral_fg();
        base.widgets.inactive.bg_stroke.color = self.neutral();

        // Hover/press are programmatic ink washes on the resting control plate
        // (tertiary), not a jump to `neutral()` hairline grey.
        let control_rest = self.neutral_bg_tertiary();
        base.widgets.hovered.bg_fill = self.wash_toward_neutral_fg(control_rest, Self::HOVER_WASH);
        base.widgets.hovered.weak_bg_fill =
            self.wash_toward_neutral_fg(control_rest, Self::HOVER_WASH);
        base.widgets.hovered.fg_stroke.color = self.neutral_fg();
        base.widgets.hovered.bg_stroke.color = self.neutral();

        base.widgets.active.bg_fill = self.wash_toward_neutral_fg(control_rest, Self::PRESS_WASH);
        base.widgets.active.weak_bg_fill =
            self.wash_toward_neutral_fg(control_rest, Self::PRESS_WASH);
        base.widgets.active.fg_stroke.color = self.neutral_fg();
        base.widgets.active.bg_stroke.color = self.neutral();

        base.widgets.open.bg_fill = self.neutral_bg_tertiary();
        base.widgets.open.weak_bg_fill = self.neutral_bg_tertiary();
        base.widgets.open.fg_stroke.color = self.neutral_fg();
        base.widgets.open.bg_stroke.color = self.neutral();

        base
    }
}

/// Deterministic palette for a username — FNV-like rolling hash picks one of
/// six hues so a user has a stable color across sessions without persistence.
pub fn username_color(name: &str) -> Palette {
    const COLORS: [Palette; 6] = [
        Palette::Red,
        Palette::Green,
        Palette::Yellow,
        Palette::Blue,
        Palette::Magenta,
        Palette::Cyan,
    ];
    let hash = name
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    COLORS[hash as usize % COLORS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Composite `src` over `dst` the way egui blends premultiplied colors
    /// in gamma space: `out = src_premul + (1 − src_a)·dst`.
    fn over(src: Color32, dst: Color32) -> [u8; 3] {
        let sa = src.a() as f32 / 255.0;
        let f = |s: u8, d: u8| (s as f32 + (1.0 - sa) * d as f32).round() as u8;
        [f(src.r(), dst.r()), f(src.g(), dst.g()), f(src.b(), dst.b())]
    }

    /// `translucent_over` must reproduce `target` when composited back over
    /// `background` — verified for the actual code-pill colors in both
    /// themes so clamping never silently shifts the unselected look.
    #[test]
    fn translucent_over_round_trips_code_pill() {
        for (label, mode) in [("light", Mode::Light), ("dark", Mode::Dark)] {
            let theme = Theme::default(mode);
            let target = theme.neutral_bg_secondary();
            let bg = theme.neutral_bg();
            let x = translucent_over(target, bg, 0.5);
            let got = over(x, bg);
            for (g, t) in got.iter().zip([target.r(), target.g(), target.b()]) {
                assert!(
                    (*g as i32 - t as i32).abs() <= 2,
                    "{label}: composite {got:?} != target {:?}",
                    [target.r(), target.g(), target.b()]
                );
            }
        }
    }

    #[test]
    fn theme_accents_read_on_the_page() {
        let themes: [fn(Mode) -> Theme; 7] = [
            Theme::default,
            Theme::apple,
            Theme::apple_macos,
            Theme::darcula,
            Theme::intellij,
            Theme::vscode,
            Theme::catppuccin,
        ];
        for make in themes {
            for mode in [Mode::Light, Mode::Dark] {
                let theme = make(mode);
                let ground = theme.neutral_bg();
                for palette in [
                    Palette::Red,
                    Palette::Green,
                    Palette::Yellow,
                    Palette::Blue,
                    Palette::Magenta,
                    Palette::Cyan,
                ] {
                    assert!(apca(theme.fg().get_color(palette), ground) >= MIN_TEXT_LC);
                }
            }
        }
    }

    /// Every accent sits under the chroma cap after `readable()`, and a
    /// second pass leaves the theme as it is.
    #[test]
    fn theme_accents_stay_under_the_chroma_cap() {
        let themes: [fn(Mode) -> Theme; 7] = [
            Theme::default,
            Theme::apple,
            Theme::apple_macos,
            Theme::darcula,
            Theme::intellij,
            Theme::vscode,
            Theme::catppuccin,
        ];
        for make in themes {
            for mode in [Mode::Light, Mode::Dark] {
                let theme = make(mode);
                let again = theme.readable();
                for v in [theme.dim, theme.bright] {
                    for c in [v.red, v.green, v.yellow, v.blue, v.magenta, v.cyan] {
                        assert!(srgb_to_oklch(c).1 <= MAX_TEXT_CHROMA + 0.002);
                    }
                }
                for (a, b) in [(theme.dim, again.dim), (theme.bright, again.bright)] {
                    assert_eq!(
                        [a.red, a.green, a.yellow, a.blue, a.magenta, a.cyan],
                        [b.red, b.green, b.yellow, b.blue, b.magenta, b.cyan]
                    );
                }
            }
        }
    }

    #[test]
    fn system_accents_adjust_to_read_as_text() {
        let light_accents = [
            hex_color!("#FF383C"),
            hex_color!("#FF8D28"),
            hex_color!("#FFCC00"),
            hex_color!("#34C759"),
            hex_color!("#0088FF"),
            hex_color!("#CB30E0"),
            hex_color!("#FF2D55"),
            hex_color!("#8E8E93"),
        ];
        let dark_accents = [
            hex_color!("#FF4245"),
            hex_color!("#FF9230"),
            hex_color!("#FFD600"),
            hex_color!("#30D158"),
            hex_color!("#0091FF"),
            hex_color!("#DB34F2"),
            hex_color!("#FF375F"),
            hex_color!("#8E8E93"),
        ];

        let theme = Theme::apple(Mode::Light);
        for (accents, ground) in
            [(light_accents, theme.bright.grey), (dark_accents, theme.dim.grey)]
        {
            for accent in accents {
                assert!(apca(readable_on(accent, ground), ground) >= MIN_TEXT_LC);
            }
        }
        // one that already reads is left alone
        assert_eq!(readable_on(theme.dim.blue, theme.bright.grey), theme.dim.blue);
    }

    #[test]
    fn monochrome_accent_stays_visible_in_both_modes() {
        let dark_ink = Theme::default(Mode::Dark).with_accent(Palette::Black);
        assert_eq!(dark_ink.accent(), dark_ink.neutral_fg());
        assert_eq!(dark_ink.accent_bg(), dark_ink.neutral_fg());
        assert!(apca(dark_ink.accent(), dark_ink.neutral_bg()) >= MIN_TEXT_LC);

        let light_white = Theme::default(Mode::Light).with_accent(Palette::White);
        assert_eq!(light_white.accent(), light_white.neutral_fg());
        assert_eq!(light_white.accent_bg(), light_white.neutral_fg());
        assert!(apca(light_white.accent(), light_white.neutral_bg()) >= MIN_TEXT_LC);
    }

    #[test]
    fn high_contrast_uses_pure_poles_and_raised_borders() {
        let themes: [fn(Mode) -> Theme; 7] = [
            Theme::default,
            Theme::apple,
            Theme::apple_macos,
            Theme::darcula,
            Theme::intellij,
            Theme::vscode,
            Theme::catppuccin,
        ];
        for make in themes {
            let dark_std = make(Mode::Dark);
            assert!(!dark_std.high_contrast);
            let dark_hc = dark_std.with_high_contrast(true);
            assert!(dark_hc.high_contrast);
            assert_eq!(dark_hc.neutral_bg(), Color32::BLACK, "HC Dark neutral_bg must be #000000");
            assert_eq!(dark_hc.neutral_fg(), Color32::WHITE, "HC Dark neutral_fg must be #FFFFFF");
            assert!(
                dark_hc.neutral_bg_tertiary().r() > dark_std.neutral_bg_tertiary().r()
                    || dark_hc.neutral_bg_tertiary().g() > dark_std.neutral_bg_tertiary().g()
                    || dark_hc.neutral_bg_tertiary().b() > dark_std.neutral_bg_tertiary().b(),
                "HC Dark border/tertiary should step higher against pure black"
            );
            assert!(apca(dark_hc.neutral_fg(), dark_hc.neutral_bg()) >= MIN_TEXT_LC);
            assert!(apca(dark_hc.neutral_fg_secondary(), dark_hc.neutral_bg()) >= MIN_TEXT_LC);

            let mut light_hc = make(Mode::Light);
            let light_std = light_hc;
            light_hc.set_high_contrast(true);
            assert!(light_hc.high_contrast);
            assert_eq!(
                light_hc.neutral_bg(),
                Color32::WHITE,
                "HC Light neutral_bg must be #FFFFFF"
            );
            assert_eq!(
                light_hc.neutral_fg(),
                Color32::BLACK,
                "HC Light neutral_fg must be #000000"
            );
            assert!(
                light_hc.neutral_bg_tertiary().r() < light_std.neutral_bg_tertiary().r()
                    || light_hc.neutral_bg_tertiary().g() < light_std.neutral_bg_tertiary().g()
                    || light_hc.neutral_bg_tertiary().b() < light_std.neutral_bg_tertiary().b(),
                "HC Light border/tertiary should step crisper against pure white"
            );
            assert!(apca(light_hc.neutral_fg(), light_hc.neutral_bg()) >= MIN_TEXT_LC);
            assert!(apca(light_hc.neutral_fg_secondary(), light_hc.neutral_bg()) >= MIN_TEXT_LC);
        }

        // Old serialized themes lacking `high_contrast` deserialize cleanly to `false`.
        let serialized = serde_json::to_string(&Theme::default(Mode::Dark)).unwrap();
        let mut val: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        val.as_object_mut().unwrap().remove("high_contrast");
        let parsed: Theme = serde_json::from_value(val).unwrap();
        assert!(!parsed.high_contrast);
    }
}
