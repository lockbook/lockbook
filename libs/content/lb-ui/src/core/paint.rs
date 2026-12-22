//! Measurement and paint contexts.
//!
//! `MeasureCtx` exposes text shaping, font metrics, and layout-time animation
//! sampling (`valid_until`) ONLY — no painter, no input.
//! `PaintCtx` exposes painting primitives and paint-time animation sampling
//! (`valid_until`) ONLY — no input, no layout mutation — and tracks lightweight
//! draw counts so the Brand Guide's X-Ray strip can show live frame telemetry.

use std::cell::Cell;

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

use crate::core::motion::{AnimChannel, Presence, PresencePose, earliest_time};

/// Context passed into the **measure & layout** call tree.
///
/// Holds only a shared `&egui::Context` reference plus the frame clock so
/// components can shape Glyphon text, query icon metrics, and sample any
/// geometry-affecting animation rules without ever touching input or painting.
pub struct MeasureCtx<'a> {
    ctx: &'a egui::Context,
    time: f64,
    valid_until: Cell<Option<f64>>,
}

impl<'a> MeasureCtx<'a> {
    pub fn new(ctx: &'a egui::Context, time: f64) -> Self {
        Self { ctx, time, valid_until: Cell::new(None) }
    }

    #[inline]
    pub fn egui_ctx(&self) -> &'a egui::Context {
        self.ctx
    }

    #[inline]
    pub fn time(&self) -> f64 {
        self.time
    }

    #[inline]
    pub fn pixels_per_point(&self) -> f32 {
        self.ctx.pixels_per_point()
    }

    /// Record when this layout stops being valid (`None` = valid until next input).
    #[inline]
    pub fn invalid_after(&self, at: f64) {
        self.valid_until.set(earliest_time(self.valid_until.get(), Some(at)));
    }

    /// Sample a geometry-affecting [`AnimChannel`] at `self.time()` and register
    /// its invalidation timestamp so layout re-runs only while it moves.
    #[inline]
    pub fn sample(&self, ch: &AnimChannel) -> f32 {
        if let Some(at) = ch.valid_until(self.time) {
            self.invalid_after(at);
        }
        ch.sample(self.time)
    }

    /// Earliest timestamp at which this layout becomes stale (`None` = idle).
    #[inline]
    pub fn valid_until(&self) -> Option<f64> {
        self.valid_until.get()
    }
}

/// Draw primitive counters captured during one **paint** pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStats {
    pub rects: u32,
    pub strokes: u32,
    pub shapes: u32,
    pub texts: u32,
    pub icons: u32,
}

impl PaintStats {
    pub const fn total(self) -> u32 {
        self.rects + self.strokes + self.shapes + self.texts + self.icons
    }
}

