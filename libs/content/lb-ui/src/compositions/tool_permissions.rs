//! Grouped 3-way (Allow / Ask / Deny) policy matrix for the lb.* TypeScript API with mixed-group summaries and mobile-first stacking.
//!
//! # Goals & Challenges
//!
//! Lockbook's TypeScript agent API maps 1:1 onto logical lb-rs capabilities,
//! each needing an Allow, Ask, or Deny policy (plus an is_admin-gated section).
//! Users shouldn't have to scroll 25 raw toggles on a 390pt phone screen, nor
//! fight a confusing indeterminate 4th state on a 3-way segmented bar when
//! functions inside a group have mixed settings.
//!
//! # Alternatives Considered
//!
//! Putting a 3-way Allow/Ask/Deny segmented control directly on each group
//! header forces an awkward indeterminate state whenever children disagree and
//! cramps mobile row labels.
//!
//! Showing a compact summary pill on multi-function group headers (`Allow`,
//! `Ask`, `Deny`, or explicit counts like `1 Allow · 3 Ask` / `Mixed`) that
//! opens a 3-choice bulk menu, flattening single-function groups like `Delete`,
//! and stacking full-width segmented bars on mobile keeps every state
//! unambiguous.
//!
//! # Approach
//!
//! Group logical lb.* methods into scannable 1-line collapsible sections on a
//! borderless raised surface card (gaining a 1pt border in High Contrast).
//! Multi-function headers separate row-tap expand/collapse from a right-aligned
//! pill trigger (`[ • Allow ⌄ ]`, `[ •• 1 Allow · 3 Ask ⌄ ]`) with policy dots
//! inside the pill opening a 1-line bulk menu (`Allow all`, `Ask for all`, `Deny
//! all`, unchecked when mixed). Single-function groups skip the chevron
//! entirely. Expanded child rows show plain-English 1-line descriptions,
//! stacking a thumb-friendly full-width `Allow | Ask | Deny` bar below 430pt. A
//! permanent footer anchors the hard security floor (private keys and recovery
//! phrases are never toggleable).
//!
//! # Implementation
//!
//! Pure 3-phase handle_input -> layout -> paint_body + paint_overlays keeps
//! group bulk popovers floating above ScrollView clips, matches per-corner card
//! radii on top/bottom hover washes, and computes GroupSummary purely from child
//! policies.
//!
//! ```ignore
//! let out = tool_permissions::handle_input(&mut state, &props, lay.as_ref(), input);
//! let lay = tool_permissions::layout(&state, &props, origin, width, m);
//! tool_permissions::paint_body(&state, &props, &lay, cs, p);
//! tool_permissions::paint_overlays(&state, &props, &lay, cs, p);
//! ```

use egui::{CornerRadius, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use workspace_rs::style::phosphor;

use crate::containers::overlay::{option_list, popover};
use crate::containers::picker;
use crate::controls::value::segmented;
use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx};
use crate::primitives::button;
use crate::primitives::interact::Interact;
use crate::primitives::status::{Tone, badge, paint_status_dot};
use crate::tokens::{
    ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole,
    Weight, hairline, lerp_color, paint_card, paint_icon_centered, shape_role,
};

/// Narrow/mobile breakpoint below which expanded child rows stack their
/// 3-way segmented control full-width underneath the method description.
pub const COMPACT_BREAKPOINT: f32 = 410.0;

const POLICY_LABELS: [&str; 3] = ["Allow", "Ask", "Deny"];

const BULK_ALLOW_ID: usize = 1;
const BULK_ASK_ID: usize = 2;
const BULK_DENY_ID: usize = 3;

/// Per-method execution policy for an `lb.*` TypeScript API function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Policy {
    #[default]
    Allow,
    Ask,
    Deny,
}

impl Policy {
    pub const fn index(self) -> usize {
        match self {
            Self::Allow => 0,
            Self::Ask => 1,
            Self::Deny => 2,
        }
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Allow,
            1 => Self::Ask,
            _ => Self::Deny,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::Ask => "Ask",
            Self::Deny => "Deny",
        }
    }

    pub const fn tone(self) -> Tone {
        match self {
            Self::Allow => Tone::Success,
            Self::Ask => Tone::Warning,
            Self::Deny => Tone::Neutral,
        }
    }

    const fn bulk_id(self) -> usize {
        match self {
            Self::Allow => BULK_ALLOW_ID,
            Self::Ask => BULK_ASK_ID,
            Self::Deny => BULK_DENY_ID,
        }
    }

    const fn from_bulk_id(id: usize) -> Option<Self> {
        match id {
            BULK_ALLOW_ID => Some(Self::Allow),
            BULK_ASK_ID => Some(Self::Ask),
            BULK_DENY_ID => Some(Self::Deny),
            _ => None,
        }
    }
}

/// Computed policy aggregate across a group's functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupSummary {
    Uniform(Policy),
    Mixed { allow: usize, ask: usize, deny: usize },
}

