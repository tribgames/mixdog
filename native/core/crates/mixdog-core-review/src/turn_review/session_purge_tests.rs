//! Focused tests for safe per-session checkpoint purge (`TurnReviewApi::purge_session_checkpoints`),
//! durable shadow ownership tracking, restart survival, retained sibling undo, legacy protection,
//! idempotence, and fail-closed error paths.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: real directories and a real git")]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ChangesRead;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_api::turn_review::UndoRootIdentity;
use mixdog_protocol::TurnReviewErrorCode;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

use super::recovery::RecoveryIntentRecord;
use super::recovery::recovery_blobs_dir;
use super::recovery::recovery_intent_path;
use super::recovery::recovery_intents_dir;
use super::service::TurnReview;
use super::shadow::SHADOW_OWNERSHIP_FILE;
use super::shadow::shadow_session_key;
use super::store::session_hash;
use super::testing::forgotten;
use super::testing::review_at;
use super::tests::copy_tree;
use super::tests::plain;
use super::tests::seeded_git_repo_template;
use super::tests::tree_listing;
use super::undo_to_point::manifest::MANIFEST_VERSION;
use super::undo_to_point::manifest::UndoManifest;
use super::undo_to_point::manifest::encode_manifest;
use super::undo_to_point::manifest::manifest_path;
use super::undo_to_point::manifest::operation_dir;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn shadow_dirs(data: &Path) -> Vec<PathBuf> {
    let root = data.join("turn-worktree-snapshots-v1");
    if !root.exists() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).collect();
    out.sort();
    out
}

fn git_in_shadow(shadow_dir: &Path, args: &[&str]) -> std::process::Output {
    mixdog_scm::git_launch::std_command().args(["-c", "core.bare=true", "--git-dir"]).arg(shadow_dir).args(args).current_dir(shadow_dir).output().unwrap()
}

async fn wait_session_start_recovery(review: &TurnReview, session_id: &str) {
    let rx = review
        .inner
        .tracker_of(session_id)
        .and_then(|t| t.start_recovery())
        .and_then(|sr| sr.background_done.lock().unwrap_or_else(|e| e.into_inner()).clone());
    if let Some(mut rx) = rx {
        let _ = rx.wait_for(|done| *done).await;
    }
}

fn tool_edit(ws: &Path, rel: &str, before: &[u8], after: &[u8]) -> CallChange {
    CallChange { path: plain(&ws.join(rel)), new_path: None, before: ReviewContent::bytes(before.to_vec()), after: ReviewContent::bytes(after.to_vec()) }
}

fn read_manifest_json(shadow_dir: &Path) -> Value {
    let bytes = std::fs::read(shadow_dir.join(SHADOW_OWNERSHIP_FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Sole tracked owner purge after a restart reclaims the session's snapshot index, change records,
/// baselines, and the entire shadow directory while leaving raw recovery blobs to their existing
/// lifecycle, leaving project files and user `.git` untouched, and staying idempotent on repeat calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_sole_owner_reclaims_private_disk_and_shadow_after_restart_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-sole-a-shell", true, &[("a.txt", b"one\n"), ("shell.txt", b"orig\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let git_before = tree_listing(&ws.join(".git"));

    let review = review_at(&data);
    let dirty_before = b"dirty-start-sole\n";
    let outside_before = b"outside-before-sole\n";
    std::fs::write(ws.join("shell.txt"), dirty_before).unwrap();
    std::fs::write(base.join("outside.txt"), outside_before).unwrap();
    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    wait_session_start_recovery(&review, "s1").await;

    std::fs::write(ws.join("a.txt"), b"two\n").unwrap();
    std::fs::write(ws.join("shell.txt"), b"dirty-end-sole\n").unwrap();
    std::fs::write(ws.join("private-s1.bin"), vec![b'x'; 64 * 1024]).unwrap();
    std::fs::write(base.join("outside.txt"), b"outside-after-sole\n").unwrap();
    // Include one edit outside the Git root because session baselines only store files not covered
    // by a Git baseline tree.
    review
        .record_tool_changes(
            "s1",
            &ws_text,
            vec![tool_edit(&ws, "a.txt", b"one\n", b"two\n"), tool_edit(&base, "outside.txt", outside_before, b"outside-after-sole\n")],
        )
        .await;
    assert!(review.complete_turn("s1", Some(&token)).await);
    wait_session_start_recovery(&review, "s1").await;
    review.inner.baselines.settle().await;

    let store_root = data.join("turn-snapshots");
    let h1 = session_hash("s1");
    let blob_sha = sha256_hex(dirty_before);
    let baseline_blob_sha = sha256_hex(outside_before);
    assert!(store_root.join(format!("{h1}.json")).is_file());
    assert!(store_root.join("changes").join(format!("{h1}.jsonl")).is_file());
    assert!(store_root.join("baselines").join(format!("{h1}.json")).is_file());
    assert!(store_root.join("baselines").join(&h1).join(&baseline_blob_sha).is_file());
    assert!(recovery_blobs_dir(&store_root).join(&blob_sha).is_file());
    let shadows = shadow_dirs(&data);
    assert_eq!(shadows.len(), 1);
    let manifest = read_manifest_json(&shadows[0]);
    assert_eq!(manifest["trackedFromCreation"], Value::Bool(true));
    assert_eq!(manifest["legacyTainted"], Value::Bool(false));
    assert!(manifest["sessions"].get(shadow_session_key("s1")).is_some());

    // Restart from disk only and purge `s1`.
    drop(review);
    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("s1").await.unwrap();

    assert!(!store_root.join(format!("{h1}.json")).exists());
    assert!(!store_root.join("changes").join(format!("{h1}.jsonl")).exists());
    assert!(!store_root.join("cleared").join(format!("{h1}.json")).exists());
    assert!(!store_root.join("baselines").join(format!("{h1}.json")).exists());
    assert!(!store_root.join("baselines").join(&h1).exists());
    assert!(recovery_blobs_dir(&store_root).join(&blob_sha).is_file(), "automatic purge must leave raw recovery blobs to their existing lifecycle");
    assert!(shadow_dirs(&data).is_empty(), "sole tracked owner shadow directory must be removed");

    let usage = restarted.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(!usage.exists && usage.bytes == 0 && !usage.busy);
    assert_eq!(tree_listing(&ws.join(".git")), git_before, "user .git must remain untouched");
    assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"two\n");
    assert_eq!(std::fs::read(ws.join("shell.txt")).unwrap(), b"dirty-end-sole\n");
    assert_eq!(std::fs::read(base.join("outside.txt")).unwrap(), b"outside-after-sole\n");

    // Repeat purge and unknown-session purge are idempotent no-ops creating no tombstones.
    restarted.purge_session_checkpoints("s1").await.unwrap();
    restarted.purge_session_checkpoints("never-existed").await.unwrap();
    assert!(!store_root.join("cleared").join(format!("{h1}.json")).exists());
    assert!(!store_root.join("baselines").join(format!("{h1}.json")).exists());

    // A later session can cleanly initialize a fresh tracked shadow store.
    let token2 = restarted.begin_turn(&ws_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    assert!(restarted.complete_turn("s2", Some(&token2)).await);
    assert_eq!(shadow_dirs(&data).len(), 1);
}

/// Purging one session on a shared checkout deletes only its private store/baseline data and
/// ownership entry without deleting or force-pruning the shared shadow store and without running
/// global recovery blob GC; the retained sibling still completes review and undo across restart,
/// and purging the last owner later removes the shadow directory cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_shared_checkout_preserves_sibling_undo_recovery_and_reclaims_when_last_owner_purged() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(
        &seeded_git_repo_template("purge-shared-ab", true, &[("a.txt", b"base-a\n"), ("b.txt", b"base-b\n"), ("sa.txt", b"sa0\n"), ("sb.txt", b"sb0\n")])
            .join("repo"),
        &ws,
    );
    let ws_text = plain(&ws);
    let git_before = tree_listing(&ws.join(".git"));

    // Separate file recovery record outside turn-snapshots must never be touched.
    let separate_recovery = data.join("editor-recovery").join("keep.json");
    std::fs::create_dir_all(separate_recovery.parent().unwrap()).unwrap();
    std::fs::write(&separate_recovery, b"{\"keep\":true}").unwrap();

    let review = review_at(&data);

    // Session s1: tool edit on a.txt + shell edit on dirty sa.txt + untracked file.
    let sa_before = b"sa-before-s1\n";
    std::fs::write(ws.join("sa.txt"), sa_before).unwrap();
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    wait_session_start_recovery(&review, "s1").await;
    std::fs::write(ws.join("a.txt"), b"s1-a\n").unwrap();
    std::fs::write(ws.join("sa.txt"), b"sa-after-s1\n").unwrap();
    std::fs::write(ws.join("s1-untracked.bin"), vec![b'1'; 32 * 1024]).unwrap();
    review.record_tool_changes("s1", &ws_text, vec![tool_edit(&ws, "a.txt", b"base-a\n", b"s1-a\n")]).await;
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;

    // Session s2: tool edit on b.txt + shell edit on dirty sb.txt.
    let sb_before = b"sb-before-s2\n";
    std::fs::write(ws.join("sb.txt"), sb_before).unwrap();
    let t2 = review.begin_turn(&ws_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    wait_session_start_recovery(&review, "s2").await;
    std::fs::write(ws.join("b.txt"), b"s2-b\n").unwrap();
    std::fs::write(ws.join("sb.txt"), b"sb-after-s2\n").unwrap();
    review.record_tool_changes("s2", &ws_text, vec![tool_edit(&ws, "b.txt", b"base-b\n", b"s2-b\n")]).await;
    assert!(review.complete_turn("s2", Some(&t2)).await);
    wait_session_start_recovery(&review, "s2").await;
    review.inner.baselines.settle().await;

    let store_root = data.join("turn-snapshots");
    let h1 = session_hash("s1");
    let h2 = session_hash("s2");
    let sha_a = sha256_hex(sa_before);
    let sha_b = sha256_hex(sb_before);
    assert!(recovery_blobs_dir(&store_root).join(&sha_a).is_file());
    assert!(recovery_blobs_dir(&store_root).join(&sha_b).is_file());
    let shadows = shadow_dirs(&data);
    assert_eq!(shadows.len(), 1);
    let shadow_dir = shadows[0].clone();

    // Restart and purge only `s1`.
    drop(review);
    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("s1").await.unwrap();

    // s1's private store/baseline assets are gone; raw recovery blobs and s2's records remain intact.
    assert!(!store_root.join(format!("{h1}.json")).exists());
    assert!(!store_root.join("changes").join(format!("{h1}.jsonl")).exists());
    assert!(!store_root.join("baselines").join(format!("{h1}.json")).exists());
    assert!(recovery_blobs_dir(&store_root).join(&sha_a).is_file(), "automatic purge must not run global recovery blob GC");

    assert!(store_root.join(format!("{h2}.json")).is_file());
    assert!(store_root.join("changes").join(format!("{h2}.jsonl")).is_file());
    assert!(recovery_blobs_dir(&store_root).join(&sha_b).is_file());

    // Shared shadow store stays intact; s1 ownership released, s2 kept, cached shadow index cleared.
    assert!(shadow_dir.is_dir());
    assert!(!shadow_dir.join("index").exists(), "cached shadow index should be cleared so stale blobs are not pinned");
    let manifest = read_manifest_json(&shadow_dir);
    assert_eq!(manifest["trackedFromCreation"], Value::Bool(true));
    assert_eq!(manifest["legacyTainted"], Value::Bool(false));
    assert!(manifest["sessions"].get(shadow_session_key("s1")).is_none());
    assert!(manifest["sessions"].get(shadow_session_key("s2")).is_some());

    // Retained sibling `s2` still reads session review and undoes both tool and shell changes.
    let session_diff = restarted.session_review_diff(&ws_text, "s2").await;
    assert_eq!(session_diff["supported"], Value::Bool(true));
    let listed = restarted.turn_changes("s2", ChangesRead { checkpoint_id: "cp2".into(), patch: false, file: None }).await.unwrap();
    let rev = listed["revision"].as_f64().unwrap();
    restarted.revert_turn_changes("s2", "cp2", None, rev).await.unwrap();
    assert_eq!(std::fs::read(ws.join("b.txt")).unwrap(), b"base-b\n");
    assert_eq!(std::fs::read(ws.join("sb.txt")).unwrap(), sb_before);
    assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"s1-a\n");
    assert_eq!(std::fs::read(&separate_recovery).unwrap(), b"{\"keep\":true}");
    assert_eq!(tree_listing(&ws.join(".git")), git_before);

    // After another restart, purging the last remaining owner `s2` removes the shadow directory.
    drop(restarted);
    let restarted2 = review_at(&data);
    restarted2.purge_session_checkpoints("s2").await.unwrap();
    assert!(shadow_dirs(&data).is_empty(), "shadow directory must be removed once the last tracked owner is purged");
    assert!(recovery_blobs_dir(&store_root).join(&sha_b).is_file(), "automatic purge must not run global recovery blob GC");
    assert_eq!(std::fs::read(&separate_recovery).unwrap(), b"{\"keep\":true}");
    assert_eq!(tree_listing(&ws.join(".git")), git_before);
}

