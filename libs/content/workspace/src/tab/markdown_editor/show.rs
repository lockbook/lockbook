//! `MdEdit` orchestration — split into an early keyboard-input phase and a
//! later draw phase .
//!
//! - [`MdEdit::handle_input`] runs early, processes keyboard + internal
//!   events, mutates the buffer, and populates the fields the completion
//!   popups read (active state, search term range).
//! - [`MdEdit::show`] runs during draw, registers the widget for pointer
//!   hit-test, processes pointer + context-menu events, renders, draws
//!   cursor / selection / touch handles, and consumes a pending
//!   scroll-to-cursor.
//! - [`MdEdit::show_completions`] is the second draw call, invoked after
//!   `show` returns so popup callbacks land on a later glyphon layer and
//!   outside any scroll-area clip.

use comrak::nodes::AstNode;
use egui::os::OperatingSystem;
use egui::{
    Context, EventFilter, Id, ImeEvent, Key, Pos2, Rect, Sense, Ui, UiBuilder, ViewportCommand,
};
use lb_rs::model::text::buffer::{self, Buffer};
use lb_rs::model::text::offset_types::{Grapheme, RangeExt as _, RangeIterExt as _};
use lb_rs::model::text::operation_types::Operation;

use crate::front_matter::{RowKind, Value};
use crate::style::{ThemeExt as _, phosphor};
use crate::tab::markdown_editor::ScrollTarget;
use crate::tab::markdown_editor::Syntax;
use crate::tab::markdown_editor::bounds::{BoundExt as _, RangesExt as _};
use crate::tab::{ContextMenuTarget, ExtendedOutput as _};

use super::input::cursor::SELECTION_HANDLE_HEIGHT;
use super::input::{Bound, Event, FrontMatterAction, Location, Region};
use super::widget::block::drag::{BlockBox, BlockDragAction, DragUnit, TouchReorder};
use super::widget::block::leaf::diagram::Picture;
use super::widget::inline::link::{LinkMenuAction, fill_link_menu};
use super::widget::inline::tab_embed::EmbedClick;
use super::{Arena, ImeMarked, MdEdit, MdRender};

#[derive(Clone)]
enum EditorMenuCmd {
    Suggestion(String),
    LearnSpelling,
    IgnoreSpelling,
    UnlearnSpelling,
    Link(LinkMenuAction),
    HeadingLink,
    FrontMatter(FrontMatterAction),
    Cut,
    Copy,
    CopyRendered,
    Paste,
    PasteTable,
}

/// Hand-off between [`MdEdit::pre_render`] and [`MdEdit::post_render`].
pub struct PreRenderState {
    focused: bool,
    /// Painter slot reserved before block rendering so inline diff washes and
    /// left-gutter change rails paint cleanly behind text and selection.
    diff_highlight_shape: egui::layers::ShapeIdx,
    /// Painter slot reserved before block rendering so open document comment
    /// washes paint behind text and selection highlights. Filled in `post_render`.
    comment_highlight_shape: egui::layers::ShapeIdx,
    /// Painter slot reserved before block rendering so the selection
    /// highlight paints *behind* the block content drawn afterwards
    /// (bullets, quote bars, checkboxes — painted immediately, not via
    /// the deferred glyph callback). Filled in `post_render`.
    selection_shape: egui::layers::ShapeIdx,
    /// Painter slot reserved before block rendering for remote collaborator
    /// selection washes. Filled in `post_render`.
    remote_selection_shape: egui::layers::ShapeIdx,
}

/// Edits queued for a frame's input phase, applied: their response, and
/// whether they held an undo or redo or a drop's move.
#[derive(Default)]
pub struct Applied {
    pub resp: buffer::Response,
    pub undo_redo: bool,
    pub moved: bool,
}

/// How deep into the note a drag's edge-scroll zone reaches, in rows: the
/// 57 pt that felt right on an iPhone, a 16 pt row and a 41 pt lift.
const DRAG_SCROLL_ROWS: f32 = 3.5;

impl MdEdit {
    /// Applies the edits the last frame queued for this one: a let-go block
    /// drag's move and the internal events. Their offsets are aimed at the
    /// text on screen, so a reload applies them before it merges.
    pub fn apply_queued(&mut self, ctx: &Context) {
        let mut applied = std::mem::take(&mut self.applied);
        let block = self.take_block_move();
        if block.text_updated {
            self.renderer.bump_text_seq();
        }
        applied.resp |= block;
        if !self.event.internal_events.is_empty() {
            let arena = Arena::new();
            let root = self.renderer.reparse(&arena);
            let mut ops = Vec::new();
            self.calc_internal_events(ctx, root, &mut ops, &mut applied);
            self.renderer.buffer.queue(ops, self.renderer.now());
            let resp = self.renderer.buffer.update();
            if resp.text_updated {
                self.renderer.bump_text_seq();
            }
            applied.resp |= resp;
        }
        self.applied = applied;
    }

    /// A let-go block drag's move.
    fn take_block_move(&mut self) -> buffer::Response {
        if self.pending_block_move.is_some() {
            self.in_progress_block_drag = None;
        }
        match self.pending_block_move.take() {
            Some((drag, gap, _)) => match drag.unit {
                DragUnit::Item => self.move_block(drag.section_range, gap.insert_offset),
                DragUnit::Row | DragUnit::Column(_) => {
                    self.move_table_part(drag, gap.insert_offset)
                }
            },
            None => buffer::Response::default(),
        }
    }

