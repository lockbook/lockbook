//! The librarian against a real vault.

use lb_chat::{Call, Provider, ToolOutcome, Tools, VaultTools};
use lb_rs::blocking::Lb;
use lb_rs::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
use lb_rs::model::thread::{Body, Buffer, Line};
use lb_rs::model::wire::WireFormat;
use serde_json::{Value, json};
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

fn call(tools: &mut VaultTools, name: &str, args: Value) -> ToolOutcome {
    tools.call(&Call { id: "c".into(), name: name.into(), args, echo: None })
}

fn done(outcome: ToolOutcome) -> (String, bool) {
    match outcome {
        ToolOutcome::Done { text, ok } => (text, ok),
        ToolOutcome::Abort { text } => panic!("unexpected abort: {text}"),
    }
}

#[test]
fn librarian_over_a_small_vault() {
    let lb = account();
    write(&lb, "/home/todo.md", "# Todo\n\n- milk\n");
    write(&lb, "/home/notes/plan.md", "# Plan\n\nship chat\n\n## Later\n\nvoice\n");
    write(&lb, "/home/team/public.md", "hello team");
    write(&lb, "/home/team/secret/keys.md", "k");
    write(&lb, "/home/team/.agentignore", "secret/\n");
    write(&lb, "/elsewhere/x.md", "x marks");

    let own = lb.create_at_path("/home/talk.thread").unwrap();
    let mut tools = VaultTools::new(lb.clone(), own.id);
    tools.prepare("/home/", Vec::new());

    assert_eq!(done(call(&mut tools, "list", json!({}))).0, "notes/\nteam/\ntodo.md");
    assert_eq!(done(call(&mut tools, "list", json!({"path": "/home/team/"}))).0, "public.md");

    let (section, ok) =
        done(call(&mut tools, "read", json!({"path": "/home/notes/plan.md", "section": "later"})));
    assert!(ok && section == "## Later\n\nvoice", "{section}");

    let (hits, _) = done(call(&mut tools, "search", json!({"query": "ship chat"})));
    assert!(hits.contains("/home/notes/plan.md") && hits.contains("ship chat"), "{hits}");
    let (hits, _) = done(call(&mut tools, "search", json!({"query": "k", "folder": "/home/team"})));
    assert!(!hits.contains("secret"), "{hits}");

    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/team/secret/keys.md"})));
    assert!(!ok && text.contains("does not exist"), "{text}");
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/elsewhere/x.md"})));
    assert!(!ok && text.contains("outside"), "{text}");

    assert!(matches!(
        call(&mut tools, "create", json!({"path": "/home/team/secret/new.md"})),
        ToolOutcome::Abort { .. }
    ));
    assert!(matches!(
        call(
            &mut tools,
            "move",
            json!({"path": "/home/todo.md", "to": "/home/team/secret/todo.md"})
        ),
        ToolOutcome::Abort { .. }
    ));

    let (text, ok) = done(call(
        &mut tools,
        "edit",
        json!({"path": "/home/todo.md", "old": "- milk", "new": "- milk\n- eggs"}),
    ));
    assert!(ok, "{text}");
    let (text, _) = done(call(&mut tools, "read", json!({"path": "/home/todo.md"})));
    assert!(text.contains("- eggs"));
    let (text, ok) =
        done(call(&mut tools, "edit", json!({"path": "/home/todo.md", "old": "nope", "new": ""})));
    assert!(!ok && text.contains("not found"), "{text}");

    let (_, ok) =
        done(call(&mut tools, "create", json!({"path": "/home/new.md", "text": "fresh"})));
    assert!(ok);
    let (_, ok) = done(call(
        &mut tools,
        "move",
        json!({"path": "/home/new.md", "to": "/home/notes/renamed.md"}),
    ));
    assert!(ok);
    assert_eq!(
        done(call(&mut tools, "list", json!({"path": "/home/notes"}))).0,
        "plan.md\nrenamed.md"
    );

    // A delete goes through at once: the folder is the only limit.
    let (text, ok) = done(call(&mut tools, "delete", json!({"path": "/home/notes/renamed.md"})));
    assert!(ok, "{text}");
    assert_eq!(done(call(&mut tools, "list", json!({"path": "/home/notes"}))).0, "plan.md");

    for folder in ["/home/team", "/home/"] {
        let (text, ok) = done(call(&mut tools, "delete", json!({"path": folder})));
        assert!(!ok && text.contains("is not empty"), "{text}");
        let moved = json!({"path": folder, "to": "/home/notes/moved"});
        assert!(!done(call(&mut tools, "move", moved)).1);
    }
    let (text, ok) = done(call(&mut tools, "delete", json!({"path": "/home/notes"})));
    assert!(!ok && text.contains("is not empty"), "{text}");
    assert!(done(call(&mut tools, "delete", json!({"path": "/home/notes/plan.md"}))).1);
    let (text, ok) = done(call(&mut tools, "delete", json!({"path": "/home/notes"})));
    assert!(ok, "{text}");
    assert_eq!(done(call(&mut tools, "list", json!({}))).0, "team/\ntodo.md");
}

