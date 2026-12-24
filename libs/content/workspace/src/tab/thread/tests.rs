use std::time::{Duration, Instant};

use egui::pos2;
use lb_rs::model::thread::{Body, Detail, Item, Line, TaskKind};

use super::*;
use crate::tab::{ContentState, TabContent};
use crate::test_utils::ws::TestWs;

const DIR: &str = "/Users/dev/lockbook";

fn line(ts: i64, by: &str, body: Body) -> Line {
    Line { id: Uuid::new_v4(), ts, by: by.into(), device: format!("{by}-mac"), body }
}

fn ask(turn: Uuid, prompt: &str) -> Body {
    Body::Start {
        turn,
        prompt: prompt.into(),
        checkout: None,
        model: None,
        effort: None,
        permission: None,
        from: None,
    }
}

fn task(turn: Uuid, call: &str, runs: TaskKind, title: &str, status: TaskStatus) -> Body {
    Body::Task {
        task: format!("task-{call}"),
        turn: Some(turn),
        call: Some(call.into()),
        runs,
        title: title.into(),
        status,
        summary: None,
    }
}

fn said(text: &str) -> Item {
    Item::Said { text: text.into(), model: "claude-sonnet-5-5".into() }
}

fn call(id: &str, name: &str, title: &str) -> Item {
    Item::call(id, name, title)
}

fn result(id: &str, detail: Detail) -> Item {
    Item::Result { call: id.into(), ok: true, detail }
}

/// Travis's thread: a finished turn, and one underway.
fn sample(now: i64) -> (Buffer, Uuid) {
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    let began = now - 20 * 60 * 1000;
    let diff = Detail::Diff {
        path: "libs/lb/lb-thread/src/lib.rs".into(),
        added: 6,
        removed: 3,
        patch: String::new(),
        clipped: false,
    };
    let ran = Detail::Command {
        command: "cargo test -p lb-thread".into(),
        output: "test result: ok".into(),
        clipped: false,
    };
    let done = [
        Item::Thought { text: "Both devices write a claim line, then each checks whether its own came first. The check uses the timestamp each machine wrote, so two clocks a few seconds apart can each see themselves as first.".into() },
        call("a", "Read", "libs/lb/lb-thread/src/lib.rs"),
        result("a", Detail::None),
        said("The server already fixes the order the lines arrive in, so I'll compare positions instead of clocks."),
        call("b", "Edit", "libs/lb/lb-thread/src/lib.rs"),
        result("b", diff),
        call("c", "Bash", "cargo test -p lb-thread"),
        result("c", ran),
        said("The claim compared clocks from two machines, so a slow clock could win late. It now uses the order the server received the lines.\n\n- `lib.rs` picks the winner by position, not timestamp\n- the two-device test now passes 50 runs in a row"),
    ];
    let underway = [
        Item::Thought { text: "The Android client syncs on a timer and on app foreground. I need to see whether either path claims anything before it pulls.".into() },
        call("d", "Grep", "fn sync"),
        result("d", Detail::None),
        call("e", "Read", "clients/android/app/src/main/java/app/lockbook/model/SyncModel.kt"),
    ];
    let session =
        Body::Session { harness: "claude_code".into(), native: "s".into(), cwd: DIR.into() };
    let mut lines = vec![
        line(
            began,
            "travis",
            ask(
                first,
                "Two devices claiming the thread at once both think they won. Find out why and \
                 fix it.",
            ),
        ),
        line(began + 400, "travis", Body::Delivered { turn: first }),
        line(began + 1_000, "travis", session),
    ];
    let item = |turn, at, item| line(at, "travis", Body::Item { turn, agent: None, item });
    lines.extend(
        done.into_iter()
            .map(|done| item(first, began + 30_000, done)),
    );
    lines.push(line(
        began + 72_000,
        "travis",
        Body::End { turn: first, outcome: Outcome::Done, detail: None },
    ));
    lines.push(line(
        now - 12_000,
        "travis",
        ask(second, "Does the same race exist in the Android client's sync loop?"),
    ));
    lines.push(line(now - 11_800, "travis", Body::Delivered { turn: second }));
    lines.extend(
        underway
            .into_iter()
            .map(|doing| item(second, now - 4_000, doing)),
    );
    let mut buffer = Buffer::default();
    for line in lines {
        buffer.push(line);
    }
    (buffer, second)
}

/// A workspace with a thread of `lines` open, its turns run by the stand-in for Claude Code
/// that lb-thread's tests use. `None`, having said so, where there's no python for it.
fn open(lines: &Buffer) -> Option<(TestWs, Uuid)> {
    let python = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !python.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: the stand-in for Claude Code needs python3");
        return None;
    }
    let mut t = TestWs::new();
    let id = t.doc("pairing.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);

    let dir = std::env::temp_dir().join(format!("lb-thread-tab-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let thread = thread(&mut t);
    thread.set_harness_cli(
        Harness::ClaudeCode,
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_claude.py"),
    );
    thread.set_harness_cli(
        Harness::Codex,
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_codex.py"),
    );
    thread.set_harness_cli(
        Harness::Antigravity,
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_agy.py"),
    );
    thread.sessions = Some(std::env::temp_dir().join("fake-claude-sessions/projects"));
    thread.prefs = ThreadPrefs { dir: Some(dir), ..Default::default() };
    Some((t, id))
}

/// The thread in the current tab, once it has loaded.
fn opened(t: &mut TestWs) -> Option<&mut Thread> {
    match &mut t.ws.current_tab_mut()?.content {
        ContentState::Open(TabContent::Thread(thread)) => Some(thread),
        _ => None,
    }
}

fn thread(t: &mut TestWs) -> &mut Thread {
    opened(t).expect("a thread opens as a thread")
}

/// Frames until `done` says so of the thread in the current tab, which may be loading yet.
fn until(t: &mut TestWs, what: &str, done: impl Fn(&mut Thread) -> bool) {
    let started = Instant::now();
    loop {
        t.frame();
        if opened(t).is_some_and(&done) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn ended(thread: &Thread) -> Vec<Option<Outcome>> {
    let outcome = |row: &Row| row.view.ended.as_ref().map(|end| end.outcome);
    thread.rows.iter().map(outcome).collect()
}

fn all_ended(thread: &Thread, turns: usize) -> bool {
    thread.rows.len() == turns && thread.rows.iter().all(|row| row.view.ended.is_some())
}

fn set_trace_open(thread: &mut Thread, row_idx: usize, open: bool) {
    let key = thread.rows[row_idx].view.id.into_bytes();
    if thread.machine.is_trace_open(key) != open {
        thread.apply_machine(machine::Action::ToggleFold(key));
    }
}

#[test]
fn a_message_runs_a_turn_and_its_answer_arrives() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("hello".into());
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    t.idle(id);

    // what the turn wrote and what the document holds are the same lines, each once
    let saved = Buffer::new(&t.ws.core.read_document(id).unwrap());
    let thread = thread(&mut t);
    assert_eq!(thread.error, None);
    assert_eq!(ended(thread), [Some(Outcome::Done)]);
    assert!(thread.rows[0].view.answer.starts_with("heard 0 earlier"));
    assert!(thread.rows[0].view.delivered.is_some());
    assert_eq!(thread.buffer.lines().count(), saved.lines().count());
    assert!(thread.run.is_some(), "the session stays up");
    assert!(!thread.working());
}

fn key(key: egui::Key) -> egui::Event {
    let modifiers = egui::Modifiers::NONE;
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

#[test]
fn the_message_box_takes_keys_as_claude_code_does() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.frame();
    t.frame();
    t.frame_with(vec![egui::Event::Text("hello".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    let thread_now = thread(&mut t);
    assert_eq!(thread_now.draft(), "");
    assert_eq!(
        thread_now.rows.len() + thread_now.sending.len(),
        1,
        "the message shows from the moment it's sent"
    );
    until(&mut t, "the first ends", |thread| all_ended(thread, 1));
    assert!(thread(&mut t).sending.is_empty());

    t.frame_with(vec![key(egui::Key::ArrowUp)]);
    assert_eq!(thread(&mut t).draft(), "hello", "up brings back what was sent");
    t.frame_with(vec![key(egui::Key::ArrowDown)]);
    assert_eq!(thread(&mut t).draft(), "");

    t.frame_with(vec![egui::Event::Text("sleep:20000 long".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the second is underway", |thread| {
        thread
            .rows
            .get(1)
            .is_some_and(|row| !row.view.steps.is_empty())
    });
    t.frame_with(vec![key(egui::Key::Escape)]);
    until(&mut t, "the second ends", |thread| all_ended(thread, 2));
    assert_eq!(ended(thread(&mut t)), [Some(Outcome::Done), Some(Outcome::Stopped)]);
}

#[test]
fn a_message_no_session_took_returns_to_the_box() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    let locks = std::env::temp_dir().join("lockbook-threads");
    std::fs::create_dir_all(&locks).unwrap();
    let held = std::fs::File::create(locks.join(format!("{id}.lock"))).unwrap();
    held.lock().unwrap();

    thread(&mut t).send("hello".into());
    until(&mut t, "the session gives up", |thread| thread.run.is_none());
    let thread = thread(&mut t);
    assert!(thread.error.is_some());
    assert!(thread.rows.is_empty() && thread.sending.is_empty());
    assert_eq!(thread.draft(), "hello");
}

#[test]
fn a_turn_that_began_no_session_leaves_the_folder_to_choose() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    let dir = thread(&mut t).prefs.dir.replace("/nowhere".into());
    thread(&mut t).send("hello".into());
    until(&mut t, "the session gives up", |thread| thread.run.is_none());
    thread(&mut t).prefs.dir = dir;
    thread(&mut t).send("hello".into());
    until(&mut t, "the turn ends", |thread| all_ended(thread, 2));
    assert_eq!(ended(thread(&mut t)), [Some(Outcome::Failed), Some(Outcome::Done)]);
}

#[test]
fn a_command_of_claude_codes_own_is_answered_with_what_it_printed() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("/context".into());
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    let thread = thread(&mut t);
    assert!(thread.rows[0].view.answer.starts_with("## Context Usage"));
    assert!(thread.rows[0].view.delivered.is_some());
}

#[test]
fn a_message_with_markup_gets_a_plate_as_wide_as_its_line() {
    let turn = Uuid::new_v4();
    let mut buffer = Buffer::default();
    let prompt = "Run `seq 1 60` with Bash, then reply with the single word done.";
    buffer.push(line(0, "travis", ask(turn, prompt)));
    buffer.push(line(1, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));
    let Some((mut t, _)) = open(&buffer) else { return };
    t.frame();
    t.frame();
    let wide = {
        let fragments = &thread(&mut t).rows[0].prompt.renderer.fragments;
        let left = fragments.iter().map(|f| f.rect.left()).reduce(f32::min);
        let right = fragments.iter().map(|f| f.rect.right()).reduce(f32::max);
        match (left, right) {
            (Some(left), Some(right)) => right - left,
            _ => 0.0,
        }
    };
    assert!(wide > 200.0, "the plate would stop {wide} points in, at the first run of the line");
}

#[test]
fn a_picture_in_the_message_box_shows_small() {
    use crate::tab::markdown_editor::widget::utils::wrap_layout::FragmentContent;
    use crate::widgets::image_cache::encode_png as png;
    use lb_rs::model::file_metadata::FileType;

    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    let root = t.ws.core.get_root().unwrap().id;
    let shot =
        t.ws.create_file_at(root, "shot.png", FileType::Document, false)
            .unwrap();
    let picture = egui::ColorImage::filled([300, 600], egui::Color32::RED);
    t.ws.core
        .write_document(shot.id, &png(&picture).unwrap())
        .unwrap();
    thread(&mut t).write("![shot](shot.png)");

    let drawn = |thread: &Thread| {
        let fragments = thread.composer.renderer.fragments.iter();
        let mut embeds = fragments.filter(|f| matches!(f.content, FragmentContent::Embed { .. }));
        embeds.next().map(|f| f.rect)
    };
    until(&mut t, "the picture shows in its own shape", |thread| {
        drawn(thread).is_some_and(|rect| (rect.height() / rect.width() - 2.0).abs() < 0.05)
    });
    let rect = drawn(thread(&mut t)).unwrap();
    assert!(rect.height() <= COMPOSER_IMAGE, "{rect:?}");
}

#[test]
fn a_picture_a_call_returns_shows_under_the_call() {
    use crate::tab::markdown_editor::widget::utils::wrap_layout::FragmentContent;

    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("shot please".into());
    until(&mut t, "the turn ends", |thread| ended(thread) == [Some(Outcome::Done)]);
    set_trace_open(thread(&mut t), 0, true);

    let drawn = |thread: &Thread| {
        let shots = thread.rows[0].shots.values().next()?;
        let fragments = shots.renderer.fragments.iter();
        let mut embeds = fragments.filter(|f| matches!(f.content, FragmentContent::Embed { .. }));
        embeds.next().map(|f| f.rect)
    };
    until(&mut t, "the picture shows in its own shape", |thread| {
        drawn(thread).is_some_and(|rect| (rect.width() / rect.height() - 2.0).abs() < 0.05)
    });
    let rect = drawn(thread(&mut t)).unwrap();
    assert!(rect.height() <= SHOT_IMAGE, "{rect:?}");
}

#[test]
fn a_message_is_sent_as_typed_less_the_blank_lines_around_it() {
    assert_eq!(message("\n \n    indented\r\n\tline2\n\n"), "    indented\n\tline2");
    assert_eq!(message("  hello  "), "  hello");
}

#[test]
fn a_queued_message_can_be_sent_now_or_removed() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:20000 first".into());
    until(&mut t, "the first is underway", |thread| {
        thread
            .rows
            .first()
            .is_some_and(|row| !row.view.steps.is_empty())
    });
    thread(&mut t).send("second".into());
    thread(&mut t).send("third".into());
    until(&mut t, "both are written", |thread| thread.rows.len() == 3);
    let third = thread(&mut t).rows[2].view.id;
    thread(&mut t).tell(Command::Unsend(third));
    until(&mut t, "the third is taken back", |thread| thread.rows[2].view.ended.is_some());
    thread(&mut t).tell(Command::SendNow(None));
    until(&mut t, "all end", |thread| all_ended(thread, 3));

    let thread = thread(&mut t);
    assert_eq!(
        ended(thread),
        [Some(Outcome::Steered), Some(Outcome::Done), Some(Outcome::Stopped)]
    );
    assert!(thread.rows[1].view.answer.ends_with(": second"));
    assert!(thread.rows[2].view.delivered.is_none());
}

#[test]
fn editing_a_message_replaces_it_and_what_followed() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("first".into());
    until(&mut t, "the first ends", |thread| all_ended(thread, 1));
    thread(&mut t).send("second".into());
    until(&mut t, "the second ends", |thread| all_ended(thread, 2));
    thread(&mut t).send("third".into());
    until(&mut t, "the third ends", |thread| all_ended(thread, 3));

    let second = thread(&mut t).rows[1].view.id;
    thread(&mut t).composer.set_text("half a thought");
    thread(&mut t).edit(second);
    assert_eq!(thread(&mut t).draft(), "half a thought");
    t.frame();
    let chat = thread(&mut t);
    let edit = chat.editing.as_ref().unwrap();
    assert!(chat.rows[1].area.contains_rect(edit.rect));
    assert_eq!(chat.text_rect, edit.rect);
    assert_eq!(edit.field.renderer.buffer.current.text, "second");
    act(&mut t, vec![key(egui::Key::Escape)]);
    let chat = thread(&mut t);
    assert!(chat.editing.is_none());
    assert_eq!(chat.draft(), "half a thought", "cancel keeps the composer draft");
    chat.edit(second);
    t.frame();
    act(&mut t, vec![egui::Event::Text(", again".into())]);
    let chat = thread(&mut t);
    assert_eq!(
        chat.editing
            .as_ref()
            .unwrap()
            .field
            .renderer
            .buffer
            .current
            .text,
        "second, again"
    );
    act(&mut t, vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).draft(), "half a thought", "saving keeps the composer draft");
    until(&mut t, "the edit is answered", |thread| {
        all_ended(thread, 2) && thread.rows[1].view.id != second
    });
    t.idle(id);

    let thread = thread(&mut t);
    assert!(thread.editing.is_none());
    assert_eq!(thread.rows[0].view.answer, "heard 0 earlier: first");
    assert_eq!(thread.rows[1].view.answer, "heard 1 earlier: second, again");
}

#[test]
fn a_message_sent_during_my_turn_is_taken_into_it() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:300 first".into());
    thread(&mut t).send("second".into());
    until(&mut t, "the second is written", |thread| thread.rows.len() == 2);
    let now = chrono::Local::now().timestamp_millis();
    let thread = thread(&mut t);
    let second = thread.state(&thread.rows[1].view, now);
    assert!(second == State::Sent || thread.rows[1].view.delivered.is_some());

    until(&mut t, "both turns end", |thread| all_ended(thread, 2));
    let thread = self::thread(&mut t);
    assert_eq!(ended(thread), [Some(Outcome::Steered), Some(Outcome::Done)]);
    assert_eq!(thread.rows[1].view.answer, "heard 0 earlier: sleep:300 first + second");
}

#[test]
fn stop_ends_my_turn_and_what_waited_behind_it() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:20000".into());
    thread(&mut t).send("never read".into());
    until(&mut t, "the turn is underway", |thread| {
        thread.rows.len() == 2 && thread.rows[0].view.delivered.is_some()
    });
    thread(&mut t).tell(Command::Stop);
    until(&mut t, "the turns end", |thread| all_ended(thread, 2));

    assert_eq!(ended(thread(&mut t)), [Some(Outcome::Stopped), Some(Outcome::Stopped)]);
}

#[test]
fn work_left_running_shows_until_it_ends_and_can_be_stopped() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("bg:60000 watch".into());
    until(&mut t, "the turn ends with its task running", |thread| {
        all_ended(thread, 1) && thread.tasks.len() == 1
    });
    let thread = thread(&mut t);
    assert_eq!(thread.tasks[0].status, TaskStatus::Running);
    assert!(thread.working(), "a task behind the thread keeps it working");
    let lb_thread::render::Step::Tool(tool) = &thread.rows[0].view.steps[1] else {
        panic!("not a tool: {:?}", thread.rows[0].view.steps)
    };
    assert!(tool.behind());

    let task = thread.tasks[0].id.clone();
    thread.tell(Command::StopTask(task));
    until(&mut t, "the task stops", |thread| thread.tasks[0].status == TaskStatus::Stopped);
    assert!(!self::thread(&mut t).working());
}

#[test]
fn a_turn_claude_code_begins_itself_reads_as_its_own() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("bg:200 watch".into());
    until(&mut t, "the task's turn ends", |thread| all_ended(thread, 2));
    let thread = thread(&mut t);
    assert!(!thread.rows[0].view.from_task && thread.rows[1].view.from_task);
    assert_eq!(thread.rows[1].view.answer, "noticed: ls in the background");
    assert_eq!(thread.tasks[0].status, TaskStatus::Done);
}

#[test]
fn a_turn_left_open_by_a_session_that_went_away_is_ended_on_opening() {
    let now = chrono::Local::now().timestamp_millis();
    let mut t = TestWs::new();
    let me = t.ws.core.get_account().unwrap().username.clone();
    let device = lb_thread::device_name();
    let turn = Uuid::new_v4();
    let mine = |body| Line {
        id: Uuid::new_v4(),
        ts: now - 60_000,
        by: me.clone(),
        device: device.clone(),
        body,
    };
    let mut lines = Buffer::default();
    lines.push(mine(Body::Session {
        harness: "claude_code".into(),
        native: "gone".into(),
        cwd: DIR.into(),
    }));
    lines.push(mine(ask(turn, "left open")));
    lines.push(mine(task(turn, "a", TaskKind::Command, "cargo watch", TaskStatus::Running)));
    let id = t.doc("left.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    until(&mut t, "the turn is ended", |thread| all_ended(thread, 1));

    let thread = thread(&mut t);
    assert_eq!(ended(thread), [Some(Outcome::Lost)]);
    assert_eq!(thread.tasks[0].status, TaskStatus::Lost);
    assert!(thread.run.is_none());
}

#[test]
fn a_turn_folds_when_it_ends_unless_user_explicitly_toggled_it() {
    let now = chrono::Local::now().timestamp_millis();
    // a finished turn, and one underway on its host's device
    let (lines, underway) = sample(now);
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    let open = |thread: &Thread, at: usize| thread.rows[at].trace != Rect::NOTHING;
    let thread = thread(&mut t);
    assert!(!open(thread, 0), "a turn that ended unseen arrives folded");
    assert!(open(thread, 1), "a turn underway shows its work");

    // When the turn ends Done without an explicit user toggle, it folds deterministically
    // regardless of where the pointer sits (no pointer-hover lingering heuristic).
    let over = thread.rows[1].trace.center();
    let end = Body::End { turn: underway, outcome: Outcome::Done, detail: None };
    let mut ended = thread.buffer.clone();
    ended.push(line(now, "travis", end));
    t.frame_with(vec![egui::Event::PointerMoved(over)]);
    self::thread(&mut t).reload(&ended.serialize());
    t.frame();
    t.frame();
    assert!(!open(self::thread(&mut t), 1), "a done turn folds once when it ends");

    // Once the user explicitly toggles the fold open, reloads and pointer moves never override it.
    set_trace_open(self::thread(&mut t), 1, true);
    t.frame();
    assert!(open(self::thread(&mut t), 1), "explicit user toggle opens the trace");
    t.frame_with(vec![egui::Event::PointerMoved(pos2(2.0, 2.0))]);
    self::thread(&mut t).reload(&ended.serialize());
    t.frame();
    assert!(open(self::thread(&mut t), 1), "user fold sovereignty survives reload and pointer move");
}

#[test]
fn a_thread_hosted_elsewhere_is_read_here_and_continued_by_forking() {
    let now = chrono::Local::now().timestamp_millis();
    let (mut lines, underway) = sample(now);
    lines.push(line(
        now,
        "travis",
        Body::End { turn: underway, outcome: Outcome::Done, detail: None },
    ));
    let Some((mut t, id)) = open(&lines) else { return };
    assert!(
        matches!(thread(&mut t).host(), Host::Elsewhere { ref device, .. } if device == "travis-mac")
    );

    // a message can't be sent to someone else's session, even by a caller that tries
    thread(&mut t).send("me too".into());
    until(&mut t, "the send is refused", |thread| thread.run.is_none() && thread.error.is_some());
    assert!(
        thread(&mut t)
            .error
            .as_ref()
            .is_some_and(|why| why.contains("Fork"))
    );
    assert_eq!(thread(&mut t).rows.len(), 2);

    let prefs = ThreadPrefs { harness: Some("codex".into()), ..Default::default() };
    thread(&mut t).fork(Some(prefs.clone()));
    until(&mut t, "the fork opens", |thread| thread.id != id);
    assert_eq!(thread(&mut t).prefs.harness, prefs.harness);
    let forked = thread(&mut t);
    assert_eq!(forked.host(), Host::Nobody);
    assert_eq!(forked.forked_from, Some((id, Some("pairing".into()))));
    assert!(forked.rows.is_empty());

    // the fork's first turn is this device's own session, told the record
    let dir = std::env::temp_dir().join(format!("lb-thread-tab-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    forked.set_harness_cli(
        Harness::ClaudeCode,
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_claude.py"),
    );
    forked.prefs = ThreadPrefs { dir: Some(dir), ..Default::default() };
    forked.send("go on".into());
    until(&mut t, "the fork's turn ends", |thread| all_ended(thread, 1));
    let forked = thread(&mut t);
    assert_eq!(forked.error, None);
    assert_eq!(forked.host(), Host::Here);
    assert_eq!(forked.rows[0].view.answer, "heard 0 earlier with a record: go on");
}

fn anthropic(said: &str) -> String {
    use serde_json::json;
    use std::io::{Read, Write};
    const LISTING: &str = r#"{"data":[
        {"id":"claude-test-2","capabilities":{"effort":{"low":{"supported":true}}}},
        {"id":"claude-test-1"},{"id":"claude-other-1"}]}"#;
    let sse = |events: &[serde_json::Value]| -> String {
        let events = events.iter().map(|event| format!("data: {event}\n\n"));
        events
            .chain(["data: {\"type\":\"message_stop\"}\n\n".to_string()])
            .collect()
    };
    let block = |block: serde_json::Value, delta: serde_json::Value| {
        [
            json!({ "type": "content_block_start", "index": 0, "content_block": block }),
            json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
        ]
    };
    let call = sse(&block(
        json!({ "type": "tool_use", "id": "c1", "name": "list" }),
        json!({ "type": "input_json_delta", "partial_json": "{}" }),
    ));
    let reply =
        sse(&block(json!({ "type": "text" }), json!({ "type": "text_delta", "text": said })));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut sock in listener.incoming().flatten() {
            let (mut asked, mut chunk) = (Vec::new(), [0u8; 4096]);
            let whole = |asked: &[u8]| {
                let Some(head) = asked.windows(4).position(|w| w == b"\r\n\r\n") else {
                    return false;
                };
                let headers = String::from_utf8_lossy(&asked[..head]).to_lowercase();
                let length = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"));
                let length = length.map_or(0, |l| l.trim().parse::<usize>().unwrap());
                asked.len() >= head + 4 + length
            };
            while !whole(&asked) {
                match sock.read(&mut chunk) {
                    Ok(read @ 1..) => asked.extend_from_slice(&chunk[..read]),
                    _ => break,
                }
            }
            let asked = String::from_utf8_lossy(&asked);
            let answered = asked.contains("\"tool_result\"");
            let status = if asked.contains("sk-wrong") { "401 Unauthorized" } else { "200 OK" };
            let (kind, body) = match (asked.starts_with("GET"), answered) {
                (true, _) => ("application/json", LISTING),
                (false, false) => ("text/event-stream", call.as_str()),
                (false, true) => ("text/event-stream", reply.as_str()),
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close");
            let _ = sock.write_all(format!("{head}\r\n\r\n{body}").as_bytes());
        }
    });
    base_url
}

