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
        service_tier: None,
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
    Item::said(text, "claude-sonnet-5-5")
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
    thread.claude =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_claude.py").into();
    thread.codex =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_codex.py").into();
    thread.antigravity =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_agy.py").into();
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
    let wide = thread(&mut t).rows[0].prompt.rendered_width();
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
    thread(&mut t).rows[0].fold.chosen = Some(true);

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

/// The file the reply embeds isn't on this device, and its copy is. The reply comes while the turn
/// is already shown.
#[test]
fn an_image_an_answer_embeds_loads_from_its_copy() {
    use crate::tab::markdown_editor::widget::utils::wrap_layout::FragmentContent;
    use crate::widgets::image_cache::encode_png as png;
    use lb_rs::model::file_metadata::FileType;
    use lb_rs::model::thread::SavedLink;

    let turn = Uuid::new_v4();
    let mut lines = Buffer::default();
    lines.push(line(0, "travis", ask(turn, "plot it")));
    let Some((mut t, _)) = open(&lines) else { return };
    let root = t.ws.core.get_root().unwrap().id;
    let imports =
        t.ws.create_file_at(root, "imports", FileType::Folder, false)
            .unwrap();
    let plot =
        t.ws.create_file_at(imports.id, "plot.png", FileType::Document, false)
            .unwrap();
    let image = egui::ColorImage::filled([200, 100], egui::Color32::RED);
    t.ws.core
        .write_document(plot.id, &png(&image).unwrap())
        .unwrap();
    let original_link = "file:///gone/plot.png".to_string();
    let reply = Item::Said {
        text: format!("![plot]({original_link})"),
        model: "m".into(),
        saved_links: vec![SavedLink { original_link, saved_link: "imports/plot.png".into() }],
    };
    let reply = line(0, "travis", Body::Item { turn, agent: None, item: reply });
    let end = line(0, "travis", Body::End { turn, outcome: Outcome::Done, detail: None });
    thread(&mut t).take(vec![reply, end]);

    until(&mut t, "the image shows in its own shape", |thread| {
        let fragments = thread.rows[0].answer.renderer.fragments.iter();
        let mut embeds = fragments.filter(|f| matches!(f.content, FragmentContent::Embed { .. }));
        embeds
            .next()
            .is_some_and(|f| (f.rect.width() / f.rect.height() - 2.0).abs() < 0.05)
    });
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
    thread(&mut t).tell(Command::SendNow);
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
    for _ in 0..4 {
        t.frame();
    }
    let pos = thread(&mut t).editing.as_ref().unwrap().rect.center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(pos)]);
    t.frame_with(vec![button(true)]);
    t.frame_with(vec![button(false)]);
    assert!(crate::style::context_menu::is_any_open(&t.ctx));
    act(&mut t, vec![key(egui::Key::Escape)]);
    assert!(!crate::style::context_menu::is_any_open(&t.ctx));
    assert!(thread(&mut t).editing.is_some(), "Escape put only the menu away");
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
fn a_turn_folds_when_it_ends_unless_its_being_read() {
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

    // it ends with the pointer resting on its work
    let over = thread.rows[1].trace.center();
    let end = Body::End { turn: underway, outcome: Outcome::Done, detail: None };
    let mut ended = thread.buffer.clone();
    ended.push(line(now, "travis", end));
    t.frame_with(vec![egui::Event::PointerMoved(over)]);
    self::thread(&mut t).reload(&ended.serialize());
    t.frame();
    t.frame();
    assert!(open(self::thread(&mut t), 1), "work being read stays open");

    t.frame_with(vec![egui::Event::PointerMoved(pos2(2.0, 2.0))]);
    t.frame();
    assert!(!open(self::thread(&mut t), 1), "and folds once the reader leaves");
}

#[test]
fn the_spacebar_cursor_tracks_across_the_bottom_of_the_composer() {
    use lb_rs::model::text::offset_types::Grapheme;

    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    thread(&mut t).write("abcdefghijklmno");
    let rect = t.frame().text_interaction_rect.unwrap();
    let field = t.ws.focused_mdedit_mut().unwrap();
    let [top, _] = field.cursor_line(Grapheme(5)).unwrap();
    assert_eq!(field.pos_to_char_offset(pos2(top.x, rect.bottom())), Grapheme(5));
}

