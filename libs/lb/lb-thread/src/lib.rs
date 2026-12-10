//! Runs turns on a thread: a Claude Code session several people share through a `.thread`
//! document (see [`lb_rs::model::thread`]).
//!
//! [`send`] is the whole of it. A message is always run by the device that sent it, with the
//! Claude Code installed and signed in there: the device resumes the session from the turns that
//! have ended, and appends what Claude Code writes as it goes, so anyone following the thread
//! sees the turn unfold. Nothing waits: two people's turns can run at once, each blind to the
//! other, and the next turn resumes from both.

mod claude;
pub mod render;

use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErr;
use lb_rs::model::thread::{Body, Buffer, Checkout, Line, Outcome, Turn};

pub use claude::find as find_claude;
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
    /// Claude Code couldn't be run.
    Claude(String),
    /// The thread can't be used as it is.
    Thread(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lb(err) => write!(f, "{err}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::Claude(msg) | Error::Thread(msg) => write!(f, "{msg}"),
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
    /// The Claude Code to run.
    pub claude: PathBuf,
    /// The folder the turn works in: this device's checkout of the project.
    pub dir: PathBuf,
    /// What this device is called in the thread.
    pub device: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    /// Where sessions are written out for Claude Code to resume.
    pub cache: PathBuf,
}

impl Options {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            claude: claude::find(),
            dir,
            device: device_name(),
            model: None,
            effort: None,
            permission_mode: None,
            cache: std::env::temp_dir().join("lockbook-threads"),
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

/// What [`send`] reports as it goes.
#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    /// A line this device added to the thread.
    Line(Line),
    /// The part of the reply being written now, in full so far. The entry that will hold it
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
/// resolving ends it early. Works from what this device has of the thread where the server can't
/// be reached; the turn joins the others' when it can.
pub async fn send<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options, mut on_event: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: opts.device.clone() };
    let checkout = checkout(&opts.dir);
    let mut stop = pin!(stop);

    let _ = sync(lb).await;
    let buffer = read(lb, thread).await?;
    let turn = Uuid::new_v4();
    let start = me.line(Body::Start {
        turn,
        prompt: prompt.to_string(),
        checkout: checkout.clone(),
        model: opts.model.clone(),
        effort: opts.effort.clone(),
    });
    append(lb, thread, &start).await?;
    on_event(Event::Line(start));

    // run the turn. Entries are saved as they arrive; pushing them happens alongside, so a slow
    // network holds up neither Claude Code nor the save
    let previous = buffer.turns().into_iter().rev().find(|t| !t.is_open());
    let prompt = compose(&me, checkout.as_ref(), previous.as_ref(), prompt);
    let started = match claude::materialize(&opts.cache, thread, &buffer) {
        Ok(resume) => {
            claude::spawn(claude::Spawn {
                claude: &opts.claude,
                dir: &opts.dir,
                resume: resume.as_deref(),
                model: opts.model.as_deref(),
                effort: opts.effort.as_deref(),
                permission_mode: opts.permission_mode.as_deref(),
                prompt: &prompt,
            })
            .await
        }
        Err(err) => Err(err),
    };
    let mut running = match started {
        Ok(running) => running,
        Err(err) => {
            let line = me.line(Body::End {
                turn,
                outcome: Outcome::Failed,
                detail: Some(err.to_string()),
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
        let mut files = claude::Files::default();
        let mut slim = claude::Slim::default();
        let mut writing: Option<Writing> = None;
        let mut result = None;
        let stopped = loop {
            let line = tokio::select! {
                _ = &mut stop => break true,
                line = running.stdout.next_line() => line?,
            };
            let Some(line) = line else { break false };
            match claude::frame(&line) {
                claude::Frame::Mirror { file_path, entries } => {
                    let file = files.name(&file_path);
                    let entries = slim.apply(entries);
                    if entries.is_empty() {
                        continue;
                    }
                    let line = me.line(Body::Entries { turn, file, entries });
                    append(lb, thread, &line).await?;
                    on_event(Event::Line(line));
                    dirty.notify_one();
                }
                claude::Frame::Stream(part) => {
                    match part {
                        claude::Stream::Begin { thinking } => {
                            writing =
                                Some(Writing { turn, thinking, text: String::new(), done: false })
                        }
                        claude::Stream::More(more) => {
                            if let Some(writing) = &mut writing {
                                writing.text.push_str(&more);
                            }
                        }
                        claude::Stream::End => {
                            if let Some(writing) = &mut writing {
                                writing.done = true;
                            }
                        }
                    }
                    if let Some(writing) = &writing {
                        on_event(Event::Writing(writing.clone()));
                    }
                }
                claude::Frame::Result { is_error, text } => result = Some((is_error, text)),
                claude::Frame::Other => {}
            }
        };
        let (outcome, detail) = if stopped {
            running.kill().await;
            (Outcome::Stopped, None)
        } else {
            let (succeeded, stderr) = running.finish().await?;
            match result {
                Some((false, _)) if succeeded => (Outcome::Done, None),
                Some((_, text)) => (Outcome::Failed, text),
                None => (Outcome::Failed, Some(tail(&stderr, 2000))),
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
    let line = me.line(Body::End { turn, outcome, detail });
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
    Ok(Buffer::new(&lb.read_document(thread, false).await?))
}

/// Adds a line. A sync landing between the read and the write is merged with, not overwritten.
async fn append<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, line: &Line,
) -> Result<(), Error> {
    let base = lb.read_document(thread, false).await?;
    let mut buffer = Buffer::new(&base);
    buffer.push(line.clone());
    lb.write_from_base(thread, &base, buffer.serialize(), None)
        .await?;
    Ok(())
}

/// Syncs until the server has this device's version of the thread.
async fn push<S: Server, D: LocalDocuments>(lb: &Lb<S, D>, thread: Uuid) -> Result<(), Error> {
    for _ in 0..5 {
        sync(lb).await?;
        if !lb.local_changes().await.contains(&thread) {
            return Ok(());
        }
    }
    Err(Error::Thread("the thread kept changing locally and couldn't be pushed".into()))
}

/// Syncs, trying again where it fails. Two devices pushing the same thread at once is the
/// ordinary case here, and the server turns the later one away to pull the other's lines first.
async fn sync<S: Server, D: LocalDocuments>(lb: &Lb<S, D>) -> Result<(), Error> {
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

struct Me {
    by: String,
    device: String,
}

impl Me {
    fn line(&self, body: Body) -> Line {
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

fn describe(checkout: Option<&Checkout>) -> String {
    match checkout {
        Some(c) if c.dirty => format!("{} at {} with uncommitted changes", c.branch, c.commit),
        Some(c) => format!("{} at {}", c.branch, c.commit),
        None => "no git checkout".into(),
    }
}

/// What Claude Code is given as the user's message: who is speaking, and where the code stands
/// if this turn isn't picking up where the last one left it. The session is one conversation,
/// but each turn's edits stay on the device that made them until they're pushed and pulled.
fn compose(me: &Me, checkout: Option<&Checkout>, previous: Option<&Turn>, prompt: &str) -> String {
    let mut message = String::new();
    if let Some(previous) = previous {
        let moved = previous.start.device != me.device || previous.start.by != me.by;
        if moved || previous.checkout != checkout {
            message.push_str(&format!(
                "<thread-note>\nThe previous turn of this shared thread was run by {} on {} ({}). \
                 This turn is run by {} on {} ({}). Each device has its own copy of the files: \
                 changes made in earlier turns may not be present here, and paths from earlier \
                 turns may not exist. Check before relying on them.\n</thread-note>\n\n",
                previous.start.by,
                previous.start.device,
                describe(previous.checkout),
                me.by,
                me.device,
                describe(checkout),
            ));
        }
    }
    message.push_str(&format!("[{}]: {prompt}", me.by));
    message
}

/// The last `max` characters of `text`.
fn tail(text: &str, max: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Me {
        Me { by: "travis".into(), device: "travis-mac".into() }
    }

    fn start(by: &str, device: &str, checkout: Option<Checkout>) -> Line {
        Line {
            id: Uuid::new_v4(),
            ts: 0,
            by: by.into(),
            device: device.into(),
            body: Body::Start {
                turn: Uuid::new_v4(),
                prompt: "p".into(),
                checkout,
                model: None,
                effort: None,
            },
        }
    }

    fn at(commit: &str) -> Option<Checkout> {
        Some(Checkout { branch: "main".into(), commit: commit.into(), dirty: false })
    }

    fn previous(buffer: &Buffer) -> Option<Turn<'_>> {
        buffer.turns().into_iter().next()
    }

    #[test]
    fn a_message_says_who_sent_it() {
        assert_eq!(compose(&me(), None, None, "hello"), "[travis]: hello");
    }

    #[test]
    fn continuing_on_the_same_device_and_commit_needs_no_note() {
        let mut buffer = Buffer::default();
        buffer.push(start("travis", "travis-mac", at("abc")));
        let message = compose(&me(), at("abc").as_ref(), previous(&buffer).as_ref(), "hello");
        assert_eq!(message, "[travis]: hello");
    }

    #[test]
    fn a_turn_on_another_device_is_told_the_files_may_differ() {
        let mut buffer = Buffer::default();
        buffer.push(start("parth", "parth-mac", at("abc")));
        let message = compose(&me(), at("def").as_ref(), previous(&buffer).as_ref(), "hello");
        assert!(message.starts_with("<thread-note>"));
        assert!(message.contains("run by parth on parth-mac (main at abc)"));
        assert!(message.contains("run by travis on travis-mac (main at def)"));
        assert!(message.ends_with("[travis]: hello"));
    }

    #[test]
    fn a_moved_checkout_on_the_same_device_gets_the_note_too() {
        let mut buffer = Buffer::default();
        buffer.push(start("travis", "travis-mac", at("abc")));
        let message = compose(&me(), at("def").as_ref(), previous(&buffer).as_ref(), "hello");
        assert!(message.starts_with("<thread-note>"));
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail("  abcdef \n", 3), "def");
        assert_eq!(tail("ab", 3), "ab");
    }
}
