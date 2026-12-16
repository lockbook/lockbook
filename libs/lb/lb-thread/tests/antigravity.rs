use lb_rs::Lb as DiskLb;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::thread::{Body, Buffer, Detail, Item, Line, Outcome};
use lb_rs::service::events::Event as LbEvent;
use lb_thread::render::{self, DECLINED, Step};
use lb_thread::{
    Approval, Command, Event, Harness, Options, Writing, antigravity_models, fork, host, read, send,
};
use std::future::pending;
use std::path::PathBuf;
use std::time::Duration;
use test_utils::{test_config, test_core_with_account};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

fn device(device: &str) -> Option<Options> {
    let python = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !python.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: the stand-in for Antigravity needs python3");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("lb-thread-agy-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut opts = Options::new(dir);
    opts.harness = Harness::Antigravity;
    opts.antigravity = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agy.py"));
    opts.device = device.into();
    Some(opts)
}

fn lockbook_cli_bin() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let target_dir = exe.parent()?.parent()?;
    let bin = target_dir.join("lockbook");
    if bin.is_file() {
        Some(bin)
    } else {
        eprintln!(
            "skipped: build lockbook CLI first with `cargo build -p lockbook` (looked at {})",
            bin.display()
        );
        None
    }
}

async fn thread<S: lb_rs::io::server::Server, D: lb_rs::io::docs::LocalDocuments>(
    lb: &lb_rs::Lb<S, D>,
) -> Uuid {
    lb.create_at_path("pairing.thread").await.unwrap().id
}

async fn say<S: lb_rs::io::server::Server, D: lb_rs::io::docs::LocalDocuments>(
    lb: &lb_rs::Lb<S, D>, thread: Uuid, prompt: &str, opts: &Options,
) -> Outcome {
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
    Command::Send {
        prompt: prompt.into(),
        model: None,
        effort: None,
        service_tier: None,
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

async fn hosted<
    S: lb_rs::io::server::Server,
    D: lb_rs::io::docs::LocalDocuments,
    Drive: Future<Output = ()>,
>(
    lb: &lb_rs::Lb<S, D>, id: Uuid, opts: &Options,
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

fn cancelled_marker(buffer: &Buffer) -> bool {
    let session = buffer.session().expect("the turn began a session").native;
    std::env::temp_dir()
        .join("fake-agy-sessions")
        .join(format!("{session}.cancelled"))
        .exists()
}

#[tokio::test]
async fn a_first_message_begins_an_antigravity_session_and_the_next_resumes_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let session = buffer.session().expect("the turn began a session");
    assert_eq!((session.device, session.harness), ("mac", "antigravity"));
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
    assert_eq!(
        said,
        &Item::Said { text: "heard 0 earlier: hello".into(), model: "gemini-fake-1".into() }
    );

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
            "thinking \"\"",
            "thinking \"hm\"",
            "thinking \"hm\", whole",
            "thought \"hm\"",
            "called",
            "result",
            "saying \"\"",
            "saying \"heard 0 earlier: hello\"",
            "saying \"heard 0 earlier: hello\", whole",
            "said \"heard 0 earlier: hello\"",
        ]
    );
}

#[tokio::test]
async fn an_unauthenticated_antigravity_tells_the_user_how_to_sign_in() {
    let Some(mut opts) = device("mac") else { return };
    let unauthed = opts.dir.join("unauthed");
    std::fs::create_dir_all(&unauthed).unwrap();
    opts.dir = unauthed;
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await, Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let detail = ended(&buffer).unwrap_or_default();
    assert!(detail.contains("signed in") && detail.contains("agy"), "{detail}");
}

#[tokio::test]
async fn a_failed_turn_is_recorded_and_the_next_still_works() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "fail", &opts).await, Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ended(&buffer).as_deref(), Some("it went wrong"));

    assert_eq!(say(&lb, id, "recovered", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Failed), Some(Outcome::Done)]);
    assert_eq!(answers(&buffer), ["heard 0 earlier: recovered"]);
}

#[tokio::test]
async fn queued_messages_can_be_sent_now_or_removed() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:20000 first")).unwrap();
        line(&mut events, "first turn running", called).await;
        commands.send(message("second")).unwrap();
        commands.send(message("third")).unwrap();

        let third = line(
            &mut events,
            "third written",
            |body| matches!(body, Body::Start { prompt, .. } if prompt == "third"),
        )
        .await;
        let Body::Start { turn: third_id, .. } = third.body else { unreachable!() };
        commands.send(Command::Unsend(third_id)).unwrap();
        line(
            &mut events,
            "third cancelled",
            |body| matches!(body, Body::End { turn, .. } if *turn == third_id),
        )
        .await;

        commands.send(Command::SendNow).unwrap();
        let mut ended_count = 0;
        while ended_count < 2 {
            let ev = line(&mut events, "turn end", |b| matches!(b, Body::End { .. })).await;
            if let Body::End { turn, .. } = ev.body
                && turn != third_id
            {
                ended_count += 1;
            }
        }
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert!(cancelled_marker(&buffer), "SendNow cancels the in-flight prompt cleanly");
    assert_eq!(
        ends(&buffer),
        [Some(Outcome::Steered), Some(Outcome::Done), Some(Outcome::Stopped)]
    );
    assert_eq!(answers(&buffer), ["heard 0 earlier: second"]);
    assert!(buffer.turns()[2].delivered.is_none());
}

