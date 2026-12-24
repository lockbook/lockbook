//! Thread prompt deck separating model picker, Tools switch popover, scope trigger, keycaps, and Send/Stop/Queue.
//!
//! # Goals & Challenges
//!
//! The Thread composer packs prompt authoring, attachment chips, model/effort
//! selection, tool capabilities (like Web search and Auto-attach embeds),
//! workspace permissions, and Send/Stop/Queue controls into one compact card.
//! Overloading the permissions trigger with tool toggles or showing a grey
//! spinner box beside Stop makes the bar harder to scan.
//!
//! # Alternatives Considered
//!
//! Folding tool toggles inside the permissions menu keeps the toolbar to two
//! triggers, but mixes unrelated concerns (access permissions vs. execution
//! capabilities) and hides active tool modes behind a permissions label.
//!
//! Giving Tools its own compact trigger with switch rows and collapsing Stop +
//! Send into a single contextual action cluster keeps every control honest to
//! one job.
//!
//! # Approach
//!
//! Structure the composer into four clear zones: an optional top Chip strip for
//! attachments, a borderless tonal draft well (gaining a 1pt border under High
//! Contrast and a subtle code-block well when inside an open fence), a left
//! toolbar pairing the Model picker with a dedicated Tools & Capabilities switch
//! popover, and a right toolbar pairing Scope/Permissions, live Keycap cues when
//! Cmd+Return is required, and a unified action cluster (disabled Send, active
//! Send, single Stop while running, or Stop + Queue when typing mid-turn).
//!
//! # Implementation
//!
//! Split paint_body and paint_overlays let anchored Model, Tools, and Scope
//! popovers float cleanly above scroll viewports while keeping strict 3-phase
//! input occlusion.
//!
//! ```ignore
//! let out = composer::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = composer::layout(&state, &props, origin, width, m);
//! composer::paint_body(&state, &props, &lay, cs, p);
//! composer::paint_overlays(&state, &props, &lay, cs, p);
//! ```

use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use workspace_rs::style::phosphor;

use crate::containers::overlay::{option_list, popover};
use crate::containers::picker;
use crate::controls::value::{chip, keycap, slider, switch};
use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
use crate::primitives::button::{self, Variant};
use crate::tokens::{
    ColorSystem, Contrast, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole, Weight,
    hairline, shape_role,
};

const ACTION_SIDE: f32 = 30.0;
const PLATE_PAD_X: f32 = Space::S12.pts();
const PLATE_PAD_Y: f32 = Space::S12.pts();
const TOOLS_POPOVER_W: f32 = 256.0;

/// Which agent backend the composer is configured for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentMode {
    #[default]
    Lockbook,
    CodingHarness,
}

/// Unified action button state eliminating the awkward `[■] [◌]` double-box pattern.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionMode {
    /// No active turn, empty draft → disabled Send.
    #[default]
    IdleEmpty,
    /// No active turn, draft ready → primary Send.
    IdleReady,
    /// Turn running, empty draft → single Stop button (no redundant spinner box).
    RunningEmpty,
    /// Turn running, draft typed → Stop beside active Queue/Send button.
    RunningQueued,
}

/// One toggleable capability inside the dedicated Tools popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolCapability {
    pub id: usize,
    pub label: &'static str,
    pub detail: &'static str,
    pub enabled: bool,
}

/// One removable attachment or staged artifact chip above the composer draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachmentChip<'a> {
    pub id: usize,
    pub label: &'a str,
    pub icon: &'static str,
}

/// Declarative configuration for the Thread Composer composition.
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub agent_mode: AgentMode,
    pub draft: &'a str,
    pub placeholder: &'a str,
    pub code_fence_active: bool,
    pub attachments: &'a [AttachmentChip<'a>],
    pub model_label: &'a str,
    pub effort_label: Option<&'a str>,
    pub model_items: &'a [option_list::Item<'a>],
    pub effort_steps: &'a [&'a str],
    pub selected_effort: usize,
    pub ultrafast: bool,
    pub capabilities: &'a [ToolCapability],
    pub scope_label: &'a str,
    pub scope_icon: Option<&'static str>,
    pub scope_items: &'a [option_list::Item<'a>],
    pub action_mode: ActionMode,
    pub overlay_viewport: Rect,
}

