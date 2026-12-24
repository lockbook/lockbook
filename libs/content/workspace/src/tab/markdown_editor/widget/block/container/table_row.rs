use comrak::nodes::AstNode;
use egui::{Pos2, Rangef, Rect, Stroke, Ui, Vec2};

use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::table::TableCellBox;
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

        // draw row backgrounds; the row's content paints over the header's
        let row_rect = Rect::from_min_size(top_left, Vec2::new(width, height));
        let page = self.ground;
        if is_header_row {
            self.ground = self.ctx.get_lb_theme().neutral_bg_secondary();
            ui.painter().rect_filled(row_rect, 1., self.ground);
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
            cells.push((table_cell, cell_top_left, showing(cell), column));
            cell_top_left.x += column_width;
        }

        // the selection's highlight on cells it takes whole: over the row's
        // background, under its rules
        if let Some(selection) = self.selection_paint {
            for &(_, _, rect, column) in &cells {
                let Some(rect) = rect else { continue };
                if self.table_cell_taken_whole(TableCellBox { rect, row, column }, selection) {
                    self.paint_selection(ui, rect, self.ground);
                }
            }
        }

        // draw interior decorations
        let stroke = Stroke { width: 1., color: self.ctx.get_lb_theme().neutral_bg_tertiary() };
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
        for (table_cell, cell_top_left, rect, column) in cells {
            if let Some(rect) = rect {
                self.show_table_cell(ui, table_cell, cell_top_left);
                self.table_cell_boxes
                    .push(TableCellBox { rect, row, column });
            }
        }
        self.ground = page;

        // body rows reorder among themselves; the header stays the header
        if !is_header_row {
            if let (Some(table), Some(rect)) = (self.table_key(row), showing(row_rect)) {
                self.push_block_box(node, rect, table, DragUnit::Row);
            }
        }
    }
}
