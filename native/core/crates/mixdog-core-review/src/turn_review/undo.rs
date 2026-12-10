use std::collections::HashSet;
use std::sync::Arc;

use indexmap::IndexSet;
use mixdog_core_api::turn_review::Reply;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::ReviewError;
use mixdog_core_api::turn_review::TurnUndoPathOutcome;
use mixdog_core_api::turn_review::TurnUndoResult;
use mixdog_protocol::TurnReviewErrorCode;
use serde_json::Value;

use super::apply::ReplayRoot;
use super::apply::apply_turn_change_files;
use super::apply::record_files;
use super::freeze::edit_change_file;
use super::line_diff::LineDiffBudget;
use super::nodepath;
use super::patch::change_path_key;
use super::patch::clean;
use super::patch::file_state;
use super::patch::obj_str;
use super::patch::stored_change_file;
use super::patch::turn_changes_reply;
use super::review_diff::Obj;
use super::service::Inner;
use super::service::Tracker;
use super::service::pending_key;
use super::store::Record;
use super::tracker::PatchRoot;
use super::tracker::chain_matches_path;
use super::tracker::redo_tracked_chains;
use super::tracker::undo_tracked_chains;

const UNATTRIBUTED_FILE: &str = "turn review revert cannot attribute this file to the session";

/// What an undo touched: the turn's checkpoint, the absolute paths, whether the record already
/// carries the new state, and a sealed turn's per-path outcomes.
struct Restored {
    checkpoint_id: String,
    paths: Vec<String>,
    recorded: bool,
    undo_result: Option<TurnUndoResult>,
}

/// The Undo/Reapply result of one record: its replayed tool files (`merged_keys` kept later
/// edits), then recovery's own outcomes when recovery ran.
fn turn_undo_result(
    record: &Obj,
    rec: Option<&super::recovery::TurnRecoveryRecord>,
    tool_targets: &[Obj],
    merged_keys: &HashSet<String>,
    recovery_outcomes: Option<Vec<TurnUndoPathOutcome>>,
) -> TurnUndoResult {
    let mut outcomes: Vec<TurnUndoPathOutcome> = tool_targets
        .iter()
        .map(|t| {
            let path = obj_str(t, "path");
            let old_p = obj_str(t, "oldPath");
            let was_merged = merged_keys.contains(&change_path_key(path)) || (!old_p.is_empty() && merged_keys.contains(&change_path_key(old_p)));
            TurnUndoPathOutcome {
                path: path.to_owned(),
                old_path: (!old_p.is_empty()).then(|| old_p.to_owned()),
                status: mixdog_core_api::turn_review::TurnUndoPathStatus::RestoredInPlace,
                exactness: (!was_merged).then_some(mixdog_core_api::turn_review::RecoveryExactness::ExactRaw),
                earlier_version_available: false,
                earlier_blob_id: None,
                detail: was_merged.then(|| "patch replayed while keeping later edits".to_owned()),
                excluded_reason: None,
            }
        })
        .collect();
    let has_capture_error = recovery_outcomes.is_some() && rec.is_some_and(|r| r.capture_error.is_some());
    outcomes.extend(recovery_outcomes.into_iter().flatten());
    let not_covered_scopes = rec
        .map(|r| if r.not_covered_scopes.is_empty() { super::recovery::not_covered_scopes_for_kind(&r.kind) } else { r.not_covered_scopes.clone() })
        .unwrap_or_else(|| super::recovery::not_covered_scopes_for_kind(obj_str(record, "kind")));
    TurnUndoResult { status: super::recovery::summarize_outcomes(&outcomes, has_capture_error), outcomes, not_covered_scopes }
}

fn record_file_paths(root: &str, files: &[Obj]) -> Vec<String> {
    files
        .iter()
        .flat_map(|entry| [obj_str(entry, "path"), obj_str(entry, "oldPath")])
        .filter(|p| !p.is_empty())
        .map(|p| nodepath::resolve_host(&[root, p]))
        .collect()
}

