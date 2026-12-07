#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "integration tests against real workspace files")]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::CallChangeModes;
use mixdog_core_api::turn_review::ChangesRead;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_api::turn_review::TurnToken;
use mixdog_core_api::turn_review::UndoCheckpointDisposition;
use mixdog_core_api::turn_review::UndoPathClass;
use mixdog_core_api::turn_review::UndoPreviewFileState;
use mixdog_core_api::turn_review::UndoReclaimTarget;
use mixdog_core_api::turn_review::UndoReviewStateClass;
use mixdog_core_api::turn_review::UndoRollbackPathStatus;
use mixdog_core_api::turn_review::UndoToPointCheckpoint;
use mixdog_core_api::turn_review::UndoToPointError;
use mixdog_core_api::turn_review::UndoToPointPrepareRequest;
use mixdog_core_api::turn_review::UndoToPointPreviewRequest;
use mixdog_core_api::turn_review::UndoToPointRefusalReason;
use serde_json::Value;

use super::service::TurnReview;
use super::testing::review_at;
use super::tests::plain;
use super::undo_to_point::UndoTestHooks;

struct Rig {
    _ws_dir: tempfile::TempDir,
    _data_dir: Option<tempfile::TempDir>,
    ws: PathBuf,
    data: PathBuf,
    ws_text: String,
    review: TurnReview,
    generation: u64,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
        let (ws, data) = (base.join("ws"), base.join("data"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let ws_text = plain(&ws);
        let review = review_at(&data);
        Self { _ws_dir: dir, _data_dir: None, ws, data, ws_text, review, generation: 0 }
    }

    fn from_dirs(ws_dir: tempfile::TempDir, data_dir: tempfile::TempDir) -> Self {
        let ws = PathBuf::from(plain(&ws_dir.path().canonicalize().unwrap())).join("ws");
        let data = PathBuf::from(plain(&data_dir.path().canonicalize().unwrap())).join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let ws_text = plain(&ws);
        let review = review_at(&data);
        Self { _ws_dir: ws_dir, _data_dir: Some(data_dir), ws, data, ws_text, review, generation: 0 }
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.ws.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.ws.join(rel)).ok()
    }

    fn exists(&self, rel: &str) -> bool {
        self.ws.join(rel).exists()
    }

    async fn begin(&mut self, checkpoint: &str) {
        let token = self.review.begin_turn(&self.ws_text, "s1", TurnOpen { checkpoint_id: checkpoint.to_owned() }).await.expect("begin_turn");
        assert_eq!(token.checkpoint_id, checkpoint);
        self.generation = token.generation;
    }

    async fn seal(&self, checkpoint: &str) {
        let token = TurnToken { generation: self.generation, checkpoint_id: checkpoint.to_owned() };
        assert!(self.review.complete_turn("s1", Some(&token)).await);
    }

