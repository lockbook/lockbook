//! Turns run end to end against a vault, with `fake_claude.py` standing in for Claude Code,
//! `fake_agy.py` for Antigravity, `fake_grok.py` for Grok Build and `fake_pi.py` for Pi.

use lb_rs::model::thread::{Body, Buffer, Detail, Item, Outcome};
use lb_thread::{Error, Event, Harness, Options, Serve, Writing, fork, read, send};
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
    opts.program = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.device = device.into();
    Some(opts)
}

/// The same, for turns run by the stand-in for Antigravity.
fn antigravity(name: &str) -> Option<Options> {
    let mut opts = device(name)?;
    opts.harness = Harness::Antigravity;
    opts.program = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agy.py"));
    Some(opts)
}

/// The same, for turns run by the stand-in for Grok Build.
fn grok(name: &str) -> Option<Options> {
    let mut opts = device(name)?;
    opts.harness = Harness::GrokBuild;
    opts.program = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_grok.py"));
    Some(opts)
}

/// The same, for turns run by the stand-in for Pi.
fn pi(name: &str) -> Option<Options> {
    let mut opts = device(name)?;
    opts.harness = Harness::Pi;
    opts.program = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_pi.py"));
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
            &Item::call("toolu_1", "Bash", "ls"),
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
    broken.program = "/nowhere/claude".into();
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
            Event::Process(_) | Event::Approvals(_) => None,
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

#[tokio::test]
async fn antigravity_begins_a_session_names_it_and_resumes_it() {
    let Some(opts) = antigravity("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let session = buffer.session().expect("the turn began a session");
    assert_eq!((session.device, session.harness), ("mac", "antigravity"));
    let native = session.native.to_string();
    let command =
        Detail::Command { command: "ls".into(), output: "notes.txt".into(), clipped: false };
    assert_eq!(
        items(&buffer),
        [
            &Item::call("2", "run_command", "ls"),
            &Item::Result { call: "2".into(), ok: true, detail: command },
            &Item::Said { text: "heard 0 earlier: hello".into(), model: String::new() },
        ]
    );

    // the model asked for is the one that's said to have answered
    let asked = Options { model: Some("gemini-4-neon".into()), ..opts.clone() };
    assert_eq!(say(&lb, id, "again", &asked).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: again"]);
    assert_eq!(buffer.session().unwrap().native, native);
    assert!(matches!(
        items(&buffer).last(),
        Some(Item::Said { model, .. }) if model == "gemini-4-neon"
    ));
}

#[tokio::test]
async fn a_session_stays_with_the_harness_that_began_it() {
    let (Some(began), Some(mut later)) = (antigravity("mac"), device("mac")) else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &began).await.unwrap();

    // set for Claude Code, a turn on Antigravity's thread still goes to Antigravity; the
    // stand-in can't be found by looking, so the turn fails rather than reach Claude Code's
    later.dir = began.dir.clone();
    assert_eq!(say(&lb, id, "again", &later).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(buffer.session().unwrap().harness, "antigravity");
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello"]);
}

#[tokio::test]
async fn an_antigravity_conversation_gone_from_its_device_fails_the_turn() {
    let Some(opts) = antigravity("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await.unwrap();
    let native = read(&lb, id)
        .await
        .unwrap()
        .session()
        .unwrap()
        .native
        .to_string();
    let kept = std::env::temp_dir()
        .join("fake-agy-conversations")
        .join(&native);
    std::fs::remove_file(kept).unwrap();

    // it would go on in a new conversation that knows nothing of the thread; the turn is
    // stopped instead, and the thread's session stays the one that's gone
    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why.contains(&native)),
        "{end:?}"
    );
    assert_eq!(buffer.session().unwrap().native, native);
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello"]);

    let forked = fork(&lb, id, "mac").await.unwrap();
    assert_eq!(say(&lb, forked, "go on", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, forked).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier with a record: go on"]);
}

#[tokio::test]
async fn an_antigravity_answer_is_written_as_it_comes_and_a_failure_says_why() {
    let Some(opts) = antigravity("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let mut seen = Vec::new();
    let on_event = |event| {
        if let Event::Writing(Writing { thinking: false, text, done, .. }) = event {
            seen.push(format!("{text:?}{}", if done { ", whole" } else { "" }));
        }
    };
    send(&lb, id, "hello", &opts, on_event, pending())
        .await
        .unwrap();
    assert_eq!(
        seen,
        [
            r#""""#,
            r#""heard 0 ear""#,
            r#""heard 0 earlier: hello""#,
            r#""heard 0 earlier: hello\n""#,
            r#""heard 0 earlier: hello\n", whole"#,
        ]
    );

    assert_eq!(say(&lb, id, "please fail", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(matches!(&end.body, Body::End { detail: Some(why), .. } if why == "it went wrong"));
}

#[tokio::test]
async fn stopping_antigravity_ends_the_turn() {
    let Some(opts) = antigravity("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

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
    assert!(interrupted(&buffer), "Antigravity was killed, not asked to stop");
}

#[tokio::test]
async fn antigravity_host_keeps_process_alive_tracks_background_tasks_and_approvals() {
    use lb_rs::model::thread::{Origin, TaskStatus};
    use lb_thread::{Command, host};
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc::unbounded_channel;

    let Some(opts) = antigravity("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let (tx, rx) = unbounded_channel();
    let pids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let pids_seen = Arc::clone(&pids);
    let tx_approve = tx.clone();
    let wakeup_done = Arc::new(Notify::new());
    let wakeup_hit = Arc::clone(&wakeup_done);
    let approve_done = Arc::new(Notify::new());
    let approve_hit = Arc::clone(&approve_done);
    let turn_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let turn_count_cb = Arc::clone(&turn_count);

    // Turn 1: launch a background command (200ms) that outlives end_turn and triggers reactive wakeup.
    tx.send(Command::Send {
        prompt: "bg:200".into(),
        model: None,
        effort: None,
        permission_mode: None,
    })
    .unwrap();

    let host_task = tokio::spawn({
        let lb = lb.clone();
        let opts = opts.clone();
        async move {
            host(&lb, id, &opts, rx, move |event| match event {
                Event::Process(Some(pid)) => pids_seen.lock().unwrap().push(pid),
                Event::Approvals(approvals) => {
                    for approval in approvals {
                        let _ = tx_approve
                            .send(Command::Approve { approval: approval.id, allow: true });
                    }
                }
                Event::Line(line) => {
                    if matches!(line.body, Body::End { .. }) {
                        let n = turn_count_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        if n == 2 {
                            wakeup_hit.notify_one();
                        } else if n == 3 {
                            approve_hit.notify_one();
                        }
                    }
                }
                _ => {}
            })
            .await
        }
    });

    // Wait for Turn 1 + reactive wakeup Turn 2 to finish.
    tokio::time::timeout(std::time::Duration::from_secs(10), wakeup_done.notified())
        .await
        .expect("background task wakeup turn didn't complete in time");

    // Turn 3: interactive permission approval on the SAME persistent process!
    tx.send(Command::Send {
        prompt: "approve".into(),
        model: None,
        effort: None,
        permission_mode: None,
    })
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), approve_done.notified())
        .await
        .expect("approval turn didn't complete in time");

    tx.send(Command::Settle).unwrap();
    host_task.await.unwrap().unwrap();

    // Only one ACP child process was spawned for all three turns!
    assert_eq!(pids.lock().unwrap().len(), 1, "expected one persistent Antigravity process");

    let buffer = read(&lb, id).await.unwrap();
    let turns = buffer.turns();
    assert_eq!(turns.len(), 3, "expected user turn + reactive task turn + approval turn");
    assert_eq!(turns[0].end.unwrap().1, Outcome::Done);
    assert!(matches!(turns[1].start.body, Body::Start { from: Some(Origin::Task), .. }));
    assert_eq!(turns[1].end.unwrap().1, Outcome::Done);
    assert_eq!(turns[2].end.unwrap().1, Outcome::Done);

    let tasks = buffer.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status, TaskStatus::Done);
    assert!(answers(&buffer).contains(&"background finished: bg_ok"));
    assert!(
        answers(&buffer)
            .iter()
            .any(|a| a.contains("heard 1 earlier: approve"))
    );
}

#[tokio::test]
async fn grok_build_begins_a_session_under_the_name_given_and_resumes_it() {
    let Some(opts) = grok("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "hello", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let session = buffer.session().expect("the turn began a session");
    assert_eq!((session.device, session.harness), ("mac", "grok_build"));
    let native = session.native.to_string();
    let command =
        Detail::Command { command: "ls".into(), output: "notes.txt".into(), clipped: false };
    let ran = "run_terminal_command";
    assert_eq!(
        items(&buffer),
        [
            &Item::Thought { text: "hm".into() },
            &Item::call("call-0", ran, "ls"),
            &Item::Result { call: "call-0".into(), ok: true, detail: command },
            &Item::Said { text: "heard 0 earlier: hello".into(), model: "grok-fake-1".into() },
        ]
    );

    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: again"]);
    assert_eq!(buffer.session().unwrap().native, native);
}

#[tokio::test]
async fn a_grok_build_subagents_work_is_kept_out_of_the_answer() {
    let Some(opts) = grok("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let mut written = Vec::new();
    let on_event = |event| {
        if let Event::Writing(Writing { thinking: false, text, done: true, .. }) = event {
            written.push(text);
        }
    };
    let outcome = send(&lb, id, "please delegate", &opts, on_event, pending()).await;
    assert_eq!(outcome.unwrap(), Outcome::Done);
    // the subagent's words were never the reply being written
    assert_eq!(written, ["heard 0 earlier: please delegate"]);

    let buffer = read(&lb, id).await.unwrap();
    let whose: Vec<(Option<&str>, &Item)> = buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { agent, item, .. } => Some((agent.as_deref(), item)),
            _ => None,
        })
        .collect();
    let kinds: Vec<(Option<&str>, &str)> = whose
        .iter()
        .map(|(agent, item)| {
            let kind = match item {
                Item::Subagent { .. } => "subagent",
                Item::Thought { .. } => "thought",
                Item::Call { .. } => "call",
                Item::Result { .. } => "result",
                Item::Picture { .. } => "picture",
                Item::Said { .. } => "said",
                Item::Compacted { .. } => "compacted",
                Item::Unknown => "unknown",
            };
            (*agent, kind)
        })
        .collect();
    let sub = Some("call-s");
    assert_eq!(
        kinds,
        [
            (None, "subagent"),
            (sub, "thought"),
            (sub, "call"),
            (sub, "result"),
            (sub, "said"),
            (None, "result"),
            (None, "said"),
        ]
    );
    let report = Detail::Text { text: "notes.txt".into(), clipped: false };
    assert_eq!(whose[5].1, &Item::Result { call: "call-s".into(), ok: true, detail: report });
}

#[tokio::test]
async fn a_grok_build_session_gone_from_its_device_fails_the_turn_and_keeps_the_host() {
    let Some(opts) = grok("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await.unwrap();
    let native = read(&lb, id)
        .await
        .unwrap()
        .session()
        .unwrap()
        .native
        .to_string();
    std::fs::remove_file(
        std::env::temp_dir()
            .join("fake-grok-sessions")
            .join(&native),
    )
    .unwrap();

    // the `init` it prints on its way out names no session, and isn't taken for a new one
    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why.starts_with("No saved copy")),
        "{end:?}"
    );
    assert_eq!(buffer.session().unwrap().native, native);
    let sessions = |body: &Body| matches!(body, Body::Session { .. });
    assert_eq!(buffer.lines().filter(|line| sessions(&line.body)).count(), 1);

    let elsewhere = say(&lb, id, "please fail", &grok("laptop").unwrap()).await;
    assert!(elsewhere.is_err(), "{elsewhere:?}");
}

#[tokio::test]
async fn stopping_grok_build_ends_the_turn_and_the_command_it_ran() {
    let Some(opts) = grok("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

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
    assert!(interrupted(&buffer), "Grok Build was killed, not asked to stop");
}

#[tokio::test]
async fn grok_build_host_keeps_process_alive_tracks_background_tasks_and_approvals() {
    use lb_rs::model::thread::{Origin, TaskStatus};
    use lb_thread::{Command, host};
    use std::sync::{Arc, Mutex};

    let Some(opts) = grok("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let (commands, taken) = tokio::sync::mpsc::unbounded_channel();
    let pids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let pids_seen = Arc::clone(&pids);
    let bg_done = Arc::new(Notify::new());
    let bg_done_seen = Arc::clone(&bg_done);
    let turns_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let turns_done_seen = Arc::clone(&turns_done);
    let turn_notify = Arc::new(Notify::new());
    let turn_notify_seen = Arc::clone(&turn_notify);
    let commands_for_events = commands.clone();

    let host_fut = host(&lb, id, &opts, taken, move |event| match event {
        Event::Process(Some(pid)) => pids_seen.lock().unwrap().push(pid),
        Event::Approvals(approvals) => {
            for approval in approvals {
                let _ = commands_for_events
                    .send(Command::Approve { approval: approval.id, allow: true });
            }
        }
        Event::Line(line) => match line.body {
            Body::Task { status: TaskStatus::Done, .. } => {
                bg_done_seen.notify_one();
            }
            Body::End { .. } => {
                turns_done_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                turn_notify_seen.notify_waiters();
            }
            _ => {}
        },
        _ => {}
    });

    let drive = async {
        commands
            .send(Command::Send {
                prompt: "bg:250".into(),
                model: None,
                effort: None,
                permission_mode: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), bg_done.notified())
            .await
            .expect("background task completes while host stays alive");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while turns_done.load(std::sync::atomic::Ordering::SeqCst) < 2 {
                turn_notify.notified().await;
            }
        })
        .await
        .expect("reactive wakeup turn completes");

        commands
            .send(Command::Send {
                prompt: "approve".into(),
                model: None,
                effort: None,
                permission_mode: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while turns_done.load(std::sync::atomic::Ordering::SeqCst) < 3 {
                turn_notify.notified().await;
            }
        })
        .await
        .expect("approval turn completes");

        let _ = commands.send(Command::Settle);
    };

    let (hosted, ()) = tokio::join!(host_fut, drive);
    hosted.unwrap();

    assert_eq!(pids.lock().unwrap().len(), 1, "expected one persistent Grok Build process");
    let buffer = read(&lb, id).await.unwrap();
    let turns = buffer.turns();
    assert_eq!(turns.len(), 3);
    assert!(matches!(turns[1].start.body, Body::Start { from: Some(Origin::Task), .. }));
    let said = answers(&buffer);
    assert!(said.iter().any(|s| s.contains("started background")), "{said:?}");
    assert!(
        said.iter()
            .any(|s| s.contains("background finished: bg_done")),
        "{said:?}"
    );
    assert!(said.iter().any(|s| *s == "approved: ok"), "{said:?}");
}

#[tokio::test]
async fn pi_begins_a_session_under_the_name_given_and_opens_it_again() {
    let Some(mut opts) = pi("mac") else { return };
    opts.model = Some("cerebras/gpt-oss-120b".into());
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let mut written = Vec::new();
    let on_event = |event| {
        if let Event::Writing(Writing { thinking, text, done: true, .. }) = event {
            written.push((thinking, text));
        }
    };
    let outcome = send(&lb, id, "hello", &opts, on_event, pending()).await;
    assert_eq!(outcome.unwrap(), Outcome::Done);
    let answer = "heard 0 earlier: hello";
    assert_eq!(written, [(true, "hm".to_string()), (false, answer.to_string())]);

    let buffer = read(&lb, id).await.unwrap();
    let session = buffer.session().expect("the turn began a session");
    assert_eq!((session.device, session.harness), ("mac", "pi"));
    let native = session.native.to_string();
    let command =
        Detail::Command { command: "ls".into(), output: "notes.txt".into(), clipped: false };
    assert_eq!(
        items(&buffer),
        [
            &Item::Thought { text: "hm".into() },
            &Item::call("call-0", "bash", "ls"),
            &Item::Result { call: "call-0".into(), ok: true, detail: command },
            // the model is named as the provider knows it
            &Item::Said { text: answer.into(), model: "gpt-oss-120b".into() },
        ]
    );

    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), [answer, "heard 1 earlier: again"]);
    assert_eq!(buffer.session().unwrap().native, native);
}

#[tokio::test]
async fn a_pi_turn_its_provider_refused_fails_though_pi_exits_well() {
    let Some(opts) = pi("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "please fail", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why == "401: it went wrong"),
        "{end:?}"
    );
    // the session began all the same, and goes on
    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Done);
    assert_eq!(answers(&read(&lb, id).await.unwrap()), ["heard 1 earlier: again"]);
}

#[tokio::test]
async fn a_pi_session_gone_from_its_device_fails_the_turn_and_begins_no_other() {
    let Some(opts) = pi("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await.unwrap();
    let native = read(&lb, id)
        .await
        .unwrap()
        .session()
        .unwrap()
        .native
        .to_string();
    std::fs::remove_file(std::env::temp_dir().join("fake-pi-sessions").join(&native)).unwrap();

    assert_eq!(say(&lb, id, "again", &opts).await.unwrap(), Outcome::Failed);
    let buffer = read(&lb, id).await.unwrap();
    let end = buffer.lines().last().unwrap();
    assert!(
        matches!(&end.body, Body::End { detail: Some(why), .. } if why.starts_with("No session found")),
        "{end:?}"
    );
    assert_eq!(buffer.session().unwrap().native, native);
}

#[tokio::test]
async fn stopping_pi_asks_it_to_terminate_so_that_it_ends_its_command() {
    let Some(opts) = pi("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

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
    // interrupted instead, it would have died where it stood and left its command running
    assert!(interrupted(&buffer), "Pi was interrupted or killed, not asked to terminate");
}

#[tokio::test]
async fn pi_host_keeps_process_alive_across_turns_and_abort() {
    use lb_thread::{Command, host};
    use std::sync::{Arc, Mutex};

    let Some(opts) = pi("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let (commands, taken) = tokio::sync::mpsc::unbounded_channel();
    let pids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let pids_seen = Arc::clone(&pids);
    let called = Arc::new(Notify::new());
    let called_seen = Arc::clone(&called);
    let turns_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let turns_done_seen = Arc::clone(&turns_done);
    let turn_notify = Arc::new(Notify::new());
    let turn_notify_seen = Arc::clone(&turn_notify);

    let host_fut = host(&lb, id, &opts, taken, move |event| match event {
        Event::Process(Some(pid)) => pids_seen.lock().unwrap().push(pid),
        Event::Line(line) => match line.body {
            Body::Item { item: Item::Call { .. }, .. } => called_seen.notify_one(),
            Body::End { .. } => {
                turns_done_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                turn_notify_seen.notify_waiters();
            }
            _ => {}
        },
        _ => {}
    });

    let drive = async {
        commands
            .send(Command::Send {
                prompt: "sleep:30000".into(),
                model: None,
                effort: None,
                permission_mode: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), called.notified())
            .await
            .expect("first turn starts tool call");
        let _ = commands.send(Command::Stop);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while turns_done.load(std::sync::atomic::Ordering::SeqCst) < 1 {
                turn_notify.notified().await;
            }
        })
        .await
        .expect("stopped turn finishes");

        commands
            .send(Command::Send {
                prompt: "after abort".into(),
                model: None,
                effort: None,
                permission_mode: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while turns_done.load(std::sync::atomic::Ordering::SeqCst) < 2 {
                turn_notify.notified().await;
            }
        })
        .await
        .expect("second turn completes on same pi process");

        let _ = commands.send(Command::Settle);
    };

    let (hosted, ()) = tokio::join!(host_fut, drive);
    hosted.unwrap();

    assert_eq!(pids.lock().unwrap().len(), 1, "expected one persistent Pi process");
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(buffer.turns()[0].end.unwrap().1, Outcome::Stopped);
    assert_eq!(buffer.turns()[1].end.unwrap().1, Outcome::Done);
    assert_eq!(answers(&buffer), ["heard 1 earlier: after abort"]);
}

/// Whether the stand-in wound down on being asked to stop, as it says by leaving a file.
fn interrupted(buffer: &Buffer) -> bool {
    let session = buffer.session().expect("the turn began a session");
    let kept = match session.harness {
        "antigravity" => "fake-agy-conversations",
        "grok_build" => "fake-grok-sessions",
        "pi" => "fake-pi-sessions",
        _ => "fake-claude-sessions",
    };
    std::env::temp_dir()
        .join(kept)
        .join(format!("{}.interrupted", session.native))
        .exists()
}

#[tokio::test]
async fn lockbooks_tools_are_served_to_claude_code() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::new(|message| {
        let id = message.get("id")?.clone();
        let path = message.pointer("/params/arguments/path")?.as_str()?;
        let text = format!("read {path}");
        let result = serde_json::json!({"content": [{"type": "text", "text": text}]});
        Some(serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let outcome = say(&lb, id, "lockbook:read:/todo.md", &opts).await.unwrap();
    assert_eq!(outcome, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["lockbook said: read /todo.md"]);
}
