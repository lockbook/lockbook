//! Antigravity's CLI as a persistent ACP (`agy acp --stdio`) child process.
//!
//! Protocol handling lives in [`crate::acp`]; this module configures the `agy` CLI flags, binary
//! discovery, and Antigravity-specific dialect settings.
//!
//! Checked against `antigravity 1.5.14`.

use crate::Error;
use crate::acp::{self, Dialect};
use crate::harness::{Spawn, on_this_device};
use std::path::PathBuf;
use tokio::process::Command;

pub(crate) const HARNESS: &str = "antigravity";

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<acp::Running, Error> {
    let program = spawn
        .opts
        .program_for(crate::Harness::Antigravity)
        .to_path_buf();
    let mut command = Command::new(&program);
    command.current_dir(spawn.dir).args(["acp", "--stdio"]);
    if spawn.permission_mode == Some("bypassPermissions") {
        command.arg("--dangerously-skip-permissions");
    }
    acp::spawn(command, &program, spawn, Dialect::antigravity()).await
}

/// The Antigravity CLI on this device.
pub(crate) fn find() -> PathBuf {
    on_this_device("agy", &[".local/bin/agy", ".antigravity/bin/agy"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Frame, Lifecycle, TaskBegan, TaskEnded, Turned};
    use lb_rs::model::thread::{Detail, Item, TaskKind, TaskStatus};
    use serde_json::{Value, json};
    use uuid::Uuid;

    fn test_running(cwd: &str) -> (acp::Running, tokio::sync::mpsc::UnboundedReceiver<String>) {
        acp::Running::test_instance(cwd, "gemini-4-neon", Dialect::antigravity())
    }

    #[tokio::test]
    async fn streams_answer_and_structured_diff_and_command() {
        let (mut r, mut rx) = test_running("/w");
        let turn = Uuid::new_v4();
        r.say(turn, "fix it", &[]).unwrap();
        let sent: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(sent["method"], "session/prompt");
        let rpc_id = sent["id"].as_u64().unwrap();

        let frames = r.drain_ready();
        assert_eq!(
            frames,
            vec![
                Frame::Message { message: turn, state: Lifecycle::Started },
                Frame::Init { session: "sess-1".into(), cwd: "/w".into() },
            ]
        );

        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "c1", "name": "edit_file", "status": "in_progress", "kind": "edit",
                    "rawInput": {"Path": "/w/a.txt"}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c1", "name": "edit_file", "status": "completed", "kind": "edit",
                    "rawInput": {"Path": "/w/a.txt"},
                    "content": [{"type": "diff", "path": "/w/a.txt", "oldText": "old\n", "newText": "new\n"}]
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "all "}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "done"}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})
                .to_string(),
        );

        let frames = r.drain_ready();
        assert!(frames.iter().any(|f| matches!(
            f,
            Frame::Items(items) if matches!(
                &items[0].1,
                Item::Result { call, ok: true, detail: Detail::Diff { path, added: 1, removed: 1, .. } }
                if call == "c1" && path == "a.txt"
            )
        )));
        assert!(frames.iter().any(|f| matches!(
            f,
            Frame::Items(items) if matches!(
                &items[0].1,
                Item::Said { text, model } if text == "all done" && model == "gemini-4-neon"
            )
        )));
        assert!(matches!(
            frames.last(),
            Some(Frame::Result(Turned { is_error: false, aborted: false, .. }))
        ));
    }

    #[tokio::test]
    async fn background_task_promotes_on_end_turn_and_wakes_reactively() {
        let (mut r, mut rx) = test_running("/w");
        let turn = Uuid::new_v4();
        r.say(turn, "run bg", &[]).unwrap();
        let sent: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        let rpc_id = sent["id"].as_u64().unwrap();
        r.drain_ready();

        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "bg1", "name": "run_command", "status": "in_progress", "kind": "execute",
                    "rawInput": {"CommandLine": "sleep 6 && echo hi"}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Started."}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})
                .to_string(),
        );

        let frames = r.drain_ready();
        assert!(frames.iter().any(|f| matches!(
            f,
            Frame::TaskBegan(TaskBegan { task, runs: TaskKind::Command, background: true, .. })
            if task == "bg1"
        )));

        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "bg1", "name": "run_command", "status": "completed", "kind": "execute",
                    "rawInput": {"CommandLine": "sleep 6 && echo hi"},
                    "rawOutput": {"output": "Command exited with code 0.\n\nCommand output:\nhi\r\n", "exit_code": 0}
                }}
            })
            .to_string(),
        );
        let idle_done = r.drain_ready();
        assert!(idle_done.iter().any(|f| matches!(
            f,
            Frame::TaskEnded(TaskEnded { task, status: TaskStatus::Done, .. }) if task == "bg1"
        )));

        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Finished with hi."}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "usage_update", "used": 100, "size": 1000
                }}
            })
            .to_string(),
        );

        let wakeup = r.drain_ready();
        assert!(matches!(wakeup.first(), Some(Frame::Init { session, .. }) if session == "sess-1"));
        assert!(wakeup.iter().any(|f| matches!(
            f,
            Frame::Items(items) if matches!(&items[0].1, Item::Said { text, .. } if text == "Finished with hi.")
        )));
        assert!(matches!(
            wakeup.last(),
            Some(Frame::Result(Turned { is_error: false, aborted: false, .. }))
        ));
    }

    #[tokio::test]
    async fn permission_request_and_approval_roundtrip() {
        let (mut r, mut rx) = test_running("/w");
        r.read(
            &json!({
                "jsonrpc": "2.0", "id": "42", "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {
                        "toolCallId": "c9", "name": "run_command", "title": "echo ok",
                        "rawInput": {"CommandLine": "echo ok"}
                    },
                    "options": [
                        {"optionId": "allow_btn", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "deny_btn", "name": "Deny", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );

        let frames = r.drain_ready();
        let Some(Frame::Approval(approval)) = frames.first() else {
            panic!("expected approval frame");
        };
        assert_eq!(approval.id, "agy-42");
        assert_eq!(approval.call, "c9");
        assert_eq!(approval.asks, "run `echo ok`");

        assert!(r.approve("agy-42", true));
        let reply: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(reply["id"], "42");
        assert_eq!(reply["result"]["outcome"]["optionId"], "allow_btn");
    }
}
