//! Crash-safe, all-or-nothing "undo to this point" over a list of turn-review checkpoints.
//!
//! Five independently callable phases for a session actor that owns the durable intent:
//! 1. [`Inner::prepare_undo_to_point`] — read-only against the workspace; simulates every reverse
//!    patch in private memory, captures root identity + initial/desired images + initial/desired
//!    review states, and durably flushes blobs and checksummed manifest under operation-owned
//!    storage (`<store>/undo-ops/<op_hash>`).
//! 2. [`Inner::install_undo_to_point`] — applies every affected path with guarded replacement
//!    (never overwriting user bytes), individually recoverable after crashes, then reconciles
//!    checkpoint review states idempotently.
//! 3. [`Inner::rollback_undo_to_point`] — restores only operation-installed objects still matching
//!    their desired image and restores prior review states, never overwriting a third version.
//! 4. [`Inner::classify_undo_to_point`] / [`Inner::resume_undo_to_point`] — classifies every path
//!    from the manifest and displacement evidence (never a counter or card `reverted` bit) and
//!    resumes installation without ever reversing an installed path twice.
//! 5. [`Inner::reclaim_undo_to_point`] — removes operation-owned storage and any leftover
//!    workspace stage/displacement artifacts.

pub(crate) mod fs_ops;
pub(crate) mod manifest;
pub(crate) mod simulate;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use indexmap::IndexMap;
use indexmap::IndexSet;
use mixdog_core_api::turn_review::UndoCheckpointDisposition;
use mixdog_core_api::turn_review::UndoClassification;
use mixdog_core_api::turn_review::UndoClassifiedCheckpoint;
use mixdog_core_api::turn_review::UndoClassifiedPath;
use mixdog_core_api::turn_review::UndoInstallOutcome;
use mixdog_core_api::turn_review::UndoPathClass;
use mixdog_core_api::turn_review::UndoPrepared;
use mixdog_core_api::turn_review::UndoPreparedCheckpoint;
use mixdog_core_api::turn_review::UndoPreviewCheckpoint;
use mixdog_core_api::turn_review::UndoPreviewFile;
use mixdog_core_api::turn_review::UndoPreviewFileState;
use mixdog_core_api::turn_review::UndoReclaimOutcome;
use mixdog_core_api::turn_review::UndoReclaimTarget;
use mixdog_core_api::turn_review::UndoReviewStateClass;
use mixdog_core_api::turn_review::UndoRollbackOutcome;
use mixdog_core_api::turn_review::UndoRollbackPathOutcome;
use mixdog_core_api::turn_review::UndoRollbackPathStatus;
use mixdog_core_api::turn_review::UndoRootIdentity;
use mixdog_core_api::turn_review::UndoToPointError;
use mixdog_core_api::turn_review::UndoToPointPrepareRequest;
use mixdog_core_api::turn_review::UndoToPointPreview;
use mixdog_core_api::turn_review::UndoToPointPreviewRequest;
use mixdog_core_api::turn_review::UndoToPointRefusal;
use mixdog_core_api::turn_review::UndoToPointRefusalReason;
use mixdog_rt::ChainGuard;
use serde_json::Value;

use self::fs_ops::FsCheckError;
pub use self::fs_ops::UndoTestHooks;
use self::fs_ops::WorkspaceInspect;
use self::manifest::CheckpointPlan;
use self::manifest::FileStateTransition;
use self::manifest::ForcedRecoveryUpdate;
use self::manifest::ForcedStartImage;
use self::manifest::MANIFEST_VERSION;
use self::manifest::PathPlan;
use self::manifest::StoredImage;
use self::manifest::UndoManifest;
use self::manifest::blobs_dir;
use self::manifest::decode_manifest;
use self::manifest::encode_manifest;
use self::manifest::evidence_dir;
use self::manifest::lock_base_path;
use self::manifest::manifest_path;
use self::manifest::operation_dir;
use self::manifest::operation_tag;
use self::manifest::ops_root;
use self::manifest::sha256_hex;
use self::manifest::slot_id_for;
use self::simulate::Fingerprint;
use self::simulate::ReverseError;
use self::simulate::SimState;
use self::simulate::section_fingerprints;
use super::apply::assert_patch_matches_file;
use super::apply::record_files;
use super::nodepath;
use super::patch::CHANGE_STATE_UNKNOWN_REASON;
use super::patch::ChangeReasonCode;
use super::patch::OUTSIDE_ROOT_REASON;
use super::patch::change_patch_buffer;
use super::patch::change_path_key;
use super::patch::change_reason_code;
use super::patch::clean;
use super::patch::exact_path_key;
use super::patch::file_state;
use super::patch::is_outside_change_file;
use super::patch::obj_f64;
use super::patch::obj_str;
use super::patch::obj_true;
use super::patch::safe_change_path;
use super::ports::APPLY_TIMEOUT;
use super::ports::GitOptions;
use super::recovery::ForcedRecoveryRecordPatch;
use super::recovery::RecoveryBlobPin;
use super::recovery::RecoveryBlobRef;
use super::recovery::RecoveryPathEntry;
use super::recovery::TurnRecoveryRecord;
use super::recovery::apply_forced_recovery_in_record;
use super::recovery::record_turn_recovery;
use super::recovery::recovery_blob_path;
use super::recovery::rollback_forced_recovery_in_record;
use super::recovery::write_recovery_states_in_record;
use super::review_diff::Obj;
use super::service::Inner;

const OP_LOCK_WAIT: Duration = Duration::from_secs(30);

fn refusal(checkpoint_id: impl Into<String>, path: Option<String>, reason: UndoToPointRefusalReason, detail: impl Into<String>) -> UndoToPointRefusal {
    UndoToPointRefusal { checkpoint_id: checkpoint_id.into(), path, reason, detail: detail.into() }
}

fn recovery_excluded_refusal_reason(reason: mixdog_core_api::turn_review::RecoveryExcludedReason) -> UndoToPointRefusalReason {
    use mixdog_core_api::turn_review::RecoveryExcludedReason;
    match reason {
        RecoveryExcludedReason::OverSizeLimit | RecoveryExcludedReason::BudgetExceeded => UndoToPointRefusalReason::ContentOmitted,
        RecoveryExcludedReason::UnsafePath | RecoveryExcludedReason::NonRegularFile => UndoToPointRefusalReason::UnsafeReplacement,
        RecoveryExcludedReason::ScanFailed
        | RecoveryExcludedReason::CaptureInterrupted
        | RecoveryExcludedReason::Unreadable
        | RecoveryExcludedReason::IgnoredRuleChanged => UndoToPointRefusalReason::CaptureFailed,
    }
}

fn fs_check_error_refusal(err: FsCheckError) -> (UndoToPointRefusalReason, String) {
    match err {
        FsCheckError::UnsafeFilesystem(detail) => (UndoToPointRefusalReason::UnsupportedFilesystem, detail),
        FsCheckError::UnsafePath(detail) => (UndoToPointRefusalReason::UnsafeReplacement, detail),
        FsCheckError::RootUnavailable(detail) | FsCheckError::Io(detail) => (UndoToPointRefusalReason::RootUnavailable, detail),
    }
}

#[cfg(test)]
mod fs_refusal_tests {
    use super::*;

    /// Defect 4: a refused filesystem (overlayfs, WSL drvfs, network share, FAT) must map to
    /// `UnsupportedFilesystem`, never `UnsafeReplacement`.
    #[test]
    fn refused_filesystem_maps_to_unsupported_filesystem_not_unsafe_replacement() {
        let win_err = fs_ops::check_windows_volume_eligibility(r"C:\repo", fs_ops::WIN_DRIVE_REMOTE, "NTFS").unwrap_err();
        assert_eq!(fs_check_error_refusal(win_err).0, UndoToPointRefusalReason::UnsupportedFilesystem);

        let fat_err = fs_ops::check_windows_volume_eligibility(r"E:\repo", fs_ops::WIN_DRIVE_FIXED, "FAT32").unwrap_err();
        assert_eq!(fs_check_error_refusal(fat_err).0, UndoToPointRefusalReason::UnsupportedFilesystem);

        let drvfs_err = fs_ops::check_linux_fs_magic(0x0102_1997).unwrap_err();
        assert_eq!(fs_check_error_refusal(drvfs_err).0, UndoToPointRefusalReason::UnsupportedFilesystem);

        let path_err = FsCheckError::UnsafePath("target is a symlink".into());
        assert_eq!(fs_check_error_refusal(path_err).0, UndoToPointRefusalReason::UnsafeReplacement);

        let io_err = FsCheckError::Io("permission denied".into());
        assert_eq!(fs_check_error_refusal(io_err).0, UndoToPointRefusalReason::RootUnavailable);
    }
}

fn revision_u64(record: &Obj) -> u64 {
    let n = obj_f64(record, "revision");
    if n.is_finite() && n >= 0.0 { n as u64 } else { 0 }
}

fn path_sort_rank(plan: &PathPlan) -> u8 {
    if plan.is_noop() {
        return 3;
    }
    match (&plan.initial, &plan.desired) {
        (StoredImage::RegularFile { .. }, StoredImage::Absent) => 0,
        (StoredImage::RegularFile { .. }, StoredImage::RegularFile { .. }) => 1,
        (StoredImage::Absent, StoredImage::RegularFile { .. }) => 2,
        (StoredImage::Absent, StoredImage::Absent) => 3,
    }
}

fn record_owner_mismatch(record: &Obj, session_id: &str) -> Option<String> {
    for key in ["ownerSessionId", "sessionId"] {
        let owner = clean(obj_str(record, key));
        if !owner.is_empty() && owner != session_id {
            return Some(owner.to_owned());
        }
    }
    None
}

#[derive(Default)]
struct PathComponents {
    parent: IndexMap<String, String>,
}

impl PathComponents {
    fn add(&mut self, key: String) {
        self.parent.entry(key.clone()).or_insert(key);
    }

    fn root(&mut self, key: &str) -> String {
        let mut cur = key.to_owned();
        let mut trail = Vec::new();
        while let Some(p) = self.parent.get(&cur) {
            if p == &cur {
                break;
            }
            trail.push(cur.clone());
            cur = p.clone();
        }
        for node in trail {
            self.parent.insert(node, cur.clone());
        }
        cur
    }

    fn union(&mut self, a: &str, b: &str) {
        let a_key = a.to_owned();
        let b_key = b.to_owned();
        self.add(a_key.clone());
        self.add(b_key.clone());
        let ra = self.root(&a_key);
        let rb = self.root(&b_key);
        if ra != rb {
            self.parent.insert(rb, ra);
        }
    }

    fn expand_excluded(&mut self, excluded: &mut IndexMap<String, UndoToPointRefusal>, path_by_key: &IndexMap<String, String>) {
        let keys: Vec<String> = self.parent.keys().cloned().collect();
        let mut root_refusal: IndexMap<String, UndoToPointRefusal> = IndexMap::new();
        for (k, r) in excluded.iter() {
            self.add(k.clone());
            let root = self.root(k);
            root_refusal.entry(root).or_insert_with(|| r.clone());
        }
        for k in keys {
            if excluded.contains_key(&k) {
                continue;
            }
            let root = self.root(&k);
            if let Some(r) = root_refusal.get(&root) {
                let mut expanded = r.clone();
                if let Some(p) = path_by_key.get(&k) {
                    expanded.path = Some(p.clone());
                }
                excluded.insert(k, expanded);
            }
        }
    }

    fn component_groups(&mut self, keys: impl IntoIterator<Item = String>) -> IndexMap<String, Vec<String>> {
        let mut groups: IndexMap<String, Vec<String>> = IndexMap::new();
        for k in keys {
            self.add(k.clone());
            let r = self.root(&k);
            groups.entry(r).or_default().push(k);
        }
        groups
    }
}

fn record_path_key(path_by_key: &mut IndexMap<String, String>, path: &str) -> String {
    let key = exact_path_key(path);
    if !path.is_empty() {
        path_by_key.entry(key.clone()).or_insert_with(|| path.to_owned());
    }
    key
}

fn entry_extra_paths(entry: &Obj) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = entry.get("stepPaths").and_then(Value::as_array) {
        for p in arr.iter().filter_map(Value::as_str).filter(|s| !s.is_empty()) {
            out.push(p.to_owned());
        }
    }
    if let Some(buf) = change_patch_buffer(entry).filter(|b| !b.is_empty()) {
        for sec in super::patch::split_patch_sections(&buf) {
            if let Some(old) = sec.old_path.filter(|s| !s.is_empty()) {
                out.push(old);
            }
            if let Some(new) = sec.new_path.filter(|s| !s.is_empty()) {
                out.push(new);
            }
        }
    }
    out
}

fn entry_has_unknown_rename_endpoint(entry: &Obj, path: &str, old_path: Option<&str>, extra_paths: &[String]) -> bool {
    if !obj_str(entry, "status").starts_with('R') {
        return false;
    }
    let path_key = exact_path_key(path);
    if old_path.is_some_and(|o| !o.is_empty() && exact_path_key(o) != path_key) {
        return false;
    }
    !extra_paths.iter().any(|p| !p.is_empty() && exact_path_key(p) != path_key)
}

fn register_file_component(
    components: &mut PathComponents,
    path_by_key: &mut IndexMap<String, String>,
    path: &str,
    old_path: Option<&str>,
    extra_paths: &[String],
    sections: Option<&[super::patch::Section]>,
) {
    let p_key = record_path_key(path_by_key, path);
    components.add(p_key.clone());
    if let Some(old) = old_path.filter(|s| !s.is_empty()) {
        let o_key = record_path_key(path_by_key, old);
        components.union(&p_key, &o_key);
    }
    for extra in extra_paths.iter().filter(|s| !s.is_empty()) {
        let e_key = record_path_key(path_by_key, extra);
        components.union(&p_key, &e_key);
    }
    if let Some(secs) = sections {
        for sec in secs {
            if let Some(old) = sec.old_path.as_deref().filter(|s| !s.is_empty()) {
                let o_key = record_path_key(path_by_key, old);
                components.union(&p_key, &o_key);
            }
            if let Some(new) = sec.new_path.as_deref().filter(|s| !s.is_empty()) {
                let n_key = record_path_key(path_by_key, new);
                components.union(&p_key, &n_key);
            }
        }
    }
}

fn file_entry_is_excluded(entry: &Obj, excluded_keys: &HashSet<String>) -> bool {
    let path = obj_str(entry, "path");
    if !path.is_empty() && excluded_keys.contains(&exact_path_key(path)) {
        return true;
    }
    let old = obj_str(entry, "oldPath");
    if !old.is_empty() && excluded_keys.contains(&exact_path_key(old)) {
        return true;
    }
    if let Some(arr) = entry.get("stepPaths").and_then(Value::as_array)
        && arr.iter().filter_map(Value::as_str).any(|p| !p.is_empty() && excluded_keys.contains(&exact_path_key(p)))
    {
        return true;
    }
    false
}

struct ResolvedRecoveryEntry {
    rel_path: String,
    before: SimState,
    after: Option<(String, u64)>,
}

fn sim_state_matches_end(state: &SimState, expected: &Option<(String, u64)>) -> bool {
    match (state, expected) {
        (SimState::Absent, None) => true,
        (SimState::File { bytes, .. }, Some((sha, size))) => bytes.len() as u64 == *size && sha256_hex(bytes) == *sha,
        _ => false,
    }
}

type InterleavedReverseOutcome = (Vec<UndoToPointRefusal>, Vec<(usize, usize, UndoToPointRefusalReason, String)>, Vec<(String, UndoToPointRefusal)>);

struct ToolSectionRef<'a> {
    section: &'a super::patch::Section,
    patch_buf: &'a [u8],
    start_fp: Option<&'a Fingerprint>,
}

/// Per-path interleaved reversal of a checkpoint's file-tool sections and snapshot-diff recovery
/// entries against `simulated`.
fn reverse_cp_files_and_recovery_interleaved(
    cp_id: &str,
    file_entries: &[(usize, usize, &Obj)],
    recovery_entries: &[&ResolvedRecoveryEntry],
    unsafe_reasons: &IndexMap<String, (UndoToPointRefusalReason, String)>,
    unsafe_key_set: &HashSet<String>,
    simulated: &mut IndexMap<String, (String, SimState)>,
    mut reapply_blobs: Option<&mut IndexMap<String, Vec<u8>>>,
) -> InterleavedReverseOutcome {
    struct FileTask {
        cp_idx: usize,
        file_idx: usize,
        path: String,
        patch_buf: Vec<u8>,
        sections: Vec<super::patch::Section>,
        fps: Vec<(Option<simulate::Fingerprint>, simulate::Fingerprint)>,
        next_rev: usize,
        file_refusal: Option<(UndoToPointRefusalReason, String)>,
    }

    let mut tasks: Vec<FileTask> = Vec::with_capacity(file_entries.len());
    for &(cp_idx, file_idx, entry) in file_entries {
        let path = obj_str(entry, "path").to_owned();
        let patch_buf = change_patch_buffer(entry).expect("validated patch");
        let sections = assert_patch_matches_file(entry, &patch_buf).expect("validated sections");
        let fps = section_fingerprints(entry, sections.len()).expect("validated fingerprints");
        let next_rev = sections.len();
        tasks.push(FileTask { cp_idx, file_idx, path, patch_buf, sections, fps, next_rev, file_refusal: None });
    }

    let mut rp_queues: IndexMap<String, std::collections::VecDeque<&ResolvedRecoveryEntry>> = IndexMap::new();
    for &rf in recovery_entries {
        let key = exact_path_key(&rf.rel_path);
        if !unsafe_key_set.contains(&key) {
            rp_queues.entry(key).or_default().push_back(rf);
        }
    }

    // Repeatedly reverse whichever section or recovery entry matches the current simulated state.
    loop {
        let mut progress = false;

        for task in &mut tasks {
            while task.next_rev > 0 {
                let idx = task.next_rev - 1;
                let section = &task.sections[idx];
                let (start_fp, end_fp) = &task.fps[idx];
                let after_rel = section.new_path.as_deref().or(section.old_path.as_deref()).unwrap_or(&task.path);
                let after_key = exact_path_key(after_rel);
                if unsafe_key_set.contains(&after_key) {
                    if let Some((reason, detail)) = unsafe_reasons.get(&after_key) {
                        task.file_refusal.get_or_insert((reason.clone(), detail.clone()));
                    }
                    task.next_rev -= 1;
                    continue;
                }
                if let (Some(old_rel), Some(new_rel)) = (section.old_path.as_deref(), section.new_path.as_deref())
                    && exact_path_key(old_rel) != exact_path_key(new_rel)
                {
                    let old_key = exact_path_key(old_rel);
                    if unsafe_key_set.contains(&old_key) {
                        if let Some((reason, detail)) = unsafe_reasons.get(&old_key) {
                            task.file_refusal.get_or_insert((reason.clone(), detail.clone()));
                        }
                        task.next_rev -= 1;
                        continue;
                    }
                    let dest_state = simulated.get(&old_key).map_or(&SimState::Absent, |(_, s)| s);
                    if !matches!(dest_state, SimState::Absent) {
                        break;
                    }
                }
                let current_at_after = simulated.get(&after_key).map_or(SimState::Absent, |(_, s)| s.clone());
                match simulate::reverse_apply_section(section, &task.patch_buf, &current_at_after, end_fp, start_fp.as_ref()) {
                    Ok(reverted) => {
                        if let (Some(old_rel), Some(new_rel)) = (section.old_path.as_deref(), section.new_path.as_deref())
                            && exact_path_key(old_rel) != exact_path_key(new_rel)
                        {
                            simulated.insert(after_key, (new_rel.to_owned(), SimState::Absent));
                            simulated.insert(exact_path_key(old_rel), (old_rel.to_owned(), reverted));
                        } else if section.old_path.is_none() {
                            simulated.insert(after_key, (after_rel.to_owned(), SimState::Absent));
                        } else {
                            let target_rel = section.old_path.as_deref().unwrap_or(after_rel);
                            simulated.insert(exact_path_key(target_rel), (target_rel.to_owned(), reverted));
                        }
                        task.next_rev -= 1;
                        progress = true;
                    }
                    Err(_) => break,
                }
            }
        }

        if !progress {
            for (key, queue) in &mut rp_queues {
                while let Some(&rf) = queue.front() {
                    let current = simulated.get(key).map_or(&SimState::Absent, |(_, s)| s);
                    if sim_state_matches_end(current, &rf.after) {
                        if let (Some(blobs), SimState::File { bytes, .. }, Some((sha, _))) = (reapply_blobs.as_deref_mut(), current, &rf.after) {
                            blobs.entry(sha.clone()).or_insert_with(|| bytes.clone());
                        }
                        simulated.insert(key.clone(), (rf.rel_path.clone(), rf.before.clone()));
                        queue.pop_front();
                        progress = true;
                    } else {
                        break;
                    }
                }
            }
        }

        if !progress {
            break;
        }
    }

    // Emit exact refusals for any remaining unreversed file sections and unapplied recovery entries.
    let mut local_refusals = Vec::new();
    let mut file_updates = Vec::new();
    for mut task in tasks {
        while task.next_rev > 0 {
            let idx = task.next_rev - 1;
            task.next_rev -= 1;
            let section = &task.sections[idx];
            let (start_fp, end_fp) = &task.fps[idx];
            let after_rel = section.new_path.as_deref().or(section.old_path.as_deref()).unwrap_or(&task.path);
            let after_key = exact_path_key(after_rel);
            if unsafe_key_set.contains(&after_key) {
                if let Some((reason, detail)) = unsafe_reasons.get(&after_key) {
                    task.file_refusal.get_or_insert((reason.clone(), detail.clone()));
                }
                continue;
            }
            if let (Some(old_rel), Some(new_rel)) = (section.old_path.as_deref(), section.new_path.as_deref())
                && exact_path_key(old_rel) != exact_path_key(new_rel)
            {
                let old_key = exact_path_key(old_rel);
                if unsafe_key_set.contains(&old_key) {
                    if let Some((reason, detail)) = unsafe_reasons.get(&old_key) {
                        task.file_refusal.get_or_insert((reason.clone(), detail.clone()));
                    }
                    continue;
                }
                let dest_state = simulated.get(&old_key).map_or(&SimState::Absent, |(_, s)| s);
                if !matches!(dest_state, SimState::Absent) {
                    let detail = format!("rename destination {old_rel} already exists");
                    local_refusals.push(refusal(cp_id, Some(old_rel.to_owned()), UndoToPointRefusalReason::RenameDestinationExists, detail.clone()));
                    task.file_refusal.get_or_insert((UndoToPointRefusalReason::RenameDestinationExists, detail));
                    continue;
                }
            }
            let current_at_after = simulated.get(&after_key).map_or(SimState::Absent, |(_, s)| s.clone());
            match simulate::reverse_apply_section(section, &task.patch_buf, &current_at_after, end_fp, start_fp.as_ref()) {
                Ok(_) => {}
                Err(ReverseError::EndFingerprintMismatch) => {
                    let detail = "file on disk differs from what the agent left in this turn".to_owned();
                    local_refusals.push(refusal(cp_id, Some(after_rel.to_owned()), UndoToPointRefusalReason::FileModifiedSinceTurn, detail.clone()));
                    task.file_refusal.get_or_insert((UndoToPointRefusalReason::FileModifiedSinceTurn, detail));
                }
                Err(ReverseError::MissingOriginalMode) => {
                    let detail = "original file mode was not recorded before deletion; refusing file mode instead of guessing 0644".to_owned();
                    local_refusals.push(refusal(cp_id, Some(after_rel.to_owned()), UndoToPointRefusalReason::UnsafeReplacement, detail.clone()));
                    task.file_refusal.get_or_insert((UndoToPointRefusalReason::UnsafeReplacement, detail));
                }
                Err(ReverseError::PatchConflict(detail) | ReverseError::MalformedPatch(detail)) => {
                    local_refusals.push(refusal(cp_id, Some(after_rel.to_owned()), UndoToPointRefusalReason::PatchMismatch, detail.clone()));
                    task.file_refusal.get_or_insert((UndoToPointRefusalReason::PatchMismatch, detail));
                }
            }
        }
        if let Some((reason, detail)) = task.file_refusal {
            file_updates.push((task.cp_idx, task.file_idx, reason, detail));
        }
    }

    let mut rp_refusals = Vec::new();
    for (key, queue) in rp_queues {
        if let Some(&rf) = queue.front() {
            rp_refusals.push((
                key,
                refusal(cp_id, Some(rf.rel_path.clone()), UndoToPointRefusalReason::FileModifiedSinceTurn, "file on disk was modified after this turn"),
            ));
        }
    }

    (local_refusals, file_updates, rp_refusals)
}