#[test]
fn lockbooks_agent_asks_for_a_key_and_answers_with_it() {
    let base_url = anthropic("the notes say so");
    let mut t = TestWs::new();
    let file = serde_json::json!({ "kind": "anthropic", "base_url": base_url, "model": "claude-test-2", "api_key": "" });
    let provider = "/.agent/providers/anthropic.json";
    let provider = t.ws.core.create_at_path(provider).unwrap().id;
    let file = file.to_string();
    t.ws.core.write_document(provider, file.as_bytes()).unwrap();
    let id = t.doc("research.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);
    thread(&mut t).set_harness_cli(Harness::ClaudeCode, "nowhere");
    thread(&mut t).set_harness_cli(Harness::Codex, "nowhere");
    thread(&mut t).set_harness_cli(Harness::Antigravity, "nowhere");

    until(&mut t, "models are looked for", |thread| thread.keyless || !thread.models.is_empty());
    assert!(!thread(&mut t).keyed);
    if !thread(&mut t).keyless {
        thread(&mut t).keying = true;
    }
    t.frame_with(vec![egui::Event::Text("sk-wrong".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the key is refused", |thread| thread.error.is_some());
    assert!(thread(&mut t).keyless || thread(&mut t).keying);
    let typed = t.frame_with(vec![egui::Event::Text("sk-test".into())]);
    assert!(typed.text_interaction_rect.is_some() && typed.markdown_editor_text_updated);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).draft(), "");
    until(&mut t, "the key is taken", |thread| thread.keyed);
    let keyed = thread(&mut t);
    assert_eq!(keyed.error, None);
    assert!(!keyed.keying);
    assert!(keyed.rows.is_empty() && keyed.sending.is_empty());
    let offered: Vec<&str> = keyed.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(offered[..2], ["claude-test-2", "claude-other-1"]);
    let kept = String::from_utf8(t.ws.core.read_document(provider).unwrap()).unwrap();
    assert!(kept.contains("sk-test") && kept.contains(&base_url));

    t.frame_with(vec![egui::Event::Text("what do the notes say?".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    let thread = thread(&mut t);
    assert_eq!(thread.error, None);
    assert_eq!(ended(thread), [Some(Outcome::Done)]);
    assert_eq!(thread.rows[0].view.answer, "the notes say so");
    let listed = |step: &render::Step| matches!(step, render::Step::Tool(tool) if !tool.failed);
    assert!(thread.rows[0].view.steps.iter().any(listed), "the call it made shows");
    let session = thread.buffer.session();
    assert!(session.is_some_and(|session| session.harness == lb_chat::HARNESS));
    assert_eq!(thread.host(), Host::Here);
    assert!(thread.focused_field().is_some());
}

#[test]
fn a_thread_lockbooks_agent_runs_takes_messages_on_any_device() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let session =
        Body::Session { harness: lb_chat::HARNESS.into(), native: String::new(), cwd: "/".into() };
    let mut lines = Buffer::default();
    lines.push(line(now, "travis", session));
    lines.push(line(now, "travis", ask(turn, "what's due?")));
    lines.push(line(now, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));
    let Some((mut t, _)) = open(&lines) else { return };
    let thread = thread(&mut t);
    assert!(thread.lockbook());
    assert_eq!(thread.host(), Host::Here);

    thread.prefs = ThreadPrefs { model: Some("opus".into()), ..Default::default() };
    assert!(thread.settings().model.is_none(), "a model chosen for Claude Code isn't asked for");
    let harness = Some(lb_chat::HARNESS.to_string());
    let chosen = ThreadPrefs { harness, model: Some("claude-test-2".into()), ..Default::default() };
    thread.prefs = chosen.clone();
    assert!(thread.settings() == chosen);
}

fn asking(me: &str, by: &str, ok: bool, ended: bool) -> Buffer {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let session =
        Body::Session { harness: lb_chat::HARNESS.into(), native: String::new(), cwd: "/".into() };
    let args = serde_json::json!({ "path": "/elsewhere/", "reason": "to compare the plans" });
    let asked = Item::Call {
        call: "c1".into(),
        name: "request_access".into(),
        title: "/elsewhere/".into(),
        args,
        served: false,
        echo: serde_json::Value::Null,
    };
    let answered = Item::Result { call: "c1".into(), ok, detail: Detail::None };
    let mut lines = Buffer::default();
    lines.push(line(now, me, session));
    lines.push(line(now, by, ask(turn, "compare the plans")));
    lines.push(line(now, by, Body::Item { turn, agent: None, item: asked }));
    lines.push(line(now, by, Body::Item { turn, agent: None, item: answered }));
    if ended {
        lines.push(line(now, by, Body::End { turn, outcome: Outcome::Done, detail: None }));
    }
    lines
}

#[test]
fn access_the_agent_asks_for_is_the_users_to_give() {
    let mut t = TestWs::new();
    let me = t.ws.core.get_account().unwrap().username.clone();
    let open = |t: &mut TestWs, name: &str, lines: Buffer| {
        let id = t.doc(name, &String::from_utf8(lines.serialize()).unwrap());
        t.ws.open_file(id, true, true);
        t.idle(id);
    };

    open(&mut t, "refused.thread", asking(&me, &me, false, true));
    assert_eq!(thread(&mut t).asking, None);
    open(&mut t, "theirs.thread", asking(&me, "travis", true, true));
    assert_eq!(thread(&mut t).asking, None);

    let asked =
        Asking { path: "/elsewhere/".into(), reason: "to compare the plans".into(), write: false };
    open(&mut t, "running.thread", asking(&me, &me, true, false));
    t.frame();
    assert_eq!(thread(&mut t).asking, Some(asked.clone()), "asked while the turn runs");

    open(&mut t, "asked.thread", asking(&me, &me, true, true));
    t.frame();
    assert_eq!(thread(&mut t).asking, Some(asked));

    thread(&mut t).answer(true);
    let granted = |thread: &mut Thread| {
        let grant = Body::Grant { path: "/elsewhere/".into(), write: false };
        thread.buffer.lines().any(|line| line.body == grant)
    };
    until(&mut t, "the grant is written", granted);
    let thread = thread(&mut t);
    assert_eq!(thread.asking, None);
    let told = |row: &Row| row.view.prompt == "Go ahead: you can read /elsewhere/.";
    assert!(thread.rows.iter().chain(&thread.sending).any(told));
}

#[test]
fn a_link_in_an_answer_opens_when_clicked() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(now - 2000, "travis", ask(turn, "where is the pull request?")));
    let item = said("It is up: [the pull request](https://example.com/pull/1).");
    lines.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item }));
    let end = Body::End { turn, outcome: Outcome::Done, detail: None };
    lines.push(line(now, "travis", end));
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    let link = thread(&mut t).rows[0]
        .answer
        .renderer
        .interaction_rects
        .values()
        .flatten()
        .next()
        .expect("the answer draws its link")
        .center();
    let button = |pressed| egui::Event::PointerButton {
        pos: link,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(link)]);
    t.frame_with(vec![button(true)]);
    t.frame_with(vec![button(false)]);
    t.frame();
    assert_eq!(t.opened_urls, ["https://example.com/pull/1"]);
}

#[test]
fn an_answer_can_be_selected() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(now - 2000, "travis", ask(turn, "what did you find?")));
    let item = said("The claim was written twice.");
    lines.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item }));
    let end = Body::End { turn, outcome: Outcome::Done, detail: None };
    lines.push(line(now, "travis", end));
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    let fragments = &thread(&mut t).rows[0].answer.renderer.fragments;
    let first = fragments.first().expect("the answer draws").rect;
    let last = fragments.last().unwrap().rect;
    let (from, to) = (first.left_center(), last.right_center() + egui::vec2(4.0, 0.0));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(from)]);
    t.frame_with(vec![button(from, true)]);
    t.frame_with(vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
    t.frame_with(vec![egui::Event::PointerMoved(to)]);
    t.frame_with(vec![button(to, false)]);
    t.frame();
    t.frame();

    let reader = &thread(&mut t).rows[0].answer;
    let selection = reader.renderer.buffer.current.selection;
    assert_eq!(&reader.renderer.buffer[selection], "The claim was written twice.");
    assert_eq!(reader.renderer.buffer.current.text, "The claim was written twice.");

    t.frame_with(vec![egui::Event::Text("x".into())]);
    t.frame();
    let thread = thread(&mut t);
    assert_eq!(thread.rows[0].answer.renderer.buffer.current.text, "The claim was written twice.");
    assert_eq!(thread.draft(), "x");
}

#[test]
fn a_turn_goes_on_when_its_tab_closes() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:600 first".into());
    until(&mut t, "the turn is underway", |thread| {
        thread
            .rows
            .first()
            .is_some_and(|row| row.view.delivered.is_some())
    });
    t.ws.close_tab(0);
    assert!(opened(&mut t).is_none());
    for _ in 0..10 {
        t.frame();
        std::thread::sleep(Duration::from_millis(20));
    }

    t.ws.open_file(id, true, true);
    until(&mut t, "the turn ends as it would have", |thread| {
        ended(thread) == [Some(Outcome::Done)]
    });
    assert!(thread(&mut t).rows[0].view.answer.ends_with("first"));
    until(&mut t, "the session left behind settles", |thread| thread.run.is_none());
}

#[test]
fn a_closed_thread_is_badged_while_it_works_and_until_its_seen() {
    use crate::workspace::ThreadBadge;

    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:600 first".into());
    until(&mut t, "the turn is underway", |thread| {
        thread
            .rows
            .first()
            .is_some_and(|row| row.view.delivered.is_some())
    });
    assert_eq!(t.ws.thread_badge(id), ThreadBadge::Running);
    t.ws.close_tab(0);
    t.frame();
    let _looking = Thread::new(b"", id, &t.ws.resources(), true);
    assert_eq!(t.ws.thread_badge(id), ThreadBadge::Running);

    let started = Instant::now();
    while t.ws.thread_badge(id) != ThreadBadge::Unseen {
        assert!(started.elapsed() < Duration::from_secs(30), "the badge never turned");
        t.frame();
        std::thread::sleep(Duration::from_millis(5));
    }

    t.ws.open_file(id, true, true);
    until(&mut t, "the thread shows its turn ended", |thread| {
        ended(thread) == [Some(Outcome::Done)]
    });
    assert_eq!(t.ws.thread_badge(id), ThreadBadge::None);
}

fn exchange(turns: usize) -> (Buffer, Vec<Uuid>) {
    let now = chrono::Local::now().timestamp_millis();
    let ids: Vec<Uuid> = (0..turns).map(|_| Uuid::new_v4()).collect();
    let mut lines = Buffer::default();
    for (at, turn) in ids.iter().copied().enumerate() {
        let began = now - (turns - at) as i64 * 60_000;
        let item = said(&"A line of the answer.\n\n".repeat(30));
        let end = Body::End { turn, outcome: Outcome::Done, detail: None };
        lines.push(line(began, "travis", ask(turn, &format!("question {at}"))));
        lines.push(line(began + 1000, "travis", Body::Item { turn, agent: None, item }));
        lines.push(line(began + 2000, "travis", end));
    }
    (lines, ids)
}

fn mark(t: &mut TestWs, at: usize) -> egui::Pos2 {
    let thread = thread(t);
    let (rail, marks) = (thread.salt.with("thread_rail"), thread.rows.len() as f32);
    let strip = t.ctx.read_response(rail).expect("the rail draws").rect;
    pos2(strip.center().x, strip.top() + strip.height() * (at as f32 + 0.5) / marks)
}

fn act(t: &mut TestWs, events: Vec<egui::Event>) {
    t.frame_with(events);
    t.frame();
    t.frame();
    t.frame();
}

fn click(t: &mut TestWs, pos: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(pos)]);
    t.frame_with(vec![button(true)]);
    act(t, vec![button(false)]);
}

fn top(t: &mut TestWs, at: usize) -> f32 {
    thread(t).rows[at].area.top()
}

#[test]
fn a_mark_on_the_rail_shows_its_message_goes_to_it_and_bookmarks_it() {
    let (lines, turns) = exchange(4);
    let Some((mut t, id)) = open(&lines) else { return };
    t.frame();
    t.frame();
    assert!(thread(&mut t).following);
    assert!(top(&mut t, 1) < 0.0);

    let card = thread(&mut t).salt.with("thread_mark_card");
    let card = egui::LayerId::new(egui::Order::Tooltip, card);
    let shown = |t: &TestWs| t.ctx.memory(|m| m.areas().visible_last_frame(&card));
    let over = mark(&mut t, 1);
    act(&mut t, vec![egui::Event::PointerMoved(over)]);
    assert!(shown(&t));

    click(&mut t, over);
    let landed = top(&mut t, 1);
    assert!(landed > 0.0 && !thread(&mut t).following);
    let over = mark(&mut t, 2);
    click(&mut t, over);
    assert!((top(&mut t, 2) - landed).abs() < 1.0);

    let kept = |t: &mut TestWs| {
        let thread = thread(t);
        assert_eq!(thread.bookmarks, thread.persistence.get_thread_bookmarks(id));
        thread.bookmarks.clone()
    };
    let over = mark(&mut t, 0);
    t.frame_with(vec![egui::Event::ModifiersChanged(egui::Modifiers::COMMAND)]);
    click(&mut t, over);
    assert_eq!(kept(&mut t), [turns[0]]);
    assert!((top(&mut t, 2) - landed).abs() < 1.0);
    click(&mut t, over);
    assert!(kept(&mut t).is_empty());

    act(&mut t, vec![egui::Event::PointerMoved(pos2(2.0, 2.0))]);
    assert!(!shown(&t));
}

#[test]
fn a_scroll_with_alt_held_goes_from_marker_to_marker() {
    use egui::{Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase};

    let (lines, _) = exchange(4);
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();
    let over = mark(&mut t, 0) - egui::vec2(100.0, 0.0);
    t.frame_with(vec![egui::Event::PointerMoved(over)]);
    let wheel = |unit, source, phase, y: f32, modifiers| egui::Event::MouseWheel {
        unit,
        delta: egui::vec2(0.0, y),
        phase,
        source,
        modifiers,
    };
    let turned =
        |unit, y: f32| wheel(unit, MouseWheelSource::Wheel, TouchPhase::Move, y, Modifiers::ALT);
    let notch = |y: f32| turned(MouseWheelUnit::Line, y);
    let pad = |y: f32| {
        wheel(MouseWheelUnit::Line, MouseWheelSource::Unknown, TouchPhase::Move, y, Modifiers::ALT)
    };
    let swipe = |source, phase, y: f32, held| wheel(MouseWheelUnit::Point, source, phase, y, held);
    let (fingers, coast) = (MouseWheelSource::Trackpad, MouseWheelSource::Momentum);

    act(&mut t, vec![notch(1.0)]);
    let landed = top(&mut t, 3);
    assert!(landed > 0.0 && !thread(&mut t).following);
    let at = |t: &mut TestWs, turn: usize| (top(t, turn) - landed).abs() < 1.0;
    t.frame_with(vec![notch(1.0)]);
    act(&mut t, vec![notch(1.0)]);
    assert!(at(&mut t, 1));
    act(&mut t, vec![turned(MouseWheelUnit::Point, -10.0)]);
    assert!(at(&mut t, 2));

    act(&mut t, vec![pad(-0.5)]);
    assert!(at(&mut t, 2));
    act(&mut t, vec![pad(-0.5)]);
    assert!(at(&mut t, 3));
    act(&mut t, vec![pad(1.0)]);
    assert!(at(&mut t, 2));

    act(&mut t, vec![swipe(fingers, TouchPhase::Start, 0.0, Modifiers::ALT)]);
    act(&mut t, vec![swipe(fingers, TouchPhase::Move, 30.0, Modifiers::ALT)]);
    assert!(at(&mut t, 2));
    act(&mut t, vec![swipe(fingers, TouchPhase::Move, 30.0, Modifiers::ALT)]);
    assert!(at(&mut t, 1));
    act(&mut t, vec![swipe(coast, TouchPhase::Move, 200.0, Modifiers::NONE)]);
    assert!(at(&mut t, 1));

    act(&mut t, vec![swipe(fingers, TouchPhase::Start, 0.0, Modifiers::NONE)]);
    act(&mut t, vec![swipe(fingers, TouchPhase::Move, 30.0, Modifiers::NONE)]);
    assert!((top(&mut t, 1) - landed - 30.0).abs() < 1.0);
}

#[test]
fn claude_code_reads_a_note_through_lockbooks_tools() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.doc("todo.md", "buy milk");
    thread(&mut t).send("lockbook:read:/todo.md".into());
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    let thread = thread(&mut t);
    assert_eq!(thread.error, None);
    let answer = &thread.rows[0].view.answer;
    assert!(answer.starts_with("lockbook said: ") && answer.contains("buy milk"), "{answer}");
}

fn codex(t: &mut TestWs) {
    let thread = thread(t);
    let prefs = ThreadPrefs { harness: Some("codex".into()), ..thread.prefs.clone() };
    thread.prefs = prefs;
}

#[test]
fn the_agent_is_the_one_chosen_or_else_the_first_on_this_device() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    let thread = thread(&mut t);
    assert_eq!(thread.agent(), Agent::Runs(Harness::ClaudeCode));
    thread.prefs.harness = Some("codex".into());
    assert_eq!(thread.agent(), Agent::Runs(Harness::Codex));
    assert_eq!(thread.settings().harness.as_deref(), Some("codex"));
    thread.prefs.harness = Some("antigravity".into());
    assert_eq!(thread.agent(), Agent::Runs(Harness::Antigravity));
    assert_eq!(thread.settings().harness.as_deref(), Some("antigravity"));
    thread.prefs.harness = Some("lockbook".into());
    assert_eq!(thread.agent(), Agent::Lockbook);

    thread.prefs.harness = None;
    thread.set_harness_cli(Harness::ClaudeCode, "/nowhere/claude");
    assert_eq!(thread.agent(), Agent::Runs(Harness::Codex), "Claude Code isn't here");
    thread.set_harness_cli(Harness::Codex, "/nowhere/codex");
    assert_eq!(thread.agent(), Agent::Runs(Harness::Antigravity), "Codex isn't here");
    thread.set_harness_cli(Harness::Antigravity, "/nowhere/agy");
    assert_eq!(thread.agent(), Agent::Lockbook);

    let session = Body::Session { harness: "codex".into(), native: "s".into(), cwd: DIR.into() };
    thread.buffer.push(line(0, "travis", session));
    assert_eq!(thread.agent(), Agent::Runs(Harness::Codex), "a session keeps its agent");
}

#[test]
fn a_thread_codex_runs_reads_as_codexs() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    codex(&mut t);
    until(&mut t, "codex's models are listed", |thread| !thread.codex_models.is_empty());
    let models: Vec<String> = thread(&mut t)
        .codex_models
        .iter()
        .map(|model| model.id.clone())
        .collect();
    assert_eq!(models, ["gpt-fake-1", "gpt-fake-2"]);

    thread(&mut t).send("hello".into());
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    t.idle(id);
    let thread = thread(&mut t);
    assert_eq!(thread.error, None);
    assert_eq!(thread.buffer.session().unwrap().harness, "codex");
    assert_eq!(thread.rows[0].view.answer, "heard 0 earlier: hello");
    assert_eq!(thread.rows[0].view.model.as_deref(), Some("gpt-fake-1"));
    let render::Step::Tool(ran) = &thread.rows[0].view.steps[1] else { panic!("a step") };
    assert_eq!((ran.verb().as_str(), ran.target.as_str()), ("Ran", "git status --short"));
}

#[test]
fn what_codex_asks_to_do_is_the_users_to_allow() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    codex(&mut t);
    thread(&mut t).send("approve".into());
    until(&mut t, "codex asks", |thread| !thread.approvals().is_empty());
    let approval = thread(&mut t).approvals()[0].clone();
    assert_eq!(approval.asks, "run `/bin/zsh -lc 'git status --short'`");
    assert_eq!(approval.reason.as_deref(), Some("it needs the network"));

    thread(&mut t).approve(&approval.id, Answer::Allow);
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    let thread = thread(&mut t);
    assert!(thread.approvals().is_empty());
    assert_eq!(thread.rows[0].view.answer, "accept: heard 0 earlier: approve");
}

#[test]
fn a_message_sent_while_codex_works_steers_its_turn() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    codex(&mut t);
    thread(&mut t).send("sleep:600 first".into());
    until(&mut t, "the first is underway", |thread| {
        thread
            .rows
            .first()
            .is_some_and(|row| !row.view.steps.is_empty())
    });
    thread(&mut t).send("second".into());
    until(&mut t, "both turns end", |thread| all_ended(thread, 2));
    let thread = thread(&mut t);
    assert_eq!(ended(thread), [Some(Outcome::Steered), Some(Outcome::Done)]);
    assert_eq!(thread.rows[1].view.answer, "heard 0 earlier: sleep:600 first + second");
}

fn open_codex() -> Option<(TestWs, Uuid)> {
    let (mut t, id) = open(&Buffer::default())?;
    codex(&mut t);
    Some((t, id))
}

#[test]
fn a_saved_speed_applies_even_before_the_codex_model_list_arrives() {
    let Some((mut t, id)) = open_codex() else { return };
    let a = thread(&mut t);
    a.prefs.service_tier = Some("priority".into());
    assert!(a.codex_models.is_empty());
    a.set_prefs(ThreadPrefs { effort: Some("high".into()), ..a.settings() });
    assert_eq!(a.persistence.get_thread_prefs(id).service_tier.as_deref(), Some("priority"));
    a.send("settings".into());
    until(&mut t, "the turn ends", |a| all_ended(a, 1));
    assert_eq!(thread(&mut t).rows[0].view.answer, "priority high");
}

#[test]
fn codex_speed_is_independent_of_thinking_and_limited_to_the_selected_model() {
    fn labels(t: &mut TestWs, name: &str) -> Vec<egui::Pos2> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, t.size)),
            ..Default::default()
        };
        let mut frame = t.ctx.run_pass(input, |ctx| {
            ctx.root_ui(|ui| egui::CentralPanel::default().show(ui, |ui| t.ws.show(ui)));
        });
        frame.textures_delta.clear();
        frame
            .shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Text(text) = &s.shape else { return None };
                let center = text.pos + text.galley.size() / 2.0;
                (text.galley.text() == name && s.clip_rect.contains(center)).then_some(center)
            })
            .collect()
    }

    let label = |t: &mut TestWs, name| labels(t, name).first().copied();
    let menu_width = |t: &TestWs| {
        t.ctx
            .memory(|m| m.area_rect(egui::Id::unique("lb_design_context_menu_area")))
            .expect("model menu is open")
            .width()
    };
    let Some((mut t, id)) = open_codex() else { return };
    until(&mut t, "codex's models are listed", |a| !a.codex_models.is_empty());
    let a = thread(&mut t);
    a.prefs.dir = Some(a.prefs.dir.as_ref().unwrap().join("proj"));
    std::fs::create_dir_all(a.prefs.dir.as_ref().unwrap()).unwrap();
    a.set_prefs(ThreadPrefs {
        service_tier: Some("priority".into()),
        effort: Some("persistent".into()),
        ..a.settings()
    });
    let saved = thread(&mut t).persistence.get_thread_prefs(id);
    assert_eq!(saved.service_tier.as_deref(), Some("priority"));
    assert_eq!(saved.effort.as_deref(), Some("persistent"));
    thread(&mut t).send("settings".into());
    until(&mut t, "the turn ends", |a| all_ended(a, 1));
    assert_eq!(thread(&mut t).rows[0].view.answer, "priority persistent");

    let model = label(&mut t, "Default").expect("model picker");
    click(&mut t, model);
    let width = menu_width(&t);
    use crate::style::phosphor::{LIGHTNING, ROCKET_LAUNCH};

    for event in [
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 2.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Default::default(),
        },
        egui::Event::WindowFocused(false),
        egui::Event::PointerGone,
        egui::Event::WindowFocused(true),
    ] {
        t.frame_with(vec![event]);
    }
    let fast = label(&mut t, LIGHTNING).expect("Fast stays visible");
    let ultrafast = label(&mut t, ROCKET_LAUNCH).expect("Ultrafast stays visible");
    for (at, speed) in [
        (ultrafast, "ultrafast"),
        (ultrafast, "default"),
        (fast, "priority"),
        (ultrafast, "ultrafast"),
    ] {
        click(&mut t, at);
        assert_eq!(
            thread(&mut t)
                .persistence
                .get_thread_prefs(id)
                .service_tier
                .as_deref(),
            Some(speed)
        );
    }
    thread(&mut t).send("settings".into());
    until(&mut t, "the Ultrafast turn ends", |a| all_ended(a, 2));
    assert_eq!(thread(&mut t).rows[1].view.answer, "ultrafast persistent");

    let other = label(&mut t, "GPT-Fake-2").expect("second model");
    click(&mut t, other);
    let saved = thread(&mut t).persistence.get_thread_prefs(id);
    assert_eq!(saved.model.as_deref(), Some("gpt-fake-2"));
    assert_eq!(saved.service_tier, None);
    assert!(label(&mut t, LIGHTNING).is_some());
    assert!(label(&mut t, ROCKET_LAUNCH).is_none());
    let model = label(&mut t, "GPT-Fake-2").expect("selected model");
    t.frame_with(vec![key(egui::Key::Escape)]);
    click(&mut t, model);
    assert_eq!(menu_width(&t), width);
    let first = label(&mut t, "GPT-Fake-1").expect("model with Ultrafast");
    click(&mut t, first);
    assert!(label(&mut t, ROCKET_LAUNCH).is_some());
    assert_eq!(menu_width(&t), width);
}

