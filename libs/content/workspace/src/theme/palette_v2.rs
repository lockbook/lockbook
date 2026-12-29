use egui::{
    Color32, Id, Stroke, Visuals,
    style::{self},
};
use epaint::hex_color;
use serde::{Deserialize, Serialize};

use crate::style::color::{
    HOVER, LINE, PRESS, QUIET, SOLID_STEP, STEP, TEXT, TINT, TINT_COLOR, apca, nearest,
    oklch_to_srgb, score_on, srgb_to_oklch,
};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Theme {
    #[serde(skip)]
    pub current: Mode,

    pub dim: ThemeVariant,
    pub bright: ThemeVariant,

    /// The hue behind selection, the cursor, links, and checked boxes.
    /// Black is the theme's own text color.
    pub accent_hue: Palette,
}

/// Each mode's colors, across two variants: light text and hues are `dim`'s on
/// the `bright` white page, with `bright` black for body text; dark is the
/// other way around.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct ThemeVariant {
    #[serde(with = "color32_hex")]
    pub black: Color32,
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

    /// `hue` as text on the page.
    pub fn ink(&self, hue: Palette) -> Color32 {
        match hue {
            Palette::Black => self.neutral_fg(),
            hue => self.fg().get_color(hue),
        }
    }

    /// Accent ink (folders, links).
    pub fn accent(&self) -> Color32 {
        self.ink(self.accent_hue)
    }

    /// The selection's highlight: one opaque color, whatever it lies over.
    pub fn selection(&self) -> Color32 {
        self.tint(self.accent())
    }

    /// The highlight for what would hide it, like an image: goes over it.
    pub fn selection_tint(&self) -> Color32 {
        self.accent().gamma_multiply(0.3)
    }

    /// Destructive ink — theme red.
    pub fn danger(&self) -> Color32 {
        self.fg().red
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

    /// Quiet grey text ([`QUIET`]), for de-emphasized foreground elements like
    /// markdown list markers and file tree icons.
    pub fn neutral_fg_secondary(&self) -> Color32 {
        let (page, text) = (self.neutral_bg(), self.neutral_fg());
        let score = QUIET.of(self.current);
        nearest(|t| page.lerp_to_gamma(text, t), |grey| apca(grey, page) >= score)
    }

    /// The grey of borders, dividers, outlines, and tracks ([`LINE`]).
    pub fn neutral(&self) -> Color32 {
        self.farther(self.neutral_bg(), LINE.of(self.current))
    }

    /// Secondary background — panels / chrome, one step off the page.
    pub fn neutral_bg_secondary(&self) -> Color32 {
        self.step(self.neutral_bg(), 1.0)
    }

    /// `ground`, `steps` farther from the page ([`STEP`]).
    pub fn step(&self, ground: Color32, steps: f32) -> Color32 {
        if steps <= 0.0 { ground } else { self.farther(ground, steps * STEP.of(self.current)) }
    }

    /// `ground` moved away from the page until it costs `points` more, which
    /// is black text's to lose in light mode and white text's in dark.
    fn farther(&self, ground: Color32, points: f32) -> Color32 {
        let pole = match self.current {
            Mode::Light => Color32::BLACK,
            Mode::Dark => Color32::WHITE,
        };
        let left = apca(pole, ground) - points;
        nearest(|t| ground.lerp_to_gamma(pole, t), |fill| apca(pole, fill) <= left)
    }

    /// The background behind something `color` marks: off the page by [`TINT`],
    /// with some of the color's hue in it.
    pub fn tint(&self, color: Color32) -> Color32 {
        let grey = self.farther(self.neutral_bg(), TINT.of(self.current));
        if color == self.neutral_fg() {
            return grey;
        }
        let (_, chroma, hue) = srgb_to_oklch(color);
        let (l, ..) = srgb_to_oklch(grey);
        oklch_to_srgb(l, chroma.min(TINT_COLOR.of(self.current)), hue)
    }

    /// The solid fill `color`, `steps` on ([`SOLID_STEP`]). It moves away from
    /// the page, so the page-colored label on it gets easier to read; the text
    /// color has no room to, so it moves back.
    pub fn solid_step(&self, color: Color32, steps: f32) -> Color32 {
        if steps <= 0.0 {
            return color;
        }
        let (l, c, h) = srgb_to_oklch(color);
        let lighter = self.dark() != (color == self.neutral_fg());
        let by = steps * SOLID_STEP;
        oklch_to_srgb(if lighter { l + by } else { l - by }, c, h)
    }

    /// Primary background — editable content / extreme bg.
    pub fn neutral_bg(&self) -> Color32 {
        match self.current {
            Mode::Light => self.bright.white,
            Mode::Dark => self.dim.black,
        }
    }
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
        Self { current, dim, bright, accent_hue }.readable()
    }

    /// The theme with each hue moved just far enough to read as text on its
    /// mode's page ([`TEXT`]).
    pub fn readable(mut self) -> Self {
        let (light_page, dark_page) = (self.bright.white, self.dim.black);
        for (hues, page, score) in
            [(&mut self.dim, light_page, TEXT.light), (&mut self.bright, dark_page, TEXT.dark)]
        {
            for hue in [
                &mut hues.red,
                &mut hues.green,
                &mut hues.yellow,
                &mut hues.blue,
                &mut hues.magenta,
                &mut hues.cyan,
            ] {
                *hue = score_on(*hue, page, score);
            }
        }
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

    /// Lockbook's own theme, and the default. Darker than its dark page and
    /// tints go dull; lighter and red pales, and the page looks grey, not dark.
    pub fn mnemonic(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#171717"),
                red: hex_color!("#D83246"),
                green: hex_color!("#00B371"),
                yellow: hex_color!("#CD9900"),
                blue: hex_color!("#207FDF"),
                magenta: hex_color!("#7855AA"),
                cyan: hex_color!("#00B1C2"),
                white: hex_color!("#FFFFFF"),
            },
            accent_hue: Palette::Blue,
            bright: ThemeVariant {
                black: hex_color!("#101010"),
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

    /// The iPhone, iPad, and Mac apps' theme, to match the system's own.
    pub fn apple(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#000000"),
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

    /// Light is Dracula's own light theme, Alucard.
    pub fn dracula(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#282A36"),
                red: hex_color!("#CB3A2A"),
                green: hex_color!("#14710A"),
                yellow: hex_color!("#846E15"),
                blue: hex_color!("#644AC9"),
                magenta: hex_color!("#A3144D"),
                cyan: hex_color!("#036A96"),
                white: hex_color!("#F8F8F2"),
            },
            bright: ThemeVariant {
                black: hex_color!("#1F1F1F"),
                red: hex_color!("#FF5555"),
                green: hex_color!("#50FA7B"),
                yellow: hex_color!("#F1FA8C"),
                blue: hex_color!("#BD93F9"),
                magenta: hex_color!("#FF79C6"),
                cyan: hex_color!("#8BE9FD"),
                white: hex_color!("#FFFBEB"),
            },
            accent_hue: Palette::Blue,
        }
        .readable()
    }

    pub fn intellij(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#1E1F22"),
                red: hex_color!("#DB3B4B"),
                green: hex_color!("#208A3C"),
                yellow: hex_color!("#FFAF0F"),
                blue: hex_color!("#3574F0"),
                magenta: hex_color!("#834DF0"),
                cyan: hex_color!("#039BA1"),
                white: hex_color!("#DFE1E5"),
            },
            bright: ThemeVariant {
                black: hex_color!("#080808"),
                red: hex_color!("#DB5C5C"),
                green: hex_color!("#57965C"),
                yellow: hex_color!("#F2C55C"),
                blue: hex_color!("#3574F0"),
                magenta: hex_color!("#A571E6"),
                cyan: hex_color!("#24A394"),
                white: hex_color!("#FFFFFF"),
            },
            accent_hue: Palette::Blue,
        }
        .readable()
    }

    pub fn vscode(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#1F1F1F"),
                red: hex_color!("#E51400"),
                green: hex_color!("#007100"),
                yellow: hex_color!("#BF8803"),
                blue: hex_color!("#005FB8"),
                magenta: hex_color!("#AF00DB"),
                cyan: hex_color!("#267F99"),
                white: hex_color!("#CCCCCC"),
            },
            bright: ThemeVariant {
                black: hex_color!("#3B3B3B"),
                red: hex_color!("#F14C4C"),
                green: hex_color!("#73C991"),
                yellow: hex_color!("#CCA700"),
                blue: hex_color!("#0078D4"),
                magenta: hex_color!("#C586C0"),
                cyan: hex_color!("#4EC9B0"),
                white: hex_color!("#FFFFFF"),
            },
            accent_hue: Palette::Blue,
        }
        .readable()
    }

    /// Latte and Mocha; magenta is mauve.
    pub fn catppuccin(current: Mode) -> Self {
        Self {
            current,
            dim: ThemeVariant {
                black: hex_color!("#1E1E2E"),
                red: hex_color!("#D20F39"),
                green: hex_color!("#40A02B"),
                yellow: hex_color!("#DF8E1D"),
                blue: hex_color!("#1E66F5"),
                magenta: hex_color!("#8839EF"),
                cyan: hex_color!("#179299"),
                white: hex_color!("#CDD6F4"),
            },
            bright: ThemeVariant {
                black: hex_color!("#4C4F69"),
                red: hex_color!("#F38BA8"),
                green: hex_color!("#A6E3A1"),
                yellow: hex_color!("#F9E2AF"),
                blue: hex_color!("#89B4FA"),
                magenta: hex_color!("#CBA6F7"),
                cyan: hex_color!("#94E2D5"),
                white: hex_color!("#EFF1F5"),
            },
            accent_hue: Palette::Magenta,
        }
        .readable()
    }
}

