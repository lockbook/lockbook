//! Pure-Rust, iOS-safe TypeScript Code-Mode sandbox for `lb-chat`.
//!
//! Instead of bouncing every intermediate `search` -> `read` -> `read` -> `edit`
//! step back through the LLM over the network, Code Mode advertises a single
//! `run_script` tool backed by a typed TypeScript `lb` SDK (`SDK_DTS`).
//!
//! Pipeline (100% pure Rust, zero C dependencies):
//! 1. **TypeScript stripping** via `oxc_parser` + `oxc_semantic` + `oxc_transformer` + `oxc_codegen`.
//! 2. **Sandboxed execution** via `boa_engine` (`default-features = false`) with:
//!    - Deterministic `RuntimeLimits` (loop iterations, recursion depth, VM stack size),
//!    - Allocation guards (`String.prototype.repeat`, `ArrayBuffer`, `Array`, output size cap),
//!    - Tool-call count cap and wall-clock deadline,
//!    - True multi-threaded Tokio fan-out for `Promise.all([...])` on read-only `Tools::call_async` calls,
//!    - Strict barrier isolation for mutating calls (`create`, `edit`),
//!    - 100% preservation of Lockbook's `Tools::wants` (`Scope` / `request_access`) and `ToolOutcome::Abort` boundaries.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use boa_engine::builtins::promise::{PromiseState, ResolvingFunctions};
use boa_engine::context::ContextBuilder;
use boa_engine::job::{FutureJob, JobQueue, NativeJob};
use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsPromise;
use boa_engine::property::Attribute;
use boa_engine::vm::RuntimeLimits;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsResult, JsValue, NativeFunction,
    Source, Trace, js_string,
};
use lb_thread::Wanted;
use oxc_allocator::Allocator;
use oxc_ast::ast::Statement;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType};
use oxc_transformer::{TransformOptions, Transformer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::tools::{ToolOutcome, Tools};
use crate::wire::{Call, ToolSchema};

/// Tool name advertised to models and MCP clients in Code Mode.
pub const TOOL_NAME: &str = "run_script";

/// Typed TypeScript declarations for the `lb` vault SDK injected into the
/// `run_script` tool description (and reusable in MCP tool descriptions).
pub const SDK_DTS: &str = r#"declare namespace lb {
  interface Entry {
    name: string;
    path: string;
    kind: "folder" | "note";
  }

  interface SearchHit {
    path: string;
    snippet: string;
  }

  function list(path?: string): Promise<Entry[]>;
  function read(path: string, opts?: { section?: string; line?: number }): Promise<string>;
  function search(query: string, folder?: string): Promise<SearchHit[]>;
  function create(path: string, text?: string): Promise<string>;
  function edit(path: string, oldText: string, newText: string, opts?: { all?: boolean }): Promise<void>;
}"#;

/// Single-tool schema for `run_script`, embedding the typed `lb` TypeScript SDK.
pub fn tool_schema() -> ToolSchema {
    ToolSchema {
        name: TOOL_NAME.into(),
        description: format!(
            "Run an async TypeScript script inside a fast, sandboxed Lockbook runtime with access \
             to the global `lb` vault SDK. Do NOT import `lb` (it is already global), and do NOT \
             wrap your code in `async function main()` — write top-level `await` statements \
             directly and finish with `return <value>`. Example:\n\
             ```ts\nconst text = await lb.read(\"/home/todo.md\"); return text;\n```\n\
             Combine multi-step reads, filtering, calculations, and edits into a single script, \
             use `await Promise.all(...)` for parallel reads, and `return` a concise structured \
             result.\n\n\
             Available SDK:\n```ts\n{SDK_DTS}\n```"
        ),
        parameters: json!({
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "Async TypeScript body using top-level `await lb.*` and `return <value>`."
                }
            },
            "required": ["code"],
            "additionalProperties": false
        }),
    }
}

/// JSON Schema for MCP `outputSchema` / `structuredContent` when exposing
/// `run_script` over Lockbook's MCP server.
pub fn output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "value": { "description": "JSON-serializable value returned by the script." },
            "logs": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Lines emitted via console.log."
            },
            "stats": {
                "type": "object",
                "properties": {
                    "tool_calls": { "type": "integer" },
                    "parallel_batches": { "type": "integer" },
                    "max_parallelism": { "type": "integer" },
                    "strip_us": { "type": "integer" },
                    "cold_start_us": { "type": "integer" },
                    "eval_us": { "type": "integer" },
                    "total_us": { "type": "integer" }
                },
                "required": [
                    "tool_calls",
                    "parallel_batches",
                    "max_parallelism",
                    "strip_us",
                    "cold_start_us",
                    "eval_us",
                    "total_us"
                ]
            }
        },
        "required": ["value", "logs", "stats"]
    })
}

/// Deterministic resource caps enforced on every sandbox execution.
#[derive(Clone, Debug)]
pub struct SandboxLimits {
    /// Maximum iterations allowed per loop before Boa raises a `RuntimeLimit` error.
    pub loop_iteration_limit: u64,
    /// Maximum JS call-stack recursion depth.
    pub recursion_limit: usize,
    /// Maximum Boa VM value stack entries.
    pub stack_size_limit: usize,
    /// Hard wall-clock deadline for the entire script execution.
    pub timeout: Duration,
    /// Maximum number of `lb.*` vault calls a single script may invoke.
    pub max_tool_calls: usize,
    /// Maximum single-allocation byte budget for guarded constructors (`String.repeat`,
    /// `ArrayBuffer`, `Array`, `console.log`).
    pub max_alloc_bytes: usize,
    /// Maximum serialized JSON byte size for the script's return value.
    pub max_output_bytes: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            loop_iteration_limit: 500_000,
            recursion_limit: 256,
            stack_size_limit: 8 * 1024,
            timeout: Duration::from_secs(10),
            max_tool_calls: 128,
            max_alloc_bytes: 8 * 1024 * 1024,
            max_output_bytes: 256 * 1024,
        }
    }
}

/// Record of one underlying `lb.*` vault tool invocation executed by a script.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubCall {
    pub name: String,
    pub args: Value,
    pub ok: bool,
    pub parallel: bool,
    pub duration_us: u64,
}

