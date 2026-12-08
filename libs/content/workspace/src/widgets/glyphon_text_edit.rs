use std::sync::{Arc, Mutex};

use egui::{
    Color32, Context, Event, EventFilter, Id, ImeEvent, Key, Modifiers, Rect, Response, Sense, Ui,
};
use glyphon::{Attrs, Family, FontSystem, Metrics, Shaping};

use crate::widgets::glyphon_cache::{GlyphonCache, GlyphonCacheKey, GlyphonFontFamily};

// Tab is claimed only when the buffer is non-empty (complete or no-op).
// Empty field leaves Tab for focus navigation.
//
// `vertical_arrows` must be true on the *lock* filter: egui's focus pass
// treats unmatched Up/Down as spatial focus moves, which yanks a search
// query into the preview tab (and chat then swallows further arrows).
// Single-line apply_event ignores Up/Down; the drain filter leaves them
// in the queue for list nav.
fn lock_filter(claim_tab: bool) -> EventFilter {
    EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: claim_tab, escape: false }
}

fn drain_filter(claim_tab: bool) -> EventFilter {
    EventFilter { horizontal_arrows: true, vertical_arrows: false, tab: claim_tab, escape: false }
}

/// Keys the focused field should take out of the queue.
///
/// egui's [`EventFilter`] matches *all* non-arrow keys, which would swallow
/// workspace chords (⌘1–9 open a search hit, ⌘O, …). Only drain unmodified
/// typing plus the chords the field itself handles (⌘A and modified
/// horizontal navigation / deletion).
fn field_should_drain(event: &Event, drain: &EventFilter) -> bool {
    if let Event::Key { modifiers, key, .. } = event {
        if modifiers.command || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
            return (modifiers.command && *key == Key::A)
                || matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::Backspace | Key::Delete);
        }
    }
    drain.matches(event)
}

/// Where a leftward step from `from` lands: ⌘ to the line start, ⌥ (Ctrl
/// off mac) to the previous word start, else the previous grapheme.
fn step_left(text: &str, from: usize, m: &Modifiers) -> usize {
    if m.mac_cmd {
        0
    } else if m.alt || m.ctrl {
        prev_word_boundary(text, from)
    } else {
        prev_grapheme_boundary(text, from)
    }
}

fn step_right(text: &str, from: usize, m: &Modifiers) -> usize {
    if m.mac_cmd {
        text.len()
    } else if m.alt || m.ctrl {
        next_word_boundary(text, from)
    } else {
        next_grapheme_boundary(text, from)
    }
}

/// Apply one editor event to `state` and `text`.
///
/// Returns `(text_changed, submitted)`. When `submitted` is `true` the caller
/// should surrender focus on the widget id so that `lost_focus()` fires.
fn apply_event(event: Event, state: &mut State, text: &mut String, ctx: &Context) -> (bool, bool) {
    let (mut changed, mut submitted) = (false, false);
    let (ime, before) = (matches!(event, Event::Ime(_)), (state.cursor, state.anchor));
    match event {
        Event::Key { key: Key::Enter, pressed: true, .. } => {
            submitted = true;
        }
        Event::Text(s) => {
            if state.has_selection() {
                state.delete_selection(text);
            }
            text.insert_str(state.cursor, &s);
            state.cursor += s.len();
            state.anchor = state.cursor;
            changed = true;
        }
        Event::Ime(ImeEvent::Preedit { text: s, .. }) => {
            state.replace_composition(text, &s);
            state.composition = (!s.is_empty()).then_some((state.cursor - s.len(), state.cursor));
            changed = true;
        }
        Event::Ime(ImeEvent::Commit(s)) => {
            state.replace_composition(text, &s);
            state.composition = None;
            changed = true;
        }
        Event::Key { key: Key::Backspace, pressed: true, modifiers, .. } => {
            if state.has_selection() {
                state.delete_selection(text);
            } else if state.cursor > 0 {
                let prev = step_left(text, state.cursor, &modifiers);
                text.drain(prev..state.cursor);
                state.cursor = prev;
                state.anchor = prev;
            }
            changed = true;
        }
        Event::Key { key: Key::Delete, pressed: true, modifiers, .. } => {
            if state.has_selection() {
                state.delete_selection(text);
            } else if state.cursor < text.len() {
                let next = step_right(text, state.cursor, &modifiers);
                text.drain(state.cursor..next);
            }
            changed = true;
        }
        Event::Key { key: Key::ArrowLeft, pressed: true, modifiers, .. } => {
            if modifiers.is_none() && state.has_selection() {
                let lo = state.selection().0;
                state.move_cursor(lo, false);
            } else if state.cursor > 0 {
                let prev = step_left(text, state.cursor, &modifiers);
                state.move_cursor(prev, modifiers.shift);
            }
        }
        Event::Key { key: Key::ArrowRight, pressed: true, modifiers, .. } => {
            if modifiers.is_none() && state.has_selection() {
                let hi = state.selection().1;
                state.move_cursor(hi, false);
            } else if state.cursor < text.len() {
                let next = step_right(text, state.cursor, &modifiers);
                state.move_cursor(next, modifiers.shift);
            }
        }
        Event::Key { key: Key::Home, pressed: true, modifiers, .. } => {
            state.move_cursor(0, modifiers.shift);
        }
        Event::Key { key: Key::End, pressed: true, modifiers, .. } => {
            state.move_cursor(text.len(), modifiers.shift);
        }
        Event::Key { key: Key::A, pressed: true, modifiers, .. } if modifiers.command => {
            state.anchor = 0;
            state.cursor = text.len();
        }
        Event::Copy => {
            if state.has_selection() {
                let (lo, hi) = state.selection();
                ctx.copy_text(text[lo..hi].to_owned());
            }
        }
        Event::Cut => {
            if state.has_selection() {
                let (lo, hi) = state.selection();
                ctx.copy_text(text[lo..hi].to_owned());
                state.delete_selection(text);
                changed = true;
            }
        }
        Event::Paste(s) => {
            let s = s.replace("\r\n", " ").replace(['\n', '\r'], " ");
            if state.has_selection() {
                state.delete_selection(text);
            }
            text.insert_str(state.cursor, &s);
            state.cursor += s.len();
            state.anchor = state.cursor;
            changed = true;
        }
        _ => {}
    }
    if !ime && (changed || (state.cursor, state.anchor) != before) {
        state.composition = None;
    }
    (changed, submitted)
}

