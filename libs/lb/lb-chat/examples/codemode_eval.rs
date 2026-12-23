//! Empirical benchmark and live LLM evaluation comparing:
//! 1. Classic Multi-Tool calling (`list`, `read`, `search`, `create`, `edit`)
//! 2. Single-Tool TypeScript Code Mode (`run_script` backed by `oxc` + `boa_engine`)
//!
//! Run offline micro-benchmarks + protocol analysis:
//!   cargo run --release -p lb-chat --features codemode --example codemode_eval
//!
//! Run WITH live OpenAI-compatible LLM evaluation (e.g. mac-studio Ollama):
//!   cargo run --release -p lb-chat --features codemode --example codemode_eval -- \
//!     --live --url http://100.87.66.32:11434/v1/chat/completions --model qwen3.8:27b

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lb_chat::codemode::{
    self, Sandbox, SandboxLimits, ScriptError, strip_typescript,
};
use lb_chat::{Call, ToolOutcome, ToolSchema, Tools};
use lb_thread::{Access, Wanted};
use serde_json::{Value, json};

/// Synthetic 30-note vault:
/// - 10 target notes: tagged `q4` AND mentioning `latency` with explicit `p99_ms`
/// - 10 decoy notes: tagged `q4` (budget, hiring, OKRs — NO latency metrics)
/// - 10 decoy notes: tagged `q3` mentioning `latency` (historical — must be excluded!)
const TARGET_P99S: [f64; 10] = [92.0, 118.0, 134.0, 141.0, 148.0, 155.0, 162.0, 171.0, 181.0, 174.0];
const EXPECTED_COUNT: usize = 10;
const EXPECTED_AVG: f64 = 147.6; // sum = 1476.0 / 10
const SUMMARY_PATH: &str = "/reports/q4-latency-summary.md";

#[derive(Clone)]
struct EvalVault {
    notes: Arc<Mutex<BTreeMap<String, String>>>,
    io_delay: Duration,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
    total_reads: Arc<AtomicUsize>,
}

