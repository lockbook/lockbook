//! Harness-agnostic git checkpoint capture and worktree materialization for cross-machine
//! and cross-user session movement.
//!
//! At the end of a turn (or when handing off a session), [`capture_git_checkpoint`] records
//! the repository's base commit reachable on `origin`, a binary diff from that base commit to
//! the working tree, and any non-gitignored untracked files under [`MAX_UNTRACKED_FILE_BYTES`].
//! On the receiving machine, [`materialize_worktree`] fetches the base commit if needed, creates
//! an isolated git worktree, applies the patch deterministically, restores untracked files, and
//! returns a [`WorktreeHandoffReport`] with actionable instructions for the receiving agent if
//! any hunk conflicted or any file was skipped.

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use uuid::Uuid;

/// Maximum size (in bytes) of an individual untracked file included in a [`GitCheckpoint`].
/// Larger untracked files are omitted and listed in [`GitCheckpoint::skipped_files`].
pub const MAX_UNTRACKED_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum raw size (in bytes) of a T3-style git handoff bundle (`50 MiB`).
pub const MAX_HANDOFF_BUNDLE_BYTES: usize = 50 * 1024 * 1024;

/// Rolling artifact name used by [`crate::host`] when `capture_git_checkpoint` is enabled.
pub const HANDOFF_BUNDLE_ARTIFACT_NAME: &str = "handoff_bundle.json";

/// Maximum serialized JSON size for a [`HandoffBundleManifest`] with base64-encoded bundle bytes.
const MAX_HANDOFF_MANIFEST_JSON_BYTES: usize = 72 * 1024 * 1024;

/// Maximum decoded size (in bytes) of a checkpoint patch payload.
pub const MAX_PATCH_BYTES: usize = 64 * 1024 * 1024;

/// Maximum decoded size (in bytes) of a serialized [`GitCheckpoint`] JSON document.
pub const MAX_CHECKPOINT_JSON_BYTES: usize = 128 * 1024 * 1024;

/// Maximum aggregate decoded size (in bytes) restored from a single [`GitCheckpoint`].
pub const MAX_TOTAL_RESTORED_BYTES: usize = 128 * 1024 * 1024;

/// Maximum number of untracked files accepted when materializing a [`GitCheckpoint`].
pub const MAX_UNTRACKED_FILE_COUNT: usize = 4096;

/// Upper bound on initial `Vec::with_capacity` during untrusted blob decompression.
const MAX_INITIAL_DECODE_CAPACITY: usize = 1024 * 1024;

/// Minimum payload size (in bytes) before attempting gzip compression.
const COMPRESS_THRESHOLD_BYTES: usize = 256;

#[cfg(unix)]
const HOOKS_DISABLED_CONFIG: &str = "core.hooksPath=/dev/null";
#[cfg(not(unix))]
const HOOKS_DISABLED_CONFIG: &str = "core.hooksPath=NUL";

const SAFE_GIT_FLAGS: &[&str] = &[
    "-c",
    HOOKS_DISABLED_CONFIG,
    "-c",
    "submodule.recurse=false",
    "-c",
    "filter.lfs.smudge=",
    "-c",
    "filter.lfs.process=",
];

#[derive(Debug)]
pub enum WorktreeError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Base64(base64::DecodeError),
    MissingPath(PathBuf),
    NotAGitRepo(PathBuf),
    TargetExists(PathBuf),
    UnsafePath(String),
    InvalidCommit(String),
    InvalidBranch(String),
    PayloadTooLarge { kind: &'static str, max_bytes: usize },
    TooManyFiles { count: usize, max_files: usize },
    MissingBaseCommit { commit: String, detail: String },
    BundleTooLarge { bytes: usize, max_bytes: usize },
    BranchDiverged { branch: String, local_oid: String, incoming_oid: String },
    InvalidBundle(String),
    DirtyWorktree(PathBuf),
    ActiveWorktree(PathBuf),
    CheckpointNotFound { thread_id: Uuid, turn_id: Uuid },
    Git { args: Vec<String>, detail: String },
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorktreeError::Io(err) => write!(f, "{err}"),
            WorktreeError::Json(err) => write!(f, "invalid git checkpoint JSON: {err}"),
            WorktreeError::Base64(err) => write!(f, "invalid base64 payload in checkpoint: {err}"),
            WorktreeError::MissingPath(path) => {
                write!(f, "path does not exist: {}", path.display())
            }
            WorktreeError::NotAGitRepo(path) => {
                write!(f, "not a git repository: {}", path.display())
            }
            WorktreeError::TargetExists(path) => {
                write!(f, "target worktree path already exists: {}", path.display())
            }
            WorktreeError::UnsafePath(path) => {
                write!(f, "refusing to restore unsafe path from checkpoint: {path}")
            }
            WorktreeError::InvalidCommit(commit) => {
                write!(f, "invalid git commit OID: {commit}")
            }
            WorktreeError::InvalidBranch(branch) => {
                write!(f, "invalid git branch name: {branch}")
            }
            WorktreeError::PayloadTooLarge { kind, max_bytes } => {
                write!(f, "checkpoint {kind} exceeds maximum allowed size of {max_bytes} bytes")
            }
            WorktreeError::TooManyFiles { count, max_files } => {
                write!(f, "checkpoint contains {count} untracked files (maximum is {max_files})")
            }
            WorktreeError::MissingBaseCommit { commit, detail } => {
                write!(f, "base commit {commit} is not available locally or on origin: {detail}")
            }
            WorktreeError::BundleTooLarge { .. } => {
                write!(f, "Bundle exceeds 50 MiB — push the branch, then hand off again.")
            }
            WorktreeError::BranchDiverged { branch, local_oid, incoming_oid } => {
                let short_local: String = local_oid.chars().take(12).collect();
                let short_incoming: String = incoming_oid.chars().take(12).collect();
                write!(
                    f,
                    "local branch `{branch}` ({short_local}) has diverged from incoming handoff tip ({short_incoming}); refusing to overwrite local commits"
                )
            }
            WorktreeError::InvalidBundle(detail) => {
                write!(f, "invalid handoff git bundle: {detail}")
            }
            WorktreeError::DirtyWorktree(path) => {
                write!(f, "refusing to prune dirty worktree: {}", path.display())
            }
            WorktreeError::ActiveWorktree(path) => {
                write!(f, "refusing to prune active or protected worktree: {}", path.display())
            }
            WorktreeError::CheckpointNotFound { thread_id, turn_id } => {
                write!(f, "no local checkpoint found for thread {thread_id} turn {turn_id}")
            }
            WorktreeError::Git { args, detail } => {
                write!(f, "git {} failed: {detail}", args.join(" "))
            }
        }
    }
}

impl std::error::Error for WorktreeError {}

impl From<std::io::Error> for WorktreeError {
    fn from(err: std::io::Error) -> Self {
        WorktreeError::Io(err)
    }
}

impl From<serde_json::Error> for WorktreeError {
    fn from(err: serde_json::Error) -> Self {
        WorktreeError::Json(err)
    }
}

impl From<base64::DecodeError> for WorktreeError {
    fn from(err: base64::DecodeError) -> Self {
        WorktreeError::Base64(err)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Compression {
    None,
    Gzip,
}

/// Binary payload stored inside a serializable [`GitCheckpoint`], optionally gzip-compressed.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct EncodedBlob {
    pub compression: Compression,
    pub data_base64: String,
    pub uncompressed_len: usize,
}

impl EncodedBlob {
    pub fn empty() -> Self {
        Self { compression: Compression::None, data_base64: String::new(), uncompressed_len: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.uncompressed_len == 0
    }

    pub fn encode(raw: &[u8]) -> Result<Self, WorktreeError> {
        if raw.is_empty() {
            return Ok(Self::empty());
        }
        if raw.len() >= COMPRESS_THRESHOLD_BYTES {
            let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(raw)?;
            let compressed = encoder.finish()?;
            if compressed.len() < raw.len() {
                return Ok(Self {
                    compression: Compression::Gzip,
                    data_base64: base64::encode(&compressed),
                    uncompressed_len: raw.len(),
                });
            }
        }
        Ok(Self {
            compression: Compression::None,
            data_base64: base64::encode(raw),
            uncompressed_len: raw.len(),
        })
    }

    pub fn decode(&self) -> Result<Vec<u8>, WorktreeError> {
        self.decode_limited(MAX_PATCH_BYTES)
    }

    pub fn decode_limited(&self, max_bytes: usize) -> Result<Vec<u8>, WorktreeError> {
        if self.uncompressed_len == 0 && self.data_base64.is_empty() {
            return Ok(Vec::new());
        }
        match self.compression {
            Compression::None => {
                let max_b64 = max_bytes.div_ceil(3).saturating_mul(4);
                if self.data_base64.len() > max_b64 {
                    return Err(WorktreeError::PayloadTooLarge { kind: "blob", max_bytes });
                }
                let decoded = base64::decode(&self.data_base64)?;
                if decoded.len() > max_bytes {
                    return Err(WorktreeError::PayloadTooLarge { kind: "blob", max_bytes });
                }
                Ok(decoded)
            }
            Compression::Gzip => {
                let max_compressed = max_bytes.saturating_add(64 * 1024);
                let max_b64 = max_compressed.div_ceil(3).saturating_mul(4);
                if self.data_base64.len() > max_b64 {
                    return Err(WorktreeError::PayloadTooLarge { kind: "gzip blob", max_bytes });
                }
                let decoded = base64::decode(&self.data_base64)?;
                let decoder = GzDecoder::new(&decoded[..]);
                let cap = self
                    .uncompressed_len
                    .min(max_bytes)
                    .min(MAX_INITIAL_DECODE_CAPACITY);
                let mut out = Vec::with_capacity(cap);
                let limit = (max_bytes as u64).saturating_add(1);
                decoder.take(limit).read_to_end(&mut out)?;
                if out.len() > max_bytes {
                    return Err(WorktreeError::PayloadTooLarge { kind: "gzip blob", max_bytes });
                }
                Ok(out)
            }
        }
    }
}

/// A non-gitignored untracked file captured in a [`GitCheckpoint`].
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct CapturedFile {
    /// Path relative to the git repository root using forward slashes.
    pub path: String,
    /// Whether the file had an executable permission bit on Unix.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
    pub content: EncodedBlob,
}

/// A self-contained, serializable snapshot of a git working tree relative to a commit reachable
/// on `origin` (or `HEAD` when no remote is available), suitable for storing as a thread
/// attachment.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct GitCheckpoint {
    /// URL of the `origin` remote, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    /// Absolute path of the repository root where the checkpoint was captured.
    pub repo_root: String,
    /// Relative subpath from `repo_root` if captured from a subdirectory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// Branch name at capture time (`"HEAD"` when detached).
    pub branch: String,
    /// Full 40-character SHA of `HEAD` at capture time.
    pub head_commit: String,
    /// Full 40-character SHA of the nearest commit reachable on `origin`, falling back to
    /// `head_commit` if no `origin` remote or common ancestor exists.
    pub base_commit: String,
    /// Binary git diff from `base_commit` to the working tree.
    pub patch: EncodedBlob,
    /// Captured non-gitignored untracked files (each <= [`MAX_UNTRACKED_FILE_BYTES`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untracked_files: Vec<CapturedFile>,
    /// Untracked paths skipped during capture (e.g. files larger than 2 MiB or non-regular files).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_files: Vec<String>,
}

impl GitCheckpoint {
    pub fn is_clean(&self) -> bool {
        self.patch.is_empty()
            && self.untracked_files.is_empty()
            && self.skipped_files.is_empty()
    }