    fn file_mode(&self, rel: &str) -> Option<u32> {
        let meta = std::fs::metadata(self.ws.join(rel)).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Some(meta.permissions().mode() & 0o777)
        }
        #[cfg(windows)]
        {
            Some(if meta.permissions().readonly() { 0o444 } else { 0o644 })
        }
    }

    async fn edit(&self, rel: &str, after: Option<&str>) {
        self.edit_with_created_dirs(rel, after, Vec::new()).await;
    }

    async fn edit_with_created_dirs(&self, rel: &str, after: Option<&str>, created_dirs: Vec<String>) {
        let before = self.read(rel).map_or(ReviewContent::Absent, |t| ReviewContent::bytes(t.into_bytes()));
        let before_mode = self.file_mode(rel);
        let full = self.ws.join(rel);
        match after {
            Some(text) => self.write(rel, text),
            None => std::fs::remove_file(&full).unwrap(),
        }
        let after_content = after.map_or(ReviewContent::Absent, |t| ReviewContent::bytes(t.as_bytes().to_vec()));
        let after_mode = after.and_then(|_| self.file_mode(rel));
        let change = CallChange { path: plain(&full), new_path: None, before, after: after_content };
        self.review.record_tool_changes_with_modes("s1", &self.ws_text, vec![(change, CallChangeModes { before_mode, after_mode, created_dirs })]).await;
    }

    async fn edit_with_explicit_modes(&self, rel: &str, after: Option<&str>, before_mode: Option<u32>, after_mode: Option<u32>) {
        let before = self.read(rel).map_or(ReviewContent::Absent, |t| ReviewContent::bytes(t.into_bytes()));
        let full = self.ws.join(rel);
        match after {
            Some(text) => self.write(rel, text),
            None => std::fs::remove_file(&full).unwrap(),
        }
        let after_content = after.map_or(ReviewContent::Absent, |t| ReviewContent::bytes(t.as_bytes().to_vec()));
        let change = CallChange { path: plain(&full), new_path: None, before, after: after_content };
        self.review
            .record_tool_changes_with_modes("s1", &self.ws_text, vec![(change, CallChangeModes { before_mode, after_mode, created_dirs: Vec::new() })])
            .await;
    }

    async fn rename(&self, old_rel: &str, new_rel: &str, after: &str) {
        let before = self.read(old_rel).map_or(ReviewContent::Absent, |t| ReviewContent::bytes(t.into_bytes()));
        let before_mode = self.file_mode(old_rel);
        let old_full = self.ws.join(old_rel);
        let new_full = self.ws.join(new_rel);
        std::fs::remove_file(&old_full).unwrap();
        self.write(new_rel, after);
        let after_mode = self.file_mode(new_rel);
        let change = CallChange { path: plain(&old_full), new_path: Some(plain(&new_full)), before, after: ReviewContent::bytes(after.as_bytes().to_vec()) };
        self.review
            .record_tool_changes_with_modes("s1", &self.ws_text, vec![(change, CallChangeModes { before_mode, after_mode, created_dirs: Vec::new() })])
            .await;
    }

    async fn changes(&self, checkpoint: &str) -> serde_json::Map<String, Value> {
        self.review.turn_changes("s1", ChangesRead { checkpoint_id: checkpoint.to_owned(), patch: false, file: None }).await.unwrap()
    }

    /// Simulates a hard crash + fresh process restart against the same disk directories.
    async fn fresh_process(&mut self) {
        self.review.inner.baselines.settle().await;
        self.review = review_at(&self.data);
    }

    fn prepare_req(&self, op_id: &str, cps: &[&str]) -> UndoToPointPrepareRequest {
        UndoToPointPrepareRequest {
            operation_id: op_id.to_owned(),
            session_id: "s1".to_owned(),
            checkpoints: cps.iter().map(|id| UndoToPointCheckpoint { checkpoint_id: (*id).to_owned(), owner_session_id: None }).collect(),
            worktree_root: Some(self.ws_text.clone()),
            force_all_modified: false,
            force_paths: Vec::new(),
        }
    }

    fn prepare_req_forced(&self, op_id: &str, cps: &[&str], force_all_modified: bool, force_paths: &[&str]) -> UndoToPointPrepareRequest {
        UndoToPointPrepareRequest {
            operation_id: op_id.to_owned(),
            session_id: "s1".to_owned(),
            checkpoints: cps.iter().map(|id| UndoToPointCheckpoint { checkpoint_id: (*id).to_owned(), owner_session_id: None }).collect(),
            worktree_root: Some(self.ws_text.clone()),
            force_all_modified,
            force_paths: force_paths.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn preview_req(&self, cps: &[&str]) -> UndoToPointPreviewRequest {
        UndoToPointPreviewRequest {
            session_id: "s1".to_owned(),
            checkpoints: cps.iter().map(|id| UndoToPointCheckpoint { checkpoint_id: (*id).to_owned(), owner_session_id: None }).collect(),
            worktree_root: Some(self.ws_text.clone()),
        }
    }
}

fn file_states(reply: &serde_json::Map<String, Value>) -> Vec<(String, String)> {
    reply["files"].as_array().unwrap().iter().map(|f| (f["path"].as_str().unwrap().to_owned(), f["state"].as_str().unwrap().to_owned())).collect()
}

fn assert_injected_crash(err: &UndoToPointError) {
    assert!(matches!(err, UndoToPointError::Io { detail } if detail.contains("injected crash")), "expected injected crash error, got {err:?}");
}

/// Two sequential turns editing the same file must revert newest-first to the original bytes,
/// with prepare leaving workspace untouched and reclaim cleaning operation storage.
#[tokio::test]
async fn undo_to_point_two_turns_editing_one_file() {
    let mut rig = Rig::new();
    rig.write("notes.txt", "line1\nline2\nline3\n");

    rig.begin("cp1").await;
    rig.edit("notes.txt", Some("line1\nline2-turn1\nline3\n")).await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("notes.txt", Some("line1\nline2-turn1\nline3-turn2\n")).await;
    rig.seal("cp2").await;

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-two-turns", &["cp2", "cp1"])).await.expect("prepare");
    assert_eq!(prepared.affected_paths, vec!["notes.txt"]);
    // Prepare must touch no workspace file.
    assert_eq!(rig.read("notes.txt").as_deref(), Some("line1\nline2-turn1\nline3-turn2\n"));

    let installed = rig.review.install_undo_to_point("s1", "op-two-turns").await.expect("install");
    assert_eq!(installed.installed_paths, vec!["notes.txt"]);
    assert_eq!(installed.reconciled_checkpoints, vec!["cp2", "cp1"]);
    assert_eq!(rig.read("notes.txt").as_deref(), Some("line1\nline2\nline3\n"));
    assert_eq!(file_states(&rig.changes("cp2").await), vec![("notes.txt".into(), "reverted".into())]);
    assert_eq!(file_states(&rig.changes("cp1").await), vec![("notes.txt".into(), "reverted".into())]);

    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-two-turns", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert!(reclaimed.removed_operation_dir);
    assert!(reclaimed.preserved_artifacts.is_empty());
}

/// Create, delete, and rename all reverse cleanly as one atomic unit and can be rolled back.
#[tokio::test]
async fn undo_to_point_create_delete_rename_and_rollback() {
    let mut rig = Rig::new();
    rig.write("deleted.txt", "was here\n");
    rig.write("old_name.txt", "rename body\n");

    rig.begin("cp1").await;
    rig.edit("created.txt", Some("brand new\n")).await;
    rig.edit("deleted.txt", None).await;
    rig.rename("old_name.txt", "new_name.txt", "rename body edited\n").await;
    rig.seal("cp1").await;

    assert!(rig.exists("created.txt"));
    assert!(!rig.exists("deleted.txt"));
    assert!(!rig.exists("old_name.txt"));
    assert!(rig.exists("new_name.txt"));

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-cdr", &["cp1"])).await.expect("prepare");
    for path in ["old_name.txt", "new_name.txt"] {
        assert!(
            prepared.checkpoints[0].reverted_paths.iter().any(|p| p == path),
            "reverting a rename changes {path}: {:?}",
            prepared.checkpoints[0].reverted_paths
        );
    }
    rig.review.install_undo_to_point("s1", "op-cdr").await.expect("install");

    assert!(!rig.exists("created.txt"));
    assert_eq!(rig.read("deleted.txt").as_deref(), Some("was here\n"));
    assert_eq!(rig.read("old_name.txt").as_deref(), Some("rename body\n"));
    assert!(!rig.exists("new_name.txt"));

    // Rollback restores everything back to post-turn state.
    let rb = rig.review.rollback_undo_to_point("s1", "op-cdr").await.expect("rollback");
    assert!(rb.clean);
    assert_eq!(rig.read("created.txt").as_deref(), Some("brand new\n"));
    assert!(!rig.exists("deleted.txt"));
    assert!(!rig.exists("old_name.txt"));
    assert_eq!(rig.read("new_name.txt").as_deref(), Some("rename body edited\n"));
    assert_eq!(file_states(&rig.changes("cp1").await).into_iter().all(|(_, s)| s == "applied"), true);
}

/// A turn already reverted from its card needs nothing and is recorded as AlreadyReverted;
/// a turn with no edits is recorded as NoEdits.
#[tokio::test]
async fn undo_to_point_previously_reverted_card_and_noop_turn() {
    let mut rig = Rig::new();
    rig.write("a.txt", "orig\n");

    rig.begin("cp1").await;
    rig.edit("a.txt", Some("turn1\n")).await;
    rig.seal("cp1").await;

    // Empty turn with no edits.
    rig.begin("cp2").await;
    rig.seal("cp2").await;

    // Revert cp1 via the existing card Undo.
    let rec = rig.changes("cp1").await;
    let rev = rec["revision"].as_f64().unwrap();
    rig.review.revert_turn_changes("s1", "cp1", None, rev).await.expect("card undo");
    assert_eq!(rig.read("a.txt").as_deref(), Some("orig\n"));

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-already", &["cp2", "cp1"])).await.expect("prepare");
    assert_eq!(prepared.checkpoints[0].checkpoint_id, "cp2");
    assert_eq!(prepared.checkpoints[0].disposition, UndoCheckpointDisposition::NoEdits);
    assert_eq!(prepared.checkpoints[1].checkpoint_id, "cp1");
    assert_eq!(prepared.checkpoints[1].disposition, UndoCheckpointDisposition::AlreadyReverted);
    assert!(prepared.affected_paths.is_empty());

    let installed = rig.review.install_undo_to_point("s1", "op-already").await.expect("install");
    assert!(installed.installed_paths.is_empty());
    assert!(installed.reconciled_checkpoints.is_empty());
    assert_eq!(rig.read("a.txt").as_deref(), Some("orig\n"));
}

/// A user edit on a non-overlapping line MUST be refused even though the reverse hunk alone would apply.
#[tokio::test]
async fn undo_to_point_refuses_user_edit_on_non_overlapping_line() {
    let mut rig = Rig::new();
    rig.write("big.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n");

    rig.begin("cp1").await;
    rig.edit("big.txt", Some("1-agent\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n")).await;
    rig.seal("cp1").await;

    // User edits line 12 (completely disjoint from the agent's line-1 hunk).
    rig.write("big.txt", "1-agent\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12-user\n");

    let err = rig.review.prepare_undo_to_point(rig.prepare_req("op-user-edit", &["cp1"])).await.unwrap_err();
    match err {
        UndoToPointError::Refused { refusals } => {
            assert_eq!(refusals.len(), 1);
            assert_eq!(refusals[0].checkpoint_id, "cp1");
            assert_eq!(refusals[0].path.as_deref(), Some("big.txt"));
            assert_eq!(refusals[0].reason, UndoToPointRefusalReason::FileModifiedSinceTurn);
        }
        other => panic!("expected FileModifiedSinceTurn refusal, got {other:?}"),
    }
    assert_eq!(rig.read("big.txt").as_deref(), Some("1-agent\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12-user\n"));
}

/// A new file sitting at a rename's reverse destination (`oldPath`) must refuse prepare.
#[tokio::test]
async fn undo_to_point_refuses_new_file_at_rename_destination() {
    let mut rig = Rig::new();
    rig.write("src.txt", "hello\n");

    rig.begin("cp1").await;
    rig.rename("src.txt", "dst.txt", "hello-renamed\n").await;
    rig.seal("cp1").await;

    // User creates a brand-new file at `src.txt`.
    rig.write("src.txt", "user brand new file\n");

    let err = rig.review.prepare_undo_to_point(rig.prepare_req("op-rename-dest", &["cp1"])).await.unwrap_err();
    match err {
        UndoToPointError::Refused { refusals } => {
            assert!(refusals.iter().any(|r| {
                r.checkpoint_id == "cp1" && r.path.as_deref() == Some("src.txt") && r.reason == UndoToPointRefusalReason::RenameDestinationExists
            }));
        }
        other => panic!("expected RenameDestinationExists refusal, got {other:?}"),
    }
    assert_eq!(rig.read("src.txt").as_deref(), Some("user brand new file\n"));
}

/// Inherited checkpoint, missing record, unsealed turn, and omitted content all refuse prepare.
#[tokio::test]
async fn undo_to_point_refuses_inherited_unsealed_missing_and_omitted() {
    let mut rig = Rig::new();
    rig.write("a.txt", "orig\n");

    // Inherited checkpoint owned by another thread.
    let req = UndoToPointPrepareRequest {
        operation_id: "op-inherited".into(),
        session_id: "s1".into(),
        checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp-other".into(), owner_session_id: Some("other-thread".into()) }],
        worktree_root: Some(rig.ws_text.clone()),
        force_all_modified: false,
        force_paths: Vec::new(),
    };
    match rig.review.prepare_undo_to_point(req).await.unwrap_err() {
        UndoToPointError::Refused { refusals } => {
            assert_eq!(refusals[0].reason, UndoToPointRefusalReason::InheritedCheckpoint);
        }
        other => panic!("expected InheritedCheckpoint, got {other:?}"),
    }

    // Missing / evicted checkpoint record.
    match rig.review.prepare_undo_to_point(rig.prepare_req("op-missing", &["cp-gone"])).await.unwrap_err() {
        UndoToPointError::Refused { refusals } => {
            assert_eq!(refusals[0].reason, UndoToPointRefusalReason::RecordMissingOrEvicted);
        }
        other => panic!("expected RecordMissingOrEvicted, got {other:?}"),
    }

    // Unsealed running turn.
    rig.begin("cp-open").await;
    rig.edit("a.txt", Some("open\n")).await;
    match rig.review.prepare_undo_to_point(rig.prepare_req("op-open", &["cp-open"])).await.unwrap_err() {
        UndoToPointError::Refused { refusals } => {
            assert!(refusals.iter().any(|r| r.checkpoint_id == "cp-open" && r.reason == UndoToPointRefusalReason::ReviewUnsealed));
        }
        other => panic!("expected ReviewUnsealed, got {other:?}"),
    }
    rig.seal("cp-open").await;

    // Omitted (binary/oversized) content in a sealed turn.
    rig.begin("cp-omitted").await;
    let change = CallChange {
        path: plain(&rig.ws.join("huge.bin")),
        new_path: None,
        before: ReviewContent::Absent,
        after: ReviewContent::Omitted { size: 50_000_000, reason: Some("binary".into()) },
    };
    rig.write("huge.bin", "placeholder");
    rig.review.record_tool_changes("s1", &rig.ws_text, vec![change]).await;
    rig.seal("cp-omitted").await;

    match rig.review.prepare_undo_to_point(rig.prepare_req("op-omitted", &["cp-omitted"])).await.unwrap_err() {
        UndoToPointError::Refused { refusals } => {
            assert!(refusals.iter().any(|r| r.checkpoint_id == "cp-omitted" && r.reason == UndoToPointRefusalReason::ContentOmitted));
        }
        other => panic!("expected ContentOmitted, got {other:?}"),
    }
}

/// Kill right after the first filesystem effect (displacement) -> fresh process classifies and resumes cleanly.
#[tokio::test]
async fn undo_to_point_crash_after_first_fs_effect_and_resume() {
    let mut rig = Rig::new();
    rig.write("doc.txt", "before\n");

    rig.begin("cp1").await;
    rig.edit("doc.txt", Some("after\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-1", &["cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    hooks.fail_after_first_fs_effect.store(true, Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-crash-1").await.unwrap_err();
    assert_injected_crash(&err);

    // Fresh process with zero shared memory state.
    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-crash-1").await.expect("classify");
    assert!(class.root_matches);
    assert!(
        matches!(class.paths[0].class, UndoPathClass::InFlightInstallDisplaced | UndoPathClass::Desired),
        "unexpected post-crash class: {:?}",
        class.paths[0].class
    );
    assert_eq!(class.checkpoints[0].state, UndoReviewStateClass::Initial);

    let resumed = rig.review.resume_undo_to_point("s1", "op-crash-1").await.expect("resume");
    assert_eq!(resumed.reconciled_checkpoints, vec!["cp1"]);
    assert_eq!(rig.read("doc.txt").as_deref(), Some("before\n"));
    assert_eq!(file_states(&rig.changes("cp1").await), vec![("doc.txt".into(), "reverted".into())]);
}

/// Kill between rename endpoints (after removing new_path, before creating old_path) -> fresh process classifies and resumes.
#[tokio::test]
async fn undo_to_point_crash_between_rename_endpoints() {
    let mut rig = Rig::new();
    rig.write("old.txt", "alpha\n");

    rig.begin("cp1").await;
    rig.rename("old.txt", "new.txt", "alpha-modified\n").await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-rename", &["cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    *hooks.fail_after_path_installed.lock().unwrap() = Some("new.txt".to_owned());
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-crash-rename").await.unwrap_err();
    assert_injected_crash(&err);
    assert!(!rig.exists("new.txt"));
    assert!(!rig.exists("old.txt"));

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-crash-rename").await.expect("classify");
    let new_cls = &class.paths.iter().find(|p| p.path == "new.txt").unwrap().class;
    let old_cls = &class.paths.iter().find(|p| p.path == "old.txt").unwrap().class;
    assert_eq!(*new_cls, UndoPathClass::Desired);
    assert_eq!(*old_cls, UndoPathClass::Initial);

    let resumed = rig.review.resume_undo_to_point("s1", "op-crash-rename").await.expect("resume");
    assert_eq!(resumed.already_desired_paths, vec!["new.txt"]);
    assert_eq!(resumed.installed_paths, vec!["old.txt"]);
    assert!(!rig.exists("new.txt"));
    assert_eq!(rig.read("old.txt").as_deref(), Some("alpha\n"));
}

/// Kill between two paths -> fresh process never reverses the first path twice and finishes the second.
#[tokio::test]
async fn undo_to_point_crash_between_two_paths() {
    let mut rig = Rig::new();
    rig.write("a.txt", "a-orig\n");
    rig.write("b.txt", "b-orig\n");

    rig.begin("cp1").await;
    rig.edit("a.txt", Some("a-new\n")).await;
    rig.edit("b.txt", Some("b-new\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-2p", &["cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    *hooks.fail_after_path_installed.lock().unwrap() = Some("a.txt".to_owned());
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-crash-2p").await.unwrap_err();
    assert_injected_crash(&err);
    assert_eq!(rig.read("a.txt").as_deref(), Some("a-orig\n"));
    assert_eq!(rig.read("b.txt").as_deref(), Some("b-new\n"));

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-crash-2p").await.expect("classify");
    assert_eq!(class.paths.iter().find(|p| p.path == "a.txt").unwrap().class, UndoPathClass::Desired);
    assert_eq!(class.paths.iter().find(|p| p.path == "b.txt").unwrap().class, UndoPathClass::Initial);

    let resumed = rig.review.resume_undo_to_point("s1", "op-crash-2p").await.expect("resume");
    assert_eq!(resumed.already_desired_paths, vec!["a.txt"]);
    assert_eq!(resumed.installed_paths, vec!["b.txt"]);
    assert_eq!(rig.read("a.txt").as_deref(), Some("a-orig\n"));
    assert_eq!(rig.read("b.txt").as_deref(), Some("b-orig\n"));
}

/// Kill after the last workspace file before the first review update -> fresh process reconciles review idempotently.
#[tokio::test]
async fn undo_to_point_crash_after_last_file_before_first_review_update() {
    let mut rig = Rig::new();
    rig.write("x.txt", "x0\n");

    rig.begin("cp1").await;
    rig.edit("x.txt", Some("x1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-before-rev", &["cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    hooks.fail_before_first_review_update.store(true, Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-crash-before-rev").await.unwrap_err();
    assert_injected_crash(&err);
    assert_eq!(rig.read("x.txt").as_deref(), Some("x0\n"));

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-crash-before-rev").await.expect("classify");
    assert_eq!(class.paths[0].class, UndoPathClass::Desired);
    assert_eq!(class.checkpoints[0].state, UndoReviewStateClass::Initial);

    let resumed = rig.review.resume_undo_to_point("s1", "op-crash-before-rev").await.expect("resume");
    assert!(resumed.installed_paths.is_empty());
    assert_eq!(resumed.already_desired_paths, vec!["x.txt"]);
    assert_eq!(resumed.reconciled_checkpoints, vec!["cp1"]);
    assert_eq!(file_states(&rig.changes("cp1").await), vec![("x.txt".into(), "reverted".into())]);
}

/// Kill after the first checkpoint review update -> fresh process finishes the remaining checkpoint idempotently.
#[tokio::test]
async fn undo_to_point_crash_after_review_update() {
    let mut rig = Rig::new();
    rig.write("f1.txt", "f1-0\n");
    rig.write("f2.txt", "f2-0\n");

    rig.begin("cp1").await;
    rig.edit("f1.txt", Some("f1-1\n")).await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("f2.txt", Some("f2-1\n")).await;
    rig.seal("cp2").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-after-rev", &["cp2", "cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    *hooks.fail_after_review_update.lock().unwrap() = Some("cp2".to_owned());
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-crash-after-rev").await.unwrap_err();
    assert_injected_crash(&err);

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-crash-after-rev").await.expect("classify");
    assert_eq!(class.checkpoints.iter().find(|c| c.checkpoint_id == "cp2").unwrap().state, UndoReviewStateClass::Desired);
    assert_eq!(class.checkpoints.iter().find(|c| c.checkpoint_id == "cp1").unwrap().state, UndoReviewStateClass::Initial);

    let resumed = rig.review.resume_undo_to_point("s1", "op-crash-after-rev").await.expect("resume");
    assert!(resumed.installed_paths.is_empty());
    assert_eq!(file_states(&rig.changes("cp2").await), vec![("f2.txt".into(), "reverted".into())]);
    assert_eq!(file_states(&rig.changes("cp1").await), vec![("f1.txt".into(), "reverted".into())]);
}

/// Kill mid-rollback (both after first rollback fs effect and between two paths) -> fresh process finishes rollback cleanly.
#[tokio::test]
async fn undo_to_point_crash_mid_rollback_and_recovery() {
    let mut rig = Rig::new();
    rig.write("a.txt", "a0\n");
    rig.write("b.txt", "b0\n");

    rig.begin("cp1").await;
    rig.edit("a.txt", Some("a1\n")).await;
    rig.edit("b.txt", Some("b1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-rb", &["cp1"])).await.expect("prepare");
    rig.review.install_undo_to_point("s1", "op-crash-rb").await.expect("install");
    assert_eq!(rig.read("a.txt").as_deref(), Some("a0\n"));
    assert_eq!(rig.read("b.txt").as_deref(), Some("b0\n"));

    // Crash after first rollback filesystem effect (on b.txt, since rollback runs in reverse order).
    let hooks = Arc::new(UndoTestHooks::default());
    hooks.fail_after_first_rollback_fs_effect.store(true, Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));
    let err = rig.review.rollback_undo_to_point("s1", "op-crash-rb").await.unwrap_err();
    assert_injected_crash(&err);

    // Fresh process: retry rollback and crash between b.txt and a.txt.
    rig.fresh_process().await;
    let hooks2 = Arc::new(UndoTestHooks::default());
    *hooks2.fail_after_rollback_path.lock().unwrap() = Some("b.txt".to_owned());
    rig.review.set_undo_test_hooks(Some(hooks2));
    let err2 = rig.review.rollback_undo_to_point("s1", "op-crash-rb").await.unwrap_err();
    assert_injected_crash(&err2);
    assert_eq!(rig.read("b.txt").as_deref(), Some("b1\n"));
    assert_eq!(rig.read("a.txt").as_deref(), Some("a0\n"));

    // Fresh process: complete rollback cleanly.
    rig.fresh_process().await;
    let rb = rig.review.rollback_undo_to_point("s1", "op-crash-rb").await.expect("finish rollback");
    assert!(rb.clean);
    assert_eq!(rig.read("a.txt").as_deref(), Some("a1\n"));
    assert_eq!(rig.read("b.txt").as_deref(), Some("b1\n"));
    assert_eq!(file_states(&rig.changes("cp1").await).into_iter().all(|(_, s)| s == "applied"), true);
}

/// Rollback must never overwrite a third version written by the user after install.
#[tokio::test]
async fn undo_to_point_rollback_never_overwrites_third_version() {
    let mut rig = Rig::new();
    rig.write("keep.txt", "k0\n");
    rig.write("restore.txt", "r0\n");

    rig.begin("cp1").await;
    rig.edit("keep.txt", Some("k1\n")).await;
    rig.edit("restore.txt", Some("r1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-third", &["cp1"])).await.expect("prepare");
    rig.review.install_undo_to_point("s1", "op-third").await.expect("install");

    // User writes a brand-new third version to `keep.txt`.
    rig.write("keep.txt", "user-third-version\n");

    let rb = rig.review.rollback_undo_to_point("s1", "op-third").await.expect("rollback");
    assert!(!rb.clean);
    assert!(matches!(rb.paths.iter().find(|p| p.path == "keep.txt").unwrap().status, UndoRollbackPathStatus::SkippedThirdVersion { .. }));
    assert_eq!(rb.paths.iter().find(|p| p.path == "restore.txt").unwrap().status, UndoRollbackPathStatus::Restored);
    assert_eq!(rig.read("keep.txt").as_deref(), Some("user-third-version\n"));
    assert_eq!(rig.read("restore.txt").as_deref(), Some("r1\n"));
}

/// A concurrent save racing right before installation placement must never have user bytes overwritten.
#[tokio::test]
async fn undo_to_point_save_racing_installation_preserves_user_bytes() {
    let mut rig = Rig::new();
    rig.write("race.txt", "v0\n");

    rig.begin("cp1").await;
    rig.edit("race.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-race", &["cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    *hooks.before_install_place.lock().unwrap() = Some((
        "race.txt".to_owned(),
        Arc::new(|root| {
            std::fs::write(root.join("race.txt"), "USER_RACING_SAVE\n").unwrap();
        }),
    ));
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-race").await.unwrap_err();
    assert!(matches!(err, UndoToPointError::Conflict { ref path, .. } if path == "race.txt"), "got {err:?}");
    // User bytes must be completely intact!
    assert_eq!(rig.read("race.txt").as_deref(), Some("USER_RACING_SAVE\n"));

    // Reclaim must also leave `race.txt` untouched.
    rig.review.reclaim_undo_to_point("s1", "op-race", UndoReclaimTarget::Restored).await.expect("reclaim");
    assert_eq!(rig.read("race.txt").as_deref(), Some("USER_RACING_SAVE\n"));
}

/// Replacing the workspace root directory between prepare and install/classify/rollback must be refused.
#[tokio::test]
async fn undo_to_point_root_substitution_refused() {
    let mut rig = Rig::new();
    rig.write("a.txt", "orig\n");

    rig.begin("cp1").await;
    rig.edit("a.txt", Some("edited\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-rootsub", &["cp1"])).await.expect("prepare");

    // Substitute the workspace directory with a brand-new directory at the exact same path!
    let backup = rig.ws.parent().unwrap().join("ws-old");
    std::fs::rename(&rig.ws, &backup).unwrap();
    std::fs::create_dir_all(&rig.ws).unwrap();
    std::fs::write(rig.ws.join("a.txt"), "edited\n").unwrap();

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-rootsub").await.expect("classify");
    assert!(!class.root_matches);

    let err = rig.review.install_undo_to_point("s1", "op-rootsub").await.unwrap_err();
    assert!(matches!(err, UndoToPointError::RootSubstituted { .. }), "expected RootSubstituted, got {err:?}");
    // Substituted workspace must not be touched.
    assert_eq!(rig.read("a.txt").as_deref(), Some("edited\n"));

    let rb_err = rig.review.rollback_undo_to_point("s1", "op-rootsub").await.unwrap_err();
    assert!(matches!(rb_err, UndoToPointError::RootSubstituted { .. }), "expected RootSubstituted on rollback, got {rb_err:?}");
}

/// Checkpoint eviction (e.g. history clear / retention sweep) after prepare must not break install or rollback.
#[tokio::test]
async fn undo_to_point_checkpoint_eviction_after_prepare() {
    let mut rig = Rig::new();
    rig.write("evict.txt", "initial\n");

    rig.begin("cp1").await;
    rig.edit("evict.txt", Some("turn1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-evict", &["cp1"])).await.expect("prepare");

    // Evict all turn-change records for session `s1`.
    rig.review.clear_change_history("s1").await.expect("clear history");
    assert!(rig.review.store().load_turn_change_record("s1", "cp1").await.is_none());

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", "op-evict").await.expect("classify");
    assert_eq!(class.checkpoints[0].state, UndoReviewStateClass::RecordEvicted);
    assert_eq!(class.paths[0].class, UndoPathClass::Initial);

    let installed = rig.review.install_undo_to_point("s1", "op-evict").await.expect("install after eviction");
    assert_eq!(installed.installed_paths, vec!["evict.txt"]);
    assert_eq!(installed.evicted_checkpoints, vec!["cp1"]);
    assert_eq!(rig.read("evict.txt").as_deref(), Some("initial\n"));

    let rb = rig.review.rollback_undo_to_point("s1", "op-evict").await.expect("rollback after eviction");
    assert!(rb.clean);
    assert_eq!(rb.evicted_checkpoints, vec!["cp1"]);
    assert_eq!(rig.read("evict.txt").as_deref(), Some("turn1\n"));
}

/// Kill right after the first filesystem effect, then roll back from a fresh process.
#[tokio::test]
async fn undo_to_point_crash_after_first_fs_effect_and_rollback() {
    let mut rig = Rig::new();
    rig.write("doc.txt", "before\n");

    rig.begin("cp1").await;
    rig.edit("doc.txt", Some("after\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-crash-1-rb", &["cp1"])).await.expect("prepare");

    let hooks = Arc::new(UndoTestHooks::default());
    hooks.fail_after_first_fs_effect.store(true, Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-crash-1-rb").await.unwrap_err();
    assert_injected_crash(&err);

    rig.fresh_process().await;
    let rb = rig.review.rollback_undo_to_point("s1", "op-crash-1-rb").await.expect("rollback after crash");
    assert!(rb.clean);
    assert_eq!(rig.read("doc.txt").as_deref(), Some("after\n"));
    assert_eq!(file_states(&rig.changes("cp1").await), vec![("doc.txt".into(), "applied".into())]);
}

/// Legacy records lacking sealed end-image fingerprints must be refused rather than trusting hunk application.
#[tokio::test]
async fn undo_to_point_refuses_missing_end_fingerprint() {
    let mut rig = Rig::new();
    rig.write("legacy.txt", "old\n");

    rig.begin("cp1").await;
    rig.edit("legacy.txt", Some("new\n")).await;
    rig.seal("cp1").await;

    // Strip sealed fingerprint fields to simulate a pre-fingerprint legacy record.
    rig.review
        .store()
        .update_turn_change_record("s1", "cp1", |rec| {
            let mut files: Vec<serde_json::Map<String, Value>> =
                rec.get("files").and_then(Value::as_array).unwrap().iter().filter_map(|v| v.as_object().cloned()).collect();
            for f in &mut files {
                f.shift_remove("endState");
                f.shift_remove("endSha256");
                f.shift_remove("endSize");
            }
            Some(files)
        })
        .await
        .unwrap();

    match rig.review.prepare_undo_to_point(rig.prepare_req("op-legacy", &["cp1"])).await.unwrap_err() {
        UndoToPointError::Refused { refusals } => {
            assert_eq!(refusals.len(), 1);
            assert_eq!(refusals[0].checkpoint_id, "cp1");
            assert_eq!(refusals[0].path.as_deref(), Some("legacy.txt"));
            assert_eq!(refusals[0].reason, UndoToPointRefusalReason::MissingEndFingerprint);
        }
        other => panic!("expected MissingEndFingerprint refusal, got {other:?}"),
    }
}

/// Card Undo and undo-to-point running concurrently on overlapping paths serialize cleanly.
#[tokio::test]
async fn undo_to_point_serializes_against_card_undo_on_same_path() {
    let mut rig = Rig::new();
    rig.write("shared.txt", "v0\n");

    rig.begin("cp1").await;
    rig.edit("shared.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    let rev = rig.changes("cp1").await["revision"].as_f64().unwrap();
    rig.review.prepare_undo_to_point(rig.prepare_req("op-serial", &["cp1"])).await.expect("prepare");

    let r1 = rig.review.clone();
    let r2 = rig.review.clone();
    let (undo_res, card_res) =
        tokio::join!(async move { r1.install_undo_to_point("s1", "op-serial").await }, async move { r2.revert_turn_changes("s1", "cp1", None, rev).await },);

    // Exactly one succeeds cleanly and the other sees the post-revert state cleanly without corrupting bytes.
    assert!(undo_res.is_ok() || card_res.is_ok(), "at least one serialized operation must succeed");
    assert_eq!(rig.read("shared.txt").as_deref(), Some("v0\n"));
    assert_eq!(file_states(&rig.changes("cp1").await), vec![("shared.txt".into(), "reverted".into())]);
}

/// Find a second writable directory on a different OS volume than `primary` when one is available
/// (e.g. C: and D: on Windows). Returns `None` on single-volume hosts.
fn tempdir_on_other_volume(primary: &std::path::Path) -> Option<(tempfile::TempDir, u64, u64)> {
    let primary_id = super::undo_to_point::fs_ops::capture_root_identity(&plain(primary), "tracked").ok()?;
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("PUBLIC") {
            candidates.push(PathBuf::from(p));
        }
        if let Some(p) = std::env::var_os("ProgramData") {
            candidates.push(PathBuf::from(p));
        }
        if let Some(w) = std::env::var_os("windir") {
            candidates.push(PathBuf::from(w).join("Temp"));
        }
        // The build folder is often on a drive of its own.
        if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) {
            candidates.push(dir);
        }
        candidates.push(PathBuf::from(r"D:\Temp"));
        candidates.push(PathBuf::from(r"C:\Temp"));
    }
    #[cfg(unix)]
    {
        candidates.push(PathBuf::from("/var/tmp"));
        candidates.push(PathBuf::from("/dev/shm"));
        candidates.push(PathBuf::from("/tmp"));
    }
    for cand in candidates {
        if !cand.is_dir() {
            continue;
        }
        let Ok(dir) = tempfile::Builder::new().prefix("mixdog-undo-xvol-").tempdir_in(&cand) else {
            continue;
        };
        if let Ok(other_id) = super::undo_to_point::fs_ops::capture_root_identity(&plain(dir.path()), "tracked")
            && other_id.volume != primary_id.volume
        {
            return Some((dir, primary_id.volume, other_id.volume));
        }
    }
    None
}

async fn exercise_cross_volume_roundtrip(ws_dir: tempfile::TempDir, data_dir: tempfile::TempDir, op_prefix: &str) {
    let mut rig = Rig::from_dirs(ws_dir, data_dir);
    let ws_vol = super::undo_to_point::fs_ops::capture_root_identity(&rig.ws_text, "tracked").unwrap().volume;
    let store_vol = super::undo_to_point::fs_ops::capture_root_identity(&plain(&rig.data), "tracked").unwrap().volume;
    assert_ne!(ws_vol, store_vol, "workspace and store must sit on distinct volumes");

    rig.write("mod.txt", "orig\n");
    rig.write("del.txt", "to-delete\n");
    rig.write("old.txt", "before-rename\n");

    rig.begin("cp1").await;
    rig.edit("mod.txt", Some("edited\n")).await;
    rig.edit("new.txt", Some("created\n")).await;
    rig.edit("del.txt", None).await;
    rig.rename("old.txt", "renamed.txt", "after-rename\n").await;
    rig.seal("cp1").await;

    let op_id = format!("{op_prefix}-op");
    rig.review.prepare_undo_to_point(rig.prepare_req(&op_id, &["cp1"])).await.expect("prepare cross-volume");

    // Inject crash after first displacement, then classify and resume from a fresh process.
    let hooks = Arc::new(UndoTestHooks::default());
    hooks.fail_after_first_fs_effect.store(true, Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));
    let err = rig.review.install_undo_to_point("s1", &op_id).await.unwrap_err();
    assert_injected_crash(&err);

    rig.fresh_process().await;
    let class = rig.review.classify_undo_to_point("s1", &op_id).await.expect("classify cross-volume");
    assert!(class.root_matches);
    assert!(class.paths.iter().any(|p| matches!(p.class, UndoPathClass::InFlightInstallDisplaced | UndoPathClass::Desired)));

    let resumed = rig.review.resume_undo_to_point("s1", &op_id).await.expect("resume cross-volume");
    assert_eq!(resumed.reconciled_checkpoints, vec!["cp1"]);
    assert_eq!(rig.read("mod.txt").as_deref(), Some("orig\n"));
    assert!(!rig.exists("new.txt"));
    assert_eq!(rig.read("del.txt").as_deref(), Some("to-delete\n"));
    assert_eq!(rig.read("old.txt").as_deref(), Some("before-rename\n"));
    assert!(!rig.exists("renamed.txt"));

    // Rollback across volumes restores post-turn state cleanly.
    let rb = rig.review.rollback_undo_to_point("s1", &op_id).await.expect("rollback cross-volume");
    assert!(rb.clean);
    assert_eq!(rig.read("mod.txt").as_deref(), Some("edited\n"));
    assert_eq!(rig.read("new.txt").as_deref(), Some("created\n"));
    assert!(!rig.exists("del.txt"));
    assert!(!rig.exists("old.txt"));
    assert_eq!(rig.read("renamed.txt").as_deref(), Some("after-rename\n"));

    let reclaimed = rig.review.reclaim_undo_to_point("s1", &op_id, UndoReclaimTarget::Restored).await.expect("reclaim cross-volume");
    assert!(reclaimed.removed_operation_dir);
    assert!(reclaimed.preserved_artifacts.is_empty());

    // No stray `.mixdog-undo-*` sibling artifacts left in the workspace.
    for entry in std::fs::read_dir(&rig.ws).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".mixdog-undo-"), "stray undo artifact left in workspace: {name}");
    }
}

/// Putting the store and workspace on different OS volumes (e.g. C: and D: on Windows) must keep
/// every displacement on the workspace file's own volume and complete install, crash-resume,
/// rollback, and reclaim cleanly in both directions.
#[tokio::test]
async fn undo_to_point_store_and_workspace_on_different_volumes() {
    let primary_a = tempfile::tempdir().unwrap();
    let Some((other_a, vol1, vol2)) = tempdir_on_other_volume(primary_a.path()) else {
        // Single-volume host: nothing to verify across distinct volumes.
        return;
    };
    assert_ne!(vol1, vol2);

    // Direction 1: workspace on primary volume, store on secondary volume.
    exercise_cross_volume_roundtrip(primary_a, other_a, "xvol-ws-primary").await;

    // Direction 2: store on primary volume, workspace on secondary volume.
    let primary_b = tempfile::tempdir().unwrap();
    let (other_b, _, _) = tempdir_on_other_volume(primary_b.path()).expect("second volume still available");
    exercise_cross_volume_roundtrip(other_b, primary_b, "xvol-store-primary").await;
}

// ── Independent-review defect regression tests ─────────────────────────────

#[derive(Clone)]
struct FakeFile {
    bytes: Vec<u8>,
    mode: u32,
    file_id: super::undo_to_point::manifest::OsFileId,
}

/// In-memory POSIX directory model driving `fs_ops::replace_regular_via_exchange` on any OS so
/// Unix atomic exchange, race-repair second-save, and `fsync_dir` failures are tested directly.
struct FakeDirOps {
    entries: std::collections::BTreeMap<String, FakeFile>,
    swap_supported: bool,
    noreplace_supported: bool,
    exchange_calls: usize,
    on_before_exchange: Option<Box<dyn FnMut(usize, &mut std::collections::BTreeMap<String, FakeFile>)>>,
    fail_fsync_on_call: Option<usize>,
    fsync_calls: usize,
    unlinked: Vec<String>,
}

impl FakeDirOps {
    fn new(swap_supported: bool) -> Self {
        Self {
            entries: std::collections::BTreeMap::new(),
            swap_supported,
            noreplace_supported: true,
            exchange_calls: 0,
            on_before_exchange: None,
            fail_fsync_on_call: None,
            fsync_calls: 0,
            unlinked: Vec::new(),
        }
    }
}

impl super::undo_to_point::fs_ops::DirReplaceOps for FakeDirOps {
    fn inspect(&mut self, name: &str, _label: &str) -> Result<super::undo_to_point::fs_ops::WorkspaceInspect, super::undo_to_point::fs_ops::FsCheckError> {
        use super::undo_to_point::fs_ops::WorkspaceInspect;
        use super::undo_to_point::manifest::sha256_hex;
        Ok(match self.entries.get(name) {
            None => WorkspaceInspect::Absent,
            Some(f) => WorkspaceInspect::RegularFile {
                bytes: f.bytes.clone(),
                sha256: sha256_hex(&f.bytes),
                size: f.bytes.len() as u64,
                mode: f.mode,
                file_id: f.file_id,
            },
        })
    }

    fn rename_exchange(&mut self, a: &str, b: &str) -> Result<super::undo_to_point::fs_ops::SwapOutcome, std::io::Error> {
        use super::undo_to_point::fs_ops::SwapOutcome;
        if !self.swap_supported {
            return Ok(SwapOutcome::Unsupported);
        }
        self.exchange_calls += 1;
        let n = self.exchange_calls;
        if let Some(cb) = self.on_before_exchange.as_mut() {
            cb(n, &mut self.entries);
        }
        let fa = self.entries.remove(a).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, a))?;
        let fb = self.entries.remove(b).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, b))?;
        self.entries.insert(a.to_owned(), fb);
        self.entries.insert(b.to_owned(), fa);
        Ok(SwapOutcome::Swapped)
    }

    fn rename_noreplace(&mut self, from: &str, to: &str) -> Result<(), std::io::Error> {
        if !self.noreplace_supported {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "simulated unsupported RENAME_NOREPLACE"));
        }
        if self.entries.contains_key(to) {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, to));
        }
        let f = self.entries.remove(from).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, from))?;
        self.entries.insert(to.to_owned(), f);
        Ok(())
    }

    fn unlink(&mut self, name: &str) -> std::io::Result<()> {
        self.unlinked.push(name.to_owned());
        self.entries.remove(name);
        Ok(())
    }

    fn fsync_dir(&mut self) -> std::io::Result<()> {
        self.fsync_calls += 1;
        if self.fail_fsync_on_call == Some(self.fsync_calls) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected EPERM on dir fsync"));
        }
        Ok(())
    }
}

