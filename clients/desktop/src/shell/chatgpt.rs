//! Desktop Sign in with ChatGPT (OAuth 2.0 + PKCE S256) via default browser + loopback callback.
//!
//! All network, socket, browser-launch, and credential-file IO runs strictly off the UI thread.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use egui::Context;
use lb_chat::chatgpt::{self, Endpoints, Status};

use super::ShellApp;
use super::action::Action;

/// How long the desktop loopback listener waits for the browser OAuth redirect.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
const LOOPBACK_POLL_INTERVAL: Duration = Duration::from_millis(25);
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_READ_TICK: Duration = Duration::from_millis(200);
const MAX_HTTP_REQUEST_BYTES: usize = 16 * 1024;

/// ChatGPT deep-link action parsed from an `lb://chatgpt/...` URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatGptLink {
    SignIn,
    SignOut,
    Callback,
}

/// Parses `lb://chatgpt/signin`, `lb://chatgpt/signout`, and `lb://chatgpt/callback`.
pub fn parse_link(url: &str) -> Option<ChatGptLink> {
    let trimmed = url.trim();
    // Case-insensitive `lb://` scheme check without pulling in an extra parser dependency.
    let rest = trimmed
        .get(..5)
        .filter(|s| s.eq_ignore_ascii_case("lb://"))
        .map(|_| &trimmed[5..])?;
    let without_fragment = rest.split('#').next().unwrap_or(rest);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let (host, path) = without_query.split_once('/')?;
    if !host.eq_ignore_ascii_case("chatgpt") {
        return None;
    }
    let segment = path.trim_matches('/');
    let first = segment.split('/').next().unwrap_or_default();
    if first.eq_ignore_ascii_case("signin") {
        Some(ChatGptLink::SignIn)
    } else if first.eq_ignore_ascii_case("signout") {
        Some(ChatGptLink::SignOut)
    } else if first.eq_ignore_ascii_case("callback") {
        Some(ChatGptLink::Callback)
    } else {
        None
    }
}

/// Strips any `lb://chatgpt/...` `OutputCommand::OpenUrl` commands emitted by
/// workspace (e.g. thread model picker sign-in/sign-out controls) from `ctx`'s
/// current frame output and queues dedicated internal `Action::ChatGptSignIn` /
/// `Action::ChatGptSignOut` actions so they never reach the OS browser handler
/// and cannot be spoofed through external `Action::OpenLink`.
pub fn intercept_open_url_commands(ctx: &Context, queue: &mut Vec<Action>) {
    let mut intercepted = Vec::new();
    ctx.output_mut(|out| {
        out.commands.retain(|cmd| match cmd {
            egui::OutputCommand::OpenUrl(open) => {
                if let Some(link) = parse_link(&open.url) {
                    intercepted.push(link);
                    false
                } else {
                    true
                }
            }
            _ => true,
        });
    });
    for link in intercepted {
        match link {
            ChatGptLink::SignIn => queue.push(Action::ChatGptSignIn),
            ChatGptLink::SignOut => queue.push(Action::ChatGptSignOut),
            ChatGptLink::Callback => {}
        }
    }
}

enum ChatGptEvent {
    StatusLoaded(Status),
    SignedIn { attempt: u64, status: Status },
    SignInCancelled { attempt: u64 },
    SignInFailed { attempt: u64, error: String },
    SignedOut,
    SignOutFailed(String),
}

/// Off-thread ChatGPT OAuth state owned by `ShellApp`.
pub(crate) struct ChatGptState {
    pub status: Status,
    pub loaded: bool,
    pub signing_in: bool,
    pub signing_out: bool,
    status_loading: bool,
    attempt: u64,
    cancel: Option<Arc<AtomicBool>>,
    tx: mpsc::Sender<ChatGptEvent>,
    rx: mpsc::Receiver<ChatGptEvent>,
}

