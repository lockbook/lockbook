mod links;

use lb_rs::model::thread::{Body, Buffer, Detail, Item, Line, Outcome};
use lb_thread::render::{self, DECLINED, Step};
use lb_thread::{
    Answer, Approval, Command, Event, Harness, Options, Serve, Writing, codex_models, fork, host,
    read, send,
};
use links::Link;
use serde_json::json;
use std::future::pending;
use std::path::PathBuf;
use std::time::Duration;
use test_utils::{Lb, test_core_with_account};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

fn device(device: &str) -> Option<Options> {
    let python = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !python.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: the stand-in for Codex needs python3");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("lb-thread-codex-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut opts = Options::new(dir);
    opts.harness = Harness::Codex;
    opts.codex = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_codex.py"));
    opts.device = device.into();
    Some(opts)
}

async fn thread(lb: &Lb) -> Uuid {
    lb.create_at_path("pairing.thread").await.unwrap().id
}

async fn say(lb: &Lb, thread: Uuid, prompt: &str, opts: &Options) -> Outcome {
    send(lb, thread, prompt, opts, |_| {}, pending())
        .await
        .unwrap()
}

fn items(buffer: &Buffer) -> Vec<&Item> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { item, .. } => Some(item),
            _ => None,
        })
        .collect()
}

