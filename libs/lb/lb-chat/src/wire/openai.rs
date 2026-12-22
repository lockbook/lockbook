//! OpenAI Responses API streaming wire for Sign in with ChatGPT.
//!
//! Targets `POST {base_url}/responses` with `stream: true`, `store: false`,
//! developer instructions (never `system`), flat function tool definitions,
//! image/PDF tool result parts, and transparent OAuth 401 refresh-and-retry.

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::{
    Call, Completion, Echo, Piece, Request, STREAM_IDLE, SendError, Served, Sse, Turn, link,
    parse_args, send_checked,
};
use crate::chatgpt;
use crate::provider::Provider;

pub const OUT_OF_ROOM: &str = "the reply ran out of room before it finished";
const REFUSED: &str = "the model declined to answer";
const INCOMPLETE: &str = "the reply stopped before it finished";

pub fn is(provider: &Provider) -> bool {
    provider.name == chatgpt::PROVIDER_NAME
}

fn reasons(provider: &Provider, req: &Request) -> bool {
    req.effort.is_some() || !provider.efforts().is_empty()
}

fn kept_reasoning(provider: &Provider, calls: &[Call]) -> Vec<Value> {
    calls
        .iter()
        .filter_map(|c| c.echo.as_ref())
        .filter(|e| e.provider == provider.name)
        .filter_map(|e| e.content.get("reasoning").and_then(Value::as_array))
        .flat_map(|items| items.iter().cloned())
        .collect()
}

fn kept_served<'a>(provider: &Provider, call: &'a Call) -> Option<&'a Value> {
    let echo = call.echo.as_ref().filter(|e| e.provider == provider.name)?;
    echo.content.get("served")
}

/// Builds an OpenAI Responses API request body compliant with Sign in with
/// ChatGPT constraints (`store: false`, `stream: true`, developer instructions,
/// no `max_output_tokens`, no `temperature`).
pub(crate) fn body(provider: &Provider, req: &Request) -> Value {
    let answered: Vec<&str> = req
        .turns
        .iter()
        .flat_map(|t| match t {
            Turn::Assistant { calls, .. } => calls.as_slice(),
            _ => &[],
        })
        .filter(|c| kept_served(provider, c).is_some())
        .map(|c| c.id.as_str())
        .collect();

    let mut input: Vec<Value> = Vec::new();
    if !req.system.is_empty() {
        input.push(json!({
            "type": "message",
            "role": "developer",
            "content": [{ "type": "input_text", "text": req.system }],
        }));
    }

    for turn in &req.turns {
        match turn {
            Turn::User(text) => {
                input.push(json!({
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": text }],
                }));
            }
            Turn::Assistant { text, calls } => {
                if reasons(provider, req) {
                    input.extend(kept_reasoning(provider, calls));
                }
                if !text.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": text }],
                    }));
                }
                for call in calls {
                    if let Some(served) = kept_served(provider, call) {
                        input.push(served.clone());
                    } else {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call.id,
                            "name": call.name,
                            "arguments": call.args.to_string(),
                        }));
                    }
                }
            }
            Turn::ToolResults(results) => {
                for r in results {
                    if answered.contains(&r.id.as_str()) {
                        continue;
                    }
                    let raw = if r.text.is_empty() { "(empty)" } else { &r.text };
                    let text = if !r.ok && !raw.to_ascii_lowercase().starts_with("error") {
                        format!("Error: {raw}")
                    } else {
                        raw.to_string()
                    };
                    let output = if r.media.is_empty() {
                        Value::String(text)
                    } else {
                        let mut parts = vec![json!({ "type": "input_text", "text": text })];
                        for media in &r.media {
                            let data_uri = format!("data:{};base64,{}", media.mime, media.data);
                            if media.is_pdf() {
                                parts.push(json!({
                                    "type": "input_file",
                                    "filename": "attachment.pdf",
                                    "file_data": data_uri,
                                }));
                            } else {
                                parts.push(json!({
                                    "type": "input_image",
                                    "image_url": data_uri,
                                }));
                            }
                        }
                        Value::Array(parts)
                    };
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": r.id,
                        "output": output,
                    }));
                }
            }
        }
    }

    let mut body = json!({
        "model": provider.model,
        "input": input,
        "stream": true,
        "store": false,
    });

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        body["tools"] = Value::Array(tools);
    }

    if reasons(provider, req) {
        let mut reasoning = json!({ "summary": "auto" });
        if let Some(effort) = req.effort.as_deref() {
            let mapped = match effort {
                "max" => "xhigh",
                "on" => "medium",
                other => other,
            };
            reasoning["effort"] = json!(mapped);
        }
        body["reasoning"] = reasoning;
        body["include"] = json!(["reasoning.encrypted_content"]);
    }

    body
}

