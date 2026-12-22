#!/usr/bin/env python3

import base64
import json
import os
import re
import struct
import sys
import tempfile
import threading
import time
import uuid
import zlib

home = os.path.join(tempfile.gettempdir(), "fake-codex-sessions")
os.makedirs(home, exist_ok=True)

printing = threading.Lock()
changed = threading.Condition()
answers = {}
records = {}
active = {"thread": None, "turn": None, "steers": [], "interrupt": threading.Event(),
          "stubborn": False}
asked = {"next": 0}


def emit(message):
    with printing:
        print(json.dumps(message), flush=True)


def notify(method, **params):
    emit({"method": method, "params": params})


def kept(thread):
    return os.path.join(home, thread + ".json")


def load(thread):
    if thread not in records and os.path.exists(kept(thread)):
        records[thread] = json.load(open(kept(thread)))
    return records.get(thread)


def save(record):
    records[record["id"]] = record
    json.dump(record, open(kept(record["id"]), "w"))


def later(seconds, work):
    timer = threading.Timer(seconds, work)
    timer.daemon = True
    timer.start()


def described(record):
    return {"id": record["id"], "cwd": record["cwd"], "turns": [], "status": {"type": "idle"}}


def ask(method, params):
    with changed:
        asked["next"] += 1
        id = asked["next"] - 1
    emit({"id": id, "method": method, "params": params})
    with changed:
        while id not in answers:
            changed.wait()
        answer = answers.pop(id)
    notify("serverRequest/resolved", threadId=params["threadId"], requestId=id)
    return answer


def item(event, thread, turn, body):
    notify("item/" + event, threadId=thread, turnId=turn, item=body)


def user(thread, turn, client, text):
    body = {"type": "userMessage", "id": "u-" + client, "clientId": client,
            "content": [{"type": "text", "text": text, "text_elements": []}]}
    item("started", thread, turn, body)
    item("completed", thread, turn, body)


def interrupted():
    return active["interrupt"].is_set() and not active["stubborn"]