/// Legacy shadow stores (without a creation-time ownership manifest) and downgrade-style unpinned
/// surviving records are never deleted or force-pruned even when TTL-limited metadata is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_preserves_legacy_unverified_shadow_store_and_does_not_force_prune() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    // 1. Seed a turn, then turn its shadow dir into a pre-existing legacy store with expired TTL metadata.
    let review = review_at(&data);
    std::fs::write(ws.join("legacy-only.txt"), b"legacy-payload\n").unwrap();
    let t_legacy = review.begin_turn(&ws_text, "s-legacy", TurnOpen { checkpoint_id: "cp-legacy".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"legacy-edit\n").unwrap();
    review.record_tool_changes("s-legacy", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"legacy-edit\n")]).await;
    assert!(review.complete_turn("s-legacy", Some(&t_legacy)).await);
    wait_session_start_recovery(&review, "s-legacy").await;

    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    let legacy_record: Value =
        serde_json::from_slice(&std::fs::read(data.join("turn-snapshots").join(format!("{}.json", session_hash("s-legacy")))).unwrap()).unwrap();
    let legacy_tree = legacy_record["turns"][0]["baselineTree"].as_str().unwrap().to_owned();

    // Remove the ownership manifest and TTL-limited metadata to simulate a legacy store after 7/30d.
    std::fs::remove_file(shadow_dir.join(SHADOW_OWNERSHIP_FILE)).unwrap();
    std::fs::remove_file(data.join("turn-snapshots").join(format!("{}.json", session_hash("s-legacy")))).unwrap();
    std::fs::remove_file(data.join("turn-snapshots").join("changes").join(format!("{}.jsonl", session_hash("s-legacy")))).unwrap();
    drop(review);

    // 2. A new session captures into the legacy shadow dir and is then purged.
    let restarted = review_at(&data);
    let t_new = restarted.begin_turn(&ws_text, "s-new", TurnOpen { checkpoint_id: "cp-new".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"new-edit\n").unwrap();
    restarted.record_tool_changes("s-new", &ws_text, vec![tool_edit(&ws, "a.txt", b"legacy-edit\n", b"new-edit\n")]).await;
    assert!(restarted.complete_turn("s-new", Some(&t_new)).await);
    wait_session_start_recovery(&restarted, "s-new").await;

    let before_purge = read_manifest_json(&shadow_dir);
    assert_eq!(before_purge["trackedFromCreation"], Value::Bool(false));
    assert_eq!(before_purge["legacyTainted"], Value::Bool(true));

    restarted.purge_session_checkpoints("s-new").await.unwrap();

    // Shadow directory and legacy tree object must survive intact (no clear, no force-prune).
    assert!(shadow_dir.is_dir(), "legacy shadow store must not be deleted");
    let cat = git_in_shadow(&shadow_dir, &["cat-file", "-t", &legacy_tree]);
    assert!(cat.status.success() && String::from_utf8_lossy(&cat.stdout).trim() == "tree", "legacy tree object must not be force-pruned");
    let after_purge = read_manifest_json(&shadow_dir);
    assert_eq!(after_purge["trackedFromCreation"], Value::Bool(false));
    assert_eq!(after_purge["legacyTainted"], Value::Bool(true));
    assert!(after_purge["sessions"].get(shadow_session_key("s-new")).is_none());

    // Purging an untracked legacy id also succeeds without deleting the legacy shadow store.
    restarted.purge_session_checkpoints("s-legacy").await.unwrap();
    assert!(shadow_dir.is_dir());
    let cat2 = git_in_shadow(&shadow_dir, &["cat-file", "-t", &legacy_tree]);
    assert!(cat2.status.success());

    // 3. Defense in depth: on a fresh tracked shadow store, if an unattributed surviving store
    // record still references a live tree in that shadow store, purging the sole tracked owner
    // taints the store and refuses full directory deletion.
    let (ws2, data2) = (base.join("ws2"), base.join("data2"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws2);
    let ws2_text = plain(&ws2);
    let rev2 = review_at(&data2);
    let t_only = rev2.begin_turn(&ws2_text, "s-only", TurnOpen { checkpoint_id: "cp-only".into() }).await.unwrap();
    std::fs::write(ws2.join("a.txt"), b"edited\n").unwrap();
    rev2.record_tool_changes("s-only", &ws2_text, vec![tool_edit(&ws2, "a.txt", b"one\n", b"edited\n")]).await;
    assert!(rev2.complete_turn("s-only", Some(&t_only)).await);
    wait_session_start_recovery(&rev2, "s-only").await;

    let shadow2 = shadow_dirs(&data2).pop().unwrap();
    let rec_bytes = std::fs::read(data2.join("turn-snapshots").join(format!("{}.json", session_hash("s-only")))).unwrap();
    // Plant a surviving record for an untracked sibling referencing the same live baseline tree.
    let mut foreign: Value = serde_json::from_slice(&rec_bytes).unwrap();
    foreign["sessionId"] = Value::String("s-downgrade".into());
    std::fs::write(data2.join("turn-snapshots").join(format!("{}.json", session_hash("s-downgrade"))), serde_json::to_vec(&foreign).unwrap()).unwrap();

    rev2.purge_session_checkpoints("s-only").await.unwrap();
    assert!(shadow2.is_dir(), "tracked store with live unpinned surviving record must not be deleted");
    let manifest2 = read_manifest_json(&shadow2);
    assert_eq!(manifest2["legacyTainted"], Value::Bool(true));
}

/// Durable shadow ownership survives 7/30-day TTL metadata expiry and deleted checkouts, so
/// auto-deletion after 37+ days still reclaims the sole owner's shadow directory cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_works_after_ttl_metadata_expired_and_when_checkout_was_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-ttl-gone", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let outside_before = b"outside-before-ttl\n";
    std::fs::write(base.join("outside.txt"), outside_before).unwrap();
    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"two\n").unwrap();
    std::fs::write(base.join("outside.txt"), b"outside-after-ttl\n").unwrap();
    review
        .record_tool_changes(
            "s1",
            &ws_text,
            vec![tool_edit(&ws, "a.txt", b"one\n", b"two\n"), tool_edit(&base, "outside.txt", outside_before, b"outside-after-ttl\n")],
        )
        .await;
    assert!(review.complete_turn("s1", Some(&token)).await);
    wait_session_start_recovery(&review, "s1").await;
    review.inner.baselines.settle().await;
    drop(review);

    // Simulate TTL expiry of all turn-snapshots metadata (including baselines) AND removal of the original checkout.
    let h1 = session_hash("s1");
    let store_root = data.join("turn-snapshots");
    std::fs::remove_file(store_root.join(format!("{h1}.json"))).unwrap();
    std::fs::remove_file(store_root.join("changes").join(format!("{h1}.jsonl"))).unwrap();
    std::fs::remove_file(store_root.join("baselines").join(format!("{h1}.json"))).unwrap();
    std::fs::remove_dir_all(store_root.join("baselines").join(&h1)).unwrap();
    std::fs::rename(&ws, base.join("ws-gone")).unwrap();
    assert_eq!(shadow_dirs(&data).len(), 1);

    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow_dirs(&data).is_empty(), "sole owner shadow dir must be reclaimed even after metadata TTL expiry and checkout deletion");
}

