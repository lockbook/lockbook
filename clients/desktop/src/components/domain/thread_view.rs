//! Design-System native Thread view for `.thread` harness sessions.
//!
//! Renders Lockbook's coding-harness client (`workspace_rs::tab::thread::Thread`)
//! natively in Lockbook's Design System (`DesktopDs` + `design_lab::kit`):
//! - Editorial centered reading column (`680–720pt`) inside a DS `ScrollView`
//! - Layered `FileIcon::Thread` empty state & `AccentRail` forked-from / error callouts
//! - Right-aligned compact human prompt plates (the surface's shadow, fill and
//!   edge, as the composer has) with compact attribution above and
//!   turn-metadata hover tooltip
//! - Collapsible agent work trace with vertical rail, step summary badge,
//!   differential intra-trace rhythm, structured tool-call verb chips, `Code`
//!   monospace targets, and OKLCH diff pills
//! - `SoftGlow`-ringed composer card with `MenuMotion::Paper` folder/permissions,
//!   model, and thinking-effort menus, or a clean DS Fork dock on non-host devices

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Local};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Modifiers, Order, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use lb::Uuid;
use workspace_rs::tab::markdown_editor::CommentSpanHighlight;
use workspace_rs::tab::thread::{
    Approval, Asking, Harness, Host, Outcome, PERMISSIONS, Part, Row, State, Step, TaskView,
    Thread, Tool, ToolPictures, TurnView, Writing, duration, model_name,
};
use workspace_rs::tab::{
    ClipContent, Event as TabEvent, ExtendedInput as _, ExtendedOutput as _, TextFragmentSpec,
};

use crate::components::domain::comments::{
    self, CommentAnchor, CommentMessage, CommentThread, CommentWriteOp, CommentsState,
    StagedCommentQuote,
};
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, SurfaceGround},
    kit::color::Hue,
    kit::controls::MenuEntry,
    kit::elements::{IconStyle, paint_focus_halo, paint_icon_centered},
    kit::feedback::{Callout, StatusTone, paint_spinner},
    kit::file_icons::{FileIcon, FileIconVariant, paint_file_icon},
    kit::scroll::{Edge, Extent, RevealPlacement, ScrollView, Scrollbar},
    kit::space::Space,
    kit::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, phosphor};
use crate::shell::action::Action;

const EDGE_PAD: f32 = 20.0;
const TURN_GAP: f32 = 42.0;
const PROMPT_META_GAP: f32 = 5.0;
const PROMPT_MAX_W_FRAC: f32 = 0.80;
/// The plate's side inset: the kit's default container inset.
const PROMPT_PAD_X: f32 = Space::S16.pts();
/// The plate's inset above the first line's tall letters and below the last baseline, the same
/// both ways as the type page's optical trim has it.
const PROMPT_PAD_Y: f32 = Space::S12.pts();
const SPEAKER_HANDOFF_GAP: f32 = 18.0;
const TRACE_HEADER_GAP: f32 = 8.0;
const TRACE_INDENT: f32 = 16.0;
const TRACE_RAIL_OFFSET: f32 = 6.0;
const TRACE_TOOL_GAP: f32 = 3.0;
const TRACE_PROSE_GAP: f32 = 10.0;
const ANSWER_GAP_COLLAPSED: f32 = 8.0;
const ANSWER_GAP_EXPANDED: f32 = 20.0;
const COMPOSER_PAD_X: f32 = 14.0;
const COMPOSER_PAD_TOP: f32 = 12.0;
const COMPOSER_PAD_BOTTOM: f32 = 8.0;
const COMPOSER_TEXT_MAX: f32 = 200.0;
/// Between the composer's text and its toolbar.
const COMPOSER_TEXT_GAP: f32 = 8.0;
const TOOLBAR_H: f32 = 30.0;
const NOTE_GAP: f32 = 6.0;
const QUEUED_DOCK_GAP: f32 = 6.0;
const TURNS_BOTTOM_CUSHION: f32 = 14.0;
const ERR_STRIP_H: f32 = 44.0;
const QUEUE_STRIP_H: f32 = 30.0;
const EDIT_STRIP_H: f32 = 30.0;
const TASK_STRIP_H: f32 = 30.0;
const APPROVAL_STRIP_H: f32 = 40.0;
const TOOL_DETAIL_MAX_LINES: usize = 10;
const TOOL_PICTURE_MAX_H: f32 = 280.0;
const STAGED_CHIP_H: f32 = 30.0;
const STAGED_CHIP_GAP: f32 = 8.0;
/// Phosphor 2.1 `ph-bookmark-simple` (even PUA codepoint; `U+E0EB` is the Duotone stroke layer).
const BOOKMARK_SIMPLE: &str = "\u{e0ea}";
const MARKER_RAIL_W: f32 = 22.0;
const MARKER_RAIL_MIN_GUTTER: f32 = 24.0;
const MARKER_RAIL_PAD_Y: f32 = 24.0;
const MARKER_TICK_REST_W: f32 = 8.0;
const MARKER_TICK_BOOKMARK_W: f32 = 11.0;
const MARKER_TICK_HOVER_W: f32 = 15.0;
const MARKER_TICK_H: f32 = 2.0;
const MARKER_TICK_PITCH: f32 = 10.0;
const MARKER_TICK_REACH: usize = 3;
const MARKER_CARD_W: f32 = 264.0;
const MARKER_SEEK_TOP_PAD: f32 = 16.0;

/// Pending comment persistence jobs emitted during a `.thread` frame (dispatched by `editor.rs`
/// once the mutable borrow on `Session::Ready` is released), plus bottom dock clearance so
/// shell toasts float cleanly above the composer dock (`L20`).
#[derive(Default)]
pub struct ThreadViewOutput {
    pub comment_writes: Vec<(CommentWriteOp, CommentThread)>,
    pub dock_clearance: f32,
}

enum TurnHoverAction {
    Comment {
        turn_id: Uuid,
        quote: String,
        quote_offset: Option<usize>,
        range_anchor: Option<CommentAnchor>,
    },
    CopyLink {
        turn_id: Uuid,
        text_fragment: Option<TextFragmentSpec>,
    },
    Edit {
        turn_id: Uuid,
    },
    ToggleBookmark {
        turn_id: Uuid,
    },
    SendNow,
    Unsend {
        turn_id: Uuid,
    },
}

#[derive(Default)]
struct TurnPaintOutput {
    action: Option<TurnHoverAction>,
    clicked_comment_thread: Option<Uuid>,
    exact_reveal_rect: Option<Rect>,
}

/// True when a user prompt contains block-level Markdown or image embeds that should use
/// the full prompt plate width rather than shrink-wrapping to single-line prose metrics.
fn prompt_needs_block_width(prompt: &str) -> bool {
    if prompt.contains("![") || prompt.contains("```") {
        return true;
    }
    prompt.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with('#')
            || t.starts_with("> ")
            || t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with('|')
            || t.chars()
                .take_while(|c| c.is_ascii_digit())
                .count()
                .checked_sub(1)
                .is_some_and(|_| t.contains(". "))
    })
}

/// Additional vertical strip height above the composer dock for an active edit-rewind
/// banner and/or running background tasks.
fn extra_strips_height(is_editing: bool, running_tasks: usize, has_base_strips: bool) -> f32 {
    let mut h = 0.0;
    let mut count = 0usize;
    if is_editing {
        h += EDIT_STRIP_H;
        count += 1;
    }
    if running_tasks > 0 {
        if count > 0 {
            h += NOTE_GAP;
        }
        h += TASK_STRIP_H;
        count += 1;
    }
    if count > 0 && has_base_strips {
        h += NOTE_GAP;
    }
    h
}

/// Additional vertical strip height above the composer dock for pending MCP access
/// requests and harness (Codex) approval cards.
fn approval_strips_height(has_asking: bool, approval_count: usize, has_other_strips: bool) -> f32 {
    let total = usize::from(has_asking) + approval_count;
    if total == 0 {
        return 0.0;
    }
    let mut h = total as f32 * APPROVAL_STRIP_H + (total - 1) as f32 * NOTE_GAP;
    if has_other_strips {
        h += NOTE_GAP;
    }
    h
}

/// True when an approval command/request must open the full review card instead of allowing
/// directly from a single-line preview (multi-line or wider than the available strip width).
fn approval_needs_review(ctx: &egui::Context, ds: &DesktopDs, text: &str, max_w: f32) -> bool {
    if max_w <= 0.0 || text.contains(['\n', '\r']) {
        return true;
    }
    let (_, m) = prepare_custom(
        ctx,
        text,
        TextRole::Caption.size(),
        TextRole::Caption.line_height(),
        Weight::Regular,
        ds.cs.neutral.text_high(),
        f32::INFINITY,
        1,
        false,
        false,
    );
    m.box_rect.width() > max_w
}

/// Resolve open range-anchored comments (plus any active draft) for one turn's prompt or answer.
fn build_comment_spans(
    text: &str, turn_threads: &[CommentThread], draft: Option<&CommentAnchor>,
    focused_thread: Option<Uuid>,
) -> Vec<CommentSpanHighlight> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    for ct in turn_threads {
        if ct.resolved {
            continue;
        }
        if let Some(range) = ct.anchor.as_ref().and_then(|a| a.resolve_in_thread_text(text)) {
            spans.push(CommentSpanHighlight {
                thread_id: ct.id,
                range,
                active: focused_thread == Some(ct.id),
            });
        }
    }
    if let Some(range) = draft.and_then(|a| a.resolve_in_thread_text(text)) {
        spans.push(CommentSpanHighlight {
            thread_id: Uuid::nil(),
            range,
            active: true,
        });
    }
    spans
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct StripsLayout {
    strips_h: f32,
    strips_top: f32,
    turns_bottom: f32,
}

/// The widest a message's plate grows before its text wraps.
fn prompt_bubble_max(col_w: f32) -> f32 {
    col_w * PROMPT_MAX_W_FRAC
}

/// A plate is as wide as its text and insets, however short the message: a floor would leave a
/// short one with empty plate to its right.
fn prompt_bubble_width(col_w: f32, text_w: f32) -> f32 {
    (text_w.ceil() + PROMPT_PAD_X * 2.0).min(prompt_bubble_max(col_w))
}

fn trace_item_gap(prev_is_tool: bool, curr_is_tool: bool) -> f32 {
    if prev_is_tool && curr_is_tool { TRACE_TOOL_GAP } else { TRACE_PROSE_GAP }
}

fn answer_transition_gap(trace_expanded: bool) -> f32 {
    if trace_expanded { ANSWER_GAP_EXPANDED } else { ANSWER_GAP_COLLAPSED }
}

fn status_strips_layout(
    rect_top: f32, dock_top: f32, has_error: bool, queued_count: usize,
) -> StripsLayout {
    let err_h = if has_error { ERR_STRIP_H } else { 0.0 };
    let queue_h = if queued_count > 0 {
        queued_count as f32 * QUEUE_STRIP_H + (queued_count - 1) as f32 * NOTE_GAP
    } else {
        0.0
    };
    let between = if has_error && queued_count > 0 { NOTE_GAP } else { 0.0 };
    let strips_h = err_h + between + queue_h;
    let strips_top = if strips_h > 0.0 { dock_top - QUEUED_DOCK_GAP - strips_h } else { dock_top };
    let turns_bottom = (strips_top - TURNS_BOTTOM_CUSHION).max(rect_top + 80.0);
    StripsLayout { strips_h, strips_top, turns_bottom }
}

/// Room the folder chip leaves for the harness, model and thinking chips that follow it.
const PICKER_CHIPS_AFTER_FOLDER: f32 = 300.0;

