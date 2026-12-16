//! The turn review: the files a turn's tools write, folded into one review per turn (Node
//! `turn-snapshot.mjs`, `patch/ui-diff.mjs`). One component owns it (`mixdog-core::turn_review`);
//! the edit and `apply_patch` tools, the office and tidy writers, the worker turns, the source
//! control review bases and the client methods all feed and read it through [`TurnReviewApi`].

use async_trait::async_trait;
use bytes::Bytes;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

/// Per-file snapshot limit (Node `PATCH_EDIT_MAX_BYTES`).
pub const PATCH_EDIT_MAX_BYTES: usize = 64 * 1024 * 1024;
// Room for one maximum-size edit's before and after content plus small edits.
pub const MAX_TRACKED_CONTENT_BYTES: usize = 2 * PATCH_EDIT_MAX_BYTES + 32 * 1024 * 1024;
/// Largest single-file patch a record keeps replayable.
pub const TURN_CHANGE_FILE_PATCH_MAX_BYTES: usize = 8 * 1024 * 1024;

/// One side of a changed file as the review keeps it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReviewContent {
    /// The file does not exist on this side.
    Absent,
    Bytes(Bytes),
    /// A symbolic link whose target bytes were captured (git mode `120000`).
    Symlink(Bytes),
    /// The bytes were not captured (binary, oversized, or unreadable): the review lists the path
    /// as changed and offers no diff or undo for it. `reason` is the capture's own word
    /// (`oversized`, `unreadable`, …).
    Omitted {
        size: u64,
        reason: Option<String>,
    },
}

impl ReviewContent {
    pub fn bytes(value: impl Into<Bytes>) -> Self {
        Self::Bytes(value.into())
    }

    pub fn symlink(target: impl Into<Bytes>) -> Self {
        Self::Symlink(target.into())
    }
}

/// A file a tool call changed. A rename carries `new_path` (the destination); `before` is the
/// source's state and `after` the destination's.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CallChange {
    pub path: String,
    pub new_path: Option<String>,
    pub before: ReviewContent,
    pub after: ReviewContent,
}

/// Optional OS permission bits and newly created ancestor directories captured alongside a
/// [`CallChange`] (`mode & 0o777` on Unix; `0o444`/`0o644` readonly bit encoding on Windows).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct CallChangeModes {
    pub before_mode: Option<u32>,
    pub after_mode: Option<u32>,
    /// Absolute or base-relative directories newly created by this tool call (never pre-existing dirs).
    pub created_dirs: Vec<String>,
}

/// Encode a Windows readonly flag as the POSIX-compatible mode bits stored on [`CallChangeModes`]
/// (`0o444` when readonly, `0o644` otherwise).
pub const fn windows_readonly_mode(readonly: bool) -> u32 {
    if readonly { 0o444 } else { 0o644 }
}

/// Capture OS permission bits for a regular file (`mode & 0o777` on Unix, `0o444`/`0o644`
/// readonly encoding on Windows, `None` on other platforms).
pub fn file_mode_from_permissions(perms: &std::fs::Permissions) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(perms.mode() & 0o777)
    }
    #[cfg(windows)]
    {
        Some(windows_readonly_mode(perms.readonly()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = perms;
        None
    }
}

/// Normalize native path separators to `/` only where `\` is a path separator (Windows).
/// On Unix, `\` is a valid literal filename character and must not be turned into `/`.
pub fn normalize_sep(value: &str) -> String {
    if cfg!(windows) { value.replace('\\', "/") } else { value.to_owned() }
}

/// Canonical path comparison key (`changePathKey`): trimmed, forward slashes and case-folded on
/// Windows; trimmed verbatim on Unix.
pub fn change_path_key(value: &str) -> String {
    let text = normalize_sep(mixdog_js::js_trim(value));
    if cfg!(windows) { text.to_lowercase() } else { text }
}

/// Exact path comparison key: never trims leading or trailing whitespace, normalizes `\` to `/`
/// and case-folds on Windows; verbatim on Unix.
pub fn exact_path_key(value: &str) -> String {
    let text = normalize_sep(value);
    if cfg!(windows) { text.to_lowercase() } else { text }
}

/// The identity of a running turn's review: completing with it can only ever seal that turn.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TurnToken {
    pub generation: u64,
    pub checkpoint_id: String,
}

