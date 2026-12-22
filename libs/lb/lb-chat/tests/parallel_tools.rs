//! Deterministic async tests verifying parallel tool-call execution, exact
//! result ordering, barrier isolation for mutating calls, and cancellation in
//! `lb-chat`.

use std::future::Future;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lb_chat::{Call, ToolOutcome, ToolSchema, Tools};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::account::Account;
use lb_rs::model::core_config::{ClientType, Config};
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::meta::Meta;
use lb_rs::model::pubkey;
use lb_rs::model::thread::{Body, Detail, Item, Line, Outcome};
use lb_thread::{Command, Event};
use serde_json::{Value, json};
use tokio::sync::mpsc::unbounded_channel;

/// Creates an in-memory `Lb` with a seeded local account and root folder,
/// requiring no external server.
fn offline_lb() -> Lb {
    let config = Config {
        writeable_path: format!("/tmp/lb-parallel-test-{}", Uuid::new_v4()),
        logs: false,
        stdout_logs: false,
        colored_logs: false,
        background_work: false,
        client_name: "tests".into(),
        build_info: None,
        client_type: ClientType::Unknown,
        ..Default::default()
    };
    let network = lb_rs::io::network::Network { client_type: config.client_type, ..Default::default() };
    let lb = Lb::in_memory(config, network).unwrap();
    let core = lb.async_lb().clone();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut tx = core.begin_tx().await;
        let db = tx.db();
        let account = Account {
            username: format!("u{}", Uuid::new_v4().simple())
                .chars()
                .take(20)
                .collect(),
            api_url: "http://127.0.0.1:1".into(),
            private_key: pubkey::generate_key(),
        };
        let root = Meta::create_root(&account, &core.entropy)
            .unwrap()
            .sign_with(&account)
            .unwrap();
        let root_id = *root.id();
        db.account.replace(account.clone()).unwrap();
        db.base_metadata.insert(root_id, root).unwrap();
        db.last_synced.replace(0).unwrap();
        db.root.replace(root_id).unwrap();
        db.pub_key_lookup
            .insert(Owner(account.public_key()), account.username.clone())
            .unwrap();
        core.keychain.cache_account(account).await.unwrap();
        tx.end();
    });
    lb
}

fn sse(events: &[Value]) -> String {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    format!("{head}{body}")
}

fn sse_text(text: &str) -> String {
    sse(&[
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        json!({ "type": "message_stop" }),
    ])
}

fn sse_calls(calls: &[(&str, &str, &str)]) -> String {
    let mut events = Vec::new();
    for (idx, (id, name, args)) in calls.iter().enumerate() {
        events.push(json!({
            "type": "content_block_start",
            "index": idx,
            "content_block": { "type": "tool_use", "id": id, "name": name }
        }));
        events.push(json!({
            "type": "content_block_delta",
            "index": idx,
            "delta": { "type": "input_json_delta", "partial_json": args }
        }));
    }
    events.push(json!({ "type": "message_stop" }));
    sse(&events)
}

fn read_http_request(sock: &mut TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = sock.read(&mut tmp).unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
        let header_str = String::from_utf8_lossy(&buf[..end]).to_string();
        let path = header_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("")
            .to_string();
        let len = header_str
            .to_lowercase()
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .map_or(0, |v| v.trim().parse::<usize>().unwrap());
        if buf.len() >= end + 4 + len {
            let body = String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).into_owned();
            return (path, body);
        }
    }
    (String::new(), String::new())
}

/// Local mock Anthropic server: serves `/models` with an empty list and
/// serves each `/messages` POST with the next canned SSE response.
fn serve_anthropic(responses: Vec<String>) -> (String, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut iter = responses.into_iter();
        loop {
            let Ok((mut sock, _)) = listener.accept() else { break };
            let (path, body) = read_http_request(&mut sock);
            if path.contains("/models") {
                let empty = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"data\":[]}";
                let _ = sock.write_all(empty.as_bytes());
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                let _ = tx.send(parsed);
            }
            let Some(resp) = iter.next() else { break };
            let _ = sock.write_all(resp.as_bytes());
            if iter.len() == 0 {
                break;
            }
        }
    });
    (format!("http://{addr}"), rx)
}

