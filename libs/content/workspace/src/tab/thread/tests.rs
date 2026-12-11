use std::time::{Duration, Instant};

use egui::{Vec2, pos2};
use egui_wgpu_renderer::wgpu;
use futures::executor::block_on;
use lb_rs::model::thread::{Body, Detail, Item, Line, Origin, TaskKind};

use super::*;
use crate::preview::{Headless, Look, PreviewGpu, PreviewRequest, encode_png};
use crate::tab::{ContentState, Destination, Place, Presentation, TabContent};
use crate::test_utils::ws::TestWs;
use crate::theme::palette_v2::{Mode, Theme};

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

fn pretend_hosting(thread: &mut Thread, open: &[Uuid]) {
    let (_tx, rx) = channel();
    let (commands, _taken) = unbounded_channel();
    std::mem::forget(_tx);
    std::mem::forget(_taken);
    thread.run = Some(Run { commands, rx, open: open.iter().copied().collect(), hosting: None });
}

fn said(text: &str) -> Item {
    Item::Said { text: text.into(), model: "claude-sonnet-5-5".into() }
}

fn call(id: &str, name: &str, title: &str) -> Item {
    Item::Call { call: id.into(), name: name.into(), title: title.into() }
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

fn gpu(t: &TestWs) -> PreviewGpu {
    let instance = wgpu::Instance::default();
    let adapter = block_on(wgpu::util::initialize_adapter_from_env_or_default(&instance, None))
        .expect("a GPU to draw with");
    let (device, queue) =
        block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("a device");
    PreviewGpu { device, queue, font_system: crate::register_font_system(&t.ctx) }
}

/// Draws the tab to PNGs in `THREAD_RENDER_DIR`, for a look at it without opening the app.
#[test]
#[ignore = "draws pictures: needs a GPU and THREAD_RENDER_DIR"]
fn draws_the_tab() {
    let Ok(out) = std::env::var("THREAD_RENDER_DIR") else { return };
    let mut t = TestWs::new();
    let now = chrono::Local::now().timestamp_millis();
    let (buffer, mine) = sample(now);
    let id = t.doc("claims.thread", &String::from_utf8(buffer.serialize()).unwrap());
    let gpu = gpu(&t);

    let shots = [
        ("light", Mode::Light, Vec2::new(1040.0, 860.0)),
        ("dark", Mode::Dark, Vec2::new(1040.0, 860.0)),
        ("narrow", Mode::Light, Vec2::new(480.0, 860.0)),
    ];
    for (name, mode, size) in shots {
        let look = Look { theme: Theme::default(mode), ..Look::of(&t.ctx) };
        let req = PreviewRequest {
            place: Place::new(Destination::File(id)),
            size,
            scale: 2.0,
            padding: 0.0,
            text: None,
        };
        let mut headless = Headless::open(&t.ws.resources(), look, &req);
        headless.tab.presentation = Presentation::Full;
        let ContentState::Open(TabContent::Thread(thread)) = &mut headless.tab.content else {
            panic!("a thread opens as a thread");
        };
        // as if this device were travis's, with the turn underway, a build left running behind
        // it, and a message sent into it that Claude Code hasn't taken up yet
        thread.me = "travis".into();
        thread.device = "travis-mac".into();
        let sent = Uuid::new_v4();
        let item = |item| line(now - 3_000, "travis", Body::Item { turn: mine, agent: None, item });
        let watching = "cargo watch -x 'test -p lb-thread'";
        for line in [
            item(call("f", "Bash", watching)),
            line(
                now - 3_000,
                "travis",
                task(mine, "f", TaskKind::Command, watching, TaskStatus::Running),
            ),
            item(result("f", Detail::None)),
            line(now - 2_000, "travis", ask(sent, "Then run the whole suite.")),
        ] {
            thread.buffer.push(line);
        }
        thread.rebuild();
        pretend_hosting(thread, &[mine, sent]);
        thread.writing = Some(Writing {
            turn: mine,
            thinking: true,
            text: "A test needs two devices on one account, each sending at the same".into(),
            done: false,
        });
        thread.prefs = ThreadPrefs {
            dir: Some(DIR.into()),
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            permission: None,
        };

        for _ in 0..6 {
            headless.frame();
            std::thread::sleep(Duration::from_millis(30));
        }
        let (pixels, dims) = gpu.render(headless.take_frame()).unwrap();
        std::fs::write(format!("{out}/thread-{name}.png"), encode_png(pixels, dims).unwrap())
            .unwrap();

        if name == "light" {
            // rest on the first message for its card
            let rest = egui::Event::PointerMoved(pos2(400.0, 52.0));
            headless.frame_with(vec![rest.clone()]);
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(40));
                headless.frame_with(vec![rest.clone()]);
            }
            let (pixels, dims) = gpu.render(headless.take_frame()).unwrap();
            std::fs::write(format!("{out}/thread-card.png"), encode_png(pixels, dims).unwrap())
                .unwrap();
        }
    }

    // the same thread on a teammate's device, which can read it and fork it
    let req = PreviewRequest {
        place: Place::new(Destination::File(id)),
        size: Vec2::new(1040.0, 860.0),
        scale: 2.0,
        padding: 0.0,
        text: None,
    };
    let mut headless = Headless::open(&t.ws.resources(), Look::of(&t.ctx), &req);
    headless.tab.presentation = Presentation::Full;
    let ContentState::Open(TabContent::Thread(thread)) = &mut headless.tab.content else {
        panic!("a thread opens as a thread");
    };
    thread.me = "parth".into();
    thread.device = "parth-mac".into();
    for _ in 0..6 {
        headless.frame();
        std::thread::sleep(Duration::from_millis(30));
    }
    let (pixels, dims) = gpu.render(headless.take_frame()).unwrap();
    std::fs::write(format!("{out}/thread-elsewhere.png"), encode_png(pixels, dims).unwrap())
        .unwrap();

    // the states a thread is in less often: a fork, work unfolded, and turns that failed, were
    // stopped, or went quiet; no folder chosen yet, and something gone wrong
    let (sample, _) = sample(now);
    let mut lines = Buffer::default();
    let seed = lb_thread::seed(&sample);
    lines.push(line(
        now - 2 * 60 * 60 * 1000,
        "parth",
        Body::Fork { thread: id, through: None, seed },
    ));
    let (worked, failed, stopped, quiet) =
        (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (steered, into, own, lost) =
        (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let end = |turn, outcome, detail: Option<&str>| Body::End {
        turn,
        outcome,
        detail: detail.map(str::to_string),
    };
    let item = |turn, item| Body::Item { turn, agent: None, item };
    let hour = 60 * 60 * 1000;
    let edit = Detail::Diff {
        path: "clients/android/SyncModel.kt".into(),
        added: 12,
        removed: 0,
        patch: "+@Test\n+fun twoDevicesClaimAtOnce() {\n+    val (mac, phone) = devices()\n+    assertEquals(1, winners(mac.claim(), phone.claim()))\n+}".into(),
        clipped: false,
    };
    for line in [
        line(now - 2 * hour, "parth", ask(worked, "Add the test on Android.")),
        line(now - 2 * hour, "parth", item(worked, Item::Thought { text: "The record says the fix compares positions. The Android test should send from two devices at once.".into() })),
        line(now - 2 * hour, "parth", item(worked, call("a", "Write", "clients/android/SyncModel.kt"))),
        line(now - 2 * hour, "parth", item(worked, result("a", edit))),
        line(now - 2 * hour, "parth", item(worked, Item::Subagent { agent: "b".into(), title: "Check the iOS client for the same race".into(), prompt: String::new() })),
        line(now - 2 * hour, "parth", item(worked, Item::Compacted { before: None })),
        line(now - 2 * hour, "parth", item(worked, call("c", "Bash", "./gradlew test"))),
        line(now - 2 * hour, "parth", item(worked, Item::Result { call: "c".into(), ok: false, detail: Detail::None })),
        line(now - 2 * hour, "parth", item(worked, said("The test is in, and it fails on the emulator for now."))),
        line(now - 2 * hour + 95_000, "parth", end(worked, Outcome::Done, None)),
        line(now - hour, "parth", ask(failed, "Run the Android tests.")),
        line(
            now - hour + 2_000,
            "parth",
            end(
                failed,
                Outcome::Failed,
                Some("couldn't start claude: no such file or directory"),
            ),
        ),
        line(now - hour / 2, "parth", ask(stopped, "Rewrite the sync loop around a queue.")),
        line(
            now - hour / 2 + 8_000,
            "parth",
            item(
                stopped,
                said("Starting with the timer path, since the foreground path calls into it."),
            ),
        ),
        line(now - hour / 2 + 9_000, "parth", end(stopped, Outcome::Stopped, None)),
        line(now - hour / 3, "parth", ask(steered, "Look at how iOS schedules its sync.")),
        line(now - hour / 3, "parth", Body::Delivered { turn: steered }),
        line(now - hour / 3, "parth", item(steered, Item::Subagent { agent: "d".into(), title: "Read the iOS sync scheduler".into(), prompt: String::new() })),
        line(now - hour / 3, "parth", task(steered, "d", TaskKind::Agent, "Read the iOS sync scheduler", TaskStatus::Running)),
        line(now - hour / 3 + 4_000, "parth", item(steered, said("I've sent an agent to read the scheduler."))),
        line(now - hour / 3 + 5_000, "parth", ask(into, "Only the background path matters.")),
        line(now - hour / 3 + 9_000, "parth", end(steered, Outcome::Steered, None)),
        line(now - hour / 3 + 9_000, "parth", Body::Delivered { turn: into }),
        line(now - hour / 3 + 20_000, "parth", item(into, said("Understood. I'll report on the background path once the agent is back."))),
        line(now - hour / 3 + 21_000, "parth", end(into, Outcome::Done, None)),
        line(now - hour / 3 + 80_000, "parth", item(steered, Item::Result { call: "d".into(), ok: true, detail: Detail::None })),
        line(now - hour / 3 + 80_000, "parth", task(steered, "d", TaskKind::Agent, "Read the iOS sync scheduler", TaskStatus::Done)),
        line(
            now - hour / 3 + 80_000,
            "parth",
            Body::Start {
                turn: own,
                prompt: "Agent \"Read the iOS sync scheduler\" finished".into(),
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                from: Some(Origin::Task),
            },
        ),
        line(now - hour / 3 + 95_000, "parth", item(own, said("The background path claims nothing before it pulls, so iOS has the same race."))),
        line(now - hour / 3 + 96_000, "parth", end(own, Outcome::Done, None)),
        line(now - hour / 4, "parth", ask(lost, "Fix it there too.")),
        line(now - hour / 4, "parth", Body::Delivered { turn: lost }),
        line(now - hour / 4 + 30_000, "parth", item(lost, call("e", "Read", "clients/apple/Sync.swift"))),
        line(now - hour / 5, "parth", end(lost, Outcome::Lost, None)),
        line(now - hour / 6, "travis", ask(quiet, "And the Windows client?")),
    ] {
        lines.push(line);
    }
    let id = t.doc("claims fork.thread", &String::from_utf8(lines.serialize()).unwrap());
    let req = PreviewRequest {
        place: Place::new(Destination::File(id)),
        size: Vec2::new(1040.0, 1500.0),
        scale: 2.0,
        padding: 0.0,
        text: None,
    };
    let mut headless = Headless::open(&t.ws.resources(), Look::of(&t.ctx), &req);
    headless.tab.presentation = Presentation::Full;
    let ContentState::Open(TabContent::Thread(thread)) = &mut headless.tab.content else {
        panic!("a thread opens as a thread");
    };
    thread.me = "parth".into();
    thread.device = "parth-mac".into();
    thread.rows[0].fold.chosen = Some(true);
    thread.rows[3].fold.chosen = Some(true);
    thread.rows[0].opened.insert("a".into());
    thread.prefs = ThreadPrefs::default();
    thread.composer.set_text("Try it again with the lock held.");
    thread.error = Some("Choose a folder for turns to run in.".into());
    for _ in 0..6 {
        headless.frame();
        std::thread::sleep(Duration::from_millis(30));
    }
    let (pixels, dims) = gpu.render(headless.take_frame()).unwrap();
    std::fs::write(format!("{out}/thread-states.png"), encode_png(pixels, dims).unwrap()).unwrap();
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
    assert_eq!(thread.buffer.len(), saved.len());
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
    thread(&mut t).unsend(third);
    until(&mut t, "the third is taken back", |thread| thread.rows[2].view.ended.is_some());
    thread(&mut t).send_now();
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
    assert_eq!(thread(&mut t).draft(), "second");
    thread(&mut t).keep();
    assert_eq!(thread(&mut t).draft(), "half a thought", "leaving the edit brings the draft back");
    thread(&mut t).edit(second);
    thread(&mut t).send("second, again".into());
    assert_eq!(thread(&mut t).draft(), "half a thought", "and so does sending it");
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
    thread(&mut t).stop();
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
    thread.stop_task(&task);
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

    thread(&mut t).fork();
    until(&mut t, "the fork opens", |thread| thread.id != id);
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
