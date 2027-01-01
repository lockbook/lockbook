//! Turns run end to end against a vault, with `fake_claude.py` standing in for Claude Code.

mod links;

use lb_rs::model::thread::{Body, Buffer, Detail, Item, Line, Origin, Outcome, TaskStatus};
use lb_thread::{
    Access, Answer, Command, Error, Event, Options, Serve, Serving, Wanted, Writing, fork, host,
    read, recover, send,
};
use links::Link;
use std::future::pending;
use std::path::PathBuf;
use std::time::Duration;
use test_utils::{Lb, test_core_with_account};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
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
    opts.sessions = std::env::temp_dir().join("fake-claude-sessions/projects");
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
async fn a_message_fork_includes_only_context_through_the_selected_line() {
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let me = lb_thread::Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };
    let start = |turn, prompt: &str| {
        me.line(Body::Start {
            turn,
            prompt: prompt.into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            service_tier: None,
            from: None,
        })
    };
    let turn = Uuid::new_v4();
    let prompt = start(turn, "First prompt");
    let reply = me.line(Body::Item {
        turn,
        agent: None,
        item: Item::Said { text: "First response".into(), model: "fake".into() },
    });
    let end = me.line(Body::End { turn, outcome: Outcome::Done, detail: None });
    let (prompt_id, end_id) = (prompt.id, end.id);
    let mut source = Buffer::default();
    for line in [prompt, reply, end, start(Uuid::new_v4(), "Later prompt")] {
        source.push(line);
    }
    lb.write_document(id, &source.serialize()).await.unwrap();

    for (through, include_reply) in [(prompt_id, false), (end_id, true)] {
        let branch = lb_thread::fork_through(&lb, id, "mac", Some(through))
            .await
            .unwrap();
        let buffer = read(&lb, branch).await.unwrap();
        let fork = buffer.fork().unwrap();
        assert!(matches!(
            buffer.lines().next().map(|line| &line.body),
            Some(Body::Fork { through: Some(line), .. }) if *line == through
        ));
        assert!(fork.seed.contains("First prompt"));
        assert_eq!(fork.seed.contains("First response"), include_reply);
        assert!(!fork.seed.contains("Later prompt"));
    }
    assert_eq!(read(&lb, id).await.unwrap(), source);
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

fn message(prompt: &str) -> Command {
    Command::Send {
        prompt: prompt.into(),
        model: None,
        effort: None,
        service_tier: None,
        permission_mode: None,
    }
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

fn called(body: &Body) -> bool {
    matches!(body, Body::Item { item: Item::Call { .. }, .. })
}

fn ends(buffer: &Buffer) -> Vec<Option<Outcome>> {
    let outcome = |turn: &lb_rs::model::thread::Turn| turn.end.map(|end| end.1);
    buffer.turns().iter().map(outcome).collect()
}

#[tokio::test]
async fn a_session_stays_up_between_messages() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("hello")).unwrap();
        line(&mut events, "the first ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(message("again")).unwrap();
        line(&mut events, "the second ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: again"]);
    assert_eq!(ends(&buffer), [Some(Outcome::Done), Some(Outcome::Done)]);
    assert!(buffer.turns().iter().all(|turn| turn.delivered.is_some()));
    let up = |event: &&Event| matches!(event, Event::Process(Some(_)));
    assert_eq!(events.iter().filter(up).count(), 1, "one Claude Code ran both");
}

