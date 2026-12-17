use std::time::{Duration, Instant};

use egui::{Vec2, pos2};
use egui_wgpu_renderer::wgpu;
use futures::executor::block_on;
use lb_rs::model::thread::{Body, Detail, Item, Line};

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
        line(began + 1_000, "travis", session),
    ];
    let item = |turn, at, item| line(at, "travis", Body::Item { turn, agent: None, item, whole: None });
    lines.extend(
        done.into_iter()
            .map(|done| item(first, began + 30_000, done)),
    );
    lines.push(line(
        began + 72_000,
        "travis",
        Body::End { turn: first, outcome: Outcome::Done, detail: None, reason: None },
    ));
    lines.push(line(
        now - 12_000,
        "travis",
        ask(second, "Does the same race exist in the Android client's sync loop?"),
    ));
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
        // as if this device were travis's, with the turn underway and a message behind it
        thread.me = "travis".into();
        thread.device = "travis-mac".into();
        thread.set_preview_running(
            Some(mine),
            Some(Writing {
                turn: mine,
                thinking: true,
                text: "A test needs two devices on one account, each sending at the same".into(),
                done: false,
            }),
            vec!["Then run the whole suite.".into()],
        );
        thread.prefs = ThreadPrefs {
            dir: Some(DIR.into()),
            harness: None,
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
    let end = |turn, outcome, detail: Option<&str>| Body::End {
        turn,
        outcome,
        detail: detail.map(str::to_string),
        reason: None,
    };
    let item = |turn, item| Body::Item { turn, agent: None, item, whole: None };
    let hour = 60 * 60 * 1000;
    let edit = Detail::Diff {
        path: "clients/android/SyncModel.kt".into(),
        added: 12,
        removed: 0,
        patch: String::new(),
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
        line(now - hour / 3, "parth", ask(quiet, "And the iOS client?")),
    ] {
        lines.push(line);
    }
    let id = t.doc("claims fork.thread", &String::from_utf8(lines.serialize()).unwrap());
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
    thread.me = "parth".into();
    thread.device = "parth-mac".into();
    thread.rows[0].fold.chosen = Some(true);
    thread.prefs = ThreadPrefs::default();
    thread.composer.set_text("Try it again with the lock held.");
    thread.set_error("Choose a folder for turns to run in.".into());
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
    let mut t = TestWs::offline();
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

/// Frames until `done` says so of the workspace (useful when the thread tab is hidden or closed).
fn until_ws(t: &mut TestWs, what: &str, done: impl Fn(&mut TestWs) -> bool) {
    let started = Instant::now();
    loop {
        t.frame();
        if done(t) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_message_runs_a_turn_and_its_answer_arrives() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("hello".into());
    until(&mut t, "the turn ends", |thread| !thread.is_running());
    t.idle(id);

    // what the turn wrote and what the document holds are the same lines, each once
    let saved = Buffer::new(&t.ws.core.read_document(id).unwrap());
    let thread = thread(&mut t);
    assert_eq!(thread.error(), None);
    assert_eq!(ended(thread), [Some(Outcome::Done)]);
    assert!(thread.rows[0].view.answer.starts_with("heard 0 earlier"));
    assert_eq!(thread.buffer.len(), saved.len());
}

#[test]
fn a_thread_set_for_antigravity_runs_its_turns_there_and_stays_there() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    let tab = thread(&mut t);
    assert_eq!(tab.harness(), Harness::ClaudeCode);
    tab.antigravity =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_agy.py").into();
    tab.prefs = ThreadPrefs { harness: Some("antigravity".into()), ..tab.prefs.clone() };
    assert_eq!(tab.harness(), Harness::Antigravity);
    tab.send("hello".into());
    until(&mut t, "the turn ends", |thread| !thread.is_running());
    t.idle(id);

    let tab = thread(&mut t);
    assert_eq!(tab.error, None);
    assert_eq!(ended(tab), [Some(Outcome::Done)]);
    assert_eq!(tab.rows[0].view.answer, "heard 0 earlier: hello");
    assert_eq!(tab.buffer.session().unwrap().harness, "antigravity");

    // the session is Antigravity's now, whatever is chosen for new ones
    tab.prefs = ThreadPrefs { harness: None, ..tab.prefs.clone() };
    assert_eq!(tab.harness(), Harness::Antigravity);
    tab.send("again".into());
    until(&mut t, "the second turn ends", |thread| !thread.is_running() && thread.rows.len() == 2);
    let tab = thread(&mut t);
    assert_eq!(tab.rows[1].view.answer, "heard 1 earlier: again");
}

#[test]
fn a_thread_set_for_grok_build_runs_its_turns_there() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    let tab = thread(&mut t);
    tab.grok = concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_grok.py").into();
    tab.prefs = ThreadPrefs { harness: Some("grok_build".into()), ..tab.prefs.clone() };
    assert_eq!(tab.harness(), Harness::GrokBuild);
    tab.send("hello".into());
    until(&mut t, "the turn ends", |thread| !thread.is_running());
    t.idle(id);

    let tab = thread(&mut t);
    assert_eq!(tab.error, None);
    assert_eq!(ended(tab), [Some(Outcome::Done)]);
    assert_eq!(tab.rows[0].view.answer, "heard 0 earlier: hello");
    assert_eq!(tab.buffer.session().unwrap().harness, "grok_build");
}

