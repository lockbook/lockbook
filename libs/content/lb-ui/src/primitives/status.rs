//! Quiet-at-rest status dots, tinted pills, progress bars, and delayed spinners.
//!
//! # Goals & Challenges
//!
//! Sync health, quota usage, badges, and loading indicators need to stay legible
//! at a glance without turning the chrome into a dashboard of flashing lights.
//! Short local operations also shouldn't flash a spinner for two frames before
//! finishing.
//!
//! # Approach
//!
//! Use quiet tinted pill badges (tint_fill + ink, upgrading to a crisp 1pt
//! border in High Contrast) with optional 6pt status dots or 12pt icons across
//! six semantic tones. Progress bars use rounded pill tracks with solid fills,
//! and paint_spinner_delayed honors Motion's 160ms grace period—sleeping via
//! invalid_after until work actually takes noticeable time.
//!
//! # Implementation
//!
//! Pure 2-phase (measure -> paint) display atoms with zero interaction state:
//! badge::{Props, Layout, measure, layout, paint}, paint_status_dot,
//! paint_progress_bar, paint_spinner, and paint_spinner_delayed.
//!
//! ```ignore
//! let props = badge::Props::new("Synced", status::Tone::Success).with_dot();
//! let lay = badge::layout(&props, origin, m);
//! badge::paint(&props, &lay, cs, p);
//! ```

use std::f32::consts::TAU;

use egui::{Color32, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

use crate::core::{PaintCtx, SPINNER_DELAY_SECS};
use crate::tokens::{ColorSystem, Contrast, Hue, Radii};

/// Semantic status tone mapped strictly onto pre-baked [`ColorSystem`] roles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
    Info,
}

impl Tone {
    /// Returns `(tint_fill, border, ink, solid)` strictly from `ColorSystem`.
    pub fn colors(self, cs: &ColorSystem) -> (Color32, Color32, Color32, Color32) {
        match self {
            Self::Neutral => (
                cs.neutral.fill,
                cs.neutral.border,
                cs.neutral.text_secondary,
                cs.neutral.text_muted,
            ),
            Self::Accent => {
                let p = cs.accent();
                (p.tint_fill, p.border, p.ink, p.solid)
            }
            Self::Success => {
                let p = cs.success();
                (p.tint_fill, p.border, p.ink, p.solid)
            }
            Self::Warning => {
                let p = cs.warning();
                (p.tint_fill, p.border, p.ink, p.solid)
            }
            Self::Danger => {
                let p = cs.danger();
                (p.tint_fill, p.border, p.ink, p.solid)
            }
            Self::Info => {
                let p = cs.hue(Hue::Blue);
                (p.tint_fill, p.border, p.ink, p.solid)
            }
        }
    }
}

/// Compact semantic dot (status, presence indicator, unread marker).
pub fn paint_status_dot(
    p: &mut PaintCtx<'_>,
    center: Pos2,
    radius: f32,
    tone: Tone,
    cs: &ColorSystem,
) {
    let (_, _, _, dot) = tone.colors(cs);
    p.circle_filled(center, radius, dot);
}

/// Tinted pill badge (`badge::Props`, `badge::Layout`, `badge::layout`, `badge::paint`).
pub mod badge {
    use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

    use super::Tone;
    use crate::core::{MeasureCtx, PaintCtx, Size};
    use crate::tokens::{
        ColorSystem, Contrast, IconVariant, Radii, ShapedText, Space, TextRole, Weight,
        measure_icon, paint_icon_centered, shape_role,
    };

    pub const HEIGHT: f32 = Space::S24.pts();

