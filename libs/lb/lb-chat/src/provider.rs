//! Provider configuration lives in the vault as `/.agent/providers/<name>.json`,
//! encrypted and synced like any note (Anthropic), locally per device as
//! `<writeable_path>/chatgpt.json` (Sign in with ChatGPT OAuth), or directly on
//! device (Apple models).

use std::path::Path;

use lb_rs::blocking::Lb;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::chatgpt;
use crate::models::{self, ModelInfo};
use crate::wire::apple;

pub const FOLDER: &str = "/.agent/providers";
const KIND: &str = "anthropic";
const OWN: &str = "anthropic";
const BASE_URL: &str = "https://api.anthropic.com/v1";
const MODEL: &str = "claude-opus-5-5";
const PLACEHOLDER_KEY: &str = "YOUR API KEY HERE";
/// What a model is taken to hold when its listing does not say: every
/// Claude model's window is at least this.
const WINDOW: u64 = 200_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    /// The provider file's name.
    pub name: String,
    pub base_url: String,
    /// Absent where the file has none, a blank one, or the placeholder a
    /// template leaves.
    pub api_key: Option<String>,
    pub model: String,
    /// How hard the model is asked to think, and only a value `efforts`
    /// lists. Absent means the provider's own default.
    pub effort: Option<String>,
    pub listed: Option<ModelInfo>,
}

#[derive(Deserialize)]
struct ProviderFile {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    api_key: Option<String>,
}

impl Provider {
    /// Constructs a ChatGPT OAuth provider backed by credentials stored in
    /// `data_dir` (`<data_dir>/chatgpt.json`).
    pub fn for_chatgpt(
        data_dir: &Path, model: impl Into<String>, effort: Option<String>,
        listed: Option<ModelInfo>,
    ) -> Result<Provider, String> {
        let creds = chatgpt::load_credentials(data_dir)
            .ok_or_else(|| "sign in with ChatGPT to use this model".to_string())?;
        Ok(Provider {
            name: chatgpt::PROVIDER_NAME.into(),
            base_url: creds.endpoints().api_base,
            api_key: Some(chatgpt::store_locator(data_dir)),
            model: model.into(),
            effort,
            listed,
        })
    }

    /// Current local ChatGPT sign-in status for this device.
    pub fn chatgpt_status(lb: &Lb) -> chatgpt::Status {
        let cfg = lb.get_config();
        chatgpt::status(Path::new(&cfg.writeable_path))
    }

    /// Models available through the device's local ChatGPT OAuth sign-in, if signed in.
    pub fn chatgpt_models(lb: &Lb) -> Option<Vec<ModelInfo>> {
        let cfg = lb.get_config();
        let dir = Path::new(&cfg.writeable_path);
        let creds = chatgpt::load_credentials(dir)?;
        if creds.access_token.is_empty() {
            return None;
        }
        let probe = Provider {
            name: chatgpt::PROVIDER_NAME.into(),
            base_url: creds.endpoints().api_base,
            api_key: Some(chatgpt::store_locator(dir)),
            model: chatgpt::DEFAULT_MODEL.into(),
            effort: None,
            listed: None,
        };
        let listed = match models::listed(&probe) {
            Err(refused) if refused.starts_with("401") => return None,
            Err(_) if !chatgpt::is_signed_in(dir) => return None,
            Ok(list) if !list.is_empty() => list,
            _ => chatgpt::fallback_models(),
        };
        Some(listed)
    }

