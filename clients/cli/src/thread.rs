//! Threads: a Claude Code session kept as a `.thread` document others can follow. Its messages
//! run on the device that began it; anyone else continues by forking.

use crate::input::find_file;
use crate::{core, ensure_account_and_root};
use cli_rs::cli_error::{CliError, CliResult};
use colored::Colorize;
use lb_rs::model::thread::{Line, Outcome};
use lb_rs::{Lb, Uuid};
use lb_thread::render::{self, Item};
use lb_thread::{Event, Options};
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

#[tokio::main]
pub async fn send(
    target: String, message: String, dir: Option<PathBuf>, model: Option<String>,
    effort: Option<String>, permission_mode: Option<String>,
) -> CliResult<()> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;
    // so a thread begun on another device is found, not begun again under the same name
    let _ = lb.sync().await;
    let thread = resolve_or_create(lb, &target).await?;

    let dir = match dir {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };
    let mut opts = Options::new(dir);
    opts.model = model;
    opts.effort = effort;
    opts.permission_mode = permission_mode;

    let stop = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let on_event = |event| match event {
        Event::Line(line) => print_line(&line),
        // the item prints once it's whole
        Event::Writing(_) => {}
    };
    match lb_thread::send(lb, thread, &message, &opts, on_event, stop).await? {
        Outcome::Failed => Err(CliError::from("the turn failed")),
        _ => Ok(()),
    }
}

#[tokio::main]
pub async fn show(target: String, follow: bool) -> CliResult<()> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;
    // before the thread is looked for: it may have begun on another device
    if let Err(err) = lb.sync().await {
        eprintln!("couldn't sync, showing the thread as this device last had it: {err}");
    }
    let thread = find_thread(lb, &target).await?;

    let mut shown = 0;
    loop {
        let buffer = lb_thread::read(lb, thread).await?;
        for line in buffer.lines().skip(shown) {
            print_line(line);
            shown += 1;
        }
        if !follow {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = lb.sync().await;
    }
}

#[tokio::main]
pub async fn fork(target: String) -> CliResult<()> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;
    let _ = lb.sync().await;
    let thread = find_thread(lb, &target).await?;
    let forked = lb_thread::fork(lb, thread, &lb_thread::device_name()).await?;
    println!("{}", lb.get_path_by_id(forked).await?);
    Ok(())
}

fn print_line(line: &Line) {
    for item in render::items(line) {
        match item {
            Item::Prompt { by, device, text, checkout } => {
                let at = checkout
                    .map(|c| {
                        let dirty = if c.dirty { "*" } else { "" };
                        format!(" · {}@{}{dirty}", c.branch, c.commit)
                    })
                    .unwrap_or_default();
                println!();
                println!("{}{}", format!("{by} on {device}").bold(), at.dimmed());
                for row in text.lines() {
                    println!("{} {row}", ">".bold());
                }
            }
            Item::Text(text) => println!("{text}"),
            Item::Tool { name, summary } => {
                println!("{}", format!("  ⏺ {name} {summary}").dimmed())
            }
            Item::End { by, outcome, detail } => {
                let detail = detail.map(|d| format!(": {d}")).unwrap_or_default();
                let ending = match outcome {
                    Outcome::Done => "— done —".dimmed(),
                    Outcome::Stopped => format!("— stopped by {by} —").yellow(),
                    Outcome::Failed => format!("— failed{detail} —").red(),
                    Outcome::Unknown => "— ended —".dimmed(),
                };
                println!("{ending}");
            }
        }
    }
}

async fn find_thread(lb: &Lb, target: &str) -> CliResult<Uuid> {
    let file = find_file(lb, target).await?;
    is_thread(&file.name)?;
    Ok(file.id)
}

async fn resolve_or_create(lb: &Lb, target: &str) -> CliResult<Uuid> {
    if let Ok(id) = find_thread(lb, target).await {
        return Ok(id);
    }
    if Uuid::from_str(target).is_ok() {
        return Err(CliError::from("cannot create a file using ids"));
    }
    is_thread(target)?;
    Ok(lb.create_at_path(target).await?.id)
}

/// The extension is what makes sync merge a thread line by line.
fn is_thread(name: &str) -> CliResult<()> {
    if name.ends_with(".thread") {
        Ok(())
    } else {
        Err(CliError::from(format!("{name} isn't a thread: a thread's name ends in .thread")))
    }
}
