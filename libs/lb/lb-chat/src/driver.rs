//! The turn loop. One host per thread on a device, on the caller's thread. A
//! message opens a turn: completions with tool calls until the model stops
//! calling tools, each finished piece settled into the thread as it lands.
//! Stop cancels the stream and settles what was streamed. The thread is
//! synchronous; only the streaming completion runs on the runtime, so the
//! store and the tools may block freely.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::thread::{Body, Detail, Item, Line, Outcome};
use lb_thread::{Access, Answer, Approval, Command, Event, HOLD, Lease, Wanted, Writing};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::codemode;
use crate::context::{self, truncate};
use crate::provider::Provider;
use crate::store::{LbStore, Store};
use crate::tools::{ToolFuture, ToolOutcome, Tools, normalize, shown};
use crate::wire::apple::Asked;
use crate::wire::{self, Call, Completion, Piece, Request};
use crate::{fetch, search};

pub const HARNESS: &str = "lockbook";
/// Bytes of a tool result written to the thread.
pub const TOOL_RESULT_CAP: usize = 16 * 1024;

/// What a call is answered with once it has answered the same twice.
const REPEATED: &str = "you have made this call twice already and it answered the same; \
    do something else or answer the user";

/// Tools replaced by `run_script` when TypeScript Code Mode is enabled.
const CODE_MODE_REPLACED_TOOLS: &[&str] = &["list", "read", "search", "create", "edit"];

/// Appended to the system prompt when TypeScript Code Mode is enabled.
const CODE_MODE_PROMPT: &str = "\n\nTypeScript Code Mode is enabled: instead of individual list, \
    read, search, create, and edit tools, call `run_script` with an async TypeScript body using \
    the `lb` vault SDK (`lb.list`, `lb.read`, `lb.search`, `lb.create`, `lb.edit`). Combine \
    multi-step reads, filtering, and edits into a single script, use `await Promise.all(...)` \
    for parallel reads, and `return` the final value. Call `request_access` directly if a script \
    reports permission denied; `move` and `delete` remain direct tools.";

type Commands = UnboundedReceiver<Command>;
type Ended = (Outcome, Option<String>);

/// Runtime options for [`host_with_options`].
#[derive(Clone, Debug, Default)]
pub struct HostOptions {
    /// When `true`, replaces individual vault tools (`list`, `read`, `search`,
    /// `create`, `edit`) with the sandboxed `run_script` TypeScript tool runner.
    /// Read on each completion round so toggling takes effect on the next turn
    /// without restarting an idle host.
    pub code_mode: Arc<AtomicBool>,
}

impl HostOptions {
    pub fn with_code_mode(code_mode: Arc<AtomicBool>) -> Self {
        Self { code_mode }
    }
}

pub fn host(
    lb: &Lb, thread: Uuid, device: &str, tools: Box<dyn Tools + '_>, commands: Commands,
    on_event: impl FnMut(Event),
) -> Result<(), String> {
    host_with_options(lb, thread, device, tools, commands, HostOptions::default(), on_event)
}

pub fn host_with_options(
    lb: &Lb, thread: Uuid, device: &str, tools: Box<dyn Tools + '_>, commands: Commands,
    options: HostOptions, mut on_event: impl FnMut(Event),
) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let core = lb.async_lb();
    let lost = rt.block_on(lb_thread::recover(core, thread, device));
    for line in lost.map_err(|e| e.to_string())? {
        on_event(Event::Line(line));
    }
    let _lease = rt
        .block_on(Lease::take(core, thread))
        .map_err(|e| e.to_string())?;
    let folder = lb
        .get_file_by_id(thread)
        .and_then(|file| lb.get_path_by_id(file.parent))
        .map_err(|e| e.to_string())?;
    let config = Config {
        user: lb
            .get_account()
            .map_err(|e| e.to_string())?
            .username
            .clone(),
        device: device.to_string(),
        working_dir: normalize(&format!("{folder}/")),
        provider: Box::new(|model, effort| Provider::resolve(lb, model, effort)),
        hold: HOLD,
        code_mode: options.code_mode,
    };
    let store = LbStore::new(lb.clone(), thread, &rt);
    let mut worker = Worker::new(&rt, Box::new(store), tools, config, &mut on_event);
    let hosted = worker.run(commands);
    if worker.wrote {
        let _ = rt.block_on(lb_thread::push(core, thread));
    }
    hosted
}

type Resolve<'a> = dyn Fn(Option<&str>, Option<&str>) -> Result<Provider, String> + 'a;

pub struct Config<'a> {
    pub user: String,
    pub device: String,
    pub working_dir: String,
    pub provider: Box<Resolve<'a>>,
    pub hold: Duration,
    pub code_mode: Arc<AtomicBool>,
}

struct Worker<'a> {
    store: Box<dyn Store + 'a>,
    tools: Box<dyn Tools + 'a>,
    config: Config<'a>,
    on_event: &'a mut dyn FnMut(Event),
    client: reqwest::Client,
    rt: &'a Runtime,
    web: Option<usize>,
    made: Made,
    /// The share of the estimated budget used, lowered when a provider
    /// refuses a prompt as too long for its window.
    squeeze: f64,
    queue: VecDeque<Queued>,
    rewind: Option<Uuid>,
    live: bool,
    cut: Option<Outcome>,
    settling: bool,
    closing: bool,
    wrote: bool,
}

struct Queued {
    turn: Uuid,
    prompt: String,
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Default)]
struct Heard {
    thinking: String,
    text: String,
    thought: usize,
}

/// The calls made in a run and what each answered: one made again to the
/// same answer is refused, and made once more it ends the run.
#[derive(Default)]
pub(crate) struct Made(Vec<MadeCall>);

struct MadeCall {
    name: String,
    args: Value,
    answer: Option<(String, bool)>,
    repeats: usize,
}

impl Made {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// How many times `call` has already repeated with the same answer (0, 1, or 2).
    pub(crate) fn repeats(&self, call: &Call) -> usize {
        self.0
            .iter()
            .find(|m| m.name == call.name && m.args == call.args)
            .map_or(0, |m| m.repeats)
    }

    pub(crate) fn begin(&mut self, call: &Call) -> Result<usize, ToolOutcome> {
        let same = |m: &MadeCall| m.name == call.name && m.args == call.args;
        let at = self.0.iter().position(same).unwrap_or_else(|| {
            let (name, args) = (call.name.clone(), call.args.clone());
            self.0
                .push(MadeCall { name, args, answer: None, repeats: 0 });
            self.0.len() - 1
        });
        match self.0[at].repeats {
            0 => Ok(at),
            1 => {
                self.0[at].repeats = 2;
                Err(ToolOutcome::err(REPEATED))
            }
            _ => Err(ToolOutcome::Abort { text: format!("{} kept repeating", call.name) }),
        }
    }

    pub(crate) fn end(&mut self, at: usize, outcome: &ToolOutcome) {
        if let ToolOutcome::Done { text, ok } = outcome {
            let answer = Some((text.clone(), *ok));
            if self.0[at].answer == answer {
                self.0[at].repeats = 1;
            } else {
                // A new answer is progress: earlier repeats no longer count.
                self.0.iter_mut().for_each(|m| m.repeats = 0);
                self.0[at].answer = answer;
            }
        }
    }
}

impl<'a> Worker<'a> {
    fn new(
        rt: &'a Runtime, store: Box<dyn Store + 'a>, tools: Box<dyn Tools + 'a>,
        config: Config<'a>, on_event: &'a mut dyn FnMut(Event),
    ) -> Self {
        let client = rt.block_on(async { fetch::build_client() });
        Self {
            store,
            tools,
            config,
            on_event,
            client,
            rt,
            web: None,
            made: Made::default(),
            squeeze: 1.0,
            queue: VecDeque::new(),
            rewind: None,
            live: false,
            cut: None,
            settling: false,
            closing: false,
            wrote: false,
        }
    }

    fn run(&mut self, mut commands: Commands) -> Result<(), String> {
        loop {
            match self.queue.pop_front() {
                Some(next) => self.turn(next, &mut commands)?,
                None if self.closing || self.settling => return Ok(()),
                None => match commands.blocking_recv() {
                    Some(command) => self.heed(command)?,
                    None => self.closing = true,
                },
            }
        }
    }

