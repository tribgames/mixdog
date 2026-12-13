#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "pins over real git repos and the recovery store on disk")]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_core_api::turn_review::ChangesRead;
use mixdog_core_api::turn_review::RecoveryExcludedReason;
use mixdog_core_api::turn_review::RecoveryPathState;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_api::turn_review::TurnUndoPathOutcome;
use mixdog_core_api::turn_review::TurnUndoPathStatus;

use super::super::ports::ExcludedPathEntry;
use super::super::ports::ShadowDiffEntry;
use super::super::recovery_fs::LiveInspectMeta;
use super::super::recovery_fs::sha256_hex;
use super::super::service::TurnReview;
use super::super::testing::review_at;
use super::super::tests::copy_tree;
use super::super::tests::plain;
use super::super::tests::seeded_git_repo_template;
use super::PlannedOp;
use super::RecoveryBlobRef;
use super::RecoveryCrashPoint;
use super::RecoveryIntentRecord;
use super::RecoveryPathEntry;
use super::RecoveryTestHooks;
use super::excluded_path_entry;
use super::intent_paths_for;
use super::recovery_blob_path;
use super::recovery_end_state;
use super::recovery_intent_path;
use super::tool_check_end_state;

// ── Turn-end states decided at seal ─────────────────────────────────────────

fn diff(status: &str, new_oid: Option<&str>) -> ShadowDiffEntry {
    ShadowDiffEntry {
        raw_path: b"f.txt".to_vec(),
        rel_path: Some("f.txt".to_owned()),
        status: status.to_owned(),
        old_mode: Some("100644".to_owned()),
        new_mode: new_oid.map(|_| "100644".to_owned()),
        old_oid: Some("old-oid".to_owned()),
        new_oid: new_oid.map(str::to_owned),
    }
}

fn live_file(sha: &str, size: u64) -> LiveInspectMeta {
    LiveInspectMeta::RegularFile { sha256: sha.to_owned(), lf_sha256: sha.to_owned(), size, mode: 0o644, file_id: None }
}

fn present(sha: &str, size: u64, git_oid: Option<&str>) -> RecoveryPathState {
    RecoveryPathState::Present { sha256: sha.to_owned(), size, mode: Some(0o644), git_oid: git_oid.map(str::to_owned), blob_stored: false }
}

fn excluded(reason: RecoveryExcludedReason, detail: &str) -> RecoveryPathState {
    RecoveryPathState::Excluded { reason, detail: detail.to_owned() }
}

#[test]
fn recovery_end_state_ranks_end_exclusion_then_new_ignore_then_sealed_deletion() {
    let end_ex = ExcludedPathEntry { reason: RecoveryExcludedReason::Unreadable, detail: "locked".to_owned(), stamp: None };
    let deleted = diff("D", None);
    let live = live_file("live", 4);
    let sealed = || Some(present("sealed", 4, None));

    assert_eq!(recovery_end_state(Some(&end_ex), true, Some(&deleted), sealed(), Some(&live), 10), excluded(RecoveryExcludedReason::Unreadable, "locked"));
    assert_eq!(
        recovery_end_state(None, true, Some(&deleted), sealed(), Some(&live), 10),
        excluded(RecoveryExcludedReason::IgnoredRuleChanged, "file became ignored by ignore rules")
    );
    // A file recreated after seal keeps the sealed deletion as the turn's end.
    assert_eq!(recovery_end_state(None, false, Some(&deleted), sealed(), Some(&live), 10), RecoveryPathState::Absent);
}

#[test]
fn recovery_end_state_takes_the_sealed_state_within_the_file_limit() {
    let modified = diff("M", Some("new-oid"));
    let live = live_file("live", 4);
    assert_eq!(
        recovery_end_state(None, false, Some(&modified), Some(present("sealed", 10, Some("new-oid"))), Some(&live), 10),
        present("sealed", 10, Some("new-oid"))
    );
    assert_eq!(
        recovery_end_state(None, false, Some(&modified), Some(present("sealed", 11, Some("new-oid"))), Some(&live), 10),
        excluded(RecoveryExcludedReason::OverSizeLimit, "file grew past 10 bytes limit (11 bytes)")
    );
}

