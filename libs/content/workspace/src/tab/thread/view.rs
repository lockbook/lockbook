//! How a thread draws: each turn's sender in the margin beside what they asked, the work under
//! a fold, the answer, and the message box.

use std::cell::Cell;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use chrono::{DateTime, Local};
use egui::scroll_area::ScrollBarVisibility;
use egui::style::ScrollAnimation;
use egui::{
    Align, Align2, Color32, FontId, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Order, Pos2,
    Response, RichText, ScrollArea, Sense, Shape, Stroke, TouchPhase, Ui, UiBuilder, pos2, vec2,
};
use lb_chat::ModelInfo;
use lb_rs::model::thread::TaskKind;
use lb_thread::render::{Step, Tool, duration, model_name};

use super::*;
use crate::TextBufferArea;
use crate::show::InputStateExt as _;
use crate::style::{
    HOVER_ANIM_SECS, Radius, STROKE_HAIRLINE, Space, TIP_MARGIN, Theme, ThemeExt as _, TypeRole,
    canvas_overlay_frame, context_menu, overlay_shadow, paint_plate, paint_plate_stroke, phosphor,
    phosphor_font_id, plate_content_shadow, sense_click, tip_card_placed, tip_text, with_pad_fit,
};
use crate::tab::ExtendedOutput as _;
use crate::tab::markdown_editor::widget::block::container::task_item::show_animated_checkbox;
use crate::theme::palette_v2::Palette;
use crate::widgets::GlyphonLabel;
use crate::widgets::glyphon_label::TextOverflow;

const GAP: f32 = 16.0;
/// The widest the column of messages gets.
const COLUMN: f32 = 680.0;
/// Below this the margin goes, and names sit above their messages.
const NARROW: f32 = 560.0;
const EDGE: f32 = 16.0;
/// How far the work under a fold sits in from the column.
const INDENT: f32 = 20.0;
const TURN_GAP: f32 = 28.0;
const CONVERSATION_BOTTOM_PAD: f32 = 30.0;

const PROMPT_SIZE: f32 = 15.0;
const TRACE_SIZE: f32 = 13.0;
const MORE_LINES: usize = 10;
const STAMP_SIZE: f32 = 11.0;
const MESSAGE_ACTION_SIZE: f32 = 22.0;
const TOUCH_ACTION_SIZE: f32 = 36.0;
const MESSAGE_ACTION_GAP: f32 = Space::Sm.pts();
const PLATE_PAD: egui::Vec2 = vec2(14.0, 9.0);

const BOX_PAD: f32 = 20.0;
const TOUCH_BOX_PAD_Y: f32 = 12.0;
const BOX_TOOLBAR_BOTTOM_PAD: f32 = Space::Xs.pts();
const BOX_TOOLBAR_GAP: f32 = 8.0;
const BOX_TEXT_MAX: f32 = 220.0;
/// Extra clearance below the last line so descenders (g, y, p, q, j) and spellcheck squiggles aren't clipped.
const TEXT_DESCENDER_PAD: f32 = 6.0;
const TOOLBAR: f32 = 28.0;
const SETTINGS_HEIGHT: f32 = 34.0;
const TOUCH_SETTINGS_HEIGHT: f32 = 40.0;
const SETTINGS_PAD: f32 = Space::Sm.pts();
const WAITING_ROW: f32 = 24.0;
const TOUCH_WAITING_ROW: f32 = 40.0;
const TOUCH_BUTTON_HEIGHT: f32 = 36.0;
const TOUCH_MENU_ROW_HEIGHT: f32 = 44.0;
const ACCESS_ROW_DESKTOP: f32 = 38.0;
const ACCESS_ROW_TOUCH: f32 = 50.0;
const ERROR_EXPANDED_MAX: f32 = 140.0;
const APPROVAL_TOP_RADIUS: u8 = 16;
const APPROVAL_SIDE_INSET: f32 = 16.0;
const APPROVAL_PAD: f32 = 16.0;
const APPROVAL_CODE_MAX: f32 = 160.0;
/// Extra vertical clearance below a fenced code block so bottom borders/descenders never clip.
const APPROVAL_CODE_BOTTOM_PAD: f32 = 14.0;
const APPROVAL_GAP: f32 = 10.0;
const APPROVAL_OPEN_SECS: f32 = 0.20;
const APPROVAL_SWAP_SECS: f64 = 0.18;
const ALLOW_FOLDER: &str = "Allow folder";
const BARS: f32 = if cfg!(target_os = "android") { 60.0 } else { EDGE };

const RAIL: f32 = 20.0;
const MARK: egui::Vec2 = vec2(8.0, 2.0);
const MARK_GROWN: f32 = 14.0;
const MARK_REACH: usize = 3;
const MARK_PITCH: f32 = 10.0;
const MARK_CARD: f32 = 280.0;
const DETENT: f32 = 60.0;

const MODELS: [(&str, Option<&str>); 5] = [
    ("Fable", Some("fable")),
    ("Opus", Some("opus")),
    ("Sonnet", Some("sonnet")),
    ("Haiku", Some("haiku")),
    ("Default", None),
];
const ADD_KEY: &str = "anthropic-key";
const CHATGPT_SIGNIN_URL: &str = "lb://chatgpt/signin";
const CHATGPT_SIGNOUT_URL: &str = "lb://chatgpt/signout";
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
const PERMISSION_TIPS: [(Option<&str>, &str); 3] = [
    (None, "Claude Code is refused whatever it would have to ask for, such as edits and commands"),
    (
        Some("acceptEdits"),
        "Edits go ahead. Commands Claude Code would have to ask about are refused",
    ),
    (Some("bypassPermissions"), "Everything goes ahead without asking"),
];
const CODEX_PERMISSIONS: [(&str, Option<&str>); 3] = [
    ("Default permissions", None),
    ("Read only", Some("read-only")),
    ("Full access", Some("full-access")),
];
const CODEX_PERMISSION_TIPS: [(Option<&str>, &str); 3] = [
    (None, "Codex edits and runs commands in the folder, and asks before going beyond it"),
    (Some("read-only"), "Lockbook notes are read only. Codex asks before writing to local files"),
    (Some("full-access"), "Everything goes ahead without asking, outside the folder too"),
];
const ANTIGRAVITY_PERMISSIONS: [(&str, Option<&str>); 4] = [
    ("Default permissions", None),
    ("Accept edits", Some("accept-edits")),
    ("Auto", Some("auto")),
    ("Full access", Some("full-access")),
];
const ANTIGRAVITY_PERMISSION_TIPS: [(Option<&str>, &str); 4] = [
    (None, "Antigravity asks before edits and commands"),
    (Some("accept-edits"), "Edits files in the folder without asking; still asks before commands"),
    (Some("auto"), "Antigravity approves edits and safe commands, and asks before risky actions"),
    (Some("full-access"), "Everything goes ahead without asking"),
];

/// Where the column of messages sits.
struct Lay {
    left: f32,
    width: f32,
    narrow: bool,
}

#[derive(Clone)]
enum Pick {
    BrowseModels(ModelOverflow),
    OpenAgents,
    CloseAgents,
    Harness(Option<String>),
    Folder,
    WorkspaceMode(bool),
    Permission(Option<String>),
    Model(Option<String>),
    Effort(Option<String>),
    Speed(Option<String>),
    ChatGptSignIn,
    ChatGptSignOut,
    ToggleAutoAttach,
    ToggleGitCheckpoint,
    ToggleCodeMode,
    ImportArtifacts,
}

type Options = Vec<(String, Option<String>)>;

/// Lockbook's built-in in-process harness (`lb-chat`) groups its connected providers
/// under a clean two-tier hierarchy: On-Device, ChatGPT, and Anthropic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct LockbookProviderGroups {
    pub on_device: Options,
    pub chatgpt: Options,
    pub anthropic: Options,
}

pub(super) fn group_lockbook_models(models: &[ModelInfo]) -> LockbookProviderGroups {
    let mut groups = LockbookProviderGroups::default();
    for m in models {
        let entry = (display_model_name(&m.id), Some(m.id.clone()));
        if lb_chat::apple::is(&m.id) {
            groups.on_device.push(entry);
        } else if lb_chat::chatgpt::is_chatgpt_model(&m.id) {
            groups.chatgpt.push(entry);
        } else {
            groups.anthropic.push(entry);
        }
    }
    groups
}

const DOWNLOAD: &str = "download:";
const UPDATE: &str = "update:";

fn chore(value: Option<&str>) -> Option<Harness> {
    let value = value?;
    let id = value
        .strip_prefix(DOWNLOAD)
        .or_else(|| value.strip_prefix(UPDATE))?;
    Harness::named(id)
}

fn options(options: &[(&str, Option<&str>)]) -> Options {
    let owned =
        |(label, value): &(&str, Option<&str>)| (label.to_string(), value.map(str::to_string));
    options.iter().map(owned).collect()
}

pub(super) fn is_touch(ctx: &egui::Context) -> bool {
    matches!(ctx.os(), egui::os::OperatingSystem::IOS | egui::os::OperatingSystem::Android)
}

/// Consumes Enter / Shift+Enter / Cmd+Enter for a composer or inline-edit field
/// according to `shortcut`. Returns `true` when the chord should submit the message.
fn consume_send_or_newline(
    ctx: &egui::Context, field: &mut MdEdit, shortcut: SendShortcut, completing: bool,
    composing: bool,
) -> bool {
    if composing {
        return false;
    }
    match shortcut {
        SendShortcut::Enter => {
            let in_code_block = field.cursor_in_code_block();
            let sent = ctx.input_mut(|i| {
                i.consume_key(Modifiers::COMMAND, Key::Enter)
                    || (!completing
                        && !in_code_block
                        && i.consume_key_exact(Modifiers::NONE, Key::Enter))
            });
            if sent {
                return true;
            }
            if !completing
                && ctx.input_mut(|i| {
                    i.consume_key_exact(Modifiers::SHIFT, Key::Enter)
                        || (in_code_block && i.consume_key_exact(Modifiers::NONE, Key::Enter))
                })
            {
                field
                    .event
                    .internal_events
                    .push(crate::tab::markdown_editor::input::Event::Newline { shift: false });
            }
            false
        }
        SendShortcut::CmdEnter => {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                return true;
            }
            if !completing {
                if ctx.input_mut(|i| i.consume_key_exact(Modifiers::NONE, Key::Enter)) {
                    field
                        .event
                        .internal_events
                        .push(crate::tab::markdown_editor::input::Event::Newline { shift: false });
                } else if ctx.input_mut(|i| i.consume_key_exact(Modifiers::SHIFT, Key::Enter)) {
                    field
                        .event
                        .internal_events
                        .push(crate::tab::markdown_editor::input::Event::Newline { shift: true });
                }
            }
            false
        }
    }
}

fn has_ime_event(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))))
}

fn has_typing_input(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|e| match e {
            egui::Event::Text(text) => !text.is_empty(),
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => !text.is_empty(),
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => !text.is_empty(),
            _ => false,
        })
    })
}

fn is_settled_tool(step: &Step, turn_running: bool) -> Option<&Tool> {
    let Step::Tool(tool) = step else { return None };
    let settled = (!turn_running || tool.done)
        && !tool.failed
        && tool.pictures.is_empty()
        && tool.background != Some(TaskStatus::Running);
    settled.then_some(tool.as_ref())
}

/// Quiet one-line summary for a collapsed run of consecutive settled tool calls,
/// e.g. `"3 tool calls · Read 2, Ran 1"`.
pub(super) fn tool_group_summary(tools: &[&Tool]) -> String {
    let total = tools.len();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for tool in tools {
        let verb = tool.verb_after();
        if let Some((_, n)) = counts.iter_mut().find(|(v, _)| *v == verb) {
            *n += 1;
        } else {
            counts.push((verb, 1));
        }
    }
    let noun = if total == 1 { "tool call" } else { "tool calls" };
    if counts.is_empty() {
        return format!("{total} {noun}");
    }
    let shown: Vec<String> = counts
        .iter()
        .take(3)
        .map(|(verb, n)| format!("{verb} {n}"))
        .collect();
    let more = counts.len().saturating_sub(3);
    let breakdown =
        if more > 0 { format!("{}, +{more} more", shown.join(", ")) } else { shown.join(", ") };
    format!("{total} {noun} · {breakdown}")
}