impl Default for ChatGptState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            status: Status::default(),
            loaded: false,
            signing_in: false,
            signing_out: false,
            status_loading: false,
            attempt: 0,
            cancel: None,
            tx,
            rx,
        }
    }
}

impl ChatGptState {
    pub(crate) fn is_status_loading(&self) -> bool {
        self.status_loading
    }

    pub(crate) fn cancel_active_sign_in(&mut self) {
        self.attempt = self.attempt.wrapping_add(1);
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.signing_in = false;
    }
}

fn data_dir_for(app: &ShellApp) -> PathBuf {
    if let Some(r) = app.session.ready() {
        return PathBuf::from(r.workspace.core.get_config().writeable_path);
    }
    if let Some(core) = app.session.signed_out_core() {
        return PathBuf::from(core.get_config().writeable_path);
    }
    PathBuf::from(lb::model::core_config::Config::writeable_path("egui"))
}

/// Loads local ChatGPT sign-in status once off the UI thread if not yet loaded.
pub(crate) fn ensure_status_loaded(app: &mut ShellApp, ctx: &Context) {
    if !app.chatgpt.loaded && !app.chatgpt.status_loading {
        spawn_status_refresh(app, ctx);
    }
}

/// Refreshes local ChatGPT sign-in status off the UI thread (deduped while in flight).
pub(crate) fn spawn_status_refresh(app: &mut ShellApp, ctx: &Context) {
    if app.chatgpt.status_loading {
        return;
    }
    app.chatgpt.status_loading = true;
    let data_dir = data_dir_for(app);
    let tx = app.chatgpt.tx.clone();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let status = chatgpt::status(&data_dir);
        let _ = tx.send(ChatGptEvent::StatusLoaded(status));
        ctx.request_repaint();
    });
}

/// Starts a background ChatGPT OAuth 2.0 + PKCE flow via default browser + local loopback listener.
pub(crate) fn begin_sign_in(app: &mut ShellApp, ctx: &Context) {
    if app.chatgpt.signing_in {
        return;
    }
    app.chatgpt.attempt = app.chatgpt.attempt.wrapping_add(1);
    let attempt = app.chatgpt.attempt;
    let cancel = Arc::new(AtomicBool::new(false));
    app.chatgpt.cancel = Some(cancel.clone());
    app.chatgpt.signing_in = true;

    let data_dir = data_dir_for(app);
    let tx = app.chatgpt.tx.clone();
    let ctx = ctx.clone();
    let _ = thread::Builder::new()
        .name("desktop-chatgpt-oauth".into())
        .spawn(move || {
            let event = run_sign_in_flow(data_dir, cancel, SIGN_IN_TIMEOUT, attempt);
            let _ = tx.send(event);
            ctx.request_repaint();
        });
}

/// Cancels any active ChatGPT sign-in listener.
pub(crate) fn cancel_sign_in(app: &mut ShellApp) {
    app.chatgpt.cancel_active_sign_in();
}

/// Signs out of ChatGPT off the UI thread and refreshes open thread models.
pub(crate) fn sign_out(app: &mut ShellApp, ctx: &Context) {
    if app.chatgpt.signing_out {
        return;
    }
    app.chatgpt.cancel_active_sign_in();
    app.chatgpt.signing_out = true;

    let data_dir = data_dir_for(app);
    let tx = app.chatgpt.tx.clone();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let event = match chatgpt::sign_out(&data_dir) {
            Ok(()) => ChatGptEvent::SignedOut,
            Err(err) => ChatGptEvent::SignOutFailed(format!("Couldn’t sign out of ChatGPT: {err}")),
        };
        let _ = tx.send(event);
        ctx.request_repaint();
    });
}