fn answers(buffer: &Buffer) -> Vec<&str> {
    items(buffer)
        .into_iter()
        .filter_map(|item| match item {
            Item::Said { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn standing(buffer: &Buffer) -> Vec<&str> {
    let turns: Vec<Uuid> = buffer.turns().iter().map(|turn| turn.id).collect();
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { turn, item: Item::Said { text, .. }, .. } if turns.contains(turn) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect()
}

fn ends(buffer: &Buffer) -> Vec<Option<Outcome>> {
    let outcome = |turn: &lb_rs::model::thread::Turn| turn.end.map(|end| end.1);
    buffer.turns().iter().map(outcome).collect()
}

fn ended(buffer: &Buffer) -> Option<String> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::End { detail, .. } => Some(detail.clone()),
            _ => None,
        })
        .last()
        .flatten()
}

fn tools(buffer: &Buffer) -> Vec<render::Tool> {
    render::turns(buffer)
        .into_iter()
        .flat_map(|turn| turn.steps)
        .filter_map(|step| match step {
            Step::Tool(tool) => Some(*tool),
            _ => None,
        })
        .collect()
}

fn message(prompt: &str) -> Command {
    request(prompt, None, None)
}

fn request(prompt: &str, effort: Option<&str>, service_tier: Option<&str>) -> Command {
    Command::Send {
        prompt: prompt.into(),
        model: None,
        effort: effort.map(str::to_owned),
        service_tier: service_tier.map(str::to_owned),
        permission_mode: None,
    }
}

fn called(body: &Body) -> bool {
    matches!(body, Body::Item { item: Item::Call { .. }, .. })
}

async fn line(
    events: &mut UnboundedReceiver<Event>, what: &str, is: impl Fn(&Body) -> bool,
) -> Line {
    let found = async {
        loop {
            match events.recv().await {
                Some(Event::Line(line)) if is(&line.body) => return line,
                Some(_) => {}
                None => panic!("the session ended before: {what}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), found)
        .await
        .unwrap_or_else(|_| panic!("never happened: {what}"))
}

async fn asked(events: &mut UnboundedReceiver<Event>) -> Vec<Approval> {
    let found = async {
        loop {
            match events.recv().await {
                Some(Event::Approvals(approvals)) if !approvals.is_empty() => return approvals,
                Some(_) => {}
                None => panic!("the session ended before asking"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), found)
        .await
        .expect("never asked")
}

async fn hosted<Drive: Future<Output = ()>>(
    lb: &Lb, id: Uuid, opts: &Options,
    drive: impl FnOnce(UnboundedSender<Command>, UnboundedReceiver<Event>) -> Drive,
) -> Vec<Event> {
    let (commands, taken) = unbounded_channel();
    let (seen, events) = unbounded_channel();
    let mut all = Vec::new();
    let on_event = |event: Event| {
        all.push(event.clone());
        let _ = seen.send(event);
    };
    let open = commands.clone();
    let (hosted, ()) = tokio::join!(host(lb, id, opts, taken, on_event), drive(commands, events));
    drop(open);
    hosted.unwrap();
    all
}

fn interrupted(buffer: &Buffer) -> bool {
    let session = buffer.session().expect("the turn began a session").native;
    std::env::temp_dir()
        .join("fake-codex-sessions")
        .join(format!("{session}.interrupted"))
        .exists()
}

#[tokio::test]
async fn a_first_message_begins_a_codex_session_and_the_next_resumes_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let session = buffer.session().expect("the turn began a session");
    assert_eq!((session.device, session.harness), ("mac", "codex"));
    let dir = opts.dir.file_name().unwrap().to_str().unwrap();
    assert!(session.cwd.ends_with(dir), "the session works in the folder given");
    let native = session.native.to_string();

    let [thought, call, result, said] = items(&buffer)[..] else {
        panic!("four items: {:?}", items(&buffer))
    };
    assert_eq!(thought, &Item::Thought { text: "hm".into() });
    let Item::Call { call: ran, name, title, .. } = call else { panic!("a call: {call:?}") };
    assert_eq!((name.as_str(), title.as_str()), ("shell", "git status --short"));
    let command = Detail::Command {
        command: "git status --short".into(),
        output: "notes.txt".into(),
        clipped: false,
    };
    assert_eq!(result, &Item::Result { call: ran.clone(), ok: true, detail: command });
    let answer = "heard 0 earlier: hello".into();
    assert_eq!(said, &Item::Said { text: answer, model: "gpt-fake-1".into() });

    assert_eq!(say(&lb, id, "again", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: again"]);
    assert_eq!(buffer.session().unwrap().native, native);
    let sessions = |body: &Body| matches!(body, Body::Session { .. });
    assert_eq!(buffer.lines().filter(|line| sessions(&line.body)).count(), 1);
    assert_eq!(ends(&buffer), [Some(Outcome::Done), Some(Outcome::Done)]);
    assert!(buffer.turns().iter().all(|turn| turn.delivered.is_some()));
}

#[tokio::test]
async fn a_part_being_written_ends_once_and_its_item_follows() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let mut seen = Vec::new();
    let on_event = |event| {
        let what = match event {
            Event::Writing(Writing { thinking, text, done, .. }) => {
                let kind = if thinking { "thinking" } else { "saying" };
                Some(format!("{kind} {text:?}{}", if done { ", whole" } else { "" }))
            }
            Event::Line(line) => match line.body {
                Body::Item { item: Item::Thought { text }, .. } => {
                    Some(format!("thought {text:?}"))
                }
                Body::Item { item: Item::Said { text, .. }, .. } => Some(format!("said {text:?}")),
                Body::Item { item: Item::Call { .. }, .. } => Some("called".to_string()),
                Body::Item { item: Item::Result { .. }, .. } => Some("result".to_string()),
                _ => None,
            },
            Event::Process(_) | Event::Approvals(_) => None,
        };
        seen.extend(what);
    };
    send(&lb, id, "hello", &opts, on_event, pending())
        .await
        .unwrap();

    assert_eq!(
        seen,
        [
            r#"thinking """#,
            r#"thinking "hm""#,
            r#"thinking "hm", whole"#,
            r#"thought "hm""#,
            "called",
            "result",
            r#"saying """#,
            r#"saying "heard 0 earlier: hello""#,
            r#"saying "heard 0 earlier: hello", whole"#,
            r#"said "heard 0 earlier: hello""#,
        ]
    );
}

#[tokio::test]
async fn a_failed_turn_says_why_and_the_session_goes_on() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "please fail", &opts).await, Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ended(&buffer).as_deref(), Some("it went wrong"));
    assert!(buffer.session().is_some());
    assert!(answers(&buffer).is_empty());

    assert_eq!(say(&lb, id, "again", &opts).await, Outcome::Done);
    assert_eq!(answers(&read(&lb, id).await.unwrap()), ["heard 1 earlier: again"]);
}

#[tokio::test]
async fn a_session_gone_from_its_device_fails_the_turn_and_a_fork_goes_on() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await;

    let native = read(&lb, id)
        .await
        .unwrap()
        .session()
        .unwrap()
        .native
        .to_string();
    let kept = std::env::temp_dir()
        .join("fake-codex-sessions")
        .join(format!("{native}.json"));
    std::fs::remove_file(kept).unwrap();

    assert_eq!(say(&lb, id, "again", &opts).await, Outcome::Failed);
    let why = ended(&read(&lb, id).await.unwrap()).unwrap_or_default();
    assert!(why.starts_with("no rollout found"), "{why}");

    let forked = fork(&lb, id, "mac").await.unwrap();
    assert_eq!(say(&lb, forked, "go on", &opts).await, Outcome::Done);
    let buffer = read(&lb, forked).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier with a record: go on"]);
    assert_eq!(buffer.session().unwrap().harness, "codex");
}

#[tokio::test]
async fn a_codex_that_isnt_signed_in_says_how_to_sign_in() {
    let Some(opts) = device("mac") else { return };
    std::fs::write(opts.dir.join(".signed-out"), "").unwrap();
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await, Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let why = ended(&buffer).unwrap_or_default();
    assert!(why.contains("codex login"), "{why}");
    assert_eq!(buffer.session(), None, "whoever sends next begins the session");
}

#[tokio::test]
async fn speed_can_change_between_turns_without_restarting_codex() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        for speed in [Some("priority"), Some("default"), None] {
            commands
                .send(request("settings", Some("high"), speed))
                .unwrap();
            line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        }
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let started = events
        .iter()
        .filter(|e| matches!(e, Event::Process(Some(_))));
    assert_eq!(started.count(), 1);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["priority high", "default high", "inherit high"]);
    let turns = buffer.turns();
    let speeds: Vec<Option<&str>> = turns.iter().map(|turn| turn.service_tier).collect();
    assert_eq!(speeds, [Some("priority"), Some("default"), None]);
}

#[tokio::test]
async fn a_message_sent_into_a_turn_steers_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:600 first")).unwrap();
        line(&mut events, "the first calls a tool", called).await;
        commands
            .send(request("second", None, Some("priority")))
            .unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Steered), Some(Outcome::Done)]);
    assert_eq!(answers(&buffer), ["heard 0 earlier: sleep:600 first + second"]);
    let turns = buffer.turns();
    let said = buffer.lines().find_map(|line| match &line.body {
        Body::Item { turn, item: Item::Said { .. }, .. } => Some(*turn),
        _ => None,
    });
    assert_eq!(said, Some(turns[1].id), "what follows the message is its turn's");
    assert!(turns[1].delivered.is_some());

    let results = buffer.lines().filter_map(|line| match &line.body {
        Body::Item { turn, item: Item::Result { .. }, .. } => Some(*turn),
        _ => None,
    });
    assert!(
        results.into_iter().all(|turn| turn == turns[0].id),
        "a call's result stays with the turn that made it"
    );
}

