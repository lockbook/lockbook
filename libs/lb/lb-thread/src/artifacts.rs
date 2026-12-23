//! Thread artifact scanning, deduplicated capture, in-place v3 updates, and CAS conflict handling.
//!
//! Agents working on a host machine frequently produce local images, plots, reports, and other
//! artifacts referenced from their prose (`[label](path)` or `![alt](path)`). This module:
//!
//! 1. Scans active `Item::Said` lines across a thread (or a single turn) for local-file links and
//!    embeds (`file://`, absolute host paths, and `cwd`-relative paths), stripping line anchors
//!    (`#L10-L20`, `:10-20`), checking disk existence/size and `git ls-files --error-unmatch`,
//!    and comparing disk SHA-256 against existing [`Body::Artifact`] bindings.
//! 2. Imports local files into the thread's attachments folder (`<thread-stem>-attachments/`,
//!    falling back cleanly to `imports/`) with:
//!    - SHA-256 deduplication across turns (zero duplicate storage),
//!    - Compare-and-swap (CAS) checks before overwriting an existing artifact `file_id` in place
//!      so human edits made inside Lockbook between turns are never silently clobbered,
//!    - Meta v3 history version pinning (`version: Option<u64>`) when the file uses v3 storage.
//! 3. Supports batch one-shot import via [`import_selected_artifacts`] for UI flows.

use crate::{Error, Me, append, device_name, read};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErrKind;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::lazy::ValidationFailure;
use lb_rs::model::thread::{Artifact, Body, Buffer, Item, Line};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

/// Hard size cap for artifact imports (25 MiB), matching Lockbook MCP `attach`.
pub const MAX_ARTIFACT_BYTES: u64 = 25 * 1024 * 1024;

/// Default maximum size (10 MiB) for host auto-attachment of inline local image embeds.
pub const DEFAULT_AUTO_ATTACH_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Threshold matching `lb-rs`'s v3 snapshot diff limit: smaller v3 overwrites use byte diffs so
/// each in-place update appends a distinct v3 revision (`seq`) even before syncing.
const V3_DIFF_LIMIT: usize = 1024 * 1024;

/// A local file referenced in a thread turn that may be imported into Lockbook as an artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactCandidate {
    /// Normalized local filesystem path (with `#L` / `:line` anchors stripped).
    pub local_path: PathBuf,
    /// Path relative to the git repository root or session `cwd`, if inside one.
    pub rel_path: Option<String>,
    /// The turn whose `Item::Said` referenced this file.
    pub turn: Uuid,
    /// `true` when referenced via Markdown image embed syntax `![...](...)`.
    pub is_embed: bool,
    /// File size in bytes on host disk, or `None` if missing / not a regular file.
    pub size_bytes: Option<u64>,
    /// `true` when `git ls-files --error-unmatch` reports the file as tracked in git.
    pub is_git_tracked: bool,
    /// `true` when the thread already has a `Body::Artifact` binding for this path.
    pub already_imported: bool,
    /// `true` when the file was previously imported and its current disk SHA-256 differs.
    pub updated_since_import: bool,
    /// Latest active `Body::Artifact` file ID for this path, if previously imported.
    pub existing_file_id: Option<Uuid>,
    /// Last recorded SHA-256 hex digest for [`Self::existing_file_id`] in active thread bindings.
    pub recorded_sha256: Option<String>,
    /// `true` when the previously imported vault document was modified inside Lockbook since
    /// [`Self::recorded_sha256`], so re-importing will conflict (or create a copy).
    ///
    /// Populated by [`populate_vault_conflicts`] / [`scan_thread_artifacts_with_vault`];
    /// defaults to `false` in [`scan_thread_artifacts`] and [`scan_turn_artifacts`].
    pub vault_conflict: bool,
}

impl ArtifactCandidate {
    /// Whether the "Import artifacts…" UI should pre-check this candidate by default:
    /// existing non-tracked files or inline embeds that have not yet been imported (or changed
    /// since import), while leaving git-tracked source files unchecked.
    pub fn recommended(&self) -> bool {
        self.size_bytes.is_some()
            && (!self.already_imported || self.updated_since_import)
            && (self.is_embed || !self.is_git_tracked)
    }
}

/// How [`import_artifact`] responds when a Lockbook file previously imported for the same local
/// path was edited inside Lockbook (by a human or another client) since our last recorded SHA-256.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// Leave the human-edited Lockbook file untouched and write the new content to a sibling file.
    #[default]
    NewSnapshot,
    /// Do not write anything; return [`ImportOutcome::HumanEditConflict`] so the caller can merge
    /// or re-read first.
    ReturnConflict,
}

/// Result of importing a local file into a thread as a [`Body::Artifact`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportOutcome {
    /// Created a new file in Lockbook and appended a `Body::Artifact` binding.
    Created {
        file_id: Uuid,
        vault_path: String,
        sha256: String,
        version: Option<u64>,
    },
    /// Verified the existing Lockbook file was unchanged since our last import, overwrote it in
    /// place on the same `file_id`, and appended a new `Body::Artifact` binding.
    UpdatedInPlace {
        file_id: Uuid,
        vault_path: String,
        sha256: String,
        version: Option<u64>,
    },
    /// Reused an existing Lockbook file whose content already matched `sha256` (zero duplicate
    /// storage), appending a lightweight `Body::Artifact` binding for this turn when needed.
    Reused {
        file_id: Uuid,
        vault_path: Option<String>,
        sha256: String,
        version: Option<u64>,
        binding_appended: bool,
    },
    /// Created a new sibling file because the previously imported Lockbook file was modified by a
    /// human since our last import (under [`ConflictPolicy::NewSnapshot`]).
    CreatedConflictSnapshot {
        file_id: Uuid,
        previous_file_id: Uuid,
        vault_path: String,
        sha256: String,
        version: Option<u64>,
    },
    /// Aborted without writing because the previously imported Lockbook file was modified by a
    /// human since our last import (under [`ConflictPolicy::ReturnConflict`]).
    HumanEditConflict {
        file_id: Uuid,
        path: String,
        expected_sha256: String,
        current_sha256: String,
    },
}