impl Thread {
    pub fn show(&mut self, ui: &mut Ui) -> (Rect, bool, bool) {
        self.poll_run();
        self.poll_offer();
        self.poll_handoff();
        self.poll_clear();
        self.poll_continue_modal();
        self.poll_git_repo();
        self.poll_artifacts();
        if !self.embedded {
            self.persistence.set_thread_unseen(self.id, false);
        }
        if let Some(lines) = arrived(&mut self.recovering) {
            self.take(lines);
        }
        if let Some(dir) = arrived(&mut self.picking).flatten() {
            self.set_prefs(ThreadPrefs { dir: Some(dir), ..self.prefs.clone() });
        }
        if let Some(forked) = self.poll_fork() {
            ui.ctx().open_file(forked, true);
        }
        let host = self.host();
        let elsewhere = matches!(host, Host::Elsewhere { .. });

        let t = ui.ctx().get_lb_theme();
        let now = Local::now().timestamp_millis();
        let full = ui.available_rect_before_wrap();
        let narrow = full.width() < NARROW;
        let width = (full.width() - 2.0 * EDGE).clamp(120.0, COLUMN);
        let left = full.left() + ((full.width() - width) / 2.0).max(EDGE);
        let lay = Lay { left, width, narrow };

        let touch = is_touch(ui.ctx());
        self.error_expanded &= self.error.is_some();

        // the message box takes its keys before anything is laid out, so it grows this frame
        let composer_id = self.salt.with("thread_composer");
        let mut send = false;
        if elsewhere || self.reviewing != self.asking {
            self.reviewing = None;
        }
        let mut settings_open = self.touch_menu.is_some()
            || ["thread_model", "thread_authorization"]
                .into_iter()
                .any(|name| context_menu::is_open_id(ui.ctx(), self.salt.with(name)));
        if settings_open && !self.embedded && !elsewhere {
            let touch_menu_rect = self
                .touch_menu
                .and_then(|_| ui.ctx().read_response(self.salt.with("thread_touch_menu")))
                .map(|r| r.rect);
            let pressed_pos = ui.input(|i| {
                i.pointer
                    .primary_pressed()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            });
            let tapped_composer = self.text_rect.is_finite()
                && pressed_pos.is_some_and(|pos| {
                    self.text_rect.contains(pos)
                        && !touch_menu_rect.is_some_and(|r| r.contains(pos))
                        && ui
                            .ctx()
                            .layer_id_at(pos)
                            .is_none_or(|layer| layer.order < Order::Foreground)
                });
            if has_typing_input(ui.ctx()) || tapped_composer {
                context_menu::close(ui.ctx());
                self.touch_menu = None;
                settings_open = false;
                if self.editing.is_none() {
                    ui.memory_mut(|m| m.request_focus(composer_id));
                }
            }
        }
        let ime_event = has_ime_event(ui.ctx());
        let send_shortcut = self.persistence.get_composer_send_shortcut();
        if let Some(edit) = &mut self.editing {
            edit.rect = Rect::NOTHING;
            let id = self.salt.with(edit.turn).with("edit_prompt");
            if !self.embedded && !elsewhere && !settings_open && ui.memory(|m| m.has_focus(id)) {
                let composing = edit.field.renderer.ime_marked.is_some() || ime_event;
                let completing = edit.field.emoji_completions.active
                    || edit.field.link_completions.active
                    || edit.field.language_completions.active;
                if !composing && ui.input_mut(|i| i.consume_key_exact(Modifiers::NONE, Key::Escape))
                {
                    self.keep();
                } else if consume_send_or_newline(
                    ui.ctx(),
                    &mut edit.field,
                    send_shortcut,
                    completing,
                    composing,
                ) {
                    self.save_edit();
                } else {
                    let events = edit.field.drain_workspace_events(ui.ctx());
                    edit.field.event.internal_events.extend(events);
                    let _ = edit.field.handle_input(ui.ctx(), id);
                }
            }
        }
        let modal_open = self.has_modal();
        if modal_open || !ui.is_enabled() {
            ui.memory_mut(|m| {
                if m.has_focus(composer_id) {
                    m.surrender_focus(composer_id);
                }
            });
        }
        if ui.is_enabled() && !self.embedded && !elsewhere && !modal_open && !settings_open {
            if !self.initialized || ui.memory(|m| m.focused().is_none()) {
                ui.memory_mut(|m| m.request_focus(composer_id));
            }
            let completing = self.composer.emoji_completions.active
                || self.composer.link_completions.active
                || self.composer.language_completions.active;
            let focused = ui.memory(|m| m.has_focus(composer_id));
            let composing = self.composer.renderer.ime_marked.is_some() || ime_event;
            send = focused
                && self.editing.is_none()
                && consume_send_or_newline(
                    ui.ctx(),
                    &mut self.composer,
                    send_shortcut,
                    completing,
                    composing,
                );
            if focused && self.editing.is_none() && !completing && !composing {
                let pressed =
                    |key: Key| ui.input(|i| i.key_pressed(key) && i.modifiers == Modifiers::NONE);
                let running = self.run.as_ref().is_some_and(|run| !run.open.is_empty());
                let mut took = None;
                if pressed(Key::Escape) && self.keying {
                    self.keying = false;
                    took = Some(Key::Escape);
                } else if pressed(Key::Escape) && self.signing_hint().is_some() {
                    self.stop_signing();
                    took = Some(Key::Escape);
                } else if pressed(Key::Escape) && running {
                    self.tell(Command::Stop);
                    took = Some(Key::Escape);
                } else if pressed(Key::ArrowUp) && self.recall(true) {
                    took = Some(Key::ArrowUp);
                } else if pressed(Key::ArrowDown) && self.recall(false) {
                    took = Some(Key::ArrowDown);
                }
                if let Some(key) = took {
                    ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, key));
                }
            }
            let reading = self.rows.iter().any(|row| {
                let salt = self.salt.with(row.view.id);
                ui.memory(|m| {
                    m.has_focus(salt.with("answer"))
                        || m.has_focus(salt.with("prompt"))
                        || m.has_focus(salt.with("remark"))
                        || row
                            .said
                            .keys()
                            .any(|idx| m.has_focus(salt.with(("said", *idx))))
                })
            });
            let typed = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_))));
            if reading && typed {
                ui.memory_mut(|m| m.request_focus(composer_id));
            }
            let events = self.composer.drain_workspace_events(ui.ctx());
            self.composer.event.internal_events.extend(events);
            let _ = self.composer.handle_input(ui.ctx(), composer_id);
        }
        self.initialized = true;

        let text_width = lay.width - 2.0 * BOX_PAD;
        let box_pad_y = if touch { TOUCH_BOX_PAD_Y } else { BOX_PAD };
        let min_rows = if touch { 1.0 } else { 2.0 };
        let settings_height = if touch { TOUCH_SETTINGS_HEIGHT } else { SETTINGS_HEIGHT };
        let text_height = (self.composer.measure_height(text_width) + TEXT_DESCENDER_PAD)
            .clamp(min_rows * self.composer.row_height() + TEXT_DESCENDER_PAD, BOX_TEXT_MAX);
        let box_height = match elsewhere {
            true => {
                if touch && lay.width < 460.0 {
                    Space::Sm.pts()
                        + (TRACE_SIZE * 1.4).ceil()
                        + Space::Sm.pts()
                        + TOUCH_BUTTON_HEIGHT
                        + Space::Xs.pts()
                        + TOUCH_BUTTON_HEIGHT
                        + Space::Sm.pts()
                } else {
                    Space::Sm.pts()
                        + (if touch { TOUCH_BUTTON_HEIGHT } else { TOOLBAR })
                        + Space::Sm.pts()
                }
            }
            false => {
                box_pad_y + text_height + BOX_TOOLBAR_GAP + settings_height + BOX_TOOLBAR_BOTTOM_PAD
            }
        };
        let keyboard = ui.memory(|m| m.data.get_temp::<f32>(Id::unique("ws_keyboard_height")));
        let below = if keyboard.unwrap_or(0.0) > 0.0 { EDGE } else { BARS };
        let box_rect = Rect::from_min_size(
            pos2(lay.left, full.bottom() - below - box_height),
            vec2(lay.width, box_height),
        );
        let approvals = self.approvals();
        let approval_open = !self.embedded && !elsewhere && !approvals.is_empty();
        let open_t = ui.ctx().animate_bool_with_time(
            self.salt.with("approval_open"),
            approval_open,
            APPROVAL_OPEN_SECS,
        );
        let open_eased = 1.0 - (1.0 - open_t).powi(3);
        let has_approval_panel = open_t > 0.001 && (approval_open || self.last_approval.is_some());
        let approval_width = (lay.width - 2.0 * APPROVAL_SIDE_INSET).max(120.0);

        let swap_id = self.salt.with("approval_swap");
        let now_secs = ui.input(|i| i.time);
        let active_idx = if approvals.is_empty() {
            0
        } else {
            self.active_approval_idx(ui.ctx(), approvals.len())
        };
        if approval_open {
            self.last_approval = Some(approvals[active_idx].clone());
        }
        let shown_approval = if approval_open {
            approvals.get(active_idx).cloned()
        } else {
            self.last_approval.clone()
        };
        let (prev_idx, mut swap_at, mut swap_dir, mut from_h, last_h) = ui
            .ctx()
            .data_mut(|d| d.get_temp::<(usize, Option<f64>, f32, Option<f32>, f32)>(swap_id))
            .unwrap_or((active_idx, None, 1.0, None, 0.0));
        if approval_open && active_idx != prev_idx {
            swap_dir = if active_idx > prev_idx { 1.0 } else { -1.0 };
            swap_at = Some(now_secs);
            from_h = (last_h > 0.0).then_some(last_h);
        }
        let page_t = match swap_at {
            Some(started) => {
                let raw = ((now_secs - started) / APPROVAL_SWAP_SECS).clamp(0.0, 1.0) as f32;
                if raw < 1.0 {
                    ui.ctx().request_repaint();
                } else {
                    swap_at = None;
                    from_h = None;
                }
                1.0 - (1.0 - raw).powi(3)
            }
            None => 1.0,
        };
        let target_approval_h = match shown_approval.as_ref() {
            Some(approval) if has_approval_panel => {
                self.measure_one_approval(ui, approval_width, approval)
            }
            _ => 0.0,
        };
        let animated_approval_h = match from_h {
            Some(fh) if page_t < 1.0 => fh + (target_approval_h - fh) * page_t,
            _ => target_approval_h,
        };
        let visible_approval_h =
            if has_approval_panel { animated_approval_h * open_eased } else { 0.0 };
        if has_approval_panel {
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    swap_id,
                    (active_idx, swap_at, swap_dir, from_h, animated_approval_h),
                );
            });
        } else {
            self.last_approval = None;
            ui.ctx()
                .data_mut(|d| d.remove::<(usize, Option<f64>, f32, Option<f32>, f32)>(swap_id));
        }
        let approval_rect = Rect::from_min_size(
            pos2(lay.left + APPROVAL_SIDE_INSET, box_rect.top() - visible_approval_h),
            vec2(approval_width, visible_approval_h),
        );
        let notes_height = self.measure_notes_height(ui, lay.width, touch, elsewhere);
        let turns = match self.embedded {
            true => full,
            false => {
                Rect::from_min_max(full.min, pos2(full.right(), approval_rect.top() - notes_height))
            }
        };

        self.show_turns(ui, &t, &lay, turns, now);
        self.text_rect = Rect::NOTHING;
        if !self.embedded {
            let notes =
                Rect::from_min_size(pos2(lay.left, turns.bottom()), vec2(lay.width, notes_height));
            self.show_notes(ui, &t, notes, touch, elsewhere);
            if has_approval_panel {
                if let Some(approval) = shown_approval {
                    let slide_x = swap_dir * (1.0 - page_t) * 16.0;
                    let page_opacity = page_t.powf(1.4);
                    let open_opacity = open_eased.powf(1.3);
                    let content_opacity = open_opacity * page_opacity;
                    let full_panel = Rect::from_min_size(
                        pos2(approval_rect.left(), box_rect.top() - animated_approval_h),
                        vec2(approval_width, animated_approval_h),
                    );
                    self.show_approval_panel(
                        ui,
                        &t,
                        approval_rect,
                        full_panel,
                        &approval,
                        active_idx,
                        approvals.len().max(1),
                        approval_open && page_t >= 0.99,
                        slide_x,
                        open_opacity,
                        content_opacity,
                    );
                }
            }
            match host {
                Host::Elsewhere { by, device } => self.show_fork(ui, &t, box_rect, &by, &device),
                _ => {
                    self.show_box(
                        ui,
                        &t,
                        box_rect,
                        text_height,
                        box_pad_y,
                        settings_height,
                        composer_id,
                        send,
                        touch,
                    );
                    self.composer.show_completions(ui);
                }
            }
            self.show_artifact_modal(ui, &t, touch);
            self.show_continue_modal(ui, &t, touch);
        }
        let mut field = &self.composer;
        let mut field_id = composer_id;
        if let Some(edit) = &self.editing {
            let id = self.salt.with(edit.turn).with("edit_prompt");
            if edit.rect.is_finite() && ui.memory(|m| m.has_focus(id)) {
                self.text_rect = edit.rect;
                field = &edit.field;
                field_id = id;
            }
        }
        if self.touch_menu.is_some() || self.has_modal() {
            self.text_rect = Rect::NOTHING;
        }
        let seqs = (field_id, field.renderer.buffer.current.seq, field.renderer.text_seq);
        let reported = std::mem::replace(&mut self.reported, seqs);
        let field_changed = seqs.0 != reported.0;
        (
            self.text_rect,
            field_changed || seqs.1 != reported.1,
            field_changed || seqs.2 != reported.2,
        )
    }

    fn show_turns(&mut self, ui: &mut Ui, t: &Theme, lay: &Lay, rect: Rect, now: i64) {
        let touch = is_touch(ui.ctx());
        let scroll_delta = ui.input(|i| i.smooth_scroll_delta);
        let wheel_event_y: f32 = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                    _ => None,
                })
                .sum()
        });
        let pointer_in_rect = ui.rect_contains_pointer(rect);
        let overlay_open = self.touch_menu.is_some()
            || self.has_modal()
            || ["thread_model", "thread_authorization"]
                .into_iter()
                .any(|name| context_menu::is_open_id(ui.ctx(), self.salt.with(name)));
        let steps = if touch { 0 } else { self.marker_steps(ui, rect) };
        let no_hover = ui.input(|i| i.pointer.hover_pos().is_none());
        let wheel_in_turns = pointer_in_rect || (no_hover && !overlay_open && steps == 0);
        self.user_scrolled = wheel_in_turns && scroll_delta != egui::Vec2::ZERO;
        let frame = ui.ctx().cumulative_frame_nr();
        let seek = self
            .seek
            .filter(|seek| frame == seek.1 + 1)
            .map(|seek| seek.0);

        // Stay pinned to the bottom through streaming layout growth until the user
        // explicitly scrolls or drags up, or navigates via a marker.
        let wheel_up = wheel_in_turns && (scroll_delta.y > 0.0 || wheel_event_y > 0.0);
        let wheel_down = wheel_in_turns && (scroll_delta.y < 0.0 || wheel_event_y < 0.0);
        let drag_up = !overlay_open
            && ui.input(|i| {
                (i.pointer.primary_down() || i.any_touches())
                    && i.pointer.press_origin().is_some_and(|p| rect.contains(p))
                    && i.pointer.delta().y > 0.0
            });
        let drag_down = !overlay_open
            && ui.input(|i| {
                (i.pointer.primary_down() || i.any_touches())
                    && i.pointer.press_origin().is_some_and(|p| rect.contains(p))
                    && i.pointer.delta().y < 0.0
            });
        if wheel_up || drag_up || seek.is_some() || steps != 0 {
            self.following = false;
        }
        let jumping = std::mem::take(&mut self.jump);
        if jumping {
            self.following = true;
        }
        let following = self.following && seek.is_none();
        let out = ui
            .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                ScrollArea::vertical()
                    .id_salt(self.salt.with("thread_turns"))
                    .auto_shrink([false, false])
                    .stick_to_bottom(following)
                    .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        let origin = ui.cursor().min;
                        let mut areas = Vec::new();
                        let mut marks = Vec::new();
                        let mut y = origin.y + TURN_GAP.max(BARS);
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
                            if hand(ui, rect, self.salt.with("thread_forked_from")).clicked() {
                                ui.ctx().open_file(*from, true);
                            }
                            note.paint(ui.painter(), rect.min);
                            y = rect.bottom() + TURN_GAP;
                        } else if self.rows.is_empty() {
                            let hint = match (self.lockbook(), self.keyless) {
                                (false, _) => {
                                    "Send a message to start a session on this device. Anyone \
                                     with the thread can follow it, and fork it to continue on \
                                     theirs."
                                }
                                (true, false) => {
                                    "Ask Lockbook's agent about the notes in this folder. It \
                                     reads, searches and edits them, and looks things up on the \
                                     web."
                                }
                                (true, true) => {
                                    "Lockbook's agent can answer with ChatGPT (sign in from the \
                                     model menu below) or Claude through an Anthropic API key. \
                                     Paste an API key below: it's kept in your notes under \
                                     /.agent/providers, and reaches your other devices with them."
                                }
                            };
                            let hint = GlyphonLabel::new(hint, t.neutral_fg_secondary())
                                .role(TypeRole::Body)
                                .max_width(lay.width)
                                .build(ui.ctx());
                            let top = y;
                            y += hint.size.y;
                            hint.paint(ui.painter(), pos2(lay.left, top));
                        }
                        let mut running = self.working();
                        let sending = self.sending.iter().map(|_| State::Sending);
                        let states: Vec<State> = self
                            .rows
                            .iter()
                            .map(|row| self.state(&row.view, now))
                            .chain(sending)
                            .collect();
                        let busy = states.contains(&State::Running);
                        let asked = Cell::new(None);
                        let agent = self.agent();
                        let settled = self.can_edit_messages(now);
                        let first_queued = states.iter().enumerate().find_map(|(at, state)| {
                            let id = match at.checked_sub(self.rows.len()) {
                                Some(at) => self.sending[at].view.id,
                                None => self.rows[at].view.id,
                            };
                            (busy
                                && *state == State::Sent
                                && self.run.as_ref().is_some_and(|run| run.open.contains(&id)))
                            .then_some(id)
                        });
                        let mut authors = self
                            .rows
                            .iter()
                            .chain(&self.sending)
                            .filter(|row| !row.view.from_task)
                            .map(|row| row.view.by.as_str());
                        let multiple_authors = authors
                            .next()
                            .is_some_and(|first| authors.any(|author| author != first));
                        let dividers = self.session_dividers();
                        // Lazily allocate a read-only Markdown reader for `remark` only while streaming.
                        if let Some(writing) = &self.writing {
                            if !writing.text.trim().is_empty() {
                                if let Some(idx) =
                                    self.rows.iter().position(|r| r.view.id == writing.turn)
                                {
                                    if !self.rows[idx].view.answer.is_empty()
                                        && self.rows[idx].remark.is_none()
                                    {
                                        let reader = self.reader(Some(writing.turn));
                                        self.rows[idx].remark = Some(reader);
                                    }
                                }
                            }
                        }
                        for (at, state) in states.into_iter().enumerate() {
                            running |= !matches!(state, State::Quiet | State::Ended(_));
                            let row = match at.checked_sub(self.rows.len()) {
                                Some(at) => &mut self.sending[at],
                                None => &mut self.rows[at],
                            };
                            let id = row.view.id;
                            let mine = row.view.by == self.me && row.view.device == self.device;
                            let queued = busy
                                && state == State::Sent
                                && self.run.as_ref().is_some_and(|run| run.open.contains(&id));
                            let cx = Turn {
                                t,
                                lay,
                                state,
                                writing: self.writing.as_ref().filter(|w| w.turn == id),
                                following,
                                touch,
                                now,
                                salt: self.salt.with(id),
                                agent,
                                show_sender: multiple_authors && row.view.by != self.me,
                                queued,
                                next_up: queued && first_queued == Some(id),
                                editable: settled
                                    && mine
                                    && !self.embedded
                                    && agent != Agent::Runs(Harness::Antigravity),
                                forkable: !self.embedded
                                    && self.forking.is_none()
                                    && state != State::Sending,
                                asked: &asked,
                            };
                            if !row.view.from_task {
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
                            let edit = self.editing.as_mut().filter(|edit| edit.turn == id);
                            y = cx.show(ui, row, y, &mut areas, edit) + TURN_GAP;
                            if let Some(divider_label) = dividers.get(&id) {
                                y = paint_session_divider(
                                    ui,
                                    t,
                                    self.salt.with(("session_divider", id)),
                                    lay,
                                    y - TURN_GAP / 2.0,
                                    divider_label,
                                ) + TURN_GAP;
                            }
                        }
                        if !self.embedded && (!self.rows.is_empty() || !self.sending.is_empty()) {
                            // This padding scrolls with the conversation.
                            y = y - TURN_GAP + CONVERSATION_BOTTOM_PAD;
                        }
                        match asked.get() {
                            Some(Ask::SendNow) => self.tell(Command::SendNow),
                            Some(Ask::Unsend(turn)) => self.tell(Command::Unsend(turn)),
                            Some(Ask::Edit(turn)) => self.edit(turn),
                            Some(Ask::Fork(turn, reply)) => self.fork_message(turn, reply),
                            None => {}
                        }
                        crate::paint_text(ui.painter(), ui.clip_rect(), areas);
                        ui.allocate_rect(
                            Rect::from_min_max(origin, pos2(origin.x + ui.available_width(), y)),
                            Sense::hover(),
                        );
                        if jumping {
                            let end = Rect::from_min_size(
                                pos2(origin.x, (y - 1.0).max(origin.y)),
                                vec2(1.0, 1.0),
                            );
                            ui.scroll_to_rect_animation(
                                end,
                                Some(Align::BOTTOM),
                                ScrollAnimation::none(),
                            );
                        }
                        if running {
                            // the spinner turns and the clock counts
                            ui.ctx().request_repaint_after(Duration::from_millis(40));
                        }
                        marks
                    })
            })
            .inner;
        let end = (out.content_size.y - out.inner_rect.height()).max(0.0);
        let offset = out.state.clamped_offset().y;
        if !following && seek.is_none() {
            if (wheel_down || drag_down) && offset >= end - 4.0 {
                self.following = true;
            }
        } else if following
            && !jumping
            && offset < end - 2.0
            && offset + 2.0 < self.last_scroll_offset
            && self.last_scroll_offset > 0.0
            && ui.input(|i| i.pointer.any_down() || i.any_touches())
        {
            self.following = false;
        }
        self.last_scroll_offset = offset;
        if !touch {
            self.rail(ui, t, rect, out.inner_rect, &out.inner, steps);
        }
    }

    fn marker_steps(&mut self, ui: &Ui, rect: Rect) -> i32 {
        let over = ui.rect_contains_pointer(rect);
        let mut steps = 0;
        ui.input_mut(|i| {
            for event in &i.events {
                let egui::Event::MouseWheel { unit, delta, phase, source, modifiers } = *event
                else {
                    continue;
                };
                if source == MouseWheelSource::Momentum {
                    continue;
                }
                if !(over && modifiers.alt) {
                    self.detent = None;
                    continue;
                }
                let moved = -delta.x - delta.y;
                let moved = match (source, unit) {
                    (MouseWheelSource::Wheel, _) | (_, MouseWheelUnit::Page) => {
                        DETENT * f32::from(i8::from(moved > 0.0) - i8::from(moved < 0.0))
                    }
                    (_, MouseWheelUnit::Point) => moved,
                    (_, MouseWheelUnit::Line) => moved * DETENT,
                };
                let carried = self
                    .detent
                    .filter(|at| phase != TouchPhase::Start && at * moved >= 0.0);
                let travel = carried.unwrap_or(0.0) + moved;
                let whole = (travel / DETENT).trunc();
                steps += whole as i32;
                self.detent = Some(travel - whole * DETENT);
            }
            if self.detent.is_some() {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
            }
        });
        steps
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
        let turn = |at: usize| match at.checked_sub(self.rows.len()) {
            Some(at) => &self.sending[at].view,
            None => &self.rows[at].view,
        };
        let frame = ui.ctx().cumulative_frame_nr();
        let landed = view.top() + TURN_GAP / 2.0 + ui.spacing().item_spacing.y;
        let heading = self
            .seek
            .filter(|seek| frame < seek.1 + 3)
            .and_then(|seek| marks.iter().position(|mark| turn(mark.0).id == seek.0));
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
            let ink = match self.bookmarks.contains(&turn(mark.0).id) {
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

        let chosen = over.map(|over| turn(marks[over].0).id);
        let beside = strip.left() - Space::Xs.pts();
        let fits = beside - rect.left() >= MARK_CARD + 2.0 * Space::Sm.pts();
        if let Some(over) = over.filter(|_| fits && ui.input(|i| !i.any_touches())) {
            self.mark_card(ui, t, pos2(beside, center(over)), rect, turn(marks[over].0));
        }
        let sought = match chosen.filter(|_| resp.clicked()) {
            Some(id) if ui.input(|i| i.modifiers.command) => {
                self.bookmark(id);
                None
            }
            Some(id) => Some(id),
            None => stepped.map(|at| turn(marks[at].0).id),
        };
        if let Some(id) = sought {
            self.seek = Some((id, frame));
            ui.ctx().request_repaint();
        }
    }

    fn mark_card(&self, ui: &Ui, t: &Theme, beside: Pos2, within: Rect, view: &TurnView) {
        let dim = t.neutral_fg_secondary();
        let said = strip_code_fences_for_preview(&view.prompt);
        let agent = self.agent().title();
        let agent = match view.model.as_deref() {
            Some(model) => format!("{agent} · {}", display_model_name(model)),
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
                    let hint_ink = if t.light() { t.neutral_fg_secondary() } else { t.neutral() };
                    for hint in hints.into_iter().flatten() {
                        ui.label(TypeRole::Body.rich(hint).color(hint_ink));
                    }
                });
            });
    }

    fn measure_error_note_height(&self, ui: &Ui, width: f32, touch: bool) -> f32 {
        let Some(error) = &self.error else { return 0.0 };
        let base = if touch { TOUCH_WAITING_ROW } else { WAITING_ROW };
        if !self.error_expanded {
            return base;
        }
        let pad = Space::Sm.pts();
        let inner_w = (width - 2.0 * pad).max(80.0);
        let label = GlyphonLabel::new(error, Color32::PLACEHOLDER)
            .font_size(TRACE_SIZE)
            .max_width(inner_w)
            .build(ui.ctx());
        let btn_h = if touch { TOUCH_BUTTON_HEIGHT } else { 22.0 };
        let body_h = label.size.y.min(ERROR_EXPANDED_MAX);
        pad + body_h + Space::Xs.pts() + btn_h + pad + Space::Xs.pts()
    }

    fn measure_notes_height(&self, ui: &Ui, width: f32, touch: bool, elsewhere: bool) -> f32 {
        let row_h = if touch { TOUCH_WAITING_ROW } else { WAITING_ROW };
        let behind = self
            .tasks
            .iter()
            .any(|task| task.status == TaskStatus::Running);
        let mut h = 0.0;
        if self.error.is_some() {
            h += self.measure_error_note_height(ui, width, touch);
        }
        if self.updated.is_some() {
            h += row_h;
        }
        if !elsewhere && self.pending_harness.is_some() {
            h += row_h;
        }
        if self.signing_row() {
            h += row_h;
        }
        if !elsewhere && self.asking.is_some() {
            h += if touch { ACCESS_ROW_TOUCH } else { ACCESS_ROW_DESKTOP } + Space::Xs.pts();
        }
        if behind {
            h += row_h;
        }
        h
    }

    fn show_notes(&mut self, ui: &mut Ui, t: &Theme, rect: Rect, touch: bool, elsewhere: bool) {
        let row_h = if touch { TOUCH_WAITING_ROW } else { WAITING_ROW };
        let mut y = rect.top();
        if let Some(error) = self.error.clone() {
            let h = self.measure_error_note_height(ui, rect.width(), touch);
            let row = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), h));
            if self.show_error_note(ui, t, row, &error, touch) {
                self.error = None;
                self.error_expanded = false;
            }
            y += h;
        }

        if let Some(updated) = self.updated.clone() {
            let row = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), row_h));
            if self.note(ui, t, row, &updated, t.neutral_fg_secondary(), "Hide") {
                self.updated = None;
            }
            y += row_h;
        }

        if !elsewhere {
            if let Some(pending) = self.pending_harness {
                let row = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), row_h));
                let notice = format!("Next message switches to {}", pending.title());
                if self.note(ui, t, row, &notice, t.neutral_fg_secondary(), "Cancel switch") {
                    self.pending_harness = None;
                    if let Some(Agent::Runs(current)) = self.session_agent() {
                        let dir = self.dir().or_else(|| self.prefs.dir.clone());
                        self.set_prefs(ThreadPrefs {
                            harness: Agent::Runs(current).pref(),
                            dir,
                            auto_attach_embeds: self.prefs.auto_attach_embeds,
                            capture_git_checkpoint: self.prefs.capture_git_checkpoint,
                            use_new_worktree: self.prefs.use_new_worktree,
                            ..Default::default()
                        });
                    }
                }
                y += row_h;
            }
        }

        if self.signing_row() {
            let row = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), row_h));
            self.show_signing(ui, t, row);
            y += row_h;
        }

        if !elsewhere {
            if let Some(asking) = self.asking.clone() {
                let card_h = if touch { ACCESS_ROW_TOUCH } else { ACCESS_ROW_DESKTOP };
                let card = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), card_h));
                if let Some(answer) = self.ask(ui, t, card, &asking) {
                    self.answer(answer.allows());
                }
                y += card_h + Space::Xs.pts();
            }
        }

        let row = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), row_h));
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
        let ids: Vec<String> = running.iter().map(|task| task.id.clone()).collect();
        let can_stop = self.run.is_some();
        let stop_size = if touch { TOUCH_ACTION_SIZE } else { 18.0 };
        let room = if can_stop { stop_size + Space::Sm.pts() } else { 0.0 };
        spinner(ui, t, pos2(row.left() + 7.0, row.center().y));
        let label = GlyphonLabel::new(&text, t.neutral_fg_secondary())
            .font_size(TRACE_SIZE)
            .max_width((row.width() - INDENT - room).max(40.0))
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let top = row.center().y - label.size.y / 2.0;
        let wide = label.size.x;
        label.paint(ui.painter(), pos2(row.left() + INDENT, top));
        if can_stop {
            let at = pos2(
                row.left() + INDENT + wide + Space::Sm.pts() + stop_size / 2.0,
                row.center().y,
            );
            let button = Rect::from_center_size(at, vec2(stop_size, stop_size));
            let resp = hand(ui, button, self.salt.with("thread_behind_stop"));
            if resp.hovered() {
                ui.painter()
                    .rect_filled(button, Radius::Control.corner(), t.neutral_bg_tertiary());
            }
            let square = Rect::from_center_size(button.center(), vec2(7.0, 7.0));
            ui.painter().rect_filled(square, 2, t.danger());
            tip_text(ui.ctx(), &resp, "Stop what's running in the background");
            if resp.clicked() {
                for id in ids {
                    self.tell(Command::StopTask(id));
                }
            }
        }
    }

    fn show_error_note(
        &mut self, ui: &mut Ui, t: &Theme, row: Rect, error: &str, touch: bool,
    ) -> bool {
        let close_w = if touch { TOUCH_ACTION_SIZE } else { WAITING_ROW };
        if !self.error_expanded {
            let label = GlyphonLabel::new(&error.replace('\n', " "), t.danger())
                .font_size(TRACE_SIZE)
                .max_width((row.width() - close_w - Space::Xs.pts()).max(40.0))
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let at = pos2(row.left(), row.center().y - label.size.y / 2.0);
            let hit_rect = Rect::from_min_max(row.min, pos2(row.right() - close_w, row.bottom()));
            let expandable = label.elided || error.contains('\n') || touch;
            let whole = if expandable {
                hand(ui, hit_rect, self.salt.with(("error_note", "expand")))
            } else {
                ui.interact(
                    Rect::from_min_size(at, label.size),
                    self.salt.with(("error_note", "said")),
                    Sense::hover(),
                )
            };
            if !touch {
                let tip = if label.elided || error.contains('\n') {
                    format!("{error}\n(Click to expand)")
                } else {
                    error.to_string()
                };
                tip_text(ui.ctx(), &whole, tip);
            }
            if expandable && whole.clicked() {
                self.error_expanded = true;
            }
            label.paint(ui.painter(), at);
            let close = Rect::from_min_max(pos2(row.right() - close_w, row.top()), row.max);
            let resp = ui.interact(close, self.salt.with("Dismiss"), sense_click());
            let ink = if resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
            let x = ui
                .painter()
                .layout_no_wrap(phosphor::X.into(), phosphor_font_id(12.0), ink);
            ui.painter().galley(close.center() - x.size() / 2.0, x, ink);
            tip_text(ui.ctx(), &resp, "Dismiss");
            return resp.clicked();
        }

        // Expanded inline error card so the full error is readable and copyable on touch & desktop.
        let card = Rect::from_min_max(row.min, pos2(row.right(), row.bottom() - Space::Xs.pts()));
        let fill = t.neutral_bg_secondary().lerp_to_gamma(t.danger(), 0.08);
        if t.high_contrast {
            let border = t.danger().lerp_to_gamma(t.neutral_bg_tertiary(), 0.65);
            paint_plate(ui, card, Radius::Control.corner(), fill, border);
        } else {
            ui.painter()
                .rect_filled(card, Radius::Control.corner(), fill);
        }
        let pad = Space::Sm.pts();
        let inner = card.shrink(pad);
        let btn_h = if touch { TOUCH_BUTTON_HEIGHT } else { 22.0 };
        let body_h = (inner.height() - btn_h - Space::Xs.pts()).max(16.0);
        let body_rect = Rect::from_min_size(inner.min, vec2(inner.width(), body_h));
        ui.scope_builder(UiBuilder::new().max_rect(body_rect), |ui| {
            ui.set_clip_rect(body_rect.intersect(ui.clip_rect()));
            ScrollArea::vertical()
                .id_salt(self.salt.with("error_note_scroll"))
                .auto_shrink([false, false])
                .max_height(body_h)
                .show(ui, |ui| {
                    let label = GlyphonLabel::new(error, t.danger())
                        .font_size(TRACE_SIZE)
                        .max_width(inner.width())
                        .build(ui.ctx());
                    let (slot, _) = ui.allocate_exact_size(label.size, Sense::hover());
                    label.paint(ui.painter(), slot.min);
                });
        });

        let btn_y = inner.bottom() - btn_h;
        let mut right = inner.right();
        let mut dismissed = false;
        for (label, primary) in [("Dismiss", true), ("Collapse", false), ("Copy", false)] {
            let (plate, ink) = match primary {
                true => (t.neutral_fg(), t.neutral_bg()),
                false => (t.neutral_bg_tertiary(), t.neutral_fg()),
            };
            let said =
                ui.painter()
                    .layout_no_wrap(label.into(), FontId::proportional(TRACE_SIZE), ink);
            let w = (said.size().x + 2.0 * Space::Sm.pts()).max(if touch { 68.0 } else { 0.0 });
            let button = Rect::from_min_size(pos2(right - w, btn_y), vec2(w, btn_h));
            let resp = hand(ui, button, self.salt.with(("error_note_btn", label)));
            ui.painter()
                .rect_filled(button, Radius::Control.corner(), plate);
            ui.painter()
                .galley(button.center() - said.size() / 2.0, said, ink);
            if resp.clicked() {
                match label {
                    "Dismiss" => dismissed = true,
                    "Collapse" => self.error_expanded = false,
                    "Copy" => ui.ctx().copy_text(error.to_owned()),
                    _ => {}
                }
            }
            right = button.left() - Space::Xs.pts();
        }
        dismissed
    }

    fn note(&self, ui: &Ui, t: &Theme, row: Rect, text: &str, ink: Color32, tip: &str) -> bool {
        let touch = is_touch(ui.ctx());
        let close_w = if touch { TOUCH_ACTION_SIZE } else { WAITING_ROW };
        let label = GlyphonLabel::new(&text.replace('\n', " "), ink)
            .font_size(TRACE_SIZE)
            .max_width((row.width() - close_w - Space::Xs.pts()).max(40.0))
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let at = pos2(row.left(), row.center().y - label.size.y / 2.0);
        let said = Rect::from_min_size(at, label.size);
        let whole = ui.interact(said, self.salt.with((tip, "said")), Sense::hover());
        tip_text(ui.ctx(), &whole, text);
        label.paint(ui.painter(), at);
        let close = Rect::from_min_max(pos2(row.right() - close_w, row.top()), row.max);
        let resp = ui.interact(close, self.salt.with(tip), sense_click());
        let ink = if resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
        let x = ui
            .painter()
            .layout_no_wrap(phosphor::X.into(), phosphor_font_id(12.0), ink);
        ui.painter().galley(close.center() - x.size() / 2.0, x, ink);
        tip_text(ui.ctx(), &resp, tip);
        resp.clicked()
    }

    fn signing_row(&self) -> bool {
        !matches!(self.account, None | Some((_, Signed::Checking(_) | Signed::In)))
    }

    fn show_signing(&mut self, ui: &Ui, t: &Theme, row: Rect) {
        let Some((harness, signed)) = &self.account else { return };
        let (harness, title) = (*harness, harness.title());
        let now = match signed {
            Signed::Signing(signing) => signing.now(),
            _ => Signing::Waiting,
        };
        let (page, copied) = match (signed, &now) {
            (Signed::Terminal(command), _) => (None, Some(command.clone())),
            (_, Signing::Code { url, code }) => (Some(url.clone()), Some(code.clone())),
            (_, Signing::Open(url)) => (Some(url.clone()), None),
            (_, Signing::Asks { page, .. }) => (page.clone(), None),
            (_, Signing::Waiting) => (None, None),
        };
        let (text, buttons): (String, Vec<&str>) = match signed {
            Signed::Out(_) => (format!("{title} isn't signed in on this device"), vec!["Sign in…"]),
            Signed::Keying(method, _) => (
                format!("Paste your {} below and send it", method.key.as_deref().unwrap_or("key")),
                vec!["Cancel"],
            ),
            Signed::Terminal(command) => {
                (format!("Sign in from a terminal: {command}"), vec!["Copy command", "Done"])
            }
            Signed::Signing(signing) => {
                let said = match &now {
                    Signing::Code { url, code } => format!("Enter {code} at {url}"),
                    Signing::Asks { about, .. } if !about.is_empty() => about.clone(),
                    _ if page.is_some() => format!("Finish signing in to {title} in your browser"),
                    _ => format!("Signing in to {title} with {}…", signing.method.name),
                };
                let buttons = match (&copied, &page) {
                    (Some(_), _) => vec!["Cancel", "Copy code", "Open page"],
                    (None, Some(_)) => vec!["Cancel", "Open page"],
                    (None, None) => vec!["Cancel"],
                };
                (said, buttons)
            }
            _ => return,
        };
        let clicked = self.buttons(ui, t, row, &text, "signing", &buttons);
        let methods = match signed {
            Signed::Out(methods) => methods.clone(),
            _ => Vec::new(),
        };
        for (resp, label) in clicked.iter().zip(&buttons) {
            match *label {
                "Sign in…" => {
                    let chose = context_menu::show_click(resp, t, |entries| {
                        for method in &methods {
                            let label = match method.detail.is_empty() {
                                true => method.name.clone(),
                                false => format!("{} · {}", method.name, method.detail),
                            };
                            entries.item_plain(label, Way::With(method.clone()));
                        }
                        entries.separator();
                        if lb_thread::OPENS_TERMINAL {
                            entries.item_plain("In a terminal", Way::Terminal { open: true });
                        }
                        entries.item_plain("Copy terminal command", Way::Terminal { open: false });
                    });
                    match chose {
                        Some(Way::With(method)) => self.sign_in(method, None),
                        Some(Way::Terminal { open }) => self.sign_in_terminal(open),
                        None => {}
                    }
                }
                "Cancel" if resp.clicked() => self.stop_signing(),
                "Done" if resp.clicked() => self.check_account(harness),
                "Open page" if resp.clicked() => {
                    if let Some(url) = page.clone() {
                        ui.ctx().open_url(egui::OpenUrl { url, new_tab: true });
                    }
                }
                "Copy code" | "Copy command" if resp.clicked() => {
                    if let Some(copied) = copied.clone() {
                        ui.ctx().copy_text(copied);
                    }
                }
                _ => {}
            }
        }
    }

    fn buttons(
        &self, ui: &Ui, t: &Theme, row: Rect, text: &str, key: &str, labels: &[&str],
    ) -> Vec<Response> {
        let touch = is_touch(ui.ctx());
        let btn_h = if touch { TOUCH_BUTTON_HEIGHT } else { WAITING_ROW - Space::Xs.pts() };
        let mut right = row.right();
        let mut placed = Vec::new();
        for (at, label) in labels.iter().enumerate().rev() {
            let primary = at + 1 == labels.len();
            let (plate, ink) = match primary {
                true => (t.neutral_fg(), t.neutral_bg()),
                false => (t.neutral_bg_tertiary(), t.neutral_fg()),
            };
            let said =
                ui.painter()
                    .layout_no_wrap((*label).into(), FontId::proportional(TRACE_SIZE), ink);
            let pad_x = if touch { Space::Md.pts() } else { Space::Sm.pts() };
            let size = vec2(said.size().x + 2.0 * pad_x, btn_h);
            let button = Rect::from_center_size(pos2(right - size.x / 2.0, row.center().y), size);
            let resp = hand(ui, button, self.salt.with(("thread_buttons", key, *label)));
            ui.painter()
                .rect_filled(button, Radius::Control.corner(), plate);
            ui.painter()
                .galley(button.center() - said.size() / 2.0, said, ink);
            placed.push(resp);
            right = button.left() - Space::Xs.pts();
        }
        placed.reverse();
        let room = right - row.left() - Space::Sm.pts();
        let label = GlyphonLabel::new(&text.replace(['\r', '\n'], " "), t.neutral_fg())
            .font_size(TRACE_SIZE)
            .max_width(room.max(1.0))
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        let at = pos2(row.left(), row.center().y - label.size.y / 2.0);
        let whole = ui.interact(
            Rect::from_min_size(at, label.size),
            self.salt.with(("thread_buttons_said", key)),
            Sense::hover(),
        );
        tip_text(ui.ctx(), &whole, text);
        label.paint(ui.painter(), at);
        placed
    }

    fn ask(&mut self, ui: &Ui, t: &Theme, row: Rect, asking: &Asking) -> Option<Answer> {
        let key = "access";
        let touch = is_touch(ui.ctx());
        let how = if asking.write { "read and write in" } else { "read" };
        let text = format!("Lockbook asks to {how} {}: {}", asking.path, asking.reason);
        // Render access requests inside a calm, padded surface card so they read cleanly.
        let fill = if t.light() {
            t.neutral_bg_secondary()
        } else {
            t.wash_toward_neutral_fg(t.neutral_bg_secondary(), 0.03)
        };
        if t.high_contrast {
            paint_plate(ui, row, Radius::Control.corner(), fill, t.neutral_bg_tertiary());
        } else {
            ui.painter()
                .rect_filled(row, Radius::Control.corner(), fill);
        }
        let inner_row = row.shrink2(vec2(Space::Md.pts(), Space::Xxs.pts()));
        let btn_pad_x = if touch { Space::Md.pts() } else { Space::Sm.pts() };
        let btn_h = if touch { TOUCH_BUTTON_HEIGHT } else { 26.0 };
        let button_text = |label: &str| {
            ui.painter().layout_no_wrap(
                label.into(),
                FontId::proportional(TRACE_SIZE),
                t.neutral_fg(),
            )
        };
        let button_width = |label: &str| button_text(label).size().x + 2.0 * btn_pad_x;
        let room = inner_row.width()
            - button_width("Deny")
            - button_width("Review…").max(button_width("Allow"))
            - 2.0 * Space::Xs.pts()
            - Space::Sm.pts();
        let label = GlyphonLabel::new(&text.replace(['\r', '\n'], " "), t.neutral_fg())
            .font_size(TRACE_SIZE)
            .max_width(room.max(1.0))
            .text_overflow(TextOverflow::EndEllipsis)
            .build(ui.ctx());
        // On touch, require review when an access request's reason is truncated (no hover tooltip on touch).
        let truncated = label.elided || room <= 0.0 || text.contains(['\n', '\r']);
        let review = touch && truncated;
        let positive = if review { "Review…" } else { "Allow" };
        let buttons = [(positive, Answer::Allow), ("Deny", Answer::Deny)];
        let mut right = inner_row.right();
        let mut answer = None;
        for (label, chosen) in buttons {
            let (plate, ink) = match chosen {
                Answer::Allow => (t.neutral_fg(), t.neutral_bg()),
                _ => (t.neutral_bg_tertiary(), t.neutral_fg()),
            };
            let said =
                ui.painter()
                    .layout_no_wrap(label.into(), FontId::proportional(TRACE_SIZE), ink);
            let size = vec2(said.size().x + 2.0 * btn_pad_x, btn_h);
            let button =
                Rect::from_center_size(pos2(right - size.x / 2.0, inner_row.center().y), size);
            let resp = hand(ui, button, self.salt.with(("thread_ask", key, label)));
            let fill = if resp.hovered() && chosen != Answer::Allow {
                t.wash_toward_neutral_fg(plate, Theme::HOVER_WASH)
            } else {
                plate
            };
            ui.painter()
                .rect_filled(button, Radius::Control.corner(), fill);
            ui.painter()
                .galley(button.center() - said.size() / 2.0, said, ink);
            if resp.clicked() {
                if review && chosen == Answer::Allow {
                    self.reviewing = Some(asking.clone());
                    self.touch_menu = None;
                    context_menu::close(ui.ctx());
                } else {
                    answer = Some(chosen);
                }
            }
            right = button.left() - Space::Xs.pts();
        }
        let at = pos2(inner_row.left(), inner_row.center().y - label.size.y / 2.0);
        let said = if touch {
            Rect::from_min_max(inner_row.min, pos2(right, inner_row.bottom()))
        } else {
            Rect::from_min_size(at, label.size)
        };
        let whole = if touch {
            hand(ui, said, self.salt.with(("thread_ask_said", key)))
        } else {
            ui.interact(said, self.salt.with(("thread_ask_said", key)), Sense::hover())
        };
        if touch && whole.clicked() {
            self.reviewing = Some(asking.clone());
            self.touch_menu = None;
            context_menu::close(ui.ctx());
        } else if !touch && !review {
            tip_text(ui.ctx(), &whole, text);
        }
        label.paint(ui.painter(), at);
        if self.reviewing.as_ref() == Some(asking) {
            let ctx = ui.ctx();
            let screen = ctx.content_rect();
            let pad = Space::Lg.pts();
            let card_w = (screen.width() - 2.0 * EDGE).clamp(240.0, 480.0);
            let inner_w = (card_w - 2.0 * pad).max(160.0);
            let modal_layer =
                egui::LayerId::new(Order::Foreground, self.salt.with(("thread_review", key)));
            let mut dismissed = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

            egui::Area::new(self.salt.with(("thread_review_dim", key)))
                .order(Order::Middle)
                .fixed_pos(screen.min)
                .fade_in(false)
                .show(ctx, |ui| {
                    let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                    let alpha = if t.light() { 40 } else { 72 };
                    ui.painter()
                        .rect_filled(rect, 0.0, Color32::from_black_alpha(alpha));
                    let on_sheet = ui
                        .ctx()
                        .pointer_interact_pos()
                        .is_some_and(|pos| ui.ctx().layer_id_at(pos) == Some(modal_layer));
                    dismissed |= resp.clicked() && !on_sheet;
                });

            egui::Area::new(modal_layer.id)
                .order(Order::Foreground)
                .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .fade_in(false)
                .show(ctx, |ui| {
                    let resp = plate_content_shadow(
                        ui,
                        t.neutral_bg_secondary(),
                        overlay_shadow(t),
                        Radius::Surface.corner(),
                        |ui| {
                            ui.set_width(card_w);
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            with_pad_fit(ui, Space::Lg, |ui| {
                                ui.set_width(inner_w);
                                let title = GlyphonLabel::new_rich(
                                    vec![("Access request", true)],
                                    t.neutral_fg(),
                                )
                                .font_size(PROMPT_SIZE)
                                .max_width(inner_w)
                                .build(ui.ctx());
                                let (title_rect, _) = ui.allocate_exact_size(
                                    vec2(inner_w, title.size.y),
                                    Sense::hover(),
                                );
                                title.paint(ui.painter(), title_rect.min);

                                ui.add_space(Space::Sm.pts());
                                paint_modal_hairline(ui, t, inner_w);
                                ui.add_space(Space::Sm.pts());

                                ScrollArea::vertical()
                                    .id_salt(self.salt.with(("thread_review_scroll", key)))
                                    .max_height(screen.height() * 0.55)
                                    .show(ui, |ui| {
                                        ui.set_width(inner_w);
                                        let mode = if asking.write {
                                            "Read and write"
                                        } else {
                                            "Read only"
                                        };
                                        ui.add(
                                            GlyphonLabel::new(
                                                &format!("{mode} · {}", asking.path),
                                                t.neutral_fg(),
                                            )
                                            .mono()
                                            .font_size(TRACE_SIZE)
                                            .max_width(inner_w),
                                        );
                                        ui.add_space(Space::Sm.pts());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&asking.reason)
                                                    .size(PROMPT_SIZE)
                                                    .color(t.neutral_fg_secondary()),
                                            )
                                            .wrap()
                                            .selectable(true),
                                        );
                                    });

                                ui.add_space(Space::Md.pts());
                                paint_modal_hairline(ui, t, inner_w);
                                ui.add_space(Space::Md.pts());

                                let action_h = if touch { TOUCH_BUTTON_HEIGHT } else { 30.0 };
                                let (row_rect, _) = ui.allocate_exact_size(
                                    vec2(inner_w, action_h),
                                    Sense::hover(),
                                );
                                let mut right = row_rect.right();
                                for (label, chosen, primary) in [
                                    ("Allow", Answer::Allow, true),
                                    ("Deny", Answer::Deny, false),
                                ] {
                                    let (clicked, next_right) = paint_modal_action_button(
                                        ui,
                                        t,
                                        self.salt.with(("thread_review_btn", key, label)),
                                        right,
                                        row_rect.top(),
                                        action_h,
                                        label,
                                        primary,
                                        true,
                                        touch,
                                    );
                                    if clicked {
                                        answer = Some(chosen);
                                    }
                                    right = next_right - Space::Xs.pts();
                                }
                            });
                        },
                    );
                    if t.high_contrast {
                        paint_plate_stroke(
                            ui,
                            resp.rect,
                            Radius::Surface.corner(),
                            t.neutral_bg_tertiary(),
                        );
                    }
                });
            if answer.is_some() || dismissed {
                self.reviewing = None;
                ui.memory_mut(|m| m.request_focus(self.salt.with("thread_composer")));
            }
        }
        answer
    }

    fn active_approval_idx(&self, ctx: &egui::Context, len: usize) -> usize {
        let id = self.salt.with("approval_idx");
        let idx = ctx.data_mut(|d| d.get_temp::<usize>(id)).unwrap_or(0);
        idx.min(len.saturating_sub(1))
    }

    fn approval_code_md(approval: &Approval) -> String {
        let (lang, body) = match approval.command.as_deref() {
            Some(cmd) => ("bash", cmd),
            None => ("", approval.asks.as_str()),
        };
        let mut longest = 0;
        let mut run = 0;
        for ch in body.chars() {
            if ch == '`' {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
        let fence = "`".repeat(longest.max(2) + 1);
        format!("{fence}{lang}\n{body}\n{fence}")
    }

    fn measure_one_approval(&mut self, ui: &Ui, width: f32, approval: &Approval) -> f32 {
        let touch = is_touch(ui.ctx());
        let inner_w = (width - 2.0 * APPROVAL_PAD).max(40.0);
        let action_h = if touch { TOUCH_BUTTON_HEIGHT } else { 30.0 };

        let header_h = 20.0;
        let md = Self::approval_code_md(approval);
        let code_h = (self.approval_code.height(&md, inner_w) + APPROVAL_CODE_BOTTOM_PAD)
            .min(APPROVAL_CODE_MAX);
        let reason_h = approval.reason.as_ref().map_or(0.0, |reason| {
            let rg = ui.painter().layout(
                reason.clone(),
                FontId::proportional(TRACE_SIZE),
                Color32::PLACEHOLDER,
                inner_w,
            );
            APPROVAL_GAP * 0.7 + rg.size().y
        });
        APPROVAL_PAD
            + header_h
            + APPROVAL_GAP
            + code_h
            + reason_h
            + APPROVAL_GAP
            + action_h
            + APPROVAL_PAD
    }

    #[allow(clippy::too_many_arguments)]
    fn show_approval_panel(
        &mut self, ui: &mut Ui, t: &Theme, rect: Rect, full_panel: Rect, approval: &Approval,
        idx: usize, count: usize, interactive: bool, slide_x: f32, panel_opacity: f32,
        content_opacity: f32,
    ) {
        let touch = is_touch(ui.ctx());
        let action_h = if touch { TOUCH_BUTTON_HEIGHT } else { 30.0 };
        let idx_id = self.salt.with("approval_idx");
        let agent = self.agent().title();
        self.approval_code.renderer.code_block_fill = Some(t.neutral_bg());

        // Rounded top corners (> prompt box), flat bottom flush onto the prompt box.
        let corners =
            egui::CornerRadius { nw: APPROVAL_TOP_RADIUS, ne: APPROVAL_TOP_RADIUS, sw: 0, se: 0 };
        ui.painter().rect_filled(
            rect,
            corners,
            t.neutral_bg_secondary().gamma_multiply(panel_opacity),
        );
        if t.high_contrast {
            ui.painter().rect_stroke(
                rect,
                corners,
                Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary().gamma_multiply(panel_opacity)),
                egui::StrokeKind::Inside,
            );
        }

        let clip = rect.intersect(ui.clip_rect());
        let mut panel_child = ui.new_child(UiBuilder::new().max_rect(full_panel));
        panel_child.set_clip_rect(clip);
        panel_child.multiply_opacity(panel_opacity);
        let ui = &mut panel_child;

        let inner = full_panel.shrink(APPROVAL_PAD);
        let mut y = inner.top();

        // Header row: "{agent} asks for permission" + optional pager when N > 1 (stationary on switch)
        let header_h = 20.0;
        let header_rect = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), header_h));
        let header_text = format!("{agent} asks for permission");
        let header_label =
            GlyphonLabel::new_rich(vec![(header_text.as_str(), true)], t.neutral_fg())
                .font_size(TRACE_SIZE)
                .build(ui.ctx());
        let header_y = header_rect.center().y - header_label.size.y * 0.5;
        header_label.paint(ui.painter(), pos2(header_rect.left(), header_y));
        if count > 1 {
            let pager_right = header_rect.right();
            let arrow_size = if touch { vec2(32.0, 32.0) } else { vec2(22.0, 22.0) };
            let next_rect = Rect::from_center_size(
                pos2(pager_right - arrow_size.x * 0.5, header_rect.center().y),
                arrow_size,
            );
            let counter = format!("{} / {count}", idx + 1);
            let cg = ui.painter().layout_no_wrap(
                counter,
                FontId::proportional(STAMP_SIZE),
                t.neutral_fg_secondary(),
            );
            let cg_w = cg.size().x;
            let counter_right = next_rect.left() - Space::Xxs.pts();
            ui.painter().galley(
                pos2(counter_right - cg_w, header_rect.center().y - cg.size().y * 0.5),
                cg,
                t.neutral_fg_secondary(),
            );
            let prev_rect = Rect::from_center_size(
                pos2(
                    counter_right - cg_w - Space::Xxs.pts() - arrow_size.x * 0.5,
                    header_rect.center().y,
                ),
                arrow_size,
            );
            let prev_resp = hand(ui, prev_rect, self.salt.with("approval_prev"));
            let next_resp = hand(ui, next_rect, self.salt.with("approval_next"));
            for (resp, glyph, enabled) in [
                (&prev_resp, phosphor::CARET_LEFT, idx > 0),
                (&next_resp, phosphor::CARET_RIGHT, idx + 1 < count),
            ] {
                let ink = if !enabled {
                    if t.light() { t.neutral_fg_secondary() } else { t.neutral() }
                } else if resp.hovered() {
                    t.neutral_fg()
                } else {
                    t.neutral_fg_secondary()
                };
                let g = ui
                    .painter()
                    .layout_no_wrap(glyph.into(), phosphor_font_id(11.0), ink);
                ui.painter()
                    .galley(resp.rect.center() - g.size() * 0.5, g, ink);
            }
            if interactive && prev_resp.clicked() && idx > 0 {
                ui.ctx().data_mut(|d| d.insert_temp(idx_id, idx - 1));
                ui.ctx().request_repaint();
            }
            if interactive && next_resp.clicked() && idx + 1 < count {
                ui.ctx().data_mut(|d| d.insert_temp(idx_id, idx + 1));
                ui.ctx().request_repaint();
            }
        }
        y += header_h + APPROVAL_GAP;

        // Sliding + fading body: only the command code block and optional reason animate on switch.
        let body_bottom = (inner.bottom() - action_h - APPROVAL_GAP).max(y);
        let body_rect = Rect::from_min_max(pos2(inner.left(), y), pos2(inner.right(), body_bottom));
        let body_clip = body_rect.intersect(clip);
        let body_shifted = body_rect.translate(vec2(slide_x, 0.0));
        let mut body_child = ui.new_child(UiBuilder::new().max_rect(body_shifted));
        body_child.set_clip_rect(body_clip);
        if panel_opacity > 0.001 {
            body_child.multiply_opacity((content_opacity / panel_opacity).clamp(0.0, 1.0));
        }

        // Command rendered as a markdown fenced code block (scrollable only when taller than max)
        let md = Self::approval_code_md(approval);
        let full_code_h =
            self.approval_code.height(&md, body_shifted.width()) + APPROVAL_CODE_BOTTOM_PAD;
        let needs_scroll = full_code_h > APPROVAL_CODE_MAX;
        let view_code_h = full_code_h.min(APPROVAL_CODE_MAX);
        let code_rect = Rect::from_min_size(
            pos2(body_shifted.left(), body_shifted.top()),
            vec2(body_shifted.width(), view_code_h),
        );
        let salt = self.salt.with(("approval_code", &approval.id));
        if needs_scroll {
            let code_clip = code_rect.intersect(body_clip);
            body_child.scope_builder(UiBuilder::new().max_rect(code_rect), |ui| {
                ui.set_clip_rect(code_clip);
                ScrollArea::vertical()
                    .id_salt(self.salt.with(("approval_scroll", &approval.id)))
                    .auto_shrink([false, false])
                    .max_height(view_code_h)
                    .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        let (slot, _) = ui.allocate_exact_size(
                            vec2(body_shifted.width(), full_code_h),
                            Sense::hover(),
                        );
                        let (text, _) = self.approval_code.paint_at(
                            ui,
                            salt,
                            &md,
                            slot.min,
                            body_shifted.width(),
                        );
                        crate::paint_text(ui.painter(), code_clip, text);
                        self.approval_code.paint_over(ui);
                    });
            });
        } else {
            let (text, _) = self.approval_code.paint_at(
                &mut body_child,
                salt,
                &md,
                code_rect.min,
                body_shifted.width(),
            );
            crate::paint_text(body_child.painter(), body_clip, text);
            self.approval_code.paint_over(&body_child);
        }
        let mut by = code_rect.bottom();

        // Optional reason
        if let Some(reason) = &approval.reason {
            by += APPROVAL_GAP * 0.7;
            let rg = body_child.painter().layout(
                reason.clone(),
                FontId::proportional(TRACE_SIZE),
                t.neutral_fg_secondary(),
                body_shifted.width(),
            );
            body_child.painter().galley(
                pos2(body_shifted.left(), by),
                rg,
                t.neutral_fg_secondary(),
            );
        }

        // Action row (stationary across switches, right-aligned: Deny, optional Allow folder, Allow)
        y = inner.bottom() - action_h;
        let mut buttons = vec![("Allow", Answer::Allow)];
        if approval.wider.is_some() {
            buttons.push((ALLOW_FOLDER, Answer::AllowWider));
        }
        buttons.push(("Deny", Answer::Deny));

        let mut right = inner.right();
        let mut answer = None;
        for (label, chosen) in buttons {
            let (plate, ink) = match chosen {
                Answer::Allow => (t.neutral_fg(), t.neutral_bg()),
                _ => (t.neutral_bg_tertiary(), t.neutral_fg()),
            };
            let said =
                ui.painter()
                    .layout_no_wrap(label.into(), FontId::proportional(TRACE_SIZE), ink);
            let pad_x = if touch { Space::Lg.pts() } else { Space::Md.pts() };
            let size = vec2(said.size().x + 2.0 * pad_x, action_h);
            let button = Rect::from_min_size(pos2(right - size.x, y), size);
            let resp = hand(ui, button, self.salt.with(("approval_btn", &approval.id, label)));
            let fill = if resp.hovered() && chosen != Answer::Allow {
                t.wash_toward_neutral_fg(plate, Theme::HOVER_WASH)
            } else {
                plate
            };
            ui.painter()
                .rect_filled(button, Radius::Control.corner(), fill);
            ui.painter()
                .galley(button.center() - said.size() / 2.0, said, ink);
            if let (Answer::AllowWider, Some(wider)) = (chosen, approval.wider.as_deref()) {
                tip_text(ui.ctx(), &resp, format!("Allow it to {wider} from now on"));
            }
            if interactive && resp.clicked() {
                answer = Some(chosen);
            }
            right = button.left() - Space::Xs.pts();
        }
        if let Some(chosen) = answer {
            self.approve(&approval.id, chosen);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_box(
        &mut self, ui: &mut Ui, t: &Theme, rect: Rect, text_height: f32, box_pad_y: f32,
        settings_height: f32, composer_id: Id, send_key: bool, touch: bool,
    ) {
        let composer_fill = composer_fill(t);
        if t.high_contrast {
            paint_plate(ui, rect, Radius::Surface.corner(), composer_fill, t.neutral_bg_tertiary());
        } else {
            ui.painter()
                .rect_filled(rect, Radius::Surface.corner(), composer_fill);
        }

        let text_rect = Rect::from_min_size(
            rect.min + vec2(BOX_PAD, box_pad_y),
            vec2(rect.width() - 2.0 * BOX_PAD, text_height),
        );
        self.composer.renderer.code_block_fill = Some(t.neutral_bg());
        self.composer.show(ui, text_rect, composer_id);
        self.text_rect = text_rect;
        let agent = self.agent();
        let lockbook = agent == Agent::Lockbook;
        let code_mode = self.code_mode();
        let keying = lockbook && (self.keyless || self.keying);
        let typed = !self.draft().trim().is_empty();
        if self.draft().is_empty() {
            let row = self.composer.row_height();
            let signing = self
                .signing_hint()
                .map(|hint| format!("{hint} (Esc to go back)"));
            let hint = match (keying, self.keyless) {
                (true, true) => "Paste your Anthropic API key",
                (true, false) => "Paste your Anthropic API key (Esc to go back)",
                (false, _) => signing.as_deref().unwrap_or("Message this thread"),
            };
            let hint_ink = if t.light() { t.neutral_fg_secondary() } else { t.neutral() };
            let hint = ui.painter().layout_no_wrap(
                hint.into(),
                FontId::proportional(COMPOSER_TEXT_SIZE),
                hint_ink,
            );
            let top = text_rect.top() + (row - hint.size().y) / 2.0;
            ui.painter()
                .galley(pos2(text_rect.left(), top), hint, hint_ink);
        }

        let bar_bottom = rect.bottom() - BOX_TOOLBAR_BOTTOM_PAD;
        let bar = Rect::from_min_max(
            pos2(rect.left() + BOX_PAD - Space::Sm.pts(), bar_bottom - settings_height),
            pos2(rect.right() - Space::Md.pts(), bar_bottom),
        );

        // send, and stop beside it while a turn of mine runs
        let btn_side = if touch { TOUCH_BUTTON_HEIGHT } else { TOOLBAR };
        let side = vec2(btn_side, btn_side);
        let send_rect = Rect::from_min_size(
            pos2(bar.right() - btn_side, bar.center().y - btn_side / 2.0),
            side,
        );
        let stop_rect = send_rect.translate(vec2(-btn_side - Space::Xs.pts(), 0.0));
        let running = self.run.as_ref().is_some_and(|run| !run.open.is_empty());
        let dir = self.dir();
        let begun = lb_thread::latest_session(&self.buffer).is_some();
        let can_switch_in_place = self.can_switch_in_place();
        let can_import_artifacts = !lockbook && self.host() == Host::Here && !self.rows.is_empty();
        let show_import_btn = can_import_artifacts && self.has_local_refs;
        let signing = self.signing_hint().is_some();
        let can_send = typed
            && self.editing.is_none()
            && self.handoffing.is_none()
            && (lockbook
                || signing
                || dir.is_some()
                || self.draft().trim().starts_with("/note")
                || self.draft().trim() == "/clear");

        let send_resp = ui.interact(send_rect, self.salt.with("thread_send"), sense_click());
        let (plate, ink) = match can_send {
            true => (t.neutral_fg(), t.neutral_bg()),
            false => (
                t.neutral_bg_tertiary(),
                if t.light() {
                    t.neutral_fg_secondary()
                } else {
                    t.neutral_fg_secondary().gamma_multiply(0.75)
                },
            ),
        };
        ui.painter()
            .rect_filled(send_rect, Radius::Control.corner(), plate);
        if running && !typed {
            paint_spinner(ui, send_rect.center(), plate.lerp_to_gamma(ink, 0.25), ink);
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        } else {
            let arrow =
                ui.painter()
                    .layout_no_wrap(phosphor::ARROW_UP.into(), phosphor_font_id(15.0), ink);
            ui.painter()
                .galley(send_rect.center() - arrow.size() / 2.0, arrow, ink);
        }
        let send_shortcut = self.persistence.get_composer_send_shortcut();
        let in_code_block = typed && self.composer.cursor_in_code_block();
        let needs_cmd_send = send_shortcut == SendShortcut::CmdEnter || in_code_block;
        let is_mac = matches!(ui.ctx().os(), egui::os::OperatingSystem::Mac);
        let shortcut_label = match (needs_cmd_send, is_mac) {
            (true, true) => "⌘ Return",
            (true, false) => "Ctrl+Enter",
            (false, true) => "Return",
            (false, false) => "Enter",
        };
        let tip = match (self.editing.is_some(), lockbook || dir.is_some(), running) {
            (true, _, _) => "Finish editing the message first".to_string(),
            (false, false, _) => "Choose a folder for turns to run in first".to_string(),
            (false, true, true) if lockbook || agent == Agent::Runs(Harness::Antigravity) => {
                "Queue this: it's taken up when this turn ends".to_string()
            }
            (false, true, true) => {
                format!("Queue this: {} reads it after its current step", agent.title())
            }
            (false, true, false) => format!("Send ({shortcut_label})"),
        };
        tip_text(ui.ctx(), &send_resp, tip);

        let show_shortcut_cue =
            typed && !touch && !running && needs_cmd_send && bar.width() >= 420.0;
        let shortcut_cue_w = if show_shortcut_cue {
            let cue = GlyphonLabel::new(shortcut_label, t.neutral_fg_secondary())
                .font_size(STAMP_SIZE)
                .build(ui.ctx());
            let w = cue.size.x;
            let h = cue.size.y;
            let cue_x = send_rect.left() - Space::Sm.pts() - w;
            let cue_y = bar.center().y - h / 2.0;
            cue.paint(ui.painter(), pos2(cue_x, cue_y));
            w + Space::Sm.pts()
        } else {
            0.0
        };

        if running {
            let stop = ui.interact(stop_rect, self.salt.with("thread_stop"), sense_click());
            let rest = t.neutral_bg_tertiary();
            let plate = match stop.hovered() {
                true => t.wash_toward_neutral_fg(rest, Theme::HOVER_WASH),
                false => rest,
            };
            ui.painter()
                .rect_filled(stop_rect, Radius::Control.corner(), plate);
            let square = Rect::from_center_size(stop_rect.center(), vec2(9.0, 9.0));
            ui.painter().rect_filled(square, 2, t.danger());
            tip_text(ui.ctx(), &stop, "Stop (Esc)");
            if stop.clicked() {
                self.tell(Command::Stop);
            }
        }

        // where turns run and with what, at the left
        let pickers = Rect::from_min_max(
            bar.min,
            pos2(
                if running {
                    stop_rect.left()
                } else {
                    send_rect.left() - shortcut_cue_w
                } - Space::Xs.pts(),
                bar.max.y,
            ),
        );
        let prefs = self.settings();
        let waits = self.working();
        let folder = dir.as_ref().map(|dir| {
            let name = dir.file_name().unwrap_or(dir.as_os_str());
            name.to_string_lossy().to_string()
        });
        let fetching = self.downloading.as_ref().map(|d| d.harness);
        let downloads = Harness::ALL
            .into_iter()
            .filter(|harness| !self.installed(*harness) && harness.downloadable());
        let updating = self.updating.as_ref().map(|u| u.harness);
        let updates = Harness::ALL
            .into_iter()
            .filter(|harness| self.updatable(*harness));
        let harnesses: Options = [Agent::Lockbook]
            .into_iter()
            .chain(
                Harness::ALL
                    .into_iter()
                    .filter(|harness| self.installed(*harness))
                    .map(Agent::Runs),
            )
            .map(|agent| (agent.title().to_string(), agent.pref()))
            .chain(downloads.map(|harness| {
                let label = self
                    .fetching()
                    .filter(|_| fetching == Some(harness))
                    .unwrap_or_else(|| format!("Download {}", harness.title()));
                (label, Some(format!("{DOWNLOAD}{}", harness.id())))
            }))
            .chain(updates.map(|harness| {
                let label = match updating == Some(harness) {
                    true => format!("Updating {}…", harness.title()),
                    false => format!("Update {}", harness.title()),
                };
                (label, Some(format!("{UPDATE}{}", harness.id())))
            }))
            .collect();
        let choosing = self.forking.is_none()
            && self.handoffing.is_none()
            && harnesses.iter().any(|(_, value)| *value != agent.pref());
        let lb_groups = if lockbook {
            group_lockbook_models(&self.models)
        } else {
            LockbookProviderGroups::default()
        };
        let offered = |model: &ModelInfo| (display_model_name(&model.id), Some(model.id.clone()));
        let key =
            (!self.keyed).then(|| ("Add an Anthropic key…".to_string(), Some(ADD_KEY.into())));
        let listed = |model: &Model| {
            let label = if model.name == model.id {
                display_model_name(&model.id)
            } else {
                model.name.clone()
            };
            (label, Some(model.id.clone()))
        };
        let models: Options = match agent {
            Agent::Lockbook => self.models.iter().map(offered).chain(key).collect(),
            Agent::Runs(Harness::ClaudeCode) => options(&MODELS),
            Agent::Runs(Harness::Codex) => self
                .codex_models
                .iter()
                .map(listed)
                .chain([("Default".to_string(), None)])
                .collect(),
            Agent::Runs(Harness::Antigravity) => self
                .antigravity_models
                .iter()
                .map(listed)
                .chain([("Default".to_string(), None)])
                .collect(),
        };
        let own = self.models.first().filter(|_| lockbook);
        let model = prefs.model.clone().or(own.map(|own| own.id.clone()));
        let codex = match agent {
            Agent::Runs(Harness::Codex) => self.codex_model(model.as_deref()),
            _ => None,
        };
        let dynamic_model = match agent {
            Agent::Runs(harness @ (Harness::Codex | Harness::Antigravity)) => {
                self.harness_model(harness, model.as_deref())
            }
            _ => None,
        };
        let model_efforts: &[String] = match agent {
            Agent::Lockbook => self
                .models
                .iter()
                .find(|m| Some(&m.id) == model.as_ref())
                .map_or(&[], |m| m.efforts.as_slice()),
            Agent::Runs(Harness::Codex | Harness::Antigravity) => {
                dynamic_model.map_or(&[], |m| m.efforts.as_slice())
            }
            Agent::Runs(Harness::ClaudeCode) => &[],
        };
        let default_effort = dynamic_model.and_then(|m| m.effort.as_deref());
        let has_known_default_effort =
            default_effort.is_some_and(|d| model_efforts.iter().any(|e| e == d));
        let efforts: Options = match agent {
            Agent::Runs(Harness::ClaudeCode) => options(&EFFORTS),
            _ if has_known_default_effort => model_efforts
                .iter()
                .map(|effort| (effort_label(effort), Some(effort.clone())))
                .collect(),
            _ => [("Default".to_string(), None)]
                .into_iter()
                .chain(
                    model_efforts
                        .iter()
                        .map(|effort| (effort_label(effort), Some(effort.clone()))),
                )
                .collect(),
        };
        let (perm_choices, perm_tips): (&[_], &[_]) = match agent {
            Agent::Runs(Harness::Codex) => (&CODEX_PERMISSIONS, &CODEX_PERMISSION_TIPS),
            Agent::Runs(Harness::Antigravity) => {
                (&ANTIGRAVITY_PERMISSIONS, &ANTIGRAVITY_PERMISSION_TIPS)
            }
            _ => (&PERMISSIONS, &PERMISSION_TIPS),
        };
        let permissions = (perm_choices, perm_tips);
        let authorization_help = if lockbook {
            if code_mode {
                "\nLockbook asks for access when it needs permission to work with your notes.\nTypeScript tool runner is on — batching vault reads and edits in a sandboxed script."
                    .into()
            } else {
                "\nLockbook asks for access when it needs permission to work with your notes.\nClick to toggle the TypeScript tool runner."
                    .into()
            }
        } else {
            let detail = permissions
                .1
                .iter()
                .find(|(value, _)| *value == prefs.permission.as_deref())
                .map_or("", |(_, tip)| *tip);
            let pending =
                if waits { "\nChanges take effect when current work finishes." } else { "" };
            format!("\n{detail}{pending}")
        };
        let tiers = codex.map_or(&[][..], |model| model.service_tiers.as_slice());
        let speed_actions = [
            (&["priority", "fast"][..], phosphor::LIGHTNING),
            (&["ultrafast"][..], phosphor::ROCKET_LAUNCH),
        ]
        .into_iter()
        .filter_map(|(ids, icon)| {
            let tier = tiers.iter().find(|tier| ids.contains(&tier.id.as_str()))?;
            let selected = prefs.service_tier.as_deref() == Some(tier.id.as_str());
            let next = if selected { "default".into() } else { tier.id.clone() };
            Some(context_menu::SliderAction {
                icon,
                label: tier.name.clone(),
                selected,
                value: Pick::Speed(Some(next)),
            })
        })
        .collect::<Vec<_>>();
        let mut picked = None;
        let model_description = |value: Option<&str>| -> Option<String> {
            let id = value?;
            match agent {
                Agent::Runs(Harness::Codex) => self
                    .codex_models
                    .iter()
                    .find(|m| m.id == id)
                    .and_then(|m| m.description.clone()),
                Agent::Runs(Harness::Antigravity) => self
                    .antigravity_models
                    .iter()
                    .find(|m| m.id == id)
                    .and_then(|m| m.description.clone()),
                _ => None,
            }
        };
        let model_label = models
            .iter()
            .find(|(_, value)| value.as_deref() == model.as_deref())
            .map(|(name, _)| name.as_str())
            .unwrap_or("Default");
        let permission_label_full = permissions
            .0
            .iter()
            .find(|(_, value)| *value == prefs.permission.as_deref())
            .map_or("Default permissions", |(label, _)| *label);
        let compact_bar = touch || pickers.width() < 440.0;
        let permission_label = if compact_bar {
            permission_label_full.trim_end_matches(" permissions")
        } else {
            permission_label_full
        };
        let mut touch_menu = self.touch_menu;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(pickers)
                .layout(egui::Layout::left_to_right(Align::Min)),
            |ui| {
                ui.set_clip_rect(pickers.intersect(ui.clip_rect()));
                ui.visuals_mut().window_shadow = egui::Shadow::NONE;
                ui.visuals_mut().popup_shadow = egui::Shadow::NONE;
                ScrollArea::horizontal()
                    .id_salt(self.salt.with("thread_settings_bar"))
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
                    .max_height(settings_height)
                    .show(ui, |ui| {
                    let painter = ui.painter().clone();
                    let text_width = |text: &str| {
                        painter
                            .layout_no_wrap(
                                text.into(),
                                FontId::proportional(COMPOSER_TEXT_SIZE),
                                t.neutral_fg(),
                            )
                            .size()
                            .x
                    };
                    // The OpenAI SVG includes clear space around the visible mark.
                    let (logo_size, logo_inset) = match agent {
                        Agent::Runs(Harness::Codex) => (22.0, 6.0),
                        _ => (18.0, 0.0),
                    };
                    let label_gap = Space::Xs.pts();
                    let model_name = painter.layout_no_wrap(
                        model_label.into(),
                        FontId::proportional(COMPOSER_TEXT_SIZE),
                        t.neutral_fg(),
                    );
                    let effort_text = prefs
                        .effort
                        .as_deref()
                        .filter(|cur| {
                            if has_known_default_effort {
                                Some(*cur) != default_effort
                            } else {
                                efforts
                                    .iter()
                                    .position(|(_, value)| value.as_deref() == Some(*cur))
                                    .is_some_and(|idx| idx > 0)
                            }
                        })
                        .map(effort_label);
                    let effort_galley = effort_text.map(|text| {
                        painter.layout_no_wrap(
                            text,
                            FontId::proportional(COMPOSER_TEXT_SIZE),
                            t.neutral_fg_secondary(),
                        )
                    });
                    let effort_w = effort_galley
                        .as_ref()
                        .map_or(0.0, |g| label_gap + g.size().x);
                    let model_width = model_name.size().x
                        + (logo_size - 2.0 * logo_inset)
                        + effort_w
                        + 2.0 * SETTINGS_PAD
                        + label_gap;
                    let authorization_label = if lockbook {
                        if code_mode {
                            if compact_bar { "TS runner" } else { "Lockbook · TS runner" }
                        } else if compact_bar {
                            "Permissions"
                        } else {
                            "Lockbook permissions"
                        }
                    } else {
                        permission_label
                    };
                    let show_new_worktree_badge =
                        !begun && prefs.use_new_worktree && self.dir_is_git_repo();
                    let active_is_worktree =
                        begun && dir.as_deref().is_some_and(is_worktree_dir);
                    let folder_label_owned = match (folder.as_deref(), show_new_worktree_badge) {
                        (Some(name), true) => format!("{name} · worktree"),
                        (Some(name), false) => name.to_string(),
                        (None, _) => "Choose folder".to_string(),
                    };
                    let folder_label = folder_label_owned.as_str();
                    let import_label = "Artifacts";
                    let import_width = if show_import_btn {
                        16.0 + Space::Xxs.pts() + text_width(import_label) + 2.0 * SETTINGS_PAD
                    } else {
                        0.0
                    };
                    let import_gap = if show_import_btn { Space::Xs.pts() } else { 0.0 };
                    let in_gap = Space::Xs.pts();
                    let in_w = text_width("in");
                    let folder_glyph = if show_new_worktree_badge || active_is_worktree {
                        phosphor::GIT_BRANCH
                    } else {
                        phosphor::FOLDER
                    };
                    let folder_icon = ui.painter().layout_no_wrap(
                        folder_glyph.into(),
                        phosphor_font_id(14.0),
                        t.neutral_fg_secondary(),
                    );
                    let folder_icon_w = folder_icon.size().x;
                    let folder_icon_gap = Space::Xs.pts();
                    let auth_fixed = 2.0 * SETTINGS_PAD
                        + text_width(authorization_label)
                        + if lockbook {
                            0.0
                        } else {
                            in_gap + in_w + in_gap + folder_icon_w + folder_icon_gap
                        };
                    let available_w = ui.available_width();
                    let folder_budget = (available_w
                        - model_width
                        - Space::Sm.pts()
                        - import_width
                        - import_gap
                        - auth_fixed)
                        .max(36.0);
                    let folder_natural_w = if lockbook {
                        0.0
                    } else {
                        GlyphonLabel::new(folder_label, t.neutral_fg_secondary())
                            .font_size(COMPOSER_TEXT_SIZE)
                            .build(ui.ctx())
                            .size
                            .x
                            .ceil()
                            + 1.0
                    };
                    let folder_text_w = folder_natural_w.min(folder_budget);
                    let authorization_width =
                        auth_fixed + if lockbook { 0.0 } else { folder_text_w };
                    let content_width =
                        model_width + Space::Sm.pts() + import_width + import_gap + authorization_width;
                    let (pickers, _) = ui.allocate_exact_size(
                        vec2(content_width.max(available_w), settings_height),
                        Sense::hover(),
                    );
                    let model_rect =
                        Rect::from_min_size(pickers.min, vec2(model_width, settings_height));
                    let authorization_rect = Rect::from_min_max(
                        pos2(pickers.right() - authorization_width, pickers.top()),
                        pickers.max,
                    );
                    let import_rect = show_import_btn.then(|| {
                        Rect::from_min_size(
                            pos2(
                                authorization_rect.left() - import_gap - import_width,
                                pickers.top(),
                            ),
                            vec2(import_width, settings_height),
                        )
                    });
                    let model_resp =
                        ui.interact(model_rect, self.salt.with("thread_model"), sense_click());
                    let auth_resp = ui.interact(
                        authorization_rect,
                        self.salt.with("thread_authorization"),
                        sense_click(),
                    );
                    let import_resp = import_rect.map(|rect| {
                        hand(ui, rect, self.salt.with("thread_import_artifacts_btn"))
                    });
                    let model_open = context_menu::is_open(&model_resp)
                        || matches!(
                            touch_menu,
                            Some(TouchMenu::Model | TouchMenu::Agents | TouchMenu::MoreModels(_))
                        );
                    let auth_open = context_menu::is_open(&auth_resp)
                        || matches!(touch_menu, Some(TouchMenu::Auth));
                    for (resp, is_open) in [(&model_resp, model_open), (&auth_resp, auth_open)] {
                        if resp.hovered() || is_open {
                            ui.painter().rect_filled(
                                resp.rect,
                                Radius::Control.corner(),
                                t.wash_toward_neutral_fg(composer_fill, 0.035),
                            );
                        }
                    }
                    if let Some(resp) = &import_resp {
                        if resp.hovered() || self.artifact_modal.is_some() {
                            ui.painter().rect_filled(
                                resp.rect,
                                Radius::Control.corner(),
                                t.wash_toward_neutral_fg(composer_fill, 0.035),
                            );
                        }
                        let icon = ui.painter().layout_no_wrap(
                            phosphor::DOWNLOAD_SIMPLE.into(),
                            phosphor_font_id(14.0),
                            t.neutral_fg_secondary(),
                        );
                        let icon_pos = pos2(
                            resp.rect.left() + SETTINGS_PAD,
                            resp.rect.center().y - icon.size().y / 2.0,
                        );
                        ui.painter()
                            .galley(icon_pos, icon, t.neutral_fg_secondary());
                        toolbar_label(
                            ui,
                            import_label,
                            t.neutral_fg_secondary(),
                            Rect::from_min_max(
                                pos2(
                                    resp.rect.left() + SETTINGS_PAD + 16.0 + Space::Xxs.pts(),
                                    resp.rect.top(),
                                ),
                                resp.rect.max,
                            ),
                            false,
                        );
                        tip_text(
                            ui.ctx(),
                            resp,
                            "Import local files referenced in this thread into Lockbook",
                        );
                        if resp.clicked() {
                            picked = Some(Pick::ImportArtifacts);
                        }
                    }
                    let logo_rect = Rect::from_center_size(
                        pos2(
                            model_rect.left() + SETTINGS_PAD + logo_size / 2.0 - logo_inset,
                            model_rect.center().y,
                        ),
                        vec2(logo_size, logo_size),
                    );
                    paint_harness_logo(ui, t, logo_rect, agent);
                    let model_name_pos = pos2(
                        logo_rect.right() - logo_inset + label_gap,
                        model_rect.center().y - model_name.size().y / 2.0,
                    );
                    let model_name_right = model_name_pos.x + model_name.size().x;
                    ui.painter()
                        .galley(model_name_pos, model_name, t.neutral_fg());
                    if let Some(effort_galley) = effort_galley {
                        let effort_pos = pos2(
                            model_name_right + label_gap,
                            model_rect.center().y - effort_galley.size().y / 2.0,
                        );
                        ui.painter()
                            .galley(effort_pos, effort_galley, t.neutral_fg_secondary());
                    }
                    let authorization_rect = authorization_rect.shrink2(vec2(SETTINGS_PAD, 0.0));
                    let folder_width = folder_icon_w + folder_icon_gap + folder_text_w;
                    let folder_rect = Rect::from_min_max(
                        pos2(authorization_rect.right() - folder_width, authorization_rect.top()),
                        authorization_rect.max,
                    );
                    if !lockbook {
                        ui.painter().galley(
                            pos2(
                                folder_rect.left(),
                                folder_rect.center().y - folder_icon.size().y / 2.0,
                            ),
                            folder_icon,
                            t.neutral_fg_secondary(),
                        );
                        let folder_gl = GlyphonLabel::new(folder_label, t.neutral_fg_secondary())
                            .font_size(COMPOSER_TEXT_SIZE)
                            .max_width(folder_text_w.max(1.0))
                            .text_overflow(TextOverflow::EndEllipsis)
                            .build(ui.ctx());
                        let folder_y = folder_rect.center().y - folder_gl.size.y / 2.0;
                        folder_gl.paint(
                            ui.painter(),
                            pos2(folder_rect.left() + folder_icon_w + folder_icon_gap, folder_y),
                        );
                    }
                    let in_right = folder_rect.left() - in_gap;
                    let in_left = in_right - in_w;
                    let approval_rect = Rect::from_min_max(
                        authorization_rect.min,
                        pos2(
                            if lockbook {
                                authorization_rect.right()
                            } else {
                                in_left - in_gap
                            },
                            authorization_rect.bottom(),
                        ),
                    );
                    toolbar_label(
                        ui,
                        authorization_label,
                        t.neutral_fg_secondary(),
                        approval_rect,
                        true,
                    );
                    if !lockbook {
                        toolbar_label(
                            ui,
                            "in",
                            t.neutral_fg_secondary(),
                            Rect::from_min_max(
                                pos2(in_left, folder_rect.top()),
                                pos2(in_right, folder_rect.bottom()),
                            ),
                            false,
                        );
                    }
                    tip_text(
                        ui.ctx(),
                        &model_resp,
                        format!(
                            "{} · {model_label} · Thinking: {}",
                            agent.title(),
                            prefs
                                .effort
                                .as_deref()
                                .map(effort_label)
                                .unwrap_or("Default".into())
                        ),
                    );
                    tip_text(
                        ui.ctx(),
                        &auth_resp,
                        format!(
                            "{authorization_label}{}",
                            dir.as_ref()
                                .map(|dir| format!(" in {}", dir.display()))
                                .unwrap_or_default()
                        ) + &authorization_help,
                    );
                    if touch {
                        let mut just_opened = false;
                        if model_resp.clicked() {
                            touch_menu = match touch_menu {
                                Some(
                                    TouchMenu::Model | TouchMenu::Agents | TouchMenu::MoreModels(_),
                                ) => None,
                                _ => {
                                    just_opened = true;
                                    Some(TouchMenu::Model)
                                }
                            };
                        } else if auth_resp.clicked() {
                            touch_menu = match touch_menu {
                                Some(TouchMenu::Auth) => None,
                                _ => {
                                    just_opened = true;
                                    Some(TouchMenu::Auth)
                                }
                            };
                        }
                        if let Some(menu_kind) = touch_menu {
                            let anchor = match menu_kind {
                                TouchMenu::Auth => auth_resp.rect,
                                _ => model_resp.rect,
                            };
                            let menu_pick = Self::show_touch_menu(
                                &mut touch_menu,
                                self.salt,
                                ui,
                                t,
                                anchor,
                                rect.top(),
                                menu_kind,
                                just_opened,
                                agent,
                                begun,
                                can_switch_in_place,
                                lockbook,
                                code_mode,
                                choosing,
                                self.keyed,
                                &self.chatgpt_status,
                                &lb_groups,
                                prefs.use_new_worktree,
                                prefs.auto_attach_embeds,
                                prefs.capture_git_checkpoint,
                                can_import_artifacts,
                                &models,
                                model.as_deref(),
                                &efforts,
                                prefs.effort.as_deref().or(default_effort),
                                &speed_actions,
                                &harnesses,
                                permissions.0,
                                prefs.permission.as_deref(),
                            );
                            picked = picked.take().or(menu_pick);
                        }
                    } else {
                    let page_id = model_resp.id.with("agent_page");
                    let show_agents = if context_menu::is_open(&model_resp) {
                        ui.ctx().data(|d| d.get_temp::<bool>(page_id)).unwrap_or(false)
                    } else {
                        ui.ctx().data_mut(|d| d.remove::<bool>(page_id));
                        false
                    };
                    let agent_header = if !begun {
                        "Agent"
                    } else if can_switch_in_place {
                        "Switch agent"
                    } else {
                        "Continue in new thread"
                    };
                    let model_pick = context_menu::show_above_cascade(
                        &model_resp,
                        t,
                        t.neutral_bg_secondary(),
                        |menu| {
                            if show_agents {
                                menu.set_page(1);
                                let (installed, chores): (Vec<_>, Vec<_>) = harnesses
                                    .iter()
                                    .partition(|(_, v)| chore(v.as_deref()).is_none());
                                menu.header(agent_header);
                                for (label, value) in installed {
                                    let choice = Pick::Harness(value.clone());
                                    let selected = value.as_deref() == agent.pref().as_deref();
                                    // Claude Code uses `None` as its persisted pref value.
                                    let row_agent = value
                                        .as_deref()
                                        .and_then(Agent::named)
                                        .unwrap_or(Agent::Runs(Harness::ClaudeCode));
                                    if let Some((tex, tint)) =
                                        harness_logo_texture(ui, t, row_agent)
                                    {
                                        let size = match row_agent {
                                            Agent::Runs(Harness::Codex) => vec2(18.0, 18.0),
                                            _ => vec2(15.0, 15.0),
                                        };
                                        menu.item_image(tex, size, tint, label, selected, choice);
                                    } else if selected {
                                        menu.item_plain_selected(label, choice);
                                    } else {
                                        menu.item_plain(label, choice);
                                    }
                                }
                                if !chores.is_empty() {
                                    menu.separator();
                                    for (label, value) in chores {
                                        let choice = Pick::Harness(value.clone());
                                        let chore_agent =
                                            chore(value.as_deref()).map(Agent::Runs);
                                        if let Some((tex, tint)) =
                                            chore_agent.and_then(|a| harness_logo_texture(ui, t, a))
                                        {
                                            let size = match chore_agent {
                                                Some(Agent::Runs(Harness::Codex)) => {
                                                    vec2(18.0, 18.0)
                                                }
                                                _ => vec2(15.0, 15.0),
                                            };
                                            menu.item_image(tex, size, tint, label, false, choice);
                                        } else {
                                            menu.item_plain(label, choice);
                                        }
                                    }
                                }
                                menu.separator();
                                menu.item(phosphor::ARROW_LEFT, "Back", Pick::CloseAgents);
                                return;
                            }

                            if lockbook {
                                // Two-tier Lockbook harness -> connected provider sub-groups.
                                if !lb_groups.on_device.is_empty() {
                                    menu.header("On-Device");
                                    for (label, value) in &lb_groups.on_device {
                                        let selected = value.as_deref() == model.as_deref();
                                        menu.item_plain_info(
                                            label,
                                            selected,
                                            None,
                                            Pick::Model(value.clone()),
                                        );
                                    }
                                    menu.separator();
                                }

                                let chatgpt_header = match self
                                    .chatgpt_status
                                    .signed_in
                                    .then_some(self.chatgpt_status.label.as_deref())
                                    .flatten()
                                {
                                    Some(label) => format!("ChatGPT · {label}"),
                                    None => "ChatGPT".to_string(),
                                };
                                menu.header(chatgpt_header);
                                if self.chatgpt_status.signed_in {
                                    let inline = if lb_groups.chatgpt.len() <= 5 {
                                        lb_groups.chatgpt.len()
                                    } else {
                                        4
                                    };
                                    for (label, value) in lb_groups.chatgpt.iter().take(inline) {
                                        let selected = value.as_deref() == model.as_deref();
                                        menu.item_plain_info(
                                            label,
                                            selected,
                                            None,
                                            Pick::Model(value.clone()),
                                        );
                                    }
                                    if lb_groups.chatgpt.len() > inline {
                                        let selected_overflow = lb_groups
                                            .chatgpt
                                            .iter()
                                            .skip(inline)
                                            .find(|(_, v)| v.as_deref() == model.as_deref())
                                            .map(|(l, _)| l.as_str());
                                        menu.item_submenu(
                                            "More…",
                                            selected_overflow,
                                            Pick::BrowseModels(ModelOverflow::ChatGpt),
                                        );
                                    }
                                    menu.item_plain("Sign out", Pick::ChatGptSignOut);
                                } else {
                                    menu.item_plain("Sign in with ChatGPT…", Pick::ChatGptSignIn);
                                }

                                menu.separator();
                                menu.header("Anthropic");
                                if !lb_groups.anthropic.is_empty() {
                                    let inline = if lb_groups.anthropic.len() <= 5 {
                                        lb_groups.anthropic.len()
                                    } else {
                                        4
                                    };
                                    for (label, value) in lb_groups.anthropic.iter().take(inline) {
                                        let selected = value.as_deref() == model.as_deref();
                                        menu.item_plain_info(
                                            label,
                                            selected,
                                            None,
                                            Pick::Model(value.clone()),
                                        );
                                    }
                                    if lb_groups.anthropic.len() > inline {
                                        let selected_overflow = lb_groups
                                            .anthropic
                                            .iter()
                                            .skip(inline)
                                            .find(|(_, v)| v.as_deref() == model.as_deref())
                                            .map(|(l, _)| l.as_str());
                                        menu.item_submenu(
                                            "More…",
                                            selected_overflow,
                                            Pick::BrowseModels(ModelOverflow::Anthropic),
                                        );
                                    }
                                }
                                if !self.keyed {
                                    menu.item_plain(
                                        "Add an Anthropic key…",
                                        Pick::Model(Some(ADD_KEY.into())),
                                    );
                                }
                            } else if models.len() > 1 {
                                let inline_count = if models.len() <= 5 { models.len() } else { 4 };
                                menu.header("Model");
                                for (label, value) in models.iter().take(inline_count) {
                                    let choice = Pick::Model(value.clone());
                                    let selected = value.as_deref() == model.as_deref();
                                    let info = model_description(value.as_deref());
                                    menu.item_plain_info(label, selected, info, choice);
                                }
                                if models.len() > inline_count {
                                    let selected_overflow = models
                                        .iter()
                                        .skip(inline_count)
                                        .find(|(_, v)| v.as_deref() == model.as_deref())
                                        .map(|(l, _)| l.as_str());
                                    menu.item_submenu(
                                        "More…",
                                        selected_overflow,
                                        Pick::BrowseModels(ModelOverflow::Harness),
                                    );
                                }
                            }
                            if efforts.len() > 1 {
                                menu.separator();
                                let selected_effort = prefs
                                    .effort
                                    .as_deref()
                                    .or(default_effort)
                                    .and_then(|cur| {
                                        efforts.iter().position(|(_, v)| v.as_deref() == Some(cur))
                                    })
                                    .unwrap_or(0);
                                let steps = efforts
                                    .iter()
                                    .map(|(label, value)| {
                                        (label.clone(), Pick::Effort(value.clone()))
                                    })
                                    .collect();
                                menu.slider("Thinking", steps, selected_effort, speed_actions);
                            } else if !speed_actions.is_empty() {
                                menu.separator();
                                menu.slider("Speed", Vec::new(), 0, speed_actions);
                            }
                            if choosing {
                                menu.separator();
                                let logos: Vec<context_menu::MenuLogo> = harnesses
                                    .iter()
                                    .filter(|(_, v)| chore(v.as_deref()).is_none())
                                    .filter_map(|(_, value)| {
                                        let row_agent = value
                                            .as_deref()
                                            .and_then(Agent::named)
                                            .unwrap_or(Agent::Runs(Harness::ClaudeCode));
                                        let (texture, tint) =
                                            harness_logo_texture(ui, t, row_agent)?;
                                        let size = match row_agent {
                                            Agent::Runs(Harness::Codex) => vec2(16.0, 16.0),
                                            _ => vec2(14.0, 14.0),
                                        };
                                        Some(context_menu::MenuLogo { texture, size, tint })
                                    })
                                    .collect();
                                let switch_label = if begun && can_switch_in_place {
                                    "Switch agent"
                                } else {
                                    "Continue with"
                                };
                                menu.item_logos(switch_label, logos, Pick::OpenAgents);
                            }
                        },
                        |choice| matches!(choice, Pick::BrowseModels(_)),
                        |choice| {
                            matches!(
                                choice,
                                Pick::OpenAgents
                                    | Pick::CloseAgents
                                    | Pick::Effort(..)
                                    | Pick::Speed(..)
                            ) || matches!(choice, Pick::Model(m) if m.as_deref() != Some(ADD_KEY))
|| matches!(choice, Pick::Harness(h) if chore(h.as_deref()).is_some())
                        },
                        |trigger, sub| {
                            let Pick::BrowseModels(overflow) = trigger else { return };
                            let overflow_models: &[(String, Option<String>)] = match overflow {
                                ModelOverflow::Harness => &models,
                                ModelOverflow::ChatGpt => &lb_groups.chatgpt,
                                ModelOverflow::Anthropic => &lb_groups.anthropic,
                            };
                            for (label, value) in overflow_models.iter().skip(4) {
                                let choice = Pick::Model(value.clone());
                                let selected = value.as_deref() == model.as_deref();
                                let info = model_description(value.as_deref());
                                sub.item_plain_info(label, selected, info, choice);
                            }
                        },
                    );
                    let authorization_pick = context_menu::show_above(
                        &auth_resp,
                        t,
                        t.neutral_bg_secondary(),
                        |menu| {
                            if lockbook {
                                menu.header("Tools");
                                menu.item_check(
                                    "TypeScript tool runner",
                                    code_mode,
                                    Pick::ToggleCodeMode,
                                );
                                return;
                            }
                            menu.header("Permissions");
                            for (label, value) in permissions.0 {
                                let choice = Pick::Permission(value.map(str::to_string));
                                if *value == prefs.permission.as_deref() {
                                    menu.item_plain_selected(*label, choice);
                                } else {
                                    menu.item_plain(*label, choice);
                                }
                            }
                            if !begun {
                                menu.separator();
                                menu.header("Workspace");
                                menu.item(phosphor::FOLDER, "Choose folder…", Pick::Folder);
                                menu.item_check(
                                    "Current checkout",
                                    !prefs.use_new_worktree,
                                    Pick::WorkspaceMode(false),
                                );
                                menu.item_check(
                                    "New worktree",
                                    prefs.use_new_worktree,
                                    Pick::WorkspaceMode(true),
                                );
                            }
                            menu.separator();
                            menu.header("Artifacts");
                            menu.item_check(
                                "Auto-attach embeds",
                                prefs.auto_attach_embeds,
                                Pick::ToggleAutoAttach,
                            );
                            menu.item_check(
                                "Capture git checkpoint",
                                prefs.capture_git_checkpoint,
                                Pick::ToggleGitCheckpoint,
                            );
                            if can_import_artifacts {
                                menu.item(
                                    phosphor::DOWNLOAD_SIMPLE,
                                    "Import artifacts…",
                                    Pick::ImportArtifacts,
                                );
                            }
                        },
                        |choice| {
                            matches!(
                                choice,
                                Pick::ToggleAutoAttach
                                    | Pick::ToggleGitCheckpoint
                                    | Pick::ToggleCodeMode
                                    | Pick::WorkspaceMode(_)
                            )
                        },
                    );
                    picked = picked.take().or(model_pick).or(authorization_pick);
                    }
                });
            },
        );
        self.touch_menu = touch_menu;
        let fetch = |value: &str| {
            let id = value.strip_prefix(DOWNLOAD)?;
            Harness::ALL.into_iter().find(|harness| harness.id() == id)
        };
        let renew = |value: &str| Harness::named(value.strip_prefix(UPDATE)?);
        match picked {
            Some(Pick::OpenAgents) => {
                if touch {
                    self.touch_menu = Some(TouchMenu::Agents);
                } else {
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(self.salt.with("thread_model").with("agent_page"), true)
                    });
                }
                ui.ctx().request_repaint();
            }
            Some(Pick::CloseAgents) => {
                if touch {
                    self.touch_menu = Some(TouchMenu::Model);
                } else {
                    ui.ctx().data_mut(|d| {
                        d.remove::<bool>(self.salt.with("thread_model").with("agent_page"))
                    });
                }
                ui.ctx().request_repaint();
            }
            Some(Pick::BrowseModels(overflow)) => {
                if touch {
                    self.touch_menu = Some(TouchMenu::MoreModels(overflow));
                    ui.ctx().request_repaint();
                }
            }
            Some(Pick::Harness(Some(value)))
                if fetch(&value).is_some() && self.downloading.is_some() => {}
            Some(Pick::Harness(Some(value))) if fetch(&value).is_some() => {
                let harness = fetch(&value).unwrap_or_default();
                let wanted = Some(harness.id().to_string());
                self.set_prefs(ThreadPrefs {
                    harness: wanted,
                    dir: prefs.dir,
                    ..Default::default()
                });
                self.download(harness);
            }
            Some(Pick::Harness(Some(value))) if renew(&value).is_some() => {
                self.update(renew(&value).unwrap_or_default());
            }
            Some(Pick::Harness(harness)) => {
                self.touch_menu = None;
                let target_agent = harness
                    .as_deref()
                    .and_then(Agent::named)
                    .unwrap_or(Agent::Runs(Harness::ClaudeCode));
                let preserved_dir =
                    prefs.dir.or_else(|| (!lockbook).then(|| self.dir()).flatten());
                let fresh = ThreadPrefs {
                    harness,
                    dir: preserved_dir,
                    auto_attach_embeds: prefs.auto_attach_embeds,
                    capture_git_checkpoint: prefs.capture_git_checkpoint,
                    use_new_worktree: prefs.use_new_worktree,
                    ..Default::default()
                };
                if begun {
                    if fresh.harness != agent.pref() {
                        match (can_switch_in_place, target_agent) {
                            (true, Agent::Runs(to_harness)) if self.installed(to_harness) => {
                                self.queue_harness_switch(to_harness);
                            }
                            _ => self.fork(Some(fresh)),
                        }
                    }
                } else if fresh.harness != agent.pref() {
                    self.set_prefs(fresh);
                }
            }
            Some(Pick::Folder) => {
                self.touch_menu = None;
                self.pick_folder();
            }
            Some(Pick::WorkspaceMode(use_new_worktree)) => {
                self.set_prefs(ThreadPrefs { use_new_worktree, ..prefs });
            }
            Some(Pick::Permission(permission)) => {
                self.touch_menu = None;
                self.set_prefs(ThreadPrefs { permission, ..prefs });
            }
            Some(Pick::Model(model)) if model.as_deref() == Some(ADD_KEY) => {
                self.touch_menu = None;
                self.keying = true;
            }
            Some(Pick::Model(model)) => {
                self.touch_menu = None;
                let listed = match agent {
                    Agent::Runs(harness @ (Harness::Codex | Harness::Antigravity)) => {
                        self.harness_model(harness, model.as_deref())
                    }
                    _ => None,
                };
                let key = format!(
                    "{}:{}",
                    agent.pref().as_deref().unwrap_or("claude_code"),
                    model.as_deref().unwrap_or("default"),
                );
                let remembered = self
                    .persistence
                    .get_model_effort(&key)
                    .filter(|e| listed.is_none_or(|m| m.efforts.contains(e)));
                self.set_prefs(ThreadPrefs { model, effort: remembered, ..prefs });
                ui.ctx().request_repaint();
            }
            Some(Pick::Effort(effort)) => {
                let key = format!(
                    "{}:{}",
                    agent.pref().as_deref().unwrap_or("claude_code"),
                    prefs.model.as_deref().unwrap_or("default"),
                );
                self.persistence.set_model_effort(&key, effort.as_deref());
                self.set_prefs(ThreadPrefs { effort, ..prefs });
            }
            Some(Pick::Speed(service_tier)) => {
                self.set_prefs(ThreadPrefs { service_tier, ..prefs })
            }
            Some(Pick::ChatGptSignIn) => {
                self.touch_menu = None;
                self.chatgpt_watch =
                    Some((self.chatgpt_status.signed_in, Instant::now(), Instant::now()));
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(CHATGPT_SIGNIN_URL));
            }
            Some(Pick::ChatGptSignOut) => {
                self.touch_menu = None;
                self.chatgpt_watch =
                    Some((self.chatgpt_status.signed_in, Instant::now(), Instant::now()));
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(CHATGPT_SIGNOUT_URL));
            }
            Some(Pick::ToggleAutoAttach) => {
                self.toggle_auto_attach_embeds();
            }
            Some(Pick::ToggleGitCheckpoint) => {
                self.toggle_capture_git_checkpoint();
            }
            Some(Pick::ToggleCodeMode) => {
                self.toggle_code_mode();
            }
            Some(Pick::ImportArtifacts) => {
                self.touch_menu = None;
                self.open_artifact_modal();
            }
            None => {}
        }

        if (send_key || send_resp.clicked()) && can_send && signing {
            let text = self.draft().trim().to_string();
            self.composer.set_text("");
            self.signing_text(text);
        } else if send_key || send_resp.clicked() {
            if can_send {
                self.error = None;
                let text = message(self.draft());
                self.composer.set_text("");
                match keying {
                    true => {
                        self.keyless = false;
                        self.keying = true;
                        self.offer(Some(text));
                    }
                    false => self.send(text),
                }
            } else if typed && self.editing.is_none() {
                self.error = Some("Choose a folder for turns to run in.".into());
            }
        }
    }
}