/// Old names, until the last of their callers is on the rules.
impl Theme {
    pub const HOVER_WASH: f32 = 0.05;
    pub const PRESS_WASH: f32 = 0.10;

    pub fn bg(&self) -> ThemeVariant {
        match self.current {
            Mode::Light => self.bright,
            Mode::Dark => self.dim,
        }
    }

    pub fn accent_bg(&self) -> Color32 {
        self.bg().get_color(self.accent_hue)
    }

    pub fn wash_toward_neutral_fg(&self, rest: Color32, amount: f32) -> Color32 {
        rest.lerp_to_gamma(self.neutral_fg(), amount.clamp(0.0, 1.0))
    }

    pub fn neutral_bg_tertiary(&self) -> Color32 {
        self.neutral()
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
            weak_text_color: Some(self.neutral_fg_secondary()),
            window_fill: self.neutral_bg_secondary(),
            extreme_bg_color: self.neutral_bg(),
            selection: style::Selection {
                bg_fill: self.selection(),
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

        // Stock widgets are mostly tracks and rails, so they rest at the line's
        // cost.
        let rest = self.neutral();
        let widgets = &mut base.widgets;
        for (visuals, fill) in [
            (&mut widgets.noninteractive, rest),
            (&mut widgets.inactive, rest),
            (&mut widgets.hovered, self.step(rest, HOVER)),
            (&mut widgets.active, self.step(rest, PRESS)),
            (&mut widgets.open, rest),
        ] {
            visuals.bg_fill = fill;
            visuals.weak_bg_fill = fill;
            visuals.fg_stroke.color = self.neutral_fg();
            visuals.bg_stroke.color = self.neutral();
        }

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

    const HUES: [Palette; 6] = [
        Palette::Red,
        Palette::Green,
        Palette::Yellow,
        Palette::Blue,
        Palette::Magenta,
        Palette::Cyan,
    ];

    /// Every theme in both modes.
    fn themes() -> impl Iterator<Item = Theme> {
        let make: [fn(Mode) -> Theme; 7] = [
            Theme::mnemonic,
            Theme::apple,
            Theme::apple_macos,
            Theme::dracula,
            Theme::intellij,
            Theme::vscode,
            Theme::catppuccin,
        ];
        make.into_iter()
            .flat_map(|make| [make(Mode::Light), make(Mode::Dark)])
    }

    /// What `fill` costs text on the page.
    fn cost(theme: &Theme, fill: Color32) -> f32 {
        let pole = if theme.light() { Color32::BLACK } else { Color32::WHITE };
        apca(pole, theme.neutral_bg()) - apca(pole, fill)
    }

    #[test]
    fn text_scores_what_the_rules_say() {
        for theme in themes() {
            let page = theme.neutral_bg();
            for hue in HUES {
                let score = apca(theme.ink(hue), page);
                assert!(score >= TEXT.of(theme.current), "{hue:?} scores {score}");
            }
            let score = apca(theme.neutral_fg_secondary(), page);
            let want = QUIET.of(theme.current);
            assert!((want..want + 1.5).contains(&score), "quiet grey scores {score}");
        }
    }

    #[test]
    fn surfaces_lines_and_tints_cost_what_the_rules_say() {
        for theme in themes() {
            let near = |fill, want: f32| {
                let cost = cost(&theme, fill);
                assert!((cost - want).abs() < 1.5, "costs {cost}, not {want}");
            };
            near(theme.neutral_bg_secondary(), STEP.of(theme.current));
            near(theme.neutral(), LINE.of(theme.current));
            for hue in HUES.into_iter().chain([Palette::Black]) {
                near(theme.tint(theme.ink(hue)), TINT.of(theme.current));
            }
        }
    }

    /// A theme's own colors stay as published once they read.
    #[test]
    fn a_readable_theme_is_left_alone() {
        for theme in themes() {
            let again = theme.readable();
            for hue in HUES {
                assert_eq!(theme.dim.get_color(hue), again.dim.get_color(hue));
                assert_eq!(theme.bright.get_color(hue), again.bright.get_color(hue));
            }
        }
    }
}
