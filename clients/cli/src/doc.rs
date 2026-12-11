use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use chrono::{Local, TimeZone};
use cli_rs::cli_error::{CliError, CliResult};
use lb_rs::Lb;
use lb_rs::io::documents::doc_log::LogOp;
use lb_rs::io::documents::history::DocHistory;
use lb_rs::model::file::File;

use crate::input::find_file;
use crate::{core, ensure_account_and_root};

async fn open(target: &str) -> CliResult<(Lb, File)> {
    let lb = core().await?;
    ensure_account_and_root(&lb).await?;
    let file = find_file(&lb, target).await?;
    Ok((lb, file))
}

async fn history(target: &str) -> CliResult<(File, DocHistory, usize)> {
    let (lb, file) = open(target).await?;
    let history = lb.doc_history(file.id).await?;
    let names = history.entries.iter().map(|at| at.name.chars().count());
    let width = names.max().unwrap_or(0);
    Ok((file, history, width))
}

fn when(ms: i64, format: &str) -> String {
    let time = Local.timestamp_millis_opt(ms).single();
    time.map_or(ms.to_string(), |time| time.format(format).to_string())
}

fn quote(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let short: String = text.chars().take(60).collect();
    if short.len() < text.len() { format!("{short:?}…") } else { format!("{short:?}") }
}

#[tokio::main]
pub async fn show(target: String) -> CliResult<()> {
    let (file, history, _) = history(&target).await?;
    let entries = &history.entries;
    let Some((first, last)) = entries.first().zip(entries.last()) else {
        println!("{} has no v3 log on this device", file.name);
        return Ok(());
    };
    let snapshots: Vec<_> = entries.iter().filter(|at| at.entry.is_snapshot()).collect();
    let in_use = snapshots.last().map_or(0, |at| at.entry.chunks().len());
    let pushed = entries.iter().filter(|at| at.pushed).count();
    let mut authors: BTreeMap<&str, usize> = BTreeMap::new();
    for at in entries {
        *authors.entry(&at.name).or_default() += 1;
    }
    let authors = authors
        .iter()
        .map(|(name, count)| format!("{name} {count}"));

    let (count, snapshots, lines) = (entries.len(), snapshots.len(), history.blame().len());
    let (from, to, diffs) = (first.entry.seq, last.entry.seq, count - snapshots);
    let (chunks, log, txs) = (history.chunks_on_disk, history.log_bytes, history.journal.len());
    println!("{}  {}", file.name, file.id);
    println!("content   {} bytes in {lines} lines", history.content.len());
    println!("entries   {count} at positions {from} to {to}: {snapshots} snapshots, {diffs} diffs");
    println!("pushed    {pushed}, not pushed {}", count - pushed);
    println!("authors   {}", authors.collect::<Vec<_>>().join(", "));
    println!(
        "on disk   {chunks} chunks, {in_use} used by the latest snapshot; log {log} bytes in {txs} transactions"
    );
    if history.problems.is_empty() {
        let hmacs = history.hmacs_checked;
        println!("checks    {count} signatures, their order and {hmacs} content hmacs agree");
        return Ok(());
    }
    for problem in &history.problems {
        println!("problem   {problem}");
    }
    Err(CliError::from(format!("{} problems found", history.problems.len())))
}