#[test]
fn a_pending_codex_approval_survives_closing_and_reopening_the_tab() {
    let Some((mut t, id)) = open_codex() else { return };
    thread(&mut t).send("approve".into());
    until(&mut t, "approval", |a| !a.approvals().is_empty());
    let asked = thread(&mut t).approvals().to_vec();
    t.ws.close_tab(0);
    t.frame();
    t.ws.open_file(id, true, true);
    until(&mut t, "the tab reclaims the run", |a| a.working());
    assert_eq!(thread(&mut t).approvals(), asked);
    let deny = thread(&mut t)
        .salt
        .with(("approval_btn", &asked[0].id, "Deny"));
    // Wait for the approval drawer open animation so the buttons are interactive.
    for _ in 0..20 {
        t.frame();
    }
    let pos = t
        .ctx
        .read_response(deny)
        .expect("the approval panel is visible")
        .rect
        .center();
    click(&mut t, pos);
    until(&mut t, "denied", |a| all_ended(a, 1));
    assert!(thread(&mut t).approvals().is_empty());
    assert!(thread(&mut t).rows[0].view.answer.starts_with("decline:"));
}

#[test]
fn read_only_applies_to_lockbook_tools_even_on_resume() {
    let Some((mut t, _)) = open_codex() else { return };
    t.doc("existing.md", "readable");
    thread(&mut t).send("hello".into());
    until(&mut t, "a writable session begins", |a| all_ended(a, 1));
    thread(&mut t).prefs.permission = Some("read-only".into());
    thread(&mut t).send("lockbook:create:/readonly-test.md".into());
    until(&mut t, "creation blocked", |a| all_ended(a, 2));
    let row = &thread(&mut t).rows[1].view;
    assert_eq!(row.permission.as_deref(), Some("read-only"));
    assert!(row.answer.contains("read only"), "{}", row.answer);
    assert!(t.ws.core.get_by_path("/readonly-test.md").is_err());
    thread(&mut t).send("lockbook:read:/existing.md".into());
    until(&mut t, "read allowed", |a| all_ended(a, 3));
    assert!(thread(&mut t).rows[2].view.answer.contains("readable"));
    thread(&mut t).prefs.permission = None;
    thread(&mut t).send("lockbook:create:/readonly-test.md".into());
    until(&mut t, "creation allowed", |a| all_ended(a, 4));
    assert!(t.ws.core.get_by_path("/readonly-test.md").is_ok());
}

#[test]
fn a_shortened_command_requires_review_before_approval() {
    let Some((mut t, _)) = open_codex() else { return };
    for (n, prompt, expected) in
        [(1, "approve multiline", "echo first\necho second"), (2, "approve long", "end of command")]
    {
        thread(&mut t).send(prompt.into());
        until(&mut t, "approval", |a| !a.approvals().is_empty());
        let approval = thread(&mut t).approvals()[0].clone();
        assert!(approval.asks.contains(expected), "{approval:?}");
        for _ in 0..20 {
            t.frame();
        }
        let salt = thread(&mut t).salt;
        let button = |label: &str| salt.with(("approval_btn", &approval.id, label));
        assert!(
            t.ctx.read_response(button("Allow")).is_some(),
            "approval panel renders full command with Allow button"
        );
        let deny = t
            .ctx
            .read_response(button("Deny"))
            .expect("approval panel shows Deny button")
            .rect
            .center();
        assert!(
            thread(&mut t)
                .approval_code
                .renderer
                .buffer
                .current
                .text
                .contains(expected),
            "full command must be visible in the approval code block"
        );
        click(&mut t, deny);
        until(&mut t, "denied", |a| all_ended(a, n));
    }
}

#[test]
fn rejecting_an_edit_preserves_both_the_transcript_and_the_session() {
    let Some((mut t, _)) = open_codex() else { return };
    for (i, msg) in ["one", "two", "three"].into_iter().enumerate() {
        thread(&mut t).send(msg.into());
        until(&mut t, "finished", |a| all_ended(a, i + 1));
    }
    let original = thread(&mut t).buffer.session().unwrap().native.to_owned();
    let two = thread(&mut t).rows[1].view.id;
    thread(&mut t).edit(two);
    thread(&mut t).send("refuse".into());
    until(&mut t, "rejected", |a| ended(a).last() == Some(&Some(Outcome::Failed)));
    let tab = thread(&mut t);
    assert_eq!(tab.buffer.session().unwrap().native, original);
    assert_eq!(tab.mine(), ["one", "two", "three", "refuse"]);
    tab.send("again".into());
    until(&mut t, "original session continues", |a| all_ended(a, 5));
    assert_eq!(thread(&mut t).rows[4].view.answer, "heard 3 earlier: again");
    // Changing effort forces another resume from the session in the document.
    thread(&mut t).prefs.effort = Some("high".into());
    thread(&mut t).send("more".into());
    until(&mut t, "resumed", |a| all_ended(a, 6));
    assert_eq!(thread(&mut t).rows[5].view.answer, "heard 4 earlier: more");
}

fn open_antigravity() -> Option<(TestWs, Uuid)> {
    let (mut t, id) = open(&Buffer::default())?;
    let thread = thread(&mut t);
    thread.prefs = ThreadPrefs { harness: Some("antigravity".into()), ..thread.prefs.clone() };
    Some((t, id))
}

#[test]
fn a_thread_antigravity_runs_lists_models_and_answers() {
    let Some((mut t, id)) = open_antigravity() else { return };
    until(&mut t, "antigravity's models are listed", |a| !a.antigravity_models.is_empty());
    let models: Vec<String> = thread(&mut t)
        .antigravity_models
        .iter()
        .map(|model| model.id.clone())
        .collect();
    assert_eq!(models, ["gemini-fake-1", "gemini-fake-2"]);

    thread(&mut t).send("hello".into());
    until(&mut t, "the turn ends", |a| all_ended(a, 1));
    t.idle(id);
    let thread = thread(&mut t);
    assert_eq!(thread.error, None);
    assert_eq!(thread.buffer.session().unwrap().harness, "antigravity");
    assert_eq!(thread.rows[0].view.answer, "heard 0 earlier: hello");
    assert_eq!(thread.rows[0].view.model.as_deref(), Some("gemini-fake-1"));
    let render::Step::Tool(ran) = &thread.rows[0].view.steps[1] else { panic!("a step") };
    assert_eq!((ran.verb().as_str(), ran.target.as_str()), ("Ran", "git status --short"));
}

fn agy_turn(t: &mut TestWs, prompt: &str) -> String {
    let next = thread(t).rows.len();
    thread(t).send(prompt.into());
    until(t, prompt, |a| all_ended(a, next + 1));
    let view = &thread(t).rows[next].view;
    let end = view.ended.as_ref().unwrap();
    assert_eq!(end.outcome, Outcome::Done, "{prompt}: {:?}", end.detail);
    view.answer.clone()
}

#[test]
fn antigravity_uses_the_open_workspace_and_sees_new_grants_mid_session() {
    let Some((mut t, id)) = open_antigravity() else { return };
    let work = t.ws.core.create_at_path("/work/").unwrap();
    t.ws.core.move_file(&id, &work.id).unwrap();
    t.doc("plan.md", "launch on Tuesday");

    let created = agy_turn(&mut t, "lockbook:create:/work/note.md:buy milk");
    assert!(created.starts_with("lockbook said:"), "{created}");
    let file = t.ws.core.get_by_path("/work/note.md").unwrap();
    assert_eq!(t.ws.core.read_document(file.id).unwrap(), b"buy milk");
    t.ws.core.write_document(file.id, b"buy bread").unwrap();
    assert_eq!(agy_turn(&mut t, "lockbook:read:/work/note.md"), "lockbook said: buy bread");
    assert!(agy_turn(&mut t, "lockbook:read:/work/pairing.thread").starts_with("lockbook said:"));

    // Reading outside `/work/` asks for approval; denying it returns an error.
    let next = thread(&mut t).rows.len();
    thread(&mut t).send("lockbook:read:/plan.md".into());
    until(&mut t, "out-of-scope read asks approval", |a| !a.approvals().is_empty());
    let approval = thread(&mut t).approvals()[0].clone();
    assert_eq!(approval.asks, "read /plan.md");
    thread(&mut t).approve(&approval.id, Answer::Deny);
    until(&mut t, "denied out-of-scope read ends", |a| all_ended(a, next + 1));
    assert!(
        thread(&mut t).rows[next]
            .view
            .answer
            .starts_with("lockbook error:")
    );

    agy_turn(&mut t, "lockbook:request_access:/plan.md");
    assert_eq!(thread(&mut t).asking.as_ref().unwrap().path, "/plan.md");
    thread(&mut t).answer(true);
    until(&mut t, "grant accepted", |a| all_ended(a, 6));
    assert_eq!(agy_turn(&mut t, "lockbook:read:/plan.md"), "lockbook said: launch on Tuesday");
}

#[test]
fn antigravity_read_only_on_resume_is_enforced_by_acp_and_http() {
    let Some((mut t, _)) = open_antigravity() else { return };
    t.doc("note.md", "in scope");
    agy_turn(&mut t, "hello");
    let session = thread(&mut t).buffer.session().unwrap().native.to_owned();

    thread(&mut t).prefs.permission = Some("read-only".into());
    assert!(agy_turn(&mut t, "lockbook:create:/blocked.md").starts_with("denied:"));
    assert!(agy_turn(&mut t, "mcp-direct:create:/blocked.md").contains("read only"));
    assert!(t.ws.core.get_by_path("/blocked.md").is_err());
    assert_eq!(agy_turn(&mut t, "lockbook:read:/note.md"), "lockbook said: in scope");

    thread(&mut t).prefs.permission = None;
    agy_turn(&mut t, "lockbook:create:/allowed.md");
    assert!(t.ws.core.get_by_path("/allowed.md").is_ok());
    assert_eq!(thread(&mut t).buffer.session().unwrap().native, session);
}

#[test]
fn antigravity_checks_http_support_and_redacts_credentials_from_errors() {
    for (case, expected) in [("no-http", "HTTP"), ("echo-config", "Bearer [redacted]")] {
        let Some((mut t, _)) = open_antigravity() else { return };
        let dir = thread(&mut t).dir().unwrap().join(case);
        std::fs::create_dir(&dir).unwrap();
        thread(&mut t).prefs.dir = Some(dir);
        thread(&mut t).send("hello".into());
        until(&mut t, case, |a| all_ended(a, 1));
        let end = thread(&mut t).rows[0].view.ended.as_ref().unwrap();
        assert_eq!(end.outcome, Outcome::Failed);
        assert!(end.detail.as_deref().unwrap_or_default().contains(expected), "{case}");
    }
}

#[test]
fn antigravity_approvals_and_review_work_in_the_tab() {
    let Some((mut t, _)) = open_antigravity() else { return };
    thread(&mut t).send("approve multiline".into());
    until(&mut t, "approval", |a| !a.approvals().is_empty());
    let approval = thread(&mut t).approvals()[0].clone();
    assert!(approval.asks.contains("echo first\necho second"), "{approval:?}");
    for _ in 0..20 {
        t.frame();
    }
    let salt = thread(&mut t).salt;
    let button = |label: &str| salt.with(("approval_btn", &approval.id, label));
    assert!(
        thread(&mut t)
            .approval_code
            .renderer
            .buffer
            .current
            .text
            .contains("echo first\necho second"),
        "multiline command must be shown in full inside the approval panel"
    );
    let deny = t
        .ctx
        .read_response(button("Deny"))
        .expect("Deny button is shown in approval panel")
        .rect
        .center();
    click(&mut t, deny);
    until(&mut t, "denied", |a| all_ended(a, 1));
    assert!(
        thread(&mut t).rows[0]
            .view
            .answer
            .starts_with("reject_once:")
    );
}

#[test]
fn antigravity_queued_messages_show_send_now_on_every_queued_turn() {
    let Some((mut t, _)) = open_antigravity() else { return };
    thread(&mut t).send("sleep:20000 first".into());
    until(&mut t, "first is underway", |a| {
        a.rows.first().is_some_and(|row| !row.view.steps.is_empty())
    });
    thread(&mut t).send("second".into());
    thread(&mut t).send("third".into());
    until(&mut t, "both queued turns are rendered", |a| a.rows.len() == 3);
    t.frame();
    t.frame();

    let salt = thread(&mut t).salt;
    let second = thread(&mut t).rows[1].view.id;
    let third = thread(&mut t).rows[2].view.id;
    let send_now = |turn: Uuid| salt.with(turn).with(("ask", 0usize));
    let remove = |turn: Uuid| salt.with(turn).with(("ask", 1usize));

    assert!(
        t.ctx.read_response(send_now(second)).is_some(),
        "first queued message shows Send now"
    );
    assert!(
        t.ctx.read_response(send_now(third)).is_some(),
        "every queued message shows Send now"
    );
    let remove_third = t
        .ctx
        .read_response(remove(third))
        .expect("second queued message still shows Remove");

    click(&mut t, remove_third.rect.center());
    until(&mut t, "third removed", |a| a.rows[2].view.ended.is_some());
    t.frame();
    t.frame();
    let send_second = t
        .ctx
        .read_response(send_now(second))
        .expect("first queued message still shows Send now");
    click(&mut t, send_second.rect.center());
    until(&mut t, "all end", |a| all_ended(a, 3));

    let thread = thread(&mut t);
    assert_eq!(
        ended(thread),
        [Some(Outcome::Steered), Some(Outcome::Done), Some(Outcome::Stopped)]
    );
    assert!(thread.rows[1].view.answer.ends_with(": second"));
}

fn shift_enter() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::SHIFT,
    }
}

fn cmd_enter() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }
}

fn cursor_in_code_block_at(text: &str, cursor_byte: usize) -> bool {
    let mut edit = MdEdit::empty(egui::Context::default());
    edit.set_text(text);
    let offset = edit
        .renderer
        .offset_to_char(lb_rs::model::text::offset_types::Byte(cursor_byte));
    edit.renderer.buffer.current.selection = (offset, offset);
    edit.cursor_in_code_block()
}

#[test]
fn open_code_fence_detection_matches_commonmark() {
    assert!(!cursor_in_code_block_at("hello", 5));
    assert!(cursor_in_code_block_at("```", 3));
    assert!(cursor_in_code_block_at("```rust", 7));
    assert!(cursor_in_code_block_at("```rust\n", 8));
    assert!(cursor_in_code_block_at("```rust\nlet x = 1;", 18));
    assert!(!cursor_in_code_block_at("```rust\nlet x = 1;\n```", 22));
    // Cursor moved back inside an already-closed code block stays inside the block.
    assert!(cursor_in_code_block_at("```rust\nlet x = 1;\n```", 18));
    // Tilde fences and longer backtick fences.
    assert!(cursor_in_code_block_at("~~~\n```", 7));
    assert!(!cursor_in_code_block_at("~~~\n```\n~~~", 11));
    assert!(cursor_in_code_block_at("````\n```", 8));
    assert!(!cursor_in_code_block_at("````\n```\n````", 13));
    // Indented code block (handled natively by the GFM AST).
    assert!(cursor_in_code_block_at("    let x = 1;", 14));
    assert!(!cursor_in_code_block_at("    let x = 1;", 0));
    // Inline code on a single line is not a code block (even with cursor in the middle).
    assert!(!cursor_in_code_block_at("```inline```", 12));
    assert!(!cursor_in_code_block_at("```inline```", 6));
    assert!(!cursor_in_code_block_at("Run ```echo hi``` now", 21));
    assert!(!cursor_in_code_block_at("```rust", 0));
    // Cursor at start of closing fence line is still inside the block.
    assert!(cursor_in_code_block_at("```rust\n```", 8));
    // Trailing tabs and spaces on a closing fence still close it.
    assert!(!cursor_in_code_block_at("```rust\nlet x = 1;\n```\t ", 24));
    // Blockquote and list-indented (> 3 spaces) fenced code blocks.
    assert!(cursor_in_code_block_at("> ```rust\n> let x = 1;", 22));
    assert!(!cursor_in_code_block_at("> ```rust\n> let x = 1;\n> ```", 28));
    assert!(!cursor_in_code_block_at("> ```rust\n> let x = 1;\n", 23));
    assert!(cursor_in_code_block_at("- item\n    ```rust\n    let x = 1;", 33));
    assert!(!cursor_in_code_block_at("- item\n    ```rust\n    let x = 1;\n    ```", 41));
    assert!(cursor_in_code_block_at("1. ```python\n   x = 1", 21));
    assert!(!cursor_in_code_block_at("> ```inline```", 8));
}

#[test]
fn composer_enter_inside_open_code_fence_breaks_line_and_sends_after_close() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.frame();
    t.frame();

    t.frame_with(vec![egui::Event::Text("```rust".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(thread(&mut t).draft(), "```rust\n");

    t.frame_with(vec![egui::Event::Text("let x = 1;".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(thread(&mut t).draft(), "```rust\nlet x = 1;\n");

    t.frame_with(vec![egui::Event::Text("```".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).draft(), "");
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 1);
    until(&mut t, "code block turn ends", |a| all_ended(a, 1));

    // Cmd+Enter still force-sends even inside an unclosed code fence.
    t.frame_with(vec![egui::Event::Text("```sh\necho hi".into())]);
    t.frame_with(vec![cmd_enter()]);
    assert_eq!(thread(&mut t).draft(), "");
    until(&mut t, "cmd+enter turn ends", |a| all_ended(a, 2));
}

#[test]
fn composer_shift_enter_continues_markdown_lists() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.frame();
    t.frame();

    // Unordered `- ` list continuation and empty-item termination.
    t.frame_with(vec![egui::Event::Text("- first".into())]);
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "- first\n- ");
    t.frame_with(vec![egui::Event::Text("second".into())]);
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "- first\n- second\n- ");
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "- first\n- second\n");

    // Unordered `* ` list continuation.
    thread(&mut t).write("* alpha");
    t.frame();
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "* alpha\n* ");

    // Ordered `1. ` list continuation (Lockbook's markdown editor keeps lazy `1. ` numbering).
    thread(&mut t).write("1. one");
    t.frame();
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "1. one\n1. ");

    // Task checkbox `- [ ] ` continuation and empty-item exit via real MdEdit Enter.
    thread(&mut t).write("- [ ] buy milk");
    t.frame();
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "- [ ] buy milk\n- [ ] ");
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "- [ ] buy milk\n");

    // Blockquote `> ` continuation and empty-quote exit via real MdEdit Enter.
    thread(&mut t).write("> quoted line");
    t.frame();
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "> quoted line\n> ");
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).draft(), "> quoted line\n");
}

#[test]
fn composer_send_shortcut_cmd_enter_mode() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    assert_eq!(t.ws.composer_send_shortcut(), SendShortcut::Enter);
    t.ws.set_composer_send_shortcut(SendShortcut::CmdEnter);
    assert_eq!(t.ws.composer_send_shortcut(), SendShortcut::CmdEnter);
    assert_eq!(t.ws.cfg.get_composer_send_shortcut(), SendShortcut::CmdEnter);
    t.frame();
    t.frame();

    // Plain Enter inserts a newline and continues lists instead of sending.
    t.frame_with(vec![egui::Event::Text("- first".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(thread(&mut t).draft(), "- first\n- ");

    // Shift+Enter acts as soft break (extends list item without a new bullet marker).
    t.frame_with(vec![egui::Event::Text("second".into())]);
    t.frame_with(vec![shift_enter()]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(thread(&mut t).draft(), "- first\n- second\n  ");

    // Cmd+Enter sends the message.
    t.frame_with(vec![cmd_enter()]);
    assert_eq!(thread(&mut t).draft(), "");
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 1);
    until(&mut t, "cmd+enter turn ends", |a| all_ended(a, 1));
}

#[test]
fn composer_ime_commits_emojis_and_dictation_without_premature_send() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.frame();
    t.frame();

    // Emoji picker commit does not send.
    t.frame_with(vec![egui::Event::Ime(egui::ImeEvent::Commit("🚀".into()))]);
    assert_eq!(thread(&mut t).draft(), "🚀");
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);

    // Preedit + Enter on same frame must not send.
    t.frame_with(vec![
        egui::Event::Ime(egui::ImeEvent::Preedit {
            text: " hello".into(),
            active_range_chars: None,
        }),
        key(egui::Key::Enter),
    ]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert!(thread(&mut t).composer.renderer.ime_marked.is_some());

    // Commit + Enter on same frame (macOS dictation/emoji confirm) must not send.
    t.frame_with(vec![
        egui::Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None }),
        egui::Event::Ime(egui::ImeEvent::Commit(" hello world".into())),
        key(egui::Key::Enter),
    ]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(thread(&mut t).draft(), "🚀 hello world");

    // Dictation revising a committed word via DeleteSurrounding + Preedit + Commit
    // replaces only the targeted suffix in place without sending.
    t.frame_with(vec![
        egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars: 5, after_chars: 0 }),
        egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "there".into(),
            active_range_chars: None,
        }),
    ]);
    assert_eq!(thread(&mut t).draft(), "🚀 hello there");
    assert!(thread(&mut t).composer.renderer.ime_marked.is_some());
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);

    t.frame_with(vec![
        egui::Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None }),
        egui::Event::Ime(egui::ImeEvent::Commit("there!".into())),
    ]);
    assert_eq!(thread(&mut t).draft(), "🚀 hello there!");
    assert!(thread(&mut t).composer.renderer.ime_marked.is_none());

    // Dictated "new line" (`Event::Text("\n")`) and "new paragraph" (`ImeEvent::Commit("\n\n")`)
    // insert newlines in the composer instead of prematurely sending the turn.
    t.frame_with(vec![egui::Event::Text("\n".into())]);
    t.frame_with(vec![egui::Event::Ime(egui::ImeEvent::Commit("next line".into()))]);
    t.frame_with(vec![egui::Event::Ime(egui::ImeEvent::Commit("\n\n".into()))]);
    t.frame_with(vec![egui::Event::Ime(egui::ImeEvent::Commit("new para".into()))]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(thread(&mut t).draft(), "🚀 hello there!\nnext line\n\nnew para");
}

#[test]
fn sticky_follow_stays_pinned_while_streaming_until_user_scrolls_up() {
    let (lines, turns) = exchange(3);
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();
    assert!(thread(&mut t).following, "thread opens pinned to the bottom");

    // Simulate a large streaming code block expanding the last turn.
    let big_code = format!("```rust\n{}\n```", "let line = 42;\n".repeat(40));
    thread(&mut t).writing =
        Some(Writing { turn: turns[2], text: big_code, thinking: false, done: false });
    t.frame();
    t.frame();
    assert!(
        thread(&mut t).following,
        "streaming layout growth must not drop the bottom follow pin"
    );

    // User scrolls up explicitly -> releases the bottom pin.
    let center = pos2(t.size.x / 2.0, t.size.y / 2.0);
    t.frame_with(vec![egui::Event::PointerMoved(center)]);
    t.frame_with(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 120.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: egui::Modifiers::NONE,
    }]);
    t.frame();
    assert!(!thread(&mut t).following, "scrolling up must release follow");

    // More streaming tokens must NOT yank the view back to the bottom.
    let bigger = format!("```rust\n{}\n```", "let line = 99;\n".repeat(60));
    thread(&mut t).writing =
        Some(Writing { turn: turns[2], text: bigger, thinking: false, done: false });
    t.frame();
    t.frame();
    assert!(!thread(&mut t).following, "view stays where the user scrolled during streaming");

    // Sending a new message re-latches follow.
    thread(&mut t).writing = None;
    thread(&mut t).send("follow again".into());
    t.frame();
    assert!(thread(&mut t).following, "sending a message re-latches follow");
}

