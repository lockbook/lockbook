//! Collapsible turn work trace grouping tool calls, subagent delegations, and intermediate remarks under a live summary header.
//!
//! # Goals & Challenges
//!
//! An agent turn interleaves tool invocations, delegated subagents, and short
//! intermediate remarks before its final reply. Showing all of those at full
//! height drowns the conversation, while collapsing everything into a single
//! opaque spinner hides live progress and prevents inspecting individual steps.
//!
//! # Alternatives Considered
//!
//! Rendering tool calls, subagents, and reasoning remarks as separate sibling
//! widgets fragments the turn header and duplicates disclosure chrome.
//!
//! Unifying them under one `containers::disclosure` turn header with a guide
//! rail, typed step rows, and per-step expandable detail slots keeps completed
//! turns quiet (`Worked for 4s · 9:12 AM`) while making active turns scannable
//! in real time.
//!
//! # Approach
//!
//! Build directly on `containers::disclosure` and `primitives::status`: the
//! single-line header renders a live `Spinner` while `running` is true or a
//! quiet settled summary (`"Worked for 4s · 9:12 AM"`) once done. Expanding the
//! trace reveals an indented list along a hairline guide rail supporting three
//! step kinds—`ToolCall` (icon/status, verb, 1-line summary, duration,
//! expandable detail card or host-measured slot), `Subagent` (delegation badge
//! and status), and `Remark` (quiet intermediate note or measured `MdEdit`
//! slot)—with smooth `AnimChannel` opacity reveal.
//!
//! # Implementation
//!
//! Pure 3-phase `handle_input` -> `layout` -> `paint` / `paint_with_slots`
//! tracks turn fold and per-step detail expansion independently and exposes
//! exact slot rects so hosts can embed rich markdown or code previews cleanly.
//!
//! ```ignore
//! let props = work_trace::Props::new("Working for 12s", &steps).running(true);
//! let out = work_trace::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = work_trace::layout(&state, &props, origin, width, m);
//! work_trace::paint(&state, &props, &lay, cs, p);
//! ```

use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use crate::containers::disclosure;
use crate::core::{
    AnimChannel, FrameEffects, FrameInput, MeasureCtx, MotionToken, PaintCtx, Size as BoxSize,
};
use crate::phosphor;
use crate::primitives::interact::Interact;
use crate::primitives::status::{Tone, badge, paint_spinner, paint_status_dot};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole,
    Weight, paint_icon_centered, shape_role,
};

const STEP_ROW_HEIGHT: f32 = 26.0;
const STEP_GAP: f32 = Space::S4.pts();
const DETAIL_PAD: f32 = Space::S12.pts();

/// Execution status of a work-trace step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepStatus {
    Running,
    #[default]
    Done,
    Failed,
    WaitingApproval,
}

/// Kind of entry rendered inside a turn's [`WorkTrace`](Props).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    ToolCall,
    Subagent,
    Remark,
}

/// One step row inside a turn work trace.
#[derive(Clone, Copy, Debug)]
pub struct Step<'a> {
    pub kind: StepKind,
    /// Optional custom Phosphor glyph (for example `phosphor::SEARCH`, `phosphor::USERS`).
    pub icon: Option<&'static str>,
    /// Primary verb or subagent role (for example `"Read"`, `"Researcher"`).
    pub name: &'a str,
    /// Concise 1-line summary (file path, query, subagent task, or remark preview).
    pub summary: &'a str,
    pub status: StepStatus,
    /// Optional right-aligned mono duration or status tag (e.g. `"24 ms"`, `"3 tools"`).
    pub duration: Option<&'a str>,
    /// Optional plain-text expandable detail body (when not using a host slot).
    pub detail_text: Option<&'a str>,
    /// Optional pre-measured height for a host-painted expandable detail slot
    /// (or measured height of a [`StepKind::Remark`] prose slot).
    pub slot_height: Option<f32>,
}

