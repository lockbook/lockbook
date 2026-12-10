//! The turn loop. One driver per chat, on its own thread. A command starts a
//! run: completions with tool calls until the model stops calling tools,
//! each finished piece settled into the store as it lands. Stop cancels the
//! stream and settles what was streamed. The thread is synchronous; only the
//! streaming completion runs on the runtime, so the store and the tools may
//! block freely.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use lb_rs::Uuid;
use lb_rs::model::chat::{Body, Chat, Entry, Mention, Settings};
use serde_json::json;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::warn;

use crate::context::{self, truncate};
use crate::provider::Provider;
use crate::store::Store;
use crate::territory::Territory;
use crate::tools::{ToolOutcome, Tools};
use crate::web;
use crate::wire::{self, Call, Piece, Request};

/// Bytes of a tool result written to the chat.
pub const TOOL_RESULT_CAP: usize = 16 * 1024;
/// Added to the prompt while the device is offline.
const OFFLINE: &str = " The device is offline right now: web search and fetch will not work \
    until it is back, so say so when asked for something they would be needed for.";

/// What a call is answered with once it has answered the same twice.
const REPEATED: &str = "you have made this call twice already and it answered the same; \
    do something else or answer the user";

pub enum Cmd {
    Say {
        text: String,
        mentions: Vec<Mention>,
    },
    /// Replace the message `id` and everything after it, then run.
    Edit {
        id: Uuid,
        text: String,
        mentions: Vec<Mention>,
    },
    /// Drop everything after the last message and run again.
    Regenerate,
    /// Run on from where the last turn stopped, keeping what it had done.
    Resume,
    /// Persist this user's settings without running.
    SetSettings(Settings),
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    RunStarted,
    Delta(String),
    /// More of what the model shows of its thinking.
    Thinking(String),
    ToolStarted(Call),
    /// A line settled into the chat.
    Written(Entry),
    /// A line could not be written to the chat; the run stops.
    Lost {
        entry: Entry,
        error: String,
    },
    RunEnded,
}

pub struct Config {
    pub user: String,
    pub working_dir: String,
    pub provider: Box<dyn Fn() -> Result<Provider, String> + Send>,
    /// The model's context window in tokens, when known. Asked before every
    /// completion, so it remembers what it learned.
    pub window: fn(&Provider) -> Option<u64>,
}

pub struct Driver {
    cmds: UnboundedSender<Cmd>,
    events: Receiver<Event>,
    busy: Arc<AtomicBool>,
}

/// A way to send the driver commands from any thread.
#[derive(Clone)]
pub struct Handle(UnboundedSender<Cmd>);

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.0.send(cmd);
    }

    /// Whether `other` leads to the same driver.
    pub fn is(&self, other: &Handle) -> bool {
        self.0.same_channel(&other.0)
    }

    /// A handle onto a channel of one's own, for a host's tests.
    pub fn from_sender(sender: UnboundedSender<Cmd>) -> Handle {
        Handle(sender)
    }
}

impl Driver {
    /// `wake` is called after every event, from the driver thread.
    pub fn spawn(
        store: impl Store + 'static, tools: impl Tools + 'static, config: Config,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Driver {
        let (cmds, cmd_rx) = unbounded_channel();
        let (event_tx, events) = channel();
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = busy.clone();
        std::thread::Builder::new()
            .name("lb-chat".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .expect("runtime");
                let client = rt.block_on(async {
                    lb_rs::io::network::client_builder()
                        .build()
                        .unwrap_or_default()
                });
                Worker {
                    lines: Lines { store: Box::new(store), events: event_tx, wake: Box::new(wake) },
                    tools: Box::new(tools),
                    config,
                    busy: worker_busy,
                    client,
                    rt,
                    made: Made::default(),
                    squeeze: 1.0,
                }
                .run(cmd_rx);
            })
            .expect("spawn chat driver");
        Driver { cmds, events, busy }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    pub fn handle(&self) -> Handle {
        Handle(self.cmds.clone())
    }

    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }
}

