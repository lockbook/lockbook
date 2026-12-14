//! How a thread draws: each turn's sender in the margin beside what they asked, the work under
//! a fold, the answer, and the message box.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use chrono::{DateTime, Local};
use egui::scroll_area::ScrollBarVisibility;
use egui::style::ScrollAnimation;
use egui::{
    Align, Align2, Color32, FontId, Layout, Modifiers, Order, Pos2, Response, RichText, ScrollArea,
    Sense, Shape, Stroke, Ui, UiBuilder, pos2, vec2,
};
use lb_thread::render::{Step, Tool, duration, model_name};

use super::*;
use crate::style::{
    HOVER_ANIM_SECS, Radius, STROKE_HAIRLINE, Space, TIP_MARGIN, Theme, ThemeExt as _, TypeRole,
    canvas_overlay_frame, context_menu, paint_plate, phosphor, phosphor_font_id, place_at,
    sense_click, tip_card_placed, tip_text,
};
use crate::tab::ExtendedOutput as _;
use crate::theme::palette_v2::Palette;
use crate::widgets::GlyphonLabel;
use crate::widgets::glyphon_label::TextOverflow;

/// The margin the sender's name sits in, and its gap to the column.
const GUTTER: f32 = 96.0;
const GAP: f32 = 16.0;
/// The widest the column of messages gets.
const COLUMN: f32 = 680.0;
/// Below this the margin goes, and names sit above their messages.
const NARROW: f32 = 560.0;
const EDGE: f32 = 16.0;
/// How far the work under a fold sits in from the column.
const INDENT: f32 = 20.0;
const TURN_GAP: f32 = 28.0;

const PROMPT_SIZE: f32 = 15.0;
const TRACE_SIZE: f32 = 13.0;
const PLATE_PAD: egui::Vec2 = vec2(14.0, 9.0);

const BOX_PAD: f32 = 14.0;
const BOX_TEXT_MAX: f32 = 220.0;
const TOOLBAR: f32 = 28.0;
const WAITING_ROW: f32 = 24.0;

const RAIL: f32 = 20.0;
const MARK: egui::Vec2 = vec2(8.0, 2.0);
const MARK_GROWN: f32 = 14.0;
const MARK_REACH: usize = 3;
const MARK_PITCH: f32 = 10.0;
const MARK_CARD: f32 = 280.0;

/// Where the column of messages sits.
struct Lay {
    left: f32,
    width: f32,
    narrow: bool,
}

#[derive(Clone)]
enum Pick {
    Folder,
    Harness(Harness),
    Permission(Option<&'static str>),
    Model(Option<String>),
    Effort(Option<String>),
}

/// What a frame of the thread tells a platform's text system about the message box.
#[derive(Default)]
pub struct Shown {
    /// Where the text is, which is all of the tab that text system takes touches on.
    pub text_rect: Option<Rect>,
    pub selection_updated: bool,
    pub text_updated: bool,
}

impl Thread {
    pub fn show(&mut self, ui: &mut Ui) -> Shown {
        self.text_rect = None;
        self.show_frame(ui);
        // sending empties the box and a kept draft fills it without a key from the platform,
        // whose text view would otherwise go on holding what it had
        let now =
            (self.composer.renderer.buffer.current.seq, self.composer.renderer.text_seq);
        let was = std::mem::replace(&mut self.reported, now);
        Shown {
            text_rect: self.text_rect,
            selection_updated: now.0 != was.0,
            text_updated: now.1 != was.1,
        }
    }

    fn show_frame(&mut self, ui: &mut Ui) {
        if let Some(forked) = self.pump_frame() {
            ui.ctx().open_file(forked, true);
        }
        let t = ui.ctx().get_lb_theme();
        let now = Local::now().timestamp_millis();
        let full = ui.available_rect_before_wrap();
        if self.in_card {
            self.show_card_preview(ui, &t, full, now);
            return;
        }
        let host = self.host();
        let elsewhere = matches!(host, Host::Elsewhere { .. });

        let narrow = full.width() < NARROW;
        let margin = if narrow { 0.0 } else { GUTTER + GAP };
        let width = (full.width() - 2.0 * EDGE - margin).clamp(120.0, COLUMN);
        // centered where the margin fits beside it, otherwise hard against the margin
        let left = full.left() + ((full.width() - width) / 2.0).max(EDGE + margin);
        let lay = Lay { left, width, narrow };

        // the message box takes its keys before anything is laid out, so it grows this frame
        let composer_id = self.salt.with("thread_composer");
        let mut send = false;
        if !self.embedded && !elsewhere && self.reviewing.is_none() {
            if !self.initialized || ui.memory(|m| m.focused().is_none()) {
                ui.memory_mut(|m| m.request_focus(composer_id));
            }
            send = self.handle_composer_input(ui.ctx(), composer_id);
        }
        self.initialized = true;

        let text_width = lay.width - 2.0 * BOX_PAD;
        let text_height = self
            .composer
            .measure_height(text_width)
            .clamp(self.composer.row_height(), BOX_TEXT_MAX);
        let box_height = match elsewhere {
            true => Space::Sm.pts() + TOOLBAR + Space::Sm.pts(),
            false => BOX_PAD + text_height + Space::Sm.pts() + TOOLBAR + Space::Sm.pts(),
        };
        let box_rect = Rect::from_min_size(
            pos2(lay.left, full.bottom() - EDGE - box_height),
            vec2(lay.width, box_height),
        );
        let notes = self.queue.len()
            + usize::from(self.error.is_some())
            + usize::from(self.asking.is_some())
            + self.approvals.len();
        let notes_height = notes as f32 * WAITING_ROW;
        let turns = match self.embedded {
            true => full,
            false => Rect::from_min_max(
                full.min,
                pos2(full.right(), box_rect.top() - Space::Sm.pts() - notes_height),
            ),
        };

        self.show_turns(ui, &t, &lay, turns, now);
        if !self.embedded {
            let notes =
                Rect::from_min_size(pos2(lay.left, turns.bottom()), vec2(lay.width, notes_height));
            self.show_notes(ui, &t, notes);
            match host {
                Host::Elsewhere { by, .. } => self.show_fork(ui, &t, box_rect, &by),
                _ => {
                    self.show_box(ui, &t, box_rect, text_height, composer_id, send);
                    self.composer.show_completions(ui);
                }
            }
        }
    }

