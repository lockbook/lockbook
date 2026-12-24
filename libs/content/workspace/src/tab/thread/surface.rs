//! `lb-ui`-backed 3-phase transcript, minimap, approval deck, and status banner surface for Threads.
//!
//! Composes `lb-ui`'s Tier 3/4 thread components (`sticky_viewport`, `message_bubble`,
//! `work_trace`, `assistant_reply`, `turn_minimap`, `approval_deck`, `status_banner`)
//! directly around Lockbook's live `MdEdit` prose and code slots with zero width bisection
//! and deterministic single-frame bottom-following.

use std::time::Duration;

use egui::{
    Id, MouseWheelSource, MouseWheelUnit, Order, Pos2, Rect, Response, Sense, Stroke, TouchPhase,
    Ui, UiBuilder, Vec2, pos2, vec2,
};
use lb_rs::Uuid;
use lb_rs::model::thread::{Outcome, TaskStatus};
use lb_thread::render::{Step, Tool, TurnView, duration};
use lb_thread::Approval;
use lb_ui::compositions::thread::{
    approval_deck, assistant_reply, machine, message_bubble, status_banner, turn_minimap,
    work_trace,
};
use lb_ui::containers::{disclosure, scroll, sticky_viewport};
use lb_ui::core::{FrameEffects, FrameInput};
use lb_ui::phosphor;
use lb_ui::primitives::status::{Tone, paint_spinner};
use lb_ui::tokens::{
    ColorSystem, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole, Weight,
    paint_icon_centered, shape_role,
};

use super::ui_bridge;
use super::view::{
    ALLOW_FOLDER, APPROVAL_CODE_BOTTOM_PAD, APPROVAL_CODE_MAX, APPROVAL_SIDE_INSET, BARS,
    BOX_TEXT_MAX, CONVERSATION_BOTTOM_PAD, DETENT, Lay, MORE_LINES, PLATE_PAD, PROMPT_SIZE,
    TEXT_DESCENDER_PAD, TURN_GAP, clock, display_model_name, effort_label, is_touch,
    permission_label, strip_code_fences_for_preview, sync_reader_text,
};
use super::*;
use crate::style::{TIP_MARGIN, Theme, context_menu, tip_card_placed, tip_text};
use crate::tab::ExtendedOutput as _;

const STEP_ROW_HEIGHT: f32 = 26.0;
const STEP_GAP: f32 = Space::S4.pts();
const DETAIL_PAD: f32 = Space::S12.pts();
const BANNER_GAP: f32 = Space::S8.pts();
const APPROVAL_GAP_BOTTOM: f32 = Space::S8.pts();

#[derive(Clone, Copy)]
enum Ask {
    SendNow(Uuid),
    Unsend(Uuid),
    Edit(Uuid),
    Fork(Uuid, bool),
}

#[derive(Clone)]
enum TraceStepAction {
    ToolGroup(String),
    Tool(String),
    Said(usize),
    Shot(String),
    Remark,
    Plain,
}

#[derive(Clone)]
struct TraceStepOwned {
    kind: work_trace::StepKind,
    icon: Option<&'static str>,
    name: String,
    summary: String,
    status: work_trace::StepStatus,
    duration: Option<String>,
    detail_text: Option<String>,
    slot_height: Option<f32>,
    action: TraceStepAction,
}

impl TraceStepOwned {
    fn to_step(&self) -> work_trace::Step<'_> {
        work_trace::Step {
            kind: self.kind,
            icon: self.icon,
            name: &self.name,
            summary: &self.summary,
            status: self.status,
            duration: self.duration.as_deref(),
            detail_text: self.detail_text.as_deref(),
            slot_height: self.slot_height,
        }
    }
}

struct MinimapMarkOwned {
    turn_index: usize,
    turn_id: Uuid,
    y_local: f32,
    summary: String,
    meta: Option<String>,
    weight: f32,
    running: bool,
}

#[allow(clippy::large_enum_variant)]
enum PromptLayout {
    Notice {
        shaped: ShapedText,
        icon_center: Pos2,
        text_pos: Pos2,
        spinner_center: Option<Pos2>,
    },
    InlineEdit {
        plate: Rect,
        inner: Rect,
    },
    Bubble {
        lay: message_bubble::Layout,
        sender: Option<String>,
        show_copy: bool,
        show_edit: bool,
        show_fork: bool,
    },
}

enum QueuedBannerKind {
    Queued { send_now: bool, remove: bool },
    NotDelivered,
}

#[allow(clippy::large_enum_variant)]
enum TraceLayout {
    None,
    QuietHeader {
        label: ShapedText,
        text_pos: Pos2,
        spinner_center: Option<Pos2>,
    },
    WorkTrace {
        header: String,
        running: bool,
        open: bool,
        steps: Vec<TraceStepOwned>,
        lay: work_trace::Layout,
        step_rects: Vec<Rect>,
    },
}

enum ReplySlotKind {
    Answer,
    FallbackSaid(usize),
    ErrorOnly,
}

struct ReplyLayout {
    kind: ReplySlotKind,
    streaming: bool,
    show_copy: bool,
    show_fork: bool,
    error_detail: Option<String>,
    lay: assistant_reply::Layout,
}

struct TurnFrameLayout {
    row_idx: usize,
    turn_id: Uuid,
    y_start: f32,
    y_end: f32,
    prompt: PromptLayout,
    queued: Option<(QueuedBannerKind, status_banner::Layout)>,
    trace: TraceLayout,
    reply: Option<ReplyLayout>,
    divider: Option<(String, status_banner::divider::Layout)>,
}

enum TopNoteLayout {
    None,
    ForkedFrom { from: Uuid, shaped: ShapedText, rect: Rect },
    EmptyHint { shaped: ShapedText, pos: Pos2 },
}

