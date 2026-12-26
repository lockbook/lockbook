use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::models::ModelInfo;
use crate::provider::Provider;
use crate::wire::unsent;

pub const PREFIX: &str = "chatgpt:";
pub const USAGE: &str = "https://chatgpt.com/settings/usage";
pub(crate) const NAME: &str = "chatgpt";
const API: &str = "https://api.openai.com/v1";
const ISSUER: &str = "https://auth.openai.com";
const REGISTERING: &str = "dynamic_agent_client";
const AGENT: &str = "Lockbook";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const PLAN: &str = "chatgpt.tokens.use.direct";
const PORT: u16 = 1455;
const CALLBACK: &str = "/auth/callback";
const RETURN: &str = "lb://chatgpt";
const FILE: &str = "chatgpt.json";
const PATIENCE: Duration = Duration::from_secs(600);
const TICK: Duration = Duration::from_millis(150);
const ASLEEP: Duration = Duration::from_secs(2);
const LIFETIME: i64 = 3600;
const EARLY: i64 = 20 * 60;
const LATE: i64 = 60;
const SIGNED_OUT: &str = "Continue with ChatGPT to use its models.";
const ENDED: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];

static HELD: Mutex<()> = Mutex::new(());
static LISTED: Mutex<Vec<(PathBuf, Vec<ModelInfo>)>> = Mutex::new(Vec::new());
static REJECTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn is(model: &str) -> bool {
    model.starts_with(PREFIX)
}

pub(crate) fn slug(model: &str) -> &str {
    model.strip_prefix(PREFIX).unwrap_or(model)
}

pub(crate) fn reject(token: &str) {
    let mut rejected = REJECTED.lock().unwrap();
    rejected.push(token.to_string());
    let stale = rejected.len().saturating_sub(8);
    rejected.drain(..stale);
}

pub fn signed_in(lb: &Lb) -> bool {
    Kept::read(&path(lb)).access_token.is_some()
}

pub fn sign_in(lb: &Lb, stop: &AtomicBool, open: impl FnOnce(String)) -> Result<bool, String> {
    attempt(&Openai::real(), &path(lb), stop, open)
}

pub fn sign_out(lb: &Lb) -> Result<(), String> {
    leave(&Openai::real(), &path(lb))
}

pub(crate) fn models(lb: &Lb) -> Vec<ModelInfo> {
    listed(&Openai::real(), &path(lb)).unwrap_or_default()
}

pub fn unlisted(lb: &Lb) -> Option<String> {
    trouble(&Openai::real(), &path(lb))
}

pub(crate) fn provider(
    lb: &Lb, asked: Option<&str>, effort: Option<&str>,
) -> Result<Provider, String> {
    let (openai, at) = (Openai::real(), path(lb));
    let token = fresh(&openai, &at)?;
    let all = listed(&openai, &at).unwrap_or_default();
    let listed = match asked {
        Some(asked) => all.into_iter().find(|m| m.id == asked),
        None => all.into_iter().next(),
    };
    let model = asked
        .map(str::to_string)
        .or(listed.as_ref().map(|m| m.id.clone()))
        .ok_or("ChatGPT listed no models for this account")?;
    let takes = |effort: &&str| {
        listed
            .as_ref()
            .is_some_and(|m| m.efforts.iter().any(|e| e == effort))
    };
    Ok(Provider {
        name: NAME.into(),
        base_url: openai.api,
        api_key: Some(token),
        model,
        effort: effort.filter(takes).map(str::to_string),
        listed,
    })
}

fn path(lb: &Lb) -> PathBuf {
    PathBuf::from(lb.get_config().writeable_path).join(FILE)
}

fn hold() -> MutexGuard<'static, ()> {
    HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn unlist(at: &Path) {
    LISTED.lock().unwrap().retain(|(of, _)| of != at);
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn random() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn block<T>(work: impl Future<Output = T>) -> Result<T, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(rt.block_on(work))
}

fn client() -> Result<reqwest::Client, String> {
    lb_rs::io::network::client_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
}

fn encode(pairs: &[(&str, &str)]) -> String {
    let pairs: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", urlencoding::encode(value)))
        .collect();
    pairs.join("&")
}

#[derive(Clone)]
struct Openai {
    authorize: String,
    token: String,
    discovery: String,
    api: String,
}

