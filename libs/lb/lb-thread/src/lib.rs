//! What every host of a thread shares: a `.thread` document others can follow (see
//! [`lb_rs::model::thread`]), the commands a host takes and the events it reports, the lease that
//! keeps a thread to one host on a device, and how a thread's lines read as turns.

pub mod render;
mod session;

use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErr;
use lb_rs::model::thread::{Body, Buffer, Line};

pub use session::{Command, Lease, lost, recover};
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Lb(LbErr),
    Io(std::io::Error),
    /// The thread can't be used as it is.
    Thread(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lb(err) => write!(f, "{err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Thread(msg) => write!(f, "{msg}"),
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

/// What a host reports as it goes.
#[derive(Clone, PartialEq, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Event {
    /// A line this device added to the thread.
    Line(Line),
    /// The part of the reply being written now, in full so far. The item that will hold it
    /// arrives as a [`Event::Line`] once it's `done`.
    Writing(Writing),
    Process(Option<u32>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Writing {
    pub turn: Uuid,
    /// Thinking, as opposed to words for the reader.
    pub thinking: bool,
    pub text: String,
    pub done: bool,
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
