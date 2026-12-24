//! Parallel tool wave lanes, collapsible verb-counted batch summaries, and structured run_script inspectors.
//!
//! # Goals & Challenges
//!
//! When an agent fans out four read-only vault calls in parallel or executes a
//! batched TypeScript script, flat lines with identical pulsing dots hide which
//! calls run concurrently, which finished early, where write barriers wait, and
//! what a script actually returned.
//!
//! # Alternatives Considered
//!
//! Rendering every tool call as an independent flat line works for serial runs
//! but loses wave structure during concurrent fan-out and dumps unreadable
//! single-line JSON for run_script output.
//!
//! Grouping concurrent calls behind a parallel rail with independent per-lane
//! completion states, collapsing settled waves into one disclosure badge, and
//! formatting script output as clean key/value rows makes parallelism
//! immediately legible.
//!
//! # Approach
//!
//! Compose Disclosure, Status spinners/dots, and Badges into three progressive
//! views: an in-flight parallel wave bound by a 2pt accent rail where each lane
//! flips from spinner to green check + exact millisecond timing as it settles, a
//! settled collapsed Disclosure summary (`4 tool calls · Read 2, Searched 1,
//! Listed 1` + `82 ms · 4×`), and an expandable detail card separating Script
//! source from structured Output rows and sequential write barriers.
//!
//! # Implementation
//!
//! Strict 3-phase handle_input -> layout -> paint owns turn fold, batch fold,
//! and per-call detail expansion with zero ad-hoc color mixing.
//!
//! ```ignore
//! let props = tool_activity::Props::new("Working for 6s", &items)
//!     .running(true)
//!     .parallel_rail(true);
//! let lay = tool_activity::layout(&state, &props, origin, width, m);
//! tool_activity::paint(&state, &props, &lay, cs, p);
//! ```

use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use workspace_rs::style::phosphor;

use crate::containers::disclosure;
use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::primitives::interact::Interact;
use crate::primitives::status::{Tone, badge, paint_spinner, paint_status_dot};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole,
    Weight, hairline, paint_icon_centered, shape_role,
};

const ROW_HEIGHT: f32 = 24.0;
const ROW_GAP: f32 = Space::S4.pts();
const RAIL_PAD: f32 = Space::S12.pts();

/// Live execution state of an individual tool call inside a batch or turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallStatus {
    Running,
    Done,
    Failed,
    WaitingApproval,
}

/// One tool invocation row inside a parallel wave or settled group.
#[derive(Clone, Copy, Debug)]
pub struct ToolCallItem<'a> {
    pub verb: &'a str,
    pub target: &'a str,
    pub status: CallStatus,
    pub duration: Option<&'a str>,
    /// Optional executed script source (for `run_script` / TypeScript tool runner).
    pub script: Option<&'a str>,
    /// Structured summary rows shown under **Output** when expanded.
    pub output_rows: &'a [(&'a str, &'a str)],
    /// Optional error message shown with a danger rail when `status == Failed`.
    pub error: Option<&'a str>,
}

impl<'a> ToolCallItem<'a> {
    pub const fn new(verb: &'a str, target: &'a str, status: CallStatus) -> Self {
        Self {
            verb,
            target,
            status,
            duration: None,
            script: None,
            output_rows: &[],
            error: None,
        }
    }

    pub const fn duration(mut self, duration: &'a str) -> Self {
        self.duration = Some(duration);
        self
    }

    pub const fn script(mut self, script: &'a str) -> Self {
        self.script = Some(script);
        self
    }

    pub const fn output_rows(mut self, rows: &'a [(&'a str, &'a str)]) -> Self {
        self.output_rows = rows;
        self
    }

    pub const fn error(mut self, error: &'a str) -> Self {
        self.error = Some(error);
        self
    }

    pub const fn has_detail(&self) -> bool {
        self.script.is_some() || !self.output_rows.is_empty() || self.error.is_some()
    }
}

