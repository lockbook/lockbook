use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::anthropic::OUT_OF_ROOM;
use super::{Call, Completion, Echo, Piece, Request, STREAM_IDLE, Sse, Turn, parse_args, unsent};
use crate::chatgpt::{self, USAGE};
use crate::provider::Provider;

const NAMESPACE: &str = "lockbook";
const ABOUT: &str = "Tools that read and change the user's Lockbook notes.";
const ATTEMPTS: u32 = 3;
const REFUSED: &str = "the model declined to answer";
const UNFINISHED: &str = "ChatGPT's reply ended before it finished";
const LIMIT: &str = "subscription_sharing_usage_limit_exceeded";

static UNSEARCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Ask {
    Full,
    Unsearched,
    Bare,
}

#[derive(Serialize, Deserialize)]
struct Thought {
    after_text: bool,
    calls_before: usize,
    item: Value,
}

impl Thought {
    fn of(provider: &Provider, calls: &[Call]) -> Vec<Thought> {
        let model = chatgpt::slug(&provider.model);
        calls
            .iter()
            .filter_map(|call| call.echo.as_ref())
            .filter(|echo| echo.provider == provider.name && echo.content["model"] == model)
            .filter_map(|echo| serde_json::from_value(echo.content["items"].clone()).ok())
            .flat_map(|thoughts: Vec<Thought>| thoughts)
            .collect()
    }
}

pub(crate) fn refused(status: reqwest::StatusCode, body: &str, request: Option<&str>) -> String {
    let said: Value = serde_json::from_str(body).unwrap_or_default();
    let detail = failure(&said).unwrap_or_else(|| body.trim().chars().take(500).collect());
    let words: Vec<&str> = detail
        .split(' ')
        .map(|word| if word.starts_with("eyJ") { "…" } else { word })
        .collect();
    let detail = words.join(" ");
    let request = request.map(|id| format!(" (request {id})"));
    let request = request.unwrap_or_default();
    if detail.is_empty() {
        format!("{status}{request}")
    } else {
        format!("{status}: {detail}{request}")
    }
}

fn failure(said: &Value) -> Option<String> {
    let error = &said["error"];
    let code = error["code"].as_str().or(said["code"].as_str());
    let message = error["message"].as_str().or(said["message"].as_str());
    let message = message.or(said["detail"].as_str()).or(error.as_str());
    let param = error["param"].as_str().or(said["param"].as_str());
    let mut detail = match (message, code) {
        (Some(message), Some(code)) => format!("{message} ({code})"),
        (Some(only), None) | (None, Some(only)) => only.to_string(),
        (None, None) => return None,
    };
    if let Some(param) = param {
        detail.push_str(&format!(" at {param}"));
    }
    if code == Some(LIMIT) {
        detail.push_str(&format!(". Manage usage at {USAGE}"));
    }
    Some(detail)
}

pub(super) fn body(provider: &Provider, req: &Request, ask: Ask) -> Value {
    let bare = ask == Ask::Bare;
    let mut input: Vec<Value> = Vec::new();
    for turn in &req.turns {
        match turn {
            Turn::User(text) => input.push(json!({ "role": "user", "content": text })),
            Turn::Assistant { text, calls } => {
                let thoughts = match bare {
                    true => Vec::new(),
                    false => Thought::of(provider, calls),
                };
                let at = |after_text: Option<bool>, calls_before: usize| {
                    thoughts
                        .iter()
                        .filter(move |t| t.calls_before == calls_before)
                        .filter(move |t| after_text.is_none_or(|after| after == t.after_text))
                        .map(|t| t.item.clone())
                };
                input.extend(at(Some(false), 0));
                if !text.is_empty() {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                input.extend(at(Some(true), 0));
                for (n, call) in calls.iter().enumerate() {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "namespace": NAMESPACE,
                        "name": call.name,
                        "arguments": call.args.to_string(),
                    }));
                    input.extend(at(None, n + 1));
                }
            }
            Turn::ToolResults(results) => {
                for result in results {
                    let text = if result.text.is_empty() { "(empty)" } else { &result.text };
                    let seen = result.media.iter().map(|media| {
                        let data = format!("data:{};base64,{}", media.mime, media.data);
                        match media.is_pdf() {
                            true => json!({
                                "type": "input_file",
                                "filename": "read.pdf",
                                "file_data": data,
                            }),
                            false => json!({ "type": "input_image", "image_url": data }),
                        }
                    });
                    let output = match bare || result.media.is_empty() {
                        true => json!(text),
                        false => [json!({ "type": "input_text", "text": text })]
                            .into_iter()
                            .chain(seen)
                            .collect(),
                    };
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": result.id,
                        "output": output,
                    }));
                }
            }
        }
    }

    let mut body = json!({
        "model": chatgpt::slug(&provider.model),
        "input": input,
        "store": false,
        "stream": true,
    });
    if !req.system.is_empty() {
        body["instructions"] = json!(req.system);
    }
    let own: Vec<Value> = req
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
                "strict": false,
            })
        })
        .collect();
    let own = json!({ "type": "namespace", "name": NAMESPACE, "description": ABOUT, "tools": own });
    let own = (!req.tools.is_empty()).then_some(own);
    let search = (ask == Ask::Full).then(|| json!({ "type": "web_search" }));
    let tools: Vec<Value> = own.into_iter().chain(search).collect();
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if !bare {
        body["include"] = json!(["reasoning.encrypted_content"]);
        body["reasoning"] = json!({ "summary": "auto" });
        if let Some(effort) = &req.effort {
            body["reasoning"]["effort"] = json!(effort);
        }
    }
    body
}

