//! Run via xpc.sh. Only the signed client has the sandbox and only the CLI sees the fixtures.

use crate::{Command, Event, Harness, Options, Serve, available, host, read};
use lb_rs::model::thread::{Body, Detail, Item, Outcome};
use serde_json::json;
use std::time::Duration;
use test_utils::{Lb, random_name, test_config, test_core_with};
use tokio::sync::mpsc::unbounded_channel;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires xpc.sh"]
async fn rejected() {
    // Exercise XPC directly even for an unsandboxed impostor.
    assert!(super::available().await.is_err());
}

#[tokio::test]
#[ignore = "requires xpc.sh"]
async fn paired() {
    assert!(crate::sandboxed());
    let mut opts = Options::new(std::env::var_os("LB_XPC_PROJECT").unwrap().into());
    assert!(std::fs::read(opts.dir.join("private.txt")).is_err());
    assert!(matches!(super::connect(super::VERSION + 1).await,
        Err(crate::Error::Thread(msg)) if msg.contains("Incompatible")));
    assert_eq!(available().await.unwrap(), Harness::ALL);
    assert_eq!(crate::codex_models(&opts.codex).await.unwrap()[0].id, "gpt-fake-1");
    assert_eq!(crate::antigravity_models(&opts.antigravity).await.unwrap()[0].id, "gemini-fake-1");

    let mut config = test_config();
    let vault = std::env::temp_dir().join(random_name());
    config.writeable_path = vault.to_str().unwrap().into();
    let lb = test_core_with(config).await;
    lb.create_account(&random_name(), "http://localhost", false)
        .await
        .unwrap();
    opts.serve = Some(Serve::new(|msg| {
        let id = msg.get("id")?;
        let result = match msg["method"].as_str()? {
            "initialize" => json!({"protocolVersion":"2025-06-18", "instructions": "Read notes."}),
            "tools/list" => json!({"tools": [{
                "name": "read", "description": "Read a note", "inputSchema": {"type":"object"}
            }]}),
            "tools/call" if msg["params"]["arguments"]["path"] == "/todo.md" => {
                json!({"content": [{"type": "text", "text": "client reply"}]})
            }
            _ => return None,
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }));

    for harness in Harness::ALL {
        opts.harness = harness;
        let id = lb
            .create_at_path(&format!("{}.thread", harness.id()))
            .await
            .unwrap()
            .id;
        turn(&lb, id, &opts, "lockbook:read:/todo.md", "lockbook said: client reply").await;
        let buffer = read(&lb, id).await.unwrap();
        assert!(buffer.lines().any(|line| matches!(&line.body,
            Body::Start { checkout: Some(git), .. } if git.branch == "xpc")));
        match harness {
            Harness::ClaudeCode => {
                turn(&lb, id, &opts, "again", "heard 1 earlier: again").await;
                turn(&lb, id, &opts, "replace", "heard 1 earlier: replace").await;
                turn(&lb, id, &opts, "bg:300", "noticed: ls in the background").await;
                let buffer = read(&lb, id).await.unwrap();
                assert!(buffer.lines().any(|line| matches!(&line.body,
                    Body::Item { item: Item::Result { detail: Detail::Command { output, .. }, .. }, .. }
                    if output.contains("[exited with code 0]"))));
            }
            Harness::Codex => {
                turn(&lb, id, &opts, "approve", "decline: heard 1 earlier: approve").await;
                turn(&lb, id, &opts, "approve restart", "").await;
                turn(&lb, id, &opts, "reconnected", "heard 3 earlier: reconnected").await;
                turn(&lb, id, &opts, "replace", "heard 1 earlier: replace").await;
                turn(&lb, id, &opts, "settings", "priority high").await;
                turn(&lb, id, &opts, "shot", "shot").await;
                assert!(read(&lb, id).await.unwrap().lines().any(|line| matches!(
                    line.body,
                    Body::Item { item: Item::Picture { .. }, .. }
                )));
            }
            Harness::Antigravity => {
                turn(&lb, id, &opts, "mcp-direct:create:/blocked.md", "read only").await;
                turn(&lb, id, &opts, "sleep:30000", "").await;
            }
        }
    }
    std::fs::remove_dir_all(vault).unwrap();
}

async fn turn(lb: &Lb, id: Uuid, opts: &Options, prompt: &str, expected: &str) {
    eprintln!("{:?} {prompt}", opts.harness);
    let (tx, rx) = unbounded_channel();
    if prompt == "replace" {
        let second = read(lb, id).await.unwrap().turns()[1].id;
        tx.send(Command::Rewind(second)).unwrap();
    }
    tx.send(Command::Send {
        prompt: prompt.into(),
        model: None,
        effort: (prompt == "settings").then(|| "high".into()),
        service_tier: (prompt == "settings").then(|| "priority".into()),
        permission_mode: prompt.starts_with("mcp-direct").then(|| "read-only".into()),
    })
    .unwrap();
    tx.send(Command::Settle).unwrap();
    let mut answer = String::new();
    let mut pending = false;
    let events = |event| match event {
        Event::Approvals(asks) if !asks.is_empty() => {
            pending = true;
            if prompt == "approve restart" {
                println!("RESTART CLI");
            } else {
                tx.send(Command::Approve { approval: asks[0].id.clone(), allow: false })
                    .unwrap();
            }
        }
        Event::Approvals(_) => pending = false,
        Event::Line(line) => match line.body {
            Body::Item { item: Item::Call { .. }, .. } if prompt.starts_with("sleep") => {
                tx.send(Command::Stop).unwrap();
            }
            Body::Item { item: Item::Said { text, .. }, .. } => answer = text,
            Body::End { detail: Some(why), .. } => eprintln!("{why}"),
            _ => {}
        },
        _ => {}
    };
    tokio::time::timeout(Duration::from_secs(45), host(lb, id, opts, rx, events))
        .await
        .expect(prompt)
        .unwrap();
    assert!(!pending, "approval left pending after {prompt}");
    let outcome = match prompt {
        "approve restart" => Outcome::Failed,
        "sleep:30000" => Outcome::Stopped,
        _ => Outcome::Done,
    };
    let buffer = read(lb, id).await.unwrap();
    assert_eq!(buffer.turns().last().unwrap().end.unwrap().1, outcome, "{prompt}");
    assert!(answer.contains(expected), "{prompt}: {answer}");
}