#[test]
fn recovery_end_state_without_a_sealed_state_reads_the_live_file() {
    let modified = diff("M", Some("new-oid"));
    let end = |live: Option<&LiveInspectMeta>| recovery_end_state(None, false, Some(&modified), None, live, 10);

    assert_eq!(end(None), RecoveryPathState::Absent);
    assert_eq!(end(Some(&LiveInspectMeta::Absent)), RecoveryPathState::Absent);
    assert_eq!(end(Some(&live_file("live", 5))), present("live", 5, Some("new-oid")));
    assert_eq!(end(Some(&live_file("live", 11))), excluded(RecoveryExcludedReason::OverSizeLimit, "file grew past 10 bytes limit (11 bytes)"));
    assert_eq!(
        end(Some(&LiveInspectMeta::OverSizeLimit { size: 99 })),
        excluded(RecoveryExcludedReason::OverSizeLimit, "file grew past 10 bytes limit (99 bytes)")
    );
    assert_eq!(end(Some(&LiveInspectMeta::Unreadable("u".to_owned()))), excluded(RecoveryExcludedReason::Unreadable, "u"));
    assert_eq!(end(Some(&LiveInspectMeta::SharingViolation("s".to_owned()))), excluded(RecoveryExcludedReason::Unreadable, "s"));
    assert_eq!(end(Some(&LiveInspectMeta::NonRegular("n".to_owned()))), excluded(RecoveryExcludedReason::NonRegularFile, "n"));
    assert_eq!(end(Some(&LiveInspectMeta::Unsafe("x".to_owned()))), excluded(RecoveryExcludedReason::UnsafePath, "x"));
    assert_eq!(
        end(Some(&LiveInspectMeta::CaseAliasConflict { expected: "A.txt".to_owned(), found: "a.txt".to_owned() })),
        excluded(RecoveryExcludedReason::UnsafePath, "case-insensitive alias conflict: expected A.txt, found a.txt")
    );
}

#[test]
fn tool_check_end_state_prefers_the_sealed_state_then_a_sealed_deletion() {
    let deleted = diff("D", None);
    let live = live_file("live", 4);
    let sealed = present("sealed", 4, None);
    assert_eq!(tool_check_end_state(Some(&sealed), Some(&deleted), None, false, Some(&live)), sealed);
    assert_eq!(tool_check_end_state(None, Some(&deleted), None, false, Some(&live)), RecoveryPathState::Absent);

    // An excluded or newly ignored end is no deletion: the live file is what the tool must explain.
    let end_ex = ExcludedPathEntry { reason: RecoveryExcludedReason::OverSizeLimit, detail: String::new(), stamp: None };
    assert_eq!(tool_check_end_state(None, Some(&deleted), Some(&end_ex), false, Some(&live)), present("live", 4, None));
    assert_eq!(tool_check_end_state(None, Some(&deleted), None, true, Some(&live)), present("live", 4, None));
}

#[test]
fn tool_check_end_state_reads_the_live_file_with_no_size_limit() {
    let modified = diff("M", Some("new-oid"));
    let end = |live: Option<&LiveInspectMeta>| tool_check_end_state(None, Some(&modified), None, false, live);
    let unavailable = excluded(RecoveryExcludedReason::Unreadable, "unavailable for tool check");

    assert_eq!(end(None), RecoveryPathState::Absent);
    assert_eq!(end(Some(&LiveInspectMeta::Absent)), RecoveryPathState::Absent);
    assert_eq!(end(Some(&live_file("live", 50_000_000))), present("live", 50_000_000, Some("new-oid")));
    assert_eq!(end(Some(&LiveInspectMeta::OverSizeLimit { size: 99 })), unavailable);
    assert_eq!(end(Some(&LiveInspectMeta::Unsafe("x".to_owned()))), unavailable);
    assert_eq!(end(Some(&LiveInspectMeta::SharingViolation("s".to_owned()))), unavailable);
}

// ── Intent journal rows ─────────────────────────────────────────────────────

fn entry(rel: &str) -> RecoveryPathEntry {
    excluded_path_entry(rel.to_owned(), RecoveryExcludedReason::UnsafePath, String::new())
}

fn blob(sha: &str) -> RecoveryBlobRef {
    RecoveryBlobRef { sha256: sha.to_owned(), size: 3, mode: 0o644 }
}

