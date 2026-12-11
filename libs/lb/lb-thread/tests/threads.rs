//! Turns run end to end against a vault, with `fake_claude.py` standing in for Claude Code.

use lb_rs::model::thread::{Body, Buffer, Detail, Item, Outcome};
use lb_thread::{Error, Event, Options, Writing, fork, read, send};
use std::future::pending;
use std::path::PathBuf;
use test_utils::{Lb, test_core_with_account};
use tokio::sync::Notify;
use uuid::Uuid;

/// Options for a device called `device`, or `None`, having said so, without python to run the
/// stand-in.
fn device(device: &str) -> Option<Options> {
    let python = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !python.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: the stand-in for Claude Code needs python3");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("lb-thread-test-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut opts = Options::new(dir);
    opts.claude = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.device = device.into();
    Some(opts)
}

async fn thread(lb: &Lb) -> Uuid {
    lb.create_at_path("pairing.thread").await.unwrap().id
}

async fn say(lb: &Lb, thread: Uuid, prompt: &str, opts: &Options) -> Result<Outcome, Error> {
    send(lb, thread, prompt, opts, |_| {}, pending()).await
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

#[tokio::test]
async fn a_first_message_begins_a_session_and_the_next_resumes_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let session = buffer.session().expect("the turn began a session");
    assert_eq!((session.device, session.harness), ("mac", "claude_code"));
    assert_eq!(session.by, lb.get_account().unwrap().username);
    let dir = opts.dir.file_name().unwrap().to_str().unwrap();
    assert!(session.cwd.ends_with(dir), "the session works in the folder given");
    let native = session.native.to_string();

    // what Claude Code did is in the thread's terms, with nothing of its own format
    let command =
        Detail::Command { command: "ls".into(), output: "notes.txt".into(), clipped: false };
    assert_eq!(
        items(&buffer),
        [
            &Item::Thought { text: "hm".into() },
            &Item::Call { call: "toolu_1".into(), name: "Bash".into(), title: "ls".into() },
            &Item::Result { call: "toolu_1".into(), ok: true, detail: command },
            &Item::Said { text: "heard 0 earlier: hello".into(), model: "claude-fake-1".into() },
        ]
    );

    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: again"]);
    assert_eq!(buffer.session().unwrap().native, native);
    let sessions = |body: &Body| matches!(body, Body::Session { .. });
    assert_eq!(buffer.lines().filter(|line| sessions(&line.body)).count(), 1);
    assert!(
        buffer
            .turns()
            .iter()
            .all(|turn| turn.end.is_some_and(|end| end.1 == Outcome::Done))
    );
}

#[tokio::test]
async fn only_the_host_sends() {
    let (Some(host), Some(other)) = (device("mac"), device("laptop")) else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &host).await.unwrap();
    let before = read(&lb, id).await.unwrap();

    let refused = say(&lb, id, "me too", &other).await;
    let Err(Error::Thread(why)) = refused else { panic!("another device sent: {refused:?}") };
    assert!(why.contains("device mac") && why.contains("Fork"), "{why}");
    assert_eq!(read(&lb, id).await.unwrap(), before, "a refused message leaves no trace");
}

#[tokio::test]
async fn a_fork_begins_its_own_session_from_the_record() {
    let (Some(host), Some(other)) = (device("mac"), device("laptop")) else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &host).await.unwrap();

    let forked = fork(&lb, id, "laptop").await.unwrap();
    assert_eq!(lb.get_file_by_id(forked).await.unwrap().name, "pairing fork.thread");
    let again = fork(&lb, id, "laptop").await.unwrap();
    assert_eq!(lb.get_file_by_id(again).await.unwrap().name, "pairing fork 2.thread");

    let buffer = read(&lb, forked).await.unwrap();
    let from = buffer.fork().expect("a fork says where it came from");
    assert_eq!(from.thread, id);
    assert!(from.seed.contains("heard 0 earlier: hello"));
    assert_eq!(buffer.session(), None);

    // the first turn is told the record; the thread keeps only what was typed
    assert_eq!(say(&lb, forked, "go on", &other).await.unwrap(), Outcome::Done);
    assert_eq!(say(&lb, forked, "more", &other).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, forked).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier with a record: go on", "heard 1 earlier: more"]);
    assert_eq!(buffer.turns()[0].prompt, "go on");
    assert_eq!(buffer.session().unwrap().device, "laptop");
    // and the thread it came from is as it was
    assert_eq!(answers(&read(&lb, id).await.unwrap()), ["heard 0 earlier: hello"]);
}

