#!/usr/bin/env python3
"""A stand-in for Claude Code, for tests: prints the frames a `claude -p --output-format
stream-json` turn does, in the order it does, and keeps its sessions on this device as Claude
Code keeps its own.

The prompt steers it: `sleep:<ms>` waits that long before answering, as on a command it's
running, and `fail` ends the turn the way a failed call to the model does. Interrupted while it
waits, it winds down as Claude Code does and leaves `<session>.interrupted` beside its sessions
to say so, unless the prompt says `stubborn`. Its answer says how many turns the session held
before this one, and whether the prompt came with a thread's record, so a test can tell what
the turn was resumed from and told.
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
sessions = os.path.join(tempfile.gettempdir(), "fake-claude-sessions")
os.makedirs(sessions, exist_ok=True)

resumed, fresh = flag("--resume"), flag("--session-id")
session = resumed or fresh
kept = os.path.join(sessions, session)
if resumed and not os.path.exists(kept):
    # a turn that can't begin says why in `errors`, and the session is never announced
    why = f"No conversation found with session ID: {resumed}"
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True,
          "num_turns": 0, "session_id": session, "errors": [why],
          "startup_failure_reason": "resume_target_not_found"})
    sys.stderr.write(why + "\n")
    sys.exit(1)
earlier = int(open(kept).read()) if resumed else 0
model = flag("--model") or "claude-fake-1"


def interrupted(*_):
    """Ctrl-C: Claude Code ends the command it was running, says the turn was cut short, and
    exits as if nothing were wrong."""
    open(kept + ".interrupted", "w").close()
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True,
          "errors": ["stop_reason=tool_use"], "terminal_reason": "aborted_tools",
          "session_id": session})
    sys.exit(0)


stubborn = "stubborn" in prompt.split()
signal.signal(signal.SIGINT, signal.SIG_IGN if stubborn else interrupted)

emit({"type": "system", "subtype": "init", "session_id": session, "cwd": os.getcwd()})


def assistant(content, model=model):
    emit({"type": "assistant", "parent_tool_use_id": None, "session_id": session,
          "message": {"model": model, "content": [content]}})


def stream(event):
    emit({"type": "stream_event", "parent_tool_use_id": None, "event": event})


def part(content, delta):
    """One part of the reply: begun, written, sent whole, and only then said to have ended."""
    stream({"type": "content_block_start", "content_block": {"type": content["type"]}})
    stream({"type": "content_block_delta", "delta": delta})
    assistant(content)
    stream({"type": "content_block_stop"})


# the session holds this turn however it comes out
open(kept, "w").write(str(earlier + 1))

if "fail" in prompt.split():
    # a failed call to the model: Claude Code writes the reply itself, and the result says why
    why = "it went wrong"
    assistant({"type": "text", "text": why}, model="<synthetic>")
    emit({"type": "result", "subtype": "success", "is_error": True, "result": why,
          "session_id": session})
    sys.exit(1)

part({"type": "thinking", "thinking": "hm"}, {"type": "thinking_delta", "thinking": "hm"})
part({"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}},
     {"type": "input_json_delta", "partial_json": "{\"command\": \"ls\"}"})

waits = re.search(r"sleep:(\d+)", prompt)
if waits:
    time.sleep(int(waits.group(1)) / 1000)

emit({"type": "user", "parent_tool_use_id": None,
      "tool_use_result": {"stdout": "notes.txt", "stderr": ""},
      "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1",
                               "content": "notes.txt", "is_error": False}]}})
told = " with a record" if "<thread-history>" in prompt else ""
answer = f"heard {earlier} earlier{told}: {prompt.strip().splitlines()[-1]}"
part({"type": "text", "text": answer}, {"type": "text_delta", "text": answer})

emit({"type": "result", "subtype": "success", "is_error": False, "result": answer,
      "session_id": session})