    fn calc_internal_events<'ast>(
        &mut self, ctx: &Context, root: &'ast AstNode<'ast>, ops: &mut Vec<Operation>,
        applied: &mut Applied,
    ) {
        for event in std::mem::take(&mut self.event.internal_events) {
            applied.undo_redo |= matches!(event, Event::Undo | Event::Redo);
            applied.moved |= matches!(event, Event::Move { .. });
            applied.resp |= self.calc_operations(ctx, root, event, ops);
        }
    }

    /// Input phase: consume keyboard events, drain the internal event queue,
    /// and mutate the buffer. Called early — before any sibling widget's
    /// draw — so `consume_key` happens in priority order with other widgets
    /// (completions already consume inside this function; Find runs its own
    /// `handle_input` before this is invoked in `Editor::show`).
    ///
    /// Callers that want to intercept specific key chords (e.g. a chat
    /// composer treating `Cmd+Enter` as "send") should call `consume_key`
    /// themselves *before* invoking this function; otherwise the keys fall
    /// through to `translate_egui_keyboard_event` (plain `Enter` becomes
    /// `Event::Newline`).
    pub fn handle_input(&mut self, ctx: &Context, id: Id) -> buffer::Response {
        let focused = ctx.memory(|m| m.has_focus(id));
        let prior_entered_atom = self.renderer.entered_atom;

        // a drag let go last frame stops floating as its move applies
        self.in_progress_image_drag = self
            .in_progress_image_drag
            .take()
            .filter(|drag| !drag.dropped);
        let move_resp = self.take_block_move();

        if focused {
            self.defer_input_after_ime(ctx);
        } else {
            self.renderer.ime_marked = None;
            self.ime_abandoned = None;
            self.deferred_input.clear();
        }

        let arena = Arena::new();
        let mut root = self.renderer.reparse(&arena);

        // Completion popups: update active state, then give them first dibs on
        // Up/Down/Enter/Cmd+num via `consume_key` so this function's keyboard
        // pass below doesn't see those keys.
        self.emoji_completions
            .update_active_state(&self.renderer.buffer, &self.renderer.bounds.inline_paragraphs);
        let fenced = !self.renderer.readonly && self.renderer.kind == Syntax::Markdown;
        self.language_completions
            .update_active_state(&self.renderer.buffer, fenced);
        let files = self.renderer.files.clone();
        let file_id = self.file_id;
        self.link_completions.update_active_state(
            &self.renderer.buffer,
            &self.renderer.bounds.inline_paragraphs,
            &files,
            file_id,
        );
        self.property_completions.update_active_state(
            &self.renderer.buffer,
            self.renderer.bounds.front_matter.as_ref(),
            &files,
            file_id,
            self.renderer.bounds.text_seq,
            self.renderer.touch_mode,
        );
        if !self.renderer.readonly && self.renderer.kind == Syntax::Markdown {
            self.emoji_completions.handle_input(
                ctx,
                &self.renderer.buffer,
                focused,
                &mut self.event.internal_events,
            );
            self.property_completions
                .handle_input(ctx, focused, &mut self.event.internal_events);
            self.link_completions.handle_input(
                ctx,
                &self.renderer.buffer,
                &files,
                file_id,
                focused,
                &mut self.event.internal_events,
            );
            self.language_completions.handle_input(
                ctx,
                &self.renderer.buffer,
                focused,
                &mut self.event.internal_events,
            );
        }

        let mut ops = Vec::new();
        // Some events (Undo, Redo, Camera) mutate state directly inside
        // `calc_operations` instead of pushing to `ops`. Their `Response`
        // must be merged with the queued-op response so reparse & cache
        // invalidation fire when undo changes the text.
        // Undo/redo restore the selection exactly, possibly into folded
        // contents (undoing an auto-unfold restores both the tag and the
        // triggering selection); the fold check below stands down for the
        // frame so undo isn't immediately re-undone.
        let mut applied = std::mem::take(&mut self.applied);
        self.calc_internal_events(ctx, root, &mut ops, &mut applied);
        let Applied { resp: mut direct_resp, mut undo_redo, moved } = applied;

        if focused {
            let filter = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: false,
            };
            let key_events: Vec<egui::Event> = ctx.input(|r| r.filtered_events(&filter));
            for e in key_events {
                if let egui::Event::Ime(ime) = e {
                    if self.renderer.readonly {
                        continue;
                    }
                    // the keys before it land first
                    self.renderer
                        .buffer
                        .queue(std::mem::take(&mut ops), self.renderer.now());
                    let resp = self.renderer.buffer.update();
                    if resp.text_updated {
                        self.renderer.bump_text_seq();
                    }
                    direct_resp |= resp;
                    direct_resp |= self.apply_ime(ime);
                    root = self.renderer.reparse(&arena);
                    continue;
                }
                if self.ime_marked_range().is_some() && ime_owns(&e) {
                    continue;
                }
                // input of its own means the input method let go of what it abandoned
                if matches!(e, egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)) {
                    self.ime_abandoned = None;
                }
                if let Some(edit_event) = self.translate_egui_keyboard_event(e, root) {
                    undo_redo |= matches!(edit_event, Event::Undo | Event::Redo);
                    direct_resp |= self.calc_operations(ctx, root, edit_event, &mut ops);
                }
            }
        }

        // a key puts a handle's menu away; a click does so on its own
        let typed = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)))
        });
        if typed {
            crate::style::context_menu::close(ctx);
        }

        self.renderer.buffer.queue(ops, self.renderer.now());
        let mut buf_resp = direct_resp;
        buf_resp |= self.renderer.buffer.update();
        buf_resp |= move_resp; // a deferred reorder reports its text/selection edit
        // a drop puts the caret back where it was: the drag placed the view,
        // so nothing scrolls to the caret
        if moved {
            buf_resp.selection_user_moved = false;
        }

        if buf_resp.text_updated {
            self.renderer.bump_text_seq();
            self.renderer.reparse(&arena);
            self.insertion_handle_visible = false;
        }

        let edited = buf_resp.text_updated || buf_resp.selection_user_moved;
        buf_resp |= self.unfold_after_edit(&arena, edited, undo_redo);
        buf_resp |= self.rehome_table_caret(undo_redo);
        buf_resp |= self.rehome_front_matter_caret(undo_redo);

        // An entered atom stays revealed only while the selection remains
        // within it; the range is re-resolved against the (possibly edited)
        // AST each frame so it tracks the atom rather than going stale.
        if let Some(prev) = self.renderer.entered_atom {
            let root = self.renderer.reparse(&arena);
            let sel = self.renderer.buffer.current.selection;
            self.renderer.entered_atom = root.descendants().find_map(|node| {
                use comrak::nodes::NodeValue;
                if !matches!(node.data.borrow().value, NodeValue::Link(_)) {
                    return None;
                }
                let range = self.renderer.node_range(node);
                (range.contains_range(&sel, true, true) && range.intersects(&prev, true))
                    .then_some(range)
            });
        }

        self.sync_reveal_selection(ctx, id, prior_entered_atom);
        self.renderer.search_range = self
            .emoji_completions
            .search_term_range
            .or(self.link_completions.search_term_range)
            .or(self.property_completions.search_term_range);

        if buf_resp.text_updated || buf_resp.selection_user_moved {
            self.cursor_last_interact = Some(ctx.input(|i| i.time));
            self.caret_moved = true;
        }
        self.renderer.caret_moved |= buf_resp.selection_user_moved;
        self.renderer
            .note_typing(buf_resp.text_updated, buf_resp.selection_user_moved);
        self.carry_block_drag();

        buf_resp
    }

    /// A held block drag's ranges follow the edits since it was carried
    /// last, a sync's or a key's; the drag ends if one touched what it holds.
    fn carry_block_drag(&mut self) {
        let Some(mut drag) = self.in_progress_block_drag else { return };
        let buffer = &self.renderer.buffer;
        // up to the held text, so an edit at the list's or table's start touches it
        let mut parent = (drag.parent_start, drag.section_range.0);
        let carried = buffer.transform_range(drag.seq, &mut drag.section_range)
            && buffer.transform_range(drag.seq, &mut drag.grabbed)
            && buffer.transform_range(drag.seq, &mut parent);
        (drag.parent_start, drag.seq) = (parent.0, buffer.current.seq);
        self.in_progress_block_drag = carried.then_some(drag);
    }

    /// Desktop IME composition: the preedit sits in the buffer as the marked
    /// range, which each update and the commit replace, undoing as one edit.
    fn apply_ime(&mut self, ime: ImeEvent) -> buffer::Response {
        let (text, marked) = match ime {
            ImeEvent::Preedit { text: t, .. } | ImeEvent::Commit(t) if t == "\n" || t == "\r" => {
                return buffer::Response::default();
            }
            // an empty preedit is a cancelled composition, which drops it
            ImeEvent::Preedit { text, .. } => (text, true),
            ImeEvent::Commit(t) => (t, false),
            _ => return buffer::Response::default(),
        };
        let composing = self.ime_marked_range();
        // an interrupted input method may resend the composition the caret
        // left before clearing it; ignoring both keeps its text as typed and
        // the caret where it went
        if let Some(abandoned) = self.ime_abandoned.take() {
            if text.is_empty() || text == abandoned {
                if marked && !text.is_empty() {
                    self.ime_abandoned = Some(abandoned);
                }
                return buffer::Response::default();
            }
        }
        let region = match composing {
            Some(range) => Region::from(range),
            None if text.is_empty() => return buffer::Response::default(),
            None => Region::Selection,
        };
        let sel = self.renderer.buffer.current.selection;
        let start = composing.map_or(sel.0.min(sel.1), |range| range.0);
        let event = Event::Replace { region, text, advance_cursor: true };
        let resp = self.apply_platform(event, true);

        let buffer = &self.renderer.buffer;
        let range = (start, buffer.current.selection.1);
        self.renderer.ime_marked = (marked && range.1 > range.0).then(|| ImeMarked {
            range,
            text: buffer[range].to_string(),
            seq: buffer.current.seq,
        });
        resp
    }

    /// Leaves this frame's input through its first IME edit, ahead of any
    /// input deferred from the frame before; the rest waits a frame.
    fn defer_input_after_ime(&mut self, ctx: &Context) {
        let mut events = std::mem::take(&mut self.deferred_input);
        ctx.input_mut(|i| {
            events.append(&mut i.events);
            // winit on macOS clears the preedit just before committing; the
            // commit replaces it instead, so the composition stays one edit
            let commits =
                |e: Option<&egui::Event>| matches!(e, Some(egui::Event::Ime(ImeEvent::Commit(_))));
            let mut n = 0;
            while n < events.len() {
                if matches!(&events[n], egui::Event::Ime(ImeEvent::Preedit { text, .. }) if text.is_empty())
                    && commits(events.get(n + 1))
                {
                    events.remove(n);
                } else {
                    n += 1;
                }
            }
            let edit = events
                .iter()
                .position(|e| matches!(e, egui::Event::Ime(_)));
            let later = edit.map(|n| events.split_off(n + 1)).unwrap_or_default();
            let (keyboard, other): (Vec<_>, Vec<_>) = later.into_iter().partition(|e| {
                matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Ime(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Copy
                        | egui::Event::Cut
                )
            });
            events.extend(other);
            i.events = events;
            self.deferred_input = keyboard;
        });
        if !self.deferred_input.is_empty() {
            ctx.request_repaint();
        }
    }

    /// The composition's range, mapped through any edits since it was
    /// written; dropped (its text left as typed) once an edit touched it or
    /// the caret left its end.
    fn ime_marked_range(&mut self) -> Option<(Grapheme, Grapheme)> {
        let renderer = &mut self.renderer;
        let marked = renderer.ime_marked.as_mut()?;
        let buffer = &renderer.buffer;
        let mut range = marked.range;
        let intact = marked.seq <= buffer.current.seq
            && buffer.transform_range(marked.seq, &mut range)
            && range.1 <= buffer.current.segs.last_cursor_position()
            && buffer[range] == marked.text;
        let caret_left = buffer.current.selection != (range.1, range.1);
        if intact && !caret_left {
            marked.range = range;
            marked.seq = buffer.current.seq;
            Some(range)
        } else {
            if intact {
                self.ime_abandoned = Some(marked.text.clone());
            }
            renderer.ime_marked = None;
            self.ime_reset = true;
            None
        }
    }

    /// Apply an edit from a platform text system (UIKit) now, outside the
    /// frame, so its next query reads the result. The frame that follows does
    /// not report this change back as its own.
    pub fn apply_platform_event(&mut self, event: Event) -> buffer::Response {
        self.apply_platform(event, true)
    }

    /// [`Self::apply_platform_event`], revealing the caret afterwards only
    /// if `reveal`: a selection the platform writes mid-gesture is under
    /// the finger already, and a reveal would fight the gesture's scroll.
    pub fn apply_platform(&mut self, event: Event, reveal: bool) -> buffer::Response {
        let ctx = self.renderer.ctx.clone();
        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);
        let undo_redo = matches!(event, Event::Undo | Event::Redo);
        let mut ops = Vec::new();
        let mut resp = self.calc_operations(&ctx, root, event, &mut ops);
        self.renderer.buffer.queue(ops, self.renderer.now());
        resp |= self.renderer.buffer.update();
        if resp.text_updated {
            self.renderer.bump_text_seq();
            self.renderer.reparse(&arena);
        }
        // The frame's own edits get this in `show`; a platform's edit is
        // applied here, before that frame sees anything to unfold for.
        let edited = resp.text_updated || resp.selection_user_moved;
        resp |= self.unfold_after_edit(&arena, edited, undo_redo);
        resp |= self.rehome_table_caret(undo_redo);
        if reveal && (resp.text_updated || resp.selection_user_moved) {
            self.pending_scroll = Some(ScrollTarget::Cursor);
            self.cursor_last_interact = Some(ctx.input(|i| i.time));
            self.caret_moved = true;
            self.renderer.caret_moved |= resp.selection_user_moved;
        }
        self.renderer
            .note_typing(resp.text_updated, resp.selection_user_moved);
        ctx.request_repaint();
        resp
    }

    /// The edit a paste of `text` makes: a URL over a selection links it.
    pub fn paste_event(&mut self, text: String) -> Option<Event> {
        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);
        self.translate_egui_keyboard_event(egui::Event::Paste(text), root)
    }

    /// Sync `reveal_selection` to the buffer selection, bumping `reveal_seq`
    /// (and requesting a repaint) when it or `entered_atom` changed. Runs in
    /// `handle_input` and again after [`Self::pre_render`] applies
    /// pointer/tap ops, so the frame that reports a selection change also
    /// paints its reveal — iOS queries caret and selection geometry
    /// synchronously on that report.
    fn sync_reveal_selection(
        &mut self, ctx: &Context, id: Id, prior_entered_atom: Option<(Grapheme, Grapheme)>,
    ) {
        let new_reveal_selection = (!self.renderer.readonly && ctx.memory(|m| m.has_focus(id)))
            .then_some(self.renderer.buffer.current.selection);
        // a caret in the collapsed front matter opens it, and it stays open
        let node = self
            .renderer
            .bounds
            .front_matter
            .as_ref()
            .map(|fm| fm.node());
        let opens = self.renderer.front_matter_collapsed
            && new_reveal_selection
                .zip(node)
                .is_some_and(|(s, node)| node.start() <= s.start() && s.end() <= node.end());
        if opens {
            self.renderer.front_matter_collapsed = false;
        }
        if self.renderer.reveal_selection != new_reveal_selection
            || prior_entered_atom != self.renderer.entered_atom
            || opens
        {
            self.renderer.reveal_selection = new_reveal_selection;
            self.renderer.reveal_seq = self
                .renderer
                .ws_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ctx.request_repaint();
        }
    }

    /// Draw the document inline at `rect`: pointer + context menu via
    /// [`MdEdit::pre_render`], paint every block, then cursor /
    /// selection / IME / scroll-to-cursor / text callback via
    /// [`MdEdit::post_render`].
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, id: Id) {
        self.renderer.follow_fonts();
        self.renderer.latch_wheel_axis(ui, rect);
        // The renderer lays out at `self.width`, not the passed rect — set it
        // here so a bare `MdEdit` renders the rect it's given. (At width 0
        // every block is skipped as too-narrow: no glyphs, and no fragments
        // for the cursor to resolve against.) A single-line field lays out on
        // one effectively unbounded line; the rect clips the overflow and
        // `single_line_scroll` shifts the layout to keep the cursor in view.
        let layout_width = if self.renderer.single_line { 100_000.0 } else { rect.width() };
        self.renderer.set_width(layout_width);
        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);

        // A multi-line field shorter than its content (the chat composer at
        // max height) scrolls vertically: wheel here, cursor-follow at the
        // bottom of this fn. `height` is memoized — computing it early is free.
        let height = self.renderer.height(root);
        let overflow = height - rect.height();
        let overflow = if self.renderer.single_line || overflow < 0.5 { 0.0 } else { overflow };
        if overflow > 0.0 && ui.rect_contains_pointer(rect) {
            let delta = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            self.overflow_scroll -= delta;
        }
        self.overflow_scroll = self.overflow_scroll.clamp(0.0, overflow);

        let origin = rect.min - egui::vec2(self.single_line_scroll, self.overflow_scroll);
        // Composer entry point (chat).
        let pre = self.pre_render(ui, rect, id, root);

        self.renderer.fragments.clear();
        self.renderer.block_boxes.clear();
        self.renderer.table_cell_boxes.clear();
        self.renderer.unbreakable.clear();
        self.renderer.print_heading_top = None;
        self.renderer.table_header_slots.clear();
        self.renderer.in_progress_block_drag = self.in_progress_block_drag;
        self.renderer.bounds.wrap_lines.clear();
        self.renderer.text_areas.clear();
        self.renderer.deco_lines.clear();
        self.renderer.misspelled.clear();
        self.renderer.error_marks.clear();
        self.renderer.clear_row_scroll_frame();
        self.renderer.touch_targets.clear();
        self.renderer.embed_bands.clear();
        let render_rect = Rect::from_min_size(rect.min, egui::Vec2::new(rect.width(), height));
        ui.scope_builder(UiBuilder::new().max_rect(render_rect), |ui| {
            // Clip the (possibly overflowing) layout to the field.
            if self.renderer.single_line || overflow > 0.0 {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            }
            self.renderer.show_block(ui, root, origin);
        });
        self.renderer.fragments.sort_by_key(|f| f.source_range);

        // Favicon + selection tint, over the opaque capsule pills.
        self.renderer.show_capsule_overlays(ui, root, rect, 0);

        self.track_drag_travel(ui);
        self.handle_block_drag(ui);
        self.handle_image_drag(ui, root);
        self.post_render(ui, rect, id, pre);
        self.draw_dragged_overlay(ui, root);
        self.draw_image_drag(ui);
        if overflow > 0.0 {
            self.show_overflow_scrollbar(ui, rect, id, height);
        }

        // Keep the cursor inside the rect: fragments (and so `cursor_line`)
        // are in shifted screen coords, so edge overshoot maps 1:1 onto a
        // scroll correction. Converges within a frame or two — hence repaint.
        if self.renderer.single_line {
            let sel_end = self
                .in_progress_selection
                .unwrap_or(self.renderer.buffer.current.selection)
                .1;
            let pad = 8.0;
            let mut scroll = self.single_line_scroll;
            if let Some([top, _]) = self.cursor_line(sel_end) {
                let (left, right) = (rect.left() + pad, (rect.right() - pad).max(rect.left()));
                if top.x > right {
                    scroll += top.x - right;
                } else if top.x < left {
                    scroll -= left - top.x;
                }
            }
            let scroll = scroll.max(0.0);
            if scroll != self.single_line_scroll {
                self.single_line_scroll = scroll;
                ui.ctx().request_repaint();
            }
        }

        // The same correction vertically for a bounded multi-line field, but
        // only when the buffer / rect changed or a drag-selection is in
        // flight — a wheel scroll can move the cursor out of view.
        let follow =
            (self.renderer.buffer.current.seq, self.renderer.buffer.current.selection, rect);
        if !self.renderer.single_line
            && (follow != self.overflow_follow || self.in_progress_selection.is_some())
        {
            self.overflow_follow = follow;
            let sel_end = self
                .in_progress_selection
                .unwrap_or(self.renderer.buffer.current.selection)
                .1;
            let mut scroll = self.overflow_scroll;
            if let Some([top, bot]) = self.cursor_line(sel_end) {
                if bot.y > rect.bottom() {
                    scroll += bot.y - rect.bottom();
                } else if top.y < rect.top() {
                    scroll -= rect.top() - top.y;
                }
            }
            let scroll = scroll.clamp(0.0, overflow);
            if scroll != self.overflow_scroll {
                self.overflow_scroll = scroll;
                ui.ctx().request_repaint();
            }
        }
    }

    /// Overlay scrollbar on the right edge of an overflowing bounded field.
    /// Same grab semantics as the document bar; paint/fade matches Files.
    fn show_overflow_scrollbar(&mut self, ui: &mut Ui, rect: Rect, id: Id, height: f32) {
        crate::style::overlay_scroll::scroller_bar(
            ui,
            id.with("overflow"),
            rect,
            height,
            &mut self.overflow_scroll,
            false,
        );
    }

    /// Consume the marker's [`BlockDragAction`] for the frame and, on
    /// release, commit the reorder via [`MdEdit::move_block`].
    pub(crate) fn handle_block_drag(&mut self, ui: &mut Ui) {
        match self.renderer.block_drag_action.take() {
            Some(BlockDragAction::Started(drag)) => {
                self.in_progress_block_drag = Some(drag);
                // Highlight the dragged section during a desktop drag. Skipped
                // on touch: the highlight sits under the float's cutout (so
                // it's invisible anyway), and on iOS UIKit would draw it
                // natively *over* the cutout — messy rects at the source. The
                // post-move selection comes from `move_block` regardless.
                // Shift extends the existing selection — works through a
                // click-that-becomes-a-tiny-drag, so a bare shift+click
                // respects the modifier too.
                if !self.renderer.touch_mode {
                    let shift = ui.input(|i| i.modifiers.shift);
                    let region = if shift {
                        let sel = self.renderer.buffer.current.selection;
                        let lo = sel.start().min(drag.section_range.start());
                        let hi = sel.end().max(drag.section_range.end());
                        (lo, hi)
                    } else {
                        drag.section_range
                    };
                    self.renderer
                        .render_events
                        .push(Event::Select { region: region.into() });
                }
            }
            Some(BlockDragAction::Dragged(_)) => {}
            Some(BlockDragAction::Released(pointer)) => {
                if let Some(drag) = self.in_progress_block_drag.take() {
                    let aim = self.block_drop_pointer(&drag, pointer);
                    if let Some(gap) = self.renderer.drop_gap_for(&drag, aim) {
                        // deferred move (applied next frame in `handle_input`),
                        // floating where it lands until then
                        self.pending_block_move = Some((drag, gap, pointer));
                        self.in_progress_block_drag = Some(drag);
                        ui.ctx().request_repaint();
                    }
                }
            }
            None => {}
        }
        if self.in_progress_block_drag.is_some() {
            let sideways = self
                .in_progress_block_drag
                .is_some_and(|drag| matches!(drag.unit, DragUnit::Column(_)));
            self.auto_scroll_to_drag_pointer(ui, sideways);
            ui.ctx().request_repaint();
        }
    }

    /// Edge-scroll while a drag is in flight. Each edge's zone reaches
    /// [`DRAG_SCROLL_ROWS`] rows into the note past the host's title strip
    /// ([`safe_area::top_reach`]), which the finger reaches over at the top.
    /// The note scrolls toward an edge faster the deeper the finger goes, up
    /// to a row per 60th of a second (master's top speed on a 60 Hz screen)
    /// at the zone's far end. `sideways`, for a drag that drops along a
    /// table's rows, a block wider than the note under the pointer scrolls
    /// the same way.
    ///
    /// [`safe_area::top_reach`]: crate::safe_area::top_reach
    pub(crate) fn auto_scroll_to_drag_pointer(&mut self, ui: &mut Ui, sideways: bool) {
        use crate::tab::markdown_editor::scroll_content::DocScrollContent;
        use crate::widgets::affine_scroll::Action;

        let Some(pointer) = self.drag_pointer(ui) else { return };
        let viewport = ui.clip_rect();
        let reach = crate::safe_area::top_reach(ui.ctx());
        let row = self.renderer.layout.row_height;
        let zone = reach + row * DRAG_SCROLL_ROWS;
        if sideways {
            self.renderer.reveal_along_row(pointer);
        }

        let (top, bottom) = (viewport.top() - reach, viewport.bottom());
        let y = pointer.y.clamp(top, bottom);
        let up = (top + zone - y).max(0.0);
        let down = (y - (bottom - zone)).max(0.0);
        if up == down {
            return;
        }
        let speed = row * 60.0 * ((down - up) / zone).clamp(-1.0, 1.0);
        let dt = ui.input(|i| i.stable_dt);

        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);
        let content = DocScrollContent::for_frame(&self.renderer, root, viewport.height());
        self.scroll_area
            .state
            .handle(&content, Action::ScrollByPixels(speed * dt));
    }

    /// Drop indicator + source cutout + floating card. Must run after
    /// `post_render` so its paint and second glyph callback composite
    /// above the main text — same ordering trick `show_completions` uses.
    pub(crate) fn draw_dragged_overlay<'a>(
        &mut self, ui: &mut Ui, root: &'a comrak::nodes::AstNode<'a>,
    ) {
        let Some(drag) = self.in_progress_block_drag else { return };
        // let go, a touch leaves no pointer: it floats where it was let go
        let released = self.pending_block_move.map(|(_, _, released)| released);
        let Some(p) = released.or_else(|| self.drag_pointer(ui)) else { return };
        if let DragUnit::Column(column) = drag.unit {
            return self.draw_dragged_column(ui, root, drag, column, p);
        }
        let theme = self.renderer.ctx.get_lb_theme();
        // a table's rows touch: nothing of one reaches past its rect
        let is_row = drag.unit == DragUnit::Row;

        // Drop-gap indicator: soft capsule with a hollow leading dot.
        let aim = self.block_drop_pointer(&drag, p);
        if let Some(gap) = self.renderer.drop_gap_for(&drag, aim) {
            let (x0, x1) = self
                .renderer
                .block_boxes
                .iter()
                .filter(|b| b.parent_start == drag.parent_start)
                .fold((f32::MAX, f32::MIN), |(a, b), bx| {
                    (a.min(bx.rect.left()), b.max(bx.rect.right()))
                });
            if x0 <= x1 {
                // Start in the gutter so the dot isn't hidden by markers.
                let x0 = x0 - self.renderer.layout.indent;
                let y = gap.at as f32;
                crate::style::paint_drop_line(
                    ui.painter(),
                    Pos2::new(x0, y),
                    Pos2::new(x1, y),
                    &theme,
                );
            }
        }

        let Some(src_rect) = self.renderer.section_rect(drag.section_range) else { return };
        // Vertical pad covers content that overflows the section rect
        // (taller cursor row, code/spoiler outlines).
        let vpad = if is_row { 0.0 } else { self.renderer.layout.block_spacing / 2.0 };
        let card_rect = src_rect.expand2(egui::Vec2::new(0.0, vpad));
        let hole = src_rect.expand2(egui::Vec2::new(0.0, vpad));

        // Fill tracks the editor background (pure black on OLED); border
        // matches link preview cards.
        let card_corner = egui::CornerRadius::same(4);
        let fill = theme.neutral_bg();

        // Source slot: an empty ghost of the card.
        ui.painter().rect_filled(hole, card_corner, fill);
        crate::style::paint_inset_shadow(ui.painter(), hole, card_corner, &theme);

        // Floating card translated so the grab-point stays under the
        // pointer regardless of mid-drag scroll.
        let offset = (p - src_rect.left_top()) - drag.grab_offset;
        let card = card_rect.translate(offset);
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(crate::style::DRAG_OPACITY);
        painter.add(crate::style::overlay_shadow(&theme).as_shape(card, card_corner));
        painter.rect_filled(card, card_corner, fill);

        // Re-draw the span translated.
        let section = drag.section_range;
        // Top-most items in the span; descendants paint via `show_block`.
        let in_span: Vec<BlockBox> = self
            .renderer
            .block_boxes
            .iter()
            .filter(|b| {
                b.node_range.start() >= section.start() && b.node_range.end() <= section.end()
            })
            .copied()
            .collect();
        let constituents: Vec<(egui::Rect, (Grapheme, Grapheme))> = in_span
            .iter()
            .filter(|b| {
                !in_span.iter().any(|o| {
                    o.node_range != b.node_range
                        && o.node_range.start() <= b.node_range.start()
                        && b.node_range.end() <= o.node_range.end()
                })
            })
            .map(|b| (b.rect, b.node_range))
            .collect();
        // a row shows what its table showed of it, scrolled as the table is
        let scrolled = self.renderer.table_scrolled(drag.parent_start);
        let scrolled = egui::Vec2::new(if is_row { scrolled } else { 0.0 }, 0.0);
        self.paint_drag_float(ui, root, |r, ui| {
            let mut row_ui = ui.new_child(UiBuilder::new().max_rect(card));
            row_ui.set_clip_rect(card.intersect(ui.clip_rect()));
            let ui = if is_row { &mut row_ui } else { ui };
            for (rect, nr) in &constituents {
                if let Some(node) = root.descendants().find(|n| r.node_range(n) == *nr) {
                    r.show_block(ui, node, rect.min + offset - scrolled);
                }
            }
        });
    }

    /// Paints what `float` draws — part of the document, again, where it
    /// is dragged to — as a second callback above the main text. Discards
    /// the fragments and boxes it leaves: keeping them would corrupt
    /// hit-testing.
    pub(crate) fn paint_drag_float<'a>(
        &mut self, ui: &mut Ui, root: &'a comrak::nodes::AstNode<'a>,
        float: impl FnOnce(&mut MdRender, &mut Ui),
    ) {
        let frag_len = self.renderer.fragments.len();
        let box_len = self.renderer.block_boxes.len();
        let cell_box_len = self.renderer.table_cell_boxes.len();
        let header_slot_len = self.renderer.table_header_slots.len();
        self.renderer.painting_drag_float = true;
        ui.push_id("md_block_drag_float", |ui| {
            ui.multiply_opacity(crate::style::DRAG_OPACITY);
            float(&mut self.renderer, ui)
        });
        self.renderer.painting_drag_float = false;
        // Favicons paint in a separate pass over `fragments`; the float's
        // capsules live in `fragments[frag_len..]`, so re-run that pass
        // scoped to them before they're truncated away.
        let overlay_ui = &mut ui.new_child(UiBuilder::new());
        overlay_ui.multiply_opacity(crate::style::DRAG_OPACITY);
        self.renderer
            .show_capsule_overlays(overlay_ui, root, ui.clip_rect(), frag_len);
        let floating_text = std::mem::take(&mut self.renderer.text_areas);
        let floating_deco = std::mem::take(&mut self.renderer.deco_lines);
        self.renderer.fragments.truncate(frag_len);
        self.renderer.block_boxes.truncate(box_len);
        self.renderer.table_cell_boxes.truncate(cell_box_len);
        self.renderer.table_header_slots.truncate(header_slot_len);

        let mut painter = ui.painter().clone();
        painter.multiply_opacity(crate::style::DRAG_OPACITY);
        if !floating_text.is_empty() {
            crate::paint_text(&painter, ui.clip_rect(), floating_text);
        }
        for d in floating_deco {
            d.paint(&painter);
        }
    }

    /// Per-frame setup that runs before block rendering: dark-mode +
    /// viewport snapshot, pointer hit-test, context menu, pointer →
    /// selection. Returns the focus state for [`MdEdit::post_render`].
    pub fn pre_render<'a>(
        &mut self, ui: &mut Ui, rect: Rect, id: Id, root: &'a comrak::nodes::AstNode<'a>,
    ) -> PreRenderState {
        self.clicked_comment_thread = None;
        self.renderer.dark_mode = ui.style().visuals.dark_mode;
        self.renderer
            .set_viewport_height(self.image_room.unwrap_or(ui.clip_rect().height()));
        let prior_entered_atom = self.renderer.entered_atom;

        ui.ctx().check_for_id_clash(id, rect, "");
        let prev_focused = ui.memory(|m| m.has_focus(id));
        // an embedded editor leaves touches to its host, which hands them on
        let sense = match (self.takes_focus, self.renderer.touch_mode) {
            (false, true) => Sense::hover(),
            (true, true) => Sense::click(),
            (_, false) => Sense::click_and_drag(),
        };
        let response = ui.interact(rect, id, sense);
        // interact surrenders focus if anything was clicked, even a child —
        // restore if we thought we were focused at entry
        if prev_focused && !ui.memory(|m| m.has_focus(id)) {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let focused = ui.memory(|m| m.has_focus(id));
        if focused && !prev_focused {
            self.cursor_last_interact = Some(ui.ctx().input(|i| i.time));
        }

        let response_properly_clicked = response.clicked_by(egui::PointerButton::Primary);
        // a click nothing in it took is its host's, which selects the embed
        if !self.takes_focus && response_properly_clicked {
            if let Some(pos) = response.interact_pointer_pos() {
                EmbedClick::hand_on(ui.ctx(), pos);
            }
        }
        if response.hovered() || response_properly_clicked {
            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Text);
        }

        // Per-fragment interacts must come after the editor's main
        // interact above so they sit on top in z-order.
        self.renderer.interact_fragments(ui);
        self.renderer.handle_link_interactions(root, ui, false);
        self.renderer.handle_spoiler_interactions(root, ui);
        self.renderer.handle_fold_interactions(ui);
        self.renderer.handle_front_matter_interactions(ui);

        let mut ops = Vec::new();

        // image / card / link taps → open (cmd) or select + menu (touch)
        self.handle_image_interactions(root, ui, id, &mut ops);
        self.escape_diagram_source(root, ui, id, &mut ops);
        self.handle_diagram_interactions(root, ui, id, &mut ops);
        self.handle_math_interactions(root, ui, id, &mut ops);
        self.handle_card_interactions(root, ui, id, &mut ops);
        self.handle_tab_embed_interactions(root, ui, id, &mut ops);
        self.handle_link_capsule_interactions(root, ui, id, &mut ops);
        self.handle_link_menu_taps(root, ui, id, &mut ops);

        // --- context menu (desktop only) -------------------------------------
        // DS menu — do not mutate global egui menu_margin / window chrome (#5036).
        if !cfg!(target_os = "ios") && !cfg!(target_os = "android") {
            // Capture the link under the click when it lands, so the menu's
            // link section stays stable while the pointer moves over it.
            if response.secondary_clicked() {
                let pos = response.interact_pointer_pos();
                self.context_menu_link = pos.and_then(|pos| self.link_target_at_pos(root, pos));
                self.context_menu_heading = pos.and_then(|pos| {
                    let offset = self.location_to_char_offset(Location::Pos(pos));
                    self.renderer.heading_slug_at(root, offset)
                });
                self.context_menu_spelling = pos.and_then(|pos| {
                    let offset = self.location_to_char_offset(Location::Pos(pos));
                    let word = self.renderer.misspelled_at(offset)?;
                    let spelling = crate::spelling::get(ui.ctx())?;
                    let text = self.renderer.buffer[word].to_string();
                    let suggestions = spelling.suggest(&text);
                    Some((word, text, suggestions))
                });
                self.context_menu_learned = pos
                    .filter(|_| self.renderer.spelling_marked())
                    .and_then(|pos| {
                        let offset = self.location_to_char_offset(Location::Pos(pos));
                        let word = self.renderer.word_at(offset)?;
                        let spelling = crate::spelling::get(ui.ctx())?;
                        let text = &self.renderer.buffer[word];
                        spelling.learned(text).then(|| text.to_string())
                    });
                self.context_menu_front_matter_row = pos.and_then(|pos| {
                    let offset = self.location_to_char_offset(Location::Pos(pos));
                    self.renderer.bounds.front_matter.as_ref()?.row_at(offset)
                });
            }
            let link_target = self.context_menu_link.clone();
            let heading = self.context_menu_heading.clone();
            let spelling = self.context_menu_spelling.clone();
            let learned = self.context_menu_learned.clone();
            let (readonly, markdown) =
                (self.renderer.readonly, self.renderer.kind == Syntax::Markdown);
            // the row under the menu: whether it has a value, and what kind
            let property = self
                .context_menu_front_matter_row
                .filter(|_| !readonly)
                .and_then(|i| {
                    let fm = self.renderer.bounds.front_matter.as_ref()?;
                    let row = fm.rows.get(i)?;
                    let kind = match &row.kind {
                        RowKind::Property { value, .. } => Some(match value {
                            Value::List { .. } => FrontMatterAction::MakeList(i),
                            Value::Text { checked: Some(_), .. } => {
                                FrontMatterAction::MakeCheckbox(i)
                            }
                            _ => FrontMatterAction::MakeText(i),
                        }),
                        _ => None,
                    };
                    Some((i, fm.rows.len(), kind))
                });
            let t = ui.ctx().get_lb_theme();
            let chosen = crate::style::context_menu::show(&response, &t, |e| {
                if let Some((_, _, suggestions)) = &spelling {
                    for suggestion in suggestions {
                        e.item_plain(
                            suggestion.clone(),
                            EditorMenuCmd::Suggestion(suggestion.clone()),
                        );
                    }
                    e.item(phosphor::CHECK, "Learn Spelling", EditorMenuCmd::LearnSpelling);
                    e.item(phosphor::EYE_SLASH, "Ignore Spelling", EditorMenuCmd::IgnoreSpelling);
                    e.separator();
                }
                if learned.is_some() {
                    e.item(
                        phosphor::ARROW_COUNTER_CLOCKWISE,
                        "Unlearn Spelling",
                        EditorMenuCmd::UnlearnSpelling,
                    );
                    e.separator();
                }
                if let Some(link) = &link_target {
                    // plain links never render a preview — nothing to refresh
                    fill_link_menu(e, link.is_image, !readonly, false, EditorMenuCmd::Link);
                    e.separator();
                }
                if heading.is_some() {
                    e.item(phosphor::HASH, "Copy Heading Link", EditorMenuCmd::HeadingLink);
                    e.separator();
                }
                if let Some((i, n, kind)) = property {
                    use FrontMatterAction::*;
                    let fm = EditorMenuCmd::FrontMatter;
                    if i > 0 {
                        e.item(phosphor::CARET_UP, "Move Up", fm(MoveUp(i)));
                    }
                    if i + 1 < n {
                        e.item(phosphor::CARET_DOWN, "Move Down", fm(MoveDown(i)));
                    }
                    if let Some(kind) = kind {
                        for (icon, label, make) in [
                            (phosphor::TEXT_T, "Make Text", MakeText(i)),
                            (phosphor::LIST_DASHES, "Make List", MakeList(i)),
                            (phosphor::CHECK_SQUARE, "Make Checkbox", MakeCheckbox(i)),
                        ] {
                            if make != kind {
                                e.item(icon, label, fm(make));
                            }
                        }
                    }
                    e.item_danger(phosphor::TRASH, "Remove Property", fm(Remove(i)));
                    e.separator();
                }
                if !readonly {
                    e.item(phosphor::SCISSORS, "Cut", EditorMenuCmd::Cut);
                }
                e.item(phosphor::COPY, "Copy", EditorMenuCmd::Copy);
                e.item(phosphor::TEXT_AA, "Copy Rendered", EditorMenuCmd::CopyRendered);
                if !readonly {
                    e.item(phosphor::CLIPBOARD_TEXT, "Paste", EditorMenuCmd::Paste);
                }
                if !readonly && markdown {
                    e.item(phosphor::TABLE, "Paste as Table", EditorMenuCmd::PasteTable);
                }
            });
            let mut menu_events: Vec<Event> = Vec::new();
            let spelled = spelling.map(|(word, text, _)| (word, text));
            match chosen {
                // an edit, which is the next input pass's to make; skipped
                // if the word moved while the menu was open
                Some(EditorMenuCmd::Suggestion(text)) => {
                    if let Some((word, _)) =
                        spelled.filter(|(w, t)| self.renderer.buffer[*w] == **t)
                    {
                        self.event.internal_events.push(Event::Replace {
                            region: word.into(),
                            text,
                            advance_cursor: true,
                        });
                        ui.ctx().request_repaint();
                    }
                }
                Some(EditorMenuCmd::UnlearnSpelling) => {
                    if let (Some(spelling), Some(word)) = (crate::spelling::get(ui.ctx()), learned)
                    {
                        spelling.unlearn(&word);
                        ui.ctx().request_repaint();
                    }
                }
                Some(cmd @ (EditorMenuCmd::LearnSpelling | EditorMenuCmd::IgnoreSpelling)) => {
                    if let (Some(spelling), Some((_, word))) =
                        (crate::spelling::get(ui.ctx()), spelled)
                    {
                        if matches!(cmd, EditorMenuCmd::LearnSpelling) {
                            spelling.learn(&word);
                        } else {
                            spelling.ignore(&word);
                        }
                        ui.ctx().request_repaint();
                    }
                }
                Some(EditorMenuCmd::HeadingLink) => {
                    if let Some(slug) = &heading {
                        ui.ctx().copy_text(self.heading_link(slug));
                    }
                }
                Some(EditorMenuCmd::Link(action)) => {
                    if let Some(link) = &link_target {
                        match action {
                            LinkMenuAction::Open => {
                                self.renderer
                                    .open_dest(&link.url, link.is_wikilink, ui.ctx())
                            }
                            LinkMenuAction::Copy => ui
                                .ctx()
                                .copy_text(self.renderer.link_to_copy(&link.url, link.is_wikilink)),
                            LinkMenuAction::CopyImage => {
                                self.renderer.copy_picture(Picture::Image(link.url.clone()))
                            }
                            LinkMenuAction::Refresh => self.renderer.refresh_link_meta(&link.url),
                            LinkMenuAction::Edit => {
                                if link.force_reveal {
                                    self.renderer.entered_atom = Some(link.node_range);
                                }
                                menu_events.push(Event::Select {
                                    region: Region::BetweenLocations {
                                        start: Location::Grapheme(link.select.start()),
                                        end: Location::Grapheme(link.select.end()),
                                    },
                                });
                            }
                        }
                    }
                }
                Some(EditorMenuCmd::FrontMatter(action)) => {
                    self.event.internal_events.push(Event::FrontMatter(action));
                    ui.ctx().request_repaint();
                }
                // an edit, which is the next input pass's to make
                Some(EditorMenuCmd::Cut) => {
                    self.event.internal_events.push(Event::Cut);
                    ui.ctx().request_repaint();
                }
                Some(EditorMenuCmd::Copy) => menu_events.push(Event::Copy),
                Some(EditorMenuCmd::CopyRendered) => menu_events.push(Event::CopyRendered),
                Some(EditorMenuCmd::Paste) => {
                    ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
                }
                Some(EditorMenuCmd::PasteTable) => {
                    self.paste_as_table.set(Some(ui.ctx().input(|i| i.time)));
                    ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
                }
                None => {}
            }
            for ev in menu_events {
                self.calc_operations(ui.ctx(), root, ev, &mut ops);
            }
        }

        // --- pointer → selection change ---------------------------------------
        // Reads last-frame fragments to resolve pos → offset. Skipped
        // when fragments is empty (first frame / empty doc) — the
        // click will land next frame once render populates them.
        let modifiers = ui.ctx().input(|i| i.modifiers);
        let ctx = ui.ctx().clone();
        let have_galleys = !self.renderer.fragments.is_empty();
        if have_galleys {
            // Insertion handle is allocated later (on top), so a second tap on
            // it never reaches this widget. Use the pointer's double-click.
            let handle_double_tap = cfg!(target_os = "android")
                && self.insertion_handle_visible
                && ui.input(|i| {
                    i.pointer
                        .button_double_clicked(egui::PointerButton::Primary)
                });
            let pos = response.interact_pointer_pos().or_else(|| {
                if handle_double_tap {
                    ui.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()))
                } else {
                    None
                }
            });
            if let Some(pos) = pos {
                let on_chrome = self
                    .renderer
                    .touch_targets
                    .iter()
                    .any(|(r, _)| r.contains(pos));
                let on_insertion_handle = self
                    .cursor_line(self.renderer.buffer.current.selection.1)
                    .is_some_and(|line| self.insertion_handle_hit_rect(line).contains(pos));
                let is_double = response.double_clicked()
                    || response.triple_clicked()
                    || (handle_double_tap
                        && !on_chrome
                        && (rect.contains(pos) || on_insertion_handle));
                // Handle hangs below the caret — select the caret's word, not
                // the line the teardrop overlaps.
                let location = if handle_double_tap && !response.double_clicked() {
                    Location::Grapheme(self.renderer.buffer.current.selection.1)
                } else {
                    Location::Pos(pos)
                };

                // deliberate order; double click is also click
                let region_opt: Option<Region> = if is_double {
                    // egui triple click detection is flaky; treat non-empty
                    // selection double-click as triple-click (paragraph).
                    if cfg!(target_os = "android") {
                        // android native context menu: set position from the
                        // word that will be selected
                        self.insertion_handle_visible = false;
                        self.in_progress_selection = None;
                        self.in_progress_handle = None;
                        self.handle_drag_touch_offset = None;
                        let offset = self.location_to_char_offset(location);
                        let range = offset
                            .range_bound(Bound::Word, true, true, &self.renderer.bounds)
                            .unwrap_or((offset, offset));
                        ctx.set_context_menu(
                            self.context_menu_pos(range, rect.intersect(ui.clip_rect()))
                                .unwrap_or(pos),
                            ContextMenuTarget::Text,
                        );
                        Some(Region::BoundAt { bound: Bound::Word, location, backwards: true })
                    } else if self.renderer.buffer.current.selection.is_empty() {
                        Some(Region::BoundAt { bound: Bound::Word, location, backwards: true })
                    } else {
                        Some(Region::BoundAt { bound: Bound::Paragraph, location, backwards: true })
                    }
                } else if response.clicked() && modifiers.shift && !cfg!(target_os = "android") {
                    Some(Region::ToLocation(location))
                } else if response.clicked() && self.scroll_area.momentum_cancel_press() {
                    None
                } else if matches!(self.touch_reorder, TouchReorder::Armed { .. }) {
                    // An armed reorder owns the gesture: swallow both the release
                    // click and egui's touch long-press (a `secondary_clicked`
                    // below), so it can't also place the cursor or open a menu.
                    None
                } else if response.clicked() {
                    if !on_chrome && !self.comment_spans.is_empty() {
                        if let Some(hit_id) = self.comment_thread_at_pos(pos) {
                            self.clicked_comment_thread = Some(hit_id);
                        }
                    }
                    if cfg!(target_os = "android") && self.selection_tap(pos) {
                        self.insertion_handle_visible = true;
                        let selection = self.renderer.buffer.current.selection;
                        ctx.set_context_menu(
                            self.context_menu_pos(selection, rect.intersect(ui.clip_rect()))
                                .unwrap_or(pos),
                            ContextMenuTarget::Text,
                        );
                        None
                    } else {
                        if cfg!(target_os = "android") {
                            self.insertion_handle_visible = true;
                        }
                        Some(Region::Location(location))
                    }
                } else if response.secondary_clicked() {
                    ctx.set_context_menu(pos, ContextMenuTarget::Text);
                    None
                } else if response.drag_stopped() {
                    std::mem::take(&mut self.in_progress_selection).map(Region::from)
                } else if response.dragged() && modifiers.shift {
                    self.in_progress_selection =
                        Some(self.region_to_range(Region::ToLocation(location)));
                    self.pending_scroll = Some(ScrollTarget::Cursor);
                    None
                } else if response.dragged() {
                    if response.drag_started() {
                        // capture drag origin on first frame so auto-scroll doesn't pull it
                        let drag_origin =
                            ctx.input(|i| i.pointer.press_origin()).unwrap_or_default();
                        self.in_progress_selection = Some(
                            self.region_to_range(Region::Location(Location::Pos(drag_origin))),
                        );
                    }
                    let offset = self.location_to_char_offset(location);
                    if let Some(sel) = &mut self.in_progress_selection {
                        sel.1 = offset;
                    }
                    self.pending_scroll = Some(ScrollTarget::Cursor);
                    None
                } else {
                    None
                };

                // iOS handles cursor placement via virtual-keyboard FFI
                if !cfg!(target_os = "ios") {
                    if let Some(region) = region_opt {
                        // requesting focus interrupts the input method, which on X11
                        // resets it (fcitx5 back to English); a composition the click
                        // leaves interrupts it anyway (see `ime_marked_range`)
                        if self.takes_focus && !ui.memory(|m| m.has_focus(id)) {
                            ui.memory_mut(|m| m.request_focus(id));
                        }
                        // a click that edits — on a cell its row lacks, or below
                        // a trailing table — is the next input pass's to make
                        if self.table_select_edits(region, &mut Vec::new()) {
                            self.event.internal_events.push(Event::Select { region });
                            ui.ctx().request_repaint();
                        } else {
                            self.calc_operations(
                                ui.ctx(),
                                root,
                                Event::Select { region },
                                &mut ops,
                            );
                        }
                    }
                }
            }
        }

        self.renderer.buffer.queue(ops, self.renderer.now());
        let pointer_resp = self.renderer.buffer.update();
        if pointer_resp.text_updated || pointer_resp.selection_user_moved {
            self.cursor_last_interact = Some(ui.ctx().input(|i| i.time));
            self.caret_moved = true;
        }
        self.renderer.caret_moved |= pointer_resp.selection_user_moved;
        self.renderer
            .note_typing(pointer_resp.text_updated, pointer_resp.selection_user_moved);
        // Pointer only emits Select ops (no text change), so no re-parse
        // needed — but reveal must reflect the applied ops (and any
        // `entered_atom` a menu "Edit" set) in this frame's paint: iOS
        // queries geometry as soon as the change is reported.
        self.sync_reveal_selection(ui.ctx(), id, prior_entered_atom);

        self.renderer.in_progress_selection = self
            .in_progress_selection
            .map(|selection| self.renderer.snap_selection_into_table_cells(selection));

        // Reserved before block content so highlights sit behind text & markers.
        let diff_highlight_shape = ui.painter().add(egui::Shape::Noop);
        let comment_highlight_shape = ui.painter().add(egui::Shape::Noop);
        let remote_selection_shape = ui.painter().add(egui::Shape::Noop);
        let selection_shape = ui.painter().add(egui::Shape::Noop);

        PreRenderState {
            focused,
            diff_highlight_shape,
            comment_highlight_shape,
            selection_shape,
            remote_selection_shape,
        }
    }

    /// Per-frame teardown that runs after block rendering: cursor /
    /// selection / IME, touch handles, scroll-to-cursor consumption,
    /// focus lock, glyphon text-callback submission, draining of
    /// internal events.
    pub fn post_render(&mut self, ui: &mut Ui, rect: Rect, id: Id, pre: PreRenderState) {
        let focused = pre.focused;

        // Clip subsequent overlay paints (selection, cursor) to the editor rect
        // so they don't bleed over toolbars or sidebars. Restored before
        // returning so a caller passing its own `ui` (e.g. the chat composer)
        // isn't left with a narrowed clip that swallows its later paints.
        let entry_clip = ui.clip_rect();
        if !self.clip_to_host {
            ui.set_clip_rect(rect.intersect(entry_clip));
        }

        // cursor / selection — iOS draws natively. Text that can't be edited
        // can still be selected and copied: its selection shows, and it has
        // no caret.
        let readonly = self.renderer.readonly;
        if ui.ctx().os() != OperatingSystem::IOS {
            let selection = self
                .renderer
                .in_progress_selection
                .unwrap_or(self.renderer.buffer.current.selection);
            let theme = self.renderer.ctx.get_lb_theme();
            let color = theme.accent_bg();

            // Fill the reserved slot so the highlight paints behind the
            // markers (drawn during block render); the cursor stays on top.
            let sel_color = color.lerp_to_gamma(theme.neutral_bg(), 0.7);
            let mut rects = self.range_rects(selection);
            rects.extend(self.renderer.table_cell_rects_taken_whole(selection));
            let highlight = |rects: &mut dyn Iterator<Item = Rect>| {
                egui::Shape::Vec(
                    rects
                        .map(|r| egui::Shape::rect_filled(r, 2.0, sel_color))
                        .collect(),
                )
            };
            ui.painter()
                .set(pre.selection_shape, highlight(&mut rects.iter().copied()));
            for (slot, row) in std::mem::take(&mut self.renderer.table_header_slots) {
                let in_row = &mut rects.iter().copied().filter(|r| row.intersects(*r));
                ui.painter().set(slot, highlight(in_row));
            }

            let now = ui.ctx().input(|i| i.time);
            if self.in_progress_selection.is_some()
                || (focused && self.cursor_last_interact.is_none())
            {
                self.cursor_last_interact = Some(now);
            }
            // Use `theme.accent()` uniformly across Light and Dark modes (the
            // APCA-verified dim pole in Light, bright pole in Dark, and
            // `neutral_fg()` for monochrome `Black` / `White`), so the caret
            // stays readable on paper and matches inline code and links.
            let caret = caret_color(&theme);
            if focused && !readonly {
                let blink = now - self.cursor_last_interact.unwrap_or(now);
                self.show_offset(ui, selection.1, caret, blink);
                // egui-winit disallows the IME without this, discarding a
                // composition whose caret is off screen
                let cursor = self
                    .cursor_line(selection.1)
                    .map(|[t, b]| Rect::from_min_max(t, b));
                let cursor_rect = cursor.unwrap_or(rect);
                // a composition this frame's click left ends now, so the input
                // method lets go of it before the next key reaches it
                if self.renderer.ime_marked.is_some() && self.ime_marked_range().is_none() {
                    ui.ctx().request_repaint();
                }
                if !std::mem::take(&mut self.ime_reset) {
                    ui.output_mut(|o| {
                        o.ime = Some(egui::output::IMEOutput {
                            purpose: Default::default(),
                            rect,
                            cursor_rect,
                            should_interrupt_composition: false,
                        })
                    });
                }
            }
        }

        // Inline diff washes & left-gutter change rails (behind text) + strikethroughs (over text).
        let diff_over_text = self.paint_diff_overlays(ui, rect, pre.diff_highlight_shape);

        // Document comment span washes (behind text) + active 1.5px warm-amber underlines.
        let active_comment_underlines =
            self.paint_comment_spans(ui, rect, pre.comment_highlight_shape);

        // Remote collaborator selections, flagless carets, and C2 margin gutter avatars.
        self.paint_remote_peers(ui, rect, pre.remote_selection_shape);

        self.renderer.caret_moved = false;
        // FindMatch is consumed by the caller (it owns find state).
        if matches!(self.pending_scroll, Some(ScrollTarget::Cursor)) {
            self.pending_scroll = None;
            let before = self.scroll_area.stored_offset();
            self.scroll_to_cursor(rect);
            self.moved_after_paint |= self.scroll_area.stored_offset() != before;
        }

        // lock focus filter so arrow keys / tab / shift+enter keep reaching us
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        }

        // Submit the shaped editor text as one glyphon callback. The caller
        // draws any overlays (find-match highlights, etc.) and then calls
        // show_completions, which submits its own callback on a later layer.
        let text_areas = std::mem::take(&mut self.renderer.text_areas);
        if !text_areas.is_empty() {
            // The callback rect is `clip_rect`, not `max_rect`: this `ui` is
            // inside the editor's `ScrollArea + Frame`, and its `max_rect`
            // scrolls off-screen once the user passes one viewport-height.
            // `egui_wgpu` clamps the callback rect to the screen, and a
            // zero-area result silently drops the callback — no text paints.
            crate::paint_text(ui.painter(), ui.clip_rect(), text_areas);
        }

        for shape in std::mem::take(&mut self.renderer.over_text) {
            ui.painter().add(shape);
        }
        // strikethroughs and underlines painted on top of text
        for deco in std::mem::take(&mut self.renderer.deco_lines) {
            deco.paint(ui.painter());
        }
        for shape in diff_over_text {
            ui.painter().add(shape);
        }
        for shape in active_comment_underlines {
            ui.painter().add(shape);
        }
        // a scrolled block's rows fade out at an edge, rules and lines and all
        for (rect, left, right) in std::mem::take(&mut self.renderer.edge_fades) {
            crate::style::paint_fade(ui.painter(), rect, left, right, false);
        }
        for button in std::mem::take(&mut self.renderer.copy_buttons) {
            button.paint(ui);
        }

        // A reorder selects the dragged section; its handles would clutter
        // the floating card, so suppress them while a drag is in flight.
        let dragging_handle = self.in_progress_selection.is_some();
        let has_selection_handles = !self.renderer.buffer.current.selection.is_empty()
            || dragging_handle
            || self.insertion_handle_visible;
        if ui.ctx().os() == OperatingSystem::Android
            && has_selection_handles
            && self.in_progress_block_drag.is_none()
        {
            // Handles hang past the editor `rect`; draw under the entry clip so
            // a tight surface (the chat composer) doesn't clip them off.
            ui.set_clip_rect(entry_clip);
            self.show_selection_handles(ui);
        }

        // drain renderer's interactive-element events into the edit queue for next frame
        self.event
            .internal_events
            .append(&mut self.renderer.render_events);

        ui.set_clip_rect(entry_clip);
    }

    /// Height of one line of body text — the composer's single-line (starting)
    /// content height, before any vertical padding the caller wraps it in.
    pub fn row_height(&self) -> f32 {
        self.renderer.layout.row_height
    }

    /// Measure the rendered height at the given `width` without drawing.
    /// Chat composers call this between `handle_input` and `show` to size
    /// the composer bubble for this frame — otherwise the bubble tracks
    /// content a frame late. The parse is cheap (~µs); `height()` is
    /// memoized by `LayoutCache`, so the subsequent `show` re-uses the
    /// cached work.
    pub fn measure_height(&mut self, width: f32) -> f32 {
        self.renderer.set_width(width);
        let arena = Arena::new();
        let root = self.renderer.reparse(&arena);
        self.renderer.height(root)
    }

    /// Render active completion popups. Caller invokes this after the main
    /// text paint callback has been submitted, and outside any scroll-area
    /// clip — so popup text lands on a later glyphon layer and can extend
    /// past the editor's viewport (e.g. over a toolbar above the cursor).
    pub fn show_completions(&mut self, ui: &mut Ui) {
        if self.renderer.kind != Syntax::Markdown {
            return;
        }
        self.show_emoji_completions(ui);
        self.show_link_completions(ui);
        self.show_language_completions(ui);
        self.show_property_completions(ui);
    }

    /// Reset the buffer to empty state. Chat composers call this after
    /// capturing outgoing text in response to `handle_input` returning
    /// `true`.
    pub fn clear(&mut self) {
        self.set_text("");
    }

    /// Replace the buffer contents wholesale. The chat composer uses this to
    /// prefill for message editing.
    pub fn set_text(&mut self, text: &str) {
        self.renderer.buffer = Buffer::from(text);
        self.renderer.bump_text_seq();
        if self.renderer.ime_marked.take().is_some() {
            self.ime_reset = true;
        }
        self.ime_abandoned = None;
        self.deferred_input.clear();
        self.in_progress_selection = None;
        self.in_progress_handle = None;
        self.handle_drag_touch_offset = None;
        self.insertion_handle_visible = false;
        self.event.internal_events.clear();
        // A platform text system asks about the new text before the next
        // frame: its units come from bounds, and nothing may answer from the
        // old text's layout.
        let arena = Arena::new();
        self.renderer.reparse(&arena);
        self.renderer.fragments.clear();
    }

    /// Center-top of the first wrap line of the given range — where a
    /// context menu should anchor. Android uses this on tap-in-selection.
    pub fn context_menu_pos(
        &self, range: (Grapheme, Grapheme), visble_rect: egui::Rect,
    ) -> Option<Pos2> {
        let lines = self
            .renderer
            .bounds
            .wrap_lines
            .find_intersecting(range, false);
        let first_line = lines.iter().next()?;
        let last_line = lines.iter().next_back()?;

        let mut first_line = self.renderer.bounds.wrap_lines[first_line];
        if first_line.0 < range.start() {
            first_line.0 = range.start();
        }
        if first_line.1 > range.end() {
            first_line.1 = range.end();
        }

        let mut last_line = self.renderer.bounds.wrap_lines[last_line];
        if last_line.0 < range.start() {
            last_line.0 = range.start();
        }
        if last_line.1 > range.end() {
            last_line.1 = range.end();
        }

        let start_line = self.cursor_line(first_line.0)?;
        let end_line = self.cursor_line(last_line.1)?;

        let context_menu_approx_height = 65.0; // might be a bit falky if the user has a custom system font size in android, but good enough for now

        let anchor_y = if visble_rect.contains(start_line[1]) {
            start_line[1].y - SELECTION_HANDLE_HEIGHT
        } else {
            end_line[1].y + context_menu_approx_height + SELECTION_HANDLE_HEIGHT
        };

        Some(Pos2 { x: (start_line[1].x + end_line[1].x) / 2., y: anchor_y })
    }

    /// Hit-test a pointer click against currently highlighted comment spans
    /// without interfering with drag selection. Prefers the narrowest matching span.
    fn comment_thread_at_pos(&self, pos: Pos2) -> Option<lb_rs::Uuid> {
        let segs = &self.renderer.buffer.current.segs;
        let last = segs.last_cursor_position();
        let mut best: Option<(usize, lb_rs::Uuid)> = None;
        for span in &self.comment_spans {
            if span.range.start >= span.range.end {
                continue;
            }
            let start_g = segs
                .byte_to_char_floor(lb_rs::model::text::offset_types::Byte(span.range.start))
                .clamp(0.into(), last);
            let end_g = segs
                .byte_to_char_ceil(lb_rs::model::text::offset_types::Byte(span.range.end))
                .clamp(0.into(), last);
            if start_g >= end_g {
                continue;
            }
            if self.range_rects((start_g, end_g)).iter().any(|r| r.contains(pos)) {
                let len = span.range.end - span.range.start;
                if best.is_none_or(|(best_len, _)| len < best_len) {
                    best = Some((len, span.thread_id));
                }
            }
        }
        best.map(|(_, id)| id)
    }

    /// Paint open document comment spans behind text in a soft warm-amber wash,
    /// returning crisp `1.5px` warm-amber underline shapes for `active` spans.
    fn paint_comment_spans(
        &self, ui: &Ui, rect: Rect, comment_highlight_shape: egui::layers::ShapeIdx,
    ) -> Vec<egui::Shape> {
        if self.comment_spans.is_empty() || self.renderer.layout.compact_card {
            return Vec::new();
        }
        let segs = &self.renderer.buffer.current.segs;
        let last = segs.last_cursor_position();
        let theme = self.renderer.ctx.get_lb_theme();
        let dark = theme.dark();
        let amber = theme.fg().yellow;
        let rest_wash = amber.gamma_multiply(if dark { 0.16 } else { 0.22 });
        let active_wash = amber.gamma_multiply(if dark { 0.25 } else { 0.30 });
        let underline_stroke = egui::Stroke::new(1.5, amber);

        let mut washes: Vec<egui::Shape> = Vec::new();
        let mut underlines: Vec<egui::Shape> = Vec::new();

        for span in &self.comment_spans {
            if span.range.start >= span.range.end {
                continue;
            }
            let start_g = segs
                .byte_to_char_floor(lb_rs::model::text::offset_types::Byte(span.range.start))
                .clamp(0.into(), last);
            let end_g = segs
                .byte_to_char_ceil(lb_rs::model::text::offset_types::Byte(span.range.end))
                .clamp(0.into(), last);
            if start_g >= end_g {
                continue;
            }
            let fill = if span.active { active_wash } else { rest_wash };
            for r in self.range_rects((start_g, end_g)) {
                if r.bottom() < rect.top() || r.top() > rect.bottom() {
                    continue;
                }
                washes.push(egui::Shape::rect_filled(r, 2.0, fill));
                if span.active {
                    let y = r.bottom() - 0.75;
                    underlines.push(egui::Shape::line_segment(
                        [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                        underline_stroke,
                    ));
                }
            }
        }

        if !washes.is_empty() {
            ui.painter()
                .set(comment_highlight_shape, egui::Shape::Vec(washes));
        }
        underlines
    }

    /// Paint inline diff washes and left-gutter change rails behind prose,
    /// returning crisp strikethrough shapes for [`super::DiffSpanKind::Removed`]
    /// spans to paint cleanly over the glyphs.
    fn paint_diff_overlays(
        &self, ui: &Ui, rect: Rect, diff_highlight_shape: egui::layers::ShapeIdx,
    ) -> Vec<egui::Shape> {
        if (self.diff_spans.is_empty() && self.renderer.diff_lines.is_empty())
            || self.renderer.layout.compact_card
        {
            return Vec::new();
        }
        let segs = &self.renderer.buffer.current.segs;
        let last = segs.last_cursor_position();
        let theme = self.renderer.ctx.get_lb_theme();
        let dark = theme.dark();
        let green = theme.fg().green;
        let red = theme.fg().red;
        let accent = theme.accent();

        let add_wash = green.gamma_multiply(if dark { 0.22 } else { 0.18 });
        let rem_wash = red.gamma_multiply(if dark { 0.24 } else { 0.19 });
        let rem_strike = egui::Stroke::new(
            1.1,
            red.gamma_multiply(if dark { 0.78 } else { 0.68 }),
        );

        let mut behind: Vec<egui::Shape> = Vec::new();
        let mut over_text: Vec<egui::Shape> = Vec::new();

        // 1) Inline word/span washes + strikethrough on removed runs.
        for span in &self.diff_spans {
            if span.range.start >= span.range.end {
                continue;
            }
            let start_g = segs
                .byte_to_char_floor(lb_rs::model::text::offset_types::Byte(span.range.start))
                .clamp(0.into(), last);
            let end_g = segs
                .byte_to_char_ceil(lb_rs::model::text::offset_types::Byte(span.range.end))
                .clamp(0.into(), last);
            if start_g >= end_g {
                continue;
            }
            let raw_rects = self.range_rects((start_g, end_g));
            let merged = merge_visual_line_rects(&raw_rects);
            let fill = match span.kind {
                super::DiffSpanKind::Added => add_wash,
                super::DiffSpanKind::Removed => rem_wash,
            };
            for r in merged {
                if r.bottom() < rect.top() || r.top() > rect.bottom() {
                    continue;
                }
                let pill = r.expand2(egui::vec2(2.0, 1.0));
                behind.push(egui::Shape::rect_filled(pill, 3.0, fill));
                if span.kind == super::DiffSpanKind::Removed {
                    let y = r.center().y + 0.5;
                    over_text.push(egui::Shape::line_segment(
                        [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                        rem_strike,
                    ));
                }
            }
        }

        // 2) Left-gutter `2.5px` change rails for prose blocks (and full-row tints
        //    when rendering non-Markdown code/plain-text files in `View::Source`).
        if !self.renderer.diff_lines.is_empty() {
            let is_source_view = self.renderer.view == super::View::Source;
            let content_left = self.content_left_x.unwrap_or(rect.left() + 24.0);
            let col_w = self.renderer.width;
            let rail_x = (content_left - 12.0).max(rect.left() + 3.0);
            let merge_gap =
                self.renderer.layout.row_spacing + self.renderer.layout.block_spacing * 0.75;

            let mut active_rail: Option<(super::DiffRailKind, f32, f32)> = None;
            let flush_rail =
                |rail: &mut Option<(super::DiffRailKind, f32, f32)>, out: &mut Vec<egui::Shape>| {
                    if let Some((kind, top, bot)) = rail.take() {
                        if bot > top {
                            let col = match kind {
                                super::DiffRailKind::Added => green,
                                super::DiffRailKind::Removed => red,
                                super::DiffRailKind::Modified => accent,
                            };
                            let bar = Rect::from_min_max(
                                Pos2::new(rail_x, top),
                                Pos2::new(rail_x + 2.5, bot),
                            );
                            out.push(egui::Shape::rect_filled(bar, 1.25, col));
                        }
                    }
                };

            for (&line_idx, ov) in &self.renderer.diff_lines {
                // Fenced code lines in Rendered Markdown view are painted inside
                // `show_code_rows` flush with the code block border.
                if ov.is_code_line && !is_source_view {
                    flush_rail(&mut active_rail, &mut behind);
                    continue;
                }
                let Some(&line_range) = self.renderer.bounds.source_lines.get(line_idx) else {
                    continue;
                };
                let rects = self.range_rects(line_range);
                let mut min_top = f32::INFINITY;
                let mut max_bot = f32::NEG_INFINITY;
                for r in rects {
                    if r.bottom() < rect.top() || r.top() > rect.bottom() {
                        continue;
                    }
                    min_top = min_top.min(r.top());
                    max_bot = max_bot.max(r.bottom());
                }
                if !min_top.is_finite() || !max_bot.is_finite() {
                    flush_rail(&mut active_rail, &mut behind);
                    continue;
                }

                if is_source_view && ov.is_code_line {
                    let wash = match ov.kind {
                        super::DiffRailKind::Added => green.gamma_multiply(if dark { 0.16 } else { 0.14 }),
                        super::DiffRailKind::Removed => red.gamma_multiply(if dark { 0.18 } else { 0.15 }),
                        super::DiffRailKind::Modified => accent.gamma_multiply(if dark { 0.14 } else { 0.12 }),
                    };
                    let half_sp = self.renderer.layout.row_spacing * 0.5;
                    let row_band = Rect::from_min_max(
                        Pos2::new(content_left - 4.0, min_top - half_sp),
                        Pos2::new(content_left + col_w + 4.0, max_bot + half_sp),
                    );
                    behind.push(egui::Shape::rect_filled(row_band, 2.0, wash));
                }

                if let Some((prev_kind, _, prev_bot)) = &mut active_rail {
                    if *prev_kind == ov.kind && min_top <= *prev_bot + merge_gap {
                        *prev_bot = prev_bot.max(max_bot);
                        continue;
                    }
                }
                flush_rail(&mut active_rail, &mut behind);
                active_rail = Some((ov.kind, min_top, max_bot));
            }
            flush_rail(&mut active_rail, &mut behind);
        }

        if !behind.is_empty() {
            ui.painter()
                .set(diff_highlight_shape, egui::Shape::Vec(behind));
        }
        over_text
    }

    /// Paint remote collaborator selection washes, clean flagless `1.8px` vertical carets,
    /// and `C2` Notion-style `16pt` (`r = 8.0pt`) live-ring margin gutter avatars.
    fn paint_remote_peers(
        &self, ui: &mut Ui, rect: Rect, remote_selection_shape: egui::layers::ShapeIdx,
    ) {
        if self.remote_peers.is_empty() || self.renderer.layout.compact_card {
            return;
        }

        let max_pos = self.renderer.buffer.current.segs.last_cursor_position().0;
        let theme = self.renderer.ctx.get_lb_theme();
        let ground = theme.neutral_bg();
        let mut sel_shapes: Vec<egui::Shape> = Vec::new();
        let mut gutter_groups: std::collections::BTreeMap<i32, Vec<(f32, &super::RemotePeerCursor, egui::Color32)>> =
            std::collections::BTreeMap::new();

        for peer in &self.remote_peers {
            let offset_g = Grapheme(peer.offset.min(max_pos));
            let pal = crate::theme::palette_v2::username_color(&peer.username);
            let peer_color = theme.fg().get_color(pal);

            // Optional selection wash painted behind text via the reserved pre-render slot.
            if let Some(end) = peer.selection_end {
                let end_g = Grapheme(end.min(max_pos));
                if end_g != offset_g {
                    let sel = if offset_g <= end_g { (offset_g, end_g) } else { (end_g, offset_g) };
                    let wash = peer_color.gamma_multiply(0.18);
                    for r in self.range_rects(sel) {
                        sel_shapes.push(egui::Shape::rect_filled(r, 2.0, wash));
                    }
                }
            }

            if self.renderer.caret_scrolled_out(offset_g) {
                continue;
            }
            let Some([top, bot]) = self.cursor_line(offset_g) else {
                continue;
            };
            if bot.y < rect.top() || top.y > rect.bottom() {
                continue;
            }

            // Clean flagless 1.8px vertical caret (no floating name flags covering prose).
            let caret_col = if peer.editing { peer_color } else { peer_color.gamma_multiply(0.72) };
            ui.painter().vline(
                top.x,
                egui::Rangef::new(top.y, bot.y),
                egui::Stroke::new(1.8, caret_col),
            );

            let line_cy = (top.y + bot.y) * 0.5;
            let bucket = (line_cy / 6.0).round() as i32;
            gutter_groups
                .entry(bucket)
                .or_default()
                .push((line_cy, peer, peer_color));
        }

        if !sel_shapes.is_empty() {
            ui.painter()
                .set(remote_selection_shape, egui::Shape::Vec(sel_shapes));
        }

        if gutter_groups.is_empty() {
            return;
        }

        // Paint C2 16pt (r = 8.0pt) live-ring avatars in the left margin gutter, clamped inside
        // the viewport clip so they never clip off narrow windows.
        let r = 8.0_f32;
        let content_left = self.content_left_x.unwrap_or(rect.left() + 28.0);
        let min_cx = rect.left() + r + 3.0;
        let max_cx = (content_left - r - 6.0).max(min_cx);
        let base_cx = (content_left - 22.0).clamp(min_cx, max_cx);
        let overlap_step = 11.0_f32;

        for (_bucket, peers) in gutter_groups {
            let count = peers.len().min(3);
            let group_span = overlap_step * count.saturating_sub(1) as f32;
            let start_cx = (base_cx - group_span).max(min_cx);

            for (idx, (cy, peer, peer_color)) in peers.iter().take(3).enumerate() {
                let cx = (start_cx + idx as f32 * overlap_step).min(max_cx);
                let center = Pos2::new(cx, *cy);

                // Ground cutout halo + tinted interior + crisp live ring.
                ui.painter().circle_filled(center, r + 1.5, ground);
                let fill = peer_color.lerp_to_gamma(ground, if theme.dark() { 0.70 } else { 0.82 });
                ui.painter().circle_filled(center, r, fill);
                let ring_col =
                    if peer.editing { *peer_color } else { peer_color.gamma_multiply(0.68) };
                ui.painter()
                    .circle_stroke(center, r, egui::Stroke::new(1.5, ring_col));

                let initial: String = peer
                    .username
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                ui.painter().text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    &initial,
                    egui::FontId::proportional(r * 1.1),
                    *peer_color,
                );

                let hit = Rect::from_center_size(center, egui::vec2(r * 2.0 + 4.0, r * 2.0 + 4.0));
                let status = if peer.editing { "Editing" } else { "Viewing" };
                let resp = ui.interact(
                    hit,
                    ui.scope_id().with(("remote_peer_gutter", &peer.username, idx)),
                    Sense::hover(),
                );
                let tip_label = format!("{} · {status}", peer.username);
                crate::style::tip_card_beside_left(
                    ui.ctx(),
                    &resp,
                    hit,
                    220.0,
                    crate::style::TIP_MARGIN,
                    |ui| {
                        let t = ui.ctx().get_lb_theme();
                        ui.label(
                            crate::style::TypeRole::Body
                                .rich(&tip_label)
                                .color(t.neutral_fg()),
                        );
                    },
                );
            }
        }
    }
}