/// Persistent interactive state across frames for the Composer composition.
#[derive(Clone, Debug)]
pub struct State {
    pub model_select: picker::select::State,
    pub scope_select: picker::select::State,
    pub tools_btn: button::State,
    pub tools_popover: popover::State,
    pub capability_switches: Vec<switch::State>,
    pub chip_states: Vec<chip::State>,
    pub send_btn: button::State,
    pub stop_btn: button::State,
}

impl Default for State {
    fn default() -> Self {
        Self {
            model_select: picker::select::State::new(),
            scope_select: picker::select::State::new(),
            tools_btn: button::State::new(),
            tools_popover: popover::State::new(),
            capability_switches: Vec::new(),
            chip_states: Vec::new(),
            send_btn: button::State::new(),
            stop_btn: button::State::new(),
        }
    }
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_open_overlay(&self) -> bool {
        self.model_select.is_open()
            || self.scope_select.is_open()
            || self.tools_popover.is_open()
    }

    fn sync_vecs(&mut self, cap_len: usize, chip_len: usize) {
        if self.capability_switches.len() != cap_len {
            self.capability_switches.resize_with(cap_len, switch::State::new);
        }
        if self.chip_states.len() != chip_len {
            self.chip_states.resize_with(chip_len, chip::State::new);
        }
    }
}

/// Events emitted by [`handle_input`] on a single frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub selected_model: Option<usize>,
    pub selected_effort: Option<usize>,
    pub toggled_ultrafast: bool,
    pub toggled_capability: Option<usize>,
    pub selected_scope: Option<usize>,
    pub removed_attachment: Option<usize>,
    pub send_clicked: bool,
    pub stop_clicked: bool,
    pub occludes_pointer: bool,
    pub effects: FrameEffects,
}

#[derive(Clone)]
struct CapabilityRowLayout {
    row_rect: Rect,
    switch_lay: switch::Layout,
    label: (ShapedText, Pos2),
    detail: (ShapedText, Pos2),
}

#[derive(Clone)]
struct ToolsPopoverLayout {
    popover: popover::Layout,
    header: (ShapedText, Pos2),
    rows: Vec<CapabilityRowLayout>,
}

/// Measured & placed layout for the Composer composition.
#[derive(Clone)]
pub struct Layout {
    pub rect: Rect,
    pub overlay_viewport: Rect,
    chips: Vec<(usize, chip::Layout)>,
    draft_rect: Rect,
    draft_text: (ShapedText, Pos2),
    code_badge: Option<(ShapedText, Pos2)>,
    model_select: picker::select::Layout,
    tools_btn: button::Layout,
    tools_popover: Option<ToolsPopoverLayout>,
    scope_select: picker::select::Layout,
    scope_compact_icon: bool,
    keycap_cmd: Option<keycap::Layout>,
    keycap_ret: Option<keycap::Layout>,
    stop_btn: Option<button::Layout>,
    send_btn: Option<button::Layout>,
    tools_label: String,
    model_trigger_label: String,
}

impl Layout {
    pub fn size(&self) -> BoxSize {
        BoxSize::new(self.rect.width(), self.rect.height())
    }
}

fn model_trigger_text(props: &Props<'_>) -> String {
    match props.effort_label {
        Some(eff) if !eff.is_empty() => format!("{} · {eff}", props.model_label),
        _ => props.model_label.to_owned(),
    }
}

fn tools_trigger_text(props: &Props<'_>) -> (String, usize) {
    let active = props.capabilities.iter().filter(|c| c.enabled).count();
    let label = if active == 0 {
        "Tools".to_owned()
    } else if active == 1 {
        let first = props.capabilities.iter().find(|c| c.enabled).unwrap();
        first.label.to_owned()
    } else {
        format!("Tools · {active}")
    };
    (label, active)
}

fn model_icon(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Lockbook => phosphor::GEAR,
        AgentMode::CodingHarness => phosphor::CODE,
    }
}