/// Polls completed ChatGPT background tasks and updates UI state, toasts, and thread models.
pub(crate) fn poll(app: &mut ShellApp, ctx: &Context) {
    let mut needs_refresh = false;
    while let Ok(event) = app.chatgpt.rx.try_recv() {
        match event {
            ChatGptEvent::StatusLoaded(status) => {
                app.chatgpt.status = status;
                app.chatgpt.loaded = true;
                app.chatgpt.status_loading = false;
            }
            ChatGptEvent::SignedIn { attempt, status } => {
                if attempt != app.chatgpt.attempt {
                    continue;
                }
                app.chatgpt.signing_in = false;
                app.chatgpt.cancel = None;
                let notice = match status
                    .email
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| status.label.as_deref().filter(|s| !s.is_empty()))
                {
                    Some(account) => format!("Signed in to ChatGPT as {account}"),
                    None => "Signed in to ChatGPT".to_string(),
                };
                app.chatgpt.status = status;
                app.chatgpt.loaded = true;
                app.toasts.info(notice);
                needs_refresh = true;
            }
            ChatGptEvent::SignInCancelled { attempt } => {
                if attempt != app.chatgpt.attempt {
                    continue;
                }
                app.chatgpt.signing_in = false;
                app.chatgpt.cancel = None;
            }
            ChatGptEvent::SignInFailed { attempt, error } => {
                if attempt != app.chatgpt.attempt {
                    continue;
                }
                app.chatgpt.signing_in = false;
                app.chatgpt.cancel = None;
                app.toasts.error(error);
            }
            ChatGptEvent::SignedOut => {
                app.chatgpt.signing_out = false;
                app.chatgpt.status = Status::default();
                app.chatgpt.loaded = true;
                app.toasts.info("Signed out of ChatGPT");
                needs_refresh = true;
            }
            ChatGptEvent::SignOutFailed(error) => {
                app.chatgpt.signing_out = false;
                app.toasts.error(error);
            }
        }
    }

    if needs_refresh {
        refresh_workspace_threads(app, ctx);
    }
}

fn refresh_workspace_threads(app: &mut ShellApp, ctx: &Context) {
    if let Some(r) = app.session.ready_mut() {
        for tab in r.workspace.tabs.values_mut() {
            if let Some(thread) = tab.thread_mut() {
                thread.kick_config_load();
            }
        }
    }
    ctx.request_repaint();
}

/// Formats an OpenAI `plan_type` slug (e.g. `"plus"` → `"Plus"`) for Settings copy.
pub(crate) fn format_plan(plan_type: Option<&str>) -> Option<String> {
    let raw = plan_type?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut chars = raw.chars();
    let first = chars.next()?;
    let mut out = first.to_uppercase().to_string();
    out.push_str(chars.as_str());
    Some(out)
}