async fn ask(
    client: &reqwest::Client, url: &str, token: &str, body: &Value,
) -> Result<reqwest::Response, (Option<u16>, String)> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let again = attempts < ATTEMPTS;
        let wait = Duration::from_millis(700 * attempts as u64);
        let sent = client.post(url).bearer_auth(token).json(body).send().await;
        let resp = match sent {
            Ok(resp) => resp,
            Err(err) if again && (err.is_request() || err.is_connect()) => {
                tokio::time::sleep(wait).await;
                continue;
            }
            Err(err) => return Err((None, unsent(err))),
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        if status.is_server_error() && again {
            tokio::time::sleep(wait).await;
            continue;
        }
        let request = resp.headers().get("x-request-id");
        let request = request.and_then(|id| id.to_str().ok()).map(str::to_string);
        let text = resp.text().await.unwrap_or_default();
        return Err((Some(status.as_u16()), refused(status, &text, request.as_deref())));
    }
}

pub async fn complete(
    client: &reqwest::Client, provider: &Provider, req: &Request, deltas: &UnboundedSender<Piece>,
) -> Result<Completion, String> {
    let token = provider
        .api_key
        .as_deref()
        .ok_or("Continue with ChatGPT to use its models.")?;
    let url = format!("{}/responses", provider.base_url);
    let mut out = Completion::default();
    let mut asking = match UNSEARCHED.lock().unwrap().contains(&provider.model) {
        true => Ask::Unsearched,
        false => Ask::Full,
    };
    let mut resp = match ask(client, &url, token, &body(provider, req, asking)).await {
        Err((Some(400), why)) => {
            let search = format!("tools[{}]", usize::from(!req.tools.is_empty()));
            let search = why.contains(&search) || why.contains("web_search");
            let without = match asking == Ask::Full && search {
                true => {
                    UNSEARCHED.lock().unwrap().push(provider.model.clone());
                    asking = Ask::Unsearched;
                    "web search"
                }
                false => {
                    asking = Ask::Bare;
                    "thinking, pictures or web search"
                }
            };
            tracing::warn!(%why, without, "ChatGPT refused a request; asking again with less");
            let note = format!(
                "ChatGPT refused the request: {why}. This reply was asked for again without \
                 {without}."
            );
            think(&mut out, deltas, note);
            let asked = ask(client, &url, token, &body(provider, req, asking)).await;
            asked.map_err(|(_, why)| why)?
        }
        Err((Some(401), why)) => {
            chatgpt::reject(token);
            return Err(format!("{why}. Send again to renew your ChatGPT sign-in."));
        }
        asked => asked.map_err(|(_, why)| why)?,
    };

    let mut thoughts: Vec<Thought> = Vec::new();
    let mut streamed = false;
    let mut sse = Sse::default();
    loop {
        let item = tokio::time::timeout(STREAM_IDLE, resp.chunk())
            .await
            .map_err(|_| "ChatGPT stopped responding mid-stream".to_string())?;
        let Some(bytes) = item.map_err(|e| format!("stream failed: {e}"))? else { break };
        for payload in sse.push(&bytes) {
            let Ok(event) = serde_json::from_str::<Value>(&payload) else { continue };
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            match event["type"].as_str().unwrap_or_default() {
                "response.output_item.added" if event["item"]["type"] == "message" => {
                    streamed = false;
                    if !out.text.is_empty() {
                        out.text.push_str("\n\n");
                        let _ = deltas.send(Piece::Text("\n\n".into()));
                    }
                }
                "response.output_text.delta" | "response.refusal.delta" => {
                    let more = text(&event["delta"]);
                    if !more.is_empty() {
                        streamed = true;
                        out.text.push_str(&more);
                        let _ = deltas.send(Piece::Text(more));
                    }
                }
                "response.reasoning_summary_part.added" => think(&mut out, deltas, String::new()),
                "response.reasoning_summary_text.delta" => {
                    let more = text(&event["delta"]);
                    if !more.is_empty() {
                        out.thinking.push_str(&more);
                        let _ = deltas.send(Piece::Thinking(more));
                    }
                }
                "response.output_item.done" => {
                    let item = &event["item"];
                    match item["type"].as_str().unwrap_or_default() {
                        "function_call" => out.calls.push(Call {
                            id: text(&item["call_id"]),
                            name: text(&item["name"]),
                            args: parse_args(item["arguments"].as_str().unwrap_or_default()),
                            echo: None,
                        }),
                        "reasoning" if item["encrypted_content"].is_string() => {
                            thoughts.push(Thought {
                                after_text: !out.text.is_empty(),
                                calls_before: out.calls.len(),
                                item: json!({
                                    "type": "reasoning",
                                    "id": item["id"],
                                    "summary": item["summary"],
                                    "encrypted_content": item["encrypted_content"],
                                }),
                            });
                        }
                        "web_search_call" => {
                            let action = &item["action"];
                            let sought = match (action["query"].as_str(), action["url"].as_str()) {
                                (Some(query), _) => format!("Searched the web: {query}"),
                                (None, Some(url)) => format!("Read {url}"),
                                (None, None) => "Searched the web".to_string(),
                            };
                            think(&mut out, deltas, sought);
                            thoughts.push(Thought {
                                after_text: !out.text.is_empty(),
                                calls_before: out.calls.len(),
                                item: item.clone(),
                            });
                        }
                        "message" if !streamed => {
                            let parts = item["content"].as_array().into_iter().flatten();
                            let said: String = parts
                                .map(|part| text(&part["text"]) + &text(&part["refusal"]))
                                .collect();
                            if !said.is_empty() {
                                out.text.push_str(&said);
                                let _ = deltas.send(Piece::Text(said));
                            }
                        }
                        _ => {}
                    }
                }
                "response.completed" => {
                    let model = chatgpt::slug(&provider.model);
                    if let (Some(first), false, false) =
                        (out.calls.first_mut(), thoughts.is_empty(), asking == Ask::Bare)
                    {
                        let content = json!({ "model": model, "items": thoughts });
                        first.echo = Some(Echo { provider: provider.name.clone(), content });
                    }
                    return Ok(out);
                }
                "response.incomplete" => {
                    let why = &event["response"]["incomplete_details"]["reason"];
                    out.cut = Some(if why == "content_filter" { REFUSED } else { OUT_OF_ROOM });
                    out.calls.clear();
                    return Ok(out);
                }
                "response.failed" => {
                    let why = failure(&event["response"]).unwrap_or_else(|| "it failed".into());
                    return Err(format!("ChatGPT couldn't answer: {why}"));
                }
                "error" => {
                    let why = failure(&event).unwrap_or_else(|| "it failed".into());
                    return Err(format!("ChatGPT couldn't answer: {why}"));
                }
                _ => {}
            }
        }
    }
    Err(UNFINISHED.into())
}