/// Microsecond-resolution timing and concurrency telemetry for a script run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptStats {
    pub tool_calls: usize,
    pub parallel_batches: usize,
    pub max_parallelism: usize,
    pub strip_us: u64,
    pub cold_start_us: u64,
    pub eval_us: u64,
    pub total_us: u64,
}

/// Result of a completed sandbox run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScriptReport {
    pub value: Value,
    pub logs: Vec<String>,
    pub calls: Vec<SubCall>,
    pub stats: ScriptStats,
    /// Any out-of-scope access requests encountered while running the script
    /// (recorded when a `Tools::wants` boundary rejected a call).
    #[serde(skip)]
    pub needs_access: Vec<Wanted>,
}

/// Failure modes surfaced by the sandbox.
#[derive(Clone, Debug, PartialEq)]
pub enum ScriptError {
    /// TypeScript parsing or type-stripping failed.
    Transpile(String),
    /// JavaScript runtime error or rejected top-level promise.
    Runtime(String),
    /// Deterministic CPU/loop/recursion/memory/call-count limit hit.
    LimitExceeded(String),
    /// Wall-clock deadline elapsed.
    Timeout(Duration),
    /// Underlying `Tools` returned `ToolOutcome::Abort` (e.g., walled dotfile).
    Aborted(String),
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transpile(msg) => write!(f, "TypeScript error: {msg}"),
            Self::Runtime(msg) => write!(f, "script error: {msg}"),
            Self::LimitExceeded(msg) => write!(f, "sandbox limit exceeded: {msg}"),
            Self::Timeout(dur) => write!(f, "script timed out after {}ms", dur.as_millis()),
            Self::Aborted(msg) => write!(f, "aborted: {msg}"),
        }
    }
}

impl std::error::Error for ScriptError {}

/// Strips TypeScript types from a script body using Oxc (100% pure Rust) and
/// wraps it in an `async function __lb_main__()` entrypoint so top-level
/// `await` and `return` work naturally.
///
/// If the script has no top-level `return` statement and ends with a bare
/// expression statement (such as `main();` or `(async () => { ... })();`),
/// the trailing expression is automatically rewritten to `return await (<expr>);`
/// so unawaited helper entrypoints settle and return their value on the first try.
pub fn strip_typescript(ts_source: &str) -> Result<String, ScriptError> {
    let wrapped = format!("async function __lb_main__() {{\n{ts_source}\n}}\n__lb_main__();");
    let source_type = SourceType::ts();

    let rewritten = {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &wrapped, source_type).parse();
        if !parsed.diagnostics.is_empty() {
            let msg = parsed
                .diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ScriptError::Transpile(msg));
        }
        trailing_expression_span(&parsed.program).map(|(stmt_span, expr_span)| {
            let stmt_start = stmt_span.start as usize;
            let stmt_end = stmt_span.end as usize;
            let expr = &wrapped[expr_span.start as usize..expr_span.end as usize];
            format!(
                "{}return await ({expr});{}",
                &wrapped[..stmt_start],
                &wrapped[stmt_end..]
            )
        })
    };

    let source = rewritten.as_deref().unwrap_or(&wrapped);
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let msg = parsed
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ScriptError::Transpile(msg));
    }
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().build(&program);
    let scoping = semantic.semantic.into_scoping();
    let mut options = TransformOptions::default();
    options.typescript.only_remove_type_imports = true;
    let ret = Transformer::new(&allocator, Path::new("script.ts"), &options)
        .build_with_scoping(scoping, &mut program);
    if !ret.diagnostics.is_empty() {
        let msg = ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ScriptError::Transpile(msg));
    }
    Ok(Codegen::new().build(&program).code)
}

/// Returns `(stmt_span, expr_span)` if `__lb_main__`'s body contains no
/// top-level `return` statement and ends with an expression statement.
fn trailing_expression_span(
    program: &oxc_ast::ast::Program<'_>,
) -> Option<(oxc_span::Span, oxc_span::Span)> {
    let Statement::FunctionDeclaration(func) = program.body.first()? else {
        return None;
    };
    let body = func.body.as_ref()?;
    if body
        .statements
        .iter()
        .any(|stmt| matches!(stmt, Statement::ReturnStatement(_)))
    {
        return None;
    }
    let Statement::ExpressionStatement(expr_stmt) = body.statements.last()? else {
        return None;
    };
    Some((expr_stmt.span, expr_stmt.expression.span()))
}

#[derive(Clone, Debug)]
enum OutputFormat {
    List { folder: String },
    Read,
    Search,
    Create,
    Edit,
}

struct OutboundCall {
    op_id: u64,
    call: Call,
    format: OutputFormat,
    resolvers: ResolvingFunctions,
}

struct InFlightOp {
    name: String,
    args: Value,
    format: OutputFormat,
    resolvers: ResolvingFunctions,
}

/// Host state stored in Boa's `Context` via `insert_data` so all `lb.*` native
/// closures remain safe `Copy` closures.
#[derive(Clone, JsData)]
struct BridgeHandle {
    inner: Rc<RefCell<BridgeState>>,
}

impl Finalize for BridgeHandle {}

// SAFETY: `BridgeState` holds only Rust host state plus `ResolvingFunctions`
// whose promises are live in the JS realm and drained on every event-loop tick.
unsafe impl Trace for BridgeHandle {
    boa_engine::gc::empty_trace!();
}

struct BridgeState {
    next_op_id: u64,
    call_count: usize,
    max_tool_calls: usize,
    max_log_bytes: usize,
    log_bytes: usize,
    logs: Vec<String>,
    outbound: VecDeque<OutboundCall>,
}

impl BridgeHandle {
    fn new(max_tool_calls: usize, max_log_bytes: usize) -> Self {
        Self {
            inner: Rc::new(RefCell::new(BridgeState {
                next_op_id: 1,
                call_count: 0,
                max_tool_calls,
                max_log_bytes,
                log_bytes: 0,
                logs: Vec::new(),
                outbound: VecDeque::new(),
            })),
        }
    }