#[test]
fn access_request_review_dialog_persists_on_touch() {
    let mut t = TestWs::new();
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.size = egui::vec2(390.0, 844.0);
    let me = t.ws.core.get_account().unwrap().username.clone();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let session =
        Body::Session { harness: lb_chat::HARNESS.into(), native: String::new(), cwd: "/".into() };
    let args = serde_json::json!({
        "path": "/projects/quarterly-roadmap/",
        "reason": "to compare the full Q1 architecture plan against every linked design note in this folder",
        "write": true,
    });
    let asked = Item::Call {
        call: "c1".into(),
        name: "request_access".into(),
        title: "/projects/quarterly-roadmap/".into(),
        args,
        served: false,
        echo: serde_json::Value::Null,
    };
    let answered = Item::Result { call: "c1".into(), ok: true, detail: Detail::None };
    let mut lines = Buffer::default();
    lines.push(line(now, &me, session));
    lines.push(line(now, &me, ask(turn, "compare the roadmap")));
    lines.push(line(now, &me, Body::Item { turn, agent: None, item: asked }));
    lines.push(line(now, &me, Body::Item { turn, agent: None, item: answered }));
    lines.push(line(now, &me, Body::End { turn, outcome: Outcome::Done, detail: None }));
    let id = t.doc("access-touch.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    let salt = thread(&mut t).salt;
    let review_btn = t
        .ctx
        .read_response(salt.with(("thread_ask", "access", "Review…")))
        .expect("truncated access request on touch shows Review…");
    assert!(review_btn.rect.height() >= 36.0, "touch button must be >=36pt tall");
    click(&mut t, review_btn.rect.center());
    let expected_asking = thread(&mut t).asking.clone();
    assert!(expected_asking.is_some());
    assert_eq!(thread(&mut t).reviewing, expected_asking);

    // Must remain open across subsequent frames and hide text_rect / consume touches.
    let out = t.frame();
    assert!(out.text_interaction_rect.is_none(), "review modal must clear text_interaction_rect");
    assert!(thread(&mut t).will_consume_touch(pos2(100.0, 100.0)));
    t.frame();
    assert_eq!(
        thread(&mut t).reviewing,
        expected_asking,
        "access request review dialog must persist across frames"
    );

    // Changing `asking` closes stale review modal (TOCTOU protection).
    thread(&mut t).asking = Some(Asking {
        path: "/different/path/".into(),
        reason: "new request".into(),
        write: false,
    });
    t.frame();
    assert!(thread(&mut t).reviewing.is_none(), "changing asking must close stale review modal");

    // Reopen and verify Escape closes it.
    thread(&mut t).reviewing = thread(&mut t).asking.clone();
    t.frame();
    act(&mut t, vec![key(egui::Key::Escape)]);
    assert!(thread(&mut t).reviewing.is_none());
}

#[test]
fn collapsed_tool_step_summary_groups_settled_tools_and_expands_on_click() {
    let mk_tool = |id: &str, name: &str| render::Tool {
        id: id.into(),
        name: name.into(),
        target: "file.rs".into(),
        done: true,
        ..Default::default()
    };
    let t1 = mk_tool("1", "Read");
    let t2 = mk_tool("2", "Read");
    let t3 = mk_tool("3", "Bash");
    assert_eq!(view::tool_group_summary(&[&t1, &t2, &t3]), "3 tool calls · Read 2, Ran 1");

    let t4 = mk_tool("4", "Edit");
    let t5 = mk_tool("5", "Grep");
    assert_eq!(
        view::tool_group_summary(&[&t1, &t3, &t4, &t5]),
        "4 tool calls · Read 1, Ran 1, Edited 1, +1 more"
    );

    // End-to-end: 3 consecutive settled tools collapse behind one expandable summary row.
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(now - 5000, "travis", ask(turn, "check everything")));
    for (id, name, target) in [("t1", "Read", "a.rs"), ("t2", "Read", "b.rs"), ("t3", "Bash", "ls")]
    {
        lines.push(line(
            now - 4000,
            "travis",
            Body::Item { turn, agent: None, item: call(id, name, target) },
        ));
        lines.push(line(
            now - 3500,
            "travis",
            Body::Item {
                turn,
                agent: None,
                item: result(
                    id,
                    Detail::Command { command: target.into(), output: "ok".into(), clipped: false },
                ),
            },
        ));
    }
    lines.push(line(
        now - 2000,
        "travis",
        Body::Item { turn, agent: None, item: said("All set.") },
    ));
    lines.push(line(
        now - 1000,
        "travis",
        Body::End { turn, outcome: Outcome::Done, detail: None },
    ));
    let Some((mut t, _)) = open(&lines) else { return };
    set_trace_open(thread(&mut t), 0, true);
    t.frame();
    t.frame();

    let salt = thread(&mut t).salt.with(turn);
    let group_id = salt.with(("tool_group", "group:t1"));
    let group_resp = t
        .ctx
        .read_response(group_id)
        .expect("consecutive settled tools render a collapsed summary row");
    assert!(
        t.ctx.read_response(salt.with(("tool", "t1"))).is_none(),
        "individual settled tools stay hidden while group is collapsed"
    );

    click(&mut t, group_resp.rect.center());
    assert!(thread(&mut t).rows[0].opened.contains("group:t1"));
    assert!(
        t.ctx.read_response(salt.with(("tool", "t1"))).is_some(),
        "clicking the group summary expands individual tool rows"
    );
}

#[test]
fn touch_layout_shows_36pt_actions_hides_rail_expands_error_and_closes_menu_on_type() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(now - 2000, "travis", ask(turn, "hello from iphone")));
    lines.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item: said("hi back") }));
    lines.push(line(now, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));
    let Some((mut t, _)) = open(&lines) else { return };
    // Measure desktop composer height first.
    t.frame();
    t.frame();
    let desktop_composer_h = thread(&mut t).text_rect.height();

    // Switch to touch mode at iPhone width.
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.size = egui::vec2(390.0, 844.0);
    // Make this turn owned by the current user so Edit is also shown.
    let me = thread(&mut t).me.clone();
    let device = thread(&mut t).device.clone();
    thread(&mut t).rows[0].view.by = me;
    thread(&mut t).rows[0].view.device = device;
    thread(&mut t).error = Some(
        "A very long connection error message that would be truncated on a narrow iPhone screen"
            .into(),
    );
    t.frame();
    t.frame();

    let touch_composer_h = thread(&mut t).text_rect.height();
    assert!(
        touch_composer_h < desktop_composer_h,
        "touch composer starts at 1 line ({touch_composer_h}) vs desktop 2 lines ({desktop_composer_h})"
    );

    let salt = thread(&mut t).salt;
    let turn_salt = salt.with(turn);
    // Rail must be hidden on touch.
    assert!(
        t.ctx.read_response(salt.with("thread_rail")).is_none(),
        "turn-marker rail must be hidden on touch"
    );
    // Copy / Edit / Fork actions are always visible on touch with >=36pt tap targets.
    for action_id in [
        turn_salt.with("copy_prompt"),
        turn_salt.with("Edit this message"),
        turn_salt.with("copy_answer"),
        turn_salt.with("Fork through this reply"),
    ] {
        let resp = t
            .ctx
            .read_response(action_id)
            .expect("touch message action must be visible without hover");
        assert!(
            resp.rect.width() >= 36.0 && resp.rect.height() >= 36.0,
            "touch action target must be >=36pt, got {:?}",
            resp.rect.size()
        );
    }

    // Error note expands when tapped.
    let err_hit = t
        .ctx
        .read_response(salt.with(("error_note", "expand")))
        .expect("error note must be tappable on touch");
    click(&mut t, err_hit.rect.center());
    assert!(thread(&mut t).error_expanded, "tapping error note expands it inline");

    // Touch model menu has >=40pt rows and auto-closes when user starts typing.
    let model_btn = t
        .ctx
        .read_response(salt.with("thread_model"))
        .expect("model picker button");
    click(&mut t, model_btn.rect.center());
    assert_eq!(thread(&mut t).touch_menu, Some(TouchMenu::Model));
    let first_row = t
        .ctx
        .read_response(salt.with(("tm_model", 0usize)))
        .expect("touch model menu row");
    assert!(
        first_row.rect.height() >= 40.0,
        "touch menu row must be >=40pt tall, got {}",
        first_row.rect.height()
    );
    t.frame_with(vec![egui::Event::Text("a".into())]);
    assert_eq!(thread(&mut t).touch_menu, None, "typing must auto-close touch model menu");
    assert_eq!(thread(&mut t).draft(), "a", "typed text must land in composer immediately");
}

#[test]
fn a_messages_plate_is_as_wide_as_its_text_wraps_and_is_selectable() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(now - 2000, "travis", ask(turn, "Short message to select.")));
    lines.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item: said("ok") }));
    lines.push(line(now, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    // Check MdEdit::measure across short, single-char, and wrapped messages (no bisection).
    let prompt = &mut thread(&mut t).rows[0].prompt;
    prompt.set_text("continue");
    let row = prompt.measure(500.0).y;
    for md in [
        "2",
        "yes",
        "continue",
        "Perfect, bring in the optional siblings too.",
        "I don't know the exact branches to merge, can you guess? Let me know what you find and we can go from there, no rush on this one.",
        "one line\nand another that is a good deal longer than the first",
    ] {
        prompt.set_text(md);
        let measured = prompt.measure(500.0);
        let tall = prompt.measure_height(500.0);
        assert!(measured.x > 0.0 && measured.x <= 500.0, "{md:?} fits in what it's given");
        assert_eq!(measured.y, tall, "{md:?} measure.y matches measure_height at 500");
        assert_eq!(
            prompt.measure_height(measured.x),
            tall,
            "{md:?} wraps no more at {} than at 500",
            measured.x
        );
        if tall == row && measured.x > prompt.row_height() + 2.0 {
            assert!(
                prompt.measure_height(measured.x - 2.0) > tall,
                "{md:?} has no room to spare at {}",
                measured.x
            );
        }
    }
    // Restore original prompt text and verify dragging selects text inside the user bubble.
    t.frame();
    t.frame();
    let fragments = &thread(&mut t).rows[0].prompt.renderer.fragments;
    let first = fragments.first().expect("prompt draws").rect;
    let last = fragments.last().unwrap().rect;
    let (from, to) = (first.left_center(), last.right_center() + egui::vec2(4.0, 0.0));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(from)]);
    t.frame_with(vec![button(from, true)]);
    t.frame_with(vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
    t.frame_with(vec![egui::Event::PointerMoved(to)]);
    t.frame_with(vec![button(to, false)]);
    t.frame();
    t.frame();

    let reader = &thread(&mut t).rows[0].prompt;
    let selection = reader.renderer.buffer.current.selection;
    assert_eq!(&reader.renderer.buffer[selection], "Short message to select.");
}