#[cfg(unix)]
#[tokio::test]
async fn a_claude_code_updated_between_messages_runs_the_next() {
    let Some(mut opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let (old, new) = (opts.claude.clone(), opts.dir.join("newer"));
    std::fs::copy(&old, &new).unwrap();
    opts.claude = opts.dir.join("claude");
    std::os::unix::fs::symlink(&old, &opts.claude).unwrap();
    let cli = opts.claude.clone();

    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("hello")).unwrap();
        line(&mut events, "the first ends", |body| matches!(body, Body::End { .. })).await;
        std::fs::remove_file(&cli).unwrap();
        std::os::unix::fs::symlink(&new, &cli).unwrap();
        commands.send(message("again")).unwrap();
        line(&mut events, "the second ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: again"]);
    assert_eq!(ends(&buffer), [Some(Outcome::Done), Some(Outcome::Done)]);
    let up = |event: &&Event| matches!(event, Event::Process(Some(_)));
    assert_eq!(events.iter().filter(up).count(), 2, "the newer Claude Code ran the second");
}

#[tokio::test]
async fn a_message_sent_into_a_turn_is_taken_up_at_its_next_step() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:400 first")).unwrap();
        line(&mut events, "the first calls a tool", called).await;
        commands.send(message("second")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Steered), Some(Outcome::Done)]);
    assert_eq!(answers(&buffer), ["heard 0 earlier: sleep:400 first + second"]);
    let turns = buffer.turns();
    let said = buffer.lines().find_map(|line| match &line.body {
        Body::Item { turn, item: Item::Said { .. }, .. } => Some(*turn),
        _ => None,
    });
    assert_eq!(said, Some(turns[1].id), "what follows the message is its turn's");
    assert!(turns[1].delivered.is_some());
}

#[tokio::test]
async fn a_waiting_message_can_be_sent_now_which_cuts_the_turn_short() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:20000 first")).unwrap();
        line(&mut events, "the first calls a tool", called).await;
        commands.send(message("second")).unwrap();
        line(
            &mut events,
            "the second is written",
            |body| matches!(body, Body::Start { prompt, .. } if prompt == "second"),
        )
        .await;
        commands.send(Command::SendNow).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Steered), Some(Outcome::Done)]);
    let answers = answers(&buffer);
    assert_eq!(answers.len(), 1);
    assert!(answers[0].ends_with(": second"), "{answers:?}");
    assert!(buffer.turns()[1].delivered.is_some());
}

#[tokio::test]
async fn pictures_a_message_links_go_with_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let folder = lb.get_file_by_id(id).await.unwrap().parent;
    let shots = lb
        .create_file("shots", &folder, lb_rs::model::file_metadata::FileType::Folder)
        .await
        .unwrap();
    let shot = lb
        .create_file("a shot.png", &shots.id, lb_rs::model::file_metadata::FileType::Document)
        .await
        .unwrap();
    lb.write_document(shot.id, b"png").await.unwrap();

    let prompt =
        "look ![a shot](shots/a%20shot.png) and ![gone](gone.png) and ![far](https://x.test/a.png)";
    let opts = Options { serve: Link("shots/a%20shot.png", shot.id).serve(), ..opts };
    say(&lb, id, prompt, &opts).await.unwrap();

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), [format!("heard 0 earlier: {prompt} (+1 pictures)")]);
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

#[tokio::test]
async fn going_back_to_a_message_replaces_it_and_what_followed() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "first", &opts).await.unwrap();
    say(&lb, id, "second", &opts).await.unwrap();
    say(&lb, id, "third", &opts).await.unwrap();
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
    assert_eq!(
        standing(&buffer),
        ["heard 0 earlier: first", "heard 1 earlier: second, again"],
        "the session forgot what was set aside"
    );
    assert_eq!(buffer.turns().len(), 2);
    assert_ne!(buffer.session().unwrap().native, was, "the old session is left as it was");

    say(&lb, id, "fourth", &opts).await.unwrap();
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(standing(&buffer).last().copied(), Some("heard 2 earlier: fourth"));
}