/// How a turn opens its review.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct TurnOpen {
    /// The turn's own checkpoint id (submission id, or the turn's input item id).
    pub checkpoint_id: String,
}

/// What a worker's review hands its owner when it completes: the patches its tool results carried
/// (used when the worker tracked nothing of its own).
pub type WorkerPatches = Vec<String>;

/// A worker execution bound to its owner's review (`beginAgentTurnReview`).
pub trait AgentReview: Send + Sync {
    /// Idempotent: the first call hands the worker's edits to its owner.
    fn complete(&self, patches: WorkerPatches) -> bool;
}

/// A reply object in Node's key order.
pub type Reply = Map<String, Value>;

/// Why a review operation failed: the message Node's error carried, plus a closed cause code when applicable.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReviewError {
    pub message: String,
    /// `TypeError` in Node (a missing argument), else `Error`.
    pub type_error: bool,
    /// Closed refusal/conflict cause for per-turn change card undo/reapply.
    pub code: Option<mixdog_protocol::TurnReviewErrorCode>,
    /// Affected file path when the refusal names one.
    pub path: Option<String>,
}

impl ReviewError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), type_error: false, code: None, path: None }
    }

    pub fn type_error(message: impl Into<String>) -> Self {
        Self { message: message.into(), type_error: true, code: None, path: None }
    }

    pub fn coded(code: mixdog_protocol::TurnReviewErrorCode, message: impl Into<String>) -> Self {
        Self { message: message.into(), type_error: false, code: Some(code), path: None }
    }

    pub fn coded_path(code: mixdog_protocol::TurnReviewErrorCode, path: impl Into<String>, message: impl Into<String>) -> Self {
        let path = path.into();
        Self { message: message.into(), type_error: false, code: Some(code), path: (!path.is_empty()).then_some(path) }
    }

    pub fn type_error_coded(code: mixdog_protocol::TurnReviewErrorCode, message: impl Into<String>) -> Self {
        Self { message: message.into(), type_error: true, code: Some(code), path: None }
    }
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ReviewError {}

/// Options of a turn-review read (`getTurnReviewDiff`).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct ReviewRead {
    /// The client's tag of the review it holds: an unchanged review answers with the tag alone.
    pub known: Option<String>,
    /// Leave the patch text out (a collapsed review bar).
    pub summary: bool,
}

/// Options of a historical per-turn read (`getTurnChanges`).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct ChangesRead {
    pub checkpoint_id: String,
    pub patch: bool,
    pub file: Option<String>,
}

/// Told when open reviews must read again (`noteTurnReviewChanged`, which `onTurnReviewChanged`
/// listeners receive once per task). Node's signal names no session.
pub type ReviewChanged = std::sync::Arc<dyn Fn() + Send + Sync>;

/// What `onTurnReviewChanged` returns (`() => set.delete(fn)`): drops the listener's registration and answers whether there was
/// one to drop.
pub type ReviewUnsubscribe = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// One checkpoint requested for an all-or-nothing undo-to-point operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoToPointCheckpoint {
    pub checkpoint_id: String,
    /// The thread/session that originally owned this checkpoint, when known by the session actor.
    /// A checkpoint owned by a different session is refused as inherited.
    pub owner_session_id: Option<String>,
}

/// Request to preview a crash-safe, all-or-nothing undo-to-point operation without writing to disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoToPointPreviewRequest {
    /// Session owning the checkpoints being previewed.
    pub session_id: String,
    /// Checkpoints to revert, newest turn first.
    pub checkpoints: Vec<UndoToPointCheckpoint>,
    /// Optional workspace root used when all requested checkpoints are no-ops.
    pub worktree_root: Option<String>,
}