impl GroupSummary {
    pub fn from_items(items: &[FunctionItem<'_>]) -> Self {
        let mut allow = 0usize;
        let mut ask = 0usize;
        let mut deny = 0usize;
        for it in items {
            match it.policy {
                Policy::Allow => allow += 1,
                Policy::Ask => ask += 1,
                Policy::Deny => deny += 1,
            }
        }
        let non_zero = usize::from(allow > 0) + usize::from(ask > 0) + usize::from(deny > 0);
        if non_zero <= 1 {
            if ask > 0 {
                Self::Uniform(Policy::Ask)
            } else if deny > 0 {
                Self::Uniform(Policy::Deny)
            } else {
                Self::Uniform(Policy::Allow)
            }
        } else {
            Self::Mixed { allow, ask, deny }
        }
    }

    /// Present policy tones for multi-dot summary indicator (1 dot when uniform, 2-3 when mixed).
    pub fn active_tones(self) -> Vec<Tone> {
        match self {
            Self::Uniform(p) => vec![p.tone()],
            Self::Mixed { allow, ask, deny } => {
                let mut tones = Vec::with_capacity(3);
                if allow > 0 {
                    tones.push(Tone::Success);
                }
                if ask > 0 {
                    tones.push(Tone::Warning);
                }
                if deny > 0 {
                    tones.push(Tone::Neutral);
                }
                tones
            }
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Uniform(p) => p.tone(),
            Self::Mixed { .. } => Tone::Accent,
        }
    }

    /// Detailed summary shown when width allows (e.g. `"1 Allow · 3 Ask"`).
    pub fn detailed_label(self) -> String {
        match self {
            Self::Uniform(p) => p.label().to_owned(),
            Self::Mixed { allow, ask, deny } => {
                let mut parts = Vec::with_capacity(3);
                if allow > 0 {
                    parts.push(format!("{allow} Allow"));
                }
                if ask > 0 {
                    parts.push(format!("{ask} Ask"));
                }
                if deny > 0 {
                    parts.push(format!("{deny} Deny"));
                }
                parts.join(" · ")
            }
        }
    }

    /// Short fallback label for tight mobile widths.
    pub fn compact_label(self) -> &'static str {
        match self {
            Self::Uniform(p) => p.label(),
            Self::Mixed { .. } => "Mixed",
        }
    }
}

/// One 1:1 `lb.*` TypeScript API method entry inside a group.
#[derive(Clone, Copy, Debug)]
pub struct FunctionItem<'a> {
    /// Stable identifier emitted in [`Output::changed_function`].
    pub id: usize,
    /// TypeScript API name, e.g. `"lb.share"` or `"lb.sync"`.
    pub method: &'a str,
    /// Plain-language description of what this function does.
    pub detail: &'a str,
    /// Current policy (`Allow` / `Ask` / `Deny`).
    pub policy: Policy,
}

/// Logical capability group containing 1 or more [`FunctionItem`]s.
///
/// Groups with exactly 1 function render as a direct flat row with an inline
/// 3-way `Allow | Ask | Deny` control (no expand chevron or mixed state).
#[derive(Clone, Copy, Debug)]
pub struct Group<'a> {
    /// Stable identifier emitted in [`Output::changed_group`] / [`Output::toggled_group`].
    pub id: usize,
    pub title: &'a str,
    pub icon: &'static str,
    /// Optional pill badge beside the group title (e.g. `"Admin"`).
    pub badge: Option<(&'a str, Tone)>,
    pub items: &'a [FunctionItem<'a>],
}

/// Declarative properties for [`ToolPermissions`](self).
#[derive(Clone, Copy, Debug)]
pub struct Props<'a> {
    pub groups: &'a [Group<'a>],
    /// Optional security-floor footer line (e.g. private keys never exposed).
    pub security_note: Option<&'a str>,
    /// Viewport bounds used to anchor open group policy popovers.
    pub viewport: Rect,
}

impl<'a> Props<'a> {
    pub const fn new(groups: &'a [Group<'a>], viewport: Rect) -> Self {
        Self {
            groups,
            security_note: Some("Private keys and recovery phrases are never exposed."),
            viewport,
        }
    }

    pub const fn security_note(mut self, note: Option<&'a str>) -> Self {
        self.security_note = note;
        self
    }
}

/// Persistent per-group UI state.
#[derive(Clone, Debug, Default)]
pub struct GroupState {
    pub open: bool,
    pub header_interact: Interact,
    pub bulk_picker: picker::select::State,
    pub child_segs: Vec<segmented::State>,
}

/// Persistent UI state for [`ToolPermissions`](self).
#[derive(Clone, Debug, Default)]
pub struct State {
    pub groups: Vec<GroupState>,
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates state with the specified group indices initially expanded.
    pub fn with_expanded(expanded_indices: &[usize]) -> Self {
        let max_idx = expanded_indices.iter().copied().max().map_or(0, |m| m + 1);
        let mut groups = vec![GroupState::default(); max_idx];
        for &idx in expanded_indices {
            groups[idx].open = true;
        }
        Self { groups }
    }

    pub fn has_open_overlay(&self) -> bool {
        self.groups.iter().any(|g| g.bulk_picker.is_open())
    }

    pub fn close_overlays(&mut self, now: f64) {
        for g in &mut self.groups {
            if g.bulk_picker.is_open() {
                g.bulk_picker.close(now);
            }
        }
    }

    fn ensure_len(&mut self, props: &Props<'_>) {
        if self.groups.len() < props.groups.len() {
            self.groups.resize_with(props.groups.len(), GroupState::default);
        }
        for (gs, group) in self.groups.iter_mut().zip(props.groups.iter()) {
            if gs.child_segs.len() < group.items.len() {
                let start = gs.child_segs.len();
                for it in &group.items[start..] {
                    gs.child_segs.push(segmented::State::settled(it.policy.index()));
                }
            }
        }
    }
}