#[test]
fn intent_rows_cover_only_filesystem_effects_with_their_stage_and_displacement_names() {
    let planned = vec![
        PlannedOp::Skip(TurnUndoPathOutcome {
            path: "skip.txt".to_owned(),
            old_path: None,
            status: TurnUndoPathStatus::AlreadyInTargetState,
            exactness: None,
            earlier_version_available: false,
            earlier_blob_id: None,
            detail: None,
            excluded_reason: None,
        }),
        PlannedOp::AlreadyDesired { entry: entry("done.txt"), reapply_absent: true },
        PlannedOp::CreateAbsent {
            entry: entry("dir/new.txt"),
            bytes: b"new".to_vec(),
            mode: 0o644,
            exactness: None,
            expected_after: blob("after-c"),
            reapply_absent: true,
        },
        PlannedOp::ReplacePresent {
            entry: entry("mod.txt"),
            expected_before: blob("before-r"),
            new_bytes: b"old".to_vec(),
            new_mode: 0o644,
            exactness: None,
            expected_after: blob("after-r"),
            reapply_blob: Some(blob("before-r")),
        },
        PlannedOp::RemovePresent { entry: entry("gone.txt"), expected_before: blob("before-x"), exactness: None, reapply_blob: None },
    ];

    let (rows, names) = intent_paths_for(&planned);

    assert_eq!(rows.iter().map(|r| r.rel_path.as_str()).collect::<Vec<_>>(), ["dir/new.txt", "mod.txt", "gone.txt"]);
    assert!(rows.iter().all(|r| !r.completed && r.outcome.is_none() && r.stage_file_id.is_none()), "{rows:?}");
    assert_eq!(names.len(), 3);
    for row in &rows {
        assert_eq!(names.get(&row.rel_path), Some(&(row.stage_name.clone(), row.disp_name.clone())), "{row:?}");
    }

    let create = &rows[0];
    assert_eq!((create.expected_before.as_ref(), create.expected_after.as_ref(), create.reapply_blob.as_ref()), (None, Some(&blob("after-c")), None));
    assert!(create.reapply_absent);
    assert!(create.stage_name.as_deref().is_some_and(|n| n.starts_with(".mixdog-rec-") && n.ends_with("-newtxt.tmp")), "{create:?}");
    assert_eq!(create.disp_name, None);

    let replace = &rows[1];
    assert_eq!(
        (replace.expected_before.as_ref(), replace.expected_after.as_ref(), replace.reapply_blob.as_ref()),
        (Some(&blob("before-r")), Some(&blob("after-r")), Some(&blob("before-r")))
    );
    assert!(!replace.reapply_absent);
    assert!(replace.stage_name.as_deref().is_some_and(|n| n.ends_with("-modtxt.tmp")), "{replace:?}");
    assert!(replace.disp_name.as_deref().is_some_and(|n| n.starts_with(".mixdog-rec-") && n.ends_with("-disp.tmp")), "{replace:?}");

    let remove = &rows[2];
    assert_eq!((remove.expected_before.as_ref(), remove.expected_after.as_ref(), remove.reapply_blob.as_ref()), (Some(&blob("before-x")), None, None));
    assert!(!remove.reapply_absent);
    assert_eq!(remove.stage_name, None);
    assert!(remove.disp_name.as_deref().is_some_and(|n| n.starts_with(".mixdog-rec-") && n.ends_with("-rm.tmp")), "{remove:?}");
}

// ── What a crash between undo phases leaves on disk ─────────────────────────

struct SealedTurn {
    _dir: tempfile::TempDir,
    ws: PathBuf,
    review: TurnReview,
}

/// A sealed turn of shell changes to a seeded repository: `a.txt` modified, `b.txt` deleted.
async fn sealed_shell_turn(checkpoint: &str) -> SealedTurn {
    let template = seeded_git_repo_template("recovery-phase-boundaries", true, &[("a.txt", b"a-orig\n"), ("b.txt", b"b-orig\n")]);
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&template.join("repo"), &ws);
    std::fs::create_dir_all(&data).unwrap();
    let ws_text = plain(&ws);
    let review = review_at(&data);

    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: checkpoint.to_owned() }).await.expect("begin_turn token");
    let start_capture = review.inner.tracker_of("s1").and_then(|t| t.start_recovery()).and_then(|sr| sr.background_done.lock().unwrap().clone());
    if let Some(mut rx) = start_capture {
        rx.wait_for(|done| *done).await.expect("start raw capture watch closed");
    }
    std::fs::write(ws.join("a.txt"), b"a-shell\n").unwrap();
    std::fs::remove_file(ws.join("b.txt")).unwrap();
    review.note_change(Some(&[ws_text.clone()]));
    assert!(review.complete_turn("s1", Some(&token)).await, "complete_turn must seal");
    SealedTurn { _dir: dir, ws, review }
}

