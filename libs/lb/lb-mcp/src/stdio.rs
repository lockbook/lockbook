use std::io::{self, BufRead, Write};
use std::path::Path;

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::core_config::Config;
use serde_json::Value;

use crate::thread::ThreadMcp;
use crate::{Mcp, Scope};

#[derive(Clone, Debug)]
pub struct ServeArgs {
    pub data_dir: String,
    pub thread: Option<Uuid>,
    pub scope: Option<String>,
    pub read_only: bool,
}

/// Opens the Lockbook data directory with IPC notifications enabled (and no stdout logs) and
/// serves MCP JSON-RPC 2.0 over stdin/stdout until EOF.
pub fn run(args: ServeArgs) -> Result<(), String> {
    if args.thread.is_some() && args.scope.is_some() {
        return Err("--thread and --scope cannot be used together".into());
    }
    let dir = Path::new(&args.data_dir);
    if !dir.is_dir() {
        return Err(format!("Lockbook data directory does not exist: {}", args.data_dir));
    }
    if !dir.join("CoreV5").is_dir() {
        return Err(format!("not a Lockbook vault (missing CoreV5): {}", args.data_dir));
    }
    let config = Config {
        writeable_path: args.data_dir,
        logs: false,
        stdout_logs: false,
        colored_logs: false,
        background_work: false,
        read_only: false,
        ..Config::cli_config("mcp")
    };
    let lb = Lb::init(config).map_err(|err| format!("failed to open Lockbook vault: {err}"))?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(lb, args.thread, args.scope.as_deref(), args.read_only, stdin.lock(), stdout.lock())
}

pub fn serve<R: BufRead, W: Write>(
    lb: Lb, thread: Option<Uuid>, scope: Option<&str>, read_only: bool, reader: R, mut writer: W,
) -> Result<(), String> {
    if thread.is_some() && scope.is_some() {
        return Err("--thread and --scope cannot be used together".into());
    }
    match thread {
        Some(id) => {
            let mut handler = ThreadMcp::new(lb.clone(), id, read_only);
            serve_lines(reader, &mut writer, |msg| {
                lb.refresh();
                handler.handle(msg)
            })
        }
        None => {
            let root = scope.unwrap_or("/");
            let mut mcp = Mcp::new(lb.clone(), Scope::new(root)).with_read_only(read_only);
            serve_lines(reader, &mut writer, |msg| {
                lb.refresh();
                mcp.handle(msg)
            })
        }
    }
}

fn serve_lines<R: BufRead, W: Write>(
    reader: R, writer: &mut W, mut handle: impl FnMut(&Value) -> Option<Value>,
) -> Result<(), String> {
    for line in reader.lines() {
        let line = line.map_err(|err| format!("stdin read failed: {err}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if message.get("id").is_none_or(Value::is_null) {
            continue;
        }
        if let Some(reply) = handle(&message) {
            writeln!(writer, "{reply}").map_err(|err| format!("stdout write failed: {err}"))?;
            writer
                .flush()
                .map_err(|err| format!("stdout flush failed: {err}"))?;
        }
    }
    Ok(())
}