#[tokio::test]
async fn a_message_sent_as_a_turn_ends_begins_the_next() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("first")).unwrap();
        line(&mut events, "the first answers", |body| {
            matches!(body, Body::Item { item: Item::Said { .. }, .. })
        })
        .await;
        commands.send(message("second")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    let outcomes = ends(&buffer);
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[1], Some(Outcome::Done));
    assert!(answers(&buffer).last().unwrap().ends_with("second"), "{:?}", answers(&buffer));
}

#[tokio::test]
async fn stopping_interrupts_the_turn_and_leaves_its_call_open() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let calling = Notify::new();
    let on_event = |event| {
        if matches!(event, Event::Line(line) if called(&line.body)) {
            calling.notify_one();
        }
    };
    let outcome = send(&lb, id, "sleep:30000", &opts, on_event, calling.notified()).await;
    assert_eq!(outcome.unwrap(), Outcome::Stopped);
    let buffer = read(&lb, id).await.unwrap();
    assert!(matches!(items(&buffer).last(), Some(Item::Call { .. })));
    assert!(interrupted(&buffer), "Codex was killed, not asked to stop");
}

#[tokio::test]
async fn a_codex_that_wont_stop_is_killed() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let calling = Notify::new();
    let on_event = |event| {
        if matches!(event, Event::Line(line) if called(&line.body)) {
            calling.notify_one();
        }
    };
    let began = std::time::Instant::now();
    let prompt = "stubborn sleep:60000";
    let outcome = send(&lb, id, prompt, &opts, on_event, calling.notified()).await;
    assert_eq!(outcome.unwrap(), Outcome::Stopped);
    assert!(began.elapsed() < Duration::from_secs(30), "it was waited out");
    assert!(!interrupted(&read(&lb, id).await.unwrap()));
}