impl ImportOutcome {
    pub fn file_id(&self) -> Uuid {
        match self {
            ImportOutcome::Created { file_id, .. }
            | ImportOutcome::UpdatedInPlace { file_id, .. }
            | ImportOutcome::Reused { file_id, .. }
            | ImportOutcome::CreatedConflictSnapshot { file_id, .. }
            | ImportOutcome::HumanEditConflict { file_id, .. } => *file_id,
        }
    }

    pub fn is_conflict(&self) -> bool {
        matches!(self, ImportOutcome::HumanEditConflict { .. })
    }
}

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// True when `path` has a common raster or vector image extension eligible for inline auto-attach.
pub fn is_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
    )
}

/// Scans all active `Item::Said` lines across `buffer` for Markdown links (`[...](...)`) and
/// embeds (`![...](...)`) pointing to local files.
pub fn scan_thread_artifacts(buffer: &Buffer, cwd: Option<&Path>) -> Vec<ArtifactCandidate> {
    scan_artifacts_filtered(buffer, None, cwd)
}

/// Scans all active `Item::Said` lines across `buffer` for Markdown links (`[...](...)`) and
/// embeds (`![...](...)`) pointing to local files, and checks previously imported Lockbook vault
/// documents for human edits since the last recorded `Body::Artifact` SHA-256.
pub async fn scan_thread_artifacts_with_vault<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, buffer: &Buffer, cwd: Option<&Path>,
) -> Vec<ArtifactCandidate> {
    let buffer = buffer.clone();
    let cwd = cwd.map(Path::to_path_buf);
    let mut candidates =
        tokio::task::spawn_blocking(move || scan_thread_artifacts(&buffer, cwd.as_deref()))
            .await
            .unwrap_or_default();
    populate_vault_conflicts(lb, &mut candidates).await;
    candidates
}

/// Checks each already-imported candidate's Lockbook vault document against its recorded
/// `Body::Artifact` SHA-256 and sets [`ArtifactCandidate::vault_conflict`] to `true` when a human
/// (or another client) has modified the vault document since the last recorded import.
pub async fn populate_vault_conflicts<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, candidates: &mut [ArtifactCandidate],
) {
    let mut vault_sha_cache: HashMap<Uuid, Option<String>> = HashMap::new();

    for candidate in candidates.iter_mut() {
        candidate.vault_conflict = false;
        let (Some(file_id), Some(recorded_sha)) =
            (candidate.existing_file_id, candidate.recorded_sha256.as_deref())
        else {
            continue;
        };

        let current_vault_sha = match vault_sha_cache.get(&file_id) {
            Some(cached) => cached.as_deref(),
            None => {
                let computed = lb
                    .read_document(file_id)
                    .await
                    .ok()
                    .map(|bytes| sha256_hex(&bytes));
                vault_sha_cache.insert(file_id, computed);
                vault_sha_cache.get(&file_id).and_then(Option::as_deref)
            }
        };

        let Some(current_vault_sha) = current_vault_sha else {
            continue;
        };
        if current_vault_sha == recorded_sha {
            continue;
        }

        // If the local file on disk already converged to the exact bytes currently in the vault,
        // re-importing reuses the vault document rather than creating a conflict snapshot.
        if candidate.updated_since_import && candidate.size_bytes.is_some() {
            let local_path = candidate.local_path.clone();
            let disk_sha = tokio::task::spawn_blocking(move || {
                std::fs::read(&local_path).ok().map(|b| sha256_hex(&b))
            })
            .await
            .ok()
            .flatten();
            if disk_sha.as_deref() == Some(current_vault_sha) {
                continue;
            }
        }

        candidate.vault_conflict = true;
    }
}

/// Scans only `Item::Said` lines belonging to `turn` for local-file links and embeds.
pub fn scan_turn_artifacts(
    buffer: &Buffer, turn: Uuid, cwd: Option<&Path>,
) -> Vec<ArtifactCandidate> {
    scan_artifacts_filtered(buffer, Some(turn), cwd)
}