/// Declarative configuration for a turn's tool activity section.
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub turn_header: &'a str,
    pub turn_meta: Option<&'a str>,
    /// Optional collapsible batch header shown inside the turn when `collapsible_batch` is true.
    pub batch_title: Option<&'a str>,
    pub batch_summary: Option<&'a str>,
    pub batch_meta: Option<&'a str>,
    pub running: bool,
    /// When true, draws a subtle vertical rail tying concurrent rows into one parallel wave.
    pub parallel_rail: bool,
    pub items: &'a [ToolCallItem<'a>],
    /// Optional sequential barrier step rendered underneath a parallel read wave
    /// (e.g. a write/approval barrier waiting for reads to drain).
    pub barrier_item: Option<ToolCallItem<'a>>,
}

impl<'a> Props<'a> {
    pub const fn new(turn_header: &'a str, items: &'a [ToolCallItem<'a>]) -> Self {
        Self {
            turn_header,
            turn_meta: None,
            batch_title: None,
            batch_summary: None,
            batch_meta: None,
            running: false,
            parallel_rail: true,
            items,
            barrier_item: None,
        }
    }

    pub const fn turn_meta(mut self, meta: &'a str) -> Self {
        self.turn_meta = Some(meta);
        self
    }

    pub const fn batch(
        mut self,
        title: &'a str,
        summary: Option<&'a str>,
        meta: Option<&'a str>,
    ) -> Self {
        self.batch_title = Some(title);
        self.batch_summary = summary;
        self.batch_meta = meta;
        self
    }

    pub const fn batch_meta_only(mut self, meta: &'a str) -> Self {
        self.batch_meta = Some(meta);
        self
    }

    pub const fn running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }

    pub const fn parallel_rail(mut self, show: bool) -> Self {
        self.parallel_rail = show;
        self
    }

    pub const fn barrier_item(mut self, item: ToolCallItem<'a>) -> Self {
        self.barrier_item = Some(item);
        self
    }
}

/// Persistent expand/collapse and hover state for a tool activity block.
#[derive(Clone, Debug)]
pub struct State {
    pub turn_open: bool,
    pub batch_open: bool,
    pub expanded_item: Option<usize>,
    pub turn_disc: disclosure::State,
    pub batch_disc: disclosure::State,
    pub item_interacts: Vec<Interact>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            turn_open: true,
            batch_open: true,
            expanded_item: None,
            turn_disc: disclosure::State::new(),
            batch_disc: disclosure::State::new(),
            item_interacts: Vec::new(),
        }
    }
}

impl State {
    pub fn expanded() -> Self {
        Self::default()
    }

    pub fn settled_collapsed() -> Self {
        Self { turn_open: true, batch_open: false, ..Self::default() }
    }

    pub fn with_item_expanded(idx: usize) -> Self {
        Self { turn_open: true, batch_open: true, expanded_item: Some(idx), ..Self::default() }
    }

    fn sync_items(&mut self, len: usize) {
        if self.item_interacts.len() != len {
            self.item_interacts.resize_with(len, Interact::new);
        }
    }
}

/// Per-frame interaction output from [`handle_input`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub turn_toggled: bool,
    pub batch_toggled: bool,
    pub toggled_item: Option<usize>,
    pub effects: FrameEffects,
}

#[derive(Clone)]
struct DetailCardLayout {
    rect: Rect,
    script_kicker: Option<(ShapedText, Pos2)>,
    script_text: Option<(ShapedText, Pos2)>,
    divider_y: Option<f32>,
    output_kicker: Option<(ShapedText, Pos2)>,
    output_rows: Vec<(ShapedText, Pos2, ShapedText, Pos2)>,
    error_text: Option<(ShapedText, Pos2)>,
}

#[derive(Clone)]
struct ItemRowLayout {
    index: usize,
    row_rect: Rect,
    indicator_center: Pos2,
    verb: (ShapedText, Pos2),
    target: (ShapedText, Pos2),
    duration: Option<(ShapedText, Pos2)>,
    chevron_center: Option<Pos2>,
    detail: Option<DetailCardLayout>,
}

/// Measured & placed layout for a tool activity block.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub turn_disc: disclosure::Layout,
    pub batch_disc: Option<disclosure::Layout>,
    pub rail_line: Option<(Pos2, Pos2)>,
    pub parallel_badge: Option<badge::Layout>,
    items: Vec<ItemRowLayout>,
    barrier: Option<ItemRowLayout>,
    barrier_kicker: Option<(ShapedText, Pos2)>,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }
}