    fn enqueue(
        &self, name: &str, args: Value, format: OutputFormat, context: &mut Context,
    ) -> JsResult<JsValue> {
        let mut state = self.inner.borrow_mut();
        if state.call_count >= state.max_tool_calls {
            return Err(JsNativeError::range()
                .with_message(format!(
                    "Sandbox tool call limit exceeded (max {})",
                    state.max_tool_calls
                ))
                .into());
        }
        state.call_count += 1;
        let op_id = state.next_op_id;
        state.next_op_id += 1;
        let (promise, resolvers) = JsPromise::new_pending(context);
        let call = Call {
            id: format!("cm_{op_id}"),
            name: name.to_string(),
            args,
            echo: None,
        };
        state
            .outbound
            .push_back(OutboundCall { op_id, call, format, resolvers });
        Ok(promise.into())
    }
}

/// Synchronous microtask-only job queue for Boa.
///
/// Async vault tool calls are driven by Tokio outside Boa (sleeping cleanly on
/// `mpsc::UnboundedReceiver` with zero CPU spin), so Boa only needs to drain
/// synchronous promise microtasks between awaits while surfacing any job error.
#[derive(Default)]
struct MicrotaskQueue {
    jobs: RefCell<VecDeque<NativeJob>>,
    last_error: RefCell<Option<JsError>>,
}

impl MicrotaskQueue {
    fn take_error(&self) -> Option<JsError> {
        self.last_error.borrow_mut().take()
    }
}

impl JobQueue for MicrotaskQueue {
    fn enqueue_promise_job(&self, job: NativeJob, _context: &mut Context) {
        self.jobs.borrow_mut().push_back(job);
    }

    fn run_jobs(&self, context: &mut Context) {
        let mut next = self.jobs.borrow_mut().pop_front();
        while let Some(job) = next {
            if let Err(err) = job.call(context) {
                self.jobs.borrow_mut().clear();
                *self.last_error.borrow_mut() = Some(err);
                return;
            }
            next = self.jobs.borrow_mut().pop_front();
        }
        context.clear_kept_objects();
    }

    fn enqueue_future_job(&self, _future: FutureJob, _context: &mut Context) {}
}

/// Pure-Rust TypeScript Code-Mode sandbox.
#[derive(Clone, Debug, Default)]
pub struct Sandbox {
    pub limits: SandboxLimits,
}

impl Sandbox {
    pub fn new(limits: SandboxLimits) -> Self {
        Self { limits }
    }

