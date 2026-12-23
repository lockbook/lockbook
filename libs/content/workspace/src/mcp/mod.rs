#[cfg(not(target_family = "wasm"))]
mod codemode;
#[cfg(not(target_family = "wasm"))]
pub mod http;
mod scope;
mod text;
mod tools;

#[cfg(test)]
mod tests;

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use serde_json::{Value, json};

use scope::folder;
pub use scope::normalize;
pub use scope::{Grant, Scope};
use tools::{Answer, Tools, schema, str_arg};
pub use tools::{ATTACH_MAX_BYTES, INSTRUCTIONS, Outcome, ToolSchema};

const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

// A read-only connection supplies its allowlist per request. The same workspace
// can also serve a writable connection without changing either one's policy.
type ReadOnly = Option<fn(&str, &Value) -> bool>;

#[derive(Clone, Debug, PartialEq)]
pub struct Wants {
    pub asks: String,
    pub grants: Vec<Grant>,
    pub folders: Vec<Grant>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub path: String,
    pub reason: String,
    pub write: bool,
}

/// Lockbook's MCP server for one agent: the note tools, the folders the agent
/// can reach, and what it has asked the user for. `handle` answers one
/// JSON-RPC message from a harness; `call` runs one tool directly, for
/// Lockbook's own agent.
pub struct Mcp {
    /// The note tools (search, read, list, edit, create, move, delete, attach)
    /// and the scope they enforce.
    tools: Tools,
    /// The thread this server works for, so the agent can be told which
    /// conversation it is in. `None` when it serves no thread.
    thread: Option<Uuid>,
    /// Access given through `grant`, kept so `rescope` can add it back when
    /// the scope is rebuilt.
    grants: Vec<Grant>,
    /// The latest `request_access` call the user hasn't answered.
    asked: Option<Ask>,
    /// Why the last tool call stopped the turn, until `aborted` takes it.
    aborted: Option<String>,
}

impl Mcp {
    pub fn new(lb: Lb, scope: Scope) -> Self {
        Self {
            tools: Tools::new(lb, scope),
            thread: None,
            grants: Vec::new(),
            asked: None,
            aborted: None,
        }
    }

    pub fn with_thread(mut self, thread: Uuid) -> Self {
        self.thread = Some(thread);
        self.tools.set_thread(Some(thread));
        self
    }

    /// Confines host-filesystem `attach` reads to `roots`. By default no host
    /// roots are configured, which excludes `attach` from `schemas()` and
    /// refuses any `attach` call.
    pub fn with_host_roots(mut self, roots: Vec<std::path::PathBuf>) -> Self {
        self.tools.set_host_roots(roots);
        self
    }

    /// Explicitly disables `attach` by clearing all allowed host roots.
    pub fn without_attach(mut self) -> Self {
        self.tools.set_host_roots(Vec::new());
        self
    }

    /// Updates the allowed host roots for `attach`.
    pub fn set_host_roots(&mut self, roots: Vec<std::path::PathBuf>) {
        self.tools.set_host_roots(roots);
    }

    pub fn scope(&self) -> &Scope {
        self.tools.scope()
    }

    pub fn rescope(&mut self, scope: Scope) {
        let scope = if self.grants.is_empty() {
            scope
        } else {
            self.grants.iter().fold(scope, Scope::with_grant)
        };
        self.tools.set_scope(scope);
    }

    pub fn guidance(&self) -> Vec<(String, String)> {
        self.tools.instructions()
    }

    pub fn bytes(&mut self, path: &str) -> Result<Vec<u8>, String> {
        self.tools.bytes(path)
    }

    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    pub fn grant(&mut self, grant: Grant) {
        let grant = Grant { path: normalize(&grant.path), write: grant.write };
        self.tools
            .set_scope(self.tools.scope().clone().with_grant(&grant));
        self.grants.push(grant);
    }

    pub fn asked(&self) -> Option<&Ask> {
        self.asked.as_ref()
    }