impl Thread {
    /// Touch-sized (≥44pt rows) floating menu for model, agent, and permissions selection.
    #[allow(clippy::too_many_arguments)]
    fn show_touch_menu(
        touch_menu: &mut Option<TouchMenu>, salt: Id, ui: &Ui, t: &Theme, anchor: Rect,
        box_top: f32, kind: TouchMenu, just_opened: bool, agent: Agent, begun: bool,
        can_switch_in_place: bool, lockbook: bool, code_mode: bool, choosing: bool, keyed: bool,
        chatgpt_status: &lb_chat::chatgpt::Status, lb_groups: &LockbookProviderGroups,
        use_new_worktree: bool, auto_attach_embeds: bool, capture_git_checkpoint: bool,
        can_import_artifacts: bool, models: &Options, selected_model: Option<&str>,
        efforts: &Options, selected_effort: Option<&str>,
        speed_actions: &[context_menu::SliderAction<Pick>], harnesses: &Options,
        permissions: &[(&str, Option<&str>)], selected_permission: Option<&str>,
    ) -> Option<Pick> {
        let ctx = ui.ctx();
        let screen = ctx.content_rect();
        let mut bounds = screen;
        bounds.min.x += EDGE;
        bounds.max.x -= EDGE;
        bounds.min.y += EDGE;
        bounds.max.y = (box_top - Space::Xs.pts()).max(bounds.min.y);
        let menu_w = bounds.width().clamp(220.0, 320.0);
        let max_h = (bounds.height() - Space::Sm.pts()).clamp(0.0, 480.0);
        let mut chosen: Option<Pick> = None;

        // Full-screen click-absorbing dismiss layer beneath the menu area so tapping outside
        // dismisses the menu without activating buttons behind it.
        let backdrop = egui::Area::new(salt.with("thread_touch_menu_backdrop"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .interactable(true)
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                let alpha = if t.light() { 36 } else { 72 };
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(alpha));
                resp
            })
            .inner;