    /// Runs `ts_source` synchronously by spinning up a lightweight Tokio
    /// runtime (or using the caller's runtime handle via [`Self::run_async`]).
    pub fn run(&self, tools: &mut dyn Tools, ts_source: &str) -> Result<ScriptReport, ScriptError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| ScriptError::Runtime(format!("failed to start runtime: {e}")))?;
        rt.block_on(self.run_async(tools, ts_source))
    }

    /// Strips TypeScript, builds a fresh sandboxed Boa `Context`, registers the
    /// typed `lb` SDK, and executes `ts_source` asynchronously with true Tokio
    /// parallelism for `Promise.all([...])`.
    pub async fn run_async(
        &self, tools: &mut dyn Tools, ts_source: &str,
    ) -> Result<ScriptReport, ScriptError> {
        let total_start = Instant::now();
        let deadline = tokio::time::Instant::now() + self.limits.timeout;

        // 1. Strip TypeScript -> JavaScript via Oxc (pure Rust).
        let strip_start = Instant::now();
        let js_code = strip_typescript(ts_source)?;
        let strip_us = strip_start.elapsed().as_micros() as u64;

        // 2. Cold-start Boa context with deterministic runtime & allocation limits.
        let cold_start = Instant::now();
        let queue = Rc::new(MicrotaskQueue::default());
        let mut context = ContextBuilder::new()
            .job_queue(queue.clone())
            .build()
            .map_err(|e| ScriptError::Runtime(format!("context init failed: {e}")))?;

        let mut rt_limits = RuntimeLimits::default();
        rt_limits.set_loop_iteration_limit(self.limits.loop_iteration_limit);
        rt_limits.set_recursion_limit(self.limits.recursion_limit);
        rt_limits.set_stack_size_limit(self.limits.stack_size_limit);
        context.set_runtime_limits(rt_limits);

        let bridge = BridgeHandle::new(self.limits.max_tool_calls, self.limits.max_alloc_bytes);
        context.insert_data(bridge.clone());
        install_hardening_prelude(&mut context, self.limits.max_alloc_bytes)?;
        install_console(&mut context)?;
        install_lb_sdk(&mut context)?;
        let cold_start_us = cold_start.elapsed().as_micros() as u64;

        // 3. Evaluate the async entrypoint -> returns a JsPromise.
        let eval_start = Instant::now();
        let root_val = context
            .eval(Source::from_bytes(js_code.as_bytes()))
            .map_err(classify_js_error)?;
        let root_promise = JsPromise::from_object(
            root_val
                .as_object()
                .ok_or_else(|| ScriptError::Runtime("entrypoint did not return a Promise".into()))?
                .clone(),
        )
        .map_err(classify_js_error)?;

        let (done_tx, mut done_rx) = mpsc::unbounded_channel::<(u64, u64, ToolOutcome)>();
        let mut tasks = tokio::task::JoinSet::new();
        let mut in_flight: HashMap<u64, InFlightOp> = HashMap::new();
        let mut sub_calls: Vec<SubCall> = Vec::new();
        let mut needs_access: Vec<Wanted> = Vec::new();
        let mut parallel_batches: usize = 0;
        let mut max_parallelism: usize = 0;

        loop {
            if tokio::time::Instant::now() >= deadline {
                return Err(ScriptError::Timeout(self.limits.timeout));
            }

            // Drain synchronous microtasks so JS schedules any new `lb.*` calls.
            context.run_jobs();
            if let Some(err) = queue.take_error() {
                return Err(classify_js_error(err));
            }

            // Drain outbound calls queued during this tick.
            let queued: Vec<OutboundCall> = {
                let mut st = bridge.inner.borrow_mut();
                st.outbound.drain(..).collect()
            };

            if !queued.is_empty() {
                let mut spawned_this_tick = 0usize;
                for item in queued {
                    // Enforce Lockbook's Scope / approval boundary before executing.
                    if let Some(wanted) = tools.wants(&item.call) {
                        let msg = format!(
                            "Permission denied: {} ({})",
                            wanted.asks,
                            wanted.unanswered()
                        );
                        needs_access.push(wanted);
                        sub_calls.push(SubCall {
                            name: item.call.name,
                            args: item.call.args,
                            ok: false,
                            parallel: false,
                            duration_us: 0,
                        });
                        reject_promise(&item.resolvers, &msg, &mut context)?;
                        continue;
                    }

                    let can_parallel = tools.is_concurrent_safe(&item.call);
                    let async_fut = if can_parallel { tools.call_async(&item.call) } else { None };

                    if let Some(fut) = async_fut {
                        let tx = done_tx.clone();
                        let op_id = item.op_id;
                        in_flight.insert(
                            op_id,
                            InFlightOp {
                                name: item.call.name,
                                args: item.call.args,
                                format: item.format,
                                resolvers: item.resolvers,
                            },
                        );
                        tasks.spawn(async move {
                            let started = Instant::now();
                            let outcome = fut.await;
                            let elapsed_us = started.elapsed().as_micros() as u64;
                            let _ = tx.send((op_id, elapsed_us, outcome));
                        });
                        spawned_this_tick += 1;
                    } else {
                        // Barrier: drain any in-flight concurrent reads before running a
                        // mutating or synchronous-only call, matching `driver.rs` semantics.
                        while !in_flight.is_empty() {
                            let next = tokio::time::timeout_at(deadline, done_rx.recv())
                                .await
                                .map_err(|_| ScriptError::Timeout(self.limits.timeout))?;
                            let Some((op_id, elapsed_us, outcome)) = next else {
                                break;
                            };
                            if let Some(op) = in_flight.remove(&op_id) {
                                settle_op(
                                    op,
                                    outcome,
                                    elapsed_us,
                                    true,
                                    &mut sub_calls,
                                    &mut context,
                                )?;
                            }
                        }

                        let started = Instant::now();
                        let outcome = tools.call(&item.call);
                        let elapsed_us = started.elapsed().as_micros() as u64;
                        settle_op(
                            InFlightOp {
                                name: item.call.name,
                                args: item.call.args,
                                format: item.format,
                                resolvers: item.resolvers,
                            },
                            outcome,
                            elapsed_us,
                            false,
                            &mut sub_calls,
                            &mut context,
                        )?;
                    }
                }

                if spawned_this_tick > 1 {
                    parallel_batches += 1;
                }
                max_parallelism = max_parallelism.max(in_flight.len());
                // Immediately re-enter microtask loop if sync calls settled promises.
                continue;
            }

            // Check whether the top-level promise has settled.
            match root_promise.state() {
                PromiseState::Fulfilled(val) => {
                    let json_val =
                        js_value_to_json(&val, self.limits.max_output_bytes, &mut context)?;
                    let eval_us = eval_start.elapsed().as_micros() as u64;
                    let total_us = total_start.elapsed().as_micros() as u64;
                    let logs = std::mem::take(&mut bridge.inner.borrow_mut().logs);
                    if json_val.is_null()
                        && (!in_flight.is_empty()
                            || (sub_calls.is_empty() && logs.is_empty() && ts_source.contains("lb.")))
                    {
                        return Err(ScriptError::Runtime(
                            "script returned null without completing any lb.* calls (likely an \
                             unawaited or uncalled async function such as `main()`). Write \
                             top-level `await` statements directly and finish with `return <value>;`."
                                .into(),
                        ));
                    }
                    return Ok(ScriptReport {
                        value: json_val,
                        logs,
                        stats: ScriptStats {
                            tool_calls: sub_calls.len(),
                            parallel_batches,
                            max_parallelism,
                            strip_us,
                            cold_start_us,
                            eval_us,
                            total_us,
                        },
                        calls: sub_calls,
                        needs_access,
                    });
                }
                PromiseState::Rejected(reason) => {
                    let err = JsError::from_opaque(reason);
                    return Err(classify_js_error(err));
                }
                PromiseState::Pending => {}
            }

            if in_flight.is_empty() {
                return Err(ScriptError::Runtime(
                    "script promise remained pending with no active operations".into(),
                ));
            }

            // Sleep without spinning until at least one async vault operation completes.
            let first = tokio::time::timeout_at(deadline, done_rx.recv())
                .await
                .map_err(|_| ScriptError::Timeout(self.limits.timeout))?;
            let Some((op_id, elapsed_us, outcome)) = first else {
                return Err(ScriptError::Runtime("async tool channel closed unexpectedly".into()));
            };
            if let Some(op) = in_flight.remove(&op_id) {
                settle_op(op, outcome, elapsed_us, true, &mut sub_calls, &mut context)?;
            }
            // Batch-drain any other completions already ready on the channel.
            while let Ok((op_id, elapsed_us, outcome)) = done_rx.try_recv() {
                if let Some(op) = in_flight.remove(&op_id) {
                    settle_op(op, outcome, elapsed_us, true, &mut sub_calls, &mut context)?;
                }
            }
            while tasks.try_join_next().is_some() {}
        }
    }
}

fn settle_op(
    op: InFlightOp, outcome: ToolOutcome, duration_us: u64, parallel: bool,
    sub_calls: &mut Vec<SubCall>, context: &mut Context,
) -> Result<(), ScriptError> {
    match outcome {
        ToolOutcome::Abort { text } => Err(ScriptError::Aborted(text)),
        ToolOutcome::Done { text, ok } => {
            sub_calls.push(SubCall {
                name: op.name,
                args: op.args,
                ok,
                parallel,
                duration_us,
            });
            if !ok {
                reject_promise(&op.resolvers, &text, context)?;
                return Ok(());
            }
            let js_val = match op.format {
                OutputFormat::List { folder } => {
                    let entries = parse_list_output(&folder, &text);
                    JsValue::from_json(&Value::Array(entries), context)
                        .map_err(classify_js_error)?
                }
                OutputFormat::Search => {
                    let hits = parse_search_output(&text);
                    JsValue::from_json(&Value::Array(hits), context).map_err(classify_js_error)?
                }
                OutputFormat::Read | OutputFormat::Create => JsValue::from(js_string!(text)),
                OutputFormat::Edit => JsValue::undefined(),
            };
            op.resolvers
                .resolve
                .call(&JsValue::undefined(), &[js_val], context)
                .map_err(classify_js_error)?;
            Ok(())
        }
    }
}