#[derive(Deserialize)]
struct StreamEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    output_index: Option<usize>,
    #[serde(default)]
    summary_index: Option<usize>,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    delta: Option<Value>,
    #[serde(default)]
    arguments: Option<String>,
    #[serde(default)]
    item: Option<Value>,
    #[serde(default)]
    response: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
    #[serde(default)]
    message: Option<String>,
}

struct PendingCall {
    call_id: String,
    name: String,
    arguments: String,
}

pub async fn complete(
    client: &reqwest::Client, provider: &Provider, req: &Request, deltas: &UnboundedSender<Piece>,
) -> Result<Completion, String> {
    let key_spec = provider
        .api_key
        .as_deref()
        .ok_or("sign in with ChatGPT to use this model")?;
    let store_dir = chatgpt::parse_store_locator(key_spec);

    let (token, base_url) = match &store_dir {
        Some(dir) => {
            let creds = chatgpt::valid_access_token(client, dir, None, false).await?;
            let base = if provider.base_url.is_empty() {
                creds.endpoints().api_base
            } else {
                provider.base_url.clone()
            };
            (creds.access_token, base)
        }
        None => (key_spec.to_string(), provider.base_url.clone()),
    };

    let url = format!("{}/responses", base_url.trim_end_matches('/'));
    let payload = body(provider, req);
    let headers = |tok: &str| {
        vec![
            ("authorization", format!("Bearer {tok}")),
            ("accept", "text/event-stream".to_string()),
        ]
    };

    let mut resp = match send_checked(client, &url, &headers(&token), &payload).await {
        Ok(resp) => resp,
        Err(SendError::Status { status, .. })
            if status == reqwest::StatusCode::UNAUTHORIZED && store_dir.is_some() =>
        {
            let dir = store_dir.as_ref().unwrap();
            let refreshed = chatgpt::refresh_tokens(client, dir, None, Some(&token)).await?;
            send_checked(client, &url, &headers(&refreshed.access_token), &payload)
                .await
                .map_err(SendError::into_string)?
        }
        Err(err) => return Err(err.into_string()),
    };

    let mut out = Completion::default();
    let mut calls: BTreeMap<usize, PendingCall> = BTreeMap::new();
    let mut item_to_index: HashMap<String, usize> = HashMap::new();
    let mut reasoning_items: Vec<Value> = Vec::new();
    let mut thinking_key: Option<(usize, usize)> = None;
    let mut streamed_text = false;
    let mut sse = Sse::default();

    loop {
        let item = tokio::time::timeout(STREAM_IDLE, resp.chunk())
            .await
            .map_err(|_| "provider stopped responding mid-stream".to_string())?;
        let Some(bytes) = item.map_err(|e| format!("stream failed: {e}"))? else {
            break;
        };
        for payload in sse.push(&bytes) {
            if payload == "[DONE]" {
                continue;
            }
            let Ok(event) = serde_json::from_str::<StreamEvent>(&payload) else {
                continue;
            };
            match event.kind.as_str() {
                "response.output_item.added" => {
                    let Some(item) = event.item else { continue };
                    let idx = event
                        .output_index
                        .unwrap_or_else(|| calls.keys().next_back().map_or(0, |k| k + 1));
                    if let Some(item_id) = item.get("id").and_then(Value::as_str) {
                        item_to_index.insert(item_id.to_string(), idx);
                    }
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let arguments = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        calls.insert(idx, PendingCall { call_id, name, arguments });
                    }
                }
                "response.output_text.delta" => {
                    if let Some(text) = event
                        .delta
                        .as_ref()
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                    {
                        streamed_text = true;
                        out.text.push_str(text);
                        let _ = deltas.send(Piece::Text(text.to_string()));
                    }
                }
                "response.reasoning_summary_text.delta" => {
                    if let Some(text) = event
                        .delta
                        .as_ref()
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                    {
                        let key =
                            (event.output_index.unwrap_or(0), event.summary_index.unwrap_or(0));
                        let new_part = thinking_key.replace(key) != Some(key);
                        let piece = if new_part && !out.thinking.is_empty() {
                            format!("\n\n{text}")
                        } else {
                            text.to_string()
                        };
                        out.thinking.push_str(&piece);
                        let _ = deltas.send(Piece::Thinking(piece));
                    }
                }
                "response.function_call_arguments.delta" => {
                    if let Some(frag) = event.delta.as_ref().and_then(Value::as_str) {
                        let idx = resolve_index(&event, &item_to_index);
                        if let Some(call) = calls.get_mut(&idx) {
                            call.arguments.push_str(frag);
                        }
                    }
                }
                "response.function_call_arguments.done" => {
                    if let Some(args) = event.arguments.as_deref() {
                        let idx = resolve_index(&event, &item_to_index);
                        if let Some(call) = calls.get_mut(&idx) {
                            if !args.is_empty() {
                                call.arguments = args.to_string();
                            }
                        }
                    }
                }
                "response.output_item.done" => {
                    let item_id_from_item = event
                        .item
                        .as_ref()
                        .and_then(|i| i.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let idx = event
                        .output_index
                        .or_else(|| {
                            event
                                .item_id
                                .as_deref()
                                .or(item_id_from_item.as_deref())
                                .and_then(|id| item_to_index.get(id).copied())
                        })
                        .unwrap_or_else(|| calls.keys().next_back().map_or(0, |k| k + 1));
                    let Some(item) = event.item else { continue };
                    if let Some(item_id) = item_id_from_item {
                        item_to_index.insert(item_id, idx);
                    }
                    ingest_done_item(
                        &item,
                        idx,
                        provider,
                        streamed_text,
                        &mut out,
                        &mut calls,
                        &mut reasoning_items,
                        deltas,
                    );
                }
                "response.completed" | "response.incomplete" => {
                    if let Some(response) = event.response.as_ref() {
                        if response.get("status").and_then(Value::as_str) == Some("failed") {
                            let msg = extract_error_message(response.get("error"), None);
                            return Err(format!("provider error: {msg}"));
                        }
                        if let Some(cut) = incomplete_cut(response) {
                            out.cut = Some(cut);
                        }
                        if event.kind == "response.incomplete" && out.cut.is_none() {
                            out.cut = Some(INCOMPLETE);
                        }
                        // Fallback if server only included items inside `response.output`.
                        if calls.is_empty() && out.text.is_empty() {
                            if let Some(items) = response.get("output").and_then(Value::as_array) {
                                for (idx, item) in items.iter().enumerate() {
                                    ingest_done_item(
                                        item,
                                        idx,
                                        provider,
                                        streamed_text,
                                        &mut out,
                                        &mut calls,
                                        &mut reasoning_items,
                                        deltas,
                                    );
                                }
                            }
                        }
                    }
                    out.calls = finalize_calls(
                        calls,
                        reasoning_items,
                        reasons(provider, req).then_some(provider),
                    );
                    return Ok(out);
                }
                "response.failed" => {
                    let err_obj = event
                        .response
                        .as_ref()
                        .and_then(|r| r.get("error"))
                        .or(event.error.as_ref());
                    let msg = extract_error_message(err_obj, event.message.as_deref());
                    return Err(format!("provider error: {msg}"));
                }
                "error" => {
                    let msg = extract_error_message(event.error.as_ref(), event.message.as_deref());
                    return Err(format!("provider error: {msg}"));
                }
                _ => {}
            }
        }
    }

    // Stream ended before emitting `response.completed` or `response.incomplete`.
    // Never finalize or execute partially streamed tool calls on premature EOF.
    Err("provider closed stream before completing the reply".into())
}