#[derive(Clone, Default)]
struct State {
    /// Moving end of the selection range (the caret).
    cursor: usize,
    /// Fixed end of the selection range. Equal to `cursor` when there is no selection.
    anchor: usize,
    /// Horizontal scroll offset in logical pixels. Positive shifts the view right,
    /// revealing text that starts left of the widget origin.
    singleline_offset: f32,
    /// Whether the widget was focused last frame, used to detect focus-gained.
    was_focused: bool,
    last_interaction_time: Option<f64>,
    /// Byte range of the input method's in-progress text, shown in the buffer until committed.
    composition: Option<(usize, usize)>,
}

impl State {
    fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    fn delete_selection(&mut self, text: &mut String) {
        let (lo, hi) = self.selection();
        text.drain(lo..hi);
        self.cursor = lo;
        self.anchor = lo;
    }

    /// Replaces the composition, or else the selection, with `s` and puts the caret after it.
    fn replace_composition(&mut self, text: &mut String, s: &str) {
        match self.composition.take() {
            Some((lo, hi))
                if hi <= text.len() && text.is_char_boundary(lo) && text.is_char_boundary(hi) =>
            {
                text.drain(lo..hi);
                self.cursor = lo;
                self.anchor = lo;
            }
            _ if self.has_selection() => self.delete_selection(text),
            _ => {}
        }
        text.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.anchor = self.cursor;
    }

    fn move_cursor(&mut self, to: usize, extend: bool) {
        self.cursor = to;
        if !extend {
            self.anchor = to;
        }
    }
}

/// A single-line text-edit widget that uses glyphon for shaping so that emoji
/// and complex scripts render correctly.
pub struct GlyphonTextEdit<'a> {
    text: &'a mut String,
    font_size: f32,
    line_height: Option<f32>,
    cursor_at_end: bool,
    /// Selection to apply whenever focus is newly gained.
    focus_selection: Option<(usize, usize)>,
    id: Option<Id>,
    hint_text: Option<String>,
    /// Muted suffix after the typed buffer (autocomplete ghost). Not editable.
    completion_suffix: Option<String>,
    /// Paint `mask_char` per character (real buffer unchanged). Cursor maps via char index.
    password: bool,
    /// Mask character when `password` is true (default `'*'`).
    mask_char: char,
    /// Use the monospace voice instead of platform UI sans.
    mono: bool,
    /// Optional color overrides (fall back to egui visuals when `None`).
    text_color: Option<Color32>,
    hint_color: Option<Color32>,
    selection_color: Option<Color32>,
    caret_color: Option<Color32>,
    /// When true (default), non-empty buffer claims Tab (complete / stay).
    /// When false, Tab is left for focus navigation (multi-field grids).
    claim_tab_when_nonempty: bool,
}

impl<'a> GlyphonTextEdit<'a> {
    pub fn new(text: &'a mut String) -> Self {
        Self {
            text,
            font_size: 14.0,
            line_height: None,
            cursor_at_end: false,
            focus_selection: None,
            id: None,
            hint_text: None,
            completion_suffix: None,
            password: false,
            mask_char: '*',
            mono: false,
            text_color: None,
            hint_color: None,
            selection_color: None,
            caret_color: None,
            claim_tab_when_nonempty: true,
        }
    }

    pub fn font_size(self, font_size: f32) -> Self {
        Self { font_size, ..self }
    }

