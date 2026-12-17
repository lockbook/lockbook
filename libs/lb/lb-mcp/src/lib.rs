mod scope;
#[cfg(not(target_family = "wasm"))]
pub mod stdio;
mod text;
pub mod thread;
mod tools;

#[cfg(test)]
mod tests;

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use serde_json::{Value, json};

use scope::folder;
pub use scope::normalize;
pub use scope::{Grant, Scope};
pub use thread::ThreadMcp;
use tools::{Answer, Tools, schema, str_arg};
pub use tools::{INSTRUCTIONS, Outcome, ToolSchema};

/// Whether `name` is one of Lockbook's own MCP tools.
pub fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "search" | "read" | "list" | "edit" | "create" | "move" | "delete" | "request_access"
    )
}

/// Whether a Lockbook MCP tool call is permitted in read-only mode.
pub fn allowed_read_only(tool: &str, args: &Value) -> bool {
    match tool {
        "read" | "list" | "search" => true,
        "request_access" => args.get("write").is_none_or(|write| write == false),
        _ => false,
    }
}

/// Extracts a Lockbook file UUID from an `lb://<id>` or `https://.../open/<id>` link.
pub fn link_id(url: &str) -> Option<Uuid> {
    let url = url.split(['#', '?']).next()?;
    let id = match strip_prefix_ci(url, "lb://") {
        Some(id) => id,
        None => {
            let rest =
                strip_prefix_ci(url, "https://").or_else(|| strip_prefix_ci(url, "http://"))?;
            rest.split_once('/')?.1.strip_prefix("open/")?
        }
    };
    Uuid::parse_str(id.trim_end_matches('/')).ok()
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

pub const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub path: String,
    pub reason: String,
    pub write: bool,
}

pub struct Mcp {
    tools: Tools,
    grants: Vec<Grant>,
    asked: Option<Ask>,
    aborted: Option<String>,
    read_only: bool,
}

impl Mcp {
    pub fn new(lb: Lb, scope: Scope) -> Self {
        Self {
            tools: Tools::new(lb, scope),
            grants: Vec::new(),
            asked: None,
            aborted: None,
            read_only: false,
        }
    }

    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn scope(&self) -> &Scope {
        self.tools.scope()
    }

    pub fn rescope(&mut self, scope: Scope) {
        let scope = self.grants.iter().fold(scope, Scope::with_grant);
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

    pub fn schemas() -> Vec<ToolSchema> {
        let mut schemas = tools::schemas();
        schemas.push(schema(
            "request_access",
            "Ask the user to let you into a folder outside the ones you can work in, or to let you write where you can only read. The user answers in their own time; stop and wait for them.",
            json!({
                "path": { "type": "string", "description": "absolute path of the folder, or of one note" },
                "reason": { "type": "string", "description": "what you need it for, shown to the user" },
                "write": { "type": "boolean", "description": "ask to write there as well as read" },
            }),
            &["path", "reason"],
        ));
        schemas
    }

    pub fn call(&mut self, name: &str, args: &Value) -> Outcome {
        if self.read_only && !allowed_read_only(name, args) {
            return Outcome::err(
                "Lockbook is read only. Ask the user to change permissions before writing.",
            );
        }
        let outcome = match name {
            "request_access" => self
                .request_access(args)
                .map_or_else(|refused| refused, Outcome::ok),
            _ => self.tools.call(name, args),
        };
        if let Outcome::Abort { text } = &outcome {
            self.aborted = Some(text.clone());
        }
        outcome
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
        let exists = !scope.walled(&path) && !scope.hidden(&path);
        let Some(file) = self.tools.file_at(&path)?.filter(|_| exists) else {
            return Err(format!("{path} does not exist").into());
        };
        let path = if file.is_folder() { folder(&path) } else { path };
        if scope.writable(&path) || (!write && scope.allowed(&path)) {
            return Err(format!("you can already work in {path}").into());
        }
        let how = if write { "read and write in" } else { "read" };
        let told = format!("asked the user to let you {how} {path}; stop and wait for them");
        self.asked = Some(Ask { path, reason, write });
        Ok(told)
    }

    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").filter(|id| !id.is_null())?.clone();
        let method = message.get("method").and_then(Value::as_str)?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.listed() })),
            "tools/call" => self.called(&params),
            other => Err((METHOD_NOT_FOUND, format!("no method named {other}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let protocol = asked
            .filter(|v| PROTOCOLS.contains(v))
            .unwrap_or(PROTOCOLS[0]);
        json!({
            "protocolVersion": protocol,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "lockbook", "version": env!("CARGO_PKG_VERSION") },
            "instructions": self.instructions(),
        })
    }

    fn instructions(&self) -> String {
        let folders = self.scope().folders().join(", ");
        let mut out = format!(
            "These tools work in the user's Lockbook, a vault of notes. You can work in {folders}."
        );
        if self.read_only {
            out.push_str(
                " Lockbook is read only; you can list, search, read, and request read access.",
            );
        }
        for (path, text) in self.tools.instructions() {
            out.push_str(&format!("\n\n{path}:\n{text}"));
        }
        out
    }

    fn listed(&self) -> Vec<Value> {
        let empty = json!({});
        Self::schemas()
            .into_iter()
            .filter(|s| !self.read_only || allowed_read_only(&s.name, &empty))
            .map(|s| json!({ "name": s.name, "description": s.description, "inputSchema": s.parameters }))
            .collect()
    }

    fn called(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "tools/call needs a name".into()));
        };
        let none = json!({});
        let args = params.get("arguments").unwrap_or(&none);
        let (text, ok) = match self.call(name, args) {
            Outcome::Done { text, ok } => (text, ok),
            Outcome::Abort { text } => (text, false),
        };
        Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": !ok }))
    }
}