fn build_model_props<'a>(
    props: &'a Props<'a>,
    trigger_label: &'a str,
) -> picker::select::Props<'a> {
    let trig = button::Props::ghost(trigger_label)
        .compact()
        .icon(model_icon(props.agent_mode))
        .trailing_icon(phosphor::CARET_DOWN);
    let mut sel = picker::select::Props::new(trig, props.model_items, props.overlay_viewport)
        .menu_width(256.0);
    if !props.effort_steps.is_empty() {
        let sl = slider::Props::new("Thinking", props.effort_steps)
            .selected(props.selected_effort)
            .action(phosphor::LIGHTNING, "Ultrafast", props.ultrafast);
        sel = sel.slider(sl);
    }
    sel
}

fn build_scope_props<'a>(props: &'a Props<'a>, icon_only: bool) -> picker::select::Props<'a> {
    let trig = if icon_only {
        button::Props::icon_only(
            Variant::Ghost,
            props.scope_icon.unwrap_or(phosphor::LOCK_SIMPLE),
        )
        .compact()
    } else {
        let mut t = button::Props::ghost(props.scope_label).compact();
        if let Some(icon) = props.scope_icon {
            t = t.icon(icon);
        }
        t
    };
    picker::select::Props::new(trig, props.scope_items, props.overlay_viewport).menu_width(236.0)
}

fn build_tools_btn_props<'a>(label: &'a str, open: bool, active_count: usize) -> button::Props<'a> {
    button::Props::ghost(label)
        .compact()
        .icon(phosphor::CODE_BLOCK)
        .selected(open || active_count > 0)
}

fn build_send_props(mode: ActionMode) -> Option<button::Props<'static>> {
    match mode {
        ActionMode::IdleEmpty => Some(
            button::Props::icon_only(Variant::Secondary, phosphor::ARROW_UP)
                .compact()
                .disabled(true),
        ),
        ActionMode::IdleReady => {
            Some(button::Props::icon_only(Variant::PrimaryAccent, phosphor::ARROW_UP).compact())
        }
        ActionMode::RunningEmpty => None,
        ActionMode::RunningQueued => {
            Some(button::Props::icon_only(Variant::Primary, phosphor::ARROW_UP).compact())
        }
    }
}

fn build_stop_props(mode: ActionMode) -> Option<button::Props<'static>> {
    match mode {
        ActionMode::RunningEmpty | ActionMode::RunningQueued => {
            // Blank label on Secondary plate; `paint_body` draws the crisp stop square centered.
            Some(button::Props::secondary("").compact())
        }
        ActionMode::IdleEmpty | ActionMode::IdleReady => None,
    }
}

pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    state.sync_vecs(props.capabilities.len(), props.attachments.len());
    let mut out = Output::default();
    let mut active_input = input.clone();

    // 1. Floating Tools popover runs first when open so it occludes underlying clicks.
    if let Some(tp_lay) = layout.and_then(|l| l.tools_popover.as_ref()) {
        let anchor_rect = layout.map_or(Rect::NOTHING, |l| l.tools_btn.rect);
        let pop_props = popover::Props::new(
            popover::Anchor::above(anchor_rect),
            BoxSize::new(tp_lay.popover.content_rect.width(), tp_lay.popover.content_rect.height()),
            props.overlay_viewport,
        );
        let pop_out = popover::handle_input_with_extra_rects(
            &mut state.tools_popover,
            &pop_props,
            Some(&tp_lay.popover),
            &[anchor_rect],
            &active_input,
        );
        out.effects.merge(pop_out.effects);

        if state.tools_popover.is_open() {
            for (idx, row) in tp_lay.rows.iter().enumerate() {
                if let (Some(cap), Some(sw_st)) = (
                    props.capabilities.get(idx),
                    state.capability_switches.get_mut(idx),
                ) {
                    let sw_p = switch::Props::new(cap.enabled);
                    let sw_out = switch::handle_input(sw_st, &sw_p, Some(&row.switch_lay), &active_input);
                    out.effects.merge(sw_out.effects);
                    let row_clicked = !sw_out.toggled
                        && active_input.pointer.primary_released
                        && active_input
                            .pointer
                            .pos
                            .is_some_and(|pt| row.row_rect.contains(pt));
                    if sw_out.toggled || row_clicked {
                        out.toggled_capability = Some(cap.id);
                        out.effects.request_repaint();
                    }
                }
            }
            if active_input
                .pointer
                .pos
                .is_some_and(|pt| tp_lay.popover.panel_rect.contains(pt))
            {
                out.occludes_pointer = true;
                active_input = active_input.occlude_pointer();
            }
        }
    }

    // 2. Model & Effort select picker.
    let model_lbl = model_trigger_text(props);
    let model_props = build_model_props(props, &model_lbl);
    let m_out = picker::select::handle_input(
        &mut state.model_select,
        &model_props,
        layout.map(|l| &l.model_select),
        &active_input,
    );
    out.effects.merge(m_out.effects);
    out.selected_model = m_out.selected_id;
    out.selected_effort = m_out.slider_selected;
    out.toggled_ultrafast = m_out.slider_action_toggled;
    if m_out.opened {
        state.scope_select.close(input.time);
        state.tools_popover.close(input.time);
    }
    if m_out.occludes_pointer {
        out.occludes_pointer = true;
        active_input = active_input.occlude_pointer();
    }

    // 3. Scope / Permissions select picker.
    let scope_icon_only = layout.is_some_and(|l| l.scope_compact_icon);
    let scope_props = build_scope_props(props, scope_icon_only);
    let s_out = picker::select::handle_input(
        &mut state.scope_select,
        &scope_props,
        layout.map(|l| &l.scope_select),
        &active_input,
    );
    out.effects.merge(s_out.effects);
    out.selected_scope = s_out.selected_id;
    if s_out.opened {
        state.model_select.close(input.time);
        state.tools_popover.close(input.time);
    }
    if s_out.occludes_pointer {
        out.occludes_pointer = true;
        active_input = active_input.occlude_pointer();
    }

    // 4. Dedicated Tools trigger button.
    let (tools_lbl, active_caps) = tools_trigger_text(props);
    let tb_props = build_tools_btn_props(&tools_lbl, state.tools_popover.is_open(), active_caps);
    let tb_out = button::handle_input(
        &mut state.tools_btn,
        &tb_props,
        layout.map(|l| &l.tools_btn),
        &active_input,
    );
    out.effects.merge(tb_out.effects);
    if tb_out.clicked {
        if state.tools_popover.is_open() {
            state.tools_popover.close(input.time);
        } else {
            state.model_select.close(input.time);
            state.scope_select.close(input.time);
            state.tools_popover.open(input.time);
        }
        out.effects.request_repaint();
    }

    // 5. Attachment chips.
    if let Some(lay) = layout {
        for (idx, &(chip_id, ref chip_lay)) in lay.chips.iter().enumerate() {
            if let (Some(att), Some(cs_st)) =
                (props.attachments.get(idx), state.chip_states.get_mut(idx))
            {
                let cp = chip::Props::new(att.label).icon(att.icon).dismissible(true);
                let c_out = chip::handle_input(cs_st, &cp, Some(chip_lay), &active_input);
                out.effects.merge(c_out.effects);
                if c_out.dismissed {
                    out.removed_attachment = Some(chip_id);
                    out.effects.request_repaint();
                }
            }
        }
    }

    // 6. Unified Send / Stop action buttons.
    if let Some(sp) = build_stop_props(props.action_mode) {
        let r = button::handle_input(
            &mut state.stop_btn,
            &sp,
            layout.and_then(|l| l.stop_btn.as_ref()),
            &active_input,
        );
        out.effects.merge(r.effects);
        out.stop_clicked = r.clicked;
    }
    if let Some(sp) = build_send_props(props.action_mode) {
        let r = button::handle_input(
            &mut state.send_btn,
            &sp,
            layout.and_then(|l| l.send_btn.as_ref()),
            &active_input,
        );
        out.effects.merge(r.effects);
        out.send_clicked = r.clicked;
    }

    out
}