    pub fn line_height(self, line_height: f32) -> Self {
        Self { line_height: Some(line_height), ..self }
    }

    pub fn cursor_at_end(self) -> Self {
        Self { cursor_at_end: true, ..self }
    }

    pub fn id(self, id: Id) -> Self {
        Self { id: Some(id), ..self }
    }

    pub fn select_all(self) -> Self {
        let len = self.text.len();
        Self { focus_selection: Some((0, len)), ..self }
    }

    pub fn select_on_focus(self, anchor: usize, cursor: usize) -> Self {
        Self { focus_selection: Some((anchor, cursor)), ..self }
    }

    pub fn hint_text(self, hint: impl Into<String>) -> Self {
        Self { hint_text: Some(hint.into()), ..self }
    }

    /// Ghost autocomplete after the typed text (empty-buffer hint is separate).
    pub fn completion_suffix(self, suffix: impl Into<String>) -> Self {
        let suffix = suffix.into();
        Self { completion_suffix: if suffix.is_empty() { None } else { Some(suffix) }, ..self }
    }

    /// Mask painted glyphs as `mask_char` (one per Unicode scalar). Real `text` is unchanged.
    pub fn password(self, on: bool) -> Self {
        Self { password: on, ..self }
    }

    /// Character painted per scalar when `password(true)` (default `'*'`).
    pub fn mask_char(self, ch: char) -> Self {
        Self { mask_char: ch, ..self }
    }

    /// Render the edit buffer and placeholder in monospace.
    pub fn mono(self, on: bool) -> Self {
        Self { mono: on, ..self }
    }

    /// Override the painted text ink color.
    pub fn text_color(self, color: Color32) -> Self {
        Self { text_color: Some(color), ..self }
    }

    /// Override the placeholder and ghost-completion ink color.
    pub fn hint_color(self, color: Color32) -> Self {
        Self { hint_color: Some(color), ..self }
    }

    /// Override the selection highlight fill.
    pub fn selection_color(self, color: Color32) -> Self {
        Self { selection_color: Some(color), ..self }
    }

    /// Override the caret ink color.
    pub fn caret_color(self, color: Color32) -> Self {
        Self { caret_color: Some(color), ..self }
    }

    /// When false, Tab is never claimed — egui focus can leave this widget
    /// (phrase word grid). Default true: non-empty claims Tab for completion.
    pub fn claim_tab_when_nonempty(self, on: bool) -> Self {
        Self { claim_tab_when_nonempty: on, ..self }
    }

    /// Set caret (and selection anchor) to the end of the buffer for `id`.
    /// Call after programmatic focus (e.g. paste into a multi-field grid).
    pub fn place_cursor_at_end(ui: &Ui, id: Id, text_len: usize) {
        Self::place_cursor(ui, id, text_len, text_len);
    }

    /// Set caret + selection anchor (byte offsets) for a focused edit `id`.
    pub fn place_cursor(ui: &Ui, id: Id, cursor: usize, anchor: usize) {
        let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        state.cursor = cursor;
        state.anchor = anchor;
        state.composition = None;
        state.last_interaction_time = Some(ui.ctx().input(|i| i.time));
        ui.data_mut(|d| d.insert_temp(id, state));
    }

    /// After events have updated `text`, rewrite the buffer and remap caret.
    /// Call between [`Self::process_events_ex`] and paint so the frame never
    /// shows the pre-rewrite string (mask / group / strip invalid chars).
    pub fn rewrite_buffer(
        ui: &Ui, id: Id, text: &mut String,
        rewrite: impl FnOnce(&str, usize, usize) -> (String, usize, usize),
    ) {
        let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        let cursor = state.cursor.min(text.len());
        let anchor = state.anchor.min(text.len());
        let (new_text, new_cursor, new_anchor) = rewrite(text.as_str(), cursor, anchor);
        let len = new_text.len();
        let new_cursor = new_cursor.min(len);
        let new_anchor = new_anchor.min(len);
        if new_text != *text || new_cursor != state.cursor || new_anchor != state.anchor {
            state.last_interaction_time = Some(ui.ctx().input(|i| i.time));
        }
        *text = new_text;
        state.cursor = new_cursor;
        state.anchor = new_anchor;
        state.composition = None;
        ui.data_mut(|d| d.insert_temp(id, state));
    }

    /// Process keyboard/text events for this widget id without rendering.
    ///
    /// Call this before any sizing that depends on the current text so that
    /// the buffer is up-to-date when the rect is measured.
    ///
    /// Returns `true` if Enter was pressed.
    ///
    /// `tab_complete`: if `Some(full)`, Tab replaces `text` with `full` when
    /// longer. Tab is only locked while the buffer is **non-empty** (unless
    /// `claim_tab` is false).
    pub fn process_events(ui: &mut Ui, id: Id, text: &mut String) -> bool {
        Self::process_events_with_complete(ui, id, text, None)
    }