fn scan_artifacts_filtered(
    buffer: &Buffer, only_turn: Option<Uuid>, cwd: Option<&Path>,
) -> Vec<ArtifactCandidate> {
    let turns = buffer.turns();
    let active_turns: HashSet<Uuid> = turns.iter().map(|t| t.id).collect();
    if let Some(target) = only_turn
        && !active_turns.contains(&target)
    {
        return Vec::new();
    }

    let session_cwd = buffer
        .latest_session()
        .filter(|s| s.harness != "lockbook" && !s.cwd.trim().is_empty())
        .map(|s| PathBuf::from(s.cwd));
    let effective_cwd: Option<PathBuf> = cwd
        .map(Path::to_path_buf)
        .or(session_cwd)
        .map(|p| normalize_path(&p));

    let checkout_repo_root = turns
        .iter()
        .rev()
        .find_map(|t| t.checkout.and_then(|c| c.repo_root.as_deref()))
        .filter(|r| !r.trim().is_empty())
        .map(|r| normalize_path(Path::new(r)));

    let repo_root = checkout_repo_root
        .or_else(|| effective_cwd.as_deref().and_then(discover_git_root));
    let canon_repo_root = repo_root
        .as_deref()
        .and_then(|r| std::fs::canonicalize(r).ok());
    let canon_cwd = effective_cwd
        .as_deref()
        .and_then(|c| std::fs::canonicalize(c).ok());

    // Active `Body::Artifact` bindings in line order (ignoring rewound turns).
    let active_artifacts: Vec<Artifact<'_>> = buffer
        .artifacts()
        .into_iter()
        .filter(|a| a.turn.is_none_or(|t| active_turns.contains(&t)))
        .collect();

    let mut candidates: Vec<ArtifactCandidate> = Vec::new();
    let mut index_by_path: HashMap<String, usize> = HashMap::new();
    let mut hash_cache: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut git_tracked_cache: HashMap<PathBuf, bool> = HashMap::new();
    let mut git_root_cache: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();

    for line in buffer.lines() {
        let Body::Item { turn, item: Item::Said { text, .. }, .. } = &line.body else {
            continue;
        };
        if !active_turns.contains(turn) {
            continue;
        }
        if only_turn.is_some_and(|t| t != *turn) {
            continue;
        }

        for link in extract_markdown_links(text) {
            let Some(local_path) = resolve_local_target(&link.target, effective_cwd.as_deref())
            else {
                continue;
            };
            let norm_str = path_to_normalized_string(&local_path);
            if let Some(&existing_idx) = index_by_path.get(&norm_str) {
                // Keep the most recent turn that referenced this path, and preserve embed status.
                candidates[existing_idx].turn = *turn;
                if link.is_embed {
                    candidates[existing_idx].is_embed = true;
                }
                continue;
            }

            let size_bytes = std::fs::metadata(&local_path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());

            let rel_path = compute_rel_path(
                &local_path,
                repo_root.as_deref(),
                canon_repo_root.as_deref(),
                effective_cwd.as_deref(),
                canon_cwd.as_deref(),
            );

            let is_git_tracked = if size_bytes.is_some() {
                *git_tracked_cache
                    .entry(local_path.clone())
                    .or_insert_with(|| {
                        check_git_tracked(
                            &local_path,
                            repo_root.as_deref(),
                            canon_repo_root.as_deref(),
                            &mut git_root_cache,
                        )
                    })
            } else {
                false
            };

            let matched_artifact = find_latest_artifact(
                &active_artifacts,
                &local_path,
                rel_path.as_deref(),
            );
            let existing_file_id = matched_artifact.map(|art| art.file_id);
            let recorded_sha256 = matched_artifact.and_then(|art| {
                active_artifacts
                    .iter()
                    .rev()
                    .find(|a| a.file_id == art.file_id && a.sha256.is_some())
                    .and_then(|a| a.sha256)
                    .map(str::to_string)
            });
            let (already_imported, updated_since_import) = match matched_artifact {
                None => (false, false),
                Some(art) => {
                    let updated = if size_bytes.is_some() {
                        let disk_sha = hash_cache
                            .entry(local_path.clone())
                            .or_insert_with(|| {
                                std::fs::read(&local_path).ok().map(|b| sha256_hex(&b))
                            })
                            .as_deref();
                        match (art.sha256, disk_sha) {
                            (Some(recorded), Some(current)) => recorded != current,
                            (None, Some(_)) => true,
                            _ => false,
                        }
                    } else {
                        false
                    };
                    (true, updated)
                }
            };

            let idx = candidates.len();
            index_by_path.insert(norm_str, idx);
            candidates.push(ArtifactCandidate {
                local_path,
                rel_path,
                turn: *turn,
                is_embed: link.is_embed,
                size_bytes,
                is_git_tracked,
                already_imported,
                updated_since_import,
                existing_file_id,
                recorded_sha256,
                vault_conflict: false,
            });
        }
    }

    candidates
}

/// Imports a local file on host disk into Lockbook for `thread`, deduplicating by SHA-256,
/// overwriting unchanged previous imports in place (preserving `file_id` and pinning Meta v3
/// revision numbers), and respecting [`ConflictPolicy`] when a human edited the Lockbook file
/// between turns.
pub async fn import_artifact<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, local_path: &Path, rel_path: Option<&str>, turn: Option<Uuid>,
    policy: ConflictPolicy,
) -> Result<ImportOutcome, Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: device_name() };
    let (outcome, _) =
        import_artifact_as(lb, thread, &me, local_path, rel_path, turn, policy).await?;
    Ok(outcome)
}

/// Same as [`import_artifact`], using an explicit [`Me`] identity and also returning any
/// [`Line`] appended to the thread document (useful for host event emission).
pub async fn import_artifact_as<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, me: &Me, local_path: &Path, rel_path: Option<&str>,
    turn: Option<Uuid>, policy: ConflictPolicy,
) -> Result<(ImportOutcome, Option<Line>), Error> {
    let normalized = normalize_path(local_path);
    let read_path = normalized.clone();
    let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, Error> {
        use std::io::Read as _;

        let meta = std::fs::metadata(&read_path)?;
        if !meta.is_file() {
            return Err(Error::Thread(format!("{} is not a regular file", read_path.display())));
        }
        if meta.len() > MAX_ARTIFACT_BYTES {
            return Err(Error::Thread(format!(
                "{} is {} bytes, which exceeds the {} MiB artifact limit",
                read_path.display(),
                meta.len(),
                MAX_ARTIFACT_BYTES / (1024 * 1024),
            )));
        }
        let file = std::fs::File::open(&read_path)?;
        let fmeta = file.metadata()?;
        if !fmeta.is_file() {
            return Err(Error::Thread(format!("{} is not a regular file", read_path.display())));
        }
        let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
        file.take(MAX_ARTIFACT_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
            return Err(Error::Thread(format!(
                "{} is {} bytes, which exceeds the {} MiB artifact limit",
                read_path.display(),
                bytes.len(),
                MAX_ARTIFACT_BYTES / (1024 * 1024),
            )));
        }
        Ok(bytes)
    })
    .await
    .map_err(|err| Error::Thread(format!("artifact read task failed: {err}")))??;

    let path_str = path_to_normalized_string(&normalized);
    let file_name = normalized
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("artifact.bin");

    import_artifact_bytes_as(
        lb,
        thread,
        me,
        &path_str,
        rel_path,
        file_name,
        &bytes,
        turn,
        policy,
    )
    .await
}

