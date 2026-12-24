//! Design install: theme, fonts, zero `item_spacing`, type scale, hover time.
//! Mode preference defaults to system; pin via [`set_mode_preference`].

use egui::{Color32, Context, FontDefinitions, Id, Theme as EguiTheme, Vec2};
use workspace_rs::theme::palette_v2::{Mode, Palette, Theme, ThemeExt};

use super::chrome::HOVER_ANIM_SECS;
use super::typography;

const MODE_PREF_ID: &str = "design_mode_preference";
const THEME_FAMILY_ID: &str = "design_theme_family";
const THEME_ACCENT_ID: &str = "design_theme_accent";
const USE_SYSTEM_ACCENT_ID: &str = "design_use_system_accent";
const SYSTEM_ACCENT_COLORS_ID: &str = "design_system_accent_colors";
const THEME_CONTRAST_ID: &str = "design_theme_contrast";
const DETECTED_MODE_ID: &str = "design_detected_system_mode";
const OS_PROBE_TTL_SECS: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ModePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// Built-in palette poles. Light/dark mode is separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum ThemeFamily {
    #[default]
    Mnemonic,
    Apple,
    Darcula,
    IntelliJ,
    VsCode,
    Catppuccin,
}

impl ThemeFamily {
    pub const ALL: [ThemeFamily; 6] = [
        Self::Mnemonic,
        Self::Apple,
        Self::Darcula,
        Self::IntelliJ,
        Self::VsCode,
        Self::Catppuccin,
    ];

    /// The family saved under `name`; the default for a name no family has.
    pub fn from_name(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.name() == name)
            .unwrap_or_default()
    }

    /// Settings key.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mnemonic => "mnemonic",
            Self::Apple => "apple",
            Self::Darcula => "darcula",
            Self::IntelliJ => "intellij",
            Self::VsCode => "vscode",
            Self::Catppuccin => "catppuccin",
        }
    }

    /// Picker label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mnemonic => "Mnemonic",
            Self::Apple => "Apple",
            Self::Darcula => "Darcula",
            Self::IntelliJ => "IntelliJ",
            Self::VsCode => "VS Code",
            Self::Catppuccin => "Catppuccin",
        }
    }

    pub fn build(self, mode: Mode) -> Theme {
        match self {
            Self::Mnemonic => Theme::mnemonic(mode),
            Self::Apple => Theme::apple(mode),
            Self::Darcula => Theme::darcula(mode),
            Self::IntelliJ => Theme::intellij(mode),
            Self::VsCode => Theme::vscode(mode),
            Self::Catppuccin => Theme::catppuccin(mode),
        }
    }
}

/// Saved as its [`ThemeFamily::name`].
impl serde::Serialize for ThemeFamily {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

/// A name no family has reads as the default.
impl<'de> serde::Deserialize<'de> for ThemeFamily {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::from_name(&String::deserialize(d)?))
    }
}

/// Apply theme, fonts, spacing, type, and animation baseline.
///
/// Style is installed once per context (or after theme swap). Cloning and
/// `set_style` every frame is measurable UI-thread cost for no gain.
pub fn install(ctx: &Context) {
    ensure_theme(ctx);
    ensure_fonts(ctx);
    ensure_style(ctx);
    ensure_image_loaders(ctx);
}

/// Classic `Lockbook::deferred_init` installs these; shell must too for
/// `Image::from_bytes` (account QR) and other URI images.
fn ensure_image_loaders(ctx: &Context) {
    let id = Id::unique("design_image_loaders_installed");
    if ctx.data(|d| d.get_temp::<()>(id).is_some()) {
        return;
    }
    egui_extras::install_image_loaders(ctx);
    ctx.data_mut(|d| d.insert_temp(id, ()));
}

fn ensure_style(ctx: &Context) {
    let id = Id::unique("design_style_installed");
    if ctx.data(|d| d.get_temp::<()>(id).is_some()) {
        return;
    }
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::ZERO;
    style.animation_time = HOVER_ANIM_SECS;
    typography::install_text_styles(&mut style);
    ctx.set_global_style(style);
    ctx.data_mut(|d| d.insert_temp(id, ()));
}

/// Drop the style latch so the next [`install`] reapplies type / spacing
/// (call after theme family changes that reset visuals).
pub fn reinstall_style(ctx: &Context) {
    ctx.data_mut(|d| d.remove_temp::<()>(Id::unique("design_style_installed")));
    ensure_style(ctx);
}