    fn heed(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Send { .. } if self.closing => {}
            Command::Send { prompt, model, effort, .. } => self.send(prompt, model, effort)?,
            Command::Stop => self.stop()?,
            Command::SendNow if self.live && !self.queue.is_empty() => {
                self.cut.get_or_insert(Outcome::Steered);
            }
            Command::Unsend(turn) => {
                if let Some(at) = self.queue.iter().position(|queued| queued.turn == turn) {
                    self.queue.remove(at);
                    self.write(Body::End { turn, outcome: Outcome::Stopped, detail: None })?;
                }
            }
            Command::Rewind(turn) => self.rewind = Some(turn),
            Command::Grant { path, write } => {
                self.write(Body::Grant { path, write })?;
                self.tools.prepare(&self.config.working_dir);
            }
            Command::Settle => self.settling = true,
            Command::Close => self.close()?,
            Command::SendNow | Command::StopTask(_) | Command::Approve { .. } => {}
        }
        Ok(())
    }

    fn send(
        &mut self, prompt: String, model: Option<String>, effort: Option<String>,
    ) -> Result<(), String> {
        let thread = self.store.load()?;
        match thread.latest_session() {
            Some(session) if session.harness != HARNESS => {
                return Err("This thread is run by another agent.".into());
            }
            Some(_) => {}
            None => {
                let (harness, cwd) = (HARNESS.to_string(), self.config.working_dir.clone());
                self.write(Body::Session { harness, native: String::new(), cwd })?;
            }
        }
        if let Some(turn) = self
            .rewind
            .take()
            .filter(|turn| thread.turn(*turn).is_some())
        {
            self.stop()?;
            self.write(Body::Rewind { turn })?;
        }
        let turn = Uuid::new_v4();
        self.write(Body::Start {
            turn,
            prompt: prompt.clone(),
            checkout: None,
            model: model.clone(),
            effort: effort.clone(),
            permission: None,
            from: None,
        })?;
        self.queue.push_back(Queued { turn, prompt, model, effort });
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.live {
            self.cut = Some(Outcome::Stopped);
        }
        for queued in std::mem::take(&mut self.queue) {
            let turn = queued.turn;
            self.write(Body::End { turn, outcome: Outcome::Stopped, detail: None })?;
        }
        Ok(())
    }

    fn close(&mut self) -> Result<(), String> {
        self.closing = true;
        self.stop()
    }

    fn write(&mut self, body: Body) -> Result<(), String> {
        let line = Line {
            id: Uuid::new_v4(),
            ts: chrono::Utc::now().timestamp_millis(),
            by: self.config.user.clone(),
            device: self.config.device.clone(),
            body,
        };
        self.store.append(&line)?;
        self.wrote = true;
        (self.on_event)(Event::Line(line));
        Ok(())
    }

    fn item(&mut self, turn: Uuid, item: Item) -> Result<(), String> {
        self.write(Body::Item { turn, agent: None, item })
    }

    fn writing(&mut self, turn: Uuid, thinking: bool, text: &str, done: bool) {
        let writing = Writing { turn, thinking, text: text.to_string(), done };
        (self.on_event)(Event::Writing(writing));
    }

    fn turn(&mut self, next: Queued, commands: &mut Commands) -> Result<(), String> {
        self.write(Body::Delivered { turn: next.turn })?;
        self.made.clear();
        self.live = true;
        let ended = self.rounds(&next, commands);
        (self.live, self.cut) = (false, None);
        let (outcome, detail) = match &ended {
            Ok(ended) => ended.clone(),
            Err(err) => failed(err),
        };
        let wrote = self.write(Body::End { turn: next.turn, outcome, detail });
        ended.and(wrote)
    }

    fn rounds(&mut self, next: &Queued, commands: &mut Commands) -> Result<Ended, String> {
        let turn = next.turn;
        let provider = match (self.config.provider)(next.model.as_deref(), next.effort.as_deref()) {
            Ok(provider) => provider,
            Err(err) => return Ok(failed(err)),
        };
        self.web = provider
            .fetches()
            .then(|| (provider.window() as usize).min(TOOL_RESULT_CAP));
        self.tools.prepare(&self.config.working_dir);
        let attached = self.attached(&next.prompt);
        if let Some(ended) = self.run_tools(turn, attached, commands)? {
            return Ok(ended);
        }
        let mut squeezed = false;
        loop {
            let request = self.prepare(&provider)?;
            let (mut heard, round) = self.complete(turn, &provider, &request, commands)?;
            // Too long for the window by the provider's own count: the
            // round goes again, cut to fit.
            if let (Err((_, Some(err))), false) = (&round, squeezed) {
                if let Some(fits) = overflow(err) {
                    self.squeeze *= fits * 0.9;
                    squeezed = true;
                    continue;
                }
            }
            self.think(turn, &mut heard)?;
            let completion = match round {
                Ok(completion) => completion,
                Err(ended) => {
                    self.say(turn, &heard, &provider)?;
                    return Ok(ended);
                }
            };
            squeezed = false;
            // What the provider ran itself came before what it said.
            for served in completion.served {
                let call = Uuid::new_v4().to_string();
                let result = if served.result.is_empty() { "done" } else { &served.result };
                let item = Item::Call {
                    call: call.clone(),
                    title: title(&served.name, &served.args),
                    name: served.name,
                    args: served.args,
                    served: true,
                    echo: json!(served.echo),
                };
                self.item(turn, item)?;
                self.item(turn, Item::Result { call, ok: true, detail: kept(result) })?;
            }
            self.say(turn, &heard, &provider)?;
            // Its last call may be cut off mid-argument, so none run.
            if let Some(why) = completion.cut {
                return Ok(failed(why));
            }
            if completion.calls.is_empty() {
                return Ok((Outcome::Done, None));
            }
            if let Some(ended) = self.run_tools(turn, completion.calls, commands)? {
                return Ok(ended);
            }
        }
    }

    /// What `prompt` embeds that a model is shown, as a call to read each:
    /// the model keeps what it was shown then.
    fn attached(&self, prompt: &str) -> Vec<Call> {
        let shown = lb_thread::embeds(prompt)
            .into_iter()
            .filter(|link| !link.contains("://") && shown(link));
        shown
            .map(|link| {
                let link = urlencoding::decode(link).unwrap_or(link.into());
                let from = if link.starts_with('/') { "" } else { &self.config.working_dir };
                Call {
                    id: Uuid::new_v4().to_string(),
                    name: "read".into(),
                    args: json!({ "path": normalize(&format!("{from}{link}")) }),
                    echo: None,
                }
            })
            .collect()
    }

    fn drain_commands(&mut self, commands: &mut Commands) -> Result<(), String> {
        loop {
            match commands.try_recv() {
                Ok(command) => self.heed(command)?,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    self.close()?;
                    return Ok(());
                }
            }
        }
    }

    /// Writes the calls, then executes contiguous batches of concurrent-safe
    /// calls in parallel while running mutating or approval-gated calls
    /// sequentially at their exact barrier point. Preserves exact call order in
    /// emitted events and results, and cancels in-flight batches on stop.
    fn run_tools(
        &mut self, turn: Uuid, calls: Vec<Call>, commands: &mut Commands,
    ) -> Result<Option<Ended>, String> {
        for call in &calls {
            let item = Item::Call {
                call: call.id.clone(),
                name: call.name.clone(),
                title: title(&call.name, &call.args),
                args: call.args.clone(),
                served: false,
                echo: json!(call.echo),
            };
            self.item(turn, item)?;
        }

        enum Prepared {
            Ready(ToolOutcome),
            Async(ToolFuture),
        }

        struct BatchItem {
            call_id: String,
            made_at: Option<usize>,
            work: Prepared,
        }

        let mut idx = 0;
        while idx < calls.len() {
            let mut batch: Vec<BatchItem> = Vec::new();
            let mut seen_in_batch: Vec<(&str, &Value)> = Vec::new();
            let mut cached_entries: Option<Vec<context::Entry>> = None;

            while idx < calls.len() {
                let call = &calls[idx];
                // Identical calls in the same turn serialize so repeat detection
                // sees the first call's outcome before the second runs.
                if seen_in_batch
                    .iter()
                    .any(|(name, args)| *name == call.name.as_str() && *args == &call.args)
                {
                    break;
                }

                let is_web_fetch = self.web.is_some() && call.name == fetch::NAME;
                let is_web_search = self.web.is_some() && call.name == search::NAME;
                let is_run_script = call.name == codemode::TOOL_NAME;
                let is_custom_concurrent = !is_web_fetch
                    && !is_web_search
                    && !is_run_script
                    && self.tools.is_concurrent_safe(call)
                    && self.tools.wants(call).is_none();

                if !is_web_fetch && !is_web_search && !is_custom_concurrent {
                    break;
                }

                // Any call already flagged as a repeat acts as a barrier so
                // earlier calls in the batch settle `self.made` (which may
                // record progress and clear repeat counters) before evaluating
                // this call.
                let repeats = self.made.repeats(call);
                if repeats >= 1 {
                    break;
                }

                let prepared = if is_web_fetch {
                    let most = self.web.unwrap();
                    let url = call.args["url"].as_str().unwrap_or_default().trim().to_string();
                    if cached_entries.is_none() {
                        cached_entries = Some(context::entries(&self.store.load()?));
                    }
                    let allowed = fetch::allowed(&url, cached_entries.as_deref().unwrap());
                    let at = self.made.begin(call).expect("repeats == 0");
                    let work = if !allowed {
                        Prepared::Ready(ToolOutcome::err(
                            "that address isn't one the user gave or a note or page shows; ask the user for it",
                        ))
                    } else {
                        let client = self.client.clone();
                        Prepared::Async(Box::pin(async move {
                            fetch::fetch(&client, &url, most).await
                        }))
                    };
                    BatchItem { call_id: call.id.clone(), made_at: Some(at), work }
                } else if is_web_search {
                    let query = call.args["query"].as_str().unwrap_or_default().to_string();
                    let at = self.made.begin(call).expect("repeats == 0");
                    let client = self.client.clone();
                    let work = Prepared::Async(Box::pin(async move {
                        search::search(&client, &query).await
                    }));
                    BatchItem { call_id: call.id.clone(), made_at: Some(at), work }
                } else {
                    let Some(fut) = self.tools.call_async(call) else {
                        // Marked concurrent-safe without an async path; fall back
                        // to sequential execution at this point.
                        break;
                    };
                    let at = self.made.begin(call).expect("repeats == 0");
                    BatchItem {
                        call_id: call.id.clone(),
                        made_at: Some(at),
                        work: Prepared::Async(fut),
                    }
                };

                seen_in_batch.push((call.name.as_str(), &call.args));
                batch.push(prepared);
                idx += 1;
            }

            if batch.is_empty() {
                let call = &calls[idx];
                idx += 1;
                let Some(outcome) = self.run_call(call, commands)? else {
                    if let Some(outcome) = self.cut {
                        return Ok(Some((outcome, None)));
                    }
                    continue;
                };
                let (text, ok) = match outcome {
                    ToolOutcome::Done { text, ok } => (text, ok),
                    ToolOutcome::Abort { text } => {
                        return Ok(Some(failed(format!("stopped: {text}"))));
                    }
                };
                self.item(turn, Item::Result { call: call.id.clone(), ok, detail: kept(&text) })?;
                self.drain_commands(commands)?;
                if let Some(outcome) = self.cut {
                    return Ok(Some((outcome, None)));
                }
                continue;
            }

            let mut outcomes: Vec<Option<ToolOutcome>> = vec![None; batch.len()];
            let mut set = tokio::task::JoinSet::new();
            {
                let _guard = self.rt.enter();
                for (slot, item) in batch.iter_mut().enumerate() {
                    match std::mem::replace(&mut item.work, Prepared::Ready(ToolOutcome::err(""))) {
                        Prepared::Ready(outcome) => outcomes[slot] = Some(outcome),
                        Prepared::Async(fut) => {
                            set.spawn(async move { (slot, fut.await) });
                        }
                    }
                }
            }

            let rt = self.rt;
            while !set.is_empty() {
                enum Step {
                    Joined(Result<(usize, ToolOutcome), tokio::task::JoinError>),
                    Command(Option<Command>),
                }
                let step = rt.block_on(async {
                    tokio::select! {
                        biased;
                        Some(joined) = set.join_next() => Step::Joined(joined),
                        command = commands.recv() => Step::Command(command),
                    }
                });
                match step {
                    Step::Joined(Ok((slot, outcome))) => outcomes[slot] = Some(outcome),
                    Step::Joined(Err(err)) => {
                        set.abort_all();
                        return Err(format!("tool task failed: {err}"));
                    }
                    Step::Command(Some(command)) => self.heed(command)?,
                    Step::Command(None) => self.close()?,
                }
                if let Some(outcome) = self.cut {
                    set.abort_all();
                    return Ok(Some((outcome, None)));
                }
            }

            for (item, outcome) in batch.into_iter().zip(outcomes) {
                let outcome = outcome.expect("every batch item resolved");
                if let Some(at) = item.made_at {
                    self.made.end(at, &outcome);
                }
                let (text, ok) = match outcome {
                    ToolOutcome::Done { text, ok } => (text, ok),
                    ToolOutcome::Abort { text } => {
                        return Ok(Some(failed(format!("stopped: {text}"))));
                    }
                };
                self.item(turn, Item::Result { call: item.call_id, ok, detail: kept(&text) })?;
            }

            // Told to stop, or nothing holds the host any more.
            self.drain_commands(commands)?;
            if let Some(outcome) = self.cut {
                return Ok(Some((outcome, None)));
            }
        }
        Ok(None)
    }

    fn code_mode(&self) -> bool {
        self.config.code_mode.load(Ordering::Relaxed)
    }

    fn run_call(
        &mut self, call: &Call, commands: &mut Commands,
    ) -> Result<Option<ToolOutcome>, String> {
        let at = match self.made.begin(call) {
            Ok(at) => at,
            Err(refused) => return Ok(Some(refused)),
        };
        let outcome = if call.name == codemode::TOOL_NAME {
            match self.run_script(call, commands)? {
                Some(outcome) => outcome,
                None => return Ok(None),
            }
        } else {
            match (self.web, self.tools.wants(call)) {
                (Some(most), _) if call.name == fetch::NAME => self.fetch(call, most)?,
                (Some(_), _) if call.name == search::NAME => {
                    let query = call.args["query"].as_str().unwrap_or_default();
                    self.rt.block_on(search::search(&self.client, query))
                }
                (_, Some(wanted)) => self.allowed(call, &wanted, commands)?,
                (_, None) => self.tools.call(call),
            }
        };
        self.made.end(at, &outcome);
        Ok(Some(outcome))
    }

    /// Executes a `run_script` TypeScript sandbox call as a sequential barrier,
    /// racing against `commands.recv()` so Stop / Close / SendNow cancels an
    /// in-flight script immediately.
    fn run_script(
        &mut self, call: &Call, commands: &mut Commands,
    ) -> Result<Option<ToolOutcome>, String> {
        let Some(code) = call.args.get("code").and_then(Value::as_str) else {
            return Ok(Some(ToolOutcome::err("run_script requires a `code` string argument")));
        };
        let sandbox = codemode::Sandbox::default();
        let tools = self.tools.as_mut();
        let rt = self.rt;
        let mut has_queued = !self.queue.is_empty();
        let mut pending_commands: Vec<Command> = Vec::new();
        let mut disconnected = false;

        let result = rt.block_on(async {
            let mut script = std::pin::pin!(sandbox.run_async(tools, code));
            loop {
                tokio::select! {
                    biased;
                    res = &mut script => break Some(res),
                    cmd = commands.recv() => match cmd {
                        Some(cmd @ (Command::Stop | Command::Close)) => {
                            pending_commands.push(cmd);
                            break None;
                        }
                        Some(Command::SendNow) if has_queued => {
                            pending_commands.push(Command::SendNow);
                            break None;
                        }
                        Some(other) => {
                            if matches!(other, Command::Send { .. }) {
                                has_queued = true;
                            }
                            pending_commands.push(other);
                        }
                        None => {
                            disconnected = true;
                            break None;
                        }
                    }
                }
            }
        });

        for cmd in pending_commands {
            self.heed(cmd)?;
        }
        if disconnected {
            self.close()?;
        }

        let Some(result) = result else {
            return Ok(None);
        };

        let outcome = match result {
            Ok(report) => {
                let mut payload = json!({
                    "value": report.value,
                    "logs": report.logs,
                    "stats": report.stats,
                });
                if !report.needs_access.is_empty() {
                    let hints: Vec<String> = report
                        .needs_access
                        .iter()
                        .map(Wanted::unanswered)
                        .collect();
                    payload["needs_access"] = json!(hints);
                }
                ToolOutcome::ok(payload.to_string())
            }
            Err(codemode::ScriptError::Aborted(text)) => ToolOutcome::Abort { text },
            Err(err) => ToolOutcome::err(err.to_string()),
        };
        Ok(Some(outcome))
    }

    fn fetch(&mut self, call: &Call, most: usize) -> Result<ToolOutcome, String> {
        let url = call.args["url"].as_str().unwrap_or_default().trim();
        if !fetch::allowed(url, &context::entries(&self.store.load()?)) {
            return Ok(ToolOutcome::err(
                "that address isn't one the user gave or a note or page shows; ask the user for it",
            ));
        }
        Ok(self.rt.block_on(fetch::fetch(&self.client, url, most)))
    }

    fn allowed(
        &mut self, call: &Call, wanted: &Wanted, commands: &mut Commands,
    ) -> Result<ToolOutcome, String> {
        let answer = match self.ask(&call.id, wanted, commands)? {
            Some(answer) => answer,
            None if self.cut.is_some() => {
                return Ok(ToolOutcome::err("the turn ended before the user answered"));
            }
            None => return Ok(ToolOutcome::err(wanted.unanswered())),
        };
        if !answer.allows() {
            return Ok(ToolOutcome::err(wanted.refused()));
        }
        for Access { path, write } in wanted.granted(answer).to_vec() {
            self.write(Body::Grant { path, write })?;
        }
        self.tools.prepare(&self.config.working_dir);
        Ok(self.tools.call(call))
    }

    fn ask(
        &mut self, id: &str, wanted: &Wanted, commands: &mut Commands,
    ) -> Result<Option<Answer>, String> {
        let approval = Approval {
            id: id.to_string(),
            call: id.to_string(),
            asks: wanted.asks.clone(),
            command: None,
            reason: None,
            wider: wanted.wider(),
        };
        (self.on_event)(Event::Approvals(vec![approval]));
        let until = tokio::time::Instant::now() + self.config.hold;
        let answer = loop {
            if self.cut.is_some() {
                break None;
            }
            let heard = self
                .rt
                .block_on(async { tokio::time::timeout_at(until, commands.recv()).await });
            match heard {
                Err(_) => break None,
                Ok(Some(Command::Approve { approval, answer })) if approval == id => {
                    break Some(answer);
                }
                Ok(Some(command)) => self.heed(command)?,
                Ok(None) => self.close()?,
            }
        };
        (self.on_event)(Event::Approvals(Vec::new()));
        Ok(answer)
    }

    /// The request for the next completion.
    fn prepare(&mut self, provider: &Provider) -> Result<Request, String> {
        let entries = context::entries(&self.store.load()?);
        let dir = &self.config.working_dir;
        self.tools.prepare(dir);
        let instructions = self.tools.instructions(dir);
        let thread = self.tools.thread();
        let mut system = context::system_prompt(dir, thread.as_deref(), &instructions);
        let mut tools = self.tools.schemas();
        if self.code_mode() {
            tools.retain(|s| !CODE_MODE_REPLACED_TOOLS.contains(&s.name.as_str()));
            tools.push(codemode::tool_schema());
            system.push_str(CODE_MODE_PROMPT);
        }
        if self.web.is_some() {
            tools.push(fetch::schema());
            // OpenAI Responses provides its own server-side `web_search` tool
            // (added in `wire/openai.rs`), so avoid advertising Lockbook's
            // client-side DuckDuckGo `web_search` function alongside it.
            if !wire::openai::is(provider) {
                tools.push(search::schema());
            }
        }
        // The conversation gets three quarters of the window, at four bytes
        // a token, less the prompt and the schemas; the rest is the reply's.
        let fixed = tools.iter().fold(system.len(), |sum, tool| {
            sum + tool.name.len() + tool.description.len() + tool.parameters.to_string().len()
        });
        let room = (provider.window() as usize * 3).saturating_sub(fixed);
        let budget = (room as f64 * self.squeeze) as usize;
        let eyes = &mut self.tools;
        let mut see = |path: &str| eyes.media(path).filter(|_| provider.sees());
        let turns = context::turns(&entries, &self.config.user, budget, &mut see);
        Ok(Request { system, turns, tools, effort: provider.effort.clone() })
    }

    fn complete(
        &mut self, turn: Uuid, provider: &Provider, request: &Request, commands: &mut Commands,
    ) -> Result<(Heard, Result<Completion, Ended>), String> {
        enum Got {
            Piece(Piece),
            Done(Result<Completion, String>),
            Asked(Asked),
            Command(Option<Command>),
        }
        let (rt, client) = (self.rt, self.client.clone());
        let (said, mut pieces) = unbounded_channel();
        let (asking, mut asked) = unbounded_channel();
        let mut completion =
            std::pin::pin!(wire::complete(&client, provider, request, &said, &asking));
        let mut heard = Heard::default();
        loop {
            let got = rt.block_on(async {
                tokio::select! {
                    biased;
                    Some(piece) = pieces.recv() => Got::Piece(piece),
                    Some(asked) = asked.recv() => Got::Asked(asked),
                    done = &mut completion => Got::Done(done),
                    command = commands.recv() => Got::Command(command),
                }
            });
            match got {
                Got::Piece(piece) => self.hear(turn, &mut heard, piece)?,
                Got::Done(done) => {
                    while let Ok(piece) = pieces.try_recv() {
                        self.hear(turn, &mut heard, piece)?;
                    }
                    return Ok((heard, done.map_err(failed)));
                }
                Got::Asked(Asked { call, answer }) => {
                    self.think(turn, &mut heard)?;
                    self.say(turn, &heard, provider)?;
                    heard.text.clear();
                    let item = Item::Call {
                        call: call.id.clone(),
                        name: call.name.clone(),
                        title: title(&call.name, &call.args),
                        args: call.args.clone(),
                        served: false,
                        echo: Value::Null,
                    };
                    self.item(turn, item)?;
                    let Some(outcome) = self.run_call(&call, commands)? else {
                        let outcome = self.cut.unwrap_or(Outcome::Stopped);
                        return Ok((heard, Err((outcome, None))));
                    };
                    let (text, ok) = match outcome {
                        ToolOutcome::Done { text, ok } => (text, ok),
                        ToolOutcome::Abort { text } => {
                            return Ok((heard, Err(failed(format!("stopped: {text}")))));
                        }
                    };
                    self.item(turn, Item::Result { call: call.id, ok, detail: kept(&text) })?;
                    let _ = answer.send((text, ok));
                }
                Got::Command(Some(command)) => self.heed(command)?,
                Got::Command(None) => self.close()?,
            }
            if let Some(outcome) = self.cut {
                return Ok((heard, Err((outcome, None))));
            }
        }
    }

    fn hear(&mut self, turn: Uuid, heard: &mut Heard, piece: Piece) -> Result<(), String> {
        match piece {
            Piece::Thinking(more) => {
                heard.thinking.push_str(&more);
                self.writing(turn, true, &heard.thinking[heard.thought..], false);
            }
            Piece::Text(more) => {
                self.think(turn, heard)?;
                heard.text.push_str(&more);
                self.writing(turn, false, &heard.text, false);
            }
        }
        Ok(())
    }

    fn think(&mut self, turn: Uuid, heard: &mut Heard) -> Result<(), String> {
        let thought = heard.thinking[heard.thought..].trim().to_string();
        heard.thought = heard.thinking.len();
        if thought.is_empty() {
            return Ok(());
        }
        self.writing(turn, true, &thought, true);
        self.item(turn, Item::Thought { text: thought })
    }

    /// Settles what was said, whole or cut short.
    fn say(&mut self, turn: Uuid, heard: &Heard, provider: &Provider) -> Result<(), String> {
        let text = heard.text.trim().to_string();
        if text.is_empty() {
            return Ok(());
        }
        self.writing(turn, false, &text, true);
        self.item(turn, Item::Said { text, model: provider.model.clone() })
    }
}