/// Context passed into the **paint** call tree.
///
/// Carries scoped visual transforms (`opacity`, `offset`, clip rect) so any
/// parent can fade, offset, or reveal any child component abstractly without
/// modifying the child.
pub struct PaintCtx<'a> {
    painter: Painter,
    pub time: f64,
    pub stats: PaintStats,
    pub valid_until: Option<f64>,
    opacity: f32,
    offset: Vec2,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> PaintCtx<'a> {
    pub fn new(painter: Painter, time: f64) -> Self {
        Self {
            painter,
            time,
            stats: PaintStats::default(),
            valid_until: None,
            opacity: 1.0,
            offset: Vec2::ZERO,
            _marker: std::marker::PhantomData,
        }
    }

    #[inline]
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    #[inline]
    pub fn offset(&self) -> Vec2 {
        self.offset
    }

    #[inline]
    pub fn apply_opacity(&self, color: Color32) -> Color32 {
        if self.opacity >= 0.999 {
            color
        } else {
            color.gamma_multiply(self.opacity)
        }
    }

    #[inline]
    pub fn apply_pos(&self, pos: Pos2) -> Pos2 {
        pos + self.offset
    }

    #[inline]
    pub fn apply_rect(&self, rect: Rect) -> Rect {
        rect.translate(self.offset)
    }

    /// Record when this painted frame stops being valid (`None` = valid until next input).
    #[inline]
    pub fn invalid_after(&mut self, at: f64) {
        self.valid_until = earliest_time(self.valid_until, Some(at));
    }

    /// Mark this painted frame as actively moving (redraw on next display refresh).
    #[inline]
    pub fn needs_next_frame(&mut self) {
        self.invalid_after(self.time);
    }

    /// Sample a visual [`AnimChannel`] at `self.time` and automatically register
    /// its `valid_until` timestamp with the host.
    #[inline]
    pub fn sample(&mut self, ch: &AnimChannel) -> f32 {
        if let Some(at) = ch.valid_until(self.time) {
            self.invalid_after(at);
        }
        ch.sample(self.time)
    }

    /// Sample a [`Presence`] at `self.time` and automatically register its
    /// `valid_until` timestamp with the host.
    #[inline]
    pub fn sample_presence(&mut self, presence: &Presence) -> PresencePose {
        let pose = presence.pose(self.time);
        if let Some(at) = pose.valid_until {
            self.invalid_after(at);
        }
        pose
    }

    #[inline]
    pub fn painter(&self) -> &Painter {
        &self.painter
    }

    #[inline]
    pub fn clip_rect(&self) -> Rect {
        self.painter.clip_rect()
    }

    fn merge_child(&mut self, child: &PaintCtx<'_>) {
        self.stats.rects += child.stats.rects;
        self.stats.strokes += child.stats.strokes;
        self.stats.shapes += child.stats.shapes;
        self.stats.texts += child.stats.texts;
        self.stats.icons += child.stats.icons;
        self.valid_until = earliest_time(self.valid_until, child.valid_until);
    }

    /// Run `f` with the clip rect intersected against `rect` (in current offset space).
    pub fn with_clip<R>(&mut self, rect: Rect, f: impl FnOnce(&mut PaintCtx<'_>) -> R) -> R {
        let clipped = self.painter.clip_rect().intersect(self.apply_rect(rect));
        let mut child = PaintCtx {
            painter: self.painter.with_clip_rect(clipped),
            time: self.time,
            stats: PaintStats::default(),
            valid_until: None,
            opacity: self.opacity,
            offset: self.offset,
            _marker: std::marker::PhantomData,
        };
        let out = f(&mut child);
        self.merge_child(&child);
        out
    }

    /// Run `f` with nested opacity multiplied by `alpha` (`0.0..=1.0`).
    ///
    /// Short-circuits with zero draw work when the combined opacity is `<= 0.001`.
    pub fn with_opacity(&mut self, alpha: f32, f: impl FnOnce(&mut PaintCtx<'_>)) {
        self.with_transform(alpha, Vec2::ZERO, f);
    }

    /// Run `f` with every child draw primitive translated by `delta`.
    pub fn with_offset(&mut self, delta: Vec2, f: impl FnOnce(&mut PaintCtx<'_>)) {
        self.with_transform(1.0, delta, f);
    }

    /// Run `f` with combined nested opacity and translation offset.
    pub fn with_transform(&mut self, alpha: f32, delta: Vec2, f: impl FnOnce(&mut PaintCtx<'_>)) {
        let next_opacity = self.opacity * alpha.clamp(0.0, 1.0);
        if next_opacity <= 0.001 {
            return;
        }
        let mut child = PaintCtx {
            painter: self.painter.clone(),
            time: self.time,
            stats: PaintStats::default(),
            valid_until: None,
            opacity: next_opacity,
            offset: self.offset + delta,
            _marker: std::marker::PhantomData,
        };
        f(&mut child);
        self.merge_child(&child);
    }

    /// Apply a [`Presence`] rule abstractly around any child painting closure —
    /// registers `valid_until`, short-circuits when hidden, and composes opacity
    /// and directional offset transparently onto all child components.
    pub fn with_presence(&mut self, presence: &Presence, f: impl FnOnce(&mut PaintCtx<'_>)) {
        let pose = self.sample_presence(presence);
        if !pose.visible || pose.alpha <= 0.001 {
            return;
        }
        self.with_transform(pose.alpha, pose.offset, f);
    }

    #[inline]
    pub fn rect_filled(&mut self, rect: Rect, radius: impl Into<CornerRadius>, fill: Color32) {
        if self.opacity <= 0.001 || fill == Color32::TRANSPARENT {
            return;
        }
        self.painter
            .rect_filled(self.apply_rect(rect), radius, self.apply_opacity(fill));
        self.stats.rects += 1;
    }

    #[inline]
    pub fn rect_stroke(
        &mut self,
        rect: Rect,
        radius: impl Into<CornerRadius>,
        mut stroke: Stroke,
        kind: StrokeKind,
    ) {
        if self.opacity <= 0.001 || stroke.width <= 0.0 || stroke.color == Color32::TRANSPARENT {
            return;
        }
        stroke.color = self.apply_opacity(stroke.color);
        self.painter.rect_stroke(self.apply_rect(rect), radius, stroke, kind);
        self.stats.strokes += 1;
    }

    #[inline]
    pub fn circle_filled(&mut self, center: Pos2, radius: f32, fill: Color32) {
        if self.opacity <= 0.001 || fill == Color32::TRANSPARENT {
            return;
        }
        self.painter
            .circle_filled(self.apply_pos(center), radius, self.apply_opacity(fill));
        self.stats.shapes += 1;
    }

    #[inline]
    pub fn circle_stroke(&mut self, center: Pos2, radius: f32, mut stroke: Stroke) {
        if self.opacity <= 0.001 || stroke.width <= 0.0 || stroke.color == Color32::TRANSPARENT {
            return;
        }
        stroke.color = self.apply_opacity(stroke.color);
        self.painter.circle_stroke(self.apply_pos(center), radius, stroke);
        self.stats.strokes += 1;
    }

    #[inline]
    pub fn line_segment(&mut self, pts: [Pos2; 2], mut stroke: Stroke) {
        if self.opacity <= 0.001 || stroke.width <= 0.0 || stroke.color == Color32::TRANSPARENT {
            return;
        }
        stroke.color = self.apply_opacity(stroke.color);
        self.painter
            .line_segment([self.apply_pos(pts[0]), self.apply_pos(pts[1])], stroke);
        self.stats.strokes += 1;
    }

    #[inline]
    pub fn add_shape(&mut self, mut shape: Shape) {
        if self.opacity <= 0.001 {
            return;
        }
        if self.offset != Vec2::ZERO {
            shape.translate(self.offset);
        }
        self.painter.add(shape);
        self.stats.shapes += 1;
    }

    #[inline]
    pub fn shadow(&mut self, rect: Rect, radius: f32, mut shadow: egui::Shadow) {
        if self.opacity <= 0.001 || shadow == egui::Shadow::NONE {
            return;
        }
        shadow.color = self.apply_opacity(shadow.color);
        self.painter
            .add(shadow.as_shape(self.apply_rect(rect), CornerRadius::same(radius.round() as u8)));
        self.stats.shapes += 1;
    }

    #[inline]
    pub fn record_text(&mut self) {
        self.stats.texts += 1;
    }

    #[inline]
    pub fn record_icon(&mut self) {
        self.stats.icons += 1;
    }
}
