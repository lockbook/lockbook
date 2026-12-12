//! Runs turns on a thread: a coding agent's session kept as a `.thread` document others can
//! follow and fork (see [`lb_rs::model::thread`]).
//!
//! [`send`] runs a turn. The session is its harness's own (Claude Code's, say, or Grok Build's), on
//! the device that began it, and only that device sends: it resumes the session, and writes
//! what the agent does into the thread as it goes, so anyone following sees the turn unfold.
//! [`fork`] is how anyone else continues.
//!
//! [`lockbook::send`] runs a turn of Lockbook's own agent, whose session is the thread itself:
//! anyone the thread is shared with sends, from any device.

mod antigravity;
mod b64;
mod claude;
mod fork;
mod grok;
mod harness;
mod host;
mod pi;
pub mod render;

use harness::{Frame, Stream};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErr;
use lb_rs::model::thread::{Body, Buffer, Checkout, Item, Line, Outcome};

pub use fork::{fork, seed};
pub use harness::Harness;
pub use host::{Command, Lease, host, lost, recover};
pub use pi::models as pi_models;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Lb(LbErr),
    Io(std::io::Error),
    /// The harness couldn't be run.
    Harness(String),
    /// The thread can't be used as it is.
    Thread(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lb(err) => write!(f, "{err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Harness(msg) | Error::Thread(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<LbErr> for Error {
    fn from(err: LbErr) -> Self {
        Error::Lb(err)
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    /// The harness a new session is begun with. A session already begun stays with its own.
    pub harness: Harness,
    /// That harness's program.
    pub program: PathBuf,
    /// Where Claude Code stores its native session logs (used when rewinding to edit an earlier
    /// message).
    pub sessions: PathBuf,
    /// The folder a new session works in. A session already begun stays in its own.
    pub dir: PathBuf,
    /// What this device is called in the thread.
    pub device: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

impl Options {
    /// For turns run by Claude Code.
    pub fn new(dir: PathBuf) -> Self {
        Self::with(Harness::default(), dir)
    }

    pub fn with(harness: Harness, dir: PathBuf) -> Self {
        Self {
            harness,
            program: harness.find(),
            sessions: claude::sessions(),
            dir,
            device: device_name(),
            model: None,
            effort: None,
            permission_mode: None,
        }
    }
}

/// This device's name: `LOCKBOOK_DEVICE` where set, otherwise its hostname (cached per process).
pub fn device_name() -> String {
    if let Ok(named) = std::env::var("LOCKBOOK_DEVICE") {
        if !named.is_empty() {
            return named;
        }
    }
    static HOSTNAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOSTNAME
        .get_or_init(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|name| name.trim().trim_end_matches(".local").to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "unknown device".into())
        })
        .clone()
}

/// What [`send`] reports as it goes.
#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    /// A line this device added to the thread.
    Line(Line),
    /// The part of the reply being written now, in full so far. The item that will hold it
    /// arrives as a [`Event::Line`] once it's `done`.
    Writing(Writing),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Writing {
    pub turn: Uuid,
    /// Thinking, as opposed to words for the reader.
    pub thinking: bool,
    pub text: String,
    pub done: bool,
}

/// Sends `prompt` to the thread and runs the turn on this device, returning how it ended. `stop`
/// resolving ends it early. Only the thread's host may: anyone else gets [`Error::Thread`], and
/// can [`fork`]. Works from what this device has of the thread where the server can't be reached.
pub async fn send<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options, mut on_event: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: opts.device.clone() };
    let mut stop = pin!(stop);

    let _ = sync(lb).await;
    let buffer = read(lb, thread).await?;
    let session = buffer.session();
    if let Some(s) = &session
        && (s.by != me.by || s.device != me.device)
    {
        return Err(Error::Thread(format!(
            "This thread's session is hosted by {} on another device. Fork it to continue here.",
            s.by
        )));
    }
    // a session stays with the harness that began it
    let (harness, program) = match &session {
        None => (opts.harness, opts.program.clone()),
        Some(s) => match Harness::named(s.harness) {
            Some(harness) if harness == opts.harness => (harness, opts.program.clone()),
            Some(harness) => (harness, harness.find()),
            None => {
                return Err(Error::Thread(format!(
                    "This thread's session is run by {}, which this version of Lockbook can't \
                     run. Fork it to continue here.",
                    s.harness
                )));
            }
        },
    };
    if !harness.hosted() {
        return Err(Error::Thread(format!(
            "This thread's session is {}'s own, kept in the thread: `lockbook::send` runs its \
             turns.",
            harness.label()
        )));
    }
    // and in the folder it began in, which is where its harness keeps it
    let dir = session
        .as_ref()
        .map_or(opts.dir.clone(), |s| PathBuf::from(s.cwd));
    let mut native = session.as_ref().map(|s| s.native.to_string());
    let fresh = Uuid::new_v4().to_string();
    // a fork's agent begins from the record of the thread it came from
    let told = match (&session, buffer.fork()) {
        (None, Some(fork)) => format!("{}\n\n{prompt}", fork.seed),
        _ => prompt.to_string(),
    };

    let turn = Uuid::new_v4();
    let start = me.line(Body::Start {
        turn,
        prompt: prompt.to_string(),
        checkout: checkout(&dir),
        model: opts.model.clone(),
        effort: opts.effort.clone(),
        permission: opts.permission_mode.clone(),
        from: None,
    });
    append(lb, thread, &start).await?;
    on_event(Event::Line(start));

    // run the turn. Lines are saved as they arrive; pushing them happens alongside, so a slow
    // network holds up neither the harness nor the save
    let resumed = native.clone();
    let spawn = harness::Spawn {
        harness,
        program: &program,
        dir: &dir,
        session: match &resumed {
            Some(native) => harness::Session::Resume(native),
            None => harness::Session::New(&fresh),
        },
        model: opts.model.as_deref(),
        effort: opts.effort.as_deref(),
        permission_mode: opts.permission_mode.as_deref(),
        prompt: &told,
    };
    let mut import = harness::Import::new(&spawn)?;
    let started = harness::spawn(spawn).await;
    let mut running = match started {
        Ok(running) => running,
        Err(err) => {
            let line = me.line(Body::End {
                turn,
                outcome: Outcome::Failed,
                detail: Some(err.to_string()),
                reason: None,
            });
            append(lb, thread, &line).await?;
            on_event(Event::Line(line));
            let _ = push(lb, thread).await;
            return Ok(Outcome::Failed);
        }
    };

    let (dirty, finished) = (Notify::new(), AtomicBool::new(false));
    let pushing = async {
        loop {
            // a failed push is retried by the next one, and by the last one below
            let _ = lb.sync().await;
            dirty.notified().await;
            if finished.load(Ordering::SeqCst) {
                break;
            }
        }
    };
    let turning = async {
        let mut writing: Option<Writing> = None;
        let mut result = None;
        let ended = 'reading: loop {
            let line = tokio::select! {
                _ = &mut stop => break Ended::Stopped,
                line = running.stdout.next_line() => line?,
            };
            let Some(line) = line else { break Ended::Exited };
            for frame in import.frames(&line) {
                let bodies = match frame {
                    // the session is real once its harness says so, and the thread's from
                    // then on
                    Frame::Init { session, cwd } if native.as_ref() != Some(&session) => {
                        native = Some(session.clone());
                        vec![Body::Session { harness: harness.name().into(), native: session, cwd }]
                    }
                    Frame::Items(items) => {
                        // a harness sends a part's item ahead of saying the part has ended,
                        // so the item is what ends the writing: left to the end, the reader
                        // would see the part twice till then
                        let written = |(agent, item): &(Option<String>, Item)| {
                            agent.is_none()
                                && matches!(item, Item::Thought { .. } | Item::Said { .. })
                        };
                        if items.iter().any(written)
                            && let Some(whole) = writing.take()
                        {
                            on_event(Event::Writing(Writing { done: true, ..whole }));
                        }
                        items
                            .into_iter()
                            .map(|(agent, item)| Body::Item { turn, agent, item, whole: None })
                            .collect()
                    }
                    Frame::Stream(part) => {
                        match part {
                            Stream::Begin { thinking } => {
                                writing = Some(Writing {
                                    turn,
                                    thinking,
                                    text: String::new(),
                                    done: false,
                                });
                            }
                            Stream::More(more) => {
                                if let Some(writing) = &mut writing {
                                    writing.text.push_str(&more);
                                }
                            }
                            Stream::End => {
                                if let Some(writing) = &mut writing {
                                    writing.done = true;
                                }
                            }
                        }
                        // with nothing being written there's nothing to report: a tool
                        // call's part ends too, as does one whose item has already come
                        if let Some(writing) = &writing {
                            on_event(Event::Writing(writing.clone()));
                        }
                        writing = writing.filter(|writing| !writing.done);
                        vec![]
                    }
                    Frame::Result { is_error, text } => {
                        result = Some((is_error, text));
                        vec![]
                    }
                    Frame::Gone(why) => break 'reading Ended::Gone(why),
                    Frame::Init { .. } | Frame::Other => vec![],
                };
                for body in bodies {
                    let line = me.line(body);
                    append(lb, thread, &line).await?;
                    on_event(Event::Line(line));
                    dirty.notify_one();
                }
            }
        };
        let (outcome, detail) = match ended {
            Ended::Stopped => {
                running.stop().await;
                (Outcome::Stopped, None)
            }
            // what it has begun in the session's place isn't the thread's to go on in
            Ended::Gone(why) => {
                running.stop().await;
                (Outcome::Failed, Some(why))
            }
            Ended::Exited => {
                let (succeeded, stderr) = running.finish().await?;
                match result {
                    Some((false, _)) if succeeded => (Outcome::Done, None),
                    // why, as the harness put it where it did, and else what it left on
                    // stderr
                    failed => {
                        let said = failed.and_then(|(is_error, text)| text.filter(|_| is_error));
                        let stderr = harness::tail(&stderr, 2000).0;
                        (Outcome::Failed, said.or(Some(stderr).filter(|left| !left.is_empty())))
                    }
                }
            }
        };
        Ok::<_, Error>((outcome, detail))
    };
    let turned = async {
        let turned = turning.await;
        finished.store(true, Ordering::SeqCst);
        dirty.notify_one();
        turned
    };
    let (turned, ()) = tokio::join!(turned, pushing);

    let (outcome, detail) = match turned {
        Ok(end) => end,
        Err(err) => (Outcome::Failed, Some(err.to_string())),
    };
    let line = me.line(Body::End { turn, outcome, detail, reason: None });
    append(lb, thread, &line).await?;
    on_event(Event::Line(line));
    // the ending is saved; it reaches the others with the next sync if this one can't
    let _ = push(lb, thread).await;
    Ok(outcome)
}