#[test]
fn a_thread_does_not_exist_to_its_own_tools_and_other_threads_do() {
    let lb = account();
    let mut said = Buffer::default();
    said.push(Line {
        id: lb_rs::Uuid::new_v4(),
        ts: 0,
        by: "u".into(),
        device: "d".into(),
        body: Body::Start {
            turn: lb_rs::Uuid::new_v4(),
            prompt: "zebra crossing".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        },
    });
    let transcript = String::from_utf8(said.serialize()).unwrap();
    write(&lb, "/home/talk.thread", &transcript);
    write(&lb, "/home/other.thread", &transcript);
    write(&lb, "/home/todo.md", "milk");
    let own = lb.get_by_path("/home/talk.thread").unwrap();
    let mut tools = VaultTools::new(lb.clone(), own.id);
    tools.prepare("/home/", Vec::new());

    assert_eq!(done(call(&mut tools, "list", json!({}))).0, "other.thread\ntodo.md");
    let (hits, _) = done(call(&mut tools, "search", json!({"query": "zebra"})));
    assert!(hits.contains("/home/other.thread") && !hits.contains("talk"), "{hits}");
    assert_eq!(done(call(&mut tools, "search", json!({"query": "talk"}))).0, "no matches");
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/other.thread"})));
    assert!(ok && text.contains("zebra crossing"), "{text}");

    for (tool, args) in [
        ("read", json!({"path": "/home/talk.thread"})),
        ("list", json!({"path": "/home/talk.thread"})),
        ("edit", json!({"path": "/home/talk.thread", "old": "zebra", "new": "horse"})),
        ("move", json!({"path": "/home/talk.thread", "to": "/home/moved.thread"})),
        ("delete", json!({"path": "/home/talk.thread"})),
    ] {
        let (text, ok) = done(call(&mut tools, tool, args));
        assert!(!ok && text.ends_with("does not exist"), "{tool}: {text}");
    }

    // Its path is refused without ending the run, and it is left as it was.
    let (text, ok) = done(call(&mut tools, "create", json!({"path": "/home/talk.thread"})));
    assert!(!ok && text.contains("is taken"), "{text}");
    let onto = json!({"path": "/home/todo.md", "to": "/home/talk.thread"});
    let (text, ok) = done(call(&mut tools, "move", onto));
    assert!(!ok && text.contains("is taken"), "{text}");
    assert_eq!(lb.get_path_by_id(own.id).unwrap(), "/home/talk.thread");
    assert_eq!(lb.read_document(own.id).unwrap(), transcript.as_bytes());

    // It stays hidden where the user moves it.
    lb.rename_file(&own.id, "renamed.thread").unwrap();
    tools.prepare("/home/", Vec::new());
    assert_eq!(done(call(&mut tools, "list", json!({}))).0, "other.thread\ntodo.md");
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/renamed.thread"})));
    assert!(!ok && text.ends_with("does not exist"), "{text}");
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

/// A folder's standing instructions are its `AGENTS.md`, gathered from the
/// root down to the thread's folder, whoever's reach they are in or out of.
#[test]
fn instructions_come_from_the_root_down_to_the_threads_folder() {
    let lb = account();
    write(&lb, "/AGENTS.md", "be brief");
    write(&lb, "/home/AGENTS.md", "  ");
    write(&lb, "/home/trips/AGENTS.md", "dates are ISO");
    write(&lb, "/home/trips/deeper/AGENTS.md", "not for this thread");
    write(&lb, "/elsewhere/AGENTS.md", "nor this");
    let own = lb.create_at_path("/home/trips/talk.thread").unwrap();
    let mut tools = VaultTools::new(lb.clone(), own.id);
    let found = tools.instructions("/home/trips/");
    let expected = [("/AGENTS.md", "be brief"), ("/home/trips/AGENTS.md", "dates are ISO")];
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    assert_eq!(found, expected);
}

/// A long note with no headings cannot be read by section, so it is read
/// from its start, and asking for a section says why there is none.
#[test]
fn a_long_note_without_headings_reads_from_its_start() {
    let lb = account();
    write(&lb, "/home/log.md", &"a line of the log\n".repeat(3000));
    let own = lb.create_at_path("/home/talk.thread").unwrap();
    let mut tools = VaultTools::new(lb.clone(), own.id);
    tools.prepare("/home/", Vec::new());
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/log.md"})));
    assert!(ok && text.starts_with("a line of the log"), "{text}");
    assert!(text.ends_with("of 3000; read on with line 683)"), "{}", &text[text.len() - 60..]);
    let next = json!({"path": "/home/log.md", "line": 2990});
    let (text, ok) = done(call(&mut tools, "read", next));
    assert!(ok && text.ends_with("(lines 2990 to 3000 of 3000)"), "{text}");
    let args = json!({"path": "/home/log.md", "section": "Monday"});
    let (text, ok) = done(call(&mut tools, "read", args));
    assert!(!ok && text.contains("has no headings"), "{text}");
}

/// Any file of text reads and edits, whatever it is called; one that is not
/// text says so.
#[test]
fn a_csv_reads_and_edits_as_text() {
    let lb = account();
    write(&lb, "/home/w2.csv", "year,wages\n2025,0\n");
    let blob = lb.create_at_path("/home/blob.bin").unwrap();
    lb.write_document(blob.id, &[0xff, 0xfe, 0x00, 0x9f])
        .unwrap();
    let own = lb.create_at_path("/home/talk.thread").unwrap();
    let mut tools = VaultTools::new(lb.clone(), own.id);
    tools.prepare("/home/", Vec::new());
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/w2.csv"})));
    assert!(ok && text.contains("2025,0"), "{text}");
    let edit = json!({"path": "/home/w2.csv", "old": "2025,0", "new": "2025,10"});
    let (text, ok) = done(call(&mut tools, "edit", edit));
    assert!(ok, "{text}");
    let rows: String = (0..2000).map(|i| format!("{i},{}\n", i * 3)).collect();
    write(&lb, "/home/big.csv", &format!("id,amount\n{rows}"));
    let page = json!({"path": "/home/big.csv", "line": 1500});
    let (text, ok) = done(call(&mut tools, "read", page));
    assert!(ok && text.starts_with("id,amount\n1498,4494"), "{}", &text[..40]);
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/blob.bin"})));
    assert!(!ok && text.contains("is not text"), "{text}");
}

/// A picture is read as its size, and shown at about a megapixel; a drawing
/// is drawn first. What is no picture, or out of reach, is not shown.
#[test]
fn a_picture_is_read_as_its_size_and_shown_small() {
    let lb = account();
    let own = lb.create_at_path("/home/talk.thread").unwrap();
    let put = |path: &str, bytes: &[u8]| {
        let file = lb.create_at_path(path).unwrap();
        lb.write_document(file.id, bytes).unwrap();
    };
    let mut photo = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2000, 1500)
        .write_to(&mut photo, image::ImageFormat::Png)
        .unwrap();
    put("/home/photo.png", &photo.into_inner());
    put("/home/fake.png", b"not a picture");
    put("/away/photo.png", b"");
    let drawing = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><rect width="10" height="10"/></svg>"#;
    put("/home/drawing.svg", drawing.as_bytes());
    let mut tools = VaultTools::new(lb.clone(), own.id);
    tools.prepare("/home/", Vec::new());

    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/photo.png"})));
    assert!(ok && text.contains("is a picture, 2000 by 1500"), "{text}");
    let shown = tools.media("/home/photo.png").unwrap();
    let bytes = base64::decode(&shown.data).unwrap();
    let small = image::load_from_memory(&bytes).unwrap();
    assert_eq!(shown.mime, "image/jpeg");
    assert!(small.width() * small.height() <= 1024 * 1024 && small.width() > 1000);

    assert!(tools.media("/home/drawing.svg").is_some());
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/fake.png"})));
    assert!(!ok && text.contains("could not be read as a picture"), "{text}");
    assert!(tools.media("/away/photo.png").is_none());

    // A PDF is read as its size and sent whole.
    put("/home/paper.pdf", b"%PDF-1.4 and so on");
    let (text, ok) = done(call(&mut tools, "read", json!({"path": "/home/paper.pdf"})));
    assert!(ok && text.contains("is a PDF"), "{text}");
    let sent = tools.media("/home/paper.pdf").unwrap();
    assert_eq!(sent.mime, "application/pdf");
    assert_eq!(base64::decode(&sent.data).unwrap(), b"%PDF-1.4 and so on");
}