/// Caret color for the Markdown editor: matches `theme.accent()` across both
/// Light and Dark modes (the readable dim pole in Light, bright pole in Dark,
/// and `neutral_fg()` for monochrome `Black` / `White`), staying visually
/// unified with inline code and links.
pub(crate) fn caret_color(theme: &crate::theme::palette_v2::Theme) -> egui::Color32 {
    theme.accent()
}

/// Keys an IME takes while it composes; shortcuts pass.
fn ime_owns(event: &egui::Event) -> bool {
    let egui::Event::Key { key, repeat, modifiers, .. } = event else { return false };
    let edits = matches!(
        key,
        Key::Backspace
            | Key::Delete
            | Key::Enter
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::ArrowLeft
            | Key::ArrowRight
    );
    !modifiers.command && !modifiers.ctrl && (*repeat || edits)
}

/// Coalesce adjacent fragment rects that sit on the same visual line so inline
/// diff spans covering mixed styles (e.g. text + inline `code` chip + bold)
/// draw as one smooth continuous highlight pill instead of fragmented boxes.
fn merge_visual_line_rects(rects: &[Rect]) -> Vec<Rect> {
    if rects.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<Rect> = rects.to_vec();
    sorted.sort_by(|a, b| {
        let same_row = (a.center().y - b.center().y).abs() <= a.height().min(b.height()) * 0.5 + 2.0;
        if same_row {
            a.min.x.total_cmp(&b.min.x)
        } else {
            a.min.y.total_cmp(&b.min.y)
        }
    });

    let mut merged: Vec<Rect> = Vec::with_capacity(sorted.len());
    for r in sorted {
        if let Some(last) = merged.last_mut() {
            let vertical_overlap = (last.bottom().min(r.bottom()) - last.top().max(r.top()))
                >= last.height().min(r.height()) * 0.35;
            let horiz_close = r.left() <= last.right() + 6.0 && r.right() >= last.left() - 6.0;
            if vertical_overlap && horiz_close {
                *last = last.union(r);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab::markdown_editor::tests::harness::TestEditor;
    use crate::theme::palette_v2::{MIN_TEXT_LC, Mode, Palette, Theme, apca};

    #[test]
    fn inline_code_and_caret_reflect_folder_accent_in_light_and_dark_modes() {
        let mut ws = TestEditor::new("Check `inline_code` here.\n");
        let ctx = ws.editor.edit.renderer.ctx.clone();

        for (mode, mode_name) in [(Mode::Light, "Light"), (Mode::Dark, "Dark")] {
            for hue in [Palette::Red, Palette::Cyan] {
                let theme = Theme::default(mode).with_accent(hue);
                ctx.set_lb_theme(theme);

                let arena = Arena::new();
                let root = ws.editor.edit.renderer.reparse(&arena);
                let para = root.first_child().expect("paragraph node");

                let code_fmt = ws.editor.edit.renderer.text_format_code(para);
                let caret = caret_color(&ctx.get_lb_theme());
                let expected = theme.accent();

                assert_eq!(
                    code_fmt.color, expected,
                    "inline code color mismatch for {mode_name}/{hue:?}"
                );
                assert_eq!(caret, expected, "caret color mismatch for {mode_name}/{hue:?}");
                assert_eq!(
                    code_fmt.color, caret,
                    "inline code and caret must share accent for {mode_name}/{hue:?}"
                );

                let bg = theme.neutral_bg();
                let lc = apca(caret, bg);
                assert!(
                    lc >= MIN_TEXT_LC,
                    "accent {hue:?} in {mode_name} mode must meet APCA readability on page bg (got Lc={lc:.1}, need >= {MIN_TEXT_LC})"
                );

                if mode == Mode::Light {
                    // Light mode must use the readable `dim` pole, never the washed-out `bright` pole.
                    assert_eq!(caret, theme.dim.get_color(hue));
                    assert_ne!(caret, theme.bright.get_color(hue));
                    assert!(
                        lc > apca(theme.bright.get_color(hue), bg),
                        "light caret must have higher contrast than bright pole for {hue:?}"
                    );
                } else {
                    assert_eq!(caret, theme.bright.get_color(hue));
                }
            }
        }
    }

    #[test]
    fn live_folder_accent_change_updates_inline_code_and_caret_immediately() {
        let mut ws = TestEditor::new("Some `code` and [link](https://example.com)\n");
        let ctx = ws.editor.edit.renderer.ctx.clone();

        let render_with_hue = |ws: &mut TestEditor, mode: Mode, hue: Palette| -> (egui::Color32, egui::Color32) {
            let theme = Theme::default(mode).with_accent(hue);
            ctx.set_lb_theme(theme);
            let arena = Arena::new();
            let root = ws.editor.edit.renderer.reparse(&arena);
            let para = root.first_child().expect("paragraph");
            (ws.editor.edit.renderer.text_format_code(para).color, caret_color(&ctx.get_lb_theme()))
        };

        let (code_blue, caret_blue) = render_with_hue(&mut ws, Mode::Light, Palette::Blue);
        let (code_red, caret_red) = render_with_hue(&mut ws, Mode::Light, Palette::Red);
        let (code_cyan, caret_cyan) = render_with_hue(&mut ws, Mode::Light, Palette::Cyan);

        assert_eq!(code_blue, caret_blue);
        assert_eq!(code_red, caret_red);
        assert_eq!(code_cyan, caret_cyan);
        assert_ne!(code_blue, code_red);
        assert_ne!(code_red, code_cyan);
    }
}