async fn approved(allow: bool) -> Option<(Buffer, Vec<Event>)> {
    let opts = device("mac")?;
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("approve")).unwrap();
        let approvals = asked(&mut events).await;
        let [approval] = &approvals[..] else { panic!("one approval: {approvals:?}") };
        assert_eq!(approval.asks, "run `/bin/zsh -lc 'git status --short'`");
        assert_eq!(approval.reason.as_deref(), Some("it needs the network"));
        let approval = approval.id.clone();
        let answer = if allow { Answer::Allow } else { Answer::Deny };
        commands
            .send(Command::Approve { approval, answer })
            .unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;
    Some((read(&lb, id).await.unwrap(), events))
}

#[tokio::test]
async fn a_command_codex_asks_to_run_runs_once_allowed() {
    let Some((buffer, events)) = approved(true).await else { return };
    assert_eq!(answers(&buffer), ["accept: heard 0 earlier: approve"]);
    assert_eq!(tools(&buffer)[0].verb(), "Ran");
    let last = events.iter().rev().find_map(|event| match event {
        Event::Approvals(approvals) => Some(approvals.clone()),
        _ => None,
    });
    assert_eq!(last, Some(Vec::new()), "the answered approval is no longer asked");
}

#[tokio::test]
async fn a_command_codex_is_refused_doesnt_run() {
    let Some((buffer, _)) = approved(false).await else { return };
    assert_eq!(answers(&buffer), ["decline: heard 0 earlier: approve"]);
    let declined = Detail::Text { text: DECLINED.into(), clipped: false };
    assert!(items(&buffer).contains(&&Item::Result {
        call: tools(&buffer)[0].id.clone(),
        ok: false,
        detail: declined
    }));
    assert_eq!(tools(&buffer)[0].verb(), "Not allowed to run");
}

#[tokio::test]
async fn lockbooks_tools_are_served_to_codex() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::new(|message| {
        let id = message.get("id")?.clone();
        let result = match message.get("method")?.as_str()? {
            "initialize" => json!({"instructions": "These tools work in the user's notes."}),
            "tools/list" => json!({"tools": [{
                "name": "read",
                "description": "Reads a note.",
                "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}},
            }]}),
            "tools/call" => {
                let path = message.pointer("/params/arguments/path")?.as_str()?;
                json!({"content": [{"type": "text", "text": format!("read {path}")}]})
            }
            _ => return None,
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "lockbook:read:/todo.md", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["lockbook said: read /todo.md"]);
    let read = tools(&buffer)
        .into_iter()
        .find(|tool| tool.name == "read")
        .unwrap();
    assert_eq!((read.verb().as_str(), read.target.as_str()), ("Read", "/todo.md"));
}

#[tokio::test]
async fn going_back_to_a_message_replaces_it_and_what_followed() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "first", &opts).await;
    say(&lb, id, "second", &opts).await;
    say(&lb, id, "third", &opts).await;
    let before = read(&lb, id).await.unwrap();
    let second = before.turns()[1].id;
    let was = before.session().unwrap().native.to_string();

    hosted(&lb, id, &opts, |commands, _| async move {
        commands.send(Command::Rewind(second)).unwrap();
        commands.send(message("second, again")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(standing(&buffer), ["heard 0 earlier: first", "heard 1 earlier: second, again"]);
    assert_eq!(buffer.turns().len(), 2);
    assert_ne!(buffer.session().unwrap().native, was, "the old session is left as it was");

    say(&lb, id, "fourth", &opts).await;
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(standing(&buffer).last().copied(), Some("heard 2 earlier: fourth"));
}

#[tokio::test]
async fn going_back_to_the_first_message_begins_again() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "first", &opts).await;
    say(&lb, id, "second", &opts).await;
    let first = read(&lb, id).await.unwrap().turns()[0].id;

    hosted(&lb, id, &opts, |commands, _| async move {
        commands.send(Command::Rewind(first)).unwrap();
        commands.send(message("first, again")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(standing(&buffer), ["heard 0 earlier: first, again"]);
}

#[tokio::test]
async fn a_message_that_steered_a_turn_cant_be_gone_back_to() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:600 first")).unwrap();
        line(&mut events, "the first calls a tool", called).await;
        commands.send(message("second")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;
    let second = read(&lb, id).await.unwrap().turns()[1].id;

    hosted(&lb, id, &opts, |commands, _| async move {
        commands.send(Command::Rewind(second)).unwrap();
        commands.send(message("second, again")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Steered), Some(Outcome::Done), Some(Outcome::Failed)]);
    let why = ended(&buffer).unwrap_or_default();
    assert!(why.contains("while it was working"), "{why}");
    let rewound = |body: &Body| matches!(body, Body::Rewind { .. });
    assert!(!buffer.lines().any(|line| rewound(&line.body)), "nothing was set aside");
}

#[tokio::test]
async fn pictures_a_message_links_go_with_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let shot = lb.create_at_path("a shot.png").await.unwrap();
    lb.write_document(shot.id, b"png").await.unwrap();

    let prompt = "look ![a shot](a%20shot.png)";
    let opts = Options { serve: Link("a%20shot.png", shot.id).serve(), ..opts };
    say(&lb, id, prompt, &opts).await;
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), [format!("heard 0 earlier: {prompt} (+1 pictures)")]);
}