    pub fn process_events_with_complete(
        ui: &mut Ui, id: Id, text: &mut String, tab_complete: Option<&str>,
    ) -> bool {
        Self::process_events_ex(ui, id, text, tab_complete, true)
    }

    /// Like [`process_events_with_complete`], with explicit Tab claim policy.
    pub fn process_events_ex(
        ui: &mut Ui, id: Id, text: &mut String, tab_complete: Option<&str>,
        claim_tab_when_nonempty: bool,
    ) -> bool {
        if !ui.memory(|m| m.has_focus(id)) {
            return false;
        }

        let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        state.cursor = state.cursor.min(text.len());
        state.anchor = state.anchor.min(text.len());

        // Non-empty → claim Tab (complete / stay). Empty / grid → let egui Tab-focus.
        let claim_tab = claim_tab_when_nonempty && !text.trim().is_empty();
        ui.memory_mut(|m| m.set_focus_lock_filter(id, lock_filter(claim_tab)));
        let drain = drain_filter(claim_tab);

        let events = ui.input_mut(|i| {
            let (matching, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut i.events)
                .into_iter()
                .partition(|e| field_should_drain(e, &drain));
            i.events = remaining;
            matching
        });

        let mut submitted = false;
        let prev_cursor = (state.cursor, state.anchor);
        let mut text_changed = false;
        for event in events {
            if matches!(event, Event::Key { key: Key::Tab, pressed: true, .. }) {
                // Only reached when claim_tab (non-empty).
                if let Some(full) = tab_complete {
                    if !text.trim().eq_ignore_ascii_case(full) {
                        *text = full.to_owned();
                        state.cursor = text.len();
                        state.anchor = text.len();
                        text_changed = true;
                    }
                }
                continue;
            }
            let (changed, sub) = apply_event(event, &mut state, text, ui.ctx());
            text_changed |= changed;
            if sub {
                ui.memory_mut(|m| m.surrender_focus(id));
                submitted = true;
            }
        }

        if text_changed || state.cursor != prev_cursor.0 || state.anchor != prev_cursor.1 {
            state.last_interaction_time = Some(ui.ctx().input(|i| i.time));
        }
        ui.data_mut(|d| d.insert_temp(id, state));
        submitted
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let id = self.id.unwrap_or_else(|| ui.next_auto_id());
        self.show_impl(ui, id)
    }

    fn show_impl(self, ui: &mut Ui, id: Id) -> Response {
        let font_system = ui
            .ctx()
            .data(|d| d.get_temp::<Arc<Mutex<FontSystem>>>(egui::Id::NULL))
            .expect("cosmic-text font system used before registered");

        let focused = ui.memory(|m| m.has_focus(id));
        let ppi = ui.ctx().pixels_per_point();
        let line_height = self.line_height.unwrap_or(self.font_size * 1.4);

        // Restore or initialise per-widget state
        let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| {
            let pos = if self.cursor_at_end { self.text.len() } else { 0 };
            if let Some((anchor, cursor)) = self.focus_selection {
                State { cursor, anchor, ..Default::default() }
            } else {
                State { cursor: pos, anchor: pos, ..Default::default() }
            }
        });
        state.cursor = state.cursor.min(self.text.len());
        state.anchor = state.anchor.min(self.text.len());

        // Re-apply the focus selection whenever focus is newly acquired
        let now = ui.ctx().input(|i| i.time);
        if focused && !state.was_focused {
            if let Some((anchor, cursor)) = self.focus_selection {
                state.anchor = anchor.min(self.text.len());
                state.cursor = cursor.min(self.text.len());
            } else if self.cursor_at_end {
                let len = self.text.len();
                state.cursor = len;
                state.anchor = len;
            }
            state.last_interaction_time = Some(now);
        }
        state.was_focused = focused;
        if !focused {
            state.composition = None;
        }

        // Keyboard / text input. Completion Tab is applied in
        // `process_events_*` before show; filter re-asserted here.
        let mut text_changed = false;
        let prev_cursor = (state.cursor, state.anchor);
        if focused {
            let claim_tab = self.claim_tab_when_nonempty && !self.text.trim().is_empty();
            ui.memory_mut(|m| m.set_focus_lock_filter(id, lock_filter(claim_tab)));
            let drain = drain_filter(claim_tab);

            let events = ui.input_mut(|i| i.filtered_events(&drain));
            for event in events {
                if matches!(event, Event::Key { key: Key::Tab, pressed: true, .. }) {
                    // Non-empty only (filter claimed Tab). Stay put if already full.
                    continue;
                }
                let (changed, submitted) = apply_event(event, &mut state, self.text, ui.ctx());
                if changed {
                    text_changed = true;
                }
                if submitted {
                    ui.memory_mut(|m| m.surrender_focus(id));
                }
            }
        }

