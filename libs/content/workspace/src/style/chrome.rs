//! Shared chrome metrics + keyboard badges.
//!
//! ## Height ladder
//! | Name | ~pts | Role |
//! |------|------|------|
//! | [`control_height`] | ~28 | buttons, field, picker, menu rows |
//! | [`CHROME_BAND_H`] | 40 | desktop titleband, markdown toolbar |
//! | segmented | ≈ control | exclusive strip (see `segmented`) |
//! | form row | control | labeled settings rows (group pad is Spacers) |
//! | toggle | ~22 | switch thumb track (intentionally smaller) |

use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect,
    Response, Sense, Shadow, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::color::{Theme, ThemeExt};
use super::space::Space;
use super::space::control as control_space;
use super::typography::TypeRole;
use crate::theme::palette_v2::Mode;

/// Control transition duration (also `Style::animation_time`).
pub const HOVER_ANIM_SECS: f32 = 0.20;
/// Hard cap for chrome motion (sidebar, surface reveal, overlay fades).
/// Hover/toggle may be shorter; nothing should run longer.
pub const ANIM_MAX_SECS: f32 = 0.22;
/// Toggle thumb travel — snappier than general hover.
pub const TOGGLE_ANIM_SECS: f32 = 0.14;
/// After leaving a tip host, stay “hot” this long so the next host can chain
/// without a second dwell (see [`super::tip`]).
pub const TIP_CHAIN_GRACE_SECS: f32 = 0.40;
/// The shorter dwell a chained tip waits for.
pub const TIP_CHAIN_DWELL_SECS: f32 = 0.15;

/// Corner radius steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Radius {
    /// 4 pt — swatches, tight chips, dense chrome.
    Sm,
    /// 8 pt — buttons, fields, rows.
    Control,
    /// 12 pt — sheets, large panels.
    Surface,
}

impl Radius {
    pub const fn pts(self) -> u8 {
        match self {
            Radius::Sm => 4,
            Radius::Control => 8,
            Radius::Surface => 12,
        }
    }

    pub fn corner(self) -> egui::CornerRadius {
        egui::CornerRadius::same(self.pts())
    }
}

/// Resting outline width (wireframe buttons, fields, frames).
pub const STROKE_HAIRLINE: f32 = 1.0;

/// Inset a fill rect so a [`StrokeKind::Outside`] hairline of [`STROKE_HAIRLINE`]
/// is fully visible inside `clip` (panel edge, window top, sibling panels).
///
/// **Outside stroke is free only when there is free space outside `fill`.** At a
/// hard edge (screen top, SidePanel join, parent clip), the fill must be pulled
/// in by one hairline or the stroke is clipped / covered by the neighbor.
/// Open edges (e.g. active tab bottom → workspace) can skip that side by
/// expanding `clip` past the intentional bleed.
///
/// Prefer this over ad-hoc ±1 hacks when painting edge chrome (tabs, flush plates).
pub fn fit_outside_stroke_fill(fill: egui::Rect, clip: egui::Rect) -> egui::Rect {
    let m = STROKE_HAIRLINE;
    let mut min = fill.min;
    let mut max = fill.max;
    // If Outside would land left of clip, pull fill right.
    if fill.left() - m < clip.left() {
        min.x = clip.left() + m;
    }
    if fill.right() + m > clip.right() {
        max.x = clip.right() - m;
    }
    if fill.top() - m < clip.top() {
        min.y = clip.top() + m;
    }
    if fill.bottom() + m > clip.bottom() {
        max.y = clip.bottom() - m;
    }
    if max.x < min.x + 1.0 {
        max.x = min.x + 1.0;
    }
    if max.y < min.y + 1.0 {
        max.y = min.y + 1.0;
    }
    egui::Rect::from_min_max(min, max)
}

/// Body line box for fields / control chrome.
pub fn control_line_height() -> f32 {
    TypeRole::Body.line_height()
}

/// Control height: vertical pad + line box + vertical pad.
pub fn control_height() -> f32 {
    control_space::PAD_Y.pts() * 2.0 + control_line_height()
}

/// Desktop titleband and markdown toolbar — same strip.
pub const CHROME_BAND_H: f32 = 40.0;
/// Phosphor on [`CHROME_BAND_H`] (titleband pane/nav, markdown toolbar).
pub const CHROME_BAND_GLYPH: f32 = 18.0;

