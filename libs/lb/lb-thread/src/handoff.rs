//! In-place session handoff across harnesses, devices, and users within the same `.thread`.
//!
//! Unlike [`crate::fork`], which creates a brand-new `.thread` document, an in-place handoff
//! appends a new [`Body::Session`] line to the *same* `.thread` once no turn is actively running.
//! On the next turn, the receiving harness starts a fresh native session in the preserved
//! working tree (same machine) or materialized worktree (cross-machine / cross-user) and is
//! seeded with [`build_handoff_seed`].

use crate::harness::Harness;
use crate::session::{Lease, active_turn};
use crate::{Error, Me, append, push, read, sync};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::thread::{Body, Buffer, Detail, Item, Session, TaskStatus};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use uuid::Uuid;

/// Maximum number of recently edited file paths summarized in the handoff context block.
const RECENT_EDITS_MAX: usize = 25;

#[derive(Debug)]
pub enum HandoffError {
    /// A turn is currently open (running) on the thread and must finish or be stopped first.
    ActiveTurn {
        turn: Uuid,
        by: String,
        device: String,
    },
    /// Another host still has a background task running on the thread.
    ActiveTask {
        task: String,
        by: String,
        device: String,
    },
    /// Moving to another device or user requires an explicit target directory / worktree.
    MissingCwd,
    /// The target directory does not exist on this machine.
    MissingDirectory(PathBuf),
    /// Reading, locking, syncing, or updating the thread failed.
    Thread(Error),
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandoffError::ActiveTurn { turn, by, device } => write!(
                f,
                "cannot hand off thread while turn {turn} is still running on {by}'s device {device}"
            ),
            HandoffError::ActiveTask { task, by, device } => write!(
                f,
                "cannot hand off thread while background task {task} is still running on {by}'s device {device}"
            ),
            HandoffError::MissingCwd => write!(
                f,
                "a target working directory (or materialized worktree) is required to hand off this thread onto another machine"
            ),
            HandoffError::MissingDirectory(dir) => {
                write!(f, "target directory does not exist on this device: {}", dir.display())
            }
            HandoffError::Thread(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for HandoffError {}

impl From<Error> for HandoffError {
    fn from(err: Error) -> Self {
        HandoffError::Thread(err)
    }
}

impl From<lb_rs::model::errors::LbErr> for HandoffError {
    fn from(err: lb_rs::model::errors::LbErr) -> Self {
        HandoffError::Thread(Error::Lb(err))
    }
}

impl From<HandoffError> for Error {
    fn from(err: HandoffError) -> Self {
        match err {
            HandoffError::Thread(inner) => inner,
            other => Error::Thread(other.to_string()),
        }
    }
}

/// What kind of session movement a [`HandoffPlan`] represents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HandoffKind {
    /// Same user & device switching harnesses (or working directory) in place.
    SameMachine,
    /// Moving ownership of the thread to a different device of the same user.
    CrossDevice,
    /// Moving ownership of the thread to a different user.
    CrossUser,
    /// The thread has not yet started any harness session.
    Fresh,
}

/// Owned snapshot of a [`Session`] line from a thread buffer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionRef {
    pub by: String,
    pub device: String,
    pub harness: String,
    pub native: String,
    pub cwd: String,
}

impl From<Session<'_>> for SessionRef {
    fn from(session: Session<'_>) -> Self {
        Self {
            by: session.by.to_string(),
            device: session.device.to_string(),
            harness: session.harness.to_string(),
            native: session.native.to_string(),
            cwd: session.cwd.to_string(),
        }
    }
}

/// A validated plan for handing off a thread in place to a new harness, device, or user.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HandoffPlan {
    pub kind: HandoffKind,
    pub from: Option<SessionRef>,
    pub to_by: String,
    pub to_device: String,
    pub to_harness: Harness,
    pub to_cwd: PathBuf,
    pub note: Option<String>,
    pub seed: String,
}

