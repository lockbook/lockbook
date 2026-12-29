//! Providers kept in a real vault. Needs a local server
//! (`lbdev ci start-server`), like the lb-rs integration tests.

use lb_chat::{Kind, Provider};
use lb_rs::blocking::Lb;
use serde_json::json;
use test_utils::{random_name, test_config, url};

fn account() -> Lb {
    let lb = Lb::init(test_config()).unwrap();
    lb.create_account(&random_name(), &url(), false).unwrap();
    lb
}

fn write(lb: &Lb, path: &str, text: &str) {
    let file = lb.create_at_path(path).unwrap();
    lb.write_document(file.id, text.as_bytes()).unwrap();
}

/// Answers every connection with `response`.
fn serve(response: &'static str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for sock in listener.incoming().flatten() {
            let mut sock = sock;
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match sock.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let _ = sock.write_all(response.as_bytes());
        }
    });
    format!("http://{addr}")
}

/// A turn runs against the vault's provider, with the model it asked for
/// and an effort only where the listing shows that model takes it.
#[test]
fn a_turn_resolves_its_model_and_effort() {
    const LISTING: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n\
        {\"data\":[{\"id\":\"new-2\"},{\"id\":\"new-1\"},\
        {\"id\":\"m\",\"capabilities\":{\"effort\":{\"low\":{\"supported\":true},\"high\":{\"supported\":true}}}}]}";
    let lb = account();
    assert!(Provider::keyed(&lb, Kind::Anthropic).is_none());
    let apples = lb_chat::apple::models();
    match apples.first() {
        Some(apple) => {
            assert_eq!(Provider::resolve(&lb, None, None).unwrap().model, apple.id);
            assert_eq!(Provider::offered(&lb).unwrap().len(), apples.len());
        }
        None => {
            assert!(
                Provider::resolve(&lb, None, None)
                    .unwrap_err()
                    .contains("needs an Anthropic or OpenAI API key")
            );
            assert!(Provider::offered(&lb).is_none());
        }
    }
    let file =
        json!({ "kind": "anthropic", "base_url": serve(LISTING), "model": "m", "api_key": "k" });
    write(&lb, "/.agent/providers/anthropic.json", &file.to_string());
    let resolve = |model, effort| Provider::resolve(&lb, model, effort).unwrap();

    assert_eq!(resolve(None, Some("high")).effort.as_deref(), Some("high"));
    assert_eq!(resolve(None, Some("enormous")).effort, None);
    assert_eq!(resolve(None, None).effort, None);
    // A model nothing is known of.
    let other = resolve(Some("other"), Some("high"));
    assert_eq!((other.model.as_str(), other.effort), ("other", None));

    let offered = Provider::offered(&lb).unwrap();
    let ids: Vec<&str> = offered.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids[..2], ["m", "new-2"]);
    assert_eq!(ids.len(), 2 + apples.len());
    assert_eq!(offered[0].efforts, ["low", "high"]);
}

/// A key is kept in the vault's provider file, which is made when there is
/// none and otherwise left as it was around the key.
#[test]
fn a_key_is_kept_in_the_vault() {
    let lb = account();
    assert!(Provider::load(&lb, Kind::Anthropic).is_none());
    Provider::keep_key(&lb, Kind::Anthropic, " sk-one\n").unwrap();
    let made = Provider::load(&lb, Kind::Anthropic).unwrap();
    assert_eq!(made.api_key.as_deref(), Some("sk-one"));
    assert_eq!((made.name.as_str(), made.model.as_str()), ("anthropic", "claude-opus-5-5"));

    let file = lb.get_by_path("/.agent/providers/anthropic.json").unwrap();
    let own =
        json!({ "kind": "anthropic", "base_url": "http://own/v1", "model": "m", "api_key": "" });
    lb.write_document(file.id, own.to_string().as_bytes())
        .unwrap();
    assert!(
        Provider::load(&lb, Kind::Anthropic)
            .unwrap()
            .api_key
            .is_none()
    );
    Provider::keep_key(&lb, Kind::Anthropic, "sk-two").unwrap();
    let kept = Provider::load(&lb, Kind::Anthropic).unwrap();
    assert_eq!(kept.api_key.as_deref(), Some("sk-two"));
    assert_eq!((kept.base_url.as_str(), kept.model.as_str()), ("http://own/v1", "m"));
}

#[test]
fn each_providers_key_is_kept_apart() {
    let lb = account();
    Provider::keep_key(&lb, Kind::Anthropic, "sk-ant-one").unwrap();
    let old = json!({ "base_url": "https://api.openai.com/v1", "model": "gpt-5.5", "api_key": "YOUR API KEY HERE" });
    write(&lb, "/.agent/providers/openai.json", &old.to_string());
    let groq =
        json!({ "base_url": "https://api.groq.com/openai/v1", "model": "g", "api_key": "gsk" });
    write(&lb, "/.agent/providers/groq.json", &groq.to_string());
    Provider::keep_key(&lb, Kind::OpenAi, "sk-two").unwrap();
    let key = |kind| Provider::load(&lb, kind).unwrap().api_key.unwrap();
    assert_eq!((key(Kind::Anthropic), key(Kind::OpenAi)), ("sk-ant-one".into(), "sk-two".into()));
    let openai = Provider::load(&lb, Kind::OpenAi).unwrap();
    assert_eq!((openai.name.as_str(), openai.model.as_str()), ("openai", "gpt-5.5"));
    let groq = lb.get_by_path("/.agent/providers/groq.json").unwrap();
    let groq = String::from_utf8(lb.read_document(groq.id).unwrap()).unwrap();
    assert!(groq.contains("gsk") && !groq.contains("sk-two"));
}