fn turn_disclosure_props<'a>(props: &'a Props<'a>, open: bool) -> disclosure::Props<'a> {
    let mut dp = disclosure::Props::new(props.turn_header, open)
        .leading(if props.running {
            disclosure::Leading::Spinner(Tone::Accent)
        } else {
            disclosure::Leading::None
        })
        .guide_line(false)
        .body_gap(Space::S4.pts());
    if let Some(meta) = props.turn_meta {
        dp = dp.meta(meta);
    }
    dp
}

fn batch_disclosure_props<'a>(props: &'a Props<'a>, open: bool) -> Option<disclosure::Props<'a>> {
    let title = props.batch_title?;
    let mut dp = disclosure::Props::new(title, open)
        .compact()
        .guide_line(props.parallel_rail)
        .body_gap(Space::S4.pts());
    if let Some(sum) = props.batch_summary {
        dp = dp.summary(sum);
    }
    if let Some(meta) = props.batch_meta {
        dp = dp.meta_badge(meta, if props.running { Tone::Accent } else { Tone::Neutral });
    }
    Some(dp)
}

pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    state.sync_items(props.items.len());
    let mut out = Output::default();

    let turn_props = turn_disclosure_props(props, state.turn_open);
    let t_out = disclosure::handle_input(
        &mut state.turn_disc,
        &turn_props,
        layout.map(|l| &l.turn_disc),
        input,
    );
    out.effects.merge(t_out.effects);
    if t_out.toggled {
        state.turn_open = t_out.next_open;
        out.turn_toggled = true;
    }

    if state.turn_open {
        if let Some(bp) = batch_disclosure_props(props, state.batch_open) {
            let b_out = disclosure::handle_input(
                &mut state.batch_disc,
                &bp,
                layout.and_then(|l| l.batch_disc.as_ref()),
                input,
            );
            out.effects.merge(b_out.effects);
            if b_out.toggled {
                state.batch_open = b_out.next_open;
                out.batch_toggled = true;
            }
        }

        if let Some(lay) = layout {
            for row in &lay.items {
                if let Some(inter) = state.item_interacts.get_mut(row.index) {
                    let clickable = props
                        .items
                        .get(row.index)
                        .is_some_and(ToolCallItem::has_detail);
                    let step = inter.handle_input(Some(row.row_rect), clickable, false, input);
                    out.effects.merge(step.effects);
                    if step.clicked && clickable {
                        state.expanded_item = if state.expanded_item == Some(row.index) {
                            None
                        } else {
                            Some(row.index)
                        };
                        out.toggled_item = Some(row.index);
                        out.effects.request_repaint();
                    }
                }
            }
        }
    }

    out
}

fn layout_detail_card(
    item: &ToolCallItem<'_>,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> DetailCardLayout {
    let pad = Space::S12.pts();
    let inner_w = (width - pad * 2.0).max(60.0);
    let mut y = origin.y + pad;

    let (script_kicker, script_text) = if let Some(src) = item.script {
        let k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "SCRIPT", inner_w, 1);
        let kp = pos2(origin.x + pad, y);
        y += k.height() + Space::S4.pts();
        let code = shape_role(m, TextRole::Mono, Some(Weight::Regular), src, inner_w, 16);
        let cp = pos2(origin.x + pad, y);
        y += code.height() + Space::S8.pts();
        (Some((k, kp)), Some((code, cp)))
    } else {
        (None, None)
    };

    let has_output = !item.output_rows.is_empty();
    let divider_y = if script_text.is_some() && (has_output || item.error.is_some()) {
        let dy = y.round();
        y += Space::S8.pts();
        Some(dy)
    } else {
        None
    };

    let mut output_rows = Vec::new();
    let output_kicker = if has_output {
        let k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "OUTPUT", inner_w, 1);
        let kp = pos2(origin.x + pad, y);
        y += k.height() + Space::S4.pts();
        for &(k_str, v_str) in item.output_rows {
            let ks = shape_role(m, TextRole::Caption, Some(Weight::Regular), k_str, inner_w * 0.48, 1);
            let vs = shape_role(m, TextRole::Mono, Some(Weight::Strong), v_str, inner_w * 0.52, 1);
            let row_h = ks.height().max(vs.height());
            let k_pos = pos2(origin.x + pad, y + (row_h - ks.height()) * 0.5);
            let v_pos = pos2(origin.x + pad + inner_w - vs.width(), y + (row_h - vs.height()) * 0.5);
            output_rows.push((ks, k_pos, vs, v_pos));
            y += row_h + Space::S4.pts();
        }
        Some((k, kp))
    } else {
        None
    };

    let error_text = item.error.map(|err| {
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), err, inner_w, 4);
        let ep = pos2(origin.x + pad, y);
        y += sh.height() + Space::S4.pts();
        (sh, ep)
    });

    y += pad - Space::S4.pts();
    DetailCardLayout {
        rect: Rect::from_min_size(origin, vec2(width, (y - origin.y).max(36.0))),
        script_kicker,
        script_text,
        divider_y,
        output_kicker,
        output_rows,
        error_text,
    }
}

