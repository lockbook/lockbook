//! Offline integration tests for ChatGPT OAuth 2.0 + PKCE and the OpenAI
//! Responses API streaming wire against a local `tokio::net::TcpListener` stub.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use lb_chat::Provider;
use lb_chat::chatgpt::{self, Credentials, Endpoints, LoopbackBridge, Pkce};
use lb_chat::wire::{self, Call, Media, PDF, Piece, Request, ToolResult, ToolSchema, Turn, openai};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc::unbounded_channel;

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct StubResponse {
    status: &'static str,
    content_type: &'static str,
    body: String,
    chunk_size: Option<usize>,
}

impl StubResponse {
    fn json(status: &'static str, value: Value) -> Self {
        Self { status, content_type: "application/json", body: value.to_string(), chunk_size: None }
    }

    fn sse(events: &[Value], chunk_size: Option<usize>) -> Self {
        let mut body = String::new();
        for ev in events {
            let kind = ev["type"].as_str().unwrap_or("message");
            body.push_str(&format!("event: {kind}\ndata: {ev}\n\n"));
        }
        Self { status: "200 OK", content_type: "text/event-stream", body, chunk_size }
    }
}

struct StubServer {
    base_url: String,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl StubServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest, usize) -> StubResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = recorded.clone();
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let recorded = recorded_bg.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    let Some(req) = read_http_request(&mut socket).await else {
                        return;
                    };
                    let idx = {
                        let mut list = recorded.lock().unwrap();
                        let idx = list.len();
                        list.push(req.clone());
                        idx
                    };
                    let resp = handler(&req, idx);
                    let head = format!(
                        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.status,
                        resp.content_type,
                        resp.body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    if let Some(size) = resp.chunk_size {
                        for chunk in resp.body.as_bytes().chunks(size) {
                            let _ = socket.write_all(chunk).await;
                            let _ = socket.flush().await;
                        }
                    } else {
                        let _ = socket.write_all(resp.body.as_bytes()).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });

        Self { base_url: format!("http://{addr}"), recorded }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().unwrap().clone()
    }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut first_parts = first.split_whitespace();
    let method = first_parts.next()?.to_string();
    let path = first_parts.next()?.to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < header_end + 4 + content_len {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body =
        String::from_utf8_lossy(&buf[header_end + 4..header_end + 4 + content_len]).into_owned();
    Some(RecordedRequest { method, path, headers, body })
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "lb-chat-test-{tag}-{}-{}",
            std::process::id(),
            lb_rs::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fake_jwt(payload: Value) -> String {
    let h = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let p = URL_SAFE_NO_PAD.encode(payload.to_string());
    format!("{h}.{p}.sig")
}

fn parse_form(body: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn test_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

#[tokio::test]
async fn pkce_sign_in_loopback_bridge_exchange_and_0600_persistence() {
    let dir = TempDir::new("pkce");
    let id_token = fake_jwt(json!({
        "sub": "user-42",
        "email": "travis@lockbook.net",
        "name": "Travis",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "pro",
            "chatgpt_account_id": "acct-42"
        }
    }));
    let id_token_clone = id_token.clone();

    let server = StubServer::start(move |req, _| {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/accounts/oauth/token");
        let form = parse_form(&req.body);
        assert_eq!(form.get("grant_type").map(String::as_str), Some("authorization_code"));
        assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_dyn123"));
        assert_eq!(form.get("code").map(String::as_str), Some("code-xyz"));
        assert_eq!(form.get("resource").map(String::as_str), Some(chatgpt::RESOURCE));
        StubResponse::json(
            "200 OK",
            json!({
                "access_token": "at-initial-1",
                "refresh_token": "rt-initial-1",
                "id_token": id_token_clone,
                "expires_in": 3600,
                "scope": chatgpt::SCOPES,
                "token_type": "Bearer"
            }),
        )
    })
    .await;

    let endpoints = Endpoints::custom(&server.base_url, format!("{}/v1", server.base_url));
    let loopback = LoopbackBridge::start("lb").unwrap();
    let pending =
        chatgpt::begin_sign_in(&dir.0, loopback.redirect_uri(), "lb", endpoints.clone()).unwrap();

    // Verify authorize URL shape and PKCE S256 challenge.
    let auth_url = url::Url::parse(&pending.authorize_url()).unwrap();
    let params: HashMap<String, String> = auth_url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(params.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(params.get("client_id").map(String::as_str), Some(chatgpt::DYNAMIC_CLIENT_ID));
    assert_eq!(params.get("agent_name_hint").map(String::as_str), Some(chatgpt::AGENT_NAME_HINT));
    assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
    assert_eq!(params.get("resource").map(String::as_str), Some(chatgpt::RESOURCE));
    assert_eq!(params.get("state").map(String::as_str), Some(pending.state.as_str()));
    assert_eq!(
        Pkce::from_verifier(pending.pkce.verifier.clone()).challenge,
        params["code_challenge"]
    );

    // Exercise the loopback HTTP bridge -> 302 lb://chatgpt/callback?...
    let redirect_client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let loopback_hit = format!(
        "{}?code=code-xyz&state={}&client_id=oaiapp_dyn123",
        loopback.redirect_uri(),
        pending.state
    );
    let bounce = redirect_client.get(&loopback_hit).send().await.unwrap();
    assert_eq!(bounce.status(), reqwest::StatusCode::FOUND);
    let callback_url = bounce
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(callback_url.starts_with("lb://chatgpt/callback?"), "{callback_url}");

    // Exchange code for tokens and verify persisted credentials + 0600 permissions.
    let creds = chatgpt::exchange_code(&test_client(), &dir.0, &pending, &callback_url)
        .await
        .unwrap();
    assert_eq!(creds.client_id, "oaiapp_dyn123");
    assert_eq!(creds.access_token, "at-initial-1");
    assert_eq!(creds.refresh_token.as_deref(), Some("rt-initial-1"));
    assert_eq!(creds.email.as_deref(), Some("travis@lockbook.net"));
    assert_eq!(creds.plan_type.as_deref(), Some("pro"));

    let token_reqs = server.requests();
    assert_eq!(token_reqs.len(), 1);
    let form = parse_form(&token_reqs[0].body);
    assert_eq!(form["code_verifier"], pending.pkce.verifier);
    assert_eq!(form["redirect_uri"], pending.redirect_uri);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(chatgpt::credentials_path(&dir.0))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "chatgpt.json must be owner-only 0600");
    }

    let status = chatgpt::status(&dir.0);
    assert!(status.signed_in);
    assert_eq!(status.email.as_deref(), Some("travis@lockbook.net"));
    assert_eq!(status.label.as_deref(), Some("travis@lockbook.net"));
    assert_eq!(status.plan_type.as_deref(), Some("pro"));

    // Subsequent sign-in reuses dynamically issued client_id and stable host_id.
    let again = chatgpt::begin_sign_in(&dir.0, "lb://chatgpt/callback", "lb", endpoints).unwrap();
    assert_eq!(again.client_id, "oaiapp_dyn123");
    assert_eq!(again.ext_agent_host_id, pending.ext_agent_host_id);
    assert!(!again.authorize_url().contains("agent_name_hint="));

    // Sign out removes credentials cleanly.
    chatgpt::sign_out(&dir.0).unwrap();
    assert!(!chatgpt::status(&dir.0).signed_in);
    assert!(!chatgpt::credentials_path(&dir.0).exists());
}

