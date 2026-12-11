//! Turns of Lockbook's own agent run end to end: against a vault on no server, with a socket
//! standing in for the model's provider.

use lb_rs::blocking::Lb;
use lb_rs::model::thread::{Body, Buffer, Detail, Item, Outcome};
use lb_thread::{Error, Event, Harness, Options, lockbook};
use serde_json::{Value, json};
use std::future::pending;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use tokio::sync::Notify;
use uuid::Uuid;

/// An account in memory, made against a stand-in that answers the one request making it takes.
/// Nothing syncs after that, which a turn doesn't need.
fn vault() -> Lb {
    use lb_rs::model::api::{ErrorWrapper, NewAccountError, NewAccountResponse};
    use lb_rs::model::core_config::{ClientType, Config};
    use lb_rs::model::wire::WireFormat;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stub = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0u8; 4096]);
        let made = Ok::<_, ErrorWrapper<NewAccountError>>(NewAccountResponse { last_synced: 1 });
        let body = WireFormat::CLIENT_DEFAULT.serialize(&made).unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body);
    });
    let config = Config {
        logs: false,
        stdout_logs: false,
        colored_logs: false,
        background_work: false,
        client_name: "tests".into(),
        build_info: None,
        client_type: ClientType::Unknown,
        ..Default::default()
    };
    let network =
        lb_rs::io::network::Network { client_type: config.client_type, ..Default::default() };
    let lb = Lb::in_memory(config, network).unwrap();
    let name: String = format!("t{}", Uuid::new_v4().simple())
        .chars()
        .take(30)
        .collect();
    lb.create_account(&name, &format!("http://{addr}"), false)
        .unwrap();
    stub.join().unwrap();
    lb
}

fn write(lb: &Lb, path: &str, text: &str) -> Uuid {
    let file = lb.create_at_path(path).unwrap();
    lb.write_document(file.id, text.as_bytes()).unwrap();
    file.id
}

/// What a provider streams back, in the dialect most of them speak.
enum Reply {
    Says(&'static str),
    Calls(&'static str, Value),
    /// Says the first, then holds the stream open until released.
    Stalls(&'static str, Receiver<()>),
}

const STREAM: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

fn says(text: &str) -> String {
    format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": text } }] }))
}

/// A provider that answers each completion asked of it with the next of `replies`, and hands
/// back what it was asked. It lists no models.
fn provider(replies: Vec<Reply>) -> (String, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (asked, asks) = channel();
    std::thread::spawn(move || serve(listener, replies, asked));
    (format!("http://{addr}"), asks)
}

fn serve(listener: TcpListener, replies: Vec<Reply>, asked: Sender<Value>) {
    let mut replies = replies.into_iter();
    for mut sock in listener.incoming().flatten() {
        let (path, body) = request(&mut sock);
        if !path.ends_with("/chat/completions") {
            let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            continue;
        }
        let _ = asked.send(serde_json::from_str(&body).unwrap_or(Value::Null));
        let Some(reply) = replies.next() else {
            let _ = sock.write_all(b"HTTP/1.1 500 Nothing Left\r\nContent-Length: 0\r\n\r\n");
            continue;
        };
        let _ = sock.write_all(STREAM.as_bytes());
        let streamed = match reply {
            Reply::Says(text) => says(text),
            Reply::Calls(name, args) => {
                let call = json!({
                    "index": 0,
                    "id": "c1",
                    "function": { "name": name, "arguments": args.to_string() },
                });
                format!(
                    "data: {}\n\n",
                    json!({ "choices": [{ "delta": { "tool_calls": [call] } }] })
                )
            }
            Reply::Stalls(text, released) => {
                let _ = sock.write_all(says(text).as_bytes());
                let _ = sock.flush();
                let _ = released.recv();
                String::new()
            }
        };
        let _ = sock.write_all(streamed.as_bytes());
        let _ = sock.write_all(b"data: [DONE]\n\n");
    }
}

/// A request's path and body.
fn request(sock: &mut TcpStream) -> (String, String) {
    let (mut read, mut chunk) = (Vec::new(), [0u8; 4096]);
    let head = loop {
        if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => return Default::default(),
            Ok(n) => read.extend_from_slice(&chunk[..n]),
        }
    };
    let said = String::from_utf8_lossy(&read[..head]).to_string();
    let length = said
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("content-length:")?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0usize);
    while read.len() < head + length {
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => read.extend_from_slice(&chunk[..n]),
        }
    }
    let path = said
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    (path, String::from_utf8_lossy(&read[head..]).to_string())
}

