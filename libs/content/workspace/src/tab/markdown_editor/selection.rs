//! Drawing the selection. Each node draws its own part of it, over its
//! background and under its content; [`MdRender::selected_in`] works out what
//! that part is.

use egui::os::OperatingSystem;
use egui::{CornerRadius, Rect, Ui};
use lb_rs::model::text::offset_types::{Grapheme, RangeExt as _};

use super::MdRender;
use super::widget::utils::wrap_layout::Fragment;
use crate::theme::palette_v2::ThemeExt as _;

/// What a node draws of the selection on one row. An edge the selection goes
/// on past, along the same row, is square and meets what draws the rest; an
/// edge where it ends is round.
pub struct Selected {
    pub rect: Rect,
    pub from_left: bool,
    pub to_right: bool,
}

impl MdRender {
    /// The selection for nodes to draw. iOS draws its own, and print and the
    /// copy of a block being dragged show none.
    pub fn drawn_selection(&self) -> Option<(Grapheme, Grapheme)> {
        let selection = self
            .in_progress_selection
            .unwrap_or(self.buffer.current.selection);
        let hidden =
            self.print || self.painting_drag_float || self.ctx.os() == OperatingSystem::IOS;
        (!hidden && !selection.is_empty()).then_some(selection)
    }

    /// Whether all of `range` is selected.
    pub fn draws_selected(&self, range: (Grapheme, Grapheme)) -> bool {
        self.drawn_selection()
            .is_some_and(|selection| selection.contains_range(&range, true, true))
    }

    /// What a node showing `range` in `area` draws of the selection.
    ///
    /// `row` is all the text on the row, the node's and what other nodes show
    /// beside it. `fragments` place the characters within `area`, for a
    /// selection that starts or ends among them. A selected line break shows
    /// as a sliver past the end of its line.
    pub fn selected_in(
        &self, range: (Grapheme, Grapheme), row: (Grapheme, Grapheme), area: Rect,
        fragments: &[Fragment],
    ) -> Option<Selected> {
        let (start, end) = self.drawn_selection()?;
        let (start, end) = (start.min(end), start.max(end));

        let ends_line = self.line_at_offset(range.end()).end() == range.end();
        let takes_break = ends_line && start <= range.end() && range.end() < end;
        if !takes_break && (end <= range.start() || range.end() <= start) {
            return None;
        }

        let mut rect = area;
        if range.start() < start {
            rect.min.x = self.x_after(fragments, start).unwrap_or(area.right());
        }
        if end < range.end() {
            rect.max.x = self.x_before(fragments, end).unwrap_or(area.left());
        }
        if takes_break {
            rect.max.x += self.layout.row_height * 0.4;
        }
        (rect.width() > 0.0).then_some(Selected {
            rect,
            from_left: start < range.start() && row.start() < range.start(),
            to_right: range.end() < end && range.end() < row.end(),
        })
    }

    /// Where what `fragments` show after `offset` begins.
    fn x_after(&self, fragments: &[Fragment], offset: Grapheme) -> Option<f32> {
        let fragment = fragments.iter().find(|f| offset < f.source_range.end())?;
        let inside = fragment.source_range.start() < offset;
        Some(if inside { self.fragment_x(fragment, offset) } else { fragment.rect.left() })
    }

    /// Where what `fragments` show before `offset` ends.
    fn x_before(&self, fragments: &[Fragment], offset: Grapheme) -> Option<f32> {
        let fragment = fragments
            .iter()
            .rfind(|f| f.source_range.start() < offset)?;
        let inside = offset < fragment.source_range.end();
        Some(if inside { self.fragment_x(fragment, offset) } else { fragment.rect.right() })
    }

    /// Draws what [`Self::selected_in`] finds for a node that shows no text.
    pub fn show_selected_in(
        &mut self, ui: &Ui, range: (Grapheme, Grapheme), row: (Grapheme, Grapheme), area: Rect,
    ) {
        if let Some(selected) = self.selected_in(range, row, area, &[]) {
            self.paint_selected(ui, &selected);
        }
    }

    pub fn paint_selected(&mut self, ui: &Ui, selected: &Selected) {
        let corner = |goes_on: bool| if goes_on { 0 } else { 2 };
        let (left, right) = (corner(selected.from_left), corner(selected.to_right));
        let corners = CornerRadius { nw: left, sw: left, ne: right, se: right };
        let color = self.ctx.get_lb_theme().selection();
        ui.painter().rect_filled(selected.rect, corners, color);
        self.selected_rects
            .push(selected.rect.intersect(ui.clip_rect()));
    }
}
