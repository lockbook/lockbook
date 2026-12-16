//! The agents a thread's session can be.
//!
//! Claude Code, Codex, Antigravity, Grok Build, and Pi all run as persistent live hosts via
//! [`Running`] (`lb_thread::host`). Lockbook's own runs in the app (`lb-chat`) and keeps its
//! session in the thread itself.

use crate::{Error, Options, acp, antigravity, claude, codex, grok, pi};
use lb_rs::model::thread::{Detail, Item, TaskKind, TaskStatus};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

/// An agent that can run a thread's session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Harness {
    ClaudeCode,
    Codex,
    Antigravity,
    GrokBuild,
    Pi,
    /// Lockbook's own, which works on the notes around the thread and not on a folder of the
    /// device's.
    Lockbook,
}

impl Default for Harness {
    /// Claude Code where a program can be run, and Lockbook's own where none can.
    fn default() -> Self {
        if Harness::ClaudeCode.runs_here() { Harness::ClaudeCode } else { Harness::Lockbook }
    }
}

impl Harness {
    pub const ALL: [Harness; 6] = [
        Harness::ClaudeCode,
        Harness::Codex,
        Harness::Antigravity,
        Harness::GrokBuild,
        Harness::Pi,
        Harness::Lockbook,
    ];

    /// Whether its session lives on one device, the thread's host, which alone sends. Lockbook's
    /// own lives in the thread, so anyone the thread is shared with sends from any device.
    pub fn hosted(self) -> bool {
        self != Harness::Lockbook
    }

    /// Whether this harness runs as a persistent live host (`lb_thread::host`).
    pub fn live(self) -> bool {
        self.hosted()
    }

    /// Whether this kind of device can run it. A phone runs no programs but the app.
    pub fn runs_here(self) -> bool {
        !self.hosted() || !cfg!(any(target_os = "ios", target_os = "android"))
    }

