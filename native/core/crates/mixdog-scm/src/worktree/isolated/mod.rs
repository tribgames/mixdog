//! Isolated worker checkouts and Lead-only single-patch integration.
//!
//! Each isolated worker gets a detached git worktree initialized from a read-only snapshot of the
//! Lead's active checkout (HEAD, staged index, working tree including tracked deletions and
//! non-ignored untracked files; ignored files excluded) plus its own build output directory.
//! Nothing reaches Lead's tree at turn end. When Lead calls integrate for a worker, one patch
//! (copy baseline -> copy's current effective tree) is checked as a whole against Lead's working
//! tree and, only if it applies cleanly, applied unstaged and uncommitted, then the copy is
//! removed.

mod integrate;
mod snapshot;
mod store;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_core_api::domain::process::ProcessManager;
use serde::Deserialize;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::locks::path_key;
use crate::worktree::carry::UNTRACKED_MAX_BYTES;
use crate::worktree::carry::UNTRACKED_MAX_FILES;
use crate::worktree::manager::Worktrees;

pub use store::ISOLATED_STORE_DIR;

/// Untracked dirt limits checked before snapshotting a Lead checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsolationLimits {
    pub max_untracked_files: usize,
    pub max_untracked_bytes: u64,
}

impl Default for IsolationLimits {
    fn default() -> Self {
        Self { max_untracked_files: UNTRACKED_MAX_FILES, max_untracked_bytes: UNTRACKED_MAX_BYTES }
    }
}

/// Typed refusal reasons for isolated worker creation and integration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IsolationReason {
    ProjectMissing,
    NotAGitRepo,
    BareRepo,
    UnbornHead,
    OperationInProgress,
    SparseCheckout,
    SkipWorktree,
    AssumeUnchanged,
    UnmergedPaths,
    DirtySubmodules,
    IntentToAdd,
    NestedRepository,
    TooLarge,
    FilteredPaths,
    InvalidRequest,
    WorkerNotFound,
    DestinationMismatch,
    PatchMismatch,
    UnsupportedModeChange,
    UnsupportedSubmoduleChange,
    DependencySetupFailed,
    ApplyFailed,
    Cancelled,
    Internal,
}

impl IsolationReason {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ProjectMissing => "project-missing",
            Self::NotAGitRepo => "not-a-git-repo",
            Self::BareRepo => "bare-repo",
            Self::UnbornHead => "unborn-head",
            Self::OperationInProgress => "operation-in-progress",
            Self::SparseCheckout => "sparse-checkout",
            Self::SkipWorktree => "skip-worktree",
            Self::AssumeUnchanged => "assume-unchanged",
            Self::UnmergedPaths => "unmerged-paths",
            Self::DirtySubmodules => "dirty-submodules",
            Self::IntentToAdd => "intent-to-add",
            Self::NestedRepository => "nested-repository",
            Self::TooLarge => "too-large",
            Self::FilteredPaths => "filtered-paths",
            Self::InvalidRequest => "invalid-request",
            Self::WorkerNotFound => "worker-not-found",
            Self::DestinationMismatch => "destination-mismatch",
            Self::PatchMismatch => "patch-mismatch",
            Self::UnsupportedModeChange => "unsupported-mode-change",
            Self::UnsupportedSubmoduleChange => "unsupported-submodule-change",
            Self::DependencySetupFailed => "dependency-setup-failed",
            Self::ApplyFailed => "apply-failed",
            Self::Cancelled => "cancelled",
            Self::Internal => "internal",
        }
    }
}

/// A structured refusal from isolated worker preparation or integration.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("[{code}] {message}", code = self.reason.code())]
pub struct IsolationError {
    pub reason: IsolationReason,
    pub message: String,
    pub paths: Vec<String>,
    /// Files already written to Lead's working tree when `git apply` failed partway.
    pub partial_changes: Vec<IntegratedFileChange>,
    /// Absolute paths on Lead's working tree that changed before a partial `git apply` failure.
    pub partial_abs_paths: Vec<PathBuf>,
}

impl IsolationError {
    pub fn new(reason: IsolationReason, message: impl Into<String>) -> Self {
        Self { reason, message: message.into(), paths: Vec::new(), partial_changes: Vec::new(), partial_abs_paths: Vec::new() }
    }

    pub fn with_paths(reason: IsolationReason, message: impl Into<String>, paths: Vec<String>) -> Self {
        Self { reason, message: message.into(), paths, partial_changes: Vec::new(), partial_abs_paths: Vec::new() }
    }

    pub fn with_partial(
        reason: IsolationReason,
        message: impl Into<String>,
        paths: Vec<String>,
        partial_changes: Vec<IntegratedFileChange>,
        partial_abs_paths: Vec<PathBuf>,
    ) -> Self {
        Self { reason, message: message.into(), paths, partial_changes, partial_abs_paths }
    }
}