#[tokio::test]
async fn going_back_to_the_first_message_begins_again() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "first", &opts).await.unwrap();
    say(&lb, id, "second", &opts).await.unwrap();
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
async fn a_waiting_message_can_be_taken_back() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("sleep:600 first")).unwrap();
        line(&mut events, "the first calls a tool", called).await;
        commands.send(message("second")).unwrap();
        let second = line(
            &mut events,
            "the second is written",
            |body| matches!(body, Body::Start { prompt, .. } if prompt == "second"),
        )
        .await;
        commands
            .send(Command::Unsend(second.body.turn().unwrap()))
            .unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Done), Some(Outcome::Stopped)]);
    assert_eq!(answers(&buffer), ["heard 0 earlier: sleep:600 first"]);
    assert!(buffer.turns()[1].delivered.is_none());
}

#[tokio::test]
async fn work_left_running_is_followed_and_begins_a_turn_when_it_ends() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "bg:300 watch", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let tasks = buffer.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!((tasks[0].status, tasks[0].title), (TaskStatus::Done, "ls in the background"));
    assert_eq!(tasks[0].call, Some("toolu_1"));

    let turns = buffer.turns();
    assert_eq!(ends(&buffer), [Some(Outcome::Done), Some(Outcome::Done)]);
    assert_eq!(tasks[0].turn, Some(turns[0].id));
    assert_eq!(turns[1].from, Some(Origin::Task));
    assert!(turns[1].prompt.contains("ls in the background"), "{}", turns[1].prompt);
    assert_eq!(answers(&buffer).last(), Some(&"noticed: ls in the background"));
    assert!(turns[0].end.unwrap().0.ts <= tasks[0].updated, "the turn ended first");

    let results: Vec<&Item> = items(&buffer)
        .into_iter()
        .filter(|item| matches!(item, Item::Result { .. }))
        .collect();
    let printed = Detail::Command {
        command: "ls".into(),
        output: "notes.txt\n\n[exited with code 0]".into(),
        clipped: false,
    };
    assert_eq!(
        results,
        [&Item::Result { call: "toolu_1".into(), ok: true, detail: printed }],
        "the call's result is what the command printed, not word that it was left running"
    );
}

#[tokio::test]
async fn a_picture_a_call_returns_is_kept_beside_the_thread() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "shot please", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let pictures: Vec<(&str, &str)> = items(&buffer)
        .into_iter()
        .filter_map(|item| match item {
            Item::Picture { call, path } => Some((call.as_str(), path.as_str())),
            _ => None,
        })
        .collect();
    let [(call, path)] = pictures[..] else { panic!("one picture: {pictures:?}") };
    assert_eq!(call, "toolu_1");

    let name = path
        .strip_prefix("imports/")
        .expect("it's among the thread's imports");
    let beside = lb.get_file_by_id(id).await.unwrap().parent;
    let siblings = lb.get_children(&beside).await.unwrap();
    let imports = siblings.iter().find(|file| file.name == "imports").unwrap();
    let kept = lb.get_children(&imports.id).await.unwrap();
    let file = kept.iter().find(|file| file.name == name).unwrap();
    let bytes = lb.read_document(file.id).await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
}

#[tokio::test]
async fn a_command_of_claude_codes_own_answers_with_what_it_printed() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "/context", &opts).await.unwrap(), Outcome::Done);
    assert_eq!(say(&lb, id, "hello", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["## Context Usage\n\n12k of 200k", "heard 1 earlier: hello"]);
}

#[tokio::test]
async fn going_back_stops_what_is_running_first() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("first")).unwrap();
        line(&mut events, "the first ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(message("bg:60000 second")).unwrap();
        let second =
            line(&mut events, "the second ends", |body| matches!(body, Body::End { .. })).await;
        commands
            .send(Command::Rewind(second.body.turn().unwrap()))
            .unwrap();
        commands.send(message("second, again")).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(
        standing(&buffer),
        ["heard 0 earlier: first", "heard 1 earlier: second, again"],
        "the message was replaced though work was running behind it"
    );
    let stopped = |task: &lb_rs::model::thread::Task| task.status == TaskStatus::Stopped;
    assert!(buffer.tasks().iter().all(stopped));
}

