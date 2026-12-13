//! Undo/reapply planning: each selected path's operation decided against its live state, with every
//! reapply blob stored durably before the intent journal, and the journal rows that plan publishes
//! before the first filesystem effect.

use std::collections::HashMap;
use std::sync::Arc;

use mixdog_core_api::turn_review::RecoveryExactness;
use mixdog_core_api::turn_review::RecoveryExcludedReason;
use mixdog_core_api::turn_review::RecoveryPathState;
use mixdog_core_api::turn_review::TurnUndoPathOutcome;
use mixdog_core_api::turn_review::TurnUndoPathStatus;
use mixdog_core_api::turn_review::UndoRootIdentity;

use super::super::recovery_fs;
use super::super::recovery_fs::LiveInspect;
use super::super::service::Inner;
use super::RecoveryBlobPin;
use super::RecoveryBlobRef;
use super::RecoveryIntentPath;
use super::RecoveryPathEntry;
use super::TurnBudgetTracker;
use super::TurnRecoveryRecord;
use super::recovery_blob_path;

pub(super) enum PlannedOp {
    Skip(TurnUndoPathOutcome),
    AlreadyDesired {
        entry: RecoveryPathEntry,
        reapply_absent: bool,
    },
    CreateAbsent {
        entry: RecoveryPathEntry,
        bytes: Vec<u8>,
        mode: u32,
        exactness: Option<RecoveryExactness>,
        expected_after: RecoveryBlobRef,
        reapply_absent: bool,
    },
    ReplacePresent {
        entry: RecoveryPathEntry,
        expected_before: RecoveryBlobRef,
        new_bytes: Vec<u8>,
        new_mode: u32,
        exactness: Option<RecoveryExactness>,
        expected_after: RecoveryBlobRef,
        reapply_blob: Option<RecoveryBlobRef>,
    },
    RemovePresent {
        entry: RecoveryPathEntry,
        expected_before: RecoveryBlobRef,
        exactness: Option<RecoveryExactness>,
        reapply_blob: Option<RecoveryBlobRef>,
    },
}

/// The intent journal rows for `planned`'s filesystem effects, and the private stage and
/// displacement sibling names pre-allocated for each, keyed by path.
pub(super) fn intent_paths_for(planned: &[PlannedOp]) -> (Vec<RecoveryIntentPath>, HashMap<String, (Option<String>, Option<String>)>) {
    let mut intent_paths: Vec<RecoveryIntentPath> = Vec::new();
    let mut stage_names: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    for op in planned {
        match op {
            PlannedOp::Skip(_) | PlannedOp::AlreadyDesired { .. } => {}
            PlannedOp::CreateAbsent { entry, expected_after, reapply_absent, .. } => {
                let leaf = entry.rel_path.rsplit('/').next().unwrap_or(&entry.rel_path);
                let sname = recovery_fs::unique_stage_name(leaf);
                stage_names.insert(entry.rel_path.clone(), (Some(sname.clone()), None));
                intent_paths.push(RecoveryIntentPath {
                    rel_path: entry.rel_path.clone(),
                    expected_before: None,
                    expected_after: Some(expected_after.clone()),
                    reapply_blob: None,
                    reapply_absent: *reapply_absent,
                    stage_name: Some(sname),
                    disp_name: None,
                    stage_file_id: None,
                    completed: false,
                    outcome: None,
                });
            }
            PlannedOp::ReplacePresent { entry, expected_before, expected_after, reapply_blob, .. } => {
                let leaf = entry.rel_path.rsplit('/').next().unwrap_or(&entry.rel_path);
                let sname = recovery_fs::unique_stage_name(leaf);
                let dname = recovery_fs::unique_stage_name("disp");
                stage_names.insert(entry.rel_path.clone(), (Some(sname.clone()), Some(dname.clone())));
                intent_paths.push(RecoveryIntentPath {
                    rel_path: entry.rel_path.clone(),
                    expected_before: Some(expected_before.clone()),
                    expected_after: Some(expected_after.clone()),
                    reapply_blob: reapply_blob.clone(),
                    reapply_absent: false,
                    stage_name: Some(sname),
                    disp_name: Some(dname),
                    stage_file_id: None,
                    completed: false,
                    outcome: None,
                });
            }
            PlannedOp::RemovePresent { entry, expected_before, reapply_blob, .. } => {
                let dname = recovery_fs::unique_stage_name("rm");
                stage_names.insert(entry.rel_path.clone(), (None, Some(dname.clone())));
                intent_paths.push(RecoveryIntentPath {
                    rel_path: entry.rel_path.clone(),
                    expected_before: Some(expected_before.clone()),
                    expected_after: None,
                    reapply_blob: reapply_blob.clone(),
                    reapply_absent: false,
                    stage_name: None,
                    disp_name: Some(dname),
                    stage_file_id: None,
                    completed: false,
                    outcome: None,
                });
            }
        }
    }
    (intent_paths, stage_names)
}