#[tokio::test]
async fn stop_cancels_the_active_turn_and_kills_a_stubborn_agent() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:20000 polite")).unwrap();
        line(&mut events, "polite running", called).await;
        commands.send(Command::Stop).unwrap();
        line(&mut events, "polite stopped", |b| matches!(b, Body::End { .. })).await;

        commands.send(message("stubborn sleep:20000")).unwrap();
        line(&mut events, "stubborn running", called).await;
        commands.send(Command::Stop).unwrap();
        line(&mut events, "stubborn stopped", |b| matches!(b, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Stopped), Some(Outcome::Stopped)]);
}

#[tokio::test]
async fn approvals_allow_deny_and_preserve_multiline_commands() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("approve")).unwrap();
        let first = asked(&mut events).await;
        assert_eq!(first[0].asks, "run `git status --short`");
        commands
            .send(Command::Approve { approval: first[0].id.clone(), allow: true })
            .unwrap();
        line(&mut events, "first ended", |b| matches!(b, Body::End { .. })).await;

        commands.send(message("approve multiline")).unwrap();
        let second = asked(&mut events).await;
        assert_eq!(second[0].asks, "run `echo first\necho second`");
        commands
            .send(Command::Approve { approval: second[0].id.clone(), allow: false })
            .unwrap();
        line(&mut events, "second ended", |b| matches!(b, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Done), Some(Outcome::Done)]);
    assert_eq!(
        answers(&buffer),
        ["allow_once: heard 0 earlier: approve", "reject_once: heard 1 earlier: approve multiline",]
    );
    let ran = tools(&buffer);
    assert_eq!(ran.len(), 2);
    assert!(!ran[0].failed);
    assert!(ran[1].failed);
    assert_eq!(ran[1].detail, Detail::Text { text: DECLINED.into(), clipped: false });
}

