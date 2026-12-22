//! Sign in with ChatGPT (OAuth 2.0 + PKCE S256) and local token management.
//!
//! Credentials stay strictly local to this device (`<writeable_path>/chatgpt.json`,
//! `0600` on Unix) and are never synced through the vault. Inference goes straight
//! from the device to OpenAI's Responses API (`https://api.openai.com/v1/responses`)
//! under the user's ChatGPT plan.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use lb_rs::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::models::{self, ModelInfo};
use crate::store;
use crate::wire::{explain, unsent};

pub const PROVIDER_NAME: &str = "chatgpt";
pub const CREDENTIALS_FILE: &str = "chatgpt.json";
pub const DEFAULT_AUTH_BASE: &str = "https://auth.openai.com";
pub const DEFAULT_API_BASE: &str = "https://api.openai.com/v1";
pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const REQUIRED_SCOPE: &str = "chatgpt.tokens.use.direct";
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
pub const AGENT_NAME_HINT: &str = "Lockbook";
pub const DEFAULT_MODEL: &str = "gpt-5.4";
pub const DEFAULT_CALLBACK_SCHEME: &str = "lb";
/// Refresh access tokens this many seconds before they expire.
pub const EXPIRY_LEEWAY_SECS: i64 = 60;
const DEFAULT_EXPIRES_IN: i64 = 3600;
const STORE_PREFIX: &str = "chatgpt-store:";
const LOOPBACK_TTL: Duration = Duration::from_secs(600);
const LOOPBACK_IO_TIMEOUT: Duration = Duration::from_secs(5);
const LOOPBACK_MAX_HEADER_BYTES: usize = 16 * 1024;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_WINDOW: u64 = 272_000;

/// Injectable auth and API base URLs so tests run offline against a local stub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoints {
    pub auth_base: String,
    pub api_base: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::production()
    }
}

impl Endpoints {
    pub fn production() -> Self {
        Self { auth_base: DEFAULT_AUTH_BASE.to_string(), api_base: DEFAULT_API_BASE.to_string() }
    }

    pub fn custom(auth_base: impl Into<String>, api_base: impl Into<String>) -> Self {
        Self {
            auth_base: auth_base.into().trim_end_matches('/').to_string(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn authorize_url(&self) -> String {
        format!("{}/api/accounts/authorize", self.auth_base.trim_end_matches('/'))
    }

    pub fn token_url(&self) -> String {
        format!("{}/api/accounts/oauth/token", self.auth_base.trim_end_matches('/'))
    }

    pub fn models_url(&self) -> String {
        format!("{}/models", self.api_base.trim_end_matches('/'))
    }

    pub fn responses_url(&self) -> String {
        format!("{}/responses", self.api_base.trim_end_matches('/'))
    }

    fn is_production(&self) -> bool {
        self.auth_base == DEFAULT_AUTH_BASE && self.api_base == DEFAULT_API_BASE
    }
}

/// RFC 7636 PKCE S256 verifier and challenge pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn generate() -> Result<Self, String> {
        let verifier = random_token(32)?;
        Ok(Self::from_verifier(verifier))
    }

    pub fn from_verifier(verifier: String) -> Self {
        let digest = Sha256::digest(verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(digest);
        Self { verifier, challenge }
    }
}

/// State held in memory while the user completes OAuth sign-in in the browser.
#[derive(Clone, Debug)]
pub struct PendingSignIn {
    pub state: String,
    pub nonce: String,
    pub pkce: Pkce,
    pub redirect_uri: String,
    pub callback_scheme: String,
    pub client_id: String,
    pub ext_agent_host_id: String,
    pub endpoints: Endpoints,
}

impl PendingSignIn {
    /// Builds the OpenAI OAuth 2.0 + PKCE S256 authorization URL.
    pub fn authorize_url(&self) -> String {
        let mut parsed = url::Url::parse(&self.endpoints.authorize_url())
            .expect("valid ChatGPT authorize endpoint URL");
        {
            let mut pairs = parsed.query_pairs_mut();
            pairs.append_pair("response_type", "code");
            pairs.append_pair("client_id", &self.client_id);
            pairs.append_pair("redirect_uri", &self.redirect_uri);
            pairs.append_pair("scope", SCOPES);
            pairs.append_pair("resource", RESOURCE);
            pairs.append_pair("code_challenge", &self.pkce.challenge);
            pairs.append_pair("code_challenge_method", "S256");
            pairs.append_pair("state", &self.state);
            pairs.append_pair("nonce", &self.nonce);
            pairs.append_pair("ext_agent_host_id", &self.ext_agent_host_id);
            if self.client_id == DYNAMIC_CLIENT_ID {
                pairs.append_pair("agent_name_hint", AGENT_NAME_HINT);
            }
        }
        parsed.into()
    }
}

/// Parsed query parameters from an OAuth redirect callback URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackParams {
    pub code: String,
    pub state: String,
    /// Dynamically issued client_id (e.g. `oaiapp_...`) returned on first-time
    /// open-source sign-in.
    pub client_id: Option<String>,
}

/// Persisted local credentials for a signed-in ChatGPT account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    pub ext_agent_host_id: String,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    /// Unix timestamp in seconds when `access_token` expires.
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base: Option<String>,
}

