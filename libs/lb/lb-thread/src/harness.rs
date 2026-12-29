use crate::{Error, Options, antigravity, claude, codex};
use lb_rs::model::thread::{Detail, Item, TaskKind, TaskStatus};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Harness {
    #[default]
    ClaudeCode,
    Codex,
    Antigravity,
}

impl Harness {
    pub const ALL: [Harness; 3] = [Harness::ClaudeCode, Harness::Codex, Harness::Antigravity];

    pub fn id(self) -> &'static str {
        match self {
            Harness::ClaudeCode => claude::HARNESS,
            Harness::Codex => codex::HARNESS,
            Harness::Antigravity => antigravity::HARNESS,
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|harness| harness.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "Claude Code",
            Harness::Codex => "Codex",
            Harness::Antigravity => "Antigravity",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub efforts: Vec<String>,
    pub effort: Option<String>,
    pub service_tiers: Vec<ServiceTier>,
    pub default: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ServiceTier {
    pub id: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Approval {
    pub id: String,
    pub call: String,
    pub asks: String,
    /// Raw shell command when the approval is for executing one, for syntax highlighting.
    pub command: Option<String>,
    pub reason: Option<String>,
    pub wider: Option<String>,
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

/// Which session a run is of.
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
    pub session: Session<'a>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub permission_mode: Option<&'a str>,
    pub artifacts: bool,
}

pub(crate) enum Rewound {
    At(String),
    Fresh,
    Lost,
    Unsupported,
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
        Harness::Antigravity => Rewound::Unsupported,
    }
}

pub(crate) enum Running {
    Claude(Box<claude::Running>),
    Codex(Box<codex::Running>),
    Antigravity(Box<antigravity::Running>),
}

impl Running {
    pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
        match spawn.harness {
            Harness::ClaudeCode => Ok(Running::Claude(Box::new(claude::spawn(spawn).await?))),
            Harness::Codex => Ok(Running::Codex(Box::new(codex::spawn(spawn).await?))),
            Harness::Antigravity => {
                Ok(Running::Antigravity(Box::new(antigravity::spawn(spawn).await?)))
            }
        }
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        match self {
            Running::Claude(running) => running.pid(),
            Running::Codex(running) => running.pid(),
            Running::Antigravity(running) => running.pid(),
        }
    }

    pub(crate) fn fresh(&self) -> bool {
        match self {
            Running::Claude(running) => running.fresh(),
            Running::Codex(running) => running.fresh(),
            Running::Antigravity(running) => running.fresh(),
        }
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        match self {
            Running::Claude(running) => running.next().await,
            Running::Codex(running) => running.next().await,
            Running::Antigravity(running) => running.next().await,
        }
    }

    pub(crate) async fn say(
        &mut self, message: Uuid, text: &str, pictures: &[Picture], service_tier: Option<String>,
    ) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.say(message, text, pictures).await,
            Running::Codex(running) => running.say(message, text, pictures, service_tier),
            Running::Antigravity(running) => running.say(message, text, pictures),
        }
    }

    pub(crate) async fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.interrupt(cancel_queued).await,
            Running::Codex(running) => running.interrupt(cancel_queued),
            Running::Antigravity(running) => running.interrupt(cancel_queued),
        }
    }

    pub(crate) async fn send_now(&mut self) -> bool {
        match self {
            Running::Claude(running) => running.interrupt(false).await.is_ok(),
            Running::Codex(_) => false,
            Running::Antigravity(running) => running.send_now(),
        }
    }

    pub(crate) async fn unsend(&mut self, message: Uuid) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.unsend(message).await,
            Running::Codex(running) => {
                running.unsend(message);
                Ok(())
            }
            Running::Antigravity(running) => {
                running.unsend(message);
                Ok(())
            }
        }
    }

    pub(crate) async fn stop_task(&mut self, task: &str) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.stop_task(task).await,
            Running::Codex(_) => Err(Error::Codex("Codex leaves nothing running".into())),
            Running::Antigravity(_) => {
                Err(Error::Antigravity("Antigravity leaves nothing running".into()))
            }
        }
    }

    pub(crate) async fn answer(
        &mut self, request: &str, reply: Option<Value>,
    ) -> Result<(), Error> {
        match self {
            Running::Claude(running) => running.answer(request, reply).await,
            Running::Codex(running) => running.answer(request, reply),
            Running::Antigravity(running) => {
                running.answer(request, reply);
                Ok(())
            }
        }
    }

    pub(crate) async fn approve(&mut self, approval: &str, allow: bool) -> bool {
        match self {
            Running::Claude(running) => running.approve(approval, allow).await,
            Running::Codex(running) => running.approve(approval, allow),
            Running::Antigravity(running) => running.approve(approval, allow),
        }
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        match self {
            Running::Claude(running) => running.shots(),
            Running::Codex(running) => running.shots(),
            Running::Antigravity(running) => running.shots(),
        }
    }

    pub(crate) fn finished(&mut self, call: &str, output: &str) -> Option<Detail> {
        match self {
            Running::Claude(running) => running.finished(call, output),
            Running::Codex(_) | Running::Antigravity(_) => None,
        }
    }

    pub(crate) async fn finish(self, grace: Duration) -> String {
        match self {
            Running::Claude(running) => running.finish(grace).await,
            Running::Codex(running) => running.finish(grace).await,
            Running::Antigravity(running) => running.finish(grace).await,
        }
    }
}
