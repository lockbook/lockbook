//! Five UI text roles in platform UI sans + monospace, 12pt floor.
//!
//! # Goals & Challenges
//!
//! UI text needs clear hierarchy without dozens of nearly identical styles, and
//! a user's note font should never spill into buttons or sidebars. Earlier
//! 11–12.5pt labels felt tiny next to modern desktop apps. Centering text by its
//! full line box also looked slightly off inside buttons because the empty space
//! above and below letters isn't even.
//!
//! # Approach
//!
//! Stick to five UI styles in the system sans font plus monospace: Title
//! (24/28), Heading (16/20), Body (14/20), Caption (12/16), and Mono (12/16),
//! with nothing smaller than 12pt. Instead of adding more sizes, we create
//! hierarchy with three text colors (primary, secondary, muted) and two weights
//! (regular and bold). Labels are centered using real letter height rather than
//! the outer line box.
//!
//! # Implementation
//!
//! Each label is laid out once through Lockbook's Glyphon text shaper, saving
//! its real baseline and letter height so painting only applies color without
//! reshaping.
//!
//! ```ignore
//! let label = shape_role(m, TextRole::Body, None, "Save", 240.0, 1);
//! let top = label.metrics.box_top_for_optical_center(center_y);
//! label.paint_at(p, pos2(x, top), Ink::Primary.resolve(cs));
//! ```

use egui::{Color32, Pos2, Rect, pos2};
use crate::{GlyphonLabel, ShapedLabel, TextOverflow};

use crate::core::{MeasureCtx, PaintCtx, Size};
use crate::tokens::color::ColorSystem;

/// The 5 desktop UI text roles (12pt floor, 4pt-locked line heights).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextRole {
    /// 24 / 28pt — view & Folder Home titles, top-level headers.
    Title,
    /// 16 / 20pt — modal/sheet headers, section titles.
    Heading,
    /// 14 / 20pt — default UI chrome: buttons, rows, inputs, copy.
    Body,
    /// 12 / 16pt — subtitles, metadata, pills, kickers (`Strong`); 12pt floor.
    Caption,
    /// 12 / 16pt — paths, code, keyboard chords, tabular telemetry.
    Mono,
}

impl TextRole {
    pub const ALL: [Self; 5] = [
        Self::Title,
        Self::Heading,
        Self::Body,
        Self::Caption,
        Self::Mono,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Heading => "Heading",
            Self::Body => "Body",
            Self::Caption => "Caption",
            Self::Mono => "Mono",
        }
    }

    pub const fn size(self) -> f32 {
        match self {
            Self::Title => 24.0,
            Self::Heading => 16.0,
            Self::Body => 14.0,
            Self::Caption => 12.0,
            Self::Mono => 12.0,
        }
    }

    pub const fn line_height(self) -> f32 {
        match self {
            Self::Title => 28.0,
            Self::Heading => 20.0,
            Self::Body => 20.0,
            Self::Caption => 16.0,
            Self::Mono => 16.0,
        }
    }

    pub const fn default_weight(self) -> Weight {
        match self {
            Self::Title | Self::Heading => Weight::Strong,
            Self::Body | Self::Caption | Self::Mono => Weight::Regular,
        }
    }

    pub const fn is_mono(self) -> bool {
        matches!(self, Self::Mono)
    }

    pub const fn voice_label(self) -> &'static str {
        if self.is_mono() { "Mono" } else { "UI Sans" }
    }
}

/// Semantic ink voice resolved against [`ColorSystem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Primary,
    Secondary,
    Tertiary,
    Accent,
    Danger,
}