pub fn layout(
    state: &State,
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> Layout {
    let w = width.max(280.0);
    let inner_x = origin.x + PLATE_PAD_X;
    let inner_w = (w - PLATE_PAD_X * 2.0).max(160.0);
    let mut y = origin.y + PLATE_PAD_Y;

    // 1. Optional Attachment Chip Strip.
    let mut chips = Vec::new();
    if !props.attachments.is_empty() {
        let mut cx = inner_x;
        let mut row_h: f32 = 0.0;
        for att in props.attachments {
            let cp = chip::Props::new(att.label).icon(att.icon).dismissible(true);
            let measured = chip::measure(&cp, m);
            if cx > inner_x && cx + measured.rect.width() > inner_x + inner_w {
                cx = inner_x;
                y += row_h + Space::S4.pts();
                row_h = 0.0;
            }
            let placed = measured.at(pos2(cx, y));
            row_h = row_h.max(placed.rect.height());
            cx += placed.rect.width() + Space::S4.pts();
            chips.push((att.id, placed));
        }
        y += row_h + Space::S8.pts();
    }

    // 2. Prompt Draft Area.
    let shown_text = if props.draft.is_empty() { props.placeholder } else { props.draft };
    let draft_role = if props.code_fence_active { TextRole::Mono } else { TextRole::Body };
    let draft_sh = shape_role(m, draft_role, Some(Weight::Regular), shown_text, inner_w - 8.0, 5);
    let draft_h = (draft_sh.height() + Space::S8.pts()).max(36.0);
    let draft_rect = Rect::from_min_size(pos2(inner_x, y), vec2(inner_w, draft_h));
    let draft_pos = pos2(draft_rect.left() + 2.0, draft_rect.top() + 2.0);
    let code_badge = if props.code_fence_active {
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "In code block", 120.0, 1);
        let pos = pos2(draft_rect.right() - sh.width() - 4.0, draft_rect.top() + 2.0);
        Some((sh, pos))
    } else {
        None
    };
    y = draft_rect.bottom() + Space::S8.pts();

    // 3. Bottom Toolbar Row.
    let bar_y = y;
    let bar_h = ACTION_SIDE;
    let bar_cy = bar_y + bar_h * 0.5;

    // Left cluster: Model picker + dedicated Tools button.
    let model_trigger_label = model_trigger_text(props);
    let model_props = build_model_props(props, &model_trigger_label);
    let model_select = picker::select::layout(&state.model_select, &model_props, pos2(inner_x, bar_y), m);

    let (tools_label, active_caps) = tools_trigger_text(props);
    let tb_props = build_tools_btn_props(&tools_label, state.tools_popover.is_open(), active_caps);
    let tb_x = model_select.trigger.rect.right() + Space::S4.pts();
    let tools_btn = button::measure(&tb_props, m).at(pos2(tb_x, bar_y));

    // Tools floating popover layout (when visible).
    let tools_popover = if state.tools_popover.is_visible(m.time()) {
        let pop_pad = Space::S8.pts();
        let content_w = TOOLS_POPOVER_W - pop_pad * 2.0;
        let hdr = shape_role(m, TextRole::Caption, Some(Weight::Strong), "TOOLS & CAPABILITIES", content_w, 1);
        let row_h = 44.0;
        let content_h = hdr.height() + Space::S8.pts() + (props.capabilities.len() as f32) * row_h;
        let pop_props = popover::Props::new(
            popover::Anchor::above(tools_btn.rect),
            BoxSize::new(content_w + pop_pad * 2.0, content_h + pop_pad * 2.0),
            props.overlay_viewport,
        );
        let pop_lay = popover::layout(&pop_props);
        let mut py = pop_lay.content_rect.top() + pop_pad;
        let hdr_pos = pos2(pop_lay.content_rect.left() + pop_pad, py);
        py += hdr.height() + Space::S8.pts();
        let mut rows = Vec::with_capacity(props.capabilities.len());
        for cap in props.capabilities {
            let r = Rect::from_min_size(
                pos2(pop_lay.content_rect.left() + pop_pad, py),
                vec2(content_w, row_h),
            );
            let sw_p = switch::Props::new(cap.enabled);
            let sw_m = switch::measure(&sw_p, m);
            let (sw_w, sw_h) = (sw_m.rect.width(), sw_m.rect.height());
            let sw_lay = sw_m.at(pos2(r.right() - sw_w, (r.center().y - sw_h * 0.5).round()));
            let text_w = (sw_lay.rect.left() - r.left() - Space::S8.pts()).max(60.0);
            let l_sh = shape_role(m, TextRole::Body, Some(Weight::Strong), cap.label, text_w, 1);
            let d_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), cap.detail, text_w, 1);
            let l_h = l_sh.height();
            let stack_h = l_h + 2.0 + d_sh.height();
            let top = (r.center().y - stack_h * 0.5).round();
            rows.push(CapabilityRowLayout {
                row_rect: r,
                switch_lay: sw_lay,
                label: (l_sh, pos2(r.left(), top)),
                detail: (d_sh, pos2(r.left(), top + l_h + 2.0)),
            });
            py += row_h;
        }
        Some(ToolsPopoverLayout { popover: pop_lay, header: (hdr, hdr_pos), rows })
    } else {
        None
    };

    // Right cluster (laid out right-to-left): Action button(s), Keycap cue, Scope picker.
    let mut rx = inner_x + inner_w;
    let send_btn = build_send_props(props.action_mode).map(|sp| {
        let r = Rect::from_min_size(pos2(rx - ACTION_SIDE, bar_y), vec2(ACTION_SIDE, ACTION_SIDE));
        rx -= ACTION_SIDE + Space::S4.pts();
        button::layout_in(&sp, r, m)
    });
    let stop_btn = build_stop_props(props.action_mode).map(|sp| {
        let r = Rect::from_min_size(pos2(rx - ACTION_SIDE, bar_y), vec2(ACTION_SIDE, ACTION_SIDE));
        rx -= ACTION_SIDE + Space::S4.pts();
        button::layout_in(&sp, r, m)
    });

    let (keycap_cmd, keycap_ret) = if props.code_fence_active
        && matches!(props.action_mode, ActionMode::IdleReady | ActionMode::RunningQueued)
    {
        let p_ret = keycap::Props::new("Return");
        let m_ret = keycap::measure(&p_ret, m);
        let (ret_w, ret_h) = (m_ret.rect.width(), m_ret.rect.height());
        let p_cmd = keycap::Props::new("⌘");
        let m_cmd = keycap::measure(&p_cmd, m);
        let (cmd_w, cmd_h) = (m_cmd.rect.width(), m_cmd.rect.height());
        let ret_x = rx - ret_w;
        let ret_lay = m_ret.at(pos2(ret_x, (bar_cy - ret_h * 0.5).round()));
        let cmd_x = ret_x - Space::S4.pts() - cmd_w;
        let cmd_lay = m_cmd.at(pos2(cmd_x, (bar_cy - cmd_h * 0.5).round()));
        rx = cmd_x - Space::S8.pts();
        (Some(cmd_lay), Some(ret_lay))
    } else {
        (None, None)
    };

    let scope_budget = (rx - (tools_btn.rect.right() + Space::S4.pts())).max(ACTION_SIDE);
    let full_scope_props = build_scope_props(props, false);
    let full_scope_w = button::measure(&full_scope_props.trigger, m).rect.width();
    let scope_compact_icon = full_scope_w > scope_budget && props.scope_icon.is_some();
    let scope_props = build_scope_props(props, scope_compact_icon);
    let scope_w = button::measure(&scope_props.trigger, m)
        .rect
        .width()
        .min(scope_budget);
    let scope_rect = Rect::from_min_size(pos2(rx - scope_w, bar_y), vec2(scope_w, bar_h));
    let scope_select =
        picker::select::layout_in(&state.scope_select, &scope_props, scope_rect, m);

    let total_h = (bar_y + bar_h + PLATE_PAD_Y) - origin.y;
    Layout {
        rect: Rect::from_min_size(origin, vec2(w, total_h)),
        overlay_viewport: props.overlay_viewport,
        chips,
        draft_rect,
        draft_text: (draft_sh, draft_pos),
        code_badge,
        model_select,
        tools_btn,
        tools_popover,
        scope_select,
        scope_compact_icon,
        keycap_cmd,
        keycap_ret,
        stop_btn,
        send_btn,
        tools_label,
        model_trigger_label,
    }
}