#[tokio::test]
async fn oauth_callback_rejects_state_mismatch_denial_and_missing_scope() {
    let dir = TempDir::new("oauth-errors");
    let server = StubServer::start(|_, _| {
        StubResponse::json(
            "200 OK",
            json!({
                "access_token": "at-no-plan",
                "refresh_token": "rt-no-plan",
                "expires_in": 3600,
                "scope": "openid profile email"
            }),
        )
    })
    .await;

    let endpoints = Endpoints::custom(&server.base_url, format!("{}/v1", server.base_url));
    let pending = chatgpt::begin_sign_in(&dir.0, "lb://chatgpt/callback", "lb", endpoints).unwrap();

    let err = chatgpt::exchange_code(
        &test_client(),
        &dir.0,
        &pending,
        "lb://chatgpt/callback?code=abc&state=wrong-state",
    )
    .await
    .unwrap_err();
    assert!(err.contains("state mismatch"), "{err}");
    assert!(server.requests().is_empty());

    let err = chatgpt::exchange_code(
        &test_client(),
        &dir.0,
        &pending,
        "lb://chatgpt/callback?error=access_denied&state=ignored",
    )
    .await
    .unwrap_err();
    assert!(err.contains("cancelled"), "{err}");

    let err = chatgpt::exchange_code(
        &test_client(),
        &dir.0,
        &pending,
        &format!("lb://chatgpt/callback?code=abc&state={}", pending.state),
    )
    .await
    .unwrap_err();
    assert!(err.contains("plan usage"), "{err}");
    assert!(!chatgpt::is_signed_in(&dir.0));
}

