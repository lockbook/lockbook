use comrak::nodes::AstNode;
use egui::Color32;
use lb_rs::model::text::offset_types::Grapheme;

use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::widget::utils::wrap_layout::{Format, Layout};
use crate::theme::palette_v2::{Palette, ThemeExt as _, translucent_over};

impl<'ast> MdRender {
    pub fn background_color_highlight(&self) -> Color32 {
        let theme = self.ctx.get_lb_theme();
        match theme.derived(Palette::Yellow) {
            // that color over the page, but a selection behind it shows through
            Some(yellow) => translucent_over(yellow.tint, theme.neutral_bg(), 0.5),
            None => theme.bg().yellow.gamma_multiply(0.35),
        }
    }

    pub fn text_format_highlight(&self, parent: &AstNode<'_>) -> Format {
        let theme = self.ctx.get_lb_theme();
        let parent = self.text_format(parent);
        let color = if theme.colors.is_some() { theme.neutral_fg() } else { parent.color };
        Format { background: self.background_color_highlight(), color, ..parent }
    }

    pub fn layout_highlight(
        &self, layout: &mut Layout, node: &'ast AstNode<'ast>, range: (Grapheme, Grapheme),
    ) {
        let fmt = self.text_format_highlight(node.parent().unwrap());
        self.layout_circumfix(layout, node, range, fmt);
    }
}
