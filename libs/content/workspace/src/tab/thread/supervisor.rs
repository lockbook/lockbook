//! Workspace-owned runtime supervisor for `.thread` agent sessions.
//!
//! Owns active turns (both persistent live Claude Code sessions via `lb_thread::host`
//! and single-turn runs for other harnesses), streaming `Writing` state, queued follow-ups,
//! errors, crash recovery, in-flight forks, and unseen completion badges keyed by `.thread`
//! file id so navigating away from or closing a `.thread` tab never cancels a running turn.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Line, Outcome};
use lb_thread::{Approval, Command, Event, Harness, Options, Serve, Writing};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::workspace::{ThreadBadge, ThreadPrefs, WsPersistentStore};

/// Everything `ThreadSupervisor` needs to launch a turn (including queued
/// follow-ups after the tab has been closed).
#[derive(Clone)]
pub(crate) struct RunConfig {
    pub dir: PathBuf,
    pub harness: Harness,
    pub program: PathBuf,
    pub sessions: Option<PathBuf>,
    pub device: String,
    pub prefs: ThreadPrefs,
}

/// Read-only mirror of a thread's runtime state for `TabContent::Thread` to
/// render without holding the supervisor mutex during layout/paint.
#[derive(Clone, Default)]
pub(crate) struct SessionSnapshot {
    pub is_running: bool,
    pub running_turn: Option<Uuid>,
    pub open_turns: HashSet<Uuid>,
    pub has_live_host: bool,
    pub is_recovering: bool,
    pub is_forking: bool,
    pub writing: Option<Writing>,
    pub error: Option<String>,
    pub queue: VecDeque<String>,
    pub approvals: Vec<Approval>,
}

/// Summary returned by pumping `ThreadSupervisor` for a frame.
#[derive(Default)]
pub struct PumpOutcome {
    /// True while at least one turn or fork is still in flight.
    pub any_active: bool,
    /// Forks that finished while their source thread was not the active tab.
    pub background_forks: Vec<Uuid>,
    /// True if any thread's unseen state changed during this pump.
    pub unseen_changed: bool,
}

/// A single-turn run (kept for synthetic preview states).
struct Run {
    /// Known once its first line is written.
    turn: Option<Uuid>,
    rx: Receiver<Ran>,
    /// Kept alive only by synthetic preview states so `rx` doesn't disconnect.
    _keep_alive: Option<Sender<Ran>>,
    stop: Arc<Notify>,
}

enum Ran {
    Event(Event),
    Done(Result<Outcome, String>),
}

/// A persistent live session hosted via `lb_thread::host` / `lb_chat::host_with_tools`.
struct LiveHost {
    commands: UnboundedSender<Command>,
    rx: Receiver<HostRan>,
    open: HashSet<Uuid>,
    /// Sends dispatched to the host whose `Body::Start` has not yet been received.
    pending_sends: usize,
    /// Pending harness approval prompts (kept with the host across tab switches/reopens).
    approvals: Vec<Approval>,
}

enum HostRan {
    Event(Box<Event>),
    Done(Result<(), String>),
}

#[derive(Default)]
struct ThreadSession {
    /// Messages sent while a single-turn harness runs, each sent as the one before it ends.
    queue: VecDeque<String>,
    /// Messages that waited behind a turn which was stopped or failed. They aren't sent, and
    /// they were typed all the same: the thread's tab takes them back into its message box.
    returned: Vec<String>,
    /// Persistent live session hosted via `lb_thread::host` / `lb_chat::host_with_tools`.
    live_host: Option<LiveHost>,
    /// Single-turn run (used by synthetic preview states).
    run: Option<Run>,
    /// When true, stopping a single-turn run promotes the next queued message immediately
    /// instead of returning the queue to the composer.
    promote_next: bool,
    /// Background recovery checking for orphaned turns/tasks left by a crashed host.
    recovering: Option<Receiver<Vec<Line>>>,
    /// The part of the reply being written now.
    writing: Option<Writing>,
    /// What went wrong last, until dismissed or the next send.
    error: Option<String>,
    /// A fork of this thread being made, to open once it is.
    forking: Option<Receiver<Result<Uuid, String>>>,
    /// A fork that finished while this thread was active, waiting for the tab to take it.
    completed_fork: Option<Uuid>,
    /// Lines emitted by turns on this device, kept so open/reopened tabs see
    /// live progress before a full `lb-rs` reload lands.
    live_lines: Vec<Line>,
    lines_version: u64,
    run_config: Option<RunConfig>,
    /// Set when the user explicitly clicked Stop so a user-requested stop does
    /// not raise an unseen notification if the user navigates away before exit.
    user_stopped: bool,
}