fn js_value_to_json(
    val: &JsValue, max_output_bytes: usize, context: &mut Context,
) -> Result<Value, ScriptError> {
    if val.is_undefined() || val.is_null() {
        return Ok(Value::Null);
    }
    // Serialize through JS `JSON.stringify` rather than `JsValue::to_json` because
    // `boa_engine 0.20`'s `to_json` panics on values whose JSON representation is
    // `undefined` (functions, symbols, or objects returning `undefined` from `toJSON`).
    let stringify_fn = context
        .eval(Source::from_bytes(b"(function(v) { return JSON.stringify(v); })"))
        .map_err(classify_js_error)?;
    let callable = stringify_fn
        .as_callable()
        .ok_or_else(|| ScriptError::Runtime("JSON.stringify helper is not callable".into()))?;
    let serialized = callable
        .call(&JsValue::undefined(), std::slice::from_ref(val), context)
        .map_err(classify_js_error)?;
    if serialized.is_undefined() {
        return Ok(Value::Null);
    }
    let encoded = serialized
        .to_string(context)
        .map_err(classify_js_error)?
        .to_std_string_escaped();
    if encoded.len() > max_output_bytes {
        return Err(ScriptError::LimitExceeded(format!(
            "script output ({} bytes) exceeded limit ({max_output_bytes} bytes)",
            encoded.len()
        )));
    }
    serde_json::from_str(&encoded)
        .map_err(|e| ScriptError::Runtime(format!("failed to parse script JSON output: {e}")))
}

fn reject_promise(
    resolvers: &ResolvingFunctions, message: &str, context: &mut Context,
) -> Result<(), ScriptError> {
    let err: JsError = JsNativeError::error().with_message(message.to_string()).into();
    let opaque = err.to_opaque(context);
    resolvers
        .reject
        .call(&JsValue::undefined(), &[opaque], context)
        .map_err(classify_js_error)?;
    Ok(())
}

fn classify_js_error(err: JsError) -> ScriptError {
    let text = err.to_string();
    if text.contains("RuntimeLimit")
        || text.contains("Maximum loop")
        || text.contains("loop iteration")
        || text.contains("recursion")
        || text.contains("stack size")
        || text.contains("Sandbox memory limit exceeded")
        || text.contains("Sandbox tool call limit exceeded")
    {
        ScriptError::LimitExceeded(text)
    } else {
        ScriptError::Runtime(text)
    }
}

/// Guards one-shot memory bombs (`"x".repeat(1e9)`, `new ArrayBuffer(1e9)`,
/// `new Uint8Array(1e9)`, `new Array(1e8)`) before user code runs, complementing
/// Boa's native `RuntimeLimits` (loop iterations, recursion, VM stack).
fn install_hardening_prelude(
    context: &mut Context, max_alloc_bytes: usize,
) -> Result<(), ScriptError> {
    let max_elements = (max_alloc_bytes / 8).max(1024);
    let prelude = format!(
        r#"(() => {{
            const MAX_BYTES = {max_alloc_bytes};
            const MAX_ELEMS = {max_elements};
            const origRepeat = String.prototype.repeat;
            Object.defineProperty(String.prototype, "repeat", {{
                value(count) {{
                    const n = Number(count);
                    if (n > 0 && this.length * n > MAX_BYTES) {{
                        throw new RangeError("Sandbox memory limit exceeded");
                    }}
                    return origRepeat.call(this, count);
                }},
                configurable: false,
                writable: false,
            }});
            const OrigArrayBuffer = globalThis.ArrayBuffer;
            globalThis.ArrayBuffer = new Proxy(OrigArrayBuffer, {{
                construct(target, args, newTarget) {{
                    const byteLength = Number(args[0] ?? 0);
                    if (byteLength > MAX_BYTES) {{
                        throw new RangeError("Sandbox memory limit exceeded");
                    }}
                    return Reflect.construct(target, args, newTarget);
                }},
            }});
            const OrigUint8Array = globalThis.Uint8Array;
            globalThis.Uint8Array = new Proxy(OrigUint8Array, {{
                construct(target, args, newTarget) {{
                    if (typeof args[0] === "number" && args[0] > MAX_BYTES) {{
                        throw new RangeError("Sandbox memory limit exceeded");
                    }}
                    return Reflect.construct(target, args, newTarget);
                }},
            }});
            const OrigArray = globalThis.Array;
            globalThis.Array = new Proxy(OrigArray, {{
                construct(target, args, newTarget) {{
                    if (args.length === 1 && typeof args[0] === "number" && args[0] > MAX_ELEMS) {{
                        throw new RangeError("Sandbox memory limit exceeded");
                    }}
                    return Reflect.construct(target, args, newTarget);
                }},
                apply(target, thisArg, args) {{
                    if (args.length === 1 && typeof args[0] === "number" && args[0] > MAX_ELEMS) {{
                        throw new RangeError("Sandbox memory limit exceeded");
                    }}
                    return Reflect.apply(target, thisArg, args);
                }},
            }});
            Object.freeze(globalThis.JSON);
            Object.defineProperty(globalThis, "JSON", {{
                value: globalThis.JSON,
                configurable: false,
                writable: false,
            }});
        }})();"#
    );
    context
        .eval(Source::from_bytes(prelude.as_bytes()))
        .map_err(classify_js_error)?;
    Ok(())
}

fn install_console(context: &mut Context) -> Result<(), ScriptError> {
    let log_fn = NativeFunction::from_copy_closure(|_, args, context| {
        let mut parts = Vec::with_capacity(args.len());
        for arg in args {
            let s = arg.to_string(context)?.to_std_string_escaped();
            parts.push(s);
        }
        let line = parts.join(" ");
        if let Some(bridge) = context.get_data::<BridgeHandle>().cloned() {
            let mut st = bridge.inner.borrow_mut();
            if st.log_bytes + line.len() <= st.max_log_bytes {
                st.log_bytes += line.len();
                st.logs.push(line);
            }
        }
        Ok(JsValue::undefined())
    });

    let console = ObjectInitializer::new(context)
        .function(log_fn, js_string!("log"), 0)
        .build();
    context
        .register_global_property(js_string!("console"), console, Attribute::READONLY)
        .map_err(classify_js_error)?;
    Ok(())
}