    /// Compact, non-interactive `Presentation::Card` preview for folder grids:
    /// inherits the card's surface transparently (no dark top band, no ScrollArea)
    /// and scales typography down to match `MdLayout::card()`.
    fn show_card_preview(&self, ui: &mut Ui, t: &Theme, full: Rect, now: i64) {
        if full.width() <= 4.0 || full.height() <= 4.0 {
            return;
        }
        let painter = ui.painter_at(full.intersect(ui.clip_rect()));
        let (ink, dim) = (t.neutral_fg(), t.neutral_fg_secondary());
        let width = full.width();
        let mut y = full.top();

        if self.rows.is_empty() {
            let empty = GlyphonLabel::new("Empty thread", dim)
                .font_size(10.0)
                .max_width(width)
                .build(ui.ctx());
            empty.paint(&painter, pos2(full.left(), y));
            return;
        }

        // Show the most recent turns (up to 2), starting cleanly at the top of the card.
        let start = self.rows.len().saturating_sub(2);
        let bubble_fill = t.wash_toward_neutral_fg(t.neutral_bg_secondary(), 0.05);
        let bubble_pad = vec2(7.0, 4.5);

        for row in &self.rows[start..] {
            if y >= full.bottom() {
                break;
            }
            let view = &row.view;

            // Compact sender caption.
            let sender = GlyphonLabel::new_rich(vec![(view.by.as_str(), true)], dim)
                .font_size(9.0)
                .max_width(width)
                .max_lines(1)
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let sender_h = sender.size.y;
            sender.paint(&painter, pos2(full.left(), y));
            y += sender_h + 3.0;
            if y >= full.bottom() {
                break;
            }

            // Compact prompt pill.
            let prompt_clean = clean_card_markdown(view.prompt.trim(), 4);
            if !prompt_clean.is_empty() {
                let prompt = GlyphonLabel::new(&prompt_clean, ink)
                    .font_size(10.0)
                    .max_width((width - 2.0 * bubble_pad.x).max(24.0))
                    .max_lines(2)
                    .text_overflow(TextOverflow::EndEllipsis)
                    .build(ui.ctx());
                let plate_w = (prompt.size.x + 2.0 * bubble_pad.x).min(width);
                let plate = Rect::from_min_size(
                    pos2(full.left(), y),
                    vec2(plate_w, prompt.size.y + 2.0 * bubble_pad.y),
                );
                painter.rect_filled(plate, egui::CornerRadius::same(5), bubble_fill);
                prompt.paint(&painter, plate.min + bubble_pad);
                y = plate.bottom() + 5.0;
                if y >= full.bottom() {
                    break;
                }
            }

            // Compact answer excerpt (or quiet status line if no answer yet).
            let answer_clean = clean_card_markdown(view.answer.trim(), 4);
            if !answer_clean.is_empty() {
                let ans = GlyphonLabel::new(&answer_clean, dim)
                    .font_size(9.5)
                    .max_width(width)
                    .max_lines(3)
                    .text_overflow(TextOverflow::EndEllipsis)
                    .build(ui.ctx());
                let ans_h = ans.size.y;
                ans.paint(&painter, pos2(full.left(), y));
                y += ans_h + 9.0;
            } else {
                let state = self.state(view, now);
                let took = |until: i64| duration(until - view.started);
                let status = match (state, &view.ended) {
                    (State::Running | State::Sent, _) => format!("Working for {}", took(now)),
                    (State::Quiet, _) => format!("No word since {}", clock(view.last_activity)),
                    (State::Ended(Outcome::Done), Some(end)) => {
                        format!("Worked for {}", took(end.at))
                    }
                    (State::Ended(Outcome::Stopped), Some(end)) if end.steered() => {
                        format!("Worked for {} until the next message", took(end.at))
                    }
                    (State::Ended(Outcome::Stopped), Some(end)) if end.lost() => {
                        format!("Cut off · last heard {}", clock(view.last_activity))
                    }
                    (State::Ended(Outcome::Stopped), Some(end)) => {
                        format!("Stopped after {}", took(end.at))
                    }
                    (State::Ended(Outcome::Failed), Some(end)) => {
                        format!("Failed after {}", took(end.at))
                    }
                    (State::Ended(_), _) => "Ended".to_string(),
                };
                let st = GlyphonLabel::new(&status, dim)
                    .font_size(9.0)
                    .max_width(width)
                    .max_lines(1)
                    .text_overflow(TextOverflow::EndEllipsis)
                    .build(ui.ctx());
                let st_h = st.size.y;
                st.paint(&painter, pos2(full.left(), y));
                y += st_h + 9.0;
            }
        }
    }