    pub fn answer(&mut self, allow: bool) -> Option<String> {
        let Ask { path, write, .. } = self.asked.take()?;
        if !allow {
            return Some(format!("the user did not give access to {path}"));
        }
        let how = if write { "read and write in" } else { "read" };
        let told = format!("the user let you {how} {path}");
        self.grant(Grant { path, write });
        Some(told)
    }

    pub fn aborted(&mut self) -> Option<String> {
        self.aborted.take()
    }

    pub fn schemas(&self) -> Vec<ToolSchema> {
        let mut schemas = tools::schemas();
        if !self.tools.attach_enabled() {
            schemas.retain(|s| s.name != "attach");
        }
        #[cfg(not(target_family = "wasm"))]
        {
            schemas.retain(|s| !matches!(s.name.as_str(), "search" | "read" | "list" | "edit" | "create"));
            schemas.insert(0, codemode::schema());
        }
        schemas.push(schema(
            "request_access",
            "Request access to a folder or note outside the folders you can work in, or write access to one you can only read. You don't need this before every call: calling a tool on a path outside your folders prompts the user automatically. Use it to ask in advance and give your reason. The user may take a while to answer, so after calling it, end your turn and wait.",
            json!({
                "path": { "type": "string", "description": "absolute path of the folder or note you want access to; it can be a note that doesn't exist yet if you want to create it" },
                "reason": { "type": "string", "description": "what you need it for, shown to the user" },
                "write": { "type": "boolean", "description": "ask to write there as well as read" },
            }),
            &["path", "reason"],
        ));
        schemas
    }

    pub fn call(&mut self, name: &str, args: &Value) -> Outcome {
        self.call_with_structured(name, args, None).0
    }

    fn call_with_structured(
        &mut self, name: &str, args: &Value, #[allow(unused_variables)] read_only: ReadOnly,
    ) -> (Outcome, Option<Value>) {
        let (outcome, structured) = match name {
            "request_access" => (
                self.request_access(args)
                    .map_or_else(|refused| refused, Outcome::ok),
                None,
            ),
            #[cfg(not(target_family = "wasm"))]
            other if codemode::is_run_script(other) => {
                codemode::run_script(&mut self.tools, args, read_only)
            }
            _ => (self.tools.call(name, args), None),
        };
        if let Outcome::Abort { text } = &outcome {
            self.aborted = Some(text.clone());
        }
        (outcome, structured)
    }

    fn request_access(&mut self, args: &Value) -> Answer {
        let raw = str_arg(args, "path");
        let reason = str_arg(args, "reason");
        let write = args.get("write").and_then(Value::as_bool).unwrap_or(false);
        if raw.trim().is_empty() {
            return Err(Outcome::err("request_access needs a path"));
        }
        if reason.trim().is_empty() {
            return Err(Outcome::err("request_access needs a reason to show the user"));
        }
        let path = normalize(raw.trim());
        let scope = self.tools.scope();
        let there = match scope.walled(&path) {
            true => None,
            false => Some(self.tools.file_at(&path)?),
        };
        let path = match there {
            Some(Some(file)) if file.is_folder() => folder(&path),
            Some(Some(_)) => path,
            Some(None) if write && !path.ends_with('/') => path,
            _ => return Err(format!("{path} does not exist").into()),
        };
        if scope.writable(&path) || (!write && scope.allowed(&path)) {
            return Err(format!("you can already work in {path}").into());
        }
        let how = if write { "read and write in" } else { "read" };
        let told = format!("asked the user to let you {how} {path}; stop and wait for them");
        self.asked = Some(Ask { path, reason, write });
        Ok(told)
    }

    pub fn wants(&self, message: &Value) -> Option<Wants> {
        if message.get("method")?.as_str()? != "tools/call" {
            return None;
        }
        let params = message.get("params")?;
        let name = params.get("name")?.as_str()?;
        self.wants_call(name, params.get("arguments").unwrap_or(&Value::Null))
    }

    pub fn wants_call(&self, name: &str, args: &Value) -> Option<Wants> {
        self.tools.wants(name, args)
    }

