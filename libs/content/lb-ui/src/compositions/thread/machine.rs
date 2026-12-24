//! Pure, deterministic state machine for agent threads: per-turn fold isolation, sticky scroll modes, streaming phases, approval queues, and command derivation.
//!
//! # Overview
//!
//! [`ThreadMachine`] models the interactive state of a Lockbook thread without
//! IO, timers, or host UI dependencies. Every user interaction and every async
//! result (stream deltas, tool updates, log syncs, approval queues, run
//! completions) enters through [`ThreadMachine::apply`], which updates state
//! deterministically and returns the [`Effect`]s the host should execute
//! (request a repaint, send/stop a turn, jump scroll, resolve an approval, etc.).
//!
//! Because `ThreadMachine` lives in `lb-ui`, the same state machine drives:
//!
//! 1. **Live threads** in `workspace::tab::thread` (zero divergence between
//!    design and product).
//! 2. **Command palette & keyboard shortcuts** in `clients/desktop` via
//!    [`ThreadMachine::available_commands`] and [`ThreadMachine::apply_command`].
//! 3. **Interactive playground & state inspector** in `component-library`
//!    (`ComponentId::Threads`).
//! 4. **Property & shrinking invariant tests** across thousands of randomized
//!    action sequences.
//!
//! # Anatomy
//!
//! - **Per-turn fold map (`FoldEntry`)**: Each turn owns an explicit
//!   [`FoldState`] (`Open | Closed`) and [`FoldOrigin`] (`Auto | User`). There
//!   is no pointer-hover or scroll-coupled "lingering" heuristic.
//! - **Scroll mode (`ScrollMode`)**: Explicit two-state machine (`Pinned` vs
//!   `Free { offset_y }`) so background syncs, streaming deltas, and fold
//!   toggles never snap a scrolled-up reader back to the bottom.
//! - **Stream phase (`StreamPhase`)**: Explicit separation of `Idle`,
//!   `Thinking { turn, text }`, and `Answering { turn, text }` so a live
//!   thinking trace never demotes an existing settled answer into a remark.
//! - **Approval queue (`ApprovalSummary`)**: Ordered pending permission cards
//!   with a clamped active index and keyboard-addressable `Allow` / `Deny`.
//! - **Command surface (`ThreadCommand`)**: Derived purely from machine state
//!   via [`ThreadMachine::available_commands`], consumed by both the desktop
//!   `CommandScopeStack` (`⌘K`) and the component-library inspector.
//!
//! # States
//!
//! ## Fold lifecycle
//! - A turn seen [`TurnLifecycle::Running`] starts `(Open, Auto)`.
//! - A turn arriving already [`TurnLifecycle::Ended`] starts `(Closed, Auto)`
//!   when it has an answer (or no work), or `(Open, Auto)` if it ended
//!   `Stopped | Failed | Lost` with work and an empty answer (the work trace is
//!   the user's output).
//! - On the one-shot transition from active to `Ended(Done)` with an answer,
//!   an `Auto` fold closes once; a `User` fold is never overridden.
//! - [`Action::ToggleFold`] flips **only** the targeted turn to `User` origin;
//!   no other turn's fold is ever modified.
//!
//! ## Scroll mode
//! - Starts [`ScrollMode::Pinned`].
//! - Upward user scroll, minimap jump, or prev/next turn navigation enters
//!   [`ScrollMode::Free`].
//! - Scrolling down to the bottom, clicking the jump pill, or sending a new
//!   message returns to [`ScrollMode::Pinned`].
//! - Async events (`SyncTurns`, `StreamThinking`, `StreamAnswer`, `TurnEnded`,
//!   `SyncApprovals`) and `ToggleFold` **never** flip `Free` back to `Pinned`.
//!
//! # Keyboard & commands
//!
//! [`ThreadMachine::available_commands`] returns the exact set of
//! [`ThreadCommand`]s currently applicable, in priority order:
//! `StopGeneration`, `SendQueuedNow`, `ApproveRequest`, `DenyRequest`,
//! `JumpToBottom`, `CollapseAllTraces`, `ExpandAllTraces`, `CopyLastReply`,
//! `PreviousTurn`, `NextTurn`, `OpenSessions`, `ImportLocalArtifacts`, and
//! `ToggleAutoAttachEmbeds`.
//!
//! # Invariants
//!
//! 1. **Fold isolation**: `ToggleFold(i)` changes `fold_state(i)` and leaves
//!    `fold_state(j)` identical for every `j != i`, regardless of lifecycle,
//!    cancellation, or scroll position.
//! 2. **User fold sovereignty**: Once a turn has [`FoldOrigin::User`], no
//!    subsequent `SyncTurns`, `Stream*`, `TurnEnded`, or scroll event alters
//!    its fold state (only explicit `ToggleFold`, `CollapseAllTraces`, or
//!    `ExpandAllTraces` may change it).
//! 3. **Free-scroll stability**: While in [`ScrollMode::Free`], non-navigation
//!    actions (`SyncTurns`, `Stream*`, `TurnEnded`, `ToggleFold`,
//!    `SyncApprovals`, `LayoutMeasured`) never transition to `Pinned`.
//! 4. **Cancel & thinking integrity**: Cancelling or ending a turn clears
//!    `StreamPhase` to `Idle`; a `Stopped | Failed | Lost` turn with work and
//!    no answer stays open if untouched; `StreamPhase::Thinking` never causes
//!    [`ThreadMachine::should_demote_answer_to_remark`] to return `true`.
//! 5. **Approval index bounds**: `selected_approval` is always `0` when the
//!    queue is empty and strictly `< approvals.len()` otherwise.

use std::collections::{HashMap, VecDeque};

/// Opaque 16-byte turn identifier matching `Uuid::into_bytes()` without
/// requiring a `uuid` crate dependency in `lb-ui`.
pub type TurnKey = [u8; 16];

/// Bounded number of recent transitions retained for the live inspector.
const MAX_HISTORY: usize = 64;

/// High-level terminal outcome of a thread turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TurnOutcome {
    Done,
    Stopped,
    Steered,
    Failed,
    Lost,
}

/// Lifecycle stage of a single turn in the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TurnLifecycle {
    Sending,
    Sent,
    Running,
    Quiet,
    Ended(TurnOutcome),
}

impl TurnLifecycle {
    /// True while the turn is actively executing on a harness.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Quiet)
    }

    /// True if the turn has reached a terminal state.
    pub fn is_ended(self) -> bool {
        matches!(self, Self::Ended(_))
    }

    /// Short display label for state inspectors.
    pub fn label(self) -> &'static str {
        match self {
            Self::Sending => "Sending",
            Self::Sent => "Sent",
            Self::Running => "Running",
            Self::Quiet => "Quiet",
            Self::Ended(TurnOutcome::Done) => "Done",
            Self::Ended(TurnOutcome::Stopped) => "Stopped",
            Self::Ended(TurnOutcome::Steered) => "Steered",
            Self::Ended(TurnOutcome::Failed) => "Failed",
            Self::Ended(TurnOutcome::Lost) => "Lost",
        }
    }
}

/// Whether a turn's work trace disclosure is expanded or collapsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldState {
    Open,
    Closed,
}