def run(record, turn, params):
    client = params.get("clientUserMessageId") or str(uuid.uuid4())
    text = told(params)
    thread = record["id"]
    words = text.split()
    earlier = sum(len(each["messages"]) for each in record["turns"])
    record["turns"].append({"id": turn, "messages": [client]})
    save(record)
    notify("turn/started", threadId=thread,
           turn={"id": turn, "items": [], "status": "inProgress", "error": None})
    user(thread, turn, client, text)

    def end(status, error=None):
        save(record)
        with changed:
            active["thread"], active["turn"] = None, None
        notify("turn/completed", threadId=thread,
               turn={"id": turn, "items": [], "status": status,
                     "error": {"message": error} if error else None})

    if "fail" in words:
        notify("error", threadId=thread, turnId=turn,
               error={"message": "it went wrong"}, willRetry=False)
        return end("failed", "it went wrong")

    reasoning = "r-" + turn
    item("started", thread, turn, {"type": "reasoning", "id": reasoning, "summary": [],
                                   "content": []})
    notify("item/reasoning/summaryTextDelta", threadId=thread, turnId=turn, itemId=reasoning,
           delta="hm", summaryIndex=0)
    item("completed", thread, turn, {"type": "reasoning", "id": reasoning, "summary": ["hm"],
                                     "content": []})

    if "plan" in words:
        notify("turn/plan/updated", threadId=thread, turnId=turn, explanation="First, look.",
               plan=[{"step": "look", "status": "completed"},
                     {"step": "answer", "status": "inProgress"}])

    command = "c-" + turn
    script = "echo first\necho second" if "multiline" in words else "git status --short"
    if "long" in words:
        script = "echo " + "word " * 100 + "end of command"
    actions = [{"type": "unknown", "command": script}]
    ran = {"type": "commandExecution", "id": command, "command": f"/bin/zsh -lc '{script}'",
           "cwd": record["cwd"], "processId": None, "source": "agent",
           "commandActions": actions, "aggregatedOutput": None, "exitCode": None,
           "durationMs": None, "status": "inProgress"}
    item("started", thread, turn, ran)

    decided = None
    if "approve" in words:
        answer = ask("item/commandExecution/requestApproval", {
            "kind": "command", "threadId": thread, "turnId": turn, "itemId": command,
            "startedAtMs": int(time.time() * 1000), "environmentId": None,
            "reason": "it needs the network", "command": ran["command"], "cwd": record["cwd"],
            "commandActions": actions, "availableDecisions": ["accept", "decline", "cancel"]})
        decided = answer.get("result", {}).get("decision")

    waits = re.search(r"sleep:(\d+)", text)
    until = time.time() + (int(waits.group(1)) / 1000 if waits else 0)
    while time.time() < until:
        if interrupted():
            open(os.path.join(home, thread + ".interrupted"), "w").close()
            end("interrupted")
            item("completed", thread, turn, {**ran, "status": "failed", "exitCode": 130,
                                             "aggregatedOutput": ""})
            return
        time.sleep(0.01)

    if decided == "decline":
        item("completed", thread, turn, {**ran, "status": "declined"})
    else:
        item("completed", thread, turn, {**ran, "status": "completed", "exitCode": 0,
                                         "aggregatedOutput": "notes.txt\n"})

    if "edit" in words:
        change = "f-" + turn
        changes = [
            {"path": os.path.join(record["cwd"], "notes.txt"),
             "kind": {"type": "update", "move_path": None},
             "diff": "--- a/notes.txt\n+++ b/notes.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+2\n"},
            {"path": os.path.join(record["cwd"], "new.txt"), "kind": {"type": "add"},
             "diff": "a\nb\n"},
        ]
        body = {"type": "fileChange", "id": change, "changes": changes, "status": "inProgress"}
        item("started", thread, turn, body)
        item("completed", thread, turn, {**body, "status": "completed"})

    if "shot" in words:
        path = os.path.join(record["cwd"], "shot.png")
        open(path, "wb").write(picture())
        item("completed", thread, turn, {"type": "imageView", "id": "v-" + turn, "path": path})

    said = text.strip().splitlines()[-1]
    history = " with a record" if "<thread-history>" in text else ""
    answer = f"heard {earlier} earlier{history}: {said}"
    if said == "settings":
        answer = f"{params.get('serviceTierForTurn', 'inherit')} {params.get('effort', 'inherit')}"
    with changed:
        steers = list(active["steers"])
    answer += "".join(f" + {steer}" for steer in steers)
    if decided:
        answer = f"{decided}: {answer}"
    lockbook = re.search(r"lockbook:(\w+):(\S+)", text)
    if lockbook and record.get("tools"):
        call = "t-" + turn
        arguments = {"path": lockbook.group(2)}
        body = {"type": "dynamicToolCall", "id": call, "namespace": "lockbook",
                "tool": lockbook.group(1), "arguments": arguments, "status": "inProgress",
                "contentItems": None, "success": None, "durationMs": None}
        item("started", thread, turn, body)
        reply = ask("item/tool/call", {"threadId": thread, "turnId": turn, "callId": call,
                                       "namespace": "lockbook", "tool": lockbook.group(1),
                                       "arguments": arguments})
        result = reply.get("result", {})
        texts = [part["text"] for part in result.get("contentItems", [])
                 if part.get("type") == "inputText"]
        item("completed", thread, turn, {**body, "status": "completed",
                                         "contentItems": result.get("contentItems"),
                                         "success": result.get("success")})
        answer = "lockbook said: " + " ".join(texts)

    message = "m-" + turn
    item("started", thread, turn, {"type": "agentMessage", "id": message, "text": "",
                                   "phase": "final_answer"})
    notify("item/agentMessage/delta", threadId=thread, turnId=turn, itemId=message, delta=answer)
    item("completed", thread, turn, {"type": "agentMessage", "id": message, "text": answer,
                                     "phase": "final_answer"})
    end("completed")


def picture():
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    wide, tall = 40, 20
    rows = (b"\x00" + b"\xd0\x30\x30" * wide) * tall
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", wide, tall, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def told(params):
    parts = params.get("input", [])
    text = " ".join(part.get("text", "") for part in parts if part.get("type") == "text")
    pictures = sum(1 for part in parts if part.get("type") == "image")
    return text + (f" (+{pictures} pictures)" if pictures else "")