pub(super) struct ApprovalDeckFrame {
    pub(super) approval: Approval,
    pub(super) active_idx: usize,
    pub(super) count: usize,
    pub(super) title: String,
    pub(super) full_code_h: f32,
    pub(super) view_code_h: f32,
    pub(super) height: f32,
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

fn format_tool_meta(tool: &Tool) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(a) = tool.added.filter(|&n| n > 0) {
        parts.push(format!("+{a}"));
    }
    if let Some(r) = tool.removed.filter(|&n| n > 0) {
        parts.push(format!("−{r}"));
    }
    match tool.background {
        Some(TaskStatus::Running) => parts.push("in background".into()),
        Some(TaskStatus::Stopped) => parts.push("stopped".into()),
        Some(TaskStatus::Failed) => parts.push("failed".into()),
        Some(TaskStatus::Lost) => parts.push("lost".into()),
        _ => {}
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn format_tool_detail(tool: &Tool) -> Option<String> {
    if !tool.has_more() {
        return None;
    }
    let mut sections = Vec::new();
    for part in tool.more() {
        let lines: Vec<&str> = part.text.lines().collect();
        let body = if lines.len() <= MORE_LINES {
            part.text.clone()
        } else {
            let hidden = lines.len() - MORE_LINES;
            format!("{}\n… (+{hidden} more lines)", lines[..MORE_LINES].join("\n"))
        };
        if let Some(label) = part.label {
            sections.push(format!("{label}:\n{body}"));
        } else {
            sections.push(body);
        }
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

fn tool_step_status(tool: &Tool, turn_running: bool) -> work_trace::StepStatus {
    if tool.failed || tool.background == Some(TaskStatus::Failed) {
        work_trace::StepStatus::Failed
    } else if (turn_running && !tool.done) || tool.background == Some(TaskStatus::Running) {
        work_trace::StepStatus::Running
    } else {
        work_trace::StepStatus::Done
    }
}

fn make_tool_step(tool: &Tool, turn_running: bool) -> TraceStepOwned {
    let is_subagent = matches!(tool.name.as_str(), "Task" | "Agent");
    let verb = if turn_running { tool.verb() } else { tool.verb_after() };
    let target = tool.target.lines().next().unwrap_or_default().to_string();
    let status = tool_step_status(tool, turn_running);
    let duration = format_tool_meta(tool);
    let detail_text = format_tool_detail(tool);
    TraceStepOwned {
        kind: if is_subagent {
            work_trace::StepKind::Subagent
        } else {
            work_trace::StepKind::ToolCall
        },
        icon: is_subagent.then_some(phosphor::USERS),
        name: verb,
        summary: target,
        status,
        duration,
        detail_text,
        slot_height: None,
        action: TraceStepAction::Tool(tool.id.clone()),
    }
}

fn turn_trace_header(state: State, view: &TurnView, now: i64) -> String {
    let took = |until: i64| match until - view.started {
        ms if ms < 1000 && view.ended.is_some() => "under 1s".to_string(),
        ms => duration(ms),
    };
    match (state, &view.ended) {
        (State::Running | State::Sent | State::Sending, _) => {
            format!("Working for {}", took(now))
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
    }
}

/// Build the typed `work_trace` step list for one turn. When `measure_body_w` is `Some(w)`,
/// syncs & measures `MdEdit` slots (`Step::Said`, `shots`, `remark`); when `None` (Phase 1
/// input), uses placeholder heights so no layout work runs during input.
fn build_trace_steps(
    row: &mut Row,
    running: bool,
    remark: Option<&str>,
    thought: Option<&str>,
    measure_body_w: Option<f32>,
) -> Vec<TraceStepOwned> {
    let mut out = Vec::new();
    let step_count = row.view.steps.len();
    let mut idx = 0;

    while idx < step_count {
        if is_settled_tool(&row.view.steps[idx], running).is_some() {
            let start = idx;
            let mut group_indices = Vec::new();
            while idx < step_count && is_settled_tool(&row.view.steps[idx], running).is_some() {
                group_indices.push(idx);
                idx += 1;
            }
            if group_indices.len() >= 2 {
                let group_tools: Vec<&Tool> = group_indices
                    .iter()
                    .filter_map(|&i| match &row.view.steps[i] {
                        Step::Tool(t) => Some(t.as_ref()),
                        _ => None,
                    })
                    .collect();
                let group_key = format!("group:{}", group_tools[0].id);
                let expanded = row.opened.contains(&group_key);
                let full_summary = tool_group_summary(&group_tools);
                let (name, summary) = match full_summary.split_once(" · ") {
                    Some((l, r)) => (l.to_string(), r.to_string()),
                    None => (full_summary, String::new()),
                };
                out.push(TraceStepOwned {
                    kind: work_trace::StepKind::ToolCall,
                    icon: None,
                    name,
                    summary,
                    status: work_trace::StepStatus::Done,
                    duration: None,
                    detail_text: None,
                    // Non-None slot_height makes `step.has_detail() == true` so clicking
                    // the summary row toggles the group cleanly via `work_trace::handle_input`.
                    slot_height: Some(1.0),
                    action: TraceStepAction::ToolGroup(group_key),
                });
                if expanded {
                    for tool in group_tools {
                        out.push(make_tool_step(tool, running));
                    }
                }
                continue;
            }
            idx = start;
        }

        match &row.view.steps[idx] {
            Step::Thought(text) | Step::Note(text) => {
                out.push(TraceStepOwned {
                    kind: work_trace::StepKind::Remark,
                    icon: None,
                    name: String::new(),
                    summary: text.clone(),
                    status: work_trace::StepStatus::Done,
                    duration: None,
                    detail_text: None,
                    slot_height: None,
                    action: TraceStepAction::Plain,
                });
            }
            Step::Said(text) => {
                if !text.trim().is_empty() && row.said.contains_key(&idx) {
                    let h = if let Some(body_w) = measure_body_w {
                        let reader = row.said.get_mut(&idx).unwrap();
                        sync_reader_text(reader, text);
                        reader.measure_height(body_w).max(TextRole::Body.line_height())
                    } else {
                        TextRole::Body.line_height()
                    };
                    out.push(TraceStepOwned {
                        kind: work_trace::StepKind::Remark,
                        icon: None,
                        name: String::new(),
                        summary: String::new(),
                        status: work_trace::StepStatus::Done,
                        duration: None,
                        detail_text: None,
                        slot_height: Some(h),
                        action: TraceStepAction::Said(idx),
                    });
                }
            }
            Step::Tool(tool) => {
                let tool_id = tool.id.clone();
                let pictures = tool.pictures.clone();
                out.push(make_tool_step(tool, running));
                if !pictures.is_empty() && row.shots.contains_key(&tool_id) {
                    let h = if let Some(body_w) = measure_body_w {
                        let shots = row.shots.get_mut(&tool_id).unwrap();
                        let shown: Vec<String> =
                            pictures.iter().map(|p| format!("![]({p})")).collect();
                        let md = shown.join("\n\n");
                        sync_reader_text(shots, &md);
                        shots.measure_height(body_w).max(TextRole::Body.line_height())
                    } else {
                        TextRole::Body.line_height()
                    };
                    out.push(TraceStepOwned {
                        kind: work_trace::StepKind::Remark,
                        icon: None,
                        name: String::new(),
                        summary: String::new(),
                        status: work_trace::StepStatus::Done,
                        duration: None,
                        detail_text: None,
                        slot_height: Some(h),
                        action: TraceStepAction::Shot(tool_id),
                    });
                }
            }
        }
        idx += 1;
    }

    if let Some(remark_text) = remark {
        if let Some(reader) = row.remark.as_mut() {
            let h = if let Some(body_w) = measure_body_w {
                sync_reader_text(reader, remark_text);
                reader.measure_height(body_w).max(TextRole::Body.line_height())
            } else {
                TextRole::Body.line_height()
            };
            out.push(TraceStepOwned {
                kind: work_trace::StepKind::Remark,
                icon: None,
                name: String::new(),
                summary: String::new(),
                status: work_trace::StepStatus::Done,
                duration: None,
                detail_text: None,
                slot_height: Some(h),
                action: TraceStepAction::Remark,
            });
        }
    }

    if let Some(thought_text) = thought {
        out.push(TraceStepOwned {
            kind: work_trace::StepKind::Remark,
            icon: None,
            name: String::new(),
            summary: thought_text.trim().to_string(),
            status: work_trace::StepStatus::Done,
            duration: None,
            detail_text: None,
            slot_height: None,
            action: TraceStepAction::Plain,
        });
    }

    out
}

/// Reconstruct each step's exact row rect from `work_trace::Layout`'s public geometry so
/// egui test IDs (`tool_group`, `tool`) register at the exact rendered coordinates.
fn compute_trace_step_rects(
    lay: &work_trace::Layout,
    steps: &[TraceStepOwned],
    origin: Pos2,
    width: f32,
) -> Vec<Rect> {
    let w = width.max(120.0);
    let body_x = origin.x + disclosure::BODY_INDENT;
    let body_w = (w - disclosure::BODY_INDENT).max(80.0);
    let mut y = origin.y + disclosure::HEADER_HEIGHT + Space::S4.pts();
    let mut rects = Vec::with_capacity(steps.len());

    for (idx, step) in steps.iter().enumerate() {
        match step.kind {
            work_trace::StepKind::Remark => {
                let r = lay
                    .remark_slot_rect(idx)
                    .unwrap_or_else(|| Rect::from_min_size(pos2(body_x, y), vec2(body_w, 16.0)));
                rects.push(r);
                y = r.bottom() + STEP_GAP;
            }
            work_trace::StepKind::ToolCall | work_trace::StepKind::Subagent => {
                let r = Rect::from_min_size(pos2(body_x, y), vec2(body_w, STEP_ROW_HEIGHT));
                let bottom = lay
                    .detail_slot_rect(idx)
                    .map_or(r.bottom(), |slot| slot.bottom() + DETAIL_PAD);
                rects.push(r);
                y = bottom + STEP_GAP;
            }
        }
    }
    rects
}

fn translate_closed_trace_layout(
    mut lay: work_trace::Layout,
    origin: Pos2,
) -> work_trace::Layout {
    let delta = origin - lay.rect.min;
    if delta == Vec2::ZERO {
        return lay;
    }
    lay.rect = lay.rect.translate(delta);
    lay.disclosure.rect = lay.disclosure.rect.translate(delta);
    lay.disclosure.header_rect = lay.disclosure.header_rect.translate(delta);
    lay.disclosure.chevron_center += delta;
    if let Some(c) = &mut lay.disclosure.leading_center {
        *c += delta;
    }
    lay.disclosure.title.1 += delta;
    if let Some((_, pos)) = &mut lay.disclosure.summary {
        *pos += delta;
    }
    if let Some((_, pos)) = &mut lay.disclosure.meta_text {
        *pos += delta;
    }
    if let Some(r) = &mut lay.disclosure.body_rect {
        *r = r.translate(delta);
    }
    lay.disclosure.guide_x += delta.x;
    lay
}

fn prepare_reader_for_paint(ui: &Ui, reader: &mut MdEdit, id: Id) -> bool {
    let focused = ui.memory(|m| m.has_focus(id));
    let idle = reader.in_progress_selection.is_none() && reader.event.internal_events.is_empty();
    if !focused && idle {
        let (_, end) = reader.renderer.buffer.current.selection;
        reader.renderer.buffer.current.selection = (end, end);
    }
    focused
}

fn paint_md_slot(ui: &mut Ui, reader: &mut MdEdit, id: Id, screen_rect: Rect, viewport: Rect) {
    let focused = prepare_reader_for_paint(ui, reader, id);
    if focused || screen_rect.intersects(viewport) {
        let _ = reader.handle_input(ui.ctx(), id);
        ui.push_id(id, |ui| reader.show(ui, screen_rect, id));
    }
}

fn message_card_tooltip(
    ui: &Ui,
    cs: &ColorSystem,
    agent: Agent,
    hit: &Response,
    place: Rect,
    view: &TurnView,
    time: f64,
) {
    let effort = view
        .effort
        .as_deref()
        .map_or("Default".to_string(), effort_label);
    let model = view
        .model
        .as_deref()
        .map_or("Default".to_string(), display_model_name);
    let delivered = view.delivered.map(|at| ("Delivered", clock(at)));
    let agent_name = agent.title();
    let permission = permission_label(view.permission.as_deref());
    let rows: Vec<(&str, String)> = [("Sent", clock(view.started))]
        .into_iter()
        .chain(delivered)
        .chain([("Agent", agent_name.to_string()), ("Model", model), ("Thinking", effort)])
        .chain((agent != Agent::Lockbook).then_some(("Permissions", permission)))
        .collect();
    tip_card_placed(ui.ctx(), hit, place, 280.0, TIP_MARGIN, |ui| {
        let m = ui_bridge::measure_ctx(ui.ctx(), time);
        let col_gap = Space::S12.pts();
        let row_gap = Space::Micro.pts();
        let labels: Vec<ShapedText> = rows
            .iter()
            .map(|(label, _)| shape_role(&m, TextRole::Body, None, label, 120.0, 1))
            .collect();
        let label_col_w = labels
            .iter()
            .map(ShapedText::width)
            .fold(0.0_f32, f32::max)
            .ceil();
        let val_max_w = (280.0 - label_col_w - col_gap).max(40.0);
        let values: Vec<ShapedText> = rows
            .iter()
            .map(|(_, value)| shape_role(&m, TextRole::Body, None, value, val_max_w, 2))
            .collect();
        let val_col_w = values
            .iter()
            .map(ShapedText::width)
            .fold(0.0_f32, f32::max)
            .ceil();
        let total_w = (label_col_w + col_gap + val_col_w).min(280.0);
        let mut total_h = 0.0_f32;
        for (i, (lbl, val)) in labels.iter().zip(&values).enumerate() {
            if i > 0 {
                total_h += row_gap;
            }
            total_h += lbl.height().max(val.height());
        }
        let (rect, _) = ui.allocate_exact_size(vec2(total_w, total_h), Sense::hover());
        let mut p = ui_bridge::paint_ctx(ui, time);
        let label_ink = Ink::Secondary.resolve(cs);
        let value_ink = Ink::Primary.resolve(cs);
        let mut y = rect.top();
        for (i, (lbl, val)) in labels.iter().zip(&values).enumerate() {
            if i > 0 {
                y += row_gap;
            }
            lbl.paint_at(&mut p, pos2(rect.left(), y), label_ink);
            val.paint_at(&mut p, pos2(rect.left() + label_col_w + col_gap, y), value_ink);
            y += lbl.height().max(val.height());
        }
    });
}

fn queued_banner_props(kind: &QueuedBannerKind) -> status_banner::Props<'static> {
    match kind {
        QueuedBannerKind::Queued { send_now, remove } => {
            let mut p = status_banner::Props {
                kind: status_banner::BannerKind::Queued,
                title: "Queued",
                detail: None,
                icon: None,
                primary_label: send_now.then_some("Send now"),
                secondary_label: remove.then_some("Remove"),
                dismissible: false,
            };
            if !*send_now && !*remove {
                p.detail = Some("Waiting for current turn");
            }
            p
        }
        QueuedBannerKind::NotDelivered => {
            status_banner::Props::notice(Tone::Warning, "Not delivered")
        }
    }
}

fn to_content_input(base: &FrameInput, vp_lay: Option<&sticky_viewport::Layout>) -> FrameInput {
    let Some(vp) = vp_lay else {
        return base.clone();
    };
    let mut masked = vp.child_input(base);
    if let Some(pt) = masked.pointer.pos {
        masked.pointer.pos = Some(vp.to_content_pos(pt));
    }
    masked
}

impl Thread {
    fn row_by_idx(&self, idx: usize) -> &Row {
        match idx.checked_sub(self.rows.len()) {
            Some(s) => &self.sending[s],
            None => &self.rows[idx],
        }
    }

    fn row_by_idx_mut(&mut self, idx: usize) -> &mut Row {
        let n = self.rows.len();
        match idx.checked_sub(n) {
            Some(s) => &mut self.sending[s],
            None => &mut self.rows[idx],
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
                i.smooth_scroll_delta = Vec2::ZERO;
            }
        });
        steps
    }

    /// 3-phase transcript + minimap pass powered by `sticky_viewport`, `message_bubble`,
    /// `work_trace`, `assistant_reply`, `status_banner`, and `turn_minimap`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_transcript(
        &mut self,
        ui: &mut Ui,
        t: &Theme,
        cs: &ColorSystem,
        lay: &Lay,
        rect: Rect,
        now: i64,
        base_input: &FrameInput,
    ) -> (FrameEffects, Option<f64>) {
        let touch = is_touch(ui.ctx());
        let time = base_input.time;
        let frame = ui.ctx().cumulative_frame_nr();
        let mut effects = FrameEffects::default();
        let mut valid_until: Option<f64> = None;

        // Alt+scroll marker stepping MUST inspect & clear `smooth_scroll_delta` first
        // so momentum coasting after an Alt+scroll detent doesn't drift the transcript.
        let steps = if touch { 0 } else { self.marker_steps(ui, rect) };
        let input = if self.detent.is_some() {
            let mut m = base_input.clone();
            m.pointer.wheel_delta = Vec2::ZERO;
            m
        } else {
            base_input.clone()
        };

        let scroll_delta = ui.input(|i| i.smooth_scroll_delta);
        let wheel_event_y: f32 = ui.input(|i| {
            if self.detent.is_some() {
                return 0.0;
            }
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { delta, source, .. }
                        if *source != MouseWheelSource::Momentum =>
                    {
                        Some(delta.y)
                    }
                    _ => None,
                })
                .sum()
        });
        let overlay_open = self.touch_menu.is_some()
            || self.has_modal()
            || ["thread_model", "thread_authorization"]
                .into_iter()
                .any(|name| context_menu::is_open_id(ui.ctx(), self.salt.with(name)));
        let pointer_in_rect = input.pointer.pos.is_some_and(|p| rect.contains(p));
        let no_hover = input.pointer.pos.is_none();
        let wheel_in_turns = pointer_in_rect || (no_hover && !overlay_open && steps == 0);
        self.user_scrolled = wheel_in_turns && scroll_delta != Vec2::ZERO;

        // Keep `ThreadMachine` synced with latest turns, capabilities, approvals, and stream.
        self.sync_machine(now);