#[tokio::test]
async fn an_agent_left_running_reports_into_the_turn_that_began_it() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    assert_eq!(say(&lb, id, "agent:300 delegate", &opts).await.unwrap(), Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    let first = buffer.turns()[0].id;
    let about_agent: Vec<(Uuid, Option<&str>, &Item)> = buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { turn, agent, item } => Some((*turn, agent.as_deref(), item)),
            _ => None,
        })
        .filter(|(_, agent, item)| {
            agent.is_some()
                || matches!(item, Item::Subagent { .. })
                || matches!(item, Item::Result { call, .. } if call == "toolu_1a")
        })
        .collect();
    let report = Detail::Text { text: "the report on look around".into(), clipped: false };
    assert_eq!(
        about_agent,
        [
            (
                first,
                None,
                &Item::Subagent {
                    agent: "toolu_1a".into(),
                    title: "look around".into(),
                    prompt: "Look around.".into()
                }
            ),
            (
                first,
                Some("toolu_1a"),
                &Item::Said {
                    text: "the report on look around".into(),
                    model: "claude-fake-1".into()
                }
            ),
            (first, None, &Item::Result { call: "toolu_1a".into(), ok: true, detail: report }),
        ]
    );
    assert_eq!(buffer.tasks()[0].status, TaskStatus::Done);
    assert_eq!(buffer.turns()[1].prompt, "Agent \"look around\" finished");
}

#[tokio::test]
async fn work_left_running_can_be_stopped() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("bg:60000 watch")).unwrap();
        let began = line(&mut events, "the task begins", |body| {
            matches!(body, Body::Task { status: TaskStatus::Running, .. })
        })
        .await;
        let Body::Task { task, .. } = began.body else { unreachable!() };
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::StopTask(task)).unwrap();
        commands.send(Command::Settle).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(buffer.tasks()[0].status, TaskStatus::Stopped);
    assert_eq!(ends(&buffer), [Some(Outcome::Done)], "stopping it begins no turn");
}