impl Credentials {
    pub fn endpoints(&self) -> Endpoints {
        Endpoints {
            auth_base: self
                .auth_base
                .clone()
                .unwrap_or_else(|| DEFAULT_AUTH_BASE.to_string()),
            api_base: self
                .api_base
                .clone()
                .unwrap_or_else(|| DEFAULT_API_BASE.to_string()),
        }
    }

    pub fn needs_refresh(&self, now_secs: i64) -> bool {
        now_secs + EXPIRY_LEEWAY_SECS >= self.expires_at
    }

    pub fn label(&self) -> Option<String> {
        self.email
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.account_name.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| self.account_id.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_string)
    }

    pub fn status(&self) -> Status {
        Status {
            signed_in: !self.access_token.is_empty(),
            email: self.email.clone(),
            label: self.label(),
            plan_type: self.plan_type.clone(),
            expires_at: Some(self.expires_at),
        }
    }
}

/// Safe public summary of local ChatGPT authentication state (never includes tokens).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub signed_in: bool,
    pub email: Option<String>,
    pub label: Option<String>,
    pub plan_type: Option<String>,
    pub expires_at: Option<i64>,
}

/// Claims parsed from an OpenAI ID token or JWT access token payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JwtClaims {
    pub email: Option<String>,
    pub name: Option<String>,
    pub sub: Option<String>,
    pub account_id: Option<String>,
    pub plan_type: Option<String>,
}

/// Local loopback HTTP server that bridges `http://127.0.0.1:<port>/callback?...`
/// redirects into a custom URL scheme (`<scheme>://chatgpt/callback?...`) so
/// `ASWebAuthenticationSession` closes automatically on iOS and macOS.
pub struct LoopbackBridge {
    redirect_uri: String,
    cancel: Arc<AtomicBool>,
}

impl LoopbackBridge {
    pub fn start(callback_scheme: &str, expected_state: &str) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("bind loopback callback listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("read loopback address: {e}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("configure loopback listener: {e}"))?;

        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let scheme = callback_scheme.to_string();
        let expected_state = expected_state.to_string();