/// Square hit for a Phosphor mark inside a control (field clear, chip dismiss).
///
/// Glyph is body-size Phosphor ([`phosphor_ui_font_id`] via
/// [`super::button::icon_button_hit`]); this is only the hover/click square —
/// the inner band after vertical pads, same height as a field’s leading icon slot.
pub fn control_icon_hit() -> f32 {
    control_line_height()
}

/// Uniform inset for row hover/select washes (all four sides).
///
/// File rows, menu rows, nav: **1 px** air so adjacent washes read as separate
/// plates. Overlay scrollbars do not change content width (floating); when the
/// thumb is visible it may cover the right edge of the wash — that is paint
/// order, not layout.
pub fn row_wash_inset() -> f32 {
    1.0
}

/// Ink for surface shadows; one mix for overlay and pin so they scale as a
/// family. Dark alpha lands a little under light's L* drop at the plate edge.
fn shadow_ink(t: &Theme) -> Color32 {
    match t.current {
        Mode::Light => Color32::from_black_alpha(36),
        Mode::Dark => Color32::from_black_alpha(160),
    }
}

/// Soft float under menus, pickers, floating plates (islands).
pub fn overlay_shadow(t: &Theme) -> Shadow {
    Shadow { offset: [0, 4], blur: 12, spread: 0, color: shadow_ink(t) }
}

/// How deep content fades out at an edge of its scroller with more beyond.
pub const EDGE_FADE: Space = Space::Lg;

/// Paints `rect` from `from` at its top (or left) edge to `to` at its bottom
/// (or right): over content, `from` the surface and `to` clear fades it out
/// toward that edge.
pub fn paint_fade(painter: &egui::Painter, rect: Rect, from: Color32, to: Color32, vertical: bool) {
    let (a, b, c, d) = if vertical { (from, from, to, to) } else { (from, to, from, to) };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), a);
    mesh.colored_vertex(rect.right_top(), b);
    mesh.colored_vertex(rect.left_bottom(), c);
    mesh.colored_vertex(rect.right_bottom(), d);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Contact shadow for held-in-place chrome (sticky pins).
/// [`overlay_shadow`]'s blur and ink at half the lift: offset 2, blur 12.
pub fn pin_shadow(t: &Theme) -> Shadow {
    Shadow { offset: [0, 2], blur: 12, spread: 0, color: shadow_ink(t) }
}

/// Canvas plate frame for floating menus / pickers (fill + shadow).
///
/// Uses real `inner_margin` so kids are not flush to the edge; Frame’s hardcoded
/// Inside stroke is acceptable here. For **flush** plates prefer
/// [`paint_plate`] / [`plate_content`] (Outside stroke).
pub fn canvas_overlay_frame(t: &Theme, inner_pad: Space) -> Frame {
    let p = inner_pad.pts() as i8;
    let mut frame = Frame::new()
        .fill(t.neutral_bg())
        .corner_radius(Radius::Control.corner())
        .inner_margin(Margin::same(p))
        .shadow(overlay_shadow(t));
    if t.high_contrast {
        frame = frame.stroke(Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary()));
    }
    frame
}

/// Fill + hairline on a known rect. **`StrokeKind::Outside`** so later child
/// fills flush to `rect` cannot cover the border.
///
/// egui [`Frame`] hardcodes Inside stroke — do not use Frame for flush plates.
pub fn paint_plate(
    ui: &Ui, rect: Rect, radius: impl Into<CornerRadius>, fill: Color32, hairline: Color32,
) {
    ui.painter().rect(
        rect,
        radius,
        fill,
        Stroke::new(STROKE_HAIRLINE, hairline),
        StrokeKind::Outside,
    );
}

/// Outside hairline only (transparent fill — e.g. list/tree chrome over parent).
pub fn paint_plate_stroke(ui: &Ui, rect: Rect, radius: impl Into<CornerRadius>, hairline: Color32) {
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(STROKE_HAIRLINE, hairline),
        StrokeKind::Outside,
    );
}

/// Content-sized plate: Frame for **fill + layout only**, Outside hairline after.
///
/// Prefer this over `Frame::stroke` whenever children may paint flush to the edge.
pub fn plate_content(
    ui: &mut Ui, fill: Color32, hairline: Color32, radius: impl Into<CornerRadius>,
    add: impl FnOnce(&mut Ui),
) -> Response {
    let radius = radius.into();
    let out = Frame::new()
        .fill(fill)
        .corner_radius(radius)
        .inner_margin(0.0)
        .show(ui, add);
    paint_plate_stroke(ui, out.response.rect, radius, hairline);
    out.response
}