#[test]
fn a_thread_set_for_pi_runs_its_turns_there() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    let tab = thread(&mut t);
    tab.pi = concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_pi.py").into();
    tab.prefs = ThreadPrefs { harness: Some("pi".into()), ..tab.prefs.clone() };
    assert_eq!(tab.harness(), Harness::Pi);
    tab.send("hello".into());
    until(&mut t, "the turn ends", |thread| !thread.is_running());
    t.idle(id);

    let tab = thread(&mut t);
    assert_eq!(tab.error, None);
    assert_eq!(ended(tab), [Some(Outcome::Done)]);
    assert_eq!(tab.rows[0].view.answer, "heard 0 earlier: hello");
    assert_eq!(tab.buffer.session().unwrap().harness, "pi");
}

#[test]
fn a_message_sent_during_my_turn_steers_or_waits_for_it() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    thread(&mut t).send("sleep:300 first".into());
    until(&mut t, "first turn begins", |thread| !thread.rows.is_empty());
    thread(&mut t).send("second".into());
    until(&mut t, "both turns end", |thread| !thread.is_running() && thread.rows.len() == 2);

    let thread = thread(&mut t);
    // In persistent Claude Code hosting, `second` steers/folds cleanly into the session.
    assert!(thread.rows[0].view.ended.is_some());
    assert_eq!(thread.rows[1].view.ended.as_ref().map(|e| e.outcome), Some(Outcome::Done));
    assert!(thread.rows[1].view.answer.contains("second"));
}

#[test]
fn send_now_unsend_and_edit_earlier_message_work_on_live_claude_session() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    // 1. Send Now interrupts a sleeping turn and delivers the queued message right away.
    thread(&mut t).send("sleep:15000 first".into());
    until(&mut t, "first turn starts", |thread| {
        thread.rows.len() == 1 && thread.rows[0].view.delivered.is_some()
    });
    thread(&mut t).send("urgent".into());
    until(&mut t, "urgent turn is queued", |thread| thread.rows.len() == 2);
    thread(&mut t).send_now();
    until(&mut t, "urgent finishes", |thread| !thread.is_running() && thread.rows.len() == 2);
    let th = thread(&mut t);
    assert!(th.rows[0].view.ended.as_ref().is_some_and(|e| e.steered()));
    assert_eq!(th.rows[1].view.ended.as_ref().map(|e| e.outcome), Some(Outcome::Done));
    assert!(th.rows[1].view.answer.contains("urgent"));

    // 2. Edit an earlier message rewinds the thread to that turn and replaces it.
    let first_id = th.rows[0].view.id;
    let now = chrono::Local::now().timestamp_millis();
    assert!(th.can_edit_turn(first_id, now));
    let cid = th.salt.with("thread_composer");
    th.begin_edit(first_id, cid);
    assert_eq!(th.editing(), Some(first_id));
    th.send("replacement".into());
    until(&mut t, "rewound turn finishes", |thread| {
        !thread.is_running()
            && thread.rows.len() == 1
            && thread.rows[0].view.prompt == "replacement"
    });
    let th = thread(&mut t);
    assert_eq!(th.editing(), None);
    assert_eq!(th.rows.len(), 1);
    assert!(th.rows[0].view.answer.starts_with("heard 0 earlier: replacement"));
}

