//! Request and completion types, and the wires that carry them: Anthropic
//! messages, OpenAI Responses (ChatGPT OAuth), and Apple's models on the
//! device and in Private Cloud Compute.

pub mod anthropic;
pub mod apple;
pub mod openai;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use tokio::sync::mpsc::UnboundedSender;

use crate::provider::Provider;

pub async fn complete(
    client: &reqwest::Client, provider: &Provider, req: &Request, deltas: &UnboundedSender<Piece>,
    asking: &UnboundedSender<apple::Asked>,
) -> Result<Completion, String> {
    if apple::is(&provider.model) {
        apple::complete(provider, req, deltas, asking).await
    } else if openai::is(provider) {
        openai::complete(client, provider, req, deltas).await
    } else {
        anthropic::complete(client, provider, req, deltas).await
    }
}

#[derive(Default)]
pub struct Request {
    pub system: String,
    pub turns: Vec<Turn>,
    pub tools: Vec<ToolSchema>,
    /// The effort the turn asked for.
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Turn {
    User(String),
    Assistant { text: String, calls: Vec<Call> },
    ToolResults(Vec<ToolResult>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: Value,
    pub echo: Option<Echo>,
}

/// Something a provider attached to a call and expects back with it. It
/// means nothing to any other provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Echo {
    pub provider: String,
    pub content: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub id: String,
    pub text: String,
    pub ok: bool,
    /// Pictures the call read, for the model to look at with the result.
    pub media: Vec<Media>,
}

/// A picture or a PDF as a provider takes it: its type and its bytes in
/// base64.
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub mime: String,
    pub data: String,
}

impl Media {
    pub fn is_pdf(&self) -> bool {
        self.mime == PDF
    }
}

pub const PDF: &str = "application/pdf";

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// A piece of a completion as it streams.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Text(String),
    /// Whatever the provider shows of the model's thinking.
    Thinking(String),
}

/// A call the provider made and answered itself: a web search, code it ran.
#[derive(Clone, Debug, PartialEq)]
pub struct Served {
    pub name: String,
    pub args: Value,
    /// What came of it, as markdown: sources as a list of links, output as text.
    pub result: String,
    /// What the provider wants back to stand by what it then said.
    pub echo: Option<Echo>,
}

#[derive(Debug, Default)]
pub struct Completion {
    pub text: String,
    pub thinking: String,
    /// In the order the provider made them, all before `text`.
    pub served: Vec<Served>,
    pub calls: Vec<Call>,
    /// Why the reply stopped short, where it did: out of room, paused, or
    /// declined.
    pub cut: Option<&'static str>,
}

pub const STREAM_IDLE: Duration = Duration::from_secs(120);
const MAX_ATTEMPTS: u32 = 3;

/// A source as a line of a markdown list; one with no title of its own is
/// named for its address.
pub(crate) fn link(title: &str, url: &str) -> String {
    let bare = url.split("://").last().unwrap_or(url).trim_end_matches('/');
    let named = !title.is_empty() && title.parse::<u32>().is_err();
    format!("- [{}]({url})\n", if named { title } else { bare })
}

/// Empty text is `{}`; malformed text is wrapped as `{"raw": text}` so the
/// tool can answer with a steering error instead of the turn dying.
pub fn parse_args(text: &str) -> Value {
    if text.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(text).unwrap_or_else(|_| serde_json::json!({ "raw": text }))
    }
}

pub(crate) enum SendError {
    Status { status: reqwest::StatusCode, message: String },
    Other(String),
}

impl SendError {
    pub(crate) fn into_string(self) -> String {
        match self {
            Self::Status { message, .. } | Self::Other(message) => message,
        }
    }
}

/// Sends `body`, retrying rate limits, server errors, and a connection that
/// failed before any answer a few times before the stream starts; a failed
/// connection is not reused. Non-success responses surface their body.
pub(crate) async fn send(
    client: &reqwest::Client, url: &str, headers: &[(&str, String)], body: &Value,
) -> Result<reqwest::Response, String> {
    send_checked(client, url, headers, body)
        .await
        .map_err(SendError::into_string)
}

/// Like [`send`], preserving the HTTP status code on non-success responses so
/// OAuth wires can detect `401 Unauthorized` cleanly and refresh once.
pub(crate) async fn send_checked(
    client: &reqwest::Client, url: &str, headers: &[(&str, String)], body: &Value,
) -> Result<reqwest::Response, SendError> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let mut request = client.post(url).json(body);
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let started = std::time::Instant::now();
        let resp = match request.send().await {
            Ok(resp) => resp,
            Err(err) => {
                // The whole chain, down to the TLS alert, for a user's log.
                tracing::warn!(
                    attempt = attempts,
                    body_bytes = body.to_string().len(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = ?err,
                    "provider request failed before an answer"
                );
                if attempts < MAX_ATTEMPTS && (err.is_request() || err.is_connect()) {
                    tokio::time::sleep(Duration::from_millis(500 * attempts as u64)).await;
                    continue;
                }
                return Err(SendError::Other(unsent(err)));
            }
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        if (status.as_u16() == 429 || status.is_server_error()) && attempts < MAX_ATTEMPTS {
            let wait = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(2 * attempts as u64)
                .min(30);
            tokio::time::sleep(Duration::from_secs(wait)).await;
            continue;
        }
        let message = explain(status, &resp.text().await.unwrap_or_default());
        return Err(SendError::Status { status, message });
    }
}