        // Sync caller/test mutations to `self.jump` and mirror `machine.is_pinned()`.
        let jumping = std::mem::take(&mut self.jump);
        if jumping {
            self.apply_machine(machine::Action::JumpToBottom);
            self.jump = false;
        } else {
            self.following = self.machine.is_pinned();
            if self.viewport_ui.following != self.following {
                self.viewport_ui.following = self.following;
                if self.following {
                    self.viewport_ui.pending_reveal = None;
                }
            }
        }

        // Snapshot per-turn states once for all 3 phases.
        let total_turns = self.rows.len() + self.sending.len();
        let states: Vec<State> = self
            .rows
            .iter()
            .map(|row| self.state(&row.view, now))
            .chain(self.sending.iter().map(|_| State::Sending))
            .collect();
        let busy = states.contains(&State::Running);
        let agent = self.agent();
        let settled = self.can_edit_messages(now);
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
        let bottom_pad = if !self.embedded && total_turns > 0 {
            CONVERSATION_BOTTOM_PAD
        } else {
            0.0
        };
        let rail_rect = Rect::from_min_max(
            pos2(rect.right() - turn_minimap::RAIL_WIDTH, rect.top()),
            rect.max,
        );

        // =====================================================================
        // Phase 1 — Input (`&mut State` using previous frame's layouts)
        // =====================================================================
        let mut minimap_consumed = false;
        let mut jumped_turn: Option<(Uuid, f32)> = None;

        // 1a. Turn Minimap rail input (desktop only).
        if !touch && !self.last_turn_ys.is_empty() && !overlay_open {
            let prev_marks_owned: Vec<MinimapMarkOwned> = self
                .last_turn_ys
                .iter()
                .filter_map(|&(row_idx, y_local)| {
                    if row_idx >= total_turns {
                        return None;
                    }
                    let row = self.row_by_idx(row_idx);
                    let turn_id = row.view.id;
                    let is_running = states.get(row_idx).copied() == Some(State::Running);
                    let bookmarked = self.bookmarks.contains(&turn_id);
                    Some(MinimapMarkOwned {
                        turn_index: row_idx,
                        turn_id,
                        y_local,
                        summary: strip_code_fences_for_preview(&row.view.prompt),
                        meta: Some(clock(row.view.started)),
                        weight: row.area.height().max(40.0),
                        running: is_running || bookmarked,
                    })
                })
                .collect();
            let prev_marks: Vec<turn_minimap::TurnMark<'_>> = prev_marks_owned
                .iter()
                .map(|mk| {
                    let mut m = turn_minimap::TurnMark::new(mk.turn_index, &mk.summary)
                        .weight(mk.weight)
                        .running(mk.running);
                    if let Some(meta) = &mk.meta {
                        m = m.meta(meta);
                    }
                    m
                })
                .collect();
            let mm_props = turn_minimap::Props::new(rail_rect, rect, &prev_marks);
            let mm_out = turn_minimap::handle_input(
                &mut self.minimap_ui,
                &mm_props,
                self.last_minimap.as_ref(),
                &input,
            );
            effects.merge(mm_out.effects);
            minimap_consumed = mm_out.consumed_pointer;

            if let Some(target_row_idx) = mm_out.jump_to_turn {
                if let Some(mk) = prev_marks_owned
                    .iter()
                    .find(|mk| mk.turn_index == target_row_idx)
                {
                    if input.modifiers.command {
                        self.bookmark(mk.turn_id);
                    } else {
                        self.seek = Some((mk.turn_id, frame));
                        jumped_turn = Some((
                            mk.turn_id,
                            (mk.y_local - rect.top() - TURN_GAP / 2.0).max(0.0),
                        ));
                    }
                }
            }

            // Alt+scroll marker stepping across turns.
            if steps != 0 && !prev_marks_owned.is_empty() {
                let n = prev_marks_owned.len();
                let cur_scroll = self
                    .last_viewport
                    .map_or(self.viewport_ui.scroll_y, |l| l.effective_scroll_y);
                let landed = rect.top() + TURN_GAP / 2.0;
                let heading = self
                    .seek
                    .filter(|seek| frame < seek.1 + 3)
                    .and_then(|seek| prev_marks_owned.iter().position(|mk| mk.turn_id == seek.0));
                let more = steps.unsigned_abs() as usize;
                let stepped = match (steps.signum(), heading) {
                    (0, _) => None,
                    (_, Some(at)) => Some(at.saturating_add_signed(steps as isize)),
                    (1, None) => prev_marks_owned
                        .iter()
                        .position(|mk| (mk.y_local - cur_scroll) > landed + 1.0)
                        .map(|at| at + more - 1),
                    (_, None) => prev_marks_owned
                        .iter()
                        .rposition(|mk| (mk.y_local - cur_scroll) < landed - 1.0)
                        .map(|at| at.saturating_sub(more - 1)),
                }
                .map(|at| at.min(n - 1));
                if let Some(idx) = stepped {
                    let mk = &prev_marks_owned[idx];
                    self.seek = Some((mk.turn_id, frame));
                    jumped_turn = Some((
                        mk.turn_id,
                        (mk.y_local - rect.top() - TURN_GAP / 2.0).max(0.0),
                    ));
                }
            }
        }

        if let Some((turn_id, target_y)) = jumped_turn {
            self.apply_machine(machine::Action::ScrollToTurn {
                turn: turn_id.into_bytes(),
                target_offset_y: target_y,
            });
        }

        // 1b. Sticky bottom-following scroll viewport input.
        let wheel_up = wheel_in_turns && (scroll_delta.y > 0.0 || wheel_event_y > 0.0);
        let touch_drag = if overlay_open {
            0.0
        } else {
            ui.input(|i| {
                let active_touch = touch || i.any_touches();
                if !active_touch || !(i.pointer.primary_down() || i.any_touches()) {
                    return 0.0;
                }
                let in_vp = i
                    .pointer
                    .press_origin()
                    .or_else(|| i.pointer.interact_pos())
                    .is_some_and(|p| rect.contains(p));
                if in_vp { i.pointer.delta().y } else { 0.0 }
            })
        };
        let drag_up = touch_drag > 0.0;
        let drag_down = touch_drag < 0.0;

        let mut vp_input = if minimap_consumed || overlay_open {
            input.occlude_pointer()
        } else {
            input.clone()
        };
        // iPad trackpad two-finger scroll can arrive with `hover_pos == None`:
        // anchor pointer to viewport center so `sticky_viewport` processes the wheel delta.
        if !minimap_consumed
            && !overlay_open
            && vp_input.pointer.pos.is_none()
            && wheel_in_turns
            && (vp_input.pointer.wheel_delta.y.abs() > 1e-4 || wheel_event_y.abs() > 1e-4)
        {
            vp_input.pointer.pos = Some(rect.center());
            if vp_input.pointer.wheel_delta.y.abs() <= 1e-4 {
                vp_input.pointer.wheel_delta.y = wheel_event_y;
            }
        }

        let prev_following = self.viewport_ui.following;
        let prev_scroll_y = self.viewport_ui.scroll_y;

        // Disengage immediately on explicit upward wheel/touch-drag (matching 120Hz fine drag
        // and iPad trackpad expectations without waiting for detent accumulation).
        if !jumping && jumped_turn.is_none() && (wheel_up || drag_up) && self.viewport_ui.following
        {
            self.viewport_ui.following = false;
        }

        let vp_props_prev = sticky_viewport::Props::new(rect, self.last_content_height)
            .bottom_pad(bottom_pad)
            .fade_edges(true)
            .show_bar_on_hover(true)
            .show_jump_pill(true);
        let vp_out = sticky_viewport::handle_input(
            &mut self.viewport_ui,
            &vp_props_prev,
            self.last_viewport.as_ref(),
            &vp_input,
        );
        effects.merge(vp_out.effects);

        // Apply touch finger drag scrolling cleanly onto `viewport_ui`.
        if touch_drag.abs() > 1e-4 {
            let max_scroll = sticky_viewport::State::max_scroll(
                rect.height(),
                self.last_content_height,
                bottom_pad,
            );
            let next = (self.viewport_ui.scroll_y - touch_drag).clamp(0.0, max_scroll);
            self.viewport_ui.scroll_y = next;
            self.viewport_ui.scroll_bar.offset = next;
            if drag_down && next >= max_scroll - 4.0 {
                self.viewport_ui.following = true;
            }
            effects.request_repaint();
        }

        // Synchronize user scroll interactions into `ThreadMachine` (never re-pinning
        // `Free -> Pinned` without explicit downward scroll to bottom or JumpToBottom).
        if vp_out.jumped_to_bottom {
            self.apply_machine(machine::Action::JumpToBottom);
            self.jump = false;
        } else if !jumping && jumped_turn.is_none() {
            let max_scroll = sticky_viewport::State::max_scroll(
                rect.height(),
                self.last_content_height,
                bottom_pad,
            );
            let user_scrolled_event = prev_following != self.viewport_ui.following
                || vp_out.scrolled
                || touch_drag.abs() > 1e-4
                || wheel_up
                || drag_up;
            if user_scrolled_event {
                let wheel_down =
                    wheel_in_turns && (scroll_delta.y < 0.0 || wheel_event_y < 0.0);
                let delta_y = if wheel_up || drag_up {
                    1.0
                } else if (self.viewport_ui.following && !prev_following)
                    || wheel_down
                    || drag_down
                    || self.viewport_ui.scroll_y > prev_scroll_y + 1e-3
                {
                    -1.0
                } else if self.viewport_ui.scroll_y < prev_scroll_y - 1e-3 {
                    1.0
                } else {
                    0.0
                };
                let at_bottom =
                    self.viewport_ui.following || self.viewport_ui.scroll_y >= max_scroll - 4.0;
                self.apply_machine(machine::Action::ScrollUser {
                    delta_y,
                    new_offset_y: self.viewport_ui.scroll_y,
                    at_bottom,
                });
                self.jump = false;
            }
        }
        self.following = self.machine.is_pinned();
        self.viewport_ui.following = self.following;

        // 1c. Per-turn interactive `lb-ui` components (`message_bubble`, `status_banner`,
        // `work_trace`, `assistant_reply`) receive pointer events masked to the viewport
        // and converted into content-local coordinates.
        let child_base = if minimap_consumed || vp_out.consumed_pointer || overlay_open {
            input.occlude_pointer()
        } else {
            input.clone()
        };
        let content_input = to_content_input(&child_base, self.last_viewport.as_ref());
        let mut asked: Option<Ask> = None;
        let mut toggled_folds: Vec<machine::TurnKey> = Vec::new();