/// Validation, active turn, sibling busy, pending undo-ops, corrupt undo/recovery manifests, and
/// corrupt shadow ownership metadata all fail closed with retryable errors without losing data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_rejects_invalid_id_active_turn_sibling_busy_pending_undo_and_corrupt_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-errors-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let review = review_at(&data);

    // 1. Empty / whitespace session id is rejected.
    let invalid = review.purge_session_checkpoints("   ").await.unwrap_err();
    assert_eq!(invalid.code, Some(TurnReviewErrorCode::InvalidRequest));

    // 2. Active unsealed turn on s1 refuses purge.
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"two\n").unwrap();
    review.record_tool_changes("s1", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"two\n")]).await;
    let active_err = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(active_err.code, Some(TurnReviewErrorCode::TurnRunning));
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;

    let store_root = data.join("turn-snapshots");
    let h1 = session_hash("s1");
    let shadow_dir = shadow_dirs(&data).pop().unwrap();

    // 3. Valid pending undo-ops manifest for s1 refuses purge and preserves s1's files.
    let op_dir = operation_dir(&store_root, "s1", "op-pending");
    std::fs::create_dir_all(&op_dir).unwrap();
    let manifest = UndoManifest {
        version: MANIFEST_VERSION,
        operation_id: "op-pending".into(),
        op_tag: "tag-pending".into(),
        session_id: "s1".into(),
        root: UndoRootIdentity { canonical_path: ws_text.clone(), volume: 1, file_id: 1, kind: "git".into() },
        paths: Vec::new(),
        checkpoints: Vec::new(),
    };
    let (manifest_bytes, _) = encode_manifest(&manifest).unwrap();
    std::fs::write(manifest_path(&op_dir), manifest_bytes).unwrap();
    let undo_err = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(undo_err.code, Some(TurnReviewErrorCode::TurnRunning));
    assert!(store_root.join(format!("{h1}.json")).is_file(), "pending undo must preserve s1 records");
    assert!(shadow_dir.is_dir());
    std::fs::remove_dir_all(&op_dir).unwrap();

    // 4. Corrupt undo-ops manifest fails closed.
    let corrupt_op = store_root.join("undo-ops").join("corrupt-op");
    std::fs::create_dir_all(&corrupt_op).unwrap();
    std::fs::write(corrupt_op.join("manifest.json"), b"{bad json").unwrap();
    let corrupt_undo_err = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(corrupt_undo_err.code, Some(TurnReviewErrorCode::TurnRunning));
    std::fs::remove_dir_all(&corrupt_op).unwrap();

    // 5. In-flight recovery-intents `.tmp` fails closed.
    let intents_dir = recovery_intents_dir(&store_root);
    std::fs::create_dir_all(&intents_dir).unwrap();
    let intent_tmp = intents_dir.join("in-flight.json.tmp-1");
    std::fs::write(&intent_tmp, b"partial").unwrap();
    let intent_err = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(intent_err.code, Some(TurnReviewErrorCode::TurnRunning));
    std::fs::remove_file(&intent_tmp).unwrap();

    // 6. Active sibling turn `s2` on the shared root makes purging `s1` return TurnRunning and
    // keeps `s1`'s shadow ownership entry so a later retry finishes cleanly.
    let t2 = review.begin_turn(&ws_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    let busy_err = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(busy_err.code, Some(TurnReviewErrorCode::TurnRunning));
    assert!(shadow_dir.is_dir());
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s1")).is_some());

    assert!(review.complete_turn("s2", Some(&t2)).await);
    wait_session_start_recovery(&review, "s2").await;
    review.purge_session_checkpoints("s1").await.unwrap();
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s1")).is_none());
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s2")).is_some());

    // 7. Corrupt shadow ownership manifest fails closed without deleting the shadow directory.
    std::fs::write(shadow_dir.join(SHADOW_OWNERSHIP_FILE), b"{not valid json").unwrap();
    let corrupt_owner_err = review.purge_session_checkpoints("s2").await.unwrap_err();
    assert!(corrupt_owner_err.message.contains("ownership"));
    assert!(shadow_dir.is_dir());
}