/// Core byte-level artifact import engine shared by local-file imports and synthetic artifacts
/// (such as end-of-turn git checkpoints).
#[allow(clippy::too_many_arguments)]
pub async fn import_artifact_bytes_as<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, me: &Me, path: &str, rel_path: Option<&str>, file_name: &str,
    bytes: &[u8], turn: Option<Uuid>, policy: ConflictPolicy,
) -> Result<(ImportOutcome, Option<Line>), Error> {
    let path_str = normalize_path_str(path);
    let rel_owned = rel_path.map(normalize_rel_str).filter(|s| !s.is_empty());
    let sha256 = sha256_hex(bytes);

    let buffer = read(lb, thread).await?;
    let active_turns: HashSet<Uuid> = buffer.turns().into_iter().map(|t| t.id).collect();
    let active_artifacts: Vec<Artifact<'_>> = buffer
        .artifacts()
        .into_iter()
        .filter(|a| a.turn.is_none_or(|t| active_turns.contains(&t)))
        .collect();

    // 1. Exact SHA-256 deduplication across the thread: if a live Lockbook file already holds
    //    these exact bytes, reuse its `file_id` with zero duplicate storage.
    for art in active_artifacts.iter().rev() {
        if art.sha256 != Some(sha256.as_str()) {
            continue;
        }
        let Ok(existing_bytes) = lb.read_document(art.file_id).await else {
            continue;
        };
        if sha256_hex(&existing_bytes) != sha256 {
            continue;
        }
        let file_id = art.file_id;
        let vault_path = lb.get_path_by_id(file_id).await.ok();
        let version = current_v3_version(lb, file_id).await.or(art.version);

        let already_bound = active_artifacts.iter().any(|existing| {
            existing.file_id == file_id
                && existing.turn == turn
                && existing.sha256 == Some(sha256.as_str())
                && artifact_matches_path(existing, Path::new(&path_str), rel_owned.as_deref())
        });
        let appended_line = if already_bound {
            None
        } else {
            let line = me.line(Body::Artifact {
                path: path_str,
                rel_path: rel_owned,
                file_id,
                turn,
                sha256: Some(sha256.clone()),
                version,
            });
            append(lb, thread, &line).await?;
            Some(line)
        };
        return Ok((
            ImportOutcome::Reused {
                file_id,
                vault_path,
                sha256,
                version,
                binding_appended: appended_line.is_some(),
            },
            appended_line,
        ));
    }

    // 2. Existing artifact for the same path with a different SHA-256 (in-place edit):
    //    verify CAS against the last recorded SHA-256 for that `file_id`, unless another distinct
    //    path's latest active binding also shares `prev_id` (in which case overwriting in place
    //    would silently corrupt that other artifact, so fall through to Step 3).
    if let Some(prev) =
        find_latest_live_artifact(lb, &active_artifacts, Path::new(&path_str), rel_owned.as_deref())
            .await
        && !is_file_id_shared_with_other_path(
            &active_artifacts,
            prev.file_id,
            Path::new(&path_str),
            rel_owned.as_deref(),
        )
    {
        let prev_id = prev.file_id;
        let (old_hmac, current_bytes) = lb.read_document_with_hmac(prev_id).await?;
        let current_sha = sha256_hex(&current_bytes);

        // If Lockbook already holds the exact target bytes (e.g. human & host converged), reuse.
        if current_sha == sha256 {
            let vault_path = lb.get_path_by_id(prev_id).await.ok();
            let version = current_v3_version(lb, prev_id).await;
            let line = me.line(Body::Artifact {
                path: path_str,
                rel_path: rel_owned,
                file_id: prev_id,
                turn,
                sha256: Some(sha256.clone()),
                version,
            });
            append(lb, thread, &line).await?;
            return Ok((
                ImportOutcome::Reused {
                    file_id: prev_id,
                    vault_path,
                    sha256,
                    version,
                    binding_appended: true,
                },
                Some(line),
            ));
        }

        // Last recorded SHA-256 for `prev_id` across the thread (since another path binding may
        // have updated the same `file_id`).
        let expected_sha = active_artifacts
            .iter()
            .rev()
            .find(|a| a.file_id == prev_id && a.sha256.is_some())
            .and_then(|a| a.sha256)
            .map(str::to_string);

        let unchanged_by_humans = expected_sha.as_deref() == Some(current_sha.as_str());
        if unchanged_by_humans {
            let is_v3 = lb.is_v3(prev_id).await.unwrap_or(false);
            let write_res = if is_v3 && bytes.len() <= V3_DIFF_LIMIT {
                lb.safe_write_diff(prev_id, old_hmac, bytes, None).await
            } else {
                lb.safe_write(prev_id, old_hmac, bytes, None).await
            };
            match write_res {
                Ok(_) => {
                    let vault_path = lb
                        .get_path_by_id(prev_id)
                        .await
                        .unwrap_or_else(|_| prev_id.to_string());
                    let version = current_v3_version(lb, prev_id).await;
                    let line = me.line(Body::Artifact {
                        path: path_str,
                        rel_path: rel_owned,
                        file_id: prev_id,
                        turn,
                        sha256: Some(sha256.clone()),
                        version,
                    });
                    append(lb, thread, &line).await?;
                    return Ok((
                        ImportOutcome::UpdatedInPlace {
                            file_id: prev_id,
                            vault_path,
                            sha256,
                            version,
                        },
                        Some(line),
                    ));
                }
                Err(err) if err.kind == LbErrKind::ReReadRequired => {
                    // Concurrent write raced between read and write — handle as human-edit conflict.
                }
                Err(err) => return Err(err.into()),
            }
        }

        // Human edit detected in Lockbook (or concurrent CAS mismatch).
        let latest_sha = lb
            .read_document(prev_id)
            .await
            .map(|b| sha256_hex(&b))
            .unwrap_or(current_sha);
        match policy {
            ConflictPolicy::ReturnConflict => {
                return Ok((
                    ImportOutcome::HumanEditConflict {
                        file_id: prev_id,
                        path: path_str,
                        expected_sha256: expected_sha.unwrap_or_default(),
                        current_sha256: latest_sha,
                    },
                    None,
                ));
            }
            ConflictPolicy::NewSnapshot => {
                let (new_id, vault_path, version) =
                    create_attachment_file(lb, thread, file_name, bytes).await?;
                let line = me.line(Body::Artifact {
                    path: path_str,
                    rel_path: rel_owned,
                    file_id: new_id,
                    turn,
                    sha256: Some(sha256.clone()),
                    version,
                });
                append(lb, thread, &line).await?;
                return Ok((
                    ImportOutcome::CreatedConflictSnapshot {
                        file_id: new_id,
                        previous_file_id: prev_id,
                        vault_path,
                        sha256,
                        version,
                    },
                    Some(line),
                ));
            }
        }
    }

    // 3. Brand-new artifact for this path.
    let (file_id, vault_path, version) =
        create_attachment_file(lb, thread, file_name, bytes).await?;
    let line = me.line(Body::Artifact {
        path: path_str,
        rel_path: rel_owned,
        file_id,
        turn,
        sha256: Some(sha256.clone()),
        version,
    });
    append(lb, thread, &line).await?;
    Ok((ImportOutcome::Created { file_id, vault_path, sha256, version }, Some(line)))
}