/// Preview state of one file in a checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoPreviewFileState {
    Revertable,
    AlreadyReverted,
    NotRevertable,
}

/// Read-only preview classification of one file inside a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPreviewFile {
    pub path: String,
    pub old_path: Option<String>,
    pub state: UndoPreviewFileState,
    pub reason: Option<UndoToPointRefusalReason>,
    pub detail: Option<String>,
    /// True when this file is `NotRevertable` because it was hand-edited after the turn
    /// (`FileModifiedSinceTurn`) and can be force-restored to its turn-start state while
    /// preserving the current disk bytes for rollback and reapply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_restorable: bool,
}

/// Read-only preview classification of one checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPreviewCheckpoint {
    pub checkpoint_id: String,
    pub disposition: UndoCheckpointDisposition,
    pub revision: u64,
    pub status: String,
    pub turn_reason: Option<UndoToPointRefusalReason>,
    pub turn_detail: Option<String>,
    pub files: Vec<UndoPreviewFile>,
}

/// Read-only preview result for an undo-to-point operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoToPointPreview {
    /// Deterministic SHA-256 hex digest over the inspected turn change records (status, revision, file states).
    pub change_fingerprint: String,
    pub checkpoints: Vec<UndoPreviewCheckpoint>,
    pub has_file_changes: bool,
    pub has_revertable_files: bool,
    pub refusals: Vec<UndoToPointRefusal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_covered_scopes: Vec<NotCoveredScope>,
}

/// Request to prepare a crash-safe, all-or-nothing undo-to-point operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoToPointPrepareRequest {
    /// Caller-supplied unique operation id naming the operation-owned durable storage.
    pub operation_id: String,
    /// Session owning the checkpoints being reverted.
    pub session_id: String,
    /// Checkpoints to revert, newest turn first.
    pub checkpoints: Vec<UndoToPointCheckpoint>,
    /// Optional workspace root used when all requested checkpoints are no-ops.
    pub worktree_root: Option<String>,
    /// When true, include every force-restorable hand-edited (`FileModifiedSinceTurn`) file in
    /// the restore, keeping its current disk bytes recoverable for rollback and reapply.
    #[serde(default)]
    pub force_all_modified: bool,
    /// Root-relative paths of specific hand-edited (`FileModifiedSinceTurn`) files to force-restore.
    /// Ignored for paths whose refusal is not `FileModifiedSinceTurn`.
    #[serde(default)]
    pub force_paths: Vec<String>,
}

/// Why a turn or path refused undo-to-point during `prepare`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoToPointRefusalReason {
    RecordMissingOrEvicted,
    ReviewUnsealed,
    ReviewStateUnknown,
    OutsideRoot,
    ContentOmitted,
    CaptureFailed,
    MissingEndFingerprint,
    FileModifiedSinceTurn,
    PatchMismatch,
    RenameDestinationExists,
    InheritedCheckpoint,
    RootUnavailable,
    RootMismatch,
    UnsupportedFilesystem,
    UnsafeReplacement,
    InvalidOperation,
}

/// One refusal entry listing the turn, affected path (when applicable), reason and detail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoToPointRefusal {
    pub checkpoint_id: String,
    pub path: Option<String>,
    pub reason: UndoToPointRefusalReason,
    pub detail: String,
}

/// Error returned by the undo-to-point file-side phases.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UndoToPointError {
    Refused { refusals: Vec<UndoToPointRefusal> },
    NotFound { operation_id: String },
    CorruptManifest { operation_id: String, detail: String },
    RootSubstituted { expected_path: String, detail: String },
    Conflict { path: String, detail: String },
    Io { detail: String },
}