    /// The provider a turn runs against: the vault's Anthropic file, the
    /// device's ChatGPT sign-in, or Apple's on-device models, with the model
    /// the turn asked for and its effort where the model takes it. Asks the
    /// listing once a process; call from a plain thread.
    pub fn resolve(lb: &Lb, model: Option<&str>, effort: Option<&str>) -> Result<Provider, String> {
        let keyed = Self::load(lb).filter(|p| p.api_key.is_some());
        let data_dir = Path::new(&lb.get_config().writeable_path).to_path_buf();
        let chatgpt_signed_in = chatgpt::is_signed_in(&data_dir);
        let apples = apple::models();

        // 1. Explicit Apple model.
        if let Some(asked) = model.filter(|m| apple::is(m)) {
            let unavailable = || match apple::unavailable().iter().find(|(id, _)| id == asked) {
                Some((_, why)) => format!("{asked} can't answer: {why}"),
                None => format!("{asked} isn't on this device"),
            };
            let listed = apples
                .into_iter()
                .find(|m| m.id == asked)
                .ok_or_else(unavailable)?;
            let effort = effort.filter(|effort| listed.efforts.iter().any(|e| e == effort));
            return Ok(Provider {
                name: "apple".into(),
                base_url: String::new(),
                api_key: None,
                model: listed.id.clone(),
                effort: effort.map(str::to_string),
                listed: Some(listed),
            });
        }

        // 2. ChatGPT OAuth provider: explicit ChatGPT model, or default when
        //    Anthropic is not configured and ChatGPT is signed in.
        let chatgpt_models = if chatgpt_signed_in { Self::chatgpt_models(lb) } else { None };
        let chatgpt_available = chatgpt_models.is_some();
        let chatgpt_listed = chatgpt_models.unwrap_or_default();
        let is_chatgpt_choice = |asked: &str| {
            chatgpt::is_chatgpt_model(asked) || chatgpt_listed.iter().any(|m| m.id == asked)
        };
        let wants_chatgpt = match model {
            Some(asked) => is_chatgpt_choice(asked) || (keyed.is_none() && chatgpt_available),
            None => keyed.is_none() && chatgpt_available,
        };
        if wants_chatgpt {
            let chosen = model
                .filter(|asked| is_chatgpt_choice(asked))
                .map(str::to_string)
                .or_else(|| chatgpt_listed.first().map(|m| m.id.clone()))
                .unwrap_or_else(|| chatgpt::DEFAULT_MODEL.to_string());
            let listed = chatgpt_listed.into_iter().find(|m| m.id == chosen);
            let matched_effort = effort
                .filter(|e| {
                    listed
                        .as_ref()
                        .is_some_and(|m| m.efforts.iter().any(|x| x == e))
                })
                .map(str::to_string);
            return Self::for_chatgpt(&data_dir, chosen, matched_effort, listed);
        }

        // 3. Fallback to Apple when neither Anthropic nor ChatGPT is configured.
        if model.is_none() && keyed.is_none() {
            if let Some(listed) = apples.into_iter().next() {
                let effort = effort.filter(|effort| listed.efforts.iter().any(|e| e == effort));
                return Ok(Provider {
                    name: "apple".into(),
                    base_url: String::new(),
                    api_key: None,
                    model: listed.id.clone(),
                    effort: effort.map(str::to_string),
                    listed: Some(listed),
                });
            }
        }

        // 4. Anthropic API key in vault.
        let mut provider =
            keyed.ok_or("Lockbook's agent needs an Anthropic API key or ChatGPT sign-in")?;
        if let Some(model) = model {
            provider.model = model.to_string();
        }
        if provider.model.is_empty() {
            return Err(format!("{FOLDER}/{}.json: no model", provider.name));
        }
        let listed = models::listed(&provider).ok();
        provider.listed = listed.and_then(|all| all.into_iter().find(|m| m.id == provider.model));
        let effort = effort.filter(|effort| provider.efforts().iter().any(|e| e == effort));
        provider.effort = effort.map(str::to_string);
        Ok(provider)
    }

    pub fn offered(lb: &Lb) -> Option<Vec<ModelInfo>> {
        let offered: Vec<ModelInfo> = Self::keyed(lb)
            .into_iter()
            .flatten()
            .chain(Self::chatgpt_models(lb).into_iter().flatten())
            .chain(apple::models())
            .collect();
        (!offered.is_empty()).then_some(offered)
    }

    pub fn keyed(lb: &Lb) -> Option<Vec<ModelInfo>> {
        let provider = Self::load(lb).filter(|p| p.api_key.is_some())?;
        let listed = match models::listed(&provider) {
            Err(refused) if refused.starts_with("401") => return None,
            listed => listed.unwrap_or_default(),
        };
        let own = listed.iter().find(|m| m.id == provider.model).cloned();
        let own = own.unwrap_or(ModelInfo { id: provider.model, ..Default::default() });
        let rest = models::latest_per_family(listed);
        let rest = rest.into_iter().filter(|m| m.id != own.id);
        Some([own.clone()].into_iter().chain(rest).collect())
    }

    pub fn load(lb: &Lb) -> Option<Provider> {
        Self::files(lb)
            .into_iter()
            .find_map(|(name, bytes)| Self::parse(&name, &bytes).ok())
    }

    fn files(lb: &Lb) -> Vec<(String, Vec<u8>)> {
        let Ok(folder) = lb.get_by_path(FOLDER) else { return Vec::new() };
        let mut files = lb.get_children(&folder.id).unwrap_or_default();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let read = |file: lb_rs::model::file::File| {
            let name = file.name.strip_suffix(".json")?.to_string();
            Some((name, lb.read_document(file.id).ok()?))
        };
        files.into_iter().filter_map(read).collect()
    }