#[test]
fn stop_ends_my_turn_and_cancels_what_waited_behind_it() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    {
        let th = thread(&mut t);
        th.grok =
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_grok.py").into();
        th.prefs = ThreadPrefs { harness: Some("grok_build".into()), ..th.prefs.clone() };
    }
    thread(&mut t).send("sleep:20000".into());
    until(&mut t, "the turn begins", |thread| thread.running_turn().is_some());
    thread(&mut t).send("never sent".into());
    until(&mut t, "second turn is queued", |thread| thread.rows.len() == 2);
    fill(&mut thread(&mut t).composer, "being typed");
    thread(&mut t).stop();
    until(&mut t, "the turns end", |thread| !thread.is_running());

    let thread = thread(&mut t);
    assert_eq!(ended(thread), [Some(Outcome::Stopped), Some(Outcome::Stopped)]);
    assert_eq!(typed(thread), "being typed");
}

fn typed(thread: &Thread) -> &str {
    &thread.composer.renderer.buffer.current.text
}

#[test]
fn whats_typed_outlasts_its_tab_and_goes_once_sent() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    fill(&mut thread(&mut t).composer, "half a thought");
    t.frame();
    // kept a moment after it's typed, not on every key
    assert_eq!(t.ws.cfg.get_thread_draft(id), "");
    t.frame_after(DRAFT_SECS + 0.1, vec![]);
    assert_eq!(t.ws.cfg.get_thread_draft(id), "half a thought");

    // typed since, and the tab closes before the moment is up
    fill(&mut thread(&mut t).composer, "half a thought, finished");
    t.frame();
    t.ws.close_tab(0);
    t.ws.open_file(id, true, true);
    t.idle(id);
    assert_eq!(typed(thread(&mut t)), "half a thought, finished");

    assert_eq!(thread(&mut t).take_message(), "half a thought, finished");
    assert_eq!(t.ws.cfg.get_thread_draft(id), "");
}

#[test]
fn shift_enter_in_the_message_box_continues_a_list() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    t.frame();
    fill(&mut thread(&mut t).composer, "- one");
    let enter = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::SHIFT,
    };
    t.frame_with(vec![enter]);
    t.frame();

    let thread = thread(&mut t);
    // Enter alone would have sent it; with Shift it's the Enter a note has
    assert!(thread.rows.is_empty() && !thread.is_running());
    assert_eq!(typed(thread), "- one\n- ");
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
    let end = Body::End { turn: underway, outcome: Outcome::Done, detail: None, reason: None };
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
        Body::End { turn: underway, outcome: Outcome::Done, detail: None, reason: None },
    ));
    let Some((mut t, id)) = open(&lines) else { return };
    assert!(
        matches!(thread(&mut t).host(), Host::Elsewhere { ref device, .. } if device == "travis-mac")
    );

    // a message can't be sent to someone else's session, even by a caller that tries
    thread(&mut t).send("me too".into());
    until(&mut t, "the send is refused", |thread| thread.error().is_some());
    assert!(
        thread(&mut t)
            .error()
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
    until(&mut t, "the fork's turn ends", |thread| !thread.is_running() && !thread.rows.is_empty());
    let forked = thread(&mut t);
    assert_eq!(forked.error(), None);
    assert_eq!(forked.host(), Host::Here);
    assert_eq!(forked.rows[0].view.answer, "heard 0 earlier with a record: go on");
}