#[tokio::test]
async fn closing_stops_the_turn_and_what_it_left_running() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("bg:60000 sleep:60000")).unwrap();
        line(&mut events, "the task begins", |body| matches!(body, Body::Task { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(ends(&buffer), [Some(Outcome::Stopped)]);
    assert_eq!(buffer.tasks()[0].status, TaskStatus::Stopped);
    assert!(interrupted(&buffer));
}

#[tokio::test]
async fn a_thread_is_hosted_once_and_its_lost_turns_are_ended() {
    let Some(opts) = device("mac") else { return };
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    say(&lb, id, "hello", &opts).await.unwrap();

    let (lb, opts) = (&lb, &opts);
    hosted(lb, id, opts, |commands, mut events| async move {
        commands.send(message("sleep:60000")).unwrap();
        line(&mut events, "the turn calls a tool", called).await;

        let (second, taken) = unbounded_channel();
        second.send(message("me too")).unwrap();
        let refused = host(lb, id, opts, taken, |_| {}).await;
        let Err(Error::Thread(why)) = refused else { panic!("hosted twice: {refused:?}") };
        assert!(why.contains("already running"), "{why}");
        assert!(recover(lb, id, "mac").await.unwrap().is_empty(), "a live turn isn't lost");

        commands.send(Command::Close).unwrap();
    })
    .await;

    let mut buffer = read(lb, id).await.unwrap();
    let me = lb.get_account().unwrap().username.clone();
    let orphan = Uuid::new_v4();
    let mut abandoned = buffer.lines().last().unwrap().clone();
    abandoned.id = Uuid::new_v4();
    abandoned.body = Body::Start {
        turn: orphan,
        prompt: "left open".into(),
        checkout: None,
        model: None,
        effort: None,
        permission: None,
        service_tier: None,
        from: None,
    };
    assert_eq!(abandoned.by, me);
    buffer.push(abandoned);
    lb.write_document(id, &buffer.serialize()).await.unwrap();

    assert!(recover(lb, id, "laptop").await.unwrap().is_empty(), "another device's isn't");
    let ended = recover(lb, id, "mac").await.unwrap();
    assert!(matches!(
        ended[..],
        [Line { body: Body::End { turn, outcome: Outcome::Lost, .. }, .. }] if turn == orphan
    ));
    assert_eq!(
        read(lb, id)
            .await
            .unwrap()
            .turn(orphan)
            .unwrap()
            .end
            .unwrap()
            .1,
        Outcome::Lost
    );
    assert!(recover(lb, id, "mac").await.unwrap().is_empty());
}

/// Whether the stand-in wound down on being asked to stop, as it says by leaving a file.
fn interrupted(buffer: &Buffer) -> bool {
    let session = buffer.session().expect("the turn began a session").native;
    std::env::temp_dir()
        .join("fake-claude-sessions")
        .join(format!("{session}.interrupted"))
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

struct Away;

impl Serving for Away {
    fn handle(&self, message: serde_json::Value) -> Option<serde_json::Value> {
        let id = message.get("id")?.clone();
        let path = message.pointer("/params/arguments/path")?.as_str()?;
        let text = format!("read {path}");
        let result = serde_json::json!({"content": [{"type": "text", "text": text}]});
        Some(serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn follow(&self, _link: &str) -> Option<Uuid> {
        None
    }

    fn wants(&self, message: &serde_json::Value) -> Option<Wanted> {
        let path = message.pointer("/params/arguments/path")?.as_str()?;
        let (dir, _) = path.rsplit_once('/')?;
        let read = |path: &str| vec![Access { path: path.into(), write: false }];
        let wanted = Wanted {
            asks: format!("read {path}"),
            grants: read(path),
            folders: read(&format!("{dir}/")),
        };
        (!path.starts_with("/home/")).then_some(wanted)
    }
}

async fn asked(events: &mut UnboundedReceiver<Event>) -> Vec<lb_thread::Approval> {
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

async fn ruled(then: impl Fn(String) -> Command) -> Option<Buffer> {
    let opts = device("mac")?;
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;
    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        commands.send(message("approve")).unwrap();
        let approvals = asked(&mut events).await;
        let [approval] = &approvals[..] else { panic!("one approval: {approvals:?}") };
        assert_eq!(approval.command.as_deref(), Some("git push"));
        assert_eq!(approval.reason.as_deref(), Some("Push the branch"));
        commands.send(then(approval.id.clone())).unwrap();
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;
    let last = events.iter().rev().find_map(|event| match event {
        Event::Approvals(approvals) => Some(approvals.clone()),
        _ => None,
    });
    assert_eq!(last, Some(Vec::new()), "it is no longer asked");
    Some(read(&lb, id).await.unwrap())
}

#[tokio::test]
async fn what_claude_code_asks_to_do_goes_ahead_once_allowed() {
    let allow = |approval| Command::Approve { approval, answer: Answer::Allow };
    let Some(buffer) = ruled(allow).await else { return };
    assert_eq!(answers(&buffer), ["allowed: heard 0 earlier: approve"]);
}

#[tokio::test]
async fn what_claude_code_is_denied_is_declined() {
    let deny = |approval| Command::Approve { approval, answer: Answer::Deny };
    let Some(buffer) = ruled(deny).await else { return };
    assert_eq!(answers(&buffer), ["declined: heard 0 earlier: approve"]);
}

#[tokio::test]
async fn stopping_withdraws_what_claude_code_asked() {
    let Some(buffer) = ruled(|_| Command::Stop).await else { return };
    assert_eq!(ends(&buffer), [Some(Outcome::Stopped)]);
}

#[tokio::test]
async fn a_read_outside_waits_on_the_user_and_goes_ahead_when_they_let_it() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::with(Away));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(message("lockbook:read:/plans/q1.md"))
            .unwrap();
        let approvals = asked(&mut events).await;
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0].asks, "read /plans/q1.md");
        assert_eq!(approvals[0].wider.as_deref(), Some("read /plans/"));
        let approval = approvals[0].id.clone();
        commands
            .send(Command::Approve { approval, answer: Answer::Allow })
            .unwrap();
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["lockbook said: read /plans/q1.md"]);
    assert_eq!(ends(&buffer), [Some(Outcome::Done)]);
    let granted = buffer.lines().any(
        |line| matches!(&line.body, Body::Grant { path, write: false } if path == "/plans/q1.md"),
    );
    assert!(granted, "the grant is kept in the thread");
}

#[tokio::test]
async fn a_read_the_user_refuses_is_refused() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::with(Away));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(message("lockbook:read:/plans/q1.md"))
            .unwrap();
        let approval = asked(&mut events).await[0].id.clone();
        commands
            .send(Command::Approve { approval, answer: Answer::Deny })
            .unwrap();
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    let refused = "lockbook said: the user denied your request to read /plans/q1.md";
    assert_eq!(answers(&buffer), [refused]);
    assert!(
        !buffer
            .lines()
            .any(|line| matches!(line.body, Body::Grant { .. }))
    );
}

