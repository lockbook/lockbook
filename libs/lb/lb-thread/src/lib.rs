//! Runs turns on a thread: a coding agent's session kept as a `.thread` document others can
//! follow and fork (see [`lb_rs::model::thread`]).
//!
//! [`host`] runs a persistent live session for any hosted harness (Claude Code, Codex,
//! Antigravity, Grok Build, Pi) for as long as its messages keep coming, and [`send`] runs one
//! turn over [`host`]. [`fork`] is how anyone else continues.

mod acp;
mod antigravity;
mod claude;
mod codex;
mod fork;
mod grok;
mod harness;
mod host;
mod pi;
mod process;
pub mod render;
mod session;

use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErr;
use lb_rs::model::thread::{Body, Buffer, Checkout, Line, Outcome};
use serde_json::Value;

pub use acp::find_mcp;
pub use claude::find as find_claude;
pub use codex::{Model, find as find_codex, models as codex_models};
pub use fork::{fork, seed};
pub use harness::{Approval, Harness};
pub use host::host;
pub use pi::models as pi_models;
pub use session::{Command, Lease, lost, recover};
use std::cell::Cell;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::unbounded_channel;
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Lb(LbErr),
    Io(std::io::Error),
    /// Claude Code couldn't be run.
    Claude(String),
    /// Codex couldn't be run.
    Codex(String),
    /// Another harness couldn't be run.
    Harness(String),
    /// The thread can't be used as it is.
    Thread(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lb(err) => write!(f, "{err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Claude(msg) | Error::Codex(msg) | Error::Harness(msg) | Error::Thread(msg) => {
                write!(f, "{msg}")
            }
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

pub const TOOLS: &str = "lockbook";

#[derive(Clone)]
pub struct Serve(Arc<dyn Fn(Value) -> Option<Value> + Send + Sync>);

impl Serve {
    pub fn new(handle: impl Fn(Value) -> Option<Value> + Send + Sync + 'static) -> Self {
        Self(Arc::new(handle))
    }

    pub(crate) fn handle(&self, message: Value) -> Option<Value> {
        (self.0)(message)
    }
}

impl fmt::Debug for Serve {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Serve")
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    /// The harness a new session is begun with. A session already begun stays with its own.
    pub harness: Harness,
    /// That harness's program (for callers configuring a single harness).
    pub program: PathBuf,
    /// The Claude Code binary to run.
    pub claude: PathBuf,
    /// The Codex binary to run.
    pub codex: PathBuf,
    /// The Antigravity binary to run.
    pub antigravity: PathBuf,
    /// The Grok Build binary to run.
    pub grok: PathBuf,
    /// The Pi binary to run.
    pub pi: PathBuf,
    /// The `lockbook` CLI binary used to serve Lockbook MCP tools over stdio to ACP sessions.
    pub mcp: PathBuf,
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
    /// Lockbook MCP tool server served to Claude Code and Codex sessions.
    pub serve: Option<Serve>,
}

impl Options {
    /// For turns run by the default harness (Claude Code on desktop).
    pub fn new(dir: PathBuf) -> Self {
        Self::with(Harness::default(), dir)
    }

    pub fn with(harness: Harness, dir: PathBuf) -> Self {
        Self {
            harness,
            program: harness.find(),
            claude: claude::find(),
            codex: codex::find(),
            antigravity: antigravity::find(),
            grok: grok::find(),
            pi: pi::find(),
            mcp: acp::find_mcp(),
            sessions: claude::sessions(),
            dir,
            device: device_name(),
            model: None,
            effort: None,
            permission_mode: None,
            serve: None,
        }
    }

    pub(crate) fn program_for(&self, harness: Harness) -> &Path {
        match harness {
            Harness::ClaudeCode => {
                if self.claude != claude::find() {
                    &self.claude
                } else if self.harness == Harness::ClaudeCode && self.program != claude::find() {
                    &self.program
                } else {
                    &self.claude
                }
            }
            Harness::Codex => {
                if self.codex != codex::find() {
                    &self.codex
                } else if self.harness == Harness::Codex
                    && self.program != codex::find()
                    && self.program != claude::find()
                {
                    &self.program
                } else {
                    &self.codex
                }
            }
            Harness::Antigravity => {
                if self.antigravity != antigravity::find() {
                    &self.antigravity
                } else if self.harness == Harness::Antigravity
                    && self.program != antigravity::find()
                    && self.program != claude::find()
                {
                    &self.program
                } else {
                    &self.antigravity
                }
            }
            Harness::GrokBuild => {
                if self.grok != grok::find() {
                    &self.grok
                } else if self.harness == Harness::GrokBuild
                    && self.program != grok::find()
                    && self.program != claude::find()
                {
                    &self.program
                } else {
                    &self.grok
                }
            }
            Harness::Pi => {
                if self.pi != pi::find() {
                    &self.pi
                } else if self.harness == Harness::Pi
                    && self.program != pi::find()
                    && self.program != claude::find()
                {
                    &self.program
                } else {
                    &self.pi
                }
            }
            _ => &self.program,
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

/// What [`host`] and [`send`] report as they go.
#[derive(Clone, PartialEq, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Event {
    /// A line this device added to the thread.
    Line(Line),
    /// The part of the reply being written now, in full so far. The item that will hold it
    /// arrives as a [`Event::Line`] once it's `done`.
    Writing(Writing),
    Process(Option<u32>),
    Approvals(Vec<Approval>),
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
    lb: &Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options, on_event: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let _ = sync(lb).await;
    let buffer = read(lb, thread).await?;
    let session = buffer.session();
    let harness = match &session {
        None => opts.harness,
        Some(s) => match Harness::named(s.harness) {
            Some(harness) => harness,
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
            "This thread's session is {}'s own, kept in the thread: `lb_chat::host` runs its \
             turns.",
            harness.label()
        )));
    }
    send_live(lb, thread, prompt, opts, on_event, stop).await
}

async fn send_live<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options, mut on_event: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let (commands, taken) = unbounded_channel();
    let _ = commands.send(Command::Send {
        prompt: prompt.to_string(),
        model: opts.model.clone(),
        effort: opts.effort.clone(),
        permission_mode: opts.permission_mode.clone(),
    });
    let _ = commands.send(Command::Settle);
    let outcome = Cell::new(None);
    let mut stop = pin!(stop);
    let mut stopped = false;
    let mut hosting = pin!(host(lb, thread, opts, taken, |event| {
        if let Event::Line(Line { body: Body::End { outcome: ended, .. }, .. }) = &event {
            outcome.set(Some(*ended));
        }
        on_event(event);
    }));
    let hosted = loop {
        tokio::select! {
            result = &mut hosting => break result,
            _ = &mut stop, if !stopped => {
                stopped = true;
                let _ = commands.send(Command::Stop);
            }
        }
    };
    hosted?;
    Ok(outcome.get().unwrap_or(Outcome::Failed))
}