#[test]
fn supervisor_keeps_turn_running_across_navigation_and_close_and_tracks_unseen() {
    use crate::workspace::ThreadBadge;

    let Some((mut t, thread_id)) = open(&Buffer::default()) else { return };
    let note_id = t.doc("other.md", "# Other\n");

    thread(&mut t).send("sleep:250 background".into());
    until(&mut t, "turn starts", |th| th.running_turn().is_some());
    assert_eq!(t.ws.thread_badge(thread_id), ThreadBadge::Running);

    // Navigate in-place away from the thread tab (drops `TabContent::Thread`).
    t.ws.navigate_to(Destination::File(note_id));
    t.idle(note_id);
    assert_eq!(t.ws.current_tab_id(), Some(note_id));
    assert_eq!(
        t.ws.thread_badge(thread_id),
        ThreadBadge::Running,
        "navigating away must not stop a running turn"
    );

    // Wait for the turn to complete while hidden -> becomes Unseen.
    until_ws(&mut t, "background turn finishes as unseen", |t| {
        t.ws.thread_badge(thread_id) == ThreadBadge::Unseen
    });

    // Reopen/view the thread -> clears Unseen and shows the completed answer.
    t.ws.open_file(thread_id, true, false);
    t.idle(thread_id);
    t.frame();
    assert_eq!(t.ws.thread_badge(thread_id), ThreadBadge::None);
    let th = thread(&mut t);
    assert_eq!(th.error(), None);
    assert_eq!(ended(th), [Some(Outcome::Done)]);
    assert!(th.rows[0].view.answer.contains("background"));

    // Start another turn, then close all tabs completely (dropping the thread tab).
    th.claude =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_claude.py").into();
    th.send("sleep:250 closed".into());
    until(&mut t, "second turn starts", |th| th.is_running());
    t.ws.close_all_tabs();
    t.frame();
    assert_eq!(t.ws.current_tab_id(), None);
    assert_eq!(
        t.ws.thread_badge(thread_id),
        ThreadBadge::Running,
        "closing a thread tab must not cancel its running turn"
    );

    until_ws(&mut t, "closed thread turn finishes as unseen", |t| {
        t.ws.thread_badge(thread_id) == ThreadBadge::Unseen
    });

    // Explicit stop cancels an active run; queued follow-ups go unsent.
    t.ws.open_file(thread_id, true, true);
    t.idle(thread_id);
    t.frame();
    assert_eq!(t.ws.thread_badge(thread_id), ThreadBadge::None);
    let th = thread(&mut t);
    th.claude =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../lb/lb-thread/tests/fake_claude.py").into();
    th.send("sleep:20000 cancel-me".into());
    th.send("queued-never-sent".into());
    until(&mut t, "third turn starts", |th| th.running_turn().is_some() && th.rows.len() == 4);
    assert_eq!(t.ws.thread_badge(thread_id), ThreadBadge::Running);
    thread(&mut t).stop();
    until(&mut t, "explicit stop ends turn", |th| !th.is_running());
    assert_eq!(t.ws.thread_badge(thread_id), ThreadBadge::None);
    assert_eq!(
        ended(thread(&mut t)),
        [Some(Outcome::Done), Some(Outcome::Done), Some(Outcome::Stopped), Some(Outcome::Stopped)]
    );
}

#[test]
fn an_answer_is_selected_by_dragging_across_it() {
    let now = chrono::Local::now().timestamp_millis();
    let Some((mut t, _)) = open(&sample(now).0) else { return };
    t.frame();
    t.frame();
    let answer = thread(&mut t).rows[0].answer.rect;
    assert!(answer.is_positive(), "the answer drew: {answer:?}");
    assert_eq!(thread(&mut t).rows[0].answer.selected(), "");

    let (from, to) = (answer.left_top() + egui::vec2(2.0, 8.0), answer.left_top() + egui::vec2(120.0, 8.0));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    t.frame_with(vec![egui::Event::PointerMoved(from)]);
    t.frame_with(vec![button(from, true)]);
    for step in 1..=6 {
        t.frame_with(vec![egui::Event::PointerMoved(from + (to - from) * (step as f32 / 6.0))]);
    }
    t.frame_with(vec![button(to, false)]);
    t.frame();

    let row = &thread(&mut t).rows[0];
    let selected = row.answer.selected().to_string();
    assert!(!selected.is_empty(), "a drag across the answer selects some of it");
    assert!(row.view.answer.contains(&selected), "{selected:?} is the answer's text");
}