/// Defect 1 regression:
/// - If a concurrent editor save lands before Unix `RENAME_EXCHANGE` and the process crashes right
///   after the swap, recovery must NOT accept the installed staged inode as `Desired`; it must
///   classify the path as `Neither` naming the hidden staging file, and `reclaim` must preserve
///   that displaced user file instead of unlinking it.
/// - In live race-repair, if a second concurrent save arrives before the swap-back, `stage_name`
///   now holds that second save and must NEVER be unlinked; its path is reported in `Conflict`.
#[tokio::test]
async fn undo_to_point_unix_swap_race_and_crash_preserves_and_reports_displaced_user_file() {
    use super::undo_to_point::fs_ops::{
        ReplaceRegularParams, SiblingInspect, SiblingInspects, WorkspaceInspect, classify_path_state, replace_regular_via_exchange,
    };
    use super::undo_to_point::manifest::{
        OsFileId, PathEvidence, PathPlan, StoredImage, decode_manifest, evidence_path, install_stage_name, manifest_path, operation_dir, sha256_hex,
    };

    let init_bytes = b"agent-v1\n".to_vec();
    let des_bytes = b"orig-v0\n".to_vec();
    let user_save1 = b"user-save-1\n".to_vec();
    let user_save2 = b"user-save-2\n".to_vec();
    let stage_fid = OsFileId { volume: 1, index: 200 };
    let user1_fid = OsFileId { volume: 1, index: 300 };
    let user2_fid = OsFileId { volume: 1, index: 400 };

    // Part A: platform-neutral classification right after post-swap crash.
    let plan = PathPlan {
        rel_path: "dir/file.txt".into(),
        slot_id: "slot01".into(),
        initial: StoredImage::RegularFile { sha256: sha256_hex(&init_bytes), size: init_bytes.len() as u64, mode: 0o644, blob: sha256_hex(&init_bytes) },
        desired: StoredImage::RegularFile { sha256: sha256_hex(&des_bytes), size: des_bytes.len() as u64, mode: 0o644, blob: sha256_hex(&des_bytes) },
        removable_ancestors: Vec::new(),
    };
    let ev = PathEvidence {
        rel_path: "dir/file.txt".into(),
        slot_id: "slot01".into(),
        install_staged_file_id: Some(stage_fid),
        install_displaced_file_id: None,
        install_completed: false,
        rollback_staged_file_id: None,
        rollback_displaced_file_id: None,
        rollback_completed: false,
        install_created_dirs: Vec::new(),
    };
    let target_has_staged = WorkspaceInspect::RegularFile {
        bytes: des_bytes.clone(),
        sha256: sha256_hex(&des_bytes),
        size: des_bytes.len() as u64,
        mode: 0o644,
        file_id: stage_fid,
    };
    let hidden_stage_rel = "dir/.mixdog-undo-tag-slot01.install-stage";
    let siblings = SiblingInspects {
        install_stage: SiblingInspect {
            rel_path: hidden_stage_rel.into(),
            state: WorkspaceInspect::RegularFile {
                bytes: user_save1.clone(),
                sha256: sha256_hex(&user_save1),
                size: user_save1.len() as u64,
                mode: 0o644,
                file_id: user1_fid,
            },
        },
        install_disp: SiblingInspect { rel_path: "dir/.mixdog-undo-tag-slot01.install-disp".into(), state: WorkspaceInspect::Absent },
        rollback_stage: SiblingInspect { rel_path: "dir/.mixdog-undo-tag-slot01.rollback-stage".into(), state: WorkspaceInspect::Absent },
        rollback_disp: SiblingInspect { rel_path: "dir/.mixdog-undo-tag-slot01.rollback-disp".into(), state: WorkspaceInspect::Absent },
    };
    let class = classify_path_state(&plan, Some(&ev), &target_has_staged, &siblings);
    match class {
        UndoPathClass::Neither { detail } => {
            assert!(detail.contains(hidden_stage_rel), "classification must report hidden displaced path, got: {detail}");
        }
        other => panic!("expected Neither reporting displaced user file, got {other:?}"),
    }

    // Part B: live on-disk classification + reclaim never deletes or hides the displaced user file.
    let mut rig = Rig::new();
    rig.write("dir/file.txt", "orig-v0\n");
    rig.begin("cp1").await;
    rig.edit("dir/file.txt", Some("agent-v1\n")).await;
    rig.seal("cp1").await;
    rig.review.prepare_undo_to_point(rig.prepare_req("op-swap-crash", &["cp1"])).await.expect("prepare");

    let op_dir = operation_dir(&rig.data.join("turn-snapshots"), "s1", "op-swap-crash");
    let (manifest, _) = decode_manifest("s1", "op-swap-crash", &std::fs::read(manifest_path(&op_dir)).unwrap()).unwrap();
    let real_plan = &manifest.paths[0];
    // Simulate post-swap crash state on disk: target holds desired file whose file_id matches
    // `install_staged_file_id`, while hidden `install-stage` holds the displaced user save.
    rig.write("dir/file.txt", "orig-v0\n");
    let target_insp = super::undo_to_point::fs_ops::inspect_path(&manifest.root, "dir/file.txt").unwrap();
    let real_stage_fid = match target_insp {
        WorkspaceInspect::RegularFile { file_id, .. } => file_id,
        other => panic!("expected regular file, got {other:?}"),
    };
    let stage_leaf = install_stage_name(&manifest.op_tag, &real_plan.slot_id);
    let stage_rel = format!("dir/{stage_leaf}");
    rig.write(&stage_rel, "user-save-1\n");
    let real_ev = PathEvidence {
        rel_path: real_plan.rel_path.clone(),
        slot_id: real_plan.slot_id.clone(),
        install_staged_file_id: Some(real_stage_fid),
        ..PathEvidence::default()
    };
    super::undo_to_point::fs_ops::write_durable_atomic(&evidence_path(&op_dir, &real_plan.slot_id), &serde_json::to_vec(&real_ev).unwrap()).unwrap();

    rig.fresh_process().await;
    let classified = rig.review.classify_undo_to_point("s1", "op-swap-crash").await.expect("classify");
    assert_eq!(classified.paths.len(), 1);
    match &classified.paths[0].class {
        UndoPathClass::Neither { detail } => {
            assert!(detail.contains(&stage_rel), "on-disk classification must report {stage_rel}, got: {detail}");
        }
        other => panic!("expected Neither on disk, got {other:?}"),
    }
    let resume_err = rig.review.resume_undo_to_point("s1", "op-swap-crash").await.unwrap_err();
    assert!(matches!(&resume_err, UndoToPointError::Conflict { detail, .. } if detail.contains(&stage_rel)), "unexpected resume error: {resume_err:?}");

    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-swap-crash", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert!(reclaimed.preserved_artifacts.contains(&stage_rel), "reclaim must report preserved displaced path, got {:?}", reclaimed.preserved_artifacts);
    assert!(!reclaimed.removed_operation_dir, "reclaim must keep op dir intact when displaced user file is preserved");
    assert_eq!(rig.read(&stage_rel).as_deref(), Some("user-save-1\n"), "reclaim must never delete displaced user bytes");

    // Part C: live race-repair when a SECOND concurrent save arrives before swap-back.
    let mut ops = FakeDirOps::new(true);
    ops.entries.insert("file.txt".into(), FakeFile { bytes: init_bytes.clone(), mode: 0o644, file_id: OsFileId { volume: 1, index: 100 } });
    ops.entries.insert(".stage".into(), FakeFile { bytes: des_bytes.clone(), mode: 0o644, file_id: stage_fid });
    let u1 = user_save1.clone();
    let u2 = user_save2.clone();
    ops.on_before_exchange = Some(Box::new(move |call_no, map| {
        if call_no == 1 {
            // Editor save #1 lands at `file.txt` right before our initial atomic swap.
            map.insert("file.txt".into(), FakeFile { bytes: u1.clone(), mode: 0o644, file_id: user1_fid });
        } else if call_no == 2 {
            // Editor save #2 lands at `file.txt` right before our race-repair swap-back.
            map.insert("file.txt".into(), FakeFile { bytes: u2.clone(), mode: 0o644, file_id: user2_fid });
        }
    }));

    let params = ReplaceRegularParams {
        leaf: "file.txt",
        rel_path: "dir/file.txt",
        stage_name: ".stage",
        stage_rel: "dir/.stage",
        disp_name: ".disp",
        disp_rel: "dir/.disp",
        stage_fid,
        expected_old_sha: &sha256_hex(&init_bytes),
        expected_old_size: init_bytes.len() as u64,
        expected_old_mode: 0o644,
        expected_new_sha: &sha256_hex(&des_bytes),
        expected_new_size: des_bytes.len() as u64,
        expected_new_mode: 0o644,
        in_flight_displaced: false,
        is_rollback: false,
        root_path: std::path::Path::new("."),
    };
    let err = replace_regular_via_exchange(&mut ops, &params, &UndoTestHooks::default()).unwrap_err();
    match &err {
        UndoToPointError::Conflict { detail, .. } => {
            assert!(detail.contains("dir/.stage"), "second-save race must report preserved path dir/.stage, got: {detail}");
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
    assert!(ops.unlinked.is_empty(), "must never unlink displaced second user save; unlinked={:?}", ops.unlinked);
    assert_eq!(ops.entries.get("file.txt").map(|f| f.bytes.as_slice()), Some(user_save1.as_slice()));
    assert_eq!(ops.entries.get(".stage").map(|f| f.bytes.as_slice()), Some(user_save2.as_slice()));
}

/// Defect 2 regression:
/// - Deleting a file records its original permission mode (`0o755`, `0o600`), stores it in the
///   prepared manifest, and restores it on install instead of hard-coding `100644`.
/// - A legacy turn recorded before this change (missing `startMode`) refuses file mode with a
///   clear reason in both `preview` and `prepare` instead of guessing `0o644`.
#[tokio::test]
async fn undo_to_point_deleted_file_restores_mode_and_refuses_legacy_without_mode() {
    use super::undo_to_point::manifest::{StoredImage, manifest_path, operation_dir};

    let mut rig = Rig::new();
    rig.write("bin/run.sh", "#!/bin/sh\necho hi\n");
    rig.write("secret.key", "top-secret\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(rig.ws.join("bin/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(rig.ws.join("secret.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    rig.begin("cp1").await;
    rig.edit_with_explicit_modes("bin/run.sh", None, Some(0o755), None).await;
    rig.edit_with_explicit_modes("secret.key", None, Some(0o600), None).await;
    rig.seal("cp1").await;

    // Verify frozen patch header uses 100755 for executable deleted file (not hard-coded 100644).
    let with_patch = rig.review.turn_changes("s1", ChangesRead { checkpoint_id: "cp1".into(), patch: true, file: Some("bin/run.sh".into()) }).await.unwrap();
    assert!(with_patch["patch"].as_str().unwrap().contains("deleted file mode 100755"), "expected 100755 deleted mode header");

    rig.review.prepare_undo_to_point(rig.prepare_req("op-modes", &["cp1"])).await.expect("prepare modes");
    let (manifest, _) = super::undo_to_point::manifest::decode_manifest(
        "s1",
        "op-modes",
        &std::fs::read(manifest_path(&operation_dir(&rig.data.join("turn-snapshots"), "s1", "op-modes"))).unwrap(),
    )
    .unwrap();
    let mode_for = |rel: &str| match &manifest.paths.iter().find(|p| p.rel_path == rel).unwrap().desired {
        StoredImage::RegularFile { mode, .. } => *mode,
        other => panic!("expected regular desired file for {rel}, got {other:?}"),
    };
    assert_eq!(mode_for("bin/run.sh"), 0o755, "prepared manifest must preserve 0o755 mode");
    assert_eq!(mode_for("secret.key"), 0o600, "prepared manifest must preserve 0o600 mode");

    rig.review.install_undo_to_point("s1", "op-modes").await.expect("install modes");
    assert_eq!(rig.read("bin/run.sh").as_deref(), Some("#!/bin/sh\necho hi\n"));
    assert_eq!(rig.read("secret.key").as_deref(), Some("top-secret\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(rig.ws.join("bin/run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::metadata(rig.ws.join("secret.key")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // Legacy turn recorded without mode must refuse file mode for the deleted path instead of guessing 0o644.
    rig.write("legacy.sh", "#!/bin/sh\necho legacy\n");
    rig.begin("cp-legacy").await;
    rig.edit_with_explicit_modes("legacy.sh", None, None, None).await;
    rig.seal("cp-legacy").await;

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest {
            session_id: "s1".into(),
            checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp-legacy".into(), owner_session_id: None }],
            worktree_root: Some(rig.ws_text.clone()),
        })
        .await
        .expect("preview legacy");
    assert!(
        preview
            .refusals
            .iter()
            .any(|r| r.path.as_deref() == Some("legacy.sh") && r.reason == UndoToPointRefusalReason::UnsafeReplacement && r.detail.contains("mode")),
        "preview must refuse legacy deletion without recorded mode, got: {:?}",
        preview.refusals
    );

    let prep_err = rig.review.prepare_undo_to_point(rig.prepare_req("op-legacy", &["cp-legacy"])).await.unwrap_err();
    match prep_err {
        UndoToPointError::Refused { refusals } => {
            assert!(
                refusals
                    .iter()
                    .any(|r| r.path.as_deref() == Some("legacy.sh") && r.reason == UndoToPointRefusalReason::UnsafeReplacement && r.detail.contains("mode")),
                "prepare must refuse legacy deletion without recorded mode, got: {refusals:?}"
            );
        }
        other => panic!("expected Refused for legacy missing mode, got {other:?}"),
    }
}

/// Defect 3 regression:
/// - Directory flush errors after placement or displacement fail the step (never discarded).
/// - On Windows, `sync_dir` on a real directory remains best-effort (`Ok(())`).
#[test]
fn undo_to_point_dir_flush_error_fails_step_and_windows_sync_dir_stays_best_effort() {
    use super::undo_to_point::fs_ops::{ReplaceRegularParams, replace_regular_via_exchange, sync_dir};
    use super::undo_to_point::manifest::{OsFileId, sha256_hex};

    let init_bytes = b"old\n".to_vec();
    let des_bytes = b"new\n".to_vec();
    let stage_fid = OsFileId { volume: 1, index: 20 };
    let old_sha = sha256_hex(&init_bytes);
    let new_sha = sha256_hex(&des_bytes);

    let make_params = || ReplaceRegularParams {
        leaf: "a.txt",
        rel_path: "a.txt",
        stage_name: ".stage",
        stage_rel: ".stage",
        disp_name: ".disp",
        disp_rel: ".disp",
        stage_fid,
        expected_old_sha: &old_sha,
        expected_old_size: init_bytes.len() as u64,
        expected_old_mode: 0o644,
        expected_new_sha: &new_sha,
        expected_new_size: des_bytes.len() as u64,
        expected_new_mode: 0o644,
        in_flight_displaced: false,
        is_rollback: false,
        root_path: std::path::Path::new("."),
    };

    // Case 1: atomic swap path — fsync error right after swap fails the step.
    let mut ops_swap = FakeDirOps::new(true);
    ops_swap.entries.insert("a.txt".into(), FakeFile { bytes: init_bytes.clone(), mode: 0o644, file_id: OsFileId { volume: 1, index: 10 } });
    ops_swap.entries.insert(".stage".into(), FakeFile { bytes: des_bytes.clone(), mode: 0o644, file_id: stage_fid });
    ops_swap.fail_fsync_on_call = Some(1);
    let err = replace_regular_via_exchange(&mut ops_swap, &make_params(), &UndoTestHooks::default()).unwrap_err();
    assert!(matches!(&err, UndoToPointError::Io { detail } if detail.contains("fsync")), "expected fsync Io error after swap, got {err:?}");

    // Case 2: atomic swap path — fsync error after recording displaced file fails the step.
    let mut ops_disp = FakeDirOps::new(true);
    ops_disp.entries.insert("a.txt".into(), FakeFile { bytes: init_bytes.clone(), mode: 0o644, file_id: OsFileId { volume: 1, index: 10 } });
    ops_disp.entries.insert(".stage".into(), FakeFile { bytes: des_bytes.clone(), mode: 0o644, file_id: stage_fid });
    ops_disp.fail_fsync_on_call = Some(2);
    let err = replace_regular_via_exchange(&mut ops_disp, &make_params(), &UndoTestHooks::default()).unwrap_err();
    assert!(matches!(&err, UndoToPointError::Io { detail } if detail.contains("fsync")), "expected fsync Io error after displace, got {err:?}");

    // Case 3: noreplace fallback — fsync error after final placement fails the step.
    let mut ops_fb = FakeDirOps::new(false);
    ops_fb.entries.insert("a.txt".into(), FakeFile { bytes: init_bytes.clone(), mode: 0o644, file_id: OsFileId { volume: 1, index: 10 } });
    ops_fb.entries.insert(".stage".into(), FakeFile { bytes: des_bytes.clone(), mode: 0o644, file_id: stage_fid });
    ops_fb.fail_fsync_on_call = Some(2);
    let err = replace_regular_via_exchange(&mut ops_fb, &make_params(), &UndoTestHooks::default()).unwrap_err();
    assert!(matches!(&err, UndoToPointError::Io { detail } if detail.contains("fsync")), "expected fsync Io error after fallback place, got {err:?}");

    // Windows directory flush remains best-effort on real directories.
    #[cfg(windows)]
    {
        let dir = tempfile::tempdir().unwrap();
        sync_dir(dir.path()).expect("Windows sync_dir must remain best-effort");
    }
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        sync_dir(dir.path()).expect("Unix sync_dir succeeds on local dir");
        assert!(sync_dir(&dir.path().join("does-not-exist")).is_err(), "Unix sync_dir must surface open/fsync errors");
    }
}

/// Defect 4 regression:
/// - Windows refuses mapped network drives by drive type (`DRIVE_REMOTE`) even when the remote
///   share reports `"NTFS"`, and refuses UNC paths and non-NTFS/ReFS filesystems.
/// - Linux refuses FUSE (`0x65735546`), 9P/WSL drvfs, overlayfs, NFS, CIFS/SMB, FAT/exFAT and
///   accepts only the explicit local POSIX filesystem allowlist.
/// - macOS requires `MNT_LOCAL` and `apfs`/`hfs`, refusing FUSE and network mounts.
#[test]
fn undo_to_point_fs_eligibility_refuses_remote_drives_and_fuse_mounts() {
    use super::undo_to_point::fs_ops::{
        FsCheckError, MACOS_MNT_LOCAL, WIN_DRIVE_CDROM, WIN_DRIVE_FIXED, WIN_DRIVE_REMOTE, WIN_DRIVE_REMOVABLE, check_linux_fs_magic,
        check_macos_fs_eligibility, check_windows_volume_eligibility,
    };

    // Windows: mapped network drive reporting NTFS must be refused by drive type.
    let err = check_windows_volume_eligibility(r"Z:\repo", WIN_DRIVE_REMOTE, "NTFS").unwrap_err();
    assert!(matches!(&err, FsCheckError::UnsafeFilesystem(msg) if msg.contains("DRIVE_REMOTE")), "expected DRIVE_REMOTE refusal, got {err:?}");

    // Windows: UNC path reporting NTFS must be refused even if drive type were fixed.
    assert!(matches!(check_windows_volume_eligibility(r"\\server\share\repo", WIN_DRIVE_FIXED, "NTFS"), Err(FsCheckError::UnsafeFilesystem(_))));
    assert!(matches!(check_windows_volume_eligibility(r"D:\repo", WIN_DRIVE_CDROM, "NTFS"), Err(FsCheckError::UnsafeFilesystem(_))));
    assert!(matches!(check_windows_volume_eligibility(r"E:\repo", WIN_DRIVE_FIXED, "FAT32"), Err(FsCheckError::UnsafeFilesystem(_))));
    assert!(check_windows_volume_eligibility(r"C:\repo", WIN_DRIVE_FIXED, "NTFS").is_ok());
    assert!(check_windows_volume_eligibility(r"D:\repo", WIN_DRIVE_REMOVABLE, "ReFS").is_ok());

    // Linux: FUSE, 9P, overlayfs, NFS, CIFS, SMB2, FAT, exFAT refused; local POSIX allowlist accepted.
    for rejected in [0x6573_5546u64, 0x0102_1997, 0x794c_7630, 0x6969, 0xff53_4d42, 0xfe53_4d42, 0x4d44, 0x2011_bab0, 0xdead_beef] {
        assert!(matches!(check_linux_fs_magic(rejected), Err(FsCheckError::UnsafeFilesystem(_))), "expected Linux magic 0x{rejected:x} to be refused");
    }
    for accepted in [0xef53u64, 0x5846_5342, 0x9123_683e, 0x0102_1994, 0xf2f5_2010, 0x2fc1_2fc1, 0xca45_1a4e] {
        assert!(check_linux_fs_magic(accepted).is_ok(), "expected Linux magic 0x{accepted:x} to be accepted");
    }

    // macOS: non-local mounts and FUSE/network filesystems refused; local apfs/hfs accepted.
    assert!(matches!(check_macos_fs_eligibility(0, "apfs"), Err(FsCheckError::UnsafeFilesystem(_))));
    for rejected in ["macfuse", "osxfuse", "fusefs", "smbfs", "nfs", "webdav", "msdos", "exfat"] {
        assert!(
            matches!(check_macos_fs_eligibility(MACOS_MNT_LOCAL, rejected), Err(FsCheckError::UnsafeFilesystem(_))),
            "expected macOS fs '{rejected}' to be refused"
        );
    }
    assert!(check_macos_fs_eligibility(MACOS_MNT_LOCAL, "apfs").is_ok());
    assert!(check_macos_fs_eligibility(MACOS_MNT_LOCAL, "hfs").is_ok());
}

/// Defect 5 regression:
/// A newer user version of a file that undo-to-point never touched is NOT a rollback failure:
/// rollback of an untouched path preserves the user's newer version and returns `clean == true`.
/// A path that undo DID touch before a user edit still reports `SkippedThirdVersion` (`clean == false`).
#[tokio::test]
async fn undo_to_point_rollback_untouched_newer_user_file_is_clean() {
    let mut rig = Rig::new();
    rig.write("a.txt", "a0\n");
    rig.write("b.txt", "b0\n");

    rig.begin("cp1").await;
    rig.edit("a.txt", Some("a1\n")).await;
    rig.edit("b.txt", Some("b1\n")).await;
    rig.seal("cp1").await;

    // Case A: prepared only (neither path touched on disk), user saves a newer version of b.txt.
    rig.review.prepare_undo_to_point(rig.prepare_req("op-untouched-all", &["cp1"])).await.expect("prepare A");
    rig.write("b.txt", "user-newer-b\n");
    let rb_a = rig.review.rollback_undo_to_point("s1", "op-untouched-all").await.expect("rollback A");
    assert!(rb_a.clean, "rollback of untouched newer user file must be clean, got: {rb_a:?}");
    assert!(rb_a.skipped_checkpoints.is_empty());
    assert!(rb_a.paths.iter().all(|p| !matches!(p.status, UndoRollbackPathStatus::SkippedThirdVersion { .. })));
    assert_eq!(rig.read("b.txt").as_deref(), Some("user-newer-b\n"), "untouched user file must be preserved");
    assert_eq!(rig.read("a.txt").as_deref(), Some("a1\n"));
    let rec_a = rig.review.reclaim_undo_to_point("s1", "op-untouched-all", UndoReclaimTarget::Restored).await.expect("reclaim A");
    assert!(rec_a.removed_operation_dir);

    // Restore b.txt to b1 for Case B: install crashes after touching a.txt, leaving b.txt untouched.
    rig.write("b.txt", "b1\n");
    rig.review.prepare_undo_to_point(rig.prepare_req("op-untouched-partial", &["cp1"])).await.expect("prepare B");
    let hooks = Arc::new(UndoTestHooks::default());
    hooks.fail_after_first_fs_effect.store(true, Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));
    let crash = rig.review.install_undo_to_point("s1", "op-untouched-partial").await.unwrap_err();
    assert_injected_crash(&crash);

    rig.fresh_process().await;
    // User writes a newer version to the untouched path `b.txt`.
    rig.write("b.txt", "user-newer-b-partial\n");
    let rb_b = rig.review.rollback_undo_to_point("s1", "op-untouched-partial").await.expect("rollback B");
    assert!(rb_b.clean, "rollback after partial install must be clean when only untouched path changed, got: {rb_b:?}");
    assert!(rb_b.skipped_checkpoints.is_empty());
    assert_eq!(rig.read("a.txt").as_deref(), Some("a1\n"), "touched path a.txt must roll back cleanly");
    assert_eq!(rig.read("b.txt").as_deref(), Some("user-newer-b-partial\n"), "untouched path b.txt must keep user bytes");
    let rec_b = rig.review.reclaim_undo_to_point("s1", "op-untouched-partial", UndoReclaimTarget::Restored).await.expect("reclaim B");
    assert!(rec_b.removed_operation_dir);

    // Case C: contrast — if undo DID install a.txt and then user modified a.txt, rollback must still
    // classify it as SkippedThirdVersion (`clean == false`) and preserve user bytes.
    rig.write("b.txt", "b1\n");
    rig.review.prepare_undo_to_point(rig.prepare_req("op-touched-conflict", &["cp1"])).await.expect("prepare C");
    rig.review.install_undo_to_point("s1", "op-touched-conflict").await.expect("install C");
    rig.write("a.txt", "user-over-installed-a\n");
    let rb_c = rig.review.rollback_undo_to_point("s1", "op-touched-conflict").await.expect("rollback C");
    assert!(!rb_c.clean, "rollback of a path modified after undo installed it must not be clean");
    assert!(rb_c.paths.iter().any(|p| p.path == "a.txt" && matches!(p.status, UndoRollbackPathStatus::SkippedThirdVersion { .. })));
    assert_eq!(rig.read("a.txt").as_deref(), Some("user-over-installed-a\n"));
}

// ── Round-2 independent review regression tests (findings 1, 2/9, 4, 5, 6, 8, 10, 14) ──

/// Finding 1 regression: `reclaim_undo_to_point` must never delete the operation directory unless
/// the workspace is verified to be in the requested settled state (`Committed` or `Restored`).
#[tokio::test]
async fn reclaim_refuses_to_delete_op_dir_unless_workspace_verified_settled() {
    use super::undo_to_point::manifest::operation_dir;

    let mut rig = Rig::new();
    rig.write("a.txt", "v0\n");

    rig.begin("cp1").await;
    rig.edit("a.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-reclaim-guard", &["cp1"])).await.expect("prepare");
    let op_dir = operation_dir(&rig.data.join("turn-snapshots"), "s1", "op-reclaim-guard");
    assert!(op_dir.is_dir());

    // Workspace is still Initial (not Desired): Committed reclaim must refuse to delete op_dir.
    let not_committed = rig.review.reclaim_undo_to_point("s1", "op-reclaim-guard", UndoReclaimTarget::Committed).await.expect("reclaim committed");
    assert!(!not_committed.removed_operation_dir, "must not delete op dir when workspace is still Initial");
    assert!(op_dir.is_dir());

    // Install moves workspace to Desired: Restored reclaim must refuse to delete op_dir.
    rig.review.install_undo_to_point("s1", "op-reclaim-guard").await.expect("install");
    let not_restored = rig.review.reclaim_undo_to_point("s1", "op-reclaim-guard", UndoReclaimTarget::Restored).await.expect("reclaim restored");
    assert!(!not_restored.removed_operation_dir, "must not delete op dir when workspace is still Desired");
    assert!(op_dir.is_dir());

    // After rollback restores Initial, Restored reclaim verifies and deletes op_dir.
    let rb = rig.review.rollback_undo_to_point("s1", "op-reclaim-guard").await.expect("rollback");
    assert!(rb.clean);
    let restored = rig.review.reclaim_undo_to_point("s1", "op-reclaim-guard", UndoReclaimTarget::Restored).await.expect("reclaim after rollback");
    assert!(restored.removed_operation_dir, "op dir must be removed once workspace is verified restored");
    assert!(!op_dir.exists());
}

/// Findings 2 & 9 regression: when atomic exchange and atomic no-replace rename are unsupported,
/// replacement refuses with closed `UnsafeReplacement` without touching `leaf` or leaving any
/// linkat/unlinkat crash window.
#[test]
fn unsupported_noreplace_rename_refuses_with_unsafe_replacement_without_touching_target() {
    use super::undo_to_point::fs_ops::{ReplaceRegularParams, replace_regular_via_exchange};
    use super::undo_to_point::manifest::{OsFileId, sha256_hex};

    let init_bytes = b"agent-v1\n".to_vec();
    let des_bytes = b"orig-v0\n".to_vec();
    let stage_fid = OsFileId { volume: 1, index: 20 };
    let old_sha = sha256_hex(&init_bytes);
    let new_sha = sha256_hex(&des_bytes);

    let mut ops = FakeDirOps::new(false);
    ops.noreplace_supported = false;
    ops.entries.insert("a.txt".into(), FakeFile { bytes: init_bytes.clone(), mode: 0o644, file_id: OsFileId { volume: 1, index: 10 } });
    ops.entries.insert(".stage".into(), FakeFile { bytes: des_bytes.clone(), mode: 0o644, file_id: stage_fid });

    let params = ReplaceRegularParams {
        leaf: "a.txt",
        rel_path: "a.txt",
        stage_name: ".stage",
        stage_rel: ".stage",
        disp_name: ".disp",
        disp_rel: ".disp",
        stage_fid,
        expected_old_sha: &old_sha,
        expected_old_size: init_bytes.len() as u64,
        expected_old_mode: 0o644,
        expected_new_sha: &new_sha,
        expected_new_size: des_bytes.len() as u64,
        expected_new_mode: 0o644,
        in_flight_displaced: false,
        is_rollback: false,
        root_path: std::path::Path::new("."),
    };

    let err = replace_regular_via_exchange(&mut ops, &params, &UndoTestHooks::default()).unwrap_err();
    match err {
        UndoToPointError::Refused { refusals } => {
            assert_eq!(refusals.len(), 1);
            assert_eq!(refusals[0].reason, UndoToPointRefusalReason::UnsafeReplacement);
            assert_eq!(refusals[0].path.as_deref(), Some("a.txt"));
        }
        other => panic!("expected Refused(UnsafeReplacement), got {other:?}"),
    }
    assert_eq!(ops.entries.get("a.txt").map(|f| f.bytes.as_slice()), Some(init_bytes.as_slice()), "target must remain untouched");
    assert!(!ops.entries.contains_key(".disp"), "no partial displacement artifact may exist");
    assert!(!ops.entries.contains_key(".stage"), "verified stage file must be cleaned up");
}

/// Finding 5 regression: operation directories and manifests are bound to `session_id`; another
/// thread using the same `operation_id` cannot classify, install, rollback, or adopt it.
#[tokio::test]
async fn operation_storage_and_manifest_are_bound_to_session_id() {
    use super::undo_to_point::manifest::{manifest_path, operation_dir};

    let mut rig = Rig::new();
    rig.write("bound.txt", "v0\n");

    rig.begin("cp1").await;
    rig.edit("bound.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-shared-id", &["cp1"])).await.expect("prepare s1");

    assert!(matches!(rig.review.classify_undo_to_point("s2", "op-shared-id").await, Err(UndoToPointError::NotFound { .. })));
    assert!(matches!(rig.review.install_undo_to_point("s2", "op-shared-id").await, Err(UndoToPointError::NotFound { .. })));
    assert!(matches!(rig.review.rollback_undo_to_point("s2", "op-shared-id").await, Err(UndoToPointError::NotFound { .. })));

    // Even if s1's manifest file is copied verbatim into s2's op directory, decode must reject
    // the mismatched `session_id` as `CorruptManifest`.
    let s1_dir = operation_dir(&rig.data.join("turn-snapshots"), "s1", "op-shared-id");
    let s2_dir = operation_dir(&rig.data.join("turn-snapshots"), "s2", "op-shared-id");
    assert_ne!(s1_dir, s2_dir);
    std::fs::create_dir_all(&s2_dir).unwrap();
    std::fs::copy(manifest_path(&s1_dir), manifest_path(&s2_dir)).unwrap();

    assert!(matches!(rig.review.classify_undo_to_point("s2", "op-shared-id").await, Err(UndoToPointError::CorruptManifest { .. })));
    // s1's own operation remains intact and usable.
    let s1_class = rig.review.classify_undo_to_point("s1", "op-shared-id").await.expect("classify s1");
    assert_eq!(s1_class.session_id, "s1");
    assert_eq!(s1_class.paths[0].class, UndoPathClass::Initial);
}

/// Finding 6 regression: undoing the only file in a pre-existing directory must keep that
/// directory, while directories created by the removed turn are pruned.
#[tokio::test]
async fn undo_prunes_only_directories_created_by_removed_turns() {
    let mut rig = Rig::new();
    std::fs::create_dir_all(rig.ws.join("preexisting")).unwrap();

    rig.begin("cp1").await;
    rig.edit_with_created_dirs("preexisting/only.txt", Some("in preexisting\n"), Vec::new()).await;
    rig.edit_with_created_dirs(
        "created_by_turn/sub/new.txt",
        Some("in created dir\n"),
        vec![plain(&rig.ws.join("created_by_turn")), plain(&rig.ws.join("created_by_turn/sub"))],
    )
    .await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-prune", &["cp1"])).await.expect("prepare");
    rig.review.install_undo_to_point("s1", "op-prune").await.expect("install");

    assert!(!rig.exists("preexisting/only.txt"));
    assert!(rig.ws.join("preexisting").is_dir(), "pre-existing directory must NOT be removed when its only file is undone");
    assert!(!rig.exists("created_by_turn/sub/new.txt"));
    assert!(!rig.ws.join("created_by_turn/sub").exists(), "turn-created subdirectory must be pruned");
    assert!(!rig.ws.join("created_by_turn").exists(), "turn-created parent directory must be pruned");
}

/// Finding 10 regression: paths whose net change across removed turns is a no-op (e.g. created in
/// turn 1, deleted in turn 2) must not be reported in `installed_paths` or `already_desired_paths`.
#[tokio::test]
async fn noop_paths_are_not_counted_as_already_desired_or_reverted() {
    let mut rig = Rig::new();
    rig.write("real.txt", "v0\n");

    rig.begin("cp1").await;
    rig.edit("real.txt", Some("v1\n")).await;
    rig.edit("temp.txt", Some("ephemeral\n")).await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("temp.txt", None).await;
    rig.seal("cp2").await;

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-noop", &["cp2", "cp1"])).await.expect("prepare");
    assert_eq!(prepared.affected_paths, vec!["real.txt"]);

    let installed = rig.review.install_undo_to_point("s1", "op-noop").await.expect("install");
    assert_eq!(installed.installed_paths, vec!["real.txt"]);
    assert!(installed.already_desired_paths.is_empty(), "noop path must not appear in already_desired_paths: {:?}", installed.already_desired_paths);
    assert_eq!(rig.read("real.txt").as_deref(), Some("v0\n"));
    assert!(!rig.exists("temp.txt"));
}

/// Finding 14 regression: a deletion recorded via tool review with `before_mode` populates
/// `startMode` and reverts cleanly in file mode (without `MissingOriginalMode` refusal).
#[tokio::test]
async fn tool_recorded_deletion_with_before_mode_reverts_cleanly() {
    let mut rig = Rig::new();
    rig.write("tool_del.txt", "deleted-by-tool\n");

    rig.begin("cp1").await;
    rig.edit("tool_del.txt", None).await;
    rig.seal("cp1").await;

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest {
            session_id: "s1".into(),
            checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp1".into(), owner_session_id: None }],
            worktree_root: Some(rig.ws_text.clone()),
        })
        .await
        .expect("preview");
    assert!(preview.refusals.is_empty(), "tool-recorded deletion with mode must not refuse: {:?}", preview.refusals);

    rig.review.prepare_undo_to_point(rig.prepare_req("op-tool-del", &["cp1"])).await.expect("prepare");
    rig.review.install_undo_to_point("s1", "op-tool-del").await.expect("install");
    assert_eq!(rig.read("tool_del.txt").as_deref(), Some("deleted-by-tool\n"));
}

/// Finding 4 regression (Unix-only; compiles and runs on Unix CI): inspecting a FIFO must check
/// file type via `fstatat(AT_SYMLINK_NOFOLLOW)` without opening and return `Unsafe` immediately
/// instead of blocking forever.
#[cfg(unix)]
#[test]
fn unix_inspect_rejects_fifo_without_blocking() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let root = super::undo_to_point::fs_ops::capture_root_identity(&plain(dir.path()), "tracked").expect("root identity");
    let fifo_path = dir.path().join("blocked.fifo");
    let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());

    let inspected = super::undo_to_point::fs_ops::inspect_path(&root, "blocked.fifo").expect("inspect fifo");
    assert!(
        matches!(inspected, super::undo_to_point::fs_ops::WorkspaceInspect::Unsafe(ref msg) if msg.contains("not a regular file")),
        "FIFO must be rejected as Unsafe without blocking, got {inspected:?}"
    );
}