impl Openai {
    fn real() -> Openai {
        Openai {
            authorize: format!("{ISSUER}/api/accounts/authorize"),
            token: format!("{ISSUER}/api/accounts/oauth/token"),
            discovery: format!("{ISSUER}/.well-known/openid-configuration"),
            api: API.into(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    ext_agent_host_id: String,
    client_id: Option<String>,
    issuer: Option<String>,
    subject: Option<String>,
    email: Option<String>,
    id_token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<i64>,
    earliest_refresh_at: Option<Value>,
    scopes: Vec<String>,
    saved_at: Option<String>,
}

#[derive(Deserialize)]
struct Granted {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
    earliest_refresh_at: Option<Value>,
}

#[derive(PartialEq)]
enum Due {
    Later,
    Now,
    Past,
}

enum Refused {
    Ended(String),
    Failed(String),
}

impl Refused {
    fn why(self) -> String {
        match self {
            Refused::Ended(why) | Refused::Failed(why) => why,
        }
    }
}

impl Kept {
    fn read(at: &Path) -> Kept {
        let bytes = std::fs::read(at).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    fn hosted(at: &Path) -> Result<Kept, String> {
        let mut kept = Kept::read(at);
        if kept.ext_agent_host_id.is_empty() {
            kept.ext_agent_host_id = format!("urn:uuid:{}", Uuid::new_v4());
            kept.write(at)?;
        }
        Ok(kept)
    }

    fn write(&self, at: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let staged = at.with_extension("json.new");
        let _ = std::fs::remove_file(&staged);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&staged).map_err(|e| e.to_string())?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| std::fs::rename(&staged, at))
            .map_err(|e| e.to_string())
    }

    fn take(&mut self, granted: Granted) {
        self.access_token = Some(granted.access_token);
        self.refresh_token = granted.refresh_token.or(self.refresh_token.take());
        self.id_token = granted.id_token.or(self.id_token.take());
        self.token_type = granted.token_type.or(self.token_type.take());
        self.expires_in = granted.expires_in;
        self.earliest_refresh_at = granted.earliest_refresh_at;
        if let Some(scope) = granted.scope {
            self.scopes = scope.split_whitespace().map(str::to_string).collect();
        }
        self.saved_at = Some(Utc::now().to_rfc3339());
    }

    fn end(&mut self) {
        (self.access_token, self.refresh_token) = (None, None);
        (self.expires_in, self.earliest_refresh_at, self.saved_at) = (None, None, None);
        self.scopes.clear();
    }

    fn due(&self, now: i64) -> Due {
        let saved = self
            .saved_at
            .as_deref()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok());
        let Some(saved) = saved else { return Due::Past };
        let expires = saved.timestamp() + self.expires_in.unwrap_or(LIFETIME);
        let earliest = self.earliest_refresh_at.as_ref().and_then(moment);
        if now >= expires - LATE {
            Due::Past
        } else if now >= (expires - EARLY).max(earliest.unwrap_or(i64::MIN)) {
            Due::Now
        } else {
            Due::Later
        }
    }
}

fn moment(value: &Value) -> Option<i64> {
    let seconds = |at: i64| if at > 99_999_999_999 { at / 1000 } else { at };
    match value {
        Value::Number(at) => at.as_i64().map(seconds),
        Value::String(at) => {
            let dated = || {
                DateTime::parse_from_rfc3339(at)
                    .ok()
                    .map(|at| at.timestamp())
            };
            at.parse().ok().map(seconds).or_else(dated)
        }
        _ => None,
    }
}

fn fresh(openai: &Openai, at: &Path) -> Result<String, String> {
    let _one = hold();
    let mut kept = Kept::read(at);
    let access = kept.access_token.clone().ok_or(SIGNED_OUT)?;
    let rejected = REJECTED.lock().unwrap().contains(&access);
    let due = if rejected { Due::Past } else { kept.due(now()) };
    if due == Due::Later {
        return Ok(access);
    }
    match block(renew(openai, &kept))? {
        Ok(granted) => {
            kept.take(granted);
            kept.write(at)?;
            Ok(kept.access_token.unwrap_or_default())
        }
        Err(Refused::Ended(why)) => {
            kept.end();
            kept.write(at)?;
            unlist(at);
            Err(format!("Your ChatGPT sign-in ended ({why}). Continue with ChatGPT again."))
        }
        Err(Refused::Failed(_)) if due == Due::Now => Ok(access),
        Err(Refused::Failed(why)) => Err(format!("Couldn't renew your ChatGPT sign-in: {why}")),
    }
}

async fn renew(openai: &Openai, kept: &Kept) -> Result<Granted, Refused> {
    let missing = || Refused::Ended("nothing to renew it with".into());
    let client_id = kept.client_id.as_deref().ok_or_else(missing)?;
    let token = kept.refresh_token.as_deref().ok_or_else(missing)?;
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", token),
        ("resource", API),
    ];
    grant(openai, &form).await
}