impl std::fmt::Display for UndoToPointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused { refusals } => {
                write!(f, "undo-to-point refused ({} issue(s))", refusals.len())?;
                if let Some(first) = refusals.first() {
                    write!(f, ": turn {}", first.checkpoint_id)?;
                    if let Some(path) = &first.path {
                        write!(f, " path {path}")?;
                    }
                    write!(f, " ({:?}): {}", first.reason, first.detail)?;
                }
                Ok(())
            }
            Self::NotFound { operation_id } => write!(f, "undo-to-point operation not found: {operation_id}"),
            Self::CorruptManifest { operation_id, detail } => write!(f, "undo-to-point manifest corrupt ({operation_id}): {detail}"),
            Self::RootSubstituted { expected_path, detail } => write!(f, "undo-to-point root substituted ({expected_path}): {detail}"),
            Self::Conflict { path, detail } => write!(f, "undo-to-point conflict on {path}: {detail}"),
            Self::Io { detail } => write!(f, "undo-to-point I/O error: {detail}"),
        }
    }
}

impl std::error::Error for UndoToPointError {}

/// Verified OS identity of the workspace root directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRootIdentity {
    pub canonical_path: String,
    /// Reboot-stable volume identity (macOS `ATTR_VOL_UUID` hash, Linux `FS_IOC_GETFSUUID`/`f_fsid` hash, or Windows volume serial number).
    pub volume: u64,
    /// Unix `st_ino` or Windows file index.
    pub file_id: u128,
    /// `"git"` or `"tracked"`.
    pub kind: String,
}

/// How one checkpoint participates in a prepared undo-to-point operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoCheckpointDisposition {
    Revert,
    NoEdits,
    AlreadyReverted,
}

/// Per-checkpoint summary returned by `prepare`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPreparedCheckpoint {
    pub checkpoint_id: String,
    pub disposition: UndoCheckpointDisposition,
    pub initial_revision: u64,
    pub reverted_paths: Vec<String>,
}

/// Summary of a durably prepared undo-to-point operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPrepared {
    pub operation_id: String,
    pub session_id: String,
    pub root: UndoRootIdentity,
    pub manifest_sha256: String,
    pub affected_paths: Vec<String>,
    pub checkpoints: Vec<UndoPreparedCheckpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded: Vec<UndoToPointRefusal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_covered_scopes: Vec<NotCoveredScope>,
    /// Hand-edited workspace paths force-restored by this prepare (excludes auto-restored user-deleted paths).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced_paths: Vec<String>,
}

/// Crash-recovery classification of one affected path from manifest and displacement evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UndoPathClass {
    /// Net-zero path (`initial == desired`): not evidence that installation started or rolled back.
    NoOp,
    Initial,
    InFlightInstallDisplaced,
    Desired,
    InFlightRollbackDisplaced,
    Neither {
        detail: String,
    },
}

/// Crash-recovery classification of one checkpoint's review state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoReviewStateClass {
    NoOp,
    Initial,
    Desired,
    Partial,
    RecordEvicted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoClassifiedPath {
    pub path: String,
    pub class: UndoPathClass,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoClassifiedCheckpoint {
    pub checkpoint_id: String,
    pub disposition: UndoCheckpointDisposition,
    pub state: UndoReviewStateClass,
}

/// Full read-only crash-recovery classification of a prepared operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoClassification {
    pub operation_id: String,
    pub session_id: String,
    pub root_matches: bool,
    pub root_detail: Option<String>,
    pub paths: Vec<UndoClassifiedPath>,
    pub checkpoints: Vec<UndoClassifiedCheckpoint>,
}

/// Outcome of `install` or `resume`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoInstallOutcome {
    pub operation_id: String,
    pub installed_paths: Vec<String>,
    pub already_desired_paths: Vec<String>,
    pub reconciled_checkpoints: Vec<String>,
    pub evicted_checkpoints: Vec<String>,
}