        std::thread::Builder::new()
            .name("chatgpt-oauth-loopback".into())
            .spawn(move || {
                let deadline = Instant::now() + LOOPBACK_TTL;
                while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_write_timeout(Some(LOOPBACK_IO_TIMEOUT));
                            if handle_loopback_request(&mut stream, &scheme, &expected_state) {
                                break;
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("spawn loopback callback thread: {e}"))?;

        Ok(Self { redirect_uri, cancel })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for LoopbackBridge {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn write_loopback_status(stream: &mut std::net::TcpStream, status: &str) {
    let resp = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
}

fn handle_loopback_request(
    stream: &mut std::net::TcpStream, scheme: &str, expected_state: &str,
) -> bool {
    let read_deadline = Instant::now() + LOOPBACK_IO_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let mut header_complete = false;
    let mut too_large = false;

    while let Some(remaining) = read_deadline.checked_duration_since(Instant::now()) {
        if remaining.is_zero() {
            break;
        }
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(LOOPBACK_MAX_HEADER_BYTES.saturating_sub(buf.len()));
                buf.extend_from_slice(&chunk[..take]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    header_complete = true;
                    break;
                }
                if buf.len() >= LOOPBACK_MAX_HEADER_BYTES {
                    too_large = true;
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    if too_large {
        write_loopback_status(stream, "400 Bad Request");
        return false;
    }
    if buf.is_empty() {
        return false;
    }
    if !header_complete {
        write_loopback_status(stream, "400 Bad Request");
        return false;
    }

    let req = String::from_utf8_lossy(&buf);
    let Some(first_line) = req.lines().next() else {
        write_loopback_status(stream, "400 Bad Request");
        return false;
    };
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let is_callback_path = target == "/callback" || target.starts_with("/callback?");
    if method != "GET" || !is_callback_path {
        write_loopback_status(stream, "404 Not Found");
        return false;
    }
    let query = target
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or_default()
        .replace(['\r', '\n'], "");
    let state_matches = !expected_state.is_empty()
        && url::form_urlencoded::parse(query.as_bytes())
            .any(|(k, v)| k == "state" && v == expected_state);
    if !state_matches {
        write_loopback_status(stream, "400 Bad Request");
        return false;
    }
    let location = if query.is_empty() {
        format!("{scheme}://chatgpt/callback")
    } else {
        format!("{scheme}://chatgpt/callback?{query}")
    };
    let html_location = location
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"refresh\" content=\"0;url={html_location}\">\
         <title>Returning to Lockbook</title></head>\
         <body><p>Sign-in received. Returning to Lockbook&hellip;</p>\
         <p><a href=\"{html_location}\">Continue</a></p></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 302 Found\r\n\
         Location: {location}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    true
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

/// Encodes a local data directory into the `Provider::api_key` locator used by
/// the OpenAI wire to look up and refresh tokens transparently.
pub fn store_locator(data_dir: &Path) -> String {
    format!("{STORE_PREFIX}{}", data_dir.display())
}

pub fn parse_store_locator(value: &str) -> Option<PathBuf> {
    value.strip_prefix(STORE_PREFIX).map(PathBuf::from)
}

pub fn credentials_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CREDENTIALS_FILE)
}

pub fn load_credentials(data_dir: &Path) -> Option<Credentials> {
    let bytes = std::fs::read(credentials_path(data_dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

static AUTH_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy, Default)]
struct CredentialEpoch {
    epoch: u64,
    sign_out_epoch: u64,
}

fn credential_epochs() -> &'static Mutex<HashMap<PathBuf, CredentialEpoch>> {
    static EPOCHS: OnceLock<Mutex<HashMap<PathBuf, CredentialEpoch>>> = OnceLock::new();
    EPOCHS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Monotonic counter incremented whenever local ChatGPT credentials are saved or cleared.
/// Open thread views poll this to refresh their model picker across Settings / Apple auth changes.
pub fn auth_generation() -> u64 {
    AUTH_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

pub fn save_credentials(data_dir: &Path, creds: &Credentials) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(creds).map_err(|e| e.to_string())?;
    let path = credentials_path(data_dir);
    let mut epochs = credential_epochs()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    store::write_private_atomic(&path, &bytes)?;
    let entry = epochs.entry(path).or_default();
    entry.epoch = entry.epoch.wrapping_add(1);
    AUTH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
    Ok(())
}

fn save_credentials_if_epoch(
    data_dir: &Path, expected_epoch: u64, creds: &Credentials,
) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(creds).map_err(|e| e.to_string())?;
    let path = credentials_path(data_dir);
    let mut epochs = credential_epochs()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let current = epochs.get(&path).copied().unwrap_or_default();
    if current.epoch != expected_epoch {
        return Err("ChatGPT credentials changed or signed out while refreshing".into());
    }
    store::write_private_atomic(&path, &bytes)?;
    let entry = epochs.entry(path).or_default();
    entry.epoch = entry.epoch.wrapping_add(1);
    AUTH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
    Ok(())
}

fn save_credentials_if_not_signed_out(
    data_dir: &Path, expected_sign_out_epoch: u64, creds: &Credentials,
) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(creds).map_err(|e| e.to_string())?;
    let path = credentials_path(data_dir);
    let mut epochs = credential_epochs()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let current = epochs.get(&path).copied().unwrap_or_default();
    if current.sign_out_epoch != expected_sign_out_epoch {
        return Err("ChatGPT sign-in was cancelled by sign-out".into());
    }
    store::write_private_atomic(&path, &bytes)?;
    let entry = epochs.entry(path).or_default();
    entry.epoch = entry.epoch.wrapping_add(1);
    AUTH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
    Ok(())
}

pub fn status(data_dir: &Path) -> Status {
    load_credentials(data_dir)
        .map(|c| c.status())
        .unwrap_or_default()
}

pub fn is_signed_in(data_dir: &Path) -> bool {
    load_credentials(data_dir).is_some_and(|c| !c.access_token.is_empty())
}

pub fn sign_out(data_dir: &Path) -> Result<(), String> {
    let path = credentials_path(data_dir);
    let old_api_base = {
        let mut epochs = credential_epochs()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let old_api_base = load_credentials(data_dir).map(|c| c.endpoints().api_base);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("remove {}: {err}", path.display())),
        }
        let entry = epochs.entry(path).or_default();
        entry.epoch = entry.epoch.wrapping_add(1);
        entry.sign_out_epoch = entry.sign_out_epoch.wrapping_add(1);
        AUTH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
        old_api_base
    };
    models::clear_cache_for_key(&store_locator(data_dir));
    if let Some(base) = old_api_base {
        models::clear_cache_for_url(&base);
    }
    Ok(())
}

fn sign_out_if_epoch(data_dir: &Path, expected_epoch: u64) {
    let path = credentials_path(data_dir);
    let old_api_base = {
        let mut epochs = credential_epochs()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let current = epochs.get(&path).copied().unwrap_or_default();
        if current.epoch != expected_epoch {
            return;
        }
        let old_api_base = load_credentials(data_dir).map(|c| c.endpoints().api_base);
        let _ = std::fs::remove_file(&path);
        let entry = epochs.entry(path).or_default();
        entry.epoch = entry.epoch.wrapping_add(1);
        entry.sign_out_epoch = entry.sign_out_epoch.wrapping_add(1);
        AUTH_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
        old_api_base
    };
    models::clear_cache_for_key(&store_locator(data_dir));
    if let Some(base) = old_api_base {
        models::clear_cache_for_url(&base);
    }
}

/// Starts a ChatGPT OAuth PKCE sign-in flow. Reuses the device's persisted
/// `ext_agent_host_id` and dynamically-issued `client_id` if present.
pub fn begin_sign_in(
    data_dir: &Path, redirect_uri: impl Into<String>, callback_scheme: impl Into<String>,
    endpoints: Endpoints,
) -> Result<PendingSignIn, String> {
    let existing = load_credentials(data_dir);
    let ext_agent_host_id = existing
        .as_ref()
        .map(|c| c.ext_agent_host_id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("urn:uuid:{}", Uuid::new_v4()));
    let client_id = existing
        .as_ref()
        .map(|c| c.client_id.clone())
        .filter(|id| !id.is_empty() && id != DYNAMIC_CLIENT_ID)
        .unwrap_or_else(|| DYNAMIC_CLIENT_ID.to_string());
    Ok(PendingSignIn {
        state: random_token(24)?,
        nonce: random_token(24)?,
        pkce: Pkce::generate()?,
        redirect_uri: redirect_uri.into(),
        callback_scheme: callback_scheme.into(),
        client_id,
        ext_agent_host_id,
        endpoints,
    })
}

/// Parses a callback URI (custom scheme or loopback) and checks for OAuth errors.
pub fn parse_callback(callback_url: &str) -> Result<CallbackParams, String> {
    let parsed =
        url::Url::parse(callback_url).map_err(|e| format!("invalid ChatGPT callback URL: {e}"))?;
    let mut code = None;
    let mut state = None;
    let mut client_id = None;
    let mut error = None;
    let mut error_description = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" if !v.is_empty() => code = Some(v.into_owned()),
            "state" if !v.is_empty() => state = Some(v.into_owned()),
            "client_id" if !v.is_empty() => client_id = Some(v.into_owned()),
            "error" if !v.is_empty() => error = Some(v.into_owned()),
            "error_description" if !v.is_empty() => error_description = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(err) = error {
        if err == "access_denied" {
            return Err("ChatGPT sign-in was cancelled".into());
        }
        return Err(match error_description {
            Some(desc) => format!("ChatGPT sign-in failed ({err}): {desc}"),
            None => format!("ChatGPT sign-in failed: {err}"),
        });
    }
    let code = code.ok_or("ChatGPT callback is missing authorization code")?;
    let state = state.ok_or("ChatGPT callback is missing state parameter")?;
    Ok(CallbackParams { code, state, client_id })
}

/// Validates callback state, exchanges the authorization code + PKCE verifier for
/// tokens, parses identity claims, and persists credentials atomically (`0600`).
pub async fn exchange_code(
    client: &reqwest::Client, data_dir: &Path, pending: &PendingSignIn, callback_url: &str,
) -> Result<Credentials, String> {
    let callback = parse_callback(callback_url)?;
    if callback.state != pending.state {
        return Err("ChatGPT sign-in state mismatch; please try signing in again".into());
    }
    let effective_client_id = callback
        .client_id
        .unwrap_or_else(|| pending.client_id.clone());

    let start_sign_out_epoch = {
        let epochs = credential_epochs()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        epochs
            .get(&credentials_path(data_dir))
            .map_or(0, |e| e.sign_out_epoch)
    };

    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", effective_client_id.as_str()),
        ("code", callback.code.as_str()),
        ("code_verifier", pending.pkce.verifier.as_str()),
        ("redirect_uri", pending.redirect_uri.as_str()),
        ("resource", RESOURCE),
    ];
    let token: TokenResponse = tokio::time::timeout(OAUTH_HTTP_TIMEOUT, async {
        let resp = client
            .post(pending.endpoints.token_url())
            .timeout(OAUTH_HTTP_TIMEOUT)
            .form(&form)
            .send()
            .await
            .map_err(unsent)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(explain_oauth_error(status, &body));
        }
        resp.json()
            .await
            .map_err(|e| format!("invalid token response from ChatGPT: {e}"))
    })
    .await
    .map_err(|_| "ChatGPT token request timed out".to_string())??;
    verify_granted_scope(token.scope.as_deref())?;