async fn grant(openai: &Openai, form: &[(&str, &str)]) -> Result<Granted, Refused> {
    let sent = client()
        .map_err(Refused::Failed)?
        .post(&openai.token)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(encode(form))
        .send()
        .await;
    let resp = sent.map_err(|err| Refused::Failed(unsent(err)))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if status.is_success() {
        let unreadable = |_| Refused::Failed("ChatGPT's answer couldn't be read".into());
        return serde_json::from_str(&text).map_err(unreadable);
    }
    let said: Value = serde_json::from_str(&text).unwrap_or_default();
    let error = &said["error"];
    let code = error.as_str().or(error["code"].as_str());
    let code = code.or(said["code"].as_str()).unwrap_or_default();
    let detail = said["error_description"]
        .as_str()
        .or(error["message"].as_str())
        .or(said["message"].as_str())
        .unwrap_or_default();
    let why: Vec<String> = [status.to_string(), code.to_string(), detail.to_string()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let why = why.join(": ");
    Err(if ENDED.contains(&code) { Refused::Ended(why) } else { Refused::Failed(why) })
}

fn listed(openai: &Openai, at: &Path) -> Result<Vec<ModelInfo>, String> {
    let kept = |(of, models): &(PathBuf, Vec<ModelInfo>)| (of == at).then(|| models.clone());
    if let Some(models) = LISTED.lock().unwrap().iter().find_map(kept) {
        return Ok(models);
    }
    let token = fresh(openai, at)?;
    let models = block(list(openai, &token))??;
    LISTED
        .lock()
        .unwrap()
        .push((at.to_path_buf(), models.clone()));
    Ok(models)
}

async fn list(openai: &Openai, token: &str) -> Result<Vec<ModelInfo>, String> {
    let resp = client()?
        .get(format!("{}/models", openai.api))
        .bearer_auth(token)
        .send()
        .await
        .map_err(unsent)?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(crate::wire::openai::refused(status, &text, None));
    }
    let said: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let shown = said["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| model["visibility"] == "list");
    let info = |model: &Value| {
        let levels = model["supported_reasoning_levels"].as_array();
        let efforts = levels
            .into_iter()
            .flatten()
            .filter_map(|level| level["effort"].as_str())
            .map(str::to_string)
            .collect();
        let takes = model["input_modalities"].as_array();
        Some(ModelInfo {
            id: format!("{PREFIX}{}", model["slug"].as_str()?),
            window: model["context_window"].as_u64(),
            output: None,
            efforts,
            sees: takes.is_some_and(|takes| takes.iter().any(|kind| kind == "image")),
        })
    };
    Ok(shown.filter_map(info).collect())
}

fn trouble(openai: &Openai, at: &Path) -> Option<String> {
    match listed(openai, at) {
        Ok(models) if models.is_empty() => {
            Some("ChatGPT listed no models for this account.".into())
        }
        Ok(_) => None,
        Err(why) => Some(format!("ChatGPT didn't list its models: {why}")),
    }
}

fn leave(openai: &Openai, at: &Path) -> Result<(), String> {
    let kept = {
        let _one = hold();
        let kept = Kept::read(at);
        let host = kept.ext_agent_host_id.clone();
        Kept { ext_agent_host_id: host, ..Default::default() }.write(at)?;
        unlist(at);
        kept
    };
    let (Some(client_id), Some(token)) = (kept.client_id, kept.refresh_token) else {
        return Ok(());
    };
    block(revoke(openai, &client_id, &token))?.map_err(|why| {
        format!(
            "Signed out on this device, but ChatGPT didn't confirm it ({why}). \
             You can disconnect Lockbook in ChatGPT's settings."
        )
    })
}

async fn revoke(openai: &Openai, client_id: &str, token: &str) -> Result<(), String> {
    let client = client()?;
    let found = client.get(&openai.discovery).send().await;
    let found: Value = found.map_err(unsent)?.json().await.unwrap_or_default();
    let endpoint = found["revocation_endpoint"]
        .as_str()
        .ok_or("no way to revoke was listed")?;
    let form = [("token", token), ("token_type_hint", "refresh_token"), ("client_id", client_id)];
    let sent = client
        .post(endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(encode(&form))
        .send()
        .await;
    let status = sent.map_err(unsent)?.status();
    if status.is_success() { Ok(()) } else { Err(status.to_string()) }
}

fn attempt(
    openai: &Openai, at: &Path, stop: &AtomicBool, open: impl FnOnce(String),
) -> Result<bool, String> {
    let kept = {
        let _one = hold();
        Kept::hosted(at)?
    };
    let mut door = Door::open()?;
    let redirect = format!("http://127.0.0.1:{}{CALLBACK}", door.port);
    let (state, nonce, verifier) = (random(), random(), random());
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::encode_config(digest.as_slice(), base64::URL_SAFE_NO_PAD);
    let registered = kept.client_id.clone();
    let mut asked = vec![
        ("client_id", registered.as_deref().unwrap_or(REGISTERING)),
        ("ext_agent_host_id", kept.ext_agent_host_id.as_str()),
        ("response_type", "code"),
        ("redirect_uri", redirect.as_str()),
        ("scope", SCOPE),
        ("resource", API),
        ("state", state.as_str()),
        ("nonce", nonce.as_str()),
        ("code_challenge_method", "S256"),
        ("code_challenge", challenge.as_str()),
    ];
    let hints = [("id_token_hint", &kept.id_token), ("login_hint", &kept.email)];
    match registered {
        None => asked.push(("agent_name_hint", AGENT)),
        Some(_) => asked.extend(
            hints
                .iter()
                .filter_map(|(name, hint)| Some((*name, hint.as_deref()?))),
        ),
    }
    open(format!("{}?{}", openai.authorize, encode(&asked)));

    let Some(back) = door.wait(&state, stop)? else { return Ok(false) };
    drop(door);
    let client_id = match (registered, back.client_id) {
        (None, Some(issued)) if issued != REGISTERING => issued,
        (None, _) => return Err("ChatGPT didn't finish registering Lockbook. Try again.".into()),
        (Some(registered), Some(other)) if other != registered => {
            return Err("ChatGPT answered for a different app than Lockbook.".into());
        }
        (Some(registered), _) => registered,
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("code", back.code.as_str()),
        ("code_verifier", verifier.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("resource", API),
    ];
    let mut granted = block(grant(openai, &form))?.map_err(Refused::why)?;
    granted.scope = granted.scope.or(back.scope);
    let who = identity(granted.id_token.as_deref(), &client_id, &nonce, now())?;

    let _one = hold();
    let mut kept = Kept::read(at);
    let other = kept.subject.as_ref().is_some_and(|had| *had != who.subject);
    if kept.client_id.is_some() && other {
        let host = kept.ext_agent_host_id.clone();
        Kept { ext_agent_host_id: host, ..Default::default() }.write(at)?;
        unlist(at);
        return Err("That's a different ChatGPT account from the one Lockbook was signed in \
                    with here. Continue with ChatGPT once more to use it."
            .into());
    }
    kept.take(granted);
    if !kept.scopes.iter().any(|scope| scope == PLAN) {
        return Err("That sign-in didn't let Lockbook use your ChatGPT plan.".into());
    }
    kept.client_id = Some(client_id);
    kept.issuer = Some(ISSUER.into());
    kept.subject = Some(who.subject);
    kept.email = who.email;
    kept.write(at)?;
    unlist(at);
    Ok(true)
}

struct Who {
    subject: String,
    email: Option<String>,
}

fn identity(id_token: Option<&str>, client_id: &str, nonce: &str, now: i64) -> Result<Who, String> {
    let token = id_token.ok_or("ChatGPT's answer had no ID token")?;
    let payload = token.split('.').nth(1).unwrap_or_default();
    let payload = base64::decode_config(payload, base64::URL_SAFE_NO_PAD).unwrap_or_default();
    let claims: Value = serde_json::from_slice(&payload).unwrap_or_default();
    let audience = match &claims["aud"] {
        Value::Array(all) => all.iter().any(|aud| aud == client_id),
        aud => aud == client_id,
    };
    let checks = [
        (claims["iss"] == ISSUER, "issuer"),
        (audience, "audience"),
        (claims["exp"].as_i64().is_some_and(|exp| exp > now), "expiry"),
        (claims["nonce"] == nonce, "nonce"),
        (claims["sub"].as_str().is_some_and(|sub| !sub.is_empty()), "subject"),
    ];
    if let Some((_, what)) = checks.iter().find(|(ok, _)| !ok) {
        return Err(format!("ChatGPT's ID token has the wrong {what}"));
    }
    let text = |claim: &Value| claim.as_str().map(str::to_string);
    Ok(Who { subject: text(&claims["sub"]).unwrap_or_default(), email: text(&claims["email"]) })
}

struct Door {
    listener: Option<TcpListener>,
    port: u16,
}

struct Back {
    code: String,
    client_id: Option<String>,
    scope: Option<String>,
}

fn listen(port: u16) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

impl Door {
    fn open() -> Result<Door, String> {
        let listener = listen(PORT)
            .or_else(|_| listen(0))
            .map_err(|e| format!("Couldn't listen for ChatGPT's answer: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        Ok(Door { listener: Some(listener), port })
    }

    fn wait(&mut self, state: &str, stop: &AtomicBool) -> Result<Option<Back>, String> {
        let began = SystemTime::now();
        let mut last = began;
        loop {
            let now = SystemTime::now();
            let waited = now.duration_since(began).unwrap_or_default();
            if stop.load(Ordering::Relaxed) || waited > PATIENCE {
                return Ok(None);
            }
            let slept = now.duration_since(last).unwrap_or_default() > ASLEEP;
            last = now;
            let heard = match &self.listener {
                Some(listener) => listener.accept().map(|(stream, _)| stream),
                None => Err(ErrorKind::NotConnected.into()),
            };
            match heard {
                Ok(stream) => {
                    if let Some(back) = answer(stream, state)? {
                        return Ok(Some(back));
                    }
                    last = SystemTime::now();
                }
                Err(err) => {
                    if slept || err.kind() != ErrorKind::WouldBlock {
                        self.listener = None;
                        self.listener = listen(self.port).ok();
                    }
                    std::thread::sleep(TICK);
                }
            }
        }
    }
}

fn answer(mut stream: TcpStream, state: &str) -> Result<Option<Back>, String> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let mut head = Vec::new();
    let mut chunk = [0u8; 2048];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") && head.len() < 32 * 1024 {
        match stream.read(&mut chunk) {
            Ok(read) if read > 0 => head.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let target = head.split_whitespace().nth(1).unwrap_or_default();
    let query = target
        .strip_prefix(CALLBACK)
        .and_then(|rest| rest.strip_prefix('?'))
        .unwrap_or_default();
    let said = |name: &str| {
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let (_, value) = pairs.find(|(key, _)| *key == name)?;
        let value = value.replace('+', " ");
        Some(urlencoding::decode(&value).ok()?.into_owned())
    };
    if said("state").as_deref() != Some(state) {
        reply(&mut stream, "404 Not Found", None, "Nothing here.");
        return Ok(None);
    }
    let home = cfg!(target_os = "ios").then_some(RETURN);
    if let Some(error) = said("error") {
        reply(&mut stream, "200 OK", home, "ChatGPT sign-in didn't finish. Return to Lockbook.");
        let detail = said("error_description").unwrap_or_default();
        return Err(match error.as_str() {
            "access_denied" => "ChatGPT sign-in was declined.".into(),
            _ => format!("ChatGPT sign-in failed: {error} {detail}")
                .trim()
                .to_string(),
        });
    }
    let Some(code) = said("code") else {
        reply(&mut stream, "400 Bad Request", None, "No code.");
        return Ok(None);
    };
    reply(&mut stream, "200 OK", home, "Signed in. Return to Lockbook.");
    Ok(Some(Back { code, client_id: said("client_id"), scope: said("scope") }))
}

fn reply(stream: &mut TcpStream, status: &str, home: Option<&str>, text: &str) {
    let (status, location) = match home {
        Some(home) => ("302 Found", format!("Location: {home}\r\n")),
        None => (status, String::new()),
    };
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <title>Lockbook</title><p style=\"font: 17px system-ui; margin: 3em\">{text}</p>"
    );
    let reply = format!(
        "HTTP/1.1 {status}\r\n{location}Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::channel;

    use serde_json::json;

    use super::*;
    use crate::mock;

    fn home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("lb-chatgpt-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        home.join(FILE)
    }

    fn openai(base: &str) -> Openai {
        Openai {
            authorize: format!("{base}/authorize"),
            token: format!("{base}/token"),
            discovery: format!("{base}/discovery"),
            api: base.to_string(),
        }
    }

    fn answer(status: &str, body: &Value) -> String {
        let body = body.to_string();
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn id_token(claims: &Value) -> String {
        let part =
            |value: &Value| base64::encode_config(value.to_string(), base64::URL_SAFE_NO_PAD);
        format!("{}.{}.unsigned", part(&json!({ "alg": "RS256" })), part(claims))
    }

    fn claims(client_id: &str, nonce: &str, subject: &str) -> Value {
        json!({
            "iss": ISSUER,
            "aud": client_id,
            "exp": now() + 600,
            "nonce": nonce,
            "sub": subject,
            "email": "user@example.com",
        })
    }

    fn granted(access: &str, refresh: &str, id_token: Option<String>) -> Value {
        json!({
            "access_token": access,
            "refresh_token": refresh,
            "id_token": id_token,
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke",
            "earliest_refresh_at": now() + 2400,
        })
    }

    fn asked(url: &str, name: &str) -> Option<String> {
        let query = url.split_once('?')?.1;
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let (_, value) = pairs.find(|(key, _)| *key == name)?;
        Some(urlencoding::decode(value).unwrap().into_owned())
    }

    fn browse(redirect: &str, query: &str) -> String {
        let at = redirect.strip_prefix("http://").unwrap();
        let (host, path) = at.split_once('/').unwrap();
        let mut stream = TcpStream::connect(host).unwrap();
        let request = format!("GET /{path}?{query} HTTP/1.1\r\nHost: {host}\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        reply
    }

    fn signed_in_since(at: &Path, minutes: i64) -> Kept {
        let saved = Utc::now() - chrono::Duration::minutes(minutes);
        let kept = Kept {
            ext_agent_host_id: "urn:uuid:host".into(),
            client_id: Some("oaiapp_1".into()),
            subject: Some("user-1".into()),
            id_token: Some("ID".into()),
            access_token: Some("AT".into()),
            refresh_token: Some("RT".into()),
            expires_in: Some(3600),
            scopes: vec![PLAN.into()],
            saved_at: Some(saved.to_rfc3339()),
            ..Default::default()
        };
        kept.write(at).unwrap();
        kept
    }

    #[test]
    fn a_first_sign_in_registers_and_a_later_one_reuses_it() {
        let at = home();
        let nonce = Arc::new(Mutex::new(String::new()));
        let (bodies, exchanged) = channel();
        let signing = nonce.clone();
        let base = mock::serve_each(move |body| {
            let _ = bodies.send(body.to_string());
            let nonce = signing.lock().unwrap().clone();
            let token = id_token(&claims("oaiapp_1", &nonce, "user-1"));
            answer("200 OK", &granted("AT", "RT", Some(token)))
        });
        let openai = openai(&base);
        let stop = AtomicBool::new(false);
        let (urls, opened) = channel();
        let open = |callback: &'static str| {
            let (nonce, urls) = (nonce.clone(), urls.clone());
            move |url: String| {
                *nonce.lock().unwrap() = asked(&url, "nonce").unwrap();
                let redirect = asked(&url, "redirect_uri").unwrap();
                let state = asked(&url, "state").unwrap();
                let _ = urls.send(url);
                std::thread::spawn(move || {
                    browse(&redirect, &format!("code=wrong&state=stray{callback}"));
                    browse(&redirect, &format!("code=CODE&state={state}{callback}"))
                });
            }
        };

        let signed = attempt(&openai, &at, &stop, open("&client_id=oaiapp_1&scope=openid+email"));
        assert_eq!(signed, Ok(true));
        let url = opened.recv().unwrap();
        assert!(url.starts_with(&format!("{base}/authorize?client_id=dynamic_agent_client&")));
        assert_eq!(asked(&url, "agent_name_hint").as_deref(), Some("Lockbook"));
        assert!(url.contains("scope=openid%20profile%20email%20offline_access"), "{url}");
        assert_eq!(asked(&url, "resource").as_deref(), Some(API));
        assert_eq!(asked(&url, "code_challenge_method").as_deref(), Some("S256"));
        let redirect = asked(&url, "redirect_uri").unwrap();
        assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with(CALLBACK));

        let exchange = format!("http://x/?{}", exchanged.recv().unwrap());
        let sent = |name: &str| asked(&exchange, name).unwrap();
        assert_eq!(sent("grant_type"), "authorization_code");
        assert_eq!((sent("client_id"), sent("code")), ("oaiapp_1".into(), "CODE".into()));
        assert_eq!((sent("redirect_uri"), sent("resource")), (redirect, API.to_string()));
        let digest = Sha256::digest(sent("code_verifier").as_bytes());
        let challenge = base64::encode_config(digest.as_slice(), base64::URL_SAFE_NO_PAD);
        assert_eq!(asked(&url, "code_challenge"), Some(challenge));

        let kept = Kept::read(&at);
        assert_eq!(asked(&url, "ext_agent_host_id"), Some(kept.ext_agent_host_id.clone()));
        assert!(kept.ext_agent_host_id.starts_with("urn:uuid:"));
        assert_eq!(kept.client_id.as_deref(), Some("oaiapp_1"));
        assert_eq!(
            (kept.access_token.as_deref(), kept.refresh_token.as_deref()),
            (Some("AT"), Some("RT"))
        );
        assert_eq!(
            (kept.subject.as_deref(), kept.email.as_deref()),
            (Some("user-1"), Some("user@example.com"))
        );
        assert!(kept.scopes.iter().any(|scope| scope == PLAN));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&at).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        assert_eq!(attempt(&openai, &at, &stop, open("")), Ok(true));
        let url = opened.recv().unwrap();
        assert_eq!(asked(&url, "client_id").as_deref(), Some("oaiapp_1"));
        assert_eq!(asked(&url, "agent_name_hint"), None);
        assert_eq!(asked(&url, "id_token_hint"), kept.id_token);
        assert_eq!(asked(&url, "login_hint").as_deref(), Some("user@example.com"));
        assert_eq!(asked(&url, "ext_agent_host_id"), Some(kept.ext_agent_host_id));
    }

    #[test]
    fn a_declined_or_abandoned_sign_in_keeps_nothing_but_the_host() {
        let at = home();
        let openai = openai("http://unused");
        let stop = AtomicBool::new(false);
        let decline = |url: String| {
            let redirect = asked(&url, "redirect_uri").unwrap();
            let state = asked(&url, "state").unwrap();
            std::thread::spawn(move || {
                browse(&redirect, &format!("error=access_denied&state={state}"))
            });
        };
        let declined = attempt(&openai, &at, &stop, decline);
        assert_eq!(declined, Err("ChatGPT sign-in was declined.".to_string()));

        let abandoned = attempt(&openai, &at, &stop, |_| stop.store(true, Ordering::Relaxed));
        assert_eq!(abandoned, Ok(false));

        let kept = Kept::read(&at);
        assert!(kept.ext_agent_host_id.starts_with("urn:uuid:"));
        assert!(kept.client_id.is_none() && kept.access_token.is_none());
    }

    #[test]
    fn a_sign_in_for_another_account_or_without_the_plan_is_not_kept() {
        let at = home();
        let had = signed_in_since(&at, 0);
        let nonce = Arc::new(Mutex::new(String::new()));
        let signing = nonce.clone();
        let plan = Arc::new(AtomicBool::new(true));
        let planned = plan.clone();
        let base = mock::serve_each(move |_| {
            let nonce = signing.lock().unwrap().clone();
            let token = id_token(&claims("oaiapp_1", &nonce, "user-2"));
            let mut granted = granted("AT2", "RT2", Some(token));
            if !planned.load(Ordering::Relaxed) {
                granted["scope"] = json!("openid email");
            }
            answer("200 OK", &granted)
        });
        let stop = AtomicBool::new(false);
        let open = || {
            let nonce = nonce.clone();
            move |url: String| {
                *nonce.lock().unwrap() = asked(&url, "nonce").unwrap();
                let redirect = asked(&url, "redirect_uri").unwrap();
                let state = asked(&url, "state").unwrap();
                std::thread::spawn(move || browse(&redirect, &format!("code=C&state={state}")));
            }
        };

        let other = attempt(&openai(&base), &at, &stop, open()).unwrap_err();
        assert!(other.contains("different ChatGPT account"), "{other}");
        let kept = Kept::read(&at);
        assert_eq!(kept.ext_agent_host_id, had.ext_agent_host_id);
        assert!(kept.client_id.is_none() && kept.access_token.is_none());

        plan.store(false, Ordering::Relaxed);
        let open = |url: String| {
            *nonce.lock().unwrap() = asked(&url, "nonce").unwrap();
            let redirect = asked(&url, "redirect_uri").unwrap();
            let state = asked(&url, "state").unwrap();
            let query = format!("code=C&state={state}&client_id=oaiapp_1");
            std::thread::spawn(move || browse(&redirect, &query));
        };
        let unplanned = attempt(&openai(&base), &at, &stop, open).unwrap_err();
        assert!(unplanned.contains("ChatGPT plan"), "{unplanned}");
        assert!(Kept::read(&at).access_token.is_none());
    }

    #[test]
    fn an_id_token_must_be_for_this_sign_in() {
        let token = |claims: &Value| identity(Some(&id_token(claims)), "oaiapp_1", "n", now());
        let good = claims("oaiapp_1", "n", "user-1");
        let who = token(&good).unwrap();
        assert_eq!(
            (who.subject.as_str(), who.email.as_deref()),
            ("user-1", Some("user@example.com"))
        );
        let listed = json!({ "aud": ["other", "oaiapp_1"] });
        let wrong = [
            (json!({ "iss": "https://elsewhere" }), "issuer"),
            (json!({ "aud": "oaiapp_2" }), "audience"),
            (json!({ "exp": now() - 1 }), "expiry"),
            (json!({ "nonce": "replayed" }), "nonce"),
            (json!({ "sub": "" }), "subject"),
        ];
        let with = |change: &Value| {
            let mut claims = good.clone();
            for (claim, value) in change.as_object().unwrap() {
                claims[claim] = value.clone();
            }
            claims
        };
        assert!(token(&with(&listed)).is_ok());
        for (change, what) in wrong {
            let refused = token(&with(&change)).err().unwrap();
            assert!(refused.ends_with(what), "{refused}");
        }
        assert!(identity(None, "oaiapp_1", "n", now()).is_err());
        assert!(identity(Some("not.a.token"), "oaiapp_1", "n", now()).is_err());
    }

    #[test]
    fn a_token_is_renewed_near_its_end_and_no_sooner() {
        let mut kept = signed_in_since(&home(), 0);
        let saved = DateTime::parse_from_rfc3339(kept.saved_at.as_deref().unwrap()).unwrap();
        let saved = saved.timestamp();
        let minutes = |n: i64| saved + n * 60;
        assert!(kept.due(minutes(39)) == Due::Later);
        assert!(kept.due(minutes(41)) == Due::Now);
        assert!(kept.due(minutes(60)) == Due::Past);
        kept.earliest_refresh_at = Some(json!(minutes(50)));
        assert!(kept.due(minutes(45)) == Due::Later);
        assert!(kept.due(minutes(51)) == Due::Now);
        kept.earliest_refresh_at = Some(json!(minutes(50) * 1000));
        assert!(kept.due(minutes(45)) == Due::Later && kept.due(minutes(51)) == Due::Now);
        let dated = DateTime::from_timestamp(minutes(50), 0)
            .unwrap()
            .to_rfc3339();
        kept.earliest_refresh_at = Some(json!(dated));
        assert!(kept.due(minutes(45)) == Due::Later && kept.due(minutes(59)) == Due::Past);
        kept.saved_at = None;
        assert!(kept.due(minutes(0)) == Due::Past);
    }

    #[test]
    fn a_renewal_replaces_what_was_kept_and_a_refused_one_ends_the_sign_in() {
        let at = home();
        signed_in_since(&at, 10);
        let unused = openai("http://127.0.0.1:1");
        assert_eq!(fresh(&unused, &at), Ok("AT".to_string()));

        signed_in_since(&at, 45);
        assert_eq!(fresh(&unused, &at), Ok("AT".to_string()), "still good while it can't renew");

        let (bodies, renewed) = channel();
        let base = mock::serve_each(move |body| {
            let _ = bodies.send(body.to_string());
            answer("200 OK", &granted("AT2", "RT2", None))
        });
        assert_eq!(fresh(&openai(&base), &at), Ok("AT2".to_string()));
        let renewal = format!("http://x/?{}", renewed.recv().unwrap());
        let sent = |name: &str| asked(&renewal, name).unwrap();
        assert_eq!(
            (sent("grant_type"), sent("refresh_token")),
            ("refresh_token".into(), "RT".into())
        );
        assert_eq!((sent("client_id"), sent("resource")), ("oaiapp_1".into(), API.to_string()));
        assert_eq!(asked(&renewal, "scope"), None);
        let kept = Kept::read(&at);
        assert_eq!(kept.refresh_token.as_deref(), Some("RT2"));
        assert_eq!(kept.id_token.as_deref(), Some("ID"));
        assert!(kept.due(now()) == Due::Later);
        assert_eq!(fresh(&unused, &at), Ok("AT2".to_string()));

        reject("AT2");
        let (bodies, renewed) = channel();
        let base = mock::serve_each(move |body| {
            let _ = bodies.send(body.to_string());
            answer("200 OK", &granted("AT3", "RT3", None))
        });
        assert_eq!(
            fresh(&openai(&base), &at),
            Ok("AT3".to_string()),
            "a rejected token is renewed"
        );
        assert!(renewed.recv().unwrap().contains("refresh_token=RT2"));

        signed_in_since(&at, 61);
        let down = fresh(&unused, &at).unwrap_err();
        assert!(down.starts_with("Couldn't renew your ChatGPT sign-in"), "{down}");
        assert!(Kept::read(&at).refresh_token.is_some());

        let refusal = json!({ "error": { "code": "refresh_token_reused", "message": "Used." } });
        let base = mock::serve_each(move |_| answer("400 Bad Request", &refusal));
        let ended = fresh(&openai(&base), &at).unwrap_err();
        assert!(ended.contains("refresh_token_reused") && ended.contains("Continue with ChatGPT"));
        let kept = Kept::read(&at);
        assert!(kept.access_token.is_none() && kept.refresh_token.is_none());
        assert_eq!(
            (kept.client_id.as_deref(), kept.id_token.as_deref()),
            (Some("oaiapp_1"), Some("ID"))
        );
        assert_eq!(fresh(&unused, &at), Err(SIGNED_OUT.to_string()));
    }

    #[test]
    fn the_listing_offers_what_is_meant_to_be_shown_and_is_asked_for_once() {
        let at = home();
        signed_in_since(&at, 0);
        let listing = json!({ "models": [
            {
                "slug": "gpt-a",
                "display_name": "GPT A",
                "visibility": "list",
                "context_window": 272000,
                "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "high" }],
                "input_modalities": ["text", "image"],
            },
            { "slug": "gpt-hidden", "visibility": "hide" },
            { "slug": "gpt-b", "visibility": "list" },
        ] });
        let base = mock::serve_once(&answer("200 OK", &listing));
        let models = listed(&openai(&base), &at).unwrap();
        assert_eq!(listed(&openai(&base), &at).unwrap(), models);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["chatgpt:gpt-a", "chatgpt:gpt-b"]);
        assert_eq!((models[0].window, models[0].sees), (Some(272_000), true));
        assert_eq!(models[0].efforts, ["low", "high"]);
        assert!(models[1].efforts.is_empty() && !models[1].sees);
        assert!(is(&models[0].id) && slug(&models[0].id) == "gpt-a");
        assert_eq!(trouble(&openai(&base), &at), None);
    }

    #[test]
    fn a_listing_that_is_refused_or_empty_says_so() {
        let at = home();
        signed_in_since(&at, 0);
        let refused = answer("403 Forbidden", &json!({ "detail": "Not allowed for this plan" }));
        let hidden = json!({ "models": [{ "slug": "gpt-hidden", "visibility": "hide" }] });
        let base = mock::serve(vec![refused, answer("200 OK", &hidden)]).0;
        let said = trouble(&openai(&base), &at).unwrap();
        assert_eq!(
            said,
            "ChatGPT didn't list its models: 403 Forbidden: Not allowed for this plan"
        );
        let said = trouble(&openai(&base), &at).unwrap();
        assert_eq!(said, "ChatGPT listed no models for this account.");
    }

    #[test]
    fn signing_out_revokes_and_forgets_all_but_the_host() {
        let at = home();
        signed_in_since(&at, 0);
        let (bodies, revoked) = channel();
        let (addr, told) = channel::<String>();
        let base = mock::serve_each(move |body| {
            if body.is_empty() {
                let endpoint = format!("{}/revoke", told.recv().unwrap());
                return answer("200 OK", &json!({ "revocation_endpoint": endpoint }));
            }
            let _ = bodies.send(body.to_string());
            answer("200 OK", &json!({}))
        });
        addr.send(base.clone()).unwrap();
        assert_eq!(leave(&openai(&base), &at), Ok(()));
        let revocation = format!("http://x/?{}", revoked.recv().unwrap());
        let sent = |name: &str| asked(&revocation, name).unwrap();
        assert_eq!((sent("token"), sent("token_type_hint")), ("RT".into(), "refresh_token".into()));
        assert_eq!(sent("client_id"), "oaiapp_1");
        let kept = Kept::read(&at);
        assert_eq!(kept.ext_agent_host_id, "urn:uuid:host");
        assert!(kept.client_id.is_none() && kept.access_token.is_none() && kept.id_token.is_none());

        signed_in_since(&at, 0);
        let unconfirmed = leave(&openai("http://127.0.0.1:1"), &at).unwrap_err();
        assert!(unconfirmed.starts_with("Signed out on this device"), "{unconfirmed}");
        assert!(Kept::read(&at).access_token.is_none());
    }
}
