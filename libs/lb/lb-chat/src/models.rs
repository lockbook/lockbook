//! What a provider can run: its `/models` listing, with what each model
//! holds and takes. The agent works without this (the provider file names a
//! model); it feeds the picker and sizes requests.

use std::sync::Mutex;

use serde::Deserialize;
use serde_json::Value;

use crate::provider::{Kind, Provider};
use crate::wire::{explain, unsent};

/// One entry from a provider's listing. `id` is what goes on the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    /// Context window in tokens, when the endpoint reports one.
    pub window: Option<u64>,
    /// The most a reply may hold in tokens, thinking included, when the
    /// endpoint reports it.
    pub output: Option<u64>,
    pub efforts: Vec<String>,
    pub sees: bool,
}

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

type Listed = (String, Option<String>, Vec<ModelInfo>);

/// What each `(base_url, key)` asked about listed.
static LISTED: Mutex<Vec<Listed>> = Mutex::new(Vec::new());

/// Every model the provider lists, newest first. Asks the listing once a
/// process; call from a plain thread.
pub fn listed(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    let asked = |(url, key, _): &&Listed| *url == provider.base_url && *key == provider.api_key;
    if let Some((_, _, models)) = LISTED.lock().unwrap().iter().find(asked) {
        return Ok(models.clone());
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let models = rt.block_on(list(provider))?;
    let listed = (provider.base_url.clone(), provider.api_key.clone(), models.clone());
    LISTED.lock().unwrap().push(listed);
    Ok(models)
}

fn client() -> Result<reqwest::Client, String> {
    lb_rs::io::network::client_builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

async fn list(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    match provider.kind {
        Some(Kind::OpenAi) => list_openai(provider).await,
        _ => list_anthropic(provider).await,
    }
}

async fn list_openai(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    #[derive(Deserialize)]
    struct Listing {
        #[serde(default)]
        data: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        #[serde(default)]
        created: i64,
        shutdown_date: Option<String>,
    }

    let resp = client()?
        .get(format!("{}/models", provider.base_url))
        .bearer_auth(provider.api_key.as_deref().unwrap_or_default())
        .send()
        .await
        .map_err(unsent)?;
    if !resp.status().is_success() {
        return Err(explain(resp.status(), &resp.text().await.unwrap_or_default()));
    }
    let mut listing: Listing = resp.json().await.map_err(|e| e.to_string())?;
    listing.data.retain(|m| m.shutdown_date.is_none());
    listing.data.sort_by_key(|m| std::cmp::Reverse(m.created));
    Ok(listing.data.iter().map(|m| gpt(&m.id)).collect())
}

fn generation(id: &str) -> Option<((u32, u32), &str)> {
    let named = id.strip_prefix("gpt-")?;
    let (version, variant) = named.split_once('-').unwrap_or((named, ""));
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some(((major.parse().ok()?, minor.parse().ok()?), variant))
}

fn gpt(id: &str) -> ModelInfo {
    let bare = ModelInfo { id: id.to_string(), sees: true, ..Default::default() };
    let Some((version, variant)) = generation(id).filter(|(version, _)| *version >= (5, 0)) else {
        return bare;
    };
    let efforts = match version {
        (5, 0..=1) => &EFFORTS[..3],
        (5, 2..=5) => &EFFORTS[..4],
        _ => &EFFORTS[..],
    };
    let small = version < (5, 4) || variant.starts_with("mini") || variant.starts_with("nano");
    ModelInfo {
        window: Some(if small { 272_000 } else { 922_000 }),
        efforts: efforts.iter().map(|effort| effort.to_string()).collect(),
        ..bare
    }
}

fn converses(id: &str) -> bool {
    let snapshot = |part: &str| part.len() == 4 && part.bytes().all(|b| b.is_ascii_digit());
    let other = |part: &str| ["chat", "pro", "search"].contains(&part) || snapshot(part);
    generation(id)
        .is_some_and(|(version, variant)| version >= (5, 0) && !variant.split('-').any(other))
}

pub fn info(provider: &Provider) -> Option<ModelInfo> {
    match provider.kind {
        Some(Kind::OpenAi) => Some(gpt(&provider.model)),
        _ => listed(provider)
            .ok()?
            .into_iter()
            .find(|m| m.id == provider.model),
    }
}

pub fn current(provider: &Provider) -> Vec<ModelInfo> {
    let mut models = listed(provider).unwrap_or_default();
    if provider.kind == Some(Kind::OpenAi) {
        models.retain(|m| converses(&m.id));
    }
    latest_per_family(models)
}

/// `GET /models` on Anthropic's own API, which sorts newest first and names
/// every model.
async fn list_anthropic(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    #[derive(Deserialize)]
    struct Listing {
        #[serde(default)]
        data: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        max_input_tokens: Option<u64>,
        max_tokens: Option<u64>,
        #[serde(default)]
        capabilities: Value,
    }

    let resp = client()?
        .get(format!("{}/models", provider.base_url.trim_end_matches('/')))
        .query(&[("limit", "100")])
        .header("x-api-key", provider.api_key.clone().unwrap_or_default())
        .header("anthropic-version", "2023-06-01")
        .send()
        .await
        .map_err(unsent)?;
    if !resp.status().is_success() {
        return Err(explain(resp.status(), &resp.text().await.unwrap_or_default()));
    }
    let listing: Listing = resp.json().await.map_err(|e| e.to_string())?;
    let info = |m: Entry| {
        let can = |path: &[&str]| {
            let at = path.iter().fold(&m.capabilities, |at, key| &at[*key]);
            at["supported"] == true
        };
        let paced = EFFORTS.iter().filter(|effort| can(&["effort", effort]));
        let mut efforts: Vec<String> = paced.map(|effort| effort.to_string()).collect();
        if efforts.is_empty() && can(&["thinking", "types", "enabled"]) {
            efforts.push("on".into());
        }
        ModelInfo {
            sees: m.capabilities.is_null() || can(&["image_input"]),
            id: m.id,
            window: m.max_input_tokens,
            output: m.max_tokens,
            efforts,
        }
    };
    Ok(listing.data.into_iter().map(info).collect())
}

/// One row per family from a newest-first listing: the first id seen for
/// each set of non-numeric tokens is the family's latest.
pub fn latest_per_family(models: Vec<ModelInfo>) -> Vec<ModelInfo> {
    let mut seen = std::collections::HashSet::new();
    models
        .into_iter()
        .filter(|m| {
            let family: Vec<&str> =
                m.id.split('-')
                    .filter(|t| t.chars().any(|c| c.is_alphabetic()))
                    .collect();
            seen.insert(family.join("-"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bare(id: &str) -> ModelInfo {
        ModelInfo { id: id.to_string(), sees: true, ..Default::default() }
    }

    fn answer(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// Nothing listening at the address: the error names the address, not
    /// reqwest's "error sending request".
    #[test]
    fn a_server_that_is_not_there_says_so() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let provider = Provider::at(&format!("http://127.0.0.1:{port}/v1"), "m");
        assert_eq!(listed(&provider).unwrap_err(), format!("can't reach 127.0.0.1:{port}"));
    }

    #[test]
    fn a_refused_listing_says_why() {
        let refused = answer("401 Unauthorized", "{\"error\":{\"message\":\"Invalid API Key\"}}");
        let provider = Provider::at(&crate::mock::serve_once(&refused), "m");
        assert_eq!(listed(&provider).unwrap_err(), "401 Unauthorized: Invalid API Key");
    }

    /// The listing, asked once: the mock answers one connection.
    #[test]
    fn a_listing_says_what_each_model_takes_and_is_asked_for_once() {
        let can = |yes: bool| format!("{{\"supported\":{yes}}}");
        let paced = format!(
            "{{\"image_input\":{0},\"thinking\":{{\"supported\":true,\"types\":{{\"enabled\":{1},\"adaptive\":{0}}}}},\
             \"effort\":{{\"supported\":true,\"low\":{0},\"medium\":{0},\"high\":{0},\"xhigh\":{1},\"max\":{0}}}}}",
            can(true),
            can(false)
        );
        let budgeted = format!(
            "{{\"image_input\":{1},\"thinking\":{{\"supported\":true,\"types\":{{\"enabled\":{0},\"adaptive\":{1}}}}},\
             \"effort\":{{\"supported\":false,\"low\":{1},\"max\":{1}}}}}",
            can(true),
            can(false)
        );
        let body = format!(
            "{{\"data\":[\
             {{\"id\":\"claude-opus-4-6\",\"display_name\":\"Claude Opus 4.6\",\"max_input_tokens\":1000000,\"max_tokens\":128000,\"capabilities\":{paced}}},\
             {{\"id\":\"claude-haiku-4-5\",\"capabilities\":{budgeted}}},\
             {{\"id\":\"unsaid\"}}]}}"
        );
        let provider = Provider::at(&crate::mock::serve_once(&answer("200 OK", &body)), "m");
        let models = listed(&provider).unwrap();
        assert_eq!(listed(&provider).unwrap(), models);

        let opus = &models[0];
        assert_eq!((opus.id.as_str(), opus.sees), ("claude-opus-4-6", true));
        assert_eq!((opus.window, opus.output), (Some(1_000_000), Some(128_000)));
        assert_eq!(opus.efforts, ["low", "medium", "high", "max"]);
        let haiku = &models[1];
        assert_eq!((haiku.id.as_str(), haiku.sees), ("claude-haiku-4-5", false));
        assert_eq!(haiku.efforts, ["on"]);
        assert!(models[2].efforts.is_empty() && models[2].sees);
    }

    #[test]
    fn openais_listing_is_pruned_to_current_models_that_converse() {
        let ids = [
            ("gpt-6.2-astra", 5),
            ("gpt-6.3-astra", 9),
            ("gpt-5.4-mini", 2),
            ("gpt-5.5-2026-04-23", 4),
            ("gpt-5.5", 3),
            ("gpt-5.5-pro", 8),
            ("gpt-4o", 1),
            ("gpt-image-2", 8),
            ("gpt-realtime-2.1", 8),
            ("text-embedding-3-large", 8),
        ];
        let mut data: Vec<Value> = ids
            .iter()
            .map(|(id, created)| serde_json::json!({ "id": id, "created": created }))
            .collect();
        data.push(serde_json::json!({ "id": "gpt-5.4-nano", "created": 9, "shutdown_date": "2027-01-01" }));
        let body = serde_json::json!({ "data": data }).to_string();
        let url = crate::mock::serve_once(&answer("200 OK", &body));
        let provider = Provider { kind: Some(Kind::OpenAi), ..Provider::at(&url, "gpt-6.3-astra") };
        let models = current(&provider);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6.3-astra", "gpt-5.5", "gpt-5.4-mini"]);
        assert_eq!((models[0].window, models[0].efforts.len()), (Some(922_000), 5));
        assert_eq!((models[2].window, models[2].efforts.len()), (Some(272_000), 4));
        assert!(gpt("gpt-4o").efforts.is_empty());
    }

    #[test]
    fn a_newest_first_listing_keeps_the_first_of_each_family() {
        let models = ["claude-opus-5-5-20260401", "claude-opus-5-20251001", "claude-sonnet-4-5"]
            .into_iter()
            .map(bare)
            .collect();
        let ids: Vec<String> = latest_per_family(models)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["claude-opus-5-5-20260401", "claude-sonnet-4-5"]);
    }
}
