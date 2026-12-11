//! Coupled typographic roles, real Glyphon metric extraction, and optical
//! cap-to-baseline trimming.
//!
//! Every role bundles size + 4pt-locked line-height + measure + face as one
//! indivisible unit, separated cleanly from orthogonal [`Ink`] and [`Weight`].

use egui::{Color32, Pos2, Rect, Sense, Ui, pos2, vec2};
use workspace_rs::widgets::{GlyphonLabel, ShapedLabel};

use super::color::ColorSystem;

/// Functional text roles. Every line-height is an exact multiple of 4pt,
/// tightening inversely as font size grows (`1.60×` prose → `1.11×` display).
///
/// Voices are split cleanly:
/// - **Note voice** (`Display`, `Title`, `Heading`, `Prose`) follows the user's
///   chosen Note Font.
/// - **UI voice** (`UiHeading`, `Ui`, `Caption`) always stays in crisp platform
///   UI sans so choosing a serif note font never leaks into dialogs or chrome.
/// - **Code / Tabular voice** (`Code`) is reserved strictly for machine data:
///   paths, shortcuts, numeric telemetry, counts, and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextRole {
    /// 36 / 40pt (1.11×) — site heroes, store tiles, page titles at poster scale.
    Display,
    /// 24 / 28pt (1.17×) — folder titles, document H1, primary page titles.
    Title,
    /// 18 / 24pt (1.33×) — document section headings, H2.
    Heading,
    /// 15 / 24pt (1.60× = 1 baseline unit) — notes, READMEs, sustained reading.
    Prose,
    /// 16 / 20pt (1.25×) — modal titles, sheet/pane headers, KPI headlines (UI sans).
    UiHeading,
    /// 14 / 20pt (1.43×) — chrome labels, list rows, controls (UI sans).
    Ui,
    /// 12 / 16pt (1.33×) — secondary human prose, subtitles, callout bodies, helper copy (UI sans).
    Caption,
    /// 11 / 14pt (1.27×) — tracked section kickers, compact pill labels, and shortcut caps (UI sans).
    /// Explicit typographic floor for desktop UI; nothing in product chrome should render below 11pt.
    Kicker,
    /// 12 / 16pt (1.33×) — paths, shortcuts, numeric telemetry, diagnostics (monospace).
    Code,
}

impl TextRole {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::Title => "Title",
            Self::Heading => "Heading",
            Self::Prose => "Prose",
            Self::UiHeading => "UI Heading",
            Self::Ui => "UI",
            Self::Caption => "Caption",
            Self::Kicker => "Kicker",
            Self::Code => "Code",
        }
    }

    pub const fn size(self) -> f32 {
        match self {
            Self::Display => 36.0,
            Self::Title => 24.0,
            Self::Heading => 18.0,
            Self::Prose => 15.0,
            Self::UiHeading => 16.0,
            Self::Ui => 14.0,
            Self::Caption => 12.0,
            Self::Kicker => 11.0,
            Self::Code => 12.0,
        }
    }

    /// Exact 4pt-grid-locked line-height (14pt for the 11pt Kicker floor).
    pub const fn line_height(self) -> f32 {
        match self {
            Self::Display => 40.0,
            Self::Title => 28.0,
            Self::Heading => 24.0,
            Self::Prose => 24.0,
            Self::UiHeading => 20.0,
            Self::Ui => 20.0,
            Self::Caption => 16.0,
            Self::Kicker => 14.0,
            Self::Code => 16.0,
        }
    }

    pub const fn default_weight(self) -> Weight {
        match self {
            Self::Display | Self::Title | Self::Heading | Self::UiHeading | Self::Kicker => {
                Weight::Strong
            }
            Self::Prose | Self::Ui | Self::Caption | Self::Code => Weight::Regular,
        }
    }

    /// Recommended maximum measure in characters (`ch`), or `None` for unconstrained chrome.
    pub const fn max_measure_ch(self) -> Option<f32> {
        match self {
            Self::Display => Some(24.0),
            Self::Title => Some(36.0),
            Self::Heading => Some(48.0),
            Self::Prose => Some(65.0),
            Self::UiHeading | Self::Ui | Self::Caption | Self::Kicker | Self::Code => None,
        }
    }

    pub const fn uses_note_voice(self) -> bool {
        matches!(self, Self::Display | Self::Title | Self::Heading | Self::Prose)
    }

    pub const fn is_mono(self) -> bool {
        matches!(self, Self::Code)
    }

    pub fn ratio(self) -> f32 {
        self.line_height() / self.size()
    }
}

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
            Self::Primary => cs.neutral.text_high(),
            Self::Secondary => cs.neutral.text_low(),
            Self::Tertiary => cs.muted_text,
            Self::Accent => cs.accent().text_low(),
            Self::Danger => cs.danger().text_low(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Strong,
}

/// Real font metrics for the active text or monospace family, queried straight
/// from Lockbook's font loader (`ttf_parser` measurements).
#[derive(Clone, Copy, Debug)]
pub struct FontMetrics {
    pub family: &'static str,
    pub x_height_em: f32,
    pub ascender_em: f32,
    pub size_adjust: f32,
}

