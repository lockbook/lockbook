use crate::process::hidden;
use crate::{Error, Harness};
use serde_json::{Value, json};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const OPENS_TERMINAL: bool = cfg!(target_os = "macos");

const GOOGLE: &str = "oauth-personal";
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
    Asks { prompt: String, about: String, page: Option<String> },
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
    answers: &Receiver<String>, mut on: impl FnMut(Signing),
) -> Result<(), Error> {
    on(Signing::Waiting);
    match harness {
        Harness::ClaudeCode => claude_sign_in(cli, method, stop, answers, &mut on),
        Harness::Codex => codex_sign_in(cli, method, key, stop, &mut on),
        Harness::Antigravity => antigravity_sign_in(cli, method, key, stop, answers, &mut on),
    }
}

pub fn terminal(harness: Harness, cli: &Path) -> String {
    let cli = quoted(&cli.to_string_lossy(), cfg!(windows));
    match harness {
        Harness::ClaudeCode => format!("{cli} auth login"),
        Harness::Codex | Harness::Antigravity => format!("{cli} login"),
    }
}

fn quoted(cli: &str, powershell: bool) -> String {
    let plain = |c: char| {
        c.is_ascii_alphanumeric() || "/._-".contains(c) || (powershell && r"\:".contains(c))
    };
    match (cli.chars().all(plain), powershell) {
        (true, _) => cli.to_string(),
        (false, true) => format!("& '{}'", cli.replace('\'', "''")),
        (false, false) => format!("'{}'", cli.replace('\'', "'\\''")),
    }
}

pub fn open_terminal(command: &str) -> Result<(), Error> {
    if !OPENS_TERMINAL {
        return Err(failed("Lockbook can't open one on this device"));
    }
    let script = std::env::temp_dir().join("lockbook-sign-in.command");
    let after = "echo; echo 'Go back to Lockbook once you have signed in.'";
    std::fs::write(&script, format!("#!/bin/sh\n{command}\n{after}\n")).map_err(io)?;
    crate::download::executable(&script)?;
    let opened = Command::new("open")
        .args(["-a", "Terminal"])
        .arg(&script)
        .status()
        .map_err(io)?;
    match opened.success() {
        true => Ok(()),
        false => Err(failed("Terminal didn't open")),
    }
}

struct Spoken {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    unfinished: Vec<Arc<Mutex<String>>>,
    asked: u64,
}

