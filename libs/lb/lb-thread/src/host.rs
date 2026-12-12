//! Persistent live Claude Code session host: keeps one `claude -p` process alive across
//! turns, supports steering / queuing / Send Now / Unsend, rewinding to edit an earlier message,
//! background task tracking, pasted image attachments, and saving tool-call pictures.

use crate::b64;
use crate::claude::{
    self, Lifecycle, LiveFrame, LiveRunning, LiveSession, LiveSpawn, Picture, Shot, TaskBegan,
    TaskEnded, Turned,
};
use crate::harness::{Stream, one_line, tail};
use crate::{Error, Event, Me, Options, Writing, append, checkout, push, read, sync};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::thread::{
    Body, Buffer, EndReason, Item, Line, Origin, Outcome, TaskKind, TaskStatus,
};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::future::pending;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;
use uuid::Uuid;

const STOP_GRACE: Duration = Duration::from_secs(5);
const EXIT_GRACE: Duration = Duration::from_secs(3);
const REST_AFTER: Duration = Duration::from_secs(5 * 60);
const NEWS_GRACE: Duration = Duration::from_secs(3);
const LEASE_TRIES: usize = 20;
const LEASE_WAIT: Duration = Duration::from_millis(25);

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    Send {
        prompt: String,
        model: Option<String>,
        effort: Option<String>,
        permission_mode: Option<String>,
    },
    Stop,
    SendNow,
    Unsend(Uuid),
    Rewind(Uuid),
    StopTask(String),
    Settle,
    Close,
}

/// Runs a persistent Claude Code session host for `thread`, reading [`Command`]s until `Close`,
/// `Settle`, or channel drop.
pub async fn host<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, opts: &Options, mut commands: UnboundedReceiver<Command>,
    on_event: impl FnMut(Event),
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
            running: None,
            spawned: Settings::default(),
            import: claude::Import::default(),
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

/// Marks any turns or background tasks left open by this device when no live session owns the
/// lease as lost.
pub async fn recover<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, device: &str,
) -> Result<Vec<Line>, Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: device.to_string() };
    let Ok(_lease) = Lease::take(lb, thread).await else { return Ok(Vec::new()) };
    let lines = lost(&read(lb, thread).await?, &me);
    for line in &lines {
        append(lb, thread, line).await?;
    }
    if !lines.is_empty() {
        let _ = push(lb, thread).await;
    }
    Ok(lines)
}

pub fn lost(buffer: &Buffer, me: &Me) -> Vec<Line> {
    let mine = |by: &str, device: &str| by == me.by && device == me.device;
    let turns = buffer.turns();
    let ends = turns
        .iter()
        .filter(|turn| turn.is_open() && mine(&turn.start.by, &turn.start.device))
        .map(|turn| Body::End {
            turn: turn.id,
            outcome: Outcome::Stopped,
            detail: None,
            reason: Some(EndReason::Lost),
        });
    let tasks = buffer.tasks();
    let tasks = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Running && mine(task.by, task.device))
        .map(|task| Body::Task {
            task: task.id.to_string(),
            turn: task.turn,
            call: task.call.map(str::to_string),
            runs: task.runs,
            title: task.title.to_string(),
            status: TaskStatus::Lost,
            summary: None,
        });
    ends.chain(tasks).map(|body| me.line(body)).collect()
}

pub struct Lease(#[allow(dead_code)] File);

impl Lease {
    pub async fn take<S: Server, D: LocalDocuments>(
        lb: &Lb<S, D>, thread: Uuid,
    ) -> Result<Self, Error> {
        let dir = match lb.config.writeable_path.as_str() {
            "" => std::env::temp_dir().join("lockbook-threads"),
            path => Path::new(path).join("threads"),
        };
        std::fs::create_dir_all(&dir)?;
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join(format!("{thread}.lock")))?;
        for _ in 0..LEASE_TRIES {
            match file.try_lock() {
                Ok(()) => return Ok(Self(file)),
                Err(TryLockError::WouldBlock) => tokio::time::sleep(LEASE_WAIT).await,
                Err(TryLockError::Error(err)) => return Err(err.into()),
            }
        }
        Err(Error::Thread(
            "This thread's session is already running on this device, in another window or a \
             terminal."
                .into(),
        ))
    }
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

    running: Option<LiveRunning>,
    spawned: Settings,
    import: claude::Import,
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

    stopping: Option<Stopping>,
    passing: Option<Uuid>,
    rewind: Option<Uuid>,
    answered: Option<Uuid>,
    quiet_since: Option<Instant>,
    settling: bool,
    closing: bool,
    wrote: bool,
}

