//! Workspace-owned runtime supervisor for `.thread` agent sessions.
//!
//! Owns active turns, streaming `Writing` state, queued follow-ups, errors,
//! in-flight forks, and unseen completion badges keyed by `.thread` file id so
//! navigating away from or closing a `.thread` tab never cancels a running turn.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Line, Outcome};
use lb_thread::{Event, Harness, Options, Writing};
use tokio::sync::Notify;

use crate::workspace::{ThreadBadge, ThreadPrefs, WsPersistentStore};

/// Everything `ThreadSupervisor` needs to launch a turn (including queued
/// follow-ups after the tab has been closed).
#[derive(Clone)]
pub(crate) struct RunConfig {
    pub dir: PathBuf,
    pub harness: Harness,
    pub program: PathBuf,
    pub device: String,
    pub prefs: ThreadPrefs,
}

/// Read-only mirror of a thread's runtime state for `TabContent::Thread` to
/// render without holding the supervisor mutex during layout/paint.
#[derive(Clone, Default)]
pub(crate) struct SessionSnapshot {
    pub is_running: bool,
    pub running_turn: Option<Uuid>,
    pub is_forking: bool,
    pub writing: Option<Writing>,
    pub error: Option<String>,
    pub queue: VecDeque<String>,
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

/// A turn running on this device.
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

#[derive(Default)]
struct ThreadSession {
    /// Messages sent while a turn of mine runs, each sent as the one before it ends.
    queue: VecDeque<String>,
    /// Messages that waited behind a turn which was stopped or failed. They aren't sent, and
    /// they were typed all the same: the thread's tab takes them back into its message box.
    returned: Vec<String>,
    run: Option<Run>,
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
            if session.run.is_some() || !session.queue.is_empty() {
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
        let session = self.sessions.entry(id).or_default();
        session.error = None;
        if let Some(cfg) = config {
            session.run_config = Some(cfg);
        }
        if session.run.is_some() {
            session.queue.push_back(text);
        } else {
            self.start_turn(id, text);
        }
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
        let harness = opts.harness;
        std::thread::spawn(move || {
            let said = |ran: Ran| {
                let _ = tx.send(ran);
                ctx.request_repaint();
            };
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build();
            let heard = |event| said(Ran::Event(event));
            let result = match runtime {
                // a program's session is this device's to resume, and Lockbook's own agent
                // goes on from the thread
                Ok(runtime) if harness.hosted() => runtime
                    .block_on(lb_thread::send(
                        core.async_lb(),
                        id,
                        &prompt,
                        &opts,
                        heard,
                        stopped.notified(),
                    ))
                    .map_err(|err| err.to_string()),
                Ok(runtime) => runtime
                    .block_on(lb_thread::lockbook::send(
                        &core,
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
        session.run = Some(Run { turn: None, rx, _keep_alive: None, stop });
    }

    pub(crate) fn update_prefs(&mut self, id: Uuid, prefs: &ThreadPrefs) {
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some(cfg) = &mut session.run_config {
                cfg.prefs = prefs.clone();
            }
        }
    }

    /// Explicitly stop an active run for `id`. What was queued behind it isn't sent; it goes
    /// back to the message box.
    pub fn stop(&mut self, id: Uuid) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.returned.extend(session.queue.drain(..));
            session.user_stopped = true;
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
        SessionSnapshot {
            is_running: session.run.is_some(),
            running_turn: session.run.as_ref().and_then(|r| r.turn),
            is_forking: session.forking.is_some(),
            writing: session.writing.clone(),
            error: session.error.clone(),
            queue: session.queue.clone(),
        }
    }

    pub(crate) fn live_lines_since(&self, id: Uuid, synced_version: u64) -> Option<(u64, Vec<Line>)> {
        let session = self.sessions.get(&id)?;
        if session.lines_version == synced_version {
            return None;
        }
        Some((session.lines_version, session.live_lines.clone()))
    }

    /// Pump a single thread's active run and fork task.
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
        let mut fork_done: Option<Result<Uuid, String>> = None;

        if let Some(session) = self.sessions.get_mut(&id) {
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

        if let Some(result) = done {
            let (next, user_stopped) = {
                let session = self.sessions.entry(id).or_default();
                session.run = None;
                session.writing = None;
                let user_stopped = session.user_stopped;
                session.user_stopped = false;
                let next = match &result {
                    Ok(_) => session.queue.pop_front(),
                    Err(_) => {
                        session.returned.extend(session.queue.drain(..));
                        None
                    }
                };
                (next, user_stopped)
            };

            match (result, next) {
                (Err(err), _) => {
                    self.sessions.entry(id).or_default().error = Some(err);
                    if !is_active {
                        out.unseen_changed |= self.mark_unseen(id);
                    }
                }
                (Ok(_), Some(next_prompt)) => {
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
            if session.run.is_some() || session.forking.is_some() {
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
