#!/usr/bin/env python3
"""A stand-in for Claude Code, for tests: supports both one-shot `-p --output-format
stream-json` turns AND persistent `-p --input-format stream-json --output-format stream-json`
sessions (with steering, Send Now, Unsend, Rewind via `--fork-session`, pasted images,
tool-call pictures, and background tasks).
"""

import base64
import json
import os
import re
import signal
import struct
import sys
import tempfile
import threading
import time
import zlib


def flag(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


if "--input-format" not in sys.argv:
    def emit(frame):
        print(json.dumps(frame), flush=True)

    prompt = sys.stdin.read()
    sessions = os.path.join(tempfile.gettempdir(), "fake-claude-sessions")
    os.makedirs(sessions, exist_ok=True)

    resumed, fresh = flag("--resume"), flag("--session-id")
    session = resumed or fresh
    kept = os.path.join(sessions, session)
    if resumed and not os.path.exists(kept):
        why = f"No conversation found with session ID: {resumed}"
        emit({"type": "result", "subtype": "error_during_execution", "is_error": True,
              "num_turns": 0, "session_id": session, "errors": [why],
              "startup_failure_reason": "resume_target_not_found"})
        sys.stderr.write(why + "\n")
        sys.exit(1)
    earlier = int(open(kept).read()) if resumed else 0
    model = flag("--model") or "claude-fake-1"

    def interrupted(*_):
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
        stream({"type": "content_block_start", "content_block": {"type": content["type"]}})
        stream({"type": "content_block_delta", "delta": delta})
        assistant(content)
        stream({"type": "content_block_stop"})

    open(kept, "w").write(str(earlier + 1))

    if "fail" in prompt.split():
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
    sys.exit(0)


# Persistent `--input-format stream-json` mode
printing = threading.Lock()


def emit(frame):
    with printing:
        print(json.dumps(frame), flush=True)


sessions = os.path.join(tempfile.gettempdir(), "fake-claude-sessions")
os.makedirs(sessions, exist_ok=True)

resumed, fresh = flag("--resume"), flag("--session-id")
forked = "--fork-session" in sys.argv
session = fresh if forked else resumed or fresh
kept = os.path.join(sessions, session)
os.makedirs(os.path.join(sessions, "projects", "fake"), exist_ok=True)


def transcript(name):
    return os.path.join(sessions, "projects", "fake", name + ".jsonl")


chain = {"last": None}


def record(kind, uuid):
    with open(transcript(session), "a") as out:
        out.write(json.dumps({"type": kind, "uuid": uuid, "parentUuid": chain["last"]}) + "\n")
    chain["last"] = uuid


if resumed and os.path.exists(os.path.join(sessions, resumed)):
    entries = []
    if os.path.exists(transcript(resumed)):
        entries = [json.loads(line) for line in open(transcript(resumed))]
    at = flag("--resume-session-at")
    if at:
        cut = [n for n, entry in enumerate(entries) if entry["uuid"] == at]
        entries = entries[:cut[0] + 1] if cut else entries
    if forked:
        with open(transcript(session), "w") as out:
            out.writelines(json.dumps(entry) + "\n" for entry in entries)
        open(kept, "w").write(str(sum(1 for entry in entries if entry["type"] == "user")))
    chain["last"] = entries[-1]["uuid"] if entries else None
if resumed and not os.path.exists(os.path.join(sessions, resumed)):
    why = f"No conversation found with session ID: {resumed}"
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True,
          "num_turns": 0, "session_id": session, "errors": [why],
          "startup_failure_reason": "resume_target_not_found"})
    sys.stderr.write(why + "\n")
    sys.exit(1)
if not resumed:
    open(kept, "w").write("0")
model = flag("--model") or "claude-fake-1"
signal.signal(signal.SIGINT, signal.SIG_IGN)

changed = threading.Condition()
queued = []
notices = []
tasks = {}
interrupt = threading.Event()
state = {"eof": False, "stubborn": False, "turning": False, "results": 0}


def lifecycle(message, how):
    emit({"type": "command_lifecycle", "command_uuid": message, "state": how,
          "session_id": session})


def system(subtype, **fields):
    emit({"type": "system", "subtype": subtype, "session_id": session, **fields})


def listed():
    system("background_tasks_changed",
           tasks=[{"task_id": task, "task_type": about["type"], "description": about["title"]}
                  for task, about in tasks.items()])


