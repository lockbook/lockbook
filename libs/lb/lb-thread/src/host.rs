use crate::harness::{
    self, Approval, Frame, Harness, Lifecycle, Picture, Rewound, Running, Session, Shot, Spawn,
    Stream, TaskBegan, TaskEnded, Turned,
};
use crate::remote::PATIENCE;
use crate::session::{Command, Lease, lost};
use crate::{
    Access, Answer, Error, Event, Me, Options, Wanted, Writing, append, checkout, embeds, media,
    push, push_lines, read, sync,
};
use crate::{claude, remote};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::thread::{Body, Control, Item, Origin, Outcome, TaskKind, TaskStatus};
use lb_rs::service::events::{Actor, Event as LbEvent};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::future::pending;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use uuid::Uuid;

pub(crate) const FIRST_RETRY: Duration = Duration::from_secs(1);
pub(crate) const LAST_RETRY: Duration = Duration::from_secs(10);
const STOP_GRACE: Duration = Duration::from_secs(5);
const EXIT_GRACE: Duration = Duration::from_secs(3);
const REST_AFTER: Duration = Duration::from_secs(5 * 60);
const NEWS_GRACE: Duration = Duration::from_secs(3);

pub async fn host<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, opts: &Options, mut commands: UnboundedReceiver<Command>,
    on_event: impl FnMut(Event),
) -> Result<(), Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: opts.device.clone() };
    let _lease = Lease::take(lb, thread).await?;
    let v3 = lb.is_v3(thread).await?;
    let (dirty, finished) = (Notify::new(), AtomicBool::new(false));
    let pushing = async {
        let mut retry = None;
        loop {
            match &mut retry {
                None => dirty.notified().await,
                Some(wait) => {
                    if timeout(*wait, dirty.notified()).await.is_err() {
                        *wait = (*wait * 2).min(LAST_RETRY);
                    }
                }
            }
            if finished.load(Ordering::SeqCst) {
                break;
            }
            if v3 && push_lines(lb, thread).await.is_ok() {
                retry = None;
                continue;
            }
            let _ = lb.sync().await;
            if v3 {
                retry.get_or_insert(FIRST_RETRY);
            }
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
            v3,
            refresh: false,
            expected: None,
            ready: None,
            published: Vec::new(),
            process: Uuid::nil(),
            harness: opts.harness,
            running: None,
            spawned: Settings::default(),
            ran: None,
            checked: false,
            native: None,
            dir: opts.dir.clone(),
            seed: None,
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
            settling: false,
            closing: false,
            wrote: false,
        };
        let hosted = host.run(&mut commands).await;
        host.shut(hosted.is_err()).await;
        let cleared = host.publish().await;
        let hosted = hosted.and(cleared);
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
    v3: bool,
    refresh: bool,
    expected: Option<(Uuid, Instant)>,
    ready: Option<Uuid>,
    published: Vec<Approval>,
    process: Uuid,

    harness: Harness,
    running: Option<Running>,
    spawned: Settings,
    ran: Option<PathBuf>,
    checked: bool,
    native: Option<String>,
    dir: PathBuf,
    seed: Option<String>,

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
    async fn run(&mut self, commands: &mut UnboundedReceiver<Command>) -> Result<(), Error> {
        let mut listening = true;
        let mut events = self.lb.subscribe();
        let remote = self.v3 && self.opts.remote;
        if remote && Lease::session(&self.lb.config.writeable_path, self.thread).is_some() {
            self.check().await?;
            self.refresh = true;
        }
        loop {
            self.publish().await?;
            if remote && self.refresh && !self.closing {
                self.refresh = false;
                self.receive().await?;
                continue;
            }
            let idle = self.current.is_none() && self.waiting.is_empty();
            let quiet = idle && self.tasks.is_empty() && self.held.is_empty();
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
                (None, None, Some(since)) if self.running.is_some() => since + REST_AFTER,
                _ => now + Duration::from_secs(60 * 60),
            };
            let holding = self
                .held
                .iter()
                .map(|held| held.since + self.opts.hold)
                .min()
                .filter(|_| !remote);
            let deadline = holding.map_or(deadline, |until| until.min(deadline));
            tokio::select! {
                command = commands.recv(), if listening => match command {
                    Some(command) => self.command(command).await?,
                    None => {
                        listening = false;
                        self.close().await?;
                    }
                },
                event = events.recv(), if remote && !self.closing => match event {
                    Ok(LbEvent::DocumentWritten(id, Actor::Sync | Actor::User(Some(_)))) if id == self.thread => self.refresh = true,
                    Ok(LbEvent::IpcChangesApplied) | Err(RecvError::Lagged(_)) => self.refresh = true,
                    Err(RecvError::Closed) => return Ok(()),
                    _ => {}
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

    async fn publish(&mut self) -> Result<(), Error> {
        if self.v3 && self.opts.remote && self.published != self.approvals {
            self.published.clone_from(&self.approvals);
            let turn = self.current.or_else(|| self.waiting.first().copied());
            let action = Control::Approvals { turn, pending: self.published.clone() };
            self.write(Body::Control { action }).await?;
        }
        Ok(())
    }

    fn approval_id(&self, request: &str) -> String {
        format!("{}/{request}", self.process)
    }

    async fn receive(&mut self) -> Result<(), Error> {
        if !self.checked || self.native.is_none() {
            return Ok(());
        }
        let buffer = self.lb.verified_thread(self.thread).await?;
        let Some(s) = buffer.session() else { return Ok(()) };
        if !remote::local(&self.lb.config.writeable_path, self.thread, &buffer)
            || s.by != self.me.by
            || s.device != self.me.device
            || Some(s.native) != self.native.as_deref()
            || s.harness != self.harness.id()
            || self.dir != Path::new(s.cwd)
        {
            return Err(Error::Thread("The host session changed.".into()));
        }
        for line in buffer.lines() {
            let Body::Control { action } = &line.body else { continue };
            match action {
                Control::Answer { approval, answer } => {
                    let approval = approval.clone();
                    self.command(Command::Approve { approval, answer: *answer })
                        .await?;
                }
                Control::Stop { turn } if self.stopping.is_none() => {
                    if self.current == Some(*turn) {
                        self.stop().await?;
                    } else if self.waiting.contains(turn) {
                        self.unsend(*turn).await?;
                    }
                }
                Control::StopTask { task, started }
                    if self.tasks.contains_key(task)
                        && remote::task_start(&buffer, task) == Some(*started) =>
                {
                    self.stop_task(task).await?;
                }
                _ => {}
            }
        }
        if self.current.is_some()
            || !self.waiting.is_empty()
            || self.stopping.is_some()
            || self.rewind.is_some()
        {
            return Ok(());
        }
        let Some(next) = remote::queued(&buffer).into_iter().next() else { return Ok(()) };
        let Body::Control {
            action:
                Control::Send {
                    session,
                    prompt,
                    model,
                    effort,
                    service_tier,
                    permission,
                    replace,
                    grant,
                },
        } = &next.body
        else {
            return Ok(());
        };
        let permission_mode = permission.clone();
        if self.running.is_some()
            && !self.tasks.is_empty()
            && self.spawned.permission_mode != permission_mode
        {
            return Ok(());
        }
        let access = grant.and_then(|id| {
            remote::requested(&buffer, &self.me.by)
                .filter(|(call, _)| *call == id)
                .map(|(_, ask)| ask)
        });
        let replacing = replace.is_some() && self.harness == Harness::Codex;
        let interrupted = replacing && buffer.lines().any(|line| {
            matches!(
                line.body, Body::Control { action: Control::Replacing { turn } } if turn == next.id
            )
        });
        if interrupted
            || *session != s.id
            || replace.is_some_and(|id| buffer.turn(id).is_none())
            || (grant.is_some() && access.is_none())
        {
            self.write(Body::Start {
                turn: next.id,
                prompt: prompt.clone(),
                checkout: None,
                model: model.clone(),
                effort: effort.clone(),
                service_tier: service_tier.clone(),
                permission: permission_mode,
                from: None,
            })
            .await?;
            if interrupted {
                return self.end(next.id, Outcome::Lost, None).await;
            }
            return self
                .end(
                    next.id,
                    Outcome::Failed,
                    Some("The session changed before this message arrived.".into()),
                )
                .await;
        }
        if next.device != self.me.device && self.ready != Some(next.id) {
            self.arrive(next.id, prompt).await;
            self.refresh = true;
            return Ok(());
        }
        if replacing {
            self.write(Body::Control { action: Control::Replacing { turn: next.id } })
                .await?;
        }
        if let Some(ask) = access {
            self.write(Body::Grant { path: ask.path, write: ask.write })
                .await?;
        }
        self.rewind = *replace;
        let settings = Settings { model: model.clone(), effort: effort.clone(), permission_mode };
        self.send(next.id, prompt.clone(), settings, service_tier.clone())
            .await
    }

    async fn command(&mut self, command: Command) -> Result<(), Error> {
        match command {
            Command::Send { .. } if self.closing => Ok(()),
            Command::Send { prompt, model, effort, service_tier, permission_mode } => {
                self.settling = false;
                self.send(
                    Uuid::new_v4(),
                    prompt,
                    Settings { model, effort, permission_mode },
                    service_tier,
                )
                .await
            }
            Command::Stop => self.stop().await,
            Command::SendNow => self.send_now().await,
            Command::Unsend(turn) => self.unsend(turn).await,
            Command::Rewind(turn) => {
                self.rewind = Some(turn);
                Ok(())
            }
            Command::Grant { path, write } => self.write(Body::Grant { path, write }).await,
            Command::StopTask(task) => self.stop_task(&task).await,
            Command::Approve { approval, answer } => {
                if !self.approvals.iter().any(|asked| {
                    asked.id == approval && (answer != Answer::AllowWider || asked.wider.is_some())
                }) {
                    return Ok(());
                }
                let Some((_, request)) = approval.split_once('/') else { return Ok(()) };
                if self.release(request, answer).await? {
                    return Ok(());
                }
                if let Some(running) = &mut self.running {
                    running.approve(request, answer.allows()).await;
                }
                self.resolved(request);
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
            if self.v3 && matches!(line.body, Body::Session { .. }) {
                Lease::register(&self.lb.config.writeable_path, self.thread, line.id)?;
                self.refresh = true;
            }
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
        self.refresh |= self.v3;
        self.write(Body::End { turn, outcome, detail }).await
    }

    fn open(&self) -> Vec<Uuid> {
        let waiting = self.waiting.iter().copied();
        self.current.into_iter().chain(waiting).collect()
    }

    async fn check(&mut self) -> Result<(), Error> {
        let _ = sync(self.lb).await;
        let buffer = read(self.lb, self.thread).await?;
        let session = buffer.session();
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
            && (s.by != self.me.by
                || s.device != self.me.device
                || (self.v3
                    && !remote::local(&self.lb.config.writeable_path, self.thread, &buffer)))
        {
            return Err(Error::Thread(format!(
                "This thread's session is on {}'s device {}. Fork it to continue here.",
                s.by, s.device
            )));
        }
        if let Some(s) = &session {
            self.dir = PathBuf::from(s.cwd);
            self.native = Some(s.native.to_string());
        }
        self.seed = buffer.fork().map(|fork| fork.seed.to_string());
        for line in lost(&buffer, &self.me) {
            append(self.lb, self.thread, &line).await?;
            self.wrote = true;
            (self.on_event)(Event::Line(line));
        }
        self.checked = true;
        Ok(())
    }

    async fn send(
        &mut self, turn: Uuid, prompt: String, asked: Settings, service_tier: Option<String>,
    ) -> Result<(), Error> {
        if !self.checked {
            self.check().await?;
        }
        let rewind = self.rewind.take();
        if rewind.is_some() {
            match self.open().is_empty() {
                true => {
                    self.rest().await;
                    self.tasks_gone(TaskStatus::Stopped).await?;
                }
                false => self.kill().await?,
            }
            self.news.clear();
            self.news_due = None;
        }
        let quiet = self.open().is_empty() && self.tasks.is_empty();
        let moved = self.running.is_some() && self.ran != self.installed();
        if moved && !quiet {
            self.kill().await?;
        } else if self.running.is_some() && (moved || self.spawned != asked) && quiet {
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
                    self.process = Uuid::new_v4();
                    self.spawned = settings.clone();
                    self.ran = installed;
                }
                Err(err) => failed = Some(err.to_string()),
            }
        }

        let start = Body::Start {
            turn,
            prompt: prompt.clone(),
            checkout: checkout(&self.dir),
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            permission: settings.permission_mode,
            service_tier: service_tier.clone(),
            from: None,
        };
        if let Some(why) = failed {
            self.write(start).await?;
            return self.end(turn, Outcome::Failed, Some(why)).await;
        }

        let told = match &self.seed {
            Some(seed) if fresh => format!("{seed}\n\n{prompt}"),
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
                        self.dir = PathBuf::from(&cwd);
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

    async fn arrive(&mut self, turn: Uuid, prompt: &str) {
        let until = match self.expected {
            Some((expected, until)) if expected == turn => until,
            _ => Instant::now() + PATIENCE,
        };
        self.expected = Some((turn, until));
        let lb = self.lb.clone();
        let syncing = tokio::spawn(async move {
            drop(lb.syncer.lock().await);
            sync(&lb).await
        });
        let _ = timeout_at(until, syncing).await;
        let wanted = embeds(prompt).into_iter().filter_map(media).count();
        if self.pictures(prompt).await.len() == wanted || Instant::now() >= until {
            self.ready = Some(turn);
        } else {
            sleep(Duration::from_millis(500)).await;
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
        let media = media(link)?;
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
        (!bytes.is_empty()).then(|| Picture { media, data: base64::encode(bytes) })
    }

    async fn child(&self, folder: Uuid, name: &str) -> Option<Uuid> {
        let children = self.lb.get_children(&folder).await.ok()?;
        children
            .into_iter()
            .find(|child| child.name == name)
            .map(|child| child.id)
    }

    async fn send_now(&mut self) -> Result<(), Error> {
        let (Some(current), false, None) = (self.current, self.waiting.is_empty(), &self.stopping)
        else {
            return Ok(());
        };
        if let Some(running) = &mut self.running
            && running.send_now().await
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
        for frame in frames {
            self.frame(frame).await?;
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
            Frame::Approval(mut approval) => {
                approval.id = self.approval_id(&approval.id);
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
        let approval = self.approval_id(approval);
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

    async fn asks(&mut self, request: String, message: Value) -> Result<(), Error> {
        let Some(serve) = self.opts.serve.clone() else { return self.reply(&request, None).await };
        if message.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            self.cancelled(message.pointer("/params/requestId"));
            return self.reply(&request, None).await;
        }
        let asked = message.clone();
        let served = tokio::task::spawn_blocking(move || match serve.wants(&asked) {
            Some(wanted) => Err(wanted),
            None => Ok(serve.handle(asked)),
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
        let reply = match self.opts.serve.clone() {
            Some(serve) => tokio::task::spawn_blocking(move || serve.handle(message))
                .await
                .ok()
                .flatten(),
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
                id: self.approval_id(&request),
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
                let (from, to) = (self.approval_id(&held.request), self.approval_id(&left.request));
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
        if self.native.as_ref() != Some(&session) {
            self.native = Some(session.clone());
            self.dir = PathBuf::from(&cwd);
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
            service_tier: None,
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
        self.refresh |= self.v3 && self.tasks.is_empty();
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