/// Install workspace fonts once (includes Phosphor + Design System weight families).
fn ensure_fonts(ctx: &Context) {
    let id = Id::unique("design_fonts_installed");
    if ctx.data(|d| d.get_temp::<()>(id).is_some()) {
        return;
    }
    let mut fonts = FontDefinitions::default();
    workspace_rs::register_fonts(&mut fonts);
    crate::components::kit::elements::register_phosphor_weights(&mut fonts);
    ctx.set_fonts(fonts);
    ctx.data_mut(|d| d.insert_temp(id, ()));
}

/// Ensure a theme exists; sync from OS when preference is system.
pub fn ensure_theme(ctx: &Context) {
    let has = ctx.memory(|m| {
        m.data
            .get_temp::<Theme>(egui::Id::unique("theme"))
            .is_some()
    });
    if !has {
        set_mode_preference(ctx, ModePreference::System);
        ctx.set_lb_theme(build_theme(ctx, resolved_mode(ctx)));
        return;
    }
    sync_mode_from_preference(ctx);
}

pub fn theme_family(ctx: &Context) -> ThemeFamily {
    ctx.data(|d| {
        d.get_temp::<ThemeFamily>(Id::unique(THEME_FAMILY_ID))
            .unwrap_or_default()
    })
}

/// Also drops any accent pick, so the family's own accent shows.
pub fn set_theme_family(ctx: &Context, family: ThemeFamily) {
    ctx.data_mut(|d| {
        d.insert_temp(Id::unique(THEME_FAMILY_ID), family);
        d.insert_temp(Id::unique(THEME_ACCENT_ID), None::<Palette>);
        d.insert_temp(Id::unique(USE_SYSTEM_ACCENT_ID), false);
    });
    ctx.set_lb_theme(build_theme(ctx, resolved_mode(ctx)));
}

/// Current accent override, or `None` when using the active theme family's default.
pub fn theme_accent(ctx: &Context) -> Option<Palette> {
    ctx.data(|d| d.get_temp::<Option<Palette>>(Id::unique(THEME_ACCENT_ID)))
        .flatten()
}

/// Overrides the family's accent until the family changes.
pub fn set_theme_accent(ctx: &Context, accent: Palette) {
    ctx.data_mut(|d| {
        d.insert_temp(Id::unique(THEME_ACCENT_ID), Some(accent));
        d.insert_temp(Id::unique(USE_SYSTEM_ACCENT_ID), false);
    });
    ctx.set_lb_theme(build_theme(ctx, resolved_mode(ctx)));
}

/// Whether the active accent tracks the OS system accent color (macOS).
pub fn use_system_accent(ctx: &Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<bool>(Id::unique(USE_SYSTEM_ACCENT_ID))
            .unwrap_or(false)
    })
}

/// Toggle OS system accent tracking.
pub fn set_use_system_accent(ctx: &Context, enabled: bool) {
    ctx.data_mut(|d| {
        d.insert_temp(Id::unique(USE_SYSTEM_ACCENT_ID), enabled);
        if enabled {
            d.insert_temp(Id::unique(THEME_ACCENT_ID), None::<Palette>);
        }
    });
    ctx.set_lb_theme(build_theme(ctx, resolved_mode(ctx)));
}

/// Live OS system accent colors `(light, dark)`, if the host provides them.
pub fn system_accent_colors(ctx: &Context) -> Option<(Color32, Color32)> {
    ctx.data(|d| d.get_temp::<Option<(Color32, Color32)>>(Id::unique(SYSTEM_ACCENT_COLORS_ID)))
        .flatten()
}

/// Update the live OS system accent colors `(light, dark)` and rebuild theme when active.
pub fn set_system_accent_colors(ctx: &Context, colors: Option<(Color32, Color32)>) {
    let prev = system_accent_colors(ctx);
    if prev == colors {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(Id::unique(SYSTEM_ACCENT_COLORS_ID), colors));
    if use_system_accent(ctx) {
        ctx.set_lb_theme(build_theme(ctx, resolved_mode(ctx)));
        reinstall_style(ctx);
    }
}

fn is_achromatic(c: Color32) -> bool {
    let max = c.r().max(c.g()).max(c.b());
    let min = c.r().min(c.g()).min(c.b());
    max.saturating_sub(min) <= 12
}

/// Active visual contrast tier (`Standard` vs `High`).
pub fn theme_contrast(ctx: &Context) -> crate::components::kit::color::Contrast {
    ctx.data(|d| {
        d.get_temp::<crate::components::kit::color::Contrast>(Id::unique(THEME_CONTRAST_ID))
            .unwrap_or_default()
    })
}

