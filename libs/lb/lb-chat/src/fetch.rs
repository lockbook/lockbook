use std::time::Duration;

use reqwest::Client;
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use serde_json::json;

use crate::context::{Entry, What, truncate};
use crate::tools::ToolOutcome;
use crate::wire::ToolSchema;

pub const NAME: &str = "fetch";
pub const AGENT: &str = concat!("Lockbook/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const BYTES_MAX: usize = 2 * 1024 * 1024;
const WIDTH: usize = 100;

/// Builds a pooled HTTP client scoped to the caller's Tokio runtime (e.g. per
/// `Worker`) for TCP connection pooling and TLS session reuse without sharing
/// connections across short-lived runtimes.
pub(crate) fn build_client() -> Client {
    lb_rs::io::network::client_builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

pub fn schema() -> ToolSchema {
    ToolSchema {
        name: NAME.into(),
        description: "Read a web page as text. Only an address the user gave, or one that a note \
                      or an earlier page shows, can be read; ask the user for any other."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "the page's full http or https address" },
            },
            "required": ["url"],
            "additionalProperties": false,
        }),
    }
}

pub fn allowed(url: &str, entries: &[Entry]) -> bool {
    let bare = url.trim_end_matches('/');
    !bare.is_empty()
        && entries.iter().any(|entry| match &entry.what {
            What::Asked(text) => text.contains(bare),
            What::Did { result, ok: true, .. } => result.contains(bare),
            _ => false,
        })
}

pub async fn fetch(client: &Client, url: &str, most: usize) -> ToolOutcome {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return ToolOutcome::err("only http and https addresses can be read");
    }
    let mut response = match client
        .get(url)
        .header(USER_AGENT, AGENT)
        .timeout(TIMEOUT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => return ToolOutcome::err(format!("{url} could not be reached: {err}")),
    };
    let status = response.status();
    if !status.is_success() {
        return ToolOutcome::err(format!("{url} answered {status}"));
    }
    let kind = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .unwrap_or_default()
        .to_lowercase();
    let html = kind.contains("html");
    if !(html || kind.is_empty() || kind.starts_with("text/") || kind.contains("json")) {
        return ToolOutcome::err(format!("{url} is {kind}, not a page of text"));
    }
    if response
        .content_length()
        .is_some_and(|len| len > BYTES_MAX as u64)
    {
        return ToolOutcome::err(format!("{url} is too large to read"));
    }
    let cap = response
        .content_length()
        .map(|len| (len as usize).min(BYTES_MAX))
        .unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= BYTES_MAX => bytes.extend(chunk),
            Ok(Some(_)) => return ToolOutcome::err(format!("{url} is too large to read")),
            Ok(None) => break,
            Err(err) => return ToolOutcome::err(format!("{url} stopped partway: {err}")),
        }
    }
    let text = match html {
        true => match html2text::from_read(bytes.as_slice(), WIDTH) {
            Ok(text) => text,
            Err(err) => return ToolOutcome::err(format!("{url} could not be read: {err}")),
        },
        false => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let text = text.trim();
    if text.is_empty() {
        return ToolOutcome::err(format!("{url} has no text"));
    }
    ToolOutcome::ok(truncate(text, most))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn entry(what: What) -> Entry {
        Entry { from: "me".into(), what }
    }

    fn did(result: &str, ok: bool) -> Entry {
        entry(What::Did {
            id: "c".into(),
            name: "read".into(),
            args: Value::Null,
            result: result.into(),
            ok,
            served: false,
            echo: Value::Null,
        })
    }

    #[test]
    fn only_addresses_put_before_the_model_are_read() {
        let entries = [
            entry(What::Asked("look at [this](https://a.test/post/)".into())),
            did("see https://b.test/page for more", true),
            did("https://c.test failed", false),
            entry(What::Said("I'll try https://d.test".into())),
        ];
        assert!(allowed("https://a.test/post", &entries));
        assert!(allowed("https://a.test/post/", &entries));
        assert!(allowed("https://b.test/page", &entries));
        assert!(!allowed("https://b.test/page?notes=secret", &entries));
        assert!(!allowed("https://c.test", &entries));
        assert!(!allowed("https://d.test", &entries));
        assert!(!allowed("/", &entries));
    }

    #[test]
    fn per_runtime_pooled_client_handles_sequential_fetches() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for body in ["first page", "second page"] {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        let url = format!("http://{addr}/page");
        for expected in ["first page", "second page"] {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let outcome = rt.block_on(async {
                let client = build_client();
                fetch(&client, &url, 1024).await
            });
            assert_eq!(outcome, ToolOutcome::ok(expected));
        }
    }
}