    fn show_turns(&mut self, ui: &mut Ui, t: &Theme, lay: &Lay, rect: Rect, now: i64) {
        self.user_scrolled = ui.rect_contains_pointer(rect)
            && ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO);
        let steps = self.take_marker_steps(ui, rect);
        let following = self.following;
        let frame = ui.ctx().cumulative_frame_nr();
        let seek = self
            .seek
            .filter(|seek| frame == seek.1 + 1)
            .map(|seek| seek.0);
        let out = ui
            .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                ScrollArea::vertical()
                    .id_salt(self.salt.with("thread_turns"))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        let origin = ui.cursor().min;
                        let mut marks = Vec::new();
                        let mut y = origin.y + TURN_GAP;
                        if let Some((from, name)) = &self.forked_from {
                            let name = name.as_deref().unwrap_or("another thread");
                            let text = format!(
                                "Forked from {name}. The agent here starts from a record of it."
                            );
                            let note = GlyphonLabel::new(&text, t.neutral_fg_secondary())
                                .font_size(TRACE_SIZE)
                                .max_width(lay.width)
                                .build(ui.ctx());
                            let rect = Rect::from_min_size(pos2(lay.left, y), note.size);
                            let resp = ui.interact(
                                rect,
                                self.salt.with("thread_forked_from"),
                                sense_click(),
                            );
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                ui.ctx().open_file(*from, true);
                            }
                            note.paint(ui.painter(), rect.min);
                            y = rect.bottom() + TURN_GAP;
                        } else if self.rows.is_empty() {
                            let hint = match self.harness().hosted() {
                                true => {
                                    "Send a message to start a session on this device. Anyone \
                                     with the thread can follow it, and fork it to continue on \
                                     theirs."
                                }
                                false => {
                                    "Send a message to start a session with Lockbook's own \
                                     agent, which works on the notes in this folder. Anyone \
                                     with the thread can follow it and send to it, from any \
                                     device."
                                }
                            };
                            let hint = GlyphonLabel::new(hint, t.neutral_fg_secondary())
                                .role(TypeRole::Body)
                                .max_width(lay.width)
                                .build(ui.ctx());
                            y += hint.size.y;
                            hint.paint(ui.painter(), pos2(lay.left, origin.y + TURN_GAP));
                        }
                        let mut running = false;
                        let agent = self.harness().label();
                        for at in 0..self.rows.len() {
                            let state = self.state(&self.rows[at].view, now);
                            running |= matches!(state, State::Running | State::Sent);
                            let id = self.rows[at].view.id;
                            let writing = self.writing.as_ref().filter(|w| w.turn == id);
                            let salt = self.salt.with(id);
                            let cx = Turn { t, lay, state, writing, following, now, salt, agent };
                            if !self.rows[at].view.from_task {
                                marks.push((at, y));
                            }
                            if seek == Some(id) {
                                let top = pos2(lay.left, y - TURN_GAP / 2.0);
                                let top = Rect::from_min_size(top, vec2(lay.width, 1.0));
                                ui.scroll_to_rect_animation(
                                    top,
                                    Some(Align::TOP),
                                    ScrollAnimation::none(),
                                );
                            }
                            y = cx.show(ui, &mut self.rows[at], y) + TURN_GAP;
                        }
                        ui.allocate_rect(
                            Rect::from_min_max(origin, pos2(origin.x + ui.available_width(), y)),
                            Sense::hover(),
                        );
                        if running {
                            // the spinner turns and the clock counts
                            ui.ctx().request_repaint_after(Duration::from_millis(40));
                        }
                        marks
                    })
            })
            .inner;
        let end = out.content_size.y - out.inner_rect.height();
        self.following = out.state.clamped_offset().y >= end - 2.0;
        self.rail(ui, t, rect, out.inner_rect, &out.inner, steps);
    }

    fn rail(
        &mut self, ui: &mut Ui, t: &Theme, rect: Rect, view: Rect, marks: &[(usize, f32)],
        steps: i32,
    ) {
        let n = marks.len();
        let room = rect.height() - 2.0 * EDGE;
        if n == 0 || room <= 0.0 {
            return;
        }
        let frame = ui.ctx().cumulative_frame_nr();
        let landed = view.top() + TURN_GAP / 2.0 + ui.spacing().item_spacing.y;
        let heading = self
            .seek
            .filter(|seek| frame < seek.1 + 3)
            .and_then(|seek| marks.iter().position(|mark| self.rows[mark.0].view.id == seek.0));
        let more = steps.unsigned_abs() as usize;
        let stepped = match (steps.signum(), heading) {
            (0, _) => None,
            (_, Some(at)) => Some(at.saturating_add_signed(steps as isize)),
            (1, None) => marks
                .iter()
                .position(|mark| mark.1 > landed + 1.0)
                .map(|at| at + more - 1),
            (_, None) => marks
                .iter()
                .rposition(|mark| mark.1 < landed - 1.0)
                .map(|at| at.saturating_sub(more - 1)),
        };
        let stepped = stepped.map(|at| at.min(n - 1));

        let pitch = MARK_PITCH.min(room / n as f32);
        let strip = Rect::from_center_size(
            pos2(rect.right() - RAIL / 2.0, rect.center().y),
            vec2(RAIL, pitch * n as f32),
        );
        let resp = hand(ui, strip, self.salt.with("thread_rail"));
        let center = |at: usize| strip.top() + pitch * (at as f32 + 0.5);
        let over = resp
            .interact_pointer_pos()
            .or(resp.hover_pos())
            .map(|at| (((at.y - strip.top()) / pitch) as usize).min(n - 1));
        for (at, mark) in marks.iter().enumerate() {
            let next = marks.get(at + 1).map_or(f32::INFINITY, |next| next.1);
            let showing = mark.1 < view.bottom() && next > view.top();
            let near = over.map_or(0, |over| MARK_REACH.saturating_sub(over.abs_diff(at)));
            let near =
                ui.ctx()
                    .animate_value_with_time(resp.id.with(at), near as f32, HOVER_ANIM_SECS)
                    / MARK_REACH as f32;
            let rest = match showing {
                true => t.neutral_fg_secondary(),
                false => t.neutral_bg_tertiary(),
            };
            let ink = match self.bookmarks.contains(&self.rows[mark.0].view.id) {
                true => t.accent(),
                false => rest.lerp_to_gamma(t.neutral_fg(), near.powi(3)),
            };
            let wide = MARK.x + (MARK_GROWN - MARK.x) * near;
            let right = pos2(strip.right() - Space::Xs.pts(), center(at));
            let tick = Rect::from_min_max(
                right - vec2(wide, MARK.y / 2.0),
                right + vec2(0.0, MARK.y / 2.0),
            );
            ui.painter().rect_filled(tick, MARK.y / 2.0, ink);
        }

        let chosen = over.map(|over| self.rows[marks[over].0].view.id);
        let beside = strip.left() - Space::Xs.pts();
        let fits = beside - rect.left() >= MARK_CARD + 2.0 * Space::Sm.pts();
        if let Some(over) = over.filter(|_| fits && ui.input(|i| !i.any_touches())) {
            self.mark_card(ui, t, pos2(beside, center(over)), rect, &self.rows[marks[over].0].view);
        }
        let sought = match chosen.filter(|_| resp.clicked()) {
            Some(id) if ui.input(|i| i.modifiers.command) => {
                self.bookmark(id);
                None
            }
            Some(id) => Some(id),
            None => stepped.map(|at| self.rows[marks[at].0].view.id),
        };
        if let Some(id) = sought {
            self.seek = Some((id, frame));
            ui.ctx().request_repaint();
        }
    }

    fn mark_card(&self, ui: &Ui, t: &Theme, beside: Pos2, within: Rect, view: &TurnView) {
        let dim = t.neutral_fg_secondary();
        let said: String = view.prompt.chars().take(240).collect();
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        let agent = self.harness().label();
        let agent = match view.model.as_deref() {
            Some(model) => format!("{agent} · {}", model_name(model)),
            None => agent.to_string(),
        };
        let facts = [
            (phosphor::USER, view.by.clone()),
            (phosphor::CHATS, agent),
            (phosphor::CLOCK, clock(view.started)),
        ];
        let key = |held: Modifiers| ui.ctx().format_modifiers(held);
        let click = match self.bookmarks.contains(&view.id) {
            true => "remove the bookmark",
            false => "bookmark",
        };
        let wheel = !cfg!(any(target_os = "ios", target_os = "android"));
        let hints = [
            Some(format!("{} + click to {click}", key(Modifiers::COMMAND))),
            wheel.then(|| format!("{} + scroll by marker", key(Modifiers::ALT))),
        ];
        let rule = |ui: &mut Ui| {
            let (line, _) =
                ui.allocate_exact_size(vec2(MARK_CARD, Space::Sm.pts()), Sense::hover());
            let stroke = Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary());
            ui.painter().hline(line.x_range(), line.center().y, stroke);
        };
        egui::Area::new(self.salt.with("thread_mark_card"))
            .order(Order::Tooltip)
            .fixed_pos(beside)
            .pivot(Align2::RIGHT_CENTER)
            .constrain_to(within)
            .interactable(false)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                canvas_overlay_frame(t, Space::Sm).show(ui, |ui| {
                    ui.set_width(MARK_CARD);
                    ui.add(
                        GlyphonLabel::new(&said, t.neutral_fg())
                            .role(TypeRole::Body)
                            .max_width(MARK_CARD)
                            .text_overflow(TextOverflow::EndEllipsis)
                            .max_lines(2),
                    );
                    rule(ui);
                    for (glyph, fact) in facts {
                        ui.horizontal(|ui| {
                            let glyph = RichText::new(glyph).font(phosphor_font_id(14.0));
                            ui.label(glyph.color(dim));
                            ui.label(TypeRole::Body.rich(fact).color(dim));
                        });
                    }
                    rule(ui);
                    for hint in hints.into_iter().flatten() {
                        ui.label(TypeRole::Body.rich(hint).color(t.neutral()));
                    }
                });
            });
    }

    /// What waits above the message box: what went wrong, access/approval prompts, and queued turns.
    fn show_notes(&mut self, ui: &mut Ui, t: &Theme, rect: Rect) {
        let salt = self.salt;
        let mut row = Rect::from_min_size(rect.min, vec2(rect.width(), WAITING_ROW));
        let draw_note = |ui: &mut Ui, row: &mut Rect, at: usize, text: &str, ink: Color32| -> bool {
            let close = Rect::from_min_size(
                pos2(row.right() - WAITING_ROW, row.top()),
                vec2(WAITING_ROW, WAITING_ROW),
            );
            let label = GlyphonLabel::new(text, ink)
                .font_size(TRACE_SIZE)
                .max_width(row.width() - WAITING_ROW - Space::Xs.pts())
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let top = row.center().y - label.size.y / 2.0;
            label.paint(ui.painter(), pos2(row.left(), top));
            let resp = ui.interact(close, salt.with(("thread_note", at)), sense_click());
            let ink = if resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
            let x = ui
                .painter()
                .layout_no_wrap(phosphor::X.into(), phosphor_font_id(12.0), ink);
            ui.painter().galley(close.center() - x.size() / 2.0, x, ink);
            *row = row.translate(vec2(0.0, WAITING_ROW));
            resp.clicked()
        };

        let mut idx = 0usize;
        if let Some(error) = self.error.clone() {
            if draw_note(ui, &mut row, idx, &error.replace('\n', " "), t.danger()) {
                self.clear_error();
            }
            idx += 1;
        }
        if let Some(asking) = self.asking.clone() {
            let how = if asking.write { "read and write in" } else { "read" };
            let text = format!("Lockbook asks to {how} {}: {}", asking.path, asking.reason);
            if let Some(allow) = self.ask_row(ui, t, row, &text, "access") {
                self.answer_access(allow);
            }
            row = row.translate(vec2(0.0, WAITING_ROW));
            idx += 1;
        }
        let agent = self.harness().label();
        for approval in self.approvals.clone() {
            let text = match &approval.reason {
                Some(reason) => format!("{agent} asks to {}: {reason}", approval.asks),
                None => format!("{agent} asks to {}", approval.asks),
            };
            if let Some(allow) = self.ask_row(ui, t, row, &text, &approval.id) {
                self.approve(&approval.id, allow);
            }
            row = row.translate(vec2(0.0, WAITING_ROW));
            idx += 1;
        }
        let mut removed = None;
        for (at, message) in self.queue.iter().enumerate() {
            let text = format!("Queued: {}", message.replace('\n', " "));
            if draw_note(ui, &mut row, idx + at, &text, t.neutral_fg_secondary()) {
                removed = Some(at);
            }
        }
        if let Some(at) = removed {
            self.remove_queued(at);
        }
    }

    fn ask_row(&mut self, ui: &Ui, t: &Theme, row: Rect, text: &str, key: &str) -> Option<bool> {
        let button_text = |label: &str| {
            ui.painter().layout_no_wrap(
                label.into(),
                FontId::proportional(TRACE_SIZE),
                t.neutral_fg(),
            )
        };
        let button_width = |label: &str| button_text(label).size().x + 2.0 * Space::Sm.pts();
        let room = row.width()
            - button_width("Deny")
            - button_width("Review…").max(button_width("Allow"))
            - 2.0 * Space::Xs.pts()
            - Space::Sm.pts();
        let label = GlyphonLabel::new(&text.replace(['\r', '\n'], " "), t.neutral_fg())
            .font_size(TRACE_SIZE)
            .max_width(room.max(1.0))
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        // Never allow a command directly from a shortened or multi-line preview.
        let review =
            key != "access" && (label.elided || room <= 0.0 || text.contains(['\n', '\r']));
        let positive = if review { "Review…" } else { "Allow" };
        let mut right = row.right();
        let mut answer = None;
        for (label_text, allow) in [("Deny", false), (positive, true)] {
            let (plate, ink) = match allow {
                true => (t.neutral_fg(), t.neutral_bg()),
                false => (t.neutral_bg_tertiary(), t.neutral_fg()),
            };
            let said = ui.painter().layout_no_wrap(
                label_text.into(),
                FontId::proportional(TRACE_SIZE),
                ink,
            );
            let size = vec2(said.size().x + 2.0 * Space::Sm.pts(), WAITING_ROW - Space::Xs.pts());
            let button = Rect::from_center_size(pos2(right - size.x / 2.0, row.center().y), size);
            let resp = ui.interact(button, self.salt.with(("thread_ask", key, label_text)), sense_click());
            ui.painter()
                .rect_filled(button, Radius::Control.corner(), plate);
            ui.painter()
                .galley(button.center() - said.size() / 2.0, said, ink);
            if resp.clicked() {
                if review && allow {
                    self.reviewing = Some(key.to_owned());
                } else {
                    answer = Some(allow);
                }
            }
            right = button.left() - Space::Xs.pts();
        }
        let at = pos2(row.left(), row.center().y - label.size.y / 2.0);
        let said = Rect::from_min_size(at, label.size);
        let whole = ui.interact(said, self.salt.with(("thread_ask_said", key)), Sense::hover());
        if !review {
            tip_text(ui.ctx(), &whole, text);
        }
        label.paint(ui.painter(), at);
        if self.reviewing.as_deref() == Some(key) {
            let size = ui.ctx().content_rect().size();
            let modal =
                egui::Modal::new(self.salt.with(("thread_review", key))).show(ui.ctx(), |ui| {
                    ui.set_width((size.x - 2.0 * EDGE).clamp(120.0, COLUMN));
                    ui.heading("Review request");
                    ui.separator();
                    ScrollArea::vertical()
                        .max_height(size.y * 0.6)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(text).monospace())
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Deny").clicked() {
                            answer = Some(false);
                        }
                        if ui.button("Allow").clicked() {
                            answer = Some(true);
                        }
                    });
                });
            if answer.is_some() || modal.should_close() {
                self.reviewing = None;
            }
        }
        answer
    }

    fn show_box(
        &mut self, ui: &mut Ui, t: &Theme, rect: Rect, text_height: f32, composer_id: Id,
        send_key: bool,
    ) {
        paint_plate(ui, rect, Radius::Surface.corner(), t.neutral_bg(), t.neutral_bg_tertiary());

        // the text's rect is also its clip, so it runs on through the gap above the toolbar:
        // ending at the last line's box, it cut that line's descenders
        // (text taller than the box gets scrolls within its own rect, and is cut at its edge)
        let gap = if text_height < BOX_TEXT_MAX { Space::Sm.pts() } else { 0.0 };
        let text_rect = Rect::from_min_size(
            rect.min + vec2(BOX_PAD, BOX_PAD),
            vec2(rect.width() - 2.0 * BOX_PAD, text_height + gap),
        );
        self.composer.show(ui, text_rect, composer_id);
        self.text_rect = Some(text_rect);
        let keying = self.is_keying();
        let typed = !self.composer.renderer.buffer.current.text.trim().is_empty();
        if self.composer.renderer.buffer.current.text.is_empty() {
            let row = self.composer.row_height();
            let hint_text = match (keying, self.is_keyless()) {
                (true, true) => "Paste your Anthropic API key",
                (true, false) => "Paste your Anthropic API key (Esc to go back)",
                (false, _) => "Message this thread",
            };
            let hint = ui.painter().layout_no_wrap(
                hint_text.into(),
                FontId::proportional(row * 0.85),
                t.neutral(),
            );
            let top = text_rect.top() + (row - hint.size().y) / 2.0;
            ui.painter()
                .galley(pos2(text_rect.left(), top), hint, t.neutral());
        }

        let bar = Rect::from_min_max(
            pos2(
                rect.left() + BOX_PAD - Space::Sm.pts(),
                rect.bottom() - Space::Sm.pts() - TOOLBAR,
            ),
            pos2(rect.right() - Space::Sm.pts(), rect.bottom() - Space::Sm.pts()),
        );

        // send, and stop beside it while a turn of mine runs
        let side = vec2(TOOLBAR, TOOLBAR);
        let send_rect = Rect::from_min_size(pos2(bar.right() - TOOLBAR, bar.top()), side);
        let stop_rect = send_rect.translate(vec2(-TOOLBAR - Space::Xs.pts(), 0.0));
        let running = self.is_running;
        let dir = self.dir();
        let begun = self.buffer.session().is_some();
        let harness = self.harness();
        let can_send = typed && dir.is_some();

        let send_resp = ui.interact(send_rect, self.salt.with("thread_send"), sense_click());
        let (plate, ink) = match can_send {
            true => (t.neutral_fg(), t.neutral_bg()),
            false => (t.neutral_bg_tertiary(), t.neutral()),
        };
        ui.painter()
            .rect_filled(send_rect, Radius::Control.corner(), plate);
        let arrow =
            ui.painter()
                .layout_no_wrap(phosphor::ARROW_UP.into(), phosphor_font_id(15.0), ink);
        ui.painter()
            .galley(send_rect.center() - arrow.size() / 2.0, arrow, ink);
        let tip = match (dir.is_some(), running) {
            (false, _) => "Choose a folder for turns to run in first",
            (true, true) => "Send when my turn ends",
            (true, false) => "Send",
        };
        tip_text(ui.ctx(), &send_resp, tip);

        if running {
            let stop = ui.interact(stop_rect, self.salt.with("thread_stop"), sense_click());
            let plate = match stop.hovered() {
                true => t.neutral_bg_tertiary(),
                false => t.neutral_bg_secondary(),
            };
            ui.painter()
                .rect_filled(stop_rect, Radius::Control.corner(), plate);
            let square = Rect::from_center_size(stop_rect.center(), vec2(9.0, 9.0));
            ui.painter().rect_filled(square, 2, t.danger());
            tip_text(ui.ctx(), &stop, "Stop my turn");
            if stop.clicked() {
                self.stop();
            }
        }

        // where turns run and with what, at the left
        // up to stop while it's there, and to send otherwise
        let beside = if running { stop_rect } else { send_rect };
        let pickers =
            Rect::from_min_max(bar.min, pos2(beside.left() - Space::Sm.pts(), bar.max.y));
        let prefs = self.prefs.clone();
        let folder = dir.as_ref().map(|dir| {
            let name = dir.file_name().unwrap_or(dir.as_os_str());
            name.to_string_lossy().to_string()
        });
        fn chosen<'a>(options: &'a [(String, Option<String>)], now: &Option<String>) -> Option<&'a str> {
            options
                .iter()
                .find(|(_, value)| value == now)
                .filter(|(_, value)| value.is_some())
                .map(|(label, _)| label.as_str())
        }
        let models = self.model_options();
        let efforts = self.effort_options();
        let (permissions, _) = self.permission_options();
        // a narrow box has no room for long names beside send: they give way, longest first
        let [folder_label, harness_label, model_label, effort_label] = fit(
            ui,
            pickers.width(),
            [
                (folder.as_deref().unwrap_or("Choose folder"), true),
                (harness.label(), false),
                (chosen(&models, &prefs.model).unwrap_or("Model"), false),
                (chosen(&efforts, &prefs.effort).unwrap_or("Thinking"), false),
            ],
        );
        let (picked, _) = place_at(ui, pickers, Layout::left_to_right(Align::Center), |ui| {
            let mut picked = None;

            let ink = if folder.is_some() { t.neutral_fg_secondary() } else { t.accent() };
            let resp = chip(ui, t, Some(phosphor::FOLDER), &folder_label, ink);
            let tip = match &dir {
                Some(dir) if !harness.hosted() => {
                    format!("Lockbook's agent works on the notes in {}", dir.display())
                }
                Some(dir) if begun => format!("This thread's session works in {}", dir.display()),
                Some(dir) => format!("The session will work in {}", dir.display()),
                None => "The folder on this device that the session works in".to_string(),
            };
            tip_text(ui.ctx(), &resp, tip);
            // Lockbook's own works where the thread is, and asks leave for nothing: there's
            // nothing of either to choose
            let choice = harness.hosted().then(|| {
                context_menu::show_click(&resp, t, |entries| {
                    // a session stays in the folder it began in
                    if !begun {
                        entries.item(phosphor::FOLDER_OPEN, "Choose folder…", Pick::Folder);
                        entries.separator();
                    }
                    // Pi asks leave for nothing, whatever it's told
                    if harness == Harness::Pi {
                        let (label, value) = PERMISSIONS[2];
                        entries.item(phosphor::CHECK, label, Pick::Permission(value));
                        return;
                    }
                    for (label, value) in permissions.iter().copied() {
                        let pick = Pick::Permission(value);
                        match prefs.permission.as_deref() == value {
                            true => entries.item(phosphor::CHECK, label, pick),
                            false => entries.item_plain(label, pick),
                        }
                    }
                })
            });
            picked = picked.or(choice.flatten());

            // a session stays with the harness that began it
            let resp = chip(ui, t, None, &harness_label, t.neutral_fg_secondary());
            if begun {
                tip_text(
                    ui.ctx(),
                    &resp,
                    format!("{} runs this thread's session", harness.label()),
                );
            } else {
                let choice = context_menu::show_click(&resp, t, |entries| {
                    // those this kind of device can run
                    for option in Harness::ALL.into_iter().filter(|option| option.runs_here()) {
                        match option == harness {
                            true => {
                                entries.item(phosphor::CHECK, option.label(), Pick::Harness(option))
                            }
                            false => entries.item_plain(option.label(), Pick::Harness(option)),
                        }
                    }
                });
                picked = picked.or(choice);
            }

            let resp = chip(ui, t, None, &model_label, t.neutral_fg_secondary());
            let choice = context_menu::show_click(&resp, t, |entries| {
                for (label, value) in &models {
                    match prefs.model == *value {
                        true => entries.item(phosphor::CHECK, label.as_str(), Pick::Model(value.clone())),
                        false => entries.item_plain(label.as_str(), Pick::Model(value.clone())),
                    }
                }
            });
            picked = picked.or(choice);

            let resp = chip(ui, t, None, &effort_label, t.neutral_fg_secondary());
            let choice = context_menu::show_click(&resp, t, |entries| {
                for (label, value) in &efforts {
                    match prefs.effort == *value {
                        true => entries.item(phosphor::CHECK, label.as_str(), Pick::Effort(value.clone())),
                        false => entries.item_plain(label.as_str(), Pick::Effort(value.clone())),
                    }
                }
            });
            picked.or(choice)
        });
        let owned = |value: Option<&str>| value.map(str::to_string);
        match picked {
            Some(Pick::Folder) => self.pick_folder(),
            // each harness has models of its own
            Some(Pick::Harness(picked)) if picked != harness => self.set_prefs(ThreadPrefs {
                harness: Some(picked.name().to_string()),
                model: None,
                permission: None,
                ..prefs
            }),
            Some(Pick::Harness(_)) => {}
            Some(Pick::Permission(value)) => {
                self.set_prefs(ThreadPrefs { permission: owned(value), ..prefs })
            }
            Some(Pick::Model(value)) => self.select_model(value),
            Some(Pick::Effort(value)) => {
                self.set_prefs(ThreadPrefs { effort: value, ..prefs })
            }
            None => {}
        }

        if send_key || send_resp.clicked() {
            if can_send {
                let text = self.take_message();
                if keying {
                    self.submit_api_key(text);
                } else {
                    self.send(text);
                }
            } else if typed {
                self.set_error("Choose a folder for turns to run in.".into());
            }
        }
    }
}