/// Per-frame output from [`handle_input`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// `(function_id, new_policy)` when a single function's 3-way control changed.
    pub changed_function: Option<(usize, Policy)>,
    /// `(group_id, new_policy)` when a group bulk dropdown snapped all children.
    pub changed_group: Option<(usize, Policy)>,
    /// `(group_id, next_open)` when a multi-function group expanded or collapsed.
    pub toggled_group: Option<(usize, bool)>,
    /// `true` while any group bulk picker popover is open and should occlude below.
    pub occludes_pointer: bool,
    pub effects: FrameEffects,
}

fn bulk_menu_items(summary: GroupSummary) -> [option_list::Item<'static>; 3] {
    let checked = match summary {
        GroupSummary::Uniform(p) => Some(p.bulk_id()),
        GroupSummary::Mixed { .. } => None,
    };
    [
        option_list::Item::Option(
            option_list::OptionRow::new(BULK_ALLOW_ID, "Allow all")
                .checked(checked == Some(BULK_ALLOW_ID)),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(BULK_ASK_ID, "Ask for all")
                .checked(checked == Some(BULK_ASK_ID)),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(BULK_DENY_ID, "Deny all")
                .checked(checked == Some(BULK_DENY_ID)),
        ),
    ]
}

fn build_bulk_select_props<'a>(
    label: &'a str,
    items: &'a [option_list::Item<'a>],
    viewport: Rect,
    _compact_width: bool,
) -> picker::select::Props<'a> {
    let trig = button::Props::ghost(label)
        .compact()
        .trailing_icon(phosphor::CARET_DOWN);
    picker::select::Props::new(trig, items, viewport)
        .menu_width(156.0)
        .prefer(popover::Placement::Below)
        .density(option_list::Density::Compact)
}

/// Measured child function row geometry.
pub struct ChildRowLayout {
    pub rect: Rect,
    pub dot_center: Pos2,
    pub label: ShapedText,
    pub label_pos: Pos2,
    pub seg: segmented::Layout,
    pub stacked: bool,
}

/// Measured group section geometry.
pub struct GroupLayout {
    pub single_item: bool,
    pub header_rect: Rect,
    pub icon_rect: Rect,
    pub chevron_rect: Option<Rect>,
    pub title: ShapedText,
    pub title_pos: Pos2,
    pub badge_layout: Option<badge::Layout>,
    pub summary: GroupSummary,
    /// Label rendered in the group bulk policy trigger (or empty for single-item groups).
    pub bulk_label: String,
    pub bulk_label_shaped: Option<(ShapedText, Pos2)>,
    pub bulk_dot_centers: Vec<(Pos2, Tone)>,
    pub bulk_caret_center: Option<Pos2>,
    pub bulk_select: Option<picker::select::Layout>,
    /// Present for single-item flat groups (renders 3-way segmented directly).
    pub single_seg: Option<segmented::Layout>,
    /// Expanded child rows (non-empty only for open multi-item groups).
    pub children_rect: Option<Rect>,
    pub children: Vec<ChildRowLayout>,
    pub bottom: f32,
}

/// Pure Phase 2 layout output for [`ToolPermissions`](self).
pub struct Layout {
    pub rect: Rect,
    pub compact_width: bool,
    pub groups: Vec<GroupLayout>,
    pub footer_rect: Option<Rect>,
    pub footer_icon_rect: Option<Rect>,
    pub footer_text: Option<(ShapedText, Pos2)>,
}

/// **Phase 1 — Input (`&mut State`)**.
pub fn handle_input(
    state: &mut State,
    props: &Props<'_>,
    prev_layout: Option<&Layout>,
    input: &FrameInput,
) -> Output {
    state.ensure_len(props);
    let mut out = Output::default();
    let Some(lay) = prev_layout else {
        return out;
    };

    // 1. If a group's bulk policy picker is open, give it first crack at input
    //    so its floating overlay occludes rows underneath.
    let open_picker_idx = state.groups.iter().position(|g| g.bulk_picker.is_open());
    if let Some(idx) = open_picker_idx {
        if let (Some(group), Some(glay)) = (props.groups.get(idx), lay.groups.get(idx)) {
            if let Some(sel_lay) = &glay.bulk_select {
                let items = bulk_menu_items(glay.summary);
                let sel_props =
                    build_bulk_select_props(&glay.bulk_label, &items, props.viewport, lay.compact_width);
                let res = picker::select::handle_input(
                    &mut state.groups[idx].bulk_picker,
                    &sel_props,
                    Some(sel_lay),
                    input,
                );
                out.effects.merge(res.effects);
                out.occludes_pointer = state.groups[idx].bulk_picker.is_open() || res.occludes_pointer;
                if let Some(picked_id) = res.selected_id {
                    if let Some(policy) = Policy::from_bulk_id(picked_id) {
                        out.changed_group = Some((group.id, policy));
                    }
                }
                return out;
            }
        }
    }

    // 2. Normal closed-overlay input pass across groups and expanded children.
    for (gi, (group, glay)) in props.groups.iter().zip(lay.groups.iter()).enumerate() {
        let gs = &mut state.groups[gi];

        if glay.single_item {
            if let (Some(item), Some(seg_lay)) = (group.items.first(), &glay.single_seg) {
                let seg_props = segmented::Props::new(&POLICY_LABELS)
                    .selected(item.policy.index())
                    .compact(true);
                let sr = segmented::handle_input(&mut gs.child_segs[0], &seg_props, Some(seg_lay), input);
                out.effects.merge(sr.effects);
                if sr.changed {
                    out.changed_function = Some((item.id, Policy::from_index(sr.selected)));
                }
            }
            continue;
        }

        // Bulk policy select trigger on multi-item header
        let mut trigger_hit = false;
        if let Some(sel_lay) = &glay.bulk_select {
            trigger_hit = input
                .pointer
                .pos
                .is_some_and(|p| sel_lay.trigger.rect.contains(p));
            let items = bulk_menu_items(glay.summary);
            let sel_props =
                build_bulk_select_props(&glay.bulk_label, &items, props.viewport, lay.compact_width);
            let res = picker::select::handle_input(
                &mut gs.bulk_picker,
                &sel_props,
                Some(sel_lay),
                input,
            );
            out.effects.merge(res.effects);
            if gs.bulk_picker.is_open() {
                // Ensure mutual exclusion across group pickers.
                let now = input.time;
                for (other_i, other) in state.groups.iter_mut().enumerate() {
                    if other_i != gi && other.bulk_picker.is_open() {
                        other.bulk_picker.close(now);
                    }
                }
                out.occludes_pointer = true;
                return out;
            }
            if let Some(picked_id) = res.selected_id {
                if let Some(policy) = Policy::from_bulk_id(picked_id) {
                    out.changed_group = Some((group.id, policy));
                }
            }
        }

        // Header body click toggles expand/collapse (excluded when hovering bulk trigger)
        let header_input = if trigger_hit { input.occlude_pointer() } else { input.clone() };
        let hr = state.groups[gi]
            .header_interact
            .handle_input(Some(glay.header_rect), true, false, &header_input);
        out.effects.merge(hr.effects);
        if hr.clicked {
            state.groups[gi].open = !state.groups[gi].open;
            out.toggled_group = Some((group.id, state.groups[gi].open));
            out.effects.request_repaint();
        }

        // Expanded child rows
        if state.groups[gi].open {
            for (ci, (item, clay)) in group.items.iter().zip(glay.children.iter()).enumerate() {
                let seg_props = segmented::Props::new(&POLICY_LABELS)
                    .selected(item.policy.index())
                    .compact(true);
                let sr = segmented::handle_input(
                    &mut state.groups[gi].child_segs[ci],
                    &seg_props,
                    Some(&clay.seg),
                    input,
                );
                out.effects.merge(sr.effects);
                if sr.changed {
                    out.changed_function = Some((item.id, Policy::from_index(sr.selected)));
                }
            }
        }
    }

    out
}

