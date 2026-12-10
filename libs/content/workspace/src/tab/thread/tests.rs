use std::time::{Duration, Instant};

use egui::{Vec2, pos2};
use egui_wgpu_renderer::wgpu;
use futures::executor::block_on;
use lb_rs::model::thread::{Body, Line};
use serde_json::{Value, json};

use super::*;
use crate::preview::{Headless, Look, PreviewGpu, PreviewRequest, encode_png};
use crate::tab::{ContentState, Destination, Place, Presentation, TabContent};
use crate::test_utils::ws::TestWs;
use crate::theme::palette_v2::{Mode, Theme};

const DIR: &str = "/Users/dev/lockbook";

fn line(ts: i64, by: &str, body: Body) -> Line {
    Line { id: Uuid::new_v4(), ts, by: by.into(), device: format!("{by}-mac"), body }
}

fn said(blocks: Value) -> Value {
    json!({
        "type": "assistant", "uuid": Uuid::new_v4(), "cwd": DIR, "effort": "high",
        "message": { "model": "claude-sonnet-5-5", "content": blocks },
    })
}

fn returned(id: &str) -> Value {
    json!({
        "type": "user", "uuid": Uuid::new_v4(),
        "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }] },
    })
}

/// A thread with a finished turn, a teammate's turn underway, and one of mine just begun.
fn sample(now: i64) -> (Buffer, Uuid) {
    let (first, second, third) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let start = |turn, prompt: &str| Body::Start {
        turn,
        prompt: prompt.into(),
        checkout: None,
        model: None,
        effort: None,
    };
    let entries = |turn, entries| Body::Entries { turn, file: None, entries };
    let began = now - 20 * 60 * 1000;
    let lines = vec![
        line(
            began,
            "travis",
            start(
                first,
                "Two devices claiming the thread at once both think they won. Find out why and \
                 fix it.",
            ),
        ),
        line(
            began + 30_000,
            "travis",
            entries(
                first,
                vec![
                    said(json!([
                        { "type": "thinking", "thinking": "Both devices write a claim line, then each checks whether its own came first. The check uses the timestamp each machine wrote, so two clocks a few seconds apart can each see themselves as first." },
                        { "type": "tool_use", "id": "a", "name": "Read", "input": { "file_path": format!("{DIR}/libs/lb/lb-thread/src/lib.rs") } },
                    ])),
                    returned("a"),
                    said(json!([
                        { "type": "text", "text": "The server already fixes the order the lines arrive in, so I'll compare positions instead of clocks." },
                        { "type": "tool_use", "id": "b", "name": "Edit", "input": {
                            "file_path": format!("{DIR}/libs/lb/lb-thread/src/lib.rs"),
                            "old_string": "a\nb\nc\nd\ne", "new_string": "a\nx\ny\nz\nw\nv\nu\ne" } },
                    ])),
                    returned("b"),
                    said(json!([
                        { "type": "tool_use", "id": "c", "name": "Bash", "input": { "command": "cargo test -p lb-thread" } },
                    ])),
                    returned("c"),
                    said(json!([
                        { "type": "text", "text": "The claim compared clocks from two machines, so a slow clock could win late. It now uses the order the server received the lines.\n\n- `lib.rs` picks the winner by position, not timestamp\n- the two-device test now passes 50 runs in a row" },
                    ])),
                ],
            ),
        ),
        line(
            began + 72_000,
            "travis",
            Body::End { turn: first, outcome: Outcome::Done, detail: None },
        ),
        line(
            now - 12_000,
            "parth",
            start(second, "Does the same race exist in the Android client's sync loop?"),
        ),
        line(
            now - 4_000,
            "parth",
            entries(
                second,
                vec![
                    said(json!([
                        { "type": "thinking", "thinking": "The Android client syncs on a timer and on app foreground. I need to see whether either path claims anything before it pulls." },
                        { "type": "tool_use", "id": "d", "name": "Grep", "input": { "pattern": "fn sync", "path": format!("{DIR}/clients/android") } },
                    ])),
                    returned("d"),
                    said(json!([
                        { "type": "tool_use", "id": "e", "name": "Read", "input": { "file_path": format!("{DIR}/clients/android/app/src/main/java/app/lockbook/model/SyncModel.kt") } },
                    ])),
                ],
            ),
        ),
        line(now - 3_000, "travis", start(third, "While you're in there, add a test for it.")),
    ];
    let mut buffer = Buffer::default();
    for line in lines {
        buffer.push(line);
    }
    (buffer, third)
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
        // as if this device were travis's, with its turn underway and a message behind it
        thread.me = "travis".into();
        thread.device = "travis-mac".into();
        let (_tx, rx) = channel();
        thread.run = Some(Run { turn: Some(mine), rx, stop: Arc::new(Notify::new()) });
        std::mem::forget(_tx);
        thread.writing = Some(Writing {
            turn: mine,
            thinking: true,
            text: "A test needs two devices on one account, each sending at the same".into(),
            done: false,
        });
        thread.queue.push_back("Then run the whole suite.".into());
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

    // the states a thread is in less often: work unfolded, and turns that failed, were stopped,
    // or went quiet; no folder chosen yet, and something gone wrong
    let (sample, _) = sample(now);
    let mut lines = Buffer::default();
    for line in sample.lines().take(3) {
        lines.push(line.clone());
    }
    let (failed, stopped, quiet) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let ask = |turn, prompt: &str| Body::Start {
        turn,
        prompt: prompt.into(),
        checkout: None,
        model: None,
        effort: None,
    };
    let end = |turn, outcome, detail: Option<&str>| Body::End {
        turn,
        outcome,
        detail: detail.map(str::to_string),
    };
    let hour = 60 * 60 * 1000;
    for line in [
        line(now - hour, "parth", ask(failed, "Run the Android tests.")),
        line(
            now - hour + 2_000,
            "parth",
            end(
                failed,
                Outcome::Failed,
                Some("Claude Code couldn't start: no such file or directory"),
            ),
        ),
        line(now - hour / 2, "parth", ask(stopped, "Rewrite the sync loop around a queue.")),
        line(
            now - hour / 2 + 8_000,
            "parth",
            Body::Entries {
                turn: stopped,
                file: None,
                entries: vec![said(json!([
                    { "type": "text", "text": "Starting with the timer path, since the foreground path calls into it." },
                ]))],
            },
        ),
        line(now - hour / 2 + 9_000, "parth", end(stopped, Outcome::Stopped, None)),
        line(now - hour / 3, "parth", ask(quiet, "And the iOS client?")),
    ] {
        lines.push(line);
    }
    let id = t.doc("states.thread", &String::from_utf8(lines.serialize()).unwrap());
    let req = PreviewRequest {
        place: Place::new(Destination::File(id)),
        size: Vec2::new(1040.0, 980.0),
        scale: 2.0,
        padding: 0.0,
        text: None,
    };
    let mut headless = Headless::open(&t.ws.resources(), Look::of(&t.ctx), &req);
    headless.tab.presentation = Presentation::Full;
    let ContentState::Open(TabContent::Thread(thread)) = &mut headless.tab.content else {
        panic!("a thread opens as a thread");
    };
    thread.rows[0].fold.chosen = Some(true);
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

/// A workspace with an empty thread open, its turns run by the stand-in for Claude Code that
/// lb-thread's tests use. `None`, having said so, where there's no server or python for it.
fn open(lines: &Buffer) -> Option<(TestWs, Uuid)> {
    if ::test_utils::without_server() {
        return None;
    }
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
    thread.prefs = ThreadPrefs { dir: Some(dir), ..Default::default() };
    Some((t, id))
}

fn thread(t: &mut TestWs) -> &mut Thread {
    match &mut t.ws.current_tab_mut().unwrap().content {
        ContentState::Open(TabContent::Thread(thread)) => thread,
        _ => panic!("a thread opens as a thread"),
    }
}

/// Frames until `done` says so.
fn until(t: &mut TestWs, what: &str, done: impl Fn(&mut Thread) -> bool) {
    let started = Instant::now();
    loop {
        t.frame();
        if done(thread(t)) {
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

#[test]
fn a_message_runs_a_turn_and_its_answer_arrives() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("hello".into());
    until(&mut t, "the turn ends", |thread| thread.run.is_none());
    t.idle(id);

    // what the turn wrote and what the document holds are the same lines, each once
    let saved = Buffer::new(&t.ws.core.read_document(id, false).unwrap());
    let thread = thread(&mut t);
    assert_eq!(thread.error, None);
    assert_eq!(ended(thread), [Some(Outcome::Done)]);
    assert!(thread.rows[0].view.answer.starts_with("heard 0 earlier"));
    assert_eq!(thread.buffer.len(), saved.len());
}

#[test]
fn a_message_sent_during_my_turn_waits_for_it() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:300 first".into());
    thread(&mut t).send("second".into());
    assert_eq!(thread(&mut t).queue.len(), 1);
    until(&mut t, "both turns end", |thread| thread.run.is_none() && thread.rows.len() == 2);

    let thread = thread(&mut t);
    assert_eq!(ended(thread), [Some(Outcome::Done), Some(Outcome::Done)]);
    // the second began after the first ended, so it was resumed with the first
    assert!(thread.rows[1].view.answer.starts_with("heard 1 earlier"));
}

#[test]
fn stop_ends_my_turn_and_drops_what_waited_behind_it() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:20000".into());
    thread(&mut t).send("never sent".into());
    until(&mut t, "the turn begins", |thread| {
        thread.run.as_ref().is_some_and(|run| run.turn.is_some())
    });
    thread(&mut t).stop();
    until(&mut t, "the turn ends", |thread| thread.run.is_none());

    assert_eq!(ended(thread(&mut t)), [Some(Outcome::Stopped)]);
}

#[test]
fn a_turn_folds_when_it_ends_unless_its_being_read() {
    let now = chrono::Local::now().timestamp_millis();
    let (sample, _) = sample(now);
    // the finished turn, and the teammate's that's underway
    let mut lines = Buffer::default();
    for line in sample.lines().take(5) {
        lines.push(line.clone());
    }
    let Some((mut t, _)) = open(&lines) else { return };
    t.frame();
    t.frame();

    let open = |thread: &Thread, at: usize| thread.rows[at].trace != Rect::NOTHING;
    let thread = thread(&mut t);
    assert!(!open(thread, 0), "a turn that ended unseen arrives folded");
    assert!(open(thread, 1), "a turn underway shows its work");

    // it ends with the pointer resting on its work
    let over = thread.rows[1].trace.center();
    let turn = thread.rows[1].view.id;
    let end = line(now, "parth", Body::End { turn, outcome: Outcome::Done, detail: None });
    let mut ended = thread.buffer.clone();
    ended.push(end);
    t.frame_with(vec![egui::Event::PointerMoved(over)]);
    self::thread(&mut t).reload(&ended.serialize());
    t.frame();
    t.frame();
    assert!(open(self::thread(&mut t), 1), "work being read stays open");

    t.frame_with(vec![egui::Event::PointerMoved(pos2(2.0, 2.0))]);
    t.frame();
    assert!(!open(self::thread(&mut t), 1), "and folds once the reader leaves");
}