impl ThreadSession {
    fn is_actively_running(&self) -> bool {
        self.run.is_some()
            || self
                .live_host
                .as_ref()
                .is_some_and(|h| !h.open.is_empty() || h.pending_sends > 0)
    }
}

/// Owns all live `.thread` execution state for a [`crate::workspace::Workspace`].
pub struct ThreadSupervisor {
    ctx: egui::Context,
    core: lb_rs::blocking::Lb,
    persistence: WsPersistentStore,
    sessions: HashMap<Uuid, ThreadSession>,
    unseen: HashSet<Uuid>,
}

impl ThreadSupervisor {
    pub fn new(
        ctx: egui::Context, core: lb_rs::blocking::Lb, persistence: WsPersistentStore,
    ) -> Self {
        let unseen = persistence.get_unseen_threads();
        Self { ctx, core, persistence, sessions: HashMap::new(), unseen }
    }

    /// Status badge for a `.thread` file. `Running` takes precedence over `Unseen`
    /// while a turn is actively running or queued on this device.
    pub fn badge(&self, id: Uuid) -> ThreadBadge {
        if let Some(session) = self.sessions.get(&id) {
            if session.is_actively_running() || !session.queue.is_empty() {
                return ThreadBadge::Running;
            }
        }
        if self.unseen.contains(&id) {
            return ThreadBadge::Unseen;
        }
        ThreadBadge::None
    }

    /// Clear the unseen badge for `id`. Returns `true` if it was previously unseen.
    pub fn mark_seen(&mut self, id: Uuid) -> bool {
        if self.unseen.remove(&id) {
            self.persist_unseen();
            true
        } else {
            false
        }
    }

    fn mark_unseen(&mut self, id: Uuid) -> bool {
        if self.unseen.insert(id) {
            self.persist_unseen();
            true
        } else {
            false
        }
    }

    fn persist_unseen(&mut self) {
        self.persistence.set_unseen_threads(&self.unseen);
    }

    pub(crate) fn send(&mut self, id: Uuid, text: String, config: Option<RunConfig>) {
        self.send_with_rewind(id, None, text, config);
    }

    /// Rewind a Claude Code session to `rewind_turn` (setting it and everything after it aside)
    /// and send `text` in its place.
    pub(crate) fn rewind_and_send(
        &mut self, id: Uuid, rewind_turn: Uuid, text: String, config: Option<RunConfig>,
    ) {
        self.send_with_rewind(id, Some(rewind_turn), text, config);
    }

    fn send_with_rewind(
        &mut self, id: Uuid, rewind_turn: Option<Uuid>, text: String, config: Option<RunConfig>,
    ) {
        let use_live_host = {
            let session = self.sessions.entry(id).or_default();
            session.error = None;
            if let Some(cfg) = config {
                session.run_config = Some(cfg);
            }
            session.run_config.as_ref().is_some_and(|c| {
                c.harness.live() || c.harness == Harness::Lockbook
            })
        };

        if use_live_host {
            self.send_live(id, rewind_turn, text);
            return;
        }

        let is_running = self
            .sessions
            .get(&id)
            .is_some_and(|s| s.run.is_some());
        if is_running {
            self.sessions.entry(id).or_default().queue.push_back(text);
        } else {
            self.start_turn(id, text);
        }
    }