impl FontMetrics {
    pub fn active(mono: bool) -> Self {
        Self {
            family: workspace_rs::font::note_family(mono),
            x_height_em: workspace_rs::font::x_height(mono).unwrap_or(0.52),
            ascender_em: workspace_rs::font::ascender_height(mono).unwrap_or(0.72),
            size_adjust: workspace_rs::font::size_adjust(mono),
        }
    }

    /// Metrics for the fixed platform UI sans (independent of the chosen note font).
    pub fn interface() -> Self {
        Self {
            family: workspace_rs::font::system::platform_sans().unwrap_or("Noto Sans"),
            x_height_em: workspace_rs::font::interface_x_height().unwrap_or(0.52),
            ascender_em: workspace_rs::font::interface_ascender_height().unwrap_or(0.72),
            size_adjust: 1.0,
        }
    }
}

/// Exact measured geometry of a shaped Glyphon text block.
#[derive(Clone, Copy, Debug)]
pub struct MeasuredText {
    /// Full line-box rect in screen coordinates.
    pub box_rect: Rect,
    /// Optically trimmed rect from first ascender-top to last baseline.
    pub ink_rect: Rect,
    pub line_height: f32,
    pub lines: usize,
    /// Distance from `box_rect.top()` to the first line's true Glyphon baseline.
    pub first_baseline_offset: f32,
    /// Ascender height in points (`ascender_em * font_size`).
    pub ascender_h: f32,
    /// Lowercase x-height in points (`x_height_em * font_size`).
    pub x_h: f32,
    /// Invisible vertical air above the first line's ascender inside `box_rect`.
    pub top_air: f32,
    /// Invisible vertical space below the last line's baseline inside `box_rect`.
    pub bottom_air: f32,
}

impl MeasuredText {
    pub fn baseline_y(&self, line: usize) -> f32 {
        self.box_rect.top() + self.first_baseline_offset + line as f32 * self.line_height
    }

    pub fn ascender_y(&self, line: usize) -> f32 {
        self.baseline_y(line) - self.ascender_h
    }

    pub fn x_height_y(&self, line: usize) -> f32 {
        self.baseline_y(line) - self.x_h
    }
}

/// Measure the real average character advance width (`1ch`) of the active font
/// at `size` by shaping a mixed Latin + digit sample through Glyphon.
pub fn measure_ch_width(ctx: &egui::Context, size: f32, line_height: f32, mono: bool) -> f32 {
    const SAMPLE: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let shaped = shape_label(
        ctx,
        SAMPLE,
        size,
        line_height,
        Weight::Regular,
        Color32::WHITE,
        f32::MAX,
        1,
        mono,
        !mono,
    );
    (shaped.size.x / SAMPLE.len() as f32).max(4.0)
}

/// Shape any text through Lockbook's real `GlyphonLabel` pipeline.
#[allow(clippy::too_many_arguments)]
pub fn shape_label<'a>(
    ctx: &egui::Context, text: &'a str, size: f32, line_height: f32, weight: Weight,
    color: Color32, max_width: f32, max_lines: usize, mono: bool, voice: bool,
) -> ShapedLabel {
    let bold = weight == Weight::Strong;
    let mut label = GlyphonLabel::new_rich(vec![(text, bold)], color)
        .font_size(size)
        .line_height(line_height)
        .max_width(max_width.max(16.0))
        .text_overflow(workspace_rs::widgets::TextOverflow::EndEllipsis)
        .max_lines(max_lines);

    if mono {
        let family = workspace_rs::font::note_family(true);
        let adjust = workspace_rs::font::size_adjust(true);
        label = label
            .mono()
            .family(family)
            .font_size(size * adjust)
            .line_height(line_height);
    } else if voice {
        let family = workspace_rs::font::note_family(false);
        if let Some(adjust) = workspace_rs::font::load_family(ctx, family) {
            label = label
                .family(family)
                .font_size(size * adjust)
                .line_height(line_height);
        }
    }

    label.build(ctx)
}

/// Shape and measure a text block without painting yet.
#[allow(clippy::too_many_arguments)]
pub fn prepare_custom<'a>(
    ctx: &egui::Context, text: &'a str, size: f32, line_height: f32, weight: Weight,
    color: Color32, max_width: f32, max_lines: usize, mono: bool, voice: bool,
) -> (ShapedLabel, MeasuredText) {
    let metrics = if mono {
        FontMetrics::active(true)
    } else if voice {
        FontMetrics::active(false)
    } else {
        FontMetrics::interface()
    };
    let shaped =
        shape_label(ctx, text, size, line_height, weight, color, max_width, max_lines, mono, voice);
    let first_baseline = shaped.baseline(ctx).unwrap_or(line_height * 0.78);
    let lines = ((shaped.size.y / line_height).round() as usize).max(1);
    let ascender_h = metrics.ascender_em * size;
    let x_h = metrics.x_height_em * size;
    let top_air = (first_baseline - ascender_h).max(0.0);
    let last_baseline = first_baseline + (lines - 1) as f32 * line_height;
    let bottom_air = (shaped.size.y - last_baseline).max(0.0);

    let box_rect = Rect::from_min_size(Pos2::ZERO, shaped.size);
    let ink_rect = Rect::from_min_max(pos2(0.0, top_air), pos2(shaped.size.x, last_baseline));

    (
        shaped,
        MeasuredText {
            box_rect,
            ink_rect,
            line_height,
            lines,
            first_baseline_offset: first_baseline,
            ascender_h,
            x_h,
            top_air,
            bottom_air,
        },
    )
}

