//! Side-by-side Component Index (Pokédex-style inspector).
//!
//! Opens beside the spatial dependency map whenever a component is selected.
//! Deliberately quiet and editorial: clean Pokédex entry header, inline
//! Dota-Shop `From` / `Into` recipe pills (hovering highlights the
//! corresponding node on the map), live interactive specimen, and concise
//! design notes.

use std::collections::VecDeque;

use egui::{CursorIcon, Key, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use lb_ui::phosphor;

use lb_ui::compositions::{
    composer,
    thread::{
        approval_deck, assistant_reply,
        machine::{
            Action as ThreadAction, ApprovalDecision, ApprovalSummary, Effect as ThreadEffect,
            FoldOrigin, FoldState, ScrollMode, ThreadCommand, ThreadMachine, TurnKey,
            TurnLifecycle, TurnOutcome, TurnSummary,
        },
        message_bubble, status_banner, turn_minimap, work_trace,
    },
    tool_activity, tool_permissions,
};
use lb_ui::containers::{
    disclosure,
    overlay::{dialog, option_list, popover, tooltip},
    picker, scroll, sticky_viewport,
};
use lb_ui::controls::{
    callout::{self, empty_state, property_sheet, toast},
    text_input,
    value::{chip, keycap, segmented, slider, switch},
};
use lb_ui::core::{
    ActionCatalog, ActionId, AnimChannel, FocusAxis, FocusSlot, FocusStep, FrameEffects,
    FrameInput, Insets, KeyChord, MeasureCtx, MotionToken, PaintCtx, Presence, PresenceStyle,
    ScopeId, Size as BoxSize, Slot, arrow_direction, col_place, is_activate_key, pad, row_place,
    tab_direction,
};
use lb_ui::primitives::{
    Interact, badge,
    button::{self, Variant},
    checkbox::{self, CheckState},
    status::{self, paint_progress_bar, paint_spinner, paint_status_dot},
};
use lb_ui::registry::{
    CATALOG, ComponentId, ComponentStatus, reduced_builds_into, reduced_built_from,
};
use lb_ui::tokens::{
    ColorSystem, FileIcon, FileIconTone, Hue, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole, Weight, hairline, lerp_color, paint_card,
    paint_file_icon, paint_focus_halo, paint_icon_centered, shape_role,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoPane {
    FileTree,
    Editor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoTreeItem {
    Roadmap,
    Ideas,
}

impl DemoTreeItem {
    const ALL: [Self; 2] = [Self::Roadmap, Self::Ideas];

    const fn label(self) -> &'static str {
        match self {
            Self::Roadmap => "roadmap.md",
            Self::Ideas => "ideas.md",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoEditorItem {
    Bold,
    Copy,
}

impl DemoEditorItem {
    const ALL: [Self; 2] = [Self::Bold, Self::Copy];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoModalItem {
    Cancel,
    Confirm,
}

impl DemoModalItem {
    const ALL: [Self; 2] = [Self::Cancel, Self::Confirm];
}

const S_DEMO_APP: ScopeId = ScopeId("demo.workspace");
const S_DEMO_TREE: ScopeId = ScopeId("demo.file_tree");
const S_DEMO_EDITOR: ScopeId = ScopeId("demo.editor");
const S_DEMO_MODAL: ScopeId = ScopeId("demo.modal");

const A_DEMO_MODAL_OPEN: ActionId = ActionId("demo.modal.open");
const A_DEMO_DUP_FILE: ActionId = ActionId("demo.file.duplicate");
const A_DEMO_RENAME: ActionId = ActionId("demo.file.rename");
const A_DEMO_DUP_LINE: ActionId = ActionId("demo.editor.duplicate_line");
const A_DEMO_COPY_MD: ActionId = ActionId("demo.editor.copy_md");
const A_DEMO_MODAL_CONFIRM: ActionId = ActionId("demo.modal.confirm");
const A_DEMO_MODAL_CANCEL: ActionId = ActionId("demo.modal.cancel");

pub struct FocusDemoState {
    pub pane_focus: FocusSlot<DemoPane>,
    pub tree_focus: FocusSlot<DemoTreeItem>,
    pub editor_focus: FocusSlot<DemoEditorItem>,
    pub modal_open: bool,
    pub modal_focus: FocusSlot<DemoModalItem>,
    pub tree_btns: [button::State; 2],
    pub editor_btns: [button::State; 2],
    pub modal_trigger: button::State,
    pub modal_btns: [button::State; 2],
    pub palette_rows: [Interact; 4],
    pub last_dispatch: String,
}

impl Default for FocusDemoState {
    fn default() -> Self {
        Self {
            pane_focus: FocusSlot::with(DemoPane::FileTree),
            tree_focus: FocusSlot::with(DemoTreeItem::Roadmap),
            editor_focus: FocusSlot::with(DemoEditorItem::Bold),
            modal_open: false,
            modal_focus: FocusSlot::with(DemoModalItem::Confirm),
            tree_btns: [button::State::new(); 2],
            editor_btns: [button::State::new(); 2],
            modal_trigger: button::State::new(),
            modal_btns: [button::State::new(); 2],
            palette_rows: [Interact::new(); 4],
            last_dispatch: "Tab panes · ↑↓ tree · ⌘D context · ⇧⌘M modal".to_owned(),
        }
    }
}

impl FocusDemoState {
    pub fn active_file_name(&self) -> &'static str {
        self.tree_focus.current().unwrap_or(DemoTreeItem::Roadmap).label()
    }

    pub fn build_catalog(&self) -> ActionCatalog {
        let mut cat = ActionCatalog::new();
        cat.scope(S_DEMO_APP, "Workspace").action(
            A_DEMO_MODAL_OPEN,
            "Open Modal",
            Some(KeyChord::cmd_shift(Key::M)),
        );
        match self.pane_focus.current().unwrap_or(DemoPane::FileTree) {
            DemoPane::FileTree => {
                cat.scope(S_DEMO_TREE, "File Tree")
                    .subject(self.active_file_name())
                    .action(A_DEMO_DUP_FILE, "Duplicate File", Some(KeyChord::cmd(Key::D)))
                    .action(A_DEMO_RENAME, "Rename File", Some(KeyChord::key(Key::F2)));
            }
            DemoPane::Editor => {
                cat.scope(S_DEMO_EDITOR, "Editor")
                    .subject(self.active_file_name())
                    .action(A_DEMO_DUP_LINE, "Duplicate Line", Some(KeyChord::cmd(Key::D)))
                    .action(A_DEMO_COPY_MD, "Copy Markdown", Some(KeyChord::cmd_shift(Key::C)));
            }
        }
        if self.modal_open {
            cat.modal_scope(S_DEMO_MODAL, "Confirm Delete")
                .subject(self.active_file_name())
                .action(A_DEMO_MODAL_CONFIRM, "Delete File", Some(KeyChord::key(Key::Enter)))
                .action(A_DEMO_MODAL_CANCEL, "Cancel", Some(KeyChord::key(Key::Escape)));
        }
        cat
    }

    pub fn dispatch(&mut self, action: ActionId) -> String {
        let file = self.active_file_name();
        let msg = match action {
            A_DEMO_MODAL_OPEN => {
                self.modal_open = true;
                self.modal_focus.focus(DemoModalItem::Confirm);
                "Modal opened (Tab trapped, background occluded)".to_owned()
            }
            A_DEMO_DUP_FILE => format!("File Tree → Duplicate File ({file})"),
            A_DEMO_RENAME => format!("File Tree → Rename ({file})"),
            A_DEMO_DUP_LINE => format!("Editor → Duplicate Line in {file}"),
            A_DEMO_COPY_MD => format!("Editor → Copy Markdown ({file})"),
            A_DEMO_MODAL_CONFIRM => {
                self.modal_open = false;
                format!("Modal → Deleted {file} (focus restored)")
            }
            A_DEMO_MODAL_CANCEL => {
                self.modal_open = false;
                "Modal → Cancelled (focus restored)".to_owned()
            }
            other => format!("Action {}", other.0),
        };
        self.last_dispatch = msg.clone();
        msg
    }
}

pub struct TextInputDemoState {
    pub title: text_input::State,
    pub search: text_input::State,
    pub error_field: text_input::State,
    pub disabled: text_input::State,
    pub last_event: String,
}

impl Default for TextInputDemoState {
    fn default() -> Self {
        Self {
            title: text_input::State::with_text("Q4 Architecture"),
            search: text_input::State::new(),
            error_field: text_input::State::with_text("notes/draft"),
            disabled: text_input::State::with_text("Read-only shared note"),
            last_event: "Click any field to type · Enter submits · Esc blurs".to_owned(),
        }
    }
}

pub struct ControlsDemoState {
    pub sw_sync: switch::State,
    pub sync_on: bool,
    pub sw_compact: switch::State,
    pub compact_on: bool,
    pub sw_disabled: switch::State,
    pub seg_state: segmented::State,
    pub seg_idx: usize,
    pub sl_state: slider::State,
    pub sl_effort: usize,
    pub sl_ultrafast: bool,
    pub chip_states: [chip::State; 5],
    pub chip_selected: [bool; 2],
    pub chip_dismissed: [bool; 3],
    pub chip_reset_btn: button::State,
    pub kc_static: [keycap::State; 3],
    pub kc_rebind: keycap::State,
    pub kc_capturing: bool,
    pub kc_label: String,
    pub last_event: String,
}

impl Default for ControlsDemoState {
    fn default() -> Self {
        Self {
            sw_sync: switch::State::settled(true),
            sync_on: true,
            sw_compact: switch::State::settled(false),
            compact_on: false,
            sw_disabled: switch::State::settled(true),
            seg_state: segmented::State::settled(0),
            seg_idx: 0,
            sl_state: slider::State::settled(1),
            sl_effort: 1,
            sl_ultrafast: false,
            chip_states: [chip::State::new(); 5],
            chip_selected: [true, false],
            chip_dismissed: [false; 3],
            chip_reset_btn: button::State::new(),
            kc_static: [keycap::State::new(); 3],
            kc_rebind: keycap::State::new(),
            kc_capturing: false,
            kc_label: "⌘J".to_owned(),
            last_event: "Drag slider · toggle Ultrafast · click keycap".to_owned(),
        }
    }
}

pub struct CalloutDemoState {
    pub co_tip: callout::State,
    pub co_warn: callout::State,
    pub co_danger: callout::State,
    pub empty: empty_state::State,
    pub toast_trigger: button::State,
    pub toast: toast::State,
    pub sheet: property_sheet::State,
    pub last_event: String,
}

impl Default for CalloutDemoState {
    fn default() -> Self {
        Self {
            co_tip: callout::State::new(),
            co_warn: callout::State::new(),
            co_danger: callout::State::new(),
            empty: empty_state::State::new(),
            toast_trigger: button::State::new(),
            toast: toast::State::open(),
            sheet: property_sheet::State::new(),
            last_event: "Click Undo on toast or copyable rows in PropertySheet".to_owned(),
        }
    }
}

pub struct ScrollDemoState {
    pub scroll: scroll::State,
    pub btn_jump_18: button::State,
    pub btn_top: button::State,
    pub highlighted_item: Option<usize>,
}

impl Default for ScrollDemoState {
    fn default() -> Self {
        Self {
            scroll: scroll::State::new(),
            btn_jump_18: button::State::new(),
            btn_top: button::State::new(),
            highlighted_item: Some(17),
        }
    }
}

pub struct StickyViewportDemoState {
    pub viewport: sticky_viewport::State,
    pub messages: Vec<String>,
    pub btn_append: button::State,
    pub btn_reveal: button::State,
    pub last_event: String,
}

impl Default for StickyViewportDemoState {
    fn default() -> Self {
        let messages = (1..=12)
            .map(|i| format!("Turn {i:02} · Streamed transcript line settled cleanly"))
            .collect();
        Self {
            viewport: sticky_viewport::State::new(),
            messages,
            btn_append: button::State::new(),
            btn_reveal: button::State::new(),
            last_event: "Pinned to bottom · wheel up past 60pt detent or click Append".to_owned(),
        }
    }
}

pub struct MessageBubbleDemoState {
    pub b1: message_bubble::State,
    pub b2: message_bubble::State,
    pub touch_sw: switch::State,
    pub touch_reveal: bool,
    pub last_event: String,
}

impl Default for MessageBubbleDemoState {
    fn default() -> Self {
        Self {
            b1: message_bubble::State::new(),
            b2: message_bubble::State::new(),
            touch_sw: switch::State::settled(false),
            touch_reveal: false,
            last_event: "Hover a bubble or enable Touch reveal to inspect Copy / Edit / Fork".to_owned(),
        }
    }
}

pub struct WorkTraceDemoState {
    pub mode_seg: segmented::State,
    /// 0 = Running, 1 = Settled
    pub mode_idx: usize,
    pub trace: work_trace::State,
    pub last_event: String,
}

impl Default for WorkTraceDemoState {
    fn default() -> Self {
        let mut trace = work_trace::State::expanded();
        trace.set_step_expanded(0, false);
        Self {
            mode_seg: segmented::State::settled(0),
            mode_idx: 0,
            trace,
            last_event: "Click header to fold trace · click Read row to expand details".to_owned(),
        }
    }
}

pub struct AssistantReplyDemoState {
    pub mode_seg: segmented::State,
    /// 0 = Complete, 1 = With Error, 2 = Streaming
    pub mode_idx: usize,
    pub touch_sw: switch::State,
    pub touch_reveal: bool,
    pub reply: assistant_reply::State,
    pub last_event: String,
}

impl Default for AssistantReplyDemoState {
    fn default() -> Self {
        Self {
            mode_seg: segmented::State::settled(0),
            mode_idx: 0,
            touch_sw: switch::State::settled(false),
            touch_reveal: false,
            reply: assistant_reply::State::new(),
            last_event: "Hover reply for Copy / Fork · switch to With Error to test Retry".to_owned(),
        }
    }
}

pub struct TurnMinimapDemoState {
    pub minimap: turn_minimap::State,
    pub active_turn: usize,
    pub last_event: String,
}

impl Default for TurnMinimapDemoState {
    fn default() -> Self {
        Self {
            minimap: turn_minimap::State::new(),
            active_turn: 5,
            last_event: "Sweep pointer along right tick rail · click a tick to jump".to_owned(),
        }
    }
}

pub struct ApprovalDeckDemoState {
    pub deck: approval_deck::State,
    pub queue_idx: usize,
    pub reset_btn: button::State,
    pub last_event: String,
}

impl Default for ApprovalDeckDemoState {
    fn default() -> Self {
        Self {
            deck: approval_deck::State::new(),
            queue_idx: 0,
            reset_btn: button::State::new(),
            last_event: "Queued 1 of 3 · click Allow, Allow folder, or Deny".to_owned(),
        }
    }
}

pub struct StatusBannerDemoState {
    pub queued: status_banner::State,
    pub queued_visible: bool,
    pub offline: status_banner::State,
    pub offline_visible: bool,
    pub auth: status_banner::State,
    pub restore_btn: button::State,
    pub last_event: String,
}

impl Default for StatusBannerDemoState {
    fn default() -> Self {
        Self {
            queued: status_banner::State::new(),
            queued_visible: true,
            offline: status_banner::State::new(),
            offline_visible: true,
            auth: status_banner::State::new(),
            restore_btn: button::State::new(),
            last_event: "Test Send now / Remove on Queued bar or Retry / Dismiss on notices".to_owned(),
        }
    }
}

pub struct PlaygroundStep {
    pub kind: work_trace::StepKind,
    pub icon: Option<&'static str>,
    pub name: String,
    pub summary: String,
    pub status: work_trace::StepStatus,
    pub duration: Option<String>,
    pub detail: Option<String>,
}

pub struct PlaygroundTurn {
    pub key: TurnKey,
    pub num: usize,
    pub prompt: String,
    pub timestamp: String,
    pub lifecycle: TurnLifecycle,
    pub queued: bool,
    pub steps: Vec<PlaygroundStep>,
    pub answer: String,
    pub bubble: message_bubble::State,
    pub trace: work_trace::State,
    pub reply: assistant_reply::State,
}

fn playground_work_steps<'a>(
    raw: &'a [PlaygroundStep],
    active_thought: Option<&'a str>,
) -> Vec<work_trace::Step<'a>> {
    let mut steps: Vec<work_trace::Step<'a>> = raw
        .iter()
        .map(|s| {
            let mut step = match s.kind {
                work_trace::StepKind::ToolCall => {
                    work_trace::Step::tool_call(&s.name, &s.summary, s.status)
                }
                work_trace::StepKind::Subagent => {
                    work_trace::Step::subagent(&s.name, &s.summary, s.status)
                }
                work_trace::StepKind::Remark => work_trace::Step::remark(&s.summary),
            };
            if let Some(ic) = s.icon {
                step = step.icon(ic);
            }
            if let Some(dur) = s.duration.as_deref() {
                step = step.duration(dur);
            }
            if let Some(det) = s.detail.as_deref() {
                step = step.detail_text(det);
            }
            step
        })
        .collect();
    if let Some(thought) = active_thought {
        steps.push(work_trace::Step::remark(thought));
    }
    steps
}

impl PlaygroundTurn {
    fn work_steps<'a>(&'a self, active_thought: Option<&'a str>) -> Vec<work_trace::Step<'a>> {
        playground_work_steps(&self.steps, active_thought)
    }

    fn work_header(&self) -> &'static str {
        match self.lifecycle {
            TurnLifecycle::Running | TurnLifecycle::Quiet => "Working…",
            TurnLifecycle::Ended(TurnOutcome::Stopped) => "Stopped",
            TurnLifecycle::Ended(TurnOutcome::Failed) => "Failed",
            TurnLifecycle::Ended(TurnOutcome::Lost) => "Lost",
            TurnLifecycle::Ended(TurnOutcome::Steered) => "Steered",
            TurnLifecycle::Ended(TurnOutcome::Done) => "Worked",
            TurnLifecycle::Sending | TurnLifecycle::Sent => "Queued",
        }
    }
}

pub struct ThreadPlaygroundState {
    pub machine: ThreadMachine,
    pub turns: Vec<PlaygroundTurn>,
    pub viewport: sticky_viewport::State,
    pub queued_banner: status_banner::State,
    pub approval_deck: approval_deck::State,
    pub minimap: turn_minimap::State,
    pub action_btns: [button::State; 10],
    pub cmd_chips: [chip::State; 13],
    pub next_turn_num: usize,
    pub next_approval_num: usize,
    pub think_cycle: usize,
    pub tool_cycle: usize,
    pub last_event: String,
}

impl Default for ThreadPlaygroundState {
    fn default() -> Self {
        Self::seeded()
    }
}

fn playground_turn_key(num: usize) -> TurnKey {
    let mut k = [0u8; 16];
    let bytes = (num as u64).to_be_bytes();
    k[0] = (num & 0xff) as u8;
    k[1] = ((num >> 8) & 0xff) as u8;
    k[8..16].copy_from_slice(&bytes);
    k
}

fn thread_cmd_idx(cmd: ThreadCommand) -> usize {
    match cmd {
        ThreadCommand::StopGeneration => 0,
        ThreadCommand::SendQueuedNow => 1,
        ThreadCommand::JumpToBottom => 2,
        ThreadCommand::CollapseAllTraces => 3,
        ThreadCommand::ExpandAllTraces => 4,
        ThreadCommand::CopyLastReply => 5,
        ThreadCommand::PreviousTurn => 6,
        ThreadCommand::NextTurn => 7,
        ThreadCommand::ApproveRequest => 8,
        ThreadCommand::DenyRequest => 9,
        ThreadCommand::OpenSessions => 10,
        ThreadCommand::ImportLocalArtifacts => 11,
        ThreadCommand::ToggleAutoAttachEmbeds => 12,
    }
}

fn thread_cmd_short_label(cmd: ThreadCommand) -> &'static str {
    match cmd {
        ThreadCommand::StopGeneration => "Stop",
        ThreadCommand::SendQueuedNow => "Send queued",
        ThreadCommand::JumpToBottom => "Jump bottom",
        ThreadCommand::CollapseAllTraces => "Collapse all",
        ThreadCommand::ExpandAllTraces => "Expand all",
        ThreadCommand::CopyLastReply => "Copy reply",
        ThreadCommand::PreviousTurn => "Prev turn",
        ThreadCommand::NextTurn => "Next turn",
        ThreadCommand::ApproveRequest => "Approve",
        ThreadCommand::DenyRequest => "Deny",
        ThreadCommand::OpenSessions => "Sessions",
        ThreadCommand::ImportLocalArtifacts => "Import",
        ThreadCommand::ToggleAutoAttachEmbeds => "Auto-attach",
    }
}

fn thread_cmd_tone(cmd: ThreadCommand) -> status::Tone {
    match cmd {
        ThreadCommand::StopGeneration | ThreadCommand::DenyRequest => status::Tone::Danger,
        ThreadCommand::ApproveRequest | ThreadCommand::SendQueuedNow => status::Tone::Accent,
        ThreadCommand::JumpToBottom => status::Tone::Warning,
        _ => status::Tone::Neutral,
    }
}

fn thread_lifecycle_short(lc: TurnLifecycle, queued: bool) -> &'static str {
    if queued {
        return "Queue";
    }
    match lc {
        TurnLifecycle::Sending => "Send",
        TurnLifecycle::Sent => "Sent",
        TurnLifecycle::Running => "Run",
        TurnLifecycle::Quiet => "Quiet",
        TurnLifecycle::Ended(TurnOutcome::Done) => "Done",
        TurnLifecycle::Ended(TurnOutcome::Stopped) => "Stop",
        TurnLifecycle::Ended(TurnOutcome::Steered) => "Steer",
        TurnLifecycle::Ended(TurnOutcome::Failed) => "Fail",
        TurnLifecycle::Ended(TurnOutcome::Lost) => "Lost",
    }
}

fn thread_fold_label(state: FoldState, origin: FoldOrigin) -> &'static str {
    match (state, origin) {
        (FoldState::Open, FoldOrigin::Auto) => "Open/Auto",
        (FoldState::Closed, FoldOrigin::Auto) => "Closed/Auto",
        (FoldState::Open, FoldOrigin::User) => "Open/User",
        (FoldState::Closed, FoldOrigin::User) => "Closed/User",
    }
}

const THREAD_ACTION_LABELS: [&str; 10] = [
    "Send",
    "Think",
    "Answer",
    "Add Tool",
    "Queue",
    "Approval",
    "Cancel",
    "Finish",
    "Sync Reload",
    "Reset",
];

const THREAD_TRANSCRIPT_H: f32 = 264.0;

impl ThreadPlaygroundState {
    pub fn seeded() -> Self {
        let k1 = playground_turn_key(1);
        let k2 = playground_turn_key(2);
        let k3 = playground_turn_key(3);

        let turns = vec![
            PlaygroundTurn {
                key: k1,
                num: 1,
                prompt: "Audit Q4 sync latency and summarize the p99 bottleneck.".to_owned(),
                timestamp: "9:10 AM".to_owned(),
                lifecycle: TurnLifecycle::Ended(TurnOutcome::Done),
                queued: false,
                steps: vec![
                    PlaygroundStep {
                        kind: work_trace::StepKind::ToolCall,
                        icon: Some(phosphor::FILE_TEXT),
                        name: "Read".to_owned(),
                        summary: "/q4/sync.md".to_owned(),
                        status: work_trace::StepStatus::Done,
                        duration: Some("18 ms".to_owned()),
                        detail: Some("read 142 lines · checksum ok".to_owned()),
                    },
                    PlaygroundStep {
                        kind: work_trace::StepKind::ToolCall,
                        icon: Some(phosphor::SEARCH),
                        name: "Searched".to_owned(),
                        summary: "INDEX_TTL cache".to_owned(),
                        status: work_trace::StepStatus::Done,
                        duration: Some("24 ms".to_owned()),
                        detail: Some("3 matches in rfcs/015-ts-runner.md".to_owned()),
                    },
                ],
                answer: "p99 dropped from 210 ms to 147.6 ms after batching reads; cold search-index rebuilds remain the top spike.".to_owned(),
                bubble: message_bubble::State::new(),
                trace: work_trace::State::collapsed(),
                reply: assistant_reply::State::new(),
            },
            PlaygroundTurn {
                key: k2,
                num: 2,
                prompt: "Rewrite the sync daemon to use speculative merges.".to_owned(),
                timestamp: "9:12 AM".to_owned(),
                lifecycle: TurnLifecycle::Ended(TurnOutcome::Stopped),
                queued: false,
                steps: vec![
                    PlaygroundStep {
                        kind: work_trace::StepKind::ToolCall,
                        icon: Some(phosphor::FILE_TEXT),
                        name: "Read".to_owned(),
                        summary: "/core/sync/merge.rs".to_owned(),
                        status: work_trace::StepStatus::Done,
                        duration: Some("21 ms".to_owned()),
                        detail: Some("inspected conflict resolver".to_owned()),
                    },
                    PlaygroundStep {
                        kind: work_trace::StepKind::Subagent,
                        icon: Some(phosphor::USERS),
                        name: "Researcher".to_owned(),
                        summary: "Audit merge invariants".to_owned(),
                        status: work_trace::StepStatus::Failed,
                        duration: Some("stopped".to_owned()),
                        detail: Some("Cancelled before reply — trace stays Open/Auto".to_owned()),
                    },
                ],
                answer: String::new(),
                bubble: message_bubble::State::new(),
                trace: work_trace::State::expanded(),
                reply: assistant_reply::State::new(),
            },
            PlaygroundTurn {
                key: k3,
                num: 3,
                prompt: "Increase the search cache TTL to 30s and run tests.".to_owned(),
                timestamp: "9:14 AM".to_owned(),
                lifecycle: TurnLifecycle::Running,
                queued: false,
                steps: vec![
                    PlaygroundStep {
                        kind: work_trace::StepKind::ToolCall,
                        icon: Some(phosphor::FILE_TEXT),
                        name: "Read".to_owned(),
                        summary: "/core/search/cache.rs".to_owned(),
                        status: work_trace::StepStatus::Done,
                        duration: Some("12 ms".to_owned()),
                        detail: Some("const TTL_SECS = 15;".to_owned()),
                    },
                    PlaygroundStep {
                        kind: work_trace::StepKind::ToolCall,
                        icon: Some(phosphor::PENCIL),
                        name: "Edit".to_owned(),
                        summary: "/core/search/cache.rs".to_owned(),
                        status: work_trace::StepStatus::WaitingApproval,
                        duration: Some("pending".to_owned()),
                        detail: Some("- const TTL_SECS = 15;\n+ const TTL_SECS = 30;".to_owned()),
                    },
                ],
                answer: String::new(),
                bubble: message_bubble::State::new(),
                trace: work_trace::State::expanded(),
                reply: assistant_reply::State::new(),
            },
        ];

        let mut pg = Self {
            machine: ThreadMachine::new(),
            turns,
            viewport: sticky_viewport::State::new(),
            queued_banner: status_banner::State::new(),
            approval_deck: approval_deck::State::new(),
            minimap: turn_minimap::State::new(),
            action_btns: [button::State::new(); 10],
            cmd_chips: [chip::State::new(); 13],
            next_turn_num: 4,
            next_approval_num: 2,
            think_cycle: 1,
            tool_cycle: 0,
            last_event: "Live ThreadMachine: toggle folds, scroll up, click commands or action strip".to_owned(),
        };

        let summaries = pg.turn_summaries();
        pg.machine.apply(ThreadAction::SyncTurns(summaries));
        pg.machine.apply(ThreadAction::StreamThinking {
            turn: k3,
            text: "Verifying cache invalidation paths before applying TTL edit…".to_owned(),
        });
        pg.machine.apply(ThreadAction::SyncApprovals(vec![ApprovalSummary {
            id: "apr-1".to_owned(),
            title: "Edit note".to_owned(),
            command_preview: Some("- const TTL_SECS = 15;\n+ const TTL_SECS = 30;".to_owned()),
            supports_always: true,
        }]));
        pg.sync_trace_folds(0.0, true);
        pg
    }

    fn turn_summaries(&self) -> Vec<TurnSummary> {
        self.turns
            .iter()
            .map(|t| TurnSummary {
                key: t.key,
                lifecycle: t.lifecycle,
                has_work: !t.steps.is_empty() || self.machine.active_thought(t.key).is_some(),
                has_answer: !t.answer.is_empty(),
                queued: t.queued,
            })
            .collect()
    }

    fn active_or_last_turn_key(&self) -> Option<TurnKey> {
        self.turns
            .iter()
            .rev()
            .find(|t| t.lifecycle == TurnLifecycle::Running)
            .or_else(|| self.turns.iter().rev().find(|t| !t.queued))
            .or_else(|| self.turns.last())
            .map(|t| t.key)
    }

    fn first_queued_turn(&self) -> Option<&PlaygroundTurn> {
        self.turns.iter().find(|t| t.queued)
    }

    fn sync_trace_folds(&mut self, now: f64, instant: bool) {
        for turn in &mut self.turns {
            let want_open = self.machine.is_trace_open(turn.key);
            if turn.trace.open != want_open {
                turn.trace.open = want_open;
                if instant {
                    turn.trace.body_opacity.snap(if want_open { 1.0 } else { 0.0 });
                } else if want_open {
                    turn.trace.body_opacity.snap(0.0);
                    turn.trace.body_opacity.set_target(1.0, now, MotionToken::Smooth);
                } else {
                    turn.trace.body_opacity.snap(0.0);
                }
            }
        }
    }

    fn sync_scroll_from_machine(&mut self) {
        if self.machine.is_pinned() && !self.viewport.following {
            self.viewport.follow_bottom();
        }
    }

    fn handle_effects(&mut self, effects: &[ThreadEffect], turn_tops: &[(TurnKey, f32)], now: f64) {
        for eff in effects {
            match eff {
                ThreadEffect::RequestRepaint => {}
                ThreadEffect::ScrollToBottom => {
                    self.viewport.follow_bottom();
                }
                ThreadEffect::ScrollToOffset(y) => {
                    self.viewport.reveal_y(*y);
                }
                ThreadEffect::ScrollToTurn(key) => {
                    if let Some(&(_, y)) = turn_tops.iter().find(|&&(k, _)| k == *key) {
                        self.viewport.reveal_y(y);
                    }
                }
                ThreadEffect::StopActiveRun => {
                    if let Some(t) = self.turns.iter_mut().find(|t| t.lifecycle == TurnLifecycle::Running) {
                        let key = t.key;
                        let has_answer = !t.answer.is_empty();
                        t.lifecycle = TurnLifecycle::Ended(TurnOutcome::Stopped);
                        for s in &mut t.steps {
                            if matches!(
                                s.status,
                                work_trace::StepStatus::Running | work_trace::StepStatus::WaitingApproval
                            ) {
                                s.status = work_trace::StepStatus::Failed;
                                s.duration = Some("stopped".to_owned());
                            }
                        }
                        self.machine.apply(ThreadAction::TurnEnded {
                            turn: key,
                            outcome: TurnOutcome::Stopped,
                            has_answer,
                        });
                        self.last_event = format!("Cancelled Turn #{} (trace isolated)", t.num);
                    }
                }
                ThreadEffect::SendQueuedNow(until) => {
                    self.promote_queued_turns(*until);
                }
                ThreadEffect::UnsendTurn(key) => {
                    self.turns.retain(|t| t.key != *key);
                    let summaries = self.turn_summaries();
                    self.machine.apply(ThreadAction::SyncTurns(summaries));
                    self.last_event = "Removed queued turn".to_owned();
                }
                ThreadEffect::CopyLastReply(key) => {
                    if let Some(t) = self.turns.iter().find(|t| t.key == *key) {
                        self.last_event = format!("Copied Turn #{} reply", t.num);
                    }
                }
                ThreadEffect::ResolveApproval { id, decision } => {
                    if let Some(t) = self
                        .turns
                        .iter_mut()
                        .rev()
                        .find(|t| t.lifecycle == TurnLifecycle::Running)
                    {
                        if let Some(step) = t
                            .steps
                            .iter_mut()
                            .find(|s| s.status == work_trace::StepStatus::WaitingApproval)
                        {
                            step.status = match decision {
                                ApprovalDecision::Allow | ApprovalDecision::AllowAlways => {
                                    work_trace::StepStatus::Done
                                }
                                ApprovalDecision::Deny => work_trace::StepStatus::Failed,
                            };
                            step.duration = Some(match decision {
                                ApprovalDecision::Allow => "allowed".to_owned(),
                                ApprovalDecision::AllowAlways => "always".to_owned(),
                                ApprovalDecision::Deny => "denied".to_owned(),
                            });
                        }
                    }
                    self.last_event = format!("Approval {id} -> {decision:?}");
                }
                ThreadEffect::OpenSessions => {
                    self.last_event = "Command -> OpenSessions".to_owned();
                }
                ThreadEffect::ImportLocalArtifacts => {
                    self.last_event = "Command -> ImportLocalArtifacts".to_owned();
                }
                ThreadEffect::PersistAutoAttachEmbeds(v) => {
                    self.last_event = format!("Auto-attach embeds -> {v}");
                }
            }
        }
        self.sync_trace_folds(now, false);
        self.sync_scroll_from_machine();
    }

    fn promote_queued_turns(&mut self, until: Option<TurnKey>) {
        // Settle any currently running turn as Steered before promoting the queued turn(s).
        if let Some(running) = self
            .turns
            .iter_mut()
            .find(|t| t.lifecycle == TurnLifecycle::Running)
        {
            let rk = running.key;
            let has_ans = !running.answer.is_empty();
            running.lifecycle = TurnLifecycle::Ended(TurnOutcome::Steered);
            self.machine.apply(ThreadAction::TurnEnded {
                turn: rk,
                outcome: TurnOutcome::Steered,
                has_answer: has_ans,
            });
        }

        let mut promoted = 0usize;
        for t in &mut self.turns {
            if t.queued {
                t.queued = false;
                t.lifecycle = TurnLifecycle::Running;
                promoted += 1;
                if until == Some(t.key) {
                    break;
                }
            }
        }
        if promoted > 0 {
            let summaries = self.turn_summaries();
            self.machine.apply(ThreadAction::SyncTurns(summaries));
            self.last_event = format!("Promoted {promoted} queued turn(s) to Running");
        }
    }

    fn run_action_button(&mut self, idx: usize, turn_tops: &[(TurnKey, f32)], now: f64) {
        match idx {
            0 => {
                // Send: settle any running turn, append a fresh Running turn, and fire UserSend.
                if let Some(running) = self
                    .turns
                    .iter_mut()
                    .find(|t| t.lifecycle == TurnLifecycle::Running)
                {
                    let rk = running.key;
                    if running.answer.is_empty() {
                        running.answer = "Settled before follow-up turn.".to_owned();
                    }
                    running.lifecycle = TurnLifecycle::Ended(TurnOutcome::Done);
                    for s in &mut running.steps {
                        if matches!(
                            s.status,
                            work_trace::StepStatus::Running | work_trace::StepStatus::WaitingApproval
                        ) {
                            s.status = work_trace::StepStatus::Done;
                        }
                    }
                    self.machine.apply(ThreadAction::TurnEnded {
                        turn: rk,
                        outcome: TurnOutcome::Done,
                        has_answer: true,
                    });
                }
                let num = self.next_turn_num;
                self.next_turn_num += 1;
                let key = playground_turn_key(num);
                self.turns.push(PlaygroundTurn {
                    key,
                    num,
                    prompt: format!("Follow-up #{num}: verify fold isolation and scroll pinning."),
                    timestamp: format!("9:{:02} AM", (14 + num) % 60),
                    lifecycle: TurnLifecycle::Running,
                    queued: false,
                    steps: vec![PlaygroundStep {
                        kind: work_trace::StepKind::ToolCall,
                        icon: Some(phosphor::SEARCH),
                        name: "Searched".to_owned(),
                        summary: "ThreadMachine invariants".to_owned(),
                        status: work_trace::StepStatus::Running,
                        duration: Some("live".to_owned()),
                        detail: Some("scanning fold & scroll transitions".to_owned()),
                    }],
                    answer: String::new(),
                    bubble: message_bubble::State::new(),
                    trace: work_trace::State::expanded(),
                    reply: assistant_reply::State::new(),
                });
                let summaries = self.turn_summaries();
                self.machine.apply(ThreadAction::SyncTurns(summaries));
                let fx = self.machine.apply(ThreadAction::UserSend);
                self.handle_effects(&fx, turn_tops, now);
                self.last_event = format!("Sent Turn #{num} -> ScrollMode::Pinned");
            }
            1 => {
                // Think
                if let Some(key) = self.active_or_last_turn_key() {
                    let thoughts = [
                        "Checking per-turn fold isolation before editing cache TTL…",
                        "Comparing pinned vs free scroll transitions across sync reloads…",
                        "Inspecting approval queue bounds and command derivation…",
                    ];
                    let text = thoughts[self.think_cycle % thoughts.len()].to_owned();
                    self.think_cycle += 1;
                    let fx = self.machine.apply(ThreadAction::StreamThinking { turn: key, text });
                    self.handle_effects(&fx, turn_tops, now);
                    self.last_event = "StreamThinking -> StreamPhase::Thinking".to_owned();
                }
            }
            2 => {
                // Answer
                if let Some(key) = self.active_or_last_turn_key() {
                    let text = "Updated `TTL_SECS` to 30s and verified zero cold-index stalls across all 24 sync tests.".to_owned();
                    let fx = self.machine.apply(ThreadAction::StreamAnswer { turn: key, text });
                    self.handle_effects(&fx, turn_tops, now);
                    self.last_event = "StreamAnswer -> StreamPhase::Answering".to_owned();
                }
            }
            3 => {
                // Add Tool
                if let Some(key) = self.active_or_last_turn_key() {
                    let templates: [(&str, &str, &str, &str, &str); 3] = [
                        ("Read", "/core/sync/tests.rs", "14 ms", "read 88 lines", phosphor::FILE_TEXT),
                        ("Searched", "scroll_mode Pinned", "19 ms", "4 matches in machine.rs", phosphor::SEARCH),
                        ("Run", "cargo test -p lb-ui", "1.1 s", "all 2000 seeds passed", phosphor::CODE),
                    ];
                    let (name, summary, dur, det, icon) =
                        templates[self.tool_cycle % templates.len()];
                    self.tool_cycle += 1;
                    if let Some(t) = self.turns.iter_mut().find(|t| t.key == key) {
                        for s in &mut t.steps {
                            if s.status == work_trace::StepStatus::Running {
                                s.status = work_trace::StepStatus::Done;
                                s.duration = Some("22 ms".to_owned());
                            }
                        }
                        t.steps.push(PlaygroundStep {
                            kind: work_trace::StepKind::ToolCall,
                            icon: Some(icon),
                            name: name.to_owned(),
                            summary: summary.to_owned(),
                            status: if t.lifecycle.is_active() {
                                work_trace::StepStatus::Running
                            } else {
                                work_trace::StepStatus::Done
                            },
                            duration: Some(dur.to_owned()),
                            detail: Some(det.to_owned()),
                        });
                    }
                    let summaries = self.turn_summaries();
                    let fx = self.machine.apply(ThreadAction::SyncTurns(summaries));
                    self.handle_effects(&fx, turn_tops, now);
                    self.last_event = format!("Added {name} tool step ({summary})");
                }
            }
            4 => {
                // Queue
                let num = self.next_turn_num;
                self.next_turn_num += 1;
                let key = playground_turn_key(num);
                self.turns.push(PlaygroundTurn {
                    key,
                    num,
                    prompt: format!("Queued #{num}: also verify High Contrast borders."),
                    timestamp: "Queued".to_owned(),
                    lifecycle: TurnLifecycle::Sent,
                    queued: true,
                    steps: Vec::new(),
                    answer: String::new(),
                    bubble: message_bubble::State::new(),
                    trace: work_trace::State::collapsed(),
                    reply: assistant_reply::State::new(),
                });
                let summaries = self.turn_summaries();
                let fx = self.machine.apply(ThreadAction::SyncTurns(summaries));
                self.handle_effects(&fx, turn_tops, now);
                self.last_event = format!("Queued Turn #{num} -> StatusBanner visible");
            }
            5 => {
                // Approval
                let id_num = self.next_approval_num;
                self.next_approval_num += 1;
                let mut apps = self.machine.approvals().to_vec();
                let samples = [
                    ("Run cargo test", Some("cargo test -p lb-ui machine::tests")),
                    ("Share folder", Some("/engineering/rfcs -> @sam (Read)")),
                    ("Edit note", Some("- TTL_SECS = 15;\n+ TTL_SECS = 30;")),
                ];
                let (title, preview) = samples[id_num % samples.len()];
                apps.push(ApprovalSummary {
                    id: format!("apr-{id_num}"),
                    title: title.to_owned(),
                    command_preview: preview.map(str::to_owned),
                    supports_always: true,
                });
                let count = apps.len();
                let fx = self.machine.apply(ThreadAction::SyncApprovals(apps));
                self.handle_effects(&fx, turn_tops, now);
                self.last_event = format!("Enqueued approval #{id_num} ({count} pending)");
            }
            6 => {
                // Cancel
                let fx = self.machine.apply(ThreadAction::CancelRun);
                self.handle_effects(&fx, turn_tops, now);
            }
            7 => {
                // Finish
                if let Some(t_idx) = self
                    .turns
                    .iter()
                    .position(|t| t.lifecycle == TurnLifecycle::Running)
                {
                    let key = self.turns[t_idx].key;
                    let num = self.turns[t_idx].num;
                    let streamed = self
                        .machine
                        .active_answer_stream(key)
                        .map(str::to_owned);
                    let turn = &mut self.turns[t_idx];
                    for s in &mut turn.steps {
                        if matches!(
                            s.status,
                            work_trace::StepStatus::Running | work_trace::StepStatus::WaitingApproval
                        ) {
                            s.status = work_trace::StepStatus::Done;
                            s.duration = Some("19 ms".to_owned());
                        }
                    }
                    if let Some(txt) = streamed {
                        turn.answer = txt;
                    } else if turn.answer.is_empty() {
                        turn.answer = "Cache TTL updated to 30s and all 24 sync tests pass.".to_owned();
                    }
                    turn.lifecycle = TurnLifecycle::Ended(TurnOutcome::Done);
                    let fx = self.machine.apply(ThreadAction::TurnEnded {
                        turn: key,
                        outcome: TurnOutcome::Done,
                        has_answer: true,
                    });
                    self.handle_effects(&fx, turn_tops, now);

                    // Promote next queued turn if one is waiting.
                    if let Some(q) = self.turns.iter_mut().find(|t| t.queued) {
                        q.queued = false;
                        q.lifecycle = TurnLifecycle::Running;
                        let summaries = self.turn_summaries();
                        let fx2 = self.machine.apply(ThreadAction::SyncTurns(summaries));
                        self.handle_effects(&fx2, turn_tops, now);
                    }
                    self.last_event = format!("Finished Turn #{num} -> Auto folds closed; User folds kept");
                }
            }
            8 => {
                // Sync Reload
                let summaries = self.turn_summaries();
                let fx = self.machine.apply(ThreadAction::SyncTurns(summaries));
                self.handle_effects(&fx, turn_tops, now);
                self.last_event = "Sync Reload -> Free scroll & User folds preserved".to_owned();
            }
            _ => {
                // Reset
                *self = Self::seeded();
            }
        }
    }
}

pub struct OverlayDemoState {
    pub pop_trigger: button::State,
    pub pop: popover::State,
    pub pop_close_btn: button::State,
    pub dlg_trigger: button::State,
    pub dlg: dialog::State,
    pub tip_trigger: button::State,
    pub tip: tooltip::State,
    pub list: option_list::State,
    pub selected_opt: usize,
    pub last_event: String,
}

impl Default for OverlayDemoState {
    fn default() -> Self {
        let mut list = option_list::State::new();
        list.highlighted = Some(0);
        Self {
            pop_trigger: button::State::new(),
            pop: popover::State::new(),
            pop_close_btn: button::State::new(),
            dlg_trigger: button::State::new(),
            dlg: dialog::State::new(),
            tip_trigger: button::State::new(),
            tip: tooltip::State::new(),
            list,
            selected_opt: 1,
            last_event: "Open Popover/Dialog · hover Tooltip · ↑↓ Enter".to_owned(),
        }
    }
}

pub struct PickerDemoState {
    pub model_select: picker::select::State,
    pub selected_model: usize,
    pub effort: usize,
    pub ultrafast: bool,
    pub compact_touch_btn: button::State,
    pub compact_touch: bool,
    pub combo_trigger: button::State,
    pub combo: picker::combobox::State,
    pub last_combo: String,
    pub slash_input: text_input::State,
    pub slash_helper_btn: button::State,
    pub slash_picker: picker::inline::State,
    pub last_event: String,
}

impl Default for PickerDemoState {
    fn default() -> Self {
        Self {
            model_select: picker::select::State::new(),
            selected_model: 1,
            effort: 2,
            ultrafast: false,
            compact_touch_btn: button::State::new(),
            compact_touch: false,
            combo_trigger: button::State::new(),
            combo: picker::combobox::State::new(),
            last_combo: "Jump to folder or command…".to_owned(),
            slash_input: text_input::State::new(),
            slash_helper_btn: button::State::new(),
            slash_picker: picker::inline::State::new(),
            last_event: "Try Model select, Combobox, or type / below".to_owned(),
        }
    }
}

pub struct DisclosureDemoState {
    pub d_settled: disclosure::State,
    pub d_settled_open: bool,
    pub d_running: disclosure::State,
    pub d_running_open: bool,
    pub d_advanced: disclosure::State,
    pub d_advanced_open: bool,
    pub last_event: String,
}

impl Default for DisclosureDemoState {
    fn default() -> Self {
        Self {
            d_settled: disclosure::State::new(),
            d_settled_open: true,
            d_running: disclosure::State::new(),
            d_running_open: false,
            d_advanced: disclosure::State::new(),
            d_advanced_open: false,
            last_event: "Click any header to expand or collapse".to_owned(),
        }
    }
}

pub struct ComposerDemoState {
    pub state_seg: segmented::State,
    /// 0 = Idle, 1 = Draft, 2 = Code, 3 = Running, 4 = Queue
    pub state_idx: usize,
    pub agent_seg: segmented::State,
    /// 0 = Lockbook, 1 = Coding Harness
    pub agent_idx: usize,
    pub composer: composer::State,
    pub selected_model: usize,
    pub effort: usize,
    pub ultrafast: bool,
    pub web_search_on: bool,
    pub auto_attach_on: bool,
    pub git_checkpoint_on: bool,
    pub selected_scope: usize,
    pub show_attachments: bool,
    pub restore_att_btn: button::State,
    pub last_event: String,
}

impl Default for ComposerDemoState {
    fn default() -> Self {
        Self {
            state_seg: segmented::State::new(),
            state_idx: 1,
            agent_seg: segmented::State::new(),
            agent_idx: 0,
            composer: composer::State::new(),
            selected_model: 1,
            effort: 2,
            ultrafast: false,
            web_search_on: true,
            auto_attach_on: true,
            git_checkpoint_on: false,
            selected_scope: 1,
            show_attachments: true,
            restore_att_btn: button::State::new(),
            last_event: "Click Tools, Model, or Permissions · switch states above".to_owned(),
        }
    }
}

pub struct ToolActivityDemoState {
    pub scenario_seg: segmented::State,
    /// 0 = In-Flight 4×, 1 = Settled, 2 = TS Script, 3 = Barrier
    pub scenario_idx: usize,
    pub activity: tool_activity::State,
    /// How many of the 4 parallel lanes have already settled in scenario 0 (0..=4).
    pub settled_lanes: usize,
    pub step_btn: button::State,
    pub reset_btn: button::State,
    pub last_event: String,
}

impl Default for ToolActivityDemoState {
    fn default() -> Self {
        Self {
            scenario_seg: segmented::State::new(),
            scenario_idx: 0,
            activity: tool_activity::State::expanded(),
            settled_lanes: 1,
            step_btn: button::State::new(),
            reset_btn: button::State::new(),
            last_event: "Parallel wave: 1 settled early, 3 still in flight".to_owned(),
        }
    }
}

pub struct ToolPermissionsDemoState {
    pub viewport_seg: segmented::State,
    /// 0 = Mobile (390pt), 1 = Desktop (wide)
    pub viewport_idx: usize,
    pub admin_switch: switch::State,
    pub is_admin: bool,
    pub reset_btn: button::State,
    pub matrix: tool_permissions::State,
    /// Per-function policies indexed by `TP_FUNCTIONS` order.
    pub policies: Vec<tool_permissions::Policy>,
    pub dts_disc: disclosure::State,
    pub dts_open: bool,
    pub last_event: String,
}

#[derive(Clone, Copy)]
struct TpFnSpec {
    id: usize,
    group_id: usize,
    method: &'static str,
    sig: &'static str,
    detail: &'static str,
    default_policy: tool_permissions::Policy,
}

#[derive(Clone, Copy)]
struct TpGroupSpec {
    id: usize,
    title: &'static str,
    icon: &'static str,
    admin_only: bool,
}

const TP_VIEWPORTS: [&str; 2] = ["Mobile · 390pt", "Desktop"];

const TP_GROUPS: &[TpGroupSpec] = &[
    TpGroupSpec { id: 6, title: "Sharing", icon: phosphor::CHATS, admin_only: false },
    TpGroupSpec { id: 5, title: "Delete", icon: phosphor::TRASH, admin_only: false },
    TpGroupSpec { id: 1, title: "Read & search", icon: phosphor::SEARCH, admin_only: false },
    TpGroupSpec { id: 2, title: "Create & edit", icon: phosphor::NOTE_PENCIL, admin_only: false },
    TpGroupSpec { id: 3, title: "Organize", icon: phosphor::FOLDERS, admin_only: false },
    TpGroupSpec { id: 4, title: "Vault status & sync", icon: phosphor::ARROWS_CLOCKWISE, admin_only: false },
    TpGroupSpec { id: 7, title: "Account & billing", icon: phosphor::GEAR, admin_only: false },
    TpGroupSpec { id: 8, title: "Admin", icon: phosphor::WARNING, admin_only: true },
];

const TP_FUNCTIONS: &[TpFnSpec] = &[
    // 1: Read & search (default Allow)
    TpFnSpec { id: 0, group_id: 1, method: "lb.list", sig: "list(path?, opts?): Promise<Entry[]>", detail: "List notes & folders", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 1, group_id: 1, method: "lb.stat", sig: "stat(path): Promise<FileInfo>", detail: "Read file metadata & links", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 2, group_id: 1, method: "lb.read", sig: "read(path, opts?): Promise<string>", detail: "Read note contents & versions", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 3, group_id: 1, method: "lb.search", sig: "search(query, opts?): Promise<SearchHit[]>", detail: "Search paths & contents", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 4, group_id: 1, method: "lb.history", sig: "history(path): Promise<VersionInfo[]>", detail: "Read revision history", default_policy: tool_permissions::Policy::Allow },
    // 2: Create & edit (default Allow)
    TpFnSpec { id: 5, group_id: 2, method: "lb.create", sig: "create(path, text?): Promise<string>", detail: "Create notes & folders", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 6, group_id: 2, method: "lb.write", sig: "write(path, text): Promise<string>", detail: "Write or overwrite a note", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 7, group_id: 2, method: "lb.edit", sig: "edit(path, oldText, newText, opts?): Promise<void>", detail: "Edit text inside a note", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 8, group_id: 2, method: "lb.duplicate", sig: "duplicate(path): Promise<FileInfo>", detail: "Duplicate a note", default_policy: tool_permissions::Policy::Allow },
    // 3: Organize (default Allow)
    TpFnSpec { id: 9, group_id: 3, method: "lb.move", sig: "move(path, to): Promise<void>", detail: "Move or rename files", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 10, group_id: 3, method: "lb.archive", sig: "archive(path, archived?): Promise<void>", detail: "Archive or restore notes", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 11, group_id: 3, method: "lb.pin", sig: "pin(path, pinned?): Promise<void>", detail: "Pin or unpin files", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 12, group_id: 3, method: "lb.setColor", sig: "setColor(path, color): Promise<void>", detail: "Set file colors", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 13, group_id: 3, method: "lb.link", sig: "link(path, targetId): Promise<FileInfo>", detail: "Create vault links", default_policy: tool_permissions::Policy::Allow },
    // 4: Vault status & sync (default Allow — including sync!)
    TpFnSpec { id: 14, group_id: 4, method: "lb.sync", sig: "sync(): Promise<SyncSummary>", detail: "Sync with server", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 15, group_id: 4, method: "lb.usage", sig: "usage(): Promise<UsageMetrics>", detail: "Read storage usage", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 16, group_id: 4, method: "lb.localChanges", sig: "localChanges(): Promise<string[]>", detail: "List unsynced changes", default_policy: tool_permissions::Policy::Allow },
    // 5: Delete (single-item flat row! default Ask)
    TpFnSpec { id: 17, group_id: 5, method: "lb.delete", sig: "delete(path): Promise<void>", detail: "Delete notes & empty folders", default_policy: tool_permissions::Policy::Ask },
    // 6: Sharing (starts mixed by default: pendingShares = Allow, mutations = Ask)
    TpFnSpec { id: 18, group_id: 6, method: "lb.pendingShares", sig: "pendingShares(): Promise<FileInfo[]>", detail: "List incoming shares", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 19, group_id: 6, method: "lb.share", sig: "share(path, user, mode): Promise<void>", detail: "Share a note or folder", default_policy: tool_permissions::Policy::Ask },
    TpFnSpec { id: 20, group_id: 6, method: "lb.unshare", sig: "unshare(path, user): Promise<void>", detail: "Revoke collaborator access", default_policy: tool_permissions::Policy::Ask },
    TpFnSpec { id: 21, group_id: 6, method: "lb.rejectShare", sig: "rejectShare(id): Promise<void>", detail: "Discard a pending share", default_policy: tool_permissions::Policy::Ask },
    // 7: Account & billing (default Deny)
    TpFnSpec { id: 22, group_id: 7, method: "lb.subscription", sig: "subscription(): Promise<SubscriptionInfo | null>", detail: "Read subscription plan", default_policy: tool_permissions::Policy::Deny },
    TpFnSpec { id: 23, group_id: 7, method: "lb.subAccounts", sig: "subAccounts(): Promise<SubAccountInfo[]>", detail: "Manage sub-accounts", default_policy: tool_permissions::Policy::Deny },
    TpFnSpec { id: 24, group_id: 7, method: "lb.deleteAccount", sig: "deleteAccount(): Promise<void>", detail: "Delete account", default_policy: tool_permissions::Policy::Deny },
    // 8: Admin (gated behind is_admin)
    TpFnSpec { id: 25, group_id: 8, method: "lb.admin.listUsers", sig: "admin.listUsers(filter?): Promise<string[]>", detail: "List server accounts", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 26, group_id: 8, method: "lb.admin.accountInfo", sig: "admin.accountInfo(id): Promise<AccountInfo>", detail: "Inspect account diagnostics", default_policy: tool_permissions::Policy::Allow },
    TpFnSpec { id: 27, group_id: 8, method: "lb.admin.rebuildIndex", sig: "admin.rebuildIndex(index): Promise<void>", detail: "Rebuild server indexes", default_policy: tool_permissions::Policy::Ask },
    TpFnSpec { id: 28, group_id: 8, method: "lb.admin.disappearFile", sig: "admin.disappearFile(id): Promise<void>", detail: "Disappear a file", default_policy: tool_permissions::Policy::Deny },
    TpFnSpec { id: 29, group_id: 8, method: "lb.admin.disappearAccount", sig: "admin.disappearAccount(user): Promise<void>", detail: "Disappear an account", default_policy: tool_permissions::Policy::Deny },
];

impl Default for ToolPermissionsDemoState {
    fn default() -> Self {
        Self {
            viewport_seg: segmented::State::settled(0),
            viewport_idx: 0, // Start on Mobile · 390pt so Travis sees mobile-first ergonomics right away!
            admin_switch: switch::State::settled(false),
            is_admin: false,
            reset_btn: button::State::new(),
            // Pre-expand "Sharing" (index 0) so the Mixed state (`1 Allow · 3 Ask` / `Mixed` + 2 dots) is immediately visible above the fold!
            matrix: tool_permissions::State::with_expanded(&[0]),
            policies: TP_FUNCTIONS.iter().map(|f| f.default_policy).collect(),
            dts_disc: disclosure::State::new(),
            dts_open: false,
            last_event: "Sharing starts mixed (1 Allow · 3 Ask) · tap its right pill to snap all, or toggle any fn".to_owned(),
        }
    }
}

impl ToolPermissionsDemoState {
    fn is_modified(&self) -> bool {
        self.policies
            .iter()
            .zip(TP_FUNCTIONS.iter())
            .any(|(cur, spec)| *cur != spec.default_policy)
    }

    fn reset_defaults(&mut self) {
        for (cur, spec) in self.policies.iter_mut().zip(TP_FUNCTIONS.iter()) {
            *cur = spec.default_policy;
        }
    }

    fn visible_counts(&self) -> (usize, usize, usize) {
        let mut allow = 0;
        let mut ask = 0;
        let mut deny = 0;
        for spec in TP_FUNCTIONS {
            let group_admin = TP_GROUPS
                .iter()
                .find(|g| g.id == spec.group_id)
                .is_some_and(|g| g.admin_only);
            if group_admin && !self.is_admin {
                continue;
            }
            match self.policies[spec.id] {
                tool_permissions::Policy::Allow => allow += 1,
                tool_permissions::Policy::Ask => ask += 1,
                tool_permissions::Policy::Deny => deny += 1,
            }
        }
        (allow, ask, deny)
    }

    fn build_dts_preview(&self) -> String {
        let mut lines = vec!["declare namespace lb {".to_owned()];
        for spec in TP_FUNCTIONS {
            let group_admin = TP_GROUPS
                .iter()
                .find(|g| g.id == spec.group_id)
                .is_some_and(|g| g.admin_only);
            if group_admin && !self.is_admin {
                continue;
            }
            match self.policies[spec.id] {
                tool_permissions::Policy::Allow => {
                    lines.push(format!("  function {};", spec.sig));
                }
                tool_permissions::Policy::Ask => {
                    lines.push(format!("  /** asks approval */ function {};", spec.sig));
                }
                tool_permissions::Policy::Deny => {} // Omitted from agent's API surface
            }
        }
        lines.push("}".to_owned());
        lines.join("\n")
    }
}

fn build_tp_items_and_groups(
    d: &ToolPermissionsDemoState,
) -> (Vec<Vec<tool_permissions::FunctionItem<'static>>>, Vec<TpGroupSpec>) {
    let mut visible_groups = Vec::new();
    let mut group_items = Vec::new();
    for &g in TP_GROUPS {
        if g.admin_only && !d.is_admin {
            continue;
        }
        let items: Vec<tool_permissions::FunctionItem<'static>> = TP_FUNCTIONS
            .iter()
            .filter(|f| f.group_id == g.id)
            .map(|f| tool_permissions::FunctionItem {
                id: f.id,
                method: f.method,
                detail: f.detail,
                policy: d.policies[f.id],
            })
            .collect();
        visible_groups.push(g);
        group_items.push(items);
    }
    (group_items, visible_groups)
}

fn assemble_tp_groups<'a>(
    specs: &[TpGroupSpec],
    item_vecs: &'a [Vec<tool_permissions::FunctionItem<'a>>],
) -> Vec<tool_permissions::Group<'a>> {
    specs
        .iter()
        .zip(item_vecs.iter())
        .map(|(g, items)| tool_permissions::Group {
            id: g.id,
            title: g.title,
            icon: g.icon,
            badge: g.admin_only.then_some(("Admin", status::Tone::Accent)),
            items: items.as_slice(),
        })
        .collect()
}

pub struct State {
    pub scroll_y: f32,
    pub recipe_hovered: Option<ComponentId>,
    pub recipe_pressed: Option<ComponentId>,
    pub btn_close: button::State,

    // Live interactive specimen states
    pub btn_variants: [button::State; 6],
    pub btn_compact: button::State,
    pub btn_default: button::State,
    pub btn_copy: button::State,
    pub btn_shortcut: button::State,
    pub btn_sb_search: button::State,
    pub sb_search_selected: bool,
    pub btn_sb_new: button::State,
    pub sb_new_selected: bool,
    pub btn_split: button::split::State,
    pub split_menu_open: bool,
    pub btn_send: button::State,
    pub btn_pin: button::State,
    pub pin_selected: bool,
    pub btn_disabled: button::State,
    pub btn_loading: button::State,

    pub motion_trigger: button::State,
    pub motion_active: bool,
    pub motion_quick: AnimChannel,
    pub motion_smooth: AnimChannel,
    pub motion_gentle: AnimChannel,
    pub motion_fade_btn: button::State,
    pub motion_fade: Presence,
    pub motion_fade_child: button::State,
    pub motion_anchored_btn: button::State,
    pub motion_anchored: Presence,
    pub motion_anchored_child: button::State,

    pub interact_pad: Interact,
    pub interact_clicks: u32,
    pub focus_demo: FocusDemoState,

    // Live interactive Checkbox specimen states
    pub cb_live_states: [checkbox::State; 3],
    pub cb_live_vals: [CheckState; 3],
    pub cb_list_parent: checkbox::State,
    pub cb_list_items: [checkbox::State; 3],
    pub cb_list_vals: [bool; 3],

    // Tier 2 & Tier 3 live interactive specimens
    pub text_input_demo: TextInputDemoState,
    pub controls_demo: ControlsDemoState,
    pub callout_demo: CalloutDemoState,
    pub scroll_demo: ScrollDemoState,
    pub sticky_demo: StickyViewportDemoState,
    pub overlay_demo: OverlayDemoState,
    pub picker_demo: PickerDemoState,
    pub disclosure_demo: DisclosureDemoState,
    pub composer_demo: ComposerDemoState,
    pub tool_activity_demo: ToolActivityDemoState,
    pub tool_permissions_demo: ToolPermissionsDemoState,
    pub message_bubble_demo: MessageBubbleDemoState,
    pub work_trace_demo: WorkTraceDemoState,
    pub assistant_reply_demo: AssistantReplyDemoState,
    pub turn_minimap_demo: TurnMinimapDemoState,
    pub approval_deck_demo: ApprovalDeckDemoState,
    pub status_banner_demo: StatusBannerDemoState,
    pub threads_demo: ThreadPlaygroundState,

    pub event_log: VecDeque<String>,
}

impl Default for State {
    fn default() -> Self {
        let mut event_log = VecDeque::with_capacity(6);
        event_log.push_front("input -> layout -> paint".to_owned());
        Self {
            scroll_y: 0.0,
            recipe_hovered: None,
            recipe_pressed: None,
            btn_close: button::State::new(),
            btn_variants: [button::State::new(); 6],
            btn_compact: button::State::new(),
            btn_default: button::State::new(),
            btn_copy: button::State::new(),
            btn_shortcut: button::State::new(),
            btn_sb_search: button::State::new(),
            sb_search_selected: false,
            btn_sb_new: button::State::new(),
            sb_new_selected: false,
            btn_split: button::split::State::new(),
            split_menu_open: false,
            btn_send: button::State::new(),
            btn_pin: button::State::new(),
            pin_selected: true,
            btn_disabled: button::State::new(),
            btn_loading: button::State::new(),
            motion_trigger: button::State::new(),
            motion_active: false,
            motion_quick: AnimChannel::settled(0.0),
            motion_smooth: AnimChannel::settled(0.0),
            motion_gentle: AnimChannel::settled(0.0),
            motion_fade_btn: button::State::new(),
            motion_fade: Presence::new(true, PresenceStyle::FADE),
            motion_fade_child: button::State::new(),
            motion_anchored_btn: button::State::new(),
            motion_anchored: Presence::new(true, PresenceStyle::TOAST),
            motion_anchored_child: button::State::new(),
            interact_pad: Interact::new(),
            interact_clicks: 0,
            focus_demo: FocusDemoState::default(),
            cb_live_states: [
                checkbox::State::settled(CheckState::Unchecked),
                checkbox::State::settled(CheckState::Checked),
                checkbox::State::settled(CheckState::Indeterminate),
            ],
            cb_live_vals: [CheckState::Unchecked, CheckState::Checked, CheckState::Indeterminate],
            cb_list_parent: checkbox::State::settled(CheckState::Indeterminate),
            cb_list_items: [
                checkbox::State::settled(CheckState::Checked),
                checkbox::State::settled(CheckState::Checked),
                checkbox::State::settled(CheckState::Unchecked),
            ],
            cb_list_vals: [true, true, false],
            text_input_demo: TextInputDemoState::default(),
            controls_demo: ControlsDemoState::default(),
            callout_demo: CalloutDemoState::default(),
            scroll_demo: ScrollDemoState::default(),
            sticky_demo: StickyViewportDemoState::default(),
            overlay_demo: OverlayDemoState::default(),
            picker_demo: PickerDemoState::default(),
            disclosure_demo: DisclosureDemoState::default(),
            composer_demo: ComposerDemoState::default(),
            tool_activity_demo: ToolActivityDemoState::default(),
            tool_permissions_demo: ToolPermissionsDemoState::default(),
            message_bubble_demo: MessageBubbleDemoState::default(),
            work_trace_demo: WorkTraceDemoState::default(),
            assistant_reply_demo: AssistantReplyDemoState::default(),
            turn_minimap_demo: TurnMinimapDemoState::default(),
            approval_deck_demo: ApprovalDeckDemoState::default(),
            status_banner_demo: StatusBannerDemoState::default(),
            threads_demo: ThreadPlaygroundState::default(),
            event_log,
        }
    }
}

impl State {
    pub fn push_event(&mut self, msg: impl Into<String>) {
        self.event_log.push_front(msg.into());
        while self.event_log.len() > 4 {
            self.event_log.pop_back();
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub select_component: Option<ComponentId>,
    pub close_index: bool,
    /// True when an active specimen inside the Index (such as `Focus & Actions`)
    /// already handled a keyboard gesture (`Tab`, `Esc`, `⌘D`) this frame.
    pub consumed_keyboard: bool,
    /// True when an open floating specimen overlay (such as a left-flipped
    /// cascading submenu or modal dialog) owns the pointer outside `panel_rect`.
    pub occludes_pointer: bool,
    pub effects: FrameEffects,
}

pub struct RecipeChipLayout {
    pub id: ComponentId,
    pub rect: Rect,
    pub label: ShapedText,
    pub is_ingredient: bool,
}

pub struct DesignSectionLayout {
    pub heading: (ShapedText, Pos2),
    pub points_tag: Option<(ShapedText, Pos2)>,
    pub paragraphs: Vec<(ShapedText, Pos2)>,
}

pub struct Layout {
    pub panel_rect: Rect,
    pub scroll_viewport: Rect,
    pub content_h: f32,

    // Header (pinned at top of side panel)
    pub header_rect: Rect,
    pub entry_dot: Pos2,
    pub entry_kicker: (ShapedText, Pos2),
    pub title: (ShapedText, Pos2),
    pub module_path: (ShapedText, Pos2),
    pub tagline: (ShapedText, Pos2),
    pub btn_close: (button::Props<'static>, button::Layout),

    // Scrollable body
    pub from_kicker: (ShapedText, Pos2),
    pub from_chips: Vec<RecipeChipLayout>,
    pub into_kicker: (ShapedText, Pos2),
    pub into_chips: Vec<RecipeChipLayout>,

    pub specimen_well: Rect,
    pub specimen: SpecimenLayout,

    pub notes_divider_y: f32,
    pub design_sections: Vec<DesignSectionLayout>,
    pub snippet_box: Rect,
    pub snippet_lines: Vec<(ShapedText, Pos2)>,
    pub refs_kicker: Option<(ShapedText, Pos2)>,
    pub ref_chips: Vec<(ShapedText, Rect)>,

    // Optional X-Ray footer (only painted when X-Ray is ON)
}

pub struct ButtonSpecimenLayout {
    pub row_labels: Vec<(ShapedText, Pos2)>,
    pub variants: Vec<(button::Props<'static>, button::Layout)>,
    pub compact: (button::Props<'static>, button::Layout),
    pub default_btn: (button::Props<'static>, button::Layout),
    pub copy: (button::Props<'static>, button::Layout),
    pub shortcut: (button::Props<'static>, button::Layout),
    pub patterns_kicker: (ShapedText, Pos2),
    pub sb_search: (button::Props<'static>, button::Layout),
    pub sb_new: (button::Props<'static>, button::Layout),
    pub split_btn: (button::split::Props<'static>, button::split::Layout),
    pub send_pill: (button::Props<'static>, button::Layout),
    pub pin: (button::Props<'static>, button::Layout),
    pub disabled: (button::Props<'static>, button::Layout),
    pub loading: (button::Props<'static>, button::Layout),
    pub focus_preview: (button::Props<'static>, button::Layout),
}

pub struct MotionSpecimenLayout {
    pub trigger: (button::Props<'static>, button::Layout),
    pub fade_btn: (button::Props<'static>, button::Layout),
    pub anchored_btn: (button::Props<'static>, button::Layout),
    pub quick_label: (ShapedText, Pos2),
    pub quick_track: Rect,
    pub smooth_label: (ShapedText, Pos2),
    pub smooth_track: Rect,
    pub gentle_label: (ShapedText, Pos2),
    pub gentle_track: Rect,
    pub fade_caption: (ShapedText, Pos2),
    pub fade_stage: Rect,
    pub fade_card: Rect,
    pub fade_badge: (badge::Props<'static>, badge::Layout),
    pub fade_child_btn: (button::Props<'static>, button::Layout),
    pub anchored_caption: (ShapedText, Pos2),
    pub anchored_stage: Rect,
    pub anchored_card: Rect,
    pub anchored_badge: (badge::Props<'static>, badge::Layout),
    pub anchored_child_btn: (button::Props<'static>, button::Layout),
}

pub struct FocusActionsDemoLayout {
    pub path_rect: Rect,
    pub path_label: ShapedText,
    pub stage_rect: Rect,
    pub tree_card: Rect,
    pub tree_title: (ShapedText, Pos2),
    pub tree_btns: [(button::Props<'static>, button::Layout); 2],
    pub editor_card: Rect,
    pub editor_title: (ShapedText, Pos2),
    pub editor_btns: [(button::Props<'static>, button::Layout); 2],
    pub modal_trigger: (button::Props<'static>, button::Layout),
    pub modal_overlay: Option<FocusDemoModalLayout>,
    pub palette_heading: (ShapedText, Pos2),
    pub palette_rows: Vec<FocusDemoActionRow>,
    pub last_line: (ShapedText, Pos2),
}

pub struct CheckboxSpecimenLayout {
    pub live_kicker: (ShapedText, Pos2),
    pub live_items: [(checkbox::Props<'static>, checkbox::Layout); 3],
    pub matrix_kicker: (ShapedText, Pos2),
    pub matrix_row_labels: [(ShapedText, Pos2); 3],
    pub matrix_cells: Vec<(checkbox::State, checkbox::Props<'static>, checkbox::Layout)>,
    pub checklist_kicker: (ShapedText, Pos2),
    pub checklist_card: Rect,
    pub checklist_divider_y: f32,
    pub checklist_parent: (checkbox::Props<'static>, checkbox::Layout),
    pub checklist_count: (ShapedText, Pos2),
    pub checklist_rows: [(Rect, checkbox::Props<'static>, checkbox::Layout, ShapedText, Pos2); 3],
}

pub struct TextInputSpecimenLayout {
    pub title_kicker: (ShapedText, Pos2),
    pub title_field: text_input::Layout,
    pub search_kicker: (ShapedText, Pos2),
    pub search_field: text_input::Layout,
    pub states_kicker: (ShapedText, Pos2),
    pub error_field: text_input::Layout,
    pub disabled_field: text_input::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct ControlsSpecimenLayout {
    pub sw_kicker: (ShapedText, Pos2),
    pub sw_sync: (switch::Props<'static>, switch::Layout),
    pub sw_compact: (switch::Props<'static>, switch::Layout),
    pub sw_disabled: (switch::Props<'static>, switch::Layout),
    pub seg_kicker: (ShapedText, Pos2),
    pub seg: segmented::Layout,
    pub sl_kicker: (ShapedText, Pos2),
    pub sl: slider::Layout,
    pub chips_kicker: (ShapedText, Pos2),
    pub chips: Vec<(usize, chip::Props<'static>, chip::Layout)>,
    pub chip_reset: Option<(button::Props<'static>, button::Layout)>,
    pub kc_kicker: (ShapedText, Pos2),
    pub kc_static: [(keycap::Props<'static>, keycap::Layout); 3],
    pub kc_rebind_label: (ShapedText, Pos2),
    pub kc_rebind: keycap::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct CalloutSpecimenLayout {
    pub callouts_kicker: (ShapedText, Pos2),
    pub co_tip: (callout::Props<'static>, callout::Layout),
    pub co_warn: (callout::Props<'static>, callout::Layout),
    pub co_danger: (callout::Props<'static>, callout::Layout),
    pub empty_kicker: (ShapedText, Pos2),
    pub empty_card: Rect,
    pub empty: (empty_state::Props<'static>, empty_state::Layout),
    pub toast_kicker: (ShapedText, Pos2),
    pub toast_trigger: (button::Props<'static>, button::Layout),
    pub toast: (toast::Props<'static>, toast::Layout),
    pub sheet_kicker: (ShapedText, Pos2),
    pub sheet: property_sheet::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct ScrollViewSpecimenLayout {
    pub header_meta: (ShapedText, Pos2),
    pub btn_jump_18: (button::Props<'static>, button::Layout),
    pub btn_top: (button::Props<'static>, button::Layout),
    pub frame_rect: Rect,
    pub scroll: scroll::Layout,
    pub rows: Vec<(usize, Rect, ShapedText, Pos2, ShapedText, Pos2)>,
}

pub struct StickyViewportSpecimenLayout {
    pub btn_append: (button::Props<'static>, button::Layout),
    pub btn_reveal: (button::Props<'static>, button::Layout),
    pub header_meta: (ShapedText, Pos2),
    pub frame_rect: Rect,
    pub viewport: sticky_viewport::Layout,
    pub rows: Vec<(usize, Rect, ShapedText, Pos2)>,
    pub status_line: (ShapedText, Pos2),
}

pub struct MessageBubbleSpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub touch_sw: (switch::Props<'static>, switch::Layout),
    pub stage_rect: Rect,
    pub b1: message_bubble::Layout,
    pub b2: message_bubble::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct WorkTraceSpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub mode_seg: segmented::Layout,
    pub stage_card: Rect,
    pub trace: work_trace::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct AssistantReplySpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub mode_seg: segmented::Layout,
    pub touch_sw: (switch::Props<'static>, switch::Layout),
    pub stage_card: Rect,
    pub reply: assistant_reply::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct TurnMinimapSpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub stage_rect: Rect,
    pub active_heading: (ShapedText, Pos2),
    pub active_body: (ShapedText, Pos2),
    pub minimap: turn_minimap::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct ApprovalDeckSpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub reset_btn: (button::Props<'static>, button::Layout),
    pub deck: approval_deck::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct StatusBannerSpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub restore_btn: Option<(button::Props<'static>, button::Layout)>,
    pub queued: Option<status_banner::Layout>,
    pub offline: Option<status_banner::Layout>,
    pub auth: status_banner::Layout,
    pub divider_props: status_banner::divider::Props<'static>,
    pub divider: status_banner::divider::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct ThreadTurnLayout {
    pub key: TurnKey,
    pub top_y: f32,
    pub bubble: message_bubble::Layout,
    pub trace: Option<work_trace::Layout>,
    pub reply: Option<assistant_reply::Layout>,
}

pub struct ThreadInspectorTurnRow {
    pub left: (ShapedText, Pos2),
    pub right: (ShapedText, Pos2),
    pub is_user_origin: bool,
}

pub struct ThreadsSpecimenLayout {
    pub action_kicker: (ShapedText, Pos2),
    pub action_btns: Vec<(button::Props<'static>, button::Layout)>,
    pub transcript_frame: Rect,
    pub viewport_rect: Rect,
    pub transcript_content_h: f32,
    pub viewport: sticky_viewport::Layout,
    pub turns: Vec<ThreadTurnLayout>,
    pub minimap: turn_minimap::Layout,
    pub queued_banner: Option<(TurnKey, status_banner::Layout)>,
    pub approval_deck: Option<approval_deck::Layout>,
    pub inspector_rect: Rect,
    pub inspector_kicker: (ShapedText, Pos2),
    pub scroll_row: (ShapedText, Pos2, ShapedText, Pos2, bool),
    pub stream_row: (ShapedText, Pos2, ShapedText, Pos2),
    pub turns_kicker: (ShapedText, Pos2),
    pub inspector_turns: Vec<ThreadInspectorTurnRow>,
    pub cmds_kicker: (ShapedText, Pos2),
    pub inspector_cmds: Vec<(ThreadCommand, chip::Props<'static>, chip::Layout)>,
    pub history_kicker: (ShapedText, Pos2),
    pub inspector_history: Vec<(ShapedText, Pos2)>,
    pub status_line: (ShapedText, Pos2),
}

pub struct OverlayPopoverDemoLayout {
    pub popover: popover::Layout,
    pub title: (ShapedText, Pos2),
    pub body: (ShapedText, Pos2),
    pub close_btn: (button::Props<'static>, button::Layout),
}

pub struct OverlaySpecimenLayout {
    pub triggers_kicker: (ShapedText, Pos2),
    pub pop_trigger: (button::Props<'static>, button::Layout),
    pub dlg_trigger: (button::Props<'static>, button::Layout),
    pub tip_trigger: (button::Props<'static>, button::Layout),
    pub list_kicker: (ShapedText, Pos2),
    pub list_card: Rect,
    pub list: option_list::Layout,
    pub status_line: (ShapedText, Pos2),
    // Floating overlays painted unclipped at top z-order
    pub overlay_viewport: Rect,
    pub popover: Option<OverlayPopoverDemoLayout>,
    pub dialog: Option<dialog::Layout>,
    pub tooltip: Option<tooltip::Layout>,
}

pub struct PickerSpecimenLayout {
    pub overlay_viewport: Rect,
    pub select_kicker: (ShapedText, Pos2),
    pub model_select: picker::select::Layout,
    pub compact_touch_btn: (button::Props<'static>, button::Layout),
    pub select_summary: (ShapedText, Pos2),
    pub combo_kicker: (ShapedText, Pos2),
    pub combo_trigger: (button::Props<'static>, button::Layout),
    pub combo: Option<picker::combobox::Layout>,
    pub inline_kicker: (ShapedText, Pos2),
    pub slash_input: text_input::Layout,
    pub slash_helper_btn: (button::Props<'static>, button::Layout),
    pub slash_caret: Rect,
    pub slash_picker: Option<picker::inline::Layout>,
    pub status_line: (ShapedText, Pos2),
}

pub struct DisclosureSpecimenLayout {
    pub kicker: (ShapedText, Pos2),
    pub d_settled: disclosure::Layout,
    pub settled_lines: Vec<(ShapedText, Pos2)>,
    pub d_running: disclosure::Layout,
    pub running_line: Option<(ShapedText, Pos2)>,
    pub d_advanced: disclosure::Layout,
    pub advanced_line: Option<(ShapedText, Pos2)>,
    pub status_line: (ShapedText, Pos2),
}

pub struct ComposerSpecimenLayout {
    pub overlay_viewport: Rect,
    pub mode_kicker: (ShapedText, Pos2),
    pub state_seg: segmented::Layout,
    pub agent_seg: segmented::Layout,
    pub restore_att_btn: Option<(button::Props<'static>, button::Layout)>,
    pub composer: composer::Layout,
    pub breakdown_kicker: (ShapedText, Pos2),
    pub breakdown_rows: Vec<(ShapedText, Pos2, ShapedText, Pos2)>,
    pub status_line: (ShapedText, Pos2),
}

pub struct ToolActivitySpecimenLayout {
    pub scenario_kicker: (ShapedText, Pos2),
    pub scenario_seg: segmented::Layout,
    pub step_btn: Option<(button::Props<'static>, button::Layout)>,
    pub reset_btn: Option<(button::Props<'static>, button::Layout)>,
    pub stage_card: Rect,
    pub activity: tool_activity::Layout,
    pub status_line: (ShapedText, Pos2),
}

pub struct ToolPermissionsSpecimenLayout {
    pub controls_kicker: (ShapedText, Pos2),
    pub viewport_seg: segmented::Layout,
    pub admin_switch: (switch::Props<'static>, switch::Layout),
    pub reset_btn: (button::Props<'static>, button::Layout),
    pub summary_line: (ShapedText, Pos2),
    pub stage_frame: Rect,
    pub overlay_viewport: Rect,
    pub matrix: tool_permissions::Layout,
    pub dts_disc: disclosure::Layout,
    pub dts_meta: String,
    pub dts_card: Option<Rect>,
    pub dts_code: Option<(ShapedText, Pos2)>,
    pub status_line: (ShapedText, Pos2),
}

pub enum SpecimenLayout {
    Button(Box<ButtonSpecimenLayout>),
    Checkbox(Box<CheckboxSpecimenLayout>),
    TextInput(Box<TextInputSpecimenLayout>),
    Controls(Box<ControlsSpecimenLayout>),
    Callout(Box<CalloutSpecimenLayout>),
    ScrollView(Box<ScrollViewSpecimenLayout>),
    StickyViewport(Box<StickyViewportSpecimenLayout>),
    Overlay(Box<OverlaySpecimenLayout>),
    Picker(Box<PickerSpecimenLayout>),
    Disclosure(Box<DisclosureSpecimenLayout>),
    Composer(Box<ComposerSpecimenLayout>),
    ToolActivity(Box<ToolActivitySpecimenLayout>),
    ToolPermissions(Box<ToolPermissionsSpecimenLayout>),
    MessageBubble(Box<MessageBubbleSpecimenLayout>),
    WorkTrace(Box<WorkTraceSpecimenLayout>),
    AssistantReply(Box<AssistantReplySpecimenLayout>),
    TurnMinimap(Box<TurnMinimapSpecimenLayout>),
    ApprovalDeck(Box<ApprovalDeckSpecimenLayout>),
    StatusBanner(Box<StatusBannerSpecimenLayout>),
    Threads(Box<ThreadsSpecimenLayout>),
    Color {
        neutral_headers: Vec<(ShapedText, Pos2)>,
        neutral_label: (ShapedText, Pos2),
        neutral_cells: Vec<Rect>,
        hue_headers: Vec<(ShapedText, Pos2)>,
        hue_rows: Vec<(ShapedText, Pos2, Vec<Rect>)>,
        on_solid_glyph: ShapedText,
    },
    Space {
        bars: Vec<(ShapedText, Rect, Rect)>,
        radii_boxes: Vec<(ShapedText, ShapedText, Rect, f32)>,
    },
    Typography {
        rows: Vec<(ShapedText, ShapedText, Pos2, Pos2)>,
    },
    Icon {
        chrome_kicker: (ShapedText, Pos2),
        chrome_cells: Vec<(Rect, &'static str, ShapedText)>,
        object_kicker: (ShapedText, Pos2),
        object_cells: Vec<(Rect, FileIcon, ShapedText)>,
    },
    Surface {
        grounds_kicker: (ShapedText, Pos2),
        grounds_strip: Rect,
        grounds: Vec<(Rect, ShapedText, ShapedText, SurfaceGround)>,
        elev_kicker: (ShapedText, Pos2),
        elev_stage: Rect,
        elev_cards: Vec<(Rect, ShapedText, ShapedText, bool)>,
    },
    Motion(Box<MotionSpecimenLayout>),
    LayoutDemo {
        budget: Rect,
        row_rects: Vec<(Rect, ShapedText)>,
        col_rects: Vec<(Rect, ShapedText)>,
    },
    InteractDemo {
        pad_rect: Rect,
        pad_label: ShapedText,
        stats_line: (ShapedText, Pos2),
    },
    FocusActionsDemo(Box<FocusActionsDemoLayout>),
    Status {
        badges: Vec<(badge::Props<'static>, badge::Layout)>,
        progress_rects: Vec<(ShapedText, Pos2, Rect, f32, status::Tone)>,
        spinner_center: Pos2,
        spinner_label: (ShapedText, Pos2),
        status_dots: Vec<(Pos2, status::Tone)>,
        status_dots_label: (ShapedText, Pos2),
    },
    Planned {
        title: (ShapedText, Pos2),
        rows: Vec<(ShapedText, badge::Props<'static>, badge::Layout, Pos2)>,
    },
}

pub struct FocusDemoModalLayout {
    pub card: Rect,
    pub title: (ShapedText, Pos2),
    pub subtitle: (ShapedText, Pos2),
    pub btns: [(button::Props<'static>, button::Layout); 2],
}

pub struct FocusDemoActionRow {
    pub action: ActionId,
    pub is_innermost: bool,
    pub rect: Rect,
    pub scope: (ShapedText, Pos2),
    pub title: (ShapedText, Pos2),
    pub shortcut: Option<(ShapedText, Pos2)>,
}

const COMPOSER_STATES: [&str; 5] = ["Idle", "Draft", "Code", "Running", "Queue"];
const COMPOSER_AGENTS: [&str; 2] = ["Lockbook", "Harness"];
const TOOL_SCENARIOS: [&str; 4] = ["In-Flight 4×", "Settled", "TS Script", "Barrier"];
const WORK_TRACE_MODES: [&str; 2] = ["Running", "Settled"];
const REPLY_MODES: [&str; 3] = ["Complete", "With Error", "Streaming"];
const STICKY_ROW_H: f32 = 34.0;
const STICKY_VIEWPORT_H: f32 = 196.0;

const MINIMAP_MARKS: [turn_minimap::TurnMark<'static>; 7] = [
    turn_minimap::TurnMark::new(0, "Summarize Q4 sync architecture notes").meta("9:01 AM").weight(1.0),
    turn_minimap::TurnMark::new(1, "Compare conflict resolution strategies across desktop & mobile").meta("9:04 AM").weight(1.8),
    turn_minimap::TurnMark::new(2, "Draft the sandboxed TypeScript runner schema").meta("9:08 AM").weight(1.4),
    turn_minimap::TurnMark::new(3, "Implement StickyViewport with zero-bounce single-frame settle").meta("9:11 AM").weight(1.2),
    turn_minimap::TurnMark::new(4, "Add right-aligned MessageBubble with hover Copy/Edit/Fork").meta("9:14 AM").weight(1.0),
    turn_minimap::TurnMark::new(5, "Wire TurnMinimap radial hover reach and preview popover").meta("9:17 AM").weight(1.6).running(true),
    turn_minimap::TurnMark::new(6, "Verify light/dark and High Contrast rendering").meta("9:20 AM").weight(1.0),
];

fn work_trace_steps(mode_idx: usize) -> Vec<work_trace::Step<'static>> {
    if mode_idx == 0 {
        vec![
            work_trace::Step::tool_call("Read", "/engineering/q4/sync-architecture.md", work_trace::StepStatus::Done)
                .icon(phosphor::FILE_TEXT)
                .duration("18 ms")
                .detail_text("read 142 lines · checksum ok"),
            work_trace::Step::subagent("Researcher", "Audit retry backoff & conflict logs", work_trace::StepStatus::Running)
                .duration("3 tools"),
            work_trace::Step::remark("Comparing vector-clock merges against last-write-wins before proposing edits."),
        ]
    } else {
        vec![
            work_trace::Step::tool_call("Read", "/engineering/q4/sync-architecture.md", work_trace::StepStatus::Done)
                .icon(phosphor::FILE_TEXT)
                .duration("18 ms")
                .detail_text("read 142 lines · checksum ok"),
            work_trace::Step::tool_call("Searched", "INDEX_TTL search cache", work_trace::StepStatus::Done)
                .icon(phosphor::SEARCH)
                .duration("29 ms")
                .detail_text("3 matches in /engineering/rfcs/015-ts-runner.md"),
            work_trace::Step::subagent("Researcher", "Audited retry backoff & conflict logs", work_trace::StepStatus::Done)
                .duration("1.4 s"),
            work_trace::Step::remark("All invariants verified; drafting final summary."),
        ]
    }
}

fn approval_deck_props(queue_idx: usize) -> approval_deck::Props<'static> {
    match queue_idx % 3 {
        0 => approval_deck::Props::new("Edit note")
            .scope("/engineering/q4/sync-architecture.md")
            .icon(phosphor::PENCIL)
            .queue(0, 3)
            .code_preview_text("- const TTL_SECS = 15;\n+ const TTL_SECS = 30; // avoid cold index churn")
            .allow_always_label("Allow folder"),
        1 => approval_deck::Props::new("Share folder")
            .scope("/engineering/rfcs → @sam (Read)")
            .icon(phosphor::CHATS)
            .queue(1, 3)
            .allow_always_label("Allow always"),
        _ => approval_deck::Props::new("Delete note")
            .scope("/engineering/drafts/old-notes.md")
            .icon(phosphor::TRASH)
            .queue(2, 3)
            .code_preview_text("await lb.delete(\"/engineering/drafts/old-notes.md\");"),
    }
}

fn message_bubble_props_1(touch_reveal: bool) -> message_bubble::Props<'static> {
    message_bubble::Props::new(vec2(0.0, 0.0))
        .sender("You")
        .timestamp("9:14 AM")
        .preview_text("Compare our Q4 sync architecture notes and list the key latency bottlenecks.")
        .touch_reveal(touch_reveal)
}

fn message_bubble_props_2(touch_reveal: bool) -> message_bubble::Props<'static> {
    message_bubble::Props::new(vec2(0.0, 0.0))
        .timestamp("Edited · 9:16 AM")
        .preview_text("Can you check High Contrast borders too?")
        .touch_reveal(touch_reveal)
}

fn assistant_reply_props(mode_idx: usize, touch_reveal: bool) -> assistant_reply::Props<'static> {
    let base = assistant_reply::Props::new(0.0)
        .preview_text("The Q4 sync benchmark shows p99 latency dropped from 210 ms to 147.6 ms after batching metadata reads through Promise.all. Remaining spikes trace back to cold search-index rebuilds every 15s.")
        .touch_reveal(touch_reveal);
    match mode_idx {
        0 => base.timestamp("9:14 AM"),
        1 => base
            .error(
                "Response interrupted",
                Some("Upstream stream closed before the final paragraph finished."),
                Some("Retry"),
            )
            .timestamp("9:14 AM"),
        _ => base.streaming(true),
    }
}

fn status_queued_props() -> status_banner::Props<'static> {
    status_banner::Props::queued("Also include the 30-second search cache TTL rationale.")
}

fn status_offline_props() -> status_banner::Props<'static> {
    status_banner::Props::notice(status::Tone::Warning, "Offline — 2 messages waiting to send")
        .detail("Changes stay local and will send automatically once reconnected.")
        .primary_action("Retry")
        .dismissible(true)
}

fn status_auth_props() -> status_banner::Props<'static> {
    status_banner::Props::notice(status::Tone::Danger, "Provider session expired")
        .detail("Sign in again to continue streaming agent turns.")
        .primary_action("Sign in")
}

const COMPOSER_ATT_CHIPS: [composer::AttachmentChip<'static>; 2] = [
    composer::AttachmentChip { id: 1, label: "sync-architecture.md", icon: phosphor::FILE_TEXT },
    composer::AttachmentChip { id: 2, label: "q4-metrics.csv", icon: phosphor::CODE },
];

const TS_SCRIPT_SAMPLE: &str = "const hits = await lb.search(\"p99_ms\", \"/engineering/q4\");\nconst notes = await Promise.all(hits.map(h => lb.read(h.path)));\nconst vals = notes.map(n => Number(n.match(/p99_ms:\\s*([\\d.]+)/)?.[1]));\nreturn { count: vals.length, mean_p99_ms: mean(vals) };";

const TS_OUTPUT_ROWS: [(&str, &str); 4] = [
    ("Matching notes", "10 notes (20 decoys skipped)"),
    ("Mean p99 latency", "147.6 ms"),
    ("Parallel fan-out", "10× Promise.all · 12 calls"),
    ("Sandbox runtime", "0.71 ms"),
];

fn composer_capabilities(d: &ComposerDemoState) -> [composer::ToolCapability; 3] {
    [
        composer::ToolCapability {
            id: 1,
            label: "Web search",
            detail: "Look up live docs and references",
            enabled: d.web_search_on,
        },
        composer::ToolCapability {
            id: 2,
            label: "Auto-attach embeds",
            detail: "Import referenced local media on settle",
            enabled: d.auto_attach_on,
        },
        composer::ToolCapability {
            id: 3,
            label: "Git checkpoint",
            detail: "Capture a diff snapshot when a turn settles",
            enabled: d.git_checkpoint_on,
        },
    ]
}

fn composer_model_items(agent_idx: usize, selected: usize) -> Vec<option_list::Item<'static>> {
    if agent_idx == 0 {
        vec![
            option_list::Item::Header("CHATGPT"),
            option_list::Item::Option(option_list::OptionRow::new(1, "GPT-5.4").checked(selected == 1)),
            option_list::Item::Option(option_list::OptionRow::new(2, "GPT-5.3 Codex").checked(selected == 2)),
            option_list::Item::Separator,
            option_list::Item::Header("ANTHROPIC"),
            option_list::Item::Option(option_list::OptionRow::new(3, "Claude Sonnet 4.6").checked(selected == 3)),
            option_list::Item::Option(option_list::OptionRow::new(4, "Claude Opus 4.6").checked(selected == 4)),
        ]
    } else {
        vec![
            option_list::Item::Header("CLAUDE CODE"),
            option_list::Item::Option(option_list::OptionRow::new(3, "Claude Sonnet 4.6").checked(selected == 3)),
            option_list::Item::Option(option_list::OptionRow::new(4, "Claude Opus 4.6").checked(selected == 4)),
        ]
    }
}

fn composer_model_name(selected: usize) -> &'static str {
    match selected {
        1 => "GPT-5.4",
        2 => "GPT-5.3 Codex",
        3 => "Sonnet 4.6",
        4 => "Opus 4.6",
        _ => "GPT-5.4",
    }
}

fn composer_scope_items(agent_idx: usize, selected: usize) -> Vec<option_list::Item<'static>> {
    if agent_idx == 0 {
        vec![
            option_list::Item::Header("VAULT PERMISSIONS"),
            option_list::Item::Option(
                option_list::OptionRow::new(1, "Ask on new folder")
                    .icon(phosphor::LOCK_SIMPLE)
                    .checked(selected == 1),
            ),
            option_list::Item::Option(
                option_list::OptionRow::new(2, "Current folder only")
                    .icon(phosphor::FOLDER)
                    .checked(selected == 2),
            ),
        ]
    } else {
        vec![
            option_list::Item::Header("HARNESS PERMISSIONS"),
            option_list::Item::Option(
                option_list::OptionRow::new(1, "Default permissions").checked(selected == 1),
            ),
            option_list::Item::Option(
                option_list::OptionRow::new(2, "Accept edits").checked(selected == 2),
            ),
            option_list::Item::Separator,
            option_list::Item::Header("WORKSPACE"),
            option_list::Item::Option(
                option_list::OptionRow::new(3, "New worktree · lockbook")
                    .icon(phosphor::GIT_BRANCH)
                    .checked(selected == 3),
            ),
        ]
    }
}

fn build_composer_props<'a>(
    d: &ComposerDemoState,
    models: &'a [option_list::Item<'a>],
    caps: &'a [composer::ToolCapability],
    scopes: &'a [option_list::Item<'a>],
    overlay_viewport: Rect,
) -> composer::Props<'a> {
    let agent_mode = if d.agent_idx == 0 {
        composer::AgentMode::Lockbook
    } else {
        composer::AgentMode::CodingHarness
    };
    let (draft, code_fence_active, action_mode) = match d.state_idx {
        0 => ("", false, composer::ActionMode::IdleEmpty),
        1 => (
            "Compare our Q4 sync architecture notes and summarize p99 latency.",
            false,
            composer::ActionMode::IdleReady,
        ),
        2 => (
            "```rust\nassert_eq!(winner_device(&lines), Some(\"macbook\"));",
            true,
            composer::ActionMode::IdleReady,
        ),
        3 => ("", false, composer::ActionMode::RunningEmpty),
        _ => (
            "Also include the 30-second search cache TTL rationale.",
            false,
            composer::ActionMode::RunningQueued,
        ),
    };
    let (scope_label, scope_icon) = if d.agent_idx == 0 {
        ("Vault access", Some(phosphor::LOCK_SIMPLE))
    } else if d.selected_scope == 3 {
        ("lockbook · worktree", Some(phosphor::GIT_BRANCH))
    } else {
        ("Default · lockbook", Some(phosphor::FOLDER))
    };
    let attachments: &[composer::AttachmentChip<'static>] =
        if d.show_attachments { &COMPOSER_ATT_CHIPS } else { &[] };
    composer::Props {
        agent_mode,
        draft,
        placeholder: "Message this thread",
        code_fence_active,
        attachments,
        model_label: composer_model_name(d.selected_model),
        effort_label: Some(EFFORT_STEPS[d.effort]),
        model_items: models,
        effort_steps: &EFFORT_STEPS,
        selected_effort: d.effort,
        ultrafast: d.ultrafast,
        capabilities: caps,
        scope_label,
        scope_icon,
        scope_items: scopes,
        action_mode,
        overlay_viewport,
    }
}

fn tool_activity_items(d: &ToolActivityDemoState) -> Vec<tool_activity::ToolCallItem<'static>> {
    use tool_activity::{CallStatus, ToolCallItem};
    match d.scenario_idx {
        0 => {
            let lane = |idx: usize, active_verb: &'static str, done_verb: &'static str, target: &'static str, dur: &'static str| {
                if idx < d.settled_lanes {
                    ToolCallItem::new(done_verb, target, CallStatus::Done).duration(dur)
                } else {
                    ToolCallItem::new(active_verb, target, CallStatus::Running).duration("…")
                }
            };
            vec![
                lane(0, "Reading", "Read", "/engineering/q4/sync-architecture.md", "18 ms"),
                lane(1, "Reading", "Read", "/engineering/q4/conflict-resolution.md", "24 ms"),
                lane(2, "Searching", "Searched", "INDEX_TTL search cache", "31 ms"),
                lane(3, "Listing", "Listed", "/engineering/rfcs", "42 ms"),
            ]
        }
        1 => vec![
            ToolCallItem::new("Read", "/engineering/q4/sync-architecture.md", CallStatus::Done)
                .duration("18 ms"),
            ToolCallItem::new("Read", "/engineering/q4/conflict-resolution.md", CallStatus::Done)
                .duration("24 ms"),
            ToolCallItem::new("Searched", "INDEX_TTL search cache", CallStatus::Done)
                .duration("31 ms"),
            ToolCallItem::new("Listed", "/engineering/rfcs", CallStatus::Done)
                .duration("42 ms"),
        ],
        2 => vec![ToolCallItem::new(
            "Ran script",
            "Promise.all(10 notes) → /reports/q4-latency.md",
            CallStatus::Done,
        )
        .duration("0.71 ms")
        .script(TS_SCRIPT_SAMPLE)
        .output_rows(&TS_OUTPUT_ROWS)],
        _ => vec![
            ToolCallItem::new("Read", "/engineering/q4/sync-architecture.md", CallStatus::Done)
                .duration("18 ms"),
            ToolCallItem::new("Searched", "INDEX_TTL search cache", CallStatus::Done)
                .duration("29 ms"),
            ToolCallItem::new("Reading", "/engineering/rfcs/015-ts-runner.md", CallStatus::Running)
                .duration("…"),
        ],
    }
}

fn build_tool_activity_props<'a>(
    d: &ToolActivityDemoState,
    items: &'a [tool_activity::ToolCallItem<'a>],
) -> tool_activity::Props<'a> {
    match d.scenario_idx {
        0 => {
            let still_running = d.settled_lanes < 4;
            let header = if still_running { "Working for 6s" } else { "Worked for 6s" };
            let mut p = tool_activity::Props::new(header, items)
                .running(still_running)
                .parallel_rail(true);
            if !still_running {
                p = p.turn_meta("2:41 PM").batch(
                    "4 tool calls",
                    Some("Read 2, Searched 1, Listed 1"),
                    Some("82 ms · 4×"),
                );
            }
            p
        }
        1 => tool_activity::Props::new("Worked for 10s", items)
            .turn_meta("2:41 PM")
            .batch(
                "4 tool calls",
                Some("Read 2, Searched 1, Listed 1"),
                Some("82 ms · 4×"),
            ),
        2 => tool_activity::Props::new("Worked for 11s", items)
            .turn_meta("2:41 PM")
            .parallel_rail(false),
        _ => tool_activity::Props::new("Working for 4s", items)
            .running(true)
            .parallel_rail(true)
            .batch_meta_only("3 reads in parallel")
            .barrier_item(
                tool_activity::ToolCallItem::new(
                    "Edit",
                    "/reports/q4-latency-summary.md",
                    tool_activity::CallStatus::WaitingApproval,
                )
                .duration("queued"),
            ),
    }
}

const EFFORT_STEPS: [&str; 4] = ["Low", "Medium", "High", "Max"];
const SEG_LABELS: [&str; 3] = ["Grid", "List", "Gallery"];
const SEG_ICONS: [Option<&'static str>; 3] = [
    Some(phosphor::FOLDERS),
    Some(phosphor::LIST),
    Some(phosphor::IMAGE_SQUARE),
];
const DISMISS_TAGS: [&str; 3] = ["draft", "pinned", "shared"];
const SCROLL_ITEM_COUNT: usize = 24;
const SCROLL_ROW_H: f32 = 34.0;
const SCROLL_VIEWPORT_H: f32 = 196.0;

fn property_sheet_rows() -> [property_sheet::Row<'static>; 4] {
    [
        property_sheet::Row::new("Status", "Synced")
            .tone(status::Tone::Success)
            .section("DOCUMENT"),
        property_sheet::Row::new("File ID", "f8a2-9c10").copyable(true),
        property_sheet::Row::new("Path", "/notes/roadmap.md").copyable(true),
        property_sheet::Row::new("Size", "14.2 KB"),
    ]
}

fn overlay_option_items(selected_id: usize) -> Vec<option_list::Item<'static>> {
    vec![
        option_list::Item::Separator, // Auto-normalized away
        option_list::Item::Header("ACTIONS"),
        option_list::Item::Option(
            option_list::OptionRow::new(1, "New note")
                .icon(phosphor::NOTE_PENCIL)
                .checked(selected_id == 1)
                .trailing_keycap("⌘N"),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(2, "Search vault")
                .icon(phosphor::SEARCH)
                .checked(selected_id == 2)
                .trailing_keycap("⌘F"),
        ),
        option_list::Item::Separator,
        option_list::Item::Separator, // Consecutive separator auto-collapsed
        option_list::Item::Header("NAVIGATION"),
        option_list::Item::Option(
            option_list::OptionRow::new(3, "Threads")
                .icon(phosphor::CHATS)
                .checked(selected_id == 3)
                .trailing_badge("Beta", status::Tone::Accent),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(4, "Locked archive")
                .icon(phosphor::LOCK_SIMPLE)
                .disabled(true),
        ),
        option_list::Item::Separator,
        option_list::Item::Option(
            option_list::OptionRow::new(5, "Delete note")
                .icon(phosphor::TRASH)
                .danger(true),
        ),
        option_list::Item::Separator, // Trailing separator auto-normalized away
    ]
}

fn picker_model_name(id: usize) -> &'static str {
    match id {
        1 => "Claude Sonnet 4.6",
        2 => "Claude Opus 4.6",
        3 => "GPT-5.4",
        101 => "Gemini 2.5 Pro",
        102 => "o3-mini",
        103 => "Local Llama 4",
        _ => "Claude Sonnet 4.6",
    }
}

fn picker_model_items(selected_id: usize) -> Vec<option_list::Item<'static>> {
    vec![
        option_list::Item::Header("MODELS"),
        option_list::Item::Option(
            option_list::OptionRow::new(1, "Claude Sonnet 4.6")
                .checked(selected_id == 1)
                .trailing_badge("Default", status::Tone::Accent),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(2, "Claude Opus 4.6")
                .checked(selected_id == 2)
                .trailing_detail("Deep"),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(3, "GPT-5.4")
                .checked(selected_id == 3)
                .trailing_detail("Fast"),
        ),
        option_list::Item::Separator,
        option_list::Item::Option(
            option_list::OptionRow::new(99, "More models")
                .has_submenu(true)
                .selected(matches!(selected_id, 101..=103)),
        ),
    ]
}

fn picker_submenu_items(selected_id: usize) -> Vec<option_list::Item<'static>> {
    vec![
        option_list::Item::Option(
            option_list::OptionRow::new(101, "Gemini 2.5 Pro")
                .checked(selected_id == 101)
                .trailing_detail("2M ctx"),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(102, "o3-mini")
                .checked(selected_id == 102)
                .trailing_detail("Reason"),
        ),
        option_list::Item::Option(
            option_list::OptionRow::new(103, "Local Llama 4")
                .checked(selected_id == 103)
                .trailing_detail("Offline"),
        ),
    ]
}

const PICKER_COMBO_ITEMS: &[picker::combobox::Item<'static>] = &[
    picker::combobox::Item::new(1, "Roadmap")
        .section("FOLDERS")
        .icon(phosphor::FOLDER)
        .subtitle("/work/roadmap")
        .keywords(&["plan", "q4", "milestones"]),
    picker::combobox::Item::new(2, "Design System")
        .section("FOLDERS")
        .icon(phosphor::PALETTE)
        .subtitle("/work/lb-ui")
        .keywords(&["tokens", "ui", "components"]),
    picker::combobox::Item::new(3, "Journal")
        .section("FOLDERS")
        .icon(phosphor::NOTE_PENCIL)
        .subtitle("/personal/journal")
        .keywords(&["daily", "notes"]),
    picker::combobox::Item::new(4, "New Folder")
        .section("COMMANDS")
        .icon(phosphor::FOLDER_PLUS)
        .trailing_keycap("⇧⌘N")
        .keywords(&["create", "dir"]),
    picker::combobox::Item::new(5, "Toggle Theme")
        .section("COMMANDS")
        .icon(phosphor::PALETTE)
        .trailing_keycap("M")
        .keywords(&["dark", "light", "mode"]),
    picker::combobox::Item::new(6, "Sync Vault Now")
        .section("COMMANDS")
        .icon(phosphor::ARROWS_CLOCKWISE)
        .trailing_keycap("⌘R")
        .keywords(&["refresh", "cloud"]),
];

const PICKER_SLASH_ITEMS: &[picker::inline::InlineItem<'static>] = &[
    picker::inline::InlineItem::new(1, "Table")
        .section("INSERT")
        .icon(phosphor::TABLE)
        .subtitle("Markdown grid")
        .keywords(&["tab", "grid", "columns"])
        .trailing_keycap("⌘T"),
    picker::inline::InlineItem::new(2, "Callout")
        .section("INSERT")
        .icon(phosphor::LIGHTBULB)
        .subtitle("Accent-rail note")
        .keywords(&["call", "alert", "tip", "warning"]),
    picker::inline::InlineItem::new(3, "Code block")
        .section("INSERT")
        .icon(phosphor::CODE_BLOCK)
        .subtitle("Syntax-highlighted fence")
        .keywords(&["code", "snippet", "rust"]),
    picker::inline::InlineItem::new(4, "Clear thread")
        .section("THREAD")
        .icon(phosphor::TRASH)
        .subtitle("Reset session boundary")
        .keywords(&["clear", "reset"]),
    picker::inline::InlineItem::new(5, "Plan mode")
        .section("THREAD")
        .icon(phosphor::LIST_DASHES)
        .subtitle("Step-by-step architecture")
        .keywords(&["plan", "spec", "design"]),
];

fn picker_slash_replacement(id: usize) -> &'static str {
    match id {
        1 => "/table ",
        2 => "/callout ",
        3 => "/code ",
        4 => "/clear ",
        5 => "/plan ",
        _ => "",
    }
}

/// Extract trailing `/query` token if cursor sits inside a slash command at the end of `text`.
fn extract_slash_query(text: &str) -> Option<(usize, &str)> {
    let slash_pos = text.rfind('/')?;
    if slash_pos > 0 {
        let prev = text[..slash_pos].chars().next_back()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let after = &text[slash_pos + 1..];
    if after.chars().any(char::is_whitespace) {
        return None;
    }
    Some((slash_pos, after))
}

fn text_input_title_props() -> text_input::Props<'static> {
    text_input::Props::new("Note title…")
        .leading_icon(phosphor::NOTE_PENCIL)
        .clearable(true)
        .trailing_hint("⌘N")
}

fn text_input_search_props() -> text_input::Props<'static> {
    text_input::Props::search("Search vault…").trailing_hint("⌘K")
}

fn text_input_error_props(has_slash: bool) -> text_input::Props<'static> {
    text_input::Props::new("File name…")
        .clearable(true)
        .error(has_slash.then_some("File name cannot contain '/'"))
}

fn text_input_disabled_props() -> text_input::Props<'static> {
    text_input::Props::new("Disabled field").disabled(true)
}

fn overlay_dialog_props(viewport: Rect) -> dialog::Props<'static> {
    dialog::Props::new("Archive thread?", "Archive", viewport)
        .subtitle("Archived threads stay searchable and can be restored anytime.")
        .danger(true)
        .max_width(360.0)
}

fn overlay_tooltip_props(anchor: Rect, viewport: Rect) -> tooltip::Props<'static> {
    tooltip::Props::new("Toggle Inspector", anchor, viewport).shortcut("⌘I")
}

    /// **Phase 1 — Input (`&mut State`)**.
    pub fn handle_input(
        state: &mut State,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut out = Output::default();
        let Some(lay) = layout else {
            return out;
        };

        // 0. Front-to-back floating overlays inside specimens (Dialog, Popover, Select, Combobox, Inline).
        //    Run BEFORE close button, panel scroll, and underlying widgets so overlays never clip or fight!
        let mut overlay_occludes_pointer = false;
        let mut overlay_handled_select = false;
        let mut overlay_handled_combo = false;
        let mut overlay_handled_composer = false;
        let mut overlay_handled_tp = false;
        let mut slash_input_override: Option<FrameInput> = None;

        match &lay.specimen {
            SpecimenLayout::Overlay(ov) => {
                if state.overlay_demo.dlg.is_open() {
                    let d_props = overlay_dialog_props(ov.overlay_viewport);
                    let d_out = dialog::handle_input(
                        &mut state.overlay_demo.dlg,
                        &d_props,
                        ov.dialog.as_ref(),
                        input,
                    );
                    out.effects.merge(d_out.effects);
                    overlay_occludes_pointer |= d_out.occludes_pointer;
                    out.consumed_keyboard |= d_out.consumed_keyboard;
                    if d_out.confirmed {
                        state.overlay_demo.last_event = "Dialog -> Confirmed Archive (focus restored)".to_owned();
                        state.push_event("Dialog confirmed");
                    } else if d_out.cancelled {
                        state.overlay_demo.last_event = "Dialog -> Cancelled (focus restored)".to_owned();
                        state.push_event("Dialog cancelled");
                    }
                } else if state.overlay_demo.pop.is_open() {
                    let mut closed_by_btn = false;
                    if let Some(pop_demo) = &ov.popover {
                        let b_out = button::handle_input(
                            &mut state.overlay_demo.pop_close_btn,
                            &pop_demo.close_btn.0,
                            Some(&pop_demo.close_btn.1),
                            input,
                        );
                        out.effects.merge(b_out.effects);
                        if b_out.clicked {
                            state.overlay_demo.pop.close(input.time);
                            closed_by_btn = true;
                            overlay_occludes_pointer = true;
                            state.overlay_demo.last_event = "Popover -> Dismissed via action".to_owned();
                            state.push_event("Popover closed");
                        }
                        if !closed_by_btn {
                            let pop_lay = &pop_demo.popover;
                            let pop_props = popover::Props::new(
                                popover::Anchor::above(ov.pop_trigger.1.rect),
                                BoxSize::new(pop_lay.content_rect.width(), pop_lay.content_rect.height()),
                                ov.overlay_viewport,
                            );
                            let p_out = popover::handle_input(
                                &mut state.overlay_demo.pop,
                                &pop_props,
                                Some(pop_lay),
                                input,
                            );
                            out.effects.merge(p_out.effects);
                            overlay_occludes_pointer |= p_out.occludes_pointer;
                            out.consumed_keyboard |= p_out.consumed_keyboard;
                            if p_out.dismissed {
                                state.overlay_demo.last_event = "Popover -> Dismissed (restore_focus)".to_owned();
                                state.push_event("Popover dismissed");
                            }
                        }
                    }
                }
            }
            SpecimenLayout::Picker(pk) => {
                if state.picker_demo.model_select.is_open() {
                    overlay_handled_select = true;
                    let root_items = picker_model_items(state.picker_demo.selected_model);
                    let sub_items = picker_submenu_items(state.picker_demo.selected_model);
                    let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                        .selected(state.picker_demo.effort)
                        .action(phosphor::LIGHTNING, "Ultrafast", state.picker_demo.ultrafast);
                    let trig_props = button::Props::secondary(picker_model_name(state.picker_demo.selected_model))
                        .compact()
                        .trailing_icon(phosphor::CARET_DOWN);
                    let sel_props = picker::select::Props::new(trig_props, &root_items, pk.overlay_viewport)
                        .slider(sl_props)
                        .submenu(picker::select::Submenu::new(99, "Models", &sub_items).width(196.0))
                        .menu_width(268.0)
                        .compact_touch(state.picker_demo.compact_touch);
                    let s_out = picker::select::handle_input(
                        &mut state.picker_demo.model_select,
                        &sel_props,
                        Some(&pk.model_select),
                        input,
                    );
                    out.effects.merge(s_out.effects);
                    overlay_occludes_pointer |= s_out.occludes_pointer;
                    out.consumed_keyboard |= s_out.consumed_keyboard;
                    if let Some(id) = s_out.selected_id {
                        state.picker_demo.selected_model = id;
                        let name = picker_model_name(id);
                        state.picker_demo.last_event = format!("Select -> {name}");
                        state.push_event(format!("Model -> {name}"));
                    }
                    if let Some(step) = s_out.slider_selected {
                        state.picker_demo.effort = step;
                        state.picker_demo.last_event = format!("Effort -> {}", EFFORT_STEPS[step]);
                    }
                    if s_out.slider_action_toggled {
                        state.picker_demo.ultrafast = !state.picker_demo.ultrafast;
                        state.picker_demo.last_event = format!("Ultrafast -> {}", state.picker_demo.ultrafast);
                    }
                } else if state.picker_demo.combo.is_open() {
                    overlay_handled_combo = true;
                    let cb_props = picker::combobox::Props::new(
                        popover::Anchor::below(pk.combo_trigger.1.rect),
                        "Filter folders & commands…",
                        PICKER_COMBO_ITEMS,
                        pk.overlay_viewport,
                    )
                    .width(pk.combo_trigger.1.rect.width())
                    .max_list_height(210.0);
                    let c_out = picker::combobox::handle_input(
                        &mut state.picker_demo.combo,
                        &cb_props,
                        pk.combo.as_ref(),
                        input,
                    );
                    out.effects.merge(c_out.effects);
                    overlay_occludes_pointer |= c_out.occludes_pointer;
                    out.consumed_keyboard |= c_out.consumed_keyboard;
                    if let Some(id) = c_out.activated {
                        let lbl = PICKER_COMBO_ITEMS
                            .iter()
                            .find(|it| it.id == id)
                            .map_or("Item", |it| it.label);
                        state.picker_demo.last_combo = lbl.to_owned();
                        state.picker_demo.last_event = format!("Combobox -> {lbl}");
                        state.push_event(format!("Combobox -> {lbl}"));
                    } else if c_out.dismissed {
                        state.picker_demo.last_event = "Combobox -> Dismissed".to_owned();
                    }
                } else if state.picker_demo.slash_picker.is_open() {
                    let slash_q = extract_slash_query(&state.picker_demo.slash_input.text)
                        .map_or("", |(_, q)| q)
                        .to_owned();
                    let in_props = picker::inline::Props::new(
                        pk.slash_caret,
                        &slash_q,
                        PICKER_SLASH_ITEMS,
                        pk.overlay_viewport,
                    )
                    .width(268.0)
                    .max_height(210.0);
                    let i_out = picker::inline::handle_input(
                        &mut state.picker_demo.slash_picker,
                        &in_props,
                        pk.slash_picker.as_ref(),
                        input,
                    );
                    out.effects.merge(i_out.effects);
                    overlay_occludes_pointer |= i_out.occludes_pointer;
                    out.consumed_keyboard |= i_out.consumed_keyboard;
                    if let Some(id) = i_out.accepted {
                        let repl = picker_slash_replacement(id);
                        if let Some((slash_pos, _)) = extract_slash_query(&state.picker_demo.slash_input.text) {
                            let mut next = state.picker_demo.slash_input.text[..slash_pos].to_owned();
                            next.push_str(repl);
                            state.picker_demo.slash_input.set_text(next);
                            state.picker_demo.slash_input.focus(input.time);
                        }
                        let lbl = PICKER_SLASH_ITEMS
                            .iter()
                            .find(|it| it.id == id)
                            .map_or("Command", |it| it.label);
                        state.picker_demo.last_event = format!("Inline / -> {lbl}");
                        state.push_event(format!("Slash -> {lbl}"));
                    } else if i_out.dismissed {
                        state.picker_demo.last_event = "Inline / -> Dismissed (focus kept)".to_owned();
                    }
                    if i_out.consumed_keyboard {
                        slash_input_override = Some(picker::inline::strip_consumed_keys(input));
                    }
                }
            }
            SpecimenLayout::Composer(comp) if state.composer_demo.composer.has_open_overlay() => {
                overlay_handled_composer = true;
                let d = &mut state.composer_demo;
                let models = composer_model_items(d.agent_idx, d.selected_model);
                let caps = composer_capabilities(d);
                let scopes = composer_scope_items(d.agent_idx, d.selected_scope);
                let c_props = build_composer_props(d, &models, &caps, &scopes, comp.overlay_viewport);
                let c_out = composer::handle_input(&mut d.composer, &c_props, Some(&comp.composer), input);
                out.effects.merge(c_out.effects);
                overlay_occludes_pointer |= c_out.occludes_pointer;
                if let Some(m_id) = c_out.selected_model {
                    d.selected_model = m_id;
                    d.last_event = format!("Model -> {}", composer_model_name(m_id));
                }
                if let Some(e) = c_out.selected_effort {
                    d.effort = e;
                    d.last_event = format!("Thinking -> {}", EFFORT_STEPS[e]);
                }
                if c_out.toggled_ultrafast {
                    d.ultrafast = !d.ultrafast;
                    d.last_event = format!("Ultrafast -> {}", d.ultrafast);
                }
                if let Some(cap_id) = c_out.toggled_capability {
                    match cap_id {
                        1 => {
                            d.web_search_on = !d.web_search_on;
                            d.last_event = format!("Web search -> {}", d.web_search_on);
                        }
                        2 => {
                            d.auto_attach_on = !d.auto_attach_on;
                            d.last_event = format!("Auto-attach embeds -> {}", d.auto_attach_on);
                        }
                        _ => {
                            d.git_checkpoint_on = !d.git_checkpoint_on;
                            d.last_event = format!("Git checkpoint -> {}", d.git_checkpoint_on);
                        }
                    }
                }
                if let Some(sc_id) = c_out.selected_scope {
                    d.selected_scope = sc_id;
                    d.last_event = format!("Scope option #{sc_id}");
                }
            }
            SpecimenLayout::ToolPermissions(tp)
                if state.tool_permissions_demo.matrix.has_open_overlay() =>
            {
                overlay_handled_tp = true;
                let d = &mut state.tool_permissions_demo;
                let (item_vecs, group_specs) = build_tp_items_and_groups(d);
                let groups = assemble_tp_groups(&group_specs, &item_vecs);
                let props = tool_permissions::Props::new(&groups, tp.overlay_viewport);
                let tp_out =
                    tool_permissions::handle_input(&mut d.matrix, &props, Some(&tp.matrix), input);
                out.effects.merge(tp_out.effects);
                overlay_occludes_pointer |= tp_out.occludes_pointer;
                if let Some((gid, policy)) = tp_out.changed_group {
                    for spec in TP_FUNCTIONS.iter().filter(|f| f.group_id == gid) {
                        d.policies[spec.id] = policy;
                    }
                    let title = TP_GROUPS
                        .iter()
                        .find(|g| g.id == gid)
                        .map_or("Group", |g| g.title);
                    d.last_event = format!("{title} -> all {}", policy.label());
                }
            }
            _ => {}
        }

        out.occludes_pointer = overlay_occludes_pointer;

        let base_input = if overlay_occludes_pointer {
            input.occlude_pointer()
        } else {
            input.clone()
        };

        // 1. Close button
        let r_close = button::handle_input(&mut state.btn_close, &lay.btn_close.0, Some(&lay.btn_close.1), &base_input);
        out.effects.merge(r_close.effects);
        if r_close.clicked {
            out.close_index = true;
            return out;
        }

        // 2. Vertical scroll inside panel (1:1 trackpad wheel; yield when pointer is inside inner ScrollView/StickyViewport demo)
        let pointer_in_inner_scroll = matches!(
            &lay.specimen,
            SpecimenLayout::ScrollView(sv) if base_input.pointer.pos.is_some_and(|p| sv.frame_rect.contains(p))
        ) || matches!(
            &lay.specimen,
            SpecimenLayout::StickyViewport(sv) if base_input.pointer.pos.is_some_and(|p| sv.frame_rect.contains(p))
        ) || matches!(
            &lay.specimen,
            SpecimenLayout::Threads(th) if base_input.pointer.pos.is_some_and(|p| th.transcript_frame.contains(p))
        );
        let in_scroll = base_input.pointer.pos.is_some_and(|p| lay.scroll_viewport.contains(p));
        if in_scroll && !pointer_in_inner_scroll && base_input.pointer.wheel_delta.y.abs() > 0.01 {
            let max_scroll = (lay.content_h - lay.scroll_viewport.height()).max(0.0);
            state.scroll_y = (state.scroll_y - base_input.pointer.wheel_delta.y).clamp(0.0, max_scroll);
            out.effects.request_repaint();
        }

        // 3. Recipe chip hover & click
        let prev_hover = state.recipe_hovered;
        state.recipe_hovered = if in_scroll {
            base_input.pointer.pos.and_then(|pos| {
                lay.from_chips
                    .iter()
                    .chain(lay.into_chips.iter())
                    .find(|c| c.rect.contains(pos))
                    .map(|c| c.id)
            })
        } else {
            None
        };
        if state.recipe_hovered != prev_hover {
            out.effects.request_repaint();
        }
        if state.recipe_hovered.is_some() {
            out.effects.set_cursor(CursorIcon::PointingHand);
        }
        if base_input.pointer.primary_pressed {
            state.recipe_pressed = state.recipe_hovered;
        }
        if base_input.pointer.primary_released {
            if let (Some(p), Some(h)) = (state.recipe_pressed, state.recipe_hovered) {
                if p == h {
                    out.select_component = Some(h);
                    state.scroll_y = 0.0;
                    state.push_event(format!("Jump -> {}", h.spec().name));
                    out.effects.request_repaint();
                }
            }
            state.recipe_pressed = None;
        }

        // 4. Interactive specimens (occluded cleanly when pointer is outside clipped viewport)
        let panel_input = base_input.occlude_outside(lay.scroll_viewport);

        match &lay.specimen {
            SpecimenLayout::Button(btn) => {
                let ButtonSpecimenLayout {
                    variants,
                    compact,
                    default_btn,
                    copy,
                    shortcut,
                    sb_search,
                    sb_new,
                    split_btn,
                    send_pill,
                    pin,
                    disabled,
                    loading,
                    ..
                } = btn.as_ref();
                for (idx, (props, blay)) in variants.iter().enumerate() {
                    let res = button::handle_input(&mut state.btn_variants[idx], props, Some(blay), &panel_input);
                    out.effects.merge(res.effects);
                    if res.clicked {
                        state.push_event(format!("Button({:?}) clicked", props.variant));
                    }
                }
                let mut clicked_tag: Option<&'static str> = None;
                for (st, (props, blay), tag) in [
                    (&mut state.btn_compact, compact, "Compact 30pt"),
                    (&mut state.btn_default, default_btn, "Default 34pt"),
                    (&mut state.btn_copy, copy, "Copy link"),
                    (&mut state.btn_shortcut, shortcut, "Cancel Esc"),
                    (&mut state.btn_send, send_pill, "Send ↑"),
                    (&mut state.btn_disabled, disabled, "Disabled"),
                    (&mut state.btn_loading, loading, "Saving"),
                ] {
                    let res = button::handle_input(st, props, Some(blay), &panel_input);
                    out.effects.merge(res.effects);
                    if res.clicked {
                        clicked_tag = Some(tag);
                    }
                }
                if let Some(tag) = clicked_tag {
                    state.push_event(format!("{tag} clicked"));
                }
                let r_search = button::handle_input(&mut state.btn_sb_search, &sb_search.0, Some(&sb_search.1), &panel_input);
                out.effects.merge(r_search.effects);
                if r_search.clicked {
                    state.sb_search_selected = !state.sb_search_selected;
                    state.push_event(format!("Search -> {}", state.sb_search_selected));
                }
                let r_new = button::handle_input(&mut state.btn_sb_new, &sb_new.0, Some(&sb_new.1), &panel_input);
                out.effects.merge(r_new.effects);
                if r_new.clicked {
                    state.sb_new_selected = !state.sb_new_selected;
                    state.push_event(format!("New -> {}", state.sb_new_selected));
                }
                let r_split = button::split::handle_input(&mut state.btn_split, &split_btn.0, Some(&split_btn.1), &panel_input);
                out.effects.merge(r_split.effects);
                if r_split.main_clicked {
                    state.split_menu_open = false;
                    state.push_event("Split -> New note");
                }
                if r_split.menu_clicked {
                    state.split_menu_open = !state.split_menu_open;
                    state.push_event(format!("Split menu -> {}", state.split_menu_open));
                }
                let r_pin = button::handle_input(&mut state.btn_pin, &pin.0, Some(&pin.1), &panel_input);
                out.effects.merge(r_pin.effects);
                if r_pin.clicked {
                    state.pin_selected = !state.pin_selected;
                    state.push_event(format!("Pin -> {}", state.pin_selected));
                }
            }
            SpecimenLayout::Checkbox(cb) => {
                let CheckboxSpecimenLayout {
                    live_items,
                    checklist_parent,
                    checklist_rows,
                    ..
                } = cb.as_ref();
                for (i, (props, clay)) in live_items.iter().enumerate() {
                    let res = checkbox::handle_input(
                        &mut state.cb_live_states[i],
                        props,
                        Some(clay),
                        &panel_input,
                    );
                    out.effects.merge(res.effects);
                    if res.toggled {
                        state.cb_live_vals[i] = res.next_state;
                        state.push_event(format!("Checkbox[{i}] -> {:?}", res.next_state));
                    }
                }
                let r_parent = checkbox::handle_input(
                    &mut state.cb_list_parent,
                    &checklist_parent.0,
                    Some(&checklist_parent.1),
                    &panel_input,
                );
                out.effects.merge(r_parent.effects);
                if r_parent.toggled {
                    let next_bool = r_parent.next_state.is_checked();
                    for (i, v) in state.cb_list_vals.iter_mut().enumerate() {
                        *v = next_bool;
                        state.cb_list_items[i].anim.sync(CheckState::from_bool(next_bool), input.time);
                    }
                    state.push_event(format!("Checklist all -> {next_bool}"));
                }
                let mut child_changed = false;
                for (i, (_, props, clay, _, _)) in checklist_rows.iter().enumerate() {
                    let res = checkbox::handle_input(
                        &mut state.cb_list_items[i],
                        props,
                        Some(clay),
                        &panel_input,
                    );
                    out.effects.merge(res.effects);
                    if res.toggled {
                        state.cb_list_vals[i] = res.next_state.is_checked();
                        child_changed = true;
                        state.push_event(format!("Checklist[{i}] -> {}", state.cb_list_vals[i]));
                    }
                }
                if child_changed {
                    let checked_cnt = state.cb_list_vals.iter().filter(|&&v| v).count();
                    let next_parent = match checked_cnt {
                        0 => CheckState::Unchecked,
                        3 => CheckState::Checked,
                        _ => CheckState::Indeterminate,
                    };
                    if state.cb_list_parent.anim.sync(next_parent, input.time) {
                        out.effects.request_repaint();
                    }
                }
            }
            SpecimenLayout::Motion(mot) => {
                let MotionSpecimenLayout {
                    trigger,
                    fade_btn,
                    anchored_btn,
                    fade_child_btn,
                    anchored_child_btn,
                    ..
                } = mot.as_ref();
                let res = button::handle_input(&mut state.motion_trigger, &trigger.0, Some(&trigger.1), &panel_input);
                out.effects.merge(res.effects);
                if res.clicked {
                    state.motion_active = !state.motion_active;
                    let target = if state.motion_active { 1.0 } else { 0.0 };
                    state.motion_quick.set_target(target, input.time, MotionToken::Quick);
                    state.motion_smooth.set_target(target, input.time, MotionToken::Smooth);
                    state.motion_gentle.set_target(target, input.time, MotionToken::Gentle);
                    state.push_event(format!("Spring -> {}", if state.motion_active { "1.0" } else { "0.0" }));
                    out.effects.request_repaint();
                }
                let r_fade = button::handle_input(&mut state.motion_fade_btn, &fade_btn.0, Some(&fade_btn.1), &panel_input);
                out.effects.merge(r_fade.effects);
                if r_fade.clicked {
                    let next = !state.motion_fade.is_open();
                    state.motion_fade.set_open(next, input.time);
                    state.push_event(format!("Fade -> {}", if next { "show" } else { "hide" }));
                    out.effects.request_repaint();
                }
                if state.motion_fade.is_open() {
                    let r_child = button::handle_input(
                        &mut state.motion_fade_child,
                        &fade_child_btn.0,
                        Some(&fade_child_btn.1),
                        &panel_input,
                    );
                    out.effects.merge(r_child.effects);
                    if r_child.clicked {
                        state.push_event("Child button inside Fade clicked");
                    }
                }
                let r_anc = button::handle_input(
                    &mut state.motion_anchored_btn,
                    &anchored_btn.0,
                    Some(&anchored_btn.1),
                    &panel_input,
                );
                out.effects.merge(r_anc.effects);
                if r_anc.clicked {
                    let next = !state.motion_anchored.is_open();
                    state.motion_anchored.set_open(next, input.time);
                    state.push_event(format!("Anchored -> {}", if next { "enter" } else { "exit" }));
                    out.effects.request_repaint();
                }
                if state.motion_anchored.is_open() {
                    let r_child = button::handle_input(
                        &mut state.motion_anchored_child,
                        &anchored_child_btn.0,
                        Some(&anchored_child_btn.1),
                        &panel_input,
                    );
                    out.effects.merge(r_child.effects);
                    if r_child.clicked {
                        state.push_event("Child button inside Anchored clicked");
                    }
                }
            }
            SpecimenLayout::InteractDemo { pad_rect, .. } => {
                let res = state
                    .interact_pad
                    .handle_input(Some(*pad_rect), true, false, &panel_input);
                out.effects.merge(res.effects);
                if res.clicked {
                    state.interact_clicks += 1;
                    state.push_event(format!("Interact click #{}", state.interact_clicks));
                }
            }
            SpecimenLayout::FocusActionsDemo(fad) => {
                let FocusActionsDemoLayout {
                    tree_card,
                    tree_btns,
                    editor_card,
                    editor_btns,
                    modal_trigger,
                    modal_overlay,
                    palette_rows,
                    ..
                } = fad.as_ref();
                let demo = &mut state.focus_demo;
                let catalog = demo.build_catalog();
                let activate = is_activate_key(input);

                // 1. Front-to-back modal handling: when modal is open, background
                //    panes receive occluded input and Tab traps inside [Cancel, Confirm].
                let bg_input = if demo.modal_open {
                    panel_input.occlude_all()
                } else {
                    panel_input.clone()
                };

                let mut dispatched: Option<ActionId> = None;

                if demo.modal_open {
                    if let Some(dir) = tab_direction(input) {
                        demo.modal_focus.cycle(&DemoModalItem::ALL, dir, true);
                        out.consumed_keyboard = true;
                        out.effects.request_repaint();
                    }
                    if let Some(mlay) = modal_overlay {
                        for (i, item) in DemoModalItem::ALL.iter().enumerate() {
                            let focused = demo.modal_focus.is_focused(*item);
                            let res = button::handle_input_focused(
                                &mut demo.modal_btns[i],
                                &mlay.btns[i].0,
                                Some(&mlay.btns[i].1),
                                focused,
                                activate,
                                &panel_input,
                            );
                            out.effects.merge(res.effects);
                            if res.pressed_down {
                                demo.modal_focus.focus(*item);
                                out.effects.request_repaint();
                            }
                            if res.clicked {
                                dispatched = Some(match item {
                                    DemoModalItem::Cancel => A_DEMO_MODAL_CANCEL,
                                    DemoModalItem::Confirm => A_DEMO_MODAL_CONFIRM,
                                });
                            }
                        }
                    }
                    if dispatched.is_none() {
                        if let Some(act) = catalog.resolve_input(input) {
                            dispatched = Some(act);
                            out.consumed_keyboard = true;
                        }
                    } else if activate {
                        out.consumed_keyboard = true;
                    }
                } else {
                    // 2. Roving tabindex + region navigation:
                    //    - File Tree is ONE Tab stop (↑/↓ moves inside it; Tab jumps to Note Editor)
                    //    - Note Editor is a small toolbar group (Tab walks Bold -> Copy, then escapes back)
                    if let Some(dir) = tab_direction(input) {
                        let panes = [DemoPane::FileTree, DemoPane::Editor];
                        let escaped = match demo.pane_focus.current().unwrap_or(DemoPane::FileTree) {
                            // Composite list: Tab always leaves the region in one hop, preserving tree_focus!
                            DemoPane::FileTree => true,
                            DemoPane::Editor => matches!(
                                demo.editor_focus.cycle(&DemoEditorItem::ALL, dir, false),
                                FocusStep::Escaped(_)
                            ),
                        };
                        if escaped {
                            if let FocusStep::Moved(next_pane) =
                                demo.pane_focus.cycle(&panes, dir, true)
                            {
                                match next_pane {
                                    DemoPane::FileTree => {
                                        // Roving tabindex: restore last active tree item if valid.
                                        demo.tree_focus.reconcile_or_first(&DemoTreeItem::ALL);
                                    }
                                    DemoPane::Editor => {
                                        demo.editor_focus.enter(&DemoEditorItem::ALL, dir);
                                    }
                                }
                            }
                        }
                        out.consumed_keyboard = true;
                        out.effects.request_repaint();
                    }

                    // ↑ / ↓ moves between items inside the roving-tabindex File Tree.
                    if demo.pane_focus.is_focused(DemoPane::FileTree) {
                        if let Some(dir) = arrow_direction(input, FocusAxis::Vertical) {
                            if let FocusStep::Moved(item) =
                                demo.tree_focus.cycle(&DemoTreeItem::ALL, dir, false)
                            {
                                demo.last_dispatch = format!("File Tree ↑↓ → {}", item.label());
                            }
                            out.consumed_keyboard = true;
                            out.effects.request_repaint();
                        }
                    }

                    // Clicking anywhere inside a pane card activates that pane.
                    if bg_input.pointer.primary_pressed {
                        if let Some(pos) = bg_input.pointer.pos {
                            if tree_card.contains(pos) {
                                demo.pane_focus.focus(DemoPane::FileTree);
                                out.effects.request_repaint();
                            } else if editor_card.contains(pos) {
                                demo.pane_focus.focus(DemoPane::Editor);
                                out.effects.request_repaint();
                            }
                        }
                    }

                    // Bottom-up contextual keymap dispatch (e.g. Cmd+D differs by pane!).
                    if let Some(act) = catalog.resolve_input(input) {
                        dispatched = Some(act);
                        out.consumed_keyboard = true;
                    }
                }

                // 3. Background pane buttons (always receive `bg_input`, which is
                //    occluded while modal is open so hover/press cleanly release).
                let tree_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::FileTree);
                for (i, item) in DemoTreeItem::ALL.iter().enumerate() {
                    let focused = tree_active && demo.tree_focus.is_focused(*item);
                    let res = button::handle_input_focused(
                        &mut demo.tree_btns[i],
                        &tree_btns[i].0,
                        Some(&tree_btns[i].1),
                        focused,
                        activate,
                        &bg_input,
                    );
                    out.effects.merge(res.effects);
                    if res.pressed_down {
                        demo.pane_focus.focus(DemoPane::FileTree);
                        demo.tree_focus.focus(*item);
                        out.effects.request_repaint();
                    }
                    if res.clicked {
                        demo.pane_focus.focus(DemoPane::FileTree);
                        demo.tree_focus.focus(*item);
                        demo.last_dispatch = format!("Selected {}", item.label());
                        if activate {
                            out.consumed_keyboard = true;
                        }
                        out.effects.request_repaint();
                    }
                }

                let editor_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::Editor);
                for (i, item) in DemoEditorItem::ALL.iter().enumerate() {
                    let focused = editor_active && demo.editor_focus.is_focused(*item);
                    let res = button::handle_input_focused(
                        &mut demo.editor_btns[i],
                        &editor_btns[i].0,
                        Some(&editor_btns[i].1),
                        focused,
                        activate,
                        &bg_input,
                    );
                    out.effects.merge(res.effects);
                    if res.pressed_down {
                        demo.pane_focus.focus(DemoPane::Editor);
                        demo.editor_focus.focus(*item);
                        out.effects.request_repaint();
                    }
                    if res.clicked {
                        let label = match item {
                            DemoEditorItem::Bold => "Editor → Toggle Bold",
                            DemoEditorItem::Copy => "Editor → Copy Selection",
                        };
                        demo.last_dispatch = label.to_owned();
                        if activate {
                            out.consumed_keyboard = true;
                        }
                        out.effects.request_repaint();
                    }
                }

                let r_modal = button::handle_input(
                    &mut demo.modal_trigger,
                    &modal_trigger.0,
                    Some(&modal_trigger.1),
                    &bg_input,
                );
                out.effects.merge(r_modal.effects);
                if r_modal.clicked {
                    dispatched = Some(A_DEMO_MODAL_OPEN);
                }

                // 4. Contextual Action Surface rows (always clickable to dispatch).
                for (idx, row) in palette_rows.iter().enumerate() {
                    if let Some(inter) = demo.palette_rows.get_mut(idx) {
                        let res = inter.handle_input(Some(row.rect), true, false, &panel_input);
                        out.effects.merge(res.effects);
                        if res.clicked {
                            dispatched = Some(row.action);
                        }
                    }
                }

                if let Some(act) = dispatched {
                    let msg = state.focus_demo.dispatch(act);
                    state.push_event(msg);
                    out.effects.request_repaint();
                }
            }
            SpecimenLayout::TextInput(ti) => {
                let d = &mut state.text_input_demo;
                let p_title = text_input_title_props();
                let o1 = text_input::handle_input(&mut d.title, &p_title, Some(&ti.title_field), &panel_input);
                out.effects.merge(o1.effects);
                out.consumed_keyboard |= o1.consumed_keyboard;
                if o1.cancelled {
                    d.title.blur();
                    d.last_event = "Title -> Blurred (Esc)".to_owned();
                } else if o1.submitted {
                    d.last_event = format!("Title submitted: \"{}\"", d.title.text);
                } else if o1.cleared {
                    d.last_event = "Title cleared".to_owned();
                }

                let p_search = text_input_search_props();
                let o2 = text_input::handle_input(&mut d.search, &p_search, Some(&ti.search_field), &panel_input);
                out.effects.merge(o2.effects);
                out.consumed_keyboard |= o2.consumed_keyboard;
                if o2.cancelled {
                    d.search.blur();
                    d.last_event = "Search -> Blurred (Esc)".to_owned();
                } else if o2.submitted {
                    d.last_event = format!("Search query: \"{}\"", d.search.text);
                }

                let p_err = text_input_error_props(d.error_field.text.contains('/'));
                let o3 = text_input::handle_input(&mut d.error_field, &p_err, Some(&ti.error_field), &panel_input);
                out.effects.merge(o3.effects);
                out.consumed_keyboard |= o3.consumed_keyboard;
                if o3.cancelled {
                    d.error_field.blur();
                } else if o3.changed {
                    d.last_event = if d.error_field.text.contains('/') {
                        "Validation error: remove '/' to clear".to_owned()
                    } else {
                        "Validation passed ✓".to_owned()
                    };
                }

                let p_dis = text_input_disabled_props();
                let o4 = text_input::handle_input(&mut d.disabled, &p_dis, Some(&ti.disabled_field), &panel_input);
                out.effects.merge(o4.effects);

                if (d.title.focused || d.search.focused || d.error_field.focused)
                    && (!input.keys.is_empty() || !input.text.is_empty())
                {
                    out.consumed_keyboard = true;
                }
            }
            SpecimenLayout::Controls(ctrl) => {
                let d = &mut state.controls_demo;
                let r_sw1 = switch::handle_input(&mut d.sw_sync, &ctrl.sw_sync.0, Some(&ctrl.sw_sync.1), &panel_input);
                out.effects.merge(r_sw1.effects);
                if r_sw1.toggled {
                    d.sync_on = r_sw1.next_on;
                    d.last_event = format!("Offline sync -> {}", d.sync_on);
                }

                let r_sw2 = switch::handle_input(&mut d.sw_compact, &ctrl.sw_compact.0, Some(&ctrl.sw_compact.1), &panel_input);
                out.effects.merge(r_sw2.effects);
                if r_sw2.toggled {
                    d.compact_on = r_sw2.next_on;
                    d.last_event = format!("Compact density -> {}", d.compact_on);
                }

                let r_sw3 = switch::handle_input(&mut d.sw_disabled, &ctrl.sw_disabled.0, Some(&ctrl.sw_disabled.1), &panel_input);
                out.effects.merge(r_sw3.effects);

                let seg_props = segmented::Props::new(&SEG_LABELS)
                    .icons(&SEG_ICONS)
                    .selected(d.seg_idx)
                    .compact(true);
                let r_seg = segmented::handle_input(&mut d.seg_state, &seg_props, Some(&ctrl.seg), &panel_input);
                out.effects.merge(r_seg.effects);
                if r_seg.changed {
                    d.seg_idx = r_seg.selected;
                    d.last_event = format!("View mode -> {}", SEG_LABELS[d.seg_idx]);
                }

                let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                    .selected(d.sl_effort)
                    .action(phosphor::LIGHTNING, "Ultrafast", d.sl_ultrafast);
                let r_sl = slider::handle_input(&mut d.sl_state, &sl_props, Some(&ctrl.sl), &panel_input);
                out.effects.merge(r_sl.effects);
                if r_sl.changed {
                    d.sl_effort = r_sl.selected;
                    d.last_event = format!("Effort -> {}", EFFORT_STEPS[d.sl_effort]);
                }
                if r_sl.action_toggled {
                    d.sl_ultrafast = !d.sl_ultrafast;
                    d.last_event = format!("Ultrafast -> {}", d.sl_ultrafast);
                }

                for (idx, props, clay) in &ctrl.chips {
                    let r_chip = chip::handle_input(&mut d.chip_states[*idx], props, Some(clay), &panel_input);
                    out.effects.merge(r_chip.effects);
                    if r_chip.clicked && *idx < 2 {
                        d.chip_selected[*idx] = !d.chip_selected[*idx];
                        d.last_event = format!("Chip '{}' -> {}", props.label, d.chip_selected[*idx]);
                    }
                    if r_chip.dismissed && *idx >= 2 {
                        d.chip_dismissed[*idx - 2] = true;
                        d.last_event = format!("Dismissed tag '{}'", props.label);
                    }
                }
                if let Some((rp, rl)) = &ctrl.chip_reset {
                    let r_res = button::handle_input(&mut d.chip_reset_btn, rp, Some(rl), &panel_input);
                    out.effects.merge(r_res.effects);
                    if r_res.clicked {
                        d.chip_dismissed = [false; 3];
                        d.last_event = "Restored dismissible tags".to_owned();
                    }
                }

                // Keycap live click-to-capture rebinding.
                if d.kc_capturing {
                    if let Some(first_key) = input.keys.first() {
                        if first_key.key == Key::Escape && first_key.modifiers.is_none() {
                            d.kc_capturing = false;
                            d.last_event = "Keycap capture cancelled".to_owned();
                        } else {
                            let chord = KeyChord {
                                key: first_key.key,
                                command: first_key.modifiers.command || first_key.modifiers.ctrl,
                                shift: first_key.modifiers.shift,
                                alt: first_key.modifiers.alt,
                            };
                            d.kc_label = chord.display_label();
                            d.kc_capturing = false;
                            d.last_event = format!("Rebound shortcut -> {}", d.kc_label);
                        }
                        out.consumed_keyboard = true;
                        out.effects.request_repaint();
                    } else if !input.text.is_empty() {
                        out.consumed_keyboard = true;
                    }
                }
                let kc_props = keycap::Props::new(&d.kc_label)
                    .interactive(true)
                    .capturing(d.kc_capturing);
                let r_kc = keycap::handle_input(&mut d.kc_rebind, &kc_props, Some(&ctrl.kc_rebind), &panel_input);
                out.effects.merge(r_kc.effects);
                if r_kc.clicked {
                    d.kc_capturing = !d.kc_capturing;
                    d.last_event = if d.kc_capturing {
                        "Press any key chord (Esc cancels)…".to_owned()
                    } else {
                        "Keycap capture stopped".to_owned()
                    };
                    out.effects.request_repaint();
                }
            }
            SpecimenLayout::Callout(co) => {
                let d = &mut state.callout_demo;
                let r1 = callout::handle_input(&mut d.co_tip, &co.co_tip.0, Some(&co.co_tip.1), &panel_input);
                out.effects.merge(r1.effects);
                if r1.action_clicked {
                    d.last_event = "Tip callout -> Learn more".to_owned();
                }
                let r2 = callout::handle_input(&mut d.co_warn, &co.co_warn.0, Some(&co.co_warn.1), &panel_input);
                out.effects.merge(r2.effects);
                if r2.action_clicked {
                    d.last_event = "Warning callout -> Retry sync".to_owned();
                }
                let r3 = callout::handle_input(&mut d.co_danger, &co.co_danger.0, Some(&co.co_danger.1), &panel_input);
                out.effects.merge(r3.effects);

                let r_emp = empty_state::handle_input(&mut d.empty, &co.empty.0, Some(&co.empty.1), &panel_input);
                out.effects.merge(r_emp.effects);
                if r_emp.action_clicked {
                    d.last_event = "EmptyState -> Cleared filters".to_owned();
                }

                let r_trig = button::handle_input(&mut d.toast_trigger, &co.toast_trigger.0, Some(&co.toast_trigger.1), &panel_input);
                out.effects.merge(r_trig.effects);
                if r_trig.clicked {
                    if d.toast.is_open() {
                        d.toast.hide(input.time);
                        d.last_event = "Toast -> Hidden".to_owned();
                    } else {
                        d.toast.show(input.time);
                        d.last_event = "Toast -> Shown".to_owned();
                    }
                    out.effects.request_repaint();
                }

                let r_toast = toast::handle_input(&mut d.toast, &co.toast.0, Some(&co.toast.1), &panel_input);
                out.effects.merge(r_toast.effects);
                if r_toast.action_clicked {
                    d.last_event = "Toast -> Undo archive".to_owned();
                }
                if r_toast.dismissed {
                    d.last_event = "Toast -> Dismissed".to_owned();
                }

                let rows = property_sheet_rows();
                let ps_props = property_sheet::Props::new(&rows);
                let r_ps = property_sheet::handle_input(&mut d.sheet, &ps_props, Some(&co.sheet), &panel_input);
                out.effects.merge(r_ps.effects);
                if let Some(idx) = r_ps.copied_index {
                    d.last_event = format!("Copied {} ({})", rows[idx].label, rows[idx].value);
                }
            }
            SpecimenLayout::ScrollView(sv) => {
                let d = &mut state.scroll_demo;
                let content_h = SCROLL_ITEM_COUNT as f32 * SCROLL_ROW_H;
                let sc_props = scroll::Props::new(SCROLL_VIEWPORT_H, content_h);
                let sc_out = scroll::handle_input(&mut d.scroll, &sc_props, Some(&sv.scroll), &panel_input);
                out.effects.merge(sc_out.effects);

                let r_jump = button::handle_input(&mut d.btn_jump_18, &sv.btn_jump_18.0, Some(&sv.btn_jump_18.1), &panel_input);
                out.effects.merge(r_jump.effects);
                if r_jump.clicked {
                    let top = 17.0 * SCROLL_ROW_H;
                    d.scroll.scroll_into_view(top, top + SCROLL_ROW_H, SCROLL_VIEWPORT_H, content_h);
                    d.highlighted_item = Some(17);
                    out.effects.request_repaint();
                }

                let r_top = button::handle_input(&mut d.btn_top, &sv.btn_top.0, Some(&sv.btn_top.1), &panel_input);
                out.effects.merge(r_top.effects);
                if r_top.clicked {
                    d.scroll.scroll_into_view(0.0, SCROLL_ROW_H, SCROLL_VIEWPORT_H, content_h);
                    d.highlighted_item = Some(0);
                    out.effects.request_repaint();
                }
            }
            SpecimenLayout::StickyViewport(sv) => {
                let d = &mut state.sticky_demo;
                let content_h = d.messages.len() as f32 * STICKY_ROW_H;
                let sv_props = sticky_viewport::Props::new(sv.frame_rect, content_h).bottom_pad(16.0);
                let sv_out = sticky_viewport::handle_input(
                    &mut d.viewport,
                    &sv_props,
                    Some(&sv.viewport),
                    &panel_input,
                );
                out.effects.merge(sv_out.effects);
                if sv_out.jumped_to_bottom {
                    d.last_event = "Clicked Jump pill -> re-engaged bottom-following".to_owned();
                } else if sv_out.scrolled {
                    d.last_event = if sv_out.following {
                        "Scrolled back within detent -> pinned to bottom".to_owned()
                    } else {
                        format!("Reading scrollback at y={:.0} (following=false)", sv_out.effective_scroll_y)
                    };
                }

                let r_app = button::handle_input(&mut d.btn_append, &sv.btn_append.0, Some(&sv.btn_append.1), &panel_input);
                out.effects.merge(r_app.effects);
                if r_app.clicked {
                    let n = d.messages.len() + 1;
                    d.messages.push(format!("Turn {n:02} · Streamed chunk settled on the same frame"));
                    d.last_event = if d.viewport.following {
                        format!("Appended Turn {n:02} -> pinned in same frame (zero bounce)")
                    } else {
                        format!("Appended Turn {n:02} -> scrollback held steady")
                    };
                    out.effects.request_repaint();
                }

                let r_rev = button::handle_input(&mut d.btn_reveal, &sv.btn_reveal.0, Some(&sv.btn_reveal.1), &panel_input);
                out.effects.merge(r_rev.effects);
                if r_rev.clicked {
                    d.viewport.reveal_y(2.0 * STICKY_ROW_H);
                    d.last_event = "Programmatic reveal_y(Turn 03) -> disengaged following".to_owned();
                    out.effects.request_repaint();
                }
            }
            SpecimenLayout::Overlay(ov) => {
                let d = &mut state.overlay_demo;
                let r_pop = button::handle_input(&mut d.pop_trigger, &ov.pop_trigger.0, Some(&ov.pop_trigger.1), &panel_input);
                out.effects.merge(r_pop.effects);
                if r_pop.clicked {
                    if d.pop.is_open() {
                        d.pop.close(input.time);
                    } else {
                        d.pop.open(input.time);
                        d.last_event = "Popover -> Opened (auto-flips at edge)".to_owned();
                    }
                    out.effects.request_repaint();
                }

                let r_dlg = button::handle_input(&mut d.dlg_trigger, &ov.dlg_trigger.0, Some(&ov.dlg_trigger.1), &panel_input);
                out.effects.merge(r_dlg.effects);
                if r_dlg.clicked {
                    d.dlg.open(input.time);
                    d.pop.close(input.time);
                    d.last_event = "Dialog -> Opened (scrim + focus trap)".to_owned();
                    out.effects.request_repaint();
                }

                let r_tip_btn = button::handle_input(&mut d.tip_trigger, &ov.tip_trigger.0, Some(&ov.tip_trigger.1), &panel_input);
                out.effects.merge(r_tip_btn.effects);
                let tip_props = overlay_tooltip_props(ov.tip_trigger.1.rect, ov.overlay_viewport);
                let r_tip = tooltip::handle_input(&mut d.tip, &tip_props, &panel_input);
                out.effects.merge(r_tip.effects);

                let opt_items = overlay_option_items(d.selected_opt);
                let list_props = option_list::Props::new(&opt_items)
                    .width(ov.list.rect.width())
                    .max_height(240.0)
                    .keyboard_active(!d.dlg.is_open() && !d.pop.is_open());
                let list_in = if d.dlg.is_open() || d.pop.is_open() {
                    panel_input.occlude_all()
                } else {
                    panel_input.clone()
                };
                let r_list = option_list::handle_input(&mut d.list, &list_props, Some(&ov.list), &list_in);
                out.effects.merge(r_list.effects);
                out.consumed_keyboard |= r_list.consumed_keyboard;
                if let Some(id) = r_list.activated {
                    d.selected_opt = id;
                    d.last_event = format!("OptionList -> Activated item #{id}");
                }
            }
            SpecimenLayout::Picker(pk) => {
                let d = &mut state.picker_demo;
                if !overlay_handled_select {
                    let root_items = picker_model_items(d.selected_model);
                    let sub_items = picker_submenu_items(d.selected_model);
                    let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                        .selected(d.effort)
                        .action(phosphor::LIGHTNING, "Ultrafast", d.ultrafast);
                    let trig_props = button::Props::secondary(picker_model_name(d.selected_model))
                        .compact()
                        .trailing_icon(phosphor::CARET_DOWN);
                    let sel_props = picker::select::Props::new(trig_props, &root_items, pk.overlay_viewport)
                        .slider(sl_props)
                        .submenu(picker::select::Submenu::new(99, "Models", &sub_items).width(196.0))
                        .menu_width(268.0)
                        .compact_touch(d.compact_touch);
                    let s_out = picker::select::handle_input(
                        &mut d.model_select,
                        &sel_props,
                        Some(&pk.model_select),
                        &panel_input,
                    );
                    out.effects.merge(s_out.effects);
                    if s_out.opened {
                        d.combo.close(input.time);
                        d.slash_picker.close(input.time);
                        d.last_event = "Model select opened (hover More models >)".to_owned();
                    }
                }

                let r_touch = button::handle_input(
                    &mut d.compact_touch_btn,
                    &pk.compact_touch_btn.0,
                    Some(&pk.compact_touch_btn.1),
                    &panel_input,
                );
                out.effects.merge(r_touch.effects);
                if r_touch.clicked {
                    d.compact_touch = !d.compact_touch;
                    d.last_event = if d.compact_touch {
                        "Submenu mode -> In-place PageSlide".to_owned()
                    } else {
                        "Submenu mode -> Desktop SafeTriangle".to_owned()
                    };
                }

                if !overlay_handled_combo {
                    let r_cb = button::handle_input(
                        &mut d.combo_trigger,
                        &pk.combo_trigger.0,
                        Some(&pk.combo_trigger.1),
                        &panel_input,
                    );
                    out.effects.merge(r_cb.effects);
                    if r_cb.clicked {
                        d.model_select.close(input.time);
                        d.slash_picker.close(input.time);
                        d.combo.open(input.time);
                        d.last_event = "Combobox opened · type to filter · ↑↓ Enter".to_owned();
                        out.effects.request_repaint();
                    }
                }

                // Inline `/` slash composer input (never loses focus when slash picker opens!).
                let r_helper = button::handle_input(
                    &mut d.slash_helper_btn,
                    &pk.slash_helper_btn.0,
                    Some(&pk.slash_helper_btn.1),
                    &panel_input,
                );
                out.effects.merge(r_helper.effects);
                if r_helper.clicked {
                    d.model_select.close(input.time);
                    d.combo.close(input.time);
                    d.slash_input.set_text("/");
                    d.slash_input.focus(input.time);
                    d.slash_picker.open(input.time);
                    d.last_event = "Inline / opened · type 'tab' or 'call' · ↑↓ Enter".to_owned();
                    out.effects.request_repaint();
                }

                let slash_in_props = text_input::Props::new("Type / for commands (e.g. /tab, /call, /plan)…")
                    .leading_icon(phosphor::CHAT)
                    .clearable(true);
                let effective_slash_input = slash_input_override
                    .as_ref()
                    .map(|f| f.occlude_outside(lay.scroll_viewport))
                    .unwrap_or_else(|| panel_input.clone());
                let ti_out = text_input::handle_input(
                    &mut d.slash_input,
                    &slash_in_props,
                    Some(&pk.slash_input),
                    &effective_slash_input,
                );
                out.effects.merge(ti_out.effects);
                out.consumed_keyboard |= ti_out.consumed_keyboard;
                if ti_out.cancelled && !d.slash_picker.is_open() {
                    d.slash_input.blur();
                }
                if ti_out.changed {
                    if extract_slash_query(&d.slash_input.text).is_some() {
                        if !d.slash_picker.is_open() {
                            d.slash_picker.open(input.time);
                        }
                    } else if d.slash_picker.is_open() {
                        d.slash_picker.close(input.time);
                    }
                }
                if d.slash_input.focused && (!input.keys.is_empty() || !input.text.is_empty()) {
                    out.consumed_keyboard = true;
                }
            }
            SpecimenLayout::Disclosure(disc) => {
                let d = &mut state.disclosure_demo;
                let p1 = disclosure::Props::new("4 tool calls", d.d_settled_open)
                    .summary("Read 2, Searched 1, Listed 1")
                    .meta_badge("82 ms · 4×", status::Tone::Neutral)
                    .guide_line(true);
                let r1 = disclosure::handle_input(&mut d.d_settled, &p1, Some(&disc.d_settled), &panel_input);
                out.effects.merge(r1.effects);
                if r1.toggled {
                    d.d_settled_open = r1.next_open;
                    d.last_event = format!("Settled batch -> {}", if d.d_settled_open { "open" } else { "closed" });
                }

                let p2 = disclosure::Props::new("Working for 6s", d.d_running_open)
                    .leading(disclosure::Leading::Spinner(status::Tone::Accent))
                    .meta_badge("4 parallel", status::Tone::Accent)
                    .guide_line(true);
                let r2 = disclosure::handle_input(&mut d.d_running, &p2, Some(&disc.d_running), &panel_input);
                out.effects.merge(r2.effects);
                if r2.toggled {
                    d.d_running_open = r2.next_open;
                    d.last_event = format!("Active trace -> {}", if d.d_running_open { "open" } else { "closed" });
                }

                let p3 = disclosure::Props::new("Advanced sandbox limits", d.d_advanced_open)
                    .leading(disclosure::Leading::Icon(phosphor::GEAR, status::Tone::Neutral))
                    .meta("4 defaults")
                    .compact();
                let r3 = disclosure::handle_input(&mut d.d_advanced, &p3, Some(&disc.d_advanced), &panel_input);
                out.effects.merge(r3.effects);
                if r3.toggled {
                    d.d_advanced_open = r3.next_open;
                    d.last_event = format!("Advanced -> {}", if d.d_advanced_open { "open" } else { "closed" });
                }
            }
            SpecimenLayout::Composer(comp) => {
                let d = &mut state.composer_demo;
                let st_props = segmented::Props::new(&COMPOSER_STATES)
                    .selected(d.state_idx)
                    .compact(true);
                let r_st = segmented::handle_input(&mut d.state_seg, &st_props, Some(&comp.state_seg), &panel_input);
                out.effects.merge(r_st.effects);
                if r_st.changed {
                    d.state_idx = r_st.selected;
                    d.last_event = format!("Composer state -> {}", COMPOSER_STATES[d.state_idx]);
                }

                let ag_props = segmented::Props::new(&COMPOSER_AGENTS)
                    .selected(d.agent_idx)
                    .compact(true);
                let r_ag = segmented::handle_input(&mut d.agent_seg, &ag_props, Some(&comp.agent_seg), &panel_input);
                out.effects.merge(r_ag.effects);
                if r_ag.changed {
                    d.agent_idx = r_ag.selected;
                    d.selected_scope = 1;
                    d.last_event = format!("Agent -> {}", COMPOSER_AGENTS[d.agent_idx]);
                }

                if let Some((rp, rl)) = &comp.restore_att_btn {
                    let r = button::handle_input(&mut d.restore_att_btn, rp, Some(rl), &panel_input);
                    out.effects.merge(r.effects);
                    if r.clicked {
                        d.show_attachments = true;
                        d.last_event = "Restored attachment chips".to_owned();
                    }
                }

                if !overlay_handled_composer {
                    let models = composer_model_items(d.agent_idx, d.selected_model);
                    let caps = composer_capabilities(d);
                    let scopes = composer_scope_items(d.agent_idx, d.selected_scope);
                    let c_props = build_composer_props(d, &models, &caps, &scopes, comp.overlay_viewport);
                    let c_out = composer::handle_input(&mut d.composer, &c_props, Some(&comp.composer), &panel_input);
                    out.effects.merge(c_out.effects);
                    if c_out.removed_attachment.is_some() {
                        d.show_attachments = false;
                        d.last_event = "Dismissed attachment chips".to_owned();
                    }
                    if c_out.send_clicked {
                        d.state_idx = 3; // Jump into Running to showcase Stop!
                        d.last_event = "Sent turn -> switched to Running (single Stop button)".to_owned();
                    }
                    if c_out.stop_clicked {
                        d.state_idx = 1;
                        d.last_event = "Stopped turn -> back to Draft".to_owned();
                    }
                }
            }
            SpecimenLayout::ToolActivity(ta) => {
                let d = &mut state.tool_activity_demo;
                let sc_props = segmented::Props::new(&TOOL_SCENARIOS)
                    .selected(d.scenario_idx)
                    .compact(true);
                let r_sc = segmented::handle_input(&mut d.scenario_seg, &sc_props, Some(&ta.scenario_seg), &panel_input);
                out.effects.merge(r_sc.effects);
                if r_sc.changed {
                    d.scenario_idx = r_sc.selected;
                    match d.scenario_idx {
                        0 => {
                            d.settled_lanes = 1;
                            d.activity = tool_activity::State::expanded();
                            d.last_event = "In-Flight 4×: click 'Settle next lane' to watch out-of-order completion".to_owned();
                        }
                        1 => {
                            d.activity = tool_activity::State::settled_collapsed();
                            d.last_event = "Settled batch collapsed -> click '4 tool calls' to expand".to_owned();
                        }
                        2 => {
                            d.activity = tool_activity::State::with_item_expanded(0);
                            d.last_event = "Expanded run_script card: clean Script + structured Output rows".to_owned();
                        }
                        _ => {
                            d.activity = tool_activity::State::expanded();
                            d.last_event = "Mixed barrier: 3 parallel reads above a sequential write waiting for approval".to_owned();
                        }
                    }
                }

                if let Some((sp, sl)) = &ta.step_btn {
                    let r = button::handle_input(&mut d.step_btn, sp, Some(sl), &panel_input);
                    out.effects.merge(r.effects);
                    if r.clicked {
                        d.settled_lanes = (d.settled_lanes + 1).min(4);
                        if d.settled_lanes == 4 {
                            d.activity.batch_open = false;
                            d.last_event = "All 4 parallel lanes settled -> collapsed into batch summary".to_owned();
                        } else {
                            d.last_event = format!("{} / 4 parallel lanes settled", d.settled_lanes);
                        }
                    }
                }
                if let Some((rp, rl)) = &ta.reset_btn {
                    let r = button::handle_input(&mut d.reset_btn, rp, Some(rl), &panel_input);
                    out.effects.merge(r.effects);
                    if r.clicked {
                        d.settled_lanes = 0;
                        d.activity = tool_activity::State::expanded();
                        d.last_event = "Reset: all 4 lanes running concurrently".to_owned();
                    }
                }

                let items = tool_activity_items(d);
                let props = build_tool_activity_props(d, &items);
                let a_out = tool_activity::handle_input(&mut d.activity, &props, Some(&ta.activity), &panel_input);
                out.effects.merge(a_out.effects);
                if a_out.turn_toggled {
                    d.last_event = format!("Turn trace -> {}", if d.activity.turn_open { "open" } else { "collapsed" });
                } else if a_out.batch_toggled {
                    d.last_event = format!("Parallel batch -> {}", if d.activity.batch_open { "expanded" } else { "collapsed" });
                } else if let Some(idx) = a_out.toggled_item {
                    d.last_event = format!("Toggled tool row #{idx} detail");
                }
            }
            SpecimenLayout::ToolPermissions(tp) => {
                let d = &mut state.tool_permissions_demo;
                let vp_props = segmented::Props::new(&TP_VIEWPORTS)
                    .selected(d.viewport_idx)
                    .compact(true);
                let r_vp = segmented::handle_input(
                    &mut d.viewport_seg,
                    &vp_props,
                    Some(&tp.viewport_seg),
                    &panel_input,
                );
                out.effects.merge(r_vp.effects);
                if r_vp.changed {
                    d.viewport_idx = r_vp.selected;
                    d.last_event = format!(
                        "Viewport -> {} (child controls {})",
                        TP_VIEWPORTS[d.viewport_idx],
                        if d.viewport_idx == 0 { "stack full-width" } else { "inline right" }
                    );
                }

                let r_adm = switch::handle_input(
                    &mut d.admin_switch,
                    &tp.admin_switch.0,
                    Some(&tp.admin_switch.1),
                    &panel_input,
                );
                out.effects.merge(r_adm.effects);
                if r_adm.toggled {
                    d.is_admin = !d.is_admin;
                    d.matrix.close_overlays(input.time);
                    d.last_event = format!(
                        "is_admin -> {} ({})",
                        d.is_admin,
                        if d.is_admin { "Admin group unlocked" } else { "Admin group hidden" }
                    );
                }

                let r_reset = button::handle_input(
                    &mut d.reset_btn,
                    &tp.reset_btn.0,
                    Some(&tp.reset_btn.1),
                    &panel_input,
                );
                out.effects.merge(r_reset.effects);
                if r_reset.clicked {
                    d.reset_defaults();
                    d.last_event = "Reset all lb.* functions to defaults".to_owned();
                }

                if !overlay_handled_tp {
                    let (item_vecs, group_specs) = build_tp_items_and_groups(d);
                    let groups = assemble_tp_groups(&group_specs, &item_vecs);
                    let props = tool_permissions::Props::new(&groups, tp.overlay_viewport);
                    let tp_out = tool_permissions::handle_input(
                        &mut d.matrix,
                        &props,
                        Some(&tp.matrix),
                        &panel_input,
                    );
                    out.effects.merge(tp_out.effects);
                    if let Some((fid, policy)) = tp_out.changed_function {
                        d.policies[fid] = policy;
                        let method = TP_FUNCTIONS[fid].method;
                        d.last_event = format!("{method} -> {} (applies on next turn)", policy.label());
                    } else if let Some((gid, policy)) = tp_out.changed_group {
                        for spec in TP_FUNCTIONS.iter().filter(|f| f.group_id == gid) {
                            d.policies[spec.id] = policy;
                        }
                        let title = TP_GROUPS
                            .iter()
                            .find(|g| g.id == gid)
                            .map_or("Group", |g| g.title);
                        d.last_event = format!("{title} -> all {}", policy.label());
                    } else if let Some((gid, open)) = tp_out.toggled_group {
                        let title = TP_GROUPS
                            .iter()
                            .find(|g| g.id == gid)
                            .map_or("Group", |g| g.title);
                        d.last_event = format!("{title} -> {}", if open { "expanded" } else { "collapsed" });
                    }
                }

                let dts_props = disclosure::Props::new("Generated lb.d.ts (next turn)", d.dts_open)
                    .leading(disclosure::Leading::Icon(phosphor::CODE, status::Tone::Neutral))
                    .meta(&tp.dts_meta)
                    .compact();
                let r_dts = disclosure::handle_input(
                    &mut d.dts_disc,
                    &dts_props,
                    Some(&tp.dts_disc),
                    &panel_input,
                );
                out.effects.merge(r_dts.effects);
                if r_dts.toggled {
                    d.dts_open = r_dts.next_open;
                }
            }
            SpecimenLayout::MessageBubble(mb) => {
                let d = &mut state.message_bubble_demo;
                let r_sw = switch::handle_input(&mut d.touch_sw, &mb.touch_sw.0, Some(&mb.touch_sw.1), &panel_input);
                out.effects.merge(r_sw.effects);
                if r_sw.toggled {
                    d.touch_reveal = r_sw.next_on;
                    d.last_event = format!("Touch reveal -> {}", d.touch_reveal);
                }

                let p1 = message_bubble_props_1(d.touch_reveal);
                let o1 = message_bubble::handle_input(&mut d.b1, &p1, Some(&mb.b1), &panel_input);
                out.effects.merge(o1.effects);
                if o1.copy_clicked {
                    d.last_event = "Bubble #1 -> Copied prompt".to_owned();
                } else if o1.edit_clicked {
                    d.last_event = "Bubble #1 -> Edit prompt".to_owned();
                } else if o1.fork_clicked {
                    d.last_event = "Bubble #1 -> Fork thread from turn".to_owned();
                }

                let p2 = message_bubble_props_2(d.touch_reveal);
                let o2 = message_bubble::handle_input(&mut d.b2, &p2, Some(&mb.b2), &panel_input);
                out.effects.merge(o2.effects);
                if o2.copy_clicked {
                    d.last_event = "Bubble #2 -> Copied prompt".to_owned();
                } else if o2.edit_clicked {
                    d.last_event = "Bubble #2 -> Edit prompt".to_owned();
                } else if o2.fork_clicked {
                    d.last_event = "Bubble #2 -> Fork thread from turn".to_owned();
                }
            }
            SpecimenLayout::WorkTrace(wt) => {
                let d = &mut state.work_trace_demo;
                let seg_p = segmented::Props::new(&WORK_TRACE_MODES).selected(d.mode_idx).compact(true);
                let r_seg = segmented::handle_input(&mut d.mode_seg, &seg_p, Some(&wt.mode_seg), &panel_input);
                out.effects.merge(r_seg.effects);
                if r_seg.changed {
                    d.mode_idx = r_seg.selected;
                    d.last_event = format!("WorkTrace mode -> {}", WORK_TRACE_MODES[d.mode_idx]);
                }

                let steps = work_trace_steps(d.mode_idx);
                let wt_props = if d.mode_idx == 0 {
                    work_trace::Props::new("Working for 12s", &steps).running(true).meta_badge("3 steps")
                } else {
                    work_trace::Props::new("Worked for 4s · 9:12 AM", &steps).meta("4 steps")
                };
                let o = work_trace::handle_input(&mut d.trace, &wt_props, Some(&wt.trace), &panel_input);
                out.effects.merge(o.effects);
                if o.toggled_open {
                    d.last_event = format!("WorkTrace -> {}", if d.trace.open { "expanded" } else { "collapsed" });
                } else if let Some(idx) = o.toggled_step {
                    d.last_event = format!("Toggled step #{idx} detail slot");
                }
            }
            SpecimenLayout::AssistantReply(ar) => {
                let d = &mut state.assistant_reply_demo;
                let seg_p = segmented::Props::new(&REPLY_MODES).selected(d.mode_idx).compact(true);
                let r_seg = segmented::handle_input(&mut d.mode_seg, &seg_p, Some(&ar.mode_seg), &panel_input);
                out.effects.merge(r_seg.effects);
                if r_seg.changed {
                    d.mode_idx = r_seg.selected;
                    d.last_event = format!("Reply state -> {}", REPLY_MODES[d.mode_idx]);
                }

                let r_sw = switch::handle_input(&mut d.touch_sw, &ar.touch_sw.0, Some(&ar.touch_sw.1), &panel_input);
                out.effects.merge(r_sw.effects);
                if r_sw.toggled {
                    d.touch_reveal = r_sw.next_on;
                    d.last_event = format!("Touch reveal -> {}", d.touch_reveal);
                }

                let rp = assistant_reply_props(d.mode_idx, d.touch_reveal);
                let o = assistant_reply::handle_input(&mut d.reply, &rp, Some(&ar.reply), &panel_input);
                out.effects.merge(o.effects);
                if o.copy_clicked {
                    d.last_event = "AssistantReply -> Copied markdown".to_owned();
                } else if o.fork_clicked {
                    d.last_event = "AssistantReply -> Forked thread".to_owned();
                } else if o.retry_clicked {
                    d.mode_idx = 0;
                    d.last_event = "AssistantReply -> Retried failed turn".to_owned();
                }
            }
            SpecimenLayout::TurnMinimap(tm) => {
                let d = &mut state.turn_minimap_demo;
                let props = turn_minimap::Props::new(tm.minimap.rail_rect, tm.stage_rect, &MINIMAP_MARKS)
                    .active_turn(Some(d.active_turn));
                let o = turn_minimap::handle_input(&mut d.minimap, &props, Some(&tm.minimap), &panel_input);
                out.effects.merge(o.effects);
                if let Some(turn) = o.jump_to_turn {
                    d.active_turn = turn;
                    d.last_event = format!("Jumped to Turn {} · {}", turn + 1, MINIMAP_MARKS[turn].summary);
                }
            }
            SpecimenLayout::ApprovalDeck(ad) => {
                let d = &mut state.approval_deck_demo;
                let r_res = button::handle_input(&mut d.reset_btn, &ad.reset_btn.0, Some(&ad.reset_btn.1), &panel_input);
                out.effects.merge(r_res.effects);
                if r_res.clicked {
                    d.queue_idx = 0;
                    d.last_event = "Reset approval queue to 1 of 3".to_owned();
                }

                let props = approval_deck_props(d.queue_idx);
                let o = approval_deck::handle_input(&mut d.deck, &props, Some(&ad.deck), &panel_input);
                out.effects.merge(o.effects);
                if let Some(dec) = o.decision {
                    let action_title = props.title;
                    d.queue_idx = (d.queue_idx + 1) % 3;
                    d.last_event = format!(
                        "{action_title} -> {dec:?} (next: {} of 3)",
                        d.queue_idx + 1
                    );
                }
            }
            SpecimenLayout::StatusBanner(sb) => {
                let d = &mut state.status_banner_demo;
                if let Some((rp, rl)) = &sb.restore_btn {
                    let r = button::handle_input(&mut d.restore_btn, rp, Some(rl), &panel_input);
                    out.effects.merge(r.effects);
                    if r.clicked {
                        d.queued_visible = true;
                        d.offline_visible = true;
                        d.last_event = "Restored all status banners".to_owned();
                    }
                }
                if let Some(q_lay) = &sb.queued {
                    let qp = status_queued_props();
                    let o = status_banner::handle_input(&mut d.queued, &qp, Some(q_lay), &panel_input);
                    out.effects.merge(o.effects);
                    if o.primary_clicked {
                        d.queued_visible = false;
                        d.last_event = "Queued -> Sent immediately".to_owned();
                    } else if o.secondary_clicked {
                        d.queued_visible = false;
                        d.last_event = "Queued -> Removed from queue".to_owned();
                    }
                }
                if let Some(o_lay) = &sb.offline {
                    let op = status_offline_props();
                    let o = status_banner::handle_input(&mut d.offline, &op, Some(o_lay), &panel_input);
                    out.effects.merge(o.effects);
                    if o.primary_clicked {
                        d.last_event = "Offline banner -> Retry requested".to_owned();
                    } else if o.dismissed {
                        d.offline_visible = false;
                        d.last_event = "Offline banner -> Dismissed".to_owned();
                    }
                }
                let ap = status_auth_props();
                let oa = status_banner::handle_input(&mut d.auth, &ap, Some(&sb.auth), &panel_input);
                out.effects.merge(oa.effects);
                if oa.primary_clicked {
                    d.last_event = "Auth banner -> Opening sign-in flow".to_owned();
                }
            }
            SpecimenLayout::Threads(th) => {
                let d = &mut state.threads_demo;
                let turn_tops: Vec<(TurnKey, f32)> =
                    th.turns.iter().map(|t| (t.key, t.top_y)).collect();

                // 1. Action strip buttons -> machine.apply(...)
                let mut clicked_action: Option<usize> = None;
                for (i, (bp, bl)) in th.action_btns.iter().enumerate() {
                    let r = button::handle_input(&mut d.action_btns[i], bp, Some(bl), &panel_input);
                    out.effects.merge(r.effects);
                    if r.clicked {
                        clicked_action = Some(i);
                    }
                }
                if let Some(idx) = clicked_action {
                    d.run_action_button(idx, &turn_tops, input.time);
                    out.effects.request_repaint();
                }

                // 2. Inspector available_commands() clickable chips -> machine.apply_command(cmd)
                let mut clicked_cmd: Option<ThreadCommand> = None;
                for (cmd, cp, cl) in &th.inspector_cmds {
                    let ci = thread_cmd_idx(*cmd);
                    let r = chip::handle_input(&mut d.cmd_chips[ci], cp, Some(cl), &panel_input);
                    out.effects.merge(r.effects);
                    if r.clicked {
                        clicked_cmd = Some(*cmd);
                    }
                }
                if let Some(cmd) = clicked_cmd {
                    let fx = d.machine.apply_command(cmd);
                    d.handle_effects(&fx, &turn_tops, input.time);
                    out.effects.request_repaint();
                }

                // 3. TurnMinimap rail -> ScrollToTurn
                let active_mm_idx = d
                    .machine
                    .focused_turn()
                    .and_then(|fk| d.turns.iter().position(|t| t.key == fk))
                    .or_else(|| d.turns.len().checked_sub(1));
                let mm_marks: Vec<turn_minimap::TurnMark<'_>> = d
                    .turns
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        turn_minimap::TurnMark::new(i, &t.prompt)
                            .meta(&t.timestamp)
                            .running(t.lifecycle == TurnLifecycle::Running)
                    })
                    .collect();
                let mm_props =
                    turn_minimap::Props::new(th.minimap.rail_rect, th.transcript_frame, &mm_marks)
                        .active_turn(active_mm_idx);
                let mm_out = turn_minimap::handle_input(
                    &mut d.minimap,
                    &mm_props,
                    Some(&th.minimap),
                    &panel_input,
                );
                out.effects.merge(mm_out.effects);
                if let Some(turn_idx) = mm_out.jump_to_turn {
                    if let Some(turn) = d.turns.get(turn_idx) {
                        let key = turn.key;
                        let target_y = turn_tops
                            .iter()
                            .find(|&&(k, _)| k == key)
                            .map_or(0.0, |&(_, y)| y);
                        let fx = d.machine.apply(ThreadAction::ScrollToTurn {
                            turn: key,
                            target_offset_y: target_y,
                        });
                        d.handle_effects(&fx, &turn_tops, input.time);
                        d.last_event = format!("Minimap -> Turn #{}", turn_idx + 1);
                        out.effects.request_repaint();
                    }
                }

                // 4. StickyViewport -> JumpToBottom / ScrollUser
                let vp_input = if mm_out.consumed_pointer {
                    panel_input.occlude_pointer()
                } else {
                    panel_input.clone()
                };
                let prev_scroll_y = d.viewport.scroll_y;
                let sv_props = sticky_viewport::Props::new(th.viewport_rect, th.transcript_content_h)
                    .bottom_pad(Space::S12.pts());
                let sv_out = sticky_viewport::handle_input(
                    &mut d.viewport,
                    &sv_props,
                    Some(&th.viewport),
                    &vp_input,
                );
                out.effects.merge(sv_out.effects);
                if sv_out.jumped_to_bottom {
                    d.machine.apply(ThreadAction::JumpToBottom);
                    d.last_event = "Jump pill -> ScrollMode::Pinned".to_owned();
                    out.effects.request_repaint();
                } else if sv_out.scrolled {
                    let max_s = sticky_viewport::State::max_scroll(
                        th.viewport_rect.height(),
                        th.transcript_content_h,
                        Space::S12.pts(),
                    );
                    let delta_y = if vp_input.pointer.wheel_delta.y.abs() > 1e-4 {
                        vp_input.pointer.wheel_delta.y
                    } else {
                        prev_scroll_y - sv_out.effective_scroll_y
                    };
                    let at_bottom =
                        sv_out.following || (max_s - sv_out.effective_scroll_y) <= d.viewport.detent_px;
                    d.machine.apply(ThreadAction::ScrollUser {
                        delta_y,
                        new_offset_y: sv_out.effective_scroll_y,
                        at_bottom,
                    });
                    d.last_event = if d.machine.is_pinned() {
                        "Scrolled to bottom -> ScrollMode::Pinned".to_owned()
                    } else {
                        format!("Scrolled up -> ScrollMode::Free(y={:.0})", sv_out.effective_scroll_y)
                    };
                    out.effects.request_repaint();
                }

                // 5. Per-turn MessageBubble, WorkTrace (ToggleFold!), AssistantReply
                let mut content_input = th.viewport.child_input(&vp_input);
                if sv_out.consumed_pointer {
                    content_input = content_input.occlude_pointer();
                } else if let Some(p) = content_input.pointer.pos {
                    content_input.pointer.pos = Some(th.viewport.to_content_pos(p));
                }

                let mut toggled_fold_key: Option<(TurnKey, usize)> = None;
                for t_lay in &th.turns {
                    let Some(t_idx) = d.turns.iter().position(|t| t.key == t_lay.key) else {
                        continue;
                    };
                    let key = d.turns[t_idx].key;
                    let turn_num = d.turns[t_idx].num;
                    let thought_owned = d.machine.active_thought(key).map(str::to_owned);
                    let stream_ans_owned = d.machine.active_answer_stream(key).map(str::to_owned);
                    let machine_open = d.machine.is_trace_open(key);

                    let turn = &mut d.turns[t_idx];
                    let mb_props = message_bubble::Props::new(vec2(0.0, 0.0))
                        .timestamp(&turn.timestamp)
                        .preview_text(&turn.prompt)
                        .actions(true, false, false);
                    let mb_out = message_bubble::handle_input(
                        &mut turn.bubble,
                        &mb_props,
                        Some(&t_lay.bubble),
                        &content_input,
                    );
                    out.effects.merge(mb_out.effects);
                    if mb_out.copy_clicked {
                        d.last_event = format!("Copied Turn #{turn_num} prompt");
                    }

                    if let Some(wt_lay) = &t_lay.trace {
                        let turn = &mut d.turns[t_idx];
                        turn.trace.open = machine_open;
                        let header = turn.work_header();
                        let running = turn.lifecycle.is_active();
                        let steps = playground_work_steps(&turn.steps, thought_owned.as_deref());
                        let meta_str = format!("{} steps", steps.len());
                        let wt_props = if running {
                            work_trace::Props::new(header, &steps)
                                .running(true)
                                .meta_badge(&meta_str)
                        } else {
                            work_trace::Props::new(header, &steps).meta(&meta_str)
                        };
                        let wt_out = work_trace::handle_input(
                            &mut turn.trace,
                            &wt_props,
                            Some(wt_lay),
                            &content_input,
                        );
                        out.effects.merge(wt_out.effects);
                        if wt_out.toggled_open {
                            toggled_fold_key = Some((key, turn_num));
                        } else if let Some(step_i) = wt_out.toggled_step {
                            d.last_event = format!("Turn #{turn_num} step #{step_i} toggled");
                        }
                    }

                    if let Some(ar_lay) = &t_lay.reply {
                        let turn = &mut d.turns[t_idx];
                        let (txt, streaming) = if let Some(s) = stream_ans_owned.as_deref() {
                            (s, true)
                        } else {
                            (turn.answer.as_str(), false)
                        };
                        let mut ar_props = assistant_reply::Props::new(0.0)
                            .preview_text(txt)
                            .streaming(streaming)
                            .actions(true, false);
                        if !streaming {
                            ar_props = ar_props.timestamp(&turn.timestamp);
                        }
                        let ar_out = assistant_reply::handle_input(
                            &mut turn.reply,
                            &ar_props,
                            Some(ar_lay),
                            &content_input,
                        );
                        out.effects.merge(ar_out.effects);
                        if ar_out.copy_clicked {
                            d.last_event = format!("Copied Turn #{turn_num} answer");
                        }
                    }
                }
                if let Some((key, num)) = toggled_fold_key {
                    let fx = d.machine.apply(ThreadAction::ToggleFold(key));
                    d.handle_effects(&fx, &turn_tops, input.time);
                    let entry = d.machine.fold_entry(key);
                    d.last_event = format!(
                        "ToggleFold(Turn #{num}) -> {}",
                        entry.map_or("User", |e| thread_fold_label(e.state, e.origin))
                    );
                    out.effects.request_repaint();
                }

                // 6. Queued StatusBanner -> Action::SendQueuedNow(Some(turn_key)) / UnsendTurn
                if let Some((q_key, q_lay)) = &th.queued_banner {
                    let prompt_owned = d
                        .turns
                        .iter()
                        .find(|t| t.key == *q_key)
                        .map(|t| t.prompt.clone());
                    if let Some(prompt) = prompt_owned {
                        let qp = status_banner::Props::queued(&prompt);
                        let o = status_banner::handle_input(
                            &mut d.queued_banner,
                            &qp,
                            Some(q_lay),
                            &panel_input,
                        );
                        out.effects.merge(o.effects);
                        if o.primary_clicked {
                            let fx = d.machine.apply(ThreadAction::SendQueuedNow(Some(*q_key)));
                            d.handle_effects(&fx, &turn_tops, input.time);
                            out.effects.request_repaint();
                        } else if o.secondary_clicked {
                            let fx = d.machine.apply(ThreadAction::UnsendTurn(*q_key));
                            d.handle_effects(&fx, &turn_tops, input.time);
                            out.effects.request_repaint();
                        }
                    }
                }

                // 7. ApprovalDeck -> Action::ResolveApproval
                if let Some(ad_lay) = &th.approval_deck {
                    let sel_idx = d.machine.selected_approval();
                    let total = d.machine.approvals().len();
                    if let Some(app) = d.machine.approvals().get(sel_idx).cloned() {
                        let mut ap = approval_deck::Props::new(&app.title)
                            .icon(phosphor::LOCK_SIMPLE)
                            .queue(sel_idx, total)
                            .shortcuts(None, None, None);
                        if let Some(prev) = app.command_preview.as_deref() {
                            ap = ap.code_preview_text(prev);
                        }
                        if app.supports_always {
                            ap = ap.allow_always_label("Allow always");
                        }
                        let o = approval_deck::handle_input(
                            &mut d.approval_deck,
                            &ap,
                            Some(ad_lay),
                            &panel_input,
                        );
                        out.effects.merge(o.effects);
                        if let Some(dec) = o.decision {
                            let decision = match dec {
                                approval_deck::Decision::Allow => ApprovalDecision::Allow,
                                approval_deck::Decision::AllowAlways => ApprovalDecision::AllowAlways,
                                approval_deck::Decision::Deny => ApprovalDecision::Deny,
                            };
                            let fx = d.machine.apply(ThreadAction::ResolveApproval {
                                id: app.id,
                                decision,
                            });
                            d.handle_effects(&fx, &turn_tops, input.time);
                            out.effects.request_repaint();
                        }
                    }
                }

                d.sync_trace_folds(input.time, false);
                d.sync_scroll_from_machine();
            }
            _ => {}
        }

        out
    }

    /// **Phase 2 — Measure & Layout (`&State`, pure)**.
    pub fn layout(
        state: &State,
        selected: ComponentId,
        panel_rect: Rect,
        overlay_viewport: Rect,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let spec = selected.spec();
        let index_num = CATALOG.iter().position(|s| s.id == selected).map_or(1, |i| i + 1);
        let pad_x = Space::S24.pts();
        let inner_w = (panel_rect.width() - pad_x * 2.0).max(240.0);

        // ── Pinned Pokédex Header ────────────────────────────────────────
        let x0 = panel_rect.left() + pad_x;
        let close_props = button::Props::icon_only(Variant::Ghost, phosphor::X).compact();
        let close_m = button::measure(&close_props, m);
        let close_pos = pos2(
            panel_rect.right() - Space::S16.pts() - close_m.rect.width(),
            panel_rect.top() + Space::S16.pts(),
        );
        let btn_close = (close_props, close_m.at(close_pos));
        let top_text_w = (inner_w - btn_close.1.rect.width() - Space::S8.pts()).max(160.0);

        let entry_str = format!("#{:02}  ·  {}  ·  {}", index_num, spec.tier.short(), spec.status.label());
        let entry_kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), &entry_str, top_text_w - Space::S16.pts(), 1);
        let title_sh = shape_role(m, TextRole::Title, Some(Weight::Strong), spec.name, top_text_w, 1);
        let module_path_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), spec.module_path, inner_w, 1);
        let tagline_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), spec.tagline, inner_w, 2);

        let mut hy = panel_rect.top() + Space::S16.pts();
        let dot_cy = hy + entry_kicker_sh.height() * 0.5;
        let entry_dot = pos2(x0 + 3.0, dot_cy);
        let entry_kicker = (
            entry_kicker_sh,
            pos2(x0 + 6.0 + Space::S8.pts(), hy),
        );
        hy += entry_kicker.0.height() + Space::S4.pts();
        let title = (title_sh, pos2(x0, hy));
        hy += title.0.height() + Space::S4.pts();
        let module_path = (module_path_sh, pos2(x0, hy));
        hy += module_path.0.height() + Space::S8.pts();
        let tagline = (tagline_sh, pos2(x0, hy));
        hy += tagline.0.height() + Space::S16.pts();

        let header_rect = Rect::from_min_max(panel_rect.min, pos2(panel_rect.right(), hy));

        let scroll_viewport = Rect::from_min_max(
            pos2(panel_rect.left(), header_rect.bottom()),
            panel_rect.max,
        );

        // ── Scrollable Content ───────────────────────────────────────────
        let mut y = scroll_viewport.top() + Space::S16.pts() - state.scroll_y;
        let chip_h = Space::S24.pts();

        // Compact Dota-Shop recipe flow (wrapping cleanly so nothing hides!)
        let from_ids = reduced_built_from(selected);
        let into_ids = reduced_builds_into(selected);

        let from_kicker_txt = if from_ids.is_empty() { "FROM  ·  Atomic root" } else { "FROM" };
        let from_kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), from_kicker_txt, 160.0, 1);
        let from_kicker_y = from_kicker_sh.metrics.box_top_for_optical_center(y + chip_h * 0.5);
        let from_kicker = (from_kicker_sh, pos2(x0, from_kicker_y));
        let (from_chips, from_end_y) = if from_ids.is_empty() {
            (Vec::new(), y + chip_h)
        } else {
            layout_wrapped_chips(&from_ids, pos2(x0 + Space::S48.pts(), y), panel_rect.right() - pad_x, true, m)
        };
        y = from_end_y + Space::S8.pts();

        let into_kicker_txt = if into_ids.is_empty() { "INTO  ·  Product destination" } else { "INTO" };
        let into_kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), into_kicker_txt, 200.0, 1);
        let into_kicker_y = into_kicker_sh.metrics.box_top_for_optical_center(y + chip_h * 0.5);
        let into_kicker = (into_kicker_sh, pos2(x0, into_kicker_y));
        let (into_chips, into_end_y) = if into_ids.is_empty() {
            (Vec::new(), y + chip_h)
        } else {
            layout_wrapped_chips(&into_ids, pos2(x0 + Space::S48.pts(), y), panel_rect.right() - pad_x, false, m)
        };
        y = into_end_y + Space::S24.pts();

        // Live Interactive Specimen well
        let well_pad = Space::S16.pts();
        let spec_origin = pos2(x0 + well_pad, y + well_pad);
        let spec_w = (inner_w - well_pad * 2.0).max(200.0);
        let (specimen, spec_h) =
            layout_specimen(state, selected, spec_origin, spec_w, overlay_viewport, m);
        let specimen_well = Rect::from_min_size(
            pos2(x0, y),
            vec2(inner_w, (spec_h + well_pad * 2.0).max(Space::S64.pts() + Space::S32.pts())),
        );
        y = specimen_well.bottom() + Space::S24.pts();

        // Structured Design Record (PR-style: Goals, Alternatives, Approach, Implementation + Code)
        let notes_divider_y = y;
        y += Space::S16.pts();

        let design = spec.design;
        let mut raw_sections: Vec<(&'static str, &'static str)> = Vec::with_capacity(4);
        if let Some(g) = design.goals {
            raw_sections.push(("GOALS & CHALLENGES", g));
        }
        if let Some(a) = design.alternatives {
            raw_sections.push(("ALTERNATIVES CONSIDERED", a));
        }
        if let Some(ap) = design.approach {
            raw_sections.push(("APPROACH", ap));
        }
        raw_sections.push(("IMPLEMENTATION", design.implementation));

        let mut design_sections = Vec::with_capacity(raw_sections.len());
        let last_idx = raw_sections.len().saturating_sub(1);
        for (idx, (heading_txt, body_txt)) in raw_sections.into_iter().enumerate() {
            let heading_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), heading_txt, inner_w - Space::S48.pts(), 1);
            let heading_h = heading_sh.height();
            let points_tag = if idx == 0 && design.goals.is_some() {
                let tag_str = format!("{} pts", design.points);
                let tag_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &tag_str, Space::S64.pts(), 1);
                let tag_x = x0 + inner_w - tag_sh.width();
                let tag_y = tag_sh.metrics.box_top_for_optical_center(y + heading_h * 0.5);
                Some((tag_sh, pos2(tag_x, tag_y)))
            } else {
                None
            };
            let heading = (heading_sh, pos2(x0, y));
            y += heading_h + Space::S8.pts();

            let mut paragraphs = Vec::new();
            let para_list: Vec<&str> = body_txt.split("\n\n").collect();
            for (p_idx, para) in para_list.iter().enumerate() {
                let p_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), para, inner_w, 32);
                let p_h = p_sh.height();
                paragraphs.push((p_sh, pos2(x0, y)));
                y += p_h;
                if p_idx + 1 < para_list.len() {
                    y += Space::S12.pts();
                }
            }
            design_sections.push(DesignSectionLayout { heading, points_tag, paragraphs });
            if idx < last_idx {
                y += Space::S24.pts();
            } else {
                y += Space::S12.pts();
            }
        }

        let snip_top = y;
        let snip_pad = Space::S12.pts();
        let mut snippet_lines = Vec::new();
        let mut sy = snip_top + snip_pad;
        for line in design.code.lines() {
            let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), line, inner_w - snip_pad * 2.0, 3);
            let h = sh.height();
            snippet_lines.push((sh, pos2(x0 + snip_pad, sy)));
            sy += h + Space::Micro.pts();
        }
        let snippet_box = Rect::from_min_max(
            pos2(x0, snip_top),
            pos2(x0 + inner_w, (sy - Space::Micro.pts()) + snip_pad),
        );
        y = snippet_box.bottom() + Space::S24.pts();

        let mut refs_kicker = None;
        let mut ref_chips = Vec::new();
        if !spec.references.is_empty() {
            let rk_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "REFERENCE APPS", 160.0, 1);
            let rk_h = rk_sh.height();
            refs_kicker = Some((rk_sh, pos2(x0, y)));
            y += rk_h + Space::S8.pts();
            let mut rx = x0;
            let ch = Space::S24.pts();
            let gap = Space::S8.pts();
            for &app_name in spec.references {
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), app_name, 160.0, 1);
                let cw = (sh.width() + Space::S16.pts()).ceil();
                if rx > x0 && rx + cw > panel_rect.right() - pad_x {
                    rx = x0;
                    y += ch + gap;
                }
                ref_chips.push((sh, Rect::from_min_size(pos2(rx, y), vec2(cw, ch))));
                rx += cw + gap;
            }
            y += ch + Space::S24.pts();
        }

        let content_h = (y + state.scroll_y) - scroll_viewport.top();

        Layout {
            panel_rect,
            scroll_viewport,
            content_h,
            header_rect,
            entry_dot,
            entry_kicker,
            title,
            module_path,
            tagline,
            btn_close,
            from_kicker,
            from_chips,
            into_kicker,
            into_chips,
            specimen_well,
            specimen,
            notes_divider_y,
            design_sections,
            snippet_box,
            snippet_lines,
            refs_kicker,
            ref_chips,
        }
    }

    /// **Phase 3 — Paint (`&State`, `&Layout`, pure)**.
    pub fn paint(
        state: &State,
        selected: ComponentId,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let spec = selected.spec();
        let pad_x = Space::S24.pts();
        let x0 = layout.panel_rect.left() + pad_x;

        // Floating overlay sheet: Borderless Contact shadow + subtle ground (1pt border in High Contrast)
        paint_card(p, layout.panel_rect, Radii::SURFACE, cs.neutral.subtle, cs);

        // 1. Pinned Header
        let dot_tone = match spec.status {
            ComponentStatus::Reviewed => status::Tone::Success,
            ComponentStatus::Unreviewed => status::Tone::Warning,
            ComponentStatus::Planned => status::Tone::Neutral,
        };
        paint_status_dot(p, layout.entry_dot, 3.0, dot_tone, cs);
        layout.entry_kicker.0.paint_at(p, layout.entry_kicker.1, Ink::Tertiary.resolve(cs));
        layout.title.0.paint_at(p, layout.title.1, Ink::Primary.resolve(cs));
        layout.module_path.0.paint_at(p, layout.module_path.1, Ink::Tertiary.resolve(cs));
        layout.tagline.0.paint_at(p, layout.tagline.1, Ink::Secondary.resolve(cs));

        button::paint(&state.btn_close, &layout.btn_close.0, &layout.btn_close.1, cs, p);
        p.line_segment(
            [pos2(layout.header_rect.left(), layout.header_rect.bottom()), pos2(layout.header_rect.right(), layout.header_rect.bottom())],
            hairline(cs),
        );

        // 2. Scrollable Body
        p.with_clip(layout.scroll_viewport, |p| {
            // Recipe pills
            layout.from_kicker.0.paint_at(p, layout.from_kicker.1, Ink::Tertiary.resolve(cs));
            layout.into_kicker.0.paint_at(p, layout.into_kicker.1, Ink::Tertiary.resolve(cs));

            for chip in layout.from_chips.iter().chain(layout.into_chips.iter()) {
                let hov = state.recipe_hovered == Some(chip.id);
                let cspec = chip.id.spec();
                let fill = if hov {
                    if chip.is_ingredient { cs.hue(Hue::Cyan).tint_fill } else { cs.accent().tint_fill }
                } else {
                    cs.neutral.canvas
                };
                let bdr = if hov {
                    if chip.is_ingredient { cs.hue(Hue::Cyan).border_strong } else { cs.accent().border_strong }
                } else {
                    cs.neutral.border_subtle
                };
                p.rect_filled(chip.rect, Radii::CHIP, fill);
                p.rect_stroke(chip.rect, Radii::CHIP, Stroke::new(1.0, bdr), StrokeKind::Inside);
                let dt = match cspec.status {
                    ComponentStatus::Reviewed => status::Tone::Success,
                    ComponentStatus::Unreviewed => status::Tone::Warning,
                    ComponentStatus::Planned => status::Tone::Neutral,
                };
                let dot_r = 3.0;
                let dot_x = chip.rect.left() + Space::S8.pts() + dot_r;
                paint_status_dot(p, pos2(dot_x, chip.rect.center().y), dot_r, dt, cs);
                let ly = chip.label.metrics.box_top_for_optical_center(chip.rect.center().y);
                chip.label.paint_at(p, pos2(dot_x + dot_r + Space::S4.pts(), ly), Ink::Primary.resolve(cs));
            }

            // Specimen canvas well
            p.rect_filled(layout.specimen_well, Radii::SURFACE, cs.neutral.canvas);
            p.rect_stroke(layout.specimen_well, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            paint_specimen(state, &layout.specimen, cs, p);

            // Structured Design Record + Code + Reference Apps
            p.line_segment(
                [pos2(x0, layout.notes_divider_y), pos2(layout.panel_rect.right() - pad_x, layout.notes_divider_y)],
                hairline(cs),
            );
            for sec in &layout.design_sections {
                sec.heading.0.paint_at(p, sec.heading.1, Ink::Tertiary.resolve(cs));
                if let Some((tag, tpos)) = &sec.points_tag {
                    tag.paint_at(p, *tpos, Ink::Tertiary.resolve(cs));
                }
                for (para, ppos) in &sec.paragraphs {
                    para.paint_at(p, *ppos, Ink::Secondary.resolve(cs));
                }
            }

            p.rect_filled(layout.snippet_box, Radii::SURFACE, cs.neutral.canvas);
            p.rect_stroke(layout.snippet_box, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            for (sh, pos) in &layout.snippet_lines {
                sh.paint_at(p, *pos, Ink::Primary.resolve(cs));
            }

            if let Some((rk, rpos)) = &layout.refs_kicker {
                rk.paint_at(p, *rpos, Ink::Tertiary.resolve(cs));
                for (sh, rect) in &layout.ref_chips {
                    p.rect_filled(*rect, Radii::CHIP, cs.neutral.canvas);
                    p.rect_stroke(*rect, Radii::CHIP, hairline(cs), StrokeKind::Inside);
                    sh.paint_centered(p, *rect, Ink::Secondary.resolve(cs));
                }
            }

            // Quiet scrollbar thumb when Design Record extends below the fold
            let view_h = layout.scroll_viewport.height();
            if layout.content_h > view_h + 1.0 {
                let track_top = layout.scroll_viewport.top() + Space::S8.pts();
                let track_h = (view_h - Space::S16.pts()).max(24.0);
                let thumb_h = (track_h * (view_h / layout.content_h)).clamp(24.0, track_h);
                let max_scroll = (layout.content_h - view_h).max(1.0);
                let frac = (state.scroll_y / max_scroll).clamp(0.0, 1.0);
                let thumb_y = track_top + (track_h - thumb_h) * frac;
                let thumb_w = Space::S4.pts();
                let thumb = Rect::from_min_size(
                    pos2(layout.scroll_viewport.right() - Space::S4.pts() - thumb_w, thumb_y),
                    vec2(thumb_w, thumb_h),
                );
                p.rect_filled(thumb, Radii::pill(thumb_w), cs.neutral.border.gamma_multiply(0.7));
            }
        });

        // 3. Floating Specimen Overlays (Popovers, Dialogs, Tooltips, Pickers)
        //    Painted AFTER the scroll clip at top z-order so menus never get clipped!
        paint_specimen_overlay(state, &layout.specimen, cs, p);
    }

fn layout_wrapped_chips(
    ids: &[ComponentId],
    origin: Pos2,
    max_x: f32,
    is_ingredient: bool,
    m: &MeasureCtx<'_>,
) -> (Vec<RecipeChipLayout>, f32) {
    let mut chips = Vec::with_capacity(ids.len());
    let h = Space::S24.pts();
    let gap = Space::S8.pts();
    let mut x = origin.x;
    let mut y = origin.y;
    for &id in ids {
        let label = shape_role(m, TextRole::Caption, Some(Weight::Strong), id.spec().name, 144.0, 1);
        // S8 left pad + 6pt dot + S4 gap + label + S8 right pad
        let w = (Space::S8.pts() + 6.0 + Space::S4.pts() + label.width() + Space::S8.pts()).ceil();
        if x > origin.x && x + w > max_x {
            x = origin.x;
            y += h + gap;
        }
        chips.push(RecipeChipLayout {
            id,
            rect: Rect::from_min_size(pos2(x, y), vec2(w, h)),
            label,
            is_ingredient,
        });
        x += w + gap;
    }
    (chips, y + h)
}

fn layout_specimen(
    state: &State,
    selected: ComponentId,
    origin: Pos2,
    width: f32,
    overlay_viewport: Rect,
    m: &MeasureCtx<'_>,
) -> (SpecimenLayout, f32) {
    match selected {
        ComponentId::Button => {
            let rows: [(&'static str, [(&'static str, Variant); 3]); 2] = [
                (
                    "Primary",
                    [
                        ("Save note", Variant::Primary),
                        ("Publish", Variant::PrimaryAccent),
                        ("Delete", Variant::PrimaryDanger),
                    ],
                ),
                (
                    "Quiet",
                    [
                        ("Secondary", Variant::Secondary),
                        ("Ghost", Variant::Ghost),
                        ("Delete…", Variant::GhostDanger),
                    ],
                ),
            ];
            let mut row_labels = Vec::with_capacity(2);
            let mut variants = Vec::with_capacity(6);
            let mut y = origin.y;

            for (row_name, items) in rows {
                let lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), row_name, 72.0, 1);
                let lbl_y = lbl.metrics.box_top_for_optical_center(y + 17.0);
                row_labels.push((lbl, pos2(origin.x, lbl_y)));
                let mut x = origin.x + Space::S64.pts() + Space::S8.pts();
                for (text, variant) in items {
                    let props = button::Props::new(variant).label(text);
                    let blay = button::layout(&props, pos2(x, y), m);
                    x += blay.rect.width() + Space::S8.pts();
                    variants.push((props, blay));
                }
                y += 34.0 + Space::S8.pts();
            }

            // Row 3: 2 desktop heights (30pt Compact vs 34pt Default) + copy feedback + disabled
            y += Space::S8.pts();
            let mut x = origin.x;
            let p_compact = button::Props::secondary("Compact").compact();
            let l_compact = button::layout(&p_compact, pos2(x, y + Space::Micro.pts()), m);
            x += l_compact.rect.width() + Space::S8.pts();

            let p_default = button::Props::secondary("Default");
            let l_default = button::layout(&p_default, pos2(x, y), m);
            x += l_default.rect.width() + Space::S8.pts();

            let p_copy = button::Props::secondary("Copy link").icon(phosphor::COPY).copy_feedback(true);
            let l_copy = button::layout(&p_copy, pos2(x, y), m);
            x += l_copy.rect.width() + Space::S8.pts();

            let p_dis = button::Props::secondary("Disabled").disabled(true);
            let l_dis = button::layout(&p_dis, pos2(x, y), m);

            // Row 4: Real Lockbook patterns (Sidebar header icons, Folder Home Split, Composer Send, Pin)
            y += 34.0 + Space::S16.pts();
            let kicker_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "LOCKBOOK PATTERNS",
                width,
                1,
            );
            let patterns_kicker = (kicker_sh, pos2(origin.x, y));
            y += patterns_kicker.0.height() + Space::S8.pts();

            let mut x2 = origin.x;
            let p_sb_search = button::Props::icon_only(Variant::Ghost, phosphor::SEARCH)
                .compact()
                .selected(state.sb_search_selected)
                .icon_morph(true);
            let l_sb_search = button::layout(&p_sb_search, pos2(x2, y), m);
            x2 += l_sb_search.rect.width() + Space::S4.pts();

            let p_sb_new = button::Props::icon_only(Variant::Ghost, phosphor::NOTE_PENCIL)
                .compact()
                .selected(state.sb_new_selected)
                .icon_morph(true);
            let l_sb_new = button::layout(&p_sb_new, pos2(x2, y), m);
            x2 += l_sb_new.rect.width() + Space::S12.pts();

            let p_split = button::split::Props::secondary("New note")
                .icon(phosphor::NOTE_PENCIL)
                .menu_open(state.split_menu_open);
            let l_split = button::split::layout(&p_split, pos2(x2, y), m);
            x2 += l_split.rect.width() + Space::S12.pts();

            let p_send = button::Props::icon_only(Variant::PrimaryAccent, phosphor::ARROW_UP)
                .compact()
                .pill(true);
            let l_send = button::layout(&p_send, pos2(x2, y), m);
            x2 += l_send.rect.width() + Space::S12.pts();

            let p_pin = button::Props::ghost("Pinned")
                .compact()
                .icon(phosphor::PUSH_PIN)
                .selected(state.pin_selected)
                .icon_morph(true);
            let l_pin = button::layout(&p_pin, pos2(x2, y), m);

            // Row 5: Width-locked loading, keyboard focus halo, shortcut button
            y += 30.0 + Space::S12.pts();
            let mut x3 = origin.x;
            let p_load = button::Props::primary("Saving").compact().loading(true);
            let l_load = button::layout(&p_load, pos2(x3, y), m);
            x3 += l_load.rect.width() + Space::S12.pts();

            let p_focus = button::Props::secondary("Focus Halo").compact();
            let l_focus = button::layout(&p_focus, pos2(x3, y), m);
            x3 += l_focus.rect.width() + Space::S12.pts();

            let p_sc = button::Props::secondary("Cancel").compact().shortcut("Esc");
            let l_sc = button::layout(&p_sc, pos2(x3, y), m);

            (
                SpecimenLayout::Button(Box::new(ButtonSpecimenLayout {
                    row_labels,
                    variants,
                    compact: (p_compact, l_compact),
                    default_btn: (p_default, l_default),
                    copy: (p_copy, l_copy),
                    shortcut: (p_sc, l_sc),
                    patterns_kicker,
                    sb_search: (p_sb_search, l_sb_search),
                    sb_new: (p_sb_new, l_sb_new),
                    split_btn: (p_split, l_split),
                    send_pill: (p_send, l_send),
                    pin: (p_pin, l_pin),
                    disabled: (p_dis, l_dis),
                    loading: (p_load, l_load),
                    focus_preview: (p_focus, l_focus),
                })),
                (y + 30.0) - origin.y,
            )
        }
        ComponentId::Color => {
            let label_w = Space::S64.pts();
            let cell_gap = Space::S4.pts();
            let swatch_h = Space::S16.pts() + Space::S4.pts();
            let cols = 12usize;
            let sw = ((width - label_w - (cols - 1) as f32 * cell_gap) / cols as f32).max(16.0);

            // Single aligned 1..12 step header across Neutral and all 6 chromatic hues.
            let header_y = origin.y;
            let mut neutral_headers = Vec::with_capacity(cols);
            for i in 0..cols {
                let x = origin.x + label_w + i as f32 * (sw + cell_gap);
                let num = format!("{}", i + 1);
                let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &num, sw.max(20.0), 1);
                let tx = x + (sw - sh.width()) * 0.5;
                neutral_headers.push((sh, pos2(tx, header_y)));
            }

            // 1. Neutral 12-step monotonic ramp
            let n_row_y = header_y + Space::S16.pts() + Space::S4.pts();
            let n_lbl_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Neutral", label_w - Space::S4.pts(), 1);
            let n_lbl_y = n_lbl_sh.metrics.box_top_for_optical_center(n_row_y + swatch_h * 0.5);
            let mut neutral_cells = Vec::with_capacity(cols);
            for i in 0..cols {
                let x = origin.x + label_w + i as f32 * (sw + cell_gap);
                let r = Rect::from_min_size(pos2(x, n_row_y), vec2(sw, swatch_h));
                neutral_cells.push(r);
            }

            // 2. Six peak-aligned 12-step chromatic hue ramps
            let mut y = n_row_y + swatch_h + Space::S12.pts();
            let hue_headers = Vec::new();
            let mut hue_rows = Vec::with_capacity(6);
            for name in ["Red", "Green", "Yellow", "Blue", "Magenta", "Cyan"] {
                let row_y = y;
                let lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), name, label_w - Space::S4.pts(), 1);
                let lbl_y = lbl.metrics.box_top_for_optical_center(row_y + swatch_h * 0.5);
                let mut cells = Vec::with_capacity(cols);
                for i in 0..cols {
                    let x = origin.x + label_w + i as f32 * (sw + cell_gap);
                    let r = Rect::from_min_size(pos2(x, row_y), vec2(sw, swatch_h));
                    cells.push(r);
                }
                hue_rows.push((lbl, pos2(origin.x, lbl_y), cells));
                y += swatch_h + Space::S4.pts();
            }
            let on_solid_glyph = shape_role(m, TextRole::Caption, Some(Weight::Strong), "A", 24.0, 1);

            (
                SpecimenLayout::Color {
                    neutral_headers,
                    neutral_label: (n_lbl_sh, pos2(origin.x, n_lbl_y)),
                    neutral_cells,
                    hue_headers,
                    hue_rows,
                    on_solid_glyph,
                },
                (y - Space::S4.pts()) - origin.y,
            )
        }
        ComponentId::Space => {
            let mut bars = Vec::new();
            let mut y = origin.y;
            let row_h = Space::S16.pts() + Space::S4.pts();
            let bar_h = Space::S8.pts();
            for sp in Space::ALL {
                let name = shape_role(
                    m,
                    TextRole::Mono,
                    Some(Weight::Strong),
                    &format!("{:<5} {:>2}pt", sp.name(), sp.pts() as u32),
                    96.0,
                    1,
                );
                // True 1:1 logical pt width so each step shows its real on-screen size.
                let bar_rect = Rect::from_min_size(
                    pos2(origin.x + 104.0, y + (row_h - bar_h) * 0.5),
                    vec2(sp.pts(), bar_h),
                );
                let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, row_h));
                bars.push((name, bar_rect, row_rect));
                y += row_h + Space::S4.pts();
            }
            y += Space::S12.pts();
            let gap = Space::S8.pts();
            let bw = ((width - gap * 3.0) / 4.0).max(76.0);
            let mut radii_boxes = Vec::new();
            for (i, (val, kind, rad)) in [
                ("6pt", "Compact", 6.0),
                ("8pt", "Control", 8.0),
                ("10pt", "Large", 10.0),
                ("12pt", "Surface", Radii::SURFACE),
            ]
            .into_iter()
            .enumerate()
            {
                let r = Rect::from_min_size(pos2(origin.x + i as f32 * (bw + gap), y), vec2(bw, Space::S48.pts()));
                let v_sh = shape_role(m, TextRole::Mono, Some(Weight::Strong), val, bw - Space::S8.pts(), 1);
                let k_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), kind, bw - Space::S8.pts(), 1);
                radii_boxes.push((v_sh, k_sh, r, rad));
            }
            (SpecimenLayout::Space { bars, radii_boxes }, (y + Space::S48.pts()) - origin.y)
        }
        ComponentId::Typography => {
            let mut rows = Vec::new();
            let mut y = origin.y;
            let meta_col = 144.0;
            for role in TextRole::ALL {
                let meta_str = format!("{} · {}/{}", role.name(), role.size(), role.line_height());
                let meta = shape_role(m, TextRole::Mono, Some(Weight::Regular), &meta_str, meta_col - Space::S8.pts(), 1);
                let sample = shape_role(m, role, None, "Lockbook 0123", (width - meta_col).max(120.0), 1);
                let h = sample.height().max(Space::S16.pts() + Space::S4.pts());
                let sample_pos = pos2(origin.x + meta_col, y);
                let sample_cy = sample_pos.y + sample.height() * 0.5;
                let meta_y = meta.metrics.box_top_for_optical_center(sample_cy);
                rows.push((meta, sample, pos2(origin.x, meta_y), sample_pos));
                y += h + Space::S8.pts();
            }
            (SpecimenLayout::Typography { rows }, (y - Space::S8.pts()) - origin.y)
        }
        ComponentId::Icon => {
            let cols = 3usize;
            let gap = Space::S8.pts();
            let cw = ((width - gap * 2.0) / 3.0).max(80.0);
            let ch = Space::S48.pts() + Space::S8.pts();

            // 1. UI Chrome — Phosphor Regular (resting) + Duotone (active toggle)
            let chrome_kicker_sh =
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "UI Chrome · Regular / Duotone", width, 1);
            let mut y = origin.y + chrome_kicker_sh.height() + Space::S8.pts();
            let chrome_kicker = (chrome_kicker_sh, origin);
            let chrome_icons = [
                ("Pin", phosphor::PUSH_PIN),
                ("History", phosphor::CLOCK),
                ("Thread", phosphor::CHATS),
                ("Sidebar", phosphor::SIDEBAR_SIMPLE),
                ("Search", phosphor::SEARCH),
                ("Settings", phosphor::GEAR),
            ];
            let mut chrome_cells = Vec::with_capacity(chrome_icons.len());
            for (i, (name, glyph)) in chrome_icons.into_iter().enumerate() {
                let r = i / cols;
                let c = i % cols;
                let rect = Rect::from_min_size(pos2(origin.x + c as f32 * (cw + gap), y + r as f32 * (ch + gap)), vec2(cw, ch));
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), name, cw - Space::S8.pts(), 1);
                chrome_cells.push((rect, glyph, sh));
            }
            y += 2.0 * ch + gap + Space::S16.pts();

            // 2. Vault Objects — 9 layered 24x24 SVGs (Color / Neutral inactive-tab)
            let object_kicker_sh =
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "Vault Objects · Color / Neutral", width, 1);
            let object_kicker = (object_kicker_sh, pos2(origin.x, y));
            y += object_kicker.0.height() + Space::S8.pts();
            let mut object_cells = Vec::with_capacity(FileIcon::ALL.len());
            for (i, icon) in FileIcon::ALL.into_iter().enumerate() {
                let r = i / cols;
                let c = i % cols;
                let rect = Rect::from_min_size(pos2(origin.x + c as f32 * (cw + gap), y + r as f32 * (ch + gap)), vec2(cw, ch));
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), icon.label(), cw - Space::S8.pts(), 1);
                object_cells.push((rect, icon, sh));
            }
            let total_h = (y + 3.0 * ch + 2.0 * gap) - origin.y;
            (SpecimenLayout::Icon { chrome_kicker, chrome_cells, object_kicker, object_cells }, total_h)
        }
        ComponentId::Surface => {
            // 1. Flat ground hierarchy separated by structural 1pt hairlines
            let g_kicker_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Grounds · Hairline pane seams",
                width,
                1,
            );
            let mut y = origin.y + g_kicker_sh.height() + Space::S8.pts();
            let grounds_kicker = (g_kicker_sh, origin);

            let strip_h = Space::S64.pts();
            let grounds_strip = Rect::from_min_size(pos2(origin.x, y), vec2(width, strip_h));
            let col_w = width / 3.0;
            let ground_specs = [
                ("Canvas", "neutral.canvas", SurfaceGround::Canvas),
                ("Chrome", "neutral.subtle", SurfaceGround::Chrome),
                ("Tinted", "accent.tint_bg", SurfaceGround::Tinted),
            ];
            let mut grounds = Vec::with_capacity(3);
            for (i, (t, s, g)) in ground_specs.into_iter().enumerate() {
                let r = Rect::from_min_size(pos2(origin.x + i as f32 * col_w, y), vec2(col_w, strip_h));
                let title = shape_role(m, TextRole::Body, Some(Weight::Strong), t, col_w - Space::S24.pts(), 1);
                let sub = shape_role(m, TextRole::Caption, Some(Weight::Regular), s, col_w - Space::S24.pts(), 1);
                grounds.push((r, title, sub, g));
            }
            y = grounds_strip.bottom() + Space::S16.pts();

            // 2. Borderless + Contact shadow Elevated cards & Focus Halo over a recessed Chrome stage
            let e_kicker_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Elevation · Borderless + Contact shadow & Focus Halo",
                width,
                1,
            );
            let elev_kicker = (e_kicker_sh, pos2(origin.x, y));
            y += elev_kicker.0.height() + Space::S8.pts();

            let stage_pad = Space::S16.pts();
            let card_h = Space::S64.pts() + Space::S8.pts();
            let elev_stage = Rect::from_min_size(pos2(origin.x, y), vec2(width, card_h + stage_pad * 2.0));
            let gap = Space::S16.pts();
            let cw = ((width - stage_pad * 2.0 - gap) * 0.5).max(100.0);
            let elev_specs = [
                ("Elevated", "Borderless + Contact", false),
                ("Focus Halo", "Keyboard focus only", true),
            ];
            let mut elev_cards = Vec::with_capacity(2);
            for (i, (t, s, halo)) in elev_specs.into_iter().enumerate() {
                let r = Rect::from_min_size(
                    pos2(origin.x + stage_pad + i as f32 * (cw + gap), y + stage_pad),
                    vec2(cw, card_h),
                );
                let title = shape_role(m, TextRole::Body, Some(Weight::Strong), t, cw - Space::S24.pts(), 1);
                let sub = shape_role(m, TextRole::Caption, Some(Weight::Regular), s, cw - Space::S24.pts(), 1);
                elev_cards.push((r, title, sub, halo));
            }

            (
                SpecimenLayout::Surface {
                    grounds_kicker,
                    grounds_strip,
                    grounds,
                    elev_kicker,
                    elev_stage,
                    elev_cards,
                },
                elev_stage.bottom() - origin.y,
            )
        }
        ComponentId::Motion => {
            let mut bx = origin.x;
            let p_trig = button::Props::primary(if state.motion_active { "Reverse" } else { "Trigger" }).compact();
            let l_trig = button::layout(&p_trig, pos2(bx, origin.y), m);
            bx += l_trig.rect.width() + Space::S8.pts();

            let p_fade = button::Props::secondary(if state.motion_fade.is_open() { "Hide fade" } else { "Show fade" }).compact();
            let l_fade = button::layout(&p_fade, pos2(bx, origin.y), m);
            bx += l_fade.rect.width() + Space::S8.pts();

            let p_anc = button::Props::secondary(if state.motion_anchored.is_open() { "Hide anchored" } else { "Show anchored" }).compact();
            let l_anc = button::layout(&p_anc, pos2(bx, origin.y), m);

            let y1 = l_trig.rect.bottom() + Space::S16.pts();
            let track_h = Space::S8.pts();
            let row_h = Space::S16.pts();
            let lbl_w = 112.0;
            let track_x = origin.x + lbl_w + Space::S8.pts();
            let track_w = (width - lbl_w - Space::S8.pts()).max(64.0);

            let q_lbl = (shape_role(m, TextRole::Mono, Some(Weight::Regular), "Quick  · 120ms", lbl_w, 1), pos2(origin.x, y1));
            let q_track = Rect::from_min_size(pos2(track_x, y1 + (row_h - track_h) * 0.5), vec2(track_w, track_h));

            let y2 = y1 + Space::S24.pts();
            let s_lbl = (shape_role(m, TextRole::Mono, Some(Weight::Regular), "Smooth · 220ms", lbl_w, 1), pos2(origin.x, y2));
            let s_track = Rect::from_min_size(pos2(track_x, y2 + (row_h - track_h) * 0.5), vec2(track_w, track_h));

            let y3 = y2 + Space::S24.pts();
            let g_lbl = (shape_role(m, TextRole::Mono, Some(Weight::Regular), "Gentle · 320ms", lbl_w, 1), pos2(origin.x, y3));
            let g_track = Rect::from_min_size(pos2(track_x, y3 + (row_h - track_h) * 0.5), vec2(track_w, track_h));

            // Side-by-side live abstract parent-to-child Presence stages: Fade vs Anchored
            let cap_y = y3 + row_h + Space::S16.pts();
            let cap_cols = row_place(
                Rect::from_min_size(pos2(origin.x, cap_y), vec2(width, Space::S16.pts())),
                Space::S12.pts(),
                &[Slot::Grow(1.0), Slot::Grow(1.0)],
            );
            let fade_cap_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "Fade · in place", cap_cols[0].width(), 1);
            let anc_cap_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "Anchored · 6pt from edge", cap_cols[1].width(), 1);
            let stage_top = cap_y + fade_cap_sh.height().max(anc_cap_sh.height()) + Space::S4.pts();
            let stage_h = Space::S64.pts() + Space::S16.pts();
            let stage_rect = Rect::from_min_size(pos2(origin.x, stage_top), vec2(width, stage_h));
            let cols = row_place(stage_rect, Space::S12.pts(), &[Slot::Grow(1.0), Slot::Grow(1.0)]);
            let fade_stage = cols[0];
            let anchored_stage = cols[1];

            let layout_pair = |stage: Rect, badge_txt: &'static str, badge_tone: status::Tone, btn_txt: &'static str| {
                let card = pad(stage, Insets::uniform(Space::S8.pts()));
                let bp = badge::Props::new(badge_txt, badge_tone).with_dot();
                let bm = badge::measure(&bp, m);
                let btn_p = button::Props::secondary(btn_txt).compact();
                let btn_m = button::measure(&btn_p, m);
                let btn_h = btn_m.rect.height();
                let gap = Space::S8.pts();
                let pair_w = bm.rect.width() + gap + btn_m.rect.width();
                let px = card.center().x - pair_w * 0.5;
                let bl = bm.at(pos2(px, card.center().y - badge::HEIGHT * 0.5));
                let btn_l = btn_m.at(pos2(px + bl.rect.width() + gap, card.center().y - btn_h * 0.5));
                (card, (bp, bl), (btn_p, btn_l))
            };

            let (fade_card, fade_badge, fade_child_btn) = layout_pair(fade_stage, "Synced", status::Tone::Success, "Open");
            let (anchored_card, anchored_badge, anchored_child_btn) =
                layout_pair(anchored_stage, "Saved", status::Tone::Accent, "Undo");
            (
                SpecimenLayout::Motion(Box::new(MotionSpecimenLayout {
                    trigger: (p_trig, l_trig),
                    fade_btn: (p_fade, l_fade),
                    anchored_btn: (p_anc, l_anc),
                    quick_label: q_lbl,
                    quick_track: q_track,
                    smooth_label: s_lbl,
                    smooth_track: s_track,
                    gentle_label: g_lbl,
                    gentle_track: g_track,
                    fade_caption: (fade_cap_sh, cap_cols[0].min),
                    fade_stage,
                    fade_card,
                    fade_badge,
                    fade_child_btn,
                    anchored_caption: (anc_cap_sh, cap_cols[1].min),
                    anchored_stage,
                    anchored_card,
                    anchored_badge,
                    anchored_child_btn,
                })),
                stage_rect.bottom() - origin.y,
            )
        }
        ComponentId::Layout => {
            let budget = Rect::from_min_size(origin, vec2(width, Space::S64.pts() + Space::S48.pts()));
            let halves = col_place(pad(budget, Insets::uniform(Space::S8.pts())), Space::S8.pts(), &[Slot::Fixed(44.0), Slot::Grow(1.0)]);
            let row_slots = row_place(halves[0], Space::S8.pts(), &[Slot::Fixed(72.0), Slot::Grow(1.0), Slot::Grow(2.0)]);
            let row_rects: Vec<_> = row_slots
                .into_iter()
                .zip(["Fix 72", "Grow 1", "Grow 2"])
                .map(|(r, n)| {
                    (r, shape_role(m, TextRole::Mono, Some(Weight::Strong), n, r.width() - Space::S8.pts(), 1))
                })
                .collect();
            let col_slots = row_place(halves[1], Space::S8.pts(), &[Slot::Grow(1.0), Slot::Fixed(112.0)]);
            let col_rects: Vec<_> = col_slots
                .into_iter()
                .zip(["Grow 1", "Fix 112"])
                .map(|(r, n)| {
                    (r, shape_role(m, TextRole::Mono, Some(Weight::Strong), n, r.width() - Space::S8.pts(), 1))
                })
                .collect();
            (SpecimenLayout::LayoutDemo { budget, row_rects, col_rects }, budget.height())
        }
        ComponentId::Interact => {
            let pad_rect = Rect::from_min_size(origin, vec2(width.min(352.0), Space::S64.pts()));
            let pad_label = shape_role(m, TextRole::Body, Some(Weight::Strong), "Hover, press, drag off, or click", 288.0, 1);
            let stats = format!(
                "hov={}  prs={}  clicks={}",
                state.interact_pad.hovered(),
                state.interact_pad.pressed(),
                state.interact_clicks
            );
            let stats_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &stats, width, 1);
            let stats_y = pad_rect.bottom() + Space::S8.pts();
            let total_h = (stats_y + stats_sh.height()) - origin.y;
            let stats_line = (stats_sh, pos2(origin.x, stats_y));
            (SpecimenLayout::InteractDemo { pad_rect, pad_label, stats_line }, total_h)
        }
        ComponentId::FocusActions => {
            let demo = &state.focus_demo;
            let catalog = demo.build_catalog();
            let gap = Space::S8.pts();

            // 1. Live Active Focus Path breadcrumb bar
            let path_rect = Rect::from_min_size(origin, vec2(width, Space::S32.pts()));
            let crumbs = catalog.focus_path().breadcrumbs();
            let path_label = shape_role(
                m,
                TextRole::Mono,
                Some(Weight::Strong),
                &crumbs,
                (width - Space::S16.pts()).max(120.0),
                1,
            );

            // 2. Interactive two-pane stage (+ optional trapped modal overlay)
            let stage_y = path_rect.bottom() + gap;
            let pane_h = 108.0_f32;
            let footer_h = 30.0_f32;
            let stage_h = Space::S12.pts() + pane_h + Space::S8.pts() + footer_h + Space::S12.pts();
            let stage_rect = Rect::from_min_size(pos2(origin.x, stage_y), vec2(width, stage_h));
            let stage_inner = pad(stage_rect, Insets::uniform(Space::S12.pts()));
            let stage_rows = col_place(
                stage_inner,
                Space::S8.pts(),
                &[Slot::Fixed(pane_h), Slot::Fixed(footer_h)],
            );
            let pane_cols = row_place(stage_rows[0], gap, &[Slot::Grow(1.0), Slot::Grow(1.0)]);
            let tree_card = pane_cols[0];
            let editor_card = pane_cols[1];

            let tree_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::FileTree);
            let tree_inner = pad(tree_card, Insets::uniform(Space::S8.pts()));
            let tree_title_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "FILE TREE · ↑↓", tree_inner.width(), 1);
            let tree_title = (tree_title_sh, tree_inner.min);
            let tree_btn_slots = col_place(
                Rect::from_min_max(
                    pos2(tree_inner.left(), tree_inner.top() + Space::S24.pts()),
                    tree_inner.max,
                ),
                Space::S4.pts(),
                &[Slot::Fixed(30.0), Slot::Fixed(30.0)],
            );
            // Active selection uses AccentTint when File Tree is focused; when focus
            // moves to Note Editor, File Tree keeps its selection in a quiet neutral fill.
            let p_road = button::Props::ghost("roadmap.md")
                .compact()
                .selected(tree_active && demo.tree_focus.is_focused(DemoTreeItem::Roadmap));
            let p_ideas = button::Props::ghost("ideas.md")
                .compact()
                .selected(tree_active && demo.tree_focus.is_focused(DemoTreeItem::Ideas));
            let tree_btns = [
                (p_road, button::layout_in(&p_road, tree_btn_slots[0], m)),
                (p_ideas, button::layout_in(&p_ideas, tree_btn_slots[1], m)),
            ];

            let ed_inner = pad(editor_card, Insets::uniform(Space::S8.pts()));
            let editor_title_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "NOTE EDITOR", ed_inner.width(), 1);
            let editor_title = (editor_title_sh, ed_inner.min);
            let ed_btn_slots = col_place(
                Rect::from_min_max(
                    pos2(ed_inner.left(), ed_inner.top() + Space::S24.pts()),
                    ed_inner.max,
                ),
                Space::S4.pts(),
                &[Slot::Fixed(30.0), Slot::Fixed(30.0)],
            );
            let p_bold = button::Props::ghost("Bold")
                .compact()
                .shortcut("⌘B");
            let p_copy = button::Props::ghost("Copy")
                .compact()
                .copy_feedback(true)
                .shortcut("⌘C");
            let editor_btns = [
                (p_bold, button::layout_in(&p_bold, ed_btn_slots[0], m)),
                (p_copy, button::layout_in(&p_copy, ed_btn_slots[1], m)),
            ];

            let p_modal_btn = button::Props::secondary("Open Modal")
                .compact()
                .shortcut("⇧⌘M");
            let m_modal = button::measure(&p_modal_btn, m);
            let modal_trigger = (
                p_modal_btn,
                m_modal.at(pos2(stage_rows[1].left(), stage_rows[1].top())),
            );

            let modal_overlay = demo.modal_open.then(|| {
                let card = Rect::from_center_size(
                    stage_rect.center(),
                    vec2((stage_rect.width() - Space::S48.pts()).min(264.0), 120.0),
                );
                let inner = pad(card, Insets::uniform(Space::S12.pts()));
                let title_sh = shape_role(
                    m,
                    TextRole::Body,
                    Some(Weight::Strong),
                    &format!("Delete {}?", demo.active_file_name()),
                    inner.width(),
                    1,
                );
                let sub_sh = shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Regular),
                    "Tab trapped · background occluded",
                    inner.width(),
                    1,
                );
                let title = (title_sh, inner.min);
                let subtitle = (sub_sh, pos2(inner.left(), inner.top() + Space::S24.pts()));

                let p_cancel = button::Props::secondary("Cancel").compact();
                let p_confirm = button::Props::primary_danger("Delete").compact();
                let m_cancel = button::measure(&p_cancel, m);
                let m_confirm = button::measure(&p_confirm, m);
                let btn_y = inner.bottom() - 30.0;
                let confirm_x = inner.right() - m_confirm.rect.width();
                let cancel_x = confirm_x - Space::S8.pts() - m_cancel.rect.width();
                FocusDemoModalLayout {
                    card,
                    title,
                    subtitle,
                    btns: [
                        (p_cancel, m_cancel.at(pos2(cancel_x, btn_y))),
                        (p_confirm, m_confirm.at(pos2(confirm_x, btn_y))),
                    ],
                }
            });

            // 3. Live Contextual Action Surface (exact output of ActionCatalog::palette_items)
            let pal_y = stage_rect.bottom() + Space::S12.pts();
            let pal_head_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "ACTIVE ACTION SURFACE · INNERMOST FIRST",
                width,
                1,
            );
            let palette_heading = (pal_head_sh, pos2(origin.x, pal_y));

            let innermost_scope = catalog.focus_path().innermost().map(|e| e.id);
            let items = catalog.palette_items();
            let mut row_y = pal_y + Space::S24.pts();
            let row_h = Space::S32.pts();
            let mut palette_rows = Vec::with_capacity(items.len().min(4));
            for act in items.into_iter().take(4) {
                let rect = Rect::from_min_size(pos2(origin.x, row_y), vec2(width, row_h));
                let cy = rect.center().y;
                let scope_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), act.scope_label, 112.0, 1);
                let scope_pos = pos2(rect.left() + Space::S8.pts(), scope_sh.metrics.box_top_for_optical_center(cy));
                let title_x = rect.left() + 116.0;
                let title_sh = shape_role(
                    m,
                    TextRole::Body,
                    Some(Weight::Regular),
                    act.title,
                    (width - 172.0).max(80.0),
                    1,
                );
                let title_pos = pos2(title_x, title_sh.metrics.box_top_for_optical_center(cy));
                let shortcut = act.shortcut.map(|ch| {
                    let lbl = ch.display_label();
                    let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &lbl, 64.0, 1);
                    let pos = pos2(
                        rect.right() - Space::S8.pts() - sh.width(),
                        sh.metrics.box_top_for_optical_center(cy),
                    );
                    (sh, pos)
                });
                palette_rows.push(FocusDemoActionRow {
                    action: act.id,
                    is_innermost: Some(act.scope) == innermost_scope,
                    rect,
                    scope: (scope_sh, scope_pos),
                    title: (title_sh, title_pos),
                    shortcut,
                });
                row_y += row_h + Space::S4.pts();
            }

            let last_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &demo.last_dispatch, width, 1);
            let last_y = row_y + Space::S4.pts();
            let total_h = (last_y + last_sh.height()) - origin.y;
            let last_line = (last_sh, pos2(origin.x, last_y));

            (
                SpecimenLayout::FocusActionsDemo(Box::new(FocusActionsDemoLayout {
                    path_rect,
                    path_label,
                    stage_rect,
                    tree_card,
                    tree_title,
                    tree_btns,
                    editor_card,
                    editor_title,
                    editor_btns,
                    modal_trigger,
                    modal_overlay,
                    palette_heading,
                    palette_rows,
                    last_line,
                })),
                total_h,
            )
        }
        ComponentId::Checkbox => {
            let mut y = origin.y;

            // 1. Live interactive tri-state row
            let live_k_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "INTERACTIVE STATES", width, 1);
            let live_kicker = (live_k_sh, pos2(origin.x, y));
            y += live_kicker.0.height() + Space::S8.pts();

            let live_labels = ["Unchecked", "Checked", "Mixed"];
            let col_w = (width / 3.0).floor();
            let live_items: [(checkbox::Props<'static>, checkbox::Layout); 3] =
                std::array::from_fn(|i| {
                    let props = checkbox::Props::new(state.cb_live_vals[i]).label(live_labels[i]);
                    let lay = checkbox::layout(&props, pos2(origin.x + col_w * i as f32, y), m);
                    (props, lay)
                });
            y += checkbox::ROW_HEIGHT + Space::S16.pts();

            // 2. State Matrix (Rest / Hover / Focus / Pressed / Disabled)
            let mat_k_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "STATE MATRIX", width, 1);
            let matrix_kicker = (mat_k_sh, pos2(origin.x, y));
            y += matrix_kicker.0.height() + Space::S8.pts();

            let row_label_w = 84.0;
            let cell_col_w = ((width - row_label_w) / 3.0).floor();
            let row_names = ["Unchecked", "Checked", "Disabled"];
            let mut matrix_row_labels = Vec::with_capacity(3);
            let mut matrix_cells = Vec::with_capacity(9);

            let matrix_spec: [[(checkbox::State, checkbox::Props<'static>); 3]; 3] = [
                [
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::unchecked().label("Rest")),
                    (checkbox::State::preview(1.0, 0.0, false), checkbox::Props::unchecked().label("Hover")),
                    (checkbox::State::preview(0.0, 0.0, true), checkbox::Props::unchecked().label("Focus")),
                ],
                [
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::checked().label("Rest")),
                    (checkbox::State::preview(1.0, 0.0, false), checkbox::Props::checked().label("Hover")),
                    (checkbox::State::preview(1.0, 1.0, false), checkbox::Props::checked().label("Press")),
                ],
                [
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::unchecked().label("Off").disabled(true)),
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::checked().label("On").disabled(true)),
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::indeterminate().label("Mixed").disabled(true)),
                ],
            ];

            for (r_idx, (r_name, cells)) in row_names.into_iter().zip(matrix_spec).enumerate() {
                let row_y = y + r_idx as f32 * (checkbox::ROW_HEIGHT + Space::S8.pts());
                let lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), r_name, row_label_w - Space::S8.pts(), 1);
                let lbl_y = lbl.metrics.box_top_for_optical_center(row_y + checkbox::ROW_HEIGHT * 0.5);
                matrix_row_labels.push((lbl, pos2(origin.x, lbl_y)));
                for (c_idx, (st, props)) in cells.into_iter().enumerate() {
                    let cx = origin.x + row_label_w + c_idx as f32 * cell_col_w;
                    let clay = checkbox::layout(&props, pos2(cx, row_y), m);
                    matrix_cells.push((st, props, clay));
                }
            }
            let matrix_row_labels: [(ShapedText, Pos2); 3] =
                matrix_row_labels.try_into().ok().expect("3 matrix rows");
            y += 3.0 * checkbox::ROW_HEIGHT + 2.0 * Space::S8.pts() + Space::S16.pts();

            // 3. Compact Checklist Row Example (editor / Import Artifacts pattern)
            let cl_k_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "COMPACT CHECKLIST", width, 1);
            let checklist_kicker = (cl_k_sh, pos2(origin.x, y));
            y += checklist_kicker.0.height() + Space::S8.pts();

            let card_top = y;
            let card_pad_x = Space::S12.pts();
            let card_pad_y = Space::S8.pts();
            let row_h = 28.0;

            let checked_cnt = state.cb_list_vals.iter().filter(|&&v| v).count();
            let parent_state = match checked_cnt {
                0 => CheckState::Unchecked,
                3 => CheckState::Checked,
                _ => CheckState::Indeterminate,
            };
            let parent_props = checkbox::Props::new(parent_state).label("Select all artifacts");
            let parent_rect = Rect::from_min_size(
                pos2(origin.x + card_pad_x, card_top + card_pad_y),
                vec2((width - card_pad_x * 2.0 - 44.0).max(96.0), row_h),
            );
            let parent_lay = checkbox::layout_in(&parent_props, parent_rect, m);
            let count_sh = shape_role(
                m,
                TextRole::Mono,
                Some(Weight::Regular),
                &format!("{checked_cnt} / 3"),
                40.0,
                1,
            );
            let count_pos = pos2(
                origin.x + width - card_pad_x - count_sh.width(),
                count_sh.metrics.box_top_for_optical_center(parent_rect.center().y),
            );

            let checklist_divider_y = parent_rect.bottom() + Space::S4.pts();
            let items_top = checklist_divider_y + Space::S4.pts();

            let item_defs: [(&'static str, &'static str); 3] = [
                ("roadmap.md", "12 KB"),
                ("architecture.md", "8 KB"),
                ("scratchpad.md", "3 KB"),
            ];
            let checklist_rows: [(Rect, checkbox::Props<'static>, checkbox::Layout, ShapedText, Pos2); 3] =
                std::array::from_fn(|i| {
                    let (name, meta) = item_defs[i];
                    let ry = items_top + i as f32 * row_h;
                    let row_rect = Rect::from_min_size(
                        pos2(origin.x + Space::S4.pts(), ry),
                        vec2(width - Space::S8.pts(), row_h),
                    );
                    let meta_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), meta, 56.0, 1);
                    let meta_pos = pos2(
                        row_rect.right() - Space::S8.pts() - meta_sh.width(),
                        meta_sh.metrics.box_top_for_optical_center(row_rect.center().y),
                    );
                    let cb_props = checkbox::Props::from_bool(state.cb_list_vals[i]).label(name);
                    let cb_rect = Rect::from_min_size(
                        pos2(origin.x + card_pad_x, ry),
                        vec2((meta_pos.x - (origin.x + card_pad_x) - Space::S8.pts()).max(80.0), row_h),
                    );
                    let cb_lay = checkbox::layout_in(&cb_props, cb_rect, m);
                    (row_rect, cb_props, cb_lay, meta_sh, meta_pos)
                });

            let card_bot = items_top + 3.0 * row_h + card_pad_y;
            let checklist_card = Rect::from_min_max(
                pos2(origin.x, card_top),
                pos2(origin.x + width, card_bot),
            );

            (
                SpecimenLayout::Checkbox(Box::new(CheckboxSpecimenLayout {
                    live_kicker,
                    live_items,
                    matrix_kicker,
                    matrix_row_labels,
                    matrix_cells,
                    checklist_kicker,
                    checklist_card,
                    checklist_divider_y,
                    checklist_parent: (parent_props, parent_lay),
                    checklist_count: (count_sh, count_pos),
                    checklist_rows,
                })),
                card_bot - origin.y,
            )
        }
        ComponentId::Status => {
            let specs = [
                badge::Props::new("Synced", status::Tone::Success).with_dot(),
                badge::Props::new("Active", status::Tone::Accent).with_dot(),
                badge::Props::new("Offline", status::Tone::Warning).with_icon(phosphor::WARNING),
                badge::Props::new("Error", status::Tone::Danger).with_icon(phosphor::X_CIRCLE),
                badge::Props::new("v3", status::Tone::Info),
            ];
            let mut badges = Vec::new();
            let mut bx = origin.x;
            let mut by = origin.y;
            let gap = Space::S8.pts();
            for bp in specs {
                let bm = badge::measure(&bp, m);
                if bx > origin.x && bx + bm.rect.width() > origin.x + width {
                    bx = origin.x;
                    by += badge::HEIGHT + gap;
                }
                let bl = bm.at(pos2(bx, by));
                bx += bl.rect.width() + gap;
                badges.push((bp, bl));
            }
            let y1 = by + badge::HEIGHT + Space::S16.pts();
            let bar_w = (width - 120.0).max(96.0);
            let bar_h = Space::S8.pts();
            let l1 = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Sync · 68%", 112.0, 1);
            let l2 = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Quota · 92%", 112.0, 1);
            let cy1 = y1 + Space::S8.pts();
            let cy2 = y1 + Space::S24.pts() + Space::S8.pts();
            let progress_rects = vec![
                (
                    l1,
                    pos2(origin.x, y1),
                    Rect::from_min_size(pos2(origin.x + 116.0, cy1 - bar_h * 0.5), vec2(bar_w, bar_h)),
                    0.68,
                    status::Tone::Accent,
                ),
                (
                    l2,
                    pos2(origin.x, y1 + Space::S24.pts()),
                    Rect::from_min_size(pos2(origin.x + 116.0, cy2 - bar_h * 0.5), vec2(bar_w, bar_h)),
                    0.92,
                    status::Tone::Warning,
                ),
            ];
            let y2 = y1 + Space::S48.pts() + Space::S8.pts();
            let row_cy = y2 + Space::S8.pts();
            let spinner_center = pos2(origin.x + Space::S8.pts(), row_cy);
            let spin_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Spinner", 72.0, 1);
            let spin_y = spin_sh.metrics.box_top_for_optical_center(row_cy);
            let spinner_label = (spin_sh, pos2(origin.x + Space::S24.pts(), spin_y));
            let dx = origin.x + 128.0;
            let status_dots = vec![
                (pos2(dx, row_cy), status::Tone::Success),
                (pos2(dx + Space::S12.pts(), row_cy), status::Tone::Warning),
                (pos2(dx + Space::S24.pts(), row_cy), status::Tone::Danger),
            ];
            let dots_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Status dots", 120.0, 1);
            let dots_y = dots_sh.metrics.box_top_for_optical_center(row_cy);
            let status_dots_label = (dots_sh, pos2(dx + Space::S32.pts() + Space::S4.pts(), dots_y));
            (
                SpecimenLayout::Status {
                    badges,
                    progress_rects,
                    spinner_center,
                    spinner_label,
                    status_dots,
                    status_dots_label,
                },
                (y2 + Space::S16.pts()) - origin.y,
            )
        }
        ComponentId::TextInput => {
            let d = &state.text_input_demo;
            let mut y = origin.y;

            let t_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "EDITABLE FIELD", width, 1);
            let title_kicker = (t_k, pos2(origin.x, y));
            y += title_kicker.0.height() + Space::S8.pts();
            let title_field = text_input::layout(&d.title, &text_input_title_props(), pos2(origin.x, y), width, m);
            y = title_field.rect.bottom() + Space::S16.pts();

            let s_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "BORDERLESS SEARCH BAR", width, 1);
            let search_kicker = (s_k, pos2(origin.x, y));
            y += search_kicker.0.height() + Space::S8.pts();
            let search_field = text_input::layout(&d.search, &text_input_search_props(), pos2(origin.x, y), width, m);
            y = search_field.rect.bottom() + Space::S16.pts();

            let st_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "ERROR & DISABLED STATES", width, 1);
            let states_kicker = (st_k, pos2(origin.x, y));
            y += states_kicker.0.height() + Space::S8.pts();
            let err_props = text_input_error_props(d.error_field.text.contains('/'));
            let error_field = text_input::layout(&d.error_field, &err_props, pos2(origin.x, y), width, m);
            y = error_field.rect.bottom() + Space::S12.pts();

            let disabled_field = text_input::layout(&d.disabled, &text_input_disabled_props(), pos2(origin.x, y), width, m);
            y = disabled_field.rect.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 1);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::TextInput(Box::new(TextInputSpecimenLayout {
                    title_kicker,
                    title_field,
                    search_kicker,
                    search_field,
                    states_kicker,
                    error_field,
                    disabled_field,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::Controls => {
            let d = &state.controls_demo;
            let mut y = origin.y;

            // 1. Switch
            let sw_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "SWITCH", width, 1);
            let sw_kicker = (sw_k, pos2(origin.x, y));
            y += sw_kicker.0.height() + Space::S8.pts();
            let p_sw1 = switch::Props::new(d.sync_on).label("Offline sync");
            let l_sw1 = switch::layout(&p_sw1, pos2(origin.x, y), m);
            let p_sw2 = switch::Props::new(d.compact_on).label("Compact");
            let l_sw2 = switch::layout(&p_sw2, pos2(l_sw1.rect.right() + Space::S16.pts(), y), m);
            let p_sw3 = switch::Props::new(true).label("Locked").disabled(true);
            let l_sw3 = switch::layout(&p_sw3, pos2(l_sw2.rect.right() + Space::S16.pts(), y), m);
            y += switch::ROW_HEIGHT + Space::S16.pts();

            // 2. SegmentedControl
            let seg_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "SEGMENTED CONTROL", width, 1);
            let seg_kicker = (seg_k, pos2(origin.x, y));
            y += seg_kicker.0.height() + Space::S8.pts();
            let seg_props = segmented::Props::new(&SEG_LABELS)
                .icons(&SEG_ICONS)
                .selected(d.seg_idx)
                .compact(true);
            let seg_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width.min(312.0), segmented::HEIGHT_COMPACT));
            let seg = segmented::layout_in(&seg_props, seg_rect, m);
            y = seg.rect.bottom() + Space::S16.pts();

            // 3. Thread-style Discrete Step Slider
            let sl_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "DISCRETE STEP SLIDER · INLINE TOGGLE", width, 1);
            let sl_kicker = (sl_k, pos2(origin.x, y));
            y += sl_kicker.0.height() + Space::S8.pts();
            let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                .selected(d.sl_effort)
                .action(phosphor::LIGHTNING, "Ultrafast", d.sl_ultrafast);
            let sl = slider::layout(&sl_props, pos2(origin.x, y), width, m);
            y = sl.rect.bottom() + Space::S16.pts();

            // 4. Semantic Chips
            let ch_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "SEMANTIC CHIPS", width, 1);
            let chips_kicker = (ch_k, pos2(origin.x, y));
            y += chips_kicker.0.height() + Space::S8.pts();
            let mut chips = Vec::new();
            let mut cx = origin.x;
            let mut cy = y;
            let gap = Space::S8.pts();

            let clickable_specs = [
                (0usize, chip::Props::new("rust").tone(status::Tone::Accent).dot(true).clickable(true).selected(d.chip_selected[0])),
                (1usize, chip::Props::new("synced").tone(status::Tone::Success).icon(phosphor::CHECK_CIRCLE).clickable(true).selected(d.chip_selected[1])),
            ];
            for (idx, cp) in clickable_specs {
                let cm = chip::measure(&cp, m);
                if cx > origin.x && cx + cm.rect.width() > origin.x + width {
                    cx = origin.x;
                    cy += chip::HEIGHT + gap;
                }
                let cl = cm.at(pos2(cx, cy));
                cx += cl.rect.width() + gap;
                chips.push((idx, cp, cl));
            }
            for (i, &tag) in DISMISS_TAGS.iter().enumerate() {
                if d.chip_dismissed[i] {
                    continue;
                }
                let cp = chip::Props::new(tag)
                    .tone(if i == 0 { status::Tone::Warning } else { status::Tone::Neutral })
                    .dismissible(true);
                let cm = chip::measure(&cp, m);
                if cx > origin.x && cx + cm.rect.width() > origin.x + width {
                    cx = origin.x;
                    cy += chip::HEIGHT + gap;
                }
                let cl = cm.at(pos2(cx, cy));
                cx += cl.rect.width() + gap;
                chips.push((2 + i, cp, cl));
            }
            let chip_reset = if d.chip_dismissed.iter().any(|&v| v) {
                let rp = button::Props::ghost("Reset tags").compact();
                let rm = button::measure(&rp, m);
                if cx > origin.x && cx + rm.rect.width() > origin.x + width {
                    cx = origin.x;
                    cy += chip::HEIGHT + gap;
                }
                let rm_h = rm.rect.height();
                let rl = rm.at(pos2(cx, cy + (chip::HEIGHT - rm_h) * 0.5));
                Some((rp, rl))
            } else {
                None
            };
            y = cy + chip::HEIGHT + Space::S16.pts();

            // 5. Keycaps (static + live click-to-capture)
            let kc_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "KEYCAPS · CLICK TO REBIND", width, 1);
            let kc_kicker = (kc_k, pos2(origin.x, y));
            y += kc_kicker.0.height() + Space::S8.pts();
            let mut kx = origin.x;
            let static_defs = [
                keycap::Props::new("⌘K"),
                keycap::Props::new("⇧⌘P"),
                keycap::Props::new("Esc").muted(true),
            ];
            let mut kc_static_vec = Vec::with_capacity(3);
            for kp in static_defs {
                let kl = keycap::layout(&kp, pos2(kx, y), m);
                kx += kl.rect.width() + Space::S8.pts();
                kc_static_vec.push((kp, kl));
            }
            let kc_static: [(keycap::Props<'static>, keycap::Layout); 3] =
                kc_static_vec.try_into().ok().expect("3 static keycaps");

            kx += Space::S8.pts();
            let rebind_lbl_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Rebind:", 56.0, 1);
            let rebind_lbl_y = rebind_lbl_sh.metrics.box_top_for_optical_center(y + keycap::HEIGHT * 0.5);
            let kc_rebind_label = (rebind_lbl_sh, pos2(kx, rebind_lbl_y));
            kx += kc_rebind_label.0.width() + Space::S8.pts();
            let rebind_props = keycap::Props::new(&d.kc_label)
                .interactive(true)
                .capturing(d.kc_capturing);
            let kc_rebind = keycap::layout(&rebind_props, pos2(kx, y), m);
            y += keycap::HEIGHT + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 1);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::Controls(Box::new(ControlsSpecimenLayout {
                    sw_kicker,
                    sw_sync: (p_sw1, l_sw1),
                    sw_compact: (p_sw2, l_sw2),
                    sw_disabled: (p_sw3, l_sw3),
                    seg_kicker,
                    seg,
                    sl_kicker,
                    sl,
                    chips_kicker,
                    chips,
                    chip_reset,
                    kc_kicker,
                    kc_static,
                    kc_rebind_label,
                    kc_rebind,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::Callout => {
            let d = &state.callout_demo;
            let mut y = origin.y;

            // 1. Accent-rail inline callouts across tones
            let c_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "ACCENT-RAIL CALLOUTS", width, 1);
            let callouts_kicker = (c_k, pos2(origin.x, y));
            y += callouts_kicker.0.height() + Space::S8.pts();

            let p_tip = callout::Props::new(status::Tone::Accent, "End-to-end encrypted")
                .body("Notes encrypt locally before syncing across devices.")
                .with_default_icon()
                .action_label("Details");
            let l_tip = callout::layout(&p_tip, pos2(origin.x, y), width, m);
            y = l_tip.rect.bottom() + Space::S8.pts();

            let p_warn = callout::Props::new(status::Tone::Warning, "Offline changes pending")
                .body("3 notes will sync once your connection returns.")
                .with_default_icon()
                .action_label("Retry");
            let l_warn = callout::layout(&p_warn, pos2(origin.x, y), width, m);
            y = l_warn.rect.bottom() + Space::S8.pts();

            let p_danger = callout::Props::new(status::Tone::Danger, "Sync conflict detected")
                .with_default_icon();
            let l_danger = callout::layout(&p_danger, pos2(origin.x, y), width, m);
            y = l_danger.rect.bottom() + Space::S16.pts();

            // 2. Empty state card
            let e_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "EMPTY STATE", width, 1);
            let empty_kicker = (e_k, pos2(origin.x, y));
            y += empty_kicker.0.height() + Space::S8.pts();
            let p_empty = empty_state::Props::new("No matching notes")
                .icon(phosphor::SEARCH)
                .description("Try a broader query or reset active tag filters.")
                .action_label("Clear filters")
                .tone(status::Tone::Accent);
            let l_empty = empty_state::layout(&p_empty, pos2(origin.x, y), width, m);
            let empty_card = l_empty.rect;
            y = empty_card.bottom() + Space::S16.pts();

            // 3. Interactive Toast + trigger
            let t_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "TOAST · PRESENCE + UNDO", width, 1);
            let toast_kicker = (t_k, pos2(origin.x, y));
            y += toast_kicker.0.height() + Space::S8.pts();
            let p_trig = button::Props::secondary(if d.toast.is_open() { "Hide toast" } else { "Show toast" }).compact();
            let l_trig = button::layout(&p_trig, pos2(origin.x, y), m);
            y = l_trig.rect.bottom() + Space::S8.pts();

            let p_toast = toast::Props::new(status::Tone::Success, "Moved note to Archive")
                .action_label("Undo")
                .dismissible(true)
                .remaining(0.68);
            let l_toast = toast::layout_in(
                &p_toast,
                Rect::from_min_size(pos2(origin.x, y), vec2(width, toast::HEIGHT)),
                m,
            );
            y += toast::HEIGHT + Space::S16.pts();

            // 4. Direction A Tonal PropertySheet
            let s_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "PROPERTY SHEET · CLICK TO COPY", width, 1);
            let sheet_kicker = (s_k, pos2(origin.x, y));
            y += sheet_kicker.0.height() + Space::S8.pts();
            let ps_rows = property_sheet_rows();
            let ps_props = property_sheet::Props::new(&ps_rows);
            let sheet = property_sheet::layout(&ps_props, pos2(origin.x, y), width, m);
            y = sheet.rect.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 1);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::Callout(Box::new(CalloutSpecimenLayout {
                    callouts_kicker,
                    co_tip: (p_tip, l_tip),
                    co_warn: (p_warn, l_warn),
                    co_danger: (p_danger, l_danger),
                    empty_kicker,
                    empty_card,
                    empty: (p_empty, l_empty),
                    toast_kicker,
                    toast_trigger: (p_trig, l_trig),
                    toast: (p_toast, l_toast),
                    sheet_kicker,
                    sheet,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::ScrollView => {
            let d = &state.scroll_demo;
            let content_h = SCROLL_ITEM_COUNT as f32 * SCROLL_ROW_H;
            let max_off = scroll::State::max_offset(SCROLL_VIEWPORT_H, content_h);

            let p_jump = button::Props::secondary("Scroll to item 18").compact();
            let l_jump = button::layout(&p_jump, origin, m);
            let p_top = button::Props::ghost("Top").compact();
            let l_top = button::layout(&p_top, pos2(l_jump.rect.right() + Space::S8.pts(), origin.y), m);

            let meta_txt = format!("{:.0} / {:.0} pt", d.scroll.offset, max_off);
            let meta_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &meta_txt, 120.0, 1);
            let meta_pos = pos2(
                origin.x + width - meta_sh.width(),
                meta_sh.metrics.box_top_for_optical_center(l_jump.rect.center().y),
            );
            let header_meta = (meta_sh, meta_pos);

            let frame_top = l_jump.rect.bottom() + Space::S12.pts();
            let frame_rect = Rect::from_min_size(pos2(origin.x, frame_top), vec2(width, SCROLL_VIEWPORT_H));
            let sc_props = scroll::Props::new(SCROLL_VIEWPORT_H, content_h);
            let sc_lay = scroll::layout(&d.scroll, &sc_props, frame_rect);

            let mut rows = Vec::with_capacity(SCROLL_ITEM_COUNT);
            for i in 0..SCROLL_ITEM_COUNT {
                let ry = frame_rect.top() + i as f32 * SCROLL_ROW_H;
                let r = Rect::from_min_size(pos2(frame_rect.left(), ry), vec2(frame_rect.width(), SCROLL_ROW_H));
                let title_str = if i == 17 {
                    "Item 18 · Scroll target".to_owned()
                } else {
                    format!("Item {:02} · Vault revision", i + 1)
                };
                let title_sh = shape_role(m, TextRole::Body, Some(if i == 17 { Weight::Strong } else { Weight::Regular }), &title_str, width - 96.0, 1);
                let title_pos = pos2(r.left() + Space::S12.pts(), title_sh.metrics.box_top_for_optical_center(r.center().y));
                let tag_str = format!("#{:02}", i + 1);
                let tag_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &tag_str, 48.0, 1);
                let tag_pos = pos2(
                    r.right() - Space::S16.pts() - tag_sh.width(),
                    tag_sh.metrics.box_top_for_optical_center(r.center().y),
                );
                rows.push((i, r, title_sh, title_pos, tag_sh, tag_pos));
            }

            (
                SpecimenLayout::ScrollView(Box::new(ScrollViewSpecimenLayout {
                    header_meta,
                    btn_jump_18: (p_jump, l_jump),
                    btn_top: (p_top, l_top),
                    frame_rect,
                    scroll: sc_lay,
                    rows,
                })),
                frame_rect.bottom() - origin.y,
            )
        }
        ComponentId::Overlay => {
            let d = &state.overlay_demo;
            let mut y = origin.y;

            let t_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "POPOVER · MODAL DIALOG · TOOLTIP", width, 1);
            let triggers_kicker = (t_k, pos2(origin.x, y));
            y += triggers_kicker.0.height() + Space::S8.pts();

            let mut x = origin.x;
            let p_pop = button::Props::secondary("Open Popover").compact().selected(d.pop.is_open());
            let l_pop = button::layout(&p_pop, pos2(x, y), m);
            x += l_pop.rect.width() + Space::S8.pts();

            let p_dlg = button::Props::secondary("Open Dialog").compact().selected(d.dlg.is_open());
            let l_dlg = button::layout(&p_dlg, pos2(x, y), m);
            x += l_dlg.rect.width() + Space::S8.pts();

            let p_tip = button::Props::ghost("Hover tooltip").compact().icon(phosphor::INFO);
            let m_tip = button::measure(&p_tip, m);
            let tip_pos = if x + m_tip.rect.width() > origin.x + width {
                y += 30.0 + Space::S8.pts();
                pos2(origin.x, y)
            } else {
                pos2(x, y)
            };
            let l_tip = m_tip.at(tip_pos);
            y = l_tip.rect.bottom() + Space::S16.pts();

            // Inline live OptionList card
            let l_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "OPTION LIST · ↑↓ ROVING + AUTO-NORMALIZED SEPARATORS", width, 1);
            let list_kicker = (l_k, pos2(origin.x, y));
            y += list_kicker.0.height() + Space::S8.pts();

            let list_pad = Space::S4.pts();
            let opt_items = overlay_option_items(d.selected_opt);
            let list_props = option_list::Props::new(&opt_items)
                .width((width - list_pad * 2.0).max(160.0))
                .max_height(240.0);
            let list = option_list::layout(&d.list, &list_props, pos2(origin.x + list_pad, y + list_pad), m);
            let list_card = Rect::from_min_size(
                pos2(origin.x, y),
                vec2(width, list.rect.height() + list_pad * 2.0),
            );
            y = list_card.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 1);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            // Floating overlay layouts (anchored within overlay_viewport so they paint unclipped on top!)
            let popover = if d.pop.is_visible(m.time()) {
                let pop_w = 244.0_f32;
                let title_sh = shape_role(m, TextRole::Body, Some(Weight::Strong), "Anchored Popover", pop_w - 24.0, 1);
                let body_sh = shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Regular),
                    "Auto-flips when near the edge and restores focus on Esc or outside click.",
                    pop_w - 24.0,
                    3,
                );
                let btn_p = button::Props::secondary("Got it").compact();
                let btn_m = button::measure(&btn_p, m);
                let inner_h = title_sh.height() + Space::S4.pts() + body_sh.height() + Space::S12.pts() + btn_m.rect.height();
                let pop_props = popover::Props::new(
                    popover::Anchor::above(l_pop.rect),
                    BoxSize::new(pop_w - 24.0, inner_h),
                    overlay_viewport,
                )
                .padding(Insets::uniform(Space::S12.pts()));
                let pop_lay = popover::layout(&pop_props);
                let cr = pop_lay.content_rect;
                let t_pos = cr.min;
                let b_pos = pos2(cr.left(), cr.top() + title_sh.height() + Space::S4.pts());
                let (btn_w, btn_h) = (btn_m.rect.width(), btn_m.rect.height());
                let btn_l = btn_m.at(pos2(cr.right() - btn_w, cr.bottom() - btn_h));
                Some(OverlayPopoverDemoLayout {
                    popover: pop_lay,
                    title: (title_sh, t_pos),
                    body: (body_sh, b_pos),
                    close_btn: (btn_p, btn_l),
                })
            } else {
                None
            };

            let dialog = if d.dlg.is_visible(m.time()) {
                Some(dialog::layout(&overlay_dialog_props(overlay_viewport), m))
            } else {
                None
            };

            let tip_props = overlay_tooltip_props(l_tip.rect, overlay_viewport);
            let tooltip = if d.tip.is_showing_at(tip_props.delay_secs, m.time()) || d.tip.presence.pose(m.time()).visible {
                Some(tooltip::layout(&tip_props, m))
            } else {
                None
            };

            (
                SpecimenLayout::Overlay(Box::new(OverlaySpecimenLayout {
                    triggers_kicker,
                    pop_trigger: (p_pop, l_pop),
                    dlg_trigger: (p_dlg, l_dlg),
                    tip_trigger: (p_tip, l_tip),
                    list_kicker,
                    list_card,
                    list,
                    status_line,
                    overlay_viewport,
                    popover,
                    dialog,
                    tooltip,
                })),
                y - origin.y,
            )
        }
        ComponentId::Picker => {
            let d = &state.picker_demo;
            let mut y = origin.y;

            // 1. Thread Model & Effort Select (trigger + slider + cascading SafeTriangle / PageSlide submenu)
            let s_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "1 · THREAD MODEL & EFFORT SELECT", width, 1);
            let select_kicker = (s_k, pos2(origin.x, y));
            y += select_kicker.0.height() + Space::S8.pts();

            let root_items = picker_model_items(d.selected_model);
            let sub_items = picker_submenu_items(d.selected_model);
            let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                .selected(d.effort)
                .action(phosphor::LIGHTNING, "Ultrafast", d.ultrafast);
            let trig_props = button::Props::secondary(picker_model_name(d.selected_model))
                .compact()
                .trailing_icon(phosphor::CARET_DOWN);
            let sel_props = picker::select::Props::new(trig_props, &root_items, overlay_viewport)
                .slider(sl_props)
                .submenu(picker::select::Submenu::new(99, "Models", &sub_items).width(196.0))
                .menu_width(268.0)
                .compact_touch(d.compact_touch);
            let model_select = picker::select::layout(&d.model_select, &sel_props, pos2(origin.x, y), m);

            let p_touch = button::Props::ghost(if d.compact_touch { "PageSlide" } else { "SafeTriangle" })
                .compact()
                .selected(d.compact_touch);
            let m_touch = button::measure(&p_touch, m);
            let touch_w = m_touch.rect.width();
            let l_touch = m_touch.at(pos2(origin.x + width - touch_w, y));
            y = model_select.trigger.rect.bottom() + Space::S4.pts();

            let sum_str = format!(
                "Effort: {} · Ultrafast: {}",
                EFFORT_STEPS[d.effort],
                if d.ultrafast { "ON ⚡" } else { "off" }
            );
            let sum_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), &sum_str, width, 1);
            let select_summary = (sum_sh, pos2(origin.x, y));
            y += select_summary.0.height() + Space::S16.pts();

            // 2. Filterable Combobox
            let c_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "2 · FILTERABLE COMBOBOX", width, 1);
            let combo_kicker = (c_k, pos2(origin.x, y));
            y += combo_kicker.0.height() + Space::S8.pts();

            let p_combo_trig = button::Props::secondary("Jump to folder / command…")
                .compact()
                .icon(phosphor::SEARCH)
                .shortcut("⌘J")
                .selected(d.combo.is_open());
            let l_combo_trig = button::layout_in(
                &p_combo_trig,
                Rect::from_min_size(pos2(origin.x, y), vec2(width, 30.0)),
                m,
            );
            let cb_props = picker::combobox::Props::new(
                popover::Anchor::below(l_combo_trig.rect),
                "Filter folders & commands…",
                PICKER_COMBO_ITEMS,
                overlay_viewport,
            )
            .width(width)
            .max_list_height(210.0);
            let combo = picker::combobox::layout(&d.combo, &cb_props, m);
            y = l_combo_trig.rect.bottom() + Space::S16.pts();

            // 3. Inline `/` Slash Picker (caret-anchored, non-focus-stealing)
            let i_k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "3 · INLINE / SLASH PICKER (NO FOCUS STEAL)", width, 1);
            let inline_kicker = (i_k, pos2(origin.x, y));
            y += inline_kicker.0.height() + Space::S8.pts();

            let p_helper = button::Props::secondary("Insert /").compact();
            let m_helper = button::measure(&p_helper, m);
            let in_w = (width - m_helper.rect.width() - Space::S8.pts()).max(140.0);
            let slash_in_props = text_input::Props::new("Type / for commands (e.g. /tab, /call, /plan)…")
                .leading_icon(phosphor::CHAT)
                .clearable(true);
            let slash_input = text_input::layout(&d.slash_input, &slash_in_props, pos2(origin.x, y), in_w, m);
            let helper_h = m_helper.rect.height();
            let l_helper = m_helper.at(pos2(
                slash_input.rect.right() + Space::S8.pts(),
                slash_input.field_rect.center().y - helper_h * 0.5,
            ));
            let slash_caret = Rect::from_min_max(
                pos2(slash_input.caret_x.clamp(slash_input.field_rect.left(), slash_input.field_rect.right()), slash_input.caret_y_range.0),
                pos2(slash_input.caret_x.clamp(slash_input.field_rect.left(), slash_input.field_rect.right()) + 2.0, slash_input.caret_y_range.1),
            );
            let slash_q = extract_slash_query(&d.slash_input.text).map_or("", |(_, q)| q);
            let in_props = picker::inline::Props::new(
                slash_caret,
                slash_q,
                PICKER_SLASH_ITEMS,
                overlay_viewport,
            )
            .width(268.0)
            .max_height(210.0);
            let slash_picker = picker::inline::layout(&d.slash_picker, &in_props, m);
            y = slash_input.rect.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 1);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::Picker(Box::new(PickerSpecimenLayout {
                    overlay_viewport,
                    select_kicker,
                    model_select,
                    compact_touch_btn: (p_touch, l_touch),
                    select_summary,
                    combo_kicker,
                    combo_trigger: (p_combo_trig, l_combo_trig),
                    combo,
                    inline_kicker,
                    slash_input,
                    slash_helper_btn: (p_helper, l_helper),
                    slash_caret,
                    slash_picker,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::Disclosure => {
            let d = &state.disclosure_demo;
            let mut y = origin.y;
            let k = shape_role(m, TextRole::Caption, Some(Weight::Strong), "COLLAPSIBLE SECTIONS & GUIDE RAILS", width, 1);
            let kicker = (k, pos2(origin.x, y));
            y += kicker.0.height() + Space::S8.pts();

            // 1. Settled tool batch disclosure with badge + guide rail
            let body_w = (width - disclosure::BODY_INDENT).max(80.0);
            let mut settled_lines = Vec::new();
            let settled_body_h = if d.d_settled_open {
                let rows = [
                    "Read  /engineering/q4/sync-architecture.md · 18 ms",
                    "Read  /engineering/q4/conflict-resolution.md · 24 ms",
                    "Searched  INDEX_TTL search cache · 31 ms",
                ];
                let mut ly = y + disclosure::HEADER_HEIGHT + Space::S4.pts();
                let start_ly = ly;
                for row in rows {
                    let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), row, body_w, 1);
                    let pos = pos2(origin.x + disclosure::BODY_INDENT, ly);
                    ly += sh.height() + Space::S4.pts();
                    settled_lines.push((sh, pos));
                }
                (ly - start_ly - Space::S4.pts()).max(0.0)
            } else {
                0.0
            };
            let p1 = disclosure::Props::new("4 tool calls", d.d_settled_open)
                .summary("Read 2, Searched 1, Listed 1")
                .meta_badge("82 ms · 4×", status::Tone::Neutral)
                .guide_line(true);
            let d_settled = disclosure::layout(&p1, pos2(origin.x, y), width, settled_body_h, m);
            y = d_settled.rect.bottom() + Space::S8.pts();

            // 2. Active running trace disclosure with live spinner
            let running_line = if d.d_running_open {
                let sh = shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Regular),
                    "4 concurrent read-only vault calls in flight…",
                    body_w,
                    2,
                );
                let pos = pos2(origin.x + disclosure::BODY_INDENT, y + disclosure::HEADER_HEIGHT + Space::S4.pts());
                Some((sh, pos))
            } else {
                None
            };
            let p2 = disclosure::Props::new("Working for 6s", d.d_running_open)
                .leading(disclosure::Leading::Spinner(status::Tone::Accent))
                .meta_badge("4 parallel", status::Tone::Accent)
                .guide_line(true);
            let d_running = disclosure::layout(
                &p2,
                pos2(origin.x, y),
                width,
                running_line.as_ref().map_or(0.0, |(s, _)| s.height()),
                m,
            );
            y = d_running.rect.bottom() + Space::S8.pts();

            // 3. Compact settings disclosure
            let advanced_line = if d.d_advanced_open {
                let sh = shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Regular),
                    "Sandbox: 250k loop ops · 64 MiB heap · 15s wall-clock timeout.",
                    body_w,
                    2,
                );
                let pos = pos2(origin.x + disclosure::BODY_INDENT, y + disclosure::COMPACT_HEADER_HEIGHT + Space::S4.pts());
                Some((sh, pos))
            } else {
                None
            };
            let p3 = disclosure::Props::new("Advanced sandbox limits", d.d_advanced_open)
                .leading(disclosure::Leading::Icon(phosphor::GEAR, status::Tone::Neutral))
                .meta("4 defaults")
                .compact();
            let d_advanced = disclosure::layout(
                &p3,
                pos2(origin.x, y),
                width,
                advanced_line.as_ref().map_or(0.0, |(s, _)| s.height()),
                m,
            );
            y = d_advanced.rect.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 1);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::Disclosure(Box::new(DisclosureSpecimenLayout {
                    kicker,
                    d_settled,
                    settled_lines,
                    d_running,
                    running_line,
                    d_advanced,
                    advanced_line,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::Composer => {
            let d = &state.composer_demo;
            let mut y = origin.y;

            let mk = shape_role(m, TextRole::Caption, Some(Weight::Strong), "INTERACTIVE COMPOSER DECK", width, 1);
            let mode_kicker = (mk, pos2(origin.x, y));
            y += mode_kicker.0.height() + Space::S8.pts();

            let st_props = segmented::Props::new(&COMPOSER_STATES)
                .selected(d.state_idx)
                .compact(true);
            let state_seg = segmented::layout(&st_props, pos2(origin.x, y), m);
            y = state_seg.rect.bottom() + Space::S8.pts();

            let ag_props = segmented::Props::new(&COMPOSER_AGENTS)
                .selected(d.agent_idx)
                .compact(true);
            let agent_seg = segmented::layout(&ag_props, pos2(origin.x, y), m);
            let restore_att_btn = if !d.show_attachments {
                let p = button::Props::ghost("Restore chips").compact();
                let ms = button::measure(&p, m);
                let bx = origin.x + width - ms.rect.width();
                let by = agent_seg.rect.center().y - ms.rect.height() * 0.5;
                Some((p, ms.at(pos2(bx, by.round()))))
            } else {
                None
            };
            y = agent_seg.rect.bottom() + Space::S12.pts();

            let models = composer_model_items(d.agent_idx, d.selected_model);
            let caps = composer_capabilities(d);
            let scopes = composer_scope_items(d.agent_idx, d.selected_scope);
            let c_props = build_composer_props(d, &models, &caps, &scopes, overlay_viewport);
            let composer = composer::layout(&d.composer, &c_props, pos2(origin.x, y), width, m);
            y = composer.rect.bottom() + Space::S16.pts();

            // Component anatomy breakdown right underneath for side-by-side review
            let bk = shape_role(m, TextRole::Caption, Some(Weight::Strong), "COMPOSER SUB-COMPONENTS", width, 1);
            let breakdown_kicker = (bk, pos2(origin.x, y));
            y += breakdown_kicker.0.height() + Space::S8.pts();

            let specs = [
                ("1 · Attachments", "Top removable Chip strip"),
                ("2 · Model & Effort", "picker::select + Thinking slider"),
                ("3 · Tools button", "Dedicated Popover + Switch rows (off Permissions)"),
                ("4 · Scope / Perms", "Permissions + Folder / Worktree only"),
                ("5 · Shortcut cue", "Keycap (⌘ Return) only in code block / CmdEnter"),
                ("6 · Send / Stop", "Single Stop while running; Stop + Queue if typed"),
            ];
            let mut breakdown_rows = Vec::with_capacity(specs.len());
            for (left_s, right_s) in specs {
                let ls = shape_role(m, TextRole::Caption, Some(Weight::Strong), left_s, width * 0.38, 1);
                let rs = shape_role(m, TextRole::Caption, Some(Weight::Regular), right_s, width * 0.60, 1);
                let rh = ls.height().max(rs.height());
                breakdown_rows.push((ls, pos2(origin.x, y), rs, pos2(origin.x + width * 0.39, y)));
                y += rh + Space::S4.pts();
            }
            y += Space::S8.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::Composer(Box::new(ComposerSpecimenLayout {
                    overlay_viewport,
                    mode_kicker,
                    state_seg,
                    agent_seg,
                    restore_att_btn,
                    composer,
                    breakdown_kicker,
                    breakdown_rows,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::ToolActivity => {
            let d = &state.tool_activity_demo;
            let mut y = origin.y;

            let sk = shape_role(m, TextRole::Caption, Some(Weight::Strong), "PARALLEL TOOL EXECUTION SCENARIOS", width, 1);
            let scenario_kicker = (sk, pos2(origin.x, y));
            y += scenario_kicker.0.height() + Space::S8.pts();

            let sc_props = segmented::Props::new(&TOOL_SCENARIOS)
                .selected(d.scenario_idx)
                .compact(true);
            let scenario_seg = segmented::layout(&sc_props, pos2(origin.x, y), m);
            y = scenario_seg.rect.bottom() + Space::S8.pts();

            let (step_btn, reset_btn) = if d.scenario_idx == 0 {
                let p_step = button::Props::secondary("Settle next lane")
                    .compact()
                    .disabled(d.settled_lanes >= 4);
                let l_step = button::measure(&p_step, m).at(pos2(origin.x, y));
                let p_reset = button::Props::ghost("Reset wave").compact();
                let l_reset = button::measure(&p_reset, m)
                    .at(pos2(l_step.rect.right() + Space::S4.pts(), y));
                y = l_step.rect.bottom() + Space::S8.pts();
                (Some((p_step, l_step)), Some((p_reset, l_reset)))
            } else {
                y += Space::S4.pts();
                (None, None)
            };

            let stage_pad = Space::S12.pts();
            let items = tool_activity_items(d);
            let props = build_tool_activity_props(d, &items);
            let activity = tool_activity::layout(
                &d.activity,
                &props,
                pos2(origin.x + stage_pad, y + stage_pad),
                (width - stage_pad * 2.0).max(160.0),
                m,
            );
            let stage_card = Rect::from_min_size(
                pos2(origin.x, y),
                vec2(width, activity.rect.height() + stage_pad * 2.0),
            );
            y = stage_card.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::ToolActivity(Box::new(ToolActivitySpecimenLayout {
                    scenario_kicker,
                    scenario_seg,
                    step_btn,
                    reset_btn,
                    stage_card,
                    activity,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::ToolPermissions => {
            let d = &state.tool_permissions_demo;
            let mut y = origin.y;

            let ck = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "LIVE LB.* POLICY MATRIX · MOBILE & DESKTOP",
                width,
                1,
            );
            let controls_kicker = (ck, pos2(origin.x, y));
            y += controls_kicker.0.height() + Space::S8.pts();

            let vp_props = segmented::Props::new(&TP_VIEWPORTS)
                .selected(d.viewport_idx)
                .compact(true);
            let viewport_seg = segmented::layout(&vp_props, pos2(origin.x, y), m);

            let reset_props = button::Props::ghost("Reset defaults")
                .compact()
                .disabled(!d.is_modified());
            let reset_m = button::measure(&reset_props, m);
            let reset_w = reset_m.rect.width();
            let reset_h = reset_m.rect.height();
            let reset_x = (origin.x + width - reset_w)
                .max(viewport_seg.rect.right() + Space::S8.pts());
            let reset_lay = reset_m.at(pos2(
                reset_x,
                viewport_seg.rect.center().y - reset_h * 0.5,
            ));
            y = viewport_seg.rect.bottom().max(reset_lay.rect.bottom()) + Space::S8.pts();

            let adm_props = switch::Props::new(d.is_admin).label("Show admin tools (is_admin)");
            let adm_lay = switch::layout(&adm_props, pos2(origin.x, y), m);
            y = adm_lay.rect.bottom() + Space::S8.pts();

            let (allow_n, ask_n, deny_n) = d.visible_counts();
            let summary_txt = format!(
                "Next turn API: {allow_n} Allow · {ask_n} Ask (approval card) · {deny_n} Deny (omitted)"
            );
            let summary_line = (
                shape_role(m, TextRole::Caption, Some(Weight::Regular), &summary_txt, width, 2),
                pos2(origin.x, y),
            );
            y += summary_line.0.height() + Space::S8.pts();

            // Mobile preview constrains the stage to 366pt (390pt iPhone minus 12pt margins),
            // centered inside the dossier column so Travis can judge real mobile ergonomics.
            let target_w = if d.viewport_idx == 0 {
                width.min(366.0)
            } else {
                width
            };
            let stage_pad = Space::S8.pts();
            let stage_x = origin.x + ((width - target_w) * 0.5).max(0.0);
            let (item_vecs, group_specs) = build_tp_items_and_groups(d);
            let groups = assemble_tp_groups(&group_specs, &item_vecs);
            let tp_props = tool_permissions::Props::new(&groups, overlay_viewport);
            let matrix = tool_permissions::layout(
                &d.matrix,
                &tp_props,
                pos2(stage_x + stage_pad, y + stage_pad),
                (target_w - stage_pad * 2.0).max(260.0),
                m,
            );
            let stage_frame = Rect::from_min_size(
                pos2(stage_x, y),
                vec2(target_w, matrix.rect.height() + stage_pad * 2.0),
            );
            y = stage_frame.bottom() + Space::S12.pts();

            // Live generated lb.d.ts preview disclosure
            let exposed = allow_n + ask_n;
            let dts_meta = format!("{exposed} exposed · {deny_n} hidden");
            let dts_props = disclosure::Props::new("Generated lb.d.ts (next turn)", d.dts_open)
                .leading(disclosure::Leading::Icon(phosphor::CODE, status::Tone::Neutral))
                .meta(&dts_meta)
                .compact();
            let dts_disc = disclosure::layout(&dts_props, pos2(origin.x, y), width, 0.0, m);
            y = dts_disc.rect.bottom() + Space::S4.pts();

            let (dts_card, dts_code) = if d.dts_open {
                let code_pad = Space::S8.pts();
                let preview_text = d.build_dts_preview();
                let sh = shape_role(
                    m,
                    TextRole::Mono,
                    Some(Weight::Regular),
                    &preview_text,
                    (width - code_pad * 2.0).max(160.0),
                    40,
                );
                let code_pos = pos2(origin.x + code_pad, y + code_pad);
                let card = Rect::from_min_size(
                    pos2(origin.x, y),
                    vec2(width, sh.height() + code_pad * 2.0),
                );
                y = card.bottom() + Space::S12.pts();
                (Some(card), Some((sh, code_pos)))
            } else {
                y += Space::S8.pts();
                (None, None)
            };

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::ToolPermissions(Box::new(ToolPermissionsSpecimenLayout {
                    controls_kicker,
                    viewport_seg,
                    admin_switch: (adm_props, adm_lay),
                    reset_btn: (reset_props, reset_lay),
                    summary_line,
                    stage_frame,
                    overlay_viewport,
                    matrix,
                    dts_disc,
                    dts_meta,
                    dts_card,
                    dts_code,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::StickyViewport => {
            let d = &state.sticky_demo;
            let mut y = origin.y;

            let p_app = button::Props::secondary("Append line").compact().icon(phosphor::FILE_PLUS);
            let l_app = button::measure(&p_app, m).at(pos2(origin.x, y));
            let p_rev = button::Props::ghost("Reveal Turn 03").compact();
            let l_rev = button::measure(&p_rev, m).at(pos2(l_app.rect.right() + Space::S4.pts(), y));

            let meta_str = format!(
                "{} · y={:.0}",
                if d.viewport.following { "Following" } else { "Scrollback" },
                d.viewport.scroll_y
            );
            let meta_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &meta_str, 150.0, 1);
            let meta_pos = pos2(
                (origin.x + width - meta_sh.width()).max(l_rev.rect.right() + Space::S8.pts()),
                meta_sh.metrics.box_top_for_optical_center(l_app.rect.center().y),
            );
            y = l_app.rect.bottom() + Space::S8.pts();

            let frame_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, STICKY_VIEWPORT_H));
            let content_h = d.messages.len() as f32 * STICKY_ROW_H;
            let sv_props = sticky_viewport::Props::new(frame_rect, content_h).bottom_pad(16.0);
            let viewport = sticky_viewport::layout(&d.viewport, &sv_props);

            let mut rows = Vec::with_capacity(d.messages.len());
            for (i, msg) in d.messages.iter().enumerate() {
                let row_y = frame_rect.top() + i as f32 * STICKY_ROW_H;
                let rect = Rect::from_min_size(pos2(frame_rect.left(), row_y), vec2(width, STICKY_ROW_H));
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), msg, (width - Space::S32.pts()).max(80.0), 1);
                let pos = pos2(rect.left() + Space::S12.pts(), sh.metrics.box_top_for_optical_center(rect.center().y));
                rows.push((i, rect, sh, pos));
            }
            y = frame_rect.bottom() + Space::S8.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::StickyViewport(Box::new(StickyViewportSpecimenLayout {
                    btn_append: (p_app, l_app),
                    btn_reveal: (p_rev, l_rev),
                    header_meta: (meta_sh, meta_pos),
                    frame_rect,
                    viewport,
                    rows,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::MessageBubble => {
            let d = &state.message_bubble_demo;
            let mut y = origin.y;
            let kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "RIGHT-ALIGNED USER PROMPT BUBBLES", width, 1),
                pos2(origin.x, y),
            );
            y += kicker.0.height() + Space::S8.pts();

            let sw_p = switch::Props::new(d.touch_reveal).label("Touch reveal (always show actions)");
            let sw_l = switch::layout(&sw_p, pos2(origin.x, y), m);
            y = sw_l.rect.bottom() + Space::S12.pts();

            let pad = Space::S12.pts();
            let col_w = (width - pad * 2.0).max(160.0);
            let p1 = message_bubble_props_1(d.touch_reveal);
            let b1 = message_bubble::layout(&p1, pos2(origin.x + pad, y + pad), col_w, m);
            let p2 = message_bubble_props_2(d.touch_reveal);
            let b2 = message_bubble::layout(&p2, pos2(origin.x + pad, b1.rect.bottom() + Space::S12.pts()), col_w, m);
            let stage_rect = Rect::from_min_max(pos2(origin.x, y), pos2(origin.x + width, b2.rect.bottom() + pad));
            y = stage_rect.bottom() + Space::S8.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::MessageBubble(Box::new(MessageBubbleSpecimenLayout {
                    kicker,
                    touch_sw: (sw_p, sw_l),
                    stage_rect,
                    b1,
                    b2,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::WorkTrace => {
            let d = &state.work_trace_demo;
            let mut y = origin.y;
            let kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "COLLAPSIBLE TURN WORK TRACE", width, 1),
                pos2(origin.x, y),
            );
            y += kicker.0.height() + Space::S8.pts();

            let seg_p = segmented::Props::new(&WORK_TRACE_MODES).selected(d.mode_idx).compact(true);
            let mode_seg = segmented::layout(&seg_p, pos2(origin.x, y), m);
            y = mode_seg.rect.bottom() + Space::S12.pts();

            let pad = Space::S12.pts();
            let steps = work_trace_steps(d.mode_idx);
            let wt_props = if d.mode_idx == 0 {
                work_trace::Props::new("Working for 12s", &steps).running(true).meta_badge("3 steps")
            } else {
                work_trace::Props::new("Worked for 4s · 9:12 AM", &steps).meta("4 steps")
            };
            let trace = work_trace::layout(&d.trace, &wt_props, pos2(origin.x + pad, y + pad), (width - pad * 2.0).max(160.0), m);
            let stage_card = Rect::from_min_size(pos2(origin.x, y), vec2(width, trace.rect.height() + pad * 2.0));
            y = stage_card.bottom() + Space::S8.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::WorkTrace(Box::new(WorkTraceSpecimenLayout {
                    kicker,
                    mode_seg,
                    stage_card,
                    trace,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::AssistantReply => {
            let d = &state.assistant_reply_demo;
            let mut y = origin.y;
            let kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "ASSISTANT REPLY FRAME", width, 1),
                pos2(origin.x, y),
            );
            y += kicker.0.height() + Space::S8.pts();

            let seg_p = segmented::Props::new(&REPLY_MODES).selected(d.mode_idx).compact(true);
            let mode_seg = segmented::layout(&seg_p, pos2(origin.x, y), m);
            y = mode_seg.rect.bottom() + Space::S8.pts();

            let sw_p = switch::Props::new(d.touch_reveal).label("Touch reveal");
            let sw_l = switch::layout(&sw_p, pos2(origin.x, y), m);
            y = sw_l.rect.bottom() + Space::S12.pts();

            let pad = Space::S12.pts();
            let rp = assistant_reply_props(d.mode_idx, d.touch_reveal);
            let reply = assistant_reply::layout(&rp, pos2(origin.x + pad, y + pad), (width - pad * 2.0).max(160.0), m);
            let stage_card = Rect::from_min_size(pos2(origin.x, y), vec2(width, reply.rect.height() + pad * 2.0));
            y = stage_card.bottom() + Space::S8.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::AssistantReply(Box::new(AssistantReplySpecimenLayout {
                    kicker,
                    mode_seg,
                    touch_sw: (sw_p, sw_l),
                    stage_card,
                    reply,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::TurnMinimap => {
            let d = &state.turn_minimap_demo;
            let mut y = origin.y;
            let kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "RADIAL TICK RAIL & PREVIEW POPOVER", width, 1),
                pos2(origin.x, y),
            );
            y += kicker.0.height() + Space::S8.pts();

            let stage_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, 220.0));
            let rail_rect = Rect::from_min_size(
                pos2(stage_rect.right() - turn_minimap::RAIL_WIDTH, stage_rect.top()),
                vec2(turn_minimap::RAIL_WIDTH, stage_rect.height()),
            );
            let mm_props = turn_minimap::Props::new(rail_rect, stage_rect, &MINIMAP_MARKS)
                .active_turn(Some(d.active_turn));
            let minimap = turn_minimap::layout(&d.minimap, &mm_props, m);

            let active = &MINIMAP_MARKS[d.active_turn.min(MINIMAP_MARKS.len() - 1)];
            let body_w = (rail_rect.left() - stage_rect.left() - Space::S32.pts()).max(120.0);
            let ah_str = format!("Active · Turn {} ({})", d.active_turn + 1, active.meta.unwrap_or(""));
            let ah = shape_role(m, TextRole::Caption, Some(Weight::Strong), &ah_str, body_w, 1);
            let ah_pos = pos2(stage_rect.left() + Space::S16.pts(), stage_rect.top() + Space::S16.pts());
            let ab = shape_role(m, TextRole::Body, Some(Weight::Regular), active.summary, body_w, 4);
            let ab_pos = pos2(ah_pos.x, ah_pos.y + ah.height() + Space::S8.pts());
            y = stage_rect.bottom() + Space::S8.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::TurnMinimap(Box::new(TurnMinimapSpecimenLayout {
                    kicker,
                    stage_rect,
                    active_heading: (ah, ah_pos),
                    active_body: (ab, ab_pos),
                    minimap,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::ApprovalDeck => {
            let d = &state.approval_deck_demo;
            let mut y = origin.y;
            let kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "FLOATING TOOL APPROVAL DECK", width - 100.0, 1),
                pos2(origin.x, y),
            );
            let reset_p = button::Props::ghost("Reset queue").compact();
            let reset_m = button::measure(&reset_p, m);
            let reset_w = reset_m.rect.width();
            let reset_l = reset_m.at(pos2(
                (origin.x + width - reset_w).max(origin.x + 120.0),
                y - 6.0,
            ));
            y = reset_l.rect.bottom().max(y + kicker.0.height()) + Space::S8.pts();

            let props = approval_deck_props(d.queue_idx);
            let deck = approval_deck::layout(&props, pos2(origin.x, y), width, m);
            y = deck.rect.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::ApprovalDeck(Box::new(ApprovalDeckSpecimenLayout {
                    kicker,
                    reset_btn: (reset_p, reset_l),
                    deck,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::StatusBanner => {
            let d = &state.status_banner_demo;
            let mut y = origin.y;
            let kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "QUEUED BAR, NOTICES & SESSION DIVIDER", width - 90.0, 1),
                pos2(origin.x, y),
            );
            let restore_btn = if !d.queued_visible || !d.offline_visible {
                let p = button::Props::ghost("Restore").compact();
                let bm = button::measure(&p, m);
                let bw = bm.rect.width();
                let l = bm.at(pos2(origin.x + width - bw, y - 6.0));
                Some((p, l))
            } else {
                None
            };
            y += kicker.0.height().max(restore_btn.as_ref().map_or(0.0, |(_, l)| l.rect.height() - 6.0)) + Space::S8.pts();

            let queued = d.queued_visible.then(|| {
                let lay = status_banner::layout(&status_queued_props(), pos2(origin.x, y), width, m);
                y = lay.rect.bottom() + Space::S8.pts();
                lay
            });
            let offline = d.offline_visible.then(|| {
                let lay = status_banner::layout(&status_offline_props(), pos2(origin.x, y), width, m);
                y = lay.rect.bottom() + Space::S8.pts();
                lay
            });
            let auth = status_banner::layout(&status_auth_props(), pos2(origin.x, y), width, m);
            y = auth.rect.bottom() + Space::S12.pts();

            let divider_props = status_banner::divider::Props::new("New session · Claude Sonnet 4.6").icon(phosphor::CHATS);
            let divider = status_banner::divider::layout(&divider_props, pos2(origin.x, y), width, m);
            y = divider.rect.bottom() + Space::S12.pts();

            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, y));
            y += status_line.0.height();

            (
                SpecimenLayout::StatusBanner(Box::new(StatusBannerSpecimenLayout {
                    kicker,
                    restore_btn,
                    queued,
                    offline,
                    auth,
                    divider_props,
                    divider,
                    status_line,
                })),
                y - origin.y,
            )
        }
        ComponentId::Threads => {
            let d = &state.threads_demo;
            let mut y = origin.y;

            // 1. Action strip (real compact lb-ui buttons, wrapped cleanly)
            let action_kicker = (
                shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Strong),
                    "THREADMACHINE PLAYGROUND · ACTIONS",
                    width,
                    1,
                ),
                pos2(origin.x, y),
            );
            y += action_kicker.0.height() + Space::S8.pts();

            let is_busy = d.machine.is_busy();
            let mut action_btns = Vec::with_capacity(THREAD_ACTION_LABELS.len());
            let mut bx = origin.x;
            let mut by = y;
            let gap = Space::S4.pts();
            let btn_h = button::Size::Compact.height();
            for (i, &label) in THREAD_ACTION_LABELS.iter().enumerate() {
                let bp = match i {
                    0 => button::Props::primary(label).compact(),
                    6 | 7 => button::Props::secondary(label).compact().disabled(!is_busy),
                    8 | 9 => button::Props::ghost(label).compact(),
                    _ => button::Props::secondary(label).compact(),
                };
                let bm = button::measure(&bp, m);
                if bx > origin.x && bx + bm.rect.width() > origin.x + width {
                    bx = origin.x;
                    by += btn_h + gap;
                }
                let bl = bm.at(pos2(bx, by));
                bx += bl.rect.width() + gap;
                action_btns.push((bp, bl));
            }
            y = by + btn_h + Space::S12.pts();

            // 2. Two-column split: Left = Live Transcript (~62%), Right = Live State Inspector (~38%)
            let col_gap = Space::S8.pts();
            let (left_w, right_w, side_by_side) = if width >= 360.0 {
                let lw = ((width - col_gap) * 0.62)
                    .clamp(240.0, (width - col_gap - 128.0).max(240.0));
                let rw = (width - col_gap - lw).max(120.0);
                (lw, rw, true)
            } else {
                (width, width, false)
            };

            let cols_top = y;
            let left_x = origin.x;

            // Left column: Transcript frame (StickyViewport + TurnMinimap) + Queued StatusBanner + ApprovalDeck
            let transcript_frame =
                Rect::from_min_size(pos2(left_x, cols_top), vec2(left_w, THREAD_TRANSCRIPT_H));
            let rail_rect = Rect::from_min_size(
                pos2(
                    transcript_frame.right() - turn_minimap::RAIL_WIDTH,
                    transcript_frame.top(),
                ),
                vec2(turn_minimap::RAIL_WIDTH, transcript_frame.height()),
            );
            let viewport_rect = Rect::from_min_max(
                transcript_frame.min,
                pos2(rail_rect.left(), transcript_frame.bottom()),
            );

            // Layout turns in content-local coords inside viewport_rect
            let inner_pad = Space::S8.pts();
            let col_x = viewport_rect.left() + inner_pad;
            let col_w = (viewport_rect.width() - inner_pad * 2.0).max(120.0);
            let mut cy = viewport_rect.top() + inner_pad;
            let mut turns = Vec::with_capacity(d.turns.len());

            for turn in &d.turns {
                let top_y = (cy - viewport_rect.top()).max(0.0);

                let mb_props = message_bubble::Props::new(vec2(0.0, 0.0))
                    .timestamp(&turn.timestamp)
                    .preview_text(&turn.prompt)
                    .actions(true, false, false)
                    .max_bubble_width((col_w * 0.92).max(96.0));
                let bubble = message_bubble::layout(&mb_props, pos2(col_x, cy), col_w, m);
                cy = bubble.rect.bottom() + Space::S8.pts();

                let active_thought = d.machine.active_thought(turn.key);
                let steps = turn.work_steps(active_thought);
                let trace = if !steps.is_empty() || turn.lifecycle.is_active() {
                    let meta_str = format!("{} steps", steps.len());
                    let running = turn.lifecycle.is_active();
                    let wt_props = if running {
                        work_trace::Props::new(turn.work_header(), &steps)
                            .running(true)
                            .meta_badge(&meta_str)
                    } else {
                        work_trace::Props::new(turn.work_header(), &steps).meta(&meta_str)
                    };
                    let wt_lay = work_trace::layout(&turn.trace, &wt_props, pos2(col_x, cy), col_w, m);
                    cy = wt_lay.rect.bottom() + Space::S8.pts();
                    Some(wt_lay)
                } else {
                    None
                };

                let stream_ans = d.machine.active_answer_stream(turn.key);
                let reply = if let Some(s) = stream_ans {
                    let ar_props = assistant_reply::Props::new(0.0)
                        .preview_text(s)
                        .streaming(true)
                        .actions(true, false);
                    let ar_lay = assistant_reply::layout(&ar_props, pos2(col_x, cy), col_w, m);
                    cy = ar_lay.rect.bottom() + Space::S8.pts();
                    Some(ar_lay)
                } else if !turn.answer.is_empty() {
                    let ar_props = assistant_reply::Props::new(0.0)
                        .preview_text(&turn.answer)
                        .timestamp(&turn.timestamp)
                        .actions(true, false);
                    let ar_lay = assistant_reply::layout(&ar_props, pos2(col_x, cy), col_w, m);
                    cy = ar_lay.rect.bottom() + Space::S8.pts();
                    Some(ar_lay)
                } else {
                    None
                };

                turns.push(ThreadTurnLayout { key: turn.key, top_y, bubble, trace, reply });
                cy += Space::S4.pts();
            }

            let transcript_content_h = (cy - viewport_rect.top()).max(viewport_rect.height());
            let sv_props = sticky_viewport::Props::new(viewport_rect, transcript_content_h)
                .bottom_pad(Space::S12.pts());
            let viewport = sticky_viewport::layout(&d.viewport, &sv_props);

            let active_mm_idx = d
                .machine
                .focused_turn()
                .and_then(|fk| d.turns.iter().position(|t| t.key == fk))
                .or_else(|| d.turns.len().checked_sub(1));
            let mm_marks: Vec<turn_minimap::TurnMark<'_>> = d
                .turns
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    turn_minimap::TurnMark::new(i, &t.prompt)
                        .meta(&t.timestamp)
                        .running(t.lifecycle == TurnLifecycle::Running)
                })
                .collect();
            let mm_props = turn_minimap::Props::new(rail_rect, transcript_frame, &mm_marks)
                .active_turn(active_mm_idx);
            let minimap = turn_minimap::layout(&d.minimap, &mm_props, m);

            let mut left_y = transcript_frame.bottom() + Space::S8.pts();
            let queued_banner = d.first_queued_turn().map(|qt| {
                let qp = status_banner::Props::queued(&qt.prompt);
                let lay = status_banner::layout(&qp, pos2(left_x, left_y), left_w, m);
                left_y = lay.rect.bottom() + Space::S8.pts();
                (qt.key, lay)
            });

            let approval_deck = {
                let sel_idx = d.machine.selected_approval();
                let total = d.machine.approvals().len();
                d.machine.approvals().get(sel_idx).map(|app| {
                    let mut ap = approval_deck::Props::new(&app.title)
                        .icon(phosphor::LOCK_SIMPLE)
                        .queue(sel_idx, total)
                        .shortcuts(None, None, None);
                    if let Some(prev) = app.command_preview.as_deref() {
                        ap = ap.code_preview_text(prev);
                    }
                    if app.supports_always {
                        ap = ap.allow_always_label("Allow always");
                    }
                    let lay = approval_deck::layout(&ap, pos2(left_x, left_y), left_w, m);
                    left_y = lay.rect.bottom() + Space::S8.pts();
                    lay
                })
            };

            // Right column: Live State Inspector (borderless SurfaceGround::Chrome)
            let insp_x = if side_by_side { left_x + left_w + col_gap } else { origin.x };
            let insp_top = if side_by_side { cols_top } else { left_y };
            let insp_pad = Space::S8.pts();
            let insp_inner_x = insp_x + insp_pad;
            let insp_inner_w = (right_w - insp_pad * 2.0).max(96.0);
            let mut iy = insp_top + insp_pad;

            let inspector_kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "STATE INSPECTOR", insp_inner_w, 1),
                pos2(insp_inner_x, iy),
            );
            iy += inspector_kicker.0.height() + Space::S8.pts();

            let (scroll_val_str, scroll_pinned) = match d.machine.scroll_mode() {
                ScrollMode::Pinned => ("Pinned".to_owned(), true),
                ScrollMode::Free { offset_y } => (format!("Free({offset_y:.0})"), false),
            };
            let s_lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Scroll", 48.0, 1);
            let s_val = shape_role(
                m,
                TextRole::Mono,
                Some(Weight::Strong),
                &scroll_val_str,
                (insp_inner_w - 46.0).max(48.0),
                1,
            );
            let s_val_pos = pos2(
                (insp_inner_x + insp_inner_w - s_val.width()).max(insp_inner_x + 42.0),
                s_val.metrics.box_top_for_optical_center(iy + s_lbl.height() * 0.5),
            );
            let scroll_row = (s_lbl, pos2(insp_inner_x, iy), s_val, s_val_pos, scroll_pinned);
            iy += scroll_row.0.height() + Space::S4.pts();

            let st_lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Stream", 48.0, 1);
            let st_val = shape_role(
                m,
                TextRole::Mono,
                Some(Weight::Strong),
                d.machine.stream_phase().label(),
                (insp_inner_w - 46.0).max(48.0),
                1,
            );
            let st_val_pos = pos2(
                (insp_inner_x + insp_inner_w - st_val.width()).max(insp_inner_x + 42.0),
                st_val.metrics.box_top_for_optical_center(iy + st_lbl.height() * 0.5),
            );
            let stream_row = (st_lbl, pos2(insp_inner_x, iy), st_val, st_val_pos);
            iy += stream_row.0.height() + Space::S12.pts();

            // Per-turn lifecycle & fold table
            let turns_kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "TURNS · FOLD", insp_inner_w, 1),
                pos2(insp_inner_x, iy),
            );
            iy += turns_kicker.0.height() + Space::S4.pts();

            let mut inspector_turns = Vec::with_capacity(d.turns.len());
            for turn in &d.turns {
                let entry = d.machine.fold_entry(turn.key);
                let (fs, fo) = entry.map_or((FoldState::Closed, FoldOrigin::Auto), |e| (e.state, e.origin));
                let left_txt = format!("#{} {}", turn.num, thread_lifecycle_short(turn.lifecycle, turn.queued));
                let right_txt = thread_fold_label(fs, fo);
                let l_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &left_txt, insp_inner_w * 0.52, 1);
                let r_sh = shape_role(m, TextRole::Mono, Some(Weight::Strong), right_txt, insp_inner_w * 0.58, 1);
                let r_pos = pos2(
                    (insp_inner_x + insp_inner_w - r_sh.width()).max(insp_inner_x + l_sh.width() + Space::S4.pts()),
                    iy,
                );
                let row_h = l_sh.height().max(r_sh.height());
                inspector_turns.push(ThreadInspectorTurnRow {
                    left: (l_sh, pos2(insp_inner_x, iy)),
                    right: (r_sh, r_pos),
                    is_user_origin: fo == FoldOrigin::User,
                });
                iy += row_h + Space::Micro.pts();
            }
            iy += Space::S8.pts();

            // Live available_commands() clickable chips
            let cmds_kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "COMMANDS", insp_inner_w, 1),
                pos2(insp_inner_x, iy),
            );
            iy += cmds_kicker.0.height() + Space::S4.pts();

            let cmds = d.machine.available_commands();
            let mut inspector_cmds = Vec::with_capacity(cmds.len());
            let mut cx = insp_inner_x;
            let mut cy_cmd = iy;
            let chip_gap = Space::S4.pts();
            for cmd in cmds {
                let cp = chip::Props::new(thread_cmd_short_label(cmd))
                    .tone(thread_cmd_tone(cmd))
                    .clickable(true);
                let cm = chip::measure(&cp, m);
                if cx > insp_inner_x && cx + cm.rect.width() > insp_inner_x + insp_inner_w {
                    cx = insp_inner_x;
                    cy_cmd += chip::HEIGHT + chip_gap;
                }
                let cl = cm.at(pos2(cx, cy_cmd));
                cx += cl.rect.width() + chip_gap;
                inspector_cmds.push((cmd, cp, cl));
            }
            if !inspector_cmds.is_empty() {
                iy = cy_cmd + chip::HEIGHT + Space::S12.pts();
            } else {
                iy += Space::S8.pts();
            }

            // Transition history (last 6 Action -> Effect entries)
            let history_kicker = (
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "HISTORY (LAST 6)", insp_inner_w, 1),
                pos2(insp_inner_x, iy),
            );
            iy += history_kicker.0.height() + Space::S4.pts();

            let mut inspector_history = Vec::new();
            for rec in d.machine.history().iter().rev().take(6) {
                let fx_str = if rec.effects.is_empty() {
                    "—".to_owned()
                } else {
                    rec.effects
                        .iter()
                        .map(|e| e.split('(').next().unwrap_or(e.as_str()))
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let line = format!("#{} {} -> {}", rec.seq, rec.action, fx_str);
                let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &line, insp_inner_w, 2);
                let h = sh.height();
                inspector_history.push((sh, pos2(insp_inner_x, iy)));
                iy += h + Space::Micro.pts();
            }

            let insp_bot = (iy + insp_pad).max(if side_by_side { left_y - Space::S8.pts() } else { iy + insp_pad });
            let inspector_rect = Rect::from_min_max(
                pos2(insp_x, insp_top),
                pos2(insp_x + right_w, insp_bot),
            );

            let body_bot = left_y.max(inspector_rect.bottom() + Space::S8.pts());
            let st_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &d.last_event, width, 2);
            let status_line = (st_sh, pos2(origin.x, body_bot));
            let total_h = (body_bot + status_line.0.height()) - origin.y;

            (
                SpecimenLayout::Threads(Box::new(ThreadsSpecimenLayout {
                    action_kicker,
                    action_btns,
                    transcript_frame,
                    viewport_rect,
                    transcript_content_h,
                    viewport,
                    turns,
                    minimap,
                    queued_banner,
                    approval_deck,
                    inspector_rect,
                    inspector_kicker,
                    scroll_row,
                    stream_row,
                    turns_kicker,
                    inspector_turns,
                    cmds_kicker,
                    inspector_cmds,
                    history_kicker,
                    inspector_history,
                    status_line,
                })),
                total_h,
            )
        }
        _ => {
            let reqs = reduced_built_from(selected);
            let ready = reqs.iter().filter(|id| id.spec().status.is_built()).count();
            let title_sh = shape_role(
                m,
                TextRole::Body,
                Some(Weight::Strong),
                &format!("Planned · {ready} / {} direct ingredients drafted", reqs.len()),
                width,
                1,
            );
            let mut y = origin.y + title_sh.height() + Space::S12.pts();
            let title = (title_sh, origin);
            let mut rows = Vec::new();
            for dep in reqs {
                let dspec = dep.spec();
                let name = shape_role(m, TextRole::Caption, Some(Weight::Regular), dspec.name, 144.0, 1);
                let tone = match dspec.status {
                    ComponentStatus::Reviewed => status::Tone::Success,
                    ComponentStatus::Unreviewed => status::Tone::Warning,
                    ComponentStatus::Planned => status::Tone::Neutral,
                };
                let bp = badge::Props::new(dspec.status.label(), tone).with_dot();
                let bl = badge::layout(&bp, pos2(origin.x + 152.0, y), m);
                let name_y = name.metrics.box_top_for_optical_center(bl.rect.center().y);
                rows.push((name, bp, bl, pos2(origin.x, name_y)));
                y += badge::HEIGHT + Space::S4.pts();
            }
            (SpecimenLayout::Planned { title, rows }, (y - origin.y).max(Space::S64.pts()))
        }
    }
}

fn paint_specimen(state: &State, specimen: &SpecimenLayout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
    match specimen {
        SpecimenLayout::Button(btn) => {
            let ButtonSpecimenLayout {
                row_labels,
                variants,
                compact,
                default_btn,
                copy,
                shortcut,
                patterns_kicker,
                sb_search,
                sb_new,
                split_btn,
                send_pill,
                pin,
                disabled,
                loading,
                focus_preview,
            } = btn.as_ref();
            for (lbl, pos) in row_labels {
                lbl.paint_at(p, *pos, cs.neutral.text_muted);
            }
            for (idx, (props, blay)) in variants.iter().enumerate() {
                button::paint(&state.btn_variants[idx], props, blay, cs, p);
            }
            button::paint(&state.btn_compact, &compact.0, &compact.1, cs, p);
            button::paint(&state.btn_default, &default_btn.0, &default_btn.1, cs, p);
            button::paint(&state.btn_copy, &copy.0, &copy.1, cs, p);
            button::paint(&state.btn_shortcut, &shortcut.0, &shortcut.1, cs, p);

            patterns_kicker.0.paint_at(p, patterns_kicker.1, cs.neutral.text_muted);
            button::paint(&state.btn_sb_search, &sb_search.0, &sb_search.1, cs, p);
            button::paint(&state.btn_sb_new, &sb_new.0, &sb_new.1, cs, p);
            button::split::paint(&state.btn_split, &split_btn.0, &split_btn.1, cs, p);
            button::paint(&state.btn_send, &send_pill.0, &send_pill.1, cs, p);
            button::paint(&state.btn_pin, &pin.0, &pin.1, cs, p);

            button::paint(&state.btn_disabled, &disabled.0, &disabled.1, cs, p);
            button::paint(&state.btn_loading, &loading.0, &loading.1, cs, p);
            let focus_st = button::State::preview(0.0, 0.0, true);
            button::paint(&focus_st, &focus_preview.0, &focus_preview.1, cs, p);
        }
        SpecimenLayout::Checkbox(cb) => {
            let CheckboxSpecimenLayout {
                live_kicker,
                live_items,
                matrix_kicker,
                matrix_row_labels,
                matrix_cells,
                checklist_kicker,
                checklist_card,
                checklist_divider_y,
                checklist_parent,
                checklist_count,
                checklist_rows,
            } = cb.as_ref();

            live_kicker.0.paint_at(p, live_kicker.1, Ink::Tertiary.resolve(cs));
            for (i, (props, clay)) in live_items.iter().enumerate() {
                checkbox::paint(&state.cb_live_states[i], props, clay, cs, p);
            }

            matrix_kicker.0.paint_at(p, matrix_kicker.1, Ink::Tertiary.resolve(cs));
            for (lbl, pos) in matrix_row_labels {
                lbl.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
            }
            for (st, props, clay) in matrix_cells {
                checkbox::paint(st, props, clay, cs, p);
            }

            checklist_kicker.0.paint_at(p, checklist_kicker.1, Ink::Tertiary.resolve(cs));
            let card_r = Radii::inner(Radii::SURFACE, Space::S4.pts());
            p.rect_filled(*checklist_card, card_r, cs.neutral.subtle);
            p.rect_stroke(*checklist_card, card_r, hairline(cs), StrokeKind::Inside);

            checkbox::paint(&state.cb_list_parent, &checklist_parent.0, &checklist_parent.1, cs, p);
            checklist_count.0.paint_at(p, checklist_count.1, Ink::Tertiary.resolve(cs));
            p.line_segment(
                [
                    pos2(checklist_card.left() + Space::S12.pts(), *checklist_divider_y),
                    pos2(checklist_card.right() - Space::S12.pts(), *checklist_divider_y),
                ],
                hairline(cs),
            );

            for (i, (row_rect, props, clay, meta, meta_pos)) in checklist_rows.iter().enumerate() {
                let hov_e = p.sample(state.cb_list_items[i].interact.hover_channel());
                if hov_e > 0.01 {
                    p.rect_filled(
                        *row_rect,
                        Radii::CHIP,
                        cs.neutral.fill.gamma_multiply(hov_e),
                    );
                }
                checkbox::paint(&state.cb_list_items[i], props, clay, cs, p);
                meta.paint_at(p, *meta_pos, Ink::Tertiary.resolve(cs));
            }
        }
        SpecimenLayout::Color {
            neutral_headers,
            neutral_label,
            neutral_cells,
            hue_headers,
            hue_rows,
            on_solid_glyph,
        } => {
            for (sh, pos) in neutral_headers {
                sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
            }
            neutral_label.0.paint_at(p, neutral_label.1, Ink::Secondary.resolve(cs));
            for (i, (rect, col)) in neutral_cells.iter().zip(cs.neutral.swatches()).enumerate() {
                p.rect_filled(*rect, Space::S4.pts(), col);
                if i == 0 {
                    // Canvas matches the well background, so outline it quietly.
                    p.rect_stroke(*rect, Space::S4.pts(), hairline(cs), StrokeKind::Inside);
                }
            }

            for (sh, pos) in hue_headers {
                sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
            }
            let palettes = [
                cs.hue(Hue::Red),
                cs.hue(Hue::Green),
                cs.hue(Hue::Yellow),
                cs.hue(Hue::Blue),
                cs.hue(Hue::Magenta),
                cs.hue(Hue::Cyan),
            ];
            for ((lbl, pos, cells), pal) in hue_rows.iter().zip(palettes) {
                lbl.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                for (i, (rect, col)) in cells.iter().zip(pal.swatches()).enumerate() {
                    p.rect_filled(*rect, Space::S4.pts(), col);
                    if i + 1 == pal.solid_step {
                        // Show `on_solid` directly over each hue's assigned `solid` step.
                        on_solid_glyph.paint_centered(p, *rect, pal.on_solid);
                    }
                }
            }
        }
        SpecimenLayout::Space { bars, radii_boxes } => {
            for (name, bar_rect, row_rect) in bars {
                let ny = name.metrics.box_top_for_optical_center(row_rect.center().y);
                name.paint_at(p, pos2(row_rect.left(), ny), Ink::Primary.resolve(cs));
                p.rect_filled(*bar_rect, Space::Micro.pts(), cs.accent().solid);
            }
            for (v_sh, k_sh, r, rad) in radii_boxes {
                p.rect_filled(*r, *rad, cs.neutral.fill);
                p.rect_stroke(*r, *rad, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
                let top_half = Rect::from_min_max(r.min, pos2(r.right(), r.center().y + Space::Micro.pts()));
                let bot_half = Rect::from_min_max(pos2(r.left(), r.center().y - Space::Micro.pts()), r.max);
                v_sh.paint_centered(p, top_half, Ink::Primary.resolve(cs));
                k_sh.paint_centered(p, bot_half, Ink::Tertiary.resolve(cs));
            }
        }
        SpecimenLayout::Typography { rows } => {
            for (meta, sample, p_meta, p_sample) in rows {
                meta.paint_at(p, *p_meta, Ink::Tertiary.resolve(cs));
                sample.paint_at(p, *p_sample, Ink::Primary.resolve(cs));
            }
        }
        SpecimenLayout::Icon { chrome_kicker, chrome_cells, object_kicker, object_cells } => {
            chrome_kicker.0.paint_at(p, chrome_kicker.1, Ink::Tertiary.resolve(cs));
            for (rect, glyph, sh) in chrome_cells {
                p.rect_filled(*rect, Radii::CHIP, cs.neutral.subtle);
                let cy = rect.top() + Space::S16.pts() + Space::S4.pts();
                paint_icon_centered(p, pos2(rect.center().x - Space::S16.pts(), cy), glyph, 16.0, IconVariant::Regular, Ink::Secondary.resolve(cs));
                paint_icon_centered(p, pos2(rect.center().x + Space::S16.pts(), cy), glyph, 16.0, IconVariant::Duotone, Ink::Accent.resolve(cs));
                sh.paint_centered(
                    p,
                    Rect::from_min_max(pos2(rect.left(), rect.bottom() - Space::S24.pts()), rect.max),
                    Ink::Tertiary.resolve(cs),
                );
            }
            object_kicker.0.paint_at(p, object_kicker.1, Ink::Tertiary.resolve(cs));
            for (rect, icon, sh) in object_cells {
                p.rect_filled(*rect, Radii::CHIP, cs.neutral.subtle);
                let cy = rect.top() + Space::S16.pts() + Space::S4.pts();
                paint_file_icon(p, pos2(rect.center().x - Space::S16.pts(), cy), 18.0, *icon, FileIconTone::Color, None, cs);
                paint_file_icon(p, pos2(rect.center().x + Space::S16.pts(), cy), 18.0, *icon, FileIconTone::Neutral, None, cs);
                sh.paint_centered(
                    p,
                    Rect::from_min_max(pos2(rect.left(), rect.bottom() - Space::S24.pts()), rect.max),
                    Ink::Tertiary.resolve(cs),
                );
            }
        }
        SpecimenLayout::Surface {
            grounds_kicker,
            grounds_strip,
            grounds,
            elev_kicker,
            elev_stage,
            elev_cards,
        } => {
            grounds_kicker.0.paint_at(p, grounds_kicker.1, Ink::Secondary.resolve(cs));
            let strip_r = Radii::inner(Radii::SURFACE, Space::S4.pts());
            // Paint left & right panes slightly extended with outer rounding, then cover the
            // overlap with the square middle pane so outer corners are rounded and seams are flush.
            if grounds.len() == 3 {
                let left_r = Rect::from_min_max(
                    grounds[0].0.min,
                    pos2(grounds[0].0.right() + strip_r, grounds[0].0.bottom()),
                );
                let right_r = Rect::from_min_max(
                    pos2(grounds[2].0.left() - strip_r, grounds[2].0.top()),
                    grounds[2].0.max,
                );
                p.rect_filled(left_r, strip_r, grounds[0].3.fill(cs));
                p.rect_filled(right_r, strip_r, grounds[2].3.fill(cs));
                p.rect_filled(grounds[1].0, 0.0, grounds[1].3.fill(cs));
            }
            for (i, (rect, title, sub, _)) in grounds.iter().enumerate() {
                if i > 0 {
                    p.line_segment(
                        [pos2(rect.left(), rect.top()), pos2(rect.left(), rect.bottom())],
                        hairline(cs),
                    );
                }
                let tx = rect.left() + Space::S12.pts();
                let ty = rect.top() + Space::S12.pts();
                title.paint_at(p, pos2(tx, ty), Ink::Primary.resolve(cs));
                sub.paint_at(p, pos2(tx, ty + title.height() + Space::S4.pts()), Ink::Tertiary.resolve(cs));
            }
            p.rect_stroke(*grounds_strip, strip_r, hairline(cs), StrokeKind::Inside);

            elev_kicker.0.paint_at(p, elev_kicker.1, Ink::Secondary.resolve(cs));
            p.rect_filled(*elev_stage, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            let card_r = Radii::inner(Radii::SURFACE, Space::S8.pts());
            for (rect, title, sub, halo) in elev_cards {
                paint_card(p, *rect, card_r, SurfaceGround::Elevated.fill(cs), cs);
                if *halo {
                    paint_focus_halo(p, *rect, card_r, cs);
                }
                let tx = rect.left() + Space::S12.pts();
                let ty = rect.top() + Space::S12.pts();
                title.paint_at(p, pos2(tx, ty), Ink::Primary.resolve(cs));
                sub.paint_at(p, pos2(tx, ty + title.height() + Space::S4.pts()), Ink::Tertiary.resolve(cs));
            }
        }
        SpecimenLayout::Motion(mot) => {
            let MotionSpecimenLayout {
                trigger,
                fade_btn,
                anchored_btn,
                quick_label,
                quick_track,
                smooth_label,
                smooth_track,
                gentle_label,
                gentle_track,
                fade_caption,
                fade_stage,
                fade_card,
                fade_badge,
                fade_child_btn,
                anchored_caption,
                anchored_stage,
                anchored_card,
                anchored_badge,
                anchored_child_btn,
            } = mot.as_ref();
            button::paint(&state.motion_trigger, &trigger.0, &trigger.1, cs, p);
            button::paint(&state.motion_fade_btn, &fade_btn.0, &fade_btn.1, cs, p);
            button::paint(&state.motion_anchored_btn, &anchored_btn.0, &anchored_btn.1, cs, p);

            quick_label.0.paint_at(p, quick_label.1, Ink::Primary.resolve(cs));
            let qv = p.sample(&state.motion_quick);
            paint_progress_bar(p, *quick_track, qv, status::Tone::Accent, cs);

            smooth_label.0.paint_at(p, smooth_label.1, Ink::Primary.resolve(cs));
            let sv = p.sample(&state.motion_smooth);
            paint_progress_bar(p, *smooth_track, sv, status::Tone::Info, cs);

            gentle_label.0.paint_at(p, gentle_label.1, Ink::Primary.resolve(cs));
            let gv = p.sample(&state.motion_gentle);
            paint_progress_bar(p, *gentle_track, gv, status::Tone::Success, cs);

            fade_caption.0.paint_at(p, fade_caption.1, Ink::Tertiary.resolve(cs));
            anchored_caption.0.paint_at(p, anchored_caption.1, Ink::Tertiary.resolve(cs));

            let card_r = Radii::inner(Radii::SURFACE, Space::S8.pts());

            // Left stage: pure in-place Fade (`PresenceStyle::FADE`) wrapping real Badge + Button
            p.rect_filled(*fade_stage, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(*fade_stage, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            p.with_clip(*fade_stage, |p| {
                p.with_presence(&state.motion_fade, |p| {
                    paint_card(p, *fade_card, card_r, cs.neutral.canvas, cs);
                    badge::paint(&fade_badge.0, &fade_badge.1, cs, p);
                    button::paint(&state.motion_fade_child, &fade_child_btn.0, &fade_child_btn.1, cs, p);
                });
            });

            // Right stage: Anchored edge reveal (`PresenceStyle::TOAST`) wrapping real Badge + Button
            p.rect_filled(*anchored_stage, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(*anchored_stage, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            p.with_clip(*anchored_stage, |p| {
                p.with_presence(&state.motion_anchored, |p| {
                    paint_card(p, *anchored_card, card_r, cs.neutral.canvas, cs);
                    badge::paint(&anchored_badge.0, &anchored_badge.1, cs, p);
                    button::paint(
                        &state.motion_anchored_child,
                        &anchored_child_btn.0,
                        &anchored_child_btn.1,
                        cs,
                        p,
                    );
                });
            });
        }
        SpecimenLayout::LayoutDemo { budget, row_rects, col_rects } => {
            p.rect_filled(*budget, Radii::SURFACE, cs.neutral.subtle);
            let inner_r = Radii::inner(Radii::SURFACE, Space::S8.pts());
            for (r, lbl) in row_rects.iter().chain(col_rects.iter()) {
                p.rect_filled(*r, inner_r, cs.accent().tint_fill);
                p.rect_stroke(*r, inner_r, Stroke::new(1.0, cs.accent().border), StrokeKind::Inside);
                lbl.paint_centered(p, *r, cs.accent().ink);
            }
        }
        SpecimenLayout::InteractDemo { pad_rect, pad_label, stats_line } => {
            let hov_e = p.sample(state.interact_pad.hover_channel());
            let prs_e = p.sample(state.interact_pad.press_channel());
            let fill = lerp_color(
                lerp_color(cs.neutral.fill, cs.accent().tint_fill, hov_e),
                cs.accent().tint_active,
                prs_e,
            );
            let bdr = lerp_color(cs.neutral.border, cs.accent().border_strong, hov_e);
            let pad_r = Radii::control(pad_rect.height());
            p.rect_filled(*pad_rect, pad_r, fill);
            p.rect_stroke(*pad_rect, pad_r, Stroke::new(1.5, bdr), StrokeKind::Inside);
            pad_label.paint_centered(p, *pad_rect, Ink::Primary.resolve(cs));
            stats_line.0.paint_at(p, stats_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::FocusActionsDemo(fad) => {
            let FocusActionsDemoLayout {
                path_rect,
                path_label,
                stage_rect,
                tree_card,
                tree_title,
                tree_btns,
                editor_card,
                editor_title,
                editor_btns,
                modal_trigger,
                modal_overlay,
                palette_heading,
                palette_rows,
                last_line,
            } = fad.as_ref();
            let demo = &state.focus_demo;

            // 1. Active Focus Path bar
            let path_r = Radii::control(path_rect.height());
            p.rect_filled(*path_rect, path_r, cs.accent().tint_bg);
            p.rect_stroke(*path_rect, path_r, Stroke::new(1.0, cs.accent().border), StrokeKind::Inside);
            path_label.paint_at(
                p,
                pos2(
                    path_rect.left() + Space::S8.pts(),
                    path_label.metrics.box_top_for_optical_center(path_rect.center().y),
                ),
                cs.accent().ink,
            );

            // 2. Two-pane stage
            p.rect_filled(*stage_rect, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(
                *stage_rect,
                Radii::SURFACE,
                Stroke::new(1.0, cs.neutral.border_subtle),
                StrokeKind::Inside,
            );

            let tree_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::FileTree);
            let ed_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::Editor);
            let pane_r = Radii::inner(Radii::SURFACE, Space::S4.pts());

            for (card, active, title, btns, states, is_tree) in [
                (*tree_card, tree_active, tree_title, tree_btns, &demo.tree_btns, true),
                (*editor_card, ed_active, editor_title, editor_btns, &demo.editor_btns, false),
            ] {
                paint_card(p, card, pane_r, SurfaceGround::Elevated.fill(cs), cs);
                let bdr = if active { cs.accent().border_strong } else { cs.neutral.border_subtle };
                p.rect_stroke(card, pane_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
                let title_col = if active { cs.accent().ink } else { Ink::Tertiary.resolve(cs) };
                title.0.paint_at(p, title.1, title_col);
                for i in 0..2 {
                    if is_tree && !active && demo.tree_focus.is_focused(DemoTreeItem::ALL[i]) {
                        let r = btns[i].1.rect;
                        p.rect_filled(r, Radii::control(r.height()), cs.neutral.fill);
                    }
                    button::paint(&states[i], &btns[i].0, &btns[i].1, cs, p);
                }
            }

            button::paint(&demo.modal_trigger, &modal_trigger.0, &modal_trigger.1, cs, p);

            // Optional modal overlay drawn strictly in front of panes
            if let Some(mlay) = modal_overlay {
                p.rect_filled(*stage_rect, Radii::SURFACE, cs.neutral.canvas.gamma_multiply(0.62));
                paint_card(p, mlay.card, Radii::SURFACE, SurfaceGround::Elevated.fill(cs), cs);
                p.rect_stroke(
                    mlay.card,
                    Radii::SURFACE,
                    Stroke::new(1.0, cs.accent().border_strong),
                    StrokeKind::Inside,
                );
                mlay.title.0.paint_at(p, mlay.title.1, Ink::Primary.resolve(cs));
                mlay.subtitle.0.paint_at(p, mlay.subtitle.1, Ink::Secondary.resolve(cs));
                for i in 0..2 {
                    button::paint(&demo.modal_btns[i], &mlay.btns[i].0, &mlay.btns[i].1, cs, p);
                }
            }

            // 3. Live Contextual Action Surface (innermost-first)
            palette_heading.0.paint_at(p, palette_heading.1, Ink::Tertiary.resolve(cs));
            for (idx, row) in palette_rows.iter().enumerate() {
                let (hov_e, prs_e) = demo
                    .palette_rows
                    .get(idx)
                    .map_or((0.0, 0.0), |inter| {
                        (p.sample(inter.hover_channel()), p.sample(inter.press_channel()))
                    });
                let row_r = Radii::control(row.rect.height());
                let fill = if prs_e > 0.01 {
                    lerp_color(cs.neutral.fill, cs.neutral.fill_active, prs_e)
                } else if hov_e > 0.01 {
                    lerp_color(cs.neutral.subtle, cs.neutral.fill, hov_e)
                } else {
                    cs.neutral.subtle
                };
                p.rect_filled(row.rect, row_r, fill);
                let scope_col = if row.is_innermost { cs.accent().ink } else { Ink::Tertiary.resolve(cs) };
                row.scope.0.paint_at(p, row.scope.1, scope_col);
                row.title.0.paint_at(p, row.title.1, Ink::Primary.resolve(cs));
                if let Some((sh, pos)) = &row.shortcut {
                    sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
                }
            }

            last_line.0.paint_at(p, last_line.1, Ink::Secondary.resolve(cs));
        }
        SpecimenLayout::Status {
            badges,
            progress_rects,
            spinner_center,
            spinner_label,
            status_dots,
            status_dots_label,
        } => {
            for (bp, bl) in badges {
                badge::paint(bp, bl, cs, p);
            }
            for (lbl, pos, rect, frac, tone) in progress_rects {
                lbl.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                paint_progress_bar(p, *rect, *frac, *tone, cs);
            }
            paint_spinner(
                p,
                *spinner_center,
                6.0,
                p.time,
                Ink::Accent.resolve(cs),
                Some(cs.neutral.border_subtle),
            );
            spinner_label.0.paint_at(p, spinner_label.1, Ink::Tertiary.resolve(cs));
            for &(c, tone) in status_dots {
                paint_status_dot(p, c, 3.25, tone, cs);
            }
            status_dots_label.0.paint_at(p, status_dots_label.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::TextInput(ti) => {
            let d = &state.text_input_demo;
            ti.title_kicker.0.paint_at(p, ti.title_kicker.1, Ink::Tertiary.resolve(cs));
            text_input::paint(&d.title, &text_input_title_props(), &ti.title_field, cs, p);

            ti.search_kicker.0.paint_at(p, ti.search_kicker.1, Ink::Tertiary.resolve(cs));
            text_input::paint(&d.search, &text_input_search_props(), &ti.search_field, cs, p);

            ti.states_kicker.0.paint_at(p, ti.states_kicker.1, Ink::Tertiary.resolve(cs));
            let err_props = text_input_error_props(d.error_field.text.contains('/'));
            text_input::paint(&d.error_field, &err_props, &ti.error_field, cs, p);
            text_input::paint(&d.disabled, &text_input_disabled_props(), &ti.disabled_field, cs, p);

            ti.status_line.0.paint_at(p, ti.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Controls(ctrl) => {
            let d = &state.controls_demo;
            ctrl.sw_kicker.0.paint_at(p, ctrl.sw_kicker.1, Ink::Tertiary.resolve(cs));
            switch::paint(&d.sw_sync, &ctrl.sw_sync.0, &ctrl.sw_sync.1, cs, p);
            switch::paint(&d.sw_compact, &ctrl.sw_compact.0, &ctrl.sw_compact.1, cs, p);
            switch::paint(&d.sw_disabled, &ctrl.sw_disabled.0, &ctrl.sw_disabled.1, cs, p);

            ctrl.seg_kicker.0.paint_at(p, ctrl.seg_kicker.1, Ink::Tertiary.resolve(cs));
            let seg_props = segmented::Props::new(&SEG_LABELS)
                .icons(&SEG_ICONS)
                .selected(d.seg_idx)
                .compact(true);
            segmented::paint(&d.seg_state, &seg_props, &ctrl.seg, cs, p);

            ctrl.sl_kicker.0.paint_at(p, ctrl.sl_kicker.1, Ink::Tertiary.resolve(cs));
            let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                .selected(d.sl_effort)
                .action(phosphor::LIGHTNING, "Ultrafast", d.sl_ultrafast);
            slider::paint(&d.sl_state, &sl_props, &ctrl.sl, cs, p);

            ctrl.chips_kicker.0.paint_at(p, ctrl.chips_kicker.1, Ink::Tertiary.resolve(cs));
            for (idx, cp, cl) in &ctrl.chips {
                chip::paint(&d.chip_states[*idx], cp, cl, cs, p);
            }
            if let Some((rp, rl)) = &ctrl.chip_reset {
                button::paint(&d.chip_reset_btn, rp, rl, cs, p);
            }

            ctrl.kc_kicker.0.paint_at(p, ctrl.kc_kicker.1, Ink::Tertiary.resolve(cs));
            for (i, (kp, kl)) in ctrl.kc_static.iter().enumerate() {
                keycap::paint(&d.kc_static[i], kp, kl, cs, p);
            }
            ctrl.kc_rebind_label.0.paint_at(p, ctrl.kc_rebind_label.1, Ink::Tertiary.resolve(cs));
            let kc_props = keycap::Props::new(&d.kc_label)
                .interactive(true)
                .capturing(d.kc_capturing);
            keycap::paint(&d.kc_rebind, &kc_props, &ctrl.kc_rebind, cs, p);

            ctrl.status_line.0.paint_at(p, ctrl.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Callout(co) => {
            let d = &state.callout_demo;
            co.callouts_kicker.0.paint_at(p, co.callouts_kicker.1, Ink::Tertiary.resolve(cs));
            callout::paint(&d.co_tip, &co.co_tip.0, &co.co_tip.1, cs, p);
            callout::paint(&d.co_warn, &co.co_warn.0, &co.co_warn.1, cs, p);
            callout::paint(&d.co_danger, &co.co_danger.0, &co.co_danger.1, cs, p);

            co.empty_kicker.0.paint_at(p, co.empty_kicker.1, Ink::Tertiary.resolve(cs));
            p.rect_filled(co.empty_card, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(co.empty_card, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            empty_state::paint(&d.empty, &co.empty.0, &co.empty.1, cs, p);

            co.toast_kicker.0.paint_at(p, co.toast_kicker.1, Ink::Tertiary.resolve(cs));
            button::paint(&d.toast_trigger, &co.toast_trigger.0, &co.toast_trigger.1, cs, p);
            toast::paint(&d.toast, &co.toast.0, &co.toast.1, cs, p);

            co.sheet_kicker.0.paint_at(p, co.sheet_kicker.1, Ink::Tertiary.resolve(cs));
            let ps_rows = property_sheet_rows();
            let ps_props = property_sheet::Props::new(&ps_rows);
            property_sheet::paint(&d.sheet, &ps_props, &co.sheet, cs, p);

            co.status_line.0.paint_at(p, co.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::ScrollView(sv) => {
            let d = &state.scroll_demo;
            button::paint(&d.btn_jump_18, &sv.btn_jump_18.0, &sv.btn_jump_18.1, cs, p);
            button::paint(&d.btn_top, &sv.btn_top.0, &sv.btn_top.1, cs, p);
            sv.header_meta.0.paint_at(p, sv.header_meta.1, Ink::Tertiary.resolve(cs));

            p.rect_filled(sv.frame_rect, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            scroll::paint_clipped(&sv.scroll, p, |p| {
                for (i, rect, title_sh, title_pos, tag_sh, tag_pos) in &sv.rows {
                    if *i > 0 {
                        p.line_segment(
                            [pos2(rect.left() + Space::S12.pts(), rect.top()), pos2(rect.right() - Space::S12.pts(), rect.top())],
                            hairline(cs),
                        );
                    }
                    let is_target = d.highlighted_item == Some(*i);
                    if is_target {
                        p.rect_filled(rect.shrink2(vec2(Space::S4.pts(), 2.0)), Radii::CHIP, cs.accent().tint_bg);
                    }
                    title_sh.paint_at(
                        p,
                        *title_pos,
                        if is_target { cs.accent().ink } else { Ink::Primary.resolve(cs) },
                    );
                    tag_sh.paint_at(p, *tag_pos, Ink::Tertiary.resolve(cs));
                }
            });
            let sc_props = scroll::Props::new(SCROLL_VIEWPORT_H, SCROLL_ITEM_COUNT as f32 * SCROLL_ROW_H);
            scroll::paint_chrome(&d.scroll, &sc_props, &sv.scroll, SurfaceGround::Chrome, cs, p);
            p.rect_stroke(sv.frame_rect, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
        }
        SpecimenLayout::StickyViewport(sv) => {
            let d = &state.sticky_demo;
            button::paint(&d.btn_append, &sv.btn_append.0, &sv.btn_append.1, cs, p);
            button::paint(&d.btn_reveal, &sv.btn_reveal.0, &sv.btn_reveal.1, cs, p);
            sv.header_meta.0.paint_at(p, sv.header_meta.1, Ink::Tertiary.resolve(cs));

            p.rect_filled(sv.frame_rect, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            sticky_viewport::paint_clipped(&sv.viewport, p, |p| {
                for (i, rect, sh, pos) in &sv.rows {
                    if *i > 0 {
                        p.line_segment(
                            [pos2(rect.left() + Space::S12.pts(), rect.top()), pos2(rect.right() - Space::S12.pts(), rect.top())],
                            hairline(cs),
                        );
                    }
                    sh.paint_at(p, *pos, Ink::Primary.resolve(cs));
                }
            });
            let content_h = d.messages.len() as f32 * STICKY_ROW_H;
            let sv_props = sticky_viewport::Props::new(sv.frame_rect, content_h).bottom_pad(16.0);
            sticky_viewport::paint_chrome(&d.viewport, &sv_props, &sv.viewport, SurfaceGround::Chrome, cs, p);
            if cs.contrast == lb_ui::tokens::Contrast::High {
                p.rect_stroke(sv.frame_rect, Radii::SURFACE, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
            }
            sv.status_line.0.paint_at(p, sv.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Overlay(ov) => {
            let d = &state.overlay_demo;
            ov.triggers_kicker.0.paint_at(p, ov.triggers_kicker.1, Ink::Tertiary.resolve(cs));
            button::paint(&d.pop_trigger, &ov.pop_trigger.0, &ov.pop_trigger.1, cs, p);
            button::paint(&d.dlg_trigger, &ov.dlg_trigger.0, &ov.dlg_trigger.1, cs, p);
            button::paint(&d.tip_trigger, &ov.tip_trigger.0, &ov.tip_trigger.1, cs, p);

            ov.list_kicker.0.paint_at(p, ov.list_kicker.1, Ink::Tertiary.resolve(cs));
            paint_card(p, ov.list_card, Radii::SURFACE, SurfaceGround::Elevated.fill(cs), cs);
            let list_props = option_list::Props::new(&[])
                .width(ov.list.rect.width())
                .max_height(240.0);
            option_list::paint(&d.list, &list_props, &ov.list, cs, p);

            ov.status_line.0.paint_at(p, ov.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Picker(pk) => {
            let d = &state.picker_demo;
            pk.select_kicker.0.paint_at(p, pk.select_kicker.1, Ink::Tertiary.resolve(cs));
            let trig_props = button::Props::secondary(picker_model_name(d.selected_model))
                .compact()
                .trailing_icon(phosphor::CARET_DOWN);
            let sel_props = picker::select::Props::new(trig_props, &[], pk.overlay_viewport);
            picker::select::paint_trigger(&d.model_select, &sel_props, &pk.model_select, cs, p);
            button::paint(&d.compact_touch_btn, &pk.compact_touch_btn.0, &pk.compact_touch_btn.1, cs, p);
            pk.select_summary.0.paint_at(p, pk.select_summary.1, Ink::Tertiary.resolve(cs));

            pk.combo_kicker.0.paint_at(p, pk.combo_kicker.1, Ink::Tertiary.resolve(cs));
            button::paint(&d.combo_trigger, &pk.combo_trigger.0, &pk.combo_trigger.1, cs, p);

            pk.inline_kicker.0.paint_at(p, pk.inline_kicker.1, Ink::Tertiary.resolve(cs));
            let slash_in_props = text_input::Props::new("Type / for commands (e.g. /tab, /call, /plan)…")
                .leading_icon(phosphor::CHAT)
                .clearable(true);
            text_input::paint(&d.slash_input, &slash_in_props, &pk.slash_input, cs, p);
            button::paint(&d.slash_helper_btn, &pk.slash_helper_btn.0, &pk.slash_helper_btn.1, cs, p);

            pk.status_line.0.paint_at(p, pk.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Disclosure(disc) => {
            let d = &state.disclosure_demo;
            disc.kicker.0.paint_at(p, disc.kicker.1, Ink::Tertiary.resolve(cs));

            let p1 = disclosure::Props::new("4 tool calls", d.d_settled_open)
                .summary("Read 2, Searched 1, Listed 1")
                .meta_badge("82 ms · 4×", status::Tone::Neutral)
                .guide_line(true);
            disclosure::paint_with_body(&d.d_settled, &p1, &disc.d_settled, cs, p, |_, p| {
                for (sh, pos) in &disc.settled_lines {
                    sh.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                }
            });

            let p2 = disclosure::Props::new("Working for 6s", d.d_running_open)
                .leading(disclosure::Leading::Spinner(status::Tone::Accent))
                .meta_badge("4 parallel", status::Tone::Accent)
                .guide_line(true);
            disclosure::paint_with_body(&d.d_running, &p2, &disc.d_running, cs, p, |_, p| {
                if let Some((sh, pos)) = &disc.running_line {
                    sh.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                }
            });

            let p3 = disclosure::Props::new("Advanced sandbox limits", d.d_advanced_open)
                .leading(disclosure::Leading::Icon(phosphor::GEAR, status::Tone::Neutral))
                .meta("4 defaults")
                .compact();
            disclosure::paint_with_body(&d.d_advanced, &p3, &disc.d_advanced, cs, p, |_, p| {
                if let Some((sh, pos)) = &disc.advanced_line {
                    sh.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                }
            });

            disc.status_line.0.paint_at(p, disc.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Composer(comp) => {
            let d = &state.composer_demo;
            comp.mode_kicker.0.paint_at(p, comp.mode_kicker.1, Ink::Tertiary.resolve(cs));
            let st_props = segmented::Props::new(&COMPOSER_STATES)
                .selected(d.state_idx)
                .compact(true);
            segmented::paint(&d.state_seg, &st_props, &comp.state_seg, cs, p);

            let ag_props = segmented::Props::new(&COMPOSER_AGENTS)
                .selected(d.agent_idx)
                .compact(true);
            segmented::paint(&d.agent_seg, &ag_props, &comp.agent_seg, cs, p);
            if let Some((rp, rl)) = &comp.restore_att_btn {
                button::paint(&d.restore_att_btn, rp, rl, cs, p);
            }

            let models = composer_model_items(d.agent_idx, d.selected_model);
            let caps = composer_capabilities(d);
            let scopes = composer_scope_items(d.agent_idx, d.selected_scope);
            let c_props = build_composer_props(d, &models, &caps, &scopes, comp.overlay_viewport);
            composer::paint_body(&d.composer, &c_props, &comp.composer, cs, p);

            comp.breakdown_kicker.0.paint_at(p, comp.breakdown_kicker.1, Ink::Tertiary.resolve(cs));
            for (ls, lp, rs, rp) in &comp.breakdown_rows {
                ls.paint_at(p, *lp, Ink::Primary.resolve(cs));
                rs.paint_at(p, *rp, Ink::Secondary.resolve(cs));
            }
            comp.status_line.0.paint_at(p, comp.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::ToolActivity(ta) => {
            let d = &state.tool_activity_demo;
            ta.scenario_kicker.0.paint_at(p, ta.scenario_kicker.1, Ink::Tertiary.resolve(cs));
            let sc_props = segmented::Props::new(&TOOL_SCENARIOS)
                .selected(d.scenario_idx)
                .compact(true);
            segmented::paint(&d.scenario_seg, &sc_props, &ta.scenario_seg, cs, p);
            if let Some((sp, sl)) = &ta.step_btn {
                button::paint(&d.step_btn, sp, sl, cs, p);
            }
            if let Some((rp, rl)) = &ta.reset_btn {
                button::paint(&d.reset_btn, rp, rl, cs, p);
            }

            paint_card(p, ta.stage_card, Radii::SURFACE, SurfaceGround::Canvas.fill(cs), cs);
            let items = tool_activity_items(d);
            let props = build_tool_activity_props(d, &items);
            tool_activity::paint(&d.activity, &props, &ta.activity, cs, p);
            ta.status_line.0.paint_at(p, ta.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::ToolPermissions(tp) => {
            let d = &state.tool_permissions_demo;
            tp.controls_kicker.0.paint_at(p, tp.controls_kicker.1, Ink::Tertiary.resolve(cs));
            let vp_props = segmented::Props::new(&TP_VIEWPORTS)
                .selected(d.viewport_idx)
                .compact(true);
            segmented::paint(&d.viewport_seg, &vp_props, &tp.viewport_seg, cs, p);
            button::paint(&d.reset_btn, &tp.reset_btn.0, &tp.reset_btn.1, cs, p);
            switch::paint(&d.admin_switch, &tp.admin_switch.0, &tp.admin_switch.1, cs, p);
            tp.summary_line.0.paint_at(p, tp.summary_line.1, Ink::Secondary.resolve(cs));

            // Quiet borderless recessed backdrop well in Standard mode (1pt border only in High Contrast).
            p.rect_filled(tp.stage_frame, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            if cs.contrast == lb_ui::tokens::Contrast::High {
                p.rect_stroke(
                    tp.stage_frame,
                    Radii::SURFACE,
                    Stroke::new(1.0, cs.neutral.border),
                    StrokeKind::Inside,
                );
            }
            let (item_vecs, group_specs) = build_tp_items_and_groups(d);
            let groups = assemble_tp_groups(&group_specs, &item_vecs);
            let props = tool_permissions::Props::new(&groups, tp.overlay_viewport);
            tool_permissions::paint_body(&d.matrix, &props, &tp.matrix, cs, p);

            let dts_props = disclosure::Props::new("Generated lb.d.ts (next turn)", d.dts_open)
                .leading(disclosure::Leading::Icon(phosphor::CODE, status::Tone::Neutral))
                .meta(&tp.dts_meta)
                .compact();
            disclosure::paint_header(&d.dts_disc, &dts_props, &tp.dts_disc, cs, p);
            if let (Some(card), Some((code_sh, code_pos))) = (tp.dts_card, &tp.dts_code) {
                paint_card(p, card, Radii::control(28.0), SurfaceGround::Chrome.fill(cs), cs);
                code_sh.paint_at(p, *code_pos, Ink::Secondary.resolve(cs));
            }

            tp.status_line.0.paint_at(p, tp.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::MessageBubble(mb) => {
            let d = &state.message_bubble_demo;
            mb.kicker.0.paint_at(p, mb.kicker.1, Ink::Tertiary.resolve(cs));
            switch::paint(&d.touch_sw, &mb.touch_sw.0, &mb.touch_sw.1, cs, p);
            p.rect_filled(mb.stage_rect, Radii::SURFACE, SurfaceGround::Canvas.fill(cs));
            message_bubble::paint(&d.b1, &message_bubble_props_1(d.touch_reveal), &mb.b1, cs, p);
            message_bubble::paint(&d.b2, &message_bubble_props_2(d.touch_reveal), &mb.b2, cs, p);
            mb.status_line.0.paint_at(p, mb.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::WorkTrace(wt) => {
            let d = &state.work_trace_demo;
            wt.kicker.0.paint_at(p, wt.kicker.1, Ink::Tertiary.resolve(cs));
            let seg_p = segmented::Props::new(&WORK_TRACE_MODES).selected(d.mode_idx).compact(true);
            segmented::paint(&d.mode_seg, &seg_p, &wt.mode_seg, cs, p);
            paint_card(p, wt.stage_card, Radii::SURFACE, SurfaceGround::Canvas.fill(cs), cs);
            let steps = work_trace_steps(d.mode_idx);
            let wt_props = if d.mode_idx == 0 {
                work_trace::Props::new("Working for 12s", &steps).running(true).meta_badge("3 steps")
            } else {
                work_trace::Props::new("Worked for 4s · 9:12 AM", &steps).meta("4 steps")
            };
            work_trace::paint(&d.trace, &wt_props, &wt.trace, cs, p);
            wt.status_line.0.paint_at(p, wt.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::AssistantReply(ar) => {
            let d = &state.assistant_reply_demo;
            ar.kicker.0.paint_at(p, ar.kicker.1, Ink::Tertiary.resolve(cs));
            let seg_p = segmented::Props::new(&REPLY_MODES).selected(d.mode_idx).compact(true);
            segmented::paint(&d.mode_seg, &seg_p, &ar.mode_seg, cs, p);
            switch::paint(&d.touch_sw, &ar.touch_sw.0, &ar.touch_sw.1, cs, p);
            paint_card(p, ar.stage_card, Radii::SURFACE, SurfaceGround::Canvas.fill(cs), cs);
            assistant_reply::paint(&d.reply, &assistant_reply_props(d.mode_idx, d.touch_reveal), &ar.reply, cs, p);
            ar.status_line.0.paint_at(p, ar.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::TurnMinimap(tm) => {
            let d = &state.turn_minimap_demo;
            tm.kicker.0.paint_at(p, tm.kicker.1, Ink::Tertiary.resolve(cs));
            p.rect_filled(tm.stage_rect, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            if cs.contrast == lb_ui::tokens::Contrast::High {
                p.rect_stroke(tm.stage_rect, Radii::SURFACE, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
            }
            tm.active_heading.0.paint_at(p, tm.active_heading.1, cs.accent().ink);
            tm.active_body.0.paint_at(p, tm.active_body.1, Ink::Primary.resolve(cs));
            turn_minimap::paint_rail(&d.minimap, &tm.minimap, cs, p);
            tm.status_line.0.paint_at(p, tm.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::ApprovalDeck(ad) => {
            let d = &state.approval_deck_demo;
            ad.kicker.0.paint_at(p, ad.kicker.1, Ink::Tertiary.resolve(cs));
            button::paint(&d.reset_btn, &ad.reset_btn.0, &ad.reset_btn.1, cs, p);
            approval_deck::paint(&d.deck, &approval_deck_props(d.queue_idx), &ad.deck, cs, p);
            ad.status_line.0.paint_at(p, ad.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::StatusBanner(sb) => {
            let d = &state.status_banner_demo;
            sb.kicker.0.paint_at(p, sb.kicker.1, Ink::Tertiary.resolve(cs));
            if let Some((rp, rl)) = &sb.restore_btn {
                button::paint(&d.restore_btn, rp, rl, cs, p);
            }
            if let Some(q_lay) = &sb.queued {
                status_banner::paint(&d.queued, &status_queued_props(), q_lay, cs, p);
            }
            if let Some(o_lay) = &sb.offline {
                status_banner::paint(&d.offline, &status_offline_props(), o_lay, cs, p);
            }
            status_banner::paint(&d.auth, &status_auth_props(), &sb.auth, cs, p);
            status_banner::divider::paint(&sb.divider_props, &sb.divider, cs, p);
            sb.status_line.0.paint_at(p, sb.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Threads(th) => {
            let d = &state.threads_demo;
            let hc = cs.contrast == lb_ui::tokens::Contrast::High;

            // 1. Action strip
            th.action_kicker.0.paint_at(p, th.action_kicker.1, Ink::Tertiary.resolve(cs));
            for (i, (bp, bl)) in th.action_btns.iter().enumerate() {
                button::paint(&d.action_btns[i], bp, bl, cs, p);
            }

            // 2. Left column: Transcript (StickyViewport + TurnMinimap + Queued Banner + ApprovalDeck)
            p.rect_filled(th.transcript_frame, Radii::SURFACE, SurfaceGround::Canvas.fill(cs));
            sticky_viewport::paint_clipped(&th.viewport, p, |p| {
                for t_lay in &th.turns {
                    let Some(turn) = d.turns.iter().find(|t| t.key == t_lay.key) else {
                        continue;
                    };
                    let mb_props = message_bubble::Props::new(vec2(0.0, 0.0))
                        .timestamp(&turn.timestamp)
                        .preview_text(&turn.prompt)
                        .actions(true, false, false);
                    message_bubble::paint(&turn.bubble, &mb_props, &t_lay.bubble, cs, p);

                    if let Some(wt_lay) = &t_lay.trace {
                        let active_thought = d.machine.active_thought(turn.key);
                        let steps = turn.work_steps(active_thought);
                        let meta_str = format!("{} steps", steps.len());
                        let running = turn.lifecycle.is_active();
                        let wt_props = if running {
                            work_trace::Props::new(turn.work_header(), &steps)
                                .running(true)
                                .meta_badge(&meta_str)
                        } else {
                            work_trace::Props::new(turn.work_header(), &steps).meta(&meta_str)
                        };
                        work_trace::paint(&turn.trace, &wt_props, wt_lay, cs, p);
                    }

                    if let Some(ar_lay) = &t_lay.reply {
                        let stream_ans = d.machine.active_answer_stream(turn.key);
                        let (txt, streaming) = if let Some(s) = stream_ans {
                            (s, true)
                        } else {
                            (turn.answer.as_str(), false)
                        };
                        let mut ar_props = assistant_reply::Props::new(0.0)
                            .preview_text(txt)
                            .streaming(streaming)
                            .actions(true, false);
                        if !streaming {
                            ar_props = ar_props.timestamp(&turn.timestamp);
                        }
                        assistant_reply::paint(&turn.reply, &ar_props, ar_lay, cs, p);
                    }
                }
            });
            let sv_props = sticky_viewport::Props::new(th.viewport_rect, th.transcript_content_h)
                .bottom_pad(Space::S12.pts());
            sticky_viewport::paint_chrome(
                &d.viewport,
                &sv_props,
                &th.viewport,
                SurfaceGround::Canvas,
                cs,
                p,
            );
            turn_minimap::paint_rail(&d.minimap, &th.minimap, cs, p);
            if hc {
                p.rect_stroke(
                    th.transcript_frame,
                    Radii::SURFACE,
                    Stroke::new(1.0, cs.neutral.border),
                    StrokeKind::Inside,
                );
            }

            if let Some((q_key, q_lay)) = &th.queued_banner {
                if let Some(qt) = d.turns.iter().find(|t| t.key == *q_key) {
                    let qp = status_banner::Props::queued(&qt.prompt);
                    status_banner::paint(&d.queued_banner, &qp, q_lay, cs, p);
                }
            }

            if let Some(ad_lay) = &th.approval_deck {
                let sel_idx = d.machine.selected_approval();
                let total = d.machine.approvals().len();
                if let Some(app) = d.machine.approvals().get(sel_idx) {
                    let mut ap = approval_deck::Props::new(&app.title)
                        .icon(phosphor::LOCK_SIMPLE)
                        .queue(sel_idx, total)
                        .shortcuts(None, None, None);
                    if let Some(prev) = app.command_preview.as_deref() {
                        ap = ap.code_preview_text(prev);
                    }
                    if app.supports_always {
                        ap = ap.allow_always_label("Allow always");
                    }
                    approval_deck::paint(&d.approval_deck, &ap, ad_lay, cs, p);
                }
            }

            // 3. Right column: Live State Inspector (borderless SurfaceGround::Chrome; 1pt border in High Contrast)
            p.rect_filled(th.inspector_rect, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            if hc {
                p.rect_stroke(
                    th.inspector_rect,
                    Radii::SURFACE,
                    Stroke::new(1.0, cs.neutral.border),
                    StrokeKind::Inside,
                );
            }
            th.inspector_kicker
                .0
                .paint_at(p, th.inspector_kicker.1, Ink::Tertiary.resolve(cs));

            th.scroll_row
                .0
                .paint_at(p, th.scroll_row.1, Ink::Secondary.resolve(cs));
            let scroll_ink = if th.scroll_row.4 {
                cs.success().ink
            } else {
                cs.warning().ink
            };
            th.scroll_row.2.paint_at(p, th.scroll_row.3, scroll_ink);

            th.stream_row
                .0
                .paint_at(p, th.stream_row.1, Ink::Secondary.resolve(cs));
            let stream_ink = if d.machine.stream_phase().label() == "Idle" {
                Ink::Tertiary.resolve(cs)
            } else {
                cs.accent().ink
            };
            th.stream_row.2.paint_at(p, th.stream_row.3, stream_ink);

            th.turns_kicker
                .0
                .paint_at(p, th.turns_kicker.1, Ink::Tertiary.resolve(cs));
            for row in &th.inspector_turns {
                row.left.0.paint_at(p, row.left.1, Ink::Primary.resolve(cs));
                let fold_ink = if row.is_user_origin {
                    cs.accent().ink
                } else {
                    Ink::Secondary.resolve(cs)
                };
                row.right.0.paint_at(p, row.right.1, fold_ink);
            }

            th.cmds_kicker
                .0
                .paint_at(p, th.cmds_kicker.1, Ink::Tertiary.resolve(cs));
            for (cmd, cp, cl) in &th.inspector_cmds {
                chip::paint(&d.cmd_chips[thread_cmd_idx(*cmd)], cp, cl, cs, p);
            }

            th.history_kicker
                .0
                .paint_at(p, th.history_kicker.1, Ink::Tertiary.resolve(cs));
            for (idx, (sh, pos)) in th.inspector_history.iter().enumerate() {
                let ink = if idx == 0 {
                    Ink::Primary.resolve(cs)
                } else {
                    Ink::Tertiary.resolve(cs)
                };
                sh.paint_at(p, *pos, ink);
            }

            th.status_line
                .0
                .paint_at(p, th.status_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Planned { title, rows } => {
            title.0.paint_at(p, title.1, Ink::Primary.resolve(cs));
            for (name, bp, bl, pos) in rows {
                name.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                badge::paint(bp, bl, cs, p);
            }
        }
    }
}

/// Top z-order floating overlay paint pass (runs AFTER `scroll_viewport` clip so
/// open Popovers, Dialogs, Tooltips, and Pickers never clip or fight scrolling).
fn paint_specimen_overlay(
    state: &State,
    specimen: &SpecimenLayout,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    match specimen {
        SpecimenLayout::Overlay(ov) => {
            let d = &state.overlay_demo;
            if let Some(pop_demo) = &ov.popover {
                let pop_lay = &pop_demo.popover;
                let pop_props = popover::Props::new(
                    popover::Anchor::above(ov.pop_trigger.1.rect),
                    BoxSize::new(pop_lay.content_rect.width(), pop_lay.content_rect.height()),
                    ov.overlay_viewport,
                );
                popover::paint(&d.pop, &pop_props, pop_lay, cs, p, |p| {
                    pop_demo.title.0.paint_at(p, pop_demo.title.1, Ink::Primary.resolve(cs));
                    pop_demo.body.0.paint_at(p, pop_demo.body.1, Ink::Secondary.resolve(cs));
                    button::paint(&d.pop_close_btn, &pop_demo.close_btn.0, &pop_demo.close_btn.1, cs, p);
                });
            }
            if let Some(tip_lay) = &ov.tooltip {
                let tip_props = overlay_tooltip_props(ov.tip_trigger.1.rect, ov.overlay_viewport);
                tooltip::paint(&d.tip, &tip_props, tip_lay, cs, p);
            }
            if let Some(dlg_lay) = &ov.dialog {
                let dlg_props = overlay_dialog_props(ov.overlay_viewport);
                dialog::paint(&d.dlg, &dlg_props, dlg_lay, cs, p);
            }
        }
        SpecimenLayout::Picker(pk) => {
            let d = &state.picker_demo;
            let root_items = picker_model_items(d.selected_model);
            let sub_items = picker_submenu_items(d.selected_model);
            let sl_props = slider::Props::new("Reasoning effort", &EFFORT_STEPS)
                .selected(d.effort)
                .action(phosphor::LIGHTNING, "Ultrafast", d.ultrafast);
            let trig_props = button::Props::secondary(picker_model_name(d.selected_model))
                .compact()
                .trailing_icon(phosphor::CARET_DOWN);
            let sel_props = picker::select::Props::new(trig_props, &root_items, pk.overlay_viewport)
                .slider(sl_props)
                .submenu(picker::select::Submenu::new(99, "Models", &sub_items).width(196.0))
                .menu_width(268.0)
                .compact_touch(d.compact_touch);
            picker::select::paint_overlay(&d.model_select, &sel_props, &pk.model_select, cs, p);

            if let Some(cb_lay) = &pk.combo {
                let cb_props = picker::combobox::Props::new(
                    popover::Anchor::below(pk.combo_trigger.1.rect),
                    "Filter folders & commands…",
                    PICKER_COMBO_ITEMS,
                    pk.overlay_viewport,
                )
                .width(pk.combo_trigger.1.rect.width())
                .max_list_height(210.0);
                picker::combobox::paint(&d.combo, &cb_props, cb_lay, cs, p);
            }

            if let Some(in_lay) = &pk.slash_picker {
                let slash_q = extract_slash_query(&d.slash_input.text).map_or("", |(_, q)| q);
                let in_props = picker::inline::Props::new(
                    pk.slash_caret,
                    slash_q,
                    PICKER_SLASH_ITEMS,
                    pk.overlay_viewport,
                )
                .width(268.0)
                .max_height(210.0);
                picker::inline::paint(&d.slash_picker, &in_props, in_lay, cs, p);
            }
        }
        SpecimenLayout::Composer(comp) => {
            let d = &state.composer_demo;
            let models = composer_model_items(d.agent_idx, d.selected_model);
            let caps = composer_capabilities(d);
            let scopes = composer_scope_items(d.agent_idx, d.selected_scope);
            let c_props = build_composer_props(d, &models, &caps, &scopes, comp.overlay_viewport);
            composer::paint_overlays(&d.composer, &c_props, &comp.composer, cs, p);
        }
        SpecimenLayout::ToolPermissions(tp) => {
            let d = &state.tool_permissions_demo;
            let (item_vecs, group_specs) = build_tp_items_and_groups(d);
            let groups = assemble_tp_groups(&group_specs, &item_vecs);
            let props = tool_permissions::Props::new(&groups, tp.overlay_viewport);
            tool_permissions::paint_overlays(&d.matrix, &props, &tp.matrix, cs, p);
        }
        SpecimenLayout::TurnMinimap(tm) => {
            turn_minimap::paint_popover(&state.turn_minimap_demo.minimap, &tm.minimap, cs, p);
        }
        SpecimenLayout::Threads(th) => {
            turn_minimap::paint_popover(&state.threads_demo.minimap, &th.minimap, cs, p);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use egui::{LayerId, Order, Rect, pos2, vec2};
    use lb_ui::palette_v2::Mode;

    use super::*;
    use lb_ui::tokens::{Contrast, ThemeSeed};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        lb_ui::register_fonts(&mut fonts);
        lb_ui::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = lb_ui::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn all_six_new_unreviewed_specimens_layout_and_paint_across_all_modes() {
        let ctx = test_ctx();
        let panel = Rect::from_min_size(pos2(880.0, 64.0), vec2(468.0, 760.0));
        let targets = [
            ComponentId::TextInput,
            ComponentId::Controls,
            ComponentId::Callout,
            ComponentId::Disclosure,
            ComponentId::ScrollView,
            ComponentId::StickyViewport,
            ComponentId::Overlay,
            ComponentId::Picker,
            ComponentId::Composer,
            ComponentId::ToolActivity,
            ComponentId::ToolPermissions,
            ComponentId::MessageBubble,
            ComponentId::WorkTrace,
            ComponentId::AssistantReply,
            ComponentId::TurnMinimap,
            ComponentId::ApprovalDeck,
            ComponentId::StatusBanner,
            ComponentId::Threads,
        ];

        for id in targets {
            assert_eq!(id.spec().status, ComponentStatus::Unreviewed, "{id:?} must stay Unreviewed");
            let mut st = State::default();
            // Exercise open floating overlays on Overlay, Picker, Composer, & ToolPermissions too.
            if id == ComponentId::Overlay {
                st.overlay_demo.pop.open_instant();
            } else if id == ComponentId::Picker {
                st.picker_demo.model_select.open(1.0);
                st.picker_demo.model_select.popover.open_instant();
            } else if id == ComponentId::Composer {
                st.composer_demo.composer.tools_popover.open_instant();
            } else if id == ComponentId::ToolPermissions {
                st.tool_permissions_demo.is_admin = true;
                st.tool_permissions_demo.dts_open = true;
            }

            for mode in [Mode::Dark, Mode::Light] {
                for contrast in [Contrast::Standard, Contrast::High] {
                    let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                    let m = MeasureCtx::new(&ctx, 1.5);
                    let lay = layout(&st, id, panel, Rect::from_min_size(pos2(0.0, 48.0), vec2(1380.0, 812.0)), &m);
                    let painter = ctx.layer_painter(LayerId::new(
                        Order::Foreground,
                        egui::Id::unique(("dossier_smoke", id as u8, mode as u8, contrast as u8)),
                    ));
                    let mut p = PaintCtx::new(painter, 1.5);
                    paint(&st, id, &lay, &cs, &mut p);
                }
            }
        }
    }

    #[test]
    fn all_six_new_unreviewed_specimens_headless_gpu_smoke() {
        use lb_ui::host::headless::HeadlessHost;

        let mut host = HeadlessHost::new(4);
        let size = vec2(1380.0, 860.0);
        let ppp = 1.0;
        let dump_dir = std::env::var_os("LBUI_DUMP_SPECIMENS").map(std::path::PathBuf::from);
        let targets = [
            ("text_input", ComponentId::TextInput),
            ("controls", ComponentId::Controls),
            ("callout", ComponentId::Callout),
            ("disclosure", ComponentId::Disclosure),
            ("scroll_view", ComponentId::ScrollView),
            ("sticky_viewport", ComponentId::StickyViewport),
            ("overlay", ComponentId::Overlay),
            ("picker", ComponentId::Picker),
            ("composer", ComponentId::Composer),
            ("tool_activity", ComponentId::ToolActivity),
            ("tool_permissions", ComponentId::ToolPermissions),
            ("message_bubble", ComponentId::MessageBubble),
            ("work_trace", ComponentId::WorkTrace),
            ("assistant_reply", ComponentId::AssistantReply),
            ("turn_minimap", ComponentId::TurnMinimap),
            ("approval_deck", ComponentId::ApprovalDeck),
            ("status_banner", ComponentId::StatusBanner),
            ("threads", ComponentId::Threads),
        ];

        for (slug, id) in targets {
            for (tag, mode, contrast) in [
                ("dark", Mode::Dark, Contrast::Standard),
                ("light", Mode::Light, Contrast::Standard),
                ("hc_dark", Mode::Dark, Contrast::High),
            ] {
                let mut app = crate::app::ComponentLibraryApp::default();
                app.selected = Some(id);
                app.mode = mode;
                app.contrast = contrast;
                app.rebuild_colors();
                if id == ComponentId::Picker && tag == "dark" {
                    app.index.picker_demo.model_select.open(0.05);
                    app.index.picker_demo.model_select.popover.open_instant();
                } else if id == ComponentId::Overlay && tag == "dark" {
                    app.index.overlay_demo.pop.open_instant();
                } else if id == ComponentId::Composer && tag == "dark" {
                    app.index.composer_demo.composer.tools_popover.open_instant();
                }
                let mut last_layout: Option<crate::app::Layout> = None;
                let _ = host.render_frame(
                    &mut app,
                    &mut last_layout,
                    &FrameInput::idle(0.05, 0.016, size),
                    size,
                    ppp,
                );
                let frame = host.render_frame(
                    &mut app,
                    &mut last_layout,
                    &FrameInput::idle(0.15, 0.016, size),
                    size,
                    ppp,
                );
                assert_eq!(frame.size_px, [1380, 860]);
                if let Some(dir) = &dump_dir {
                    let _ = std::fs::create_dir_all(dir);
                    frame
                        .save_png(&dir.join(format!("{slug}_{tag}.png")))
                        .expect("save specimen smoke png");
                }
            }
        }
    }
}