/// Returns the **latest** [`Body::Session`] line in `buffer`, regardless of who wrote earlier
/// session lines.
///
/// Unlike [`Buffer::session`], which pins ownership to the first session writer, this reflects
/// in-place harness switches as well as cross-machine and cross-user session handoffs.
pub fn latest_session(buffer: &Buffer) -> Option<Session<'_>> {
    let mut latest = None;
    for line in buffer.lines() {
        let Body::Session { harness, native, cwd } = &line.body else { continue };
        latest = Some(Session { by: &line.by, device: &line.device, harness, native, cwd });
    }
    latest
}

/// Builds a handoff seed for a harness taking over `buffer` in place.
///
/// Reuses [`crate::fork::seed`] for the turn-by-turn `<thread-history>` record and augments it
/// with recent file-edit summaries, latest git checkout context, previous session metadata, and
/// any optional handoff/conflict `note` (for example from
/// [`crate::worktree::WorktreeHandoffReport::handoff_note`]).
pub fn build_handoff_seed(buffer: &Buffer, note: Option<&str>) -> String {
    let mut out = crate::fork::seed(buffer);

    let mut context_lines: Vec<String> = Vec::new();
    let prev_session = buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Session { harness, native, cwd } if !native.is_empty() => {
                Some(Session { by: &line.by, device: &line.device, harness, native, cwd })
            }
            _ => None,
        })
        .last()
        .or_else(|| latest_session(buffer));
    if let Some(session) = prev_session {
        let harness = Harness::named(session.harness)
            .map(Harness::title)
            .unwrap_or(session.harness);
        context_lines.push(format!(
            "Previous active session: {harness} on {}'s device {} in `{}`.",
            session.by, session.device, session.cwd
        ));
    }

    if let Some(checkout) = buffer.turns().iter().rev().find_map(|turn| turn.checkout) {
        let dirty = if checkout.dirty { ", dirty working tree" } else { ", clean working tree" };
        context_lines.push(format!(
            "Latest recorded git checkout: `{}` on branch `{}`{dirty}.",
            checkout.commit, checkout.branch
        ));
    }

    let edits = recent_file_edits(buffer);
    if !edits.is_empty() {
        context_lines.push("Recently edited files in this thread:".to_string());
        for (path, added, removed) in edits {
            context_lines.push(format!("- `{path}` (+{added} −{removed})"));
        }
    }

    if !context_lines.is_empty() {
        out.push_str("\n\n<handoff-context>\n");
        for line in context_lines {
            out.push_str(&line);
            out.push('\n');
        }
        out.push_str("</handoff-context>");
    }

    if let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) {
        out.push_str("\n\n<handoff-notes>\n");
        out.push_str(note);
        out.push_str("\n</handoff-notes>");
    }

    out
}

/// Validates that `buffer` can be handed off right now and builds a [`HandoffPlan`].
///
/// Refuses handoff with [`HandoffError::ActiveTurn`] if any turn is currently open, or
/// [`HandoffError::ActiveTask`] if another host still has a running background task.
/// For same-machine handoffs where `to_cwd` is `None`, the previous session's exact `cwd` is
/// preserved automatically.
pub fn plan_handoff(
    buffer: &Buffer, to_by: impl Into<String>, to_device: impl Into<String>, to_harness: Harness,
    to_cwd: Option<PathBuf>, note: Option<&str>,
) -> Result<HandoffPlan, HandoffError> {
    let to_by = to_by.into();
    let to_device = to_device.into();

    if let Some((turn, by, device)) = active_turn(buffer) {
        return Err(HandoffError::ActiveTurn { turn, by, device });
    }

    if let Some(task) = buffer.tasks().into_iter().find(|task| {
        task.status == TaskStatus::Running && (task.by != to_by || task.device != to_device)
    }) {
        return Err(HandoffError::ActiveTask {
            task: task.id.to_string(),
            by: task.by.to_string(),
            device: task.device.to_string(),
        });
    }

    let from = latest_session(buffer).map(SessionRef::from);
    let kind = match &from {
        None => HandoffKind::Fresh,
        Some(prev) if prev.by == to_by && prev.device == to_device => HandoffKind::SameMachine,
        Some(prev) if prev.by == to_by => HandoffKind::CrossDevice,
        Some(_) => HandoffKind::CrossUser,
    };

    let to_cwd = match (to_cwd, &from, kind) {
        (Some(cwd), _, _) => cwd,
        (None, Some(prev), HandoffKind::SameMachine)
            if prev.harness != "lockbook" && !prev.cwd.trim().is_empty() =>
        {
            PathBuf::from(&prev.cwd)
        }
        (None, _, _) => return Err(HandoffError::MissingCwd),
    };

    let note_owned = note
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string);
    let seed = build_handoff_seed(buffer, note_owned.as_deref());

    Ok(HandoffPlan {
        kind,
        from,
        to_by,
        to_device,
        to_harness,
        to_cwd,
        note: note_owned,
        seed,
    })
}

