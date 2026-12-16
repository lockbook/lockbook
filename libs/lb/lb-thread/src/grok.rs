//! Grok Build's CLI as a persistent ACP (`grok agent --no-leader stdio`) child process.
//!
//! Protocol handling lives in [`crate::acp`]; this module configures the `grok agent` CLI flags,
//! binary discovery, and Grok Build dialect settings.
//!
//! Checked against `grok 1.0.106`.

use crate::Error;
use crate::acp::{self, Dialect, acp_thought_level};
use crate::harness::{Spawn, on_this_device};
use std::path::PathBuf;
use tokio::process::Command;

pub(crate) const HARNESS: &str = "grok_build";

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<acp::Running, Error> {
    let program = spawn
        .opts
        .program_for(crate::Harness::GrokBuild)
        .to_path_buf();
    let mut command = Command::new(&program);
    command
        .current_dir(spawn.dir)
        .args(["agent", "--no-leader"]);
    if let Some(model) = spawn.model {
        command.args(["--model", model]);
    }
    if let Some(effort) = spawn.effort {
        command.args(["--reasoning-effort", acp_thought_level(effort)]);
    }
    if spawn.permission_mode == Some("bypassPermissions") {
        command.arg("--always-approve");
    }
    command.arg("stdio");
    acp::spawn(command, &program, spawn, Dialect::grok()).await
}

/// The Grok Build CLI on this device.
pub(crate) fn find() -> PathBuf {
    on_this_device("grok", &[".local/bin/grok", ".grok/bin/grok"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Frame, Turned};
    use lb_rs::model::thread::{Detail, Item};
    use serde_json::{Value, json};
    use uuid::Uuid;

    fn test_running(cwd: &str) -> (acp::Running, tokio::sync::mpsc::UnboundedReceiver<String>) {
        acp::Running::test_instance(cwd, "grok-4.7", Dialect::grok())
    }

    #[tokio::test]
    async fn reads_grok_command_diff_and_failed_exit() {
        let (mut r, mut rx) = test_running("/w");
        r.say(Uuid::new_v4(), "go", &[]).unwrap();
        let sent: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        let rpc_id = sent["id"].as_u64().unwrap();
        r.drain_ready();

        // Command with non-zero exit code
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "c1", "title": "run_terminal_command",
                    "rawInput": {"command": "cargo test"},
                    "_meta": {"x.ai/tool": {"name": "run_terminal_command", "kind": "execute"}}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c1", "status": "completed",
                    "content": [{"type": "content", "content": {"type": "text", "text": "test failed\n"}}],
                    "rawOutput": {"type": "Bash", "output": [116], "exit_code": 1, "output_for_prompt": "exit: 1\ntest failed\n"}
                }}
            })
            .to_string(),
        );
        // Structured diff
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "c2", "title": "write",
                    "rawInput": {"file_path": "/w/a.txt"},
                    "_meta": {"x.ai/tool": {"name": "write", "kind": "write"}}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c2", "status": "completed",
                    "content": [{"type": "diff", "path": "/w/a.txt", "oldText": "one\n", "newText": "one\ntwo\n"}]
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
                Item::Result { call, ok: false, detail: Detail::Command { command, output, .. } }
                if call == "c1" && command == "cargo test" && output == "test failed"
            )
        )));
        assert!(frames.iter().any(|f| matches!(
            f,
            Frame::Items(items) if matches!(
                &items[0].1,
                Item::Result { call, ok: true, detail: Detail::Diff { path, added: 1, removed: 0, .. } }
                if call == "c2" && path == "a.txt"
            )
        )));
        assert!(matches!(
            frames.last(),
            Some(Frame::Result(Turned { is_error: false, aborted: false, .. }))
        ));
    }

    #[tokio::test]
    async fn attributes_nested_subagent_work_and_keeps_it_out_of_stream() {
        let (mut r, mut rx) = test_running("/w");
        r.say(Uuid::new_v4(), "delegate", &[]).unwrap();
        let sent: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        let rpc_id = sent["id"].as_u64().unwrap();
        r.drain_ready();

        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "sub1", "title": "spawn_subagent",
                    "rawInput": {"description": "List files", "prompt": "Run ls."},
                    "_meta": {"x.ai/tool": {"name": "spawn_subagent", "kind": "subagent"}}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "subagent words"}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "sub1", "status": "completed",
                    "rawOutput": {"type": "SubagentCompleted", "output": "found 3 files"}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": "sess-1", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "main answer"}
                }}
            })
            .to_string(),
        );
        r.read(
            &json!({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})
                .to_string(),
        );

        let frames = r.drain_ready();
        // Subagent text was never streamed as main writing
        assert!(!frames.iter().any(|f| matches!(
            f,
            Frame::Stream(crate::harness::Stream::More(t)) if t.contains("subagent")
        )));
        let items: Vec<(Option<String>, Item)> = frames
            .into_iter()
            .filter_map(|f| match f {
                Frame::Items(list) => Some(list),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[0], (None, Item::Subagent { agent, .. }) if agent == "sub1"));
        assert!(
            matches!(&items[1], (Some(a), Item::Said { text, .. }) if a == "sub1" && text == "subagent words")
        );
        assert!(
            matches!(&items[2], (None, Item::Result { call, ok: true, detail: Detail::Text { text, .. } }) if call == "sub1" && text == "found 3 files")
        );
        assert!(matches!(&items[3], (None, Item::Said { text, .. }) if text == "main answer"));
    }
}