        let touch_row =
            |ui: &mut Ui, id: Id, label: &str, selected: bool, trailing: Option<&str>| {
                let (rect, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), TOUCH_MENU_ROW_HEIGHT),
                    Sense::hover(),
                );
                let resp = hand(ui, rect, id);
                if selected {
                    ui.painter().rect_filled(
                        rect.shrink(1.0),
                        Radius::Control.corner(),
                        t.wash_toward_neutral_fg(t.neutral_bg_secondary(), 0.08),
                    );
                } else if resp.hovered() {
                    ui.painter().rect_filled(
                        rect.shrink(1.0),
                        Radius::Control.corner(),
                        t.wash_toward_neutral_fg(t.neutral_bg_secondary(), Theme::HOVER_WASH),
                    );
                }
                let lead = Space::Sm.pts();
                let trailing_glyph = trailing.or(selected.then_some(phosphor::CHECK));
                let trailing_room = if trailing_glyph.is_some() {
                    20.0 + Space::Xs.pts()
                } else {
                    0.0
                };
                let max_label_w = (rect.width() - 2.0 * lead - trailing_room).max(20.0);
                let text_label = GlyphonLabel::new(label, t.neutral_fg())
                    .font_size(COMPOSER_TEXT_SIZE)
                    .max_width(max_label_w)
                    .text_overflow(TextOverflow::EndEllipsis)
                    .build(ui.ctx());
                let text_y = rect.center().y - text_label.size.y / 2.0;
                text_label.paint(ui.painter(), pos2(rect.left() + lead, text_y));
                if let Some(glyph) = trailing_glyph {
                    let ink = if selected { t.accent() } else { t.neutral_fg_secondary() };
                    let g = ui
                        .painter()
                        .layout_no_wrap(glyph.into(), phosphor_font_id(15.0), ink);
                    ui.painter().galley(
                        pos2(rect.right() - lead - g.size().x, rect.center().y - g.size().y / 2.0),
                        g,
                        ink,
                    );
                }
                resp.clicked()
            };

        let header = |ui: &mut Ui, text: &str| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
            let lead = Space::Sm.pts();
            let label = GlyphonLabel::new(text, t.neutral_fg_secondary())
                .font_size(STAMP_SIZE)
                .max_width((rect.width() - 2.0 * lead).max(20.0))
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let label_y = rect.center().y - label.size.y / 2.0;
            label.paint(ui.painter(), pos2(rect.left() + lead, label_y));
        };

        let sep = |ui: &mut Ui| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), Space::Sm.pts()), Sense::hover());
            ui.painter().hline(
                (rect.left() + Space::Xs.pts())..=(rect.right() - Space::Xs.pts()),
                rect.center().y,
                Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary()),
            );
        };

        let scroll_tag: u8 = match kind {
            TouchMenu::Model => 0,
            TouchMenu::Agents => 1,
            TouchMenu::MoreModels(ModelOverflow::Harness) => 2,
            TouchMenu::MoreModels(ModelOverflow::ChatGpt) => 3,
            TouchMenu::MoreModels(ModelOverflow::Anthropic) => 4,
            TouchMenu::Auth => 5,
        };

        let area = egui::Area::new(salt.with("thread_touch_menu"))
            .order(Order::Foreground)
            .default_size(vec2(menu_w + 2.0 * Space::Xs.pts(), max_h + 2.0 * Space::Xs.pts()))
            .fixed_pos(pos2(anchor.left(), bounds.bottom()))
            .pivot(Align2::LEFT_BOTTOM)
            .constrain_to(bounds)
            .fade_in(false)
            .sense(Sense::hover())
            .show(ctx, |ui| {
                canvas_overlay_frame(t, Space::Xs)
                    .fill(t.neutral_bg_secondary())
                    .show(ui, |ui| {
                        ui.set_width(menu_w);
                        ui.set_max_height(max_h);
                        ScrollArea::vertical()
                            .id_salt(salt.with(("thread_touch_menu_scroll", scroll_tag)))
                            .max_height(max_h)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                                match kind {
                                    TouchMenu::Model => {
                                        if lockbook {
                                            // Two-tier Lockbook harness -> connected provider sub-groups.
                                            if !lb_groups.on_device.is_empty() {
                                                header(ui, "On-Device");
                                                for (i, (label, value)) in
                                                    lb_groups.on_device.iter().enumerate()
                                                {
                                                    let sel = value.as_deref() == selected_model;
                                                    if touch_row(
                                                        ui,
                                                        salt.with(("tm_lb_on_device", i)),
                                                        label,
                                                        sel,
                                                        None,
                                                    ) && !just_opened
                                                    {
                                                        chosen = Some(Pick::Model(value.clone()));
                                                    }
                                                }
                                                sep(ui);
                                            }

                                            let chatgpt_hdr = match chatgpt_status
                                                .signed_in
                                                .then_some(chatgpt_status.label.as_deref())
                                                .flatten()
                                            {
                                                Some(label) => format!("ChatGPT · {label}"),
                                                None => "ChatGPT".to_string(),
                                            };
                                            header(ui, &chatgpt_hdr);
                                            if chatgpt_status.signed_in {
                                                let inline = if lb_groups.chatgpt.len() <= 5 {
                                                    lb_groups.chatgpt.len()
                                                } else {
                                                    4
                                                };
                                                for (i, (label, value)) in lb_groups
                                                    .chatgpt
                                                    .iter()
                                                    .take(inline)
                                                    .enumerate()
                                                {
                                                    let sel = value.as_deref() == selected_model;
                                                    if touch_row(
                                                        ui,
                                                        salt.with(("tm_lb_chatgpt", i)),
                                                        label,
                                                        sel,
                                                        None,
                                                    ) && !just_opened
                                                    {
                                                        chosen = Some(Pick::Model(value.clone()));
                                                    }
                                                }
                                                if lb_groups.chatgpt.len() > inline
                                                    && touch_row(
                                                        ui,
                                                        salt.with("tm_more_chatgpt_models"),
                                                        "More models…",
                                                        false,
                                                        Some(phosphor::CARET_RIGHT),
                                                    )
                                                    && !just_opened
                                                {
                                                    chosen = Some(Pick::BrowseModels(
                                                        ModelOverflow::ChatGpt,
                                                    ));
                                                }
                                                if touch_row(
                                                    ui,
                                                    salt.with("tm_chatgpt_signout"),
                                                    "Sign out",
                                                    false,
                                                    None,
                                                ) && !just_opened
                                                {
                                                    chosen = Some(Pick::ChatGptSignOut);
                                                }
                                            } else if touch_row(
                                                ui,
                                                salt.with("tm_chatgpt_signin"),
                                                "Sign in with ChatGPT…",
                                                false,
                                                Some(phosphor::ARROW_SQUARE_OUT),
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::ChatGptSignIn);
                                            }

                                            sep(ui);
                                            header(ui, "Anthropic");
                                            if !lb_groups.anthropic.is_empty() {
                                                let inline = if lb_groups.anthropic.len() <= 5 {
                                                    lb_groups.anthropic.len()
                                                } else {
                                                    4
                                                };
                                                for (i, (label, value)) in lb_groups
                                                    .anthropic
                                                    .iter()
                                                    .take(inline)
                                                    .enumerate()
                                                {
                                                    let sel = value.as_deref() == selected_model;
                                                    if touch_row(
                                                        ui,
                                                        salt.with(("tm_lb_anthropic", i)),
                                                        label,
                                                        sel,
                                                        None,
                                                    ) && !just_opened
                                                    {
                                                        chosen = Some(Pick::Model(value.clone()));
                                                    }
                                                }
                                                if lb_groups.anthropic.len() > inline
                                                    && touch_row(
                                                        ui,
                                                        salt.with("tm_more_anthropic_models"),
                                                        "More models…",
                                                        false,
                                                        Some(phosphor::CARET_RIGHT),
                                                    )
                                                    && !just_opened
                                                {
                                                    chosen = Some(Pick::BrowseModels(
                                                        ModelOverflow::Anthropic,
                                                    ));
                                                }
                                            }
                                            if !keyed
                                                && touch_row(
                                                    ui,
                                                    salt.with("tm_anthropic_key"),
                                                    "Add an Anthropic key…",
                                                    false,
                                                    None,
                                                )
                                                && !just_opened
                                            {
                                                chosen = Some(Pick::Model(Some(ADD_KEY.into())));
                                            }
                                        } else if models.len() > 1 {
                                            let inline =
                                                if models.len() <= 5 { models.len() } else { 4 };
                                            header(ui, "Model");
                                            for (i, (label, value)) in
                                                models.iter().take(inline).enumerate()
                                            {
                                                let sel = value.as_deref() == selected_model;
                                                if touch_row(
                                                    ui,
                                                    salt.with(("tm_model", i)),
                                                    label,
                                                    sel,
                                                    None,
                                                ) && !just_opened
                                                {
                                                    chosen = Some(Pick::Model(value.clone()));
                                                }
                                            }
                                            if models.len() > inline
                                                && touch_row(
                                                    ui,
                                                    salt.with("tm_more_models"),
                                                    "More models…",
                                                    false,
                                                    Some(phosphor::CARET_RIGHT),
                                                )
                                                && !just_opened
                                            {
                                                chosen = Some(Pick::BrowseModels(
                                                    ModelOverflow::Harness,
                                                ));
                                            }
                                        }
                                        if efforts.len() > 1 {
                                            sep(ui);
                                            header(ui, "Thinking");
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    vec2(Space::Xs.pts(), Space::Xs.pts());
                                                for (i, (label, value)) in
                                                    efforts.iter().enumerate()
                                                {
                                                    let sel = value.as_deref() == selected_effort
                                                        || (selected_effort.is_none() && i == 0);
                                                    let g = ui.painter().layout_no_wrap(
                                                        label.clone(),
                                                        FontId::proportional(TRACE_SIZE),
                                                        t.neutral_fg(),
                                                    );
                                                    let size = vec2(
                                                        (g.size().x + 2.0 * Space::Md.pts())
                                                            .max(56.0),
                                                        TOUCH_BUTTON_HEIGHT,
                                                    );
                                                    let (rect, _) = ui
                                                        .allocate_exact_size(size, Sense::hover());
                                                    let resp =
                                                        hand(ui, rect, salt.with(("tm_effort", i)));
                                                    let (fill, ink) = if sel {
                                                        (t.neutral_fg(), t.neutral_bg())
                                                    } else {
                                                        (t.neutral_bg_tertiary(), t.neutral_fg())
                                                    };
                                                    ui.painter().rect_filled(
                                                        rect,
                                                        Radius::Control.corner(),
                                                        fill,
                                                    );
                                                    let g = ui.painter().layout_no_wrap(
                                                        label.clone(),
                                                        FontId::proportional(TRACE_SIZE),
                                                        ink,
                                                    );
                                                    ui.painter().galley(
                                                        rect.center() - g.size() / 2.0,
                                                        g,
                                                        ink,
                                                    );
                                                    if resp.clicked() && !just_opened {
                                                        chosen = Some(Pick::Effort(value.clone()));
                                                    }
                                                }
                                            });
                                            ui.add_space(Space::Xs.pts());
                                        }
                                        if !speed_actions.is_empty() {
                                            sep(ui);
                                            header(ui, "Speed");
                                            for (i, action) in speed_actions.iter().enumerate() {
                                                if touch_row(
                                                    ui,
                                                    salt.with(("tm_speed", i)),
                                                    &action.label,
                                                    action.selected,
                                                    None,
                                                ) && !just_opened
                                                {
                                                    chosen = Some(action.value.clone());
                                                }
                                            }
                                        }
                                        if choosing {
                                            sep(ui);
                                            let switch_label = if begun && can_switch_in_place {
                                                "Switch agent…"
                                            } else {
                                                "Continue with…"
                                            };
                                            if touch_row(
                                                ui,
                                                salt.with("tm_agents"),
                                                switch_label,
                                                false,
                                                Some(phosphor::CARET_RIGHT),
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::OpenAgents);
                                            }
                                        }
                                    }
                                    TouchMenu::MoreModels(overflow) => {
                                        header(ui, "More models");
                                        let list: &[(String, Option<String>)] = match overflow {
                                            ModelOverflow::Harness => models,
                                            ModelOverflow::ChatGpt => &lb_groups.chatgpt,
                                            ModelOverflow::Anthropic => &lb_groups.anthropic,
                                        };
                                        for (i, (label, value)) in list.iter().skip(4).enumerate() {
                                            let sel = value.as_deref() == selected_model;
                                            if touch_row(
                                                ui,
                                                salt.with(("tm_more", i)),
                                                label,
                                                sel,
                                                None,
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::Model(value.clone()));
                                            }
                                        }
                                        sep(ui);
                                        if touch_row(
                                            ui,
                                            salt.with("tm_back_more"),
                                            "Back",
                                            false,
                                            Some(phosphor::ARROW_LEFT),
                                        ) && !just_opened
                                        {
                                            chosen = Some(Pick::CloseAgents);
                                        }
                                    }
                                    TouchMenu::Agents => {
                                        header(
                                            ui,
                                            if !begun {
                                                "Agent"
                                            } else if can_switch_in_place {
                                                "Switch agent"
                                            } else {
                                                "Continue in new thread"
                                            },
                                        );
                                        for (i, (label, value)) in harnesses.iter().enumerate() {
                                            let sel = value.as_deref() == agent.pref().as_deref();
                                            if touch_row(
                                                ui,
                                                salt.with(("tm_agent", i)),
                                                label,
                                                sel,
                                                None,
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::Harness(value.clone()));
                                            }
                                        }
                                        sep(ui);
                                        if touch_row(
                                            ui,
                                            salt.with("tm_back_agents"),
                                            "Back",
                                            false,
                                            Some(phosphor::ARROW_LEFT),
                                        ) && !just_opened
                                        {
                                            chosen = Some(Pick::CloseAgents);
                                        }
                                    }
                                    TouchMenu::Auth => {
                                        if lockbook {
                                            header(ui, "Tools");
                                            if touch_row(
                                                ui,
                                                salt.with("tm_code_mode"),
                                                "TypeScript tool runner",
                                                code_mode,
                                                None,
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::ToggleCodeMode);
                                            }
                                        } else {
                                            header(ui, "Permissions");
                                            for (i, (label, value)) in
                                                permissions.iter().enumerate()
                                            {
                                                let sel = *value == selected_permission;
                                                if touch_row(
                                                    ui,
                                                    salt.with(("tm_perm", i)),
                                                    label,
                                                    sel,
                                                    None,
                                                ) && !just_opened
                                                {
                                                    chosen = Some(Pick::Permission(
                                                        value.map(str::to_string),
                                                    ));
                                                }
                                            }
                                            if !begun {
                                                sep(ui);
                                                header(ui, "Workspace");
                                                if touch_row(
                                                    ui,
                                                    salt.with("tm_folder"),
                                                    "Choose folder…",
                                                    false,
                                                    Some(phosphor::FOLDER),
                                                ) && !just_opened
                                                {
                                                    chosen = Some(Pick::Folder);
                                                }
                                                if touch_row(
                                                    ui,
                                                    salt.with("tm_workspace_checkout"),
                                                    "Current checkout",
                                                    !use_new_worktree,
                                                    None,
                                                ) && !just_opened
                                                {
                                                    chosen = Some(Pick::WorkspaceMode(false));
                                                }
                                                if touch_row(
                                                    ui,
                                                    salt.with("tm_workspace_worktree"),
                                                    "New worktree",
                                                    use_new_worktree,
                                                    None,
                                                ) && !just_opened
                                                {
                                                    chosen = Some(Pick::WorkspaceMode(true));
                                                }
                                            }
                                            sep(ui);
                                            header(ui, "Artifacts");
                                            if touch_row(
                                                ui,
                                                salt.with("tm_auto_attach"),
                                                "Auto-attach embeds",
                                                auto_attach_embeds,
                                                None,
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::ToggleAutoAttach);
                                            }
                                            if touch_row(
                                                ui,
                                                salt.with("tm_git_checkpoint"),
                                                "Capture git checkpoint",
                                                capture_git_checkpoint,
                                                None,
                                            ) && !just_opened
                                            {
                                                chosen = Some(Pick::ToggleGitCheckpoint);
                                            }
                                            if can_import_artifacts
                                                && touch_row(
                                                    ui,
                                                    salt.with("tm_import_artifacts"),
                                                    "Import artifacts…",
                                                    false,
                                                    Some(phosphor::DOWNLOAD_SIMPLE),
                                                )
                                                && !just_opened
                                            {
                                                chosen = Some(Pick::ImportArtifacts);
                                            }
                                        }
                                    }
                                }
                            });
                    });
            });

        let panel_rect = area.response.rect;
        let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let click_outside = !just_opened
            && (backdrop.clicked()
                || (ctx.input(|i| i.pointer.primary_clicked())
                    && ctx
                        .input(|i| i.pointer.interact_pos())
                        .is_some_and(|p| !panel_rect.contains(p) && !anchor.contains(p))));
        if escape || click_outside {
            *touch_menu = None;
        }
        chosen
    }

    /// What stands in for the message box where the session is another device's: whose it is,
    /// primary `"Continue here…"` in-place pull-handoff (when idle), and secondary `"Fork to continue here"`.
    fn show_fork(&mut self, ui: &mut Ui, t: &Theme, rect: Rect, by: &str, device: &str) {
        let touch = is_touch(ui.ctx());
        let btn_h = if touch { TOUCH_BUTTON_HEIGHT } else { TOOLBAR };
        let running_elsewhere = self.running_elsewhere();
        let plate_fill = composer_fill(t);
        if t.high_contrast {
            paint_plate(ui, rect, Radius::Surface.corner(), plate_fill, t.neutral_bg_tertiary());
        } else {
            ui.painter()
                .rect_filled(rect, Radius::Surface.corner(), plate_fill);
        }
        let inner = rect.shrink2(vec2(14.0, Space::Sm.pts()));
        let stacked = touch && rect.width() < 460.0;
        let pad_x = if touch { Space::Md.pts() } else { Space::Sm.pts() };
        let gap = Space::Xs.pts();

        let continue_enabled =
            !running_elsewhere && self.handoffing.is_none() && self.forking.is_none();
        let continue_label = if self.handoffing.is_some() { "Claiming…" } else { "Continue here…" };
        let fork_label = if self.forking.is_some() { "Forking…" } else { "Fork to continue here" };
        let (continue_plate, continue_ink) = if continue_enabled {
            (t.neutral_fg(), t.neutral_bg())
        } else {
            (t.neutral_bg_tertiary(), t.neutral_fg_secondary())
        };
        let (fork_plate, fork_ink) = (t.neutral_bg_tertiary(), t.neutral_fg());

        let continue_text = ui.painter().layout_no_wrap(
            continue_label.into(),
            FontId::proportional(TRACE_SIZE),
            continue_ink,
        );
        let fork_text = ui.painter().layout_no_wrap(
            fork_label.into(),
            FontId::proportional(TRACE_SIZE),
            fork_ink,
        );
        let continue_w = continue_text.size().x + 2.0 * pad_x;
        let fork_w = fork_text.size().x + 2.0 * pad_x;

        let whose_text = if running_elsewhere {
            format!("Turn running on {by}'s {device}.")
        } else {
            format!("This session is on {by}'s {device}.")
        };

        let (continue_btn, fork_btn) = if stacked {
            let whose = GlyphonLabel::new(&whose_text, t.neutral_fg_secondary())
                .font_size(TRACE_SIZE)
                .max_width(inner.width().max(1.0))
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            whose.paint(ui.painter(), pos2(inner.left(), inner.top()));
            let fork_rect = Rect::from_min_size(
                pos2(inner.left(), inner.bottom() - btn_h),
                vec2(inner.width(), btn_h),
            );
            let continue_rect = Rect::from_min_size(
                pos2(inner.left(), fork_rect.top() - gap - btn_h),
                vec2(inner.width(), btn_h),
            );
            (continue_rect, fork_rect)
        } else {
            let continue_rect = Rect::from_min_size(
                pos2(inner.right() - continue_w, inner.center().y - btn_h / 2.0),
                vec2(continue_w, btn_h),
            );
            let fork_rect = Rect::from_min_size(
                pos2(continue_rect.left() - gap - fork_w, inner.center().y - btn_h / 2.0),
                vec2(fork_w, btn_h),
            );
            let whose = GlyphonLabel::new(&whose_text, t.neutral_fg_secondary())
                .font_size(TRACE_SIZE)
                .max_width((fork_rect.left() - Space::Sm.pts() - inner.left()).max(1.0))
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let top = inner.center().y - whose.size.y / 2.0;
            whose.paint(ui.painter(), pos2(inner.left(), top));
            (continue_rect, fork_rect)
        };

        let continue_id = self.salt.with("thread_continue_here");
        let continue_resp = if continue_enabled {
            hand(ui, continue_btn, continue_id)
        } else {
            ui.interact(continue_btn, continue_id, Sense::hover())
        };
        ui.painter()
            .rect_filled(continue_btn, Radius::Control.corner(), continue_plate);
        ui.painter().galley(
            continue_btn.center() - continue_text.size() / 2.0,
            continue_text,
            continue_ink,
        );
        tip_text(
            ui.ctx(),
            &continue_resp,
            if running_elsewhere {
                "Wait for the current turn to finish, or fork to branch now."
            } else {
                "Claim this thread on this device and continue in the same thread"
            },
        );
        if continue_enabled && continue_resp.clicked() {
            self.open_continue_modal();
        }

        let fork_resp = hand(ui, fork_btn, self.salt.with("thread_fork"));
        let fork_fill = if fork_resp.hovered() {
            t.wash_toward_neutral_fg(fork_plate, Theme::HOVER_WASH)
        } else {
            fork_plate
        };
        ui.painter()
            .rect_filled(fork_btn, Radius::Control.corner(), fork_fill);
        ui.painter()
            .galley(fork_btn.center() - fork_text.size() / 2.0, fork_text, fork_ink);
        tip_text(
            ui.ctx(),
            &fork_resp,
            "Begins a new thread on this device, whose agent starts from a record of this one",
        );
        if fork_resp.clicked() {
            self.fork(None);
        }
    }

    fn show_continue_modal(&mut self, ui: &mut Ui, t: &Theme, touch: bool) {
        if self.continue_modal.is_none() {
            return;
        }
        let ctx = ui.ctx();
        let screen = ctx.content_rect();
        let pad = Space::Lg.pts();
        let card_w = (screen.width() - 2.0 * EDGE).clamp(260.0, 480.0);
        let inner_w = (card_w - 2.0 * pad).max(180.0);
        let modal_layer =
            egui::LayerId::new(Order::Foreground, self.salt.with("thread_continue_modal"));
        let mut dismissed = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let mut claim: Option<(Harness, PathBuf)> = None;
        let running_elsewhere = self.running_elsewhere();
        let installed_harnesses: Vec<Harness> = Harness::ALL
            .into_iter()
            .filter(|h| self.installed(*h))
            .collect();

        egui::Area::new(self.salt.with("thread_continue_modal_dim"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                let alpha = if t.light() { 40 } else { 72 };
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(alpha));
                let on_sheet = ui
                    .ctx()
                    .pointer_interact_pos()
                    .is_some_and(|pos| ui.ctx().layer_id_at(pos) == Some(modal_layer));
                dismissed |= resp.clicked() && !on_sheet;
            });

        egui::Area::new(modal_layer.id)
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fade_in(false)
            .show(ctx, |ui| {
                let card_resp = plate_content_shadow(
                    ui,
                    t.neutral_bg_secondary(),
                    overlay_shadow(t),
                    Radius::Surface.corner(),
                    |ui| {
                        ui.set_width(card_w);
                        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                        with_pad_fit(ui, Space::Lg, |ui| {
                            ui.set_width(inner_w);
                            let title = GlyphonLabel::new_rich(
                                vec![("Continue here", true)],
                                t.neutral_fg(),
                            )
                            .font_size(PROMPT_SIZE)
                            .max_width(inner_w)
                            .build(ui.ctx());
                            let (title_rect, _) = ui
                                .allocate_exact_size(vec2(inner_w, title.size.y), Sense::hover());
                            title.paint(ui.painter(), title_rect.min);

                            ui.add_space(Space::Xxs.pts());
                            ui.add(
                                GlyphonLabel::new(
                                    "Choose a local folder on this device to claim and continue this thread in place.",
                                    t.neutral_fg_secondary(),
                                )
                                .font_size(TRACE_SIZE)
                                .max_width(inner_w),
                            );
                            ui.add_space(Space::Sm.pts());
                            paint_modal_hairline(ui, t, inner_w);
                            ui.add_space(Space::Sm.pts());

                            let Some(modal) = &mut self.continue_modal else { return };

                            if installed_harnesses.len() > 1 {
                                ui.add(
                                    GlyphonLabel::new("Agent", t.neutral_fg_secondary())
                                        .font_size(STAMP_SIZE)
                                        .max_width(inner_w),
                                );
                                ui.add_space(Space::Xxs.pts());
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing =
                                        vec2(Space::Xs.pts(), Space::Xs.pts());
                                    let pill_h = if touch { TOUCH_BUTTON_HEIGHT } else { 28.0 };
                                    for harness in &installed_harnesses {
                                        let sel = modal.harness == *harness;
                                        let (fill, ink) = if sel {
                                            (t.neutral_fg(), t.neutral_bg())
                                        } else {
                                            (t.neutral_bg_tertiary(), t.neutral_fg())
                                        };
                                        let g = ui.painter().layout_no_wrap(
                                            harness.title().into(),
                                            FontId::proportional(TRACE_SIZE),
                                            ink,
                                        );
                                        let size = vec2(g.size().x + 2.0 * Space::Sm.pts(), pill_h);
                                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                                        let resp = hand(
                                            ui,
                                            rect,
                                            self.salt.with(("continue_harness", harness.id())),
                                        );
                                        ui.painter().rect_filled(
                                            rect,
                                            Radius::Control.corner(),
                                            fill,
                                        );
                                        ui.painter().galley(
                                            rect.center() - g.size() / 2.0,
                                            g,
                                            ink,
                                        );
                                        if resp.clicked() {
                                            modal.harness = *harness;
                                        }
                                    }
                                });
                                ui.add_space(Space::Sm.pts());
                            }

                            ui.add(
                                GlyphonLabel::new("Folder", t.neutral_fg_secondary())
                                    .font_size(STAMP_SIZE)
                                    .max_width(inner_w),
                            );
                            ui.add_space(Space::Xxs.pts());
                            let folder_row_h = if touch { TOUCH_BUTTON_HEIGHT } else { 32.0 };
                            let (folder_row, _) = ui
                                .allocate_exact_size(vec2(inner_w, folder_row_h), Sense::hover());
                            let (pick_clicked, pick_left) = paint_modal_action_button(
                                ui,
                                t,
                                self.salt.with("continue_pick_folder"),
                                folder_row.right(),
                                folder_row.top(),
                                folder_row_h,
                                "Choose folder…",
                                false,
                                modal.picking.is_none(),
                                touch,
                            );
                            if pick_clicked {
                                #[cfg(any(target_os = "macos", target_os = "linux", windows))]
                                {
                                    let from = modal.dir.clone().or_else(|| self.prefs.dir.clone());
                                    let pick = move || {
                                        let mut dialog = rfd::FileDialog::new()
                                            .set_title("Folder to continue this thread in");
                                        if let Some(from) = from {
                                            dialog = dialog.set_directory(from);
                                        }
                                        dialog.pick_folder()
                                    };
                                    modal.picking = Some(spawn(&self.ctx, pick));
                                }
                            }
                            let path_text = modal
                                .dir
                                .as_ref()
                                .map(|d| d.display().to_string())
                                .unwrap_or_else(|| "No folder selected".to_string());
                            let path_ink = if modal.dir.is_some() {
                                t.neutral_fg()
                            } else {
                                t.neutral_fg_secondary()
                            };
                            let path_w = (pick_left - Space::Sm.pts() - folder_row.left()).max(40.0);
                            let path_label = GlyphonLabel::new(&path_text, path_ink)
                                .mono()
                                .font_size(TRACE_SIZE)
                                .max_width(path_w)
                                .text_overflow(TextOverflow::EndEllipsis)
                                .build(ui.ctx());
                            let path_y = folder_row.center().y - path_label.size.y / 2.0;
                            path_label.paint(ui.painter(), pos2(folder_row.left(), path_y));

                            ui.add_space(Space::Md.pts());
                            paint_modal_hairline(ui, t, inner_w);
                            ui.add_space(Space::Md.pts());

                            let action_h = if touch { TOUCH_BUTTON_HEIGHT } else { 30.0 };
                            let (row_rect, _) =
                                ui.allocate_exact_size(vec2(inner_w, action_h), Sense::hover());
                            let can_claim = modal.dir.is_some() && !running_elsewhere;
                            let (confirm_clicked, next_right) = paint_modal_action_button(
                                ui,
                                t,
                                self.salt.with("continue_confirm_btn"),
                                row_rect.right(),
                                row_rect.top(),
                                action_h,
                                "Continue here",
                                true,
                                can_claim,
                                touch,
                            );
                            if confirm_clicked {
                                if let Some(dir) = modal.dir.clone() {
                                    claim = Some((modal.harness, dir));
                                }
                            }
                            let (cancel_clicked, _) = paint_modal_action_button(
                                ui,
                                t,
                                self.salt.with("continue_cancel_btn"),
                                next_right - Space::Xs.pts(),
                                row_rect.top(),
                                action_h,
                                "Cancel",
                                false,
                                true,
                                touch,
                            );
                            dismissed |= cancel_clicked;
                        });
                    },
                );
                if t.high_contrast {
                    paint_plate_stroke(
                        ui,
                        card_resp.rect,
                        Radius::Surface.corner(),
                        t.neutral_bg_tertiary(),
                    );
                }
            });

        if let Some((harness, dir)) = claim {
            self.claim_here_in_place(harness, dir);
            ui.memory_mut(|m| m.request_focus(self.salt.with("thread_composer")));
        } else if dismissed {
            self.continue_modal = None;
            ui.memory_mut(|m| m.request_focus(self.salt.with("thread_composer")));
        }
    }

    fn show_artifact_modal(&mut self, ui: &mut Ui, t: &Theme, touch: bool) {
        if self.artifact_modal.is_none() {
            return;
        }
        let ctx = ui.ctx();
        let screen = ctx.content_rect();
        let pad = Space::Lg.pts();
        let card_w = (screen.width() - 2.0 * EDGE).clamp(260.0, 540.0);
        let inner_w = (card_w - 2.0 * pad).max(180.0);
        let modal_layer =
            egui::LayerId::new(Order::Foreground, self.salt.with("thread_import_artifacts"));
        let is_importing = matches!(
            self.artifact_modal,
            Some(ArtifactModal { state: ArtifactModalState::Importing(_) })
        );
        let mut close = false;
        let mut dismissed =
            !is_importing && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let mut import_list: Option<Vec<lb_thread::ArtifactCandidate>> = None;

        egui::Area::new(self.salt.with("thread_import_artifacts_dim"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                let alpha = if t.light() { 40 } else { 72 };
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(alpha));
                let on_sheet = ui
                    .ctx()
                    .pointer_interact_pos()
                    .is_some_and(|pos| ui.ctx().layer_id_at(pos) == Some(modal_layer));
                if !is_importing {
                    dismissed |= resp.clicked() && !on_sheet;
                }
            });

        egui::Area::new(modal_layer.id)
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fade_in(false)
            .show(ctx, |ui| {
                let card_resp = plate_content_shadow(
                    ui,
                    t.neutral_bg_secondary(),
                    overlay_shadow(t),
                    Radius::Surface.corner(),
                    |ui| {
                        ui.set_width(card_w);
                        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                        with_pad_fit(ui, Space::Lg, |ui| {
                            ui.set_width(inner_w);
                            let title = GlyphonLabel::new_rich(
                                vec![("Import artifacts", true)],
                                t.neutral_fg(),
                            )
                            .font_size(PROMPT_SIZE)
                            .max_width(inner_w)
                            .build(ui.ctx());
                            let (title_rect, _) = ui
                                .allocate_exact_size(vec2(inner_w, title.size.y), Sense::hover());
                            title.paint(ui.painter(), title_rect.min);

                            ui.add_space(Space::Xxs.pts());
                            ui.add(
                                GlyphonLabel::new(
                                    "Copy referenced local files into Lockbook so they open on every device.",
                                    t.neutral_fg_secondary(),
                                )
                                .font_size(TRACE_SIZE)
                                .max_width(inner_w),
                            );
                            ui.add_space(Space::Sm.pts());
                            paint_modal_hairline(ui, t, inner_w);
                            ui.add_space(Space::Sm.pts());

                            let Some(modal_state) = &mut self.artifact_modal else { return };
                            match &mut modal_state.state {
                                ArtifactModalState::Scanning(_) => {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = Space::Sm.pts();
                                        let (rect, _) = ui
                                            .allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                        spinner(ui, t, rect.center());
                                        ui.label(
                                            RichText::new("Scanning referenced local files…")
                                                .size(TRACE_SIZE)
                                                .color(t.neutral_fg_secondary()),
                                        );
                                    });
                                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                                }
                                ArtifactModalState::Importing(_) => {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = Space::Sm.pts();
                                        let (rect, _) = ui
                                            .allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                        spinner(ui, t, rect.center());
                                        ui.label(
                                            RichText::new("Importing selected artifacts…")
                                                .size(TRACE_SIZE)
                                                .color(t.neutral_fg_secondary()),
                                        );
                                    });
                                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                                }
                                ArtifactModalState::Ready { items, conflicts } => {
                                    if items.is_empty() {
                                        ui.label(
                                            RichText::new(
                                                "No local files are referenced in this thread.",
                                            )
                                            .size(TRACE_SIZE)
                                            .color(t.neutral_fg_secondary()),
                                        );
                                    } else {
                                        ScrollArea::vertical()
                                            .id_salt(self.salt.with("artifact_modal_scroll"))
                                            .max_height(screen.height() * 0.5)
                                            .show(ui, |ui| {
                                                ui.set_width(inner_w);
                                                for (idx, (candidate, checked)) in
                                                    items.iter_mut().enumerate()
                                                {
                                                    let too_large = candidate
                                                        .size_bytes
                                                        .is_some_and(|b| {
                                                            b > lb_thread::MAX_ARTIFACT_BYTES
                                                        });
                                                    let up_to_date = candidate.already_imported
                                                        && !candidate.updated_since_import;
                                                    let selectable = candidate.size_bytes.is_some()
                                                        && !too_large
                                                        && !up_to_date;
                                                    if !selectable {
                                                        *checked = false;
                                                    }
                                                    let has_conflict =
                                                        conflicts.contains(&candidate.local_path);
                                                    let display = candidate
                                                        .rel_path
                                                        .clone()
                                                        .unwrap_or_else(|| {
                                                            candidate
                                                                .local_path
                                                                .display()
                                                                .to_string()
                                                        });
                                                    let size_text = match candidate.size_bytes {
                                                        Some(bytes) if too_large => {
                                                            format!(
                                                                "{} (too large)",
                                                                format_byte_size(bytes)
                                                            )
                                                        }
                                                        Some(bytes) => format_byte_size(bytes),
                                                        None => "Missing".to_string(),
                                                    };
                                                    ui.push_id(idx, |ui| {
                                                        ui.horizontal_top(|ui| {
                                                            ui.spacing_mut().item_spacing.x =
                                                                Space::Sm.pts();
                                                            let mut visual_checked = if up_to_date {
                                                                true
                                                            } else {
                                                                *checked
                                                            };
                                                            ui.vertical(|ui| {
                                                                let cb_id = self
                                                                    .salt
                                                                    .with(("artifact_cb", idx));
                                                                let hit =
                                                                    if touch { 24.0 } else { 20.0 };
                                                                let prev = visual_checked;
                                                                show_animated_checkbox(
                                                                    ui,
                                                                    cb_id,
                                                                    &mut visual_checked,
                                                                    selectable,
                                                                    15.0,
                                                                    hit,
                                                                );
                                                                if selectable
                                                                    && visual_checked != prev
                                                                {
                                                                    *checked = visual_checked;
                                                                }
                                                            });
                                                            ui.vertical(|ui| {
                                                                    ui.spacing_mut()
                                                                        .item_spacing
                                                                        .y = 2.0;
                                                                    let name_ink = if selectable {
                                                                        t.neutral_fg()
                                                                    } else {
                                                                        t.neutral_fg_secondary()
                                                                    };
                                                                    let name_w = (inner_w - 30.0)
                                                                        .max(80.0);
                                                                    ui.add(
                                                                        GlyphonLabel::new(
                                                                            &display,
                                                                            name_ink,
                                                                        )
                                                                        .font_size(TRACE_SIZE)
                                                                        .max_width(name_w)
                                                                        .text_overflow(
                                                                            TextOverflow::EndEllipsis,
                                                                        ),
                                                                    );
                                                                    ui.horizontal_wrapped(|ui| {
                                                                        ui.spacing_mut()
                                                                            .item_spacing =
                                                                            vec2(
                                                                                Space::Xs.pts(),
                                                                                2.0,
                                                                            );
                                                                        ui.label(
                                                                            RichText::new(
                                                                                &size_text,
                                                                            )
                                                                            .size(STAMP_SIZE)
                                                                            .color(
                                                                                t.neutral_fg_secondary(
                                                                                ),
                                                                            ),
                                                                        );
                                                                        let tint_amount =
                                                                            if t.light() {
                                                                                0.12
                                                                            } else {
                                                                                0.18
                                                                            };
                                                                        if candidate.is_embed {
                                                                            let ink = t.accent();
                                                                            let fill = t
                                                                                .neutral_bg_secondary()
                                                                                .lerp_to_gamma(
                                                                                    ink,
                                                                                    tint_amount,
                                                                                );
                                                                            artifact_badge(
                                                                                ui, t, "Embed",
                                                                                ink, fill,
                                                                            );
                                                                        }
                                                                        if has_conflict {
                                                                            let ink = t.danger();
                                                                            let fill = t
                                                                                .neutral_bg_secondary()
                                                                                .lerp_to_gamma(
                                                                                    ink,
                                                                                    tint_amount,
                                                                                );
                                                                            artifact_badge(
                                                                                ui,
                                                                                t,
                                                                                "Conflict (creates copy)",
                                                                                ink,
                                                                                fill,
                                                                            );
                                                                        } else if candidate
                                                                            .updated_since_import
                                                                        {
                                                                            let ink = t
                                                                                .fg()
                                                                                .get_color(
                                                                                    Palette::Yellow,
                                                                                );
                                                                            let fill = t
                                                                                .neutral_bg_secondary()
                                                                                .lerp_to_gamma(
                                                                                    ink,
                                                                                    tint_amount,
                                                                                );
                                                                            artifact_badge(
                                                                                ui, t, "Updated",
                                                                                ink, fill,
                                                                            );
                                                                        } else if candidate
                                                                            .already_imported
                                                                        {
                                                                            artifact_badge(
                                                                                ui,
                                                                                t,
                                                                                "Already imported",
                                                                                t.neutral_fg_secondary(),
                                                                                t.neutral_bg_tertiary(),
                                                                            );
                                                                        }
                                                                        if candidate.is_git_tracked
                                                                        {
                                                                            artifact_badge(
                                                                                ui,
                                                                                t,
                                                                                "Tracked",
                                                                                t.neutral_fg_secondary(),
                                                                                t.neutral_bg_tertiary(),
                                                                            );
                                                                        }
                                                                    });
                                                                });
                                                            },
                                                        );
                                                    });
                                                    ui.add_space(Space::Xs.pts());
                                                }
                                            });
                                    }
                                }
                            }

                            ui.add_space(Space::Sm.pts());
                            paint_modal_hairline(ui, t, inner_w);
                            ui.add_space(Space::Md.pts());

                            let (selected_count, busy) = match &self.artifact_modal {
                                Some(ArtifactModal {
                                    state: ArtifactModalState::Ready { items, .. },
                                }) => (items.iter().filter(|(_, checked)| *checked).count(), false),
                                _ => (0, true),
                            };
                            let action_h = if touch { TOUCH_BUTTON_HEIGHT } else { 30.0 };
                            let (footer_rect, _) = ui
                                .allocate_exact_size(vec2(inner_w, action_h), Sense::hover());
                            if !busy {
                                let count_label = GlyphonLabel::new(
                                    &format!("{selected_count} selected"),
                                    t.neutral_fg_secondary(),
                                )
                                .font_size(STAMP_SIZE)
                                .build(ui.ctx());
                                let count_y = footer_rect.center().y - count_label.size.y / 2.0;
                                count_label.paint(ui.painter(), pos2(footer_rect.left(), count_y));
                            }
                            let (import_clicked, next_right) = paint_modal_action_button(
                                ui,
                                t,
                                self.salt.with("artifact_modal_import"),
                                footer_rect.right(),
                                footer_rect.top(),
                                action_h,
                                "Import selected",
                                true,
                                selected_count > 0 && !busy,
                                touch,
                            );
                            if import_clicked {
                                if let Some(ArtifactModal {
                                    state: ArtifactModalState::Ready { items, .. },
                                }) = &self.artifact_modal
                                {
                                    import_list = Some(
                                        items
                                            .iter()
                                            .filter(|(_, checked)| *checked)
                                            .map(|(c, _)| c.clone())
                                            .collect(),
                                    );
                                }
                            }
                            let (cancel_clicked, _) = paint_modal_action_button(
                                ui,
                                t,
                                self.salt.with("artifact_modal_cancel"),
                                next_right - Space::Xs.pts(),
                                footer_rect.top(),
                                action_h,
                                "Cancel",
                                false,
                                !busy,
                                touch,
                            );
                            if cancel_clicked {
                                close = true;
                            }
                        });
                    },
                );
                if t.high_contrast {
                    paint_plate_stroke(
                        ui,
                        card_resp.rect,
                        Radius::Surface.corner(),
                        t.neutral_bg_tertiary(),
                    );
                }
            });

        if let Some(selected) = import_list {
            self.start_artifact_import(selected);
        } else if close || (dismissed && !is_importing) {
            self.artifact_modal = None;
            ui.memory_mut(|m| m.request_focus(self.salt.with("thread_composer")));
        }
    }
}