/// Per-path status of `rollback`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UndoRollbackPathStatus {
    Restored,
    AlreadyInitial,
    SkippedThirdVersion { detail: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRollbackPathOutcome {
    pub path: String,
    pub status: UndoRollbackPathStatus,
}

/// Outcome of `rollback`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRollbackOutcome {
    pub operation_id: String,
    pub paths: Vec<UndoRollbackPathOutcome>,
    pub restored_checkpoints: Vec<String>,
    pub evicted_checkpoints: Vec<String>,
    pub skipped_checkpoints: Vec<String>,
    pub clean: bool,
}

/// Expected settled workspace state required before `reclaim_undo_to_point` may delete the
/// operation directory (the only copy of the turns' content).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoReclaimTarget {
    /// Undo committed: every non-noop path must be verified at its `Desired` image.
    Committed,
    /// Undo rolled back / abandoned: every non-noop path must be verified at `Initial` (or untouched by this op).
    Restored,
}

/// Outcome of `reclaim`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReclaimOutcome {
    pub operation_id: String,
    pub removed_operation_dir: bool,
    pub removed_workspace_artifacts: usize,
    pub preserved_artifacts: Vec<String>,
    /// `true` only when the workspace was verified to match the requested settled target (or no
    /// manifest remained on disk); `false` when reclaim declined to delete operation storage.
    #[serde(default)]
    pub workspace_verified: bool,
}

/// How faithfully a path's turn-start bytes were captured or restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryExactness {
    /// Raw working-file bytes captured before the first tool dispatch of the turn (byte-for-byte).
    ExactRaw,
    /// Clean tracked file at turn start: Git checkout representation of the start blob.
    GitClean,
    /// Dirty or untracked at turn start, but raw capture did not settle before first tool dispatch
    /// or the file moved during capture; falls back to Git's representation ("Git version, line endings may differ").
    GitVersionFallback,
    /// Start bytes did not fit the turn/session blob budget at seal, so undo read the clean
    /// tracked object directly from the user's repository (read-only, optional locks off).
    UserRepoGitFallback,
}

impl RecoveryExactness {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ExactRaw => "exact working-file bytes",
            Self::GitClean => "Git clean checkout bytes",
            Self::GitVersionFallback => "Git version, line endings may differ",
            Self::UserRepoGitFallback => "restored from user repository Git object",
        }
    }
}

/// Why a path's start or end state is excluded/unknown rather than present or absent.
/// Excluded is strictly distinct from absent: it is never recorded or restored as a deletion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryExcludedReason {
    OverSizeLimit,
    IgnoredRuleChanged,
    Unreadable,
    ScanFailed,
    CaptureInterrupted,
    BudgetExceeded,
    UnsafePath,
    NonRegularFile,
}

impl RecoveryExcludedReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::OverSizeLimit => "exceeded 2 MiB raw file limit",
            Self::IgnoredRuleChanged => "ignore rule changed during turn",
            Self::Unreadable => "file was unreadable during capture",
            Self::ScanFailed => "snapshot scan failed",
            Self::CaptureInterrupted => "capture was interrupted",
            Self::BudgetExceeded => "not captured (budget)",
            Self::UnsafePath => "unsafe or nested repository path",
            Self::NonRegularFile => "special file or non-regular entry",
        }
    }
}

/// Observed state of one path at turn start or turn end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecoveryPathState {
    Absent,
    Present {
        sha256: String,
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_oid: Option<String>,
        #[serde(default)]
        blob_stored: bool,
    },
    Excluded {
        reason: RecoveryExcludedReason,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
}

/// Scopes not covered by turn undo, reported honestly per scope (never as invented file lists).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotCoveredScope {
    IgnoredFiles,
    UntrackedOverLimit,
    NonGitFolders,
    NestedRepositoriesAndSubmodules,
    SpecialFilesAndMetadataOnlyContents,
    BackgroundChangesAfterSeal,
    GitDirectory,
    SharedFolderCommandChanges,
}