    /// Declarative configuration for a tinted pill badge.
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub label: &'a str,
        pub tone: Tone,
        pub dot: bool,
        pub icon: Option<&'static str>,
    }

    impl<'a> Props<'a> {
        pub const fn new(label: &'a str, tone: Tone) -> Self {
            Self { label, tone, dot: false, icon: None }
        }

        pub const fn with_dot(mut self) -> Self {
            self.dot = true;
            self
        }

        pub const fn with_icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }
    }

    /// Measured & placed geometry for a pill badge.
    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub dot_center: Option<Pos2>,
        pub icon_center: Option<Pos2>,
        pub label: (ShapedText, Rect, f32),
    }

    impl Layout {
        pub fn size(&self) -> Size {
            Size::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            if let Some(c) = &mut self.dot_center {
                *c += delta;
            }
            if let Some(c) = &mut self.icon_center {
                *c += delta;
            }
            self.label.1 = self.label.1.translate(delta);
            self.label.2 += delta.y;
            self
        }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        let h = HEIGHT;
        let pad_x = Space::S8.pts();
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), props.label, 240.0, 1);
        let icon_w = props.icon.map(|g| measure_icon(m, g, 12.0, IconVariant::Regular));

        let mut x = pad_x;
        let dot_center = if props.dot {
            let c = pos2(x + 3.0, h * 0.5);
            x += 6.0 + Space::S4.pts();
            Some(c)
        } else {
            None
        };
        let icon_center = icon_w.map(|iw| {
            let c = pos2(x + iw * 0.5, h * 0.5);
            x += iw + Space::S4.pts();
            c
        });

        let top = sh.metrics.box_top_for_optical_center(h * 0.5);
        let base = sh.metrics.baseline_y_from_top(top);
        let label_rect = Rect::from_min_size(pos2(x, top), sh.size().to_vec2());
        x += sh.width() + pad_x;

        Layout {
            rect: Rect::from_min_size(Pos2::ZERO, vec2(x.ceil(), h)),
            dot_center,
            icon_center,
            label: (sh, label_rect, base),
        }
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        measure(props, m).at(origin)
    }

    pub fn paint(props: &Props<'_>, layout: &Layout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
        let (fill, border, ink, dot) = props.tone.colors(cs);
        let r = Radii::pill(layout.rect.height());
        p.rect_filled(layout.rect, r, fill);
        if cs.contrast == Contrast::High {
            p.rect_stroke(layout.rect, r, Stroke::new(1.0, border), StrokeKind::Inside);
        }
        if let Some(c) = layout.dot_center {
            p.circle_filled(c, 3.0, dot);
        }
        if let (Some(g), Some(c)) = (props.icon, layout.icon_center) {
            paint_icon_centered(p, c, g, 12.0, IconVariant::Regular, ink);
        }
        layout.label.0.paint_at(p, layout.label.1.min, ink);
    }
}

/// Determinate medium-height progress bar (`ProgressShape::Medium`, `ProgressFill::Accent`).
pub fn paint_progress_bar(
    p: &mut PaintCtx<'_>,
    rect: Rect,
    fraction: f32,
    tone: Tone,
    cs: &ColorSystem,
) {
    let frac = fraction.clamp(0.0, 1.0);
    let r = Radii::pill(rect.height());
    p.rect_filled(rect, r, cs.neutral.fill);
    if cs.contrast == Contrast::High {
        p.rect_stroke(rect, r, Stroke::new(1.0, cs.neutral.border_subtle), StrokeKind::Inside);
    }
    let fill_w = (rect.width() * frac).round();
    if fill_w > 0.0 {
        let (_, _, _, solid) = tone.colors(cs);
        let fill_rect = Rect::from_min_size(
            rect.min,
            vec2(fill_w.max(rect.height().min(rect.width())), rect.height()),
        );
        p.rect_filled(fill_rect, r, solid);
    }
}

/// Smooth vector arc spinner (`LoadingCue::Spinner`).
///
/// Marks the frame as continuously animating via `p.needs_next_frame()` so
/// callers never need to wake `handle_input` just to keep a spinner turning.
/// Pass `track = Some(cs.neutral.border_subtle)` on neutral grounds, or `None`
/// on inverted solid button fills so the crescent stays crisp.
pub fn paint_spinner(
    p: &mut PaintCtx<'_>,
    center: Pos2,
    radius: f32,
    time: f64,
    color: Color32,
    track: Option<Color32>,
) {
    p.needs_next_frame();
    let stroke_w = 1.75;
    if let Some(track_col) = track {
        let track_segs = 32usize;
        let track_pts: Vec<Pos2> = (0..track_segs)
            .map(|i| {
                let a = TAU * (i as f32 / track_segs as f32);
                pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
            })
            .collect();
        p.add_shape(Shape::closed_line(track_pts, Stroke::new(stroke_w, p.apply_opacity(track_col))));
    }
    let start = (time as f32 * 4.2) % TAU;
    let sweep = TAU * 0.68;
    let segs = 24usize;
    let pts: Vec<Pos2> = (0..=segs)
        .map(|i| {
            let a = start + sweep * (i as f32 / segs as f32);
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    p.add_shape(Shape::line(pts, Stroke::new(stroke_w, p.apply_opacity(color))));
}

/// Delayed spinner honoring [`SPINNER_DELAY_SECS`] (`160ms`).
///
/// Draws nothing and sleeps via `p.invalid_after` until the operation has run
/// for at least `160ms`, preventing brief flickers on fast local/sync work.
pub fn paint_spinner_delayed(
    p: &mut PaintCtx<'_>,
    center: Pos2,
    radius: f32,
    started_at: f64,
    color: Color32,
    track: Option<Color32>,
) {
    let wake_at = started_at + SPINNER_DELAY_SECS as f64;
    if p.time < wake_at {
        p.invalid_after(wake_at);
        return;
    }
    paint_spinner(p, center, radius, p.time - wake_at, color, track);
}
