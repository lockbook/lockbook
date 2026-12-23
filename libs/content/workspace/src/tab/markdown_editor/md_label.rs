//! Read-only markdown label — wraps [`MdRender`] for rendering arbitrary
//! markdown snippets as passive UI content (chat messages, toolbar previews,
//! search previews). No cursor, no input processing, no widgets.
//!
//! The label owns an [`MdRender`] so its layout / syntax-highlight caches
//! persist across frames. The caller sets the content per call — the buffer
//! is replaced each time, which invalidates the text-change cache inside
//! `LayoutCache`, but that's inherent to label-style use.

use comrak::nodes::NodeValue;
use egui::{Pos2, Rect, Ui, UiBuilder, Vec2};
use lb_rs::model::text::buffer::Buffer;

use crate::TextBufferArea;
use crate::style::button::COPY_FEEDBACK_SECS;

use super::input::Event;
use super::{Arena, MdRender};

pub struct MdLabel {
    pub renderer: MdRender,
    /// (content hash, width, dark mode) of the last prepared render. When it
    /// matches, `prepare` skips the reparse + `bump_text_seq` so the layout
    /// cache survives — a transcript of unchanging labels then re-lays-out
    /// only on first paint / resize / theme change, not every frame.
    last_prepared: Option<(u64, u32, bool)>,
}

impl MdLabel {
    pub fn new(ctx: egui::Context) -> Self {
        Self { renderer: MdRender::empty(ctx), last_prepared: None }
    }

    /// Parse `md` at `width` using `family` (if already loaded into the font
    /// system) and return its rendered height without mutating global font
    /// state. Returns `None` while `family` is still loading.
    pub fn height_in_family(&mut self, md: &str, width: f32, family: &'static str) -> Option<f32> {
        let adjust = crate::font::load_family(&self.renderer.ctx, family)?;
        let prev = self.renderer.text_family_override.replace((family, adjust));
        self.clear_caches();
        let h = self.height(md, width);
        self.renderer.text_family_override = prev;
        self.clear_caches();
        Some(h)
    }

    fn clear_caches(&mut self) {
        self.last_prepared = None;
        self.renderer.layout_cache.clear();
        self.renderer.layout_cache.table_cells.borrow_mut().clear();
    }