/// Sets the vault up with a provider at `url`, as its default.
fn set_up(lb: &Lb, url: &str) {
    let house = json!({ "kind": "openai", "base_url": url, "model": "small" });
    write(lb, "/.agent/providers/house.json", &house.to_string());
    let default = json!({ "provider": "house", "model": "small" });
    write(lb, "/.agent/default.json", &default.to_string());
}

fn device(name: &str) -> Options {
    let mut opts = Options::with(Harness::Lockbook, PathBuf::new());
    opts.device = name.into();
    opts
}

fn say(
    lb: &Lb, thread: Uuid, prompt: &str, opts: &Options,
) -> (Result<Outcome, Error>, Vec<Event>) {
    let mut events = Vec::new();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let sent = lockbook::send(lb, thread, prompt, opts, |event| events.push(event), pending());
    (runtime.block_on(sent), events)
}

fn thread_of(lb: &Lb, thread: Uuid) -> Buffer {
    Buffer::new(&lb.read_document(thread).unwrap())
}

/// The thread's lines, each named for its kind.
fn kinds(buffer: &Buffer) -> Vec<&'static str> {
    buffer
        .lines()
        .map(|line| match &line.body {
            Body::Fork { .. } => "fork",
            Body::Session { .. } => "session",
            Body::Start { .. } => "start",
            Body::End { .. } => "end",
            Body::Delivered { .. } => "delivered",
            Body::Rewind { .. } => "rewind",
            Body::Task { .. } => "task",
            Body::Anchor { .. } => "anchor",
            Body::Message { .. } => "message",
            Body::Resolved { .. } => "resolved",
            Body::Item { item, .. } => match item {
                Item::Said { .. } => "said",
                Item::Thought { .. } => "thought",
                Item::Call { .. } => "call",
                Item::Result { .. } => "result",
                Item::Picture { .. } => "picture",
                Item::Subagent { .. } => "subagent",
                Item::Compacted { .. } => "compacted",
                Item::Unknown => "unknown",
            },
        })
        .collect()
}

#[test]
fn a_turn_works_on_the_notes_around_the_thread_and_is_written_into_it() {
    let lb = vault();
    write(&lb, "/trip/plan.md", "ferry at nine");
    let thread = write(&lb, "/trip/planning.thread", "");
    let (url, asks) = provider(vec![
        Reply::Calls("read", json!({ "path": "/trip/plan.md" })),
        Reply::Says("The ferry is at nine."),
    ]);
    set_up(&lb, &url);

    let (outcome, events) = say(&lb, thread, "when is the ferry?", &device("desk"));
    assert_eq!(outcome.unwrap(), Outcome::Done);

    let buffer = thread_of(&lb, thread);
    assert_eq!(kinds(&buffer), ["session", "start", "call", "result", "said", "end"]);
    let session = buffer.session().unwrap();
    assert_eq!((session.harness, session.cwd), ("lockbook", "/trip/"));
    let turn = &buffer.turns()[0];
    assert_eq!((turn.prompt, turn.end.unwrap().1), ("when is the ferry?", Outcome::Done));
    let items: Vec<&Item> = buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { item, .. } => Some(item),
            _ => None,
        })
        .collect();
    let [
        Item::Call { name, title, .. },
        Item::Result { ok: true, detail, .. },
        Item::Said { text, model },
    ] = &items[..]
    else {
        panic!("{items:?}")
    };
    assert_eq!((name.as_str(), title.as_str()), ("read", "/trip/plan.md"));
    assert!(matches!(detail, Detail::Text { text, .. } if text.contains("ferry at nine")));
    assert_eq!((text.as_str(), model.as_str()), ("The ferry is at nine.", "house/small"));

    // whoever is following is told each line as it's written, and the reply as it comes
    let lines: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Line(line) => Some(line.clone()),
            Event::Writing(_) => None,
        })
        .collect();
    assert_eq!(lines, buffer.lines().cloned().collect::<Vec<_>>());
    let written: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Writing(writing) => Some((writing.text.as_str(), writing.done)),
            Event::Line(_) => None,
        })
        .collect();
    assert_eq!(written, [("The ferry is at nine.", false), ("The ferry is at nine.", true)]);
    // and the reply's line comes only once the writing of it is done
    let done = events
        .iter()
        .position(|event| matches!(event, Event::Writing(writing) if writing.done));
    let said = events.iter().position(
        |event| matches!(event, Event::Line(line) if matches!(&line.body, Body::Item { item: Item::Said { .. }, .. })),
    );
    assert!(done < said);

    // the model was asked twice: once with the question, and again with what its call returned
    let (first, second) = (asks.recv().unwrap(), asks.recv().unwrap());
    assert_eq!(
        first["messages"].as_array().unwrap().last().unwrap()["content"],
        "when is the ferry?"
    );
    let returned = second["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(returned["role"], "tool");
    assert!(
        returned["content"]
            .as_str()
            .unwrap()
            .contains("ferry at nine")
    );
}

