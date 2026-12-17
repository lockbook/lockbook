# CLI
The Lockbook CLI is a terminal client for your encrypted files: edit notes, list and search the tree, sync with the server, and copy files between Lockbook and ordinary OS paths when you need plain files outside the app.

Install via a [package manager](install.md) or [build from source](building.md). Flags and arguments for any command are authoritative in the binary:
```sh
lockbook --help
lockbook <command> --help
```

This page is a tour and task guide. Prefer `--help` when you need every option.

Tab completion is a core part of the CLI: it completes subcommands and expands paths and IDs from your Lockbook tree. Spending a minute to [set completions up](#completions) for your shell is worth it -- without them, the CLI is much harder to navigate.

## Quick start
**New account**
```sh
lockbook account new <username>
lockbook sync
lockbook list
```

**Existing account** (account key or phrase on stdin, clipboard, or interactive prompt):
```sh
lockbook account import
lockbook sync
```

**Edit a note**
```sh
lockbook edit work/todo.md
```

If the path does not exist yet, create it first with `lockbook new work/todo.md`, or pipe content with `lockbook write` (see below).

**Who am I / status**
```sh
lockbook debug whoami
lockbook account status
```

## Concepts
Files live in a rooted tree (`/…`). Most commands take a **path** or a **file ID** (full UUID or a unique prefix as shown by `lockbook list -l`). Completions expand paths from your local Lockbook data.

Trailing `/` on a path usually means “folder” when creating (`lockbook new notes/` makes a folder).

The CLI keeps an encrypted local store. Edits apply locally first; `lockbook sync` pushes and pulls with the server. `lockbook account status` shows last sync time, unsynced file count, plan, and storage usage.

Point at a non-default server when creating or importing an account with `API_URL` or `--api_url` (see [Configuration](#configuration)).

## Common tasks
List, edit, and sync notes. Tab completions expand paths as you type:
```sh
lockbook list
lockbook list -l /work
lockbook edit /work/todo.md
lockbook cat /work/todo.md
echo "take notes" | lockbook write /work/todo.md
lockbook sync
```

Print a document to stdout, or write stdin into Lockbook. `lockbook write` creates the path if it does not exist. Chain with familiar tools—search notes with `grep`/`rg`, fuzzy-pick a path with `fzf`, or grab local logs into a note:
```sh
lockbook cat /work/todo.md | rg "TODO"
lockbook list -p -R / | fzf | xargs lockbook edit
cat /var/log/my-app-server.log | lockbook write /ops/myapp-recent.log
echo "hi" | lockbook write /work/todo.md
echo "more" | lockbook write --append /work/todo.md
```

Copy between Lockbook and ordinary OS paths. `--contents` puts a folder’s children in dest (not `dest/<folder>/`):
```sh
lockbook import ./photo.png /media/
lockbook export /media/photo.png ./photo.png
lockbook export /notes ./backup --contents
```

Accept a share into your tree (same idea as Shared with me → Files in the apps):
```sh
lockbook share pending
lockbook share accept <id> /work/
```

Give a script its own key with a sub-account (premium). It is billed to you and reaches only what you share with it:
```sh
lockbook subaccount new bot
lockbook share new /work/notes <your username>+bot
lockbook subaccount export <your username>+bot
```

Automation examples: [this site’s update script](https://github.com/lockbook/lockbook/blob/master/docs/update.sh), [another blog](https://github.com/Parth/parth.cafe/tree/master/.github/workflows).

## Virtual filesystem (experimental)
`lockbook fs` mounts your Lockbook over NFS at `/tmp/lockbook` so ordinary tools can read and write notes as normal files. Experimental—expect rough edges; prefer the CLI commands above when you can.

```sh
lockbook fs
# then: ls /tmp/lockbook, edit files there, etc.
```

## Configuration
| Variable / setting | Purpose |
|--------------------|---------|
| `LOCKBOOK_PATH` | Directory for local state (default under `~/.lockbook/…`) |
| `API_URL` | Server URL when creating or importing an account (also `--api_url` on those commands) |
| `LOCKBOOK_EDITOR` | Editor for `lockbook edit` (else `$EDITOR` / `$VISUAL`, then a platform default) |
| `--editor` on `lockbook edit` | One-shot editor override |

Supported editors for `lockbook edit` include vim, nvim, emacs, helix, nano, sublime, and code; others fall back to the platform default. Inspect the active server and data path with `lockbook debug whereami`.

## Completions
Tab completion is how you should drive the CLI day to day: static completions for every subcommand and flag, plus **dynamic** completions that pull file paths and IDs from your Lockbook. If something feels hard to type, completions are probably not installed correctly—fix them after install.

Install via your [package manager](install.md) when possible (preferred). Design notes: [Creating a sick CLI](https://lockbook.net/blog/creating-a-sick-cli/). If shell completion is broken system-wide, see [Homebrew’s completion guide](https://docs.brew.sh/Shell-Completion).

Generate scripts manually when your package manager does not ship them:
```sh
# bash (lazy-loaded)
lockbook completions bash > ${XDG_DATA_HOME:-~/.local/share}/bash-completion/completions/lockbook

# fish
lockbook completions fish > ~/.config/fish/completions/lockbook.fish

# zsh (ensure this directory is on $fpath before compinit; with oh-my-zsh, adjust $FPATH before sourcing oh-my-zsh)
lockbook completions zsh > /usr/local/share/zsh/site-functions/_lockbook
```

## Local coding agents in the sandboxed Mac app

On macOS 26 or later, you can connect Claude Code, Codex or Antigravity to
Threads through a separately installed, signed Lockbook CLI. Notes, sync,
thread reading and built-in providers work without this service. Unsandboxed
clients still run the agents directly.

Install and sign in to the agents you want to use. They run outside the app
sandbox with your user permissions, local configuration and project hooks.
Only select projects you trust. Prompts, attachments and permitted tool results
can go to the provider you select. The CLI service needs no Lockbook account.

To opt in for this login, use Terminal as your normal user. The following
registers an on-demand launch agent. Use a trusted absolute path to the
official CLI and add any additional trusted tool directories to `PATH` in the
job. The service does not load shell startup files.

```sh
job="$(mktemp -d)/group.app.lockbook.harness.plist"
plutil -create xml1 "$job"
plutil -insert Label -string group.app.lockbook.harness "$job"
plutil -insert MachServices -json '{"group.app.lockbook.harness":true}' "$job"
plutil -insert ProgramArguments -json '["harness","serve"]' "$job"
plutil -insert ProgramArguments.0 -string "$(command -v lockbook)" "$job"
plutil -insert EnvironmentVariables -json '{"PATH":"/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"}' "$job"
launchctl bootstrap "gui/$(id -u)" "$job"
```

In a new thread, choose **Check for coding agents** in the agent menu,
select a provider, then choose a project folder. For a synced session, select
the same folder on its original Mac. After a disconnect, check the project
for changes before sending another message. Lockbook never resends a prompt
or approval automatically.

To stop the service and remove this registration in the same shell, run

```sh
launchctl bootout "gui/$(id -u)/group.app.lockbook.harness"
rm "$job"
rmdir "$(dirname "$job")"
```

For an incompatible version, update the app and CLI through their respective
distribution channels and register the service again. The app never installs
or updates the CLI or the agents.