impl FoldState {
    pub fn is_open(self) -> bool {
        self == Self::Open
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Open => Self::Closed,
            Self::Closed => Self::Open,
        }
    }
}

/// Provenance of a turn's current [`FoldState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldOrigin {
    /// Set by lifecycle transitions (open while running, closed once on `Done`).
    Auto,
    /// Explicitly chosen by the user (`ToggleFold`, `CollapseAllTraces`, `ExpandAllTraces`).
    User,
}

/// Per-turn retained fold record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldEntry {
    pub state: FoldState,
    pub origin: FoldOrigin,
}

/// Explicit transcript scroll mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollMode {
    /// Following the newest line at the bottom of the transcript.
    Pinned,
    /// Detached at a user-chosen scroll offset; background updates never re-pin.
    Free { offset_y: f32 },
}

impl ScrollMode {
    pub fn is_pinned(self) -> bool {
        matches!(self, Self::Pinned)
    }

    pub fn offset_y(self) -> Option<f32> {
        match self {
            Self::Pinned => None,
            Self::Free { offset_y } => Some(offset_y),
        }
    }
}

/// Live streaming state for the currently active turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StreamPhase {
    #[default]
    Idle,
    /// Model is emitting reasoning / thinking text for `turn`.
    Thinking { turn: TurnKey, text: String },
    /// Model is emitting visible assistant prose for `turn`.
    Answering { turn: TurnKey, text: String },
}

impl StreamPhase {
    pub fn turn(&self) -> Option<TurnKey> {
        match self {
            Self::Idle => None,
            Self::Thinking { turn, .. } | Self::Answering { turn, .. } => Some(*turn),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Thinking { .. } => "Thinking",
            Self::Answering { .. } => "Answering",
        }
    }
}

/// Host-agnostic summary of a single turn synced into [`ThreadMachine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    pub key: TurnKey,
    pub lifecycle: TurnLifecycle,
    /// True if this turn has any work steps, thinking trace, or intermediate remarks.
    pub has_work: bool,
    /// True if this turn has non-empty settled assistant answer prose.
    pub has_answer: bool,
    /// True if this turn is queued behind an active turn and owned by this run.
    pub queued: bool,
}

/// Host-agnostic summary of a pending tool / permission approval card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalSummary {
    pub id: String,
    pub title: String,
    pub command_preview: Option<String>,
    pub supports_always: bool,
}

/// User decision on an [`ApprovalSummary`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApprovalDecision {
    Allow,
    AllowAlways,
    Deny,
}

/// Context-sensitive thread commands surfaced in `⌘K`, keymaps, and inspectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreadCommand {
    StopGeneration,
    SendQueuedNow,
    JumpToBottom,
    CollapseAllTraces,
    ExpandAllTraces,
    CopyLastReply,
    PreviousTurn,
    NextTurn,
    ApproveRequest,
    DenyRequest,
    OpenSessions,
    ImportLocalArtifacts,
    ToggleAutoAttachEmbeds,
}

impl ThreadCommand {
    pub fn label(self) -> &'static str {
        match self {
            Self::StopGeneration => "Stop Generation",
            Self::SendQueuedNow => "Send Queued Message Now",
            Self::JumpToBottom => "Jump to Latest Message",
            Self::CollapseAllTraces => "Collapse All Work Traces",
            Self::ExpandAllTraces => "Expand All Work Traces",
            Self::CopyLastReply => "Copy Last Assistant Reply",
            Self::PreviousTurn => "Previous Turn",
            Self::NextTurn => "Next Turn",
            Self::ApproveRequest => "Approve Tool Request",
            Self::DenyRequest => "Deny Tool Request",
            Self::OpenSessions => "Switch Session…",
            Self::ImportLocalArtifacts => "Import Local Artifacts…",
            Self::ToggleAutoAttachEmbeds => "Toggle Auto-Attach Embedded Files",
        }
    }
}

/// Host capabilities / document metadata that gate optional [`ThreadCommand`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadCapabilities {
    /// True when the active harness supports promoting a queued message with `Send now`.
    pub can_send_queued_now: bool,
    /// True when the thread has recorded harness sessions that can be browsed.
    pub has_sessions: bool,
    /// True when the thread references local filesystem paths eligible for artifact import.
    pub has_local_refs: bool,
    /// Current per-thread preference for auto-attaching embedded markdown images/files.
    pub auto_attach_embeds: bool,
}

impl Default for ThreadCapabilities {
    fn default() -> Self {
        Self {
            can_send_queued_now: true,
            has_sessions: false,
            has_local_refs: false,
            auto_attach_embeds: true,
        }
    }
}

/// Every user interaction and async result fed into [`ThreadMachine::apply`].
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Synchronize the ordered turn summaries (from disk log, live `Run`, or sync reload).
    SyncTurns(Vec<TurnSummary>),
    /// Synchronize host capabilities / preferences.
    SyncCapabilities(ThreadCapabilities),
    /// User submitted a new message from the composer.
    UserSend,
    /// User explicitly requested stopping the active turn.
    CancelRun,
    /// User clicked "Send now" on a queued message (`Some(turn)` delivers all
    /// queued messages up through `turn`; `None` delivers all queued messages).
    SendQueuedNow(Option<TurnKey>),
    /// User removed a queued message.
    UnsendTurn(TurnKey),
    /// Async harness stream chunk containing thinking / reasoning text.
    StreamThinking { turn: TurnKey, text: String },
    /// Async harness stream chunk containing assistant answer text.
    StreamAnswer { turn: TurnKey, text: String },
    /// Async harness cleared its live stream buffer (e.g. tool phase began).
    StreamClear,
    /// Async notification that a turn reached a terminal outcome.
    TurnEnded { turn: TurnKey, outcome: TurnOutcome, has_answer: bool },
    /// User clicked a turn's work-trace header to toggle its fold.
    ToggleFold(TurnKey),
    /// User invoked "Collapse All Work Traces".
    CollapseAllTraces,
    /// User invoked "Expand All Work Traces".
    ExpandAllTraces,
    /// User scrolled the transcript viewport (wheel, trackpad, touch drag, scrollbar).
    ///
    /// Convention matches `egui`: positive `delta_y` scrolls up toward older
    /// turns; negative `delta_y` scrolls down toward newer turns.
    ScrollUser { delta_y: f32, new_offset_y: f32, at_bottom: bool },
    /// User clicked the jump-to-bottom pill or ran `JumpToBottom`.
    JumpToBottom,
    /// User jumped to a specific turn via the minimap or Alt+scroll / prev-next.
    ScrollToTurn { turn: TurnKey, target_offset_y: f32 },
    /// Phase 2 layout reported the latest content height & scroll offset.
    ///
    /// Never flips [`ScrollMode::Free`] back to [`ScrollMode::Pinned`].
    LayoutMeasured { content_height: f32, viewport_height: f32, effective_scroll_y: f32 },
    /// Async approval queue arrived or changed.
    SyncApprovals(Vec<ApprovalSummary>),
    /// User selected a different card in the approval deck.
    SelectApproval(usize),
    /// User resolved an approval request.
    ResolveApproval { id: String, decision: ApprovalDecision },
    /// User or desktop chrome toggled auto-attach embedded files.
    SetAutoAttachEmbeds(bool),
    /// Dispatch a high-level [`ThreadCommand`] (from `⌘K`, keymap, or button).
    RunCommand(ThreadCommand),
}