    let now = chrono::Utc::now().timestamp();
    let expires_in = token.expires_in.unwrap_or(DEFAULT_EXPIRES_IN).max(1);
    let claims = claims_from_tokens(token.id_token.as_deref(), &token.access_token);
    let (auth_base, api_base) = if pending.endpoints.is_production() {
        (None, None)
    } else {
        (Some(pending.endpoints.auth_base.clone()), Some(pending.endpoints.api_base.clone()))
    };
    let creds = Credentials {
        client_id: effective_client_id,
        ext_agent_host_id: pending.ext_agent_host_id.clone(),
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        id_token: token.id_token,
        expires_at: now + expires_in,
        email: claims.email,
        account_name: claims.name,
        account_id: claims.account_id.or(claims.sub),
        plan_type: claims.plan_type,
        scope: token.scope,
        auth_base,
        api_base,
    };
    save_credentials_if_not_signed_out(data_dir, start_sign_out_epoch, &creds)?;
    models::clear_cache_for_key(&store_locator(data_dir));
    Ok(creds)
}

/// Blocking wrapper around [`exchange_code`] for FFI and synchronous callers
/// (call from a background thread, never a UI thread).
pub fn exchange_code_blocking(
    data_dir: &Path, pending: &PendingSignIn, callback_url: &str,
) -> Result<Credentials, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let client = lb_rs::io::network::client_builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(OAUTH_HTTP_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(exchange_code(&client, data_dir, pending, callback_url))
}

