use comrak::nodes::AstNode;
use egui::{Pos2, Rect, Stroke, Ui, Vec2};
use lb_rs::model::text::offset_types::{Grapheme, Graphemes, RangeIterExt as _};

use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::widget::utils::consume_indent_columns;
use crate::tab::markdown_editor::widget::utils::wrap_layout::Format;

use crate::theme::palette_v2::ThemeExt as _;

impl<'ast> MdRender {
    pub fn text_format_block_quote(&self, parent: &AstNode<'_>) -> Format {
        let parent_text_format = self.text_format(parent);
        Format { color: self.ctx.get_lb_theme().neutral_fg_secondary(), ..parent_text_format }
    }

    pub fn height_block_quote(&self, node: &'ast AstNode<'ast>) -> f32 {
        let mut result = 0.;
        let width = self.width(node);
        let row_height = self.layout.row_height;

        let first_line_idx = self.node_first_line_idx(node);
        let any_children = node.children().next().is_some();
        if any_children {
            result += self.block_children_height(node)
        } else {
            for line_idx in self.node_lines(node).iter() {
                let line = self.bounds.source_lines[line_idx];
                let line_content = self.line_content(node, line);

                if line_idx != first_line_idx {
                    result += self.layout.block_spacing;
                }
                let l = self.compute_section_layout_new(
                    line_content,
                    width,
                    row_height,
                    self.text_format_syntax(),
                );
                result += l.height;
            }
        }

        result
    }

    pub fn show_block_quote(&mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, mut top_left: Pos2) {
        let height = self.height(node);
        let annotation_size = Vec2 { x: self.layout.indent, y: height };
        let annotation_space = Rect::from_min_size(top_left, annotation_size);

        top_left.x += annotation_space.width();
        let width = self.width(node);
        let row_height = self.layout.row_height;

        let first_line_idx = self.node_first_line_idx(node);
        let any_children = node.children().next().is_some();
        if any_children {
            self.show_block_children(ui, node, top_left);
        } else {
            for line_idx in self.node_lines(node).iter() {
                let line = self.bounds.source_lines[line_idx];
                let line_content = self.line_content(node, line);

                if line_idx != first_line_idx {
                    top_left.y += self.layout.block_spacing;
                }

                let result = self.compute_section_layout_new(
                    line_content,
                    width,
                    row_height,
                    self.text_format_syntax(),
                );
                let h = result.height;
                self.show_wrap_layout(ui, top_left, &result);
                self.show_block_line_prefixes(ui, node, line, top_left, row_height);
                top_left.y += h;
            }
        }

        // The bar, over the selection's highlight on its column. When
        // revealed, the raw `>` prefix occupies this column instead.
        if !self.reveal(node) {
            ui.painter().vline(
                annotation_space.center().x,
                annotation_space.y_range(),
                Stroke::new(3_f32, self.ctx.get_lb_theme().neutral_bg_tertiary()),
            );
        }
    }

    pub fn compute_bounds_block_quote(&mut self, node: &'ast AstNode<'ast>) {
        // Handle children or remaining lines
        let any_children = node.children().next().is_some();
        if any_children {
            self.compute_bounds_block_children(node);
        } else {
            for line_idx in self.node_lines(node).iter() {
                let line = self.bounds.source_lines[line_idx];
                let line_content = self.line_content(node, line);
                self.bounds.inline_paragraphs.push(line_content);
            }
        }
    }

    // This routine is standard-/reference-complexity, as the prefix len is
    // line-by-line (unlike list items) and block quotes contain blocks
    // including other block quotes. Most of the fundamental behavior with line
    // prefix lengths can be observed with block quotes alone.
    //
    // This implementation does benefit from the simplicity of the node - there
    // are only 8 cases.
    pub fn own_prefix_len_block_quote(
        &self, node: &'ast AstNode<'ast>, line: (Grapheme, Grapheme),
    ) -> Option<Graphemes> {
        let node_line = self.node_line(node, line);
        let mut result = 0.into();

        // "A block quote marker consists of 0-3 spaces of initial indent, plus
        // (a) the character > together with a following space, or (b) a single
        // character > not followed by a space."
        //
        // "If a string of lines Ls constitute a sequence of blocks Bs, then the
        // result of prepending a block quote marker to the beginning of each
        // line in Ls is a block quote containing Bs."
        let text = &self.buffer[node_line];

        // Up to 3 columns of leading whitespace before `>`, counted from the
        // ancestors' prefix end since tab stops are the line's; a tab past
        // the third column makes the line lazy text, as in comrak. Leading
        // whitespace is ' ' or '\t' only (both ASCII), so grapheme count
        // equals byte count.
        let start_col = self.buffer[(line.0, node_line.0)]
            .chars()
            .fold(0, |col, c| if c == '\t' { (col / 4 + 1) * 4 } else { col + 1 });
        let lead = consume_indent_columns(text, start_col, 3);
        let after_lead = &text[lead..];
        if !after_lead.starts_with('>') {
            // "If a string of lines Ls constitute a block quote with contents Bs,
            // then the result of deleting the initial block quote marker from one
            // or more lines in which the next non-whitespace character after the
            // block quote marker is paragraph continuation text is a block quote
            // with Bs as its content."
            return None;
        }
        result += lead;
        result += 1; // the `>`
        // Optional single column of marker space — a literal space or a tab
        // (the tab grapheme is consumed even though it represents more than
        // 1 column, per CommonMark §2.2).
        let after_marker = &after_lead[1..];
        if after_marker.starts_with(' ') || after_marker.starts_with('\t') {
            result += 1;
        }

        Some(result)
    }
}