/// Finding 8 regression (Unix-only; compiles and runs on Unix CI): root and file identity use the
/// reboot-stable volume identifier rather than raw `st_dev`, and root verification matches/rejects
/// volume changes consistently.
#[cfg(unix)]
#[test]
fn unix_root_and_file_identity_use_stable_volume_id() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("probe.txt"), "hello\n").unwrap();

    let root = super::undo_to_point::fs_ops::capture_root_identity(&plain(dir.path()), "tracked").expect("capture root");
    super::undo_to_point::fs_ops::verify_root_identity(&root).expect("verify matching root");

    let inspected = super::undo_to_point::fs_ops::inspect_path(&root, "probe.txt").expect("inspect file");
    match inspected {
        super::undo_to_point::fs_ops::WorkspaceInspect::RegularFile { file_id, .. } => {
            assert_eq!(file_id.volume, root.volume, "inspected file must carry the same stable volume id as its root");
        }
        other => panic!("expected RegularFile, got {other:?}"),
    }

    let mut wrong_vol = root.clone();
    wrong_vol.volume ^= 0x55aa_55aa_55aa_55aa;
    assert!(super::undo_to_point::fs_ops::verify_root_identity(&wrong_vol).is_err(), "mismatched stable volume must be rejected");
}

/// Finding 2/9 regression (Unix-only; compiles and runs on Unix CI): guarded removal on Unix
/// preserves a concurrent atomic save at `leaf` without ever unlinking an unverified name.
#[cfg(unix)]
#[tokio::test]
async fn unix_guarded_removal_preserves_concurrent_atomic_save() {
    let mut rig = Rig::new();
    rig.begin("cp1").await;
    rig.edit("created.txt", Some("agent-created\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-unix-rm", &["cp1"])).await.expect("prepare");
    let hooks = Arc::new(UndoTestHooks::default());
    *hooks.before_install_path.lock().unwrap() = Some((
        "created.txt".to_owned(),
        Arc::new(|root| {
            let tmp = root.join(".editor-tmp");
            std::fs::write(&tmp, "EDITOR_ATOMIC_SAVE\n").unwrap();
            std::fs::rename(&tmp, root.join("created.txt")).unwrap();
        }),
    ));
    rig.review.set_undo_test_hooks(Some(hooks));

    let err = rig.review.install_undo_to_point("s1", "op-unix-rm").await.unwrap_err();
    assert!(matches!(err, UndoToPointError::Conflict { ref path, .. } if path == "created.txt"), "got {err:?}");
    assert_eq!(rig.read("created.txt").as_deref(), Some("EDITOR_ATOMIC_SAVE\n"));
}