fn paint_modal_hairline(ui: &mut Ui, t: &Theme, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, STROKE_HAIRLINE), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary()),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_modal_action_button(
    ui: &Ui, t: &Theme, id: Id, right: f32, top: f32, height: f32, label: &str, primary: bool,
    enabled: bool, touch: bool,
) -> (bool, f32) {
    let (plate, ink) = match (primary, enabled) {
        (true, true) => (t.neutral_fg(), t.neutral_bg()),
        (true, false) => (t.neutral_bg_tertiary(), t.neutral_fg_secondary()),
        (false, true) => (t.neutral_bg_tertiary(), t.neutral_fg()),
        (false, false) => (t.neutral_bg_tertiary(), t.neutral_fg_secondary()),
    };
    let said = ui
        .painter()
        .layout_no_wrap(label.into(), FontId::proportional(TRACE_SIZE), ink);
    let pad_x = if touch { Space::Lg.pts() } else { Space::Md.pts() };
    let size = vec2(said.size().x + 2.0 * pad_x, height);
    let button = Rect::from_min_size(pos2(right - size.x, top), size);
    let resp = if enabled {
        hand(ui, button, id)
    } else {
        ui.interact(button, id, Sense::hover())
    };
    let fill = if enabled && resp.hovered() && !primary {
        t.wash_toward_neutral_fg(plate, Theme::HOVER_WASH)
    } else {
        plate
    };
    ui.painter()
        .rect_filled(button, Radius::Control.corner(), fill);
    ui.painter()
        .galley(button.center() - said.size() / 2.0, said, ink);
    (enabled && resp.clicked(), button.left())
}

