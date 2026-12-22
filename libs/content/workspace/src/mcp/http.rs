//! Stateless Streamable HTTP for local MCP clients. Each listener belongs to one client
//! and can reach only the handler the workspace gave it.
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use lb_thread::{Asked, HttpMcp};
use rand::RngCore;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;

const BODY_LIMIT: usize = 8 * 1024 * 1024;
const CONNECTIONS: usize = 32;

type ReplyFuture = Pin<Box<dyn Future<Output = Option<Value>> + Send>>;

struct Endpoint<R> {
    host: String,
    authorization: String,
    run: R,
    calls: UnboundedSender<Asked>,
}

/// Start in the thread host's Tokio runtime. The endpoint is never published to other
/// processes via settings, a command line, or the vault.
pub fn listen(handle: impl FnMut(&Value) -> Option<Value> + Send + 'static) -> io::Result<HttpMcp> {
    let handle = Arc::new(Mutex::new(handle));
    listen_with(move |message| {
        let handle = handle.clone();
        Box::pin(async move {
            // Wait for this session's previous non-tool call before scheduling blocking vault work.
            // Closing the listener cancels requests waiting here.
            let mut handle = handle.lock_owned().await;
            tokio::task::spawn_blocking(move || handle(&message))
                .await
                .ok()
                .flatten()
        })
    })
}

/// Like [`listen`], but executes concurrent requests in parallel on Tokio's
/// blocking pool without serializing behind an outer mutex.
pub fn listen_concurrent(
    handle: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
) -> io::Result<HttpMcp> {
    let handle = Arc::new(handle);
    listen_with(move |message| {
        let handle = handle.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || handle(&message))
                .await
                .ok()
                .flatten()
        })
    })
}

fn listen_with<R>(run: R) -> io::Result<HttpMcp>
where
    R: Fn(Value) -> ReplyFuture + Send + Sync + 'static,
{
    let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let listener = TcpListener::from_std(socket)?;
    let host = listener.local_addr()?.to_string();
    let url = format!("http://{host}/mcp");
    let mut secret = [0; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut secret)
        .map_err(io::Error::other)?;
    let bearer = URL_SAFE_NO_PAD.encode(secret);
    let (calls, asked) = unbounded_channel();
    let endpoint = Arc::new(Endpoint {
        host,
        authorization: format!("Bearer {bearer}"),
        run,
        calls,
    });

    let task = tokio::spawn(async move {
        // Dropping the listener also aborts open connections, including keep-alive clients.
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
                incoming = listener.accept(), if connections.len() < CONNECTIONS => {
                    let Ok((stream, _)) = incoming else { break };
                    let endpoint = endpoint.clone();
                    connections.spawn(async move {
                        let service = service_fn(move |req| {
                            let endpoint = endpoint.clone();
                            async move { Ok::<_, Infallible>(endpoint.reply(req).await) }
                        });
                        let _ = http1::Builder::new()
                            .timer(hyper_util::rt::TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(15))
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
            }
        }
    });
    Ok(HttpMcp { url, bearer, asked, task })
}

fn empty(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::default())
        .unwrap()
}