    /// The provider a file's bytes describe.
    pub fn parse(name: &str, bytes: &[u8]) -> Result<Provider, String> {
        let path = format!("{FOLDER}/{name}.json");
        let file: ProviderFile =
            serde_json::from_slice(bytes).map_err(|e| format!("{path}: {e}"))?;
        if file.kind != KIND {
            return Err(format!("{path}: unknown kind {:?}", file.kind));
        }
        if file.base_url.trim().is_empty() {
            return Err(format!("{path}: no base_url"));
        }
        let usable = |key: &String| !key.trim().is_empty() && key != PLACEHOLDER_KEY;
        Ok(Provider {
            name: name.to_string(),
            base_url: file.base_url.trim_end_matches('/').to_string(),
            api_key: file.api_key.filter(usable),
            model: file.model,
            effort: None,
            listed: None,
        })
    }

    pub fn keep_key(lb: &Lb, key: &str) -> Result<(), String> {
        let files = Self::files(lb);
        let own = files
            .iter()
            .find(|(name, bytes)| Self::parse(name, bytes).is_ok());
        let (name, mut file) = match own {
            Some((name, bytes)) => {
                let file: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
                (name.as_str(), file)
            }
            None => (OWN, json!({ "kind": KIND, "base_url": BASE_URL, "model": MODEL })),
        };
        file["api_key"] = json!(key.trim());
        let path = format!("{FOLDER}/{name}.json");
        let at = match lb.get_by_path(&path) {
            Ok(at) => at,
            Err(_) => lb.create_at_path(&path).map_err(|e| e.to_string())?,
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        lb.write_document(at.id, &bytes).map_err(|e| e.to_string())
    }

    /// The values this model's effort may take, least thinking first.
    pub fn efforts(&self) -> &[String] {
        self.listed.as_ref().map_or(&[], |m| m.efforts.as_slice())
    }

    /// Whether this model takes pictures and PDFs.
    pub fn sees(&self) -> bool {
        self.listed.as_ref().is_none_or(|m| m.sees)
    }

    pub fn fetches(&self) -> bool {
        apple::is(&self.model) || self.name == chatgpt::PROVIDER_NAME
    }

    /// The model's context window in tokens.
    pub fn window(&self) -> u64 {
        let listed = self.listed.as_ref().and_then(|m| m.window);
        listed.unwrap_or(WINDOW)
    }

    /// The most a reply may hold in tokens, where the listing said.
    pub fn output(&self) -> Option<u64> {
        self.listed.as_ref().and_then(|m| m.output)
    }

    #[cfg(test)]
    pub(crate) fn at(base_url: &str, model: &str) -> Provider {
        Provider {
            name: "mock".into(),
            base_url: base_url.into(),
            api_key: Some("k".into()),
            model: model.into(),
            effort: None,
            listed: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key field with nothing usable in it means the provider is not set
    /// up, as no key field at all does.
    #[test]
    fn a_blank_or_placeholder_key_needs_a_key() {
        let file = |key: &str| {
            format!(
                "{{\"kind\":\"anthropic\",\"base_url\":\"https://x/v1/\",\"model\":\"m\"{key}}}"
            )
        };
        let parse = |key: &str| Provider::parse("p", file(key).as_bytes()).unwrap();
        let blank = ",\"api_key\":\"\"";
        for key in ["", ",\"api_key\":\"YOUR API KEY HERE\"", blank, ",\"api_key\":\"  \""] {
            assert!(parse(key).api_key.is_none(), "{key}");
        }
        let keyed = parse(",\"api_key\":\"sk-real\"");
        assert_eq!(keyed.api_key.as_deref(), Some("sk-real"));
        assert_eq!((keyed.base_url.as_str(), keyed.model.as_str()), ("https://x/v1", "m"));
    }

    #[test]
    fn only_an_anthropic_file_is_a_provider() {
        let other = br#"{"kind":"openai","base_url":"https://x/v1","model":"m"}"#;
        assert!(Provider::parse("p", other).is_err());
        let unsaid = br#"{"base_url":"https://x/v1","model":"m"}"#;
        assert!(Provider::parse("p", unsaid).is_err());
    }

    #[test]
    fn a_model_takes_what_its_listing_said() {
        let mut provider = Provider::at("https://api.anthropic.com/v1", "m");
        assert!(provider.efforts().is_empty() && provider.sees());
        assert_eq!((provider.window(), provider.output()), (WINDOW, None));
        provider.listed = Some(ModelInfo {
            id: "m".into(),
            window: Some(1_000_000),
            output: Some(128_000),
            efforts: vec!["low".into(), "high".into()],
            sees: false,
        });
        assert_eq!(provider.efforts(), ["low", "high"]);
        assert!(!provider.sees());
        assert_eq!((provider.window(), provider.output()), (1_000_000, Some(128_000)));
    }
}