def control(frame):
    request = frame.get("request", {})
    answer = {}
    if request.get("subtype") == "interrupt":
        if state["stubborn"]:
            return
        cancelled = []
        with changed:
            if request.get("cancel_queued"):
                cancelled = [message["uuid"] for message in queued]
                queued.clear()
            if state["turning"]:
                interrupt.set()
        for message in cancelled:
            lifecycle(message, "cancelled")
        with changed:
            still = [] if request.get("cancel_queued") else [message["uuid"] for message in queued]
        answer = {"still_queued": still, "cancelled": cancelled}
    if request.get("subtype") == "cancel_async_message":
        with changed:
            found = [message for message in queued if message["uuid"] == request.get("message_uuid")]
            for message in found:
                queued.remove(message)
        for message in found:
            lifecycle(message["uuid"], "cancelled")
        answer = {"cancelled": bool(found)}
    if request.get("subtype") == "stop_task":
        with changed:
            about = tasks.pop(request.get("task_id"), None)
        if about:
            about["stop"].set()
            system("task_updated", task_id=about["id"], patch={"status": "killed"})
            system("task_notification", task_id=about["id"], tool_use_id=about["call"],
                   status="stopped", summary=f"{about['title']} was stopped", output_file="")
            listed()
    emit({"type": "control_response",
          "response": {"subtype": "success", "request_id": frame.get("request_id"),
                       "response": answer}})


replies = {}


def lockbook(name, arguments):
    request = f"mcp-{time.time()}"
    call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}
    emit({"type": "control_request", "request_id": request,
          "request": {"subtype": "mcp_message", "server_name": "lockbook", "message": call}})
    with changed:
        changed.wait_for(lambda: request in replies or state["eof"], timeout=10)
        reply = replies.pop(request, None) or {}
    content = ((reply.get("mcp_response") or {}).get("result") or {}).get("content") or []
    return "".join(block.get("text", "") for block in content) or "no answer"


def read():
    for line in sys.stdin:
        try:
            frame = json.loads(line)
        except ValueError:
            continue
        if frame.get("type") == "user":
            content = frame["message"]["content"]
            if isinstance(content, list):
                pictures = sum(1 for block in content if block.get("type") == "image")
                content = "".join(block.get("text", "") for block in content)
                content += f" (+{pictures} pictures)"
            message = {"uuid": frame.get("uuid"), "text": content}
            with changed:
                queued.append(message)
                changed.notify_all()
            lifecycle(message["uuid"], "queued")
        elif frame.get("type") == "control_request":
            control(frame)
        elif frame.get("type") == "control_response":
            response = frame.get("response", {})
            with changed:
                replies[response.get("request_id")] = response.get("response")
                changed.notify_all()
    with changed:
        state["eof"] = True
        changed.notify_all()


def assistant(content, parent=None, model=model):
    emit({"type": "assistant", "parent_tool_use_id": parent, "session_id": session,
          "message": {"model": model, "content": [content]}})


def stream(event):
    emit({"type": "stream_event", "parent_tool_use_id": None, "event": event})


def part(content, delta):
    stream({"type": "content_block_start", "content_block": {"type": content["type"]}})
    stream({"type": "content_block_delta", "delta": delta})
    assistant(content)
    stream({"type": "content_block_stop"})


def result(messages, **fields):
    emit({"type": "result", "session_id": session, "result_index": state["results"],
          "user_message_uuid": messages[0] if messages else None,
          "user_message_uuids": messages or None, **fields})
    state["results"] += 1


def background(kind, call, title, ms):
    task = f"{'a' if kind == 'local_agent' else 'b'}{len(tasks) + 1}{call[-2:]}"
    about = {"id": task, "type": kind, "call": call, "title": title, "stop": threading.Event()}
    with changed:
        tasks[task] = about
    listed()
    system("task_started", task_id=task, tool_use_id=call, description=title,
           is_backgrounded=True, task_type=kind)

    def finish():
        if about["stop"].wait(ms / 1000):
            return
        summary = f"Background command \"{title}\" completed (exit code 0)"
        output = ""
        if kind == "local_bash":
            output = f"{kept}.{task}.output"
            open(output, "w").write("notes.txt\n\n[exited with code 0]\n")
        if kind == "local_agent":
            summary = f"the report on {title}"
            assistant({"type": "text", "text": summary}, parent=call)
        with changed:
            if tasks.pop(task, None) is None:
                return
        system("task_updated", task_id=task, patch={"status": "completed"})
        system("task_notification", task_id=task, tool_use_id=call, status="completed",
               summary=summary, output_file=output, summary_is_report=kind == "local_agent")
        listed()
        with changed:
            notices.append(title)
            changed.notify_all()

    threading.Thread(target=finish, daemon=True).start()


