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

/// A workspace with a thread of `lines` open.
fn open(lines: &Buffer) -> Option<(TestWs, Uuid)> {
    let mut t = TestWs::new();
    let id = t.doc("pairing.thread", &String::from_utf8(lines.serialize()).unwrap());
    t.ws.open_file(id, true, true);
    t.idle(id);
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

fn key(key: egui::Key) -> egui::Event {
    let modifiers = egui::Modifiers::NONE;
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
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
fn a_message_is_sent_as_typed_less_the_blank_lines_around_it() {
    assert_eq!(message("\n \n    indented\r\n\tline2\n\n"), "    indented\n\tline2");
    assert_eq!(message("  hello  "), "  hello");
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

    until(&mut t, "a key is asked for", |thread| thread.keyless);
    t.frame_with(vec![egui::Event::Text("sk-wrong".into())]);
    t.frame_with(vec![key(egui::Key::Enter)]);
    until(&mut t, "the key is refused", |thread| thread.error.is_some());
    assert!(thread(&mut t).keyless);
    let typed = t.frame_with(vec![egui::Event::Text("sk-test".into())]);
    assert!(typed.text_interaction_rect.is_some() && typed.markdown_editor_text_updated);
    t.frame_with(vec![key(egui::Key::Enter)]);
    assert_eq!(thread(&mut t).draft(), "");
    until(&mut t, "the key is taken", |thread| !thread.models.is_empty());
    let keyed = thread(&mut t);
    assert_eq!(keyed.error, None);
    assert!(keyed.rows.is_empty() && keyed.sending.is_empty());
    let offered: Vec<&str> = keyed.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(offered, ["claude-test-2", "claude-other-1"]);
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
}

fn asking(me: &str, by: &str, ok: bool) -> Buffer {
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
    lines.push(line(now, by, Body::End { turn, outcome: Outcome::Done, detail: None }));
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

    open(&mut t, "refused.thread", asking(&me, &me, false));
    assert_eq!(thread(&mut t).asking, None);
    open(&mut t, "theirs.thread", asking(&me, "travis", true));
    assert_eq!(thread(&mut t).asking, None);

    open(&mut t, "asked.thread", asking(&me, &me, true));
    t.frame();
    let asked =
        Asking { path: "/elsewhere/".into(), reason: "to compare the plans".into(), write: false };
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