fn run_sign_in_flow(
    data_dir: PathBuf, cancel: Arc<AtomicBool>, timeout: Duration, attempt: u64,
) -> ChatGptEvent {
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(err) => {
            return ChatGptEvent::SignInFailed {
                attempt,
                error: format!("Couldn’t start local ChatGPT sign-in listener: {err}"),
            };
        }
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => {
            return ChatGptEvent::SignInFailed {
                attempt,
                error: format!("Couldn’t read ChatGPT sign-in port: {err}"),
            };
        }
    };
    if let Err(err) = listener.set_nonblocking(true) {
        return ChatGptEvent::SignInFailed {
            attempt,
            error: format!("Couldn’t configure ChatGPT sign-in listener: {err}"),
        };
    }

    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let pending = match chatgpt::begin_sign_in(
        &data_dir,
        &redirect_uri,
        chatgpt::DEFAULT_CALLBACK_SCHEME,
        Endpoints::production(),
    ) {
        Ok(p) => p,
        Err(err) => return ChatGptEvent::SignInFailed { attempt, error: err },
    };

    let authorize_url = pending.authorize_url();
    if cancel.load(Ordering::Relaxed) {
        return ChatGptEvent::SignInCancelled { attempt };
    }
    if let Err(err) = webbrowser::open(&authorize_url) {
        return ChatGptEvent::SignInFailed {
            attempt,
            error: format!("Couldn’t open browser for ChatGPT sign-in: {err}"),
        };
    }

    let (mut stream, callback_url) = match wait_for_loopback_callback(
        &listener,
        &redirect_uri,
        &pending.state,
        &cancel,
        timeout,
    ) {
        LoopbackWait::Callback { stream, callback_url } => (stream, callback_url),
        LoopbackWait::Cancelled => return ChatGptEvent::SignInCancelled { attempt },
        LoopbackWait::TimedOut => {
            return ChatGptEvent::SignInFailed {
                attempt,
                error: "ChatGPT sign-in timed out; please try again.".into(),
            };
        }
        LoopbackWait::Error(err) => return ChatGptEvent::SignInFailed { attempt, error: err },
    };

    if cancel.load(Ordering::Relaxed) {
        write_html_response(
            &mut stream,
            "200 OK",
            "ChatGPT Sign-In Cancelled",
            "ChatGPT sign-in was cancelled — you can close this tab.",
        );
        return ChatGptEvent::SignInCancelled { attempt };
    }

    match chatgpt::exchange_code_blocking(&data_dir, &pending, &callback_url) {
        Ok(creds) => {
            if cancel.load(Ordering::Relaxed) {
                let _ = chatgpt::sign_out(&data_dir);
                write_html_response(
                    &mut stream,
                    "200 OK",
                    "ChatGPT Sign-In Cancelled",
                    "ChatGPT sign-in was cancelled — you can close this tab.",
                );
                return ChatGptEvent::SignInCancelled { attempt };
            }
            write_html_response(
                &mut stream,
                "200 OK",
                "Signed in to Lockbook",
                "Signed in to Lockbook — you can close this tab.",
            );
            ChatGptEvent::SignedIn { attempt, status: creds.status() }
        }
        Err(err) if err.to_ascii_lowercase().contains("cancelled") => {
            write_html_response(
                &mut stream,
                "200 OK",
                "ChatGPT Sign-In Cancelled",
                "ChatGPT sign-in was cancelled — you can close this tab.",
            );
            ChatGptEvent::SignInCancelled { attempt }
        }
        Err(err) => {
            write_html_response(
                &mut stream,
                "400 Bad Request",
                "ChatGPT Sign-In Failed",
                "ChatGPT sign-in could not be completed — return to Lockbook and try again.",
            );
            ChatGptEvent::SignInFailed { attempt, error: err }
        }
    }
}

enum LoopbackWait {
    Callback { stream: TcpStream, callback_url: String },
    Cancelled,
    TimedOut,
    Error(String),
}

enum ReadCallbackOutcome {
    Matched(String),
    Ignored,
    Cancelled,
}

fn wait_for_loopback_callback(
    listener: &TcpListener, redirect_uri: &str, expected_state: &str, cancel: &AtomicBool,
    timeout: Duration,
) -> LoopbackWait {
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return LoopbackWait::Cancelled;
        }
        if Instant::now() >= deadline {
            return LoopbackWait::TimedOut;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_write_timeout(Some(STREAM_IO_TIMEOUT));
                match read_callback_request(
                    &mut stream,
                    redirect_uri,
                    expected_state,
                    cancel,
                    deadline,
                ) {
                    ReadCallbackOutcome::Matched(callback_url) => {
                        return LoopbackWait::Callback { stream, callback_url };
                    }
                    ReadCallbackOutcome::Ignored => {}
                    ReadCallbackOutcome::Cancelled => return LoopbackWait::Cancelled,
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                thread::sleep(LOOPBACK_POLL_INTERVAL);
            }
            Err(err) => {
                return LoopbackWait::Error(format!("ChatGPT sign-in listener error: {err}"));
            }
        }
    }
}