impl Thread {
    /// What stands in for the message box where the session is another device's: whose it is,
    /// and the way to continue from here.
    fn show_fork(&mut self, ui: &mut Ui, t: &Theme, rect: Rect, by: &str) {
        paint_plate(ui, rect, Radius::Surface.corner(), t.neutral_bg(), t.neutral_bg_tertiary());
        let inner = rect.shrink2(vec2(BOX_PAD, Space::Sm.pts()));

        let label = if self.is_forking { "Forking…" } else { "Fork to continue here" };
        let ink = t.neutral_bg();
        let text = ui
            .painter()
            .layout_no_wrap(label.into(), FontId::proportional(TRACE_SIZE), ink);
        let width = text.size().x + 2.0 * Space::Sm.pts();
        let button =
            Rect::from_min_size(pos2(inner.right() - width, inner.top()), vec2(width, TOOLBAR));
        let resp = ui.interact(button, self.salt.with("thread_fork"), sense_click());
        ui.painter()
            .rect_filled(button, Radius::Control.corner(), t.neutral_fg());
        ui.painter()
            .galley(button.center() - text.size() / 2.0, text, ink);
        tip_text(
            ui.ctx(),
            &resp,
            "Begins a new thread on this device, whose agent starts from a record of this one",
        );
        if resp.clicked() {
            self.fork();
        }

        let whose = if by.is_empty() {
            "This session is on another device.".to_string()
        } else {
            format!("This session is hosted by {by} on another device.")
        };
        let whose = GlyphonLabel::new(&whose, t.neutral_fg_secondary())
            .font_size(TRACE_SIZE)
            .max_width(button.left() - Space::Sm.pts() - inner.left())
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let top = inner.center().y - whose.size.y / 2.0;
        whose.paint(ui.painter(), pos2(inner.left(), top));
    }
}