/// Returns valid credentials for `data_dir`, proactively refreshing when within
/// `EXPIRY_LEEWAY_SECS` of expiry or whenever `force_refresh` is true.
pub async fn valid_access_token(
    client: &reqwest::Client, data_dir: &Path, endpoints_override: Option<&Endpoints>,
    force_refresh: bool,
) -> Result<Credentials, String> {
    let creds =
        load_credentials(data_dir).ok_or_else(|| "not signed in with ChatGPT".to_string())?;
    let now = chrono::Utc::now().timestamp();
    if !force_refresh && !creds.needs_refresh(now) {
        return Ok(creds);
    }
    refresh_tokens(client, data_dir, endpoints_override, Some(&creds.access_token)).await
}

/// Refreshes and rotates ChatGPT OAuth tokens under a per-path single-flight
/// lock so concurrent requests never race and burn a rotating refresh token.
pub async fn refresh_tokens(
    client: &reqwest::Client, data_dir: &Path, endpoints_override: Option<&Endpoints>,
    failed_access_token: Option<&str>,
) -> Result<Credentials, String> {
    let lock = refresh_lock(data_dir);
    let _guard = lock.lock().await;

    let (current, start_epoch) = {
        let epochs = credential_epochs()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let epoch = epochs
            .get(&credentials_path(data_dir))
            .map_or(0, |e| e.epoch);
        let creds =
            load_credentials(data_dir).ok_or_else(|| "not signed in with ChatGPT".to_string())?;
        (creds, epoch)
    };
    let now = chrono::Utc::now().timestamp();
    if let Some(failed) = failed_access_token {
        if current.access_token != failed && !current.needs_refresh(now) {
            return Ok(current);
        }
    } else if !current.needs_refresh(now) {
        return Ok(current);
    }

    let refresh_token = current
        .refresh_token
        .as_deref()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            "ChatGPT session expired and has no refresh token; please sign in again".to_string()
        })?;
    let endpoints = endpoints_override
        .cloned()
        .unwrap_or_else(|| current.endpoints());

    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", current.client_id.as_str()),
        ("refresh_token", refresh_token),
        ("resource", RESOURCE),
    ];
    let outcome: Result<TokenResponse, (Option<(reqwest::StatusCode, String)>, String)> =
        tokio::time::timeout(OAUTH_HTTP_TIMEOUT, async {
            let resp = client
                .post(endpoints.token_url())
                .timeout(OAUTH_HTTP_TIMEOUT)
                .form(&form)
                .send()
                .await
                .map_err(|e| (None, unsent(e)))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let msg = explain_oauth_error(status, &body);
                return Err((Some((status, body)), msg));
            }
            resp.json()
                .await
                .map_err(|e| (None, format!("invalid token refresh response from ChatGPT: {e}")))
        })
        .await
        .map_err(|_| "ChatGPT token refresh timed out".to_string())?;
    let token = match outcome {
        Ok(token) => token,
        Err((Some((status, body)), msg)) => {
            if is_revoked_grant(status, &body) {
                sign_out_if_epoch(data_dir, start_epoch);
                return Err("ChatGPT session expired; please sign in again".into());
            }
            return Err(msg);
        }
        Err((None, msg)) => return Err(msg),
    };
    verify_granted_scope(token.scope.as_deref())?;

    let now = chrono::Utc::now().timestamp();
    let expires_in = token.expires_in.unwrap_or(DEFAULT_EXPIRES_IN).max(1);
    let id_token = token.id_token.or_else(|| current.id_token.clone());
    let claims = claims_from_tokens(id_token.as_deref(), &token.access_token);

    let updated = Credentials {
        client_id: current.client_id,
        ext_agent_host_id: current.ext_agent_host_id,
        access_token: token.access_token,
        refresh_token: token.refresh_token.or(current.refresh_token),
        id_token,
        expires_at: now + expires_in,
        email: claims.email.or(current.email),
        account_name: claims.name.or(current.account_name),
        account_id: claims.account_id.or(claims.sub).or(current.account_id),
        plan_type: claims.plan_type.or(current.plan_type),
        scope: token.scope.or(current.scope),
        auth_base: current.auth_base,
        api_base: current.api_base,
    };
    save_credentials_if_epoch(data_dir, start_epoch, &updated)?;
    Ok(updated)
}

