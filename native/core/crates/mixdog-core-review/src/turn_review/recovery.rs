//! State-comparison turn recovery for shell-made and mixed tool+shell workspace changes.
//!
//! Design principles:
//! 1. Detect changes strictly by comparing turn-start and turn-end snapshots (`shadow.rs`), never
//!    by parsing shell command text.
//! 2. Never write to the user's `.git` (all recovery Git invocations are read-only with
//!    `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`).
//! 3. Never block or delay command execution: turn-start raw-byte copies run asynchronously in
//!    the background after the turn-start snapshot is ready and are admitted only if completed
//!    before the first tool dispatch and stable across the read.
//! 4. Honest per-path outcomes (`RestoredInPlace`, `LeftUntouchedChangedAfterTurn`,
//!    `LeftUntouchedConflict`, `LeftUntouchedOverBudget`, `NotCaptured`) and honest
//!    `NotCoveredScope` reporting — never a blanket "turn undone" for a partial result.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking file I/O inside ReviewDisk lane jobs")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use mixdog_core_api::turn_review::NotCoveredScope;
use mixdog_core_api::turn_review::RecoveryExactness;
use mixdog_core_api::turn_review::RecoveryExcludedReason;
use mixdog_core_api::turn_review::RecoveryPathState;
use mixdog_core_api::turn_review::ReviewError;
use mixdog_core_api::turn_review::TurnUndoPathOutcome;
use mixdog_core_api::turn_review::TurnUndoPathStatus;
use mixdog_core_api::turn_review::TurnUndoResult;
use mixdog_core_api::turn_review::TurnUndoSummaryStatus;
use mixdog_core_api::turn_review::UndoRootIdentity;
use mixdog_protocol::TurnReviewErrorCode;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::nodepath;
use super::patch::change_path_key;
use super::patch::clean;
use super::patch::cmp_change_path;
use super::patch::obj_str;
use super::ports::GitOptions;
use super::ports::ShadowDiffEntry;
use super::ports::WorktreeBase;
use super::recovery_fs;
use super::recovery_fs::GuardedOpError;
use super::recovery_fs::LiveInspect;
use super::recovery_fs::StableReadResult;
use super::review_diff::Obj;
use super::service::Inner;
use super::service::Tracker;
use super::tracker::PatchRoot;
use super::undo_to_point::fs_ops;

/// Maximum per-file raw byte size captured for recovery (10 MiB, derived from `shadow::MAX_UNTRACKED_FILE_BYTES`).
pub const RECOVERY_MAX_FILE_BYTES: u64 = super::shadow::MAX_UNTRACKED_FILE_BYTES as u64;
/// Maximum total raw recovery blob bytes retained per session (500 MiB; newest turns win via oldest-turn eviction).
pub const RECOVERY_MAX_SESSION_BYTES: u64 = 500 * 1024 * 1024;
/// Maximum total raw recovery blob bytes per turn (500 MiB; files are written one at a time so transient RAM stays O(1 file)).
pub const RECOVERY_MAX_TURN_BYTES: u64 = RECOVERY_MAX_SESSION_BYTES;
/// Maximum paths captured per turn (50,000; worst-case serialized metadata fits inside the 32 MiB JSONL session budget).
pub const RECOVERY_MAX_TURN_PATHS: usize = 50_000;
/// Subdirectory under `<store_root>` storing content-addressed raw recovery blobs (`<sha256>`).
pub const RECOVERY_BLOBS_DIR: &str = "recovery-blobs";
/// Subdirectory under `<store_root>` storing durable per-undo/reapply intent journals.
pub const RECOVERY_INTENTS_DIR: &str = "recovery-intents";

/// Content-addressed blob metadata for a stored raw file image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryBlobRef {
    pub sha256: String,
    pub size: u64,
    pub mode: u32,
}

/// One path's state-comparison recovery record inside a sealed turn's change record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryPathEntry {
    /// Exact native root-relative forward-slashed path (never trimmed or lossy-converted).
    pub rel_path: String,
    /// Observed state at turn start (`Present`, `Absent`, or `Excluded`).
    pub start: RecoveryPathState,
    /// Observed state at turn end (`Present`, `Absent`, or `Excluded`).
    pub end: RecoveryPathState,
    /// Faithfulness of the start-state bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exactness: Option<RecoveryExactness>,
    /// True when the path was clean and tracked in Git's index at turn start (enables read-only
    /// user-repository fallback when the start blob exceeded the seal budget).
    #[serde(default)]
    pub clean_tracked_at_start: bool,
    /// True when the path was touched by both edit tools and shell/external changes during this turn.
    #[serde(default)]
    pub mixed_with_tool_edit: bool,
    /// Ancestor directories newly created during this turn that may be pruned if empty on undo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_dirs: Vec<String>,
    /// Live bytes saved immediately before replace/remove during undo so reapply restores them exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reapply_blob: Option<RecoveryBlobRef>,
    /// True when force-undo displaced an absent path (e.g. user deleted a turn-modified file)
    /// so reapply removes the restored file to bring back the user's pre-undo absent state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reapply_absent: bool,
    /// Removing this path cannot remove a file that existed at turn start under another spelling:
    /// seal found no such spelling in the turn-start tree, or undo-to-point added the entry for a
    /// tool-only path. Otherwise, and in records sealed before this check, Undo and Reapply ask the
    /// baseline tree and the path's folder before removing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_start_case_alias: bool,
    /// Lifecycle state: `"applied"` (turn's end state) or `"reverted"` (turn's start state restored).
    pub state: String,
    /// Diff status (`"A"`, `"M"`, `"D"`, `"T"`, or `"X"` for excluded).
    pub status: String,
}

impl RecoveryPathEntry {
    pub fn is_excluded(&self) -> bool {
        matches!(self.start, RecoveryPathState::Excluded { .. }) || matches!(self.end, RecoveryPathState::Excluded { .. })
    }

    pub fn excluded_reason_and_detail(&self) -> Option<(RecoveryExcludedReason, String)> {
        if let RecoveryPathState::Excluded { reason, detail } = &self.end {
            return Some((*reason, if detail.is_empty() { reason.label().to_owned() } else { detail.clone() }));
        }
        if let RecoveryPathState::Excluded { reason, detail } = &self.start {
            return Some((*reason, if detail.is_empty() { reason.label().to_owned() } else { detail.clone() }));
        }
        None
    }

    pub fn has_earlier_version(&self) -> bool {
        match &self.start {
            RecoveryPathState::Present { blob_stored, git_oid, .. } => {
                *blob_stored || (self.clean_tracked_at_start && git_oid.as_deref().is_some_and(|o| !o.is_empty()))
            }
            _ => false,
        }
    }

    pub fn start_blob_id(&self) -> Option<String> {
        match &self.start {
            RecoveryPathState::Present { sha256, blob_stored: true, .. } if !sha256.is_empty() => Some(sha256.clone()),
            RecoveryPathState::Present { git_oid: Some(oid), .. } if self.clean_tracked_at_start && !oid.is_empty() => Some(format!("git:{oid}")),
            _ => None,
        }
    }

    pub fn is_revertable(&self) -> bool {
        if self.is_excluded() {
            return false;
        }
        match &self.start {
            RecoveryPathState::Absent => matches!(self.end, RecoveryPathState::Present { .. }),
            RecoveryPathState::Present { blob_stored, git_oid, .. } => {
                *blob_stored || (self.clean_tracked_at_start && git_oid.as_deref().is_some_and(|o| !o.is_empty()))
            }
            RecoveryPathState::Excluded { .. } => false,
        }
    }
}

/// Lossless JSON serde for `UndoRootIdentity`: `store/changes.rs` serializes records through
/// `mixdog_js::json_stringify` (IEEE-754 `f64` numbers, 53-bit integer precision), which rounds
/// 64-bit NTFS file IDs and 128-bit inodes if written as JSON numbers. Encoding `volume` and
/// `file_id` as decimal strings keeps them exact while accepting legacy numeric JSON on load.
mod root_identity_serde {
    use mixdog_core_api::turn_review::UndoRootIdentity;
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serialize;
    use serde::Serializer;
    use serde_json::Value;

    #[derive(Serialize)]
    struct Ser<'a> {
        canonical_path: &'a str,
        volume: String,
        file_id: String,
        kind: &'a str,
    }

    #[derive(Deserialize)]
    struct De {
        canonical_path: String,
        volume: Value,
        file_id: Value,
        kind: String,
    }

    fn parse_u64(v: &Value) -> Result<u64, String> {
        match v {
            Value::String(s) => s.parse::<u64>().map_err(|e| format!("invalid u64 string {s}: {e}")),
            Value::Number(n) => n.as_u64().ok_or_else(|| format!("invalid u64 number {n}")),
            other => Err(format!("expected string or integer for volume, got {other}")),
        }
    }

    fn parse_u128(v: &Value) -> Result<u128, String> {
        match v {
            Value::String(s) => s.parse::<u128>().map_err(|e| format!("invalid u128 string {s}: {e}")),
            Value::Number(n) => n.as_u64().map(u128::from).or_else(|| n.to_string().parse::<u128>().ok()).ok_or_else(|| format!("invalid u128 number {n}")),
            other => Err(format!("expected string or integer for file_id, got {other}")),
        }
    }

    pub fn serialize<S: Serializer>(id: &UndoRootIdentity, serializer: S) -> Result<S::Ok, S::Error> {
        Ser { canonical_path: &id.canonical_path, volume: id.volume.to_string(), file_id: id.file_id.to_string(), kind: &id.kind }.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<UndoRootIdentity, D::Error> {
        let raw = De::deserialize(deserializer)?;
        let volume = parse_u64(&raw.volume).map_err(serde::de::Error::custom)?;
        let file_id = parse_u128(&raw.file_id).map_err(serde::de::Error::custom)?;
        Ok(UndoRootIdentity { canonical_path: raw.canonical_path, volume, file_id, kind: raw.kind })
    }
}

mod option_root_identity_serde {
    use mixdog_core_api::turn_review::UndoRootIdentity;
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serialize;
    use serde::Serializer;

    #[derive(Serialize)]
    struct WrapSer<'a>(#[serde(with = "super::root_identity_serde")] &'a UndoRootIdentity);

    #[derive(Deserialize)]
    struct WrapDe(#[serde(with = "super::root_identity_serde")] UndoRootIdentity);

    pub fn serialize<S: Serializer>(opt: &Option<UndoRootIdentity>, serializer: S) -> Result<S::Ok, S::Error> {
        match opt {
            Some(id) => serializer.serialize_some(&WrapSer(id)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<UndoRootIdentity>, D::Error> {
        Ok(Option::<WrapDe>::deserialize(deserializer)?.map(|w| w.0))
    }
}

/// Durable state-comparison recovery section stored under `record["recovery"]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnRecoveryRecord {
    pub root: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "option_root_identity_serde")]
    pub root_identity: Option<UndoRootIdentity>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub baseline_tree: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub end_tree: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<RecoveryPathEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_covered_scopes: Vec<NotCoveredScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_error: Option<RecoveryExcludedReason>,
}

mod option_os_file_id_serde {
    use super::super::undo_to_point::manifest::OsFileId;
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serialize;
    use serde::Serializer;
    use serde_json::Value;

    #[derive(Serialize)]
    struct Ser {
        volume: String,
        index: String,
    }

    #[derive(Deserialize)]
    struct De {
        volume: Value,
        index: Value,
    }

    pub fn serialize<S: Serializer>(opt: &Option<OsFileId>, serializer: S) -> Result<S::Ok, S::Error> {
        match opt {
            Some(id) => serializer.serialize_some(&Ser { volume: id.volume.to_string(), index: id.index.to_string() }),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<OsFileId>, D::Error> {
        let Some(raw) = Option::<De>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let volume = match raw.volume {
            Value::String(s) => s.parse::<u64>().map_err(serde::de::Error::custom)?,
            Value::Number(n) => n.as_u64().ok_or_else(|| serde::de::Error::custom("invalid volume"))?,
            _ => return Err(serde::de::Error::custom("invalid volume")),
        };
        let index = match raw.index {
            Value::String(s) => s.parse::<u128>().map_err(serde::de::Error::custom)?,
            Value::Number(n) => n.as_u64().map(u128::from).ok_or_else(|| serde::de::Error::custom("invalid index"))?,
            _ => return Err(serde::de::Error::custom("invalid index")),
        };
        Ok(Some(OsFileId { volume, index }))
    }
}

/// One path's entry inside a durable undo/reapply intent journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryIntentPath {
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_before: Option<RecoveryBlobRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_after: Option<RecoveryBlobRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reapply_blob: Option<RecoveryBlobRef>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reapply_absent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disp_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "option_os_file_id_serde")]
    pub stage_file_id: Option<super::undo_to_point::manifest::OsFileId>,
    #[serde(default)]
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TurnUndoPathStatus>,
}

/// Durable intent journal written before the first filesystem effect and updated per path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryIntentRecord {
    pub session_id: String,
    pub checkpoint_id: String,
    /// `"undo"` or `"reapply"`.
    pub direction: String,
    #[serde(with = "root_identity_serde")]
    pub root_identity: UndoRootIdentity,
    pub paths: Vec<RecoveryIntentPath>,
}

/// A dirty or untracked file whose raw bytes were stably copied before the first tool dispatch.
#[derive(Clone, Debug)]
pub(super) struct AdmittedRawCopy {
    pub sha256: String,
    pub size: u64,
    pub mode: u32,
}

#[derive(Default)]
struct StartAdmissionState {
    closed: bool,
    admitted_raw_copies: HashMap<String, AdmittedRawCopy>,
    pins: HashMap<String, RecoveryBlobPin>,
}

/// Per-turn in-memory state for background turn-start raw-byte capture.
pub(super) struct StartRecoveryState {
    pub root: String,
    pub baseline_tree: String,
    pub start_excluded: HashMap<String, super::ports::ExcludedPathEntry>,
    pub start_non_utf8: Vec<Vec<u8>>,
    pub tracked_keys: Mutex<HashSet<String>>,
    pub untracked_at_start: Mutex<Vec<String>>,
    pub dirty_keys_at_start: Mutex<HashSet<String>>,
    pub first_tool_dispatched: AtomicBool,
    pub background_cancelled: AtomicBool,
    admission: Mutex<StartAdmissionState>,
    pub background_done: Mutex<Option<tokio::sync::watch::Receiver<bool>>>,
}

impl StartRecoveryState {
    pub(super) fn new(
        root: String,
        baseline_tree: String,
        start_excluded: HashMap<String, super::ports::ExcludedPathEntry>,
        start_non_utf8: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            root,
            baseline_tree,
            start_excluded,
            start_non_utf8,
            tracked_keys: Mutex::new(HashSet::new()),
            untracked_at_start: Mutex::new(Vec::new()),
            dirty_keys_at_start: Mutex::new(HashSet::new()),
            first_tool_dispatched: AtomicBool::new(false),
            background_cancelled: AtomicBool::new(false),
            admission: Mutex::new(StartAdmissionState::default()),
            background_done: Mutex::new(None),
        }
    }

    pub(super) fn mark_tool_dispatched(&self) {
        self.first_tool_dispatched.store(true, Ordering::SeqCst);
        self.admission.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
    }

    /// Atomically admit a start raw copy and transfer ownership of its `RecoveryBlobPin`.
    /// Drops `pin` outside the admission lock if admission is already closed or the digest is
    /// already pinned.
    pub(super) fn try_admit_raw_copy(&self, path_key: String, copy: AdmittedRawCopy, pin: RecoveryBlobPin) -> bool {
        let leftover = {
            let mut guard = self.admission.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed || self.first_tool_dispatched.load(Ordering::SeqCst) || self.background_cancelled.load(Ordering::SeqCst) {
                drop(guard);
                drop(pin);
                return false;
            }
            let leftover = if guard.pins.contains_key(&copy.sha256) {
                Some(pin)
            } else {
                guard.pins.insert(copy.sha256.clone(), pin);
                None
            };
            guard.admitted_raw_copies.insert(path_key, copy);
            leftover
        };
        drop(leftover);
        true
    }

    /// Atomically cancel background capture, permanently close admission, and snapshot all
    /// admitted start copies while retaining their `RecoveryBlobPin`s until publication or discard.
    pub(super) fn close_admission_and_snapshot(&self) -> HashMap<String, AdmittedRawCopy> {
        self.background_cancelled.store(true, Ordering::SeqCst);
        let mut guard = self.admission.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        guard.admitted_raw_copies.clone()
    }

    /// Atomically cancel background capture, permanently close admission, and release all held
    /// start `RecoveryBlobPin`s.
    pub(super) fn close_and_release_pins(&self) -> Vec<String> {
        self.background_cancelled.store(true, Ordering::SeqCst);
        let released: Vec<(String, RecoveryBlobPin)> = {
            let mut guard = self.admission.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.admitted_raw_copies.clear();
            guard.pins.drain().collect()
        };
        let digests: Vec<String> = released.iter().map(|(sha, _)| sha.clone()).collect();
        drop(released);
        digests
    }

    #[cfg(test)]
    pub(super) fn pinned_snapshot(&self) -> Vec<String> {
        self.admission.lock().unwrap_or_else(|e| e.into_inner()).pins.keys().cloned().collect()
    }

    #[cfg(test)]
    pub(super) fn admitted_snapshot(&self) -> HashMap<String, AdmittedRawCopy> {
        self.admission.lock().unwrap_or_else(|e| e.into_inner()).admitted_raw_copies.clone()
    }
}

/// Test-only crash/barrier/budget hooks for acceptance testing every publication boundary and race.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryCrashPoint {
    AfterBlobWrite,
    AfterIntentWrite,
    BetweenDisplaceAndPlace,
    AfterFsEffectBeforeCompletion,
    AfterCompletionBeforeRecordUpdate,
    AfterRecordUpdateBeforeIntentCleanup,
}

#[cfg(test)]
#[derive(Clone, Default, Debug)]
pub struct RecoveryBudgetOverride {
    pub max_file_bytes: Option<u64>,
    pub max_turn_bytes: Option<u64>,
    pub max_turn_paths: Option<usize>,
    pub max_session_bytes: Option<u64>,
}

#[cfg(test)]
#[derive(Default)]
pub struct RecoveryTestHooks {
    /// Held inside the background start-raw-capture task (never on `begin_turn` or tool dispatch).
    pub before_start_raw_capture: Option<Arc<tokio::sync::Notify>>,
    /// Fired when the background start-raw-capture task reaches the barrier.
    pub start_raw_capture_entered: Option<Arc<tokio::sync::Notify>>,
    /// Fired after blob write and pre-lock cancel check, right before `try_admit_raw_copy`.
    pub start_capture_before_admit_entered: Option<Arc<tokio::sync::Notify>>,
    /// Held right before `try_admit_raw_copy` in `run_start_raw_capture`.
    pub before_start_capture_admit: Option<Arc<tokio::sync::Notify>>,
    /// Fired at the start of `capture_turn_recovery_at_seal`, before acquiring `seal_pins`.
    pub seal_recovery_entered: Option<Arc<tokio::sync::Notify>>,
    /// Held inside `capture_turn_recovery_at_seal` before acquiring `seal_pins`.
    pub before_seal_recovery: Option<Arc<tokio::sync::Notify>>,
    /// Fail the next change-record upsert during seal publication once (then clears).
    pub fail_next_seal_upsert: AtomicBool,
    /// Hook invoked right before atomic file placement/replace (`(rel_path, root_path)`).
    pub before_place: Option<Arc<recovery_fs::BeforePlaceHook>>,
    /// Simulate a process crash at one specific publication boundary (fires once and clears).
    pub crash_at: Mutex<Option<RecoveryCrashPoint>>,
    /// Override budget limits for fast deterministic quota exhaustion tests.
    pub budget_override: Option<RecoveryBudgetOverride>,
}