#[test]
fn blank_lines_between_an_answers_blocks_take_no_room() {
    let t = TestWs::offline();
    let mut answer = Selectable::new(t.ctx.clone());
    let once = answer.height("One thing.\n\n- a point\n- another\n\nThe last thing.", 600.0);
    let thrice = answer.height("One thing.\n\n\n\n- a point\n- another\n\n\n\nThe last thing.", 600.0);
    assert_eq!(once, thrice, "however many blank lines are written, the blocks stand as far apart");

    // a note, where a blank line is a row, is taller for each of them
    let mut note = MdEdit::empty(t.ctx.clone());
    let mut tall = |md: &str| {
        note.set_text(md);
        note.measure_height(600.0)
    };
    let (noted, spaced) = (tall("One thing.\n\nThe last thing."), tall("One thing.\n\n\n\nThe last thing."));
    assert!(noted < spaced, "a note's blank lines are rows: {noted} {spaced}");
    assert!(answer.height("One thing.\n\nThe last thing.", 600.0) < noted);
}

/// A provider that answers every completion asked of it by saying `text`, in the dialect most
/// of them speak. It lists no models.
fn provider(text: &'static str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut sock in listener.incoming().flatten() {
            let (mut asked, mut chunk) = (Vec::new(), [0u8; 4096]);
            // the whole of what's asked is read before any of it is answered
            let whole = |asked: &[u8]| {
                let Some(head) = asked.windows(4).position(|w| w == b"\r\n\r\n") else {
                    return false;
                };
                let said = String::from_utf8_lossy(&asked[..head]).to_lowercase();
                let length = said
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                    .unwrap_or(0usize);
                asked.len() >= head + 4 + length
            };
            while !whole(&asked) {
                match sock.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => asked.extend_from_slice(&chunk[..n]),
                }
            }
            let completion = String::from_utf8_lossy(&asked).contains("/messages");
            let answer = match completion {
                true => format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
                     data: {}\n\ndata: {}\n\ndata: {}\n\n",
                    serde_json::json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                    serde_json::json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
                    serde_json::json!({ "type": "message_stop" }),
                ),
                false => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string(),
            };
            let _ = sock.write_all(answer.as_bytes());
        }
    });
    format!("http://{addr}")
}

#[test]
fn a_thread_of_lockbooks_own_agent_needs_no_folder_and_has_no_host() {
    let mut t = TestWs::offline();
    let house = serde_json::json!({
        "kind": "anthropic",
        "base_url": provider("There are no notes here yet."),
        "api_key": "sk-test",
        "model": "small",
    });
    let file = t
        .ws
        .core
        .create_at_path("/.agent/providers/anthropic.json")
        .unwrap();
    t.ws.core
        .write_document(file.id, house.to_string().as_bytes())
        .unwrap();
    let id = t.doc("planning.thread", "");
    t.ws.open_file(id, true, true);
    t.idle(id);

    // no folder of the device's is chosen: it works where the thread is
    let tab = thread(&mut t);
    tab.prefs = ThreadPrefs { harness: Some("lockbook".into()), ..Default::default() };
    assert_eq!(tab.harness(), Harness::Lockbook);
    assert_eq!(tab.dir(), Some(PathBuf::from("/")));
    assert_eq!(tab.host(), Host::Nobody);
    tab.send("what's here?".into());
    until(&mut t, "the turn ends", |thread| !thread.is_running() && !thread.rows.is_empty());
    t.idle(id);

    let tab = thread(&mut t);
    assert_eq!(tab.error(), None);
    assert_eq!(ended(tab), [Some(Outcome::Done)]);
    assert_eq!(tab.rows[0].view.answer, "There are no notes here yet.");
    assert_eq!(tab.buffer.session().unwrap().harness, "lockbook");

    // the session is the thread's, so on another device, and to anyone else it's shared with,
    // it's theirs to send to as much as it was the first's
    tab.device = "a-phone".into();
    assert_eq!(tab.host(), Host::Here);
    tab.me = "parth".into();
    assert_eq!(tab.host(), Host::Here);
    // and it stays Lockbook's, whatever is chosen for new ones
    tab.prefs = ThreadPrefs::default();
    assert_eq!(tab.harness(), Harness::Lockbook);
    tab.send("and now?".into());
    until(&mut t, "the second turn ends", |thread| !thread.is_running() && thread.rows.len() == 2);
    let tab = thread(&mut t);
    assert_eq!(tab.error(), None);
    assert_eq!(ended(tab), [Some(Outcome::Done), Some(Outcome::Done)]);
}