struct Worker {
    lines: Lines,
    tools: Box<dyn Tools>,
    config: Config,
    busy: Arc<AtomicBool>,
    client: reqwest::Client,
    rt: Runtime,
    made: Made,
    /// The share of the estimated budget used, lowered when a provider
    /// refuses a prompt as too long for its window.
    squeeze: f64,
}

/// Where settled lines go, and who is told of them.
pub(crate) struct Lines {
    pub(crate) store: Box<dyn Store>,
    events: Sender<Event>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Lines {
    /// Appends `entry`; false means it was lost and the run should stop.
    pub(crate) fn settle(&self, entry: Entry) -> bool {
        match self.store.append(entry.clone()) {
            Ok(stored) => {
                self.emit(Event::Written(stored));
                true
            }
            Err(error) => {
                self.emit(Event::Lost { entry, error });
                false
            }
        }
    }

    pub(crate) fn emit(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }
}

/// The calls made in a run and what each answered: one made again to the
/// same answer is refused, and made once more it ends the run.
#[derive(Default)]
pub(crate) struct Made(Vec<MadeCall>);

struct MadeCall {
    name: String,
    args: serde_json::Value,
    answer: Option<(String, bool)>,
    repeats: usize,
}

impl Made {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Runs `call` through `run`, unless it has answered the same twice.
    pub(crate) fn call(
        &mut self, call: &Call, run: impl FnOnce(&Call) -> ToolOutcome,
    ) -> ToolOutcome {
        let same = |m: &MadeCall| m.name == call.name && m.args == call.args;
        let at = self.0.iter().position(same).unwrap_or_else(|| {
            let (name, args) = (call.name.clone(), call.args.clone());
            self.0
                .push(MadeCall { name, args, answer: None, repeats: 0 });
            self.0.len() - 1
        });
        match self.0[at].repeats {
            0 => {}
            1 => {
                self.0[at].repeats = 2;
                return ToolOutcome::err(REPEATED);
            }
            _ => return ToolOutcome::Abort { text: format!("{} kept repeating", call.name) },
        }
        let outcome = run(call);
        if let ToolOutcome::Done { text, ok } = &outcome {
            let answer = Some((text.clone(), *ok));
            if self.0[at].answer == answer {
                self.0[at].repeats = 1;
            } else {
                // A new answer is progress: earlier repeats no longer count.
                self.0.iter_mut().for_each(|m| m.repeats = 0);
                self.0[at].answer = answer;
            }
        }
        outcome
    }
}

enum Outcome {
    Finished(wire::Completion),
    Stopped,
    Failed(String),
}

impl Worker {
    fn run(mut self, mut cmds: UnboundedReceiver<Cmd>) {
        while let Some(cmd) = cmds.blocking_recv() {
            let user = self.config.user.clone();
            let staged = match cmd {
                Cmd::Say { text, mentions } => self
                    .lines
                    .store
                    .append(said(&user, text, mentions))
                    .map(Some),
                Cmd::Edit { id, text, mentions } => {
                    let entry = said(&user, text, mentions);
                    self.lines
                        .store
                        .update(&mut |chat| {
                            chat.truncate_from(id, &user);
                            chat.push(entry.clone());
                        })
                        .map(|chat| chat.entries.last().cloned())
                }
                Cmd::Regenerate => self
                    .lines
                    .store
                    .update(&mut |chat| {
                        chat.truncate_after_last_user(&user);
                    })
                    .map(|_| None),
                Cmd::Resume => {
                    self.turn(&mut cmds, false);
                    continue;
                }
                Cmd::SetSettings(settings) => {
                    let saved = self
                        .lines
                        .store
                        .update(&mut |chat| chat.set_settings(&user, settings.clone()));
                    if let Err(err) = saved {
                        self.lines.settle(Entry::error(&user, err));
                    }
                    continue;
                }
                Cmd::Stop => continue,
            };
            match staged {
                Ok(entry) => {
                    if let Some(entry) = entry {
                        self.lines.emit(Event::Written(entry));
                    }
                    self.turn(&mut cmds, true);
                }
                Err(err) => {
                    self.lines.settle(Entry::error(&user, err));
                }
            }
        }
    }