/// Finding 1 detail regression (Windows): a file held open for writing by another process must
/// return an `Io` error (not `Conflict` / user-changed path) during install and rollback.
#[cfg(windows)]
#[tokio::test]
async fn windows_file_held_open_reports_io_not_user_changed_conflict() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let mut rig = Rig::new();
    rig.write("locked.txt", "v0\n");
    rig.begin("cp1").await;
    rig.edit("locked.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-locked", &["cp1"])).await.expect("prepare");

    // Hold the file open for writing with only FILE_SHARE_READ so exclusive replacement hits ERROR_SHARING_VIOLATION.
    let holder = std::fs::OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ).open(rig.ws.join("locked.txt")).expect("hold locked.txt open");

    let err = rig.review.install_undo_to_point("s1", "op-locked").await.expect_err("locked file must fail install");
    assert!(
        matches!(err, UndoToPointError::Io { ref detail } if detail.contains("held open") || detail.contains("locked")),
        "held-open file must be UndoToPointError::Io, not Conflict/user-changed: {err:?}"
    );
    drop(holder);

    // Once released, install succeeds cleanly; then hold it open during rollback and verify Io (not SkippedThirdVersion).
    rig.review.install_undo_to_point("s1", "op-locked").await.expect("install after unlock");
    assert_eq!(rig.read("locked.txt").as_deref(), Some("v0\n"));

    let holder_rb = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .open(rig.ws.join("locked.txt"))
        .expect("hold locked.txt open for rollback");
    let rb_err = rig.review.rollback_undo_to_point("s1", "op-locked").await.expect_err("locked file must fail rollback");
    assert!(
        matches!(rb_err, UndoToPointError::Io { ref detail } if detail.contains("held open") || detail.contains("locked")),
        "held-open file on rollback must return UndoToPointError::Io (not SkippedThirdVersion): {rb_err:?}"
    );
    drop(holder_rb);
}