#[test]
fn thread_sticky_prefs_never_mismatch_harness_and_model_across_tabs() {
    // Pure reconciliation checks (no server needed):
    let mut mismatched = ThreadPrefs {
        harness: Some("claude_code".into()),
        model: Some("fable".into()),
        effort: Some("high".into()),
        ..Default::default()
    };
    Thread::sanitize_prefs_for_harness(Harness::Antigravity, true, &mut mismatched);
    assert_eq!(mismatched.harness.as_deref(), Some("antigravity"));
    assert_eq!(
        mismatched.model, None,
        "Claude model must be cleared when session harness is Antigravity"
    );

    let mut mismatched_back = ThreadPrefs {
        harness: Some("antigravity".into()),
        model: Some("gemini-4-neon".into()),
        ..Default::default()
    };
    Thread::sanitize_prefs_for_harness(Harness::ClaudeCode, true, &mut mismatched_back);
    assert_eq!(mismatched_back.harness.as_deref(), Some("claude_code"));
    assert_eq!(
        mismatched_back.model, None,
        "Antigravity model must be cleared when session harness is Claude Code"
    );

    // Valid models stay intact for their harness.
    let mut valid_ag = ThreadPrefs {
        harness: Some("claude_code".into()),
        model: Some("gemini-4-neon".into()),
        ..Default::default()
    };
    Thread::sanitize_prefs_for_harness(Harness::Antigravity, true, &mut valid_ag);
    assert_eq!(valid_ag.harness.as_deref(), Some("antigravity"));
    assert_eq!(valid_ag.model.as_deref(), Some("gemini-4-neon"));

    assert!(Thread::model_belongs_to_harness(Harness::ClaudeCode, "fable"));
    assert!(!Thread::model_belongs_to_harness(Harness::ClaudeCode, "gemini-4-neon"));
    assert!(Thread::model_belongs_to_harness(Harness::Antigravity, "gemini-4-neon"));
    assert!(!Thread::model_belongs_to_harness(Harness::Antigravity, "fable"));
    assert!(Thread::model_belongs_to_harness(Harness::GrokBuild, "grok-4.7"));
    assert!(!Thread::model_belongs_to_harness(Harness::GrokBuild, "fable"));
    assert!(Thread::model_belongs_to_harness(Harness::Pi, "openai/gpt-oss-120b"));
    assert!(!Thread::model_belongs_to_harness(Harness::Pi, "fable"));
}