impl EvalVault {
    fn synthetic_30_notes(io_delay: Duration) -> Self {
        let mut map = BTreeMap::new();
        let services = [
            "auth-gateway",
            "sync-engine",
            "search-indexer",
            "blob-store",
            "billing-api",
            "push-relay",
            "share-service",
            "thread-host",
            "media-proxy",
            "edge-router",
        ];

        for (i, (svc, p99)) in services.iter().zip(TARGET_P99S.iter()).enumerate() {
            let path = format!("/engineering/q4/{svc}-perf.md");
            let body = format!(
                "# {svc} Performance Review\n\
                 tags: q4, engineering, reliability\n\
                 quarter: Q4 2026\n\
                 owner: team-{}\n\n\
                 ## Latency Summary\n\
                 During Q4 load testing we tracked tail latency under peak traffic.\n\
                 - p50_ms: {:.1}\n\
                 - p95_ms: {:.1}\n\
                 - p99_ms: {:.1}\n\n\
                 ## Notes\n\
                 Observed minor queueing spikes during cross-region sync bursts. Caching hot \
                 metadata reduced steady-state CPU by 14% while keeping error budgets green. \
                 Follow-up action items include connection pool tuning, adaptive hedging on read \
                 replicas, and structured telemetry histograms across every regional POP.\n",
                (i % 3) + 1,
                p99 * 0.35,
                p99 * 0.78,
                p99
            );
            map.insert(path, body);
        }

        // 10 Q4 decoys (tagged q4, NO latency)
        for i in 0..10 {
            let path = format!("/planning/q4/plan-{i:02}.md");
            let body = format!(
                "# Q4 Planning Memo #{i}\n\
                 tags: q4, planning, okr\n\
                 quarter: Q4 2026\n\n\
                 ## Priorities\n\
                 Focus areas include onboarding flow polish, customer interviews, design system \
                 token alignment, and annual budget sign-off with finance stakeholders.\n\
                 Headcount target: {} engineers. No runtime performance telemetry in this doc.\n",
                4 + i
            );
            map.insert(path, body);
        }

        // 10 Q3 decoys (mention latency + p99_ms, tagged q3 — NOT q4!)
        for (i, svc) in services.iter().enumerate() {
            let path = format!("/engineering/q3/{svc}-retro.md");
            let body = format!(
                "# {svc} Q3 Retrospective\n\
                 tags: q3, engineering, archived\n\
                 quarter: Q3 2026\n\n\
                 ## Historical Latency\n\
                 Legacy Q3 latency baseline before the October rewrite.\n\
                 - p99_ms: {:.1}\n\
                 Archived for reference only.\n",
                310.0 + (i as f64) * 19.0
            );
            map.insert(path, body);
        }

        Self {
            notes: Arc::new(Mutex::new(map)),
            io_delay,
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: Arc::new(AtomicUsize::new(0)),
            total_reads: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn classic_schemas() -> Vec<ToolSchema> {
        vec![
            ToolSchema {
                name: "list".into(),
                description: "List a folder's notes and subfolders, one level deep.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "absolute folder path (defaults to /)" }
                    }
                }),
            },
            ToolSchema {
                name: "search".into(),
                description: "Find notes by words in their names or contents. Every word must appear. Returns paths with snippets.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "words to look for" },
                        "folder": { "type": "string", "description": "optional folder to search within" }
                    },
                    "required": ["query"]
                }),
            },
            ToolSchema {
                name: "read".into(),
                description: "Read a note by its absolute path.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "absolute path of the note" },
                        "section": { "type": "string", "description": "optional heading to read under" },
                        "line": { "type": "integer", "description": "optional line to read from" }
                    },
                    "required": ["path"]
                }),
            },
            ToolSchema {
                name: "create".into(),
                description: "Create a note at an absolute path with optional text.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "absolute path for the new note" },
                        "text": { "type": "string", "description": "initial markdown contents" }
                    },
                    "required": ["path"]
                }),
            },
            ToolSchema {
                name: "edit".into(),
                description: "Replace exact text in a note.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "old": { "type": "string" },
                        "new": { "type": "string" },
                        "all": { "type": "boolean" }
                    },
                    "required": ["path", "old", "new"]
                }),
            },
        ]
    }

    fn execute_sync(
        notes: &Mutex<BTreeMap<String, String>>, reads: &AtomicUsize, call: &Call,
    ) -> ToolOutcome {
        match call.name.as_str() {
            "list" => {
                let raw = call.args["path"].as_str().unwrap_or("/");
                let folder = normalize_folder(raw);
                let map = notes.lock().unwrap();
                let mut entries = Vec::new();
                for path in map.keys() {
                    if let Some(rest) = path.strip_prefix(&folder) {
                        if let Some((dir, _)) = rest.split_once('/') {
                            let d = format!("{dir}/");
                            if !entries.contains(&d) {
                                entries.push(d);
                            }
                        } else if !rest.is_empty() {
                            entries.push(rest.to_string());
                        }
                    }
                }
                entries.sort();
                if entries.is_empty() {
                    ToolOutcome::ok("(empty)")
                } else {
                    ToolOutcome::ok(entries.join("\n"))
                }
            }
            "search" => {
                let query = call.args["query"].as_str().unwrap_or("").to_lowercase();
                let folder = call.args["folder"].as_str().map(normalize_folder);
                let words: Vec<&str> = query.split_whitespace().collect();
                if words.is_empty() {
                    return ToolOutcome::err("search needs a query");
                }
                let map = notes.lock().unwrap();
                let mut hits = Vec::new();
                for (path, body) in map.iter() {
                    if let Some(ref f) = folder {
                        if !path.starts_with(f) {
                            continue;
                        }
                    }
                    let hay = format!("{path}\n{body}").to_lowercase();
                    if words.iter().all(|w| hay.contains(w)) {
                        let snippet = body.lines().take(2).collect::<Vec<_>>().join(" | ");
                        hits.push(format!("{path}\n  {snippet}"));
                    }
                }
                if hits.is_empty() {
                    ToolOutcome::ok("no matches")
                } else {
                    ToolOutcome::ok(hits.join("\n"))
                }
            }
            "read" => {
                reads.fetch_add(1, Ordering::SeqCst);
                let path = call.args["path"].as_str().unwrap_or("");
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
            other => ToolOutcome::err(format!("no tool named {other}")),
        }
    }

    fn summary_note(&self) -> Option<String> {
        self.notes.lock().unwrap().get(SUMMARY_PATH).cloned()
    }
}