    /// Grant folder access to Lockbook's MCP tools and send a follow-up message in one step.
    pub(crate) fn grant_and_send(
        &mut self, id: Uuid, path: String, write: bool, text: String, config: Option<RunConfig>,
    ) {
        let cfg = {
            let session = self.sessions.entry(id).or_default();
            session.error = None;
            if let Some(cfg) = config {
                session.run_config = Some(cfg);
            }
            match session.run_config.clone() {
                Some(cfg) => cfg,
                None => {
                    session.error = Some("Choose a folder for turns to run in.".into());
                    return;
                }
            }
        };
        let cmds = [
            Command::Grant { path, write },
            Command::Send {
                prompt: text,
                model: cfg.prefs.model.clone(),
                effort: cfg.prefs.effort.clone(),
                permission_mode: cfg.prefs.permission.clone(),
            },
        ];
        let session = self.sessions.entry(id).or_default();
        session.user_stopped = false;
        let sent = session.live_host.as_mut().is_some_and(|host| {
            let ok = cmds.iter().all(|c| host.commands.send(c.clone()).is_ok());
            if ok {
                host.pending_sends += 1;
            }
            ok
        });
        if !sent {
            let mut host = self.spawn_live_host(id, &cfg);
            for c in cmds {
                let _ = host.commands.send(c);
            }
            host.pending_sends += 1;
            self.sessions.entry(id).or_default().live_host = Some(host);
        }
    }