/// Round-3 item 2 regression: separator normalization rewrites `\` to `/` ONLY on Windows; on Unix
/// a literal backslash in a filename is preserved verbatim and never treated as a path separator.
#[test]
fn normalize_sep_only_rewrites_backslash_on_windows() {
    let sample = r"foo\bar.txt";
    let expected = if cfg!(windows) { "foo/bar.txt" } else { r"foo\bar.txt" };
    assert_eq!(super::patch::normalize_sep(sample), expected);
    assert_eq!(super::patch::safe_change_path(sample).as_deref(), Some(expected));
    assert_eq!(super::patch::change_path_key(sample), expected);
}

/// Round-3 item 2 regression (Unix-only; compiles and runs on Unix CI): a filename containing a
/// literal backslash (`foo\bar.txt`) must not be split into `foo/bar.txt` during recording or undo.
#[cfg(unix)]
#[tokio::test]
async fn unix_literal_backslash_filename_is_not_split_into_separator() {
    let mut rig = Rig::new();
    rig.write(r"foo\bar.txt", "literal-v0\n");
    rig.write("foo/bar.txt", "subdir-untouched\n");

    rig.begin("cp1").await;
    rig.edit(r"foo\bar.txt", Some("literal-v1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-unix-bs", &["cp1"])).await.expect("prepare");
    rig.review.install_undo_to_point("s1", "op-unix-bs").await.expect("install");

    assert_eq!(rig.read(r"foo\bar.txt").as_deref(), Some("literal-v0\n"), "literal backslash file must be reverted");
    assert_eq!(rig.read("foo/bar.txt").as_deref(), Some("subdir-untouched\n"), "separate subdir file must never be touched");
}

/// Round-3 item 3 regression: a net-zero path (created in an earlier removed turn and deleted in a
/// later removed turn) must classify as `UndoPathClass::NoOp` (never `Desired`), so a crash in
/// `Prepared` never mistakes a no-op path for proof that installation started.
#[tokio::test]
async fn net_zero_noop_path_classifies_as_noop_not_desired() {
    let mut rig = Rig::new();
    rig.write("real.txt", "v0\n");

    rig.begin("cp1").await;
    rig.edit("real.txt", Some("v1\n")).await;
    rig.edit("ephemeral.txt", Some("temp\n")).await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("ephemeral.txt", None).await;
    rig.seal("cp2").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-noop-class", &["cp2", "cp1"])).await.expect("prepare");
    let class = rig.review.classify_undo_to_point("s1", "op-noop-class").await.expect("classify");
    let eph = class.paths.iter().find(|p| p.path == "ephemeral.txt").expect("ephemeral.txt in manifest");
    assert_eq!(eph.class, UndoPathClass::NoOp, "net-zero path must be NoOp, not Desired");
    let real = class.paths.iter().find(|p| p.path == "real.txt").expect("real.txt in manifest");
    assert_eq!(real.class, UndoPathClass::Initial, "untouched real.txt must be Initial");
}

/// Round-3 item 7 regression (Unix-only; compiles and runs on Unix CI): permission/I-O failures on
/// Unix classify as `Io` (same as Windows), never as a user-changed conflict or `Unsafe`.
#[cfg(unix)]
#[tokio::test]
async fn unix_permission_denied_reports_io_not_user_changed_conflict() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let mut rig = Rig::new();
    rig.write("secret.txt", "v0\n");
    rig.begin("cp1").await;
    rig.edit("secret.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    rig.review.prepare_undo_to_point(rig.prepare_req("op-unix-eperm", &["cp1"])).await.expect("prepare");

    let target = rig.ws.join("secret.txt");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let err = rig.review.install_undo_to_point("s1", "op-unix-eperm").await.expect_err("unreadable file must fail");
    let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644));

    assert!(matches!(err, UndoToPointError::Io { .. }), "Unix permission denied must classify as UndoToPointError::Io, not Conflict: {err:?}");
}

/// Defect 10: preview and prepare must refuse `RootUnavailable` when no record has a recorded root,
/// rather than falling back to `request.worktree_root`.
#[tokio::test]
async fn undo_to_point_refuses_root_unavailable_when_record_has_no_root() {
    let mut rig = Rig::new();
    rig.write("a.txt", "before\n");
    rig.begin("cp-noroot").await;
    rig.edit("a.txt", Some("after\n")).await;
    rig.seal("cp-noroot").await;

    // Strip the recorded `root` from the stored record on disk.
    let mut rec = rig.review.store().load_turn_change_record("s1", "cp-noroot").await.expect("record exists");
    rec.insert("root".into(), serde_json::Value::String(String::new()));
    rig.review.store().upsert_turn_change_record("s1", &rec).await.expect("upsert rootless record");

    rig.fresh_process().await;

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest {
            session_id: "s1".into(),
            checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp-noroot".into(), owner_session_id: None }],
            worktree_root: Some(rig.ws_text.clone()),
        })
        .await
        .expect("preview succeeds with refusal");
    assert!(
        preview.refusals.iter().any(|r| r.reason == UndoToPointRefusalReason::RootUnavailable),
        "preview must refuse RootUnavailable when record has no root, got {:?}",
        preview.refusals
    );

    let err = rig.review.prepare_undo_to_point(rig.prepare_req("op-noroot", &["cp-noroot"])).await.expect_err("prepare must refuse RootUnavailable");
    match err {
        UndoToPointError::Refused { refusals } => {
            assert!(refusals.iter().any(|r| r.reason == UndoToPointRefusalReason::RootUnavailable), "prepare must refuse RootUnavailable, got {refusals:?}");
        }
        other => panic!("expected Refused(RootUnavailable), got {other:?}"),
    }
}

/// A hand-edited path (or blocked rename component) in a multi-file range is excluded individually
/// and left untouched while every other restorable path reverts cleanly across turns.
#[tokio::test]
async fn undo_to_point_excludes_hand_edited_path_and_restores_others() {
    let mut rig = Rig::new();
    rig.write("clean.txt", "c0\n");
    rig.write("hand.txt", "h0\n");
    rig.write("src.txt", "r0\n");

    rig.begin("cp1").await;
    rig.edit("clean.txt", Some("c1\n")).await;
    rig.edit("hand.txt", Some("h1\n")).await;
    rig.rename("src.txt", "dst.txt", "r1\n").await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("clean.txt", Some("c2\n")).await;
    rig.edit("hand.txt", Some("h2\n")).await;
    rig.edit("dst.txt", Some("r2\n")).await;
    rig.seal("cp2").await;

    // User hand-edits `hand.txt` and creates a brand-new file at `src.txt` (blocking the rename component).
    rig.write("hand.txt", "h2-user-edit\n");
    rig.write("src.txt", "user-new-src\n");

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest {
            session_id: "s1".into(),
            checkpoints: vec![
                UndoToPointCheckpoint { checkpoint_id: "cp2".into(), owner_session_id: None },
                UndoToPointCheckpoint { checkpoint_id: "cp1".into(), owner_session_id: None },
            ],
            worktree_root: Some(rig.ws_text.clone()),
        })
        .await
        .expect("preview succeeds with partial exclusions");
    assert!(preview.has_revertable_files, "clean.txt must stay revertable: {preview:?}");
    assert!(
        preview.refusals.iter().any(|r| r.path.as_deref() == Some("hand.txt") && r.reason == UndoToPointRefusalReason::FileModifiedSinceTurn),
        "hand.txt must be listed with FileModifiedSinceTurn: {:?}",
        preview.refusals
    );
    assert!(
        preview.refusals.iter().any(|r| r.path.as_deref() == Some("src.txt") && r.reason == UndoToPointRefusalReason::RenameDestinationExists),
        "src.txt must be listed with RenameDestinationExists: {:?}",
        preview.refusals
    );
    for cp in &preview.checkpoints {
        let clean_entry = cp.files.iter().find(|f| f.path == "clean.txt").expect("clean.txt in cp");
        assert_eq!(clean_entry.state, UndoPreviewFileState::Revertable);
        let hand_entry = cp.files.iter().find(|f| f.path == "hand.txt").expect("hand.txt in cp");
        assert_eq!(hand_entry.state, UndoPreviewFileState::NotRevertable);
        assert_eq!(hand_entry.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));
        let dst_entry = cp.files.iter().find(|f| f.path == "dst.txt").expect("dst.txt in cp");
        assert_eq!(dst_entry.state, UndoPreviewFileState::NotRevertable);
    }

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-hand-partial", &["cp2", "cp1"])).await.expect("prepare partial");
    assert_eq!(prepared.affected_paths, vec!["clean.txt".to_owned()]);

    let installed = rig.review.install_undo_to_point("s1", "op-hand-partial").await.expect("install partial");
    assert_eq!(installed.installed_paths, vec!["clean.txt".to_owned()]);
    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-hand-partial", UndoReclaimTarget::Committed).await.expect("reclaim partial");
    assert!(reclaimed.workspace_verified);

    assert_eq!(rig.read("clean.txt").as_deref(), Some("c0\n"), "clean.txt must be restored across both turns");
    assert_eq!(rig.read("hand.txt").as_deref(), Some("h2-user-edit\n"), "hand-edited path must never be overwritten");
    assert_eq!(rig.read("src.txt").as_deref(), Some("user-new-src\n"), "rename destination conflict must remain untouched");
    assert_eq!(rig.read("dst.txt").as_deref(), Some("r2\n"), "coupled rename source must not be half-reverted");
    assert_eq!(
        file_states(&rig.changes("cp1").await),
        vec![("clean.txt".into(), "reverted".into()), ("dst.txt".into(), "applied".into()), ("hand.txt".into(), "applied".into())]
    );
    assert_eq!(
        file_states(&rig.changes("cp2").await),
        vec![("clean.txt".into(), "reverted".into()), ("dst.txt".into(), "applied".into()), ("hand.txt".into(), "applied".into())]
    );
}