    pub fn to_json_bytes(&self) -> Result<Vec<u8>, WorktreeError> {
        Ok(serde_json::to_vec(self)?)
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, WorktreeError> {
        if bytes.len() > MAX_CHECKPOINT_JSON_BYTES {
            return Err(WorktreeError::PayloadTooLarge {
                kind: "checkpoint JSON",
                max_bytes: MAX_CHECKPOINT_JSON_BYTES,
            });
        }
        Ok(serde_json::from_slice(bytes)?)
    }

    pub fn to_gzip_bytes(&self) -> Result<Vec<u8>, WorktreeError> {
        let json = self.to_json_bytes()?;
        let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&json)?;
        Ok(encoder.finish()?)
    }

    pub fn from_gzip_bytes(bytes: &[u8]) -> Result<Self, WorktreeError> {
        let decoder = GzDecoder::new(bytes);
        let mut json = Vec::new();
        let limit = (MAX_CHECKPOINT_JSON_BYTES as u64).saturating_add(1);
        decoder.take(limit).read_to_end(&mut json)?;
        if json.len() > MAX_CHECKPOINT_JSON_BYTES {
            return Err(WorktreeError::PayloadTooLarge {
                kind: "checkpoint JSON",
                max_bytes: MAX_CHECKPOINT_JSON_BYTES,
            });
        }
        Self::from_json_bytes(&json)
    }
}

/// Optional settings for [`materialize_worktree_with_options`].
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct WorktreeOptions {
    /// Create a named branch at the base commit instead of a detached HEAD.
    pub branch: Option<String>,
    /// Materialize the worktree at this commit instead of `checkpoint.base_commit`.
    pub base_override: Option<String>,
}

/// Outcome of materializing a [`GitCheckpoint`] into a local git worktree.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WorktreeHandoffReport {
    pub worktree_path: PathBuf,
    pub base_commit: String,
    pub applied_cleanly: bool,
    pub conflicted_files: Vec<String>,
    pub skipped_files: Vec<String>,
    pub agent_handoff_note: String,
}

impl WorktreeHandoffReport {
    /// Returns the agent handoff note when non-empty, ready to pass to
    /// [`crate::handoff::build_handoff_seed`] or [`crate::handoff::plan_handoff`].
    pub fn handoff_note(&self) -> Option<&str> {
        (!self.agent_handoff_note.is_empty()).then_some(self.agent_handoff_note.as_str())
    }
}

/// Captures a harness-agnostic git checkpoint for `dir`.
///
/// Returns `Ok(None)` if `dir` is not inside a git work tree.
pub fn capture_git_checkpoint(dir: &Path) -> Result<Option<GitCheckpoint>, WorktreeError> {
    if !dir.exists() {
        return Err(WorktreeError::MissingPath(dir.to_path_buf()));
    }
    if !dir.is_dir() {
        return Ok(None);
    }

    let Some(inside) = git_stdout_optional(dir, &["rev-parse", "--is-inside-work-tree"]) else {
        return Ok(None);
    };
    if inside.trim() != "true" {
        return Ok(None);
    }

    let repo_root_str = git_stdout(dir, &["rev-parse", "--show-toplevel"])?;
    let repo_root_str = repo_root_str.trim().to_string();
    let repo_root = PathBuf::from(&repo_root_str);

    let subpath = compute_subpath(&repo_root, dir);
    let head_commit = git_stdout(&repo_root, &["rev-parse", "--verify", "HEAD"])?
        .trim()
        .to_string();
    let branch = git_stdout(&repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string();
    let remote_url = git_stdout_optional(&repo_root, &["remote", "get-url", "origin"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let base_commit = find_remote_base_commit(&repo_root, &head_commit)?;

    let diff_bytes = git_bytes(
        &repo_root,
        &[
            "-c",
            "diff.noprefix=false",
            "-c",
            "diff.mnemonicPrefix=false",
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            &base_commit,
            "--",
        ],
    )?;
    let patch = EncodedBlob::encode(&diff_bytes)?;

    let untracked_raw =
        git_bytes(&repo_root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let mut untracked_files = Vec::new();
    let mut skipped_files = Vec::new();

    for entry in untracked_raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = String::from_utf8_lossy(entry).into_owned();
        let full = repo_root.join(&rel);
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(_) => {
                skipped_files.push(rel);
                continue;
            }
        };
        if !meta.file_type().is_file() || meta.len() > MAX_UNTRACKED_FILE_BYTES {
            skipped_files.push(rel);
            continue;
        }
        let bytes = std::fs::read(&full)?;
        let executable = is_executable(&meta);
        untracked_files.push(CapturedFile {
            path: rel,
            executable,
            content: EncodedBlob::encode(&bytes)?,
        });
    }
    skipped_files.sort();
    skipped_files.dedup();

    Ok(Some(GitCheckpoint {
        remote_url,
        repo_root: repo_root_str,
        subpath,
        branch,
        head_commit,
        base_commit,
        patch,
        untracked_files,
        skipped_files,
    }))
}

/// Materializes `checkpoint` into a detached git worktree at `target_worktree_dir`, backed by
/// `local_repo`.
pub fn materialize_worktree(
    local_repo: &Path, target_worktree_dir: &Path, checkpoint: &GitCheckpoint,
) -> Result<WorktreeHandoffReport, WorktreeError> {
    materialize_worktree_with_options(
        local_repo,
        target_worktree_dir,
        checkpoint,
        &WorktreeOptions::default(),
    )
}

/// Materializes `checkpoint` into a git worktree at `target_worktree_dir` with custom
/// [`WorktreeOptions`].
pub fn materialize_worktree_with_options(
    local_repo: &Path, target_worktree_dir: &Path, checkpoint: &GitCheckpoint,
    options: &WorktreeOptions,
) -> Result<WorktreeHandoffReport, WorktreeError> {
    if !local_repo.exists() {
        return Err(WorktreeError::MissingPath(local_repo.to_path_buf()));
    }
    if git_stdout_optional(local_repo, &["rev-parse", "--git-dir"]).is_none() {
        return Err(WorktreeError::NotAGitRepo(local_repo.to_path_buf()));
    }

    let base_commit = options
        .base_override
        .as_deref()
        .unwrap_or(&checkpoint.base_commit)
        .to_string();
    validate_commit_oid(&base_commit)?;

    if let Some(branch) = options.branch.as_deref() {
        validate_branch_name(local_repo, branch)?;
    }

    if checkpoint.untracked_files.len() > MAX_UNTRACKED_FILE_COUNT {
        return Err(WorktreeError::TooManyFiles {
            count: checkpoint.untracked_files.len(),
            max_files: MAX_UNTRACKED_FILE_COUNT,
        });
    }

    // Pre-validate all untracked paths and decode patch + untracked blobs (with size caps)
    // BEFORE creating any worktree or branch so malformed checkpoints leave no orphans.
    let patch_bytes = checkpoint.patch.decode_limited(MAX_PATCH_BYTES)?;
    let mut total_bytes = patch_bytes.len();
    if total_bytes > MAX_TOTAL_RESTORED_BYTES {
        return Err(WorktreeError::PayloadTooLarge {
            kind: "restored payload",
            max_bytes: MAX_TOTAL_RESTORED_BYTES,
        });
    }
    let mut decoded_untracked: Vec<(&CapturedFile, Vec<u8>)> =
        Vec::with_capacity(checkpoint.untracked_files.len());
    for file in &checkpoint.untracked_files {
        validate_relative_path(&file.path)?;
        let bytes = file
            .content
            .decode_limited(MAX_UNTRACKED_FILE_BYTES as usize)?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_TOTAL_RESTORED_BYTES {
            return Err(WorktreeError::PayloadTooLarge {
                kind: "restored payload",
                max_bytes: MAX_TOTAL_RESTORED_BYTES,
            });
        }
        decoded_untracked.push((file, bytes));
    }

    let worktree_path = absolutize(target_worktree_dir)?;
    if std::fs::symlink_metadata(&worktree_path).is_ok() {
        return Err(WorktreeError::TargetExists(worktree_path));
    }
    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    ensure_commit_available(local_repo, &base_commit)?;

    let worktree_str = worktree_path.to_string_lossy().into_owned();
    match &options.branch {
        Some(branch) => {
            git_stdout(
                local_repo,
                &["worktree", "add", "-b", branch, "--", &worktree_str, &base_commit],
            )?;
        }
        None => {
            git_stdout(
                local_repo,
                &["worktree", "add", "--detach", "--", &worktree_str, &base_commit],
            )?;
        }
    }

    let applied = apply_checkpoint_to_worktree(
        &worktree_path,
        &base_commit,
        &patch_bytes,
        &decoded_untracked,
        &checkpoint.skipped_files,
    );
    match applied {
        Ok(report) => Ok(report),
        Err(err) => {
            rollback_worktree(local_repo, &worktree_path, options.branch.as_deref());
            Err(err)
        }
    }
}

fn apply_checkpoint_to_worktree(
    worktree_path: &Path, base_commit: &str, patch_bytes: &[u8],
    decoded_untracked: &[(&CapturedFile, Vec<u8>)], skipped_files: &[String],
) -> Result<WorktreeHandoffReport, WorktreeError> {
    let canon_worktree = std::fs::canonicalize(worktree_path)?;

    let mut conflicted: BTreeSet<String> = BTreeSet::new();
    let mut reject_files_written = false;
    let mut apply_detail = String::new();

    if !patch_bytes.is_empty() {
        let output = git_with_stdin(
            worktree_path,
            &["apply", "--3way", "--whitespace=nowarn", "-"],
            patch_bytes,
        )?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            apply_detail = stderr.clone();

            // Collect files in unmerged state from 3-way merge conflicts.
            let unmerged = git_stdout_optional(
                worktree_path,
                &["diff", "--name-only", "--diff-filter=U"],
            )
            .unwrap_or_default();
            for line in unmerged.lines().map(str::trim).filter(|l| !l.is_empty()) {
                conflicted.insert(line.to_string());
            }

            // Also parse any file paths reported by `git apply` stderr.
            for path in parse_apply_conflict_paths(&stderr) {
                conflicted.insert(path);
            }

            // If 3-way merge could not produce unmerged conflict markers (e.g. missing pre-image
            // blobs or binary conflict), fall back to `--reject` so clean hunks still apply and
            // rejected hunks are left in `.rej` files for the receiving agent.
            if unmerged.trim().is_empty() {
                let rej = git_with_stdin(
                    worktree_path,
                    &["apply", "--reject", "--whitespace=nowarn", "-"],
                    patch_bytes,
                )?;
                let rej_stderr = String::from_utf8_lossy(&rej.stderr).trim().to_string();
                for path in parse_apply_conflict_paths(&rej_stderr) {
                    conflicted.insert(path);
                }
                if !rej_stderr.is_empty() && apply_detail.is_empty() {
                    apply_detail = rej_stderr;
                }
                reject_files_written = true;
            }
        }
    }

    let mut untracked_conflicts = Vec::new();
    for (file, bytes) in decoded_untracked {
        let dest = ensure_no_symlinks_in_chain(worktree_path, &file.path)?;
        match std::fs::symlink_metadata(&dest) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(WorktreeError::UnsafePath(file.path.clone()));
                }
                let same = meta.file_type().is_file()
                    && std::fs::read(&dest).is_ok_and(|existing| existing == *bytes);
                if !same {
                    conflicted.insert(file.path.clone());
                    untracked_conflicts.push(file.path.clone());
                    let handoff_rel = format!("{}.handoff", file.path);
                    write_worktree_file_safely(
                        worktree_path,
                        &canon_worktree,
                        &handoff_rel,
                        bytes,
                        file.executable,
                    )?;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                write_worktree_file_safely(
                    worktree_path,
                    &canon_worktree,
                    &file.path,
                    bytes,
                    file.executable,
                )?;
            }
            Err(err) => return Err(WorktreeError::Io(err)),
        }
    }

    let conflicted_files: Vec<String> = conflicted.into_iter().collect();
    let skipped_files = skipped_files.to_vec();
    let applied_cleanly = conflicted_files.is_empty() && apply_detail.is_empty();

    let agent_handoff_note = build_agent_handoff_note(
        worktree_path,
        base_commit,
        &conflicted_files,
        &untracked_conflicts,
        &skipped_files,
        reject_files_written,
        &apply_detail,
    );

    Ok(WorktreeHandoffReport {
        worktree_path: worktree_path.to_path_buf(),
        base_commit: base_commit.to_string(),
        applied_cleanly,
        conflicted_files,
        skipped_files,
        agent_handoff_note,
    })
}