#[tokio::test]
async fn a_read_inside_is_not_held() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::with(Away));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let outcome = say(&lb, id, "lockbook:read:/home/todo.md", &opts)
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Done);
    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["lockbook said: read /home/todo.md"]);
}

#[tokio::test]
async fn a_held_read_the_agent_gives_up_on_stops_being_asked() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::with(Away));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(message("mcp-timeout:1 lockbook:read:/plans/q1.md"))
            .unwrap();
        asked(&mut events).await;
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["lockbook said: timed out"]);
    let last = events.iter().rev().find_map(|event| match event {
        Event::Approvals(approvals) => Some(approvals.clone()),
        _ => None,
    });
    assert_eq!(last, Some(Vec::new()), "the question is taken down");
    assert!(
        !buffer
            .lines()
            .any(|line| matches!(line.body, Body::Grant { .. }))
    );
}

#[tokio::test]
async fn a_read_the_user_takes_a_while_over_is_handed_to_request_access() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::with(Away));
    opts.hold = Duration::from_millis(300);
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    let events = hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(message("lockbook:read:/plans/q1.md"))
            .unwrap();
        asked(&mut events).await;
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    let told = "lockbook said: the user hasn't answered your request to read /plans/q1.md. If you still need it, call request_access with path /plans/q1.md and a reason. Then end your turn and wait for their answer.";
    assert_eq!(answers(&buffer), [told]);
    let last = events.iter().rev().find_map(|event| match event {
        Event::Approvals(approvals) => Some(approvals.clone()),
        _ => None,
    });
    assert_eq!(last, Some(Vec::new()), "the held question is taken down");
}

#[tokio::test]
async fn letting_a_read_into_its_folder_grants_the_folder() {
    let Some(mut opts) = device("mac") else { return };
    opts.serve = Some(Serve::with(Away));
    let lb = test_core_with_account().await;
    let id = thread(&lb).await;

    hosted(&lb, id, &opts, |commands, mut events| async move {
        commands
            .send(message("lockbook:read:/plans/q1.md"))
            .unwrap();
        let approval = asked(&mut events).await[0].id.clone();
        commands
            .send(Command::Approve { approval, answer: Answer::AllowWider })
            .unwrap();
        line(&mut events, "the turn ends", |body| matches!(body, Body::End { .. })).await;
        commands.send(Command::Close).unwrap();
    })
    .await;

    let buffer = read(&lb, id).await.unwrap();
    assert_eq!(answers(&buffer), ["lockbook said: read /plans/q1.md"]);
    let grants: Vec<&Body> = buffer
        .lines()
        .map(|line| &line.body)
        .filter(|body| matches!(body, Body::Grant { .. }))
        .collect();
    assert_eq!(grants, [&Body::Grant { path: "/plans/".into(), write: false }]);
}