#[tokio::test]
async fn automatic_token_refresh_on_401_and_proactive_leeway_rotation() {
    let dir = TempDir::new("refresh-401");
    let server = StubServer::start(|req, _| match req.path.as_str() {
        "/api/accounts/oauth/token" => {
            let form = parse_form(&req.body);
            assert_eq!(form.get("grant_type").map(String::as_str), Some("refresh_token"));
            assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_test"));
            match form.get("refresh_token").map(String::as_str) {
                Some("rt-1") => StubResponse::json(
                    "200 OK",
                    json!({
                        "access_token": "at-fresh-2",
                        "refresh_token": "rt-2",
                        "expires_in": 3600,
                        "scope": chatgpt::SCOPES
                    }),
                ),
                Some("rt-2") => StubResponse::json(
                    "200 OK",
                    json!({
                        "access_token": "at-fresh-3",
                        "refresh_token": "rt-3",
                        "expires_in": 3600,
                        "scope": chatgpt::SCOPES
                    }),
                ),
                other => panic!("unexpected refresh_token: {other:?}"),
            }
        }
        "/v1/responses" => {
            let auth = req.headers.get("authorization").map(String::as_str);
            if auth == Some("Bearer at-stale-1") {
                StubResponse::json(
                    "401 Unauthorized",
                    json!({ "error": { "message": "Token expired" } }),
                )
            } else if auth == Some("Bearer at-fresh-2") || auth == Some("Bearer at-fresh-3") {
                StubResponse::sse(
                    &[
                        json!({ "type": "response.output_text.delta", "delta": "Refreshed ok!" }),
                        json!({ "type": "response.completed", "response": { "status": "completed" } }),
                    ],
                    None,
                )
            } else {
                panic!("unexpected authorization header: {auth:?}");
            }
        }
        other => panic!("unexpected path: {other}"),
    })
    .await;

    let now = chrono::Utc::now().timestamp();
    let initial = Credentials {
        client_id: "oaiapp_test".into(),
        ext_agent_host_id: "urn:uuid:11111111-1111-1111-1111-111111111111".into(),
        access_token: "at-stale-1".into(),
        refresh_token: Some("rt-1".into()),
        id_token: None,
        expires_at: now + 3600,
        email: Some("user@example.com".into()),
        account_name: None,
        account_id: None,
        plan_type: Some("plus".into()),
        scope: Some(chatgpt::SCOPES.into()),
        auth_base: Some(server.base_url.clone()),
        api_base: Some(format!("{}/v1", server.base_url)),
    };
    chatgpt::save_credentials(&dir.0, &initial).unwrap();

    let provider = Provider::for_chatgpt(&dir.0, "gpt-5.4", None, None).unwrap();
    let req = Request {
        system: "Be concise.".into(),
        turns: vec![Turn::User("ping".into())],
        ..Default::default()
    };
    let (tx, mut rx) = unbounded_channel();
    let (asking, _) = unbounded_channel();
    let client = test_client();

    // Dispatches through `wire::complete` (same entrypoint used by `driver.rs`).
    let completion = wire::complete(&client, &provider, &req, &tx, &asking)
        .await
        .unwrap();
    assert_eq!(completion.text, "Refreshed ok!");
    assert_eq!(rx.try_recv().unwrap(), Piece::Text("Refreshed ok!".into()));

    let persisted = chatgpt::load_credentials(&dir.0).unwrap();
    assert_eq!(persisted.access_token, "at-fresh-2");
    assert_eq!(persisted.refresh_token.as_deref(), Some("rt-2"));

    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["/v1/responses", "/api/accounts/oauth/token", "/v1/responses"]);

    // Now test proactive refresh when expires_at is inside EXPIRY_LEEWAY_SECS.
    let mut expiring = persisted;
    expiring.expires_at = chrono::Utc::now().timestamp() + 10;
    chatgpt::save_credentials(&dir.0, &expiring).unwrap();

    let completion2 = wire::complete(&client, &provider, &req, &tx, &asking)
        .await
        .unwrap();
    assert_eq!(completion2.text, "Refreshed ok!");
    let persisted2 = chatgpt::load_credentials(&dir.0).unwrap();
    assert_eq!(persisted2.access_token, "at-fresh-3");
    assert_eq!(persisted2.refresh_token.as_deref(), Some("rt-3"));

    // Proactive refresh hits /token BEFORE /responses (no 401 wasted).
    let tail: Vec<String> = server
        .requests()
        .into_iter()
        .skip(3)
        .map(|r| r.path)
        .collect();
    assert_eq!(tail, ["/api/accounts/oauth/token", "/v1/responses"]);
}