pub(super) fn recovery_blobs_dir(store_root: &Path) -> PathBuf {
    store_root.join(RECOVERY_BLOBS_DIR)
}

pub(super) fn recovery_blob_path(store_root: &Path, sha256: &str) -> PathBuf {
    recovery_blobs_dir(store_root).join(sha256)
}

pub(super) fn recovery_intents_dir(store_root: &Path) -> PathBuf {
    store_root.join(RECOVERY_INTENTS_DIR)
}

pub(super) fn recovery_intent_path(store_root: &Path, session_id: &str, checkpoint_id: &str) -> PathBuf {
    let digest = recovery_fs::sha256_hex(format!("{session_id}\0{checkpoint_id}").as_bytes());
    recovery_intents_dir(store_root).join(format!("{}.json", &digest[..24]))
}

pub(super) fn not_covered_scopes_for_kind(kind: &str) -> Vec<NotCoveredScope> {
    if kind == "git" {
        vec![
            NotCoveredScope::IgnoredFiles,
            NotCoveredScope::UntrackedOverLimit,
            NotCoveredScope::NestedRepositoriesAndSubmodules,
            NotCoveredScope::SpecialFilesAndMetadataOnlyContents,
            NotCoveredScope::BackgroundChangesAfterSeal,
            NotCoveredScope::GitDirectory,
        ]
    } else {
        vec![NotCoveredScope::NonGitFolders, NotCoveredScope::SpecialFilesAndMetadataOnlyContents, NotCoveredScope::BackgroundChangesAfterSeal]
    }
}

/// Parse `record["recovery"]` from a stored turn change record.
pub(super) fn record_turn_recovery(record: &Obj) -> Option<TurnRecoveryRecord> {
    let val = record.get("recovery")?;
    serde_json::from_value::<TurnRecoveryRecord>(val.clone()).ok()
}

pub(super) fn turn_recovery_to_value(rec: &TurnRecoveryRecord) -> Value {
    serde_json::to_value(rec).unwrap_or(Value::Null)
}

/// Collect all content-addressed recovery blob digests referenced by one stored turn record; `None` when the
/// record has a recovery section that cannot be read, whose references are then unknown.
pub(super) fn record_recovery_blob_digests(record: &Obj) -> Option<Vec<String>> {
    if record.get("recovery").is_none_or(Value::is_null) {
        return Some(Vec::new());
    }
    let rec = record_turn_recovery(record)?;
    let mut out = Vec::new();
    for entry in &rec.paths {
        if let RecoveryPathState::Present { sha256, blob_stored: true, .. } = &entry.start
            && !sha256.is_empty()
        {
            out.push(sha256.clone());
        }
        if let Some(ref rb) = entry.reapply_blob
            && !rb.sha256.is_empty()
        {
            out.push(rb.sha256.clone());
        }
    }
    Some(out)
}

/// True when `record` holds at least one applied recovery path that can be undone.
pub(super) fn record_has_revertable_recovery(record: &Obj) -> bool {
    let Some(rec) = record_turn_recovery(record) else {
        return false;
    };
    if rec.capture_error.is_some() {
        return false;
    }
    rec.paths.iter().any(|p| p.state == "applied" && p.is_revertable())
}

pub(super) type RecoveryStateUpdate = (String, String, Option<RecoveryBlobRef>, Option<Vec<String>>, bool);

/// Update `state` (and optionally `reapply_blob`, `created_dirs`, and `reapply_absent`) on matching `record["recovery"].paths` entries.
pub(super) fn write_recovery_states_in_record(record: &mut Obj, updates: &[RecoveryStateUpdate]) -> bool {
    let Some(mut rec) = record_turn_recovery(record) else {
        return false;
    };
    let mut changed = false;
    for (rel_path, target_state, maybe_reapply, maybe_created_dirs, reapply_absent) in updates {
        let key = native_path_lookup_key(rel_path);
        if let Some(entry) = rec.paths.iter_mut().find(|p| native_path_lookup_key(&p.rel_path) == key) {
            if entry.state != *target_state {
                entry.state = target_state.clone();
                if target_state == "applied" {
                    entry.reapply_absent = false;
                }
                changed = true;
            }
            if target_state == "reverted" && *reapply_absent && !entry.reapply_absent {
                entry.reapply_absent = true;
                changed = true;
            }
            if let Some(rb) = maybe_reapply
                && entry.reapply_blob.as_ref() != Some(rb)
            {
                entry.reapply_blob = Some(rb.clone());
                changed = true;
            }
            if let Some(dirs) = maybe_created_dirs
                && !dirs.is_empty()
                && entry.created_dirs != *dirs
            {
                entry.created_dirs = dirs.clone();
                changed = true;
            }
        }
    }
    if changed {
        record.insert("recovery".into(), turn_recovery_to_value(&rec));
        // Also mirror state onto matching `files` entries marked `handledByRecovery` so tool-file
        // views stay consistent with the unified path history.
        if let Some(files) = record.get_mut("files").and_then(Value::as_array_mut) {
            for (rel_path, target_state, _, _, _) in updates {
                let key = super::patch::exact_path_key(rel_path);
                for item in files.iter_mut() {
                    if let Some(obj) = item.as_object_mut()
                        && obj.get("handledByRecovery") == Some(&Value::Bool(true))
                        && super::patch::exact_path_key(obj_str(obj, "path")) == key
                    {
                        obj.insert("state".into(), Value::String(target_state.clone()));
                    }
                }
            }
        }
    }
    changed
}

/// Per-path forced recovery record update applied on undo-to-point install so Reapply restores
/// the user's exact pre-undo state (bytes or absence).
#[derive(Clone, Debug)]
pub(super) struct ForcedRecoveryRecordPatch {
    pub(super) rel_path: String,
    pub(super) start: RecoveryPathState,
    pub(super) reapply_blob: Option<RecoveryBlobRef>,
    pub(super) reapply_absent: bool,
    pub(super) promoted_tool_file: Option<String>,
}

/// Apply `patches` onto `record["recovery"]` (creating a `tracked` recovery block if needed when
/// promoting a tool-only entry), setting each patched entry to `"reverted"` with its pre-undo
/// reapply target and marking promoted `record["files"]` entries `handledByRecovery: true`.
pub(super) fn apply_forced_recovery_in_record(record: &mut Obj, root: &str, root_identity: &UndoRootIdentity, patches: &[ForcedRecoveryRecordPatch]) -> bool {
    if patches.is_empty() {
        return false;
    }
    let mut rec = record_turn_recovery(record).unwrap_or_else(|| TurnRecoveryRecord {
        root: root.to_owned(),
        kind: "tracked".to_owned(),
        root_identity: Some(root_identity.clone()),
        baseline_tree: String::new(),
        end_tree: String::new(),
        paths: Vec::new(),
        not_covered_scopes: not_covered_scopes_for_kind("tracked"),
        capture_error: None,
    });
    if rec.root.is_empty() {
        rec.root = root.to_owned();
    }
    if rec.root_identity.is_none() {
        rec.root_identity = Some(root_identity.clone());
    }

    let mut changed = false;
    for patch in patches {
        let key = native_path_lookup_key(&patch.rel_path);
        if let Some(entry) = rec.paths.iter_mut().find(|p| native_path_lookup_key(&p.rel_path) == key) {
            if entry.state != "reverted" {
                entry.state = "reverted".to_owned();
                changed = true;
            }
            if entry.reapply_blob != patch.reapply_blob {
                entry.reapply_blob = patch.reapply_blob.clone();
                changed = true;
            }
            if entry.reapply_absent != patch.reapply_absent {
                entry.reapply_absent = patch.reapply_absent;
                changed = true;
            }
        } else {
            let end_state = if patch.reapply_absent {
                RecoveryPathState::Absent
            } else if let Some(ref rb) = patch.reapply_blob {
                RecoveryPathState::Present { sha256: rb.sha256.clone(), size: rb.size, mode: Some(rb.mode), git_oid: None, blob_stored: true }
            } else {
                RecoveryPathState::Absent
            };
            let status = match (&patch.start, &end_state) {
                (RecoveryPathState::Absent, RecoveryPathState::Present { .. }) => "A",
                (RecoveryPathState::Present { .. }, RecoveryPathState::Absent) => "D",
                _ => "M",
            }
            .to_owned();
            rec.paths.push(RecoveryPathEntry {
                rel_path: patch.rel_path.clone(),
                start: patch.start.clone(),
                end: end_state,
                exactness: Some(RecoveryExactness::ExactRaw),
                clean_tracked_at_start: false,
                mixed_with_tool_edit: patch.promoted_tool_file.is_some(),
                created_dirs: Vec::new(),
                reapply_blob: patch.reapply_blob.clone(),
                reapply_absent: patch.reapply_absent,
                // No recovery entry holds this key, so the path is the tool record's, whose start the
                // tool read through the filesystem's own case folding.
                no_start_case_alias: true,
                state: "reverted".to_owned(),
                status,
            });
            changed = true;
        }
    }

    if let Some(files) = record.get_mut("files").and_then(Value::as_array_mut) {
        for patch in patches {
            let mirror_key = super::patch::exact_path_key(&patch.rel_path);
            let promoted_key = patch.promoted_tool_file.as_deref().map(super::patch::exact_path_key);
            for item in files.iter_mut() {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                let item_key = super::patch::exact_path_key(obj_str(obj, "path"));
                if promoted_key.as_deref() == Some(item_key.as_str()) {
                    if obj.get("handledByRecovery") != Some(&Value::Bool(true)) {
                        obj.insert("handledByRecovery".into(), Value::Bool(true));
                        changed = true;
                    }
                    if obj_str(obj, "state") != "reverted" {
                        obj.insert("state".into(), Value::String("reverted".into()));
                        changed = true;
                    }
                } else if obj.get("handledByRecovery") == Some(&Value::Bool(true)) && item_key == mirror_key && obj_str(obj, "state") != "reverted" {
                    obj.insert("state".into(), Value::String("reverted".into()));
                    changed = true;
                }
            }
        }
    }

    if changed {
        record.insert("recovery".into(), turn_recovery_to_value(&rec));
    }
    changed
}