impl Tools for EvalVault {
    fn schemas(&self) -> Vec<ToolSchema> {
        Self::classic_schemas()
    }

    fn is_concurrent_safe(&self, call: &Call) -> bool {
        matches!(call.name.as_str(), "read" | "list" | "search")
    }

    fn call_async(&mut self, call: &Call) -> Option<lb_chat::ToolFuture> {
        if !self.is_concurrent_safe(call) {
            return None;
        }
        let notes = self.notes.clone();
        let reads = self.total_reads.clone();
        let call = call.clone();
        let delay = self.io_delay;
        let in_flight = self.in_flight.clone();
        let max_in_flight = self.max_in_flight.clone();
        Some(Box::pin(async move {
            let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            max_in_flight.fetch_max(cur, Ordering::SeqCst);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let out = Self::execute_sync(&notes, &reads, &call);
            in_flight.fetch_sub(1, Ordering::SeqCst);
            out
        }))
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        if !self.io_delay.is_zero() {
            std::thread::sleep(self.io_delay);
        }
        Self::execute_sync(&self.notes, &self.total_reads, call)
    }

    fn wants(&mut self, call: &Call) -> Option<Wanted> {
        let path = call.args["path"].as_str()?;
        if path.starts_with("/private/") {
            return Some(Wanted {
                asks: format!("{} {path}", call.name),
                grants: vec![Access { path: path.to_string(), write: false }],
                folders: vec![Access { path: "/private/".to_string(), write: false }],
            });
        }
        None
    }
}

fn normalize_folder(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_string();
    }
    let mut s = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