impl Inner {
    /// Plans each of `selected`'s operations against its live state, durably storing the bytes an
    /// undo replaces or removes as reapply blobs; returns the plan with the pins of those blobs,
    /// which the caller holds until the mutation ends.
    pub(super) async fn plan_recovery_ops(
        self: &Arc<Self>,
        rec: &TurnRecoveryRecord,
        root_id: &UndoRootIdentity,
        selected: Vec<RecoveryPathEntry>,
        target_from: &str,
        reverse: bool,
    ) -> (Vec<PlannedOp>, Vec<RecoveryBlobPin>) {
        let (max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes) = self.recovery_budgets();
        let mut reapply_budget = TurnBudgetTracker::new(max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes);

        let mut planned: Vec<PlannedOp> = Vec::with_capacity(selected.len());
        let mut pins: Vec<RecoveryBlobPin> = Vec::new();
        let unverified: Vec<String> = selected.iter().filter(|p| !p.no_start_case_alias).map(|p| p.rel_path.clone()).collect();
        let start_aliases = self.start_case_alias_refusals(&rec.root, &rec.baseline_tree, &unverified).await;

        for entry in selected {
            if entry.state != target_from {
                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                    path: entry.rel_path.clone(),
                    old_path: None,
                    status: TurnUndoPathStatus::AlreadyInTargetState,
                    exactness: entry.exactness,
                    earlier_version_available: entry.has_earlier_version(),
                    earlier_blob_id: entry.start_blob_id(),
                    detail: None,
                    excluded_reason: None,
                }));
                continue;
            }
            if let Some((reason, detail)) = entry.excluded_reason_and_detail() {
                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                    path: entry.rel_path.clone(),
                    old_path: None,
                    status: TurnUndoPathStatus::NotCaptured,
                    exactness: None,
                    earlier_version_available: entry.has_earlier_version(),
                    earlier_blob_id: entry.start_blob_id(),
                    detail: Some(detail),
                    excluded_reason: Some(reason),
                }));
                continue;
            }

            let rid = root_id.clone();
            let rp = entry.rel_path.clone();
            let live = match self.run_recovery_read(move || recovery_fs::inspect_live_path(&rid, &rp, max_file_bytes)).await {
                Ok(l) => l,
                Err(e) => {
                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                        path: entry.rel_path.clone(),
                        old_path: None,
                        status: TurnUndoPathStatus::LeftUntouchedConflict,
                        exactness: entry.exactness,
                        earlier_version_available: entry.has_earlier_version(),
                        earlier_blob_id: entry.start_blob_id(),
                        detail: Some(e),
                        excluded_reason: None,
                    }));
                    continue;
                }
            };

            if reverse {
                // UNDO: live must match `entry.end`, target is `entry.start`.
                match (&entry.start, &entry.end) {
                    (RecoveryPathState::Present { .. }, RecoveryPathState::Absent) => {
                        // Deleted during turn -> restore only if absent!
                        let (start_bytes, start_mode, exactness) = match self.read_recovery_entry_start_bytes(&rec.root, &entry).await {
                            Ok(v) => v,
                            Err((reason, detail)) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::NotCaptured,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some(detail),
                                    excluded_reason: reason,
                                }));
                                continue;
                            }
                        };
                        match live {
                            LiveInspect::Absent => {
                                let after_ref =
                                    RecoveryBlobRef { sha256: recovery_fs::sha256_hex(&start_bytes), size: start_bytes.len() as u64, mode: start_mode };
                                planned.push(PlannedOp::CreateAbsent {
                                    entry,
                                    bytes: start_bytes,
                                    mode: start_mode,
                                    exactness: Some(exactness),
                                    expected_after: after_ref,
                                    reapply_absent: false,
                                });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: Some(exactness),
                                    earlier_version_available: true,
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            LiveInspect::CaseAliasConflict { expected, found } => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: Some(exactness),
                                    earlier_version_available: true,
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some(format!("Windows case-insensitive alias conflict: expected {expected}, found {found}")),
                                    excluded_reason: None,
                                }));
                            }
                            LiveInspect::RegularFile { .. } | LiveInspect::OverSizeLimit => {
                                // User recreated the file (even with identical bytes!) -> leave untouched!
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: Some(exactness),
                                    earlier_version_available: true,
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some("changed after this turn (recreated)".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    (RecoveryPathState::Present { .. }, RecoveryPathState::Present { sha256: end_sha, size: end_size, .. }) => {
                        // Modified during turn -> live must match `end`, save live for reapply, replace with `start`.
                        let (start_bytes, start_mode, exactness) = match self.read_recovery_entry_start_bytes(&rec.root, &entry).await {
                            Ok(v) => v,
                            Err((reason, detail)) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::NotCaptured,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some(detail),
                                    excluded_reason: reason,
                                }));
                                continue;
                            }
                        };
                        match live {
                            LiveInspect::RegularFile { bytes: live_bytes, sha256: live_sha, size: live_size, mode: live_mode }
                                if live_sha == *end_sha && live_size == *end_size =>
                            {
                                // Reserve & durably store live bytes for reapply BEFORE touching workspace.
                                if reapply_budget.reserve_blob(&live_sha, live_size).is_err() {
                                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                        path: entry.rel_path.clone(),
                                        old_path: None,
                                        status: TurnUndoPathStatus::LeftUntouchedOverBudget,
                                        exactness: Some(exactness),
                                        earlier_version_available: true,
                                        earlier_blob_id: entry.start_blob_id(),
                                        detail: Some("cannot store replaced version for reapply (budget)".to_owned()),
                                        excluded_reason: Some(RecoveryExcludedReason::BudgetExceeded),
                                    }));
                                    continue;
                                }
                                pins.push(RecoveryBlobPin::acquire(self, live_sha.clone()));
                                if let Err(e) = self.write_recovery_blob_durable(&live_sha, &live_bytes).await {
                                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                        path: entry.rel_path.clone(),
                                        old_path: None,
                                        status: TurnUndoPathStatus::LeftUntouchedConflict,
                                        exactness: Some(exactness),
                                        earlier_version_available: true,
                                        earlier_blob_id: entry.start_blob_id(),
                                        detail: Some(format!("failed to store reapply blob: {e}")),
                                        excluded_reason: None,
                                    }));
                                    continue;
                                }
                                let before_ref = RecoveryBlobRef { sha256: live_sha, size: live_size, mode: live_mode };
                                let after_ref =
                                    RecoveryBlobRef { sha256: recovery_fs::sha256_hex(&start_bytes), size: start_bytes.len() as u64, mode: start_mode };
                                planned.push(PlannedOp::ReplacePresent {
                                    entry,
                                    expected_before: before_ref.clone(),
                                    new_bytes: start_bytes,
                                    new_mode: start_mode,
                                    exactness: Some(exactness),
                                    expected_after: after_ref,
                                    reapply_blob: Some(before_ref),
                                });
                            }
                            LiveInspect::Absent => {
                                // User deleted the file after the turn: restoring loses nothing.
                                let after_ref =
                                    RecoveryBlobRef { sha256: recovery_fs::sha256_hex(&start_bytes), size: start_bytes.len() as u64, mode: start_mode };
                                planned.push(PlannedOp::CreateAbsent {
                                    entry,
                                    bytes: start_bytes,
                                    mode: start_mode,
                                    exactness: Some(exactness),
                                    expected_after: after_ref,
                                    reapply_absent: true,
                                });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: Some(exactness),
                                    earlier_version_available: true,
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            LiveInspect::CaseAliasConflict { expected, found } => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: Some(exactness),
                                    earlier_version_available: true,
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some(format!("Windows case-insensitive alias conflict: expected {expected}, found {found}")),
                                    excluded_reason: None,
                                }));
                            }
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: Some(exactness),
                                    earlier_version_available: true,
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some("changed after this turn".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    (RecoveryPathState::Absent, RecoveryPathState::Present { sha256: end_sha, size: end_size, .. }) => {
                        // Created during turn -> live must match `end`, save live for reapply, remove.
                        match live {
                            LiveInspect::RegularFile { bytes: live_bytes, sha256: live_sha, size: live_size, mode: live_mode }
                                if live_sha == *end_sha && live_size == *end_size =>
                            {
                                if let Some(detail) = start_aliases.get(&entry.rel_path) {
                                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                        path: entry.rel_path.clone(),
                                        old_path: None,
                                        status: TurnUndoPathStatus::LeftUntouchedConflict,
                                        exactness: Some(RecoveryExactness::ExactRaw),
                                        earlier_version_available: false,
                                        earlier_blob_id: None,
                                        detail: Some(detail.clone()),
                                        excluded_reason: None,
                                    }));
                                    continue;
                                }
                                if reapply_budget.reserve_blob(&live_sha, live_size).is_err() {
                                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                        path: entry.rel_path.clone(),
                                        old_path: None,
                                        status: TurnUndoPathStatus::LeftUntouchedOverBudget,
                                        exactness: Some(RecoveryExactness::ExactRaw),
                                        earlier_version_available: false,
                                        earlier_blob_id: None,
                                        detail: Some("cannot store removed version for reapply (budget)".to_owned()),
                                        excluded_reason: Some(RecoveryExcludedReason::BudgetExceeded),
                                    }));
                                    continue;
                                }
                                pins.push(RecoveryBlobPin::acquire(self, live_sha.clone()));
                                if let Err(e) = self.write_recovery_blob_durable(&live_sha, &live_bytes).await {
                                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                        path: entry.rel_path.clone(),
                                        old_path: None,
                                        status: TurnUndoPathStatus::LeftUntouchedConflict,
                                        exactness: Some(RecoveryExactness::ExactRaw),
                                        earlier_version_available: false,
                                        earlier_blob_id: None,
                                        detail: Some(format!("failed to store reapply blob: {e}")),
                                        excluded_reason: None,
                                    }));
                                    continue;
                                }
                                let before_ref = RecoveryBlobRef { sha256: live_sha, size: live_size, mode: live_mode };
                                planned.push(PlannedOp::RemovePresent {
                                    entry,
                                    expected_before: before_ref.clone(),
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    reapply_blob: Some(before_ref),
                                });
                            }
                            LiveInspect::Absent => {
                                // Created during turn and already deleted by the user: already at turn-start absence.
                                planned.push(PlannedOp::AlreadyDesired { entry, reapply_absent: true });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            LiveInspect::CaseAliasConflict { expected, found } => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some(format!("Windows case-insensitive alias conflict: expected {expected}, found {found}")),
                                    excluded_reason: None,
                                }));
                            }
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some("changed after this turn".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    _ => {
                        planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                            path: entry.rel_path.clone(),
                            old_path: None,
                            status: TurnUndoPathStatus::NotCaptured,
                            exactness: None,
                            earlier_version_available: false,
                            earlier_blob_id: None,
                            detail: Some("unsupported state transition".to_owned()),
                            excluded_reason: None,
                        }));
                    }
                }
            } else {
                // REAPPLY: live must equal what undo left (`entry.start`), target is `reapply_absent`
                // or `reapply_blob` (when force-undo displaced user state), else `entry.end`.
                let wants_absent = entry.reapply_absent || (matches!(entry.end, RecoveryPathState::Absent) && entry.reapply_blob.is_none());
                match (&entry.start, wants_absent) {
                    (RecoveryPathState::Present { sha256: start_sha, size: start_size, mode: start_mode, .. }, true) => {
                        // Originally deleted (or user had deleted before force-undo): undo restored
                        // start bytes -> reapply removes if live matches start.
                        let (expected_sha, expected_size) = if !start_sha.is_empty() {
                            (start_sha.clone(), *start_size)
                        } else if let Ok((b, _, _)) = self.read_recovery_entry_start_bytes(&rec.root, &entry).await {
                            (recovery_fs::sha256_hex(&b), b.len() as u64)
                        } else {
                            planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                path: entry.rel_path.clone(),
                                old_path: None,
                                status: TurnUndoPathStatus::NotCaptured,
                                exactness: None,
                                earlier_version_available: false,
                                earlier_blob_id: None,
                                detail: Some("cannot verify restored bytes for reapply".to_owned()),
                                excluded_reason: None,
                            }));
                            continue;
                        };
                        match live {
                            LiveInspect::RegularFile { sha256: live_sha, size: live_size, mode: live_mode, .. }
                                if live_sha == expected_sha && live_size == expected_size =>
                            {
                                if let Some(detail) = start_aliases.get(&entry.rel_path) {
                                    planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                        path: entry.rel_path.clone(),
                                        old_path: None,
                                        status: TurnUndoPathStatus::LeftUntouchedConflict,
                                        exactness: entry.exactness,
                                        earlier_version_available: entry.has_earlier_version(),
                                        earlier_blob_id: entry.start_blob_id(),
                                        detail: Some(detail.clone()),
                                        excluded_reason: None,
                                    }));
                                    continue;
                                }
                                let before_ref = RecoveryBlobRef { sha256: live_sha, size: live_size, mode: start_mode.unwrap_or(live_mode) };
                                planned.push(PlannedOp::RemovePresent {
                                    entry,
                                    expected_before: before_ref,
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    reapply_blob: None,
                                });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: entry.exactness,
                                    earlier_version_available: entry.has_earlier_version(),
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: entry.exactness,
                                    earlier_version_available: entry.has_earlier_version(),
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some("changed after undo".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    (RecoveryPathState::Present { sha256: start_sha, size: start_size, mode: start_mode, .. }, false) => {
                        // Originally modified (or user recreated before force-undo): undo restored
                        // start bytes & saved reapply_blob -> reapply puts reapply_blob back.
                        let Some(ref rb) = entry.reapply_blob else {
                            planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                path: entry.rel_path.clone(),
                                old_path: None,
                                status: TurnUndoPathStatus::NotCaptured,
                                exactness: None,
                                earlier_version_available: entry.has_earlier_version(),
                                earlier_blob_id: entry.start_blob_id(),
                                detail: Some("reapply version was not captured".to_owned()),
                                excluded_reason: None,
                            }));
                            continue;
                        };
                        pins.push(RecoveryBlobPin::acquire(self, rb.sha256.clone()));
                        let rb_path = recovery_blob_path(self.store.root(), &rb.sha256);
                        let rb_bytes = match self.disk.read(&rb_path).await {
                            Ok(Some(b)) if b.len() as u64 == rb.size && recovery_fs::sha256_hex(&b) == rb.sha256 => b,
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::NotCaptured,
                                    exactness: None,
                                    earlier_version_available: entry.has_earlier_version(),
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some("reapply blob is missing or corrupt".to_owned()),
                                    excluded_reason: None,
                                }));
                                continue;
                            }
                        };
                        let (expected_sha, expected_size) = if !start_sha.is_empty() {
                            (start_sha.clone(), *start_size)
                        } else if let Ok((b, _, _)) = self.read_recovery_entry_start_bytes(&rec.root, &entry).await {
                            (recovery_fs::sha256_hex(&b), b.len() as u64)
                        } else {
                            planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                path: entry.rel_path.clone(),
                                old_path: None,
                                status: TurnUndoPathStatus::NotCaptured,
                                exactness: None,
                                earlier_version_available: false,
                                earlier_blob_id: None,
                                detail: Some("cannot verify restored bytes for reapply".to_owned()),
                                excluded_reason: None,
                            }));
                            continue;
                        };
                        match live {
                            LiveInspect::RegularFile { sha256: live_sha, size: live_size, mode: live_mode, .. }
                                if live_sha == expected_sha && live_size == expected_size =>
                            {
                                let before_ref = RecoveryBlobRef { sha256: live_sha, size: live_size, mode: start_mode.unwrap_or(live_mode) };
                                let after_ref = rb.clone();
                                planned.push(PlannedOp::ReplacePresent {
                                    entry,
                                    expected_before: before_ref,
                                    new_bytes: rb_bytes,
                                    new_mode: after_ref.mode,
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    expected_after: after_ref,
                                    reapply_blob: None,
                                });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: entry.exactness,
                                    earlier_version_available: entry.has_earlier_version(),
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: entry.exactness,
                                    earlier_version_available: entry.has_earlier_version(),
                                    earlier_blob_id: entry.start_blob_id(),
                                    detail: Some("changed after undo".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    (RecoveryPathState::Absent, false) => {
                        // Originally created: undo removed file & saved reapply_blob -> reapply recreates only if absent.
                        let Some(ref rb) = entry.reapply_blob else {
                            planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                path: entry.rel_path.clone(),
                                old_path: None,
                                status: TurnUndoPathStatus::NotCaptured,
                                exactness: None,
                                earlier_version_available: false,
                                earlier_blob_id: None,
                                detail: Some("reapply version was not captured".to_owned()),
                                excluded_reason: None,
                            }));
                            continue;
                        };
                        pins.push(RecoveryBlobPin::acquire(self, rb.sha256.clone()));
                        let rb_path = recovery_blob_path(self.store.root(), &rb.sha256);
                        let rb_bytes = match self.disk.read(&rb_path).await {
                            Ok(Some(b)) if b.len() as u64 == rb.size && recovery_fs::sha256_hex(&b) == rb.sha256 => b,
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::NotCaptured,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some("reapply blob is missing or corrupt".to_owned()),
                                    excluded_reason: None,
                                }));
                                continue;
                            }
                        };
                        match live {
                            LiveInspect::Absent => {
                                let after_ref = rb.clone();
                                planned.push(PlannedOp::CreateAbsent {
                                    entry,
                                    bytes: rb_bytes,
                                    mode: after_ref.mode,
                                    exactness: Some(RecoveryExactness::ExactRaw),
                                    expected_after: after_ref,
                                    reapply_absent: false,
                                });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some("changed after undo (file already exists)".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    (RecoveryPathState::Absent, true) => {
                        // Originally created and user had already deleted before force-undo:
                        // reapply expects the file to still be absent and marks applied.
                        match live {
                            LiveInspect::Absent => {
                                planned.push(PlannedOp::AlreadyDesired { entry, reapply_absent: false });
                            }
                            LiveInspect::Unsafe(d) | LiveInspect::SharingViolation(d) | LiveInspect::NonRegular(d) | LiveInspect::Unreadable(d) => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some(d),
                                    excluded_reason: None,
                                }));
                            }
                            _ => {
                                planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                                    path: entry.rel_path.clone(),
                                    old_path: None,
                                    status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                                    exactness: None,
                                    earlier_version_available: false,
                                    earlier_blob_id: None,
                                    detail: Some("changed after undo (file already exists)".to_owned()),
                                    excluded_reason: None,
                                }));
                            }
                        }
                    }
                    _ => {
                        planned.push(PlannedOp::Skip(TurnUndoPathOutcome {
                            path: entry.rel_path.clone(),
                            old_path: None,
                            status: TurnUndoPathStatus::NotCaptured,
                            exactness: None,
                            earlier_version_available: false,
                            earlier_blob_id: None,
                            detail: Some("unsupported state transition".to_owned()),
                            excluded_reason: None,
                        }));
                    }
                }
            }
        }
        (planned, pins)
    }
}