fn failed(why: impl Into<String>) -> Ended {
    (Outcome::Failed, Some(why.into()))
}

fn kept(result: &str) -> Detail {
    let clipped = result.len() > TOOL_RESULT_CAP;
    Detail::Text { text: truncate(result, TOOL_RESULT_CAP), clipped }
}

fn title(name: &str, args: &Value) -> String {
    let arg = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    let about = ["query", "path", "url", "code"].map(arg);
    let about = about.iter().find(|about| !about.is_empty());
    let about = about
        .and_then(|about| about.lines().next())
        .unwrap_or_default();
    match name {
        "move" => format!("{about} → {}", arg("to")),
        _ => about.to_string(),
    }
}

/// The share of a prompt that would have fit, from Anthropic's refusal of
/// it as too long: "prompt is too long: N tokens > M maximum".
fn overflow(err: &str) -> Option<f64> {
    let said = &err[err.find("prompt is too long")?..];
    let mut numbers = said
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse::<f64>().ok());
    let (sent, most) = (numbers.next()?, numbers.next()?);
    (sent > most && most > 0.0).then(|| most / sent)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use lb_rs::model::thread::Buffer;
    use tokio::sync::mpsc::UnboundedSender;

    use super::*;
    use crate::mock::{self, sse, sse_call, sse_calls, sse_text};
    use crate::wire::ToolSchema;
    use crate::wire::anthropic::OUT_OF_ROOM;

    #[test]
    fn a_prompt_too_long_says_how_much_fits() {
        let refused = "400 Bad Request: prompt is too long: 1018035 tokens > 1000000 maximum";
        assert!((overflow(refused).unwrap() - 1_000_000.0 / 1_018_035.0).abs() < 1e-9);
        assert_eq!(overflow("429 Too Many Requests"), None);
    }

    #[derive(Clone, Default)]
    struct MemStore(Arc<Mutex<Buffer>>);

    impl MemStore {
        fn buffer(&self) -> Buffer {
            self.0.lock().unwrap().clone()
        }
    }

    impl Store for MemStore {
        fn load(&self) -> Result<Buffer, String> {
            Ok(self.buffer())
        }

        fn append(&self, line: &Line) -> Result<(), String> {
            self.0.lock().unwrap().push(line.clone());
            Ok(())
        }
    }

    struct Hosted {
        commands: UnboundedSender<Command>,
        events: Receiver<Event>,
        store: MemStore,
        host: JoinHandle<Result<(), String>>,
    }

    fn hosted(tools: impl Tools + Send + 'static, provider: Provider) -> Hosted {
        hosted_on(MemStore::default(), tools, provider)
    }

    fn hosted_on(
        store: MemStore, tools: impl Tools + Send + 'static, provider: Provider,
    ) -> Hosted {
        hosted_with_code_mode(store, tools, provider, Arc::new(AtomicBool::new(false)))
    }

    fn hosted_with_code_mode(
        store: MemStore, tools: impl Tools + Send + 'static, provider: Provider,
        code_mode: Arc<AtomicBool>,
    ) -> Hosted {
        let (commands, asked) = unbounded_channel();
        let (said, events) = channel();
        let kept = store.clone();
        let host = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let config = Config {
                user: "u".into(),
                device: "d".into(),
                working_dir: "/".into(),
                provider: Box::new(move |_, _| Ok(provider.clone())),
                hold: Duration::from_millis(300),
                code_mode,
            };
            let mut on_event = |event| {
                let _ = said.send(event);
            };
            let mut worker =
                Worker::new(&rt, Box::new(kept), Box::new(tools), config, &mut on_event);
            worker.run(asked)
        });
        Hosted { commands, events, store, host }
    }

    impl Hosted {
        fn send(&self, prompt: &str) {
            let prompt = prompt.to_string();
            self.tell(Command::Send {
                prompt,
                model: None,
                effort: None,
                service_tier: None,
                permission_mode: None,
            });
        }

        fn tell(&self, command: Command) {
            self.commands.send(command).unwrap();
        }

        fn until(&self, found: impl Fn(&Event) -> bool) -> Event {
            loop {
                let event = self
                    .events
                    .recv_timeout(Duration::from_secs(10))
                    .expect("timed out");
                if found(&event) {
                    return event;
                }
            }
        }

        fn ended(&self) -> Uuid {
            let ended =
                |event: &Event| matches!(event, Event::Line(Line { body: Body::End { .. }, .. }));
            match self.until(ended) {
                Event::Line(Line { body: Body::End { turn, .. }, .. }) => turn,
                _ => unreachable!(),
            }
        }

        fn settle(self) -> (Buffer, Vec<Event>) {
            self.tell(Command::Settle);
            self.host.join().unwrap().unwrap();
            (self.store.buffer(), self.events.try_iter().collect())
        }
    }

    fn run(tools: impl Tools + Send + 'static, replies: Vec<String>) -> (Buffer, Receiver<String>) {
        let (url, bodies) = mock::serve(replies);
        let hosted = hosted(tools, Provider::at(&url, "m"));
        hosted.send("go");
        (hosted.settle().0, bodies)
    }

    fn kinds(thread: &Buffer) -> Vec<&'static str> {
        let kind = |line: &Line| match &line.body {
            Body::Session { .. } => "session",
            Body::Start { .. } => "start",
            Body::Delivered { .. } => "delivered",
            Body::Rewind { .. } => "rewind",
            Body::Item { item: Item::Thought { .. }, .. } => "thought",
            Body::Item { item: Item::Said { .. }, .. } => "said",
            Body::Item { item: Item::Call { .. }, .. } => "call",
            Body::Item { item: Item::Result { .. }, .. } => "result",
            Body::End { outcome: Outcome::Done, .. } => "done",
            Body::End { outcome: Outcome::Failed, .. } => "failed",
            Body::End { outcome: Outcome::Stopped, .. } => "stopped",
            Body::End { outcome: Outcome::Steered, .. } => "steered",
            _ => "other",
        };
        thread.lines().map(kind).collect()
    }

    fn said(thread: &Buffer) -> Vec<&str> {
        let said = |line| match line {
            &Line { body: Body::Item { item: Item::Said { ref text, .. }, .. }, .. } => {
                Some(text.as_str())
            }
            _ => None,
        };
        thread.lines().filter_map(said).collect()
    }

    fn results(thread: &Buffer) -> Vec<(&str, bool)> {
        let result = |line| match line {
            &Line {
                body:
                    Body::Item {
                        item: Item::Result { ok, detail: Detail::Text { ref text, .. }, .. },
                        ..
                    },
                ..
            } => Some((text.as_str(), ok)),
            _ => None,
        };
        thread.lines().filter_map(result).collect()
    }

    fn why(thread: &Buffer) -> &str {
        let why = |line| match line {
            &Line { body: Body::End { ref detail, .. }, .. } => detail.as_deref(),
            _ => None,
        };
        thread.lines().find_map(why).unwrap_or_default()
    }

    fn sent(bodies: &Receiver<String>) -> Vec<Value> {
        bodies
            .try_iter()
            .map(|body| serde_json::from_str(&body).unwrap())
            .collect()
    }

    /// `echo` answers; `wall` aborts.
    struct Mock;

    impl Tools for Mock {
        fn schemas(&self) -> Vec<ToolSchema> {
            ["echo", "wall"]
                .iter()
                .map(|name| ToolSchema {
                    name: name.to_string(),
                    description: name.to_string(),
                    parameters: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
                })
                .collect()
        }

        fn call(&mut self, call: &Call) -> ToolOutcome {
            match call.name.as_str() {
                "echo" => {
                    ToolOutcome::ok(format!("echo:{}", call.args["text"].as_str().unwrap_or("")))
                }
                "wall" => ToolOutcome::Abort { text: "blocked".into() },
                _ => ToolOutcome::err("unknown"),
            }
        }
    }

    /// Reads say how many reads there have been.
    struct Shelf(usize);

    impl Tools for Shelf {
        fn schemas(&self) -> Vec<ToolSchema> {
            Vec::new()
        }

        fn call(&mut self, call: &Call) -> ToolOutcome {
            self.0 += 1;
            ToolOutcome::ok(format!("{} v{}", call.args["path"].as_str().unwrap_or(""), self.0))
        }
    }

    struct Notes;

    impl Tools for Notes {
        fn schemas(&self) -> Vec<ToolSchema> {
            let parameters = json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "absolute path of the note" },
                    "line": { "type": "integer", "description": "optional line to read from" },
                    "all": { "type": "boolean", "description": "read every part" },
                },
                "required": ["path"],
                "additionalProperties": false,
            });
            let description = "Read a note by its path.".to_string();
            vec![ToolSchema { name: "read".into(), description, parameters }]
        }

        fn call(&mut self, call: &Call) -> ToolOutcome {
            match call.args["path"].as_str() {
                Some("/todo.md") => ToolOutcome::ok("- buy zucchini\n- call Travis"),
                _ => ToolOutcome::err("no such note"),
            }
        }
    }

    #[test]
    fn apples_model_on_this_device_answers_and_reads_a_note() {
        use crate::wire::apple;
        let Some(listed) = apple::models()
            .into_iter()
            .find(|m| m.id == apple::ON_DEVICE)
        else {
            return;
        };
        let provider = Provider {
            name: "apple".into(),
            base_url: String::new(),
            api_key: None,
            model: listed.id.clone(),
            effort: None,
            listed: Some(listed),
        };
        let hosted = hosted(Notes, provider);
        hosted.send("What is on my list in /todo.md?");
        let (thread, _) = hosted.settle();
        let kinds = kinds(&thread);
        assert_eq!(kinds.last(), Some(&"done"), "{kinds:?} {:?}", thread.lines().last());
        let said = said(&thread).join(" ").to_lowercase();
        assert!(kinds.contains(&"call") && kinds.contains(&"result"), "{kinds:?} {said}");
        assert!(said.contains("zucchini"), "{said}");
        let model = |line: &Line| match &line.body {
            Body::Item { item: Item::Said { model, .. }, .. } => Some(model.clone()),
            _ => None,
        };
        assert_eq!(thread.lines().find_map(model).as_deref(), Some(apple::ON_DEVICE));
    }

    #[test]
    fn a_turn_settles_the_question_and_the_reply() {
        let hosted = hosted(Shelf(0), Provider::at(&mock::serve_once(&sse_text("hi there")), "m"));
        hosted.send("hello");
        let (thread, events) = hosted.settle();
        assert_eq!(kinds(&thread), ["session", "start", "delivered", "said", "done"]);
        assert_eq!(said(&thread), ["hi there"]);
        let session = thread.session().unwrap();
        assert_eq!((session.harness, session.by, session.cwd), (HARNESS, "u", "/"));
        let turn = thread.turns()[0].id;
        let writing =
            |done| Event::Writing(Writing { turn, thinking: false, text: "hi there".into(), done });
        assert!(events.contains(&writing(false)) && events.contains(&writing(true)));
    }

    #[test]
    fn tool_calls_loop_until_the_model_stops_calling() {
        let replies = vec![sse_call("echo", "{\"text\":\"x\"}"), sse_text("done")];
        let (thread, bodies) = run(Mock, replies);
        assert_eq!(
            kinds(&thread),
            ["session", "start", "delivered", "call", "result", "said", "done"]
        );
        assert_eq!(results(&thread), [("echo:x", true)]);

        let second = &sent(&bodies)[1]["messages"];
        let roles: Vec<_> = second
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        assert_eq!(second[2]["content"][0]["content"][0]["text"], "echo:x");
    }

    /// Calls a reply made together go back together, and the reply after
    /// them is a message of its own, whether or not it said anything.
    #[test]
    fn each_reply_keeps_its_own_calls() {
        let echo = |text: &str| format!("{{\"text\":\"{text}\"}}");
        let together = sse_calls("looking", &[("echo", &echo("a")), ("echo", &echo("b"))]);
        let replies = vec![together, sse_call("echo", &echo("c")), sse_text("done")];
        let (thread, bodies) = run(Mock, replies);
        let turn = ["call", "call", "result", "result", "call", "result", "said", "done"];
        assert_eq!(kinds(&thread)[3..], ["said"].into_iter().chain(turn).collect::<Vec<_>>());

        let third = &sent(&bodies)[2]["messages"];
        let blocks = |at: usize| third[at]["content"].as_array().unwrap().len();
        assert_eq!(third.as_array().unwrap().len(), 5);
        assert_eq!((blocks(1), blocks(2), blocks(3), blocks(4)), (3, 2, 1, 1));
        assert_eq!(third[1]["content"][0]["text"], "looking");
        assert_eq!(third[3]["content"][0]["input"]["text"], "c");
    }

    #[test]
    fn an_abort_fails_the_turn_and_asks_nothing_more() {
        let (thread, bodies) = run(Mock, vec![sse_call("wall", "{}")]);
        assert_eq!(kinds(&thread), ["session", "start", "delivered", "call", "failed"]);
        assert!(why(&thread).contains("blocked"));
        assert_eq!(bodies.try_iter().count(), 1);
    }

    /// A call that answered the same twice is not run a third time; made a
    /// fourth time, it ends the turn.
    #[test]
    fn a_call_repeated_to_the_same_answer_is_refused_and_then_ends_the_turn() {
        let call = || sse_call("echo", "{\"text\":\"x\"}");
        let replies = vec![call(), call(), call(), call(), sse_text("never")];
        let (thread, bodies) = run(Mock, replies);
        let round = ["call", "result"];
        assert_eq!(kinds(&thread)[3..], [&round[..], &round, &round, &["call", "failed"]].concat());
        assert_eq!(results(&thread), [("echo:x", true), ("echo:x", true), (REPEATED, false)]);
        assert!(why(&thread).starts_with("stopped: echo"));
        assert_eq!(bodies.try_iter().count(), 4);
    }

    #[test]
    fn a_call_made_again_that_answers_differently_is_not_a_repeat() {
        let read = || sse_call("read", "{\"path\":\"/a.md\"}");
        let replies = vec![read(), read(), read(), read(), sse_text("done")];
        let (thread, _) = run(Shelf(0), replies);
        assert_eq!(said(&thread), ["done"]);
        assert_eq!(results(&thread)[3], ("/a.md v4", true));
    }

    /// Nothing holds the host any more: an app closing. The call in flight
    /// finishes and the turn ends there, before the next call and before
    /// another request.
    #[test]
    fn a_closed_channel_ends_the_turn() {
        struct Gated {
            gate: Receiver<()>,
            calls: Arc<AtomicUsize>,
        }
        impl Tools for Gated {
            fn schemas(&self) -> Vec<ToolSchema> {
                Mock.schemas()
            }
            fn call(&mut self, _: &Call) -> ToolOutcome {
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = self.gate.recv_timeout(Duration::from_secs(10));
                }
                ToolOutcome::ok("did it")
            }
        }
        let two_calls = sse_calls("", &[("echo", "{}"), ("echo", "{}")]);
        let (url, bodies) = mock::serve(vec![two_calls, sse_text("never asked for")]);
        let (release, gate) = channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let hosted = hosted(Gated { gate, calls: calls.clone() }, Provider::at(&url, "m"));
        hosted.send("go");
        hosted.until(|event| {
            matches!(
                event,
                Event::Line(Line { body: Body::Item { item: Item::Call { .. }, .. }, .. })
            )
        });
        let Hosted { commands, store, host, .. } = hosted;
        drop(commands);
        release.send(()).unwrap();
        host.join().unwrap().unwrap();

        let thread = store.buffer();
        assert_eq!(kinds(&thread)[3..], ["call", "call", "result", "stopped"]);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the second call never ran");
        assert_eq!(bodies.try_iter().count(), 1, "and nothing more was asked of the provider");
    }

    /// A provider resolved with an effort asks Claude to think, keeps what
    /// it thought with the call, and hands it back in front of the call when
    /// the result goes. What it showed of its thinking is a line of its own.
    #[test]
    fn a_thinking_turn_hands_its_thinking_back() {
        let thought = sse(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "SIG" } }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "echo" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"text\":\"x\"}" } }),
            json!({ "type": "message_stop" }),
        ]);
        let (url, bodies) = mock::serve(vec![thought, sse_text("ok")]);
        let provider = Provider { effort: Some("on".into()), ..Provider::at(&url, "m") };
        let hosted = hosted(Mock, provider);
        hosted.send("go");
        let (thread, events) = hosted.settle();

        assert_eq!(kinds(&thread)[3..], ["thought", "call", "result", "said", "done"]);
        let turn = thread.turns()[0].id;
        let thinking = Writing { turn, thinking: true, text: "hm".into(), done: true };
        assert!(events.contains(&Event::Writing(thinking)));
        let sent = sent(&bodies);
        assert_eq!(sent[0]["thinking"]["type"], "enabled");
        assert_eq!(
            sent[1]["messages"][1]["content"][0],
            json!({ "type": "thinking", "thinking": "hm", "signature": "SIG" })
        );
        assert_eq!(sent[1]["messages"][1]["content"][1]["type"], "tool_use");
    }

    /// A reply that runs out of room says so, and its call, cut off
    /// mid-argument, does not run. Unlisted, Claude gets the room thinking needs.
    #[test]
    fn a_reply_out_of_room_says_so() {
        let cut = sse(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t1", "name": "echo" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"text\":\"x" } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "max_tokens" } }),
            json!({ "type": "message_stop" }),
        ]);
        let (thread, bodies) = run(Mock, vec![cut]);
        assert_eq!(kinds(&thread)[3..], ["failed"]);
        assert_eq!(why(&thread), OUT_OF_ROOM);
        assert_eq!(sent(&bodies)[0]["max_tokens"], 64_000);
    }

    /// Replies settle without the whitespace models pad them with; a reply
    /// that was only padding around a tool call settles nothing.
    #[test]
    fn replies_settle_trimmed() {
        let padded_call = sse_calls("  ", &[("echo", "{}")]);
        let (thread, _) = run(Mock, vec![padded_call, sse_text("  42\n")]);
        assert_eq!(kinds(&thread)[3..], ["call", "result", "said", "done"]);
        assert_eq!(said(&thread), ["42"]);
    }

    #[test]
    fn a_provider_error_fails_the_turn() {
        let refused =
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 6\r\nConnection: close\r\n\r\nno key";
        let (thread, _) = run(Shelf(0), vec![refused.to_string()]);
        assert_eq!(kinds(&thread)[3..], ["failed"]);
        assert!(why(&thread).contains("401"));
    }

    /// A picture a message embeds is read once, when the message is taken
    /// up, and that reading is what the model keeps: the next request starts
    /// as this one.
    #[test]
    fn an_embedded_picture_is_read_when_its_message_is_taken_up() {
        let (url, bodies) = mock::serve(vec![sse_text("seen"), sse_text("still")]);
        let hosted = hosted(Shelf(0), Provider::at(&url, "m"));
        hosted.send("look ![](imports/a%20b.png) and ![](https://x.test/c.png)");
        hosted.send("more");
        let (thread, _) = hosted.settle();

        assert_eq!(results(&thread), [("/imports/a b.png v1", true)]);
        let sent = sent(&bodies);
        let first = sent[0]["messages"].as_array().unwrap();
        assert_eq!(first.len(), 3);
        assert_eq!(sent[1]["messages"].as_array().unwrap()[..3], first[..]);
    }

    /// A message sent in an earlier one's place sets that one and all after
    /// it aside: the model is asked as if they had never been.
    #[test]
    fn a_message_sent_again_takes_the_place_of_the_first() {
        let (url, bodies) = mock::serve(vec![sse_text("one"), sse_text("two")]);
        let hosted = hosted(Shelf(0), Provider::at(&url, "m"));
        hosted.send("first");
        let first = hosted.ended();
        hosted.tell(Command::Rewind(first));
        hosted.send("edited");
        let (thread, _) = hosted.settle();

        let prompts: Vec<&str> = thread.turns().iter().map(|turn| turn.prompt).collect();
        assert_eq!(prompts, ["edited"]);
        assert!(kinds(&thread).contains(&"rewind"));
        let again = &sent(&bodies)[1]["messages"];
        assert_eq!(again.as_array().unwrap().len(), 1);
        assert_eq!(again[0]["content"], "edited");
    }

    fn part() -> String {
        let said = json!({ "type": "text_delta", "text": "part" });
        sse(&[json!({ "type": "content_block_delta", "index": 0, "delta": said })])
    }

    fn writing(event: &Event) -> bool {
        matches!(event, Event::Writing(_))
    }

    #[test]
    fn stop_mid_stream_settles_what_was_said() {
        let (url, _bodies, _release) = mock::serve_held(part(), vec![]);
        let hosted = hosted(Shelf(0), Provider::at(&url, "m"));
        hosted.send("hello");
        hosted.until(writing);
        hosted.tell(Command::Stop);
        let (thread, _) = hosted.settle();
        assert_eq!(kinds(&thread)[3..], ["said", "stopped"]);
        assert_eq!(said(&thread), ["part"]);
    }

    /// A message sent while a turn runs waits for it. Sent now, it ends the
    /// turn to take its place; unsent, it never runs.
    #[test]
    fn a_queued_message_waits_or_is_sent_now_or_is_unsent() {
        let started =
            |event: &Event| matches!(event, Event::Line(Line { body: Body::Start { .. }, .. }));
        let (url, bodies, release) = mock::serve_held(part(), vec![sse_text("second")]);
        let hosted = hosted(Shelf(0), Provider::at(&url, "m"));
        hosted.send("first");
        hosted.until(writing);
        hosted.send("dropped");
        let Event::Line(Line { body: Body::Start { turn: dropped, .. }, .. }) =
            hosted.until(started)
        else {
            unreachable!()
        };
        hosted.tell(Command::Unsend(dropped));
        hosted.send("second");
        hosted.until(started);
        hosted.tell(Command::SendNow);
        hosted.ended();
        release.send(()).unwrap();
        let (thread, _) = hosted.settle();

        let turns = thread.turns();
        let ends: Vec<_> = turns
            .iter()
            .map(|turn| {
                (turn.prompt, turn.end.map(|(_, outcome)| outcome), turn.delivered.is_some())
            })
            .collect();
        let expected = [
            ("first", Some(Outcome::Steered), true),
            ("dropped", Some(Outcome::Stopped), false),
            ("second", Some(Outcome::Done), true),
        ];
        assert_eq!(ends, expected);
        assert_eq!(said(&thread), ["part", "second"]);
        let asked = &sent(&bodies)[1]["messages"];
        assert_eq!(asked.as_array().unwrap().len(), 3);
        assert_eq!(asked[2]["content"], "second");
    }

    #[test]
    fn another_agents_thread_is_refused() {
        let store = MemStore::default();
        let (harness, native, cwd) = ("claude_code".to_string(), "s".to_string(), "/".to_string());
        let line = Line {
            id: Uuid::new_v4(),
            ts: 0,
            by: "u".into(),
            device: "d".into(),
            body: Body::Session { harness, native, cwd },
        };
        store.append(&line).unwrap();
        let hosted = hosted_on(store, Shelf(0), Provider::at("http://unused", "m"));
        hosted.send("hello");
        assert!(hosted.host.join().unwrap().is_err());
        assert_eq!(kinds(&hosted.store.buffer()), ["session"]);
    }

    struct Away;

    impl Tools for Away {
        fn schemas(&self) -> Vec<ToolSchema> {
            Vec::new()
        }

        fn call(&mut self, call: &Call) -> ToolOutcome {
            ToolOutcome::ok(format!("read {}", call.args["path"].as_str().unwrap_or("")))
        }

        fn wants(&mut self, call: &Call) -> Option<Wanted> {
            let path = call.args["path"].as_str()?;
            let read = |path: &str| vec![Access { path: path.into(), write: false }];
            let wanted = Wanted {
                asks: format!("read {path}"),
                grants: read(path),
                folders: read("/plans/"),
            };
            (!path.starts_with("/home/")).then_some(wanted)
        }
    }

    fn reading(path: &str) -> String {
        sse_call("read", &json!({ "path": path }).to_string())
    }

    fn asked(hosted: &Hosted) -> Approval {
        match hosted.until(|event| matches!(event, Event::Approvals(asked) if !asked.is_empty())) {
            Event::Approvals(mut approvals) => approvals.remove(0),
            _ => unreachable!(),
        }
    }

    fn grants(thread: &Buffer) -> Vec<(&str, bool)> {
        let grant = |line| match line {
            &Line { body: Body::Grant { ref path, write }, .. } => Some((path.as_str(), write)),
            _ => None,
        };
        thread.lines().filter_map(grant).collect()
    }

    #[test]
    fn a_call_beyond_reach_waits_for_the_user_to_allow_it() {
        for (answer, granted) in [(Answer::Allow, "/plans/q1.md"), (Answer::AllowWider, "/plans/")]
        {
            let (url, _) = mock::serve(vec![reading("/plans/q1.md"), sse_text("done")]);
            let hosted = hosted(Away, Provider::at(&url, "m"));
            hosted.send("go");
            let approval = asked(&hosted);
            assert_eq!(approval.asks, "read /plans/q1.md");
            assert_eq!(approval.wider.as_deref(), Some("read /plans/"));
            hosted.tell(Command::Approve { approval: approval.id, answer });
            let (thread, events) = hosted.settle();
            assert_eq!(results(&thread), [("read /plans/q1.md", true)]);
            assert_eq!(grants(&thread), [(granted, false)]);
            assert_eq!(kinds(&thread).last(), Some(&"done"));
            assert!(events.contains(&Event::Approvals(Vec::new())), "the question is taken down");
        }
    }

    #[test]
    fn a_call_inside_reach_runs_without_asking() {
        let (url, _) = mock::serve(vec![reading("/home/todo.md"), sse_text("done")]);
        let hosted = hosted(Away, Provider::at(&url, "m"));
        hosted.send("go");
        let (thread, events) = hosted.settle();
        assert_eq!(results(&thread), [("read /home/todo.md", true)]);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Approvals(_)))
        );
    }

    #[test]
    fn a_call_the_user_refuses_is_refused() {
        let (url, _) = mock::serve(vec![reading("/plans/q1.md"), sse_text("done")]);
        let hosted = hosted(Away, Provider::at(&url, "m"));
        hosted.send("go");
        let approval = asked(&hosted);
        hosted.tell(Command::Approve { approval: approval.id, answer: Answer::Deny });
        let (thread, _) = hosted.settle();
        let refused = "the user denied your request to read /plans/q1.md";
        assert_eq!(results(&thread), [(refused, false)]);
        assert!(grants(&thread).is_empty());
    }

    #[test]
    fn a_call_the_user_leaves_unanswered_is_handed_to_request_access() {
        let (url, _) = mock::serve(vec![reading("/plans/q1.md"), sse_text("done")]);
        let hosted = hosted(Away, Provider::at(&url, "m"));
        hosted.send("go");
        asked(&hosted);
        let (thread, events) = hosted.settle();
        let (told, ok) = results(&thread)[0];
        assert!(!ok && told.contains("call request_access with path /plans/q1.md"), "{told}");
        assert!(events.contains(&Event::Approvals(Vec::new())), "the question is taken down");
    }

    #[test]
    fn stopping_while_the_user_is_asked_ends_the_turn() {
        let (url, _) = mock::serve(vec![reading("/plans/q1.md"), sse_text("never")]);
        let hosted = hosted(Away, Provider::at(&url, "m"));
        hosted.send("go");
        asked(&hosted);
        hosted.tell(Command::Stop);
        let (thread, _) = hosted.settle();
        assert_eq!(results(&thread), [("the turn ended before the user answered", false)]);
        assert_eq!(kinds(&thread).last(), Some(&"stopped"));
    }

    #[test]
    fn approval_gated_call_acts_as_barrier_in_concurrent_batch() {
        struct MixedAway {
            order: Arc<Mutex<Vec<String>>>,
        }
        impl Tools for MixedAway {
            fn schemas(&self) -> Vec<ToolSchema> {
                Vec::new()
            }
            fn is_concurrent_safe(&self, call: &Call) -> bool {
                call.name == "read"
            }
            fn call_async(&mut self, call: &Call) -> Option<ToolFuture> {
                let path = call.args["path"].as_str().unwrap_or("").to_string();
                let order = self.order.clone();
                Some(Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    order.lock().unwrap().push(format!("async:{path}"));
                    ToolOutcome::ok(format!("read {path}"))
                }))
            }
            fn call(&mut self, call: &Call) -> ToolOutcome {
                let path = call.args["path"].as_str().unwrap_or("").to_string();
                self.order.lock().unwrap().push(format!("sync:{path}"));
                ToolOutcome::ok(format!("read {path}"))
            }
            fn wants(&mut self, call: &Call) -> Option<Wanted> {
                let path = call.args["path"].as_str()?;
                let read = |path: &str| vec![Access { path: path.into(), write: false }];
                let wanted = Wanted {
                    asks: format!("read {path}"),
                    grants: read(path),
                    folders: read("/plans/"),
                };
                (!path.starts_with("/home/")).then_some(wanted)
            }
        }

        let calls = sse_calls(
            "",
            &[
                ("read", r#"{"path":"/home/a.md"}"#),
                ("read", r#"{"path":"/plans/secret.md"}"#),
                ("read", r#"{"path":"/home/b.md"}"#),
            ],
        );
        let (url, _) = mock::serve(vec![calls, sse_text("done")]);
        let order = Arc::new(Mutex::new(Vec::new()));
        let hosted = hosted(MixedAway { order: order.clone() }, Provider::at(&url, "m"));
        hosted.send("go");
        let approval = asked(&hosted);
        assert_eq!(approval.asks, "read /plans/secret.md");
        // First in-scope call already completed before approval was requested,
        // and the call after the approval-gated call has NOT started yet.
        assert_eq!(order.lock().unwrap().as_slice(), ["async:/home/a.md"]);
        hosted.tell(Command::Approve { approval: approval.id, answer: Answer::Allow });
        let (thread, _) = hosted.settle();
        assert_eq!(
            results(&thread),
            [
                ("read /home/a.md", true),
                ("read /plans/secret.md", true),
                ("read /home/b.md", true),
            ]
        );
        assert_eq!(
            order.lock().unwrap().as_slice(),
            ["async:/home/a.md", "sync:/plans/secret.md", "async:/home/b.md"]
        );
    }

    #[test]
    fn tools_prepare_runs_before_first_turn_attachments_and_after_grant() {
        struct PrepareTracker {
            events: Arc<Mutex<Vec<String>>>,
        }
        impl Tools for PrepareTracker {
            fn schemas(&self) -> Vec<ToolSchema> {
                Vec::new()
            }
            fn prepare(&mut self, dir: &str) {
                self.events.lock().unwrap().push(format!("prepare:{dir}"));
            }
            fn call(&mut self, call: &Call) -> ToolOutcome {
                self.events
                    .lock()
                    .unwrap()
                    .push(format!("call:{}", call.args["path"].as_str().unwrap_or("")));
                ToolOutcome::ok("ok")
            }
        }

        let (url, _) = mock::serve(vec![sse_text("done")]);
        let events = Arc::new(Mutex::new(Vec::new()));
        let hosted = hosted(PrepareTracker { events: events.clone() }, Provider::at(&url, "m"));
        hosted.tell(Command::Grant { path: "/shared/".into(), write: false });
        hosted.send("check ![](img.png)");
        let _ = hosted.settle();

        let trace = events.lock().unwrap().clone();
        assert_eq!(trace.first().map(String::as_str), Some("prepare:/"));
        let first_call = trace
            .iter()
            .position(|e| e == "call:/img.png")
            .expect("attachment read should run");
        assert!(
            trace[..first_call].iter().filter(|e| e.as_str() == "prepare:/").count() >= 2,
            "prepare must run on Grant and at start of rounds() before attached: {trace:?}"
        );
    }

    #[test]
    fn send_checks_latest_session_not_stale_first_session() {
        // Older foreign session followed by our own session -> allowed.
        let store = MemStore::default();
        for harness in ["claude_code", HARNESS] {
            store
                .append(&Line {
                    id: Uuid::new_v4(),
                    ts: 0,
                    by: "u".into(),
                    device: "d".into(),
                    body: Body::Session {
                        harness: harness.into(),
                        native: String::new(),
                        cwd: "/".into(),
                    },
                })
                .unwrap();
        }
        let hosted = hosted_on(
            store,
            Shelf(0),
            Provider::at(&mock::serve_once(&sse_text("ok")), "m"),
        );
        hosted.send("hello");
        let (thread, _) = hosted.settle();
        assert_eq!(said(&thread), ["ok"]);

        // Our own session followed by a newer foreign session -> refused.
        let store2 = MemStore::default();
        for harness in [HARNESS, "claude_code"] {
            store2
                .append(&Line {
                    id: Uuid::new_v4(),
                    ts: 0,
                    by: "u".into(),
                    device: "d".into(),
                    body: Body::Session {
                        harness: harness.into(),
                        native: String::new(),
                        cwd: "/".into(),
                    },
                })
                .unwrap();
        }
        let hosted2 = hosted_on(store2, Shelf(0), Provider::at("http://unused", "m"));
        hosted2.send("hello");
        assert!(hosted2.host.join().unwrap().is_err());
    }

    struct VaultTools {
        notes: Arc<Mutex<std::collections::BTreeMap<String, String>>>,
        read_delay: Duration,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        allowed_prefix: String,
    }

    impl VaultTools {
        fn new(notes: &[(&str, &str)], read_delay: Duration) -> Self {
            let map = notes
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            Self {
                notes: Arc::new(Mutex::new(map)),
                read_delay,
                in_flight: Arc::new(AtomicUsize::new(0)),
                max_in_flight: Arc::new(AtomicUsize::new(0)),
                allowed_prefix: "/".into(),
            }
        }

        fn with_scope(mut self, prefix: &str) -> Self {
            self.allowed_prefix = prefix.into();
            self
        }

        fn exec(
            notes: &Mutex<std::collections::BTreeMap<String, String>>, call: &Call,
        ) -> ToolOutcome {
            match call.name.as_str() {
                "list" => {
                    let map = notes.lock().unwrap();
                    let names: Vec<String> = map
                        .keys()
                        .map(|p| p.trim_start_matches('/').to_string())
                        .collect();
                    ToolOutcome::ok(names.join("\n"))
                }
                "read" => {
                    let path = call.args["path"].as_str().unwrap_or("");
                    if path.contains("/.agent/") {
                        return ToolOutcome::Abort { text: format!("walled dotfile: {path}") };
                    }
                    match notes.lock().unwrap().get(path) {
                        Some(body) => ToolOutcome::ok(body.clone()),
                        None => ToolOutcome::err(format!("missing {path}")),
                    }
                }
                "search" => {
                    let q = call.args["query"].as_str().unwrap_or("");
                    let map = notes.lock().unwrap();
                    let hits: Vec<String> = map
                        .iter()
                        .filter(|(_, body)| body.contains(q))
                        .map(|(path, body)| format!("{path}\n  {body}"))
                        .collect();
                    ToolOutcome::ok(hits.join("\n"))
                }
                "create" => {
                    let path = call.args["path"].as_str().unwrap_or("").to_string();
                    let text = call.args["text"].as_str().unwrap_or("").to_string();
                    notes.lock().unwrap().insert(path.clone(), text);
                    ToolOutcome::ok(format!("created {path}"))
                }
                "edit" => {
                    let path = call.args["path"].as_str().unwrap_or("");
                    let old = call.args["old"].as_str().unwrap_or("");
                    let new = call.args["new"].as_str().unwrap_or("");
                    let mut map = notes.lock().unwrap();
                    if let Some(body) = map.get_mut(path) {
                        *body = body.replacen(old, new, 1);
                        ToolOutcome::ok(format!("edited {path}"))
                    } else {
                        ToolOutcome::err("missing")
                    }
                }
                _ => ToolOutcome::ok("ok"),
            }
        }
    }

    impl Tools for VaultTools {
        fn schemas(&self) -> Vec<ToolSchema> {
            ["search", "read", "list", "edit", "create", "move", "delete", "request_access"]
                .iter()
                .map(|name| ToolSchema {
                    name: (*name).into(),
                    description: (*name).into(),
                    parameters: json!({"type": "object", "properties": {}}),
                })
                .collect()
        }

        fn is_concurrent_safe(&self, call: &Call) -> bool {
            matches!(call.name.as_str(), "read" | "list" | "search")
        }

        fn call_async(&mut self, call: &Call) -> Option<ToolFuture> {
            if !self.is_concurrent_safe(call) {
                return None;
            }
            let notes = self.notes.clone();
            let call = call.clone();
            let delay = self.read_delay;
            let in_flight = self.in_flight.clone();
            let max_in_flight = self.max_in_flight.clone();
            Some(Box::pin(async move {
                let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(cur, Ordering::SeqCst);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let out = Self::exec(&notes, &call);
                in_flight.fetch_sub(1, Ordering::SeqCst);
                out
            }))
        }

        fn call(&mut self, call: &Call) -> ToolOutcome {
            Self::exec(&self.notes, call)
        }

        fn wants(&mut self, call: &Call) -> Option<Wanted> {
            let path = call.args["path"].as_str()?;
            if path.starts_with(&self.allowed_prefix) || path.contains("/.agent/") {
                return None;
            }
            Some(Wanted {
                asks: format!("{} {path}", call.name),
                grants: vec![Access { path: path.into(), write: false }],
                folders: vec![Access { path: "/".into(), write: false }],
            })
        }
    }

    fn advertised_tool_names(request: &Value) -> Vec<String> {
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn code_mode_off_advertises_classic_vault_tools_without_run_script() {
        let (url, bodies) = mock::serve(vec![sse_text("hi")]);
        let code_mode = Arc::new(AtomicBool::new(false));
        let hosted = hosted_with_code_mode(
            MemStore::default(),
            VaultTools::new(&[("/a.md", "alpha")], Duration::ZERO),
            Provider::at(&url, "m"),
            code_mode,
        );
        hosted.send("hello");
        let _ = hosted.settle();

        let reqs = sent(&bodies);
        let names = advertised_tool_names(&reqs[0]);
        for expected in ["search", "read", "list", "edit", "create", "move", "delete", "request_access"] {
            assert!(names.contains(&expected.to_string()), "missing {expected} in {names:?}");
        }
        assert!(!names.contains(&codemode::TOOL_NAME.to_string()), "unexpected run_script: {names:?}");
        assert!(!reqs[0]["system"].as_str().unwrap().contains("TypeScript Code Mode"));
    }

    #[test]
    fn code_mode_on_replaces_vault_tools_and_executes_promise_all_script() {
        let script = r#"
            const vals: string[] = await Promise.all([
                lb.read("/a.md"),
                lb.read("/b.md"),
                lb.read("/c.md"),
            ]);
            const nums: number[] = vals.map((s) => Number(s.trim()));
            const sum = nums.reduce((a, b) => a + b, 0);
            await lb.create("/sum.md", `total=${sum}`);
            return { sum, count: nums.length };
        "#;
        let call_args = json!({ "code": script }).to_string();
        let (url, bodies) = mock::serve(vec![
            sse_call(codemode::TOOL_NAME, &call_args),
            sse_text("Total is 60."),
        ]);
        let tools = VaultTools::new(
            &[("/a.md", "10"), ("/b.md", "20"), ("/c.md", "30")],
            Duration::from_millis(30),
        );
        let notes = tools.notes.clone();
        let max_in_flight = tools.max_in_flight.clone();
        let code_mode = Arc::new(AtomicBool::new(true));

        let hosted = hosted_with_code_mode(
            MemStore::default(),
            tools,
            Provider::at(&url, "m"),
            code_mode,
        );
        hosted.send("sum all notes");
        let (thread, _) = hosted.settle();

        let reqs = sent(&bodies);
        assert_eq!(reqs.len(), 2);
        let names = advertised_tool_names(&reqs[0]);
        for removed in ["list", "read", "search", "create", "edit"] {
            assert!(!names.contains(&removed.to_string()), "{removed} should be filtered out: {names:?}");
        }
        for kept in [codemode::TOOL_NAME, "move", "delete", "request_access"] {
            assert!(names.contains(&kept.to_string()), "missing {kept} in {names:?}");
        }
        assert!(reqs[0]["system"].as_str().unwrap().contains("TypeScript Code Mode"));

        // Also verify web_fetch & web_search remain advertised alongside run_script when web tools are active.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut on_event = |_| {};
        let provider = Provider::at(&url, "m");
        let config = Config {
            user: "u".into(),
            device: "d".into(),
            working_dir: "/".into(),
            provider: Box::new(|_, _| Err("unused".into())),
            hold: Duration::from_millis(100),
            code_mode: Arc::new(AtomicBool::new(true)),
        };
        let mut worker = Worker::new(
            &rt,
            Box::new(MemStore::default()),
            Box::new(VaultTools::new(&[], Duration::ZERO)),
            config,
            &mut on_event,
        );
        worker.web = Some(TOOL_RESULT_CAP);
        let req = worker.prepare(&provider).unwrap();
        let web_names: Vec<&str> = req.tools.iter().map(|t| t.name.as_str()).collect();
        for expected in [codemode::TOOL_NAME, "request_access", fetch::NAME, search::NAME] {
            assert!(web_names.contains(&expected), "missing {expected} in {web_names:?}");
        }
        for removed in ["list", "read", "search", "create", "edit"] {
            assert!(!web_names.contains(&removed), "{removed} should be removed in {web_names:?}");
        }

        assert_eq!(said(&thread), ["Total is 60."]);
        assert_eq!(notes.lock().unwrap().get("/sum.md").map(String::as_str), Some("total=60"));
        assert!(
            max_in_flight.load(Ordering::SeqCst) >= 2,
            "expected Promise.all reads to run concurrently, max_in_flight={}",
            max_in_flight.load(Ordering::SeqCst)
        );
        let (res_text, ok) = results(&thread)[0];
        assert!(ok, "{res_text}");
        let res_json: Value = serde_json::from_str(res_text).unwrap();
        assert_eq!(res_json["value"], json!({ "sum": 60, "count": 3 }));
        assert_eq!(res_json["stats"]["tool_calls"], 4);
    }

    #[test]
    fn flipping_code_mode_live_switches_next_turn_tools() {
        let (url, bodies) = mock::serve(vec![sse_text("turn 1"), sse_text("turn 2"), sse_text("turn 3")]);
        let code_mode = Arc::new(AtomicBool::new(false));
        let hosted = hosted_with_code_mode(
            MemStore::default(),
            VaultTools::new(&[], Duration::ZERO),
            Provider::at(&url, "m"),
            code_mode.clone(),
        );

        hosted.send("classic turn");
        hosted.ended();

        code_mode.store(true, Ordering::Relaxed);
        hosted.send("code mode turn");
        hosted.ended();

        code_mode.store(false, Ordering::Relaxed);
        hosted.send("back to classic");
        hosted.ended();

        let _ = hosted.settle();
        let reqs = sent(&bodies);
        assert_eq!(reqs.len(), 3);

        let t0 = advertised_tool_names(&reqs[0]);
        let t1 = advertised_tool_names(&reqs[1]);
        let t2 = advertised_tool_names(&reqs[2]);

        assert!(t0.contains(&"read".to_string()) && !t0.contains(&"run_script".to_string()));
        assert!(!t1.contains(&"read".to_string()) && t1.contains(&"run_script".to_string()));
        assert!(t2.contains(&"read".to_string()) && !t2.contains(&"run_script".to_string()));
    }

    #[test]
    fn stop_cancels_in_flight_run_script_promptly() {
        let script = r#"return await Promise.all([lb.read("/a.md"), lb.read("/b.md")]);"#;
        let call_args = json!({ "code": script }).to_string();
        let (url, bodies) = mock::serve(vec![
            sse_call(codemode::TOOL_NAME, &call_args),
            sse_text("never"),
        ]);
        let code_mode = Arc::new(AtomicBool::new(true));
        let hosted = hosted_with_code_mode(
            MemStore::default(),
            VaultTools::new(&[("/a.md", "1"), ("/b.md", "2")], Duration::from_secs(5)),
            Provider::at(&url, "m"),
            code_mode,
        );
        hosted.send("slow script");
        hosted.until(|ev| {
            matches!(
                ev,
                Event::Line(Line { body: Body::Item { item: Item::Call { .. }, .. }, .. })
            )
        });
        std::thread::sleep(Duration::from_millis(30));
        let stopped_at = std::time::Instant::now();
        hosted.tell(Command::Stop);
        hosted.ended();
        let elapsed = stopped_at.elapsed();

        let (thread, _) = hosted.settle();
        assert!(
            elapsed < Duration::from_millis(500),
            "Stop should cancel 5s run_script promptly, took {elapsed:?}"
        );
        assert_eq!(kinds(&thread).last(), Some(&"stopped"));
        assert_eq!(bodies.try_iter().count(), 1, "model should not be called again after Stop");
    }

    #[test]
    fn code_mode_aborts_on_walled_dotfile_and_surfaces_permission_hint() {
        // 1. Out-of-scope note -> error with request_access hint so model can ask.
        let denied_args =
            json!({ "code": r#"return await lb.read("/private/secret.md");"# }).to_string();
        let (url, _) = mock::serve(vec![
            sse_call(codemode::TOOL_NAME, &denied_args),
            sse_text("need access"),
        ]);
        let hosted = hosted_with_code_mode(
            MemStore::default(),
            VaultTools::new(&[("/private/secret.md", "shh")], Duration::ZERO).with_scope("/home/"),
            Provider::at(&url, "m"),
            Arc::new(AtomicBool::new(true)),
        );
        hosted.send("read secret");
        let (thread, _) = hosted.settle();
        let (text, ok) = results(&thread)[0];
        assert!(!ok && text.contains("Permission denied") && text.contains("request_access"), "{text}");

        // 2. Walled dotfile -> ToolOutcome::Abort ends the turn immediately.
        let wall_args =
            json!({ "code": r#"return await lb.read("/.agent/key.json");"# }).to_string();
        let (url2, bodies2) = mock::serve(vec![
            sse_call(codemode::TOOL_NAME, &wall_args),
            sse_text("never"),
        ]);
        let hosted2 = hosted_with_code_mode(
            MemStore::default(),
            VaultTools::new(&[], Duration::ZERO),
            Provider::at(&url2, "m"),
            Arc::new(AtomicBool::new(true)),
        );
        hosted2.send("read wall");
        let (thread2, _) = hosted2.settle();
        assert_eq!(kinds(&thread2).last(), Some(&"failed"));
        assert!(why(&thread2).contains("walled dotfile"), "{}", why(&thread2));
        assert_eq!(bodies2.try_iter().count(), 1);
    }
}