/// A picker in the message box: what's chosen, and a caret.
/// A chip's width around a label, as [`chip`] lays it out.
fn chip_width(ui: &Ui, label: &str, icon: bool) -> f32 {
    let ink = Color32::PLACEHOLDER;
    let painter = ui.painter();
    let wide = |text: &str, font: FontId| painter.layout_no_wrap(text.into(), font, ink).size().x;
    let (pad, gap) = (Space::Sm.pts(), Space::Xs.pts());
    let lead = if icon { wide(phosphor::FOLDER, phosphor_font_id(14.0)) + gap } else { 0.0 };
    let caret = wide(phosphor::CARET_DOWN, phosphor_font_id(10.0));
    pad + lead + wide(label, FontId::proportional(TRACE_SIZE)) + gap + caret + pad
}

/// The labels of a row of chips, cut to fit `width` between them: a name with its provider
/// loses the provider first, then the longest label loses its end, a letter at a time.
fn fit<const N: usize>(ui: &Ui, width: f32, labels: [(&str, bool); N]) -> [String; N] {
    let icons = labels.map(|(_, icon)| icon);
    let mut labels = labels.map(|(label, _)| match label.chars().count() > 28 {
        true => label.chars().take(27).chain(['…']).collect(),
        false => label.to_string(),
    });
    let over = |labels: &[String; N]| {
        let row: f32 = (0..N).map(|at| chip_width(ui, &labels[at], icons[at])).sum();
        row > width
    };
    if over(&labels) {
        for label in &mut labels {
            if let Some((name, _provider)) = label.split_once(" · ") {
                *label = name.to_string();
            }
        }
    }
    while over(&labels) {
        let longest = (0..N)
            .max_by_key(|at| labels[*at].chars().count())
            .unwrap_or_default();
        let kept = labels[longest].chars().count().saturating_sub(2);
        if kept < 3 {
            break;
        }
        labels[longest] = labels[longest].chars().take(kept).chain(['…']).collect();
    }
    labels
}

