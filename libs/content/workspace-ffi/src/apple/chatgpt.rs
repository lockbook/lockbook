//! C-ABI FFI entrypoints for Sign in with ChatGPT (OAuth 2.0 + PKCE).
//!
//! All network-bearing entrypoints (`chatgpt_complete_sign_in`) should be called
//! off the UI thread. Returned [`CChatGptResult`] buffers must be freed once
//! with [`chatgpt_free_result`].

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use lb_chat::chatgpt::{self, Endpoints, LoopbackBridge, PendingSignIn};
use serde::Serialize;

const SESSION_TTL: Duration = Duration::from_secs(600);

#[repr(C)]
pub struct CChatGptResult {
    /// Null-terminated UTF-8 payload (JSON on success), or null on failure.
    pub value: *mut c_char,
    /// Null-terminated UTF-8 error message on failure, or null on success.
    pub error: *mut c_char,
}

struct ActiveSignIn {
    pending: PendingSignIn,
    created_at: Instant,
    _loopback: Option<LoopbackBridge>,
}

#[derive(Serialize)]
struct BeginSignInPayload {
    authorize_url: String,
    state: String,
    redirect_uri: String,
    callback_scheme: String,
}

fn sessions() -> &'static Mutex<HashMap<String, ActiveSignIn>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, ActiveSignIn>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn into_c_string(s: String) -> *mut c_char {
    CString::new(s.replace('\0', ""))
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn ok_result(value: String) -> CChatGptResult {
    CChatGptResult { value: into_c_string(value), error: std::ptr::null_mut() }
}

fn err_result(error: impl Into<String>) -> CChatGptResult {
    CChatGptResult { value: std::ptr::null_mut(), error: into_c_string(error.into()) }
}

unsafe fn read_c_str(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr)
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Starts a ChatGPT OAuth PKCE sign-in flow and returns JSON containing
/// `authorize_url`, `state`, `redirect_uri`, and `callback_scheme`.
///
/// If `redirect_uri` is null or empty, starts a local loopback bridge
/// (`http://127.0.0.1:<port>/callback` -> `302 lb://chatgpt/callback?...`)
/// compatible with `ASWebAuthenticationSession` and OpenAI's open-source OAuth
/// loopback redirect policy.
///
/// # Safety
/// `data_dir` must be a valid null-terminated UTF-8 path. `redirect_uri` may be
/// null or a valid null-terminated UTF-8 URI.
#[no_mangle]
pub unsafe extern "C" fn chatgpt_begin_sign_in(
    data_dir: *const c_char, redirect_uri: *const c_char,
) -> CChatGptResult {
    let Some(dir) = read_c_str(data_dir) else {
        return err_result("missing Lockbook data directory");
    };
    let explicit_redirect = read_c_str(redirect_uri);
    let callback_scheme = chatgpt::DEFAULT_CALLBACK_SCHEME.to_string();

    let mut pending = match chatgpt::begin_sign_in(
        Path::new(&dir),
        explicit_redirect.clone().unwrap_or_default(),
        callback_scheme.clone(),
        Endpoints::production(),
    ) {
        Ok(pending) => pending,
        Err(err) => return err_result(err),
    };

    let loopback = match explicit_redirect {
        Some(_) => None,
        None => match LoopbackBridge::start(&callback_scheme, &pending.state) {
            Ok(bridge) => {
                pending.redirect_uri = bridge.redirect_uri().to_string();
                Some(bridge)
            }
            Err(err) => return err_result(err),
        },
    };

    let payload = BeginSignInPayload {
        authorize_url: pending.authorize_url(),
        state: pending.state.clone(),
        redirect_uri: pending.redirect_uri.clone(),
        callback_scheme: pending.callback_scheme.clone(),
    };
    let encoded = match serde_json::to_string(&payload) {
        Ok(json) => json,
        Err(err) => return err_result(err.to_string()),
    };

    let mut guard = sessions().lock().unwrap_or_else(|p| p.into_inner());
    let now = Instant::now();
    guard.retain(|_, s| now.duration_since(s.created_at) < SESSION_TTL);
    guard.insert(
        pending.state.clone(),
        ActiveSignIn { pending, created_at: now, _loopback: loopback },
    );
    ok_result(encoded)
}

