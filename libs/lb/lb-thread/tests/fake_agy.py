#!/usr/bin/env python3

import base64
import http.client
import json
import os
import re
import struct
import sys
import tempfile
import threading
import time
import urllib.parse
import uuid
import zlib

home = os.path.join(tempfile.gettempdir(), "fake-agy-sessions")
os.makedirs(home, exist_ok=True)

full_access = "--dangerously-skip-permissions" in sys.argv[1:]

printing = threading.Lock()
changed = threading.Condition()
answers = {}
records = {}
mcp_state = {"http": None, "lock": threading.Lock(), "next_id": 1}
active = {"session": None, "cancel": threading.Event(), "stubborn": False}
asked = {"next": 1000}


def emit(message):
    with printing:
        print(json.dumps(message), flush=True)


def notify(method, params):
    emit({"jsonrpc": "2.0", "method": method, "params": params})


def respond(req_id, result):
    emit({"jsonrpc": "2.0", "id": req_id, "result": result})


def respond_error(req_id, code, message):
    emit({"jsonrpc": "2.0", "id": req_id, "error": {"code": code, "message": message}})


def kept(session_id):
    return os.path.join(home, session_id + ".json")


def load(session_id):
    if session_id not in records and os.path.exists(kept(session_id)):
        with open(kept(session_id)) as f:
            records[session_id] = json.load(f)
    return records.get(session_id)


def save(record):
    records[record["id"]] = record
    with open(kept(record["id"]), "w") as f:
        json.dump(record, f)


def close_mcp():
    with mcp_state["lock"]:
        if mcp_state["http"] is not None:
            mcp_state["http"].close()
            mcp_state["http"] = None


def start_mcp(servers):
    close_mcp()
    if not servers:
        return
    spec, = servers
    assert spec["name"] == "lockbook" and spec["type"] == "http"
    assert "command" not in spec and "args" not in spec
    url = urllib.parse.urlsplit(spec["url"])
    assert url.scheme == "http" and url.hostname == "127.0.0.1" and url.port
    assert url.path == "/mcp" and not url.query
    headers = {h["name"].lower(): h["value"] for h in spec["headers"]}
    assert headers["authorization"].startswith("Bearer ")
    headers["content-type"] = "application/json"
    headers["accept"] = "application/json, text/event-stream"
    with mcp_state["lock"]:
        mcp_state["http"] = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
        mcp_state["headers"] = headers
        mcp_state["next_id"] = 1
    init = mcp_call("initialize", {
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "fake-agy", "version": "1.0"},
    })
    headers["mcp-protocol-version"] = init["result"]["protocolVersion"]
    mcp_call("notifications/initialized", {})
    tools = mcp_call("tools/list", {})["result"]["tools"]
    assert any(t["name"] in ("run_script", "read") for t in tools)


def mcp_call(method, params):
    with mcp_state["lock"]:
        conn = mcp_state["http"]
        if conn is None:
            return {"error": {"message": "no mcp server attached"}}
        req = {"jsonrpc": "2.0", "method": method, "params": params}
        if not method.startswith("notifications/"):
            req["id"] = mcp_state["next_id"]
            mcp_state["next_id"] += 1
        conn.request("POST", "/mcp", json.dumps(req), mcp_state["headers"])
        response = conn.getresponse()
        body = response.read()
        if "id" not in req:
            assert response.status == 202 and not body
            return
        assert response.status == 200
        reply = json.loads(body)
        assert reply["id"] == req["id"]
        return reply


def session_payload(record):
    return {
        "sessionId": record["id"],
        "models": {
            "currentModelId": f"{record['model']}-{record['effort']}",
            "availableModels": [
                {"modelId": "gemini-fake-1-low", "name": "Gemini Fake 1 (Low)"},
                {"modelId": "gemini-fake-1-high", "name": "Gemini Fake 1 (High)"},
                {"modelId": "gemini-fake-2-medium", "name": "Gemini Fake 2 (Medium)"},
            ],
        },
        "modes": {
            "currentModeId": record["mode"],
            "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "auto", "name": "Auto"},
                {"id": "accept-edits", "name": "Accept edits"},
            ],
        },
        "configOptions": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": record["model"],
                "options": [
                    {"value": "gemini-fake-1", "name": "Gemini Fake 1"},
                    {"value": "gemini-fake-2", "name": "Gemini Fake 2"},
                ],
            },
            {
                "id": "thought_level",
                "name": "Thought level",
                "category": "thought_level",
                "type": "select",
                "currentValue": record["effort"],
                "options": [
                    {"value": "low", "name": "Low"},
                    {"value": "high", "name": "High"},
                ],
            },
        ],
    }