#[derive(Clone)]
enum PickerAction {
    Folder,
    Harness(Harness),
    Permission(Option<&'static str>),
    Model(Option<String>),
    Effort(Option<String>),
}

fn thread_column_metrics(ctx: &egui::Context, rect: Rect, column_pref: f32) -> (f32, f32) {
    // Match Desktop's `Text width` setting (Narrow 600 / Medium 900 / Wide 1200)
    // alongside Markdown, Folder, Activity, and File History views.
    let max_col = column_pref.max(320.0);
    let col_w = (rect.width() - EDGE_PAD * 2.0).clamp(240.0, max_col);
    let col_left = ds::kit::space::stable_centered_column_x(
        ds::kit::space::stable_content_center_x(ctx),
        rect,
        col_w,
        EDGE_PAD,
    );
    (col_left, col_w)
}

/// Calm Design-System loading placeholder painted while a `.thread` tab is still
/// `ContentState::Loading` so opening a `.thread` NEVER flashes the legacy workspace
/// thread UI (`M15`).
pub fn show_loading(ui: &mut Ui, ds: &DesktopDs, rect: Rect, column_pref: f32) {
    let (col_left, col_w) = thread_column_metrics(ui.ctx(), rect, column_pref);
    let now_s = ui.input(|i| i.time);
    let center = pos2(col_left + col_w * 0.5, rect.top() + (rect.height() * 0.42).clamp(64.0, 260.0));
    paint_spinner(
        ui.painter(),
        center,
        9.0,
        now_s,
        ds.cs.accent().solid(),
        ds.cs.neutral.border_subtle(),
    );
    ui.ctx().request_repaint_after(Duration::from_millis(32));
}

/// Calm Design-System error placeholder when a `.thread` tab fails to load.
pub fn show_failed(ui: &mut Ui, ds: &DesktopDs, rect: Rect, column_pref: f32, message: &str) {
    let (col_left, col_w) = thread_column_metrics(ui.ctx(), rect, column_pref);
    let body_rect = Rect::from_min_max(
        pos2(col_left, rect.top() + 32.0),
        pos2(col_left + col_w, rect.bottom()),
    );
    ui.scope_builder(UiBuilder::new().max_rect(body_rect), |ui| {
        Callout::new(StatusTone::Danger, "Could not open thread")
            .body(message)
            .show(ui, &ds.cs, ds.btn, ds.feedback, col_w);
    });
}

/// Pre-measure the vertical content height of a `.thread` timeline before its very
/// first `ScrollView` pass so `stick_end` opens immediately pinned to the latest turn
/// on frame 1 with zero top-scroll flash (`M15`).
#[allow(clippy::too_many_arguments)]
fn measure_thread_content_height(
    ctx: &egui::Context, ds: &DesktopDs, thread: &mut Thread, col_w: f32,
    comments_by_turn: &HashMap<Uuid, Vec<CommentThread>>, wide_sidecar_capable: bool,
    inline_expanded_turn: Option<Uuid>, now_ms: i64,
) -> f32 {
    let n_rows = thread.rows_len();
    let mut h = 20.0; // top padding
    if thread.forked_from().is_some() {
        h += 86.0 + 20.0;
    }
    let max_text_w = (prompt_bubble_max(col_w) - PROMPT_PAD_X * 2.0).max(80.0);
    let trace_w = (col_w - TRACE_INDENT).max(80.0);
    let pictures = thread.tool_pictures();

    for idx in 0..n_rows {
        let state = thread.row_state(idx, now_ms);
        let running = state == State::Running;
        let row_id = thread.row_mut(idx).view.id;
        let writing = thread.writing().filter(|w| w.turn == row_id).cloned();

        let row = thread.row_mut(idx);
        // 1. Prompt attribution + bubble (or compact task notice)
        if row.view.from_task {
            h += 24.0 + 12.0;
        } else {
            h += 16.0 + PROMPT_META_GAP;
            let inner_w = if prompt_needs_block_width(&row.view.prompt) {
                max_text_w
            } else {
                let (_, p_m) = prepare_custom(
                    ctx,
                    &row.view.prompt,
                    TextRole::Prose.size(),
                    22.0,
                    Weight::Regular,
                    ds.cs.neutral.text_high(),
                    max_text_w,
                    32,
                    false,
                    false,
                );
                (p_m.box_rect.width().ceil() + 4.0).clamp(24.0, max_text_w)
            };
            let prompt_h = row.prompt.height(&row.view.prompt, inner_w).max(20.0);
            h += PROMPT_PAD_Y + prompt_h + PROMPT_PAD_Y;
            if state == State::Sent {
                h += 6.0 + 22.0;
            }
            h += SPEAKER_HANDOFF_GAP;
        }

        // 2. Work trace header + optional expanded trace
        if state != State::Sent {
            h += 26.0;
        }
        let open = row.resolve_fold_open(running, false);
        let live = writing.as_ref().filter(|w| !w.text.trim().is_empty());
        let has_remark = live.is_some() && !row.view.answer.is_empty();
        let thought = live.filter(|w| w.thinking);
        let has_work = !row.view.steps.is_empty() || has_remark || thought.is_some();
        let trace_expanded = state != State::Sent && open && has_work;
        if trace_expanded {
            h += TRACE_HEADER_GAP;
            let mut prev_is_tool: Option<bool> = None;
            let mut next_gap = |curr_is_tool: bool| -> f32 {
                let g = prev_is_tool.map_or(0.0, |prev| trace_item_gap(prev, curr_is_tool));
                prev_is_tool = Some(curr_is_tool);
                g
            };
            for step in &row.view.steps {
                match step {
                    Step::Thought(text) | Step::Said(text) | Step::Note(text) => {
                        h += next_gap(false);
                        let cleaned = comments::strip_inline_markdown(text);
                        let (_, tm) = prepare_custom(
                            ctx,
                            &cleaned,
                            13.0,
                            19.0,
                            Weight::Regular,
                            ds.cs.neutral.text_low(),
                            trace_w,
                            24,
                            false,
                            false,
                        );
                        h += tm.box_rect.height().max(18.0);
                    }
                    Step::Tool(tool) => {
                        h += next_gap(true);
                        h += 24.0;
                        if row.is_tool_opened(&tool.id) && tool.has_more() {
                            h += 96.0;
                        }
                        for pic in &tool.pictures {
                            let sz = pictures.measure(
                                pic,
                                (trace_w - 16.0).max(80.0),
                                TOOL_PICTURE_MAX_H,
                            );
                            h += 6.0 + sz.y + 12.0;
                        }
                    }
                }
            }
            if has_remark {
                h += next_gap(false);
                let cleaned = comments::strip_inline_markdown(row.view.answer.as_str());
                let (_, tm) = prepare_custom(
                    ctx,
                    &cleaned,
                    13.0,
                    19.0,
                    Weight::Regular,
                    ds.cs.neutral.text_low(),
                    trace_w,
                    24,
                    false,
                    false,
                );
                h += tm.box_rect.height().max(18.0);
            }
            if let Some(th) = thought {
                h += next_gap(false);
                let cleaned = comments::strip_inline_markdown(th.text.trim());
                let (_, tm) = prepare_custom(
                    ctx,
                    &cleaned,
                    13.0,
                    19.0,
                    Weight::Regular,
                    ds.cs.neutral.text_low(),
                    trace_w,
                    24,
                    false,
                    false,
                );
                h += tm.box_rect.height().max(18.0);
            }
        }

        // 3. Assistant answer
        let answer = match live.filter(|w| !w.thinking) {
            Some(w) => w.text.as_str(),
            None => row.view.answer.as_str(),
        };
        if !answer.trim().is_empty() {
            h += answer_transition_gap(trace_expanded);
            h += row.answer.height(answer, col_w);
        }

        // 4. Optional failure callout
        if matches!(state, State::Ended(Outcome::Failed))
            && row.view.ended.as_ref().and_then(|e| e.detail.as_deref()).is_some()
        {
            h += 8.0 + 56.0;
        }

        // 5. Optional comment reply strip or inline drawer
        let turn_threads = comments_by_turn.get(&row_id).map(Vec::as_slice).unwrap_or(&[]);
        let show_inline = !wide_sidecar_capable && inline_expanded_turn == Some(row_id);
        if show_inline {
            h += 180.0;
        } else if !turn_threads.is_empty() {
            h += 10.0 + 28.0;
        }

        if idx + 1 < n_rows {
            h += TURN_GAP;
        }
    }

    h + 18.0
}

/// Render a live `.thread` document inside `rect` using Lockbook's Design System.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, ds: &DesktopDs, thread: &mut Thread, comments_state: &mut CommentsState,
    current_user: &str, wide_sidecar_capable: bool, rect: Rect, column_pref: f32,
    queue: &mut Vec<Action>,
) -> ThreadViewOutput {
    let mut output = ThreadViewOutput::default();
    if let Some(forked_id) = thread.pump_frame() {
        queue.push(Action::OpenFileNewTab(forked_id));
    }

    let (col_left, col_w) = thread_column_metrics(ui.ctx(), rect, column_pref);

    // Standalone comment `.thread` safety: if a `.comment-*.thread` file is ever opened
    // directly as a tab, render its anchor + human messages cleanly read-only.
    if thread.is_comment_thread() && thread.rows_len() == 0 {
        paint_standalone_comment_thread(ui, ds, thread, rect, col_left, col_w, current_user);
        return output;
    }

    let thread_id = thread.id;
    let host = thread.host();
    let elsewhere = matches!(host, Host::Elsewhere { .. });
    let now_ms = Local::now().timestamp_millis();
    let now_s = ui.input(|i| i.time);

    // Snapshot open comments anchored to each turn (zero IO — purely in-memory cache).
    let all_doc_comments = comments_state.cache.threads_for(thread_id);
    let mut comments_by_turn: HashMap<Uuid, Vec<CommentThread>> = HashMap::new();
    for ct in &all_doc_comments {
        if !ct.resolved {
            if let Some(tid) = ct.anchor.as_ref().and_then(|a| a.turn_id()) {
                comments_by_turn.entry(tid).or_default().push(ct.clone());
            }
        }
    }
    let active_comment_turn: Option<Uuid> = comments_state
        .hovered_turn_thread
        .or_else(|| {
            if !wide_sidecar_capable {
                comments_state.inline_expanded_turn
            } else {
                None
            }
        })
        .or_else(|| {
            if comments_state.is_comments_open() {
                comments_state
                    .focused_thread
                    .and_then(|fid| all_doc_comments.iter().find(|t| t.id == fid))
                    .and_then(|t| t.anchor.as_ref().and_then(|a| a.turn_id()))
                    .or_else(|| {
                        comments_state
                            .drafting_new
                            .as_ref()
                            .and_then(|a| a.as_ref())
                            .and_then(|a| a.turn_id())
                    })
            } else {
                None
            }
        });
    let focused_comment_thread = comments_state
        .is_comments_open()
        .then_some(comments_state.focused_thread)
        .flatten();
    let draft_comment_anchor = comments_state
        .drafting_new
        .as_ref()
        .and_then(|a| a.as_ref())
        .cloned();
    // Reset hover tracker each frame; populated below when hovering a reply strip.
    comments_state.hovered_turn_thread = None;

    // 1. Handle composer keyboard input and pasted/dropped images BEFORE measuring height
    //    so the composer grows smoothly in the same frame (never stealing focus from a comment composer).
    let composer_id = thread.salt.with("ds_thread_composer");
    let comment_owns_focus = comments_state.composer_has_focus(ui.ctx())
        || comments_state.composer_focus_requested;
    let reviewing_approval = thread.reviewing().is_some();
    let mut send_pressed = false;
    if !thread.embedded && !elsewhere && !reviewing_approval {
        if std::mem::take(&mut comments_state.thread_composer_focus_requested) {
            ui.memory_mut(|m| m.request_focus(composer_id));
        } else if !comment_owns_focus
            && (!thread.initialized || ui.memory(|m| m.focused().is_none()))
        {
            ui.memory_mut(|m| m.request_focus(composer_id));
        }
        if !comment_owns_focus {
            let media_events = ui.ctx().pop_events_where(&mut |ev| {
                matches!(ev, TabEvent::Paste { .. } | TabEvent::Drop { .. })
            });
            for ev in media_events {
                let items = match ev {
                    TabEvent::Paste { content, .. } | TabEvent::Drop { content, .. } => content,
                    _ => continue,
                };
                for item in items {
                    match item {
                        ClipContent::Files(paths) if !paths.is_empty() => {
                            queue.push(Action::AttachPaths {
                                doc_id: thread_id,
                                paths,
                                insert_link: true,
                            });
                        }
                        ClipContent::Image(data) if !data.is_empty() => {
                            queue.push(Action::AttachBytes {
                                doc_id: thread_id,
                                name: None,
                                bytes: data,
                                insert_link: true,
                            });
                        }
                        ClipContent::NamedImage { name, data } if !data.is_empty() => {
                            queue.push(Action::AttachBytes {
                                doc_id: thread_id,
                                name: Some(name),
                                bytes: data,
                                insert_link: true,
                            });
                        }
                        _ => {}
                    }
                }
            }
            send_pressed = thread.handle_composer_input(ui.ctx(), composer_id);
        }
    }
    thread.initialized = true;

    // 2. Compute bottom dock geometry (composer with optional `TC3` staged quote chip or fork bar).
    let staged_quote = comments_state.staged_quote(thread_id).cloned();
    let staged_extra_h = if !elsewhere && staged_quote.is_some() {
        STAGED_CHIP_H + STAGED_CHIP_GAP
    } else {
        0.0
    };
    let text_w = (col_w - COMPOSER_PAD_X * 2.0).max(80.0);
    let text_h = {
        let composer = thread.composer_mut();
        composer
            .measure_height(text_w)
            .clamp(composer.row_height(), COMPOSER_TEXT_MAX)
    };
    let dock_h = if elsewhere {
        56.0
    } else {
        COMPOSER_PAD_TOP
            + staged_extra_h
            + text_h
            + COMPOSER_TEXT_GAP
            + TOOLBAR_H
            + COMPOSER_PAD_BOTTOM
    };
    let dock_rect = Rect::from_min_size(
        pos2(col_left, rect.bottom() - 16.0 - dock_h),
        vec2(col_w, dock_h),
    );

    let running_tasks: Vec<TaskView> = thread
        .tasks()
        .iter()
        .filter(|t| t.status == lb::model::thread::TaskStatus::Running)
        .cloned()
        .collect();
    let is_editing = thread.editing().is_some();
    let has_asking = thread.asking().is_some();
    let approval_count = thread.approvals().len();
    let base_strips = status_strips_layout(
        rect.top(),
        dock_rect.top(),
        thread.error().is_some(),
        thread.queue().len(),
    );
    let extra_h = extra_strips_height(is_editing, running_tasks.len(), base_strips.strips_h > 0.0);
    let approval_h = approval_strips_height(
        has_asking,
        approval_count,
        base_strips.strips_h > 0.0 || extra_h > 0.0,
    );
    let strips_h = base_strips.strips_h + extra_h + approval_h;
    let strips_top = if strips_h > 0.0 {
        dock_rect.top() - QUEUED_DOCK_GAP - strips_h
    } else {
        dock_rect.top()
    };
    let turns_bottom = (strips_top - TURNS_BOTTOM_CUSHION).max(rect.top() + 80.0);
    output.dock_clearance = (rect.bottom() - strips_top).max(0.0);

    let turns_rect = Rect::from_min_max(rect.min, pos2(rect.right(), turns_bottom));

    // 3. Scrollable turn timeline inside DS ScrollView (marker rail replaces the scrollbar when
    //    there are turns and room beside the reading column).
    let mut open_parent: Option<Uuid> = None;
    let mut pick_folder_from_empty = false;
    let mut any_running = !running_tasks.is_empty();
    let following = thread.following();
    let reveal_target = thread.peek_reveal_target();

    thread.user_scrolled = ui.rect_contains_pointer(turns_rect)
        && ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO);
    let marker_steps = thread.take_marker_steps(ui, turns_rect);
    // A message just sent is what its sender wants to see, wherever they had scrolled to.
    let to_newest = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<bool>(thread.salt.with("ds_thread_to_newest")));
    let seek_offset_key = thread.salt.with("ds_thread_seek_offset");
    let pending_seek_offset = ui.ctx().data_mut(|d| d.remove_temp::<f32>(seek_offset_key));

    let mut hover_action: Option<TurnHoverAction> = None;
    let mut clicked_reply_strip: Option<(Uuid, Uuid)> = None;
    let mut revealed_now = false;
    let mut scroll_out_at_bottom = following;
    let mut scroll_offset = 0.0_f32;
    let mut scroll_view_h = turns_rect.height();
    let mut marks: Vec<MarkerEntry> = Vec::new();
    let pictures = thread.tool_pictures();
    let editing_turn = thread.editing();
    let non_task_count = thread.rows().iter().filter(|r| !r.view.from_task).count();
    let rail_geom = thread_marker_rail_layout(turns_rect, col_left + col_w, non_task_count);

    let scroll_id = thread.salt.with("ds_thread_scroll");
    let scroll_measured_key = thread.salt.with("ds_thread_scroll_measured");
    let scroll_already_measured = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(scroll_measured_key))
        .unwrap_or(false);
    let stick_end = reveal_target.is_none() && pending_seek_offset.is_none() && following;
    let initial_content_hint = if !scroll_already_measured && stick_end && thread.rows_len() > 0 {
        Some(measure_thread_content_height(
            ui.ctx(),
            ds,
            thread,
            col_w,
            &comments_by_turn,
            wide_sidecar_capable,
            comments_state.inline_expanded_turn,
            now_ms,
        ))
    } else {
        None
    };

    ui.scope_builder(UiBuilder::new().max_rect(turns_rect), |ui| {
        ui.set_clip_rect(turns_rect.intersect(ui.clip_rect()));
        let mut sv_builder = ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fill)
            .cross(turns_rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Open, Edge::Open)
            .bar(if rail_geom.is_some() { Scrollbar::Hidden } else { Scrollbar::OnHover })
            .tail(false)
            .keyboard_nav(false)
            .stick_end(stick_end)
            .scroll_to(to_newest.map(|_| f32::INFINITY).or(pending_seek_offset));
        if let Some(hint_h) = initial_content_hint {
            sv_builder = sv_builder.content_hint(hint_h);
        }
        let sv = sv_builder.show(ui, |ui, port| {
                let content_origin_y = ui.cursor().min.y;
                ui.add_space(20.0);

                // Center inner column inside ScrollView.
                let pad_left = (col_left - turns_rect.left()).max(0.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    if pad_left > 0.0 {
                        ui.add_space(pad_left);
                    }
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                        // Forked-from banner (DS AccentRail info callout)
                        if let Some((parent_id, parent_name)) = thread.forked_from() {
                            let label = parent_name.unwrap_or("another thread");
                            let title = format!("Forked from {label}");
                            let cresp = Callout::new(StatusTone::Info, &title)
                                .icon(phosphor::FLOW_ARROW)
                                .body("This session starts from a synced record of the parent thread.")
                                .action("Open parent", thread.salt.with("open_parent"))
                                .show(ui, &ds.cs, ds.btn, ds.feedback, col_w);
                            if cresp.action_clicked {
                                open_parent = Some(parent_id);
                            }
                            ui.add_space(20.0);
                        } else if thread.rows_len() == 0 {
                            pick_folder_from_empty = paint_empty_state(
                                ui,
                                ds,
                                col_w,
                                thread.dir().as_deref(),
                                elsewhere,
                                thread.harness(),
                            );
                        }

                        // Render each turn
                        let n_rows = thread.rows_len();
                        let mut saw_queued = false;
                        for idx in 0..n_rows {
                            let turn_num = idx + 1;
                            let state = thread.row_state(idx, now_ms);
                            let next_up = state == State::Sent && !saw_queued;
                            if state == State::Sent {
                                saw_queued = true;
                            }
                            if matches!(state, State::Running | State::Sent) {
                                any_running = true;
                            }
                            let row_id = thread.row_mut(idx).view.id;
                            let is_bookmarked = thread.is_bookmarked(row_id);
                            let arrival_state = thread.arrival_highlight_state(row_id);
                            let reveal_spec = reveal_target
                                .as_ref()
                                .filter(|(tid, _)| *tid == row_id)
                                .and_then(|(_, spec)| spec.as_ref());
                            let writing = thread
                                .writing()
                                .filter(|w| w.turn == row_id)
                                .cloned();
                            let salt = thread.salt.with(row_id);
                            let agent = thread.harness().label();
                            let supports_queue_controls = thread.supports_queue_controls();
                            let is_comment_active = active_comment_turn == Some(row_id);
                            let can_edit = !elsewhere && thread.can_edit_turn(row_id, now_ms);
                            let is_editing_this = editing_turn == Some(row_id);
                            let turn_threads = comments_by_turn
                                .get(&row_id)
                                .map(Vec::as_slice)
                                .unwrap_or(&[]);
                            let turn_draft = draft_comment_anchor
                                .as_ref()
                                .filter(|a| a.turn_id() == Some(row_id));

                            let turn_top = ui.cursor().min.y;
                            if !thread.rows()[idx].view.from_task {
                                marks.push(MarkerEntry {
                                    row_idx: idx,
                                    turn_id: row_id,
                                    turn_num,
                                    content_y: (turn_top - content_origin_y).max(0.0),
                                });
                            }
                            let turn_out = {
                                let row = thread.row_mut(idx);
                                paint_turn(
                                    ui,
                                    ds,
                                    row,
                                    &pictures,
                                    state,
                                    writing.as_ref(),
                                    following,
                                    elsewhere,
                                    supports_queue_controls,
                                    next_up,
                                    can_edit,
                                    is_editing_this,
                                    is_bookmarked,
                                    now_ms,
                                    now_s,
                                    col_w,
                                    salt,
                                    agent,
                                    is_comment_active,
                                    turn_threads,
                                    turn_draft,
                                    focused_comment_thread,
                                    arrival_state.as_ref(),
                                    reveal_spec,
                                )
                            };
                            if let Some(act) = turn_out.action {
                                hover_action = Some(act);
                            }
                            if let Some(ct_id) = turn_out.clicked_comment_thread {
                                clicked_reply_strip = Some((row_id, ct_id));
                            }

                            // Narrow inline collapsible drawer (`TC4`) OR compact reply strip (`TC2`).
                            let show_inline = !wide_sidecar_capable
                                && comments_state.inline_expanded_turn == Some(row_id);
                            if show_inline {
                                let inline_out = comments::paint_inline_turn_comments(
                                    comments_state,
                                    ui,
                                    ds,
                                    thread_id,
                                    row_id,
                                    turn_num,
                                    col_w,
                                    current_user,
                                );
                                if let Some(w) = inline_out.write {
                                    output.comment_writes.push(w);
                                }
                                if let Some(q) = inline_out.stage_quote {
                                    comments_state.stage_quote(thread_id, q);
                                }
                            } else if !turn_threads.is_empty() {
                                let (clicked, hovered) = paint_turn_reply_strip(
                                    ui,
                                    ds,
                                    col_w,
                                    row_id,
                                    turn_threads,
                                    is_comment_active,
                                    now_ms,
                                );
                                if hovered {
                                    comments_state.hovered_turn_thread = Some(row_id);
                                }
                                if clicked {
                                    if let Some(first_ct) = turn_threads.first() {
                                        clicked_reply_strip = Some((row_id, first_ct.id));
                                    }
                                }
                            }

                            let turn_bottom = ui.cursor().min.y;
                            thread.row_mut(idx).area = Rect::from_min_max(
                                pos2(col_left, turn_top),
                                pos2(col_left + col_w, turn_bottom),
                            );
                            if reveal_target.as_ref().is_some_and(|(tid, _)| *tid == row_id) {
                                let target_rect = turn_out.exact_reveal_rect.unwrap_or_else(|| {
                                    Rect::from_min_max(
                                        pos2(col_left, turn_top),
                                        pos2(col_left + col_w, turn_bottom),
                                    )
                                });
                                port.reveal_with(target_rect, Some(RevealPlacement::Center));
                                revealed_now = true;
                            }

                            if idx + 1 < n_rows {
                                ui.add_space(TURN_GAP);
                            }
                        }

                        ui.add_space(18.0);
                    });
                });
            });

        scroll_out_at_bottom = sv.offset >= sv.limit - 4.0;
        scroll_offset = sv.offset;
        scroll_view_h = sv.view.height();
    });
    ui.ctx()
        .data_mut(|d| d.insert_temp(scroll_measured_key, true));

    let mut sought_this_frame = false;
    if let Some(geom) = rail_geom {
        if let Some(target_offset) = paint_thread_marker_rail(
            ui,
            ds,
            thread,
            turns_rect,
            &geom,
            &marks,
            scroll_offset,
            scroll_view_h,
            marker_steps,
        ) {
            ui.ctx()
                .data_mut(|d| d.insert_temp(seek_offset_key, target_offset));
            thread.set_following(false);
            sought_this_frame = true;
            ui.ctx().request_repaint();
        }
    }

    if revealed_now {
        thread.take_reveal_target();
        thread.set_following(false);
    } else if !sought_this_frame && pending_seek_offset.is_none() && reveal_target.is_none() {
        thread.set_following(scroll_out_at_bottom);
    }

    if let Some(act) = hover_action {
        match act {
            TurnHoverAction::Comment { turn_id, quote, quote_offset, range_anchor } => {
                if let Some(anchor) = range_anchor {
                    comments_state.start_thread_range_comment(
                        thread_id,
                        anchor,
                        wide_sidecar_capable,
                    );
                } else {
                    comments_state.open_or_start_turn_comment(
                        thread_id,
                        turn_id,
                        &quote,
                        quote_offset,
                        wide_sidecar_capable,
                    );
                }
                ui.ctx().request_repaint();
            }
            TurnHoverAction::CopyLink { turn_id, text_fragment } => {
                queue.push(Action::CopyThreadMessageLink {
                    thread_id,
                    turn_id,
                    text_fragment,
                });
            }
            TurnHoverAction::Edit { turn_id } => {
                thread.begin_edit(turn_id, composer_id);
                ui.ctx().request_repaint();
            }
            TurnHoverAction::ToggleBookmark { turn_id } => {
                thread.bookmark(turn_id);
                ui.ctx().request_repaint();
            }
            TurnHoverAction::SendNow => {
                thread.send_now();
                ui.ctx().request_repaint();
            }
            TurnHoverAction::Unsend { turn_id } => {
                thread.unsend(turn_id);
                ui.ctx().request_repaint();
            }
        }
    }
    if let Some((turn_id, comment_thread_id)) = clicked_reply_strip {
        if wide_sidecar_capable {
            comments_state.open_thread(thread_id, comment_thread_id);
        } else {
            comments_state.open_thread(thread_id, comment_thread_id);
            comments_state.inline_expanded_turn = Some(turn_id);
        }
        ui.ctx().request_repaint();
    }

    if any_running {
        ui.ctx().request_repaint_after(Duration::from_millis(40));
    }
    if let Some(pid) = open_parent {
        queue.push(Action::OpenFile(pid));
    }
    if pick_folder_from_empty {
        thread.pick_folder();
    }

    // Drain any vault links clicked inside Markdown answers.
    for (id, heading, new_tab) in ui.ctx().pop_open_files() {
        queue.push(Action::FollowVaultLink { id, heading, new_tab });
    }

    // 4. Editing, background tasks, queued & error strips directly above the dock.
    if strips_h > 0.0 {
        let strips_rect = Rect::from_min_size(pos2(col_left, strips_top), vec2(col_w, strips_h));
        paint_status_strips(ui, ds, thread, &running_tasks, strips_rect);
    }

    // 5. Bottom dock: DS Composer (host / unstarted) or DS Fork Bar (other device).
    match host {
        Host::Elsewhere { by, .. } => {
            paint_fork_dock(ui, ds, thread, dock_rect, &by);
        }
        Host::Nobody | Host::Here => {
            paint_composer_dock(
                ui,
                ds,
                thread,
                comments_state,
                dock_rect,
                text_h,
                composer_id,
                send_pressed,
            );
            thread.composer_mut().show_completions(ui);
        }
    }

    // 6. Full-command `S3` DS review modal when reviewing an elided or multi-line approval.
    if thread.reviewing().is_some() {
        paint_approval_review_modal(ui, ds, thread, rect);
    }

    output
}

/// Safe read-only rendering when a `.comment-<uuid>.thread` file is opened directly as a tab.
fn paint_standalone_comment_thread(
    ui: &mut Ui, ds: &DesktopDs, thread: &Thread, rect: Rect, col_left: f32, col_w: f32,
    current_user: &str,
) {
    let buf = thread.buffer();
    let amber = comments::warm_amber(ds);
    let now_ms = Local::now().timestamp_millis();

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        ScrollView::vertical(&ds.cs, ds.el(), thread.salt.with("ds_comment_thread_scroll"))
            .extent(Extent::Fill)
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Open, Edge::Open)
            .tail(false)
            .show(ui, |ui, _| {
                ui.add_space(24.0);
                let pad_left = (col_left - rect.left()).max(0.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    if pad_left > 0.0 {
                        ui.add_space(pad_left);
                    }
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                        let status = if buf.is_resolved() {
                            "Comment thread · Resolved"
                        } else {
                            "Comment thread"
                        };
                        paint_role(
                            ui,
                            &ds.cs,
                            TextRole::Kicker,
                            Ink::Secondary,
                            Some(Weight::Strong),
                            status,
                            col_w,
                            1,
                        );
                        ui.add_space(10.0);

                        if let Some(anchor) = buf.anchor() {
                            if !anchor.quote.is_empty() {
                                let (qr, _) =
                                    ui.allocate_exact_size(vec2(col_w, 22.0), Sense::hover());
                                ui.painter().vline(
                                    qr.left() + 1.0,
                                    (qr.top() + 2.0)..=(qr.bottom() - 2.0),
                                    Stroke::new(2.0, amber),
                                );
                                let q = format!("\"{}\"", anchor.quote);
                                let (sh, m) = prepare_custom(
                                    ui.ctx(),
                                    &q,
                                    13.0,
                                    18.0,
                                    Weight::Regular,
                                    ds.cs.neutral.text_low(),
                                    (col_w - 14.0).max(60.0),
                                    1,
                                    false,
                                    false,
                                );
                                paint_on_baseline(
                                    ui.painter(),
                                    sh,
                                    m,
                                    qr.left() + 10.0,
                                    qr.center().y + m.ascender_h * 0.5,
                                );
                                ui.add_space(16.0);
                            }
                        }

                        for (idx, msg) in buf.messages().into_iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(14.0);
                            }
                            let cm = CommentMessage {
                                id: msg.line.id,
                                author: msg.line.by.clone(),
                                timestamp_ms: msg.line.ts,
                                body: msg.text.to_string(),
                            };
                            comments::paint_comment_bubble(
                                ui,
                                ds,
                                col_w,
                                &cm,
                                current_user,
                                now_ms,
                            );
                        }
                        ui.add_space(24.0);
                    });
                });
            });
    });
}

fn paint_empty_state(
    ui: &mut Ui, ds: &DesktopDs, col_w: f32, dir: Option<&std::path::Path>, elsewhere: bool,
    harness: Harness,
) -> bool {
    let mut pick_clicked = false;
    ui.add_space(28.0);
    let (icon_r, _) = ui.allocate_exact_size(vec2(col_w, 42.0), Sense::hover());
    paint_file_icon(
        ui,
        pos2(icon_r.left() + 18.0, icon_r.center().y),
        34.0,
        FileIcon::Thread,
        FileIconVariant::LayeredSvg,
        ds.el().file_icon_palette,
        &ds.cs,
    );
    ui.add_space(10.0);
    paint_role(
        ui,
        &ds.cs,
        TextRole::Heading,
        Ink::Primary,
        Some(Weight::Strong),
        if harness.hosted() { "Start a coding thread" } else { "Start a thread" },
        col_w,
        1,
    );
    ui.add_space(6.0);
    paint_role(
        ui,
        &ds.cs,
        TextRole::Ui,
        Ink::Secondary,
        None,
        &match harness.hosted() {
            true => format!("Run a {} session on this device. Anyone with this thread can follow progress live in Lockbook and fork to continue on their own machine.", harness.label()),
            // Lockbook's own keeps its session in the thread, so there's no device to be on
            false => "Lockbook's own agent works on the notes in this folder, with a model set up in this vault. Anyone with this thread can follow along and send to it, from any device.".to_string(),
        },
        col_w.min(540.0),
        3,
    );
    if !elsewhere && dir.is_none() {
        ui.add_space(14.0);
        let resp = Button::secondary(&ds.cs, "Choose working folder…")
            .style(ds.btn)
            .size(ButtonSize::Default)
            .ground(SurfaceGround::Canvas)
            .icon(phosphor::FOLDER_OPEN)
            .id(ui.make_persistent_id("ds_thread_empty_folder"))
            .show(ui);
        if resp.clicked() {
            pick_clicked = true;
        }
    }
    pick_clicked
}

