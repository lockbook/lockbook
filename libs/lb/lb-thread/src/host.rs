use crate::artifacts::{
    ConflictPolicy, DEFAULT_AUTO_ATTACH_MAX_BYTES, import_artifact_as, import_artifact_bytes_as,
    is_image_path, scan_turn_artifacts,
};
use crate::claude;
use crate::handoff::{
    HandoffError, HandoffPlan, buffer_since_last_clear, build_handoff_seed,
    delta_since_target_last_seen, latest_session,
};
use crate::harness::{
    self, Approval, Frame, Harness, Lifecycle, Picture, Rewound, Running, Session, Shot, Spawn,
    Stream, TaskBegan, TaskEnded, Turned,
};
use crate::session::{Command, Lease, active_turn, lost};
use crate::{
    Access, Answer, Error, Event, Me, Options, Wanted, Writing, append, checkout, embeds, push,
    read, sync,
};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::thread::{Body, Item, Origin, Outcome, TaskKind, TaskStatus};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::future::{Future, pending};
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::Instant;
use uuid::Uuid;

const STOP_GRACE: Duration = Duration::from_secs(5);
const EXIT_GRACE: Duration = Duration::from_secs(3);
const REST_AFTER: Duration = Duration::from_secs(5 * 60);
const NEWS_GRACE: Duration = Duration::from_secs(3);

pub async fn host<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, opts: &Options, commands: UnboundedReceiver<Command>,
    on_event: impl FnMut(Event),
) -> Result<(), Error> {
    host_inner(lb, thread, opts, None, commands, on_event).await
}

/// Hosts `thread` after applying an in-place [`HandoffPlan`] on the first turn.
///
/// Re-checks under the thread lease that no turn is actively running before spawning the target
/// harness in `plan.to_cwd` with `plan.seed` prepended to the first turn's prompt.
pub async fn host_with_handoff<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, opts: &Options, plan: HandoffPlan,
    commands: UnboundedReceiver<Command>, on_event: impl FnMut(Event),
) -> Result<(), Error> {
    host_inner(lb, thread, opts, Some(plan), commands, on_event).await
}

/// Sends a single turn on `thread` after applying an in-place [`HandoffPlan`], appending a new
/// [`Body::Session`] to the same `.thread` without forking.
pub async fn send_with_handoff<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options, plan: HandoffPlan,
    mut on_event: impl FnMut(Event), stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let (tx, rx) = unbounded_channel();
    let _ = tx.send(Command::Send {
        prompt: prompt.to_string(),
        model: None,
        effort: None,
        service_tier: None,
        permission_mode: None,
    });
    let _ = tx.send(Command::Settle);

    let (mine, outcome) = (Cell::new(None), Cell::new(None));
    let watching = |event: Event| {
        if let Event::Line(line) = &event {
            match &line.body {
                Body::Start { turn, from: None, .. } if mine.get().is_none() => {
                    mine.set(Some(*turn))
                }
                Body::End { turn, outcome: how, .. }
                    if mine.get() == Some(*turn) && outcome.get().is_none() =>
                {
                    outcome.set(Some(*how))
                }
                _ => {}
            }
        }
        on_event(event)
    };
    let hosted = {
        let mut hosting = pin!(host_with_handoff(lb, thread, opts, plan, rx, watching));
        let mut stop = pin!(stop);
        tokio::select! {
            hosted = &mut hosting => hosted,
            _ = &mut stop => {
                let _ = tx.send(Command::Stop);
                let _ = tx.send(Command::Close);
                hosting.await
            }
        }
    };
    hosted?;
    Ok(outcome.get().unwrap_or(Outcome::Failed))
}

async fn host_inner<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, opts: &Options, pending_handoff: Option<HandoffPlan>,
    mut commands: UnboundedReceiver<Command>, on_event: impl FnMut(Event),
) -> Result<(), Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: opts.device.clone() };
    let _lease = Lease::take(lb, thread).await?;
    let (dirty, finished) = (Notify::new(), AtomicBool::new(false));
    let pushing = async {
        loop {
            dirty.notified().await;
            if finished.load(Ordering::SeqCst) {
                break;
            }
            let _ = lb.sync().await;
        }
    };
    let hosting = async {
        let mut host = Host {
            lb,
            thread,
            me,
            opts,
            on_event,
            dirty: &dirty,
            harness: opts.harness,
            running: None,
            spawned: Settings::default(),
            ran: None,
            checked: false,
            native: None,
            dir: opts.dir.clone(),
            seed: None,
            inject_seed_on_resume: false,
            session_needs_record: false,
            pending_handoff,
            current: None,
            waiting: Vec::new(),
            writing: None,
            owners: HashMap::new(),
            seen: HashMap::new(),
            listed: Vec::new(),
            tasks: HashMap::new(),
            news: Vec::new(),
            news_due: None,
            approvals: Vec::new(),
            held: Vec::new(),
            stopping: None,
            passing: None,
            rewind: None,
            answered: None,
            quiet_since: None,
            rest_after: REST_AFTER,
            settling: false,
            closing: false,
            wrote: false,
        };
        let hosted = host.run(&mut commands).await;
        host.shut(hosted.is_err()).await;
        finished.store(true, Ordering::SeqCst);
        dirty.notify_one();
        (hosted, host.wrote)
    };
    let ((hosted, wrote), ()) = tokio::join!(hosting, pushing);
    if wrote {
        let _ = push(lb, thread).await;
    }
    hosted
}

#[derive(Clone, Default, PartialEq, Debug)]
struct Settings {
    model: Option<String>,
    effort: Option<String>,
    permission_mode: Option<String>,
}

struct Tracked {
    turn: Option<Uuid>,
    call: Option<String>,
    runs: TaskKind,
    title: String,
}

struct Held {
    request: String,
    message: Value,
    wanted: Wanted,
    since: Instant,
}

struct Stopping {
    since: Instant,
    turns: HashSet<Uuid>,
}

struct Host<'a, S: Server, D: LocalDocuments, F: FnMut(Event)> {
    lb: &'a Lb<S, D>,
    thread: Uuid,
    me: Me,
    opts: &'a Options,
    on_event: F,
    dirty: &'a Notify,

    harness: Harness,
    running: Option<Running>,
    spawned: Settings,
    ran: Option<PathBuf>,
    checked: bool,
    native: Option<String>,
    dir: PathBuf,
    seed: Option<String>,
    inject_seed_on_resume: bool,
    session_needs_record: bool,
    pending_handoff: Option<HandoffPlan>,

    current: Option<Uuid>,
    waiting: Vec<Uuid>,
    writing: Option<Writing>,
    owners: HashMap<String, Uuid>,
    seen: HashMap<String, TaskBegan>,
    listed: Vec<TaskBegan>,
    tasks: HashMap<String, Tracked>,
    news: Vec<String>,
    news_due: Option<Instant>,
    approvals: Vec<Approval>,
    held: Vec<Held>,

    stopping: Option<Stopping>,
    passing: Option<Uuid>,
    rewind: Option<Uuid>,
    answered: Option<Uuid>,
    quiet_since: Option<Instant>,
    rest_after: Duration,
    settling: bool,
    closing: bool,
    wrote: bool,
}