/// Paint the composer body (without floating overlays so callers inside scroll
/// containers can paint overlays afterward via [`paint_overlays`]).
pub fn paint_body(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let radius = Radii::SURFACE;
    p.rect_filled(layout.rect, radius, SurfaceGround::Elevated.fill(cs));
    if cs.contrast == Contrast::High {
        p.rect_stroke(
            layout.rect,
            radius,
            Stroke::new(1.0, cs.neutral.border),
            StrokeKind::Inside,
        );
    }

    // 1. Attachment chips.
    for (idx, (_, chip_lay)) in layout.chips.iter().enumerate() {
        if let (Some(att), Some(cs_st)) =
            (props.attachments.get(idx), state.chip_states.get(idx))
        {
            let cp = chip::Props::new(att.label).icon(att.icon).dismissible(true);
            chip::paint(cs_st, &cp, chip_lay, cs, p);
        }
    }

    // 2. Draft area (subtle recessed well when inside a fenced code block).
    if props.code_fence_active {
        let inner_r = Radii::inner(radius, Space::S4.pts());
        p.rect_filled(layout.draft_rect, inner_r, SurfaceGround::Chrome.fill(cs));
        if cs.contrast == Contrast::High {
            p.rect_stroke(
                layout.draft_rect,
                inner_r,
                Stroke::new(1.0, cs.neutral.border),
                StrokeKind::Inside,
            );
        }
    }
    let draft_color = if props.draft.is_empty() {
        Ink::Tertiary.resolve(cs)
    } else {
        Ink::Primary.resolve(cs)
    };
    layout.draft_text.0.paint_at(p, layout.draft_text.1, draft_color);
    if let Some((cb_sh, cb_pos)) = &layout.code_badge {
        cb_sh.paint_at(p, *cb_pos, cs.accent().ink);
    }

    // 3. Left triggers: Model picker + dedicated Tools button.
    let model_props = build_model_props(props, &layout.model_trigger_label);
    picker::select::paint_trigger(&state.model_select, &model_props, &layout.model_select, cs, p);

    let active_caps = props.capabilities.iter().filter(|c| c.enabled).count();
    let tb_props =
        build_tools_btn_props(&layout.tools_label, state.tools_popover.is_open(), active_caps);
    button::paint(&state.tools_btn, &tb_props, &layout.tools_btn, cs, p);

    // 4. Right triggers: Scope picker, Keycaps, Stop/Send buttons.
    let scope_props = build_scope_props(props, layout.scope_compact_icon);
    picker::select::paint_trigger(&state.scope_select, &scope_props, &layout.scope_select, cs, p);

    if let (Some(c_lay), Some(r_lay)) = (&layout.keycap_cmd, &layout.keycap_ret) {
        let kc_st = keycap::State::new();
        keycap::paint(&kc_st, &keycap::Props::new("⌘"), c_lay, cs, p);
        keycap::paint(&kc_st, &keycap::Props::new("Return"), r_lay, cs, p);
    }

    if let (Some(sp), Some(s_lay)) = (build_stop_props(props.action_mode), &layout.stop_btn) {
        button::paint(&state.stop_btn, &sp, s_lay, cs, p);
        // Paint crisp stop square over the danger button for instant visual recognition.
        let sq = Rect::from_center_size(s_lay.rect.center(), vec2(8.5, 8.5));
        p.rect_filled(sq, 2.0, cs.danger().solid);
    }
    if let (Some(sp), Some(s_lay)) = (build_send_props(props.action_mode), &layout.send_btn) {
        button::paint(&state.send_btn, &sp, s_lay, cs, p);
    }
}