#[allow(clippy::too_many_arguments)]
fn paint_turn(
    ui: &mut Ui, ds: &DesktopDs, row: &mut Row, pictures: &ToolPictures, state: State,
    writing: Option<&Writing>, following: bool, elsewhere: bool, supports_queue_controls: bool,
    next_up: bool, can_edit: bool, is_editing_this: bool, is_bookmarked: bool, now_ms: i64,
    now_s: f64, col_w: f32,
    salt: Id, agent: &str, is_comment_active: bool, turn_threads: &[CommentThread],
    turn_draft: Option<&CommentAnchor>, focused_comment_thread: Option<Uuid>,
    arrival_state: Option<&(f32, Option<TextFragmentSpec>)>,
    reveal_spec: Option<&TextFragmentSpec>,
) -> TurnPaintOutput {
    let el = ds.el();
    let running = state == State::Running;
    let queued = state == State::Sent;
    let turn_id = row.view.id;
    let mut out = TurnPaintOutput::default();
    let arrival_alpha = arrival_state.map_or(0.0, |(a, _)| *a);
    let arrival_spec = arrival_state.and_then(|(_, s)| s.as_ref());

    // Pre-allocate a background shape slot so `TC4`'s warm-amber deep-link arrival wash
    // renders cleanly BEHIND the turn's answer (or prompt if unanswered) when falling back
    // to a whole-turn highlight.
    let wash_slot = if arrival_alpha > 0.001 {
        Some(ui.painter().add(Shape::Noop))
    } else {
        None
    };

    // --- 1. Human Prompt Attribution + Selectable Compact Bubble (or Task Notice) ---
    let (row_r, bubble_r) = if row.view.from_task {
        let (nr, _) = ui.allocate_exact_size(vec2(col_w, 24.0), Sense::hover());
        let cy = nr.center().y;
        let label = if row.view.prompt.trim().is_empty() {
            "Background task finished".to_string()
        } else {
            format!("Background task · {}", row.view.prompt.lines().next().unwrap_or_default())
        };
        let (n_sh, n_m) = prepare_custom(
            ui.ctx(),
            &label,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Strong,
            ds.cs.muted_text,
            (col_w - 20.0).max(80.0),
            1,
            false,
            false,
        );
        paint_icon_centered(
            ui.painter(),
            pos2(nr.left() + 7.0, cy),
            phosphor::CLOCK,
            12.0,
            el.icon_style,
            ds.cs.muted_text,
        );
        paint_on_baseline(ui.painter(), n_sh, n_m, nr.left() + 18.0, cy + n_m.ascender_h * 0.5);
        ui.add_space(12.0);
        (nr, nr)
    } else {
        let meta_h = 16.0;
        let (meta_r, _) = ui.allocate_exact_size(vec2(col_w, meta_h), Sense::hover());
        let meta_cy = meta_r.center().y;

        let sender = (!row.view.by.is_empty()).then(|| format!("@{}", row.view.by));
        let time_str = clock(row.view.started);
        let time_suffix = if !time_str.is_empty() {
            Some(if sender.is_some() { format!(" · {time_str}") } else { time_str })
        } else {
            None
        };

        let sender_shaped = sender.as_deref().map(|s| {
            prepare_custom(
                ui.ctx(),
                s,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Strong,
                ds.cs.neutral.text_low(),
                (col_w * 0.5).max(80.0),
                1,
                false,
                false,
            )
        });
        let time_shaped = time_suffix.as_deref().map(|t| {
            prepare_custom(
                ui.ctx(),
                t,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                ds.cs.muted_text,
                (col_w * 0.5).max(80.0),
                1,
                false,
                false,
            )
        });

        let sender_w = sender_shaped
            .as_ref()
            .map_or(0.0, |(_, m)| m.box_rect.width());
        let time_w = time_shaped
            .as_ref()
            .map_or(0.0, |(_, m)| m.box_rect.width());
        let text_total_w = sender_w + time_w;
        let mut meta_x = (meta_r.right() - 2.0 - text_total_w).max(meta_r.left());
        let meta_hit_left = if running { (meta_x - 16.0).max(meta_r.left()) } else { meta_x };

        if is_bookmarked {
            let bm_center_x = (meta_hit_left - 9.0).max(meta_r.left() + 7.0);
            let bm_rect = Rect::from_center_size(pos2(bm_center_x, meta_cy), vec2(16.0, 16.0));
            let bm_resp = ui.interact(bm_rect, salt.with("ds_prompt_bookmarked"), Sense::click());
            if bm_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                ui.painter().rect_filled(
                    bm_rect,
                    CornerRadius::same(4),
                    ds.cs.neutral.ui_bg_hover(),
                );
            }
            paint_icon_centered(
                ui.painter(),
                bm_rect.center(),
                BOOKMARK_SIMPLE,
                11.5,
                IconStyle::Duotone,
                ds.cs.accent().solid(),
            );
            ds::show_tooltip(ui.ctx(), ds, &bm_resp, "Bookmarked · click to remove", None);
            if bm_resp.clicked() {
                out.action = Some(TurnHoverAction::ToggleBookmark { turn_id });
            }
        }

        if running {
            paint_spinner(
                ui.painter(),
                pos2((meta_x - 10.5).max(meta_r.left() + 4.5), meta_cy),
                4.5,
                now_s,
                ds.cs.accent().solid(),
                ds.cs.neutral.border_subtle(),
            );
        }
        if let Some((s_sh, s_m)) = sender_shaped {
            paint_on_baseline(ui.painter(), s_sh, s_m, meta_x, meta_cy + s_m.ascender_h * 0.5);
            meta_x += s_m.box_rect.width();
        }
        if let Some((t_sh, t_m)) = time_shaped {
            paint_on_baseline(ui.painter(), t_sh, t_m, meta_x, meta_cy + t_m.ascender_h * 0.5);
        }
        let meta_hit_r = Rect::from_min_max(pos2(meta_hit_left, meta_r.top()), meta_r.max);
        let meta_resp = ui.interact(meta_hit_r, salt.with("ds_prompt_meta"), Sense::hover());

        ui.add_space(PROMPT_META_GAP);

        let max_bubble_w = prompt_bubble_max(col_w);
        let max_text_w = (max_bubble_w - PROMPT_PAD_X * 2.0).max(80.0);
        let prompt_text = row.view.prompt.as_str();
        let inner_w = if prompt_needs_block_width(prompt_text) {
            max_text_w
        } else {
            let (_, p_m) = prepare_custom(
                ui.ctx(),
                prompt_text,
                TextRole::Prose.size(),
                22.0,
                Weight::Regular,
                ds.cs.neutral.text_high(),
                max_text_w,
                32,
                false,
                false,
            );
            (p_m.box_rect.width().ceil() + 4.0).clamp(24.0, max_text_w)
        };

        let prompt_spans = build_comment_spans(
            prompt_text,
            turn_threads,
            turn_draft,
            focused_comment_thread,
        );
        row.prompt.set_comment_spans(prompt_spans);
        let prompt_h = row.prompt.height(prompt_text, inner_w).max(20.0);
        let bubble_w = prompt_bubble_width(col_w, inner_w);
        let bubble_h = PROMPT_PAD_Y + prompt_h + PROMPT_PAD_Y;
        let (row_r, _) = ui.allocate_exact_size(vec2(col_w, bubble_h), Sense::hover());
        let bubble_r = Rect::from_min_max(pos2(row_r.right() - bubble_w, row_r.top()), row_r.max);

        // Plate: the surface's own shadow, fill and edge (with accent border while editing)
        let radius = el.corner.surface_radius();
        let corners = CornerRadius::same(radius.round() as u8);
        el.surface.paint_shadow(ui.painter(), bubble_r, radius, &ds.cs);
        ui.painter()
            .rect_filled(bubble_r, corners, el.surface.card_fill(&ds.cs));
        if is_editing_this {
            ui.painter().rect_stroke(
                bubble_r,
                corners,
                Stroke::new(1.5, ds.cs.accent().solid()),
                StrokeKind::Inside,
            );
        } else {
            let stroke = el.surface.stroke(ds.cs.neutral.border_subtle());
            if stroke.width > 0.0 {
                ui.painter()
                    .rect_stroke(bubble_r, corners, stroke, StrokeKind::Inside);
            }
        }

        let prompt_rect = Rect::from_min_size(
            pos2(bubble_r.left() + PROMPT_PAD_X, bubble_r.top() + PROMPT_PAD_Y),
            vec2(inner_w, prompt_h),
        );
        if ui.is_rect_visible(bubble_r) {
            let mut prompt_ui = ui.new_child(UiBuilder::new().max_rect(prompt_rect));
            row.prompt.show(
                &mut prompt_ui,
                salt.with("ds_prompt_md"),
                prompt_text,
                prompt_rect.min,
                inner_w,
            );
            if let Some(ct_id) = row.prompt.clicked_comment_thread() {
                if !ct_id.is_nil() {
                    out.clicked_comment_thread = Some(ct_id);
                }
            }
        }

        if meta_resp.hovered() {
            let meta_tip = turn_meta_tooltip(&row.view, agent);
            ds::show_tooltip(ui.ctx(), ds, &meta_resp, &meta_tip, None);
        }

        // Hover / selection pill (`✎ | 🔖 | 💬 | 🔗` when editable, else `🔖 | 💬 | 🔗`) to the
        // left of the right-aligned prompt plate. Stays visible while text is selected inside this
        // prompt.
        let prompt_sel_range = row.prompt.selected_byte_range();
        let prompt_pill_w = if can_edit { 108.0 } else { 82.0 };
        let prompt_pill_h = 26.0;
        let show_pill_left = bubble_r.left() - row_r.left() >= prompt_pill_w + 8.0;
        let pill_r = if show_pill_left {
            Rect::from_min_size(
                pos2(bubble_r.left() - prompt_pill_w - 8.0, bubble_r.top() + 4.0),
                vec2(prompt_pill_w, prompt_pill_h),
            )
        } else {
            Rect::from_min_size(
                pos2(bubble_r.left(), bubble_r.top() - prompt_pill_h - 4.0),
                vec2(prompt_pill_w, prompt_pill_h),
            )
        };
        let hover_zone = bubble_r.union(pill_r).expand(4.0);
        if prompt_sel_range.is_some() || ui.rect_contains_pointer(hover_zone) {
            let sel_anchor = prompt_sel_range
                .as_ref()
                .and_then(|r| CommentAnchor::from_thread_range(turn_id, prompt_text, r.clone()));
            let sel_frag = prompt_sel_range
                .as_ref()
                .and_then(|r| TextFragmentSpec::from_doc_range(prompt_text, r.clone()));
            let (quote_str, quote_offset) = match &prompt_sel_range {
                Some(r) => (prompt_text.get(r.clone()).unwrap_or(prompt_text), Some(r.start)),
                None => (prompt_text, None),
            };
            if let Some(clicked) = paint_turn_hover_pill(
                ui,
                ds,
                pill_r,
                salt.with("prompt_hover_pill"),
                turn_id,
                quote_str,
                quote_offset,
                sel_anchor,
                sel_frag,
                can_edit,
                is_bookmarked,
            ) {
                out.action = Some(clicked);
            }
        }

        // Queued turn controls directly under the prompt plate (`QUEUED · Send now · Remove`)
        if queued && supports_queue_controls {
            ui.add_space(6.0);
            let (qr, _) = ui.allocate_exact_size(vec2(col_w, 22.0), Sense::hover());
            let qcy = qr.center().y;
            let mut rx = qr.right();

            if !elsewhere {
                let (rm_sh, rm_m) = prepare_custom(
                    ui.ctx(),
                    "Remove",
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Regular,
                    ds.cs.muted_text,
                    64.0,
                    1,
                    false,
                    false,
                );
                let rm_w = rm_m.box_rect.width() + 10.0;
                let rm_r = Rect::from_center_size(pos2(rx - rm_w * 0.5, qcy), vec2(rm_w, 20.0));
                let rm_resp = ui.interact(rm_r, salt.with("ds_queued_remove"), Sense::click());
                if rm_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    ui.painter().rect_filled(
                        rm_r,
                        CornerRadius::same(5),
                        ds.cs.neutral.ui_bg_hover(),
                    );
                }
                paint_on_baseline(
                    ui.painter(),
                    rm_sh,
                    rm_m,
                    rm_r.left() + 5.0,
                    qcy + rm_m.ascender_h * 0.5,
                );
                if rm_resp.clicked() {
                    out.action = Some(TurnHoverAction::Unsend { turn_id });
                }
                rx = rm_r.left() - 6.0;

                if next_up {
                    let (sn_sh, sn_m) = prepare_custom(
                        ui.ctx(),
                        "Send now",
                        TextRole::Kicker.size(),
                        TextRole::Kicker.line_height(),
                        Weight::Strong,
                        ds.cs.accent().text_low(),
                        76.0,
                        1,
                        false,
                        false,
                    );
                    let sn_w = sn_m.box_rect.width() + 12.0;
                    let sn_r = Rect::from_center_size(pos2(rx - sn_w * 0.5, qcy), vec2(sn_w, 20.0));
                    let sn_resp = ui.interact(sn_r, salt.with("ds_queued_send_now"), Sense::click());
                    if sn_resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let sn_fill = if sn_resp.hovered() {
                        ds.cs.accent().ui_bg_hover()
                    } else {
                        ds.cs.accent().ui_bg()
                    };
                    ui.painter().rect_filled(sn_r, CornerRadius::same(5), sn_fill);
                    paint_on_baseline(
                        ui.painter(),
                        sn_sh,
                        sn_m,
                        sn_r.left() + 6.0,
                        qcy + sn_m.ascender_h * 0.5,
                    );
                    ds::show_tooltip(
                        ui.ctx(),
                        ds,
                        &sn_resp,
                        "Steer the running turn with this message now",
                        None,
                    );
                    if sn_resp.clicked() {
                        out.action = Some(TurnHoverAction::SendNow);
                    }
                    rx = sn_r.left() - 8.0;
                }
            }

            let (qk_sh, qk_m) = prepare_custom(
                ui.ctx(),
                "QUEUED",
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Strong,
                ds.cs.muted_text,
                64.0,
                1,
                false,
                false,
            );
            let qk_w = qk_m.box_rect.width() + 10.0;
            let qk_r = Rect::from_center_size(pos2(rx - qk_w * 0.5, qcy), vec2(qk_w, 18.0));
            ui.painter()
                .rect_filled(qk_r, CornerRadius::same(4), ds.cs.neutral.subtle_bg());
            paint_on_baseline(
                ui.painter(),
                qk_sh,
                qk_m,
                qk_r.left() + 5.0,
                qcy + qk_m.ascender_h * 0.5,
            );
        }

        ui.add_space(SPEAKER_HANDOFF_GAP);
        (row_r, bubble_r)
    };

    // --- 2. Agent Preamble / Collapsible Work Trace Disclosure Row (`>= 26pt` hit target) ---
    let reading = ui.rect_contains_pointer(row.trace) || !following;
    let open = row.resolve_fold_open(running, reading);

    let live = writing.filter(|w| !w.text.trim().is_empty());
    let has_remark = live.is_some() && !row.view.answer.is_empty();
    let thought = live.filter(|w| w.thinking);
    let has_work = !row.view.steps.is_empty() || has_remark || thought.is_some();

    let mut header_r = Rect::NOTHING;
    let mut fold_r = Rect::NOTHING;
    let mut model_badge_w = 0.0_f32;
    let mut trace_expanded = false;

    if !queued {
        let took = |until: i64| duration(until - row.view.started);
        let (status_label, status_ink) = match (state, &row.view.ended) {
            (State::Running, _) => {
                (format!("Working for {}", took(now_ms)), ds.cs.accent().text_low())
            }
            (State::Sent, _) => ("Queued".to_string(), ds.cs.muted_text),
            (State::Quiet, _) => {
                (format!("No word since {}", clock(row.view.last_activity)), ds.cs.muted_text)
            }
            (State::Ended(Outcome::Done), Some(end)) => {
                (format!("Worked for {}", took(end.at)), ds.cs.neutral.text_low())
            }
            (State::Ended(Outcome::Stopped), Some(end)) if end.steered() => {
                (format!("Steered after {}", took(end.at)), ds.cs.muted_text)
            }
            (State::Ended(Outcome::Stopped), Some(end)) if end.lost() => {
                (format!("Session ended after {}", took(end.at)), ds.cs.muted_text)
            }
            (State::Ended(Outcome::Stopped), Some(end)) => {
                (format!("Stopped after {}", took(end.at)), ds.cs.muted_text)
            }
            (State::Ended(Outcome::Failed), Some(end)) => {
                (format!("Failed after {}", took(end.at)), ds.cs.danger().text_low())
            }
            (State::Ended(_), _) => ("Ended".to_string(), ds.cs.muted_text),
        };

        let tool_count = row
            .view
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Tool(_)))
            .count();
        let summary_badge = if has_work && !open && tool_count > 0 {
            Some(if tool_count == 1 {
                "1 tool call".to_string()
            } else {
                format!("{tool_count} tool calls")
            })
        } else {
            None
        };

        let summary_shaped = summary_badge.as_deref().map(|s| {
            prepare_custom(
                ui.ctx(),
                s,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                ds.cs.muted_text,
                120.0,
                1,
                false,
                false,
            )
        });
        let summary_w = summary_shaped
            .as_ref()
            .map_or(0.0, |(_, sm)| 8.0 + sm.box_rect.width() + 10.0);

        let model_shaped = row.view.model.as_deref().map(|model| {
            let m_lbl = model_name(model);
            prepare_custom(
                ui.ctx(),
                &m_lbl,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                ds.cs.muted_text,
                140.0,
                1,
                false,
                false,
            )
        });

        let status_max_w =
            (col_w - if has_work { TRACE_INDENT } else { 0.0 } - summary_w - 16.0).max(80.0);
        let (fold_sh, fold_m) = prepare_custom(
            ui.ctx(),
            &status_label,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Strong,
            status_ink,
            status_max_w,
            1,
            false,
            false,
        );

        let pill_w = if has_work {
            TRACE_INDENT + fold_m.box_rect.width() + summary_w + 8.0
        } else {
            fold_m.box_rect.width()
        };
        let (alloc_header_r, _) = ui.allocate_exact_size(vec2(col_w, 26.0), Sense::hover());
        header_r = alloc_header_r;
        fold_r = Rect::from_min_size(header_r.min, vec2(pill_w.min(col_w), header_r.height()));
        let fold_resp = ui.interact(
            fold_r,
            salt.with("ds_trace_fold"),
            if has_work { Sense::click() } else { Sense::hover() },
        );

        if has_work && fold_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let rad = el.corner.control_radius(fold_r.height());
            ui.painter().rect_filled(
                fold_r,
                CornerRadius::same(rad.round() as u8),
                ds.cs.neutral.ui_bg(),
            );
        }

        let f_cy = fold_r.center().y;
        let mut fx = fold_r.left();
        if has_work {
            let glyph = if open { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
            paint_icon_centered(
                ui.painter(),
                pos2(fold_r.left() + TRACE_RAIL_OFFSET + 1.0, f_cy),
                glyph,
                11.0,
                el.icon_style,
                ds.cs.muted_text,
            );
            fx = fold_r.left() + TRACE_INDENT;
        }
        paint_on_baseline(ui.painter(), fold_sh, fold_m, fx, f_cy + fold_m.ascender_h * 0.5);
        fx += fold_m.box_rect.width() + 8.0;

        if let Some((sm_sh, sm_m)) = summary_shaped {
            let sw = sm_m.box_rect.width() + 10.0;
            let sr = Rect::from_center_size(pos2(fx + sw * 0.5, f_cy), vec2(sw, 18.0));
            ui.painter()
                .rect_filled(sr, CornerRadius::same(9), ds.cs.neutral.subtle_bg());
            paint_on_baseline(
                ui.painter(),
                sm_sh,
                sm_m,
                sr.left() + 5.0,
                f_cy + sm_m.ascender_h * 0.5,
            );
        }

        if let Some((m_sh, m_m)) = model_shaped {
            let m_w = m_m.box_rect.width();
            if fold_r.right() + 12.0 + m_w <= header_r.right() {
                model_badge_w = m_w;
                paint_on_baseline(
                    ui.painter(),
                    m_sh,
                    m_m,
                    header_r.right() - m_w,
                    f_cy + m_m.ascender_h * 0.5,
                );
            }
        }

        if has_work && fold_resp.clicked() {
            row.set_fold_chosen(!open);
        }

        // --- 3. Expanded Work Trace (vertical rail + differential rhythm + expandable tools) ---
        row.trace = Rect::NOTHING;
        trace_expanded = open && has_work;
        if trace_expanded {
            ui.add_space(TRACE_HEADER_GAP);
            let trace_top = ui.cursor().min.y;
            let trace_w = (col_w - TRACE_INDENT).max(80.0);
            let steps = &row.view.steps;
            let opened = &mut row.opened;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(TRACE_INDENT);
                ui.vertical(|ui| {
                    ui.set_width(trace_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    let mut prev_is_tool: Option<bool> = None;
                    let mut add_gap = |ui: &mut Ui, curr_is_tool: bool| {
                        if let Some(prev) = prev_is_tool {
                            ui.add_space(trace_item_gap(prev, curr_is_tool));
                        }
                        prev_is_tool = Some(curr_is_tool);
                    };

                    for (sidx, step) in steps.iter().enumerate() {
                        match step {
                            Step::Thought(text) | Step::Said(text) | Step::Note(text) => {
                                add_gap(ui, false);
                                paint_trace_prose(ui, ds, text, trace_w);
                            }
                            Step::Tool(tool) => {
                                add_gap(ui, true);
                                paint_tool_row(
                                    ui,
                                    ds,
                                    tool,
                                    opened,
                                    pictures,
                                    state == State::Running,
                                    trace_w,
                                    salt.with(("tool", sidx)),
                                );
                            }
                        }
                    }
                    if has_remark {
                        add_gap(ui, false);
                        paint_trace_prose(ui, ds, row.view.answer.as_str(), trace_w);
                    }
                    if let Some(th) = thought {
                        add_gap(ui, false);
                        paint_trace_prose(ui, ds, th.text.trim(), trace_w);
                    }
                });
            });

            let trace_bottom = ui.cursor().min.y;
            let trace_rect = Rect::from_min_max(
                pos2(fold_r.left(), trace_top),
                pos2(fold_r.left() + col_w, trace_bottom),
            );
            // Quiet 2px vertical thread rail beside the work trace
            let rail_x = fold_r.left() + TRACE_RAIL_OFFSET;
            if trace_bottom > trace_top + 4.0 {
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        pos2(rail_x, trace_top + 2.0),
                        pos2(rail_x + 2.0, trace_bottom - 2.0),
                    ),
                    CornerRadius::same(1),
                    ds.cs.neutral.border_subtle(),
                );
            }
            row.trace = trace_rect;
        }
    }

    // --- 4. Assistant Final Answer (Markdown rendered directly on canvas) ---
    let answer = match live.filter(|w| !w.thinking) {
        Some(w) => w.text.as_str(),
        None => row.view.answer.as_str(),
    };
    let mut answer_rect_opt: Option<Rect> = None;
    if !answer.trim().is_empty() {
        ui.add_space(answer_transition_gap(trace_expanded));
        let answer_spans = build_comment_spans(
            answer,
            turn_threads,
            turn_draft,
            focused_comment_thread,
        );
        row.answer.set_comment_spans(answer_spans);
        let ans_h = row.answer.height(answer, col_w);
        let (ans_r, _) = ui.allocate_exact_size(vec2(col_w, ans_h), Sense::hover());
        answer_rect_opt = Some(ans_r);
        if ui.is_rect_visible(ans_r) {
            // Painted inside a detached child Ui so nothing it lays out rewinds our
            // vertical layout cursor. Its text can be selected and copied.
            let mut md_ui = ui.new_child(UiBuilder::new().max_rect(ans_r));
            row.answer
                .show(&mut md_ui, salt.with("ds_answer"), answer, ans_r.min, col_w);
            if let Some(ct_id) = row.answer.clicked_comment_thread() {
                if !ct_id.is_nil() {
                    out.clicked_comment_thread = Some(ct_id);
                }
            }

            // Quiet 2-icon hover pill (`💬 | 🔗`): placed to the left of the model badge with a
            // `10pt` gap on the trace header row (when collapsed) or right-aligned above the
            // answer (when trace is expanded) so it NEVER covers `Fable 5.2` (`M14`).
            let ans_sel_range = row.answer.selected_byte_range();
            let pill_r =
                answer_hover_pill_rect(header_r, fold_r, model_badge_w, ans_r, trace_expanded);
            let hover_zone = ans_r.union(pill_r).expand(6.0);
            if ans_sel_range.is_some() || ui.rect_contains_pointer(hover_zone) {
                let sel_anchor = ans_sel_range
                    .as_ref()
                    .and_then(|r| CommentAnchor::from_thread_range(turn_id, answer, r.clone()));
                let sel_frag = ans_sel_range
                    .as_ref()
                    .and_then(|r| TextFragmentSpec::from_doc_range(answer, r.clone()));
                let (quote_str, quote_offset) = match &ans_sel_range {
                    Some(r) => (answer.get(r.clone()).unwrap_or(answer), Some(r.start)),
                    None => (answer, None),
                };
                if let Some(clicked) = paint_turn_hover_pill(
                    ui,
                    ds,
                    pill_r,
                    salt.with("answer_hover_pill"),
                    turn_id,
                    quote_str,
                    quote_offset,
                    sel_anchor,
                    sel_frag,
                    false,
                    is_bookmarked,
                ) {
                    out.action = Some(clicked);
                }
            }
        }
    }

    // Resolve exact W3C Text-Fragment span rects inside answer (preferred) or prompt for reveal
    // and arrival highlighting.
    let resolve_span_rects = |spec: &TextFragmentSpec| -> Vec<Rect> {
        if !answer.trim().is_empty() {
            if let Some(range) = spec.resolve(answer) {
                let rects = row.answer.byte_range_rects(range);
                if !rects.is_empty() {
                    return rects;
                }
            }
        }
        if !row.view.from_task && !row.view.prompt.is_empty() {
            if let Some(range) = spec.resolve(&row.view.prompt) {
                let rects = row.prompt.byte_range_rects(range);
                if !rects.is_empty() {
                    return rects;
                }
            }
        }
        Vec::new()
    };

    if let Some(spec) = reveal_spec {
        let rects = resolve_span_rects(spec);
        if let Some(first) = rects.first().copied() {
            let union = rects.iter().skip(1).fold(first, |acc, r| acc.union(*r));
            out.exact_reveal_rect = Some(union.expand2(vec2(8.0, 12.0)));
        }
    }

    // Active / hovered comment thread: crisp `2px` warm-amber left rail alongside the turn (`TC2`).
    let focus_rect = answer_rect_opt.unwrap_or(bubble_r);
    if is_comment_active && focus_rect.is_positive() {
        let amber = comments::warm_amber(ds);
        let rail_x = (row_r.left() - 8.0).max(ui.clip_rect().left() + 2.0);
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(rail_x, focus_rect.top()),
                pos2(rail_x + 2.0, focus_rect.bottom()),
            ),
            CornerRadius::same(1),
            amber,
        );
    }

    // Deep-link `#msg=<turn_id>[:~:text=…]` arrival wash: highlight the exact matched text range
    // when a Text-Fragment resolves, otherwise fall back cleanly to cradling the whole turn (`TC4`).
    if let Some(slot) = wash_slot {
        let amber = ds.cs.scale(Hue::Yellow).solid();
        let exact_rects = arrival_spec.map(resolve_span_rects).unwrap_or_default();
        if !exact_rects.is_empty() {
            let cr = CornerRadius::same(3);
            for span_r in exact_rects {
                let pad = span_r.expand2(vec2(2.0, 1.0));
                ui.painter()
                    .rect_filled(pad, cr, amber.gamma_multiply(0.24 * arrival_alpha));
                ui.painter().hline(
                    pad.left()..=pad.right(),
                    pad.bottom(),
                    Stroke::new(1.5, amber.gamma_multiply(0.80 * arrival_alpha)),
                );
            }
        } else if focus_rect.is_positive() {
            let cradle = focus_rect.expand2(vec2(10.0, 4.0));
            let cr = CornerRadius::same(8);
            ui.painter().set(
                slot,
                Shape::Vec(vec![
                    Shape::rect_filled(cradle, cr, amber.gamma_multiply(0.11 * arrival_alpha)),
                    Shape::rect_stroke(
                        cradle,
                        cr,
                        Stroke::new(1.0, amber.gamma_multiply(0.65 * arrival_alpha)),
                        StrokeKind::Inside,
                    ),
                ]),
            );
        }
    }

    // --- 5. Failure detail (DS AccentRail danger callout) ---
    let detail = row.view.ended.as_ref().and_then(|end| end.detail.as_deref());
    if let (State::Ended(Outcome::Failed), Some(detail)) = (state, detail) {
        ui.add_space(8.0);
        Callout::new(StatusTone::Danger, "Turn failed")
            .body(detail)
            .show(ui, &ds.cs, ds.btn, ds.feedback, col_w);
    }

    out
}

