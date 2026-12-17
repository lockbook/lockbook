use crate::{Error, Options, antigravity, claude, codex};
use lb_rs::model::thread::{Detail, Item, TaskKind, TaskStatus};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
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

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, PartialEq, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub effort: Option<String>,
    pub service_tiers: Vec<ServiceTier>,
    pub default: bool,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, PartialEq, Debug)]
pub struct ServiceTier {
    pub id: String,
    pub name: String,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, PartialEq, Debug)]
pub struct Approval {
    pub id: String,
    pub call: String,
    pub asks: String,
    pub reason: Option<String>,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct Picture {
    pub media: String,
    pub data: String,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(PartialEq, Debug)]
pub(crate) struct Shot {
    pub call: String,
    pub extension: String,
    pub data: String,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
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

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(PartialEq, Debug)]
pub(crate) struct Turned {
    pub is_error: bool,
    pub text: Option<String>,
    pub aborted: bool,
    pub messages: Vec<Uuid>,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Lifecycle {
    Started,
    Cancelled,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct TaskBegan {
    pub task: String,
    pub call: Option<String>,
    pub runs: TaskKind,
    pub title: String,
    pub background: bool,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
#[derive(PartialEq, Debug)]
pub(crate) struct TaskEnded {
    pub task: String,
    pub call: Option<String>,
    pub status: TaskStatus,
    pub summary: String,
    pub report: bool,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub output: Option<PathBuf>,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
pub(crate) enum Session {
    /// A new one, to be known by this id.
    New(String),
    Resume(String),
    Fork {
        from: String,
        at: String,
        id: String,
    },
}

pub(crate) struct Spawn<'a> {
    pub harness: Harness,
    pub opts: &'a Options,
    pub dir: &'a Path,
    pub session: Session,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub permission_mode: Option<&'a str>,
}

#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
pub(crate) enum Rewound {
    At(String),
    Fresh,
    Lost,
    Unsupported,
}

pub(crate) async fn rewind(
    harness: Harness, opts: &Options, native: Option<&str>, to: Uuid,
) -> Result<Rewound, Error> {
    #[cfg(target_os = "macos")]
    if crate::sandboxed()
        && harness == Harness::ClaudeCode
        && let Some(id) = native
    {
        return crate::xpc::rewind(id, to).await;
    }
    Ok(local_rewind(harness, opts, native, to))
}

pub(crate) fn local_rewind(
    harness: Harness, opts: &Options, native: Option<&str>, to: Uuid,
) -> Rewound {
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

#[cfg(target_os = "macos")]
use crate::xpc::{Remote, Request};

pub(crate) enum Running {
    #[cfg(target_os = "macos")]
    Remote(Box<Remote>),
    Claude(Box<claude::Running>),
    Codex(Box<codex::Running>),
    Antigravity(Box<antigravity::Running>),
}

impl Running {
    pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
        #[cfg(target_os = "macos")]
        if crate::sandboxed() {
            return Remote::spawn(spawn)
                .await
                .map(Box::new)
                .map(Running::Remote);
        }
        match spawn.harness {
            Harness::ClaudeCode => Ok(Running::Claude(Box::new(claude::spawn(spawn).await?))),
            Harness::Codex => Ok(Running::Codex(Box::new(codex::spawn(spawn).await?))),
            Harness::Antigravity => {
                Ok(Running::Antigravity(Box::new(antigravity::spawn(spawn).await?)))
            }
        }
    }

    pub(crate) async fn checkout(&self, dir: &Path) -> Option<crate::Checkout> {
        #[cfg(target_os = "macos")]
        if let Running::Remote(remote) = self {
            return remote.command(Request::Checkout).await.unwrap_or_default();
        }
        crate::git_checkout(dir)
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(_) => None,
            Running::Claude(running) => running.pid(),
            Running::Codex(running) => running.pid(),
            Running::Antigravity(running) => running.pid(),
        }
    }

    pub(crate) fn fresh(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.fresh,
            Running::Claude(running) => running.fresh(),
            Running::Codex(running) => running.fresh(),
            Running::Antigravity(running) => running.fresh(),
        }
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.next().await,
            Running::Claude(running) => running.next().await,
            Running::Codex(running) => running.next().await,
            Running::Antigravity(running) => running.next().await,
        }
    }

