use comrak::nodes::AstNode;
use lb_rs::model::text::offset_types::Grapheme;

use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::widget::utils::wrap_layout::{Format, Layout};
use crate::theme::palette_v2::ThemeExt as _;

impl<'ast> MdRender {
    pub fn text_format_code(&self, parent: &AstNode<'_>) -> Format {
        let theme = self.ctx.get_lb_theme();
        // the theme's accents read on its secondary background
        let color = theme.accent();

        Format {
            color,
            background: theme.neutral_bg_secondary(),
            bold: false, // SF Mono does not have bold variants for numbers (it does have italic)
            ..self.text_format_code_block(parent)
        }
    }

    pub fn layout_code(
        &self, layout: &mut Layout, node: &'ast AstNode<'ast>, range: (Grapheme, Grapheme),
    ) {
        let fmt = self.text_format_code(node.parent().unwrap());
        self.layout_literal(layout, node, range, fmt, 1);
    }
}