/// Switches a thread's active harness (or claims ownership on another machine with a prepared
/// worktree) **in place** inside the same `.thread` document.
///
/// Acquires the local thread lease, syncs the latest buffer, refuses if any turn is still open,
/// verifies `to_cwd` exists on disk, appends a new [`Body::Session`] with `native: ""` so the
/// next turn starts a fresh native session seeded with [`build_handoff_seed`], and returns the
/// [`HandoffPlan`].
pub async fn handoff_in_place<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, to_harness: Harness, to_cwd: Option<PathBuf>, device: &str,
    note: Option<&str>,
) -> Result<HandoffPlan, HandoffError> {
    let me = Me { by: lb.get_account()?.username.clone(), device: device.to_string() };
    let lease = Lease::take(lb, thread).await?;
    let sync_result = sync(lb).await;
    let buffer = read(lb, thread).await?;

    let plan = plan_handoff(&buffer, &me.by, &me.device, to_harness, to_cwd, note)?;
    let cross_host = matches!(plan.kind, HandoffKind::CrossDevice | HandoffKind::CrossUser);
    if cross_host {
        sync_result?;
    }
    if !plan.to_cwd.is_dir() {
        return Err(HandoffError::MissingDirectory(plan.to_cwd.clone()));
    }

    let line = me.line(Body::Session {
        harness: plan.to_harness.id().to_string(),
        native: String::new(),
        cwd: plan.to_cwd.to_string_lossy().into_owned(),
    });
    append(lb, thread, &line).await?;
    drop(lease);
    if cross_host {
        push(lb, thread).await?;
    } else {
        let _ = push(lb, thread).await;
    }

    Ok(plan)
}

