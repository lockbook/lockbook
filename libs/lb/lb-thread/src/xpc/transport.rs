//! One non-reconnecting XPC session per run or query. No peer identity,
//! callback or pending reply survives the session.
use crate::Error;
use serde::{Serialize, de::DeserializeOwned};
use std::ffi::c_void;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

type Object = *mut c_void;
struct Inbox {
    messages: mpsc::Sender<Message>,
    // The cancellation callback drops the only sender, even during a blocked command.
    _lifetime: watch::Sender<()>,
}

fn mailbox() -> (Box<Inbox>, Incoming, watch::Receiver<()>) {
    let (messages, rx) = mpsc::channel(8);
    let (tx, closed) = watch::channel(());
    (Box::new(Inbox { messages, _lifetime: tx }), rx, closed)
}
type Response = oneshot::Sender<Vec<u8>>;
const LIMIT: usize = 64 * 1024 * 1024;
const UNAVAILABLE: &str =
    "Couldn't connect to the signed Lockbook CLI service. Check that it's running and try again.";

unsafe extern "C" {
    fn lb_sandboxed() -> bool;
    fn lb_connect(inbox: Object) -> Object;
    fn lb_call(peer: Object, data: *const u8, len: usize, context: Object);
    fn lb_reply(peer: Object, reply: Object, data: *const u8, len: usize);
    fn lb_cancel(peer: Object);
    fn lb_close(peer: Object);
    fn xpc_release(object: Object);
}

pub fn sandboxed() -> bool {
    static SANDBOX: LazyLock<bool> = LazyLock::new(|| unsafe { lb_sandboxed() });
    *SANDBOX
}

// XPC sessions support concurrent sends and cancellation. The final Arc
// owns the create/retain from the C bridge. Each reply is used exactly once.
pub(super) struct Peer(Object, watch::Receiver<()>);
unsafe impl Send for Peer {}
unsafe impl Sync for Peer {}

impl Drop for Peer {
    fn drop(&mut self) {
        unsafe { lb_close(self.0) }
    }
}

pub(super) struct Message {
    data: Vec<u8>,
    reply: Object,
}
unsafe impl Send for Message {}

impl Drop for Message {
    fn drop(&mut self) {
        unsafe { xpc_release(self.reply) }
    }
}

impl Message {
    pub fn read<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.data).map_err(|_| incompatible())
    }

    pub fn reply(self, peer: &Peer, value: Result<impl Serialize, Error>) {
        let result = value.map_err(|e| e.to_string());
        let bytes = encode(&result)
            .unwrap_or_else(|e| serde_json::to_vec(&Result::<(), _>::Err(e.to_string())).unwrap());
        unsafe { lb_reply(peer.0, self.reply, bytes.as_ptr(), bytes.len()) }
    }
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, Error> {
    let data = serde_json::to_vec(value).map_err(|_| incompatible())?;
    if data.len() > LIMIT {
        return Err(Error::Thread("Message too large for the Lockbook CLI service.".into()));
    }
    Ok(data)
}

pub(super) fn incompatible() -> Error {
    Error::Thread("Incompatible Lockbook CLI service. Check the app and CLI versions.".into())
}

pub(super) type Incoming = mpsc::Receiver<Message>;

impl Peer {
    pub fn connect() -> Result<(Arc<Self>, Incoming), Error> {
        let (inbox, rx, closed) = mailbox();
        let raw = unsafe { lb_connect(Box::into_raw(inbox).cast()) };
        if raw.is_null() {
            return Err(Error::Thread(UNAVAILABLE.into()));
        }
        Ok((Arc::new(Self(raw, closed)), rx))
    }

    pub async fn call<T: DeserializeOwned>(
        &self, request: &impl Serialize, seconds: u64,
    ) -> Result<T, Error> {
        let mut pending = self.send(request)?;
        tokio::time::timeout(Duration::from_secs(seconds), pending.receive())
            .await
            .map_err(|_| {
                // The command may already have run. Never retry it or leave
                // another read waiting forever on the same session.
                unsafe { lb_cancel(self.0) }
                Error::Thread("Lockbook CLI service timed out.".into())
            })?
    }

    pub fn send(&self, request: &impl Serialize) -> Result<Pending, Error> {
        if self.1.has_changed().is_err() {
            return Err(Error::Thread(super::DISCONNECTED.into()));
        }
        let bytes = encode(request)?;
        let (tx, rx) = oneshot::channel();
        // XPC copies the payload now and calls lb_response even on cancellation.
        unsafe { lb_call(self.0, bytes.as_ptr(), bytes.len(), Box::into_raw(Box::new(tx)).cast()) };
        Ok(Pending(rx))
    }
}

pub(super) struct Pending(oneshot::Receiver<Vec<u8>>);

impl Pending {
    pub async fn receive<T: DeserializeOwned>(&mut self) -> Result<T, Error> {
        let data = (&mut self.0)
            .await
            .map_err(|_| Error::Thread(UNAVAILABLE.into()))?;
        serde_json::from_slice::<Result<T, String>>(&data)
            .map_err(|_| incompatible())?
            .map_err(Error::Thread)
    }
}

#[cfg(feature = "service")]
#[unsafe(no_mangle)]
extern "C" fn lb_accept(raw: Object) -> *mut Inbox {
    let (inbox, rx, mut closed) = mailbox();
    let peer = Arc::new(Peer(raw, closed.clone()));
    super::service::accept(peer, rx, async move {
        let _ = closed.changed().await;
    });
    Box::into_raw(inbox)
}

// XPC serializes the incoming callbacks and delivers cancellation last.
// A null or oversized payload, missing reply or full queue fails closed.
#[unsafe(no_mangle)]
unsafe extern "C" fn lb_incoming(
    inbox: *mut Inbox, data: *const u8, len: usize, reply: Object,
) -> bool {
    let mut message = Message { data: Vec::new(), reply };
    if data.is_null() || len > LIMIT {
        return false;
    }
    message.data = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
    unsafe { &*inbox }.messages.try_send(message).is_ok()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lb_cancelled(inbox: *mut Inbox) {
    drop(unsafe { Box::from_raw(inbox) });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn lb_response(context: *mut Response, data: *const u8, len: usize) {
    let tx = unsafe { Box::from_raw(context) };
    if !data.is_null() && len <= LIMIT {
        let _ = tx.send(unsafe { std::slice::from_raw_parts(data, len) }.to_vec());
    }
}
