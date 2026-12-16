//! End-to-end regression test for #589: automatic session retention removes an expired session's
//! private checkpoint records and shadow ownership only on physical auto-delete (leaving raw
//! recovery blobs to the separate GC lifecycle), while archiving, non-due archived sessions,
//! and surviving sessions keep theirs.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture setup under isolated tempdir and git repos")]

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use mixdog_core_api::CallContext;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_session::session::archive_trees::AdmissionGate;
use mixdog_core_session::session::archive_trees::Mark;
use mixdog_core_session::session::auto_retention;
use mixdog_core_session::session::auto_retention::Control;
use mixdog_core_session::session::auto_retention::DirectoryAutoRetention;
use mixdog_core_session::session::auto_retention::Report;
use mixdog_core_session::session::thread_settings::ConfigArchiveRetention;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::*;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const EXPIRED: &str = "sess_cp_ret_expired";
const NOT_DUE: &str = "sess_cp_ret_not_due";
const SURVIVOR: &str = "sess_cp_ret_survivor";

fn plain(path: &Path) -> String {
    path.to_string_lossy().trim_start_matches(r"\\?\").to_owned()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn recovery_blob_path(data: &Path, bytes: &[u8]) -> PathBuf {
    data.join("turn-snapshots").join("recovery-blobs").join(sha256_hex(bytes))
}

fn shadow_dirs(data: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(data.join("turn-worktree-snapshots-v1")) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .map(|entry| entry.expect("read shadow dir entry"))
        .filter(|entry| entry.file_type().expect("shadow entry type").is_dir())
        .map(|entry| entry.path())
        .collect();
    out.sort();
    out
}

fn read_shadow_owners(shadow_dir: &Path) -> HashSet<String> {
    let path = shadow_dir.join("mixdog-shadow-ownership.json");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read shadow manifest {}: {error}", path.display()));
    let manifest: Value = serde_json::from_slice(&bytes).expect("parse shadow ownership manifest");
    manifest["sessions"].as_object().expect("shadow manifest sessions object").keys().cloned().collect()
}

async fn pending_checkpoint_purges(tokens: &LaneTokens, data: &Path) -> Vec<String> {
    let data = data.to_path_buf();
    mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        mixdog_store::checkpoint_purges::list_pending(lane, &data)
    })
    .expect("submit list_pending")
    .await
    .expect("list_pending job ran")
    .expect("list_pending succeeds")
}

fn git(repo: &Path, args: &[&str]) {
    let out = mixdog_scm::git_launch::std_command()
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn init_git_repo(repo: &Path, files: &[(&str, &[u8])]) {
    std::fs::create_dir_all(repo).expect("create repo dir");
    git(repo, &["init", "-q"]);
    for (rel, bytes) in files {
        let path = repo.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create file parent");
        }
        std::fs::write(&path, bytes).expect("seed file");
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "init"]);
}

async fn compose_core(tokens: &LaneTokens, data: &Path, dir: &Path) -> ComposedCore {
    std::fs::create_dir_all(data).expect("create data dir");
    std::fs::create_dir_all(dir).expect("create test dir");
    let stop = mixdog_rt::CancellationToken::new();
    let log = crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone());
    let mut config = tests::config_without_postgres(data, dir, log, stop, "checkpoint retention tests must not install PostgreSQL");
    config.js_runtime.program = "node".into();
    mixdog_rt::time::timeout(Duration::from_secs(60), compose(tokens, config))
        .await
        .expect("compose timed out")
        .unwrap_or_else(|error| panic!("compose failed: {error}"))
}

async fn stop_core(core: ComposedCore) {
    mixdog_rt::time::timeout(Duration::from_secs(30), core.stop("checkpoint retention test")).await.expect("core stop timed out");
    core.close_data_files();
}