/// Collects recently modified files in recency order with cumulative `(+added, -removed)`.
fn recent_file_edits(buffer: &Buffer) -> Vec<(String, u32, u32)> {
    let mut order: Vec<String> = Vec::new();
    let mut totals: HashMap<String, (u32, u32)> = HashMap::new();

    for line in buffer.lines() {
        let Body::Item {
            agent: None,
            item: Item::Result { ok: true, detail: Detail::Diff { path, added, removed, .. }, .. },
            ..
        } = &line.body
        else {
            continue;
        };
        if let Some(pos) = order.iter().position(|existing| existing == path) {
            order.remove(pos);
        }
        order.push(path.clone());
        let entry = totals.entry(path.clone()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(*added);
        entry.1 = entry.1.saturating_add(*removed);
    }

    order
        .into_iter()
        .rev()
        .take(RECENT_EDITS_MAX)
        .map(|path| {
            let (added, removed) = totals.get(&path).copied().unwrap_or((0, 0));
            (path, added, removed)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::thread::{Checkout, Line, Outcome};

    fn line(by: &str, device: &str, body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: by.into(), device: device.into(), body }
    }

    #[test]
    fn latest_session_tracks_cross_device_and_harness_switches() {
        let mut buffer = Buffer::default();
        buffer.push(line(
            "alice",
            "mac",
            Body::Session {
                harness: "claude_code".into(),
                native: "c1".into(),
                cwd: "/repo".into(),
            },
        ));
        buffer.push(line(
            "bob",
            "linux",
            Body::Session {
                harness: "codex".into(),
                native: "x1".into(),
                cwd: "/worktrees/t1".into(),
            },
        ));

        // Buffer::session() pins to the first writer; latest_session tracks the handoff.
        assert_eq!(buffer.session().unwrap().by, "alice");
        let latest = latest_session(&buffer).unwrap();
        assert_eq!(latest.by, "bob");
        assert_eq!(latest.device, "linux");
        assert_eq!(latest.harness, "codex");
        assert_eq!(latest.native, "x1");
        assert_eq!(latest.cwd, "/worktrees/t1");
    }

    #[test]
    fn plan_handoff_refuses_active_turn_on_another_host() {
        let mut buffer = Buffer::default();
        let turn = Uuid::new_v4();
        buffer.push(line(
            "alice",
            "mac",
            Body::Session {
                harness: "claude_code".into(),
                native: "c1".into(),
                cwd: "/repo".into(),
            },
        ));
        buffer.push(line(
            "alice",
            "mac",
            Body::Start {
                turn,
                prompt: "still running".into(),
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                from: None,
            },
        ));

        let err = plan_handoff(
            &buffer,
            "bob",
            "linux",
            Harness::Codex,
            Some(PathBuf::from("/wt")),
            None,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            HandoffError::ActiveTurn { turn: t, ref by, ref device }
                if t == turn && by == "alice" && device == "mac"
        ));
    }

    #[test]
    fn build_handoff_seed_includes_checkout_recent_edits_and_note() {
        let mut buffer = Buffer::default();
        let turn = Uuid::new_v4();
        buffer.push(line(
            "alice",
            "mac",
            Body::Session {
                harness: "claude_code".into(),
                native: "c1".into(),
                cwd: "/repo".into(),
            },
        ));
        buffer.push(line(
            "alice",
            "mac",
            Body::Start {
                turn,
                prompt: "Implement feature".into(),
                checkout: Some(Checkout {
                    branch: "feat/handoff".into(),
                    commit: "abc1234".into(),
                    dirty: true,
                    full_commit: None,
                    remote_url: None,
                    repo_root: None,
                }),
                model: None,
                effort: None,
                permission: None,
                from: None,
            },
        ));
        buffer.push(line(
            "alice",
            "mac",
            Body::Item {
                turn,
                agent: None,
                item: Item::Result {
                    call: "1".into(),
                    ok: true,
                    detail: Detail::Diff {
                        path: "src/main.rs".into(),
                        added: 12,
                        removed: 3,
                        patch: "+hi".into(),
                        clipped: false,
                    },
                },
            },
        ));
        buffer.push(line("alice", "mac", Body::End { turn, outcome: Outcome::Done, detail: None }));

        let seed = build_handoff_seed(&buffer, Some("Resolve conflict in src/main.rs"));
        assert!(seed.contains("<thread-history>"));
        assert!(seed.contains("<handoff-context>"));
        assert!(seed.contains("Claude Code on alice's device mac in `/repo`"));
        assert!(seed.contains("`abc1234` on branch `feat/handoff`, dirty working tree"));
        assert!(seed.contains("`src/main.rs` (+12 −3)"));
        assert!(seed.contains("<handoff-notes>\nResolve conflict in src/main.rs\n</handoff-notes>"));
    }

    #[test]
    fn plan_handoff_refuses_to_inherit_lockbook_vault_root_or_empty_cwd() {
        for (harness, cwd) in [("lockbook", "/"), ("claude_code", "   ")] {
            let mut buffer = Buffer::default();
            buffer.push(line(
                "alice",
                "mac",
                Body::Session { harness: harness.into(), native: "n1".into(), cwd: cwd.into() },
            ));
            let err = plan_handoff(&buffer, "alice", "mac", Harness::Codex, None, None)
                .unwrap_err();
            assert!(
                matches!(err, HandoffError::MissingCwd),
                "expected MissingCwd for harness={harness} cwd={cwd:?}, got {err:?}"
            );
        }
    }
}
