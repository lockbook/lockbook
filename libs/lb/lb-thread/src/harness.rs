//! The agents a thread's session can be. All but one are coding agents of someone else's making:
//! each a program run as a child process, a turn at a time, whose printed frames are read into
//! a thread's own terms. The other is Lockbook's own (see [`crate::lockbook`]), which runs in
//! the app and keeps its session in the thread.
//!
//! What's here is what the programs share: starting one, stopping it, and the [`Frame`]s their
//! output is read as. How each is asked for a turn and what it prints is in its own module.

use crate::{Error, antigravity, claude, grok, pi};
use lb_rs::model::thread::Item;
use std::path::{Path, PathBuf};
use std::process::Stdio;
#[cfg(unix)]
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout};
use tokio::task::JoinHandle;

/// How long a harness has to wind down once it's told to stop. Claude Code takes about half a
/// second and Antigravity about one.
#[cfg(unix)]
const STOP_GRACE: Duration = Duration::from_secs(5);
/// Grok Build says it can take ten seconds to stop what it began.
#[cfg(unix)]
const GROK_STOP_GRACE: Duration = Duration::from_secs(12);

/// The most kept of a command's output, a patch, and anything else a result said.
pub(crate) const OUTPUT_MAX: usize = 2_000;
pub(crate) const PATCH_MAX: usize = 4_000;
pub(crate) const TEXT_MAX: usize = 1_000;

/// An agent that can run a thread's session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Harness {
    ClaudeCode,
    Antigravity,
    GrokBuild,
    Pi,
    /// Lockbook's own, which works on the notes around the thread and not on a folder of the
    /// device's.
    Lockbook,
}

impl Default for Harness {
    /// Claude Code where a program can be run, and Lockbook's own where none can.
    fn default() -> Self {
        if Harness::ClaudeCode.runs_here() { Harness::ClaudeCode } else { Harness::Lockbook }
    }
}

impl Harness {
    pub const ALL: [Harness; 5] = [
        Harness::ClaudeCode,
        Harness::Antigravity,
        Harness::GrokBuild,
        Harness::Pi,
        Harness::Lockbook,
    ];

    /// Whether its session lives on one device, the thread's host, which alone sends. Lockbook's
    /// own lives in the thread, so anyone the thread is shared with sends from any device.
    pub fn hosted(self) -> bool {
        self != Harness::Lockbook
    }

    /// Whether this kind of device can run it. A phone runs no programs but the app.
    pub fn runs_here(self) -> bool {
        !self.hosted() || !cfg!(any(target_os = "ios", target_os = "android"))
    }

    /// What a thread's `session` line calls it.
    pub fn name(self) -> &'static str {
        match self {
            Harness::Lockbook => "lockbook",
            Harness::ClaudeCode => "claude_code",
            Harness::Antigravity => "antigravity",
            Harness::GrokBuild => "grok_build",
            Harness::Pi => "pi",
        }
    }

    /// The harness a `session` line names, where this build can run it.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|harness| harness.name() == name)
    }

    /// What people call it.
    pub fn label(self) -> &'static str {
        match self {
            Harness::Lockbook => "Lockbook",
            Harness::ClaudeCode => "Claude Code",
            Harness::Antigravity => "Antigravity",
            Harness::GrokBuild => "Grok Build",
            Harness::Pi => "Pi",
        }
    }

    /// Its program on this device, or its bare name for the `PATH` to settle where it isn't
    /// found. Lockbook's own has none.
    pub fn find(self) -> PathBuf {
        match self {
            Harness::Lockbook => PathBuf::new(),
            Harness::ClaudeCode => claude::find(),
            Harness::Antigravity => antigravity::find(),
            Harness::GrokBuild => grok::find(),
            Harness::Pi => pi::find(),
        }
    }
}

/// Which session a turn runs in.
pub(crate) enum Session<'a> {
    /// A new one, to be known by this id where the harness lets it be named.
    New(&'a str),
    Resume(&'a str),
}

pub(crate) struct Spawn<'a> {
    pub harness: Harness,
    pub program: &'a Path,
    pub dir: &'a Path,
    pub session: Session<'a>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// As Claude Code names its modes, which is how a thread's are kept.
    pub permission_mode: Option<&'a str>,
    pub prompt: &'a str,
}

pub(crate) struct Running {
    pub child: Child,
    pub stdout: Lines<BufReader<ChildStdout>>,
    stderr: JoinHandle<String>,
    /// The signal that tells it to stop, and how long it has to wind down once told.
    #[cfg(unix)]
    signal: libc::c_int,
    #[cfg(unix)]
    grace: Duration,
}

pub(crate) async fn spawn(spawn: Spawn<'_>) -> Result<Running, Error> {
    // without this a missing folder reads as a missing harness
    if !spawn.dir.is_dir() {
        return Err(Error::Harness(format!(
            "the folder the session works in isn't on this device: {}",
            spawn.dir.display()
        )));
    }
    let (mut command, typed) = match spawn.harness {
        Harness::Lockbook => return Err(not_a_program()),
        Harness::ClaudeCode => claude::command(&spawn),
        Harness::Antigravity => antigravity::command(&spawn),
        Harness::GrokBuild => grok::command(&spawn),
        Harness::Pi => pi::command(&spawn),
    };
    let mut child = command
        .current_dir(spawn.dir)
        .stdin(if typed.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| {
            Error::Harness(format!("couldn't start {}: {err}", spawn.program.display()))
        })?;

    if let Some(typed) = typed {
        let mut stdin = child.stdin.take().expect("stdin is piped");
        stdin.write_all(typed.as_bytes()).await?;
        drop(stdin);
    }

    let stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let stderr = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    Ok(Running {
        child,
        stdout,
        stderr,
        #[cfg(unix)]
        signal: match spawn.harness {
            Harness::Pi => libc::SIGTERM,
            Harness::ClaudeCode | Harness::Antigravity | Harness::GrokBuild | Harness::Lockbook => {
                libc::SIGINT
            }
        },
        #[cfg(unix)]
        grace: match spawn.harness {
            Harness::GrokBuild => GROK_STOP_GRACE,
            Harness::ClaudeCode | Harness::Antigravity | Harness::Pi | Harness::Lockbook => {
                STOP_GRACE
            }
        },
    })
}