    /// A run: what the newest message attached is read first, unless the
    /// run goes on from a stop, when that was done.
    fn turn(&mut self, cmds: &mut UnboundedReceiver<Cmd>, attached: bool) {
        self.busy.store(true, Ordering::Relaxed);
        self.lines.emit(Event::RunStarted);
        self.made.clear();
        if !attached || self.read_attached(cmds) {
            self.rounds(cmds);
        }
        self.busy.store(false, Ordering::Relaxed);
        self.lines.emit(Event::RunEnded);
    }

    /// Reads what the newest message attached, as tool lines: the model
    /// keeps each note as it was then. Returns whether the run continues.
    fn read_attached(&mut self, cmds: &mut UnboundedReceiver<Cmd>) -> bool {
        let user = self.config.user.clone();
        let Ok((_, bytes)) = self.lines.store.load() else { return true };
        let chat = Chat::parse(&bytes);
        let newest = chat.entries.iter().rfind(|e| e.from == user);
        let Some(Body::User { mentions, .. }) = newest.map(|e| &e.body) else { return true };
        self.tools.prepare(&chat, &user, &self.config.working_dir);
        let calls = mentions
            .iter()
            .map(|mention| Call {
                id: Uuid::new_v4().to_string(),
                name: "read".into(),
                args: json!({ "path": self.tools.locate(mention) }),
                echo: None,
            })
            .collect();
        self.run_tools(calls, cmds)
    }

    fn rounds(&mut self, cmds: &mut UnboundedReceiver<Cmd>) {
        let user = self.config.user.clone();
        let mut squeezed = false;
        loop {
            let (provider, request) = match self.prepare() {
                Ok(ready) => ready,
                Err(err) => {
                    self.lines.settle(Entry::error(&user, err));
                    break;
                }
            };
            let (heard, outcome) = self.complete(&provider, &request, cmds);
            match outcome {
                Outcome::Stopped => {
                    if !heard.text.trim().is_empty() {
                        self.lines.settle(reply(&user, &provider, &heard, true));
                    }
                    break;
                }
                // Too long for the window by the provider's own count: the
                // round goes again, cut to fit.
                Outcome::Failed(err) if !squeezed && overflow(&err).is_some() => {
                    self.squeeze *= overflow(&err).unwrap_or(1.0) * 0.9;
                    squeezed = true;
                }
                Outcome::Failed(err) => {
                    self.lines.settle(Entry::error(&user, err));
                    break;
                }
                Outcome::Finished(mut completion) => {
                    squeezed = false;
                    keep_made(&mut *self.tools, &mut completion);
                    // What the provider ran itself came before what it said.
                    let served = completion.served.iter().map(|s| {
                        let result = if s.result.is_empty() { "done" } else { &s.result };
                        let mut entry = Entry::tool(&user, &s.name, s.args.clone(), result, true);
                        if let Body::Tool { server, .. } = &mut entry.body {
                            *server = true;
                        }
                        if let Some(echo) = &s.echo {
                            entry.extra.insert("echo".into(), json!(echo));
                        }
                        entry
                    });
                    if !served
                        .collect::<Vec<_>>()
                        .into_iter()
                        .all(|e| self.lines.settle(e))
                    {
                        break;
                    }
                    let said = reply(&user, &provider, &completion, false);
                    if !self.lines.settle(said) {
                        break;
                    }
                    // Its last call may be cut off mid-argument, so none run.
                    if completion.cut {
                        let why = "the reply ran out of room before it finished";
                        self.lines.settle(Entry::error(&user, why));
                        break;
                    }
                    if completion.calls.is_empty() {
                        break;
                    }
                    if !self.run_tools(completion.calls, cmds) {
                        break;
                    }
                }
            }
        }
    }