/// Position the answer's `🔖 | 💬 | 🔗` hover pill so it NEVER overlaps the right-aligned
/// model badge on the trace header row (`M14`):
/// - Collapsed trace: left of the model badge with a `10pt` gap on `header_r` (falling back
///   to the bottom-right edge of the answer if the column is too narrow).
/// - Expanded trace: right-aligned cleanly above `ans_r` (well below `header_r`).
fn answer_hover_pill_rect(
    header_r: Rect, fold_r: Rect, model_badge_w: f32, ans_r: Rect, trace_expanded: bool,
) -> Rect {
    let pill_w = 82.0;
    let pill_h = 26.0;
    if trace_expanded {
        return Rect::from_min_size(
            pos2(ans_r.right() - pill_w, ans_r.top() - pill_h - 4.0),
            vec2(pill_w, pill_h),
        );
    }
    let right_edge = if model_badge_w > 0.0 {
        header_r.right() - model_badge_w - 10.0
    } else {
        header_r.right()
    };
    let pill_left = right_edge - pill_w;
    if pill_left >= fold_r.right() + 8.0 {
        Rect::from_min_size(
            pos2(pill_left, header_r.center().y - pill_h * 0.5),
            vec2(pill_w, pill_h),
        )
    } else {
        Rect::from_min_size(pos2(ans_r.right() - pill_w, ans_r.bottom() + 4.0), vec2(pill_w, pill_h))
    }
}

