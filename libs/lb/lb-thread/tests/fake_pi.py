#!/usr/bin/env python3
"""A persistent RPC stand-in for Pi (`pi --mode rpc`), for tests.

Speaks Pi's NDJSON RPC protocol over stdin/stdout and keeps sessions on disk beside other fake
harness sessions:
- Startup checks `--session <id>` (exits 1 with stderr `No session found matching '...'` if
  missing) or `--session-id <id>` (creates a new session).
- Handles `get_state`, `prompt`, and `abort`.
- `sleep:<ms>` sleeps during the `bash` tool call; `abort` cancels it cleanly, leaves
  `<session>.interrupted` beside the session file, emits `aborted` `message_end` + `agent_end` +
  `agent_settled`, and keeps the process alive for subsequent turns.
- `fail` emits an assistant `message_end` with `stopReason: "error"` and `errorMessage`
  `"401: it went wrong"` followed by `agent_end`.
"""

import json
import os
import re
import sys
import tempfile
import threading
import time


def flag(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


out_lock = threading.Lock()


def emit(event):
    with out_lock:
        print(json.dumps(event), flush=True)


assert flag("--mode") == "rpc", sys.argv

sessions_dir = os.path.join(tempfile.gettempdir(), "fake-pi-sessions")
os.makedirs(sessions_dir, exist_ok=True)

opened, fresh = flag("--session"), flag("--session-id")
session = opened or fresh
kept = os.path.join(sessions_dir, session)
if opened and not os.path.exists(kept):
    sys.stderr.write(f"No session found matching '{opened}'\n")
    sys.exit(1)

turns = int(open(kept).read()) if opened else 0
provider, _, model = (flag("--model") or "fake/pi-fake-1").partition("/")
if not model:
    model = provider
    provider = "fake"

abort_ev = threading.Event()


def save_turns():
    with open(kept, "w") as f:
        f.write(str(turns))


def message(*blocks, **more):
    """One answer of the model's: each part begun, written and ended, and then the whole."""
    emit({"type": "message_start", "message": {"role": "assistant", "content": []}})
    for index, block in enumerate(blocks):
        kind = {"thinking": "thinking", "text": "text", "toolCall": "toolcall"}[block["type"]]
        written = block.get("thinking") or block.get("text") or json.dumps(block.get("arguments"))

        def part(stage, **said):
            emit({
                "type": "message_update",
                "usage": {},
                "assistantMessageEvent": {"type": f"{kind}_{stage}", "contentIndex": index, **said},
            })

        part("start")
        part("delta", delta=written)
        part("end", **({"toolCall": block} if kind == "toolcall" else {"content": written}))
    whole = {
        "role": "assistant",
        "content": list(blocks),
        "api": "openai-completions",
        "provider": provider,
        "model": model,
        "stopReason": "stop",
        **more,
    }
    emit({"type": "message_end", "message": whole})
    emit({"type": "turn_end", "message": whole, "toolResults": []})


def sleep_abortable(ms):
    deadline = time.time() + ms / 1000.0
    while time.time() < deadline:
        if abort_ev.is_set():
            return True
        time.sleep(0.02)
    return abort_ev.is_set()


def run_prompt(req_id, prompt):
    global turns
    abort_ev.clear()
    earlier = turns
    turns += 1
    save_turns()

    emit({
        "id": req_id,
        "type": "response",
        "command": "prompt",
        "success": True,
        "data": {"disposition": "started"},
    })
    emit({"type": "agent_start"})
    emit({"type": "turn_start"})
    emit({"type": "message_end", "message": {"role": "system", "content": "", "sections": {}}})
    emit({
        "type": "message_end",
        "message": {"role": "user", "content": [{"type": "text", "text": prompt}]},
    })

    if "fail" in prompt.split():
        message(stopReason="error", errorMessage="401: it went wrong")
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        emit({"type": "agent_settled", "aborted": False})
        return

    ran = {"command": "ls"}
    message(
        {"type": "thinking", "thinking": "hm", "thinkingSignature": "reasoning"},
        {"type": "toolCall", "id": "call-0", "name": "bash", "arguments": ran},
        stopReason="toolUse",
    )
    emit({"type": "tool_execution_start", "toolCallId": "call-0", "toolName": "bash", "args": ran})
    waits = re.search(r"sleep:(\d+)", prompt)
    if waits and sleep_abortable(int(waits.group(1))):
        open(kept + ".interrupted", "w").close()
        message(stopReason="aborted", errorMessage="This operation was aborted")
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        emit({"type": "agent_settled", "aborted": True})
        return

    emit({
        "type": "tool_execution_end",
        "toolCallId": "call-0",
        "toolName": "bash",
        "isError": False,
        "result": {
            "content": [{"type": "text", "text": "notes.txt\n"}],
            "structuredContent": {"output": "notes.txt\n", "truncated": False, "exit_code": 0},
        },
    })
    emit({"type": "turn_start"})

    told = " with a record" if "<thread-history>" in prompt else ""
    last_line = prompt.strip().splitlines()[-1] if prompt.strip() else ""
    message({"type": "text", "text": f"heard {earlier} earlier{told}: {last_line}"})
    emit({"type": "agent_end", "messages": [], "willRetry": False})
    emit({"type": "agent_settled", "aborted": False})


def main():
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            cmd = json.loads(raw)
        except Exception:
            continue

        ctype = cmd.get("type")
        req_id = cmd.get("id")
        if ctype == "get_state":
            emit({
                "id": req_id,
                "type": "response",
                "command": "get_state",
                "success": True,
                "data": {
                    "sessionId": session,
                    "model": {"provider": provider, "id": model},
                    "thinkingLevel": flag("--thinking") or "medium",
                    "isStreaming": False,
                },
            })
        elif ctype == "prompt":
            threading.Thread(
                target=run_prompt, args=(req_id, cmd.get("message") or ""), daemon=True
            ).start()
        elif ctype == "abort":
            abort_ev.set()
            emit({
                "id": req_id,
                "type": "response",
                "command": "abort",
                "success": True,
            })
        else:
            emit({
                "id": req_id,
                "type": "response",
                "command": ctype or "",
                "success": False,
                "error": f"Unknown command: {ctype}",
            })


if __name__ == "__main__":
    main()