#[test]
fn thread_link_resolver_resolves_vault_file_urls_local_lines_and_artifacts() {
    use crate::resolvers::{LineRange, ResolvedLink};

    let mut t = TestWs::new();
    let plan = t.ws.core.create_at_path("/threads/GTM/plan.md").unwrap();
    t.ws.core.write_document(plan.id, b"# GTM").unwrap();
    let artifact = t.ws.core.create_at_path("/threads/chart.png").unwrap();
    t.ws.core.write_document(artifact.id, b"png").unwrap();
    let fresh = crate::file_cache::FileCache::new(&t.ws.core).unwrap();
    t.ws.files.write().unwrap().replace(fresh);

    let now = chrono::Local::now().timestamp_millis();
    let me = t.ws.core.get_account().unwrap().username.clone();
    let device = lb_thread::device_name();
    let turn = Uuid::new_v4();
    let mine =
        |body| Line { id: Uuid::new_v4(), ts: now, by: me.clone(), device: device.clone(), body };
    let mut lines = Buffer::default();
    lines.push(mine(Body::Session {
        harness: "claude_code".into(),
        native: "s1".into(),
        cwd: "/Users/dev/repo".into(),
    }));
    lines.push(mine(ask(turn, "See [plan](file:///lockbook/threads/GTM/plan.md)")));
    lines.push(mine(Body::Item {
        turn,
        agent: None,
        item: said(
            "Updated [main.rs](file:///Users/dev/repo/src/main.rs#L10-L20) and ![chart](chart.png).",
        ),
    }));
    lines.push(mine(Body::End { turn, outcome: Outcome::Done, detail: None }));

    let id = t.doc("links.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();

    {
        let chat = thread(&mut t);
        assert!(chat.has_local_refs);

        // Vault recovery works across composer, prompt, and answer.
        for resolver in [
            &chat.composer.renderer.link_resolver,
            &chat.rows[0].prompt.renderer.link_resolver,
            &chat.rows[0].answer.renderer.link_resolver,
        ] {
            assert_eq!(
                resolver.resolve_link("file:///lockbook/threads/GTM/plan.md"),
                Some(ResolvedLink::File(plan.id))
            );
        }

        // Local file:// URL with line range resolves to LocalFile with LineRange(10..=20).
        let Some(ResolvedLink::LocalFile(local)) = chat.rows[0]
            .answer
            .renderer
            .link_resolver
            .resolve_link("file:///Users/dev/repo/src/main.rs#L10-L20")
        else {
            panic!("expected LocalFile resolution for host file:// link");
        };
        assert_eq!(local.host_path, "/Users/dev/repo/src/main.rs");
        assert_eq!(local.line_range, LineRange::new(10, Some(20)));
        assert!(local.is_host_here);

        // Unimported local image resolves to LocalFile before artifact binding arrives.
        assert!(matches!(
            chat.rows[0]
                .answer
                .renderer
                .link_resolver
                .resolve_link("chart.png"),
            Some(ResolvedLink::LocalFile(_))
        ));
    }

    // Reloading with a Body::Artifact refreshes ThreadLinkResolver so chart.png opens the vault file.
    lines.push(mine(Body::Artifact {
        path: "/Users/dev/repo/chart.png".into(),
        rel_path: Some("chart.png".into()),
        file_id: artifact.id,
        turn: Some(turn),
        sha256: Some("abc".into()),
        version: None,
    }));
    thread(&mut t).reload(&lines.serialize());
    assert_eq!(
        thread(&mut t).rows[0]
            .answer
            .renderer
            .link_resolver
            .resolve_link("chart.png"),
        Some(ResolvedLink::File(artifact.id))
    );
}

#[test]
fn host_dir_and_agent_follow_latest_session_after_in_place_harness_switch() {
    let dir = std::env::temp_dir().join(format!("lb-thread-switch-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir_str = dir.to_string_lossy().to_string();

    let mut t = TestWs::new();
    let me = t.ws.core.get_account().unwrap().username.clone();
    let device = lb_thread::device_name();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mine =
        |body| Line { id: Uuid::new_v4(), ts: now, by: me.clone(), device: device.clone(), body };
    let mut lines = Buffer::default();
    lines.push(mine(Body::Session {
        harness: "claude_code".into(),
        native: "native-claude-1".into(),
        cwd: dir_str.clone(),
    }));
    lines.push(mine(ask(turn, "check the build")));
    lines.push(mine(Body::Item { turn, agent: None, item: said("Build passed.") }));
    lines.push(mine(Body::End { turn, outcome: Outcome::Done, detail: None }));

    let id = t.doc("handoff.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();

    {
        let chat = thread(&mut t);
        assert_eq!(chat.agent(), Agent::Runs(Harness::ClaudeCode));
        assert_eq!(chat.host(), Host::Here);
        assert_eq!(chat.dir(), Some(dir.clone()));
        assert!(chat.can_switch_in_place());
        chat.switch_harness_in_place(Harness::Codex);
    }

    until(&mut t, "in-place harness switch finishes", |chat| chat.handoffing.is_none());
    {
        let chat = thread(&mut t);
        assert_eq!(chat.id, id, "in-place switch keeps the same thread document");
        assert_eq!(chat.error, None);
        assert_eq!(chat.agent(), Agent::Runs(Harness::Codex));
        assert_eq!(chat.host(), Host::Here);
        assert_eq!(chat.dir(), Some(dir.clone()));
        let latest = lb_thread::latest_session(&chat.buffer).expect("latest session");
        assert_eq!(latest.harness, "codex");
        assert_eq!(latest.cwd, dir_str);
    }

    // Cross-device handoff line updates host() and dir() immediately on reload.
    let mut moved = thread(&mut t).buffer.clone();
    moved.push(Line {
        id: Uuid::new_v4(),
        ts: now + 5000,
        by: "teammate".into(),
        device: "pop-os".into(),
        body: Body::Session {
            harness: "antigravity".into(),
            native: "agy-1".into(),
            cwd: "/home/teammate/worktree".into(),
        },
    });
    thread(&mut t).reload(&moved.serialize());
    let chat = thread(&mut t);
    assert_eq!(chat.agent(), Agent::Runs(Harness::Antigravity));
    assert_eq!(chat.host(), Host::Elsewhere { by: "teammate".into(), device: "pop-os".into() });
    assert_eq!(chat.dir(), Some(PathBuf::from("/home/teammate/worktree")));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn thread_tools_marks_read_only_tools_concurrent_safe_and_mutating_sequential() {
    use lb_chat::{Call, ToolOutcome, Tools as _};
    use serde_json::json;

    let lb = crate::test_utils::ws::test_lb();
    let note = lb.create_at_path("/home/note.md").unwrap();
    lb.write_document(note.id, b"hello parallel").unwrap();
    let own = lb.create_at_path("/home/talk.thread").unwrap();
    let mut tools = tools::ThreadTools::new(lb, own.id);
    tools.prepare("/home/");

    let mk =
        |name: &str, args| Call { id: format!("c-{name}"), name: name.into(), args, echo: None };

    for (name, args) in [
        ("read", json!({"path": "/home/note.md"})),
        ("list", json!({})),
        ("search", json!({"query": "parallel"})),
    ] {
        let call = mk(name, args);
        assert!(tools.is_concurrent_safe(&call), "{name} must be concurrent-safe");
        let fut = tools
            .call_async(&call)
            .unwrap_or_else(|| panic!("{name} must return Some(fut) from call_async"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = rt.block_on(fut);
        assert!(
            matches!(outcome, ToolOutcome::Done { ok: true, .. }),
            "async {name} failed: {outcome:?}"
        );
    }

    for name in ["edit", "create", "move", "delete", "attach", "request_access"] {
        let call = mk(name, json!({}));
        assert!(!tools.is_concurrent_safe(&call), "{name} must stay sequential");
        assert!(tools.call_async(&call).is_none(), "{name} must return None from call_async");
    }
}

#[test]
fn chatgpt_continue_action_emits_signin_and_signout_lb_urls() {
    let mut t = TestWs::new();
    let id = t.doc("chat.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.size = egui::vec2(390.0, 844.0);
    {
        let chat = thread(&mut t);
        chat.set_harness_cli(Harness::ClaudeCode, "nowhere");
        chat.set_harness_cli(Harness::Codex, "nowhere");
        chat.set_harness_cli(Harness::Antigravity, "nowhere");
        chat.asked = true;
        chat.chatgpt_status = lb_chat::chatgpt::Status::default();
    }
    t.frame();
    t.frame();

    let salt = thread(&mut t).salt;
    let model_btn = t
        .ctx
        .read_response(salt.with("thread_model"))
        .expect("model picker button");
    click(&mut t, model_btn.rect.center());
    assert_eq!(thread(&mut t).touch_menu, Some(TouchMenu::Model));

    let signin_row = t
        .ctx
        .read_response(salt.with("tm_chatgpt_signin"))
        .expect("Continue with ChatGPT row");
    click(&mut t, signin_row.rect.center());
    assert!(
        t.opened_urls.iter().any(|u| u == "lb://chatgpt/signin"),
        "expected lb://chatgpt/signin in {:?}",
        t.opened_urls
    );

    // When signed in, show account status and emit lb://chatgpt/signout on sign-out.
    thread(&mut t).chatgpt_status = lb_chat::chatgpt::Status {
        signed_in: true,
        label: Some("alice@example.com".into()),
        ..Default::default()
    };
    t.frame();
    let model_btn = t
        .ctx
        .read_response(salt.with("thread_model"))
        .expect("model picker button");
    click(&mut t, model_btn.rect.center());
    let signout_row = t
        .ctx
        .read_response(salt.with("tm_chatgpt_signout"))
        .expect("Sign out of ChatGPT row");
    click(&mut t, signout_row.rect.center());
    assert!(
        t.opened_urls.iter().any(|u| u == "lb://chatgpt/signout"),
        "expected lb://chatgpt/signout in {:?}",
        t.opened_urls
    );
}

#[test]
fn artifact_modal_scans_imports_selected_and_refreshes_link_resolver() {
    use crate::resolvers::ResolvedLink;

    let dir = std::env::temp_dir().join(format!("lb-thread-art-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let plot_path = dir.join("plot.png");
    std::fs::write(&plot_path, b"\x89PNG\r\n\x1a\nplot-bytes").unwrap();

    let mut t = TestWs::new();
    let me = t.ws.core.get_account().unwrap().username.clone();
    let device = lb_thread::device_name();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mine =
        |body| Line { id: Uuid::new_v4(), ts: now, by: me.clone(), device: device.clone(), body };
    let mut lines = Buffer::default();
    lines.push(mine(Body::Session {
        harness: "claude_code".into(),
        native: "s1".into(),
        cwd: dir.to_string_lossy().into_owned(),
    }));
    lines.push(mine(ask(turn, "make a plot")));
    lines.push(mine(Body::Item {
        turn,
        agent: None,
        item: said("Here is the plot:\n\n![plot](plot.png)"),
    }));
    lines.push(mine(Body::End { turn, outcome: Outcome::Done, detail: None }));

    let id = t.doc("artifacts.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();

    assert!(thread(&mut t).has_local_refs);
    thread(&mut t).open_artifact_modal();
    until(&mut t, "artifact scan finishes", |chat| {
        matches!(
            chat.artifact_modal,
            Some(ArtifactModal { state: ArtifactModalState::Ready { .. } })
        )
    });

    let selected: Vec<_> = match &thread(&mut t).artifact_modal {
        Some(ArtifactModal { state: ArtifactModalState::Ready { items, .. } }) => {
            assert_eq!(items.len(), 1);
            assert!(items[0].1, "unimported local embed should be pre-checked");
            items
                .iter()
                .filter(|(_, checked)| *checked)
                .map(|(c, _)| c.clone())
                .collect()
        }
        _ => panic!("expected ready modal"),
    };
    thread(&mut t).start_artifact_import(selected);
    until(&mut t, "artifact import finishes", |chat| chat.artifact_modal.is_none());

    let chat = thread(&mut t);
    assert_eq!(chat.error, None);
    assert!(
        chat.updated
            .as_deref()
            .is_some_and(|m| m.contains("Imported 1 artifact"))
    );
    let artifact_id = chat
        .buffer
        .artifacts()
        .last()
        .expect("artifact binding recorded")
        .file_id;
    assert_eq!(
        chat.rows[0]
            .answer
            .renderer
            .link_resolver
            .resolve_link("plot.png"),
        Some(ResolvedLink::File(artifact_id))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dir_ignores_lockbook_vault_root_and_empty_cwd() {
    let mut t = TestWs::new();
    let mut lines = Buffer::default();
    lines.push(line(
        0,
        "travis",
        Body::Session { harness: lb_chat::HARNESS.into(), native: String::new(), cwd: "/".into() },
    ));
    let id = t.doc("lb-cwd.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);

    let chat = thread(&mut t);
    assert_eq!(chat.dir(), None, "Lockbook session cwd '/' must never leak as local filesystem dir");

    // Empty harness session cwd must also be ignored.
    chat.buffer.push(line(
        1,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "n1".into(), cwd: "   ".into() },
    ));
    chat.prefs.dir = Some(PathBuf::from("/explicit/folder"));
    assert_eq!(chat.dir(), Some(PathBuf::from("/explicit/folder")));
}

#[test]
fn touch_menu_clears_text_rect_anchors_above_composer_and_clears_auth_for_lockbook() {
    let mut t = TestWs::new();
    let id = t.doc("touch-menu.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.size = egui::vec2(390.0, 844.0);
    {
        let chat = thread(&mut t);
        chat.set_harness_cli(Harness::ClaudeCode, "nowhere");
        chat.set_harness_cli(Harness::Codex, "nowhere");
        chat.set_harness_cli(Harness::Antigravity, "nowhere");
        chat.asked = true;
        chat.touch_menu = Some(TouchMenu::Auth);
    }
    // TouchMenu::Auth clears for Lockbook agent (which uses Lockbook permissions directly).
    t.frame();
    assert_eq!(
        thread(&mut t).touch_menu,
        None,
        "TouchMenu::Auth clears for Lockbook agent"
    );

    // Record composer text_rect before opening the touch menu.
    let closed_out = t.frame();
    let composer_rect = closed_out
        .text_interaction_rect
        .expect("composer has text_interaction_rect when closed");

    let salt = thread(&mut t).salt;
    let model_btn = t
        .ctx
        .read_response(salt.with("thread_model"))
        .expect("model picker button");
    click(&mut t, model_btn.rect.center());
    assert_eq!(thread(&mut t).touch_menu, Some(TouchMenu::Model));

    let open_out = t.frame();
    assert!(
        open_out.text_interaction_rect.is_none(),
        "touch menu must clear text_interaction_rect so iOS TextPage doesn't intercept touches"
    );
    assert!(thread(&mut t).will_consume_touch(composer_rect.center()));

    // Menu panel must sit above the composer text rect (no overlap).
    let menu_rect = t
        .ctx
        .read_response(salt.with("thread_touch_menu"))
        .expect("touch menu area")
        .rect;
    assert!(
        menu_rect.bottom() <= composer_rect.top(),
        "touch menu ({menu_rect:?}) must not overlap composer ({composer_rect:?})"
    );

    // Tapping outside dismisses the menu via the full-screen backdrop.
    click(&mut t, pos2(10.0, 10.0));
    assert_eq!(thread(&mut t).touch_menu, None, "tapping outside must dismiss touch menu");
}

#[test]
fn sticky_follow_releases_on_ipad_trackpad_scroll_without_hover_and_fine_drag() {
    let (lines, _) = exchange(6);
    let Some((mut t, _)) = open(&lines) else { return };
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.size = egui::vec2(768.0, 1024.0);
    t.frame();
    t.frame();
    assert!(thread(&mut t).following);

    // iPad trackpad two-finger scroll arrives with hover_pos == None (mouse_gone after scroll).
    t.frame_with(vec![egui::Event::PointerGone]);
    t.frame_with(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 18.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert!(
        !thread(&mut t).following,
        "iPad trackpad upward scroll without hover_pos must release follow"
    );

    // Re-latch follow, then test fine 120Hz upward touch drag (0.25pt delta).
    thread(&mut t).jump = true;
    t.frame();
    assert!(thread(&mut t).following);
    let start = pos2(t.size.x / 2.0, t.size.y / 2.0);
    t.frame_with(vec![
        egui::Event::PointerMoved(start),
        egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    t.frame_with(vec![egui::Event::PointerMoved(pos2(start.x, start.y + 0.25))]);
    assert!(
        !thread(&mut t).following,
        "fine 120Hz upward drag (>0.0pt) must release follow"
    );
}

#[test]
fn ios_hardware_enter_inside_open_code_fence_inserts_newline() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.frame();
    t.frame();

    t.frame_with(vec![egui::Event::Text("```rust".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).rows.len() + thread(&mut t).sending.len(), 0);
    assert_eq!(
        thread(&mut t).draft(),
        "```rust\n",
        "iOS hardware keyboard Enter inside an open code fence must insert a newline"
    );
}

#[test]
fn chatgpt_auth_generation_change_kicks_config_reload() {
    let mut t = TestWs::new();
    let id = t.doc("auth-gen.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);
    {
        let chat = thread(&mut t);
        chat.set_harness_cli(Harness::ClaudeCode, "nowhere");
        chat.set_harness_cli(Harness::Codex, "nowhere");
        chat.set_harness_cli(Harness::Antigravity, "nowhere");
        chat.asked = true;
        // Simulate an older auth generation than the current global generation.
        chat.chatgpt_auth_gen = lb_chat::chatgpt::auth_generation().wrapping_sub(1);
    }
    t.frame();
    let chat = thread(&mut t);
    assert_eq!(chat.chatgpt_auth_gen, lb_chat::chatgpt::auth_generation());
    assert!(
        chat.offering.is_some() || !chat.asked,
        "auth generation change must trigger model/config reload"
    );
}

#[test]
fn md_edit_measure_handles_short_words_and_non_integer_max() {
    let lb = offline_test_lb();
    let t = TestWs::on(&lb);
    let mut prompt = MdEdit::measured_prose(t.ctx.clone());
    prompt.renderer.layout.row_height = COMPOSER_TEXT_SIZE;

    // Short words like "yes" previously collapsed to 16pt via binary search hitting
    // MdRender::height's `width < row_height => 0.0` cliff and wrapped into "y\nes".
    for short in ["2", "ok", "yes", "no", "- a"] {
        prompt.set_text(short);
        for max in [186.8f32, 350.0, 400.0] {
            let size = prompt.measure(max);
            let h_at_max = prompt.measure_height(max);
            assert!(
                size.x >= COMPOSER_TEXT_SIZE && size.x <= max,
                "expected {short:?} measured width in [{COMPOSER_TEXT_SIZE}, {max}], got {size:?}"
            );
            assert_eq!(size.y, h_at_max, "{short:?} measure.y must match height at {max}");
            assert_eq!(
                prompt.measure_height(size.x),
                h_at_max,
                "{short:?} must stay on the same row count when laid out at measured width {}",
                size.x
            );
        }
    }

    let md = "Can you summarize the mobile touch ergonomics changes we landed for iPhone?";
    prompt.set_text(md);
    for max in [186.8f32, 186.3, 186.95, 390.5] {
        let size = prompt.measure(max);
        assert!(
            size.x.is_finite() && size.x > 0.0 && size.x <= max,
            "expected measured width in (0, {max}], got {}",
            size.x
        );
        assert_eq!(
            prompt.measure_height(size.x),
            prompt.measure_height(max),
            "measured width {} must keep the same wrapped height as {max}",
            size.x
        );
    }
    assert_eq!(prompt.measure(0.0), egui::Vec2::ZERO);
    assert_eq!(prompt.measure(f32::NAN), egui::Vec2::ZERO);
}

#[test]
fn imported_artifact_image_embed_resolves_to_vault_file_when_missing_on_disk() {
    let mut t = TestWs::new();
    // Create a vault image file (the imported artifact destination).
    let vault_img_id = t.doc("latency_p99.png", "not-a-real-png-but-valid-vault-doc");
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let missing_host_path = "/definitely/missing/on/disk/repo/charts/latency_p99.png";
    assert!(!std::path::Path::new(missing_host_path).exists());

    let mut lines = Buffer::default();
    lines.push(line(
        now - 3000,
        "travis",
        Body::Session {
            harness: "claude_code".into(),
            native: "sess".into(),
            cwd: "/definitely/missing/on/disk/repo".into(),
        },
    ));
    lines.push(line(now - 2000, "travis", ask(turn, "Plot latency")));
    lines.push(line(
        now - 1500,
        "travis",
        Body::Item {
            turn,
            agent: None,
            item: said("Here is the chart:\n\n![chart](charts/latency_p99.png)"),
        },
    ));
    lines.push(line(
        now - 1200,
        "travis",
        Body::Artifact {
            path: missing_host_path.into(),
            rel_path: Some("charts/latency_p99.png".into()),
            file_id: vault_img_id,
            turn: Some(turn),
            sha256: Some("abc123".into()),
            version: None,
        },
    ));
    lines.push(line(now - 1000, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));

    let thread_id = t.doc("artifact-embed.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(thread_id, true, true);
    t.idle(thread_id);

    let chat = thread(&mut t);
    let resolver = chat.thread_link_resolver(Some(turn));
    let embeds = ImageEmbedResolver::new(chat.images.clone(), thread_id)
        .with_thread_links(resolver, chat.embed_gen);

    assert_eq!(
        embeds.locate_key("charts/latency_p99.png"),
        Some((crate::widgets::image_cache::ImageKey::File(vault_img_id), false)),
        "imported Body::Artifact image embed must resolve to ImageKey::File without waiting even when host file is missing on disk"
    );
    assert_eq!(
        embeds.locate_key(missing_host_path),
        Some((crate::widgets::image_cache::ImageKey::File(vault_img_id), false)),
        "absolute host path matching Body::Artifact must also resolve to ImageKey::File"
    );
}

#[test]
fn openai_model_display_names_and_minimap_fence_stripping() {
    assert_eq!(view::display_model_name("o3"), "o3");
    assert_eq!(view::display_model_name("o3-mini"), "o3 mini");
    assert_eq!(view::display_model_name("o4-mini"), "o4 mini");
    assert_eq!(view::display_model_name("o1-preview"), "o1 preview");
    assert_eq!(view::display_model_name("gpt-5.4-mini"), "GPT-5.4 mini");
    assert_eq!(view::display_model_name("gpt-5.3-codex"), "GPT-5.3 Codex");
    assert_eq!(view::display_model_name("gpt-4o-mini"), "GPT-4o mini");
    assert_eq!(view::display_model_name("claude-sonnet-5-5"), "Sonnet 5.5");

    let fenced = "Fix this panic:\n```rust\nfn main() { panic!(); }\n```\nPlease check tests.";
    let preview = view::strip_code_fences_for_preview(fenced);
    assert!(!preview.contains("```"), "preview must strip raw code fence markers: {preview}");
    assert!(preview.contains("Fix this panic:"));
    assert!(preview.contains("fn main()"));
}

#[test]
fn workspace_modal_barrier_blocks_cmd_w_and_cmd_2_and_restores_composer_focus() {
    let mut t = TestWs::new();
    let thread_id = t.doc("modal-barrier.thread", "");
    let note_id = t.doc("other.md", "hello");
    t.ws.open_file(thread_id, true, true);
    t.idle(thread_id);
    t.ws.open_file(note_id, false, true);
    t.idle(note_id);
    // Return to tab 0 (the thread).
    t.ws.make_current(0);
    t.frame();
    t.frame();

    let composer_id = thread(&mut t).salt.with("thread_composer");
    assert_eq!(t.ws.tab_strip.len(), 2);
    assert_eq!(t.ws.current_slot_index(), Some(0));
    assert!(!t.ws.has_modal_open());
    assert!(t.ctx.memory(|m| m.has_focus(composer_id)));

    let cmd_key = |k: egui::Key| egui::Event::Key {
        key: k,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };

    // 1. Open ImportArtifacts modal: Workspace::has_modal_open() must block Cmd+W & Cmd+2,
    // and composer focus must be surrendered while the modal is open.
    thread(&mut t).artifact_modal = Some(ArtifactModal {
        state: ArtifactModalState::Ready { items: vec![], conflicts: HashSet::new() },
    });
    assert!(t.ws.has_modal_open());
    t.frame();
    assert!(
        !t.ctx.memory(|m| m.has_focus(composer_id)),
        "composer must surrender focus while ImportArtifacts is open"
    );

    t.frame_with(vec![cmd_key(egui::Key::W)]);
    assert_eq!(t.ws.tab_strip.len(), 2, "Cmd+W must be blocked while ImportArtifacts is open");
    assert_eq!(t.ws.current_slot_index(), Some(0));

    t.frame_with(vec![cmd_key(egui::Key::Num2)]);
    assert_eq!(
        t.ws.current_slot_index(),
        Some(0),
        "Cmd+2 must be blocked while ImportArtifacts is open"
    );

    // Pressing Escape closes ImportArtifacts and restores focus on the SAME frame (no 1-frame None gap).
    t.frame_with(vec![key(egui::Key::Escape)]);
    assert!(thread(&mut t).artifact_modal.is_none());
    assert!(!t.ws.has_modal_open());
    assert_eq!(
        t.ctx.memory(|m| m.focused()),
        Some(composer_id),
        "closing ImportArtifacts via Escape must restore composer focus immediately"
    );

    // 2. Open AccessReview modal: must also block Cmd+W & Cmd+2, surrender composer focus,
    // and restore focus immediately on Escape.
    let asking = Asking {
        path: "/tmp/secret".into(),
        reason: "Need to inspect logs".into(),
        write: false,
    };
    {
        let chat = thread(&mut t);
        chat.asking = Some(asking.clone());
        chat.reviewing = Some(asking);
    }
    assert!(t.ws.has_modal_open());
    t.frame();
    assert!(
        !t.ctx.memory(|m| m.has_focus(composer_id)),
        "composer must surrender focus while AccessReview is open"
    );

    t.frame_with(vec![cmd_key(egui::Key::W)]);
    assert_eq!(t.ws.tab_strip.len(), 2, "Cmd+W must be blocked while AccessReview is open");
    t.frame_with(vec![cmd_key(egui::Key::Num2)]);
    assert_eq!(
        t.ws.current_slot_index(),
        Some(0),
        "Cmd+2 must be blocked while AccessReview is open"
    );

    t.frame_with(vec![key(egui::Key::Escape)]);
    assert!(thread(&mut t).reviewing.is_none());
    assert!(!t.ws.has_modal_open());
    assert_eq!(
        t.ctx.memory(|m| m.focused()),
        Some(composer_id),
        "closing AccessReview via Escape must restore composer focus immediately"
    );
}

#[test]
fn touch_menu_consumes_escape_key() {
    let mut t = TestWs::new();
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    let thread_id = t.doc("touch-esc.thread", "");
    t.ws.open_file(thread_id, true, true);
    t.idle(thread_id);
    t.frame();
    t.frame();

    thread(&mut t).touch_menu = Some(TouchMenu::Model);
    t.frame();
    assert!(thread(&mut t).touch_menu.is_some());

    // Send Escape and confirm the touch menu closes AND consumes the key event.
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, t.size)),
        events: vec![key(egui::Key::Escape)],
        ..Default::default()
    };
    let mut escape_remaining = true;
    let mut full = t.ctx.run_pass(input, |ctx| {
        ctx.root_ui(|ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = t.ws.show(ui);
            });
        });
        escape_remaining = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    });
    full.textures_delta.clear();

    assert!(thread(&mut t).touch_menu.is_none(), "Escape must close touch menu");
    assert!(!escape_remaining, "touch menu must consume Escape so it never leaks");
}

#[test]
fn host_local_image_embed_resolves_before_import_and_switches_to_artifact_after_import() {
    use crate::widgets::image_cache::ImageKey;

    let mut t = TestWs::new();
    let vault_img_id = t.doc("latency_p99.png", "not-a-real-png-but-valid-vault-doc");
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let repo_dir = "/tmp/test-host-repo";
    let expected_local = std::path::PathBuf::from(format!("{repo_dir}/charts/latency_p99.png"));
    let me = t.ws.core.get_account().unwrap().username.clone();
    let my_device = cached_device_name();

    let mut lines = Buffer::default();
    let mut session = line(
        now - 3000,
        &me,
        Body::Session {
            harness: "claude_code".into(),
            native: "sess".into(),
            cwd: repo_dir.into(),
        },
    );
    session.device = my_device.clone();
    lines.push(session);
    let mut start = line(now - 2000, &me, ask(turn, "Plot latency"));
    start.device = my_device.clone();
    lines.push(start);
    lines.push(line(
        now - 1500,
        &me,
        Body::Item {
            turn,
            agent: None,
            item: said("Here is the chart:\n\n![chart](charts/latency_p99.png)"),
        },
    ));
    lines.push(line(now - 1000, &me, Body::End { turn, outcome: Outcome::Done, detail: None }));

    let thread_id =
        t.doc("host-local-embed.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(thread_id, true, true);
    t.idle(thread_id);

    // 1. On the host machine BEFORE import, relative local image resolves to ImageKey::LocalFile.
    {
        let chat = thread(&mut t);
        assert_eq!(chat.host(), Host::Here);
        let resolver = chat.thread_link_resolver(Some(turn));
        let embeds = ImageEmbedResolver::new(chat.images.clone(), thread_id)
            .with_thread_links(resolver, chat.embed_gen);

        assert_eq!(
            embeds.locate_key("charts/latency_p99.png"),
            Some((ImageKey::LocalFile(expected_local.clone()), false)),
            "host-local image embed must resolve to ImageKey::LocalFile before import on host"
        );
        assert_eq!(
            embeds.locate_key("scripts/run.sh"),
            None,
            "executable local paths must never resolve as image embeds"
        );
    }

    // 2. After Body::Artifact is recorded, the same embed resolves to ImageKey::File(vault_img_id).
    lines.push(line(
        now - 500,
        "travis",
        Body::Artifact {
            path: expected_local.to_string_lossy().into_owned(),
            rel_path: Some("charts/latency_p99.png".into()),
            file_id: vault_img_id,
            turn: Some(turn),
            sha256: Some("abc123".into()),
            version: None,
        },
    ));
    {
        let chat = thread(&mut t);
        chat.reload(&lines.serialize());
        let resolver = chat.thread_link_resolver(Some(turn));
        let embeds = ImageEmbedResolver::new(chat.images.clone(), thread_id)
            .with_thread_links(resolver, chat.embed_gen);

        assert_eq!(
            embeds.locate_key("charts/latency_p99.png"),
            Some((ImageKey::File(vault_img_id), false)),
            "after import, Body::Artifact must take precedence and resolve to ImageKey::File"
        );
    }

    // 3. On a different device (Host::Elsewhere), an unimported local image must NOT resolve to LocalFile.
    let mut remote_lines = Buffer::default();
    let mut remote_session = line(
        now - 3000,
        "other-user",
        Body::Session {
            harness: "claude_code".into(),
            native: "sess".into(),
            cwd: repo_dir.into(),
        },
    );
    remote_session.device = "other-machine".into();
    remote_lines.push(remote_session);
    let mut remote_start = line(now - 2000, "other-user", ask(turn, "Plot latency"));
    remote_start.device = "other-machine".into();
    remote_lines.push(remote_start);
    remote_lines.push(line(
        now - 1000,
        "other-user",
        Body::End { turn, outcome: Outcome::Done, detail: None },
    ));
    let remote_thread_id = t.doc(
        "remote-local-embed.thread",
        &String::from_utf8(remote_lines.serialize()).unwrap(),
    );
    t.ws.open_file(remote_thread_id, true, true);
    t.idle(remote_thread_id);
    {
        let chat = thread(&mut t);
        assert!(matches!(chat.host(), Host::Elsewhere { .. }));
        let resolver = chat.thread_link_resolver(Some(turn));
        let embeds = ImageEmbedResolver::new(chat.images.clone(), remote_thread_id)
            .with_thread_links(resolver, chat.embed_gen);
        assert_eq!(
            embeds.locate_key("charts/latency_p99.png"),
            None,
            "unimported host-local image must not resolve to LocalFile on a non-host device"
        );
    }
}

#[test]
fn clicking_embedded_images_in_thread_opens_vault_and_local_targets() {
    use crate::tab::markdown_editor::widget::utils::wrap_layout::FragmentContent;
    use crate::widgets::image_cache::encode_png as png;
    use lb_rs::model::file_metadata::FileType;

    let mut t = TestWs::new();
    t.size = egui::vec2(900.0, 1200.0);
    let root = t.ws.core.get_root().unwrap().id;
    let shot = t
        .ws
        .create_file_at(root, "shot.png", FileType::Document, false)
        .unwrap();
    let picture = egui::ColorImage::filled([120, 80], egui::Color32::BLUE);
    t.ws.core
        .write_document(shot.id, &png(&picture).unwrap())
        .unwrap();

    // Create a real host-local PNG on disk so clicking it opens in-app (`prefer_in_app_local_files`).
    let tmp_dir = std::env::temp_dir().join(format!("lb-thread-img-click-{}", Uuid::new_v4()));
    let charts_dir = tmp_dir.join("charts");
    std::fs::create_dir_all(&charts_dir).unwrap();
    let local_png = charts_dir.join("latency_p99.png");
    std::fs::write(&local_png, png(&picture).unwrap()).unwrap();
    t.ws.prefer_in_app_local_files = true;

    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let me = t.ws.core.get_account().unwrap().username.clone();
    let my_device = cached_device_name();

    let mut lines = Buffer::default();
    let mut session = line(
        now - 4000,
        &me,
        Body::Session {
            harness: "claude_code".into(),
            native: "sess".into(),
            cwd: tmp_dir.to_string_lossy().into_owned(),
        },
    );
    session.device = my_device.clone();
    lines.push(session);
    let mut start = line(now - 3000, &me, ask(turn, "Check ![prompt shot](shot.png)"));
    start.device = my_device;
    lines.push(start);
    lines.push(line(
        now - 2500,
        &me,
        Body::Item { turn, agent: None, item: call("c_img", "screenshot", "screen") },
    ));
    lines.push(line(
        now - 2450,
        &me,
        Body::Item {
            turn,
            agent: None,
            item: Item::Picture { call: "c_img".into(), path: "shot.png".into() },
        },
    ));
    lines.push(line(
        now - 2400,
        &me,
        Body::Item { turn, agent: None, item: result("c_img", Detail::None) },
    ));
    lines.push(line(
        now - 2000,
        &me,
        Body::Item {
            turn,
            agent: None,
            item: said("Answer vault:\n\n![answer shot](shot.png)\n\nLocal chart:\n\n![chart](charts/latency_p99.png)"),
        },
    ));
    lines.push(line(now - 1000, &me, Body::End { turn, outcome: Outcome::Done, detail: None }));

    let thread_id = t.doc("img-click.thread", &String::from_utf8(lines.serialize()).unwrap());
    let embed_rects = |fragments: &[crate::tab::markdown_editor::widget::utils::wrap_layout::Fragment]| -> Vec<egui::Rect> {
        fragments
            .iter()
            .filter(|f| matches!(f.content, FragmentContent::Embed { .. }))
            .map(|f| f.rect)
            .collect()
    };

    let reopen_thread = |t: &mut TestWs, step: &str| {
        t.ws.open_file(thread_id, true, false);
        t.idle(thread_id);
        set_trace_open(thread(t), 0, true);
        for _ in 0..40 {
            t.frame();
            if let Some(chat) = opened(t) {
                let row = &chat.rows[0];
                if !embed_rects(&row.prompt.renderer.fragments).is_empty()
                    && row
                        .shots
                        .values()
                        .next()
                        .is_some_and(|s| !embed_rects(&s.renderer.fragments).is_empty())
                    && embed_rects(&row.answer.renderer.fragments).len() >= 2
                {
                    // One more frame so pre_render's `interact_fragments` registers
                    // the newly laid-out image rects in egui's hit-test cache.
                    t.frame();
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let dest = t.ws.current_dest().cloned();
        let details = opened(t).map(|chat| {
            let row = &chat.rows[0];
            (
                embed_rects(&row.prompt.renderer.fragments).len(),
                row.shots
                    .values()
                    .next()
                    .map(|s| embed_rects(&s.renderer.fragments).len()),
                embed_rects(&row.answer.renderer.fragments).len(),
                chat.machine.fold_entry(row.view.id.into_bytes()),
            )
        });
        panic!("step {step}: images not laid out; dest={dest:?}, details={details:?}");
    };

    let hover_cursor = |t: &mut TestWs, pos: Pos2| -> egui::CursorIcon {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, t.size)),
            events: vec![egui::Event::PointerMoved(pos)],
            ..Default::default()
        };
        let mut full = t.ctx.run_pass(input, |ctx| {
            ctx.root_ui(|ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = t.ws.show(ui);
                });
            });
        });
        full.textures_delta.clear();
        full.platform_output.cursor_icon
    };

    reopen_thread(&mut t, "1-answer-vault");

    // 1. Hovering and clicking embedded vault image in assistant answer opens shot.png as a Lockbook tab.
    let answer_imgs = embed_rects(&thread(&mut t).rows[0].answer.renderer.fragments);
    assert_eq!(
        hover_cursor(&mut t, answer_imgs[0].center()),
        egui::CursorIcon::PointingHand,
        "hovering a clickable embedded image in a thread must show pointing hand"
    );
    click(&mut t, answer_imgs[0].center());
    t.frame();
    assert_eq!(
        t.ws.current_dest().cloned(),
        Some(crate::tab::Destination::File(shot.id)),
        "clicking embedded vault image in answer must open its Lockbook tab"
    );

    // 2. Return to thread tab and click the host-local embedded image in assistant answer.
    reopen_thread(&mut t, "2-answer-local");
    let answer_imgs = embed_rects(&thread(&mut t).rows[0].answer.renderer.fragments);
    click(&mut t, answer_imgs[1].center());
    // Local file resolution runs off the UI thread before opening the tab.
    let started = Instant::now();
    loop {
        t.frame();
        if matches!(
            t.ws.current_dest(),
            Some(crate::tab::Destination::LocalFile(p))
                if p == &local_png || p.canonicalize().ok() == local_png.canonicalize().ok()
        ) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "clicking embedded host-local image in answer must open via LocalFile pipeline; got {:?}",
            t.ws.current_dest()
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // 3. Return to thread tab and click the embedded vault image in the user prompt bubble.
    reopen_thread(&mut t, "3-prompt-vault");
    let prompt_imgs = embed_rects(&thread(&mut t).rows[0].prompt.renderer.fragments);
    click(&mut t, prompt_imgs[0].center());
    t.frame();
    assert_eq!(
        t.ws.current_dest().cloned(),
        Some(crate::tab::Destination::File(shot.id)),
        "clicking embedded vault image in prompt bubble must open its Lockbook tab"
    );

    // 4. Return to thread tab and click the tool-returned picture (`shots` MdEdit).
    reopen_thread(&mut t, "4-tool-shot");
    let shot_img = thread(&mut t)
        .rows[0]
        .shots
        .values()
        .next()
        .and_then(|s| embed_rects(&s.renderer.fragments).into_iter().next())
        .unwrap();
    assert_eq!(
        hover_cursor(&mut t, shot_img.center()),
        egui::CursorIcon::PointingHand,
        "hovering a tool-returned picture in a thread must show pointing hand"
    );
    click(&mut t, shot_img.center());
    t.frame();
    assert_eq!(
        t.ws.current_dest().cloned(),
        Some(crate::tab::Destination::File(shot.id)),
        "clicking tool-returned picture in thread trace must open its Lockbook tab"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn lockbook_two_tier_provider_grouping_and_chatgpt_urls() {
    let models = vec![
        ModelInfo { id: "apple-on-device".into(), ..Default::default() },
        ModelInfo { id: "gpt-5.4-mini".into(), ..Default::default() },
        ModelInfo { id: "o3".into(), ..Default::default() },
        ModelInfo { id: "claude-sonnet-5-5".into(), ..Default::default() },
    ];
    let groups = view::group_lockbook_models(&models);
    assert_eq!(groups.on_device, vec![("Apple on device".into(), Some("apple-on-device".into()))]);
    assert_eq!(
        groups.chatgpt,
        vec![
            ("GPT-5.4 mini".into(), Some("gpt-5.4-mini".into())),
            ("o3".into(), Some("o3".into())),
        ]
    );
    assert_eq!(groups.anthropic, vec![("Sonnet 5.5".into(), Some("claude-sonnet-5-5".into()))]);

    // Verify TouchMenu::Model renders all three provider sub-groups cleanly under Lockbook,
    // emits lb://chatgpt/signin & lb://chatgpt/signout, and keeps ChatGPT out of top-level harnesses.
    let mut t = TestWs::new();
    let id = t.doc("two-tier.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    t.size = egui::vec2(390.0, 844.0);
    {
        let chat = thread(&mut t);
        chat.set_harness_cli(Harness::ClaudeCode, "nowhere");
        chat.set_harness_cli(Harness::Codex, "nowhere");
        chat.set_harness_cli(Harness::Antigravity, "nowhere");
        chat.asked = true;
        chat.keyed = false;
        chat.chatgpt_status = lb_chat::chatgpt::Status::default();
        chat.models = vec![ModelInfo { id: "apple-on-device".into(), ..Default::default() }];
    }
    t.frame();
    t.frame();

    let salt = thread(&mut t).salt;
    let model_btn = t
        .ctx
        .read_response(salt.with("thread_model"))
        .expect("model picker button");
    click(&mut t, model_btn.rect.center());
    assert_eq!(thread(&mut t).touch_menu, Some(TouchMenu::Model));

    // Signed-out state: On-Device model + quiet ChatGPT sign-in + quiet Anthropic add-key row.
    assert!(
        t.ctx.read_response(salt.with(("tm_lb_on_device", 0usize))).is_some(),
        "On-Device section must list Apple on device"
    );
    let signin_row = t
        .ctx
        .read_response(salt.with("tm_chatgpt_signin"))
        .expect("Sign in with ChatGPT row");
    assert!(
        t.ctx.read_response(salt.with("tm_anthropic_key")).is_some(),
        "Anthropic section must show Add an Anthropic key… when unkeyed"
    );
    click(&mut t, signin_row.rect.center());
    assert!(
        t.opened_urls.iter().any(|u| u == "lb://chatgpt/signin"),
        "expected lb://chatgpt/signin in {:?}",
        t.opened_urls
    );

    // Signed-in + keyed state: live ChatGPT models + Sign out + live Anthropic models.
    {
        let chat = thread(&mut t);
        chat.keyed = true;
        chat.chatgpt_status = lb_chat::chatgpt::Status {
            signed_in: true,
            label: Some("travis@example.com".into()),
            ..Default::default()
        };
        chat.models = models;
    }
    t.frame();
    let model_btn = t
        .ctx
        .read_response(salt.with("thread_model"))
        .expect("model picker button");
    click(&mut t, model_btn.rect.center());

    assert!(t.ctx.read_response(salt.with(("tm_lb_on_device", 0usize))).is_some());
    assert!(t.ctx.read_response(salt.with(("tm_lb_chatgpt", 0usize))).is_some());
    assert!(t.ctx.read_response(salt.with(("tm_lb_chatgpt", 1usize))).is_some());
    assert!(t.ctx.read_response(salt.with(("tm_lb_anthropic", 0usize))).is_some());
    assert!(
        t.ctx.read_response(salt.with("tm_anthropic_key")).is_none(),
        "Add an Anthropic key… must hide once keyed"
    );
    let signout_row = t
        .ctx
        .read_response(salt.with("tm_chatgpt_signout"))
        .expect("Sign out row under ChatGPT group");
    click(&mut t, signout_row.rect.center());
    assert!(
        t.opened_urls.iter().any(|u| u == "lb://chatgpt/signout"),
        "expected lb://chatgpt/signout in {:?}",
        t.opened_urls
    );
}

#[test]
fn intermediate_item_said_renders_as_markdown_prose_not_muted_thinking_trace() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(
        now - 6000,
        "travis",
        Body::Session {
            harness: "claude_code".into(),
            native: "s1".into(),
            cwd: DIR.into(),
        },
    ));
    lines.push(line(now - 5000, "travis", ask(turn, "Summarize and run tests")));
    for item in [
        Item::Thought { text: "Internal reasoning trace".into() },
        call("c1", "Read", "src/lib.rs"),
        result("c1", Detail::None),
        said("**Summary**\n1. Item"),
        call("c2", "Bash", "cargo test"),
        result("c2", Detail::None),
        said("Final"),
    ] {
        lines.push(line(now - 3000, "travis", Body::Item { turn, agent: None, item }));
    }
    lines.push(line(now - 1000, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));

    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    // When the turn has a final `view.answer` and its trace is folded, intermediate `Item::Said`
    // passing remarks stay folded inside `Worked for ...` rather than rendering outside as a
    // second response; expanding the trace renders them as indented parsed Markdown prose.
    let said_idx = {
        let row = &thread(&mut t).rows[0];
        assert_eq!(row.trace, Rect::NOTHING, "thinking & tool trace starts folded");
        assert_eq!(row.view.answer, "Final");
        assert_eq!(row.said.len(), 1, "only intermediate Step::Said gets a Markdown prose reader");
        let (&idx, reader) = row.said.iter().next().unwrap();
        assert!(
            reader.renderer.fragments.is_empty(),
            "intermediate Step::Said stays folded while a final answer exists"
        );
        // Verify `Item::Thought` was NOT placed into `row.said`.
        assert!(
            !row.said
                .values()
                .any(|r| r.renderer.buffer.current.text.contains("Internal reasoning")),
            "Item::Thought must remain in the muted trace, not in Markdown prose readers"
        );
        idx
    };

    // Expanding the trace renders Thought/Tools in the collapsible gutter while intermediate
    // `Step::Said` renders as indented parsed Markdown prose via its `MdEdit`.
    set_trace_open(thread(&mut t), 0, true);
    t.frame();
    t.frame();
    let row = &thread(&mut t).rows[0];
    assert_ne!(row.trace, Rect::NOTHING, "expanded trace draws");
    let reader = row.said.get(&said_idx).expect("intermediate Step::Said reader");
    assert_eq!(reader.renderer.buffer.current.text, "**Summary**\n1. Item");
    assert!(!reader.renderer.fragments.is_empty());
    let has_bold_summary = reader.renderer.fragments.iter().any(|f| {
        f.style_stack.last().is_some_and(|s| s.format.bold)
            && reader.renderer.buffer[f.source_range].contains("Summary")
    });
    assert!(has_bold_summary, "intermediate Step::Said must render **Summary** as bold Markdown");
    assert!(!row.answer.renderer.fragments.is_empty());
}

#[test]
fn continue_here_in_place_respects_idle_vs_active_elsewhere_host() {
    let now = chrono::Local::now().timestamp_millis();
    // sample(now) has turn 0 done and turn 1 actively open on travis-mac.
    let (lines, underway) = sample(now);
    let Some((mut t, id)) = open(&lines) else { return };
    t.frame();
    t.frame();

    assert!(matches!(thread(&mut t).host(), Host::Elsewhere { .. }));
    assert!(thread(&mut t).running_elsewhere(), "open turn on other device marks running_elsewhere");

    // While active elsewhere, clicking `"Continue here…"` must be disabled and NOT open the modal.
    let salt = thread(&mut t).salt;
    let continue_btn = t
        .ctx
        .read_response(salt.with("thread_continue_here"))
        .expect("Continue here… button");
    click(&mut t, continue_btn.rect.center());
    assert!(
        thread(&mut t).continue_modal.is_none(),
        "Continue here… must stay disabled while a turn is running on another device"
    );

    // End the remote turn so the thread is idle on the other device.
    let mut idle_lines = thread(&mut t).buffer.clone();
    idle_lines.push(line(
        now,
        "travis",
        Body::End { turn: underway, outcome: Outcome::Done, detail: None },
    ));
    t.ws.core
        .write_document(id, &idle_lines.serialize())
        .unwrap();
    thread(&mut t).reload(&idle_lines.serialize());
    t.frame();
    t.frame();
    assert!(!thread(&mut t).running_elsewhere());

    // Now clicking `"Continue here…"` opens the lightweight DS modal.
    let continue_btn = t
        .ctx
        .read_response(salt.with("thread_continue_here"))
        .expect("Continue here… button");
    click(&mut t, continue_btn.rect.center());
    assert!(thread(&mut t).continue_modal.is_some());
    assert!(t.ws.has_modal_open());

    // Confirming with a local folder claims the thread IN PLACE (same document id, Host::Here).
    let local_dir = std::env::temp_dir().join(format!("lb-continue-here-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&local_dir).unwrap();
    thread(&mut t).continue_modal.as_mut().unwrap().dir = Some(local_dir.clone());
    t.frame();
    let confirm_btn = t
        .ctx
        .read_response(salt.with("continue_confirm_btn"))
        .expect("Continue here modal confirm button");
    click(&mut t, confirm_btn.rect.center());
    until(&mut t, "in-place pull-handoff finishes", |chat| chat.handoffing.is_none());

    let chat = thread(&mut t);
    assert_eq!(chat.id, id, "Continue here must keep the same .thread document");
    assert_eq!(chat.error, None);
    assert_eq!(chat.host(), Host::Here);
    assert_eq!(chat.dir(), Some(local_dir.clone()));
    assert!(chat.continue_modal.is_none());
    let _ = std::fs::remove_dir_all(&local_dir);
}

#[test]
fn deferred_harness_switch_waits_until_next_message_sends() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("first on claude".into());
    until(&mut t, "first turn ends", |chat| all_ended(chat, 1));
    t.idle(id);

    let session_count = |buf: &Buffer| {
        buf.lines()
            .filter(|l| matches!(l.body, Body::Session { .. }))
            .count()
    };
    let initial_sessions = session_count(&thread(&mut t).buffer);
    assert_eq!(thread(&mut t).agent(), Agent::Runs(Harness::ClaudeCode));

    // Switching harness mid-thread stores pending UI state WITHOUT cluttering `.thread` with Body::Session.
    thread(&mut t).queue_harness_switch(Harness::Codex);
    assert_eq!(thread(&mut t).pending_harness, Some(Harness::Codex));
    assert_eq!(thread(&mut t).agent(), Agent::Runs(Harness::Codex));
    assert_eq!(
        session_count(&thread(&mut t).buffer),
        initial_sessions,
        "deferred switch must not append Body::Session before a message is sent"
    );
    let saved = Buffer::new(&t.ws.core.read_document(id).unwrap());
    assert_eq!(session_count(&saved), initial_sessions);

    // Switching back cancels the pending switch with zero Body::Session writes.
    thread(&mut t).queue_harness_switch(Harness::ClaudeCode);
    assert_eq!(thread(&mut t).pending_harness, None);
    assert_eq!(thread(&mut t).agent(), Agent::Runs(Harness::ClaudeCode));
    assert_eq!(session_count(&thread(&mut t).buffer), initial_sessions);

    // Queue switch to Codex again and send: handoff executes on send and runs on Codex.
    thread(&mut t).queue_harness_switch(Harness::Codex);
    thread(&mut t).send("second on codex".into());
    until(&mut t, "codex turn ends", |chat| all_ended(chat, 2));
    t.idle(id);

    let chat = thread(&mut t);
    assert_eq!(chat.error, None);
    assert_eq!(chat.pending_harness, None);
    assert_eq!(chat.agent(), Agent::Runs(Harness::Codex));
    let latest = lb_thread::latest_session(&chat.buffer).expect("latest session");
    assert_eq!(latest.harness, "codex");
    assert!(!latest.native.is_empty());
}

#[test]
fn slash_clear_starts_fresh_native_session_with_divider_preserving_history() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("first turn".into());
    until(&mut t, "first turn ends", |chat| all_ended(chat, 1));
    t.idle(id);

    let first_turn_id = thread(&mut t).rows[0].view.id;
    let first_native = lb_thread::latest_session(&thread(&mut t).buffer)
        .expect("initial session")
        .native
        .to_string();
    assert!(!first_native.is_empty());

    // Sending `/clear` appends a fresh session boundary (`native: ""`) and renders a `"New session"`
    // divider WITHOUT wiping visible transcript history.
    thread(&mut t).send("/clear".into());
    until(&mut t, "/clear persists", |chat| chat.clearing.is_none());
    t.frame();
    t.frame();

    {
        let chat = thread(&mut t);
        assert_eq!(chat.error, None);
        assert_eq!(chat.rows.len(), 1, "transcript history must be preserved across /clear");
        let latest = lb_thread::latest_session(&chat.buffer).expect("cleared session line");
        assert!(latest.native.is_empty(), "/clear must clear the native session pointer");
        let dividers = chat.session_dividers();
        assert_eq!(dividers.get(&first_turn_id).map(String::as_str), Some("New session"));
        let salt = chat.salt;
        assert!(
            t.ctx.read_response(salt.with(("session_divider", first_turn_id))).is_some(),
            "New session divider must render in the turn list"
        );
    }

    // Next message runs a fresh native session while keeping both turns visible.
    thread(&mut t).send("after clear".into());
    until(&mut t, "second turn ends", |chat| all_ended(chat, 2));
    t.idle(id);

    let chat = thread(&mut t);
    assert_eq!(chat.error, None);
    assert_eq!(chat.rows.len(), 2);
    let latest = lb_thread::latest_session(&chat.buffer).expect("new native session");
    assert!(!latest.native.is_empty());
    assert_ne!(latest.native, first_native, "post-/clear turn must start a fresh native session");
    assert_eq!(
        chat.session_dividers().get(&first_turn_id).map(String::as_str),
        Some("New session"),
        "New session divider remains between turn 1 and turn 2"
    );
}

#[test]
fn worktree_creation_builds_dedicated_worktree_under_lockbook_worktrees() {
    let repo = std::env::temp_dir().join(format!("lb-wt-repo-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .expect("git command")
    };
    assert!(git(&["init"]).status.success());
    assert!(git(&["config", "user.email", "test@lockbook.net"]).status.success());
    assert!(git(&["config", "user.name", "Test"]).status.success());
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    assert!(git(&["add", "README.md"]).status.success());
    assert!(git(&["commit", "-m", "init"]).status.success());

    let thread_id = Uuid::new_v4();
    let wt = create_thread_worktree(&repo, thread_id)
        .expect("worktree creation succeeds")
        .expect("git repo returns Some(worktree_path)");
    assert!(wt.is_dir(), "worktree directory exists on disk");
    assert!(is_worktree_dir(&wt), "created worktree lives under ~/.lockbook/worktrees");
    assert!(!is_worktree_dir(&repo), "original checkout is not under ~/.lockbook/worktrees");

    // Clean up worktree + temp repo.
    let _ = git(&["worktree", "remove", "--force", &wt.to_string_lossy()]);
    if let Some(parent) = wt.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    let _ = std::fs::remove_dir_all(&repo);
}

fn offline_test_lb() -> lb_rs::blocking::Lb {
    let lb = crate::test_utils::in_memory_core();
    let core = lb.async_lb().clone();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use lb_rs::model::file_like::FileLike;
        let mut tx = core.begin_tx().await;
        let db = tx.db();
        let account = lb_rs::model::account::Account {
            username: format!("ws{}", Uuid::new_v4().simple())
                .chars()
                .take(24)
                .collect(),
            api_url: "http://127.0.0.1:1".into(),
            private_key: lb_rs::model::pubkey::generate_key(),
        };
        let root = lb_rs::model::meta::Meta::create_root(&account, &core.entropy)
            .unwrap()
            .sign_with(&account)
            .unwrap();
        let root_id = *root.id();
        db.account.replace(account.clone()).unwrap();
        db.base_metadata.insert(root_id, root).unwrap();
        db.last_synced.replace(0).unwrap();
        db.root.replace(root_id).unwrap();
        db.pub_key_lookup
            .insert(
                lb_rs::model::file_metadata::Owner(account.public_key()),
                account.username.clone(),
            )
            .unwrap();
        core.keychain.cache_account(account).await.unwrap();
        tx.end();
    });
    lb
}

#[test]
fn thread_content_column_does_not_bounce_vertically_when_following_bottom() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let mut lines = vec![line(
        now - 100_000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s".into(), cwd: DIR.into() },
    )];
    // Build a multi-turn transcript with headings, lists, code blocks, tools, and a running turn.
    for i in 0..15 {
        let turn = Uuid::new_v4();
        let ts = now - (15 - i) * 5_000;
        let prompt = if i % 3 == 0 {
            format!("Turn {i}: can we check the layout across multiple lines of text so the bubble wraps nicely?")
        } else {
            format!("Turn {i}: quick follow up")
        };
        lines.push(line(ts, "travis", ask(turn, &prompt)));
        lines.push(line(ts + 100, "travis", Body::Delivered { turn }));
        lines.push(line(
            ts + 200,
            "travis",
            Body::Item {
                turn,
                agent: None,
                item: call(&format!("c{i}"), "Read", "libs/content/workspace/src/tab/thread/view.rs"),
            },
        ));
        lines.push(line(
            ts + 300,
            "travis",
            Body::Item { turn, agent: None, item: result(&format!("c{i}"), Detail::None) },
        ));
        lines.push(line(
            ts + 400,
            "travis",
            Body::Item {
                turn,
                agent: None,
                item: said(&format!(
                    "### Answer {i}\n\nHere is a paragraph with `inline code` and a bullet list:\n\n- First item\n- Second item\n\n```rust\nlet x = {i};\n```"
                )),
            },
        ));
        if i < 14 {
            lines.push(line(
                ts + 500,
                "travis",
                Body::End { turn, outcome: Outcome::Done, detail: None },
            ));
        }
    }
    let mut buf = Buffer::default();
    for l in lines {
        buf.push(l);
    }

    let mut t = TestWs::on(&lb);
    let id = t.doc("bounce.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);

    use crate::theme::palette_v2::{Mode, Theme, ThemeExt as _};
    for dark in [false, true] {
        t.ctx.set_lb_theme(Theme::default(if dark { Mode::Dark } else { Mode::Light }));
        for (ppp, height) in [
            (2.0_f32, 737.0_f32),
            (2.0, 800.0),
            (2.0, 741.5),
            (1.5, 737.3),
            (1.0, 737.0),
        ] {
            t.size = egui::vec2(1000.0, height);
            t.ctx.set_pixels_per_point(ppp);
            // Settle initial open/resize frames (frame 1 measures, frame 2 sticks to bottom).
            for _ in 0..4 {
                t.frame();
            }
            let mut samples = Vec::new();
            for f in 0..12 {
                t.frame();
                let chat = thread(&mut t);
                let first = chat.rows.first().unwrap().area;
                let last = chat.rows.last().unwrap().area;
                samples.push((f, chat.last_scroll_offset, first.top(), last.top(), last.bottom()));
            }
            let base = samples[0];
            for s in &samples[1..] {
                let d_off = (s.1 - base.1).abs();
                let d_first = (s.2 - base.2).abs();
                let d_last_top = (s.3 - base.3).abs();
                let d_last_bot = (s.4 - base.4).abs();
                assert!(
                    d_off < 0.01 && d_first < 0.01 && d_last_top < 0.01 && d_last_bot < 0.01,
                    "vertical bounce detected (dark={dark}, ppp={ppp}, h={height}): samples={samples:#?}"
                );
            }
        }
    }
}

#[test]
fn thread_readers_clip_to_host_and_do_not_narrow_text_scissor_rect() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 6000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    buf.push(line(now - 5000, "travis", ask(turn, "Inspect `glyphon` descenders: gypqj")));
    for item in [
        call("c1", "Read", "view.rs"),
        result("c1", Detail::None),
        said("Checking `gypqj` [view.rs](https://example.com) now."),
        call("c2", "Bash", "cargo test"),
        result("c2", Detail::None),
        said("Finished with `gypqj` [link](https://example.com) descenders."),
    ] {
        buf.push(line(now - 3000, "travis", Body::Item { turn, agent: None, item }));
    }
    buf.push(line(now - 1000, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));

    let mut t = TestWs::on(&lb);
    let id = t.doc("clip.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    let (answer_h, prompt_h) = {
        let row = &thread(&mut t).rows[0];
        assert!(row.prompt.clip_to_host, "prompt reader must clip to host viewport");
        assert!(row.answer.clip_to_host, "answer reader must clip to host viewport");
        assert!(
            row.said.values().all(|r| r.clip_to_host),
            "intermediate Step::Said readers must clip to host viewport"
        );
        let a_h = row
            .answer
            .renderer
            .fragments
            .iter()
            .map(|f| f.rect.bottom())
            .reduce(f32::max)
            .unwrap()
            - row
                .answer
                .renderer
                .fragments
                .iter()
                .map(|f| f.rect.top())
                .reduce(f32::min)
                .unwrap();
        let p_h = row
            .prompt
            .renderer
            .fragments
            .iter()
            .map(|f| f.rect.bottom())
            .reduce(f32::max)
            .unwrap()
            - row
                .prompt
                .renderer
                .fragments
                .iter()
                .map(|f| f.rect.top())
                .reduce(f32::min)
                .unwrap();
        (a_h, p_h)
    };

    // Every PaintCallback emitted for the thread's read-only text blocks must use the
    // ScrollArea viewport clip rect (hundreds of pt tall), never a tight single-line rect
    // that slices descenders or inline-code/link-capsule vertical padding.
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, t.size)),
        ..Default::default()
    };
    let mut frame = t.ctx.run_pass(input, |ctx| {
        ctx.root_ui(|ui| egui::CentralPanel::default().show(ui, |ui| t.ws.show(ui)));
    });
    frame.textures_delta.clear();
    fn collect_callbacks(shape: &egui::Shape, out: &mut Vec<f32>) {
        match shape {
            egui::Shape::Callback(cb) => out.push(cb.rect.height()),
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    collect_callbacks(s, out);
                }
            }
            _ => {}
        }
    }
    let mut callback_heights = Vec::new();
    for s in &frame.shapes {
        collect_callbacks(&s.shape, &mut callback_heights);
    }
    assert!(!callback_heights.is_empty(), "expected glyphon PaintCallback shapes");
    let tight_max = answer_h.max(prompt_h) + 4.0;
    assert!(
        !callback_heights.iter().any(|&h| h > 0.0 && h <= tight_max),
        "found a PaintCallback clipped tightly to a single-line block ({tight_max}pt): {callback_heights:?}"
    );
}

#[test]
fn live_thinking_stream_does_not_duplicate_answer_as_remark() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 6000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    buf.push(line(now - 5000, "travis", ask(turn, "Investigate clip")));
    buf.push(line(now - 4500, "travis", Body::Delivered { turn }));
    buf.push(line(
        now - 3000,
        "travis",
        Body::Item { turn, agent: None, item: said("Initial findings before next step.") },
    ));

    let mut t = TestWs::on(&lb);
    let id = t.doc("thinking.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);

    // While a thinking stream is active alongside an existing `view.answer`, `remark` must NOT
    // be populated or rendered (otherwise `view.answer` would render twice: once as remark and
    // once as answer).
    thread(&mut t).writing = Some(Writing {
        turn,
        thinking: true,
        text: "Evaluating layout clipping invariants.".into(),
        done: false,
    });
    t.frame();
    t.frame();
    {
        let row = &thread(&mut t).rows[0];
        assert!(
            row.remark.is_none(),
            "thinking stream must not allocate or render view.answer as remark"
        );
        assert_eq!(row.answer.renderer.buffer.current.text, "Initial findings before next step.");
        assert_ne!(row.trace, Rect::NOTHING, "running turn with thinking shows open trace");
    }

    // Once a non-thinking reply begins streaming, `view.answer` legitimately moves into `remark`
    // (indented inside the trace) while `row.answer` streams the new reply.
    thread(&mut t).writing = Some(Writing {
        turn,
        thinking: false,
        text: "Final streamed response.".into(),
        done: false,
    });
    t.frame();
    t.frame();
    {
        let row = &thread(&mut t).rows[0];
        let remark = row
            .remark
            .as_ref()
            .expect("non-thinking stream displacing view.answer should allocate remark");
        assert_eq!(remark.renderer.buffer.current.text, "Initial findings before next step.");
        assert_eq!(row.answer.renderer.buffer.current.text, "Final streamed response.");
    }
}

#[test]
fn folded_turn_keeps_intermediate_said_inside_trace_and_falls_back_when_answer_empty() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let turn_with_answer = Uuid::new_v4();
    let turn_without_answer = Uuid::new_v4();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 10_000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    // Turn 0: has an intermediate remark AND a final answer.
    buf.push(line(now - 9000, "travis", ask(turn_with_answer, "Fix the clip")));
    for item in [
        Item::Thought { text: "Checking post_render clip.".into() },
        call("c1", "Read", "show.rs"),
        result("c1", Detail::None),
        said("I found a likely root cause; running tests now."),
        call("c2", "Bash", "cargo test"),
        result("c2", Detail::None),
        said("Fixed and verified."),
    ] {
        buf.push(line(
            now - 8000,
            "travis",
            Body::Item { turn: turn_with_answer, agent: None, item },
        ));
    }
    buf.push(line(
        now - 7000,
        "travis",
        Body::End { turn: turn_with_answer, outcome: Outcome::Done, detail: None },
    ));
    // Turn 1: gave a reply, then ended after a trailing tool call with no subsequent final answer.
    buf.push(line(now - 6000, "travis", ask(turn_without_answer, "Kick off background work")));
    for item in [
        said("**Status report**\n1. Ready"),
        call("c3", "schedule", "keepalive"),
        result("c3", Detail::None),
    ] {
        buf.push(line(
            now - 5000,
            "travis",
            Body::Item { turn: turn_without_answer, agent: None, item },
        ));
    }
    buf.push(line(
        now - 4000,
        "travis",
        Body::End { turn: turn_without_answer, outcome: Outcome::Done, detail: None },
    ));

    let mut t = TestWs::on(&lb);
    let id = t.doc("folded_said.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    // Turn 0 (folded, with final answer): intermediate remark stays folded; only final answer renders.
    {
        let row0 = &thread(&mut t).rows[0];
        assert_eq!(row0.trace, Rect::NOTHING);
        assert!(
            row0.said.values().all(|r| r.renderer.fragments.is_empty()),
            "mid-turn passing remarks must stay folded when a final answer exists"
        );
        assert!(!row0.answer.renderer.fragments.is_empty());
    }
    // Turn 1 (folded, empty view.answer): last intermediate Step::Said renders as fallback.
    {
        let row1 = &thread(&mut t).rows[1];
        assert_eq!(row1.trace, Rect::NOTHING);
        assert!(row1.view.answer.is_empty());
        assert!(
            row1.said.values().any(|r| !r.renderer.fragments.is_empty()),
            "fallback Step::Said must stay visible when folded turn has no final view.answer"
        );
    }

    // Expanding Turn 0 renders its intermediate Step::Said indented inside the work trace.
    set_trace_open(thread(&mut t), 0, true);
    t.frame();
    t.frame();
    {
        let row0 = &thread(&mut t).rows[0];
        assert_ne!(row0.trace, Rect::NOTHING);
        let said_left = row0
            .said
            .values()
            .next()
            .unwrap()
            .renderer
            .fragments
            .iter()
            .map(|f| f.rect.left())
            .reduce(f32::min)
            .expect("expanded Step::Said fragments");
        let answer_left = row0
            .answer
            .renderer
            .fragments
            .iter()
            .map(|f| f.rect.left())
            .reduce(f32::min)
            .expect("answer fragments");
        assert!(
            said_left > answer_left + 8.0,
            "expanded intermediate Step::Said ({said_left}) must be indented relative to answer ({answer_left})"
        );
    }
}

fn minimal_blank_pdf(pages: usize) -> Vec<u8> {
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", i + 3)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" ")),
    ];
    for _ in 0..pages {
        objects.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".into());
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    let trailer = format!("trailer\n<< /Size {} /Root 1 0 R >>\n", objects.len() + 1);
    pdf.extend(format!("{trailer}startxref\n{xref}\n%%EOF\n").bytes());
    pdf
}

#[test]
fn short_user_prompt_yes_renders_on_single_line_in_thread_bubble() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 3000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    buf.push(line(now - 2000, "travis", ask(turn, "yes")));
    buf.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item: said("Done.") }));
    buf.push(line(now, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));

    let mut t = TestWs::on(&lb);
    t.size = egui::vec2(1200.0, 800.0);
    let id = t.doc("yes.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    let prompt = &thread(&mut t).rows[0].prompt;
    assert_eq!(
        prompt.renderer.bounds.wrap_lines.len(),
        1,
        "'yes' must render on 1 line, not wrap into 'y\\nes': wrap_lines={:?}",
        prompt.renderer.bounds.wrap_lines
    );
}

#[test]
fn markdown_and_thread_embed_pdf_via_lb_url_and_wiki_syntax() {
    use crate::tab::markdown_editor::widget::utils::wrap_layout::{EmbedKind, FragmentContent};
    use lb_rs::model::file_metadata::FileType;

    let lb = offline_test_lb();
    let mut t = TestWs::on(&lb);
    t.size = egui::vec2(1200.0, 2400.0);
    let root = t.ws.core.get_root().unwrap().id;
    let pdf = t
        .ws
        .create_file_at(root, "multiline-math-render.pdf", FileType::Document, false)
        .unwrap();
    t.ws.core
        .write_document(pdf.id, &minimal_blank_pdf(2))
        .unwrap();
    let photo = t
        .ws
        .create_file_at(root, "photo.png", FileType::Document, false)
        .unwrap();
    let png_bytes = crate::widgets::image_cache::encode_png(&egui::ColorImage::new(
        [2, 2],
        vec![egui::Color32::from_rgb(80, 120, 200); 4],
    ))
    .unwrap();
    t.ws.core.write_document(photo.id, &png_bytes).unwrap();
    let fresh = crate::file_cache::FileCache::new(&t.ws.core).unwrap();
    t.ws.files.write().unwrap().replace(fresh);

    // 1. Markdown note: ![name.pdf](lb://<uuid>) routes to EmbedKind::Tab, while
    //    ![photo.png](lb://<uuid>) stays on EmbedKind::Image.
    let note_md = format!(
        "PDF:\n\n![multiline-math-render.pdf](lb://{})\n\nPhoto:\n\n![photo.png](lb://{})\n",
        pdf.id, photo.id
    );
    let note_id = t.doc("pdf_embed.md", &note_md);
    t.ws.open_file(note_id, true, true);
    t.idle(note_id);
    t.frame();
    t.frame();
    {
        let md = t.ws.current_tab().unwrap().markdown().unwrap();
        let has_pdf_tab = md.edit.renderer.fragments.iter().any(|f| {
            matches!(&f.content, FragmentContent::Embed { kind: EmbedKind::Tab, url } if url == &format!("lb://{}", pdf.id))
        });
        let has_photo_img = md.edit.renderer.fragments.iter().any(|f| {
            matches!(&f.content, FragmentContent::Embed { kind: EmbedKind::Image, url } if url == &format!("lb://{}", photo.id))
        });
        assert!(has_pdf_tab, "![name.pdf](lb://...) in Markdown must lay out as EmbedKind::Tab");
        assert!(has_photo_img, "![photo.png](lb://...) in Markdown must remain EmbedKind::Image");
    }

    // 2. Thread reply: both ![name.pdf](lb://<uuid>) and ![[multiline-math-render.pdf]]
    //    lay out as EmbedKind::Tab inside the thread reader, and a self-reference is blocked by cycle guard.
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 3000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    buf.push(line(now - 2000, "travis", ask(turn, "Embed the PDF")));
    let thread_id = t.doc("pdf.thread", "");
    buf.push(line(
        now - 1000,
        "travis",
        Body::Item {
            turn,
            agent: None,
            item: said(&format!(
                "Via lb://:\n\n![multiline-math-render.pdf](lb://{})\n\nVia wiki:\n\n![[multiline-math-render.pdf]]\n\nSelf-cycle:\n\n![self](lb://{})\n",
                pdf.id, thread_id
            )),
        },
    ));
    buf.push(line(now, "travis", Body::End { turn, outcome: Outcome::Done, detail: None }));
    t.ws.core
        .write_document(thread_id, &buf.serialize())
        .unwrap();
    let fresh = crate::file_cache::FileCache::new(&t.ws.core).unwrap();
    t.ws.files.write().unwrap().replace(fresh);

    t.ws.open_file(thread_id, true, true);
    t.idle(thread_id);
    for _ in 0..10 {
        t.frame();
        if thread(&mut t).settled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let answer = &thread(&mut t).rows[0].answer;
    let tab_urls: Vec<String> = answer
        .renderer
        .fragments
        .iter()
        .filter_map(|f| match &f.content {
            FragmentContent::Embed { kind: EmbedKind::Tab, url } => Some(url.clone()),
            _ => None,
        })
        .collect();
    assert!(
        tab_urls.iter().any(|u| u == &format!("lb://{}", pdf.id)),
        "thread reply ![name.pdf](lb://...) must embed via TabEmbeds: {tab_urls:?}"
    );
    assert!(
        tab_urls.iter().any(|u| u == "[[multiline-math-render.pdf]]"),
        "thread reply ![[name.pdf]] must embed via TabEmbeds: {tab_urls:?}"
    );
    assert!(
        !tab_urls.iter().any(|u| u == &format!("lb://{thread_id}")),
        "thread self-embed must be blocked by TabEmbeds cycle guard: {tab_urls:?}"
    );
}

#[test]
fn thread_machine_prop_invariants_with_shrinking() {
    use crate::test_utils::{byte_source::ByteSource, prop};
    use lb_ui::compositions::thread::machine::{
        Action, ApprovalDecision, ApprovalSummary, FoldEntry, FoldOrigin, FoldState, StreamPhase,
        ThreadMachine, TurnKey, TurnLifecycle, TurnOutcome, TurnSummary,
    };

    fn key(n: u8) -> TurnKey {
        [n; 16]
    }

    fn run_sequence(buf: &[u8], log: &mut Vec<String>) -> Result<(), String> {
        let mut src = ByteSource::new(buf);
        let mut m = ThreadMachine::new();
        let initial_turns = 1 + src.draw(5);
        let mut next_turn_id = initial_turns as u8;
        let mut summaries: Vec<TurnSummary> = (0..initial_turns)
            .map(|i| {
                let lc = match src.draw(4) {
                    0 => TurnLifecycle::Ended(TurnOutcome::Done),
                    1 => TurnLifecycle::Running,
                    2 => TurnLifecycle::Ended(TurnOutcome::Stopped),
                    _ => TurnLifecycle::Sent,
                };
                let has_work = src.draw(2) == 1;
                let has_answer = src.draw(2) == 1;
                let queued = lc == TurnLifecycle::Sent && src.draw(2) == 1;
                TurnSummary { key: key((i + 1) as u8), lifecycle: lc, has_work, has_answer, queued }
            })
            .collect();
        log.push(format!("Init({} turns)", summaries.len()));
        m.apply(Action::SyncTurns(summaries.clone()));

        let steps = 1 + src.draw(32);
        for step in 0..steps {
            let prev_pinned = m.is_pinned();
            let prev_folds: Vec<(TurnKey, FoldState, Option<FoldEntry>)> = summaries
                .iter()
                .map(|t| (t.key, m.fold_state(t.key), m.fold_entry(t.key)))
                .collect();

            match src.draw(12) {
                0 => {
                    // ToggleFold: strict per-turn isolation + User origin + no scroll snap.
                    let idx = src.draw(summaries.len());
                    let target = summaries[idx].key;
                    let before = m.fold_state(target);
                    log.push(format!("step {step}: ToggleFold(turn {})", target[0]));
                    m.apply(Action::ToggleFold(target));
                    if m.fold_state(target) != before.toggled() {
                        return Err(format!("step {step}: ToggleFold did not flip target turn"));
                    }
                    if m.fold_entry(target).map(|e| e.origin) != Some(FoldOrigin::User) {
                        return Err(format!("step {step}: ToggleFold did not mark FoldOrigin::User"));
                    }
                    for &(k, st, _) in &prev_folds {
                        if k != target && m.fold_state(k) != st {
                            return Err(format!(
                                "step {step}: ToggleFold({}) leaked to turn {}",
                                target[0], k[0]
                            ));
                        }
                    }
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: ToggleFold snapped Free -> Pinned"));
                    }
                }
                1 => {
                    // ScrollUser: upward scroll always enters Free; never mutates any fold.
                    let up = src.draw(2) == 1;
                    let offset = (src.draw(200) * 4) as f32;
                    let at_bottom = !up && src.draw(2) == 1;
                    let delta_y = if up { 32.0 } else { -32.0 };
                    log.push(format!(
                        "step {step}: ScrollUser(dy={delta_y}, y={offset}, bot={at_bottom})"
                    ));
                    m.apply(Action::ScrollUser { delta_y, new_offset_y: offset, at_bottom });
                    if up && m.is_pinned() {
                        return Err(format!("step {step}: upward ScrollUser stayed Pinned"));
                    }
                    for &(k, st, _) in &prev_folds {
                        if m.fold_state(k) != st {
                            return Err(format!(
                                "step {step}: ScrollUser altered fold for turn {}",
                                k[0]
                            ));
                        }
                    }
                }
                2 => {
                    // StreamThinking: NEVER demotes settled answer to remark; never snaps scroll.
                    let idx = src.draw(summaries.len());
                    let target = summaries[idx].key;
                    let text = if src.draw(2) == 0 { "thinking..." } else { "" }.to_string();
                    log.push(format!("step {step}: StreamThinking(turn {}, len={})", target[0], text.len()));
                    m.apply(Action::StreamThinking { turn: target, text });
                    if m.should_demote_answer_to_remark(target, true) {
                        return Err(format!(
                            "step {step}: StreamThinking demoted settled answer to remark"
                        ));
                    }
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: StreamThinking snapped Free -> Pinned"));
                    }
                    for &(k, st, entry) in &prev_folds {
                        if entry.is_some_and(|e| e.origin == FoldOrigin::User)
                            && m.fold_state(k) != st
                        {
                            return Err(format!(
                                "step {step}: StreamThinking overrode User fold on turn {}",
                                k[0]
                            ));
                        }
                    }
                }
                3 => {
                    // StreamAnswer: never snaps Free -> Pinned or overrides User fold.
                    let idx = src.draw(summaries.len());
                    let target = summaries[idx].key;
                    log.push(format!("step {step}: StreamAnswer(turn {})", target[0]));
                    m.apply(Action::StreamAnswer { turn: target, text: "answer chunk".into() });
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: StreamAnswer snapped Free -> Pinned"));
                    }
                }
                4 => {
                    // TurnEnded: respects User fold sovereignty, keeps abnormal empty end open,
                    // clears stream for ended turn, never snaps Free -> Pinned.
                    let idx = src.draw(summaries.len());
                    let target = summaries[idx].key;
                    let outcome = match src.draw(5) {
                        0 => TurnOutcome::Done,
                        1 => TurnOutcome::Stopped,
                        2 => TurnOutcome::Steered,
                        3 => TurnOutcome::Failed,
                        _ => TurnOutcome::Lost,
                    };
                    let has_answer = src.draw(2) == 1;
                    let has_work = summaries[idx].has_work;
                    let prev_entry = m.fold_entry(target);
                    summaries[idx].lifecycle = TurnLifecycle::Ended(outcome);
                    summaries[idx].has_answer |= has_answer;
                    log.push(format!(
                        "step {step}: TurnEnded(turn {}, {outcome:?}, ans={has_answer})",
                        target[0]
                    ));
                    m.apply(Action::TurnEnded { turn: target, outcome, has_answer });
                    if let Some(pe) = prev_entry {
                        if pe.origin == FoldOrigin::User && m.fold_state(target) != pe.state {
                            return Err(format!(
                                "step {step}: TurnEnded overrode User fold on turn {}",
                                target[0]
                            ));
                        }
                    }
                    if prev_entry.is_none_or(|e| e.origin == FoldOrigin::Auto)
                        && matches!(
                            outcome,
                            TurnOutcome::Stopped | TurnOutcome::Failed | TurnOutcome::Lost
                        )
                        && !has_answer
                        && has_work
                        && m.fold_state(target) != FoldState::Open
                    {
                        return Err(format!(
                            "step {step}: abnormal empty end collapsed Auto fold on turn {}",
                            target[0]
                        ));
                    }
                    if m.stream_phase().turn() == Some(target) {
                        return Err(format!(
                            "step {step}: TurnEnded left stream active on ended turn {}",
                            target[0]
                        ));
                    }
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: TurnEnded snapped Free -> Pinned"));
                    }
                }
                5 => {
                    // SyncTurns: optionally add a turn, never override User folds or Free scroll.
                    if summaries.len() < 8 && src.draw(2) == 1 && next_turn_id < u8::MAX {
                        next_turn_id += 1;
                        summaries.push(TurnSummary {
                            key: key(next_turn_id),
                            lifecycle: TurnLifecycle::Running,
                            has_work: true,
                            has_answer: false,
                            queued: false,
                        });
                    }
                    log.push(format!("step {step}: SyncTurns({})", summaries.len()));
                    m.apply(Action::SyncTurns(summaries.clone()));
                    for &(k, st, entry) in &prev_folds {
                        if entry.is_some_and(|e| e.origin == FoldOrigin::User)
                            && m.fold_state(k) != st
                        {
                            return Err(format!(
                                "step {step}: SyncTurns overrode User fold on turn {}",
                                k[0]
                            ));
                        }
                    }
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: SyncTurns snapped Free -> Pinned"));
                    }
                }
                6 => {
                    // CancelRun: always clears StreamPhase to Idle.
                    log.push(format!("step {step}: CancelRun"));
                    m.apply(Action::CancelRun);
                    if *m.stream_phase() != StreamPhase::Idle {
                        return Err(format!("step {step}: CancelRun did not clear stream phase"));
                    }
                }
                7 => {
                    let count = src.draw(5);
                    let apps: Vec<ApprovalSummary> = (0..count)
                        .map(|i| ApprovalSummary {
                            id: format!("a-{i}"),
                            title: format!("Command {i}"),
                            command_preview: Some("cargo test".into()),
                            supports_always: true,
                        })
                        .collect();
                    log.push(format!("step {step}: SyncApprovals({count})"));
                    m.apply(Action::SyncApprovals(apps));
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: SyncApprovals snapped Free -> Pinned"));
                    }
                }
                8 => {
                    let idx = src.draw(6);
                    log.push(format!("step {step}: SelectApproval({idx})"));
                    m.apply(Action::SelectApproval(idx));
                }
                9 => {
                    if let Some(app) = m.approvals().first().cloned() {
                        let decision = match src.draw(3) {
                            0 => ApprovalDecision::Allow,
                            1 => ApprovalDecision::AllowAlways,
                            _ => ApprovalDecision::Deny,
                        };
                        log.push(format!("step {step}: ResolveApproval({}, {decision:?})", app.id));
                        m.apply(Action::ResolveApproval { id: app.id, decision });
                    }
                }
                10 => {
                    let content_h = (200 + src.draw(200) * 10) as f32;
                    let eff_y = (src.draw(200) * 4) as f32;
                    log.push(format!("step {step}: LayoutMeasured(h={content_h}, y={eff_y})"));
                    m.apply(Action::LayoutMeasured {
                        content_height: content_h,
                        viewport_height: 600.0,
                        effective_scroll_y: eff_y,
                    });
                    if !prev_pinned && m.is_pinned() {
                        return Err(format!("step {step}: LayoutMeasured snapped Free -> Pinned"));
                    }
                }
                _ => {
                    let cmds = m.available_commands();
                    if !cmds.is_empty() {
                        let cmd = cmds[src.draw(cmds.len())];
                        log.push(format!("step {step}: RunCommand({cmd:?})"));
                        m.apply_command(cmd);
                    }
                }
            }

            // Universal approval bounds invariant checked after EVERY step.
            if m.approvals().is_empty() {
                if m.selected_approval() != 0 {
                    return Err(format!(
                        "step {step}: empty approval queue has non-zero selected_approval={}",
                        m.selected_approval()
                    ));
                }
            } else if m.selected_approval() >= m.approvals().len() {
                return Err(format!(
                    "step {step}: selected_approval {} out of bounds (len={})",
                    m.selected_approval(),
                    m.approvals().len()
                ));
            }
        }
        Ok(())
    }

    prop::run(
        512,
        192,
        |buf| {
            let mut log = Vec::new();
            run_sequence(buf, &mut log)
        },
        |buf| {
            let mut log = Vec::new();
            let _ = run_sequence(buf, &mut log);
            log.join("\n")
        },
    );
}