/// Imports a batch of user-selected [`ArtifactCandidate`] entries (for the one-shot
/// "Import artifacts…" action), returning each candidate paired with its individual outcome so a
/// single missing or conflicting file does not abort the rest.
pub async fn import_selected_artifacts<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, candidates: &[ArtifactCandidate], policy: ConflictPolicy,
) -> Vec<(ArtifactCandidate, Result<ImportOutcome, Error>)> {
    let mut results = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let res = import_artifact(
            lb,
            thread,
            &candidate.local_path,
            candidate.rel_path.as_deref(),
            Some(candidate.turn),
            policy,
        )
        .await;
        results.push((candidate.clone(), res));
    }
    results
}

async fn current_v3_version<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, file_id: Uuid,
) -> Option<u64> {
    if !lb.is_v3(file_id).await.unwrap_or(false) {
        return None;
    }
    lb.doc_history(file_id)
        .await
        .ok()
        .and_then(|h| h.entries.last().map(|r| r.entry.seq))
}

async fn resolve_or_create_attachments_folder<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid,
) -> Result<Uuid, Error> {
    if let Ok(Some(native)) = lb.get_attachments_folder(&thread).await {
        return Ok(native.id);
    }
    if let Ok(created) = lb.create_attachments_folder(&thread).await {
        return Ok(created.id);
    }

    let thread_file = lb.get_file_by_id(thread).await?;
    let parent = thread_file.parent;
    let stem = thread_file
        .name
        .strip_suffix(".thread")
        .unwrap_or(&thread_file.name);

    // Try `<thread-stem>-attachments` beside the thread, falling back cleanly to `imports`.
    let preferred = if !stem.is_empty() {
        vec![format!("{stem}-attachments"), "imports".to_string()]
    } else {
        vec!["imports".to_string()]
    };

    let siblings = lb.get_children(&parent).await.unwrap_or_default();
    for folder_name in &preferred {
        if let Some(existing) = siblings
            .iter()
            .find(|f| f.is_folder() && f.name == *folder_name)
        {
            return Ok(existing.id);
        }
        if siblings
            .iter()
            .any(|f| !f.is_folder() && f.name == *folder_name)
        {
            continue;
        }
        if let Ok(created) = lb.create_file(folder_name, &parent, FileType::Folder).await {
            return Ok(created.id);
        }
    }

    Err(Error::Thread("could not create an attachments folder beside the thread".into()))
}

async fn create_attachment_file<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, raw_name: &str, bytes: &[u8],
) -> Result<(Uuid, String, Option<u64>), Error> {
    let folder_id = resolve_or_create_attachments_folder(lb, thread).await?;
    let base_name = sanitize_attachment_name(raw_name);

    // Gather existing names from both `get_children` and `list_attachments` because clients with
    // `list_attachments == false` omit attachment children from `get_children`.
    let mut taken: HashSet<String> = lb
        .get_children(&folder_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.name)
        .collect();
    if let Ok(atts) = lb.list_attachments().await {
        for f in atts.files {
            if f.parent == folder_id {
                taken.insert(f.name);
            }
        }
    }

    let (stem, ext) = split_filename(&base_name);
    let mut created = None;
    for n in 1..=1000u32 {
        let candidate = match (n, ext) {
            (1, Some(e)) => format!("{stem}.{e}"),
            (1, None) => stem.to_string(),
            (n, Some(e)) => format!("{stem}_{n}.{e}"),
            (n, None) => format!("{stem}_{n}"),
        };
        if taken.contains(&candidate) {
            continue;
        }
        match lb
            .create_file(&candidate, &folder_id, FileType::Document)
            .await
        {
            Ok(file) => {
                created = Some(file);
                break;
            }
            Err(err) if matches!(err.kind, LbErrKind::Validation(ValidationFailure::PathConflict(_))) => {
                taken.insert(candidate);
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }
    let file = created.ok_or_else(|| {
        Error::Thread(format!("could not pick a free attachment name for {base_name}"))
    })?;

    if let Err(err) = lb.write_document(file.id, bytes).await {
        let _ = lb.delete(&file.id).await;
        return Err(err.into());
    }
    let vault_path = lb
        .get_path_by_id(file.id)
        .await
        .unwrap_or_else(|_| file.name.clone());
    let version = current_v3_version(lb, file.id).await;
    Ok((file.id, vault_path, version))
}

fn sanitize_attachment_name(raw: &str) -> String {
    let mut name: String = raw
        .trim()
        .chars()
        .map(|c| if c == '/' || c == '\\' || c == '\0' { '_' } else { c })
        .collect();
    while name.starts_with('.') {
        name.remove(0);
    }
    if name.is_empty() {
        name = "artifact.bin".into();
    }
    if name.ends_with(".thread") {
        name.push_str(".txt");
    }
    name
}

fn split_filename(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    }
}

async fn find_latest_live_artifact<'a, S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, artifacts: &'a [Artifact<'a>], local_path: &Path, rel_path: Option<&str>,
) -> Option<&'a Artifact<'a>> {
    for art in artifacts.iter().rev() {
        if artifact_matches_path(art, local_path, rel_path)
            && lb.get_file_by_id(art.file_id).await.is_ok()
        {
            return Some(art);
        }
    }
    None
}

fn find_latest_artifact<'a>(
    artifacts: &'a [Artifact<'a>], local_path: &Path, rel_path: Option<&str>,
) -> Option<&'a Artifact<'a>> {
    artifacts
        .iter()
        .rev()
        .find(|a| artifact_matches_path(a, local_path, rel_path))
}