#[tokio::main]
pub async fn log(patch: bool, target: String) -> CliResult<()> {
    let (_, history, width) = history(&target).await?;
    for at in history.entries.iter().rev() {
        let state = if at.pushed { "pushed" } else { "local" };
        let change = if at.entry.is_snapshot() {
            let chunks = at.entry.chunks();
            let len: usize = chunks.iter().map(|chunk| chunk.len).sum();
            let same = if at.fold { ", same content" } else { "" };
            format!("snapshot  {len} bytes in {} chunks{same}", chunks.len())
        } else {
            let added: usize = at.edits.iter().map(|edit| edit.inserted.len()).sum();
            let removed: usize = at.edits.iter().map(|edit| edit.removed.len()).sum();
            let first = at.edits.first().map(|edit| format!(" at {}", edit.at));
            format!("diff      +{added} -{removed}{}", first.unwrap_or_default())
        };
        let time = when(at.entry.version.timestamped_value.timestamp, "%Y-%m-%d %H:%M:%S");
        println!("{:>6}  {state:<6}  {:<width$}  {time}  {change}", at.entry.seq, at.name);
        for edit in at.edits.iter().filter(|_| patch) {
            let mut line = format!("{:>8}at {}", "", edit.at);
            if !edit.removed.is_empty() {
                line += &format!("  -{}", quote(&edit.removed));
            }
            if !edit.inserted.is_empty() {
                line += &format!("  +{}", quote(&edit.inserted));
            }
            println!("{line}");
        }
    }
    Ok(())
}

#[tokio::main]
pub async fn blame(target: String) -> CliResult<()> {
    let (_, history, width) = history(&target).await?;
    for (index, line) in history.blame() {
        let at = &history.entries[index];
        let text = String::from_utf8_lossy(&history.content[line]);
        let time = when(at.entry.version.timestamped_value.timestamp, "%Y-%m-%d %H:%M");
        let (mark, text) = (if at.pushed { ' ' } else { '*' }, text.trim_end_matches('\n'));
        println!("{:>6}  {:<width$}  {time}  {mark} {text}", at.entry.seq, at.name);
    }
    Ok(())
}

#[tokio::main]
pub async fn journal(target: String) -> CliResult<()> {
    let (_, history, _) = history(&target).await?;
    for (at, ops) in &history.journal {
        let mut runs: Vec<(&str, u64, u64)> = vec![];
        for op in ops {
            let (label, seq) = match op {
                LogOp::Base(entry) if entry.is_snapshot() => ("base snapshot", entry.seq),
                LogOp::Base(entry) => ("base diff", entry.seq),
                LogOp::Local(entry) if entry.is_snapshot() => ("local snapshot", entry.seq),
                LogOp::Local(entry) => ("local diff", entry.seq),
                LogOp::Trim { through: u64::MAX } => ("local trim all", 0),
                LogOp::Trim { through } => ("local trim through", *through),
                LogOp::Requires(_) => ("requires version", 0),
            };
            match runs.last_mut() {
                Some((last, _, end)) if *last == label && *end + 1 == seq => *end = seq,
                _ => runs.push((label, seq, seq)),
            }
        }
        let text = |(label, start, end): &(&str, u64, u64)| match (start, end) {
            (0, 0) => label.to_string(),
            _ if start == end => format!("{label} {start}"),
            _ => format!("{label} {start} to {end}"),
        };
        let runs: Vec<String> = runs.iter().map(text).collect();
        println!("{}  {}", when(*at as i64, "%Y-%m-%d %H:%M:%S%.3f"), runs.join(", "));
    }
    Ok(())
}

#[tokio::main]
pub async fn write(snapshot: bool, target: String) -> CliResult<()> {
    let (lb, file) = open(&target).await?;
    let mut content = vec![];
    io::stdin().lock().read_to_end(&mut content)?;
    if snapshot {
        lb.write_snapshot_v3(file.id, content).await?;
    } else {
        let (hmac, _) = lb.read_doc_v3(file.id).await?;
        lb.safe_write_diff_v3(file.id, hmac, &content, None).await?;
    }
    Ok(())
}

#[tokio::main]
pub async fn sync(target: String) -> CliResult<()> {
    let (lb, file) = open(&target).await?;
    lb.sync_doc_v3(file.id).await?;
    Ok(())
}

#[tokio::main]
pub async fn cat(target: String) -> CliResult<()> {
    let (lb, file) = open(&target).await?;
    let (_, content) = lb.read_doc_v3(file.id).await?;
    let mut out = io::stdout().lock();
    match out.write_all(&content).and_then(|()| out.flush()) {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}