fn setup_vault_and_thread(base_url: &str) -> (Lb, Uuid) {
    let lb = offline_lb();
    let provider = json!({
        "kind": "anthropic",
        "base_url": base_url,
        "model": "mock-parallel",
        "api_key": "test-key",
    });
    let prov_file = lb.create_at_path("/.agent/providers/anthropic.json").unwrap();
    lb.write_document(prov_file.id, provider.to_string().as_bytes())
        .unwrap();
    let thread = lb.create_at_path("/home/chat.thread").unwrap();
    (lb, thread.id)
}

#[derive(Clone, Default)]
struct Tracker {
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
    max_in_flight_during_mutation: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<String>>>,
    first_start: Arc<Mutex<Option<Instant>>>,
    last_end: Arc<Mutex<Option<Instant>>>,
}

impl Tracker {
    fn enter(&self, tag: &str, mutating: bool) {
        let mut first = self.first_start.lock().unwrap();
        if first.is_none() {
            *first = Some(Instant::now());
        }
        drop(first);
        let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
        if mutating {
            self.max_in_flight_during_mutation
                .fetch_max(cur, Ordering::SeqCst);
        }
        self.events.lock().unwrap().push(format!("start:{tag}"));
    }

    fn exit(&self, tag: &str) {
        self.events.lock().unwrap().push(format!("end:{tag}"));
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        *self.last_end.lock().unwrap() = Some(Instant::now());
    }

    fn batch_duration(&self) -> Duration {
        let start = self.first_start.lock().unwrap().expect("no start recorded");
        let end = self.last_end.lock().unwrap().expect("no end recorded");
        end.saturating_duration_since(start)
    }
}

struct ParallelTestTools {
    tracker: Tracker,
}

impl Tools for ParallelTestTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        ["read", "edit", "delete"]
            .into_iter()
            .map(|name| ToolSchema {
                name: name.into(),
                description: name.into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "tag": { "type": "string" },
                        "ms": { "type": "integer" }
                    }
                }),
            })
            .collect()
    }

    fn is_concurrent_safe(&self, call: &Call) -> bool {
        matches!(call.name.as_str(), "read" | "list" | "search")
    }

    fn call_async(
        &mut self, call: &Call,
    ) -> Option<Pin<Box<dyn Future<Output = ToolOutcome> + Send + 'static>>> {
        if !self.is_concurrent_safe(call) {
            return None;
        }
        let tag = call.args["tag"].as_str().unwrap_or("").to_string();
        let ms = call.args["ms"].as_u64().unwrap_or(80);
        let tracker = self.tracker.clone();
        Some(Box::pin(async move {
            tracker.enter(&tag, false);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            tracker.exit(&tag);
            ToolOutcome::ok(format!("result:{tag}"))
        }))
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        let tag = call.args["tag"].as_str().unwrap_or("").to_string();
        let ms = call.args["ms"].as_u64().unwrap_or(30);
        self.tracker.enter(&tag, true);
        std::thread::sleep(Duration::from_millis(ms));
        self.tracker.exit(&tag);
        ToolOutcome::ok(format!("mutated:{tag}"))
    }
}