impl NotCoveredScope {
    pub const fn description(self) -> &'static str {
        match self {
            Self::IgnoredFiles => "ignored files",
            Self::UntrackedOverLimit => "untracked files over 2 MiB",
            Self::NonGitFolders => "folders that are not Git repositories",
            Self::NestedRepositoriesAndSubmodules => "contents of nested repositories and submodules",
            Self::SpecialFilesAndMetadataOnlyContents => "special files, hard-link topology, ACLs/alternate streams (contents only)",
            Self::BackgroundChangesAfterSeal => "later background changes are outside this checkpoint",
            Self::GitDirectory => "the .git directory itself",
            Self::SharedFolderCommandChanges => "command changes while another session shared the folder",
        }
    }
}

/// Per-path outcome of a turn undo or reapply operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnUndoPathStatus {
    RestoredInPlace,
    AlreadyInTargetState,
    LeftUntouchedChangedAfterTurn,
    LeftUntouchedConflict,
    LeftUntouchedOverBudget,
    NotCaptured,
}

/// Detailed per-path outcome returned by turn undo / reapply for the desktop card and callers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoPathOutcome {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: TurnUndoPathStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exactness: Option<RecoveryExactness>,
    #[serde(default)]
    pub earlier_version_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_blob_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_reason: Option<RecoveryExcludedReason>,
}

/// Honest summary status of a turn undo / reapply operation.
/// Never reports `Complete` when any path was left untouched or not captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnUndoSummaryStatus {
    Complete,
    Partial,
    Unchanged,
}

/// Structured result exposed in turn undo / reapply replies for desktop UI and callers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoResult {
    pub status: TurnUndoSummaryStatus,
    #[serde(default)]
    pub outcomes: Vec<TurnUndoPathOutcome>,
    #[serde(default)]
    pub not_covered_scopes: Vec<NotCoveredScope>,
}

fn unsupported() -> UndoToPointError {
    UndoToPointError::Io { detail: "undo-to-point is not supported by this implementation".into() }
}

/// Measured shadow-snapshot disk usage for one project's Git checkout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUndoSnapshotsUsage {
    pub repository_root: Option<String>,
    pub exists: bool,
    pub bytes: u64,
    pub busy: bool,
}

/// Outcome of explicitly clearing one project's shadow-snapshot storage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUndoSnapshotsClear {
    pub cleared: bool,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
}

/// The turn review as the rest of the core sees it.
#[async_trait]
pub trait TurnReviewApi: Send + Sync {
    // ── per-call recording (tools) ─────────────────────────────────────────

    /// A committed edit or `apply_patch` call: folds its changes into the session's turn review and
    /// keeps the call's own card diff for [`take_call_diff`](Self::take_call_diff). `base_path` is
    /// the directory the call resolved its paths against. Best effort: it never fails the call.
    /// The diff work runs off the caller's poll.
    async fn record_call(&self, call_id: &str, session_id: &str, base_path: &str, changes: Vec<CallChange>);

    /// Like [`record_call`](Self::record_call), carrying original/resulting file mode bits when
    /// captured (required to faithfully recreate deleted files without guessing `0o644`).
    async fn record_call_with_modes(&self, call_id: &str, session_id: &str, base_path: &str, changes: Vec<(CallChange, CallChangeModes)>) {
        self.record_call(call_id, session_id, base_path, changes.into_iter().map(|(c, _)| c).collect()).await;
    }

    /// A tool without a per-call card (tidy, office): its writes join the turn review with their
    /// own line counts. Best effort.
    async fn record_tool_changes(&self, session_id: &str, base_path: &str, changes: Vec<CallChange>);

    /// Like [`record_tool_changes`](Self::record_tool_changes), carrying captured file mode bits.
    async fn record_tool_changes_with_modes(&self, session_id: &str, base_path: &str, changes: Vec<(CallChange, CallChangeModes)>) {
        self.record_tool_changes(session_id, base_path, changes.into_iter().map(|(c, _)| c).collect()).await;
    }

