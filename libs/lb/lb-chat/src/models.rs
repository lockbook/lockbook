//! What a provider can run: its `/models` listing, with what each model
//! holds and takes. The agent works without this (the provider file names a
//! model); it feeds the picker and sizes requests.

use std::sync::Mutex;

use serde::Deserialize;
use serde_json::Value;

use crate::chatgpt;
use crate::provider::Provider;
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

/// Drops cached model listings for a specific key/locator (e.g. on ChatGPT sign-in/out).
pub fn clear_cache_for_key(key: &str) {
    LISTED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|(_, cached_key, _)| cached_key.as_deref() != Some(key));
}

/// Drops cached model listings for a specific base URL.
pub fn clear_cache_for_url(base_url: &str) {
    LISTED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|(url, _, _)| url != base_url);
}

/// Every model the provider lists, newest first. Asks the listing once a
/// process; call from a plain thread.
pub fn listed(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    let asked = |(url, key, _): &&Listed| *url == provider.base_url && *key == provider.api_key;
    if let Some((_, _, models)) = LISTED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .find(asked)
    {
        return Ok(models.clone());
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let models = if provider.name == chatgpt::PROVIDER_NAME {
        rt.block_on(list_chatgpt(provider))?
    } else {
        rt.block_on(list(provider))?
    };
    let listed = (provider.base_url.clone(), provider.api_key.clone(), models.clone());
    LISTED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(listed);
    Ok(models)
}

async fn list_chatgpt(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
    let client = client()?;
    if let Some(dir) = provider
        .api_key
        .as_deref()
        .and_then(chatgpt::parse_store_locator)
    {
        return chatgpt::list_models(&client, &dir, None).await;
    }
    let token = provider
        .api_key
        .as_deref()
        .ok_or_else(|| "sign in with ChatGPT to list models".to_string())?;
    let resp = client
        .get(format!("{}/models", provider.base_url.trim_end_matches('/')))
        .bearer_auth(token)
        .send()
        .await
        .map_err(unsent)?;
    if !resp.status().is_success() {
        return Err(explain(resp.status(), &resp.text().await.unwrap_or_default()));
    }
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(chatgpt::parse_models_response(&body))
}

fn client() -> Result<reqwest::Client, String> {
    lb_rs::io::network::client_builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

/// `GET /models` on Anthropic's own API, which sorts newest first and names
/// every model.
async fn list(provider: &Provider) -> Result<Vec<ModelInfo>, String> {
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
