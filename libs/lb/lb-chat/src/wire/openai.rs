use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::anthropic::{OUT_OF_ROOM, REFUSED, Thought, kept};
use super::{
    Call, Completion, Echo, Piece, Request, Served, Sse, Turn, link, parse_args, send, worded,
};
use crate::provider::Provider;

pub const TOO_LONG: &str = "context_length_exceeded";
const OPENAI: &str = "api.openai.com";
const IDLE: Duration = Duration::from_secs(300);

static UNSUMMARIZED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn own(base_url: &str) -> bool {
    reqwest::Url::parse(base_url).is_ok_and(|url| url.host_str() == Some(OPENAI))
}

fn echoed(provider: &Provider, call: &Call) -> bool {
    let model = call.echo.as_ref().map(|echo| &echo.content["model"]);
    model.is_some_and(|model| *model == provider.model)
}

fn body(provider: &Provider, req: &Request, summarized: bool) -> Value {
    let mut input: Vec<Value> = Vec::new();
    let mut answered: Vec<&str> = Vec::new();
    for turn in &req.turns {
        match turn {
            Turn::User(text) => input.push(json!({ "role": "user", "content": text })),
            Turn::Assistant { text, calls } => {
                let thoughts = match calls.first() {
                    Some(first) if echoed(provider, first) => Thought::of(provider, calls),
                    _ => Vec::new(),
                };
                let at = |after_text: Option<bool>, calls_before: usize| {
                    thoughts
                        .iter()
                        .filter(move |t| t.calls_before == calls_before)
                        .filter(move |t| after_text.is_none_or(|after| after == t.after_text))
                        .map(|t| t.block.clone())
                };
                input.extend(at(Some(false), 0));
                if !text.is_empty() {
                    let phase = if calls.is_empty() { "final_answer" } else { "commentary" };
                    input.push(json!({ "role": "assistant", "phase": phase, "content": text }));
                }
                input.extend(at(Some(true), 0));
                for (n, call) in calls.iter().enumerate() {
                    match kept(provider, call).filter(|_| echoed(provider, call)) {
                        Some(own) => {
                            answered.push(&call.id);
                            input.extend(own.iter().cloned());
                        }
                        None => input.push(json!({
                            "type": "function_call",
                            "call_id": call.id,
                            "name": call.name,
                            "arguments": call.args.to_string(),
                        })),
                    }
                    input.extend(at(None, n + 1));
                }
            }
            Turn::ToolResults(results) => {
                for result in results {
                    if answered.contains(&result.id.as_str()) {
                        continue;
                    }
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
                    let output: Value = match result.media.is_empty() {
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
        "model": provider.model,
        "input": input,
        "store": false,
        "stream": true,
    });
    if !req.system.is_empty() {
        body["instructions"] = json!(req.system);
    }
    let mut include = Vec::new();
    let mut tools: Vec<Value> = req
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
    if own(&provider.base_url) && !provider.efforts().is_empty() {
        tools.push(json!({ "type": "web_search" }));
        include.push("web_search_call.action.sources");
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if !provider.efforts().is_empty() {
        include.push("reasoning.encrypted_content");
        body["reasoning"] = json!({});
        if summarized {
            body["reasoning"]["summary"] = json!("auto");
        }
        if let Some(effort) = &req.effort {
            body["reasoning"]["effort"] = json!(effort);
        }
    }
    if !include.is_empty() {
        body["include"] = json!(include);
    }
    body
}

fn served(item: &Value) -> Served {
    let action = &item["action"];
    if let Some(url) = action["url"].as_str() {
        let args = json!({ "url": url });
        return Served { name: "fetch".into(), args, result: String::new(), echo: None };
    }
    let queries = action["queries"].as_array().into_iter().flatten();
    let queries: Vec<&str> = queries.filter_map(Value::as_str).collect();
    let query = match queries.is_empty() {
        true => action["query"].as_str().unwrap_or_default().to_string(),
        false => queries.join(", "),
    };
    let sources = action["sources"].as_array().into_iter().flatten();
    let result = sources
        .filter_map(|source| source["url"].as_str())
        .map(|url| link("", url))
        .collect();
    Served { name: "web_search".into(), args: json!({ "query": query }), result, echo: None }
}

pub async fn complete(
    client: &reqwest::Client, provider: &Provider, req: &Request, deltas: &UnboundedSender<Piece>,
) -> Result<Completion, String> {
    let key = provider
        .api_key
        .clone()
        .ok_or("this provider needs an API key")?;
    let headers = [("authorization", format!("Bearer {key}"))];
    let url = format!("{}/responses", provider.base_url);
    let summarized = !UNSUMMARIZED.lock().unwrap().contains(&key);
    let mut resp = match send(client, &url, &headers, &body(provider, req, summarized)).await {
        Err(e) if summarized && e.starts_with("400") && e.contains("summar") => {
            let resp = send(client, &url, &headers, &body(provider, req, false)).await?;
            UNSUMMARIZED.lock().unwrap().push(key);
            resp
        }
        other => other?,
    };

    let mut out = Completion::default();
    let mut thoughts: Vec<Thought> = Vec::new();
    let mut thinking_in = None;
    let mut sse = Sse::default();
    loop {
        let item = tokio::time::timeout(IDLE, resp.chunk())
            .await
            .map_err(|_| "provider stopped responding mid-stream".to_string())?;
        let Some(bytes) = item.map_err(|e| format!("stream failed: {e}"))? else { break };
        for payload in sse.push(&bytes) {
            let Ok(event) = serde_json::from_str::<Value>(&payload) else { continue };
            let delta = event["delta"].as_str().unwrap_or_default();
            match event["type"].as_str().unwrap_or_default() {
                "response.output_item.added"
                    if event["item"]["type"] == "message" && !out.text.is_empty() =>
                {
                    out.text.push_str("\n\n");
                    let _ = deltas.send(Piece::Text("\n\n".into()));
                }
                "response.output_text.delta" | "response.refusal.delta" if !delta.is_empty() => {
                    out.text.push_str(delta);
                    let _ = deltas.send(Piece::Text(delta.into()));
                }
                "response.reasoning_summary_text.delta" if !delta.is_empty() => {
                    let part = (event["output_index"].as_u64(), event["summary_index"].as_u64());
                    let new_part = thinking_in.replace(part) != Some(part);
                    let gap = if new_part && !out.thinking.is_empty() { "\n\n" } else { "" };
                    let text = format!("{gap}{delta}");
                    out.thinking.push_str(&text);
                    let _ = deltas.send(Piece::Thinking(text));
                }
                "response.output_item.done" => {
                    let item = &event["item"];
                    let text = |key: &str| item[key].as_str().unwrap_or_default().to_string();
                    match item["type"].as_str().unwrap_or_default() {
                        "function_call" => out.calls.push(Call {
                            id: text("call_id"),
                            name: text("name"),
                            args: parse_args(&text("arguments")),
                            echo: None,
                        }),
                        "reasoning" if item["encrypted_content"].is_string() => {
                            thoughts.push(Thought {
                                after_text: !out.text.is_empty(),
                                calls_before: out.calls.len(),
                                block: item.clone(),
                            });
                        }
                        "web_search_call" => {
                            let before = std::mem::take(&mut thoughts);
                            let blocks = before.into_iter().map(|t| t.block);
                            let blocks: Vec<Value> = blocks.chain([item.clone()]).collect();
                            let content = json!({ "model": provider.model, "served": blocks });
                            let echo = Some(Echo { provider: provider.name.clone(), content });
                            out.served.push(Served { echo, ..served(item) });
                        }
                        _ => {}
                    }
                }
                "response.completed" => {
                    if let (Some(first), false) = (out.calls.first_mut(), thoughts.is_empty()) {
                        let mut echo = Thought::echo(&thoughts, provider);
                        echo.content["model"] = json!(provider.model);
                        first.echo = Some(echo);
                    }
                    return Ok(out);
                }
                "response.incomplete" => {
                    let why = &event["response"]["incomplete_details"]["reason"];
                    out.cut = Some(if why == "content_filter" { REFUSED } else { OUT_OF_ROOM });
                    return Ok(out);
                }
                "response.failed" | "error" => {
                    let why = [&event["response"]["error"], &event["error"], &event];
                    let why = why.into_iter().find_map(worded).unwrap_or_default();
                    return Err(format!("provider error: {why}"));
                }
                _ => {}
            }
        }
    }
    Err("the reply ended before it finished".into())
}

#[cfg(test)]
mod tests {
    use super::super::{Media, ToolResult, ToolSchema};
    use super::*;
    use crate::{Kind, ModelInfo, mock};

    fn provider(base_url: &str) -> Provider {
        let efforts = vec!["low".into(), "high".into()];
        Provider {
            kind: Some(Kind::OpenAi),
            listed: Some(ModelInfo { efforts, sees: true, ..Default::default() }),
            ..Provider::at(base_url, "gpt-test")
        }
    }

    fn run(provider: &Provider, req: &Request) -> (Result<Completion, String>, Vec<Piece>) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let client = lb_rs::io::network::client_builder()
            .build()
            .unwrap_or_default();
        let result = rt.block_on(complete(&client, provider, req, &tx));
        (result, std::iter::from_fn(|| rx.try_recv().ok()).collect())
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

    fn thought(id: &str) -> Value {
        json!({ "type": "reasoning", "id": id, "summary": [], "encrypted_content": "SEALED" })
    }

    fn done(item: Value) -> Value {
        json!({ "type": "response.output_item.done", "item": item })
    }

    fn searched() -> Value {
        let sources = json!([{ "type": "url", "url": "https://r.test/a" }]);
        let action = json!({ "type": "search", "queries": ["rust"], "sources": sources });
        json!({ "type": "web_search_call", "id": "ws", "status": "completed", "action": action })
    }

    fn reply() -> String {
        let call = json!({
            "type": "function_call", "id": "fc", "call_id": "c1", "name": "read",
            "arguments": "{\"path\":\"/a\"}",
        });
        let summary = |at: u32, delta: &str| json!({ "type": "response.reasoning_summary_text.delta", "output_index": 0, "summary_index": at, "delta": delta });
        mock::sse(&[
            summary(0, "Plan."),
            summary(1, "Look."),
            done(thought("r1")),
            done(searched()),
            done(thought("r2")),
            json!({ "type": "response.output_item.added", "item": { "type": "message" } }),
            json!({ "type": "response.output_text.delta", "delta": "Look" }),
            json!({ "type": "response.output_text.delta", "delta": "ing." }),
            done(call),
            json!({ "type": "response.completed", "response": {} }),
        ])
    }

    fn result(id: &str, media: Vec<Media>) -> ToolResult {
        ToolResult { id: id.into(), text: "a note".into(), ok: true, media }
    }

    #[test]
    fn a_reply_streams_and_goes_back_as_it_came() {
        let (url, sent) = mock::serve(vec![reply()]);
        let provider = provider(&url);
        let (reply, pieces) = run(&provider, &asked());
        let reply = reply.unwrap();
        assert_eq!((reply.thinking.as_str(), reply.text.as_str()), ("Plan.\n\nLook.", "Looking."));
        assert_eq!(pieces[2..], [Piece::Text("Look".into()), Piece::Text("ing.".into())]);
        let ran = &reply.served[0];
        assert_eq!((ran.name.as_str(), &ran.args), ("web_search", &json!({ "query": "rust" })));
        assert_eq!(ran.result, "- [r.test/a](https://r.test/a)\n");
        assert_eq!(reply.calls[0].args, json!({ "path": "/a" }));

        let sent: Value = serde_json::from_str(&sent.recv().unwrap()).unwrap();
        assert_eq!((&sent["model"], &sent["instructions"]), (&json!("gpt-test"), &json!("sys")));
        assert_eq!((&sent["store"], &sent["stream"]), (&json!(false), &json!(true)));
        assert_eq!(sent["reasoning"], json!({ "summary": "auto", "effort": "high" }));
        assert_eq!(sent["tools"].as_array().unwrap().len(), 1);

        let search = Call {
            id: "line".into(),
            name: ran.name.clone(),
            args: ran.args.clone(),
            echo: ran.echo.clone(),
        };
        let picture = Media { mime: "image/png".into(), data: "AAAA".into() };
        let mut req = asked();
        req.turns.extend([
            Turn::Assistant { text: String::new(), calls: vec![search] },
            Turn::ToolResults(vec![result("line", vec![])]),
            Turn::Assistant { text: reply.text, calls: reply.calls },
            Turn::ToolResults(vec![result("c1", vec![picture])]),
        ]);
        let again = body(&provider, &req, true);
        let input = again["input"].as_array().unwrap();
        assert_eq!(input[1..4], [thought("r1"), searched(), thought("r2")]);
        assert_eq!(
            (&input[4]["content"], &input[4]["phase"]),
            (&json!("Looking."), &json!("commentary"))
        );
        assert_eq!(
            (&input[5]["type"], &input[5]["call_id"]),
            (&json!("function_call"), &json!("c1"))
        );
        assert_eq!(input[6]["output"][1]["image_url"], "data:image/png;base64,AAAA");
        assert_eq!(input.len(), 7);

        let other = Provider { model: "gpt-other".into(), ..provider };
        let elsewhere = body(&other, &req, true);
        let kinds = elsewhere["input"].as_array().unwrap().iter();
        let kinds: Vec<&str> = kinds.filter_map(|item| item["type"].as_str()).collect();
        assert_eq!(
            kinds,
            ["function_call", "function_call_output", "function_call", "function_call_output"]
        );
    }

    #[test]
    fn openai_searches_the_web_only_at_its_own_address() {
        let sent = body(&provider("https://api.openai.com/v1"), &asked(), true);
        assert_eq!(sent["tools"][1], json!({ "type": "web_search" }));
        let plain = Provider { listed: None, ..provider("https://api.openai.com/v1") };
        assert!(body(&plain, &asked(), true).get("reasoning").is_none());
    }

    #[test]
    fn an_unverified_organization_is_asked_again_without_summaries() {
        let refusal = r#"{"error":{"message":"Your organization must be verified to generate reasoning summaries.","code":"unsupported_value"}}"#;
        let refused = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{refusal}",
            refusal.len()
        );
        let (url, sent) = mock::serve(vec![refused, reply(), reply()]);
        let provider = Provider { api_key: Some("unverified".into()), ..provider(&url) };
        run(&provider, &asked()).0.unwrap();
        run(&provider, &asked()).0.unwrap();
        let summary = |sent: String| {
            let sent: Value = serde_json::from_str(&sent).unwrap();
            sent["reasoning"].get("summary").is_some()
        };
        assert_eq!(sent.try_iter().map(summary).collect::<Vec<_>>(), [true, false, false]);
    }

    #[test]
    fn a_reply_that_fails_or_stops_short_says_why() {
        let run =
            |events: &[Value]| run(&provider(&mock::serve_once(&mock::sse(events))), &asked()).0;
        let error = json!({ "code": TOO_LONG, "message": "Too long" });
        let failed = json!({ "type": "response.failed", "response": { "error": error } });
        let said = "provider error: Too long (context_length_exceeded)";
        assert_eq!(run(&[failed]).unwrap_err(), said);
        let error = json!({ "type": "error", "code": null, "message": "Busy" });
        assert_eq!(run(&[error]).unwrap_err(), "provider error: Busy");
        let half = json!({ "type": "response.output_text.delta", "delta": "Hal" });
        assert!(run(std::slice::from_ref(&half)).is_err());
        let details = json!({ "incomplete_details": { "reason": "max_output_tokens" } });
        let cut = run(&[half, json!({ "type": "response.incomplete", "response": details })]);
        assert_eq!(cut.unwrap().cut, Some(OUT_OF_ROOM));
    }
}
