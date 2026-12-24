//! Wash amounts and chromatic plates on top of workspace [`Theme`].

use crate::theme::palette_v2::{Mode, Palette, ThemeVariant};
use egui::{Color32, Context, Id};

pub use crate::theme::palette_v2::{Theme, ThemeExt};

#[derive(Clone, Copy, PartialEq, Eq)]
struct ColorSystemCacheKey {
    mode: Mode,
    accent: Palette,
    high_contrast: bool,
    dim: [Color32; 9],
    bright: [Color32; 9],
}

#[derive(Clone, Copy)]
struct CachedColorSystem {
    key: ColorSystemCacheKey,
    cs: lb_ui::tokens::ColorSystem,
}

fn variant_colors(v: ThemeVariant) -> [Color32; 9] {
    [v.black, v.grey, v.red, v.green, v.yellow, v.blue, v.magenta, v.cyan, v.white]
}

/// Resolve and cache an `lb_ui` [`ColorSystem`](lb_ui::tokens::ColorSystem) from
/// the active Lockbook [`Theme`] on `ctx`.
pub fn color_system(ctx: &Context) -> lb_ui::tokens::ColorSystem {
    let theme = ctx.get_lb_theme();
    let key = ColorSystemCacheKey {
        mode: theme.current,
        accent: theme.accent_hue,
        high_contrast: theme.high_contrast,
        dim: variant_colors(theme.dim),
        bright: variant_colors(theme.bright),
    };
    let cache_id = Id::unique("workspace_lb_ui_color_system");
    if let Some(cached) = ctx
        .data(|d| d.get_temp::<CachedColorSystem>(cache_id))
        .filter(|c| c.key == key)
    {
        return cached.cs;
    }
    let mut seed = lb_ui::tokens::ThemeSeed::from_lb_theme("Workspace", &theme);
    if matches!(theme.accent_hue, Palette::Black | Palette::White) {
        seed.accent = lb_ui::tokens::Accent::Ink;
    }
    let contrast = if theme.high_contrast {
        lb_ui::tokens::Contrast::High
    } else {
        lb_ui::tokens::Contrast::Standard
    };
    let derived = lb_ui::tokens::ColorSystem::derive_with_contrast(seed, theme.current, contrast);
    ctx.data_mut(|d| {
        d.insert_temp(cache_id, CachedColorSystem { key, cs: derived });
    });
    derived
}

/// Toward `neutral_fg` on hover (rows / quiet on primary bg).
pub const FG_HOVER: f32 = Theme::HOVER_WASH;
/// Toward `neutral_fg` while pressed.
pub const FG_PRESS: f32 = Theme::PRESS_WASH;
/// Quiet on secondary bg: hover wash.
pub const QUIET_PLATE_HOVER: f32 = 0.12;
/// Quiet on secondary bg: press wash.
pub const QUIET_PLATE_PRESS: f32 = 0.18;
/// Solid primary fill: toward `neutral_bg` on hover.
pub const BG_HOVER: f32 = 0.16;
/// Solid primary fill: toward `neutral_bg` while pressed.
pub const BG_PRESS: f32 = 0.24;
/// Chip dismiss × press.
pub const CHIP_DISMISS_PRESS: f32 = 0.30;
/// Field/picker edge: neutral → neutral_fg when open/focused (× anim t).
pub const STROKE_EMPHASIS: f32 = 0.40;

/// Soft chromatic plate (~mnemonic 100 light / 900 dark) from the mode-near pole.
pub fn hue_wash(theme: &Theme, p: Palette) -> Color32 {
    hue_wash_from_poles(theme.current, theme.bright.get_color(p), theme.dim.get_color(p))
}

// Soft plate: mode-near pole → OKLCH reshape toward soft stops (~mnemonic 100 / 900).
// Light parent = bright; dark parent = dim.
const WASH_LIGHT_L_TARGET: f32 = 0.92;
const WASH_LIGHT_L_BLEND: f32 = 0.55; // L' = L + (target − L) × blend
const WASH_LIGHT_C: f32 = 0.62; // fraction of parent C (~step 100 / 200)
const WASH_DARK_L: f32 = 0.55;
const WASH_DARK_C: f32 = 0.75;
const WASH_ACHROMATIC_C: f32 = 0.02;

fn hue_wash_from_poles(mode: Mode, bright: Color32, dim: Color32) -> Color32 {
    let parent = match mode {
        Mode::Light => bright,
        Mode::Dark => dim,
    };
    let (l, c, h) = srgb_to_oklch(parent);
    let c_src = if c < WASH_ACHROMATIC_C { 0.0 } else { c };
    let (l2, c2) = match mode {
        Mode::Light => (l + (WASH_LIGHT_L_TARGET - l) * WASH_LIGHT_L_BLEND, c_src * WASH_LIGHT_C),
        Mode::Dark => (l * WASH_DARK_L, c_src * WASH_DARK_C),
    };
    oklch_to_srgb(l2, c2, h)
}

use lb_ui::palette_v2::{oklch_to_srgb, srgb_to_oklch};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::palette_v2::Mode;

    #[test]
    fn hue_wash_differs_from_poles() {
        let t = Theme::default(Mode::Light);
        let washed = hue_wash(&t, Palette::Blue);
        assert_ne!(washed, t.bright.get_color(Palette::Blue));
        assert_ne!(washed, t.dim.get_color(Palette::Blue));
    }
}