impl<'a> Step<'a> {
    pub const fn tool_call(name: &'a str, summary: &'a str, status: StepStatus) -> Self {
        Self {
            kind: StepKind::ToolCall,
            icon: None,
            name,
            summary,
            status,
            duration: None,
            detail_text: None,
            slot_height: None,
        }
    }

    pub const fn subagent(role: &'a str, summary: &'a str, status: StepStatus) -> Self {
        Self {
            kind: StepKind::Subagent,
            icon: Some(phosphor::USERS),
            name: role,
            summary,
            status,
            duration: None,
            detail_text: None,
            slot_height: None,
        }
    }

    pub const fn remark(text: &'a str) -> Self {
        Self {
            kind: StepKind::Remark,
            icon: None,
            name: "",
            summary: text,
            status: StepStatus::Done,
            duration: None,
            detail_text: None,
            slot_height: None,
        }
    }

    pub const fn remark_slot(height: f32) -> Self {
        Self {
            kind: StepKind::Remark,
            icon: None,
            name: "",
            summary: "",
            status: StepStatus::Done,
            duration: None,
            detail_text: None,
            slot_height: Some(height),
        }
    }

    pub const fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub const fn duration(mut self, duration: &'a str) -> Self {
        self.duration = Some(duration);
        self
    }

    pub const fn detail_text(mut self, detail: &'a str) -> Self {
        self.detail_text = Some(detail);
        self
    }

    pub const fn detail_slot_height(mut self, height: f32) -> Self {
        self.slot_height = Some(height);
        self
    }

    pub const fn has_detail(&self) -> bool {
        !matches!(self.kind, StepKind::Remark)
            && (self.detail_text.is_some() || self.slot_height.is_some())
    }
}

/// Declarative configuration for a turn work trace (`work_trace::Props`).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    /// Single-line header summary (e.g. `"Working for 12s"` or `"Worked for 4s · 9:12 AM"`).
    pub header: &'a str,
    /// Optional right-aligned metadata or pill badge (e.g. `"4 steps"`).
    pub meta: Option<&'a str>,
    pub meta_as_badge: bool,
    pub running: bool,
    pub steps: &'a [Step<'a>],
}

impl<'a> Props<'a> {
    pub const fn new(header: &'a str, steps: &'a [Step<'a>]) -> Self {
        Self {
            header,
            meta: None,
            meta_as_badge: false,
            running: false,
            steps,
        }
    }

    pub const fn running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }

    pub const fn meta(mut self, meta: &'a str) -> Self {
        self.meta = Some(meta);
        self.meta_as_badge = false;
        self
    }

    pub const fn meta_badge(mut self, meta: &'a str) -> Self {
        self.meta = Some(meta);
        self.meta_as_badge = true;
        self
    }
}

/// Retained fold and per-step expansion state across frames.
#[derive(Clone, Debug)]
pub struct State {
    pub open: bool,
    pub disclosure: disclosure::State,
    pub body_opacity: AnimChannel,
    pub step_interacts: Vec<Interact>,
    pub expanded_steps: Vec<bool>,
}

impl Default for State {
    fn default() -> Self {
        Self::collapsed()
    }
}

impl State {
    pub fn collapsed() -> Self {
        Self {
            open: false,
            disclosure: disclosure::State::new(),
            body_opacity: AnimChannel::settled(0.0),
            step_interacts: Vec::new(),
            expanded_steps: Vec::new(),
        }
    }

    pub fn expanded() -> Self {
        Self {
            open: true,
            disclosure: disclosure::State::new(),
            body_opacity: AnimChannel::settled(1.0),
            step_interacts: Vec::new(),
            expanded_steps: Vec::new(),
        }
    }

    pub fn is_step_expanded(&self, idx: usize) -> bool {
        self.expanded_steps.get(idx).copied().unwrap_or(false)
    }

