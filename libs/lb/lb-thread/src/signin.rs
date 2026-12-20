use crate::{Error, Harness};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const ASKING: Duration = Duration::from_secs(30);
const SIGNING: Duration = Duration::from_secs(15 * 60);
const TICK: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq)]
pub struct Method {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    In(Option<String>),
    Out(Vec<Method>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Signing {
    Waiting,
    Open(String),
    Code { url: String, code: String },
    Paste,
}

pub fn account(harness: Harness, cli: &Path) -> Result<Account, Error> {
    match harness {
        Harness::ClaudeCode => claude_account(cli),
        Harness::Codex => codex_account(cli),
        Harness::Antigravity => antigravity_account(cli),
    }
}

pub fn sign_in(
    harness: Harness, cli: &Path, method: &str, key: Option<&str>, stop: &AtomicBool,
    pasted: &Receiver<String>, mut on: impl FnMut(Signing),
) -> Result<(), Error> {
    on(Signing::Waiting);
    match harness {
        Harness::ClaudeCode => claude_sign_in(cli, method, stop, pasted, &mut on),
        Harness::Codex => codex_sign_in(cli, method, key, stop, &mut on),
        Harness::Antigravity => antigravity_sign_in(cli, method, key, stop, &mut on),
    }
}

struct Spoken {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    asked: u64,
}

impl Spoken {
    fn start(cli: &Path, args: &[&str]) -> Result<Self, Error> {
        let mut child = Command::new(cli)
            .args(args)
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| failed(&format!("{} couldn't be started: {err}", cli.display())))?;
        let (tx, lines) = channel();
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn Read + Send>),
        ];
        for pipe in pipes.into_iter().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        let stdin = child.stdin.take();
        Ok(Self { child, stdin, lines, asked: 0 })
    }

    fn next(&self, until: Instant, stop: &AtomicBool) -> Result<Option<String>, Error> {
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(failed("signing in was cancelled"));
            }
            if Instant::now() >= until {
                return Err(failed("signing in took too long"));
            }
            match self.lines.recv_timeout(TICK) {
                Ok(line) => return Ok(Some(line)),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    fn say(&mut self, text: &str) -> Result<(), Error> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| failed("the sign-in stopped listening"))?;
        writeln!(stdin, "{text}")
            .and_then(|()| stdin.flush())
            .map_err(|_| failed("the sign-in stopped listening"))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), Error> {
        self.say(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string())
    }

    fn call(
        &mut self, method: &str, params: Value, until: Instant, stop: &AtomicBool,
        mut heard: impl FnMut(&str, Option<&Value>),
    ) -> Result<Result<Value, (i64, String)>, Error> {
        self.asked += 1;
        let id = self.asked;
        let asked = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.say(&asked.to_string())?;
        while let Some(line) = self.next(until, stop)? {
            let message = serde_json::from_str::<Value>(&line).ok();
            let answered = message
                .as_ref()
                .filter(|m| m.get("method").is_none() && m["id"].as_u64() == Some(id));
            let Some(answered) = answered else {
                heard(&line, message.as_ref());
                continue;
            };
            if let Some(error) = answered.get("error") {
                let code = error["code"].as_i64().unwrap_or_default();
                let said = error["message"].as_str().unwrap_or("it failed").to_string();
                return Ok(Err((code, said)));
            }
            return Ok(Ok(answered["result"].clone()));
        }
        Err(failed("it stopped before answering"))
    }

    fn finish(mut self, until: Instant, stop: &AtomicBool) -> Result<(bool, Vec<String>), Error> {
        self.stdin = None;
        let mut said = Vec::new();
        while let Some(line) = self.next(until, stop)? {
            said.push(line);
        }
        let status = self.child.wait().map_err(io)?;
        Ok((status.success(), said))
    }
}

