//! Bridge between `workspace`'s egui `Ui`/`Theme` and `lb-ui`'s 3-phase runtime
//! (`ColorSystem`, `FrameInput`, `FrameEffects`, `MeasureCtx`, `PaintCtx`).

use std::time::Duration;

use egui::{Color32, Id, Rect, Response, Sense, Ui, Vec2, vec2};
use lb_ui::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, earliest_time};
use lb_ui::palette_v2::{Mode, Palette, Theme};
use lb_ui::tokens::{Accent, ColorSystem, Contrast, ThemeSeed};

#[derive(Clone, Copy, PartialEq, Eq)]
struct ThemeKey {
    current: Mode,
    high_contrast: bool,
    accent_hue: Palette,
    dim_black: Color32,
    dim_white: Color32,
    dim_blue: Color32,
    bright_black: Color32,
    bright_white: Color32,
    bright_blue: Color32,
}

impl ThemeKey {
    fn from_theme(theme: &Theme) -> Self {
        Self {
            current: theme.current,
            high_contrast: theme.high_contrast,
            accent_hue: theme.accent_hue,
            dim_black: theme.dim.black,
            dim_white: theme.dim.white,
            dim_blue: theme.dim.blue,
            bright_black: theme.bright.black,
            bright_white: theme.bright.white,
            bright_blue: theme.bright.blue,
        }
    }
}

/// Caches the OKLCH/APCA [`ColorSystem`] derived from the active workspace [`Theme`]
/// so steady-state frames avoid repeating gamut scans.
#[derive(Default)]
pub(super) struct ThemeCache {
    cached: Option<(ThemeKey, ColorSystem)>,
}

impl ThemeCache {
    pub(super) fn resolve(&mut self, theme: &Theme) -> ColorSystem {
        let key = ThemeKey::from_theme(theme);
        if let Some((cached_key, cs)) = self.cached {
            if cached_key == key {
                return cs;
            }
        }
        let cs = color_system_from_theme(theme);
        self.cached = Some((key, cs));
        cs
    }
}

/// Convert `workspace`'s `Theme` into `lb-ui`'s two-layer [`ColorSystem`], matching
/// light/dark polarity, accent hue (including monochrome `Ink`), and high contrast.
pub(super) fn color_system_from_theme(theme: &Theme) -> ColorSystem {
    let mut seed = ThemeSeed::from_lb_theme("Workspace", theme);
    if matches!(theme.accent_hue, Palette::Black | Palette::White) {
        seed.accent = Accent::Ink;
    }
    let contrast = if theme.high_contrast { Contrast::High } else { Contrast::Standard };
    ColorSystem::derive_with_contrast(seed, theme.current, contrast)
}

/// Snapshot egui input into a pure `lb-ui` [`FrameInput`].
pub(super) fn frame_input(
    ctx: &egui::Context,
    viewport_size: Vec2,
    prev_kb_focus_visible: bool,
) -> FrameInput {
    FrameInput::from_egui(ctx, viewport_size, prev_kb_focus_visible)
}

/// Forward `lb-ui` [`FrameEffects`] and animation invalidation timestamps (`valid_until`)
/// to egui so idle frames sleep with zero wasted repaints.
pub(super) fn apply_effects(
    ctx: &egui::Context,
    effects: &FrameEffects,
    valid_until: Option<f64>,
    now: f64,
) {
    effects.apply_to_egui(ctx);
    if effects.needs_repaint {
        ctx.request_repaint();
    } else if let Some(at) = valid_until {
        if at <= now {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(0.001)));
        }
    }
}

/// Merge two optional animation invalidation timestamps, keeping the earliest deadline.
#[inline]
pub(super) fn merge_valid_until(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    earliest_time(a, b)
}

/// Construct a Phase 2 [`MeasureCtx`] borrowing the egui context at `time`.
#[inline]
pub(super) fn measure_ctx(ctx: &egui::Context, time: f64) -> MeasureCtx<'_> {
    MeasureCtx::new(ctx, time)
}

/// Construct a Phase 3 [`PaintCtx`] writing into `ui`'s current painter and clip rect.
///
/// Returns `'static` because `PaintCtx` holds an owned cloned `egui::Painter` and
/// never borrows `ui`, allowing closures inside `paint_with_slot` to render `MdEdit`
/// through `&mut Ui` without borrow conflicts.
#[inline]
pub(super) fn paint_ctx(ui: &Ui, time: f64) -> PaintCtx<'static> {
    PaintCtx::new(ui.painter().clone(), time)
}

/// Construct a Phase 3 [`PaintCtx`] clipped cleanly to `clip` (intersected with `ui.clip_rect()`).
#[allow(dead_code)]
#[inline]
pub(super) fn paint_ctx_clipped(ui: &Ui, clip: Rect, time: f64) -> PaintCtx<'static> {
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    PaintCtx::new(painter, time)
}

/// Register a laid-out `lb-ui` hit rect in egui's response map (for hover tooltips
/// and deterministic UI test lookups) without intercepting pointer clicks from `lb-ui`.
#[inline]
pub(super) fn register_rect(ui: &Ui, rect: Rect, id: Id) -> Response {
    ui.interact(rect, id, Sense::hover())
}

/// Register an action button rect in egui's response map, expanding to at least
/// `36×36pt` on touch platforms so mobile tap targets stay comfortably reachable.
#[inline]
pub(super) fn register_touch_target(ui: &Ui, rect: Rect, id: Id, touch: bool) -> Response {
    let hit = if touch {
        Rect::from_center_size(rect.center(), rect.size().max(vec2(36.0, 36.0)))
    } else {
        rect
    };
    ui.interact(hit, id, Sense::hover())
}