    /// Runs the calls in order. Returns whether the run continues.
    fn run_tools(&mut self, calls: Vec<Call>, cmds: &mut UnboundedReceiver<Cmd>) -> bool {
        let user = self.config.user.clone();
        for call in calls {
            self.lines.emit(Event::ToolStarted(call.clone()));
            let (text, ok) = match self.call(&call) {
                ToolOutcome::Done { text, ok } => (text, ok),
                ToolOutcome::Abort { text } => {
                    self.lines
                        .settle(Entry::error(&user, format!("stopped: {text}")));
                    return false;
                }
            };
            let result = truncate(&text, TOOL_RESULT_CAP);
            // A read keeps the file it read, so what it saw follows a move.
            let file = (ok && call.name == "read")
                .then(|| call.args.get("path").and_then(|p| p.as_str()))
                .flatten()
                .and_then(|path| self.tools.file_of(path));
            let mut entry = Entry::tool(&user, call.name, call.args, result, ok);
            if let Some(file) = file {
                entry.extra.insert("file".into(), json!(file));
            }
            if let Some(echo) = call.echo.and_then(|e| serde_json::to_value(e).ok()) {
                entry.extra.insert("echo".into(), echo);
            }
            if !self.lines.settle(entry) {
                return false;
            }
            // Told to stop, or nothing holds the driver any more.
            if matches!(cmds.try_recv(), Ok(Cmd::Stop) | Err(TryRecvError::Disconnected)) {
                return false;
            }
        }
        true
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        let Worker { made, tools, .. } = self;
        made.call(call, |call| tools.call(call))
    }

    /// The provider and request for the next completion.
    fn prepare(&mut self) -> Result<(Provider, Request), String> {
        let (_, bytes) = self.lines.store.load()?;
        let chat = Chat::parse(&bytes);
        let provider = (self.config.provider)()?;
        if provider.needs_key {
            return Err(format!("{} needs an API key", provider.label()));
        }
        let settings = chat.settings_for(&self.config.user);
        let territory = Territory::new(&self.config.working_dir, &settings);
        self.tools
            .prepare(&chat, &self.config.user, &self.config.working_dir);
        let instructions = self.tools.instructions(&self.config.working_dir);
        let mut system = context::system_prompt(&territory, &instructions);
        if self.tools.offline() {
            system.push_str(OFFLINE);
        }
        let mut tools = self.tools.schemas();
        if provider.reaches_the_web() {
            tools.retain(|tool| tool.name != web::SEARCH && tool.name != web::FETCH);
        }
        // The conversation gets three quarters of the window, at four bytes
        // a token, less the prompt and the schemas; the rest is the reply's.
        let budget = (self.config.window)(&provider).map(|window| {
            let fixed = tools.iter().fold(system.len(), |sum, tool| {
                sum + tool.name.len() + tool.description.len() + tool.parameters.to_string().len()
            });
            ((window as usize * 3).saturating_sub(fixed) as f64 * self.squeeze) as usize
        });
        let (sees, reads) = (provider.sees(), provider.reads_pdfs());
        let eyes = &mut self.tools;
        let mut see = |path: &str, file: Option<Uuid>| {
            let now = file.and_then(|id| eyes.path_of(id));
            eyes.media(now.as_deref().unwrap_or(path))
                .filter(|m| if m.is_pdf() { reads } else { sees })
        };
        let turns = context::turns(&chat, &self.config.user, budget, &mut see);
        let request = Request { system, turns, tools, effort: provider.effort.clone() };
        Ok((provider, request))
    }