        let glyphon_cache = ui
            .ctx()
            .data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(egui::Id::NULL))
            .expect("glyphon cache used before registered");

        // Shape display string (password = one `mask_char` per char; real buffer is secret).
        let paint_owned: Option<String> = if self.password {
            Some(std::iter::repeat_n(self.mask_char, self.text.chars().count()).collect())
        } else {
            None
        };
        let paint_str: &str = paint_owned.as_deref().unwrap_or(self.text.as_str());
        // Cursor / selection in real-text byte offsets → mask byte offsets.
        let to_paint_byte = |real_byte: usize| -> usize {
            if self.password {
                mask_real_to_paint_byte(self.text, real_byte, self.mask_char)
            } else {
                real_byte.min(paint_str.len())
            }
        };
        let from_paint_byte = |paint_byte: usize| -> usize {
            if self.password {
                mask_paint_to_real_byte(self.text, paint_byte, self.mask_char)
            } else {
                paint_byte.min(self.text.len())
            }
        };

        let mono_family = if self.mono { Some(crate::font::note_family(true)) } else { None };
        let cache_family = match mono_family {
            Some(name) => GlyphonFontFamily::Named(name),
            None => GlyphonFontFamily::SansSerif,
        };
        let effective_size =
            if self.mono { self.font_size * crate::font::size_adjust(true) } else { self.font_size };

        // Shape the full text on a single unbounded line; singleline_offset scrolls the view
        let buffer = glyphon_cache.lock().unwrap().get_or_shape(
            GlyphonCacheKey::single(
                paint_str,
                cache_family.clone(),
                false,
                false,
                None,
                (effective_size * ppi).to_bits(),
                (line_height * ppi).to_bits(),
                f32::MAX.to_bits(),
            ),
            || {
                let mut fs = font_system.lock().unwrap();
                let mut buf = glyphon::Buffer::new(
                    &mut fs,
                    Metrics::new(effective_size * ppi, line_height * ppi),
                );
                buf.set_size(Some(f32::MAX), None);
                set_edit_text(&mut buf, paint_str, mono_family, effective_size);
                buf.shape_until_scroll(&mut fs, false);
                buf
            },
        );

        let buf_read = buffer.read().unwrap();
        let total_text_width = buf_read
            .layout_runs()
            .map(|r| r.line_w)
            .fold(0.0f32, f32::max)
            / ppi;
        let cursor_x = cursor_x_from_buffer(&buf_read, to_paint_byte(state.cursor), ppi);

        let visible_width = ui.available_width();
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(visible_width, line_height), Sense::hover());
        let mut response = ui.interact(rect, id, Sense::click_and_drag());

        if response.clicked() || response.drag_started() {
            ui.memory_mut(|m| m.request_focus(id));
        }

        if focused && (response.clicked() || response.drag_started() || response.dragged()) {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                let buf_x = (pos.x - rect.min.x + state.singleline_offset) * ppi;
                let buf_y = line_height * ppi * 0.5;
                let paint_byte = hit_test_buffer(&buf_read, buf_x, buf_y);
                let byte = from_paint_byte(paint_byte);
                if response.drag_started() || response.clicked() {
                    state.move_cursor(byte, false);
                } else {
                    state.cursor = byte;
                }
            }
        }

        // Scroll to cursor
        if focused {
            if cursor_x < state.singleline_offset {
                state.singleline_offset = cursor_x;
            } else if cursor_x > state.singleline_offset + visible_width {
                state.singleline_offset = cursor_x - visible_width;
            }
            state.singleline_offset = state
                .singleline_offset
                .clamp(0.0, (total_text_width - visible_width).max(0.0));
        }

        if text_changed {
            response.mark_changed();
        }
        if text_changed
            || state.cursor != prev_cursor.0
            || state.anchor != prev_cursor.1
            || response.clicked()
            || response.dragged()
        {
            state.last_interaction_time = Some(ui.ctx().input(|i| i.time));
        }

        if focused {
            let cx =
                (rect.min.x + cursor_x - state.singleline_offset).clamp(rect.min.x, rect.max.x);
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: Default::default(),
                    should_interrupt_composition: false,
                    rect,
                    cursor_rect: Rect::from_min_max(
                        egui::pos2(cx, rect.min.y),
                        egui::pos2(cx + 1.5, rect.max.y),
                    ),
                });
            });
        }

        ui.data_mut(|d| d.insert_temp(id, state.clone()));

        if ui.is_rect_visible(rect) {
            let visuals = ui.style().interact(&response);

            let sel_color = self.selection_color.unwrap_or_else(|| ui.visuals().selection.bg_fill);
            let text_col = self.text_color.unwrap_or_else(|| visuals.text_color());
            let hint_col = self.hint_color.unwrap_or_else(|| ui.visuals().weak_text_color());
            let caret_col = self.caret_color.unwrap_or(text_col);

            if state.has_selection() {
                let (lo, hi) = state.selection();
                let x0 = (cursor_x_from_buffer(&buf_read, to_paint_byte(lo), ppi)
                    - state.singleline_offset)
                    .clamp(0.0, visible_width);
                let x1 = (cursor_x_from_buffer(&buf_read, to_paint_byte(hi), ppi)
                    - state.singleline_offset)
                    .clamp(0.0, visible_width);
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        egui::pos2(rect.min.x + x0, rect.min.y + 2.0),
                        egui::pos2(rect.min.x + x1, rect.max.y - 2.0),
                    ),
                    0.0,
                    sel_color,
                );
            }

            // The draw rect slides left by singleline_offset so the visible window
            // scrolls over the full laid-out line. clip_rect keeps text inside the widget.
            let draw_rect = Rect::from_min_size(
                egui::pos2(rect.min.x - state.singleline_offset, rect.min.y),
                egui::vec2(total_text_width.max(visible_width), line_height),
            );

            let mut areas = Vec::new();

            // Show hint text when the text buffer is empty
            if self.text.is_empty() {
                if let Some(ref hint) = self.hint_text {
                    let hint_buf = glyphon_cache.lock().unwrap().get_or_shape(
                        GlyphonCacheKey::single(
                            hint.as_str(),
                            cache_family.clone(),
                            false,
                            false,
                            None,
                            (effective_size * ppi).to_bits(),
                            (line_height * ppi).to_bits(),
                            (visible_width * ppi).to_bits(),
                        ),
                        || {
                            let mut fs = font_system.lock().unwrap();
                            let mut buf = glyphon::Buffer::new(
                                &mut fs,
                                Metrics::new(effective_size * ppi, line_height * ppi),
                            );
                            buf.set_size(Some(visible_width * ppi), None);
                            set_edit_text(&mut buf, hint, mono_family, effective_size);
                            buf.shape_until_scroll(&mut fs, false);
                            buf
                        },
                    );
                    areas.push(crate::TextBufferArea::new(
                        hint_buf,
                        Rect::from_min_size(rect.min, egui::vec2(visible_width, line_height)),
                        glyphon_color(hint_col),
                        ui.ctx(),
                        rect,
                    ));
                }
            }

            drop(buf_read);
            areas.push(crate::TextBufferArea::new(
                buffer,
                draw_rect,
                glyphon_color(text_col),
                ui.ctx(),
                rect,
            ));

            // Ghost completion suffix sits after the typed buffer (same line scroll).
            // Skip when password — no completion ghosts on secrets.
            if !self.password && !self.text.is_empty() {
                if let Some(ref suffix) = self.completion_suffix {
                    let ghost_buf = glyphon_cache.lock().unwrap().get_or_shape(
                        GlyphonCacheKey::single(
                            suffix.as_str(),
                            cache_family,
                            false,
                            false,
                            None,
                            (effective_size * ppi).to_bits(),
                            (line_height * ppi).to_bits(),
                            f32::MAX.to_bits(),
                        ),
                        || {
                            let mut fs = font_system.lock().unwrap();
                            let mut buf = glyphon::Buffer::new(
                                &mut fs,
                                Metrics::new(effective_size * ppi, line_height * ppi),
                            );
                            buf.set_size(Some(f32::MAX), None);
                            set_edit_text(&mut buf, suffix, mono_family, effective_size);
                            buf.shape_until_scroll(&mut fs, false);
                            buf
                        },
                    );
                    let ghost_w = ghost_buf
                        .read()
                        .unwrap()
                        .layout_runs()
                        .map(|r| r.line_w)
                        .fold(0.0f32, f32::max)
                        / ppi;
                    let ghost_origin = egui::pos2(
                        rect.min.x + total_text_width - state.singleline_offset,
                        rect.min.y,
                    );
                    let ghost_rect = Rect::from_min_size(
                        ghost_origin,
                        egui::vec2(ghost_w.max(1.0), line_height),
                    );
                    areas.push(crate::TextBufferArea::new(
                        ghost_buf,
                        ghost_rect,
                        glyphon_color(hint_col),
                        ui.ctx(),
                        rect,
                    ));
                }
            }

            // egui_wgpu clamps the callback rect to the screen and drops a zero-area result.
            let callback_rect = rect.intersect(ui.clip_rect());
            crate::paint_text(ui.painter(), callback_rect, areas);

            if focused {
                const CURSOR_W: f32 = 2.0;
                let cx = (rect.min.x + cursor_x - state.singleline_offset).clamp(
                    rect.min.x + CURSOR_W * 0.5,
                    (rect.max.x - CURSOR_W * 0.5).max(rect.min.x + CURSOR_W * 0.5),
                );
                let now = ui.ctx().input(|i| i.time);
                crate::widgets::with_blinking_caret(
                    ui,
                    now - state.last_interaction_time.unwrap_or(now),
                    |alpha| {
                        crate::widgets::paint_caret(
                            ui,
                            cx,
                            egui::Rangef::new(rect.min.y + 2.0, rect.max.y - 2.0),
                            caret_col.gamma_multiply(alpha),
                        );
                    },
                );
            }
        }

        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            ui.memory_mut(|m| m.surrender_focus(id));
        }

        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        response
    }
}

