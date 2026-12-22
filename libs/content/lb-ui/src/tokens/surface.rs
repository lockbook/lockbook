//! Surface grounds, Contact elevation shadows, hairlines, and keyboard Focus Halo.

use egui::{Color32, Rect, Shadow, Stroke, StrokeKind};
use workspace_rs::theme::palette_v2::Mode;

use crate::core::PaintCtx;
use crate::tokens::color::{ColorSystem, Contrast};

/// Which background plane a control or container rests upon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SurfaceGround {
    /// Primary document / page canvas (`neutral.canvas`).
    #[default]
    Canvas,
    /// Sidebar, toolbar strip, or recessed well (`neutral.subtle`).
    Chrome,
    /// Floating card, popover, or raised panel: crisp `canvas` in Light mode,
    /// stepped-up `neutral.fill` in Dark mode so raised surfaces never vanish
    /// into a dark canvas.
    Elevated,
    /// Subtle accent-tinted surface (`accent.tint_bg`).
    Tinted,
}

impl SurfaceGround {
    pub fn fill(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Canvas => cs.neutral.canvas,
            Self::Chrome => cs.neutral.subtle,
            Self::Elevated => match cs.mode {
                Mode::Light => cs.neutral.canvas,
                Mode::Dark => cs.neutral.fill,
            },
            Self::Tinted => cs.accent().tint_bg,
        }
    }
}

/// Linear RGB interpolation between two colors.
#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// Crisp 1pt neutral hairline stroke (`neutral.border_subtle`), reserved for
/// structural pane seams rather than wrapping every card in a border.
#[inline]
pub fn hairline(cs: &ColorSystem) -> Stroke {
    Stroke::new(1.0, cs.neutral.border_subtle)
}

/// Locked Contact shadow for raised cards and popovers.
pub fn contact_shadow(mode: Mode) -> Shadow {
    match mode {
        Mode::Light => Shadow {
            offset: [0, 1],
            blur: 4,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 24),
        },
        Mode::Dark => Shadow {
            offset: [0, 2],
            blur: 6,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 68),
        },
    }
}

/// TactileLight contact lift shadow for solid/plate buttons (softens on press).
pub fn tactile_shadow(mode: Mode, press_e: f32) -> Shadow {
    let rest_a = match mode {
        Mode::Light => 22.0_f32,
        Mode::Dark => 48.0_f32,
    };
    let alpha = (rest_a * (1.0 - press_e * 0.85)).round() as u8;
    if alpha == 0 {
        return Shadow::NONE;
    }
    Shadow {
        offset: [0, 1],
        blur: if mode == Mode::Light { 2 } else { 3 },
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
    }
}

/// Paint a raised card / container surface using locked Contact shadow + optional hairline.
///
/// Lockbook's default card recipe is **Borderless + Contact shadow** (`hairline_border = false`).
/// Under [`Contrast::High`], cards automatically gain a crisp `1pt` `neutral.border` outline so
/// elevated surfaces stay sharply bounded even over pitch-black OLED backgrounds where drop
/// shadows disappear.
pub fn paint_card(p: &mut PaintCtx<'_>, rect: Rect, radius: f32, fill: Color32, hairline_border: bool, cs: &ColorSystem) {
    p.shadow(rect, radius, contact_shadow(cs.mode));
    p.rect_filled(rect, radius, fill);
    if cs.contrast == Contrast::High {
        p.rect_stroke(rect, radius, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
    } else if hairline_border {
        p.rect_stroke(rect, radius, hairline(cs), StrokeKind::Inside);
    }
}

/// Shared keyboard-only Focus Halo: soft 3pt outer wash paired with a crisp
/// `accent.border_strong` inner edge (`1pt` Standard, `1.5pt` High Contrast)—the
/// same treatment across focused buttons, cards, and text inputs, with zero layout shift.
pub fn paint_focus_halo(p: &mut PaintCtx<'_>, rect: Rect, radius: f32, cs: &ColorSystem) {
    let accent = cs.accent();
    let (halo_alpha, inner_w) = match (cs.mode, cs.contrast) {
        (Mode::Light, Contrast::Standard) => (64, 1.0),
        (Mode::Dark, Contrast::Standard) => (84, 1.0),
        (Mode::Light, Contrast::High) => (92, 1.5),
        (Mode::Dark, Contrast::High) => (116, 1.5),
    };
    let halo = Color32::from_rgba_unmultiplied(
        accent.border_strong.r(),
        accent.border_strong.g(),
        accent.border_strong.b(),
        halo_alpha,
    );
    p.rect_stroke(rect.expand(1.5), radius + 1.5, Stroke::new(3.0, halo), StrokeKind::Outside);
    p.rect_stroke(rect, radius, Stroke::new(inner_w, accent.border_strong), StrokeKind::Inside);
}