        for (at, &state) in states.iter().enumerate().take(total_turns) {
            let running = state == State::Running;
            let row_id = self.row_by_idx(at).view.id;
            let key = row_id.into_bytes();
            let mine = {
                let row = self.row_by_idx(at);
                row.view.by == self.me && row.view.device == self.device
            };
            let queued = busy
                && state == State::Sent
                && self.run.as_ref().is_some_and(|r| r.open.contains(&row_id));
            let editable =
                settled && mine && !self.embedded && agent != Agent::Runs(Harness::Antigravity);
            let forkable = !self.embedded && self.forking.is_none() && state != State::Sending;
            let editing_this = self.editing.as_ref().is_some_and(|e| e.turn == row_id);
            let show_sender = multiple_authors && self.row_by_idx(at).view.by != self.me;

            let open = self.machine.is_trace_open(key);
            let thought = self.machine.active_thought(key).map(str::to_string);
            let live_answer = self.machine.active_answer_stream(key).map(str::to_string);
            let demote_remark = self
                .machine
                .should_demote_answer_to_remark(key, !self.row_by_idx(at).view.answer.is_empty());

            let row = self.row_by_idx_mut(at);

            // Message bubble input (when not inline-editing and not a task notice).
            if !row.view.from_task && !editing_this {
                let mut b_props = message_bubble::Props::new(Vec2::ZERO)
                    .actions(true, editable, forkable)
                    .touch_reveal(touch);
                if show_sender {
                    b_props = b_props.sender(&row.view.by);
                }
                let b_out = message_bubble::handle_input(
                    &mut row.bubble,
                    &b_props,
                    row.last_bubble.as_ref(),
                    &content_input,
                );
                effects.merge(b_out.effects);
                if b_out.copy_clicked {
                    effects.copy_text(row.view.prompt.clone());
                }
                if b_out.edit_clicked {
                    asked = Some(Ask::Edit(row_id));
                }
                if b_out.fork_clicked {
                    asked = Some(Ask::Fork(row_id, false));
                }
            }

            // Queued / not-delivered status banner input.
            let untouched = row.view.steps.is_empty() && row.view.answer.is_empty();
            let queued_kind = match (state, row.view.delivered) {
                (State::Sent, _) if queued => {
                    let held = agent != Agent::Runs(Harness::Codex);
                    Some(QueuedBannerKind::Queued { send_now: held, remove: held })
                }
                (State::Ended(Outcome::Failed | Outcome::Stopped | Outcome::Lost), None)
                    if untouched =>
                {
                    Some(QueuedBannerKind::NotDelivered)
                }
                _ => None,
            };
            if let Some(ref qk) = queued_kind {
                let q_props = queued_banner_props(qk);
                let q_out = status_banner::handle_input(
                    &mut row.queued_banner,
                    &q_props,
                    row.last_queued.as_ref(),
                    &content_input,
                );
                effects.merge(q_out.effects);
                if q_out.primary_clicked {
                    asked = Some(Ask::SendNow(row_id));
                }
                if q_out.secondary_clicked {
                    asked = Some(Ask::Unsend(row_id));
                }
            }

            // Work trace input (skipped for Sent/Sending turns before work begins).
            if !matches!(state, State::Sent | State::Sending) {
                if row.trace_ui.open != open {
                    row.trace_ui.open = open;
                    row.trace_ui.body_opacity.snap(if open { 1.0 } else { 0.0 });
                }

                let remark = demote_remark.then(|| row.view.answer.clone());
                let has_work = !row.view.steps.is_empty() || remark.is_some() || thought.is_some();

                if has_work {
                    let header = turn_trace_header(state, &row.view, now);
                    let trace_steps_owned = if open {
                        let steps = build_trace_steps(
                            row,
                            running,
                            remark.as_deref(),
                            thought.as_deref(),
                            None,
                        );
                        // Sync expanded step flags from `row.opened` before input.
                        for (si, st) in steps.iter().enumerate() {
                            let exp = match &st.action {
                                TraceStepAction::Tool(id) => row.opened.contains(id),
                                _ => false,
                            };
                            row.trace_ui.set_step_expanded(si, exp);
                        }
                        steps
                    } else {
                        Vec::new()
                    };
                    let trace_steps: Vec<work_trace::Step<'_>> =
                        trace_steps_owned.iter().map(TraceStepOwned::to_step).collect();
                    let t_props = work_trace::Props::new(&header, &trace_steps).running(running);
                    let t_out = work_trace::handle_input(
                        &mut row.trace_ui,
                        &t_props,
                        row.last_trace.as_ref(),
                        &content_input,
                    );
                    effects.merge(t_out.effects);
                    if t_out.toggled_open {
                        toggled_folds.push(key);
                    }
                    if let Some(step_idx) = t_out.toggled_step {
                        if let Some(step) = trace_steps_owned.get(step_idx) {
                            match &step.action {
                                TraceStepAction::ToolGroup(group_key) => {
                                    if !row.opened.remove(group_key) {
                                        row.opened.insert(group_key.clone());
                                    }
                                    row.trace_ui.set_step_expanded(step_idx, false);
                                }
                                TraceStepAction::Tool(tool_id)
                                    if !row.opened.remove(tool_id) =>
                                {
                                    row.opened.insert(tool_id.clone());
                                }
                                _ => {}
                            }
                        }
                    }
                }

                // Assistant reply input.
                let answer_str = live_answer.as_deref().unwrap_or(row.view.answer.as_str());
                if !answer_str.trim().is_empty() {
                    let streaming = row.view.ended.is_none();
                    let r_props = assistant_reply::Props::new(0.0)
                        .streaming(streaming)
                        .actions(true, forkable)
                        .touch_reveal(touch);
                    let r_out = assistant_reply::handle_input(
                        &mut row.reply_ui,
                        &r_props,
                        row.last_reply.as_ref(),
                        &content_input,
                    );
                    effects.merge(r_out.effects);
                    if r_out.copy_clicked {
                        effects.copy_text(answer_str.to_owned());
                    }
                    if r_out.fork_clicked {
                        asked = Some(Ask::Fork(row_id, true));
                    }
                }
            }
        }

        // Apply fold toggles and queued turn actions triggered during Phase 1.
        for key in toggled_folds {
            self.apply_machine(machine::Action::ToggleFold(key));
        }
        match asked {
            Some(Ask::SendNow(turn)) => {
                self.apply_machine(machine::Action::SendQueuedNow(Some(turn.into_bytes())));
            }
            Some(Ask::Unsend(turn)) => {
                self.apply_machine(machine::Action::UnsendTurn(turn.into_bytes()));
            }
            Some(Ask::Edit(turn)) => self.edit(turn),
            Some(Ask::Fork(turn, reply)) => self.fork_message(turn, reply),
            None => {}
        }

        // Lazily allocate a read-only Markdown reader for `remark` ONLY while streaming
        // a new non-thinking reply that displaces a prior `view.answer` (never for thinking!).
        if let Some(turn_key) = self.machine.stream_phase().turn() {
            let turn_id = Uuid::from_bytes(turn_key);
            if let Some(idx) = self.rows.iter().position(|r| r.view.id == turn_id) {
                let has_settled = !self.rows[idx].view.answer.is_empty();
                if self.machine.should_demote_answer_to_remark(turn_key, has_settled)
                    && self.rows[idx].remark.is_none()
                {
                    let reader = self.reader(Some(turn_id));
                    self.rows[idx].remark = Some(reader);
                }
            }
        }

        // Begin TabEmbeds frame only on near-viewport, first-frame, or pending rows.
        let embed_cull_rect = rect.expand(200.0);
        let mut embed_active_rows = Vec::new();
        for idx in 0..total_turns {
            let row = self.row_by_idx(idx);
            let active = row.area == Rect::NOTHING
                || row.area.intersects(embed_cull_rect)
                || row.any_reader(|r| r.renderer.tab_embeds.pending());
            if active {
                embed_active_rows.push(idx);
            }
        }
        for &idx in &embed_active_rows {
            self.row_by_idx_mut(idx).for_each_reader_mut(|reader| {
                reader.renderer.tab_embeds.begin_frame(ui.ctx());
            });
        }

        // =====================================================================
        // Phase 2 — Measure & Layout (content-local Y starting at `rect.top()`)
        // =====================================================================
        let m = ui_bridge::measure_ctx(ui.ctx(), time);
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        let mut y = rect.top() + TURN_GAP.max(BARS);

        let top_note = if let Some((from, name)) = &self.forked_from {
            let name = name.as_deref().unwrap_or("another thread");
            let text =
                format!("Forked from {name}. The agent here starts from a record of it.");
            let shaped = shape_role(&m, TextRole::Caption, Some(Weight::Regular), &text, lay.width, 3);
            let note_rect = Rect::from_min_size(pos2(lay.left, y), shaped.size().to_vec2());
            y = note_rect.bottom() + TURN_GAP;
            TopNoteLayout::ForkedFrom { from: *from, shaped, rect: note_rect }
        } else if self.rows.is_empty() && self.sending.is_empty() {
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
            let shaped = shape_role(&m, TextRole::Body, Some(Weight::Regular), hint, lay.width, 8);
            let pos = pos2(lay.left, y);
            y += shaped.height();
            TopNoteLayout::EmptyHint { shaped, pos }
        } else {
            TopNoteLayout::None
        };

        let mut running_any = self.working();
        let mut turn_layouts = Vec::with_capacity(total_turns);
        let mut marks_owned = Vec::new();
        let max_bubble_w = (lay.width * 0.72).clamp(64.0, 560.0).min(lay.width);
        let max_bubble_inner = (max_bubble_w - 32.0).max(24.0);
        let trace_body_w = (lay.width - disclosure::BODY_INDENT).max(80.0);

