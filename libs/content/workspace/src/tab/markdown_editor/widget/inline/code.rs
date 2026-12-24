use comrak::nodes::AstNode;
use lb_rs::model::text::offset_types::{Grapheme, IntoRangeExt as _, RangeExt as _};

use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::widget::utils::wrap_layout::{Format, Layout, StyleInfo};
use crate::theme::palette_v2::{ThemeExt as _, translucent_over};

impl<'ast> MdRender {
    pub fn text_format_code(&self, parent: &AstNode<'_>) -> Format {
        let theme = self.ctx.get_lb_theme();
        let background = theme.neutral_bg_secondary();
        // the theme's accents read on its secondary background
        let color = theme.accent();

        Format {
            color,
            // Translucent fill that matches the opaque look over the page
            // but lets a selection behind it show through.
            background: translucent_over(background, theme.neutral_bg(), 0.5),
            bold: false, // SF Mono does not have bold variants for numbers (it does have italic)
            ..self.text_format_code_block(parent)
        }
    }

    /// `Code` has no AST children — the inline content sits in
    /// `buffer[node_range.start+1 .. node_range.end-1]` directly. Wrap
    /// the inner range in `StyleOpen`/`StyleClose` carrying the code
    /// format (bg + monospace + accent color), with backticks as
    /// syntax-formatted prefix/postfix.
    pub fn layout_code(
        &self, layout: &mut Layout, node: &'ast AstNode<'ast>, range: (Grapheme, Grapheme),
    ) {
        self.layout_code_delimited(layout, node, range, 1);
    }

    /// [`Self::layout_code`] for a node that opens and closes with
    /// `delimiter` graphemes of syntax, as display math does with `$$`.
    pub fn layout_code_delimited(
        &self, layout: &mut Layout, node: &'ast AstNode<'ast>, range: (Grapheme, Grapheme),
        delimiter: usize,
    ) {
        let node_range = self.node_range(node);
        // Multi-line paragraphs dispatch every inline child to every
        // source line's layout. Without this guard the code scope's
        // `style_open` / `style_close` still emit, and (because code
        // carries a bg) the walker injects side-padding `Pad`s into
        // lines that don't actually contain the code.
        if node_range.trim(&range).is_empty() {
            return;
        }
        let open = (node_range.start() + delimiter).min(node_range.end());
        let close = (node_range.end() - delimiter).max(open);
        let prefix = (node_range.start(), open).trim(&range);
        let infix = (open, close).trim(&range);
        let postfix = (close, node_range.end()).trim(&range);
        let reveal = self.node_revealed(node);

        layout
            .style_open(StyleInfo::new(self.text_format_code(node.parent().unwrap()), node_range));
        if !prefix.is_empty() {
            if reveal {
                layout.push_source(prefix, &self.buffer[prefix], self.text_format_syntax());
            } else {
                layout.push_override(prefix.start().into_range(), "", self.text_format_syntax());
            }
        }
        let code = self.text_format_code(node.parent().unwrap());
        self.layout_source(layout, node, infix, code, false);
        if !postfix.is_empty() {
            if reveal {
                layout.push_source(postfix, &self.buffer[postfix], self.text_format_syntax());
            } else {
                layout.push_override(postfix.end().into_range(), "", self.text_format_syntax());
            }
        }
        layout.style_close();
    }
}
