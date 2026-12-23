//! Integration tests for thread artifact scanning, SHA-256 deduplication, in-place v3 updates,
//! CAS human-edit conflict detection, one-shot batch import, and host end-of-turn auto-attach.

use lb_rs::model::thread::{Body, Item, Line, Outcome};
use lb_thread::{
    ConflictPolicy, DEFAULT_AUTO_ATTACH_MAX_BYTES, ImportOutcome, Me, Options, allowed_read_only,
    import_artifact, import_selected_artifacts, populate_vault_conflicts, read,
    scan_thread_artifacts, scan_thread_artifacts_with_vault, send, sha256_hex,
};
use serde_json::json;
use std::future::pending;
use std::path::{Path, PathBuf};
use std::process::Command;
use test_utils::{Lb, test_config, test_core_with_account, test_core_with_attachments};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lb-thread-art-{prefix}-{}", Uuid::new_v4()));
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

fn init_git_repo(dir: &Path) {
    git(dir, &["init", "--initial-branch=main"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.com"]);
}

async fn write_lines(lb: &Lb, thread: Uuid, lines: &[Line]) {
    let mut buf = read(lb, thread).await.unwrap();
    for line in lines {
        buf.push(line.clone());
    }
    lb.write_document(thread, &buf.serialize()).await.unwrap();
}

fn make_turn_lines(me: &Me, turn: Uuid, said: &str) -> [Line; 3] {
    [
        me.line(Body::Start {
            turn,
            prompt: "go".into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        }),
        me.line(Body::Item {
            turn,
            agent: None,
            item: Item::Said { text: said.into(), model: "test".into() },
        }),
        me.line(Body::End { turn, outcome: Outcome::Done, detail: None }),
    ]
}

#[test]
fn allowed_read_only_rejects_attach() {
    assert!(!allowed_read_only("attach", &json!({})));
    assert!(!allowed_read_only("attach", &json!({"local_path": "/tmp/a.png"})));
}

#[tokio::test]
async fn scan_classifies_git_tracked_source_vs_untracked_png_and_detects_edits() {
    let tmp = TempDir::new("scan");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("out")).unwrap();
    init_git_repo(&repo);

    let tracked_rs = repo.join("src/lib.rs");
    let rs_content = "pub fn answer() -> u32 { 42 }\n";
    std::fs::write(&tracked_rs, rs_content).unwrap();
    git(&repo, &["add", "src/lib.rs"]);
    git(&repo, &["commit", "-m", "init"]);

    let untracked_png = repo.join("out/plot.png");
    let png_v1 = b"\x89PNG\r\n\x1a\nplot-v1";
    std::fs::write(&untracked_png, png_v1).unwrap();

    let external_pdf = tmp.path().join("report.pdf");
    std::fs::write(&external_pdf, b"%PDF-1.4 external").unwrap();

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("review.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };
    let turn = Uuid::new_v4();

    let prose = format!(
        "Updated [lib.rs](src/lib.rs#L1-L1) and rendered ![plot](out/plot.png) plus [report](file://{}#page=1) and [web](https://example.com) and [missing](/tmp/does-not-exist-{}.png).",
        external_pdf.display(),
        Uuid::new_v4(),
    );
    write_lines(&lb, thread, &make_turn_lines(&me, turn, &prose)).await;

    let buffer = read(&lb, thread).await.unwrap();
    let candidates = scan_thread_artifacts(&buffer, Some(&repo));
    assert_eq!(candidates.len(), 4, "{candidates:#?}");

    // 1. Tracked `.rs` source file: `is_git_tracked = true`, NOT recommended by default.
    let rs = &candidates[0];
    assert_eq!(rs.rel_path.as_deref(), Some("src/lib.rs"));
    assert!(!rs.is_embed);
    assert!(rs.is_git_tracked);
    assert_eq!(rs.size_bytes, Some(rs_content.len() as u64));
    assert!(!rs.already_imported);
    assert!(!rs.updated_since_import);
    assert!(!rs.recommended());

    // 2. Untracked `.png` embed: `is_git_tracked = false`, `is_embed = true`, recommended!
    let png = &candidates[1];
    assert_eq!(png.rel_path.as_deref(), Some("out/plot.png"));
    assert!(png.is_embed);
    assert!(!png.is_git_tracked);
    assert_eq!(png.size_bytes, Some(png_v1.len() as u64));
    assert!(!png.already_imported);
    assert!(!png.updated_since_import);
    assert!(png.recommended());

    // 3. External `file://` PDF outside repo: `rel_path = None`, not tracked, recommended!
    let pdf = &candidates[2];
    assert_eq!(pdf.rel_path, None);
    assert!(!pdf.is_embed);
    assert!(!pdf.is_git_tracked);
    assert_eq!(pdf.size_bytes, Some(17));
    assert!(pdf.recommended());

    // 4. Missing file: `size_bytes = None`, NOT recommended.
    let missing = &candidates[3];
    assert_eq!(missing.size_bytes, None);
    assert!(!missing.recommended());

    // Import the PNG and re-scan: should show `already_imported = true, updated_since_import = false`.
    let outcome = import_artifact(
        &lb,
        thread,
        &png.local_path,
        png.rel_path.as_deref(),
        Some(turn),
        ConflictPolicy::NewSnapshot,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, ImportOutcome::Created { .. }));

    let buffer = read(&lb, thread).await.unwrap();
    let after_import = scan_thread_artifacts(&buffer, Some(&repo));
    let png_after = after_import
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("out/plot.png"))
        .unwrap();
    assert!(png_after.already_imported);
    assert!(!png_after.updated_since_import);
    assert!(!png_after.recommended());

    // Modify the PNG on disk in place and re-scan: `updated_since_import = true`, recommended again!
    std::fs::write(&untracked_png, b"\x89PNG\r\n\x1a\nplot-v2-edited").unwrap();
    let after_edit = scan_thread_artifacts(&buffer, Some(&repo));
    let png_edited = after_edit
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("out/plot.png"))
        .unwrap();
    assert!(png_edited.already_imported);
    assert!(png_edited.updated_since_import);
    assert!(png_edited.recommended());
}