struct PreparedCheckpointRaw {
    checkpoint_id: String,
    disposition: UndoCheckpointDisposition,
    initial_revision: u64,
    file_transitions: Vec<FileStateTransition>,
    applied_files: Vec<Obj>,
    recovery_paths: Vec<String>,
    resolved_recovery_entries: Vec<ResolvedRecoveryEntry>,
    forced_recovery: Vec<ForcedRecoveryUpdate>,
}

enum ForcedStartResolved {
    Absent,
    Full { bytes: Vec<u8>, mode: u32 },
    DigestOnly { sha256: String, size: u64, mode: u32 },
}

enum ForcedCpAction {
    KeepToolFile,
    ForcedRecovery { cp_idx: usize, start: ForcedStartResolved, reapply: SimState, promoted_tool_file: Option<String> },
}

struct ForcedPathPlan {
    desired: SimState,
    per_cp: Vec<ForcedCpAction>,
}

fn forced_start_from_sim(state: &SimState) -> ForcedStartResolved {
    match state {
        SimState::Absent => ForcedStartResolved::Absent,
        SimState::File { bytes, mode } => ForcedStartResolved::Full { bytes: bytes.clone(), mode: *mode },
    }
}

fn normalize_force_path_key(raw: &str) -> String {
    safe_change_path(raw).map(|s| exact_path_key(&s)).unwrap_or_else(|| exact_path_key(raw))
}

fn fingerprints_match_chain(older_end: &Fingerprint, newer_start: &Fingerprint) -> bool {
    match (older_end, newer_start) {
        (Fingerprint::Absent, Fingerprint::Absent) => true,
        (Fingerprint::Present { sha256: s1, size: z1, .. }, Fingerprint::Present { sha256: s2, size: z2, .. }) => s1 == s2 && z1 == z2,
        _ => false,
    }
}

impl Inner {
    async fn lookup_direct_bytes_by_digest(
        self: &Arc<Self>,
        owner: &str,
        want_sha: &str,
        want_size: u64,
        baselines_cache: &mut Option<Option<super::baselines::Loaded>>,
    ) -> Option<Vec<u8>> {
        if want_sha.is_empty() {
            return None;
        }
        // 1. Check recovery-blobs directly (content-addressed).
        let blob_path = recovery_blob_path(self.store.root(), want_sha);
        if let Ok(Some(bytes)) = self.disk.read(&blob_path).await
            && bytes.len() as u64 == want_size
            && sha256_hex(&bytes) == want_sha
        {
            return Some(bytes);
        }
        // 2. Lazily load session baselines (covers non-git tool-only workspaces).
        if baselines_cache.is_none() {
            *baselines_cache = Some(self.baselines.load(owner).await);
        }
        if let Some(Some(loaded)) = baselines_cache.as_ref() {
            for entry in &loaded.files {
                if entry.status == "captured"
                    && entry.size == want_size
                    && entry.sha256.as_deref() == Some(want_sha)
                    && let Some(bytes) = loaded.read_blob(entry).await
                    && bytes.len() as u64 == want_size
                    && sha256_hex(&bytes) == want_sha
                {
                    return Some(bytes);
                }
            }
        }
        None
    }

    async fn lookup_exact_bytes_by_digest(
        self: &Arc<Self>,
        owner: &str,
        want_sha: &str,
        want_size: u64,
        baselines_cache: &mut Option<Option<super::baselines::Loaded>>,
        records_cache: &mut Option<Arc<Vec<Arc<Obj>>>>,
    ) -> Option<Vec<u8>> {
        if let Some(bytes) = self.lookup_direct_bytes_by_digest(owner, want_sha, want_size, baselines_cache).await {
            return Some(bytes);
        }
        if want_sha.is_empty() {
            return None;
        }
        // 3. Reconstruct from retained session change records (kept earlier turns whose result is
        //    this turn's start state), verifying every step cryptographically against sealed SHA-256.
        if records_cache.is_none() {
            *records_cache = Some(self.store.load_turn_change_records(owner).await);
        }
        let records = records_cache.as_ref()?;
        let find_producing_step = |target_sha: &str, target_size: u64| -> Option<(super::patch::Section, Vec<u8>, Option<Fingerprint>, Fingerprint)> {
            let matches_present = |obj: &Obj, prefix: &str| {
                obj.get(&format!("{prefix}State")).and_then(Value::as_str) == Some("present")
                    && obj.get(&format!("{prefix}Sha256")).and_then(Value::as_str) == Some(target_sha)
                    && obj.get(&format!("{prefix}Size")).and_then(Value::as_u64) == Some(target_size)
            };
            for record in records.iter().rev() {
                let Some(files) = record.get("files").and_then(Value::as_array) else {
                    continue;
                };
                for entry_val in files {
                    let Some(entry) = entry_val.as_object() else {
                        continue;
                    };
                    let candidate = if let Some(steps) = entry.get("stepFingerprints").and_then(Value::as_array) {
                        steps.iter().filter_map(Value::as_object).any(|s| matches_present(s, "end") || matches_present(s, "start"))
                    } else {
                        matches_present(entry, "end") || (matches_present(entry, "start") && obj_str(entry, "status") == "D")
                    };
                    if !candidate {
                        continue;
                    }
                    let Some(patch_buf) = change_patch_buffer(entry).filter(|b| !b.is_empty()) else {
                        continue;
                    };
                    let Ok(sections) = assert_patch_matches_file(entry, &patch_buf) else {
                        continue;
                    };
                    let Some(fps) = section_fingerprints(entry, sections.len()) else {
                        continue;
                    };
                    for (sec, (start_fp, end_fp)) in sections.into_iter().zip(fps).rev() {
                        if matches!(&end_fp, Fingerprint::Present { sha256, size, .. } if sha256 == target_sha && *size == target_size) {
                            return Some((sec, patch_buf, start_fp, end_fp));
                        }
                        if sec.new_path.is_none()
                            && matches!(&start_fp, Some(Fingerprint::Present { sha256, size, .. }) if sha256 == target_sha && *size == target_size)
                        {
                            return Some((sec, patch_buf, start_fp, end_fp));
                        }
                    }
                }
            }
            None
        };

        const MAX_CHAIN_DEPTH: usize = 64;
        let mut chain: Vec<(super::patch::Section, Vec<u8>, Option<Fingerprint>, Fingerprint)> = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(want_sha.to_owned());
        let mut cur_sha = want_sha.to_owned();
        let mut cur_size = want_size;

        let base_state = loop {
            if chain.len() >= MAX_CHAIN_DEPTH {
                return None;
            }
            let (sec, patch_buf, start_fp, end_fp) = find_producing_step(&cur_sha, cur_size)?;
            if sec.new_path.is_none() && matches!(&start_fp, Some(Fingerprint::Present { sha256, size, .. }) if sha256 == &cur_sha && *size == cur_size) {
                let start_with_mode = Fingerprint::Present { sha256: cur_sha.clone(), size: cur_size, mode: Some(0o644) };
                let recovered = simulate::reverse_apply_section(&sec, &patch_buf, &SimState::Absent, &Fingerprint::Absent, Some(&start_with_mode)).ok()?;
                break recovered;
            }
            if sec.old_path.is_none() {
                chain.push((sec, patch_buf, start_fp, end_fp));
                break SimState::Absent;
            }
            let Some(Fingerprint::Present { sha256: prev_sha, size: prev_size, mode }) = start_fp.clone() else {
                return None;
            };
            chain.push((sec, patch_buf, start_fp, end_fp));
            if let Some(base_bytes) = self.lookup_direct_bytes_by_digest(owner, &prev_sha, prev_size, baselines_cache).await {
                break SimState::File { bytes: base_bytes, mode: mode.unwrap_or(0o644) };
            }
            if !visited.insert(prev_sha.clone()) {
                return None;
            }
            cur_sha = prev_sha;
            cur_size = prev_size;
        };

        let mut state = base_state;
        for (sec, patch_buf, start_fp, end_fp) in chain.into_iter().rev() {
            state = simulate::forward_apply_section(&sec, &patch_buf, &state, start_fp.as_ref(), &end_fp).ok()?;
        }
        match state {
            SimState::File { bytes, .. } if bytes.len() as u64 == want_size && sha256_hex(&bytes) == want_sha => Some(bytes),
            _ => None,
        }
    }

    async fn resolve_tool_section_start_state(
        self: &Arc<Self>,
        owner: &str,
        tool: ToolSectionRef<'_>,
        initial_state: &SimState,
        baselines_cache: &mut Option<Option<super::baselines::Loaded>>,
        records_cache: &mut Option<Arc<Vec<Arc<Obj>>>>,
    ) -> Option<SimState> {
        let ToolSectionRef { section, patch_buf, start_fp } = tool;
        if section.old_path.is_none() {
            if let Some(fp) = start_fp
                && !fp.matches(&SimState::Absent)
            {
                return None;
            }
            return Some(SimState::Absent);
        }
        if section.new_path.is_none() {
            return simulate::reverse_apply_section(section, patch_buf, &SimState::Absent, &Fingerprint::Absent, start_fp).ok();
        }
        let Some(Fingerprint::Present { sha256, size, mode }) = start_fp else {
            return None;
        };
        let bytes = self.lookup_exact_bytes_by_digest(owner, sha256, *size, baselines_cache, records_cache).await?;
        let resolved_mode = (*mode)
            .or(match initial_state {
                SimState::File { mode, .. } => Some(*mode),
                SimState::Absent => None,
            })
            .unwrap_or(0o644);
        Some(SimState::File { bytes, mode: resolved_mode })
    }

    /// Resolve a single-path `FileModifiedSinceTurn` component into its exact turn-start target
    /// (`desired`) and per-checkpoint actions without relying on the hand-edited disk bytes.
    /// Returns `None` if exact turn-start bytes or reapply chain cannot be proven.
    async fn resolve_forced_single_path(
        self: &Arc<Self>,
        owner: &str,
        key: &str,
        initial_state: &SimState,
        touched_newest_first: &[(usize, Option<&ResolvedRecoveryEntry>, Option<&Obj>)],
        baselines_cache: &mut Option<Option<super::baselines::Loaded>>,
        records_cache: &mut Option<Arc<Vec<Arc<Obj>>>>,
    ) -> Option<ForcedPathPlan> {
        if touched_newest_first.is_empty() {
            return None;
        }
        struct ParsedTool {
            path: String,
            patch_buf: Vec<u8>,
            sections: Vec<super::patch::Section>,
            fps: Vec<(Option<Fingerprint>, Fingerprint)>,
        }
        let mut parsed_tools: Vec<Option<ParsedTool>> = Vec::with_capacity(touched_newest_first.len());
        for &(_, rec_opt, tool_opt) in touched_newest_first {
            if rec_opt.is_some() {
                parsed_tools.push(None);
                continue;
            }
            let entry = tool_opt?;
            let path = obj_str(entry, "path").to_owned();
            let patch_buf = change_patch_buffer(entry).filter(|b| !b.is_empty())?;
            let sections = assert_patch_matches_file(entry, &patch_buf).ok()?;
            let fps = section_fingerprints(entry, sections.len())?;
            // Cross-path renames are multi-key components and not handled as single-path force.
            for sec in &sections {
                if sec.old_path.as_deref().is_some_and(|p| exact_path_key(p) != key) || sec.new_path.as_deref().is_some_and(|p| exact_path_key(p) != key) {
                    return None;
                }
            }
            for j in 1..fps.len() {
                if let Some(ref s) = fps[j].0
                    && !fingerprints_match_chain(&fps[j - 1].1, s)
                {
                    return None;
                }
            }
            parsed_tools.push(Some(ParsedTool { path, patch_buf, sections, fps }));
        }

        let n = touched_newest_first.len();
        let mut per_cp: Vec<ForcedCpAction> = Vec::with_capacity(n);
        let mut sim_above: Option<SimState> = None;
        let mut expected_end_fp_from_above: Option<Fingerprint> = None;

        for (i, &(cp_idx, rec_opt, _)) in touched_newest_first.iter().enumerate() {
            let is_oldest = i + 1 == n;
            if let Some(rf) = rec_opt {
                let reapply = if i == 0 {
                    initial_state.clone()
                } else if let Some(above) = sim_above.take() {
                    above
                } else {
                    if let Some(ref exp_fp) = expected_end_fp_from_above {
                        let matches = match (exp_fp, &rf.after) {
                            (Fingerprint::Absent, None) => true,
                            (Fingerprint::Present { sha256, size, .. }, Some((rsha, rsz))) => sha256 == rsha && size == rsz,
                            _ => false,
                        };
                        if !matches {
                            return None;
                        }
                    }
                    match &rf.after {
                        None => SimState::Absent,
                        Some((sha, size)) => {
                            let bytes = self.lookup_exact_bytes_by_digest(owner, sha, *size, baselines_cache, records_cache).await?;
                            let mode = match expected_end_fp_from_above {
                                Some(Fingerprint::Present { mode: Some(m), .. }) => m,
                                _ => 0o644,
                            };
                            SimState::File { bytes, mode }
                        }
                    }
                };
                per_cp.push(ForcedCpAction::ForcedRecovery { cp_idx, start: forced_start_from_sim(&rf.before), reapply, promoted_tool_file: None });
                sim_above = Some(rf.before.clone());
                expected_end_fp_from_above = None;
                continue;
            }

            let tool = parsed_tools[i].as_ref()?;
            if let Some(mut cur) = sim_above.take() {
                for j in (0..tool.sections.len()).rev() {
                    let (ref start_fp, ref end_fp) = tool.fps[j];
                    cur = simulate::reverse_apply_section(&tool.sections[j], &tool.patch_buf, &cur, end_fp, start_fp.as_ref()).ok()?;
                }
                per_cp.push(ForcedCpAction::KeepToolFile);
                sim_above = Some(cur);
                expected_end_fp_from_above = None;
            } else if i == 0 {
                if is_oldest {
                    let full_start = self
                        .resolve_tool_section_start_state(
                            owner,
                            ToolSectionRef { section: &tool.sections[0], patch_buf: &tool.patch_buf, start_fp: tool.fps[0].0.as_ref() },
                            initial_state,
                            baselines_cache,
                            records_cache,
                        )
                        .await?;
                    per_cp.push(ForcedCpAction::ForcedRecovery {
                        cp_idx,
                        start: forced_start_from_sim(&full_start),
                        reapply: initial_state.clone(),
                        promoted_tool_file: Some(tool.path.clone()),
                    });
                    sim_above = Some(full_start);
                    expected_end_fp_from_above = None;
                } else {
                    let first_sec = &tool.sections[0];
                    let first_start_fp = tool.fps[0].0.as_ref();
                    let (start_resolved, next_sim, next_exp_fp) = if first_sec.old_path.is_none() {
                        (ForcedStartResolved::Absent, Some(SimState::Absent), None)
                    } else if first_sec.new_path.is_none() {
                        let st = simulate::reverse_apply_section(first_sec, &tool.patch_buf, &SimState::Absent, &Fingerprint::Absent, first_start_fp).ok()?;
                        (forced_start_from_sim(&st), Some(st), None)
                    } else if let Some(Fingerprint::Present { sha256, size, mode }) = first_start_fp {
                        let resolved_mode = (*mode)
                            .or(match initial_state {
                                SimState::File { mode, .. } => Some(*mode),
                                SimState::Absent => None,
                            })
                            .unwrap_or(0o644);
                        (
                            ForcedStartResolved::DigestOnly { sha256: sha256.clone(), size: *size, mode: resolved_mode },
                            None,
                            Some(Fingerprint::Present { sha256: sha256.clone(), size: *size, mode: Some(resolved_mode) }),
                        )
                    } else {
                        return None;
                    };
                    per_cp.push(ForcedCpAction::ForcedRecovery {
                        cp_idx,
                        start: start_resolved,
                        reapply: initial_state.clone(),
                        promoted_tool_file: Some(tool.path.clone()),
                    });
                    sim_above = next_sim;
                    expected_end_fp_from_above = next_exp_fp;
                }
            } else {
                let exp_fp = expected_end_fp_from_above.as_ref()?;
                let newest_end_fp = &tool.fps[tool.fps.len() - 1].1;
                if !fingerprints_match_chain(newest_end_fp, exp_fp) {
                    return None;
                }
                per_cp.push(ForcedCpAction::KeepToolFile);
                if is_oldest {
                    let full_start = self
                        .resolve_tool_section_start_state(
                            owner,
                            ToolSectionRef { section: &tool.sections[0], patch_buf: &tool.patch_buf, start_fp: tool.fps[0].0.as_ref() },
                            initial_state,
                            baselines_cache,
                            records_cache,
                        )
                        .await?;
                    sim_above = Some(full_start);
                    expected_end_fp_from_above = None;
                } else {
                    let first_sec = &tool.sections[0];
                    let first_start_fp = tool.fps[0].0.as_ref();
                    if first_sec.old_path.is_none() {
                        sim_above = Some(SimState::Absent);
                        expected_end_fp_from_above = None;
                    } else if first_sec.new_path.is_none() {
                        let st = simulate::reverse_apply_section(first_sec, &tool.patch_buf, &SimState::Absent, &Fingerprint::Absent, first_start_fp).ok()?;
                        sim_above = Some(st);
                        expected_end_fp_from_above = None;
                    } else {
                        expected_end_fp_from_above = Some(first_start_fp?.clone());
                    }
                }
            }
        }

        let desired = sim_above?;
        Some(ForcedPathPlan { desired, per_cp })
    }