/// The thread as this device has it. Sync first for what others have added.
pub async fn read<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid,
) -> Result<Buffer, Error> {
    Ok(Buffer::new(&lb.read_document(thread).await?))
}

/// Adds a line. A sync landing between the read and the write is merged with, not overwritten.
async fn append<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, line: &Line,
) -> Result<(), Error> {
    let base = lb.read_document(thread).await?;
    let mut buffer = Buffer::new(&base);
    buffer.push(line.clone());
    lb.write_from_base(thread, &base, buffer.serialize(), None)
        .await?;
    Ok(())
}

/// Syncs until the server has this device's version of the thread.
pub async fn push<S: Server, D: LocalDocuments>(lb: &Lb<S, D>, thread: Uuid) -> Result<(), Error> {
    for _ in 0..5 {
        sync(lb).await?;
        if !lb.local_changes().await.contains(&thread) {
            return Ok(());
        }
    }
    Err(Error::Thread("the thread kept changing locally and couldn't be pushed".into()))
}

/// Syncs, trying again where it fails.
pub(crate) async fn sync<S: Server, D: LocalDocuments>(lb: &Lb<S, D>) -> Result<(), Error> {
    let mut attempts = 0;
    loop {
        match lb.sync().await {
            Ok(()) => return Ok(()),
            Err(err) if attempts == 4 => return Err(err.into()),
            Err(_) => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(100 * attempts)).await;
            }
        }
    }
}

