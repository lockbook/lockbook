//! Find & replace widget for the markdown editor.
//!
//! Key challenges that complicate this implementation:
//!
//! - **Decoupled from cursor**: Find highlights and navigates matches without
//!   moving the document selection. This required a parallel reveal system
//!   (`reveal_ranges()` in `inline/mod.rs`) so that the current match triggers
//!   syntax reveal just like the cursor does, plus fold reveal (a cursor in
//!   folded contents instead unfolds for real).
//!
//! - **Galley culling**: The editor only renders blocks that are visible or
//!   overlap the selection. To scroll to an off-screen match, we extended
//!   `galley_required_ranges()` to also include the current match, ensuring its
//!   galley exists before `scroll_to_rect` runs.
//!
//! - **Event ownership**: `lb_ui::controls::text_input` handles keyboard, text,
//!   IME, and clipboard events in Phase 1 (`handle_input`) before layout and
//!   paint, and `Find` drains handled events from egui's queue so `MdEdit`
//!   never sees keys typed into Find/Replace.
//!
//! - **Layout cache invalidation**: The current find match affects node reveal
//!   state and thus cached heights. The caller snapshots
//!   [`Find::current_match_range`] before and after `show` and invalidates the
//!   layout cache when it changes — mirroring how the cursor selection is
//!   handled.

use egui::{
    Align, Color32, EventFilter, Frame, Id, Key, Layout, Margin, Modifiers, Sense, Stroke, Ui,
    pos2, vec2,
};
use lb_rs::model::text::buffer::Buffer;
use lb_rs::model::text::offset_types::{Byte, Grapheme, RangeExt as _};
use lb_ui::controls::text_input;
use lb_ui::core::{FrameInput, MeasureCtx, PaintCtx, earliest_time};

use crate::style::chrome::control_line_height;
use crate::style::{
    CHROME_BAND_GLYPH, Space, ThemeExt, TypeRole, claim, color_system, control_height,
    drain_text_input_events, origin, phosphor, place_at, schedule_valid_until, sense_click,
    tip_text,
};
use crate::tab::ExtendedOutput as _;
use crate::widgets::GlyphonLabel;

use super::super::input::{Event, Region};

pub struct Find {
    pub id: egui::Id,
    replace_id: egui::Id,
    pub term: Option<String>,
    pub replace_term: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    select_all_on_focus: bool,
    pub open_requested: bool,
    was_focused: bool,
    /// Whether a field held focus last frame. `begin_pass` clears live focus on
    /// Esc before `show` runs, so the Esc-to-close check reads this (#4646).
    prev_focused: bool,
    /// All match ranges in the document for the current search term.
    pub matches: Vec<(Grapheme, Grapheme)>,
    /// deps: `(text_seq, term, case_sensitive, whole_word, regex)`
    matches_deps: (u64, Option<String>, bool, bool, bool),
    /// Index into `matches` for the currently focused match, if any.
    pub current_match: Option<usize>,
    find_input: text_input::State,
    find_layout: Option<text_input::Layout>,
    replace_input: text_input::State,
    replace_layout: Option<text_input::Layout>,
}

impl Default for Find {
    fn default() -> Self {
        Self {
            id: Id::unique("find"),
            replace_id: Id::unique("find_replace"),
            term: None,
            replace_term: String::new(),
            case_sensitive: false,
            whole_word: false,
            regex: false,
            select_all_on_focus: false,
            open_requested: false,
            was_focused: false,
            prev_focused: false,
            matches: Vec::new(),
            matches_deps: (0, None, false, false, false),
            current_match: None,
            find_input: text_input::State::new(),
            find_layout: None,
            replace_input: text_input::State::new(),
            replace_layout: None,
        }
    }
}