    async fn publish_forced_recovery_blobs(
        self: &Arc<Self>,
        op_dir: &std::path::Path,
        updates: &[ForcedRecoveryUpdate],
    ) -> Result<(Vec<ForcedRecoveryRecordPatch>, Vec<RecoveryBlobPin>), String> {
        use mixdog_core_api::turn_review::RecoveryPathState;

        let mut patches = Vec::with_capacity(updates.len());
        let mut pins = Vec::new();

        let publish_op_blob = |sha256: String, size: u64, blob: String, rel: String| {
            let this = self.clone();
            let op_dir = op_dir.to_path_buf();
            async move {
                let dst = recovery_blob_path(this.store.root(), &sha256);
                if let Ok(Some(existing)) = this.disk.read(&dst).await
                    && existing.len() as u64 == size
                    && sha256_hex(&existing) == sha256
                {
                    return Ok(RecoveryBlobPin::acquire(&this, sha256));
                }
                let src = blobs_dir(&op_dir).join(&blob);
                let bytes = match this.disk.read(&src).await {
                    Ok(Some(b)) if b.len() as u64 == size && sha256_hex(&b) == sha256 => b,
                    _ => return Err(format!("prepared blob for {rel} is missing or corrupt")),
                };
                let pin = RecoveryBlobPin::acquire(&this, sha256.clone());
                if let Err(err) = this.write_recovery_blob_durable(&sha256, &bytes).await {
                    return Err(format!("failed to store recovery blob for {rel}: {err}"));
                }
                Ok(pin)
            }
        };

        for u in updates {
            let (reapply_blob, reapply_absent) = match &u.reapply {
                StoredImage::Absent => (None, true),
                StoredImage::RegularFile { sha256, size, mode, blob } => {
                    let pin = publish_op_blob(sha256.clone(), *size, blob.clone(), u.rel_path.clone()).await?;
                    pins.push(pin);
                    (Some(RecoveryBlobRef { sha256: sha256.clone(), size: *size, mode: *mode }), false)
                }
            };
            let start = match &u.start {
                ForcedStartImage::Absent => RecoveryPathState::Absent,
                ForcedStartImage::RegularFile { sha256, size, mode, blob } => {
                    let blob_stored = if u.promoted_tool_file.is_some()
                        && let Some(b) = blob
                    {
                        let pin = publish_op_blob(sha256.clone(), *size, b.clone(), u.rel_path.clone()).await?;
                        pins.push(pin);
                        true
                    } else {
                        false
                    };
                    RecoveryPathState::Present { sha256: sha256.clone(), size: *size, mode: Some(*mode), git_oid: None, blob_stored }
                }
            };
            patches.push(ForcedRecoveryRecordPatch {
                rel_path: u.rel_path.clone(),
                start,
                reapply_blob,
                reapply_absent,
                promoted_tool_file: u.promoted_tool_file.clone(),
            });
        }
        Ok((patches, pins))
    }
    async fn resolve_recovery_entry(
        self: &Arc<Self>,
        cp_id: &str,
        root: &str,
        entry: &RecoveryPathEntry,
        start_aliases: &std::collections::HashMap<String, String>,
        refusals: &mut Vec<UndoToPointRefusal>,
    ) -> Option<ResolvedRecoveryEntry> {
        use mixdog_core_api::turn_review::RecoveryPathState;

        if super::recovery_fs::validate_native_rel_path(&entry.rel_path).is_err() {
            refusals.push(refusal(cp_id, Some(entry.rel_path.clone()), UndoToPointRefusalReason::UnsafeReplacement, "unsafe recovery path"));
            return None;
        }
        let safe_path = entry.rel_path.clone();

        if let Some((reason, detail)) = entry.excluded_reason_and_detail() {
            let r = recovery_excluded_refusal_reason(reason);
            let msg = if detail.is_empty() { reason.label().to_owned() } else { detail };
            refusals.push(refusal(cp_id, Some(safe_path), r, msg));
            return None;
        }

        let after = match &entry.end {
            RecoveryPathState::Absent => None,
            RecoveryPathState::Present { sha256, size, .. } => Some((sha256.clone(), *size)),
            RecoveryPathState::Excluded { reason, detail } => {
                let msg = if detail.is_empty() { reason.label().to_owned() } else { detail.clone() };
                refusals.push(refusal(cp_id, Some(safe_path), recovery_excluded_refusal_reason(*reason), msg));
                return None;
            }
        };

        let before = match &entry.start {
            RecoveryPathState::Absent => {
                if let Some(detail) = start_aliases.get(&safe_path) {
                    refusals.push(refusal(cp_id, Some(safe_path), UndoToPointRefusalReason::UnsafeReplacement, detail.clone()));
                    return None;
                }
                SimState::Absent
            }
            RecoveryPathState::Present { .. } => match self.read_recovery_entry_start_bytes(root, entry).await {
                Ok((bytes, mode, _)) => SimState::File { bytes, mode },
                Err((maybe_reason, detail)) => {
                    let r = maybe_reason.map(recovery_excluded_refusal_reason).unwrap_or(UndoToPointRefusalReason::CaptureFailed);
                    refusals.push(refusal(cp_id, Some(safe_path), r, detail));
                    return None;
                }
            },
            RecoveryPathState::Excluded { reason, detail } => {
                let msg = if detail.is_empty() { reason.label().to_owned() } else { detail.clone() };
                refusals.push(refusal(cp_id, Some(safe_path), recovery_excluded_refusal_reason(*reason), msg));
                return None;
            }
        };

        Some(ResolvedRecoveryEntry { rel_path: safe_path, before, after })
    }

    async fn write_recovery_path_states(
        self: &Arc<Self>,
        session_id: &str,
        checkpoint_id: &str,
        paths: &[String],
        target_state: &str,
        reapply_blobs: Option<&std::collections::HashMap<String, RecoveryBlobRef>>,
    ) -> std::io::Result<Option<Obj>> {
        if paths.is_empty() {
            return Ok(None);
        }
        let updates: Vec<super::recovery::RecoveryStateUpdate> = paths
            .iter()
            .map(|p| {
                let rb = reapply_blobs.and_then(|map| map.get(&exact_path_key(p)).cloned());
                (p.clone(), target_state.to_owned(), rb, None, false)
            })
            .collect();
        self.store.update_turn_change_record_obj(session_id, checkpoint_id, move |record| write_recovery_states_in_record(record, &updates)).await
    }

    /// Publish exact turn-end bytes into the durable recovery blob store for every reverted
    /// recovery path of `checkpoint_id` BEFORE `reclaim` removes `<op_dir>`, holding GC pins
    /// across the checkpoint record update so Reapply after multi-turn undo works reliably.
    async fn publish_multi_turn_reapply_blobs(
        self: &Arc<Self>,
        manifest: &UndoManifest,
        op_dir: &std::path::Path,
        checkpoint_id: &str,
        recovery_paths: &[String],
    ) -> Result<(std::collections::HashMap<String, RecoveryBlobRef>, Vec<RecoveryBlobPin>), String> {
        use mixdog_core_api::turn_review::RecoveryPathState;

        let mut published = std::collections::HashMap::new();
        let mut pins = Vec::new();
        let Some(rec_obj) = self.store.load_turn_change_record(&manifest.session_id, checkpoint_id).await else {
            return Ok((published, pins));
        };
        let Some(turn_rec) = record_turn_recovery(&rec_obj) else {
            return Ok((published, pins));
        };
        let target_keys: HashSet<String> = recovery_paths.iter().map(|p| exact_path_key(p)).collect();

        for entry in &turn_rec.paths {
            let key = exact_path_key(&entry.rel_path);
            if !target_keys.contains(&key) || entry.reapply_blob.is_some() {
                continue;
            }
            let RecoveryPathState::Present { ref sha256, size, mode, .. } = entry.end else {
                continue;
            };
            if sha256.is_empty() {
                return Err(format!("turn-end digest of {} is missing; cannot publish reapply version", entry.rel_path));
            }
            let blob_ref = RecoveryBlobRef { sha256: sha256.clone(), size, mode: mode.unwrap_or(0o644) };
            // 1. Reuse if the exact content-addressed blob is already in recovery-blobs.
            let dst_path = recovery_blob_path(self.store.root(), sha256);
            if let Ok(Some(existing)) = self.disk.read(&dst_path).await
                && existing.len() as u64 == size
                && sha256_hex(&existing) == *sha256
            {
                pins.push(RecoveryBlobPin::acquire(self, sha256.clone()));
                published.insert(key, blob_ref);
                continue;
            }

            // 2. Look up matching bytes in `<op_dir>/blobs/` (direct content-addressed lookup covers
            //    manifest initial/desired AND intermediate turn-end blobs reconstructed during prepare).
            let mut found_bytes: Option<Vec<u8>> = None;
            let direct_src = blobs_dir(op_dir).join(sha256);
            if let Ok(Some(b)) = self.disk.read(&direct_src).await
                && b.len() as u64 == size
                && sha256_hex(&b) == *sha256
            {
                found_bytes = Some(b);
            }
            if found_bytes.is_none() {
                for plan in &manifest.paths {
                    for img in [&plan.initial, &plan.desired] {
                        if let StoredImage::RegularFile { sha256: img_sha, size: img_sz, blob, .. } = img
                            && img_sha == sha256
                            && *img_sz == size
                        {
                            let src = blobs_dir(op_dir).join(blob);
                            if let Ok(Some(b)) = self.disk.read(&src).await
                                && b.len() as u64 == size
                                && sha256_hex(&b) == *sha256
                            {
                                found_bytes = Some(b);
                                break;
                            }
                        }
                    }
                    if found_bytes.is_some() {
                        break;
                    }
                }
            }

            // 3. Fallback: read from shadow `end_tree` (raw or filtered) if it matches exact end hash.
            if found_bytes.is_none() && !turn_rec.end_tree.is_empty() {
                if let Some(raw) = self.worktrees.read_shadow_blob_raw(&turn_rec.root, &turn_rec.end_tree, &entry.rel_path, size.max(1)).await
                    && raw.len() as u64 == size
                    && sha256_hex(&raw) == *sha256
                {
                    found_bytes = Some(raw);
                } else if let Some(filt) = self.worktrees.read_shadow_blob_filtered(&turn_rec.root, &turn_rec.end_tree, &entry.rel_path, size.max(1)).await
                    && filt.len() as u64 == size
                    && sha256_hex(&filt) == *sha256
                {
                    found_bytes = Some(filt);
                }
            }

            let Some(bytes) = found_bytes else {
                return Err(format!("turn-end bytes of {} were not found; cannot publish reapply version", entry.rel_path));
            };
            let pin = RecoveryBlobPin::acquire(self, sha256.clone());
            if let Err(error) = self.write_recovery_blob_durable(sha256, &bytes).await {
                return Err(format!("turn-end bytes of {} were not stored: {error}", entry.rel_path));
            }
            pins.push(pin);
            published.insert(key, blob_ref);
        }
        Ok((published, pins))
    }
    /// Acquire per-path locks in strictly sorted order to serialize undo-to-point against card
    /// Undo/Reapply on overlapping paths without deadlock.
    pub(super) async fn acquire_abs_path_locks(&self, abs_paths: &[String]) -> Vec<ChainGuard> {
        let mut keys: Vec<String> = abs_paths.iter().filter(|p| !clean(p).is_empty()).map(|p| change_path_key(&nodepath::resolve_host(&[p]))).collect();
        keys.sort();
        keys.dedup();
        let mut guards = Vec::with_capacity(keys.len());
        for key in keys {
            guards.push(self.path_locks.acquire(&key).await);
        }
        guards
    }

    async fn acquire_rel_path_locks(&self, root: &str, rel_paths: &[String]) -> Vec<ChainGuard> {
        let abs: Vec<String> = rel_paths.iter().map(|rel| nodepath::resolve_host(&[root, rel])).collect();
        self.acquire_abs_path_locks(&abs).await
    }

    fn current_undo_hooks(&self) -> Arc<UndoTestHooks> {
        #[cfg(test)]
        {
            self.undo_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
        }
        #[cfg(not(test))]
        {
            Arc::new(UndoTestHooks)
        }
    }

    async fn load_verified_manifest(&self, session_id: &str, operation_id: &str) -> Result<(UndoManifest, String, std::path::PathBuf), UndoToPointError> {
        let owner = clean(session_id).to_owned();
        let op_id = clean(operation_id).to_owned();
        if owner.is_empty() || op_id.is_empty() {
            return Err(UndoToPointError::NotFound { operation_id: op_id });
        }
        let op_dir = operation_dir(self.store.root(), &owner, &op_id);
        let path = manifest_path(&op_dir);
        let bytes = self
            .disk
            .read(&path)
            .await
            .map_err(|e| UndoToPointError::Io { detail: format!("read manifest: {e}") })?
            .ok_or_else(|| UndoToPointError::NotFound { operation_id: op_id.clone() })?;
        let (manifest, checksum) = decode_manifest(&owner, &op_id, &bytes)?;
        Ok((manifest, checksum, op_dir))
    }

    async fn verify_git_toplevel(&self, root: &str) -> Result<(), String> {
        let args = vec!["rev-parse".to_owned(), "--show-toplevel".to_owned()];
        let result = self.git.run_with(root, &args, Vec::new(), &GitOptions::timeout(APPLY_TIMEOUT)).await?;
        let top = clean(&String::from_utf8_lossy(&result.stdout)).to_owned();
        if result.code != 0 || top.is_empty() {
            return Err(format!("recorded root {root} is no longer a Git repository"));
        }
        if change_path_key(&nodepath::resolve_host(&[&top])) != change_path_key(&nodepath::resolve_host(&[root])) {
            return Err(format!("recorded root {root} is no longer the repository top level ({top})"));
        }
        Ok(())
    }

    // ── Phase 0: preview (read-only) ───────────────────────────────────────