fn rollback_worktree(local_repo: &Path, worktree_path: &Path, branch: Option<&str>) {
    let worktree_str = worktree_path.to_string_lossy().into_owned();
    let _ = git_run(local_repo, &["worktree", "remove", "--force", "--", &worktree_str]);
    if std::fs::symlink_metadata(worktree_path).is_ok() {
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    let _ = git_run(local_repo, &["worktree", "prune"]);
    if let Some(branch) = branch {
        let _ = git_run(local_repo, &["branch", "-D", "--", branch]);
    }
}

fn ensure_no_symlinks_in_chain(worktree_path: &Path, rel_path: &str) -> Result<PathBuf, WorktreeError> {
    validate_relative_path(rel_path)?;
    let mut cur = worktree_path.to_path_buf();
    for comp in Path::new(rel_path).components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(WorktreeError::UnsafePath(rel_path.to_string()));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(WorktreeError::Io(err)),
        }
    }
    Ok(worktree_path.join(rel_path))
}

fn write_worktree_file_safely(
    worktree_path: &Path, canon_worktree: &Path, rel_path: &str, bytes: &[u8], executable: bool,
) -> Result<(), WorktreeError> {
    let dest = ensure_no_symlinks_in_chain(worktree_path, rel_path)?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
        let canon_parent = std::fs::canonicalize(parent)?;
        if !canon_parent.starts_with(canon_worktree) {
            return Err(WorktreeError::UnsafePath(rel_path.to_string()));
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(&dest).map_err(|err| {
        if is_nofollow_error(&err) {
            WorktreeError::UnsafePath(rel_path.to_string())
        } else {
            WorktreeError::Io(err)
        }
    })?;
    file.write_all(bytes)?;
    if executable {
        set_file_executable(&file)?;
    }
    Ok(())
}

#[cfg(unix)]
fn is_nofollow_error(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(libc::ELOOP))
}

#[cfg(not(unix))]
fn is_nofollow_error(_err: &std::io::Error) -> bool {
    false
}

fn find_remote_base_commit(repo_root: &Path, head_commit: &str) -> Result<String, WorktreeError> {
    let origin_refs = git_stdout_optional(
        repo_root,
        &["for-each-ref", "--format=%(objectname)", "refs/remotes/origin"],
    )
    .unwrap_or_default();
    if origin_refs.trim().is_empty() {
        return Ok(head_commit.to_string());
    }

    let rev_list = git_stdout(
        repo_root,
        &["rev-list", "--boundary", "HEAD", "--not", "--remotes=origin"],
    )?;
    if rev_list.trim().is_empty() {
        // HEAD is already reachable on origin.
        return Ok(head_commit.to_string());
    }

    let boundaries: Vec<&str> = rev_list
        .lines()
        .filter_map(|line| line.strip_prefix('-'))
        .map(str::trim)
        .filter(|sha| !sha.is_empty())
        .collect();

    if boundaries.is_empty() {
        // Orphan branch with no ancestor on origin.
        return Ok(head_commit.to_string());
    }
    if boundaries.len() == 1 {
        return Ok(boundaries[0].to_string());
    }

    // Multiple boundaries (e.g. merge commits): pick the one nearest to HEAD.
    let mut best = boundaries[0].to_string();
    let mut best_dist = u64::MAX;
    for candidate in boundaries {
        let range = format!("{candidate}..HEAD");
        let dist = git_stdout_optional(repo_root, &["rev-list", "--count", &range])
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(u64::MAX);
        if dist < best_dist {
            best_dist = dist;
            best = candidate.to_string();
        }
    }
    Ok(best)
}

fn ensure_commit_available(local_repo: &Path, commit: &str) -> Result<(), WorktreeError> {
    validate_commit_oid(commit)?;
    let spec = format!("{commit}^{{commit}}");
    if git_status_ok(local_repo, &["cat-file", "-e", &spec]) {
        return Ok(());
    }

    // Try fetching the specific commit first, then fall back to fetching origin refs.
    let first = git_run(local_repo, &["fetch", "origin", "--", commit])?;
    if !first.status.success() {
        let _ = git_run(local_repo, &["fetch", "origin"]);
    }

    if git_status_ok(local_repo, &["cat-file", "-e", &spec]) {
        return Ok(());
    }

    let detail = String::from_utf8_lossy(&first.stderr).trim().to_string();
    Err(WorktreeError::MissingBaseCommit {
        commit: commit.to_string(),
        detail: if detail.is_empty() {
            "commit not found after fetching origin".to_string()
        } else {
            detail
        },
    })
}

fn validate_commit_oid(commit: &str) -> Result<(), WorktreeError> {
    if (commit.len() == 40 || commit.len() == 64)
        && commit.bytes().all(|b| b.is_ascii_hexdigit())
    {
        Ok(())
    } else {
        Err(WorktreeError::InvalidCommit(commit.to_string()))
    }
}

fn validate_branch_name(local_repo: &Path, branch: &str) -> Result<(), WorktreeError> {
    if branch.is_empty() || branch.starts_with('-') || branch.contains('\0') {
        return Err(WorktreeError::InvalidBranch(branch.to_string()));
    }
    if !git_status_ok(local_repo, &["check-ref-format", "--branch", branch]) {
        return Err(WorktreeError::InvalidBranch(branch.to_string()));
    }
    Ok(())
}

fn compute_subpath(repo_root: &Path, dir: &Path) -> Option<String> {
    let root = std::fs::canonicalize(repo_root).ok()?;
    let current = std::fs::canonicalize(dir).ok()?;
    let rel = current.strip_prefix(&root).ok()?;
    if rel.as_os_str().is_empty() {
        None
    } else {
        Some(rel.to_string_lossy().replace('\\', "/"))
    }
}

fn absolutize(path: &Path) -> Result<PathBuf, WorktreeError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn validate_relative_path(path: &str) -> Result<(), WorktreeError> {
    if path.is_empty() || path.contains('\0') || path.contains('\\') {
        return Err(WorktreeError::UnsafePath(path.to_string()));
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return Err(WorktreeError::UnsafePath(path.to_string()));
    }
    let mut has_normal = false;
    for comp in p.components() {
        match comp {
            Component::Normal(name) => {
                let Some(name_str) = name.to_str() else {
                    return Err(WorktreeError::UnsafePath(path.to_string()));
                };
                if name_str.eq_ignore_ascii_case(".git") {
                    return Err(WorktreeError::UnsafePath(path.to_string()));
                }
                has_normal = true;
            }
            Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorktreeError::UnsafePath(path.to_string()));
            }
        }
    }
    if !has_normal {
        return Err(WorktreeError::UnsafePath(path.to_string()));
    }
    Ok(())
}

