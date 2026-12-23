//! In-place session handoff across harnesses, devices, and users within the same `.thread`.
//!
//! Unlike [`crate::fork`], which creates a brand-new `.thread` document, an in-place handoff
//! appends a new [`Body::Session`] line to the *same* `.thread` once no turn is actively running.
//! On the next turn, the receiving harness either:
//! - resumes its own earlier native session on this device & `cwd` with a concise delta seed
//!   ([`delta_since_target_last_seen`]), or
//! - starts a fresh native session seeded with a 64 KiB budgeted, slash-command-safe
//!   [`build_handoff_seed`].

use crate::harness::Harness;
use crate::session::{Lease, active_turn};
use crate::{Error, Me, append, push, read, sync};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::thread::{Body, Buffer, Detail, Item, Line, Outcome, Session, TaskStatus};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Hard byte budget for portable handoff seeds (`64 KiB`, roughly ~16,000 tokens).
pub const MAX_HANDOFF_SEED_BYTES: usize = 64 * 1024;

/// Prompt marker that resets conversation history for future handoff seeds.
pub const CLEAR_BOUNDARY_MARKER: &str = "/clear";

/// Maximum number of recently edited file paths summarized in the handoff context block.
const RECENT_EDITS_MAX: usize = 25;

/// Maximum per-turn character budget in full (uncompacted) handoff rendering.
const TURN_FULL_MAX_BYTES: usize = 12 * 1024;

/// Maximum per-turn character budget when bulky tool outputs are stripped during compaction.
const TURN_COMPACT_MAX_BYTES: usize = 4 * 1024;

/// Maximum command output tail length in full handoff rendering.
const OUTPUT_MAX: usize = 600;

/// Maximum bytes allowed for the first user turn when preserving it under extreme budget pressure.
const FIRST_TURN_PRESSURE_MAX_BYTES: usize = 8 * 1024;

/// Word joiner (U+2060) inserted after `/` in line-leading `/command` tokens so harnesses like
/// Antigravity never execute quoted slash commands inside historical context.
const WORD_JOINER: char = '\u{2060}';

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

/// Delta handoff payload produced when switching back to a harness that already has an earlier
/// non-empty native session on the same device & `cwd`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeltaHandoff {
    /// The earlier native session ID that can be resumed directly.
    pub native: String,
    /// The last active turn handled by that native session.
    pub last_seen_turn: Uuid,
    /// Number of active turns that occurred after `last_seen_turn`.
    pub delta_turns: usize,
    /// Budgeted, slash-command-escaped delta handoff seed containing ONLY turns after
    /// `last_seen_turn` (empty if `delta_turns == 0` and no `note` was supplied).
    pub seed: String,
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
    /// Earlier non-empty native session ID to resume on this device & `cwd` when switching back
    /// to a previously used harness.
    pub resume_native: Option<String>,
    /// `true` when [`Self::seed`] is a delta seed covering only turns since the target harness
    /// last ran.
    pub is_delta: bool,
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

/// Returns `true` when `prompt` is a `/clear` session-reset boundary marker.
pub fn is_clear_boundary_prompt(prompt: &str) -> bool {
    let trimmed = prompt.trim();
    trimmed.eq_ignore_ascii_case(CLEAR_BOUNDARY_MARKER)
        || trimmed
            .strip_prefix('/')
            .and_then(|rest| rest.strip_prefix(WORD_JOINER))
            .is_some_and(|rest| rest.eq_ignore_ascii_case("clear"))
}