def ask_permission(session_id, tool_call):
    with changed:
        asked["next"] += 1
        req_id = asked["next"]
    emit({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "session/request_permission",
        "params": {
            "sessionId": session_id,
            "toolCall": tool_call,
            "options": [
                {"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"},
            ],
        },
    })
    with changed:
        while req_id not in answers:
            changed.wait()
        return answers.pop(req_id)


def update(session_id, body):
    notify("session/update", {"sessionId": session_id, "update": body})


def picture():
    """A 2x1 red PNG, base64-encoded."""
    def chunk(tag, data):
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", 2, 1, 8, 2, 0, 0, 0)
    raw = b"\x00\xff\x00\x00\xff\x00\x00"
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
    return base64.b64encode(png).decode("ascii")


def extract_prompt(params):
    blocks = params.get("prompt", [])
    texts = []
    images = 0
    for block in blocks:
        if block.get("type") == "text":
            texts.append(block.get("text", ""))
        elif block.get("type") == "image":
            images += 1
    return "\n".join(texts), images


def cancelled():
    return active["cancel"].is_set() and not active["stubborn"]


def run_prompt(req_id, record, params):
    session_id = record["id"]
    text, image_count = extract_prompt(params)
    words = text.split()
    earlier = len(record["turns"])
    turn_idx = earlier + 1

    if "fail" in words:
        with changed:
            active["session"] = None
        respond_error(req_id, -32001, "it went wrong")
        return

    update(session_id, {
        "sessionUpdate": "agent_thought_chunk",
        "content": {"type": "text", "text": "hm"},
    })

    if "plan" in words:
        update(session_id, {
            "sessionUpdate": "plan",
            "entries": [
                {"content": "look", "status": "completed"},
                {"content": "answer", "status": "in_progress"},
            ],
        })

    call_id = f"c-{turn_idx}"
    script = "echo first\necho second" if "multiline" in words else "git status --short"
    if "long" in words:
        script = "echo " + "word " * 100 + "end of command"
    cmd_call = {
        "toolCallId": call_id,
        "name": "run_command",
        "kind": "execute",
        "title": script.splitlines()[0],
        "status": "in_progress",
        "rawInput": {"CommandLine": script},
    }
    update(session_id, {"sessionUpdate": "tool_call", **cmd_call})

    decided = None
    if "approve" in words:
        ans = ask_permission(session_id, cmd_call)
        outcome = ans.get("result", {}).get("outcome", {})
        if outcome.get("outcome") == "cancelled":
            decided = "cancelled"
        else:
            decided = outcome.get("optionId")

    waits = re.search(r"sleep:(\d+)", text)
    until = time.time() + (int(waits.group(1)) / 1000.0 if waits else 0.0)
    while time.time() < until:
        if cancelled():
            with open(os.path.join(home, session_id + ".cancelled"), "w") as f:
                f.write("cancelled")
            update(session_id, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": call_id,
                "name": "run_command",
                "status": "failed",
                "rawOutput": {"exit_code": 130, "output": ""},
            })
            with changed:
                active["session"] = None
            respond(req_id, {"stopReason": "cancelled"})
            return
        time.sleep(0.01)

    if decided == "reject_once":
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": call_id,
            "name": "run_command",
            "status": "failed",
            "rawOutput": {"error": "declined"},
        })
    elif decided == "cancelled":
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": call_id,
            "name": "run_command",
            "status": "failed",
            "rawOutput": {"error": "cancelled"},
        })
        with changed:
            active["session"] = None
        respond(req_id, {"stopReason": "cancelled"})
        return
    else:
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": call_id,
            "name": "run_command",
            "status": "completed",
            "rawOutput": {"exit_code": 0, "output": "notes.txt\n"},
        })

    if "edit" in words:
        edit_id = f"e-{turn_idx}"
        path = os.path.join(record["cwd"], "notes.txt")
        update(session_id, {
            "sessionUpdate": "tool_call",
            "toolCallId": edit_id,
            "name": "edit_file",
            "kind": "edit",
            "status": "in_progress",
            "rawInput": {"Path": path},
        })
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": edit_id,
            "name": "edit_file",
            "status": "completed",
            "content": [{
                "type": "diff",
                "path": path,
                "oldText": "one\ntwo\n",
                "newText": "one\n2\n",
            }],
        })

    if "shot" in words:
        shot_id = f"s-{turn_idx}"
        update(session_id, {
            "sessionUpdate": "tool_call",
            "toolCallId": shot_id,
            "name": "read_file",
            "kind": "read",
            "status": "in_progress",
            "rawInput": {"Path": os.path.join(record["cwd"], "shot.png")},
        })
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": shot_id,
            "name": "read_file",
            "status": "completed",
            "content": [{
                "type": "content",
                "content": {"type": "image", "mimeType": "image/png", "data": picture()},
            }],
        })

    sub_match = re.search(r"subagent:(\d+)", text)
    if sub_match:
        delay_ms = int(sub_match.group(1))
        sub_call_id = f"sub-{turn_idx}"
        conv_id = f"sub-conv-{turn_idx}"
        update(session_id, {
            "sessionUpdate": "tool_call",
            "toolCallId": sub_call_id,
            "name": "invoke_subagent",
            "kind": "other",
            "title": "Background Researcher",
            "status": "in_progress",
            "rawInput": {
                "TypeName": "research",
                "Role": "Background Researcher",
                "Prompt": "Investigate asynchronously",
            },
        })
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": sub_call_id,
            "name": "invoke_subagent",
            "status": "completed",
            "rawOutput": {"conversationId": conv_id},
            "content": [{
                "type": "text",
                "text": f"Subagent launched with conversationId: {conv_id}",
            }],
        })

        def finish_subagent(sid=session_id, cid=conv_id, ms=delay_ms):
            time.sleep(ms / 1000.0)
            update(sid, {
                "sessionUpdate": "user_message_chunk",
                "content": {
                    "type": "text",
                    "text": f"[Message] sender={cid} content=Finished research.",
                },
            })

        threading.Thread(target=finish_subagent, daemon=True).start()

    kill_sub = re.search(r"kill-subagent:([^\s]+)", text)
    if kill_sub:
        target_cid = kill_sub.group(1)
        kill_call_id = f"ksub-{turn_idx}"
        update(session_id, {
            "sessionUpdate": "tool_call",
            "toolCallId": kill_call_id,
            "name": "manage_subagents",
            "kind": "other",
            "title": "Kill subagent",
            "status": "in_progress",
            "rawInput": {"Action": "kill", "ConversationIds": [target_cid]},
        })
        update(session_id, {
            "sessionUpdate": "tool_call_update",
            "toolCallId": kill_call_id,
            "name": "manage_subagents",
            "status": "completed",
            "rawOutput": {"output": f"Killed {target_cid}"},
        })

    said = text.strip().splitlines()[-1] if text.strip() else ""
    history = " with a record" if "<thread-history>" in text else ""
    answer = f"heard {earlier} earlier{history}: {said}"

    if said == "settings":
        answer = f"{record['model']} {record['effort']} {record['mode']} {'full' if full_access else 'normal'}"
    elif said == "images":
        answer = f"saw {image_count} images"
    elif decided:
        answer = f"{decided}: {answer}"

    lb_match = re.search(r"(lockbook|mcp-direct):(\w+):([^\s:]+)(?::(.*))?", text)
    if lb_match:
        kind_call, tool, path, body_content = lb_match.groups()
        mcp_args = {"path": path}
        if tool == "create":
            mcp_args["text"] = body_content or "created via mcp"
        elif tool == "request_access":
            mcp_args = {"path": path, "reason": "need to check", "write": body_content == "write"}

        mcp_call_id = f"m-{turn_idx}"
        tool_obj = {
            "toolCallId": mcp_call_id,
            "name": f"mcp_lockbook_{tool}",
            "kind": "other",
            "title": path,
            "status": "in_progress",
            "rawInput": mcp_args,
        }
        update(session_id, {"sessionUpdate": "tool_call", **tool_obj})

        allow = True
        if kind_call == "lockbook":
            perm = ask_permission(session_id, tool_obj)
            chosen = perm.get("result", {}).get("outcome", {}).get("optionId")
            allow = chosen == "allow_once"

        if not allow:
            update(session_id, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": mcp_call_id,
                "name": f"mcp_lockbook_{tool}",
                "status": "failed",
                "rawOutput": {"error": "denied"},
            })
            answer = f"denied: {tool} {path}"
        else:
            resp = mcp_call("tools/call", {"name": tool, "arguments": mcp_args})
            result = resp.get("result", {})
            is_err = bool(result.get("isError")) or ("error" in resp)
            texts = [c.get("text", "") for c in result.get("content", []) if c.get("type") == "text"]
            joined = "\n".join(texts)
            if "error" in resp and not joined:
                joined = resp["error"].get("message", "error")
            update(session_id, {
                "sessionUpdate": "tool_call_update",
                "toolCallId": mcp_call_id,
                "name": f"mcp_lockbook_{tool}",
                "status": "failed" if is_err else "completed",
                "rawOutput": {"output": joined} if not is_err else {"error": joined},
            })
            answer = f"lockbook {'error' if is_err else 'said'}: {joined}"

    update(session_id, {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": answer},
    })

    record["turns"].append({"prompt": text})
    save(record)
    with changed:
        active["session"] = None
    respond(req_id, {"stopReason": "end_turn"})