fn think(out: &mut Completion, deltas: &UnboundedSender<Piece>, text: String) {
    let gap = if out.thinking.is_empty() { "" } else { "\n\n" };
    let more = format!("{gap}{text}");
    if !more.is_empty() {
        out.thinking.push_str(&more);
        let _ = deltas.send(Piece::Thinking(more));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Media, ToolResult, ToolSchema};
    use super::*;
    use crate::mock;

    fn provider(base_url: &str) -> Provider {
        Provider {
            name: chatgpt::NAME.into(),
            model: "chatgpt:gpt-test".into(),
            ..Provider::at(base_url, "")
        }
    }

    fn run(base_url: &str, req: Request) -> (Result<Completion, String>, Vec<Piece>) {
        run_as(&provider(base_url), req)
    }

    fn run_as(provider: &Provider, req: Request) -> (Result<Completion, String>, Vec<Piece>) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let client = lb_rs::io::network::client_builder()
            .build()
            .unwrap_or_default();
        let result = rt.block_on(complete(&client, provider, &req, &tx));
        let mut deltas = Vec::new();
        while let Ok(delta) = rx.try_recv() {
            deltas.push(delta);
        }
        (result, deltas)
    }

    fn asked() -> Request {
        Request {
            system: "sys".into(),
            turns: vec![Turn::User("hi".into())],
            tools: vec![ToolSchema {
                name: "read".into(),
                description: "Read a note.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            }],
            effort: Some("high".into()),
        }
    }

    fn refusal(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nx-request-id: req_1\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn text(value: &Value) -> String {
        value.as_str().unwrap_or_default().to_string()
    }

    fn reply() -> String {
        let thought = json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{ "type": "summary_text", "text": "Plan." }],
            "encrypted_content": "SEALED",
            "status": "completed",
        });
        let call = json!({
            "type": "function_call",
            "id": "fc_1",
            "call_id": "call_1",
            "namespace": "lockbook",
            "name": "read",
            "arguments": "{\"path\":\"/a\"}",
        });
        mock::sse(&[
            json!({ "type": "response.created", "response": {} }),
            json!({ "type": "response.output_item.added", "item": { "type": "reasoning" } }),
            json!({ "type": "response.reasoning_summary_part.added", "summary_index": 0 }),
            json!({ "type": "response.reasoning_summary_text.delta", "delta": "Plan." }),
            json!({ "type": "response.output_item.done", "item": thought }),
            json!({ "type": "response.output_item.added", "item": { "type": "message" } }),
            json!({ "type": "response.output_text.delta", "delta": "Look" }),
            json!({ "type": "response.output_text.delta", "delta": "ing." }),
            json!({ "type": "response.output_item.done", "item": { "type": "message" } }),
            json!({ "type": "response.output_item.done", "item": call }),
            json!({ "type": "response.completed", "response": {} }),
        ])
    }

    #[test]
    fn a_reply_streams_what_it_thought_said_and_called() {
        let (url, sent) = mock::serve(vec![reply()]);
        let (result, pieces) = run(&url, asked());
        let reply = result.unwrap();
        assert_eq!((reply.thinking.as_str(), reply.text.as_str()), ("Plan.", "Looking."));
        assert_eq!(pieces[0], Piece::Thinking("Plan.".into()));
        assert_eq!(pieces[1..], [Piece::Text("Look".into()), Piece::Text("ing.".into())]);
        let call = &reply.calls[0];
        assert_eq!((call.id.as_str(), call.name.as_str()), ("call_1", "read"));
        assert_eq!(call.args, json!({ "path": "/a" }));

        let sent: Value = serde_json::from_str(&sent.recv().unwrap()).unwrap();
        assert_eq!((&sent["model"], &sent["instructions"]), (&json!("gpt-test"), &json!("sys")));
        assert_eq!((&sent["store"], &sent["stream"]), (&json!(false), &json!(true)));
        assert_eq!(sent["input"], json!([{ "role": "user", "content": "hi" }]));
        assert_eq!(sent["reasoning"], json!({ "summary": "auto", "effort": "high" }));
        assert_eq!(sent["include"], json!(["reasoning.encrypted_content"]));
        let space = &sent["tools"][0];
        assert_eq!((&space["type"], &space["name"]), (&json!("namespace"), &json!("lockbook")));
        assert_eq!(space["tools"][0]["name"], "read");
        assert_eq!(space["tools"][0]["strict"], false);
        for unsupported in ["max_output_tokens", "temperature", "previous_response_id", "user"] {
            assert!(sent.get(unsupported).is_none(), "{unsupported}");
        }
    }

    #[test]
    fn a_call_goes_back_with_its_thinking_and_its_result() {
        let (url, _sent) = mock::serve(vec![reply()]);
        let reply = run(&url, asked()).0.unwrap();
        let picture = Media { mime: "image/png".into(), data: "AAAA".into() };
        let result =
            ToolResult { id: "call_1".into(), text: "a note".into(), ok: true, media: vec![] };
        let seen = ToolResult { media: vec![picture], ..result.clone() };
        let mut req = asked();
        req.turns
            .push(Turn::Assistant { text: reply.text.clone(), calls: reply.calls.clone() });
        req.turns.push(Turn::ToolResults(vec![result]));

        let again = body(&provider(&url), &req, Ask::Full);
        let kinds: Vec<&str> = again["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["type"].as_str().unwrap_or("message"))
            .collect();
        assert_eq!(
            kinds,
            ["message", "reasoning", "message", "function_call", "function_call_output"]
        );
        let thought = &again["input"][1];
        assert_eq!(
            (&thought["id"], &thought["encrypted_content"]),
            (&json!("rs_1"), &json!("SEALED"))
        );
        assert!(thought.get("status").is_none());
        let call = &again["input"][3];
        assert_eq!((&call["call_id"], &call["namespace"]), (&json!("call_1"), &json!("lockbook")));
        assert_eq!(call["arguments"], "{\"path\":\"/a\"}");
        assert_eq!(again["input"][4]["output"], "a note");

        let other = Provider { model: "chatgpt:gpt-other".into(), ..provider(&url) };
        let elsewhere = body(&other, &req, Ask::Full);
        assert_eq!(
            elsewhere["input"].as_array().unwrap().len(),
            4,
            "another model's thinking stays"
        );

        req.turns.pop();
        req.turns.push(Turn::ToolResults(vec![seen]));
        let shown = body(&provider(&url), &req, Ask::Unsearched);
        let output = &shown["input"][4]["output"];
        assert_eq!(output[0], json!({ "type": "input_text", "text": "a note" }));
        assert_eq!(output[1]["image_url"], "data:image/png;base64,AAAA");

        let kinds = |sent: &Value| -> Vec<String> {
            let tools = sent["tools"].as_array().unwrap();
            tools.iter().map(|tool| text(&tool["type"])).collect()
        };
        assert_eq!(kinds(&again), ["namespace", "web_search"]);
        assert_eq!(kinds(&shown), ["namespace"]);
        assert!(shown.get("reasoning").is_some() && shown.get("include").is_some());

        let bare = body(&provider(&url), &req, Ask::Bare);
        assert_eq!(bare["input"].as_array().unwrap().len(), 4);
        assert_eq!(bare["input"][3]["output"], "a note");
        assert_eq!(kinds(&bare), ["namespace"]);
        assert!(bare.get("reasoning").is_none() && bare.get("include").is_none());
    }

    #[test]
    fn a_refused_request_is_asked_again_bare_and_says_so() {
        let refused = refusal(
            "400 Bad Request",
            "{\"error\":{\"message\":\"Unsupported\",\"code\":\"subscription_sharing_unsupported_capability\",\"param\":\"include\"}}",
        );
        let (url, sent) = mock::serve(vec![refused, reply()]);
        let (result, pieces) = run(&url, asked());
        let reply = result.unwrap();
        assert_eq!(reply.text, "Looking.");
        assert!(reply.calls[0].echo.is_none());
        let Piece::Thinking(note) = &pieces[0] else { panic!("{pieces:?}") };
        assert!(note.contains("subscription_sharing_unsupported_capability"), "{note}");
        assert!(note.contains("at include") && note.contains("req_1"), "{note}");
        assert_eq!(pieces[1..3], [Piece::Thinking("\n\n".into()), Piece::Thinking("Plan.".into())]);
        let full: Value = serde_json::from_str(&sent.recv().unwrap()).unwrap();
        let bare: Value = serde_json::from_str(&sent.recv().unwrap()).unwrap();
        assert!(full.get("include").is_some() && bare.get("include").is_none());
    }

    #[test]
    fn a_refused_web_search_is_left_out_for_that_model_from_then_on() {
        let refused = refusal(
            "400 Bad Request",
            "{\"error\":{\"message\":\"Unsupported tool\",\"code\":\"subscription_sharing_unsupported_capability\",\"param\":\"tools[1]\"}}",
        );
        let (url, sent) = mock::serve(vec![refused, reply(), reply(), reply()]);
        let unsearching = Provider { model: "chatgpt:gpt-unsearching".into(), ..provider(&url) };
        let searching = Provider { model: "chatgpt:gpt-searching".into(), ..provider(&url) };
        let (result, pieces) = run_as(&unsearching, asked());
        let reply = result.unwrap();
        assert!(reply.calls[0].echo.is_some(), "its thinking is still kept");
        let Piece::Thinking(note) = &pieces[0] else { panic!("{pieces:?}") };
        assert!(note.ends_with("asked for again without web search."), "{note}");
        run_as(&unsearching, asked()).0.unwrap();
        run_as(&searching, asked()).0.unwrap();
        let tools = |sent: String| -> usize {
            let sent: Value = serde_json::from_str(&sent).unwrap();
            assert!(sent.get("include").is_some());
            sent["tools"].as_array().unwrap().len()
        };
        let sent: Vec<usize> = sent.try_iter().map(tools).collect();
        assert_eq!(sent, [2, 1, 1, 2], "refused, asked without it, never again, another model");
    }

    #[test]
    fn a_web_search_shows_as_a_thought_and_goes_back_with_the_calls() {
        let searched = json!({
            "type": "web_search_call",
            "id": "ws_1",
            "status": "completed",
            "action": { "type": "search", "query": "pho near me" },
        });
        let call = json!({
            "type": "function_call",
            "call_id": "call_1",
            "name": "read",
            "arguments": "{}",
        });
        let reply = mock::sse(&[
            json!({ "type": "response.output_item.done", "item": searched }),
            json!({ "type": "response.output_item.done", "item": call }),
            json!({ "type": "response.completed", "response": {} }),
        ]);
        let (url, _sent) = mock::serve(vec![reply]);
        let (result, pieces) = run(&url, asked());
        let reply = result.unwrap();
        assert_eq!(pieces, [Piece::Thinking("Searched the web: pho near me".into())]);
        let result =
            ToolResult { id: "call_1".into(), text: "a note".into(), ok: true, media: vec![] };
        let mut req = asked();
        req.turns
            .push(Turn::Assistant { text: String::new(), calls: reply.calls });
        req.turns.push(Turn::ToolResults(vec![result]));
        let again = body(&provider(&url), &req, Ask::Full);
        assert_eq!(again["input"][1], searched);
        assert_eq!(again["input"][2]["type"], "function_call");
    }

    #[test]
    fn a_usage_limit_is_not_retried_and_says_where_to_manage_it() {
        let limited = refusal(
            "429 Too Many Requests",
            "{\"error\":{\"message\":\"Limit reached\",\"code\":\"subscription_sharing_usage_limit_exceeded\"}}",
        );
        let (url, sent) = mock::serve(vec![limited, reply()]);
        let err = run(&url, asked()).0.unwrap_err();
        assert!(err.starts_with("429 Too Many Requests: Limit reached"), "{err}");
        assert!(err.contains(USAGE), "{err}");
        assert_eq!(sent.try_iter().count(), 1);
    }

    #[test]
    fn a_rejected_token_is_not_repeated_in_the_error() {
        let rejected = refusal(
            "401 Unauthorized",
            "{\"error\":{\"message\":\"Incorrect API key provided: eyJhbGci***abcd. Find yours.\",\"code\":\"invalid_api_key\"}}",
        );
        let err = run(&mock::serve_once(&rejected), asked()).0.unwrap_err();
        assert!(
            err.starts_with("401 Unauthorized: Incorrect API key provided: … Find yours."),
            "{err}"
        );
        assert!(err.ends_with("Send again to renew your ChatGPT sign-in."), "{err}");
    }

    #[test]
    fn an_admission_refusal_reads_as_its_detail() {
        let refused = refusal("403 Forbidden", "{\"detail\":\"Region not permitted\"}");
        let err = run(&mock::serve_once(&refused), asked()).0.unwrap_err();
        assert_eq!(err, "403 Forbidden: Region not permitted (request req_1)");
    }

    #[test]
    fn a_reply_that_fails_or_never_completes_is_an_error() {
        let failed = mock::sse(&[json!({
            "type": "response.failed",
            "response": { "error": { "code": LIMIT, "message": "Out of usage" } },
        })]);
        let err = run(&mock::serve_once(&failed), asked()).0.unwrap_err();
        assert!(err.contains("Out of usage") && err.contains(USAGE), "{err}");

        let dropped = mock::sse(&[json!({ "type": "response.output_text.delta", "delta": "Hal" })]);
        let err = run(&mock::serve_once(&dropped), asked()).0.unwrap_err();
        assert_eq!(err, UNFINISHED);

        let cut = mock::sse(&[
            json!({ "type": "response.output_text.delta", "delta": "Hal" }),
            json!({
                "type": "response.incomplete",
                "response": { "incomplete_details": { "reason": "max_output_tokens" } },
            }),
        ]);
        let reply = run(&mock::serve_once(&cut), asked()).0.unwrap();
        assert_eq!((reply.text.as_str(), reply.cut), ("Hal", Some(OUT_OF_ROOM)));
    }
}