fn assert_checkpoint_matches(expected: &str, actual: &str) -> Result<(), ReviewError> {
    let expected = clean(expected);
    if expected.is_empty() {
        return Ok(());
    }
    let actual = clean(actual);
    if actual.is_empty() {
        return Err(ReviewError::coded(TurnReviewErrorCode::RecordMissing, "turn review checkpoint is unavailable"));
    }
    if actual != expected {
        return Err(ReviewError::coded(TurnReviewErrorCode::StaleRevision, "turn review checkpoint changed; refresh the review"));
    }
    Ok(())
}

fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

fn mark_unknown(files: &[Value], keys: &IndexSet<String>) -> Vec<Obj> {
    files
        .iter()
        .filter_map(Value::as_object)
        .map(|entry| if keys.contains(&change_path_key(obj_str(entry, "path"))) { super::patch::unknown_state_change_file(entry) } else { entry.clone() })
        .collect()
}

/// The running turn's edits an undo of `file` (or of every file) restores, each with its chain key.
fn tracked_targets(tracker: &Tracker, root: &PatchRoot, file: Option<&str>) -> Result<Vec<(String, super::tracker::Edit)>, ReviewError> {
    let (mut targets, matching) = {
        let state = tracker.lock();
        if !state.valid {
            return Err(ReviewError::coded(TurnReviewErrorCode::RecordMissing, "turn review tracked file snapshot is unavailable"));
        }
        let targets: Vec<(String, super::tracker::Edit)> = state
            .chains
            .iter()
            .filter_map(|(key, chain)| super::tracker::chain_edit(chain, &root.root).map(|edit| (key.clone(), edit)))
            // Beside a Git root, an edit outside it is view-only, never undone.
            .filter(|(_, edit)| !root.git || edit.inside)
            .collect();
        let matching =
            file.map(|file| targets.iter().position(|(key, _)| state.chains.get(key).is_some_and(|chain| chain_matches_path(chain, &root.root, file))));
        (targets, matching)
    };
    if let Some(matching) = matching {
        let Some(index) = matching else {
            return Err(ReviewError::coded_path(TurnReviewErrorCode::NotInTurn, file.unwrap_or(""), UNATTRIBUTED_FILE));
        };
        targets = vec![targets.swap_remove(index)];
    }
    for (_, edit) in &targets {
        if let Some(ReviewContent::Omitted { size, reason }) = edit.omitted_marker() {
            let detail = super::content::omitted_reason_text(reason.as_deref());
            let message = if super::content::omitted_is_binary_or_large(reason.as_deref()) {
                format!("turn review revert is unavailable for {}: {detail} ({size} bytes)", edit.start.display_path)
            } else {
                format!("turn review revert is unavailable for {}: {detail}", edit.start.display_path)
            };
            return Err(ReviewError::coded_path(TurnReviewErrorCode::NotRevertable, &edit.start.display_path, message));
        }
    }
    Ok(targets)
}

fn non_revertable_code(blocked: &Obj) -> TurnReviewErrorCode {
    match super::patch::change_reason_code(blocked) {
        Some(super::patch::ChangeReasonCode::StateUnknown) => TurnReviewErrorCode::StateUnknown,
        Some(super::patch::ChangeReasonCode::PatchUnavailable | super::patch::ChangeReasonCode::ContentOmitted) => TurnReviewErrorCode::PatchUnavailable,
        _ if blocked.get("patchOmitted") == Some(&Value::Bool(true)) => TurnReviewErrorCode::PatchUnavailable,
        _ => TurnReviewErrorCode::NotRevertable,
    }
}

impl Inner {
    /// A Lead turn of this session is running or still sealing. Only a tracker `begin_turn` opened
    /// counts: an orphan tool tracker is no turn.
    fn session_turn_busy(&self, owner: &str) -> bool {
        let reg = self.reg();
        if let Some(tracker) = reg.trackers.get(owner)
            && tracker.meta.owner_generation > 0
            && (!tracker.sealed() || tracker.freezing().is_some())
        {
            return true;
        }
        let prefix = format!("{owner}\0");
        reg.pending_freezes.keys().any(|key| key.starts_with(&prefix))
    }

