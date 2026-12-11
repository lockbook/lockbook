#!/usr/bin/env python3
"""A stand-in for Antigravity's CLI, for tests: prints the events an `antigravity -p=<prompt>
--output-format stream-json` turn does, in the order it does, and keeps its conversations on
this device as Antigravity keeps its own.

The prompt steers it as it does `fake_claude.py`: `sleep:<ms>` waits that long on the command
it's running, and `fail` ends the turn in an error. Asked to resume a conversation it doesn't
have, it warns and begins a new one, as Antigravity does. Interrupted while it waits, it says so
and leaves `<conversation>.interrupted` beside its conversations. Its answer says how many turns
the conversation held before this one, and whether the prompt came with a thread's record.
"""

import json
import os
import re
import signal
import sys
import tempfile
import time
import uuid


def flag(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


def emit(event, **body):
    print(json.dumps({"event": event, **body}), flush=True)


prompt = next(arg[3:] for arg in sys.argv if arg.startswith("-p="))
kept_in = os.path.join(tempfile.gettempdir(), "fake-agy-conversations")
os.makedirs(kept_in, exist_ok=True)

asked = flag("--conversation")
if asked and not os.path.exists(os.path.join(kept_in, asked)):
    sys.stderr.write(f'warning: conversation "{asked}" not found\n')
    asked = None
conversation = asked or str(uuid.uuid4())
kept = os.path.join(kept_in, conversation)
earlier = int(open(kept).read()) if asked else 0
# steps are numbered through the conversation, not the turn
first = earlier * 10
model = flag("--model")


def step(index, state, kind, **more):
    emit("step_update", step_update={"conversation_id": conversation,
                                     "step_index": first + index, "state": state,
                                     "step_type": kind, **more})


def result(status, response, **more):
    emit("result", result={"conversation_id": conversation, "status": status,
                           "response": response, "num_turns": earlier + 1, **more})


def interrupted(*_):
    """Ctrl-C: Antigravity says the turn was interrupted and exits with an error."""
    open(kept + ".interrupted", "w").close()
    result("ERROR", "", error="interrupted", finished_reason="interrupted")
    sys.stderr.write("error: interrupted\n")
    sys.exit(1)


signal.signal(signal.SIGINT, interrupted)

init = {"cwd": os.getcwd(), "tools": ["run_command"], "permission_mode": "request-review"}
if model:
    init["model"] = model
emit("init", conversation_id=conversation, init=init)

# the conversation holds this turn however it comes out
open(kept, "w").write(str(earlier + 1))
step(0, "DONE", "user_input")

if "fail" in prompt.split():
    why = "it went wrong"
    result("ERROR", "", error=why, finished_reason="error")
    sys.stderr.write(f"error: {why}\n")
    sys.exit(1)

# a response that calls a tool is reported once it's over, with nothing of what it thought
step(1, "DONE", "agent_response", duration_seconds=0.1)
ran = {"name": "run_command", "parameters": {"CommandLine": "ls"}}
step(2, "ACTIVE", "tool", tool_name="run_command", tool_info=ran)

waits = re.search(r"sleep:(\d+)", prompt)
if waits:
    time.sleep(int(waits.group(1)) / 1000)

account = "Command exited with code 0.\n\nCommand output:\nnotes.txt\r\n"
step(2, "DONE", "tool", tool_name="run_command", tool_info={**ran, "output": account})

told = " with a record" if "<thread-history>" in prompt else ""
answer = f"heard {earlier} earlier{told}: {prompt.strip().splitlines()[-1]}"
half = len(answer) // 2
step(3, "ACTIVE", "agent_response", text_delta=answer[:half])
step(3, "ACTIVE", "agent_response", text_delta=answer[half:])
step(3, "DONE", "agent_response", text_delta="\n", duration_seconds=0.1)
result("SUCCESS", answer + "\n")
