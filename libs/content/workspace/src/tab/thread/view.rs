//! How a thread draws: each turn's sender in the margin beside what they asked, the work under
//! a fold, the answer, and the message box.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use chrono::{DateTime, Local};
use egui::{
    Align, Color32, FontId, Key, Layout, Modifiers, Pos2, Response, ScrollArea, Sense, Shape,
    Stroke, Ui, UiBuilder, pos2, vec2,
};
use lb_rs::model::thread::TaskKind;
use lb_thread::render::{Step, Tool, duration, model_name};

use super::*;
use crate::TextBufferArea;
use crate::show::InputStateExt as _;
use crate::style::{
    Radius, Space, TIP_MARGIN, Theme, ThemeExt as _, TypeRole, context_menu, overlay_shadow,
    paint_plate, paint_plate_shadow, paint_plate_stroke, phosphor, phosphor_font_id, place_at,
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
const STAMP_SIZE: f32 = 11.0;
const INFO_WIDTH: f32 = 280.0;
const INFO_DOCKS: f32 = 820.0;
const INFO_LABEL: f32 = 78.0;
const PLATE_PAD: egui::Vec2 = vec2(14.0, 9.0);

const BOX_PAD: f32 = 14.0;
const BOX_TEXT_MAX: f32 = 220.0;
const TOOLBAR: f32 = 28.0;
const WAITING_ROW: f32 = 24.0;

const MODELS: [(&str, Option<&str>); 5] = [
    ("Default", None),
    ("Fable", Some("fable")),
    ("Opus", Some("opus")),
    ("Sonnet", Some("sonnet")),
    ("Haiku", Some("haiku")),
];
const EFFORTS: [(&str, Option<&str>); 6] = [
    ("Default", None),
    ("Low", Some("low")),
    ("Medium", Some("medium")),
    ("High", Some("high")),
    ("Extra high", Some("xhigh")),
    ("Max", Some("max")),
];
const PERMISSIONS: [(&str, Option<&str>); 3] = [
    ("Default permissions", None),
    ("Accept edits", Some("acceptEdits")),
    ("Bypass permissions", Some("bypassPermissions")),
];

/// Where the column of messages sits.
struct Lay {
    left: f32,
    width: f32,
    narrow: bool,
}

#[derive(Clone)]
enum Pick {
    Folder,
    Permission(Option<&'static str>),
    Model(Option<&'static str>),
    Effort(Option<&'static str>),
}

impl Thread {
    pub fn show(&mut self, ui: &mut Ui) {
        self.pump();
        self.pump_recovery();
        self.pump_folder();
        if let Some(forked) = self.pump_fork() {
            ui.ctx().open_file(forked, true);
        }
        let host = self.host();
        let elsewhere = matches!(host, Host::Elsewhere { .. });

        let t = ui.ctx().get_lb_theme();
        let now = Local::now().timestamp_millis();
        let whole = ui.available_rect_before_wrap();
        let info = self.info_open();
        let docked = info && whole.width() >= INFO_DOCKS;
        let full = match docked {
            true => Rect::from_min_max(
                whole.min,
                pos2(whole.right() - INFO_WIDTH - EDGE, whole.bottom()),
            ),
            false => whole,
        };
        let narrow = full.width() < NARROW;
        let margin = if narrow { 0.0 } else { GUTTER + GAP };
        let width = (full.width() - 2.0 * EDGE - margin).clamp(120.0, COLUMN);
        // centered where the margin fits beside it, otherwise hard against the margin
        let left = full.left() + ((full.width() - width) / 2.0).max(EDGE + margin);
        let lay = Lay { left, width, narrow };

        // the message box takes its keys before anything is laid out, so it grows this frame
        let composer_id = self.salt.with("thread_composer");
        let mut send = false;
        if !self.embedded && !elsewhere {
            if !self.initialized || ui.memory(|m| m.focused().is_none()) {
                ui.memory_mut(|m| m.request_focus(composer_id));
            }
            let completing = self.composer.emoji_completions.active
                || self.composer.link_completions.active
                || self.composer.language_completions.active;
            // Enter sends and Shift+Enter breaks the line; a completion takes Enter first
            send = ui.memory(|m| m.has_focus(composer_id))
                && ui.ctx().input_mut(|i| {
                    i.consume_key(Modifiers::COMMAND, Key::Enter)
                        || (!completing && i.consume_key_exact(Modifiers::NONE, Key::Enter))
                });
            let events = self.composer.drain_workspace_events(ui.ctx());
            self.composer.event.internal_events.extend(events);
            let _ = self.composer.handle_input(ui.ctx(), composer_id);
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
        let behind = self
            .tasks
            .iter()
            .any(|task| task.status == TaskStatus::Running);
        let notes = usize::from(behind) + usize::from(self.error.is_some());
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
                Host::Elsewhere { by, device } => self.show_fork(ui, &t, box_rect, &by, &device),
                _ => {
                    self.show_box(ui, &t, box_rect, text_height, composer_id, send);
                    self.composer.show_completions(ui);
                }
            }
        }
        if info {
            let left = (whole.right() - INFO_WIDTH - EDGE).max(whole.left() + EDGE);
            let rect = Rect::from_min_max(
                pos2(left, whole.top() + EDGE),
                pos2(whole.right() - EDGE, whole.bottom() - EDGE),
            );
            self.show_info(ui, &t, rect, now, docked);
        }
    }

    fn show_turns(&mut self, ui: &mut Ui, t: &Theme, lay: &Lay, rect: Rect, now: i64) {
        self.user_scrolled = ui.rect_contains_pointer(rect)
            && ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO);
        let following = self.following;
        let out = ui
            .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                ScrollArea::vertical()
                    .id_salt(self.salt.with("thread_turns"))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let origin = ui.cursor().min;
                        let mut areas = Vec::new();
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
                            let hint = "Send a message to start a session on this device. \
                                        Anyone with the thread can follow it, and fork it to \
                                        continue on theirs.";
                            let hint = GlyphonLabel::new(hint, t.neutral_fg_secondary())
                                .role(TypeRole::Body)
                                .max_width(lay.width)
                                .build(ui.ctx());
                            y += hint.size.y;
                            hint.paint(ui.painter(), pos2(lay.left, origin.y + TURN_GAP));
                        }
                        let mut running = self.working();
                        let latest = self.rows.iter().rposition(|row| !row.view.from_task);
                        for at in 0..self.rows.len() {
                            let state = self.state(&self.rows[at].view, now);
                            running |= matches!(state, State::Running | State::Sent);
                            let id = self.rows[at].view.id;
                            let writing = self.writing.as_ref().filter(|w| w.turn == id);
                            let salt = self.salt.with(id);
                            let latest = latest == Some(at);
                            let cx = Turn { t, lay, state, writing, following, now, salt, latest };
                            y = cx.show(ui, &mut self.rows[at], y, &mut areas) + TURN_GAP;
                        }
                        crate::paint_text(ui.painter(), ui.clip_rect(), areas);
                        ui.allocate_rect(
                            Rect::from_min_max(origin, pos2(origin.x + ui.available_width(), y)),
                            Sense::hover(),
                        );
                        if running {
                            // the spinner turns and the clock counts
                            ui.ctx().request_repaint_after(Duration::from_millis(40));
                        }
                    })
            })
            .inner;
        let end = out.content_size.y - out.inner_rect.height();
        self.following = out.state.clamped_offset().y >= end - 2.0;
    }

    fn show_notes(&mut self, ui: &mut Ui, t: &Theme, rect: Rect) {
        let mut row = Rect::from_min_size(rect.min, vec2(rect.width(), WAITING_ROW));
        if let Some(error) = self.error.clone() {
            let close = Rect::from_min_size(
                pos2(row.right() - WAITING_ROW, row.top()),
                vec2(WAITING_ROW, WAITING_ROW),
            );
            let label = GlyphonLabel::new(&error.replace('\n', " "), t.danger())
                .font_size(TRACE_SIZE)
                .max_width(row.width() - WAITING_ROW - Space::Xs.pts())
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let top = row.center().y - label.size.y / 2.0;
            label.paint(ui.painter(), pos2(row.left(), top));
            let resp = ui.interact(close, self.salt.with("thread_error"), sense_click());
            let ink = if resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
            let x = ui
                .painter()
                .layout_no_wrap(phosphor::X.into(), phosphor_font_id(12.0), ink);
            ui.painter().galley(close.center() - x.size() / 2.0, x, ink);
            if resp.clicked() {
                self.error = None;
            }
            row = row.translate(vec2(0.0, WAITING_ROW));
        }

        let running: Vec<&TaskView> = self
            .tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Running)
            .collect();
        let Some(first) = running.first() else { return };
        let agents = running
            .iter()
            .filter(|task| task.runs == TaskKind::Agent)
            .count();
        let count = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {many}")),
        };
        let counts: Vec<String> = [
            count(agents, "background agent", "background agents"),
            count(running.len() - agents, "background task", "background tasks"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let text = match running.len() {
            1 => format!("{} running · {}", counts.join(" and "), first.title),
            _ => format!("{} running", counts.join(" and ")),
        };
        let resp = ui.interact(row, self.salt.with("thread_behind"), sense_click());
        let ink = if resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
        spinner(ui, t, pos2(row.left() + 7.0, row.center().y));
        let label = GlyphonLabel::new(&text, ink)
            .font_size(TRACE_SIZE)
            .max_width(row.width() - INDENT)
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let top = row.center().y - label.size.y / 2.0;
        label.paint(ui.painter(), pos2(row.left() + INDENT, top));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        tip_text(ui.ctx(), &resp, "Show what's running behind this thread");
        if resp.clicked() {
            self.toggle_info();
        }
    }

    fn show_box(
        &mut self, ui: &mut Ui, t: &Theme, rect: Rect, text_height: f32, composer_id: Id,
        send_key: bool,
    ) {
        paint_plate(ui, rect, Radius::Surface.corner(), t.neutral_bg(), t.neutral_bg_tertiary());

        let text_rect = Rect::from_min_size(
            rect.min + vec2(BOX_PAD, BOX_PAD),
            vec2(rect.width() - 2.0 * BOX_PAD, text_height),
        );
        self.composer.show(ui, text_rect, composer_id);
        let typed = !self.composer.renderer.buffer.current.text.trim().is_empty();
        if self.composer.renderer.buffer.current.text.is_empty() {
            let row = self.composer.row_height();
            let hint = ui.painter().layout_no_wrap(
                "Message this thread".into(),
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
        let running = self.run.as_ref().is_some_and(|run| !run.open.is_empty());
        let dir = self.dir();
        let begun = self.buffer.session().is_some();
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
            (true, true) => "Send now: Claude Code reads it after its current step",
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
            tip_text(ui.ctx(), &stop, "Stop");
            if stop.clicked() {
                self.stop();
            }
        }

        // where turns run and with what, at the left
        let pickers =
            Rect::from_min_max(bar.min, pos2(stop_rect.left() - Space::Sm.pts(), bar.max.y));
        let prefs = self.prefs.clone();
        let folder = dir.as_ref().map(|dir| {
            let name = dir.file_name().unwrap_or(dir.as_os_str());
            name.to_string_lossy().to_string()
        });
        let (picked, _) = place_at(ui, pickers, Layout::left_to_right(Align::Center), |ui| {
            let mut picked = None;

            let ink = if folder.is_some() { t.neutral_fg_secondary() } else { t.accent() };
            let label = folder.as_deref().unwrap_or("Choose folder");
            let resp = chip(ui, t, Some(phosphor::FOLDER), label, ink);
            let tip = match &dir {
                Some(dir) if begun => format!("This thread's session works in {}", dir.display()),
                Some(dir) => format!("The session will work in {}", dir.display()),
                None => "The folder on this device that the session works in".to_string(),
            };
            tip_text(ui.ctx(), &resp, tip);
            let choice = context_menu::show_click(&resp, t, |entries| {
                // a session stays in the folder it began in
                if !begun {
                    entries.item(phosphor::FOLDER_OPEN, "Choose folder…", Pick::Folder);
                    entries.separator();
                }
                for (label, value) in PERMISSIONS {
                    let pick = Pick::Permission(value);
                    match prefs.permission.as_deref() == value {
                        true => entries.item(phosphor::CHECK, label, pick),
                        false => entries.item_plain(label, pick),
                    }
                }
            });
            picked = picked.or(choice);

            let chosen = |options: &[(&'static str, Option<&'static str>)],
                          now: &Option<String>| {
                let found = options.iter().find(|(_, value)| *value == now.as_deref());
                found
                    .filter(|(_, value)| value.is_some())
                    .map(|(label, _)| *label)
            };
            let label = chosen(&MODELS, &prefs.model).unwrap_or("Model");
            let resp = chip(ui, t, None, label, t.neutral_fg_secondary());
            let choice = context_menu::show_click(&resp, t, |entries| {
                for (label, value) in MODELS {
                    match prefs.model.as_deref() == value {
                        true => entries.item(phosphor::CHECK, label, Pick::Model(value)),
                        false => entries.item_plain(label, Pick::Model(value)),
                    }
                }
            });
            picked = picked.or(choice);

            let label = chosen(&EFFORTS, &prefs.effort).unwrap_or("Thinking");
            let resp = chip(ui, t, None, label, t.neutral_fg_secondary());
            let choice = context_menu::show_click(&resp, t, |entries| {
                for (label, value) in EFFORTS {
                    match prefs.effort.as_deref() == value {
                        true => entries.item(phosphor::CHECK, label, Pick::Effort(value)),
                        false => entries.item_plain(label, Pick::Effort(value)),
                    }
                }
            });
            picked.or(choice)
        });
        let owned = |value: Option<&str>| value.map(str::to_string);
        match picked {
            Some(Pick::Folder) => self.pick_folder(),
            Some(Pick::Permission(value)) => {
                self.set_prefs(ThreadPrefs { permission: owned(value), ..prefs })
            }
            Some(Pick::Model(value)) => {
                self.set_prefs(ThreadPrefs { model: owned(value), ..prefs })
            }
            Some(Pick::Effort(value)) => {
                self.set_prefs(ThreadPrefs { effort: owned(value), ..prefs })
            }
            None => {}
        }

        if send_key || send_resp.clicked() {
            if can_send {
                let text = self
                    .composer
                    .renderer
                    .buffer
                    .current
                    .text
                    .trim()
                    .to_string();
                self.composer.set_text("");
                self.send(text);
            } else if typed {
                self.error = Some("Choose a folder for turns to run in.".into());
            }
        }
    }
}

impl Thread {
    /// What stands in for the message box where the session is another device's: whose it is,
    /// and the way to continue from here.
    fn show_fork(&mut self, ui: &mut Ui, t: &Theme, rect: Rect, by: &str, device: &str) {
        paint_plate(ui, rect, Radius::Surface.corner(), t.neutral_bg(), t.neutral_bg_tertiary());
        let inner = rect.shrink2(vec2(BOX_PAD, Space::Sm.pts()));

        let label = if self.forking.is_some() { "Forking…" } else { "Fork to continue here" };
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

        let whose = format!("This session is on {by}'s {device}.");
        let whose = GlyphonLabel::new(&whose, t.neutral_fg_secondary())
            .font_size(TRACE_SIZE)
            .max_width(button.left() - Space::Sm.pts() - inner.left())
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let top = inner.center().y - whose.size.y / 2.0;
        whose.paint(ui.painter(), pos2(inner.left(), top));
    }
}

impl Thread {
    fn show_info(&mut self, ui: &mut Ui, t: &Theme, rect: Rect, now: i64, docked: bool) {
        let radius = Radius::Surface.corner();
        match docked {
            true => paint_plate(ui, rect, radius, t.neutral_bg(), t.neutral_bg_tertiary()),
            false => {
                paint_plate_shadow(ui, rect, radius, t.neutral_bg(), overlay_shadow(t));
                paint_plate_stroke(ui, rect, radius, t.neutral_bg_tertiary());
            }
        }
        ui.interact(rect, self.salt.with("thread_info"), Sense::click());

        let session = self.buffer.session();
        let host = self.host();
        let here = host == Host::Here;
        let mut session_rows: Vec<(&str, String)> = vec![("Agent", "Claude Code".into())];
        match &session {
            Some(s) => {
                let whose = if here { " (this device)" } else { "" };
                session_rows.push(("Host", format!("{} on {}{whose}", s.by, s.device)));
                session_rows.push(("Folder", s.cwd.to_string()));
                session_rows.push(("Session", s.native.to_string()));
            }
            None => {
                let folder = self.dir().map(|dir| dir.display().to_string());
                session_rows.push(("Host", "Whoever sends first".into()));
                session_rows.push(("Folder", folder.unwrap_or_else(|| "Not chosen".into())));
            }
        }
        if let Some(c) = &self.facts.checkout {
            let dirty = if c.dirty { ", uncommitted changes" } else { "" };
            session_rows.push(("Checkout", format!("{} at {}{dirty}", c.branch, c.commit)));
        }
        if let Some((_, name)) = &self.forked_from {
            let name = name.as_deref().unwrap_or("another thread");
            session_rows.push(("Forked from", name.to_string()));
        }
        if here || session.is_none() {
            let working = self.run.as_ref().is_some_and(|run| !run.open.is_empty());
            let process = match (self.process, working) {
                (Some(pid), true) => format!("Working (pid {pid})"),
                (Some(pid), false) => format!("Waiting for a message (pid {pid})"),
                (None, _) if self.run.is_some() => "Resting until the next message".to_string(),
                (None, _) => "Not running".to_string(),
            };
            session_rows.push(("Claude Code", process));
        }

        let last = self.rows.iter().rev().find(|row| !row.view.from_task);
        let answered = self
            .rows
            .iter()
            .rev()
            .find_map(|row| row.view.model.clone());
        let (model, effort, permission) = match last {
            Some(row) => (
                row.view.model.clone().or(answered),
                row.view.effort.clone(),
                row.view.permission.clone(),
            ),
            None => {
                (self.prefs.model.clone(), self.prefs.effort.clone(), self.prefs.permission.clone())
            }
        };
        let effort = match effort.as_deref() {
            None => "Default".to_string(),
            Some(effort) => EFFORTS
                .iter()
                .find(|(_, value)| *value == Some(effort))
                .map_or(effort, |(label, _)| *label)
                .to_string(),
        };
        let settings_rows = [
            ("Model", model.as_deref().map_or("Default".to_string(), model_name)),
            ("Thinking", effort),
            ("Permissions", permission_label(permission.as_deref())),
        ];

        let messages = self.rows.iter().filter(|row| !row.view.from_task).count();
        let own = self.rows.len() - messages;
        let mut activity_rows = vec![("Messages", messages.to_string())];
        if own > 0 {
            activity_rows.push(("Own turns", own.to_string()));
        }
        activity_rows.push(("Tool calls", self.facts.calls.to_string()));
        if self.facts.subagents > 0 {
            activity_rows.push(("Subagents", self.facts.subagents.to_string()));
        }
        if let (Some(first), Some(last)) = (self.facts.first, self.facts.last) {
            activity_rows.push(("Started", clock(first)));
            activity_rows.push(("Last line", clock(last)));
        }
        activity_rows.push(("Lines", self.facts.lines.to_string()));

        let can_stop = self.run.is_some();
        let mut tasks: Vec<&TaskView> = self.tasks.iter().collect();
        tasks.sort_by_key(|task| (task.status != TaskStatus::Running, -task.updated));
        let mut stop = None;

        let inner = rect.shrink(Space::Md.pts());
        let value_width = inner.width() - INFO_LABEL - Space::Sm.pts();
        let (ink, dim) = (t.neutral_fg(), t.neutral_fg_secondary());
        ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(inner.intersect(ui.clip_rect()));
            ScrollArea::vertical()
                .id_salt(self.salt.with("thread_info_scroll"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    let heading = |ui: &mut Ui, text: &str| {
                        ui.label(TypeRole::Caption.rich(TypeRole::caps(text)).color(dim));
                        ui.add_space(Space::Xs.pts());
                    };
                    let grid = |ui: &mut Ui, name: &str, rows: &[(&str, String)]| {
                        egui::Grid::new(self.salt.with(name))
                            .num_columns(2)
                            .min_col_width(INFO_LABEL)
                            .max_col_width(value_width)
                            .spacing(vec2(Space::Sm.pts(), Space::Xs.pts()))
                            .show(ui, |ui| {
                                for (label, value) in rows {
                                    ui.label(TypeRole::Body.rich(*label).color(dim));
                                    ui.label(TypeRole::Body.rich(value).color(ink));
                                    ui.end_row();
                                }
                            });
                        ui.add_space(Space::Md.pts());
                    };
                    heading(ui, "Session");
                    grid(ui, "thread_info_session", &session_rows);
                    heading(ui, "Runs with");
                    grid(ui, "thread_info_settings", &settings_rows);
                    heading(ui, "Activity");
                    grid(ui, "thread_info_activity", &activity_rows);

                    heading(ui, "Background");
                    if tasks.is_empty() {
                        ui.label(
                            TypeRole::Body
                                .rich("Nothing has run behind this thread.")
                                .color(dim),
                        );
                    }
                    for task in tasks {
                        let running = task.status == TaskStatus::Running;
                        let what = match task.runs {
                            TaskKind::Agent => "Agent",
                            TaskKind::Command => "Command",
                            TaskKind::Other => "Task",
                        };
                        let how = match task.status {
                            TaskStatus::Running => {
                                format!("{what} · running for {}", duration(now - task.started))
                            }
                            TaskStatus::Done => {
                                format!("{what} · finished {}", clock(task.updated))
                            }
                            TaskStatus::Failed => {
                                format!("{what} · failed {}", clock(task.updated))
                            }
                            TaskStatus::Stopped => {
                                format!("{what} · stopped {}", clock(task.updated))
                            }
                            TaskStatus::Lost => format!("{what} · lost with its session"),
                            TaskStatus::Unknown => {
                                format!("{what} · ended {}", clock(task.updated))
                            }
                        };
                        ui.horizontal(|ui| {
                            let stops = running && can_stop;
                            let room = if stops { TOOLBAR + Space::Xs.pts() } else { 0.0 };
                            ui.vertical(|ui| {
                                ui.set_max_width(inner.width() - room);
                                let title_ink = if running { ink } else { dim };
                                ui.label(TypeRole::Body.rich(&task.title).color(title_ink));
                                let hue = match task.status {
                                    TaskStatus::Failed => t.danger(),
                                    _ => dim,
                                };
                                ui.label(TypeRole::Caption.rich(how).color(hue));
                            });
                            if stops {
                                let (button, resp) = ui.allocate_exact_size(
                                    vec2(TOOLBAR - 4.0, TOOLBAR - 4.0),
                                    sense_click(),
                                );
                                let plate = match resp.hovered() {
                                    true => t.neutral_bg_tertiary(),
                                    false => t.neutral_bg_secondary(),
                                };
                                ui.painter()
                                    .rect_filled(button, Radius::Control.corner(), plate);
                                let square =
                                    Rect::from_center_size(button.center(), vec2(8.0, 8.0));
                                ui.painter().rect_filled(square, 2, t.danger());
                                tip_text(ui.ctx(), &resp, "Stop this");
                                if resp.clicked() {
                                    stop = Some(task.id.clone());
                                }
                            }
                        });
                        ui.add_space(Space::Sm.pts());
                    }
                });
        });
        if let Some(task) = stop {
            self.stop_task(&task);
        }
    }
}