/// Regression (finding 6): exclusion and reconciliation keys MUST use exact untrimmed paths so a
/// leading-space filename (`" report.txt"`) never collides with `"report.txt"`.
#[tokio::test]
async fn undo_to_point_exact_path_key_distinguishes_leading_space_paths() {
    let mut rig = Rig::new();
    rig.write("report.txt", "clean-v0\n");
    rig.write(" report.txt", "spaced-v0\n");

    rig.begin("cp1").await;
    rig.edit("report.txt", Some("clean-v1\n")).await;
    rig.edit(" report.txt", Some("spaced-v1\n")).await;
    rig.seal("cp1").await;

    // Hand-edit only `" report.txt"`; `"report.txt"` remains untouched and restorable.
    rig.write(" report.txt", "spaced-user-edit\n");

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest {
            session_id: "s1".into(),
            checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp1".into(), owner_session_id: None }],
            worktree_root: Some(rig.ws_text.clone()),
        })
        .await
        .expect("preview succeeds");
    assert!(preview.has_revertable_files, "report.txt must stay revertable: {preview:?}");
    let clean_f = preview.checkpoints[0].files.iter().find(|f| f.path == "report.txt").expect("report.txt");
    assert_eq!(clean_f.state, UndoPreviewFileState::Revertable);
    let spaced_f = preview.checkpoints[0].files.iter().find(|f| f.path == " report.txt").expect(" leading-space report.txt");
    assert_eq!(spaced_f.state, UndoPreviewFileState::NotRevertable);
    assert_eq!(spaced_f.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-exact-key", &["cp1"])).await.expect("prepare");
    assert_eq!(prepared.affected_paths, vec!["report.txt".to_owned()]);
    assert!(
        prepared.excluded.iter().any(|r| r.path.as_deref() == Some(" report.txt") && r.reason == UndoToPointRefusalReason::FileModifiedSinceTurn),
        "prepared.excluded must list ' report.txt' with FileModifiedSinceTurn, got {:?}",
        prepared.excluded
    );
    assert!(
        !prepared.excluded.iter().any(|r| r.path.as_deref() == Some("report.txt")),
        "report.txt must not collide with ' report.txt': {:?}",
        prepared.excluded
    );

    rig.review.install_undo_to_point("s1", "op-exact-key").await.expect("install");
    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-exact-key", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert!(reclaimed.workspace_verified);

    assert_eq!(rig.read("report.txt").as_deref(), Some("clean-v0\n"), "report.txt must be restored");
    assert_eq!(rig.read(" report.txt").as_deref(), Some("spaced-user-edit\n"), "' report.txt' must stay untouched");
    let states = file_states(&rig.changes("cp1").await);
    assert!(states.contains(&("report.txt".into(), "reverted".into())), "report.txt must be marked reverted: {states:?}");
    assert!(states.contains(&(" report.txt".into(), "applied".into())), "' report.txt' must stay applied: {states:?}");
}

