#!/usr/bin/env python3
"""A stand-in for Antigravity's ACP CLI (`agy acp --stdio`), for tests: speaks JSON-RPC 2.0
over stdio the way `antigravity 1.5.14` does, and keeps its conversations on this device.

Prompt triggers:
- `sleep:<ms>`: waits that long on the running command, listening for `session/cancel`.
- `bg:<ms>`: starts a command that stays `in_progress` past `end_turn`, then completes after
  `<ms>` and emits a reactive idle wakeup answer + `usage_update`.
- `approve`: sends `session/request_permission` and waits for the host's decision.
- `fail`: fails the prompt with a JSON-RPC error `"it went wrong"`.
"""

import json
import os
import re
import select
import sys
import tempfile
import threading
import time
import uuid

kept_in = os.path.join(tempfile.gettempdir(), "fake-agy-conversations")
os.makedirs(kept_in, exist_ok=True)

write_lock = threading.Lock()


def send(obj):
    with write_lock:
        print(json.dumps(obj), flush=True)


def notify(session_id, update):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": session_id, "update": update},
    })


session_id = None
model = ""
earlier = 0
perm_seq = 0
pending_perms = {}
perm_event = threading.Event()
cancel_event = threading.Event()
prompt_queue = []
prompt_cond = threading.Condition()
eof = False


def save_turns():
    if session_id:
        with open(os.path.join(kept_in, session_id), "w") as f:
            f.write(str(earlier))


def complete_bg_later(sid, call_id, delay_ms):
    time.sleep(delay_ms / 1000.0)
    notify(sid, {
        "sessionUpdate": "tool_call_update",
        "toolCallId": call_id,
        "name": "run_command",
        "status": "completed",
        "kind": "execute",
        "title": "bg-job",
        "rawInput": {"CommandLine": "bg-job"},
        "rawOutput": {
            "output": "Command exited with code 0.\n\nCommand output:\nbg_ok\r\n",
            "exit_code": 0,
        },
    })
    time.sleep(0.05)
    notify(sid, {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "background finished: bg_ok"},
    })
    notify(sid, {
        "sessionUpdate": "usage_update",
        "used": 100,
        "size": 1000,
    })


def run_prompt(rpc_id, params):
    global earlier, perm_seq
    cancel_event.clear()
    sid = params.get("sessionId") or session_id
    parts = params.get("prompt") or []
    prompt = "\n".join(p.get("text", "") for p in parts if p.get("type") == "text")
    first = earlier * 10
    call_id = str(first + 2)
    earlier += 1
    save_turns()

    if "fail" in prompt.split():
        send({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {"code": -32000, "message": "it went wrong"},
        })
        return

    bg = re.search(r"bg:(\d+)", prompt)
    if bg:
        notify(sid, {
            "sessionUpdate": "tool_call",
            "toolCallId": call_id,
            "name": "run_command",
            "status": "in_progress",
            "kind": "execute",
            "title": "bg-job",
            "rawInput": {"CommandLine": "bg-job"},
        })
        notify(sid, {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "started bg"},
        })
        notify(sid, {"sessionUpdate": "usage_update", "used": 50, "size": 1000})
        send({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})
        t = threading.Thread(
            target=complete_bg_later, args=(sid, call_id, int(bg.group(1))), daemon=True
        )
        t.start()
        return

    notify(sid, {
        "sessionUpdate": "tool_call",
        "toolCallId": call_id,
        "name": "run_command",
        "status": "in_progress",
        "kind": "execute",
        "title": "ls",
        "rawInput": {"CommandLine": "ls"},
    })

    if "approve" in prompt.split():
        perm_seq += 1
        pid = str(perm_seq)
        pending_perms[pid] = None
        perm_event.clear()
        send({
            "jsonrpc": "2.0",
            "id": pid,
            "method": "session/request_permission",
            "params": {
                "sessionId": sid,
                "toolCall": {
                    "toolCallId": call_id,
                    "name": "run_command",
                    "title": "ls",
                    "rawInput": {"CommandLine": "ls"},
                },
                "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                ],
            },
        })
        while pending_perms.get(pid) is None and not cancel_event.is_set():
            perm_event.wait(0.05)
        decision = pending_perms.pop(pid, None)
        if cancel_event.is_set() or decision == "cancelled":
            with open(os.path.join(kept_in, sid + ".interrupted"), "w"):
                pass
            send({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "cancelled"}})
            return
        if decision != "allow":
            notify(sid, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": call_id,
                "name": "run_command",
                "status": "failed",
                "kind": "execute",
                "rawInput": {"CommandLine": "ls"},
                "rawOutput": {"error": "denied"},
            })
            notify(sid, {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "permission denied"},
            })
            send({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})
            return

    waits = re.search(r"sleep:(\d+)", prompt)
    if waits:
        deadline = time.time() + int(waits.group(1)) / 1000.0
        while time.time() < deadline:
            if cancel_event.is_set():
                with open(os.path.join(kept_in, sid + ".interrupted"), "w"):
                    pass
                send({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "cancelled"}})
                return
            time.sleep(0.02)

    account = "Command exited with code 0.\n\nCommand output:\nnotes.txt\r\n"
    notify(sid, {
        "sessionUpdate": "tool_call_update",
        "toolCallId": call_id,
        "name": "run_command",
        "status": "completed",
        "kind": "execute",
        "title": "ls",
        "rawInput": {"CommandLine": "ls"},
        "rawOutput": {"output": account, "exit_code": 0},
    })

    told = " with a record" if "<thread-history>" in prompt else ""
    last_line = prompt.strip().splitlines()[-1] if prompt.strip() else ""
    answer = f"heard {earlier - 1} earlier{told}: {last_line}"
    half = len(answer) // 2
    notify(sid, {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": answer[:half]},
    })
    notify(sid, {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": answer[half:]},
    })
    notify(sid, {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": "\n"},
    })
    notify(sid, {"sessionUpdate": "usage_update", "used": 80, "size": 1000})
    send({"jsonrpc": "2.0", "id": rpc_id, "result": {"stopReason": "end_turn"}})