/// Fill on a known rect, lifted off what's under it by `shadow`.
pub fn paint_plate_shadow(
    ui: &Ui, rect: Rect, radius: impl Into<CornerRadius>, fill: Color32, shadow: Shadow,
) {
    let radius = radius.into();
    ui.painter().add(shadow.as_shape(rect, radius));
    ui.painter().rect_filled(rect, radius, fill);
}

/// The hairline around a surface that is part of the note (a code block, a
/// table, a link card, an image's box), painted over its content.
pub fn paint_doc_border(
    painter: &egui::Painter, rect: Rect, radius: impl Into<CornerRadius>, t: &Theme,
) {
    let stroke = egui::Stroke::new(1.0, t.neutral_bg_tertiary());
    painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
}

/// [`plate_content`] lifted by `shadow` instead of outlined.
pub fn plate_content_shadow(
    ui: &mut Ui, fill: Color32, shadow: Shadow, radius: impl Into<CornerRadius>,
    add: impl FnOnce(&mut Ui),
) -> Response {
    Frame::new()
        .fill(fill)
        .shadow(shadow)
        .corner_radius(radius)
        .inner_margin(0.0)
        .show(ui, add)
        .response
}

/// How much of a dragged copy shows, so where it lands shows through it.
pub const DRAG_OPACITY: f32 = 0.5;

/// How far a drop line's mark reaches to either side of it: its dot's radius.
pub const DROP_LINE_REACH: f32 = 4.0;

/// Where a drag lands between others, from `start` to `end` along the flow
/// (across a list, down a column or a line of text): a soft capsule, a line
/// down its middle, and a hollow dot at `start`. One mark for every drop.
pub fn paint_drop_line(painter: &egui::Painter, start: Pos2, end: Pos2, t: &Theme) {
    let primary = t.accent_bg();
    let (dot, half, wash) = (DROP_LINE_REACH, 1.25, 3.0);
    let along = (end - start).normalized();
    let across = vec2(along.y.abs(), along.x.abs());
    let capsule = Rect::from_two_pos(start, end).expand2(across * wash);
    painter.rect_filled(capsule, CornerRadius::same(3), primary.gamma_multiply(0.18));
    let head = start + along * dot;
    let line = Rect::from_two_pos(head, end).expand2(across * half);
    painter.rect_filled(line, CornerRadius::same(1), primary);
    painter.circle_filled(head, dot, primary);
    painter.circle_filled(head, dot - 1.5, t.neutral_bg());
}

/// The slot something was lifted out of: shaded in from its edges, most
/// under the top one, as if pressed into the surface.
pub fn paint_inset_shadow(
    painter: &egui::Painter, rect: Rect, radius: impl Into<CornerRadius>, t: &Theme,
) {
    let radius = radius.into();
    let ink = shadow_ink(t);
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let depth = 6;
    for i in 0..depth {
        let fade = 1.0 - i as f32 / depth as f32;
        let r = rect.shrink(i as f32).translate(vec2(0.0, i as f32 * 0.5));
        painter.rect_stroke(
            r,
            radius,
            Stroke::new(1.0, ink.gamma_multiply(fade * fade)),
            StrokeKind::Inside,
        );
    }
}