fn chip(ui: &mut Ui, t: &Theme, icon: Option<&'static str>, label: &str, ink: Color32) -> Response {
    let pad = Space::Sm.pts();
    let gap = Space::Xs.pts();
    let label = label.to_string();
    let painter = ui.painter().clone();
    let icon = icon.map(|icon| painter.layout_no_wrap(icon.into(), phosphor_font_id(14.0), ink));
    let text = painter.layout_no_wrap(label, FontId::proportional(TRACE_SIZE), ink);
    let caret = painter.layout_no_wrap(phosphor::CARET_DOWN.into(), phosphor_font_id(10.0), ink);
    let lead = icon.as_ref().map_or(0.0, |icon| icon.size().x + gap);
    let width = pad + lead + text.size().x + gap + caret.size().x + pad;

    let (rect, resp) = ui.allocate_exact_size(vec2(width, TOOLBAR), sense_click());
    if resp.hovered() || context_menu::is_open(&resp) {
        painter.rect_filled(rect, Radius::Control.corner(), t.neutral_bg_secondary());
    }
    let mut x = rect.left() + pad;
    let mut put = |galley: std::sync::Arc<egui::Galley>, after: f32| {
        let top = rect.center().y - galley.size().y / 2.0;
        let width = galley.size().x;
        painter.galley(pos2(x, top), galley, ink);
        x += width + after;
    };
    if let Some(icon) = icon {
        put(icon, gap);
    }
    put(text, gap);
    put(caret, 0.0);
    resp
}

/// What drawing one turn takes besides the turn.
struct Turn<'a> {
    t: &'a Theme,
    lay: &'a Lay,
    state: State,
    /// The part of this turn's reply being written now.
    writing: Option<&'a Writing>,
    /// The view sits at the newest line.
    following: bool,
    now: i64,
    salt: Id,
    /// The harness that runs the thread's turns, as people call it.
    agent: &'static str,
}