fn artifact_badge(ui: &mut Ui, t: &Theme, label: &str, ink: Color32, fill: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.into(), FontId::proportional(STAMP_SIZE), ink);
    let pad = vec2(Space::Xs.pts(), 2.0);
    let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::hover());
    let radius = Radius::Sm.corner();
    ui.painter().rect_filled(rect, radius, fill);
    if t.high_contrast {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(STROKE_HAIRLINE, ink.gamma_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
    }
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, ink);
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{} KB", bytes.div_ceil(KIB))
    } else {
        format!("{bytes} B")
    }
}

fn paint_session_divider(
    ui: &mut Ui, t: &Theme, id: Id, lay: &Lay, top: f32, label: &str,
) -> f32 {
    let text = GlyphonLabel::new(label, t.neutral_fg_secondary())
        .font_size(STAMP_SIZE)
        .build(ui.ctx());
    let h = text.size.y.max(18.0);
    let rect = Rect::from_min_size(pos2(lay.left, top), vec2(lay.width, h));
    let _ = ui.interact(rect, id, Sense::hover());
    let mid_y = rect.center().y;
    let gap = Space::Sm.pts();
    let label_left = (rect.center().x - text.size.x / 2.0).max(rect.left());
    let label_right = (label_left + text.size.x).min(rect.right());
    let stroke = Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary());
    if label_left - gap > rect.left() {
        ui.painter()
            .hline(rect.left()..=(label_left - gap), mid_y, stroke);
    }
    if label_right + gap < rect.right() {
        ui.painter()
            .hline((label_right + gap)..=rect.right(), mid_y, stroke);
    }
    let text_h = text.size.y;
    text.paint(ui.painter(), pos2(label_left, mid_y - text_h / 2.0));
    rect.bottom()
}