async fn next(running: &mut Option<Running>) -> std::io::Result<Option<Vec<Frame>>> {
    match running {
        Some(running) => running.next().await,
        None => pending().await,
    }
}

impl<S: Server, D: LocalDocuments, F: FnMut(Event)> Host<'_, S, D, F> {
    fn is_idle(&self) -> bool {
        self.current.is_none() && self.waiting.is_empty()
    }

    fn is_quiet(&self) -> bool {
        self.is_idle() && self.tasks.is_empty() && self.held.is_empty()
    }

    async fn run(&mut self, commands: &mut UnboundedReceiver<Command>) -> Result<(), Error> {
        let mut listening = true;
        loop {
            let idle = self.is_idle();
            let quiet = self.is_quiet();
            match (quiet, self.quiet_since) {
                (true, None) => self.quiet_since = Some(Instant::now()),
                (false, _) => self.quiet_since = None,
                (true, Some(_)) => {}
            }
            let now = Instant::now();
            if !quiet || self.news_due.is_some_and(|due| now >= due) {
                self.news_due = None;
            }
            let unbegun = self.checked && self.native.is_none();
            let settled = self.settling && quiet && self.news_due.is_none();
            if (idle && (self.closing || unbegun)) || settled {
                return Ok(());
            }
            let deadline = match (&self.stopping, self.news_due, self.quiet_since) {
                (Some(stopping), _, _) => stopping.since + STOP_GRACE,
                (None, Some(due), _) => due,
                (None, None, Some(since)) if self.running.is_some() => since + self.rest_after,
                _ => now + Duration::from_secs(60 * 60),
            };
            let holding = self
                .held
                .iter()
                .map(|held| held.since + self.opts.hold)
                .min();
            let deadline = holding.map_or(deadline, |until| until.min(deadline));
            tokio::select! {
                command = commands.recv(), if listening => match command {
                    Some(command) => self.command(command).await?,
                    None => {
                        listening = false;
                        self.close().await?;
                    }
                },
                frames = next(&mut self.running) => self.frames(frames).await?,
                _ = tokio::time::sleep_until(deadline) => {
                    if holding.is_some_and(|until| Instant::now() >= until) {
                        self.expire().await?;
                    } else if self.stopping.is_some() {
                        self.kill().await?;
                    } else if quiet && self.news_due.is_none() {
                        self.rest().await;
                    }
                }
            }
        }
    }

    async fn command(&mut self, command: Command) -> Result<(), Error> {
        match command {
            Command::Send { .. } if self.closing => Ok(()),
            Command::Send { prompt, model, effort, service_tier, permission_mode } => {
                self.send(prompt, Settings { model, effort, permission_mode }, service_tier)
                    .await
            }
            Command::Stop => self.stop().await,
            Command::SendNow(until) => self.send_now(until).await,
            Command::Unsend(turn) => self.unsend(turn).await,
            Command::Rewind(turn) => {
                self.rewind = Some(turn);
                Ok(())
            }
            Command::Grant { path, write } => self.write(Body::Grant { path, write }).await,
            Command::StopTask(task) => self.stop_task(&task).await,
            Command::Approve { approval, answer } => {
                if self.release(&approval, answer).await? {
                    return Ok(());
                }
                if let Some(running) = &mut self.running {
                    running.approve(&approval, answer.allows());
                }
                self.resolved(&approval);
                Ok(())
            }
            Command::Settle => {
                self.settling = true;
                Ok(())
            }
            Command::Close => self.close().await,
        }
    }

    async fn write(&mut self, body: Body) -> Result<(), Error> {
        self.write_all([body]).await
    }

    async fn write_all<const N: usize>(&mut self, bodies: [Body; N]) -> Result<(), Error> {
        let lines = bodies.map(|body| self.me.line(body));
        crate::append_lines(self.lb, self.thread, &lines).await?;
        self.wrote = true;
        for line in lines {
            (self.on_event)(Event::Line(line));
        }
        self.dirty.notify_one();
        Ok(())
    }

    async fn end(
        &mut self, turn: Uuid, outcome: Outcome, detail: Option<String>,
    ) -> Result<(), Error> {
        if self
            .writing
            .as_ref()
            .is_some_and(|writing| writing.turn == turn)
        {
            self.writing = None;
        }
        if let Some(stopping) = &mut self.stopping {
            stopping.turns.remove(&turn);
            if stopping.turns.is_empty() {
                self.stopping = None;
            }
        }
        self.write(Body::End { turn, outcome, detail }).await
    }

    fn open(&self) -> Vec<Uuid> {
        let waiting = self.waiting.iter().copied();
        self.current.into_iter().chain(waiting).collect()
    }

    async fn check(&mut self) -> Result<(), Error> {
        let _ = sync(self.lb).await;
        let buffer = read(self.lb, self.thread).await?;
        if let Some(plan) = self.pending_handoff.take() {
            if let Some((turn, by, device)) = active_turn(&buffer) {
                return Err(HandoffError::ActiveTurn { turn, by, device }.into());
            }
            if let Some(task) = buffer.tasks().into_iter().find(|task| {
                task.status == TaskStatus::Running
                    && (task.by != self.me.by || task.device != self.me.device)
            }) {
                return Err(HandoffError::ActiveTask {
                    task: task.id.to_string(),
                    by: task.by.to_string(),
                    device: task.device.to_string(),
                }
                .into());
            }
            if plan.to_by != self.me.by || plan.to_device != self.me.device {
                return Err(Error::Thread(format!(
                    "This handoff plan targets {}'s device {}, not {}'s device {}.",
                    plan.to_by, plan.to_device, self.me.by, self.me.device
                )));
            }
            if !plan.to_cwd.is_dir() {
                return Err(HandoffError::MissingDirectory(plan.to_cwd).into());
            }
            self.harness = plan.to_harness;
            self.dir = plan.to_cwd;
            if let Some(resume_native) = plan.resume_native {
                self.native = Some(resume_native);
                self.seed = (!plan.seed.is_empty()).then_some(plan.seed);
                self.inject_seed_on_resume = self.seed.is_some();
            } else {
                self.native = None;
                self.seed = Some(plan.seed);
                self.inject_seed_on_resume = false;
            }
            self.session_needs_record = true;
            for line in lost(&buffer, &self.me) {
                append(self.lb, self.thread, &line).await?;
                self.wrote = true;
                (self.on_event)(Event::Line(line));
            }
            self.checked = true;
            return Ok(());
        }
        let session = latest_session(&buffer);
        if let Some(s) = &session {
            let Some(harness) = Harness::named(s.harness) else {
                let whose = match s.harness {
                    "lockbook" => "Lockbook's own agent",
                    other => other,
                };
                return Err(Error::Thread(format!("This thread is run by {whose}.")));
            };
            self.harness = harness;
        }
        if let Some(s) = &session
            && (s.by != self.me.by || s.device != self.me.device)
        {
            return Err(Error::Thread(format!(
                "This thread's session is on {}'s device {}. Fork it to continue here.",
                s.by, s.device
            )));
        }
        if let Some(s) = &session {
            self.dir = PathBuf::from(s.cwd);
            if s.native.is_empty() {
                if let Some((turn, by, device)) = active_turn(&buffer)
                    && (by != self.me.by || device != self.me.device)
                {
                    return Err(HandoffError::ActiveTurn { turn, by, device }.into());
                }
                self.session_needs_record = true;
                if let Some(delta) = delta_since_target_last_seen(
                    &buffer,
                    &self.me.by,
                    &self.me.device,
                    self.harness,
                    &self.dir,
                    None,
                ) {
                    self.native = Some(delta.native);
                    self.seed = (!delta.seed.is_empty()).then_some(delta.seed);
                    self.inject_seed_on_resume = self.seed.is_some();
                } else {
                    self.native = None;
                    self.inject_seed_on_resume = false;
                }
            } else {
                self.native = Some(s.native.to_string());
                self.inject_seed_on_resume = false;
                self.session_needs_record = false;
            }
        }
        if !self.inject_seed_on_resume {
            let since_clear = buffer_since_last_clear(&buffer);
            self.seed = if self.native.is_none() && !since_clear.turns().is_empty() {
                Some(build_handoff_seed(&buffer, None))
            } else {
                since_clear.fork().map(|fork| fork.seed.to_string())
            };
        }
        for line in lost(&buffer, &self.me) {
            append(self.lb, self.thread, &line).await?;
            self.wrote = true;
            (self.on_event)(Event::Line(line));
        }
        self.checked = true;
        Ok(())
    }

    async fn send(
        &mut self, prompt: String, asked: Settings, service_tier: Option<String>,
    ) -> Result<(), Error> {
        if !self.checked {
            self.check().await?;
        }
        let rewind = self.rewind.take();
        if let Some(to) = rewind {
            match self.open().is_empty() {
                true => {
                    self.rest().await;
                    self.tasks_gone(TaskStatus::Stopped).await?;
                }
                false => self.kill().await?,
            }
            self.news.clear();
            self.news_due = None;
            self.inject_seed_on_resume = false;
            if self.native.is_none()
                && let Ok(buffer) = read(self.lb, self.thread).await
            {
                let prefix = buffer_before_turn(&buffer, to);
                self.seed = if !buffer_since_last_clear(&prefix).turns().is_empty() {
                    Some(build_handoff_seed(&prefix, None))
                } else {
                    prefix.fork().map(|fork| fork.seed.to_string())
                };
            }
        }
        let quiet = self.open().is_empty() && self.tasks.is_empty();
        let stale = self.spawned != asked || self.ran != self.installed();
        if self.running.is_some() && stale && quiet {
            self.rest().await;
        }
        let settings = match self.running {
            Some(_) => self.spawned.clone(),
            None => asked,
        };
        let rewound = rewind.map(|to| {
            let native = self.native.as_deref();
            (to, harness::rewind(self.harness, self.opts, native, to))
        });

        let mut failed = None;
        let mut fresh = false;
        if let Some((_, Rewound::Lost)) = rewound {
            let title = self.harness.title();
            failed = Some(format!("{title}'s session no longer has that message to go back to."));
        } else if let Some((_, Rewound::Unsupported)) = rewound {
            let title = self.harness.title();
            failed = Some(format!("{title} doesn't support going back to an earlier message."));
        } else if self.running.is_none() {
            let id = Uuid::new_v4().to_string();
            let native = match rewound {
                Some((_, Rewound::Fresh)) => None,
                _ => self.native.as_deref(),
            };
            let session = match (native, &rewound) {
                (Some(from), Some((_, Rewound::At(at)))) => Session::Fork { from, at, id: &id },
                (Some(native), _) => Session::Resume(native),
                (None, _) => Session::New(&id),
            };
            let installed = self.installed();
            let spawned = Running::spawn(Spawn {
                harness: self.harness,
                opts: self.opts,
                dir: &self.dir,
                session,
                model: settings.model.as_deref(),
                effort: settings.effort.as_deref(),
                permission_mode: settings.permission_mode.as_deref(),
            })
            .await;
            match spawned {
                Ok(running) => {
                    (self.on_event)(Event::Process(running.pid()));
                    fresh = running.fresh();
                    self.running = Some(running);
                    self.spawned = settings.clone();
                    self.ran = installed;
                }
                Err(err) => failed = Some(err.to_string()),
            }
        }

        let turn = Uuid::new_v4();
        let start = Body::Start {
            turn,
            prompt: prompt.clone(),
            checkout: checkout(&self.dir),
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            permission: settings.permission_mode,
            from: None,
        };
        if let Some(why) = failed {
            self.write(start).await?;
            return self.end(turn, Outcome::Failed, Some(why)).await;
        }

        let inject_seed = fresh || self.inject_seed_on_resume;
        let told = match &self.seed {
            Some(seed) if inject_seed && !seed.is_empty() => format!("{seed}\n\n{prompt}"),
            _ => prompt,
        };
        let pictures = self.pictures(&told).await;
        if let Some((to, rewound)) = rewound {
            let rewind = Body::Rewind { turn: to };
            if let Some(Running::Codex(codex)) = &mut self.running {
                // Until turn/start succeeds, both the transcript and the next
                // resume must still point to the original session.
                match codex.replace(turn, &told, &pictures, service_tier).await {
                    Ok((native, cwd)) => {
                        self.native = Some(native.clone());
                        self.seed = None;
                        self.inject_seed_on_resume = false;
                        self.session_needs_record = false;
                        let harness = self.harness.id().into();
                        let session = Body::Session { harness, native, cwd };
                        self.write_all([rewind, session, start]).await?;
                        self.waiting.push(turn);
                        return Ok(());
                    }
                    Err(err) => {
                        self.rest().await;
                        self.write(start).await?;
                        return self.end(turn, Outcome::Failed, Some(err.to_string())).await;
                    }
                }
            }
            if matches!(rewound, Rewound::Fresh) {
                self.native = None;
            }
            self.write(rewind).await?;
        }
        self.write(start).await?;
        let said = match &mut self.running {
            Some(running) => running.say(turn, &told, &pictures, service_tier).await,
            None => Ok(()),
        };
        match said {
            Ok(()) => {
                if inject_seed {
                    self.seed = None;
                    self.inject_seed_on_resume = false;
                }
                self.waiting.push(turn);
                Ok(())
            }
            Err(err) => self.end(turn, Outcome::Failed, Some(err.to_string())).await,
        }
    }

    async fn stop(&mut self) -> Result<(), Error> {
        let open: HashSet<Uuid> = self.open().into_iter().collect();
        if open.is_empty() {
            return Ok(());
        }
        let asked = match &mut self.running {
            Some(running) if self.stopping.is_none() => running.interrupt(true).await.is_ok(),
            _ => false,
        };
        match asked {
            true => {
                self.stopping = Some(Stopping { since: Instant::now(), turns: open });
                Ok(())
            }
            false => self.kill().await,
        }
    }

    async fn pictures(&self, prompt: &str) -> Vec<Picture> {
        let mut found = Vec::new();
        for link in embeds(prompt) {
            if let Some(picture) = self.picture(link).await {
                found.push(picture);
            }
        }
        found
    }

    async fn picture(&self, link: &str) -> Option<Picture> {
        if link.contains("://") {
            return None;
        }
        let media = match link.rsplit('.').next()?.to_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => return None,
        };
        let link = urlencoding::decode(link).map_or(link.into(), |link| link.into_owned());
        let mut at = match link.starts_with('/') {
            true => self.lb.root().await.ok()?.id,
            false => self.lb.get_file_by_id(self.thread).await.ok()?.parent,
        };
        let parts: Vec<&str> = link.split('/').collect();
        let (name, folders) = parts.split_last()?;
        for folder in folders {
            at = match *folder {
                "" | "." => at,
                ".." => self.lb.get_file_by_id(at).await.ok()?.parent,
                name => self.child(at, name).await?,
            };
        }
        let file = self.child(at, name).await?;
        let bytes = self.lb.read_document(file).await.ok()?;
        Some(Picture { media, data: base64::encode(bytes) })
    }

    async fn child(&self, folder: Uuid, name: &str) -> Option<Uuid> {
        let children = self.lb.get_children(&folder).await.ok()?;
        children
            .into_iter()
            .find(|child| child.name == name)
            .map(|child| child.id)
    }

    async fn send_now(&mut self, until: Option<Uuid>) -> Result<(), Error> {
        let (Some(current), false, None) = (self.current, self.waiting.is_empty(), &self.stopping)
        else {
            return Ok(());
        };
        if let Some(running) = &mut self.running
            && running.send_now(until).await
        {
            self.passing = Some(current);
        }
        Ok(())
    }

    async fn unsend(&mut self, turn: Uuid) -> Result<(), Error> {
        if !self.waiting.contains(&turn) {
            return Ok(());
        }
        if let Some(running) = &mut self.running {
            let _ = running.unsend(turn).await;
        }
        Ok(())
    }

    async fn stop_task(&mut self, task: &str) -> Result<(), Error> {
        if !self.tasks.contains_key(task) {
            return Ok(());
        }
        let asked = match &mut self.running {
            Some(running) => running.stop_task(task).await.is_ok(),
            None => false,
        };
        if !asked {
            self.task_ended(task, TaskStatus::Lost, None).await?;
        }
        Ok(())
    }

    async fn close(&mut self) -> Result<(), Error> {
        self.closing = true;
        match self.stopping {
            Some(_) => Ok(()),
            None => self.stop().await,
        }
    }

    fn installed(&self) -> Option<PathBuf> {
        let cli = match self.harness {
            Harness::ClaudeCode => &self.opts.claude,
            Harness::Codex => &self.opts.codex,
            Harness::Antigravity => &self.opts.antigravity,
        };
        std::fs::canonicalize(cli).ok()
    }

    async fn rest(&mut self) {
        if let Some(running) = self.running.take() {
            running.finish(EXIT_GRACE).await;
            (self.on_event)(Event::Process(None));
            self.unasked();
        }
    }

    async fn kill(&mut self) -> Result<(), Error> {
        if let Some(running) = self.running.take() {
            running.finish(Duration::ZERO).await;
            (self.on_event)(Event::Process(None));
            self.unasked();
        }
        self.stopping = None;
        let open = self.open();
        (self.current, self.waiting) = (None, Vec::new());
        for turn in open {
            self.end(turn, Outcome::Stopped, None).await?;
        }
        self.tasks_gone(TaskStatus::Stopped).await
    }

    async fn tasks_gone(&mut self, status: TaskStatus) -> Result<(), Error> {
        let tasks: Vec<String> = self.tasks.keys().cloned().collect();
        for task in tasks {
            self.task_ended(&task, status, None).await?;
        }
        Ok(())
    }

    async fn shut(&mut self, failed: bool) {
        let _ = self.tasks_gone(TaskStatus::Stopped).await;
        self.rest().await;
        if failed {
            for turn in self.open() {
                let _ = self.end(turn, Outcome::Failed, None).await;
            }
        }
    }

    async fn exited(&mut self) -> Result<(), Error> {
        let stderr = match self.running.take() {
            Some(running) => running.finish(EXIT_GRACE).await,
            None => String::new(),
        };
        (self.on_event)(Event::Process(None));
        self.unasked();
        let left = claude::tail(&stderr, 2000).0;
        let why = match left.is_empty() {
            true => format!("{} exited before the turn ended.", self.harness.title()),
            false => left,
        };
        let stopping = self.stopping.take();
        let open = self.open();
        (self.current, self.waiting) = (None, Vec::new());
        for turn in open {
            let stopped = stopping
                .as_ref()
                .is_some_and(|stopping| stopping.turns.contains(&turn));
            match stopped {
                true => self.end(turn, Outcome::Stopped, None).await?,
                false => self.end(turn, Outcome::Failed, Some(why.clone())).await?,
            }
        }
        self.tasks_gone(TaskStatus::Lost).await
    }

    async fn frames(&mut self, frames: std::io::Result<Option<Vec<Frame>>>) -> Result<(), Error> {
        let frames = match frames {
            Ok(Some(frames)) => frames,
            Ok(None) | Err(_) => return self.exited().await,
        };
        let had_frames = !frames.is_empty();
        for frame in frames {
            self.frame(frame).await?;
        }
        if had_frames {
            if self.is_quiet() {
                self.quiet_since = Some(Instant::now());
            } else {
                self.quiet_since = None;
            }
        }
        Ok(())
    }

    async fn frame(&mut self, frame: Frame) -> Result<(), Error> {
        let passing = matches!(frame, Frame::TaskBegan(_) | Frame::Stream(_) | Frame::Asks { .. });
        if !passing && frame != Frame::Other {
            for task in std::mem::take(&mut self.listed) {
                self.track(task).await?;
            }
        }
        match frame {
            Frame::Init { session, cwd } => self.began(session, cwd).await,
            Frame::Message { message, state } => self.message(message, state).await,
            Frame::Refused { message, why } => self.refused(message, why).await,
            Frame::Items(items) => self.items(items).await,
            Frame::Stream(part) => {
                self.stream(part);
                Ok(())
            }
            Frame::Result(turned) => self.turned(turned).await,
            Frame::TaskBegan(task) => self.task_began(task).await,
            Frame::Tasks(listed) => self.tasks_listed(listed).await,
            Frame::TaskEnded(ended) => self.task_reported(ended).await,
            Frame::Asks { request, message } => self.asks(request, message).await,
            Frame::Approval(approval) => {
                self.approvals.push(approval);
                (self.on_event)(Event::Approvals(self.approvals.clone()));
                Ok(())
            }
            Frame::Resolved(approval) => {
                match self.held.iter().position(|held| held.request == approval) {
                    Some(at) => self.unhold(at),
                    None => self.resolved(&approval),
                }
                Ok(())
            }
            Frame::Other => Ok(()),
        }?;
        let shots = match &mut self.running {
            Some(running) => running.shots(),
            None => Vec::new(),
        };
        for shot in shots {
            self.keep(shot).await?;
        }
        Ok(())
    }

    fn resolved(&mut self, approval: &str) {
        let asked = self.approvals.len();
        self.approvals.retain(|asking| asking.id != approval);
        if self.approvals.len() != asked {
            (self.on_event)(Event::Approvals(self.approvals.clone()));
        }
    }

    fn unasked(&mut self) {
        self.held.clear();
        if !self.approvals.is_empty() {
            self.approvals.clear();
            (self.on_event)(Event::Approvals(Vec::new()));
        }
    }

    fn is_read_only(&self) -> bool {
        self.spawned.permission_mode.as_deref() == Some("read-only")
    }

    async fn asks(&mut self, request: String, message: Value) -> Result<(), Error> {
        let Some(serve) = self.opts.serve.clone() else { return self.reply(&request, None).await };
        if message.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            self.cancelled(message.pointer("/params/requestId"));
            return self.reply(&request, None).await;
        }
        let asked = message.clone();
        let read_only = self.is_read_only();
        let served = tokio::task::spawn_blocking(move || match serve.wants(&asked) {
            Some(wanted) => Err(wanted),
            None => Ok(serve.handle_with_read_only(asked, read_only)),
        });
        match served.await {
            Ok(Ok(reply)) => self.reply(&request, reply).await,
            Ok(Err(wanted)) => {
                self.hold(request, message, wanted);
                Ok(())
            }
            Err(_) => self.reply(&request, None).await,
        }
    }

    async fn handle(&mut self, request: String, message: Value) -> Result<(), Error> {
        let read_only = self.is_read_only();
        let reply = match self.opts.serve.clone() {
            Some(serve) => {
                tokio::task::spawn_blocking(move || serve.handle_with_read_only(message, read_only))
                    .await
                    .ok()
                    .flatten()
            }
            None => None,
        };
        self.reply(&request, reply).await
    }

    async fn reply(&mut self, request: &str, reply: Option<Value>) -> Result<(), Error> {
        if let Some(running) = &mut self.running {
            let _ = running.answer(request, reply).await;
        }
        Ok(())
    }

    fn hold(&mut self, request: String, message: Value, wanted: Wanted) {
        if !self.held.iter().any(|held| held.wanted == wanted) {
            let approval = Approval {
                id: request.clone(),
                call: String::new(),
                asks: wanted.asks.clone(),
                command: None,
                reason: None,
                wider: wanted.wider(),
            };
            self.approvals.push(approval);
            (self.on_event)(Event::Approvals(self.approvals.clone()));
        }
        let since = Instant::now();
        self.held.push(Held { request, message, wanted, since });
    }

    async fn release(&mut self, approval: &str, answer: Answer) -> Result<bool, Error> {
        let Some(held) = self.held.iter().find(|held| held.request == approval) else {
            return Ok(false);
        };
        let wanted = held.wanted.clone();
        let (released, kept) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|held| held.wanted == wanted);
        self.held = kept;
        self.resolved(approval);
        for Access { path, write } in wanted.granted(answer).to_vec() {
            self.write(Body::Grant { path, write }).await?;
        }
        for held in released {
            match answer.allows() {
                true => self.handle(held.request, held.message).await?,
                false => {
                    let refused = refusal(&held.message, &wanted.refused());
                    self.reply(&held.request, refused).await?;
                }
            }
        }
        Ok(true)
    }

    async fn expire(&mut self) -> Result<(), Error> {
        let now = Instant::now();
        let due: Vec<Wanted> = self
            .held
            .iter()
            .filter(|held| held.since + self.opts.hold <= now)
            .map(|held| held.wanted.clone())
            .collect();
        let (due, kept): (Vec<Held>, Vec<Held>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|held| due.contains(&held.wanted));
        self.held = kept;
        for held in due {
            let told = refusal(&held.message, &held.wanted.unanswered());
            self.reply(&held.request, told).await?;
            self.resolved(&held.request);
        }
        Ok(())
    }

    fn cancelled(&mut self, call: Option<&Value>) {
        let Some(call) = call else { return };
        let gone = |held: &Held| held.message.get("id") == Some(call);
        if let Some(at) = self.held.iter().position(gone) {
            self.unhold(at);
        }
    }

    fn unhold(&mut self, at: usize) {
        let held = self.held.remove(at);
        match self.held.iter().find(|left| left.wanted == held.wanted) {
            Some(left) => {
                let (from, to) = (held.request, left.request.clone());
                for approval in self.approvals.iter_mut().filter(|a| a.id == from) {
                    approval.id = to.clone();
                }
                (self.on_event)(Event::Approvals(self.approvals.clone()));
            }
            None => self.resolved(&held.request),
        }
    }

    fn abandon(&mut self) {
        if !self.open().is_empty() {
            return;
        }
        for held in std::mem::take(&mut self.held) {
            self.resolved(&held.request);
        }
    }

    async fn keep(&mut self, shot: Shot) -> Result<(), Error> {
        let Some(turn) = self.owners.get(&shot.call).copied().or(self.current) else {
            return Ok(());
        };
        let Ok(bytes) = base64::decode(&shot.data) else { return Ok(()) };
        let Some(path) = self.kept(&bytes, shot.extension).await else { return Ok(()) };
        let item = Item::Picture { call: shot.call, path };
        self.write(Body::Item { turn, agent: None, item }).await
    }

    async fn kept(&self, bytes: &[u8], extension: &str) -> Option<String> {
        let beside = self.lb.get_file_by_id(self.thread).await.ok()?.parent;
        let imports = match self.child(beside, "imports").await {
            Some(imports) => imports,
            None => {
                let made = self.lb.create_file("imports", &beside, FileType::Folder);
                made.await.ok()?.id
            }
        };
        let taken = self.lb.get_children(&imports).await.ok()?;
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis();
        let name = (0..100)
            .map(|n| match n {
                0 => format!("thread_image_{at}.{extension}"),
                n => format!("thread_image_{at}_{n}.{extension}"),
            })
            .find(|name| taken.iter().all(|file| file.name != *name))?;
        let file = self.lb.create_file(&name, &imports, FileType::Document);
        let file = file.await.ok()?;
        self.lb.write_document(file.id, bytes).await.ok()?;
        Some(format!("imports/{name}"))
    }

    async fn began(&mut self, session: String, cwd: String) -> Result<(), Error> {
        if self.native.as_ref() != Some(&session) || self.session_needs_record {
            self.native = Some(session.clone());
            self.session_needs_record = false;
            let harness = self.harness.id().into();
            self.write(Body::Session { harness, native: session, cwd })
                .await?;
        }
        self.news_due = None;
        if self.current.is_some() {
            return Ok(());
        }
        let turn = Uuid::new_v4();
        let prompt = match self.news.is_empty() {
            true => "A background task finished.".to_string(),
            false => std::mem::take(&mut self.news).join("\n"),
        };
        self.current = Some(turn);
        self.write(Body::Start {
            turn,
            prompt,
            checkout: None,
            model: self.spawned.model.clone(),
            effort: self.spawned.effort.clone(),
            permission: self.spawned.permission_mode.clone(),
            from: Some(Origin::Task),
        })
        .await
    }

    async fn message(&mut self, message: Uuid, state: Lifecycle) -> Result<(), Error> {
        let Some(at) = self.waiting.iter().position(|turn| *turn == message) else {
            return Ok(());
        };
        match state {
            Lifecycle::Started => {
                self.waiting.remove(at);
                self.news.clear();
                if let Some(before) = self.current.replace(message) {
                    if let Some(stopping) = &mut self.stopping
                        && stopping.turns.contains(&before)
                    {
                        stopping.turns.insert(message);
                    }
                    self.end(before, Outcome::Steered, None).await?;
                }
                self.write(Body::Delivered { turn: message }).await
            }
            Lifecycle::Cancelled => {
                self.waiting.remove(at);
                self.end(message, Outcome::Stopped, None).await
            }
        }
    }

    async fn refused(&mut self, message: Uuid, why: String) -> Result<(), Error> {
        let Some(at) = self.waiting.iter().position(|turn| *turn == message) else {
            return Ok(());
        };
        self.waiting.remove(at);
        self.end(message, Outcome::Failed, Some(why)).await
    }

    async fn items(&mut self, items: Vec<(Option<String>, Item)>) -> Result<(), Error> {
        let written = |(agent, item): &(Option<String>, Item)| {
            agent.is_none() && matches!(item, Item::Thought { .. } | Item::Said { .. })
        };
        if items.iter().any(written)
            && let Some(whole) = self.writing.take()
        {
            (self.on_event)(Event::Writing(Writing { done: true, ..whole }));
        }
        for (agent, item) in items {
            let owner = match (&agent, &item) {
                (Some(agent), _) => self.owners.get(agent).copied(),
                (None, Item::Result { call, .. } | Item::Picture { call, .. }) => {
                    self.owners.get(call).copied()
                }
                _ => None,
            };
            let Some(turn) = owner.or(self.current) else { continue };
            if let Item::Call { call, .. } | Item::Subagent { agent: call, .. } = &item {
                self.owners.insert(call.clone(), turn);
            }
            if agent.is_none() && matches!(item, Item::Said { .. }) {
                self.answered = Some(turn);
            }
            self.write(Body::Item { turn, agent, item }).await?;
        }
        Ok(())
    }

    fn stream(&mut self, part: Stream) {
        let Some(turn) = self.current else { return };
        match part {
            Stream::Begin { thinking } => {
                self.writing = Some(Writing { turn, thinking, text: String::new(), done: false });
            }
            Stream::More(more) => {
                if let Some(writing) = &mut self.writing {
                    writing.text.push_str(&more);
                }
            }
            Stream::End => {
                if let Some(writing) = &mut self.writing {
                    writing.done = true;
                }
            }
        }
        if let Some(writing) = &self.writing {
            (self.on_event)(Event::Writing(writing.clone()));
        }
        self.writing = self.writing.take().filter(|writing| !writing.done);
    }

    async fn turned(&mut self, turned: Turned) -> Result<(), Error> {
        let first_waiting = || match self.waiting.is_empty() {
            true => None,
            false => Some(self.waiting.remove(0)),
        };
        let passed = self.passing.take();
        if turned.aborted
            && self.stopping.is_none()
            && passed.is_some_and(|passed| self.current != Some(passed))
        {
            return Ok(());
        }
        let Some(turn) = self.current.take().or_else(first_waiting) else { return Ok(()) };
        let asked = |turn: &Uuid| {
            self.stopping
                .as_ref()
                .is_some_and(|stopping| stopping.turns.contains(turn))
        };
        let (outcome, detail) = match (turned.aborted || asked(&turn), turned.is_error) {
            (true, _) if passed == Some(turn) && !asked(&turn) => (Outcome::Steered, None),
            (true, _) => (Outcome::Stopped, None),
            (false, false) => (Outcome::Done, None),
            (false, true) => (Outcome::Failed, turned.text.clone()),
        };
        if let (Outcome::Done, Some(text), false) =
            (outcome, &turned.text, self.answered == Some(turn))
        {
            let item = Item::Said { text: text.trim().to_string(), model: String::new() };
            self.write(Body::Item { turn, agent: None, item }).await?;
        }
        if outcome == Outcome::Done {
            self.capture_turn_settle(turn).await;
        }
        self.end(turn, outcome, detail.clone()).await?;
        for message in turned.messages {
            if let Some(at) = self.waiting.iter().position(|turn| *turn == message) {
                self.waiting.remove(at);
                self.end(message, outcome, detail.clone()).await?;
            }
        }
        self.abandon();
        Ok(())
    }

    async fn capture_turn_settle(&mut self, turn: Uuid) {
        if self.opts.auto_attach_embeds
            && let Ok(buffer) = read(self.lb, self.thread).await
        {
            let dir = self.dir.clone();
            let candidates = tokio::task::spawn_blocking(move || {
                scan_turn_artifacts(&buffer, turn, Some(&dir))
            })
            .await
            .unwrap_or_default();

            for candidate in candidates {
                let eligible = candidate.is_embed
                    && is_image_path(&candidate.local_path)
                    && candidate
                        .size_bytes
                        .is_some_and(|sz| sz <= DEFAULT_AUTO_ATTACH_MAX_BYTES)
                    && (!candidate.already_imported || candidate.updated_since_import);
                if !eligible {
                    continue;
                }
                if let Ok((_, Some(line))) = import_artifact_as(
                    self.lb,
                    self.thread,
                    &self.me,
                    &candidate.local_path,
                    candidate.rel_path.as_deref(),
                    Some(turn),
                    ConflictPolicy::NewSnapshot,
                )
                .await
                {
                    self.wrote = true;
                    (self.on_event)(Event::Line(line));
                    self.dirty.notify_one();
                }
            }
        }

        // Capture a lightweight local-only hidden git ref (`refs/lb/checkpoints/<thread>/<turn>`)
        // on every settled turn in a git repo (zero vault sync cost) so rewind can offer
        // "Revert files too" vs "Revert and keep changes".
        {
            let dir = self.dir.clone();
            let thread_id = self.thread;
            let _ = tokio::task::spawn_blocking(move || {
                crate::worktree::capture_local_checkpoint(&dir, thread_id, turn)
            })
            .await;
        }

        // When `capture_git_checkpoint` is enabled, update a single rolling `handoff_bundle.json`
        // artifact on turn settle whenever the repo is dirty or has unpushed commits, instead of
        // piling up unbounded per-turn diff files.
        if self.opts.capture_git_checkpoint {
            let dir = self.dir.clone();
            let packed = tokio::task::spawn_blocking(move || {
                crate::worktree::pack_handoff_bundle(&dir)
            })
            .await;
            if let Ok(Ok(Some(bundle))) = packed
                && bundle.manifest.is_dirty_or_unpushed()
                && let Ok(bytes) = bundle.to_json_bytes()
                && let Ok((_, Some(line))) = import_artifact_bytes_as(
                    self.lb,
                    self.thread,
                    &self.me,
                    crate::worktree::HANDOFF_BUNDLE_ARTIFACT_NAME,
                    Some(crate::worktree::HANDOFF_BUNDLE_ARTIFACT_NAME),
                    crate::worktree::HANDOFF_BUNDLE_ARTIFACT_NAME,
                    &bytes,
                    Some(turn),
                    ConflictPolicy::NewSnapshot,
                )
                .await
            {
                self.wrote = true;
                (self.on_event)(Event::Line(line));
                self.dirty.notify_one();
            }
        }
    }

    async fn task_began(&mut self, task: TaskBegan) -> Result<(), Error> {
        self.seen.insert(task.task.clone(), task.clone());
        let listed = self
            .listed
            .iter()
            .position(|listed| listed.task == task.task);
        if let Some(at) = listed {
            self.listed.remove(at);
        }
        let others = std::mem::take(&mut self.listed);
        for other in others {
            self.track(other).await?;
        }
        match self.tasks.contains_key(&task.task) {
            false if task.background || listed.is_some() => self.track(task).await,
            _ => Ok(()),
        }
    }

    async fn tasks_listed(&mut self, listed: Vec<TaskBegan>) -> Result<(), Error> {
        let gone: Vec<String> = self
            .tasks
            .keys()
            .filter(|task| listed.iter().all(|listed| listed.task != **task))
            .cloned()
            .collect();
        for task in gone {
            self.task_ended(&task, TaskStatus::Unknown, None).await?;
        }
        for task in listed {
            if self.tasks.contains_key(&task.task) {
                continue;
            }
            match self.seen.get(&task.task).cloned() {
                Some(known) => self.track(known).await?,
                None => self.listed.push(task),
            }
        }
        Ok(())
    }

    async fn track(&mut self, task: TaskBegan) -> Result<(), Error> {
        let owner = task
            .call
            .as_ref()
            .and_then(|call| self.owners.get(call).copied());
        let turn = owner.or(self.current);
        let tracked = Tracked { turn, call: task.call, runs: task.runs, title: task.title };
        let body = Body::Task {
            task: task.task.clone(),
            turn: tracked.turn,
            call: tracked.call.clone(),
            runs: tracked.runs,
            title: tracked.title.clone(),
            status: TaskStatus::Running,
            summary: None,
        };
        self.tasks.insert(task.task, tracked);
        self.write(body).await
    }

    async fn task_reported(&mut self, ended: TaskEnded) -> Result<(), Error> {
        self.seen.remove(&ended.task);
        let Some(tracked) = self.tasks.get(&ended.task) else { return Ok(()) };
        let call = tracked.call.clone().or(ended.call.clone());
        let (turn, runs) = (tracked.turn, tracked.runs);
        let came_out = match ended.status {
            TaskStatus::Failed => "failed",
            TaskStatus::Stopped => "was stopped",
            _ => "finished",
        };
        let news = match runs {
            TaskKind::Agent => format!("Agent \"{}\" {came_out}", tracked.title),
            _ if ended.summary.trim().is_empty() => format!("{} {came_out}", tracked.title),
            _ => claude::one_line(&ended.summary),
        };
        if ended.status != TaskStatus::Stopped {
            self.news.push(news);
            self.news_due = Some(Instant::now() + NEWS_GRACE);
        }
        let ok = ended.status != TaskStatus::Failed;
        let detail = match (ended.report, runs, &call) {
            (true, _, _) => Some(claude::report(&ended.summary)),
            (false, TaskKind::Command, Some(call)) => {
                let output = ended.output.as_deref().map(claude::ending);
                let running = self.running.as_mut();
                running.and_then(|running| running.finished(call, &output.unwrap_or_default()))
            }
            _ => None,
        };
        if let (Some(detail), Some(turn), Some(call)) = (detail, turn, call) {
            let item = Item::Result { call, ok, detail };
            self.write(Body::Item { turn, agent: None, item }).await?;
        }
        let summary = claude::summary(&ended.summary).filter(|_| !ended.report);
        self.task_ended(&ended.task, ended.status, summary).await
    }

    async fn task_ended(
        &mut self, task: &str, status: TaskStatus, summary: Option<String>,
    ) -> Result<(), Error> {
        let Some(tracked) = self.tasks.remove(task) else { return Ok(()) };
        self.write(Body::Task {
            task: task.to_string(),
            turn: tracked.turn,
            call: tracked.call,
            runs: tracked.runs,
            title: tracked.title,
            status,
            summary,
        })
        .await
    }
}