/// Quiet 3- or 4-icon hover pill (`[✎ Edit |] 🔖 Bookmark | 💬 Comment | 🔗 Copy link`) using DS
/// surface styling (`TC1`/`TC2`).
#[allow(clippy::too_many_arguments)]
fn paint_turn_hover_pill(
    ui: &mut Ui, ds: &DesktopDs, pill_r: Rect, id: Id, turn_id: Uuid, quote: &str,
    quote_offset: Option<usize>, range_anchor: Option<CommentAnchor>,
    text_fragment: Option<TextFragmentSpec>, show_edit: bool, is_bookmarked: bool,
) -> Option<TurnHoverAction> {
    let el = ds.el();
    let cr = CornerRadius::same(7);
    let fill = el.surface.card_fill(&ds.cs);
    ui.painter().rect_filled(pill_r, cr, fill);
    ui.painter().rect_stroke(
        pill_r,
        cr,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );

    let has_selection = text_fragment.is_some();
    let slots = if show_edit { 4.0 } else { 3.0 };
    let slot_w = pill_r.width() / slots;
    let mut x = pill_r.left();

    let edit_resp = if show_edit {
        let er = Rect::from_min_size(pos2(x, pill_r.top()), vec2(slot_w, pill_r.height()));
        let resp = ui.interact(er, id.with("edit"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(er.shrink(2.0), CornerRadius::same(5), ds.cs.neutral.ui_bg_hover());
        }
        paint_icon_centered(
            ui.painter(),
            er.center(),
            phosphor::PENCIL,
            13.0,
            el.icon_style,
            if resp.hovered() { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() },
        );
        ds::show_tooltip(ui.ctx(), ds, &resp, "Edit message & rewind", None);
        x = er.right();
        ui.painter().vline(
            x,
            (pill_r.top() + 5.0)..=(pill_r.bottom() - 5.0),
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
        Some(resp)
    } else {
        None
    };

    let bookmark_r = Rect::from_min_size(pos2(x, pill_r.top()), vec2(slot_w, pill_r.height()));
    let bookmark_resp = ui.interact(bookmark_r, id.with("bookmark"), Sense::click());
    if bookmark_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter().rect_filled(
            bookmark_r.shrink(2.0),
            CornerRadius::same(5),
            ds.cs.neutral.ui_bg_hover(),
        );
    }
    paint_icon_centered(
        ui.painter(),
        bookmark_r.center(),
        BOOKMARK_SIMPLE,
        13.0,
        if is_bookmarked { IconStyle::Duotone } else { el.icon_style },
        if is_bookmarked {
            ds.cs.accent().solid()
        } else if bookmark_resp.hovered() {
            ds.cs.neutral.text_high()
        } else {
            ds.cs.neutral.text_low()
        },
    );
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &bookmark_resp,
        if is_bookmarked { "Remove bookmark" } else { "Bookmark turn" },
        None,
    );
    x = bookmark_r.right();
    ui.painter().vline(
        x,
        (pill_r.top() + 5.0)..=(pill_r.bottom() - 5.0),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let left_r = Rect::from_min_size(pos2(x, pill_r.top()), vec2(slot_w, pill_r.height()));
    let mid_x = left_r.right();
    let right_r = Rect::from_min_max(pos2(mid_x, pill_r.top()), pill_r.max);

    let comment_resp = ui.interact(left_r, id.with("comment"), Sense::click());
    let link_resp = ui.interact(right_r, id.with("link"), Sense::click());
    if comment_resp.hovered() || link_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    if comment_resp.hovered() {
        ui.painter().rect_filled(
            left_r.shrink(2.0),
            CornerRadius::same(5),
            ds.cs.neutral.ui_bg_hover(),
        );
    }
    if link_resp.hovered() {
        ui.painter().rect_filled(
            right_r.shrink(2.0),
            CornerRadius::same(5),
            ds.cs.neutral.ui_bg_hover(),
        );
    }

    // Subtle hairline divider between comment and link icons.
    ui.painter().vline(
        mid_x,
        (pill_r.top() + 5.0)..=(pill_r.bottom() - 5.0),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    paint_icon_centered(
        ui.painter(),
        left_r.center(),
        phosphor::CHAT,
        13.0,
        el.icon_style,
        if comment_resp.hovered() || has_selection {
            ds.cs.neutral.text_high()
        } else {
            ds.cs.neutral.text_low()
        },
    );
    paint_icon_centered(
        ui.painter(),
        right_r.center(),
        phosphor::LINK,
        13.0,
        el.icon_style,
        if link_resp.hovered() || has_selection {
            ds.cs.accent().text_low()
        } else {
            ds.cs.neutral.text_low()
        },
    );

    ds::show_tooltip(
        ui.ctx(),
        ds,
        &comment_resp,
        if has_selection { "Comment on selection" } else { "Comment" },
        None,
    );
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &link_resp,
        if has_selection { "Copy link to selection" } else { "Copy link to message" },
        None,
    );

    if edit_resp.is_some_and(|r| r.clicked()) {
        Some(TurnHoverAction::Edit { turn_id })
    } else if bookmark_resp.clicked() {
        Some(TurnHoverAction::ToggleBookmark { turn_id })
    } else if comment_resp.clicked() {
        Some(TurnHoverAction::Comment {
            turn_id,
            quote: quote.to_string(),
            quote_offset,
            range_anchor,
        })
    } else if link_resp.clicked() {
        Some(TurnHoverAction::CopyLink { turn_id, text_fragment })
    } else {
        None
    }
}

/// Slack-style compact avatar reply strip beneath a commented turn (`TC2`):
/// overlapping canonical `username_color` `O1` mini-avatars + `N comments · @last_author · 2m ago ›`.
fn paint_turn_reply_strip(
    ui: &mut Ui, ds: &DesktopDs, col_w: f32, turn_id: Uuid, threads: &[CommentThread],
    active: bool, now_ms: i64,
) -> (bool, bool) {
    let mut participants: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total_messages = 0usize;
    let mut latest_author = String::new();
    let mut latest_ts = 0i64;

    for t in threads {
        for m in &t.messages {
            total_messages += 1;
            let key = m.author.to_ascii_lowercase();
            if seen.insert(key) {
                participants.push(m.author.clone());
            }
            if m.timestamp_ms >= latest_ts {
                latest_ts = m.timestamp_ms;
                latest_author = m.author.clone();
            }
        }
    }
    if total_messages == 0 {
        total_messages = threads.len();
    }

    let count_lbl = if total_messages == 1 {
        "1 comment".to_string()
    } else {
        format!("{total_messages} comments")
    };
    let ago = if latest_ts > 0 {
        let short = comments::relative_time_short(latest_ts, now_ms);
        if short == "now" { "just now".to_string() } else { format!("{short} ago") }
    } else {
        String::new()
    };
    let tail_lbl = match (!latest_author.is_empty(), !ago.is_empty()) {
        (true, true) => format!(" · {latest_author} · {ago}"),
        (true, false) => format!(" · {latest_author}"),
        (false, true) => format!(" · {ago}"),
        (false, false) => String::new(),
    };

    let (c_sh, c_m) = prepare_custom(
        ui.ctx(),
        &count_lbl,
        12.0,
        16.0,
        Weight::Strong,
        ds.cs.accent().text_low(),
        140.0,
        1,
        false,
        false,
    );
    let t_shaped = (!tail_lbl.is_empty()).then(|| {
        prepare_custom(
            ui.ctx(),
            &tail_lbl,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            (col_w - 200.0).max(80.0),
            1,
            false,
            false,
        )
    });

    let avatar_count = participants.len().min(3);
    let avatar_r = 8.0;
    let avatar_step = 13.0;
    let avatars_w = if avatar_count > 0 {
        avatar_r * 2.0 + (avatar_count - 1) as f32 * avatar_step + 8.0
    } else {
        0.0
    };
    let tail_w = t_shaped.as_ref().map_or(0.0, |(_, m)| m.box_rect.width());
    let pad_l = 8.0;
    let pad_r = 10.0;
    let chevron_w = 14.0;
    let pill_w = (pad_l + avatars_w + c_m.box_rect.width() + tail_w + 6.0 + chevron_w + pad_r)
        .min(col_w);
    let pill_h = 28.0;

    ui.add_space(10.0);
    let (row_r, _) = ui.allocate_exact_size(vec2(col_w, pill_h), Sense::hover());
    let pill_r = Rect::from_min_size(row_r.min, vec2(pill_w, pill_h));
    let resp = ui.interact(pill_r, Id::unique(("tc2_reply_strip", turn_id)), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let cr = CornerRadius::same(12);
    let bg = if active || resp.hovered() {
        ds.cs.accent().subtle_bg()
    } else {
        ds.cs.neutral.subtle_bg().gamma_multiply(0.65)
    };
    let border = if active || resp.hovered() {
        ds.cs.accent().border_subtle()
    } else {
        ds.cs.neutral.border_subtle()
    };
    ui.painter().rect_filled(pill_r, cr, bg);
    ui.painter()
        .rect_stroke(pill_r, cr, Stroke::new(STROKE_HAIRLINE, border), StrokeKind::Inside);

    let cy = pill_r.center().y;
    let mut x = pill_r.left() + pad_l;
    for (i, user) in participants.iter().take(3).enumerate() {
        let cx = x + avatar_r + i as f32 * avatar_step;
        comments::paint_user_ring_avatar(ui, ds, pos2(cx, cy), avatar_r, user);
    }
    x += avatars_w;

    paint_on_baseline(ui.painter(), c_sh, c_m, x, cy + c_m.ascender_h * 0.5);
    x += c_m.box_rect.width();

    if let Some((t_sh, t_m)) = t_shaped {
        paint_on_baseline(ui.painter(), t_sh, t_m, x, cy + t_m.ascender_h * 0.5);
    }

    paint_icon_centered(
        ui.painter(),
        pos2(pill_r.right() - pad_r - 2.0, cy),
        phosphor::CARET_RIGHT,
        11.0,
        ds.el().icon_style,
        if active || resp.hovered() { ds.cs.accent().text_low() } else { ds.cs.muted_text },
    );

    (resp.clicked(), resp.hovered())
}

fn paint_trace_prose(ui: &mut Ui, ds: &DesktopDs, text: &str, width: f32) {
    let cleaned = comments::strip_inline_markdown(text);
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &cleaned,
        13.0,
        19.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        width,
        24,
        false,
        false,
    );
    let (r, _) = ui.allocate_exact_size(vec2(width, m.box_rect.height().max(18.0)), Sense::hover());
    paint_on_baseline(ui.painter(), sh, m, r.left(), r.top() + m.ascender_h);
}

#[allow(clippy::too_many_arguments)]
fn paint_tool_row(
    ui: &mut Ui, ds: &DesktopDs, tool: &Tool, opened: &mut HashSet<String>,
    pictures: &ToolPictures, turn_running: bool, width: f32, salt: Id,
) {
    let el = ds.el();
    let has_more = tool.has_more();
    let is_open = has_more && opened.contains(&tool.id);
    let verb = if turn_running { tool.verb() } else { tool.verb_after() };
    let (badge_bg, badge_ink) = if tool.failed || tool.refused() {
        (ds.cs.danger().ui_bg(), ds.cs.danger().text_low())
    } else if turn_running && !tool.done {
        (ds.cs.accent().ui_bg(), ds.cs.accent().text_low())
    } else {
        (ds.cs.neutral.ui_bg(), ds.cs.neutral.text_low())
    };

    let (v_sh, v_m) = prepare_custom(
        ui.ctx(),
        &verb,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        badge_ink,
        120.0,
        1,
        false,
        false,
    );
    let v_pill_w = v_m.box_rect.width() + 12.0;

    // Diff count pills (`+6` green, `−3` red) + optional Refused / Background badges
    let mut diffs: Vec<(String, Color32, Color32)> = Vec::new();
    if let Some(added) = tool.added.filter(|&n| n > 0) {
        let g = ds.cs.scale(Hue::Green);
        diffs.push((format!("+{added}"), g.subtle_bg(), g.text_low()));
    }
    if let Some(removed) = tool.removed.filter(|&n| n > 0) {
        let r = ds.cs.scale(Hue::Red);
        diffs.push((format!("−{removed}"), r.subtle_bg(), r.text_low()));
    }
    if tool.refused() {
        let r = ds.cs.danger();
        diffs.push(("Refused".into(), r.subtle_bg(), r.text_low()));
    } else if tool.behind() {
        diffs.push(("Background".into(), ds.cs.neutral.subtle_bg(), ds.cs.muted_text));
    }
    let shaped_diffs: Vec<_> = diffs
        .iter()
        .map(|(txt, bg, ink)| {
            let (sh, m) = prepare_custom(
                ui.ctx(),
                txt,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Strong,
                *ink,
                84.0,
                1,
                true,
                false,
            );
            (sh, m, *bg)
        })
        .collect();
    let diffs_w: f32 = shaped_diffs
        .iter()
        .map(|(_, m, _)| m.box_rect.width() + 14.0)
        .sum();

    let caret_w = if has_more { 14.0 } else { 0.0 };
    let target_line = tool.target.lines().next().unwrap_or_default();
    let target_max_w = (width - caret_w - v_pill_w - 8.0 - diffs_w).max(40.0);
    let (t_sh, t_m) = prepare_custom(
        ui.ctx(),
        target_line,
        TextRole::Code.size(),
        TextRole::Code.line_height(),
        Weight::Regular,
        ds.cs.muted_text,
        target_max_w,
        1,
        true,
        false,
    );

    let row_h = 22.0;
    let (r, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
    let row_resp = if has_more {
        let resp = ui.interact(r, salt.with("toggle"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(r, CornerRadius::same(5), ds.cs.neutral.subtle_bg());
        }
        Some(resp)
    } else {
        None
    };

    let cy = r.center().y;
    let mut x = r.left();
    if has_more {
        let glyph = if is_open { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
        paint_icon_centered(
            ui.painter(),
            pos2(x + 5.0, cy),
            glyph,
            10.0,
            el.icon_style,
            ds.cs.muted_text,
        );
        x += caret_w;
    }

    // Verb badge
    let vr = Rect::from_center_size(pos2(x + v_pill_w * 0.5, cy), vec2(v_pill_w, 19.0));
    ui.painter().rect_filled(vr, CornerRadius::same(4), badge_bg);
    paint_on_baseline(ui.painter(), v_sh, v_m, vr.left() + 6.0, cy + v_m.ascender_h * 0.5);
    x = vr.right() + 8.0;

    // Monospace target path/command
    paint_on_baseline(ui.painter(), t_sh, t_m, x, cy + t_m.ascender_h * 0.5);
    x += t_m.box_rect.width() + 8.0;

    // Semantic OKLCH diff & status pills
    for (sh, m, bg) in shaped_diffs {
        let pw = m.box_rect.width() + 10.0;
        let pr = Rect::from_center_size(pos2(x + pw * 0.5, cy), vec2(pw, 18.0));
        ui.painter().rect_filled(pr, CornerRadius::same(4), bg);
        paint_on_baseline(ui.painter(), sh, m, pr.left() + 5.0, cy + m.ascender_h * 0.5);
        x = pr.right() + 4.0;
    }

    if row_resp.is_some_and(|resp| resp.clicked()) {
        if !opened.remove(&tool.id) {
            opened.insert(tool.id.clone());
        }
    }

    // Expanded tool detail card inside our calm S3 trace rail
    if is_open {
        let parts = tool.more();
        if !parts.is_empty() {
            ui.add_space(4.0);
            let all_key = format!("{}:all", tool.id);
            let show_all = opened.contains(&all_key);
            if paint_tool_detail_card(ui, ds, &parts, show_all, width, salt.with("detail")) {
                if !opened.remove(&all_key) {
                    opened.insert(all_key);
                }
            }
        }
    }

    // Tool-call pictures rendered cleanly in rounded S3 framed cards
    if !tool.pictures.is_empty() {
        let pad = 6.0;
        let max_pic_w = (width - pad * 2.0).max(80.0);
        for pic in &tool.pictures {
            ui.add_space(6.0);
            let sz = pictures.measure(pic, max_pic_w, TOOL_PICTURE_MAX_H);
            let card_sz = vec2((sz.x + pad * 2.0).min(width), sz.y + pad * 2.0);
            let (row_r, _) = ui.allocate_exact_size(vec2(width, card_sz.y), Sense::hover());
            let card_r = Rect::from_min_size(row_r.min, card_sz);
            let cr = CornerRadius::same(8);
            ui.painter()
                .rect_filled(card_r, cr, el.surface.card_fill(&ds.cs));
            ui.painter().rect_stroke(
                card_r,
                cr,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                StrokeKind::Inside,
            );
            let pic_r = Rect::from_min_size(card_r.min + vec2(pad, pad), sz);
            pictures.show(ui, pic, pic_r, CornerRadius::same(5));
        }
    }
}

/// Calm recessed S3 detail card for expanded tool-call outputs, patches, and subagent work.
/// Returns `true` if the user clicked the "Show N more lines / Show less" toggle.
fn paint_tool_detail_card(
    ui: &mut Ui, ds: &DesktopDs, parts: &[Part], show_all: bool, width: f32, salt: Id,
) -> bool {
    let pad_x = 10.0;
    let pad_y = 8.0;
    let inner_w = (width - pad_x * 2.0).max(60.0);
    let bg_slot = ui.painter().add(Shape::Noop);
    let top_y = ui.cursor().min.y;
    let left_x = ui.cursor().min.x;
    let mut toggled_all = false;

    ui.add_space(pad_y);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.add_space(pad_x);
        ui.vertical(|ui| {
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            for (pidx, part) in parts.iter().enumerate() {
                if pidx > 0 {
                    ui.add_space(8.0);
                }
                if let Some(label) = part.label {
                    let (l_sh, l_m) = prepare_custom(
                        ui.ctx(),
                        label,
                        TextRole::Kicker.size(),
                        TextRole::Kicker.line_height(),
                        Weight::Strong,
                        ds.cs.muted_text,
                        inner_w,
                        1,
                        false,
                        false,
                    );
                    let (lr, _) = ui.allocate_exact_size(
                        vec2(inner_w, l_m.box_rect.height().max(14.0)),
                        Sense::hover(),
                    );
                    paint_on_baseline(ui.painter(), l_sh, l_m, lr.left(), lr.top() + l_m.ascender_h);
                    ui.add_space(3.0);
                }

                let lines: Vec<&str> = part.text.lines().collect();
                let total_lines = lines.len();
                let clipped_lines = !show_all && total_lines > TOOL_DETAIL_MAX_LINES;
                let shown_lines = if clipped_lines {
                    &lines[..TOOL_DETAIL_MAX_LINES]
                } else {
                    &lines[..]
                };

                if part.prose {
                    let body = shown_lines.join("\n");
                    let (b_sh, b_m) = prepare_custom(
                        ui.ctx(),
                        &body,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        inner_w,
                        if show_all { 200 } else { TOOL_DETAIL_MAX_LINES + 4 },
                        false,
                        false,
                    );
                    let (br, _) = ui.allocate_exact_size(
                        vec2(inner_w, b_m.box_rect.height().max(16.0)),
                        Sense::hover(),
                    );
                    paint_on_baseline(ui.painter(), b_sh, b_m, br.left(), br.top() + b_m.ascender_h);
                } else {
                    let green = ds.cs.scale(Hue::Green);
                    let red = ds.cs.scale(Hue::Red);
                    for line in shown_lines {
                        let is_add = line.starts_with('+') && !line.starts_with("+++");
                        let is_del = line.starts_with('-') && !line.starts_with("---");
                        let ink = if is_add {
                            green.text_low()
                        } else if is_del {
                            red.text_low()
                        } else {
                            ds.cs.neutral.text_low()
                        };
                        let (l_sh, l_m) = prepare_custom(
                            ui.ctx(),
                            line,
                            TextRole::Code.size(),
                            17.0,
                            Weight::Regular,
                            ink,
                            inner_w,
                            4,
                            true,
                            false,
                        );
                        let (lr, _) = ui.allocate_exact_size(
                            vec2(inner_w, l_m.box_rect.height().max(16.0)),
                            Sense::hover(),
                        );
                        if is_add {
                            ui.painter().rect_filled(
                                lr.expand2(vec2(3.0, 0.0)),
                                CornerRadius::same(2),
                                green.subtle_bg().gamma_multiply(0.55),
                            );
                        } else if is_del {
                            ui.painter().rect_filled(
                                lr.expand2(vec2(3.0, 0.0)),
                                CornerRadius::same(2),
                                red.subtle_bg().gamma_multiply(0.55),
                            );
                        }
                        paint_on_baseline(
                            ui.painter(),
                            l_sh,
                            l_m,
                            lr.left(),
                            lr.top() + l_m.ascender_h,
                        );
                    }
                }

                if total_lines > TOOL_DETAIL_MAX_LINES {
                    ui.add_space(4.0);
                    let hidden = total_lines - TOOL_DETAIL_MAX_LINES;
                    let toggle_lbl = if show_all {
                        "Show less".to_string()
                    } else if hidden == 1 {
                        "Show 1 more line".to_string()
                    } else {
                        format!("Show {hidden} more lines")
                    };
                    let (t_sh, t_m) = prepare_custom(
                        ui.ctx(),
                        &toggle_lbl,
                        TextRole::Kicker.size(),
                        TextRole::Kicker.line_height(),
                        Weight::Strong,
                        ds.cs.accent().text_low(),
                        inner_w,
                        1,
                        false,
                        false,
                    );
                    let (tr, _) = ui.allocate_exact_size(vec2(inner_w, 18.0), Sense::hover());
                    let hit = Rect::from_min_size(tr.min, vec2(t_m.box_rect.width() + 4.0, 18.0));
                    let resp = ui.interact(hit, salt.with(("more_lines", pidx)), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    paint_on_baseline(
                        ui.painter(),
                        t_sh,
                        t_m,
                        tr.left(),
                        tr.center().y + t_m.ascender_h * 0.5,
                    );
                    if resp.clicked() {
                        toggled_all = true;
                    }
                }
            }
        });
    });
    ui.add_space(pad_y);

    let bottom_y = ui.cursor().min.y;
    let card_r = Rect::from_min_max(pos2(left_x, top_y), pos2(left_x + width, bottom_y));
    let cr = CornerRadius::same(6);
    ui.painter().set(
        bg_slot,
        Shape::Vec(vec![
            Shape::rect_filled(card_r, cr, ds.cs.neutral.subtle_bg().gamma_multiply(0.75)),
            Shape::rect_stroke(
                card_r,
                cr,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                StrokeKind::Inside,
            ),
        ]),
    );
    toggled_all
}

fn paint_status_strips(
    ui: &mut Ui, ds: &DesktopDs, thread: &mut Thread, running_tasks: &[TaskView], rect: Rect,
) {
    let el = ds.el();
    let mut y = rect.top();
    let w = rect.width();

    // 1. Error callout strip
    if let Some(err) = thread.error().map(str::to_owned) {
        let err_r = Rect::from_min_size(pos2(rect.left(), y), vec2(w, ERR_STRIP_H));
        let mut clear = false;
        ui.scope_builder(UiBuilder::new().max_rect(err_r), |ui| {
            let cresp = Callout::new(StatusTone::Danger, &err.replace('\n', " "))
                .dismissible(thread.salt.with("ds_thread_err_close"))
                .show(ui, &ds.cs, ds.btn, ds.feedback, w);
            clear = cresp.dismissed;
        });
        if clear {
            thread.clear_error();
        }
        y += ERR_STRIP_H + NOTE_GAP;
    }

    // 1b. MCP vault folder access request card (`request_access`)
    if let Some(Asking { path, reason, write }) = thread.asking().cloned() {
        let how = if write { "read and write in" } else { "read" };
        let text = format!("Lockbook asks to {how} {path}: {reason}");
        let card_r = Rect::from_min_size(pos2(rect.left(), y), vec2(w, APPROVAL_STRIP_H));
        if let Some(decision) = paint_approval_card(
            ui,
            ds,
            card_r,
            thread.salt.with("ds_access_ask"),
            "ACCESS",
            &text,
            false,
        ) {
            thread.answer_access(decision == ApprovalAction::Allow);
        }
        y += APPROVAL_STRIP_H + NOTE_GAP;
    }

    // 1c. Harness approval cards (Codex command/file-write approvals)
    let agent_label = thread.harness().label();
    let pending_approvals: Vec<Approval> = thread.approvals().to_vec();
    for approval in pending_approvals {
        let text = match &approval.reason {
            Some(reason) => format!("{agent_label} asks to {}: {reason}", approval.asks),
            None => format!("{agent_label} asks to {}", approval.asks),
        };
        let card_r = Rect::from_min_size(pos2(rect.left(), y), vec2(w, APPROVAL_STRIP_H));
        if let Some(action) = paint_approval_card(
            ui,
            ds,
            card_r,
            thread.salt.with(("ds_approval", &approval.id)),
            "APPROVAL",
            &text,
            true,
        ) {
            match action {
                ApprovalAction::Allow => thread.approve(&approval.id, true),
                ApprovalAction::Deny => thread.approve(&approval.id, false),
                ApprovalAction::Review => thread.set_reviewing(Some(approval.id)),
            }
        }
        y += APPROVAL_STRIP_H + NOTE_GAP;
    }

    // 2. Active edit-rewind strip
    if thread.editing().is_some() {
        let row_r = Rect::from_min_size(pos2(rect.left(), y), vec2(w, EDIT_STRIP_H));
        let rad = el.corner.control_radius(row_r.height());
        let cr = CornerRadius::same(rad.round() as u8);
        ui.painter()
            .rect_filled(row_r, cr, ds.cs.accent().subtle_bg());
        ui.painter().rect_stroke(
            row_r,
            cr,
            Stroke::new(STROKE_HAIRLINE, ds.cs.accent().border_subtle()),
            StrokeKind::Inside,
        );
        let cy = row_r.center().y;
        let (k_sh, k_m) = prepare_custom(
            ui.ctx(),
            "EDITING",
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Strong,
            ds.cs.accent().text_low(),
            72.0,
            1,
            false,
            false,
        );
        let kw = k_m.box_rect.width() + 10.0;
        let kr = Rect::from_center_size(pos2(row_r.left() + 8.0 + kw * 0.5, cy), vec2(kw, 18.0));
        ui.painter()
            .rect_filled(kr, CornerRadius::same(4), ds.cs.accent().ui_bg());
        paint_on_baseline(ui.painter(), k_sh, k_m, kr.left() + 5.0, cy + k_m.ascender_h * 0.5);

        let (c_sh, c_m) = prepare_custom(
            ui.ctx(),
            "Cancel · Esc",
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Strong,
            ds.cs.neutral.text_low(),
            92.0,
            1,
            false,
            false,
        );
        let cw = c_m.box_rect.width() + 12.0;
        let cancel_r = Rect::from_center_size(pos2(row_r.right() - 8.0 - cw * 0.5, cy), vec2(cw, 20.0));
        let c_resp = ui.interact(cancel_r, thread.salt.with("ds_edit_cancel"), Sense::click());
        if c_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(cancel_r, CornerRadius::same(4), ds.cs.neutral.ui_bg_hover());
        }
        paint_on_baseline(
            ui.painter(),
            c_sh,
            c_m,
            cancel_r.left() + 6.0,
            cy + c_m.ascender_h * 0.5,
        );

        let msg_left = kr.right() + 8.0;
        let msg_w = (cancel_r.left() - 8.0 - msg_left).max(40.0);
        let (m_sh, m_m) = prepare_custom(
            ui.ctx(),
            "Sending will rewind the thread from this message.",
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Regular,
            ds.cs.neutral.text_low(),
            msg_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), m_sh, m_m, msg_left, cy + m_m.ascender_h * 0.5);

        if c_resp.clicked() {
            thread.cancel_edit();
        }
        y += EDIT_STRIP_H + NOTE_GAP;
    }

    // 3. Running background tasks strip
    if let Some(first_task) = running_tasks.first() {
        let row_r = Rect::from_min_size(pos2(rect.left(), y), vec2(w, TASK_STRIP_H));
        let rad = el.corner.control_radius(row_r.height());
        let cr = CornerRadius::same(rad.round() as u8);
        ui.painter()
            .rect_filled(row_r, cr, ds.cs.neutral.subtle_bg());
        ui.painter().rect_stroke(
            row_r,
            cr,
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
        let cy = row_r.center().y;
        let now_s = ui.input(|i| i.time);
        paint_spinner(
            ui.painter(),
            pos2(row_r.left() + 14.0, cy),
            4.5,
            now_s,
            ds.cs.accent().solid(),
            ds.cs.neutral.border_subtle(),
        );

        let (s_sh, s_m) = prepare_custom(
            ui.ctx(),
            "Stop",
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Strong,
            ds.cs.danger().text_low(),
            56.0,
            1,
            false,
            false,
        );
        let sw = s_m.box_rect.width() + 12.0;
        let stop_r = Rect::from_center_size(pos2(row_r.right() - 8.0 - sw * 0.5, cy), vec2(sw, 20.0));
        let s_resp = ui.interact(stop_r, thread.salt.with("ds_task_stop"), Sense::click());
        if s_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(stop_r, CornerRadius::same(4), ds.cs.danger().ui_bg_hover());
        } else {
            ui.painter()
                .rect_filled(stop_r, CornerRadius::same(4), ds.cs.danger().ui_bg());
        }
        paint_on_baseline(ui.painter(), s_sh, s_m, stop_r.left() + 6.0, cy + s_m.ascender_h * 0.5);

        let task_lbl = if running_tasks.len() == 1 {
            format!("Background task · {}", first_task.title)
        } else {
            format!("{} background tasks · {}", running_tasks.len(), first_task.title)
        };
        let msg_left = row_r.left() + 26.0;
        let msg_w = (stop_r.left() - 8.0 - msg_left).max(40.0);
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &task_lbl,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Regular,
            ds.cs.neutral.text_low(),
            msg_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), t_sh, t_m, msg_left, cy + t_m.ascender_h * 0.5);

        if s_resp.clicked() {
            thread.stop_task(&first_task.id);
        }
        y += TASK_STRIP_H + NOTE_GAP;
    }

    // 4. Queued message strips (for single-turn harnesses with local queue) with Send now + Remove
    let mut remove_idx = None;
    let mut send_now_idx = None;
    let queued: Vec<String> = thread.queue().iter().cloned().collect();
    for (idx, msg) in queued.iter().enumerate() {
        let row_r = Rect::from_min_size(pos2(rect.left(), y), vec2(w, QUEUE_STRIP_H));
        let rad = el.corner.control_radius(row_r.height());
        let cr = CornerRadius::same(rad.round() as u8);
        ui.painter()
            .rect_filled(row_r, cr, ds.cs.neutral.subtle_bg());
        ui.painter().rect_stroke(
            row_r,
            cr,
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );

        let cy = row_r.center().y;
        let (k_sh, k_m) = prepare_custom(
            ui.ctx(),
            "QUEUED",
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Strong,
            ds.cs.accent().text_low(),
            64.0,
            1,
            false,
            false,
        );
        let kw = k_m.box_rect.width() + 10.0;
        let kr = Rect::from_center_size(pos2(row_r.left() + 8.0 + kw * 0.5, cy), vec2(kw, 18.0));
        ui.painter()
            .rect_filled(kr, CornerRadius::same(4), ds.cs.accent().ui_bg());
        paint_on_baseline(ui.painter(), k_sh, k_m, kr.left() + 5.0, cy + k_m.ascender_h * 0.5);

        let close_center = pos2(row_r.right() - 16.0, cy);
        let close_hit = Rect::from_center_size(close_center, vec2(24.0, 24.0));
        let close_vis = Rect::from_center_size(close_center, vec2(20.0, 20.0));
        let c_resp = ui.interact(close_hit, thread.salt.with(("ds_q_del", idx)), Sense::click());
        if c_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(close_vis, CornerRadius::same(4), ds.cs.neutral.ui_bg_hover());
        }
        paint_icon_centered(
            ui.painter(),
            close_center,
            phosphor::X,
            11.0,
            el.icon_style,
            if c_resp.hovered() { ds.cs.neutral.text_high() } else { ds.cs.muted_text },
        );
        ds::show_tooltip(ui.ctx(), ds, &c_resp, "Remove queued message", None);
        if c_resp.clicked() {
            remove_idx = Some(idx);
        }

        let (sn_sh, sn_m) = prepare_custom(
            ui.ctx(),
            "Send now",
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Strong,
            ds.cs.accent().text_low(),
            72.0,
            1,
            false,
            false,
        );
        let sn_w = sn_m.box_rect.width() + 10.0;
        let sn_r = Rect::from_center_size(
            pos2(close_hit.left() - 4.0 - sn_w * 0.5, cy),
            vec2(sn_w, 20.0),
        );
        let sn_resp = ui.interact(sn_r, thread.salt.with(("ds_q_send_now", idx)), Sense::click());
        if sn_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(sn_r, CornerRadius::same(4), ds.cs.accent().ui_bg_hover());
        } else {
            ui.painter()
                .rect_filled(sn_r, CornerRadius::same(4), ds.cs.accent().ui_bg());
        }
        paint_on_baseline(ui.painter(), sn_sh, sn_m, sn_r.left() + 5.0, cy + sn_m.ascender_h * 0.5);
        ds::show_tooltip(
            ui.ctx(),
            ds,
            &sn_resp,
            "Stop the current turn and send this now",
            None,
        );
        if sn_resp.clicked() {
            send_now_idx = Some(idx);
        }

        let clean = clean_queued_preview(msg);
        let msg_left = kr.right() + 8.0;
        let msg_w = (sn_r.left() - 8.0 - msg_left).max(40.0);
        let (m_sh, m_m) = prepare_custom(
            ui.ctx(),
            &clean,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Regular,
            ds.cs.neutral.text_low(),
            msg_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), m_sh, m_m, msg_left, cy + m_m.ascender_h * 0.5);

        y += QUEUE_STRIP_H + NOTE_GAP;
    }
    if let Some(i) = send_now_idx {
        thread.send_queued_now(i);
    } else if let Some(i) = remove_idx {
        thread.remove_queued(i);
    }
}

/// Clean single-line preview for queued thread strips (`N12`), stripping inline
/// Markdown formatting (`code`, **bold**, *italic*, [links](url)) and collapsing
/// line breaks into spaces.
fn clean_queued_preview(msg: &str) -> String {
    comments::strip_inline_markdown(msg)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApprovalAction {
    Allow,
    Deny,
    Review,
}

/// Design-System `S3` approval / access request card above the thread composer dock.
/// When `enforce_review` is true, multi-line or truncated commands present `Review…`
/// instead of `Allow` so the user always inspects the full command before allowing it.
fn paint_approval_card(
    ui: &mut Ui, ds: &DesktopDs, rect: Rect, salt: Id, badge: &str, text: &str,
    enforce_review: bool,
) -> Option<ApprovalAction> {
    let el = ds.el();
    let rad = el.corner.control_radius(rect.height());
    let cr = CornerRadius::same(rad.round() as u8);
    el.surface.paint_shadow(ui.painter(), rect, rad, &ds.cs);
    ui.painter()
        .rect_filled(rect, cr, el.surface.card_fill(&ds.cs));
    ui.painter().rect_stroke(
        rect,
        cr,
        Stroke::new(STROKE_HAIRLINE, ds.cs.accent().border_subtle()),
        StrokeKind::Inside,
    );
    // Crisp 2.5px accent left rail.
    let rail = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 5.0),
        pos2(rect.left() + 3.5, rect.bottom() - 5.0),
    );
    ui.painter()
        .rect_filled(rail, CornerRadius::same(2), ds.cs.accent().solid());

    let cy = rect.center().y;
    let (k_sh, k_m) = prepare_custom(
        ui.ctx(),
        badge,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.accent().text_low(),
        84.0,
        1,
        false,
        false,
    );
    let kw = k_m.box_rect.width() + 10.0;
    let kr = Rect::from_center_size(pos2(rect.left() + 12.0 + kw * 0.5, cy), vec2(kw, 18.0));
    ui.painter()
        .rect_filled(kr, CornerRadius::same(4), ds.cs.accent().ui_bg());
    paint_on_baseline(ui.painter(), k_sh, k_m, kr.left() + 5.0, cy + k_m.ascender_h * 0.5);

    // Reserve room for DS `Deny` + `Allow`/`Review…` compact buttons on the right.
    let buttons_w = 156.0;
    let msg_left = kr.right() + 10.0;
    let msg_w = (rect.right() - buttons_w - 10.0 - msg_left).max(0.0);
    let needs_review = enforce_review && approval_needs_review(ui.ctx(), ds, text, msg_w);
    let positive_label = if needs_review { "Review…" } else { "Allow" };

    let mut action = None;
    let btn_r = Rect::from_min_max(
        pos2((rect.right() - buttons_w).max(msg_left), rect.top() + 5.0),
        pos2(rect.right() - 8.0, rect.bottom() - 5.0),
    );
    ui.scope_builder(UiBuilder::new().max_rect(btn_r), |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            let allow_resp = Button::primary(&ds.cs, positive_label)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Chrome)
                .id(salt.with(("allow", positive_label)))
                .show(ui);
            if allow_resp.clicked() {
                action = Some(if needs_review {
                    ApprovalAction::Review
                } else {
                    ApprovalAction::Allow
                });
            }
            let deny_resp = Button::secondary(&ds.cs, "Deny")
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Chrome)
                .id(salt.with("deny"))
                .show(ui);
            if deny_resp.clicked() {
                action = Some(ApprovalAction::Deny);
            }
        });
    });

    if msg_w > 12.0 {
        let flat = text.replace(['\r', '\n'], " ");
        let (m_sh, m_m) = prepare_custom(
            ui.ctx(),
            &flat,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Regular,
            ds.cs.neutral.text_high(),
            msg_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), m_sh, m_m, msg_left, cy + m_m.ascender_h * 0.5);
        if !needs_review {
            let text_r = Rect::from_min_size(pos2(msg_left, rect.top() + 4.0), vec2(msg_w, rect.height() - 8.0));
            let resp = ui.interact(text_r, salt.with("text_tip"), Sense::hover());
            if resp.hovered() {
                ds::show_tooltip(ui.ctx(), ds, &resp, text, None);
            }
        }
    }

    action
}