#[tokio::test]
async fn import_dedupes_identical_sha256_and_updates_in_place_on_same_file_id() {
    let tmp = TempDir::new("dedupe-inplace");
    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("metrics.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };

    let t1 = Uuid::new_v4();
    let t2 = Uuid::new_v4();
    let t3 = Uuid::new_v4();
    write_lines(&lb, thread, &make_turn_lines(&me, t1, "turn 1")).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t2, "turn 2")).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t3, "turn 3")).await;

    let chart = tmp.path().join("chart.png");
    let v1_bytes = b"\x89PNG\r\n\x1a\nchart-version-1";
    std::fs::write(&chart, v1_bytes).unwrap();

    // Turn 1: fresh create in `<thread-stem>-attachments/`.
    let first = import_artifact(
        &lb,
        thread,
        &chart,
        Some("out/chart.png"),
        Some(t1),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    let (file_id, vault_path) = match first {
        ImportOutcome::Created { file_id, vault_path, sha256, .. } => {
            assert_eq!(sha256, sha256_hex(v1_bytes));
            assert!(vault_path.contains("metrics-attachments/chart.png"), "{vault_path}");
            (file_id, vault_path)
        }
        other => panic!("expected Created, got {other:?}"),
    };
    assert_eq!(lb.read_document(file_id).await.unwrap(), v1_bytes);

    // Turn 2: edit `chart.png` in place on disk while its `file_id` is NOT shared with any other
    // distinct path. Because Lockbook still has `v1_bytes`, CAS succeeds and overwrites the SAME
    // `file_id` in place!
    let v2_bytes = b"\x89PNG\r\n\x1a\nchart-version-2-updated";
    std::fs::write(&chart, v2_bytes).unwrap();
    let updated = import_artifact(
        &lb,
        thread,
        &chart,
        Some("out/chart.png"),
        Some(t2),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    match updated {
        ImportOutcome::UpdatedInPlace {
            file_id: updated_id,
            vault_path: updated_path,
            sha256,
            ..
        } => {
            assert_eq!(updated_id, file_id);
            assert_eq!(updated_path, vault_path);
            assert_eq!(sha256, sha256_hex(v2_bytes));
        }
        other => panic!("expected UpdatedInPlace, got {other:?}"),
    }
    assert_eq!(lb.read_document(file_id).await.unwrap(), v2_bytes);

    // Turn 3: identical bytes from a DIFFERENT path (`chart_copy.png`) reuse the exact same
    // `file_id` with zero duplicate storage, appending a lightweight binding for `t3`.
    let chart_copy = tmp.path().join("chart_copy.png");
    std::fs::write(&chart_copy, v2_bytes).unwrap();
    let reused = import_artifact(
        &lb,
        thread,
        &chart_copy,
        Some("out/chart_copy.png"),
        Some(t3),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    match reused {
        ImportOutcome::Reused { file_id: reused_id, binding_appended, sha256, .. } => {
            assert_eq!(reused_id, file_id);
            assert!(binding_appended);
            assert_eq!(sha256, sha256_hex(v2_bytes));
        }
        other => panic!("expected Reused, got {other:?}"),
    }

    // Re-importing the exact same `(path, turn, sha256)` does not even append a duplicate line.
    let noop = import_artifact(
        &lb,
        thread,
        &chart_copy,
        Some("out/chart_copy.png"),
        Some(t3),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    assert!(
        matches!(noop, ImportOutcome::Reused { file_id: id, binding_appended: false, .. } if id == file_id)
    );

    // Verify the thread recorded bindings for t1, t2, and t3 all pointing to `file_id`.
    let buf = read(&lb, thread).await.unwrap();
    let arts = buf.artifacts();
    assert_eq!(arts.len(), 3);
    assert!(arts.iter().all(|a| a.file_id == file_id));
    assert_eq!(arts[0].turn, Some(t1));
    assert_eq!(arts[0].sha256, Some(sha256_hex(v1_bytes).as_str()));
    assert_eq!(arts[1].turn, Some(t2));
    assert_eq!(arts[1].sha256, Some(sha256_hex(v2_bytes).as_str()));
    assert_eq!(arts[2].turn, Some(t3));
    assert_eq!(arts[2].sha256, Some(sha256_hex(v2_bytes).as_str()));
}

#[tokio::test]
async fn shared_deduplicated_file_id_is_never_overwritten_in_place() {
    let tmp = TempDir::new("shared-dedup-no-corrupt");
    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("shared.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };

    let t1 = Uuid::new_v4();
    let t2 = Uuid::new_v4();
    let t3 = Uuid::new_v4();
    write_lines(&lb, thread, &make_turn_lines(&me, t1, "turn 1")).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t2, "turn 2")).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t3, "turn 3")).await;

    let path_a = tmp.path().join("a.png");
    let path_b = tmp.path().join("b.png");
    let v1 = b"\x89PNG\r\n\x1a\nshared-v1";
    std::fs::write(&path_a, v1).unwrap();
    std::fs::write(&path_b, v1).unwrap();

    // Import `a.png` -> creates `shared_id`.
    let res_a = import_artifact(
        &lb,
        thread,
        &path_a,
        Some("a.png"),
        Some(t1),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    let shared_id = res_a.file_id();

    // Import `b.png` with identical bytes -> deduplicates onto `shared_id`.
    let res_b = import_artifact(
        &lb,
        thread,
        &path_b,
        Some("b.png"),
        Some(t2),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    assert!(matches!(res_b, ImportOutcome::Reused { file_id, .. } if file_id == shared_id));

    // Now edit `a.png` to v2 and re-import. Because `b.png`'s latest active binding still points
    // to `shared_id`, `a.png` MUST create a new file rather than overwriting `shared_id` in place!
    let v2 = b"\x89PNG\r\n\x1a\na-only-v2";
    std::fs::write(&path_a, v2).unwrap();
    let res_a2 = import_artifact(
        &lb,
        thread,
        &path_a,
        Some("a.png"),
        Some(t3),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    match res_a2 {
        ImportOutcome::Created { file_id: new_id, sha256, .. } => {
            assert_ne!(new_id, shared_id);
            assert_eq!(sha256, sha256_hex(v2));
            assert_eq!(lb.read_document(new_id).await.unwrap(), v2);
        }
        other => panic!("expected Created for diverged shared artifact, got {other:?}"),
    }
    // `b.png`'s backing document (`shared_id`) is completely intact with `v1`!
    assert_eq!(lb.read_document(shared_id).await.unwrap(), v1);
}

#[tokio::test]
async fn scan_deduplicates_across_turns_and_uses_latest_artifact_and_latest_session() {
    let tmp = TempDir::new("scan-multiturn");
    let old_dir = tmp.path().join("old_ws");
    let new_dir = tmp.path().join("new_ws");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();

    let plot = new_dir.join("plot.png");
    let v1 = b"\x89PNG\r\n\x1a\nplot-v1";
    std::fs::write(&plot, v1).unwrap();

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("multiturn.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };

    let t1 = Uuid::new_v4();
    let t2 = Uuid::new_v4();
    // Write an older Session followed by a handed-off newer Session (`latest_session()`).
    write_lines(
        &lb,
        thread,
        &[
            me.line(Body::Session {
                harness: "claude_code".into(),
                native: "s1".into(),
                cwd: old_dir.to_string_lossy().into_owned(),
            }),
            me.line(Body::Session {
                harness: "claude_code".into(),
                native: "s2".into(),
                cwd: new_dir.to_string_lossy().into_owned(),
            }),
        ],
    )
    .await;
    write_lines(&lb, thread, &make_turn_lines(&me, t1, "Turn 1 ![plot](./plot.png)")).await;
    // Import Turn 1 version (v1).
    import_artifact(&lb, thread, &plot, Some("plot.png"), Some(t1), ConflictPolicy::NewSnapshot)
        .await
        .unwrap();

    // Update `plot.png` to v2, mention it in Turn 2, and import Turn 2 version (v2).
    let v2 = b"\x89PNG\r\n\x1a\nplot-v2";
    std::fs::write(&plot, v2).unwrap();
    write_lines(&lb, thread, &make_turn_lines(&me, t2, "Turn 2 [plot](./plot.png)")).await;
    import_artifact(&lb, thread, &plot, Some("plot.png"), Some(t2), ConflictPolicy::NewSnapshot)
        .await
        .unwrap();

    // Pass `cwd = None` so `scan_thread_artifacts` must use `buffer.latest_session()`.
    let buf = read(&lb, thread).await.unwrap();
    let candidates = scan_thread_artifacts(&buf, None);
    assert_eq!(candidates.len(), 1, "{candidates:#?}");
    let c = &candidates[0];
    assert_eq!(c.local_path, plot);
    assert_eq!(c.turn, t2, "should keep the most recent turn");
    assert!(c.is_embed, "should preserve embed flag from earlier turn");
    assert!(c.already_imported);
    assert!(
        !c.updated_since_import,
        "already imported v2 in turn 2 must NOT be flagged updated_since_import"
    );
    assert!(!c.recommended());
}

#[tokio::test]
async fn cas_detects_human_edit_in_lockbook_and_respects_conflict_policy() {
    let tmp = TempDir::new("cas-conflict");
    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("spec.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };

    let t1 = Uuid::new_v4();
    let t2 = Uuid::new_v4();
    write_lines(&lb, thread, &make_turn_lines(&me, t1, "turn 1")).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t2, "turn 2")).await;

    let report = tmp.path().join("summary.md");
    let v1 = b"# Summary\n\nAgent v1\n";
    std::fs::write(&report, v1).unwrap();

    let created = import_artifact(
        &lb,
        thread,
        &report,
        Some("summary.md"),
        Some(t1),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    let original_id = created.file_id();

    // Simulate a human editing the file directly inside Lockbook between turns!
    let human_bytes = b"# Summary\n\nHuman edited this carefully in Lockbook!\n";
    lb.write_document(original_id, human_bytes).await.unwrap();

    // Agent edits local file on disk in turn 2.
    let agent_v2 = b"# Summary\n\nAgent v2 overwrite attempt\n";
    std::fs::write(&report, agent_v2).unwrap();

    // Policy 1: `ReturnConflict` refuses to clobber and reports the conflict cleanly.
    let conflict = import_artifact(
        &lb,
        thread,
        &report,
        Some("summary.md"),
        Some(t2),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    match conflict {
        ImportOutcome::HumanEditConflict {
            file_id,
            expected_sha256,
            current_sha256,
            ..
        } => {
            assert_eq!(file_id, original_id);
            assert_eq!(expected_sha256, sha256_hex(v1));
            assert_eq!(current_sha256, sha256_hex(human_bytes));
        }
        other => panic!("expected HumanEditConflict, got {other:?}"),
    }
    // Human edits are completely intact, and no extra `Body::Artifact` line was written.
    assert_eq!(lb.read_document(original_id).await.unwrap(), human_bytes);
    assert_eq!(read(&lb, thread).await.unwrap().artifacts().len(), 1);

    // Policy 2: `NewSnapshot` preserves the human-edited file untouched and creates a sibling file.
    let snapshot = import_artifact(
        &lb,
        thread,
        &report,
        Some("summary.md"),
        Some(t2),
        ConflictPolicy::NewSnapshot,
    )
    .await
    .unwrap();
    match snapshot {
        ImportOutcome::CreatedConflictSnapshot {
            file_id: new_id,
            previous_file_id,
            vault_path,
            sha256,
            ..
        } => {
            assert_eq!(previous_file_id, original_id);
            assert_ne!(new_id, original_id);
            assert_eq!(sha256, sha256_hex(agent_v2));
            assert!(vault_path.contains("summary_2.md"), "{vault_path}");
            assert_eq!(lb.read_document(new_id).await.unwrap(), agent_v2);
        }
        other => panic!("expected CreatedConflictSnapshot, got {other:?}"),
    }
    // Original human-edited file is STILL completely intact!
    assert_eq!(lb.read_document(original_id).await.unwrap(), human_bytes);
}

#[tokio::test]
async fn import_selected_artifacts_imports_batch_without_stopping_on_missing_file() {
    let tmp = TempDir::new("batch");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let img_a = repo.join("a.png");
    let img_b = repo.join("b.png");
    std::fs::write(&img_a, b"\x89PNG\r\n\x1a\naaa").unwrap();
    std::fs::write(&img_b, b"\x89PNG\r\n\x1a\nbbb").unwrap();

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("batch.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };
    let turn = Uuid::new_v4();
    let missing_path = format!("/tmp/missing-batch-{}.png", Uuid::new_v4());
    let prose = format!("![a](a.png) ![missing]({missing_path}) ![b](b.png)");
    write_lines(&lb, thread, &make_turn_lines(&me, turn, &prose)).await;

    let buf = read(&lb, thread).await.unwrap();
    let candidates = scan_thread_artifacts(&buf, Some(&repo));
    assert_eq!(candidates.len(), 3);

    let results =
        import_selected_artifacts(&lb, thread, &candidates, ConflictPolicy::NewSnapshot).await;
    assert_eq!(results.len(), 3);
    assert!(matches!(results[0].1, Ok(ImportOutcome::Created { .. })));
    assert!(results[1].1.is_err());
    assert!(matches!(results[2].1, Ok(ImportOutcome::Created { .. })));

    let after = read(&lb, thread).await.unwrap();
    assert_eq!(after.artifacts().len(), 2);
}

#[tokio::test]
async fn host_end_of_turn_auto_attaches_inline_image_embeds_without_mutating_prose() {
    let python = Command::new("python3").arg("--version").output();
    if !python.is_ok_and(|o| o.status.success()) {
        eprintln!("skipped: fake_claude.py needs python3");
        return;
    }

    let tmp = TempDir::new("host-auto-attach");
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();

    let png_bytes = b"\x89PNG\r\n\x1a\ninline-auto-attached-image";
    let small_img = dir.join("preview.png");
    std::fs::write(&small_img, png_bytes).unwrap();

    // Also create an oversized image (> 10 MiB) that must NOT be auto-attached.
    let huge_img = dir.join("huge.png");
    let f = std::fs::File::create(&huge_img).unwrap();
    f.set_len(DEFAULT_AUTO_ATTACH_MAX_BYTES + 1).unwrap();
    drop(f);

    // Also create a non-image file linked with `[...](...)` that must NOT be auto-attached.
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, b"plain text").unwrap();

    let mut opts = Options::new(dir.clone());
    assert!(opts.auto_attach_embeds, "auto_attach_embeds should default to true");
    assert!(!opts.capture_git_checkpoint, "capture_git_checkpoint should default to false");
    opts.claude = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.device = "mac".into();
    opts.sessions = std::env::temp_dir().join("fake-claude-sessions/projects");

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("visual.thread").await.unwrap().id;

    // `fake_claude.py` echoes our prompt inside `Item::Said`, triggering end-of-turn capture.
    let prompt = "Here is ![preview](preview.png), ![huge](huge.png), and [notes](notes.txt)";
    let outcome = send(&lb, thread, prompt, &opts, |_| {}, pending()).await.unwrap();
    assert_eq!(outcome, Outcome::Done);

    let buf = read(&lb, thread).await.unwrap();
    // Agent prose is untouched!
    let said: Vec<&str> = buf
        .lines()
        .filter_map(|l| match &l.body {
            Body::Item { item: Item::Said { text, .. }, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(said, vec![format!("heard 0 earlier: {prompt}")]);

    // Only `preview.png` was auto-attached as a `Body::Artifact`!
    let arts = buf.artifacts();
    assert_eq!(arts.len(), 1, "{arts:#?}");
    assert_eq!(arts[0].rel_path, Some("preview.png"));
    assert_eq!(arts[0].sha256, Some(sha256_hex(png_bytes).as_str()));
    assert_eq!(arts[0].turn, Some(buf.turns()[0].id));
    assert_eq!(lb.read_document(arts[0].file_id).await.unwrap(), png_bytes);
}

#[tokio::test]
async fn host_auto_attach_respects_disabled_flag_and_captures_git_checkpoint_when_enabled() {
    let python = Command::new("python3").arg("--version").output();
    if !python.is_ok_and(|o| o.status.success()) {
        eprintln!("skipped: fake_claude.py needs python3");
        return;
    }

    let tmp = TempDir::new("host-checkpoint");
    let origin = tmp.path().join("origin.git");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "--initial-branch=main"]);
    git(tmp.path(), &["clone", origin.to_str().unwrap(), repo.to_str().unwrap()]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "# hi\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    git(&repo, &["push", "-u", "origin", "main"]);

    std::fs::write(repo.join("preview.png"), b"\x89PNG\r\n\x1a\nimg").unwrap();

    let mut opts = Options::new(repo.clone());
    opts.auto_attach_embeds = false;
    opts.capture_git_checkpoint = true;
    opts.claude = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.device = "mac".into();
    opts.sessions = std::env::temp_dir().join("fake-claude-sessions/projects");

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("checkpoint.thread").await.unwrap().id;
    let outcome = send(&lb, thread, "see ![preview](preview.png)", &opts, |_| {}, pending())
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Done);

    let buf = read(&lb, thread).await.unwrap();
    let arts = buf.artifacts();
    // Embed was NOT auto-attached because `auto_attach_embeds = false`, while the rolling handoff
    // bundle artifact WAS captured because `capture_git_checkpoint = true` and the repo is dirty.
    assert_eq!(arts.len(), 1, "{arts:#?}");
    assert_eq!(arts[0].path, lb_thread::HANDOFF_BUNDLE_ARTIFACT_NAME);
    let raw = lb.read_document(arts[0].file_id).await.unwrap();
    let parsed = lb_thread::HandoffBundle::from_json_bytes(&raw).unwrap();
    assert_eq!(parsed.manifest.branch.as_deref(), Some("main"));
    assert!(parsed.manifest.dirty);
}

#[tokio::test]
async fn v3_in_place_update_pins_monotonic_history_versions_on_same_file_id() {
    let tmp = TempDir::new("v3-pin");
    // Isolated in-memory server with a dev account so `*-testv3.*` creates real Meta::V3 docs.
    let server = test_utils::lockbook_server_lib::in_process::InMemoryServer::in_memory();
    let lb = lb_rs::Lb::in_memory(
        test_config(),
        server,
        lb_rs::io::docs::AsyncDocs::in_memory(),
    )
    .await
    .unwrap();
    lb.create_account("travis", "http://127.0.0.1:1", false)
        .await
        .unwrap();

    let thread = lb.create_at_path("v3.thread").await.unwrap().id;
    let me = Me { by: "travis".into(), device: "mac".into() };
    let t1 = Uuid::new_v4();
    let t2 = Uuid::new_v4();
    write_lines(&lb, thread, &make_turn_lines(&me, t1, "turn 1")).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t2, "turn 2")).await;

    let spec = tmp.path().join("plan-testv3.md");
    std::fs::write(&spec, "# Plan v1\n").unwrap();
    let first = import_artifact(
        &lb,
        thread,
        &spec,
        Some("plan-testv3.md"),
        Some(t1),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    let (file_id, v1) = match first {
        ImportOutcome::Created { file_id, version, .. } => (file_id, version),
        other => panic!("expected Created, got {other:?}"),
    };
    assert!(lb.is_v3(file_id).await.unwrap(), "expected Meta::V3 document");
    assert_eq!(v1, Some(1));

    // Edit in place on turn 2: CAS succeeds, overwrites same `file_id`, increments v3 version to 2.
    std::fs::write(&spec, "# Plan v2\n\nMore detail.\n").unwrap();
    let second = import_artifact(
        &lb,
        thread,
        &spec,
        Some("plan-testv3.md"),
        Some(t2),
        ConflictPolicy::ReturnConflict,
    )
    .await
    .unwrap();
    match second {
        ImportOutcome::UpdatedInPlace { file_id: id2, version, .. } => {
            assert_eq!(id2, file_id);
            assert_eq!(version, Some(2));
        }
        other => panic!("expected UpdatedInPlace, got {other:?}"),
    }

    let history = lb.doc_history(file_id).await.unwrap();
    let seqs: Vec<u64> = history.entries.iter().map(|e| e.entry.seq).collect();
    assert_eq!(seqs, vec![1, 2]);
    assert_eq!(lb.read_document(file_id).await.unwrap(), b"# Plan v2\n\nMore detail.\n");

    let buf = read(&lb, thread).await.unwrap();
    let arts = buf.artifacts();
    assert_eq!(arts.len(), 2);
    assert_eq!(arts[0].version, Some(1));
    assert_eq!(arts[1].version, Some(2));
}

#[tokio::test]
async fn native_attachments_folder_and_scanner_ignore_code_fences_and_rewound_turns() {
    let tmp = TempDir::new("native-att-scan");
    let dir = tmp.path().join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    let real_img = dir.join("my chart.png");
    let fenced_img = dir.join("fenced.png");
    let rewound_img = dir.join("rewound.png");
    std::fs::write(&real_img, b"\x89PNG\r\n\x1a\nreal").unwrap();
    std::fs::write(&fenced_img, b"\x89PNG\r\n\x1a\nfenced").unwrap();
    std::fs::write(&rewound_img, b"\x89PNG\r\n\x1a\nrewound").unwrap();

    let lb = test_core_with_attachments().await;
    let thread = lb.create_at_path("native.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };

    let t1 = Uuid::new_v4();
    let t2 = Uuid::new_v4();
    let prose1 = concat!(
        "See ![chart](<my chart.png>) and inline `![nope](fenced.png)`.\n",
        "```\n![nope2](fenced.png)\n```\n",
    );
    write_lines(&lb, thread, &make_turn_lines(&me, t1, prose1)).await;
    write_lines(&lb, thread, &make_turn_lines(&me, t2, "![old](rewound.png)")).await;
    // Rewind `t2` so its links are excluded by the scanner.
    write_lines(&lb, thread, &[me.line(Body::Rewind { turn: t2 })]).await;

    let buf = read(&lb, thread).await.unwrap();
    let candidates = scan_thread_artifacts(&buf, Some(&dir));
    assert_eq!(candidates.len(), 1, "{candidates:#?}");
    assert_eq!(candidates[0].rel_path.as_deref(), Some("my chart.png"));
    assert!(candidates[0].is_embed);

    // Import into native attachments folder (`attachments_folders = true`).
    let first = import_artifact(
        &lb,
        thread,
        &candidates[0].local_path,
        candidates[0].rel_path.as_deref(),
        Some(t1),
        ConflictPolicy::NewSnapshot,
    )
    .await
    .unwrap();
    let att_folder = lb
        .get_attachments_folder(&thread)
        .await
        .unwrap()
        .expect("native attachments folder should be created");
    let created_file = lb.get_file_by_id(first.file_id()).await.unwrap();
    assert_eq!(created_file.parent, att_folder.id);
    assert_eq!(created_file.name, "my chart.png");
}

#[tokio::test]
async fn vault_conflict_detection_flags_human_edited_vault_documents() {
    let tmp = TempDir::new("vault-conflict");
    let dir = tmp.path().join("ws");
    std::fs::create_dir_all(&dir).unwrap();

    let report = dir.join("summary.md");
    let v1 = b"# Summary\n\nAgent v1\n";
    std::fs::write(&report, v1).unwrap();

    let untouched = dir.join("untouched.md");
    let untouched_v1 = b"# Untouched\n";
    std::fs::write(&untouched, untouched_v1).unwrap();

    let lb = test_core_with_account().await;
    let thread = lb.create_at_path("conflict-scan.thread").await.unwrap().id;
    let me = Me { by: lb.get_account().unwrap().username.clone(), device: "mac".into() };
    let turn = Uuid::new_v4();
    write_lines(
        &lb,
        thread,
        &make_turn_lines(&me, turn, "See [summary](summary.md) and [untouched](untouched.md)."),
    )
    .await;

    // Before import: neither candidate has a vault conflict.
    let buf = read(&lb, thread).await.unwrap();
    let initial = scan_thread_artifacts_with_vault(&lb, &buf, Some(&dir)).await;
    assert_eq!(initial.len(), 2);
    assert!(initial.iter().all(|c| !c.vault_conflict && c.existing_file_id.is_none()));

    // Import both files.
    let imported_summary = import_artifact(
        &lb,
        thread,
        &report,
        Some("summary.md"),
        Some(turn),
        ConflictPolicy::NewSnapshot,
    )
    .await
    .unwrap();
    let summary_id = imported_summary.file_id();
    let imported_untouched = import_artifact(
        &lb,
        thread,
        &untouched,
        Some("untouched.md"),
        Some(turn),
        ConflictPolicy::NewSnapshot,
    )
    .await
    .unwrap();
    let untouched_id = imported_untouched.file_id();

    // After import, vault untouched: `vault_conflict == false` even after local disk edit.
    std::fs::write(&report, b"# Summary\n\nAgent v2\n").unwrap();
    let buf = read(&lb, thread).await.unwrap();
    let after_local_edit = scan_thread_artifacts_with_vault(&lb, &buf, Some(&dir)).await;
    let summary_c = after_local_edit
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("summary.md"))
        .unwrap();
    assert_eq!(summary_c.existing_file_id, Some(summary_id));
    assert_eq!(summary_c.recorded_sha256.as_deref(), Some(sha256_hex(v1).as_str()));
    assert!(summary_c.updated_since_import);
    assert!(!summary_c.vault_conflict, "untouched vault file must not be flagged as conflict");

    // Human edits `summary.md` directly inside Lockbook.
    let human_edit = b"# Summary\n\nHuman edited this in Lockbook!\n";
    lb.write_document(summary_id, human_edit).await.unwrap();

    // Sync `scan_thread_artifacts` remains backwards-compatible and leaves `vault_conflict == false`.
    let mut sync_candidates = scan_thread_artifacts(&buf, Some(&dir));
    assert!(sync_candidates.iter().all(|c| !c.vault_conflict));

    // `populate_vault_conflicts` sets `vault_conflict == true` for `summary.md` and `false` for `untouched.md`.
    populate_vault_conflicts(&lb, &mut sync_candidates).await;
    let populated_summary = sync_candidates
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("summary.md"))
        .unwrap();
    let populated_untouched = sync_candidates
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("untouched.md"))
        .unwrap();
    assert!(populated_summary.vault_conflict);
    assert!(!populated_untouched.vault_conflict);
    assert_eq!(populated_untouched.existing_file_id, Some(untouched_id));

    // `scan_thread_artifacts_with_vault` produces the exact same result.
    let with_vault = scan_thread_artifacts_with_vault(&lb, &buf, Some(&dir)).await;
    assert_eq!(with_vault, sync_candidates);

    // If the local file on disk converges to the exact human-edited vault bytes, there is no conflict.
    std::fs::write(&report, human_edit).unwrap();
    let converged = scan_thread_artifacts_with_vault(&lb, &buf, Some(&dir)).await;
    let converged_summary = converged
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("summary.md"))
        .unwrap();
    assert!(!converged_summary.vault_conflict, "converged bytes should not report a conflict");

    // If the vault file is deleted, re-importing creates a new file cleanly (not a conflict).
    std::fs::write(&report, b"# Summary\n\nAgent v3\n").unwrap();
    lb.delete(&summary_id).await.unwrap();
    let after_delete = scan_thread_artifacts_with_vault(&lb, &buf, Some(&dir)).await;
    let deleted_summary = after_delete
        .iter()
        .find(|c| c.rel_path.as_deref() == Some("summary.md"))
        .unwrap();
    assert!(!deleted_summary.vault_conflict, "deleted vault file must not report a conflict");
}
