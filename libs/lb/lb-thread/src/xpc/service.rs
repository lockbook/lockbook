//! The CLI never opens an Lb. Every callback is bound to the app session
//! that started the run, including during the vendor's initial handshake.
use super::transport::{Incoming, Message, Peer, incompatible};
use super::{Batch, Request, Start, VERSION};
use crate::harness::{Frame, Harness, Running, Session, Spawn, local_rewind};
use crate::{Error, Options, Serve, antigravity, codex, git_checkout, installed};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::runtime::Handle;

static SERVICE: OnceLock<Handle> = OnceLock::new();

pub(crate) fn serving() -> bool {
    SERVICE.get().is_some()
}

/// Run under a per-user LaunchAgent with the app group's Mach service.
pub async fn serve() -> Result<(), Error> {
    unsafe extern "C" {
        fn lb_listen() -> bool;
    }
    if super::sandboxed() || SERVICE.set(Handle::current()).is_err() || !unsafe { lb_listen() } {
        return Err(Error::Thread(
            "Can't start the Lockbook CLI service. Run it as a LaunchAgent on macOS 26 or later."
                .into(),
        ));
    }
    std::future::pending().await
}

pub(super) fn accept(
    peer: Arc<Peer>, mut incoming: Incoming, closed: impl Future<Output = ()> + Send + 'static,
) {
    SERVICE.get().unwrap().spawn(async move {
        let result = tokio::select! {
            biased;
            _ = closed => return,
            result = session(&peer, &mut incoming) => result,
        };
        if result.is_ok() {
            // Cancellation discards unsent replies. Let the caller close
            // after consuming the last reply (including a startup error).
            let _ = tokio::time::timeout(Duration::from_secs(5), incoming.recv()).await;
        }
    });
}

async fn receive(incoming: &mut Incoming) -> Result<Message, Error> {
    tokio::time::timeout(Duration::from_secs(10), incoming.recv())
        .await
        .ok()
        .flatten()
        .ok_or_else(incompatible)
}

async fn session(peer: &Arc<Peer>, incoming: &mut Incoming) -> Result<(), Error> {
    let hello = receive(incoming).await?;
    let version = hello.read::<u32>()?;
    hello.reply(peer, Ok(VERSION));
    if version != VERSION {
        return Ok(());
    }

    let first = receive(incoming).await?;
    let Start { harness, dir, session, model, effort, permission_mode, tools } =
        match first.read()? {
            Request::Start(start) => start,
            Request::Available => {
                first.reply(peer, Ok(installed()));
                return Ok(());
            }
            Request::Models(harness) => {
                let models = match harness {
                    Harness::Codex => codex::models(&codex::find()).await,
                    Harness::Antigravity => antigravity::models(&antigravity::find()).await,
                    Harness::ClaudeCode => Err(incompatible()),
                };
                first.reply(peer, models);
                return Ok(());
            }
            Request::Rewind(native, to) => {
                let opts = Options::new(PathBuf::new());
                first.reply(peer, Ok(local_rewind(Harness::ClaudeCode, &opts, Some(&native), to)));
                return Ok(());
            }
            _ => return Err(incompatible()),
        };

    let mut opts = Options::new(dir);
    if tools {
        let peer = Arc::downgrade(peer);
        let proxy = Serve::new(move |message| {
            let peer = peer.upgrade()?;
            SERVICE
                .get()?
                .block_on(peer.call(&message, 60))
                .ok()
                .flatten()
        });
        // The CLI holds the local ACP bearer. Authorization and tool execution
        // stay on the originating app connection, as for SDK and dynamic calls.
        opts.serve = Some(proxy.clone().with_http(move |_| {
            let proxy = proxy.clone();
            crate::http::listen(move |message| proxy.handle(message.clone()))
        }));
    }
    if !opts.dir.is_absolute() || !valid(&session) {
        first.reply(peer, Err::<(), _>(Error::Thread("Invalid local project or session.".into())));
        return Ok(());
    }
    let spawn = Spawn {
        harness,
        session,
        opts: &opts,
        dir: &opts.dir,
        model: model.as_deref(),
        effort: effort.as_deref(),
        permission_mode: permission_mode.as_deref(),
    };
    let mut running = match Running::spawn(spawn).await {
        Ok(running) => running,
        Err(error) => {
            first.reply(peer, Err::<(), _>(error));
            return Ok(());
        }
    };
    first.reply(peer, Ok(running.fresh()));
    let finish = drive(peer, incoming, &mut running, opts.dir).await;
    let grace = finish.as_ref().map(|(_, grace)| *grace).unwrap_or_default();
    let stderr = running.finish(grace).await;
    let (reply, _) = finish?;
    reply.reply(peer, Ok(crate::claude::tail(&stderr, 2000).0));
    Ok(())
}

fn valid(session: &Session) -> bool {
    let id = |s: &str| !s.is_empty() && !s.starts_with('-') && !s.contains('/');
    match session {
        Session::Resume(s) | Session::New(s) => id(s),
        Session::Fork { from, at, id: new } => id(from) && id(at) && id(new),
    }
}

async fn drive(
    peer: &Peer, incoming: &mut Incoming, running: &mut Running, dir: PathBuf,
) -> Result<(Message, Duration), Error> {
    let mut next: Option<Message> = None;
    // Keep task paths service-local. The app can request output only for a
    // task in the most recent batch, before it asks for the next one.
    let mut outputs = HashMap::new();
    loop {
        let message = tokio::select! {
            message = incoming.recv() => message.ok_or_else(incompatible)?,
            frames = running.next(), if next.is_some() => {
                let batch: Batch = frames?.map(|frames| {
                    for frame in &frames {
                        if let Frame::TaskEnded(task) = frame {
                            outputs.insert(task.task.clone(), task.output.clone());
                        }
                    }
                    (frames, running.shots())
                });
                next.take().unwrap().reply(peer, Ok(batch));
                continue;
            }
        };
        match message.read()? {
            Request::Checkout => {
                let dir = dir.clone();
                let checkout = tokio::task::spawn_blocking(move || git_checkout(&dir))
                    .await
                    .unwrap_or_default();
                message.reply(peer, Ok(checkout));
            }
            Request::Next if next.is_none() => {
                outputs.clear();
                next = Some(message);
            }
            Request::Say(id, text, pictures, tier) => {
                message.reply(peer, running.say(id, &text, pictures, tier).await)
            }
            Request::Replace(id, text, pictures, tier) => {
                message.reply(peer, running.replace(id, &text, pictures, tier).await)
            }
            Request::Interrupt(cancel) => message.reply(peer, running.interrupt(cancel).await),
            Request::SendNow => message.reply(peer, Ok(running.send_now().await)),
            Request::Unsend(id) => message.reply(peer, running.unsend(id).await),
            Request::StopTask(task) => message.reply(peer, running.stop_task(&task).await),
            Request::Answer(id, reply) => message.reply(peer, running.answer(&id, reply).await),
            Request::Approve(id, allow) => {
                message.reply(peer, Ok(running.approve(&id, allow).await))
            }
            Request::Finished(call, task) => {
                let path = outputs.remove(&task).ok_or_else(incompatible)?;
                message.reply(peer, Ok(running.finished(&call, &task, path.as_deref()).await));
            }
            Request::Finish(grace) => return Ok((message, grace.min(Duration::from_secs(3)))),
            _ => return Err(incompatible()),
        }
    }
}