/// Design-System `S3` modal overlay showing the full command & reason before allowing a
/// multi-line or truncated approval request.
fn paint_approval_review_modal(ui: &mut Ui, ds: &DesktopDs, thread: &mut Thread, host_rect: Rect) {
    let Some(review_id) = thread.reviewing().map(str::to_owned) else { return };
    let Some(approval) = thread
        .approvals()
        .iter()
        .find(|a| a.id == review_id)
        .cloned()
    else {
        thread.set_reviewing(None);
        return;
    };

    let agent = thread.harness().label();
    let full_text = match &approval.reason {
        Some(reason) => format!("{agent} asks to {}:\n\n{reason}", approval.asks),
        None => format!("{agent} asks to {}", approval.asks),
    };

    let esc = ui.input_mut(|i| i.consume_key(Modifiers::NONE, egui::Key::Escape));
    let mut decision: Option<bool> = None;
    let mut dismissed = esc;

    let screen = ui.ctx().content_rect();
    let backdrop_rect = screen.union(host_rect);
    let el = ds.el();

    egui::Area::new(thread.salt.with(("ds_approval_review", &approval.id)))
        .order(Order::Foreground)
        .fixed_pos(backdrop_rect.min)
        .show(ui.ctx(), |ui| {
            let (bg_r, bg_resp) = ui.allocate_exact_size(backdrop_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(bg_r, CornerRadius::ZERO, Color32::from_black_alpha(110));

            let modal_w = (host_rect.width() - 48.0).clamp(320.0, 620.0);
            let modal_max_h = (host_rect.height() - 64.0).clamp(220.0, 520.0);
            let header_h = 44.0;
            let footer_h = 52.0;
            let body_max_h = (modal_max_h - header_h - footer_h - 32.0).max(80.0);

            let (body_sh, body_m) = prepare_custom(
                ui.ctx(),
                &full_text,
                TextRole::Code.size(),
                18.0,
                Weight::Regular,
                ds.cs.neutral.text_high(),
                (modal_w - 48.0).max(120.0),
                200,
                true,
                false,
            );
            let body_h = (body_m.box_rect.height() + 24.0).clamp(72.0, body_max_h);
            let modal_h = header_h + body_h + footer_h + 24.0;
            let modal_r = Rect::from_center_size(host_rect.center(), vec2(modal_w, modal_h));

            let rad = el.corner.surface_radius();
            let cr = CornerRadius::same(rad.round() as u8);
            el.surface.paint_shadow(ui.painter(), modal_r, rad, &ds.cs);
            ui.painter()
                .rect_filled(modal_r, cr, el.surface.card_fill(&ds.cs));
            ui.painter().rect_stroke(
                modal_r,
                cr,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                StrokeKind::Inside,
            );

            // Swallow clicks inside the modal card; clicks on the backdrop dismiss.
            let card_resp = ui.interact(
                modal_r,
                thread.salt.with("ds_approval_modal_card"),
                Sense::click(),
            );
            if bg_resp.clicked() && !card_resp.hovered() {
                dismissed = true;
            }

            // Header
            let hdr_r = Rect::from_min_size(
                pos2(modal_r.left() + 18.0, modal_r.top() + 14.0),
                vec2(modal_w - 36.0, 24.0),
            );
            ui.scope_builder(UiBuilder::new().max_rect(hdr_r), |ui| {
                paint_role(
                    ui,
                    &ds.cs,
                    TextRole::Heading,
                    Ink::Primary,
                    Some(Weight::Strong),
                    &format!("Review {agent} request"),
                    hdr_r.width(),
                    1,
                );
            });

            // Monospace scrollable code box
            let code_r = Rect::from_min_size(
                pos2(modal_r.left() + 18.0, modal_r.top() + header_h + 4.0),
                vec2(modal_w - 36.0, body_h),
            );
            ui.painter()
                .rect_filled(code_r, CornerRadius::same(8), ds.cs.neutral.subtle_bg());
            ui.painter().rect_stroke(
                code_r,
                CornerRadius::same(8),
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                StrokeKind::Inside,
            );
            let inner_code = code_r.shrink2(vec2(12.0, 10.0));
            ui.scope_builder(UiBuilder::new().max_rect(inner_code), |ui| {
                ui.set_clip_rect(inner_code.intersect(ui.clip_rect()));
                ScrollView::vertical(
                    &ds.cs,
                    ds.el(),
                    thread.salt.with(("ds_approval_body", &approval.id)),
                )
                .extent(Extent::Fill)
                .cross(inner_code.width())
                .ground(ds.cs.neutral.subtle_bg())
                .edges(Edge::Open, Edge::Open)
                .tail(false)
                .keyboard_nav(false)
                .show(ui, |ui, _| {
                    let (tr, _) = ui.allocate_exact_size(
                        vec2(inner_code.width(), body_m.box_rect.height().max(20.0)),
                        Sense::hover(),
                    );
                    paint_on_baseline(ui.painter(), body_sh, body_m, tr.left(), tr.top() + body_m.ascender_h);
                });
            });

            // Footer with DS Deny / Allow buttons
            let foot_r = Rect::from_min_max(
                pos2(modal_r.left() + 18.0, modal_r.bottom() - footer_h + 6.0),
                pos2(modal_r.right() - 18.0, modal_r.bottom() - 10.0),
            );
            ui.scope_builder(UiBuilder::new().max_rect(foot_r), |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    if Button::primary(&ds.cs, "Allow")
                        .style(ds.btn)
                        .size(ButtonSize::Default)
                        .ground(SurfaceGround::Chrome)
                        .id(thread.salt.with("ds_approval_modal_allow"))
                        .show(ui)
                        .clicked()
                    {
                        decision = Some(true);
                    }
                    if Button::secondary(&ds.cs, "Deny")
                        .style(ds.btn)
                        .size(ButtonSize::Default)
                        .ground(SurfaceGround::Chrome)
                        .id(thread.salt.with("ds_approval_modal_deny"))
                        .show(ui)
                        .clicked()
                    {
                        decision = Some(false);
                    }
                });
            });
        });

    if let Some(allow) = decision {
        thread.approve(&approval.id, allow);
    } else if dismissed {
        thread.set_reviewing(None);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_composer_dock(
    ui: &mut Ui, ds: &DesktopDs, thread: &mut Thread, comments_state: &mut CommentsState,
    rect: Rect, text_h: f32, composer_id: Id, send_key: bool,
) {
    let el = ds.el();
    let radius = el.corner.surface_radius();
    let corners = CornerRadius::same(radius.round() as u8);
    let focused = ui.memory(|m| m.has_focus(composer_id));
    let thread_id = thread.id;

    // Elevated DS surface + `SoftGlow` accent halo when focused
    el.surface.paint_shadow(ui.painter(), rect, radius, &ds.cs);
    ui.painter()
        .rect_filled(rect, corners, el.surface.card_fill(&ds.cs));
    if focused {
        paint_focus_halo(ui.painter(), rect, radius, ds.cs.accent().ui_bg());
        ui.painter().rect_stroke(
            rect,
            corners,
            Stroke::new(1.0, ds.cs.accent().border_hover()),
            StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_stroke(
            rect,
            corners,
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
    }

    // Optional `TC3` dismissible amber-railed staged quote chip inside the `S3` composer card.
    let staged_quote = comments_state.staged_quote(thread_id).cloned();
    let staged_offset_y = if let Some(ref quote) = staged_quote {
        let chip_r = Rect::from_min_size(
            pos2(rect.left() + COMPOSER_PAD_X, rect.top() + COMPOSER_PAD_TOP - 2.0),
            vec2((rect.width() - COMPOSER_PAD_X * 2.0).max(80.0), STAGED_CHIP_H),
        );
        if paint_staged_quote_chip(ui, ds, thread_id, chip_r, quote) {
            comments_state.clear_staged_quote(thread_id);
        }
        STAGED_CHIP_H + STAGED_CHIP_GAP
    } else {
        0.0
    };

    // Multi-line Markdown composer. The rect it is shown in is also its clip, so that runs on
    // through the gap above the toolbar: ending at the last line's box, it cut that line's
    // descenders.
    let text_rect = Rect::from_min_size(
        pos2(rect.left() + COMPOSER_PAD_X, rect.top() + COMPOSER_PAD_TOP + staged_offset_y),
        vec2((rect.width() - COMPOSER_PAD_X * 2.0).max(80.0), text_h),
    );
    // (Text taller than the composer gets scrolls within its own rect, and is cut at its edge.)
    let gap = if text_h < COMPOSER_TEXT_MAX { COMPOSER_TEXT_GAP } else { 0.0 };
    let clip_rect = text_rect.with_max_y(text_rect.bottom() + gap);
    thread.composer_mut().show(ui, clip_rect, composer_id);

    let is_empty = thread.composer_mut().renderer.buffer.current.text.is_empty();
    let typed = !thread
        .composer_mut()
        .renderer
        .buffer
        .current
        .text
        .trim()
        .is_empty();
    let is_editing = thread.editing().is_some();
    let keying = thread.is_keying();
    if is_empty {
        let row_h = thread.composer_mut().row_height();
        let placeholder = if keying && thread.is_keyless() {
            "Paste your Anthropic API key"
        } else if keying {
            "Paste your Anthropic API key (Esc to go back)"
        } else if is_editing {
            "Edit message… (Enter to resend, Esc to cancel)"
        } else {
            "Message this thread…"
        };
        let (ph_sh, ph_m) = prepare_custom(
            ui.ctx(),
            placeholder,
            TextRole::Ui.size(),
            TextRole::Ui.line_height(),
            Weight::Regular,
            ds.cs.muted_text,
            text_rect.width(),
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            ph_sh,
            ph_m,
            text_rect.left(),
            text_rect.top() + row_h * 0.5 + ph_m.ascender_h * 0.5,
        );
    }

    // Bottom toolbar inside composer
    let bar = Rect::from_min_max(
        pos2(rect.left() + 8.0, rect.bottom() - COMPOSER_PAD_BOTTOM - TOOLBAR_H),
        pos2(rect.right() - 8.0, rect.bottom() - COMPOSER_PAD_BOTTOM),
    );
    let cy = bar.center().y;

    let running = thread.is_running();
    let dir = thread.dir();
    let begun = thread.has_session();
    let has_staged = comments_state.staged_quote(thread_id).is_some();
    let can_send = if keying { typed } else { (typed || has_staged) && dir.is_some() };

    // Right actions: Send button (28×28) + Stop button when running (28×28)
    let btn_sz = 28.0;
    let send_rect = Rect::from_center_size(pos2(bar.right() - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
    let send_resp = ui.interact(send_rect, thread.salt.with("ds_thread_send"), Sense::click());
    if send_resp.hovered() && can_send {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let send_rad = CornerRadius::same(el.corner.control_radius(btn_sz).round() as u8);
    let (send_bg, send_ink) = if can_send {
        let bg = if send_resp.is_pointer_button_down_on() {
            ds.cs.accent().solid_hover()
        } else if send_resp.hovered() {
            ds.cs.accent().solid_hover()
        } else {
            ds.cs.accent().solid()
        };
        (bg, ds.cs.accent().on_solid)
    } else {
        (ds.cs.neutral.ui_bg(), ds.cs.muted_text)
    };
    ui.painter().rect_filled(send_rect, send_rad, send_bg);
    paint_icon_centered(
        ui.painter(),
        send_rect.center(),
        phosphor::ARROW_UP,
        14.0,
        el.icon_style,
        send_ink,
    );
    let send_tip = match (dir.is_some(), is_editing, running) {
        (false, _, _) => "Choose a working folder first",
        (true, true, _) => "Resend & rewind from this message",
        (true, false, true) if thread.has_live_host() => "Queue or steer running turn",
        (true, false, true) => "Queue behind running turn",
        (true, false, false) => "Send message",
    };
    ds::show_tooltip(ui.ctx(), ds, &send_resp, send_tip, Some("⏎"));

    let mut right_limit = send_rect.left() - 6.0;
    if running {
        let stop_rect =
            Rect::from_center_size(pos2(right_limit - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
        let stop_resp = ui.interact(stop_rect, thread.salt.with("ds_thread_stop"), Sense::click());
        if stop_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let stop_bg = if stop_resp.is_pointer_button_down_on() {
            ds.cs.danger().ui_bg_active()
        } else if stop_resp.hovered() {
            ds.cs.danger().ui_bg_hover()
        } else {
            ds.cs.danger().ui_bg()
        };
        ui.painter().rect_filled(stop_rect, send_rad, stop_bg);
        ui.painter().rect_filled(
            Rect::from_center_size(stop_rect.center(), vec2(9.0, 9.0)),
            CornerRadius::same(2),
            ds.cs.danger().solid(),
        );
        ds::show_tooltip(ui.ctx(), ds, &stop_resp, "Stop running turn", None);
        if stop_resp.clicked() {
            thread.stop();
        }
        right_limit = stop_rect.left() - 8.0;
    }

    // Left DS picker chips (`Folder / Permissions`, `Model`, `Thinking`) with real `Paper` popup menus
    let prefs = thread.prefs().clone();
    let harness = thread.harness();
    let folder_name = dir.as_ref().map(|d| {
        d.file_name()
            .unwrap_or(d.as_os_str())
            .to_string_lossy()
            .to_string()
    });
    let mut picked: Option<PickerAction> = None;

    let pickers_rect = Rect::from_min_max(bar.min, pos2(right_limit.max(bar.left() + 40.0), bar.max.y));
    ui.scope_builder(UiBuilder::new().max_rect(pickers_rect), |ui| {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);

            // 1) Folder + Permission picker
            let f_menu_id = thread.salt.with("ds_thread_folder_menu");
            let f_label = folder_name.as_deref().unwrap_or("Choose folder");
            let f_accent = folder_name.is_none();
            let f_resp = paint_picker_chip(
                ui,
                ds,
                thread.salt.with("ds_chip_folder"),
                Some(phosphor::FOLDER),
                f_label,
                f_accent,
                ds::is_popup_open(ui.ctx(), f_menu_id),
                // the harness, model and thinking chips after it
                PICKER_CHIPS_AFTER_FOLDER,
            );
            let f_tip = match &dir {
                Some(d) if !harness.hosted() => format!("Works on the notes in {}", d.display()),
                Some(d) if begun => format!("Session folder: {}", d.display()),
                Some(d) => format!("Will run in {}", d.display()),
                None => "Choose folder where the harness runs".into(),
            };
            ds::show_tooltip(ui.ctx(), ds, &f_resp, &f_tip, None);
            // Lockbook's own works where the thread is, and asks leave for nothing: there's
            // nothing of either to choose
            if f_resp.clicked() && harness.hosted() {
                ds::toggle_popup(
                    ui.ctx(),
                    f_menu_id,
                    pos2(f_resp.rect.left(), f_resp.rect.top() - 4.0),
                    f_resp.rect,
                );
            }
            if ds::is_popup_open(ui.ctx(), f_menu_id) {
                let (permissions, _) = thread.permission_options();
                let mut entries = Vec::new();
                if !begun {
                    entries.push(MenuEntry::item(
                        "choose_folder",
                        Some(phosphor::FOLDER_OPEN),
                        true,
                        "Choose folder…",
                        None,
                    ));
                    entries.push(MenuEntry::Separator);
                }
                // Pi asks leave for nothing, whatever it's told
                let pi = harness == Harness::Pi;
                let perm_iter: &[_] = if pi { &PERMISSIONS[2..] } else { permissions };
                for (lbl, val) in perm_iter.iter().copied() {
                    let key = val.unwrap_or("default");
                    let checked = pi || prefs.permission.as_deref() == val;
                    entries.push(MenuEntry::toggle(
                        key,
                        Some(phosphor::LOCK_SIMPLE),
                        lbl,
                        None,
                        checked,
                    ));
                }
                if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, f_menu_id, 200.0, &entries) {
                    if cmd == "choose_folder" {
                        picked = Some(PickerAction::Folder);
                    } else {
                        for (_, val) in perm_iter.iter().copied() {
                            if val.unwrap_or("default") == cmd {
                                picked = Some(PickerAction::Permission(val));
                            }
                        }
                    }
                }
            }

            // 2) Harness picker: a session stays with the harness that began it
            let h_menu_id = thread.salt.with("ds_thread_harness_menu");
            let h_resp = paint_picker_chip(
                ui,
                ds,
                thread.salt.with("ds_chip_harness"),
                None,
                harness.label(),
                false,
                ds::is_popup_open(ui.ctx(), h_menu_id),
                0.0,
            );
            if begun {
                let h_tip = format!("{} runs this thread's session", harness.label());
                ds::show_tooltip(ui.ctx(), ds, &h_resp, &h_tip, None);
            } else if h_resp.clicked() {
                ds::toggle_popup(
                    ui.ctx(),
                    h_menu_id,
                    pos2(h_resp.rect.left(), h_resp.rect.top() - 4.0),
                    h_resp.rect,
                );
            }
            if !begun && ds::is_popup_open(ui.ctx(), h_menu_id) {
                let entries: Vec<MenuEntry> = Harness::ALL
                    .iter()
                    .filter(|option| option.runs_here())
                    .map(|option| {
                        MenuEntry::toggle(
                            option.name(),
                            Some(phosphor::CODE),
                            option.label(),
                            None,
                            *option == harness,
                        )
                    })
                    .collect();
                if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, h_menu_id, 168.0, &entries) {
                    picked = Harness::named(cmd).map(PickerAction::Harness);
                }
            }

            // 3) Model picker (supports Anthropic, Apple on-device/PCC, Codex, Claude, etc.)
            let models = thread.model_options();
            let active_model = prefs.model.as_deref().or_else(|| {
                (harness == Harness::Lockbook)
                    .then(|| thread.lockbook_models_info().first().map(|m| m.id.as_str()))
                    .flatten()
            });
            let m_menu_id = thread.salt.with("ds_thread_model_menu");
            let m_label_owned = models
                .iter()
                .find(|(_, v)| v.as_deref() == active_model)
                .filter(|(_, v)| v.is_some())
                .map(|(l, _)| l.clone())
                .or_else(|| active_model.map(model_name))
                .unwrap_or_else(|| "Model".to_string());
            let m_resp = paint_picker_chip(
                ui,
                ds,
                thread.salt.with("ds_chip_model"),
                None,
                &m_label_owned,
                false,
                ds::is_popup_open(ui.ctx(), m_menu_id),
                0.0,
            );
            if m_resp.clicked() {
                ds::toggle_popup(
                    ui.ctx(),
                    m_menu_id,
                    pos2(m_resp.rect.left(), m_resp.rect.top() - 4.0),
                    m_resp.rect,
                );
            }
            if ds::is_popup_open(ui.ctx(), m_menu_id) {
                let entries: Vec<MenuEntry> = models
                    .iter()
                    .map(|(lbl, val)| {
                        MenuEntry::toggle(
                            val.as_deref().map(intern_str).unwrap_or("default"),
                            Some(phosphor::CHATS),
                            intern_str(lbl),
                            None,
                            active_model == val.as_deref(),
                        )
                    })
                    .collect();
                if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, m_menu_id, 196.0, &entries) {
                    for (_, val) in &models {
                        if val.as_deref().unwrap_or("default") == cmd {
                            picked = Some(PickerAction::Model(val.clone()));
                        }
                    }
                }
            }

            // 4) Thinking effort picker (scoped to the active Codex / Lockbook model)
            let efforts = thread.effort_options();
            let e_menu_id = thread.salt.with("ds_thread_effort_menu");
            let e_label_owned = efforts
                .iter()
                .find(|(_, v)| *v == prefs.effort)
                .filter(|(_, v)| v.is_some())
                .map(|(l, _)| l.clone())
                .or_else(|| prefs.effort.as_deref().map(Thread::effort_label))
                .unwrap_or_else(|| "Thinking".to_string());
            let e_resp = paint_picker_chip(
                ui,
                ds,
                thread.salt.with("ds_chip_effort"),
                None,
                &e_label_owned,
                false,
                ds::is_popup_open(ui.ctx(), e_menu_id),
                0.0,
            );
            if e_resp.clicked() {
                ds::toggle_popup(
                    ui.ctx(),
                    e_menu_id,
                    pos2(e_resp.rect.left(), e_resp.rect.top() - 4.0),
                    e_resp.rect,
                );
            }
            if ds::is_popup_open(ui.ctx(), e_menu_id) {
                let entries: Vec<MenuEntry> = efforts
                    .iter()
                    .map(|(lbl, val)| {
                        MenuEntry::toggle(
                            val.as_deref().map(intern_str).unwrap_or("default"),
                            Some(phosphor::LIGHTBULB),
                            intern_str(lbl),
                            None,
                            prefs.effort == *val,
                        )
                    })
                    .collect();
                if let Some(cmd) = ds::show_popup_menu(ui.ctx(), ds, e_menu_id, 152.0, &entries) {
                    for (_, val) in &efforts {
                        if val.as_deref().unwrap_or("default") == cmd {
                            picked = Some(PickerAction::Effort(val.clone()));
                        }
                    }
                }
            }
        });
    });

    match picked {
        Some(PickerAction::Folder) => thread.pick_folder(),
        // each harness has models and permissions of its own
        Some(PickerAction::Harness(picked)) if picked != harness => {
            thread.set_prefs(workspace_rs::workspace::ThreadPrefs {
                harness: Some(picked.name().to_string()),
                model: None,
                effort: None,
                permission: None,
                ..prefs
            });
        }
        Some(PickerAction::Harness(_)) => {}
        Some(PickerAction::Permission(v)) => {
            thread.set_prefs(workspace_rs::workspace::ThreadPrefs {
                permission: v.map(str::to_string),
                ..prefs
            });
        }
        Some(PickerAction::Model(v)) => {
            thread.select_model(v);
        }
        Some(PickerAction::Effort(v)) => {
            thread.set_prefs(workspace_rs::workspace::ThreadPrefs { effort: v, ..prefs });
        }
        None => {}
    }

    if send_key || send_resp.clicked() {
        if can_send {
            let user_text = thread.take_message();
            if keying {
                thread.submit_api_key(user_text);
            } else {
                let final_text = if let Some(staged) = comments_state.take_staged_quote(thread_id) {
                    if user_text.is_empty() {
                        staged.format_prompt_prefix().trim_end().to_string()
                    } else {
                        format!("{}{}", staged.format_prompt_prefix(), user_text)
                    }
                } else {
                    user_text
                };
                thread.send(final_text);
                ui.ctx()
                    .data_mut(|d| d.insert_temp(thread.salt.with("ds_thread_to_newest"), true));
            }
        } else if typed || has_staged {
            thread.set_error("Choose a working folder before sending.".into());
        }
    }
}

/// `TC3` dismissible amber-railed staged quote chip inside the `S3` composer card.
/// Returns `true` if the user clicked `×` to dismiss it.
fn paint_staged_quote_chip(
    ui: &mut Ui, ds: &DesktopDs, thread_id: Uuid, chip_r: Rect, quote: &StagedCommentQuote,
) -> bool {
    let amber = comments::warm_amber(ds);
    let amber_scale = ds.cs.scale(Hue::Yellow);
    let cr = CornerRadius::same(6);
    ui.painter()
        .rect_filled(chip_r, cr, amber_scale.subtle_bg().gamma_multiply(0.55));
    // `2px` warm-amber left rail.
    ui.painter().rect_filled(
        Rect::from_min_max(
            pos2(chip_r.left(), chip_r.top() + 3.0),
            pos2(chip_r.left() + 2.0, chip_r.bottom() - 3.0),
        ),
        CornerRadius::same(1),
        amber,
    );

    let cy = chip_r.center().y;
    let close_sz = 22.0;
    let close_center = pos2(chip_r.right() - close_sz * 0.5 - 2.0, cy);
    let close_r = Rect::from_center_size(close_center, vec2(close_sz, close_sz));
    let close_resp = ui.interact(
        close_r,
        Id::unique(("tc3_staged_quote_dismiss", thread_id)),
        Sense::click(),
    );
    if close_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(close_r, CornerRadius::same(4), ds.cs.neutral.ui_bg_hover());
    }
    paint_icon_centered(
        ui.painter(),
        close_center,
        phosphor::X,
        11.0,
        ds.el().icon_style,
        if close_resp.hovered() { ds.cs.neutral.text_high() } else { ds.cs.muted_text },
    );
    ds::show_tooltip(ui.ctx(), ds, &close_resp, "Remove quoted comment", None);

    let mut x = chip_r.left() + 10.0;
    let right_limit = close_r.left() - 6.0;
    let lead = format!("{}: ", quote.header_label());
    let (l_sh, l_m) = prepare_custom(
        ui.ctx(),
        &lead,
        12.0,
        16.0,
        Weight::Strong,
        amber,
        ((right_limit - x) * 0.45).max(48.0),
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), l_sh, l_m, x, cy + l_m.ascender_h * 0.5);
    x += l_m.box_rect.width();

    let rem_w = (right_limit - x).max(24.0);
    let excerpt = format!("\"{}\"", quote.excerpt);
    let (e_sh, e_m) = prepare_custom(
        ui.ctx(),
        &excerpt,
        12.0,
        16.0,
        Weight::Regular,
        ds.cs.neutral.text_low(),
        rem_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), e_sh, e_m, x, cy + e_m.ascender_h * 0.5);

    close_resp.clicked()
}