fn install_lb_sdk(context: &mut Context) -> Result<(), ScriptError> {
    let list_fn = NativeFunction::from_copy_closure(|_, args, context| {
        let path = match args.get_or_undefined(0) {
            v if v.is_undefined() || v.is_null() => String::new(),
            v => v.to_string(context)?.to_std_string_escaped(),
        };
        let folder = if path.is_empty() { "/".to_string() } else { path.clone() };
        let call_args = if path.is_empty() { json!({}) } else { json!({ "path": path }) };
        let bridge = get_bridge(context)?;
        bridge.enqueue("list", call_args, OutputFormat::List { folder }, context)
    });

    let read_fn = NativeFunction::from_copy_closure(|_, args, context| {
        let path = require_string_arg(args, 0, "lb.read(path)", context)?;
        let mut call_args = json!({ "path": path });
        let opts = args.get_or_undefined(1);
        if let Some(obj) = opts.as_object() {
            let section = obj.get(js_string!("section"), context)?;
            if !section.is_undefined() && !section.is_null() {
                call_args["section"] = json!(section.to_string(context)?.to_std_string_escaped());
            }
            let line = obj.get(js_string!("line"), context)?;
            if !line.is_undefined() && !line.is_null() {
                call_args["line"] = json!(line.to_u32(context)?);
            }
        }
        let bridge = get_bridge(context)?;
        bridge.enqueue("read", call_args, OutputFormat::Read, context)
    });

    let search_fn = NativeFunction::from_copy_closure(|_, args, context| {
        let query = require_string_arg(args, 0, "lb.search(query)", context)?;
        let mut call_args = json!({ "query": query });
        let folder = args.get_or_undefined(1);
        if !folder.is_undefined() && !folder.is_null() {
            let f = folder.to_string(context)?.to_std_string_escaped();
            if !f.is_empty() {
                call_args["folder"] = json!(f);
            }
        }
        let bridge = get_bridge(context)?;
        bridge.enqueue("search", call_args, OutputFormat::Search, context)
    });

    let create_fn = NativeFunction::from_copy_closure(|_, args, context| {
        let path = require_string_arg(args, 0, "lb.create(path, text?)", context)?;
        let text = match args.get_or_undefined(1) {
            v if v.is_undefined() || v.is_null() => String::new(),
            v => v.to_string(context)?.to_std_string_escaped(),
        };
        let bridge = get_bridge(context)?;
        bridge.enqueue("create", json!({ "path": path, "text": text }), OutputFormat::Create, context)
    });

    let edit_fn = NativeFunction::from_copy_closure(|_, args, context| {
        let path = require_string_arg(args, 0, "lb.edit(path, oldText, newText)", context)?;
        let old_text = require_string_arg(args, 1, "lb.edit(path, oldText, newText)", context)?;
        let new_text = require_string_arg(args, 2, "lb.edit(path, oldText, newText)", context)?;
        let mut call_args = json!({ "path": path, "old": old_text, "new": new_text });
        let opts = args.get_or_undefined(3);
        if let Some(obj) = opts.as_object() {
            let all = obj.get(js_string!("all"), context)?;
            if !all.is_undefined() && !all.is_null() {
                call_args["all"] = json!(all.to_boolean());
            }
        }
        let bridge = get_bridge(context)?;
        bridge.enqueue("edit", call_args, OutputFormat::Edit, context)
    });

    let lb_obj = ObjectInitializer::new(context)
        .function(list_fn, js_string!("list"), 1)
        .function(read_fn, js_string!("read"), 2)
        .function(search_fn, js_string!("search"), 2)
        .function(create_fn, js_string!("create"), 2)
        .function(edit_fn, js_string!("edit"), 4)
        .build();

    context
        .register_global_property(js_string!("lb"), lb_obj, Attribute::READONLY)
        .map_err(classify_js_error)?;
    Ok(())
}

fn get_bridge(context: &Context) -> JsResult<BridgeHandle> {
    context
        .get_data::<BridgeHandle>()
        .cloned()
        .ok_or_else(|| JsNativeError::error().with_message("missing lb bridge").into())
}

fn require_string_arg(
    args: &[JsValue], idx: usize, sig: &str, context: &mut Context,
) -> JsResult<String> {
    let val = args.get_or_undefined(idx);
    if val.is_undefined() || val.is_null() {
        return Err(JsNativeError::typ()
            .with_message(format!("{sig}: missing required string argument at index {idx}"))
            .into());
    }
    Ok(val.to_string(context)?.to_std_string_escaped())
}

/// Parses Lockbook's `list` text output into structured `Entry[]` JSON objects.
pub(crate) fn parse_list_output(folder: &str, text: &str) -> Vec<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "(empty)" {
        return Vec::new();
    }
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
        return arr;
    }
    let base = normalize_folder(folder);
    let mut entries = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() || (line.starts_with('(') && line.ends_with(')')) {
            continue;
        }
        if let Some(name) = line.strip_suffix('/') {
            entries.push(json!({
                "name": name,
                "path": format!("{base}{name}/"),
                "kind": "folder"
            }));
        } else {
            entries.push(json!({
                "name": line,
                "path": format!("{base}{line}"),
                "kind": "note"
            }));
        }
    }
    entries
}

/// Parses Lockbook's `search` text output into structured `SearchHit[]` JSON objects.
pub(crate) fn parse_search_output(text: &str) -> Vec<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "no matches" {
        return Vec::new();
    }
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
        return arr;
    }
    let mut hits: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if line.starts_with("  ") {
            if let Some((_, snippet)) = hits.last_mut() {
                if !snippet.is_empty() {
                    snippet.push('\n');
                }
                snippet.push_str(line.trim());
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || (trimmed.starts_with('(') && trimmed.ends_with(')')) {
            continue;
        }
        if trimmed.starts_with('/') {
            hits.push((trimmed.to_string(), String::new()));
        }
    }
    hits.into_iter()
        .map(|(path, snippet)| json!({ "path": path, "snippet": snippet }))
        .collect()
}