fn toolbar_label(ui: &Ui, text: &str, color: Color32, rect: Rect, right_aligned: bool) {
    let label =
        ui.painter()
            .layout_no_wrap(text.into(), FontId::proportional(COMPOSER_TEXT_SIZE), color);
    let x = if right_aligned { rect.right() - label.size().x } else { rect.left() };
    let y = rect.center().y - label.size().y / 2.0;
    ui.painter().galley(pos2(x, y), label, color);
}

fn harness_logo_texture(ui: &Ui, t: &Theme, agent: Agent) -> Option<(egui::TextureId, Color32)> {
    let (name, svg, tinted): (&str, &[u8], bool) = match agent {
        Agent::Runs(Harness::ClaudeCode) => (
            "claude",
            include_bytes!("../../../../../../public-site/static/android/brands/claude-code.svg"),
            false,
        ),
        // The OpenAI mark is monochrome black, so tint it with the theme foreground.
        Agent::Runs(Harness::Codex) => (
            "openai",
            include_bytes!("../../../../../../public-site/static/android/brands/openai.svg"),
            true,
        ),
        Agent::Runs(Harness::Antigravity) => (
            "antigravity",
            include_bytes!("../../../../../../public-site/static/android/brands/antigravity.svg"),
            false,
        ),
        Agent::Lockbook => {
            ("lockbook", include_bytes!("../../../../../../docs/graphics/logo.svg"), false)
        }
    };
    let id = Id::unique(("thread_harness_logo", name));
    let texture = ui
        .ctx()
        .data_mut(|data| data.get_temp::<egui::TextureHandle>(id));
    let texture = texture.or_else(|| {
        let tree = resvg::usvg::Tree::from_data(svg, &Default::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(64, 64)?;
        let scale = 64.0 / tree.size().width().max(tree.size().height());
        let transform = resvg::usvg::Transform::from_translate(
            (64.0 - tree.size().width() * scale) / 2.0,
            (64.0 - tree.size().height() * scale) / 2.0,
        )
        .pre_scale(scale, scale);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let pixels = pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| {
                if tinted {
                    Color32::from_white_alpha(pixel[3])
                } else {
                    Color32::from_rgba_premultiplied(pixel[0], pixel[1], pixel[2], pixel[3])
                }
            })
            .collect();
        let texture = ui.ctx().load_texture(
            name,
            egui::ColorImage::new([64, 64], pixels),
            Default::default(),
        );
        ui.ctx()
            .data_mut(|data| data.insert_temp(id, texture.clone()));
        Some(texture)
    })?;
    let tint = if tinted { t.neutral_fg() } else { Color32::WHITE };
    Some((texture.id(), tint))
}

fn paint_harness_logo(ui: &Ui, t: &Theme, rect: Rect, agent: Agent) {
    if let Some((texture, tint)) = harness_logo_texture(ui, t, agent) {
        ui.painter()
            .image(texture, rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), tint);
    }
}

fn composer_fill(t: &Theme) -> Color32 {
    let base = t.neutral_bg_secondary();
    if t.light() { base } else { t.wash_toward_neutral_fg(base, 0.055) }
}

fn message_fill(t: &Theme) -> Color32 {
    // Keep user bubbles neutral so accent-tinted text selection highlights stay
    // unmistakably legible in both Light and Dark modes.
    if t.light() {
        t.neutral_bg_secondary()
            .lerp_to_gamma(t.neutral_fg(), 0.025)
    } else {
        t.wash_toward_neutral_fg(t.neutral_bg_secondary(), 0.05)
    }
}