fn percentile(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

const BENCH_TS_SCRIPT: &str = r###"
interface Metric {
  path: string;
  p99: number;
}

const hits = await lb.search("q4 latency");
const docs: string[] = await Promise.all(hits.map((h) => lb.read(h.path)));

const metrics: Metric[] = [];
for (let i = 0; i < hits.length; i++) {
  const body = docs[i];
  if (!/tags:.*\bq4\b/i.test(body)) continue;
  const m = body.match(/p99_ms:\s*([\d.]+)/);
  if (m) {
    metrics.push({ path: hits[i].path, p99: Number(m[1]) });
  }
}

const sum = metrics.reduce((acc, item) => acc + item.p99, 0);
const avg = Math.round((sum / metrics.length) * 10) / 10;
const summary = [
  "# Q4 Latency Summary",
  "",
  `- Matching notes: ${metrics.length}`,
  `- Average p99 latency: ${avg} ms`,
  "",
  "## Breakdown",
  ...metrics.map((m) => `- ${m.path}: ${m.p99} ms`),
].join("\n");

await lb.create("/reports/q4-latency-summary.md", summary);
return { count: metrics.length, average_p99_ms: avg, summary_path: "/reports/q4-latency-summary.md" };
"###;

async fn run_micro_benchmarks() {
    println!("========================================================================");
    println!("1. PURE-RUST RUNTIME MICRO-BENCHMARKS (oxc_transformer + boa_engine)");
    println!("========================================================================");

    let sandbox = Sandbox::default();
    let iters = 25usize;
    let mut strip_samples = Vec::with_capacity(iters);
    let mut cold_samples = Vec::with_capacity(iters);
    let mut eval_samples = Vec::with_capacity(iters);
    let mut total_samples = Vec::with_capacity(iters);

    // Warm up allocator / caches once.
    {
        let mut vault = EvalVault::synthetic_30_notes(Duration::ZERO);
        let rep = sandbox.run_async(&mut vault, BENCH_TS_SCRIPT).await.unwrap();
        assert_eq!(rep.value["count"], EXPECTED_COUNT);
        assert_eq!(rep.value["average_p99_ms"], EXPECTED_AVG);
    }

    for _ in 0..iters {
        let mut vault = EvalVault::synthetic_30_notes(Duration::ZERO);
        let rep = sandbox.run_async(&mut vault, BENCH_TS_SCRIPT).await.unwrap();
        strip_samples.push(rep.stats.strip_us);
        cold_samples.push(rep.stats.cold_start_us);
        eval_samples.push(rep.stats.eval_us);
        total_samples.push(rep.stats.total_us);
    }

    strip_samples.sort_unstable();
    cold_samples.sort_unstable();
    eval_samples.sort_unstable();
    total_samples.sort_unstable();

    println!(
        "10-note parallel Promise.all + regex + average + create (N={iters}, 0ms in-memory vault):"
    );
    println!(
        "  TS strip (oxc):          median = {:>6} us | p95 = {:>6} us",
        percentile(&strip_samples, 0.50),
        percentile(&strip_samples, 0.95)
    );
    println!(
        "  Boa cold-start + SDK:    median = {:>6} us | p95 = {:>6} us",
        percentile(&cold_samples, 0.50),
        percentile(&cold_samples, 0.95)
    );
    println!(
        "  JS eval + 12 tool calls: median = {:>6} us | p95 = {:>6} us",
        percentile(&eval_samples, 0.50),
        percentile(&eval_samples, 0.95)
    );
    println!(
        "  End-to-end total:        median = {:>6} us | p95 = {:>6} us ({:.2} ms)",
        percentile(&total_samples, 0.50),
        percentile(&total_samples, 0.95),
        percentile(&total_samples, 0.50) as f64 / 1000.0
    );

    // Parallel Promise.all vs 10 sequential reads under realistic 15ms vault I/O latency.
    let io_ms = 15u64;
    let mut par_vault = EvalVault::synthetic_30_notes(Duration::from_millis(io_ms));
    let par_start = Instant::now();
    let par_rep = sandbox
        .run_async(&mut par_vault, BENCH_TS_SCRIPT)
        .await
        .unwrap();
    let par_wall_ms = par_start.elapsed().as_secs_f64() * 1000.0;

    let mut seq_vault = EvalVault::synthetic_30_notes(Duration::from_millis(io_ms));
    let seq_start = Instant::now();
    let search_out = seq_vault.call(&Call {
        id: "s0".into(),
        name: "search".into(),
        args: json!({ "query": "q4 latency" }),
        echo: None,
    });
    let ToolOutcome::Done { text: search_txt, ok: true } = search_out else {
        panic!("search failed");
    };
    let hit_paths: Vec<String> = search_txt
        .lines()
        .filter(|l| l.starts_with('/'))
        .map(|l| l.trim().to_string())
        .collect();
    for (i, path) in hit_paths.iter().enumerate() {
        let _ = seq_vault.call(&Call {
            id: format!("r{i}"),
            name: "read".into(),
            args: json!({ "path": path }),
            echo: None,
        });
    }
    let _ = seq_vault.call(&Call {
        id: "c0".into(),
        name: "create".into(),
        args: json!({ "path": SUMMARY_PATH, "text": "summary" }),
        echo: None,
    });
    let seq_wall_ms = seq_start.elapsed().as_secs_f64() * 1000.0;

    println!("\n10-note workflow with {io_ms}ms per-note decrypt/IO latency:");
    println!(
        "  Code Mode Promise.all:   {par_wall_ms:>6.1} ms (max_in_flight = {}, batches = {})",
        par_vault.max_in_flight.load(Ordering::SeqCst),
        par_rep.stats.parallel_batches
    );
    println!("  10 sequential tool calls:{seq_wall_ms:>6.1} ms (max_in_flight = 1)");
    println!("  Local IO speedup:        {:>6.2}x", seq_wall_ms / par_wall_ms);

    // Verify deterministic safety traps.
    println!("\nSafety & Resource Limit Traps:");
    let mut trap_vault = EvalVault::synthetic_30_notes(Duration::from_millis(250));
    let strict = Sandbox::new(SandboxLimits {
        loop_iteration_limit: 100_000,
        recursion_limit: 128,
        timeout: Duration::from_millis(60),
        max_alloc_bytes: 1024 * 1024,
        ..Default::default()
    });

    let t0 = Instant::now();
    let e_loop = strict.run_async(&mut trap_vault, "while (true) {}").await.unwrap_err();
    println!("  Infinite loop:   {:?} in {} us", e_loop, t0.elapsed().as_micros());

    let t0 = Instant::now();
    let e_mem = strict
        .run_async(&mut trap_vault, r#"return "a".repeat(50_000_000);"#)
        .await
        .unwrap_err();
    println!("  String OOM bomb: {:?} in {} us", e_mem, t0.elapsed().as_micros());

    let t0 = Instant::now();
    let e_buf = strict
        .run_async(&mut trap_vault, "return new ArrayBuffer(50_000_000).byteLength;")
        .await
        .unwrap_err();
    println!("  Buffer OOM bomb: {:?} in {} us", e_buf, t0.elapsed().as_micros());

    let t0 = Instant::now();
    let e_to = strict
        .run_async(&mut trap_vault, r#"return await lb.read("/engineering/q4/auth-gateway-perf.md");"#)
        .await
        .unwrap_err();
    println!("  60ms timeout:    {:?} in {} ms", e_to, t0.elapsed().as_millis());
    assert!(matches!(e_loop, ScriptError::LimitExceeded(_)));
    assert!(matches!(e_mem, ScriptError::LimitExceeded(_)));
    assert!(matches!(e_buf, ScriptError::LimitExceeded(_)));
    assert!(matches!(e_to, ScriptError::Timeout(_)));

    // Confirm pure-Rust TS strip error reporting.
    assert!(strip_typescript("const x: = ;").is_err());
}

fn approx_tokens(bytes: usize) -> usize {
    bytes.div_ceil(4)
}

fn run_protocol_math() {
    println!("\n========================================================================");
    println!("2. PROTOCOL TOKEN & LATENCY MODEL (30-Note Vault Q4 Latency Task)");
    println!("========================================================================");

    let mut vault = EvalVault::synthetic_30_notes(Duration::ZERO);
    let classic_schemas_bytes: usize = EvalVault::classic_schemas()
        .iter()
        .map(|s| s.name.len() + s.description.len() + s.parameters.to_string().len())
        .sum();
    let codemode_schema = codemode::tool_schema();
    let codemode_schema_bytes = codemode_schema.name.len()
        + codemode_schema.description.len()
        + codemode_schema.parameters.to_string().len();

    let ToolOutcome::Done { text: search_result, .. } = vault.call(&Call {
        id: "s".into(),
        name: "search".into(),
        args: json!({ "query": "q4 latency" }),
        echo: None,
    }) else {
        panic!();
    };
    let hit_paths: Vec<String> = search_result
        .lines()
        .filter(|l| l.starts_with('/'))
        .map(|l| l.trim().to_string())
        .collect();
    let note_bodies_bytes: usize = hit_paths
        .iter()
        .map(|p| match vault.call(&Call {
            id: "r".into(),
            name: "read".into(),
            args: json!({ "path": p }),
            echo: None,
        }) {
            ToolOutcome::Done { text, .. } => text.len(),
            _ => 0,
        })
        .sum();

    let codemode_result_bytes = json!({
        "count": EXPECTED_COUNT,
        "average_p99_ms": EXPECTED_AVG,
        "summary_path": SUMMARY_PATH
    })
    .to_string()
    .len();

    let classic_intermediate_bytes = search_result.len() + note_bodies_bytes;
    let prompt_overhead_bytes = 600; // system prompt + user question

    // Mode A: Classic Sequential (1 search + 10 reads + 1 create + 1 final = 13 turns)
    // Mode B: Classic Parallel Batching (1 search + 1 batch of 10 reads + 1 create + 1 final = 4 turns)
    // Mode C: Code Mode Single Tool (1 run_script + 1 final = 2 turns)
    let classic_seq_turns = 13usize;
    let classic_par_turns = 4usize;
    let codemode_turns = 2usize;

    let classic_seq_out_toks = 40 + 10 * 28 + 160 + 80; // tool calls + create payload + final answer
    let classic_par_out_toks = 40 + 260 + 160 + 80;
    let codemode_out_toks = approx_tokens(BENCH_TS_SCRIPT.len()) + 65;

    // Cumulative input tokens across all turns (uncached & cached prefix).
    let base_classic_toks = approx_tokens(prompt_overhead_bytes + classic_schemas_bytes);
    let base_codemode_toks = approx_tokens(prompt_overhead_bytes + codemode_schema_bytes);
    let search_toks = approx_tokens(search_result.len());
    let all_notes_toks = approx_tokens(note_bodies_bytes);
    let cm_res_toks = approx_tokens(codemode_result_bytes);

    let classic_par_input_total = base_classic_toks * 4
        + search_toks * 3
        + all_notes_toks * 2
        + 40 * 3
        + 260 * 2
        + 160;
    let codemode_input_total =
        base_codemode_toks * 2 + approx_tokens(BENCH_TS_SCRIPT.len()) + cm_res_toks;

    println!(
        "Schema size:        Classic (5 tools) = {} B (~{} tok) | Code Mode (1 tool + .d.ts) = {} B (~{} tok)",
        classic_schemas_bytes,
        approx_tokens(classic_schemas_bytes),
        codemode_schema_bytes,
        approx_tokens(codemode_schema_bytes)
    );
    println!(
        "Intermediate data:  Classic sends {} B (~{} tok) of note text to LLM | Code Mode sends {} B (~{} tok) JSON result ({:.1}x reduction)",
        classic_intermediate_bytes,
        approx_tokens(classic_intermediate_bytes),
        codemode_result_bytes,
        cm_res_toks,
        classic_intermediate_bytes as f64 / codemode_result_bytes as f64
    );
    println!(
        "Total tokens:       Classic (parallel) ~{} in / {} out | Code Mode ~{} in / {} out ({:.2}x fewer input tokens)",
        classic_par_input_total,
        classic_par_out_toks,
        codemode_input_total,
        codemode_out_toks,
        classic_par_input_total as f64 / codemode_input_total as f64
    );

    for (label, ttft_ms, tok_per_sec) in [
        ("Ultrafast (Cerebras/Flash: 150ms TTFT, 400 tok/s)", 150.0, 400.0),
        ("Frontier  (Sonnet/GPT-5.4: 800ms TTFT,  80 tok/s)", 800.0, 80.0),
    ] {
        let local_io_seq = 12.0 * 15.0; // 12 vault calls @ 15ms
        let local_io_par = 3.0 * 15.0; // search + parallel reads + create
        let local_io_cm = 3.0 * 15.0 + 3.5; // + ~3.5ms Rust sandbox overhead

        let t_seq = classic_seq_turns as f64 * ttft_ms
            + (classic_seq_out_toks as f64 / tok_per_sec) * 1000.0
            + local_io_seq;
        let t_par = classic_par_turns as f64 * ttft_ms
            + (classic_par_out_toks as f64 / tok_per_sec) * 1000.0
            + local_io_par;
        let t_cm = codemode_turns as f64 * ttft_ms
            + (codemode_out_toks as f64 / tok_per_sec) * 1000.0
            + local_io_cm;

        println!("\n  {label}:");
        println!("    Classic Sequential (13 turns): {:>7.0} ms", t_seq);
        println!("    Classic Parallel   ( 4 turns): {:>7.0} ms", t_par);
        println!(
            "    Code Mode TS       ( 2 turns): {:>7.0} ms  ({:.2}x vs parallel, {:.2}x vs sequential)",
            t_cm,
            t_par / t_cm,
            t_seq / t_cm
        );
    }
}

#[derive(Debug)]
struct LiveRunMetrics {
    mode: &'static str,
    turns: usize,
    tool_calls: usize,
    prompt_tokens: u64,
    completion_tokens: u64,
    wall_ms: u64,
    sandbox_us: u64,
    accurate: bool,
    final_answer: String,
    summary_created: Option<String>,
}

fn openai_tools_json(schemas: &[ToolSchema]) -> Vec<Value> {
    schemas
        .iter()
        .map(|s| {
            json!({
                "type": "function",
                "function": {
                    "name": s.name,
                    "description": s.description,
                    "parameters": s.parameters,
                }
            })
        })
        .collect()
}

fn check_accuracy(summary: Option<&str>, answer: &str) -> bool {
    let combined = format!("{}\n{}", summary.unwrap_or(""), answer);
    let has_avg = combined.contains("147.6") || combined.contains("147.60");
    let has_count = combined.contains("10");
    let created = summary.is_some();
    created && has_avg && has_count
}

async fn run_live_mode(
    client: &reqwest::Client, url: &str, model: &str, code_mode: bool,
) -> Result<LiveRunMetrics, String> {
    let mut vault = EvalVault::synthetic_30_notes(Duration::from_millis(5));
    let sandbox = Sandbox::default();
    let schemas = if code_mode {
        vec![codemode::tool_schema()]
    } else {
        EvalVault::classic_schemas()
    };
    let tools_json = openai_tools_json(&schemas);

    let system = if code_mode {
        "You are Lockbook's vault assistant. You have a single tool `run_script` that runs async \
         TypeScript against the `lb` SDK. Prefer solving the entire multi-step task inside ONE \
         clean TypeScript script using `await lb.search(...)`, `await Promise.all(...)` for \
         parallel note reads, regex/math in TypeScript, and `await lb.create(...)` to write the \
         output note. Return a concise JSON object with the computed result."
    } else {
        "You are Lockbook's vault assistant. Use the vault tools (`search`, `list`, `read`, \
         `create`, `edit`) to answer the user's request accurately. You may invoke multiple \
         read-only tools in parallel in a single turn."
    };

    let task = format!(
        "Find all notes tagged `q4` (ignore `q3` notes!) that mention latency and report a `p99_ms` \
         value. Compute the exact count and exact arithmetic mean of `p99_ms` across those matching \
         Q4 notes (rounded to 1 decimal place), write a markdown summary note at `{SUMMARY_PATH}` \
         listing the count, average p99, and per-note breakdown, and then reply briefly with the \
         count and average."
    );

    let mut messages = vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": task }),
    ];

    let started = Instant::now();
    let mut turns = 0usize;
    let mut tool_calls_total = 0usize;
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut sandbox_us = 0u64;
    let mut final_answer = String::new();

    for _step in 0..16 {
        turns += 1;
        let payload = json!({
            "model": model,
            "messages": messages,
            "tools": tools_json,
            "temperature": 0.0,
            "stream": false,
        });
        let resp = client
            .post(url)
            .json(&payload)
            .timeout(Duration::from_secs(180))
            .send()
            .await
            .map_err(|e| format!("LLM request failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("LLM returned {status}: {text}"));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("invalid JSON from LLM: {e}"))?;
        if let Some(usage) = body.get("usage") {
            prompt_tokens += usage["prompt_tokens"].as_u64().unwrap_or(0);
            completion_tokens += usage["completion_tokens"].as_u64().unwrap_or(0);
        }

        let msg = body["choices"][0]["message"].clone();
        let content = msg["content"].as_str().unwrap_or("").to_string();
        let tool_calls = msg["tool_calls"].as_array().cloned().unwrap_or_default();
        messages.push(msg);

        if tool_calls.is_empty() {
            final_answer = content;
            break;
        }

        // Execute tool calls (parallel batching for classic read-only calls, or sandbox for run_script).
        let mut parsed_calls = Vec::new();
        for (i, tc) in tool_calls.iter().enumerate() {
            let id = tc["id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{turns}_{i}"));
            let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
            let args = match &tc["function"]["arguments"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
                other => other.clone(),
            };
            parsed_calls.push((id, name, args));
        }

        if code_mode {
            for (id, name, args) in parsed_calls {
                tool_calls_total += 1;
                let result_text = if name == codemode::TOOL_NAME {
                    let code = args["code"].as_str().unwrap_or("");
                    match sandbox.run_async(&mut vault, code).await {
                        Ok(rep) => {
                            sandbox_us += rep.stats.total_us;
                            json!({
                                "value": rep.value,
                                "logs": rep.logs,
                                "stats": rep.stats,
                            })
                            .to_string()
                        }
                        Err(err) => json!({ "error": err.to_string() }).to_string(),
                    }
                } else {
                    format!("error: unknown tool {name}")
                };
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": result_text,
                }));
            }
        } else {
            // Classic mode: run contiguous read-only calls concurrently via call_async!
            let mut futs = Vec::new();
            let mut results: Vec<Option<(String, String)>> = vec![None; parsed_calls.len()];
            for (idx, (id, name, args)) in parsed_calls.into_iter().enumerate() {
                tool_calls_total += 1;
                let call = Call { id: id.clone(), name, args, echo: None };
                if vault.is_concurrent_safe(&call) {
                    if let Some(fut) = vault.call_async(&call) {
                        futs.push((idx, id, tokio::spawn(fut)));
                        continue;
                    }
                }
                let out = match vault.call(&call) {
                    ToolOutcome::Done { text, ok } => {
                        if ok { text } else { format!("Error: {text}") }
                    }
                    ToolOutcome::Abort { text } => format!("Aborted: {text}"),
                };
                results[idx] = Some((id, out));
            }
            for (idx, id, handle) in futs {
                let outcome = handle.await.unwrap_or_else(|e| ToolOutcome::err(e.to_string()));
                let out = match outcome {
                    ToolOutcome::Done { text, ok } => {
                        if ok { text } else { format!("Error: {text}") }
                    }
                    ToolOutcome::Abort { text } => format!("Aborted: {text}"),
                };
                results[idx] = Some((id, out));
            }
            for item in results.into_iter().flatten() {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": item.0,
                    "content": item.1,
                }));
            }
        }
    }

    let wall_ms = started.elapsed().as_millis() as u64;
    let summary_created = vault.summary_note();
    let accurate = check_accuracy(summary_created.as_deref(), &final_answer);

    Ok(LiveRunMetrics {
        mode: if code_mode { "Code Mode (TS)" } else { "Classic Multi-Tool" },
        turns,
        tool_calls: tool_calls_total,
        prompt_tokens,
        completion_tokens,
        wall_ms,
        sandbox_us,
        accurate,
        final_answer,
        summary_created,
    })
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let live = args.iter().any(|a| a == "--live");
    let url = args
        .windows(2)
        .find(|w| w[0] == "--url")
        .map(|w| w[1].clone())
        .or_else(|| std::env::var("CODEMODE_LLM_URL").ok())
        .unwrap_or_else(|| "http://100.87.66.32:11434/v1/chat/completions".to_string());
    let model = args
        .windows(2)
        .find(|w| w[0] == "--model")
        .map(|w| w[1].clone())
        .or_else(|| std::env::var("CODEMODE_LLM_MODEL").ok())
        .unwrap_or_else(|| "qwen3.8:27b".to_string());

    run_micro_benchmarks().await;
    run_protocol_math();

    if live {
        println!("\n========================================================================");
        println!("3. LIVE LLM EVALUATION ({model} @ {url})");
        println!("========================================================================");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        match run_live_mode(&client, &url, &model, false).await {
            Ok(classic) => {
                println!(
                    "  {:<20} | turns={:<2} | tool_calls={:<2} | prompt_tok={:<6} | comp_tok={:<5} | wall={:>6} ms | accurate={}",
                    classic.mode,
                    classic.turns,
                    classic.tool_calls,
                    classic.prompt_tokens,
                    classic.completion_tokens,
                    classic.wall_ms,
                    classic.accurate
                );
                match run_live_mode(&client, &url, &model, true).await {
                    Ok(cm) => {
                        println!(
                            "  {:<20} | turns={:<2} | tool_calls={:<2} | prompt_tok={:<6} | comp_tok={:<5} | wall={:>6} ms | sandbox={:>5} us | accurate={}",
                            cm.mode,
                            cm.turns,
                            cm.tool_calls,
                            cm.prompt_tokens,
                            cm.completion_tokens,
                            cm.wall_ms,
                            cm.sandbox_us,
                            cm.accurate
                        );
                        println!("\n  Live Comparison Summary:");
                        if cm.wall_ms > 0 {
                            println!(
                                "    Wall-clock speedup:   {:.2}x ({} ms -> {} ms)",
                                classic.wall_ms as f64 / cm.wall_ms as f64,
                                classic.wall_ms,
                                cm.wall_ms
                            );
                        }
                        if cm.prompt_tokens > 0 {
                            println!(
                                "    Prompt token savings: {:.2}x ({} -> {} tokens)",
                                classic.prompt_tokens as f64 / cm.prompt_tokens as f64,
                                classic.prompt_tokens,
                                cm.prompt_tokens
                            );
                        }
                        println!(
                            "    Turn reduction:       {} -> {} turns",
                            classic.turns, cm.turns
                        );
                        println!(
                            "\n  Classic answer snippet: {}",
                            classic.final_answer.lines().take(3).collect::<Vec<_>>().join(" ")
                        );
                        println!(
                            "  CodeMode answer snippet: {}",
                            cm.final_answer.lines().take(3).collect::<Vec<_>>().join(" ")
                        );
                        if let Some(ref note) = cm.summary_created {
                            println!(
                                "  CodeMode summary note ({} bytes):\n{}",
                                note.len(),
                                note.lines().take(6).collect::<Vec<_>>().join("\n")
                            );
                        }
                    }
                    Err(e) => eprintln!("  Code Mode live run failed: {e}"),
                }
            }
            Err(e) => eprintln!("  Classic live run failed: {e}"),
        }
    }
}
