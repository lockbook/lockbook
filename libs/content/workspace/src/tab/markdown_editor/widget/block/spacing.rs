use std::ops::Range;

use comrak::nodes::{AstNode, NodeValue};
use egui::{Pos2, Ui};
use lb_rs::model::text::offset_types::{Grapheme, RangeExt as _};

use crate::tab::markdown_editor::MdRender;

impl<'ast> MdRender {
    /// The room between `node` and the block before it, with `blank` blank lines drawn
    /// between them. A heading stands further from what's above it than from what it heads,
    /// so it reads as belonging to the latter. Blank lines set blocks apart already.
    pub fn block_gap(&self, node: &'ast AstNode<'ast>, blank: usize) -> f32 {
        let Some(prev) = node.previous_sibling() else { return 0. };
        let spacing = self.layout.block_spacing;
        if blank > 0 || self.layout.compact_card {
            return spacing;
        }
        if let NodeValue::Heading(heading) = &node.data.borrow().value {
            // more above the two levels that open sections
            return if heading.level <= 2 { (spacing * 8. / 3.).round() } else { spacing * 2. };
        }
        match &prev.data.borrow().value {
            // a ruled title's rule is its room below
            NodeValue::Heading(heading) if !self.heading_rule(heading.level) => {
                (spacing * 2. / 3.).round()
            }
            _ => spacing,
        }
    }

    /// The blank lines of `lines` that are drawn.
    fn blank_lines(&self, lines: &Range<usize>) -> usize {
        if self.layout.close_blank_lines { 0 } else { lines.end.saturating_sub(lines.start) }
    }

    /// Converts an optional source line index range to a doc char offset range.
    pub fn spacing_range(&self, line_range: &Option<Range<usize>>) -> (Grapheme, Grapheme) {
        match line_range {
            Some(r) if !r.is_empty() => {
                let start = self.bounds.source_lines[r.start].start();
                let end = self.bounds.source_lines[r.end - 1].end();
                (start, end)
            }
            _ => (Grapheme(usize::MAX), Grapheme(0)),
        }
    }

    /// Returns the source line index range for the pre-spacing of `node`, i.e.
    /// the empty lines between the previous sibling (or parent start) and this
    /// node. Returns `None` when there is no pre-spacing (document root, table
    /// rows, folded nodes).
    pub fn pre_spacing_lines(&self, node: &'ast AstNode<'ast>) -> Option<Range<usize>> {
        let parent = node.parent()?;
        if matches!(node.data.borrow().value, NodeValue::TableRow(_)) {
            return None;
        }
        if self.hidden_by_fold(node) {
            return None;
        }

        let first = match node.previous_sibling() {
            None => {
                let mut first = self.node_first_line_idx(parent);
                if matches!(&parent.data.borrow().value, NodeValue::Alert(_)) {
                    first += 1;
                }
                first
            }
            Some(prev) => self.node_last_line_idx(prev) + 1,
        };

        Some(first..self.node_first_line_idx(node))
    }

    /// Returns the source line index range for the post-spacing of `node`, i.e.
    /// the empty lines between this node and the parent's end. Only the last
    /// sibling has post-spacing; returns `None` otherwise.
    pub fn post_spacing_lines(&self, node: &'ast AstNode<'ast>) -> Option<Range<usize>> {
        let parent = node.parent()?;
        if matches!(node.data.borrow().value, NodeValue::TableRow(_)) {
            return None;
        }

        if node.next_sibling().is_some() {
            return None;
        }

        let first = self.node_last_line_idx(node) + 1;
        let last = self.node_last_line_idx(parent);
        Some(first..(last + 1))
    }

    /// Cheap pre-spacing height estimate. Each blank line is one
    /// `row_height`; plus inter-block `block_spacing`. Used by
    /// `height_approx` for off-screen content.
    pub fn block_pre_spacing_height_approx(&self, node: &'ast AstNode<'ast>) -> f32 {
        if self.hidden_by_fold(node) {
            return 0.;
        }
        let Some(line_range) = self.pre_spacing_lines(node) else {
            return 0.;
        };
        let mut result = 0.;
        result += self.block_gap(node, self.blank_lines(&line_range));
        if self.layout.close_blank_lines {
            return result;
        }
        let n = line_range.end.saturating_sub(line_range.start) as f32;
        result += n * self.layout.row_height;
        result += n * self.layout.block_spacing;
        result
    }

    /// Cheap post-spacing height estimate.
    pub fn block_post_spacing_height_approx(&self, node: &'ast AstNode<'ast>) -> f32 {
        let Some(line_range) = self.post_spacing_lines(node) else {
            return 0.;
        };
        if self.layout.close_blank_lines {
            return 0.;
        }
        let n = line_range.end.saturating_sub(line_range.start) as f32;
        n * self.layout.row_height + n * self.layout.block_spacing
    }

    pub fn block_pre_spacing_height(&self, node: &'ast AstNode<'ast>) -> f32 {
        let Some(line_range) = self.pre_spacing_lines(node) else {
            return 0.;
        };

        let width = self.width(node);
        let row_height = self.layout.row_height;
        let mut result = 0.;

        result += self.block_gap(node, self.blank_lines(&line_range));
        if self.layout.close_blank_lines {
            return result;
        }

        for line_idx in line_range {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);
            let l = self.compute_section_layout_new(
                node_line,
                width,
                row_height,
                self.text_format_document(),
            );
            result += l.height;
            result += self.layout.block_spacing;
        }

        result
    }

    pub fn show_block_pre_spacing(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, mut top_left: Pos2,
    ) {
        let Some(line_range) = self.pre_spacing_lines(node) else {
            return;
        };

        let width = self.width(node);
        let row_height = self.layout.row_height;

        if self.layout.close_blank_lines {
            return;
        }
        top_left.y += self.block_gap(node, self.blank_lines(&line_range));

        for line_idx in line_range {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);
            let result = self.compute_section_layout_new(
                node_line,
                width,
                row_height,
                self.text_format_document(),
            );
            let h = result.height;
            self.show_wrap_layout(ui, top_left, &result);
            self.show_block_line_prefixes(ui, node, line, top_left, row_height);
            top_left.y += h;
            top_left.y += self.layout.block_spacing;
        }
    }

    pub(crate) fn block_post_spacing_height(&self, node: &'ast AstNode<'ast>) -> f32 {
        let Some(line_range) = self.post_spacing_lines(node) else {
            return 0.;
        };
        if self.layout.close_blank_lines {
            return 0.;
        }

        let width = self.width(node);
        let row_height = self.layout.row_height;
        let mut result = 0.;

        for line_idx in line_range {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);

            result += self.layout.block_spacing;
            let l = self.compute_section_layout_new(
                node_line,
                width,
                row_height,
                self.text_format_document(),
            );
            result += l.height;
        }

        result
    }

    pub(crate) fn show_block_post_spacing(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, mut top_left: Pos2,
    ) {
        let Some(line_range) = self.post_spacing_lines(node) else {
            return;
        };
        if self.layout.close_blank_lines {
            return;
        }

        let width = self.width(node);
        let row_height = self.layout.row_height;

        for line_idx in line_range {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);

            top_left.y += self.layout.block_spacing;
            let result = self.compute_section_layout_new(
                node_line,
                width,
                row_height,
                self.text_format_document(),
            );
            let h = result.height;
            self.show_wrap_layout(ui, top_left, &result);
            self.show_block_line_prefixes(ui, node, line, top_left, row_height);
            top_left.y += h;
        }
    }

    pub fn compute_bounds_block_pre_spacing(&mut self, node: &'ast AstNode<'ast>) {
        let Some(line_range) = self.pre_spacing_lines(node) else {
            return;
        };

        for line_idx in line_range {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);
            self.bounds.inline_paragraphs.push(node_line);
        }
    }

    pub(crate) fn compute_bounds_block_post_spacing(&mut self, node: &'ast AstNode<'ast>) {
        let Some(line_range) = self.post_spacing_lines(node) else {
            return;
        };

        for line_idx in line_range {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);
            self.bounds.inline_paragraphs.push(node_line);
        }
    }
}