/// Why a request got no response. A server that is not there reads as its
/// address; reqwest's own text for that is "error sending request".
pub(crate) fn unsent(err: reqwest::Error) -> String {
    let target = err.url().and_then(|url| {
        let host = url.host_str()?;
        Some(
            url.port()
                .map_or(host.to_string(), |port| format!("{host}:{port}")),
        )
    });
    match target {
        Some(target) if err.is_connect() || err.is_timeout() => format!("can't reach {target}"),
        _ => format!("request failed: {}", err.without_url()),
    }
}

/// A failed response as a sentence: the status and the message inside the
/// provider's JSON.
pub(crate) fn explain(status: reqwest::StatusCode, body: &str) -> String {
    let said = serde_json::from_str::<Value>(body).ok();
    let message = said.as_ref().and_then(|v| v["error"]["message"].as_str());
    let detail: String = message.unwrap_or(body.trim()).chars().take(500).collect();
    if detail.is_empty() { status.to_string() } else { format!("{status}: {detail}") }
}

/// Splits a byte stream into SSE `data:` payloads. Bytes are decoded per
/// complete line, since network chunks split multi-byte characters.
#[derive(Default)]
pub(crate) struct Sse {
    buf: Vec<u8>,
}

impl Sse {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(payload) = line.trim().strip_prefix("data:") {
                out.push(payload.trim().to_string());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A connection that drops before answering is tried again on a new one.
    #[test]
    fn a_dropped_connection_is_tried_again() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/x", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (dropped, _) = listener.accept().unwrap();
            drop(dropped);
            let (mut answered, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = answered.read(&mut buf);
            let body = "ok";
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            answered.write_all(reply.as_bytes()).unwrap();
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let client = lb_rs::io::network::client_builder()
            .build()
            .unwrap_or_default();
        let resp = rt.block_on(send(&client, &url, &[], &json!({})));
        assert_eq!(rt.block_on(resp.unwrap().text()).unwrap(), "ok");
    }

    /// The user reads the sentence, not the envelope.
    #[test]
    fn errors_read_as_their_message() {
        let status = reqwest::StatusCode::NOT_FOUND;
        let wrapped =
            "{\"type\":\"error\",\"error\":{\"type\":\"x\",\"message\":\"No such model.\"}}";
        for (body, message) in [(wrapped, "No such model."), ("no key", "no key")] {
            assert_eq!(explain(status, body), format!("404 Not Found: {message}"), "{body}");
        }
        assert_eq!(explain(status, "  "), "404 Not Found");
    }

    #[test]
    fn sse_splits_lines_and_survives_a_split_character() {
        let mut sse = Sse::default();
        let text = "data: {\"a\":\"é\"}\n\ndata: [DONE]\n";
        let bytes = text.as_bytes();
        let cut = text.find('é').unwrap() + 1;
        let mut got = sse.push(&bytes[..cut]);
        got.extend(sse.push(&bytes[cut..]));
        assert_eq!(got, ["{\"a\":\"é\"}", "[DONE]"]);
    }

    /// A picture a call read goes inside its result, and a PDF as a document.
    #[test]
    fn a_picture_goes_inside_its_result() {
        use crate::provider::Provider;
        let call =
            Call { id: "c".into(), name: "read".into(), args: serde_json::json!({}), echo: None };
        let picture = Media { mime: "image/png".into(), data: "AAAA".into() };
        let result =
            ToolResult { id: "c".into(), text: "a picture".into(), ok: true, media: vec![picture] };
        let mut req = Request {
            turns: vec![
                Turn::User("look".into()),
                Turn::Assistant { text: String::new(), calls: vec![call] },
                Turn::ToolResults(vec![result]),
            ],
            ..Default::default()
        };
        let provider = Provider::at("http://a", "m");

        let sent = anthropic::body(&provider, &req, 1024);
        let block = &sent["messages"][2]["content"][0];
        assert_eq!(block["content"][0]["text"], "a picture");
        assert_eq!(block["content"][1]["source"]["data"], "AAAA");

        let Turn::ToolResults(results) = &mut req.turns[2] else { panic!() };
        results[0].media[0].mime = PDF.into();
        let sent = anthropic::body(&provider, &req, 1024);
        assert_eq!(sent["messages"][2]["content"][0]["content"][1]["type"], "document");
    }

    #[test]
    fn args_parse_or_wrap() {
        assert_eq!(parse_args(""), serde_json::json!({}));
        assert_eq!(parse_args("{\"a\":1}"), serde_json::json!({"a": 1}));
        assert_eq!(parse_args("{nope"), serde_json::json!({"raw": "{nope"}));
    }
}