impl Action {
    /// Concise human-readable description for the transition log.
    pub fn summary(&self) -> String {
        match self {
            Self::SyncTurns(t) => format!("SyncTurns({} turns)", t.len()),
            Self::SyncCapabilities(_) => "SyncCapabilities".into(),
            Self::UserSend => "UserSend".into(),
            Self::CancelRun => "CancelRun".into(),
            Self::SendQueuedNow(Some(k)) => format!("SendQueuedNow({:02x}{:02x})", k[0], k[1]),
            Self::SendQueuedNow(None) => "SendQueuedNow(all)".into(),
            Self::UnsendTurn(k) => format!("UnsendTurn({:02x}{:02x})", k[0], k[1]),
            Self::StreamThinking { turn, text } => {
                format!("StreamThinking({:02x}{:02x}, {}ch)", turn[0], turn[1], text.len())
            }
            Self::StreamAnswer { turn, text } => {
                format!("StreamAnswer({:02x}{:02x}, {}ch)", turn[0], turn[1], text.len())
            }
            Self::StreamClear => "StreamClear".into(),
            Self::TurnEnded { turn, outcome, has_answer } => format!(
                "TurnEnded({:02x}{:02x}, {outcome:?}, ans={has_answer})",
                turn[0], turn[1]
            ),
            Self::ToggleFold(k) => format!("ToggleFold({:02x}{:02x})", k[0], k[1]),
            Self::CollapseAllTraces => "CollapseAllTraces".into(),
            Self::ExpandAllTraces => "ExpandAllTraces".into(),
            Self::ScrollUser { delta_y, new_offset_y, at_bottom } => {
                format!("ScrollUser(dy={delta_y:.0}, y={new_offset_y:.0}, bot={at_bottom})")
            }
            Self::JumpToBottom => "JumpToBottom".into(),
            Self::ScrollToTurn { turn, target_offset_y } => {
                format!("ScrollToTurn({:02x}{:02x}, y={target_offset_y:.0})", turn[0], turn[1])
            }
            Self::LayoutMeasured { content_height, .. } => {
                format!("LayoutMeasured(h={content_height:.0})")
            }
            Self::SyncApprovals(a) => format!("SyncApprovals({})", a.len()),
            Self::SelectApproval(i) => format!("SelectApproval({i})"),
            Self::ResolveApproval { id, decision } => {
                format!("ResolveApproval({id}, {decision:?})")
            }
            Self::SetAutoAttachEmbeds(v) => format!("SetAutoAttachEmbeds({v})"),
            Self::RunCommand(cmd) => format!("RunCommand({cmd:?})"),
        }
    }
}

/// Host side-effects returned from [`ThreadMachine::apply`].
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    RequestRepaint,
    StopActiveRun,
    SendQueuedNow(Option<TurnKey>),
    UnsendTurn(TurnKey),
    ScrollToBottom,
    ScrollToOffset(f32),
    ScrollToTurn(TurnKey),
    CopyLastReply(TurnKey),
    ResolveApproval { id: String, decision: ApprovalDecision },
    OpenSessions,
    ImportLocalArtifacts,
    PersistAutoAttachEmbeds(bool),
}

/// Bounded log entry recorded on every [`ThreadMachine::apply`] call.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionRecord {
    pub seq: u64,
    pub action: String,
    pub effects: Vec<String>,
    pub scroll_pinned: bool,
    pub stream_phase: &'static str,
}

/// Pure, IO-free state machine governing a single thread surface.
#[derive(Clone, Debug)]
pub struct ThreadMachine {
    turns: Vec<TurnSummary>,
    last_lifecycles: HashMap<TurnKey, TurnLifecycle>,
    folds: HashMap<TurnKey, FoldEntry>,
    scroll_mode: ScrollMode,
    stream: StreamPhase,
    approvals: Vec<ApprovalSummary>,
    selected_approval: usize,
    focused_turn: Option<TurnKey>,
    capabilities: ThreadCapabilities,
    last_content_height: f32,
    last_viewport_height: f32,
    seq: u64,
    history: VecDeque<TransitionRecord>,
}

impl Default for ThreadMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadMachine {
    /// Creates an idle, bottom-pinned thread machine.
    pub fn new() -> Self {
        Self {
            turns: Vec::new(),
            last_lifecycles: HashMap::new(),
            folds: HashMap::new(),
            scroll_mode: ScrollMode::Pinned,
            stream: StreamPhase::Idle,
            approvals: Vec::new(),
            selected_approval: 0,
            focused_turn: None,
            capabilities: ThreadCapabilities::default(),
            last_content_height: 0.0,
            last_viewport_height: 0.0,
            seq: 0,
            history: VecDeque::with_capacity(MAX_HISTORY),
        }
    }