    /// Whether an MCP tool name is read-only and safe to run concurrently with
    /// other read-only calls.
    pub fn is_read_only_tool(name: &str) -> bool {
        matches!(name, "read" | "list" | "search")
    }

    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        self.handle_with(message, None)
    }

    pub(crate) fn handle_with(&mut self, message: &Value, read_only: ReadOnly) -> Option<Value> {
        let id = message.get("id").filter(|id| !id.is_null())?.clone();
        let method = message.get("method").and_then(Value::as_str)?;
        let params = message.get("params").unwrap_or(&Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(params, read_only.is_some())),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.listed(read_only) })),
            "tools/call" => self.called(params, read_only),
            other => Err((METHOD_NOT_FOUND, format!("no method named {other}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        })
    }

    fn initialize(&self, params: &Value, read_only: bool) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let protocol = asked
            .filter(|v| PROTOCOLS.contains(v))
            .unwrap_or(PROTOCOLS[0]);
        json!({
            "protocolVersion": protocol,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "lockbook", "version": env!("CARGO_PKG_VERSION") },
            "instructions": self.instructions(read_only),
        })
    }

    pub fn whereabouts(&self) -> Option<String> {
        let id = self.thread?;
        let path = self.tools.path_of(id)?;
        Some(format!(
            "This conversation is the Lockbook thread {path}. Its link is lb://{id}. The link \
             keeps working when the thread is moved or renamed, so use it when you refer to this \
             thread."
        ))
    }

    fn instructions(&self, read_only: bool) -> String {
        let folders = self.scope().writable_paths().join(", ");
        let mut out = format!(
            "These tools work in the user's Lockbook, a vault of notes. You can work in {folders}. \
             If you call a tool on a path anywhere else, the user is asked to allow it, and the \
             call waits for their answer."
        );
        if read_only {
            out.push_str(
                " Lockbook is read only. You can list, search, and read notes via run_script (lb.create and lb.edit are disabled) and request read access.",
            );
        }
        if let Some(whereabouts) = self.whereabouts() {
            out.push_str(&format!(" {whereabouts}"));
        }
        for (path, text) in self.tools.instructions() {
            out.push_str(&format!("\n\n{path}:\n{text}"));
        }
        out
    }

    fn listed(&self, read_only: ReadOnly) -> Vec<Value> {
        self.schemas()
            .into_iter()
            .filter(|s| read_only.is_none_or(|allowed| allowed(&s.name, &Value::Null)))
            .map(|mut s| {
                if read_only.is_some() && s.name == "request_access" {
                    s.description =
                        "Ask the user for read access to another folder or note.".into();
                    s.parameters["properties"]["write"] =
                        json!({"type": "boolean", "const": false});
                }
                #[cfg(not(target_family = "wasm"))]
                if read_only.is_some() && codemode::is_run_script(&s.name) {
                    s.description.push_str(
                        "\n\nNote: This connection is read-only; lb.create and lb.edit are disabled.",
                    );
                }
                let mut tool = json!({
                    "name": s.name,
                    "description": s.description,
                    "inputSchema": s.parameters,
                });
                if let Some(output_schema) = s.output_schema {
                    tool["outputSchema"] = output_schema;
                }
                tool
            })
            .collect()
    }

    fn called(&mut self, params: &Value, read_only: ReadOnly) -> Result<Value, (i64, String)> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "tools/call needs a name".into()));
        };
        let args = params.get("arguments").unwrap_or(&Value::Null);
        if let Some(allowed) = read_only {
            if !allowed(name, args) {
                return Err((
                    INVALID_PARAMS,
                    format!("{name} is not allowed on a read-only connection"),
                ));
            }
        }
        let (result, structured) = if self.scope() == &Scope::default() {
            (Outcome::err("The Lockbook workspace no longer has access to this folder."), None)
        } else {
            self.call_with_structured(name, args, read_only)
        };
        let (text, ok) = match result {
            Outcome::Done { text, ok } => (text, ok),
            Outcome::Abort { text } => (text, false),
        };
        let mut out = json!({ "content": [{ "type": "text", "text": text }], "isError": !ok });
        if let Some(structured) = structured {
            out["structuredContent"] = structured;
        }
        Ok(out)
    }
}