/// Paint a `TextRole` block using standard line-box allocation.
pub fn paint_role(
    ui: &mut Ui, cs: &ColorSystem, role: TextRole, ink: Ink, weight: Option<Weight>, text: &str,
    max_width: f32, max_lines: usize,
) -> MeasuredText {
    let w = weight.unwrap_or_else(|| role.default_weight());
    paint_custom(
        ui,
        text,
        role.size(),
        role.line_height(),
        w,
        ink.resolve(cs),
        max_width,
        max_lines,
        role.is_mono(),
        role.uses_note_voice(),
        false,
    )
}

/// Paint a `TextRole` block with optical ascender-to-baseline trim.
pub fn paint_role_trimmed(
    ui: &mut Ui, cs: &ColorSystem, role: TextRole, ink: Ink, weight: Option<Weight>, text: &str,
    max_width: f32, max_lines: usize,
) -> MeasuredText {
    let w = weight.unwrap_or_else(|| role.default_weight());
    paint_custom(
        ui,
        text,
        role.size(),
        role.line_height(),
        w,
        ink.resolve(cs),
        max_width,
        max_lines,
        role.is_mono(),
        role.uses_note_voice(),
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn paint_custom(
    ui: &mut Ui, text: &str, size: f32, line_height: f32, weight: Weight, color: Color32,
    max_width: f32, max_lines: usize, mono: bool, voice: bool, trim_optical: bool,
) -> MeasuredText {
    let (shaped, mut measured) = prepare_custom(
        ui.ctx(),
        text,
        size,
        line_height,
        weight,
        color,
        max_width,
        max_lines,
        mono,
        voice,
    );

    if trim_optical {
        let trim_size = vec2(measured.ink_rect.width(), measured.ink_rect.height().max(1.0));
        let (alloc, _) = ui.allocate_exact_size(trim_size, Sense::hover());
        let box_min = pos2(alloc.left(), alloc.top() - measured.top_air);
        shaped.paint(ui.painter(), box_min);
        measured.box_rect = Rect::from_min_size(box_min, measured.box_rect.size());
        measured.ink_rect = alloc;
    } else {
        let (alloc, _) = ui.allocate_exact_size(measured.box_rect.size(), Sense::hover());
        shaped.paint(ui.painter(), alloc.min);
        measured.box_rect = alloc;
        measured.ink_rect = Rect::from_min_max(
            pos2(alloc.left(), alloc.top() + measured.top_air),
            pos2(alloc.right(), alloc.bottom() - measured.bottom_air),
        );
    }

    measured
}

/// Paint a prepared `ShapedLabel` so its first baseline lands exactly on `baseline_y` at `x`.
pub fn paint_on_baseline(
    painter: &egui::Painter, shaped: ShapedLabel, mut measured: MeasuredText, x: f32,
    baseline_y: f32,
) -> MeasuredText {
    let top = baseline_y - measured.first_baseline_offset;
    let pos = pos2(x, top);
    shaped.paint(painter, pos);
    measured.box_rect = Rect::from_min_size(pos, measured.box_rect.size());
    measured.ink_rect = Rect::from_min_max(
        pos2(pos.x, pos.y + measured.top_air),
        pos2(
            pos.x + measured.box_rect.width(),
            pos.y + measured.box_rect.height() - measured.bottom_air,
        ),
    );
    measured
}

/// Paint a single-line Glyphon text run aligned around `(x, y)` using `align`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_aligned_custom(
    ui: &Ui, x: f32, y: f32, text: &str, size: f32, line_height: f32, weight: Weight,
    color: egui::Color32, mono: bool, align: egui::Align2,
) {
    let (shaped, m) =
        prepare_custom(ui.ctx(), text, size, line_height, weight, color, f32::MAX, 1, mono, false);
    let px = match align.x() {
        egui::Align::LEFT => x,
        egui::Align::Center => x - m.box_rect.width() * 0.5,
        egui::Align::RIGHT => x - m.box_rect.width(),
    };
    let baseline_y = match align.y() {
        egui::Align::TOP => y + m.ascender_h,
        egui::Align::Center => y + m.ascender_h * 0.5,
        egui::Align::BOTTOM => y,
    };
    paint_on_baseline(ui.painter(), shaped, m, px, baseline_y);
}

/// 10.5pt monospace diagram annotation rendered through Glyphon, positioned by `align` at `(x, y)`.
pub(crate) fn paint_callout(
    ui: &Ui, x: f32, y: f32, text: &str, color: egui::Color32, align: egui::Align2,
) {
    paint_aligned_custom(ui, x, y, text, 10.5, 14.0, Weight::Regular, color, true, align);
}