async fn next(running: &mut Option<LiveRunning>) -> std::io::Result<Option<String>> {
    match running {
        Some(running) => running.stdout.next_line().await,
        None => pending().await,
    }
}

impl<S: Server, D: LocalDocuments, F: FnMut(Event)> Host<'_, S, D, F> {
    async fn run(&mut self, commands: &mut UnboundedReceiver<Command>) -> Result<(), Error> {
        let mut listening = true;
        loop {
            let idle = self.current.is_none() && self.waiting.is_empty();
            let quiet = idle && self.tasks.is_empty();
            match (quiet, self.quiet_since) {
                (true, None) => self.quiet_since = Some(Instant::now()),
                (false, _) => self.quiet_since = None,
                (true, Some(_)) => {}
            }
            let now = Instant::now();
            if !quiet || self.news_due.is_some_and(|due| now >= due) {
                self.news_due = None;
            }
            if (self.closing && idle) || (self.settling && quiet && self.news_due.is_none()) {
                return Ok(());
            }
            let deadline = match (&self.stopping, self.news_due, self.quiet_since) {
                (Some(stopping), _, _) => stopping.since + STOP_GRACE,
                (None, Some(due), _) => due,
                (None, None, Some(since)) if self.running.is_some() => since + REST_AFTER,
                _ => now + Duration::from_secs(60 * 60),
            };
            tokio::select! {
                command = commands.recv(), if listening => match command {
                    Some(command) => self.command(command).await?,
                    None => {
                        listening = false;
                        self.close().await?;
                    }
                },
                line = next(&mut self.running) => self.line(line).await?,
                _ = tokio::time::sleep_until(deadline) => {
                    if self.stopping.is_some() {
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
            Command::Send { prompt, model, effort, permission_mode } => {
                self.send(prompt, Settings { model, effort, permission_mode })
                    .await
            }
            Command::Stop => self.stop().await,
            Command::SendNow => self.send_now().await,
            Command::Unsend(turn) => self.unsend(turn).await,
            Command::Rewind(turn) => {
                self.rewind = Some(turn);
                Ok(())
            }
            Command::StopTask(task) => self.stop_task(&task).await,
            Command::Settle => {
                self.settling = true;
                Ok(())
            }
            Command::Close => self.close().await,
        }
    }

    async fn write(&mut self, body: Body) -> Result<(), Error> {
        let line = self.me.line(body);
        append(self.lb, self.thread, &line).await?;
        self.wrote = true;
        (self.on_event)(Event::Line(line));
        self.dirty.notify_one();
        Ok(())
    }

    async fn end(
        &mut self, turn: Uuid, outcome: Outcome, detail: Option<String>,
        reason: Option<EndReason>,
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
        self.write(Body::End { turn, outcome, detail, reason }).await
    }

    fn open(&self) -> Vec<Uuid> {
        let waiting = self.waiting.iter().copied();
        self.current.into_iter().chain(waiting).collect()
    }

    async fn check(&mut self) -> Result<(), Error> {
        let _ = sync(self.lb).await;
        let buffer = read(self.lb, self.thread).await?;
        let session = buffer.session();
        if let Some(s) = &session
            && (s.by != self.me.by || s.device != self.me.device)
        {
            return Err(Error::Thread(format!(
                "This thread's session is hosted by {} on another device. Fork it to continue here.",
                s.by
            )));
        }
        if let Some(s) = &session {
            self.dir = PathBuf::from(s.cwd);
            self.native = Some(s.native.to_string());
        } else {
            self.seed = buffer.fork().map(|fork| fork.seed.to_string());
        }
        for line in lost(&buffer, &self.me) {
            append(self.lb, self.thread, &line).await?;
            self.wrote = true;
            (self.on_event)(Event::Line(line));
        }
        self.checked = true;
        Ok(())
    }

    async fn send(&mut self, prompt: String, asked: Settings) -> Result<(), Error> {
        if !self.checked {
            self.check().await?;
        }
        let mut fork = None;
        let mut lost_msg = false;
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
        if self.running.is_some() && self.spawned != asked && quiet {
            self.rest().await;
        }
        let settings = match self.running {
            Some(_) => self.spawned.clone(),
            None => asked,
        };
        if let Some(to) = rewind {
            let at = match &self.native {
                Some(native) => claude::before(&self.opts.sessions, native, to),
                None => Some(None),
            };
            match at {
                Some(at) => {
                    self.write(Body::Rewind { turn: to }).await?;
                    if at.is_none() {
                        self.native = None;
                        let buffer = read(self.lb, self.thread).await?;
                        self.seed = buffer.fork().map(|fork| fork.seed.to_string());
                    }
                    fork = at;
                }
                None => lost_msg = true,
            }
        }

        let turn = Uuid::new_v4();
        self.write(Body::Start {
            turn,
            prompt: prompt.clone(),
            checkout: checkout(&self.dir),
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            permission: settings.permission_mode.clone(),
            from: None,
        })
        .await?;

        if lost_msg {
            let why = "Claude Code's session no longer has that message to go back to.";
            return self
                .end(turn, Outcome::Failed, Some(why.into()), None)
                .await;
        }

        if self.running.is_none() {
            let fresh = Uuid::new_v4().to_string();
            let spawned = claude::spawn_live(LiveSpawn {
                claude: &self.opts.program,
                dir: &self.dir,
                session: match (&self.native, &fork) {
                    (Some(from), Some(at)) => LiveSession::Fork { from, at, id: &fresh },
                    (Some(native), None) => LiveSession::Resume(native),
                    (None, _) => LiveSession::New(&fresh),
                },
                model: settings.model.as_deref(),
                effort: settings.effort.as_deref(),
                permission_mode: settings.permission_mode.as_deref(),
            })
            .await;
            match spawned {
                Ok(running) => {
                    self.running = Some(running);
                    self.spawned = settings;
                    self.import = claude::Import::default();
                }
                Err(err) => {
                    return self
                        .end(turn, Outcome::Failed, Some(err.to_string()), None)
                        .await;
                }
            }
        }

        let told = match &self.seed {
            Some(seed) => format!("{seed}\n\n{prompt}"),
            None => prompt,
        };
        let pictures = self.pictures(&told).await;
        let said = match &mut self.running {
            Some(running) => running.say(turn, &told, &pictures).await,
            None => Ok(()),
        };
        match said {
            Ok(()) => {
                self.seed = None;
                self.waiting.push(turn);
                Ok(())
            }
            Err(err) => {
                self.end(turn, Outcome::Failed, Some(err.to_string()), None)
                    .await
            }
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
        let mut rest = prompt;
        while let Some(at) = rest.find("![") {
            rest = &rest[at + 2..];
            let Some(open) = rest.find("](") else { break };
            let Some(close) = rest[open + 2..].find(')') else { break };
            let link = &rest[open + 2..open + 2 + close];
            rest = &rest[open + 2 + close..];
            if let Some(picture) = self.picture(link).await {
                found.push(picture);
            }
        }
        found
    }

    async fn picture(&self, link: &str) -> Option<Picture> {
        let link = link.trim().trim_start_matches('<').trim_end_matches('>');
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
        let mut at = self.lb.get_file_by_id(self.thread).await.ok()?.parent;
        let parts: Vec<String> = link.split('/').map(unescape).collect();
        let (name, folders) = parts.split_last()?;
        for folder in folders {
            at = match folder.as_str() {
                "" | "." => at,
                ".." => self.lb.get_file_by_id(at).await.ok()?.parent,
                name => self.child(at, name).await?,
            };
        }
        let file = self.child(at, name).await?;
        let bytes = self.lb.read_document(file).await.ok()?;
        Some(Picture { media, data: b64::encode(&bytes) })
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
            && running.interrupt(false).await.is_ok()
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

    async fn rest(&mut self) {
        if let Some(running) = self.running.take() {
            running.finish(EXIT_GRACE).await;
        }
    }

    async fn kill(&mut self) -> Result<(), Error> {
        if let Some(running) = self.running.take() {
            running.finish(Duration::ZERO).await;
        }
        self.stopping = None;
        let open = self.open();
        (self.current, self.waiting) = (None, Vec::new());
        for turn in open {
            self.end(turn, Outcome::Stopped, None, None).await?;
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
        if let Some(running) = self.running.take() {
            running.finish(EXIT_GRACE).await;
        }
        if failed {
            let open = self.open();
            for turn in open {
                let _ = self.end(turn, Outcome::Failed, None, None).await;
            }
        }
    }

    async fn exited(&mut self) -> Result<(), Error> {
        let stderr = match self.running.take() {
            Some(running) => running.finish(EXIT_GRACE).await.1,
            None => String::new(),
        };
        let left = tail(&stderr, 2000).0;
        let why = match left.is_empty() {
            true => "Claude Code exited before the turn ended.".to_string(),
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
                true => self.end(turn, Outcome::Stopped, None, None).await?,
                false => self.end(turn, Outcome::Failed, Some(why.clone()), None).await?,
            }
        }
        self.tasks_gone(TaskStatus::Lost).await
    }

    async fn line(&mut self, line: std::io::Result<Option<String>>) -> Result<(), Error> {
        let line = match line {
            Ok(Some(line)) => line,
            Err(err) if err.kind() == ErrorKind::InvalidData => return Ok(()),
            Ok(None) | Err(_) => return self.exited().await,
        };
        let frame = self.import.live_frame(&line);
        if !matches!(frame, LiveFrame::TaskBegan(_) | LiveFrame::Stream(_) | LiveFrame::Other) {
            for task in std::mem::take(&mut self.listed) {
                self.track(task).await?;
            }
        }
        match frame {
            LiveFrame::Init { session, cwd } => self.began(session, cwd).await,
            LiveFrame::Message { message, state } => self.message(message, state).await,
            LiveFrame::Items(items) => self.items(items).await,
            LiveFrame::Stream(part) => {
                self.stream(part);
                Ok(())
            }
            LiveFrame::Result(turned) => self.turned(turned).await,
            LiveFrame::TaskBegan(task) => self.task_began(task).await,
            LiveFrame::Tasks(listed) => self.tasks_listed(listed).await,
            LiveFrame::TaskEnded(ended) => self.task_reported(ended).await,
            LiveFrame::Other => Ok(()),
        }?;
        for shot in self.import.shots() {
            self.keep(shot).await?;
        }
        Ok(())
    }

    async fn keep(&mut self, shot: Shot) -> Result<(), Error> {
        let Some(turn) = self.owners.get(&shot.call).copied().or(self.current) else {
            return Ok(());
        };
        let Ok(bytes) = b64::decode(&shot.data) else { return Ok(()) };
        let Some(path) = self.kept(&bytes, shot.extension).await else { return Ok(()) };
        let item = Item::Picture { call: shot.call, path };
        self.write(Body::Item { turn, agent: None, item, whole: None })
            .await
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
            self.write(Body::Session { harness: claude::HARNESS.into(), native: session, cwd })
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
                    self.end(before, Outcome::Stopped, None, Some(EndReason::Steered))
                        .await?;
                }
                self.write(Body::Delivered { turn: message }).await
            }
            Lifecycle::Cancelled => {
                self.waiting.remove(at);
                self.end(message, Outcome::Stopped, None, None).await
            }
            Lifecycle::Queued | Lifecycle::Completed => Ok(()),
        }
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
            let owner = agent
                .as_ref()
                .and_then(|call| self.owners.get(call).copied());
            let Some(turn) = owner.or(self.current) else { continue };
            if let Item::Call { call, .. } | Item::Subagent { agent: call, .. } = &item {
                self.owners.insert(call.clone(), turn);
            }
            if agent.is_none() && matches!(item, Item::Said { .. }) {
                self.answered = Some(turn);
            }
            self.write(Body::Item { turn, agent, item, whole: None })
                .await?;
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
        let (outcome, detail, reason) = match (turned.aborted || asked(&turn), turned.is_error) {
            (true, _) if passed == Some(turn) && !asked(&turn) => {
                (Outcome::Stopped, None, Some(EndReason::Steered))
            }
            (true, _) => (Outcome::Stopped, None, None),
            (false, false) => (Outcome::Done, None, None),
            (false, true) => (Outcome::Failed, turned.text.clone(), None),
        };
        if let (Outcome::Done, Some(text), false) =
            (outcome, &turned.text, self.answered == Some(turn))
        {
            let item = Item::Said { text: text.trim().to_string(), model: String::new() };
            self.write(Body::Item { turn, agent: None, item, whole: None })
                .await?;
        }
        self.end(turn, outcome, detail.clone(), reason).await?;
        for message in turned.messages {
            if let Some(at) = self.waiting.iter().position(|turn| *turn == message) {
                self.waiting.remove(at);
                self.end(message, outcome, detail.clone(), reason).await?;
            }
        }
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
            _ => one_line(&ended.summary),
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
                self.import.finished(call, &output.unwrap_or_default())
            }
            _ => None,
        };
        if let (Some(detail), Some(turn), Some(call)) = (detail, turn, call) {
            let item = Item::Result { call, ok, detail };
            self.write(Body::Item { turn, agent: None, item, whole: None })
                .await?;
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

fn unescape(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| part.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