    /// Parse `md` at `width` and return the rendered height. Call before
    /// `show` to measure; the AST parse is cheap but not memoized.
    pub fn height(&mut self, md: &str, width: f32) -> f32 {
        self.prepare(md, width);
        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);
        self.renderer.height(root)
    }

    /// Render `md` into `ui` at the current cursor position, wrapping at
    /// `width`. Advances `ui`'s cursor past the rendered block. Returns the
    /// shaped text areas for the caller to submit via `paint_text`.
    /// `id_salt` must be unique among labels painted into one `ui`.
    pub fn show(
        &mut self, ui: &mut Ui, id_salt: impl egui::AsIdSalt, md: &str, width: f32,
    ) -> Vec<TextBufferArea> {
        let top_left = ui.next_widget_position();
        let (text_areas, rect) = self.paint_at(ui, id_salt, md, top_left, width);
        ui.advance_cursor_after_rect(rect);
        text_areas
    }

    /// Render at an absolute `top_left` without advancing the caller's layout
    /// cursor — for manual-layout contexts (e.g. a chat transcript that
    /// positions each bubble via a running y coordinate). Returns the shaped
    /// text areas and the rendered rect. `id_salt` must be unique among labels
    /// painted into one `ui`: two labels' blocks at the same offset otherwise
    /// share widget ids.
    pub fn paint_at(
        &mut self, ui: &mut Ui, id_salt: impl egui::AsIdSalt, md: &str, top_left: Pos2, width: f32,
    ) -> (Vec<TextBufferArea>, Rect) {
        self.renderer.dark_mode = ui.style().visuals.dark_mode;
        self.prepare(md, width);
        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);

        let height = self.renderer.height(root);
        let rect = Rect::from_min_size(top_left, Vec2::new(width, height));
        self.renderer.latch_wheel_axis(ui, rect);

        self.renderer.fragments.clear();
        self.renderer.table_cell_boxes.clear();
        self.renderer.table_header_slots.clear();
        self.renderer.bounds.wrap_lines.clear();
        self.renderer.text_areas.clear();
        self.renderer.deco_lines.clear();
        self.renderer.clear_row_scroll_frame();

        // Scoped ui for clipping; the scope's cursor side-effects stay local.
        // Links resolve inside the same scope: `interact_fragments` registers
        // their widgets keyed to this ui's id, and read-only labels open
        // them on plain click.
        ui.scope_builder(UiBuilder::new().id_salt(id_salt).max_rect(rect), |ui| {
            self.renderer.show_block(ui, root, top_left);
            self.renderer.show_capsule_overlays(ui, root, rect, 0);
            for shape in std::mem::take(&mut self.renderer.over_text) {
                ui.painter().add(shape);
            }
            self.renderer.interact_fragments(ui);
            self.renderer.handle_link_interactions(root, ui, false);
            self.renderer.handle_link_interactions(root, ui, true);
            self.renderer.handle_readonly_image_interactions(root, ui);
        });

        for event in std::mem::take(&mut self.renderer.render_events) {
            match event {
                Event::OpenLink { url, wikilink } => {
                    self.renderer.open_dest(&url, wikilink, ui.ctx())
                }
                Event::CopyCode { node: range } => {
                    let code =
                        root.descendants()
                            .find_map(|node| match &node.data.borrow().value {
                                NodeValue::CodeBlock(code)
                                    if self.renderer.node_range(node) == range =>
                                {
                                    Some(code.literal.clone())
                                }
                                _ => None,
                            });
                    if let Some(code) = code {
                        ui.ctx()
                            .copy_text(code.strip_suffix('\n').unwrap_or(&code).into());
                        let until = ui.input(|i| i.time) + COPY_FEEDBACK_SECS;
                        self.renderer.code_copied = Some((range, until));
                    }
                }
                _ => {}
            }
        }

        (std::mem::take(&mut self.renderer.text_areas), rect)
    }

    pub fn paint_over(&mut self, ui: &Ui) {
        for deco in std::mem::take(&mut self.renderer.deco_lines) {
            deco.paint(ui.painter());
        }
        for button in std::mem::take(&mut self.renderer.copy_buttons) {
            button.paint(ui);
        }
    }

    fn prepare(&mut self, md: &str, width: f32) {
        if self.renderer.follow_fonts() {
            self.last_prepared = None;
        }
        // Content whose rendered size resolves asynchronously (an image
        // loading from its placeholder) must re-lay-out every frame to pick
        // up the change; only static content is safe to memoize.
        if md.contains("![") {
            self.last_prepared = None;
            self.renderer.set_width(width);
            self.renderer.buffer = Buffer::from(md);
            self.renderer.bump_text_seq();
            return;
        }
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        md.hash(&mut hasher);
        // `dark_mode` is set by the caller before `prepare`; it changes the
        // layout, so it's part of the key.
        let key = (hasher.finish(), width.to_bits(), self.renderer.dark_mode);
        if self.last_prepared == Some(key) {
            return;
        }
        self.last_prepared = Some(key);
        self.renderer.set_width(width);
        self.renderer.buffer = Buffer::from(md);
        self.renderer.bump_text_seq();
    }

    /// How wide the text of the last render spans, for callers that size a
    /// container to fit the rendered content (e.g. chat bubble width).
    /// Returns 0 when nothing has rendered yet.
    pub fn rendered_width(&self) -> f32 {
        let fragments = &self.renderer.fragments;
        let left = fragments.iter().map(|f| f.rect.left()).reduce(f32::min);
        let right = fragments.iter().map(|f| f.rect.right()).reduce(f32::max);
        match (left, right) {
            (Some(left), Some(right)) => right - left,
            _ => 0.0,
        }
    }
}