fn exchange(turns: usize) -> (Buffer, Vec<Uuid>) {
    let now = chrono::Local::now().timestamp_millis();
    let ids: Vec<Uuid> = (0..turns).map(|_| Uuid::new_v4()).collect();
    let mut lines = Buffer::default();
    for (at, turn) in ids.iter().copied().enumerate() {
        let began = now - (turns - at) as i64 * 60_000;
        let item = said(&"A line of the answer.\n\n".repeat(30));
        let end = Body::End { turn, outcome: Outcome::Done, detail: None, reason: None };
        lines.push(line(began, "travis", ask(turn, &format!("question {at}"))));
        lines.push(line(
            began + 1000,
            "travis",
            Body::Item { turn, agent: None, item, whole: None },
        ));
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

fn codex(t: &mut TestWs) {
    let th = thread(t);
    let prefs = ThreadPrefs { harness: Some(Harness::Codex.name().into()), ..th.prefs.clone() };
    th.set_prefs(prefs);
}

fn all_ended(thread: &Thread, count: usize) -> bool {
    thread.rows.len() == count
        && thread.rows.iter().all(|row| row.view.ended.is_some())
        && !thread.is_running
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

#[test]
fn what_codex_asks_to_do_is_the_users_to_allow() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    codex(&mut t);
    thread(&mut t).send("approve".into());
    until(&mut t, "codex asks", |thread| !thread.approvals().is_empty());
    let approval = thread(&mut t).approvals()[0].clone();
    assert_eq!(approval.asks, "run `/bin/zsh -lc 'git status --short'`");
    assert_eq!(approval.reason.as_deref(), Some("it needs the network"));

    thread(&mut t).approve(&approval.id, true);
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    let thread = thread(&mut t);
    assert!(thread.approvals().is_empty());
    assert_eq!(thread.rows[0].view.answer, "accept: heard 0 earlier: approve");
}

#[test]
fn codex_approvals_survive_closing_and_reopening_the_tab() {
    let Some((mut t, id)) = open(&Buffer::default()) else { return };
    codex(&mut t);
    thread(&mut t).send("approve".into());
    until(&mut t, "codex asks", |thread| !thread.approvals().is_empty());
    let approval = thread(&mut t).approvals()[0].clone();

    t.ws.close_tab(0);
    t.frame();
    t.ws.open_file(id, true, true);
    t.idle(id);
    until(&mut t, "pending approval reappears", |thread| !thread.approvals().is_empty());
    assert_eq!(thread(&mut t).approvals()[0].id, approval.id);

    thread(&mut t).approve(&approval.id, false);
    until(&mut t, "the turn ends", |thread| all_ended(thread, 1));
    assert!(thread(&mut t).approvals().is_empty());
}

#[test]
fn sanitize_prefs_handles_codex_permissions_and_apple_models() {
    let mut prefs = ThreadPrefs {
        harness: Some(Harness::Codex.name().into()),
        model: Some("sonnet".into()),
        permission: Some("acceptEdits".into()),
        ..Default::default()
    };
    Thread::sanitize_prefs_for_harness(Harness::Codex, false, &mut prefs);
    assert_eq!(prefs.model, None);
    assert_eq!(prefs.permission, None);

    prefs.model = Some("gpt-5.4".into());
    prefs.permission = Some("read-only".into());
    Thread::sanitize_prefs_for_harness(Harness::Codex, false, &mut prefs);
    assert_eq!(prefs.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(prefs.permission.as_deref(), Some("read-only"));

    // Switching back to Claude Code drops Codex-only model & read-only permission.
    Thread::sanitize_prefs_for_harness(Harness::ClaudeCode, false, &mut prefs);
    assert_eq!(prefs.model, None);
    assert_eq!(prefs.permission, None);

    // Lockbook accepts Apple Foundation Models and rejects Codex gpt-* models.
    let mut lb_prefs = ThreadPrefs {
        harness: Some(Harness::Lockbook.name().into()),
        model: Some("apple-on-device".into()),
        ..Default::default()
    };
    Thread::sanitize_prefs_for_harness(Harness::Lockbook, false, &mut lb_prefs);
    assert_eq!(lb_prefs.model.as_deref(), Some("apple-on-device"));

    lb_prefs.model = Some("gpt-5.4".into());
    Thread::sanitize_prefs_for_harness(Harness::Lockbook, false, &mut lb_prefs);
    assert_eq!(lb_prefs.model, None);
}

#[test]
fn composer_ime_commits_emojis_and_dictation_without_premature_send() {
    let Some((mut t, _)) = open(&Buffer::default()) else { return };
    let ctx = t.ctx.clone();
    let composer_id = thread(&mut t).salt.with("ds_thread_composer");
    let rect = egui::Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(400.0, 80.0));

    let run_frame = |t: &mut TestWs, focus: bool, events: Vec<egui::Event>| -> (bool, bool) {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(600.0, 400.0)));
        raw.events = events;
        let mut send = false;
        let mut out = ctx.run_ui(raw, |ui| {
            if focus {
                ui.memory_mut(|m| m.request_focus(composer_id));
            }
            let th = thread(t);
            send = th.handle_composer_input(ui.ctx(), composer_id);
            th.composer_mut().show(ui, rect, composer_id);
        });
        out.textures_delta.clear();
        (send, out.platform_output.ime.is_some())
    };

    // Frame 1: focus the composer and commit an emoji via IME (macOS Emoji Picker flow).
    let (send, ime_on) =
        run_frame(&mut t, true, vec![egui::Event::Ime(egui::ImeEvent::Commit("🚀".into()))]);
    assert!(!send);
    assert!(ime_on, "focused thread composer must advertise IMEOutput");
    assert_eq!(thread(&mut t).composer().renderer.buffer.current.text, "🚀");

    // Frame 2: dictation preedit (" hello") + Enter on same frame must not send.
    let (send, ime_on) = run_frame(
        &mut t,
        false,
        vec![
            egui::Event::Ime(egui::ImeEvent::Preedit {
                text: " hello".into(),
                active_range_chars: None,
            }),
            egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    assert!(!send);
    assert!(ime_on);
    assert_eq!(thread(&mut t).composer().renderer.buffer.current.text, "🚀 hello");
    assert!(thread(&mut t).composer().renderer.ime_marked.is_some());

    // Frame 3: dictation commits with macOS unmarkText Preedit("") + Commit(" hello world") + Enter.
    let (send, ime_on) = run_frame(
        &mut t,
        false,
        vec![
            egui::Event::Ime(egui::ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            }),
            egui::Event::Ime(egui::ImeEvent::Commit(" hello world".into())),
            egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    assert!(!send, "Enter on an IME commit frame must not prematurely send");
    assert!(ime_on);
    assert_eq!(thread(&mut t).composer().renderer.buffer.current.text, "🚀 hello world");
    assert!(thread(&mut t).composer().renderer.ime_marked.is_none());

    // Frame 4: drain any deferred Enter from Frame 3 before testing plain Enter.
    let _ = run_frame(&mut t, false, vec![]);

    // Frame 5: plain Enter with no active IME commits send cleanly.
    let (send, _) = run_frame(
        &mut t,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(send);
    assert_eq!(thread(&mut t).take_message(), "🚀 hello world");
    assert!(thread(&mut t).composer().renderer.ime_marked.is_none());
}

#[test]
fn an_answers_picture_draws_in_the_room_kept_for_it() {
    use crate::tab::markdown_editor::tests::harness::TestEmbeds;
    let t = TestWs::offline();
    let embeds = std::sync::Arc::new(TestEmbeds::default());
    // taller than an answer lets a picture be, and than the window
    embeds.complete("lb://pic", egui::vec2(1600.0, 3200.0));
    let md = "Before.\n\n![pic](lb://pic)\n\nAfter.";
    let mut answer = Selectable::new(t.ctx.clone());
    answer.ensure_edit().renderer.embeds = Box::new(embeds);

    let mut kept = 0.0;
    for _ in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1000.0, 900.0))),
            ..Default::default()
        };
        let mut full = t.ctx.run_ui(input, |ui| {
            kept = answer.height(md, 680.0);
            answer.show(ui, Id::new("answer"), md, pos2(0.0, 0.0), 680.0);
        });
        full.textures_delta.clear();
    }

    let edit = answer.edit.as_ref().unwrap();
    let lowest = edit
        .renderer
        .fragments
        .iter()
        .map(|f| f.rect.bottom())
        .fold(0.0, f32::max);
    assert!(kept < 900.0, "the picture is held to an answer's, not the window's: {kept}");
    assert!(lowest <= kept + 0.5, "what's after the picture draws within {kept}: {lowest}");
}

#[test]
fn a_messages_plate_is_as_wide_as_its_text_wraps() {
    let t = TestWs::offline();
    let mut prompt = Selectable::new(t.ctx.clone());
    let row = prompt.height("continue", 500.0);
    for md in [
        "continue",
        "Perfect, bring in the optional siblings too.",
        "I don't know the exact branches to merge, can you guess? Let me know what you find and we can go from there, no rush on this one.",
        "one line\nand another that is a good deal longer than the first",
    ] {
        let width = prompt.fit_width(md, 500.0);
        let tall = prompt.height(md, 500.0);
        assert!(width <= 500.0, "{md:?} fits in what it's given");
        assert_eq!(prompt.height(md, width), tall, "{md:?} wraps no more at {width} than at 500");
        if tall == row {
            assert!(prompt.height(md, width - 2.0) > tall, "{md:?} has no room to spare at {width}");
        }
    }
}
