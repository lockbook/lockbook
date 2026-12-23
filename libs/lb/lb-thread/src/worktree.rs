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

/// Maximum size (in bytes) of an individual untracked file included in a [`GitCheckpoint`].
/// Larger untracked files are omitted and listed in [`GitCheckpoint::skipped_files`].
pub const MAX_UNTRACKED_FILE_BYTES: u64 = 2 * 1024 * 1024;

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

fn git_run(dir: &Path, args: &[&str]) -> Result<std::process::Output, WorktreeError> {
    Ok(Command::new("git").current_dir(dir).args(args).output()?)
}

fn git_status_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn git_stdout_optional(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").current_dir(dir).args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_stdout(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let bytes = git_bytes(dir, args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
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
    let mut child = Command::new("git")
        .current_dir(dir)
        .args(args)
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
    use uuid::Uuid;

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