#[tokio::test]
async fn four_concurrent_safe_tools_run_in_parallel_and_preserve_order() {
    let calls = sse_calls(&[
        ("c0", "read", r#"{"tag":"r0","ms":80}"#),
        ("c1", "read", r#"{"tag":"r1","ms":80}"#),
        ("c2", "read", r#"{"tag":"r2","ms":80}"#),
        ("c3", "read", r#"{"tag":"r3","ms":80}"#),
    ]);
    let (url, requests) = serve_anthropic(vec![calls, sse_text("all done")]);
    let tracker = Tracker::default();
    let tools = ParallelTestTools { tracker: tracker.clone() };

    let (events, host_res) = tokio::task::spawn_blocking(move || {
        let (lb, thread_id) = setup_vault_and_thread(&url);
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();

        cmd_tx
            .send(Command::Send {
                prompt: "read 4 notes".into(),
                model: None,
                effort: None,
                service_tier: None,
                permission_mode: None,
            })
            .unwrap();
        cmd_tx.send(Command::Settle).unwrap();

        let res = lb_chat::host(&lb, thread_id, "test-device", Box::new(tools), cmd_rx, move |ev| {
            sink.lock().unwrap().push(ev);
        });
        let collected = events.lock().unwrap().clone();
        (collected, res)
    })
    .await
    .unwrap();

    host_res.unwrap();

    let elapsed = tracker.batch_duration();
    let max_concurrency = tracker.max_in_flight.load(Ordering::SeqCst);
    eprintln!(
        "[parallel_tools] 4 x 80ms concurrent calls finished in {:?} (max_in_flight={max_concurrency}, serial baseline >= 320ms, speedup {:.2}x)",
        elapsed,
        320.0 / (elapsed.as_secs_f64() * 1000.0)
    );
    assert_eq!(max_concurrency, 4, "all 4 read calls should overlap in flight");
    assert!(
        elapsed < Duration::from_millis(180),
        "4 x 80ms concurrent calls took {elapsed:?}, expected < 180ms (vs 320ms+ serial)"
    );

    // Verify exact ordering in emitted Event::Line(Item::Result) events.
    let emitted_results: Vec<(String, String)> = events
        .iter()
        .filter_map(|ev| match ev {
            Event::Line(Line {
                body:
                    Body::Item {
                        item: Item::Result { call, detail: Detail::Text { text, .. }, .. },
                        ..
                    },
                ..
            }) => Some((call.clone(), text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        emitted_results,
        vec![
            ("c0".into(), "result:r0".into()),
            ("c1".into(), "result:r1".into()),
            ("c2".into(), "result:r2".into()),
            ("c3".into(), "result:r3".into()),
        ]
    );

    // Verify exact ordering in the wire tool_result message sent back to the model.
    let reqs: Vec<Value> = requests.try_iter().collect();
    assert_eq!(reqs.len(), 2);
    let wire_results: Vec<(&str, &str)> = reqs[1]["messages"][2]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            (
                block["tool_use_id"].as_str().unwrap(),
                block["content"][0]["text"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        wire_results,
        vec![
            ("c0", "result:r0"),
            ("c1", "result:r1"),
            ("c2", "result:r2"),
            ("c3", "result:r3"),
        ]
    );
}

#[tokio::test]
async fn mutating_calls_act_as_strict_barriers_between_parallel_batches() {
    // Staggered durations inside each parallel batch (60ms vs 15ms) prove that
    // result order matches original call order even when later calls finish first,
    // and mutating calls run strictly alone at their exact barrier position.
    let calls = sse_calls(&[
        ("c0", "read", r#"{"tag":"r0","ms":60}"#),
        ("c1", "read", r#"{"tag":"r1","ms":15}"#),
        ("c2", "edit", r#"{"tag":"e2","ms":25}"#),
        ("c3", "read", r#"{"tag":"r3","ms":60}"#),
        ("c4", "read", r#"{"tag":"r4","ms":15}"#),
        ("c5", "delete", r#"{"tag":"d5","ms":25}"#),
    ]);
    let (url, _requests) = serve_anthropic(vec![calls, sse_text("done")]);
    let tracker = Tracker::default();
    let tools = ParallelTestTools { tracker: tracker.clone() };

    let (events, host_res) = tokio::task::spawn_blocking(move || {
        let (lb, thread_id) = setup_vault_and_thread(&url);
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();

        cmd_tx
            .send(Command::Send {
                prompt: "mixed reads and writes".into(),
                model: None,
                effort: None,
                service_tier: None,
                permission_mode: None,
            })
            .unwrap();
        cmd_tx.send(Command::Settle).unwrap();

        let res = lb_chat::host(&lb, thread_id, "test-device", Box::new(tools), cmd_rx, move |ev| {
            sink.lock().unwrap().push(ev);
        });
        let collected = events.lock().unwrap().clone();
        (collected, res)
    })
    .await
    .unwrap();

    host_res.unwrap();

    // Reads overlapped, but mutating calls NEVER overlapped with anything else.
    assert_eq!(tracker.max_in_flight.load(Ordering::SeqCst), 2);
    assert_eq!(
        tracker.max_in_flight_during_mutation.load(Ordering::SeqCst),
        1,
        "mutating calls must execute strictly alone"
    );

    let trace = tracker.events.lock().unwrap().clone();
    let pos = |label: &str| {
        trace
            .iter()
            .position(|e| e == label)
            .unwrap_or_else(|| panic!("missing {label} in {trace:?}"))
    };
    // Batch 1 (r0, r1) finishes completely before edit e2 starts.
    assert!(pos("end:r0") < pos("start:e2"), "{trace:?}");
    assert!(pos("end:r1") < pos("start:e2"), "{trace:?}");
    // edit e2 finishes completely before Batch 2 (r3, r4) starts.
    assert!(pos("end:e2") < pos("start:r3"), "{trace:?}");
    assert!(pos("end:e2") < pos("start:r4"), "{trace:?}");
    // Batch 2 (r3, r4) finishes completely before delete d5 starts.
    assert!(pos("end:r3") < pos("start:d5"), "{trace:?}");
    assert!(pos("end:r4") < pos("start:d5"), "{trace:?}");

    // Emitted results preserve exact original call order even though r1 finished
    // before r0 and r4 finished before r3.
    let emitted_results: Vec<(String, String)> = events
        .iter()
        .filter_map(|ev| match ev {
            Event::Line(Line {
                body:
                    Body::Item {
                        item: Item::Result { call, detail: Detail::Text { text, .. }, .. },
                        ..
                    },
                ..
            }) => Some((call.clone(), text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        emitted_results,
        vec![
            ("c0".into(), "result:r0".into()),
            ("c1".into(), "result:r1".into()),
            ("c2".into(), "mutated:e2".into()),
            ("c3".into(), "result:r3".into()),
            ("c4".into(), "result:r4".into()),
            ("c5".into(), "mutated:d5".into()),
        ]
    );
}

#[tokio::test]
async fn stop_command_cancels_in_flight_parallel_batch() {
    let calls = sse_calls(&[
        ("c0", "read", r#"{"tag":"slow0","ms":5000}"#),
        ("c1", "read", r#"{"tag":"slow1","ms":5000}"#),
        ("c2", "read", r#"{"tag":"slow2","ms":5000}"#),
        ("c3", "read", r#"{"tag":"slow3","ms":5000}"#),
    ]);
    let (url, _requests) = serve_anthropic(vec![calls, sse_text("never")]);
    let tracker = Tracker::default();
    let tools = ParallelTestTools { tracker: tracker.clone() };
    let stop_sent_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let ended_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let stop_stamp = stop_sent_at.clone();
    let end_stamp = ended_at.clone();

    let (events, host_res) = tokio::task::spawn_blocking(move || {
        let (lb, thread_id) = setup_vault_and_thread(&url);
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let stop_tx = cmd_tx.clone();
        let stopped_once = Arc::new(AtomicUsize::new(0));

        cmd_tx
            .send(Command::Send {
                prompt: "slow reads".into(),
                model: None,
                effort: None,
                service_tier: None,
                permission_mode: None,
            })
            .unwrap();
        cmd_tx.send(Command::Settle).unwrap();

        let res = lb_chat::host(&lb, thread_id, "test-device", Box::new(tools), cmd_rx, move |ev| {
            let is_call = matches!(
                ev,
                Event::Line(Line { body: Body::Item { item: Item::Call { .. }, .. }, .. })
            );
            let is_stopped = matches!(
                ev,
                Event::Line(Line { body: Body::End { outcome: Outcome::Stopped, .. }, .. })
            );
            sink.lock().unwrap().push(ev);
            if is_stopped {
                *end_stamp.lock().unwrap() = Some(Instant::now());
            }
            if is_call && stopped_once.fetch_add(1, Ordering::SeqCst) == 3 {
                // All 4 Item::Call lines emitted; give the batch a moment to spawn, then stop.
                let tx = stop_tx.clone();
                let stamp = stop_stamp.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(30));
                    *stamp.lock().unwrap() = Some(Instant::now());
                    let _ = tx.send(Command::Stop);
                });
            }
        });
        let collected = events.lock().unwrap().clone();
        (collected, res)
    })
    .await
    .unwrap();

    host_res.unwrap();
    let cancel_latency = ended_at
        .lock()
        .unwrap()
        .expect("turn should emit End(Stopped)")
        .saturating_duration_since(stop_sent_at.lock().unwrap().expect("Stop was sent"));
    eprintln!("[parallel_tools] Stop cancelled 5s parallel batch in {cancel_latency:?}");
    assert!(
        cancel_latency < Duration::from_millis(250),
        "cancellation should abort 5s parallel batch immediately, took {cancel_latency:?}"
    );
    assert!(events.iter().any(|ev| matches!(
        ev,
        Event::Line(Line { body: Body::End { outcome: Outcome::Stopped, .. }, .. })
    )));
}

#[tokio::test]
async fn parallel_batch_treats_repeated_call_as_barrier_so_prior_progress_clears_repeat() {
    // Round 1: read B -> "result:b" (answer recorded, repeats == 0)
    // Round 2: read B -> "result:b" (same answer, repeats == 1)
    // Round 3: [read A (new progress), read B] -> A must settle Made before B is
    //          evaluated, resetting repeats so B runs normally instead of being
    //          refused; B's same answer then sets repeats == 1 again.
    // Round 4: read B alone -> refused as repeated.
    let round1 = sse_calls(&[("c1", "read", r#"{"tag":"b","ms":10}"#)]);
    let round2 = sse_calls(&[("c2", "read", r#"{"tag":"b","ms":10}"#)]);
    let round3 = sse_calls(&[
        ("c3a", "read", r#"{"tag":"a","ms":25}"#),
        ("c3b", "read", r#"{"tag":"b","ms":10}"#),
    ]);
    let round4 = sse_calls(&[("c4", "read", r#"{"tag":"b","ms":10}"#)]);
    let (url, _requests) = serve_anthropic(vec![
        round1,
        round2,
        round3,
        round4,
        sse_text("finished"),
    ]);
    let tracker = Tracker::default();
    let tools = ParallelTestTools { tracker: tracker.clone() };

    let (events, host_res) = tokio::task::spawn_blocking(move || {
        let (lb, thread_id) = setup_vault_and_thread(&url);
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();

        cmd_tx
            .send(Command::Send {
                prompt: "repeat barrier test".into(),
                model: None,
                effort: None,
                service_tier: None,
                permission_mode: None,
            })
            .unwrap();
        cmd_tx.send(Command::Settle).unwrap();

        let res = lb_chat::host(&lb, thread_id, "test-device", Box::new(tools), cmd_rx, move |ev| {
            sink.lock().unwrap().push(ev);
        });
        let collected = events.lock().unwrap().clone();
        (collected, res)
    })
    .await
    .unwrap();

    host_res.unwrap();

    let emitted_results: Vec<(String, bool, String)> = events
        .iter()
        .filter_map(|ev| match ev {
            Event::Line(Line {
                body:
                    Body::Item {
                        item: Item::Result { call, ok, detail: Detail::Text { text, .. } },
                        ..
                    },
                ..
            }) => Some((call.clone(), *ok, text.clone())),
            _ => None,
        })
        .collect();

    assert_eq!(emitted_results[0], ("c1".into(), true, "result:b".into()));
    assert_eq!(emitted_results[1], ("c2".into(), true, "result:b".into()));
    assert_eq!(emitted_results[2], ("c3a".into(), true, "result:a".into()));
    assert_eq!(
        emitted_results[3],
        ("c3b".into(), true, "result:b".into()),
        "prior progress from c3a must clear repeat counter before c3b is evaluated"
    );
    assert_eq!(emitted_results[4].0, "c4");
    assert!(!emitted_results[4].1, "uninterrupted repeat must still be refused");
    assert!(emitted_results[4].2.contains("made this call twice already"));
}