/// Fetches models available to the signed-in ChatGPT account, retrying once on
/// `401 Unauthorized` after refreshing the OAuth token.
pub async fn list_models(
    client: &reqwest::Client, data_dir: &Path, endpoints_override: Option<&Endpoints>,
) -> Result<Vec<ModelInfo>, String> {
    let mut creds = valid_access_token(client, data_dir, endpoints_override, false).await?;
    let endpoints = endpoints_override
        .cloned()
        .unwrap_or_else(|| creds.endpoints());
    let url = endpoints.models_url();

    let mut resp = client
        .get(&url)
        .timeout(OAUTH_HTTP_TIMEOUT)
        .bearer_auth(&creds.access_token)
        .send()
        .await
        .map_err(unsent)?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        let failed_token = creds.access_token.clone();
        creds = refresh_tokens(client, data_dir, endpoints_override, Some(&failed_token)).await?;
        resp = client
            .get(&url)
            .timeout(OAUTH_HTTP_TIMEOUT)
            .bearer_auth(&creds.access_token)
            .send()
            .await
            .map_err(unsent)?;
    }
    if !resp.status().is_success() {
        return Err(explain(resp.status(), &resp.text().await.unwrap_or_default()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("invalid models response: {e}"))?;
    Ok(parse_models_response(&body))
}

/// Parses OpenAI `/v1/models` responses in either SIWC (`{"models": [...]}`)
/// or standard (`{"data": [...]}`) shape.
pub fn parse_models_response(body: &Value) -> Vec<ModelInfo> {
    let entries = body
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| body.get("data").and_then(Value::as_array));
    let Some(entries) = entries else {
        return Vec::new();
    };
    let has_explicit_visibility = entries
        .iter()
        .any(|m| m.get("visibility").and_then(Value::as_str).is_some());

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        let Some(id) = entry
            .get("slug")
            .or_else(|| entry.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if has_explicit_visibility {
            if entry.get("visibility").and_then(Value::as_str) != Some("list") {
                continue;
            }
        } else if !is_chatgpt_model(id) {
            continue;
        }
        if !seen.insert(id.to_string()) {
            continue;
        }
        let window = entry
            .get("context_window")
            .or_else(|| entry.get("max_input_tokens"))
            .and_then(Value::as_u64)
            .or(Some(DEFAULT_WINDOW));
        let output = entry
            .get("max_output_tokens")
            .or_else(|| entry.get("max_tokens"))
            .and_then(Value::as_u64);
        let efforts = parse_efforts(entry, id);
        let sees = match entry.get("input_modalities").and_then(Value::as_array) {
            Some(mods) => mods.iter().any(|m| m.as_str() == Some("image")),
            None => true,
        };
        out.push(ModelInfo { id: id.to_string(), window, output, efforts, sees });
    }
    out
}

