//! One module per entry. A page is a heading, a live preview, variants, then
//! the code to use it.

pub mod color;

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, pos2, vec2};
use workspace_rs::style::{Radius, Space, TypeRole};
use workspace_rs::theme::palette_v2::Theme;

pub fn heading(ui: &mut Ui, t: &Theme, title: &str, summary: &str) {
    wrapped(ui, title, TypeRole::Title, t.neutral_fg());
    ui.add_space(Space::Xs.pts());
    wrapped(ui, summary, TypeRole::Body, t.neutral_fg_secondary());
    ui.add_space(Space::Lg.pts());
}

pub fn section(ui: &mut Ui, t: &Theme, title: &str, summary: &str) {
    ui.add_space(Space::Xl.pts());
    wrapped(ui, title, TypeRole::Heading, t.neutral_fg());
    ui.add_space(Space::Xs.pts());
    wrapped(ui, summary, TypeRole::Body, t.neutral_fg_secondary());
    ui.add_space(Space::Md.pts());
}

pub fn code(ui: &mut Ui, t: &Theme, source: &str) {
    let pad = Space::Md.pts();
    let galley =
        ui.painter()
            .layout_no_wrap(source.into(), TypeRole::Mono.font_id(), t.neutral_fg());
    let size = vec2(ui.available_width(), galley.size().y + 2.0 * pad);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, Radius::Control.corner(), t.neutral_bg_secondary());
    ui.painter()
        .galley(rect.min + vec2(pad, pad), galley, t.neutral_fg());
}

fn wrapped(ui: &mut Ui, s: &str, role: TypeRole, color: Color32) {
    let w = ui.available_width();
    let galley = ui.painter().layout(s.into(), role.font_id(), color, w);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, color);
}

/// Text drawn from its left edge, centered on `at.y`.
pub fn label(ui: &Ui, at: Pos2, s: &str, role: TypeRole, color: Color32) -> Rect {
    ui.painter()
        .text(at, Align2::LEFT_CENTER, s, role.font_id(), color)
}

/// Two equal columns of height `h`.
pub fn halves(ui: &mut Ui, h: f32) -> [Rect; 2] {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let gap = Space::Md.pts();
    let w = (rect.width() - gap) / 2.0;
    [rect.left(), rect.left() + w + gap]
        .map(|x| Rect::from_min_size(pos2(x, rect.top()), vec2(w, h)))
}