def main():
    try:
        for raw in sys.stdin:
            raw = raw.strip()
            if not raw:
                continue
            try:
                msg = json.loads(raw)
            except json.JSONDecodeError:
                continue

            if "method" not in msg and "id" in msg:
                with changed:
                    answers[msg["id"]] = msg
                    changed.notify_all()
                continue

            method = msg.get("method")
            req_id = msg.get("id")
            params = msg.get("params") or {}

            if method == "initialize":
                respond(req_id, {
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": True,
                        "mcpCapabilities": {"http": os.path.basename(os.getcwd()) != "no-http"},
                        "promptCapabilities": {"image": True},
                        "sessionCapabilities": {"resume": {}, "close": {}},
                    },
                    "agentInfo": {"name": "fake-agy", "version": "1.0.0"},
                })
            elif method == "session/new":
                cwd = params.get("cwd", os.getcwd())
                if os.environ.get("FAKE_AGY_UNAUTHED") == "1" or cwd.endswith("/unauthed"):
                    respond_error(req_id, -32000, "Authentication required")
                    continue
                if os.path.basename(cwd) == "echo-config":
                    respond_error(req_id, -32602, json.dumps(params["mcpServers"]))
                    continue
                session_id = str(uuid.uuid4())
                record = {
                    "id": session_id,
                    "cwd": cwd,
                    "model": "gemini-fake-1",
                    "effort": "high",
                    "mode": "default",
                    "turns": [],
                }
                save(record)
                start_mcp(params.get("mcpServers") or [])
                respond(req_id, session_payload(record))
            elif method == "session/resume":
                session_id = params.get("sessionId", "")
                record = load(session_id)
                if record is None:
                    respond_error(req_id, -32002, f"no such session {session_id}")
                    continue
                start_mcp(params.get("mcpServers") or [])
                respond(req_id, session_payload(record))
            elif method == "session/set_config_option":
                session_id = params.get("sessionId", "")
                record = load(session_id)
                if record is None:
                    respond_error(req_id, -32002, "no such session")
                    continue
                cid = params.get("configId")
                val = params.get("value")
                if cid == "model" and val:
                    record["model"] = val
                elif cid == "thought_level" and val:
                    record["effort"] = val
                save(record)
                payload = session_payload(record)
                update(session_id, {
                    "sessionUpdate": "config_option_update",
                    "configOptions": payload["configOptions"],
                })
                respond(req_id, {"configOptions": payload["configOptions"]})
            elif method == "session/set_mode":
                session_id = params.get("sessionId", "")
                record = load(session_id)
                if record is None:
                    respond_error(req_id, -32002, "no such session")
                    continue
                if params.get("modeId"):
                    record["mode"] = params["modeId"]
                    save(record)
                respond(req_id, {})
            elif method == "session/close":
                close_mcp()
                if req_id is not None:
                    respond(req_id, {})
            elif method == "session/cancel":
                active["cancel"].set()
            elif method == "session/prompt":
                session_id = params.get("sessionId", "")
                record = load(session_id)
                if record is None:
                    respond_error(req_id, -32002, "no such session")
                    continue
                text, _ = extract_prompt(params)
                with changed:
                    active["session"] = session_id
                    active["cancel"].clear()
                    active["stubborn"] = "stubborn" in text.split()
                t = threading.Thread(target=run_prompt, args=(req_id, record, params), daemon=True)
                t.start()
            else:
                if req_id is not None:
                    respond_error(req_id, -32601, f"method not found: {method}")
    finally:
        close_mcp()


if __name__ == "__main__":
    main()
