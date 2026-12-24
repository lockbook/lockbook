//! Ground hierarchy, Borderless + Contact shadows, hairlines, and keyboard Focus Halo.
//!
//! # Goals & Challenges
//!
//! A writing app has layers—the note canvas, sidebars, floating popovers, and
//! focused controls—that need to separate cleanly without turning the window
//! into a busy grid of boxes. Dark and light modes also behave differently: a
//! soft drop shadow grounds a white card on light chrome, while a dark card on a
//! dark canvas disappears unless its surface tone steps up.
//!
//! Keyboard focus needs to feel just as unified: moving Tab from a text field to
//! a button or card should show one calm, recognizable ring without shifting any
//! surrounding layout.
//!
//! # Alternatives Considered
//!
//! Drawing a 1pt border around every card works in both modes, but makes
//! sidebars and settings feel boxy and noisy next to long-form prose.
//!
//! Wide ambient shadows float cards gently in light mode, but feel hazy over
//! dense desktop panes and barely register on dark themes.
//!
//! Using borderless surfaces with tight Contact shadows—backed by stepped
//! neutral grounds, reserving 1pt hairlines for pane seams, and upgrading cards
//! to explicit outlines in High Contrast—keeps standard chrome quiet while
//! staying razor sharp on OLED blacks.
//!
//! # Approach
//!
//! Define four named grounds: Canvas (primary reading surface), Chrome (recessed
//! sidebar/toolbar well), Elevated (white canvas in Light, stepped-up fill in
//! Dark so floating cards never vanish), and Tinted (soft accent wash). Floating
//! cards and popovers use Borderless + Contact shadow under Standard contrast
//! and automatically gain a crisp 1pt border under High contrast where shadows
//! vanish on pitch-black backgrounds.
//!
//! 1pt neutral hairlines are reserved for structural seams between panes rather
//! than boxing cards. Keyboard-only focus shares one Focus Halo across buttons,
//! cards, and inputs: a crisp accent border (1pt Standard, 1.5pt High) inside a
//! soft 3pt outer glow that paints over neighbors without moving layout.
//!
//! # Implementation
//!
//! Surface helpers paint directly through PaintCtx—automatically inheriting
//! parent opacity and offset transforms—using resolved ColorSystem roles so Dark
//! and Light shadows, elevated fills, High Contrast outlines, and focus halos
//! stay synchronized across every theme preset.
//!
//! ```ignore
//! // Borderless elevated card (auto-outlined in High Contrast):
//! paint_card(p, rect, Radii::SURFACE, SurfaceGround::Elevated.fill(cs), cs);
//! // Shared keyboard-only Focus Halo (zero layout shift):
//! if focused { paint_focus_halo(p, rect, Radii::SURFACE, cs); }
//! ```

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

/// Linear unmultiplied sRGBA interpolation between two [`Color32`]s.
///
/// Properly un-premultiplies `egui::Color32` channels first and avoids
/// interpolating RGB through black `(0, 0, 0)` when either endpoint is
/// transparent — eliminating dark mid-fade flashes and end-of-animation snaps.
#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let ua = a.to_srgba_unmultiplied();
    let ub = b.to_srgba_unmultiplied();
    if ua[3] == 0 {
        let alpha = (ub[3] as f32 * t).round() as u8;
        return Color32::from_rgba_unmultiplied(ub[0], ub[1], ub[2], alpha);
    }
    if ub[3] == 0 {
        let alpha = (ua[3] as f32 * (1.0 - t)).round() as u8;
        return Color32::from_rgba_unmultiplied(ua[0], ua[1], ua[2], alpha);
    }
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(ua[0], ub[0]),
        mix(ua[1], ub[1]),
        mix(ua[2], ub[2]),
        mix(ua[3], ub[3]),
    )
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

/// Paint a raised card / container surface using Lockbook's locked **Borderless + Contact shadow**
/// recipe.
///
/// Cards are always borderless under [`Contrast::Standard`] and automatically gain a crisp `1pt`
/// `neutral.border` outline under [`Contrast::High`] so elevated surfaces stay sharply bounded
/// even over pitch-black OLED backgrounds where drop shadows disappear.
pub fn paint_card(p: &mut PaintCtx<'_>, rect: Rect, radius: f32, fill: Color32, cs: &ColorSystem) {
    p.shadow(rect, radius, contact_shadow(cs.mode));
    p.rect_filled(rect, radius, fill);
    if cs.contrast == Contrast::High {
        p.rect_stroke(rect, radius, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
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