fn resolve_index(event: &StreamEvent, item_to_index: &HashMap<String, usize>) -> usize {
    event
        .output_index
        .or_else(|| {
            event
                .item_id
                .as_deref()
                .and_then(|id| item_to_index.get(id).copied())
        })
        .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn ingest_done_item(
    item: &Value, idx: usize, provider: &Provider, streamed_text: bool, out: &mut Completion,
    calls: &mut BTreeMap<usize, PendingCall>, reasoning_items: &mut Vec<Value>,
    deltas: &UnboundedSender<Piece>,
) {
    match item.get("type").and_then(Value::as_str) {
        Some("function_call") => {
            let call_id = item
                .get("call_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args = item
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let entry = calls.entry(idx).or_insert_with(|| PendingCall {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: String::new(),
            });
            if !call_id.is_empty() {
                entry.call_id = call_id;
            }
            if !name.is_empty() {
                entry.name = name;
            }
            if !args.is_empty() {
                entry.arguments = args.to_string();
            }
        }
        Some("message") => {
            let Some(parts) = item.get("content").and_then(Value::as_array) else {
                return;
            };
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("output_text") if !streamed_text => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                out.text.push_str(text);
                                let _ = deltas.send(Piece::Text(text.to_string()));
                            }
                        }
                    }
                    Some("refusal") => {
                        out.cut = Some(REFUSED);
                    }
                    _ => {}
                }
            }
        }
        Some("reasoning") => {
            if let Some(encrypted) = item
                .get("encrypted_content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let mut kept = json!({
                    "type": "reasoning",
                    "summary": item.get("summary").cloned().unwrap_or_else(|| json!([])),
                    "encrypted_content": encrypted,
                });
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    kept["id"] = json!(id);
                }
                reasoning_items.push(kept);
            }
            if out.thinking.is_empty() {
                if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                    let text: String = summary
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if !text.is_empty() {
                        out.thinking.push_str(&text);
                        let _ = deltas.send(Piece::Thinking(text));
                    }
                }
            }
        }
        Some("web_search_call") => {
            let query = item
                .get("action")
                .and_then(|a| a.get("query"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let sources = item
                .get("action")
                .and_then(|a| a.get("sources"))
                .and_then(Value::as_array);
            let result: String = sources
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let url = s.get("url").and_then(Value::as_str)?;
                    let title = s.get("title").and_then(Value::as_str).unwrap_or_default();
                    Some(link(title, url))
                })
                .collect();
            out.served.push(Served {
                name: "web_search".into(),
                args: json!({ "query": query }),
                result,
                echo: Some(Echo {
                    provider: provider.name.clone(),
                    content: json!({ "served": item }),
                }),
            });
        }
        _ => {}
    }
}