fn fork_dock_title(by: &str) -> String {
    if by.is_empty() {
        "Session hosted on another device".to_string()
    } else {
        format!("Session hosted by @{by} on another device")
    }
}

fn paint_fork_dock(
    ui: &mut Ui, ds: &DesktopDs, thread: &mut Thread, rect: Rect, by: &str,
) {
    let el = ds.el();
    let radius = el.corner.surface_radius();
    let corners = CornerRadius::same(radius.round() as u8);

    el.surface.paint_shadow(ui.painter(), rect, radius, &ds.cs);
    ui.painter()
        .rect_filled(rect, corners, el.surface.card_fill(&ds.cs));
    let stroke = el.surface.stroke(ds.cs.neutral.border_subtle());
    if stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(rect, corners, stroke, StrokeKind::Inside);
    }

    let btn_label = if thread.is_forking() { "Forking…" } else { "Fork to continue here" };
    let btn_r = Rect::from_min_max(
        pos2(rect.right() - 196.0, rect.top() + 12.0),
        pos2(rect.right() - 12.0, rect.bottom() - 12.0),
    );
    let mut fork_clicked = false;
    ui.scope_builder(UiBuilder::new().max_rect(btn_r), |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let resp = Button::primary(&ds.cs, btn_label)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Chrome)
                .icon(phosphor::FLOW_ARROW)
                .disabled(thread.is_forking())
                .id(thread.salt.with("ds_thread_fork_btn"))
                .show(ui);
            ds::show_tooltip(
                ui.ctx(),
                ds,
                &resp,
                "Starts a new thread on this device seeded from this record",
                None,
            );
            if resp.clicked() {
                fork_clicked = true;
            }
        });
    });
    if fork_clicked {
        thread.fork();
    }

    // Left host info
    let text_left = rect.left() + 14.0;
    let text_w = (btn_r.left() - 12.0 - text_left).max(80.0);
    let title = fork_dock_title(by);
    let (t_sh, t_m) = prepare_custom(
        ui.ctx(),
        &title,
        TextRole::Ui.size(),
        TextRole::Ui.line_height(),
        Weight::Strong,
        ds.cs.neutral.text_high(),
        text_w,
        1,
        false,
        false,
    );
    let (s_sh, s_m) = prepare_custom(
        ui.ctx(),
        "Read-only here — fork to continue locally.",
        TextRole::Caption.size(),
        TextRole::Caption.line_height(),
        Weight::Regular,
        ds.cs.muted_text,
        text_w,
        1,
        false,
        false,
    );
    let top_y = rect.center().y - (t_m.box_rect.height() + 2.0 + s_m.box_rect.height()) * 0.5;
    paint_on_baseline(ui.painter(), t_sh, t_m, text_left, top_y + t_m.ascender_h);
    paint_on_baseline(
        ui.painter(),
        s_sh,
        s_m,
        text_left,
        top_y + t_m.box_rect.height() + 2.0 + s_m.ascender_h,
    );
}

