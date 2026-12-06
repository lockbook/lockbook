use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use chrono::{Local, TimeZone};
use cli_rs::cli_error::{CliError, CliResult};
use lb_rs::Lb;
use lb_rs::io::documents::doc_log::DocOp;
use lb_rs::io::documents::document::Side;
use lb_rs::io::documents::history::{Change, DocHistory};
use lb_rs::model::file::File;

use crate::input::find_file;
use crate::{core, ensure_account_and_root};

async fn open(target: &str) -> CliResult<(Lb, File)> {
    let lb = core().await?;
    ensure_account_and_root(&lb).await?;
    let file = find_file(&lb, target).await?;
    Ok((lb, file))
}

async fn history(target: &str) -> CliResult<(File, DocHistory)> {
    let (lb, file) = open(target).await?;
    let history = lb.doc_history(file.id).await?;
    Ok((file, history))
}

fn when(ms: i64, format: &str) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|time| time.format(format).to_string())
        .unwrap_or_else(|| ms.to_string())
}

fn quote(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let short: String = text.chars().take(60).collect();
    if short.len() < text.len() { format!("{short:?}…") } else { format!("{short:?}") }
}

fn name_width(history: &DocHistory) -> usize {
    history
        .entries
        .iter()
        .map(|entry| entry.name.chars().count())
        .max()
        .unwrap_or(0)
}

#[tokio::main]
pub async fn show(target: String) -> CliResult<()> {
    let (file, history) = history(&target).await?;
    let entries = &history.entries;
    let Some((first, last)) = entries.first().zip(entries.last()) else {
        println!("{} has no v3 log on this device", file.name);
        return Ok(());
    };
    let snapshots = entries
        .iter()
        .filter(|entry| matches!(entry.change, Change::Snapshot { .. }))
        .count();
    let in_use = entries
        .iter()
        .rev()
        .find_map(|entry| match entry.change {
            Change::Snapshot { chunks, .. } => Some(chunks),
            Change::Diff { .. } => None,
        })
        .unwrap_or(0);
    let pushed = entries.iter().filter(|entry| entry.pushed).count();
    let mut authors: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries {
        *authors.entry(&entry.name).or_default() += 1;
    }
    let authors: Vec<String> = authors
        .iter()
        .map(|(name, count)| format!("{name} {count}"))
        .collect();

    println!("{}  {}", file.name, file.id);
    println!("content   {} bytes in {} lines", history.content.len(), history.blame().len());
    println!(
        "entries   {} at positions {} to {}: {snapshots} snapshots, {} diffs",
        entries.len(),
        first.seq,
        last.seq,
        entries.len() - snapshots
    );
    println!("pushed    {pushed}, not pushed {}", entries.len() - pushed);
    println!("authors   {}", authors.join(", "));
    println!(
        "on disk   {} chunks, {in_use} used by the latest snapshot; log {} bytes in {} transactions",
        history.chunks_on_disk,
        history.log_bytes,
        history.journal.len()
    );
    if history.problems.is_empty() {
        println!(
            "checks    {} signatures, their order and {} content hmacs agree",
            entries.len(),
            history.hmacs_checked
        );
        return Ok(());
    }
    for problem in &history.problems {
        println!("problem   {problem}");
    }
    Err(CliError::from(format!("{} problems found", history.problems.len())))
}

#[tokio::main]
pub async fn log(patch: bool, target: String) -> CliResult<()> {
    let (_, history) = history(&target).await?;
    let width = name_width(&history);
    for entry in history.entries.iter().rev() {
        let state = if entry.pushed { "pushed" } else { "local" };
        let change = match &entry.change {
            Change::Snapshot { len, chunks, fold } => {
                let same = if *fold { ", same content" } else { "" };
                format!("snapshot  {len} bytes in {chunks} chunks{same}")
            }
            Change::Diff { edits } => {
                let added: usize = edits.iter().map(|edit| edit.inserted.len()).sum();
                let removed: usize = edits.iter().map(|edit| edit.removed.len()).sum();
                let at = edits
                    .first()
                    .map(|edit| format!(" at {}", edit.at))
                    .unwrap_or_default();
                format!("diff      +{added} -{removed}{at}")
            }
        };
        println!(
            "{:>6}  {state:<6}  {:<width$}  {}  {change}",
            entry.seq,
            entry.name,
            when(entry.signed_at, "%Y-%m-%d %H:%M:%S")
        );
        let Change::Diff { edits } = &entry.change else { continue };
        if !patch {
            continue;
        }
        for edit in edits {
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
    let (_, history) = history(&target).await?;
    let width = name_width(&history);
    for (index, line) in history.blame() {
        let entry = &history.entries[index];
        let text = String::from_utf8_lossy(&history.content[line]);
        println!(
            "{:>6}  {:<width$}  {}  {} {}",
            entry.seq,
            entry.name,
            when(entry.signed_at, "%Y-%m-%d %H:%M"),
            if entry.pushed { ' ' } else { '*' },
            text.trim_end_matches('\n')
        );
    }
    Ok(())
}

#[tokio::main]
pub async fn journal(target: String) -> CliResult<()> {
    let (_, history) = history(&target).await?;
    for (at, ops) in &history.journal {
        let mut runs: Vec<(String, u64, u64)> = vec![];
        for (side, op) in ops {
            let side = if *side == Side::Base { "base" } else { "local" };
            let (label, seq) = match op {
                DocOp::SnapshotWritten(snapshot) => (format!("{side} snapshot"), snapshot.seq),
                DocOp::DiffWritten(diff) => (format!("{side} diff"), diff.seq),
                DocOp::Trimmed { through: u64::MAX } => (format!("{side} trim all"), 0),
                DocOp::Trimmed { through } => (format!("{side} trim through"), *through),
            };
            match runs.last_mut() {
                Some((last, _, end)) if *last == label && *end + 1 == seq => *end = seq,
                _ => runs.push((label, seq, seq)),
            }
        }
        let runs: Vec<String> = runs
            .iter()
            .map(|(label, start, end)| match (start, end) {
                (0, 0) => label.clone(),
                _ if start == end => format!("{label} {start}"),
                _ => format!("{label} {start} to {end}"),
            })
            .collect();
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
        lb.safe_write_diff(file.id, hmac, &content, None).await?;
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