impl Ink {
    pub fn resolve(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Primary => cs.neutral.text_primary,
            Self::Secondary => cs.neutral.text_secondary,
            Self::Tertiary => cs.neutral.text_muted,
            Self::Accent => cs.accent().ink,
            Self::Danger => cs.danger().ink,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Strong,
}

/// Real font metrics queried from Lockbook's font loader.
#[derive(Clone, Copy, Debug)]
pub struct FontMetrics {
    pub family: &'static str,
    pub x_height_em: f32,
    pub ascender_em: f32,
}

impl FontMetrics {
    pub fn mono() -> Self {
        Self {
            family: crate::font::note_family(true),
            x_height_em: crate::font::x_height(true).unwrap_or(0.52),
            ascender_em: crate::font::ascender_height(true).unwrap_or(0.72),
        }
    }

    pub fn interface() -> Self {
        Self {
            family: crate::font::system::platform_sans().unwrap_or("Noto Sans"),
            x_height_em: crate::font::x_height(false).unwrap_or(0.52),
            ascender_em: crate::font::ascender_height(false).unwrap_or(0.72),
        }
    }
}

/// Exact metrics of a shaped Glyphon text block.
#[derive(Clone, Copy, Debug)]
pub struct MeasuredText {
    pub size: Size,
    pub line_height: f32,
    pub lines: usize,
    pub first_baseline_offset: f32,
    pub ascender_h: f32,
    pub x_h: f32,
    pub top_air: f32,
    pub bottom_air: f32,
}

impl MeasuredText {
    /// Y-offset from top of box to vertically center the optical cap height
    /// (`ascender_h`) on `center_y`.
    pub fn box_top_for_optical_center(&self, center_y: f32) -> f32 {
        let target_baseline = center_y + self.ascender_h * 0.5;
        target_baseline - self.first_baseline_offset
    }

    pub fn baseline_y_from_top(&self, box_top: f32) -> f32 {
        box_top + self.first_baseline_offset
    }
}

/// A Glyphon text run shaped during `layout()`, ready to paint at any position
/// and color during `paint()` without re-shaping.
#[derive(Clone)]
pub struct ShapedText {
    shaped: ShapedLabel,
    pub metrics: MeasuredText,
}

impl ShapedText {
    #[inline]
    pub fn size(&self) -> Size {
        self.metrics.size
    }

    #[inline]
    pub fn width(&self) -> f32 {
        self.metrics.size.w
    }

    #[inline]
    pub fn height(&self) -> f32 {
        self.metrics.size.h
    }

    /// Paint with top-left of line box at `top_left`.
    pub fn paint_at(&self, p: &mut PaintCtx<'_>, top_left: Pos2, color: Color32) {
        if p.opacity() <= 0.001 {
            return;
        }
        let col = p.apply_opacity(color);
        let pos = p.apply_pos(top_left);
        self.shaped.clone().with_color(col).paint(p.painter(), pos);
        p.record_text();
    }

    /// Paint preserving per-span colors baked at shape time (e.g. from [`shape_colored`]).
    pub fn paint_baked_at(&self, p: &mut PaintCtx<'_>, top_left: Pos2) {
        if p.opacity() <= 0.001 {
            return;
        }
        let pos = p.apply_pos(top_left);
        self.shaped.clone().paint(p.painter(), pos);
        p.record_text();
    }

    /// Paint so the first line's optical baseline lands on `baseline_y`.
    pub fn paint_on_baseline(&self, p: &mut PaintCtx<'_>, left_x: f32, baseline_y: f32, color: Color32) {
        let top = baseline_y - self.metrics.first_baseline_offset;
        self.paint_at(p, pos2(left_x, top), color);
    }

