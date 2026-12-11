#!/usr/bin/env python3
"""A stand-in for Pi's CLI, for tests: prints the events a `pi -p --mode json` turn does, in the
order it does, and keeps its sessions on this device as Pi keeps its own.

The prompt steers it as it does `fake_claude.py`: `sleep:<ms>` waits that long on the command
it's running, and `fail` has the model's provider refuse, which Pi says in the message it was
answered with before exiting as if all were well. Asked to open a session it doesn't have, it
says so on stderr and prints nothing. Asked to terminate while it waits, it ends the command and
leaves `<session>.interrupted` beside its sessions; interrupted as Ctrl-C would, it just dies, as
Pi does. Its answer says how many turns the session held before this one, and whether the prompt
came with a thread's record.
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


def emit(event):
    print(json.dumps(event), flush=True)


assert flag("--mode") == "json" and "-p" in sys.argv, sys.argv
prompt = sys.stdin.read()
sessions = os.path.join(tempfile.gettempdir(), "fake-pi-sessions")
os.makedirs(sessions, exist_ok=True)

opened, fresh = flag("--session"), flag("--session-id")
session = opened or fresh
kept = os.path.join(sessions, session)
if opened and not os.path.exists(kept):
    sys.stderr.write(f"No session found matching '{opened}'\n")
    sys.exit(1)
earlier = int(open(kept).read()) if opened else 0
provider, _, model = (flag("--model") or "fake/pi-fake-1").partition("/")


def terminated(*_):
    """Pi ends the command it was running, and goes without another word."""
    open(kept + ".interrupted", "w").close()
    sys.exit(143)


signal.signal(signal.SIGTERM, terminated)
signal.signal(signal.SIGINT, signal.SIG_DFL)

emit({"type": "session", "version": 3, "id": session, "cwd": os.getcwd()})
emit({"type": "agent_start"})
emit({"type": "turn_start"})
emit({"type": "message_end", "message": {"role": "system", "content": "", "sections": {}}})
emit({"type": "message_end", "message": {
    "role": "user", "content": [{"type": "text", "text": prompt}]}})

# the session holds this turn however it comes out
open(kept, "w").write(str(earlier + 1))


def message(*blocks, **more):
    """One answer of the model's: each part begun, written and ended, and then the whole."""
    emit({"type": "message_start", "message": {"role": "assistant", "content": []}})
    for index, block in enumerate(blocks):
        kind = {"thinking": "thinking", "text": "text", "toolCall": "toolcall"}[block["type"]]
        written = block.get("thinking") or block.get("text") or json.dumps(block.get("arguments"))

        def part(stage, **said):
            emit({"type": "message_update", "usage": {}, "assistantMessageEvent": {
                "type": f"{kind}_{stage}", "contentIndex": index, **said}})
        part("start")
        part("delta", delta=written)
        part("end", **({"toolCall": block} if kind == "toolcall" else {"content": written}))
    whole = {"role": "assistant", "content": list(blocks), "api": "openai-completions",
             "provider": provider, "model": model, "stopReason": "stop", **more}
    emit({"type": "message_end", "message": whole})
    emit({"type": "turn_end", "message": whole, "toolResults": []})


def end():
    emit({"type": "agent_end", "messages": [], "willRetry": False})
    emit({"type": "agent_settled", "aborted": False})
    sys.exit(0)


if "fail" in prompt.split():
    message(stopReason="error", errorMessage="401: it went wrong")
    end()

ran = {"command": "ls"}
message({"type": "thinking", "thinking": "hm", "thinkingSignature": "reasoning"},
        {"type": "toolCall", "id": "call-0", "name": "bash", "arguments": ran},
        stopReason="toolUse")
emit({"type": "tool_execution_start", "toolCallId": "call-0", "toolName": "bash", "args": ran})
waits = re.search(r"sleep:(\d+)", prompt)
if waits:
    time.sleep(int(waits.group(1)) / 1000)
emit({"type": "tool_execution_end", "toolCallId": "call-0", "toolName": "bash", "isError": False,
      "result": {"content": [{"type": "text", "text": "notes.txt\n"}],
                 "structuredContent": {"output": "notes.txt\n", "truncated": False,
                                       "exit_code": 0}}})
emit({"type": "turn_start"})

told = " with a record" if "<thread-history>" in prompt else ""
message({"type": "text", "text": f"heard {earlier} earlier{told}: {prompt.strip().splitlines()[-1]}"})
end()