/// Content fingerprint of one file copied into an isolated checkout at creation so
/// `worker_is_unchanged` and `unrepresented_work` detect edits, removals, or additions inside
/// copied `.worktreeinclude` / `.env*` items without walking unrelated ignored trees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedFileFingerprint {
    pub rel: String,
    pub sha256: String,
    pub is_symlink: bool,
    #[serde(default)]
    pub len: Option<u64>,
}

/// Durable metadata for one isolated worker checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsolatedWorkerRecord {
    pub id: String,
    pub owner_session_id: String,
    pub worker_tag: String,
    pub repo_common_dir: String,
    pub lead_top_level: String,
    pub lead_cwd: String,
    pub project_subdir: String,
    pub worktree_root: String,
    pub effective_cwd: String,
    pub build_dir: String,
    pub baseline_head: String,
    pub baseline_index: String,
    pub baseline_tree: String,
    pub base_ref: String,
    pub created_at_ms: i64,
    #[serde(default)]
    pub worker_session_id: Option<String>,
    #[serde(default)]
    pub include_links: Vec<crate::worktree::include::IncludeItem>,
    #[serde(default)]
    pub include_copy_roots: Vec<String>,
    #[serde(default)]
    pub include_copies: Vec<CopiedFileFingerprint>,
}

/// Request to create an isolated worker checkout from Lead's active checkout.
#[derive(Clone, Debug)]
pub struct CreateWorkerRequest {
    pub lead_cwd: PathBuf,
    pub owner_session_id: String,
    pub worker_tag: String,
    pub limits: IsolationLimits,
}

/// Request to integrate one isolated worker's copy into Lead's working tree.
#[derive(Clone, Debug)]
pub struct IntegrateWorkerRequest {
    pub worker_id: String,
    pub lead_cwd: PathBuf,
    pub owner_session_id: Option<String>,
}

/// File bytes or link target captured for one side of an integrated change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntegratedContent {
    Absent,
    Bytes(Vec<u8>),
    /// Symbolic link target bytes (git mode `120000`).
    Symlink(Vec<u8>),
    /// Entry could not be read during integration; recorded as non-revertable with an accurate reason.
    Omitted {
        size: u64,
        reason: String,
    },
}

impl IntegratedContent {
    pub(crate) fn byte_len(&self) -> usize {
        match self {
            Self::Bytes(bytes) | Self::Symlink(bytes) => bytes.len(),
            Self::Absent | Self::Omitted { .. } => 0,
        }
    }

    pub(crate) fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) | Self::Symlink(bytes) => Some(bytes),
            Self::Absent | Self::Omitted { .. } => None,
        }
    }
}

/// One file or symlink mutation applied to Lead's working tree by `integrate_worker`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegratedFileChange {
    /// Absolute path on Lead's working tree (source path for renames).
    pub path: PathBuf,
    /// Absolute destination path on Lead's working tree for renames.
    pub new_path: Option<PathBuf>,
    pub before: IntegratedContent,
    pub after: IntegratedContent,
    pub before_mode: Option<u32>,
    pub after_mode: Option<u32>,
    pub created_dirs: Vec<PathBuf>,
}

/// Outcome of a clean integration (or no-op integration when the copy had no effective diff).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrateResult {
    pub worker_id: String,
    pub worker_tag: String,
    #[serde(default)]
    pub worker_session_id: Option<String>,
    pub copy_removed: bool,
    pub touched_paths: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(skip)]
    pub applied_changes: Vec<IntegratedFileChange>,
    #[serde(skip)]
    pub applied_abs_paths: Vec<PathBuf>,
}

/// Permit count representing all readers for the creation/integration startup gate.
const CREATION_PERMITS: u32 = u32::MAX >> 3;

/// Per-destination serialization lock for patch check + apply.
pub(crate) struct DestinationGate {
    pub(crate) lock: tokio::sync::Semaphore,
    #[cfg(test)]
    pub(crate) waiters: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) waiter_entered: tokio::sync::Notify,
}

impl Default for DestinationGate {
    fn default() -> Self {
        Self {
            lock: tokio::sync::Semaphore::new(1),
            #[cfg(test)]
            waiters: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            waiter_entered: tokio::sync::Notify::new(),
        }
    }
}

/// Coordinates isolated worker checkouts and Lead-only single-patch integration.
pub struct IsolatedWorkers {
    pub(crate) worktrees: Arc<Worktrees>,
    pub(crate) processes: Arc<dyn ProcessManager>,
    pub(crate) store: store::IsolatedStore,
    destinations: Mutex<HashMap<String, Arc<DestinationGate>>>,
    /// Shared permits taken by worker creation and integration; startup sweep holds all permits.
    pub(crate) creation: Arc<tokio::sync::Semaphore>,
    /// Test-only hook invoked right after `git apply` succeeds and before post-apply capture.
    #[cfg(test)]
    pub(crate) after_apply_hook: Mutex<Option<Arc<dyn Fn(&Path) + Send + Sync>>>,
}