#[test]
fn a_later_turn_goes_on_from_the_thread_whichever_device_sends_it() {
    let lb = vault();
    write(&lb, "/trip/plan.md", "ferry at nine");
    let thread = write(&lb, "/trip/planning.thread", "");
    let (url, asks) = provider(vec![
        Reply::Calls("read", json!({ "path": "/trip/plan.md" })),
        Reply::Says("At nine."),
        Reply::Says("Then leave by eight."),
    ]);
    set_up(&lb, &url);

    assert_eq!(
        say(&lb, thread, "when is the ferry?", &device("desk"))
            .0
            .unwrap(),
        Outcome::Done
    );
    // the session is no device's: the phone sends as the desk did
    assert_eq!(
        say(&lb, thread, "and when do I leave?", &device("phone"))
            .0
            .unwrap(),
        Outcome::Done
    );

    let buffer = thread_of(&lb, thread);
    assert_eq!(
        kinds(&buffer),
        ["session", "start", "call", "result", "said", "end", "start", "said", "end"]
    );
    let devices: Vec<&str> = buffer
        .turns()
        .iter()
        .map(|turn| turn.start.device.as_str())
        .collect();
    assert_eq!(devices, ["desk", "phone"]);

    // the phone's turn was asked with all the desk's had done: the call, and what it returned
    let third = asks.iter().nth(2).unwrap();
    let messages = third["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages.iter().filter_map(|m| m["role"].as_str()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "assistant", "user"]);
    assert!(
        messages[3]["content"]
            .as_str()
            .unwrap()
            .contains("ferry at nine")
    );
    assert_eq!(messages[5]["content"], "and when do I leave?");
}

#[test]
fn a_turn_with_no_model_to_ask_fails_and_says_why() {
    let lb = vault();
    let thread = write(&lb, "/planning.thread", "");

    let (outcome, _) = say(&lb, thread, "hello", &device("phone"));
    assert_eq!(outcome.unwrap(), Outcome::Failed);

    let buffer = thread_of(&lb, thread);
    assert_eq!(kinds(&buffer), ["session", "start", "end"]);
    let Some(Body::End { detail: Some(why), .. }) = buffer.lines().last().map(|line| &line.body)
    else {
        panic!("no ending")
    };
    assert!(why.contains("/.agent/default.json"), "{why}");
}

#[test]
fn a_stopped_turn_keeps_what_was_said_and_ends_stopped() {
    let lb = vault();
    let thread = write(&lb, "/planning.thread", "");
    let (release, released) = channel();
    let (url, _asks) = provider(vec![Reply::Stalls("So far", released)]);
    set_up(&lb, &url);

    let stop = Notify::new();
    let opts = device("desk");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // stopped once the reply has begun to come
    let heard = |event: Event| {
        if matches!(event, Event::Writing(_)) {
            stop.notify_one();
        }
    };
    let sent = lockbook::send(&lb, thread, "go on", &opts, heard, stop.notified());
    assert_eq!(runtime.block_on(sent).unwrap(), Outcome::Stopped);
    drop(release);

    let buffer = thread_of(&lb, thread);
    assert_eq!(kinds(&buffer), ["session", "start", "said", "end"]);
    assert_eq!(buffer.turns()[0].end.unwrap().1, Outcome::Stopped);
}

#[test]
fn a_session_is_one_harnesss_from_its_first_turn_to_its_last() {
    let lb = vault();
    let (url, _asks) = provider(vec![Reply::Says("hi")]);
    set_up(&lb, &url);
    let runtime = tokio::runtime::Runtime::new().unwrap();

    // a program's session isn't Lockbook's to go on in
    let theirs = write(&lb, "/theirs.thread", "");
    let mut buffer = Buffer::default();
    buffer.push(lb_rs::model::thread::Line {
        id: Uuid::new_v4(),
        ts: 1,
        by: "someone".into(),
        device: "desk".into(),
        body: Body::Session { harness: "claude_code".into(), native: "s".into(), cwd: "/w".into() },
    });
    lb.write_document(theirs, &buffer.serialize()).unwrap();
    let (refused, _) = say(&lb, theirs, "hello", &device("phone"));
    assert!(
        matches!(&refused, Err(Error::Thread(why)) if why.contains("Claude Code")),
        "{refused:?}"
    );
    assert_eq!(kinds(&thread_of(&lb, theirs)), ["session"]);

    // nor is Lockbook's a program's
    let ours = write(&lb, "/ours.thread", "");
    assert_eq!(say(&lb, ours, "hello", &device("phone")).0.unwrap(), Outcome::Done);
    let mut opts = Options::new(std::env::temp_dir());
    opts.device = "phone".into();
    let sent = lb_thread::send(lb.async_lb(), ours, "hello", &opts, |_| {}, pending());
    let refused = runtime.block_on(sent);
    assert!(matches!(&refused, Err(Error::Thread(why)) if why.contains("Lockbook")), "{refused:?}");
    assert_eq!(kinds(&thread_of(&lb, ours)), ["session", "start", "said", "end"]);
}

#[test]
fn the_models_offered_are_the_pinned_then_each_providers_own() {
    let lb = vault();
    assert!(lb_chat::Provider::offered(&lb).is_empty());

    let house = json!({ "kind": "openai", "base_url": "http://localhost:1", "model": "small" });
    write(&lb, "/.agent/providers/house.json", &house.to_string());
    let lab = json!({
        "display_name": "The Lab",
        "kind": "anthropic",
        "base_url": "https://lab.example",
        "model": "claude-opus-5-5",
        "api_key": "k",
    });
    write(&lb, "/.agent/providers/lab.json", &lab.to_string());
    // a provider with no model of its own offers none, nor does a note that isn't one
    let bare = json!({ "kind": "openai", "base_url": "http://localhost:2" });
    write(&lb, "/.agent/providers/bare.json", &bare.to_string());
    write(&lb, "/.agent/providers/readme.md", "notes");
    // a pin on a provider that's gone is left out, and one on a provider's own model isn't
    // offered twice
    let pinned = json!(["lab/claude-haiku-5-5", "gone/x", "house/small"]);
    write(&lb, "/.agent/favorites.json", &pinned.to_string());

    let offered = lb_chat::Provider::offered(&lb);
    let offered: Vec<(&str, &str)> = offered
        .iter()
        .map(|(called, asked)| (called.as_str(), asked.as_str()))
        .collect();
    assert_eq!(
        offered,
        [
            ("Claude Haiku 5.5 · The Lab", "lab/claude-haiku-5-5"),
            ("Small · House", "house/small"),
            ("Claude Opus 5.5 · The Lab", "lab/claude-opus-5-5"),
        ]
    );
}