/// Effects the caller must apply after a [`Find::show`] pass.
///
/// Match-driven layout-cache invalidation is *not* represented here — the
/// caller snapshots [`Find::current_match_range`] before and after `show` and
/// diffs it itself, the same way cursor-selection reveal invalidation is
/// handled elsewhere.
#[derive(Default)]
pub struct FindOutput {
    /// Buffer events the caller should push onto the editor's event queue
    /// (always `Event::Replace` for find-driven replacement).
    pub events: Vec<Event>,
    /// Caller should scroll to the current match on the next frame. Set when
    /// the user initiated navigation (term entry, Enter, chevrons).
    pub scroll_to_match: bool,
    /// Find was closed this frame.
    pub closed: bool,
}

impl Find {
    /// Range of the currently focused match, if any. Caller snapshots this
    /// before and after [`Find::show`] to detect reveal-state changes.
    /// The find or replace field has keyboard focus: typed text is its.
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(self.id) || m.has_focus(self.replace_id))
    }

    pub fn current_match_range(&self) -> Option<(Grapheme, Grapheme)> {
        self.current_match
            .and_then(|idx| self.matches.get(idx).copied())
    }

    /// Render the find widget and advance its state. All term/match/navigation
    /// transitions happen inside this call; [`FindOutput`] carries only the
    /// effects the caller must apply (buffer events, scroll hint, close).
    pub fn show(
        &mut self, buffer: &Buffer, text_seq: u64, keyboard_shown: bool, ui: &mut Ui,
    ) -> FindOutput {
        let mut output = FindOutput::default();

        if self.term.is_none()
            && (self.find_input.focused
                || self.replace_input.focused
                || self.find_layout.is_some()
                || self.replace_layout.is_some())
        {
            self.blur_inputs(ui.ctx());
        }

        // Consume Esc before the text fields do (they only surrender their own
        // focus), or the widget never closes (#4646).
        let field_focused = self.prev_focused
            || ui.memory(|m| m.has_focus(self.id) || m.has_focus(self.replace_id));
        if self.term.is_some()
            && field_focused
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.close_to_match(&mut output, ui.ctx());
            ui.ctx().request_repaint();
            return output;
        }

        let open = std::mem::take(&mut self.open_requested)
            || ui.input(|i| i.key_pressed(Key::F) && i.modifiers.command && !i.modifiers.shift);
        if open {
            let now = ui.input(|i| i.time);
            if self.term.is_none() {
                let term = String::from(&buffer[buffer.current.selection]);
                self.find_input.set_text(term.clone());
                self.find_input.focus(now);
                if !term.is_empty() {
                    self.find_input.select_all();
                }
                self.replace_input.blur();
                self.term = Some(term);
                self.select_all_on_focus = true;
                ui.memory_mut(|m| m.request_focus(self.id));
                ui.ctx().set_virtual_keyboard_shown(true);
                self.refresh_matches(buffer, text_seq, buffer.current.selection.start());
                output.scroll_to_match = !self.matches.is_empty();
                return output;
            }

            // Cmd+F on an open widget re-focuses and reselects the search
            // field, adopting any fresh editor selection as the term.
            let selected = String::from(&buffer[buffer.current.selection]);
            if !selected.is_empty() {
                *self.term.as_mut().unwrap() = selected.clone();
                self.find_input.set_text(selected);
                let anchor = self
                    .current_match_range()
                    .map(|m| m.start())
                    .unwrap_or(buffer.current.selection.start());
                self.refresh_matches(buffer, text_seq, anchor);
                output.scroll_to_match = !self.matches.is_empty();
            }
            self.select_all_on_focus = true;
            self.find_input.focus(now);
            if !self.find_input.text.is_empty() {
                self.find_input.select_all();
            }
            self.replace_input.blur();
            ui.memory_mut(|m| m.request_focus(self.id));
        }

        if self.term.is_some() {
            let t = ui.ctx().get_lb_theme();
            Frame::new()
                .fill(t.neutral_bg())
                .stroke(Stroke::NONE)
                .inner_margin(Margin::symmetric(Space::Sm.pts() as i8, Space::Xs.pts() as i8))
                .show(ui, |ui| self.show_inner(buffer, text_seq, ui, &mut output));
        }

        let now = ui.input(|i| i.time);
        let focus_filter =
            EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
        let find_focused = ui.memory(|m| m.has_focus(self.id));
        let replace_focused = ui.memory(|m| m.has_focus(self.replace_id));
        let focused = find_focused || replace_focused;
        self.prev_focused = focused;
        // The keyboard going down under a focused field (Done on a phone)
        // ends find, as Escape does.
        if focused && self.was_focused && !keyboard_shown && self.term.is_some() {
            self.was_focused = false;
            self.close_to_match(&mut output, ui.ctx());
            ui.ctx().request_repaint();
            return output;
        }
        if focused && !self.was_focused {
            ui.ctx().set_virtual_keyboard_shown(true);
        }
        // reset when keyboard is dismissed so re-tapping requests it again
        self.was_focused = focused && keyboard_shown;
        if find_focused {
            ui.memory_mut(|m| m.set_focus_lock_filter(self.id, focus_filter));
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
                self.find_input.blur();
                self.replace_input.focus(now);
                ui.memory_mut(|m| m.request_focus(self.replace_id));
            }
        }
        if replace_focused {
            ui.memory_mut(|m| m.set_focus_lock_filter(self.replace_id, focus_filter));
            if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Tab)) {
                self.replace_input.blur();
                self.find_input.focus(now);
                ui.memory_mut(|m| m.request_focus(self.id));
            }
        }

        output
    }

    fn show_inner(&mut self, buffer: &Buffer, text_seq: u64, ui: &mut Ui, output: &mut FindOutput) {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            if self.term.is_none() {
                return;
            }

            // don't render if there's not enough space
            if ui.available_width() < 100. {
                return;
            }

            let ctx = ui.ctx().clone();
            let t = ctx.get_lb_theme();
            let cs = color_system(&ctx);
            let now = ui.input(|i| i.time);
            let gap = Space::Xs.pts();
            let rtl = Layout::right_to_left(Align::Center);
            let icon_spacing = egui::vec2(gap, 0.0);

            // Sync external mutations (e.g. Cmd+F or tests writing `find.term`).
            if let Some(term) = &self.term {
                if self.find_input.text != *term {
                    self.find_input.set_text(term.clone());
                }
            }
            if self.replace_input.text != self.replace_term {
                self.replace_input.set_text(self.replace_term.clone());
            }

            // Sync focus from egui memory before Phase 1 input handling.
            let egui_find_focused = ui.memory(|m| m.has_focus(self.id));
            let egui_replace_focused = ui.memory(|m| m.has_focus(self.replace_id));
            if egui_find_focused && !self.find_input.focused {
                self.find_input.focus(now);
            } else if !egui_find_focused && self.find_input.focused {
                self.find_input.blur();
            }
            if egui_replace_focused && !self.replace_input.focused {
                self.replace_input.focus(now);
            } else if !egui_replace_focused && self.replace_input.focused {
                self.replace_input.blur();
            }

            let select_all = self.select_all_on_focus;
            if self.select_all_on_focus && self.find_input.focused {
                if !self.find_input.text.is_empty() {
                    self.find_input.select_all();
                }
                self.select_all_on_focus = false;
            }

            // Phase 1: process input before layout so Enter is captured and
            // typed events are drained before `MdEdit` sees them.
            let find_props = text_input::Props::new("Search")
                .compact(true)
                .select_all_on_focus(select_all);
            let replace_props = text_input::Props::new("Replace").compact(true);

            let frame_input = FrameInput::from_egui(&ctx, ctx.content_rect().size(), false);
            let find_shift = frame_input
                .keys
                .iter()
                .any(|k| k.key == Key::Enter && k.modifiers.shift);
            let was_any_focused = self.find_input.focused || self.replace_input.focused;

            let find_out = text_input::handle_input(
                &mut self.find_input,
                &find_props,
                self.find_layout.as_ref(),
                &frame_input,
            );
            let replace_out = text_input::handle_input(
                &mut self.replace_input,
                &replace_props,
                self.replace_layout.as_ref(),
                &frame_input,
            );

            let mut effects = find_out.effects;
            effects.merge(replace_out.effects);
            effects.apply_to_egui(&ctx);
            if effects.needs_repaint {
                ctx.request_repaint();
            }

            // Sync focus back to egui memory so `Find::focused(&ctx)` and
            // `workspace.chrome_text_focused()` reflect pointer focus immediately.
            if self.find_input.focused {
                ui.memory_mut(|m| m.request_focus(self.id));
            } else if ui.memory(|m| m.has_focus(self.id)) {
                ui.memory_mut(|m| m.surrender_focus(self.id));
            }
            if self.replace_input.focused {
                ui.memory_mut(|m| m.request_focus(self.replace_id));
            } else if ui.memory(|m| m.has_focus(self.replace_id)) {
                ui.memory_mut(|m| m.surrender_focus(self.replace_id));
            }

            // Tab moves find ↔ replace; don't let a non-empty field claim it.
            if was_any_focused || find_out.consumed_keyboard || replace_out.consumed_keyboard {
                drain_text_input_events(ui, false);
            }

            let mut term_changed = find_out.changed;
            if let Some(term) = &mut self.term {
                if *term != self.find_input.text {
                    *term = self.find_input.text.clone();
                    term_changed = true;
                }
            }
            if self.replace_term != self.replace_input.text {
                self.replace_term = self.replace_input.text.clone();
            }

            if term_changed {
                let anchor = self
                    .current_match_range()
                    .map(|m| m.start())
                    .unwrap_or(buffer.current.selection.start());
                self.refresh_matches(buffer, text_seq, anchor);
                if !self.matches.is_empty() {
                    output.scroll_to_match = true;
                }
                term_changed = false;
            }

            let mut navigate: Option<bool> = None;
            let mut replace_one = false;
            let mut replace_all = false;
            let mut closed = false;

            if find_out.submitted {
                navigate = Some(!find_shift);
            }
            if replace_out.submitted {
                replace_one = true;
            }

            // Measured rows the same height as the field so icons share its
            // vertical center (don't let leftover editor height steal Align::Center).
            let row_w = ui.available_width();
            let row_h = control_height().max(text_input::HEIGHT_COMPACT);

            // search row: RTL — draw buttons first, then match count, input fills remainder
            let mut replace_field_w = 0f32;
            let search_row = egui::Rect::from_min_size(origin(ui), vec2(row_w, row_h));
            let m = MeasureCtx::new(&ctx, now);
            let mut valid_until = None;
            place_at(ui, search_row, rtl, |ui| {
                ui.spacing_mut().item_spacing = icon_spacing;

                if find_icon(ui, &t, phosphor::X, true, "Close") {
                    closed = true;
                }
                if find_regex_icon(ui, &t, self.regex) {
                    self.regex = !self.regex;
                    term_changed = true;
                }
                for (ic, tip, flag) in [
                    (phosphor::TEXT_T, "Whole Word", &mut self.whole_word),
                    (phosphor::TEXT_AA, "Match Case", &mut self.case_sensitive),
                ] {
                    if find_icon(ui, &t, ic, *flag, tip) {
                        *flag = !*flag;
                        term_changed = true;
                    }
                }

                replace_field_w = ui.available_width();

                let count_label = match self.current_match {
                    Some(idx) => format!("{} / {}", idx + 1, self.matches.len()),
                    None if !self.find_input.text.is_empty() => "No results".into(),
                    _ => String::new(),
                };
                if !count_label.is_empty() {
                    find_count(ui, &t, &count_label);
                }

                let find_w = ui.available_width().max(48.0);
                let (slot, _) = ui.allocate_exact_size(vec2(find_w, row_h), Sense::hover());
                let field_origin =
                    pos2(slot.left(), slot.center().y - find_props.field_height() * 0.5);
                let lay =
                    text_input::layout(&self.find_input, &find_props, field_origin, find_w, &m);
                ui.interact(lay.field_rect, self.id, Sense::click_and_drag());
                let mut p = PaintCtx::new(ui.painter().clone(), now);
                text_input::paint(&self.find_input, &find_props, &lay, &cs, &mut p);
                if let Some(ime) = text_input::ime_output(&self.find_input, &find_props, &lay) {
                    ctx.output_mut(|o| o.ime = Some(ime));
                    text_input::publish_ime_snapshot(&ctx, &self.find_input, &find_props);
                }
                valid_until = earliest_time(valid_until, p.valid_until);
                self.find_layout = Some(lay);
            });
            claim(ui, search_row);

            ui.add_space(gap);

            // replace row: LTR — input at same column width as search+count, then buttons
            let replace_row = egui::Rect::from_min_size(origin(ui), vec2(row_w, row_h));
            place_at(ui, replace_row, Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing = icon_spacing;

                let rep_w = replace_field_w.max(48.0);
                let (slot, _) = ui.allocate_exact_size(vec2(rep_w, row_h), Sense::hover());
                let field_origin =
                    pos2(slot.left(), slot.center().y - replace_props.field_height() * 0.5);
                let lay = text_input::layout(
                    &self.replace_input,
                    &replace_props,
                    field_origin,
                    rep_w,
                    &m,
                );
                ui.interact(lay.field_rect, self.replace_id, Sense::click_and_drag());
                let mut p = PaintCtx::new(ui.painter().clone(), now);
                text_input::paint(&self.replace_input, &replace_props, &lay, &cs, &mut p);
                if let Some(ime) = text_input::ime_output(&self.replace_input, &replace_props, &lay)
                {
                    ctx.output_mut(|o| o.ime = Some(ime));
                    text_input::publish_ime_snapshot(&ctx, &self.replace_input, &replace_props);
                }
                valid_until = earliest_time(valid_until, p.valid_until);
                self.replace_layout = Some(lay);

                if find_icon(ui, &t, phosphor::REPEAT, true, "Replace") {
                    replace_one = true;
                }
                if find_icon(ui, &t, phosphor::SWAP, true, "Replace All") {
                    replace_all = true;
                }
                if find_icon(ui, &t, phosphor::CARET_UP, true, "Previous") {
                    navigate = Some(false);
                }
                if find_icon(ui, &t, phosphor::CARET_DOWN, true, "Next") {
                    navigate = Some(true);
                }
            });
            claim(ui, replace_row);

            schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), valid_until));

            // apply state transitions
            if term_changed {
                let anchor = self
                    .current_match_range()
                    .map(|m| m.start())
                    .unwrap_or(buffer.current.selection.start());
                self.refresh_matches(buffer, text_seq, anchor);
                if !self.matches.is_empty() {
                    output.scroll_to_match = true;
                }
            }
            if let Some(forward) = navigate {
                if self.navigate(forward, buffer.current.selection.1) {
                    output.scroll_to_match = true;
                }
            }
            if replace_one {
                if let Some(range) = self.current_match_range() {
                    output.events.push(Event::Replace {
                        region: Region::from(range),
                        text: self.replace_term.clone(),
                        advance_cursor: false,
                    });
                }
            }
            if replace_all {
                for &range in self.matches.iter().rev() {
                    output.events.push(Event::Replace {
                        region: Region::from(range),
                        text: self.replace_term.clone(),
                        advance_cursor: false,
                    });
                }
            }
            if closed {
                self.close_to_match(output, &ctx);
                ctx.request_repaint();
            }
        });
    }

    fn blur_inputs(&mut self, ctx: &egui::Context) {
        self.find_input.blur();
        self.replace_input.blur();
        self.find_layout = None;
        self.replace_layout = None;
        self.prev_focused = false;
        ctx.memory_mut(|m| {
            m.surrender_focus(self.id);
            m.surrender_focus(self.replace_id);
        });
    }

    /// Close the widget, seeding the editor selection from the current match so
    /// the user resumes editing where they searched (#4646).
    fn close_to_match(&mut self, output: &mut FindOutput, ctx: &egui::Context) {
        if let Some(range) = self.current_match_range() {
            output
                .events
                .push(Event::Select { region: Region::from(range) });
        }
        self.close_state(ctx);
        output.closed = true;
    }

    /// Recompute `matches` for the current term, positioning `current_match`
    /// at the first match at or after `anchor`.
    fn refresh_matches(&mut self, buffer: &Buffer, text_seq: u64, anchor: Grapheme) {
        self.ensure_matches(buffer, text_seq);
        if !self.matches.is_empty() {
            let idx = self.matches.iter().position(|m| m.0 >= anchor).unwrap_or(0);
            self.current_match = Some(idx);
        }
    }

    fn close_state(&mut self, ctx: &egui::Context) {
        self.term = None;
        self.matches.clear();
        self.current_match = None;
        self.blur_inputs(ctx);
    }

    /// Recompute `matches` if any input (buffer text, term, search flags)
    /// has advanced since last compute.
    pub fn ensure_matches(&mut self, buffer: &Buffer, text_seq: u64) {
        let deps = (text_seq, self.term.clone(), self.case_sensitive, self.whole_word, self.regex);
        if deps == self.matches_deps {
            return;
        }
        self.matches = match &self.term {
            Some(term) => self.find_all(buffer, term),
            None => Vec::new(),
        };
        if self.matches.is_empty() {
            self.current_match = None;
        } else if let Some(idx) = self.current_match {
            if idx >= self.matches.len() {
                self.current_match = Some(self.matches.len() - 1);
            }
        }
        self.matches_deps = deps;
    }

    /// Compute all match ranges in the document for the given search term.
    pub fn find_all(&self, buffer: &Buffer, term: &str) -> Vec<(Grapheme, Grapheme)> {
        if term.is_empty() {
            return Vec::new();
        }
        let text = &buffer.current.text;
        let segs = &buffer.current.segs;

        if self.regex {
            return self.find_all_regex(buffer, term);
        }

        let (search_text, search_term) = if self.case_sensitive {
            (text.to_string(), term.to_string())
        } else {
            (text.to_lowercase(), term.to_lowercase())
        };

        let mut matches = Vec::new();
        let mut byte_start = 0;
        while let Some(pos) = search_text[byte_start..].find(&search_term) {
            let abs_pos = byte_start + pos;
            let abs_end = abs_pos + search_term.len();

            if !self.whole_word || is_whole_word(text, abs_pos, abs_end) {
                matches
                    .push((segs.offset_to_char(Byte(abs_pos)), segs.offset_to_char(Byte(abs_end))));
            }

            byte_start = abs_end;
        }
        matches
    }

    fn find_all_regex(&self, buffer: &Buffer, term: &str) -> Vec<(Grapheme, Grapheme)> {
        let text = &buffer.current.text;
        let segs = &buffer.current.segs;

        let pattern = if self.whole_word { format!(r"\b(?:{})\b", term) } else { term.to_string() };

        let re = regex::RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .build();

        let Ok(re) = re else {
            return Vec::new();
        };

        re.find_iter(text)
            .map(|m| (segs.offset_to_char(Byte(m.start())), segs.offset_to_char(Byte(m.end()))))
            .collect()
    }

    /// Navigate to the next or previous match relative to the cursor. Sets
    /// `current_match` and returns true if a match is present.
    fn navigate(&mut self, forward: bool, cursor: Grapheme) -> bool {
        if self.matches.is_empty() {
            self.current_match = None;
            return false;
        }

        let new_idx = if forward {
            match self.current_match {
                Some(idx) => (idx + 1) % self.matches.len(),
                None => self.matches.iter().position(|m| m.0 >= cursor).unwrap_or(0),
            }
        } else {
            match self.current_match {
                Some(idx) => {
                    if idx == 0 {
                        self.matches.len() - 1
                    } else {
                        idx - 1
                    }
                }
                None => self
                    .matches
                    .iter()
                    .rposition(|m| m.0 < cursor)
                    .unwrap_or(self.matches.len() - 1),
            }
        };

        self.current_match = Some(new_idx);
        true
    }
}

