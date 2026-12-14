//! Providers kept in a real vault. Needs a local server
//! (`lbdev ci start-server`), like the lb-rs integration tests.

use lb_chat::Provider;
use lb_rs::blocking::Lb;
use lb_rs::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
use lb_rs::model::wire::WireFormat;
use serde_json::json;
use test_utils::{random_name, test_config};

fn account() -> Lb {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
    let addr = listener.local_addr().unwrap();
    let stub = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp_bytes = WireFormat::CLIENT_DEFAULT
                .serialize(&Ok::<NewAccountResponse, ErrorWrapper<NewAccountError>>(
                    NewAccountResponse { last_synced: 1 },
                ))
                .unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                resp_bytes.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&resp_bytes);
            let _ = stream.flush();
        }
    });
    let lb = Lb::init(test_config()).unwrap();
    lb.create_account(&random_name(), &format!("http://{addr}"), false)
        .unwrap();
    let _ = stub.join();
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
    assert!(Provider::keyed(&lb).is_none());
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
                    .contains("needs an Anthropic API key")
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
    assert!(Provider::load(&lb).is_none());
    Provider::keep_key(&lb, " sk-one\n").unwrap();
    let made = Provider::load(&lb).unwrap();
    assert_eq!(made.api_key.as_deref(), Some("sk-one"));
    assert_eq!((made.name.as_str(), made.model.as_str()), ("anthropic", "claude-opus-5-5"));

    let file = lb.get_by_path("/.agent/providers/anthropic.json").unwrap();
    let own =
        json!({ "kind": "anthropic", "base_url": "http://own/v1", "model": "m", "api_key": "" });
    lb.write_document(file.id, own.to_string().as_bytes())
        .unwrap();
    assert!(Provider::load(&lb).unwrap().api_key.is_none());
    Provider::keep_key(&lb, "sk-two").unwrap();
    let kept = Provider::load(&lb).unwrap();
    assert_eq!(kept.api_key.as_deref(), Some("sk-two"));
    assert_eq!((kept.base_url.as_str(), kept.model.as_str()), ("http://own/v1", "m"));
}
