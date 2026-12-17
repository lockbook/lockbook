//! The app remains the thread host. Use one authenticated session per Running
//! so cancellation, the MCP callback and all in-flight replies share its lifetime.
#[cfg(feature = "service")]
mod service;
#[cfg(test)]
mod tests;
mod transport;
#[cfg(feature = "service")]
pub use service::serve;
#[cfg(feature = "service")]
pub(super) use service::serving;
pub use transport::sandboxed;

use super::harness::{Frame, Harness, Model, Picture, Rewound, Session, Shot, Spawn};
use super::{Error, Serve};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;
use transport::{Incoming, Peer, incompatible};
use uuid::Uuid;

const VERSION: u32 = 1;
const DISCONNECTED: &str =
    "The Lockbook CLI service disconnected. Send a new message to reconnect.";

// Deliberately no Options, executable, environment, vault path or credentials.
#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Available,
    Models(Harness),
    Rewind(String, Uuid),
    Checkout,
    Start(Start),
    Next,
    Say(Uuid, String, Vec<Picture>, Option<String>),
    Replace(Uuid, String, Vec<Picture>, Option<String>),
    Interrupt(bool),
    SendNow,
    Unsend(Uuid),
    StopTask(String),
    Answer(String, Option<Value>),
    Approve(String, bool),
    Finished(String, String),
    Finish(Duration),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Start {
    harness: Harness,
    dir: PathBuf,
    session: Session,
    model: Option<String>,
    effort: Option<String>,
    permission_mode: Option<String>,
    tools: bool,
}

async fn connect(version: u32) -> Result<(Arc<Peer>, Incoming), Error> {
    let (peer, incoming) = Peer::connect()?;
    // XPC checks incoming messages. Send no user data until a verified
    // reply has arrived. XPC sessions never reconnect on our behalf.
    if peer.call::<u32>(&version, 15).await? != version {
        return Err(incompatible());
    }
    Ok((peer, incoming))
}

async fn query<T: DeserializeOwned>(request: Request) -> Result<T, Error> {
    let (peer, _incoming) = connect(VERSION).await?;
    peer.call(&request, 90).await
}

pub(super) async fn available() -> Result<Vec<Harness>, Error> {
    query(Request::Available).await
}

pub(super) async fn models(harness: Harness) -> Result<Vec<Model>, Error> {
    query(Request::Models(harness)).await
}

pub(super) async fn rewind(native: &str, to: Uuid) -> Result<Rewound, Error> {
    query(Request::Rewind(native.into(), to)).await
}

type Batch = Option<(Vec<Frame>, Vec<Shot>)>;

pub(super) struct Remote {
    peer: Arc<Peer>,
    pub fresh: bool,
    pub shots: Vec<Shot>,
    pending: Option<transport::Pending>,
    // Vendor request IDs can start over when a process restarts.
    approval_prefix: String,
}

impl Remote {
    pub async fn spawn(spawn: Spawn<'_>) -> Result<Self, Error> {
        let (peer, incoming) = connect(VERSION).await?;
        let tools = spawn.opts.serve.clone();
        let start = Request::Start(Start {
            harness: spawn.harness,
            dir: spawn.dir.into(),
            session: spawn.session,
            model: spawn.model.map(Into::into),
            effort: spawn.effort.map(Into::into),
            permission_mode: spawn.permission_mode.map(Into::into),
            tools: tools.is_some(),
        });
        // Both Codex and Antigravity initialize tools during startup.
        tokio::spawn(callbacks(
            Arc::downgrade(&peer),
            incoming,
            tools,
            spawn.permission_mode == Some("read-only"),
        ));
        let fresh = peer.call(&start, 90).await?;
        let approval_prefix = Uuid::new_v4().to_string();
        Ok(Self { peer, fresh, shots: Vec::new(), pending: None, approval_prefix })
    }

    pub async fn command<T: DeserializeOwned>(&self, request: Request) -> Result<T, Error> {
        self.peer.call(&request, 30).await
    }

    pub async fn approve(&self, id: &str, allow: bool) -> bool {
        let Some(id) = id.strip_prefix(&self.approval_prefix) else { return false };
        self.command(Request::Approve(id.into(), allow))
            .await
            .unwrap_or(false)
    }

    pub async fn next(&mut self) -> std::io::Result<Option<Vec<Frame>>> {
        // The host selects Next against UI commands. Keep one outstanding
        // read across those cancellations, so frames can't be lost or replayed.
        if self.pending.is_none() {
            self.pending = Some(
                self.peer
                    .send(&Request::Next)
                    .map_err(std::io::Error::other)?,
            );
        }
        let batch = self.pending.as_mut().unwrap().receive::<Batch>().await;
        self.pending = None;
        Ok(batch
            .map_err(std::io::Error::other)?
            .map(|(mut frames, shots)| {
                for frame in &mut frames {
                    let id = match frame {
                        Frame::Approval(ask) => &mut ask.id,
                        Frame::Resolved(id) => id,
                        _ => continue,
                    };
                    id.insert_str(0, &self.approval_prefix);
                }
                self.shots = shots;
                frames
            }))
    }

    pub async fn finish(self, grace: Duration) -> String {
        self.peer
            .call(&Request::Finish(grace), 8)
            .await
            .unwrap_or_else(|_| DISCONNECTED.into())
    }
}

async fn callbacks(
    peer: Weak<Peer>, mut incoming: Incoming, tools: Option<Serve>, read_only: bool,
) {
    while let Some(request) = incoming.recv().await {
        if incoming.is_closed() || peer.strong_count() == 0 {
            break;
        }
        let reply = match (request.read(), tools.clone()) {
            (Ok(message), Some(tools)) => {
                tokio::task::spawn_blocking(move || tools.scoped(message, read_only))
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        if let Some(peer) = peer.upgrade() {
            request.reply(&peer, Ok(reply));
        }
    }
}
