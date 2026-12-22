//! Select and combobox: a [`picker_trigger`] face plus the popover list it
//! opens, with one keyboard and pointer model for both.
//!
//! A **select** lists a short fixed set. A **combobox** adds a filter field for
//! lists too long to scan. Both are the same [`Picker`]; neither owns chrome:
//! the face follows [`PickerTrigger`](super::controls::PickerTrigger), the panel
//! follows the shared overlay recipe, and rows are ordinary menu rows.

use egui::{Align, Color32, CursorIcon, Id, Key, Modifiers, Rect, Sense, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::controls::{
    Ctl, LABEL_LH, LABEL_SIZE, MenuCheck, MenuRow, OVERLAY_PAD, ROW_CHECK_W, ROW_LEAD_W, ROW_PAD_X,
    RowLead, RowTrail, SECTION_H, SEPARATOR_H, measure, menu_section_label, menu_separator,
    overlay_area, paint_menu_row, picker_trigger,
};
use super::input::{InputSize, TextInput};
use super::scroll::{Extent, RevealPlacement, ScrollView};
use super::space::Space;
use super::text::Weight;

/// Gap between the trigger and its popover.
const POPOVER_GAP: f32 = 6.0;
/// Keep popovers this far from the window edge.
const SCREEN_INSET: f32 = 8.0;
const SELECT_MAX_LIST_H: f32 = 320.0;
const COMBOBOX_MAX_LIST_H: f32 = 288.0;
const META_SIZE: f32 = 11.5;
const META_GAP: f32 = 20.0;

/// One row a [`Picker`] offers.
#[derive(Clone, Copy, Debug)]
pub struct Choice<'a> {
    pub label: &'a str,
    pub lead: RowLead,
    /// Quiet trailing detail; also matched by a combobox filter.
    pub meta: Option<&'a str>,
    /// Section title this choice sits under (`""` for none). Consecutive
    /// choices with the same group share one heading.
    pub group: &'a str,
}

impl<'a> Choice<'a> {
    pub fn new(label: &'a str) -> Self {
        Self { label, lead: RowLead::None, meta: None, group: "" }
    }

    pub fn lead(mut self, lead: RowLead) -> Self {
        self.lead = lead;
        self
    }

    pub fn meta(mut self, meta: &'a str) -> Self {
        self.meta = Some(meta);
        self
    }

    pub fn group(mut self, group: &'a str) -> Self {
        self.group = group;
        self
    }
}

/// Per-picker popover state, kept in egui memory under the picker's id.
#[derive(Clone, Default)]
struct PickerState {
    open: bool,
    query: String,
    /// The one highlighted row; keyboard and pointer both move it.
    cursor: Option<usize>,
    /// Hand keyboard focus to the filter field once the opening click settles.
    focus_pending: bool,
    /// Scroll the cursor row into view this frame.
    reveal: Option<Option<Align>>,
    /// Frame the picker was last shown on; a picker that skipped a frame
    /// (its page was navigated away from) comes back closed.
    seen_frame: u64,
}

/// A select or combobox. Build with [`Picker::select`] or [`Picker::combobox`],
/// then [`Picker::show`] returns the index picked this frame, if any.
pub struct Picker<'a> {
    id: Id,
    face: &'a str,
    swatch: Option<(Color32, Color32)>,
    choices: &'a [Choice<'a>],
    selected: Option<usize>,
    filter_hint: Option<&'a str>,
    width: Option<f32>,
    note: Option<&'a str>,
}