impl<R: Fn(Value) -> ReplyFuture + Send + Sync + 'static> Endpoint<R> {
    async fn reply(self: Arc<Self>, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let headers = request.headers();
        // Native clients only. Reject browser origins and DNS rebinding before reading a body.
        if headers.contains_key(ORIGIN)
            || headers
                .get(HOST)
                .is_none_or(|host| host != self.host.as_str())
        {
            return empty(StatusCode::FORBIDDEN);
        }
        if headers
            .get(AUTHORIZATION)
            .is_none_or(|value| value != self.authorization.as_str())
        {
            return empty(StatusCode::UNAUTHORIZED);
        }
        if request.uri().path() != "/mcp" {
            return empty(StatusCode::NOT_FOUND);
        }
        if request.method() != Method::POST {
            // No server-initiated messages or SSE stream.
            return empty(StatusCode::METHOD_NOT_ALLOWED);
        }
        if let Some(version) = headers.get("mcp-protocol-version") {
            if !super::PROTOCOLS.iter().any(|v| version == *v) {
                return empty(StatusCode::BAD_REQUEST);
            }
        }
        let mime = headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next());
        if !mime.is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json")) {
            return empty(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }

        let body = Limited::new(request.into_body(), BODY_LIMIT).collect();
        let bytes = match timeout(Duration::from_secs(15), body).await {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(_)) => return empty(StatusCode::PAYLOAD_TOO_LARGE),
            Err(_) => return empty(StatusCode::REQUEST_TIMEOUT),
        };
        let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
            return empty(StatusCode::BAD_REQUEST);
        };
        if message["jsonrpc"] != "2.0" || !message["method"].is_string() {
            return empty(StatusCode::BAD_REQUEST);
        }
        match message.get("id") {
            None => return empty(StatusCode::ACCEPTED),
            Some(Value::Number(_) | Value::String(_)) => {}
            _ => return empty(StatusCode::BAD_REQUEST),
        }
        let answered = if message["method"] == "tools/call" {
            let (reply, answer) = oneshot::channel();
            match self.calls.send((message, reply)) {
                Ok(()) => answer.await.ok().flatten(),
                Err(_) => None,
            }
        } else {
            (self.run)(message).await
        };
        match answered {
            Some(value) => match serde_json::to_vec(&value) {
                Ok(body) => Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .body(Full::new(Bytes::from(body)))
                    .unwrap(),
                Err(_) => empty(StatusCode::INTERNAL_SERVER_ERROR),
            },
            None => empty(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Client;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn only_this_clients_credential_reaches_its_handler() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let server = listen(move |message| {
            seen.fetch_add(1, Ordering::Relaxed);
            Some(json!({"jsonrpc":"2.0", "id":message["id"], "result":{}}))
        })
        .unwrap();
        let other = listen(|_| panic!("wrong listener")).unwrap();
        assert_ne!(server.bearer, other.bearer);
        let client = Client::builder().no_proxy().build().unwrap();
        let ping = || {
            client
                .post(&server.url)
                .json(&json!({"jsonrpc":"2.0","method":"ping","id":42}))
        };
        let authorized = || ping().bearer_auth(&server.bearer);
        for (request, expected) in [
            (ping(), StatusCode::UNAUTHORIZED),
            (ping().bearer_auth(&other.bearer), StatusCode::UNAUTHORIZED),
            (authorized().header("origin", "https://example.org"), StatusCode::FORBIDDEN),
            (authorized().header("host", "example.org"), StatusCode::FORBIDDEN),
            (authorized().header("mcp-protocol-version", "bogus"), StatusCode::BAD_REQUEST),
            (client.get(&server.url).bearer_auth(&server.bearer), StatusCode::METHOD_NOT_ALLOWED),
            (authorized().body("broken"), StatusCode::BAD_REQUEST),
            (authorized().body(vec![0; BODY_LIMIT + 1]), StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            assert_eq!(request.send().await.unwrap().status(), expected);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let reply = authorized()
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(reply["id"], 42);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let reuse = authorized();
        drop(server);
        tokio::task::yield_now().await;
        assert!(reuse.send().await.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn tool_calls_wait_for_the_session_to_answer() {
        let mut server = listen(|_| panic!("answered a tool call itself")).unwrap();
        let client = Client::builder().no_proxy().build().unwrap();
        let call = json!({"jsonrpc":"2.0","method":"tools/call","id":7,"params":{"name":"read"}});
        let request = client
            .post(&server.url)
            .bearer_auth(&server.bearer)
            .json(&call);
        let sent = tokio::spawn(request.send());
        let (message, reply) = server.asked.recv().await.unwrap();
        assert_eq!(message, call);
        reply
            .send(Some(json!({"jsonrpc":"2.0","id":7,"result":{}})))
            .unwrap();
        let answered = sent.await.unwrap().unwrap().json::<Value>().await.unwrap();
        assert_eq!(answered["id"], 7);
    }

    #[tokio::test]
    async fn concurrent_requests_run_in_parallel_via_spawn_blocking() {
        use std::time::Instant;

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let cur = in_flight.clone();
        let peak = max_in_flight.clone();
        let server = listen_concurrent(move |message| {
            let active = cur.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(active, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(80));
            cur.fetch_sub(1, Ordering::SeqCst);
            Some(json!({"jsonrpc":"2.0", "id": message["id"], "result": {"ok": true}}))
        })
        .unwrap();

        let client = Client::builder().no_proxy().build().unwrap();
        let started = Instant::now();
        let mut set = JoinSet::new();
        for id in 0..4 {
            let client = client.clone();
            let url = server.url.clone();
            let bearer = server.bearer.clone();
            set.spawn(async move {
                let resp = client
                    .post(&url)
                    .bearer_auth(&bearer)
                    .json(&json!({"jsonrpc":"2.0","method":"ping","id":id}))
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(resp["id"], id);
            });
        }
        while let Some(res) = set.join_next().await {
            res.unwrap();
        }
        let elapsed = started.elapsed();
        assert!(
            max_in_flight.load(Ordering::SeqCst) >= 4,
            "expected all 4 blocking handlers to overlap, got {}",
            max_in_flight.load(Ordering::SeqCst)
        );
        assert!(
            elapsed < Duration::from_millis(220),
            "4 x 80ms concurrent HTTP MCP requests took {elapsed:?} (expected < 220ms)"
        );
    }
}