impl Running {
    /// Waits for the harness to exit. Returns whether it succeeded and what it left on stderr.
    pub(crate) async fn finish(mut self) -> Result<(bool, String), Error> {
        let status = self.child.wait().await?;
        let stderr = self.stderr.await.unwrap_or_default();
        Ok((status.success(), stderr))
    }

    /// Stops the harness the way Ctrl-C does, and kills it if it won't go. Claude Code ends the
    /// command it's running when stopped so, as does Grok Build; killed outright, they would
    /// leave that command running. Antigravity leaves it running either way. Pi ends its command
    /// only when asked to terminate, so that is what it's sent.
    pub(crate) async fn stop(mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // SAFETY: signals a child this process started and hasn't waited for, so the id is
            // still that child's
            unsafe { libc::kill(pid as libc::pid_t, self.signal) };
            // what it prints on its way out isn't kept, but is read so that it can go
            let gone = async {
                while let Ok(Some(_)) = self.stdout.next_line().await {}
                self.child.wait().await
            };
            if tokio::time::timeout(self.grace, gone).await.is_ok() {
                self.stderr.abort();
                return;
            }
        }
        let _ = self.child.kill().await;
        self.stderr.abort();
    }
}

/// A line of a harness's stdout that matters here, or a part of one.
#[derive(PartialEq, Debug)]
pub(crate) enum Frame {
    /// The session the turn is running in, and the folder it works in.
    Init {
        session: String,
        cwd: String,
    },
    /// What the agent did, each with the subagent that did it where one did.
    Items(Vec<(Option<String>, Item)>),
    /// The reply as it's being written, ahead of the item that will hold it.
    Stream(Stream),
    /// How the turn came out, in its own words.
    Result {
        is_error: bool,
        text: Option<String>,
    },
    /// The session to resume isn't there, and the harness has gone on without it. The turn is
    /// to be stopped, with this to say why.
    Gone(String),
    Other,
}

#[derive(PartialEq, Debug)]
pub(crate) enum Stream {
    /// A block of the reply began: thinking, or words for the reader.
    Begin {
        thinking: bool,
    },
    More(String),
    /// The block is complete; its item follows.
    End,
}

/// Reads a harness's lines into frames.
pub(crate) enum Import {
    Claude(claude::Import),
    Antigravity(antigravity::Import),
    Grok(grok::Import),
    Pi(pi::Import),
}

impl Import {
    pub(crate) fn new(spawn: &Spawn<'_>) -> Result<Self, Error> {
        Ok(match spawn.harness {
            Harness::ClaudeCode => Import::Claude(claude::Import::default()),
            Harness::Antigravity => Import::Antigravity(antigravity::Import::new(spawn)),
            Harness::GrokBuild => Import::Grok(grok::Import::default()),
            Harness::Pi => Import::Pi(pi::Import::default()),
            Harness::Lockbook => return Err(not_a_program()),
        })
    }

    /// What a line says, in order. Most say one thing or nothing.
    pub(crate) fn frames(&mut self, line: &str) -> Vec<Frame> {
        match self {
            Import::Claude(import) => vec![import.frame(line)],
            Import::Antigravity(import) => import.frames(line),
            Import::Grok(import) => vec![import.frame(line)],
            Import::Pi(import) => import.frames(line),
        }
    }
}

/// Why Lockbook's own harness can't be started as the others are.
fn not_a_program() -> Error {
    Error::Harness("Lockbook's own agent runs in the app, not as a program".into())
}

/// `name` on this device: on the `PATH`, or at one of `installed` under the home folder, or
/// where package managers put programs. An app opened from a desktop doesn't get the `PATH` a
/// shell would.
pub(crate) fn on_this_device(name: &str, installed: &[&str]) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let installed = installed
        .iter()
        .filter_map(|at| Some(home.as_ref()?.join(at)));
    let shared = ["/opt/homebrew/bin", "/usr/local/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name));
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join(name));
    on_path
        .chain(installed)
        .chain(shared)
        .find(|at| at.is_file())
        .unwrap_or_else(|| name.into())
}

pub(crate) fn one_line(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    let mut line: String = first.chars().take(200).collect();
    if line.len() < text.trim_end().len() {
        line.push('…');
    }
    line
}

/// The first `max` characters of `text`, and whether that left any out.
pub(crate) fn head(text: &str, max: usize) -> (String, bool) {
    let text = text.trim();
    let kept: String = text.chars().take(max).collect();
    let clipped = kept.len() < text.len();
    (kept, clipped)
}

/// The last `max` characters of `text`, and whether that left any out.
pub(crate) fn tail(text: &str, max: usize) -> (String, bool) {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(max);
    (text.chars().skip(skip).collect(), skip > 0)
}