/// How the reading of a turn's output came to an end.
enum Ended {
    /// The harness exited.
    Exited,
    /// The person running the turn stopped it.
    Stopped,
    /// The session to resume wasn't there.
    Gone(String),
}

pub fn embeds(prompt: &str) -> Vec<&str> {
    let mut links = Vec::new();
    let mut rest = prompt;
    while let Some(at) = rest.find("![") {
        rest = &rest[at + 2..];
        let Some(open) = rest.find("](") else { break };
        let Some(close) = rest[open + 2..].find(')') else { break };
        links.push(&rest[open + 2..open + 2 + close]);
        rest = &rest[open + 2 + close..];
    }
    links
}

pub struct Me {
    pub by: String,
    pub device: String,
}

impl Me {
    pub fn line(&self, body: Body) -> Line {
        Line {
            id: Uuid::new_v4(),
            ts: now(),
            by: self.by.clone(),
            device: self.device.clone(),
            body,
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

/// The git checkout at `dir`, if it is one.
fn checkout(dir: &Path) -> Option<Checkout> {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    Some(Checkout {
        commit: git(&["rev-parse", "--short", "HEAD"])?,
        branch: git(&["rev-parse", "--abbrev-ref", "HEAD"])?,
        dirty: !git(&["status", "--porcelain"])?.is_empty(),
    })
}