        for (at, &state) in states.iter().enumerate().take(total_turns) {
            running_any |= !matches!(state, State::Quiet | State::Ended(_));
            let running = state == State::Running;
            let row_id = self.row_by_idx(at).view.id;
            let from_task = self.row_by_idx(at).view.from_task;
            let mine = {
                let row = self.row_by_idx(at);
                row.view.by == self.me && row.view.device == self.device
            };
            let queued = busy
                && state == State::Sent
                && self.run.as_ref().is_some_and(|r| r.open.contains(&row_id));
            let editable =
                settled && mine && !self.embedded && agent != Agent::Runs(Harness::Antigravity);
            let forkable = !self.embedded && self.forking.is_none() && state != State::Sending;
            let show_sender = multiple_authors && self.row_by_idx(at).view.by != self.me;
            let key = row_id.into_bytes();
            let open = self.machine.is_trace_open(key);
            let thought = self.machine.active_thought(key).map(str::to_string);
            let live_answer = self.machine.active_answer_stream(key).map(str::to_string);
            let demote_remark = self
                .machine
                .should_demote_answer_to_remark(key, !self.row_by_idx(at).view.answer.is_empty());
            let bookmarked = self.bookmarks.contains(&row_id);

            let turn_top = y;

            // 2a. User prompt (notice / inline edit / `message_bubble`).
            let prompt_layout = if from_task {
                let row = self.row_by_idx(at);
                let text = format!("{} · {}", row.view.prompt.trim(), clock(row.view.started));
                let text_w = (lay.width - disclosure::BODY_INDENT).max(60.0);
                let shaped = shape_role(&m, TextRole::Caption, Some(Weight::Regular), &text, text_w, 4);
                let first_h = TextRole::Caption.line_height();
                let icon_center = pos2(lay.left + 8.0, y + first_h * 0.5);
                let text_pos = pos2(lay.left + disclosure::BODY_INDENT, y);
                let spinner_center = (running && !lay.narrow)
                    .then(|| pos2(lay.left - Space::S16.pts() - 6.0, y + first_h * 0.5));
                y += shaped.height() + Space::S8.pts();
                PromptLayout::Notice { shaped, icon_center, text_pos, spinner_center }
            } else if let Some(edit) = self.editing.as_mut().filter(|e| e.turn == row_id) {
                let inner_w = (lay.width - 2.0 * PLATE_PAD.x).max(40.0);
                let h = (edit.field.measure_height(inner_w) + TEXT_DESCENDER_PAD)
                    .clamp(edit.field.row_height() + TEXT_DESCENDER_PAD, BOX_TEXT_MAX);
                let plate = Rect::from_min_size(pos2(lay.left, y), vec2(lay.width, h + 2.0 * PLATE_PAD.y));
                let inner = Rect::from_min_size(plate.min + PLATE_PAD, vec2(inner_w, h));
                y = plate.bottom() + Space::S8.pts();
                PromptLayout::InlineEdit { plate, inner }
            } else {
                let row = self.row_by_idx_mut(at);
                row.prompt.renderer.code_block_fill = Some(t.neutral_bg());
                sync_reader_text(&mut row.prompt, &row.view.prompt);
                let measured = row.prompt.measure(max_bubble_inner);
                let content_size = vec2(
                    measured.x.ceil().clamp(16.0, max_bubble_inner),
                    measured.y.max(PROMPT_SIZE),
                );
                let sender_owned = show_sender.then(|| row.view.by.clone());
                let mut b_props = message_bubble::Props::new(content_size)
                    .actions(true, editable, forkable)
                    .touch_reveal(touch)
                    .max_bubble_width(max_bubble_w);
                if let Some(s) = sender_owned.as_deref() {
                    b_props = b_props.sender(s);
                }
                let b_lay = message_bubble::layout(&b_props, pos2(lay.left, y), lay.width, &m);
                y = b_lay.rect.bottom() + Space::S8.pts();
                PromptLayout::Bubble {
                    lay: b_lay,
                    sender: sender_owned,
                    show_copy: true,
                    show_edit: editable,
                    show_fork: forkable,
                }
            };

            // 2b. Optional queued / not-delivered `status_banner`.
            let queued_layout = {
                let row = self.row_by_idx(at);
                let untouched = row.view.steps.is_empty() && row.view.answer.is_empty();
                let kind = match (state, row.view.delivered) {
                    (State::Sent, _) if queued => {
                        let held = agent != Agent::Runs(Harness::Codex);
                        Some(QueuedBannerKind::Queued { send_now: held, remove: held })
                    }
                    (State::Ended(Outcome::Failed | Outcome::Stopped | Outcome::Lost), None)
                        if untouched =>
                    {
                        Some(QueuedBannerKind::NotDelivered)
                    }
                    _ => None,
                };
                kind.map(|qk| {
                    let q_props = queued_banner_props(&qk);
                    let q_lay = status_banner::layout(&q_props, pos2(lay.left, y), lay.width, &m);
                    y = q_lay.rect.bottom() + Space::S8.pts();
                    (qk, q_lay)
                })
            };

            // 2c. Work trace + Assistant reply (skipped while Sent/Sending).
            let (trace_layout, reply_layout) = if matches!(state, State::Sent | State::Sending) {
                y = (y - Space::S8.pts()).max(turn_top);
                (TraceLayout::None, None)
            } else {
                let row = self.row_by_idx_mut(at);
                if row.trace_ui.open != open {
                    row.trace_ui.open = open;
                    row.trace_ui.body_opacity.snap(if open { 1.0 } else { 0.0 });
                }

                let remark = demote_remark.then(|| row.view.answer.clone());
                let has_work = !row.view.steps.is_empty() || remark.is_some() || thought.is_some();
                let coalesced_steered = matches!(state, State::Ended(Outcome::Steered))
                    && row.view.steps.is_empty()
                    && row.view.answer.is_empty()
                    && row.view.delivered.is_some();
                let header = turn_trace_header(state, &row.view, now);

                let trace_lay = if has_work {
                    let origin = pos2(lay.left, y);
                    if !open {
                        let width_bits = lay.width.to_bits();
                        let w_lay = if !running && matches!(state, State::Ended(_)) {
                            let cached = row.cached_closed_trace.as_ref().and_then(
                                |(cw, cp, ch, cached_lay)| {
                                    (*cw == width_bits && *cp == ppp_bits && ch == &header)
                                        .then(|| translate_closed_trace_layout(cached_lay.clone(), origin))
                                },
                            );
                            if let Some(hit) = cached {
                                hit
                            } else {
                                let t_props = work_trace::Props::new(&header, &[]).running(false);
                                let computed = work_trace::layout(
                                    &row.trace_ui,
                                    &t_props,
                                    origin,
                                    lay.width,
                                    &m,
                                );
                                row.cached_closed_trace = Some((
                                    width_bits,
                                    ppp_bits,
                                    header.clone(),
                                    computed.clone(),
                                ));
                                computed
                            }
                        } else {
                            let t_props = work_trace::Props::new(&header, &[]).running(running);
                            work_trace::layout(&row.trace_ui, &t_props, origin, lay.width, &m)
                        };
                        y = w_lay.rect.bottom() + Space::S8.pts();
                        TraceLayout::WorkTrace {
                            header,
                            running,
                            open: false,
                            steps: Vec::new(),
                            lay: w_lay,
                            step_rects: Vec::new(),
                        }
                    } else {
                        let steps_owned = build_trace_steps(
                            row,
                            running,
                            remark.as_deref(),
                            thought.as_deref(),
                            Some(trace_body_w),
                        );
                        for (si, st) in steps_owned.iter().enumerate() {
                            let exp = match &st.action {
                                TraceStepAction::Tool(id) => row.opened.contains(id),
                                _ => false,
                            };
                            row.trace_ui.set_step_expanded(si, exp);
                        }
                        let steps: Vec<work_trace::Step<'_>> =
                            steps_owned.iter().map(TraceStepOwned::to_step).collect();
                        let t_props = work_trace::Props::new(&header, &steps).running(running);
                        let w_lay =
                            work_trace::layout(&row.trace_ui, &t_props, origin, lay.width, &m);
                        let step_rects =
                            compute_trace_step_rects(&w_lay, &steps_owned, origin, lay.width);
                        y = w_lay.rect.bottom() + Space::S8.pts();
                        TraceLayout::WorkTrace {
                            header,
                            running,
                            open: true,
                            steps: steps_owned,
                            lay: w_lay,
                            step_rects,
                        }
                    }
                } else if coalesced_steered {
                    // Coalesced queued message delivered with a following message: stack
                    // consecutive user bubbles cleanly without an empty "Worked for under 1s" stub.
                    y = (y - Space::S8.pts()).max(turn_top);
                    TraceLayout::None
                } else {
                    let text_x = lay.left + if running { disclosure::BODY_INDENT } else { 0.0 };
                    let text_w = (lay.left + lay.width - text_x).max(60.0);
                    let text_w_bits = text_w.to_bits();
                    let shaped = if !running && matches!(state, State::Ended(_)) {
                        let cached = row.cached_quiet_header.as_ref().and_then(
                            |(cw, cp, ch, sh)| {
                                (*cw == text_w_bits && *cp == ppp_bits && ch == &header)
                                    .then(|| sh.clone())
                            },
                        );
                        if let Some(hit) = cached {
                            hit
                        } else {
                            let computed = shape_role(
                                &m,
                                TextRole::Caption,
                                Some(Weight::Regular),
                                &header,
                                text_w,
                                1,
                            );
                            row.cached_quiet_header = Some((
                                text_w_bits,
                                ppp_bits,
                                header.clone(),
                                computed.clone(),
                            ));
                            computed
                        }
                    } else {
                        shape_role(
                            &m,
                            TextRole::Caption,
                            Some(Weight::Regular),
                            &header,
                            text_w,
                            1,
                        )
                    };
                    let row_h = shaped.height().max(20.0);
                    let cy = y + row_h * 0.5;
                    let text_pos = pos2(text_x, shaped.metrics.box_top_for_optical_center(cy));
                    let spinner_center = running.then(|| pos2(lay.left + 8.0, cy));
                    y += row_h + Space::S8.pts();
                    TraceLayout::QuietHeader { label: shaped, text_pos, spinner_center }
                };

                // Assistant reply (`assistant_reply`).
                let answer_text = live_answer.unwrap_or_else(|| row.view.answer.clone());
                let error_detail = matches!(state, State::Ended(Outcome::Failed))
                    .then(|| row.view.ended.as_ref().and_then(|e| e.detail.clone()))
                    .flatten();

                let reply_lay = if !answer_text.trim().is_empty() {
                    sync_reader_text(&mut row.answer, &answer_text);
                    let prose_h = row.answer.measure_height(lay.width);
                    let streaming = row.view.ended.is_none();
                    let mut r_props = assistant_reply::Props::new(prose_h)
                        .streaming(streaming)
                        .actions(true, forkable)
                        .touch_reveal(touch);
                    if let Some(detail) = error_detail.as_deref() {
                        r_props = r_props.error("Turn failed", Some(detail), None);
                    }
                    let r_lay = assistant_reply::layout(&r_props, pos2(lay.left, y), lay.width, &m);
                    y = r_lay.rect.bottom();
                    Some(ReplyLayout {
                        kind: ReplySlotKind::Answer,
                        streaming,
                        show_copy: true,
                        show_fork: forkable,
                        error_detail,
                        lay: r_lay,
                    })
                } else if !open {
                    // Fallback: when a folded turn has no final `view.answer`, keep the last
                    // intermediate `Step::Said` visible so the reply isn't hidden.
                    let fallback = row.view.steps.iter().enumerate().rev().find_map(|(i, s)| {
                        match s {
                            Step::Said(txt) if !txt.trim().is_empty() => Some((i, txt.clone())),
                            _ => None,
                        }
                    });
                    if let Some((said_idx, said_text)) = fallback {
                        let prose_h = if let Some(reader) = row.said.get_mut(&said_idx) {
                            sync_reader_text(reader, &said_text);
                            reader.measure_height(lay.width)
                        } else {
                            0.0
                        };
                        let mut r_props = assistant_reply::Props::new(prose_h)
                            .streaming(true)
                            .actions(false, false);
                        if let Some(detail) = error_detail.as_deref() {
                            r_props = r_props.error("Turn failed", Some(detail), None);
                        }
                        let r_lay =
                            assistant_reply::layout(&r_props, pos2(lay.left, y), lay.width, &m);
                        y = r_lay.rect.bottom();
                        Some(ReplyLayout {
                            kind: ReplySlotKind::FallbackSaid(said_idx),
                            streaming: true,
                            show_copy: false,
                            show_fork: false,
                            error_detail,
                            lay: r_lay,
                        })
                    } else if let Some(detail) = error_detail.as_deref() {
                        let r_props = assistant_reply::Props::new(0.0)
                            .streaming(true)
                            .actions(false, false)
                            .error("Turn failed", Some(detail), None);
                        let r_lay =
                            assistant_reply::layout(&r_props, pos2(lay.left, y), lay.width, &m);
                        y = r_lay.rect.bottom();
                        Some(ReplyLayout {
                            kind: ReplySlotKind::ErrorOnly,
                            streaming: true,
                            show_copy: false,
                            show_fork: false,
                            error_detail,
                            lay: r_lay,
                        })
                    } else {
                        None
                    }
                } else if let Some(detail) = error_detail.as_deref() {
                    let r_props = assistant_reply::Props::new(0.0)
                        .streaming(true)
                        .actions(false, false)
                        .error("Turn failed", Some(detail), None);
                    let r_lay = assistant_reply::layout(&r_props, pos2(lay.left, y), lay.width, &m);
                    y = r_lay.rect.bottom();
                    Some(ReplyLayout {
                        kind: ReplySlotKind::ErrorOnly,
                        streaming: true,
                        show_copy: false,
                        show_fork: false,
                        error_detail,
                        lay: r_lay,
                    })
                } else {
                    None
                };

                (trace_lay, reply_lay)
            };

            let turn_end = y;
            y += TURN_GAP;

            // Optional session boundary divider (`status_banner::divider`).
            let divider_layout = dividers.get(&row_id).map(|label| {
                let d_props = status_banner::divider::Props::new(label);
                let d_lay = status_banner::divider::layout(
                    &d_props,
                    pos2(lay.left, y - TURN_GAP * 0.5),
                    lay.width,
                    &m,
                );
                y = d_lay.rect.bottom() + TURN_GAP;
                (label.clone(), d_lay)
            });

            if !from_task {
                let row = self.row_by_idx(at);
                marks_owned.push(MinimapMarkOwned {
                    turn_index: at,
                    turn_id: row_id,
                    y_local: turn_top,
                    summary: strip_code_fences_for_preview(&row.view.prompt),
                    meta: Some(clock(row.view.started)),
                    weight: (turn_end - turn_top).max(40.0),
                    running: running || bookmarked,
                });
            }

            turn_layouts.push(TurnFrameLayout {
                row_idx: at,
                turn_id: row_id,
                y_start: turn_top,
                y_end: turn_end,
                prompt: prompt_layout,
                queued: queued_layout,
                trace: trace_layout,
                reply: reply_layout,
                divider: divider_layout,
            });
        }

        if total_turns > 0 {
            y = (y - TURN_GAP).max(rect.top());
        }
        let content_height = (y - rect.top()).max(0.0);
        let vp_props = sticky_viewport::Props::new(rect, content_height)
            .bottom_pad(bottom_pad)
            .fade_edges(true)
            .show_bar_on_hover(true)
            .show_jump_pill(true);
        let vp_lay = sticky_viewport::layout(&self.viewport_ui, &vp_props);