    /// Remaining byte headroom in `session_id`'s active turn tracker before hitting
    /// [`MAX_TRACKED_CONTENT_BYTES`]. Returns `0` if the tracker is sealed or already invalid.
    fn tracked_content_budget(&self, _session_id: &str) -> usize {
        MAX_TRACKED_CONTENT_BYTES
    }

    /// Like [`record_tool_changes_with_modes`](Self::record_tool_changes_with_modes), but only
    /// admits changes that fit within the tracker's existing limits so an oversized batch never
    /// invalidates the session's prior tracked edits; skipped paths remain for seal-time recovery.
    async fn record_tool_changes_within_budget(&self, session_id: &str, base_path: &str, changes: Vec<(CallChange, CallChangeModes)>) {
        self.record_tool_changes_with_modes(session_id, base_path, changes).await;
    }

    /// The card diff of a finished call, once (`takeApplyPatchUiDiff`): the tool result carries it
    /// as `uiDiff`.
    fn take_call_diff(&self, call_id: &str) -> Option<String>;

    /// A boundary the review follows (`noteTurnWorktreeChange`): files a tool wrote, or `None`
    /// when anything may have changed (a shell, terminal or git command finished).
    fn note_change(&self, paths: Option<&[String]>);

    /// `onTurnReviewChanged(listener)`: runs whenever a boundary stamped a worktree or a capture changed
    /// what a review shows. A review that is not wired tells no one.
    fn on_review_changed(&self, _listener: ReviewChanged) -> ReviewUnsubscribe {
        std::sync::Arc::new(|| false)
    }

    // ── turn lifecycle ─────────────────────────────────────────────────────

    async fn begin_turn(&self, worktree: &str, session_id: &str, open: TurnOpen) -> Option<TurnToken>;

    /// Synchronously marks `checkpoint_id` as closing before its async seal runs so late worker
    /// completions park for the next turn instead of joining the ended one.
    fn close_turn(&self, _session_id: &str, _checkpoint_id: &str) {}

    /// Seals the turn (`completeTurnSnapshot`); `expected` makes a delayed call a no-op once a
    /// newer turn began.
    async fn complete_turn(&self, session_id: &str, expected: Option<&TurnToken>) -> bool;

    /// A worker execution joins its owner's review.
    fn begin_agent_review(&self, owner_session_id: &str, child_session_id: &str, agent: &str, tag: &str) -> Option<Box<dyn AgentReview>>;

    /// The session was deleted: its turn, parked worker reviews and bound trackers go.
    fn forget_session(&self, session_id: &str);

    /// Release only this automatically deleted session's checkpoints once no surviving fork needs it.
    async fn purge_session_checkpoints(&self, _session_id: &str) -> Result<(), ReviewError> {
        Err(ReviewError::new("Session checkpoint cleanup is not supported"))
    }

    // ── reads and undo ─────────────────────────────────────────────────────

    async fn turn_review_diff(&self, worktree: &str, session_id: &str, read: ReviewRead) -> Reply;
    async fn turn_review_file_patch(&self, worktree: &str, session_id: &str, file: &str) -> Reply;
    /// `getSessionReviewDiff`: the session's net change, which survives turn boundaries and has no
    /// revert contract.
    async fn session_review_diff(&self, worktree: &str, session_id: &str) -> Reply;
    /// `getSessionReviewFilePatch`: one file of the session review with its whole patch; `old_path`
    /// is a rename's source.
    async fn session_review_file_patch(&self, worktree: &str, session_id: &str, file: &str, old_path: &str) -> Reply;
    async fn revert_turn_review(&self, worktree: &str, session_id: &str, checkpoint_id: &str) -> Result<Reply, ReviewError>;
    async fn revert_turn_review_file(&self, worktree: &str, session_id: &str, file: &str, checkpoint_id: &str) -> Result<Reply, ReviewError>;
    async fn turn_changes(&self, session_id: &str, read: ChangesRead) -> Result<Reply, ReviewError>;
    /// `revision` is the record revision the caller read; anything but an integer is a
    /// `TypeError`, a stale one `turn changes changed; refresh`.
    async fn revert_turn_changes(&self, session_id: &str, checkpoint_id: &str, file: Option<&str>, revision: f64) -> Result<Reply, ReviewError>;
    async fn reapply_turn_changes(&self, session_id: &str, checkpoint_id: &str, file: Option<&str>, revision: f64) -> Result<Reply, ReviewError>;
    async fn clear_change_history(&self, session_id: &str) -> Result<Reply, ReviewError>;

