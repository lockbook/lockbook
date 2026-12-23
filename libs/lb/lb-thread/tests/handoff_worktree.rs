//! Integration tests for cross-machine git checkpoint / worktree materialization and
//! in-place mid-thread harness & host handoff.

use lb_rs::model::thread::{Body, Buffer, Detail, Item, Outcome};
use lb_thread::{
    GitCheckpoint, HANDOFF_BUNDLE_ARTIFACT_NAME, HandoffBundle, HandoffError, HandoffKind, Harness,
    MAX_HANDOFF_BUNDLE_BYTES, MAX_HANDOFF_SEED_BYTES, MAX_UNTRACKED_FILE_BYTES, Me, Options,
    WorktreeError, WorktreeOptions, build_handoff_seed, capture_git_checkpoint,
    capture_local_checkpoint, clear_boundary_lines, create_managed_worktree,
    delta_since_target_last_seen, escape_leading_slash_commands, handoff_in_place,
    latest_clear_boundary, latest_session, list_local_checkpoints, list_managed_worktrees,
    materialize_handoff_bundle, materialize_worktree, materialize_worktree_with_options,
    pack_handoff_bundle, plan_handoff, prune_managed_worktree, prune_unused_managed_worktrees,
    read, revert_worktree_to_checkpoint, send, send_with_handoff,
};
use std::collections::BTreeMap;
use std::future::pending;
use std::path::{Path, PathBuf};
use std::process::Command;
use test_utils::{Lb, test_core_with_account};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lb-thread-{prefix}-{}", Uuid::new_v4()));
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
        .expect("git binary must be installed");
    assert!(
        out.status.success(),
        "git {:?} in {} failed:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Sets up a bare `origin` repo and two clones (`clone1` and `clone2`) with an initial commit.
fn setup_origin_and_clones(root: &Path) -> (PathBuf, PathBuf, PathBuf, String) {
    let origin = root.join("origin.git");
    let clone1 = root.join("clone1");
    let clone2 = root.join("clone2");
    std::fs::create_dir_all(&origin).unwrap();

    git(&origin, &["init", "--bare", "--initial-branch=main"]);
    git(root, &["clone", origin.to_str().unwrap(), clone1.to_str().unwrap()]);
    git(&clone1, &["config", "user.name", "Test User"]);
    git(&clone1, &["config", "user.email", "test@example.com"]);

    std::fs::write(clone1.join("README.md"), "# Demo Repo\nline 1\nline 2\n").unwrap();
    std::fs::write(clone1.join(".gitignore"), "*.ignored\nbuild/\n").unwrap();
    std::fs::create_dir_all(clone1.join("src")).unwrap();
    std::fs::write(
        clone1.join("src/lib.rs"),
        "pub fn greet() -> &'static str {\n    \"hello\"\n}\n",
    )
    .unwrap();

    git(&clone1, &["add", "."]);
    git(&clone1, &["commit", "-m", "initial commit"]);
    git(&clone1, &["push", "-u", "origin", "main"]);
    let initial_sha = git(&clone1, &["rev-parse", "HEAD"]);

    git(root, &["clone", origin.to_str().unwrap(), clone2.to_str().unwrap()]);
    git(&clone2, &["config", "user.name", "Test User"]);
    git(&clone2, &["config", "user.email", "test@example.com"]);

    (origin, clone1, clone2, initial_sha)
}

/// Snapshot all non-`.git` files under `dir` (excluding ignored files if listed) into a sorted map.
fn tree_snapshot(dir: &Path, skip_names: &[&str]) -> BTreeMap<String, Vec<u8>> {
    fn walk(
        base: &Path, cur: &Path, skip_names: &[&str], out: &mut BTreeMap<String, Vec<u8>>,
    ) {
        for entry in std::fs::read_dir(cur).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" || skip_names.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                walk(base, &path, skip_names, out);
            } else {
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(dir, dir, skip_names, &mut map);
    map
}

fn has_python3() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn multi_harness_opts(dir: PathBuf, harness: Harness, device: &str) -> Options {
    let mut opts = Options::new(dir);
    opts.harness = harness;
    opts.claude = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.codex = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_codex.py"));
    opts.antigravity = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agy.py"));
    opts.device = device.into();
    opts.sessions = std::env::temp_dir().join("fake-claude-sessions/projects");
    opts
}

async fn new_thread(lb: &Lb) -> Uuid {
    lb.create_at_path("handoff.thread").await.unwrap().id
}

fn answers(buffer: &Buffer) -> Vec<&str> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { item: Item::Said { text, .. }, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn non_git_directory_returns_none() {
    let tmp = TempDir::new("non-git");
    assert_eq!(capture_git_checkpoint(tmp.path()).unwrap(), None);
}

#[test]
fn clean_commit_worktree_creation_on_second_clone() {
    let tmp = TempDir::new("clean-wt");
    let (_origin, clone1, clone2, _initial_sha) = setup_origin_and_clones(tmp.path());

    // Push a new commit from clone1 that clone2 has NOT fetched yet.
    std::fs::write(clone1.join("CHANGELOG.md"), "v1.0\n").unwrap();
    git(&clone1, &["add", "CHANGELOG.md"]);
    git(&clone1, &["commit", "-m", "add changelog"]);
    git(&clone1, &["push", "origin", "main"]);
    let pushed_sha = git(&clone1, &["rev-parse", "HEAD"]);

    let checkpoint = capture_git_checkpoint(&clone1)
        .unwrap()
        .expect("clone1 is a git repo");
    assert_eq!(checkpoint.head_commit, pushed_sha);
    assert_eq!(checkpoint.base_commit, pushed_sha);
    assert_eq!(checkpoint.branch, "main");
    assert!(checkpoint.remote_url.is_some());
    assert!(checkpoint.is_clean());

    // Materialize on clone2: automatically fetches `pushed_sha` from origin and creates worktree.
    let wt_dir = tmp.path().join("wt-clean");
    let report = materialize_worktree(&clone2, &wt_dir, &checkpoint).unwrap();
    assert_eq!(report.worktree_path, wt_dir);
    assert_eq!(report.base_commit, pushed_sha);
    assert!(report.applied_cleanly);
    assert!(report.conflicted_files.is_empty());
    assert!(report.skipped_files.is_empty());
    assert!(report.agent_handoff_note.is_empty());
    assert_eq!(report.handoff_note(), None);

    assert_eq!(git(&wt_dir, &["rev-parse", "HEAD"]), pushed_sha);
    assert_eq!(std::fs::read_to_string(wt_dir.join("CHANGELOG.md")).unwrap(), "v1.0\n");

    // Materialize a second worktree offline with a named branch (commit is now cached locally).
    git(&clone2, &["remote", "remove", "origin"]);
    let wt_branch_dir = tmp.path().join("wt-branch");
    let report2 = materialize_worktree_with_options(
        &clone2,
        &wt_branch_dir,
        &checkpoint,
        &WorktreeOptions { branch: Some("handoff/offline".into()), base_override: None },
    )
    .unwrap();
    assert!(report2.applied_cleanly);
    assert_eq!(git(&wt_branch_dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "handoff/offline");
}

#[test]
fn unpushed_commits_dirty_mods_and_untracked_files_reproduce_byte_for_byte() {
    let tmp = TempDir::new("dirty-wt");
    let (_origin, clone1, clone2, initial_sha) = setup_origin_and_clones(tmp.path());

    // Create a local branch with an unpushed commit (including a binary file and a new text file).
    git(&clone1, &["checkout", "-b", "feat/session-move"]);
    std::fs::write(
        clone1.join("src/lib.rs"),
        "pub fn greet() -> &'static str {\n    \"hello from unpushed commit\"\n}\n",
    )
    .unwrap();
    let binary_bytes: Vec<u8> = (0u8..=255).cycle().take(1024).collect();
    std::fs::write(clone1.join("assets.bin"), &binary_bytes).unwrap();
    git(&clone1, &["add", "src/lib.rs", "assets.bin"]);
    git(&clone1, &["commit", "-m", "unpushed feature commit"]);
    let unpushed_head = git(&clone1, &["rev-parse", "HEAD"]);
    assert_ne!(unpushed_head, initial_sha);

    // Add dirty unstaged modifications on top of the unpushed commit.
    std::fs::write(
        clone1.join("src/lib.rs"),
        "pub fn greet() -> &'static str {\n    \"hello from unpushed + dirty edit\"\n}\n\npub fn extra() -> i32 { 42 }\n",
    )
    .unwrap();
    std::fs::write(clone1.join("README.md"), "# Demo Repo\nmodified line 1\nline 2\n").unwrap();

    // Add a staged new file.
    std::fs::write(clone1.join("src/staged.rs"), "pub const STAGED: bool = true;\n").unwrap();
    git(&clone1, &["add", "src/staged.rs"]);

    // Add a non-gitignored untracked nested file (and an ignored file that must NOT be copied).
    std::fs::create_dir_all(clone1.join("notes/sub")).unwrap();
    std::fs::write(clone1.join("notes/sub/todo.txt"), "untracked todo\nwith unicode: 🚀\n")
        .unwrap();
    std::fs::write(clone1.join("secret.ignored"), "ignored content\n").unwrap();

    // Add an oversized (> 2 MiB) untracked file that must be skipped and listed in `skipped_files`.
    let huge = vec![b'A'; (MAX_UNTRACKED_FILE_BYTES as usize) + 128];
    std::fs::write(clone1.join("huge.dat"), &huge).unwrap();

    // Capture checkpoint and round-trip through gzip-compressed JSON attachment bytes.
    let checkpoint = capture_git_checkpoint(&clone1)
        .unwrap()
        .expect("git checkpoint captured");
    assert_eq!(checkpoint.head_commit, unpushed_head);
    assert_eq!(checkpoint.base_commit, initial_sha, "nearest commit on origin is initial_sha");
    assert_eq!(checkpoint.branch, "feat/session-move");
    assert_eq!(checkpoint.skipped_files, vec!["huge.dat".to_string()]);
    assert_eq!(checkpoint.untracked_files.len(), 1);
    assert_eq!(checkpoint.untracked_files[0].path, "notes/sub/todo.txt");

    let wire = checkpoint.to_gzip_bytes().unwrap();
    let decoded = GitCheckpoint::from_gzip_bytes(&wire).unwrap();
    assert_eq!(decoded, checkpoint);

    // Materialize onto clone2 (which only has `initial_sha`!).
    let wt_dir = tmp.path().join("wt-reproduced");
    let report = materialize_worktree(&clone2, &wt_dir, &decoded).unwrap();
    assert_eq!(report.base_commit, initial_sha);
    assert!(report.applied_cleanly, "patch should apply cleanly: {report:?}");
    assert!(report.conflicted_files.is_empty());
    assert_eq!(report.skipped_files, vec!["huge.dat".to_string()]);
    assert!(
        report.agent_handoff_note.contains("huge.dat"),
        "handoff note should inform agent about skipped file: {}",
        report.agent_handoff_note
    );

    // Exact byte-for-byte comparison of the entire working tree (excluding ignored & oversized files).
    let expected = tree_snapshot(&clone1, &["secret.ignored", "huge.dat"]);
    let actual = tree_snapshot(&wt_dir, &[]);
    assert_eq!(actual, expected, "materialized worktree must match clone1 byte-for-byte");
    assert!(!wt_dir.join("secret.ignored").exists());
    assert!(!wt_dir.join("huge.dat").exists());
}

#[test]
fn intentional_conflict_on_moved_base_reports_conflicted_files_and_handoff_note() {
    let tmp = TempDir::new("conflict-wt");
    let (_origin, clone1, clone2, initial_sha) = setup_origin_and_clones(tmp.path());

    // Clone 1 edits src/lib.rs and README.md on top of initial_sha.
    std::fs::write(
        clone1.join("src/lib.rs"),
        "pub fn greet() -> &'static str {\n    \"hello from machine A\"\n}\n",
    )
    .unwrap();
    std::fs::write(clone1.join("README.md"), "# Demo Repo\nline 1\nline 2\nadded on A\n").unwrap();

    let checkpoint = capture_git_checkpoint(&clone1)
        .unwrap()
        .expect("checkpoint captured");
    assert_eq!(checkpoint.base_commit, initial_sha);

    // Clone 2 moves `main` forward with a conflicting edit to the same line of `src/lib.rs`.
    std::fs::write(
        clone2.join("src/lib.rs"),
        "pub fn greet() -> &'static str {\n    \"hello from machine B (moved base)\"\n}\n",
    )
    .unwrap();
    git(&clone2, &["add", "src/lib.rs"]);
    git(&clone2, &["commit", "-m", "conflicting commit on moved base"]);
    let moved_base = git(&clone2, &["rev-parse", "HEAD"]);

    // Apply clone1's checkpoint onto clone2's moved base commit.
    let wt_dir = tmp.path().join("wt-conflict");
    let report = materialize_worktree_with_options(
        &clone2,
        &wt_dir,
        &checkpoint,
        &WorktreeOptions { branch: None, base_override: Some(moved_base.clone()) },
    )
    .unwrap();

    assert_eq!(report.base_commit, moved_base);
    assert!(!report.applied_cleanly, "conflicting patch must not claim clean apply");
    assert!(
        report.conflicted_files.iter().any(|f| f == "src/lib.rs"),
        "expected src/lib.rs in conflicted_files, got {:?}",
        report.conflicted_files
    );
    assert!(
        !report.agent_handoff_note.is_empty(),
        "agent_handoff_note must be non-empty on conflict"
    );
    assert!(
        report.agent_handoff_note.contains("src/lib.rs"),
        "agent_handoff_note should name conflicted file: {}",
        report.agent_handoff_note
    );

    // Verify conflict markers were written by git apply --3way in src/lib.rs, while non-conflicting
    // README.md applied cleanly!
    let lib_contents = std::fs::read_to_string(wt_dir.join("src/lib.rs")).unwrap();
    assert!(
        lib_contents.contains("<<<<<<<") && lib_contents.contains(">>>>>>>"),
        "expected 3-way conflict markers in src/lib.rs:\n{lib_contents}"
    );
    let readme_contents = std::fs::read_to_string(wt_dir.join("README.md")).unwrap();
    assert!(readme_contents.contains("added on A"));

    // Verify feeding report.handoff_note() into build_handoff_seed propagates the note cleanly.
    let seed = build_handoff_seed(&Buffer::default(), report.handoff_note());
    assert!(seed.contains("<handoff-notes>"));
    assert!(seed.contains("src/lib.rs"));
}

#[tokio::test]
async fn in_place_harness_switch_preserves_thread_and_cwd_and_guards_active_turns() {
    if !has_python3() {
        eprintln!("skipped: fake harnesses require python3");
        return;
    }

    let tmp = TempDir::new("in-place-handoff");
    let repo_dir = tmp.path().join("workspace");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let lb = test_core_with_account().await;
    let id = new_thread(&lb).await;
    let user = lb.get_account().unwrap().username.clone();

    // Turn 1: Start thread with Claude Code in `repo_dir`.
    let claude_opts = multi_harness_opts(repo_dir.clone(), Harness::ClaudeCode, "mac");
    assert_eq!(
        send(&lb, id, "start with claude", &claude_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    let after_t1 = read(&lb, id).await.unwrap();
    let s1 = latest_session(&after_t1).unwrap();
    assert_eq!((s1.by, s1.device, s1.harness), (user.as_str(), "mac", "claude_code"));
    let preserved_cwd = s1.cwd.to_string();

    // Race guard: if an active (open) turn exists on another host, handoff MUST be refused!
    let mut simulated_active = after_t1.clone();
    let open_turn = Uuid::new_v4();
    simulated_active.push(
        Me { by: "other-user".into(), device: "other-box".into() }.line(Body::Start {
            turn: open_turn,
            prompt: "concurrent turn".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }),
    );
    let err = plan_handoff(
        &simulated_active,
        &user,
        "mac",
        Harness::Codex,
        None,
        None,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        HandoffError::ActiveTurn { turn, ref by, ref device }
            if turn == open_turn && by == "other-user" && device == "other-box"
    ));

    // In-place handoff #1 (same machine): Claude Code -> Codex inside the SAME `.thread`,
    // passing `to_cwd = None` to preserve the exact working directory!
    let plan_codex = handoff_in_place(&lb, id, Harness::Codex, None, "mac", None)
        .await
        .unwrap();
    assert_eq!(plan_codex.kind, HandoffKind::SameMachine);
    assert_eq!(plan_codex.to_cwd, PathBuf::from(&preserved_cwd));
    assert!(plan_codex.seed.contains("<thread-history>"));
    assert!(plan_codex.seed.contains("start with claude"));
    assert!(plan_codex.seed.contains("<handoff-context>"));

    // Plain `send()` picks up the in-place switched Codex session automatically, injects the
    // handoff seed on the first Codex turn, and writes the real Codex native session ID!
    let codex_opts = multi_harness_opts(tmp.path().join("unused"), Harness::Codex, "mac");
    assert_eq!(
        send(&lb, id, "continue with codex", &codex_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    // Second turn on Codex resumes its native session WITHOUT re-sending the handoff seed.
    assert_eq!(
        send(&lb, id, "second codex turn", &codex_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );

    let after_codex = read(&lb, id).await.unwrap();
    let s2 = latest_session(&after_codex).unwrap();
    assert_eq!((s2.by, s2.device, s2.harness), (user.as_str(), "mac", "codex"));
    assert!(!s2.native.is_empty(), "codex wrote its real native session id");
    assert!(
        s2.cwd.ends_with("workspace"),
        "same-machine switch preserved exact cwd: {}",
        s2.cwd
    );
    assert_eq!(
        answers(&after_codex),
        [
            "heard 0 earlier: start with claude",
            "heard 0 earlier with a record: continue with codex",
            "heard 1 earlier: second codex turn",
        ]
    );
    // User prompt recorded in thread stays clean (no seed leaked into Body::Start).
    assert_eq!(after_codex.turns()[1].prompt, "continue with codex");

    // In-place handoff #2 (cross-device): claim the SAME `.thread` on device "laptop" with a
    // prepared worktree directory and a handoff conflict note, switching to Antigravity!
    let worktree_dir = tmp.path().join("laptop-worktree");
    std::fs::create_dir_all(&worktree_dir).unwrap();
    let plan_agy = plan_handoff(
        &after_codex,
        &user,
        "laptop",
        Harness::Antigravity,
        Some(worktree_dir.clone()),
        Some("Resolved conflict in src/lib.rs before continuing."),
    )
    .unwrap();
    assert_eq!(plan_agy.kind, HandoffKind::CrossDevice);
    assert!(plan_agy.seed.contains("Resolved conflict in src/lib.rs before continuing."));

    let agy_opts = multi_harness_opts(worktree_dir.clone(), Harness::Antigravity, "laptop");
    assert_eq!(
        send_with_handoff(&lb, id, "finish on laptop", &agy_opts, plan_agy, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );

    let final_buf = read(&lb, id).await.unwrap();
    let s3 = latest_session(&final_buf).unwrap();
    assert_eq!((s3.by, s3.device, s3.harness), (user.as_str(), "laptop", "antigravity"));
    assert!(!s3.native.is_empty());
    assert!(s3.cwd.ends_with("laptop-worktree"), "cross-device cwd: {}", s3.cwd);
    assert_eq!(
        answers(&final_buf),
        [
            "heard 0 earlier: start with claude",
            "heard 0 earlier with a record: continue with codex",
            "heard 1 earlier: second codex turn",
            "heard 0 earlier with a record: finish on laptop",
        ]
    );
    // All 4 turns remain in the single `.thread` with no fork line!
    assert_eq!(final_buf.turns().len(), 4);
    assert_eq!(final_buf.fork(), None);
}

#[tokio::test]
async fn handoff_in_place_and_send_with_handoff_refuse_concurrent_active_turn() {
    let tmp = TempDir::new("race-guard");
    let wt_dir = tmp.path().join("wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let lb = test_core_with_account().await;
    let id = new_thread(&lb).await;
    let user = lb.get_account().unwrap().username.clone();

    // Persist an open (in-progress) turn from another host directly in the thread document.
    let open_turn = Uuid::new_v4();
    let remote = Me { by: "alice".into(), device: "remote-mac".into() };
    let mut initial = Buffer::default();
    initial.push(remote.line(Body::Session {
        harness: "claude_code".into(),
        native: "sess-1".into(),
        cwd: "/remote/repo".into(),
    }));
    initial.push(remote.line(Body::Start {
        turn: open_turn,
        prompt: "running remotely".into(),
        checkout: None,
        model: None,
        effort: None,
        permission: None,
        from: None,
    }));
    lb.write_document(id, &initial.serialize()).await.unwrap();

    // `handoff_in_place` must refuse with typed `HandoffError::ActiveTurn` and leave thread untouched.
    let err = handoff_in_place(&lb, id, Harness::Codex, Some(wt_dir.clone()), "laptop", None)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        HandoffError::ActiveTurn { turn, ref by, ref device }
            if turn == open_turn && by == "alice" && device == "remote-mac"
    ));
    assert_eq!(read(&lb, id).await.unwrap(), initial);

    // Also test a race where `plan_handoff` ran before the remote turn started, then
    // `send_with_handoff` re-checks under the lease and refuses.
    let mut closed = initial.clone();
    closed.push(remote.line(Body::End { turn: open_turn, outcome: Outcome::Done, detail: None }));
    let plan = plan_handoff(&closed, &user, "laptop", Harness::Codex, Some(wt_dir.clone()), None)
        .unwrap();
    let opts = multi_harness_opts(wt_dir, Harness::Codex, "laptop");
    let err = send_with_handoff(&lb, id, "take over", &opts, plan, |_| {}, pending())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("still running") && err.to_string().contains("remote-mac"),
        "expected active turn refusal, got: {err}"
    );
    assert_eq!(read(&lb, id).await.unwrap(), initial);
}

#[test]
fn local_only_repo_without_origin_falls_back_to_head_and_materializes_offline() {
    let tmp = TempDir::new("local-only");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--initial-branch=main"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("app.txt"), "v1\n").unwrap();
    git(&repo, &["add", "app.txt"]);
    git(&repo, &["commit", "-m", "init"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);

    std::fs::write(repo.join("app.txt"), "v2 dirty\n").unwrap();
    std::fs::write(repo.join("extra.txt"), "new untracked\n").unwrap();

    let cp = capture_git_checkpoint(&repo).unwrap().unwrap();
    assert_eq!(cp.remote_url, None);
    assert_eq!(cp.head_commit, head);
    assert_eq!(cp.base_commit, head);

    let wt = tmp.path().join("wt-offline");
    let report = materialize_worktree(&repo, &wt, &cp).unwrap();
    assert!(report.applied_cleanly);
    assert_eq!(std::fs::read_to_string(wt.join("app.txt")).unwrap(), "v2 dirty\n");
    assert_eq!(std::fs::read_to_string(wt.join("extra.txt")).unwrap(), "new untracked\n");
}

// ============================================================================
// T3 Code `git bundle` worktree handoff, safety, managed worktrees, delta
// seeds, Antigravity escaping, 64 KiB budget, and local hidden checkpoints
// ============================================================================

#[test]
fn t3_bundle_pack_and_materialize_preserves_unpushed_staged_unstaged_untracked_and_binaries() {
    let tmp = TempDir::new("t3-bundle-full");
    let (_origin, clone1, clone2, initial_sha) = setup_origin_and_clones(tmp.path());

    // Create a local feature branch with TWO unpushed commits (including a rename, executable mode,
    // and binary file).
    git(&clone1, &["checkout", "-b", "feat/t3-bundle"]);
    std::fs::write(clone1.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
    let bin_committed: Vec<u8> = (0u8..=255).cycle().take(2048).collect();
    std::fs::write(clone1.join("committed.bin"), &bin_committed).unwrap();
    std::fs::write(clone1.join("run.sh"), "#!/bin/sh\necho ok\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(clone1.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    git(&clone1, &["add", "."]);
    git(&clone1, &["commit", "-m", "first unpushed commit"]);

    git(&clone1, &["mv", "README.md", "DOCS.md"]);
    git(&clone1, &["commit", "-m", "second unpushed rename commit"]);
    let tip_sha = git(&clone1, &["rev-parse", "HEAD"]);
    assert_ne!(tip_sha, initial_sha);

    // Create exact staged vs unstaged split (`MM` on src/lib.rs, staged new file, unstaged mod,
    // and untracked text + binary + ignored file).
    std::fs::write(clone1.join("src/lib.rs"), "pub fn v() -> u32 { 2 /* staged */ }\n").unwrap();
    std::fs::write(clone1.join("src/staged_only.rs"), "pub const S: u8 = 7;\n").unwrap();
    git(&clone1, &["add", "src/lib.rs", "src/staged_only.rs"]);

    // Further unstaged edit on src/lib.rs (`MM` state!).
    std::fs::write(clone1.join("src/lib.rs"), "pub fn v() -> u32 { 3 /* unstaged */ }\n").unwrap();
    std::fs::write(clone1.join("DOCS.md"), "# Renamed and edited unstaged\n").unwrap();

    // Untracked nested text + untracked binary + gitignored file.
    std::fs::create_dir_all(clone1.join("notes/deep")).unwrap();
    std::fs::write(clone1.join("notes/deep/todo.md"), "remember unicode: 🦀\n").unwrap();
    let bin_untracked: Vec<u8> = (0u8..=255).rev().cycle().take(512).collect();
    std::fs::write(clone1.join("untracked.bin"), &bin_untracked).unwrap();
    std::fs::write(clone1.join("local.ignored"), "must not transfer\n").unwrap();

    // Snapshot sender's real index bytes & git status before packing to verify zero mutation.
    let index_before = std::fs::read(clone1.join(".git/index")).unwrap();
    let status_before = git(&clone1, &["status", "--porcelain"]);

    let bundle = pack_handoff_bundle(&clone1)
        .unwrap()
        .expect("bundle packed");
    assert_eq!(bundle.manifest.branch.as_deref(), Some("feat/t3-bundle"));
    assert_eq!(bundle.manifest.tip, tip_sha);
    assert!(bundle.manifest.staged.is_some());
    assert!(bundle.manifest.dirty);
    assert_eq!(bundle.manifest.unpushed_commits, 2);

    // Sender's real index and status MUST be completely untouched, and temp pack refs cleaned up.
    assert_eq!(std::fs::read(clone1.join(".git/index")).unwrap(), index_before);
    assert_eq!(git(&clone1, &["status", "--porcelain"]), status_before);
    assert!(
        git(&clone1, &["for-each-ref", "refs/lb-handoff-pack"]).is_empty(),
        "temp pack refs must be cleaned up"
    );

    // Round-trip through `handoff_bundle.json` bytes.
    let json_bytes = bundle.to_json_bytes().unwrap();
    let decoded = HandoffBundle::from_json_bytes(&json_bytes).unwrap();
    assert_eq!(decoded, bundle);

    // Materialize onto clone2 (which does NOT have the 2 unpushed commits or the branch yet!).
    let worktrees_root = tmp.path().join("managed-worktrees");
    let report = materialize_handoff_bundle(&clone2, &worktrees_root, &decoded).unwrap();
    assert!(!report.detached);
    assert_eq!(report.branch.as_deref(), Some("feat/t3-bundle"));
    assert_eq!(report.tip, tip_sha);
    assert!(report.restored_staged);
    assert!(report.handoff_note().is_none());
    assert!(
        report
            .worktree_path
            .ends_with(Path::new("clone2").join("feat-t3-bundle")),
        "unexpected worktree path: {}",
        report.worktree_path.display()
    );

    // Temp receive refs must be cleaned up on destination.
    assert!(
        git(&clone2, &["for-each-ref", "refs/lb-handoff-recv"]).is_empty(),
        "temp recv refs must be cleaned up"
    );

    // Verify commit history (both unpushed commits & commit messages preserved!).
    assert_eq!(git(&report.worktree_path, &["rev-parse", "HEAD"]), tip_sha);
    assert_eq!(
        git(&report.worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "feat/t3-bundle"
    );
    assert_eq!(
        git(&report.worktree_path, &["log", "-1", "--format=%s"]),
        "second unpushed rename commit"
    );
    assert_eq!(
        git(&report.worktree_path, &["log", "-1", "--format=%s", "HEAD~1"]),
        "first unpushed commit"
    );

    // Verify exact staged vs unstaged split matches sender's `git status --porcelain` verbatim!
    assert_eq!(
        git(&report.worktree_path, &["show", ":src/lib.rs"]),
        "pub fn v() -> u32 { 2 /* staged */ }"
    );
    assert_eq!(
        std::fs::read_to_string(report.worktree_path.join("src/lib.rs")).unwrap(),
        "pub fn v() -> u32 { 3 /* unstaged */ }\n"
    );
    let wt_status_raw = String::from_utf8(
        Command::new("git")
            .current_dir(&report.worktree_path)
            .args(["status", "--porcelain"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let clone1_status_raw = String::from_utf8(
        Command::new("git")
            .current_dir(&clone1)
            .args(["status", "--porcelain"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(wt_status_raw, clone1_status_raw);
    assert!(wt_status_raw.contains("MM src/lib.rs"), "status:\n{wt_status_raw}");
    assert!(wt_status_raw.contains("A  src/staged_only.rs"), "status:\n{wt_status_raw}");
    assert!(wt_status_raw.contains(" M DOCS.md"), "status:\n{wt_status_raw}");
    assert!(wt_status_raw.contains("?? notes/"), "status:\n{wt_status_raw}");
    assert!(wt_status_raw.contains("?? untracked.bin"), "status:\n{wt_status_raw}");

    // Verify exact byte-for-byte working tree match (excluding ignored file) + executable mode.
    let expected = tree_snapshot(&clone1, &["local.ignored"]);
    let actual = tree_snapshot(&report.worktree_path, &[]);
    assert_eq!(actual, expected);
    assert!(!report.worktree_path.join("local.ignored").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(report.worktree_path.join("run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "executable bit must be preserved");
    }

    // Materializing a second time collides on path AND sees `feat/t3-bundle` already checked out ->
    // appends `-<id8>` AND detaches at `tip` without touching the first worktree!
    let report2 = materialize_handoff_bundle(&clone2, &worktrees_root, &decoded).unwrap();
    assert!(report2.detached);
    assert_eq!(report2.branch, None);
    assert!(report2.handoff_note().is_some());
    assert_ne!(report2.worktree_path, report.worktree_path);
    let dir_name = report2
        .worktree_path
        .file_name()
        .unwrap()
        .to_string_lossy();
    assert!(
        dir_name.starts_with("feat-t3-bundle-") && dir_name.len() == "feat-t3-bundle-".len() + 8,
        "expected -<id8> collision suffix, got {dir_name}"
    );
    assert_eq!(git(&report2.worktree_path, &["rev-parse", "HEAD"]), tip_sha);
    assert_eq!(
        git(&report2.worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD"
    );
}

#[test]
fn t3_bundle_detaches_when_branch_checked_out_and_refuses_diverged_branch() {
    let tmp = TempDir::new("t3-branch-policy");
    let (_origin, clone1, clone2, initial_sha) = setup_origin_and_clones(tmp.path());

    // 1. Branch already checked out (`main` is checked out in clone2):
    //    clone1 makes an unpushed commit on `main`.
    std::fs::write(clone1.join("README.md"), "# updated on clone1\n").unwrap();
    git(&clone1, &["add", "README.md"]);
    git(&clone1, &["commit", "-m", "clone1 main commit"]);
    let clone1_main_tip = git(&clone1, &["rev-parse", "HEAD"]);
    std::fs::write(clone1.join("dirty.txt"), "wip\n").unwrap();

    // Put a local dirty edit in clone2's `main` worktree to prove it stays 100% untouched.
    std::fs::write(clone2.join("local_wip.txt"), "keep me\n").unwrap();

    let bundle_main = pack_handoff_bundle(&clone1).unwrap().unwrap();
    let wt_root = tmp.path().join("wts");
    let report = materialize_handoff_bundle(&clone2, &wt_root, &bundle_main).unwrap();

    assert!(report.detached, "must detach when branch is checked out in destination");
    assert_eq!(report.branch, None);
    assert!(report.handoff_note().unwrap().contains("already checked out"));
    assert_eq!(git(&report.worktree_path, &["rev-parse", "HEAD"]), clone1_main_tip);
    assert_eq!(std::fs::read_to_string(report.worktree_path.join("dirty.txt")).unwrap(), "wip\n");
    // Destination's existing `main` worktree and branch ref MUST remain untouched!
    assert_eq!(git(&clone2, &["rev-parse", "refs/heads/main"]), initial_sha);
    assert_eq!(std::fs::read_to_string(clone2.join("local_wip.txt")).unwrap(), "keep me\n");

    // 2. Diverged branch (NOT checked out on clone2, has a commit sender lacks):
    git(&clone1, &["checkout", "-b", "feat/diverged", &initial_sha]);
    std::fs::write(clone1.join("sender.txt"), "from sender\n").unwrap();
    git(&clone1, &["add", "sender.txt"]);
    git(&clone1, &["commit", "-m", "sender commit"]);
    let sender_tip = git(&clone1, &["rev-parse", "HEAD"]);
    let bundle_div = pack_handoff_bundle(&clone1).unwrap().unwrap();

    // Create `feat/diverged` on clone2 with a different commit, then switch clone2 back to `main`
    // so `feat/diverged` is NOT checked out.
    git(&clone2, &["checkout", "-b", "feat/diverged"]);
    std::fs::write(clone2.join("dest.txt"), "from destination\n").unwrap();
    git(&clone2, &["add", "dest.txt"]);
    git(&clone2, &["commit", "-m", "destination diverging commit"]);
    let dest_tip = git(&clone2, &["rev-parse", "HEAD"]);
    git(&clone2, &["checkout", "main"]);

    let err = materialize_handoff_bundle(&clone2, &wt_root, &bundle_div).unwrap_err();
    assert!(
        matches!(
            err,
            WorktreeError::BranchDiverged { ref branch, ref local_oid, ref incoming_oid }
                if branch == "feat/diverged" && local_oid == &dest_tip && incoming_oid == &sender_tip
        ),
        "expected BranchDiverged, got {err:?}"
    );
    // Destination branch ref and worktree directory must be completely unchanged!
    assert_eq!(git(&clone2, &["rev-parse", "refs/heads/feat/diverged"]), dest_tip);
    assert!(!wt_root.join("clone2").join("feat-diverged").exists());
    assert!(git(&clone2, &["for-each-ref", "refs/lb-handoff-recv"]).is_empty());
}

#[cfg(unix)]
#[test]
fn t3_bundle_blocks_hooks_and_rejects_tampered_lineage_and_oversized_bundles() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new("t3-sec");
    let (_origin, clone1, clone2, initial_sha) = setup_origin_and_clones(tmp.path());

    // Install hostile `post-checkout` hooks in BOTH `.git/hooks/` AND a custom `core.hooksPath`
    // configured in clone2's `.git/config`.
    let sentinel = tmp.path().join("hook_executed.sentinel");
    let hook_script = format!("#!/bin/sh\necho pwned > \"{}\"\n", sentinel.display());

    let default_hook = clone2.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(default_hook.parent().unwrap()).unwrap();
    std::fs::write(&default_hook, &hook_script).unwrap();
    std::fs::set_permissions(&default_hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let custom_hooks = tmp.path().join("custom-hooks");
    std::fs::create_dir_all(&custom_hooks).unwrap();
    let custom_hook = custom_hooks.join("post-checkout");
    std::fs::write(&custom_hook, &hook_script).unwrap();
    std::fs::set_permissions(&custom_hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&clone2, &["config", "core.hooksPath", custom_hooks.to_str().unwrap()]);

    // Pack a feature branch from clone1 and materialize on clone2.
    git(&clone1, &["checkout", "-b", "feat/safe-hooks"]);
    std::fs::write(clone1.join("safe.txt"), "hello\n").unwrap();
    git(&clone1, &["add", "safe.txt"]);
    git(&clone1, &["commit", "-m", "safe commit"]);
    let bundle = pack_handoff_bundle(&clone1).unwrap().unwrap();

    let wt_root = tmp.path().join("wts");
    let report = materialize_handoff_bundle(&clone2, &wt_root, &bundle).unwrap();
    assert!(report.worktree_path.join("safe.txt").exists());
    assert!(
        !sentinel.exists(),
        "post-checkout hook MUST NOT execute during materialize_handoff_bundle"
    );

    // Lineage tampering: claim `snapshot` is `initial_sha` (NOT a direct child of `tip`) -> MUST fail
    // with `InvalidBundle` and leave no worktree or branch behind!
    let mut tampered = bundle.clone();
    tampered.manifest.branch = Some("feat/tampered".into());
    tampered.manifest.snapshot = initial_sha;
    let err = materialize_handoff_bundle(&clone2, &wt_root, &tampered).unwrap_err();
    assert!(matches!(err, WorktreeError::InvalidBundle(_)), "got {err:?}");
    assert!(!wt_root.join("clone2").join("feat-tampered").exists());
    assert!(git(&clone2, &["for-each-ref", "refs/heads/feat/tampered"]).is_empty());
    assert!(git(&clone2, &["for-each-ref", "refs/lb-handoff-recv"]).is_empty());

    // Size cap (> 50 MiB) produces the exact actionable error message.
    let err = HandoffBundle::from_parts(
        bundle.manifest.clone(),
        vec![0u8; MAX_HANDOFF_BUNDLE_BYTES + 1],
    )
    .unwrap_err();
    assert!(matches!(err, WorktreeError::BundleTooLarge { .. }));
    assert_eq!(
        err.to_string(),
        "Bundle exceeds 50 MiB — push the branch, then hand off again."
    );
}

#[test]
fn managed_worktree_create_list_and_safe_prune_guards_dirty_and_active() {
    let tmp = TempDir::new("managed-wt");
    let (_origin, _clone1, clone2, _initial_sha) = setup_origin_and_clones(tmp.path());
    let wt_root = tmp.path().join("worktrees");

    let wt_clean =
        create_managed_worktree(&clone2, "feat/clean-one", None, Some(&wt_root)).unwrap();
    let wt_dirty =
        create_managed_worktree(&clone2, "feat/dirty-one", Some("main"), Some(&wt_root)).unwrap();
    let wt_active =
        create_managed_worktree(&clone2, "feat/active-one", None, Some(&wt_root)).unwrap();

    // Dirty one worktree with an untracked file.
    std::fs::write(wt_dirty.path.join("uncommitted.txt"), "keep\n").unwrap();

    let listed = list_managed_worktrees(&clone2, Some(&wt_root)).unwrap();
    assert_eq!(listed.len(), 3);
    assert!(listed.iter().any(|w| w.branch.as_deref() == Some("feat/dirty-one") && w.dirty));
    assert!(listed.iter().any(|w| w.branch.as_deref() == Some("feat/clean-one") && !w.dirty));

    // Pruning dirty worktree MUST fail with DirtyWorktree.
    assert!(matches!(
        prune_managed_worktree(&clone2, &wt_dirty.path, &[]),
        Err(WorktreeError::DirtyWorktree(_))
    ));
    // Pruning active worktree MUST fail with ActiveWorktree.
    assert!(matches!(
        prune_managed_worktree(&clone2, &wt_active.path, std::slice::from_ref(&wt_active.path)),
        Err(WorktreeError::ActiveWorktree(_))
    ));
    // Pruning main repo worktree MUST fail with ActiveWorktree.
    assert!(matches!(
        prune_managed_worktree(&clone2, &clone2, &[]),
        Err(WorktreeError::ActiveWorktree(_))
    ));

    // Batch prune removes ONLY `wt_clean`, leaving `wt_dirty` and `wt_active` untouched!
    let pruned = prune_unused_managed_worktrees(
        &clone2,
        Some(&wt_root),
        std::slice::from_ref(&wt_active.path),
    )
    .unwrap();
    assert_eq!(pruned.len(), 1);
    assert!(!wt_clean.path.exists());
    assert!(wt_dirty.path.exists());
    assert!(wt_active.path.exists());
}

#[tokio::test]
async fn delta_handoff_resumes_native_session_when_switching_back_to_earlier_harness() {
    if !has_python3() {
        eprintln!("skipped: fake harnesses require python3");
        return;
    }

    let tmp = TempDir::new("delta-resume");
    let repo_dir = tmp.path().join("workspace");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let lb = test_core_with_account().await;
    let id = new_thread(&lb).await;
    let user = lb.get_account().unwrap().username.clone();

    // Turns 1 & 2 on Claude Code in `repo_dir`.
    let claude_opts = multi_harness_opts(repo_dir.clone(), Harness::ClaudeCode, "mac");
    assert_eq!(
        send(&lb, id, "claude turn one", &claude_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    assert_eq!(
        send(&lb, id, "claude turn two", &claude_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    let after_claude = read(&lb, id).await.unwrap();
    let claude_native = latest_session(&after_claude).unwrap().native.to_string();
    assert!(!claude_native.is_empty());

    // Switch in place to Codex (first time Codex runs -> full seed, fresh session).
    let to_codex = handoff_in_place(&lb, id, Harness::Codex, None, "mac", None)
        .await
        .unwrap();
    assert!(!to_codex.is_delta);
    assert_eq!(to_codex.resume_native, None);

    let codex_opts = multi_harness_opts(repo_dir.clone(), Harness::Codex, "mac");
    assert_eq!(
        send(&lb, id, "codex turn three", &codex_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    assert_eq!(
        send(&lb, id, "codex turn four", &codex_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );

    // Switch BACK to Claude Code on the same device & cwd -> MUST produce a delta seed containing
    // ONLY turns 3 & 4, and resume `claude_native` natively!
    let before_return = read(&lb, id).await.unwrap();
    let delta = delta_since_target_last_seen(
        &before_return,
        &user,
        "mac",
        Harness::ClaudeCode,
        &repo_dir,
        None,
    )
    .expect("claude session is resumable");
    assert_eq!(delta.native, claude_native);
    assert_eq!(delta.delta_turns, 2);
    assert!(delta.seed.contains("codex turn three"));
    assert!(delta.seed.contains("codex turn four"));
    assert!(!delta.seed.contains("claude turn one"));
    assert!(!delta.seed.contains("claude turn two"));

    let back_to_claude = handoff_in_place(&lb, id, Harness::ClaudeCode, None, "mac", None)
        .await
        .unwrap();
    assert!(back_to_claude.is_delta);
    assert_eq!(back_to_claude.resume_native.as_deref(), Some(claude_native.as_str()));

    // Turn 5 on Claude resumes `claude_native` (already heard 2 earlier turns!) AND receives the
    // delta record; Turn 6 continues natively with zero seed re-injection!
    assert_eq!(
        send(&lb, id, "back on claude", &claude_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    assert_eq!(
        send(&lb, id, "second after return", &claude_opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );

    let final_buf = read(&lb, id).await.unwrap();
    assert_eq!(latest_session(&final_buf).unwrap().native, claude_native);
    assert_eq!(
        answers(&final_buf),
        [
            "heard 0 earlier: claude turn one",
            "heard 1 earlier: claude turn two",
            "heard 0 earlier with a record: codex turn three",
            "heard 1 earlier: codex turn four",
            "heard 2 earlier with a record: back on claude",
            "heard 3 earlier: second after return",
        ]
    );
}

#[test]
fn handoff_seed_enforces_64kib_budget_slash_escaping_and_clear_boundary() {
    let mut buffer = Buffer::default();
    let me = Me { by: "alice".into(), device: "mac".into() };
    buffer.push(me.line(Body::Session {
        harness: "claude_code".into(),
        native: "c1".into(),
        cwd: "/repo".into(),
    }));

    // Pre-clear turn that MUST disappear after `/clear`.
    let pre = Uuid::new_v4();
    buffer.push(me.line(Body::Start {
        turn: pre,
        prompt: "pre-clear secret prompt".into(),
        checkout: None,
        model: None,
        effort: None,
        permission: None,
        from: None,
    }));
    buffer.push(me.line(Body::End { turn: pre, outcome: Outcome::Done, detail: None }));
    for cl in clear_boundary_lines(&me) {
        buffer.push(cl);
    }
    assert!(latest_clear_boundary(&buffer).is_some());

    // Build 35 post-clear turns with bulky command outputs, diffs, and leading slash commands.
    let bulky_output = "output-line-0123456789\n".repeat(40);
    let bulky_reply = "detailed explanation paragraph ".repeat(120);
    for idx in 0..35 {
        let turn = Uuid::new_v4();
        let prompt = if idx == 0 {
            "/plan build the initial architecture".to_string()
        } else if idx == 34 {
            "/compact finish final turn 34".to_string()
        } else {
            format!("middle turn {idx} prompt")
        };
        buffer.push(me.line(Body::Start {
            turn,
            prompt,
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }));
        buffer.push(me.line(Body::Item {
            turn,
            agent: None,
            item: Item::Thought { text: "private chain of thought".into() },
        }));
        buffer.push(me.line(Body::Item {
            turn,
            agent: None,
            item: Item::Result {
                call: format!("cmd-{idx}"),
                ok: true,
                detail: Detail::Command {
                    command: format!("cargo test step_{idx}"),
                    output: bulky_output.clone(),
                    clipped: false,
                },
            },
        }));
        buffer.push(me.line(Body::Item {
            turn,
            agent: None,
            item: Item::Result {
                call: format!("diff-{idx}"),
                ok: true,
                detail: Detail::Diff {
                    path: format!("src/mod_{idx}.rs"),
                    added: 10,
                    removed: 2,
                    patch: "+code".into(),
                    clipped: false,
                },
            },
        }));
        buffer.push(me.line(Body::Item {
            turn,
            agent: None,
            item: Item::Said {
                text: format!("answer for turn {idx}: {bulky_reply}"),
                model: "m".into(),
            },
        }));
        buffer.push(me.line(Body::End { turn, outcome: Outcome::Done, detail: None }));
    }

    let seed = build_handoff_seed(&buffer, Some("/goal verify everything in /Users/travis/repo"));

    // 1. Strict 64 KiB byte cap.
    assert!(
        seed.len() <= MAX_HANDOFF_SEED_BYTES,
        "seed exceeded 64 KiB budget: {} bytes",
        seed.len()
    );
    // 2. Pre-clear turn excluded.
    assert!(!seed.contains("pre-clear secret prompt"));
    // 3. First post-clear request + most recent turn + edited file summary preserved.
    assert!(seed.contains("/\u{2060}plan build the initial architecture"));
    assert!(seed.contains("/\u{2060}compact finish final turn 34"));
    assert!(seed.contains("<handoff-context>"));
    assert!(seed.contains("`src/mod_34.rs` (+10 −2)"));
    // 4. On-demand recall note names omitted turn count & .thread file.
    assert!(seed.contains("earlier turn(s) omitted"), "missing recall note in seed");
    assert!(seed.contains(".thread"), "recall note must mention .thread file");
    // 5. Reasoning excluded & Antigravity slash escaping applied to note while preserving paths.
    assert!(!seed.contains("private chain of thought"));
    assert!(seed.contains("/\u{2060}goal verify everything in /Users/travis/repo"));
    assert!(!seed.contains("/\u{2060}Users"));
    // 6. Direct escaping check.
    assert_eq!(escape_leading_slash_commands("/swarm go"), "/\u{2060}swarm go");
}

#[tokio::test]
async fn host_rolling_handoff_bundle_and_local_hidden_checkpoint_ref_revert() {
    if !has_python3() {
        eprintln!("skipped: fake harnesses require python3");
        return;
    }

    let tmp = TempDir::new("host-rolling-cp");
    let (_origin, repo, _clone2, _initial_sha) = setup_origin_and_clones(tmp.path());

    let mut opts = multi_harness_opts(repo.clone(), Harness::ClaudeCode, "mac");
    opts.auto_attach_embeds = false;
    opts.capture_git_checkpoint = true;

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("rolling.thread").await.unwrap().id;

    // Turn 1: repo is clean and pushed -> local hidden ref captured, NO redundant bundle artifact!
    assert_eq!(
        send(&lb, thread, "clean turn", &opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    let after_clean = read(&lb, thread).await.unwrap();
    assert!(
        after_clean.artifacts().is_empty(),
        "clean & pushed repo should not emit redundant handoff_bundle.json"
    );
    let turn1 = after_clean.turns()[0].id;
    assert_eq!(list_local_checkpoints(&repo, thread).unwrap().len(), 1);

    // Modify repo before Turn 2 (tracked edit + staged file + untracked file + ignored file).
    std::fs::write(repo.join("README.md"), "# Turn 2 README\n").unwrap();
    std::fs::write(repo.join("src/t2_staged.rs"), "pub const T2: u8 = 2;\n").unwrap();
    git(&repo, &["add", "src/t2_staged.rs"]);
    std::fs::write(repo.join("turn2_untracked.txt"), "hello turn 2\n").unwrap();
    std::fs::write(repo.join("keep.ignored"), "ignored survives revert\n").unwrap();

    assert_eq!(
        send(&lb, thread, "dirty turn 2", &opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    let after_t2 = read(&lb, thread).await.unwrap();
    let turn2 = after_t2.turns()[1].id;
    let arts_t2 = after_t2.artifacts();
    assert_eq!(arts_t2.len(), 1);
    assert_eq!(arts_t2[0].path, HANDOFF_BUNDLE_ARTIFACT_NAME);
    let bundle_file_id = arts_t2[0].file_id;

    // Modify repo again before Turn 3 -> rolling `handoff_bundle.json` MUST update in place on the
    // EXACT SAME `file_id` (no unbounded file proliferation!).
    std::fs::write(repo.join("README.md"), "# Turn 3 README\n").unwrap();
    std::fs::remove_file(repo.join("turn2_untracked.txt")).unwrap();
    std::fs::write(repo.join("turn3_extra.txt"), "added in turn 3\n").unwrap();

    assert_eq!(
        send(&lb, thread, "dirty turn 3", &opts, |_| {}, pending())
            .await
            .unwrap(),
        Outcome::Done
    );
    let after_t3 = read(&lb, thread).await.unwrap();
    let arts_t3 = after_t3.artifacts();
    assert_eq!(arts_t3.len(), 2);
    assert_eq!(
        arts_t3[1].file_id, bundle_file_id,
        "rolling handoff_bundle.json must reuse the same vault file_id across turns"
    );
    let latest_bundle_bytes = lb.read_document(bundle_file_id).await.unwrap();
    let latest_bundle = HandoffBundle::from_json_bytes(&latest_bundle_bytes).unwrap();
    assert!(latest_bundle.manifest.dirty);

    // Local hidden checkpoints exist for all 3 turns (stored under `refs/lb/checkpoints/<thread>/<turn>`).
    let local_cps = list_local_checkpoints(&repo, thread).unwrap();
    assert_eq!(local_cps.len(), 3);
    assert!(local_cps.iter().all(|cp| {
        cp.ref_name == format!("refs/lb/checkpoints/{thread}/{}", cp.turn_id)
    }));

    // "Revert files too" back to Turn 2: restores Turn 2 README, staged file, and untracked file,
    // removes Turn 3's untracked file, and preserves gitignored `keep.ignored`!
    revert_worktree_to_checkpoint(&repo, thread, turn2).unwrap();
    assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "# Turn 2 README\n");
    assert_eq!(
        std::fs::read_to_string(repo.join("turn2_untracked.txt")).unwrap(),
        "hello turn 2\n"
    );
    assert!(!repo.join("turn3_extra.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("keep.ignored")).unwrap(),
        "ignored survives revert\n"
    );
    let status_t2 = git(&repo, &["status", "--porcelain"]);
    assert!(status_t2.contains("A  src/t2_staged.rs"), "staged file restored: {status_t2}");

    // "Revert files too" back to Turn 1 (clean state): removes Turn 2's staged/untracked files!
    revert_worktree_to_checkpoint(&repo, thread, turn1).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "# Demo Repo\nline 1\nline 2\n"
    );
    assert!(!repo.join("src/t2_staged.rs").exists());
    assert!(!repo.join("turn2_untracked.txt").exists());
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.join("keep.ignored")).unwrap(),
        "ignored survives revert\n"
    );

    // Missing checkpoint returns CheckpointNotFound; manual capture works cleanly.
    let missing_turn = Uuid::new_v4();
    assert!(matches!(
        revert_worktree_to_checkpoint(&repo, thread, missing_turn),
        Err(WorktreeError::CheckpointNotFound { thread_id, turn_id })
            if thread_id == thread && turn_id == missing_turn
    ));
    assert!(capture_local_checkpoint(&repo, thread, missing_turn).unwrap().is_some());
}