#[tokio::test]
async fn a_turn_that_never_reaches_claude_code_leaves_the_thread_without_a_host() {
    let (Some(mut broken), Some(other)) = (device("mac"), device("laptop")) else { return };
    broken.claude = "/nowhere/claude".into();
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &broken).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(buffer.session(), None);
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why.contains("couldn't start"))
    );

    // so whoever sends next begins the session
    assert_eq!(say(&lb, id, "hello", &other).await.unwrap(), Outcome::Done);
    assert_eq!(read(&lb, id).await.unwrap().session().unwrap().device, "laptop");
}

#[tokio::test]
async fn a_failed_turn_says_why_and_the_session_goes_on() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "please fail", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(matches!(&end.body, Body::End { detail: Some(why), .. } if why == "it went wrong"));
    assert!(buffer.session().is_some());
    // the reply Claude Code writes in for a failed call isn't the agent's
    assert!(answers(&buffer).is_empty());

    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Done);
    assert_eq!(answers(&read(&lb, id).await.unwrap()), ["heard 1 earlier: again"]);
}

#[tokio::test]
async fn a_session_gone_from_its_device_fails_the_turn_and_a_fork_goes_on() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await.unwrap();

    // Claude Code clears old sessions out, and a device can be wiped
    let native = read(&lb, id)
        .await
        .unwrap()
        .session()
        .unwrap()
        .native
        .to_string();
    let kept = std::env::temp_dir()
        .join("fake-claude-sessions")
        .join(native);
    std::fs::remove_file(kept).unwrap();

    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why.starts_with("No conversation found")),
        "{end:?}"
    );

    // what the thread recorded is all that's left of the session, and a fork starts from that
    let forked = fork(&lb, id, "mac").await.unwrap();
    assert_eq!(say(&lb, forked, "go on", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, forked).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier with a record: go on"]);
}

#[tokio::test]
async fn a_session_whose_folder_is_gone_says_so() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await.unwrap();

    std::fs::remove_dir_all(&opts.dir).unwrap();
    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why.contains("isn't on this device")),
        "{end:?}"
    );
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
        };
        seen.extend(what);
    };
    send(&lb, id, "hello", &opts, on_event, pending())
        .await
        .unwrap();

    // nothing is written while a tool is called, and what was written isn't brought back
    // when the call's part of the reply ends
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
async fn stopping_ends_the_turn_and_leaves_its_call_open() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    // stop once the call is in the thread, which is before the stand-in's long wait
    let called = Notify::new();
    let on_event = |event| {
        if matches!(event, Event::Line(line) if matches!(line.body, Body::Item { item: Item::Call { .. }, .. }))
        {
            called.notify_one();
        }
    };
    let outcome = send(&lb, id, "sleep:30000", &opts, on_event, called.notified()).await;
    assert_eq!(outcome.unwrap(), Outcome::Stopped);
    let buffer = read(&lb, id).await.unwrap();
    assert!(matches!(items(&buffer).last(), Some(Item::Call { .. })));
    assert_eq!(buffer.turns()[0].end.unwrap().1, Outcome::Stopped);
    // it was stopped as Ctrl-C would, which is what has Claude Code end the command it runs
    assert!(interrupted(&buffer), "Claude Code was killed, not asked to stop");
}

#[tokio::test]
async fn a_claude_code_that_wont_stop_is_killed() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let called = Notify::new();
    let on_event = |event| {
        if matches!(event, Event::Line(line) if matches!(line.body, Body::Item { item: Item::Call { .. }, .. }))
        {
            called.notify_one();
        }
    };
    let began = std::time::Instant::now();
    let prompt = "stubborn sleep:60000";
    let outcome = send(&lb, id, prompt, &opts, on_event, called.notified()).await;
    assert_eq!(outcome.unwrap(), Outcome::Stopped);
    assert!(began.elapsed() < std::time::Duration::from_secs(30), "it was waited out");
    assert!(!interrupted(&read(&lb, id).await.unwrap()));
}

/// Whether the stand-in wound down on being asked to stop, as it says by leaving a file.
fn interrupted(buffer: &Buffer) -> bool {
    let session = buffer.session().expect("the turn began a session").native;
    std::env::temp_dir()
        .join("fake-claude-sessions")
        .join(format!("{session}.interrupted"))
        .exists()
}