    // ── crash-safe undo-to-point phases ───────────────────────────────────

    async fn preview_undo_to_point(&self, _request: UndoToPointPreviewRequest) -> Result<UndoToPointPreview, UndoToPointError> {
        Err(unsupported())
    }

    async fn prepare_undo_to_point(&self, _request: UndoToPointPrepareRequest) -> Result<UndoPrepared, UndoToPointError> {
        Err(unsupported())
    }

    async fn install_undo_to_point(&self, _session_id: &str, _operation_id: &str) -> Result<UndoInstallOutcome, UndoToPointError> {
        Err(unsupported())
    }

    async fn rollback_undo_to_point(&self, _session_id: &str, _operation_id: &str) -> Result<UndoRollbackOutcome, UndoToPointError> {
        Err(unsupported())
    }

    async fn classify_undo_to_point(&self, _session_id: &str, _operation_id: &str) -> Result<UndoClassification, UndoToPointError> {
        Err(unsupported())
    }

    async fn resume_undo_to_point(&self, _session_id: &str, _operation_id: &str) -> Result<UndoInstallOutcome, UndoToPointError> {
        Err(unsupported())
    }

    /// A durable receipt unlocked the thread, but the operation's separate recovery files must stay.
    async fn retain_settled_undo(&self, _session_id: &str, _operation_id: &str) -> Result<(), UndoToPointError> {
        Err(unsupported())
    }

    async fn reclaim_undo_to_point(&self, _session_id: &str, _operation_id: &str, _target: UndoReclaimTarget) -> Result<UndoReclaimOutcome, UndoToPointError> {
        Err(unsupported())
    }

    // ── state-comparison turn recovery ────────────────────────────────────

    /// Marks the first tool dispatch of `checkpoint_id` (right after the turn-start snapshot is
    /// ready). Background turn-start raw-byte copies are admitted only if they finished before
    /// this boundary.
    fn note_turn_tool_dispatch(&self, _session_id: &str, _checkpoint_id: &str) {}

    /// Reads the preserved earlier (turn-start) bytes for `path` in `checkpoint_id` from private
    /// recovery storage (or read-only user Git fallback for clean tracked files), without ever
    /// writing beside the live file.
    async fn read_recovery_blob(&self, _session_id: &str, _checkpoint_id: &str, _path: &str) -> Result<Option<Vec<u8>>, ReviewError> {
        Ok(None)
    }

    // ── per-project shadow undo-snapshot management ───────────────────────

    /// Resolves the Git checkout root whose shadow repository backs `project_path` (`None` outside Git).
    async fn project_undo_snapshots_root(&self, _project_path: &str) -> Option<String> {
        None
    }

    /// Measures per-project shadow snapshot bytes and turn-review busyness without initializing storage.
    async fn project_undo_snapshots_usage(&self, _project_path: &str) -> Result<ProjectUndoSnapshotsUsage, ReviewError> {
        Ok(ProjectUndoSnapshotsUsage::default())
    }

    /// Explicitly removes `expected_repository_root`'s shadow snapshot storage once no turn, seal,
    /// recovery capture, or undo operation is active on that checkout root and its measured
    /// aggregate logical bytes still match `expected_bytes` (or storage is already absent).
    async fn clear_project_undo_snapshots(&self, _expected_repository_root: &str, _expected_bytes: u64) -> Result<ProjectUndoSnapshotsClear, ReviewError> {
        Ok(ProjectUndoSnapshotsClear::default())
    }
}