/// A file from a given address is kept in the thread's imports folder under
/// its own name, or at the path asked for, and reads back whole. A name
/// already taken there gets a number.
#[test]
fn a_download_is_kept_where_asked() {
    const PDF: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\n\
        Content-Disposition: attachment; filename=f1040.pdf\r\nConnection: close\r\n\r\n%PDF-1.4 fake";
    let lb = account();
    let own = lb.create_at_path("/home/talk.thread").unwrap();
    let mut tools = VaultTools::new(lb.clone(), own.id);
    let base = serve(PDF);
    let url = format!("{base}/forms/f1040.pdf");
    tools.prepare("/home/", Vec::new());
    let names: Vec<String> = tools.schemas().into_iter().map(|s| s.name).collect();
    assert!(names.contains(&"download".to_string()));
    let (text, ok) = done(call(&mut tools, "download", json!({"url": url})));
    assert!(!ok && text.contains("is not an address the user gave"), "{text}");

    tools.prepare("/home/", vec![format!("get {url} for me")]);
    let (text, ok) = done(call(&mut tools, "download", json!({"url": url})));
    assert_eq!((text.as_str(), ok), ("saved /home/imports/f1040.pdf (1 KB)", true));
    let kept = lb.get_by_path("/home/imports/f1040.pdf").unwrap();
    assert_eq!(lb.read_document(kept.id).unwrap(), b"%PDF-1.4 fake");
    let (text, _) = done(call(&mut tools, "download", json!({"url": url})));
    assert_eq!(text, "saved /home/imports/f1040-2.pdf (1 KB)");

    let to = json!({"url": url, "to": "/home/taxes/2025/f1040.pdf"});
    let (text, ok) = done(call(&mut tools, "download", to));
    assert_eq!((text.as_str(), ok), ("saved /home/taxes/2025/f1040.pdf (1 KB)", true));
    let out = json!({"url": url, "to": "/elsewhere/f1040.pdf"});
    let (text, ok) = done(call(&mut tools, "download", out));
    assert!(!ok && text.contains("outside the folders you can work in"), "{text}");
}
