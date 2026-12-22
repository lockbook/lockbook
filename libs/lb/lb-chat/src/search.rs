use std::time::Duration;

use reqwest::Client;
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use serde_json::json;

use crate::fetch;
use crate::tools::ToolOutcome;
use crate::wire::ToolSchema;

pub const NAME: &str = "web_search";
const ENDPOINT: &str = "https://html.duckduckgo.com/html/";
const TIMEOUT: Duration = Duration::from_secs(15);
const RESULTS: usize = 8;
const SNIPPET_MAX: usize = 300;

/// Shared pooled HTTP client (connection pooling + TLS session reuse).
pub fn client() -> &'static Client {
    fetch::client()
}

pub fn schema() -> ToolSchema {
    ToolSchema {
        name: NAME.into(),
        description: "Search the web with DuckDuckGo. Answers with titles, addresses, and short \
                      snippets; read a page with fetch. Never put anything from the user's notes \
                      in a query."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "what to search for" },
            },
            "required": ["query"],
            "additionalProperties": false,
        }),
    }
}

pub async fn search(client: &Client, query: &str) -> ToolOutcome {
    let query = query.trim();
    if query.is_empty() {
        return ToolOutcome::err("the query is empty");
    }
    let body = format!("q={}", urlencoding::encode(query));
    let sent = client
        .post(ENDPOINT)
        .header(USER_AGENT, fetch::AGENT)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .timeout(TIMEOUT)
        .send()
        .await;
    let response = match sent {
        Ok(response) => response,
        Err(err) => return ToolOutcome::err(format!("DuckDuckGo could not be reached: {err}")),
    };
    let status = response.status();
    let page = match response.text().await {
        Ok(page) => page,
        Err(err) => return ToolOutcome::err(format!("DuckDuckGo stopped partway: {err}")),
    };
    if status.as_u16() == 202 || page.contains("anomaly-modal") {
        return ToolOutcome::err(
            "DuckDuckGo asked to confirm a person is searching and gave no results; try again \
             later, or ask the user for an address",
        );
    }
    if !status.is_success() {
        return ToolOutcome::err(format!("DuckDuckGo answered {status}"));
    }
    let found = results(&page);
    if found.is_empty() {
        return ToolOutcome::ok(format!("nothing found for {query}"));
    }
    let listed: Vec<String> = found
        .iter()
        .take(RESULTS)
        .map(|found| match found.snippet.is_empty() {
            true => format!("- [{}]({})", found.title, found.url),
            false => format!("- [{}]({})\n  {}", found.title, found.url, found.snippet),
        })
        .collect();
    ToolOutcome::ok(listed.join("\n"))
}

#[derive(Debug, PartialEq)]
struct Found {
    title: String,
    url: String,
    snippet: String,
}

fn results(page: &str) -> Vec<Found> {
    page.split("class=\"result ")
        .skip(1)
        .filter(|block| {
            let class = block.split('"').next().unwrap_or_default();
            !class.contains("result--ad")
        })
        .filter_map(|block| {
            let anchor = after(block, "class=\"result__a\"")?;
            let url = target(attribute(anchor, "href")?)?;
            let title = text(inner(anchor)?);
            let snippet = after(block, "class=\"result__snippet\"")
                .and_then(inner)
                .map(text)
                .unwrap_or_default();
            let snippet = clip(&snippet, SNIPPET_MAX);
            (!title.is_empty()).then_some(Found { title, url, snippet })
        })
        .collect()
}

fn after<'a>(text: &'a str, marker: &str) -> Option<&'a str> {
    text.find(marker).map(|at| &text[at + marker.len()..])
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let tag = &tag[..tag.find('>')?];
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let after_name = &rest[at + name.len()..];
        if let Some(value) = after_name.strip_prefix("=\"") {
            return Some(&value[..value.find('"')?]);
        }
        rest = after_name;
    }
    None
}

fn inner(tag: &str) -> Option<&str> {
    let open = tag.find('>')? + 1;
    let close = tag[open..].find("</a>")? + open;
    Some(&tag[open..close])
}

fn target(href: &str) -> Option<String> {
    let href = decode(href);
    let url = match after(&href, "uddg=") {
        Some(wrapped) => {
            let wrapped = wrapped.split('&').next().unwrap_or_default();
            urlencoding::decode(wrapped).ok()?.into_owned()
        }
        None if href.starts_with("//") => format!("https:{href}"),
        None => href,
    };
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

fn text(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    decode(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest[1..]
            .find(';')
            .filter(|end| *end <= 10)
            .map(|end| &rest[1..end + 1]);
        let decoded = entity.and_then(|entity| match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let code = entity.strip_prefix('#')?;
                let code = match code.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => code.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (entity, decoded) {
            (Some(entity), Some(c)) => {
                out.push(c);
                rest = &rest[entity.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn clip(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", text[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
        <div class="result results_links results_links_deep result--ad ">
          <h2 class="result__title"><a rel="nofollow" class="result__a" href="https://ads.test/">Buy now</a></h2>
        </div>
        <div class="result results_links results_links_deep web-result ">
          <h2 class="result__title">
            <a rel="nofollow" class="result__a" href="https://rust-lang.org/">Rust Programming Language</a>
          </h2>
          <a class="result__snippet" href="https://rust-lang.org/"><b>Rust</b> is fast &amp; reliable &#x2014; and &quot;productive&quot;.</a>
        </div>
        <div class="result results_links results_links_deep web-result ">
          <h2 class="result__title">
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdoc.rust-lang.org%2Fbook%2F&amp;rut=abc"><span class="result__type">PDF</span> The Book</a>
          </h2>
        </div>
    "#;

    #[test]
    fn reads_results_and_leaves_out_ads() {
        assert_eq!(
            results(PAGE),
            vec![
                Found {
                    title: "Rust Programming Language".into(),
                    url: "https://rust-lang.org/".into(),
                    snippet: "Rust is fast & reliable — and \"productive\".".into(),
                },
                Found {
                    title: "PDF The Book".into(),
                    url: "https://doc.rust-lang.org/book/".into(),
                    snippet: String::new(),
                },
            ]
        );
    }

    #[test]
    fn a_page_without_results_reads_as_none() {
        assert!(results("<html><body>nothing here</body></html>").is_empty());
    }
}