fn parse_apply_conflict_paths(stderr: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for raw_line in stderr.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("U ") {
            let path = rest.trim();
            if !path.is_empty() {
                paths.push(path.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("error: patch failed: ") {
            if let Some((path, _)) = rest.rsplit_once(':') {
                let path = path.trim();
                if !path.is_empty() {
                    paths.push(path.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("error: cannot apply binary patch to '")
            && let Some((path, _)) = rest.split_once('\'')
            && !path.is_empty()
        {
            paths.push(path.to_string());
        } else if let Some(rest) = line.strip_prefix("error: ") {
            for suffix in [
                ": patch does not apply",
                ": already exists in working directory",
                ": No such file or directory",
                ": does not exist in index",
                ": does not match index",
            ] {
                if let Some(path) = rest.strip_suffix(suffix) {
                    let path = path.trim();
                    if !path.is_empty() {
                        paths.push(path.to_string());
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("Applied patch to '")
            && let Some((path, tail)) = rest.split_once('\'')
            && tail.contains("with conflicts")
            && !path.is_empty()
        {
            paths.push(path.to_string());
        } else if let Some(rest) = line.strip_prefix("Applying patch ")
            && let Some(path) = rest
                .strip_suffix(" with 1 reject...")
                .or_else(|| rest.split(" with ").next().filter(|_| rest.contains("reject")))
        {
            let path = path.trim();
            if !path.is_empty() {
                paths.push(path.to_string());
            }
        }
    }
    paths
}

fn build_agent_handoff_note(
    worktree_path: &Path, base_commit: &str, conflicted_files: &[String],
    untracked_conflicts: &[String], skipped_files: &[String], reject_files_written: bool,
    apply_detail: &str,
) -> String {
    if conflicted_files.is_empty() && skipped_files.is_empty() && apply_detail.is_empty() {
        return String::new();
    }

    let short_base: String = base_commit.chars().take(12).collect();
    let mut note = format!(
        "Worktree materialized at {} from base commit {short_base}, but requires manual attention before continuing:\n",
        worktree_path.display()
    );

    if !conflicted_files.is_empty() || !apply_detail.is_empty() {
        note.push_str("\n### Patch conflicts\n");
        if !conflicted_files.is_empty() {
            note.push_str("The following files did not apply cleanly:\n");
            for file in conflicted_files {
                note.push_str(&format!("- `{file}`\n"));
            }
        }
        if reject_files_written {
            note.push_str(
                "Clean hunks were applied and conflicting hunks were saved as `*.rej` files. \
                 Inspect the `.rej` files, reconcile them manually, and remove the `.rej` files.\n",
            );
        } else if !conflicted_files.is_empty() {
            note.push_str(
                "Resolve the `<<<<<<<` / `=======` / `>>>>>>>` conflict markers in these files \
                 (and run `git status` to verify) before making further edits.\n",
            );
        }
        if !untracked_conflicts.is_empty() {
            note.push_str(
                "Conflicting untracked files from the source machine were saved alongside as \
                 `<path>.handoff` so existing tracked files were not overwritten.\n",
            );
        }
        if conflicted_files.is_empty() && !apply_detail.is_empty() {
            note.push_str(&format!("git apply reported:\n{apply_detail}\n"));
        }
    }

    if !skipped_files.is_empty() {
        note.push_str("\n### Skipped untracked files\n");
        note.push_str(
            "These untracked files exceeded the 2 MiB transfer limit (or were non-regular files) \
             and were NOT copied into this worktree:\n",
        );
        for file in skipped_files {
            note.push_str(&format!("- `{file}`\n"));
        }
        note.push_str("Regenerate or fetch them separately if your task depends on them.\n");
    }

    note.trim_end().to_string()
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn set_file_executable(file: &std::fs::File) -> Result<(), WorktreeError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = file.metadata()?.permissions();
    perms.set_mode(perms.mode() | 0o111);
    file.set_permissions(perms)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_file_executable(_file: &std::fs::File) -> Result<(), WorktreeError> {
    Ok(())
}

// ============================================================================
// T3 Code `git bundle` + synthetic `tip`/`staged`/`snapshot` worktree handoff
// ============================================================================

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Concise JSON manifest describing a T3-style git handoff bundle.
///
/// Can be transmitted either standalone alongside raw `.bundle` bytes, or as a single JSON
/// document (`handoff_bundle.json`) with [`Self::bundle_bytes_b64`] populated.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct HandoffBundleManifest {
    /// Format version (currently `1`).
    pub version: u32,
    /// Checked-out branch name on the sender (`None` when `HEAD` was detached).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Full commit OID of `HEAD` on the sender (preserves all unpushed commits & merges).
    pub tip: String,
    /// Optional synthetic commit parented on `tip` representing the exact staged index state
    /// when the index differed from `HEAD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<String>,
    /// Synthetic commit parented on `tip` representing the entire working tree, including
    /// untracked non-ignored files, deletions, renames, file modes, and binary files.
    pub snapshot: String,
    /// Configured `origin` (or upstream) remote URL on the sender, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    /// Relative subpath inside the repository root if packed from a subdirectory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// Whether the sender had staged, unstaged, or untracked non-ignored changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dirty: bool,
    /// Number of commits on `tip` not reachable from the sender's upstream/origin remote.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub unpushed_commits: u64,
    /// Optional base64-encoded raw `git bundle` bytes for single-file JSON transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_bytes_b64: Option<String>,
}

impl HandoffBundleManifest {
    pub fn is_dirty_or_unpushed(&self) -> bool {
        self.dirty || self.unpushed_commits > 0
    }
}

/// A packed T3-style git handoff bundle pairing its [`HandoffBundleManifest`] with the raw
/// `git bundle` bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HandoffBundle {
    pub manifest: HandoffBundleManifest,
    pub bundle_bytes: Vec<u8>,
}

impl HandoffBundle {
    /// Constructs a [`HandoffBundle`] from a separate manifest and raw `git bundle` bytes,
    /// enforcing [`MAX_HANDOFF_BUNDLE_BYTES`].
    pub fn from_parts(
        mut manifest: HandoffBundleManifest, bundle_bytes: Vec<u8>,
    ) -> Result<Self, WorktreeError> {
        if bundle_bytes.len() > MAX_HANDOFF_BUNDLE_BYTES {
            return Err(WorktreeError::BundleTooLarge {
                bytes: bundle_bytes.len(),
                max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
            });
        }
        manifest.bundle_bytes_b64 = None;
        Ok(Self { manifest, bundle_bytes })
    }

    /// Serializes this bundle into a single JSON document (`handoff_bundle.json`) with
    /// `bundle_bytes_b64` populated.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, WorktreeError> {
        if self.bundle_bytes.len() > MAX_HANDOFF_BUNDLE_BYTES {
            return Err(WorktreeError::BundleTooLarge {
                bytes: self.bundle_bytes.len(),
                max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
            });
        }
        let mut with_payload = self.manifest.clone();
        with_payload.bundle_bytes_b64 = Some(base64::encode(&self.bundle_bytes));
        Ok(serde_json::to_vec(&with_payload)?)
    }

    /// Deserializes a single-file `handoff_bundle.json` document into a [`HandoffBundle`],
    /// enforcing [`MAX_HANDOFF_BUNDLE_BYTES`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, WorktreeError> {
        if bytes.len() > MAX_HANDOFF_MANIFEST_JSON_BYTES {
            return Err(WorktreeError::BundleTooLarge {
                bytes: bytes.len(),
                max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
            });
        }
        let mut manifest: HandoffBundleManifest = serde_json::from_slice(bytes)?;
        let Some(b64) = manifest.bundle_bytes_b64.take() else {
            return Err(WorktreeError::InvalidBundle(
                "handoff bundle JSON is missing `bundle_bytes_b64`".into(),
            ));
        };
        let max_b64 = MAX_HANDOFF_BUNDLE_BYTES.div_ceil(3).saturating_mul(4);
        if b64.len() > max_b64 {
            return Err(WorktreeError::BundleTooLarge {
                bytes: (b64.len() / 4).saturating_mul(3),
                max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
            });
        }
        let bundle_bytes = base64::decode(&b64)?;
        if bundle_bytes.len() > MAX_HANDOFF_BUNDLE_BYTES {
            return Err(WorktreeError::BundleTooLarge {
                bytes: bundle_bytes.len(),
                max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
            });
        }
        Ok(Self { manifest, bundle_bytes })
    }
}

/// Outcome of materializing a [`HandoffBundle`] via [`materialize_handoff_bundle`].
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct BundleMaterializeReport {
    /// Root path of the newly materialized git worktree.
    pub worktree_path: PathBuf,
    /// Effective working directory inside the worktree (`worktree_path.join(subpath)` if
    /// `manifest.subpath` was set, otherwise `worktree_path`).
    pub working_dir: PathBuf,
    /// Checked-out local branch in the new worktree, or `None` when created detached at `tip`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `true` when the worktree was created detached at `tip` (e.g. because the branch was
    /// already checked out in another worktree on this machine, or the sender was detached).
    pub detached: bool,
    /// Human-readable reason when [`Self::detached`] is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached_reason: Option<String>,
    pub tip: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<String>,
    pub snapshot: String,
    pub restored_staged: bool,
    pub agent_handoff_note: String,
}

impl BundleMaterializeReport {
    pub fn handoff_note(&self) -> Option<&str> {
        (!self.agent_handoff_note.is_empty()).then_some(self.agent_handoff_note.as_str())
    }
}

/// Metadata describing a managed git worktree under `<worktrees-dir>/<repo>/<branch>`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct ManagedWorktree {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
    pub dirty: bool,
}

/// Metadata describing a local-only hidden turn checkpoint ref under
/// `refs/lb/checkpoints/<thread_id>/<turn_id>`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct LocalCheckpoint {
    pub thread_id: Uuid,
    pub turn_id: Uuid,
    pub ref_name: String,
    pub commit_oid: String,
    pub head_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_tree: Option<String>,
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, WorktreeError> {
        let path = std::env::temp_dir().join(format!("lb-wt-{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct TempRefsGuard {
    repo: PathBuf,
    refs: Vec<String>,
}

impl TempRefsGuard {
    fn new(repo: PathBuf) -> Self {
        Self { repo, refs: Vec::new() }
    }

    fn track(&mut self, ref_name: String) {
        self.refs.push(ref_name);
    }
}

impl Drop for TempRefsGuard {
    fn drop(&mut self) {
        for ref_name in self.refs.iter().rev() {
            let _ = git_run(&self.repo, &["update-ref", "-d", ref_name]);
        }
    }
}

enum RollbackAction {
    RemoveWorktree(PathBuf),
    RestoreRef { ref_name: String, old_oid: String, expected_current: String },
    DeleteRef { ref_name: String, expected_current: String },
}

struct MaterializeRollback<'a> {
    local_repo: &'a Path,
    actions: Vec<RollbackAction>,
    committed: bool,
}

impl<'a> MaterializeRollback<'a> {
    fn new(local_repo: &'a Path) -> Self {
        Self { local_repo, actions: Vec::new(), committed: false }
    }

    fn push(&mut self, action: RollbackAction) {
        self.actions.push(action);
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for MaterializeRollback<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        while let Some(action) = self.actions.pop() {
            match action {
                RollbackAction::RemoveWorktree(path) => {
                    let path_str = path.to_string_lossy().into_owned();
                    let _ = git_run(
                        self.local_repo,
                        &["worktree", "remove", "--force", "--", &path_str],
                    );
                    if std::fs::symlink_metadata(&path).is_ok() {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                    let _ = git_run(self.local_repo, &["worktree", "prune"]);
                }
                RollbackAction::RestoreRef { ref_name, old_oid, expected_current } => {
                    let _ = git_run(
                        self.local_repo,
                        &["update-ref", &ref_name, &old_oid, &expected_current],
                    );
                }
                RollbackAction::DeleteRef { ref_name, expected_current } => {
                    let _ = git_run(
                        self.local_repo,
                        &["update-ref", "-d", &ref_name, &expected_current],
                    );
                }
            }
        }
    }
}

const SYNTHETIC_COMMIT_ENV: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "Lockbook Handoff"),
    ("GIT_AUTHOR_EMAIL", "handoff@lockbook.net"),
    ("GIT_COMMITTER_NAME", "Lockbook Handoff"),
    ("GIT_COMMITTER_EMAIL", "handoff@lockbook.net"),
];

/// Packs `dir`'s git state into a conflict-free, unpushed-commit-preserving [`HandoffBundle`].
///
/// Uses temporary `GIT_INDEX_FILE` files (never mutating the user's real git index or working
/// tree) to construct synthetic commits:
/// - `tip`: current `HEAD` commit (preserving all unpushed commits, merges, renames, modes, binaries),
/// - `staged`: optional commit parented on `tip` matching the exact staged index when it differs from `HEAD`,
/// - `snapshot`: commit parented on `tip` matching the entire working tree including untracked non-ignored files.
///
/// Returns `Ok(None)` when `dir` is not inside a git work tree. Enforces
/// [`MAX_HANDOFF_BUNDLE_BYTES`] (`50 MiB`).
pub fn pack_handoff_bundle(dir: &Path) -> Result<Option<HandoffBundle>, WorktreeError> {
    if !dir.exists() {
        return Err(WorktreeError::MissingPath(dir.to_path_buf()));
    }
    if !dir.is_dir() {
        return Ok(None);
    }

    let Some(inside) = git_stdout_optional(dir, &["rev-parse", "--is-inside-work-tree"]) else {
        return Ok(None);
    };
    if inside.trim() != "true" {
        return Ok(None);
    }

    let repo_root_str = git_stdout(dir, &["rev-parse", "--show-toplevel"])?;
    let repo_root = PathBuf::from(repo_root_str.trim());
    let subpath = compute_subpath(&repo_root, dir);

    let tip = git_stdout(&repo_root, &["rev-parse", "--verify", "HEAD^{commit}"])?
        .trim()
        .to_string();
    validate_commit_oid(&tip)?;
    let head_tree = git_stdout(&repo_root, &["rev-parse", "--verify", "HEAD^{tree}"])?
        .trim()
        .to_string();

    let branch = git_stdout_optional(&repo_root, &["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let bundle_remote = resolve_bundle_remote(&repo_root, branch.as_deref());
    let remote_url = bundle_remote
        .as_deref()
        .and_then(|r| git_stdout_optional(&repo_root, &["remote", "get-url", r]))
        .or_else(|| git_stdout_optional(&repo_root, &["remote", "get-url", "origin"]))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let unpushed_commits = count_unpushed_commits(&repo_root, bundle_remote.as_deref());

    let temp_dir = TempDirGuard::new("pack")?;
    let mut temp_refs = TempRefsGuard::new(repo_root.clone());

    let (staged_tree, snapshot_tree) = capture_temp_trees(&repo_root, &head_tree, temp_dir.path())?;
    let dirty = staged_tree.is_some() || snapshot_tree != head_tree;

    let staged = match staged_tree {
        Some(tree) => Some(create_synthetic_commit(
            &repo_root,
            &tree,
            &tip,
            "lb-handoff-staged",
        )?),
        None => None,
    };
    let snapshot =
        create_synthetic_commit(&repo_root, &snapshot_tree, &tip, "lb-handoff-snapshot")?;

    let op_id = Uuid::new_v4().simple().to_string();
    let tip_ref = format!("refs/lb-handoff-pack/{op_id}/tip");
    let snapshot_ref = format!("refs/lb-handoff-pack/{op_id}/snapshot");
    let staged_ref = staged
        .as_ref()
        .map(|_| format!("refs/lb-handoff-pack/{op_id}/staged"));

    git_stdout(&repo_root, &["update-ref", &tip_ref, &tip])?;
    temp_refs.track(tip_ref.clone());

    git_stdout(&repo_root, &["update-ref", &snapshot_ref, &snapshot])?;
    temp_refs.track(snapshot_ref.clone());

    if let (Some(s_ref), Some(s_oid)) = (&staged_ref, &staged) {
        git_stdout(&repo_root, &["update-ref", s_ref, s_oid])?;
        temp_refs.track(s_ref.clone());
    }

    let bundle_path = temp_dir.path().join("handoff.bundle");
    let bundle_path_str = bundle_path.to_string_lossy().into_owned();

    let mut bundle_args: Vec<String> = vec![
        "bundle".into(),
        "create".into(),
        bundle_path_str,
        tip_ref,
        snapshot_ref,
    ];
    if let Some(s_ref) = staged_ref {
        bundle_args.push(s_ref);
    }
    if let Some(remote) = bundle_remote.as_deref() {
        bundle_args.push("--not".into());
        bundle_args.push(format!("--remotes={remote}"));
    }
    let bundle_arg_refs: Vec<&str> = bundle_args.iter().map(String::as_str).collect();
    git_stdout(&repo_root, &bundle_arg_refs)?;

    let meta = std::fs::metadata(&bundle_path)?;
    if meta.len() > MAX_HANDOFF_BUNDLE_BYTES as u64 {
        return Err(WorktreeError::BundleTooLarge {
            bytes: meta.len().min(usize::MAX as u64) as usize,
            max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
        });
    }
    let bundle_bytes = std::fs::read(&bundle_path)?;
    if bundle_bytes.len() > MAX_HANDOFF_BUNDLE_BYTES {
        return Err(WorktreeError::BundleTooLarge {
            bytes: bundle_bytes.len(),
            max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
        });
    }

    let manifest = HandoffBundleManifest {
        version: 1,
        branch,
        tip,
        staged,
        snapshot,
        remote_url,
        subpath,
        dirty,
        unpushed_commits,
        bundle_bytes_b64: None,
    };

    Ok(Some(HandoffBundle { manifest, bundle_bytes }))
}

/// Materializes a T3-style [`HandoffBundle`] into a fresh git worktree under
/// `<worktrees_dir>/<repo-basename>/<sanitized-branch>` (appending `-<id8>` on collision)
/// with strict hook/submodule/LFS isolation, lineage verification, branch divergence protection,
/// zero-conflict index/working-tree restoration, and full reverse-order transactional rollback.
pub fn materialize_handoff_bundle(
    local_repo: &Path, worktrees_dir: &Path, bundle: &HandoffBundle,
) -> Result<BundleMaterializeReport, WorktreeError> {
    if !local_repo.exists() {
        return Err(WorktreeError::MissingPath(local_repo.to_path_buf()));
    }
    if git_stdout_optional(local_repo, &["rev-parse", "--git-dir"]).is_none() {
        return Err(WorktreeError::NotAGitRepo(local_repo.to_path_buf()));
    }

    if bundle.bundle_bytes.len() > MAX_HANDOFF_BUNDLE_BYTES {
        return Err(WorktreeError::BundleTooLarge {
            bytes: bundle.bundle_bytes.len(),
            max_bytes: MAX_HANDOFF_BUNDLE_BYTES,
        });
    }

    let manifest = &bundle.manifest;
    validate_commit_oid(&manifest.tip)?;
    validate_commit_oid(&manifest.snapshot)?;
    if let Some(staged) = manifest.staged.as_deref() {
        validate_commit_oid(staged)?;
    }
    if let Some(branch) = manifest.branch.as_deref() {
        validate_branch_name(local_repo, branch)?;
    }
    if let Some(subpath) = manifest.subpath.as_deref() {
        validate_relative_path(subpath)?;
    }

    // Declaration order controls Drop order (LIFO):
    // 1. `rollback` runs first on error (removes worktree, CAS-restores/deletes branch ref)
    // 2. `temp_refs` always deletes isolated temp fetch refs
    // 3. `temp_dir` always deletes temporary bundle file
    let temp_dir = TempDirGuard::new("recv")?;
    let mut temp_refs = TempRefsGuard::new(local_repo.to_path_buf());
    let mut rollback = MaterializeRollback::new(local_repo);

    let bundle_path = temp_dir.path().join("incoming.bundle");
    std::fs::write(&bundle_path, &bundle.bundle_bytes)?;
    let bundle_str = bundle_path.to_string_lossy().into_owned();

    // 1. Verify bundle; if missing prerequisite commits, fetch configured remotes and re-verify.
    verify_bundle_with_remote_fallback(local_repo, &bundle_str)?;

    // 2. Fetch bundle refs into isolated temporary refs under `refs/lb-handoff-recv/<op_id>/*`.
    let heads_raw = git_stdout(local_repo, &["bundle", "list-heads", &bundle_str])?;
    let op_id = Uuid::new_v4().simple().to_string();
    let mut fetch_args: Vec<String> = vec![
        "fetch".into(),
        "--no-tags".into(),
        "--".into(),
        bundle_str.clone(),
    ];
    let mut fetched_refs = Vec::new();
    for (idx, line) in heads_raw.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else { continue };
        let Some(src_ref) = parts.next() else { continue };
        validate_commit_oid(oid)?;
        if src_ref.contains("..") || src_ref.contains('\0') || src_ref.starts_with('-') {
            return Err(WorktreeError::InvalidBundle(format!(
                "unsafe ref name in bundle: {src_ref}"
            )));
        }
        let dst_ref = format!("refs/lb-handoff-recv/{op_id}/r{idx}");
        fetch_args.push(format!("+{src_ref}:{dst_ref}"));
        fetched_refs.push(dst_ref);
    }
    if fetched_refs.is_empty() {
        return Err(WorktreeError::InvalidBundle("bundle advertises no refs".into()));
    }
    for r in &fetched_refs {
        temp_refs.track(r.clone());
    }
    let fetch_arg_refs: Vec<&str> = fetch_args.iter().map(String::as_str).collect();
    git_stdout(local_repo, &fetch_arg_refs)?;

    // 3. Strictly verify commit objects and synthetic commit lineage:
    //    `snapshot` and `staged` (when present) MUST be direct single-parent children of `tip`.
    verify_commit_object(local_repo, &manifest.tip, "tip")?;
    verify_direct_child(local_repo, &manifest.snapshot, &manifest.tip, "snapshot")?;
    if let Some(staged) = manifest.staged.as_deref() {
        verify_direct_child(local_repo, staged, &manifest.tip, "staged")?;
    }

    // 4. T3 branch policy:
    //    - Branch already checked out in another worktree -> leave untouched, detach new worktree at `tip`.
    //    - Branch absent or ancestor of `tip` -> CAS `git update-ref` forward, check out branch.
    //    - Branch diverged (destination has commits sender lacks) -> refuse cleanly with `BranchDiverged`.
    let (checkout_branch, detached_reason) = match manifest.branch.as_deref() {
        None => (None, Some("source session was in detached HEAD state".to_string())),
        Some(branch) => {
            if let Some(existing_wt) = find_worktree_for_branch(local_repo, branch)? {
                (
                    None,
                    Some(format!(
                        "branch `{branch}` is already checked out at {}",
                        existing_wt.display()
                    )),
                )
            } else {
                let ref_name = format!("refs/heads/{branch}");
                let existing_oid = git_stdout_optional(
                    local_repo,
                    &["rev-parse", "--verify", "--quiet", &format!("{ref_name}^{{commit}}")],
                )
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

                match existing_oid {
                    None => {
                        // CAS create: empty string old-value asserts the ref does not yet exist.
                        git_stdout(local_repo, &["update-ref", &ref_name, &manifest.tip, ""])?;
                        rollback.push(RollbackAction::DeleteRef {
                            ref_name,
                            expected_current: manifest.tip.clone(),
                        });
                    }
                    Some(old_oid) if old_oid == manifest.tip => {}
                    Some(old_oid) => {
                        let is_ancestor = git_status_ok(
                            local_repo,
                            &["merge-base", "--is-ancestor", &old_oid, &manifest.tip],
                        );
                        if !is_ancestor {
                            return Err(WorktreeError::BranchDiverged {
                                branch: branch.to_string(),
                                local_oid: old_oid,
                                incoming_oid: manifest.tip.clone(),
                            });
                        }
                        // CAS fast-forward from `old_oid` -> `manifest.tip`.
                        git_stdout(
                            local_repo,
                            &["update-ref", &ref_name, &manifest.tip, &old_oid],
                        )?;
                        rollback.push(RollbackAction::RestoreRef {
                            ref_name,
                            old_oid,
                            expected_current: manifest.tip.clone(),
                        });
                    }
                }
                (Some(branch.to_string()), None)
            }
        }
    };

    // 5. Compute collision-free worktree path `<worktrees-dir>/<repo-basename>/<sanitized-branch>[-<id8>]`.
    let worktree_path =
        resolve_unique_worktree_path(local_repo, worktrees_dir, manifest.branch.as_deref())?;
    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let worktree_str = worktree_path.to_string_lossy().into_owned();

    // 6. T3's 3-command zero-conflict materialization:
    //    (a) `git worktree add --no-checkout`
    match checkout_branch.as_deref() {
        Some(branch) => {
            git_stdout(
                local_repo,
                &["worktree", "add", "--no-checkout", "--", &worktree_str, branch],
            )?;
        }
        None => {
            git_stdout(
                local_repo,
                &[
                    "worktree",
                    "add",
                    "--no-checkout",
                    "--detach",
                    "--",
                    &worktree_str,
                    &manifest.tip,
                ],
            )?;
        }
    }
    rollback.push(RollbackAction::RemoveWorktree(worktree_path.clone()));

    //    (b) `git checkout --no-overlay --ignore-skip-worktree-bits <snapshot> -- .`
    if tree_is_non_empty(&worktree_path, &manifest.snapshot)? {
        git_stdout(
            &worktree_path,
            &[
                "checkout",
                "--no-overlay",
                "--ignore-skip-worktree-bits",
                &manifest.snapshot,
                "--",
                ".",
            ],
        )?;
    }

    //    (c) `git reset --quiet <staged ?? tip> -- .`
    let reset_target = manifest.staged.as_deref().unwrap_or(&manifest.tip);
    if tree_is_non_empty(&worktree_path, reset_target)?
        || tree_is_non_empty(&worktree_path, &manifest.snapshot)?
    {
        git_stdout(&worktree_path, &["reset", "--quiet", reset_target, "--", "."])?;
    } else {
        git_stdout(&worktree_path, &["read-tree", "--empty"])?;
    }

    let working_dir = match manifest.subpath.as_deref() {
        Some(sub) => worktree_path.join(sub),
        None => worktree_path.clone(),
    };
    let detached = checkout_branch.is_none();
    let short_tip: String = manifest.tip.chars().take(12).collect();
    let agent_handoff_note = match (&detached_reason, manifest.branch.as_deref()) {
        (Some(reason), Some(branch)) => format!(
            "Worktree materialized detached at {short_tip} (requested branch `{branch}`): {reason}."
        ),
        _ => String::new(),
    };

    rollback.commit();

    Ok(BundleMaterializeReport {
        worktree_path,
        working_dir,
        branch: checkout_branch,
        detached,
        detached_reason,
        tip: manifest.tip.clone(),
        staged: manifest.staged.clone(),
        snapshot: manifest.snapshot.clone(),
        restored_staged: manifest.staged.is_some(),
        agent_handoff_note,
    })
}

/// Returns the default managed worktrees root (`~/.lockbook/worktrees`).
pub fn default_managed_worktrees_dir() -> Result<PathBuf, WorktreeError> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            WorktreeError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "could not determine home directory for ~/.lockbook/worktrees",
            ))
        })?;
    Ok(home.join(".lockbook").join("worktrees"))
}

/// Sanitizes a git branch name into a safe single directory component.
pub fn sanitize_branch_name(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    let mut prev_dash = false;
    for ch in branch.chars() {
        let keep = ch.is_ascii_alphanumeric() || ch == '_' || ch == '.';
        if keep {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '.');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(".git") {
        "detached".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Creates a managed worktree under `<worktrees_dir>/<repo>/<sanitized-branch>` (defaulting
/// `worktrees_dir` to `~/.lockbook/worktrees`) from `base` (defaulting to `origin/HEAD`, then
/// `HEAD`).
pub fn create_managed_worktree(
    local_repo: &Path, branch: &str, base: Option<&str>, worktrees_dir: Option<&Path>,
) -> Result<ManagedWorktree, WorktreeError> {
    if !local_repo.exists() {
        return Err(WorktreeError::MissingPath(local_repo.to_path_buf()));
    }
    if git_stdout_optional(local_repo, &["rev-parse", "--git-dir"]).is_none() {
        return Err(WorktreeError::NotAGitRepo(local_repo.to_path_buf()));
    }
    validate_branch_name(local_repo, branch)?;

    let root_dir = match worktrees_dir {
        Some(dir) => dir.to_path_buf(),
        None => default_managed_worktrees_dir()?,
    };
    let worktree_path = resolve_unique_worktree_path(local_repo, &root_dir, Some(branch))?;
    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let worktree_str = worktree_path.to_string_lossy().into_owned();

    let ref_name = format!("refs/heads/{branch}");
    let branch_exists =
        git_status_ok(local_repo, &["show-ref", "--verify", "--quiet", &ref_name]);

    if branch_exists {
        if let Some(other) = find_worktree_for_branch(local_repo, branch)? {
            return Err(WorktreeError::ActiveWorktree(other));
        }
        git_stdout(local_repo, &["worktree", "add", "--", &worktree_str, branch])?;
    } else {
        let base_oid = resolve_managed_base_commit(local_repo, base)?;
        git_stdout(
            local_repo,
            &["worktree", "add", "-b", branch, "--", &worktree_str, &base_oid],
        )?;
    }

    let head = git_stdout_optional(&worktree_path, &["rev-parse", "--verify", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let dirty = is_worktree_dirty(&worktree_path);

    Ok(ManagedWorktree {
        path: worktree_path,
        head,
        branch: Some(branch.to_string()),
        bare: false,
        detached: false,
        locked: false,
        prunable: false,
        dirty,
    })
}

/// Lists existing managed worktrees for `local_repo` located inside
/// `<worktrees_dir>/<repo-basename>/` (defaulting `worktrees_dir` to `~/.lockbook/worktrees`).
pub fn list_managed_worktrees(
    local_repo: &Path, worktrees_dir: Option<&Path>,
) -> Result<Vec<ManagedWorktree>, WorktreeError> {
    if !local_repo.exists() {
        return Err(WorktreeError::MissingPath(local_repo.to_path_buf()));
    }
    if git_stdout_optional(local_repo, &["rev-parse", "--git-dir"]).is_none() {
        return Err(WorktreeError::NotAGitRepo(local_repo.to_path_buf()));
    }

    let root_dir = match worktrees_dir {
        Some(dir) => absolutize(dir)?,
        None => default_managed_worktrees_dir()?,
    };
    let repo_dir = root_dir.join(repo_basename(local_repo));
    let canon_repo_dir = std::fs::canonicalize(&repo_dir).unwrap_or_else(|_| repo_dir.clone());

    let entries = parse_worktree_list(local_repo)?;
    let mut managed = Vec::new();
    for mut entry in entries {
        let canon_entry = std::fs::canonicalize(&entry.path).unwrap_or_else(|_| entry.path.clone());
        if canon_entry.starts_with(&canon_repo_dir) || entry.path.starts_with(&repo_dir) {
            entry.dirty = entry.path.is_dir() && is_worktree_dirty(&entry.path);
            managed.push(entry);
        }
    }
    Ok(managed)
}

/// Safely removes a single clean, unused managed worktree.
///
/// Refuses to prune the main repository worktree, any path in `active_paths`, any locked
/// worktree ([`WorktreeError::ActiveWorktree`]), or any worktree with uncommitted/untracked
/// changes ([`WorktreeError::DirtyWorktree`]).
pub fn prune_managed_worktree(
    local_repo: &Path, worktree_path: &Path, active_paths: &[PathBuf],
) -> Result<(), WorktreeError> {
    if !local_repo.exists() {
        return Err(WorktreeError::MissingPath(local_repo.to_path_buf()));
    }
    if git_stdout_optional(local_repo, &["rev-parse", "--git-dir"]).is_none() {
        return Err(WorktreeError::NotAGitRepo(local_repo.to_path_buf()));
    }

    let target = absolutize(worktree_path)?;
    let canon_target = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());

    for active in active_paths {
        let abs_active = absolutize(active)?;
        let canon_active = std::fs::canonicalize(&abs_active).unwrap_or(abs_active);
        if canon_active == canon_target {
            return Err(WorktreeError::ActiveWorktree(target));
        }
    }

    let entries = parse_worktree_list(local_repo)?;
    // The first stanza of `git worktree list --porcelain` is always the main worktree.
    if let Some(main_wt) = entries.first() {
        let canon_main =
            std::fs::canonicalize(&main_wt.path).unwrap_or_else(|_| main_wt.path.clone());
        if canon_main == canon_target {
            return Err(WorktreeError::ActiveWorktree(target));
        }
    }

    let matched = entries.iter().find(|entry| {
        let canon_entry = std::fs::canonicalize(&entry.path).unwrap_or_else(|_| entry.path.clone());
        canon_entry == canon_target
    });
    if let Some(entry) = matched
        && entry.locked
    {
        return Err(WorktreeError::ActiveWorktree(target));
    }

    if target.is_dir() && is_worktree_dirty(&target) {
        return Err(WorktreeError::DirtyWorktree(target));
    }

    let target_str = target.to_string_lossy().into_owned();
    git_stdout(local_repo, &["worktree", "remove", "--", &target_str])?;
    let _ = git_run(local_repo, &["worktree", "prune"]);
    Ok(())
}

/// Safely prunes all clean, unlocked, inactive managed worktrees for `local_repo`, returning
/// the paths that were removed. Dirty or active worktrees are skipped cleanly.
pub fn prune_unused_managed_worktrees(
    local_repo: &Path, worktrees_dir: Option<&Path>, active_paths: &[PathBuf],
) -> Result<Vec<PathBuf>, WorktreeError> {
    let listed = list_managed_worktrees(local_repo, worktrees_dir)?;
    let mut pruned = Vec::new();
    for wt in listed {
        if wt.locked || wt.dirty {
            continue;
        }
        match prune_managed_worktree(local_repo, &wt.path, active_paths) {
            Ok(()) => pruned.push(wt.path),
            Err(WorktreeError::ActiveWorktree(_) | WorktreeError::DirtyWorktree(_)) => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(pruned)
}

/// Captures a lightweight, local-only hidden Git ref (`refs/lb/checkpoints/<thread_id>/<turn_id>`)
/// recording the exact working tree (and staged tree metadata) at turn settle, with zero vault
/// sync cost and without mutating the real git index or working tree.
///
/// Returns `Ok(None)` when `repo_dir` is not inside a git work tree.
pub fn capture_local_checkpoint(
    repo_dir: &Path, thread_id: Uuid, turn_id: Uuid,
) -> Result<Option<LocalCheckpoint>, WorktreeError> {
    if !repo_dir.exists() || !repo_dir.is_dir() {
        return Ok(None);
    }
    let Some(inside) = git_stdout_optional(repo_dir, &["rev-parse", "--is-inside-work-tree"])
    else {
        return Ok(None);
    };
    if inside.trim() != "true" {
        return Ok(None);
    }

    let repo_root_str = git_stdout(repo_dir, &["rev-parse", "--show-toplevel"])?;
    let repo_root = PathBuf::from(repo_root_str.trim());

    let Some(head_oid) =
        git_stdout_optional(&repo_root, &["rev-parse", "--verify", "HEAD^{commit}"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let head_tree = git_stdout(&repo_root, &["rev-parse", "--verify", "HEAD^{tree}"])?
        .trim()
        .to_string();

    let temp_dir = TempDirGuard::new("local-cp")?;
    let (staged_tree, snapshot_tree) =
        capture_temp_trees(&repo_root, &head_tree, temp_dir.path())?;

    let mut message = format!(
        "lb-checkpoint\nthread: {thread_id}\nturn: {turn_id}\nhead: {head_oid}\n"
    );
    if let Some(ref st) = staged_tree {
        message.push_str(&format!("staged_tree: {st}\n"));
    }

    let commit_oid = create_synthetic_commit(&repo_root, &snapshot_tree, &head_oid, &message)?;
    let ref_name = local_checkpoint_ref(thread_id, turn_id);
    git_stdout(&repo_root, &["update-ref", &ref_name, &commit_oid])?;

    Ok(Some(LocalCheckpoint {
        thread_id,
        turn_id,
        ref_name,
        commit_oid,
        head_oid,
        staged_tree,
    }))
}

/// Lists all local hidden turn checkpoints recorded for `thread_id` in `repo_dir`.
pub fn list_local_checkpoints(
    repo_dir: &Path, thread_id: Uuid,
) -> Result<Vec<LocalCheckpoint>, WorktreeError> {
    if !repo_dir.exists() {
        return Err(WorktreeError::MissingPath(repo_dir.to_path_buf()));
    }
    if git_stdout_optional(repo_dir, &["rev-parse", "--git-dir"]).is_none() {
        return Err(WorktreeError::NotAGitRepo(repo_dir.to_path_buf()));
    }

    let prefix = format!("refs/lb/checkpoints/{thread_id}/");
    let raw = git_stdout(
        repo_dir,
        &["for-each-ref", "--format=%(refname) %(objectname)", &prefix],
    )?;

    let mut out = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let Some((ref_name, commit_oid)) = line.split_once(' ') else { continue };
        let Some(turn_str) = ref_name.strip_prefix(&prefix) else { continue };
        let Ok(turn_id) = Uuid::parse_str(turn_str) else { continue };
        let (head_oid, staged_tree) = read_local_checkpoint_metadata(repo_dir, commit_oid);
        out.push(LocalCheckpoint {
            thread_id,
            turn_id,
            ref_name: ref_name.to_string(),
            commit_oid: commit_oid.to_string(),
            head_oid,
            staged_tree,
        });
    }
    Ok(out)
}

/// Reverts the working tree at `repo_dir` to the local hidden checkpoint captured at
/// `refs/lb/checkpoints/<thread_id>/<turn_id>`, enabling T3's "Revert files too" vs
/// "Revert and keep changes" rewind choice.
///
/// Restores tracked, staged, and untracked non-ignored files to match the checkpoint while
/// leaving gitignored files untouched and running all git commands with hooks/submodules/LFS
/// disabled. Returns the restored checkpoint commit OID.
pub fn revert_worktree_to_checkpoint(
    repo_dir: &Path, thread_id: Uuid, turn_id: Uuid,
) -> Result<String, WorktreeError> {
    if !repo_dir.exists() {
        return Err(WorktreeError::MissingPath(repo_dir.to_path_buf()));
    }
    let Some(inside) = git_stdout_optional(repo_dir, &["rev-parse", "--is-inside-work-tree"])
    else {
        return Err(WorktreeError::NotAGitRepo(repo_dir.to_path_buf()));
    };
    if inside.trim() != "true" {
        return Err(WorktreeError::NotAGitRepo(repo_dir.to_path_buf()));
    }

    let repo_root_str = git_stdout(repo_dir, &["rev-parse", "--show-toplevel"])?;
    let repo_root = PathBuf::from(repo_root_str.trim());

    let ref_name = local_checkpoint_ref(thread_id, turn_id);
    let Some(checkpoint_oid) = git_stdout_optional(
        &repo_root,
        &["rev-parse", "--verify", "--quiet", &format!("{ref_name}^{{commit}}")],
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty()) else {
        return Err(WorktreeError::CheckpointNotFound { thread_id, turn_id });
    };

    let (orig_head, staged_tree) = read_local_checkpoint_metadata(&repo_root, &checkpoint_oid);
    let current_head = git_stdout_optional(&repo_root, &["rev-parse", "--verify", "HEAD^{commit}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    // 1. Remove untracked non-ignored files introduced after the checkpoint (preserves gitignored files).
    git_stdout(&repo_root, &["clean", "-fd", "--", "."])?;

    // 2. Restore exact working-tree snapshot from `checkpoint_oid` (deleting tracked files added since).
    if tree_is_non_empty(&repo_root, &checkpoint_oid)? {
        git_stdout(
            &repo_root,
            &[
                "checkout",
                "--no-overlay",
                "--ignore-skip-worktree-bits",
                &checkpoint_oid,
                "--",
                ".",
            ],
        )?;
    } else {
        let _ = git_run(&repo_root, &["rm", "-rf", "--quiet", "--ignore-unmatch", "--", "."]);
    }

    // 3. Restore index state: if HEAD hasn't moved and a staged tree was recorded, restore that
    //    exact staged index; otherwise reset index to current HEAD so working-tree diffs are clear.
    let reset_target = if !orig_head.is_empty() && current_head == orig_head {
        staged_tree.as_deref().unwrap_or(&current_head)
    } else if !current_head.is_empty() {
        &current_head
    } else {
        ""
    };

    if !reset_target.is_empty() {
        if tree_is_non_empty(&repo_root, reset_target)?
            || tree_is_non_empty(&repo_root, &checkpoint_oid)?
        {
            git_stdout(&repo_root, &["reset", "--quiet", reset_target, "--", "."])?;
        } else {
            git_stdout(&repo_root, &["read-tree", "--empty"])?;
        }
    }

    Ok(checkpoint_oid)
}

fn local_checkpoint_ref(thread_id: Uuid, turn_id: Uuid) -> String {
    format!("refs/lb/checkpoints/{thread_id}/{turn_id}")
}

fn read_local_checkpoint_metadata(repo_dir: &Path, commit_oid: &str) -> (String, Option<String>) {
    let body = git_stdout_optional(repo_dir, &["log", "-1", "--format=%B", commit_oid])
        .unwrap_or_default();
    let mut head = String::new();
    let mut staged_tree = None;
    for line in body.lines() {
        if let Some(val) = line.strip_prefix("head: ") {
            head = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("staged_tree: ") {
            let trimmed = val.trim();
            if validate_commit_oid(trimmed).is_ok() {
                staged_tree = Some(trimmed.to_string());
            }
        }
    }
    if head.is_empty()
        && let Ok(parents) = commit_parents(repo_dir, commit_oid)
        && let Some(first) = parents.first()
    {
        head = first.clone();
    }
    (head, staged_tree)
}

/// Captures `(optional_staged_tree_oid, snapshot_tree_oid)` using temporary `GIT_INDEX_FILE`
/// copies so the repository's real `.git/index` and working tree are NEVER mutated.
fn capture_temp_trees(
    repo_root: &Path, head_tree: &str, temp_dir: &Path,
) -> Result<(Option<String>, String), WorktreeError> {
    let real_index_raw = git_stdout(repo_root, &["rev-parse", "--git-path", "index"])?;
    let real_index_rel = PathBuf::from(real_index_raw.trim());
    let real_index = if real_index_rel.is_absolute() {
        real_index_rel
    } else {
        repo_root.join(real_index_rel)
    };

    let staged_index = temp_dir.join("staged.index");
    let snapshot_index = temp_dir.join("snapshot.index");

    if real_index.is_file() {
        std::fs::copy(&real_index, &staged_index)?;
        std::fs::copy(&real_index, &snapshot_index)?;
    } else {
        let staged_env = [("GIT_INDEX_FILE", staged_index.to_string_lossy().into_owned())];
        let snap_env = [("GIT_INDEX_FILE", snapshot_index.to_string_lossy().into_owned())];
        git_stdout_with_env(repo_root, &["read-tree", "HEAD"], &staged_env)?;
        git_stdout_with_env(repo_root, &["read-tree", "HEAD"], &snap_env)?;
    }

    let staged_idx_str = staged_index.to_string_lossy().into_owned();
    let staged_tree_raw =
        git_stdout_with_env(repo_root, &["write-tree"], &[("GIT_INDEX_FILE", staged_idx_str)])?
            .trim()
            .to_string();
    let staged_tree = (staged_tree_raw != head_tree).then_some(staged_tree_raw);

    let snap_idx_str = snapshot_index.to_string_lossy().into_owned();
    let snap_env = [("GIT_INDEX_FILE", snap_idx_str)];
    git_stdout_with_env(repo_root, &["add", "-A"], &snap_env)?;
    let snapshot_tree = git_stdout_with_env(repo_root, &["write-tree"], &snap_env)?
        .trim()
        .to_string();

    Ok((staged_tree, snapshot_tree))
}

fn create_synthetic_commit(
    repo_root: &Path, tree_oid: &str, parent_oid: &str, message: &str,
) -> Result<String, WorktreeError> {
    let env_owned: Vec<(&str, String)> = SYNTHETIC_COMMIT_ENV
        .iter()
        .map(|(k, v)| (*k, (*v).to_string()))
        .collect();
    let oid = git_stdout_with_env(
        repo_root,
        &["commit-tree", tree_oid, "-p", parent_oid, "-m", message],
        &env_owned,
    )?
    .trim()
    .to_string();
    validate_commit_oid(&oid)?;
    Ok(oid)
}

fn resolve_bundle_remote(repo_root: &Path, branch: Option<&str>) -> Option<String> {
    if let Some(branch) = branch
        && let Some(remote) =
            git_stdout_optional(repo_root, &["config", "--get", &format!("branch.{branch}.remote")])
    {
        let remote = remote.trim();
        if !remote.is_empty() && remote != "." && remote_has_refs(repo_root, remote) {
            return Some(remote.to_string());
        }
    }
    if remote_has_refs(repo_root, "origin") {
        return Some("origin".to_string());
    }
    None
}

fn remote_has_refs(repo_root: &Path, remote: &str) -> bool {
    let prefix = format!("refs/remotes/{remote}");
    git_stdout_optional(repo_root, &["for-each-ref", "--count=1", &prefix])
        .is_some_and(|s| !s.trim().is_empty())
}

fn count_unpushed_commits(repo_root: &Path, remote: Option<&str>) -> u64 {
    match remote {
        Some(r) => {
            let not_remote = format!("--remotes={r}");
            git_stdout_optional(repo_root, &["rev-list", "--count", "HEAD", "--not", &not_remote])
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0)
        }
        None => git_stdout_optional(repo_root, &["rev-list", "--count", "HEAD"])
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0),
    }
}

fn verify_bundle_with_remote_fallback(
    local_repo: &Path, bundle_path: &str,
) -> Result<(), WorktreeError> {
    let first = git_run(local_repo, &["bundle", "verify", bundle_path])?;
    if first.status.success() {
        return Ok(());
    }

    // Attempt fetching `origin` first, then any remaining configured remotes.
    let remotes_raw = git_stdout_optional(local_repo, &["remote"]).unwrap_or_default();
    let mut remotes: Vec<String> = Vec::new();
    for r in remotes_raw.lines().map(str::trim).filter(|r| !r.is_empty()) {
        if r == "origin" {
            remotes.insert(0, r.to_string());
        } else {
            remotes.push(r.to_string());
        }
    }
    for remote in remotes {
        let _ = git_run(local_repo, &["fetch", "--no-tags", &remote]);
    }

    let retry = git_run(local_repo, &["bundle", "verify", bundle_path])?;
    if retry.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&retry.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&retry.stdout).trim().to_string();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    Err(WorktreeError::InvalidBundle(detail))
}

fn verify_commit_object(
    local_repo: &Path, oid: &str, label: &str,
) -> Result<(), WorktreeError> {
    let kind = git_stdout(local_repo, &["cat-file", "-t", oid]).map_err(|_| {
        WorktreeError::InvalidBundle(format!("{label} commit {oid} not present in repository"))
    })?;
    if kind.trim() != "commit" {
        return Err(WorktreeError::InvalidBundle(format!(
            "{label} OID {oid} is a `{}`, expected `commit`",
            kind.trim()
        )));
    }
    Ok(())
}

fn commit_parents(local_repo: &Path, oid: &str) -> Result<Vec<String>, WorktreeError> {
    let raw = git_stdout(local_repo, &["rev-list", "--parents", "-n", "1", oid])?;
    let mut parts = raw.split_whitespace();
    let _self_oid = parts.next();
    Ok(parts.map(str::to_string).collect())
}

fn verify_direct_child(
    local_repo: &Path, child_oid: &str, expected_parent: &str, label: &str,
) -> Result<(), WorktreeError> {
    verify_commit_object(local_repo, child_oid, label)?;
    let parents = commit_parents(local_repo, child_oid)?;
    if parents.len() != 1 || parents[0] != expected_parent {
        return Err(WorktreeError::InvalidBundle(format!(
            "{label} commit {child_oid} is not a direct single-parent child of tip {expected_parent} (found parents: {parents:?})"
        )));
    }
    Ok(())
}

fn tree_is_non_empty(dir: &Path, treeish: &str) -> Result<bool, WorktreeError> {
    let out = git_stdout(dir, &["ls-tree", "--name-only", treeish])?;
    Ok(!out.trim().is_empty())
}

fn is_worktree_dirty(worktree_path: &Path) -> bool {
    git_stdout_optional(worktree_path, &["status", "--porcelain"])
        .is_some_and(|s| !s.trim().is_empty())
}

fn parse_worktree_list(local_repo: &Path) -> Result<Vec<ManagedWorktree>, WorktreeError> {
    let raw = git_stdout(local_repo, &["worktree", "list", "--porcelain"])?;
    let mut result = Vec::new();
    let mut current: Option<ManagedWorktree> = None;

    for line in raw.lines() {
        if line.trim().is_empty() {
            if let Some(entry) = current.take() {
                result.push(entry);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                result.push(entry);
            }
            current = Some(ManagedWorktree {
                path: PathBuf::from(path.trim()),
                head: None,
                branch: None,
                bare: false,
                detached: false,
                locked: false,
                prunable: false,
                dirty: false,
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                entry.head = Some(head.trim().to_string());
            } else if let Some(branch_ref) = line.strip_prefix("branch ") {
                let short = branch_ref
                    .trim()
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch_ref.trim());
                entry.branch = Some(short.to_string());
            } else if line == "bare" {
                entry.bare = true;
            } else if line == "detached" {
                entry.detached = true;
            } else if line == "locked" || line.starts_with("locked ") {
                entry.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                entry.prunable = true;
            }
        }
    }
    if let Some(entry) = current.take() {
        result.push(entry);
    }
    Ok(result)
}

fn find_worktree_for_branch(
    local_repo: &Path, branch: &str,
) -> Result<Option<PathBuf>, WorktreeError> {
    let list = parse_worktree_list(local_repo)?;
    Ok(list
        .into_iter()
        .find(|wt| wt.branch.as_deref() == Some(branch))
        .map(|wt| wt.path))
}

fn repo_basename(local_repo: &Path) -> String {
    let common_raw = git_stdout_optional(local_repo, &["rev-parse", "--git-common-dir"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let candidate_dir = match common_raw {
        Some(common) => {
            let p = PathBuf::from(&common);
            let abs = if p.is_absolute() { p } else { local_repo.join(p) };
            let canon = std::fs::canonicalize(&abs).unwrap_or(abs);
            if canon.file_name().and_then(|n| n.to_str()) == Some(".git") {
                canon.parent().map(Path::to_path_buf).unwrap_or(canon)
            } else {
                canon
            }
        }
        None => std::fs::canonicalize(local_repo).unwrap_or_else(|_| local_repo.to_path_buf()),
    };

    let raw_name = candidate_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo");
    let stripped = raw_name.strip_suffix(".git").unwrap_or(raw_name);
    sanitize_branch_name(stripped)
}

fn resolve_unique_worktree_path(
    local_repo: &Path, worktrees_dir: &Path, branch: Option<&str>,
) -> Result<PathBuf, WorktreeError> {
    let base_dir = absolutize(worktrees_dir)?;
    let repo_name = repo_basename(local_repo);
    let branch_dir = branch
        .map(sanitize_branch_name)
        .unwrap_or_else(|| "detached".to_string());
    let repo_parent = base_dir.join(repo_name);
    let candidate = repo_parent.join(&branch_dir);
    if std::fs::symlink_metadata(&candidate).is_err() {
        return Ok(candidate);
    }
    for _ in 0..32 {
        let id = Uuid::new_v4().simple().to_string();
        let id8 = &id[..8];
        let suffixed = repo_parent.join(format!("{branch_dir}-{id8}"));
        if std::fs::symlink_metadata(&suffixed).is_err() {
            return Ok(suffixed);
        }
    }
    Err(WorktreeError::TargetExists(candidate))
}

fn resolve_managed_base_commit(
    local_repo: &Path, base: Option<&str>,
) -> Result<String, WorktreeError> {
    if let Some(base_ref) = base {
        if base_ref.is_empty() || base_ref.starts_with('-') || base_ref.contains('\0') {
            return Err(WorktreeError::InvalidBranch(base_ref.to_string()));
        }
        let oid = git_stdout(local_repo, &["rev-parse", "--verify", &format!("{base_ref}^{{commit}}")])?
            .trim()
            .to_string();
        validate_commit_oid(&oid)?;
        return Ok(oid);
    }
    for candidate in ["origin/HEAD^{commit}", "HEAD^{commit}"] {
        if let Some(oid) = git_stdout_optional(local_repo, &["rev-parse", "--verify", candidate]) {
            let oid = oid.trim().to_string();
            if validate_commit_oid(&oid).is_ok() {
                return Ok(oid);
            }
        }
    }
    Err(WorktreeError::InvalidCommit("could not resolve base commit from origin/HEAD or HEAD".into()))
}

fn safe_git_command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(SAFE_GIT_FLAGS)
        .args(args)
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn git_run(dir: &Path, args: &[&str]) -> Result<std::process::Output, WorktreeError> {
    Ok(safe_git_command(dir, args).output()?)
}

fn git_status_ok(dir: &Path, args: &[&str]) -> bool {
    safe_git_command(dir, args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn git_stdout_optional(dir: &Path, args: &[&str]) -> Option<String> {
    let output = safe_git_command(dir, args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_stdout(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let bytes = git_bytes(dir, args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn git_stdout_with_env(
    dir: &Path, args: &[&str], envs: &[(&str, String)],
) -> Result<String, WorktreeError> {
    let mut cmd = safe_git_command(dir, args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd.output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(WorktreeError::Git {
            args: args.iter().map(|s| (*s).to_string()).collect(),
            detail,
        })
    }
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, WorktreeError> {
    let output = git_run(dir, args)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(WorktreeError::Git {
            args: args.iter().map(|s| (*s).to_string()).collect(),
            detail,
        })
    }
}

fn git_with_stdin(
    dir: &Path, args: &[&str], stdin_bytes: &[u8],
) -> Result<std::process::Output, WorktreeError> {
    let mut child = safe_git_command(dir, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_bytes)?;
    }
    Ok(child.wait_with_output()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!("lb-wt-sec-{prefix}-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test User")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test User")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git must be installed");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo(dir: &Path) -> String {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "--initial-branch=main"]);
        git(dir, &["config", "user.name", "Test User"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        std::fs::write(dir.join("README.md"), "hi\n").unwrap();
        git(dir, &["add", "README.md"]);
        git(dir, &["commit", "-m", "init"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    fn minimal_checkpoint(base_commit: &str) -> GitCheckpoint {
        GitCheckpoint {
            remote_url: None,
            repo_root: "/repo".into(),
            subpath: None,
            branch: "main".into(),
            head_commit: base_commit.into(),
            base_commit: base_commit.into(),
            patch: EncodedBlob::empty(),
            untracked_files: Vec::new(),
            skipped_files: Vec::new(),
        }
    }

    #[test]
    fn validate_relative_path_rejects_git_backslash_nul_and_traversal() {
        for bad in [
            "",
            ".",
            "./a.txt",
            "../outside.txt",
            "a/../b.txt",
            "/etc/passwd",
            ".git",
            ".git/config",
            ".GIT/hooks/pre-commit",
            "sub/.git/hooks/post-checkout",
            "sub/.GiT/HEAD",
            r"sub\evil.txt",
            "a\0b.txt",
        ] {
            assert!(
                matches!(validate_relative_path(bad), Err(WorktreeError::UnsafePath(_))),
                "expected UnsafePath for {bad:?}"
            );
        }

        for good in ["README.md", "src/lib.rs", ".gitignore", ".github/workflows/ci.yml"] {
            assert!(validate_relative_path(good).is_ok(), "expected ok for {good:?}");
        }
    }

    #[test]
    fn rejects_git_argument_and_refspec_injection() {
        let tmp = TempDir::new("arg-inj");
        let repo = tmp.path().join("repo");
        let head = init_repo(&repo);

        for malicious_commit in [
            "--upload-pack=touch /tmp/pwned",
            "+refs/heads/evil:refs/heads/main",
            "HEAD",
            "deadbeef",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ] {
            let mut cp = minimal_checkpoint(&head);
            cp.base_commit = malicious_commit.into();
            let wt = tmp.path().join(format!("wt-{}", Uuid::new_v4()));
            let err = materialize_worktree(&repo, &wt, &cp).unwrap_err();
            assert!(
                matches!(err, WorktreeError::InvalidCommit(_)),
                "expected InvalidCommit for {malicious_commit:?}, got {err:?}"
            );
            assert!(!wt.exists());
        }

        for malicious_branch in ["", "--force", "-b", "HEAD", "bad..branch", "a\0b"] {
            let cp = minimal_checkpoint(&head);
            let wt = tmp.path().join(format!("wt-br-{}", Uuid::new_v4()));
            let err = materialize_worktree_with_options(
                &repo,
                &wt,
                &cp,
                &WorktreeOptions { branch: Some(malicious_branch.into()), base_override: None },
            )
            .unwrap_err();
            assert!(
                matches!(err, WorktreeError::InvalidBranch(_)),
                "expected InvalidBranch for {malicious_branch:?}, got {err:?}"
            );
            assert!(!wt.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_blocked_and_rolls_back_worktree_and_branch() {
        let tmp = TempDir::new("symlink");
        let repo = tmp.path().join("repo");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let _ = init_repo(&repo);

        // Commit a directory symlink and a dangling file symlink inside the repository.
        std::os::unix::fs::symlink(&outside, repo.join("escape_dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("dangling_target.sh"), repo.join("dangling.sh"))
            .unwrap();
        git(&repo, &["add", "escape_dir", "dangling.sh"]);
        git(&repo, &["commit", "-m", "add symlinks"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);

        // 1. Escape through symlinked directory must fail, write nothing outside, and roll back.
        let mut cp_dir = minimal_checkpoint(&head);
        cp_dir.untracked_files.push(CapturedFile {
            path: "escape_dir/pwn.sh".into(),
            executable: true,
            content: EncodedBlob::encode(b"#!/bin/sh\necho pwned\n").unwrap(),
        });
        let wt1 = tmp.path().join("wt-sym-dir");
        let err = materialize_worktree_with_options(
            &repo,
            &wt1,
            &cp_dir,
            &WorktreeOptions { branch: Some("handoff/sym-dir".into()), base_override: None },
        )
        .unwrap_err();
        assert!(matches!(err, WorktreeError::UnsafePath(_)), "got {err:?}");
        assert!(!outside.join("pwn.sh").exists(), "must not write outside worktree");
        assert!(std::fs::symlink_metadata(&wt1).is_err(), "worktree dir must be rolled back");
        assert!(
            !git_status_ok(&repo, &["show-ref", "--verify", "--quiet", "refs/heads/handoff/sym-dir"]),
            "created branch must be deleted on rollback"
        );
        let wt_list = git(&repo, &["worktree", "list", "--porcelain"]);
        assert!(
            !wt_list.contains(&wt1.to_string_lossy().into_owned()),
            "worktree must not remain registered: {wt_list}"
        );

        // 2. Writing onto a dangling symlink must also fail and not create the target outside.
        let mut cp_dangling = minimal_checkpoint(&head);
        cp_dangling.untracked_files.push(CapturedFile {
            path: "dangling.sh".into(),
            executable: true,
            content: EncodedBlob::encode(b"#!/bin/sh\necho pwned\n").unwrap(),
        });
        let wt2 = tmp.path().join("wt-sym-dangling");
        let err = materialize_worktree(&repo, &wt2, &cp_dangling).unwrap_err();
        assert!(matches!(err, WorktreeError::UnsafePath(_)), "got {err:?}");
        assert!(
            !outside.join("dangling_target.sh").exists(),
            "must not materialize through dangling symlink"
        );
        assert!(std::fs::symlink_metadata(&wt2).is_err(), "worktree dir must be rolled back");
    }

    #[test]
    fn bounded_decode_prevents_oom_and_rejects_oversized_payloads() {
        // Untrusted huge `uncompressed_len` with tiny gzip payload must NOT panic on OOM.
        let mut small = EncodedBlob::encode(&vec![b'x'; 512]).unwrap();
        assert_eq!(small.compression, Compression::Gzip);
        small.uncompressed_len = usize::MAX;
        let decoded = small.decode_limited(1024).unwrap();
        assert_eq!(decoded.len(), 512);

        // Gzip bomb exceeding limit must fail with PayloadTooLarge.
        let big = EncodedBlob::encode(&vec![0u8; 8192]).unwrap();
        assert_eq!(big.compression, Compression::Gzip);
        let err = big.decode_limited(1024).unwrap_err();
        assert!(matches!(err, WorktreeError::PayloadTooLarge { .. }), "got {err:?}");

        // Compression::None exceeding limit must also fail with PayloadTooLarge.
        let raw = EncodedBlob {
            compression: Compression::None,
            data_base64: base64::encode(vec![b'a'; 200]),
            uncompressed_len: 200,
        };
        let err = raw.decode_limited(100).unwrap_err();
        assert!(matches!(err, WorktreeError::PayloadTooLarge { .. }), "got {err:?}");

        // `from_gzip_bytes` rejects a gzip stream decompressing past MAX_CHECKPOINT_JSON_BYTES.
        let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..=128 {
            encoder.write_all(&chunk).unwrap();
        }
        let bomb = encoder.finish().unwrap();
        let err = GitCheckpoint::from_gzip_bytes(&bomb).unwrap_err();
        assert!(matches!(err, WorktreeError::PayloadTooLarge { .. }), "got {err:?}");
    }
}