#[tokio::test]
async fn multi_turn_responses_sse_streaming_with_reasoning_tools_and_media() {
    let dir = TempDir::new("multi-turn");
    let server = StubServer::start(|req, idx| {
        assert_eq!(req.path, "/v1/responses");
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer at-multi")
        );
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["model"], "gpt-5.4");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert!(body.get("max_output_tokens").is_none());
        assert!(body.get("temperature").is_none());
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "read");
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));

        if idx == 0 {
            // Round 1: reasoning summaries (split across 2 parts) + encrypted reasoning
            // + text deltas + streamed function_call argument deltas.
            StubResponse::sse(
                &[
                    json!({
                        "type": "response.reasoning_summary_text.delta",
                        "output_index": 0,
                        "summary_index": 0,
                        "delta": "Inspecting the "
                    }),
                    json!({
                        "type": "response.reasoning_summary_text.delta",
                        "output_index": 0,
                        "summary_index": 0,
                        "delta": "receipt path."
                    }),
                    json!({
                        "type": "response.reasoning_summary_text.delta",
                        "output_index": 0,
                        "summary_index": 1,
                        "delta": "Calling read tool."
                    }),
                    json!({
                        "type": "response.output_item.done",
                        "output_index": 0,
                        "item": {
                            "type": "reasoning",
                            "id": "rs_1",
                            "summary": [
                                { "type": "summary_text", "text": "Inspecting the receipt path." },
                                { "type": "summary_text", "text": "Calling read tool." }
                            ],
                            "encrypted_content": "ENC_REASONING_1"
                        }
                    }),
                    json!({ "type": "response.output_text.delta", "output_index": 1, "delta": "Let me " }),
                    json!({ "type": "response.output_text.delta", "output_index": 1, "delta": "check that." }),
                    json!({
                        "type": "response.output_item.added",
                        "output_index": 2,
                        "item": {
                            "type": "function_call",
                            "id": "fc_1",
                            "call_id": "call_read_1",
                            "name": "read",
                            "arguments": ""
                        }
                    }),
                    json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": 2,
                        "item_id": "fc_1",
                        "delta": "{\"path\":"
                    }),
                    json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": 2,
                        "item_id": "fc_1",
                        "delta": "\"/notes/receipt.png\"}"
                    }),
                    json!({
                        "type": "response.output_item.done",
                        "output_index": 2,
                        "item": {
                            "type": "function_call",
                            "id": "fc_1",
                            "call_id": "call_read_1",
                            "name": "read",
                            "arguments": "{\"path\":\"/notes/receipt.png\"}"
                        }
                    }),
                    json!({
                        "type": "response.completed",
                        "response": { "status": "completed" }
                    }),
                ],
                Some(19), // Small chunks to stress SSE line/UTF-8 framing.
            )
        } else {
            // Round 2: verify echoed encrypted reasoning + function_call + multi-part media output.
            let input = body["input"].as_array().unwrap();
            assert_eq!(input[2]["type"], "reasoning");
            assert_eq!(input[2]["encrypted_content"], "ENC_REASONING_1");
            assert_eq!(input[3]["role"], "assistant");
            assert_eq!(input[4]["type"], "function_call");
            assert_eq!(input[4]["call_id"], "call_read_1");
            assert_eq!(input[5]["type"], "function_call_output");
            assert_eq!(input[5]["call_id"], "call_read_1");
            let parts = input[5]["output"].as_array().unwrap();
            assert_eq!(parts[0]["type"], "input_text");
            assert_eq!(parts[1]["type"], "input_image");
            assert_eq!(parts[1]["image_url"], "data:image/png;base64,iVBORw0KGgo=");
            assert_eq!(parts[2]["type"], "input_file");
            assert_eq!(parts[2]["file_data"], "data:application/pdf;base64,JVBERi0xLjQ=");

            StubResponse::sse(
                &[
                    json!({ "type": "response.output_text.delta", "delta": "Total is $42.50 — " }),
                    json!({ "type": "response.output_text.delta", "delta": "café receipt." }),
                    json!({ "type": "response.completed", "response": { "status": "completed" } }),
                ],
                Some(7), // Splits multi-byte UTF-8 '—' and 'é' across chunks!
            )
        }
    })
    .await;

    let creds = Credentials {
        client_id: "oaiapp_multi".into(),
        ext_agent_host_id: "urn:uuid:22222222-2222-2222-2222-222222222222".into(),
        access_token: "at-multi".into(),
        refresh_token: Some("rt-multi".into()),
        id_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        email: None,
        account_name: None,
        account_id: None,
        plan_type: None,
        scope: Some(chatgpt::SCOPES.into()),
        auth_base: Some(server.base_url.clone()),
        api_base: Some(format!("{}/v1", server.base_url)),
    };
    chatgpt::save_credentials(&dir.0, &creds).unwrap();

    let provider = Provider::for_chatgpt(
        &dir.0,
        "gpt-5.4",
        Some("high".into()),
        Some(lb_chat::ModelInfo {
            id: "gpt-5.4".into(),
            window: Some(272_000),
            output: None,
            efforts: vec!["low".into(), "medium".into(), "high".into()],
            sees: true,
        }),
    )
    .unwrap();

    let read_tool = ToolSchema {
        name: "read".into(),
        description: "Read a note or image by path.".into(),
        parameters: json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }),
    };

    let mut req = Request {
        system: "You are Lockbook's assistant.".into(),
        turns: vec![Turn::User("Summarize /notes/receipt.png".into())],
        tools: vec![read_tool],
        effort: Some("high".into()),
    };

    let (tx, mut rx) = unbounded_channel();
    let client = test_client();
    let round1 = openai::complete(&client, &provider, &req, &tx)
        .await
        .unwrap();

    let mut pieces = Vec::new();
    while let Ok(p) = rx.try_recv() {
        pieces.push(p);
    }
    assert_eq!(
        pieces,
        vec![
            Piece::Thinking("Inspecting the ".into()),
            Piece::Thinking("receipt path.".into()),
            Piece::Thinking("\n\nCalling read tool.".into()),
            Piece::Text("Let me ".into()),
            Piece::Text("check that.".into()),
        ]
    );
    assert_eq!(round1.thinking, "Inspecting the receipt path.\n\nCalling read tool.");
    assert_eq!(round1.text, "Let me check that.");
    assert_eq!(round1.calls.len(), 1);
    assert_eq!(
        round1.calls[0],
        Call {
            id: "call_read_1".into(),
            name: "read".into(),
            args: json!({ "path": "/notes/receipt.png" }),
            echo: round1.calls[0].echo.clone(),
        }
    );
    assert!(round1.calls[0].echo.is_some());

    // Round 2: send back assistant turn + tool result with image & PDF media.
    req.turns
        .push(Turn::Assistant { text: round1.text.clone(), calls: round1.calls.clone() });
    req.turns.push(Turn::ToolResults(vec![ToolResult {
        id: "call_read_1".into(),
        text: "Receipt image attached.".into(),
        ok: true,
        media: vec![
            Media { mime: "image/png".into(), data: "iVBORw0KGgo=".into() },
            Media { mime: PDF.into(), data: "JVBERi0xLjQ=".into() },
        ],
    }]));

    let round2 = openai::complete(&client, &provider, &req, &tx)
        .await
        .unwrap();
    assert_eq!(round2.text, "Total is $42.50 — café receipt.");
    assert!(round2.calls.is_empty());
    assert!(round2.cut.is_none());
}