/// Regression (finding 10): rename paths recorded on a `patchOmitted` entry (`oldPath` + `stepPaths`)
/// MUST couple with earlier turns so none of the rename endpoints are half-reverted; and an omitted
/// rename entry missing its source endpoint MUST refuse with `ReviewStateUnknown`.
#[tokio::test]
async fn undo_to_point_couples_omitted_patch_rename_endpoints_and_refuses_unknown_rename() {
    let mut rig = Rig::new();
    rig.write("clean.txt", "c0\n");
    rig.write("old.txt", "a0\n");
    rig.write("mid.txt", "m0\n");

    rig.begin("cp1").await;
    rig.edit("clean.txt", Some("c1\n")).await;
    rig.edit("old.txt", Some("a1\n")).await;
    rig.edit("mid.txt", Some("m1\n")).await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("clean.txt", Some("c2\n")).await;
    // Simulate a multi-step rename `old.txt -> mid.txt -> new.txt` whose patch was omitted.
    std::fs::remove_file(rig.ws.join("old.txt")).unwrap();
    rig.write("new.txt", "a1-renamed\n");
    rig.seal("cp2").await;

    let mut rec2 = rig.review.store().load_turn_change_record("s1", "cp2").await.expect("cp2 record");
    let files2 = rec2.get_mut("files").and_then(Value::as_array_mut).expect("files array");
    files2.push(serde_json::json!({
        "path": "new.txt",
        "oldPath": "old.txt",
        "stepPaths": ["mid.txt"],
        "status": "R",
        "state": "applied",
        "revertable": false,
        "patchOmitted": true,
        "patch": null,
        "reasonCode": "content_omitted",
        "reason": "change is too large to keep for undo"
    }));
    rig.review.store().upsert_turn_change_record("s1", &rec2).await.expect("save omitted rename");
    rig.fresh_process().await;

    // Part A: `old.txt`, `mid.txt`, and `new.txt` are coupled and excluded; `clean.txt` restores to c0.
    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-omit-ren", &["cp2", "cp1"])).await.expect("prepare partial");
    assert_eq!(prepared.affected_paths, vec!["clean.txt".to_owned()]);
    for coupled in ["new.txt", "old.txt", "mid.txt"] {
        assert!(
            prepared.excluded.iter().any(|r| r.path.as_deref() == Some(coupled) && r.reason == UndoToPointRefusalReason::ContentOmitted),
            "expected coupled endpoint {coupled} excluded with ContentOmitted, got {:?}",
            prepared.excluded
        );
    }
    rig.review.install_undo_to_point("s1", "op-omit-ren").await.expect("install");
    rig.review.reclaim_undo_to_point("s1", "op-omit-ren", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert_eq!(rig.read("clean.txt").as_deref(), Some("c0\n"), "unrelated file must restore");
    assert!(!rig.exists("old.txt"), "old.txt must not be resurrected behind omitted rename");
    assert_eq!(rig.read("mid.txt").as_deref(), Some("m1\n"), "intermediate rename endpoint must stay untouched");
    assert_eq!(rig.read("new.txt").as_deref(), Some("a1-renamed\n"), "omitted rename target must stay untouched");

    // Part B: an omitted rename (`status: "R"`) with no `oldPath`/`stepPaths` must refuse whole-op as `ReviewStateUnknown`.
    let mut rec2_unk = rig.review.store().load_turn_change_record("s1", "cp2").await.expect("cp2 record");
    let files2_unk = rec2_unk.get_mut("files").and_then(Value::as_array_mut).expect("files array");
    files2_unk.retain(|f| f.get("path").and_then(Value::as_str) != Some("new.txt"));
    files2_unk.push(serde_json::json!({
        "path": "new.txt",
        "status": "R",
        "state": "applied",
        "revertable": false,
        "patchOmitted": true,
        "patch": null,
        "reasonCode": "content_omitted",
        "reason": "change is too large to keep for undo"
    }));
    rig.review.store().upsert_turn_change_record("s1", &rec2_unk).await.expect("save unknown rename");
    rig.fresh_process().await;

    let err = rig.review.prepare_undo_to_point(rig.prepare_req("op-omit-unk", &["cp2", "cp1"])).await.expect_err("must refuse unknown rename endpoint");
    match err {
        UndoToPointError::Refused { refusals } => {
            assert!(
                refusals.iter().any(|r| r.path.as_deref() == Some("new.txt") && r.reason == UndoToPointRefusalReason::ReviewStateUnknown),
                "expected ReviewStateUnknown for omitted rename missing source path, got {refusals:?}"
            );
        }
        other => panic!("expected Refused(ReviewStateUnknown), got {other:?}"),
    }
}

/// A chat-only turn whose record was evicted under the session's change budget must not block an
/// undo spanning it, whereas an evicted turn that may have changed files (edit, shell/worktree,
/// capture error) or an unknown checkpoint must still refuse with `RecordMissingOrEvicted`.
#[tokio::test]
async fn undo_to_point_evicted_chat_only_turn_does_not_block_range_while_evicted_edit_refuses() {
    let mut rig = Rig::new();
    rig.write("b.txt", "b0\n");
    rig.write("c.txt", "c0\n");

    // Earlier undoable turn (17 MiB) so a later 16 MiB turn crosses the 32 MiB session budget.
    let big_old = serde_json::json!({
        "checkpointId": "cp-big-old",
        "kind": "tracked",
        "root": rig.ws_text,
        "files": [{"path": "old.txt", "patch": format!("p{}", "x".repeat(17 * 1024 * 1024))}]
    });
    rig.review.store().upsert_turn_change_record("s1", big_old.as_object().unwrap()).await.expect("store big old");

    // Earlier view-only shell turn (nothing to undo, but changed a file outside tools).
    let shell_turn = serde_json::json!({
        "checkpointId": "cp-shell",
        "kind": "tracked",
        "root": rig.ws_text,
        "files": [],
        "worktree": [{
            "path": "gen.txt",
            "status": "A",
            "revertable": false,
            "outsideTools": true,
            "patch": null
        }],
        "outside": []
    });
    rig.review.store().upsert_turn_change_record("s1", shell_turn.as_object().unwrap()).await.expect("store shell turn");

    // Earlier capture-failed turn (nothing to undo, but may have changed files).
    let capture_failed_rec = super::recovery::TurnRecoveryRecord {
        root: rig.ws_text.clone(),
        kind: "tracked".into(),
        root_identity: None,
        baseline_tree: String::new(),
        end_tree: String::new(),
        paths: Vec::new(),
        not_covered_scopes: Vec::new(),
        capture_error: Some(mixdog_core_api::turn_review::RecoveryExcludedReason::ScanFailed),
    };
    let capture_failed_turn = serde_json::json!({
        "checkpointId": "cp-cap-err",
        "kind": "tracked",
        "root": rig.ws_text,
        "files": [],
        "outside": [],
        "recovery": super::recovery::turn_recovery_to_value(&capture_failed_rec),
    });
    rig.review.store().upsert_turn_change_record("s1", capture_failed_turn.as_object().unwrap()).await.expect("store capture_failed turn");

    // Real turns: edit cp2, chat-only cp3, edit cp4.
    rig.begin("cp2").await;
    rig.edit("b.txt", Some("b1\n")).await;
    rig.seal("cp2").await;

    rig.begin("cp3").await;
    rig.seal("cp3").await;

    rig.begin("cp4").await;
    rig.edit("c.txt", Some("c1\n")).await;
    rig.seal("cp4").await;

    // Push the session past the 32 MiB budget so view-only/no-edit records (cp-shell, cp-cap-err,
    // cp3) and the oldest undoable record (cp-big-old) are evicted while cp2 and cp4 survive.
    let big_new = serde_json::json!({
        "checkpointId": "cp-big-new",
        "kind": "tracked",
        "root": rig.ws_text,
        "files": [{"path": "new.txt", "patch": format!("q{}", "y".repeat(16 * 1024 * 1024))}]
    });
    rig.review.store().upsert_turn_change_record("s1", big_new.as_object().unwrap()).await.expect("store big new");

    assert!(rig.review.store().load_turn_change_record("s1", "cp3").await.is_none(), "cp3 should be evicted");
    assert!(rig.review.store().load_turn_change_record("s1", "cp-shell").await.is_none(), "cp-shell should be evicted");
    assert!(rig.review.store().load_turn_change_record("s1", "cp-cap-err").await.is_none(), "cp-cap-err should be evicted");
    assert!(rig.review.store().load_turn_change_record("s1", "cp-big-old").await.is_none(), "cp-big-old should be evicted");
    assert!(rig.review.store().load_turn_change_record("s1", "cp2").await.is_some(), "cp2 should survive");
    assert!(rig.review.store().load_turn_change_record("s1", "cp4").await.is_some(), "cp4 should survive");

    // Survives a restart.
    rig.fresh_process().await;

    // An all-no-op range containing only the evicted chat-only turn (no recorded root) previews
    // and prepares cleanly without refusing RootUnavailable.
    let noop_preview = rig.review.preview_undo_to_point(rig.preview_req(&["cp3"])).await.expect("all-noop preview");
    assert!(noop_preview.refusals.is_empty(), "all-noop evicted range must not refuse, got {:?}", noop_preview.refusals);
    assert_eq!(noop_preview.checkpoints.len(), 1);
    assert_eq!(noop_preview.checkpoints[0].disposition, UndoCheckpointDisposition::NoEdits);
    let noop_prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-evicted-chat-only", &["cp3"])).await.expect("all-noop prepare");
    assert!(noop_prepared.affected_paths.is_empty());
    assert_eq!(noop_prepared.checkpoints[0].disposition, UndoCheckpointDisposition::NoEdits);

    // Part A: evicted chat-only turn `cp3` does not block preview, prepare, or install.
    let preview = rig.review.preview_undo_to_point(rig.preview_req(&["cp4", "cp3", "cp2"])).await.expect("preview");
    assert!(preview.refusals.is_empty(), "evicted chat-only turn must not refuse preview, got {:?}", preview.refusals);
    let preview_cp3 = preview.checkpoints.iter().find(|c| c.checkpoint_id == "cp3").expect("cp3 preview");
    assert_eq!(preview_cp3.disposition, UndoCheckpointDisposition::NoEdits);
    assert!(preview_cp3.turn_reason.is_none());

    let prepared = rig.review.prepare_undo_to_point(rig.prepare_req("op-evicted-chat", &["cp4", "cp3", "cp2"])).await.expect("prepare");
    let prep_cp3 = prepared.checkpoints.iter().find(|c| c.checkpoint_id == "cp3").expect("cp3 prepared");
    assert_eq!(prep_cp3.disposition, UndoCheckpointDisposition::NoEdits);

    rig.review.install_undo_to_point("s1", "op-evicted-chat").await.expect("install");
    rig.review.reclaim_undo_to_point("s1", "op-evicted-chat", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert_eq!(rig.read("b.txt").as_deref(), Some("b0\n"));
    assert_eq!(rig.read("c.txt").as_deref(), Some("c0\n"));

    // Part B: evicted turns that may have changed files and unknown checkpoints still refuse.
    for missing_cp in ["cp-big-old", "cp-shell", "cp-cap-err", "cp-never-existed"] {
        let preview_bad = rig.review.preview_undo_to_point(rig.preview_req(&["cp4", missing_cp])).await.expect("preview bad");
        assert!(
            preview_bad.refusals.iter().any(|r| r.checkpoint_id == missing_cp && r.reason == UndoToPointRefusalReason::RecordMissingOrEvicted),
            "expected preview refusal RecordMissingOrEvicted for {missing_cp}, got {:?}",
            preview_bad.refusals
        );
        let err = rig
            .review
            .prepare_undo_to_point(rig.prepare_req(&format!("op-bad-{missing_cp}"), &["cp4", missing_cp]))
            .await
            .expect_err("must refuse missing/evicted non-empty turn");
        match err {
            UndoToPointError::Refused { refusals } => {
                assert!(
                    refusals.iter().any(|r| r.checkpoint_id == missing_cp && r.reason == UndoToPointRefusalReason::RecordMissingOrEvicted),
                    "expected prepare refusal RecordMissingOrEvicted for {missing_cp}, got {refusals:?}"
                );
            }
            other => panic!("expected Refused(RecordMissingOrEvicted) for {missing_cp}, got {other:?}"),
        }
    }
}

/// Force restore of hand-edited pure tool-file edits: default leaves them untouched, while
/// explicit per-file or all-files force restores to turn-start, keeps rollback clean, and
/// preserves user bytes so card Reapply brings them back across multi-turn ranges.
#[tokio::test]
async fn undo_to_point_force_restores_hand_edited_tool_files_with_rollback_and_reapply() {
    let mut rig = Rig::new();
    rig.write("clean.txt", "c0\n");
    rig.write("hand1.txt", "h1-v0\n");
    rig.write("hand2.txt", "h2-v0\n");
    rig.write("src.txt", "r0\n");

    rig.begin("cp1").await;
    rig.edit("clean.txt", Some("c1\n")).await;
    rig.edit("hand1.txt", Some("h1-v1\n")).await;
    rig.edit("hand2.txt", Some("h2-v1\n")).await;
    rig.rename("src.txt", "dst.txt", "r1\n").await;
    rig.seal("cp1").await;

    rig.begin("cp2").await;
    rig.edit("clean.txt", Some("c2\n")).await;
    rig.edit("hand1.txt", Some("h1-v2\n")).await;
    rig.edit("dst.txt", Some("r2\n")).await;
    rig.seal("cp2").await;

    // User hand-edits hand1.txt and hand2.txt, and creates an unrelated src.txt blocking rename.
    rig.write("hand1.txt", "h1-user\n");
    rig.write("hand2.txt", "h2-user\n");
    rig.write("src.txt", "user-new-src\n");

    // Preview marks hand1.txt and hand2.txt as force_restorable, while dst.txt (rename conflict) is not.
    let preview = rig.review.preview_undo_to_point(rig.preview_req(&["cp2", "cp1"])).await.expect("preview");
    for path in ["hand1.txt", "hand2.txt"] {
        let entry = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == path).expect(path);
        assert_eq!(entry.state, UndoPreviewFileState::NotRevertable);
        assert_eq!(entry.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));
        assert!(entry.force_restorable, "{path} must be force_restorable: {entry:?}");
    }
    let dst_entry = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == "dst.txt").expect("dst.txt");
    assert_eq!(dst_entry.state, UndoPreviewFileState::NotRevertable);
    assert!(!dst_entry.force_restorable, "rename conflict dst.txt must NOT be force_restorable: {dst_entry:?}");

    // Part A: per-file force (`hand1.txt` + non-forceable `dst.txt` ignored) + rollback restores user bytes cleanly.
    let prep_one = rig
        .review
        .prepare_undo_to_point(rig.prepare_req_forced("op-force-one", &["cp2", "cp1"], false, &["hand1.txt", "dst.txt"]))
        .await
        .expect("prepare per-file force");
    assert!(prep_one.affected_paths.contains(&"clean.txt".to_owned()));
    assert!(prep_one.affected_paths.contains(&"hand1.txt".to_owned()));
    assert!(!prep_one.affected_paths.contains(&"hand2.txt".to_owned()));
    assert!(!prep_one.affected_paths.contains(&"dst.txt".to_owned()));
    assert!(prep_one.excluded.iter().any(|r| r.path.as_deref() == Some("hand2.txt")));
    assert!(!prep_one.excluded.iter().any(|r| r.path.as_deref() == Some("hand1.txt")));

    rig.review.install_undo_to_point("s1", "op-force-one").await.expect("install per-file force");
    assert_eq!(rig.read("clean.txt").as_deref(), Some("c0\n"));
    assert_eq!(rig.read("hand1.txt").as_deref(), Some("h1-v0\n"));
    assert_eq!(rig.read("hand2.txt").as_deref(), Some("h2-user\n"));
    assert_eq!(rig.read("src.txt").as_deref(), Some("user-new-src\n"));
    assert_eq!(rig.read("dst.txt").as_deref(), Some("r2\n"));

    let class_after = rig.review.classify_undo_to_point("s1", "op-force-one").await.expect("classify");
    assert!(
        class_after.checkpoints.iter().all(|c| c.state == UndoReviewStateClass::Desired),
        "checkpoints must classify Desired after forced install: {class_after:?}"
    );

    let rb = rig.review.rollback_undo_to_point("s1", "op-force-one").await.expect("rollback per-file force");
    assert!(rb.clean, "rollback must be clean: {rb:?}");
    let rec_rb = rig.review.reclaim_undo_to_point("s1", "op-force-one", UndoReclaimTarget::Restored).await.expect("reclaim rb");
    assert!(rec_rb.workspace_verified);
    assert_eq!(rig.read("clean.txt").as_deref(), Some("c2\n"));
    assert_eq!(rig.read("hand1.txt").as_deref(), Some("h1-user\n"));
    assert_eq!(rig.read("hand2.txt").as_deref(), Some("h2-user\n"));

    // Part B: force_all_modified restores clean.txt, hand1.txt, and hand2.txt; Reapply brings user bytes back.
    let prep_all = rig.review.prepare_undo_to_point(rig.prepare_req_forced("op-force-all", &["cp2", "cp1"], true, &[])).await.expect("prepare force all");
    assert!(prep_all.affected_paths.contains(&"hand1.txt".to_owned()));
    assert!(prep_all.affected_paths.contains(&"hand2.txt".to_owned()));
    assert!(!prep_all.affected_paths.contains(&"dst.txt".to_owned()));

    rig.review.install_undo_to_point("s1", "op-force-all").await.expect("install force all");
    let rec_commit = rig.review.reclaim_undo_to_point("s1", "op-force-all", UndoReclaimTarget::Committed).await.expect("reclaim commit");
    assert!(rec_commit.workspace_verified);
    assert_eq!(rig.read("clean.txt").as_deref(), Some("c0\n"));
    assert_eq!(rig.read("hand1.txt").as_deref(), Some("h1-v0\n"));
    assert_eq!(rig.read("hand2.txt").as_deref(), Some("h2-v0\n"));
    assert_eq!(rig.read("src.txt").as_deref(), Some("user-new-src\n"));
    assert_eq!(rig.read("dst.txt").as_deref(), Some("r2\n"));

    // Reapply cp1 then cp2 brings back hand2's user bytes (cp1 was its latest turn) and hand1's user bytes (cp2).
    let cp1_rev = rig.changes("cp1").await["revision"].as_f64().unwrap();
    rig.review.reapply_turn_changes("s1", "cp1", None, cp1_rev).await.expect("reapply cp1");
    assert_eq!(rig.read("clean.txt").as_deref(), Some("c1\n"));
    assert_eq!(rig.read("hand1.txt").as_deref(), Some("h1-v1\n"));
    assert_eq!(rig.read("hand2.txt").as_deref(), Some("h2-user\n"));

    let cp2_rev = rig.changes("cp2").await["revision"].as_f64().unwrap();
    rig.review.reapply_turn_changes("s1", "cp2", None, cp2_rev).await.expect("reapply cp2");
    assert_eq!(rig.read("clean.txt").as_deref(), Some("c2\n"));
    assert_eq!(rig.read("hand1.txt").as_deref(), Some("h1-user\n"));
    assert_eq!(rig.read("hand2.txt").as_deref(), Some("h2-user\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finding_a_force_restore_tool_file_edited_in_kept_earlier_turn_and_undone_turn() {
    let mut rig = Rig::new();
    rig.write("tracked.txt", "v0\n");

    // Kept Turn 1: edits tracked.txt (v0 -> v1) and creates fresh.txt (Absent -> f1).
    rig.begin("cp1").await;
    rig.edit("tracked.txt", Some("v1\n")).await;
    rig.edit("fresh.txt", Some("f1\n")).await;
    rig.seal("cp1").await;

    // Undone Turn 2: edits both files again (v1 -> v2, f1 -> f2).
    rig.begin("cp2").await;
    rig.edit("tracked.txt", Some("v2\n")).await;
    rig.edit("fresh.txt", Some("f2\n")).await;
    rig.seal("cp2").await;

    // User hand-edits both files after Turn 2.
    rig.write("tracked.txt", "v2-user\n");
    rig.write("fresh.txt", "f2-user\n");

    // Preview undoing ONLY cp2 (cp1 is kept!): both files' cp2 start states (v1, f1) are
    // provable from the kept cp1 record + session baseline, so both must be force_restorable.
    let preview = rig.review.preview_undo_to_point(rig.preview_req(&["cp2"])).await.expect("preview cp2");
    for path in ["tracked.txt", "fresh.txt"] {
        let entry = preview.checkpoints[0].files.iter().find(|f| f.path == path).expect(path);
        assert_eq!(entry.state, UndoPreviewFileState::NotRevertable);
        assert_eq!(entry.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));
        assert!(entry.force_restorable, "{path} must be force_restorable when kept earlier turn proves cp2 start bytes: {entry:?}");
    }

    // Force-restoring cp2 restores cp1's result (v1, f1) — NOT session baseline v0 or Absent.
    let prep = rig.review.prepare_undo_to_point(rig.prepare_req_forced("op-finding-a", &["cp2"], true, &[])).await.expect("prepare forced cp2");
    assert!(prep.affected_paths.contains(&"tracked.txt".to_owned()));
    assert!(prep.affected_paths.contains(&"fresh.txt".to_owned()));

    rig.review.install_undo_to_point("s1", "op-finding-a").await.expect("install forced cp2");
    let rec = rig.review.reclaim_undo_to_point("s1", "op-finding-a", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert!(rec.workspace_verified);
    assert_eq!(rig.read("tracked.txt").as_deref(), Some("v1\n"));
    assert_eq!(rig.read("fresh.txt").as_deref(), Some("f1\n"));

    // Reapply cp2 brings back the user's pre-undo bytes.
    let rev = rig.changes("cp2").await["revision"].as_f64().unwrap();
    rig.review.reapply_turn_changes("s1", "cp2", None, rev).await.expect("reapply cp2");
    assert_eq!(rig.read("tracked.txt").as_deref(), Some("v2-user\n"));
    assert_eq!(rig.read("fresh.txt").as_deref(), Some("f2-user\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finding_b_force_restorable_offered_on_sealed_turn_while_newer_turn_is_running() {
    let mut rig = Rig::new();
    rig.write("hand.txt", "v0\n");

    // Sealed Turn 1 edits hand.txt, then user hand-edits it.
    rig.begin("cp1").await;
    rig.edit("hand.txt", Some("v1\n")).await;
    rig.seal("cp1").await;
    rig.write("hand.txt", "v1-user\n");

    // Turn 2 is currently running (unsealed).
    rig.begin("cp2").await;

    let preview = rig.review.preview_undo_to_point(rig.preview_req(&["cp2", "cp1"])).await.expect("preview with running turn");
    assert!(
        preview.refusals.iter().any(|r| r.checkpoint_id == "cp2" && r.reason == UndoToPointRefusalReason::ReviewUnsealed),
        "expected ReviewUnsealed refusal for running cp2: {:?}",
        preview.refusals
    );
    let cp1 = preview.checkpoints.iter().find(|c| c.checkpoint_id == "cp1").expect("cp1");
    let hand = cp1.files.iter().find(|f| f.path == "hand.txt").expect("hand.txt");
    assert_eq!(hand.state, UndoPreviewFileState::NotRevertable);
    assert_eq!(hand.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));
    assert!(hand.force_restorable, "sealed cp1 hand-edited file must remain force_restorable while cp2 is running: {hand:?}");

    // Once Turn 2 stops & seals, forced prepare/install restores hand.txt cleanly.
    rig.seal("cp2").await;
    let prep = rig.review.prepare_undo_to_point(rig.prepare_req_forced("op-finding-b", &["cp2", "cp1"], false, &["hand.txt"])).await.expect("prepare forced");
    assert!(prep.affected_paths.contains(&"hand.txt".to_owned()));
    rig.review.install_undo_to_point("s1", "op-finding-b").await.expect("install forced");
    assert_eq!(rig.read("hand.txt").as_deref(), Some("v0\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finding_c_undo_to_point_restores_user_deleted_files_by_default_and_keeps_hand_edited_opt_in() {
    let mut rig = Rig::new();
    rig.write("kept_then_del.txt", "v0\n");
    rig.write("hand.txt", "h0\n");

    // Kept Turn 1 edits kept_then_del.txt (v0 -> v1).
    rig.begin("cp1").await;
    rig.edit("kept_then_del.txt", Some("v1\n")).await;
    rig.seal("cp1").await;

    // Undone Turn 2 edits kept_then_del.txt (v1 -> v2), creates created_del.txt, edits hand.txt.
    rig.begin("cp2").await;
    rig.edit("kept_then_del.txt", Some("v2\n")).await;
    rig.edit("created_del.txt", Some("cd1\n")).await;
    rig.edit("hand.txt", Some("h1\n")).await;
    rig.seal("cp2").await;

    // User deletes kept_then_del.txt and created_del.txt, and hand-edits hand.txt.
    std::fs::remove_file(rig.ws.join("kept_then_del.txt")).unwrap();
    std::fs::remove_file(rig.ws.join("created_del.txt")).unwrap();
    rig.write("hand.txt", "h1-user\n");

    // Preview: user-deleted files are Revertable by default; hand.txt stays opt-in force_restorable.
    let preview = rig.review.preview_undo_to_point(rig.preview_req(&["cp2"])).await.expect("preview cp2");
    assert!(preview.has_revertable_files, "{preview:?}");
    for path in ["kept_then_del.txt", "created_del.txt"] {
        let f = preview.checkpoints[0].files.iter().find(|f| f.path == path).expect(path);
        assert_eq!(f.state, UndoPreviewFileState::Revertable, "{path} must auto-restore: {f:?}");
        assert!(!f.force_restorable);
    }
    let hand = preview.checkpoints[0].files.iter().find(|f| f.path == "hand.txt").expect("hand.txt");
    assert_eq!(hand.state, UndoPreviewFileState::NotRevertable);
    assert_eq!(hand.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));
    assert!(hand.force_restorable);

    // Default prepare (no force flags) restores kept_then_del.txt to cp1's result (v1) and leaves hand.txt untouched.
    let prep = rig.review.prepare_undo_to_point(rig.prepare_req("op-finding-c-default", &["cp2"])).await.expect("default prepare");
    assert!(prep.affected_paths.contains(&"kept_then_del.txt".to_owned()));
    assert!(!prep.affected_paths.contains(&"hand.txt".to_owned()));
    assert!(prep.excluded.iter().any(|r| r.path.as_deref() == Some("hand.txt") && r.reason == UndoToPointRefusalReason::FileModifiedSinceTurn));

    rig.review.install_undo_to_point("s1", "op-finding-c-default").await.expect("install default");
    let rec = rig.review.reclaim_undo_to_point("s1", "op-finding-c-default", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert!(rec.workspace_verified);
    assert_eq!(rig.read("kept_then_del.txt").as_deref(), Some("v1\n"));
    assert_eq!(rig.read("created_del.txt"), None);
    assert_eq!(rig.read("hand.txt").as_deref(), Some("h1-user\n"));

    // Reapply cp2 restores user's pre-undo absence for kept_then_del.txt while hand.txt stays untouched.
    let rev = rig.changes("cp2").await["revision"].as_f64().unwrap();
    rig.review.reapply_turn_changes("s1", "cp2", None, rev).await.expect("reapply cp2");
    assert_eq!(rig.read("kept_then_del.txt"), None);
    assert_eq!(rig.read("created_del.txt"), None);
    assert_eq!(rig.read("hand.txt").as_deref(), Some("h1-user\n"));
}