def turn(message):
    prompt = message["text"]
    words = prompt.split()
    messages, steers = [message["uuid"]], []
    earlier = int(open(kept).read())
    with changed:
        state["stubborn"] = "stubborn" in words
        state["turning"] = True
        interrupt.clear()
    lifecycle(message["uuid"], "started")
    record("user", message["uuid"])
    system("init", cwd=os.getcwd())
    open(kept, "w").write(str(earlier + 1))

    def done():
        record("assistant", "a-" + message["uuid"])
        with changed:
            state["turning"] = False
        for each in reversed(messages):
            lifecycle(each, "completed")

    if "fail" in words:
        why = "it went wrong"
        assistant({"type": "text", "text": why}, model="<synthetic>")
        result(messages, subtype="success", is_error=True, result=why)
        return done()

    if prompt.strip().startswith("/context"):
        usage = "## Context Usage\n\n12k of 200k"
        assistant({"type": "text", "text": usage}, model="<synthetic>")
        result(messages, subtype="success", is_error=False, result=usage)
        return done()

    call = f"toolu_{earlier + 1}"
    part({"type": "thinking", "thinking": "hm"}, {"type": "thinking_delta", "thinking": "hm"})
    part({"type": "tool_use", "id": call, "name": "Bash", "input": {"command": "ls"}},
         {"type": "input_json_delta", "partial_json": "{\"command\": \"ls\"}"})

    behind = re.search(r"bg:(\d+)", prompt)
    if behind:
        background("local_bash", call, "ls in the background", int(behind.group(1)))
    agent = re.search(r"agent:(\d+)", prompt)
    if agent:
        handed = call + "a"
        part({"type": "tool_use", "id": handed, "name": "Agent",
              "input": {"description": "look around", "prompt": "Look around."}},
             {"type": "input_json_delta", "partial_json": "{}"})
        background("local_agent", handed, "look around", int(agent.group(1)))
        emit({"type": "user", "parent_tool_use_id": None,
              "tool_use_result": {"isAsync": True, "status": "async_launched"},
              "message": {"content": [{"type": "tool_result", "tool_use_id": handed,
                                       "content": "Async agent launched successfully."}]}})

    waits = re.search(r"sleep:(\d+)", prompt)
    until = time.time() + (int(waits.group(1)) / 1000 if waits else 0)
    while time.time() < until:
        if interrupt.is_set():
            open(kept + ".interrupted", "w").close()
            result(messages, subtype="error_during_execution", is_error=True,
                   errors=["stop_reason=tool_use"], terminal_reason="aborted_tools")
            with changed:
                state["turning"] = False
            for each in messages:
                lifecycle(each, "cancelled")
            return
        time.sleep(0.01)

    with changed:
        folded = list(queued)
        queued.clear()
    for steer in folded:
        lifecycle(steer["uuid"], "started")
        messages.append(steer["uuid"])
        steers.append(steer["text"].strip().splitlines()[-1])

    said = "Command running in background with ID: b1" if behind else "notes.txt"
    content = said
    if "shot" in words:
        content = [{"type": "text", "text": said},
                   {"type": "image", "source": {"type": "base64", "media_type": "image/png",
                                                "data": base64.b64encode(picture()).decode()}}]
    emit({"type": "user", "parent_tool_use_id": None,
          "tool_use_result": {"stdout": "", "stderr": "", "backgroundTaskId": "b1"} if behind
          else {"stdout": said, "stderr": ""},
          "message": {"content": [{"type": "tool_result", "tool_use_id": call,
                                   "content": content, "is_error": False}]}})
    told = " with a record" if "<thread-history>" in prompt else ""
    answer = f"heard {earlier} earlier{told}: {prompt.strip().splitlines()[-1]}"
    answer += "".join(f" + {steer}" for steer in steers)
    asked = re.search(r"lockbook:(\w+):(\S+)", prompt)
    if asked and "--mcp-config" in sys.argv:
        answer = "lockbook said: " + lockbook(asked.group(1), {"path": asked.group(2)})
    part({"type": "text", "text": answer}, {"type": "text_delta", "text": answer})
    result(messages, subtype="success", is_error=False, result=answer,
           terminal_reason="completed")
    done()


def picture():
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    wide, tall = 40, 20
    rows = (b"\x00" + b"\xd0\x30\x30" * wide) * tall
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", wide, tall, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def noticed(titles):
    system("init", cwd=os.getcwd())
    answer = f"noticed: {', '.join(titles)}"
    part({"type": "text", "text": answer}, {"type": "text_delta", "text": answer})
    result([], subtype="success", is_error=False, result=answer, terminal_reason="completed")


threading.Thread(target=read, daemon=True).start()
while True:
    with changed:
        while not queued and not notices and not state["eof"]:
            changed.wait()
        message = queued.pop(0) if queued else None
        titles = [] if message else list(notices)
        if not message:
            notices.clear()
        if not message and not titles:
            break
    if message:
        turn(message)
    else:
        noticed(titles)