/// Builds a closed pair of thread lines (`Body::Start` + `Body::End`) recording a `/clear`
/// session-reset boundary so future handoff seeds stop before this point.
pub fn clear_boundary_lines(me: &Me) -> [Line; 2] {
    let turn = Uuid::new_v4();
    [
        me.line(Body::Start {
            turn,
            prompt: CLEAR_BOUNDARY_MARKER.to_string(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }),
        me.line(Body::End { turn, outcome: Outcome::Done, detail: None }),
    ]
}

/// Returns the active turn `Uuid` of the most recent `/clear` boundary in `buffer`, if any.
///
/// Automatically ignores `/clear` turns that were later rewound via `Body::Rewind`.
pub fn latest_clear_boundary(buffer: &Buffer) -> Option<Uuid> {
    buffer
        .turns()
        .into_iter()
        .rev()
        .find(|turn| is_clear_boundary_prompt(turn.prompt))
        .map(|turn| turn.id)
}

/// Returns the line index in `buffer.lines()` of the most recent explicit session reset,
/// recognizing both:
/// - a `/clear` turn ([`latest_clear_boundary`]), and
/// - a `Body::Session { native: "" }` appended for the exact same `(by, device, harness, cwd)`
///   immediately after a non-empty native session (in-place `/clear` without inserting a synthetic
///   transcript turn).
fn latest_clear_line_index(buffer: &Buffer) -> Option<usize> {
    let clear_turn = latest_clear_boundary(buffer);
    let mut clear_turn_idx = None;
    let mut reset_session_idx = None;
    let mut prev_session: Option<(&str, &str, &str, &str, &str)> = None;

    for (idx, line) in buffer.lines().enumerate() {
        match &line.body {
            Body::Start { turn, .. } if Some(*turn) == clear_turn => {
                clear_turn_idx = Some(idx);
            }
            Body::Session { harness, native, cwd } => {
                if native.is_empty()
                    && let Some((p_by, p_dev, p_harness, p_native, p_cwd)) = prev_session
                    && !p_native.is_empty()
                    && p_by == line.by
                    && p_dev == line.device
                    && p_harness == harness
                    && same_cwd_path(p_cwd, Path::new(cwd))
                {
                    reset_session_idx = Some(idx);
                }
                prev_session = Some((&line.by, &line.device, harness, native, cwd));
            }
            _ => {}
        }
    }

    match (clear_turn_idx, reset_session_idx) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Returns a [`Buffer`] trimmed to only the conversation after the latest `/clear` boundary,
/// preserving `Session` and `Grant` metadata lines so host/session discovery continues to work.
pub fn buffer_since_last_clear(buffer: &Buffer) -> Buffer {
    let Some(cut_idx) = latest_clear_line_index(buffer) else {
        return buffer.clone();
    };

    let active_turns: HashSet<Uuid> = buffer.turns().into_iter().map(|t| t.id).collect();
    let active_after_clear: HashSet<Uuid> = buffer
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| match &line.body {
            Body::Start { turn, .. } if idx > cut_idx && active_turns.contains(turn) => Some(*turn),
            _ => None,
        })
        .collect();

    let mut out = Buffer::default();
    for (idx, line) in buffer.lines().enumerate() {
        match &line.body {
            Body::Session { .. } | Body::Grant { .. } => out.push(line.clone()),
            Body::Fork { .. } => {}
            Body::Start { turn, .. }
            | Body::Item { turn, .. }
            | Body::End { turn, .. }
            | Body::Delivered { turn }
            | Body::Rewind { turn } => {
                if idx > cut_idx && active_after_clear.contains(turn) {
                    out.push(line.clone());
                }
            }
            Body::Task { turn, .. } | Body::Artifact { turn, .. } => {
                if idx > cut_idx && turn.is_none_or(|t| active_after_clear.contains(&t)) {
                    out.push(line.clone());
                }
            }
        }
    }
    out
}

/// Escapes leading `/command` tokens in handoff seed text using a word-joiner (`/\u{2060}`)
/// so harnesses like Antigravity never accidentally execute quoted slash commands inside
/// historical context.
///
/// Filesystem paths containing further slashes (such as `/Users/travis/repo`) and already-escaped
/// tokens (`/\u{2060}plan`) are left untouched.
pub fn escape_leading_slash_commands(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for chunk in text.split_inclusive('\n') {
        let (line, newline) = match chunk.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (chunk, ""),
        };
        let bytes = line.as_bytes();
        // Skip leading whitespace plus optional markdown quote / list prefixes (`> `, `- `, `* `).
        let mut idx = 0;
        loop {
            while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t') {
                idx += 1;
            }
            if idx + 1 < bytes.len()
                && matches!(bytes[idx], b'>' | b'-' | b'*')
                && matches!(bytes[idx + 1], b' ' | b'\t')
            {
                idx += 2;
                continue;
            }
            break;
        }

        if let Some(rest) = line.get(idx..).and_then(|s| s.strip_prefix('/'))
            && is_slash_command_tail(rest)
        {
            out.push_str(&line[..idx]);
            out.push('/');
            out.push(WORD_JOINER);
            out.push_str(rest);
        } else {
            out.push_str(line);
        }
        out.push_str(newline);
    }
    out
}

/// Returns `true` when `rest` (immediately following `/`) starts with a slash-command token
/// (`[A-Za-z][A-Za-z0-9_-]*`) not followed by another `/` (which would indicate a file path).
fn is_slash_command_tail(rest: &str) -> bool {
    let mut chars = rest.chars();
    let Some(first) = chars.next() else { return false };
    if first == WORD_JOINER || !first.is_ascii_alphabetic() {
        return false;
    }
    for ch in chars {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            continue;
        }
        // Immediately followed by `/` means a filesystem path like `/usr/bin` or `/repo/src`.
        return ch != '/';
    }
    true
}