#[tokio::test]
async fn a_picture_codex_looks_at_is_kept_beside_the_thread() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "shot please", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let viewed = tools(&buffer)
        .into_iter()
        .find(|tool| tool.name == "view_image")
        .expect("the look is a step");
    assert_eq!((viewed.verb().as_str(), viewed.target.as_str()), ("Viewed", "shot.png"));
    let [path] = &viewed.pictures[..] else { panic!("one picture: {:?}", viewed.pictures) };
    let name = path
        .strip_prefix("imports/")
        .expect("it's among the thread's imports");
    let beside = lb.get_file_by_id(id).await.unwrap().parent;
    let imports = lb.get_children(&beside).await.unwrap();
    let imports = imports.iter().find(|file| file.name == "imports").unwrap();
    let kept = lb.get_children(&imports.id).await.unwrap();
    let file = kept.iter().find(|file| file.name == name).unwrap();
    assert!(
        lb.read_document(file.id)
            .await
            .unwrap()
            .starts_with(b"\x89PNG")
    );
}

#[tokio::test]
async fn a_change_codex_makes_is_kept_as_a_diff_for_each_file() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "edit please", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let changed: Vec<(String, String, Detail)> = tools(&buffer)
        .into_iter()
        .filter(|tool| tool.name == "edit" || tool.name == "create")
        .map(|tool| (tool.verb(), tool.target, tool.detail))
        .collect();
    let diff = |path: &str, added, removed, patch: &str| Detail::Diff {
        path: path.into(),
        added,
        removed,
        patch: patch.into(),
        clipped: false,
    };
    assert_eq!(
        changed,
        [
            (
                "Edited".to_string(),
                "notes.txt".to_string(),
                diff("notes.txt", 1, 1, "@@ -1,2 +1,2 @@\n one\n-two\n+2")
            ),
            (
                "Created".to_string(),
                "new.txt".to_string(),
                diff("new.txt", 2, 0, "@@ -0,0 +1,2 @@\n+a\n+b")
            ),
        ]
    );
}

#[tokio::test]
async fn the_plan_codex_keeps_shows_as_a_step() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "plan please", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let plan = tools(&buffer)
        .into_iter()
        .find(|tool| tool.name == "update_plan")
        .unwrap();
    assert_eq!((plan.verb().as_str(), plan.target.as_str()), ("Updated the plan", "First, look."));
    let steps = Detail::Text { text: "[x] look\n[>] answer".into(), clipped: false };
    assert_eq!(plan.detail, steps);
}

#[tokio::test]
async fn the_models_codex_offers_are_listed() {
    let Some(opts) = device("mac") else { return };
    let models = codex_models(&opts.codex).await.unwrap();
    let named: Vec<(&str, &str, bool)> = models
        .iter()
        .map(|model| (model.id.as_str(), model.name.as_str(), model.default))
        .collect();
    assert_eq!(named, [("gpt-fake-1", "GPT-Fake-1", true), ("gpt-fake-2", "GPT-Fake-2", false)]);
    assert_eq!(models[1].efforts, ["medium", "xhigh"]);
    assert_eq!(models[0].effort.as_deref(), Some("low"));
}