#[tokio::test]
async fn sse_error_incomplete_and_models_401_retry() {
    let dir = TempDir::new("errors-models");
    let server = StubServer::start(|req, idx| match req.path.as_str() {
        "/v1/responses" if idx == 0 => StubResponse::sse(
            &[json!({
                "type": "error",
                "error": { "message": "weekly plan limit reached" }
            })],
            None,
        ),
        "/v1/responses" => StubResponse::sse(
            &[
                json!({ "type": "response.output_text.delta", "delta": "Partial" }),
                json!({
                    "type": "response.incomplete",
                    "response": {
                        "status": "incomplete",
                        "incomplete_details": { "reason": "max_output_tokens" }
                    }
                }),
            ],
            None,
        ),
        "/v1/models" => {
            if req.headers.get("authorization").map(String::as_str) == Some("Bearer at-old") {
                StubResponse::json("401 Unauthorized", json!({ "error": { "message": "expired" } }))
            } else {
                StubResponse::json(
                    "200 OK",
                    json!({
                        "models": [
                            {
                                "slug": "gpt-5.4",
                                "visibility": "list",
                                "context_window": 272000,
                                "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]
                            },
                            {
                                "slug": "internal-hidden",
                                "visibility": "hide"
                            }
                        ]
                    }),
                )
            }
        }
        "/api/accounts/oauth/token" => StubResponse::json(
            "200 OK",
            json!({
                "access_token": "at-new",
                "refresh_token": "rt-new",
                "expires_in": 3600,
                "scope": chatgpt::SCOPES
            }),
        ),
        other => panic!("unexpected path: {other}"),
    })
    .await;

    let creds = Credentials {
        client_id: "oaiapp_err".into(),
        ext_agent_host_id: "urn:uuid:33333333-3333-3333-3333-333333333333".into(),
        access_token: "at-old".into(),
        refresh_token: Some("rt-old".into()),
        id_token: None,
        expires_at: chrono::Utc::now().timestamp() + 3600,
        email: None,
        account_name: None,
        account_id: None,
        plan_type: None,
        scope: Some(chatgpt::SCOPES.into()),
        auth_base: Some(server.base_url.clone()),
        api_base: Some(format!("{}/v1", server.base_url)),
    };
    chatgpt::save_credentials(&dir.0, &creds).unwrap();

    let provider = Provider::for_chatgpt(&dir.0, "gpt-5.4", None, None).unwrap();
    let req = Request { turns: vec![Turn::User("hi".into())], ..Default::default() };
    let (tx, _) = unbounded_channel();
    let client = test_client();

    let err = openai::complete(&client, &provider, &req, &tx)
        .await
        .unwrap_err();
    assert_eq!(err, "provider error: weekly plan limit reached");

    let partial = openai::complete(&client, &provider, &req, &tx)
        .await
        .unwrap();
    assert_eq!(partial.text, "Partial");
    assert_eq!(partial.cut, Some(openai::OUT_OF_ROOM));

    let listed = chatgpt::list_models(&client, &dir.0, None).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "gpt-5.4");
    assert_eq!(listed[0].efforts, ["low", "high"]);
    assert_eq!(chatgpt::load_credentials(&dir.0).unwrap().access_token, "at-new");
}
