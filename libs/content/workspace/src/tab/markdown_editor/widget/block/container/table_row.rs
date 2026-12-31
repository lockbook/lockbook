use comrak::nodes::AstNode;
use egui::{Pos2, Rangef, Rect, Stroke, Ui, Vec2};

use crate::style::context_menu;
use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::selection::Selected;
use crate::tab::markdown_editor::table::TableCellBox;
use crate::tab::markdown_editor::table::chrome::column_handle_id;
use crate::tab::markdown_editor::widget::block::drag::DragUnit;
use crate::tab::markdown_editor::widget::utils::wrap_layout::Format;
use crate::theme::palette_v2::ThemeExt as _;

impl<'ast> MdRender {
    pub fn text_format_table_row(&self, parent: &AstNode<'_>, is_header_row: bool) -> Format {
        let parent_text_format = self.text_format(parent);
        Format { bold: is_header_row, ..parent_text_format }
    }

    pub fn height_table_row(&self, node: &'ast AstNode<'ast>) -> f32 {
        // the height of the row is the height of the tallest cell
        let mut cell_height_max = 0.0f32;
        for table_cell in node.children() {
            cell_height_max = cell_height_max.max(self.height(table_cell));
        }

        cell_height_max
    }

    pub fn show_table_row(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, top_left: Pos2, is_header_row: bool,
    ) {
        let height = self.height_table_row(node);
        let columns = self.table_column_widths(node.parent().unwrap());
        let width: f32 = columns.iter().sum();

        // draw row backgrounds
        let row_rect = Rect::from_min_size(top_left, Vec2::new(width, height));
        if is_header_row {
            ui.painter().rect_filled(row_rect, 1., self.code_fill());
        }

        // what a scrolled table hides has no box
        let clip = ui.clip_rect().x_range();
        let showing = |rect: Rect| {
            let x = rect.x_range().intersection(clip);
            (x.span() > 0.0).then(|| Rect::from_x_y_ranges(x, rect.y_range()))
        };
        let row = self.table_row_key(node);
        let mut cells = Vec::new();
        let mut cell_top_left = top_left;
        for (column, table_cell) in node.children().enumerate() {
            let column_width = columns.get(column).copied().unwrap_or_default();
            let cell = Rect::from_min_size(cell_top_left, Vec2::new(column_width, height));
            if let Some(rect) = showing(cell) {
                cells.push((table_cell, cell_top_left, TableCellBox { rect, row, column }));
            }
            cell_top_left.x += column_width;
        }

        // draw the selection of whole cells, which are all beside each other;
        // a selection inside a cell is its text's to draw
        if let Some(selection) = self.drawn_selection() {
            let whole = cells.iter().map(|(_, _, cell_box)| *cell_box);
            let whole = whole.filter(|cell_box| self.table_cell_taken_whole(*cell_box, selection));
            if let Some(rect) = whole.map(|cell_box| cell_box.rect).reduce(Rect::union) {
                self.paint_selected(ui, &Selected { rect, from_left: false, to_right: false });
            }
        }

        // a column whose menu is open has no selection to show it by
        let key = self.table_row_key(node.parent().unwrap().first_child().unwrap());
        for (_, _, cell_box) in &cells {
            if context_menu::is_open_id(ui.ctx(), column_handle_id(key, cell_box.column)) {
                let color = self.ctx.get_lb_theme().selection();
                ui.painter().rect_filled(cell_box.rect, 0.0, color);
            }
        }

        // draw interior decorations
        let stroke = Stroke { width: 1., color: self.ctx.get_lb_theme().neutral() };
        if !is_header_row {
            ui.painter()
                .hline(Rangef::new(top_left.x, top_left.x + width), top_left.y, stroke);
        }
        let mut x = top_left.x;
        for column_width in &columns[..columns.len().saturating_sub(1)] {
            x += column_width;
            ui.painter()
                .vline(x, Rangef::new(top_left.y, top_left.y + height), stroke);
        }

        // draw cell contents
        for (table_cell, cell_top_left, cell_box) in cells {
            self.show_table_cell(ui, table_cell, cell_top_left);
            self.table_cell_boxes.push(cell_box);
        }

        // body rows reorder among themselves; the header stays the header
        if !is_header_row {
            if let (Some(table), Some(rect)) = (self.table_key(row), showing(row_rect)) {
                self.push_block_box(node, rect, table, DragUnit::Row);
            }
        }
    }
}