fn is_file_id_shared_with_other_path(
    artifacts: &[Artifact<'_>], file_id: Uuid, local_path: &Path, rel_path: Option<&str>,
) -> bool {
    let mut latest_by_path: HashMap<String, &Artifact<'_>> = HashMap::new();
    for art in artifacts {
        latest_by_path.insert(normalize_path_str(art.path), art);
    }
    latest_by_path.values().any(|art| {
        art.file_id == file_id && !artifact_matches_path(art, local_path, rel_path)
    })
}

fn artifact_matches_path(art: &Artifact<'_>, local_path: &Path, rel_path: Option<&str>) -> bool {
    let norm_local = path_to_normalized_string(local_path);
    let art_path = normalize_path_str(art.path);
    if art_path == norm_local {
        return true;
    }
    if let (Ok(c_local), Ok(c_art)) =
        (std::fs::canonicalize(local_path), std::fs::canonicalize(&art_path))
        && c_local == c_art
    {
        return true;
    }
    if let Some(rel) = rel_path.map(normalize_rel_str) {
        if normalize_rel_str(&art_path) == rel {
            return true;
        }
        if let Some(art_rel) = art.rel_path.map(normalize_rel_str)
            && art_rel == rel
        {
            return true;
        }
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
struct ExtractedLink {
    target: String,
    is_embed: bool,
}

/// Extracts Markdown `[label](target)` links and `![alt](target)` embeds while skipping fenced
/// code blocks and inline code spans.
fn extract_markdown_links(text: &str) -> Vec<ExtractedLink> {
    let mut out = Vec::new();
    let mut stripped = String::with_capacity(text.len());
    let mut in_fence: Option<(char, usize)> = None;

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some((fence_ch, fence_len)) = in_fence {
            let run = trimmed.chars().take_while(|&c| c == fence_ch).count();
            if run >= fence_len && trimmed[run..].trim().is_empty() {
                in_fence = None;
            }
            continue;
        }
        if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let run = trimmed.chars().take_while(|&c| c == first).count();
            if run >= 3 {
                in_fence = Some((first, run));
                continue;
            }
        }
        stripped.push_str(line);
    }

    let bytes = stripped.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        // Skip inline code spans (`...`, ``...``, etc.).
        if bytes[i] == b'`' {
            let mut ticks = 0;
            while i + ticks < len && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let start = i + ticks;
            let mut j = start;
            let mut closed = None;
            while j < len {
                if bytes[j] == b'`' {
                    let mut run = 0;
                    while j + run < len && bytes[j + run] == b'`' {
                        run += 1;
                    }
                    if run == ticks {
                        closed = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    j += 1;
                }
            }
            i = closed.unwrap_or(start);
            continue;
        }

        // Skip backslash escapes.
        if bytes[i] == b'\\' && i + 1 < len {
            i += 2;
            continue;
        }

        let is_embed = bytes[i] == b'!' && i + 1 < len && bytes[i + 1] == b'[';
        let open_bracket = if is_embed {
            i + 1
        } else if bytes[i] == b'[' {
            i
        } else {
            i += 1;
            continue;
        };

        // Find matching closing `]`, allowing balanced nested brackets.
        let mut depth = 0usize;
        let mut j = open_bracket;
        let mut close_bracket = None;
        while j < len {
            if bytes[j] == b'\\' && j + 1 < len {
                j += 2;
                continue;
            }
            if bytes[j] == b'[' {
                depth += 1;
            } else if bytes[j] == b']' {
                depth -= 1;
                if depth == 0 {
                    close_bracket = Some(j);
                    break;
                }
            }
            j += 1;
        }

        let Some(cb) = close_bracket else {
            i = open_bracket + 1;
            continue;
        };
        if cb + 1 >= len || bytes[cb + 1] != b'(' {
            i = open_bracket + 1;
            continue;
        }

        // Parse destination inside `(...)`.
        let mut k = cb + 2;
        while k < len && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if k >= len {
            break;
        }

        let (target, end_idx) = if bytes[k] == b'<' {
            let start = k + 1;
            let mut end = start;
            while end < len && bytes[end] != b'>' && bytes[end] != b'\n' {
                end += 1;
            }
            if end < len && bytes[end] == b'>' {
                let mut close_paren = end + 1;
                while close_paren < len && bytes[close_paren] != b')' {
                    close_paren += 1;
                }
                if close_paren < len && bytes[close_paren] == b')' {
                    (stripped[start..end].trim().to_string(), close_paren + 1)
                } else {
                    i = cb + 2;
                    continue;
                }
            } else {
                i = cb + 2;
                continue;
            }
        } else {
            let start = k;
            let mut paren_depth = 0usize;
            let mut dest_end = None;
            let mut close_paren = None;
            while k < len {
                match bytes[k] {
                    b'\\' if k + 1 < len => {
                        k += 2;
                        continue;
                    }
                    b'(' => paren_depth += 1,
                    b')' => {
                        if paren_depth == 0 {
                            if dest_end.is_none() {
                                dest_end = Some(k);
                            }
                            close_paren = Some(k);
                            break;
                        }
                        paren_depth -= 1;
                    }
                    b' ' | b'\t' | b'\r' | b'\n' if paren_depth == 0 && dest_end.is_none() => {
                        dest_end = Some(k);
                    }
                    _ => {}
                }
                k += 1;
            }
            match (dest_end, close_paren) {
                (Some(de), Some(cp)) => (stripped[start..de].trim().to_string(), cp + 1),
                _ => {
                    i = cb + 2;
                    continue;
                }
            }
        };

        if !target.is_empty() {
            out.push(ExtractedLink { target, is_embed });
        }
        i = end_idx;
    }

    out
}

/// Resolves a Markdown link target to a local filesystem path if it points to a local file
/// (`file://`, absolute host path, `~/...`, or `cwd`-relative path). Returns `None` for web URLs,
/// `lb://` links, anchors, and non-local references.
fn resolve_local_target(raw_target: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let raw = raw_target.trim();
    if raw.is_empty() || raw.starts_with('#') || raw.starts_with('?') {
        return None;
    }

    // `file://` URL.
    if let Some(after_scheme) = strip_file_scheme(raw) {
        let (without_frag, _) = split_hash(after_scheme);
        if without_frag.is_empty() {
            return None;
        }
        let decoded = urlencoding::decode(without_frag)
            .map(|d| d.into_owned())
            .unwrap_or_else(|_| without_frag.to_string());
        let stripped = strip_colon_line_anchor(&decoded);
        let path_str = strip_windows_file_slash(stripped);
        if path_str.is_empty() || path_str.ends_with('/') || path_str.ends_with('\\') {
            return None;
        }
        return Some(normalize_path(Path::new(path_str)));
    }

    // Reject non-file URL schemes (`http://`, `https://`, `lb://`, `mailto:`, `data:`, etc.).
    if has_non_file_scheme(raw) {
        return None;
    }

    // Strip `#...` fragment and `:line` suffix.
    let (without_frag, _) = split_hash(raw);
    if without_frag.is_empty() {
        return None;
    }
    let decoded = urlencoding::decode(without_frag)
        .map(|d| d.into_owned())
        .unwrap_or_else(|_| without_frag.to_string());
    let stripped = strip_colon_line_anchor(&decoded);
    if stripped.is_empty() || stripped.ends_with('/') || stripped.ends_with('\\') {
        return None;
    }

    // Tilde home path (`~/...`).
    if let Some(rest) = stripped.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)?;
        return Some(normalize_path(&home.join(rest)));
    }

    // Absolute host path (`/Users/...`, `/tmp/...`, `C:/...`).
    if stripped.starts_with('/') || is_windows_drive_path(stripped) {
        return Some(normalize_path(Path::new(stripped)));
    }

    // `cwd`-relative path.
    let cwd = cwd?;
    let joined = normalize_path(&cwd.join(stripped));
    if joined.is_file() {
        return Some(joined);
    }

    // When a relative path does not currently exist on disk, only include paths that clearly look
    // like local repo/filesystem paths (avoiding false positives on bare vault note links such as
    // `[plan](plan.md)` or Lockbook `imports/thread_image_...` links).
    if stripped.starts_with("./")
        || stripped.starts_with("../")
        || (stripped.contains('/') && !stripped.starts_with("imports/"))
    {
        return Some(joined);
    }

    None
}