fn normalize_folder(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_string();
    }
    let mut out = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    if !out.ends_with('/') {
        out.push('/');
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use lb_thread::Access;

    use super::*;
    use crate::tools::ToolFuture;

    #[derive(Clone)]
    struct MockVault {
        notes: Arc<std::sync::Mutex<BTreeMap<String, String>>>,
        read_delay: Duration,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        allowed_prefix: String,
    }

    impl MockVault {
        fn new(notes: Vec<(&str, &str)>, read_delay: Duration) -> Self {
            let map = notes
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            Self {
                notes: Arc::new(std::sync::Mutex::new(map)),
                read_delay,
                in_flight: Arc::new(AtomicUsize::new(0)),
                max_in_flight: Arc::new(AtomicUsize::new(0)),
                allowed_prefix: "/".to_string(),
            }
        }

        fn with_scope(mut self, prefix: &str) -> Self {
            self.allowed_prefix = prefix.to_string();
            self
        }

        fn execute(notes: &std::sync::Mutex<BTreeMap<String, String>>, call: &Call) -> ToolOutcome {
            match call.name.as_str() {
                "list" => {
                    let folder = normalize_folder(call.args["path"].as_str().unwrap_or("/"));
                    let map = notes.lock().unwrap();
                    let mut names = Vec::new();
                    for path in map.keys() {
                        if let Some(rest) = path.strip_prefix(&folder) {
                            if let Some((dir, _)) = rest.split_once('/') {
                                let entry = format!("{dir}/");
                                if !names.contains(&entry) {
                                    names.push(entry);
                                }
                            } else if !rest.is_empty() {
                                names.push(rest.to_string());
                            }
                        }
                    }
                    if names.is_empty() {
                        ToolOutcome::ok("(empty)")
                    } else {
                        ToolOutcome::ok(names.join("\n"))
                    }
                }
                "search" => {
                    let query = call.args["query"].as_str().unwrap_or("").to_lowercase();
                    let folder = call.args["folder"].as_str().map(normalize_folder);
                    let map = notes.lock().unwrap();
                    let words: Vec<&str> = query.split_whitespace().collect();
                    let mut out = Vec::new();
                    for (path, body) in map.iter() {
                        if let Some(ref f) = folder {
                            if !path.starts_with(f) {
                                continue;
                            }
                        }
                        let hay = format!("{path}\n{body}").to_lowercase();
                        if words.iter().all(|w| hay.contains(w)) {
                            let first_line = body.lines().next().unwrap_or("");
                            out.push(format!("{path}\n  {first_line}"));
                        }
                    }
                    if out.is_empty() {
                        ToolOutcome::ok("no matches")
                    } else {
                        ToolOutcome::ok(out.join("\n"))
                    }
                }
                "read" => {
                    let path = call.args["path"].as_str().unwrap_or("");
                    if path.contains("/.agent/") {
                        return ToolOutcome::Abort {
                            text: format!("walled dotfile access: {path}"),
                        };
                    }
                    let map = notes.lock().unwrap();
                    match map.get(path) {
                        Some(body) => ToolOutcome::ok(body.clone()),
                        None => ToolOutcome::err(format!("{path} does not exist")),
                    }
                }
                "create" => {
                    let path = call.args["path"].as_str().unwrap_or("").to_string();
                    let text = call.args["text"].as_str().unwrap_or("").to_string();
                    let mut map = notes.lock().unwrap();
                    if map.contains_key(&path) {
                        return ToolOutcome::err(format!("{path} already exists"));
                    }
                    map.insert(path.clone(), text);
                    ToolOutcome::ok(format!("created {path}"))
                }
                "edit" => {
                    let path = call.args["path"].as_str().unwrap_or("");
                    let old = call.args["old"].as_str().unwrap_or("");
                    let new = call.args["new"].as_str().unwrap_or("");
                    let all = call.args["all"].as_bool().unwrap_or(false);
                    let mut map = notes.lock().unwrap();
                    let Some(body) = map.get_mut(path) else {
                        return ToolOutcome::err(format!("{path} does not exist"));
                    };
                    if !body.contains(old) {
                        return ToolOutcome::err("old text not found");
                    }
                    *body = if all { body.replace(old, new) } else { body.replacen(old, new, 1) };
                    ToolOutcome::ok(format!("edited {path}"))
                }
                other => ToolOutcome::err(format!("unknown tool {other}")),
            }
        }
    }

    impl Tools for MockVault {
        fn schemas(&self) -> Vec<ToolSchema> {
            vec![tool_schema()]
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
                let out = Self::execute(&notes, &call);
                in_flight.fetch_sub(1, Ordering::SeqCst);
                out
            }))
        }

        fn call(&mut self, call: &Call) -> ToolOutcome {
            Self::execute(&self.notes, call)
        }

        fn wants(&mut self, call: &Call) -> Option<Wanted> {
            let path = call.args["path"]
                .as_str()
                .or_else(|| call.args["folder"].as_str())?;
            if path.starts_with(&self.allowed_prefix) || path.contains("/.agent/") {
                return None;
            }
            let write = matches!(call.name.as_str(), "create" | "edit");
            Some(Wanted {
                asks: format!("{} {path}", call.name),
                grants: vec![Access { path: path.to_string(), write }],
                folders: vec![Access { path: "/".to_string(), write }],
            })
        }
    }

    #[test]
    fn strips_typescript_annotations_and_interfaces() {
        let ts = r#"
            interface Metric { path: string; p99: number; }
            const items: Metric[] = [{ path: "/a.md", p99: 42 as number }];
            return items.map((m: Metric): number => m.p99)[0];
        "#;
        let js = strip_typescript(ts).unwrap();
        assert!(!js.contains("interface Metric"), "{js}");
        assert!(!js.contains("as number"), "{js}");
        assert!(js.contains("async function __lb_main__()"), "{js}");
    }

    #[tokio::test]
    async fn executes_typed_sdk_and_parallel_promise_all_fanout() {
        let mut notes = Vec::new();
        for i in 0..10 {
            notes.push((
                Box::leak(format!("/metrics/svc-{i}.md").into_boxed_str()) as &str,
                Box::leak(format!("tags: q4\nservice: svc-{i}\np99_ms: {}", 100 + i * 10).into_boxed_str())
                    as &str,
            ));
        }
        let mut vault = MockVault::new(notes, Duration::from_millis(40));
        let sandbox = Sandbox::default();

        let script = r#"
            interface NoteMetric { path: string; p99: number; }
            const hits = await lb.search("q4", "/metrics");
            const bodies: string[] = await Promise.all(hits.map((h) => lb.read(h.path)));
            const metrics: NoteMetric[] = bodies.map((body, idx) => {
                const m = body.match(/p99_ms:\s*(\d+)/);
                return { path: hits[idx].path, p99: m ? Number(m[1]) : 0 };
            });
            const avg = metrics.reduce((acc, x) => acc + x.p99, 0) / metrics.length;
            console.log(`computed avg=${avg}`);
            await lb.create("/metrics/summary.md", `# Q4 Latency\nAverage p99: ${avg}ms\n`);
            await lb.edit("/metrics/summary.md", "Average p99:", "Mean p99:");
            return { count: metrics.length, avg };
        "#;

        let started = Instant::now();
        let report = sandbox.run_async(&mut vault, script).await.unwrap();
        let wall = started.elapsed();

        assert_eq!(report.value, json!({ "count": 10, "avg": 145 }));
        assert_eq!(report.logs, vec!["computed avg=145"]);
        assert_eq!(report.stats.tool_calls, 13); // 1 search + 10 reads + 1 create + 1 edit
        assert_eq!(report.stats.parallel_batches, 1);
        assert_eq!(report.stats.max_parallelism, 10);
        assert_eq!(vault.max_in_flight.load(Ordering::SeqCst), 10);
        // 10 x 40ms parallel reads + 1 x 40ms search should take ~90-150ms, well below 440ms serial!
        assert!(
            wall < Duration::from_millis(260),
            "expected parallel fan-out << 440ms serial, took {wall:?}"
        );
        let summary = vault.notes.lock().unwrap().get("/metrics/summary.md").cloned().unwrap();
        assert_eq!(summary, "# Q4 Latency\nMean p99: 145ms\n");
    }

    #[tokio::test]
    async fn preserves_scope_wants_and_abort_boundaries() {
        let mut vault = MockVault::new(
            vec![
                ("/work/a.md", "allowed"),
                ("/private/secret.md", "top secret"),
            ],
            Duration::ZERO,
        )
        .with_scope("/work/");

        let sandbox = Sandbox::default();
        let script = r#"
            const ok = await lb.read("/work/a.md");
            let denied = "";
            try {
                await lb.read("/private/secret.md");
            } catch (e: any) {
                denied = String(e);
            }
            return { ok, denied };
        "#;
        let report = sandbox.run_async(&mut vault, script).await.unwrap();
        assert_eq!(report.value["ok"], "allowed");
        assert!(
            report.value["denied"]
                .as_str()
                .unwrap()
                .contains("Permission denied: read /private/secret.md")
        );
        assert_eq!(report.needs_access.len(), 1);
        assert_eq!(report.needs_access[0].asks, "read /private/secret.md");

        // Walled dotfile aborts the entire sandbox immediately.
        let abort_err = sandbox
            .run_async(&mut vault, r#"return await lb.read("/.agent/providers/anthropic.json");"#)
            .await
            .unwrap_err();
        assert!(matches!(abort_err, ScriptError::Aborted(ref s) if s.contains("walled dotfile")));
    }

    #[tokio::test]
    async fn kills_infinite_loops_recursion_memory_bombs_and_timeouts() {
        let mut vault = MockVault::new(vec![("/slow.md", "hello")], Duration::from_millis(200));
        let sandbox = Sandbox::new(SandboxLimits {
            loop_iteration_limit: 5_000,
            recursion_limit: 64,
            timeout: Duration::from_millis(60),
            max_alloc_bytes: 1024 * 64,
            ..Default::default()
        });

        let loop_err = sandbox
            .run_async(&mut vault, "while (true) {}")
            .await
            .unwrap_err();
        assert!(matches!(loop_err, ScriptError::LimitExceeded(_)), "{loop_err:?}");

        let rec_err = sandbox
            .run_async(&mut vault, "function boom(): number { return boom() + 1; } return boom();")
            .await
            .unwrap_err();
        assert!(matches!(rec_err, ScriptError::LimitExceeded(_)), "{rec_err:?}");

        let mem_err = sandbox
            .run_async(&mut vault, r#"return "x".repeat(1_000_000);"#)
            .await
            .unwrap_err();
        assert!(matches!(mem_err, ScriptError::LimitExceeded(_)), "{mem_err:?}");

        let buf_err = sandbox
            .run_async(&mut vault, "const b = new ArrayBuffer(1_000_000); return b.byteLength;")
            .await
            .unwrap_err();
        assert!(matches!(buf_err, ScriptError::LimitExceeded(_)), "{buf_err:?}");

        let timeout_err = sandbox
            .run_async(&mut vault, r#"return await lb.read("/slow.md");"#)
            .await
            .unwrap_err();
        assert!(matches!(timeout_err, ScriptError::Timeout(_)), "{timeout_err:?}");
    }

    #[tokio::test]
    async fn handles_unawaited_main_helpers_and_non_json_return_values() {
        let mut vault = MockVault::new(vec![("/home/a.md", "alpha")], Duration::ZERO);
        let sandbox = Sandbox::default();

        // 1. Trailing `main();` without `return await` is rewritten to `return await (main());`.
        let main_report = sandbox
            .run_async(
                &mut vault,
                r#"
                    async function main() {
                        const text = await lb.read("/home/a.md");
                        return { text };
                    }
                    main();
                "#,
            )
            .await
            .unwrap();
        assert_eq!(main_report.value, json!({ "text": "alpha" }));
        assert_eq!(main_report.stats.tool_calls, 1);

        // 2. Trailing async IIFE without `return await` also resolves cleanly.
        let iife_report = sandbox
            .run_async(
                &mut vault,
                r#"(async () => { return await lb.read("/home/a.md"); })();"#,
            )
            .await
            .unwrap();
        assert_eq!(iife_report.value, json!("alpha"));

        // 3. Uncalled `async function main()` that references `lb.` surfaces a clear runtime error.
        let uncalled_err = sandbox
            .run_async(
                &mut vault,
                r#"async function main() { return await lb.read("/home/a.md"); }"#,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(uncalled_err, ScriptError::Runtime(ref msg) if msg.contains("unawaited") || msg.contains("uncalled")),
            "{uncalled_err:?}"
        );

        // 4. Returning functions/undefined-valued properties never panics `boa_engine`.
        let fn_report = sandbox
            .run_async(&mut vault, "return () => 42;")
            .await
            .unwrap();
        assert_eq!(fn_report.value, Value::Null);

        let obj_report = sandbox
            .run_async(&mut vault, "return { ok: true, missing: undefined, fnVal: () => 1 };")
            .await
            .unwrap();
        assert_eq!(obj_report.value, json!({ "ok": true }));
    }
}