fn hand(ui: &Ui, rect: Rect, id: Id) -> Response {
    ui.interact(rect, id, sense_click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[allow(clippy::too_many_arguments)]
fn copy_message(
    ui: &Ui, t: &Theme, id: Id, button: Rect, message: Rect, text: &str, tooltip: &str, touch: bool,
) {
    use crate::style::button::COPY_FEEDBACK_SECS;

    let now = ui.input(|i| i.time);
    let copied = ui
        .ctx()
        .data(|data| data.get_temp::<f64>(id))
        .is_some_and(|until| now < until);
    if !touch && !copied && !ui.rect_contains_pointer(message.union(button)) {
        return;
    }
    let resp = hand(ui, button, id);
    let ink = if resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
    let glyph = if copied { phosphor::CHECK } else { phosphor::COPY };
    let glyph = ui.painter().layout_no_wrap(
        glyph.into(),
        phosphor_font_id(if touch { 16.0 } else { 14.0 }),
        ink,
    );
    let x = if touch { button.center().x - glyph.size().x / 2.0 } else { button.left() };
    ui.painter()
        .galley(pos2(x, button.center().y - glyph.size().y / 2.0), glyph, ink);
    tip_text(ui.ctx(), &resp, if copied { "Copied" } else { tooltip });
    if resp.clicked() {
        ui.ctx().copy_text(text.to_owned());
        ui.ctx()
            .data_mut(|data| data.insert_temp(id, now + COPY_FEEDBACK_SECS));
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(COPY_FEEDBACK_SECS));
    }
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
    touch: bool,
    now: i64,
    salt: Id,
    agent: Agent,
    show_sender: bool,
    queued: bool,
    next_up: bool,
    editable: bool,
    forkable: bool,
    asked: &'a Cell<Option<Ask>>,
}

#[derive(Clone, Copy)]
enum Click {
    Fold,
    All,
}

fn blocky(text: &str) -> bool {
    let led = |line: &str| line.trim_start().starts_with('|');
    text.contains("```") || text.contains("![") || text.lines().any(led)
}

#[derive(Clone, Copy)]
enum Ask {
    SendNow,
    Unsend(Uuid),
    Edit(Uuid),
    Fork(Uuid, bool),
}

impl Turn<'_> {
    /// Renders read-only Markdown prose (`MdEdit`) at full readable foreground contrast
    /// across the message column. Used for both intermediate `Step::Said` responses and final answers.
    fn markdown_prose(
        &self, ui: &mut Ui, reader: &mut MdEdit, id: Id, text: &str, top: f32,
    ) -> Rect {
        if reader.renderer.buffer.current.text != text {
            let selection = reader.renderer.buffer.current.selection;
            let grown = text.starts_with(reader.renderer.buffer.current.text.as_str());
            reader.set_text(text);
            if grown {
                reader.renderer.buffer.current.selection = selection;
            }
        }
        let focused = ui.memory(|m| m.has_focus(id));
        let idle =
            reader.in_progress_selection.is_none() && reader.event.internal_events.is_empty();
        if !focused && idle {
            let (_, end) = reader.renderer.buffer.current.selection;
            reader.renderer.buffer.current.selection = (end, end);
        }
        let height = reader.measure_height(self.lay.width);
        let rect = Rect::from_min_size(pos2(self.lay.left, top), vec2(self.lay.width, height));
        if focused || ui.is_rect_visible(rect) {
            let _ = reader.handle_input(ui.ctx(), id);
            ui.push_id(id, |ui| reader.show(ui, rect, id));
        }
        rect
    }

    /// Draws the turn from `top` down and returns where it ends.
    fn show(
        &self, ui: &mut Ui, row: &mut Row, top: f32, areas: &mut Vec<TextBufferArea>,
        edit: Option<&mut InlineEdit>,
    ) -> f32 {
        let (t, lay) = (self.t, self.lay);
        let view = &row.view;
        let dim = t.neutral_fg_secondary();
        let running = self.state == State::Running;
        let mut y = top;

        y = match view.from_task {
            true => self.notice(ui, view, y),
            false => self.message(ui, view, &mut row.prompt, y, edit),
        };
        if matches!(self.state, State::Sent | State::Sending) {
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
        // Only actual reasoning, tool calls, and session notes belong inside the collapsible work trace;
        // intermediate `Step::Said` assistant messages render as full Markdown prose.
        let has_work = view
            .steps
            .iter()
            .any(|step| !matches!(step, Step::Said(_)))
            || thought.is_some();

        let took = |until: i64| match until - view.started {
            ms if ms < 1000 && view.ended.is_some() => "under 1s".to_string(),
            ms => duration(ms),
        };
        let label = match (self.state, &view.ended) {
            (State::Running | State::Sent | State::Sending, _) => {
                format!("Working for {}", took(self.now))
            }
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
            if hand(ui, header_rect, self.salt.with("fold")).clicked() {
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
            let trace_prose = |ui: &mut Ui, text: &str, y: &mut f32| {
                let label = GlyphonLabel::new(text, dim)
                    .font_size(TRACE_SIZE)
                    .max_width(width)
                    .build(ui.ctx());
                let height = label.size.y;
                label.paint(ui.painter(), pos2(left, *y));
                *y += height + Space::Sm.pts();
            };
            let mut toggled = None;
            let mut idx = 0;
            while idx < view.steps.len() {
                // Collapse runs of ≥2 consecutive settled tool calls into a single quiet,
                // expandable summary line (keeping running, failed, pictured, and active
                // background tool calls visible).
                if is_settled_tool(&view.steps[idx], running).is_some() {
                    let start = idx;
                    let mut group_tools: Vec<&Tool> = Vec::new();
                    while idx < view.steps.len() {
                        if let Some(tool) = is_settled_tool(&view.steps[idx], running) {
                            group_tools.push(tool);
                            idx += 1;
                        } else {
                            break;
                        }
                    }
                    if group_tools.len() >= 2 {
                        let group_key = format!("group:{}", group_tools[0].id);
                        let expanded = row.opened.contains(&group_key);
                        let summary = tool_group_summary(&group_tools);
                        let label = GlyphonLabel::new(&summary, dim)
                            .font_size(TRACE_SIZE)
                            .max_width(width)
                            .text_overflow(TextOverflow::EndEllipsis)
                            .build(ui.ctx());
                        let row_h = label.size.y.max(if self.touch { 32.0 } else { 0.0 });
                        let line_rect = Rect::from_min_size(pos2(left, y), vec2(width, row_h));
                        let resp = hand(ui, line_rect, self.salt.with(("tool_group", &group_key)));
                        let glyph =
                            if expanded { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
                        let caret =
                            ui.painter()
                                .layout_no_wrap(glyph.into(), phosphor_font_id(9.0), dim);
                        let caret_at =
                            pos2(left - INDENT + 4.0, line_rect.center().y - caret.size().y / 2.0);
                        ui.painter().galley(caret_at, caret, dim);
                        let label_y = line_rect.center().y - label.size.y / 2.0;
                        label.paint(ui.painter(), pos2(left, label_y));
                        if resp.clicked() {
                            toggled = Some(group_key);
                        }
                        y += row_h + Space::Sm.pts();
                        if expanded {
                            const CHILD_INDENT: f32 = 14.0;
                            let child_left = left + CHILD_INDENT;
                            let child_width = (width - CHILD_INDENT).max(40.0);
                            for tool in group_tools {
                                let whole = || format!("{}:all", tool.id);
                                let opened = row.opened.contains(&tool.id);
                                let all = opened && row.opened.contains(&whole());
                                let (height, click) = self.tool(
                                    ui,
                                    tool,
                                    pos2(child_left, y),
                                    child_width,
                                    opened,
                                    all,
                                );
                                y += height + Space::Sm.pts();
                                toggled = match click {
                                    Some(Click::Fold) => Some(tool.id.clone()),
                                    Some(Click::All) => Some(whole()),
                                    None => toggled,
                                };
                            }
                        }
                        continue;
                    }
                    idx = start;
                }
                match &view.steps[idx] {
                    Step::Thought(text) | Step::Note(text) => trace_prose(ui, text, &mut y),
                    Step::Said(text) => {
                        if !text.trim().is_empty() {
                            if let Some(reader) = row.said.get_mut(&idx) {
                                let rect = self.markdown_prose(
                                    ui,
                                    reader,
                                    self.salt.with(("said", idx)),
                                    text,
                                    y,
                                );
                                y = rect.bottom() + Space::Md.pts();
                            }
                        }
                    }
                    Step::Tool(tool) => {
                        let whole = || format!("{}:all", tool.id);
                        let opened = row.opened.contains(&tool.id);
                        let all = opened && row.opened.contains(&whole());
                        let (height, click) =
                            self.tool(ui, tool, pos2(left, y), width, opened, all);
                        y += height + Space::Sm.pts();
                        if let Some(shots) = row.shots.get_mut(&tool.id) {
                            let shown: Vec<String> = tool
                                .pictures
                                .iter()
                                .map(|path| format!("![]({path})"))
                                .collect();
                            let shown = shown.join("\n\n");
                            let height = shots.height(&shown, width);
                            let at = pos2(left, y);
                            if ui.is_rect_visible(Rect::from_min_size(at, vec2(width, height))) {
                                let salt = self.salt.with(("shots", &tool.id));
                                let (text, _) = shots.paint_at(ui, salt, &shown, at, width);
                                areas.extend(text);
                            }
                            y += height + Space::Sm.pts();
                        }
                        toggled = match click {
                            Some(Click::Fold) => Some(tool.id.clone()),
                            Some(Click::All) => Some(whole()),
                            None => toggled,
                        };
                    }
                }
                idx += 1;
            }
            if let Some(id) = toggled {
                if !row.opened.remove(&id) {
                    row.opened.insert(id);
                }
            }
            if let Some(remark) = remark {
                if let Some(reader) = &mut row.remark {
                    let rect =
                        self.markdown_prose(ui, reader, self.salt.with("remark"), remark, y);
                    y = rect.bottom() + Space::Sm.pts();
                }
            }
            if let Some(thought) = thought {
                trace_prose(ui, thought.text.trim(), &mut y);
            }
            row.trace =
                Rect::from_min_max(pos2(lay.left, trace_top), pos2(lay.left + lay.width, y));
        } else {
            // Even when reasoning & tool calls are folded, keep intermediate assistant `Step::Said`
            // responses visible as real Markdown prose (never hidden or demoted into a muted trace).
            for (idx, step) in view.steps.iter().enumerate() {
                if let Step::Said(text) = step {
                    if !text.trim().is_empty() {
                        if let Some(reader) = row.said.get_mut(&idx) {
                            let rect = self.markdown_prose(
                                ui,
                                reader,
                                self.salt.with(("said", idx)),
                                text,
                                y,
                            );
                            y = rect.bottom() + Space::Sm.pts();
                        }
                    }
                }
            }
            if let Some(remark) = remark {
                if let Some(reader) = &mut row.remark {
                    let rect =
                        self.markdown_prose(ui, reader, self.salt.with("remark"), remark, y);
                    y = rect.bottom() + Space::Sm.pts();
                }
            }
        }

        // the answer, in the place it keeps once the work above it folds
        let answer = match live.filter(|writing| !writing.thinking) {
            Some(writing) => writing.text.as_str(),
            None => view.answer.as_str(),
        };
        if !answer.trim().is_empty() {
            let rect = self.markdown_prose(
                ui,
                &mut row.answer,
                self.salt.with("answer"),
                answer,
                y,
            );
            y = rect.bottom();
            if view.ended.is_some() {
                let action_size = if self.touch { TOUCH_ACTION_SIZE } else { MESSAGE_ACTION_SIZE };
                let copy = Rect::from_min_size(
                    pos2(rect.left(), y + MESSAGE_ACTION_GAP),
                    egui::Vec2::splat(action_size),
                );
                let fork = copy.translate(vec2(action_size, 0.0));
                let hover = rect.union(fork);
                copy_message(
                    ui,
                    t,
                    self.salt.with("copy_answer"),
                    copy,
                    hover,
                    answer,
                    "Copy the answer",
                    self.touch,
                );
                if self.forkable && (self.touch || ui.rect_contains_pointer(hover)) {
                    self.message_action(
                        ui,
                        fork,
                        phosphor::FLOW_ARROW,
                        "Fork through this reply",
                        Ask::Fork(view.id, true),
                    );
                }
                y = copy.bottom();
            }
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

    fn message_action(&self, ui: &Ui, button: Rect, icon: &'static str, tip: &str, ask: Ask) {
        let resp = hand(ui, button, self.salt.with(tip));
        let ink = if resp.hovered() { self.t.neutral_fg() } else { self.t.neutral_fg_secondary() };
        let glyph = ui.painter().layout_no_wrap(
            icon.into(),
            phosphor_font_id(if self.touch { 16.0 } else { 14.0 }),
            ink,
        );
        let x = if self.touch { button.center().x - glyph.size().x / 2.0 } else { button.left() };
        ui.painter()
            .galley(pos2(x, button.center().y - glyph.size().y / 2.0), glyph, ink);
        tip_text(ui.ctx(), &resp, tip);
        if resp.clicked() {
            self.asked.set(Some(ask));
        }
    }

    fn message(
        &self, ui: &mut Ui, view: &TurnView, prompt: &mut PromptBox, top: f32,
        edit: Option<&mut InlineEdit>,
    ) -> f32 {
        let (t, lay) = (self.t, self.lay);
        let (ink, dim) = (t.neutral_fg(), t.neutral_fg_secondary());
        let mut y = top;

        let right = lay.left + lay.width;
        let max_width = lay.width * 0.6;
        if self.show_sender {
            let name = GlyphonLabel::new_rich(vec![(view.by.as_str(), true)], ink)
                .font_size(TRACE_SIZE)
                .max_width(max_width)
                .text_overflow(TextOverflow::EndEllipsis)
                .build(ui.ctx());
            let at = pos2(right - name.size.x, y);
            y += name.size.y + Space::Xs.pts();
            name.paint(ui.painter(), at);
        }

        let inner = (max_width - 2.0 * PLATE_PAD.x).max(40.0);
        if let Some(edit) = edit {
            return self.edit_bubble(ui, edit, pos2(lay.left, y), lay.width);
        }

        // Size the bubble plate to the exact width the markdown editor itself wraps at,
        // and draw it via readonly MdEdit so user messages are selectable with clear contrast.
        let id = self.salt.with("prompt");
        prompt.edit.renderer.dark_mode = ui.style().visuals.dark_mode;
        prompt.edit.renderer.code_block_fill = Some(t.neutral_bg());
        prompt.sync_text(&view.prompt);
        let focused = ui.memory(|m| m.has_focus(id));
        let idle = prompt.edit.in_progress_selection.is_none()
            && prompt.edit.event.internal_events.is_empty();
        if !focused && idle {
            let (_, end) = prompt.edit.renderer.buffer.current.selection;
            prompt.edit.renderer.buffer.current.selection = (end, end);
        }
        let text_w = if blocky(&view.prompt) {
            inner
        } else {
            prompt.fit_width(&view.prompt, inner).clamp(16.0, inner)
        };
        let text_h = prompt.height(&view.prompt, text_w).max(PROMPT_SIZE);

        let action_size = if self.touch { TOUCH_ACTION_SIZE } else { MESSAGE_ACTION_SIZE };
        let action_width = action_size * (1 + usize::from(self.editable)) as f32;
        let plate_size = vec2(
            (text_w + 2.0 * PLATE_PAD.x)
                .max(action_width)
                .min(max_width),
            text_h + 2.0 * PLATE_PAD.y,
        );
        let plate = Rect::from_min_size(pos2(right - plate_size.x, y), plate_size);
        let hit = ui.interact(plate, self.salt.with("message"), Sense::hover());
        if t.high_contrast {
            paint_plate(ui, plate, Radius::Surface.corner(), message_fill(t), t.neutral_bg_tertiary());
        } else {
            ui.painter()
                .rect_filled(plate, Radius::Surface.corner(), message_fill(t));
        }
        let content_rect = Rect::from_min_size(plate.min + PLATE_PAD, vec2(text_w, text_h));
        if focused || ui.is_rect_visible(plate) {
            let _ = prompt.edit.handle_input(ui.ctx(), id);
            ui.push_id(id, |ui| prompt.edit.show(ui, content_rect, id));
        }
        self.card(ui, &hit, plate, view);
        y = plate.bottom();

        let untouched = view.steps.is_empty() && view.answer.is_empty();
        let status = match (self.state, view.delivered) {
            (State::Sent, _) if self.queued => Some("Queued"),
            (State::Ended(Outcome::Failed | Outcome::Stopped | Outcome::Lost), None)
                if untouched =>
            {
                Some("Not delivered")
            }
            _ => None,
        };
        let copy = Rect::from_min_size(
            pos2(plate.left().round(), (y + MESSAGE_ACTION_GAP).round()),
            egui::Vec2::splat(action_size),
        );
        let pencil = copy.translate(vec2(action_size, 0.0));
        let actions = Rect::from_min_size(copy.min, vec2(action_width, action_size));
        let mut hover = plate.union(actions);
        let mut footer_bottom = copy.bottom();
        if let Some(status) = status {
            let label = GlyphonLabel::new(status, dim)
                .font_size(STAMP_SIZE)
                .build(ui.ctx());
            let height = label.size.y;
            let asks = [
                (
                    self.next_up,
                    "Send now",
                    "Stop what's underway and go on from this message",
                    Ask::SendNow,
                ),
                (true, "Remove", "Take this message back", Ask::Unsend(view.id)),
            ];
            let held = self.queued && self.agent != Agent::Runs(Harness::Codex);
            let actions_width: f32 = asks
                .iter()
                .filter(|(show, ..)| held && *show)
                .map(|(_, text, _, _)| {
                    GlyphonLabel::new(&format!(" · {text}"), dim)
                        .font_size(STAMP_SIZE)
                        .build(ui.ctx())
                        .size
                        .x
                })
                .sum();
            let status_width = label.size.x + actions_width;
            let beside = actions.right() + Space::Xs.pts();
            let (left, footer_y) = if beside + status_width <= right {
                (beside, copy.center().y - height / 2.0)
            } else {
                (plate.left().min((right - status_width).max(lay.left)), copy.bottom())
            };
            let status_rect = Rect::from_min_size(pos2(left, footer_y), vec2(status_width, height));
            hover = hover.union(status_rect);
            footer_bottom = footer_bottom.max(status_rect.bottom());
            let mut x = left + label.size.x;
            label.paint(ui.painter(), pos2(left, footer_y));
            for (at, (_, text, tip, ask)) in asks
                .into_iter()
                .enumerate()
                .filter(|(_, (show, ..))| held && *show)
            {
                let dot = GlyphonLabel::new(" · ", dim)
                    .font_size(STAMP_SIZE)
                    .build(ui.ctx());
                let dot_wide = dot.size.x;
                dot.paint(ui.painter(), pos2(x, footer_y));
                x += dot_wide;
                let measure = GlyphonLabel::new(text, dim)
                    .font_size(STAMP_SIZE)
                    .build(ui.ctx());
                let rect = Rect::from_min_size(pos2(x, footer_y), measure.size);
                let resp = hand(ui, rect, self.salt.with(("ask", at)));
                let ink = if resp.hovered() { t.neutral_fg() } else { t.accent() };
                GlyphonLabel::new(text, ink)
                    .font_size(STAMP_SIZE)
                    .build(ui.ctx())
                    .paint(ui.painter(), rect.min);
                tip_text(ui.ctx(), &resp, tip);
                if resp.clicked() {
                    self.asked.set(Some(ask));
                }
                x = rect.right();
            }
        }
        if (self.touch || ui.rect_contains_pointer(hover)) && self.editable {
            self.message_action(
                ui,
                pencil,
                phosphor::PENCIL,
                "Edit this message",
                Ask::Edit(view.id),
            );
        }
        copy_message(
            ui,
            t,
            self.salt.with("copy_prompt"),
            copy,
            hover,
            &view.prompt,
            "Copy the message",
            self.touch,
        );
        footer_bottom + Space::Sm.pts()
    }

    fn edit_bubble(&self, ui: &mut Ui, edit: &mut InlineEdit, origin: Pos2, width: f32) -> f32 {
        let inner = width - 2.0 * PLATE_PAD.x;
        let height = (edit.field.measure_height(inner) + TEXT_DESCENDER_PAD)
            .clamp(edit.field.row_height() + TEXT_DESCENDER_PAD, BOX_TEXT_MAX);
        edit.rect = Rect::from_min_size(origin + PLATE_PAD, vec2(inner, height));
        let plate = Rect::from_min_size(origin, vec2(width, height + 2.0 * PLATE_PAD.y));
        ui.painter().rect(
            plate,
            Radius::Surface.corner(),
            composer_fill(self.t),
            Stroke::new(1.0, self.t.accent()),
            egui::StrokeKind::Inside,
        );
        let editor = self.salt.with("edit_prompt");
        edit.field.renderer.code_block_fill = Some(self.t.neutral_bg());
        edit.field.show(ui, edit.rect, editor);
        edit.field.show_completions(ui);

        plate.bottom() + Space::Sm.pts()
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
    fn tool(
        &self, ui: &mut Ui, tool: &Tool, at: Pos2, width: f32, opened: bool, all: bool,
    ) -> (f32, Option<Click>) {
        let t = self.t;
        let dim = t.neutral_fg_secondary();
        // a call the turn never finished isn't still going once the turn isn't
        let in_flight = self.state == State::Running && !tool.done && !tool.failed;
        let verb = if self.state == State::Running { tool.verb() } else { tool.verb_after() };
        let verb_ink = if tool.failed {
            t.danger()
        } else if in_flight {
            t.neutral_fg()
        } else if t.light() {
            t.neutral_fg().lerp_to_gamma(dim, 0.35)
        } else {
            dim
        };
        let verb = GlyphonLabel::new_rich(vec![(verb.as_str(), true)], verb_ink)
            .font_size(TRACE_SIZE)
            .build(ui.ctx());
        let height = verb.size.y;
        let verb_w = verb.size.x;
        let mut x = at.x;
        if in_flight {
            let phase = (ui.input(|i| i.time) * 3.2).sin() as f32 * 0.5 + 0.5;
            let alpha = 0.45 + 0.55 * phase;
            let dot_center = pos2(x + 3.5, at.y + height * 0.5);
            ui.painter()
                .circle_filled(dot_center, 3.0, t.accent().gamma_multiply(alpha));
            ui.ctx().request_repaint_after(Duration::from_millis(50));
            x += 11.0;
        }
        verb.paint(ui.painter(), pos2(x, at.y));
        x += verb_w + Space::Xs.pts();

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
        if !tool.has_more() {
            return (height, None);
        }
        let line = Rect::from_min_size(at, vec2(width, height));
        let resp = hand(ui, line, self.salt.with(("tool", &tool.id)));
        let glyph = if opened { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
        let caret = ui
            .painter()
            .layout_no_wrap(glyph.into(), phosphor_font_id(9.0), dim);
        let caret_at = pos2(at.x - INDENT + 4.0, at.y + (height - caret.size().y) / 2.0);
        ui.painter().galley(caret_at, caret, dim);
        let mut click = resp.clicked().then_some(Click::Fold);
        if !opened {
            return (height, click);
        }

        let pad = Space::Sm.pts();
        let inner = width - 2.0 * pad;
        let (mut hidden, mut long) = (0, false);
        let mut drawn = Vec::new();
        for part in tool.more() {
            if let Some(label) = part.label {
                let label = GlyphonLabel::new_rich(vec![(label, true)], dim)
                    .font_size(STAMP_SIZE)
                    .build(ui.ctx());
                drawn.push((label, Space::Xxs.pts()));
            }
            let lines: Vec<&str> = part.text.lines().collect();
            long |= lines.len() > MORE_LINES;
            let shown = match all || lines.len() <= MORE_LINES {
                true => part.text.clone(),
                false => {
                    hidden += lines.len() - MORE_LINES;
                    lines[..MORE_LINES].join("\n")
                }
            };
            let body = GlyphonLabel::new(&shown, dim).max_width(inner);
            let body = match part.prose {
                true => body.font_size(TRACE_SIZE),
                false => body.mono().font_size(TypeRole::Mono.size()),
            };
            drawn.push((body.build(ui.ctx()), pad));
        }
        let link = match (hidden, all && long) {
            (0, false) => None,
            (0, true) => Some("Show less".to_string()),
            (1, _) => Some("Show 1 more line".to_string()),
            (n, _) => Some(format!("Show {n} more lines")),
        };
        let link = link.map(|text| {
            GlyphonLabel::new(&text, t.accent())
                .font_size(STAMP_SIZE)
                .build(ui.ctx())
        });
        let tall: f32 = drawn.iter().map(|(label, gap)| label.size.y + gap).sum();
        let tall = tall - pad + link.as_ref().map_or(0.0, |link| pad + link.size.y);
        let plate = Rect::from_min_size(
            pos2(at.x, at.y + height + Space::Xs.pts()),
            vec2(width, tall + 2.0 * pad),
        );
        if t.high_contrast {
            paint_plate(
                ui,
                plate,
                Radius::Control.corner(),
                t.neutral_bg_secondary(),
                t.neutral_bg_tertiary(),
            );
        } else {
            ui.painter()
                .rect_filled(plate, Radius::Control.corner(), t.neutral_bg_secondary());
        }
        let mut y = plate.top() + pad;
        for (label, gap) in drawn {
            let tall = label.size.y;
            label.paint(ui.painter(), pos2(plate.left() + pad, y));
            y += tall + gap;
        }
        if let Some(link) = link {
            let rect = Rect::from_min_size(pos2(plate.left() + pad, y), link.size);
            if hand(ui, rect, self.salt.with(("tool_all", &tool.id))).clicked() {
                click = Some(Click::All);
            }
            link.paint(ui.painter(), rect.min);
        }
        (plate.bottom() - at.y, click)
    }

    /// What a rest on the message shows: when it was sent and what answered it.
    fn card(&self, ui: &Ui, hit: &Response, place: Rect, view: &TurnView) {
        let t = self.t;
        let effort = view
            .effort
            .as_deref()
            .map_or("Default".to_string(), effort_label);
        let model = view
            .model
            .as_deref()
            .map_or("Default".to_string(), display_model_name);
        let delivered = view.delivered.map(|at| ("Delivered", clock(at)));
        let agent = self.agent.title();
        let permission = permission_label(view.permission.as_deref());
        let rows = [("Sent", clock(view.started))]
            .into_iter()
            .chain(delivered)
            .chain([("Agent", agent.to_string()), ("Model", model), ("Thinking", effort)])
            .chain((self.agent != Agent::Lockbook).then_some(("Permissions", permission)));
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
        .chain(&CODEX_PERMISSIONS)
        .chain(&ANTIGRAVITY_PERMISSIONS)
        .find(|(_, value)| *value == mode)
        .map(|(label, _)| label.trim_end_matches(" permissions").to_string())
        .unwrap_or_else(|| mode.unwrap_or_default().to_string())
}

fn effort_label(effort: &str) -> String {
    let known = EFFORTS.iter().find(|(_, value)| *value == Some(effort));
    if let Some((label, _)) = known {
        return label.to_string();
    }
    let mut letters = effort.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// Formats model IDs cleanly for display, preserving OpenAI reasoning prefixes (`o1`, `o3`, `o4`)
/// and spacing `GPT-*` variants (`gpt-5.4-mini` -> `"GPT-5.4 mini"`, `gpt-5.3-codex` -> `"GPT-5.3 Codex"`).
pub(super) fn display_model_name(id: &str) -> String {
    let trimmed = id.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_date_token = |part: &str| {
        (part.len() == 8 && part.chars().all(|c| c.is_ascii_digit()))
            || (part.len() == 4
                && part.starts_with("20")
                && part.chars().all(|c| c.is_ascii_digit()))
    };
    let format_openai_tag = |part: &str| -> String {
        match part.to_ascii_lowercase().as_str() {
            "mini" => "mini".into(),
            "nano" => "nano".into(),
            "preview" => "preview".into(),
            "codex" => "Codex".into(),
            "pro" => "Pro".into(),
            "turbo" => "Turbo".into(),
            "high" => "High".into(),
            _ => {
                let mut letters = part.chars();
                match letters.next() {
                    Some(first) => first.to_uppercase().chain(letters).collect(),
                    None => String::new(),
                }
            }
        }
    };

    // OpenAI o-series reasoning models (`o1`, `o3`, `o4-mini`, `o3-pro`, ...)
    let bytes = lower.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'o' && bytes[1].is_ascii_digit() {
        let parts: Vec<&str> = trimmed.split('-').collect();
        let prefix = parts[0].to_ascii_lowercase();
        let mut out = vec![prefix];
        let mut i = 1;
        while i < parts.len() {
            let p = parts[i];
            // Stop at YYYY-MM-DD or YYYYMMDD release stamps.
            if is_date_token(p) {
                break;
            }
            if !p.is_empty() && !p.eq_ignore_ascii_case("latest") {
                out.push(format_openai_tag(p));
            }
            i += 1;
        }
        return out.join(" ");
    }

    // OpenAI GPT models (`gpt-5.4-mini` -> `GPT-5.4 mini`, `gpt-5.3-codex` -> `GPT-5.3 Codex`)
    if let Some(rest) = lower
        .starts_with("gpt-")
        .then(|| &trimmed[4..])
    {
        let parts: Vec<&str> = rest.split('-').collect();
        if let Some((first, tail)) = parts.split_first() {
            let mut out = vec![format!("GPT-{first}")];
            for &p in tail {
                if is_date_token(p) {
                    break;
                }
                if !p.is_empty() && !p.eq_ignore_ascii_case("latest") {
                    out.push(format_openai_tag(p));
                }
            }
            return out.join(" ");
        }
    }

    model_name(trimmed)
}

/// Flattens a user prompt for the 2-line minimap hover card, stripping Markdown code fence lines
/// (` ```rust `, ` ``` `, `~~~`) so raw fence markers don't pollute the preview.
pub(super) fn strip_code_fences_for_preview(prompt: &str) -> String {
    let mut cleaned = String::new();
    for line in prompt.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            continue;
        }
        for word in trimmed.split_whitespace() {
            let word = word.trim_matches('`');
            if word.is_empty() {
                continue;
            }
            if !cleaned.is_empty() {
                cleaned.push(' ');
            }
            cleaned.push_str(word);
            if cleaned.len() >= 240 {
                return cleaned;
            }
        }
    }
    if cleaned.is_empty() {
        prompt
            .chars()
            .take(240)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        cleaned
    }
}

/// A ring with a quarter of it turning.
fn spinner(ui: &Ui, t: &Theme, center: Pos2) {
    paint_spinner(ui, center, t.neutral_bg_tertiary(), t.fg().get_color(Palette::Yellow));
}

fn paint_spinner(ui: &Ui, center: Pos2, track: Color32, ink: Color32) {
    const RADIUS: f32 = 5.5;
    let turn = ui.input(|i| i.time).fract() as f32 * TAU;
    ui.painter()
        .circle_stroke(center, RADIUS, Stroke::new(1.5, track));
    let arc = (0..=8).map(|step| {
        let angle = turn + step as f32 / 8.0 * FRAC_PI_2;
        center + RADIUS * vec2(angle.cos(), angle.sin())
    });
    ui.painter()
        .add(Shape::line(arc.collect(), Stroke::new(1.5, ink)));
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