/// Checks whether `to_harness` already has an earlier non-empty native session on `(to_by,
/// to_device, to_cwd)` after any `/clear` boundary (and not invalidated by a rewind), and if so
/// returns a [`DeltaHandoff`] containing ONLY the turns that occurred since that harness last ran.
///
/// Returns `None` when no resumable native session exists on this device & `cwd`, signaling the
/// caller to start a fresh native session with a full [`build_handoff_seed`].
pub fn delta_since_target_last_seen(
    buffer: &Buffer, to_by: &str, to_device: &str, to_harness: Harness, to_cwd: &Path,
    note: Option<&str>,
) -> Option<DeltaHandoff> {
    let effective = buffer_since_last_clear(buffer);
    let active_turns = effective.turns();
    if active_turns.is_empty() {
        return None;
    }

    // Track which non-empty native session owned each active turn, handling both:
    // - `Body::Session` written before `Body::Start` (resumed sessions / tests), and
    // - `Body::Session` written between `Body::Start` and `Body::End` (fresh session Init in host).
    // Also mark any native session whose turns were rewound via `Body::Rewind` as tainted so we
    // never resume a stale native transcript containing rewound turns.
    let mut active_owners: Vec<(Uuid, Option<SessionRef>)> = Vec::new();
    let mut current_session: Option<SessionRef> = None;
    let mut open_turn: Option<Uuid> = None;
    let mut tainted_natives: HashSet<String> = HashSet::new();

    for line in effective.lines() {
        match &line.body {
            Body::Session { harness, native, cwd } => {
                if native.is_empty() {
                    current_session = None;
                } else {
                    let sref = SessionRef {
                        by: line.by.clone(),
                        device: line.device.clone(),
                        harness: harness.clone(),
                        native: native.clone(),
                        cwd: cwd.clone(),
                    };
                    current_session = Some(sref.clone());
                    if let Some(open) = open_turn
                        && let Some((_, owner)) =
                            active_owners.iter_mut().rev().find(|(t, _)| *t == open)
                    {
                        *owner = Some(sref);
                    }
                }
            }
            Body::Start { turn, .. } => {
                active_owners.push((*turn, current_session.clone()));
                open_turn = Some(*turn);
            }
            Body::End { turn, .. } => {
                if open_turn == Some(*turn) {
                    open_turn = None;
                }
            }
            Body::Rewind { turn } => {
                if let Some(pos) = active_owners.iter().position(|(t, _)| *t == *turn) {
                    for (rewound_turn, owner) in active_owners.drain(pos..) {
                        if open_turn == Some(rewound_turn) {
                            open_turn = None;
                        }
                        if let Some(sref) = owner {
                            tainted_natives.insert(sref.native);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let (last_idx, last_seen_turn, matched_session) = active_owners
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, (turn_id, owner))| {
            let sref = owner.as_ref()?;
            if sref.by == to_by
                && sref.device == to_device
                && sref.harness == to_harness.id()
                && !sref.native.is_empty()
                && !tainted_natives.contains(&sref.native)
                && same_cwd_path(&sref.cwd, to_cwd)
            {
                Some((idx, *turn_id, sref.clone()))
            } else {
                None
            }
        })?;

    let delta_turn_ids: Vec<Uuid> = active_owners[last_idx + 1..]
        .iter()
        .map(|(t, _)| *t)
        .collect();
    let delta_turns = delta_turn_ids.len();

    let trimmed_note = note.map(str::trim).filter(|n| !n.is_empty());
    if delta_turns == 0 && trimmed_note.is_none() {
        return Some(DeltaHandoff {
            native: matched_session.native,
            last_seen_turn,
            delta_turns: 0,
            seed: String::new(),
        });
    }

    let seed = render_budgeted_seed(
        &effective,
        Some(&delta_turn_ids),
        trimmed_note,
        true,
        last_idx + 1,
    );

    Some(DeltaHandoff {
        native: matched_session.native,
        last_seen_turn,
        delta_turns,
        seed,
    })
}

/// Builds a portable, 64 KiB-budgeted, slash-command-safe handoff seed for a harness taking over
/// `buffer` in place.
///
/// Respects `/clear` reset boundaries, always preserves the first user request + most recent
/// turns + edited file summary, drops bulky tool outputs before dropping turns, appends an
/// on-demand recall note when earlier turns are omitted, and escapes leading `/command` tokens
/// with `/\u{2060}` for Antigravity safety.
pub fn build_handoff_seed(buffer: &Buffer, note: Option<&str>) -> String {
    let effective = buffer_since_last_clear(buffer);
    let trimmed_note = note.map(str::trim).filter(|n| !n.is_empty());
    render_budgeted_seed(&effective, None, trimmed_note, false, 0)
}

/// Renders either a full handoff seed (`only_turns = None`) or a delta handoff seed
/// (`only_turns = Some(&delta_ids)`) strictly within [`MAX_HANDOFF_SEED_BYTES`].
fn render_budgeted_seed(
    buffer: &Buffer, only_turns: Option<&[Uuid]>, note: Option<&str>, is_delta: bool,
    prior_seen_count: usize,
) -> String {
    let only_set: Option<HashSet<Uuid>> = only_turns.map(|ids| ids.iter().copied().collect());
    let turns: Vec<_> = buffer
        .turns()
        .into_iter()
        .filter(|turn| only_set.as_ref().is_none_or(|set| set.contains(&turn.id)))
        .collect();

    // 1. Build fixed metadata suffix (`<handoff-context>` + `<handoff-notes>`), escaped first.
    let context_block = build_handoff_context_block(buffer, only_set.as_ref());
    let mut notes_block = match note {
        Some(n) => format!(
            "\n\n<handoff-notes>\n{}\n</handoff-notes>",
            escape_leading_slash_commands(n)
        ),
        None => String::new(),
    };

    // 2. Build `<thread-history>` header and footer.
    let header = build_history_header(buffer, is_delta, prior_seen_count, turns.len());
    let footer = "</thread-history>";

    // Guard against pathological giant notes blowing the entire 64 KiB cap.
    let max_notes_bytes = MAX_HANDOFF_SEED_BYTES / 3;
    if notes_block.len() > max_notes_bytes {
        let mut inner = escape_leading_slash_commands(note.unwrap_or_default());
        let overhead = "\n\n<handoff-notes>\n\n[handoff note truncated]\n</handoff-notes>".len();
        inner = truncate_utf8_bytes(&inner, max_notes_bytes.saturating_sub(overhead)).to_string();
        notes_block = format!(
            "\n\n<handoff-notes>\n{inner}\n[handoff note truncated]\n</handoff-notes>"
        );
    }

    let fixed_overhead = header.len() + footer.len() + context_block.len() + notes_block.len();
    let turns_budget = MAX_HANDOFF_SEED_BYTES.saturating_sub(fixed_overhead);

    // 3. Render turn blocks at full detail (Tier 0) and compact detail (Tier 1: tool outputs &
    //    subagent reports dropped first while preserving user prompts, answers, and file diffs).
    let full_blocks: Vec<String> = turns
        .iter()
        .map(|turn| render_turn_block(buffer, turn, false, TURN_FULL_MAX_BYTES))
        .collect();

    let total_full: usize = full_blocks.iter().map(|b| b.len() + 1).sum();
    let body = if total_full <= turns_budget {
        join_turn_blocks(&full_blocks, 0..full_blocks.len(), false, 0, false)
    } else {
        // Tier 1: strip bulky tool outputs and subagent reports first before dropping any turns.
        let compact_blocks: Vec<String> = turns
            .iter()
            .map(|turn| render_turn_block(buffer, turn, true, TURN_COMPACT_MAX_BYTES))
            .collect();
        let total_compact: usize = compact_blocks.iter().map(|b| b.len() + 1).sum();
        let compact_note = "\n[Verbose tool outputs were omitted to fit the 64 KiB handoff budget. Full outputs remain in this .thread file.]\n";
        if total_compact + compact_note.len() <= turns_budget {
            let mut s = join_turn_blocks(&compact_blocks, 0..compact_blocks.len(), false, 0, false);
            s.push_str(compact_note);
            s
        } else {
            // Tier 2: preserve Turn 0 (first user request, for full handoffs) + as many most
            // recent turns as fit, and emit an on-demand recall note naming the omitted turn count.
            pack_turns_with_recall_note(&compact_blocks, turns_budget, !is_delta)
        }
    };

    let mut out = String::with_capacity(
        (header.len() + body.len() + footer.len() + context_block.len() + notes_block.len())
            .min(MAX_HANDOFF_SEED_BYTES),
    );
    out.push_str(&header);
    out.push_str(&body);
    out.push_str(footer);
    out.push_str(&context_block);
    out.push_str(&notes_block);

    if out.len() > MAX_HANDOFF_SEED_BYTES {
        out = clamp_seed_to_budget(&out, MAX_HANDOFF_SEED_BYTES);
    }
    out
}

fn build_history_header(
    buffer: &Buffer, is_delta: bool, prior_seen_count: usize, delta_turn_count: usize,
) -> String {
    let mut header = String::from("<thread-history>\n");
    if is_delta {
        header.push_str(&format!(
            "Resuming your earlier native session on this thread ({prior_seen_count} prior turn(s) \
             are already in your session context). Since your last turn, {delta_turn_count} \
             turn(s) occurred on another harness. Here is only what happened since then:\n"
        ));
        return header;
    }

    let prev_session = last_active_session(buffer);
    match prev_session {
        Some(s) => header.push_str(&format!(
            "This conversation continues a thread that ran as a session on {}'s device {}, in \
             {}. That session isn't available here, so this is its record",
            s.by, s.device, s.cwd
        )),
        None => header.push_str("This conversation continues an earlier thread. This is its record"),
    }
    header.push_str(
        ": what was asked, what was run and changed, and what was answered. The files here may \
         not be the ones it worked on. Check before relying on what it says about them.\n",
    );
    if let Some(fork) = buffer.fork() {
        header.push_str("\nThat thread itself continued an earlier one, with this to go on:\n\n");
        let inherited_raw = truncate_utf8_bytes(fork.seed, TURN_COMPACT_MAX_BYTES);
        header.push_str(&escape_leading_slash_commands(inherited_raw));
        header.push('\n');
    }
    header
}

fn build_handoff_context_block(buffer: &Buffer, only_turns: Option<&HashSet<Uuid>>) -> String {
    let mut context_lines: Vec<String> = Vec::new();
    if let Some(session) = last_active_session(buffer) {
        let harness = Harness::named(session.harness)
            .map(Harness::title)
            .unwrap_or(session.harness);
        context_lines.push(format!(
            "Previous active session: {harness} on {}'s device {} in `{}`.",
            session.by, session.device, session.cwd
        ));
    }

    let latest_checkout = buffer
        .turns()
        .into_iter()
        .filter(|t| only_turns.is_none_or(|set| set.contains(&t.id)))
        .rev()
        .find_map(|turn| turn.checkout)
        .or_else(|| buffer.turns().iter().rev().find_map(|turn| turn.checkout));
    if let Some(checkout) = latest_checkout {
        let dirty = if checkout.dirty { ", dirty working tree" } else { ", clean working tree" };
        context_lines.push(format!(
            "Latest recorded git checkout: `{}` on branch `{}`{dirty}.",
            checkout.commit, checkout.branch
        ));
    }

    let edits = recent_file_edits(buffer, only_turns);
    if !edits.is_empty() {
        context_lines.push("Recently edited files in this thread:".to_string());
        for (path, added, removed) in edits {
            context_lines.push(format!("- `{path}` (+{added} −{removed})"));
        }
    }

    if context_lines.is_empty() {
        return String::new();
    }

    let mut out = String::from("\n\n<handoff-context>\n");
    for line in context_lines {
        out.push_str(&escape_leading_slash_commands(&line));
        out.push('\n');
    }
    out.push_str("</handoff-context>");
    out
}

fn render_turn_block(
    buffer: &Buffer, turn: &lb_rs::model::thread::Turn<'_>, compact: bool, max_bytes: usize,
) -> String {
    let prompt_escaped = escape_leading_slash_commands(turn.prompt);
    let mut block = match turn.from {
        None => format!("## {} asked\n\n{}\n", turn.start.by, prompt_escaped),
        Some(_) => format!("## The agent went on by itself\n\n({})\n", prompt_escaped),
    };
    if let Some(c) = turn.checkout {
        let dirty = if c.dirty { ", with uncommitted changes" } else { "" };
        block.push_str(&format!("\n(The code was at {} on {}{dirty}.)\n", c.commit, c.branch));
    }

    let mut subagents: HashMap<&str, &str> = HashMap::new();
    for line in buffer.lines() {
        let Body::Item { turn: of, agent: None, item } = &line.body else { continue };
        if *of != turn.id {
            continue;
        }
        match item {
            Item::Said { text, .. } => {
                let escaped = escape_leading_slash_commands(text);
                block.push_str(&format!("\n{escaped}\n"));
            }
            Item::Subagent { agent, title, .. } => {
                subagents.insert(agent, title);
            }
            Item::Result { call, ok, detail } => match detail {
                Detail::Command { command, output, .. } => {
                    let failed = if *ok { "" } else { " (it failed)" };
                    if compact {
                        block.push_str(&format!("\nRan `{command}`{failed}\n"));
                    } else {
                        let (tail, _) = crate::claude::tail(output, OUTPUT_MAX);
                        let escaped = escape_leading_slash_commands(&tail);
                        block.push_str(&format!("\nRan `{command}`{failed}:\n{escaped}\n"));
                    }
                }
                Detail::Diff { path, added, removed, .. } => {
                    block.push_str(&format!("\nChanged {path} (+{added} −{removed})\n"));
                }
                Detail::Text { text, .. } => {
                    if let Some(title) = subagents.get(call.as_str()) {
                        if compact {
                            block.push_str(&format!("\nA subagent ({title}) reported.\n"));
                        } else {
                            let escaped = escape_leading_slash_commands(text);
                            block.push_str(&format!(
                                "\nA subagent ({title}) reported:\n{escaped}\n"
                            ));
                        }
                    }
                }
                Detail::None | Detail::Unknown => {}
            },
            // Reasoning (`Item::Thought`) and read-only calls are never copied into handoff seeds.
            Item::Compacted { .. }
            | Item::Thought { .. }
            | Item::Call { .. }
            | Item::Picture { .. }
            | Item::Unknown => {}
        }
    }

    match turn.end {
        Some((_, Outcome::Done | Outcome::Steered)) => {}
        Some((_, Outcome::Stopped)) => block.push_str("\n(This turn was stopped.)\n"),
        Some((_, Outcome::Failed)) => block.push_str("\n(This turn failed.)\n"),
        Some((_, Outcome::Lost | Outcome::Unknown)) | None => {
            block.push_str("\n(This turn never finished.)\n")
        }
    }

    let suffix = "\n[the rest of this turn is left out]\n";
    if block.len() > max_bytes {
        let keep = max_bytes.saturating_sub(suffix.len());
        block = truncate_utf8_bytes(&block, keep).to_string();
        block.push_str(suffix);
    }
    block
}

fn join_turn_blocks(
    blocks: &[String], range: std::ops::Range<usize>, include_first: bool, omitted: usize,
    recall_at_start: bool,
) -> String {
    let mut out = String::new();
    let recall = |n: usize| {
        format!(
            "\n[{n} earlier turn(s) omitted to fit the 64 KiB handoff budget. \
             The complete history is preserved in this .thread file for on-demand recall.]\n"
        )
    };
    if include_first
        && let Some(first) = blocks.first()
    {
        out.push('\n');
        out.push_str(first);
    }
    if omitted > 0 && (include_first || recall_at_start) {
        out.push_str(&recall(omitted));
    }
    for block in &blocks[range] {
        out.push('\n');
        out.push_str(block);
    }
    out
}

fn pack_turns_with_recall_note(
    blocks: &[String], budget: usize, keep_first: bool,
) -> String {
    if blocks.is_empty() || budget == 0 {
        return String::new();
    }

    let recall_reserve = 220usize;
    let effective_budget = budget.saturating_sub(recall_reserve);

    if keep_first {
        let mut first_block = blocks[0].clone();
        let max_first = FIRST_TURN_PRESSURE_MAX_BYTES.min(effective_budget / 2);
        if first_block.len() > max_first && max_first > 64 {
            let suffix = "\n[first turn truncated]\n";
            let trimmed = truncate_utf8_bytes(&first_block, max_first.saturating_sub(suffix.len()));
            first_block = format!("{trimmed}{suffix}");
        }

        let mut remaining = effective_budget.saturating_sub(first_block.len() + 1);
        let mut from = blocks.len();
        while from > 1 {
            let needed = blocks[from - 1].len() + 1;
            if needed <= remaining {
                remaining -= needed;
                from -= 1;
            } else {
                break;
            }
        }

        // Always try to include at least a truncated tail of the most recent turn if `blocks.len() > 1`.
        let mut adjusted_blocks = blocks.to_vec();
        adjusted_blocks[0] = first_block;
        if from == adjusted_blocks.len() && adjusted_blocks.len() > 1 && remaining > 128 {
            let last_idx = adjusted_blocks.len() - 1;
            let suffix = "\n[latest turn truncated]\n";
            let keep = remaining.saturating_sub(suffix.len() + 1);
            let trimmed = truncate_utf8_bytes(&adjusted_blocks[last_idx], keep);
            adjusted_blocks[last_idx] = format!("{trimmed}{suffix}");
            from = last_idx;
        }

        let omitted = from.saturating_sub(1);
        join_turn_blocks(&adjusted_blocks, from..adjusted_blocks.len(), true, omitted, false)
    } else {
        // Delta handoff: keep as many of the most recent delta turns as fit.
        let mut remaining = effective_budget;
        let mut from = blocks.len();
        while from > 0 {
            let needed = blocks[from - 1].len() + 1;
            if needed <= remaining {
                remaining -= needed;
                from -= 1;
            } else {
                break;
            }
        }
        let mut adjusted_blocks = blocks.to_vec();
        if from == adjusted_blocks.len() && !adjusted_blocks.is_empty() && remaining > 128 {
            let last_idx = adjusted_blocks.len() - 1;
            let suffix = "\n[latest turn truncated]\n";
            let keep = remaining.saturating_sub(suffix.len() + 1);
            let trimmed = truncate_utf8_bytes(&adjusted_blocks[last_idx], keep);
            adjusted_blocks[last_idx] = format!("{trimmed}{suffix}");
            from = last_idx;
        }
        join_turn_blocks(&adjusted_blocks, from..adjusted_blocks.len(), false, from, true)
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn clamp_seed_to_budget(seed: &str, max_bytes: usize) -> String {
    if seed.len() <= max_bytes {
        return seed.to_string();
    }
    let marker = "\n[handoff seed truncated to 64 KiB budget]";
    let keep = max_bytes.saturating_sub(marker.len());
    let prefix = truncate_utf8_bytes(seed, keep);
    format!("{prefix}{marker}")
}

fn last_active_session(buffer: &Buffer) -> Option<Session<'_>> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Session { harness, native, cwd } if !native.is_empty() => {
                Some(Session { by: &line.by, device: &line.device, harness, native, cwd })
            }
            _ => None,
        })
        .last()
        .or_else(|| latest_session(buffer))
}

fn same_cwd_path(recorded_cwd: &str, target_cwd: &Path) -> bool {
    let rec_path = Path::new(recorded_cwd.trim());
    if rec_path.as_os_str().is_empty() {
        return false;
    }
    if rec_path == target_cwd {
        return true;
    }
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(rec_path), std::fs::canonicalize(target_cwd)) {
        return a == b;
    }
    normalize_path_for_compare(rec_path) == normalize_path_for_compare(target_cwd)
}

fn normalize_path_for_compare(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Validates that `buffer` can be handed off right now and builds a [`HandoffPlan`].
///
/// Refuses handoff with [`HandoffError::ActiveTurn`] if any turn is currently open, or
/// [`HandoffError::ActiveTask`] if another host still has a running background task.
/// For same-machine handoffs where `to_cwd` is `None`, the previous session's exact `cwd` is
/// preserved automatically. When switching back to a harness that already has an earlier
/// non-empty native session on this device & `cwd`, populates [`HandoffPlan::resume_native`]
/// and builds a delta seed covering only the turns since it last ran.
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

    let (seed, resume_native, is_delta) = match delta_since_target_last_seen(
        buffer,
        &to_by,
        &to_device,
        to_harness,
        &to_cwd,
        note_owned.as_deref(),
    ) {
        Some(delta) => (delta.seed, Some(delta.native), true),
        None => (build_handoff_seed(buffer, note_owned.as_deref()), None, false),
    };

    Ok(HandoffPlan {
        kind,
        from,
        to_by,
        to_device,
        to_harness,
        to_cwd,
        note: note_owned,
        seed,
        resume_native,
        is_delta,
    })
}

/// Switches a thread's active harness (or claims ownership on another machine with a prepared
/// worktree) **in place** inside the same `.thread` document.
///
/// Acquires the local thread lease, syncs the latest buffer, refuses if any turn is still open,
/// verifies `to_cwd` exists on disk, appends a new [`Body::Session`] with `native: ""` so the
/// next turn starts a fresh native session (or resumes an earlier native session for this harness
/// with a delta seed), and returns the [`HandoffPlan`].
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
fn recent_file_edits(
    buffer: &Buffer, only_turns: Option<&HashSet<Uuid>>,
) -> Vec<(String, u32, u32)> {
    let active_turns: HashSet<Uuid> = buffer.turns().into_iter().map(|t| t.id).collect();
    let mut order: Vec<String> = Vec::new();
    let mut totals: HashMap<String, (u32, u32)> = HashMap::new();

    for line in buffer.lines() {
        let Body::Item {
            turn,
            agent: None,
            item: Item::Result { ok: true, detail: Detail::Diff { path, added, removed, .. }, .. },
        } = &line.body
        else {
            continue;
        };
        if !active_turns.contains(turn) {
            continue;
        }
        if only_turns.is_some_and(|set| !set.contains(turn)) {
            continue;
        }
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

    #[test]
    fn escape_leading_slash_commands_protects_antigravity_and_preserves_paths() {
        let input = "/plan refactor\n  /compact now\n> /grill-me\n/Users/travis/repo\n</thread-history>\nnormal /plan inline";
        let escaped = escape_leading_slash_commands(input);
        assert_eq!(
            escaped,
            "/\u{2060}plan refactor\n  /\u{2060}compact now\n> /\u{2060}grill-me\n/Users/travis/repo\n</thread-history>\nnormal /plan inline"
        );
        // Must be idempotent.
        assert_eq!(escape_leading_slash_commands(&escaped), escaped);
    }

    #[test]
    fn clear_boundary_stops_handoff_seed_before_reset() {
        let mut buffer = Buffer::default();
        let me = Me { by: "alice".into(), device: "mac".into() };
        buffer.push(me.line(Body::Session {
            harness: "claude_code".into(),
            native: "c1".into(),
            cwd: "/repo".into(),
        }));
        let t1 = Uuid::new_v4();
        buffer.push(me.line(Body::Start {
            turn: t1,
            prompt: "ancient pre-clear secret".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buffer.push(me.line(Body::Item {
            turn: t1,
            agent: None,
            item: Item::Said { text: "ancient answer".into(), model: "m".into() },
        }));
        buffer.push(me.line(Body::End { turn: t1, outcome: Outcome::Done, detail: None }));

        for cl in clear_boundary_lines(&me) {
            buffer.push(cl);
        }

        let t2 = Uuid::new_v4();
        buffer.push(me.line(Body::Start {
            turn: t2,
            prompt: "fresh post-clear request".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buffer.push(me.line(Body::Item {
            turn: t2,
            agent: None,
            item: Item::Said { text: "fresh answer".into(), model: "m".into() },
        }));
        buffer.push(me.line(Body::End { turn: t2, outcome: Outcome::Done, detail: None }));

        assert!(latest_clear_boundary(&buffer).is_some());
        let seed = build_handoff_seed(&buffer, None);
        assert!(seed.contains("fresh post-clear request"));
        assert!(seed.contains("fresh answer"));
        assert!(!seed.contains("ancient pre-clear secret"));
        assert!(!seed.contains("ancient answer"));

        // If a post-clear turn ran on Codex instead of Claude, Claude's pre-clear native session
        // must NOT be resumable via `delta_since_target_last_seen`.
        let mut switched = Buffer::default();
        switched.push(me.line(Body::Session {
            harness: "claude_code".into(),
            native: "c1".into(),
            cwd: "/repo".into(),
        }));
        switched.push(me.line(Body::Start {
            turn: t1,
            prompt: "pre-clear claude".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        switched.push(me.line(Body::End { turn: t1, outcome: Outcome::Done, detail: None }));
        for cl in clear_boundary_lines(&me) {
            switched.push(cl);
        }
        switched.push(me.line(Body::Session {
            harness: "codex".into(),
            native: "x1".into(),
            cwd: "/repo".into(),
        }));
        switched.push(me.line(Body::Start {
            turn: t2,
            prompt: "post-clear codex".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        switched.push(me.line(Body::End { turn: t2, outcome: Outcome::Done, detail: None }));

        assert_eq!(
            delta_since_target_last_seen(
                &switched,
                "alice",
                "mac",
                Harness::ClaudeCode,
                Path::new("/repo"),
                None,
            ),
            None
        );
    }

    #[test]
    fn same_host_session_reset_acts_as_clear_boundary() {
        let me = Me { by: "alice".into(), device: "mac".into() };
        let t1 = Uuid::new_v4();
        let mut buf = Buffer::default();
        buf.push(me.line(Body::Session {
            harness: "claude_code".into(),
            native: "c1".into(),
            cwd: "/repo".into(),
        }));
        buf.push(me.line(Body::Start {
            turn: t1,
            prompt: "before reset".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buf.push(me.line(Body::End { turn: t1, outcome: Outcome::Done, detail: None }));
        // Same `(by, device, harness, cwd)` with `native: ""` represents in-place `/clear`.
        buf.push(me.line(Body::Session {
            harness: "claude_code".into(),
            native: String::new(),
            cwd: "/repo".into(),
        }));

        assert!(buffer_since_last_clear(&buf).turns().is_empty());
        assert_eq!(
            delta_since_target_last_seen(
                &buf,
                "alice",
                "mac",
                Harness::ClaudeCode,
                Path::new("/repo"),
                None,
            ),
            None
        );
    }
}
