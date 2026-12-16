#!/usr/bin/env python3
"""A persistent ACP stand-in for Grok Build (`grok agent --no-leader ... stdio`), for tests.

Speaks ACP JSON-RPC 2.0 over stdin/stdout and keeps sessions on disk beside other fake harness
sessions:
- `initialize`, `session/new`, `session/resume`, `session/set_config_option`,
  `session/set_model`, `session/set_mode`, `session/prompt`, `session/cancel`.
- `sleep:<ms>` sleeps during `run_terminal_command` and honours `session/cancel`, leaving
  `<session>.interrupted` beside the session file.
- `delegate` emits a `spawn_subagent` call with nested thought/call/result/text so tests verify
  subagent attribution and stream isolation.
- `bg:<ms>` leaves a background `run_terminal_command` `in_progress` across `end_turn`, completes
  it after `<ms>` ms while idle, and streams a reactive followup reply ending with
  `_x.ai/session/prompt_complete`.
- `approve` sends a `session/request_permission` request and waits for the host's decision.
- `fail` returns a JSON-RPC error for `session/prompt`.
"""

import json
import os
import re
import sys
import tempfile
import threading
import time
import uuid


def flag(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


out_lock = threading.Lock()


def emit(frame):
    with out_lock:
        print(json.dumps(frame), flush=True)


assert "agent" in sys.argv and "stdio" in sys.argv, sys.argv

sessions_dir = os.path.join(tempfile.gettempdir(), "fake-grok-sessions")
os.makedirs(sessions_dir, exist_ok=True)

state = {
    "session": None,
    "model": flag("--model") or "grok-fake-1",
    "effort": flag("--reasoning-effort") or "high",
    "mode": "default",
    "turns": 0,
    "cancel": threading.Event(),
    "perm_lock": threading.Lock(),
    "perm_waiters": {},
    "req_seq": 0,
}


def session_path(sid):
    return os.path.join(sessions_dir, sid)


def save_turns():
    if state["session"]:
        with open(session_path(state["session"]), "w") as f:
            f.write(str(state["turns"]))


def update(payload):
    emit({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": state["session"], "update": payload},
    })


def request_permission(call_id, command):
    state["req_seq"] += 1
    req_id = f"gperm-{state['req_seq']}"
    ev = threading.Event()
    box = {}
    with state["perm_lock"]:
        state["perm_waiters"][req_id] = (ev, box)
    emit({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "session/request_permission",
        "params": {
            "sessionId": state["session"],
            "toolCall": {
                "toolCallId": call_id,
                "title": "run_terminal_command",
                "rawInput": {"command": command},
                "_meta": {"x.ai/tool": {"name": "run_terminal_command", "kind": "execute"}},
            },
            "options": [
                {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                {"optionId": "deny_once", "name": "Deny", "kind": "reject_once"},
            ],
        },
    })
    while not ev.wait(0.05):
        if state["cancel"].is_set():
            return "cancelled"
    return box.get("optionId", "deny_once")


def sleep_cancellable(ms):
    deadline = time.time() + ms / 1000.0
    while time.time() < deadline:
        if state["cancel"].is_set():
            return True
        time.sleep(0.02)
    return state["cancel"].is_set()


def run_ls(call_id, prompt):
    update({
        "sessionUpdate": "agent_thought_chunk",
        "content": {"type": "text", "text": "hm"},
    })
    update({
        "sessionUpdate": "tool_call",
        "toolCallId": call_id,
        "title": "run_terminal_command",
        "status": "in_progress",
        "rawInput": {"command": "ls", "description": "List the folder"},
        "_meta": {"x.ai/tool": {"name": "run_terminal_command", "kind": "execute"}},
    })
    waits = re.search(r"sleep:(\d+)", prompt)
    if waits and sleep_cancellable(int(waits.group(1))):
        open(session_path(state["session"]) + ".interrupted", "w").close()
        return False
    update({
        "sessionUpdate": "tool_call_update",
        "toolCallId": call_id,
        "status": "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": "notes.txt\n"}}],
        "rawOutput": {
            "type": "Bash",
            "output": [110],
            "exit_code": 0,
            "command": "ls",
            "output_for_prompt": "exit: 0\nnotes.txt\n",
        },
    })
    return True