/// A picker in the message box: what's chosen, and a caret.
fn chip(ui: &mut Ui, t: &Theme, icon: Option<&'static str>, label: &str, ink: Color32) -> Response {
    let pad = Space::Sm.pts();
    let gap = Space::Xs.pts();
    let label: String = match label.chars().count() > 28 {
        true => label.chars().take(27).chain(['…']).collect(),
        false => label.to_string(),
    };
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
    latest: bool,
}

impl Turn<'_> {
    /// Draws the turn from `top` down and returns where it ends.
    fn show(&self, ui: &mut Ui, row: &mut Row, top: f32, areas: &mut Vec<TextBufferArea>) -> f32 {
        let (t, lay) = (self.t, self.lay);
        let view = &row.view;
        let dim = t.neutral_fg_secondary();
        let running = self.state == State::Running;
        let mut y = top;

        y = match view.from_task {
            true => self.notice(ui, view, y),
            false => self.message(ui, view, y),
        };
        if self.state == State::Sent {
            return y - Space::Sm.pts();
        }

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

        let took = |until: i64| match until - view.started {
            ms if ms < 1000 && view.ended.is_some() => "under 1s".to_string(),
            ms => duration(ms),
        };
        let label = match (self.state, &view.ended) {
            (State::Running | State::Sent, _) => format!("Working for {}", took(self.now)),
            (State::Quiet, _) => format!("No word since {}", clock(view.last_activity)),
            (State::Ended(Outcome::Done), Some(end)) => {
                format!("Worked for {} · {}", took(end.at), clock(end.at))
            }
            (State::Ended(Outcome::Steered), Some(end)) => {
                format!("Worked for {} until the next message", took(end.at))
            }
            (State::Ended(Outcome::Stopped), Some(end)) => {
                format!("Stopped after {} · {}", took(end.at), clock(end.at))
            }
            (State::Ended(Outcome::Failed), Some(end)) => {
                format!("Failed after {} · {}", took(end.at), clock(end.at))
            }
            (State::Ended(Outcome::Lost), _) => {
                format!(
                    "Cut off when its session closed · last heard {}",
                    clock(view.last_activity)
                )
            }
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
                let (text, _) =
                    row.answer
                        .paint_at(ui, self.salt.with("answer"), answer, rect.min, lay.width);
                areas.extend(text);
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
        y
    }

    fn message(&self, ui: &mut Ui, view: &TurnView, top: f32) -> f32 {
        let (t, lay) = (self.t, self.lay);
        let (ink, dim) = (t.neutral_fg(), t.neutral_fg_secondary());
        let mut y = top;

        let name = GlyphonLabel::new_rich(vec![(view.by.as_str(), true)], ink)
            .font_size(TRACE_SIZE)
            .build(ui.ctx());
        let stamp = GlyphonLabel::new(&clock(view.started), dim)
            .font_size(STAMP_SIZE)
            .build(ui.ctx());
        let (name_size, stamp_size) = (name.size, stamp.size);
        let line = PROMPT_SIZE * 1.4;
        let (name_at, stamp_at) = match lay.narrow {
            true => (
                pos2(lay.left, y),
                pos2(
                    lay.left + name_size.x + Space::Sm.pts(),
                    y + name_size.y - stamp_size.y - 1.0,
                ),
            ),
            false => {
                let name_top = y + PLATE_PAD.y + (line - name_size.y) / 2.0;
                (
                    pos2(lay.left - GAP - name_size.x, name_top),
                    pos2(lay.left - GAP - stamp_size.x, name_top + name_size.y + 1.0),
                )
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
        stamp.paint(ui.painter(), stamp_at);
        if self.state == State::Running {
            let center = match lay.narrow {
                true => {
                    pos2(stamp_at.x + stamp_size.x + Space::Sm.pts() + 6.0, name_rect.center().y)
                }
                false => pos2(name_rect.left() - Space::Sm.pts() - 6.0, name_rect.center().y),
            };
            spinner(ui, t, center);
        }
        self.card(ui, &hit, plate, view);
        y = plate.bottom();

        let untouched = view.steps.is_empty() && view.answer.is_empty();
        let status = match (self.state, view.delivered) {
            (State::Sent, _) => Some("Sent"),
            (State::Ended(Outcome::Failed | Outcome::Stopped | Outcome::Lost), None)
                if untouched =>
            {
                Some("Not delivered")
            }
            (_, Some(_)) if self.latest => Some("Delivered"),
            _ => None,
        };
        if let Some(status) = status {
            let label = GlyphonLabel::new(status, dim)
                .font_size(STAMP_SIZE)
                .build(ui.ctx());
            let height = label.size.y;
            label.paint(ui.painter(), pos2(lay.left + PLATE_PAD.x, y + Space::Xxs.pts()));
            y += Space::Xxs.pts() + height;
        }
        y + Space::Sm.pts()
    }

    fn notice(&self, ui: &mut Ui, view: &TurnView, top: f32) -> f32 {
        let (t, lay) = (self.t, self.lay);
        let dim = t.neutral_fg_secondary();
        let glyph = ui.painter().layout_no_wrap(
            phosphor::ARROW_BEND_DOWN_RIGHT.into(),
            phosphor_font_id(13.0),
            dim,
        );
        let text = format!("{} · {}", view.prompt.trim(), clock(view.started));
        let label = GlyphonLabel::new(&text, dim)
            .font_size(TRACE_SIZE)
            .max_width(lay.width - INDENT)
            .build(ui.ctx());
        let height = label.size.y;
        let first = TRACE_SIZE * 1.4;
        ui.painter()
            .galley(pos2(lay.left + 2.0, top + (first - glyph.size().y) / 2.0), glyph, dim);
        label.paint(ui.painter(), pos2(lay.left + INDENT, top));
        if self.state == State::Running && !lay.narrow {
            spinner(ui, t, pos2(lay.left - GAP - 6.0, top + first / 2.0));
        }
        top + height + Space::Sm.pts()
    }

    /// One tool call on a line: what it did, to what, and how much it changed. Returns its height.
    fn tool(&self, ui: &mut Ui, tool: &Tool, at: Pos2, width: f32) -> f32 {
        let t = self.t;
        let dim = t.neutral_fg_secondary();
        // a call the turn never finished isn't still going once the turn isn't
        let settled = Tool { done: true, ..tool.clone() };
        let verb = if self.state == State::Running { tool.verb() } else { settled.verb() };
        let ink = if tool.failed { t.danger() } else { dim };
        let verb = GlyphonLabel::new_rich(vec![(verb, true)], ink)
            .font_size(TRACE_SIZE)
            .build(ui.ctx());
        let height = verb.size.y;
        let mut x = at.x + verb.size.x + Space::Xs.pts();
        verb.paint(ui.painter(), at);

        let count = |sign: char, n: Option<u32>, hue: Palette| {
            let n = n.filter(|n| *n > 0)?;
            Some((format!("{sign}{n}"), t.fg().get_color(hue)))
        };
        let behind = match tool.background {
            Some(TaskStatus::Running) => Some(("in background", dim)),
            Some(TaskStatus::Stopped) => Some(("stopped", dim)),
            Some(TaskStatus::Failed) => Some(("failed", t.danger())),
            Some(TaskStatus::Lost) => Some(("lost with its session", dim)),
            _ => None,
        };
        let counts: Vec<(String, Color32)> =
            [count('+', tool.added, Palette::Green), count('−', tool.removed, Palette::Red)]
                .into_iter()
                .flatten()
                .chain(behind.map(|(text, hue)| (format!("· {text}"), hue)))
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
        let delivered = view.delivered.map(|at| ("Delivered", clock(at)));
        let rows = [("Sent", clock(view.started))]
            .into_iter()
            .chain(delivered)
            .chain([
                ("Agent", "Claude Code".to_string()),
                ("Model", model),
                ("Thinking", effort),
                ("Permissions", permission_label(view.permission.as_deref())),
            ]);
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

fn permission_label(mode: Option<&str>) -> String {
    PERMISSIONS
        .iter()
        .find(|(_, value)| *value == mode)
        .map(|(label, _)| label.trim_end_matches(" permissions").to_string())
        .unwrap_or_else(|| mode.unwrap_or_default().to_string())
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

/// A moment as a clock shows it, with the day where that isn't today.
fn clock(ms: i64) -> String {
    let Some(at) = DateTime::from_timestamp_millis(ms) else { return String::new() };
    let at = at.with_timezone(&Local);
    match at.date_naive() == Local::now().date_naive() {
        true => at.format("%-I:%M %p").to_string(),
        false => at.format("%b %-d, %-I:%M %p").to_string(),
    }
}