        // Keep `ThreadMachine` and `Thread` scroll fields synced deterministically on the
        // SAME frame (zero bounce; `LayoutMeasured` never flips `Free -> Pinned`).
        if (content_height - self.last_content_height).abs() > 0.5
            || (vp_lay.effective_scroll_y - self.last_scroll_offset).abs() > 0.5
            || self.last_viewport.is_none()
        {
            self.apply_machine(machine::Action::LayoutMeasured {
                content_height,
                viewport_height: rect.height(),
                effective_scroll_y: vp_lay.effective_scroll_y,
            });
        }
        self.last_content_height = content_height;
        self.last_scroll_offset = vp_lay.effective_scroll_y;
        self.viewport_ui.scroll_y = vp_lay.effective_scroll_y;
        self.viewport_ui.scroll_bar.offset = vp_lay.effective_scroll_y;
        self.last_viewport = Some(vp_lay);
        self.following = self.machine.is_pinned();

        // Determine currently visible active turn for the minimap rail.
        let active_turn_idx = marks_owned
            .iter()
            .rev()
            .find(|mk| (mk.y_local - vp_lay.effective_scroll_y) <= rect.center().y)
            .or_else(|| marks_owned.first())
            .map(|mk| mk.turn_index);
        let minimap_marks: Vec<turn_minimap::TurnMark<'_>> = marks_owned
            .iter()
            .map(|mk| {
                let mut m = turn_minimap::TurnMark::new(mk.turn_index, &mk.summary)
                    .weight(mk.weight)
                    .running(mk.running);
                if let Some(meta) = &mk.meta {
                    m = m.meta(meta);
                }
                m
            })
            .collect();
        let minimap_layout = if !touch && !minimap_marks.is_empty() {
            let mm_props =
                turn_minimap::Props::new(rail_rect, rect, &minimap_marks).active_turn(active_turn_idx);
            Some(turn_minimap::layout(&self.minimap_ui, &mm_props, &m))
        } else {
            None
        };
        valid_until = ui_bridge::merge_valid_until(valid_until, m.valid_until());
        self.last_turn_ys = marks_owned
            .iter()
            .map(|mk| (mk.turn_index, mk.y_local))
            .collect();
        self.last_minimap = minimap_layout.clone();

        // =====================================================================
        // Phase 3 — Paint (clipped to `vp_lay.viewport`, translated by `-scroll_y`)
        // =====================================================================
        let mut transcript_ui = ui.new_child(UiBuilder::new().max_rect(rect));
        transcript_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        let mut p = ui_bridge::paint_ctx(&transcript_ui, time);
        let scroll_vec = vec2(0.0, -vp_lay.effective_scroll_y);