fn layout_item_row(
    index: usize,
    item: &ToolCallItem<'_>,
    origin: Pos2,
    width: f32,
    expanded: bool,
    m: &MeasureCtx<'_>,
) -> ItemRowLayout {
    let row_rect = Rect::from_min_size(origin, vec2(width.max(60.0), ROW_HEIGHT));
    let cy = row_rect.center().y;
    let pad_x = Space::S4.pts();
    let mut x = row_rect.left() + pad_x;

    let indicator_center = pos2(x + 5.0, cy);
    x += 10.0 + Space::S8.pts();

    let mut right = row_rect.right() - pad_x;
    let chevron_center = if item.has_detail() {
        let c = pos2(right - 5.0, cy);
        right -= 14.0;
        Some(c)
    } else {
        None
    };

    let duration = item.duration.map(|dur| {
        let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), dur, 80.0, 1);
        let dx = (right - sh.width()).max(x + 40.0);
        let dy = sh.metrics.box_top_for_optical_center(cy);
        right = dx - Space::S8.pts();
        (sh, pos2(dx, dy))
    });

    let avail = (right - x).max(20.0);
    let verb_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), item.verb, avail * 0.45, 1);
    let verb_pos = pos2(x, verb_sh.metrics.box_top_for_optical_center(cy));
    let target_x = x + verb_sh.width() + Space::S8.pts();
    let target_w = (right - target_x).max(20.0);
    let target_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), item.target, target_w, 1);
    let target_pos = pos2(target_x, target_sh.metrics.box_top_for_optical_center(cy));

    let detail = if expanded && item.has_detail() {
        let card_x = origin.x + Space::S12.pts();
        let card_w = (width - Space::S12.pts()).max(80.0);
        Some(layout_detail_card(item, pos2(card_x, row_rect.bottom() + Space::S4.pts()), card_w, m))
    } else {
        None
    };

    ItemRowLayout {
        index,
        row_rect,
        indicator_center,
        verb: (verb_sh, verb_pos),
        target: (target_sh, target_pos),
        duration,
        chevron_center,
        detail,
    }
}