def run_prompt(rpc_id, params):
    state["cancel"].clear()
    blocks = params.get("prompt") or []
    prompt = "\n".join(
        b.get("text", "") for b in blocks if isinstance(b, dict) and b.get("type") == "text"
    )
    earlier = state["turns"]
    state["turns"] += 1
    save_turns()

    words = prompt.split()
    if "fail" in words:
        emit({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {"code": -32000, "message": "it went wrong"},
        })
        return

    if "approve" in words:
        choice = request_permission("call-perm", "echo approved")
        if state["cancel"].is_set() or choice == "cancelled":
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "cancelled"}})
            return
        reply = "approved: ok" if choice == "allow_once" else "denied: skipped"
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": reply},
        })
        emit({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})
        return

    bg = re.search(r"bg:(\d+)", prompt)
    if bg:
        ms = int(bg.group(1))
        bg_id = f"bg-{state['turns']}"
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": bg_id,
            "title": "run_terminal_command",
            "status": "in_progress",
            "rawInput": {"command": f"sleep {ms}ms && echo bg_done", "is_background": True},
            "_meta": {"x.ai/tool": {"name": "run_terminal_command", "kind": "execute"}},
        })
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": f"started background ({earlier})"},
        })
        emit({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})

        def finish_bg():
            time.sleep(ms / 1000.0)
            update({
                "sessionUpdate": "tool_call_update",
                "toolCallId": bg_id,
                "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "bg_done\n"}}],
                "rawOutput": {"type": "Bash", "output": [98], "exit_code": 0},
            })
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "background finished: bg_done"},
            })
            emit({
                "jsonrpc": "2.0",
                "method": "_x.ai/session/prompt_complete",
                "params": {"sessionId": state["session"], "stopReason": "end_turn"},
            })

        threading.Thread(target=finish_bg, daemon=True).start()
        return

    if "delegate" in words:
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": "call-s",
            "title": "spawn_subagent",
            "status": "in_progress",
            "rawInput": {"description": "List the folder", "prompt": "Run ls."},
            "_meta": {"x.ai/tool": {"name": "spawn_subagent", "kind": "subagent"}},
        })
        if not run_ls("call-0", prompt):
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "cancelled"}})
            return
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "notes.txt"},
        })
        update({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call-s",
            "status": "completed",
            "rawOutput": {"type": "SubagentCompleted", "output": "notes.txt", "turns": 1},
        })
    else:
        if not run_ls("call-0", prompt):
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "cancelled"}})
            return

    told = " with a record" if "<thread-history>" in prompt else ""
    last_line = prompt.strip().splitlines()[-1] if prompt.strip() else ""
    answer = f"heard {earlier} earlier{told}: {last_line}"
    update({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": answer},
    })
    emit({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})


def session_payload(sid):
    return {
        "sessionId": sid,
        "models": {"currentModelId": state["model"]},
        "configOptions": [
            {
                "id": "model",
                "category": "model",
                "currentValue": state["model"],
                "options": [{"value": state["model"], "name": state["model"]}],
            },
            {
                "id": "reasoning_effort",
                "category": "thought_level",
                "currentValue": state["effort"],
                "options": [
                    {"value": v, "name": v} for v in ("low", "medium", "high", "xhigh")
                ],
            },
        ],
    }


def main():
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            msg = json.loads(raw)
        except Exception:
            continue

        method = msg.get("method")
        rpc_id = msg.get("id")
        params = msg.get("params") or {}

        if method is None and rpc_id is not None:
            with state["perm_lock"]:
                waiter = state["perm_waiters"].pop(rpc_id, None)
            if waiter:
                ev, box = waiter
                outcome = (msg.get("result") or {}).get("outcome") or {}
                box["optionId"] = outcome.get("optionId", "cancelled")
                ev.set()
            continue

        if method == "initialize":
            emit({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": True,
                        "promptCapabilities": {"image": True},
                        "sessionCapabilities": {"resume": {}},
                    },
                },
            })
        elif method == "session/new":
            sid = str(uuid.uuid4())
            state["session"] = sid
            state["turns"] = 0
            save_turns()
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": session_payload(sid)})
        elif method == "session/resume":
            sid = params.get("sessionId") or ""
            kept = session_path(sid)
            if not sid or not os.path.exists(kept):
                emit({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": {
                        "code": -32603,
                        "message": f"No saved copy of session {sid} was found remotely.",
                    },
                })
                continue
            state["session"] = sid
            with open(kept) as f:
                state["turns"] = int(f.read().strip() or "0")
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": session_payload(sid)})
        elif method == "session/set_config_option":
            cid = params.get("configId")
            val = params.get("value")
            if cid == "model" and val:
                state["model"] = val
            elif cid in ("reasoning_effort", "thought_level") and val:
                state["effort"] = val
            emit({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": session_payload(state["session"]),
            })
        elif method == "session/set_model":
            if params.get("modelId"):
                state["model"] = params["modelId"]
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": {}})
        elif method == "session/set_mode":
            if params.get("modeId"):
                state["mode"] = params["modeId"]
            emit({"jsonrpc": "2.0", "id": rpc_id, "result": {}})
        elif method == "session/prompt":
            threading.Thread(target=run_prompt, args=(rpc_id, params), daemon=True).start()
        elif method == "session/cancel":
            state["cancel"].set()
        elif rpc_id is not None:
            emit({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "error": {"code": -32601, "message": f"method not found: {method}"},
            })


if __name__ == "__main__":
    main()
