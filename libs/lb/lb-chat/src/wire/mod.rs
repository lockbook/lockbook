//! Provider-neutral request and completion types. No wire dialect carries
//! them to a provider yet.

use lb_rs::model::chat::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::provider::Provider;

#[derive(Default)]
pub struct Request {
    pub system: String,
    pub turns: Vec<Turn>,
    pub tools: Vec<ToolSchema>,
    /// The chat's `Settings::effort`; each dialect says it its own way.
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

/// Something a provider attached to a call and expects back with it: Google
/// signs each function call. It means nothing to any other provider.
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

/// A flat JSON-schema object with `additionalProperties: false`.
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
    /// A file it made, as its extension and bytes; kept beside the chat,
    /// its path then being the result.
    pub file: Option<(String, Vec<u8>)>,
}

#[derive(Debug, Default)]
pub struct Completion {
    pub text: String,
    pub thinking: String,
    /// In the order the provider made them, all before `text`.
    pub served: Vec<Served>,
    pub calls: Vec<Call>,
    pub usage: Usage,
    /// The reply reached the most it may hold and was cut off there.
    pub cut: bool,
}

/// Run one completion, sending its pieces as they arrive. Dropping the
/// future cancels the request; the caller keeps the pieces it has seen.
pub async fn complete(
    _client: &reqwest::Client, provider: &Provider, _req: &Request,
    _deltas: &UnboundedSender<Piece>,
) -> Result<Completion, String> {
    Err(format!("no wire dialect reaches {} yet", provider.label()))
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