impl Drop for Spoken {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn link(line: &str) -> Option<String> {
    let at = line.find("https://")?;
    let url: String = line[at..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>' | ')'))
        .collect();
    (url.len() > "https://".len()).then_some(url)
}

fn claude_account(cli: &Path) -> Result<Account, Error> {
    let ran = Command::new(cli)
        .args(["auth", "status", "--json"])
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .output()
        .map_err(io)?;
    let status: Value = serde_json::from_slice(&ran.stdout)
        .map_err(|_| failed("Claude Code didn't say whether it's signed in"))?;
    Ok(match status["loggedIn"].as_bool() {
        Some(true) => Account::In(status["email"].as_str().map(str::to_string)),
        _ => Account::Out(claude_methods()),
    })
}

fn claude_methods() -> Vec<Method> {
    [
        ("claudeai", "Claude subscription", "Pro, Max, Team or Enterprise"),
        ("console", "Anthropic Console", "Billed by API usage"),
        ("sso", "Single sign-on", "Your organization's sign-in"),
    ]
    .into_iter()
    .map(|(id, name, detail)| Method {
        id: id.into(),
        name: name.into(),
        detail: detail.into(),
        key: None,
    })
    .collect()
}

fn claude_sign_in(
    cli: &Path, method: &str, stop: &AtomicBool, pasted: &Receiver<String>,
    on: &mut impl FnMut(Signing),
) -> Result<(), Error> {
    if !claude_methods().iter().any(|m| m.id == method) {
        return Err(failed("Claude Code has no such way to sign in"));
    }
    let flag = format!("--{method}");
    let mut login = Spoken::start(cli, &["auth", "login", &flag])?;
    let until = Instant::now() + SIGNING;
    let mut opened = false;
    let mut said = Vec::new();
    loop {
        if let Ok(code) = pasted.try_recv() {
            login.say(code.trim())?;
        }
        let line = match login.lines.recv_timeout(TICK) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::Relaxed) {
                    return Err(failed("signing in was cancelled"));
                }
                if Instant::now() >= until {
                    return Err(failed("signing in took too long"));
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Some(url) = link(&line).filter(|_| !opened) {
            opened = true;
            on(Signing::Open(url));
        }
        let lower = line.to_lowercase();
        if lower.contains("paste") && lower.contains("code") {
            on(Signing::Paste);
        }
        said.push(line);
    }
    let (ok, rest) = login.finish(until, stop)?;
    said.extend(rest);
    match ok && matches!(claude_account(cli)?, Account::In(_)) {
        true => Ok(()),
        false => Err(failed(last(&said).unwrap_or("Claude Code didn't sign in"))),
    }
}

fn codex_start(cli: &Path, until: Instant, stop: &AtomicBool) -> Result<Spoken, Error> {
    let mut server = Spoken::start(cli, &["app-server"])?;
    let hello = json!({
        "clientInfo": {"name": "lockbook", "title": "Lockbook", "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"experimentalApi": true, "requestAttestation": false},
    });
    server
        .call("initialize", hello, until, stop, |_, _| {})?
        .map_err(|(_, said)| failed(&said))?;
    server.notify("initialized", json!({}))?;
    Ok(server)
}

fn codex_account(cli: &Path) -> Result<Account, Error> {
    let stop = AtomicBool::new(false);
    let until = Instant::now() + ASKING;
    let mut server = codex_start(cli, until, &stop)?;
    let read = server
        .call("account/read", json!({}), until, &stop, |_, _| {})?
        .map_err(|(_, said)| failed(&said))?;
    let account = &read["account"];
    Ok(match (account.is_null(), read["requiresOpenaiAuth"].as_bool()) {
        (true, Some(true)) => Account::Out(codex_methods()),
        (true, _) => Account::In(None),
        (false, _) => Account::In(account["email"].as_str().map(str::to_string)),
    })
}

fn codex_methods() -> Vec<Method> {
    let method = |id: &str, name: &str, detail: &str, key: Option<&str>| Method {
        id: id.into(),
        name: name.into(),
        detail: detail.into(),
        key: key.map(str::to_string),
    };
    vec![
        method("chatgpt", "Sign in with ChatGPT", "Use your ChatGPT plan", None),
        method(
            "chatgptDeviceCode",
            "Sign in with a code",
            "Sign in with ChatGPT on any device",
            None,
        ),
        method("apiKey", "OpenAI API key", "Billed by API usage", Some("OpenAI API key")),
    ]
}

fn codex_sign_in(
    cli: &Path, method: &str, key: Option<&str>, stop: &AtomicBool, on: &mut impl FnMut(Signing),
) -> Result<(), Error> {
    let mut params = json!({"type": method});
    match (method, key) {
        ("apiKey", Some(key)) => params["apiKey"] = json!(key.trim()),
        ("apiKey", None) => return Err(failed("an OpenAI API key is needed")),
        ("chatgpt" | "chatgptDeviceCode", _) => {}
        _ => return Err(failed("Codex has no such way to sign in")),
    }
    let until = Instant::now() + SIGNING;
    let mut server = codex_start(cli, until, stop)?;
    let done = |message: Option<&Value>| {
        message
            .filter(|m| m["method"] == "account/login/completed")
            .map(|m| m["params"].clone())
    };
    let mut completed = None;
    let started = server
        .call("account/login/start", params, until, stop, |_, message| {
            completed = completed.take().or(done(message));
        })?
        .map_err(|(_, said)| failed(&said))?;
    match started["type"].as_str() {
        Some("apiKey") => return Ok(()),
        Some("chatgpt") => {
            let url = started["authUrl"].as_str().unwrap_or_default();
            on(Signing::Open(url.to_string()));
        }
        Some("chatgptDeviceCode") => on(Signing::Code {
            url: started["verificationUrl"]
                .as_str()
                .unwrap_or_default()
                .into(),
            code: started["userCode"].as_str().unwrap_or_default().into(),
        }),
        _ => return Err(failed("Codex answered in a way Lockbook doesn't understand")),
    }
    while completed.is_none() {
        let Some(line) = server.next(until, stop)? else { break };
        completed = done(serde_json::from_str::<Value>(&line).ok().as_ref());
    }
    let completed = completed.ok_or_else(|| failed("Codex stopped before signing in"))?;
    match completed["success"].as_bool() {
        Some(true) => Ok(()),
        _ => Err(failed(
            completed["error"]
                .as_str()
                .unwrap_or("Codex didn't sign in"),
        )),
    }
}

fn antigravity_start(
    cli: &Path, until: Instant, stop: &AtomicBool,
) -> Result<(Spoken, Value), Error> {
    let mut agent = Spoken::start(cli, &["acp"])?;
    let hello = json!({
        "protocolVersion": 1,
        "clientCapabilities": {},
        "clientInfo": {"name": "lockbook", "version": env!("CARGO_PKG_VERSION")},
    });
    let begun = agent
        .call("initialize", hello, until, stop, |_, _| {})?
        .map_err(|(_, said)| failed(&said))?;
    Ok((agent, begun))
}

fn antigravity_methods(begun: &Value) -> Vec<Method> {
    let listed = begun["authMethods"].as_array().cloned().unwrap_or_default();
    listed
        .iter()
        .filter_map(|method| {
            let id = method["id"].as_str()?.to_string();
            let key = id.contains("api-key").then(|| "Gemini API key".to_string());
            Some(Method {
                name: method["name"].as_str().unwrap_or(&id).to_string(),
                detail: method["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                id,
                key,
            })
        })
        .collect()
}

fn antigravity_account(cli: &Path) -> Result<Account, Error> {
    let stop = AtomicBool::new(false);
    let until = Instant::now() + ASKING;
    let (mut agent, begun) = antigravity_start(cli, until, &stop)?;
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let session = json!({"cwd": cwd, "mcpServers": []});
    match agent.call("session/new", session, until, &stop, |_, _| {})? {
        Ok(made) => {
            if let Some(id) = made["sessionId"].as_str() {
                let close = json!({"sessionId": id});
                let _ = agent.call("session/close", close, until, &stop, |_, _| {});
            }
            Ok(Account::In(None))
        }
        Err((code, said)) if code == -32000 || said.to_lowercase().contains("authentication") => {
            Ok(Account::Out(antigravity_methods(&begun)))
        }
        Err((_, said)) => Err(failed(&said)),
    }
}

fn antigravity_sign_in(
    cli: &Path, method: &str, key: Option<&str>, stop: &AtomicBool, on: &mut impl FnMut(Signing),
) -> Result<(), Error> {
    let until = Instant::now() + SIGNING;
    let (mut agent, begun) = antigravity_start(cli, until, stop)?;
    let chosen = antigravity_methods(&begun)
        .into_iter()
        .find(|m| m.id == method)
        .ok_or_else(|| failed("Antigravity has no such way to sign in"))?;
    let mut params = json!({"methodId": method});
    match (&chosen.key, key) {
        (Some(_), Some(key)) => params["_meta"] = json!({"apiKey": key.trim()}),
        (Some(what), None) => return Err(failed(&format!("a {what} is needed"))),
        (None, _) => {}
    }
    let mut opened = false;
    let heard = |line: &str, _: Option<&Value>| {
        if let Some(url) = link(line).filter(|_| !opened) {
            opened = true;
            on(Signing::Open(url));
        }
    };
    agent
        .call("authenticate", params, until, stop, heard)?
        .map_err(|(_, said)| failed(&said))?;
    Ok(())
}

fn last(said: &[String]) -> Option<&str> {
    said.iter()
        .rev()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
}

fn failed(why: &str) -> Error {
    Error::SignIn(why.to_string())
}

fn io(err: std::io::Error) -> Error {
    Error::SignIn(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn script(body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lb-signin-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cli");
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn a_link_is_found_in_whatever_a_cli_prints() {
        let said = "Opening (https://claude.ai/oauth/authorize?code=true&x=1) in your browser";
        assert_eq!(link(said).as_deref(), Some("https://claude.ai/oauth/authorize?code=true&x=1"));
        assert_eq!(link("visit https://a.b/c."), Some("https://a.b/c.".into()));
        assert_eq!(link("nothing here https://"), None);
    }

    #[test]
    fn claude_code_says_whether_its_signed_in() {
        let signed_in = script(r#"echo '{"loggedIn": true, "email": "me@example.com"}'"#);
        assert_eq!(
            account(Harness::ClaudeCode, &signed_in).unwrap(),
            Account::In(Some("me@example.com".into()))
        );
        let signed_out = script(r#"echo '{"loggedIn": false}'"#);
        let Account::Out(methods) = account(Harness::ClaudeCode, &signed_out).unwrap() else {
            panic!("signed out")
        };
        assert_eq!(methods[0].id, "claudeai");
    }

    #[test]
    fn claude_code_sign_in_shows_its_link_and_takes_a_pasted_code() {
        let cli = script(
            r#"if [ "$1" = auth ] && [ "$2" = status ]; then
  if [ -f "$0.done" ]; then echo '{"loggedIn": true}'; else echo '{"loggedIn": false}'; fi
  exit 0
fi
echo "Browser didn't open? Use the url below to sign in:"
echo "https://claude.ai/oauth/authorize?code=true"
echo "Paste code here if prompted >"
read code
[ "$code" = "abc123" ] && touch "$0.done" && echo "Login successful." && exit 0
echo "Invalid code" >&2; exit 1
"#,
        );
        let stop = AtomicBool::new(false);
        let (codes, pasted) = channel();
        let mut seen = Vec::new();
        let result = sign_in(Harness::ClaudeCode, &cli, "claudeai", None, &stop, &pasted, |s| {
            if s == Signing::Paste {
                codes.send("abc123".into()).unwrap();
            }
            seen.push(s);
        });
        result.unwrap();
        assert!(
            seen.contains(&Signing::Open("https://claude.ai/oauth/authorize?code=true".into()))
        );
        assert!(seen.contains(&Signing::Paste));
    }

    #[test]
    fn a_sign_in_can_be_cancelled() {
        let cli = script("sleep 30\n");
        let stop = AtomicBool::new(true);
        let (_codes, pasted) = channel();
        let err = sign_in(Harness::ClaudeCode, &cli, "claudeai", None, &stop, &pasted, |_| {})
            .unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
    }
}