impl IsolatedWorkers {
    pub fn new(worktrees: Arc<Worktrees>, processes: Arc<dyn ProcessManager>) -> Self {
        let store = store::IsolatedStore::new(worktrees.data_dir(), worktrees.scm().lane);
        Self {
            worktrees,
            processes,
            store,
            destinations: Mutex::new(HashMap::new()),
            creation: Arc::new(tokio::sync::Semaphore::new(CREATION_PERMITS as usize)),
            #[cfg(test)]
            after_apply_hook: Mutex::new(None),
        }
    }

    /// Holds back worker creation and integration until the guard drops. The composition root takes
    /// it before an agent can spawn and gives it to the startup sweep.
    pub fn hold_creation(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.creation.clone().try_acquire_many_owned(CREATION_PERMITS).ok()
    }

    pub(crate) fn destination_gate(&self, dest_top_level: &Path) -> Arc<DestinationGate> {
        let key = path_key(dest_top_level);
        let mut map = self.destinations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(key).or_default().clone()
    }

    /// Reads a persisted worker record by id.
    pub async fn get_worker(&self, worker_id: &str, cancel: &CancellationToken) -> Result<Option<IsolatedWorkerRecord>, IsolationError> {
        self.store.read_worker(worker_id, cancel).await
    }

    /// Lists all persisted isolated worker records, failing if any record file cannot be read or parsed.
    pub async fn list_workers_whole(&self, cancel: &CancellationToken) -> Result<Vec<IsolatedWorkerRecord>, IsolationError> {
        self.store.list_workers_whole(cancel).await
    }

    /// Records the worker session id bound to an isolated checkout and ensures its build directory exists.
    #[allow(clippy::disallowed_methods, reason = "build dir creation runs inside maintenance lane")]
    pub async fn bind_worker_session(&self, worker_id: &str, session_id: &str, cancel: &CancellationToken) -> Result<(), IsolationError> {
        if worker_id.is_empty() || session_id.is_empty() {
            return Ok(());
        }
        let Some(mut record) = self.store.read_worker(worker_id, cancel).await? else {
            return Ok(());
        };
        let build_dir = PathBuf::from(&record.build_dir);
        if !record.build_dir.is_empty() {
            store::run_lane(self.store.lane(), cancel, move || {
                for sub in ["cargo-target", "go-cache", "pip-cache"] {
                    std::fs::create_dir_all(build_dir.join(sub))
                        .map_err(|e| IsolationError::new(IsolationReason::Internal, format!("mkdir {}: {e}", build_dir.display())))?;
                }
                Ok(())
            })
            .await?;
        }
        if record.worker_session_id.as_deref() == Some(session_id) {
            return Ok(());
        }
        record.worker_session_id = Some(session_id.to_owned());
        self.store.write_worker(&record, cancel).await
    }

    /// Finds a persisted isolated worker bound to `session_id`.
    pub async fn find_worker_by_session(&self, session_id: &str, cancel: &CancellationToken) -> Result<Option<IsolatedWorkerRecord>, IsolationError> {
        if session_id.trim().is_empty() {
            return Ok(None);
        }
        let workers = self.store.list_workers(cancel).await?;
        Ok(workers.into_iter().rev().find(|w| w.worker_session_id.as_deref() == Some(session_id)))
    }