impl SealedTurn {
    async fn undo_crashing_at(&self, checkpoint: &str, point: RecoveryCrashPoint) {
        self.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks { crash_at: std::sync::Mutex::new(Some(point)), ..Default::default() })));
        let listed = self.review.turn_changes("s1", ChangesRead { checkpoint_id: checkpoint.to_owned(), patch: false, file: None }).await.unwrap();
        let rev = listed["revision"].as_f64().unwrap();
        let err = self.review.revert_turn_changes("s1", checkpoint, None, rev).await.unwrap_err();
        assert!(err.message.contains("simulated crash"), "{point:?}: {err}");
    }

    fn intent(&self, checkpoint: &str) -> Option<RecoveryIntentRecord> {
        let bytes = std::fs::read(recovery_intent_path(self.review.store().root(), "s1", checkpoint)).ok()?;
        Some(serde_json::from_slice(&bytes).expect("intent journal parses"))
    }

    fn blob_stored(&self, bytes: &[u8]) -> bool {
        recovery_blob_path(self.review.store().root(), &sha256_hex(bytes)).is_file()
    }

    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.ws.join(rel)).ok()
    }

    fn stage_siblings(&self) -> Vec<String> {
        stage_siblings_in(&self.ws)
    }
}

fn stage_siblings_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".mixdog-rec-")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_after_planning_leaves_the_reapply_blob_and_no_journal_or_workspace_change() {
    let turn = sealed_shell_turn("cp-after-blob").await;
    assert!(!turn.blob_stored(b"a-shell\n"), "seal stores start bytes only");

    turn.undo_crashing_at("cp-after-blob", RecoveryCrashPoint::AfterBlobWrite).await;

    assert!(turn.blob_stored(b"a-shell\n"), "planning stores the bytes undo replaces before anything else");
    assert_eq!(turn.intent("cp-after-blob"), None, "no journal before planning ends");
    assert_eq!(turn.read("a.txt").as_deref(), Some(b"a-shell\n".as_slice()));
    assert_eq!(turn.read("b.txt"), None);
    assert!(turn.stage_siblings().is_empty(), "{:?}", turn.stage_siblings());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_after_the_journal_leaves_every_planned_row_and_an_untouched_workspace() {
    let turn = sealed_shell_turn("cp-after-intent").await;

    turn.undo_crashing_at("cp-after-intent", RecoveryCrashPoint::AfterIntentWrite).await;

    let intent = turn.intent("cp-after-intent").expect("journal written before the first filesystem effect");
    assert_eq!((intent.session_id.as_str(), intent.checkpoint_id.as_str(), intent.direction.as_str()), ("s1", "cp-after-intent", "undo"));
    assert_eq!(intent.paths.iter().map(|p| p.rel_path.as_str()).collect::<Vec<_>>(), ["a.txt", "b.txt"]);
    assert!(intent.paths.iter().all(|p| !p.completed && p.outcome.is_none()), "{intent:?}");

    let a = &intent.paths[0];
    assert_eq!(a.expected_before.as_ref().map(|b| b.sha256.clone()), Some(sha256_hex(b"a-shell\n")));
    assert_eq!(a.expected_after.as_ref().map(|b| b.sha256.clone()), Some(sha256_hex(b"a-orig\n")));
    assert_eq!(a.reapply_blob, a.expected_before);
    assert!(a.stage_name.is_some() && a.disp_name.is_some(), "{a:?}");

    let b = &intent.paths[1];
    assert_eq!(b.expected_before, None);
    assert_eq!(b.expected_after.as_ref().map(|b| b.sha256.clone()), Some(sha256_hex(b"b-orig\n")));
    assert!(!b.reapply_absent);
    assert!(b.stage_name.is_some() && b.disp_name.is_none(), "{b:?}");

    assert_eq!(turn.read("a.txt").as_deref(), Some(b"a-shell\n".as_slice()));
    assert_eq!(turn.read("b.txt"), None);
    assert!(turn.stage_siblings().is_empty(), "stage names are only reserved: {:?}", turn.stage_siblings());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_after_the_first_effect_leaves_its_journal_row_open() {
    let turn = sealed_shell_turn("cp-after-effect").await;

    turn.undo_crashing_at("cp-after-effect", RecoveryCrashPoint::AfterFsEffectBeforeCompletion).await;

    assert_eq!(turn.read("a.txt").as_deref(), Some(b"a-orig\n".as_slice()), "the first planned path was restored");
    assert_eq!(turn.read("b.txt"), None, "the second planned path was not reached");
    let intent = turn.intent("cp-after-effect").expect("journal outlives the crash");
    assert_eq!(intent.paths.iter().map(|p| (p.rel_path.as_str(), p.completed)).collect::<Vec<_>>(), [("a.txt", false), ("b.txt", false)]);
}