impl egui::Widget for GlyphonTextEdit<'_> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        self.show(ui)
    }
}

fn prev_grapheme_boundary(s: &str, from: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    s[..from]
        .grapheme_indices(true)
        .next_back()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn next_grapheme_boundary(s: &str, from: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    s[from..]
        .graphemes(true)
        .next()
        .map(|g| from + g.len())
        .unwrap_or(s.len())
}

/// Whitespace and punctuation runs are not words: ⌥← / ⌥⌫ skip over them.
fn is_word(segment: &str) -> bool {
    segment.chars().any(char::is_alphanumeric)
}

/// Start of the last word ending before `from`.
fn prev_word_boundary(s: &str, from: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    s[..from]
        .split_word_bound_indices()
        .filter(|(_, w)| is_word(w))
        .map(|(i, _)| i)
        .next_back()
        .unwrap_or(0)
}

/// End of the first word starting at or after `from`.
fn next_word_boundary(s: &str, from: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    s[from..]
        .split_word_bound_indices()
        .find(|(_, w)| is_word(w))
        .map(|(i, w)| from + i + w.len())
        .unwrap_or(s.len())
}

/// Returns the x position (logical pixels, relative to the buffer's left edge)
/// of the cursor at `byte_offset`.
fn cursor_x_from_buffer(buffer: &glyphon::Buffer, byte_offset: usize, ppi: f32) -> f32 {
    for run in buffer.layout_runs() {
        for glyph in run.glyphs.iter() {
            if byte_offset == glyph.start {
                return glyph.x / ppi;
            }
            // Cursor is inside or immediately after a multi-byte cluster.
            if byte_offset > glyph.start && byte_offset <= glyph.end {
                return (glyph.x + glyph.w) / ppi;
            }
        }
        // Cursor is at or past the end of the run.
        if let Some(last) = run.glyphs.last() {
            if byte_offset >= last.end {
                return (last.x + last.w) / ppi;
            }
        }
    }
    0.0
}

/// Returns the byte offset of the character boundary nearest to physical-pixel
/// position `x` measured from the buffer's left edge.
fn hit_test_buffer(buffer: &glyphon::Buffer, x: f32, _y: f32) -> usize {
    for run in buffer.layout_runs() {
        for glyph in run.glyphs.iter() {
            if x < glyph.x + glyph.w / 2.0 {
                return glyph.start;
            }
            if x < glyph.x + glyph.w {
                return glyph.end;
            }
        }
        if let Some(last) = run.glyphs.last() {
            return last.end;
        }
    }
    0
}

/// glyphon blends straight alpha; egui's `Color32` stores premultiplied RGBA.
fn glyphon_color(c: Color32) -> glyphon::Color {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    glyphon::Color::rgba(r, g, b, a)
}

/// Map a UTF-8 byte offset in `real_text` to the corresponding byte offset in a
/// password-masked buffer where every scalar is replaced by `mask_char`.
fn mask_real_to_paint_byte(real_text: &str, real_byte: usize, mask_char: char) -> usize {
    let clamped = real_byte.min(real_text.len());
    real_text[..clamped].chars().count() * mask_char.len_utf8()
}

/// Inverse of [`mask_real_to_paint_byte`]: map a byte offset in the masked
/// buffer back to a char boundary byte offset in `real_text`.
fn mask_paint_to_real_byte(real_text: &str, paint_byte: usize, mask_char: char) -> usize {
    let mask_len = mask_char.len_utf8().max(1);
    real_text
        .char_indices()
        .nth(paint_byte / mask_len)
        .map(|(i, _)| i)
        .unwrap_or(real_text.len())
}

fn set_edit_text(
    buf: &mut glyphon::Buffer, text: &str, mono_family: Option<&'static str>, points: f32,
) {
    if let Some(family) = mono_family {
        set_mono_text(buf, text, family);
    } else {
        set_sans_text(buf, text, points);
    }
}

/// Sets `text` in the system sans, spaced as [`crate::font::track`] spaces it,
/// with emoji in the color font as labels draw them.
fn set_sans_text(buf: &mut glyphon::Buffer, text: &str, points: f32) {
    use unicode_segmentation::UnicodeSegmentation as _;
    let attrs = crate::font::attrs().family(Family::SansSerif);
    let emoji = Attrs::new().family(Family::Name("Twemoji Mozilla"));
    let spans = text.graphemes(true).map(|g| {
        if crate::widgets::glyphon_label::is_emoji_grapheme(g) {
            (g, emoji.clone())
        } else {
            (g, crate::font::track(attrs.clone(), g, points))
        }
    });
    buf.set_rich_text(spans, &attrs, Shaping::Advanced, None);
}

/// Sets `text` in the active monospace family using Lockbook's Apple hinting policy.
fn set_mono_text(buf: &mut glyphon::Buffer, text: &str, family: &'static str) {
    let attrs = crate::font::attrs().family(Family::Name(family));
    buf.set_rich_text([(text, attrs.clone())], &attrs, Shaping::Advanced, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn run(text: &str, cursor: usize, events: &[Event]) -> (String, usize, usize) {
        let ctx = Context::default();
        let mut text = text.to_owned();
        let mut state = State { cursor, anchor: cursor, ..Default::default() };
        for e in events {
            apply_event(e.clone(), &mut state, &mut text, &ctx);
        }
        (text, state.cursor, state.anchor)
    }

    #[test]
    fn word_boundaries_skip_whitespace_and_punctuation_runs() {
        let s = "foo  bar, baz";
        assert_eq!(prev_word_boundary(s, s.len()), 10);
        assert_eq!(prev_word_boundary(s, 10), 5);
        assert_eq!(prev_word_boundary(s, 5), 0);
        assert_eq!(next_word_boundary(s, 0), 3);
        assert_eq!(next_word_boundary(s, 3), 8);
        assert_eq!(next_word_boundary(s, 8), 13);
    }

    #[test]
    fn alt_arrows_jump_words_and_shift_extends() {
        assert_eq!(
            run("foo bar", 7, &[key(Key::ArrowLeft, Modifiers::ALT)]),
            ("foo bar".into(), 4, 4)
        );
        assert_eq!(
            run("foo bar", 0, &[key(Key::ArrowRight, Modifiers::ALT)]),
            ("foo bar".into(), 3, 3)
        );
        assert_eq!(
            run("foo bar", 7, &[key(Key::ArrowLeft, Modifiers::ALT | Modifiers::SHIFT)]),
            ("foo bar".into(), 4, 7)
        );
    }

    #[test]
    fn cmd_arrows_jump_to_line_ends() {
        assert_eq!(
            run("foo bar", 5, &[key(Key::ArrowLeft, Modifiers::MAC_CMD)]),
            ("foo bar".into(), 0, 0)
        );
        assert_eq!(
            run("foo bar", 5, &[key(Key::ArrowRight, Modifiers::MAC_CMD)]),
            ("foo bar".into(), 7, 7)
        );
    }

    #[test]
    fn alt_backspace_and_delete_remove_a_word() {
        assert_eq!(
            run("foo bar", 7, &[key(Key::Backspace, Modifiers::ALT)]),
            ("foo ".into(), 4, 4)
        );
        assert_eq!(run("foo bar", 0, &[key(Key::Delete, Modifiers::ALT)]), (" bar".into(), 0, 0));
        assert_eq!(
            run("foo bar", 4, &[key(Key::Backspace, Modifiers::MAC_CMD)]),
            ("bar".into(), 0, 0)
        );
    }

    #[test]
    fn selection_wins_over_word_delete() {
        let select = key(Key::ArrowLeft, Modifiers::SHIFT);
        let (text, c, a) =
            run("foo bar", 7, &[select.clone(), select, key(Key::Backspace, Modifiers::ALT)]);
        assert_eq!((text.as_str(), c, a), ("foo b", 5, 5));
    }

    #[test]
    fn composition_shows_in_place_and_commits_once() {
        let preedit =
            |s: &str| Event::Ime(ImeEvent::Preedit { text: s.into(), active_range_chars: None });
        let commit = |s: &str| Event::Ime(ImeEvent::Commit(s.into()));
        assert_eq!(run("ab", 1, &[preedit("ü"), preedit("üx")]), ("aüxb".into(), 4, 4));
        assert_eq!(
            run("ab", 1, &[preedit("ü"), preedit("üx"), commit("üxy")]),
            ("aüxyb".into(), 5, 5)
        );
        assert_eq!(run("ab", 1, &[preedit("ü"), preedit("")]), ("ab".into(), 1, 1));
        let typed = Event::Text("c".into());
        assert_eq!(run("ab", 1, &[preedit("ü"), typed, preedit("x")]), ("aücxb".into(), 5, 5));
    }

    #[test]
    fn paste_normalizes_line_breaks_to_spaces() {
        assert_eq!(
            run("", 0, &[Event::Paste("line1\r\nline2\nline3\rline4".into())]),
            ("line1 line2 line3 line4".into(), 23, 23)
        );
    }

    #[test]
    fn multibyte_password_mask_maps_real_and_paint_offsets() {
        let text = "aé🔐z";
        for mask in ['*', '•', '●'] {
            let mlen = mask.len_utf8();
            for (char_idx, (real_byte, _)) in text.char_indices().enumerate() {
                let paint_byte = mask_real_to_paint_byte(text, real_byte, mask);
                assert_eq!(paint_byte, char_idx * mlen);
                assert_eq!(mask_paint_to_real_byte(text, paint_byte, mask), real_byte);
            }
            let end_paint = mask_real_to_paint_byte(text, text.len(), mask);
            assert_eq!(end_paint, text.chars().count() * mlen);
            assert_eq!(mask_paint_to_real_byte(text, end_paint, mask), text.len());
        }
    }
}