/// One chip in a shortcut badge.
#[derive(Clone, Copy, Debug)]
pub enum KbdPart {
    /// Phosphor PUA glyph (command, key-return, …) — body size, mid-aligned.
    Icon(&'static str),
    /// Body-size mono key letter (`N`, `I`, `Ctrl+`) — matches icon scale.
    Mono(&'static str),
    /// Small mono caption (`esc` only) — sits with the button label baseline.
    MonoSm(&'static str),
}

/// Ordered shortcut badge (icons and/or mono text).
#[derive(Clone, Copy, Debug)]
pub struct Shortcut {
    pub parts: &'static [KbdPart],
}

/// Phosphor codepoints (https://phosphoricons.com). Regular variant.
/// Full set is the design surface — unused variants are expected.
pub use lb_ui::phosphor;

/// Phosphor glyph for a workspace [`DocType`].
pub fn phosphor_for_doc_type(dt: crate::show::DocType) -> &'static str {
    use crate::show::DocType;
    match dt {
        DocType::Markdown | DocType::PlainText => phosphor::FILE_TEXT,
        DocType::SVG => phosphor::PENCIL,
        DocType::Image | DocType::ImageUnsupported => phosphor::IMAGE_SQUARE,
        DocType::Code => phosphor::CODE,
        DocType::PDF => phosphor::FILE_PDF,
        DocType::Thread => phosphor::CHATS,
        DocType::Unknown => phosphor::FILE,
    }
}

/// Row leading icon: folder, or doc-type from the file name extension.
pub fn file_row_icon(name: &str, is_folder: bool) -> &'static str {
    if is_folder {
        phosphor::FOLDER
    } else {
        phosphor_for_doc_type(crate::show::DocType::from_name(name))
    }
}

/// Visible file name in chrome: strip the extension when the doc type hides it
/// (Markdown, drawing, PDF, chat). Do not pass paths.
pub fn display_file_name(name: &str) -> &str {
    crate::show::DocType::from_name(name).display_name(name)
}

/// Tab-strip glyph for a workspace [`Destination`].
///
/// Search / mind map / space inspector are not files — do not go through
/// [`file_row_icon`]. Files still use the name’s [`DocType`].
pub fn tab_icon(dest: &crate::tab::Destination, name: &str) -> &'static str {
    use crate::tab::Destination;
    match dest {
        Destination::Search(_) => phosphor::SEARCH,
        Destination::MindMap(_) => phosphor::GRAPH,
        Destination::SpaceInspector(_) => phosphor::CHART_PIE_SLICE,
        Destination::Diagram(_) => phosphor::FLOW_ARROW,
        Destination::Formula(_) => phosphor::FUNCTION,
        Destination::File(_) | Destination::LocalFile(_) => file_row_icon(name, false),
    }
}

/// Font family name registered by `workspace_rs::register_fonts`.
const PHOSPHOR_FAMILY: &str = "phosphor";

/// Phosphor at `size` pt.
pub fn phosphor_font_id(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(PHOSPHOR_FAMILY)))
}

/// Phosphor at body size (leading button icons / file rows).
pub fn phosphor_ui_font_id() -> FontId {
    phosphor_font_id(TypeRole::Body.size())
}

/// Centered Phosphor spinner + muted caption. Call every frame while waiting.
/// egui draws it, for the turn glyphon can't: print waits for what loads.
pub fn loading_indicator(ui: &mut Ui) {
    let t = ui.ctx().get_lb_theme();
    ui.ctx().request_repaint();
    let angle = (ui.input(|i| i.time) * std::f64::consts::TAU) as f32;
    spinner_status(ui, phosphor::SPINNER_GAP, "Loading…", t.accent(), angle);
}

/// Centered muted Phosphor mark + caption (failed loads, empty states).
pub fn message_indicator(ui: &mut Ui, icon: &'static str, caption: &str) {
    let ink = ui.ctx().get_lb_theme().neutral_fg_secondary();
    let rect = ui.available_rect_before_wrap();
    let icon = crate::widgets::GlyphonLabel::icon(icon, ink, TypeRole::Body.size()).build(ui.ctx());
    let caption = crate::widgets::GlyphonLabel::new(caption, ink)
        .role(TypeRole::Body)
        .interface()
        .centered()
        .max_width(rect.width())
        .max_lines(usize::MAX)
        .build(ui.ctx());
    let gap = Space::Xs.pts();
    let top = (rect.center().y - (icon.size.y + gap + caption.size.y) / 2.0).max(rect.top());
    let icon_at = pos2(rect.center().x, top + icon.size.y / 2.0);
    let caption_at = pos2(rect.center().x, top + icon.size.y + gap + caption.size.y / 2.0);
    icon.paint_centered(ui.painter(), icon_at);
    caption.paint_centered(ui.painter(), caption_at);
    let _ = ui.allocate_rect(rect, Sense::hover());
}