/// The thread as this device has it. Sync first for what others have added.
pub async fn read<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid,
) -> Result<Buffer, Error> {
    Ok(Buffer::new(&lb.read_document(thread).await?))
}

/// Adds a line. A sync landing between the read and the write is merged with, not overwritten.
pub(crate) async fn append<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, line: &Line,
) -> Result<(), Error> {
    append_lines(lb, thread, std::slice::from_ref(line)).await
}

/// Commit related lines in one document update so a reader cannot see half a rewind.
pub(crate) async fn append_lines<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, lines: &[Line],
) -> Result<(), Error> {
    let base = lb.read_document(thread).await?;
    let mut buffer = Buffer::new(&base);
    for line in lines {
        buffer.push(line.clone());
    }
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

pub fn embeds(prompt: &str) -> Vec<&str> {
    let mut links = Vec::new();
    let mut rest = prompt;
    while let Some(at) = rest.find("![") {
        rest = &rest[at + 2..];
        let Some(mid) = rest.find("](") else { break };
        rest = &rest[mid + 2..];
        let Some(end) = rest.find(')') else { break };
        let link = &rest[..end];
        if !link.is_empty() {
            links.push(link);
        }
        rest = &rest[end + 1..];
    }
    links
}

/// Who is writing lines on this device.
#[derive(Clone, Debug)]
pub struct Me {
    pub by: String,
    pub device: String,
}

impl Me {
    pub fn line(&self, body: Body) -> Line {
        Line {
            id: Uuid::new_v4(),
            ts: now_ms(),
            by: self.by.clone(),
            device: self.device.clone(),
            body,
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The git checkout at `dir`, if it's in one.
pub(crate) fn checkout(dir: &Path) -> Option<Checkout> {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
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