#[test]
fn cancelled_turn_fold_isolated_from_other_turns_and_scroll_in_ui() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let (t0, t1, t2) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let long_prose = "Detailed explanation paragraph for scrolling.\n\n".repeat(12);
    let mut buf = Buffer::default();
    buf.push(line(
        now - 30_000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    // Turn 0: settled Done with work and long answer.
    buf.push(line(now - 25_000, "travis", ask(t0, "First question")));
    buf.push(line(
        now - 24_000,
        "travis",
        Body::Item { turn: t0, agent: None, item: Item::Thought { text: "Checking...".into() } },
    ));
    buf.push(line(now - 23_000, "travis", Body::Item { turn: t0, agent: None, item: said(&long_prose) }));
    buf.push(line(now - 22_000, "travis", Body::End { turn: t0, outcome: Outcome::Done, detail: None }));

    // Turn 1: cancelled (Stopped) with work steps and NO answer -> must remain Open.
    buf.push(line(now - 18_000, "travis", ask(t1, "Second cancelled request")));
    buf.push(line(
        now - 17_000,
        "travis",
        Body::Item { turn: t1, agent: None, item: call("c1", "Bash", "cargo test") },
    ));
    buf.push(line(
        now - 16_000,
        "travis",
        Body::Item { turn: t1, agent: None, item: result("c1", Detail::None) },
    ));
    buf.push(line(
        now - 15_000,
        "travis",
        Body::End { turn: t1, outcome: Outcome::Stopped, detail: None },
    ));

    // Turn 2: settled Done with work and answer (bottom of viewport, visible for clicking).
    buf.push(line(now - 10_000, "travis", ask(t2, "Third settled request")));
    buf.push(line(
        now - 9_000,
        "travis",
        Body::Item { turn: t2, agent: None, item: call("c2", "Read", "surface.rs") },
    ));
    buf.push(line(
        now - 8_000,
        "travis",
        Body::Item { turn: t2, agent: None, item: result("c2", Detail::None) },
    ));
    buf.push(line(now - 7_000, "travis", Body::Item { turn: t2, agent: None, item: said("All done.") }));
    buf.push(line(now - 6_000, "travis", Body::End { turn: t2, outcome: Outcome::Done, detail: None }));

    let mut t = TestWs::on(&lb);
    t.size = egui::vec2(1200.0, 560.0);
    let id = t.doc("cancel_fold_iso.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    let (k0, k1, k2) = (t0.into_bytes(), t1.into_bytes(), t2.into_bytes());
    {
        let chat = thread(&mut t);
        assert!(!chat.machine.is_trace_open(k0), "settled turn 0 starts folded");
        assert!(chat.machine.is_trace_open(k1), "cancelled empty-answer turn 1 starts open");
        assert!(!chat.machine.is_trace_open(k2), "settled turn 2 starts folded");
    }

    // Click Turn 2's fold header to open it -> Turn 1 MUST stay open, Turn 0 MUST stay closed.
    let salt = thread(&mut t).salt;
    let fold2_resp = t
        .ctx
        .read_response(salt.with(t2).with("fold"))
        .expect("turn 2 fold header is visible and registered");
    click(&mut t, fold2_resp.rect.center());
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(!chat.machine.is_trace_open(k0), "turn 0 unchanged after toggling turn 2");
        assert!(chat.machine.is_trace_open(k1), "cancelled turn 1 unchanged after toggling turn 2");
        assert!(chat.machine.is_trace_open(k2), "turn 2 opened on click");
    }

    // Scroll up and back down across multiple frames -> NEVER flips any fold!
    let center = pos2(t.size.x / 2.0, t.size.y / 2.0);
    t.frame_with(vec![egui::Event::PointerMoved(center)]);
    for _ in 0..3 {
        t.frame_with(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 120.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    for _ in 0..3 {
        t.frame_with(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -120.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(!chat.machine.is_trace_open(k0), "scroll never flips turn 0");
        assert!(chat.machine.is_trace_open(k1), "scroll never flips cancelled turn 1");
        assert!(chat.machine.is_trace_open(k2), "scroll never flips user-opened turn 2");
    }

    // Close Turn 2 again via click -> Turn 1 still stays open.
    thread(&mut t).apply_command(ThreadCommand::JumpToBottom);
    t.frame();
    t.frame();
    let fold2_resp = t
        .ctx
        .read_response(salt.with(t2).with("fold"))
        .expect("turn 2 fold header visible after JumpToBottom");
    click(&mut t, fold2_resp.rect.center());
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(!chat.machine.is_trace_open(k2), "turn 2 closed on second click");
        assert!(chat.machine.is_trace_open(k1), "cancelled turn 1 still open");
    }
}

#[test]
fn five_frame_idle_zero_drift_and_non_overlapping_row_areas() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 60_000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    for i in 0..5 {
        let turn = Uuid::new_v4();
        let ts = now - (50_000 - i * 8_000);
        buf.push(line(ts, "travis", ask(turn, &format!("Prompt number {i}"))));
        buf.push(line(ts + 500, "travis", Body::Delivered { turn }));
        if i == 2 {
            // Coalesced empty steered turn stacks cleanly with no empty QuietHeader.
            buf.push(line(
                ts + 1_000,
                "travis",
                Body::End { turn, outcome: Outcome::Steered, detail: None },
            ));
        } else {
            buf.push(line(
                ts + 1_000,
                "travis",
                Body::Item { turn, agent: None, item: call(&format!("c{i}"), "Read", "mod.rs") },
            ));
            buf.push(line(
                ts + 1_500,
                "travis",
                Body::Item { turn, agent: None, item: result(&format!("c{i}"), Detail::None) },
            ));
            buf.push(line(
                ts + 2_000,
                "travis",
                Body::Item {
                    turn,
                    agent: None,
                    item: said(&format!("Answer {i} with multiple lines.\n\n- bullet A\n- bullet B")),
                },
            ));
            buf.push(line(
                ts + 3_000,
                "travis",
                Body::End { turn, outcome: Outcome::Done, detail: None },
            ));
        }
    }

    let mut t = TestWs::on(&lb);
    t.size = egui::vec2(1200.0, 720.0);
    let id = t.doc("idle_zero_drift.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    // Warm up layout.
    t.frame();
    t.frame();

    let (base_areas, base_scroll) = {
        let chat = thread(&mut t);
        let areas: Vec<Rect> = chat.rows.iter().map(|r| r.area).collect();
        (areas, chat.last_scroll_offset)
    };
    assert_eq!(base_areas.len(), 5);
    for (i, area) in base_areas.iter().enumerate() {
        assert!(area.height() > 0.0, "row {i} has positive height: {area:?}");
        if i > 0 {
            assert!(
                base_areas[i - 1].bottom() <= area.top() + 0.5,
                "rows {} and {i} overlap: prev={:?}, cur={:?}",
                i - 1,
                base_areas[i - 1],
                area
            );
        }
    }

    for frame_idx in 0..5 {
        t.frame();
        let chat = thread(&mut t);
        assert!(
            (chat.last_scroll_offset - base_scroll).abs() <= 0.5,
            "idle frame {frame_idx}: scroll drifted from {base_scroll} to {}",
            chat.last_scroll_offset
        );
        for (i, (row, base)) in chat.rows.iter().zip(&base_areas).enumerate() {
            let a = row.area;
            assert!(
                (a.top() - base.top()).abs() <= 0.5
                    && (a.bottom() - base.bottom()).abs() <= 0.5
                    && (a.left() - base.left()).abs() <= 0.5
                    && (a.right() - base.right()).abs() <= 0.5,
                "idle frame {frame_idx}: row {i} drifted from {base:?} to {a:?}"
            );
            if i > 0 {
                let prev = chat.rows[i - 1].area;
                assert!(
                    prev.bottom() <= a.top() + 0.5,
                    "idle frame {frame_idx}: rows {} and {i} overlap",
                    i - 1
                );
            }
        }
    }
}

#[test]
fn free_vs_pinned_scroll_contract_in_real_thread_ui() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let long_reply = "Paragraph of markdown text for scrollback height.\n\n".repeat(10);
    let mut buf = Buffer::default();
    buf.push(line(
        now - 40_000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    for i in 0..4 {
        let turn = Uuid::new_v4();
        buf.push(line(now - 35_000 + i * 5_000, "travis", ask(turn, &format!("Turn {i}"))));
        buf.push(line(
            now - 34_000 + i * 5_000,
            "travis",
            Body::Item { turn, agent: None, item: said(&long_reply) },
        ));
        buf.push(line(
            now - 33_000 + i * 5_000,
            "travis",
            Body::End { turn, outcome: Outcome::Done, detail: None },
        ));
    }
    let active_turn = Uuid::new_v4();
    buf.push(line(now - 5_000, "travis", ask(active_turn, "Live streaming turn")));
    buf.push(line(now - 4_500, "travis", Body::Delivered { turn: active_turn }));

    let mut t = TestWs::on(&lb);
    t.size = egui::vec2(1200.0, 500.0);
    let id = t.doc("free_pinned_ui.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    {
        let chat = thread(&mut t);
        assert!(chat.following && chat.machine.is_pinned(), "starts Pinned");
        assert!(!chat.available_commands().contains(&ThreadCommand::JumpToBottom));
    }

    // Scroll up into Free mode.
    let center = pos2(t.size.x / 2.0, t.size.y / 2.0);
    t.frame_with(vec![egui::Event::PointerMoved(center)]);
    t.frame_with(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 140.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: egui::Modifiers::NONE,
    }]);
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(!chat.following && !chat.machine.is_pinned(), "upward scroll enters Free mode");
        assert!(chat.available_commands().contains(&ThreadCommand::JumpToBottom));
    }

    // Streaming Thinking updates must keep scroll mode Free.
    thread(&mut t).writing = Some(Writing {
        turn: active_turn,
        thinking: true,
        text: "Analyzing architecture...".into(),
        done: false,
    });
    t.frame();
    t.frame();
    assert!(!thread(&mut t).following && !thread(&mut t).machine.is_pinned());

    // Streaming Answer updates must keep scroll mode Free.
    thread(&mut t).writing = Some(Writing {
        turn: active_turn,
        thinking: false,
        text: "Here is the streaming answer.\n\n".repeat(12),
        done: false,
    });
    t.frame();
    t.frame();
    assert!(!thread(&mut t).following && !thread(&mut t).machine.is_pinned());

    // Syncing new turns/items via reload must keep scroll mode Free.
    let mut synced = thread(&mut t).buffer.clone();
    synced.push(line(
        now - 1_000,
        "travis",
        Body::Item { turn: active_turn, agent: None, item: call("c9", "Read", "lib.rs") },
    ));
    synced.push(line(
        now - 500,
        "travis",
        Body::Item { turn: active_turn, agent: None, item: result("c9", Detail::None) },
    ));
    thread(&mut t).reload(&synced.serialize());
    t.frame();
    t.frame();
    assert!(!thread(&mut t).following && !thread(&mut t).machine.is_pinned());

    // Explicit JumpToBottom returns to Pinned.
    thread(&mut t).apply_command(ThreadCommand::JumpToBottom);
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(chat.following && chat.machine.is_pinned(), "JumpToBottom re-pins");
        assert!(!chat.available_commands().contains(&ThreadCommand::JumpToBottom));
    }
}