    /// Finds the persisted isolated worker for `(owner_session_id, tag)` whose copy still exists,
    /// scoped to `lead_cwd`'s repository when `lead_cwd` is supplied so a tag never continues in a
    /// copy belonging to another repository.
    #[allow(clippy::disallowed_methods, reason = "existence check runs on maintenance lane")]
    pub async fn find_worker_by_tag(
        &self,
        owner_session_id: &str,
        tag: &str,
        lead_cwd: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Option<IsolatedWorkerRecord>, IsolationError> {
        let tag = tag.trim();
        if tag.is_empty() {
            return Ok(None);
        }
        let repo_scope = match lead_cwd {
            Some(cwd) => match self.worktrees.inspect_repo(cwd, cancel).await {
                Ok(facts) => Some((path_key(&facts.top_level), path_key(&facts.common_dir))),
                Err(crate::error::ScmFailure::Cancelled) => {
                    return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled"));
                }
                Err(_) => return Ok(None),
            },
            None => None,
        };
        let workers = self.store.list_workers(cancel).await?;
        let candidates: Vec<IsolatedWorkerRecord> = workers
            .into_iter()
            .rev()
            .filter(|w| {
                w.worker_tag == tag
                    && (owner_session_id.is_empty() || w.owner_session_id.is_empty() || w.owner_session_id == owner_session_id)
                    && repo_scope
                        .as_ref()
                        .is_none_or(|(top, common)| path_key(Path::new(&w.lead_top_level)) == *top && path_key(Path::new(&w.repo_common_dir)) == *common)
            })
            .collect();
        store::run_lane(self.store.lane(), cancel, move || Ok(candidates.into_iter().find(|w| Path::new(&w.worktree_root).exists()))).await
    }

    /// Finds a persisted isolated worker whose effective cwd or worktree root contains `cwd`.
    pub async fn find_worker_by_cwd(&self, cwd: &Path, cancel: &CancellationToken) -> Result<Option<IsolatedWorkerRecord>, IsolationError> {
        let target = path_key(cwd);
        let workers = self.store.list_workers(cancel).await?;
        Ok(workers.into_iter().rev().find(|w| {
            let eff = path_key(Path::new(&w.effective_cwd));
            let root = path_key(Path::new(&w.worktree_root));
            target == eff || target == root || target.strip_prefix(root.as_str()).is_some_and(|rest| rest.starts_with('/') || rest.starts_with('\\'))
        }))
    }

    /// Handles session close for any isolated worker bound to `session_id`: removes the entire
    /// worker checkout when unchanged from its baseline (nothing to lose), or removes only its
    /// build folder when edits exist so unmerged work stays intact until integrated.
    #[allow(clippy::disallowed_methods, reason = "the removal is the maintenance-lane job's body")]
    pub async fn remove_build_for_session(&self, session_id: &str, cancel: &CancellationToken) -> Result<(), IsolationError> {
        if session_id.trim().is_empty() {
            return Ok(());
        }
        let workers = self.store.list_workers(cancel).await?;
        for worker in workers.into_iter().filter(|w| w.worker_session_id.as_deref() == Some(session_id)) {
            if self.worker_is_unchanged(&worker, cancel).await? {
                self.remove_worker(&worker.id, cancel).await?;
                continue;
            }
            let build_dir = PathBuf::from(&worker.build_dir);
            store::run_lane(self.store.lane(), cancel, move || match std::fs::remove_dir_all(&build_dir) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(IsolationError::new(IsolationReason::Internal, format!("remove {}: {e}", build_dir.display()))),
            })
            .await?;
        }
        Ok(())
    }
}

pub(crate) fn map_scm_error(failure: ScmFailure) -> IsolationError {
    match failure {
        ScmFailure::Cancelled => IsolationError::new(IsolationReason::Cancelled, "operation was cancelled"),
        ScmFailure::NotARepository => IsolationError::new(IsolationReason::NotAGitRepo, "The project folder is not a git repository."),
        ScmFailure::Coded { code, message, detail, .. } => {
            use mixdog_protocol::DomainErrorDetail;
            let message = message.map(String::from).unwrap_or_else(|| code.to_owned());
            match detail.as_deref() {
                Some(DomainErrorDetail::WorktreeProjectUnknown { .. }) => IsolationError::new(IsolationReason::ProjectMissing, message),
                Some(DomainErrorDetail::WorktreeUnsupportedRepo { .. }) => {
                    let lower = message.to_lowercase();
                    let reason = if lower.contains("bare") {
                        IsolationReason::BareRepo
                    } else if lower.contains("no commits") {
                        IsolationReason::UnbornHead
                    } else {
                        IsolationReason::NotAGitRepo
                    };
                    IsolationError::new(reason, message)
                }
                Some(DomainErrorDetail::WorktreeDirty { reason, cause, paths, .. }) => {
                    let typed = match reason.as_deref() {
                        Some("operation-in-progress") => IsolationReason::OperationInProgress,
                        Some("sparse-checkout") => IsolationReason::SparseCheckout,
                        Some("skip-worktree") => IsolationReason::SkipWorktree,
                        Some("assume-unchanged") => IsolationReason::AssumeUnchanged,
                        Some("unmerged-paths") => IsolationReason::UnmergedPaths,
                        Some("dirty-submodules") => IsolationReason::DirtySubmodules,
                        Some("intent-to-add") => IsolationReason::IntentToAdd,
                        Some("nested-repository") => IsolationReason::NestedRepository,
                        Some("too-large") => IsolationReason::TooLarge,
                        Some("filtered-paths") => IsolationReason::FilteredPaths,
                        _ => IsolationReason::Internal,
                    };
                    let msg = cause.clone().filter(|c| !c.is_empty()).unwrap_or(message);
                    IsolationError::with_paths(typed, msg, paths.clone().unwrap_or_default())
                }
                _ => IsolationError::new(IsolationReason::Internal, format!("{code}: {message}")),
            }
        }
        other => IsolationError::new(IsolationReason::Internal, other.to_string()),
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