def worker():
    while True:
        with prompt_cond:
            while not prompt_queue and not eof:
                prompt_cond.wait()
            if not prompt_queue and eof:
                return
            rpc_id, params = prompt_queue.pop(0)
        run_prompt(rpc_id, params)


threading.Thread(target=worker, daemon=True).start()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}

    if method is None and rid is not None:
        key = str(rid)
        if key in pending_perms:
            outcome = (msg.get("result") or {}).get("outcome") or {}
            if outcome.get("outcome") == "cancelled":
                pending_perms[key] = "cancelled"
            else:
                pending_perms[key] = outcome.get("optionId", "deny")
            perm_event.set()
        continue

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "sessionCapabilities": {"resume": {}},
                },
                "agentInfo": {"name": "Fake Antigravity ACP", "version": "1.5.14"},
            },
        })
    elif method == "session/new":
        session_id = str(uuid.uuid4())
        earlier = 0
        save_turns()
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "sessionId": session_id,
                "configOptions": [{
                    "id": "model",
                    "currentValue": model,
                    "options": [
                        {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                        {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"},
                        {"value": "gemini-4-hydrogen", "name": "Gemini 4 Hydrogen"},
                    ],
                }],
            },
        })
    elif method == "session/resume":
        asked = params.get("sessionId")
        kept = os.path.join(kept_in, asked) if asked else ""
        if not asked or not os.path.exists(kept):
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "error": {"code": -32603, "message": f"Failed to read session {asked}"},
            })
            continue
        session_id = asked
        earlier = int(open(kept).read())
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "sessionId": session_id,
                "configOptions": [{
                    "id": "model",
                    "currentValue": model,
                    "options": [
                        {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                        {"value": "gemini-4-carbon", "name": "Gemini 4 Carbon"},
                        {"value": "gemini-4-hydrogen", "name": "Gemini 4 Hydrogen"},
                    ],
                }],
            },
        })
    elif method == "session/set_config_option":
        if params.get("configId") == "model":
            model = params.get("value") or ""
        send({
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "configOptions": [{"id": "model", "currentValue": model}],
            },
        })
    elif method == "session/set_model":
        model = params.get("modelId") or ""
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/set_mode":
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        with prompt_cond:
            prompt_queue.append((rid, params))
            prompt_cond.notify()
    elif method == "session/cancel":
        cancel_event.set()
        perm_event.set()
    elif rid is not None:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": f"unknown {method}"}})

with prompt_cond:
    eof = True
    prompt_cond.notify()