fn strip_file_scheme(url: &str) -> Option<&str> {
    if !url.get(..7)?.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &url[7..];
    if rest
        .get(..10)
        .is_some_and(|h| h.eq_ignore_ascii_case("localhost/"))
    {
        // Keep the leading `/` so `file://localhost/tmp/a.png` -> `/tmp/a.png`.
        return Some(&rest[9..]);
    }
    if rest.starts_with('/') || is_windows_drive_path(rest) {
        Some(rest)
    } else {
        None
    }
}

fn has_non_file_scheme(url: &str) -> bool {
    if is_windows_drive_path(url) {
        return false;
    }
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    if scheme.is_empty() || scheme.contains('/') || scheme.contains('\\') || scheme.contains('.') {
        return false;
    }
    let mut chars = scheme.chars();
    let first_alpha = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_valid = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    first_alpha && rest_valid
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

fn strip_windows_file_slash(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes[3] == b'/' || bytes[3] == b'\\')
    {
        &s[1..]
    } else {
        s
    }
}

fn split_hash(s: &str) -> (&str, Option<&str>) {
    match s.split_once('#') {
        Some((before, after)) => (before, Some(after)),
        None => (s, None),
    }
}

/// Strips trailing `:10`, `:10-20`, or `:10:5` line anchors without touching Windows drive letters.
fn strip_colon_line_anchor(path: &str) -> &str {
    fn try_strip_digits(s: &str) -> Option<&str> {
        let (head, tail) = s.rsplit_once(':')?;
        if head.len() <= 1 || tail.is_empty() {
            return None;
        }
        let valid_tail = if let Some((a, b)) = tail.split_once('-') {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        } else {
            tail.bytes().all(|c| c.is_ascii_digit())
        };
        valid_tail.then_some(head)
    }

    if let Some(once) = try_strip_digits(path) {
        // Handle `:line:col` by stripping a second numeric segment if present (not range).
        if let Some(twice) = try_strip_digits(once) {
            return twice;
        }
        return once;
    }
    path
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut comps: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match comps.last() {
                Some(Component::Normal(_)) => {
                    comps.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {
                    // Drop `..` above root (e.g. `/../a` -> `/a`).
                }
                Some(Component::ParentDir) | None => {
                    // Preserve leading `..` on relative paths (e.g. `../../a`).
                    comps.push(Component::ParentDir);
                }
                Some(Component::CurDir) => unreachable!(),
            },
            other => comps.push(other),
        }
    }
    comps.into_iter().collect()
}

fn path_to_normalized_string(path: &Path) -> String {
    normalize_path_str(&path.to_string_lossy())
}

fn normalize_path_str(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let norm = normalize_path(Path::new(&replaced));
    let mut s = norm.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

fn normalize_rel_str(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    replaced
        .trim_start_matches("./")
        .trim_matches('/')
        .to_string()
}

fn compute_rel_path(
    local_path: &Path, repo_root: Option<&Path>, canon_repo_root: Option<&Path>,
    cwd: Option<&Path>, canon_cwd: Option<&Path>,
) -> Option<String> {
    let strip_from = |path: &Path, base: &Path| -> Option<String> {
        let rel = path.strip_prefix(base).ok()?;
        let s = rel.to_string_lossy().replace('\\', "/");
        (!s.is_empty()).then_some(s)
    };

    if let Some(root) = repo_root
        && let Some(rel) = strip_from(local_path, root)
    {
        return Some(rel);
    }
    let canon_local = std::fs::canonicalize(local_path).ok();
    if let (Some(c_local), Some(c_root)) = (canon_local.as_deref(), canon_repo_root)
        && let Some(rel) = strip_from(c_local, c_root)
    {
        return Some(rel);
    }
    if let Some(dir) = cwd
        && let Some(rel) = strip_from(local_path, dir)
    {
        return Some(rel);
    }
    if let (Some(c_local), Some(c_cwd)) = (canon_local.as_deref(), canon_cwd)
        && let Some(rel) = strip_from(c_local, c_cwd)
    {
        return Some(rel);
    }
    None
}

fn discover_git_root(dir: &Path) -> Option<PathBuf> {
    let probe = if dir.is_dir() { dir } else { dir.parent()? };
    let output = Command::new("git")
        .current_dir(probe)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!root.is_empty()).then(|| normalize_path(Path::new(&root)))
}