/// **Phase 2 — Measure & Layout (`&State`, pure)**.
pub fn layout(
    state: &State,
    props: &Props<'_>,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> Layout {
    let width = width.max(260.0);
    let compact_width = width < COMPACT_BREAKPOINT;
    let pad_x = if compact_width { Space::S12.pts() } else { Space::S16.pts() };
    let pad_y = Space::S8.pts();
    let inner_left = origin.x + pad_x;
    let inner_right = origin.x + width - pad_x;
    let inner_w = (inner_right - inner_left).max(160.0);

    // Measure natural width of the 3-way compact segmented control once.
    let sample_seg_props = segmented::Props::new(&POLICY_LABELS).compact(true);
    let natural_seg_w = segmented::measure(&sample_seg_props, m).rect.width();
    let seg_h = segmented::HEIGHT_COMPACT;

    let mut y = origin.y;
    let mut group_layouts = Vec::with_capacity(props.groups.len());

    for (gi, group) in props.groups.iter().enumerate() {
        let gs = state.groups.get(gi);
        let is_open = gs.is_some_and(|g| g.open);
        let summary = GroupSummary::from_items(group.items);
        let single_item = group.items.len() == 1;

        if single_item {
            let item = group.items[0];
            let stacked = compact_width || (inner_w - natural_seg_w - Space::S12.pts()) < 150.0;
            let icon_s = 15.0;
            let text_left = inner_left + icon_s + Space::S8.pts();
            let text_max_w = if stacked {
                (inner_right - text_left).max(100.0)
            } else {
                (inner_right - natural_seg_w - Space::S12.pts() - text_left).max(100.0)
            };

            let title = shape_role(m, TextRole::Body, Some(Weight::Strong), item.detail, text_max_w, 1);

            let seg_props = segmented::Props::new(&POLICY_LABELS)
                .selected(item.policy.index())
                .compact(true);
            let (title_pos, icon_rect, single_seg, row_bottom) = if stacked {
                let top_y = y + pad_y;
                let title_pos = pos2(text_left, top_y);
                let icon_rect = Rect::from_center_size(
                    pos2(inner_left + icon_s * 0.5, title_pos.y + title.height() * 0.5),
                    vec2(icon_s, icon_s),
                );
                let seg_top = title_pos.y + title.height() + Space::S8.pts();
                let seg_rect = Rect::from_min_size(pos2(inner_left, seg_top), vec2(inner_w, seg_h));
                let seg_lay = segmented::layout_in(&seg_props, seg_rect, m);
                (title_pos, icon_rect, Some(seg_lay), seg_rect.bottom() + pad_y)
            } else {
                let row_h = title.height().max(seg_h).max(32.0);
                let mid_y = y + pad_y + row_h * 0.5;
                let title_pos = pos2(text_left, title.metrics.box_top_for_optical_center(mid_y));
                let icon_rect = Rect::from_center_size(
                    pos2(inner_left + icon_s * 0.5, mid_y),
                    vec2(icon_s, icon_s),
                );
                let seg_y = mid_y - seg_h * 0.5;
                let seg_lay = segmented::layout(&seg_props, pos2(inner_right - natural_seg_w, seg_y), m);
                (title_pos, icon_rect, Some(seg_lay), y + pad_y + row_h + pad_y)
            };

            let header_rect = Rect::from_min_max(pos2(origin.x, y), pos2(origin.x + width, row_bottom));
            group_layouts.push(GroupLayout {
                single_item: true,
                header_rect,
                icon_rect,
                chevron_rect: None,
                title,
                title_pos,
                badge_layout: None,
                summary,
                bulk_label: String::new(),
                bulk_label_shaped: None,
                bulk_dot_centers: Vec::new(),
                bulk_caret_center: None,
                bulk_select: None,
                single_seg,
                children_rect: None,
                children: Vec::new(),
                bottom: row_bottom,
            });
            y = row_bottom;
            continue;
        }

        // Multi-item collapsible group header (single line)
        let chevron_s = 12.0;
        let icon_s = 15.0;
        let dot_r = 2.75;
        let dot_gap = 3.0;
        let tones = summary.active_tones();
        let dot_count = tones.len() as f32;
        let dots_w = if dot_count > 0.0 {
            dot_count * dot_r * 2.0 + (dot_count - 1.0) * dot_gap
        } else {
            0.0
        };
        let pill_pad_l = Space::S8.pts();
        let pill_pad_r = 6.0;
        let dot_label_gap = 6.0;
        let label_caret_gap = 4.0;
        let caret_w = 12.0;
        let trig_h = 26.0;

        // Pick detailed summary ("1 Allow · 3 Ask") if it fits comfortably; fall back to "Mixed".
        let detailed = summary.detailed_label();
        let detailed_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), &detailed, 200.0, 1);
        let detailed_trig_w = (pill_pad_l
            + dots_w
            + dot_label_gap
            + detailed_sh.width()
            + label_caret_gap
            + caret_w
            + pill_pad_r)
            .ceil();
        let max_trigger_w = (inner_w * 0.48).max(96.0);
        let (bulk_label, bulk_sh) = if detailed_trig_w <= max_trigger_w {
            (detailed, detailed_sh)
        } else {
            let short = summary.compact_label().to_owned();
            let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), &short, 120.0, 1);
            (short, sh)
        };
        let trig_w = (pill_pad_l
            + dots_w
            + dot_label_gap
            + bulk_sh.width()
            + label_caret_gap
            + caret_w
            + pill_pad_r)
            .ceil();

        let text_left = inner_left + chevron_s + Space::S4.pts() + icon_s + Space::S8.pts();
        let right_reserve = trig_w + Space::S8.pts();
        let text_max_w = (inner_right - right_reserve - text_left).max(96.0);

        let badge_measured = group.badge.map(|(txt, tone)| {
            let bp = badge::Props::new(txt, tone);
            badge::measure(&bp, m)
        });
        let badge_reserve = badge_measured
            .as_ref()
            .map_or(0.0, |bm| bm.rect.width() + Space::S8.pts());
        let title = shape_role(
            m,
            TextRole::Body,
            Some(Weight::Strong),
            group.title,
            (text_max_w - badge_reserve).max(60.0),
            1,
        );

        let header_h = title.height().max(trig_h).max(32.0) + pad_y * 2.0;
        let header_bottom = y + header_h;
        let header_rect = Rect::from_min_max(pos2(origin.x, y), pos2(origin.x + width, header_bottom));

        let mid_y = header_rect.center().y;
        let title_pos = pos2(text_left, title.metrics.box_top_for_optical_center(mid_y));
        let chevron_rect = Some(Rect::from_center_size(
            pos2(inner_left + chevron_s * 0.5, mid_y),
            vec2(chevron_s, chevron_s),
        ));
        let icon_rect = Rect::from_center_size(
            pos2(inner_left + chevron_s + Space::S4.pts() + icon_s * 0.5, mid_y),
            vec2(icon_s, icon_s),
        );
        let badge_layout = badge_measured.map(|bm| {
            let bx = title_pos.x + title.width() + Space::S8.pts();
            let by = mid_y - bm.rect.height() * 0.5;
            bm.at(pos2(bx, by))
        });

        let trig_rect = Rect::from_min_size(
            pos2(inner_right - trig_w, mid_y - trig_h * 0.5),
            vec2(trig_w, trig_h),
        );
        let bulk_items = bulk_menu_items(summary);
        let bulk_props =
            build_bulk_select_props(&bulk_label, &bulk_items, props.viewport, compact_width);
        let default_picker = picker::select::State::default();
        let picker_state = gs.map_or(&default_picker, |g| &g.bulk_picker);
        let bulk_select = Some(picker::select::layout_in(picker_state, &bulk_props, trig_rect, m));

        // Position dots, label, and caret cleanly INSIDE the trigger pill!
        let mut bx = trig_rect.left() + pill_pad_l;
        let mut bulk_dot_centers = Vec::with_capacity(tones.len());
        for (i, tone) in tones.into_iter().enumerate() {
            if i > 0 {
                bx += dot_gap;
            }
            bulk_dot_centers.push((pos2(bx + dot_r, mid_y), tone));
            bx += dot_r * 2.0;
        }
        bx += dot_label_gap;
        let bulk_label_pos = pos2(bx, bulk_sh.metrics.box_top_for_optical_center(mid_y));
        bx += bulk_sh.width() + label_caret_gap;
        let bulk_caret_center = Some(pos2(bx + caret_w * 0.5, mid_y));

        // Layout expanded child rows (single-line plain description, no lb.* method name)
        let mut children = Vec::new();
        let mut children_rect = None;
        let mut group_bottom = header_bottom;

        if is_open {
            let child_pad_x = pad_x;
            let child_indent = if compact_width { 0.0 } else { Space::S12.pts() };
            let c_left = origin.x + child_pad_x + child_indent;
            let c_right = inner_right;
            let c_w = (c_right - c_left).max(160.0);
            let stacked = compact_width || (c_w - natural_seg_w - Space::S12.pts()) < 160.0;

            let children_top = header_bottom;
            let mut cy = children_top + Space::S4.pts();

            for item in group.items {
                let row_pad_y = Space::S8.pts();
                let row_top = cy;
                let dot_r = 3.0;
                let label_left = c_left + dot_r * 2.0 + Space::S8.pts();
                let text_w = if stacked {
                    (c_right - label_left).max(100.0)
                } else {
                    (c_right - natural_seg_w - Space::S12.pts() - label_left).max(100.0)
                };

                let label = shape_role(m, TextRole::Body, Some(Weight::Regular), item.detail, text_w, 1);

                let seg_props = segmented::Props::new(&POLICY_LABELS)
                    .selected(item.policy.index())
                    .compact(true);
                let (label_pos, dot_center, seg, row_bottom) = if stacked {
                    let label_pos = pos2(label_left, row_top + row_pad_y);
                    let dot_center = pos2(c_left + dot_r, label_pos.y + label.height() * 0.5);
                    let seg_top = label_pos.y + label.height() + Space::S8.pts();
                    let seg_rect = Rect::from_min_size(pos2(c_left, seg_top), vec2(c_w, seg_h));
                    (
                        label_pos,
                        dot_center,
                        segmented::layout_in(&seg_props, seg_rect, m),
                        seg_rect.bottom() + row_pad_y,
                    )
                } else {
                    let content_h = label.height().max(seg_h);
                    let mid = row_top + row_pad_y + content_h * 0.5;
                    let label_pos = pos2(label_left, label.metrics.box_top_for_optical_center(mid));
                    let dot_center = pos2(c_left + dot_r, mid);
                    let seg_lay =
                        segmented::layout(&seg_props, pos2(c_right - natural_seg_w, mid - seg_h * 0.5), m);
                    (label_pos, dot_center, seg_lay, row_top + row_pad_y + content_h + row_pad_y)
                };

                children.push(ChildRowLayout {
                    rect: Rect::from_min_max(pos2(origin.x, row_top), pos2(origin.x + width, row_bottom)),
                    dot_center,
                    label,
                    label_pos,
                    seg,
                    stacked,
                });
                cy = row_bottom;
            }

            let children_bottom = cy + Space::S4.pts();
            children_rect = Some(Rect::from_min_max(
                pos2(origin.x, children_top),
                pos2(origin.x + width, children_bottom),
            ));
            group_bottom = children_bottom;
        }

        group_layouts.push(GroupLayout {
            single_item: false,
            header_rect,
            icon_rect,
            chevron_rect,
            title,
            title_pos,
            badge_layout,
            summary,
            bulk_label,
            bulk_label_shaped: Some((bulk_sh, bulk_label_pos)),
            bulk_dot_centers,
            bulk_caret_center,
            bulk_select,
            single_seg: None,
            children_rect,
            children,
            bottom: group_bottom,
        });
        y = group_bottom;
    }

    // Optional hard security floor footer
    let (footer_rect, footer_icon_rect, footer_text) = if let Some(note) = props.security_note {
        let f_pad_y = Space::S8.pts();
        let icon_s = 13.0;
        let text_left = inner_left + icon_s + Space::S8.pts();
        let text_w = (inner_right - text_left).max(100.0);
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), note, text_w, 2);
        let text_pos = pos2(text_left, y + f_pad_y);
        let bottom = text_pos.y + sh.height() + f_pad_y;
        let f_rect = Rect::from_min_max(pos2(origin.x, y), pos2(origin.x + width, bottom));
        let i_rect = Rect::from_center_size(
            pos2(inner_left + icon_s * 0.5, text_pos.y + sh.height() * 0.5),
            vec2(icon_s, icon_s),
        );
        y = bottom;
        (Some(f_rect), Some(i_rect), Some((sh, text_pos)))
    } else {
        (None, None, None)
    };

    Layout {
        rect: Rect::from_min_max(origin, pos2(origin.x + width, y)),
        compact_width,
        groups: group_layouts,
        footer_rect,
        footer_icon_rect,
        footer_text,
    }
}