        sticky_viewport::paint_clipped(&vp_lay, &mut p, |p| {
            // 3a. Top forked-from banner or empty-thread hint.
            match &top_note {
                TopNoteLayout::ForkedFrom { from, shaped, rect: local_r } => {
                    let screen_r = p.apply_rect(*local_r);
                    let resp = transcript_ui
                        .interact(screen_r, self.salt.with("thread_forked_from"), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.clicked() {
                        transcript_ui.ctx().open_file(*from, true);
                    }
                    shaped.paint_at(p, local_r.min, Ink::Secondary.resolve(cs));
                }
                TopNoteLayout::EmptyHint { shaped, pos } => {
                    shaped.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                }
                TopNoteLayout::None => {}
            }

            // 3b. Every turn in chronological order (with off-screen culling).
            let focused_id = transcript_ui.memory(|m| m.focused());
            let cull_rect = rect.expand(48.0);
            for turn in turn_layouts {
                let salt = self.salt.with(turn.turn_id);
                let screen_area = Rect::from_min_max(
                    pos2(lay.left, turn.y_start + scroll_vec.y),
                    pos2(lay.left + lay.width, turn.y_end + scroll_vec.y),
                );
                let visible = screen_area.intersects(cull_rect);
                let editing_this = self.editing.as_ref().is_some_and(|e| e.turn == turn.turn_id);
                let has_focus = focused_id.is_some_and(|focused| {
                    if focused == salt.with("prompt")
                        || focused == salt.with("answer")
                        || focused == salt.with("remark")
                        || focused == salt.with("edit_prompt")
                    {
                        return true;
                    }
                    let row = self.row_by_idx(turn.row_idx);
                    row.said.keys().any(|idx| focused == salt.with(("said", *idx)))
                        || row
                            .shots
                            .keys()
                            .any(|id| focused == salt.with(("shots", id.as_str())))
                });
                let focused_or_editing = editing_this || has_focus;

                if !visible && !focused_or_editing {
                    let row = self.row_by_idx_mut(turn.row_idx);
                    row.last_bubble = match turn.prompt {
                        PromptLayout::Bubble { lay: b_lay, .. } => Some(b_lay),
                        PromptLayout::Notice { .. } | PromptLayout::InlineEdit { .. } => None,
                    };
                    row.last_queued = turn.queued.map(|(_, q_lay)| q_lay);
                    match turn.trace {
                        TraceLayout::WorkTrace { open, lay: t_lay, .. } => {
                            row.trace = if open {
                                t_lay
                                    .disclosure
                                    .body_rect
                                    .unwrap_or(t_lay.rect)
                                    .translate(scroll_vec)
                            } else {
                                Rect::NOTHING
                            };
                            row.last_trace = Some(t_lay);
                        }
                        TraceLayout::None | TraceLayout::QuietHeader { .. } => {
                            row.trace = Rect::NOTHING;
                            row.last_trace = None;
                        }
                    }
                    row.last_reply = turn.reply.map(|r| r.lay);
                    row.area = screen_area;
                    if let Some((label, d_lay)) = turn.divider {
                        let d_screen = p.apply_rect(d_lay.rect);
                        if d_screen.intersects(cull_rect) {
                            let d_props = status_banner::divider::Props::new(&label);
                            status_banner::divider::paint(&d_props, &d_lay, cs, p);
                            let _ = ui_bridge::register_rect(
                                &transcript_ui,
                                d_screen,
                                self.salt.with(("session_divider", turn.turn_id)),
                            );
                        }
                    }
                    continue;
                }

                // Prompt
                match turn.prompt {
                    PromptLayout::Notice { shaped, icon_center, text_pos, spinner_center } => {
                        paint_icon_centered(
                            p,
                            icon_center,
                            phosphor::ARROW_BEND_DOWN_RIGHT,
                            13.0,
                            IconVariant::Regular,
                            Ink::Secondary.resolve(cs),
                        );
                        shaped.paint_at(p, text_pos, Ink::Secondary.resolve(cs));
                        if let Some(sc) = spinner_center {
                            paint_spinner(
                                p,
                                sc,
                                5.0,
                                p.time,
                                cs.accent().solid,
                                Some(cs.neutral.border_subtle),
                            );
                        }
                        self.row_by_idx_mut(turn.row_idx).last_bubble = None;
                    }
                    PromptLayout::InlineEdit { plate, inner } => {
                        let screen_plate = p.apply_rect(plate);
                        let screen_inner = p.apply_rect(inner);
                        p.rect_filled(plate, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
                        p.rect_stroke(
                            plate,
                            Radii::SURFACE,
                            Stroke::new(1.0, cs.accent().solid),
                            egui::StrokeKind::Inside,
                        );
                        if let Some(edit) = self.editing.as_mut().filter(|e| e.turn == turn.turn_id) {
                            edit.rect = screen_inner;
                            let editor_id = salt.with("edit_prompt");
                            edit.field.renderer.code_block_fill = Some(t.neutral_bg());
                            if screen_plate.intersects(rect) {
                                edit.field.show(&mut transcript_ui, screen_inner, editor_id);
                                edit.field.show_completions(&mut transcript_ui);
                            }
                        }
                        self.row_by_idx_mut(turn.row_idx).last_bubble = None;
                    }
                    PromptLayout::Bubble { lay: b_lay, sender, show_copy, show_edit, show_fork } => {
                        let mut b_props = message_bubble::Props::new(b_lay.content_rect.size())
                            .actions(show_copy, show_edit, show_fork)
                            .touch_reveal(touch)
                            .max_bubble_width(max_bubble_w);
                        if let Some(s) = sender.as_deref() {
                            b_props = b_props.sender(s);
                        }
                        let row = self.row_by_idx_mut(turn.row_idx);
                        let prompt_id = salt.with("prompt");
                        message_bubble::paint_with_slot(
                            &row.bubble,
                            &b_props,
                            &b_lay,
                            cs,
                            p,
                            |content_rect, p| {
                                let screen_rect = p.apply_rect(content_rect);
                                paint_md_slot(
                                    &mut transcript_ui,
                                    &mut row.prompt,
                                    prompt_id,
                                    screen_rect,
                                    rect,
                                );
                            },
                        );
                        let bubble_screen = p.apply_rect(b_lay.bubble_rect);
                        let hit =
                            ui_bridge::register_rect(&transcript_ui, bubble_screen, salt.with("message"));
                        message_card_tooltip(
                            &transcript_ui,
                            cs,
                            agent,
                            &hit,
                            bubble_screen,
                            &row.view,
                            time,
                        );
                        if touch || row.bubble.hovered {
                            if let Some(bl) = &b_lay.copy_btn {
                                let r = ui_bridge::register_touch_target(
                                    &transcript_ui,
                                    p.apply_rect(bl.rect),
                                    salt.with("copy_prompt"),
                                    touch,
                                );
                                tip_text(transcript_ui.ctx(), &r, "Copy the message");
                            }
                            if let Some(bl) = &b_lay.edit_btn {
                                let r = ui_bridge::register_touch_target(
                                    &transcript_ui,
                                    p.apply_rect(bl.rect),
                                    salt.with("Edit this message"),
                                    touch,
                                );
                                tip_text(transcript_ui.ctx(), &r, "Edit this message");
                            }
                            if let Some(bl) = &b_lay.fork_btn {
                                let r = ui_bridge::register_touch_target(
                                    &transcript_ui,
                                    p.apply_rect(bl.rect),
                                    salt.with("Fork through this message"),
                                    touch,
                                );
                                tip_text(transcript_ui.ctx(), &r, "Fork from this message");
                            }
                        }
                        row.last_bubble = Some(b_lay);
                    }
                }

                // Queued / not-delivered banner
                if let Some((qk, q_lay)) = turn.queued {
                    let q_props = queued_banner_props(&qk);
                    let row = self.row_by_idx_mut(turn.row_idx);
                    status_banner::paint(&row.queued_banner, &q_props, &q_lay, cs, p);
                    if matches!(qk, QueuedBannerKind::Queued { .. }) {
                        if let Some(bl) = &q_lay.primary_btn {
                            let r = ui_bridge::register_rect(
                                &transcript_ui,
                                p.apply_rect(bl.rect),
                                salt.with(("ask", 0usize)),
                            );
                            tip_text(
                                transcript_ui.ctx(),
                                &r,
                                "Stop what's underway and go on from this message",
                            );
                        }
                        if let Some(bl) = &q_lay.secondary_btn {
                            let r = ui_bridge::register_rect(
                                &transcript_ui,
                                p.apply_rect(bl.rect),
                                salt.with(("ask", 1usize)),
                            );
                            tip_text(transcript_ui.ctx(), &r, "Take this message back");
                        }
                    }
                    row.last_queued = Some(q_lay);
                } else {
                    self.row_by_idx_mut(turn.row_idx).last_queued = None;
                }

                // Work trace
                match turn.trace {
                    TraceLayout::None => {
                        let row = self.row_by_idx_mut(turn.row_idx);
                        row.trace = Rect::NOTHING;
                        row.last_trace = None;
                    }
                    TraceLayout::QuietHeader { label, text_pos, spinner_center } => {
                        if let Some(sc) = spinner_center {
                            paint_spinner(
                                p,
                                sc,
                                4.5,
                                p.time,
                                cs.accent().solid,
                                Some(cs.neutral.border_subtle),
                            );
                        }
                        label.paint_at(p, text_pos, Ink::Secondary.resolve(cs));
                        let row = self.row_by_idx_mut(turn.row_idx);
                        row.trace = Rect::NOTHING;
                        row.last_trace = None;
                    }
                    TraceLayout::WorkTrace {
                        header,
                        running,
                        open,
                        steps: steps_owned,
                        lay: t_lay,
                        step_rects,
                    } => {
                        let steps: Vec<work_trace::Step<'_>> =
                            steps_owned.iter().map(TraceStepOwned::to_step).collect();
                        let t_props = work_trace::Props::new(&header, &steps).running(running);
                        let row = self.row_by_idx_mut(turn.row_idx);
                        work_trace::paint_with_slots(
                            &row.trace_ui,
                            &t_props,
                            &t_lay,
                            cs,
                            p,
                            |step_idx, _kind, slot_rect, p| {
                                let screen_rect = p.apply_rect(slot_rect);
                                if let Some(owned) = steps_owned.get(step_idx) {
                                    match &owned.action {
                                        TraceStepAction::Said(orig_idx) => {
                                            if let Some(reader) = row.said.get_mut(orig_idx) {
                                                let id = salt.with(("said", *orig_idx));
                                                paint_md_slot(
                                                    &mut transcript_ui,
                                                    reader,
                                                    id,
                                                    screen_rect,
                                                    rect,
                                                );
                                            }
                                        }
                                        TraceStepAction::Shot(tool_id) => {
                                            if let Some(shots) = row.shots.get_mut(tool_id) {
                                                let id = salt.with(("shots", tool_id.as_str()));
                                                paint_md_slot(
                                                    &mut transcript_ui,
                                                    shots,
                                                    id,
                                                    screen_rect,
                                                    rect,
                                                );
                                            }
                                        }
                                        TraceStepAction::Remark => {
                                            if let Some(reader) = &mut row.remark {
                                                let id = salt.with("remark");
                                                paint_md_slot(
                                                    &mut transcript_ui,
                                                    reader,
                                                    id,
                                                    screen_rect,
                                                    rect,
                                                );
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            },
                        );
                        // Register egui rects for trace header & step rows (group/tool tests).
                        let _ = ui_bridge::register_rect(
                            &transcript_ui,
                            p.apply_rect(t_lay.disclosure.header_rect),
                            salt.with("fold"),
                        );
                        if open {
                            for (st, sr) in steps_owned.iter().zip(&step_rects) {
                                let screen_sr = p.apply_rect(*sr);
                                match &st.action {
                                    TraceStepAction::ToolGroup(key) => {
                                        let _ = ui_bridge::register_rect(
                                            &transcript_ui,
                                            screen_sr,
                                            salt.with(("tool_group", key.as_str())),
                                        );
                                    }
                                    TraceStepAction::Tool(tool_id) => {
                                        let _ = ui_bridge::register_rect(
                                            &transcript_ui,
                                            screen_sr,
                                            salt.with(("tool", tool_id.as_str())),
                                        );
                                    }
                                    _ => {}
                                }
                            }
                            row.trace = t_lay
                                .disclosure
                                .body_rect
                                .unwrap_or(t_lay.rect)
                                .translate(scroll_vec);
                        } else {
                            row.trace = Rect::NOTHING;
                        }
                        row.last_trace = Some(t_lay);
                    }
                }

                // Assistant reply
                if let Some(reply) = turn.reply {
                    let mut r_props = assistant_reply::Props::new(reply.lay.content_rect.height())
                        .streaming(reply.streaming)
                        .actions(reply.show_copy, reply.show_fork)
                        .touch_reveal(touch);
                    if let Some(detail) = reply.error_detail.as_deref() {
                        r_props = r_props.error("Turn failed", Some(detail), None);
                    }
                    let row = self.row_by_idx_mut(turn.row_idx);
                    assistant_reply::paint_with_slot(
                        &row.reply_ui,
                        &r_props,
                        &reply.lay,
                        cs,
                        p,
                        |content_rect, p| {
                            let screen_rect = p.apply_rect(content_rect);
                            match reply.kind {
                                ReplySlotKind::Answer => {
                                    paint_md_slot(
                                        &mut transcript_ui,
                                        &mut row.answer,
                                        salt.with("answer"),
                                        screen_rect,
                                        rect,
                                    );
                                }
                                ReplySlotKind::FallbackSaid(orig_idx) => {
                                    if let Some(reader) = row.said.get_mut(&orig_idx) {
                                        paint_md_slot(
                                            &mut transcript_ui,
                                            reader,
                                            salt.with(("said", orig_idx)),
                                            screen_rect,
                                            rect,
                                        );
                                    }
                                }
                                ReplySlotKind::ErrorOnly => {}
                            }
                        },
                    );
                    if !reply.streaming && (touch || row.reply_ui.hovered) {
                        if let Some(bl) = &reply.lay.copy_btn {
                            let r = ui_bridge::register_touch_target(
                                &transcript_ui,
                                p.apply_rect(bl.rect),
                                salt.with("copy_answer"),
                                touch,
                            );
                            tip_text(transcript_ui.ctx(), &r, "Copy the answer");
                        }
                        if let Some(bl) = &reply.lay.fork_btn {
                            let r = ui_bridge::register_touch_target(
                                &transcript_ui,
                                p.apply_rect(bl.rect),
                                salt.with("Fork through this reply"),
                                touch,
                            );
                            tip_text(transcript_ui.ctx(), &r, "Fork through this reply");
                        }
                    }
                    row.last_reply = Some(reply.lay);
                } else {
                    self.row_by_idx_mut(turn.row_idx).last_reply = None;
                }

                // Session boundary divider
                if let Some((label, d_lay)) = turn.divider {
                    let d_props = status_banner::divider::Props::new(&label);
                    status_banner::divider::paint(&d_props, &d_lay, cs, p);
                    let _ = ui_bridge::register_rect(
                        &transcript_ui,
                        p.apply_rect(d_lay.rect),
                        self.salt.with(("session_divider", turn.turn_id)),
                    );
                }

                self.row_by_idx_mut(turn.row_idx).area = screen_area;
            }
        });

        // 3c. Scroll chrome (open-edge fades, OnHover scrollbar, floating jump pill).
        sticky_viewport::paint_chrome(
            &self.viewport_ui,
            &vp_props,
            &vp_lay,
            SurfaceGround::Canvas,
            cs,
            &mut p,
        );

        // 3d. Turn minimap rail & floating hover preview popover (desktop only).
        if let Some(mm_lay) = &minimap_layout {
            let _ = ui_bridge::register_rect(&transcript_ui, mm_lay.rail_rect, self.salt.with("thread_rail"));
            turn_minimap::paint_rail(&self.minimap_ui, mm_lay, cs, &mut p);
            if let Some(pop) = &mm_lay.popover {
                if self.minimap_ui.hovered_idx.is_some() {
                    let area_id = self.salt.with("thread_mark_card");
                    let area_resp = egui::Area::new(area_id)
                        .order(Order::Tooltip)
                        .fixed_pos(pop.rect.min)
                        .interactable(false)
                        .fade_in(false)
                        .show(ui.ctx(), |ui| {
                            let (_, _) = ui.allocate_exact_size(pop.rect.size(), Sense::hover());
                            let mut pop_p = ui_bridge::paint_ctx(ui, time);
                            turn_minimap::paint_popover(&self.minimap_ui, mm_lay, cs, &mut pop_p);
                            pop_p.valid_until
                        });
                    valid_until = ui_bridge::merge_valid_until(valid_until, area_resp.inner);
                } else {
                    // Paint fading-out popover directly on viewport painter after pointer leaves
                    // so the Tooltip Area closes immediately while the exit spring finishes.
                    turn_minimap::paint_popover(&self.minimap_ui, mm_lay, cs, &mut p);
                }
            }
        }

        valid_until = ui_bridge::merge_valid_until(valid_until, p.valid_until);

        // Finalize TabEmbeds on the rows ticked this frame.
        let mut tab_embeds_pending = false;
        for &idx in &embed_active_rows {
            self.row_by_idx_mut(idx).for_each_reader_mut(|reader| {
                reader.renderer.tab_embeds.end_frame();
                tab_embeds_pending |= reader.renderer.tab_embeds.pending();
            });
        }
        if tab_embeds_pending {
            effects.request_repaint();
        }
        if running_any {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }

        (effects, valid_until)
    }

    // =========================================================================
    // Approval Deck (`lb-ui::compositions::thread::approval_deck`)
    // =========================================================================

    pub(super) fn prepare_approval_deck(
        &mut self,
        ui: &Ui,
        lay: &Lay,
        elsewhere: bool,
        input: &FrameInput,
        time: f64,
    ) -> (Option<ApprovalDeckFrame>, FrameEffects, Option<f64>) {
        let mut effects = FrameEffects::default();
        let approvals = self.approvals();
        if self.embedded || elsewhere || approvals.is_empty() {
            self.last_approval_layout = None;
            self.approval_scroll = scroll::State::new();
            self.approval_scroll_id = None;
            self.last_approval_scroll = None;
            return (None, effects, None);
        }

        let count = approvals.len();
        let active_idx = self.machine.selected_approval().min(count.saturating_sub(1));
        let approval = approvals[active_idx].clone();
        if self.approval_scroll_id.as_deref() != Some(approval.id.as_str()) {
            self.approval_scroll = scroll::State::new();
            self.approval_scroll_id = Some(approval.id.clone());
            self.last_approval_scroll = None;
        }
        let title = format!("{} asks for permission", self.agent().title());
        let width = (lay.width - 2.0 * APPROVAL_SIDE_INSET).max(240.0);
        let code_slot_w = (width - 2.0 * Space::S16.pts() - 2.0 * Space::S12.pts()).max(80.0);

        let md = Self::approval_code_md(&approval);
        sync_reader_text(&mut self.approval_code, &md);
        let full_code_h = self.approval_code.measure_height(code_slot_w) + APPROVAL_CODE_BOTTOM_PAD;
        let view_code_h = full_code_h.min(APPROVAL_CODE_MAX);

        if full_code_h > APPROVAL_CODE_MAX {
            let sc_props = scroll::Props::new(view_code_h, full_code_h);
            let sc_out = scroll::handle_input(
                &mut self.approval_scroll,
                &sc_props,
                self.last_approval_scroll.as_ref(),
                input,
            );
            effects.merge(sc_out.effects);
        } else {
            self.approval_scroll.offset = 0.0;
            self.last_approval_scroll = None;
        }

        let props = Self::build_approval_props(
            &title,
            &approval,
            active_idx,
            count,
            view_code_h,
        );

        // Phase 1 — Input on last frame's approval deck layout.
        let out = approval_deck::handle_input(
            &mut self.approval_ui,
            &props,
            self.last_approval_layout.as_ref(),
            input,
        );
        effects.merge(out.effects);
        if let Some(decision) = out.decision {
            let decision = match decision {
                approval_deck::Decision::Allow => machine::ApprovalDecision::Allow,
                approval_deck::Decision::AllowAlways => machine::ApprovalDecision::AllowAlways,
                approval_deck::Decision::Deny => machine::ApprovalDecision::Deny,
            };
            self.apply_machine(machine::Action::ResolveApproval {
                id: approval.id.clone(),
                decision,
            });
            self.last_approval_layout = None;
            self.last_approval_scroll = None;
            return (None, effects, None);
        }

        // Click on queue badge cycles through queued approvals when > 1.
        if count > 1 && input.pointer.primary_released {
            if let (Some(pt), Some(prev)) = (input.pointer.pos, self.last_approval_layout.as_ref())
            {
                if prev
                    .queue_badge
                    .as_ref()
                    .is_some_and(|(_, bl)| bl.rect.contains(pt))
                {
                    let next_idx = (active_idx + 1) % count;
                    self.apply_machine(machine::Action::SelectApproval(next_idx));
                    effects.request_repaint();
                }
            }
        }

        // Phase 2 — Measure exact height at target width.
        let m = ui_bridge::measure_ctx(ui.ctx(), time);
        let measured = approval_deck::layout(&props, Pos2::ZERO, width, &m);
        let height = measured.rect.height() + APPROVAL_GAP_BOTTOM;
        let valid_until = m.valid_until();

        (
            Some(ApprovalDeckFrame {
                approval,
                active_idx,
                count,
                title,
                full_code_h,
                view_code_h,
                height,
            }),
            effects,
            valid_until,
        )
    }

    pub(super) fn paint_approval_deck(
        &mut self,
        ui: &mut Ui,
        cs: &ColorSystem,
        lay: &Lay,
        box_top: f32,
        frame: &ApprovalDeckFrame,
        time: f64,
    ) -> Option<f64> {
        let width = (lay.width - 2.0 * APPROVAL_SIDE_INSET).max(240.0);
        let card_h = (frame.height - APPROVAL_GAP_BOTTOM).max(0.0);
        let origin = pos2(lay.left + APPROVAL_SIDE_INSET, box_top - card_h - APPROVAL_GAP_BOTTOM);
        let props = Self::build_approval_props(
            &frame.title,
            &frame.approval,
            frame.active_idx,
            frame.count,
            frame.view_code_h,
        );
        let m = ui_bridge::measure_ctx(ui.ctx(), time);
        let deck_lay = approval_deck::layout(&props, origin, width, &m);
        let mut valid_until = m.valid_until();

        self.approval_code.renderer.code_block_fill = Some(cs.neutral.canvas);
        let mut p = ui_bridge::paint_ctx(ui, time);
        let code_salt = self.salt.with(("approval_code", &frame.approval.id));
        let full_code_h = frame.full_code_h;
        let needs_scroll = full_code_h > APPROVAL_CODE_MAX;
        let mut next_approval_scroll: Option<scroll::Layout> = None;

        approval_deck::paint_with_code_slot(
            &self.approval_ui,
            &props,
            &deck_lay,
            cs,
            &mut p,
            |code_slot, p| {
                if needs_scroll {
                    let sc_props = scroll::Props::new(code_slot.height(), full_code_h);
                    let sc_lay = scroll::layout(&self.approval_scroll, &sc_props, code_slot);
                    let clip = code_slot.intersect(ui.clip_rect());
                    ui.scope_builder(UiBuilder::new().max_rect(code_slot), |ui| {
                        ui.set_clip_rect(clip);
                        let _ = self.approval_code.handle_input(ui.ctx(), code_salt);
                        ui.push_id(code_salt, |ui| {
                            self.approval_code.show(ui, sc_lay.content_rect, code_salt);
                        });
                    });
                    scroll::paint_chrome(
                        &self.approval_scroll,
                        &sc_props,
                        &sc_lay,
                        SurfaceGround::Chrome,
                        cs,
                        p,
                    );
                    next_approval_scroll = Some(sc_lay);
                } else {
                    let _ = self.approval_code.handle_input(ui.ctx(), code_salt);
                    ui.push_id(code_salt, |ui| {
                        self.approval_code.show(ui, code_slot, code_salt)
                    });
                }
            },
        );
        self.last_approval_scroll = next_approval_scroll;
        valid_until = ui_bridge::merge_valid_until(valid_until, p.valid_until);

        // Register approval button rects for tooltips & deterministic test clicks.
        let _ = ui_bridge::register_rect(
            ui,
            deck_lay.allow_btn.rect,
            self.salt.with(("approval_btn", &frame.approval.id, "Allow")),
        );
        let _ = ui_bridge::register_rect(
            ui,
            deck_lay.deny_btn.rect,
            self.salt.with(("approval_btn", &frame.approval.id, "Deny")),
        );
        if let Some(aa) = &deck_lay.allow_always_btn {
            let resp = ui_bridge::register_rect(
                ui,
                aa.rect,
                self.salt
                    .with(("approval_btn", &frame.approval.id, ALLOW_FOLDER)),
            );
            if let Some(wider) = frame.approval.wider.as_deref() {
                tip_text(ui.ctx(), &resp, format!("Allow it to {wider} from now on"));
            }
        }
        self.last_approval_layout = Some(deck_lay);
        valid_until
    }

    fn build_approval_props<'a>(
        title: &'a str,
        approval: &'a Approval,
        active_idx: usize,
        count: usize,
        view_code_h: f32,
    ) -> approval_deck::Props<'a> {
        let mut p = approval_deck::Props::new(title)
            .queue(active_idx, count)
            .code_preview_height(view_code_h)
            .allow_label("Allow")
            .deny_label("Deny")
            .shortcuts(None, None, None)
            .keyboard_active(false);
        if let Some(reason) = approval.reason.as_deref() {
            p = p.scope(reason);
        }
        if approval.wider.is_some() {
            p = p.allow_always_label(ALLOW_FOLDER);
        }
        p
    }

    // =========================================================================
    // Status / Error / Pending Notice Banners (`lb-ui::compositions::thread::status_banner`)
    // =========================================================================

    pub(super) fn measure_status_banners_height(
        &self,
        ui: &Ui,
        width: f32,
        elsewhere: bool,
        time: f64,
    ) -> f32 {
        let m = ui_bridge::measure_ctx(ui.ctx(), time);
        let mut h = 0.0;
        if let Some(err) = &self.error {
            let lay = if self.error_expanded {
                let p = status_banner::Props::notice(Tone::Danger, "Error")
                    .detail(err)
                    .primary_action("Copy")
                    .secondary_action("Collapse")
                    .dismissible(true);
                status_banner::layout(&p, Pos2::ZERO, width, &m)
            } else {
                let one_line = err.replace('\n', " ");
                let p = status_banner::Props::notice(Tone::Danger, &one_line).dismissible(true);
                status_banner::layout(&p, Pos2::ZERO, width, &m)
            };
            h += lay.rect.height() + BANNER_GAP;
        }
        if let Some(updated) = &self.updated {
            let p = status_banner::Props::notice(Tone::Info, updated).dismissible(true);
            h += status_banner::layout(&p, Pos2::ZERO, width, &m).rect.height() + BANNER_GAP;
        }
        if !elsewhere {
            if let Some(pending) = self.pending_harness {
                let notice = format!("Next message switches to {}", pending.title());
                let p = status_banner::Props::notice(Tone::Info, &notice)
                    .primary_action("Cancel switch");
                h += status_banner::layout(&p, Pos2::ZERO, width, &m).rect.height() + BANNER_GAP;
            }
        }
        h
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_status_banners(
        &mut self,
        ui: &mut Ui,
        cs: &ColorSystem,
        left: f32,
        mut y: f32,
        width: f32,
        elsewhere: bool,
        input: &FrameInput,
    ) -> (f32, FrameEffects, Option<f64>) {
        let time = input.time;
        let mut effects = FrameEffects::default();
        let mut valid_until: Option<f64> = None;

        // Error notice banner (collapsible inline via `status_banner`).
        if let Some(err) = self.error.clone() {
            let one_line = err.replace('\n', " ");
            let props = if self.error_expanded {
                status_banner::Props::notice(Tone::Danger, "Error")
                    .detail(&err)
                    .primary_action("Copy")
                    .secondary_action("Collapse")
                    .dismissible(true)
            } else {
                status_banner::Props::notice(Tone::Danger, &one_line).dismissible(true)
            };

            let out = status_banner::handle_input(
                &mut self.error_banner,
                &props,
                self.last_error_layout.as_ref(),
                input,
            );
            effects.merge(out.effects);

            let expand_hit_prev = if !self.error_expanded {
                self.last_error_layout.as_ref().map(|l| {
                    let right = l.dismiss_btn.as_ref().map_or(l.rect.right(), |b| b.rect.left());
                    Rect::from_min_max(l.rect.min, pos2(right, l.rect.bottom()))
                })
            } else {
                None
            };
            let expand_step = self.error_expand_interact.handle_input(
                expand_hit_prev,
                expand_hit_prev.is_some(),
                false,
                input,
            );
            effects.merge(expand_step.effects);

            if out.dismissed {
                self.error = None;
                self.error_expanded = false;
                self.last_error_layout = None;
            } else {
                if out.primary_clicked {
                    effects.copy_text(err.clone());
                }
                if out.secondary_clicked {
                    self.error_expanded = false;
                } else if !self.error_expanded && expand_step.clicked {
                    self.error_expanded = true;
                }

                // Re-resolve props if `error_expanded` just flipped.
                let paint_props = if self.error_expanded {
                    status_banner::Props::notice(Tone::Danger, "Error")
                        .detail(&err)
                        .primary_action("Copy")
                        .secondary_action("Collapse")
                        .dismissible(true)
                } else {
                    status_banner::Props::notice(Tone::Danger, &one_line).dismissible(true)
                };
                let m = ui_bridge::measure_ctx(ui.ctx(), time);
                let lay = status_banner::layout(&paint_props, pos2(left, y), width, &m);
                valid_until = ui_bridge::merge_valid_until(valid_until, m.valid_until());
                let mut p = ui_bridge::paint_ctx(ui, time);
                status_banner::paint(&self.error_banner, &paint_props, &lay, cs, &mut p);
                valid_until = ui_bridge::merge_valid_until(valid_until, p.valid_until);

                if !self.error_expanded {
                    let right = lay.dismiss_btn.as_ref().map_or(lay.rect.right(), |b| b.rect.left());
                    let hit = Rect::from_min_max(lay.rect.min, pos2(right, lay.rect.bottom()));
                    let resp = ui_bridge::register_rect(ui, hit, self.salt.with(("error_note", "expand")));
                    tip_text(ui.ctx(), &resp, format!("{err}\n(Click to expand)"));
                }
                if let Some(bl) = &lay.dismiss_btn {
                    let resp = ui_bridge::register_rect(ui, bl.rect, self.salt.with("Dismiss"));
                    tip_text(ui.ctx(), &resp, "Dismiss");
                }
                y = lay.rect.bottom() + BANNER_GAP;
                self.last_error_layout = Some(lay);
            }
        } else {
            self.last_error_layout = None;
        }

        // Updated info notice banner.
        if let Some(updated) = self.updated.clone() {
            let props = status_banner::Props::notice(Tone::Info, &updated).dismissible(true);
            let out = status_banner::handle_input(
                &mut self.updated_banner,
                &props,
                self.last_updated_layout.as_ref(),
                input,
            );
            effects.merge(out.effects);
            if out.dismissed {
                self.updated = None;
                self.last_updated_layout = None;
            } else {
                let m = ui_bridge::measure_ctx(ui.ctx(), time);
                let lay = status_banner::layout(&props, pos2(left, y), width, &m);
                valid_until = ui_bridge::merge_valid_until(valid_until, m.valid_until());
                let mut p = ui_bridge::paint_ctx(ui, time);
                status_banner::paint(&self.updated_banner, &props, &lay, cs, &mut p);
                valid_until = ui_bridge::merge_valid_until(valid_until, p.valid_until);
                y = lay.rect.bottom() + BANNER_GAP;
                self.last_updated_layout = Some(lay);
            }
        } else {
            self.last_updated_layout = None;
        }

        // Pending mid-thread harness switch banner.
        if !elsewhere {
            if let Some(pending) = self.pending_harness {
                let notice = format!("Next message switches to {}", pending.title());
                let props = status_banner::Props::notice(Tone::Info, &notice)
                    .primary_action("Cancel switch");
                let out = status_banner::handle_input(
                    &mut self.pending_banner,
                    &props,
                    self.last_pending_layout.as_ref(),
                    input,
                );
                effects.merge(out.effects);
                if out.primary_clicked {
                    self.pending_harness = None;
                    self.last_pending_layout = None;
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
                } else {
                    let m = ui_bridge::measure_ctx(ui.ctx(), time);
                    let lay = status_banner::layout(&props, pos2(left, y), width, &m);
                    valid_until = ui_bridge::merge_valid_until(valid_until, m.valid_until());
                    let mut p = ui_bridge::paint_ctx(ui, time);
                    status_banner::paint(&self.pending_banner, &props, &lay, cs, &mut p);
                    valid_until = ui_bridge::merge_valid_until(valid_until, p.valid_until);
                    y = lay.rect.bottom() + BANNER_GAP;
                    self.last_pending_layout = Some(lay);
                }
            } else {
                self.last_pending_layout = None;
            }
        } else {
            self.last_pending_layout = None;
        }

        (y, effects, valid_until)
    }
}