struct GatedCreateWorktrees {
    inner: Arc<dyn super::ports::ReviewWorktrees>,
    gate_call: usize,
    calls: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl super::ports::ReviewWorktrees for GatedCreateWorktrees {
    async fn resume(&self, worktree: &str, baseline_tree: &str, scope: &super::ports::ResumeScope) -> Option<Arc<dyn super::ports::WorktreeBase>> {
        self.inner.resume(worktree, baseline_tree, scope).await
    }
    async fn resume_file_patch(
        &self,
        worktree: &str,
        baseline_tree: &str,
        scope: &super::ports::ResumeScope,
        path: &str,
        old_path: &str,
        max_bytes: usize,
    ) -> Option<super::review_diff::Obj> {
        self.inner.resume_file_patch(worktree, baseline_tree, scope, path, old_path, max_bytes).await
    }
    async fn forget_root(&self, root: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
        self.inner.forget_root(root).await
    }
    async fn create(&self, worktree: &str) -> Option<Arc<dyn super::ports::WorktreeBase>> {
        self.inner.create(worktree).await
    }
    fn note_change(&self, paths: Option<&[String]>) {
        self.inner.note_change(paths);
    }
    fn on_review_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() -> bool + Send + Sync> {
        self.inner.on_review_changed(listener)
    }
    fn canonical_path(&self, path: &str) -> String {
        self.inner.canonical_path(path)
    }
    async fn review_signal_settled(&self) {
        self.inner.review_signal_settled().await
    }
    async fn diff_trees_raw(
        &self,
        root: Option<&super::ports::RepositoryRoot>,
        baseline_tree: &str,
        current_tree: &str,
    ) -> Option<Vec<super::ports::ShadowDiffEntry>> {
        self.inner.diff_trees_raw(root, baseline_tree, current_tree).await
    }
    async fn tree_paths(&self, root: Option<&super::ports::RepositoryRoot>, tree: &str) -> Option<Vec<String>> {
        self.inner.tree_paths(root, tree).await
    }
    async fn read_shadow_blob_filtered(&self, root: Option<&super::ports::RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.inner.read_shadow_blob_filtered(root, tree, rel_path, max_bytes).await
    }
    async fn read_shadow_blob_raw(&self, root: Option<&super::ports::RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.inner.read_shadow_blob_raw(root, tree, rel_path, max_bytes).await
    }
    async fn dirty_and_untracked_paths(&self, root: Option<&super::ports::RepositoryRoot>) -> Option<super::ports::StartDirtyScan> {
        self.inner.dirty_and_untracked_paths(root).await
    }
    async fn check_paths_ignored_in_tree(
        &self,
        root: Option<&super::ports::RepositoryRoot>,
        tree: &str,
        tmp_base: &Path,
        paths: &[String],
        max_file_bytes: u64,
        max_out_bytes: u64,
    ) -> Option<std::collections::HashSet<String>> {
        self.inner.check_paths_ignored_in_tree(root, tree, tmp_base, paths, max_file_bytes, max_out_bytes).await
    }
    async fn repository_root(&self, worktree: &str) -> Option<super::ports::RepositoryRoot> {
        self.inner.repository_root(worktree).await
    }
    async fn shadow_usage(&self, worktree: &str) -> Result<super::ports::ShadowUsage, String> {
        self.inner.shadow_usage(worktree).await
    }
    async fn clear_root_if_idle(
        &self,
        repo_root: &str,
        expected_bytes: u64,
        is_busy: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<super::ports::ShadowClearOutcome, super::ports::ShadowClearError> {
        self.inner.clear_root_if_idle(repo_root, expected_bytes, is_busy).await
    }
    async fn create_for_session(&self, worktree: &str, session_id: &str) -> Option<Arc<dyn super::ports::WorktreeBase>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == self.gate_call {
            self.entered.notify_one();
            self.release.notified().await;
        }
        self.inner.create_for_session(worktree, session_id).await
    }
    async fn list_session_shadow_targets(&self, session_id: &str) -> Result<Vec<super::ports::ShadowSessionTarget>, String> {
        self.inner.list_session_shadow_targets(session_id).await
    }
    async fn purge_session_shadow_target(
        &self,
        session_id: &str,
        target: &super::ports::ShadowSessionTarget,
        is_busy: &(dyn Fn() -> bool + Send + Sync),
        load_surviving: &(dyn Fn() -> super::ports::SurvivingRefsFuture + Send + Sync),
    ) -> Result<(), super::ports::ShadowClearError> {
        self.inner.purge_session_shadow_target(session_id, target, is_busy, load_surviving).await
    }
}

/// Even after `forget_session` discards a tracker while its `begin_turn` baseline capture is still
/// in flight, `purge_session_checkpoints` refuses with `TurnRunning` instead of racing the writer,
/// and succeeds on retry once the capture finishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_excludes_in_flight_capture_after_forget_session() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-inflight-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    std::fs::create_dir_all(&data).unwrap();
    let ws_text = plain(&ws);

    let tokens = mixdog_rt::testing::tokens();
    let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let scm = mixdog_scm::engine::Scm::new(processes, tokens.maintenance_io, data.join("scm-scratch"));
    let bases = Arc::new(mixdog_scm::worktree::review_bases::CapturedBases::new());
    let base_review = TurnReview::over_scm(scm, tokens, &data, |_| None, bases.clone());
    let gated = Arc::new(GatedCreateWorktrees {
        inner: base_review.inner.worktrees.clone(),
        gate_call: 0,
        calls: AtomicUsize::new(0),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let review = TurnReview::new(
        super::service::Config::default(),
        tokens.cpu_interactive,
        &data,
        base_review.inner.disk.clone(),
        base_review.inner.git.clone(),
        gated.clone(),
        bases,
    );

    let review_bg = review.clone();
    let ws_bg = ws_text.clone();
    let begin_task = tokio::spawn(async move { review_bg.begin_turn(&ws_bg, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await });
    gated.entered.notified().await;

    TurnReviewApi::forget_session(&review, "s1");
    let busy = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(busy.code, Some(TurnReviewErrorCode::TurnRunning));

    gated.release.notify_one();
    let _ = begin_task.await.unwrap();
    forgotten(&review).await;

    // Retry once the in-flight capture unwound: succeeds and removes the shadow dir.
    review.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow_dirs(&data).is_empty());
}

/// Captures track durable session ownership without creating permanent Git refs, so manual/ordinary
/// deletions (`forget_session`, `clear_session_change_history`) do not cause unbounded object
/// retention beyond existing 7-day scheduled GC, and manual project clear remains intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_captures_do_not_pin_permanent_git_refs_and_manual_clear_remains_intact() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-no-pin-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s-manual", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"two\n").unwrap();
    std::fs::write(ws.join("ephemeral.txt"), b"temp\n").unwrap();
    review.record_tool_changes("s-manual", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"two\n")]).await;
    assert!(review.complete_turn("s-manual", Some(&t1)).await);
    wait_session_start_recovery(&review, "s-manual").await;

    // Ordinary/manual session deletion (not auto-delete purge) and history clear leave zero Git refs
    // in the shadow repository so existing `git gc --auto --prune=7.days.ago` stays bounded.
    TurnReviewApi::forget_session(&review, "s-manual");
    forgotten(&review).await;

    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    let refs = git_in_shadow(&shadow_dir, &["for-each-ref", "--format=%(refname)"]);
    assert!(refs.status.success());
    assert!(String::from_utf8_lossy(&refs.stdout).trim().is_empty(), "captures must not pin permanent Git refs");

    // Existing manual project clear (#589) still measures and clears cleanly.
    let usage = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(usage.exists && usage.bytes > 0 && !usage.busy);
    let cleared = review.clear_project_undo_snapshots(&ws_text, usage.bytes).await.unwrap();
    assert!(cleared.cleared && cleared.remaining_bytes == 0);
    assert!(shadow_dirs(&data).is_empty());
}