    /// Canonical Mermaid state diagram for docs, PRs, and the component library.
    pub fn state_diagram_mermaid() -> &'static str {
        r#"stateDiagram-v2
    state "ScrollMode" as Scroll {
        [*] --> Pinned
        Pinned --> Free: ScrollUser(up) / ScrollToTurn / PrevNext
        Free --> Pinned: ScrollUser(down && at_bottom) / JumpToBottom / UserSend
        Free --> Free: SyncTurns / Stream* / ToggleFold / TurnEnded
    }
    state "FoldState (per turn)" as Fold {
        [*] --> Open_Auto: Running
        [*] --> Closed_Auto: Arrived Ended(Done)
        Open_Auto --> Closed_Auto: Ended(Done) && has_answer
        Open_Auto --> Open_Auto: Ended(Stopped|Failed|Lost) && !has_answer
        Open_Auto --> Closed_User: ToggleFold(i)
        Closed_Auto --> Open_User: ToggleFold(i)
        Open_User --> Closed_User: ToggleFold(i)
        Closed_User --> Open_User: ToggleFold(i)
    }
    state "StreamPhase" as Stream {
        [*] --> Idle
        Idle --> Thinking: StreamThinking
        Idle --> Answering: StreamAnswer
        Thinking --> Answering: StreamAnswer
        Answering --> Thinking: StreamThinking
        Thinking --> Idle: StreamClear / TurnEnded / CancelRun
        Answering --> Idle: StreamClear / TurnEnded / CancelRun
    }"#
    }

    /// Applies one [`Action`] deterministically and returns host [`Effect`]s.
    pub fn apply(&mut self, action: Action) -> Vec<Effect> {
        let action_summary = action.summary();
        let mut effects = Vec::new();
        self.apply_inner(action, &mut effects);

        // Enforce structural approval-index invariant on every transition.
        self.clamp_selected_approval();

        self.seq = self.seq.saturating_add(1);
        if self.history.len() == MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(TransitionRecord {
            seq: self.seq,
            action: action_summary,
            effects: effects.iter().map(|e| format!("{e:?}")).collect(),
            scroll_pinned: self.scroll_mode.is_pinned(),
            stream_phase: self.stream.label(),
        });

        effects
    }

    /// Convenience wrapper for dispatching a [`ThreadCommand`].
    pub fn apply_command(&mut self, cmd: ThreadCommand) -> Vec<Effect> {
        self.apply(Action::RunCommand(cmd))
    }

    fn apply_inner(&mut self, action: Action, effects: &mut Vec<Effect>) {
        match action {
            Action::SyncTurns(turns) => {
                self.sync_turns(turns);
            }
            Action::SyncCapabilities(caps) => {
                self.capabilities = caps;
            }
            Action::UserSend => {
                self.scroll_mode = ScrollMode::Pinned;
                self.focused_turn = None;
                effects.push(Effect::ScrollToBottom);
                effects.push(Effect::RequestRepaint);
            }
            Action::CancelRun => {
                self.stream = StreamPhase::Idle;
                effects.push(Effect::StopActiveRun);
                effects.push(Effect::RequestRepaint);
            }
            Action::SendQueuedNow(until) => {
                if self.queued_count() > 0 && self.capabilities.can_send_queued_now {
                    effects.push(Effect::SendQueuedNow(until));
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::UnsendTurn(key) => {
                effects.push(Effect::UnsendTurn(key));
                effects.push(Effect::RequestRepaint);
            }
            Action::StreamThinking { turn, text } => {
                if text.trim().is_empty() {
                    if self.stream.turn() == Some(turn) {
                        self.stream = StreamPhase::Idle;
                    }
                } else {
                    self.stream = StreamPhase::Thinking { turn, text };
                    // Ensure a running turn with fresh thinking defaults to open unless
                    // the user explicitly folded it.
                    self.folds
                        .entry(turn)
                        .or_insert(FoldEntry { state: FoldState::Open, origin: FoldOrigin::Auto });
                }
                effects.push(Effect::RequestRepaint);
            }
            Action::StreamAnswer { turn, text } => {
                if text.trim().is_empty() {
                    if self.stream.turn() == Some(turn) {
                        self.stream = StreamPhase::Idle;
                    }
                } else {
                    self.stream = StreamPhase::Answering { turn, text };
                }
                effects.push(Effect::RequestRepaint);
            }
            Action::StreamClear => {
                if self.stream != StreamPhase::Idle {
                    self.stream = StreamPhase::Idle;
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::TurnEnded { turn, outcome, has_answer } => {
                if self.stream.turn() == Some(turn) {
                    self.stream = StreamPhase::Idle;
                }
                let has_work = self
                    .turns
                    .iter()
                    .find(|t| t.key == turn)
                    .is_some_and(|t| t.has_work);
                if let Some(t) = self.turns.iter_mut().find(|t| t.key == turn) {
                    t.lifecycle = TurnLifecycle::Ended(outcome);
                    t.has_answer |= has_answer;
                }
                self.apply_turn_ended_fold(turn, outcome, has_answer, has_work);
                self.last_lifecycles.insert(turn, TurnLifecycle::Ended(outcome));
                effects.push(Effect::RequestRepaint);
            }
            Action::ToggleFold(key) => {
                let current = self.fold_state(key);
                self.folds.insert(
                    key,
                    FoldEntry { state: current.toggled(), origin: FoldOrigin::User },
                );
                effects.push(Effect::RequestRepaint);
            }
            Action::CollapseAllTraces => {
                let mut changed = false;
                for t in &self.turns {
                    if t.has_work {
                        let next = FoldEntry { state: FoldState::Closed, origin: FoldOrigin::User };
                        if self.folds.insert(t.key, next) != Some(next) {
                            changed = true;
                        }
                    }
                }
                if changed {
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::ExpandAllTraces => {
                let mut changed = false;
                for t in &self.turns {
                    if t.has_work {
                        let next = FoldEntry { state: FoldState::Open, origin: FoldOrigin::User };
                        if self.folds.insert(t.key, next) != Some(next) {
                            changed = true;
                        }
                    }
                }
                if changed {
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::ScrollUser { delta_y, new_offset_y, at_bottom } => {
                let clamped = new_offset_y.max(0.0);
                if delta_y > 0.0 || !at_bottom {
                    self.scroll_mode = ScrollMode::Free { offset_y: clamped };
                    effects.push(Effect::ScrollToOffset(clamped));
                } else if delta_y < 0.0 && at_bottom {
                    self.scroll_mode = ScrollMode::Pinned;
                    self.focused_turn = None;
                    effects.push(Effect::ScrollToBottom);
                }
                effects.push(Effect::RequestRepaint);
            }
            Action::JumpToBottom => {
                self.scroll_mode = ScrollMode::Pinned;
                self.focused_turn = None;
                effects.push(Effect::ScrollToBottom);
                effects.push(Effect::RequestRepaint);
            }
            Action::ScrollToTurn { turn, target_offset_y } => {
                let y = target_offset_y.max(0.0);
                self.scroll_mode = ScrollMode::Free { offset_y: y };
                self.focused_turn = Some(turn);
                effects.push(Effect::ScrollToTurn(turn));
                effects.push(Effect::ScrollToOffset(y));
                effects.push(Effect::RequestRepaint);
            }
            Action::LayoutMeasured { content_height, viewport_height, effective_scroll_y } => {
                self.last_content_height = content_height.max(0.0);
                self.last_viewport_height = viewport_height.max(0.0);
                // NEVER flip `Free` -> `Pinned` on a layout update. Only clamp the
                // recorded free offset if content shrank underneath it.
                if let ScrollMode::Free { offset_y } = &mut self.scroll_mode {
                    *offset_y = effective_scroll_y.max(0.0);
                }
            }
            Action::SyncApprovals(approvals) => {
                self.approvals = approvals;
                self.clamp_selected_approval();
            }
            Action::SelectApproval(idx) => {
                if !self.approvals.is_empty() {
                    self.selected_approval = idx.min(self.approvals.len() - 1);
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::ResolveApproval { id, decision } => {
                if let Some(pos) = self.approvals.iter().position(|a| a.id == id) {
                    self.approvals.remove(pos);
                    self.clamp_selected_approval();
                    effects.push(Effect::ResolveApproval { id, decision });
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::SetAutoAttachEmbeds(enabled) => {
                if self.capabilities.auto_attach_embeds != enabled {
                    self.capabilities.auto_attach_embeds = enabled;
                    effects.push(Effect::PersistAutoAttachEmbeds(enabled));
                    effects.push(Effect::RequestRepaint);
                }
            }
            Action::RunCommand(cmd) => self.run_command(cmd, effects),
        }
    }

    fn sync_turns(&mut self, turns: Vec<TurnSummary>) {
        // Prune fold/lifecycle entries for turns that no longer exist (e.g. removed queued msg).
        let live_keys: Vec<TurnKey> = turns.iter().map(|t| t.key).collect();
        self.folds.retain(|k, _| live_keys.contains(k));
        self.last_lifecycles.retain(|k, _| live_keys.contains(k));
        if let Some(ft) = self.focused_turn {
            if !live_keys.contains(&ft) {
                self.focused_turn = None;
            }
        }

        for turn in &turns {
            let prev = self.last_lifecycles.get(&turn.key).copied();
            match (prev, turn.lifecycle) {
                // First time seeing this turn.
                (None, TurnLifecycle::Running | TurnLifecycle::Quiet) => {
                    self.folds.entry(turn.key).or_insert(FoldEntry {
                        state: FoldState::Open,
                        origin: FoldOrigin::Auto,
                    });
                }
                (None, TurnLifecycle::Ended(outcome)) => {
                    // A turn that arrives already ended (from disk / sync reload) starts closed
                    // unless it ended abnormally with work and no answer.
                    let state =
                        if is_abnormal_empty_end(outcome, turn.has_answer, turn.has_work) {
                            FoldState::Open
                        } else {
                            FoldState::Closed
                        };
                    self.folds
                        .entry(turn.key)
                        .or_insert(FoldEntry { state, origin: FoldOrigin::Auto });
                }
                (None, TurnLifecycle::Sending | TurnLifecycle::Sent) => {}
                // Transition into Running/Quiet from Sent/Sending: open automatically unless
                // the user already made an explicit choice.
                (
                    Some(TurnLifecycle::Sending | TurnLifecycle::Sent),
                    TurnLifecycle::Running | TurnLifecycle::Quiet,
                ) => match self.folds.get_mut(&turn.key) {
                    Some(entry) if entry.origin == FoldOrigin::User => {}
                    _ => {
                        self.folds.insert(
                            turn.key,
                            FoldEntry { state: FoldState::Open, origin: FoldOrigin::Auto },
                        );
                    }
                },
                // One-shot transition from non-ended to Ended.
                (Some(prev_lc), TurnLifecycle::Ended(outcome)) if !prev_lc.is_ended() => {
                    self.apply_turn_ended_fold(turn.key, outcome, turn.has_answer, turn.has_work);
                }
                // Same lifecycle (or Ended -> Ended): NEVER override fold state!
                _ => {}
            }
            self.last_lifecycles.insert(turn.key, turn.lifecycle);
        }

        // If the streaming turn is no longer active in the synced snapshot, clear stream phase.
        if let Some(stream_turn) = self.stream.turn() {
            let still_active = turns
                .iter()
                .any(|t| t.key == stream_turn && t.lifecycle.is_active());
            if !still_active {
                self.stream = StreamPhase::Idle;
            }
        }

        self.turns = turns;
    }

    fn apply_turn_ended_fold(
        &mut self,
        turn: TurnKey,
        outcome: TurnOutcome,
        has_answer: bool,
        has_work: bool,
    ) {
        if let Some(existing) = self.folds.get(&turn) {
            if existing.origin == FoldOrigin::User {
                // User sovereignty: never override an explicit toggle.
                return;
            }
        }
        let next_state = if is_abnormal_empty_end(outcome, has_answer, has_work) {
            // Cancelled / failed / lost turn with no answer keeps its trace open so
            // the user isn't left staring at an empty collapsed stub.
            FoldState::Open
        } else {
            FoldState::Closed
        };
        self.folds
            .insert(turn, FoldEntry { state: next_state, origin: FoldOrigin::Auto });
    }

    fn run_command(&mut self, cmd: ThreadCommand, effects: &mut Vec<Effect>) {
        match cmd {
            ThreadCommand::StopGeneration => {
                if self.is_busy() {
                    self.apply_inner(Action::CancelRun, effects);
                }
            }
            ThreadCommand::SendQueuedNow => {
                self.apply_inner(Action::SendQueuedNow(None), effects);
            }
            ThreadCommand::JumpToBottom => {
                if !self.turns.is_empty() {
                    self.apply_inner(Action::JumpToBottom, effects);
                }
            }
            ThreadCommand::CollapseAllTraces => {
                self.apply_inner(Action::CollapseAllTraces, effects);
            }
            ThreadCommand::ExpandAllTraces => {
                self.apply_inner(Action::ExpandAllTraces, effects);
            }
            ThreadCommand::CopyLastReply => {
                if let Some(turn) = self.turns.iter().rev().find(|t| t.has_answer) {
                    effects.push(Effect::CopyLastReply(turn.key));
                }
            }
            ThreadCommand::PreviousTurn => {
                if self.turns.len() > 1 {
                    let cur_idx = self
                        .focused_turn
                        .and_then(|k| self.turns.iter().position(|t| t.key == k))
                        .unwrap_or(self.turns.len() - 1);
                    let target_idx = cur_idx.saturating_sub(1);
                    let target = self.turns[target_idx].key;
                    self.scroll_mode =
                        ScrollMode::Free { offset_y: self.scroll_mode.offset_y().unwrap_or(0.0) };
                    self.focused_turn = Some(target);
                    effects.push(Effect::ScrollToTurn(target));
                    effects.push(Effect::RequestRepaint);
                }
            }
            ThreadCommand::NextTurn => {
                if self.turns.len() > 1 {
                    let cur_idx = self
                        .focused_turn
                        .and_then(|k| self.turns.iter().position(|t| t.key == k))
                        .unwrap_or(0);
                    let target_idx = (cur_idx + 1).min(self.turns.len() - 1);
                    let target = self.turns[target_idx].key;
                    self.scroll_mode =
                        ScrollMode::Free { offset_y: self.scroll_mode.offset_y().unwrap_or(0.0) };
                    self.focused_turn = Some(target);
                    effects.push(Effect::ScrollToTurn(target));
                    effects.push(Effect::RequestRepaint);
                }
            }
            ThreadCommand::ApproveRequest => {
                if let Some(app) = self.approvals.get(self.selected_approval).cloned() {
                    self.apply_inner(
                        Action::ResolveApproval { id: app.id, decision: ApprovalDecision::Allow },
                        effects,
                    );
                }
            }
            ThreadCommand::DenyRequest => {
                if let Some(app) = self.approvals.get(self.selected_approval).cloned() {
                    self.apply_inner(
                        Action::ResolveApproval { id: app.id, decision: ApprovalDecision::Deny },
                        effects,
                    );
                }
            }
            ThreadCommand::OpenSessions => {
                if self.capabilities.has_sessions {
                    effects.push(Effect::OpenSessions);
                }
            }
            ThreadCommand::ImportLocalArtifacts => {
                if self.capabilities.has_local_refs {
                    effects.push(Effect::ImportLocalArtifacts);
                }
            }
            ThreadCommand::ToggleAutoAttachEmbeds => {
                let next = !self.capabilities.auto_attach_embeds;
                self.apply_inner(Action::SetAutoAttachEmbeds(next), effects);
            }
        }
    }

    fn clamp_selected_approval(&mut self) {
        if self.approvals.is_empty() {
            self.selected_approval = 0;
        } else {
            self.selected_approval = self.selected_approval.min(self.approvals.len() - 1);
        }
    }

    // -------------------------------------------------------------------------
    // Queries (pure, `&self`)
    // -------------------------------------------------------------------------

    /// Ordered turn summaries currently known to the machine.
    pub fn turns(&self) -> &[TurnSummary] {
        &self.turns
    }

    /// Current scroll mode (`Pinned` or `Free { offset_y }`).
    pub fn scroll_mode(&self) -> ScrollMode {
        self.scroll_mode
    }

    /// True when the viewport is pinned to follow the newest line.
    pub fn is_pinned(&self) -> bool {
        self.scroll_mode.is_pinned()
    }

    /// Current live stream phase (`Idle`, `Thinking`, or `Answering`).
    pub fn stream_phase(&self) -> &StreamPhase {
        &self.stream
    }

    /// Active thinking text for `turn`, if the machine is currently in
    /// [`StreamPhase::Thinking`] for `turn`.
    pub fn active_thought(&self, turn: TurnKey) -> Option<&str> {
        match &self.stream {
            StreamPhase::Thinking { turn: t, text } if *t == turn && !text.trim().is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        }
    }

    /// Active answer stream text for `turn`, if the machine is currently in
    /// [`StreamPhase::Answering`] for `turn`.
    pub fn active_answer_stream(&self, turn: TurnKey) -> Option<&str> {
        match &self.stream {
            StreamPhase::Answering { turn: t, text } if *t == turn && !text.trim().is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        }
    }

    /// True ONLY when `turn` already has settled answer prose AND new
    /// non-thinking answer text is streaming (never true during `Thinking`!).
    pub fn should_demote_answer_to_remark(
        &self,
        turn: TurnKey,
        has_settled_answer: bool,
    ) -> bool {
        has_settled_answer && self.active_answer_stream(turn).is_some()
    }

    /// Current fold entry for `turn`, if tracked.
    pub fn fold_entry(&self, turn: TurnKey) -> Option<FoldEntry> {
        self.folds.get(&turn).copied()
    }

    /// Effective fold state for `turn` (defaults to `Closed` for unknown turns).
    pub fn fold_state(&self, turn: TurnKey) -> FoldState {
        self.folds.get(&turn).map_or(FoldState::Closed, |e| e.state)
    }

    /// True if `turn`'s work trace is currently open.
    pub fn is_trace_open(&self, turn: TurnKey) -> bool {
        self.fold_state(turn).is_open()
    }

    /// True when any turn is actively running.
    pub fn is_busy(&self) -> bool {
        self.turns.iter().any(|t| t.lifecycle == TurnLifecycle::Running)
    }

    /// Number of queued messages waiting behind an active turn.
    pub fn queued_count(&self) -> usize {
        self.turns.iter().filter(|t| t.queued).count()
    }

    /// Pending approval cards in queue order.
    pub fn approvals(&self) -> &[ApprovalSummary] {
        &self.approvals
    }

    /// Index of the currently selected approval card (always in-bounds when non-empty).
    pub fn selected_approval(&self) -> usize {
        self.selected_approval
    }

    /// Currently focused turn from minimap/keyboard navigation, if any.
    pub fn focused_turn(&self) -> Option<TurnKey> {
        self.focused_turn
    }

    /// Current host capabilities / preferences.
    pub fn capabilities(&self) -> ThreadCapabilities {
        self.capabilities
    }

    /// Most recent transitions (oldest first, bounded to `MAX_HISTORY`).
    pub fn history(&self) -> &VecDeque<TransitionRecord> {
        &self.history
    }

    /// Total number of `apply` calls processed by this machine.
    pub fn transition_count(&self) -> u64 {
        self.seq
    }

    /// Derives the exact set of currently applicable [`ThreadCommand`]s in priority order.
    pub fn available_commands(&self) -> Vec<ThreadCommand> {
        let mut out = Vec::new();
        if self.is_busy() {
            out.push(ThreadCommand::StopGeneration);
        }
        if self.queued_count() > 0 && self.capabilities.can_send_queued_now {
            out.push(ThreadCommand::SendQueuedNow);
        }
        if !self.approvals.is_empty() {
            out.push(ThreadCommand::ApproveRequest);
            out.push(ThreadCommand::DenyRequest);
        }
        if !self.is_pinned() && !self.turns.is_empty() {
            out.push(ThreadCommand::JumpToBottom);
        }
        let any_open_trace = self
            .turns
            .iter()
            .any(|t| t.has_work && self.fold_state(t.key) == FoldState::Open);
        let any_closed_trace = self
            .turns
            .iter()
            .any(|t| t.has_work && self.fold_state(t.key) == FoldState::Closed);
        if any_open_trace {
            out.push(ThreadCommand::CollapseAllTraces);
        }
        if any_closed_trace {
            out.push(ThreadCommand::ExpandAllTraces);
        }
        if self.turns.iter().any(|t| t.has_answer) {
            out.push(ThreadCommand::CopyLastReply);
        }
        if self.turns.len() > 1 {
            out.push(ThreadCommand::PreviousTurn);
            out.push(ThreadCommand::NextTurn);
        }
        if self.capabilities.has_sessions {
            out.push(ThreadCommand::OpenSessions);
        }
        if self.capabilities.has_local_refs {
            out.push(ThreadCommand::ImportLocalArtifacts);
        }
        out.push(ThreadCommand::ToggleAutoAttachEmbeds);
        out
    }
}

fn is_abnormal_empty_end(outcome: TurnOutcome, has_answer: bool, has_work: bool) -> bool {
    matches!(outcome, TurnOutcome::Stopped | TurnOutcome::Failed | TurnOutcome::Lost)
        && !has_answer
        && has_work
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> TurnKey {
        [n; 16]
    }

    fn turn(n: u8, lifecycle: TurnLifecycle, has_work: bool, has_answer: bool) -> TurnSummary {
        TurnSummary { key: key(n), lifecycle, has_work, has_answer, queued: false }
    }

    #[test]
    fn cancelled_turn_fold_isolated_from_other_turns_and_scroll() {
        let mut m = ThreadMachine::new();
        m.apply(Action::SyncTurns(vec![
            turn(1, TurnLifecycle::Ended(TurnOutcome::Done), true, true),
            turn(2, TurnLifecycle::Running, true, false),
        ]));
        assert_eq!(m.fold_state(key(1)), FoldState::Closed);
        assert_eq!(m.fold_state(key(2)), FoldState::Open);

        // Cancel turn 2 with work and no answer: stays Open (Auto).
        m.apply(Action::TurnEnded {
            turn: key(2),
            outcome: TurnOutcome::Stopped,
            has_answer: false,
        });
        assert_eq!(m.fold_state(key(2)), FoldState::Open);
        assert_eq!(m.fold_state(key(1)), FoldState::Closed);

        // User scrolls up (Free), then toggles turn 1 open, then toggles turn 1 closed.
        // Turn 2 must NEVER be affected!
        m.apply(Action::ScrollUser { delta_y: 80.0, new_offset_y: 120.0, at_bottom: false });
        assert!(!m.is_pinned());

        m.apply(Action::ToggleFold(key(1)));
        assert_eq!(m.fold_state(key(1)), FoldState::Open);
        assert_eq!(m.fold_state(key(2)), FoldState::Open);

        // Jump to bottom (Pinned) — MUST NOT collapse turn 2 either!
        m.apply(Action::JumpToBottom);
        assert!(m.is_pinned());
        assert_eq!(m.fold_state(key(2)), FoldState::Open);

        // Explicit toggle on turn 2 closes ONLY turn 2.
        m.apply(Action::ToggleFold(key(2)));
        assert_eq!(m.fold_state(key(2)), FoldState::Closed);
        assert_eq!(m.fold_state(key(1)), FoldState::Open);
    }

    #[test]
    fn user_fold_choice_survives_running_to_done_and_sync_reloads() {
        let mut m = ThreadMachine::new();
        m.apply(Action::SyncTurns(vec![turn(1, TurnLifecycle::Running, true, false)]));
        assert_eq!(m.fold_state(key(1)), FoldState::Open);

        // User explicitly collapses while running.
        m.apply(Action::ToggleFold(key(1)));
        assert_eq!(
            m.fold_entry(key(1)),
            Some(FoldEntry { state: FoldState::Closed, origin: FoldOrigin::User })
        );

        // Turn ends (Stopped, empty answer) — user choice MUST win.
        m.apply(Action::TurnEnded {
            turn: key(1),
            outcome: TurnOutcome::Stopped,
            has_answer: false,
        });
        assert_eq!(m.fold_state(key(1)), FoldState::Closed);

        // Now turn 2 is pinned Open by user while running; Done must NOT auto-fold it.
        m.apply(Action::SyncTurns(vec![
            turn(1, TurnLifecycle::Ended(TurnOutcome::Stopped), true, false),
            turn(2, TurnLifecycle::Running, true, false),
        ]));
        m.apply(Action::ToggleFold(key(2))); // Closed (User)
        m.apply(Action::ToggleFold(key(2))); // Open (User)
        m.apply(Action::TurnEnded {
            turn: key(2),
            outcome: TurnOutcome::Done,
            has_answer: true,
        });
        assert_eq!(m.fold_state(key(2)), FoldState::Open);
    }

    #[test]
    fn thinking_stream_never_demotes_settled_answer_into_remark() {
        let mut m = ThreadMachine::new();
        m.apply(Action::SyncTurns(vec![turn(1, TurnLifecycle::Running, true, true)]));
        m.apply(Action::StreamThinking { turn: key(1), text: "pondering next tool...".into() });
        assert_eq!(m.active_thought(key(1)), Some("pondering next tool..."));
        assert_eq!(m.active_answer_stream(key(1)), None);
        assert!(!m.should_demote_answer_to_remark(key(1), true));

        m.apply(Action::StreamAnswer { turn: key(1), text: "Here is the final answer.".into() });
        assert_eq!(m.active_thought(key(1)), None);
        assert_eq!(m.active_answer_stream(key(1)), Some("Here is the final answer."));
        assert!(m.should_demote_answer_to_remark(key(1), true));

        m.apply(Action::CancelRun);
        assert_eq!(*m.stream_phase(), StreamPhase::Idle);
        assert!(!m.should_demote_answer_to_remark(key(1), true));
    }

    #[test]
    fn free_scroll_never_snaps_back_on_async_events() {
        let mut m = ThreadMachine::new();
        m.apply(Action::SyncTurns(vec![turn(1, TurnLifecycle::Running, true, false)]));
        m.apply(Action::ScrollUser { delta_y: 40.0, new_offset_y: 250.0, at_bottom: false });
        assert_eq!(m.scroll_mode(), ScrollMode::Free { offset_y: 250.0 });

        m.apply(Action::StreamThinking { turn: key(1), text: "thinking".into() });
        m.apply(Action::StreamAnswer { turn: key(1), text: "answering".into() });
        m.apply(Action::ToggleFold(key(1)));
        m.apply(Action::TurnEnded {
            turn: key(1),
            outcome: TurnOutcome::Done,
            has_answer: true,
        });
        m.apply(Action::LayoutMeasured {
            content_height: 1800.0,
            viewport_height: 600.0,
            effective_scroll_y: 250.0,
        });
        assert_eq!(m.scroll_mode(), ScrollMode::Free { offset_y: 250.0 });
        assert!(m.available_commands().contains(&ThreadCommand::JumpToBottom));

        // Explicit JumpToBottom returns to Pinned.
        m.apply(Action::JumpToBottom);
        assert_eq!(m.scroll_mode(), ScrollMode::Pinned);
        assert!(!m.available_commands().contains(&ThreadCommand::JumpToBottom));
    }

    #[test]
    fn available_commands_tracks_state_accurately() {
        let mut m = ThreadMachine::new();
        assert_eq!(m.available_commands(), vec![ThreadCommand::ToggleAutoAttachEmbeds]);

        m.apply(Action::SyncCapabilities(ThreadCapabilities {
            can_send_queued_now: true,
            has_sessions: true,
            has_local_refs: true,
            auto_attach_embeds: false,
        }));
        m.apply(Action::SyncTurns(vec![
            turn(1, TurnLifecycle::Ended(TurnOutcome::Done), true, true),
            TurnSummary {
                key: key(2),
                lifecycle: TurnLifecycle::Running,
                has_work: true,
                has_answer: false,
                queued: false,
            },
            TurnSummary {
                key: key(3),
                lifecycle: TurnLifecycle::Sent,
                has_work: false,
                has_answer: false,
                queued: true,
            },
        ]));
        m.apply(Action::SyncApprovals(vec![ApprovalSummary {
            id: "a1".into(),
            title: "Run cargo test".into(),
            command_preview: Some("cargo test".into()),
            supports_always: true,
        }]));
        m.apply(Action::ScrollUser { delta_y: 20.0, new_offset_y: 100.0, at_bottom: false });

        let cmds = m.available_commands();
        assert!(cmds.contains(&ThreadCommand::StopGeneration));
        assert!(cmds.contains(&ThreadCommand::SendQueuedNow));
        assert!(cmds.contains(&ThreadCommand::ApproveRequest));
        assert!(cmds.contains(&ThreadCommand::DenyRequest));
        assert!(cmds.contains(&ThreadCommand::JumpToBottom));
        assert!(cmds.contains(&ThreadCommand::CollapseAllTraces));
        assert!(cmds.contains(&ThreadCommand::ExpandAllTraces));
        assert!(cmds.contains(&ThreadCommand::CopyLastReply));
        assert!(cmds.contains(&ThreadCommand::PreviousTurn));
        assert!(cmds.contains(&ThreadCommand::NextTurn));
        assert!(cmds.contains(&ThreadCommand::OpenSessions));
        assert!(cmds.contains(&ThreadCommand::ImportLocalArtifacts));
        assert!(cmds.contains(&ThreadCommand::ToggleAutoAttachEmbeds));

        // Executing ToggleAutoAttachEmbeds flips preference and emits PersistAutoAttachEmbeds.
        let fx = m.apply_command(ThreadCommand::ToggleAutoAttachEmbeds);
        assert!(m.capabilities().auto_attach_embeds);
        assert!(fx.contains(&Effect::PersistAutoAttachEmbeds(true)));
    }

    #[test]
    fn state_diagram_is_valid_mermaid() {
        let m = ThreadMachine::state_diagram_mermaid();
        assert!(m.starts_with("stateDiagram-v2"));
        assert!(m.contains("Pinned --> Free"));
        assert!(m.contains("Open_Auto --> Closed_Auto"));
    }

    /// Deterministic PRNG (xorshift64*) for 2,000-seed invariant verification inside `lb-ui`.
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545F4914F6CDD1D)
        }
        fn usize(&mut self, max: usize) -> usize {
            if max == 0 { 0 } else { (self.next_u64() as usize) % max }
        }
        fn bool(&mut self) -> bool {
            (self.next_u64() & 1) == 1
        }
    }

    #[test]
    fn randomized_invariants_across_2000_seeds() {
        for seed in 1..=2000u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut m = ThreadMachine::new();
            let mut turn_count = 1 + rng.usize(5);
            let mut summaries: Vec<TurnSummary> = (0..turn_count)
                .map(|i| {
                    let lc = if i + 1 == turn_count {
                        TurnLifecycle::Running
                    } else {
                        TurnLifecycle::Ended(TurnOutcome::Done)
                    };
                    turn(i as u8 + 1, lc, rng.bool(), lc.is_ended())
                })
                .collect();
            m.apply(Action::SyncTurns(summaries.clone()));

            for _step in 0..40 {
                let prev_scroll = m.scroll_mode();
                let prev_folds: Vec<(TurnKey, FoldState, Option<FoldEntry>)> = summaries
                    .iter()
                    .map(|t| (t.key, m.fold_state(t.key), m.fold_entry(t.key)))
                    .collect();

                let op = rng.usize(12);
                match op {
                    0 => {
                        // ToggleFold on random turn: STRICT isolation check.
                        let idx = rng.usize(summaries.len());
                        let target = summaries[idx].key;
                        let before = m.fold_state(target);
                        m.apply(Action::ToggleFold(target));
                        assert_eq!(m.fold_state(target), before.toggled(), "seed {seed}");
                        assert_eq!(
                            m.fold_entry(target).map(|e| e.origin),
                            Some(FoldOrigin::User),
                            "seed {seed}"
                        );
                        for &(k, st, _) in &prev_folds {
                            if k != target {
                                assert_eq!(
                                    m.fold_state(k),
                                    st,
                                    "seed {seed}: ToggleFold leaked across turns"
                                );
                            }
                        }
                        if !prev_scroll.is_pinned() {
                            assert!(
                                !m.is_pinned(),
                                "seed {seed}: ToggleFold snapped Free -> Pinned"
                            );
                        }
                    }
                    1 => {
                        // Scroll up or down.
                        let up = rng.bool();
                        let off = (rng.usize(800)) as f32;
                        let at_bottom = !up && rng.bool();
                        m.apply(Action::ScrollUser {
                            delta_y: if up { 32.0 } else { -32.0 },
                            new_offset_y: off,
                            at_bottom,
                        });
                        if up {
                            assert!(!m.is_pinned(), "seed {seed}: upward scroll stayed pinned");
                        }
                        // Scroll MUST NEVER change any turn's fold!
                        for &(k, st, _) in &prev_folds {
                            assert_eq!(m.fold_state(k), st, "seed {seed}: scroll changed fold");
                        }
                    }
                    2 => {
                        let idx = rng.usize(summaries.len());
                        let target = summaries[idx].key;
                        let txt = if rng.bool() { "reasoning step".into() } else { String::new() };
                        m.apply(Action::StreamThinking { turn: target, text: txt });
                        // Thinking NEVER demotes settled answer.
                        assert!(
                            !m.should_demote_answer_to_remark(target, true),
                            "seed {seed}: Thinking demoted answer"
                        );
                        if !prev_scroll.is_pinned() {
                            assert!(!m.is_pinned(), "seed {seed}: Thinking snapped Free -> Pinned");
                        }
                    }
                    3 => {
                        let idx = rng.usize(summaries.len());
                        let target = summaries[idx].key;
                        m.apply(Action::StreamAnswer {
                            turn: target,
                            text: "streaming prose".into(),
                        });
                        if !prev_scroll.is_pinned() {
                            assert!(
                                !m.is_pinned(),
                                "seed {seed}: StreamAnswer snapped Free -> Pinned"
                            );
                        }
                    }
                    4 => {
                        let idx = rng.usize(summaries.len());
                        let target = summaries[idx].key;
                        let outcome = match rng.usize(5) {
                            0 => TurnOutcome::Done,
                            1 => TurnOutcome::Stopped,
                            2 => TurnOutcome::Steered,
                            3 => TurnOutcome::Failed,
                            _ => TurnOutcome::Lost,
                        };
                        let has_answer = rng.bool();
                        summaries[idx].lifecycle = TurnLifecycle::Ended(outcome);
                        summaries[idx].has_answer |= has_answer;
                        let prev_entry = m.fold_entry(target);
                        m.apply(Action::TurnEnded { turn: target, outcome, has_answer });
                        if let Some(pe) = prev_entry {
                            if pe.origin == FoldOrigin::User {
                                assert_eq!(
                                    m.fold_state(target),
                                    pe.state,
                                    "seed {seed}: TurnEnded overrode User fold"
                                );
                            }
                        }
                        if !prev_scroll.is_pinned() {
                            assert!(
                                !m.is_pinned(),
                                "seed {seed}: TurnEnded snapped Free -> Pinned"
                            );
                        }
                    }
                    5 => {
                        // Sync reload (possibly adding a turn).
                        if summaries.len() < 8 && rng.bool() {
                            turn_count += 1;
                            summaries.push(turn(
                                turn_count as u8,
                                TurnLifecycle::Running,
                                true,
                                false,
                            ));
                        }
                        m.apply(Action::SyncTurns(summaries.clone()));
                        for &(k, st, prev_entry) in &prev_folds {
                            if prev_entry.is_some_and(|e| e.origin == FoldOrigin::User) {
                                assert_eq!(
                                    m.fold_state(k),
                                    st,
                                    "seed {seed}: SyncTurns overrode User fold"
                                );
                            }
                        }
                        if !prev_scroll.is_pinned() {
                            assert!(
                                !m.is_pinned(),
                                "seed {seed}: SyncTurns snapped Free -> Pinned"
                            );
                        }
                    }
                    6 => {
                        m.apply(Action::CancelRun);
                        assert_eq!(
                            *m.stream_phase(),
                            StreamPhase::Idle,
                            "seed {seed}: CancelRun left stream active"
                        );
                    }
                    7 => {
                        let n_app = rng.usize(4);
                        let apps = (0..n_app)
                            .map(|i| ApprovalSummary {
                                id: format!("app-{i}"),
                                title: format!("Run cmd {i}"),
                                command_preview: Some("echo hi".into()),
                                supports_always: true,
                            })
                            .collect();
                        m.apply(Action::SyncApprovals(apps));
                    }
                    8 => {
                        if let Some(first) = m.approvals().first().cloned() {
                            m.apply(Action::ResolveApproval {
                                id: first.id,
                                decision: ApprovalDecision::Allow,
                            });
                        }
                    }
                    9 => {
                        m.apply(Action::JumpToBottom);
                        assert!(m.is_pinned(), "seed {seed}: JumpToBottom didn't pin");
                    }
                    10 => {
                        m.apply(Action::LayoutMeasured {
                            content_height: (200 + rng.usize(2000)) as f32,
                            viewport_height: 600.0,
                            effective_scroll_y: (rng.usize(400)) as f32,
                        });
                        if !prev_scroll.is_pinned() {
                            assert!(
                                !m.is_pinned(),
                                "seed {seed}: LayoutMeasured snapped Free -> Pinned"
                            );
                        }
                    }
                    _ => {
                        // Dispatch a random available command.
                        let cmds = m.available_commands();
                        if !cmds.is_empty() {
                            let cmd = cmds[rng.usize(cmds.len())];
                            m.apply_command(cmd);
                        }
                    }
                }

                // Universal structural invariants checked after EVERY step.
                if m.approvals().is_empty() {
                    assert_eq!(m.selected_approval(), 0, "seed {seed}");
                } else {
                    assert!(m.selected_approval() < m.approvals().len(), "seed {seed}");
                }
                assert!(m.history().len() <= MAX_HISTORY, "seed {seed}");
            }
        }
    }
}