fn find_icon(
    ui: &mut Ui, t: &crate::style::Theme, icon: &'static str, on: bool, tip: &str,
) -> bool {
    use crate::style::FG_HOVER;
    use crate::style::chrome::{HOVER_ANIM_SECS, Radius};

    let hit = control_height();
    let (rect, resp) = ui.allocate_exact_size(vec2(hit, hit), sense_click());
    let over = ui.ctx().rect_contains_pointer(ui.layer_id(), rect) || resp.hovered();
    let hover = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("icon_hov"), over, HOVER_ANIM_SECS);
    if hover > 0.0 {
        ui.painter().rect_filled(
            rect,
            Radius::Sm.corner(),
            t.wash_toward_neutral_fg(t.neutral_bg(), FG_HOVER * hover),
        );
    }
    let color = if on {
        t.neutral_fg()
    } else {
        t.neutral_fg_secondary()
            .lerp_to_gamma(t.neutral_fg(), hover)
    };
    GlyphonLabel::icon(icon, color, CHROME_BAND_GLYPH)
        .build(ui.ctx())
        .paint_centered(ui.painter(), rect.center());
    tip_text(ui.ctx(), &resp, tip);
    resp.clicked()
}

/// `.*` — the usual regex mark. Phosphor’s function glyph reads as a script f.
/// Proportional asterisk sits high (like a regex operator); mono centers it
/// in the em so a galley-centered `.*` reads low in the hit.
fn find_regex_icon(ui: &mut Ui, t: &crate::style::Theme, on: bool) -> bool {
    use crate::style::FG_HOVER;
    use crate::style::chrome::{HOVER_ANIM_SECS, Radius};

    let hit = control_height();
    let mark = |color| {
        GlyphonLabel::new(".*", color)
            .font_size(CHROME_BAND_GLYPH)
            .interface()
    };
    let w = hit.max(mark(Color32::PLACEHOLDER).measure(ui).x + Space::Xs.pts());
    let (rect, resp) = ui.allocate_exact_size(vec2(w, hit), sense_click());
    let over = ui.ctx().rect_contains_pointer(ui.layer_id(), rect) || resp.hovered();
    let hover = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("icon_hov"), over, HOVER_ANIM_SECS);
    if hover > 0.0 {
        ui.painter().rect_filled(
            rect,
            Radius::Sm.corner(),
            t.wash_toward_neutral_fg(t.neutral_bg(), FG_HOVER * hover),
        );
    }
    let color = if on {
        t.neutral_fg()
    } else {
        t.neutral_fg_secondary()
            .lerp_to_gamma(t.neutral_fg(), hover)
    };
    mark(color)
        .build(ui.ctx())
        .paint_centered(ui.painter(), rect.center());
    tip_text(ui.ctx(), &resp, "Regex");
    resp.clicked()
}

/// Match count in the search field: same line box as the glyphon edit so it
/// shares the field's vertical center (stock `ui.label` does not).
fn find_count(ui: &mut Ui, t: &crate::style::Theme, label: &str) {
    let count = GlyphonLabel::new(label, t.neutral_fg_secondary())
        .role(TypeRole::Mono)
        .interface()
        .build(ui.ctx());
    let (rect, _) =
        ui.allocate_exact_size(vec2(count.size.x, control_line_height()), Sense::hover());
    let top = rect.center().y - count.size.y / 2.0;
    count.paint(ui.painter(), pos2(rect.left(), top));
}

fn is_whole_word(text: &str, byte_start: usize, byte_end: usize) -> bool {
    let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
    let before_ok = byte_start == 0
        || !text[..byte_start]
            .chars()
            .next_back()
            .is_some_and(is_word_char);
    let after_ok =
        byte_end >= text.len() || !text[byte_end..].chars().next().is_some_and(is_word_char);
    before_ok && after_ok
}
