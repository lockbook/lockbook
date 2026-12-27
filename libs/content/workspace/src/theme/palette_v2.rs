use egui::{
    Color32, Id, Stroke, Visuals,
    style::{self},
};
use epaint::hex_color;
use serde::{Deserialize, Serialize};

use crate::style::color::{oklch_to_srgb, srgb_to_oklch};
use lb_ui::color::{Accent, Colors, Hue, HueColors};
pub use lb_ui::color::{Mode, apca};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Theme {
    #[serde(skip)]
    pub current: Mode,

    pub dim: ThemeVariant,
    pub bright: ThemeVariant,

    /// The hue behind selection, the cursor, links, and checked boxes.
    pub accent_hue: Palette,

    /// The design system's colors, which the fields above were filled from.
    /// Unset for themes that set those fields themselves, as on mobile.
    #[serde(skip)]
    pub colors: Option<Colors>,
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

    /// Accent for text and icons on the page: links, status, focus.
    pub fn accent(&self) -> Color32 {
        if let Some(c) = &self.colors {
            return c.accent().on_page;
        }
        self.fg().get_color(self.accent_hue)
    }

    /// Accent from the background pole, for washes and tints under content.
    pub fn accent_bg(&self) -> Color32 {
        if let Some(c) = &self.colors {
            return c.accent().fill;
        }
        self.bg().get_color(self.accent_hue)
    }

    /// [`Theme::fg`] for text on a panel, a control or a tint, where the color
    /// that reads on the page may not.
    pub fn on_raised(&self, p: Palette) -> Color32 {
        self.derived(p)
            .map_or(self.fg().get_color(p), |c| c.on_raised)
    }

    /// A hue to fill shapes with: buttons, switches, dots, bars. For text and
    /// icons use [`Theme::fg`], which is darkened or lightened to read as text.
    pub fn fill(&self, p: Palette) -> Color32 {
        self.derived(p).map_or(self.fg().get_color(p), |c| c.fill)
    }

    /// Text and marks on [`Theme::fill`].
    pub fn on_fill(&self, p: Palette) -> Color32 {
        self.derived(p).map_or(self.neutral_bg(), |c| c.on_fill)
    }

    /// The background of a tag or a pill, and the text on it.
    pub fn tint(&self, p: Palette) -> (Color32, Color32) {
        if let Some(c) = self.derived(p) {
            return (c.tint, c.on_raised);
        }
        let ink = self.fg().get_color(p);
        let tint = self.neutral_bg_secondary().lerp_to_gamma(ink, 0.1);
        (tint, readable_on(ink, tint))
    }

    /// The design system's colors for `p`, on a theme that has them.
    pub fn derived(&self, p: Palette) -> Option<HueColors> {
        self.colors.map(|c| c.with_accent(p.into()).accent())
    }

    pub fn accent_fill(&self) -> Color32 {
        self.fill(self.accent_hue)
    }

    pub fn on_accent_fill(&self) -> Color32 {
        self.on_fill(self.accent_hue)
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
        match self.current {
            Mode::Light => self.bright.black,
            Mode::Dark => self.dim.white,
        }
    }

    /// Returns the secondary foreground neutral color i.e. off-black in light
    /// mode, off-white in dark mode. Used for de-emphasized foreground elements
    /// like markdown list markers and file tree icons.
    pub fn neutral_fg_secondary(&self) -> Color32 {
        if let Some(c) = &self.colors {
            return c.neutral.muted;
        }
        match self.current {
            Mode::Light => self.bright.grey.lerp_to_gamma(self.bright.black, 0.5),
            Mode::Dark => self.dim.grey.lerp_to_gamma(self.dim.white, 0.5),
        }
    }

    /// Mid neutral (grey) — borders / strokes.
    pub fn neutral(&self) -> Color32 {
        if let Some(c) = &self.colors {
            return c.neutral.outline;
        }
        match self.current {
            Mode::Light => self.bright.grey.lerp_to_gamma(self.bright.black, 0.3),
            Mode::Dark => self.dim.grey.lerp_to_gamma(self.dim.white, 0.25),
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
        if let Some(c) = &self.colors {
            return c.neutral.control;
        }
        match self.current {
            Mode::Light => self.bright.grey.lerp_to_gamma(self.bright.black, 0.15),
            Mode::Dark => self.dim.grey.lerp_to_gamma(self.dim.white, 0.15),
        }
    }

    /// The unfilled part of a bar. Quieter than a line, or an empty bar looks
    /// full.
    pub fn track(&self) -> Color32 {
        match &self.colors {
            Some(c) => c.neutral.pressed,
            None => self.neutral_bg_tertiary(),
        }
    }

    /// Dividers and table lines.
    pub fn hairline(&self) -> Color32 {
        match &self.colors {
            Some(c) => c.neutral.outline,
            None => self.neutral_bg_tertiary(),
        }
    }

    /// Behind found words and matching brackets.
    pub fn match_bg(&self) -> Color32 {
        match &self.colors {
            Some(c) => c.neutral.pressed,
            None => self.neutral_bg_tertiary(),
        }
    }

    /// Hints and unavailable controls.
    pub fn placeholder(&self) -> Color32 {
        match &self.colors {
            Some(c) => c.neutral.muted,
            None => self.neutral(),
        }
    }

    /// Secondary background — panels / chrome.
    pub fn neutral_bg_secondary(&self) -> Color32 {
        match self.current {
            Mode::Light => self.bright.grey,
            Mode::Dark => self.dim.grey,
        }
    }

    /// Primary background — editable content / extreme bg.
    pub fn neutral_bg(&self) -> Color32 {
        match self.current {
            Mode::Light => self.bright.white,
            Mode::Dark => self.dim.black,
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

impl Palette {
    /// The hue this names; none for black and white.
    pub const fn hue(self) -> Option<Hue> {
        match self {
            Self::Red => Some(Hue::Red),
            Self::Green => Some(Hue::Green),
            Self::Yellow => Some(Hue::Yellow),
            Self::Blue => Some(Hue::Blue),
            Self::Magenta => Some(Hue::Magenta),
            Self::Cyan => Some(Hue::Cyan),
            Self::Black | Self::White => None,
        }
    }
}

/// Black and white are the theme's own text color.
impl From<Palette> for Accent {
    fn from(p: Palette) -> Self {
        p.hue().map_or(Self::Mono, Self::Hue)
    }
}

impl From<Accent> for Palette {
    fn from(accent: Accent) -> Self {
        match accent {
            Accent::Mono => Self::Black,
            Accent::Hue(hue) => hue.into(),
        }
    }
}

impl From<Hue> for Palette {
    fn from(hue: Hue) -> Self {
        match hue {
            Hue::Red => Self::Red,
            Hue::Green => Self::Green,
            Hue::Yellow => Self::Yellow,
            Hue::Blue => Self::Blue,
            Hue::Magenta => Self::Magenta,
            Hue::Cyan => Self::Cyan,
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
        Self { current, dim, bright, accent_hue, colors: None }.readable()
    }

    /// A theme that paints with the design system's colors.
    pub fn from_colors(colors: Colors) -> Self {
        let [light, dark] = [Mode::Light, Mode::Dark]
            .map(|mode| if mode == colors.mode { colors } else { colors.with_mode(mode) });
        let texts = |c: &Colors| Hue::ALL.map(|h| c.hue(h).on_page);
        let fills = |c: &Colors| Hue::ALL.map(|h| c.hue(h).fill);
        // `dim` is light mode's text and dark mode's fills; `bright` the reverse
        let (dim, bright) = match colors.mode {
            Mode::Light => (texts(&light), fills(&light)),
            Mode::Dark => (fills(&dark), texts(&dark)),
        };
        let variant = |[red, green, yellow, blue, magenta, cyan]: [Color32; 6]| ThemeVariant {
            red,
            green,
            yellow,
            blue,
            magenta,
            cyan,
            black: dark.neutral.page,
            grey: dark.neutral.panel,
            white: dark.neutral.text,
        };
        Self {
            current: colors.mode,
            dim: variant(dim),
            bright: ThemeVariant {
                black: light.neutral.text,
                grey: light.neutral.panel,
                white: light.neutral.page,
                ..variant(bright)
            },
            accent_hue: colors.accent.into(),
            colors: Some(colors),
        }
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
        let (light_page, dark_page) = (self.bright.white, self.dim.black);
        read_on(&mut self.dim, light_page);
        read_on(&mut self.bright, dark_page);
        self
    }

    pub fn with_mode(mut self, mode: Mode) -> Self {
        if let Some(c) = self.colors {
            return Self::from_colors(c.with_mode(mode));
        }
        self.current = mode;
        self
    }

    pub fn with_accent(mut self, accent_hue: Palette) -> Self {
        self.accent_hue = accent_hue;
        self.colors = self.colors.map(|c| c.with_accent(accent_hue.into()));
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
            colors: None,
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
            colors: None,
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
            colors: None,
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
            colors: None,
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
            colors: None,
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
            colors: None,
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
            selection: style::Selection {
                bg_fill: match &self.colors {
                    Some(c) => c.accent().selection,
                    None => self.neutral_bg().lerp_to_gamma(self.accent(), 0.25),
                },
                // In egui, `selection.stroke.color` is painted as the
                // selected text color (and TextEdit caret), so it needs
                // full foreground contrast over `bg_fill`.
                stroke: Stroke::new(1.0_f32, self.neutral_fg()),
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

        // Hover/press are small steps from the resting control plate
        // (tertiary), not a jump to `neutral()` hairline grey.
        let (hovered, pressed) = match &self.colors {
            Some(c) => (c.neutral.hovered, c.neutral.pressed),
            None => {
                let rest = self.neutral_bg_tertiary();
                (
                    self.wash_toward_neutral_fg(rest, Self::HOVER_WASH),
                    self.wash_toward_neutral_fg(rest, Self::PRESS_WASH),
                )
            }
        };
        base.widgets.hovered.bg_fill = hovered;
        base.widgets.hovered.weak_bg_fill = hovered;
        base.widgets.hovered.fg_stroke.color = self.neutral_fg();
        base.widgets.hovered.bg_stroke.color = self.neutral();

        base.widgets.active.bg_fill = pressed;
        base.widgets.active.weak_bg_fill = pressed;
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

    /// The app names accents with [`Palette`], and lb-ui with its own types.
    #[test]
    fn an_accent_is_the_color_it_names() {
        for (name, seed) in lb_ui::color::Seed::ALL {
            let theme = Theme::from_colors(Colors::derive(seed, Mode::Dark, Default::default()));
            for hue in Hue::ALL {
                let picked = theme.with_accent(hue.into());
                assert_eq!(picked.accent(), theme.fg().get_color(hue.into()), "{name}");
                assert_eq!(picked.accent_fill(), theme.fill(hue.into()), "{name}");
                assert_eq!(picked.with_mode(Mode::Dark).accent(), picked.accent(), "{name}");
            }
            let neutral = theme.with_accent(Palette::Black);
            assert_eq!(neutral.accent(), theme.neutral_fg(), "{name}");
            assert_eq!(neutral.on_accent_fill(), theme.neutral_bg(), "{name}");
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
}
