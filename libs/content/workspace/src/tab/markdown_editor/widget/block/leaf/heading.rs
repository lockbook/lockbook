use comrak::nodes::{AstNode, NodeValue};
use egui::{Pos2, Rect, Stroke, Ui, Vec2};
use lb_rs::model::text::offset_types::{
    Grapheme, IntoRangeExt as _, RangeExt as _, RangeIterExt as _,
};

use crate::style::chrome::HOVER_ANIM_SECS;
use crate::style::{
    FG_HOVER, FG_PRESS, Radius, ThemeExt as _, control_cursor, phosphor, sense_click, tip_text,
};
use crate::tab::markdown_editor::MdRender;
use crate::tab::markdown_editor::TouchTarget;
use crate::tab::markdown_editor::View;
use crate::tab::markdown_editor::fragment;
use crate::tab::markdown_editor::input::Event;
use crate::tab::markdown_editor::widget::utils::wrap_layout::{
    FragmentContent, Layout, WrapUnitLayout,
};
use crate::widgets::GlyphonLabel;

/// How long a copied heading link shows its check.
const COPIED_SECS: f32 = 1.5;

impl<'ast> MdRender {
    pub fn heading_row_height(&self, level: u8) -> f32 {
        self.layout.row_height
            * match level {
                6 => 1.2,
                5 => 1.4,
                4 => 1.6,
                3 => 1.8,
                2 => 2.0,
                _ => 2.4,
            }
    }

    pub fn height_heading(&self, node: &'ast AstNode<'ast>, level: u8, setext: bool) -> f32 {
        let text_height =
            if setext { self.height_setext_heading(node) } else { self.height_atx_heading(node) };
        text_height + if level == 1 { self.layout.block_spacing } else { 0. }
    }

    pub fn intrinsic_width_heading(&self, node: &'ast AstNode<'ast>, setext: bool) -> f32 {
        let width = self.width(node);
        let row_height = self.row_height(node);
        if setext {
            let reveal = self.reveal_setext_syntax(node);
            let last_line_idx = self.node_last_line_idx(node);
            let mut max_w = 0.0f32;
            for line_idx in self.node_lines(node).iter() {
                let line = self.bounds.source_lines[line_idx];
                let node_line = self.node_line(node, line);
                let w = if line_idx < last_line_idx {
                    let layout = self.layout_setext_heading_line(node, node_line, reveal);
                    self.compute_layout_from(layout, width, row_height)
                        .content_width()
                } else if reveal {
                    self.compute_section_layout_new(
                        node_line,
                        width,
                        row_height,
                        self.text_format_syntax(),
                    )
                    .content_width()
                } else {
                    0.0
                };
                max_w = max_w.max(w);
            }
            max_w
        } else {
            let line = self.node_first_line(node);
            let node_line = self.node_line(node, line);
            let reveal = self.range_revealed(line, true);
            let layout = self.layout_atx_heading_line(node, node_line, reveal);
            self.compute_layout_from(layout, width, row_height)
                .content_width()
        }
    }

    /// Build `Layout` for a setext heading's content line (non-underline
    /// row of a setext heading). When syntax is revealed, leading
    /// indentation and the source-line prefix come through as syntax-
    /// formatted text; otherwise just the inline children.
    pub(crate) fn layout_setext_heading_line(
        &self, node: &'ast AstNode<'ast>, node_line: (Grapheme, Grapheme), reveal: bool,
    ) -> Layout {
        let mut layout = Layout::new(node_line);
        let Some((indentation, prefix, _, postfix_whitespace, _)) =
            self.split_range(node, node_line)
        else {
            unreachable!("setext headings never have empty lines");
        };
        if reveal {
            if !indentation.is_empty() {
                layout.push_source(
                    indentation,
                    &self.buffer[indentation],
                    self.text_format_syntax(),
                );
            }
            if !prefix.is_empty() {
                layout.push_source(prefix, &self.buffer[prefix], self.text_format_syntax());
            }
        }
        self.layout_inline_children(&mut layout, node, node_line);
        if reveal && !postfix_whitespace.is_empty() {
            layout.push_source(
                postfix_whitespace,
                &self.buffer[postfix_whitespace],
                self.text_format(node),
            );
        }
        layout
    }

    // https://github.github.com/gfm/#setext-headings
    fn height_setext_heading(&self, node: &'ast AstNode<'ast>) -> f32 {
        let width = self.width(node);
        let row_height = self.row_height(node);
        let reveal = self.reveal_setext_syntax(node);
        let mut result = 0.;

        let last_line_idx = self.node_last_line_idx(node);
        for line_idx in self.node_lines(node).iter() {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);

            if line_idx < last_line_idx {
                result += self.height_setext_heading_line(node, node_line, reveal);
                result += self.layout.row_spacing;
            } else if reveal {
                // setext heading underline as its own wrap unit
                let underline = self.compute_section_layout_new(
                    node_line,
                    width,
                    row_height,
                    self.text_format_syntax(),
                );
                result += underline.height;
                result += self.layout.row_spacing;
            }
        }

        result - self.layout.row_spacing
    }

    pub fn height_setext_heading_line(
        &self, node: &'ast AstNode<'ast>, node_line: (Grapheme, Grapheme), reveal: bool,
    ) -> f32 {
        let width = self.width(node);
        let row_height = self.row_height(node);
        let layout = self.layout_setext_heading_line(node, node_line, reveal);
        self.compute_layout_from(layout, width, row_height).height
    }

    pub fn reveal_setext_syntax(&self, node: &'ast AstNode<'ast>) -> bool {
        // reveal syntax even if the cursor is in the indentation before the node
        for line in self.node_lines(node).iter() {
            let line = self.bounds.source_lines[line];

            if self.range_revealed(line, true) {
                return true;
            }
        }
        false
    }

    /// Build `Layout` for an ATX heading line (`# heading`).
    /// Indentation + prefix `#`s + inline children + postfix
    /// whitespace, with syntax visibility driven by reveal. Empty
    /// heading falls back to rendering the whole line as syntax
    /// (Obsidian-inspired).
    pub(crate) fn layout_atx_heading_line(
        &self, node: &'ast AstNode<'ast>, node_line: (Grapheme, Grapheme), reveal: bool,
    ) -> Layout {
        let mut layout = Layout::new(node_line);
        if let Some((indentation, prefix_range, _, postfix_range, _)) =
            self.split_range(node, node_line)
        {
            if reveal {
                if !indentation.is_empty() {
                    layout.push_source(
                        indentation,
                        &self.buffer[indentation],
                        self.text_format_syntax(),
                    );
                }
                if !prefix_range.is_empty() {
                    layout.push_source(
                        prefix_range,
                        &self.buffer[prefix_range],
                        self.text_format_syntax(),
                    );
                }
            } else {
                // Captured `#`s still get a cursor position, so a line
                // selection or drag on the captured heading includes them.
                layout.push_override(
                    (indentation.start(), prefix_range.end()),
                    "",
                    self.text_format_syntax(),
                );
            }
            if self.infix_range(node).is_some() {
                self.layout_inline_children(&mut layout, node, node_line);
            }
            if reveal && !postfix_range.is_empty() {
                layout.push_source(
                    postfix_range,
                    &self.buffer[postfix_range],
                    self.text_format(node),
                );
            }
        } else {
            layout.push_source(node_line, &self.buffer[node_line], self.text_format_syntax());
        }
        layout
    }

    // https://github.github.com/gfm/#atx-headings
    fn height_atx_heading(&self, node: &'ast AstNode<'ast>) -> f32 {
        let width = self.width(node);
        let row_height = self.row_height(node);
        let line = self.node_first_line(node); // more like node_ONLY_line amirite?
        let node_line = self.node_line(node, line);
        let reveal = self.range_revealed(line, true);
        let layout = self.layout_atx_heading_line(node, node_line, reveal);
        self.compute_layout_from(layout, width, row_height).height
    }

    pub fn show_heading(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, top_left: Pos2, level: u8, setext: bool,
    ) {
        let trailing = if setext {
            self.show_setext_heading(ui, node, top_left, level)
        } else {
            self.show_atx_heading(ui, node, top_left, level)
        };

        let pointer = ui.input(|i| i.pointer.latest_pos().unwrap_or_default());
        let hovered = {
            let siblings_height = self.height(node) + self.heading_contained_siblings_height(node);
            let siblings_space =
                Rect::from_min_size(top_left, Vec2::new(self.width(node), siblings_height));

            siblings_space.contains(pointer)
        };

        // fold button
        // todo: proper hit-testing (this ignores anything covering the space)
        let first_line = self.node_first_line(node);
        let row_height = self.node_line_row_height(node, first_line);
        // beside the first line's text, which an image makes its row tall above
        let text_top = self
            .fragments
            .iter()
            .filter(|f| matches!(f.content, FragmentContent::Glyphs { .. }))
            .filter(|f| first_line.contains_range(&f.source_range, true, true))
            .map(|f| f.rect.top())
            .reduce(f32::min);
        let text_top_left =
            Pos2::new(top_left.x, text_top.map_or(top_left.y, |top| top_left.y.max(top)));

        let (fold_button_size, fold_button_icon_size, fold_button_space) =
            Self::fold_button_size_icon_size_space(text_top_left, row_height, self.layout.indent);
        let show_fold_button = self.interactive
            && (self.touch_mode
                || hovered
                || fold_button_space.contains(pointer)
                || self.fold(node).is_some()
                || self.selected_block(node));
        if show_fold_button {
            self.show_fold_button(
                ui,
                node,
                (fold_button_size, fold_button_icon_size, fold_button_space),
                self.heading_fold_reveal(node),
            );
        }

        if self.interactive
            && !self.touch_mode
            && self.view == View::Rendered
            && !self.painting_drag_float
        {
            if let Some(trailing) = trailing {
                self.show_heading_link(ui, node, top_left, trailing);
            }
        }
    }

    /// A link glyph after the title while the pointer is on the heading; a
    /// click copies the note's external URL with the heading's slug, and a
    /// check stands in for a moment after.
    fn show_heading_link(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, top_left: Pos2, trailing: Pos2,
    ) {
        let range = self.node_range(node);
        let id = ui.scope_id().with("md_heading_link");
        let size = self.layout.indent * 0.8;
        let space = Rect::from_center_size(
            Pos2::new(trailing.x + self.layout.inline_padding * 2.0 + size / 2.0, trailing.y),
            Vec2::splat(size),
        );
        let rows = Rect::from_min_size(top_left, Vec2::new(self.width(node), self.height(node)))
            .union(space);
        let copied = self
            .heading_copied
            .is_some_and(|(r, at)| r == range && at.elapsed().as_secs_f32() < COPIED_SECS);
        let over = ui
            .input(|i| i.pointer.latest_pos())
            .is_some_and(|p| rows.contains(p));
        // a heading of only punctuation has no slug to link to
        if !over && !copied || fragment::slugify(&fragment::heading_text(node)).is_empty() {
            return;
        }

        let resp = ui.interact(space, id, sense_click());
        control_cursor(ui, space);
        let t = self.ctx.get_lb_theme();
        let hover =
            ui.ctx()
                .animate_bool_with_time(id.with("hover"), resp.hovered(), HOVER_ANIM_SECS);
        if hover > 0.0 {
            let fill = t.wash_toward_neutral_fg(t.neutral_bg(), FG_HOVER * hover);
            ui.painter().rect_filled(space, Radius::Sm.corner(), fill);
        }
        let (glyph, color) = if copied {
            (phosphor::CHECK, t.accent())
        } else {
            (
                phosphor::LINK,
                t.neutral_fg_secondary()
                    .lerp_to_gamma(t.neutral_fg(), hover),
            )
        };
        GlyphonLabel::icon(glyph, color, size * 0.6)
            .build(ui.ctx())
            .paint_centered(ui.painter(), space.center());
        tip_text(ui.ctx(), &resp, if copied { "Copied" } else { "Copy Heading Link" });
        if copied {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        if resp.clicked() {
            let root = node.ancestors().last().unwrap_or(node);
            if let Some(slug) = self.heading_slug_at(root, range.0) {
                self.heading_copied = Some((range, web_time::Instant::now()));
                self.heading_copy = Some(slug);
            }
        }
    }

    // https://github.github.com/gfm/#setext-headings
    fn show_setext_heading(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, mut top_left: Pos2, level: u8,
    ) -> Option<Pos2> {
        let mut trailing = None;
        let width = self.width(node);
        let row_height = self.row_height(node);
        let reveal = self.reveal_setext_syntax(node);

        let last_line_idx = self.node_last_line_idx(node);
        for line_idx in self.node_lines(node).iter() {
            let line = self.bounds.source_lines[line_idx];
            let node_line = self.node_line(node, line);

            if line_idx < last_line_idx {
                let layout = self.layout_setext_heading_line(node, node_line, reveal);
                let result = self.compute_layout_from(layout, width, row_height);
                let h = result.height;
                self.show_wrap_layout(ui, top_left, &result);
                self.show_block_line_prefixes(ui, node, line, top_left, row_height);
                trailing = self.row_trailing(top_left, &result);
                top_left.y += h;
                top_left.y += self.layout.row_spacing;
            } else if reveal {
                let underline = self.compute_section_layout_new(
                    node_line,
                    width,
                    row_height,
                    self.text_format_syntax(),
                );
                let h = underline.height;
                self.show_wrap_layout(ui, top_left, &underline);
                top_left.y += h;
                top_left.y += self.layout.row_spacing;
            }
        }

        top_left.y -= self.layout.row_spacing;
        if level == 1 {
            self.show_heading_rule(ui, top_left, width);
        }
        trailing
    }

    // https://github.github.com/gfm/#atx-headings
    fn show_atx_heading(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, mut top_left: Pos2, level: u8,
    ) -> Option<Pos2> {
        let width = self.width(node);
        let row_height = self.row_height(node);
        let line = self.node_first_line(node); // more like node_ONLY_line amirite?
        let node_line = self.node_line(node, line);
        let reveal = self.range_revealed(line, true);

        let layout = self.layout_atx_heading_line(node, node_line, reveal);
        let result = self.compute_layout_from(layout, width, row_height);
        let height = result.height;
        self.show_wrap_layout(ui, top_left, &result);
        self.show_block_line_prefixes(ui, node, line, top_left, row_height);
        let trailing = self.row_trailing(top_left, &result);

        top_left.y += height;
        if level == 1 {
            self.show_heading_rule(ui, top_left, width);
        }
        trailing
    }

    fn show_heading_rule(&mut self, ui: &mut Ui, top_left: Pos2, width: f32) {
        let line_break_rect =
            Rect::from_min_size(top_left, Vec2::new(width, self.layout.block_spacing));

        ui.painter().hline(
            line_break_rect.x_range(),
            line_break_rect.center().y,
            Stroke { width: 1.0, color: self.ctx.get_lb_theme().neutral() },
        );
    }

    pub fn compute_bounds_heading(&mut self, node: &'ast AstNode<'ast>, _level: u8, setext: bool) {
        if setext {
            self.compute_bounds_setext_heading(node)
        } else {
            self.compute_bounds_atx_heading(node)
        }
    }

    fn compute_bounds_setext_heading(&mut self, node: &'ast AstNode<'ast>) {
        let reveal = self.reveal_setext_syntax(node);
        let last_line_idx = self.node_last_line_idx(node);

        for line_idx in self.node_lines(node).iter() {
            let line = self.bounds.source_lines[line_idx];

            if line_idx < last_line_idx {
                // non-underline content
                self.compute_bounds_setext_heading_line(node, line, reveal);
            }
        }
    }

    fn compute_bounds_setext_heading_line(
        &mut self, node: &'ast AstNode<'ast>, line: (Grapheme, Grapheme), reveal: bool,
    ) {
        let node_line = self.node_line(node, line);

        if reveal {
            let Some((_, _, children, postfix_whitespace, _)) = self.split_range(node, node_line)
            else {
                self.bounds.inline_paragraphs.push(node_line);
                return;
            };

            if !postfix_whitespace.is_empty() {
                self.bounds
                    .inline_paragraphs
                    .push((children.start(), postfix_whitespace.end()));
            } else {
                self.bounds.inline_paragraphs.push(children);
            }
        } else {
            let Some((_indentation, _prefix, children, _postfix_whitespace, _)) =
                self.split_range(node, node_line)
            else {
                self.bounds.inline_paragraphs.push(node_line);
                return;
            };

            self.bounds.inline_paragraphs.push(children);
        }
    }

    fn compute_bounds_atx_heading(&mut self, node: &'ast AstNode<'ast>) {
        let line = self.node_first_line(node);
        let node_line = self.node_line(node, line);

        if let Some((_, _, _infix_range, postfix_range, _)) = self.split_range(node, node_line) {
            if let Some(infix_range) = self.infix_range(node) {
                if !postfix_range.is_empty() {
                    self.bounds
                        .inline_paragraphs
                        .push((infix_range.start(), postfix_range.end()));
                } else {
                    self.bounds.inline_paragraphs.push(infix_range);
                }
            } else if !postfix_range.is_empty() {
                self.bounds.inline_paragraphs.push(postfix_range);
            }
        } else {
            // heading is empty - show the syntax regardless if cursored (Obsidian-inspired)
            self.bounds.inline_paragraphs.push(node_line);
        }
    }

    fn heading_contained_siblings_height(&self, node: &'ast AstNode<'ast>) -> f32 {
        let NodeValue::Heading(heading) = &node.data.borrow().value else {
            panic!("heading_contained_siblings_height() invoked for non-heading")
        };
        let level = heading.level;
        let mut height_sum = 0.0;
        let mut sibling = node.next_sibling();
        while let Some(s) = sibling {
            if let NodeValue::Heading(sib_h) = &s.data.borrow().value {
                if sib_h.level <= level {
                    break;
                }
            }
            height_sum += self.block_pre_spacing_height(s);
            height_sum += self.height(s);
            height_sum += self.block_post_spacing_height(s);
            sibling = s.next_sibling();
        }
        height_sum
    }

    /// Contents end at the last contained sibling's last line: blank
    /// lines past that — before the next section or at doc end — render
    /// as visible spacing rows.
    pub fn heading_contents(&self, node: &'ast AstNode<'ast>) -> (Grapheme, Grapheme) {
        let NodeValue::Heading(heading) = &node.data.borrow().value else {
            panic!("heading_contents() invoked for non-heading")
        };

        let mut contents = self.node_range(node).end().into_range();
        let mut sibling = node.next_sibling();
        while let Some(s) = sibling {
            if let NodeValue::Heading(sib_h) = &s.data.borrow().value {
                if sib_h.level <= heading.level {
                    break;
                }
            }
            contents.1 = self.node_last_line(s).end();
            sibling = s.next_sibling();
        }
        contents
    }

    pub fn fold_button_size_icon_size_space(
        top_left: Pos2, row_height: f32, indent: f32,
    ) -> (f32, f32, Rect) {
        let fold_button_size = indent * 0.8;
        let fold_button_icon_size = fold_button_size * 0.6;
        let fold_button_space = Rect::from_min_size(
            top_left + Vec2::new(-indent, (row_height - fold_button_size) / 2.),
            Vec2::splat(fold_button_size),
        );
        (fold_button_size, fold_button_icon_size, fold_button_space)
    }

    pub fn show_fold_button(
        &mut self, ui: &mut Ui, node: &'ast AstNode<'ast>, size_icon_size_space: (f32, f32, Rect),
        fold_reveal: bool,
    ) {
        let (_size, icon_size, space) = size_icon_size_space;
        let folded = self.fold(node).is_some();
        let toggle = Event::ToggleFold { node: Some(self.node_range(node)) };
        self.push_gutter_target(space, &toggle);

        if !folded && self.foldable(node).is_none() {
            return;
        }

        let id = ui.scope_id().with("md_fold_btn");
        let marked = folded && !fold_reveal;
        let tips = ["Show Contents", "Hide Contents"];
        self.show_gutter_chevron(ui, id, (icon_size, space), toggle, folded, marked, tips);
    }

    /// A finger's target for a gutter control: around it, the row's height.
    pub fn push_gutter_target(&mut self, space: Rect, toggle: &Event) {
        let target =
            Rect::from_min_max(space.min - Vec2::new(6.0, 4.0), space.max + Vec2::new(6.0, 4.0));
        self.touch_targets
            .push((target, TouchTarget::Tap(toggle.clone())));
    }

    /// A chevron in the gutter at `space` that sends `toggle` when clicked:
    /// right while `folded`, else down, and in the accent while `marked`.
    /// `tips` say what a click does while folded and while open.
    #[allow(clippy::too_many_arguments)]
    pub fn show_gutter_chevron(
        &mut self, ui: &mut Ui, id: egui::Id, (icon_size, space): (f32, Rect), toggle: Event,
        folded: bool, marked: bool, tips: [&str; 2],
    ) {
        // Interact on the gutter rect — do not allocate in the parent ui
        // (off-screen neighbor rows would displace the mobile toolbar, #4892).
        let resp = ui.interact(space, id, sense_click());
        control_cursor(ui, space);

        let t = self.ctx.get_lb_theme();
        let over = resp.hovered() || ui.ctx().rect_contains_pointer(ui.layer_id(), space);
        let hover = if over {
            ui.ctx()
                .animate_bool_with_time(resp.id.with("icon_hov"), true, HOVER_ANIM_SECS)
        } else {
            let _ = ui
                .ctx()
                .animate_bool_with_time(resp.id.with("icon_hov"), false, 0.0);
            0.0
        };
        if hover > 0.0 {
            let amt = if marked { FG_PRESS * hover } else { FG_HOVER * hover };
            ui.painter().rect_filled(
                space,
                Radius::Sm.corner(),
                t.wash_toward_neutral_fg(t.neutral_bg(), amt),
            );
        }

        let glyph = if folded { phosphor::CARET_RIGHT } else { phosphor::CARET_DOWN };
        let color = if marked {
            t.accent()
        } else {
            t.neutral_fg_secondary()
                .lerp_to_gamma(t.neutral_fg(), hover)
        };
        GlyphonLabel::icon(glyph, color, icon_size)
            .build(ui.ctx())
            .paint_centered(ui.painter(), space.center());
        tip_text(ui.ctx(), &resp, if folded { tips[0] } else { tips[1] });

        if resp.clicked() {
            self.render_events.push(toggle);
        }
    }

    /// Returns true if the heading contents should be revealed whether the heading is folded or not
    pub fn heading_fold_reveal(&self, node: &'ast AstNode<'ast>) -> bool {
        self.range_contains_fold_revealed(self.heading_contents(node), false, true)
    }

    /// The right end of what a wrap unit's last row shows, before any spaces
    /// trailing it, at that row's middle.
    fn row_trailing(&self, top_left: Pos2, layout: &WrapUnitLayout) -> Option<Pos2> {
        let row = layout.rows.last()?;
        let right = row
            .fragments
            .iter()
            .filter(|f| f.source_range.is_empty() || !self.buffer[f.source_range].trim().is_empty())
            .map(|f| f.rect.right())
            .fold(0.0_f32, f32::max);
        let y = top_left.y + row.y_top + (row.ascent + row.descent) / 2.0;
        Some(Pos2::new(top_left.x + right, y))
    }
}