pub(crate) fn refusal(message: &Value, text: &str) -> Option<Value> {
    let id = message.get("id")?.clone();
    let result = json!({"content": [{"type": "text", "text": text}], "isError": true});
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn buffer_before_turn(buffer: &lb_rs::model::thread::Buffer, to: Uuid) -> lb_rs::model::thread::Buffer {
    let mut prefix = lb_rs::model::thread::Buffer::default();
    for line in buffer.lines() {
        if matches!(&line.body, Body::Start { turn, .. } if *turn == to) {
            break;
        }
        prefix.push(line.clone());
    }
    prefix
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::thread::{Buffer, Line};

    fn line(body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: "alice".into(), device: "mac".into(), body }
    }

    #[test]
    fn buffer_before_turn_excludes_rewound_and_subsequent_turns() {
        let mut buffer = Buffer::default();
        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        buffer.push(line(Body::Session {
            harness: "claude_code".into(),
            native: "c1".into(),
            cwd: "/repo".into(),
        }));
        buffer.push(line(Body::Start {
            turn: t1,
            prompt: "first".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buffer.push(line(Body::Item {
            turn: t1,
            agent: None,
            item: Item::Said { text: "answer one".into(), model: "m".into() },
        }));
        buffer.push(line(Body::End { turn: t1, outcome: Outcome::Done, detail: None }));
        buffer.push(line(Body::Start {
            turn: t2,
            prompt: "second to rewind".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buffer.push(line(Body::Item {
            turn: t2,
            agent: None,
            item: Item::Said { text: "secret rewound answer".into(), model: "m".into() },
        }));
        buffer.push(line(Body::End { turn: t2, outcome: Outcome::Done, detail: None }));

        let prefix = buffer_before_turn(&buffer, t2);
        assert_eq!(prefix.turns().len(), 1);
        assert_eq!(prefix.turns()[0].prompt, "first");
        let seed = build_handoff_seed(&prefix, None);
        assert!(seed.contains("first"));
        assert!(!seed.contains("second to rewind"));
        assert!(!seed.contains("secret rewound answer"));

        let empty_prefix = buffer_before_turn(&buffer, t1);
        assert!(empty_prefix.turns().is_empty());
    }

    #[tokio::test]
    async fn capture_turn_settle_skips_git_checkpoint_outside_git_repo() {
        let lb = test_utils::test_core_with_account().await;
        let thread = lb.create_at_path("non-git.thread").await.unwrap().id;
        let dir = std::env::temp_dir().join(format!("lb-non-git-settle-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut opts = Options::new(dir.clone());
        opts.auto_attach_embeds = false;
        opts.capture_git_checkpoint = true;
        let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };
        let dirty = Notify::new();
        let mut events = Vec::new();
        let mut host = Host {
            lb: &lb,
            thread,
            me,
            opts: &opts,
            on_event: |e| events.push(e),
            dirty: &dirty,
            harness: opts.harness,
            running: None,
            spawned: Settings::default(),
            ran: None,
            checked: true,
            native: None,
            dir: dir.clone(),
            seed: None,
            inject_seed_on_resume: false,
            session_needs_record: false,
            pending_handoff: None,
            current: None,
            waiting: Vec::new(),
            writing: None,
            owners: HashMap::new(),
            seen: HashMap::new(),
            listed: Vec::new(),
            tasks: HashMap::new(),
            news: Vec::new(),
            news_due: None,
            approvals: Vec::new(),
            held: Vec::new(),
            stopping: None,
            passing: None,
            rewind: None,
            answered: None,
            quiet_since: None,
            rest_after: REST_AFTER,
            settling: false,
            closing: false,
            wrote: false,
        };

        host.capture_turn_settle(Uuid::new_v4()).await;

        assert!(events.is_empty(), "non-git dir must not emit git_checkpoint.json artifact");
        let saved = read(&lb, thread).await.unwrap();
        assert!(saved.artifacts().is_empty(), "no null checkpoint artifact should be written");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_test_host<'a, S: Server, D: LocalDocuments, F: FnMut(Event)>(
        lb: &'a Lb<S, D>, thread: Uuid, opts: &'a Options, dirty: &'a Notify, on_event: F,
    ) -> Host<'a, S, D, F> {
        let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };
        Host {
            lb,
            thread,
            me,
            opts,
            on_event,
            dirty,
            harness: opts.harness,
            running: None,
            spawned: Settings::default(),
            ran: None,
            checked: true,
            native: Some("sess-test".into()),
            dir: opts.dir.clone(),
            seed: None,
            inject_seed_on_resume: false,
            session_needs_record: false,
            pending_handoff: None,
            current: None,
            waiting: Vec::new(),
            writing: None,
            owners: HashMap::new(),
            seen: HashMap::new(),
            listed: Vec::new(),
            tasks: HashMap::new(),
            news: Vec::new(),
            news_due: None,
            approvals: Vec::new(),
            held: Vec::new(),
            stopping: None,
            passing: None,
            rewind: None,
            answered: None,
            quiet_since: None,
            rest_after: REST_AFTER,
            settling: false,
            closing: false,
            wrote: false,
        }
    }

    #[tokio::test]
    async fn incoming_frames_while_quiet_reset_quiet_since() {
        let lb = test_utils::test_core_with_account().await;
        let thread = lb.create_at_path("quiet-reset.thread").await.unwrap().id;
        let dir = std::env::temp_dir().join(format!("lb-quiet-reset-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let opts = Options::new(dir.clone());
        let dirty = Notify::new();
        let mut host = make_test_host(&lb, thread, &opts, &dirty, |_| {});

        let start = Instant::now();
        host.quiet_since = Some(start);
        assert!(host.is_quiet());

        tokio::time::sleep(Duration::from_millis(15)).await;
        // Empty batch must not move `quiet_since`.
        host.frames(Ok(Some(Vec::new()))).await.unwrap();
        assert_eq!(host.quiet_since, Some(start));

        // Any non-empty frame batch resets `quiet_since` to now, pushing out `REST_AFTER`.
        host.frames(Ok(Some(vec![Frame::Other]))).await.unwrap();
        let refreshed = host.quiet_since.expect("still quiet after Frame::Other");
        assert!(refreshed > start, "incoming frame must refresh quiet_since");

        // Starting a background task transitions `is_quiet()` to false and clears `quiet_since`.
        host.frames(Ok(Some(vec![Frame::TaskBegan(TaskBegan {
            task: "subagent-1".into(),
            call: None,
            runs: TaskKind::Agent,
            title: "Researcher".into(),
            background: true,
        })])))
        .await
        .unwrap();
        assert!(!host.is_quiet());
        assert_eq!(host.quiet_since, None);

        // Ending the background task restores `is_quiet()` and restarts the quiet timer.
        tokio::time::sleep(Duration::from_millis(15)).await;
        host.frames(Ok(Some(vec![Frame::TaskEnded(TaskEnded {
            task: "subagent-1".into(),
            call: None,
            status: TaskStatus::Stopped,
            summary: String::new(),
            report: false,
            output: None,
        })])))
        .await
        .unwrap();
        assert!(host.is_quiet());
        assert!(
            host.quiet_since.is_some_and(|t| t > refreshed),
            "ending last task must restart quiet_since"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn active_antigravity_subagent_keeps_host_alive_past_rest_after_until_ended() {
        let python = std::process::Command::new("python3")
            .arg("--version")
            .output();
        if !python.is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: fake_agy.py needs python3");
            return;
        }
        let lb = test_utils::test_core_with_account().await;
        let thread = lb.create_at_path("agy-rest.thread").await.unwrap().id;
        let dir = std::env::temp_dir().join(format!("lb-agy-rest-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut opts = Options::new(dir.clone());
        opts.harness = Harness::Antigravity;
        opts.antigravity = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agy.py"));
        let dirty = Notify::new();

        let (cmd_tx, mut cmd_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let mut host = make_test_host(&lb, thread, &opts, &dirty, |e| {
            let _ = ev_tx.send(e);
        });
        host.checked = false;
        host.native = None;
        // Short rest timeout so we prove the subprocess survives well past `rest_after` while
        // the async subagent is alive, then rests cleanly once the subagent finishes.
        host.rest_after = Duration::from_millis(120);

        let drive = async move {
            cmd_tx
                .send(Command::Send {
                    prompt: "subagent:450 research".into(),
                    model: None,
                    effort: None,
                    service_tier: None,
                    permission_mode: None,
                })
                .unwrap();

            let mut saw_running_task = false;
            let mut saw_turn_end = false;
            let mut saw_done_task = false;
            let mut rested_early = false;

            let deadline = tokio::time::sleep(Duration::from_secs(10));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    Some(ev) = ev_rx.recv() => match ev {
                        Event::Line(line) => match line.body {
                            Body::Task { status: TaskStatus::Running, runs: TaskKind::Agent, .. } => {
                                saw_running_task = true;
                            }
                            Body::End { .. } => {
                                saw_turn_end = true;
                            }
                            Body::Task { status: TaskStatus::Done, runs: TaskKind::Agent, .. } => {
                                saw_done_task = true;
                            }
                            _ => {}
                        },
                        Event::Process(None) => {
                            if !saw_done_task {
                                rested_early = true;
                            }
                            break;
                        }
                        _ => {}
                    },
                    _ = &mut deadline => panic!("timed out waiting for rest after subagent finished"),
                }
            }
            assert!(saw_running_task, "async subagent should be tracked as Running");
            assert!(saw_turn_end, "parent turn should finish before subagent completes");
            assert!(saw_done_task, "subagent should complete before host rests");
            assert!(!rested_early, "host must NOT kill subprocess while async subagent is running");
            cmd_tx.send(Command::Close).unwrap();
        };

        let (res, ()) = tokio::join!(host.run(&mut cmd_rx), drive);
        res.unwrap();
        host.shut(false).await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