async fn save_checkpoint(review: &dyn TurnReviewApi, repo: &Path, session_id: &str, checkpoint_id: &str, rel_path: &str, before: &[u8], after: &[u8]) {
    let repo_text = plain(repo);
    let file_path = repo.join(rel_path);
    assert_eq!(std::fs::read(&file_path).expect("seed file exists"), before);
    let token = review
        .begin_turn(&repo_text, session_id, TurnOpen { checkpoint_id: checkpoint_id.to_owned() })
        .await
        .unwrap_or_else(|| panic!("begin_turn returned no token for {session_id}/{checkpoint_id}"));
    review.note_turn_tool_dispatch(session_id, checkpoint_id);
    let mut tool_after = before.to_vec();
    tool_after.extend_from_slice(b"tool edit\n");
    std::fs::write(&file_path, &tool_after).expect("write tool-edited file");
    let change = CallChange { path: plain(&file_path), new_path: None, before: ReviewContent::bytes(before.to_vec()), after: ReviewContent::bytes(tool_after) };
    review.record_call(&format!("call-{checkpoint_id}"), session_id, &repo_text, vec![change]).await;
    // Follow with a worktree write so sealing writes a recovery blob instead of taking the pure-tool path.
    std::fs::write(&file_path, after).expect("write post-tool file");
    review.note_change(Some(std::slice::from_ref(&repo_text)));
    assert!(review.complete_turn(session_id, Some(&token)).await, "complete_turn seals {session_id}/{checkpoint_id}");
}

async fn turn_changes_via_rpc(core: &ComposedCore, session_id: &str, checkpoint_id: &str) -> Value {
    let service = core.real.domains.get("review/diff/get").expect("composed core serves review/diff/get");
    let request = CoreRequest {
        method: Method("review/diff/get"),
        params: json!({ "scope": "turn", "threadId": session_id, "checkpointId": checkpoint_id }),
        op: None,
        ctx: CallContext::internal("checkpoint-retention-test"),
    };
    match service.call(request).await.expect("review/diff/get succeeds") {
        Reply::Value(value) => value,
        other => panic!("expected review/diff/get value reply, got {other:?}"),
    }
}

async fn assert_checkpoint_present(
    core: &ComposedCore,
    review: &dyn TurnReviewApi,
    session_id: &str,
    checkpoint_id: &str,
    rel_path: &str,
    expected_before: &[u8],
) {
    let changes = turn_changes_via_rpc(core, session_id, checkpoint_id).await;
    assert_eq!(changes["status"], "ready", "checkpoint {session_id}/{checkpoint_id} must stay readable: {changes}");
    let paths: Vec<&str> = changes["files"].as_array().expect("turn changes files array").iter().filter_map(|file| file["path"].as_str()).collect();
    assert_eq!(paths, vec![rel_path], "checkpoint {session_id}/{checkpoint_id} lists {rel_path}: {changes}");
    // Verify the private blob on disk directly because `read_recovery_blob` falls back to Git for clean tracked files.
    let blob_path = recovery_blob_path(core.real.catalog_index.data_dir(), expected_before);
    let on_disk = std::fs::read(&blob_path).unwrap_or_else(|error| panic!("read recovery blob on disk {}: {error}", blob_path.display()));
    assert_eq!(on_disk, expected_before, "checkpoint {session_id}/{checkpoint_id} retains raw recovery bytes on disk");
    let blob = review
        .read_recovery_blob(session_id, checkpoint_id, rel_path)
        .await
        .unwrap_or_else(|error| panic!("read_recovery_blob({session_id}, {checkpoint_id}, {rel_path}): {error}"));
    assert_eq!(blob.as_deref(), Some(expected_before), "checkpoint {session_id}/{checkpoint_id} preserves session-scoped recovery read");
}

async fn run_retention_pass(
    auto: &DirectoryAutoRetention,
    now_ms: f64,
    cancel: &mixdog_rt::CancellationToken,
    gate: &Arc<AdmissionGate>,
    pending: &mut HashSet<String>,
) -> Report {
    let clock = move || now_ms;
    auto_retention::run_pass(auto, &clock, cancel, gate, Control { idle: None, pending })
        .await
        .expect("auto-retention pass succeeds")
        .expect("auto-retention policy is active")
}