#[test]
fn cancel_integrity_and_live_thinking_isolation_in_real_thread_ui() {
    let lb = offline_test_lb();
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let mut buf = Buffer::default();
    buf.push(line(
        now - 8_000,
        "travis",
        Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
    ));
    buf.push(line(now - 7_000, "travis", ask(turn, "Analyze thread invariants")));
    buf.push(line(now - 6_500, "travis", Body::Delivered { turn }));
    buf.push(line(
        now - 5_000,
        "travis",
        Body::Item { turn, agent: None, item: call("c1", "Read", "machine.rs") },
    ));
    buf.push(line(
        now - 4_500,
        "travis",
        Body::Item { turn, agent: None, item: result("c1", Detail::None) },
    ));
    buf.push(line(
        now - 4_000,
        "travis",
        Body::Item { turn, agent: None, item: said("Initial settled findings.") },
    ));

    let mut t = TestWs::on(&lb);
    t.size = egui::vec2(1200.0, 720.0);
    let id = t.doc("cancel_thinking_ui.thread", std::str::from_utf8(&buf.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);

    // Live Thinking alongside a settled view.answer must NEVER demote answer into remark.
    thread(&mut t).writing = Some(Writing {
        turn,
        thinking: true,
        text: "Thinking through follow-up verification...".into(),
        done: false,
    });
    t.frame();
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(
            chat.rows[0].remark.is_none(),
            "live Thinking must never allocate or demote settled view.answer into remark"
        );
        assert!(matches!(chat.machine.stream_phase(), machine::StreamPhase::Thinking { .. }));
        assert!(
            chat.available_commands().contains(&ThreadCommand::StopGeneration),
            "running turn exposes StopGeneration command"
        );
    }

    // CancelRun immediately clears writing and resets StreamPhase to Idle.
    thread(&mut t).apply_command(ThreadCommand::StopGeneration);
    {
        let chat = thread(&mut t);
        assert!(chat.writing.is_none(), "StopActiveRun clears writing");
        assert_eq!(*chat.machine.stream_phase(), machine::StreamPhase::Idle);
    }

    // Once Stopped lands in the buffer, StopGeneration leaves available_commands().
    let mut stopped = thread(&mut t).buffer.clone();
    stopped.push(line(now, "travis", Body::End { turn, outcome: Outcome::Stopped, detail: None }));
    thread(&mut t).reload(&stopped.serialize());
    t.frame();
    {
        let chat = thread(&mut t);
        assert!(
            !chat.available_commands().contains(&ThreadCommand::StopGeneration),
            "stopped turn must remove StopGeneration from available_commands()"
        );
        assert_eq!(*chat.machine.stream_phase(), machine::StreamPhase::Idle);
        assert!(chat.rows[0].remark.is_none());
    }

    // Public auto-attach setter updates prefs and machine capabilities synchronously.
    thread(&mut t).set_auto_attach_embeds(false);
    assert!(!thread(&mut t).prefs.auto_attach_embeds);
    assert!(!thread(&mut t).machine.capabilities().auto_attach_embeds);
    thread(&mut t).set_auto_attach_embeds(true);
    assert!(thread(&mut t).prefs.auto_attach_embeds);
    assert!(thread(&mut t).machine.capabilities().auto_attach_embeds);
}