/// Curated fallback models offered when signed in to ChatGPT but `/models`
/// could not be reached.
pub fn fallback_models() -> Vec<ModelInfo> {
    let high = vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()];
    let standard = vec!["low".into(), "medium".into(), "high".into()];
    vec![
        ModelInfo {
            id: DEFAULT_MODEL.into(),
            window: Some(DEFAULT_WINDOW),
            output: None,
            efforts: high.clone(),
            sees: true,
        },
        ModelInfo {
            id: "gpt-5.4-mini".into(),
            window: Some(DEFAULT_WINDOW),
            output: None,
            efforts: standard,
            sees: true,
        },
        ModelInfo {
            id: "gpt-5.3-codex".into(),
            window: Some(DEFAULT_WINDOW),
            output: None,
            efforts: high,
            sees: true,
        },
    ]
}

/// Returns whether a model id belongs to OpenAI / ChatGPT rather than Anthropic or Apple.
pub fn is_chatgpt_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.starts_with("gpt-")
        || lower.starts_with("chatgpt-")
        || lower.starts_with("codex-")
        || matches!(lower.as_str(), "o1" | "o3" | "o4")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
}

/// Decodes the payload segment of a JWT without panicking on malformed input.
pub fn parse_jwt_claims(token: &str) -> JwtClaims {
    let mut parts = token.split('.');
    let Some(_) = parts.next() else {
        return JwtClaims::default();
    };
    let Some(payload) = parts.next() else {
        return JwtClaims::default();
    };
    let decoded = URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| URL_SAFE.decode(payload));
    let Ok(bytes) = decoded else {
        return JwtClaims::default();
    };
    let Ok(json) = serde_json::from_slice::<Value>(&bytes) else {
        return JwtClaims::default();
    };
    let str_at = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let profile = &json["https://api.openai.com/profile"];
    let auth = &json["https://api.openai.com/auth"];
    JwtClaims {
        email: str_at(&json, "email").or_else(|| str_at(profile, "email")),
        name: str_at(&json, "name").or_else(|| str_at(profile, "name")),
        sub: str_at(&json, "sub"),
        account_id: str_at(auth, "chatgpt_account_id")
            .or_else(|| str_at(auth, "chatgpt_user_id"))
            .or_else(|| str_at(&json, "account_id")),
        plan_type: str_at(auth, "chatgpt_plan_type").or_else(|| str_at(&json, "plan_type")),
    }
}