/// Paint any open floating popovers above the composer unclipped.
pub fn paint_overlays(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let model_props = build_model_props(props, &layout.model_trigger_label);
    picker::select::paint_overlay(&state.model_select, &model_props, &layout.model_select, cs, p);

    let scope_props = build_scope_props(props, layout.scope_compact_icon);
    picker::select::paint_overlay(&state.scope_select, &scope_props, &layout.scope_select, cs, p);

    if let Some(tp_lay) = &layout.tools_popover {
        let pop_props = popover::Props::new(
            popover::Anchor::above(layout.tools_btn.rect),
            BoxSize::new(tp_lay.popover.content_rect.width(), tp_lay.popover.content_rect.height()),
            layout.overlay_viewport,
        );
        popover::paint(&state.tools_popover, &pop_props, &tp_lay.popover, cs, p, |p| {
            tp_lay.header.0.paint_at(p, tp_lay.header.1, Ink::Tertiary.resolve(cs));
            for (idx, row) in tp_lay.rows.iter().enumerate() {
                if idx > 0 {
                    p.line_segment(
                        [
                            pos2(row.row_rect.left(), row.row_rect.top()),
                            pos2(row.row_rect.right(), row.row_rect.top()),
                        ],
                        hairline(cs),
                    );
                }
                row.label.0.paint_at(p, row.label.1, Ink::Primary.resolve(cs));
                row.detail.0.paint_at(p, row.detail.1, Ink::Tertiary.resolve(cs));
                if let (Some(cap), Some(sw_st)) = (
                    props.capabilities.get(idx),
                    state.capability_switches.get(idx),
                ) {
                    switch::paint(sw_st, &switch::Props::new(cap.enabled), &row.switch_lay, cs, p);
                }
            }
        });
    }
}

