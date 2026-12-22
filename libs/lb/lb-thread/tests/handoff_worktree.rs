//! Integration tests for cross-machine git checkpoint / worktree materialization and
//! in-place mid-thread harness & host handoff.

use lb_rs::model::thread::{Body, Buffer, Item, Outcome};
use lb_thread::{
    GitCheckpoint, HandoffError, HandoffKind, Harness, MAX_UNTRACKED_FILE_BYTES, Me, Options,
    WorktreeOptions, build_handoff_seed, capture_git_checkpoint, handoff_in_place, latest_session,
    materialize_worktree, materialize_worktree_with_options, plan_handoff, read, send,
    send_with_handoff,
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