MODELS = [
    {"id": "gpt-fake-1", "model": "gpt-fake-1", "displayName": "GPT-Fake-1", "hidden": False,
     "isDefault": True, "defaultReasoningEffort": "low",
     "serviceTiers": [{"id": "priority", "name": "Fast", "description": ""},
                      {"id": "ultrafast", "name": "Ultrafast", "description": ""}],
     "supportedReasoningEfforts": [{"reasoningEffort": "low", "description": ""},
                                   {"reasoningEffort": "high", "description": ""},
                                   {"reasoningEffort": "persistent", "description": ""}]},
    {"id": "gpt-fake-2", "model": "gpt-fake-2", "displayName": "GPT-Fake-2", "hidden": False,
     "isDefault": False, "defaultReasoningEffort": "medium",
     "serviceTiers": [{"id": "priority", "name": "Fast", "description": ""}],
     "supportedReasoningEfforts": [{"reasoningEffort": "medium", "description": ""},
                                   {"reasoningEffort": "xhigh", "description": ""}]},
]


def handle(method, params):
    if method == "initialize":
        return {"userAgent": "fake-codex/0", "codexHome": home, "platformFamily": "unix",
                "platformOs": "macos"}
    if method == "account/read":
        if os.path.exists(os.path.join(os.getcwd(), ".signed-out")):
            return {"account": None, "requiresOpenaiAuth": True}
        return {"account": {"type": "chatgpt", "email": "fake@example.com", "planType": "plus"},
                "requiresOpenaiAuth": True}
    if method == "model/list":
        return {"data": MODELS, "nextCursor": None}
    if method == "thread/start":
        record = {"id": str(uuid.uuid4()), "cwd": params.get("cwd") or os.getcwd(),
                  "model": params.get("model") or "gpt-fake-1", "turns": [],
                  "tools": params.get("dynamicTools") or []}
        save(record)
        return {"thread": described(record), "model": record["model"]}
    if method in ("thread/resume", "thread/fork", "thread/turns/list"):
        record = load(params["threadId"])
        if record is None:
            raise LookupError(f"no rollout found for thread id {params['threadId']}")
        if method == "thread/turns/list":
            turns = [{"id": each["id"], "status": "completed",
                      "items": [{"type": "userMessage", "id": "u-" + m, "clientId": m,
                                 "content": []} for m in each["messages"]]}
                     for each in record["turns"]]
            if params.get("sortDirection") != "asc":
                turns.reverse()
            return {"data": turns, "nextCursor": None}
        if method == "thread/fork":
            cut = [n for n, each in enumerate(record["turns"])
                   if each["id"] == params.get("beforeTurnId")]
            record = json.loads(json.dumps(record))
            record["id"] = str(uuid.uuid4())
            record["turns"] = record["turns"][:cut[0]] if cut else record["turns"]
            save(record)
        if params.get("model"):
            record["model"] = params["model"]
        return {"thread": described(record), "model": record["model"]}
    if method == "turn/start" and told(params) == "refuse":
        raise LookupError("turn rejected")
    if method == "turn/start":
        record = load(params["threadId"])
        with changed:
            if active["turn"]:
                raise LookupError("a turn is already running")
            turn = str(uuid.uuid4())
            active.update(thread=record["id"], turn=turn, steers=[], interrupt=threading.Event(),
                          stubborn="stubborn" in told(params).split())
        later(0.01, lambda: run(record, turn, params))
        return {"turn": {"id": turn, "items": [], "status": "inProgress", "error": None}}
    if method == "turn/steer":
        if "serviceTierForTurn" in params or "serviceTier" in params:
            raise LookupError("cannot change speed while steering")
        with changed:
            if not active["turn"] or active["turn"] != params.get("expectedTurnId"):
                raise LookupError("no active turn to steer")
            thread, turn = active["thread"], active["turn"]
            active["steers"].append(told(params).strip().splitlines()[-1])
        record = load(thread)
        client = params.get("clientUserMessageId") or str(uuid.uuid4())
        record["turns"][-1]["messages"].append(client)
        save(record)
        later(0.0, lambda: user(thread, turn, client, told(params)))
        return {"turnId": turn}
    if method == "turn/interrupt":
        with changed:
            if active["turn"] == params.get("turnId"):
                active["interrupt"].set()
        return {}
    raise NotImplementedError(f"no method named {method}")


for line in sys.stdin:
    message = json.loads(line)
    if "method" not in message:
        with changed:
            answers[message.get("id")] = message
            changed.notify_all()
        continue
    if "id" not in message:
        continue
    try:
        emit({"id": message["id"], "result": handle(message["method"], message.get("params", {}))})
    except NotImplementedError as err:
        emit({"id": message["id"], "error": {"code": -32601, "message": str(err)}})
    except LookupError as err:
        emit({"id": message["id"], "error": {"code": -32600, "message": str(err)}})
