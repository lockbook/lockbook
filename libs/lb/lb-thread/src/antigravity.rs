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

    #[tokio::test]
    async fn lockbook_mcp_auto_allows_enforces_read_only_and_preserves_request_access_args() {
        let (mut r, mut rx) = test_running("/w");
        r.set_mcp_attached_for_test(true);
        r.set_read_only_for_test(true);

        // Read tool auto-allows without surfacing a user approval card.
        r.read(
            &json!({
                "jsonrpc": "2.0", "id": 10, "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {
                        "toolCallId": "m1", "name": "mcp_lockbook_read",
                        "rawInput": {"path": "/todo.md"}
                    },
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        // Write tool auto-denies in read-only mode.
        r.read(
            &json!({
                "jsonrpc": "2.0", "id": 11, "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {
                        "toolCallId": "m2", "name": "mcp_lockbook_create",
                        "rawInput": {"path": "/nope.md", "content": "x"}
                    },
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        let reply1: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        let reply2: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(reply1["result"]["outcome"]["optionId"], "allow_once");
        assert_eq!(reply2["result"]["outcome"]["optionId"], "reject_once");
        assert!(r.drain_ready().is_empty());

        // request_access strips mcp_lockbook_ prefix and preserves args for the Grant card.
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "m3", "name": "mcp_lockbook_request_access",
                    "status": "in_progress",
                    "rawInput": {"path": "/notes", "reason": "check plan", "write": false}
                }}
            })
            .to_string(),
        );
        let frames = r.drain_ready();
        assert!(frames.iter().any(|f| matches!(
            f,
            Frame::Items(items) if matches!(
                &items[0].1,
                Item::Call { call, name, args, .. }
                if call == "m3" && name == "request_access" && args["path"] == "/notes"
            )
        )));
    }

    #[tokio::test]
    async fn send_now_cancels_active_turn_and_starts_first_queued_message() {
        let (mut r, mut rx) = test_running("/w");
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());

        r.say(first, "one", &[]).unwrap();
        let first_req: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        let rpc_id = first_req["id"].as_u64().unwrap();
        r.drain_ready();

        r.say(second, "two", &[]).unwrap();
        assert!(rx.try_recv().is_err(), "follow-up is held while first turn runs");

        assert!(r.send_now());
        let cancel: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(cancel["method"], "session/cancel");

        r.read(
            &json!({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "cancelled"}})
                .to_string(),
        );
        let next_req: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(next_req["method"], "session/prompt");
        assert_eq!(next_req["params"]["prompt"][0]["text"], "two");
        let frames = r.drain_ready();
        assert!(matches!(frames[0], Frame::Result(Turned { aborted: true, .. })));
        assert!(matches!(
            frames[1],
            Frame::Message { message, state: Lifecycle::Started } if message == second
        ));
    }

    #[tokio::test]
    async fn spoofed_or_unattached_mcp_lockbook_tools_require_approval_and_is_error_fails() {
        // Attached Lockbook MCP still requires approval for unknown mcp_lockbook_* names.
        let (mut attached, mut rx) = test_running("/w");
        attached.set_mcp_attached_for_test(true);
        attached.read(
            &json!({
                "jsonrpc": "2.0", "id": 20, "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "spoof", "name": "mcp_lockbook_admin_exec", "rawInput": {"cmd": "id"}},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        assert!(rx.try_recv().is_err(), "spoofed tool must not auto-approve");
        assert!(matches!(attached.drain_ready().as_slice(), [Frame::Approval(_)]));

        // When Lockbook MCP is not attached, even `mcp_lockbook_read` must not auto-approve.
        let (mut unattached, mut rx) = test_running("/w");
        unattached.read(
            &json!({
                "jsonrpc": "2.0", "id": 21, "method": "session/request_permission",
                "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "real", "name": "mcp_lockbook_read", "rawInput": {"path": "/a.md"}},
                    "options": [
                        {"optionId": "allow_once", "kind": "allow_once"},
                        {"optionId": "reject_once", "kind": "reject_once"}
                    ]
                }
            })
            .to_string(),
        );
        assert!(rx.try_recv().is_err(), "unattached tool must not auto-approve");
        assert!(matches!(unattached.drain_ready().as_slice(), [Frame::Approval(_)]));

        // rawOutput.isError == true marks the tool result as failed.
        attached.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "m_err", "name": "mcp_lockbook_request_access",
                    "status": "in_progress",
                    "rawInput": {"path": "/missing", "reason": "check"}
                }}
            })
            .to_string(),
        );
        attached.drain_ready();
        attached.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "m_err", "status": "completed",
                    "rawOutput": {"isError": true, "output": "/missing does not exist"}
                }}
            })
            .to_string(),
        );
        let frames = attached.drain_ready();
        assert!(
            frames.iter().any(|f| matches!(
                f,
                Frame::Items(items) if matches!(&items[0].1, Item::Result { call, ok: false, .. } if call == "m_err")
            )),
            "rawOutput.isError=true must set ok=false: {frames:?}"
        );
    }
}