    pub fn set_step_expanded(&mut self, idx: usize, expanded: bool) {
        if self.expanded_steps.len() <= idx {
            self.expanded_steps.resize(idx + 1, false);
        }
        self.expanded_steps[idx] = expanded;
    }

    fn sync_steps(&mut self, len: usize) {
        if self.step_interacts.len() != len {
            self.step_interacts.resize_with(len, Interact::new);
        }
        if self.expanded_steps.len() != len {
            self.expanded_steps.resize(len, false);
        }
    }
}

/// Events emitted by [`handle_input`] on one frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub toggled_open: bool,
    pub toggled_step: Option<usize>,
    pub effects: FrameEffects,
}

#[derive(Clone)]
struct StepLayout {
    index: usize,
    kind: StepKind,
    row_rect: Rect,
    indicator_center: Pos2,
    icon_center: Option<Pos2>,
    name: Option<(ShapedText, Pos2)>,
    summary: Option<(ShapedText, Pos2)>,
    subagent_badge: Option<badge::Layout>,
    duration: Option<(ShapedText, Pos2)>,
    chevron_center: Option<Pos2>,
    detail_card_rect: Option<Rect>,
    detail_slot_rect: Option<Rect>,
    detail_text: Option<(ShapedText, Pos2)>,
    remark_slot_rect: Option<Rect>,
}

/// Measured & placed layout for a turn work trace.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub disclosure: disclosure::Layout,
    steps: Vec<StepLayout>,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }

    /// Inner rect of an expanded tool/subagent detail card for step `index`.
    pub fn detail_slot_rect(&self, index: usize) -> Option<Rect> {
        self.steps.iter().find(|s| s.index == index).and_then(|s| s.detail_slot_rect)
    }

    /// Rect of a [`StepKind::Remark`] prose slot for step `index`.
    pub fn remark_slot_rect(&self, index: usize) -> Option<Rect> {
        self.steps.iter().find(|s| s.index == index).and_then(|s| s.remark_slot_rect)
    }
}

fn header_disclosure_props<'a>(props: &'a Props<'a>, open: bool) -> disclosure::Props<'a> {
    let mut dp = disclosure::Props::new(props.header, open)
        .leading(if props.running {
            disclosure::Leading::Spinner(Tone::Accent)
        } else {
            disclosure::Leading::None
        })
        .guide_line(true)
        .body_gap(Space::S4.pts());
    if let Some(meta) = props.meta {
        if props.meta_as_badge {
            dp = dp.meta_badge(meta, if props.running { Tone::Accent } else { Tone::Neutral });
        } else {
            dp = dp.meta(meta);
        }
    }
    dp
}

/// **Phase 1 — Input (`&mut State`)**.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    state.sync_steps(props.steps.len());
    let mut out = Output::default();

    let disc_props = header_disclosure_props(props, state.open);
    let d_out = disclosure::handle_input(
        &mut state.disclosure,
        &disc_props,
        layout.map(|l| &l.disclosure),
        input,
    );
    out.effects.merge(d_out.effects);
    if d_out.toggled {
        state.open = d_out.next_open;
        out.toggled_open = true;
        if state.open {
            state.body_opacity.snap(0.0);
            state.body_opacity.set_target(1.0, input.time, MotionToken::Smooth);
        } else {
            state.body_opacity.snap(0.0);
        }
        out.effects.request_repaint();
    }

    if state.open {
        if let Some(lay) = layout {
            for row in &lay.steps {
                if let (Some(step), Some(inter)) = (
                    props.steps.get(row.index),
                    state.step_interacts.get_mut(row.index),
                ) {
                    let clickable = step.has_detail();
                    let res = inter.handle_input(Some(row.row_rect), clickable, false, input);
                    out.effects.merge(res.effects);
                    if res.clicked && clickable {
                        let cur = state.is_step_expanded(row.index);
                        state.set_step_expanded(row.index, !cur);
                        out.toggled_step = Some(row.index);
                        out.effects.request_repaint();
                    }
                }
            }
        }
    }

    out
}