#[test]
fn auto_deleting_an_expired_session_purges_its_checkpoints_and_keeps_survivor_and_non_due_checkpoints() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
        let data = base.join("data");
        let expired_repo = base.join("repo-expired");
        let kept_repo = base.join("repo-kept");
        let expired_repo_text = plain(&expired_repo);
        let kept_repo_text = plain(&kept_repo);

        init_git_repo(&expired_repo, &[("expired.txt", b"expired before\n")]);
        init_git_repo(
            &kept_repo,
            &[("shared_expired.txt", b"shared expired before\n"), ("not_due.txt", b"not due before\n"), ("survivor.txt", b"survivor before\n")],
        );

        let base_ms = mixdog_rt::utc_now!().timestamp_millis();
        let expired_activity_ms = base_ms - 8 * DAY_MS;
        let not_due_activity_ms = base_ms - 2 * DAY_MS;

        // Seed real sessions and checkpoints, then restart the composed core so expiry runs against
        // persisted disk state with no background start-capture tasks in flight.
        let (expired_shadow_dir, kept_shadow_dir) = {
            let core = compose_core(&tokens, &data, &base).await;
            for (id, header) in [
                (
                    EXPIRED,
                    json!({
                        "cwd": expired_repo_text,
                        "title": "Expired checkpoint retention session",
                        "sourceType": "lead",
                        "createdAt": expired_activity_ms,
                        "updatedAt": expired_activity_ms,
                        "lastUsedAt": expired_activity_ms,
                    }),
                ),
                (
                    NOT_DUE,
                    json!({
                        "cwd": kept_repo_text,
                        "title": "Not-due archived checkpoint session",
                        "sourceType": "lead",
                        "createdAt": not_due_activity_ms,
                        "updatedAt": not_due_activity_ms,
                        "lastUsedAt": not_due_activity_ms,
                    }),
                ),
                (
                    SURVIVOR,
                    json!({
                        "cwd": kept_repo_text,
                        "title": "Surviving favorite checkpoint session",
                        "sourceType": "lead",
                        "createdAt": base_ms,
                        "updatedAt": base_ms,
                        "lastUsedAt": base_ms,
                        "favoriteAt": base_ms,
                    }),
                ),
            ] {
                core.real
                    .directory
                    .create_with_id(ThreadId::from(id), header.as_object().cloned().unwrap(), json!({}))
                    .await
                    .unwrap_or_else(|error| panic!("create {id}: {error:?}"));
                core.real.directory.release(&ThreadId::from(id)).await;
            }

            let review: &dyn TurnReviewApi = core.real.turn_review.as_ref();
            save_checkpoint(review, &expired_repo, EXPIRED, "cp_expired", "expired.txt", b"expired before\n", b"expired after\n").await;
            let exclusive_shadows = shadow_dirs(&data);
            assert_eq!(exclusive_shadows.len(), 1, "expected one exclusive shadow dir: {exclusive_shadows:?}");
            let expired_shadow_dir = exclusive_shadows[0].clone();
            save_checkpoint(review, &kept_repo, EXPIRED, "cp_expired_shared", "shared_expired.txt", b"shared expired before\n", b"shared expired after\n")
                .await;
            save_checkpoint(review, &kept_repo, NOT_DUE, "cp_not_due", "not_due.txt", b"not due before\n", b"not due after\n").await;
            save_checkpoint(review, &kept_repo, SURVIVOR, "cp_survivor", "survivor.txt", b"survivor before\n", b"survivor after\n").await;
            let all_shadows = shadow_dirs(&data);
            assert_eq!(all_shadows.len(), 2, "expected exclusive and shared shadow dirs: {all_shadows:?}");
            let kept_shadow_dir = all_shadows.into_iter().find(|path| path != &expired_shadow_dir).expect("shared shadow dir");

            stop_core(core).await;
            (expired_shadow_dir, kept_shadow_dir)
        };

        let core = compose_core(&tokens, &data, &base).await;
        let policy = core.real.config.session_retention().expect("default session retention policy is valid");
        assert_eq!(policy.auto_archive_days, 7, "default auto-archive window is 7 days");
        assert_eq!(policy.auto_delete_days, 30, "default auto-delete window is 30 days");
        assert!(core.real.config.session_auto_delete_checkpoints(), "default sessionAutoDeleteCheckpoints is enabled");

        let review: &dyn TurnReviewApi = core.real.turn_review.as_ref();
        assert_checkpoint_present(&core, review, EXPIRED, "cp_expired", "expired.txt", b"expired before\n").await;
        assert_checkpoint_present(&core, review, EXPIRED, "cp_expired_shared", "shared_expired.txt", b"shared expired before\n").await;
        assert_checkpoint_present(&core, review, NOT_DUE, "cp_not_due", "not_due.txt", b"not due before\n").await;
        assert_checkpoint_present(&core, review, SURVIVOR, "cp_survivor", "survivor.txt", b"survivor before\n").await;
        let expired_usage_before = review.project_undo_snapshots_usage(&expired_repo_text).await.expect("expired repo usage before");
        assert!(expired_usage_before.exists && expired_usage_before.bytes > 0 && !expired_usage_before.busy, "{expired_usage_before:?}");
        let kept_usage_before = review.project_undo_snapshots_usage(&kept_repo_text).await.expect("kept repo usage before");
        assert!(kept_usage_before.exists && kept_usage_before.bytes > 0 && !kept_usage_before.busy, "{kept_usage_before:?}");

        let expired_key = sha256_hex(EXPIRED.as_bytes());
        let not_due_key = sha256_hex(NOT_DUE.as_bytes());
        let survivor_key = sha256_hex(SURVIVOR.as_bytes());
        assert_eq!(read_shadow_owners(&expired_shadow_dir), HashSet::from([expired_key.clone()]));
        let shared_owners_before = read_shadow_owners(&kept_shadow_dir);
        assert!(shared_owners_before.contains(&expired_key), "expired session owns shared shadow before purge: {shared_owners_before:?}");
        assert!(shared_owners_before.contains(&not_due_key), "non-due session owns shared shadow before purge: {shared_owners_before:?}");
        assert!(shared_owners_before.contains(&survivor_key), "survivor session owns shared shadow before purge: {shared_owners_before:?}");

        let record = Arc::new(ConfigArchiveRetention::new(core.real.config.clone(), Arc::new(move || base_ms)));
        let retention_logs: Arc<Mutex<Vec<String>>> = Arc::default();
        let log_sink = retention_logs.clone();
        let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| {
            log_sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(line.to_owned());
        });
        let auto = DirectoryAutoRetention::new(
            core.real.directory.clone(),
            core.real.catalog_index.clone(),
            core.real.config.clone(),
            record,
            core.real.domains.clone(),
            core.real.archive_trees.clone(),
            log,
        );

        let cancel = mixdog_rt::CancellationToken::new();
        let gate = Arc::new(AdmissionGate::default());
        let mut pending = HashSet::new();

        let report1 = run_retention_pass(auto.as_ref(), base_ms as f64, &cancel, &gate, &mut pending).await;
        assert_eq!(report1.archived, vec![EXPIRED.to_owned()], "8-day inactive session auto-archives: {report1:?}");
        assert!(report1.deleted.is_empty(), "newly archived session is not deleted yet: {report1:?}");
        assert!(report1.refused.is_empty() && report1.failed == 0, "clean archive pass: {report1:?}");
        assert_checkpoint_present(&core, review, EXPIRED, "cp_expired", "expired.txt", b"expired before\n").await;
        assert_checkpoint_present(&core, review, EXPIRED, "cp_expired_shared", "shared_expired.txt", b"shared expired before\n").await;

        let expired_header = core.real.directory.stored_header(&ThreadId::from(EXPIRED)).await.expect("archived session remains stored");
        let expired_archived_at = core.real.directory.archive_state(EXPIRED, &expired_header).archived_at.expect("archived session carries archivedAt");
        let delete_anchor = expired_archived_at.max(base_ms as f64);

        // Archive NOT_DUE 10 days after EXPIRED's anchor so it is archived, yet only 20 days old at EXPIRED's 30-day expiry.
        let not_due_header = core.real.directory.stored_header(&ThreadId::from(NOT_DUE)).await.expect("non-due session is stored");
        let not_due_archived_at = delete_anchor + (10 * DAY_MS) as f64;
        assert!(
            core.real
                .directory
                .mark_archived(NOT_DUE, &not_due_header, Mark::Archive(Box::new(move || not_due_archived_at)))
                .await
                .expect("archive non-due session"),
            "non-due session transitioned to archived"
        );

        let report2 = run_retention_pass(auto.as_ref(), delete_anchor + (29 * DAY_MS) as f64, &cancel, &gate, &mut pending).await;
        assert!(report2.archived.is_empty() && report2.deleted.is_empty(), "nothing due at 29 days: {report2:?}");
        assert_checkpoint_present(&core, review, EXPIRED, "cp_expired", "expired.txt", b"expired before\n").await;
        assert_checkpoint_present(&core, review, NOT_DUE, "cp_not_due", "not_due.txt", b"not due before\n").await;
        assert_checkpoint_present(&core, review, SURVIVOR, "cp_survivor", "survivor.txt", b"survivor before\n").await;

        let report3 = run_retention_pass(auto.as_ref(), delete_anchor + (30 * DAY_MS) as f64, &cancel, &gate, &mut pending).await;
        let logs = retention_logs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        assert!(report3.archived.is_empty(), "no extra archives at expiry: {report3:?}; logs={logs:?}");
        assert_eq!(report3.deleted, vec![EXPIRED.to_owned()], "expired archived session auto-deletes at 30 days: {report3:?}; logs={logs:?}");
        assert!(
            report3.kept_for_worktree.is_empty() && report3.skipped.is_empty() && report3.refused.is_empty() && report3.failed == 0,
            "clean expiry delete pass: {report3:?}; logs={logs:?}"
        );
        // `report.failed` omits checkpoint-purge drain failures after record removal.
        assert!(!logs.iter().any(|line| line.contains("auto-retention failed")), "checkpoint purge delivery logged a failure: {logs:?}");

        assert!(core.real.directory.stored_header(&ThreadId::from(EXPIRED)).await.is_none(), "expired session header removed");
        assert_eq!(core.real.catalog_index.deleted(EXPIRED).await.expect("index deleted query"), None, "expired session physically purged from index");
        assert!(core.real.catalog_index.is_purged_and_unreferenced(EXPIRED).await.expect("purged query"), "expired session is purged and unreferenced");
        assert!(!data.join("sessions").join(EXPIRED).exists(), "expired session folder physically removed");
        assert!(
            !core.real.catalog_index.has_auto_delete_checkpoint_intents().await.expect("checkpoint intent query"),
            "no unpurged checkpoint intent remains; logs={logs:?}"
        );
        assert!(pending_checkpoint_purges(&tokens, &data).await.is_empty(), "no durable checkpoint-purge handoff remains; logs={logs:?}");
        let marker_path = data.join(mixdog_store::checkpoint_purges::CHECKPOINT_PURGES_DIR).join(mixdog_store::checkpoint_purges::marker_file_name(EXPIRED));
        assert!(!marker_path.exists(), "expired handoff marker must be acknowledged and removed: {}; logs={logs:?}", marker_path.display());

        let expired_changes = turn_changes_via_rpc(&core, EXPIRED, "cp_expired").await;
        assert_eq!(expired_changes["status"], "missing", "expired session loses exclusive turn change record: {expired_changes}; logs={logs:?}");
        assert_eq!(expired_changes["files"], json!([]), "expired session lists no exclusive turn files: {expired_changes}");
        let expired_shared_changes = turn_changes_via_rpc(&core, EXPIRED, "cp_expired_shared").await;
        assert_eq!(
            expired_shared_changes["status"], "missing",
            "expired session loses shared-repo turn change record: {expired_shared_changes}; logs={logs:?}"
        );
        assert_eq!(expired_shared_changes["files"], json!([]), "expired session lists no shared-repo turn files: {expired_shared_changes}");
        // Raw recovery blobs stay under the separate GC lifecycle; assert only session-scoped read unavailability here.
        assert_eq!(
            review.read_recovery_blob(EXPIRED, "cp_expired", "expired.txt").await.expect("read expired recovery blob"),
            None,
            "expired session's exclusive recovery read is unavailable after purge; logs={logs:?}"
        );
        assert_eq!(
            review.read_recovery_blob(EXPIRED, "cp_expired_shared", "shared_expired.txt").await.expect("read expired shared recovery blob"),
            None,
            "expired session's shared-repo recovery read is unavailable after purge; logs={logs:?}"
        );
        assert!(!expired_shadow_dir.exists(), "expired exclusive shadow dir was physically removed: {}; logs={logs:?}", expired_shadow_dir.display());
        assert_eq!(shadow_dirs(&data), vec![kept_shadow_dir.clone()], "only the shared shadow dir remains; logs={logs:?}");
        let expired_usage_after = review.project_undo_snapshots_usage(&expired_repo_text).await.expect("expired repo usage after");
        assert!(
            !expired_usage_after.exists && expired_usage_after.bytes == 0,
            "expired session's exclusive shadow storage is reclaimed: {expired_usage_after:?}; logs={logs:?}"
        );

        let kept_not_due = core.real.directory.stored_header(&ThreadId::from(NOT_DUE)).await.expect("non-due session remains stored");
        assert!(core.real.directory.archive_state(NOT_DUE, &kept_not_due).archived(), "non-due session remains archived");
        let kept_survivor = core.real.directory.stored_header(&ThreadId::from(SURVIVOR)).await.expect("survivor session remains stored");
        assert!(!core.real.directory.archive_state(SURVIVOR, &kept_survivor).archived(), "survivor session remains active");

        assert_checkpoint_present(&core, review, NOT_DUE, "cp_not_due", "not_due.txt", b"not due before\n").await;
        assert_checkpoint_present(&core, review, SURVIVOR, "cp_survivor", "survivor.txt", b"survivor before\n").await;
        let shared_owners_after = read_shadow_owners(&kept_shadow_dir);
        assert!(!shared_owners_after.contains(&expired_key), "expired owner removed from shared shadow manifest: {shared_owners_after:?}; logs={logs:?}");
        assert!(shared_owners_after.contains(&not_due_key), "non-due owner kept in shared shadow manifest: {shared_owners_after:?}");
        assert!(shared_owners_after.contains(&survivor_key), "survivor owner kept in shared shadow manifest: {shared_owners_after:?}");
        let kept_usage_after = review.project_undo_snapshots_usage(&kept_repo_text).await.expect("kept repo usage after");
        assert!(kept_usage_after.exists && kept_usage_after.bytes > 0, "shared shadow storage stays intact for surviving sessions: {kept_usage_after:?}");

        assert_eq!(std::fs::read(expired_repo.join("expired.txt")).unwrap(), b"expired after\n");
        assert_eq!(std::fs::read(kept_repo.join("shared_expired.txt")).unwrap(), b"shared expired after\n");
        assert_eq!(std::fs::read(kept_repo.join("not_due.txt")).unwrap(), b"not due after\n");
        assert_eq!(std::fs::read(kept_repo.join("survivor.txt")).unwrap(), b"survivor after\n");

        drop(auto);
        stop_core(core).await;
    });
}
