// Shadow std's print macros for every module below: a closed stdout (`lockbook list | head`) drops output quietly
// instead of panicking, and the command still runs to its own result.
macro_rules! print {
    ($($arg:tt)*) => { $crate::print_out(format_args!($($arg)*)) };
}
macro_rules! println {
    () => { print!("\n") };
    ($($arg:tt)*) => { print!("{}\n", format_args!($($arg)*)) };
}

mod account;
mod debug;
mod doc;
mod edit;
mod imex;
mod input;
mod lb_fs;
mod list;
mod migrate;
mod share;
mod stream;
mod subaccount;
mod thread;

use std::env;
use std::path::PathBuf;
use std::str::FromStr;

use account::ApiUrl;
use cli_rs::arg::Arg;
use cli_rs::cli_error::{CliError, CliResult, Exit};
use cli_rs::command::Command;
use cli_rs::flag::Flag;
use cli_rs::parser::Cmd;
use colored::Colorize;
use input::find_file;
use lb_rs::model::core_config::Config;
use lb_rs::model::errors::LbErrKind;
use lb_rs::model::path_ops::Filter;
use lb_rs::service::events::{Event, SyncIncrement};
use lb_rs::{Lb, Uuid};
use tokio::sync::broadcast::error::RecvError;

fn run() -> CliResult<()> {
    Command::name("lockbook")
        .description("The private, polished note-taking platform.")
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand(
            Command::name("account")
                .description("account management commands")
                .subcommand(
                    Command::name("new")
                        .input(Arg::str("username").description("your desired username."))
                        .input(Flag::<ApiUrl>::new("api_url")
                            .description("location of the lockbook server you're trying to use. If not provided will check the API_URL env var, and then fall back to https://app.lockbook.net"))
                        .handler(|username, api_url| {
                            account::new(username.get(), api_url.get())
                        })
                )
                .subcommand(
                    Command::name("import").description("import an existing account from a key or phrase")
                        .input(Flag::<ApiUrl>::new("api_url")
                        .description("location of the lockbook server you're trying to use. If not provided will check the API_URL env var, and then fall back to https://app.lockbook.net"))

                        .handler(|api_url| {
                            account::import(api_url.get())
                        })
                )
                .subcommand(
                    Command::name("export").description("reveal your account key or account phrase")
                        .input(Flag::bool("skip-check").description("don't ask for confirmation to reveal the secret"))
                        .input(Flag::bool("phrase").description("export the 24-word account phrase instead of the compact account key"))
                        .handler(|skip_check, phrase| account::export(skip_check.get(), phrase.get()))
                )
                .subcommand(
                    Command::name("subscribe").description("get a link to subscribe to premium for 30 GB of storage")
                        .handler(account::subscribe)
                )
                .subcommand(
                    Command::name("billing").description("get a link to manage your stripe billing, card, invoices, or cancellation")
                        .handler(account::billing)
                )
                .subcommand(
                    Command::name("unsubscribe").description("stop renewing your subscription; premium lasts until the period ends")
                        .handler(account::unsubscribe)
                )
                .subcommand(
                    Command::name("status").description("show your account status")
                        .handler(account::status)
                )
        )
        .subcommand(
            Command::name("import").description("import files from your file system into lockbook")
                .input(Arg::<PathBuf>::name("disk-path").description("path of file on disk"))
                .input(Arg::str("dest")
                       .description("the path or id of a folder within lockbook to place the file.")
                       .completor(|prompt| input::file_completor(prompt, Some(Filter::FoldersOnly))))
                .handler(|disk, parent| imex::import(disk.get(), parent.get()))
        )
        .subcommand(
            Command::name("debug").description("investigative commands")
                .subcommand(
                    Command::name("validate").description("helps find invalid states within your lockbook")
                        .handler(debug::validate)
                )
                .subcommand(
                    Command::name("info").description("print metadata associated with a file")
                        .input(Arg::str("target").description("id or path of file to debug")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .handler(|target| debug::info(target.get()))
                )
                .subcommand(
                    Command::name("whoami").description("print who is logged into this lockbook")
                        .handler(debug::whoami)
                )
                .subcommand(
                    Command::name("whereami").description("print information about where this lockbook is stored and it's server url")
                        .handler(debug::whereami)
                )
                .subcommand(
                    Command::name("debuginfo").description("retrieve the debug-info string to help a lockbook engineer diagnose a problem")
                        .handler(debug::debug_info)
                )
                .subcommand(
                    Command::name("doc").description("inspect and exercise a document's v3 log")
                        .subcommand(
                            Command::name("show").description("summarise the log: entries, authors, disk use, and whether it replays cleanly")
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|target| doc::show(target.get()))
                        )
                        .subcommand(
                            Command::name("log").description("list every snapshot and diff, newest first")
                                .input(Flag::bool("patch").description("print what each diff removed and inserted"))
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|patch, target| doc::log(patch.get(), target.get()))
                        )
                        .subcommand(
                            Command::name("blame").description("print each line with the entry that last touched it; * marks entries not pushed")
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|target| doc::blame(target.get()))
                        )
                        .subcommand(
                            Command::name("journal").description("list the log's transactions as this device wrote them")
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|target| doc::journal(target.get()))
                        )
                        .subcommand(
                            Command::name("write").description("write stdin to the document's v3 log as a diff")
                                .input(Flag::bool("snapshot").description("write a whole snapshot instead of a diff"))
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|snapshot, target| doc::write(snapshot.get(), target.get()))
                        )
                        .subcommand(
                            Command::name("sync").description("pull and push this document's v3 log; sync the file itself first")
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|target| doc::sync(target.get()))
                        )
                        .subcommand(
                            Command::name("cat").description("print the document's v3 content")
                                .input(Arg::str("target").description("id or path of the document")
                                    .completor(|prompt| input::file_completor(prompt, None)))
                                .handler(|target| doc::cat(target.get()))
                        )
                )
        )
        .subcommand(
            Command::name("delete").description("delete a file")
                .input(Flag::bool("force"))
                .input(Arg::str("target").description("path of id of file to delete")
                            .completor(|prompt| input::file_completor(prompt, None)))
                .handler(|force, target| delete(force.get(), target.get()))
        )
        .subcommand(
            Command::name("duplicate").description("duplicate a document in place (same folder, auto-named copy)")
                .input(Arg::str("target").description("path or id of document to duplicate")
                            .completor(|prompt| input::file_completor(prompt, None)))
                .handler(|target| duplicate(target.get()))
        )
        .subcommand(
            Command::name("edit").description("edit a document")
                .input(edit::editor_flag())
                .input(Arg::str("target").description("path or id of file to edit")
                            .completor(|prompt| input::file_completor(prompt, None)))
                .handler(|editor, target| edit::edit(editor.get(), target.get()))
        )
        .subcommand(
            Command::name("export").description("export a lockbook file to your file system")
                .input(Arg::str("target")
                            .completor(|prompt| input::file_completor(prompt, None)))
                .input(Arg::<PathBuf>::name("dest").description("directory, or file path when exporting a single document"))
                .input(Flag::bool("force").description("overwrite existing files on disk"))
                .input(Flag::bool("contents").description("when exporting a folder, place its children in dest (rsync src/ semantics) instead of dest/<folder-name>"))
                .handler(|target, dest, force, contents| {
                    imex::export(target.get(), dest.get(), force.get(), contents.get())
                })
        )
        .subcommand(
            Command::name("fs")
                .description("use your lockbook files with your local filesystem by mounting an NFS drive to /tmp/lockbook")
                .handler(lb_fs::mount)
        )
        .subcommand(
            Command::name("list").description("list files and file information")
                .input(Flag::bool("long").description("long listing: id, type, size, modified time, and share info (short: -l)"))
                .input(Flag::bool("recursive").description("include all children recursively; implies --paths (short: -r/-R)"))
                .input(Flag::bool("paths").description("display the full path of each entry (short: -p)"))
                .input(Arg::str("target").description("file path location whose files will be listed")
                            .completor(|prompt| input::file_completor(prompt, Some(Filter::FoldersOnly)))
                            .default("/".to_string()))
                .handler(|long, recur, paths, target| list::list(long.get(), recur.get(), paths.get(), target.get()))
        )
        .subcommand(
            Command::name("move").description("move a file to a new parent")
                .input(Arg::str("src-target").description("lockbook file path or ID of the file to move")
                            .completor(|prompt| input::file_completor(prompt, None)))
                .input(Arg::str("dest").description("lockbook file path or ID of the new parent folder")
                            .completor(|prompt| input::file_completor(prompt, Some(Filter::FoldersOnly))))
                .handler(|src, dst| move_file(src.get(), dst.get()))
        )
        .subcommand(
            Command::name("new").description("create a new file at the given path or do nothing if it exists")
                .input(Arg::str("path").description("create a new file at the given path or do nothing if it exists")
                            .completor(|prompt| input::file_completor(prompt, Some(Filter::FoldersOnly))))
                .handler(|target| create_file(target.get()))
        )
        .subcommand(
            Command::name("cat")
                .description("print a document to stdout")
                .input(Arg::str("target").description("lockbook file path or ID")
                    .completor(|prompt| input::file_completor(prompt, None)))
                .handler(|target| stream::stdout(target.get()))
        )
        .subcommand(
            Command::name("write")
                .description("write stdin to a document, creating it if it does not exist")
                .input(Arg::str("target").description("lockbook file path or ID")
                    .completor(|prompt| input::file_completor(prompt, None)))
                .input(Flag::bool("append").description("don't overwrite the specified lb file, append to it"))
                .input(Flag::<PathBuf>::new("base").description("a copy of the document as you read it, e.g. --base=read.md; changes made since then are merged with yours, or nothing is written if they can't be"))
                .handler(|target, append, base| stream::stdin(target.get(), append.get(), base.value.clone()))
        )
        .subcommand(
            Command::name("rename").description("rename a file")
                .input(Arg::str("target").description("lockbook file path or ID of file to rename")
                            .completor(|prompt| input::file_completor(prompt, None)))
                .input(Arg::str("new_name"))
                .handler(|target, new_name| rename(target.get(), new_name.get()))
        )
        .subcommand(
            Command::name("share").description("sharing related commands")
                .subcommand(
                    Command::name("new").description("share a file with someone")
                        .input(Arg::str("target").description("lockbook file path or ID of file to rename")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .input(Arg::str("username")
                            .completor(input::username_completor))
                        .input(Flag::bool("read-only"))
                        .handler(|target, username, ro| share::new(target.get(), username.get(), ro.get()))
                )
                .subcommand(
                    Command::name("remove").description("stop sharing a file with someone")
                        .input(Arg::str("target").description("lockbook file path or ID of the shared file")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .input(Arg::str("username")
                            .completor(input::username_completor))
                        .handler(|target, username| share::remove(target.get(), username.get()))
                )
                .subcommand(
                    Command::name("pending").description("list pending shares")
                        .handler(share::pending)
                )
                .subcommand(
                    Command::name("accept").description("accept a pending share by adding it to your file tree")
                        .input(Arg::<Uuid>::name("pending-share-id").description("ID of pending share")
                                    .completor(share::pending_share_completor))
                        .input(Arg::str("target").description("lockbook file path or ID of the folder you want to place this shared file")
                            .completor(|prompt| input::file_completor(prompt, Some(Filter::FoldersOnly))))
                        .handler(|id, dest| share::accept(&id.get(), dest.get()))
                )
                .subcommand(
                    Command::name("delete").description("delete a pending share")
                        .input(Arg::<Uuid>::name("share-id").description("ID of pending share to delete")
                               .completor(share::pending_share_completor))
                        .handler(|target| share::delete(target.get()))
                )
        )
        .subcommand(
            Command::name("subaccount").description("accounts for scripts and tools, billed to your premium account")
                .subcommand(
                    Command::name("new").description("create a sub-account named <your username>+<label>")
                        .input(Arg::str("label"))
                        .handler(|label| subaccount::new(label.get()))
                )
                .subcommand(
                    Command::name("list").description("list your sub-accounts and the space each one uses")
                        .handler(subaccount::list)
                )
                .subcommand(
                    Command::name("export").description("reveal a sub-account's account key or account phrase")
                        .input(Flag::bool("skip-check").description("don't ask for confirmation to reveal the secret"))
                        .input(Flag::bool("phrase").description("export the 24-word account phrase instead of the compact account key"))
                        .input(Arg::str("username"))
                        .handler(|skip_check, phrase, username| {
                            subaccount::export(skip_check.get(), phrase.get(), username.get())
                        })
                )
                .subcommand(
                    Command::name("delete").description("delete a sub-account and the files it owns")
                        .input(Flag::bool("force"))
                        .input(Arg::str("username"))
                        .handler(|force, username| subaccount::delete(force.get(), username.get()))
                )
        )
        .subcommand(
            Command::name("search").description("search file paths and document contents")
                .input(Arg::str("query"))
                .handler(|query| search(&query.get()))
        )
        .subcommand(
            Command::name("migrate-from").description("transfer files from an existing platform")
                .subcommand(
                    Command::name("bear").description("migrate your files from https://bear.app/ Export as md and using the 'export attachments' option.")
                        .input(Arg::<PathBuf>::name("disk-path").description("location of a bear export of files."))
                        .handler(|path| migrate::bear(path.get()))
                )
        )
        .subcommand(
            Command::name("thread").description("an agent's session others can follow: a coding agent's messages run on the device that began it, to be forked elsewhere; those of Lockbook's own agent run on any")
                .subcommand(
                    Command::name("ask").description("send a message to a thread of Lockbook's own agent and run the turn here: it works on the notes beside the thread, and anyone the thread is shared with can send to it from any device; creates the thread if it does not exist")
                        .input(Arg::str("target").description("lockbook file path or ID of a .thread document")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .input(Arg::str("message"))
                        .input(Flag::<String>::new("model").description("the model to run this turn with, as provider/model where /.agent/providers has the provider; the one /.agent/default.json names if not given"))
                        .input(Flag::<String>::new("effort").description("how hard the model thinks this turn, e.g. --effort=high; the model's default if not given"))
                        .handler(|target, message, model, effort| {
                            thread::ask(target.get(), message.get(), model.value.clone(), effort.value.clone())
                        })
                )
                .subcommand(
                    Command::name("send").description("send a message to a thread and run the turn here, with the agent its session began with: your Claude Code where the thread is new, which this creates if it does not exist")
                        .input(Arg::str("target").description("lockbook file path or ID of a .thread document")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .input(Arg::str("message"))
                        .input(Flag::<PathBuf>::new("dir").description("the folder a new thread's session works in, e.g. --dir=~/code/project; the current folder if not given"))
                        .input(Flag::<String>::new("model").description("the model to run this turn with; the agent's default if not given"))
                        .input(Flag::<String>::new("effort").description("how hard the model thinks this turn, e.g. --effort=high; the agent's default if not given"))
                        .input(Flag::<String>::new("permission-mode").description("Claude Code's permission mode for this turn, e.g. --permission-mode=acceptEdits; your Claude Code default if not given"))
                        .handler(|target, message, dir, model, effort, permission_mode| {
                            thread::send(target.get(), message.get(), dir.value.clone(), model.value.clone(), effort.value.clone(), permission_mode.value.clone())
                        })
                )
                .subcommand(
                    Command::name("show").description("print a thread")
                        .input(Arg::str("target").description("lockbook file path or ID of a .thread document")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .input(Flag::bool("follow").description("keep printing as turns run, on any device"))
                        .handler(|target, follow| thread::show(target.get(), follow.get()))
                )
                .subcommand(
                    Command::name("fork").description("begin a new thread from another's record, to continue it on this device")
                        .input(Arg::str("target").description("lockbook file path or ID of a .thread document")
                            .completor(|prompt| input::file_completor(prompt, None)))
                        .handler(|target| thread::fork(target.get()))
                )
        )
        .subcommand(
            Command::name("sync").description("sync your local changes back to lockbook servers") // todo also back
                .handler(sync)
        )
        .subcommand(
            Command::name("mcp")
                .description("run Lockbook's MCP server over stdin/stdout")
                .input(
                    Flag::<String>::new("data-dir")
                        .description("path to the Lockbook data directory (defaults to the CLI vault)"),
                )
                .input(
                    Flag::<Uuid>::new("thread")
                        .description("scope tools to a thread's folder and its granted folders"),
                )
                .input(
                    Flag::<String>::new("scope")
                        .description("folder path to scope tools to (defaults to /)"),
                )
                .input(Flag::bool("read-only").description("allow read-only Lockbook tools only"))
                .handler(|data_dir, thread, scope, read_only| {
                    let data_dir = data_dir
                        .value
                        .clone()
                        .unwrap_or_else(|| Config::writeable_path("cli"));
                    lb_mcp::stdio::run(lb_mcp::stdio::ServeArgs {
                        data_dir,
                        thread: thread.value,
                        scope: scope.value.clone(),
                        read_only: read_only.get(),
                    })
                    .map_err(CliError::from)
                }),
        )
        .with_completions()
        .parse()
}

fn print_out(args: std::fmt::Arguments) {
    use std::io::Write;

    let mut stdout = std::io::stdout().lock();
    if let Err(err) = stdout.write_fmt(args).and_then(|()| stdout.flush()) {
        if err.kind() == std::io::ErrorKind::BrokenPipe {
            return;
        }
        panic!("failed printing to stdout: {err}");
    }
}

fn main() {
    run().exit();
}

pub async fn core() -> CliResult<Lb> {
    Lb::init(Config::cli_config("cli"))
        .await
        .map_err(|err| CliError::from(err.to_string()))
}

fn search(query: &str) -> CliResult<()> {
    let lb = lb_rs::blocking::Lb::init(Config::cli_config("cli"))
        .map_err(|err| CliError::from(err.to_string()))?;
    lb.get_account()
        .map_err(|err| CliError::from(err.to_string()))?;

    let mut path_searcher = lb.path_searcher();
    path_searcher.query(query);
    let path_results = path_searcher.results();

    println!("{}", "Files".bold().underline());
    if path_results.is_empty() {
        println!("  no matches");
    }
    for result in path_results.iter().take(10) {
        println!("  {}", full_path(&result.parent_path, &result.filename).green());
    }
    println!();

    let mut content_searcher = lb.content_searcher();
    content_searcher.query(query);
    let content_results = content_searcher.results();

    println!("{}", "Content".bold().underline());
    if content_results.is_empty() {
        println!("  no matches");
    }
    for result in content_results.iter().take(10) {
        println!(
            "  {}",
            full_path(&result.parent_path, &result.filename)
                .bold()
                .blue()
        );
        for content_match in result.content_matches.iter().take(3) {
            if let Some((prefix, matched, suffix)) =
                content_searcher.snippet(result.id, &content_match.range, 40)
            {
                println!(
                    "    …{}{}{}…",
                    one_line(prefix),
                    one_line(matched).underline(),
                    one_line(suffix)
                );
            }
        }
    }

    Ok(())
}

fn full_path(parent_path: &str, filename: &str) -> String {
    if parent_path == "/" || parent_path.is_empty() {
        format!("/{filename}")
    } else {
        format!("{parent_path}/{filename}")
    }
}

fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

#[tokio::main]
async fn sync() -> CliResult<()> {
    let lb = &core().await?;
    ensure_account(lb)?;
    let mut receiver = lb.subscribe();

    let monitor_lb = lb.clone();
    let monitor = tokio::spawn(async move {
        let get_name = async |id| {
            monitor_lb
                .get_file_by_id(id)
                .await
                .map(|file| file.name)
                .unwrap_or(format!("{id} (new file)"))
        };

        loop {
            let event = match receiver.recv().await {
                Ok(event) => event,
                Err(RecvError::Lagged(skipped)) => {
                    println!("{skipped} progress updates skipped");
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            if let Event::Sync(sync_increment) = event {
                match sync_increment {
                    SyncIncrement::SyncStarted => println!("Sync Started!"),
                    SyncIncrement::PullingDocument(uuid, true) => {
                        println!("Downloading {}", get_name(uuid).await)
                    }
                    SyncIncrement::PullingDocument(uuid, false) => {
                        println!("Downloaded {}", get_name(uuid).await)
                    }
                    SyncIncrement::PushingDocument(uuid, true) => {
                        println!("Uploading {}", get_name(uuid).await)
                    }
                    SyncIncrement::PushingDocument(uuid, false) => {
                        println!("Uploaded {}", get_name(uuid).await)
                    }
                    SyncIncrement::SyncFinished(lb_err_kind) => {
                        match lb_err_kind {
                            Some(err) => eprintln!("Sync completed with an error: {err}"),
                            None => println!("Sync successful"),
                        };
                        return;
                    }
                }
            }
        }
    });

    lb.sync().await?;
    monitor.await?;
    Ok(())
}

#[tokio::main]
async fn delete(force: bool, target: String) -> Result<(), CliError> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;

    let f = find_file(lb, &target).await?;

    if !force {
        let mut phrase = format!("delete '{target}'");

        if f.is_folder() {
            let count = lb
                .get_and_get_children_recursively(&f.id)
                .await
                .unwrap_or_default()
                .len() as u64
                - 1;
            match count {
                0 => {}
                1 => phrase = format!("{phrase} and its 1 child"),
                _ => phrase = format!("{phrase} and its {count} children"),
            };
        }

        let answer: String = input::std_in(format!("are you sure you want to {phrase}? [y/n]: "))?;
        if answer != "y" && answer != "Y" {
            println!("aborted.");
            return Ok(());
        }
    }

    lb.delete(&f.id).await?;
    Ok(())
}

#[tokio::main]
async fn move_file(src: String, dest: String) -> CliResult<()> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;

    let src = find_file(lb, &src).await?;
    let dest = find_file(lb, &dest).await?;
    lb.move_file(&src.id, &dest.id).await?;
    Ok(())
}

#[tokio::main]
async fn create_file(path: String) -> CliResult<()> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;

    if Uuid::from_str(&path).is_ok() {
        return Err(CliError::from("cannot create a file using ids"));
    }

    match lb.get_by_path(&path).await {
        Ok(_f) => Ok(()),
        Err(err) => match err.kind {
            LbErrKind::FileNonexistent => match lb.create_at_path(&path).await {
                Ok(_f) => Ok(()),
                Err(err) => Err(err.into()),
            },
            _ => Err(err.into()),
        },
    }
}

#[tokio::main]
async fn rename(target: String, new_name: String) -> Result<(), CliError> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;

    let id = find_file(lb, &target).await?.id;
    lb.rename_file(&id, &new_name).await?;
    Ok(())
}

#[tokio::main]
async fn duplicate(target: String) -> CliResult<()> {
    let lb = &core().await?;
    ensure_account_and_root(lb).await?;

    let f = find_file(lb, &target).await?;
    let copy = lb.duplicate_file(&f.id).await?;
    let path = lb.get_path_by_id(copy.id).await?;
    println!("duplicated to {path}");
    Ok(())
}

fn ensure_account(lb: &Lb) -> CliResult<()> {
    if let Err(e) = lb.get_account() {
        if e.kind == LbErrKind::AccountNonexistent {
            return Err(CliError::from("no account found, run lockbook account import"));
        }
    }

    Ok(())
}

async fn ensure_account_and_root(lb: &Lb) -> CliResult<()> {
    ensure_account(lb)?;
    if let Err(e) = lb.root().await {
        if e.kind == LbErrKind::RootNonexistent {
            return Err(CliError::from("no root found, have you synced yet?"));
        }
    }

    Ok(())
}