impl Turn<'_> {
    /// Draws the turn from `top` down and returns where it ends.
    fn show(&self, ui: &mut Ui, row: &mut Row, top: f32) -> f32 {
        let (t, lay) = (self.t, self.lay);
        let view = &row.view;
        let (ink, dim) = (t.neutral_fg(), t.neutral_fg_secondary());
        let running = self.state == State::Running;
        let mut y = top;

        // who sent it, in the margin, or above where there's no margin
        let name = GlyphonLabel::new_rich(vec![(view.by.as_str(), true)], ink)
            .font_size(TRACE_SIZE)
            .build(ui.ctx());
        let name_size = name.size;
        let line = PROMPT_SIZE * 1.4;
        let name_at = match lay.narrow {
            true => pos2(lay.left, y),
            false => {
                pos2(lay.left - GAP - name_size.x, y + PLATE_PAD.y + (line - name_size.y) / 2.0)
            }
        };
        if lay.narrow {
            y += name_size.y + Space::Xs.pts();
        }

        let prompt = GlyphonLabel::new(&view.prompt, ink)
            .font_size(PROMPT_SIZE)
            .max_width(lay.width - 2.0 * PLATE_PAD.x)
            .build(ui.ctx());
        let plate = Rect::from_min_size(pos2(lay.left, y), prompt.size + 2.0 * PLATE_PAD);
        let name_rect = Rect::from_min_size(name_at, name_size);
        let hit = ui.interact(plate.union(name_rect), self.salt.with("message"), Sense::hover());
        ui.painter()
            .rect_filled(plate, Radius::Surface.corner(), t.neutral_bg_secondary());
        prompt.paint(ui.painter(), plate.min + PLATE_PAD);
        name.paint(ui.painter(), name_at);
        if running {
            let center = match lay.narrow {
                true => pos2(name_rect.right() + Space::Sm.pts() + 6.0, name_rect.center().y),
                false => pos2(name_rect.left() - Space::Sm.pts() - 6.0, name_rect.center().y),
            };
            spinner(ui, t, center);
        }
        self.card(ui, &hit, plate, view);
        y = plate.bottom() + Space::Sm.pts();

        // the fold: open while the turn runs, folded once it ends unless the reader is in it
        if running {
            row.fold.lingering = true;
        } else if row.fold.lingering {
            let reading = ui.rect_contains_pointer(row.trace) || !self.following;
            row.fold.lingering = reading;
        }
        let open = row.fold.chosen.unwrap_or(row.fold.lingering);

        // an answer is only the last thing said; with more being written it was a remark
        let live = self
            .writing
            .filter(|writing| !writing.text.trim().is_empty());
        let remark = live
            .filter(|_| !view.answer.is_empty())
            .map(|_| view.answer.as_str());
        let thought = live.filter(|writing| writing.thinking);
        let has_work = !view.steps.is_empty() || remark.is_some() || thought.is_some();

        let took = |until: i64| duration(until - view.started);
        let label = match (self.state, &view.ended) {
            (State::Running | State::Sent, _) => format!("Working for {}", took(self.now)),
            (State::Quiet, _) => format!("No word since {}", clock(view.last_activity)),
            (State::Ended(Outcome::Done), Some(end)) => format!("Worked for {}", took(end.at)),
            (State::Ended(Outcome::Stopped), Some(end)) if end.steered() => {
                format!("Worked for {} until the next message", took(end.at))
            }
            (State::Ended(Outcome::Stopped), Some(end)) if end.lost() => {
                format!("Cut off when its session closed · last heard {}", clock(view.last_activity))
            }
            (State::Ended(Outcome::Stopped), Some(end)) => {
                format!("Stopped after {}", took(end.at))
            }
            (State::Ended(Outcome::Failed), Some(end)) => format!("Failed after {}", took(end.at)),
            (State::Ended(_), _) => "Ended".to_string(),
        };
        let header = GlyphonLabel::new(&label, dim)
            .role(TypeRole::Body)
            .build(ui.ctx());
        let header_rect = Rect::from_min_size(
            pos2(lay.left, y),
            vec2(INDENT + header.size.x + Space::Xs.pts(), header.size.y + Space::Xs.pts()),
        );
        let header_at = pos2(lay.left + INDENT, header_rect.center().y - header.size.y / 2.0);
        if has_work {
            let resp = ui.interact(header_rect, self.salt.with("fold"), sense_click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                row.fold.chosen = Some(!open);
            }
            let glyph = if open { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
            let caret = ui
                .painter()
                .layout_no_wrap(glyph.into(), phosphor_font_id(11.0), dim);
            let at = pos2(lay.left + 2.0, header_rect.center().y - caret.size().y / 2.0);
            ui.painter().galley(at, caret, dim);
        }
        header.paint(ui.painter(), header_at);
        y = header_rect.bottom() + Space::Sm.pts();

        row.trace = Rect::NOTHING;
        if open && has_work {
            let trace_top = y;
            let (left, width) = (lay.left + INDENT, lay.width - INDENT);
            let prose = |ui: &mut Ui, text: &str, y: &mut f32| {
                let label = GlyphonLabel::new(text, dim)
                    .font_size(TRACE_SIZE)
                    .max_width(width)
                    .build(ui.ctx());
                let height = label.size.y;
                label.paint(ui.painter(), pos2(left, *y));
                *y += height + Space::Sm.pts();
            };
            for step in &view.steps {
                match step {
                    Step::Thought(text) | Step::Said(text) | Step::Note(text) => {
                        prose(ui, text, &mut y)
                    }
                    Step::Tool(tool) => {
                        y += self.tool(ui, tool, pos2(left, y), width) + Space::Sm.pts()
                    }
                }
            }
            if let Some(remark) = remark {
                prose(ui, remark, &mut y);
            }
            if let Some(thought) = thought {
                prose(ui, thought.text.trim(), &mut y);
            }
            row.trace =
                Rect::from_min_max(pos2(lay.left, trace_top), pos2(lay.left + lay.width, y));
        }

        // the answer, in the place it keeps once the work above it folds
        let answer = match live.filter(|writing| !writing.thinking) {
            Some(writing) => writing.text.as_str(),
            None => view.answer.as_str(),
        };
        if !answer.trim().is_empty() {
            let height = row.answer.height(answer, lay.width);
            let rect = Rect::from_min_size(pos2(lay.left, y), vec2(lay.width, height));
            if ui.is_rect_visible(rect) {
                let id = self.salt.with("answer");
                row.answer.show(ui, id, answer, rect.min, lay.width);
            }
            y = rect.bottom();
        }

        let detail = view.ended.as_ref().and_then(|end| end.detail.as_deref());
        if let (State::Ended(Outcome::Failed), Some(detail)) = (self.state, detail) {
            let label = GlyphonLabel::new(detail, t.danger())
                .font_size(TRACE_SIZE)
                .max_width(lay.width)
                .build(ui.ctx());
            let height = label.size.y;
            label.paint(ui.painter(), pos2(lay.left, y));
            y += height;
        }
        row.area = Rect::from_min_max(pos2(lay.left, top), pos2(lay.left + lay.width, y));
        y
    }

    /// One tool call on a line: what it did, to what, and how much it changed. Returns its height.
    fn tool(&self, ui: &mut Ui, tool: &Tool, at: Pos2, width: f32) -> f32 {
        let t = self.t;
        let dim = t.neutral_fg_secondary();
        // a call the turn never finished isn't still going once the turn isn't
        let verb = if self.state == State::Running { tool.verb() } else { tool.verb_after() };
        let ink = if tool.failed { t.danger() } else { dim };
        let verb = GlyphonLabel::new_rich(vec![(verb.as_str(), true)], ink)
            .font_size(TRACE_SIZE)
            .build(ui.ctx());
        let height = verb.size.y;
        let mut x = at.x + verb.size.x + Space::Xs.pts();
        verb.paint(ui.painter(), at);

        let count = |sign: char, n: Option<u32>, hue: Palette| {
            let n = n.filter(|n| *n > 0)?;
            Some((format!("{sign}{n}"), t.fg().get_color(hue)))
        };
        let counts: Vec<(String, Color32)> =
            [count('+', tool.added, Palette::Green), count('−', tool.removed, Palette::Red)]
                .into_iter()
                .flatten()
                .collect();
        let counts: Vec<_> = counts
            .iter()
            .map(|(text, hue)| {
                GlyphonLabel::new(text, *hue)
                    .font_size(TRACE_SIZE)
                    .build(ui.ctx())
            })
            .collect();
        let counts_width: f32 = counts
            .iter()
            .map(|count| count.size.x + Space::Xs.pts())
            .sum();

        let target = tool.target.lines().next().unwrap_or_default();
        let target = GlyphonLabel::new(target, dim)
            .mono()
            .font_size(TypeRole::Mono.size())
            .max_width((at.x + width - x - counts_width).max(40.0))
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let top = at.y + (height - target.size.y) / 2.0;
        let target_width = target.size.x;
        target.paint(ui.painter(), pos2(x, top));
        x += target_width + Space::Xs.pts();
        for count in counts {
            let width = count.size.x;
            count.paint(ui.painter(), pos2(x, at.y));
            x += width + Space::Xs.pts();
        }
        height
    }

    /// What a rest on the message shows: when it was sent and what answered it.
    fn card(&self, ui: &Ui, hit: &Response, place: Rect, view: &TurnView) {
        let t = self.t;
        let effort = match view.effort.as_deref() {
            None => "Default".to_string(),
            Some(effort) => EFFORTS
                .iter()
                .find(|(_, value)| *value == Some(effort))
                .map_or(effort, |(label, _)| *label)
                .to_string(),
        };
        let model = view
            .model
            .as_deref()
            .map_or("Default".to_string(), model_name);
        let rows = [
            ("Sent", clock(view.started)),
            ("Agent", self.agent.to_string()),
            ("Model", model),
            ("Thinking", effort),
        ];
        tip_card_placed(ui.ctx(), hit, place, 280.0, TIP_MARGIN, |ui| {
            egui::Grid::new("thread_message_card")
                .num_columns(2)
                .spacing(vec2(Space::Md.pts(), Space::Xxs.pts()))
                .show(ui, |ui| {
                    for (label, value) in rows {
                        ui.label(TypeRole::Body.rich(label).color(t.neutral_fg_secondary()));
                        ui.label(TypeRole::Body.rich(value).color(t.neutral_fg()));
                        ui.end_row();
                    }
                });
        });
    }
}

