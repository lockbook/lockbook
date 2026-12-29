//! Provider configuration lives in the vault as `/.agent/providers/<name>.json`,
//! encrypted and synced like any note. Anthropic and OpenAI are kept there;
//! Apple's models need no file, only a device that has them.

use lb_rs::blocking::Lb;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::models::{self, ModelInfo};
use crate::wire::{apple, openai};

pub const FOLDER: &str = "/.agent/providers";
const NO_KEY: &str = "Lockbook's agent needs an Anthropic or OpenAI API key";
const PLACEHOLDER_KEY: &str = "YOUR API KEY HERE";
/// What a model is taken to hold when its listing does not say: every
/// Claude model's window is at least this.
const WINDOW: u64 = 200_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Anthropic,
    OpenAi,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Anthropic, Kind::OpenAi];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Anthropic => "Anthropic",
            Kind::OpenAi => "OpenAI",
        }
    }

    pub fn of_key(key: &str) -> Kind {
        if key.trim().starts_with("sk-ant-") { Kind::Anthropic } else { Kind::OpenAi }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Anthropic => "anthropic",
            Kind::OpenAi => "openai",
        }
    }

    fn base_url(self) -> &'static str {
        match self {
            Kind::Anthropic => "https://api.anthropic.com/v1",
            Kind::OpenAi => "https://api.openai.com/v1",
        }
    }

    fn model(self) -> &'static str {
        match self {
            Kind::Anthropic => "claude-opus-5-5",
            Kind::OpenAi => "gpt-6.3-astra",
        }
    }

    fn making(model: &str) -> Option<Kind> {
        match model.split('-').next() {
            Some("claude") => Some(Kind::Anthropic),
            Some("gpt") => Some(Kind::OpenAi),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub kind: Option<Kind>,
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
    /// The provider a turn runs against: the vault's, with the model the
    /// turn asked for in place of the file's own, and its effort where the
    /// model takes it. Asks the listing once a process; call from a plain
    /// thread.
    pub fn resolve(lb: &Lb, model: Option<&str>, effort: Option<&str>) -> Result<Provider, String> {
        let keyed: Vec<Provider> = Kind::ALL
            .into_iter()
            .filter_map(|kind| Self::load(lb, kind))
            .filter(|p| p.api_key.is_some())
            .collect();
        let apples = apple::models();
        let asked = model.filter(|model| apple::is(model));
        let apple = match (asked, keyed.is_empty()) {
            (Some(asked), _) => {
                let unavailable = || match apple::unavailable().iter().find(|(id, _)| id == asked) {
                    Some((_, why)) => format!("{asked} can't answer: {why}"),
                    None => format!("{asked} isn't on this device"),
                };
                Some(
                    apples
                        .into_iter()
                        .find(|m| m.id == asked)
                        .ok_or_else(unavailable)?,
                )
            }
            (None, true) => apples.into_iter().next(),
            (None, false) => None,
        };
        if let Some(listed) = apple {
            let effort = effort.filter(|effort| listed.efforts.iter().any(|e| e == effort));
            return Ok(Provider {
                kind: None,
                name: "apple".into(),
                base_url: String::new(),
                api_key: None,
                model: listed.id.clone(),
                effort: effort.map(str::to_string),
                listed: Some(listed),
            });
        }
        let mut provider = Self::serving(&keyed, model)?;
        if let Some(model) = model {
            provider.model = model.to_string();
        }
        if provider.model.is_empty() {
            return Err(format!("{FOLDER}/{}.json: no model", provider.name));
        }
        provider.listed = models::info(&provider);
        let effort = effort.filter(|effort| provider.efforts().iter().any(|e| e == effort));
        provider.effort = effort.map(str::to_string);
        Ok(provider)
    }

    fn serving(keyed: &[Provider], model: Option<&str>) -> Result<Provider, String> {
        let Some(model) = model else {
            let usable = keyed.iter().find(|p| !p.rejected());
            return usable.or(keyed.first()).cloned().ok_or(NO_KEY.into());
        };
        let maker = Kind::making(model);
        let makes = |p: &&Provider| maker.is_some() && p.kind == maker;
        let offers = |p: &&Provider| {
            let listed = || models::listed(p).unwrap_or_default();
            p.model == model || listed().iter().any(|m| m.id == model)
        };
        let found = keyed
            .iter()
            .find(makes)
            .or_else(|| keyed.iter().find(offers));
        match (found, maker) {
            (Some(provider), _) => Ok(provider.clone()),
            (None, Some(kind)) => Err(format!("{model} needs an {} API key", kind.title())),
            (None, None) => keyed.first().cloned().ok_or(NO_KEY.into()),
        }
    }

    fn rejected(&self) -> bool {
        matches!(models::listed(self), Err(refused)
            if refused.starts_with("401") && !refused.contains("Missing scopes"))
    }

    pub fn offered(lb: &Lb) -> Option<Vec<ModelInfo>> {
        let offered: Vec<ModelInfo> = Kind::ALL
            .into_iter()
            .filter_map(|kind| Self::keyed(lb, kind))
            .flatten()
            .chain(apple::models())
            .collect();
        (!offered.is_empty()).then_some(offered)
    }

    pub fn keyed(lb: &Lb, kind: Kind) -> Option<Vec<ModelInfo>> {
        let provider = Self::load(lb, kind).filter(|p| p.api_key.is_some() && !p.rejected())?;
        let own = models::info(&provider);
        let own = own.unwrap_or(ModelInfo { id: provider.model.clone(), ..Default::default() });
        let rest = models::current(&provider);
        let rest = rest.into_iter().filter(|m| m.id != own.id);
        Some([own.clone()].into_iter().chain(rest).collect())
    }

    pub fn load(lb: &Lb, kind: Kind) -> Option<Provider> {
        Self::files(lb)
            .into_iter()
            .filter_map(|(name, bytes)| Self::parse(&name, &bytes).ok())
            .find(|provider| provider.kind == Some(kind))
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
        let named = Kind::ALL.into_iter().find(|kind| kind.name() == file.kind);
        let unsaid = file.kind.is_empty() && openai::own(&file.base_url);
        let kind = named.or(unsaid.then_some(Kind::OpenAi));
        if kind.is_none() {
            return Err(format!("{path}: unknown kind {:?}", file.kind));
        }
        if file.base_url.trim().is_empty() {
            return Err(format!("{path}: no base_url"));
        }
        let usable = |key: &String| !key.trim().is_empty() && key != PLACEHOLDER_KEY;
        Ok(Provider {
            kind,
            name: name.to_string(),
            base_url: file.base_url.trim_end_matches('/').to_string(),
            api_key: file.api_key.filter(usable),
            model: file.model,
            effort: None,
            listed: None,
        })
    }

    pub fn keep_key(lb: &Lb, kind: Kind, key: &str) -> Result<(), String> {
        let files = Self::files(lb);
        let own = files
            .iter()
            .find(|(name, bytes)| Self::parse(name, bytes).is_ok_and(|p| p.kind == Some(kind)));
        let (name, mut file) = match own {
            Some((name, bytes)) => {
                let file: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
                (name.as_str(), file)
            }
            None => {
                let (name, base_url) = (kind.name(), kind.base_url());
                (name, json!({ "kind": name, "base_url": base_url, "model": kind.model() }))
            }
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
            kind: Some(Kind::Anthropic),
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
    fn a_file_is_the_kind_it_names_or_openai_at_its_own_address() {
        let kind = |file: &str| {
            Provider::parse("p", file.as_bytes())
                .ok()
                .and_then(|p| p.kind)
        };
        let openai = r#"{"kind":"openai","base_url":"https://x/v1","model":"m"}"#;
        assert_eq!(kind(openai), Some(Kind::OpenAi));
        let unsaid = r#"{"base_url":"https://api.openai.com/v1","model":"m"}"#;
        assert_eq!(kind(unsaid), Some(Kind::OpenAi));
        assert_eq!(kind(r#"{"base_url":"https://api.groq.com/openai/v1","model":"m"}"#), None);
        assert_eq!(kind(r#"{"kind":"other","base_url":"https://x/v1","model":"m"}"#), None);
    }

    #[test]
    fn a_model_goes_to_the_provider_that_makes_it() {
        let claude = Provider::at("http://127.0.0.1:1", "claude-a");
        let gpt = Provider { kind: Some(Kind::OpenAi), ..Provider::at("http://127.0.0.1:1", "x") };
        let both = [claude.clone(), gpt.clone()];
        let serving = |keyed: &[Provider], model| Provider::serving(keyed, model).map(|p| p.kind);
        assert_eq!(serving(&both, Some("gpt-6-luna")), Ok(Some(Kind::OpenAi)));
        assert_eq!(serving(&both, Some("claude-b")), Ok(Some(Kind::Anthropic)));
        assert_eq!(serving(&both, Some("x")), Ok(Some(Kind::OpenAi)));
        assert_eq!(serving(&both, None), Ok(Some(Kind::Anthropic)));
        let missing = serving(&[claude], Some("gpt-6-luna")).unwrap_err();
        assert_eq!(missing, "gpt-6-luna needs an OpenAI API key");
        assert!(serving(&[], None).is_err());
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