/// Undo `apply_forced_recovery_in_record` during undo-to-point rollback: removes promoted
/// recovery entries and restores `files` entries to `"applied"` without `handledByRecovery`;
/// restores pre-existing recovery entries to `"applied"` with cleared reapply fields.
pub(super) fn rollback_forced_recovery_in_record(record: &mut Obj, patches: &[(String, Option<String>)]) -> bool {
    if patches.is_empty() {
        return false;
    }
    let mut changed = false;
    if let Some(mut rec) = record_turn_recovery(record) {
        let mut rec_changed = false;
        for (rel_path, promoted_tool_file) in patches {
            let key = native_path_lookup_key(rel_path);
            if promoted_tool_file.is_some() {
                let before = rec.paths.len();
                rec.paths.retain(|p| native_path_lookup_key(&p.rel_path) != key);
                if rec.paths.len() != before {
                    rec_changed = true;
                }
            } else if let Some(entry) = rec.paths.iter_mut().find(|p| native_path_lookup_key(&p.rel_path) == key) {
                if entry.state != "applied" {
                    entry.state = "applied".to_owned();
                    rec_changed = true;
                }
                if entry.reapply_blob.is_some() {
                    entry.reapply_blob = None;
                    rec_changed = true;
                }
                if entry.reapply_absent {
                    entry.reapply_absent = false;
                    rec_changed = true;
                }
            }
        }
        if rec_changed {
            record.insert("recovery".into(), turn_recovery_to_value(&rec));
            changed = true;
        }
    }
    if let Some(files) = record.get_mut("files").and_then(Value::as_array_mut) {
        for (rel_path, promoted_tool_file) in patches {
            let mirror_key = super::patch::exact_path_key(rel_path);
            let promoted_key = promoted_tool_file.as_deref().map(super::patch::exact_path_key);
            for item in files.iter_mut() {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                let item_key = super::patch::exact_path_key(obj_str(obj, "path"));
                if promoted_key.as_deref() == Some(item_key.as_str()) {
                    if obj.remove("handledByRecovery").is_some() {
                        changed = true;
                    }
                    if obj_str(obj, "state") != "applied" {
                        obj.insert("state".into(), Value::String("applied".into()));
                        changed = true;
                    }
                } else if obj.get("handledByRecovery") == Some(&Value::Bool(true)) && item_key == mirror_key && obj_str(obj, "state") != "applied" {
                    obj.insert("state".into(), Value::String("applied".into()));
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Native path lookup key: exact untrimmed string on Unix, exact untrimmed on Windows (case
/// conflicts are handled separately by `recovery_fs`).
fn native_path_lookup_key(rel_path: &str) -> String {
    if cfg!(windows) { rel_path.to_lowercase() } else { rel_path.to_owned() }
}

fn parse_git_mode(mode: Option<&str>) -> u32 {
    match mode {
        Some("100755") => 0o755,
        _ => 0o644,
    }
}

fn is_gitignore_path(rel_path: &str) -> bool {
    rel_path == ".gitignore" || rel_path.ends_with("/.gitignore")
}

/// RAII pin protecting one recovery blob digest from concurrent GC while in flight or being read.
pub(super) struct RecoveryBlobPin {
    inner: Arc<Inner>,
    sha256: String,
}

impl RecoveryBlobPin {
    pub(super) fn acquire(inner: &Arc<Inner>, sha256: String) -> Self {
        {
            let mut map = inner.in_flight_recovery_blobs.lock().unwrap_or_else(|e| e.into_inner());
            *map.entry(sha256.clone()).or_insert(0) += 1;
            inner.recovery_blob_pin_epoch.fetch_add(1, Ordering::SeqCst);
        }
        Self { inner: Arc::clone(inner), sha256 }
    }
}

impl Drop for RecoveryBlobPin {
    fn drop(&mut self) {
        let mut map = self.inner.in_flight_recovery_blobs.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&self.sha256).copied().unwrap_or(0) {
            0 | 1 => {
                map.remove(&self.sha256);
            }
            n => {
                map.insert(self.sha256.clone(), n - 1);
            }
        }
    }
}

/// Tracks reserved bytes for a single turn's recovery capture before blobs are written.
/// Enforces per-file, per-path, and single-turn caps (`max_turn_bytes.min(max_session_bytes)`);
/// cross-turn session retention is enforced newest-wins on publish via oldest-turn blob eviction.
struct TurnBudgetTracker {
    max_file_bytes: u64,
    max_turn_bytes: u64,
    max_turn_paths: usize,
    reserved_bytes: u64,
    captured_paths: usize,
    seen_blobs: HashSet<String>,
}

impl TurnBudgetTracker {
    fn new(max_file_bytes: u64, max_turn_bytes: u64, max_turn_paths: usize, max_session_bytes: u64) -> Self {
        Self {
            max_file_bytes,
            max_turn_bytes: max_turn_bytes.min(max_session_bytes),
            max_turn_paths,
            reserved_bytes: 0,
            captured_paths: 0,
            seen_blobs: HashSet::new(),
        }
    }

    fn reserve_path(&mut self) -> bool {
        if self.captured_paths >= self.max_turn_paths {
            return false;
        }
        self.captured_paths += 1;
        true
    }

    fn reserve_blob(&mut self, sha256: &str, size: u64) -> Result<(), RecoveryExcludedReason> {
        if size > self.max_file_bytes {
            return Err(RecoveryExcludedReason::OverSizeLimit);
        }
        if self.seen_blobs.contains(sha256) {
            return Ok(());
        }
        if self.reserved_bytes.saturating_add(size) > self.max_turn_bytes {
            return Err(RecoveryExcludedReason::BudgetExceeded);
        }
        self.reserved_bytes = self.reserved_bytes.saturating_add(size);
        self.seen_blobs.insert(sha256.to_owned());
        Ok(())
    }
}

fn stored_recovery_blobs(rec: &TurnRecoveryRecord) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for p in &rec.paths {
        if let RecoveryPathState::Present { sha256, size, blob_stored: true, .. } = &p.start
            && !sha256.is_empty()
        {
            out.entry(sha256.clone()).or_insert(*size);
        }
        if let Some(ref rb) = p.reapply_blob
            && !rb.sha256.is_empty()
        {
            out.entry(rb.sha256.clone()).or_insert(rb.size);
        }
    }
    out
}

fn strip_recovery_blobs_in_record(record: &mut Obj) -> bool {
    let Some(mut rec) = record_turn_recovery(record) else {
        return false;
    };
    let mut changed = false;
    let mut evicted_keys: HashSet<String> = HashSet::new();
    for entry in &mut rec.paths {
        if entry.reapply_blob.is_some() {
            entry.reapply_blob = None;
            changed = true;
        }
        let start_evicted = match &mut entry.start {
            RecoveryPathState::Present { blob_stored, git_oid, .. } if *blob_stored => {
                if entry.clean_tracked_at_start && git_oid.as_deref().is_some_and(|o| !o.is_empty()) {
                    *blob_stored = false;
                    entry.exactness = None;
                    changed = true;
                    false
                } else {
                    true
                }
            }
            _ => false,
        };
        if start_evicted {
            entry.start = RecoveryPathState::Excluded {
                reason: RecoveryExcludedReason::BudgetExceeded,
                detail: "recovery blob evicted to stay within session budget".to_owned(),
            };
            entry.exactness = None;
            evicted_keys.insert(super::patch::exact_path_key(&entry.rel_path));
            changed = true;
        }
    }
    if changed {
        record.insert("recovery".into(), turn_recovery_to_value(&rec));
        if !evicted_keys.is_empty()
            && let Some(files) = record.get_mut("files").and_then(Value::as_array_mut)
        {
            for item in files.iter_mut() {
                if let Some(obj) = item.as_object_mut()
                    && obj.get("handledByRecovery") == Some(&Value::Bool(true))
                    && evicted_keys.contains(&super::patch::exact_path_key(obj_str(obj, "path")))
                {
                    obj.insert("revertable".into(), Value::Bool(false));
                    obj.insert("reason".into(), Value::String("recovery blob evicted to stay within session budget".into()));
                }
            }
        }
    }
    changed
}

fn readonly_git_options(max_bytes: Option<u64>) -> GitOptions {
    GitOptions { max_bytes, extra_env: vec![("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned())], ..GitOptions::default() }
}

/// Whether the file's last edit-tool step ended at `end_state`.
fn tool_end_matches(file_obj: &Obj, end_state: &RecoveryPathState) -> bool {
    let last = file_obj.get("stepFingerprints").and_then(Value::as_array).and_then(|steps| steps.last()).and_then(Value::as_object).unwrap_or(file_obj);
    let absent = last.get("endState").and_then(Value::as_str) == Some("absent") || last.get("endAbsent").and_then(Value::as_bool).unwrap_or(false);
    let sha = last.get("endSha256").and_then(Value::as_str).filter(|sha| !sha.is_empty());
    match end_state {
        RecoveryPathState::Absent => absent,
        RecoveryPathState::Present { sha256, .. } => !absent && sha == Some(sha256.as_str()),
        RecoveryPathState::Excluded { .. } => false,
    }
}

/// Check whether `tool_file` (an entry in `record["files"]`) has contiguous edit-tool segments
/// that fully explain the transition from `start_state` to `end_state` with no shell change
/// before, between, or after the tool edits.
fn tool_segments_fully_explain_path(file_obj: &Obj, start_state: &RecoveryPathState, end_state: &RecoveryPathState) -> bool {
    if file_obj.get("revertable") != Some(&Value::Bool(true)) {
        return false;
    }
    let state_matches_fp = |state: &RecoveryPathState, sha_opt: Option<&str>, absent_flag: bool| -> bool {
        match state {
            RecoveryPathState::Absent => absent_flag,
            RecoveryPathState::Present { sha256, .. } => !absent_flag && sha_opt == Some(sha256.as_str()),
            RecoveryPathState::Excluded { .. } => false,
        }
    };
    fn read_side<'a>(obj: &'a Obj, state_key: &str, absent_key: &str, sha_key: &str) -> Option<(Option<&'a str>, bool)> {
        let absent = obj.get(state_key).and_then(Value::as_str) == Some("absent") || obj.get(absent_key).and_then(Value::as_bool).unwrap_or(false);
        let sha = obj.get(sha_key).and_then(Value::as_str).filter(|s| !s.is_empty());
        if !absent && sha.is_none() {
            return None;
        }
        Some((sha, absent))
    }

    if let Some(steps) = file_obj.get("stepFingerprints").and_then(Value::as_array)
        && !steps.is_empty()
    {
        let mut parsed: Vec<(Option<&str>, bool, Option<&str>, bool)> = Vec::with_capacity(steps.len());
        for s in steps {
            let Some(o) = s.as_object() else { return false };
            let Some((s_sha, s_abs)) = read_side(o, "startState", "startAbsent", "startSha256") else { return false };
            let Some((e_sha, e_abs)) = read_side(o, "endState", "endAbsent", "endSha256") else { return false };
            parsed.push((s_sha, s_abs, e_sha, e_abs));
        }
        // Check adjacent segment continuity (any gap means a shell/external edit intervened).
        for win in parsed.windows(2) {
            if win[0].2 != win[1].0 || win[0].3 != win[1].1 {
                return false;
            }
        }
        let first = parsed[0];
        let last = *parsed.last().unwrap();
        return state_matches_fp(start_state, first.0, first.1) && state_matches_fp(end_state, last.2, last.3);
    }

    let Some((s_sha, s_abs)) = read_side(file_obj, "startState", "startAbsent", "startSha256") else {
        return false;
    };
    let Some((e_sha, e_abs)) = read_side(file_obj, "endState", "endAbsent", "endSha256") else {
        return false;
    };
    state_matches_fp(start_state, s_sha, s_abs) && state_matches_fp(end_state, e_sha, e_abs)
}

impl Inner {
    fn recovery_budgets(&self) -> (u64, u64, usize, u64) {
        #[cfg(test)]
        if let Some(hooks) = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone()
            && let Some(ref ov) = hooks.budget_override
        {
            return (
                ov.max_file_bytes.unwrap_or(RECOVERY_MAX_FILE_BYTES),
                ov.max_turn_bytes.unwrap_or(RECOVERY_MAX_TURN_BYTES),
                ov.max_turn_paths.unwrap_or(RECOVERY_MAX_TURN_PATHS),
                ov.max_session_bytes.unwrap_or(RECOVERY_MAX_SESSION_BYTES),
            );
        }
        (RECOVERY_MAX_FILE_BYTES, RECOVERY_MAX_TURN_BYTES, RECOVERY_MAX_TURN_PATHS, RECOVERY_MAX_SESSION_BYTES)
    }

    #[cfg(test)]
    fn take_crash_point(&self, expected: RecoveryCrashPoint) -> bool {
        let Some(hooks) = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return false;
        };
        let mut slot = hooks.crash_at.lock().unwrap_or_else(|e| e.into_inner());
        if *slot == Some(expected) {
            *slot = None;
            true
        } else {
            false
        }
    }

    /// Marks the first tool dispatch of `checkpoint_id`: any background start raw-byte copy that
    /// has not finished before this instant will not be admitted. Lock-free and synchronous.
    pub(super) fn note_turn_tool_dispatch(&self, session_id: &str, checkpoint_id: &str) {
        let owner = clean(session_id);
        if owner.is_empty() {
            return;
        }
        let cp = clean(checkpoint_id);
        let tracker = {
            let reg = self.reg();
            reg.trackers.get(owner).cloned()
        };
        if let Some(t) = tracker
            && (cp.is_empty() || clean(&t.meta.checkpoint_id) == cp)
            && let Some(sr) = t.start_recovery()
        {
            sr.mark_tool_dispatched();
        }
    }

    /// Defensive cutoff when a file tool records directly (e.g. unit tests bypassing `ReviewGate`).
    pub(super) fn mark_active_tracker_tool_dispatched(&self, session_id: &str) {
        let owner = clean(session_id);
        if owner.is_empty() {
            return;
        }
        let tracker = {
            let reg = self.reg();
            let direct = reg.trackers.get(owner).cloned();
            match direct {
                Some(t) => match &t.meta.owner_session_id {
                    Some(lead) => reg.trackers.get(lead).cloned().or(Some(t)),
                    None => Some(t),
                },
                None => None,
            }
        };
        if let Some(t) = tracker
            && let Some(sr) = t.start_recovery()
        {
            sr.mark_tool_dispatched();
        }
    }

    /// Spawns the asynchronous turn-start raw-byte copy for dirty tracked and untracked files.
    /// Installs the state at once and copies in a background task, so no command or tool call waits for it.
    pub(super) fn spawn_start_raw_capture(self: &Arc<Self>, owner: String, tracker: Arc<Tracker>, snapshot: Arc<dyn WorktreeBase>) {
        let root = snapshot.root();
        let baseline_tree = snapshot.baseline_tree();
        if root.is_empty() || baseline_tree.is_empty() {
            return;
        }
        let start_excluded = snapshot.capture_excluded();
        let start_non_utf8 = snapshot.non_utf8_excluded();
        let sr = Arc::new(StartRecoveryState::new(root.clone(), baseline_tree, start_excluded, start_non_utf8));
        let (done_tx, done_rx) = tokio::sync::watch::channel(false);
        *sr.background_done.lock().unwrap_or_else(|e| e.into_inner()) = Some(done_rx);
        tracker.set_start_recovery(Some(Arc::clone(&sr)));

        let inner = Arc::clone(self);
        mixdog_rt::spawn("turn_review.start_raw_capture", mixdog_rt::TaskClass::Work, async move {
            inner.run_start_raw_capture(&owner, &tracker, &sr).await;
            let _ = done_tx.send(true);
        });
    }

    async fn run_start_raw_capture(self: &Arc<Self>, owner: &str, tracker: &Arc<Tracker>, sr: &Arc<StartRecoveryState>) {
        #[cfg(test)]
        {
            let hooks = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(hooks) = hooks {
                if let Some(ref entered) = hooks.start_raw_capture_entered {
                    entered.notify_waiters();
                }
                if let Some(ref barrier) = hooks.before_start_raw_capture {
                    barrier.notified().await;
                }
            }
        }

        if sr.background_cancelled.load(Ordering::SeqCst) || self.tracker_discarded(owner, tracker) {
            return;
        }

        let Some(scan) = self.worktrees.dirty_and_untracked_paths(&sr.root).await else {
            return;
        };
        let eol_dirty = self.worktrees.raw_eol_changed_tracked_paths(&sr.root).await;

        {
            let mut tracked = sr.tracked_keys.lock().unwrap_or_else(|e| e.into_inner());
            *tracked = scan.tracked_keys.clone();
        }
        let mut capture_list: Vec<String> = Vec::new();
        let mut capture_seen: HashSet<String> = HashSet::new();
        {
            let mut untracked = sr.untracked_at_start.lock().unwrap_or_else(|e| e.into_inner());
            let mut dirty = sr.dirty_keys_at_start.lock().unwrap_or_else(|e| e.into_inner());
            for (_, opt_rel) in &scan.dirty_or_untracked {
                if let Some(rel) = opt_rel {
                    let key = super::shadow::shadow_key(rel);
                    dirty.insert(key.clone());
                    if !scan.tracked_keys.contains(&key) {
                        untracked.push(rel.clone());
                    }
                    if capture_seen.insert(native_path_lookup_key(rel)) {
                        capture_list.push(rel.clone());
                    }
                }
            }
            for rel in &eol_dirty {
                let key = super::shadow::shadow_key(rel);
                dirty.insert(key);
                if capture_seen.insert(native_path_lookup_key(rel)) {
                    capture_list.push(rel.clone());
                }
            }
        }

        if sr.first_tool_dispatched.load(Ordering::SeqCst) || sr.background_cancelled.load(Ordering::SeqCst) {
            return;
        }

        let root_for_id = sr.root.clone();
        let root_id = match self.run_recovery_read(move || recovery_fs::capture_root(&root_for_id, "git")).await {
            Ok(Ok(id)) => id,
            _ => return,
        };

        let (max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes) = self.recovery_budgets();
        let mut budget = TurnBudgetTracker::new(max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes);

        for rel_path in capture_list {
            if sr.first_tool_dispatched.load(Ordering::SeqCst) || sr.background_cancelled.load(Ordering::SeqCst) || self.tracker_discarded(owner, tracker) {
                break;
            }
            if recovery_fs::validate_native_rel_path(&rel_path).is_err() {
                continue;
            }
            if !budget.reserve_path() {
                break;
            }
            let rid = root_id.clone();
            let rp = rel_path.clone();
            let read_res = match self.run_recovery_read(move || recovery_fs::read_stable_start_file(&rid, &rp, max_file_bytes)).await {
                Ok(res) => res,
                Err(_) => continue,
            };
            let StableReadResult::Captured { bytes, sha256, size, mode } = read_res else {
                continue;
            };
            if sr.first_tool_dispatched.load(Ordering::SeqCst) || sr.background_cancelled.load(Ordering::SeqCst) {
                break;
            }
            // Reject any file whose live bytes no longer match the synchronous turn-start
            // `baseline_tree` (even after LF normalization) so a fast post-`begin_turn` shell
            // write can never poison turn-start raw copies.
            let Some(base_raw) = self.worktrees.read_shadow_blob_raw(&sr.root, &sr.baseline_tree, &rel_path, max_file_bytes).await else {
                continue;
            };
            if bytes != base_raw && recovery_fs::sha256_lf_normalized_hex(&bytes) != recovery_fs::sha256_lf_normalized_hex(&base_raw) {
                continue;
            }
            if sr.first_tool_dispatched.load(Ordering::SeqCst) || sr.background_cancelled.load(Ordering::SeqCst) {
                break;
            }
            if budget.reserve_blob(&sha256, size).is_err() {
                continue;
            }
            let pin = RecoveryBlobPin::acquire(self, sha256.clone());
            if self.write_recovery_blob_durable(&sha256, &bytes).await.is_err() {
                continue;
            }
            // Admit ONLY if the copy completed before the first tool dispatch of the turn.
            if sr.first_tool_dispatched.load(Ordering::SeqCst) || sr.background_cancelled.load(Ordering::SeqCst) {
                drop(pin);
                self.gc_unreferenced_recovery_blobs().await;
                break;
            }
            #[cfg(test)]
            {
                let hooks = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(hooks) = hooks {
                    if let Some(ref entered) = hooks.start_capture_before_admit_entered {
                        entered.notify_one();
                    }
                    if let Some(ref barrier) = hooks.before_start_capture_admit {
                        barrier.notified().await;
                    }
                }
            }
            if !sr.try_admit_raw_copy(native_path_lookup_key(&rel_path), AdmittedRawCopy { sha256, size, mode }, pin) {
                self.gc_unreferenced_recovery_blobs().await;
                break;
            }
        }
    }

    /// Enforce the per-session recovery blob byte cap newest-wins by trimming recovery blobs from
    /// the oldest turns first (never touching `keep_checkpoint_ids`) and garbage-collecting any
    /// unreferenced blob files. Returns `true` if any older turn was trimmed and GC ran.
    pub(super) async fn evict_oldest_session_recovery_blobs(&self, owner: &str, keep_checkpoint_ids: &[&str]) -> bool {
        let (_, _, _, max_session_bytes) = self.recovery_budgets();
        if self.store.session_recovery_blob_bytes(owner).await <= max_session_bytes {
            return false;
        }
        let records = self.store.load_turn_change_records(owner).await;
        let keep: HashSet<&str> = keep_checkpoint_ids.iter().copied().collect();

        let mut per_record: Vec<(String, HashMap<String, u64>, bool)> = Vec::new();
        let mut sha_refs: HashMap<String, (u64, usize)> = HashMap::new();
        let mut kept_shas: HashSet<String> = HashSet::new();
        for rec_obj in records.iter() {
            let Some(tr) = record_turn_recovery(rec_obj) else {
                continue;
            };
            let blobs = stored_recovery_blobs(&tr);
            if blobs.is_empty() {
                continue;
            }
            let cp_id = clean(obj_str(rec_obj, "checkpointId")).to_owned();
            let is_kept = keep.contains(cp_id.as_str());
            for (sha, size) in &blobs {
                let entry = sha_refs.entry(sha.clone()).or_insert((*size, 0));
                entry.1 += 1;
                if is_kept {
                    kept_shas.insert(sha.clone());
                }
            }
            per_record.push((cp_id, blobs, is_kept));
        }

        let mut total_bytes: u64 = sha_refs.values().map(|(size, _)| *size).fold(0u64, u64::saturating_add);
        if total_bytes <= max_session_bytes {
            return false;
        }

        let mut evicted_any = false;
        for (cp_id, blobs, is_kept) in per_record {
            if total_bytes <= max_session_bytes {
                break;
            }
            if is_kept || !blobs.keys().any(|sha| !kept_shas.contains(sha)) {
                continue;
            }
            if let Ok(Some(_)) = self.store.update_turn_change_record_obj(owner, &cp_id, strip_recovery_blobs_in_record).await {
                evicted_any = true;
                for sha in blobs.keys() {
                    if let Some((size, count)) = sha_refs.get_mut(sha) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            total_bytes = total_bytes.saturating_sub(*size);
                        }
                    }
                }
            }
        }
        if evicted_any {
            self.gc_unreferenced_recovery_blobs().await;
        }
        evicted_any
    }

    /// Write a content-addressed recovery blob durably (fsynced + atomic rename).
    pub(super) async fn write_recovery_blob_durable(&self, sha256: &str, bytes: &[u8]) -> Result<(), String> {
        let dir = recovery_blobs_dir(self.store.root());
        let target = recovery_blob_path(self.store.root(), sha256);
        let data = bytes.to_vec();
        let unlink_lock = Arc::clone(&self.recovery_blob_unlink_lock);
        self.run_recovery_write(move || {
            std::fs::create_dir_all(&dir).map_err(|e| format!("create recovery-blobs dir: {e}"))?;
            {
                let _g = unlink_lock.lock().unwrap_or_else(|e| e.into_inner());
                if let Ok(meta) = std::fs::symlink_metadata(&target)
                    && meta.is_file()
                    && meta.len() == data.len() as u64
                {
                    return Ok(());
                }
            }
            fs_ops::write_durable_atomic(&target, &data).map_err(|e| format!("write recovery blob: {e}"))?;
            let _ = fs_ops::sync_dir(&dir);
            Ok(())
        })
        .await?
    }

    /// Write a durable intent record atomically (fsynced + dir synced).
    async fn write_intent_durable(&self, intent: &RecoveryIntentRecord) -> Result<(), String> {
        let dir = recovery_intents_dir(self.store.root());
        let target = recovery_intent_path(self.store.root(), &intent.session_id, &intent.checkpoint_id);
        let bytes = serde_json::to_vec(intent).map_err(|e| format!("serialize recovery intent: {e}"))?;
        self.run_recovery_write(move || {
            std::fs::create_dir_all(&dir).map_err(|e| format!("create recovery-intents dir: {e}"))?;
            fs_ops::write_durable_atomic(&target, &bytes).map_err(|e| format!("write recovery intent: {e}"))?;
            let _ = fs_ops::sync_dir(&dir);
            Ok(())
        })
        .await?
    }

    async fn remove_intent_durable(&self, session_id: &str, checkpoint_id: &str) {
        let dir = recovery_intents_dir(self.store.root());
        let target = recovery_intent_path(self.store.root(), session_id, checkpoint_id);
        let _ = self
            .run_recovery_write(move || {
                let _ = std::fs::remove_file(&target);
                let _ = fs_ops::sync_dir(&dir);
            })
            .await;
    }

    /// Read the cached on-disk stat byte size of `rel_path` from the user's `.git/index`
    /// (strictly read-only, `--no-optional-locks`, `GIT_OPTIONAL_LOCKS=0`). Returns `Some(size)`
    /// only when the index entry's blob OID matches `expected_oid` (if provided), so a mid-turn
    /// `git add` never misleads pre-turn line-ending disambiguation.
    async fn read_index_entry_size_readonly(&self, root: &str, rel_path: &str, expected_oid: Option<&str>) -> Option<u64> {
        if clean(root).is_empty() || rel_path.is_empty() {
            return None;
        }
        let args = vec![
            "--no-optional-locks".to_owned(),
            "-c".to_owned(),
            "core.quotepath=false".to_owned(),
            "ls-files".to_owned(),
            "--stage".to_owned(),
            "--debug".to_owned(),
            "--".to_owned(),
            rel_path.to_owned(),
        ];
        let opts = readonly_git_options(Some(64 * 1024));
        let out = self.git.run_with(root, &args, Vec::new(), &opts).await.ok()?;
        if out.code != 0 {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut matched_oid = false;
        for line in text.lines() {
            if !line.starts_with("  ") {
                matched_oid = false;
                if let Some((meta, _path)) = line.split_once('\t') {
                    let mut parts = meta.split_whitespace();
                    let _mode = parts.next();
                    let oid = parts.next().unwrap_or("");
                    let stage = parts.next().unwrap_or("");
                    if stage == "0" && expected_oid.is_none_or(|e| e == oid) {
                        matched_oid = true;
                    }
                }
            } else if matched_oid
                && let Some(rest) = line.trim_start().strip_prefix("size:")
                && let Some(num) = rest.split_whitespace().next()
                && let Ok(size) = num.parse::<u64>()
            {
                return Some(size);
            }
        }
        None
    }

    /// Read a clean tracked blob directly from the user's repository (strictly read-only,
    /// `--no-optional-locks`, `GIT_OPTIONAL_LOCKS=0`) when the blob did not fit the seal budget.
    async fn read_user_repo_git_blob_readonly(&self, root: &str, rel_path: &str, git_oid: &str) -> Option<Vec<u8>> {
        let (max_file_bytes, _, _, _) = self.recovery_budgets();
        if clean(root).is_empty() || rel_path.is_empty() || clean(git_oid).is_empty() {
            return None;
        }
        let opts = readonly_git_options(Some(max_file_bytes.saturating_add(1)));
        let filtered_args =
            vec!["--no-optional-locks".to_owned(), "cat-file".to_owned(), "--filters".to_owned(), format!("--path={rel_path}"), git_oid.to_owned()];
        let raw_args = vec!["--no-optional-locks".to_owned(), "cat-file".to_owned(), "blob".to_owned(), git_oid.to_owned()];
        let filtered = self
            .git
            .run_with(root, &filtered_args, Vec::new(), &opts)
            .await
            .ok()
            .filter(|o| o.code == 0 && o.stdout.len() as u64 <= max_file_bytes)
            .map(|o| o.stdout);
        let raw = self
            .git
            .run_with(root, &raw_args, Vec::new(), &opts)
            .await
            .ok()
            .filter(|o| o.code == 0 && o.stdout.len() as u64 <= max_file_bytes)
            .map(|o| o.stdout);
        match (raw, filtered) {
            (Some(r), Some(f)) if r == f => Some(r),
            (Some(r), Some(f)) => {
                if let Some(idx_size) = self.read_index_entry_size_readonly(root, rel_path, Some(git_oid)).await
                    && idx_size == r.len() as u64
                    && idx_size != f.len() as u64
                {
                    return Some(r);
                }
                Some(f)
            }
            (Some(r), None) => Some(r),
            (None, Some(f)) => Some(f),
            (None, None) => None,
        }
    }

    /// Read-only `git check-ignore --no-index -z --stdin` against the user's workspace.
    /// Returns `None` on Git failure so callers can fail closed rather than misclassifying ignored
    /// files as deletions.
    async fn check_ignored_paths_readonly(&self, root: &str, paths: &[String]) -> Option<HashSet<String>> {
        if paths.is_empty() || clean(root).is_empty() {
            return Some(HashSet::new());
        }
        let mut input = Vec::new();
        for p in paths {
            input.extend_from_slice(p.as_bytes());
            input.push(0);
        }
        let args = vec!["--no-optional-locks".to_owned(), "check-ignore".to_owned(), "--no-index".to_owned(), "-z".to_owned(), "--stdin".to_owned()];
        let opts = readonly_git_options(None);
        let out = self.git.run_with(root, &args, input, &opts).await.ok()?;
        if out.code != 0 && out.code != 1 {
            return None;
        }
        Some(out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).filter_map(|s| std::str::from_utf8(s).ok()).map(native_path_lookup_key).collect())
    }

    /// Check whether `paths` matched ALL `.gitignore` files (root and nested `sub/.gitignore`)
    /// stored in `baseline_tree` plus source `info/exclude`, without touching the user's `.git`.
    /// Returns `None` on failure (fail-closed).
    async fn check_paths_ignored_by_start_gitignore(&self, root: &str, baseline_tree: &str, paths: &[String]) -> Option<HashSet<String>> {
        if paths.is_empty() {
            return Some(HashSet::new());
        }
        let tmp_dir = self.store.root().join("tmp");
        self.worktrees.check_paths_ignored_in_tree(root, baseline_tree, &tmp_dir, paths, 0, 0).await
    }

    /// Read-only `git ls-tree -r -z HEAD` to know which paths are tracked and their HEAD OIDs
    /// when the background start scan did not finish before seal. Never touches `.git` locks.
    async fn read_head_tree_oids_readonly(&self, root: &str) -> HashMap<String, String> {
        let args: Vec<String> = ["--no-optional-locks", "-c", "core.quotepath=false", "ls-tree", "-r", "-z", "HEAD"].into_iter().map(str::to_owned).collect();
        let Ok(out) = self.git.run_with(root, &args, Vec::new(), &readonly_git_options(None)).await else {
            return HashMap::new();
        };
        if out.code != 0 {
            return HashMap::new();
        }
        let mut map = HashMap::new();
        for entry in out.stdout.split(|b| *b == 0) {
            let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let header = std::str::from_utf8(&entry[..tab]).unwrap_or("");
            let path = std::str::from_utf8(&entry[tab + 1..]).unwrap_or("");
            let mut parts = header.split_whitespace();
            let _mode = parts.next();
            let kind = parts.next();
            let oid = parts.next();
            if kind == Some("blob")
                && let Some(oid) = oid
                && !path.is_empty()
            {
                map.insert(super::shadow::shadow_key(path), oid.to_owned());
            }
        }
        map
    }

    /// The other spellings `baseline_tree` holds of each of `paths` (only paths that have one);
    /// `None` when the tree cannot be read.
    async fn start_spellings(&self, root: &str, baseline_tree: &str, paths: &[String]) -> Option<HashMap<String, Vec<String>>> {
        let tree = self.worktrees.tree_paths(root, baseline_tree).await?;
        let keys: HashSet<String> = paths.iter().map(|p| p.to_lowercase()).collect();
        let mut spellings: HashMap<String, Vec<String>> = HashMap::new();
        for start_path in tree {
            let key = start_path.to_lowercase();
            if keys.contains(&key) {
                spellings.entry(key).or_default().push(start_path);
            }
        }
        Some(
            paths
                .iter()
                .filter_map(|p| {
                    let others: Vec<String> = spellings.get(&p.to_lowercase())?.iter().filter(|s| *s != p).cloned().collect();
                    (!others.is_empty()).then(|| (p.clone(), others))
                })
                .collect(),
        )
    }

    /// A refusal for each of `paths` whose removal now would remove a file that existed at turn
    /// start under another spelling (`recovery_fs::live_case_alias`, asked of that path's own folder);
    /// every path is refused when the turn-start tree cannot be read.
    pub(super) async fn start_case_alias_refusals(&self, root: &str, baseline_tree: &str, paths: &[String]) -> HashMap<String, String> {
        if paths.is_empty() {
            return HashMap::new();
        }
        let Some(spellings) = self.start_spellings(root, baseline_tree, paths).await else {
            return paths
                .iter()
                .map(|p| (p.clone(), format!("the turn-start snapshot is unavailable, so {p} cannot be checked for another spelling it had at turn start")))
                .collect();
        };
        if spellings.is_empty() {
            return HashMap::new();
        }
        let root_path = PathBuf::from(root);
        let checked = spellings.clone();
        let refused = self
            .run_recovery_read(move || {
                checked
                    .into_iter()
                    .filter_map(|(p, others)| {
                        let detail = others.iter().find_map(|other| recovery_fs::live_case_alias(&root_path, &p, other))?;
                        Some((p, detail))
                    })
                    .collect::<HashMap<String, String>>()
            })
            .await;
        refused.unwrap_or_else(|e| {
            spellings.into_keys().map(|p| (p.clone(), format!("cannot check {p} for another spelling it had at turn start: {e}"))).collect()
        })
    }

    /// Compare turn-start and turn-end snapshots at seal and build the turn's `TurnRecoveryRecord`,
    /// returning GC pins for any newly written recovery blobs so the caller holds them until
    /// after the turn change record is durably persisted.
    /// Also marks mixed edit+shell paths in `stored_files` with `"handledByRecovery": true` so
    /// undo/reapply restores those paths as a whole from turn start rather than half-patch/half-blob.
    pub(super) async fn capture_turn_recovery_at_seal(
        self: &Arc<Self>,
        _owner: &str,
        tracker: &Tracker,
        root: &PatchRoot,
        stored_files: &mut [Value],
    ) -> (Option<TurnRecoveryRecord>, Vec<RecoveryBlobPin>) {
        // Atomically close background start capture admission (seal is the boundary; never delay
        // seal waiting on it) while keeping already-admitted start pins alive until publication.
        let sr = tracker.start_recovery();
        let admitted_map: HashMap<String, AdmittedRawCopy> = sr.as_ref().map(|s| s.close_admission_and_snapshot()).unwrap_or_default();

        #[cfg(test)]
        {
            let hooks = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(hooks) = hooks {
                if let Some(ref entered) = hooks.seal_recovery_entered {
                    entered.notify_one();
                }
                if let Some(ref barrier) = hooks.before_seal_recovery {
                    barrier.notified().await;
                }
            }
        }

        let mut seal_pins: Vec<RecoveryBlobPin> = Vec::new();

        if !root.git {
            return (
                Some(TurnRecoveryRecord {
                    root: root.root.clone(),
                    kind: "tracked".to_owned(),
                    root_identity: None,
                    baseline_tree: String::new(),
                    end_tree: String::new(),
                    paths: Vec::new(),
                    not_covered_scopes: not_covered_scopes_for_kind("tracked"),
                    capture_error: None,
                }),
                seal_pins,
            );
        }

        if tracker.contended() {
            let mut scopes = not_covered_scopes_for_kind("git");
            scopes.push(NotCoveredScope::SharedFolderCommandChanges);
            return (
                Some(TurnRecoveryRecord {
                    root: root.root.clone(),
                    kind: "git".to_owned(),
                    root_identity: None,
                    baseline_tree: String::new(),
                    end_tree: String::new(),
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error: None,
                }),
                seal_pins,
            );
        }

        let scopes = not_covered_scopes_for_kind("git");
        let is_closing = tracker.closing();

        let Some(snapshot) = tracker.snapshot() else {
            return (
                is_closing.then(|| TurnRecoveryRecord {
                    root: root.root.clone(),
                    kind: "git".to_owned(),
                    root_identity: None,
                    baseline_tree: String::new(),
                    end_tree: String::new(),
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error: Some(RecoveryExcludedReason::CaptureInterrupted),
                }),
                seal_pins,
            );
        };
        let snap_root = snapshot.root();
        let baseline_tree = snapshot.baseline_tree();
        let end_tree = snapshot.current_tree();
        if snap_root.is_empty() || baseline_tree.is_empty() {
            return (
                is_closing.then(|| TurnRecoveryRecord {
                    root: if snap_root.is_empty() { root.root.clone() } else { snap_root },
                    kind: "git".to_owned(),
                    root_identity: None,
                    baseline_tree,
                    end_tree,
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error: Some(RecoveryExcludedReason::CaptureInterrupted),
                }),
                seal_pins,
            );
        }

        if let Some(err) = snapshot.last_capture_error() {
            let err_lower = err.to_lowercase();
            let reason = if is_closing
                || err.contains("TURN_WORKTREE_SNAPSHOT_REMOVED")
                || err_lower.contains("interrupt")
                || err_lower.contains("cancel")
                || err_lower.contains("abort")
            {
                RecoveryExcludedReason::CaptureInterrupted
            } else {
                RecoveryExcludedReason::ScanFailed
            };
            return (
                Some(TurnRecoveryRecord {
                    root: snap_root,
                    kind: "git".to_owned(),
                    root_identity: None,
                    baseline_tree,
                    end_tree,
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error: Some(reason),
                }),
                seal_pins,
            );
        }

        let Some(diff_entries) = self.worktrees.diff_trees_raw(&snap_root, &baseline_tree, &end_tree).await else {
            return (
                Some(TurnRecoveryRecord {
                    root: snap_root,
                    kind: "git".to_owned(),
                    root_identity: None,
                    baseline_tree,
                    end_tree,
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error: Some(RecoveryExcludedReason::ScanFailed),
                }),
                seal_pins,
            );
        };

        let root_for_id = snap_root.clone();
        let root_identity = self.run_recovery_read(move || recovery_fs::capture_root(&root_for_id, "git")).await.ok().and_then(Result::ok);
        let Some(root_id) = root_identity.clone() else {
            // A folder recovery cannot work in (a file system it refuses) fails only a turn that changed something.
            let capture_error = (baseline_tree != end_tree).then_some(RecoveryExcludedReason::ScanFailed);
            return (
                Some(TurnRecoveryRecord {
                    root: snap_root,
                    kind: "git".to_owned(),
                    root_identity: None,
                    baseline_tree,
                    end_tree,
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error,
                }),
                seal_pins,
            );
        };

        let start_excluded = sr.as_ref().map(|s| s.start_excluded.clone()).unwrap_or_default();
        let start_non_utf8: HashSet<Vec<u8>> = sr.as_ref().map(|s| s.start_non_utf8.iter().cloned().collect()).unwrap_or_default();
        let end_excluded = snapshot.capture_excluded();
        let end_non_utf8 = snapshot.non_utf8_excluded();
        let (tracked_keys, dirty_keys_at_start, untracked_at_start) = match sr.as_ref() {
            Some(s) => (
                s.tracked_keys.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                s.dirty_keys_at_start.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                s.untracked_at_start.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            ),
            None => (HashSet::new(), HashSet::new(), Vec::new()),
        };

        // Always read `HEAD` OIDs read-only so `clean_tracked_at_start` is grounded in the
        // synchronous `baseline_tree` vs `HEAD` comparison and cannot be poisoned by a racing
        // background `git status` observing a fast post-`begin_turn` shell write.
        let head_oids = self.read_head_tree_oids_readonly(&snap_root).await;
        let tracked_keys = if tracked_keys.is_empty() && !head_oids.is_empty() { head_oids.keys().cloned().collect() } else { tracked_keys };
        let start_stat_dirty_keys: HashSet<String> = snapshot.start_stat_dirty_tracked().into_iter().map(|p| super::shadow::shadow_key(&p)).collect();

        // Index diff entries by native path key and collect non-UTF-8 diff paths so they are
        // reported honestly as not covered instead of silently skipped.
        let mut diff_by_key: HashMap<String, ShadowDiffEntry> = HashMap::new();
        let mut non_utf8_changed: Vec<Vec<u8>> = Vec::new();
        let mut gitignore_changed = false;
        for entry in diff_entries {
            if let Some(ref rel) = entry.rel_path {
                if is_gitignore_path(rel) {
                    gitignore_changed = true;
                }
                diff_by_key.insert(native_path_lookup_key(rel), entry);
            } else if !entry.raw_path.is_empty() && !non_utf8_changed.contains(&entry.raw_path) {
                non_utf8_changed.push(entry.raw_path);
            }
        }
        // Any non-UTF-8 path newly observed at seal (not already identical at turn start) is reported.
        let end_non_utf8_set: HashSet<Vec<u8>> = end_non_utf8.iter().cloned().collect();
        for raw in end_non_utf8.iter().chain(start_non_utf8.iter()) {
            let only_start = start_non_utf8.contains(raw) && !end_non_utf8_set.contains(raw);
            let only_end = end_non_utf8_set.contains(raw) && !start_non_utf8.contains(raw);
            if (only_start || only_end) && !non_utf8_changed.contains(raw) {
                non_utf8_changed.push(raw.clone());
            }
        }

        // Index tool-edited files in `stored_files` so we can detect mixed tool+shell histories.
        let mut tool_index_by_key: HashMap<String, usize> = HashMap::new();
        for (idx, val) in stored_files.iter().enumerate() {
            if let Some(obj) = val.as_object() {
                let path = obj_str(obj, "path");
                if !path.is_empty() {
                    tool_index_by_key.insert(change_path_key(path), idx);
                }
            }
        }

        // Detect LF-only ↔ CRLF-only changes on tracked files whose normalized Git blobs are equal:
        // combine user-index stat mismatches with tracked paths `diff-files` saw stat-dirty during
        // any turn refresh before `git add` refreshed the shadow index.
        let mut eol_changed_paths = self.worktrees.raw_eol_changed_tracked_paths(&snap_root).await;
        let mut eol_changed_keys: HashSet<String> = eol_changed_paths.iter().map(|p| native_path_lookup_key(p)).collect();
        for rel in snapshot.stat_dirty_tracked() {
            let key = native_path_lookup_key(&rel);
            if eol_changed_keys.insert(key) {
                eol_changed_paths.push(rel);
            }
        }

        // Collect all candidate paths whose state may differ between turn start and turn end:
        // 1. Every path in `diff_by_key`
        // 2. Every path in `eol_changed_paths` (LF ↔ CRLF changes under `core.autocrlf`)
        // 3. Paths in `start_excluded` or `end_excluded` ONLY when their excluded state/stamp differs
        //    between start and end (untouched pre-existing large files are skipped!)
        // 4. Every path in `stored_files` (to check for edit->shell->edit or edit->shell mismatches)
        // 5. If `.gitignore` changed, every untracked file that existed at turn start
        let mut candidate_paths: Vec<String> = Vec::new();
        let mut candidate_seen: HashSet<String> = HashSet::new();
        let mut push_cand = |rel: &str| {
            if !rel.is_empty() && candidate_seen.insert(native_path_lookup_key(rel)) {
                candidate_paths.push(rel.to_owned());
            }
        };
        for entry in diff_by_key.values() {
            if let Some(ref rel) = entry.rel_path {
                push_cand(rel);
            }
        }
        for rel in &eol_changed_paths {
            push_cand(rel);
        }
        for rel in start_excluded.keys().chain(end_excluded.keys()) {
            let key = native_path_lookup_key(rel);
            let s_ex = start_excluded.get(rel).or_else(|| start_excluded.iter().find(|(k, _)| native_path_lookup_key(k) == key).map(|(_, v)| v));
            let e_ex = end_excluded.get(rel).or_else(|| end_excluded.iter().find(|(k, _)| native_path_lookup_key(k) == key).map(|(_, v)| v));
            let untouched_excluded = !diff_by_key.contains_key(&key)
                && !tool_index_by_key.contains_key(&change_path_key(rel))
                && matches!((s_ex, e_ex), (Some(a), Some(b)) if a.reason == b.reason && a.stamp.is_some() && a.stamp == b.stamp);
            if !untouched_excluded {
                push_cand(rel);
            }
        }
        for val in stored_files.iter() {
            if let Some(obj) = val.as_object() {
                let p = obj_str(obj, "path");
                if !p.is_empty() {
                    push_cand(p);
                }
            }
        }
        if gitignore_changed {
            for rel in &untracked_at_start {
                push_cand(rel);
            }
        }
        candidate_paths.sort_by(|a, b| cmp_change_path(a, b));

        // Inspect all candidate paths on disk using a streaming SHA-256 reader (holds ZERO file
        // bytes in memory). Tool-edited candidates allow up to `TURN_CHANGE_FILE_PATCH_MAX_BYTES`
        // so tool-explained files > 2 MiB keep their own tool undo instead of hitting OverSizeLimit.
        let (max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes) = self.recovery_budgets();
        let tool_max_bytes = max_file_bytes.max(super::patch::TURN_CHANGE_FILE_PATCH_MAX_BYTES as u64);
        let cands_for_inspect: Vec<(String, u64)> = candidate_paths
            .iter()
            .map(|rel| {
                let limit = if tool_index_by_key.contains_key(&change_path_key(rel)) { tool_max_bytes } else { max_file_bytes };
                (rel.clone(), limit)
            })
            .collect();
        let rid_for_inspect = root_id.clone();
        let live_map: HashMap<String, recovery_fs::LiveInspectMeta> = match self
            .run_recovery_read(move || {
                let mut map = HashMap::with_capacity(cands_for_inspect.len());
                for (rel, limit) in cands_for_inspect {
                    let inspected = recovery_fs::inspect_live_meta(&rid_for_inspect, &rel, limit);
                    map.insert(native_path_lookup_key(&rel), inspected);
                }
                map
            })
            .await
        {
            Ok(m) => m,
            Err(_) => {
                return (
                    Some(TurnRecoveryRecord {
                        root: snap_root,
                        kind: "git".to_owned(),
                        root_identity: Some(root_id),
                        baseline_tree,
                        end_tree,
                        paths: Vec::new(),
                        not_covered_scopes: scopes,
                        capture_error: Some(RecoveryExcludedReason::ScanFailed),
                    }),
                    seal_pins,
                );
            }
        };

        // Check ignore-rule changes on any path that still exists on disk when reported `"D"` or
        // when any `.gitignore` (root or nested) changed during the turn.
        let mut check_now_ignored: Vec<String> = Vec::new();
        let mut check_was_ignored: Vec<String> = Vec::new();
        for rel in &candidate_paths {
            let key = native_path_lookup_key(rel);
            let diff = diff_by_key.get(&key);
            let live = live_map.get(&key);
            let exists_live = !matches!(live, None | Some(recovery_fs::LiveInspectMeta::Absent));
            if exists_live {
                if diff.is_some_and(|d| d.status == "D") || (gitignore_changed && !tracked_keys.contains(&super::shadow::shadow_key(rel))) {
                    check_now_ignored.push(rel.clone());
                }
                if gitignore_changed && diff.is_some_and(|d| d.status == "A") {
                    check_was_ignored.push(rel.clone());
                }
            }
        }
        let now_ignored_opt = self.check_ignored_paths_readonly(&snap_root, &check_now_ignored).await;
        let now_ignored_failed = now_ignored_opt.is_none() && !check_now_ignored.is_empty();
        let now_ignored = now_ignored_opt.unwrap_or_default();
        let was_ignored_opt = if gitignore_changed && !check_was_ignored.is_empty() {
            self.check_paths_ignored_by_start_gitignore(&snap_root, &baseline_tree, &check_was_ignored).await
        } else {
            Some(HashSet::new())
        };
        let was_ignored_failed = was_ignored_opt.is_none() && !check_was_ignored.is_empty();
        let was_ignored = was_ignored_opt.unwrap_or_default();

        let mut budget = TurnBudgetTracker::new(max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes);
        let mut out_entries: Vec<RecoveryPathEntry> = Vec::new();

        // Record any changed non-UTF-8 paths honestly as Excluded/NotCaptured (never skipped silently).
        for raw in non_utf8_changed {
            let mut hex = String::with_capacity(raw.len() * 2);
            for b in &raw {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            let display = format!("<non-utf8:{hex}>");
            out_entries.push(RecoveryPathEntry {
                rel_path: display,
                start: RecoveryPathState::Excluded {
                    reason: RecoveryExcludedReason::UnsafePath,
                    detail: "non-UTF-8 path cannot be safely restored".to_owned(),
                },
                end: RecoveryPathState::Excluded { reason: RecoveryExcludedReason::UnsafePath, detail: "non-UTF-8 path cannot be safely restored".to_owned() },
                exactness: None,
                clean_tracked_at_start: false,
                mixed_with_tool_edit: false,
                created_dirs: Vec::new(),
                reapply_blob: None,
                reapply_absent: false,
                no_start_case_alias: false,
                state: "applied".to_owned(),
                status: "X".to_owned(),
            });
        }

        // Recognize pure tool renames (`oldPath -> path` with `status == "R"`, `revertable == true`):
        // `diff_trees_raw` uses `--no-renames`, so a rename shows up as `"D"` at `oldPath` and `"A"`
        // at `path`. When `oldPath` transitions from the tool's start bytes to `Absent` and `path`
        // transitions from `Absent` to the tool's end bytes with no shell intervention or exclusion,
        // both paths are already fully explained by the single tool rename entry.
        let mut explained_rename_keys: HashSet<String> = HashSet::new();
        for val in stored_files.iter() {
            let Some(tool_obj) = val.as_object() else { continue };
            if obj_str(tool_obj, "status") != "R" {
                continue;
            }
            let old_path = obj_str(tool_obj, "oldPath");
            let new_path = obj_str(tool_obj, "path");
            if old_path.is_empty() || new_path.is_empty() || change_path_key(old_path) == change_path_key(new_path) {
                continue;
            }
            if tool_index_by_key.contains_key(&change_path_key(old_path)) {
                continue;
            }
            if recovery_fs::validate_native_rel_path(old_path).is_err() || recovery_fs::validate_native_rel_path(new_path).is_err() {
                continue;
            }
            let old_key = native_path_lookup_key(old_path);
            let new_key = native_path_lookup_key(new_path);
            let diff_old = diff_by_key.get(&old_key);
            let diff_new = diff_by_key.get(&new_key);
            let is_submodule =
                |d: Option<&ShadowDiffEntry>| d.is_some_and(|d| d.old_mode.as_deref() == Some("160000") || d.new_mode.as_deref() == Some("160000"));
            if is_submodule(diff_old) || is_submodule(diff_new) {
                continue;
            }
            if tool_obj.get("revertable") != Some(&Value::Bool(true)) {
                let is_omitted_entry = super::patch::change_reason_code(tool_obj) == Some(super::patch::ChangeReasonCode::ContentOmitted);
                let old_deleted = diff_old.is_some_and(|d| d.status == "D" && d.new_oid.is_none());
                let new_unreadable = end_excluded.contains_key(new_path)
                    || matches!(
                        live_map.get(&new_key),
                        Some(recovery_fs::LiveInspectMeta::Unreadable { .. } | recovery_fs::LiveInspectMeta::SharingViolation { .. })
                    );
                if is_omitted_entry && old_deleted && new_unreadable {
                    explained_rename_keys.insert(old_key);
                    explained_rename_keys.insert(new_key);
                }
                continue;
            }
            let old_is_symlink = diff_old.is_some_and(|d| d.old_mode.as_deref() == Some("120000"));
            let new_is_symlink = diff_new.is_some_and(|d| d.new_mode.as_deref() == Some("120000"));
            let tool_start_is_symlink = tool_obj.get("startState").and_then(Value::as_str) == Some("symlink");
            let tool_end_is_symlink = tool_obj.get("endState").and_then(Value::as_str) == Some("symlink");
            if old_is_symlink != tool_start_is_symlink || new_is_symlink != tool_end_is_symlink {
                continue;
            }
            fn lookup_ex<'a>(map: &'a HashMap<String, super::ports::ExcludedPathEntry>, rel: &str, k: &str) -> Option<&'a super::ports::ExcludedPathEntry> {
                map.get(rel).or_else(|| map.iter().find(|(ek, _)| native_path_lookup_key(ek) == k).map(|(_, v)| v))
            }
            let start_ex_old = lookup_ex(&start_excluded, old_path, &old_key);
            let end_ex_old = lookup_ex(&end_excluded, old_path, &old_key);
            let start_ex_new = lookup_ex(&start_excluded, new_path, &new_key);
            let end_ex_new = lookup_ex(&end_excluded, new_path, &new_key);
            let old_became_ignored = (now_ignored.contains(&old_key)
                || (now_ignored_failed && check_now_ignored.iter().any(|p| native_path_lookup_key(p) == old_key)))
                && !tracked_keys.contains(&super::shadow::shadow_key(old_path));
            let old_was_ignored =
                was_ignored.contains(&old_key) || (was_ignored_failed && check_was_ignored.iter().any(|p| native_path_lookup_key(p) == old_key));
            let new_became_ignored = (now_ignored.contains(&new_key)
                || (now_ignored_failed && check_now_ignored.iter().any(|p| native_path_lookup_key(p) == new_key)))
                && !tracked_keys.contains(&super::shadow::shadow_key(new_path));
            let new_was_ignored =
                was_ignored.contains(&new_key) || (was_ignored_failed && check_was_ignored.iter().any(|p| native_path_lookup_key(p) == new_key));
            let has_non_size_ex = old_became_ignored
                || old_was_ignored
                || new_became_ignored
                || new_was_ignored
                || start_ex_old.is_some()
                || end_ex_old.is_some()
                || start_ex_new.is_some()
                || end_ex_new.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit);
            if has_non_size_ex {
                continue;
            }
            let old_absent_at_end = diff_old.is_some_and(|d| d.status == "D" && d.new_oid.is_none());
            let new_absent_at_start = diff_new.is_some_and(|d| d.status == "A" && d.new_oid.is_some()) && !admitted_map.contains_key(&new_key);
            if !old_absent_at_end || !new_absent_at_start {
                continue;
            }
            let end_git_mode = parse_git_mode(diff_new.and_then(|d| d.new_mode.as_deref()));
            let end_raw = self.worktrees.read_shadow_blob_raw(&snap_root, &end_tree, new_path, tool_max_bytes).await;
            let end_filt = self.worktrees.read_shadow_blob_filtered(&snap_root, &end_tree, new_path, tool_max_bytes).await;
            let new_end_state = match live_map.get(&new_key) {
                Some(recovery_fs::LiveInspectMeta::RegularFile { sha256, lf_sha256, size, mode, .. }) => {
                    let matches_raw = end_raw.as_ref().is_some_and(|b| b.len() as u64 == *size && recovery_fs::sha256_hex(b) == *sha256);
                    let matches_filt = end_filt.as_ref().is_some_and(|b| b.len() as u64 == *size && recovery_fs::sha256_hex(b) == *sha256);
                    let eol_active = end_raw.is_some() && end_filt.is_some() && end_raw != end_filt;
                    let matches_lf_norm = eol_active && end_raw.as_ref().is_some_and(|b| recovery_fs::sha256_lf_normalized_hex(b) == *lf_sha256);
                    if matches_raw || matches_filt || matches_lf_norm {
                        RecoveryPathState::Present {
                            sha256: sha256.clone(),
                            size: *size,
                            mode: Some(*mode),
                            git_oid: diff_new.and_then(|d| d.new_oid.clone()),
                            blob_stored: false,
                        }
                    } else if let Some(sealed_bytes) = end_filt.as_ref().or(end_raw.as_ref()) {
                        RecoveryPathState::Present {
                            sha256: recovery_fs::sha256_hex(sealed_bytes),
                            size: sealed_bytes.len() as u64,
                            mode: Some(end_git_mode),
                            git_oid: diff_new.and_then(|d| d.new_oid.clone()),
                            blob_stored: false,
                        }
                    } else {
                        continue;
                    }
                }
                _ => match end_filt.as_ref().or(end_raw.as_ref()) {
                    Some(sealed_bytes) => RecoveryPathState::Present {
                        sha256: recovery_fs::sha256_hex(sealed_bytes),
                        size: sealed_bytes.len() as u64,
                        mode: Some(end_git_mode),
                        git_oid: diff_new.and_then(|d| d.new_oid.clone()),
                        blob_stored: false,
                    },
                    None => continue,
                },
            };
            let old_git_mode = parse_git_mode(diff_old.and_then(|d| d.old_mode.as_deref()));
            let mut old_start_candidates: Vec<RecoveryPathState> = Vec::new();
            if let Some(admitted) = admitted_map.get(&old_key) {
                old_start_candidates.push(RecoveryPathState::Present {
                    sha256: admitted.sha256.clone(),
                    size: admitted.size,
                    mode: Some(admitted.mode),
                    git_oid: diff_old.and_then(|d| d.old_oid.clone()),
                    blob_stored: true,
                });
            } else {
                let raw = self.worktrees.read_shadow_blob_raw(&snap_root, &baseline_tree, old_path, tool_max_bytes).await;
                let filtered = self.worktrees.read_shadow_blob_filtered(&snap_root, &baseline_tree, old_path, tool_max_bytes).await;
                if let Some(ref bytes) = raw {
                    old_start_candidates.push(RecoveryPathState::Present {
                        sha256: recovery_fs::sha256_hex(bytes),
                        size: bytes.len() as u64,
                        mode: Some(old_git_mode),
                        git_oid: diff_old.and_then(|d| d.old_oid.clone()),
                        blob_stored: false,
                    });
                }
                if let Some(ref bytes) = filtered
                    && raw.as_ref() != Some(bytes)
                {
                    old_start_candidates.push(RecoveryPathState::Present {
                        sha256: recovery_fs::sha256_hex(bytes),
                        size: bytes.len() as u64,
                        mode: Some(old_git_mode),
                        git_oid: diff_old.and_then(|d| d.old_oid.clone()),
                        blob_stored: false,
                    });
                }
            }
            if old_start_candidates.iter().any(|sp| tool_segments_fully_explain_path(tool_obj, sp, &new_end_state)) {
                explained_rename_keys.insert(old_key);
                explained_rename_keys.insert(new_key);
            }
        }

        for rel in &candidate_paths {
            let key = native_path_lookup_key(rel);
            if explained_rename_keys.contains(&key) {
                continue;
            }
            let diff = diff_by_key.get(&key);
            let is_eol_cand = eol_changed_keys.contains(&key);
            let live = live_map.get(&key);
            let tool_idx = tool_index_by_key.get(&change_path_key(rel)).copied();
            let start_ex = start_excluded.get(rel).or_else(|| start_excluded.iter().find(|(k, _)| native_path_lookup_key(k) == key).map(|(_, v)| v));
            let end_ex = end_excluded.get(rel).or_else(|| end_excluded.iter().find(|(k, _)| native_path_lookup_key(k) == key).map(|(_, v)| v));

            // Determine whether this path actually has anything to record for recovery.
            let became_ignored = (now_ignored.contains(&key) || (now_ignored_failed && check_now_ignored.iter().any(|p| native_path_lookup_key(p) == key)))
                && !tracked_keys.contains(&super::shadow::shadow_key(rel));
            let was_ignored_before = was_ignored.contains(&key) || (was_ignored_failed && check_was_ignored.iter().any(|p| native_path_lookup_key(p) == key));
            let has_exclusion = start_ex.is_some() || end_ex.is_some() || became_ignored || was_ignored_before;
            if diff.is_none() && !is_eol_cand && !has_exclusion && tool_idx.is_none() {
                continue;
            }

            // Validate native path safety (rejects `.git`, Windows aliases, NUL, etc.).
            if let Err(reason) = recovery_fs::validate_native_rel_path(rel) {
                if diff.is_some() || has_exclusion {
                    out_entries.push(RecoveryPathEntry {
                        rel_path: rel.clone(),
                        start: RecoveryPathState::Excluded { reason, detail: format!("unsafe path: {rel}") },
                        end: RecoveryPathState::Excluded { reason, detail: format!("unsafe path: {rel}") },
                        exactness: None,
                        clean_tracked_at_start: false,
                        mixed_with_tool_edit: false,
                        created_dirs: Vec::new(),
                        reapply_blob: None,
                        reapply_absent: false,
                        no_start_case_alias: false,
                        state: "applied".to_owned(),
                        status: "X".to_owned(),
                    });
                }
                continue;
            }

            // Detect special Git modes (symlinks `120000`, submodules/nested repos `160000`).
            let is_submodule = diff.is_some_and(|d| d.old_mode.as_deref() == Some("160000") || d.new_mode.as_deref() == Some("160000"));
            let is_symlink_mode = !is_submodule && diff.is_some_and(|d| d.old_mode.as_deref() == Some("120000") || d.new_mode.as_deref() == Some("120000"));
            if is_symlink_mode
                && let Some(d) = diff
                && let Some(tidx) = tool_idx
                && let Some(tool_obj) = stored_files.get(tidx).and_then(Value::as_object)
            {
                let non_size_ex = became_ignored
                    || was_ignored_before
                    || start_ex.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit)
                    || end_ex.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit);
                if !non_size_ex && tool_obj.get("revertable") == Some(&Value::Bool(true)) {
                    let expected_start_state = match d.old_mode.as_deref() {
                        None | Some("000000") => "absent",
                        Some("120000") => "symlink",
                        Some(_) => "present",
                    };
                    let expected_end_state = match d.new_mode.as_deref() {
                        None | Some("000000") => "absent",
                        Some("120000") => "symlink",
                        Some(_) => "present",
                    };
                    let tool_start_state = tool_obj.get("startState").and_then(Value::as_str);
                    let tool_end_state = tool_obj.get("endState").and_then(Value::as_str);
                    let end_state_matches = tool_end_state == Some(expected_end_state)
                        || (expected_end_state == "symlink"
                            && tool_end_state == Some("present")
                            && matches!(live, Some(recovery_fs::LiveInspectMeta::RegularFile { .. })));
                    if tool_start_state == Some(expected_start_state) && end_state_matches {
                        let start_ok = if expected_start_state == "absent" {
                            true
                        } else {
                            let exp_sha = tool_obj.get("startSha256").and_then(Value::as_str);
                            let raw = self.worktrees.read_shadow_blob_raw(&snap_root, &baseline_tree, rel, tool_max_bytes).await;
                            let filt = if expected_start_state == "present" {
                                self.worktrees.read_shadow_blob_filtered(&snap_root, &baseline_tree, rel, tool_max_bytes).await
                            } else {
                                None
                            };
                            raw.as_ref().is_some_and(|b| Some(recovery_fs::sha256_hex(b).as_str()) == exp_sha)
                                || filt.as_ref().is_some_and(|b| Some(recovery_fs::sha256_hex(b).as_str()) == exp_sha)
                        };
                        let end_ok = if expected_end_state == "absent" {
                            true
                        } else {
                            let exp_sha = tool_obj.get("endSha256").and_then(Value::as_str);
                            let raw = self.worktrees.read_shadow_blob_raw(&snap_root, &end_tree, rel, tool_max_bytes).await;
                            let filt = if expected_end_state == "present" || tool_end_state == Some("present") {
                                self.worktrees.read_shadow_blob_filtered(&snap_root, &end_tree, rel, tool_max_bytes).await
                            } else {
                                None
                            };
                            raw.as_ref().is_some_and(|b| Some(recovery_fs::sha256_hex(b).as_str()) == exp_sha)
                                || filt.as_ref().is_some_and(|b| Some(recovery_fs::sha256_hex(b).as_str()) == exp_sha)
                        };
                        if start_ok && end_ok {
                            continue;
                        }
                    }
                } else if super::patch::change_reason_code(tool_obj) == Some(super::patch::ChangeReasonCode::ContentOmitted)
                    && tool_obj.get("revertable") == Some(&Value::Bool(false))
                {
                    continue;
                }
            }
            if is_submodule || is_symlink_mode {
                let detail = if is_submodule { "nested repository or submodule".to_owned() } else { "symlink or special file entry".to_owned() };
                out_entries.push(RecoveryPathEntry {
                    rel_path: rel.clone(),
                    start: RecoveryPathState::Excluded { reason: RecoveryExcludedReason::UnsafePath, detail: detail.clone() },
                    end: RecoveryPathState::Excluded { reason: RecoveryExcludedReason::UnsafePath, detail },
                    exactness: None,
                    clean_tracked_at_start: false,
                    mixed_with_tool_edit: false,
                    created_dirs: Vec::new(),
                    reapply_blob: None,
                    reapply_absent: false,
                    no_start_case_alias: false,
                    state: "applied".to_owned(),
                    status: "X".to_owned(),
                });
                continue;
            }

            // Resolve the sealed end state against `end_tree` so post-seal edits or recreations
            // are NEVER adopted as the turn's expected end state (Finding 4).
            let blob_read_limit = if tool_idx.is_some() { tool_max_bytes } else { max_file_bytes };
            let end_git_mode = parse_git_mode(diff.and_then(|d| d.new_mode.as_deref()));
            let present_in_end_tree = match diff {
                Some(d) => d.status != "D" && d.new_oid.is_some(),
                None => !became_ignored && end_ex.is_none() && (is_eol_cand || !matches!(live, None | Some(recovery_fs::LiveInspectMeta::Absent))),
            };
            let sealed_end_present: Option<RecoveryPathState> = if present_in_end_tree {
                let end_raw = self.worktrees.read_shadow_blob_raw(&snap_root, &end_tree, rel, blob_read_limit).await;
                let end_filt = self.worktrees.read_shadow_blob_filtered(&snap_root, &end_tree, rel, blob_read_limit).await;
                match live {
                    Some(recovery_fs::LiveInspectMeta::RegularFile { sha256, lf_sha256, size, mode, .. }) => {
                        let matches_raw = end_raw.as_ref().is_some_and(|b| b.len() as u64 == *size && recovery_fs::sha256_hex(b) == *sha256);
                        let matches_filt = end_filt.as_ref().is_some_and(|b| b.len() as u64 == *size && recovery_fs::sha256_hex(b) == *sha256);
                        let eol_active = end_raw.is_some() && end_filt.is_some() && end_raw != end_filt;
                        let matches_lf_norm = eol_active && end_raw.as_ref().is_some_and(|b| recovery_fs::sha256_lf_normalized_hex(b) == *lf_sha256);
                        if matches_raw || matches_filt || matches_lf_norm {
                            // Live matches sealed `end_tree`: keep exact on-disk fingerprint & mode.
                            Some(RecoveryPathState::Present {
                                sha256: sha256.clone(),
                                size: *size,
                                mode: Some(*mode),
                                git_oid: diff.and_then(|d| d.new_oid.clone()),
                                blob_stored: false,
                            })
                        } else {
                            // File was modified AFTER seal: expected end state MUST be the sealed
                            // tree's state so Undo leaves the post-seal edit untouched.
                            end_filt.as_ref().or(end_raw.as_ref()).map(|sealed_bytes| RecoveryPathState::Present {
                                sha256: recovery_fs::sha256_hex(sealed_bytes),
                                size: sealed_bytes.len() as u64,
                                mode: Some(end_git_mode),
                                git_oid: diff.and_then(|d| d.new_oid.clone()),
                                blob_stored: false,
                            })
                        }
                    }
                    _ => {
                        // Live was deleted or changed after seal while sealed `end_tree` has bytes.
                        end_filt.as_ref().or(end_raw.as_ref()).map(|sealed_bytes| RecoveryPathState::Present {
                            sha256: recovery_fs::sha256_hex(sealed_bytes),
                            size: sealed_bytes.len() as u64,
                            mode: Some(end_git_mode),
                            git_oid: diff.and_then(|d| d.new_oid.clone()),
                            blob_stored: false,
                        })
                    }
                }
            } else {
                None
            };

            let end_state_for_tool = if let Some(ref p) = sealed_end_present {
                p.clone()
            } else if diff.is_some_and(|d| d.status == "D") && end_ex.is_none() && !became_ignored {
                RecoveryPathState::Absent
            } else {
                match live {
                    Some(recovery_fs::LiveInspectMeta::Absent) | None => RecoveryPathState::Absent,
                    Some(recovery_fs::LiveInspectMeta::RegularFile { sha256, size, mode, .. }) => RecoveryPathState::Present {
                        sha256: sha256.clone(),
                        size: *size,
                        mode: Some(*mode),
                        git_oid: diff.and_then(|d| d.new_oid.clone()),
                        blob_stored: false,
                    },
                    _ => RecoveryPathState::Excluded { reason: RecoveryExcludedReason::Unreadable, detail: "unavailable for tool check".to_owned() },
                }
            };

            // Determine start-state metadata.
            let shadow_k = super::shadow::shadow_key(rel);
            let is_tracked = tracked_keys.contains(&shadow_k) || head_oids.contains_key(&shadow_k);
            let was_dirty_at_start = if let Some(h_oid) = head_oids.get(&shadow_k) {
                match diff.and_then(|d| d.old_oid.as_ref()) {
                    Some(old_oid) => old_oid != h_oid || start_stat_dirty_keys.contains(&shadow_k),
                    None if is_eol_cand => start_stat_dirty_keys.contains(&shadow_k) || admitted_map.contains_key(&key),
                    None => dirty_keys_at_start.contains(&shadow_k) || start_stat_dirty_keys.contains(&shadow_k),
                }
            } else if !head_oids.is_empty() {
                true
            } else {
                dirty_keys_at_start.contains(&shadow_k) || start_stat_dirty_keys.contains(&shadow_k)
            };
            let clean_tracked_at_start = is_tracked && !was_dirty_at_start;
            let existed_at_start = match diff {
                Some(d) => d.status != "A",
                None => is_eol_cand || !matches!(end_state_for_tool, RecoveryPathState::Absent) || start_ex.is_some() || became_ignored,
            };

            // Cache fetched raw & filtered shadow blobs so we never invoke `cat-file` twice per path.
            let mut cached_raw: Option<Option<Vec<u8>>> = None;
            let mut cached_filtered: Option<Option<Vec<u8>>> = None;
            let git_mode_for_preview = parse_git_mode(diff.and_then(|d| d.old_mode.as_deref()));

            // Consult `tool_segments_fully_explain_path` BEFORE rejecting for `OverSizeLimit`, so
            // edit-tool changes to files > 2 MiB keep the tool's own undo whatever their size!
            let non_size_exclusion = became_ignored
                || was_ignored_before
                || start_ex.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit)
                || end_ex.is_some_and(|e| e.reason != RecoveryExcludedReason::OverSizeLimit);
            if let Some(tidx) = tool_idx
                && !non_size_exclusion
                && let Some(tool_obj) = stored_files.get(tidx).and_then(Value::as_object)
            {
                let mut preview_candidates: Vec<RecoveryPathState> = Vec::new();
                if !existed_at_start {
                    preview_candidates.push(RecoveryPathState::Absent);
                } else if let Some(admitted) = admitted_map.get(&key) {
                    preview_candidates.push(RecoveryPathState::Present {
                        sha256: admitted.sha256.clone(),
                        size: admitted.size,
                        mode: Some(admitted.mode),
                        git_oid: diff.and_then(|d| d.old_oid.clone()),
                        blob_stored: true,
                    });
                } else {
                    let raw = self.worktrees.read_shadow_blob_raw(&snap_root, &baseline_tree, rel, tool_max_bytes).await;
                    let filtered = self.worktrees.read_shadow_blob_filtered(&snap_root, &baseline_tree, rel, tool_max_bytes).await;
                    if let Some(ref bytes) = raw {
                        preview_candidates.push(RecoveryPathState::Present {
                            sha256: recovery_fs::sha256_hex(bytes),
                            size: bytes.len() as u64,
                            mode: Some(git_mode_for_preview),
                            git_oid: diff.and_then(|d| d.old_oid.clone()),
                            blob_stored: false,
                        });
                    }
                    if let Some(ref bytes) = filtered
                        && raw.as_ref() != Some(bytes)
                    {
                        preview_candidates.push(RecoveryPathState::Present {
                            sha256: recovery_fs::sha256_hex(bytes),
                            size: bytes.len() as u64,
                            mode: Some(git_mode_for_preview),
                            git_oid: diff.and_then(|d| d.old_oid.clone()),
                            blob_stored: false,
                        });
                    }
                    cached_raw = Some(raw.filter(|b| b.len() as u64 <= max_file_bytes));
                    cached_filtered = Some(filtered.filter(|b| b.len() as u64 <= max_file_bytes));
                }

                // Start bytes over the recovery limit were never captured (an untracked file is in no tree either):
                // recovery has nothing to restore from, so the tool's own patch stays the file's undo.
                // Only while the file still ends where the tool left it: a later shell change is recovery's to report.
                let uncaptured_start =
                    start_ex.is_some() && tool_obj.get("revertable") == Some(&Value::Bool(true)) && tool_end_matches(tool_obj, &end_state_for_tool);
                if uncaptured_start || preview_candidates.iter().any(|sp| tool_segments_fully_explain_path(tool_obj, sp, &end_state_for_tool)) {
                    // Pure edit-tool history with no shell intervention: keep as standard tool file
                    // (whatever its size, up to the tool's own patch limit).
                    continue;
                }
                // If start == end (e.g., edit then shell reverted back to exact start bytes), nothing
                // remains for recovery to restore unless there is a non-size exclusion.
                let same = preview_candidates.len() == 1
                    && match (&preview_candidates[0], &end_state_for_tool) {
                        (RecoveryPathState::Absent, RecoveryPathState::Absent) => true,
                        (RecoveryPathState::Present { sha256: a, size: sa, .. }, RecoveryPathState::Present { sha256: b, size: sb, .. }) => a == b && sa == sb,
                        _ => false,
                    };
                if same {
                    if let Some(obj) = stored_files.get_mut(tidx).and_then(Value::as_object_mut) {
                        obj.insert("handledByRecovery".into(), Value::Bool(true));
                    }
                    continue;
                }
            }

            // Build recovery's turn-end state (enforcing `max_file_bytes` for recovery paths).
            // Excluded is strictly distinct from Absent: never record a live/unreadable/oversized/ignored
            // file as a deletion!
            let end_state = if let Some(ex) = end_ex {
                RecoveryPathState::Excluded { reason: ex.reason, detail: ex.detail.clone() }
            } else if became_ignored {
                RecoveryPathState::Excluded { reason: RecoveryExcludedReason::IgnoredRuleChanged, detail: "file became ignored by ignore rules".to_owned() }
            } else if diff.is_some_and(|d| d.status == "D") {
                // Sealed `end_tree` recorded a deletion: even if the user recreated the file after
                // seal, the expected turn-end state is `Absent`.
                RecoveryPathState::Absent
            } else if let Some(p) = sealed_end_present {
                match &p {
                    RecoveryPathState::Present { size, .. } if *size > max_file_bytes => RecoveryPathState::Excluded {
                        reason: RecoveryExcludedReason::OverSizeLimit,
                        detail: format!("file grew past {} bytes limit ({size} bytes)", max_file_bytes),
                    },
                    _ => p,
                }
            } else {
                match live {
                    Some(recovery_fs::LiveInspectMeta::Absent) | None => RecoveryPathState::Absent,
                    Some(recovery_fs::LiveInspectMeta::RegularFile { size, .. }) if *size > max_file_bytes => RecoveryPathState::Excluded {
                        reason: RecoveryExcludedReason::OverSizeLimit,
                        detail: format!("file grew past {} bytes limit ({size} bytes)", max_file_bytes),
                    },
                    Some(recovery_fs::LiveInspectMeta::RegularFile { sha256, size, mode, .. }) => RecoveryPathState::Present {
                        sha256: sha256.clone(),
                        size: *size,
                        mode: Some(*mode),
                        git_oid: diff.and_then(|d| d.new_oid.clone()),
                        blob_stored: false,
                    },
                    Some(recovery_fs::LiveInspectMeta::OverSizeLimit { size }) => RecoveryPathState::Excluded {
                        reason: RecoveryExcludedReason::OverSizeLimit,
                        detail: format!("file grew past {} bytes limit ({size} bytes)", max_file_bytes),
                    },
                    Some(recovery_fs::LiveInspectMeta::Unreadable(d) | recovery_fs::LiveInspectMeta::SharingViolation(d)) => {
                        RecoveryPathState::Excluded { reason: RecoveryExcludedReason::Unreadable, detail: d.clone() }
                    }
                    Some(recovery_fs::LiveInspectMeta::NonRegular(d)) => {
                        RecoveryPathState::Excluded { reason: RecoveryExcludedReason::NonRegularFile, detail: d.clone() }
                    }
                    Some(recovery_fs::LiveInspectMeta::Unsafe(d)) => {
                        RecoveryPathState::Excluded { reason: RecoveryExcludedReason::UnsafePath, detail: d.clone() }
                    }
                    Some(recovery_fs::LiveInspectMeta::CaseAliasConflict { expected, found }) => RecoveryPathState::Excluded {
                        reason: RecoveryExcludedReason::UnsafePath,
                        detail: format!("case-insensitive alias conflict: expected {expected}, found {found}"),
                    },
                }
            };

            // If this path had no diff, no EOL change, and no exclusion, skip.
            if diff.is_none() && !is_eol_cand && !has_exclusion && tool_idx.is_none() {
                continue;
            }

            // Build start state, making start-state bytes independent of the shadow repo within budgets.
            let within_path_budget = budget.reserve_path();
            let (start_state, exactness) = if let Some(ex) = start_ex {
                (RecoveryPathState::Excluded { reason: ex.reason, detail: ex.detail.clone() }, None)
            } else if was_ignored_before {
                (
                    RecoveryPathState::Excluded {
                        reason: RecoveryExcludedReason::IgnoredRuleChanged,
                        detail: "file was ignored at turn start before ignore rule changed".to_owned(),
                    },
                    None,
                )
            } else if !existed_at_start {
                if !within_path_budget {
                    (RecoveryPathState::Excluded { reason: RecoveryExcludedReason::BudgetExceeded, detail: "not captured (budget)".to_owned() }, None)
                } else {
                    (RecoveryPathState::Absent, Some(RecoveryExactness::ExactRaw))
                }
            } else {
                let old_oid = diff.and_then(|d| d.old_oid.clone()).or_else(|| head_oids.get(&shadow_k).cloned());
                let git_mode = git_mode_for_preview;
                if !within_path_budget {
                    if clean_tracked_at_start && old_oid.is_some() {
                        (RecoveryPathState::Present { sha256: String::new(), size: 0, mode: Some(git_mode), git_oid: old_oid, blob_stored: false }, None)
                    } else {
                        (RecoveryPathState::Excluded { reason: RecoveryExcludedReason::BudgetExceeded, detail: "not captured (budget)".to_owned() }, None)
                    }
                } else if !clean_tracked_at_start && let Some(admitted) = admitted_map.get(&key) {
                    match budget.reserve_blob(&admitted.sha256, admitted.size) {
                        Ok(()) => {
                            seal_pins.push(RecoveryBlobPin::acquire(self, admitted.sha256.clone()));
                            (
                                RecoveryPathState::Present {
                                    sha256: admitted.sha256.clone(),
                                    size: admitted.size,
                                    mode: Some(admitted.mode),
                                    git_oid: old_oid,
                                    blob_stored: true,
                                },
                                Some(RecoveryExactness::ExactRaw),
                            )
                        }
                        Err(reason) => (RecoveryPathState::Excluded { reason, detail: reason.label().to_owned() }, None),
                    }
                } else {
                    let raw = match cached_raw {
                        Some(v) => v,
                        None => self.worktrees.read_shadow_blob_raw(&snap_root, &baseline_tree, rel, max_file_bytes).await,
                    };
                    let filtered = match cached_filtered {
                        Some(v) => v,
                        None => self.worktrees.read_shadow_blob_filtered(&snap_root, &baseline_tree, rel, max_file_bytes).await,
                    };
                    let tool_start_sha: Option<String> = tool_idx
                        .and_then(|tidx| stored_files.get(tidx))
                        .and_then(Value::as_object)
                        .and_then(|o| o.get("startSha256"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);

                    let resolved: Option<(Vec<u8>, RecoveryExactness)> = if clean_tracked_at_start {
                        match (raw, filtered) {
                            (Some(r), Some(f)) if r == f => Some((r, RecoveryExactness::GitClean)),
                            (Some(r), Some(f)) => {
                                // Checkout filters (e.g., Windows `core.autocrlf=true`) changed line endings:
                                // check tool start fingerprint or `.git/index` stat size to restore exact
                                // on-disk bytes rather than synthesizing CRLF over an LF file.
                                let r_sha = recovery_fs::sha256_hex(&r);
                                let f_sha = recovery_fs::sha256_hex(&f);
                                if tool_start_sha.as_deref() == Some(r_sha.as_str()) && tool_start_sha.as_deref() != Some(f_sha.as_str()) {
                                    Some((r, RecoveryExactness::GitClean))
                                } else if tool_start_sha.as_deref() == Some(f_sha.as_str()) && tool_start_sha.as_deref() != Some(r_sha.as_str()) {
                                    Some((f, RecoveryExactness::GitClean))
                                } else if let Some(idx_size) = self.read_index_entry_size_readonly(&snap_root, rel, old_oid.as_deref()).await {
                                    if idx_size == r.len() as u64 && idx_size != f.len() as u64 {
                                        Some((r, RecoveryExactness::GitClean))
                                    } else if idx_size == f.len() as u64 && idx_size != r.len() as u64 {
                                        Some((f, RecoveryExactness::GitClean))
                                    } else {
                                        Some((f, RecoveryExactness::GitVersionFallback))
                                    }
                                } else {
                                    Some((f, RecoveryExactness::GitVersionFallback))
                                }
                            }
                            (Some(r), None) => Some((r, RecoveryExactness::GitClean)),
                            (None, Some(f)) => Some((f, RecoveryExactness::GitVersionFallback)),
                            (None, None) => None,
                        }
                    } else {
                        // Dirty or untracked fallback when background start raw copy was not admitted:
                        // always report `GitVersionFallback` ("Git version, line endings may differ").
                        match (raw, filtered) {
                            (Some(r), Some(f)) => {
                                if tool_start_sha.as_deref() == Some(recovery_fs::sha256_hex(&r).as_str()) {
                                    Some((r, RecoveryExactness::GitVersionFallback))
                                } else {
                                    Some((f, RecoveryExactness::GitVersionFallback))
                                }
                            }
                            (None, Some(f)) => Some((f, RecoveryExactness::GitVersionFallback)),
                            (Some(r), None) => Some((r, RecoveryExactness::GitVersionFallback)),
                            (None, None) => None,
                        }
                    };

                    if let Some((bytes, ex)) = resolved {
                        let sha256 = recovery_fs::sha256_hex(&bytes);
                        let size = bytes.len() as u64;
                        match budget.reserve_blob(&sha256, size) {
                            Ok(()) => {
                                let pin = RecoveryBlobPin::acquire(self, sha256.clone());
                                match self.write_recovery_blob_durable(&sha256, &bytes).await {
                                    Ok(()) => {
                                        // Hold pin until caller persists the turn change record!
                                        seal_pins.push(pin);
                                        (RecoveryPathState::Present { sha256, size, mode: Some(git_mode), git_oid: old_oid, blob_stored: true }, Some(ex))
                                    }
                                    Err(err) => (RecoveryPathState::Excluded { reason: RecoveryExcludedReason::Unreadable, detail: err }, None),
                                }
                            }
                            Err(RecoveryExcludedReason::BudgetExceeded) if clean_tracked_at_start && old_oid.is_some() => {
                                (RecoveryPathState::Present { sha256: String::new(), size, mode: Some(git_mode), git_oid: old_oid, blob_stored: false }, None)
                            }
                            Err(reason) => (RecoveryPathState::Excluded { reason, detail: reason.label().to_owned() }, None),
                        }
                    } else {
                        (
                            RecoveryPathState::Excluded {
                                reason: RecoveryExcludedReason::OverSizeLimit,
                                detail: "start content exceeded 2 MiB limit or was unavailable".to_owned(),
                            },
                            None,
                        )
                    }
                }
            };

            // Determine truthful status (never `"D"` when end is Excluded!).
            let status = if matches!(start_state, RecoveryPathState::Excluded { .. }) || matches!(end_state, RecoveryPathState::Excluded { .. }) {
                "X".to_owned()
            } else {
                match (&start_state, &end_state) {
                    (RecoveryPathState::Absent, RecoveryPathState::Present { .. }) => "A".to_owned(),
                    (RecoveryPathState::Present { .. }, RecoveryPathState::Absent) => "D".to_owned(),
                    (
                        RecoveryPathState::Present { sha256: s_sha, size: s_sz, blob_stored: true, .. },
                        RecoveryPathState::Present { sha256: e_sha, size: e_sz, .. },
                    ) if !s_sha.is_empty() && s_sha == e_sha && s_sz == e_sz => {
                        if let Some(tidx) = tool_idx
                            && let Some(obj) = stored_files.get_mut(tidx).and_then(Value::as_object_mut)
                        {
                            obj.insert("handledByRecovery".into(), Value::Bool(true));
                        }
                        continue;
                    }
                    (RecoveryPathState::Present { .. }, RecoveryPathState::Present { .. }) => "M".to_owned(),
                    _ => continue,
                }
            };

            // If a merge/tool entry already recorded this path as non-revertable due to
            // uncaptured/unreadable content and recovery cannot revert it either, keep the tool
            // entry's own kind and reason instead of overwriting it with an Excluded recovery row.
            let recovery_excluded = matches!(start_state, RecoveryPathState::Excluded { .. }) || matches!(end_state, RecoveryPathState::Excluded { .. });
            if recovery_excluded
                && let Some(tidx) = tool_idx
                && let Some(obj) = stored_files.get(tidx).and_then(Value::as_object)
                && obj.get("revertable") == Some(&Value::Bool(false))
                && super::patch::change_reason_code(obj) == Some(super::patch::ChangeReasonCode::ContentOmitted)
            {
                continue;
            }

            // Mark corresponding `stored_files` entry as handled by unified recovery if mixed.
            let mixed = if let Some(tidx) = tool_idx
                && let Some(obj) = stored_files.get_mut(tidx).and_then(Value::as_object_mut)
            {
                obj.insert("handledByRecovery".into(), Value::Bool(true));
                true
            } else {
                false
            };

            out_entries.push(RecoveryPathEntry {
                rel_path: rel.clone(),
                start: start_state,
                end: end_state,
                exactness,
                clean_tracked_at_start,
                mixed_with_tool_edit: mixed,
                created_dirs: Vec::new(),
                reapply_blob: None,
                reapply_absent: false,
                no_start_case_alias: false,
                state: "applied".to_owned(),
                status,
            });
        }

        if out_entries.is_empty() {
            return (
                Some(TurnRecoveryRecord {
                    root: snap_root,
                    kind: "git".to_owned(),
                    root_identity: Some(root_id),
                    baseline_tree,
                    end_tree,
                    paths: Vec::new(),
                    not_covered_scopes: scopes,
                    capture_error: None,
                }),
                seal_pins,
            );
        }

        let entry_paths: Vec<String> = out_entries.iter().map(|e| e.rel_path.clone()).collect();
        let start_spellings = self.start_spellings(&snap_root, &baseline_tree, &entry_paths).await;
        for entry in &mut out_entries {
            entry.no_start_case_alias = start_spellings.as_ref().is_some_and(|s| !s.contains_key(&entry.rel_path));
        }

        (
            Some(TurnRecoveryRecord {
                root: snap_root,
                kind: "git".to_owned(),
                root_identity: Some(root_id),
                baseline_tree,
                end_tree,
                paths: out_entries,
                not_covered_scopes: scopes,
                capture_error: None,
            }),
            seal_pins,
        )
    }

    /// Resolve the start-state bytes, mode, and exactness for one `RecoveryPathEntry`, reading
    /// from the content-addressed blob store (pinned against GC) or read-only user-repo Git fallback.
    pub(super) async fn read_recovery_entry_start_bytes(
        self: &Arc<Self>,
        root: &str,
        entry: &RecoveryPathEntry,
    ) -> Result<(Vec<u8>, u32, RecoveryExactness), (Option<RecoveryExcludedReason>, String)> {
        match &entry.start {
            RecoveryPathState::Present { sha256, size, mode, git_oid, blob_stored } => {
                let file_mode = mode.unwrap_or(0o644);
                if *blob_stored && !sha256.is_empty() {
                    let _pin = RecoveryBlobPin::acquire(self, sha256.clone());
                    let path = recovery_blob_path(self.store.root(), sha256);
                    match self.disk.read(&path).await {
                        Ok(Some(bytes)) if bytes.len() as u64 == *size && recovery_fs::sha256_hex(&bytes) == *sha256 => {
                            let ex = entry.exactness.unwrap_or(RecoveryExactness::ExactRaw);
                            Ok((bytes, file_mode, ex))
                        }
                        Ok(Some(_)) => Err((None, "recovery blob checksum mismatch".to_owned())),
                        Ok(None) => {
                            // If blob was evicted/missing and this was clean tracked, try user repo fallback.
                            if entry.clean_tracked_at_start
                                && let Some(oid) = git_oid.as_deref()
                                && let Some(bytes) = self.read_user_repo_git_blob_readonly(root, &entry.rel_path, oid).await
                            {
                                return Ok((bytes, file_mode, RecoveryExactness::UserRepoGitFallback));
                            }
                            Err((None, "recovery blob is missing or was evicted".to_owned()))
                        }
                        Err(e) => Err((Some(RecoveryExcludedReason::Unreadable), format!("read recovery blob: {e}"))),
                    }
                } else if entry.clean_tracked_at_start
                    && let Some(oid) = git_oid.as_deref()
                {
                    match self.read_user_repo_git_blob_readonly(root, &entry.rel_path, oid).await {
                        Some(bytes) => Ok((bytes, file_mode, RecoveryExactness::UserRepoGitFallback)),
                        None => Err((
                            Some(RecoveryExcludedReason::BudgetExceeded),
                            "not captured (budget); object is no longer available in user repository".to_owned(),
                        )),
                    }
                } else {
                    Err((Some(RecoveryExcludedReason::BudgetExceeded), "not captured (budget)".to_owned()))
                }
            }
            RecoveryPathState::Excluded { reason, detail } => Err((Some(*reason), if detail.is_empty() { reason.label().to_owned() } else { detail.clone() })),
            RecoveryPathState::Absent => Err((None, "path was absent at turn start".to_owned())),
        }
    }

    /// Reads the preserved earlier (turn-start) bytes for `path` in `checkpoint_id` from private
    /// storage (or read-only user-repo Git fallback), never writing beside the live file.
    pub(super) async fn read_recovery_blob(self: &Arc<Self>, session_id: &str, checkpoint_id: &str, path: &str) -> Result<Option<Vec<u8>>, ReviewError> {
        let owner = clean(session_id);
        let cp = clean(checkpoint_id);
        if owner.is_empty() || cp.is_empty() || path.is_empty() {
            return Ok(None);
        }
        let Some(record) = self.store.load_turn_change_record(owner, cp).await else {
            return Ok(None);
        };
        let Some(rec) = record_turn_recovery(&record) else {
            return Ok(None);
        };
        let key = native_path_lookup_key(path);
        let Some(entry) = rec.paths.iter().find(|p| native_path_lookup_key(&p.rel_path) == key) else {
            return Ok(None);
        };
        match self.read_recovery_entry_start_bytes(&rec.root, entry).await {
            Ok((bytes, _, _)) => Ok(Some(bytes)),
            Err(_) => Ok(None),
        }
    }

    /// Execute per-path state-comparison undo (`reverse == true`) or reapply (`reverse == false`)
    /// with durable intent journaling, per-path completion writes, atomic no-replace/guarded
    /// filesystem ops, and honest per-path outcomes.
    pub(super) async fn execute_recovery_mutation(
        self: &Arc<Self>,
        owner: &str,
        checkpoint_id: &str,
        record: &Obj,
        file: Option<&str>,
        reverse: bool,
    ) -> Result<(TurnUndoResult, Option<Obj>), ReviewError> {
        // Always reconcile any interrupted intent for this checkpoint first!
        self.reconcile_recovery_intent(owner, checkpoint_id).await;

        let fresh_record = self.store.load_turn_change_record(owner, checkpoint_id).await.unwrap_or_else(|| record.clone());
        let Some(rec) = record_turn_recovery(&fresh_record) else {
            return Ok((
                TurnUndoResult {
                    status: TurnUndoSummaryStatus::Unchanged,
                    outcomes: Vec::new(),
                    not_covered_scopes: not_covered_scopes_for_kind(obj_str(&fresh_record, "kind")),
                },
                Some(fresh_record),
            ));
        };

        let scopes = if rec.not_covered_scopes.is_empty() { not_covered_scopes_for_kind(&rec.kind) } else { rec.not_covered_scopes.clone() };

        if let Some(cap_err) = rec.capture_error {
            let outcomes = vec![TurnUndoPathOutcome {
                path: rec.root.clone(),
                old_path: None,
                status: TurnUndoPathStatus::NotCaptured,
                exactness: None,
                earlier_version_available: false,
                earlier_blob_id: None,
                detail: Some(cap_err.label().to_owned()),
                excluded_reason: Some(cap_err),
            }];
            return Ok((TurnUndoResult { status: TurnUndoSummaryStatus::Unchanged, outcomes, not_covered_scopes: scopes }, Some(fresh_record)));
        }

        let target_from = if reverse { "applied" } else { "reverted" };
        let target_to = if reverse { "reverted" } else { "applied" };
        let selected: Vec<RecoveryPathEntry> = match file {
            Some(f) => {
                let key = native_path_lookup_key(f);
                rec.paths.iter().filter(|p| native_path_lookup_key(&p.rel_path) == key).cloned().collect()
            }
            None => rec.paths.clone(),
        };

        if selected.is_empty() {
            return Ok((TurnUndoResult { status: TurnUndoSummaryStatus::Unchanged, outcomes: Vec::new(), not_covered_scopes: scopes }, Some(fresh_record)));
        }

        // Verify workspace root identity (refuse if root directory was replaced/substituted).
        let root_id = match &rec.root_identity {
            Some(expected) => {
                let exp = expected.clone();
                match self.run_recovery_read(move || recovery_fs::verify_root(&exp)).await {
                    Ok(Ok(())) => expected.clone(),
                    Ok(Err(detail)) => {
                        let outcomes = selected
                            .iter()
                            .map(|p| TurnUndoPathOutcome {
                                path: p.rel_path.clone(),
                                old_path: None,
                                status: TurnUndoPathStatus::LeftUntouchedConflict,
                                exactness: p.exactness,
                                earlier_version_available: p.has_earlier_version(),
                                earlier_blob_id: p.start_blob_id(),
                                detail: Some(format!("workspace root substituted: {detail}")),
                                excluded_reason: None,
                            })
                            .collect();
                        return Ok((TurnUndoResult { status: TurnUndoSummaryStatus::Unchanged, outcomes, not_covered_scopes: scopes }, Some(fresh_record)));
                    }
                    Err(e) => return Err(ReviewError::new(e)),
                }
            }
            None => {
                let r = rec.root.clone();
                let k = rec.kind.clone();
                match self.run_recovery_read(move || recovery_fs::capture_root(&r, &k)).await {
                    Ok(Ok(id)) => id,
                    Ok(Err(e)) | Err(e) => return Err(ReviewError::new(format!("workspace root unavailable: {e}"))),
                }
            }
        };

        let abs_paths: Vec<String> = selected.iter().map(|p| nodepath::resolve_host(&[&rec.root, &p.rel_path])).collect();
        let _path_guards = self.acquire_abs_path_locks(&abs_paths).await;

        let (max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes) = self.recovery_budgets();
        let mut reapply_budget = TurnBudgetTracker::new(max_file_bytes, max_turn_bytes, max_turn_paths, max_session_bytes);

        // Phase 1: Plan per-path operations, verify live state, and write reapply blobs BEFORE intent.
        enum PlannedOp {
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

        // Crash test boundary 1: right after blobs are written, before intent is published.
        #[cfg(test)]
        if self.take_crash_point(RecoveryCrashPoint::AfterBlobWrite) {
            return Err(ReviewError::new("simulated crash: after_blob_write"));
        }

        // Phase 2: Build and durably write intent journal (including pre-allocated private stage/
        // displacement sibling names) BEFORE the first filesystem effect.
        let mut intent_paths: Vec<RecoveryIntentPath> = Vec::new();
        let mut stage_names: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
        for op in &planned {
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

        let mut intent_opt = if !intent_paths.is_empty() {
            let intent = RecoveryIntentRecord {
                session_id: owner.to_owned(),
                checkpoint_id: checkpoint_id.to_owned(),
                direction: if reverse { "undo".to_owned() } else { "reapply".to_owned() },
                root_identity: root_id.clone(),
                paths: intent_paths,
            };
            self.write_intent_durable(&intent).await.map_err(ReviewError::new)?;
            Some(intent)
        } else {
            None
        };

        // Crash test boundary 2: right after intent is written, before any filesystem effect.
        #[cfg(test)]
        if self.take_crash_point(RecoveryCrashPoint::AfterIntentWrite) {
            return Err(ReviewError::new("simulated crash: after_intent_write"));
        }

        // Phase 3: Execute per-path guarded filesystem effects and persist completion per path.
        #[cfg(test)]
        let before_place_hook = self.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|h| h.before_place.clone());

        let mut outcomes: Vec<TurnUndoPathOutcome> = Vec::with_capacity(planned.len());
        let mut record_updates: Vec<RecoveryStateUpdate> = Vec::new();
        let mut touched_abs_paths: Vec<String> = Vec::new();

        for op in planned {
            match op {
                PlannedOp::Skip(outcome) => {
                    outcomes.push(outcome);
                }
                PlannedOp::AlreadyDesired { entry, reapply_absent } => {
                    record_updates.push((entry.rel_path.clone(), target_to.to_owned(), None, None, reapply_absent));
                    outcomes.push(TurnUndoPathOutcome {
                        path: entry.rel_path,
                        old_path: None,
                        status: TurnUndoPathStatus::RestoredInPlace,
                        exactness: Some(RecoveryExactness::ExactRaw),
                        earlier_version_available: false,
                        earlier_blob_id: None,
                        detail: Some(RecoveryExactness::ExactRaw.label().to_owned()),
                        excluded_reason: None,
                    });
                }
                PlannedOp::CreateAbsent { entry, bytes, mode, exactness, reapply_absent, .. } => {
                    let sname = stage_names.get(&entry.rel_path).and_then(|(s, _)| s.clone()).unwrap_or_else(|| recovery_fs::unique_stage_name("f"));
                    let rid_stage = root_id.clone();
                    let rp_stage = entry.rel_path.clone();
                    let sn_stage = sname.clone();
                    let bytes_stage = bytes.clone();
                    let stage_res = self
                        .run_recovery_write(move || {
                            let mut created = Vec::new();
                            let res = recovery_fs::stage_file_for_intent(&rid_stage, &rp_stage, &sn_stage, &bytes_stage, mode, true, &mut created);
                            (res, created)
                        })
                        .await;
                    let (stage_fid, created_dirs) = match stage_res {
                        Ok((Ok(fid), dirs)) => (fid, dirs),
                        Ok((Err(e), _)) => {
                            outcomes.push(Self::map_fs_op_outcome(&entry, exactness, Ok(Err(e))));
                            continue;
                        }
                        Err(e) => {
                            outcomes.push(Self::map_fs_op_outcome(&entry, exactness, Err(e)));
                            continue;
                        }
                    };
                    if let Some(ref mut intent) = intent_opt {
                        if let Some(ip) = intent.paths.iter_mut().find(|p| p.rel_path == entry.rel_path) {
                            ip.stage_file_id = stage_fid;
                        }
                        let _ = self.write_intent_durable(intent).await;
                    }
                    let rid = root_id.clone();
                    let rp = entry.rel_path.clone();
                    #[cfg(test)]
                    let hook = before_place_hook.clone();
                    let op_res = self
                        .run_recovery_write(move || {
                            #[cfg(test)]
                            let hook_ref = hook.as_deref();
                            #[cfg(not(test))]
                            let hook_ref: Option<&recovery_fs::BeforePlaceHook> = None;
                            recovery_fs::place_staged_absent_noreplace(&rid, &rp, &sname, stage_fid, &bytes, mode, hook_ref)
                        })
                        .await;
                    let outcome = Self::map_fs_op_outcome(&entry, exactness, op_res);
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace {
                        touched_abs_paths.push(nodepath::resolve_host(&[&rec.root, &entry.rel_path]));
                        let dirs_opt = (!created_dirs.is_empty()).then_some(created_dirs);
                        record_updates.push((entry.rel_path.clone(), target_to.to_owned(), None, dirs_opt, reapply_absent));
                    }
                    #[cfg(test)]
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace && self.take_crash_point(RecoveryCrashPoint::AfterFsEffectBeforeCompletion) {
                        return Err(ReviewError::new("simulated crash: after_fs_effect_before_completion"));
                    }
                    if let Some(ref mut intent) = intent_opt {
                        if let Some(ip) = intent.paths.iter_mut().find(|p| p.rel_path == entry.rel_path) {
                            ip.completed = outcome.status == TurnUndoPathStatus::RestoredInPlace;
                            ip.outcome = Some(outcome.status);
                        }
                        let _ = self.write_intent_durable(intent).await;
                    }
                    #[cfg(test)]
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace && self.take_crash_point(RecoveryCrashPoint::AfterCompletionBeforeRecordUpdate) {
                        return Err(ReviewError::new("simulated crash: after_completion_before_record_update"));
                    }
                    outcomes.push(outcome);
                }
                PlannedOp::ReplacePresent { entry, expected_before, new_bytes, new_mode, exactness, reapply_blob, .. } => {
                    let (sname, dname) = stage_names
                        .get(&entry.rel_path)
                        .map(|(s, d)| {
                            (
                                s.clone().unwrap_or_else(|| recovery_fs::unique_stage_name("f")),
                                d.clone().unwrap_or_else(|| recovery_fs::unique_stage_name("disp")),
                            )
                        })
                        .unwrap_or_else(|| (recovery_fs::unique_stage_name("f"), recovery_fs::unique_stage_name("disp")));
                    let rid_stage = root_id.clone();
                    let rp_stage = entry.rel_path.clone();
                    let sn_stage = sname.clone();
                    let bytes_stage = new_bytes.clone();
                    let stage_res = self
                        .run_recovery_write(move || {
                            let mut created = Vec::new();
                            recovery_fs::stage_file_for_intent(&rid_stage, &rp_stage, &sn_stage, &bytes_stage, new_mode, false, &mut created)
                        })
                        .await;
                    let stage_fid = match stage_res {
                        Ok(Ok(fid)) => fid,
                        Ok(Err(e)) => {
                            outcomes.push(Self::map_fs_op_outcome(&entry, exactness, Ok(Err(e))));
                            continue;
                        }
                        Err(e) => {
                            outcomes.push(Self::map_fs_op_outcome(&entry, exactness, Err(e)));
                            continue;
                        }
                    };
                    if let Some(ref mut intent) = intent_opt {
                        if let Some(ip) = intent.paths.iter_mut().find(|p| p.rel_path == entry.rel_path) {
                            ip.stage_file_id = stage_fid;
                        }
                        let _ = self.write_intent_durable(intent).await;
                    }
                    let rid = root_id.clone();
                    let rp = entry.rel_path.clone();
                    let exp_sha = expected_before.sha256.clone();
                    let exp_size = expected_before.size;
                    #[cfg(test)]
                    let hook = before_place_hook.clone();
                    #[cfg(test)]
                    let crash_between_disp_place = self.take_crash_point(RecoveryCrashPoint::BetweenDisplaceAndPlace);
                    let op_res = self
                        .run_recovery_write(move || {
                            #[cfg(test)]
                            let hook_ref = hook.as_deref();
                            #[cfg(not(test))]
                            let hook_ref: Option<&recovery_fs::BeforePlaceHook> = None;
                            #[cfg(test)]
                            let after_disp_fn = move |_rel: &str, _root: &Path| -> Result<(), String> {
                                if crash_between_disp_place { Err("simulated crash: between_displace_and_place".to_owned()) } else { Ok(()) }
                            };
                            #[cfg(test)]
                            let after_disp_ref: Option<&recovery_fs::AfterDisplaceHook> = Some(&after_disp_fn);
                            #[cfg(not(test))]
                            let after_disp_ref: Option<&recovery_fs::AfterDisplaceHook> = None;
                            recovery_fs::replace_staged_present_guarded(
                                &rid,
                                &rp,
                                &sname,
                                stage_fid,
                                &dname,
                                &exp_sha,
                                exp_size,
                                &new_bytes,
                                new_mode,
                                hook_ref,
                                after_disp_ref,
                            )
                        })
                        .await;
                    #[cfg(test)]
                    if let Ok(Err(GuardedOpError::SimulatedCrash(msg))) = op_res {
                        return Err(ReviewError::new(msg));
                    }
                    let outcome = Self::map_fs_op_outcome(&entry, exactness, op_res);
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace {
                        touched_abs_paths.push(nodepath::resolve_host(&[&rec.root, &entry.rel_path]));
                        record_updates.push((entry.rel_path.clone(), target_to.to_owned(), reapply_blob, None, false));
                    }
                    #[cfg(test)]
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace && self.take_crash_point(RecoveryCrashPoint::AfterFsEffectBeforeCompletion) {
                        return Err(ReviewError::new("simulated crash: after_fs_effect_before_completion"));
                    }
                    if let Some(ref mut intent) = intent_opt {
                        if let Some(ip) = intent.paths.iter_mut().find(|p| p.rel_path == entry.rel_path) {
                            ip.completed = outcome.status == TurnUndoPathStatus::RestoredInPlace;
                            ip.outcome = Some(outcome.status);
                        }
                        let _ = self.write_intent_durable(intent).await;
                    }
                    #[cfg(test)]
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace && self.take_crash_point(RecoveryCrashPoint::AfterCompletionBeforeRecordUpdate) {
                        return Err(ReviewError::new("simulated crash: after_completion_before_record_update"));
                    }
                    outcomes.push(outcome);
                }
                PlannedOp::RemovePresent { entry, expected_before, exactness, reapply_blob } => {
                    let dname = stage_names.get(&entry.rel_path).and_then(|(_, d)| d.clone()).unwrap_or_else(|| recovery_fs::unique_stage_name("rm"));
                    let rid = root_id.clone();
                    let rp = entry.rel_path.clone();
                    let exp_sha = expected_before.sha256.clone();
                    let exp_size = expected_before.size;
                    let ancestors = entry.created_dirs.clone();
                    let op_res =
                        self.run_recovery_write(move || recovery_fs::remove_staged_present_guarded(&rid, &rp, &dname, &exp_sha, exp_size, &ancestors)).await;
                    let outcome = Self::map_fs_op_outcome(&entry, exactness, op_res);
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace {
                        touched_abs_paths.push(nodepath::resolve_host(&[&rec.root, &entry.rel_path]));
                        record_updates.push((entry.rel_path.clone(), target_to.to_owned(), reapply_blob, None, false));
                    }
                    #[cfg(test)]
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace && self.take_crash_point(RecoveryCrashPoint::AfterFsEffectBeforeCompletion) {
                        return Err(ReviewError::new("simulated crash: after_fs_effect_before_completion"));
                    }
                    if let Some(ref mut intent) = intent_opt {
                        if let Some(ip) = intent.paths.iter_mut().find(|p| p.rel_path == entry.rel_path) {
                            ip.completed = outcome.status == TurnUndoPathStatus::RestoredInPlace;
                            ip.outcome = Some(outcome.status);
                        }
                        let _ = self.write_intent_durable(intent).await;
                    }
                    #[cfg(test)]
                    if outcome.status == TurnUndoPathStatus::RestoredInPlace && self.take_crash_point(RecoveryCrashPoint::AfterCompletionBeforeRecordUpdate) {
                        return Err(ReviewError::new("simulated crash: after_completion_before_record_update"));
                    }
                    outcomes.push(outcome);
                }
            }
        }

        // Phase 4: Update durable turn change record with all completed paths.
        let updated_record = if !record_updates.is_empty() {
            let updates_move = record_updates;
            self.store
                .update_turn_change_record_obj(owner, checkpoint_id, move |rec_obj| write_recovery_states_in_record(rec_obj, &updates_move))
                .await
                .map_err(|e| ReviewError::coded(TurnReviewErrorCode::StateWriteFailed, e.to_string()))?
        } else {
            Some(fresh_record)
        };

        // Crash test boundary 5: right after record update, before intent cleanup.
        #[cfg(test)]
        if self.take_crash_point(RecoveryCrashPoint::AfterRecordUpdateBeforeIntentCleanup) {
            return Err(ReviewError::new("simulated crash: after_record_update_before_intent_cleanup"));
        }

        // Phase 5: Clean up intent journal, release pins, enforce session blob cap, and notify review watchers.
        if intent_opt.is_some() {
            self.remove_intent_durable(owner, checkpoint_id).await;
        }
        drop(pins);
        if reverse && !touched_abs_paths.is_empty() {
            self.evict_oldest_session_recovery_blobs(owner, &[checkpoint_id]).await;
        }

        if !touched_abs_paths.is_empty() {
            self.worktrees.note_change(Some(&touched_abs_paths));
            if let Some(tracker) = self.tracker_of(owner)
                && let Some(snapshot) = tracker.snapshot()
            {
                snapshot.refresh(true).await;
                if tracker.sealed() {
                    self.persist_turn_snapshot_record(owner, &tracker).await;
                }
            }
        }

        let summary_status = summarize_outcomes(&outcomes, false);
        Ok((TurnUndoResult { status: summary_status, outcomes, not_covered_scopes: scopes }, updated_record))
    }

    fn map_fs_op_outcome(
        entry: &RecoveryPathEntry,
        exactness: Option<RecoveryExactness>,
        op_res: Result<Result<(), GuardedOpError>, String>,
    ) -> TurnUndoPathOutcome {
        match op_res {
            Ok(Ok(())) => TurnUndoPathOutcome {
                path: entry.rel_path.clone(),
                old_path: None,
                status: TurnUndoPathStatus::RestoredInPlace,
                exactness,
                earlier_version_available: entry.has_earlier_version(),
                earlier_blob_id: entry.start_blob_id(),
                detail: exactness.map(|e| e.label().to_owned()),
                excluded_reason: None,
            },
            Ok(Err(GuardedOpError::AlreadyExists)) => TurnUndoPathOutcome {
                path: entry.rel_path.clone(),
                old_path: None,
                status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                exactness,
                earlier_version_available: entry.has_earlier_version(),
                earlier_blob_id: entry.start_blob_id(),
                detail: Some("changed after this turn (recreated before placement)".to_owned()),
                excluded_reason: None,
            },
            Ok(Err(GuardedOpError::ChangedAfterTurn(d))) => TurnUndoPathOutcome {
                path: entry.rel_path.clone(),
                old_path: None,
                status: TurnUndoPathStatus::LeftUntouchedChangedAfterTurn,
                exactness,
                earlier_version_available: entry.has_earlier_version(),
                earlier_blob_id: entry.start_blob_id(),
                detail: Some(d),
                excluded_reason: None,
            },
            Ok(Err(GuardedOpError::SharingViolation(d) | GuardedOpError::Unsafe(d) | GuardedOpError::CaseAliasConflict(d) | GuardedOpError::Io(d))) => {
                TurnUndoPathOutcome {
                    path: entry.rel_path.clone(),
                    old_path: None,
                    status: TurnUndoPathStatus::LeftUntouchedConflict,
                    exactness,
                    earlier_version_available: entry.has_earlier_version(),
                    earlier_blob_id: entry.start_blob_id(),
                    detail: Some(d),
                    excluded_reason: None,
                }
            }
            #[cfg(test)]
            Ok(Err(GuardedOpError::SimulatedCrash(d))) => TurnUndoPathOutcome {
                path: entry.rel_path.clone(),
                old_path: None,
                status: TurnUndoPathStatus::LeftUntouchedConflict,
                exactness,
                earlier_version_available: entry.has_earlier_version(),
                earlier_blob_id: entry.start_blob_id(),
                detail: Some(d),
                excluded_reason: None,
            },
            Err(d) => TurnUndoPathOutcome {
                path: entry.rel_path.clone(),
                old_path: None,
                status: TurnUndoPathStatus::LeftUntouchedConflict,
                exactness,
                earlier_version_available: entry.has_earlier_version(),
                earlier_blob_id: entry.start_blob_id(),
                detail: Some(d),
                excluded_reason: None,
            },
        }
    }

    /// Reconcile a leftover durable intent journal for `(session_id, checkpoint_id)` after an
    /// interrupted undo or reapply. Never rolls back by overwriting an unexplained live file;
    /// records already-completed rows into the turn change record so a second undo never redoes them.
    pub(super) async fn reconcile_recovery_intent(&self, session_id: &str, checkpoint_id: &str) {
        let intent_path = recovery_intent_path(self.store.root(), session_id, checkpoint_id);
        let Ok(Some(bytes)) = self.disk.read(&intent_path).await else {
            return;
        };
        let Ok(intent) = serde_json::from_slice::<RecoveryIntentRecord>(&bytes) else {
            self.remove_intent_durable(session_id, checkpoint_id).await;
            return;
        };
        self.reconcile_parsed_intent(intent).await;
    }

    async fn reconcile_parsed_intent(&self, intent: RecoveryIntentRecord) {
        let target_state = if intent.direction == "undo" { "reverted" } else { "applied" };
        let (max_file_bytes, _, _, _) = self.recovery_budgets();
        let root_id = intent.root_identity.clone();
        let paths_to_check = intent.paths.clone();

        // Reconcile each path on disk: restore displaced user files if crashed between displace
        // and place, clean up verified stage/disp temp siblings, and credit an incomplete path as
        // completed ONLY when proven by `stage_file_id` + expected content (never crediting a
        // user's recreated file with identical bytes).
        let updates: Vec<RecoveryStateUpdate> = match self
            .run_recovery_write(move || {
                let mut out = Vec::new();
                let root_ok = recovery_fs::verify_root(&root_id).is_ok();
                for ip in paths_to_check {
                    if ip.completed {
                        out.push((ip.rel_path, target_state.to_owned(), ip.reapply_blob, None, ip.reapply_absent));
                        continue;
                    }
                    if !root_ok {
                        continue;
                    }
                    let exp_before = ip.expected_before.as_ref().map(|b| (b.sha256.as_str(), b.size, b.mode));
                    let exp_after = ip.expected_after.as_ref().map(|a| (a.sha256.as_str(), a.size));
                    let completed_on_disk = recovery_fs::reconcile_intent_path_on_disk(
                        &root_id,
                        &ip.rel_path,
                        exp_before,
                        exp_after,
                        ip.stage_name.as_deref(),
                        ip.disp_name.as_deref(),
                        ip.stage_file_id,
                        ip.reapply_blob.is_some(),
                        max_file_bytes,
                    );
                    if completed_on_disk {
                        out.push((ip.rel_path, target_state.to_owned(), ip.reapply_blob, None, ip.reapply_absent));
                    }
                }
                out
            })
            .await
        {
            Ok(u) => u,
            Err(_) => return,
        };

        if !updates.is_empty() {
            let updates_move = updates;
            if self
                .store
                .update_turn_change_record_obj(&intent.session_id, &intent.checkpoint_id, move |rec_obj| {
                    write_recovery_states_in_record(rec_obj, &updates_move)
                })
                .await
                .is_err()
            {
                // Keep the intent journal on disk when the checkpoint update fails so a later
                // reconciliation retries it instead of losing durable completion state.
                return;
            }
        }
        self.remove_intent_durable(&intent.session_id, &intent.checkpoint_id).await;
    }

    /// Reconcile any leftover intent journals and orphan recovery blobs once at start-up /
    /// first storage lifecycle event (never by polling).
    pub(super) async fn reconcile_startup_recovery(&self) {
        if self.recovery_startup_reconciled.swap(true, Ordering::SeqCst) {
            return;
        }
        let intents_dir = recovery_intents_dir(self.store.root());
        let intents: Vec<RecoveryIntentRecord> = self
            .run_recovery_read(move || {
                let mut out = Vec::new();
                if let Ok(entries) = std::fs::read_dir(&intents_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.extension().and_then(|e| e.to_str()) == Some("json")
                            && let Ok(bytes) = std::fs::read(&path)
                            && let Ok(rec) = serde_json::from_slice::<RecoveryIntentRecord>(&bytes)
                        {
                            out.push(rec);
                        }
                    }
                }
                out
            })
            .await
            .unwrap_or_default();
        for intent in intents {
            self.reconcile_parsed_intent(intent).await;
        }
        self.gc_unreferenced_recovery_blobs().await;
    }

    /// Reclaim unreferenced raw recovery blobs (`<store_root>/recovery-blobs/<sha256>`) and stale
    /// temp files. Fail-closed: unknown means keep. Ordering guarantees race freedom:
    /// 1. Snapshot candidate files in `recovery-blobs` FIRST (anything written after is untouched).
    /// 2. Snapshot `recovery_blob_pin_epoch` and in-flight pins (writers always pin BEFORE writing).
    /// 3. Snapshot active intent journals on disk (fail-closed on any read/parse error or `.tmp`).
    /// 4. Read all durable manifests AFTER in-flight pins (fail-closed on list/parse/`.tmp` error).
    /// 5. Unlink only candidate files not in the union, and never unlink `<sha>.tmp-*` if `<sha>`
    ///    is referenced or a new pin arrived during the sweep.
    pub(super) async fn gc_unreferenced_recovery_blobs(&self) {
        let blobs_dir = recovery_blobs_dir(self.store.root());
        let candidate_entries: Vec<(String, bool)> = match self
            .run_recovery_read({
                let dir = blobs_dir.clone();
                move || {
                    let mut out = Vec::new();
                    match std::fs::read_dir(&dir) {
                        Ok(entries) => {
                            for entry in entries {
                                let Ok(entry) = entry else {
                                    return None;
                                };
                                let Ok(ft) = entry.file_type() else {
                                    return None;
                                };
                                let Ok(name) = entry.file_name().into_string() else {
                                    continue;
                                };
                                out.push((name, ft.is_file()));
                            }
                            Some(out)
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
                        Err(_) => None,
                    }
                }
            })
            .await
        {
            Ok(Some(list)) if !list.is_empty() => list,
            _ => return,
        };

        let epoch_before = self.recovery_blob_pin_epoch.load(Ordering::SeqCst);
        let mut live_blobs: HashSet<String> = HashSet::new();

        // Protect blobs pinned by concurrent in-flight writes/reads, active or detached
        // start-capture states, and unpublished seal records FIRST (before reading manifests,
        // because writers persist the manifest before dropping their `RecoveryBlobPin`s).
        {
            let inflight = self.in_flight_recovery_blobs.lock().unwrap_or_else(|e| e.into_inner());
            for sha in inflight.keys() {
                live_blobs.insert(sha.clone());
            }
        }

        // Protect blobs referenced by any active intent journal on disk (fail-closed on any
        // unreadable/unparsable journal or in-flight `.tmp` file).
        let intents_dir = recovery_intents_dir(self.store.root());
        let Some(intent_blobs) = self
            .run_recovery_read(move || {
                let mut set = HashSet::new();
                match std::fs::read_dir(&intents_dir) {
                    Ok(entries) => {
                        for entry in entries {
                            let Ok(entry) = entry else {
                                return None;
                            };
                            let name = entry.file_name().to_string_lossy().into_owned();
                            if name.contains(".tmp") {
                                return None;
                            }
                            let Ok(bytes) = std::fs::read(entry.path()) else {
                                return None;
                            };
                            let Ok(rec) = serde_json::from_slice::<RecoveryIntentRecord>(&bytes) else {
                                return None;
                            };
                            for p in rec.paths {
                                if let Some(b) = p.expected_before {
                                    set.insert(b.sha256);
                                }
                                if let Some(b) = p.expected_after {
                                    set.insert(b.sha256);
                                }
                                if let Some(b) = p.reapply_blob {
                                    set.insert(b.sha256);
                                }
                            }
                        }
                        Some(set)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(set),
                    Err(_) => None,
                }
            })
            .await
            .unwrap_or_default()
        else {
            return;
        };
        live_blobs.extend(intent_blobs);

        // Read all durable manifests strictly AFTER in-flight pins; fail closed on `None`.
        let Some(manifest_blobs) = self.store.collect_live_recovery_blobs().await else {
            return;
        };
        live_blobs.extend(manifest_blobs);

        let epoch_after = self.recovery_blob_pin_epoch.load(Ordering::SeqCst);
        if epoch_after != epoch_before {
            // A concurrent writer/reader acquired a pin mid-sweep; bail out conservatively so no
            // newly pinned or deduped blob or `.tmp` file can be unlinked.
            return;
        }
        let to_remove: Vec<String> = candidate_entries
            .into_iter()
            .filter_map(|(name, is_file)| {
                if !is_file {
                    return None;
                }
                if let Some((prefix, _)) = name.split_once(".tmp") {
                    if live_blobs.contains(prefix) {
                        return None;
                    }
                    return Some(name);
                }
                (!live_blobs.contains(&name)).then_some(name)
            })
            .collect();

        if to_remove.is_empty() {
            return;
        }

        let epoch_ref = Arc::clone(&self.recovery_blob_pin_epoch);
        let unlink_lock = Arc::clone(&self.recovery_blob_unlink_lock);
        let _ = self
            .disk
            .blocking(
                None,
                Box::new(move |fs| {
                    for name in to_remove {
                        mixdog_rt::job_progress();
                        let _g = unlink_lock.lock().unwrap_or_else(|e| e.into_inner());
                        if epoch_ref.load(Ordering::SeqCst) != epoch_before {
                            break;
                        }
                        let _ = fs.remove(&blobs_dir.join(name));
                    }
                }),
            )
            .await;
    }

    async fn run_recovery_read<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
        let slot: Arc<Mutex<Option<R>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        self.disk
            .blocking_read(Box::new(move |_| {
                *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(job());
            }))
            .await
            .map_err(|e| e.to_string())?;
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        taken.ok_or_else(|| "recovery read job produced no result".to_owned())
    }

    async fn run_recovery_write<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
        let slot: Arc<Mutex<Option<R>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        self.disk
            .blocking(
                None,
                Box::new(move |_| {
                    *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(job());
                }),
            )
            .await
            .map_err(|e| e.to_string())?;
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        taken.ok_or_else(|| "recovery write job produced no result".to_owned())
    }
}

/// Compute honest summary status: `Complete` ONLY when at least one path was restored and ZERO
/// paths were left untouched, conflicted, over budget, or not captured.
pub(super) fn summarize_outcomes(outcomes: &[TurnUndoPathOutcome], has_capture_error: bool) -> TurnUndoSummaryStatus {
    let any_restored = outcomes.iter().any(|o| o.status == TurnUndoPathStatus::RestoredInPlace);
    let any_failed_or_untouched = has_capture_error
        || outcomes.iter().any(|o| {
            matches!(
                o.status,
                TurnUndoPathStatus::LeftUntouchedChangedAfterTurn
                    | TurnUndoPathStatus::LeftUntouchedConflict
                    | TurnUndoPathStatus::LeftUntouchedOverBudget
                    | TurnUndoPathStatus::NotCaptured
            )
        });
    match (any_restored, any_failed_or_untouched) {
        (true, false) => TurnUndoSummaryStatus::Complete,
        (true, true) => TurnUndoSummaryStatus::Partial,
        (false, _) => TurnUndoSummaryStatus::Unchanged,
    }
}