fn check_git_tracked(
    local_path: &Path, repo_root: Option<&Path>, canon_repo_root: Option<&Path>,
    git_root_cache: &mut HashMap<PathBuf, Option<PathBuf>>,
) -> bool {
    let canon_local = match std::fs::canonicalize(local_path) {
        Ok(c) => c,
        Err(_) => return false,
    };

    // Prefer the known repo root if `local_path` sits inside it; otherwise discover from the
    // file's own parent directory (handling links into a different git checkout).
    let effective_root = if let Some(c_root) = canon_repo_root
        && canon_local.starts_with(c_root)
    {
        Some(c_root.to_path_buf())
    } else if let Some(root) = repo_root
        && local_path.starts_with(root)
    {
        std::fs::canonicalize(root).ok()
    } else {
        let parent = canon_local.parent().map(Path::to_path_buf);
        parent.and_then(|p| {
            git_root_cache
                .entry(p.clone())
                .or_insert_with(|| discover_git_root(&p).and_then(|r| std::fs::canonicalize(r).ok()))
                .clone()
        })
    };

    let Some(root) = effective_root else {
        return false;
    };
    let Ok(rel) = canon_local.strip_prefix(&root) else {
        return false;
    };

    Command::new("git")
        .current_dir(&root)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(rel)
        .output()
        .is_ok_and(|out| out.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_extractor_skips_code_and_parses_links_and_embeds() {
        let text = concat!(
            "Check [source](src/lib.rs#L10-L20) and ![plot](file:///tmp/chart.png \"Chart\").\n",
            "Inline `[ignored](foo.rs)` and `![ignored](bar.png)`.\n",
            "```md\n",
            "![fenced](baz.png)\n",
            "```\n",
            "Also [spaced](</tmp/my report.pdf>) and [parens](/tmp/img(1).png).\n",
        );
        let links = extract_markdown_links(text);
        assert_eq!(
            links,
            vec![
                ExtractedLink { target: "src/lib.rs#L10-L20".into(), is_embed: false },
                ExtractedLink { target: "file:///tmp/chart.png".into(), is_embed: true },
                ExtractedLink { target: "/tmp/my report.pdf".into(), is_embed: false },
                ExtractedLink { target: "/tmp/img(1).png".into(), is_embed: false },
            ]
        );
    }

    #[test]
    fn resolve_local_target_strips_line_anchors_and_skips_web_and_lb() {
        let cwd = Path::new("/repo");
        assert_eq!(
            resolve_local_target("file:///tmp/a%20b.png#L5", Some(cwd)),
            Some(PathBuf::from("/tmp/a b.png"))
        );
        assert_eq!(
            resolve_local_target("/tmp/foo.rs:42-50", Some(cwd)),
            Some(PathBuf::from("/tmp/foo.rs"))
        );
        assert_eq!(
            resolve_local_target("/tmp/foo.rs:42:7", Some(cwd)),
            Some(PathBuf::from("/tmp/foo.rs"))
        );
        assert_eq!(
            resolve_local_target("src/main.rs#L10", Some(cwd)),
            Some(PathBuf::from("/repo/src/main.rs"))
        );
        assert_eq!(resolve_local_target("https://example.com/a.png", Some(cwd)), None);
        assert_eq!(resolve_local_target("lb://1234", Some(cwd)), None);
        assert_eq!(resolve_local_target("#heading", Some(cwd)), None);
    }

    #[test]
    fn strip_file_scheme_handles_multibyte_utf8_and_rejects_remote_authorities() {
        // Multi-byte UTF-8 filenames straddling byte offset 7 must never panic.
        assert_eq!(strip_file_scheme("日本語.md"), None);
        assert_eq!(strip_file_scheme("📊📈.png"), None);
        assert_eq!(strip_file_scheme("ab日本語"), None);

        // Non-local authorities must be rejected.
        assert_eq!(strip_file_scheme("file://evil.com/share/a.png"), None);
        assert_eq!(strip_file_scheme("file://-flag/a.png"), None);

        // Local file URLs (case-insensitive scheme and localhost) are accepted.
        assert_eq!(strip_file_scheme("FILE:///tmp/日本語.md"), Some("/tmp/日本語.md"));
        assert_eq!(strip_file_scheme("file://LOCALHOST/tmp/📊📈.png"), Some("/tmp/📊📈.png"));
        assert_eq!(strip_file_scheme("file:///C:/Users/a.png"), Some("/C:/Users/a.png"));
        assert_eq!(strip_file_scheme("file://C:/Users/a.png"), Some("C:/Users/a.png"));

        let links = extract_markdown_links("See [doc](日本語.md) and ![plot](📊📈.png)");
        assert_eq!(links.len(), 2);
        let cwd = Path::new("/repo");
        // Calling resolve_local_target on multi-byte links must not panic.
        let _ = resolve_local_target(&links[0].target, Some(cwd));
        let _ = resolve_local_target(&links[1].target, Some(cwd));
        assert_eq!(
            resolve_local_target("./日本語.md", Some(cwd)),
            Some(PathBuf::from("/repo/日本語.md"))
        );
        assert_eq!(
            resolve_local_target("./📊📈.png", Some(cwd)),
            Some(PathBuf::from("/repo/📊📈.png"))
        );
    }

    #[test]
    fn normalize_path_preserves_relative_parents_and_clamps_at_root() {
        assert_eq!(normalize_path(Path::new("/../a/b/../c")), PathBuf::from("/a/c"));
        assert_eq!(normalize_path(Path::new("/../../x")), PathBuf::from("/x"));
        assert_eq!(normalize_path(Path::new("../../a/b/../c")), PathBuf::from("../../a/c"));
        assert_eq!(normalize_path(Path::new("a/../../b")), PathBuf::from("../b"));
        assert_eq!(normalize_path(Path::new("/a/./b")), PathBuf::from("/a/b"));
        assert_eq!(normalize_path(Path::new("/")), PathBuf::from("/"));
    }
}
