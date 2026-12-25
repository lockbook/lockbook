//! Runs turns on a thread: a coding agent's session kept as a `.thread` document others can
//! follow and fork (see [`lb_rs::model::thread`]).
//!
//! [`host`] runs a thread's session for as long as its messages keep coming, and [`send`] runs
//! one turn of it. The session is Claude Code's own, on the device that began it, and only that
//! device sends: it resumes the session, and writes what Claude Code does into the thread as it
//! goes, so anyone following sees the turn unfold. [`fork`] is how anyone else continues.

mod access;
mod antigravity;
mod claude;
mod codex;
mod download;
mod fork;
mod harness;
mod host;
mod process;
pub mod remote;
pub mod render;
mod session;
mod signin;

use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErr;
use lb_rs::model::thread::{Body, Buffer, Checkout, Line, Outcome};

pub use access::{Access, Answer, HOLD, Wanted};
pub use antigravity::{find as find_antigravity, models as antigravity_models};
pub use claude::{find as find_claude, models as claude_models};
pub use codex::{find as find_codex, models as codex_models};
pub use download::{Fetch, download, installed_version, newer, update};
pub use fork::{fork, fork_through, seed};
pub use harness::{Approval, Harness, Model, ServiceTier};
pub use host::host;
use serde_json::Value;
pub use session::{Command, Lease, lost, recover};
pub use signin::{
    Account, Method, OPENS_TERMINAL, Signing, account, open_terminal, sign_in, terminal,
};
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
    Codex(String),
    Antigravity(String),
    Download(String),
    SignIn(String),
    /// The thread can't be used as it is.
    Thread(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lb(err) => write!(f, "{err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Claude(msg)
            | Error::Codex(msg)
            | Error::Antigravity(msg)
            | Error::Download(msg)
            | Error::SignIn(msg)
            | Error::Thread(msg) => write!(f, "{msg}"),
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
    pub harness: Harness,
    /// The Claude Code to run.
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub antigravity: PathBuf,
    /// The folder a new session works in. A session already begun stays in its own.
    pub dir: PathBuf,
    /// What this device is called in the thread.
    pub device: String,
    pub sessions: PathBuf,
    pub serve: Option<Serve>,
    pub hold: Duration,
    pub remote: Option<remote::Permissions>,
}

pub const TOOLS: &str = "lockbook";

/// The subset of vault tools available to read-only sessions.
pub fn allowed_read_only(tool: &str, args: &Value) -> bool {
    match tool {
        "read" | "list" | "search" => true,
        "request_access" => args.get("write").is_none_or(|write| write == false),
        _ => false,
    }
}

pub type Asked = (Value, tokio::sync::oneshot::Sender<Option<Value>>);

/// An authenticated endpoint for one harness process. Dropping it revokes access.
pub struct HttpMcp {
    pub url: String,
    pub bearer: String,
    pub asked: tokio::sync::mpsc::UnboundedReceiver<Asked>,
    pub task: tokio::task::JoinHandle<()>,
}

impl Drop for HttpMcp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub trait Serving: Send + Sync {
    fn handle(&self, message: Value) -> Option<Value>;

    fn wants(&self, _message: &Value) -> Option<Wanted> {
        None
    }
}

struct Handler<H>(H);

impl<H: Fn(Value) -> Option<Value> + Send + Sync> Serving for Handler<H> {
    fn handle(&self, message: Value) -> Option<Value> {
        (self.0)(message)
    }
}

#[derive(Clone)]
pub struct Serve {
    serving: Arc<dyn Serving>,
    http: Option<Arc<dyn Fn(bool) -> std::io::Result<HttpMcp> + Send + Sync>>,
}

impl Serve {
    pub fn new(handle: impl Fn(Value) -> Option<Value> + Send + Sync + 'static) -> Self {
        Self::with(Handler(handle))
    }

    pub fn with(serving: impl Serving + 'static) -> Self {
        Self { serving: Arc::new(serving), http: None }
    }

    /// Start a fresh listener only for harnesses that require a separate MCP transport.
    pub fn with_http(
        mut self, listen: impl Fn(bool) -> std::io::Result<HttpMcp> + Send + Sync + 'static,
    ) -> Self {
        self.http = Some(Arc::new(listen));
        self
    }

    pub(crate) fn handle(&self, message: Value) -> Option<Value> {
        self.serving.handle(message)
    }

    pub(crate) fn wants(&self, message: &Value) -> Option<Wanted> {
        self.serving.wants(message)
    }
}

impl fmt::Debug for Serve {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Serve")
    }
}