/// **Phase 2 — Measure & Layout (`&State`, `&Props`, pure)**.
pub fn layout(
    state: &State,
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> Layout {
    let w = width.max(120.0);
    let disc_props = header_disclosure_props(props, state.open);

    if !state.open {
        let disc = disclosure::layout(&disc_props, origin, w, 0.0, m);
        return Layout { rect: disc.rect, disclosure: disc, steps: Vec::new() };
    }

    let body_x = origin.x + disclosure::BODY_INDENT;
    let body_w = (w - disclosure::BODY_INDENT).max(80.0);
    let body_start_y = origin.y + disclosure::HEADER_HEIGHT + disc_props.body_gap;
    let mut y = body_start_y;

    let mut steps_out = Vec::with_capacity(props.steps.len());

    for (idx, step) in props.steps.iter().enumerate() {
        match step.kind {
            StepKind::Remark => {
                let (remark_h, summary_shaped, remark_slot_rect) = if let Some(slot_h) = step.slot_height {
                    let h = slot_h.max(TextRole::Caption.line_height());
                    let r = Rect::from_min_size(pos2(body_x, y), vec2(body_w, h));
                    (h, None, Some(r))
                } else {
                    // Render full multi-paragraph thinking traces without clipping at 6 lines
                    // (`10_000` stays well inside `f32` line-height bounds in `glyphon_label`).
                    let sh = shape_role(
                        m,
                        TextRole::Caption,
                        Some(Weight::Regular),
                        step.summary,
                        body_w,
                        10_000,
                    );
                    let h = sh.height().max(TextRole::Caption.line_height());
                    let r = Rect::from_min_size(pos2(body_x, y), vec2(body_w, h));
                    (h, Some((sh, pos2(body_x, y))), Some(r))
                };
                let row_rect = Rect::from_min_size(pos2(body_x, y), vec2(body_w, remark_h));
                steps_out.push(StepLayout {
                    index: idx,
                    kind: StepKind::Remark,
                    row_rect,
                    indicator_center: row_rect.left_center(),
                    icon_center: None,
                    name: None,
                    summary: summary_shaped,
                    subagent_badge: None,
                    duration: None,
                    chevron_center: None,
                    detail_card_rect: None,
                    detail_slot_rect: None,
                    detail_text: None,
                    remark_slot_rect,
                });
                y = row_rect.bottom() + STEP_GAP;
            }
            StepKind::ToolCall | StepKind::Subagent => {
                let row_rect = Rect::from_min_size(pos2(body_x, y), vec2(body_w, STEP_ROW_HEIGHT));
                let cy = row_rect.center().y;
                let pad_x = Space::S4.pts();
                let mut x = row_rect.left() + pad_x;

                let indicator_center = pos2(x + 5.0, cy);
                x += 10.0 + Space::S8.pts();

                let icon_center = step.icon.map(|_| {
                    let c = pos2(x + 6.0, cy);
                    x += 12.0 + Space::S4.pts();
                    c
                });

                let mut right = row_rect.right() - pad_x;
                let chevron_center = if step.has_detail() {
                    let c = pos2(right - 5.0, cy);
                    right -= 14.0;
                    Some(c)
                } else {
                    None
                };

                let duration = step.duration.map(|dur| {
                    let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), dur, 84.0, 1);
                    let dx = (right - sh.width()).max(x + 40.0);
                    let dy = sh.metrics.box_top_for_optical_center(cy);
                    right = dx - Space::S8.pts();
                    (sh, pos2(dx, dy))
                });

                let subagent_badge = if step.kind == StepKind::Subagent {
                    let bp = badge::Props::new("Subagent", Tone::Accent);
                    let bm = badge::measure(&bp, m);
                    if right - x > bm.rect.width() + 72.0 {
                        let bx = right - bm.rect.width();
                        let by = (cy - bm.rect.height() * 0.5).round();
                        right = bx - Space::S8.pts();
                        Some(bm.at(pos2(bx, by)))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let avail = (right - x).max(20.0);
                let name_sh = shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Strong),
                    step.name,
                    avail * 0.45,
                    1,
                );
                let name_pos = pos2(x, name_sh.metrics.box_top_for_optical_center(cy));
                let sum_x = x + name_sh.width() + Space::S8.pts();
                let sum_w = (right - sum_x).max(20.0);
                let sum_role = if step.kind == StepKind::ToolCall {
                    TextRole::Mono
                } else {
                    TextRole::Caption
                };
                let sum_sh = shape_role(m, sum_role, Some(Weight::Regular), step.summary, sum_w, 1);
                let sum_pos = pos2(sum_x, sum_sh.metrics.box_top_for_optical_center(cy));

                let mut step_bottom = row_rect.bottom();
                let (detail_card_rect, detail_slot_rect, detail_text) =
                    if state.is_step_expanded(idx) && step.has_detail() {
                        let card_x = body_x + Space::S12.pts();
                        let card_w = (body_w - Space::S12.pts()).max(80.0);
                        let inner_w = (card_w - DETAIL_PAD * 2.0).max(40.0);
                        let card_y = row_rect.bottom() + Space::S4.pts();

                        if let Some(slot_h) = step.slot_height {
                            let h = slot_h.max(24.0);
                            let card_r = Rect::from_min_size(
                                pos2(card_x, card_y),
                                vec2(card_w, h + DETAIL_PAD * 2.0),
                            );
                            let slot_r = Rect::from_min_size(
                                pos2(card_x + DETAIL_PAD, card_y + DETAIL_PAD),
                                vec2(inner_w, h),
                            );
                            step_bottom = card_r.bottom();
                            (Some(card_r), Some(slot_r), None)
                        } else if let Some(txt) = step.detail_text {
                            let sh = shape_role(
                                m,
                                TextRole::Mono,
                                Some(Weight::Regular),
                                txt,
                                inner_w,
                                12,
                            );
                            let card_r = Rect::from_min_size(
                                pos2(card_x, card_y),
                                vec2(card_w, sh.height() + DETAIL_PAD * 2.0),
                            );
                            let slot_r = Rect::from_min_size(
                                pos2(card_x + DETAIL_PAD, card_y + DETAIL_PAD),
                                vec2(inner_w, sh.height()),
                            );
                            step_bottom = card_r.bottom();
                            (Some(card_r), Some(slot_r), Some((sh, slot_r.min)))
                        } else {
                            (None, None, None)
                        }
                    } else {
                        (None, None, None)
                    };

                steps_out.push(StepLayout {
                    index: idx,
                    kind: step.kind,
                    row_rect,
                    indicator_center,
                    icon_center,
                    name: Some((name_sh, name_pos)),
                    summary: Some((sum_sh, sum_pos)),
                    subagent_badge,
                    duration,
                    chevron_center,
                    detail_card_rect,
                    detail_slot_rect,
                    detail_text,
                    remark_slot_rect: None,
                });
                y = step_bottom + STEP_GAP;
            }
        }
    }

    let body_h = if steps_out.is_empty() {
        0.0
    } else {
        (y - body_start_y - STEP_GAP).max(0.0)
    };
    let disc = disclosure::layout(&disc_props, origin, w, body_h, m);

    Layout { rect: disc.rect, disclosure: disc, steps: steps_out }
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** with a host slot
/// callback invoked for expanded detail cards and custom remark slots.
pub fn paint_with_slots(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
    mut paint_slot: impl FnMut(usize, StepKind, Rect, &mut PaintCtx<'_>),
) {
    let disc_props = header_disclosure_props(props, state.open);
    disclosure::paint_with_body(&state.disclosure, &disc_props, &layout.disclosure, cs, p, |_, p| {
        let alpha = p.sample(&state.body_opacity);
        p.with_opacity(alpha, |p| {
            for row in &layout.steps {
                let Some(step) = props.steps.get(row.index) else {
                    continue;
                };
                match row.kind {
                    StepKind::Remark => {
                        if let Some((sh, pos)) = &row.summary {
                            sh.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                        } else if let Some(slot_r) = row.remark_slot_rect {
                            paint_slot(row.index, StepKind::Remark, slot_r, p);
                        }
                    }
                    StepKind::ToolCall | StepKind::Subagent => {
                        let clickable = step.has_detail();
                        let inter = state.step_interacts.get(row.index);
                        let hovered = clickable && inter.is_some_and(|i| i.hovered());
                        let pressed = clickable && inter.is_some_and(|i| i.pressed());
                        if pressed {
                            p.rect_filled(row.row_rect, Radii::CHIP, cs.neutral.fill_active);
                        } else if hovered {
                            p.rect_filled(row.row_rect, Radii::CHIP, cs.neutral.fill);
                        }

                        match step.status {
                            StepStatus::Running => {
                                paint_spinner(
                                    p,
                                    row.indicator_center,
                                    4.5,
                                    p.time,
                                    cs.accent().solid,
                                    Some(cs.neutral.border_subtle),
                                );
                            }
                            StepStatus::Done => {
                                paint_icon_centered(
                                    p,
                                    row.indicator_center,
                                    phosphor::CHECK,
                                    11.0,
                                    IconVariant::Regular,
                                    cs.success().ink,
                                );
                            }
                            StepStatus::Failed => {
                                paint_status_dot(p, row.indicator_center, 3.5, Tone::Danger, cs);
                            }
                            StepStatus::WaitingApproval => {
                                paint_status_dot(p, row.indicator_center, 3.5, Tone::Warning, cs);
                            }
                        }

                        if let (Some(glyph), Some(ic)) = (step.icon, row.icon_center) {
                            let col = if step.kind == StepKind::Subagent {
                                cs.accent().ink
                            } else {
                                Ink::Tertiary.resolve(cs)
                            };
                            paint_icon_centered(p, ic, glyph, 12.0, IconVariant::Regular, col);
                        }

                        if let Some((sh, pos)) = &row.name {
                            let col = match step.status {
                                StepStatus::Running => Ink::Primary.resolve(cs),
                                StepStatus::Done => Ink::Secondary.resolve(cs),
                                StepStatus::Failed => cs.danger().ink,
                                StepStatus::WaitingApproval => cs.warning().ink,
                            };
                            sh.paint_at(p, *pos, col);
                        }
                        if let Some((sh, pos)) = &row.summary {
                            sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
                        }
                        if let Some(bl) = &row.subagent_badge {
                            let bp = badge::Props::new("Subagent", Tone::Accent);
                            badge::paint(&bp, bl, cs, p);
                        }
                        if let Some((sh, pos)) = &row.duration {
                            sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
                        }
                        if let Some(cc) = row.chevron_center {
                            let expanded = state.is_step_expanded(row.index);
                            let g = if expanded {
                                phosphor::CARET_DOWN
                            } else {
                                phosphor::CARET_RIGHT
                            };
                            paint_icon_centered(
                                p,
                                cc,
                                g,
                                10.0,
                                IconVariant::Regular,
                                Ink::Tertiary.resolve(cs),
                            );
                        }

                        if let Some(card_r) = row.detail_card_rect {
                            let r = Radii::control(34.0);
                            p.rect_filled(card_r, r, SurfaceGround::Chrome.fill(cs));
                            if cs.contrast == Contrast::High {
                                p.rect_stroke(
                                    card_r,
                                    r,
                                    Stroke::new(1.0, cs.neutral.border),
                                    StrokeKind::Inside,
                                );
                            }
                            if step.status == StepStatus::Failed {
                                let rail = Rect::from_min_size(card_r.min, vec2(3.0, card_r.height()));
                                p.rect_filled(rail, 1.5, cs.danger().solid);
                            }
                            if let Some((sh, pos)) = &row.detail_text {
                                sh.paint_at(p, *pos, Ink::Primary.resolve(cs));
                            } else if let Some(slot_r) = row.detail_slot_rect {
                                paint_slot(row.index, row.kind, slot_r, p);
                            }
                        }
                    }
                }
            }
        });
    });
}

/// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)**.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    paint_with_slots(state, props, layout, cs, p, |_, _, _, _| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        crate::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = crate::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn toggling_header_and_step_detail_updates_state_and_layout() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let steps = [
            Step::tool_call("Read", "/notes/architecture.md", StepStatus::Done)
                .duration("18 ms")
                .detail_text("read 142 lines"),
            Step::subagent("Researcher", "Audit lockbook sync retries", StepStatus::Running)
                .duration("3 tools"),
            Step::remark("Checking conflict-resolution invariants before editing."),
        ];
        let props = Props::new("Working for 12s", &steps).running(true).meta_badge("3 steps");

        let mut st = State::collapsed();
        let lay_closed = layout(&st, &props, pos2(0.0, 0.0), 420.0, &m);
        assert_eq!(lay_closed.rect.height(), disclosure::HEADER_HEIGHT);

        // Click disclosure header to open.
        let hc = lay_closed.disclosure.header_rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay_closed),
            &FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0)).with_primary_down(hc, true),
        );
        let o1 = handle_input(
            &mut st,
            &props,
            Some(&lay_closed),
            &FrameInput::idle(1.05, 0.016, vec2(800.0, 600.0)).with_primary_release(hc),
        );
        assert!(o1.toggled_open);
        assert!(st.open);

        let lay_open = layout(&st, &props, pos2(0.0, 0.0), 420.0, &m);
        assert!(lay_open.rect.height() > lay_closed.rect.height());
        assert!(lay_open.detail_slot_rect(0).is_none());
        assert!(lay_open.remark_slot_rect(2).is_some());

        // Click step 0 to expand its detail card.
        let s0_c = lay_open.steps[0].row_rect.center();
        handle_input(
            &mut st,
            &props,
            Some(&lay_open),
            &FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0)).with_primary_down(s0_c, true),
        );
        let o2 = handle_input(
            &mut st,
            &props,
            Some(&lay_open),
            &FrameInput::idle(1.15, 0.016, vec2(800.0, 600.0)).with_primary_release(s0_c),
        );
        assert_eq!(o2.toggled_step, Some(0));
        assert!(st.is_step_expanded(0));

        let lay_det = layout(&st, &props, pos2(0.0, 0.0), 420.0, &m);
        assert!(lay_det.detail_slot_rect(0).is_some());
        assert!(lay_det.rect.height() > lay_open.rect.height());
    }

    #[test]
    fn long_thinking_remark_is_not_truncated_at_six_lines() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let short_body = (1..=3).map(|i| format!("Paragraph line {i}")).collect::<Vec<_>>().join("\n");
        let long_body = (1..=14).map(|i| format!("Paragraph line {i}")).collect::<Vec<_>>().join("\n");

        let short_steps = [Step::remark(&short_body)];
        let long_steps = [Step::remark(&long_body)];
        let st = State::expanded();

        let lay_short = layout(&st, &Props::new("Working", &short_steps), pos2(0.0, 0.0), 420.0, &m);
        let lay_long = layout(&st, &Props::new("Working", &long_steps), pos2(0.0, 0.0), 420.0, &m);

        let line_h = TextRole::Caption.line_height();
        assert!(
            lay_long.steps[0].row_rect.height() > line_h * 10.0,
            "expected >10 lines of height, got {}",
            lay_long.steps[0].row_rect.height()
        );
        assert!(lay_long.rect.height() > lay_short.rect.height() + line_h * 7.0);
    }
}