/// Removing only `config` from an existing shadow directory must not make re-initialization replace
/// ownership metadata with an empty strict manifest: both shared and legacy owners survive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reinit_after_missing_config_preserves_shared_and_legacy_owners() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));

    // 1. Shared tracked store with `s1`: delete only `config`, restart, capture `s2`.
    let (ws, data) = (base.join("ws-shared"), base.join("data-shared"));
    copy_tree(&seeded_git_repo_template("purge-reinit-ab", true, &[("a.txt", b"one\n"), ("b.txt", b"two\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"s1-edit\n").unwrap();
    review.record_tool_changes("s1", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"s1-edit\n")]).await;
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;
    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    std::fs::remove_file(shadow_dir.join("config")).unwrap();
    drop(review);

    let restarted = review_at(&data);
    let t2 = restarted.begin_turn(&ws_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    std::fs::write(ws.join("b.txt"), b"s2-edit\n").unwrap();
    restarted.record_tool_changes("s2", &ws_text, vec![tool_edit(&ws, "b.txt", b"two\n", b"s2-edit\n")]).await;
    assert!(restarted.complete_turn("s2", Some(&t2)).await);
    wait_session_start_recovery(&restarted, "s2").await;

    let manifest = read_manifest_json(&shadow_dir);
    assert!(manifest["sessions"].get(shadow_session_key("s1")).is_some(), "existing owner s1 must survive re-init without config");
    assert!(manifest["sessions"].get(shadow_session_key("s2")).is_some(), "new owner s2 must be recorded");
    restarted.purge_session_checkpoints("s2").await.unwrap();
    assert!(shadow_dir.is_dir(), "purging s2 must not delete shadow dir still owned by s1");
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s1")).is_some());
    assert_eq!(restarted.session_review_diff(&ws_text, "s1").await["supported"], Value::Bool(true));

    // 2. Legacy store (no manifest): delete both manifest and `config`, restart, capture `s-new`.
    let (ws2, data2) = (base.join("ws-legacy"), base.join("data-legacy"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws2);
    let ws2_text = plain(&ws2);
    let rev2 = review_at(&data2);
    std::fs::write(ws2.join("legacy.txt"), b"keep-me\n").unwrap();
    let tl = rev2.begin_turn(&ws2_text, "s-legacy", TurnOpen { checkpoint_id: "cpl".into() }).await.unwrap();
    std::fs::write(ws2.join("a.txt"), b"legacy-edit\n").unwrap();
    rev2.record_tool_changes("s-legacy", &ws2_text, vec![tool_edit(&ws2, "a.txt", b"one\n", b"legacy-edit\n")]).await;
    assert!(rev2.complete_turn("s-legacy", Some(&tl)).await);
    wait_session_start_recovery(&rev2, "s-legacy").await;

    let shadow2 = shadow_dirs(&data2).pop().unwrap();
    let legacy_rec: Value =
        serde_json::from_slice(&std::fs::read(data2.join("turn-snapshots").join(format!("{}.json", session_hash("s-legacy")))).unwrap()).unwrap();
    let legacy_tree = legacy_rec["turns"][0]["baselineTree"].as_str().unwrap().to_owned();
    std::fs::remove_file(shadow2.join(SHADOW_OWNERSHIP_FILE)).unwrap();
    std::fs::remove_file(shadow2.join("config")).unwrap();
    std::fs::remove_file(data2.join("turn-snapshots").join(format!("{}.json", session_hash("s-legacy")))).unwrap();
    std::fs::remove_file(data2.join("turn-snapshots").join("changes").join(format!("{}.jsonl", session_hash("s-legacy")))).unwrap();
    drop(rev2);

    let restarted2 = review_at(&data2);
    let tn = restarted2.begin_turn(&ws2_text, "s-new", TurnOpen { checkpoint_id: "cpn".into() }).await.unwrap();
    std::fs::write(ws2.join("a.txt"), b"new-edit\n").unwrap();
    restarted2.record_tool_changes("s-new", &ws2_text, vec![tool_edit(&ws2, "a.txt", b"legacy-edit\n", b"new-edit\n")]).await;
    assert!(restarted2.complete_turn("s-new", Some(&tn)).await);
    wait_session_start_recovery(&restarted2, "s-new").await;

    let manifest2 = read_manifest_json(&shadow2);
    assert_eq!(manifest2["trackedFromCreation"], Value::Bool(false));
    assert_eq!(manifest2["legacyTainted"], Value::Bool(true));
    restarted2.purge_session_checkpoints("s-new").await.unwrap();
    assert!(shadow2.is_dir(), "legacy shadow store re-initialized without config must survive purge");
    let cat = git_in_shadow(&shadow2, &["cat-file", "-t", &legacy_tree]);
    assert!(cat.status.success() && String::from_utf8_lossy(&cat.stdout).trim() == "tree");
}

/// Unreadable or corrupt shadow ownership metadata fails closed on initial captures (warm and cold)
/// and on snapshot refreshes before writing unattributed objects or advancing `baseline_tree`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_ownership_manifest_blocks_new_and_refresh_captures_without_unattributed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;

    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    std::fs::write(shadow_dir.join(SHADOW_OWNERSHIP_FILE), b"{corrupt").unwrap();
    let objects_before = tree_listing(&shadow_dir.join("objects"));
    std::fs::write(ws.join("s2-untracked.txt"), b"must-not-be-hashed\n").unwrap();

    // Warm path (`initialized == true`).
    let t2 = review.begin_turn(&ws_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    assert!(review.inner.tracker_of("s2").unwrap().snapshot().is_none(), "corrupt manifest must refuse warm capture");
    assert!(review.complete_turn("s2", Some(&t2)).await);
    assert!(!data.join("turn-snapshots").join(format!("{}.json", session_hash("s2"))).exists());
    assert_eq!(tree_listing(&shadow_dir.join("objects")), objects_before);

    // Cold path (after restart).
    drop(review);
    let restarted = review_at(&data);
    let t3 = restarted.begin_turn(&ws_text, "s3", TurnOpen { checkpoint_id: "cp3".into() }).await.unwrap();
    assert!(restarted.inner.tracker_of("s3").unwrap().snapshot().is_none(), "corrupt manifest must refuse cold capture");
    assert!(restarted.complete_turn("s3", Some(&t3)).await);
    assert_eq!(tree_listing(&shadow_dir.join("objects")), objects_before);

    // Refresh path: manifest corrupted mid-turn must abort before `materialize` or `capture_tree`.
    let (ws2, data2) = (base.join("ws2"), base.join("data2"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws2);
    let ws2_text = plain(&ws2);
    let rev2 = review_at(&data2);
    let _t = rev2.begin_turn(&ws2_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    wait_session_start_recovery(&rev2, "s1").await;
    let shadow2 = shadow_dirs(&data2).pop().unwrap();
    let snap = rev2.inner.tracker_of("s1").unwrap().snapshot().unwrap();
    let baseline_before = snap.baseline_tree();
    let objects_before2 = tree_listing(&shadow2.join("objects"));

    std::fs::write(shadow2.join(SHADOW_OWNERSHIP_FILE), b"{corrupt").unwrap();
    std::fs::write(ws2.join("a.txt"), b"edited\n").unwrap();
    std::fs::write(ws2.join("new-untracked.txt"), b"untracked-secret\n").unwrap();
    rev2.record_tool_changes("s1", &ws2_text, vec![tool_edit(&ws2, "a.txt", b"one\n", b"edited\n")]).await;
    snap.refresh(true).await;

    assert!(snap.last_capture_error().is_some(), "refresh must record failure when ownership manifest is unreadable");
    assert_eq!(snap.baseline_tree(), baseline_before, "refresh must not advance baseline_tree before ownership check");
    assert_eq!(tree_listing(&shadow2.join("objects")), objects_before2, "refresh must not write unattributed shadow objects");
}

/// Partial shadow directory removal keeps the ownership manifest (`removing = true`) until every
/// other entry is gone so retries after restart still discover and remove the directory, while a
/// new owner capturing before retry clears the stale marker and is never deleted by the retry.
/// Each case has its own workspace and data folder, so each is a test of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_shadow_removal_preserves_retry_evidence_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));

    // 1. Partial failure (including with a stale same-root snapshot whose OID is absent) followed
    // by restart and retry.
    let (ws, data) = (base.join("ws1"), base.join("data1"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"two\n").unwrap();
    review.record_tool_changes("s1", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"two\n")]).await;
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;
    drop(review);

    let store_root = data.join("turn-snapshots");
    let absent_oid = "deadbeef".repeat(5);
    let mut stale_rec: Value = serde_json::from_slice(&std::fs::read(store_root.join(format!("{}.json", session_hash("s1")))).unwrap()).unwrap();
    stale_rec["sessionId"] = Value::String("s-stale".into());
    stale_rec["turns"] = serde_json::json!([{ "root": ws_text, "baselineTree": absent_oid, "baselineFiles": [] }]);
    stale_rec["sessionScopes"] = serde_json::json!([]);
    let stale_path = store_root.join(format!("{}.json", session_hash("s-stale")));
    std::fs::write(&stale_path, serde_json::to_vec(&stale_rec).unwrap()).unwrap();

    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    let stuck_dir = shadow_dir.join("stuck");
    let stuck_file = stuck_dir.join("hold.bin");
    std::fs::create_dir_all(&stuck_dir).unwrap();
    std::fs::write(&stuck_file, vec![b'h'; 256]).unwrap();
    std::fs::write(shadow_dir.join("aaa-gone.bin"), b"bye").unwrap();

    #[cfg(windows)]
    let lock_handle = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(1).open(&stuck_file).unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stuck_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::File::create(stuck_dir.join(".root_probe")).is_ok() {
            let _ = std::fs::remove_file(stuck_dir.join(".root_probe"));
            let _ = std::fs::set_permissions(&stuck_dir, std::fs::Permissions::from_mode(0o755));
            return;
        }
    }

    let restarted = review_at(&data);
    assert!(restarted.purge_session_checkpoints("s1").await.is_err());
    assert!(shadow_dir.is_dir());
    assert!(!shadow_dir.join("aaa-gone.bin").exists());
    assert!(!shadow_dir.join("config").exists());
    let partial_manifest = read_manifest_json(&shadow_dir);
    assert_eq!(partial_manifest["removing"], Value::Bool(true));
    assert!(partial_manifest["sessions"].get(shadow_session_key("s1")).is_some());
    drop(restarted);

    #[cfg(windows)]
    drop(lock_handle);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stuck_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let restarted_retry = review_at(&data);
    restarted_retry.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow_dirs(&data).is_empty(), "retry after partial removal must finish removing shadow dir");
    assert!(stale_path.is_file(), "stale sibling snapshot metadata must remain untouched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_shadow_removal_protects_a_new_owner_from_the_retry() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));

    // 2. Partial failure followed by a new owner `s2` capturing before `s1` retries.
    let (ws2, data2) = (base.join("ws2"), base.join("data2"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws2);
    let ws2_text = plain(&ws2);
    let rev2 = review_at(&data2);
    let t1b = rev2.begin_turn(&ws2_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws2.join("a.txt"), b"s1-edit\n").unwrap();
    rev2.record_tool_changes("s1", &ws2_text, vec![tool_edit(&ws2, "a.txt", b"one\n", b"s1-edit\n")]).await;
    assert!(rev2.complete_turn("s1", Some(&t1b)).await);
    wait_session_start_recovery(&rev2, "s1").await;
    drop(rev2);

    let shadow2 = shadow_dirs(&data2).pop().unwrap();
    let stuck_dir2 = shadow2.join("stuck");
    let stuck_file2 = stuck_dir2.join("hold.bin");
    std::fs::create_dir_all(&stuck_dir2).unwrap();
    std::fs::write(&stuck_file2, vec![b'h'; 256]).unwrap();

    #[cfg(windows)]
    let lock_handle2 = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(1).open(&stuck_file2).unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stuck_dir2, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::File::create(stuck_dir2.join(".root_probe")).is_ok() {
            let _ = std::fs::remove_file(stuck_dir2.join(".root_probe"));
            let _ = std::fs::set_permissions(&stuck_dir2, std::fs::Permissions::from_mode(0o755));
            return;
        }
    }

    let rev2_retry = review_at(&data2);
    assert!(rev2_retry.purge_session_checkpoints("s1").await.is_err());
    assert_eq!(read_manifest_json(&shadow2)["removing"], Value::Bool(true));

    // New owner `s2` starts and completes a turn while `stuck` is still blocking removal.
    let t2 = rev2_retry.begin_turn(&ws2_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    std::fs::write(ws2.join("a.txt"), b"s2-edit\n").unwrap();
    rev2_retry.record_tool_changes("s2", &ws2_text, vec![tool_edit(&ws2, "a.txt", b"s1-edit\n", b"s2-edit\n")]).await;
    assert!(rev2_retry.complete_turn("s2", Some(&t2)).await);
    wait_session_start_recovery(&rev2_retry, "s2").await;

    let m2 = read_manifest_json(&shadow2);
    assert_ne!(m2["removing"], Value::Bool(true));
    assert!(m2["sessions"].get(shadow_session_key("s1")).is_none(), "stale s1 retry marker must be cleared when s2 claims the repo");
    assert!(m2["sessions"].get(shadow_session_key("s2")).is_some());

    #[cfg(windows)]
    drop(lock_handle2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stuck_dir2, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Retrying `s1` must not delete or disturb `s2`'s shadow repository.
    rev2_retry.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow2.is_dir(), "retrying s1 must not delete shadow repo claimed by new owner s2");
    assert_eq!(rev2_retry.session_review_diff(&ws2_text, "s2").await["supported"], Value::Bool(true));

    // Purging `s2` later removes the entire shadow directory including leftover files.
    rev2_retry.purge_session_checkpoints("s2").await.unwrap();
    assert!(shadow_dirs(&data2).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_shadow_removal_exemption_needs_removing_and_an_untainted_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let absent_oid = "deadbeef".repeat(5);

    // 3. Do not extend the certified partial-removal exemption when `removing` was never set, on a
    // legacy/tainted manifest, or when a full Git repo layout still holds a live surviving OID.
    let (ws3, data3) = (base.join("ws3"), base.join("data3"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws3);
    let ws3_text = plain(&ws3);
    let rev3 = review_at(&data3);
    let t3 = rev3.begin_turn(&ws3_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws3.join("a.txt"), b"edited\n").unwrap();
    rev3.record_tool_changes("s1", &ws3_text, vec![tool_edit(&ws3, "a.txt", b"one\n", b"edited\n")]).await;
    assert!(rev3.complete_turn("s1", Some(&t3)).await);
    wait_session_start_recovery(&rev3, "s1").await;
    drop(rev3);

    let shadow3 = shadow_dirs(&data3).pop().unwrap();
    let store3 = data3.join("turn-snapshots");
    let mut stale3: Value = serde_json::from_slice(&std::fs::read(store3.join(format!("{}.json", session_hash("s1")))).unwrap()).unwrap();
    stale3["sessionId"] = Value::String("s-stale".into());
    stale3["turns"] = serde_json::json!([{ "root": ws3_text, "baselineTree": absent_oid, "baselineFiles": [] }]);
    stale3["sessionScopes"] = serde_json::json!([]);
    std::fs::write(store3.join(format!("{}.json", session_hash("s-stale"))), serde_json::to_vec(&stale3).unwrap()).unwrap();

    // Missing `config` without `removing = true` remains fail-closed.
    std::fs::remove_file(shadow3.join("config")).unwrap();
    let rev3_check = review_at(&data3);
    rev3_check.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow3.is_dir(), "missing config without removing=true must not delete shadow dir");
    let mut m3 = read_manifest_json(&shadow3);
    assert_eq!(m3["legacyTainted"], Value::Bool(true));

    // Legacy/tainted manifest with `removing = true` and missing `config` must not delete.
    m3["trackedFromCreation"] = Value::Bool(false);
    m3["removing"] = Value::Bool(true);
    m3["sessions"].as_object_mut().unwrap().insert(shadow_session_key("s1"), serde_json::json!({ "updatedAt": 1.0 }));
    std::fs::write(shadow3.join(SHADOW_OWNERSHIP_FILE), serde_json::to_vec(&m3).unwrap()).unwrap();
    rev3_check.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow3.is_dir(), "legacy manifest must never be deleted even when removing=true");
    assert_ne!(read_manifest_json(&shadow3)["removing"], Value::Bool(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_shadow_removal_exemption_never_covers_an_intact_layout_holding_a_live_oid() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));

    // Intact repo layout with `removing = true` still protects a live surviving OID.
    let (ws4, data4) = (base.join("ws4"), base.join("data4"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws4);
    let ws4_text = plain(&ws4);
    let rev4 = review_at(&data4);
    let t4 = rev4.begin_turn(&ws4_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws4.join("a.txt"), b"edited\n").unwrap();
    rev4.record_tool_changes("s1", &ws4_text, vec![tool_edit(&ws4, "a.txt", b"one\n", b"edited\n")]).await;
    assert!(rev4.complete_turn("s1", Some(&t4)).await);
    wait_session_start_recovery(&rev4, "s1").await;
    drop(rev4);

    let shadow4 = shadow_dirs(&data4).pop().unwrap();
    let store4 = data4.join("turn-snapshots");
    let mut live4: Value = serde_json::from_slice(&std::fs::read(store4.join(format!("{}.json", session_hash("s1")))).unwrap()).unwrap();
    live4["sessionId"] = Value::String("s-downgrade".into());
    std::fs::write(store4.join(format!("{}.json", session_hash("s-downgrade"))), serde_json::to_vec(&live4).unwrap()).unwrap();
    let mut m4 = read_manifest_json(&shadow4);
    m4["removing"] = Value::Bool(true);
    std::fs::write(shadow4.join(SHADOW_OWNERSHIP_FILE), serde_json::to_vec(&m4).unwrap()).unwrap();

    let rev4_check = review_at(&data4);
    let config = shadow4.join("config");
    let original_config = std::fs::read(&config).unwrap();
    std::fs::write(&config, b"[invalid section\n").unwrap();
    assert!(rev4_check.purge_session_checkpoints("s1").await.is_err(), "failed Git verification must defer a retry");
    assert!(read_manifest_json(&shadow4)["sessions"].get(shadow_session_key("s1")).is_some());
    std::fs::write(&config, original_config).unwrap();
    rev4_check.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow4.is_dir(), "intact repo layout with live surviving OID must not be deleted");
    let m4_after = read_manifest_json(&shadow4);
    assert_eq!(m4_after["legacyTainted"], Value::Bool(true));
    assert_ne!(m4_after["removing"], Value::Bool(true));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_rmdir_failure_restores_manifest_on_empty_shadow_dir_for_retry() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;
    drop(review);

    let store_dir = data.join("turn-worktree-snapshots-v1");
    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    std::fs::set_permissions(&store_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::File::create(store_dir.join(".root_probe")).is_ok() {
        let _ = std::fs::remove_file(store_dir.join(".root_probe"));
        let _ = std::fs::set_permissions(&store_dir, std::fs::Permissions::from_mode(0o755));
        return;
    }

    let restarted = review_at(&data);
    assert!(restarted.purge_session_checkpoints("s1").await.is_err());
    assert!(shadow_dir.is_dir());
    assert_eq!(read_manifest_json(&shadow_dir)["removing"], Value::Bool(true));
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s1")).is_some());
    drop(restarted);

    std::fs::set_permissions(&store_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let restarted2 = review_at(&data);
    restarted2.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow_dirs(&data).is_empty());
}

/// Automatic purge must neither run global startup crash-recovery reconciliation (which would
/// modify unrelated intent journals or displaced files) nor run global raw recovery blob GC.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_does_not_reconcile_unrelated_recovery_intents_or_gc_recovery_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, ws_other, data) = (base.join("ws"), base.join("ws-other"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-sole-a-shell", true, &[("a.txt", b"one\n"), ("shell.txt", b"orig\n")]).join("repo"), &ws);
    std::fs::create_dir_all(&ws_other).unwrap();
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let dirty_before = b"dirty-before-isolation\n";
    std::fs::write(ws.join("shell.txt"), dirty_before).unwrap();
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    wait_session_start_recovery(&review, "s1").await;
    std::fs::write(ws.join("shell.txt"), b"dirty-after-isolation\n").unwrap();
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;
    drop(review);

    let store_root = data.join("turn-snapshots");
    let blob_sha = sha256_hex(dirty_before);
    let orphan_blob = recovery_blobs_dir(&store_root).join("a".repeat(64));
    std::fs::write(&orphan_blob, b"orphan-raw-bytes").unwrap();

    let intent_path = recovery_intent_path(&store_root, "s-other", "cp-other");
    std::fs::create_dir_all(intent_path.parent().unwrap()).unwrap();
    let intent = RecoveryIntentRecord {
        session_id: "s-other".into(),
        checkpoint_id: "cp-other".into(),
        direction: "undo".into(),
        root_identity: UndoRootIdentity { canonical_path: plain(&ws_other), volume: 1, file_id: 2, kind: "git".into() },
        paths: Vec::new(),
    };
    let intent_bytes = serde_json::to_vec(&intent).unwrap();
    std::fs::write(&intent_path, &intent_bytes).unwrap();

    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("s1").await.unwrap();

    assert!(shadow_dirs(&data).is_empty());
    assert!(!restarted.inner.recovery_startup_reconciled.load(Ordering::SeqCst), "purge must not run startup recovery reconciliation");
    assert_eq!(std::fs::read(&intent_path).unwrap(), intent_bytes, "unrelated recovery intent must stay untouched");
    assert!(recovery_blobs_dir(&store_root).join(&blob_sha).is_file(), "purge must not run global recovery blob GC");
    assert!(orphan_blob.is_file(), "purge must not delete unreferenced raw recovery blobs");
}

/// Observing the start-raw-capture `background_done` signal means the project is idle: a purge
/// issued right after it must not see the capture's root operation as still active.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_right_after_start_capture_done_is_not_blocked_by_its_root_op() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let release = Arc::new(tokio::sync::Notify::new());
    review.set_recovery_test_hooks(Some(Arc::new(super::recovery::RecoveryTestHooks {
        after_start_raw_capture_done: Some(release.clone()),
        ..Default::default()
    })));
    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    assert!(review.complete_turn("s1", Some(&token)).await);
    wait_session_start_recovery(&review, "s1").await;

    let outcome = review.purge_session_checkpoints("s1").await;
    release.notify_one();
    outcome.unwrap();
    assert!(shadow_dirs(&data).is_empty());
}

/// Full survivor-history scans are skipped for no-target, shared, and legacy purges, and run only
/// when a strictly tracked last-owner directory is eligible for deletion (failing closed on corrupt
/// snapshot files, in-flight `.tmp` files, or malformed non-null `recovery` fields).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_skips_full_history_scan_for_shared_and_legacy_and_fails_closed_for_last_owner() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws-shared"), base.join("data-shared"));
    copy_tree(&seeded_git_repo_template("purge-reinit-ab", true, &[("a.txt", b"one\n"), ("b.txt", b"two\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"s1\n").unwrap();
    review.record_tool_changes("s1", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"s1\n")]).await;
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;

    let t2 = review.begin_turn(&ws_text, "s2", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    std::fs::write(ws.join("b.txt"), b"s2\n").unwrap();
    review.record_tool_changes("s2", &ws_text, vec![tool_edit(&ws, "b.txt", b"two\n", b"s2\n")]).await;
    assert!(review.complete_turn("s2", Some(&t2)).await);
    wait_session_start_recovery(&review, "s2").await;
    drop(review);

    let store_root = data.join("turn-snapshots");
    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    let s1_changes = std::fs::read_to_string(store_root.join("changes").join(format!("{}.jsonl", session_hash("s1")))).unwrap();
    let mut bad_recovery: Value = serde_json::from_str(s1_changes.lines().next().unwrap()).unwrap();
    bad_recovery["sessionId"] = Value::String("s-bad".into());
    bad_recovery["records"] = serde_json::json!([{ "checkpointId": "cp-bad", "recovery": "not-an-object" }]);
    let bad_recovery_path = store_root.join("changes").join(format!("{}.jsonl", session_hash("s-bad")));

    // Plant probes that force `collect_surviving_shadow_refs` to return `None` if invoked.
    let corrupt_snap = store_root.join("corrupt-probe.json");
    let inflight_tmp = store_root.join("changes").join("in-flight.jsonl.tmp-1");
    std::fs::write(&corrupt_snap, b"{bad").unwrap();
    std::fs::write(&inflight_tmp, b"partial").unwrap();

    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("never-existed").await.unwrap();
    restarted.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow_dir.is_dir());
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s1")).is_none());
    assert!(read_manifest_json(&shadow_dir)["sessions"].get(shadow_session_key("s2")).is_some());

    // Now `s2` is the sole remaining tracked owner, so the scan runs and fails closed.
    let err = restarted.purge_session_checkpoints("s2").await.unwrap_err();
    assert_eq!(err.code, Some(TurnReviewErrorCode::TurnRunning));
    assert!(err.message.contains("surviving turn metadata"), "unexpected error: {}", err.message);
    assert!(shadow_dir.is_dir());

    std::fs::remove_file(&corrupt_snap).unwrap();
    std::fs::remove_file(&inflight_tmp).unwrap();
    std::fs::write(&bad_recovery_path, serde_json::to_vec(&bad_recovery).unwrap()).unwrap();
    let bad_rec_err = restarted.purge_session_checkpoints("s2").await.unwrap_err();
    assert_eq!(bad_rec_err.code, Some(TurnReviewErrorCode::TurnRunning));
    assert!(shadow_dir.is_dir(), "malformed non-null recovery field must fail closed on last-owner removal");

    std::fs::remove_file(&bad_recovery_path).unwrap();
    restarted.purge_session_checkpoints("s2").await.unwrap();
    assert!(shadow_dirs(&data).is_empty());

    // Legacy store also skips full survivor-history scans.
    let (ws2, data2) = (base.join("ws-legacy"), base.join("data-legacy"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws2);
    let ws2_text = plain(&ws2);
    let rev2 = review_at(&data2);
    let tl = rev2.begin_turn(&ws2_text, "s-legacy", TurnOpen { checkpoint_id: "cpl".into() }).await.unwrap();
    assert!(rev2.complete_turn("s-legacy", Some(&tl)).await);
    wait_session_start_recovery(&rev2, "s-legacy").await;
    let shadow2 = shadow_dirs(&data2).pop().unwrap();
    std::fs::remove_file(shadow2.join(SHADOW_OWNERSHIP_FILE)).unwrap();
    drop(rev2);

    let rev2_next = review_at(&data2);
    let tn = rev2_next.begin_turn(&ws2_text, "s-new", TurnOpen { checkpoint_id: "cpn".into() }).await.unwrap();
    assert!(rev2_next.complete_turn("s-new", Some(&tn)).await);
    wait_session_start_recovery(&rev2_next, "s-new").await;

    let store2 = data2.join("turn-snapshots");
    std::fs::write(store2.join("corrupt-probe.json"), b"{bad").unwrap();
    std::fs::create_dir_all(store2.join("changes")).unwrap();
    std::fs::write(store2.join("changes").join("in-flight.jsonl.tmp-1"), b"partial").unwrap();

    rev2_next.purge_session_checkpoints("s-new").await.unwrap();
    assert!(shadow2.is_dir());
    assert!(read_manifest_json(&shadow2)["sessions"].get(shadow_session_key("s-new")).is_none());
}

/// An unverified retained `undo-ops` manifest on the same root stays fail-closed for both automatic
/// purge and manual project clear (no new manual clear exposure), while one on an unrelated root
/// does not block purge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_blocks_on_sibling_pending_undo_on_same_root_and_allows_unrelated_root() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, ws_other, data) = (base.join("ws"), base.join("ws-other"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    std::fs::create_dir_all(&ws_other).unwrap();
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;

    let store_root = data.join("turn-snapshots");
    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    let write_undo = |root_path: &str, op_id: &str| {
        let op_dir = operation_dir(&store_root, "s2", op_id);
        std::fs::create_dir_all(&op_dir).unwrap();
        let manifest = UndoManifest {
            version: MANIFEST_VERSION,
            operation_id: op_id.into(),
            op_tag: format!("tag-{op_id}"),
            session_id: "s2".into(),
            root: UndoRootIdentity { canonical_path: root_path.to_owned(), volume: 1, file_id: 1, kind: "git".into() },
            paths: Vec::new(),
            checkpoints: Vec::new(),
        };
        let (bytes, _) = encode_manifest(&manifest).unwrap();
        std::fs::write(manifest_path(&op_dir), bytes).unwrap();
        op_dir
    };

    let same_root_op = write_undo(&ws_text, "op-same");
    let err = review.purge_session_checkpoints("s1").await.unwrap_err();
    assert_eq!(err.code, Some(TurnReviewErrorCode::TurnRunning));
    assert!(shadow_dir.is_dir());
    let usage = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(usage.busy);
    let clear_err = review.clear_project_undo_snapshots(&ws_text, usage.bytes).await.unwrap_err();
    assert_eq!(clear_err.code, Some(TurnReviewErrorCode::TurnRunning));

    let other_root_op = write_undo(&plain(&ws_other), "op-other");
    review.retain_settled_undo("s2", "op-same").await.unwrap();
    let proof = super::undo_to_point::manifest::settlement_path(&same_root_op);
    let expected = std::fs::read(&proof).unwrap();
    std::fs::write(&proof, b"partial").unwrap();
    assert!(review.project_undo_snapshots_usage(&ws_text).await.unwrap().busy);
    std::fs::write(&proof, expected).unwrap();
    assert!(!review.project_undo_snapshots_usage(&ws_text).await.unwrap().busy);
    review.purge_session_checkpoints("s1").await.unwrap();
    assert!(shadow_dirs(&data).is_empty());
    assert!(manifest_path(&same_root_op).is_file());
    assert!(manifest_path(&other_root_op).is_file());
}

/// The ownership manifest is the sole positive owner proof: purge never discovers or deletes Git
/// refs (including stray `refs/mixdog/sessions/...` files), and any unexpected ref blocks
/// whole-directory removal and taints the manifest instead of removing the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purge_ignores_stray_session_refs_and_preserves_store_with_unexpected_ref() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("purge-legacy-a", true, &[("a.txt", b"one\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);

    let review = review_at(&data);
    let t1 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    std::fs::write(ws.join("a.txt"), b"edited\n").unwrap();
    review.record_tool_changes("s1", &ws_text, vec![tool_edit(&ws, "a.txt", b"one\n", b"edited\n")]).await;
    assert!(review.complete_turn("s1", Some(&t1)).await);
    wait_session_start_recovery(&review, "s1").await;
    drop(review);

    let shadow_dir = shadow_dirs(&data).pop().unwrap();
    let store_root = data.join("turn-snapshots");
    let rec: Value = serde_json::from_slice(&std::fs::read(store_root.join(format!("{}.json", session_hash("s1")))).unwrap()).unwrap();
    let tree_oid = rec["turns"][0]["baselineTree"].as_str().unwrap().to_owned();
    let stray_ref = shadow_dir.join("refs").join("mixdog").join("sessions").join(shadow_session_key("s1")).join("cp1");
    std::fs::create_dir_all(stray_ref.parent().unwrap()).unwrap();
    std::fs::write(&stray_ref, format!("{tree_oid}\n")).unwrap();

    // Even with a corrupt snapshot probe planted, an unexpected ref skips the survivor scan and
    // refuses whole-directory removal without deleting the ref.
    std::fs::write(store_root.join("corrupt-probe.json"), b"{bad").unwrap();
    let restarted = review_at(&data);
    restarted.purge_session_checkpoints("s1").await.unwrap();

    assert!(shadow_dir.is_dir(), "unexpected ref must block whole-directory removal");
    assert!(stray_ref.is_file(), "purge must never delete Git refs");
    let manifest = read_manifest_json(&shadow_dir);
    assert_eq!(manifest["legacyTainted"], Value::Bool(true));
    assert!(manifest["sessions"].get(shadow_session_key("s1")).is_none());

    // Without a manifest, a stray `refs/mixdog/sessions/...` alone is not discovered or touched.
    std::fs::remove_file(shadow_dir.join(SHADOW_OWNERSHIP_FILE)).unwrap();
    std::fs::write(shadow_dir.join("index"), b"keep-index").unwrap();
    restarted.purge_session_checkpoints("s1").await.unwrap();
    assert!(stray_ref.is_file());
    assert_eq!(std::fs::read(shadow_dir.join("index")).unwrap(), b"keep-index");
}