impl Spoken {
    fn start(cli: &Path, args: &[&str]) -> Result<Self, Error> {
        let mut child = hidden(&mut Command::new(cli))
            .args(args)
            .env("NO_COLOR", "1")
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
        let mut unfinished = Vec::new();
        for mut pipe in pipes.into_iter().flatten() {
            let tx = tx.clone();
            let rest = Arc::new(Mutex::new(String::new()));
            unfinished.push(rest.clone());
            std::thread::spawn(move || {
                let (mut held, mut chunk) = (Vec::new(), [0; 4096]);
                loop {
                    let read = match pipe.read(&mut chunk) {
                        Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                        read => read.unwrap_or(0),
                    };
                    held.extend_from_slice(&chunk[..read]);
                    if read == 0 && !held.is_empty() {
                        held.push(b'\n');
                    }
                    while let Some(end) = held.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = held.drain(..=end).collect();
                        let line = String::from_utf8_lossy(&line);
                        if tx.send(line.trim_end_matches(['\r', '\n']).into()).is_err() {
                            return;
                        }
                    }
                    *rest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        String::from_utf8_lossy(&held).into();
                    if read == 0 {
                        return;
                    }
                }
            });
        }
        let stdin = child.stdin.take();
        Ok(Self { child, stdin, lines, unfinished, asked: 0 })
    }

    fn asking(&self) -> String {
        self.unfinished
            .iter()
            .map(|rest| rest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
            .map(|rest| rest.trim().to_string())
            .find(|rest| !rest.is_empty())
            .unwrap_or_default()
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

fn trusted(harness: Harness, url: &str) -> Option<String> {
    let hosts: &[&str] = match harness {
        Harness::ClaudeCode => &["claude.ai", "claude.com", "anthropic.com"],
        Harness::Codex => &["openai.com", "chatgpt.com"],
        Harness::Antigravity => &["accounts.google.com", "antigravity.google"],
    };
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?;
    let known = hosts
        .iter()
        .any(|site| host == *site || host.ends_with(&format!(".{site}")));
    let plain = url.scheme() == "https" && url.username().is_empty() && url.password().is_none();
    (known && plain).then(|| url.into())
}

fn link(harness: Harness, said: &str) -> Option<String> {
    said.split(|c: char| c.is_whitespace() || "\"'<>()".contains(c))
        .find_map(|word| trusted(harness, word))
}

fn about(said: &[String]) -> String {
    said.split(|line| line.trim().is_empty())
        .rfind(|lines| !lines.is_empty())
        .map(|lines| lines.iter().map(|line| line.trim()).collect::<Vec<_>>())
        .unwrap_or_default()
        .join("\n")
}

fn claude_account(cli: &Path) -> Result<Account, Error> {
    let ran = hidden(&mut Command::new(cli))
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
    cli: &Path, method: &str, stop: &AtomicBool, answers: &Receiver<String>,
    on: &mut impl FnMut(Signing),
) -> Result<(), Error> {
    if !claude_methods().iter().any(|m| m.id == method) {
        return Err(failed("Claude Code has no such way to sign in"));
    }
    let flag = format!("--{method}");
    let said = cli_login(Harness::ClaudeCode, cli, &["auth", "login", &flag], stop, answers, on)?;
    match claude_account(cli)? {
        Account::In(_) => Ok(()),
        Account::Out(_) => Err(failed(last(&said).unwrap_or("Claude Code didn't sign in"))),
    }
}

fn cli_login(
    harness: Harness, cli: &Path, args: &[&str], stop: &AtomicBool, answers: &Receiver<String>,
    on: &mut impl FnMut(Signing),
) -> Result<Vec<String>, Error> {
    let mut login = Spoken::start(cli, args)?;
    let until = Instant::now() + SIGNING;
    let (mut page, mut since, mut asked) = (None, 0, String::new());
    let mut said = Vec::new();
    loop {
        if let Ok(answer) = answers.try_recv() {
            login.say(answer.trim().lines().next().unwrap_or_default())?;
            since = said.len();
            on(Signing::Waiting);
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
                let prompt = login.asking();
                if !prompt.is_empty() && prompt != asked {
                    asked = prompt.clone();
                    let (about, page) = (about(&said[since..]), page.clone());
                    on(Signing::Asks { prompt, about, page });
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        asked.clear();
        let found = link(harness, &line).filter(|_| page.is_none());
        said.push(line);
        if let Some(url) = found {
            (page, since) = (Some(url.clone()), said.len());
            on(Signing::Open(url));
        }
    }
    let (ok, rest) = login.finish(until, stop)?;
    said.extend(rest);
    match ok {
        true => Ok(said),
        false => Err(failed(last(&said).unwrap_or("signing in failed"))),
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
    let page = |named: &str| {
        trusted(Harness::Codex, started[named].as_str().unwrap_or_default())
            .ok_or_else(|| failed("Codex gave a sign-in page Lockbook doesn't recognise"))
    };
    match started["type"].as_str() {
        Some("apiKey") => return Ok(()),
        Some("chatgpt") => on(Signing::Open(page("authUrl")?)),
        Some("chatgptDeviceCode") => on(Signing::Code {
            url: page("verificationUrl")?,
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
    cli: &Path, method: &str, key: Option<&str>, stop: &AtomicBool, answers: &Receiver<String>,
    on: &mut impl FnMut(Signing),
) -> Result<(), Error> {
    if method == GOOGLE {
        let said = cli_login(Harness::Antigravity, cli, &["login"], stop, answers, on)?;
        return match antigravity_account(cli)? {
            Account::In(_) => Ok(()),
            Account::Out(_) => Err(failed(last(&said).unwrap_or("Antigravity didn't sign in"))),
        };
    }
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
    agent
        .call("authenticate", params, until, stop, |_, _| {})?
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
        let mut written = Command::new("sh")
            .args(["-c", r#"cat > "$0" && chmod +x "$0""#])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let body = format!("#!/bin/sh\n{body}");
        written
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        assert!(written.wait().unwrap().success());
        path
    }

    #[test]
    fn only_a_link_to_the_harness_makers_own_site_is_taken() {
        let page = "https://claude.ai/oauth/authorize?code=true&x=1";
        let said = format!("Opening ({page}) in your browser");
        assert_eq!(link(Harness::ClaudeCode, &said).as_deref(), Some(page));
        let google =
            "https://accounts.google.com/o/oauth2/auth?redirect_uri=http%3A%2F%2Flocalhost";
        assert_eq!(link(Harness::Antigravity, google).as_deref(), Some(google));
        assert_eq!(link(Harness::Antigravity, page), None);
        for other in [
            "https://claude.ai.example.com/oauth",
            "https://example.com/?next=https://claude.ai",
            "https://claude.ai@example.com/oauth",
            "https://example.com\\@claude.ai/oauth",
            "http://claude.ai/oauth",
            "nothing here https://",
        ] {
            assert_eq!(link(Harness::ClaudeCode, other), None, "{other}");
        }
    }

    #[test]
    fn a_terminal_command_survives_an_awkward_path() {
        let plain = terminal(Harness::ClaudeCode, Path::new("/opt/homebrew/bin/claude"));
        assert_eq!(plain, "/opt/homebrew/bin/claude auth login");
        let spaced = terminal(Harness::Codex, Path::new("/Users/me/App Support/it's/codex"));
        assert_eq!(spaced, r"'/Users/me/App Support/it'\''s/codex' login");
    }

    #[test]
    fn on_windows_a_terminal_command_is_one_powershell_runs() {
        let plain = r"C:\Users\me\AppData\Roaming\npm\codex.cmd";
        assert_eq!(quoted(plain, true), plain);
        let spaced = quoted(r"C:\Users\Jo O'Neil\.local\bin\claude.exe", true);
        assert_eq!(spaced, r"& 'C:\Users\Jo O''Neil\.local\bin\claude.exe'");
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
echo "Opening browser to sign in…"
echo "If the browser didn't open, visit:"
echo "https://claude.ai/oauth/authorize?code=true"
printf 'Paste code here if prompted > '
read code
[ "$code" = "abc123" ] && touch "$0.done" && echo "Login successful." && exit 0
echo "Invalid code" >&2; exit 1
"#,
        );
        let stop = AtomicBool::new(false);
        let (codes, answers) = channel();
        let mut seen = Vec::new();
        let result = sign_in(Harness::ClaudeCode, &cli, "claudeai", None, &stop, &answers, |s| {
            if matches!(s, Signing::Asks { .. }) {
                codes.send(" abc123\n".into()).unwrap();
            }
            seen.push(s);
        });
        result.unwrap();
        let page = "https://claude.ai/oauth/authorize?code=true".to_string();
        assert!(seen.contains(&Signing::Open(page.clone())));
        let prompt = "Paste code here if prompted >".to_string();
        assert!(seen.contains(&Signing::Asks { prompt, about: String::new(), page: Some(page) }));
    }

    #[test]
    fn a_question_asked_after_the_browser_is_passed_on_with_what_it_is_about() {
        let cli = script(
            r#"echo "Opening your browser to sign in with Google..."
echo "If the browser doesn't open automatically, visit:"
echo
echo "  https://accounts.google.com/o/oauth2/auth?client_id=lockbook"
echo
echo "Waiting for sign-in to complete..."
echo
echo "Select a plan for me@example.com:"
echo "  1. Antigravity Starter Quota"
printf 'Enter plan number (1-1, or q to cancel): '
read plan
[ "$plan" = 1 ] && exit 0
echo "Error: login cancelled" >&2; exit 1
"#,
        );
        let stop = AtomicBool::new(false);
        let (plans, answers) = channel();
        let mut seen = Vec::new();
        let mut on = |s: Signing| {
            if matches!(s, Signing::Asks { .. }) {
                plans.send("1".into()).unwrap();
            }
            seen.push(s);
        };
        cli_login(Harness::Antigravity, &cli, &[], &stop, &answers, &mut on).unwrap();
        let asked = Signing::Asks {
            prompt: "Enter plan number (1-1, or q to cancel):".into(),
            about: "Select a plan for me@example.com:\n1. Antigravity Starter Quota".into(),
            page: Some("https://accounts.google.com/o/oauth2/auth?client_id=lockbook".into()),
        };
        assert_eq!(seen.last(), Some(&Signing::Waiting));
        assert!(seen.contains(&asked), "{seen:?}");
    }

    #[test]
    fn a_sign_in_can_be_cancelled() {
        let cli = script("sleep 30\n");
        let stop = AtomicBool::new(true);
        let (_codes, answers) = channel();
        let err = sign_in(Harness::ClaudeCode, &cli, "claudeai", None, &stop, &answers, |_| {})
            .unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
    }
}
