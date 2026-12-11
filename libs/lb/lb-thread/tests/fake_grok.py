#!/usr/bin/env python3
"""A stand-in for Grok Build's CLI, for tests: prints the frames a `grok -p --output-format
streaming-messages-json --include-partial-messages` turn does, in the order it does, and keeps
its sessions on this device as Grok keeps its own.

The prompt steers it as it does `fake_claude.py`: `sleep:<ms>` waits that long on the command
it's running, `fail` ends the turn in an error, and `delegate` has a subagent run the command.
Asked to resume a session it doesn't have, it prints an `init` that names no session and says
why in its result, as Grok does. Interrupted while it waits, it ends the command, says the turn
was cancelled, and leaves `<session>.interrupted` beside its sessions. Its answer says how many
turns the session held before this one, and whether the prompt came with a thread's record.
"""

import json
import os
import re
import signal
import sys
import tempfile
import time


def flag(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


def emit(frame):
    print(json.dumps(frame), flush=True)


prompt = sys.stdin.read()
sessions = os.path.join(tempfile.gettempdir(), "fake-grok-sessions")
os.makedirs(sessions, exist_ok=True)

resumed, fresh = flag("--resume"), flag("--session-id")
session = resumed or fresh
kept = os.path.join(sessions, session)
if resumed and not os.path.exists(kept):
    why = f"No saved copy of session {resumed} was found remotely."
    emit({"type": "system", "subtype": "init", "session_id": "", "model": "unknown", "cwd": ""})
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True,
          "num_turns": 0, "stop_reason": None, "errors": [why], "session_id": ""})
    sys.stderr.write(f"Error: {why}\n")
    sys.exit(1)
earlier = int(open(kept).read()) if resumed else 0
model = flag("--model") or "grok-fake-1"


def result(**more):
    emit({"type": "result", "session_id": session, **more})


def interrupted(*_):
    """Ctrl-C: Grok ends the command it was running, says the turn was cancelled, and exits."""
    open(kept + ".interrupted", "w").close()
    emit({"type": "user", "parent_tool_use_id": None, "session_id": session,
          "message": {"role": "user", "content": [
              {"type": "tool_result", "tool_use_id": "call-0",
               "content": "tool call did not complete", "is_error": True}]}})
    result(subtype="error_during_execution", is_error=True, stop_reason="cancelled",
           errors=["cancelled"])
    sys.exit(130)


signal.signal(signal.SIGINT, interrupted)

emit({"type": "system", "subtype": "init", "session_id": session, "model": model,
      "cwd": os.getcwd(), "permissionMode": flag("--permission-mode") or "default"})

# the session holds this turn however it comes out
open(kept, "w").write(str(earlier + 1))

if "fail" in prompt.split():
    why = "it went wrong"
    result(subtype="error_during_execution", is_error=True, stop_reason=None, errors=[why])
    sys.stderr.write(f"Error: {why}\n")
    sys.exit(1)


def stream(event):
    emit({"type": "stream_event", "parent_tool_use_id": None, "session_id": session,
          "event": event})


def message(*blocks):
    """One response of the model's: each part begun, written and ended, and then the whole of
    it. Nothing says whose it is, the session's or a subagent's."""
    for block in blocks:
        kind = block["type"]
        stream({"type": "content_block_start", "content_block": {"type": kind}})
        delta = {"thinking": {"type": "thinking_delta", "thinking": block.get("thinking")},
                 "text": {"type": "text_delta", "text": block.get("text")},
                 "tool_use": {"type": "input_json_delta",
                              "partial_json": json.dumps(block.get("input"))}}[kind]
        stream({"type": "content_block_delta", "delta": delta})
        stream({"type": "content_block_stop"})
    emit({"type": "assistant", "parent_tool_use_id": None, "session_id": session,
          "message": {"model": model, "content": list(blocks)}})


def results(call, account):
    emit({"type": "user", "parent_tool_use_id": None, "session_id": session,
          "message": {"role": "user", "content": [
              {"type": "tool_result", "tool_use_id": call, "content": json.dumps(account),
               "is_error": False}]}})


def run(call):
    message({"type": "thinking", "thinking": "hm"},
            {"type": "tool_use", "id": call, "name": "run_terminal_command",
             "input": {"command": "ls", "description": "List the folder"}})
    waits = re.search(r"sleep:(\d+)", prompt)
    if waits:
        time.sleep(int(waits.group(1)) / 1000)
    results(call, {"type": "Bash", "output": [110], "exit_code": 0, "command": "ls",
                   "output_for_prompt": "exit: 0\nnotes.txt\n"})


if "delegate" in prompt.split():
    message({"type": "tool_use", "id": "call-s", "name": "spawn_subagent",
             "input": {"description": "List the folder", "prompt": "Run ls."}})
    run("call-0")
    message({"type": "text", "text": "notes.txt"})
    results("call-s", {"type": "SubagentCompleted", "output": "notes.txt", "turns": 1})
else:
    run("call-0")

told = " with a record" if "<thread-history>" in prompt else ""
answer = f"heard {earlier} earlier{told}: {prompt.strip().splitlines()[-1]}"
message({"type": "text", "text": answer})
result(subtype="success", is_error=False, result=answer, stop_reason="end_turn")