impl Options {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            harness: Harness::default(),
            claude: claude::find(),
            codex: codex::find(),
            antigravity: antigravity::find(),
            dir,
            device: device_name(),
            sessions: claude::sessions(),
            serve: None,
            hold: HOLD,
            remote: None,
        }
    }
}

/// This device's name: `LOCKBOOK_DEVICE` where set, otherwise its hostname.
pub fn device_name() -> String {
    let named = std::env::var("LOCKBOOK_DEVICE").ok();
    let hostname = || {
        let output = std::process::Command::new("hostname").output().ok()?;
        let name = String::from_utf8(output.stdout).ok()?;
        Some(name.trim().trim_end_matches(".local").to_string())
    };
    named
        .or_else(hostname)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown device".into())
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

/// Sends `prompt` to the thread and runs the turn on this device, returning how it ended, once
/// nothing the turn began is still running. `stop` resolving ends it early. Only the thread's
/// host may: anyone else gets [`Error::Thread`], and can [`fork`]. Works from what this device
/// has of the thread where the server can't be reached.
pub async fn send<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options, mut on_event: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let (tx, rx) = unbounded_channel();
    let prompt = prompt.to_string();
    let _ = tx.send(Command::Send {
        prompt,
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
        let mut hosting = pin!(host(lb, thread, opts, rx, watching));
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

/// The thread as this device has it. Sync first for what others have added.
pub async fn read<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid,
) -> Result<Buffer, Error> {
    if lb.is_own_v3_thread(thread).await? {
        return Ok(lb.verified_thread(thread).await?);
    }
    Ok(Buffer::new(&lb.read_document(thread).await?))
}

/// Adds a line. A sync landing between the read and the write is merged with, not overwritten.
pub(crate) async fn append<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, line: &Line,
) -> Result<(), Error> {
    append_lines(lb, thread, std::slice::from_ref(line), None).await
}

/// Commit related lines in one document update so a reader cannot see half a rewind.
pub(crate) async fn append_lines<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, lines: &[Line], origin: Option<Uuid>,
) -> Result<(), Error> {
    if !lb.is_v3(thread).await? {
        let base = lb.read_document(thread).await?;
        let mut buffer = Buffer::new(&base);
        for line in lines {
            buffer.push(line.clone());
        }
        lb.write_from_base(thread, &base, buffer.serialize(), None)
            .await?;
        return Ok(());
    }
    let mut added = Buffer::default();
    for line in lines {
        added.push(line.clone());
    }
    let added = added.serialize();
    loop {
        let (hmac, mut content) = lb.read_document_with_hmac(thread).await?;
        if !content.is_empty() && !content.ends_with(b"\n") {
            return Err(Error::Thread("The thread ends with an incomplete line.".into()));
        }
        content.extend_from_slice(&added);
        match lb.safe_write_diff(thread, hmac, &content, origin).await {
            Err(err) if err.kind == lb_rs::LbErrKind::ReReadRequired => continue,
            other => return Ok(other.map(drop)?),
        }
    }
}

/// Syncs until the server has this device's version of the thread.
pub async fn push<S: Server, D: LocalDocuments>(lb: &Lb<S, D>, thread: Uuid) -> Result<(), Error> {
    let v3 = lb.is_v3(thread).await?;
    if v3 && lb.local_changes().await.is_empty() {
        return Ok(lb.sync_doc_v3(thread).await?);
    }
    for _ in 0..5 {
        sync(lb).await?;
        if !lb.local_changes().await.contains(&thread) {
            if v3 {
                lb.push_doc_v3(thread).await?;
            }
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
        let Some(open) = rest.find("](") else { break };
        let Some(close) = rest[open + 2..].find(')') else { break };
        links.push(&rest[open + 2..open + 2 + close]);
        rest = &rest[open + 2 + close..];
    }
    links
}

pub(crate) fn media(link: &str) -> Option<&'static str> {
    if link.contains("://") {
        return None;
    }
    match link.rsplit('.').next()?.to_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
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
pub(crate) fn checkout(dir: &Path) -> Option<Checkout> {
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