/// Completes a ChatGPT OAuth sign-in given the redirect `callback_url` received
/// from `ASWebAuthenticationSession` (or browser). Performs the HTTPS code-to-token
/// exchange, persists credentials locally (`0600`), and returns JSON `Status`.
///
/// Call off the UI thread.
///
/// # Safety
/// `data_dir` and `callback_url` must be valid null-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn chatgpt_complete_sign_in(
    data_dir: *const c_char, callback_url: *const c_char,
) -> CChatGptResult {
    let Some(dir) = read_c_str(data_dir) else {
        return err_result("missing Lockbook data directory");
    };
    let Some(callback_url) = read_c_str(callback_url) else {
        return err_result("missing ChatGPT callback URL");
    };

    let parsed = match chatgpt::parse_callback(&callback_url) {
        Ok(parsed) => parsed,
        Err(err) => return err_result(err),
    };

    let active = {
        let mut guard = sessions().lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(&parsed.state)
    };
    let Some(active) = active else {
        return err_result("no matching ChatGPT sign-in session; please try signing in again");
    };
    drop(active._loopback);

    let creds =
        match chatgpt::exchange_code_blocking(Path::new(&dir), &active.pending, &callback_url) {
            Ok(creds) => creds,
            Err(err) => return err_result(err),
        };

    match serde_json::to_string(&creds.status()) {
        Ok(json) => ok_result(json),
        Err(err) => err_result(err.to_string()),
    }
}

/// Cancels an in-progress ChatGPT sign-in session and shuts down its loopback
/// listener, if any.
///
/// # Safety
/// `state` may be null or a valid null-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn chatgpt_cancel_sign_in(state: *const c_char) {
    if let Some(state) = read_c_str(state) {
        let mut guard = sessions().lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(&state);
    }
}

/// Returns JSON `Status` describing the device's local ChatGPT sign-in state
/// (`signed_in`, `email`, `label`, `plan_type`, `expires_at`). Performs no network IO.
///
/// # Safety
/// `data_dir` must be a valid null-terminated UTF-8 path.
#[no_mangle]
pub unsafe extern "C" fn chatgpt_status(data_dir: *const c_char) -> CChatGptResult {
    let Some(dir) = read_c_str(data_dir) else {
        return err_result("missing Lockbook data directory");
    };
    let status = chatgpt::status(Path::new(&dir));
    match serde_json::to_string(&status) {
        Ok(json) => ok_result(json),
        Err(err) => err_result(err.to_string()),
    }
}

/// Signs out of ChatGPT on this device by deleting local OAuth credentials and
/// clearing cached ChatGPT model listings.
///
/// # Safety
/// `data_dir` must be a valid null-terminated UTF-8 path.
#[no_mangle]
pub unsafe extern "C" fn chatgpt_sign_out(data_dir: *const c_char) -> CChatGptResult {
    let Some(dir) = read_c_str(data_dir) else {
        return err_result("missing Lockbook data directory");
    };
    match chatgpt::sign_out(Path::new(&dir)) {
        Ok(()) => ok_result("ok".to_string()),
        Err(err) => err_result(err),
    }
}

/// Frees buffers allocated in a [`CChatGptResult`].
///
/// # Safety
/// `result` must come from one of the `chatgpt_*` FFI functions and be freed once.
#[no_mangle]
pub unsafe extern "C" fn chatgpt_free_result(result: CChatGptResult) {
    if !result.value.is_null() {
        drop(CString::from_raw(result.value));
    }
    if !result.error.is_null() {
        drop(CString::from_raw(result.error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn take_result(res: CChatGptResult) -> Result<String, String> {
        let out = if !res.error.is_null() {
            Err(CStr::from_ptr(res.error).to_string_lossy().into_owned())
        } else if !res.value.is_null() {
            Ok(CStr::from_ptr(res.value).to_string_lossy().into_owned())
        } else {
            Err("empty".into())
        };
        chatgpt_free_result(res);
        out
    }

    #[test]
    fn ffi_begin_status_cancel_and_sign_out_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "workspace-ffi-chatgpt-{}-{}",
            std::process::id(),
            lb_c::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let c_dir = CString::new(dir.to_string_lossy().as_ref()).unwrap();

        unsafe {
            let status_json = take_result(chatgpt_status(c_dir.as_ptr())).unwrap();
            let status: serde_json::Value = serde_json::from_str(&status_json).unwrap();
            assert_eq!(status["signed_in"], false);

            let begin_json =
                take_result(chatgpt_begin_sign_in(c_dir.as_ptr(), std::ptr::null())).unwrap();
            let begin: serde_json::Value = serde_json::from_str(&begin_json).unwrap();
            let auth_url = begin["authorize_url"].as_str().unwrap();
            assert!(auth_url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
            assert!(auth_url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"));
            assert_eq!(begin["callback_scheme"], "lb");
            assert!(
                begin["redirect_uri"]
                    .as_str()
                    .unwrap()
                    .starts_with("http://127.0.0.1:")
            );

            let c_state = CString::new(begin["state"].as_str().unwrap()).unwrap();
            chatgpt_cancel_sign_in(c_state.as_ptr());

            let sign_out = take_result(chatgpt_sign_out(c_dir.as_ptr())).unwrap();
            assert_eq!(sign_out, "ok");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