#[derive(Clone, Debug)]
enum UiPropStep {
    ToggleFold(usize),
    ScrollUp(u16),
    ScrollDown(u16),
    StreamThinking { turn_idx: usize, len: u8 },
    StreamAnswer { turn_idx: usize, len: u8 },
    StreamClear,
    ReloadAddTool(usize),
    ReloadEndTurn { turn_idx: usize, outcome_idx: u8 },
    ReloadAddTurn,
    Command(u8),
}

#[test]
fn thread_ui_multiframe_prop_invariants_with_shrinking() {
    use crate::test_utils::{byte_source::ByteSource, prop};
    use lb_ui::compositions::thread::machine::ThreadCommand;

    let parse = |bytes: &[u8]| -> Vec<UiPropStep> {
        let mut src = ByteSource::new(bytes);
        let n = 4 + src.draw(14);
        let mut steps = Vec::with_capacity(n);
        for _ in 0..n {
            let step = match src.draw(10) {
                0 => UiPropStep::ToggleFold(src.draw(8)),
                1 => UiPropStep::ScrollUp(40 + src.draw(180) as u16),
                2 => UiPropStep::ScrollDown(40 + src.draw(180) as u16),
                3 => UiPropStep::StreamThinking {
                    turn_idx: src.draw(8),
                    len: 1 + src.draw(6) as u8,
                },
                4 => UiPropStep::StreamAnswer {
                    turn_idx: src.draw(8),
                    len: 1 + src.draw(6) as u8,
                },
                5 => UiPropStep::StreamClear,
                6 => UiPropStep::ReloadAddTool(src.draw(8)),
                7 => UiPropStep::ReloadEndTurn {
                    turn_idx: src.draw(8),
                    outcome_idx: src.draw(4) as u8,
                },
                8 => UiPropStep::ReloadAddTurn,
                _ => UiPropStep::Command(src.draw(7) as u8),
            };
            steps.push(step);
        }
        steps
    };

    let check = |steps: &[UiPropStep]| -> Result<(), String> {
        let lb = offline_test_lb();
        let now = chrono::Local::now().timestamp_millis();
        let mut buf = Buffer::default();
        buf.push(line(
            now - 60_000,
            "travis",
            Body::Session { harness: "claude_code".into(), native: "s1".into(), cwd: DIR.into() },
        ));
        // Seed 3 turns: settled Done, cancelled Stopped (empty answer + work), and active Running.
        let t1 = Uuid::new_v4();
        buf.push(line(now - 50_000, "travis", ask(t1, "Audit thread rendering pipeline")));
        buf.push(line(now - 49_500, "travis", Body::Delivered { turn: t1 }));
        buf.push(line(
            now - 49_000,
            "travis",
            Body::Item { turn: t1, agent: None, item: call("c1", "Read", "surface.rs") },
        ));
        buf.push(line(
            now - 48_500,
            "travis",
            Body::Item { turn: t1, agent: None, item: result("c1", Detail::None) },
        ));
        buf.push(line(
            now - 48_000,
            "travis",
            Body::Item {
                turn: t1,
                agent: None,
                item: said("Audited 3-phase layout, measurement caches, and culling."),
            },
        ));
        buf.push(line(now - 47_500, "travis", Body::End { turn: t1, outcome: Outcome::Done, detail: None }));

        let t2 = Uuid::new_v4();
        buf.push(line(now - 40_000, "travis", ask(t2, "Cancelled investigation turn")));
        buf.push(line(now - 39_500, "travis", Body::Delivered { turn: t2 }));
        buf.push(line(
            now - 39_000,
            "travis",
            Body::Item { turn: t2, agent: None, item: call("c2", "Grep", "lingering") },
        ));
        buf.push(line(
            now - 38_500,
            "travis",
            Body::Item { turn: t2, agent: None, item: result("c2", Detail::None) },
        ));
        buf.push(line(
            now - 38_000,
            "travis",
            Body::End { turn: t2, outcome: Outcome::Stopped, detail: None },
        ));

        let t3 = Uuid::new_v4();
        buf.push(line(now - 30_000, "travis", ask(t3, "Live running turn")));
        buf.push(line(now - 29_500, "travis", Body::Delivered { turn: t3 }));
        buf.push(line(
            now - 29_000,
            "travis",
            Body::Item { turn: t3, agent: None, item: call("c3", "Read", "machine.rs") },
        ));
        buf.push(line(
            now - 28_500,
            "travis",
            Body::Item { turn: t3, agent: None, item: result("c3", Detail::None) },
        ));
        buf.push(line(
            now - 28_000,
            "travis",
            Body::Item { turn: t3, agent: None, item: said("Preliminary settled answer.") },
        ));

        let mut t = TestWs::on(&lb);
        t.size = egui::vec2(1024.0, 540.0);
        let id = t.doc("ui_prop.thread", std::str::from_utf8(&buf.serialize()).unwrap());
        t.ws.open_file(id, true, true);
        t.idle(id);
        t.frame();
        t.frame();

        let mut ts = now - 20_000;
        let mut tool_seq = 10usize;
        let center = pos2(t.size.x / 2.0, t.size.y / 2.0);

        for (step_idx, step) in steps.iter().enumerate() {
            ts += 100;
            let (was_pinned, prev_folds): (bool, Vec<(Uuid, bool)>) = {
                let chat = thread(&mut t);
                (
                    chat.machine.is_pinned(),
                    chat.rows
                        .iter()
                        .map(|r| (r.view.id, chat.machine.is_trace_open(r.view.id.into_bytes())))
                        .collect(),
                )
            };

            let mut check_free_preserved = false;
            let mut toggled_target: Option<Uuid> = None;

            match *step {
                UiPropStep::ToggleFold(raw_i) => {
                    let target = {
                        let chat = thread(&mut t);
                        chat.rows[raw_i % chat.rows.len()].view.id
                    };
                    toggled_target = Some(target);
                    check_free_preserved = true;
                    thread(&mut t).apply_machine(machine::Action::ToggleFold(target.into_bytes()));
                    t.frame();
                }
                UiPropStep::ScrollUp(px) => {
                    t.frame_with(vec![egui::Event::PointerMoved(center)]);
                    t.frame_with(vec![egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, f32::from(px)),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Trackpad,
                        modifiers: egui::Modifiers::NONE,
                    }]);
                    for _ in 0..16 {
                        t.frame();
                        if t.ctx.input(|i| i.smooth_scroll_delta.length_sq() <= 1e-4) {
                            break;
                        }
                    }
                    // Scroll MUST never change any turn's fold state!
                    let chat = thread(&mut t);
                    for &(tid, was_open) in &prev_folds {
                        let now_open = chat.machine.is_trace_open(tid.into_bytes());
                        if now_open != was_open {
                            return Err(format!(
                                "step {step_idx} ScrollUp changed fold of {tid}: {was_open} -> {now_open}"
                            ));
                        }
                    }
                }
                UiPropStep::ScrollDown(px) => {
                    t.frame_with(vec![egui::Event::PointerMoved(center)]);
                    t.frame_with(vec![egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -f32::from(px)),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Trackpad,
                        modifiers: egui::Modifiers::NONE,
                    }]);
                    for _ in 0..16 {
                        t.frame();
                        if t.ctx.input(|i| i.smooth_scroll_delta.length_sq() <= 1e-4) {
                            break;
                        }
                    }
                    let chat = thread(&mut t);
                    for &(tid, was_open) in &prev_folds {
                        let now_open = chat.machine.is_trace_open(tid.into_bytes());
                        if now_open != was_open {
                            return Err(format!(
                                "step {step_idx} ScrollDown changed fold of {tid}: {was_open} -> {now_open}"
                            ));
                        }
                    }
                }
                UiPropStep::StreamThinking { turn_idx, len } => {
                    check_free_preserved = true;
                    let target = {
                        let chat = thread(&mut t);
                        chat.rows[turn_idx % chat.rows.len()].view.id
                    };
                    thread(&mut t).writing = Some(Writing {
                        turn: target,
                        thinking: true,
                        text: "Thinking step.\n".repeat(usize::from(len)),
                        done: false,
                    });
                    t.frame();
                    // Live Thinking must NEVER allocate or show remark on that turn.
                    let chat = thread(&mut t);
                    if let Some(row) = chat.rows.iter().find(|r| r.view.id == target) {
                        if chat
                            .machine
                            .should_demote_answer_to_remark(target.into_bytes(), !row.view.answer.is_empty())
                        {
                            return Err(format!(
                                "step {step_idx} StreamThinking demoted settled answer into remark"
                            ));
                        }
                    }
                }
                UiPropStep::StreamAnswer { turn_idx, len } => {
                    check_free_preserved = true;
                    let target = {
                        let chat = thread(&mut t);
                        chat.rows[turn_idx % chat.rows.len()].view.id
                    };
                    thread(&mut t).writing = Some(Writing {
                        turn: target,
                        thinking: false,
                        text: "Streaming answer paragraph.\n\n".repeat(usize::from(len)),
                        done: false,
                    });
                    t.frame();
                }
                UiPropStep::StreamClear => {
                    check_free_preserved = true;
                    thread(&mut t).writing = None;
                    t.frame();
                }
                UiPropStep::ReloadAddTool(raw_i) => {
                    check_free_preserved = true;
                    let mut next_buf = thread(&mut t).buffer.clone();
                    let target = {
                        let chat = thread(&mut t);
                        chat.rows[raw_i % chat.rows.len()].view.id
                    };
                    tool_seq += 1;
                    let cid = format!("c{tool_seq}");
                    next_buf.push(line(
                        ts,
                        "travis",
                        Body::Item { turn: target, agent: None, item: call(&cid, "Read", "lib.rs") },
                    ));
                    next_buf.push(line(
                        ts + 10,
                        "travis",
                        Body::Item { turn: target, agent: None, item: result(&cid, Detail::None) },
                    ));
                    thread(&mut t).reload(&next_buf.serialize());
                    t.frame();
                }
                UiPropStep::ReloadEndTurn { turn_idx, outcome_idx } => {
                    check_free_preserved = true;
                    let mut next_buf = thread(&mut t).buffer.clone();
                    let (target, already_ended) = {
                        let chat = thread(&mut t);
                        let r = &chat.rows[turn_idx % chat.rows.len()];
                        (r.view.id, r.view.ended.is_some())
                    };
                    if !already_ended {
                        let outcome = match outcome_idx {
                            0 => Outcome::Done,
                            1 => Outcome::Stopped,
                            2 => Outcome::Failed,
                            _ => Outcome::Lost,
                        };
                        next_buf.push(line(ts, "travis", Body::End { turn: target, outcome, detail: None }));
                        thread(&mut t).reload(&next_buf.serialize());
                        t.frame();
                    }
                }
                UiPropStep::ReloadAddTurn => {
                    check_free_preserved = true;
                    let mut next_buf = thread(&mut t).buffer.clone();
                    if thread(&mut t).rows.len() < 7 {
                        let nt = Uuid::new_v4();
                        next_buf.push(line(ts, "travis", ask(nt, "Follow-up question")));
                        next_buf.push(line(ts + 10, "travis", Body::Delivered { turn: nt }));
                        next_buf.push(line(
                            ts + 20,
                            "travis",
                            Body::Item {
                                turn: nt,
                                agent: None,
                                item: said("Follow-up response text."),
                            },
                        ));
                        thread(&mut t).reload(&next_buf.serialize());
                        t.frame();
                    }
                }
                UiPropStep::Command(c) => {
                    let cmd = match c {
                        0 => ThreadCommand::JumpToBottom,
                        1 => ThreadCommand::CollapseAllTraces,
                        2 => ThreadCommand::ExpandAllTraces,
                        3 => ThreadCommand::StopGeneration,
                        4 => ThreadCommand::PreviousTurn,
                        5 => ThreadCommand::NextTurn,
                        _ => ThreadCommand::ToggleAutoAttachEmbeds,
                    };
                    if matches!(
                        cmd,
                        ThreadCommand::CollapseAllTraces
                            | ThreadCommand::ExpandAllTraces
                            | ThreadCommand::StopGeneration
                            | ThreadCommand::ToggleAutoAttachEmbeds
                    ) {
                        check_free_preserved = true;
                    }
                    thread(&mut t).apply_command(cmd);
                    t.frame();
                }
            }

            // Verify invariants on the real Thread UI after every step!
            let chat = thread(&mut t);
            if let Some(target) = toggled_target {
                for &(tid, was_open) in &prev_folds {
                    let now_open = chat.machine.is_trace_open(tid.into_bytes());
                    if tid == target && now_open == was_open {
                        return Err(format!("step {step_idx}: ToggleFold({tid}) did not flip"));
                    }
                    if tid != target && now_open != was_open {
                        return Err(format!(
                            "step {step_idx}: ToggleFold({target}) leaked into {tid}"
                        ));
                    }
                }
            }
            if check_free_preserved && !was_pinned && chat.machine.is_pinned() {
                return Err(format!(
                    "step {step_idx} ({step:?}) snapped Free -> Pinned"
                ));
            }
            if chat.following != chat.machine.is_pinned() {
                return Err(format!(
                    "step {step_idx}: Thread.following ({}) diverged from machine.is_pinned ({})",
                    chat.following,
                    chat.machine.is_pinned()
                ));
            }
            // Non-overlapping strictly ordered row areas.
            for pair in chat.rows.windows(2) {
                let a = pair[0].area;
                let b = pair[1].area;
                if a.is_positive() && b.is_positive() && b.top() < a.bottom() - 0.5 {
                    return Err(format!(
                        "step {step_idx}: overlapping row areas {a:?} and {b:?}"
                    ));
                }
            }
        }

        // Drain any trailing egui `smooth_scroll_delta` decay from prior MouseWheel events,
        // then assert 5 consecutive idle frames have zero scroll & row.area drift.
        for _ in 0..16 {
            t.frame();
            if t.ctx.input(|i| i.smooth_scroll_delta.length_sq() <= 1e-4) {
                break;
            }
        }
        t.frame();
        let snap_scroll = thread(&mut t).last_scroll_offset;
        let snap_areas: Vec<Rect> = thread(&mut t).rows.iter().map(|r| r.area).collect();
        for idle_f in 0..5 {
            t.frame();
            let after_scroll = thread(&mut t).last_scroll_offset;
            let after_areas: Vec<Rect> = thread(&mut t).rows.iter().map(|r| r.area).collect();
            if (snap_scroll - after_scroll).abs() > 0.5 {
                return Err(format!(
                    "idle frame {idle_f} scroll drift: {snap_scroll} -> {after_scroll}"
                ));
            }
            for (i, (a, b)) in snap_areas.iter().zip(&after_areas).enumerate() {
                if (a.top() - b.top()).abs() > 0.5 || (a.bottom() - b.bottom()).abs() > 0.5 {
                    return Err(format!(
                        "idle frame {idle_f} row[{i}] drift: {a:?} -> {b:?}"
                    ));
                }
            }
        }
        Ok(())
    };

    let seed_count = std::env::var("THREAD_UI_PROP_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(48);
    prop::run(seed_count, 96, |bytes| check(&parse(bytes)), |bytes| format!("{:?}", parse(bytes)));
}