    /// Paint centered optically inside `rect`.
    pub fn paint_centered(&self, p: &mut PaintCtx<'_>, rect: Rect, color: Color32) {
        let left = rect.center().x - self.width() * 0.5;
        let top = self.metrics.box_top_for_optical_center(rect.center().y);
        self.paint_at(p, pos2(left, top), color);
    }
}

/// Shape text for a [`TextRole`] during the **measure/layout** phase.
pub fn shape_role(
    m: &MeasureCtx<'_>,
    role: TextRole,
    weight: Option<Weight>,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> ShapedText {
    shape_custom(
        m,
        text,
        role.size(),
        role.line_height(),
        weight.unwrap_or_else(|| role.default_weight()),
        max_width,
        max_lines,
        role.is_mono(),
    )
}

/// Shape text for a [`TextRole`] scaled by a zoom factor (for zoomable canvases),
/// quantizing to 0.5pt steps while preserving the role's exact proportions at `1.0`.
pub fn shape_role_scaled(
    m: &MeasureCtx<'_>,
    role: TextRole,
    weight: Option<Weight>,
    text: &str,
    max_width: f32,
    max_lines: usize,
    scale: f32,
) -> ShapedText {
    let sz = ((role.size() * scale).clamp(8.5, 48.0) * 2.0).round() * 0.5;
    let lh = (role.line_height() * (sz / role.size())).ceil();
    shape_custom(
        m,
        text,
        sz,
        lh,
        weight.unwrap_or_else(|| role.default_weight()),
        max_width,
        max_lines,
        role.is_mono(),
    )
}

/// Shape text with an explicit font family override (e.g. font-picker preview pills).
#[allow(clippy::too_many_arguments)]
pub fn shape_family(
    m: &MeasureCtx<'_>,
    text: &str,
    family: &'static str,
    size: f32,
    line_height: f32,
    weight: Weight,
    max_width: f32,
    max_lines: usize,
    mono: bool,
) -> ShapedText {
    let ctx = m.egui_ctx();
    let metrics = if mono { FontMetrics::mono() } else { FontMetrics::interface() };
    let bold = weight == Weight::Strong;
    let clamped_w = if max_width.is_finite() { max_width.max(16.0) } else { f32::MAX };
    let mut label = GlyphonLabel::new_rich(vec![(text, bold)], Color32::WHITE)
        .family(family)
        .font_size(size)
        .line_height(line_height)
        .max_width(clamped_w)
        .text_overflow(TextOverflow::EndEllipsis)
        .max_lines(max_lines);
    if mono {
        label = label.mono();
    }
    let shaped = label.build(ctx);
    let first_baseline = shaped.baseline(ctx).unwrap_or(line_height * 0.78);
    let lines = ((shaped.size.y / line_height).round() as usize).max(1);
    let ascender_h = metrics.ascender_em * size;
    let x_h = metrics.x_height_em * size;
    let top_air = (first_baseline - ascender_h).max(0.0);
    let last_baseline = first_baseline + (lines - 1) as f32 * line_height;
    let bottom_air = (shaped.size.y - last_baseline).max(0.0);
    ShapedText {
        metrics: MeasuredText {
            size: Size::new(shaped.size.x, shaped.size.y),
            line_height,
            lines,
            first_baseline_offset: first_baseline,
            ascender_h,
            x_h,
            top_air,
            bottom_air,
        },
        shaped,
    }
}

/// Shape custom text metrics during the **measure/layout** phase.
#[allow(clippy::too_many_arguments)]
pub fn shape_custom(
    m: &MeasureCtx<'_>,
    text: &str,
    size: f32,
    line_height: f32,
    weight: Weight,
    max_width: f32,
    max_lines: usize,
    mono: bool,
) -> ShapedText {
    let ctx = m.egui_ctx();
    let metrics = if mono { FontMetrics::mono() } else { FontMetrics::interface() };

    let bold = weight == Weight::Strong;
    let clamped_w = if max_width.is_finite() { max_width.max(16.0) } else { f32::MAX };
    let mut label = GlyphonLabel::new_rich(vec![(text, bold)], Color32::WHITE)
        .font_size(size)
        .line_height(line_height)
        .max_width(clamped_w)
        .text_overflow(TextOverflow::EndEllipsis)
        .max_lines(max_lines);

    if mono {
        let family = crate::font::note_family(true);
        let adjust = crate::font::size_adjust(true);
        label = label.mono().family(family).font_size(size * adjust).line_height(line_height);
    }

    let shaped = label.build(ctx);
    let first_baseline = shaped.baseline(ctx).unwrap_or(line_height * 0.78);
    let lines = ((shaped.size.y / line_height).round() as usize).max(1);
    let ascender_h = metrics.ascender_em * size;
    let x_h = metrics.x_height_em * size;
    let top_air = (first_baseline - ascender_h).max(0.0);
    let last_baseline = first_baseline + (lines - 1) as f32 * line_height;
    let bottom_air = (shaped.size.y - last_baseline).max(0.0);

    ShapedText {
        metrics: MeasuredText {
            size: Size::new(shaped.size.x, shaped.size.y),
            line_height,
            lines,
            first_baseline_offset: first_baseline,
            ascender_h,
            x_h,
            top_air,
            bottom_air,
        },
        shaped,
    }
}

/// Shape multi-span rich text (`(text, bold)`) for a [`TextRole`] during Phase 2 (`layout`).
///
/// Paint with [`ShapedText::paint_at`] to supply the uniform ink color.
pub fn shape_rich(
    m: &MeasureCtx<'_>,
    role: TextRole,
    spans: &[(&str, bool)],
    max_width: f32,
    max_lines: usize,
) -> ShapedText {
    let ctx = m.egui_ctx();
    let size = role.size();
    let line_height = role.line_height();
    let metrics = if role.is_mono() { FontMetrics::mono() } else { FontMetrics::interface() };
    let clamped_w = if max_width.is_finite() { max_width.max(16.0) } else { f32::MAX };
    let mut label = GlyphonLabel::new_rich(spans.to_vec(), Color32::WHITE)
        .font_size(size)
        .line_height(line_height)
        .max_width(clamped_w)
        .text_overflow(TextOverflow::EndEllipsis)
        .max_lines(max_lines);
    if role.is_mono() {
        let family = crate::font::note_family(true);
        let adjust = crate::font::size_adjust(true);
        label = label.mono().family(family).font_size(size * adjust).line_height(line_height);
    }
    let shaped = label.build(ctx);
    let first_baseline = shaped.baseline(ctx).unwrap_or(line_height * 0.78);
    let lines = ((shaped.size.y / line_height).round() as usize).max(1);
    let ascender_h = metrics.ascender_em * size;
    let x_h = metrics.x_height_em * size;
    let top_air = (first_baseline - ascender_h).max(0.0);
    let last_baseline = first_baseline + (lines - 1) as f32 * line_height;
    let bottom_air = (shaped.size.y - last_baseline).max(0.0);
    ShapedText {
        metrics: MeasuredText {
            size: Size::new(shaped.size.x, shaped.size.y),
            line_height,
            lines,
            first_baseline_offset: first_baseline,
            ascender_h,
            x_h,
            top_air,
            bottom_air,
        },
        shaped,
    }
}

/// Shape multi-span text with per-span optional color overrides (`(text, color)`).
///
/// Paint with [`ShapedText::paint_baked_at`] so per-span highlight colors are preserved.
pub fn shape_colored(
    m: &MeasureCtx<'_>,
    role: TextRole,
    spans: &[(&str, Option<Color32>)],
    default_color: Color32,
    max_width: f32,
    max_lines: usize,
) -> ShapedText {
    let ctx = m.egui_ctx();
    let size = role.size();
    let line_height = role.line_height();
    let metrics = if role.is_mono() { FontMetrics::mono() } else { FontMetrics::interface() };
    let clamped_w = if max_width.is_finite() { max_width.max(16.0) } else { f32::MAX };
    let mut label = GlyphonLabel::new_colored(spans.to_vec(), default_color)
        .font_size(size)
        .line_height(line_height)
        .max_width(clamped_w)
        .text_overflow(TextOverflow::EndEllipsis)
        .max_lines(max_lines);
    if role.is_mono() {
        let family = crate::font::note_family(true);
        let adjust = crate::font::size_adjust(true);
        label = label.mono().family(family).font_size(size * adjust).line_height(line_height);
    }
    let shaped = label.build(ctx);
    let first_baseline = shaped.baseline(ctx).unwrap_or(line_height * 0.78);
    let lines = ((shaped.size.y / line_height).round() as usize).max(1);
    let ascender_h = metrics.ascender_em * size;
    let x_h = metrics.x_height_em * size;
    let top_air = (first_baseline - ascender_h).max(0.0);
    let last_baseline = first_baseline + (lines - 1) as f32 * line_height;
    let bottom_air = (shaped.size.y - last_baseline).max(0.0);
    ShapedText {
        metrics: MeasuredText {
            size: Size::new(shaped.size.x, shaped.size.y),
            line_height,
            lines,
            first_baseline_offset: first_baseline,
            ascender_h,
            x_h,
            top_air,
            bottom_air,
        },
        shaped,
    }
}

/// Tracking gap between individual tokens of a keyboard shortcut chord (`2pt`).
pub const SHORTCUT_TOKEN_GAP: f32 = 2.0;

/// Split keyboard shortcut labels like `"⇧⌘P"` or `"⌘ Esc"` into discrete tokens.
pub fn shortcut_tokens(s: &str) -> Vec<&str> {
    if s.contains(' ') {
        s.split_whitespace().collect()
    } else if s.contains('+') && s.len() > 1 {
        s.split('+').filter(|p| !p.is_empty()).collect()
    } else if s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric()) {
        vec![s]
    } else {
        s.char_indices().map(|(i, c)| &s[i..i + c.len_utf8()]).collect()
    }
}

/// Shape one token of a keyboard shortcut.
///
/// Non-ASCII modifier glyphs (`⇧`, `⌘`, `⌥`, `⌃`) use platform UI sans
/// ([`TextRole::Caption`]) so they keep their native proportional advances and
/// never collide when paired in multi-modifier chords like `"⇧⌘P"`; ASCII keys
/// stay in [`TextRole::Mono`].
pub fn shape_shortcut_token(m: &MeasureCtx<'_>, token: &str) -> ShapedText {
    let role = if token.is_ascii() { TextRole::Mono } else { TextRole::Caption };
    shape_role(m, role, Some(Weight::Regular), token, 80.0, 1)
}

/// A pre-shaped keyboard shortcut chord ready for zero-reshape painting.
#[derive(Clone)]
pub struct ShapedShortcut {
    pub tokens: Vec<ShapedText>,
    pub width: f32,
    pub height: f32,
}

impl ShapedShortcut {
    /// Shape `text` during Phase 2 (`layout`) with per-token spacing so
    /// multi-modifier chords (`"⇧⌘P"`, `"⇧⌘N"`) never overlap.
    pub fn shape(m: &MeasureCtx<'_>, text: &str) -> Self {
        let tokens: Vec<ShapedText> = shortcut_tokens(text)
            .into_iter()
            .map(|tok| shape_shortcut_token(m, tok))
            .collect();
        let width = tokens.iter().map(ShapedText::width).sum::<f32>()
            + SHORTCUT_TOKEN_GAP * (tokens.len().saturating_sub(1) as f32);
        let height = tokens
            .iter()
            .map(ShapedText::height)
            .fold(TextRole::Mono.line_height(), f32::max);
        Self { tokens, width, height }
    }

    /// Paint every token left-to-right starting at `left_x`, optically centered
    /// vertically around `center_y`.
    pub fn paint_at_center_y(&self, p: &mut PaintCtx<'_>, left_x: f32, center_y: f32, color: Color32) {
        let mut x = left_x;
        for (i, tok) in self.tokens.iter().enumerate() {
            if i > 0 {
                x += SHORTCUT_TOKEN_GAP;
            }
            let top = tok.metrics.box_top_for_optical_center(center_y);
            tok.paint_at(p, pos2(x, top), color);
            x += tok.width();
        }
    }
}