fn write_empty_status(stream: &mut TcpStream, status_line: &str) {
    let resp = format!(
        "HTTP/1.1 {status_line}\r\n\
         Content-Length: 0\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n"
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
}

fn percent_decode_query_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(val) = u8::from_str_radix(hex, 16) {
                        out.push(val);
                        i += 3;
                        continue;
                    }
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_query_param(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode_query_component(k) == name {
            return Some(percent_decode_query_component(v));
        }
    }
    None
}

/// Reads an HTTP request from `stream` under a single overall deadline while
/// polling `cancel` between short read ticks (defending against Slowloris /
/// cancel DoS). Only accepts `GET /callback` (or `/callback?...`) whose query
/// `state` matches `expected_state`; mismatched or non-callback requests get
/// `400`/`404` and the listener continues waiting.
fn read_callback_request(
    stream: &mut TcpStream, redirect_uri: &str, expected_state: &str, cancel: &AtomicBool,
    overall_deadline: Instant,
) -> ReadCallbackOutcome {
    let read_deadline = (Instant::now() + STREAM_IO_TIMEOUT).min(overall_deadline);
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let mut headers_complete = false;
    while buf.len() < MAX_HTTP_REQUEST_BYTES {
        if cancel.load(Ordering::Relaxed) {
            let _ = stream.shutdown(Shutdown::Both);
            return ReadCallbackOutcome::Cancelled;
        }
        let now = Instant::now();
        if now >= read_deadline {
            break;
        }
        let tick = read_deadline
            .saturating_duration_since(now)
            .min(STREAM_READ_TICK);
        let _ = stream.set_read_timeout(Some(tick.max(Duration::from_millis(1))));
        let max_read = (MAX_HTTP_REQUEST_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n")
                {
                    headers_complete = true;
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = stream.shutdown(Shutdown::Both);
        return ReadCallbackOutcome::Cancelled;
    }
    if buf.is_empty() || !headers_complete {
        write_empty_status(stream, "400 Bad Request");
        return ReadCallbackOutcome::Ignored;
    }
    let req = String::from_utf8_lossy(&buf);
    let Some(first_line) = req.lines().next() else {
        write_empty_status(stream, "400 Bad Request");
        return ReadCallbackOutcome::Ignored;
    };
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let is_callback = target == "/callback" || target.starts_with("/callback?");
    if method != "GET" || !is_callback {
        write_empty_status(stream, "404 Not Found");
        return ReadCallbackOutcome::Ignored;
    }
    let query = target
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or_default()
        .replace(['\r', '\n'], "");
    let state_matches = extract_query_param(&query, "state")
        .as_deref()
        .is_some_and(|s| s == expected_state);
    if !state_matches {
        write_empty_status(stream, "400 Bad Request");
        return ReadCallbackOutcome::Ignored;
    }
    let callback_url = if query.is_empty() {
        redirect_uri.to_string()
    } else {
        format!("{redirect_uri}?{query}")
    };
    ReadCallbackOutcome::Matched(callback_url)
}

fn write_html_response(stream: &mut TcpStream, status_line: &str, title: &str, message: &str) {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title}</title>\
         <style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\
         margin:0;min-height:100vh;display:grid;place-items:center;background:#f8f9fa;color:#111;}}\
         main{{max-width:420px;padding:28px 32px;border-radius:12px;background:#fff;\
         box-shadow:0 4px 24px rgba(0,0,0,.08);text-align:center;line-height:1.5;}}\
         @media(prefers-color-scheme:dark){{body{{background:#121316;color:#f1f3f5;}}\
         main{{background:#1b1d22;box-shadow:0 4px 24px rgba(0,0,0,.35);}}}}</style>\
         </head><body><main><p>{message}</p></main></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 {status_line}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_link_routes_chatgpt_signin_signout_and_callback() {
        assert_eq!(parse_link("lb://chatgpt/signin"), Some(ChatGptLink::SignIn));
        assert_eq!(parse_link("  LB://ChatGPT/SignIn/  "), Some(ChatGptLink::SignIn));
        assert_eq!(parse_link("lb://chatgpt/signin?source=thread"), Some(ChatGptLink::SignIn));
        assert_eq!(parse_link("lb://chatgpt/signout"), Some(ChatGptLink::SignOut));
        assert_eq!(parse_link("lb://chatgpt/signout/"), Some(ChatGptLink::SignOut));
        assert_eq!(
            parse_link("lb://chatgpt/callback?code=abc&state=xyz"),
            Some(ChatGptLink::Callback)
        );

        assert_eq!(parse_link("lb://chatgpt/unknown"), None);
        assert_eq!(parse_link("lb://chatgpt"), None);
        assert_eq!(parse_link("lb://"), None);
        assert_eq!(parse_link("lb://550e8400-e29b-41d4-a716-446655440000"), None);
        assert_eq!(parse_link("https://chatgpt.com/signin"), None);
    }

    #[test]
    fn intercept_open_url_commands_captures_chatgpt_and_preserves_other_links() {
        let ctx = Context::default();
        ctx.output_mut(|out| {
            out.commands.push(egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab(
                "https://lockbook.net",
            )));
            out.commands.push(egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab(
                "lb://chatgpt/signin",
            )));
            out.commands.push(egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab(
                "lb://chatgpt/signout",
            )));
        });

        let mut queue = Vec::new();
        intercept_open_url_commands(&ctx, &mut queue);

        assert_eq!(queue.len(), 2);
        assert!(matches!(&queue[0], Action::ChatGptSignIn));
        assert!(matches!(&queue[1], Action::ChatGptSignOut));

        let remaining: Vec<String> = ctx.output(|out| {
            out.commands
                .iter()
                .filter_map(|c| match c {
                    egui::OutputCommand::OpenUrl(u) => Some(u.url.clone()),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(remaining, vec!["https://lockbook.net"]);
    }

    #[test]
    fn loopback_listener_filters_state_ignores_favicon_and_sends_friendly_html() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let cancel = Arc::new(AtomicBool::new(false));
        let expected_state = "expected-csrf-state";

        let server = {
            let redirect_uri = redirect_uri.clone();
            let cancel = cancel.clone();
            thread::spawn(move || {
                match wait_for_loopback_callback(
                    &listener,
                    &redirect_uri,
                    expected_state,
                    &cancel,
                    Duration::from_secs(5),
                ) {
                    LoopbackWait::Callback { mut stream, callback_url } => {
                        write_html_response(
                            &mut stream,
                            "200 OK",
                            "Signed in to Lockbook",
                            "Signed in to Lockbook — you can close this tab.",
                        );
                        Ok(callback_url)
                    }
                    LoopbackWait::Cancelled => Err("cancelled".to_string()),
                    LoopbackWait::TimedOut => Err("timed out".to_string()),
                    LoopbackWait::Error(e) => Err(e),
                }
            })
        };

        // 1. Browser requests /favicon.ico first -> gets 404 and listener keeps waiting.
        let mut fav = TcpStream::connect(("127.0.0.1", port)).unwrap();
        fav.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut fav_resp = String::new();
        fav.read_to_string(&mut fav_resp).unwrap();
        assert!(fav_resp.starts_with("HTTP/1.1 404 Not Found"), "{fav_resp}");

        // 2. Spoofed/stale callback with wrong state -> gets 400 and listener keeps waiting.
        let mut bad = TcpStream::connect(("127.0.0.1", port)).unwrap();
        bad.write_all(b"GET /callback?code=evil&state=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut bad_resp = String::new();
        bad.read_to_string(&mut bad_resp).unwrap();
        assert!(bad_resp.starts_with("HTTP/1.1 400 Bad Request"), "{bad_resp}");

        // 3. OAuth provider redirects to /callback?code=abc&state=expected-csrf-state -> 200 HTML.
        let mut cb = TcpStream::connect(("127.0.0.1", port)).unwrap();
        cb.write_all(
            format!(
                "GET /callback?code=abc&state={expected_state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let mut cb_resp = String::new();
        cb.read_to_string(&mut cb_resp).unwrap();
        assert!(cb_resp.starts_with("HTTP/1.1 200 OK"), "{cb_resp}");
        assert!(
            cb_resp.contains("Signed in to Lockbook — you can close this tab."),
            "{cb_resp}"
        );

        let captured = server.join().unwrap().unwrap();
        assert_eq!(captured, format!("{redirect_uri}?code=abc&state={expected_state}"));
    }

    #[test]
    fn loopback_listener_stops_cleanly_on_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = cancel.clone();

        let handle = thread::spawn(move || {
            matches!(
                wait_for_loopback_callback(
                    &listener,
                    &redirect_uri,
                    "state-1",
                    &cancel_bg,
                    Duration::from_secs(5),
                ),
                LoopbackWait::Cancelled
            )
        });

        thread::sleep(Duration::from_millis(40));
        cancel.store(true, Ordering::Relaxed);
        assert!(handle.join().unwrap());
    }

    #[test]
    fn loopback_listener_cancels_promptly_during_slowloris_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = cancel.clone();

        let handle = thread::spawn(move || {
            matches!(
                wait_for_loopback_callback(
                    &listener,
                    &redirect_uri,
                    "state-slow",
                    &cancel_bg,
                    Duration::from_secs(10),
                ),
                LoopbackWait::Cancelled
            )
        });

        // Hold socket open with partial headers (no \r\n\r\n).
        let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
        slow.write_all(b"GET /callback?code=abc").unwrap();
        thread::sleep(Duration::from_millis(50));

        let start = Instant::now();
        cancel.store(true, Ordering::Relaxed);
        assert!(handle.join().unwrap());
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "cancel should interrupt Slowloris reader promptly, took {:?}",
            start.elapsed()
        );
        drop(slow);
    }

    #[test]
    fn cancel_active_sign_in_bumps_attempt_and_ignores_stale_signed_in_event() {
        let mut app = ShellApp::default();
        let ctx = Context::default();
        app.chatgpt.attempt = 1;
        app.chatgpt.signing_in = true;
        let stale_attempt = app.chatgpt.attempt;
        app.chatgpt.cancel_active_sign_in();
        assert!(!app.chatgpt.signing_in);
        assert_ne!(app.chatgpt.attempt, stale_attempt);

        let _ = app.chatgpt.tx.send(ChatGptEvent::SignedIn {
            attempt: stale_attempt,
            status: Status { signed_in: true, ..Default::default() },
        });
        poll(&mut app, &ctx);
        assert!(!app.chatgpt.status.signed_in);
    }

    #[test]
    fn format_plan_capitalizes_slug() {
        assert_eq!(format_plan(Some("plus")).as_deref(), Some("Plus"));
        assert_eq!(format_plan(Some("pro")).as_deref(), Some("Pro"));
        assert_eq!(format_plan(Some("  ")).as_deref(), None);
        assert_eq!(format_plan(None), None);
    }

    #[test]
    fn open_link_chatgpt_urls_do_not_queue_or_trigger_oauth() {
        let ctx = Context::default();
        for url in [
            "lb://chatgpt/callback?code=abc&state=xyz",
            "lb://chatgpt/signin",
            "lb://chatgpt/signout",
        ] {
            let mut app = ShellApp::default();
            super::super::apply::apply(&mut app, &ctx, Action::OpenLink(url.into()));
            assert!(app.incoming_link.is_none(), "{url} must not queue incoming_link");
            assert!(!app.chatgpt.signing_in, "{url} must not start sign-in from OpenLink");
            assert!(!app.chatgpt.signing_out, "{url} must not start sign-out from OpenLink");
        }
    }
}