    pub(super) async fn preview_undo_to_point(self: &Arc<Self>, request: UndoToPointPreviewRequest) -> Result<UndoToPointPreview, UndoToPointError> {
        let owner = clean(&request.session_id).to_owned();
        if owner.is_empty() {
            return Err(UndoToPointError::Refused { refusals: vec![refusal("", None, UndoToPointRefusalReason::InvalidOperation, "session_id is required")] });
        }

        let mut fp_buf: Vec<u8> = Vec::new();
        let put_str = |buf: &mut Vec<u8>, s: &str| {
            buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        };
        let put_u64 = |buf: &mut Vec<u8>, v: u64| buf.extend_from_slice(&v.to_le_bytes());
        let put_bool = |buf: &mut Vec<u8>, v: bool| buf.push(u8::from(v));

        put_str(&mut fp_buf, "undo-change-fp:v1");
        put_str(&mut fp_buf, &owner);
        put_u64(&mut fp_buf, request.checkpoints.len() as u64);

        let running_unsealed_cp: Option<String> = {
            let reg = self.reg();
            if let Some(tracker) = reg.trackers.get(&owner)
                && tracker.meta.owner_generation > 0
                && (!tracker.sealed() || tracker.freezing().is_some())
            {
                Some(clean(&tracker.meta.checkpoint_id).to_owned())
            } else {
                None
            }
        };

        struct PreviewCandidate {
            cp_idx: usize,
            file_idx: usize,
            entry: Obj,
        }

        struct PreviewRecoveryFile {
            cp_idx: usize,
            file_idx: usize,
        }

        struct PreviewCheckpointSim {
            cp_idx: usize,
            candidates: Vec<PreviewCandidate>,
            resolved_recovery: Vec<ResolvedRecoveryEntry>,
        }

        let mut whole_op_refusals: Vec<UndoToPointRefusal> = Vec::new();
        let mut excluded_refusals: Vec<UndoToPointRefusal> = Vec::new();
        let mut excluded_by_key: IndexMap<String, UndoToPointRefusal> = IndexMap::new();
        let mut path_by_key: IndexMap<String, String> = IndexMap::new();
        let mut components = PathComponents::default();
        let mut seen_cps: HashSet<String> = HashSet::new();
        let mut out_cps: Vec<UndoPreviewCheckpoint> = Vec::with_capacity(request.checkpoints.len());
        let mut sim_cps: Vec<PreviewCheckpointSim> = Vec::new();
        let mut recovery_preview_files: Vec<PreviewRecoveryFile> = Vec::new();
        let mut common_root: Option<(String, String)> = None;
        let mut rootless_cp_indices: HashSet<usize> = HashSet::new();
        let mut expected_root_identities: Vec<(String, UndoRootIdentity)> = Vec::new();
        let mut candidate_rel_paths: Vec<String> = Vec::new();
        let mut path_first_cp: IndexMap<String, String> = IndexMap::new();
        let mut not_covered_scopes: Vec<mixdog_core_api::turn_review::NotCoveredScope> = Vec::new();

        for cp in &request.checkpoints {
            let cp_id = clean(&cp.checkpoint_id).to_owned();
            put_str(&mut fp_buf, &cp_id);
            put_str(&mut fp_buf, cp.owner_session_id.as_deref().map(clean).unwrap_or(""));

            if cp_id.is_empty() {
                put_str(&mut fp_buf, "invalid");
                let r = refusal("", None, UndoToPointRefusalReason::InvalidOperation, "checkpoint_id is empty");
                out_cps.push(UndoPreviewCheckpoint {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    revision: 0,
                    status: "invalid".into(),
                    turn_reason: Some(r.reason.clone()),
                    turn_detail: Some(r.detail.clone()),
                    files: Vec::new(),
                });
                whole_op_refusals.push(r);
                continue;
            }
            if !seen_cps.insert(cp_id.clone()) {
                put_str(&mut fp_buf, "duplicate");
                let r = refusal(&cp_id, None, UndoToPointRefusalReason::InvalidOperation, "duplicate checkpoint_id in request");
                out_cps.push(UndoPreviewCheckpoint {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    revision: 0,
                    status: "duplicate".into(),
                    turn_reason: Some(r.reason.clone()),
                    turn_detail: Some(r.detail.clone()),
                    files: Vec::new(),
                });
                whole_op_refusals.push(r);
                continue;
            }
            if let Some(cp_owner) = cp.owner_session_id.as_deref().map(clean).filter(|s| !s.is_empty())
                && cp_owner != owner
            {
                put_str(&mut fp_buf, "inherited");
                put_str(&mut fp_buf, cp_owner);
                let detail = format!("checkpoint is owned by another thread ({cp_owner})");
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::InheritedCheckpoint, detail.clone()));
                out_cps.push(UndoPreviewCheckpoint {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    revision: 0,
                    status: "inherited".into(),
                    turn_reason: Some(UndoToPointRefusalReason::InheritedCheckpoint),
                    turn_detail: Some(detail),
                    files: Vec::new(),
                });
                continue;
            }
            if self.turn_changes_pending(&owner, &cp_id) {
                put_str(&mut fp_buf, "pending");
                let detail = "turn review is still running or sealing".to_owned();
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::ReviewUnsealed, detail.clone()));
                out_cps.push(UndoPreviewCheckpoint {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    revision: 0,
                    status: "pending".into(),
                    turn_reason: Some(UndoToPointRefusalReason::ReviewUnsealed),
                    turn_detail: Some(detail),
                    files: Vec::new(),
                });
                continue;
            }

            let loaded = self.store.load_turn_change_record(&owner, &cp_id).await;
            let Some(record) = self.with_unknown_change_states(&owner, loaded) else {
                if self.has_unknown_change_states(&owner, &cp_id) {
                    put_str(&mut fp_buf, "unknown");
                    let detail = "turn change record could not be saved; file changes are unknown".to_owned();
                    whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::ReviewStateUnknown, detail.clone()));
                    out_cps.push(UndoPreviewCheckpoint {
                        checkpoint_id: cp_id,
                        disposition: UndoCheckpointDisposition::NoEdits,
                        revision: 0,
                        status: "unknown".into(),
                        turn_reason: Some(UndoToPointRefusalReason::ReviewStateUnknown),
                        turn_detail: Some(detail),
                        files: Vec::new(),
                    });
                    continue;
                }
                if self.store.is_evicted_no_edit_checkpoint(&owner, &cp_id).await {
                    put_str(&mut fp_buf, "none");
                    put_u64(&mut fp_buf, 0);
                    out_cps.push(UndoPreviewCheckpoint {
                        checkpoint_id: cp_id,
                        disposition: UndoCheckpointDisposition::NoEdits,
                        revision: 0,
                        status: "none".into(),
                        turn_reason: None,
                        turn_detail: None,
                        files: Vec::new(),
                    });
                    continue;
                }
                put_str(&mut fp_buf, "missing");
                let detail = "turn change record is missing or was evicted".to_owned();
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::RecordMissingOrEvicted, detail.clone()));
                out_cps.push(UndoPreviewCheckpoint {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    revision: 0,
                    status: "missing".into(),
                    turn_reason: Some(UndoToPointRefusalReason::RecordMissingOrEvicted),
                    turn_detail: Some(detail),
                    files: Vec::new(),
                });
                continue;
            };
            if let Some(other_owner) = record_owner_mismatch(&record, &owner) {
                put_str(&mut fp_buf, "inherited");
                put_str(&mut fp_buf, &other_owner);
                let detail = format!("record belongs to another thread ({other_owner})");
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::InheritedCheckpoint, detail.clone()));
                out_cps.push(UndoPreviewCheckpoint {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    revision: revision_u64(&record),
                    status: "inherited".into(),
                    turn_reason: Some(UndoToPointRefusalReason::InheritedCheckpoint),
                    turn_detail: Some(detail),
                    files: Vec::new(),
                });
                continue;
            }

            let rev = revision_u64(&record);
            let outside_list: Vec<Obj> =
                record.get("outside").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_object().cloned()).collect()).unwrap_or_default();
            let turn_recovery: Option<TurnRecoveryRecord> = record_turn_recovery(&record);
            if let Some(ref tr) = turn_recovery {
                for &scope in &tr.not_covered_scopes {
                    if scope == mixdog_core_api::turn_review::NotCoveredScope::SharedFolderCommandChanges && !not_covered_scopes.contains(&scope) {
                        not_covered_scopes.push(scope);
                    }
                }
            }
            let rec_entries = turn_recovery.as_ref().map(|r| r.paths.as_slice()).unwrap_or(&[]);
            let has_recovery = !rec_entries.is_empty() || turn_recovery.as_ref().is_some_and(|r| r.capture_error.is_some());
            if let Some(ref id) = turn_recovery.as_ref().and_then(|r| r.root_identity.clone()) {
                expected_root_identities.push((cp_id.clone(), id.clone()));
            }
            let files: Vec<Obj> = record_files(&record).into_iter().filter(|e| !obj_true(e, "handledByRecovery")).collect();
            let rec_root = {
                let r = clean(obj_str(&record, "root"));
                if !r.is_empty() {
                    r.to_owned()
                } else if files.is_empty() && has_recovery {
                    turn_recovery.as_ref().map(|tr| clean(&tr.root).to_owned()).unwrap_or_default()
                } else {
                    String::new()
                }
            };
            let rec_kind = match clean(obj_str(&record, "kind")) {
                "" => turn_recovery.as_ref().map(|tr| tr.kind.clone()).filter(|k| !k.is_empty()).unwrap_or_else(|| "git".to_owned()),
                other => other.to_owned(),
            };
            let status = if files.is_empty() && outside_list.is_empty() && !has_recovery { "none" } else { "ready" };

            put_str(&mut fp_buf, status);
            put_u64(&mut fp_buf, rev);
            put_str(&mut fp_buf, &rec_root);
            put_str(&mut fp_buf, &rec_kind);
            put_str(&mut fp_buf, turn_recovery.as_ref().and_then(|r| r.capture_error).map(|e| e.label()).unwrap_or(""));
            put_u64(&mut fp_buf, outside_list.len() as u64);
            for entry in &outside_list {
                put_str(&mut fp_buf, obj_str(entry, "path"));
            }
            put_u64(&mut fp_buf, files.len() as u64);
            for entry in &files {
                put_str(&mut fp_buf, obj_str(entry, "path"));
                put_str(&mut fp_buf, obj_str(entry, "oldPath"));
                put_str(&mut fp_buf, file_state(entry));
                put_bool(&mut fp_buf, obj_true(entry, "patchOmitted"));
                put_bool(&mut fp_buf, obj_true(entry, "revertable"));
                put_str(&mut fp_buf, obj_str(entry, "reason"));
            }
            put_u64(&mut fp_buf, rec_entries.len() as u64);
            for entry in rec_entries {
                put_str(&mut fp_buf, &entry.rel_path);
                put_str(&mut fp_buf, &entry.state);
                put_str(&mut fp_buf, &entry.status);
            }

            let mut turn_reason = None;
            let mut turn_detail = None;
            if !rec_root.is_empty() {
                if let Some((ref existing_root, ref mut existing_kind)) = common_root {
                    if change_path_key(&nodepath::resolve_host(&[existing_root])) != change_path_key(&nodepath::resolve_host(&[&rec_root])) {
                        let detail = format!("checkpoint root {rec_root} differs from {existing_root}");
                        whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::RootMismatch, detail.clone()));
                        turn_reason = Some(UndoToPointRefusalReason::RootMismatch);
                        turn_detail = Some(detail);
                    } else if rec_kind == "git" {
                        *existing_kind = "git".to_owned();
                    }
                } else {
                    common_root = Some((rec_root.clone(), rec_kind.clone()));
                }
            }

            let mut preview_files: Vec<UndoPreviewFile> = Vec::with_capacity(files.len() + outside_list.len());
            for entry in &outside_list {
                let p = obj_str(entry, "path").to_owned();
                let old_path = {
                    let s = obj_str(entry, "oldPath");
                    if s.is_empty() { None } else { Some(s.to_owned()) }
                };
                let extra_paths = entry_extra_paths(entry);
                register_file_component(&mut components, &mut path_by_key, &p, old_path.as_deref(), &extra_paths, None);
                let detail = "edit lies outside the recorded workspace root".to_owned();
                let r = refusal(&cp_id, Some(p.clone()), UndoToPointRefusalReason::OutsideRoot, detail.clone());
                let key = record_path_key(&mut path_by_key, &p);
                excluded_by_key.entry(key).or_insert_with(|| r.clone());
                excluded_refusals.push(r);
                preview_files.push(UndoPreviewFile {
                    path: p,
                    old_path,
                    state: UndoPreviewFileState::NotRevertable,
                    reason: Some(UndoToPointRefusalReason::OutsideRoot),
                    detail: Some(detail),
                    force_restorable: false,
                });
            }

            let cp_idx = out_cps.len();
            let mut has_applied = false;
            let mut cp_candidates: Vec<PreviewCandidate> = Vec::new();
            let mut cp_resolved_recovery: Vec<ResolvedRecoveryEntry> = Vec::new();
            let mut preview_path_keys: HashSet<String> = HashSet::new();
            for entry in &files {
                let path = obj_str(entry, "path").to_owned();
                let old_path = {
                    let s = obj_str(entry, "oldPath");
                    if s.is_empty() { None } else { Some(s.to_owned()) }
                };
                let state = file_state(entry);
                if change_reason_code(entry) == Some(ChangeReasonCode::StateUnknown) {
                    let detail = obj_str(entry, "reason");
                    let detail = if detail.is_empty() { CHANGE_STATE_UNKNOWN_REASON.to_owned() } else { detail.to_owned() };
                    whole_op_refusals.push(refusal(&cp_id, Some(path.clone()), UndoToPointRefusalReason::ReviewStateUnknown, detail.clone()));
                    preview_files.push(UndoPreviewFile {
                        path,
                        old_path,
                        state: UndoPreviewFileState::NotRevertable,
                        reason: Some(UndoToPointRefusalReason::ReviewStateUnknown),
                        detail: Some(detail),
                        force_restorable: false,
                    });
                    continue;
                }
                if state == "reverted" {
                    preview_files.push(UndoPreviewFile {
                        path,
                        old_path,
                        state: UndoPreviewFileState::AlreadyReverted,
                        reason: None,
                        detail: None,
                        force_restorable: false,
                    });
                    continue;
                }
                let extra_paths = entry_extra_paths(entry);
                register_file_component(&mut components, &mut path_by_key, &path, old_path.as_deref(), &extra_paths, None);
                if is_outside_change_file(entry) || safe_change_path(&path).is_none() || old_path.as_deref().is_some_and(|p| safe_change_path(p).is_none()) {
                    let detail = obj_str(entry, "reason");
                    let detail = if detail.is_empty() { OUTSIDE_ROOT_REASON.to_owned() } else { detail.to_owned() };
                    let r = refusal(&cp_id, Some(path.clone()), UndoToPointRefusalReason::OutsideRoot, detail.clone());
                    let key = record_path_key(&mut path_by_key, &path);
                    excluded_by_key.entry(key).or_insert_with(|| r.clone());
                    excluded_refusals.push(r);
                    preview_files.push(UndoPreviewFile {
                        path,
                        old_path,
                        state: UndoPreviewFileState::NotRevertable,
                        reason: Some(UndoToPointRefusalReason::OutsideRoot),
                        detail: Some(detail),
                        force_restorable: false,
                    });
                    continue;
                }
                if obj_true(entry, "patchOmitted") || !obj_true(entry, "revertable") {
                    let reason_text = obj_str(entry, "reason");
                    let unknown_rename = entry_has_unknown_rename_endpoint(entry, &path, old_path.as_deref(), &extra_paths);
                    let reason_kind = if unknown_rename {
                        UndoToPointRefusalReason::ReviewStateUnknown
                    } else {
                        match change_reason_code(entry) {
                            Some(ChangeReasonCode::StateUnknown) => UndoToPointRefusalReason::ReviewStateUnknown,
                            Some(ChangeReasonCode::OutsideRoot) => UndoToPointRefusalReason::OutsideRoot,
                            _ => UndoToPointRefusalReason::ContentOmitted,
                        }
                    };
                    let detail = if unknown_rename {
                        "omitted rename patch is missing its source path".to_owned()
                    } else if reason_text.is_empty() {
                        "binary/oversized or unrevertable content was omitted".to_owned()
                    } else {
                        reason_text.to_owned()
                    };
                    let r = refusal(&cp_id, Some(path.clone()), reason_kind.clone(), detail.clone());
                    if reason_kind == UndoToPointRefusalReason::ReviewStateUnknown {
                        whole_op_refusals.push(r);
                    } else {
                        let key = record_path_key(&mut path_by_key, &path);
                        excluded_by_key.entry(key).or_insert_with(|| r.clone());
                        excluded_refusals.push(r);
                    }
                    preview_files.push(UndoPreviewFile {
                        path,
                        old_path,
                        state: UndoPreviewFileState::NotRevertable,
                        reason: Some(reason_kind),
                        detail: Some(detail),
                        force_restorable: false,
                    });
                    continue;
                }
                let Some(patch_buf) = change_patch_buffer(entry).filter(|b| !b.is_empty()) else {
                    let unknown_rename = entry_has_unknown_rename_endpoint(entry, &path, old_path.as_deref(), &extra_paths);
                    let (reason_kind, detail) = if unknown_rename {
                        (UndoToPointRefusalReason::ReviewStateUnknown, "omitted rename patch is missing its source path".to_owned())
                    } else {
                        (UndoToPointRefusalReason::ContentOmitted, "no replayable patch was recorded".to_owned())
                    };
                    let r = refusal(&cp_id, Some(path.clone()), reason_kind.clone(), detail.clone());
                    if reason_kind == UndoToPointRefusalReason::ReviewStateUnknown {
                        whole_op_refusals.push(r);
                    } else {
                        let key = record_path_key(&mut path_by_key, &path);
                        excluded_by_key.entry(key).or_insert_with(|| r.clone());
                        excluded_refusals.push(r);
                    }
                    preview_files.push(UndoPreviewFile {
                        path,
                        old_path,
                        state: UndoPreviewFileState::NotRevertable,
                        reason: Some(reason_kind),
                        detail: Some(detail),
                        force_restorable: false,
                    });
                    continue;
                };
                let sections = match assert_patch_matches_file(entry, &patch_buf) {
                    Ok(s) => s,
                    Err(e) => {
                        let r = refusal(&cp_id, Some(path.clone()), UndoToPointRefusalReason::PatchMismatch, e.message.clone());
                        let key = record_path_key(&mut path_by_key, &path);
                        excluded_by_key.entry(key).or_insert_with(|| r.clone());
                        excluded_refusals.push(r);
                        preview_files.push(UndoPreviewFile {
                            path,
                            old_path,
                            state: UndoPreviewFileState::NotRevertable,
                            reason: Some(UndoToPointRefusalReason::PatchMismatch),
                            detail: Some(e.message),
                            force_restorable: false,
                        });
                        continue;
                    }
                };
                register_file_component(&mut components, &mut path_by_key, &path, old_path.as_deref(), &extra_paths, Some(&sections));
                if section_fingerprints(entry, sections.len()).is_none() {
                    let detail = "sealed end-image fingerprint is absent; cannot prove file was not edited elsewhere".to_owned();
                    let r = refusal(&cp_id, Some(path.clone()), UndoToPointRefusalReason::MissingEndFingerprint, detail.clone());
                    let key = record_path_key(&mut path_by_key, &path);
                    excluded_by_key.entry(key).or_insert_with(|| r.clone());
                    excluded_refusals.push(r);
                    preview_files.push(UndoPreviewFile {
                        path,
                        old_path,
                        state: UndoPreviewFileState::NotRevertable,
                        reason: Some(UndoToPointRefusalReason::MissingEndFingerprint),
                        detail: Some(detail),
                        force_restorable: false,
                    });
                    continue;
                }

                has_applied = true;
                let file_idx = preview_files.len();
                preview_path_keys.insert(exact_path_key(&path));
                preview_files.push(UndoPreviewFile {
                    path,
                    old_path,
                    state: UndoPreviewFileState::Revertable,
                    reason: None,
                    detail: None,
                    force_restorable: false,
                });
                cp_candidates.push(PreviewCandidate { cp_idx, file_idx, entry: entry.clone() });
            }

            // Resolve snapshot-diff recovery entries attached to this checkpoint.
            if let Some(ref tr) = turn_recovery {
                if let Some(cap_err) = tr.capture_error {
                    let detail = cap_err.label().to_owned();
                    whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::ReviewStateUnknown, detail.clone()));
                    turn_reason.get_or_insert(UndoToPointRefusalReason::ReviewStateUnknown);
                    turn_detail.get_or_insert(detail);
                }
                let unverified: Vec<String> = tr.paths.iter().filter(|p| p.state == "applied" && !p.no_start_case_alias).map(|p| p.rel_path.clone()).collect();
                let start_aliases = self.start_case_alias_refusals(&tr.root, &tr.baseline_tree, &unverified).await;
                for entry in &tr.paths {
                    if entry.state == "reverted" {
                        if preview_path_keys.insert(exact_path_key(&entry.rel_path)) {
                            preview_files.push(UndoPreviewFile {
                                path: entry.rel_path.clone(),
                                old_path: None,
                                state: UndoPreviewFileState::AlreadyReverted,
                                reason: None,
                                detail: None,
                                force_restorable: false,
                            });
                        }
                        continue;
                    }
                    if entry.state != "applied" {
                        continue;
                    }
                    let rec_key = record_path_key(&mut path_by_key, &entry.rel_path);
                    components.add(rec_key);
                    let mut entry_refusals = Vec::new();
                    if let Some(resolved) = self.resolve_recovery_entry(&cp_id, &tr.root, entry, &start_aliases, &mut entry_refusals).await {
                        let key = record_path_key(&mut path_by_key, &resolved.rel_path);
                        if preview_path_keys.insert(key.clone()) {
                            let file_idx = preview_files.len();
                            preview_files.push(UndoPreviewFile {
                                path: resolved.rel_path.clone(),
                                old_path: None,
                                state: UndoPreviewFileState::Revertable,
                                reason: None,
                                detail: None,
                                force_restorable: false,
                            });
                            recovery_preview_files.push(PreviewRecoveryFile { cp_idx, file_idx });
                        }
                        has_applied = true;
                        cp_resolved_recovery.push(resolved);
                    } else {
                        for r in entry_refusals {
                            let p = r.path.clone().unwrap_or_else(|| entry.rel_path.clone());
                            let key = record_path_key(&mut path_by_key, &p);
                            excluded_by_key.entry(key.clone()).or_insert_with(|| r.clone());
                            if preview_path_keys.insert(key) {
                                preview_files.push(UndoPreviewFile {
                                    path: p,
                                    old_path: None,
                                    state: UndoPreviewFileState::NotRevertable,
                                    reason: Some(r.reason.clone()),
                                    detail: Some(r.detail.clone()),
                                    force_restorable: false,
                                });
                            }
                            excluded_refusals.push(r);
                        }
                    }
                }
            }

            if rec_root.is_empty() {
                rootless_cp_indices.insert(cp_idx);
            }
            if !cp_candidates.is_empty() || !cp_resolved_recovery.is_empty() {
                sim_cps.push(PreviewCheckpointSim { cp_idx, candidates: cp_candidates, resolved_recovery: cp_resolved_recovery });
            }

            let disposition = if files.is_empty() && outside_list.is_empty() && !has_recovery {
                UndoCheckpointDisposition::NoEdits
            } else if has_applied {
                UndoCheckpointDisposition::Revert
            } else {
                UndoCheckpointDisposition::AlreadyReverted
            };

            out_cps.push(UndoPreviewCheckpoint {
                checkpoint_id: cp_id,
                disposition,
                revision: rev,
                status: status.into(),
                turn_reason,
                turn_detail,
                files: preview_files,
            });
        }

        if let Some(running_cp) = running_unsealed_cp
            && !seen_cps.contains(&running_cp)
        {
            put_str(&mut fp_buf, "running-unsealed");
            put_str(&mut fp_buf, &running_cp);
            whole_op_refusals.push(refusal(running_cp, None, UndoToPointRefusalReason::ReviewUnsealed, "session has a running or sealing turn"));
        }

        // Propagate pre-simulation exclusions across coupled rename/multi-turn components so excluded
        // paths are never inspected on disk or partially reversed in another turn.
        components.expand_excluded(&mut excluded_by_key, &path_by_key);
        let pre_excluded: HashSet<String> = excluded_by_key.keys().cloned().collect();
        for sim_cp in &mut sim_cps {
            sim_cp.candidates.retain(|c| !file_entry_is_excluded(&c.entry, &pre_excluded));
            sim_cp.resolved_recovery.retain(|rf| !pre_excluded.contains(&exact_path_key(&rf.rel_path)));
        }

        // Simulate reverse patches and recovery points against live disk (strictly read-only).
        let has_rootless_sim_work =
            sim_cps.iter().any(|cp| (!cp.candidates.is_empty() || !cp.resolved_recovery.is_empty()) && rootless_cp_indices.contains(&cp.cp_idx));
        let has_sim_work = sim_cps.iter().any(|cp| !cp.candidates.is_empty() || !cp.resolved_recovery.is_empty());
        let mut force_restorable_keys: HashSet<String> = HashSet::new();
        if has_sim_work {
            let expected_for_check = expected_root_identities.clone();
            let root_check: Result<UndoRootIdentity, (UndoToPointRefusalReason, String)> = match (common_root, has_rootless_sim_work) {
                (None, _) | (_, true) => Err((UndoToPointRefusalReason::RootUnavailable, "no recorded workspace root".into())),
                (Some((root_raw, root_kind)), false) => {
                    let git_err = if root_kind == "git" { self.verify_git_toplevel(&root_raw).await.err() } else { None };
                    if let Some(detail) = git_err {
                        Err((UndoToPointRefusalReason::RootUnavailable, detail))
                    } else {
                        let r = root_raw.clone();
                        let k = root_kind.clone();
                        match self
                            .run_read_job(move || -> Result<UndoRootIdentity, (UndoToPointRefusalReason, String)> {
                                let id = fs_ops::capture_root_identity(&r, &k).map_err(fs_check_error_refusal)?;
                                for (_cp_id, expected) in &expected_for_check {
                                    if let Err(detail) = fs_ops::verify_root_identity(expected) {
                                        return Err((UndoToPointRefusalReason::RootMismatch, format!("workspace root substituted: {detail}")));
                                    }
                                    if expected.volume != id.volume || expected.file_id != id.file_id {
                                        return Err((
                                            UndoToPointRefusalReason::RootMismatch,
                                            format!(
                                                "workspace root substituted: expected ({}, {}), got ({}, {})",
                                                expected.volume, expected.file_id, id.volume, id.file_id
                                            ),
                                        ));
                                    }
                                }
                                Ok(id)
                            })
                            .await
                        {
                            Ok(Ok(id)) => Ok(id),
                            Ok(Err(err)) => Err(err),
                            Err(e) => Err((UndoToPointRefusalReason::RootUnavailable, e.to_string())),
                        }
                    }
                }
            };

            match root_check {
                Err((reason, detail)) => {
                    whole_op_refusals.push(refusal("", None, reason.clone(), detail.clone()));
                    for sim_cp in &sim_cps {
                        for cand in &sim_cp.candidates {
                            let f = &mut out_cps[cand.cp_idx].files[cand.file_idx];
                            f.state = UndoPreviewFileState::NotRevertable;
                            f.reason = Some(reason.clone());
                            f.detail = Some(detail.clone());
                        }
                    }
                    for rpf in &recovery_preview_files {
                        let f = &mut out_cps[rpf.cp_idx].files[rpf.file_idx];
                        if f.state == UndoPreviewFileState::Revertable {
                            f.state = UndoPreviewFileState::NotRevertable;
                            f.reason = Some(reason.clone());
                            f.detail = Some(detail.clone());
                        }
                    }
                }
                Ok(root_identity) => {
                    for sim_cp in &sim_cps {
                        let cp_id = &out_cps[sim_cp.cp_idx].checkpoint_id;
                        for cand in &sim_cp.candidates {
                            let p = obj_str(&cand.entry, "path");
                            if !p.is_empty() {
                                candidate_rel_paths.push(p.to_owned());
                                path_first_cp.entry(exact_path_key(p)).or_insert_with(|| cp_id.clone());
                            }
                            let old = obj_str(&cand.entry, "oldPath");
                            if !old.is_empty() {
                                candidate_rel_paths.push(old.to_owned());
                                path_first_cp.entry(exact_path_key(old)).or_insert_with(|| cp_id.clone());
                            }
                        }
                        for rf in &sim_cp.resolved_recovery {
                            let key = exact_path_key(&rf.rel_path);
                            candidate_rel_paths.push(rf.rel_path.clone());
                            path_first_cp.entry(key).or_insert_with(|| cp_id.clone());
                        }
                    }

                    let mut unique_paths: IndexMap<String, String> = IndexMap::new();
                    for rel in &candidate_rel_paths {
                        unique_paths.entry(exact_path_key(rel)).or_insert_with(|| rel.clone());
                    }
                    let paths_to_inspect: Vec<(String, String)> = unique_paths.into_iter().collect();
                    let root_id_for_inspect = root_identity.clone();
                    let inspected: IndexMap<String, (String, Result<WorkspaceInspect, FsCheckError>)> = self
                        .run_read_job(move || {
                            let mut map = IndexMap::new();
                            for (key, rel) in paths_to_inspect {
                                let res = fs_ops::inspect_path(&root_id_for_inspect, &rel);
                                map.insert(key, (rel, res));
                            }
                            map
                        })
                        .await
                        .map_err(|e| UndoToPointError::Io { detail: format!("inspect workspace: {e}") })?;

                    let mut initial_map: IndexMap<String, (String, SimState)> = IndexMap::new();
                    for (key, (rel, res)) in inspected {
                        match res {
                            Ok(WorkspaceInspect::Absent) => {
                                initial_map.insert(key, (rel, SimState::Absent));
                            }
                            Ok(WorkspaceInspect::RegularFile { bytes, mode, .. }) => {
                                initial_map.insert(key, (rel, SimState::File { bytes, mode }));
                            }
                            Ok(WorkspaceInspect::Unsafe(detail)) => {
                                let cp_ref = path_first_cp.get(&key).cloned().unwrap_or_default();
                                let r = refusal(cp_ref, Some(rel), UndoToPointRefusalReason::UnsafeReplacement, detail);
                                excluded_by_key.entry(key).or_insert_with(|| r.clone());
                                excluded_refusals.push(r);
                            }
                            Err(FsCheckError::UnsafePath(detail)) => {
                                let cp_ref = path_first_cp.get(&key).cloned().unwrap_or_default();
                                let r = refusal(cp_ref, Some(rel), UndoToPointRefusalReason::UnsafeReplacement, detail);
                                excluded_by_key.entry(key).or_insert_with(|| r.clone());
                                excluded_refusals.push(r);
                            }
                            Err(err) => {
                                let cp_ref = path_first_cp.get(&key).cloned().unwrap_or_default();
                                let (reason, detail) = fs_check_error_refusal(err);
                                let r = refusal(cp_ref, Some(rel), reason, detail);
                                excluded_by_key.entry(key).or_insert_with(|| r.clone());
                                whole_op_refusals.push(r);
                            }
                        }
                    }

                    components.expand_excluded(&mut excluded_by_key, &path_by_key);
                    let empty_unsafe_reasons: IndexMap<String, (UndoToPointRefusalReason, String)> = IndexMap::new();

                    // Re-run in-memory simulation after any component fails so coupled multi-turn or
                    // rename paths are excluded whole rather than left in an intermediate state.
                    loop {
                        let excluded_key_set: HashSet<String> = excluded_by_key.keys().cloned().collect();
                        let mut simulated: IndexMap<String, (String, SimState)> = initial_map.clone();
                        let mut newly_excluded: Vec<(String, UndoToPointRefusal)> = Vec::new();
                        for sim_cp in &sim_cps {
                            let cp_id = out_cps[sim_cp.cp_idx].checkpoint_id.clone();
                            let file_entries: Vec<(usize, usize, &Obj)> = sim_cp
                                .candidates
                                .iter()
                                .filter(|c| !file_entry_is_excluded(&c.entry, &excluded_key_set))
                                .map(|c| (c.cp_idx, c.file_idx, &c.entry))
                                .collect();
                            let recovery_entries: Vec<&ResolvedRecoveryEntry> =
                                sim_cp.resolved_recovery.iter().filter(|rf| !excluded_key_set.contains(&exact_path_key(&rf.rel_path))).collect();
                            let (local_refusals, updates, rp_refusals) = reverse_cp_files_and_recovery_interleaved(
                                &cp_id,
                                &file_entries,
                                &recovery_entries,
                                &empty_unsafe_reasons,
                                &excluded_key_set,
                                &mut simulated,
                                None,
                            );
                            for r in local_refusals {
                                if let Some(ref p) = r.path {
                                    newly_excluded.push((exact_path_key(p), r));
                                } else {
                                    excluded_refusals.push(r);
                                }
                            }
                            for (ci, fi, reason, detail) in updates {
                                let f = &out_cps[ci].files[fi];
                                let k = exact_path_key(&f.path);
                                newly_excluded.push((k, refusal(&cp_id, Some(f.path.clone()), reason, detail)));
                            }
                            for (path_key, r) in rp_refusals {
                                newly_excluded.push((path_key, r));
                            }
                        }
                        if newly_excluded.is_empty() {
                            break;
                        }
                        let prev_len = excluded_by_key.len();
                        for (k, r) in newly_excluded {
                            if !excluded_by_key.contains_key(&k) {
                                excluded_refusals.push(r.clone());
                                excluded_by_key.insert(k, r);
                            }
                        }
                        components.expand_excluded(&mut excluded_by_key, &path_by_key);
                        if excluded_by_key.len() == prev_len {
                            break;
                        }
                    }

                    // User-deleted (`SimState::Absent`) files lose nothing by being restored and
                    // revert by default without requiring a force flag; hand-edited (`SimState::File`)
                    // single-path components stay opt-in (`force_restorable: true`), including while
                    // a running turn is still unsealed (prepare re-validates after stopping/sealing).
                    if !excluded_by_key.is_empty() {
                        let can_offer_force = whole_op_refusals.iter().all(|r| r.reason == UndoToPointRefusalReason::ReviewUnsealed);
                        let groups = components.component_groups(excluded_by_key.keys().cloned());
                        let mut baselines_cache = None;
                        let mut records_cache = None;
                        let mut auto_restorable_absent_keys: Vec<String> = Vec::new();
                        for (_, comp_keys) in groups {
                            if comp_keys.len() != 1 {
                                continue;
                            }
                            let key = &comp_keys[0];
                            if excluded_by_key.get(key).is_none_or(|r| r.reason != UndoToPointRefusalReason::FileModifiedSinceTurn) {
                                continue;
                            }
                            let Some((_, init_state)) = initial_map.get(key) else {
                                continue;
                            };
                            let is_user_deleted = matches!(init_state, SimState::Absent);
                            if !is_user_deleted && !can_offer_force {
                                continue;
                            }
                            let mut touched: Vec<(usize, Option<&ResolvedRecoveryEntry>, Option<&Obj>)> = Vec::new();
                            for sim_cp in &sim_cps {
                                let rec = sim_cp.resolved_recovery.iter().find(|rf| exact_path_key(&rf.rel_path) == *key);
                                let tool = sim_cp.candidates.iter().find(|c| exact_path_key(obj_str(&c.entry, "path")) == *key).map(|c| &c.entry);
                                if rec.is_some() || tool.is_some() {
                                    touched.push((sim_cp.cp_idx, rec, tool));
                                }
                            }
                            if self.resolve_forced_single_path(&owner, key, init_state, &touched, &mut baselines_cache, &mut records_cache).await.is_some() {
                                if is_user_deleted {
                                    auto_restorable_absent_keys.push(key.clone());
                                } else {
                                    force_restorable_keys.insert(key.clone());
                                }
                            }
                        }
                        for key in auto_restorable_absent_keys {
                            excluded_by_key.shift_remove(&key);
                            excluded_refusals.retain(|r| r.path.as_deref().is_none_or(|p| exact_path_key(p) != key));
                        }
                    }
                }
            }
        } else if !expected_root_identities.is_empty() {
            let expected_for_check = expected_root_identities;
            let mismatch = self
                .run_read_job(move || {
                    for (cp_id, expected) in &expected_for_check {
                        if let Err(detail) = fs_ops::verify_root_identity(expected) {
                            return Some((cp_id.clone(), format!("workspace root substituted: {detail}")));
                        }
                    }
                    None
                })
                .await
                .map_err(|e| UndoToPointError::Io { detail: format!("verify workspace root: {e}") })?;
            if let Some((cp_id, detail)) = mismatch {
                whole_op_refusals.push(refusal(cp_id, None, UndoToPointRefusalReason::RootMismatch, detail));
            }
        }

        // Apply final component exclusions to every preview file and checkpoint disposition.
        for cp in &mut out_cps {
            for f in &mut cp.files {
                if f.state != UndoPreviewFileState::Revertable {
                    continue;
                }
                let path_key = exact_path_key(&f.path);
                let hit = excluded_by_key.get(&path_key).or_else(|| f.old_path.as_deref().and_then(|o| excluded_by_key.get(&exact_path_key(o))));
                if let Some(r) = hit {
                    f.state = UndoPreviewFileState::NotRevertable;
                    f.reason = Some(r.reason.clone());
                    f.detail = Some(r.detail.clone());
                    f.force_restorable = force_restorable_keys.contains(&path_key);
                }
            }
            if cp.disposition == UndoCheckpointDisposition::Revert && !cp.files.iter().any(|f| f.state == UndoPreviewFileState::Revertable) {
                cp.disposition = UndoCheckpointDisposition::AlreadyReverted;
            }
        }

        let mut refusals = whole_op_refusals;
        refusals.extend(excluded_refusals);

        let has_file_changes = out_cps.iter().any(|cp| !cp.files.is_empty());
        let has_revertable_files = out_cps.iter().any(|cp| cp.files.iter().any(|f| f.state == UndoPreviewFileState::Revertable));
        if !not_covered_scopes.is_empty() {
            put_str(&mut fp_buf, "not_covered");
            for scope in &not_covered_scopes {
                put_str(&mut fp_buf, scope.description());
            }
        }

        Ok(UndoToPointPreview {
            change_fingerprint: sha256_hex(&fp_buf),
            checkpoints: out_cps,
            has_file_changes,
            has_revertable_files,
            refusals,
            not_covered_scopes,
        })
    }

    // ── Phase 1: prepare ───────────────────────────────────────────────────

    pub(super) async fn prepare_undo_to_point(self: &Arc<Self>, request: UndoToPointPrepareRequest) -> Result<UndoPrepared, UndoToPointError> {
        let op_id = clean(&request.operation_id).to_owned();
        let owner = clean(&request.session_id).to_owned();
        if op_id.is_empty() || owner.is_empty() {
            return Err(UndoToPointError::Refused {
                refusals: vec![refusal("", None, UndoToPointRefusalReason::InvalidOperation, "operation_id and session_id are required")],
            });
        }
        if request.checkpoints.is_empty() {
            return Err(UndoToPointError::Refused {
                refusals: vec![refusal("", None, UndoToPointRefusalReason::InvalidOperation, "at least one checkpoint is required")],
            });
        }

        let inner = self.clone();
        let owner_for_lock = owner.clone();
        self.serialize_mutation(&owner_for_lock, async move { inner.prepare_undo_to_point_locked(op_id, owner, request).await }).await
    }

    async fn prepare_undo_to_point_locked(
        self: &Arc<Self>,
        op_id: String,
        owner: String,
        request: UndoToPointPrepareRequest,
    ) -> Result<UndoPrepared, UndoToPointError> {
        let op_dir = operation_dir(self.store.root(), &owner, &op_id);
        if self.disk.stat(&manifest_path(&op_dir)).await.ok().flatten().is_some() {
            return Err(UndoToPointError::Refused {
                refusals: vec![refusal("", None, UndoToPointRefusalReason::InvalidOperation, format!("operation {op_id} is already prepared"))],
            });
        }

        let mut whole_op_refusals: Vec<UndoToPointRefusal> = Vec::new();
        let mut excluded_refusals: Vec<UndoToPointRefusal> = Vec::new();
        let mut excluded_by_key: IndexMap<String, UndoToPointRefusal> = IndexMap::new();
        let mut path_by_key: IndexMap<String, String> = IndexMap::new();
        let mut components = PathComponents::default();
        let mut seen_cps: HashSet<String> = HashSet::new();
        let mut parsed_cps: Vec<PreparedCheckpointRaw> = Vec::new();
        let mut common_root: Option<(String, String)> = None; // (root_str, kind)
        let mut rootless_revert_cp: Option<String> = None;
        let mut expected_root_identities: Vec<(String, UndoRootIdentity)> = Vec::new();
        let mut candidate_rel_paths: Vec<String> = Vec::new();
        let mut path_first_cp: IndexMap<String, String> = IndexMap::new();
        let mut not_covered_scopes: Vec<mixdog_core_api::turn_review::NotCoveredScope> = Vec::new();

        // Check whether a live unsealed turn is still running on this session.
        let running_unsealed_cp: Option<String> = {
            let reg = self.reg();
            if let Some(tracker) = reg.trackers.get(&owner)
                && tracker.meta.owner_generation > 0
                && (!tracker.sealed() || tracker.freezing().is_some())
            {
                Some(clean(&tracker.meta.checkpoint_id).to_owned())
            } else {
                None
            }
        };

        for cp in &request.checkpoints {
            let cp_id = clean(&cp.checkpoint_id).to_owned();
            if cp_id.is_empty() {
                whole_op_refusals.push(refusal("", None, UndoToPointRefusalReason::InvalidOperation, "checkpoint_id is empty"));
                continue;
            }
            if !seen_cps.insert(cp_id.clone()) {
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::InvalidOperation, "duplicate checkpoint_id in request"));
                continue;
            }
            if let Some(cp_owner) = cp.owner_session_id.as_deref().map(clean).filter(|s| !s.is_empty())
                && cp_owner != owner
            {
                whole_op_refusals.push(refusal(
                    &cp_id,
                    None,
                    UndoToPointRefusalReason::InheritedCheckpoint,
                    format!("checkpoint is owned by another thread ({cp_owner})"),
                ));
                continue;
            }
            if self.turn_changes_pending(&owner, &cp_id) {
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::ReviewUnsealed, "turn review is still running or sealing"));
                continue;
            }
            let loaded = self.store.load_turn_change_record(&owner, &cp_id).await;
            let Some(record) = self.with_unknown_change_states(&owner, loaded) else {
                if self.has_unknown_change_states(&owner, &cp_id) {
                    whole_op_refusals.push(refusal(
                        &cp_id,
                        None,
                        UndoToPointRefusalReason::ReviewStateUnknown,
                        "turn change record could not be saved; file changes are unknown",
                    ));
                    continue;
                }
                if self.store.is_evicted_no_edit_checkpoint(&owner, &cp_id).await {
                    parsed_cps.push(PreparedCheckpointRaw {
                        checkpoint_id: cp_id,
                        disposition: UndoCheckpointDisposition::NoEdits,
                        initial_revision: 0,
                        file_transitions: Vec::new(),
                        applied_files: Vec::new(),
                        recovery_paths: Vec::new(),
                        resolved_recovery_entries: Vec::new(),
                        forced_recovery: Vec::new(),
                    });
                    continue;
                }
                whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::RecordMissingOrEvicted, "turn change record is missing or was evicted"));
                continue;
            };
            if let Some(other_owner) = record_owner_mismatch(&record, &owner) {
                whole_op_refusals.push(refusal(
                    &cp_id,
                    None,
                    UndoToPointRefusalReason::InheritedCheckpoint,
                    format!("record belongs to another thread ({other_owner})"),
                ));
                continue;
            }

            // Outside-root edits cannot be reversed safely; exclude individually.
            let outside_list: Vec<Obj> =
                record.get("outside").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_object().cloned()).collect()).unwrap_or_default();
            for entry in &outside_list {
                let p = obj_str(entry, "path").to_owned();
                let old_path = {
                    let s = obj_str(entry, "oldPath");
                    if s.is_empty() { None } else { Some(s.to_owned()) }
                };
                let extra_paths = entry_extra_paths(entry);
                register_file_component(&mut components, &mut path_by_key, &p, old_path.as_deref(), &extra_paths, None);
                let r = refusal(&cp_id, Some(p.clone()), UndoToPointRefusalReason::OutsideRoot, "edit lies outside the recorded workspace root");
                let key = record_path_key(&mut path_by_key, &p);
                excluded_by_key.entry(key).or_insert_with(|| r.clone());
                excluded_refusals.push(r);
            }

            let turn_recovery: Option<TurnRecoveryRecord> = record_turn_recovery(&record);
            if let Some(ref tr) = turn_recovery {
                for &scope in &tr.not_covered_scopes {
                    if scope == mixdog_core_api::turn_review::NotCoveredScope::SharedFolderCommandChanges && !not_covered_scopes.contains(&scope) {
                        not_covered_scopes.push(scope);
                    }
                }
            }
            let has_recovery = turn_recovery.as_ref().is_some_and(|r| !r.paths.is_empty() || r.capture_error.is_some());
            if let Some(ref id) = turn_recovery.as_ref().and_then(|r| r.root_identity.clone()) {
                expected_root_identities.push((cp_id.clone(), id.clone()));
            }
            let files: Vec<Obj> = record_files(&record).into_iter().filter(|e| !obj_true(e, "handledByRecovery")).collect();
            let rec_root = {
                let r = clean(obj_str(&record, "root"));
                if !r.is_empty() {
                    r.to_owned()
                } else if files.is_empty() && has_recovery {
                    turn_recovery.as_ref().map(|tr| clean(&tr.root).to_owned()).unwrap_or_default()
                } else {
                    String::new()
                }
            };
            let rec_kind = match clean(obj_str(&record, "kind")) {
                "" => turn_recovery.as_ref().map(|tr| tr.kind.clone()).filter(|k| !k.is_empty()).unwrap_or_else(|| "git".to_owned()),
                other => other.to_owned(),
            };
            if !rec_root.is_empty() {
                if let Some((ref existing_root, ref mut existing_kind)) = common_root {
                    if change_path_key(&nodepath::resolve_host(&[existing_root])) != change_path_key(&nodepath::resolve_host(&[&rec_root])) {
                        whole_op_refusals.push(refusal(
                            &cp_id,
                            None,
                            UndoToPointRefusalReason::RootMismatch,
                            format!("checkpoint root {rec_root} differs from {existing_root}"),
                        ));
                    } else if rec_kind == "git" {
                        *existing_kind = "git".to_owned();
                    }
                } else {
                    common_root = Some((rec_root.clone(), rec_kind.clone()));
                }
            }

            if files.is_empty() && outside_list.is_empty() && !has_recovery {
                parsed_cps.push(PreparedCheckpointRaw {
                    checkpoint_id: cp_id,
                    disposition: UndoCheckpointDisposition::NoEdits,
                    initial_revision: revision_u64(&record),
                    file_transitions: Vec::new(),
                    applied_files: Vec::new(),
                    recovery_paths: Vec::new(),
                    resolved_recovery_entries: Vec::new(),
                    forced_recovery: Vec::new(),
                });
                continue;
            }

            let mut file_transitions = Vec::new();
            let mut applied_files = Vec::new();
            for entry in &files {
                let path = obj_str(entry, "path").to_owned();
                let old_path = {
                    let s = obj_str(entry, "oldPath");
                    if s.is_empty() { None } else { Some(s.to_owned()) }
                };
                let state = file_state(entry);
                if change_reason_code(entry) == Some(ChangeReasonCode::StateUnknown) {
                    let detail = obj_str(entry, "reason");
                    whole_op_refusals.push(refusal(
                        &cp_id,
                        Some(path.clone()),
                        UndoToPointRefusalReason::ReviewStateUnknown,
                        if detail.is_empty() { CHANGE_STATE_UNKNOWN_REASON } else { detail },
                    ));
                    continue;
                }
                if state == "reverted" {
                    file_transitions.push(FileStateTransition { path, old_path, initial_state: "reverted".into(), desired_state: "reverted".into() });
                    continue;
                }

                let extra_paths = entry_extra_paths(entry);
                register_file_component(&mut components, &mut path_by_key, &path, old_path.as_deref(), &extra_paths, None);

                // Applied file: exclude individually when outside root, omitted/unrevertable, or missing fingerprints.
                if is_outside_change_file(entry) || safe_change_path(&path).is_none() || old_path.as_deref().is_some_and(|p| safe_change_path(p).is_none()) {
                    let detail = obj_str(entry, "reason");
                    let r = refusal(
                        &cp_id,
                        Some(path.clone()),
                        UndoToPointRefusalReason::OutsideRoot,
                        if detail.is_empty() { OUTSIDE_ROOT_REASON } else { detail },
                    );
                    let key = record_path_key(&mut path_by_key, &path);
                    excluded_by_key.entry(key).or_insert_with(|| r.clone());
                    excluded_refusals.push(r);
                    continue;
                }
                if obj_true(entry, "patchOmitted") || !obj_true(entry, "revertable") {
                    let reason_text = obj_str(entry, "reason");
                    let unknown_rename = entry_has_unknown_rename_endpoint(entry, &path, old_path.as_deref(), &extra_paths);
                    let reason_kind = if unknown_rename {
                        UndoToPointRefusalReason::ReviewStateUnknown
                    } else {
                        match change_reason_code(entry) {
                            Some(ChangeReasonCode::StateUnknown) => UndoToPointRefusalReason::ReviewStateUnknown,
                            Some(ChangeReasonCode::OutsideRoot) => UndoToPointRefusalReason::OutsideRoot,
                            _ => UndoToPointRefusalReason::ContentOmitted,
                        }
                    };
                    let detail = if unknown_rename {
                        "omitted rename patch is missing its source path"
                    } else if reason_text.is_empty() {
                        "binary/oversized or unrevertable content was omitted"
                    } else {
                        reason_text
                    };
                    let r = refusal(&cp_id, Some(path.clone()), reason_kind.clone(), detail);
                    if reason_kind == UndoToPointRefusalReason::ReviewStateUnknown {
                        whole_op_refusals.push(r);
                    } else {
                        let key = record_path_key(&mut path_by_key, &path);
                        excluded_by_key.entry(key).or_insert_with(|| r.clone());
                        excluded_refusals.push(r);
                    }
                    continue;
                }
                let Some(patch_buf) = change_patch_buffer(entry).filter(|b| !b.is_empty()) else {
                    let unknown_rename = entry_has_unknown_rename_endpoint(entry, &path, old_path.as_deref(), &extra_paths);
                    let (reason_kind, detail) = if unknown_rename {
                        (UndoToPointRefusalReason::ReviewStateUnknown, "omitted rename patch is missing its source path")
                    } else {
                        (UndoToPointRefusalReason::ContentOmitted, "no replayable patch was recorded")
                    };
                    let r = refusal(&cp_id, Some(path.clone()), reason_kind.clone(), detail);
                    if reason_kind == UndoToPointRefusalReason::ReviewStateUnknown {
                        whole_op_refusals.push(r);
                    } else {
                        let key = record_path_key(&mut path_by_key, &path);
                        excluded_by_key.entry(key).or_insert_with(|| r.clone());
                        excluded_refusals.push(r);
                    }
                    continue;
                };
                let sections = match assert_patch_matches_file(entry, &patch_buf) {
                    Ok(s) => s,
                    Err(e) => {
                        let r = refusal(&cp_id, Some(path.clone()), UndoToPointRefusalReason::PatchMismatch, e.message);
                        let key = record_path_key(&mut path_by_key, &path);
                        excluded_by_key.entry(key).or_insert_with(|| r.clone());
                        excluded_refusals.push(r);
                        continue;
                    }
                };
                register_file_component(&mut components, &mut path_by_key, &path, old_path.as_deref(), &extra_paths, Some(&sections));
                if section_fingerprints(entry, sections.len()).is_none() {
                    let r = refusal(
                        &cp_id,
                        Some(path.clone()),
                        UndoToPointRefusalReason::MissingEndFingerprint,
                        "sealed end-image fingerprint is absent; cannot prove file was not edited elsewhere",
                    );
                    let key = record_path_key(&mut path_by_key, &path);
                    excluded_by_key.entry(key).or_insert_with(|| r.clone());
                    excluded_refusals.push(r);
                    continue;
                }

                file_transitions.push(FileStateTransition { path, old_path, initial_state: "applied".into(), desired_state: "reverted".into() });
                applied_files.push(entry.clone());
            }

            let mut recovery_paths = Vec::new();
            let mut resolved_recovery_entries = Vec::new();
            if let Some(ref tr) = turn_recovery {
                if let Some(cap_err) = tr.capture_error {
                    whole_op_refusals.push(refusal(&cp_id, None, UndoToPointRefusalReason::ReviewStateUnknown, cap_err.label()));
                }
                let unverified: Vec<String> = tr.paths.iter().filter(|p| p.state == "applied" && !p.no_start_case_alias).map(|p| p.rel_path.clone()).collect();
                let start_aliases = self.start_case_alias_refusals(&tr.root, &tr.baseline_tree, &unverified).await;
                for entry in &tr.paths {
                    if entry.state != "applied" {
                        continue;
                    }
                    let rec_key = record_path_key(&mut path_by_key, &entry.rel_path);
                    components.add(rec_key);
                    let mut entry_refusals = Vec::new();
                    if let Some(resolved) = self.resolve_recovery_entry(&cp_id, &tr.root, entry, &start_aliases, &mut entry_refusals).await {
                        record_path_key(&mut path_by_key, &resolved.rel_path);
                        recovery_paths.push(resolved.rel_path.clone());
                        resolved_recovery_entries.push(resolved);
                    } else {
                        for r in entry_refusals {
                            let p = r.path.clone().unwrap_or_else(|| entry.rel_path.clone());
                            let key = record_path_key(&mut path_by_key, &p);
                            excluded_by_key.entry(key).or_insert_with(|| r.clone());
                            excluded_refusals.push(r);
                        }
                    }
                }
            }

            let disposition = if applied_files.is_empty() && recovery_paths.is_empty() {
                UndoCheckpointDisposition::AlreadyReverted
            } else {
                UndoCheckpointDisposition::Revert
            };
            if disposition == UndoCheckpointDisposition::Revert && rec_root.is_empty() && rootless_revert_cp.is_none() {
                rootless_revert_cp = Some(cp_id.clone());
            }
            parsed_cps.push(PreparedCheckpointRaw {
                checkpoint_id: cp_id,
                disposition,
                initial_revision: revision_u64(&record),
                file_transitions,
                applied_files,
                recovery_paths,
                resolved_recovery_entries,
                forced_recovery: Vec::new(),
            });
        }

        if let Some(running_cp) = running_unsealed_cp
            && !seen_cps.contains(&running_cp)
        {
            whole_op_refusals.push(refusal(running_cp, None, UndoToPointRefusalReason::ReviewUnsealed, "session has a running or sealing turn"));
        }

        if !whole_op_refusals.is_empty() {
            return Err(UndoToPointError::Refused { refusals: whole_op_refusals });
        }

        // Resolve workspace root: never guess from request.worktree_root when no record carries a root.
        let (root_raw, root_kind) = match (common_root, rootless_revert_cp) {
            (Some(pair), None) => pair,
            (Some(_), Some(cp_id)) => {
                whole_op_refusals.push(refusal(cp_id, None, UndoToPointRefusalReason::RootUnavailable, "no recorded workspace root"));
                return Err(UndoToPointError::Refused { refusals: whole_op_refusals });
            }
            (None, _) => {
                let all_noop = parsed_cps.iter().all(|cp| cp.disposition != UndoCheckpointDisposition::Revert)
                    && excluded_by_key.is_empty()
                    && excluded_refusals.is_empty();
                if all_noop {
                    return Ok(UndoPrepared {
                        operation_id: op_id,
                        session_id: owner,
                        root: UndoRootIdentity { canonical_path: String::new(), volume: 0, file_id: 0, kind: String::new() },
                        manifest_sha256: String::new(),
                        affected_paths: Vec::new(),
                        checkpoints: parsed_cps
                            .into_iter()
                            .map(|cp| UndoPreparedCheckpoint {
                                checkpoint_id: cp.checkpoint_id,
                                disposition: cp.disposition,
                                initial_revision: cp.initial_revision,
                                reverted_paths: Vec::new(),
                            })
                            .collect(),
                        excluded: Vec::new(),
                        not_covered_scopes,
                        forced_paths: Vec::new(),
                    });
                }
                whole_op_refusals.push(refusal("", None, UndoToPointRefusalReason::RootUnavailable, "no recorded workspace root"));
                return Err(UndoToPointError::Refused { refusals: whole_op_refusals });
            }
        };

        if root_kind == "git"
            && let Err(detail) = self.verify_git_toplevel(&root_raw).await
        {
            whole_op_refusals.push(refusal("", None, UndoToPointRefusalReason::RootUnavailable, detail));
        }

        // Capture OS root identity, verify every sealed recovery root identity, and probe filesystem safety (read-only).
        let root_for_job = root_raw.clone();
        let kind_for_job = root_kind.clone();
        let expected_for_job = expected_root_identities;
        let root_check: Result<(UndoRootIdentity, Vec<UndoToPointRefusal>), FsCheckError> = self
            .run_read_job(move || {
                let id = fs_ops::capture_root_identity(&root_for_job, &kind_for_job)?;
                let mut mismatches = Vec::new();
                for (cp_id, expected) in &expected_for_job {
                    if let Err(detail) = fs_ops::verify_root_identity(expected) {
                        mismatches.push(refusal(cp_id.clone(), None, UndoToPointRefusalReason::RootMismatch, format!("workspace root substituted: {detail}")));
                    } else if expected.volume != id.volume || expected.file_id != id.file_id {
                        mismatches.push(refusal(
                            cp_id.clone(),
                            None,
                            UndoToPointRefusalReason::RootMismatch,
                            format!("workspace root substituted: expected ({}, {}), got ({}, {})", expected.volume, expected.file_id, id.volume, id.file_id),
                        ));
                    }
                }
                Ok((id, mismatches))
            })
            .await
            .map_err(|e| UndoToPointError::Io { detail: format!("capture root identity: {e}") })?;

        let root_identity = match root_check {
            Ok((id, mismatches)) => {
                whole_op_refusals.extend(mismatches);
                id
            }
            Err(err) => {
                let (reason, detail) = fs_check_error_refusal(err);
                whole_op_refusals.push(refusal("", None, reason, detail));
                return Err(UndoToPointError::Refused { refusals: whole_op_refusals });
            }
        };

        if !whole_op_refusals.is_empty() {
            return Err(UndoToPointError::Refused { refusals: whole_op_refusals });
        }

        // Propagate pre-simulation exclusions across coupled rename/multi-turn components before inspecting disk.
        components.expand_excluded(&mut excluded_by_key, &path_by_key);
        let pre_excluded: HashSet<String> = excluded_by_key.keys().cloned().collect();
        for cp in &parsed_cps {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            for entry in &cp.applied_files {
                if file_entry_is_excluded(entry, &pre_excluded) {
                    continue;
                }
                let p = obj_str(entry, "path");
                if !p.is_empty() {
                    candidate_rel_paths.push(p.to_owned());
                    path_first_cp.entry(exact_path_key(p)).or_insert_with(|| cp.checkpoint_id.clone());
                }
                let old = obj_str(entry, "oldPath");
                if !old.is_empty() {
                    candidate_rel_paths.push(old.to_owned());
                    path_first_cp.entry(exact_path_key(old)).or_insert_with(|| cp.checkpoint_id.clone());
                }
            }
            for rf in &cp.resolved_recovery_entries {
                let key = exact_path_key(&rf.rel_path);
                if pre_excluded.contains(&key) {
                    continue;
                }
                candidate_rel_paths.push(rf.rel_path.clone());
                path_first_cp.entry(key).or_insert_with(|| cp.checkpoint_id.clone());
            }
        }

        // Serialize against concurrent card Undo/Reapply on the same paths while snapshotting workspace files.
        let _path_guards = self.acquire_rel_path_locks(&root_identity.canonical_path, &candidate_rel_paths).await;

        // Deduplicate all candidate workspace paths and inspect them read-only in one lane job.
        let mut unique_paths: IndexMap<String, String> = IndexMap::new();
        for rel in &candidate_rel_paths {
            let key = exact_path_key(rel);
            unique_paths.entry(key).or_insert_with(|| rel.clone());
        }
        let paths_to_inspect: Vec<(String, String)> = unique_paths.into_iter().collect();
        let root_id_for_inspect = root_identity.clone();
        let inspected: IndexMap<String, (String, Result<WorkspaceInspect, FsCheckError>)> = self
            .run_read_job(move || {
                let mut map = IndexMap::new();
                for (key, rel) in paths_to_inspect {
                    let res = fs_ops::inspect_path(&root_id_for_inspect, &rel);
                    map.insert(key, (rel, res));
                }
                map
            })
            .await
            .map_err(|e| UndoToPointError::Io { detail: format!("inspect workspace: {e}") })?;

        let mut initial_map: IndexMap<String, (String, SimState)> = IndexMap::new();
        for (key, (rel, res)) in inspected {
            match res {
                Ok(WorkspaceInspect::Absent) => {
                    initial_map.insert(key, (rel, SimState::Absent));
                }
                Ok(WorkspaceInspect::RegularFile { bytes, mode, .. }) => {
                    initial_map.insert(key, (rel, SimState::File { bytes, mode }));
                }
                Ok(WorkspaceInspect::Unsafe(detail)) => {
                    let cp_ref = path_first_cp.get(&key).cloned().unwrap_or_default();
                    let r = refusal(cp_ref, Some(rel), UndoToPointRefusalReason::UnsafeReplacement, detail);
                    excluded_by_key.entry(key).or_insert_with(|| r.clone());
                    excluded_refusals.push(r);
                }
                Err(FsCheckError::UnsafePath(detail)) => {
                    let cp_ref = path_first_cp.get(&key).cloned().unwrap_or_default();
                    let r = refusal(cp_ref, Some(rel), UndoToPointRefusalReason::UnsafeReplacement, detail);
                    excluded_by_key.entry(key).or_insert_with(|| r.clone());
                    excluded_refusals.push(r);
                }
                Err(err) => {
                    let cp_ref = path_first_cp.get(&key).cloned().unwrap_or_default();
                    let (reason, detail) = fs_check_error_refusal(err);
                    whole_op_refusals.push(refusal(cp_ref, Some(rel), reason, detail));
                }
            }
        }

        if !whole_op_refusals.is_empty() {
            return Err(UndoToPointError::Refused { refusals: whole_op_refusals });
        }

        components.expand_excluded(&mut excluded_by_key, &path_by_key);

        // Simulate every reverse patch and recovery entry in private memory (newest turn first; newest section first),
        // re-running from `initial_map` if any path fails so coupled multi-turn/rename components stay untouched.
        let empty_unsafe_reasons: IndexMap<String, (UndoToPointRefusalReason, String)> = IndexMap::new();
        let mut simulated: IndexMap<String, (String, SimState)>;
        let mut final_reapply_blobs: IndexMap<String, Vec<u8>>;
        loop {
            let excluded_key_set: HashSet<String> = excluded_by_key.keys().cloned().collect();
            simulated = initial_map.clone();
            final_reapply_blobs = IndexMap::new();
            let mut newly_excluded: Vec<(String, UndoToPointRefusal)> = Vec::new();
            for cp in &parsed_cps {
                if cp.disposition != UndoCheckpointDisposition::Revert {
                    continue;
                }
                let file_entries: Vec<(usize, usize, &Obj)> =
                    cp.applied_files.iter().enumerate().filter(|(_, e)| !file_entry_is_excluded(e, &excluded_key_set)).map(|(i, e)| (0, i, e)).collect();
                let recovery_entries: Vec<&ResolvedRecoveryEntry> =
                    cp.resolved_recovery_entries.iter().filter(|rf| !excluded_key_set.contains(&exact_path_key(&rf.rel_path))).collect();
                let (local_refusals, _, rp_refusals) = reverse_cp_files_and_recovery_interleaved(
                    &cp.checkpoint_id,
                    &file_entries,
                    &recovery_entries,
                    &empty_unsafe_reasons,
                    &excluded_key_set,
                    &mut simulated,
                    Some(&mut final_reapply_blobs),
                );
                for r in local_refusals {
                    if let Some(ref p) = r.path {
                        newly_excluded.push((exact_path_key(p), r));
                    } else {
                        excluded_refusals.push(r);
                    }
                }
                for (path_key, r) in rp_refusals {
                    newly_excluded.push((path_key, r));
                }
            }
            if newly_excluded.is_empty() {
                break;
            }
            let prev_len = excluded_by_key.len();
            for (k, r) in newly_excluded {
                if !excluded_by_key.contains_key(&k) {
                    excluded_refusals.push(r.clone());
                    excluded_by_key.insert(k, r);
                }
            }
            components.expand_excluded(&mut excluded_by_key, &path_by_key);
            if excluded_by_key.len() == prev_len {
                break;
            }
        }

        // Restore user-deleted (`SimState::Absent`) files by default without a force flag, and
        // honor explicit opt-in force-restore for hand-edited (`SimState::File`) files while
        // keeping pre-undo state recoverable for rollback and reapply.
        let mut forced_plans: Vec<(String, String, ForcedPathPlan, bool)> = Vec::new();
        if !excluded_by_key.is_empty() {
            let requested_force_keys: HashSet<String> = request.force_paths.iter().map(|p| normalize_force_path_key(p)).collect();
            let groups = components.component_groups(excluded_by_key.keys().cloned());
            let mut baselines_cache = None;
            let mut records_cache = None;
            for (_, comp_keys) in groups {
                if comp_keys.len() != 1 {
                    continue;
                }
                let key = &comp_keys[0];
                if excluded_by_key.get(key).is_none_or(|r| r.reason != UndoToPointRefusalReason::FileModifiedSinceTurn) {
                    continue;
                }
                let Some((rel_path, init_state)) = initial_map.get(key) else {
                    continue;
                };
                let is_user_deleted = matches!(init_state, SimState::Absent);
                if !is_user_deleted && !request.force_all_modified && !requested_force_keys.contains(key) {
                    continue;
                }
                let mut touched: Vec<(usize, Option<&ResolvedRecoveryEntry>, Option<&Obj>)> = Vec::new();
                for (cp_idx, cp) in parsed_cps.iter().enumerate() {
                    if cp.disposition != UndoCheckpointDisposition::Revert {
                        continue;
                    }
                    let rec = cp.resolved_recovery_entries.iter().find(|rf| exact_path_key(&rf.rel_path) == *key);
                    let tool = cp.applied_files.iter().find(|e| exact_path_key(obj_str(e, "path")) == *key);
                    if rec.is_some() || tool.is_some() {
                        touched.push((cp_idx, rec, tool));
                    }
                }
                if let Some(plan) = self.resolve_forced_single_path(&owner, key, init_state, &touched, &mut baselines_cache, &mut records_cache).await {
                    forced_plans.push((key.clone(), rel_path.clone(), plan, !is_user_deleted));
                }
            }
        }

        let mut forced_recovery_keys_by_cp: IndexMap<usize, HashSet<String>> = IndexMap::new();
        let mut forced_hand_edited_keys: HashSet<String> = HashSet::new();
        let mut forced_blobs_to_write: IndexMap<String, Vec<u8>> = IndexMap::new();
        for (key, rel_path, plan, is_hand_edited) in forced_plans {
            if is_hand_edited {
                forced_hand_edited_keys.insert(key.clone());
            }
            excluded_by_key.shift_remove(&key);
            excluded_refusals.retain(|r| r.path.as_deref().is_none_or(|p| exact_path_key(p) != key));
            simulated.insert(key.clone(), (rel_path.clone(), plan.desired));
            for action in plan.per_cp {
                match action {
                    ForcedCpAction::KeepToolFile => {}
                    ForcedCpAction::ForcedRecovery { cp_idx, start, reapply, promoted_tool_file } => {
                        let start_img = match start {
                            ForcedStartResolved::Absent => ForcedStartImage::Absent,
                            ForcedStartResolved::Full { bytes, mode } => {
                                let digest = sha256_hex(&bytes);
                                let size = bytes.len() as u64;
                                let blob = if promoted_tool_file.is_some() {
                                    forced_blobs_to_write.entry(digest.clone()).or_insert(bytes);
                                    Some(digest.clone())
                                } else {
                                    None
                                };
                                ForcedStartImage::RegularFile { sha256: digest, size, mode, blob }
                            }
                            ForcedStartResolved::DigestOnly { sha256, size, mode } => ForcedStartImage::RegularFile { sha256, size, mode, blob: None },
                        };
                        let reapply_img = match reapply {
                            SimState::Absent => StoredImage::Absent,
                            SimState::File { bytes, mode } => {
                                let digest = sha256_hex(&bytes);
                                let size = bytes.len() as u64;
                                forced_blobs_to_write.entry(digest.clone()).or_insert(bytes);
                                StoredImage::RegularFile { sha256: digest.clone(), size, mode, blob: digest }
                            }
                        };
                        forced_recovery_keys_by_cp.entry(cp_idx).or_default().insert(key.clone());
                        parsed_cps[cp_idx].forced_recovery.push(ForcedRecoveryUpdate {
                            rel_path: rel_path.clone(),
                            start: start_img,
                            reapply: reapply_img,
                            promoted_tool_file,
                        });
                        parsed_cps[cp_idx].disposition = UndoCheckpointDisposition::Revert;
                    }
                }
            }
        }

        let excluded_key_set: HashSet<String> = excluded_by_key.keys().cloned().collect();
        for (cp_idx, cp) in parsed_cps.iter_mut().enumerate() {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            let forced_keys = forced_recovery_keys_by_cp.get(&cp_idx);
            let is_forced_on_cp = |k: &str| forced_keys.is_some_and(|s| s.contains(k));
            cp.applied_files.retain(|e| !file_entry_is_excluded(e, &excluded_key_set) && !is_forced_on_cp(&exact_path_key(obj_str(e, "path"))));
            cp.file_transitions.retain(|t| {
                if t.initial_state == "reverted" {
                    return true;
                }
                let p_key = exact_path_key(&t.path);
                let p_excl = excluded_key_set.contains(&p_key) || is_forced_on_cp(&p_key);
                let old_excl = t.old_path.as_deref().is_some_and(|o| excluded_key_set.contains(&exact_path_key(o)));
                !p_excl && !old_excl
            });
            cp.resolved_recovery_entries.retain(|rf| {
                let k = exact_path_key(&rf.rel_path);
                !excluded_key_set.contains(&k) && !is_forced_on_cp(&k)
            });
            cp.recovery_paths.retain(|rp| {
                let k = exact_path_key(rp);
                !excluded_key_set.contains(&k) && !is_forced_on_cp(&k)
            });
            if cp.applied_files.is_empty() && cp.recovery_paths.is_empty() && cp.forced_recovery.is_empty() {
                cp.disposition = UndoCheckpointDisposition::AlreadyReverted;
            }
        }

        let mut prepared_excluded: Vec<UndoToPointRefusal> = excluded_by_key
            .iter()
            .map(|(k, r)| {
                let mut entry = r.clone();
                if entry.path.is_none()
                    && let Some(p) = path_by_key.get(k)
                {
                    entry.path = Some(p.clone());
                }
                entry
            })
            .collect();
        for r in &excluded_refusals {
            if r.path.is_none() && !prepared_excluded.contains(r) {
                prepared_excluded.push(r.clone());
            }
        }

        let has_revertable_work = parsed_cps.iter().any(|cp| cp.disposition == UndoCheckpointDisposition::Revert);
        if !has_revertable_work && !prepared_excluded.is_empty() {
            return Err(UndoToPointError::Refused { refusals: prepared_excluded });
        }

        // Build per-path initial/desired images + deduplicated content blobs (including
        // intermediate turn-end blobs reconstructed during simulation for multi-turn Reapply).
        let mut blobs_to_write: IndexMap<String, Vec<u8>> = forced_blobs_to_write;
        for cp in &parsed_cps {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            for rf in &cp.resolved_recovery_entries {
                if let Some((ref sha, _)) = rf.after
                    && let Some(bytes) = final_reapply_blobs.get(sha)
                {
                    blobs_to_write.entry(sha.clone()).or_insert_with(|| bytes.clone());
                }
            }
        }
        let mut to_stored = |state: &SimState| -> StoredImage {
            match state {
                SimState::Absent => StoredImage::Absent,
                SimState::File { bytes, mode } => {
                    let digest = sha256_hex(bytes);
                    blobs_to_write.entry(digest.clone()).or_insert_with(|| bytes.clone());
                    StoredImage::RegularFile { sha256: digest.clone(), size: bytes.len() as u64, mode: *mode, blob: digest }
                }
            }
        };

        // Collect directories explicitly created by the reverted turns so undo only prunes
        // directories that those turns created (never pre-existing directories).
        let mut created_dir_keys: HashSet<String> = HashSet::new();
        for cp in &parsed_cps {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            for entry in &cp.applied_files {
                if let Some(dirs) = entry.get("createdDirs").and_then(Value::as_array) {
                    for dir in dirs.iter().filter_map(Value::as_str) {
                        if let Some(safe) = safe_change_path(dir) {
                            created_dir_keys.insert(exact_path_key(&safe));
                        }
                    }
                }
            }
        }
        let removable_for = |rel: &str, desired: &StoredImage| -> Vec<String> {
            if !matches!(desired, StoredImage::Absent) || created_dir_keys.is_empty() {
                return Vec::new();
            }
            let mut out = Vec::new();
            let mut cur = rel;
            while let Some((parent, _)) = cur.rsplit_once('/') {
                if parent.is_empty() {
                    break;
                }
                if created_dir_keys.contains(&exact_path_key(parent)) {
                    out.push(parent.to_owned());
                }
                cur = parent;
            }
            out
        };

        let mut path_plans: Vec<PathPlan> = Vec::new();
        for (key, (rel, init_state)) in &initial_map {
            if excluded_key_set.contains(key) {
                continue;
            }
            let des_state = simulated.get(key).map_or(&SimState::Absent, |(_, s)| s);
            let initial = to_stored(init_state);
            let desired = to_stored(des_state);
            let removable_ancestors = removable_for(rel, &desired);
            path_plans.push(PathPlan { rel_path: rel.clone(), slot_id: slot_id_for(&op_id, rel), initial, desired, removable_ancestors });
        }
        // Any path added to `simulated` that wasn't in `initial_map` (defensive).
        for (key, (rel, des_state)) in &simulated {
            if initial_map.contains_key(key) || excluded_key_set.contains(key) {
                continue;
            }
            let initial = StoredImage::Absent;
            let desired = to_stored(des_state);
            let removable_ancestors = removable_for(rel, &desired);
            path_plans.push(PathPlan { rel_path: rel.clone(), slot_id: slot_id_for(&op_id, rel), initial, desired, removable_ancestors });
        }
        // Order: removals first, modifications second, creations third, no-ops last.
        path_plans.sort_by(|a, b| path_sort_rank(a).cmp(&path_sort_rank(b)).then_with(|| a.rel_path.cmp(&b.rel_path)));

        let checkpoint_plans: Vec<CheckpointPlan> = parsed_cps
            .iter()
            .map(|cp| CheckpointPlan {
                checkpoint_id: cp.checkpoint_id.clone(),
                disposition: cp.disposition.clone(),
                initial_revision: cp.initial_revision,
                files: cp.file_transitions.clone(),
                recovery_paths: cp.recovery_paths.clone(),
                forced_recovery: cp.forced_recovery.clone(),
            })
            .collect();

        let manifest = UndoManifest {
            version: MANIFEST_VERSION,
            operation_id: op_id.clone(),
            op_tag: operation_tag(&op_id),
            session_id: owner.clone(),
            root: root_identity.clone(),
            paths: path_plans.clone(),
            checkpoints: checkpoint_plans.clone(),
        };
        let (manifest_bytes, manifest_sha256) = encode_manifest(&manifest)?;

        // Durably flush all blobs, directory entries, and checksummed manifest under operation storage.
        let store_root = self.store.root().to_path_buf();
        let op_dir_write = op_dir.clone();
        self.run_write_job(None, move || -> Result<(), UndoToPointError> {
            let ops_dir = ops_root(&store_root);
            let blobs = blobs_dir(&op_dir_write);
            let ev_dir = evidence_dir(&op_dir_write);
            create_dir_durable(&ops_dir)?;
            create_dir_durable(&op_dir_write)?;
            create_dir_durable(&blobs)?;
            create_dir_durable(&ev_dir)?;
            for (digest, bytes) in &blobs_to_write {
                fs_ops::write_blob_durable(&op_dir_write, digest, bytes).map_err(|e| UndoToPointError::Io { detail: format!("write blob {digest}: {e}") })?;
            }
            fs_ops::sync_dir(&blobs).map_err(|e| UndoToPointError::Io { detail: format!("sync blobs dir: {e}") })?;
            fs_ops::sync_dir(&ev_dir).map_err(|e| UndoToPointError::Io { detail: format!("sync evidence dir: {e}") })?;
            fs_ops::write_durable_atomic(&manifest_path(&op_dir_write), &manifest_bytes)
                .map_err(|e| UndoToPointError::Io { detail: format!("write manifest: {e}") })?;
            fs_ops::sync_dir(&op_dir_write).map_err(|e| UndoToPointError::Io { detail: format!("sync op dir: {e}") })?;
            fs_ops::sync_dir(&ops_dir).map_err(|e| UndoToPointError::Io { detail: format!("sync ops root: {e}") })?;
            Ok(())
        })
        .await??;

        let prepared_checkpoints = checkpoint_plans
            .into_iter()
            .map(|cp| {
                // Reverting a rename also changes what is at the path the file was renamed from.
                let mut reverted_paths: Vec<String> = Vec::new();
                for f in cp.files.iter().filter(|f| f.initial_state == "applied" && f.desired_state == "reverted") {
                    for path in std::iter::once(&f.path).chain(f.old_path.as_ref().filter(|old| !old.is_empty())) {
                        if !reverted_paths.iter().any(|p| exact_path_key(p) == exact_path_key(path)) {
                            reverted_paths.push(path.clone());
                        }
                    }
                }
                for rp in &cp.recovery_paths {
                    if !reverted_paths.iter().any(|p| exact_path_key(p) == exact_path_key(rp)) {
                        reverted_paths.push(rp.clone());
                    }
                }
                for fr in &cp.forced_recovery {
                    if !reverted_paths.iter().any(|p| exact_path_key(p) == exact_path_key(&fr.rel_path)) {
                        reverted_paths.push(fr.rel_path.clone());
                    }
                }
                UndoPreparedCheckpoint { reverted_paths, checkpoint_id: cp.checkpoint_id, disposition: cp.disposition, initial_revision: cp.initial_revision }
            })
            .collect();

        let affected_paths: Vec<String> = path_plans.into_iter().filter(|p| !p.is_noop()).map(|p| p.rel_path).collect();
        let forced_paths: Vec<String> = affected_paths.iter().filter(|p| forced_hand_edited_keys.contains(&exact_path_key(p))).cloned().collect();

        Ok(UndoPrepared {
            operation_id: op_id,
            session_id: owner,
            root: root_identity,
            manifest_sha256,
            affected_paths,
            checkpoints: prepared_checkpoints,
            excluded: prepared_excluded,
            not_covered_scopes,
            forced_paths,
        })
    }

    // ── Phase 4a: classify (read-only) ─────────────────────────────────────

    pub(super) async fn classify_undo_to_point(&self, session_id: &str, operation_id: &str) -> Result<UndoClassification, UndoToPointError> {
        let (manifest, _checksum, op_dir) = self.load_verified_manifest(session_id, operation_id).await?;
        let root_check_manifest = manifest.clone();
        let op_dir_check = op_dir.clone();
        let (root_matches, root_detail, paths) = self
            .run_read_job(move || -> Result<(bool, Option<String>, Vec<UndoClassifiedPath>), UndoToPointError> {
                if let Err(detail) = fs_ops::verify_root_identity(&root_check_manifest.root) {
                    return Ok((false, Some(detail), Vec::new()));
                }
                let mut out = Vec::with_capacity(root_check_manifest.paths.len());
                for plan in &root_check_manifest.paths {
                    let class = fs_ops::classify_path_on_disk(&root_check_manifest.root, &op_dir_check, &root_check_manifest.op_tag, plan)?;
                    out.push(UndoClassifiedPath { path: plan.rel_path.clone(), class });
                }
                Ok((true, None, out))
            })
            .await??;

        let mut checkpoints = Vec::with_capacity(manifest.checkpoints.len());
        for cp in &manifest.checkpoints {
            let state = self.classify_checkpoint_review_state(&manifest.session_id, cp).await;
            checkpoints.push(UndoClassifiedCheckpoint { checkpoint_id: cp.checkpoint_id.clone(), disposition: cp.disposition.clone(), state });
        }

        Ok(UndoClassification { operation_id: manifest.operation_id, session_id: manifest.session_id, root_matches, root_detail, paths, checkpoints })
    }

    async fn classify_checkpoint_review_state(&self, session_id: &str, cp: &CheckpointPlan) -> UndoReviewStateClass {
        if cp.disposition != UndoCheckpointDisposition::Revert {
            return UndoReviewStateClass::NoOp;
        }
        let Some(record) = self.store.load_turn_change_record(session_id, &cp.checkpoint_id).await else {
            return UndoReviewStateClass::RecordEvicted;
        };
        let files = record_files(&record);
        let mut applied_count = 0usize;
        let mut reverted_count = 0usize;
        for tr in &cp.files {
            if tr.initial_state != "applied" || tr.desired_state != "reverted" {
                continue;
            }
            let key = exact_path_key(&tr.path);
            let cur = files.iter().find(|f| exact_path_key(obj_str(f, "path")) == key).map(file_state);
            match cur {
                Some("reverted") => reverted_count += 1,
                Some("applied") => applied_count += 1,
                _ => {}
            }
        }
        let tr_opt = record_turn_recovery(&record);
        if let Some(ref tr) = tr_opt {
            for rel in &cp.recovery_paths {
                let key = exact_path_key(rel);
                match tr.paths.iter().find(|p| exact_path_key(&p.rel_path) == key).map(|p| p.state.as_str()) {
                    Some("reverted") => reverted_count += 1,
                    Some("applied") => applied_count += 1,
                    _ => {}
                }
            }
        }
        for fr in &cp.forced_recovery {
            let rec_key = exact_path_key(&fr.rel_path);
            let rec_state = tr_opt.as_ref().and_then(|tr| tr.paths.iter().find(|p| exact_path_key(&p.rel_path) == rec_key)).map(|p| p.state.as_str());
            if let Some(ref tool_path) = fr.promoted_tool_file {
                let file_key = exact_path_key(tool_path);
                let file_st = files.iter().find(|f| exact_path_key(obj_str(f, "path")) == file_key).map(file_state);
                match (rec_state, file_st) {
                    (Some("reverted"), Some("reverted")) => reverted_count += 1,
                    (None, Some("applied")) | (Some("applied"), Some("applied")) => applied_count += 1,
                    _ => {}
                }
            } else {
                match rec_state {
                    Some("reverted") => reverted_count += 1,
                    Some("applied") => applied_count += 1,
                    _ => {}
                }
            }
        }
        match (applied_count, reverted_count) {
            (0, 0) => UndoReviewStateClass::NoOp,
            (0, _) => UndoReviewStateClass::Desired,
            (_, 0) => UndoReviewStateClass::Initial,
            _ => UndoReviewStateClass::Partial,
        }
    }

    // ── Phase 2 & 4b: install / resume ─────────────────────────────────────

    pub(super) async fn install_undo_to_point(self: &Arc<Self>, session_id: &str, operation_id: &str) -> Result<UndoInstallOutcome, UndoToPointError> {
        let (manifest, _checksum, op_dir) = self.load_verified_manifest(session_id, operation_id).await?;
        let owner = manifest.session_id.clone();
        let inner = self.clone();
        self.serialize_mutation(&owner, async move { inner.install_undo_to_point_locked(manifest, op_dir).await }).await
    }

    pub(super) async fn resume_undo_to_point(self: &Arc<Self>, session_id: &str, operation_id: &str) -> Result<UndoInstallOutcome, UndoToPointError> {
        self.install_undo_to_point(session_id, operation_id).await
    }

    async fn install_undo_to_point_locked(
        self: &Arc<Self>,
        manifest: UndoManifest,
        op_dir: std::path::PathBuf,
    ) -> Result<UndoInstallOutcome, UndoToPointError> {
        let rels: Vec<String> = manifest.paths.iter().map(|p| p.rel_path.clone()).collect();
        let _path_guards = self.acquire_rel_path_locks(&manifest.root.canonical_path, &rels).await;
        let hooks = self.current_undo_hooks();

        let forced_path_keys: HashSet<String> =
            manifest.checkpoints.iter().flat_map(|cp| cp.forced_recovery.iter().map(|fr| exact_path_key(&fr.rel_path))).collect();
        let cp_forced_paths = |cp: &CheckpointPlan| -> Vec<String> {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for fr in &cp.forced_recovery {
                if seen.insert(exact_path_key(&fr.rel_path)) {
                    out.push(fr.rel_path.clone());
                }
            }
            if !forced_path_keys.is_empty() {
                for f in &cp.files {
                    if f.initial_state == "applied" && f.desired_state == "reverted" {
                        let k = exact_path_key(&f.path);
                        if forced_path_keys.contains(&k) && seen.insert(k) {
                            out.push(f.path.clone());
                        }
                    }
                }
                for rp in &cp.recovery_paths {
                    let k = exact_path_key(rp);
                    if forced_path_keys.contains(&k) && seen.insert(k) {
                        out.push(rp.clone());
                    }
                }
            }
            out
        };
        let evicted_forced_err = |cp_id: &str, paths: Vec<String>| -> UndoToPointError {
            let refusals = paths
                .into_iter()
                .map(|p| {
                    refusal(
                        cp_id,
                        Some(p),
                        UndoToPointRefusalReason::RecordMissingOrEvicted,
                        format!("turn review record for {cp_id} was evicted; cannot preserve forced recovery"),
                    )
                })
                .collect();
            UndoToPointError::Refused { refusals }
        };

        // Publish reapply recovery blobs (and forced hand-edited pre-undo blobs) before any
        // workspace file or review state is written so a missing or unwritable reapply version
        // leaves the workspace untouched. Pins stay held until after card states reference the
        // published blobs.
        let mut prepared_reapply: std::collections::HashMap<String, (std::collections::HashMap<String, RecoveryBlobRef>, Vec<RecoveryBlobPin>)> =
            std::collections::HashMap::new();
        let mut prepared_forced: std::collections::HashMap<String, (Vec<ForcedRecoveryRecordPatch>, Vec<RecoveryBlobPin>)> = std::collections::HashMap::new();
        for cp in &manifest.checkpoints {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            let required_forced = cp_forced_paths(cp);
            if !required_forced.is_empty() && self.store.load_turn_change_record(&manifest.session_id, &cp.checkpoint_id).await.is_none() {
                return Err(evicted_forced_err(&cp.checkpoint_id, required_forced));
            }
            if !cp.recovery_paths.is_empty() {
                let published = self
                    .publish_multi_turn_reapply_blobs(&manifest, &op_dir, &cp.checkpoint_id, &cp.recovery_paths)
                    .await
                    .map_err(|detail| UndoToPointError::Io { detail: format!("keep reapply version for {}: {detail}", cp.checkpoint_id) })?;
                prepared_reapply.insert(cp.checkpoint_id.clone(), published);
            }
            if !cp.forced_recovery.is_empty() {
                let published = self
                    .publish_forced_recovery_blobs(&op_dir, &cp.forced_recovery)
                    .await
                    .map_err(|detail| UndoToPointError::Io { detail: format!("keep forced reapply version for {}: {detail}", cp.checkpoint_id) })?;
                prepared_forced.insert(cp.checkpoint_id.clone(), published);
            }
        }

        let lock_base = lock_base_path(&op_dir);
        let manifest_for_fs = manifest.clone();
        let op_dir_fs = op_dir.clone();
        let hooks_fs = hooks.clone();

        let (installed_paths, already_desired_paths) = self
            .run_write_job(Some((lock_base, OP_LOCK_WAIT)), move || -> Result<(Vec<String>, Vec<String>), UndoToPointError> {
                if let Err(detail) = fs_ops::verify_root_identity(&manifest_for_fs.root) {
                    return Err(UndoToPointError::RootSubstituted { expected_path: manifest_for_fs.root.canonical_path.clone(), detail });
                }

                // Pre-classify every path so an already-diverged or mid-rollback path aborts before touching others.
                let mut classes = Vec::with_capacity(manifest_for_fs.paths.len());
                for plan in &manifest_for_fs.paths {
                    let class = fs_ops::classify_path_on_disk(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan)?;
                    match &class {
                        UndoPathClass::InFlightRollbackDisplaced => {
                            return Err(UndoToPointError::Conflict {
                                path: plan.rel_path.clone(),
                                detail: "operation is mid-rollback; finish rollback before retrying".into(),
                            });
                        }
                        UndoPathClass::Neither { detail } => {
                            return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: detail.clone() });
                        }
                        _ => {}
                    }
                    classes.push(class);
                }

                let mut installed = Vec::new();
                let mut already_desired = Vec::new();
                for (plan, class) in manifest_for_fs.paths.iter().zip(classes) {
                    if plan.is_noop() {
                        continue;
                    }
                    match class {
                        UndoPathClass::NoOp => {}
                        UndoPathClass::Desired => {
                            // Never reverse an installed path twice; only finish any pending evidence/cleanup.
                            fs_ops::finish_installed_cleanup(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan)?;
                            already_desired.push(plan.rel_path.clone());
                        }
                        UndoPathClass::Initial => {
                            fs_ops::install_path_guarded(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan, false, &hooks_fs)?;
                            installed.push(plan.rel_path.clone());
                        }
                        UndoPathClass::InFlightInstallDisplaced => {
                            fs_ops::install_path_guarded(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan, true, &hooks_fs)?;
                            installed.push(plan.rel_path.clone());
                        }
                        UndoPathClass::InFlightRollbackDisplaced | UndoPathClass::Neither { .. } => unreachable!(),
                    }
                }

                Ok((installed, already_desired))
            })
            .await??;

        let abs_paths: Vec<String> = manifest.paths.iter().map(|p| nodepath::resolve_host(&[&manifest.root.canonical_path, &p.rel_path])).collect();
        if !abs_paths.is_empty() {
            self.worktrees.note_change(Some(&abs_paths));
        }

        // Failpoint after the last workspace file and before the first review update.
        hooks.trigger_before_first_review_update()?;

        // Reconcile checkpoint review states idempotently.
        let mut reconciled_checkpoints = Vec::new();
        let mut evicted_checkpoints = Vec::new();
        for cp in &manifest.checkpoints {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            let keys: IndexSet<String> =
                cp.files.iter().filter(|f| f.initial_state == "applied" && f.desired_state == "reverted").map(|f| exact_path_key(&f.path)).collect();
            let reapply = prepared_reapply.remove(&cp.checkpoint_id);
            let forced = prepared_forced.remove(&cp.checkpoint_id);
            if keys.is_empty() && reapply.is_none() && forced.is_none() {
                continue;
            }
            let required_forced = cp_forced_paths(cp);
            let mut reconciled = false;
            let mut evicted = false;
            if !keys.is_empty() {
                match self.write_turn_change_state_exact(&manifest.session_id, &cp.checkpoint_id, &keys, "reverted").await {
                    Ok(Some(updated)) => {
                        let targets: Vec<Obj> =
                            record_files(&updated).into_iter().filter(|entry| keys.contains(&exact_path_key(obj_str(entry, "path")))).collect();
                        self.refresh_latest_turn_review(&manifest.session_id, &updated, &targets, true).await;
                        reconciled = true;
                    }
                    Ok(None) => {
                        if !required_forced.is_empty() {
                            return Err(evicted_forced_err(&cp.checkpoint_id, required_forced));
                        }
                        evicted = true;
                    }
                    Err(e) => {
                        return Err(UndoToPointError::Io { detail: format!("reconcile review state for {}: {e}", cp.checkpoint_id) });
                    }
                }
            }
            if let Some((reapply_blobs, reapply_pins)) = reapply {
                let write_res =
                    self.write_recovery_path_states(&manifest.session_id, &cp.checkpoint_id, &cp.recovery_paths, "reverted", Some(&reapply_blobs)).await;
                drop(reapply_pins);
                match write_res {
                    Ok(Some(_)) => reconciled = true,
                    Ok(None) => {
                        if !required_forced.is_empty() {
                            return Err(evicted_forced_err(&cp.checkpoint_id, required_forced));
                        }
                        evicted = true;
                    }
                    Err(e) => {
                        return Err(UndoToPointError::Io { detail: format!("reconcile recovery state for {}: {e}", cp.checkpoint_id) });
                    }
                }
            }
            if let Some((forced_patches, forced_pins)) = forced {
                let promoted_keys: IndexSet<String> = forced_patches.iter().filter_map(|p| p.promoted_tool_file.as_deref()).map(exact_path_key).collect();
                let root_str = manifest.root.canonical_path.clone();
                let root_id = manifest.root.clone();
                let write_res = self
                    .store
                    .update_turn_change_record_obj(&manifest.session_id, &cp.checkpoint_id, move |record| {
                        apply_forced_recovery_in_record(record, &root_str, &root_id, &forced_patches)
                    })
                    .await;
                drop(forced_pins);
                match write_res {
                    Ok(Some(updated)) => {
                        if !promoted_keys.is_empty() {
                            let targets: Vec<Obj> =
                                record_files(&updated).into_iter().filter(|entry| promoted_keys.contains(&exact_path_key(obj_str(entry, "path")))).collect();
                            self.refresh_latest_turn_review(&manifest.session_id, &updated, &targets, true).await;
                        }
                        reconciled = true;
                    }
                    Ok(None) => return Err(evicted_forced_err(&cp.checkpoint_id, required_forced)),
                    Err(e) => {
                        return Err(UndoToPointError::Io { detail: format!("reconcile forced recovery state for {}: {e}", cp.checkpoint_id) });
                    }
                }
            }
            if reconciled {
                reconciled_checkpoints.push(cp.checkpoint_id.clone());
                hooks.trigger_after_review_update(&cp.checkpoint_id)?;
            } else if evicted {
                evicted_checkpoints.push(cp.checkpoint_id.clone());
            }
        }

        if !reconciled_checkpoints.is_empty() {
            let keep: Vec<&str> = reconciled_checkpoints.iter().map(String::as_str).collect();
            self.evict_oldest_session_recovery_blobs(&manifest.session_id, &keep).await;
        }

        Ok(UndoInstallOutcome { operation_id: manifest.operation_id, installed_paths, already_desired_paths, reconciled_checkpoints, evicted_checkpoints })
    }

    // ── Phase 3: rollback ──────────────────────────────────────────────────

    pub(super) async fn rollback_undo_to_point(self: &Arc<Self>, session_id: &str, operation_id: &str) -> Result<UndoRollbackOutcome, UndoToPointError> {
        let (manifest, _checksum, op_dir) = self.load_verified_manifest(session_id, operation_id).await?;
        let owner = manifest.session_id.clone();
        let inner = self.clone();
        self.serialize_mutation(&owner, async move { inner.rollback_undo_to_point_locked(manifest, op_dir).await }).await
    }

    async fn rollback_undo_to_point_locked(
        self: &Arc<Self>,
        manifest: UndoManifest,
        op_dir: std::path::PathBuf,
    ) -> Result<UndoRollbackOutcome, UndoToPointError> {
        let rels: Vec<String> = manifest.paths.iter().map(|p| p.rel_path.clone()).collect();
        let _path_guards = self.acquire_rel_path_locks(&manifest.root.canonical_path, &rels).await;
        let hooks = self.current_undo_hooks();
        let lock_base = lock_base_path(&op_dir);
        let manifest_for_fs = manifest.clone();
        let op_dir_fs = op_dir.clone();
        let hooks_fs = hooks.clone();

        let outcomes = self
            .run_write_job(Some((lock_base, OP_LOCK_WAIT)), move || -> Result<Vec<UndoRollbackPathOutcome>, UndoToPointError> {
                if let Err(detail) = fs_ops::verify_root_identity(&manifest_for_fs.root) {
                    return Err(UndoToPointError::RootSubstituted { expected_path: manifest_for_fs.root.canonical_path.clone(), detail });
                }

                let mut out = Vec::with_capacity(manifest_for_fs.paths.len());
                // Rollback in reverse order (creations removed before deletions recreated).
                for plan in manifest_for_fs.paths.iter().rev() {
                    if plan.is_noop() {
                        out.push(UndoRollbackPathOutcome { path: plan.rel_path.clone(), status: UndoRollbackPathStatus::AlreadyInitial });
                        continue;
                    }
                    let class = fs_ops::classify_path_on_disk(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan)?;
                    match class {
                        UndoPathClass::NoOp | UndoPathClass::Initial => {
                            out.push(UndoRollbackPathOutcome { path: plan.rel_path.clone(), status: UndoRollbackPathStatus::AlreadyInitial });
                            // A path an interrupted rollback already restored is still a step of this one.
                            hooks_fs.trigger_after_rollback_path(&plan.rel_path)?;
                        }
                        UndoPathClass::Neither { detail } => {
                            if fs_ops::path_was_touched_by_op(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan)? {
                                out.push(UndoRollbackPathOutcome {
                                    path: plan.rel_path.clone(),
                                    status: UndoRollbackPathStatus::SkippedThirdVersion { detail },
                                });
                            } else {
                                out.push(UndoRollbackPathOutcome { path: plan.rel_path.clone(), status: UndoRollbackPathStatus::AlreadyInitial });
                            }
                        }
                        UndoPathClass::Desired | UndoPathClass::InFlightInstallDisplaced | UndoPathClass::InFlightRollbackDisplaced => {
                            match fs_ops::rollback_path_guarded(&manifest_for_fs.root, &op_dir_fs, &manifest_for_fs.op_tag, plan, &class, &hooks_fs) {
                                Ok(()) => out.push(UndoRollbackPathOutcome { path: plan.rel_path.clone(), status: UndoRollbackPathStatus::Restored }),
                                Err(UndoToPointError::Conflict { detail, .. }) => {
                                    out.push(UndoRollbackPathOutcome {
                                        path: plan.rel_path.clone(),
                                        status: UndoRollbackPathStatus::SkippedThirdVersion { detail },
                                    });
                                }
                                Err(other) => return Err(other),
                            }
                        }
                    }
                }
                Ok(out)
            })
            .await??;

        let abs_paths: Vec<String> = manifest.paths.iter().map(|p| nodepath::resolve_host(&[&manifest.root.canonical_path, &p.rel_path])).collect();
        if !abs_paths.is_empty() {
            self.worktrees.note_change(Some(&abs_paths));
        }

        let skipped_path_keys: HashSet<String> =
            outcomes.iter().filter(|o| matches!(o.status, UndoRollbackPathStatus::SkippedThirdVersion { .. })).map(|o| exact_path_key(&o.path)).collect();

        let mut restored_checkpoints = Vec::new();
        let mut evicted_checkpoints = Vec::new();
        let mut skipped_checkpoints = Vec::new();
        for cp in manifest.checkpoints.iter().rev() {
            if cp.disposition != UndoCheckpointDisposition::Revert {
                continue;
            }
            let mut restorable_keys = IndexSet::new();
            let mut any_skipped = false;
            for f in &cp.files {
                if f.initial_state != "applied" || f.desired_state != "reverted" {
                    continue;
                }
                let p_key = exact_path_key(&f.path);
                let old_skipped = f.old_path.as_deref().is_some_and(|o| skipped_path_keys.contains(&exact_path_key(o)));
                if skipped_path_keys.contains(&p_key) || old_skipped {
                    any_skipped = true;
                } else {
                    restorable_keys.insert(p_key);
                }
            }
            let mut restorable_rec_paths = Vec::new();
            for rp in &cp.recovery_paths {
                if skipped_path_keys.contains(&exact_path_key(rp)) {
                    any_skipped = true;
                } else {
                    restorable_rec_paths.push(rp.clone());
                }
            }
            let mut restorable_forced: Vec<(String, Option<String>)> = Vec::new();
            for fr in &cp.forced_recovery {
                if skipped_path_keys.contains(&exact_path_key(&fr.rel_path)) {
                    any_skipped = true;
                } else {
                    restorable_forced.push((fr.rel_path.clone(), fr.promoted_tool_file.clone()));
                }
            }
            if any_skipped {
                skipped_checkpoints.push(cp.checkpoint_id.clone());
            }
            if restorable_keys.is_empty() && restorable_rec_paths.is_empty() && restorable_forced.is_empty() {
                continue;
            }
            let mut restored = false;
            let mut evicted = false;
            if !restorable_keys.is_empty() {
                match self.write_turn_change_state_exact(&manifest.session_id, &cp.checkpoint_id, &restorable_keys, "applied").await {
                    Ok(Some(updated)) => {
                        let targets: Vec<Obj> =
                            record_files(&updated).into_iter().filter(|entry| restorable_keys.contains(&exact_path_key(obj_str(entry, "path")))).collect();
                        self.refresh_latest_turn_review(&manifest.session_id, &updated, &targets, false).await;
                        restored = true;
                    }
                    Ok(None) => {
                        evicted = true;
                    }
                    Err(e) => {
                        return Err(UndoToPointError::Io { detail: format!("restore review state for {}: {e}", cp.checkpoint_id) });
                    }
                }
            }
            if !restorable_rec_paths.is_empty() {
                match self.write_recovery_path_states(&manifest.session_id, &cp.checkpoint_id, &restorable_rec_paths, "applied", None).await {
                    Ok(Some(_)) => restored = true,
                    Ok(None) => evicted = true,
                    Err(e) => {
                        return Err(UndoToPointError::Io { detail: format!("restore recovery state for {}: {e}", cp.checkpoint_id) });
                    }
                }
            }
            if !restorable_forced.is_empty() {
                let promoted_keys: IndexSet<String> = restorable_forced.iter().filter_map(|(_, p)| p.as_deref()).map(exact_path_key).collect();
                let patches_move = restorable_forced;
                match self
                    .store
                    .update_turn_change_record_obj(&manifest.session_id, &cp.checkpoint_id, move |record| {
                        rollback_forced_recovery_in_record(record, &patches_move)
                    })
                    .await
                {
                    Ok(Some(updated)) => {
                        if !promoted_keys.is_empty() {
                            let targets: Vec<Obj> =
                                record_files(&updated).into_iter().filter(|entry| promoted_keys.contains(&exact_path_key(obj_str(entry, "path")))).collect();
                            self.refresh_latest_turn_review(&manifest.session_id, &updated, &targets, false).await;
                        }
                        restored = true;
                    }
                    Ok(None) => evicted = true,
                    Err(e) => {
                        return Err(UndoToPointError::Io { detail: format!("restore forced recovery state for {}: {e}", cp.checkpoint_id) });
                    }
                }
            }
            if restored {
                restored_checkpoints.push(cp.checkpoint_id.clone());
            } else if evicted {
                evicted_checkpoints.push(cp.checkpoint_id.clone());
            }
        }

        let clean = skipped_path_keys.is_empty();
        Ok(UndoRollbackOutcome { operation_id: manifest.operation_id, paths: outcomes, restored_checkpoints, evicted_checkpoints, skipped_checkpoints, clean })
    }

    // ── Phase 5: reclaim ───────────────────────────────────────────────────

    pub(super) async fn reclaim_undo_to_point(
        self: &Arc<Self>,
        session_id: &str,
        operation_id: &str,
        target: UndoReclaimTarget,
    ) -> Result<UndoReclaimOutcome, UndoToPointError> {
        let owner = clean(session_id).to_owned();
        let op_id = clean(operation_id).to_owned();
        if owner.is_empty() || op_id.is_empty() {
            return Ok(UndoReclaimOutcome {
                operation_id: op_id,
                removed_operation_dir: false,
                removed_workspace_artifacts: 0,
                preserved_artifacts: Vec::new(),
                workspace_verified: true,
            });
        }
        let op_dir = operation_dir(self.store.root(), &owner, &op_id);
        let store_root = self.store.root().to_path_buf();
        let manifest_opt = match self.load_verified_manifest(&owner, &op_id).await {
            Ok((m, _, _)) => Some(m),
            Err(UndoToPointError::NotFound { .. }) => None,
            Err(err) => return Err(err),
        };

        let existed = self.disk.is_dir(&op_dir).await;
        let (removed_ws, preserved, can_remove_op_dir) = if let Some(manifest) = manifest_opt {
            let op_dir_for_reclaim = op_dir.clone();
            self.run_write_job(None, move || -> Result<(usize, Vec<String>, bool), UndoToPointError> {
                if let Err(detail) = fs_ops::verify_root_identity(&manifest.root) {
                    return Err(UndoToPointError::RootSubstituted { expected_path: manifest.root.canonical_path.clone(), detail });
                }
                let mut total_removed = 0usize;
                let mut all_preserved = Vec::new();
                let mut workspace_settled = true;
                for plan in &manifest.paths {
                    let class = match fs_ops::classify_path_on_disk(&manifest.root, &op_dir_for_reclaim, &manifest.op_tag, plan) {
                        Ok(c) => c,
                        Err(_) => {
                            workspace_settled = false;
                            continue;
                        }
                    };
                    let path_settled = if plan.is_noop() {
                        true
                    } else {
                        match target {
                            UndoReclaimTarget::Committed => matches!(class, UndoPathClass::Desired | UndoPathClass::NoOp),
                            UndoReclaimTarget::Restored => match class {
                                UndoPathClass::Initial | UndoPathClass::NoOp => true,
                                UndoPathClass::Neither { .. } => {
                                    matches!(fs_ops::path_was_touched_by_op(&manifest.root, &op_dir_for_reclaim, &manifest.op_tag, plan), Ok(false))
                                }
                                _ => false,
                            },
                        }
                    };
                    if !path_settled {
                        workspace_settled = false;
                    }
                    if path_settled {
                        let (r, p) = fs_ops::reclaim_path_artifacts(&manifest.root, &op_dir_for_reclaim, &manifest.op_tag, plan);
                        total_removed += r;
                        if !p.is_empty() {
                            workspace_settled = false;
                            all_preserved.extend(p);
                        }
                    } else if !matches!(class, UndoPathClass::InFlightInstallDisplaced | UndoPathClass::InFlightRollbackDisplaced) {
                        all_preserved.extend(fs_ops::collect_unexpected_siblings(&manifest.root, &op_dir_for_reclaim, &manifest.op_tag, plan));
                    }
                }
                if !all_preserved.is_empty() {
                    workspace_settled = false;
                }
                Ok((total_removed, all_preserved, workspace_settled))
            })
            .await??
        } else if existed && target == UndoReclaimTarget::Committed {
            (0, Vec::new(), false)
        } else {
            (0, Vec::new(), true)
        };

        let removed_operation_dir = if existed && can_remove_op_dir {
            self.disk.remove_tree(&op_dir).await.map_err(|e| UndoToPointError::Io { detail: format!("remove operation dir: {e}") })?;
            let ops_dir = ops_root(&store_root);
            let _ = self.run_write_job(None, move || fs_ops::sync_dir(&ops_dir)).await;
            true
        } else {
            false
        };

        Ok(UndoReclaimOutcome {
            operation_id: op_id,
            removed_operation_dir,
            removed_workspace_artifacts: removed_ws,
            workspace_verified: can_remove_op_dir && preserved.is_empty(),
            preserved_artifacts: preserved,
        })
    }

    // ── Lane job helpers ───────────────────────────────────────────────────

    async fn run_read_job<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Result<R, UndoToPointError> {
        let slot: Arc<Mutex<Option<R>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        self.disk
            .blocking_read(Box::new(move |_| {
                *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(job());
            }))
            .await
            .map_err(|e| UndoToPointError::Io { detail: format!("read lane job failed: {e}") })?;
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        taken.ok_or_else(|| UndoToPointError::Io { detail: "read lane job produced no result".into() })
    }

    async fn run_write_job<R: Send + 'static>(
        &self,
        lock: Option<(std::path::PathBuf, Duration)>,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, UndoToPointError> {
        let slot: Arc<Mutex<Option<R>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        let lock_ref = lock.as_ref().map(|(p, d)| (p.as_path(), *d));
        self.disk
            .blocking(
                lock_ref,
                Box::new(move |_| {
                    *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(job());
                }),
            )
            .await
            .map_err(|e| UndoToPointError::Io { detail: format!("durability lane job failed: {e}") })?;
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        taken.ok_or_else(|| UndoToPointError::Io { detail: "durability lane job produced no result".into() })
    }
}

#[allow(clippy::disallowed_methods, reason = "called exclusively inside durability lane jobs")]
fn create_dir_durable(dir: &Path) -> Result<(), UndoToPointError> {
    std::fs::create_dir_all(dir).map_err(|e| UndoToPointError::Io { detail: format!("create dir {}: {e}", dir.display()) })
}