impl<'a> Picker<'a> {
    /// A short fixed list. `face` is the closed trigger's label.
    pub fn select(
        id: Id, face: &'a str, choices: &'a [Choice<'a>], selected: Option<usize>,
    ) -> Self {
        Self {
            id,
            face,
            swatch: None,
            choices,
            selected,
            filter_hint: None,
            width: None,
            note: None,
        }
    }

    /// A long list with a filter field showing `hint` while empty.
    pub fn combobox(
        id: Id, face: &'a str, choices: &'a [Choice<'a>], selected: Option<usize>, hint: &'a str,
    ) -> Self {
        Self { filter_hint: Some(hint), ..Self::select(id, face, choices, selected) }
    }

    /// Two-tone swatch shown on the closed trigger.
    pub fn swatch(mut self, swatch: (Color32, Color32)) -> Self {
        self.swatch = Some(swatch);
        self
    }

    /// Fix the popover width instead of measuring every row (long lists).
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Quiet status line under the rows, such as a loading notice.
    pub fn note(mut self, note: Option<&'a str>) -> Self {
        self.note = note;
        self
    }

    pub fn show(self, ui: &mut Ui, c: &Ctl) -> Option<usize> {
        let ctx = ui.ctx().clone();
        let mut st: PickerState = ctx.data_mut(|d| d.get_temp(self.id)).unwrap_or_default();
        let mut picked = None;
        let frame = ctx.cumulative_frame_nr();
        st.open &= frame.saturating_sub(st.seen_frame) <= 1;
        st.seen_frame = frame;

        // Input phase: resolve keys before the trigger or the filter field see
        // them, so Enter picks the highlighted row instead of re-toggling the
        // trigger and arrows move the highlight instead of the text caret.
        let visible = self.visible(&st.query);
        if st.open {
            if !st.cursor.is_some_and(|i| visible.contains(&i)) {
                st.cursor = visible.first().copied();
            }
            let (escape, enter, up, down) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::Escape),
                    i.consume_key(Modifiers::NONE, Key::Enter),
                    i.consume_key(Modifiers::NONE, Key::ArrowUp),
                    i.consume_key(Modifiers::NONE, Key::ArrowDown),
                )
            });
            if escape {
                st.open = false;
            } else if enter {
                picked = st.cursor;
                st.open = picked.is_none();
            } else if (up || down) && !visible.is_empty() {
                let at = st.cursor.and_then(|i| visible.iter().position(|&v| v == i));
                let next = match (at, down) {
                    (None, true) => 0,
                    (None, false) => visible.len() - 1,
                    (Some(n), true) => (n + 1).min(visible.len() - 1),
                    (Some(n), false) => n.saturating_sub(1),
                };
                st.cursor = Some(visible[next]);
                st.reveal = Some(None);
            }
        }

        let (anchor, clicked) = picker_trigger(ui, c, self.id, self.face, self.swatch, st.open);
        if clicked {
            st.open = !st.open;
            if st.open {
                st.query.clear();
                st.cursor = self.selected;
                st.focus_pending = self.filter_hint.is_some();
                st.reveal = Some(Some(Align::Center));
            }
        }

        if st.open {
            // A cleared query (fresh open) shows every choice again.
            let visible = if clicked { self.visible("") } else { visible };
            let pop_w = self
                .width
                .unwrap_or_else(|| self.measured_width(ui, &c.on_card()))
                .max(anchor.width());
            if let Some(hit) = self.show_popover(&ctx, c, &mut st, &visible, anchor, pop_w) {
                picked = Some(hit);
                st.open = false;
            }
        }

        ctx.data_mut(|d| d.insert_temp(self.id, st));
        picked
    }

    /// Indices of the choices matching `query`, in list order.
    fn visible(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        (0..self.choices.len())
            .filter(|&i| {
                let ch = &self.choices[i];
                q.is_empty()
                    || ch.label.to_lowercase().contains(&q)
                    || ch.meta.is_some_and(|m| m.to_lowercase().contains(&q))
            })
            .collect()
    }

    fn any_lead(&self) -> bool {
        self.choices
            .iter()
            .any(|ch| !matches!(ch.lead, RowLead::None))
    }

    /// Popover width that fits the widest row.
    fn measured_width(&self, ui: &Ui, rows: &Ctl) -> f32 {
        let lead = self.any_lead() || rows.ctrl.menu_check == MenuCheck::Leading;
        let check = rows.ctrl.menu_check == MenuCheck::Trailing;
        let widest = self
            .choices
            .iter()
            .map(|ch| {
                let label = measure(ui, ch.label, LABEL_SIZE, LABEL_LH, Weight::Regular, false);
                let meta = ch.meta.map_or(0.0, |m| {
                    META_GAP + measure(ui, m, META_SIZE, 16.0, Weight::Regular, false)
                });
                label + meta
            })
            .fold(0.0_f32, f32::max);
        (OVERLAY_PAD * 2.0
            + ROW_PAD_X * 2.0
            + if lead { ROW_LEAD_W } else { 0.0 }
            + widest
            + if check { ROW_CHECK_W } else { 0.0 })
        .ceil()
    }

    /// Height of the rows, headings, and separators for `visible`.
    fn list_height(&self, rows: &Ctl, visible: &[usize]) -> f32 {
        let mut h = 0.0;
        let mut group = None;
        for (n, &idx) in visible.iter().enumerate() {
            let g = self.choices[idx].group;
            if group != Some(g) {
                if n > 0 {
                    h += SEPARATOR_H;
                }
                if !g.is_empty() {
                    h += SECTION_H;
                }
                group = Some(g);
            }
            h += rows.ctrl.menu_density.row_h();
        }
        if visible.is_empty() {
            h += SECTION_H;
        }
        if self.note.is_some() {
            h += SECTION_H;
        }
        h
    }

    fn show_popover(
        &self, ctx: &egui::Context, c: &Ctl, st: &mut PickerState, visible: &[usize], anchor: Rect,
        pop_w: f32,
    ) -> Option<usize> {
        let rows = c.on_card();
        let row_h = rows.ctrl.menu_density.row_h();
        let any_lead = self.any_lead();
        let (max_list_h, filter_h) = match self.filter_hint {
            Some(_) => (COMBOBOX_MAX_LIST_H, InputSize::Compact.height() + Space::S4.pts()),
            None => (SELECT_MAX_LIST_H, 0.0),
        };

        // Measurement and placement: open below the trigger, sharing whichever
        // edge keeps the panel on the trigger's side of the window; flip above
        // when the list would run off the bottom.
        let screen = ctx.content_rect();
        let est_h = self.list_height(&rows, visible).min(max_list_h) + filter_h + OVERLAY_PAD * 2.0;
        let x = if anchor.center().x > screen.center().x {
            anchor.right() - pop_w
        } else {
            anchor.left()
        }
        .clamp(
            screen.left() + SCREEN_INSET,
            (screen.right() - SCREEN_INSET - pop_w).max(screen.left() + SCREEN_INSET),
        );
        let below = anchor.bottom() + POPOVER_GAP;
        let above = anchor.top() - POPOVER_GAP - est_h;
        let y = if below + est_h > screen.bottom() - SCREEN_INSET
            && above >= screen.top() + SCREEN_INSET
        {
            above
        } else {
            below
        };

        // The click that opens the popover also tells egui to drop focus from
        // anything not under the pointer, so hand focus to the filter field on
        // the first frame that carries no press or click.
        let focus =
            st.focus_pending && !ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_click());
        st.focus_pending &= !focus;
        if st.focus_pending {
            ctx.request_repaint();
        }
        let pointer_moved = ctx.input(|i| i.pointer.is_moving());
        let reveal = st.reveal.take();

        let (hit, resp) =
            overlay_area(ctx, c, self.id.with("popover"), pos2(x, y), pop_w, |ui, w| {
                if let Some(hint) = self.filter_hint {
                    TextInput::new(rows.cs, rows.el(), rows.input, &mut st.query)
                        .size(InputSize::Compact)
                        .ground(rows.ground)
                        .leading(phosphor::SEARCH)
                        .hint(hint)
                        .clearable(true)
                        .request_focus(focus)
                        .id(self.id.with("filter"))
                        .show(ui, w);
                    ui.add_space(Space::S4.pts());
                }

                let mut hit = None;
                // The list owns its height up to the cap, then scrolls.
                ScrollView::vertical(rows.cs, rows.el(), self.id.with("scroll"))
                    .extent(Extent::UpTo(max_list_h))
                    .content_hint(self.list_height(&rows, visible))
                    .ground(rows.el().surface.card_fill(rows.cs))
                    .show(ui, |ui, port| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let lw = ui.available_width();
                        let mut group = None;
                        for (n, &idx) in visible.iter().enumerate() {
                            let ch = &self.choices[idx];
                            if group != Some(ch.group) {
                                if n > 0 {
                                    menu_separator(ui, &rows, lw);
                                }
                                if !ch.group.is_empty() {
                                    menu_section_label(ui, &rows, lw, ch.group);
                                }
                                group = Some(ch.group);
                            }
                            let (rect, _) = ui.allocate_exact_size(vec2(lw, row_h), Sense::hover());
                            if st.cursor == Some(idx) {
                                if let Some(align) = reveal {
                                    // Opening centers the current choice;
                                    // arrowing moves the least.
                                    port.reveal_with(rect, align.map(|_| RevealPlacement::Center));
                                }
                            }
                            // Long lists (every installed font) only pay for the
                            // rows on screen.
                            if !ui.is_rect_visible(rect) {
                                continue;
                            }
                            let resp =
                                ui.interact(rect, self.id.with(("row", idx)), Sense::click());
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                if pointer_moved {
                                    st.cursor = Some(idx);
                                }
                            }
                            let mut row =
                                MenuRow::choice(&rows, ch.label, self.selected == Some(idx))
                                    .lead(ch.lead);
                            row.lead_col |= any_lead;
                            if let Some(meta) = ch.meta {
                                row = row.trail(RowTrail::Meta(meta));
                            }
                            paint_menu_row(ui, &rows, rect, &row, st.cursor == Some(idx));
                            if resp.clicked() {
                                hit = Some(idx);
                            }
                        }
                        if visible.is_empty() {
                            menu_section_label(ui, &rows, lw, "NO MATCHES");
                        }
                        if let Some(note) = self.note {
                            menu_section_label(ui, &rows, lw, note);
                        }
                    });
                hit
            });

        if hit.is_none() && popover_dismissed(ctx, &resp, anchor) {
            st.open = false;
        }
        hit
    }
}

/// A press outside both the popover and its trigger closes the popover; a
/// press on the trigger is left for the trigger to toggle.
fn popover_dismissed(ctx: &egui::Context, popover: &egui::Response, anchor: Rect) -> bool {
    ctx.input(|i| i.pointer.any_pressed())
        && !popover.contains_pointer()
        && !ctx
            .pointer_interact_pos()
            .is_some_and(|p| anchor.contains(p))
}