/// `reserve` is the room to leave in the row for what follows the chip: its label is cut only
/// where the row can't hold all of it.
fn paint_picker_chip(
    ui: &mut Ui, ds: &DesktopDs, _id: Id, icon: Option<&'static str>, label: &str, accent: bool,
    open: bool, reserve: f32,
) -> Response {
    let el = ds.el();
    let pad_x = 8.0;
    let lead_w = if icon.is_some() { 18.0 } else { 0.0 };
    let caret_w = 14.0;
    let label_room =
        (ui.available_width() - reserve - pad_x * 2.0 - lead_w - caret_w).clamp(48.0, 360.0);
    let ink = if accent { ds.cs.accent().text_low() } else { ds.cs.neutral.text_low() };
    let (l_sh, l_m) = prepare_custom(
        ui.ctx(),
        label,
        TextRole::Caption.size(),
        TextRole::Caption.line_height(),
        if accent { Weight::Strong } else { Weight::Regular },
        ink,
        label_room,
        1,
        false,
        false,
    );

    let w = (pad_x + lead_w + l_m.box_rect.width() + caret_w + pad_x).max(44.0);
    let h = 26.0;
    let (r, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let rad = CornerRadius::same(el.corner.control_radius(h).round() as u8);
    let fill = if resp.is_pointer_button_down_on() {
        if accent { ds.cs.accent().ui_bg_active() } else { ds.cs.neutral.ui_bg_active() }
    } else if resp.hovered() || open {
        if accent { ds.cs.accent().ui_bg_hover() } else { ds.cs.neutral.ui_bg_hover() }
    } else if accent {
        ds.cs.accent().ui_bg()
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(r, rad, fill);
    }

    let cy = r.center().y;
    let mut x = r.left() + pad_x;
    if let Some(glyph) = icon {
        paint_icon_centered(
            ui.painter(),
            pos2(x + 6.0, cy),
            glyph,
            13.0,
            el.icon_style,
            ink,
        );
        x += lead_w;
    }
    paint_on_baseline(ui.painter(), l_sh, l_m, x, cy + l_m.ascender_h * 0.5);
    paint_icon_centered(
        ui.painter(),
        pos2(r.right() - pad_x - 4.0, cy),
        phosphor::CARET_DOWN,
        10.0,
        el.icon_style,
        if resp.hovered() || open { ds.cs.neutral.text_high() } else { ds.cs.muted_text },
    );
    resp
}

fn intern_str(s: &str) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static POOL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut pool = POOL.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    if let Some(&existing) = pool.get(s) {
        return existing;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    pool.insert(leaked);
    leaked
}

fn turn_meta_tooltip(view: &TurnView, agent: &str) -> String {
    let effort = view
        .effort
        .as_deref()
        .map_or_else(|| "Default".to_string(), Thread::effort_label);
    let model = view
        .model
        .as_deref()
        .map_or_else(|| "Default".to_string(), model_name);
    let perm = view
        .permission
        .as_deref()
        .map(|p| format!(" · {}", Thread::permission_label(Some(p))))
        .unwrap_or_default();
    format!("Sent {} · {agent} · {model} · Thinking: {effort}{perm}", clock(view.started))
}

fn clock(ms: i64) -> String {
    let Some(at) = DateTime::from_timestamp_millis(ms) else {
        return String::new();
    };
    let at = at.with_timezone(&Local);
    if at.date_naive() == Local::now().date_naive() {
        at.format("%-I:%M %p").to_string()
    } else {
        at.format("%b %-d, %-I:%M %p").to_string()
    }
}

#[derive(Clone, Copy, Debug)]
struct MarkerEntry {
    row_idx: usize,
    turn_id: Uuid,
    turn_num: usize,
    /// Turn top offset inside the `ScrollView` content space.
    content_y: f32,
}

#[derive(Clone, Debug, PartialEq)]
struct MarkerRailGeometry {
    strip: Rect,
    ticks_top: f32,
    pitch: f32,
    tick_right: f32,
}

/// Compute the right-edge marker rail geometry inside `turns_rect`. Returns `None` when there are
/// no markers, insufficient height, or insufficient horizontal gutter beside the centered reading
/// column (so the rail never overlaps prose or collides with the `U1` Comments sidecar).
fn thread_marker_rail_layout(
    turns_rect: Rect, col_right: f32, count: usize,
) -> Option<MarkerRailGeometry> {
    if count == 0 || turns_rect.height() < 80.0 {
        return None;
    }
    let right_gutter = turns_rect.right() - col_right;
    if right_gutter < MARKER_RAIL_MIN_GUTTER {
        return None;
    }
    let room = (turns_rect.height() - 2.0 * MARKER_RAIL_PAD_Y).max(0.0);
    if room <= 0.0 {
        return None;
    }
    let pitch = MARKER_TICK_PITCH.min(room / count as f32);
    let ticks_h = pitch * count as f32;
    let ticks_top = turns_rect.center().y - ticks_h * 0.5;
    let strip_h = ticks_h.max(20.0);
    let strip_right = turns_rect.right() - 4.0;
    let strip = Rect::from_center_size(
        pos2(strip_right - MARKER_RAIL_W * 0.5, turns_rect.center().y),
        vec2(MARKER_RAIL_W, strip_h),
    );
    let tick_right = strip_right - 6.0;
    Some(MarkerRailGeometry { strip, ticks_top, pitch, tick_right })
}

/// Map a vertical pointer coordinate inside the tick stack to a clamped marker index in `0..count`.
fn marker_index_at(ticks_top: f32, pitch: f32, count: usize, y: f32) -> usize {
    if count <= 1 || pitch <= 0.0 {
        return 0;
    }
    let rel = (y - ticks_top).max(0.0);
    ((rel / pitch) as usize).min(count - 1)
}

/// Resolve the next marker index for Alt+scroll stepping (`+` forward, `-` backward).
fn marker_step_target(
    marks: &[MarkerEntry], scroll_offset: f32, heading: Option<usize>, steps: i32,
) -> Option<usize> {
    let n = marks.len();
    if n == 0 || steps == 0 {
        return None;
    }
    let more = steps.unsigned_abs() as usize;
    let landed = scroll_offset + MARKER_SEEK_TOP_PAD;
    let stepped = match (steps.signum(), heading) {
        (0, _) => None,
        (_, Some(at)) => Some(at.saturating_add_signed(steps as isize)),
        (1, None) => marks
            .iter()
            .position(|m| m.content_y > landed + 2.0)
            .map(|at| at + more - 1),
        (_, None) => marks
            .iter()
            .rposition(|m| m.content_y < landed - 2.0)
            .map(|at| at.saturating_sub(more - 1)),
    };
    stepped.map(|at| at.min(n - 1))
}

/// Paint Lockbook's calm right-edge turn marker rail (echoing `OL1` outline minimap ticks), with
/// active viewport indicator, accent bookmarked ticks, hover preview card, click/drag scrubbing,
/// Cmd+click bookmarking, and Alt+scroll marker stepping. Returns the target scroll offset when a
/// seek is triggered.
#[allow(clippy::too_many_arguments)]
fn paint_thread_marker_rail(
    ui: &mut Ui, ds: &DesktopDs, thread: &mut Thread, turns_rect: Rect, geom: &MarkerRailGeometry,
    marks: &[MarkerEntry], scroll_offset: f32, view_h: f32, steps: i32,
) -> Option<f32> {
    let n = marks.len();
    if n == 0 {
        return None;
    }

    let frame = ui.ctx().cumulative_frame_nr();
    let heading = thread
        .seek()
        .filter(|(_, at_frame)| frame < at_frame + 3)
        .and_then(|(id, _)| marks.iter().position(|m| m.turn_id == id));
    let stepped = marker_step_target(marks, scroll_offset, heading, steps);

    let rail_id = thread.salt.with("ds_thread_marker_rail");
    let resp = ui
        .interact(geom.strip, rail_id, Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::PointingHand);
    let center_y = |at: usize| geom.ticks_top + geom.pitch * (at as f32 + 0.5);
    let over = resp
        .interact_pointer_pos()
        .or(resp.hover_pos())
        .map(|pos| marker_index_at(geom.ticks_top, geom.pitch, n, pos.y));

    let view_top = scroll_offset;
    let view_bottom = scroll_offset + view_h;
    let mut visible_span: Option<(usize, usize)> = None;
    for (at, mark) in marks.iter().enumerate() {
        let next_y = marks.get(at + 1).map_or(f32::INFINITY, |m| m.content_y);
        if mark.content_y < view_bottom && next_y > view_top {
            visible_span = Some(match visible_span {
                Some((first, _)) => (first, at),
                None => (at, at),
            });
        }
    }

    // Quiet active viewport pill tucked along the right edge behind the visible turns' ticks.
    if let Some((first, last)) = visible_span {
        let pill_top = center_y(first) - 4.0;
        let pill_bottom = center_y(last) + 4.0;
        let pill_r = Rect::from_min_max(
            pos2(geom.tick_right + 3.0, pill_top),
            pos2(geom.tick_right + 5.5, pill_bottom),
        );
        ui.painter().rect_filled(
            pill_r,
            CornerRadius::same(2),
            ds.cs.neutral.border_subtle().gamma_multiply(0.70),
        );
    }

    let idle_col = ds.cs.neutral.text_low().gamma_multiply(0.32);
    let visible_col = ds.cs.neutral.text_low().gamma_multiply(0.80);
    let hover_col = ds.cs.neutral.text_high();
    let accent_col = ds.cs.accent().solid();

    for (at, mark) in marks.iter().enumerate() {
        let next_y = marks.get(at + 1).map_or(f32::INFINITY, |m| m.content_y);
        let showing = mark.content_y < view_bottom && next_y > view_top;
        let bookmarked = thread.is_bookmarked(mark.turn_id);
        let near = over.map_or(0, |o| MARKER_TICK_REACH.saturating_sub(o.abs_diff(at)));
        let near_t = ui
            .ctx()
            .animate_value_with_time(rail_id.with(at), near as f32, 0.10)
            / MARKER_TICK_REACH as f32;

        let base_w = if bookmarked { MARKER_TICK_BOOKMARK_W } else { MARKER_TICK_REST_W };
        let max_w = if bookmarked { MARKER_TICK_HOVER_W + 1.0 } else { MARKER_TICK_HOVER_W };
        let w = base_w + (max_w - base_w) * near_t;
        let ink = if bookmarked {
            accent_col
        } else {
            let rest = if showing { visible_col } else { idle_col };
            rest.lerp_to_gamma(hover_col, near_t.powi(3))
        };
        let cy = center_y(at);
        let tick = Rect::from_min_max(
            pos2(geom.tick_right - w, cy - MARKER_TICK_H * 0.5),
            pos2(geom.tick_right, cy + MARKER_TICK_H * 0.5),
        );
        ui.painter()
            .rect_filled(tick, MARKER_TICK_H * 0.5, ink);
    }

    // Hover preview card anchored cleanly to the left of the hovered tick.
    let beside_x = geom.strip.left() - 8.0;
    let card_fits = beside_x - turns_rect.left() >= MARKER_CARD_W + 16.0;
    if let Some(at) = over.filter(|_| card_fits && ui.input(|i| !i.any_touches())) {
        let mark = marks[at];
        if let Some(row) = thread.rows().get(mark.row_idx) {
            paint_marker_preview_card(
                ui,
                ds,
                thread.salt.with("ds_thread_marker_card"),
                pos2(beside_x, center_y(at)),
                turns_rect,
                mark.turn_num,
                &row.view,
                thread.harness().label(),
                thread.is_bookmarked(mark.turn_id),
            );
        }
    }

    let cmd_held = ui.input(|i| i.modifiers.command);
    if let Some(at) = over {
        let mark = marks[at];
        if resp.clicked() && cmd_held {
            thread.bookmark(mark.turn_id);
            ui.ctx().request_repaint();
            return None;
        }
        if resp.clicked() || (resp.dragged() && !cmd_held) {
            thread.set_seek(Some((mark.turn_id, frame)));
            return Some((mark.content_y - MARKER_SEEK_TOP_PAD).max(0.0));
        }
    }

    if let Some(at) = stepped {
        let mark = marks[at];
        thread.set_seek(Some((mark.turn_id, frame)));
        return Some((mark.content_y - MARKER_SEEK_TOP_PAD).max(0.0));
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn paint_marker_preview_card(
    ui: &Ui, ds: &DesktopDs, id: Id, beside: Pos2, within: Rect, turn_num: usize, view: &TurnView,
    agent: &str, is_bookmarked: bool,
) {
    let el = ds.el();
    let pad_x = 11.0;
    let pad_y = 9.0;
    let inner_w = MARKER_CARD_W - pad_x * 2.0;

    let prompt_preview = clean_queued_preview(&view.prompt);
    let excerpt = if prompt_preview.is_empty() {
        "(empty message)".to_string()
    } else {
        prompt_preview.chars().take(180).collect()
    };
    let time_str = clock(view.started);
    let header_text = if time_str.is_empty() {
        format!("Turn {turn_num}")
    } else {
        format!("Turn {turn_num} · {time_str}")
    };
    let agent_meta = match view.model.as_deref() {
        Some(m) => format!("@{} · {agent} · {}", view.by, model_name(m)),
        None => format!("@{} · {agent}", view.by),
    };
    let cmd_key = ui.ctx().format_modifiers(Modifiers::COMMAND);
    let alt_key = ui.ctx().format_modifiers(Modifiers::ALT);
    let hint = format!(
        "{cmd_key}+click to {} · {alt_key}+scroll",
        if is_bookmarked { "unbookmark" } else { "bookmark" }
    );

    let (hdr_sh, hdr_m) = prepare_custom(
        ui.ctx(),
        &header_text,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        if is_bookmarked { ds.cs.accent().text_low() } else { ds.cs.neutral.text_low() },
        inner_w - if is_bookmarked { 16.0 } else { 0.0 },
        1,
        false,
        false,
    );
    let (body_sh, body_m) = prepare_custom(
        ui.ctx(),
        &excerpt,
        TextRole::Prose.size(),
        18.0,
        Weight::Regular,
        ds.cs.neutral.text_high(),
        inner_w,
        2,
        false,
        false,
    );
    let (meta_sh, meta_m) = prepare_custom(
        ui.ctx(),
        &agent_meta,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Regular,
        ds.cs.neutral.text_low(),
        inner_w,
        1,
        false,
        false,
    );
    let (hint_sh, hint_m) = prepare_custom(
        ui.ctx(),
        &hint,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Regular,
        ds.cs.muted_text,
        inner_w,
        1,
        false,
        false,
    );

    let total_h = pad_y
        + hdr_m.box_rect.height()
        + 5.0
        + body_m.box_rect.height()
        + 6.0
        + meta_m.box_rect.height()
        + 7.0
        + 1.0
        + 6.0
        + hint_m.box_rect.height()
        + pad_y;

    egui::Area::new(id)
        .order(Order::Tooltip)
        .fixed_pos(beside)
        .pivot(Align2::RIGHT_CENTER)
        .constrain_to(within.shrink(6.0))
        .interactable(false)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            let (card_r, _) =
                ui.allocate_exact_size(vec2(MARKER_CARD_W, total_h), Sense::hover());
            let radius = el.corner.surface_radius();
            el.paint_overlay(ui.painter(), card_r, radius, &ds.cs);

            let mut y = card_r.top() + pad_y;
            let x = card_r.left() + pad_x;
            let hdr_cy = y + hdr_m.box_rect.height() * 0.5;
            let hdr_x = if is_bookmarked {
                paint_icon_centered(
                    ui.painter(),
                    pos2(x + 5.5, hdr_cy),
                    BOOKMARK_SIMPLE,
                    11.5,
                    IconStyle::Duotone,
                    ds.cs.accent().solid(),
                );
                x + 15.0
            } else {
                x
            };
            paint_on_baseline(
                ui.painter(),
                hdr_sh,
                hdr_m,
                hdr_x,
                y + hdr_m.ascender_h,
            );
            y += hdr_m.box_rect.height() + 5.0;

            paint_on_baseline(ui.painter(), body_sh, body_m, x, y + body_m.ascender_h);
            y += body_m.box_rect.height() + 6.0;

            paint_on_baseline(ui.painter(), meta_sh, meta_m, x, y + meta_m.ascender_h);
            y += meta_m.box_rect.height() + 7.0;

            ui.painter().hline(
                x..=(card_r.right() - pad_x),
                y,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            );
            y += 7.0;

            paint_on_baseline(ui.painter(), hint_sh, hint_m, x, y + hint_m.ascender_h);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_plate_is_as_wide_as_its_text_up_to_most_of_the_column() {
        // a word gets its own width and the insets, with no floor
        assert_eq!(prompt_bubble_width(720.0, 42.0), 74.0);
        assert_eq!(prompt_bubble_width(720.0, 310.2), 343.0);
        // a long one stops at four fifths of the column, and wraps
        assert_eq!(prompt_bubble_width(720.0, 620.0), 576.0);
        assert_eq!(prompt_bubble_width(240.0, 300.0), 192.0);
    }

    #[test]
    fn s3_trace_and_answer_spacing_rhythm() {
        // Tool -> Tool tight batch = 3pt; any transition involving prose/thought = 10pt
        assert_eq!(trace_item_gap(true, true), 3.0);
        assert_eq!(trace_item_gap(false, true), 10.0);
        assert_eq!(trace_item_gap(true, false), 10.0);
        assert_eq!(trace_item_gap(false, false), 10.0);

        // Asymmetric stage transition: collapsed = 8pt, expanded = 20pt
        assert_eq!(answer_transition_gap(false), 8.0);
        assert_eq!(answer_transition_gap(true), 20.0);
    }

    #[test]
    fn s3_status_strips_and_dock_cushions() {
        // No strips: 14pt cushion directly above composer dock
        let empty = status_strips_layout(0.0, 700.0, false, 0);
        assert_eq!(empty.strips_h, 0.0);
        assert_eq!(empty.strips_top, 700.0);
        assert_eq!(empty.turns_bottom, 686.0);

        // 1 queued strip: 6pt gap to dock, 14pt cushion above strip
        let one_q = status_strips_layout(0.0, 700.0, false, 1);
        assert_eq!(one_q.strips_h, 30.0);
        assert_eq!(one_q.strips_top, 664.0);
        assert_eq!(700.0 - (one_q.strips_top + one_q.strips_h), 6.0);
        assert_eq!(one_q.strips_top - one_q.turns_bottom, 14.0);

        // 2 queued strips + error: 44 + 6 + 30 + 6 + 30 = 116pt, still 6pt above dock & 14pt below turns
        let both = status_strips_layout(0.0, 700.0, true, 2);
        assert_eq!(both.strips_h, 116.0);
        assert_eq!(both.strips_top, 578.0);
        assert_eq!(700.0 - (both.strips_top + both.strips_h), 6.0);
        assert_eq!(both.strips_top - both.turns_bottom, 14.0);
    }

    #[test]
    fn thread_ui_omits_machine_hostname() {
        let view = TurnView {
            id: Uuid::new_v4(),
            by: "travis".into(),
            device: "Traviss-MacBook-Pro".into(),
            prompt: "hello".into(),
            started: 1_700_000_000_000,
            delivered: None,
            ended: None,
            last_activity: 1_700_000_000_000,
            model: Some("claude-sonnet-5-5".into()),
            effort: Some("high".into()),
            permission: None,
            from_task: false,
            steps: vec![],
            answer: String::new(),
        };
        let tip = turn_meta_tooltip(&view, "Claude Code");
        assert!(!tip.contains("Traviss-MacBook-Pro"), "tooltip leaked hostname: {tip}");
        assert!(tip.contains("Claude Code") && tip.contains("Sonnet 5.5") && tip.contains("High"));

        let title = fork_dock_title("travis");
        assert_eq!(title, "Session hosted by @travis on another device");
        assert_eq!(fork_dock_title(""), "Session hosted on another device");
    }

    #[test]
    #[ignore = "renders 2x Retina Thread View showcase screenshots to THREAD_DS_OUT"]
    fn render_thread_view_snapshots() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::path::PathBuf;
        use std::sync::{Arc, Mutex};
        use std::task::{Context as TaskContext, Poll, Wake, Waker};
        use std::thread::{self, Thread as OsThread};
        use std::time::{Duration, Instant};

        use egui::{Context, FontDefinitions, RawInput, ViewportId};
        use egui_wgpu_renderer::egui_wgpu::{self, RendererOptions};
        use egui_wgpu_renderer::{OFFSCREEN_FORMAT, OffscreenFrame, render_offscreen};
        use lb::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
        use lb::model::core_config::{ClientType, Config};
        use lb::model::file_metadata::FileType;
        use lb::model::thread::{Body, Buffer, Detail, Item, Line};
        use lb::model::wire::WireFormat;
        use workspace_rs::file_cache::FileCache;
        use workspace_rs::tab::{ContentState, Destination, TabContent};
        use workspace_rs::widgets::glyphon_cache::GlyphonCache;
        use workspace_rs::workspace::ThreadPrefs;

        use crate::components::ModePreference;
        use crate::design_lab::kit::elements;
        use crate::shell::ShellApp;
        use crate::shell::action::Action as A;
        use crate::shell::session::{Ready, Session};

        struct ThreadWaker(OsThread);
        impl Wake for ThreadWaker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        fn block_on<F: std::future::Future>(fut: F) -> F::Output {
            let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
            let mut cx = TaskContext::from_waker(&waker);
            let mut fut = std::pin::pin!(fut);
            loop {
                match fut.as_mut().poll(&mut cx) {
                    Poll::Ready(val) => return val,
                    Poll::Pending => thread::park(),
                }
            }
        }

        // 1-request in-memory account stub
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let addr = listener.local_addr().unwrap();
        let stub = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp_bytes = WireFormat::CLIENT_DEFAULT
                    .serialize(&Ok::<NewAccountResponse, ErrorWrapper<NewAccountError>>(
                        NewAccountResponse { last_synced: 1 },
                    ))
                    .unwrap();
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_bytes.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&resp_bytes);
                let _ = stream.flush();
            }
        });

        let cfg = Config {
            logs: false,
            stdout_logs: false,
            colored_logs: false,
            background_work: false,
            client_name: "desktop-thread-shots".into(),
            build_info: None,
            client_type: ClientType::Unknown,
            ..Default::default()
        };
        let net = lb::io::network::Network { client_type: cfg.client_type, ..Default::default() };
        let core = lb::blocking::Lb::in_memory(cfg, net).expect("in-memory lb");
        core.create_account("travis", &format!("http://{addr}"), false)
            .expect("create local account");
        let _ = stub.join();

        let root_id = core.get_root().unwrap().id;
        let f_projects = core.create_file("Projects", &root_id, FileType::Folder).unwrap();
        let roadmap = core
            .create_file("Q4 Roadmap.md", &f_projects.id, FileType::Document)
            .unwrap();
        core.write_document(roadmap.id, b"# Q4 Roadmap\n\nThreads + Design System.").unwrap();

        let now = Local::now().timestamp_millis();
        let began = now - 18 * 60 * 1000;
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let mk_line = |ts: i64, by: &str, body: Body| Line {
            id: Uuid::new_v4(),
            ts,
            by: by.into(),
            device: format!("{by}-mac"),
            body,
        };
        let diff = Detail::Diff {
            path: "libs/lb/lb-thread/src/lib.rs".into(),
            added: 6,
            removed: 3,
            patch: String::new(),
            clipped: false,
        };
        let ran = Detail::Command {
            command: "cargo test -p lb-thread".into(),
            output: "test result: ok".into(),
            clipped: false,
        };
        let mut buf = Buffer::default();
        buf.push(mk_line(
            began,
            "travis",
            Body::Start {
                turn: first,
                prompt: "Two devices claiming the thread at once both think they won. Find out why and fix it.".into(),
                checkout: None,
                model: Some("claude-sonnet-5-5".into()),
                effort: Some("high".into()),
                permission: None,
                from: None,
            },
        ));
        buf.push(mk_line(
            began + 1_000,
            "travis",
            Body::Session {
                harness: "claude_code".into(),
                native: "sess_1".into(),
                cwd: "/Users/travis/Code/lockbook".into(),
            },
        ));
        for item in [
            Item::Thought {
                text: "Both devices write a claim line and compare client timestamps, so two clocks a few seconds apart both see themselves as first.".into(),
            },
            Item::call("a", "Read", "libs/lb/lb-thread/src/lib.rs"),
            Item::Result { call: "a".into(), ok: true, detail: Detail::None },
            Item::call("b", "Edit", "libs/lb/lb-thread/src/lib.rs"),
            Item::Result { call: "b".into(), ok: true, detail: diff },
            Item::call("c", "Bash", "cargo test -p lb-thread"),
            Item::Result { call: "c".into(), ok: true, detail: ran },
            Item::Said {
                text: "The claim compared client clocks from two machines, so a slightly slow clock could win late. It now uses the order the server received the lines.\n\n- `lib.rs` picks the winner by position, not timestamp\n- The two-device race test now passes 50 runs in a row".into(),
                model: "claude-sonnet-5-5".into(),
            },
        ] {
            buf.push(mk_line(began + 30_000, "travis", Body::Item { turn: first, agent: None, item, whole: None }));
        }
        buf.push(mk_line(
            began + 72_000,
            "travis",
            Body::End { turn: first, outcome: Outcome::Done, detail: None, reason: None },
        ));
        buf.push(mk_line(
            now - 14_000,
            "travis",
            Body::Start {
                turn: second,
                prompt: "Does the same race exist in the Android client's sync loop?".into(),
                checkout: None,
                model: Some("claude-sonnet-5-5".into()),
                effort: Some("high".into()),
                permission: None,
                from: None,
            },
        ));
        for item in [
            Item::Thought {
                text: "The Android client syncs on a timer and on app foreground. Checking whether either path claims anything before pulling.".into(),
            },
            Item::call("d", "Grep", "fn sync"),
            Item::Result { call: "d".into(), ok: true, detail: Detail::None },
            Item::call(
                "e",
                "Read",
                "clients/android/app/src/main/java/app/lockbook/model/SyncModel.kt",
            ),
        ] {
            buf.push(mk_line(now - 4_000, "travis", Body::Item { turn: second, agent: None, item, whole: None }));
        }

        let thread_file = core
            .create_file("sync-race.thread", &f_projects.id, FileType::Document)
            .unwrap();
        core.write_document(thread_file.id, &buf.serialize()).unwrap();

        let empty_thread = core
            .create_file("new-agent.thread", &f_projects.id, FileType::Document)
            .unwrap();
        core.write_document(empty_thread.id, b"").unwrap();

        let _ = core.pin_file(f_projects.id);
        let _ = core.pin_file(thread_file.id);

        let out_dir = std::env::var("THREAD_DS_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp/thread_ds_shots"));
        std::fs::create_dir_all(&out_dir).expect("create out dir");

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("headless wgpu adapter");
        let (device, wgpu_queue) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("headless wgpu device");

        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        elements::register_phosphor_weights(&mut fonts);
        ctx.set_fonts(fonts);
        ctx.data_mut(|d| d.insert_temp(Id::unique("design_fonts_installed"), ()));
        egui_extras::install_image_loaders(&ctx);
        let font_system = workspace_rs::register_font_system(&ctx);

        let samples = 4u32;
        let mut egui_renderer = egui_wgpu::Renderer::new(
            &device,
            OFFSCREEN_FORMAT,
            RendererOptions { msaa_samples: samples, ..Default::default() },
        );
        workspace_rs::register_render_callback_resources(
            &device,
            &wgpu_queue,
            OFFSCREEN_FORMAT,
            &mut egui_renderer,
            Arc::clone(&font_system),
            samples,
        );
        let glyphon = ctx.data(|d| d.get_temp::<Arc<Mutex<GlyphonCache>>>(Id::NULL));

        let files = FileCache::new(&core).expect("init file cache");
        let mut ready = Ready::new(core, files, &ctx, None);
        ready.expanded.insert(root_id);
        ready.expanded.insert(f_projects.id);

        let mut app = ShellApp::default();
        app.settings.theme_mode = ModePreference::Dark;
        app.settings.zen_mode = false;
        app.settings.pinned_folders = vec![f_projects.id];
        app.sidebar_open = true;
        app.session = Session::Ready(Box::new(ready));
        app.push(A::OpenFolderNewTab(root_id));
        app.push(A::OpenFileNewTab(roadmap.id));
        app.push(A::OpenFileNewTab(thread_file.id));

        let points = vec2(1240.0, 860.0);
        let ppp = 2.0f32;
        let started = Instant::now();

        let render_shot = |ctx: &Context,
                           egui_renderer: &mut egui_wgpu::Renderer,
                           app: &mut ShellApp,
                           frames: usize,
                           filename: &str| {
            let mut last_out = None;
            for f in 0..frames {
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), points)),
                    time: Some(started.elapsed().as_secs_f64()),
                    focused: true,
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                if let Some(cache) = &glyphon {
                    cache.lock().unwrap().begin_frame();
                }
                let mut out = ctx.run_pass(input, |ctx| app.ui(ctx));
                if let Some(cache) = &glyphon {
                    cache.lock().unwrap().end_frame();
                }
                if f + 1 == frames {
                    last_out = Some(out);
                } else {
                    for (id, deltas) in out.textures_delta.set.drain() {
                        for delta in &deltas {
                            egui_renderer.update_texture(&device, &wgpu_queue, id, delta);
                        }
                    }
                    for id in out.textures_delta.free.drain() {
                        egui_renderer.free_texture(&id);
                    }
                    thread::sleep(Duration::from_millis(16));
                }
            }
            if let Some(final_out) = last_out {
                let size_px = [(points.x * ppp).round() as u32, (points.y * ppp).round() as u32];
                let ds = DesktopDs::resolve(ctx);
                let clear = ds.cs.neutral.app_bg().to_normalized_gamma_f32();
                let frame = OffscreenFrame {
                    paint_jobs: ctx.tessellate(final_out.shapes, final_out.pixels_per_point),
                    textures: final_out.textures_delta,
                    size_in_pixels: size_px,
                    pixels_per_point: final_out.pixels_per_point,
                    clear: wgpu::Color {
                        r: clear[0] as f64,
                        g: clear[1] as f64,
                        b: clear[2] as f64,
                        a: 1.0,
                    },
                };
                let mut pixels =
                    render_offscreen(&device, &wgpu_queue, egui_renderer, frame, samples)
                        .expect("offscreen render failed");
                for px in pixels.chunks_mut(4) {
                    px[3] = 255;
                }
                let png = workspace_rs::preview::encode_png(pixels, size_px).expect("encode png");
                let path = out_dir.join(filename);
                std::fs::write(&path, png).expect("write png");
                println!("wrote {}", path.display());
            }
        };

        // Prime open tab so Thread loads from lb-rs
        render_shot(&ctx, &mut egui_renderer, &mut app, 10, "thread_dark_active.png");

        // Configure live host state: running turn + streaming thought + queued follow-up + prefs
        if let Some(r) = app.session.ready_mut() {
            if let Some(tab) = r.workspace.current_tab_mut() {
                if let ContentState::Open(TabContent::Thread(thread)) = &mut tab.content {
                    thread.set_preview_identity("travis", "travis-mac");
                    thread.set_preview_running(
                        Some(second),
                        Some(Writing {
                            turn: second,
                            thinking: true,
                            text: "Checking SyncModel.kt to verify whether foreground sync writes before pulling remote lines…".into(),
                            done: false,
                        }),
                        vec!["Then run the full desktop + lb-thread suite.".into()],
                    );
                    thread.set_prefs(ThreadPrefs {
                        dir: Some(PathBuf::from("/Users/travis/Code/lockbook")),
                        model: Some("sonnet".into()),
                        effort: Some("high".into()),
                        permission: None,
                        harness: None,
                    });
                }
            }
        }
        render_shot(&ctx, &mut egui_renderer, &mut app, 8, "thread_dark_active.png");

        // Light mode active thread
        app.push(A::SetThemeMode(ModePreference::Light));
        render_shot(&ctx, &mut egui_renderer, &mut app, 8, "thread_light_active.png");

        // Back to Dark mode: other-device read-only Fork view (`parth` viewing `travis`'s session)
        // with Turn 1's work trace expanded to showcase Edit + `+6` / `−3` OKLCH diff pills.
        app.push(A::SetThemeMode(ModePreference::Dark));
        if let Some(r) = app.session.ready_mut() {
            if let Some(tab) = r.workspace.current_tab_mut() {
                if let ContentState::Open(TabContent::Thread(thread)) = &mut tab.content {
                    thread.set_preview_identity("parth", "parth-macbook");
                    thread.set_preview_running(None, None, vec![]);
                    if thread.rows_len() > 0 {
                        thread.row_mut(0).set_fold_chosen(true);
                    }
                }
            }
        }
        render_shot(&ctx, &mut egui_renderer, &mut app, 8, "thread_dark_fork.png");

        // Empty fresh thread view
        app.push(A::OpenFileNewTab(empty_thread.id));
        render_shot(&ctx, &mut egui_renderer, &mut app, 10, "thread_dark_empty.png");

        let _ = (Destination::File(thread_file.id),);
    }

    #[test]
    fn answer_hover_pill_clears_model_badge_by_ten_pts() {
        let header_r = Rect::from_min_size(pos2(100.0, 200.0), vec2(720.0, 26.0));
        let fold_r = Rect::from_min_size(pos2(100.0, 200.0), vec2(210.0, 26.0));
        let model_w = 56.0;
        let model_r = Rect::from_min_size(
            pos2(header_r.right() - model_w, header_r.top()),
            vec2(model_w, header_r.height()),
        );
        let ans_r = Rect::from_min_size(pos2(100.0, 234.0), vec2(720.0, 140.0));

        // Collapsed trace: pill sits on the header row 10pt left of the model badge (`M14`).
        let pill = answer_hover_pill_rect(header_r, fold_r, model_w, ans_r, false);
        assert!(
            pill.right() <= model_r.left() - 9.9,
            "pill {pill:?} must clear model badge {model_r:?} by 10pt"
        );
        assert!(pill.left() >= fold_r.right() + 8.0);
        assert!(!pill.intersects(model_r));

        // Very narrow column where header row has no room: falls back to bottom edge of answer.
        let narrow_header = Rect::from_min_size(pos2(100.0, 200.0), vec2(240.0, 26.0));
        let narrow_fold = Rect::from_min_size(pos2(100.0, 200.0), vec2(170.0, 26.0));
        let narrow_ans = Rect::from_min_size(pos2(100.0, 234.0), vec2(240.0, 100.0));
        let narrow_pill =
            answer_hover_pill_rect(narrow_header, narrow_fold, model_w, narrow_ans, false);
        assert_eq!(narrow_pill.top(), narrow_ans.bottom() + 4.0);
        assert!(!narrow_pill.intersects(narrow_header));
    }

    #[test]
    fn prompt_block_width_extra_strips_and_range_comment_spans() {
        assert!(!prompt_needs_block_width("Short plain question?"));
        assert!(prompt_needs_block_width("Check this screenshot:\n![[shot.png]]"));
        assert!(prompt_needs_block_width("```rust\nfn main() {}\n```"));
        assert!(prompt_needs_block_width("- item 1\n- item 2"));

        assert_eq!(extra_strips_height(false, 0, false), 0.0);
        assert_eq!(extra_strips_height(true, 0, false), EDIT_STRIP_H);
        assert_eq!(extra_strips_height(true, 1, false), EDIT_STRIP_H + NOTE_GAP + TASK_STRIP_H);
        assert_eq!(
            extra_strips_height(true, 1, true),
            EDIT_STRIP_H + NOTE_GAP + TASK_STRIP_H + NOTE_GAP
        );

        let doc_id = Uuid::from_u128(0x8001);
        let turn_id = Uuid::from_u128(0x8002);
        let ct_id = Uuid::from_u128(0x8003);
        let text = "Check cache alpha first, then storage alpha next.";
        let second = text.rfind("alpha").unwrap();
        let target = second..(second + "alpha".len());
        let anchor = CommentAnchor::from_thread_range(turn_id, text, target.clone()).unwrap();
        let ct = CommentThread {
            id: ct_id,
            doc_id,
            anchor: Some(anchor),
            created_at_seq: None,
            created_at_ms: 1_700_000_000_000,
            resolved: false,
            messages: vec![],
        };
        let spans = build_comment_spans(text, &[ct], None, Some(ct_id));
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].thread_id, ct_id);
        assert_eq!(spans[0].range, target);
        assert!(spans[0].active);
    }

    #[test]
    fn queued_strip_preview_strips_inline_markdown_and_collapses_lines() {
        assert_eq!(
            clean_queued_preview("Re-run with the `claim_order` fix\nand **verify** [docs](lb://1)"),
            "Re-run with the claim_order fix and verify docs"
        );
        assert_eq!(
            clean_queued_preview("  Keep `foo_bar` and *italic* ~~old~~  "),
            "Keep foo_bar and italic old"
        );
    }

    #[test]
    fn marker_rail_layout_clears_column_and_hides_when_gutter_too_narrow() {
        let turns_rect = Rect::from_min_size(pos2(0.0, 40.0), vec2(1040.0, 720.0));
        let col_right = 880.0;
        let geom = thread_marker_rail_layout(turns_rect, col_right, 6)
            .expect("wide viewport should display marker rail");
        assert!(geom.strip.left() > col_right, "rail must stay clear of reading column");
        assert!(geom.strip.right() <= turns_rect.right());
        assert_eq!(geom.pitch, MARKER_TICK_PITCH);
        assert_eq!(marker_index_at(geom.ticks_top, geom.pitch, 6, geom.ticks_top - 10.0), 0);
        assert_eq!(marker_index_at(geom.ticks_top, geom.pitch, 6, geom.strip.bottom() + 10.0), 5);
        assert_eq!(
            marker_index_at(geom.ticks_top, geom.pitch, 6, geom.ticks_top + geom.pitch * 2.5),
            2
        );

        // Single-turn rail centers its single tick cleanly inside the hit strip.
        let single = thread_marker_rail_layout(turns_rect, col_right, 1).unwrap();
        assert!((single.ticks_top + single.pitch * 0.5 - single.strip.center().y).abs() < 0.01);

        // When the U1 Comments sidecar shrinks turns_rect, the rail stays strictly inside
        // turns_rect and hides gracefully if the right gutter drops below MARKER_RAIL_MIN_GUTTER.
        let sidecar_turns = Rect::from_min_size(pos2(0.0, 40.0), vec2(740.0, 720.0));
        assert!(thread_marker_rail_layout(sidecar_turns, 728.0, 6).is_none());
        assert!(thread_marker_rail_layout(turns_rect, col_right, 0).is_none());
    }

    #[test]
    fn marker_step_target_steps_forward_backward_and_clamps() {
        let marks: Vec<MarkerEntry> = (0..4)
            .map(|i| MarkerEntry {
                row_idx: i,
                turn_id: Uuid::from_u128(0x9000 + i as u128),
                turn_num: i + 1,
                content_y: 20.0 + i as f32 * 300.0,
            })
            .collect();

        // At top (offset 0, landed 16): stepping +1 lands on turn 0 (content_y=20), +2 on turn 1.
        assert_eq!(marker_step_target(&marks, 0.0, None, 1), Some(0));
        assert_eq!(marker_step_target(&marks, 0.0, None, 2), Some(1));
        // From near turn 2 (offset 610, landed 626): -1 goes to turn 2 (620) or turn 1 (320).
        assert_eq!(marker_step_target(&marks, 610.0, None, -1), Some(2));
        assert_eq!(marker_step_target(&marks, 610.0, None, -2), Some(1));
        // Active seek heading steps cleanly and clamps to bounds.
        assert_eq!(marker_step_target(&marks, 0.0, Some(1), 1), Some(2));
        assert_eq!(marker_step_target(&marks, 0.0, Some(1), -5), Some(0));
        assert_eq!(marker_step_target(&marks, 0.0, Some(2), 10), Some(3));
        assert_eq!(marker_step_target(&marks, 0.0, Some(1), 0), None);
    }

    #[test]
    fn thread_bookmark_toggle_persists_and_clears() {
        use workspace_rs::workspace::WsPersistentStore;

        let thread_id = Uuid::new_v4();
        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();

        let mut store = WsPersistentStore::in_memory();
        assert!(store.get_thread_bookmarks(thread_id).is_empty());

        store.set_thread_bookmarks(thread_id, vec![t1, t2]);
        assert_eq!(store.get_thread_bookmarks(thread_id), vec![t1, t2]);

        store.set_thread_bookmarks(thread_id, vec![t2]);
        assert_eq!(store.get_thread_bookmarks(thread_id), vec![t2]);

        store.set_thread_bookmarks(thread_id, vec![]);
        assert!(store.get_thread_bookmarks(thread_id).is_empty());
    }

    #[test]
    fn approval_strips_height_and_review_gating() {
        assert_eq!(approval_strips_height(false, 0, false), 0.0);
        assert_eq!(approval_strips_height(true, 0, false), APPROVAL_STRIP_H);
        assert_eq!(
            approval_strips_height(true, 2, true),
            3.0 * APPROVAL_STRIP_H + 3.0 * NOTE_GAP
        );

        let ctx = egui::Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = DesktopDs::resolve(&ctx);
        assert!(!approval_needs_review(&ctx, &ds, "Codex asks to run `git status`", 420.0));
        assert!(approval_needs_review(&ctx, &ds, "Codex asks to run `echo a\necho b`", 420.0));
        assert!(approval_needs_review(
            &ctx,
            &ds,
            &format!("Codex asks to run `echo {}`", "word ".repeat(80)),
            420.0,
        ));
    }

    #[test]
    fn thread_column_metrics_respects_narrow_medium_and_wide_settings() {
        let ctx = egui::Context::default();
        let wide_canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0));

        let (_, w_narrow) = thread_column_metrics(&ctx, wide_canvas, 600.0);
        let (_, w_medium) = thread_column_metrics(&ctx, wide_canvas, 900.0);
        let (_, w_wide) = thread_column_metrics(&ctx, wide_canvas, 1200.0);

        assert_eq!(w_narrow, 600.0);
        assert_eq!(w_medium, 900.0);
        assert_eq!(w_wide, 1200.0);

        let tight_canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 900.0));
        let (_, w_clamped) = thread_column_metrics(&ctx, tight_canvas, 1200.0);
        assert_eq!(w_clamped, 800.0 - EDGE_PAD * 2.0);
    }
}