fn incomplete_cut(response: &Value) -> Option<&'static str> {
    if response.get("status").and_then(Value::as_str) != Some("incomplete") {
        return None;
    }
    match response
        .get("incomplete_details")
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str)
    {
        Some("max_output_tokens") => Some(OUT_OF_ROOM),
        Some("content_filter") => Some(REFUSED),
        _ => Some(INCOMPLETE),
    }
}

fn extract_error_message(error: Option<&Value>, fallback: Option<&str>) -> String {
    error
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
        })
        .or(fallback)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown OpenAI Responses error")
        .to_string()
}

fn finalize_calls(
    calls: BTreeMap<usize, PendingCall>, reasoning_items: Vec<Value>, echo: Option<&Provider>,
) -> Vec<Call> {
    let mut out: Vec<Call> = calls
        .into_values()
        .map(|c| Call { id: c.call_id, name: c.name, args: parse_args(&c.arguments), echo: None })
        .collect();
    if let (Some(provider), Some(first), false) =
        (echo, out.first_mut(), reasoning_items.is_empty())
    {
        first.echo = Some(Echo {
            provider: provider.name.clone(),
            content: json!({ "reasoning": reasoning_items }),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Media, PDF, ToolResult, ToolSchema};

    fn provider() -> Provider {
        Provider {
            name: chatgpt::PROVIDER_NAME.into(),
            base_url: "https://api.openai.com/v1".into(),
            api_key: Some("tok".into()),
            model: "gpt-5.4".into(),
            effort: Some("high".into()),
            listed: Some(crate::ModelInfo {
                id: "gpt-5.4".into(),
                window: Some(272_000),
                output: None,
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                sees: true,
            }),
        }
    }

    #[test]
    fn request_body_obeys_siwc_constraints_and_maps_media() {
        let req = Request {
            system: "You are Lockbook's assistant.".into(),
            turns: vec![
                Turn::User("Check the receipt".into()),
                Turn::Assistant {
                    text: "Reading it.".into(),
                    calls: vec![Call {
                        id: "call_1".into(),
                        name: "read".into(),
                        args: json!({ "path": "/receipt.png" }),
                        echo: None,
                    }],
                },
                Turn::ToolResults(vec![ToolResult {
                    id: "call_1".into(),
                    text: "loaded".into(),
                    ok: true,
                    media: vec![
                        Media { mime: "image/png".into(), data: "AAAA".into() },
                        Media { mime: PDF.into(), data: "BBBB".into() },
                    ],
                }]),
            ],
            tools: vec![ToolSchema {
                name: "read".into(),
                description: "Read a note".into(),
                parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
            }],
            effort: Some("high".into()),
        };

        let sent = body(&provider(), &req);
        assert_eq!(sent["model"], "gpt-5.4");
        assert_eq!(sent["stream"], true);
        assert_eq!(sent["store"], false);
        assert!(sent.get("max_output_tokens").is_none());
        assert!(sent.get("temperature").is_none());
        assert_eq!(sent["input"][0]["role"], "developer");
        assert_eq!(sent["input"][1]["role"], "user");
        assert_eq!(sent["input"][2]["role"], "assistant");
        assert_eq!(sent["input"][3]["type"], "function_call");
        assert_eq!(sent["input"][3]["call_id"], "call_1");
        assert_eq!(sent["input"][4]["type"], "function_call_output");
        assert_eq!(sent["input"][4]["output"][0]["type"], "input_text");
        assert_eq!(sent["input"][4]["output"][1]["type"], "input_image");
        assert_eq!(sent["input"][4]["output"][1]["image_url"], "data:image/png;base64,AAAA");
        assert_eq!(sent["input"][4]["output"][2]["type"], "input_file");
        assert_eq!(sent["input"][4]["output"][2]["file_data"], "data:application/pdf;base64,BBBB");
        assert_eq!(sent["tools"][0]["type"], "function");
        assert_eq!(sent["tools"][0]["name"], "read");
        assert_eq!(sent["reasoning"]["effort"], "high");
        assert_eq!(sent["include"], json!(["reasoning.encrypted_content"]));
    }
}