fn claims_from_tokens(id_token: Option<&str>, access_token: &str) -> JwtClaims {
    let id = id_token.map(parse_jwt_claims).unwrap_or_default();
    let access = parse_jwt_claims(access_token);
    JwtClaims {
        email: id.email.or(access.email),
        name: id.name.or(access.name),
        sub: id.sub.or(access.sub),
        account_id: id.account_id.or(access.account_id),
        plan_type: id.plan_type.or(access.plan_type),
    }
}

fn parse_efforts(entry: &Value, id: &str) -> Vec<String> {
    if let Some(levels) = entry
        .get("supported_reasoning_levels")
        .and_then(Value::as_array)
    {
        let parsed: Vec<String> = levels
            .iter()
            .filter_map(|v| {
                v.as_str()
                    .or_else(|| v.get("effort").and_then(Value::as_str))
                    .map(str::to_string)
            })
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(efforts) = entry.get("reasoning_efforts").and_then(Value::as_array) {
        let parsed: Vec<String> = efforts
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if id.starts_with("gpt-5")
        || id.starts_with("o1")
        || id.starts_with("o3")
        || id.starts_with("o4")
        || id.contains("codex")
    {
        vec!["low".into(), "medium".into(), "high".into()]
    } else {
        Vec::new()
    }
}

fn verify_granted_scope(scope: Option<&str>) -> Result<(), String> {
    let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if scope.split_whitespace().any(|s| s == REQUIRED_SCOPE) {
        Ok(())
    } else {
        Err("ChatGPT plan usage permission was not granted; check your plan or sign in again"
            .into())
    }
}

fn explain_oauth_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(json) = serde_json::from_str::<Value>(body) {
        if let Some(desc) = json
            .get("error_description")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return format!("{status}: {desc}");
        }
        if let Some(err) = json
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return format!("{status}: {err}");
        }
    }
    explain(status, body)
}

fn is_revoked_grant(status: reqwest::StatusCode, body: &str) -> bool {
    if status != reqwest::StatusCode::BAD_REQUEST && status != reqwest::StatusCode::UNAUTHORIZED {
        return false;
    }
    if let Ok(json) = serde_json::from_str::<Value>(body) {
        if let Some(code) = json
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| json["error"]["code"].as_str())
        {
            return matches!(
                code,
                "invalid_grant" | "refresh_token_revoked" | "refresh_token_expired"
            );
        }
    }
    body.contains("invalid_grant")
}

fn random_token(num_bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::getrandom(&mut buf).map_err(|e| format!("random generation failed: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn refresh_lock(data_dir: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .entry(credentials_path(data_dir))
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector.
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(pkce.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn jwt_claims_extract_email_and_openai_plan() {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(
            json!({
                "sub": "user-123",
                "email": "ada@example.com",
                "name": "Ada Lovelace",
                "https://api.openai.com/auth": {
                    "chatgpt_plan_type": "plus",
                    "chatgpt_account_id": "acct-99"
                }
            })
            .to_string(),
        );
        let jwt = format!("{header}.{payload}.sig");
        let claims = parse_jwt_claims(&jwt);
        assert_eq!(claims.email.as_deref(), Some("ada@example.com"));
        assert_eq!(claims.name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(claims.account_id.as_deref(), Some("acct-99"));
        assert_eq!(claims.plan_type.as_deref(), Some("plus"));
    }

    #[test]
    fn parse_models_handles_siwc_and_standard_shapes() {
        let siwc = json!({
            "models": [
                {
                    "slug": "gpt-5.4",
                    "visibility": "list",
                    "context_window": 272000,
                    "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}],
                    "input_modalities": ["text", "image"]
                },
                {
                    "slug": "hidden-model",
                    "visibility": "hide"
                }
            ]
        });
        let parsed = parse_models_response(&siwc);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "gpt-5.4");
        assert_eq!(parsed[0].window, Some(272_000));
        assert_eq!(parsed[0].efforts, ["low", "high"]);
        assert!(parsed[0].sees);

        let standard = json!({
            "data": [
                { "id": "gpt-5.4-mini" },
                { "id": "text-embedding-3-large" }
            ]
        });
        let parsed = parse_models_response(&standard);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "gpt-5.4-mini");
    }
}