pub fn layout(
    state: &State,
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> Layout {
    let w = width.max(120.0);
    let turn_props = turn_disclosure_props(props, state.turn_open);

    if !state.turn_open {
        let turn_disc = disclosure::layout(&turn_props, origin, w, 0.0, m);
        return Layout {
            rect: turn_disc.rect,
            turn_disc,
            batch_disc: None,
            rail_line: None,
            parallel_badge: None,
            items: Vec::new(),
            barrier: None,
            barrier_kicker: None,
        };
    }

    let body_x = origin.x + disclosure::BODY_INDENT;
    let body_w = (w - disclosure::BODY_INDENT).max(80.0);
    let body_start_y = origin.y + disclosure::HEADER_HEIGHT + turn_props.body_gap;
    let mut y = body_start_y;

    let mut items_out = Vec::new();
    let mut rail_line = None;
    let mut parallel_badge = None;
    let mut batch_disc = None;

    if let Some(bp) = batch_disclosure_props(props, state.batch_open) {
        if state.batch_open {
            let list_x = body_x + disclosure::BODY_INDENT;
            let list_w = (body_w - disclosure::BODY_INDENT).max(60.0);
            let list_start_y = y + disclosure::COMPACT_HEADER_HEIGHT + bp.body_gap;
            let mut iy = list_start_y;
            for (idx, item) in props.items.iter().enumerate() {
                let row = layout_item_row(
                    idx,
                    item,
                    pos2(list_x, iy),
                    list_w,
                    state.expanded_item == Some(idx),
                    m,
                );
                iy = row
                    .detail
                    .as_ref()
                    .map_or(row.row_rect.bottom(), |d| d.rect.bottom())
                    + ROW_GAP;
                items_out.push(row);
            }
            let list_h = (iy - list_start_y - ROW_GAP).max(0.0);
            let bd = disclosure::layout(&bp, pos2(body_x, y), body_w, list_h, m);
            y = bd.rect.bottom();
            batch_disc = Some(bd);
        } else {
            let bd = disclosure::layout(&bp, pos2(body_x, y), body_w, 0.0, m);
            y = bd.rect.bottom();
            batch_disc = Some(bd);
        }
    } else {
        // Direct in-flight parallel wave inside the turn body with optional parallel badge + rail.
        if props.parallel_rail && props.items.len() >= 2 {
            let active_n = props
                .items
                .iter()
                .filter(|i| i.status == CallStatus::Running)
                .count();
            let badge_lbl = if let Some(meta) = props.batch_meta {
                meta.to_owned()
            } else if active_n > 0 {
                format!("{active_n} running in parallel")
            } else {
                format!("{}× parallel batch", props.items.len())
            };
            let bp = badge::Props::new(
                &badge_lbl,
                if active_n > 0 { Tone::Accent } else { Tone::Neutral },
            )
            .with_dot();
            let b_lay = badge::measure(&bp, m).at(pos2(body_x, y));
            y = b_lay.rect.bottom() + Space::S8.pts();
            parallel_badge = Some(b_lay);
        }

        let wave_top = y;
        let row_x = if props.parallel_rail { body_x + RAIL_PAD } else { body_x };
        let row_w = (body_w - if props.parallel_rail { RAIL_PAD } else { 0.0 }).max(60.0);
        for (idx, item) in props.items.iter().enumerate() {
            let row = layout_item_row(
                idx,
                item,
                pos2(row_x, y),
                row_w,
                state.expanded_item == Some(idx),
                m,
            );
            y = row
                .detail
                .as_ref()
                .map_or(row.row_rect.bottom(), |d| d.rect.bottom())
                + ROW_GAP;
            items_out.push(row);
        }
        let wave_bottom = (y - ROW_GAP).max(wave_top);
        if props.parallel_rail && !items_out.is_empty() {
            let rx = (body_x + 3.0).round();
            rail_line = Some((pos2(rx, wave_top + 4.0), pos2(rx, wave_bottom - 4.0)));
        }
        y = wave_bottom;
    }

    let (barrier_kicker, barrier) = if let Some(b_item) = props.barrier_item {
        y += Space::S8.pts();
        let bk = shape_role(
            m,
            TextRole::Caption,
            Some(Weight::Strong),
            "SEQUENTIAL BARRIER · WAITS FOR READS",
            body_w,
            1,
        );
        let bk_pos = pos2(body_x, y);
        y += bk.height() + Space::S4.pts();
        let b_row = layout_item_row(usize::MAX, &b_item, pos2(body_x, y), body_w, false, m);
        y = b_row.row_rect.bottom();
        (Some((bk, bk_pos)), Some(b_row))
    } else {
        (None, None)
    };

    let body_h = (y - body_start_y).max(0.0);
    let turn_disc = disclosure::layout(&turn_props, origin, w, body_h, m);

    Layout {
        rect: turn_disc.rect,
        turn_disc,
        batch_disc,
        rail_line,
        parallel_badge,
        items: items_out,
        barrier,
        barrier_kicker,
    }
}

fn paint_item_row(
    row: &ItemRowLayout,
    item: &ToolCallItem<'_>,
    interact: Option<&Interact>,
    expanded: bool,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let clickable = item.has_detail();
    let hovered = clickable && interact.is_some_and(|i| i.hovered());
    let pressed = clickable && interact.is_some_and(|i| i.pressed());

    if pressed {
        p.rect_filled(row.row_rect, Radii::CHIP, cs.neutral.fill_active);
    } else if hovered {
        p.rect_filled(row.row_rect, Radii::CHIP, cs.neutral.fill);
    }

    match item.status {
        CallStatus::Running => {
            paint_spinner(
                p,
                row.indicator_center,
                4.5,
                p.time,
                cs.accent().solid,
                Some(cs.neutral.border_subtle),
            );
        }
        CallStatus::Done => {
            paint_icon_centered(
                p,
                row.indicator_center,
                phosphor::CHECK,
                11.0,
                IconVariant::Regular,
                cs.success().ink,
            );
        }
        CallStatus::Failed => {
            paint_status_dot(p, row.indicator_center, 3.5, Tone::Danger, cs);
        }
        CallStatus::WaitingApproval => {
            paint_status_dot(p, row.indicator_center, 3.5, Tone::Warning, cs);
        }
    }

    let verb_color = match item.status {
        CallStatus::Running => Ink::Primary.resolve(cs),
        CallStatus::Done => Ink::Secondary.resolve(cs),
        CallStatus::Failed => cs.danger().ink,
        CallStatus::WaitingApproval => cs.warning().ink,
    };
    row.verb.0.paint_at(p, row.verb.1, verb_color);
    row.target.0.paint_at(p, row.target.1, Ink::Tertiary.resolve(cs));

    if let Some((dur_sh, dur_pos)) = &row.duration {
        dur_sh.paint_at(p, *dur_pos, Ink::Tertiary.resolve(cs));
    }
    if let Some(c) = row.chevron_center {
        let g = if expanded { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
        paint_icon_centered(p, c, g, 10.0, IconVariant::Regular, Ink::Tertiary.resolve(cs));
    }

    if let Some(card) = &row.detail {
        let card_r = Radii::control(34.0);
        p.rect_filled(card.rect, card_r, SurfaceGround::Chrome.fill(cs));
        if cs.contrast == Contrast::High {
            p.rect_stroke(
                card.rect,
                card_r,
                Stroke::new(1.0, cs.neutral.border),
                StrokeKind::Inside,
            );
        } else {
            p.rect_stroke(card.rect, card_r, hairline(cs), StrokeKind::Inside);
        }
        if item.error.is_some() {
            let rail = Rect::from_min_size(card.rect.min, vec2(3.0, card.rect.height()));
            p.rect_filled(rail, 1.5, cs.danger().solid);
        }
        if let Some((k, kp)) = &card.script_kicker {
            k.paint_at(p, *kp, Ink::Tertiary.resolve(cs));
        }
        if let Some((src, sp)) = &card.script_text {
            src.paint_at(p, *sp, Ink::Primary.resolve(cs));
        }
        if let Some(dy) = card.divider_y {
            p.line_segment(
                [
                    pos2(card.rect.left() + Space::S12.pts(), dy),
                    pos2(card.rect.right() - Space::S12.pts(), dy),
                ],
                hairline(cs),
            );
        }
        if let Some((k, kp)) = &card.output_kicker {
            k.paint_at(p, *kp, Ink::Tertiary.resolve(cs));
        }
        for (ks, kp, vs, vp) in &card.output_rows {
            ks.paint_at(p, *kp, Ink::Secondary.resolve(cs));
            vs.paint_at(p, *vp, Ink::Primary.resolve(cs));
        }
        if let Some((err, ep)) = &card.error_text {
            err.paint_at(p, *ep, cs.danger().ink);
        }
    }
}

pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let turn_props = turn_disclosure_props(props, state.turn_open);
    disclosure::paint_with_body(&state.turn_disc, &turn_props, &layout.turn_disc, cs, p, |_, p| {
        if let (Some(bp), Some(bd)) =
            (batch_disclosure_props(props, state.batch_open), &layout.batch_disc)
        {
            disclosure::paint_with_body(&state.batch_disc, &bp, bd, cs, p, |_, p| {
                for row in &layout.items {
                    if let Some(item) = props.items.get(row.index) {
                        paint_item_row(
                            row,
                            item,
                            state.item_interacts.get(row.index),
                            state.expanded_item == Some(row.index),
                            cs,
                            p,
                        );
                    }
                }
            });
        } else {
            if let Some(b_lay) = &layout.parallel_badge {
                let active_n = props
                    .items
                    .iter()
                    .filter(|i| i.status == CallStatus::Running)
                    .count();
                let badge_lbl = if let Some(meta) = props.batch_meta {
                    meta.to_owned()
                } else if active_n > 0 {
                    format!("{active_n} running in parallel")
                } else {
                    format!("{}× parallel batch", props.items.len())
                };
                let bp = badge::Props::new(
                    &badge_lbl,
                    if active_n > 0 { Tone::Accent } else { Tone::Neutral },
                )
                .with_dot();
                badge::paint(&bp, b_lay, cs, p);
            }
            if let Some((a, b)) = layout.rail_line {
                let any_running = props.items.iter().any(|i| i.status == CallStatus::Running);
                let rail_color = if any_running {
                    cs.accent().border_strong
                } else if cs.contrast == Contrast::High {
                    cs.neutral.border
                } else {
                    cs.neutral.border_subtle
                };
                p.line_segment([a, b], Stroke::new(2.0, rail_color));
            }
            for row in &layout.items {
                if let Some(item) = props.items.get(row.index) {
                    paint_item_row(
                        row,
                        item,
                        state.item_interacts.get(row.index),
                        state.expanded_item == Some(row.index),
                        cs,
                        p,
                    );
                }
            }
        }

        if let Some((bk, bk_pos)) = &layout.barrier_kicker {
            bk.paint_at(p, *bk_pos, Ink::Tertiary.resolve(cs));
        }
        if let (Some(b_row), Some(b_item)) = (&layout.barrier, &props.barrier_item) {
            paint_item_row(b_row, b_item, None, false, cs, p);
        }
    });
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::tokens::ThemeSeed;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = workspace_rs::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn parallel_batch_expands_and_inspects_script_card() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let items = [
            ToolCallItem::new("Read", "/q4/sync.md", CallStatus::Done).duration("18 ms"),
            ToolCallItem::new("Ran script", "Promise.all(10 notes)", CallStatus::Done)
                .duration("0.7 ms")
                .script("const hits = await lb.search(\"p99_ms\");")
                .output_rows(&[("Matching notes", "10"), ("Parallelism", "10× fan-out")]),
        ];
        let props = Props::new("Worked for 10s", &items)
            .turn_meta("2:41 PM")
            .batch("2 tool calls", Some("Read 1, Ran script 1"), Some("82 ms · 4×"));

        let mut st = State::settled_collapsed();
        let lay_closed = layout(&st, &props, pos2(0.0, 0.0), 400.0, &m);
        assert!(lay_closed.items.is_empty());

        st.batch_open = true;
        st.expanded_item = Some(1);
        let lay_open = layout(&st, &props, pos2(0.0, 0.0), 400.0, &m);
        assert_eq!(lay_open.items.len(), 2);
        assert!(lay_open.items[1].detail.is_some());
        assert!(lay_open.rect.height() > lay_closed.rect.height());

        // Clicking row 1 toggles its script detail closed.
        let center = lay_open.items[1].row_rect.center();
        let _ = handle_input(
            &mut st,
            &props,
            Some(&lay_open),
            &FrameInput::idle(1.0, 0.016, vec2(500.0, 600.0)).with_primary_down(center, true),
        );
        let out = handle_input(
            &mut st,
            &props,
            Some(&lay_open),
            &FrameInput::idle(1.02, 0.016, vec2(500.0, 600.0)).with_primary_release(center),
        );
        assert_eq!(out.toggled_item, Some(1));
        assert_eq!(st.expanded_item, None);

        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("tool_activity_smoke"),
        ));
        let mut p = PaintCtx::new(painter, 1.05);
        paint(&st, &props, &lay_open, &cs, &mut p);
    }
}