fn spinner_status(ui: &mut Ui, icon: &'static str, caption: &str, ink: Color32, angle: f32) {
    let t = ui.ctx().get_lb_theme();
    let g = ui
        .painter()
        .layout_no_wrap(icon.into(), phosphor_ui_font_id(), ink);
    let gap = Space::Xs.pts();
    let cap_h = TypeRole::Body.line_height();
    let content_h = g.size().y + gap + cap_h;
    let rect = ui.available_rect_before_wrap();
    let y = (rect.center().y - content_h / 2.0).max(rect.top());
    let block = Rect::from_min_size(
        pos2(rect.left(), y),
        vec2(rect.width(), content_h.min(rect.height()).max(1.0)),
    );
    super::layout::place_at(ui, block, Layout::top_down(Align::Center), |ui| {
        let (icon_rect, _) = ui.allocate_exact_size(g.size(), Sense::hover());
        ui.painter().add(
            egui::epaint::TextShape::new(icon_rect.min, g, ink)
                .with_angle_and_anchor(angle, Align2::CENTER_CENTER),
        );
        ui.add_space(gap);
        ui.label(TypeRole::Body.rich(caption).color(t.neutral_fg_secondary()));
    });
    let _ = ui.allocate_rect(rect, Sense::hover());
}

/// Commit shortcut badge (⌘⏎ on macOS, Ctrl+⏎ elsewhere).
pub fn shortcut_return() -> Shortcut {
    if cfg!(target_os = "macos") {
        Shortcut { parts: &[KbdPart::Icon(phosphor::COMMAND), KbdPart::Icon(phosphor::KEY_RETURN)] }
    } else {
        Shortcut { parts: &[KbdPart::Mono("Ctrl+"), KbdPart::Icon(phosphor::KEY_RETURN)] }
    }
}

/// Plain ⏎ — create sheets; host often also accepts ⌘⏎ via `consume_key`.
pub fn shortcut_enter() -> Shortcut {
    Shortcut { parts: &[KbdPart::Icon(phosphor::KEY_RETURN)] }
}

/// Plain `S` — Welcome screen Sign in shortcut.
pub fn shortcut_s() -> Shortcut {
    Shortcut { parts: &[KbdPart::Mono("S")] }
}

/// Dismiss shortcut badge — small `esc` (only mono caption in this slot).
pub fn shortcut_esc() -> Shortcut {
    Shortcut { parts: &[KbdPart::MonoSm("esc")] }
}

/// ⌘N / Ctrl+N — onboard Create account (and product Create when signed in).
pub fn shortcut_cmd_n() -> Shortcut {
    if cfg!(target_os = "macos") {
        Shortcut { parts: &[KbdPart::Icon(phosphor::COMMAND), KbdPart::Mono("N")] }
    } else {
        Shortcut { parts: &[KbdPart::Mono("Ctrl+"), KbdPart::Mono("N")] }
    }
}

/// ⌘O / Ctrl+O — search / open quickly.
pub fn shortcut_cmd_o() -> Shortcut {
    if cfg!(target_os = "macos") {
        Shortcut { parts: &[KbdPart::Icon(phosphor::COMMAND), KbdPart::Mono("O")] }
    } else {
        Shortcut { parts: &[KbdPart::Mono("Ctrl+"), KbdPart::Mono("O")] }
    }
}

/// ⌘I / Ctrl+I — onboard Import account.
pub fn shortcut_cmd_i() -> Shortcut {
    if cfg!(target_os = "macos") {
        Shortcut { parts: &[KbdPart::Icon(phosphor::COMMAND), KbdPart::Mono("I")] }
    } else {
        Shortcut { parts: &[KbdPart::Mono("Ctrl+"), KbdPart::Mono("I")] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_outside_stroke_pulls_fill_off_clip_edges() {
        use egui::{Rect, pos2};
        // Fill flush to clip left/top — Outside would escape.
        let clip = Rect::from_min_max(pos2(100.0, 0.0), pos2(400.0, 32.0));
        let fill = Rect::from_min_max(pos2(100.0, 0.0), pos2(200.0, 32.0));
        let fitted = fit_outside_stroke_fill(fill, clip);
        assert!(
            (fitted.left() - (clip.left() + STROKE_HAIRLINE)).abs() < 0.01,
            "left must inset by hairline: {}",
            fitted.left()
        );
        assert!(
            (fitted.top() - (clip.top() + STROKE_HAIRLINE)).abs() < 0.01,
            "top must inset by hairline: {}",
            fitted.top()
        );
        // Right/bottom had room inside clip for Outside — unchanged.
        assert!((fitted.right() - fill.right()).abs() < 0.01);
    }

    #[test]
    fn markdown_doc_type_uses_file_text_icon() {
        assert_eq!(phosphor_for_doc_type(crate::show::DocType::Markdown), phosphor::FILE_TEXT);
        assert_eq!(file_row_icon("notes.md", false), phosphor::FILE_TEXT);
    }
}
