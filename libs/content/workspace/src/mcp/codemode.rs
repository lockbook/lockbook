use lb_chat::codemode::{Sandbox, ScriptError, ScriptReport, TOOL_NAME};
use lb_chat::{Call, ToolFuture, ToolOutcome, ToolSchema, Tools as ChatTools};
use lb_thread::{Access, Wanted};
use serde_json::{Value, json};

use super::scope::folder;
use super::tools::Tools;
use super::{Mcp, Outcome, ReadOnly};

pub(super) fn schema() -> super::ToolSchema {
    let base = lb_chat::codemode::tool_schema();
    super::ToolSchema {
        name: base.name,
        description: format!(
            "Prefer `run_script` whenever reading or searching more than 2 notes, aggregating data, \
             or combining search + read + edit in one round-trip; use single atomic tools only for \
             quick single-note lookups or edits.\n\n{}",
            base.description
        ),
        parameters: base.parameters,
        output_schema: Some(lb_chat::codemode::output_schema()),
    }
}

pub(super) fn is_run_script(name: &str) -> bool {
    name == TOOL_NAME
}

pub(super) fn run_script(
    tools: &mut Tools, args: &Value, read_only: ReadOnly,
) -> (Outcome, Option<Value>) {
    let Some(code) = args.get("code").and_then(Value::as_str) else {
        return (Outcome::err("run_script requires a `code` string argument"), None);
    };
    let sandbox = Sandbox::default();
    let mut adapter = McpCodeModeAdapter { tools, read_only };
    match run_blocking(&sandbox, &mut adapter, code) {
        Ok(report) => {
            let mut structured = json!({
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
                structured["needs_access"] = json!(hints);
            }
            let text = structured.to_string();
            (Outcome::ok(text), Some(structured))
        }
        Err(ScriptError::Aborted(text)) => (Outcome::Abort { text }, None),
        Err(err) => (Outcome::err(err.to_string()), None),
    }
}

fn run_blocking(
    sandbox: &Sandbox, adapter: &mut McpCodeModeAdapter<'_>, code: &str,
) -> Result<ScriptReport, ScriptError> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(sandbox.run_async(adapter, code)))
        }
        Ok(_) => std::thread::scope(|scope| {
            scope
                .spawn(|| sandbox.run(adapter, code))
                .join()
                .unwrap_or_else(|_| Err(ScriptError::Runtime("sandbox thread panicked".into())))
        }),
        Err(_) => sandbox.run(adapter, code),
    }
}

/// Executes blocking `lb_rs::blocking::Lb` work off any Tokio runtime thread.
///
/// `lb_rs::blocking::Lb` internally drives its own `tokio::runtime::Runtime` via
/// `block_on`, which panics if invoked on a thread carrying a Tokio runtime guard
/// (including `spawn_blocking` threads).
fn off_tokio<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|scope| scope.spawn(f).join().expect("vault worker thread panicked"))
    } else {
        f()
    }
}

struct McpCodeModeAdapter<'a> {
    tools: &'a mut Tools,
    read_only: ReadOnly,
}

impl ChatTools for McpCodeModeAdapter<'_> {
    fn schemas(&self) -> Vec<ToolSchema> {
        vec![lb_chat::codemode::tool_schema()]
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        let tools = &mut *self.tools;
        let read_only = self.read_only;
        off_tokio(|| run_vault_call(tools, call, read_only))
    }

    fn is_concurrent_safe(&self, call: &Call) -> bool {
        Mcp::is_read_only_tool(&call.name)
    }

    fn call_async(&mut self, call: &Call) -> Option<ToolFuture> {
        if !self.is_concurrent_safe(call) {
            return None;
        }
        let mut snapshot = self.tools.snapshot();
        let read_only = self.read_only;
        let call = call.clone();
        // Dispatch onto Rayon's warm worker pool (which carries no Tokio runtime guard)
        // so `lb_rs::blocking::Lb` calls run concurrently across cores without panicking.
        Some(Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rayon::spawn(move || {
                let outcome = run_vault_call(&mut snapshot, &call, read_only);
                let _ = tx.send(outcome);
            });
            rx.await
                .unwrap_or_else(|_| ToolOutcome::err("tool task cancelled"))
        }))
    }

    fn wants(&mut self, call: &Call) -> Option<Wanted> {
        if let Some(allowed) = self.read_only {
            if !allowed(&call.name, &call.args) {
                return None;
            }
        }
        let tools = &*self.tools;
        off_tokio(|| tools.wants(&call.name, &call.args)).map(|w| Wanted {
            asks: w.asks,
            grants: w
                .grants
                .into_iter()
                .map(|g| Access { path: g.path, write: g.write })
                .collect(),
            folders: w
                .folders
                .into_iter()
                .map(|g| Access { path: g.path, write: g.write })
                .collect(),
        })
    }
}

fn run_vault_call(tools: &mut Tools, call: &Call, read_only: ReadOnly) -> ToolOutcome {
    if let Some(allowed) = read_only {
        if !allowed(&call.name, &call.args) {
            return ToolOutcome::err(format!(
                "{} is not allowed on a read-only connection",
                call.name
            ));
        }
    }
    if call.name == "list" {
        return list_as_json(tools, &call.args);
    }
    match tools.call(&call.name, &call.args) {
        Outcome::Done { text, ok } => ToolOutcome::Done { text, ok },
        Outcome::Abort { text } => ToolOutcome::Abort { text },
    }
}

/// Resolves the actual listed folder (including default `working_dir` and `lb://` links)
/// and returns structured JSON entries so `lb.list()` always yields accurate vault paths.
fn list_as_json(tools: &mut Tools, args: &Value) -> ToolOutcome {
    let raw = args.get("path").and_then(Value::as_str).unwrap_or("").trim();
    let base = if raw.is_empty() {
        tools.scope().working_dir().map(str::to_string)
    } else {
        tools.target(raw).ok().map(|p| folder(&p))
    };
    match tools.call("list", args) {
        Outcome::Abort { text } => ToolOutcome::Abort { text },
        Outcome::Done { text, ok: false } => ToolOutcome::Done { text, ok: false },
        Outcome::Done { text, ok: true } => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "(empty)" {
                return ToolOutcome::ok("[]");
            }
            let Some(base) = base else {
                return ToolOutcome::ok(text);
            };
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
                        "kind": "folder",
                    }));
                } else {
                    entries.push(json!({
                        "name": line,
                        "path": format!("{base}{line}"),
                        "kind": "note",
                    }));
                }
            }
            ToolOutcome::ok(Value::Array(entries).to_string())
        }
    }
}