    pub(crate) async fn say(
        &mut self, message: Uuid, text: &str, pictures: Vec<Picture>, service_tier: Option<String>,
    ) -> Result<(), Error> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => {
                remote
                    .command(Request::Say(message, text.into(), pictures, service_tier))
                    .await
            }
            Running::Claude(running) => running.say(message, text, &pictures).await,
            Running::Codex(running) => running.say(message, text, &pictures, service_tier),
            Running::Antigravity(running) => running.say(message, text, &pictures),
        }
    }

    pub(crate) async fn replace(
        &mut self, message: Uuid, text: &str, pictures: Vec<Picture>, service_tier: Option<String>,
    ) -> Result<(String, String), Error> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => {
                remote
                    .command(Request::Replace(message, text.into(), pictures, service_tier))
                    .await
            }
            Running::Codex(running) => {
                running
                    .replace(message, text, &pictures, service_tier)
                    .await
            }
            _ => Err(Error::Thread("This harness can't replace a Codex turn.".into())),
        }
    }

    pub(crate) async fn interrupt(&mut self, cancel_queued: bool) -> Result<(), Error> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.command(Request::Interrupt(cancel_queued)).await,
            Running::Claude(running) => running.interrupt(cancel_queued).await,
            Running::Codex(running) => running.interrupt(cancel_queued),
            Running::Antigravity(running) => running.interrupt(cancel_queued),
        }
    }

    pub(crate) async fn send_now(&mut self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.command(Request::SendNow).await.unwrap_or(false),
            Running::Claude(running) => running.interrupt(false).await.is_ok(),
            Running::Codex(_) => false,
            Running::Antigravity(running) => running.send_now(),
        }
    }

    pub(crate) async fn unsend(&mut self, message: Uuid) -> Result<(), Error> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.command(Request::Unsend(message)).await,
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
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.command(Request::StopTask(task.into())).await,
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
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.command(Request::Answer(request.into(), reply)).await,
            Running::Claude(running) => running.answer(request, reply).await,
            Running::Codex(running) => running.answer(request, reply),
            Running::Antigravity(_) => Ok(()),
        }
    }

    pub(crate) async fn approve(&mut self, approval: &str, allow: bool) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.approve(approval, allow).await,
            Running::Claude(_) => false,
            Running::Codex(running) => running.approve(approval, allow),
            Running::Antigravity(running) => running.approve(approval, allow),
        }
    }

    pub(crate) fn shots(&mut self) -> Vec<Shot> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => std::mem::take(&mut remote.shots),
            Running::Claude(running) => running.shots(),
            Running::Codex(running) => running.shots(),
            Running::Antigravity(running) => running.shots(),
        }
    }

    pub(crate) async fn finished(
        &mut self, call: &str, _task: &str, path: Option<&Path>,
    ) -> Option<Detail> {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote
                .command(Request::Finished(call.into(), _task.into()))
                .await
                .unwrap_or_default(),
            Running::Claude(running) => {
                running.finished(call, &path.map(claude::ending).unwrap_or_default())
            }
            Running::Codex(_) | Running::Antigravity(_) => None,
        }
    }

    pub(crate) async fn finish(self, grace: Duration) -> String {
        match self {
            #[cfg(target_os = "macos")]
            Running::Remote(remote) => remote.finish(grace).await,
            Running::Claude(running) => running.finish(grace).await,
            Running::Codex(running) => running.finish(grace).await,
            Running::Antigravity(running) => running.finish(grace).await,
        }
    }
}