    /// What a thread's `session` line calls it.
    pub fn name(self) -> &'static str {
        match self {
            Harness::Lockbook => "lockbook",
            Harness::ClaudeCode => claude::HARNESS,
            Harness::Codex => codex::HARNESS,
            Harness::Antigravity => antigravity::HARNESS,
            Harness::GrokBuild => grok::HARNESS,
            Harness::Pi => pi::HARNESS,
        }
    }

    /// Alias for [`Harness::name`].
    pub fn id(self) -> &'static str {
        self.name()
    }

    /// The harness a `session` line names, where this build can run it.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|harness| harness.name() == name)
    }

    /// What people call it.
    pub fn label(self) -> &'static str {
        match self {
            Harness::Lockbook => "Lockbook",
            Harness::ClaudeCode => "Claude Code",
            Harness::Codex => "Codex",
            Harness::Antigravity => "Antigravity",
            Harness::GrokBuild => "Grok Build",
            Harness::Pi => "Pi",
        }
    }

    /// Alias for [`Harness::label`].
    pub fn title(self) -> &'static str {
        self.label()
    }

    /// Its program on this device, or its bare name for the `PATH` to settle where it isn't
    /// found. Lockbook's own has none.
    pub fn find(self) -> PathBuf {
        match self {
            Harness::Lockbook => PathBuf::new(),
            Harness::ClaudeCode => claude::find(),
            Harness::Codex => codex::find(),
            Harness::Antigravity => antigravity::find(),
            Harness::GrokBuild => grok::find(),
            Harness::Pi => pi::find(),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Approval {
    pub id: String,
    pub call: String,
    pub asks: String,
    pub reason: Option<String>,
}

pub(crate) struct Picture {
    pub media: &'static str,
    pub data: String,
}

#[derive(PartialEq, Debug)]
pub(crate) struct Shot {
    pub call: String,
    pub extension: &'static str,
    pub data: String,
}

#[derive(PartialEq, Debug)]
pub(crate) enum Frame {
    /// The session a turn is running in, and the folder it works in.
    Init {
        session: String,
        cwd: String,
    },
    /// What the agent did, each with the subagent that did it where one did.
    Items(Vec<(Option<String>, Item)>),
    /// The reply as it's being written, ahead of the item that will hold it.
    Stream(Stream),
    Result(Turned),
    Message {
        message: Uuid,
        state: Lifecycle,
    },
    Refused {
        message: Uuid,
        why: String,
    },
    TaskBegan(TaskBegan),
    TaskEnded(TaskEnded),
    Tasks(Vec<TaskBegan>),
    Asks {
        request: String,
        message: Value,
    },
    Approval(Approval),
    Resolved(String),
    Other,
}

#[derive(PartialEq, Debug)]
pub(crate) struct Turned {
    pub is_error: bool,
    pub text: Option<String>,
    pub aborted: bool,
    pub messages: Vec<Uuid>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Lifecycle {
    Started,
    Cancelled,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct TaskBegan {
    pub task: String,
    pub call: Option<String>,
    pub runs: TaskKind,
    pub title: String,
    pub background: bool,
}

#[derive(PartialEq, Debug)]
pub(crate) struct TaskEnded {
    pub task: String,
    pub call: Option<String>,
    pub status: TaskStatus,
    pub summary: String,
    pub report: bool,
    pub output: Option<PathBuf>,
}

#[derive(PartialEq, Debug)]
pub(crate) enum Stream {
    /// A block of the reply began: thinking, or words for the reader.
    Begin {
        thinking: bool,
    },
    More(String),
    /// The block is complete; its item follows.
    End,
}

/// Which session a live run is of.
pub(crate) enum Session<'a> {
    /// A new one, to be known by this id.
    New(&'a str),
    Resume(&'a str),
    Fork {
        from: &'a str,
        at: &'a str,
        id: &'a str,
    },
}

pub(crate) struct Spawn<'a> {
    pub harness: Harness,
    pub opts: &'a Options,
    pub dir: &'a Path,
    pub thread: Uuid,
    pub data_dir: Option<&'a Path>,
    pub session: Session<'a>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub permission_mode: Option<&'a str>,
}

pub(crate) enum Rewound {
    At(String),
    Fresh,
    Lost,
}

pub(crate) fn rewind(harness: Harness, opts: &Options, native: Option<&str>, to: Uuid) -> Rewound {
    let Some(native) = native else { return Rewound::Fresh };
    match harness {
        Harness::ClaudeCode => match claude::before(&opts.sessions, native, to) {
            Some(Some(at)) => Rewound::At(at),
            Some(None) => Rewound::Fresh,
            None => Rewound::Lost,
        },
        Harness::Codex => Rewound::At(to.to_string()),
        _ => Rewound::Lost,
    }
}

pub(crate) enum Running {
    Claude(Box<claude::Running>),
    Codex(Box<codex::Running>),
    Acp(Box<acp::Running>),
    Pi(Box<pi::Running>),
}

impl Running {
    pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
        match spawn.harness {
            Harness::ClaudeCode => Ok(Running::Claude(Box::new(claude::spawn(spawn).await?))),
            Harness::Codex => Ok(Running::Codex(Box::new(codex::spawn(spawn).await?))),
            Harness::Antigravity => Ok(Running::Acp(Box::new(antigravity::spawn(spawn).await?))),
            Harness::GrokBuild => Ok(Running::Acp(Box::new(grok::spawn(spawn).await?))),
            Harness::Pi => Ok(Running::Pi(Box::new(pi::spawn(spawn).await?))),
            other => Err(Error::Harness(format!(
                "{} does not run as a persistent live host",
                other.label()
            ))),
        }
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        match self {
            Running::Claude(running) => running.pid(),
            Running::Codex(running) => running.pid(),
            Running::Acp(running) => running.pid(),
            Running::Pi(running) => running.pid(),
        }
    }

    pub(crate) fn fresh(&self) -> bool {
        match self {
            Running::Claude(running) => running.fresh(),
            Running::Codex(running) => running.fresh(),
            Running::Acp(running) => running.fresh(),
            Running::Pi(running) => running.fresh(),
        }
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        match self {
            Running::Claude(running) => running.next().await,
            Running::Codex(running) => running.next().await,
            Running::Acp(running) => running.next().await,
            Running::Pi(running) => running.next().await,
        }
    }

    pub(crate) async fn say(
        &mut self, message: Uuid, text: &str, pictures: &[Picture],
    ) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.say(message, text, pictures).await,
            Running::Codex(running) => running.say(message, text, pictures),
            Running::Acp(running) => running.say(message, text, pictures),
            Running::Pi(running) => running.say(message, text, pictures),
        }
    }

    pub(crate) async fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.interrupt(cancel_queued).await,
            Running::Codex(running) => running.interrupt(cancel_queued),
            Running::Acp(running) => running.interrupt(cancel_queued),
            Running::Pi(running) => running.interrupt(cancel_queued),
        }
    }

    pub(crate) async fn send_now(&mut self) -> bool {
        match self {
            Running::Claude(running) => running.interrupt(false).await.is_ok(),
            Running::Acp(running) => running.send_now(),
            Running::Pi(running) => running.send_now(),
            Running::Codex(_) => false,
        }
    }

    pub(crate) async fn unsend(&mut self, message: Uuid) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.unsend(message).await,
            Running::Codex(running) => {
                running.unsend(message);
                Ok(())
            }
            Running::Acp(running) => {
                running.unsend(message);
                Ok(())
            }
            Running::Pi(running) => {
                running.unsend(message);
                Ok(())
            }
        }
    }

    pub(crate) async fn stop_task(&mut self, task: &str) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.stop_task(task).await,
            Running::Codex(_) => Err(Error::Codex("Codex leaves nothing running".into())),
            Running::Acp(_) => Err(Error::Harness("tasks are managed by the session".into())),
            Running::Pi(_) => Err(Error::Harness("Pi leaves nothing running".into())),
        }
    }

    pub(crate) async fn answer(
        &mut self, request: &str, reply: Option<Value>,
    ) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.answer(request, reply).await,
            Running::Codex(running) => running.answer(request, reply),
            Running::Acp(_) | Running::Pi(_) => Ok(()),
        }
    }

    pub(crate) fn approve(&mut self, approval: &str, allow: bool) -> bool {
        match self {
            Running::Claude(_) | Running::Pi(_) => false,
            Running::Codex(running) => running.approve(approval, allow),
            Running::Acp(running) => running.approve(approval, allow),
        }
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        match self {
            Running::Claude(running) => running.shots(),
            Running::Codex(running) => running.shots(),
            Running::Acp(running) => running.shots(),
            Running::Pi(running) => running.shots(),
        }
    }

    pub(crate) fn finished(&mut self, call: &str, output: &str) -> Option<Detail> {
        match self {
            Running::Claude(running) => running.finished(call, output),
            Running::Codex(_) | Running::Acp(_) | Running::Pi(_) => None,
        }
    }

    pub(crate) async fn finish(self, grace: Duration) -> String {
        match self {
            Running::Claude(running) => running.finish(grace).await,
            Running::Codex(running) => running.finish(grace).await,
            Running::Acp(running) => running.finish(grace).await,
            Running::Pi(running) => running.finish(grace).await,
        }
    }
}

pub(crate) fn on_this_device(name: &str, installed: &[&str]) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let installed = installed
        .iter()
        .filter_map(|at| Some(home.as_ref()?.join(at)));
    let shared = ["/opt/homebrew/bin", "/usr/local/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name));
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join(name));
    on_path
        .chain(installed)
        .chain(shared)
        .find(|at| at.is_file())
        .unwrap_or_else(|| name.into())
}