    fn complete(
        &self, provider: &Provider, request: &Request, cmds: &mut UnboundedReceiver<Cmd>,
    ) -> (wire::Completion, Outcome) {
        let (delta_tx, mut deltas) = unbounded_channel::<Piece>();
        let mut heard = wire::Completion::default();
        let outcome = self.rt.block_on(async {
            let future = wire::complete(&self.client, provider, request, &delta_tx);
            tokio::pin!(future);
            loop {
                tokio::select! {
                    result = &mut future => break match result {
                        Ok(completion) => Outcome::Finished(completion),
                        Err(err) => Outcome::Failed(err),
                    },
                    Some(piece) = deltas.recv() => self.hear(&mut heard, piece),
                    cmd = cmds.recv() => match cmd {
                        Some(Cmd::Stop) | None => break Outcome::Stopped,
                        Some(_) => warn!("chat command ignored while a run is live"),
                    },
                }
            }
        });
        while let Ok(piece) = deltas.try_recv() {
            self.hear(&mut heard, piece);
        }
        (heard, outcome)
    }

    fn hear(&self, heard: &mut wire::Completion, piece: Piece) {
        match piece {
            Piece::Text(text) => {
                heard.text.push_str(&text);
                self.lines.emit(Event::Delta(text));
            }
            Piece::Thinking(text) => {
                heard.thinking.push_str(&text);
                self.lines.emit(Event::Thinking(text));
            }
        }
    }
}

/// The share of a prompt that would have fit, from a provider's refusal of
/// it as too long: Anthropic's "N tokens > M maximum", OpenAI's "maximum
/// context length is M tokens ... resulted in N tokens".
fn overflow(err: &str) -> Option<f64> {
    let numbers = |s: &str| -> Vec<f64> {
        s.split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse().ok())
            .collect()
    };
    let (sent, most) = if let Some(at) = err.find("prompt is too long") {
        let n = numbers(&err[at..]);
        (*n.first()?, *n.get(1)?)
    } else {
        let n = numbers(&err[err.find("maximum context length is")?..]);
        (*n.get(1)?, *n.first()?)
    };
    (sent > most && most > 0.0).then(|| most / sent)
}

/// The line for a message of the user's and what it attached.
fn said(user: &str, text: String, mentions: Vec<Mention>) -> Entry {
    let mut entry = Entry::user(user, text);
    if let Body::User { mentions: attached, .. } = &mut entry.body {
        *attached = mentions;
    }
    entry
}

/// Keeps each file the provider made beside the chat: its path becomes
/// the result of the call that made it, and it is shown under the reply.
fn keep_made(tools: &mut dyn Tools, completion: &mut wire::Completion) {
    for made in &mut completion.served {
        let Some((ext, bytes)) = made.file.take() else { continue };
        match tools.keep(&picture_name(&ext), &bytes) {
            Ok(path) => {
                completion.text.push_str(&format!("\n\n![]({path})"));
                made.result = path;
            }
            Err(e) => made.result = format!("the picture could not be kept: {e}"),
        }
    }
}

/// A name for a picture made now.
fn picture_name(ext: &str) -> String {
    format!("picture_{}.{ext}", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S"))
}

/// The reply line for what a completion said, whole or cut short.
fn reply(user: &str, provider: &Provider, said: &wire::Completion, cut_short: bool) -> Entry {
    let mut entry = Entry::assistant(user, said.text.trim(), provider.selection(), said.usage);
    if let Body::Assistant { thinking, interrupted, .. } = &mut entry.body {
        *thinking = said.thinking.trim().to_string();
        *interrupted = cut_short;
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_too_long_says_how_much_fits() {
        let anthropic = "400 Bad Request: prompt is too long: 1018035 tokens > 1000000 maximum";
        assert!((overflow(anthropic).unwrap() - 1_000_000.0 / 1_018_035.0).abs() < 1e-9);
        let openai = "This model's maximum context length is 128000 tokens. However, your messages resulted in 160000 tokens.";
        assert!((overflow(openai).unwrap() - 0.8).abs() < 1e-9);
        assert_eq!(overflow("429 Too Many Requests"), None);
    }
}