#[tokio::test]
async fn edits_plans_pictures_and_models_import_cleanly() {
    let Some(opts) = device("mac") else { return };
    let models = antigravity_models(&opts.antigravity).await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gemini-fake-1", "gemini-fake-2"]);
    assert_eq!(models[0].efforts, ["low", "high"]);
    assert_eq!(models[0].effort.as_deref(), Some("high"));
    assert!(models[0].default);
    assert_eq!(models[1].efforts, ["medium"]);

    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    // Create a PNG in the vault to send in a prompt.
    let root = lb.root().await.unwrap().id;
    let img = lb
        .create_file("pic.png", &root, FileType::Document)
        .await
        .unwrap();
    lb.write_document(img.id, b"\x89PNG\r\n\x1a\nfake")
        .await
        .unwrap();

    assert_eq!(say(&lb, id, "plan edit shot", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let steps = tools(&buffer);
    assert!(
        steps
            .iter()
            .any(|t| matches!(&t.detail, Detail::Diff { path, added: 1, removed: 1, .. } if path == "notes.txt")),
        "{steps:?}"
    );
    assert!(
        steps
            .iter()
            .any(|t| matches!(&t.detail, Detail::Text { text, .. } if text.contains("[x] look") && text.contains("[>] answer"))),
        "{steps:?}"
    );
    let attachments: Vec<_> = lb
        .list_metadatas()
        .await
        .unwrap()
        .into_iter()
        .filter(|f| f.name.ends_with(".png") && f.id != img.id)
        .collect();
    assert_eq!(attachments.len(), 1, "tool image saved as an attachment");

    assert_eq!(say(&lb, id, "![pic](pic.png)\nimages", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer).last().copied(), Some("saw 1 images"));
}

#[tokio::test]
async fn settings_and_full_access_pass_through_to_acp() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(Command::Send {
                prompt: "settings".into(),
                model: Some("gemini-fake-2".into()),
                effort: Some("low".into()),
                service_tier: None,
                permission_mode: Some("accept-edits".into()),
            })
            .unwrap();
        line(&mut events, "first done", |b| matches!(b, Body::End { .. })).await;
        commands
            .send(Command::Send {
                prompt: "settings".into(),
                model: Some("gemini-fake-2".into()),
                effort: Some("low".into()),
                service_tier: None,
                permission_mode: Some("full-access".into()),
            })
            .unwrap();
        line(&mut events, "second done", |b| matches!(b, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(
        answers(&buffer),
        ["gemini-fake-2 low accept-edits normal", "gemini-fake-2 low accept-edits full"]
    );
}

#[tokio::test]
async fn fork_passes_history_and_edit_reports_unsupported() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "first", &opts).await, Outcome::Done);
    let forked = fork(&lb, id, &opts.device).await.unwrap();
    assert_eq!(say(&lb, forked, "continue", &opts).await, Outcome::Done);
    let buffer = read(&lb, forked).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier with a record: continue"]);

    let original = read(&lb, id).await.unwrap();
    let turn_id = original.turns()[0].id;
    let native = original.session().unwrap().native.to_string();

    hosted(&lb, id, &opts, |commands, _| async move {
        commands.send(Command::Rewind(turn_id)).unwrap();
        commands.send(message("rewrite")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let after = read(&lb, id).await.unwrap();
    assert_eq!(after.session().unwrap().native, native);
    assert!(
        ended(&after)
            .as_deref()
            .is_some_and(|why| why.contains("doesn't support")),
        "{:?}",
        ended(&after)
    );
}

#[tokio::test]
async fn a_separate_lockbook_mcp_process_shares_the_vault_over_ipc_and_enforces_read_only() {
    if test_utils::without_server() {
        return;
    }
    let Some(mut opts) = device("mac") else { return };
    let Some(cli_bin) = lockbook_cli_bin() else { return };
    opts.mcp = cli_bin;

    let mut cfg = test_config();
    cfg.background_work = true;
    let lb = DiskLb::init(cfg).await.unwrap();
    lb.create_account(&test_utils::random_name(), &test_utils::url(), false)
        .await
        .unwrap();
    let _sync = lb.syncer.lock().await;
    let mut ipc_events = lb.subscribe();

    let todo = lb.create_at_path("todo.md").await.unwrap();
    lb.write_document(todo.id, b"buy milk").await.unwrap();
    let secret = lb.create_at_path("secret/plan.md").await.unwrap();
    lb.write_document(secret.id, b"ship ipc").await.unwrap();

    let id = lb.create_at_path("work/pairing.thread").await.unwrap().id;
    let work_note = lb.create_at_path("work/note.md").await.unwrap();
    lb.write_document(work_note.id, b"in scope").await.unwrap();

    // 1. Separate `lockbook mcp` reads an in-scope note from the shared vault data directory.
    assert_eq!(say(&lb, id, "lockbook:read:/work/note.md", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let first_answer = answers(&buffer).last().copied().unwrap_or_default();
    assert!(first_answer.contains("in scope"), "expected in-scope read: {first_answer}");

    // 2. Separate `lockbook mcp` creates a note in scope; host Lb receives IpcChangesApplied and reads it!
    assert_eq!(
        say(&lb, id, "lockbook:create:/work/from-mcp.md:written over ipc", &opts).await,
        Outcome::Done
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(ipc_events.recv().await.unwrap(), LbEvent::IpcChangesApplied) {}
    })
    .await
    .expect("host Lb should receive IpcChangesApplied when lockbook mcp writes");
    let created = lb.get_by_path("/work/from-mcp.md").await.unwrap();
    assert_eq!(lb.read_document(created.id).await.unwrap(), b"written over ipc");

    // 3. Out-of-scope folder is denied until host appends a Body::Grant, after which `lockbook mcp` refreshes.
    assert_eq!(say(&lb, id, "lockbook:read:/secret/plan.md", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let denied = answers(&buffer).last().copied().unwrap_or_default();
    assert!(denied.starts_with("lockbook error:"), "expected scope error: {denied}");

    let mut granted = buffer.clone();
    granted.push(Line {
        id: Uuid::new_v4(),
        ts: 1,
        by: lb.get_account().unwrap().username.clone(),
        device: opts.device.clone(),
        body: Body::Grant { path: "/secret/".into(), write: false },
    });
    lb.write_document(id, &granted.serialize()).await.unwrap();

    assert_eq!(say(&lb, id, "lockbook:read:/secret/plan.md", &opts).await, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let after_grant = answers(&buffer).last().copied().unwrap_or_default();
    assert!(after_grant.contains("ship ipc"), "expected post-grant read: {after_grant}");

    // 4. Switching to read-only blocks writes both at permission approval AND inside `lockbook mcp` itself.
    let ro = |prompt: &str| Command::Send {
        prompt: prompt.into(),
        model: None,
        effort: None,
        service_tier: None,
        permission_mode: Some("read-only".into()),
    };
    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(ro("lockbook:create:/work/blocked-perm.md:nope"))
            .unwrap();
        line(&mut events, "blocked-perm ended", |b| matches!(b, Body::End { .. })).await;
        commands
            .send(ro("mcp-direct:create:/work/blocked-direct.md:nope"))
            .unwrap();
        line(&mut events, "blocked-direct ended", |b| matches!(b, Body::End { .. })).await;
        commands.send(ro("lockbook:read:/work/note.md")).unwrap();
        line(&mut events, "read ended", |b| matches!(b, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    let all = answers(&buffer);
    let n = all.len();
    assert!(n >= 3, "{all:?}");
    assert!(all[n - 3].starts_with("denied:"), "permission layer must block write: {}", all[n - 3]);
    assert!(
        all[n - 2].contains("read only"),
        "lockbook mcp itself must reject writes in --read-only: {}",
        all[n - 2]
    );
    assert!(all[n - 1].contains("in scope"), "reads still succeed in read-only: {}", all[n - 1]);
    assert!(lb.get_by_path("/work/blocked-perm.md").await.is_err());
    assert!(lb.get_by_path("/work/blocked-direct.md").await.is_err());
}