    /// Persist `state` for the record files under `keys`, bumping the revision when anything
    /// changed: the one state write of composer and historical Undo.
    pub(super) async fn write_turn_change_state(
        &self,
        owner: &str,
        checkpoint_id: &str,
        keys: &IndexSet<String>,
        state: &'static str,
    ) -> std::io::Result<Option<Record>> {
        let keys = keys.clone();
        self.store
            .update_turn_change_record(owner, checkpoint_id, move |current| {
                let mut changed = false;
                let files: Vec<Obj> = current
                    .get("files")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_object).cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|mut entry| {
                        if !keys.contains(&change_path_key(obj_str(&entry, "path"))) || file_state(&entry) == state {
                            return entry;
                        }
                        changed = true;
                        entry.insert("state".into(), Value::String(state.into()));
                        entry
                    })
                    .collect();
                changed.then_some(files)
            })
            .await
    }

    pub(super) async fn write_turn_change_state_exact(
        &self,
        owner: &str,
        checkpoint_id: &str,
        exact_keys: &IndexSet<String>,
        state: &'static str,
    ) -> std::io::Result<Option<Record>> {
        let exact_keys = exact_keys.clone();
        self.store
            .update_turn_change_record(owner, checkpoint_id, move |current| {
                let mut changed = false;
                let files: Vec<Obj> = current
                    .get("files")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_object).cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|mut entry| {
                        if !exact_keys.contains(&super::patch::exact_path_key(obj_str(&entry, "path"))) || file_state(&entry) == state {
                            return entry;
                        }
                        changed = true;
                        entry.insert("state".into(), Value::String(state.into()));
                        entry
                    })
                    .collect();
                changed.then_some(files)
            })
            .await
    }

    /// A state write failed after the worktree changed and could not be undone: mark those files
    /// unknown in the record, or, when the store refuses that write too, for the rest of this
    /// runtime, so no reply reads them as cleanly applied or reverted.
    async fn mark_turn_change_state_unknown(&self, owner: &str, checkpoint_id: &str, keys: &IndexSet<String>) {
        let marking = keys.clone();
        let marked = self
            .store
            .update_turn_change_record(owner, checkpoint_id, move |current| {
                let files = current.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
                Some(mark_unknown(&files, &marking))
            })
            .await;
        if marked.is_ok() {
            return;
        }
        // The store refused the write: fall back to the in-memory marker.
        let key = pending_key(owner, checkpoint_id);
        let mut reg = self.reg();
        let entry = reg.unknown_states.entry(key).or_default();
        for k in keys {
            entry.insert(k.clone());
        }
    }

    /// Bring the latest-turn review (composer bar, session Diff) in line with an Undo/Reapply that
    /// just landed. Best-effort: the mutation itself already landed.
    pub(super) async fn refresh_latest_turn_review(&self, owner: &str, record: &Record, targets: &[Obj], reverse: bool) {
        let root = obj_str(record, "root").to_owned();
        self.worktrees.note_change(Some(&record_file_paths(&root, targets)));
        let Some(tracker) = self.tracker_of(owner) else { return };
        {
            let mut state = tracker.lock();
            if state.valid && clean(&tracker.meta.checkpoint_id) == clean(obj_str(record, "checkpointId")) {
                let resolved = nodepath::resolve_host(&[&root]);
                if reverse {
                    let keys: Vec<String> = state
                        .chains
                        .iter()
                        .filter(|(_, chain)| {
                            targets.iter().any(|file| {
                                [obj_str(file, "path"), obj_str(file, "oldPath")].iter().any(|p| !p.is_empty() && chain_matches_path(chain, &resolved, p))
                            })
                        })
                        .map(|(key, _)| key.clone())
                        .collect();
                    undo_tracked_chains(&mut state, &keys);
                } else {
                    let files: Vec<(String, Option<String>)> =
                        targets.iter().map(|f| (obj_str(f, "path").to_owned(), Some(obj_str(f, "oldPath").to_owned()).filter(|p| !p.is_empty()))).collect();
                    redo_tracked_chains(&mut state, &resolved, &files);
                }
            }
        }
        let Some(snapshot) = tracker.snapshot() else { return };
        // Best-effort refresh: persist the last captured state.
        snapshot.refresh(true).await;
        if tracker.sealed() {
            self.persist_turn_snapshot_record(owner, &tracker).await;
        }
    }

    /// Reverse-apply (`reverse`) or forward-apply the record files `targets` against the current
    /// disk, all-or-nothing. Then their state is recorded. Resolves to `(updated_record, merged_keys)`
    /// where `merged_keys` are path keys whose live content differed from the recorded fingerprint
    /// so `git apply` merged hunks while keeping later edits.
    async fn mutate_record_files(
        &self,
        owner: &str,
        record: &Record,
        targets: &[Obj],
        reverse: bool,
    ) -> Result<(Option<Record>, HashSet<String>), ReviewError> {
        let verb = if reverse { "undone" } else { "reapplied" };
        let checkpoint_id = clean(obj_str(record, "checkpointId")).to_owned();
        if let Some(blocked) = targets.iter().find(|entry| entry.get("revertable") != Some(&Value::Bool(true))) {
            let path = obj_str(blocked, "path");
            let reason = match blocked.get("reason") {
                Some(r) if super::patch::is_truthy(r) => r.as_str().unwrap_or("").to_owned(),
                _ => "no replayable patch was recorded".to_owned(),
            };
            return Err(ReviewError::coded_path(non_revertable_code(blocked), path, format!("{path} cannot be {verb}: {reason}")));
        }
        let _path_guards = self.acquire_abs_path_locks(&record_file_paths(obj_str(record, "root"), targets)).await;
        let scope = ReplayRoot { root: obj_str(record, "root"), kind: obj_str(record, "kind"), counts: obj_str(record, "counts") };
        let (_, changed) = apply_turn_change_files(self.disk.as_ref(), self.git.as_ref(), &scope, targets, reverse).await?;
        let merged_keys: HashSet<String> = changed.iter().map(|p| change_path_key(p)).collect();
        // State lands only after git applied every target; a state that cannot land takes the
        // worktree change back with it.
        let keys: IndexSet<String> = targets.iter().map(|entry| change_path_key(obj_str(entry, "path"))).collect();
        let updated = match self.write_turn_change_state(owner, &checkpoint_id, &keys, if reverse { "reverted" } else { "applied" }).await {
            Ok(updated) => updated,
            Err(error) => {
                if let Err(rollback) = apply_turn_change_files(self.disk.as_ref(), self.git.as_ref(), &scope, targets, !reverse).await {
                    self.mark_turn_change_state_unknown(owner, &checkpoint_id, &keys).await;
                    self.refresh_latest_turn_review(owner, record, targets, reverse).await;
                    return Err(ReviewError::coded(
                        TurnReviewErrorCode::StateUnknown,
                        format!(
                            "turn changes were {verb} but could not be recorded ({error}), and restoring the worktree failed ({}); Undo/Reapply of those files is disabled",
                            rollback.message
                        ),
                    ));
                }
                return Err(ReviewError::coded(TurnReviewErrorCode::StateWriteFailed, error.to_string()));
            }
        };
        self.refresh_latest_turn_review(owner, record, targets, reverse).await;
        Ok((updated, merged_keys))
    }

    /// Undo a sealed turn's applied record files and snapshot-diff recovery paths (all, or the one named).
    async fn revert_recorded_turn(self: &Arc<Self>, owner: &str, record: Record, file: Option<&str>) -> Result<Restored, ReviewError> {
        let checkpoint_id = clean(obj_str(&record, "checkpointId")).to_owned();
        let rec = super::recovery::record_turn_recovery(&record);
        let pure_files: Vec<Obj> = record_files(&record).into_iter().filter(|e| e.get("handledByRecovery") != Some(&Value::Bool(true))).collect();
        let (targets, run_recovery): (Vec<Obj>, bool) = if let Some(file) = file {
            let in_recovery = rec.as_ref().is_some_and(|r| r.paths.iter().any(|p| change_path_key(&p.rel_path) == change_path_key(file)));
            if in_recovery {
                (Vec::new(), true)
            } else {
                let matched = pure_files
                    .iter()
                    .find(|e| {
                        let k = change_path_key(file);
                        change_path_key(obj_str(e, "path")) == k || (!obj_str(e, "oldPath").is_empty() && change_path_key(obj_str(e, "oldPath")) == k)
                    })
                    .ok_or_else(|| ReviewError::coded_path(TurnReviewErrorCode::NotInTurn, file, UNATTRIBUTED_FILE))?;
                if file_state(matched) != "applied" {
                    let path = obj_str(matched, "path");
                    return Err(ReviewError::coded_path(TurnReviewErrorCode::AlreadyInState, path, format!("{path} is already undone")));
                }
                (vec![matched.clone()], false)
            }
        } else {
            let tool_targets: Vec<Obj> = pure_files.into_iter().filter(|entry| file_state(entry) == "applied").collect();
            let has_rec = rec.as_ref().is_some_and(|r| !r.paths.is_empty() || r.capture_error.is_some());
            (tool_targets, has_rec)
        };
        let mut paths = Vec::new();
        let mut latest_rec = record.clone();
        let mut merged_keys = HashSet::new();
        if !targets.is_empty() {
            let (updated, merged) = self.mutate_record_files(owner, &record, &targets, true).await?;
            if let Some(updated) = updated {
                latest_rec = updated;
            }
            merged_keys = merged;
            paths.extend(record_file_paths(obj_str(&record, "root"), &targets));
        }
        let mut recovery_outcomes = None;
        if run_recovery {
            let (rec_res, _) = self.execute_recovery_mutation(owner, &checkpoint_id, &latest_rec, file, true).await?;
            let root = obj_str(&record, "root");
            for out in &rec_res.outcomes {
                if out.status == mixdog_core_api::turn_review::TurnUndoPathStatus::RestoredInPlace {
                    paths.push(nodepath::resolve_host(&[root, &out.path]));
                }
            }
            recovery_outcomes = Some(rec_res.outcomes);
        }
        let undo_result = turn_undo_result(&record, rec.as_ref(), &targets, &merged_keys, recovery_outcomes);
        Ok(Restored { checkpoint_id, paths, recorded: true, undo_result: Some(undo_result) })
    }

    /// Undo a running turn's own segments (every file, or the one matching `file`), newest first.
    async fn revert_tracked_turn(&self, tracker: &Arc<Tracker>, worktree: &str, file: Option<&str>) -> Result<Vec<String>, ReviewError> {
        let fallback = nodepath::resolve_host(&[if clean(worktree).is_empty() { "." } else { clean(worktree) }]);
        let root = tracker.patch_root(&fallback);
        let targets = tracked_targets(tracker, &root, file)?;
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let edits: Vec<super::tracker::Edit> = targets.iter().map(|(_, edit)| edit.clone()).collect();
        let object_format = self.edits_object_format(&edits, &root).await;
        let mut budget = LineDiffBudget::default();
        let files: Vec<Obj> =
            edits.iter().map(|edit| stored_change_file(edit_change_file(&self.differ, edit, &root.root, object_format, &mut budget))).collect();
        if let Some(blocked) = files.iter().find(|entry| entry.get("revertable") != Some(&Value::Bool(true))) {
            let path = obj_str(blocked, "path");
            let reason = match blocked.get("reason") {
                Some(r) if super::patch::is_truthy(r) => mixdog_js::value_to_string(r),
                _ => "undefined".to_owned(),
            };
            return Err(ReviewError::coded_path(non_revertable_code(blocked), path, format!("turn review revert is unavailable for {path}: {reason}")));
        }
        let paths = record_file_paths(&root.root, &files);
        let _path_guards = self.acquire_abs_path_locks(&paths).await;
        let scope = ReplayRoot { root: &root.root, kind: if root.git { "git" } else { "tracked" }, counts: "own" };
        apply_turn_change_files(self.disk.as_ref(), self.git.as_ref(), &scope, &files, true).await?;
        {
            let mut state = tracker.lock();
            let keys: Vec<String> = targets.iter().map(|(key, _)| key.clone()).collect();
            undo_tracked_chains(&mut state, &keys);
        }
        self.worktrees.note_change(Some(&paths));
        if let Some(snapshot) = tracker.snapshot() {
            // Best-effort refresh: the next review read captures afresh.
            snapshot.refresh(true).await;
        }
        Ok(paths)
    }

    /// Reverse-apply the latest turn's own changes: every file its own tools wrote or the own file
    /// the user picked. A sealed turn undoes its change record (state included); a running one its
    /// tracker's own segments.
    async fn revert_latest_turn_unlocked(self: &Arc<Self>, worktree: &str, owner: &str, file: Option<&str>, expected: &str) -> Result<Restored, ReviewError> {
        self.reconcile_startup_recovery().await;
        let tracker = self.tracker_of(owner);
        if let Some(t) = &tracker {
            assert_checkpoint_matches(expected, &t.meta.checkpoint_id)?;
        }
        if tracker.as_ref().is_none_or(|t| t.sealed()) {
            let own = tracker.as_ref().map(|t| clean(&t.meta.checkpoint_id).to_owned()).filter(|c| !c.is_empty());
            let checkpoint_id = match own {
                Some(id) => id,
                None => self.latest_recorded_checkpoint(owner).await,
            };
            if tracker.is_none() {
                assert_checkpoint_matches(expected, &checkpoint_id)?;
            }
            let record = if checkpoint_id.is_empty() { None } else { self.store.load_turn_change_record(owner, &checkpoint_id).await };
            if let Some(record) = record {
                let record = self.with_unknown_change_states(owner, Some(record)).expect("record");
                return self.revert_recorded_turn(owner, record, file).await;
            }
            if tracker.is_none() {
                return Err(ReviewError::coded(TurnReviewErrorCode::RecordMissing, "turn worktree snapshot is unavailable"));
            }
        }
        let tracker = tracker.expect("tracker");
        let paths = self.revert_tracked_turn(&tracker, worktree, file).await?;
        Ok(Restored { checkpoint_id: clean(&tracker.meta.checkpoint_id).to_owned(), paths, recorded: false, undo_result: None })
    }

    /// Record a running turn's composer Undo in the record an earlier seal of the same turn left (a
    /// completion wake reopened it): a record file whose every side (a rename's old path too) was
    /// undone is `reverted`; every other file keeps its state.
    async fn record_composer_revert(&self, owner: &str, restored: &Restored) -> Result<(), ReviewError> {
        if owner.is_empty() || restored.checkpoint_id.is_empty() {
            return Ok(());
        }
        let Some(record) = self.store.load_turn_change_record(owner, &restored.checkpoint_id).await else { return Ok(()) };
        let root = obj_str(&record, "root").to_owned();
        let done: IndexSet<String> = restored.paths.iter().map(|p| change_path_key(&nodepath::relative_host(&root, p))).collect();
        let keys: IndexSet<String> = record_files(&record)
            .iter()
            .filter(|entry| {
                [obj_str(entry, "path"), obj_str(entry, "oldPath")].iter().filter(|s| !s.is_empty()).all(|side| done.contains(&change_path_key(side)))
            })
            .map(|entry| change_path_key(obj_str(entry, "path")))
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.write_turn_change_state(owner, &restored.checkpoint_id, &keys, "reverted").await {
            self.mark_turn_change_state_unknown(owner, &restored.checkpoint_id, &keys).await;
            return Err(ReviewError::coded(
                TurnReviewErrorCode::StateUnknown,
                format!("the turn's files were restored, but its change record could not be updated ({error}); Undo/Reapply of those files is disabled"),
            ));
        }
        Ok(())
    }

    /// Composer Undo of the latest turn, on the per-session change lock shared with historical
    /// Undo/Reapply, recorded in the turn's change record so the historical view offers Reapply
    /// rather than a second Undo.
    pub(super) async fn revert_latest_turn(self: &Arc<Self>, worktree: &str, session_id: &str, file: Option<&str>, expected: &str) -> Result<Obj, ReviewError> {
        let owner = clean(session_id).to_owned();
        let inner = self.clone();
        let (worktree_owned, file_owned, expected_owned) = (worktree.to_owned(), file.map(str::to_owned), expected.to_owned());
        let owner_for_task = owner.clone();
        self.serialize_mutation(&owner, async move {
            // A seal still freezing would record the pre-restore state after this.
            let freezing = inner.tracker_of(&owner_for_task).and_then(|t| t.freezing());
            if let Some(freezing) = freezing {
                super::service::wait_done(freezing.done).await;
            }
            let restored = inner.revert_latest_turn_unlocked(&worktree_owned, &owner_for_task, file_owned.as_deref(), &expected_owned).await?;
            if !restored.recorded {
                inner.record_composer_revert(&owner_for_task, &restored).await?;
            }
            let mut diff = inner.turn_review_diff(&owner_for_task, false).await;
            if let Some(result) = &restored.undo_result
                && let Ok(val) = serde_json::to_value(result)
            {
                diff.insert("undoResult".into(), val);
            }
            Ok(diff)
        })
        .await
    }

    /// Undo (`reverse`) or Reapply one file or the whole turn: tool-only files via replay patches,
    /// shell/external and mixed paths via per-path guarded state-comparison recovery.
    pub(super) async fn mutate_turn_changes(
        self: &Arc<Self>,
        session_id: &str,
        checkpoint_id: &str,
        file: Option<&str>,
        revision: f64,
        reverse: bool,
    ) -> Result<Reply, ReviewError> {
        let owner = clean(session_id).to_owned();
        if owner.is_empty() {
            return Err(ReviewError::coded(TurnReviewErrorCode::InvalidRequest, "turn changes are unavailable without a session"));
        }
        let checkpoint_id = self.required_checkpoint_id(checkpoint_id)?;
        if !is_safe_integer(revision) {
            return Err(ReviewError::type_error_coded(TurnReviewErrorCode::InvalidRequest, "revision must be an integer"));
        }
        // As named: a trimmed name is another file, and an all-space one would select the whole turn.
        let file = file.map(str::to_owned);
        let inner = self.clone();
        let owner2 = owner.clone();
        self.serialize_mutation(&owner, async move {
            inner.reconcile_startup_recovery().await;
            if inner.session_turn_busy(&owner2) {
                return Err(ReviewError::coded(TurnReviewErrorCode::TurnRunning, "turn changes cannot change while this session is running a turn"));
            }
            let loaded = inner.store.load_turn_change_record(&owner2, &checkpoint_id).await;
            let Some(record) = inner.with_unknown_change_states(&owner2, loaded) else {
                return Err(ReviewError::coded(TurnReviewErrorCode::RecordMissing, "turn changes are unavailable: no record for this turn"));
            };
            let current = super::patch::obj_f64(&record, "revision");
            if current != revision && !(current.is_nan() && revision.is_nan()) {
                return Err(ReviewError::coded(TurnReviewErrorCode::StaleRevision, "turn changes changed; refresh"));
            }
            let file_arg = file.as_deref().filter(|f| !f.is_empty());
            let rec = super::recovery::record_turn_recovery(&record);
            let pure_tool_files: Vec<Obj> = record_files(&record).into_iter().filter(|e| e.get("handledByRecovery") != Some(&Value::Bool(true))).collect();
            let verb = if reverse { "undone" } else { "reapplied" };
            let from = if reverse { "applied" } else { "reverted" };

            let (tool_targets, run_recovery): (Vec<Obj>, bool) = match file_arg {
                Some(f) => {
                    let in_recovery = rec.as_ref().is_some_and(|r| r.paths.iter().any(|p| change_path_key(&p.rel_path) == change_path_key(f)));
                    if in_recovery {
                        (Vec::new(), true)
                    } else {
                        let k = change_path_key(f);
                        let matched = pure_tool_files
                            .iter()
                            .find(|e| {
                                change_path_key(obj_str(e, "path")) == k || (!obj_str(e, "oldPath").is_empty() && change_path_key(obj_str(e, "oldPath")) == k)
                            })
                            .ok_or_else(|| ReviewError::coded_path(TurnReviewErrorCode::NotInTurn, f, format!("{f} is not part of this turn's changes")))?;
                        if file_state(matched) != from {
                            let path = obj_str(matched, "path");
                            return Err(ReviewError::coded_path(TurnReviewErrorCode::AlreadyInState, path, format!("{path} is already {verb}")));
                        }
                        (vec![matched.clone()], false)
                    }
                }
                None => {
                    let t: Vec<Obj> = pure_tool_files.into_iter().filter(|e| file_state(e) == from).collect();
                    let has_rec = rec.as_ref().is_some_and(|r| !r.paths.is_empty() || r.capture_error.is_some());
                    if t.is_empty() && !has_rec {
                        return Err(ReviewError::coded(TurnReviewErrorCode::AlreadyInState, format!("this turn has no changes to be {verb}")));
                    }
                    (t, has_rec)
                }
            };

            let mut updated: Option<Record> = Some(record.clone());
            let mut merged_keys = HashSet::new();
            if !tool_targets.is_empty() {
                let (next_rec, merged) = inner.mutate_record_files(&owner2, &record, &tool_targets, reverse).await?;
                updated = next_rec;
                merged_keys = merged;
            }

            let mut recovery_outcomes = None;
            if run_recovery {
                let base_rec = updated.as_ref().unwrap_or(&record);
                let (rec_res, after_rec) = inner.execute_recovery_mutation(&owner2, &checkpoint_id, base_rec, file_arg, reverse).await?;
                recovery_outcomes = Some(rec_res.outcomes);
                if after_rec.is_some() {
                    updated = after_rec;
                }
            }

            let undo_result = turn_undo_result(&record, rec.as_ref(), &tool_targets, &merged_keys, recovery_outcomes);
            let updated = inner.with_unknown_change_states(&owner2, updated);
            let status = if updated.is_some() { "ready" } else { "missing" };
            let mut reply = turn_changes_reply(status, &checkpoint_id, updated.as_ref(), false, None)?;
            if let Ok(val) = serde_json::to_value(&undo_result) {
                reply.insert("undoResult".into(), val);
            }
            // The viewer caches this reply as it caches a read: the same `ignored` flags.
            Ok(if updated.is_some() { inner.with_ignored_change_files(&owner2, reply).await } else { reply })
        })
        .await
    }

    /// Permanently delete this session's retained change history: every turn's change record, its
    /// stored Git baselines, and the live and latest-turn trackers that would resurface them.
    /// Refused while a turn runs or seals; on the per-session lock, behind any Undo/Reapply.
    pub(super) async fn clear_session_change_history(self: &Arc<Self>, session_id: &str) -> Result<Reply, ReviewError> {
        let owner = clean(session_id).to_owned();
        if owner.is_empty() {
            return Err(ReviewError::coded(TurnReviewErrorCode::InvalidRequest, "change history is unavailable without a session"));
        }
        let inner = self.clone();
        let owner2 = owner.clone();
        self.serialize_mutation(&owner, async move {
            inner.reconcile_startup_recovery().await;
            if inner.session_turn_busy(&owner2) {
                return Err(ReviewError::coded(TurnReviewErrorCode::TurnRunning, "change history cannot be deleted while this session is running a turn"));
            }
            // Invalidate every producer of the old history BEFORE the awaited deletion, so nothing
            // begun before the delete can write it back.
            inner.discard_session_change_state(&owner2);
            // The session's first-seen baselines go too: later edits start fresh ones.
            let (turns, ()) = tokio::join!(inner.store.clear_session_change_history(&owner2), inner.baselines.clear(&owner2));
            let turns = turns.map_err(|e| ReviewError::new(e.to_string()))?;
            inner.gc_unreferenced_recovery_blobs().await;
            let mut reply = Reply::new();
            reply.insert("turns".into(), Value::from(turns));
            Ok(reply)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Defect 11: `non_revertable_code` decides from stored `reasonCode` rather than comparing
    /// English prose, while older records without `reasonCode` remain readable.
    #[test]
    fn non_revertable_code_uses_stored_reason_code_and_reads_legacy_records() {
        let coded_unknown = json!({
            "revertable": false,
            "reasonCode": "state_unknown",
            "reason": "localized or custom wording",
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(non_revertable_code(&coded_unknown), TurnReviewErrorCode::StateUnknown);

        let coded_unavail = json!({
            "revertable": false,
            "reasonCode": "patch_unavailable",
            "reason": "different wording",
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(non_revertable_code(&coded_unavail), TurnReviewErrorCode::PatchUnavailable);

        let legacy_unknown = json!({
            "revertable": false,
            "reason": crate::turn_review::patch::CHANGE_STATE_UNKNOWN_REASON,
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(non_revertable_code(&legacy_unknown), TurnReviewErrorCode::StateUnknown);

        let legacy_unavail = json!({
            "revertable": false,
            "reason": "no replayable patch was recorded",
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(non_revertable_code(&legacy_unavail), TurnReviewErrorCode::PatchUnavailable);
    }
}