#[test]
fn thread_pickers_cover_the_native_caret_and_take_taps_over_the_draft() {
    use crate::tab::markdown_editor::TouchTarget;

    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    let a = thread(&mut t);
    a.write("draft");
    let salt = a.salt;
    t.frame();
    t.frame();
    let composer = t.frame().text_interaction_rect.unwrap().center();
    for name in ["thread_model", "thread_authorization"] {
        let button = t.ctx.read_response(salt.with(name)).unwrap().rect.center();
        click(&mut t, button);
        assert!(t.frame().caret_covered, "{name}");
        let field = t.ws.focused_mdedit_mut().unwrap();
        assert!(matches!(field.touch_target_at(composer), Some(TouchTarget::Popup)));
        t.frame_with(vec![key(egui::Key::Escape)]);
        assert!(!t.frame().caret_covered);
        assert!(
            t.ws.focused_mdedit_mut()
                .unwrap()
                .touch_target_at(composer)
                .is_none()
        );
        assert_eq!(thread(&mut t).draft(), "draft");
    }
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
    forked.claude =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_claude.py").into();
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
            let status = if asked.contains("sk-ant-wrong") { "401 Unauthorized" } else { "200 OK" };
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
    thread(&mut t).claude = "nowhere".into();
    thread(&mut t).codex = "nowhere".into();
    thread(&mut t).antigravity = "nowhere".into();

    until(&mut t, "models are looked for", |thread| thread.keyless || !thread.models.is_empty());
    assert!(thread(&mut t).keyed.is_empty());
    if !thread(&mut t).keyless {
        thread(&mut t).keying = Some(lb_chat::Kind::Anthropic);
    }
    t.frame_with(vec![egui::Event::Text("sk-ant-wrong".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the key is refused", |thread| thread.error.is_some());
    assert!(thread(&mut t).keyless || thread(&mut t).keying.is_some());
    let typed = t.frame_with(vec![egui::Event::Text("sk-ant-test".into())]);
    assert!(typed.text_interaction_rect.is_some() && typed.markdown_editor_text_updated);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).draft(), "");
    until(&mut t, "the key is taken", |thread| !thread.keyed.is_empty());
    let keyed = thread(&mut t);
    assert_eq!(keyed.error, None);
    assert!(keyed.keying.is_none());
    assert!(keyed.rows.is_empty() && keyed.sending.is_empty());
    let offered: Vec<&str> = keyed.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(offered[..2], ["claude-test-2", "claude-other-1"]);
    let kept = String::from_utf8(t.ws.core.read_document(provider).unwrap()).unwrap();
    assert!(kept.contains("sk-ant-test") && kept.contains(&base_url));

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
fn an_openai_key_is_added_beside_an_anthropic_one() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let openai = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut sock in listener.incoming().flatten() {
            let mut asked = [0u8; 65536];
            let read = sock.read(&mut asked).unwrap_or(0);
            let body = match asked[..read].starts_with(b"GET") {
                true => {
                    r#"{"data":[{"id":"gpt-6.3-astra","created":2},{"id":"gpt-6-luna","created":1}]}"#
                }
                false => concat!(
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello from gpt\"}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{}}\n\n"
                ),
            };
            let _ = sock.write_all(
                format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}").as_bytes(),
            );
        }
    });
    let mut t = TestWs::new();
    let files = [
        ("anthropic", anthropic("unused"), "claude-test-2", "sk-ant-test"),
        ("openai", openai, "gpt-6.3-astra", ""),
    ];
    for (kind, base_url, model, key) in files {
        let path = format!("/.agent/providers/{kind}.json");
        let file = serde_json::json!({ "kind": kind, "base_url": base_url, "model": model, "api_key": key });
        let at = t.ws.core.create_at_path(&path).unwrap().id;
        let file = file.to_string();
        t.ws.core.write_document(at, file.as_bytes()).unwrap();
    }
    let id = t.doc("research.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);
    thread(&mut t).claude = "nowhere".into();
    thread(&mut t).codex = "nowhere".into();
    thread(&mut t).antigravity = "nowhere".into();
    until(&mut t, "claude is offered", |thread| thread.keyed == [Kind::Anthropic]);

    thread(&mut t).keying = Some(Kind::OpenAi);
    t.frame_with(vec![egui::Event::Text("sk-proj-test".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the key is taken", |thread| thread.keyed == Kind::ALL);
    let keyed = thread(&mut t);
    assert_eq!((keyed.keying, keyed.error.as_ref()), (None, None));
    assert_eq!(keyed.settings().model.as_deref(), Some("gpt-6.3-astra"));
    let offered: Vec<&str> = keyed.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(offered[..4], ["claude-test-2", "claude-other-1", "gpt-6.3-astra", "gpt-6-luna"]);

    t.frame_with(vec![egui::Event::Text("hi".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    let thread = thread(&mut t);
    assert_eq!(ended(thread), [Some(Outcome::Done)]);
    assert_eq!(thread.rows[0].view.answer, "hello from gpt");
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
    let shown = thread(&mut t).approvals()[0].clone();
    assert_eq!(shown.asks, "read /elsewhere/");
    assert_eq!(shown.reason.as_deref(), Some("to compare the plans"));

    let command = Approval {
        id: "0".into(),
        call: String::new(),
        asks: "run `ls`".into(),
        command: Some("ls".into()),
        reason: None,
        wider: None,
    };
    let mut run = thread(&mut t).begin();
    run.approvals.push(command.clone());
    thread(&mut t).run = Some(run);
    t.frame();
    let allow = on_card(&mut t, &shown.id, "Allow");
    click(&mut t, allow);
    let granted = |thread: &mut Thread| {
        let grant = Body::Grant { path: "/elsewhere/".into(), write: false };
        thread.buffer.lines().any(|line| line.body == grant)
    };
    until(&mut t, "the grant is written", granted);
    let thread = thread(&mut t);
    assert_eq!(thread.asking, None);
    assert_eq!(thread.approvals(), [command], "a command that asked meanwhile waits its turn");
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

/// The link takes the click that would open the message's menu.
#[test]
fn links_in_a_thread_have_a_menu() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let link = "[the pull request](https://example.com/pull/1)";
    let mut lines = Buffer::default();
    lines.push(line(now - 2000, "travis", ask(turn, link)));
    lines.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item: said(link) }));
    let end = Body::End { turn, outcome: Outcome::Done, detail: None };
    lines.push(line(now, "travis", end));
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    let row = &thread(&mut t).rows[0];
    let drawn = [&row.prompt.renderer, &row.answer.renderer].map(|renderer| {
        let mut rects = renderer.interaction_rects.values().flatten();
        let rect = rects.next().expect("the message draws its link");
        let link = renderer.interaction_responses.values().next().unwrap();
        (rect.center(), link.id)
    });
    for (pos, link) in drawn {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        };
        t.frame_with(vec![egui::Event::PointerMoved(pos)]);
        t.frame_with(vec![button(true)]);
        t.frame_with(vec![button(false)]);
        assert_eq!(crate::style::context_menu::open_host(&t.ctx), Some(link));
        crate::style::context_menu::close(&t.ctx);
        t.frame();
    }
    assert!(t.opened_urls.is_empty());
}

/// The card a note shows for the same link.
#[test]
fn links_to_files_in_a_thread_show_their_card() {
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let link = "[the plan](/plan.md)";
    let mut lines = Buffer::default();
    lines.push(line(now - 2000, "travis", ask(turn, link)));
    lines.push(line(now - 1000, "travis", Body::Item { turn, agent: None, item: said(link) }));
    let end = Body::End { turn, outcome: Outcome::Done, detail: None };
    lines.push(line(now, "travis", end));
    let Some((mut t, _)) = open(&lines) else { return };
    t.doc("plan.md", "Beans first.");
    thread(&mut t).composer.set_text(link);
    t.frame();
    t.frame();

    let thread = thread(&mut t);
    let row = &thread.rows[0];
    let shown = [&row.prompt.renderer, &row.answer.renderer, &thread.composer.renderer];
    let drawn = shown.map(|renderer| {
        let mut rects = renderer.interaction_rects.values().flatten();
        rects.next().expect("the message draws its link").center()
    });
    let card = |t: &TestWs| {
        let mut layers = t.ctx.memory(|m| m.areas().visible_layer_ids()).into_iter();
        layers.any(|layer| layer.order == egui::Order::Foreground)
    };
    for pos in drawn {
        t.frame_with(vec![egui::Event::PointerMoved(pos)]);
        let shown = (0..20).any(|_| {
            t.frame_after(0.2, vec![]);
            card(&t)
        });
        assert!(shown, "no card over the link at {pos}");
        t.frame_with(vec![egui::Event::PointerMoved(pos2(1.0, 1.0))]);
        t.frame_after(2.0, vec![]);
        t.frame();
        assert!(!card(&t));
    }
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

fn on_card(t: &mut TestWs, approval: &str, label: &str) -> egui::Pos2 {
    let button = thread(t).salt.with(("approval_btn", approval, label));
    let shown = t.ctx.read_response(button);
    shown.expect("the card shows it").rect.center()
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
fn a_running_turn_is_followed_until_a_mark_is_clicked() {
    let (mut lines, _) = exchange(4);
    let now = chrono::Local::now().timestamp_millis();
    let turn = Uuid::new_v4();
    let item = said(&"A line of the answer.\n\n".repeat(30));
    lines.push(line(now, "travis", ask(turn, "question 4")));
    lines.push(line(now, "travis", Body::Delivered { turn }));
    lines.push(line(now, "travis", Body::Item { turn, agent: None, item }));
    let Some((mut t, _)) = open(&lines) else { return };
    for _ in 0..5 {
        t.frame();
    }
    assert!(thread(&mut t).following);

    let over = mark(&mut t, 1);
    click(&mut t, over);
    let landed = top(&mut t, 1);
    assert!(landed > 0.0 && !thread(&mut t).following);
    for _ in 0..5 {
        t.frame();
    }
    assert!((top(&mut t, 1) - landed).abs() < 1.0);
}

#[test]
fn a_mark_goes_to_its_message_where_the_host_runs_each_pass_itself() {
    let (lines, _) = exchange(4);
    let Some((mut t, _)) = open(&lines) else { return };
    let pass = |t: &mut TestWs, events: Vec<egui::Event>| {
        let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, t.size));
        t.ctx
            .begin_pass(egui::RawInput { screen_rect, events, ..Default::default() });
        t.ctx
            .root_ui(|ui| egui::CentralPanel::default().show(ui, |ui| t.ws.show(ui)));
        t.ctx.end_pass().textures_delta.clear();
    };
    pass(&mut t, vec![]);
    pass(&mut t, vec![]);
    assert!(thread(&mut t).following);
    assert!(top(&mut t, 1) < 0.0);

    let over = mark(&mut t, 1);
    let button = |pressed| egui::Event::PointerButton {
        pos: over,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    pass(&mut t, vec![egui::Event::PointerMoved(over)]);
    pass(&mut t, vec![button(true)]);
    pass(&mut t, vec![button(false)]);
    for _ in 0..3 {
        pass(&mut t, vec![]);
    }
    let landed = top(&mut t, 1);
    assert!(landed > 0.0 && !thread(&mut t).following);

    thread(&mut t).send("another".into());
    let started = Instant::now();
    while !thread(&mut t).following {
        assert!(started.elapsed() < Duration::from_secs(30), "the view never went to the end");
        pass(&mut t, vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    until(&mut t, "the turn ends", |thread| all_ended(thread, 5));
}

#[test]
fn a_click_on_a_mark_shows_its_message_on_the_next_frame() {
    let (lines, _) = exchange(4);
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();
    assert!(top(&mut t, 1) < 0.0);

    let over = mark(&mut t, 1);
    let button = |pressed| egui::Event::PointerButton {
        pos: over,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(over)]);
    t.frame_with(vec![button(true)]);
    t.frame_with(vec![button(false)]);
    t.frame();
    let landed = top(&mut t, 1);
    assert!(landed > 0.0);
    for _ in 0..4 {
        t.frame();
        assert!((top(&mut t, 1) - landed).abs() < 1.0);
    }
    assert!(!thread(&mut t).following);
}

#[test]
fn the_marks_swell_under_the_pointer_as_it_moves() {
    let (lines, _) = exchange(12);
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();
    let rail = thread(&mut t).salt.with("thread_rail");
    let strip = t.ctx.read_response(rail).expect("the rail draws").rect;
    let widest = |t: &mut TestWs, y: f32| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, t.size)),
            events: vec![egui::Event::PointerMoved(pos2(strip.center().x, y))],
            ..Default::default()
        };
        let mut out = t.ctx.run_pass(input, |ctx| {
            ctx.root_ui(|ui| egui::CentralPanel::default().show(ui, |ui| t.ws.show(ui)));
        });
        out.textures_delta.clear();
        let ticks = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if strip.contains_rect(shape.rect) => Some(shape.rect),
                _ => None,
            });
        ticks
            .max_by(|a, b| a.width().total_cmp(&b.width()))
            .map(|tick| tick.center().y)
            .expect("the marks draw")
    };
    let pitch = strip.height() / 12.0;
    let center = |at: usize| strip.top() + pitch * (at as f32 + 0.5);
    for _ in 0..20 {
        widest(&mut t, center(0));
    }
    for at in 1..12 {
        let swollen = widest(&mut t, center(at));
        assert!((swollen - center(at)).abs() < 1.0, "the swell is behind the pointer at mark {at}");
    }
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
fn the_first_swipe_on_a_phone_scrolls_the_conversation() {
    use egui::{Event, TouchDeviceId, TouchId, TouchPhase};

    let (lines, _) = exchange(4);
    let mut t = TestWs::new();
    t.ctx.set_os(egui::os::OperatingSystem::IOS);
    let id = t.doc("pairing.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
    t.frame();
    t.frame();

    let finger = |phase, pos| Event::Touch {
        device_id: TouchDeviceId(0),
        id: TouchId(0),
        phase,
        pos,
        force: None,
    };
    let (over, before) = (pos2(400.0, 300.0), top(&mut t, 3));
    let press = Event::PointerButton {
        pos: over,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    };
    t.frame_with(vec![finger(TouchPhase::Start, over), press]);
    for moved in [20.0, 40.0, 60.0] {
        let pos = over + egui::vec2(0.0, moved);
        t.frame_with(vec![finger(TouchPhase::Move, pos), Event::PointerMoved(pos)]);
    }
    assert!(top(&mut t, 3) - before > 20.0);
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
    thread.claude = "/nowhere/claude".into();
    assert_eq!(thread.agent(), Agent::Runs(Harness::Codex), "Claude Code isn't here");
    thread.codex = "/nowhere/codex".into();
    assert_eq!(thread.agent(), Agent::Runs(Harness::Antigravity), "Codex isn't here");
    thread.antigravity = "/nowhere/agy".into();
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
fn a_codex_that_was_just_downloaded_has_its_models_listed() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    let codex = std::mem::replace(&mut thread(&mut t).codex, "/nowhere/codex".into());
    let session = Body::Session { harness: "codex".into(), native: "s".into(), cwd: DIR.into() };
    thread(&mut t).buffer.push(line(0, "travis", session));
    until(&mut t, "a missing codex is asked", |thread| thread.listed && thread.listing.is_none());
    assert!(thread(&mut t).codex_models.is_empty());

    let (done, arrives) = channel();
    done.send(Ok(codex.clone())).unwrap();
    thread(&mut t).downloading = Some(Downloading {
        harness: Harness::Codex,
        fetch: Arc::new(Mutex::new(Fetch::Installing)),
        done: Some(arrives),
    });
    until(&mut t, "codex's models are listed", |thread| !thread.codex_models.is_empty());
    let thread = thread(&mut t);
    assert_eq!(thread.codex, codex);
    assert!(thread.downloading.is_none());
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
    let Some((mut t, _)) = open_codex() else { return };
    let a = thread(&mut t);
    a.prefs.service_tier = Some("priority".into());
    assert!(a.codex_models.is_empty());
    a.set_prefs(ThreadPrefs { effort: Some("high".into()), ..a.settings() });
    assert_eq!(a.prefs.service_tier.as_deref(), Some("priority"));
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
    let Some((mut t, _)) = open_codex() else { return };
    until(&mut t, "codex's models are listed", |a| !a.codex_models.is_empty());
    let a = thread(&mut t);
    a.prefs.dir = Some(a.prefs.dir.as_ref().unwrap().join("proj"));
    std::fs::create_dir_all(a.prefs.dir.as_ref().unwrap()).unwrap();
    a.set_prefs(ThreadPrefs {
        service_tier: Some("priority".into()),
        effort: Some("persistent".into()),
        ..a.settings()
    });
    let saved = thread(&mut t).prefs.clone();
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
        assert_eq!(thread(&mut t).prefs.service_tier.as_deref(), Some(speed));
    }
    thread(&mut t).send("settings".into());
    until(&mut t, "the Ultrafast turn ends", |a| all_ended(a, 2));
    assert_eq!(thread(&mut t).rows[1].view.answer, "ultrafast persistent");

    let other = label(&mut t, "GPT-Fake-2").expect("second model");
    click(&mut t, other);
    let saved = thread(&mut t).prefs.clone();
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
fn what_claude_code_asks_to_do_is_allowed_on_the_card() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("approve".into());
    until(&mut t, "claude code asks", |thread| !thread.approvals().is_empty());
    let approval = thread(&mut t).approvals()[0].clone();
    assert_eq!(approval.command.as_deref(), Some("git push"));
    let allow = on_card(&mut t, &approval.id, "Allow");
    click(&mut t, allow);
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    assert!(thread(&mut t).approvals().is_empty());
    assert_eq!(thread(&mut t).rows[0].view.answer, "allowed: heard 0 earlier: approve");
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
    let pos = t
        .ctx
        .read_response(deny)
        .expect("the prompt is visible")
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
fn the_card_holds_the_whole_command() {
    let Some((mut t, _)) = open_codex() else { return };
    for (n, prompt, expected) in
        [(1, "approve multiline", "echo first\necho second"), (2, "approve long", "end of command")]
    {
        thread(&mut t).send(prompt.into());
        until(&mut t, "approval", |a| !a.approvals().is_empty());
        t.frame();
        let approval = thread(&mut t).approvals()[0].clone();
        let shown = &thread(&mut t).approval_code.renderer.buffer.current.text;
        assert!(shown.contains(expected), "{shown}");
        let deny = on_card(&mut t, &approval.id, "Deny");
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
    assert!(agy_turn(&mut t, "lockbook:read:/plan.md").starts_with("lockbook error:"));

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
fn antigravity_approvals_work_in_the_tab() {
    let Some((mut t, _)) = open_antigravity() else { return };
    thread(&mut t).send("approve multiline".into());
    until(&mut t, "approval", |a| !a.approvals().is_empty());
    t.frame();
    let approval = thread(&mut t).approvals()[0].clone();
    assert!(approval.asks.contains("echo first\necho second"), "{approval:?}");
    let deny = on_card(&mut t, &approval.id, "Deny");
    click(&mut t, deny);
    until(&mut t, "denied", |a| all_ended(a, 1));
    let answer = &thread(&mut t).rows[0].view.answer;
    assert!(answer.starts_with("reject_once:"), "{answer}");
}

#[test]
fn antigravity_queued_messages_show_send_now_only_on_the_first_queued_turn() {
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

    let send_second = t
        .ctx
        .read_response(send_now(second))
        .expect("first queued message shows Send now");
    assert!(
        t.ctx.read_response(send_now(third)).is_none(),
        "second queued message must not show Send now"
    );
    let remove_third = t
        .ctx
        .read_response(remove(third))
        .expect("second queued message still shows Remove");

    click(&mut t, remove_third.rect.center());
    until(&mut t, "third removed", |a| a.rows[2].view.ended.is_some());
    click(&mut t, send_second.rect.center());
    until(&mut t, "all end", |a| all_ended(a, 3));

    let thread = thread(&mut t);
    assert_eq!(
        ended(thread),
        [Some(Outcome::Steered), Some(Outcome::Done), Some(Outcome::Stopped)]
    );
    assert!(thread.rows[1].view.answer.ends_with(": second"));
}

#[test]
fn a_chosen_model_is_never_shown_as_the_default() {
    let offered = || {
        let row = |name: &str, id: Option<&str>| (name.to_string(), id.map(str::to_string));
        vec![row("Fable 5.2", Some("fable")), row("Default (Opus 5.6)", None)]
    };
    let mut models = offered();
    assert_eq!(view::chosen_row(&mut models, "fable".into()), "fable");
    assert_eq!(view::chosen_row(&mut models, "claude-fable-5-2".into()), "fable");
    assert_eq!(models, offered());
    assert_eq!(view::chosen_row(&mut models, "claude-opus-5-5".into()), "claude-opus-5-5");
    assert_eq!(models[0], ("Opus 5.5".to_string(), Some("claude-opus-5-5".to_string())));
}

fn used(t: &TestWs, by: &str, dir: &std::path::Path, model: &str) -> String {
    let device = lb_thread::device_name();
    let by = if by.is_empty() { t.ws.account.username.clone() } else { by.to_string() };
    let line =
        |body| Line { id: Uuid::new_v4(), ts: 1, by: by.clone(), device: device.clone(), body };
    let (turn, cwd) = (Uuid::new_v4(), dir.to_str().unwrap().to_string());
    let mut buffer = Buffer::default();
    buffer.push(line(Body::Start {
        turn,
        prompt: "hi".into(),
        checkout: None,
        model: Some(model.into()),
        effort: Some("high".into()),
        permission: Some("full-access".into()),
        service_tier: Some("priority".into()),
        from: None,
    }));
    buffer.push(line(Body::Session { harness: "codex".into(), native: "n".into(), cwd }));
    buffer.push(line(Body::End { turn, outcome: Outcome::Done, detail: None }));
    String::from_utf8(buffer.serialize()).unwrap()
}

fn settled(t: &mut TestWs, id: Uuid) -> ThreadPrefs {
    t.ws.open_file(id, true, true);
    until(t, "its settings are found", |thread| thread.id == id && thread.inheriting.is_none());
    thread(t).prefs.clone()
}

#[test]
fn a_new_thread_starts_with_the_settings_last_used_in_its_folder() {
    let mut t = TestWs::new();
    let dir = std::env::temp_dir();
    let pause = || std::thread::sleep(Duration::from_millis(3));

    let first = t.doc("first.thread", "");
    assert!(settled(&mut t, first) == ThreadPrefs::default());

    let old = used(&t, "", &dir, "old");
    t.doc("old.thread", &old);
    pause();
    let mine = used(&t, "", &dir, "mine");
    t.doc("mine.thread", &mine);
    pause();
    let theirs = used(&t, "travis", &dir, "theirs");
    t.doc("theirs.thread", &theirs);
    t.doc("unsent.thread", "");
    let root = t.ws.core.get_root().unwrap().id;
    let kind = lb_rs::model::file_metadata::FileType::Folder;
    let away = t.ws.core.create_file("away", &root, kind).unwrap().id;
    let kind = lb_rs::model::file_metadata::FileType::Document;
    let other =
        t.ws.core
            .create_file("other.thread", &away, kind)
            .unwrap()
            .id;
    pause();
    let elsewhere = used(&t, "", &dir, "elsewhere");
    t.ws.core
        .write_document(other, elsewhere.as_bytes())
        .unwrap();

    let id = t.doc("new.thread", "");
    let inherited = ThreadPrefs {
        dir: Some(dir.clone()),
        harness: Some("codex".into()),
        model: Some("mine".into()),
        effort: Some("high".into()),
        service_tier: Some("priority".into()),
        permission: Some("full-access".into()),
    };
    assert!(settled(&mut t, id) == inherited);

    let gone = used(&t, "", &dir.join("gone"), "gone");
    let gone = t.doc("gone.thread", &gone);
    let own = settled(&mut t, gone);
    assert_eq!((own.model.as_deref(), own.dir), (Some("gone"), None));
}

#[test]
fn what_is_picked_before_the_settings_are_found_stays() {
    let mut t = TestWs::new();
    let mine = used(&t, "", &std::env::temp_dir(), "mine");
    t.doc("mine.thread", &mine);
    let id = t.doc("new.thread", "");
    settled(&mut t, id);
    let a = thread(&mut t);
    let (tx, rx) = channel();
    a.inheriting = Some(rx);
    a.set_prefs(ThreadPrefs { model: Some("picked".into()), ..Default::default() });
    let _ = tx.send(Some(ThreadPrefs::default()));
    t.frame();
    assert_eq!(thread(&mut t).prefs.model.as_deref(), Some("picked"));
}