/// Persist active contrast preference in `ctx` so `DesktopDs::resolve` and
/// `workspace_rs::Theme` derive Standard vs High-Contrast tokens immediately.
pub fn set_theme_contrast(ctx: &Context, contrast: crate::components::kit::color::Contrast) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(THEME_CONTRAST_ID), contrast));
    ctx.set_lb_theme(build_theme(ctx, resolved_mode(ctx)));
}

fn build_theme(ctx: &Context, mode: Mode) -> Theme {
    let high = theme_contrast(ctx) == crate::components::kit::color::Contrast::High;
    let theme = theme_family(ctx).build(mode).with_high_contrast(high);
    if use_system_accent(ctx) {
        if let Some((light, dark)) = system_accent_colors(ctx) {
            let active = match mode {
                Mode::Light => light,
                Mode::Dark => dark,
            };
            if is_achromatic(active) {
                return theme.with_accent(Palette::Black);
            }
            let mut themed = theme;
            *themed.dim.get_color_mut(themed.accent_hue) = light;
            *themed.bright.get_color_mut(themed.accent_hue) = dark;
            return themed.readable();
        }
    }
    match ctx
        .data(|d| d.get_temp::<Option<Palette>>(Id::unique(THEME_ACCENT_ID)))
        .flatten()
    {
        Some(accent) => theme.with_accent(accent),
        None => theme,
    }
}

/// Current mode preference (system vs pinned).
pub fn mode_preference(ctx: &Context) -> ModePreference {
    ctx.data(|d| {
        d.get_temp::<ModePreference>(Id::unique(MODE_PREF_ID))
            .unwrap_or(ModePreference::System)
    })
}

pub fn set_mode_preference(ctx: &Context, pref: ModePreference) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(MODE_PREF_ID), pref));
}

/// Resolved light/dark for painting (preference + OS).
pub fn resolved_mode(ctx: &Context) -> Mode {
    match mode_preference(ctx) {
        ModePreference::System => system_mode(ctx),
        ModePreference::Light => Mode::Light,
        ModePreference::Dark => Mode::Dark,
    }
}

/// OS appearance: egui `system_theme`, else a TTL-cached `dark_light` probe.
///
/// `dark_light::detect()` blocks on a portal / registry read — not every frame.
pub fn system_mode(ctx: &Context) -> Mode {
    if let Some(theme) = ctx.system_theme() {
        return egui_theme_to_mode(theme);
    }
    if let Some(theme) = ctx.input(|i| i.raw.system_theme) {
        return egui_theme_to_mode(theme);
    }
    let now = ctx.input(|i| i.time);
    if let Some((cached, at)) =
        ctx.data(|d| d.get_temp::<(Mode, f64)>(Id::unique(DETECTED_MODE_ID)))
    {
        let remaining = OS_PROBE_TTL_SECS - (now - at);
        if remaining > 0.0 {
            ctx.request_repaint_after_secs(remaining.max(0.05) as f32);
            return cached;
        }
    }
    let mode = match dark_light::detect() {
        Ok(dark_light::Mode::Dark) => Mode::Dark,
        Ok(dark_light::Mode::Light | dark_light::Mode::Unspecified) | Err(_) => Mode::Light,
    };
    ctx.data_mut(|d| d.insert_temp(Id::unique(DETECTED_MODE_ID), (mode, now)));
    ctx.request_repaint_after_secs(OS_PROBE_TTL_SECS as f32);
    mode
}

fn egui_theme_to_mode(theme: EguiTheme) -> Mode {
    match theme {
        EguiTheme::Dark => Mode::Dark,
        EguiTheme::Light => Mode::Light,
    }
}

/// Apply preference → Lockbook theme mode when it differs.
fn sync_mode_from_preference(ctx: &Context) {
    let want = resolved_mode(ctx);
    let has = ctx.memory(|m| {
        m.data
            .get_temp::<Theme>(egui::Id::unique("theme"))
            .is_some()
    });
    if !has {
        ctx.set_lb_theme(build_theme(ctx, want));
        return;
    }
    let current = ctx.get_lb_theme().current;
    if current != want {
        apply_mode(ctx, want);
    }
}

fn apply_mode(ctx: &Context, mode: Mode) {
    ctx.set_lb_theme(build_theme(ctx, mode));
    reinstall_style(ctx);
}
