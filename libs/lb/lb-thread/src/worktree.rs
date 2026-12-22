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
        if self.uncompressed_len == 0 && self.data_base64.is_empty() {
            return Ok(Vec::new());
        }
        let decoded = base64::decode(&self.data_base64)?;
        match self.compression {
            Compression::None => Ok(decoded),
            Compression::Gzip => {
                let mut decoder = GzDecoder::new(&decoded[..]);
                let mut out = Vec::with_capacity(self.uncompressed_len);
                decoder.read_to_end(&mut out)?;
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
        Ok(serde_json::from_slice(bytes)?)
    }

    pub fn to_gzip_bytes(&self) -> Result<Vec<u8>, WorktreeError> {
        let json = self.to_json_bytes()?;
        let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&json)?;
        Ok(encoder.finish()?)
    }

    pub fn from_gzip_bytes(bytes: &[u8]) -> Result<Self, WorktreeError> {
        let mut decoder = GzDecoder::new(bytes);
        let mut json = Vec::new();
        decoder.read_to_end(&mut json)?;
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

    let worktree_path = absolutize(target_worktree_dir)?;
    if worktree_path.exists() {
        return Err(WorktreeError::TargetExists(worktree_path));
    }
    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let base_commit = options
        .base_override
        .as_deref()
        .unwrap_or(&checkpoint.base_commit)
        .to_string();

    ensure_commit_available(local_repo, &base_commit)?;

    let worktree_str = worktree_path.to_string_lossy().into_owned();
    match &options.branch {
        Some(branch) => {
            git_stdout(
                local_repo,
                &["worktree", "add", "-b", branch, &worktree_str, &base_commit],
            )?;
        }
        None => {
            git_stdout(local_repo, &["worktree", "add", "--detach", &worktree_str, &base_commit])?;
        }
    }

    let mut conflicted: BTreeSet<String> = BTreeSet::new();
    let mut reject_files_written = false;
    let mut apply_detail = String::new();

    let patch_bytes = checkpoint.patch.decode()?;
    if !patch_bytes.is_empty() {
        let output =
            git_with_stdin(&worktree_path, &["apply", "--3way", "--whitespace=nowarn", "-"], &patch_bytes)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            apply_detail = stderr.clone();

            // Collect files in unmerged state from 3-way merge conflicts.
            let unmerged = git_stdout_optional(
                &worktree_path,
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
                    &worktree_path,
                    &["apply", "--reject", "--whitespace=nowarn", "-"],
                    &patch_bytes,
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
    for file in &checkpoint.untracked_files {
        validate_relative_path(&file.path)?;
        let dest = worktree_path.join(&file.path);
        let bytes = file.content.decode()?;
        if dest.exists() {
            let existing = std::fs::read(&dest).unwrap_or_default();
            if existing != bytes {
                conflicted.insert(file.path.clone());
                untracked_conflicts.push(file.path.clone());
                let incoming = worktree_path.join(format!("{}.handoff", file.path));
                if let Some(parent) = incoming.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&incoming, &bytes)?;
                if file.executable {
                    set_executable(&incoming)?;
                }
            }
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, &bytes)?;
        if file.executable {
            set_executable(&dest)?;
        }
    }

    let conflicted_files: Vec<String> = conflicted.into_iter().collect();
    let skipped_files = checkpoint.skipped_files.clone();
    let applied_cleanly = conflicted_files.is_empty() && apply_detail.is_empty();

    let agent_handoff_note = build_agent_handoff_note(
        &worktree_path,
        &base_commit,
        &conflicted_files,
        &untracked_conflicts,
        &skipped_files,
        reject_files_written,
        &apply_detail,
    );

    Ok(WorktreeHandoffReport {
        worktree_path,
        base_commit,
        applied_cleanly,
        conflicted_files,
        skipped_files,
        agent_handoff_note,
    })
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
    let spec = format!("{commit}^{{commit}}");
    if git_status_ok(local_repo, &["cat-file", "-e", &spec]) {
        return Ok(());
    }

    // Try fetching the specific commit first, then fall back to fetching origin refs.
    let first = git_run(local_repo, &["fetch", "origin", commit])?;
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
    if path.is_empty() {
        return Err(WorktreeError::UnsafePath(path.to_string()));
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return Err(WorktreeError::UnsafePath(path.to_string()));
    }
    for comp in p.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorktreeError::UnsafePath(path.to_string()));
            }
        }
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
fn set_executable(path: &Path) -> Result<(), WorktreeError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(perms.mode() | 0o111);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), WorktreeError> {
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