/// **Phase 3a — Paint main body (`&State`, `&Layout`, pure)**.
pub fn paint_body(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let radius = Radii::SURFACE;
    let r_u8 = radius.round() as u8;
    let hc = cs.contrast == Contrast::High;

    // Borderless elevated card with Contact shadow in Standard mode; automatic 1pt border in High Contrast.
    paint_card(p, layout.rect, radius, SurfaceGround::Elevated.fill(cs), cs);

    let divider_pad = if layout.compact_width { Space::S12.pts() } else { Space::S16.pts() };
    let last_group_idx = props.groups.len().saturating_sub(1);

    for (gi, (group, glay)) in props.groups.iter().zip(layout.groups.iter()).enumerate() {
        let gs = state.groups.get(gi);
        let is_open = gs.is_some_and(|g| g.open);

        if gi > 0 {
            let y = glay.header_rect.top();
            p.line_segment(
                [pos2(layout.rect.left() + divider_pad, y), pos2(layout.rect.right() - divider_pad, y)],
                hairline(cs),
            );
        }

        // Smooth hover/press wash clipped cleanly to the card's top/bottom rounded corners.
        if !glay.single_item {
            if let Some(gs) = gs {
                let hover_e = p.sample(gs.header_interact.hover_channel());
                let press_e = p.sample(gs.header_interact.press_channel());
                if hover_e > 0.005 || press_e > 0.005 {
                    let base = lerp_color(egui::Color32::TRANSPARENT, cs.neutral.fill_hover, hover_e);
                    let fill = lerp_color(base, cs.neutral.fill_active, press_e);
                    let top_r = if gi == 0 { r_u8 } else { 0 };
                    let bot_r = if gi == last_group_idx && !is_open && layout.footer_rect.is_none() {
                        r_u8
                    } else {
                        0
                    };
                    let cr = CornerRadius { nw: top_r, ne: top_r, sw: bot_r, se: bot_r };
                    p.rect_filled(glay.header_rect, cr, fill);
                }
            }
        }

        // Chevron (multi-item groups only)
        if let Some(ch_r) = glay.chevron_rect {
            let glyph = if is_open { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
            paint_icon_centered(
                p,
                ch_r.center(),
                glyph,
                11.0,
                IconVariant::Regular,
                Ink::Tertiary.resolve(cs),
            );
        }

        // Group icon
        let icon_ink = if glay.single_item && group.items[0].policy == Policy::Ask {
            cs.warning().ink
        } else {
            Ink::Secondary.resolve(cs)
        };
        paint_icon_centered(p, glay.icon_rect.center(), group.icon, 15.0, IconVariant::Regular, icon_ink);

        // Title + optional badge
        glay.title.paint_at(p, glay.title_pos, Ink::Primary.resolve(cs));
        if let (Some((b_txt, b_tone)), Some(bl)) = (group.badge, &glay.badge_layout) {
            let bp = badge::Props::new(b_txt, b_tone);
            badge::paint(&bp, bl, cs, p);
        }

        if glay.single_item {
            if let (Some(seg_lay), Some(gs)) = (&glay.single_seg, gs) {
                let seg_props = segmented::Props::new(&POLICY_LABELS)
                    .selected(group.items[0].policy.index())
                    .compact(true);
                if let Some(seg_state) = gs.child_segs.first() {
                    segmented::paint(seg_state, &seg_props, seg_lay, cs, p);
                }
            }
            continue;
        }

        // Unified group bulk policy pill with active policy dot(s) INSIDE the label pill.
        if let Some(sel_lay) = &glay.bulk_select {
            let trig_rect = sel_lay.trigger.rect;
            let trig_r = Radii::pill(trig_rect.height());
            let (hover_e, press_e, is_picker_open) = match gs {
                Some(g) => (
                    p.sample(g.bulk_picker.trigger.interact.hover_channel()),
                    p.sample(g.bulk_picker.trigger.interact.press_channel()),
                    g.bulk_picker.is_open(),
                ),
                None => (0.0, 0.0, false),
            };
            let rest_fill = cs.neutral.subtle;
            let hov_fill = cs.neutral.fill_hover;
            let fill = if is_picker_open {
                cs.neutral.fill_active
            } else {
                lerp_color(lerp_color(rest_fill, hov_fill, hover_e), cs.neutral.fill_active, press_e)
            };
            p.rect_filled(trig_rect, trig_r, fill);
            if hc {
                let bdr = if is_picker_open || hover_e > 0.2 {
                    cs.neutral.border_strong
                } else {
                    cs.neutral.border
                };
                p.rect_stroke(trig_rect, trig_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
            }

            for &(center, tone) in &glay.bulk_dot_centers {
                paint_status_dot(p, center, 2.75, tone, cs);
            }
            let eng = if is_picker_open { 1.0 } else { hover_e.max(press_e) };
            let label_ink = lerp_color(cs.neutral.text_secondary, cs.neutral.text_primary, eng);
            if let Some((sh, pos)) = &glay.bulk_label_shaped {
                sh.paint_at(p, *pos, label_ink);
            }
            if let Some(caret_c) = glay.bulk_caret_center {
                let caret_ink = lerp_color(cs.neutral.text_muted, cs.neutral.text_primary, eng);
                paint_icon_centered(
                    p,
                    caret_c,
                    phosphor::CARET_DOWN,
                    12.0,
                    IconVariant::Regular,
                    caret_ink,
                );
            }
        }

        // Expanded child rows on the same elevated card surface (so segmented tracks stay crisp!)
        if let Some(ch_rect) = glay.children_rect {
            let rail_inset = if layout.compact_width { divider_pad } else { divider_pad + 6.0 };
            p.line_segment(
                [pos2(layout.rect.left() + rail_inset, ch_rect.top()), pos2(layout.rect.right() - divider_pad, ch_rect.top())],
                hairline(cs),
            );

            // Subtle vertical guide rail on desktop widths
            if !layout.compact_width {
                let rail_x = layout.rect.left() + divider_pad + 6.0;
                p.line_segment(
                    [pos2(rail_x, ch_rect.top() + Space::S8.pts()), pos2(rail_x, ch_rect.bottom() - Space::S8.pts())],
                    Stroke::new(1.5, cs.neutral.border_subtle),
                );
            }

            for (ci, (item, clay)) in group.items.iter().zip(glay.children.iter()).enumerate() {
                if ci > 0 {
                    let dy = clay.rect.top();
                    let inset = if layout.compact_width {
                        divider_pad
                    } else {
                        divider_pad + Space::S12.pts()
                    };
                    p.line_segment(
                        [pos2(layout.rect.left() + inset, dy), pos2(layout.rect.right() - divider_pad, dy)],
                        hairline(cs),
                    );
                }

                paint_status_dot(p, clay.dot_center, 3.0, item.policy.tone(), cs);
                let label_ink = if item.policy == Policy::Deny {
                    Ink::Tertiary.resolve(cs)
                } else {
                    Ink::Primary.resolve(cs)
                };
                clay.label.paint_at(p, clay.label_pos, label_ink);

                if let Some(seg_state) = gs.and_then(|g| g.child_segs.get(ci)) {
                    let seg_props = segmented::Props::new(&POLICY_LABELS)
                        .selected(item.policy.index())
                        .compact(true);
                    segmented::paint(seg_state, &seg_props, &clay.seg, cs, p);
                }
            }
        }
    }

    // Security floor footer
    if let (Some(f_rect), Some(i_rect), Some((sh, pos))) =
        (layout.footer_rect, layout.footer_icon_rect, &layout.footer_text)
    {
        p.line_segment(
            [pos2(f_rect.left() + divider_pad, f_rect.top()), pos2(f_rect.right() - divider_pad, f_rect.top())],
            hairline(cs),
        );
        paint_icon_centered(
            p,
            i_rect.center(),
            phosphor::LOCK_SIMPLE,
            13.0,
            IconVariant::Regular,
            Ink::Tertiary.resolve(cs),
        );
        sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
    }

    // Re-stroke High Contrast outline on top so header hover washes never obscure it.
    if hc {
        p.rect_stroke(layout.rect, radius, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
    }
}

/// **Phase 3b — Paint floating group policy popovers above any scroll clip**.
pub fn paint_overlays(
    state: &State,
    props: &Props<'_>,
    layout: &Layout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    for (gi, glay) in layout.groups.iter().enumerate() {
        let Some(gs) = state.groups.get(gi) else { continue };
        if !gs.bulk_picker.is_visible(p.time) {
            continue;
        }
        if let Some(sel_lay) = &glay.bulk_select {
            let items = bulk_menu_items(glay.summary);
            let sel_props = build_bulk_select_props(
                &glay.bulk_label,
                &items,
                props.viewport,
                layout.compact_width,
            );
            picker::select::paint_overlay(&gs.bulk_picker, &sel_props, sel_lay, cs, p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::{Contrast, ThemeSeed};
    use egui::{LayerId, Order};
    use workspace_rs::theme::palette_v2::Mode;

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
    fn group_summary_tracks_uniform_and_mixed_states() {
        let all_allow = [
            FunctionItem { id: 1, method: "lb.list", detail: "List", policy: Policy::Allow },
            FunctionItem { id: 2, method: "lb.read", detail: "Read", policy: Policy::Allow },
        ];
        assert_eq!(GroupSummary::from_items(&all_allow), GroupSummary::Uniform(Policy::Allow));
        assert_eq!(GroupSummary::from_items(&all_allow).detailed_label(), "Allow");

        let mixed = [
            FunctionItem { id: 1, method: "lb.pendingShares", detail: "List", policy: Policy::Allow },
            FunctionItem { id: 2, method: "lb.share", detail: "Share", policy: Policy::Ask },
            FunctionItem { id: 3, method: "lb.unshare", detail: "Unshare", policy: Policy::Ask },
        ];
        assert_eq!(
            GroupSummary::from_items(&mixed),
            GroupSummary::Mixed { allow: 1, ask: 2, deny: 0 }
        );
        assert_eq!(GroupSummary::from_items(&mixed).detailed_label(), "1 Allow · 2 Ask");
        assert_eq!(GroupSummary::from_items(&mixed).compact_label(), "Mixed");
    }

    #[test]
    fn renders_cleanly_at_mobile_390_and_desktop_560_across_themes() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let vp = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 800.0));

        let sharing = [
            FunctionItem { id: 1, method: "lb.pendingShares", detail: "List incoming shares", policy: Policy::Allow },
            FunctionItem { id: 2, method: "lb.share", detail: "Share a note or folder", policy: Policy::Ask },
            FunctionItem { id: 3, method: "lb.unshare", detail: "Revoke collaborator access", policy: Policy::Ask },
        ];
        let del = [FunctionItem {
            id: 4,
            method: "lb.delete",
            detail: "Delete a note or empty folder",
            policy: Policy::Ask,
        }];
        let groups = [
            Group {
                id: 1,
                title: "Delete",
                icon: phosphor::TRASH,
                badge: None,
                items: &del,
            },
            Group {
                id: 2,
                title: "Sharing",
                icon: phosphor::CHATS,
                badge: None,
                items: &sharing,
            },
        ];
        let props = Props::new(&groups, vp);
        let state = State::with_expanded(&[1]);

        for width in [366.0_f32, 540.0] {
            let lay = layout(&state, &props, pos2(16.0, 16.0), width, &m);
            assert!(lay.groups[0].single_item);
            assert!(!lay.groups[1].single_item);
            assert_eq!(lay.groups[1].children.len(), 3);
            assert_eq!(lay.compact_width, width < COMPACT_BREAKPOINT);
            assert!(lay.rect.width() <= width + 0.5);

            for (mode, contrast) in [
                (Mode::Dark, Contrast::Standard),
                (Mode::Light, Contrast::Standard),
                (Mode::Dark, Contrast::High),
            ] {
                let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                let painter = ctx.layer_painter(LayerId::new(Order::Middle, egui::Id::unique("tp_test")));
                let mut p = PaintCtx::new(painter, 1.0);
                paint_body(&state, &props, &lay, &cs, &mut p);
                paint_overlays(&state, &props, &lay, &cs, &mut p);
            }
        }
    }
}