/// A ring with a quarter of it turning.
fn spinner(ui: &Ui, t: &Theme, center: Pos2) {
    const RADIUS: f32 = 5.5;
    let turn = ui.input(|i| i.time).fract() as f32 * TAU;
    ui.painter()
        .circle_stroke(center, RADIUS, Stroke::new(1.5, t.neutral_bg_tertiary()));
    let arc = (0..=8).map(|step| {
        let angle = turn + step as f32 / 8.0 * FRAC_PI_2;
        center + RADIUS * vec2(angle.cos(), angle.sin())
    });
    let hue = t.fg().get_color(Palette::Yellow);
    ui.painter()
        .add(Shape::line(arc.collect(), Stroke::new(1.5, hue)));
}

fn hand(ui: &Ui, rect: Rect, id: Id) -> Response {
    ui.interact(rect, id, sense_click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A moment as a clock shows it, with the day where that isn't today.
fn clock(ms: i64) -> String {
    let Some(at) = DateTime::from_timestamp_millis(ms) else { return String::new() };
    let at = at.with_timezone(&Local);
    match at.date_naive() == Local::now().date_naive() {
        true => at.format("%-I:%M %p").to_string(),
        false => at.format("%b %-d, %-I:%M %p").to_string(),
    }
}

/// Strip raw inline and block-prefix Markdown syntax from compact thread card
/// preview text so folder grid cards read as clean prose (`N12`).
fn clean_card_markdown(input: &str, max_lines: usize) -> String {
    let joined = input
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("```") && !l.starts_with("~~~"))
        .map(strip_line_markdown_prefix)
        .filter(|l| !l.is_empty())
        .take(max_lines)
        .collect::<Vec<_>>()
        .join(" ");
    let stripped = strip_inline_markdown(&joined);
    collapse_whitespace(&stripped)
}

fn strip_line_markdown_prefix(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            line = rest;
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if hashes > 0 && hashes <= 6 {
            if let Some(rest) = trimmed[hashes..].strip_prefix([' ', '\t']) {
                line = rest;
                continue;
            }
        }
        if let Some(rest) = trimmed
            .strip_prefix("- [ ] ")
            .or_else(|| trimmed.strip_prefix("- [x] "))
            .or_else(|| trimmed.strip_prefix("- [X] "))
            .or_else(|| trimmed.strip_prefix("* [ ] "))
            .or_else(|| trimmed.strip_prefix("* [x] "))
            .or_else(|| trimmed.strip_prefix("* [X] "))
            .or_else(|| trimmed.strip_prefix("- "))
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            line = rest;
            continue;
        }
        return trimmed;
    }
}

fn strip_inline_markdown(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        // Backslash escape for punctuation (`\*`, `` \` ``, `\[`, `\_`, etc.).
        if b == b'\\' && i + 1 < len && bytes[i + 1].is_ascii_punctuation() {
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }

        // Inline code spans: `` `code` `` or ``` ``code`` ``` -> `code` (verbatim).
        if b == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            let content_start = i + ticks;
            if let Some(close_rel) = find_closing_backticks(&bytes[content_start..], ticks) {
                let mut inner = &s[content_start..content_start + close_rel];
                if inner.len() >= 2 && inner.starts_with(' ') && inner.ends_with(' ') {
                    inner = &inner[1..inner.len() - 1];
                }
                out.push_str(inner);
                i = content_start + close_rel + ticks;
                continue;
            }
        }

        // Images `![alt](url)` and links `[label](url)` -> `alt` / `label`.
        if (b == b'!' && i + 1 < len && bytes[i + 1] == b'[') || b == b'[' {
            let is_img = b == b'!';
            let bracket_open = if is_img { i + 1 } else { i };
            if let Some((label, after_url)) = parse_markdown_link(s, bracket_open) {
                out.push_str(&strip_inline_markdown(label));
                i = after_url;
                continue;
            }
        }

        // Strikethrough `~~text~~` -> `text`.
        if b == b'~' && i + 1 < len && bytes[i + 1] == b'~' {
            if let Some(close_rel) = s[i + 2..].find("~~") {
                if close_rel > 0 {
                    out.push_str(&strip_inline_markdown(&s[i + 2..i + 2 + close_rel]));
                    i = i + 2 + close_rel + 2;
                    continue;
                }
            }
        }

        // Bold / italic delimiters (`***`, `**`, `*`, `___`, `__`, `_`).
        if b == b'*' || b == b'_' {
            let run = bytes[i..].iter().take_while(|&&c| c == b).count().min(3);
            let prev_is_word = i > 0 && is_word_byte(bytes[i - 1]);
            let next_after = i + run;
            let next_is_ws =
                next_after >= len || bytes[next_after].is_ascii_whitespace();
            let can_open = !next_is_ws && (b == b'*' || !prev_is_word);
            if can_open {
                if let Some(close_rel) = find_closing_delim(bytes, next_after, b, run) {
                    out.push_str(&strip_inline_markdown(&s[next_after..next_after + close_rel]));
                    i = next_after + close_rel + run;
                    continue;
                }
            }
        }

        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_closing_backticks(bytes: &[u8], ticks: usize) -> Option<usize> {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if run == ticks {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn parse_markdown_link(s: &str, bracket_open: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    let mut i = bracket_open + 1;
    let mut depth = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        i += 1;
    }
    if depth != 0 || i + 1 >= bytes.len() || bytes[i + 1] != b'(' {
        return None;
    }
    let label = &s[bracket_open + 1..i];
    let mut j = i + 2;
    let mut pdepth = 1usize;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if bytes[j] == b'(' {
            pdepth += 1;
        } else if bytes[j] == b')' {
            pdepth -= 1;
            if pdepth == 0 {
                return Some((label, j + 1));
            }
        }
        j += 1;
    }
    None
}

fn find_closing_delim(bytes: &[u8], start: usize, delim: u8, run: usize) -> Option<usize> {
    let mut i = start;
    while i + run <= bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_rel) = find_closing_backticks(&bytes[i + ticks..], ticks) {
                i = i + ticks + close_rel + ticks;
                continue;
            }
        }
        if bytes[i..i + run].iter().all(|&c| c == delim) {
            let prev_is_ws = i == start || bytes[i - 1].is_ascii_whitespace();
            let after = i + run;
            let next_is_word = after < bytes.len() && is_word_byte(bytes[after]);
            let can_close = !prev_is_ws && (delim == b'*' || !next_is_word);
            if can_close {
                return Some(i - start);
            }
        }
        i += 1;
    }
    None
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod card_markdown_tests {
    use super::*;

    #[test]
    fn strips_inline_markdown_while_preserving_identifiers_and_prose() {
        assert_eq!(
            clean_card_markdown("Check with the `claim_order` fix", 4),
            "Check with the claim_order fix"
        );
        assert_eq!(
            clean_card_markdown("Use **bold**, *italic*, and [API Design](lb://abc-123).", 4),
            "Use bold, italic, and API Design."
        );
        assert_eq!(
            clean_card_markdown("Keep snake_case_name and 2 * 3 while _italic_ cleans up", 4),
            "Keep snake_case_name and 2 * 3 while italic cleans up"
        );
        assert_eq!(
            clean_card_markdown("See ![architecture diagram](img.png) and ~~old~~ new", 4),
            "See architecture diagram and old new"
        );
        assert_eq!(
            clean_card_markdown("## Summary\n```rust\nlet x = 1;\n```\n- Fixed `sync.rs`", 4),
            "Summary let x = 1; Fixed sync.rs"
        );
    }
}