    /// Answer a pending harness approval request (e.g. Codex command or file write approval).
    pub(crate) fn approve(&mut self, id: Uuid, approval: String, allow: bool) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(host) = &mut session.live_host {
                host.approvals.retain(|asked| asked.id != approval);
                let _ = host.commands.send(Command::Approve { approval, allow });
            }
        }
    }

    fn send_live(&mut self, id: Uuid, rewind_turn: Option<Uuid>, prompt: String) {
        let cfg = {
            let session = self.sessions.entry(id).or_default();
            match session.run_config.clone() {
                Some(cfg) => cfg,
                None => {
                    session.error = Some("Choose a folder for turns to run in.".into());
                    return;
                }
            }
        };

        let mut cmds: Vec<Command> = Vec::with_capacity(2);
        if let Some(turn) = rewind_turn {
            cmds.push(Command::Rewind(turn));
        }
        cmds.push(Command::Send {
            prompt,
            model: cfg.prefs.model.clone(),
            effort: cfg.prefs.effort.clone(),
            permission_mode: cfg.prefs.permission.clone(),
        });

        let session = self.sessions.entry(id).or_default();
        session.user_stopped = false;
        let sent = session.live_host.as_mut().is_some_and(|host| {
            let ok = cmds.iter().all(|c| host.commands.send(c.clone()).is_ok());
            if ok {
                host.pending_sends += 1;
            }
            ok
        });
        if !sent {
            let mut host = self.spawn_live_host(id, &cfg);
            for c in cmds {
                let _ = host.commands.send(c);
            }
            host.pending_sends += 1;
            self.sessions.entry(id).or_default().live_host = Some(host);
        }
    }

    fn spawn_live_host(&self, id: Uuid, cfg: &RunConfig) -> LiveHost {
        let (tx, rx) = channel();
        let (commands, taken) = unbounded_channel();
        let ctx = self.ctx.clone();
        if cfg.harness == Harness::Lockbook {
            let core = self.core.clone();
            let device = cfg.device.clone();
            let tools = Box::new(super::tools::ThreadTools::new(core.clone(), id));
            std::thread::spawn(move || {
                let said = |ran: HostRan| {
                    let _ = tx.send(ran);
                    ctx.request_repaint();
                };
                let result =
                    lb_chat::host_with_tools(&core, id, &device, tools, taken, |event| {
                        said(HostRan::Event(Box::new(event)))
                    });
                said(HostRan::Done(result));
            });
            return LiveHost {
                commands,
                rx,
                open: HashSet::new(),
                pending_sends: 0,
                approvals: Vec::new(),
            };
        }

        let mut opts = Options::with(cfg.harness, cfg.dir.clone());
        opts.program = cfg.program.clone();
        match cfg.harness {
            Harness::ClaudeCode => opts.claude = cfg.program.clone(),
            Harness::Codex => opts.codex = cfg.program.clone(),
            Harness::Antigravity => opts.antigravity = cfg.program.clone(),
            Harness::GrokBuild => opts.grok = cfg.program.clone(),
            Harness::Pi => opts.pi = cfg.program.clone(),
            Harness::Lockbook => {}
        }
        if let Some(sessions) = &cfg.sessions {
            opts.sessions = sessions.clone();
        }
        opts.device = cfg.device.clone();
        let tools = super::tools::ThreadTools::new(self.core.clone(), id);
        opts.serve = Some(Serve::new(move |message| tools.serve(&message)));

        let lb = self.core.async_lb().clone();
        std::thread::spawn(move || {
            let said = |ran: HostRan| {
                let _ = tx.send(ran);
                ctx.request_repaint();
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let result = match runtime {
                Ok(runtime) => runtime
                    .block_on(lb_thread::host(&lb, id, &opts, taken, |event| {
                        said(HostRan::Event(Box::new(event)))
                    }))
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            said(HostRan::Done(result));
        });
        LiveHost { commands, rx, open: HashSet::new(), pending_sends: 0, approvals: Vec::new() }
    }

    fn start_turn(&mut self, id: Uuid, prompt: String) {
        let cfg = {
            let session = self.sessions.entry(id).or_default();
            match session.run_config.clone() {
                Some(cfg) => cfg,
                None => {
                    session.error = Some("Choose a folder for turns to run in.".into());
                    return;
                }
            }
        };

        let mut opts = Options::with(cfg.harness, cfg.dir);
        opts.program = cfg.program;
        opts.device = cfg.device;
        opts.model = cfg.prefs.model;
        opts.effort = cfg.prefs.effort;
        opts.permission_mode = cfg.prefs.permission;

        let (tx, rx) = channel();
        let stop = Arc::new(Notify::new());
        let (core, ctx, stopped) = (self.core.clone(), self.ctx.clone(), Arc::clone(&stop));
        std::thread::spawn(move || {
            let said = |ran: Ran| {
                let _ = tx.send(ran);
                ctx.request_repaint();
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let heard = |event| said(Ran::Event(event));
            let result = match runtime {
                Ok(runtime) => runtime
                    .block_on(lb_thread::send(
                        core.async_lb(),
                        id,
                        &prompt,
                        &opts,
                        heard,
                        stopped.notified(),
                    ))
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            said(Ran::Done(result));
        });

        let session = self.sessions.entry(id).or_default();
        session.user_stopped = false;
        session.promote_next = false;
        session.run = Some(Run { turn: None, rx, _keep_alive: None, stop });
    }

    pub(crate) fn update_prefs(&mut self, id: Uuid, prefs: &ThreadPrefs) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(cfg) = &mut session.run_config {
                cfg.prefs = prefs.clone();
            }
        }
    }

    /// Steer / send the next queued message immediately, interrupting the active turn.
    pub(crate) fn send_now(&mut self, id: Uuid) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(host) = &session.live_host {
                let _ = host.commands.send(Command::SendNow);
                return;
            }
            if session.run.is_some() && !session.queue.is_empty() {
                session.promote_next = true;
                if let Some(run) = &session.run {
                    run.stop.notify_one();
                }
            }
        }
    }

    /// Promote a specific queued index to the front and send it immediately (for single-turn
    /// harnesses with an explicit local queue).
    pub(crate) fn send_queued_now(&mut self, id: Uuid, index: usize) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if index > 0 && index < session.queue.len() {
                if let Some(msg) = session.queue.remove(index) {
                    session.queue.push_front(msg);
                }
            }
        }
        self.send_now(id);
    }

    /// Cancel a queued (not yet delivered) turn inside a live Claude Code session.
    pub(crate) fn unsend(&mut self, id: Uuid, turn: Uuid) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(host) = &session.live_host {
                let _ = host.commands.send(Command::Unsend(turn));
            }
        }
    }

    /// Stop a background task running inside a live Claude Code session.
    pub(crate) fn stop_task(&mut self, id: Uuid, task: String) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(host) = &session.live_host {
                let _ = host.commands.send(Command::StopTask(task));
            }
        }
    }

    /// Check for orphaned open turns / running tasks left by a crashed host on this device.
    pub(crate) fn recover(&mut self, id: Uuid, device: String) {
        let session = self.sessions.entry(id).or_default();
        if session.live_host.is_some() || session.run.is_some() || session.recovering.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let (lb, ctx) = (self.core.async_lb().clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let lines = match runtime {
                Ok(runtime) => runtime.block_on(lb_thread::recover(&lb, id, &device)),
                Err(err) => Err(lb_thread::Error::Io(err)),
            };
            let _ = tx.send(lines.unwrap_or_default());
            ctx.request_repaint();
        });
        session.recovering = Some(rx);
    }

    /// Explicitly stop an active run for `id`. What was queued behind it isn't sent; it goes
    /// back to the message box.
    pub fn stop(&mut self, id: Uuid) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.returned.extend(session.queue.drain(..));
            session.user_stopped = true;
            session.promote_next = false;
            if let Some(host) = &session.live_host {
                let _ = host.commands.send(Command::Stop);
            }
            if let Some(run) = &session.run {
                // a permit, so a stop that comes before the turn listens for one still lands
                run.stop.notify_one();
            }
        }
    }

    /// Stop any active run, drop session state, and clear unseen status (e.g. on delete/archive).
    pub fn stop_and_clear(&mut self, id: Uuid) {
        if let Some(mut session) = self.sessions.remove(&id) {
            session.queue.clear();
            if let Some(host) = &session.live_host {
                let _ = host.commands.send(Command::Close);
            }
            if let Some(run) = &session.run {
                run.stop.notify_one();
            }
        }
        self.mark_seen(id);
    }

    /// Stop all active runs (called on workspace/app shutdown).
    pub fn stop_all(&mut self) {
        for session in self.sessions.values_mut() {
            session.queue.clear();
            if let Some(host) = &session.live_host {
                let _ = host.commands.send(Command::Close);
            }
            if let Some(run) = &session.run {
                run.stop.notify_one();
            }
        }
    }

    /// Stop and remove any supervised or unseen threads for files that no longer exist.
    pub fn prune_missing(&mut self, exists: impl Fn(Uuid) -> bool) {
        let gone: Vec<Uuid> = self
            .sessions
            .keys()
            .chain(self.unseen.iter())
            .copied()
            .filter(|id| !exists(*id))
            .collect();
        for id in gone {
            self.stop_and_clear(id);
        }
    }

    pub(crate) fn fork(&mut self, id: Uuid, device: String) {
        let session = self.sessions.entry(id).or_default();
        if session.forking.is_some() {
            return;
        }
        session.error = None;
        let (tx, rx) = channel();
        let (lb, ctx) = (self.core.async_lb().clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let result = match runtime {
                Ok(runtime) => runtime
                    .block_on(lb_thread::fork(&lb, id, &device))
                    .map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        session.forking = Some(rx);
    }

    pub(crate) fn take_completed_fork(&mut self, id: Uuid) -> Option<Uuid> {
        self.sessions
            .get_mut(&id)
            .and_then(|session| session.completed_fork.take())
    }

    pub(crate) fn set_error(&mut self, id: Uuid, err: String) {
        self.sessions.entry(id).or_default().error = Some(err);
    }

    pub(crate) fn clear_error(&mut self, id: Uuid) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.error = None;
        }
    }

    /// The messages that a stopped or failed turn left unsent, once.
    pub(crate) fn take_returned(&mut self, id: Uuid) -> Vec<String> {
        self.sessions
            .get_mut(&id)
            .map(|session| std::mem::take(&mut session.returned))
            .unwrap_or_default()
    }

    pub(crate) fn remove_queued(&mut self, id: Uuid, index: usize) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.queue.remove(index);
        }
    }

    pub(crate) fn set_preview_running(
        &mut self, id: Uuid, turn: Option<Uuid>, writing: Option<Writing>, queued: Vec<String>,
    ) {
        let session = self.sessions.entry(id).or_default();
        session.writing = writing;
        session.queue = queued.into();
        if let Some(turn) = turn {
            let (tx, rx) = channel();
            session.run = Some(Run {
                turn: Some(turn),
                rx,
                _keep_alive: Some(tx),
                stop: Arc::new(Notify::new()),
            });
        } else {
            session.run = None;
        }
    }

    pub(crate) fn snapshot(&self, id: Uuid) -> SessionSnapshot {
        let Some(session) = self.sessions.get(&id) else {
            return SessionSnapshot::default();
        };
        let mut open_turns = session
            .live_host
            .as_ref()
            .map(|h| h.open.clone())
            .unwrap_or_default();
        if let Some(turn) = session.run.as_ref().and_then(|r| r.turn) {
            open_turns.insert(turn);
        }
        let running_turn = session
            .run
            .as_ref()
            .and_then(|r| r.turn)
            .or_else(|| {
                session
                    .writing
                    .as_ref()
                    .map(|w| w.turn)
                    .filter(|t| open_turns.contains(t))
            })
            .or_else(|| open_turns.iter().next().copied());
        let approvals = session
            .live_host
            .as_ref()
            .map(|h| h.approvals.clone())
            .unwrap_or_default();
        SessionSnapshot {
            is_running: session.is_actively_running(),
            running_turn,
            open_turns,
            has_live_host: session.live_host.is_some(),
            is_recovering: session.recovering.is_some(),
            is_forking: session.forking.is_some(),
            writing: session.writing.clone(),
            error: session.error.clone(),
            queue: session.queue.clone(),
            approvals,
        }
    }

    pub(crate) fn live_lines_since(&self, id: Uuid, synced_version: u64) -> Option<(u64, Vec<Line>)> {
        let session = self.sessions.get(&id)?;
        if session.lines_version == synced_version {
            return None;
        }
        Some((session.lines_version, session.live_lines.clone()))
    }

    /// Pump a single thread's active run, live host, recovery, and fork task.
    pub fn pump_one(&mut self, id: Uuid, is_active: bool) -> PumpOutcome {
        let mut out = PumpOutcome::default();
        self.pump_id(id, is_active, &mut out);
        if out.any_active || out.unseen_changed || !out.background_forks.is_empty() {
            self.ctx.request_repaint();
        }
        out
    }

    /// Pump all active runs and fork tasks across every thread in this workspace.
    pub fn pump_all(&mut self, active_file_id: Option<Uuid>) -> PumpOutcome {
        let mut out = PumpOutcome::default();
        let ids: Vec<Uuid> = self.sessions.keys().copied().collect();
        for id in ids {
            let is_active = active_file_id == Some(id);
            self.pump_id(id, is_active, &mut out);
        }
        if out.any_active || out.unseen_changed || !out.background_forks.is_empty() {
            self.ctx.request_repaint();
        }
        out
    }

    fn pump_id(&mut self, id: Uuid, is_active: bool, out: &mut PumpOutcome) {
        let mut done: Option<Result<Outcome, String>> = None;
        let mut host_done: Option<Result<(), String>> = None;
        let mut host_turn_finished = false;
        let mut host_user_stopped = false;
        let mut fork_done: Option<Result<Uuid, String>> = None;
        let mut recovered_lines: Option<Vec<Line>> = None;

        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(host) = &mut session.live_host {
                loop {
                    match host.rx.try_recv() {
                        Ok(HostRan::Event(event)) => match *event {
                            Event::Line(line) => {
                                match &line.body {
                                    Body::Start { turn, .. } => {
                                        host.open.insert(*turn);
                                        host.pending_sends = host.pending_sends.saturating_sub(1);
                                    }
                                    Body::End { turn, outcome, .. } => {
                                        host.open.remove(turn);
                                        if session
                                            .writing
                                            .as_ref()
                                            .is_some_and(|w| w.turn == *turn)
                                        {
                                            session.writing = None;
                                        }
                                        if host.open.is_empty() && host.pending_sends == 0 {
                                            host_turn_finished = true;
                                            host_user_stopped = session.user_stopped
                                                && *outcome == Outcome::Stopped;
                                            session.user_stopped = false;
                                        }
                                    }
                                    Body::Rewind { turn } => {
                                        host.open.remove(turn);
                                    }
                                    _ => {}
                                }
                                if session.writing.as_ref().is_some_and(|w| w.done) {
                                    session.writing = None;
                                }
                                if !session.live_lines.iter().any(|known| known.id == line.id) {
                                    session.live_lines.push(line);
                                    session.lines_version =
                                        session.lines_version.wrapping_add(1);
                                }
                            }
                            Event::Writing(writing) => {
                                session.writing = Some(writing);
                            }
                            Event::Approvals(approvals) => {
                                host.approvals = approvals;
                            }
                            Event::Process(_) => {}
                        },
                        Ok(HostRan::Done(result)) => {
                            host_done = Some(result);
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            host_done =
                                Some(Err("The session stopped without saying why.".into()));
                            break;
                        }
                    }
                }
            }

            if let Some(run) = &mut session.run {
                loop {
                    match run.rx.try_recv() {
                        Ok(Ran::Event(Event::Line(line))) => {
                            if let Body::Start { turn, .. } = &line.body {
                                run.turn = Some(*turn);
                            }
                            if session.writing.as_ref().is_some_and(|w| w.done) {
                                session.writing = None;
                            }
                            if !session.live_lines.iter().any(|known| known.id == line.id) {
                                session.live_lines.push(line);
                                session.lines_version = session.lines_version.wrapping_add(1);
                            }
                        }
                        Ok(Ran::Event(Event::Writing(writing))) => {
                            session.writing = Some(writing);
                        }
                        Ok(Ran::Event(Event::Approvals(_) | Event::Process(_))) => {}
                        Ok(Ran::Done(result)) => {
                            done = Some(result);
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            done = Some(Err("The turn stopped without saying why.".into()));
                            break;
                        }
                    }
                }
            }

            if let Some(rx) = &session.recovering {
                match rx.try_recv() {
                    Ok(lines) => recovered_lines = Some(lines),
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => recovered_lines = Some(Vec::new()),
                }
            }

            if let Some(rx) = &session.forking {
                match rx.try_recv() {
                    Ok(res) => fork_done = Some(res),
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => {
                        fork_done = Some(Err("The fork stopped without saying why.".into()));
                    }
                }
            }
        }

        if let Some(lines) = recovered_lines {
            let session = self.sessions.entry(id).or_default();
            session.recovering = None;
            for line in lines {
                if !session.live_lines.iter().any(|known| known.id == line.id) {
                    session.live_lines.push(line);
                    session.lines_version = session.lines_version.wrapping_add(1);
                }
            }
        }

        if host_turn_finished && !is_active && !host_user_stopped {
            out.unseen_changed |= self.mark_unseen(id);
        }

        if let Some(result) = host_done {
            let (device, host_errored) = {
                let session = self.sessions.entry(id).or_default();
                session.live_host = None;
                session.writing = None;
                let errored = if let Err(err) = result {
                    session.error = Some(err);
                    true
                } else {
                    false
                };
                (session.run_config.as_ref().map(|c| c.device.clone()), errored)
            };
            if host_errored && !is_active {
                out.unseen_changed |= self.mark_unseen(id);
            }
            if let Some(device) = device {
                self.recover(id, device);
            }
        }

        if let Some(result) = done {
            let (next, user_stopped) = {
                let session = self.sessions.entry(id).or_default();
                session.run = None;
                session.writing = None;
                let user_stopped = session.user_stopped;
                let promote = session.promote_next;
                session.user_stopped = false;
                session.promote_next = false;
                let next = match &result {
                    Ok(_) => session.queue.pop_front(),
                    Err(_) if promote => session.queue.pop_front(),
                    Err(_) => {
                        session.returned.extend(session.queue.drain(..));
                        None
                    }
                };
                (next, user_stopped)
            };

            match (result, next) {
                (Err(err), None) => {
                    self.sessions.entry(id).or_default().error = Some(err);
                    if !is_active {
                        out.unseen_changed |= self.mark_unseen(id);
                    }
                }
                (_, Some(next_prompt)) => {
                    self.start_turn(id, next_prompt);
                    let started = self.sessions.get(&id).is_some_and(|s| s.run.is_some());
                    if !started && !is_active {
                        out.unseen_changed |= self.mark_unseen(id);
                    }
                }
                (Ok(outcome), None) => {
                    let suppressed_stop = user_stopped && outcome == Outcome::Stopped;
                    if !is_active && !suppressed_stop {
                        out.unseen_changed |= self.mark_unseen(id);
                    }
                }
            }
        }

        if let Some(forked) = fork_done {
            let session = self.sessions.entry(id).or_default();
            session.forking = None;
            match forked {
                Ok(forked_id) => {
                    if is_active {
                        session.completed_fork = Some(forked_id);
                    } else {
                        out.background_forks.push(forked_id);
                    }
                }
                Err(err) => {
                    session.error = Some(err);
                    if !is_active {
                        out.unseen_changed |= self.mark_unseen(id);
                    }
                }
            }
        }

        // If a completed fork was left unclaimed because the user switched away
        // before the tab pumped it, surface it as a background fork.
        if !is_active {
            if let Some(forked_id) = self
                .sessions
                .get_mut(&id)
                .and_then(|s| s.completed_fork.take())
            {
                out.background_forks.push(forked_id);
            }
        }

        if let Some(session) = self.sessions.get(&id) {
            if session.is_actively_running()
                || session.forking.is_some()
                || session.recovering.is_some()
            {
                out.any_active = true;
            }
        }
    }
}

impl Drop for ThreadSupervisor {
    fn drop(&mut self) {
        self.stop_all();
    }
}