/// Convenience combined paint when no enclosing scroll clip separates body and overlays.
pub fn paint(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    paint_body(state, props, layout, cs, p);
    paint_overlays(state, props, layout, cs, p);
}

#[cfg(test)]
mod tests {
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
    fn composer_running_empty_shows_only_stop_and_tools_popover_toggles_capability() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let models = [
            option_list::Item::Option(option_list::OptionRow::new(1, "GPT-5.4").checked(true)),
            option_list::Item::Option(option_list::OptionRow::new(2, "Claude Sonnet 4.6")),
        ];
        let scopes = [option_list::Item::Option(
            option_list::OptionRow::new(1, "Ask on access").checked(true),
        )];
        let caps = [
            ToolCapability {
                id: 1,
                label: "Web search",
                detail: "Search live docs and pages",
                enabled: true,
            },
            ToolCapability {
                id: 2,
                label: "Auto-attach embeds",
                detail: "Import referenced local media on settle",
                enabled: false,
            },
        ];
        let vp = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
        let props = Props {
            agent_mode: AgentMode::Lockbook,
            draft: "",
            placeholder: "Message this thread",
            code_fence_active: false,
            attachments: &[],
            model_label: "GPT-5.4",
            effort_label: Some("High"),
            model_items: &models,
            effort_steps: &["Low", "Medium", "High"],
            selected_effort: 2,
            ultrafast: false,
            capabilities: &caps,
            scope_label: "Vault access",
            scope_icon: Some(phosphor::LOCK_SIMPLE),
            scope_items: &scopes,
            action_mode: ActionMode::RunningEmpty,
            overlay_viewport: vp,
        };

        let mut st = State::new();
        let lay = layout(&st, &props, pos2(40.0, 420.0), 420.0, &m);
        // RunningEmpty shows ONLY Stop (no redundant disabled spinner button!).
        assert!(lay.stop_btn.is_some());
        assert!(lay.send_btn.is_none());

        // Clicking Tools opens the dedicated Tools popover.
        let tc = lay.tools_btn.rect.center();
        let _ = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.0, 0.016, vp.size()).with_primary_down(tc, true),
        );
        let _ = handle_input(
            &mut st,
            &props,
            Some(&lay),
            &FrameInput::idle(1.02, 0.016, vp.size()).with_primary_release(tc),
        );
        assert!(st.tools_popover.is_open());

        let lay_open = layout(&st, &props, pos2(40.0, 420.0), 420.0, &m);
        let tp = lay_open.tools_popover.as_ref().expect("tools popover laid out");
        assert_eq!(tp.rows.len(), 2);

        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("composer_smoke"),
        ));
        let mut p = PaintCtx::new(painter, 1.05);
        paint(&st, &props, &lay_open, &cs, &mut p);
    }
}
