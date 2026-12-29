//! Repository facts read without a process (gix): identity, HEAD, ref ids, the index
//! checksum, and the state markers of an operation in progress. Everything here is blocking
//! and runs through [`on_lane`]: on the maintenance lane, or a request's lane inside [`serving`].

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;

use mixdog_core_api::domain::repo::InspectorKey;
use mixdog_core_api::domain::repo::ObjectId;
use mixdog_core_api::domain::repo::RepoOperation;
use mixdog_rt::InteractiveIo;
use mixdog_rt::JobDropped;
use mixdog_rt::JobHandle;
use mixdog_rt::LaneKind;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::SubmitWaitError;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;

/// Where a repository lives. `common_dir` is shared by every linked work tree; `git_dir` is
/// this work tree's own (HEAD, index and operation markers).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoIdentity {
    pub work_tree: Option<PathBuf>,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
}

tokio::task_local! {
    /// The lane of the request a future serves ([`serving`]).
    static SERVING: InteractiveIo;
}

/// Runs `future` as a request a caller waits for: its lane jobs go to `lane`, not behind the background work that fills the
/// maintenance lane. A task it spawns and waits for keeps the lane through [`carried`]; one nobody waits for stays on the
/// maintenance lane.
pub async fn serving<F: std::future::Future>(lane: InteractiveIo, future: F) -> F::Output {
    SERVING.scope(lane, future).await
}

/// `future` on the lane of the request it is made under, for a task spawned off that request and awaited by it; made
/// outside a request, it is `future` as it is.
pub(crate) fn carried<F: std::future::Future>(future: F) -> impl std::future::Future<Output = F::Output> {
    let request = SERVING.try_with(|request| *request).ok();
    async move {
        match request {
            Some(lane) => SERVING.scope(lane, future).await,
            None => future.await,
        }
    }
}

/// Runs `job` on the maintenance lane, or on the request's lane inside [`serving`]; the caller's cancellation drops it at dequeue.
/// Background work waits for its place in a full lane, a request is refused there. `QueueFull` is never an answer about what was
/// asked ([`ScmFailure::is_unanswered`]).
pub async fn on_lane<R: Send + 'static>(lane: MaintenanceIo, cancel: &CancellationToken, job: impl FnOnce() -> R + Send + 'static) -> Result<R, ScmFailure> {
    let full = |queue: LaneKind| ScmFailure::QueueFull { queue: queue.name().to_owned() };
    let admitted = if SERVING.try_with(|_| ()).is_ok() {
        admit(lane, cancel, job)?
    } else {
        lane.submit_wait(cancel, move |_proof| job()).await.map_err(|refused| match refused {
            SubmitWaitError::Full(_) | SubmitWaitError::Wedged(_) => full(MaintenanceIo::KIND),
            SubmitWaitError::Cancelled | SubmitWaitError::ShutDown(_) => ScmFailure::Cancelled,
        })?
    };
    admitted.await.map_err(|dropped| match dropped {
        JobDropped::Wedged | JobDropped::NotStarted => full(MaintenanceIo::KIND),
        JobDropped::Dropped | JobDropped::Cancelled | JobDropped::ShutDown => ScmFailure::Cancelled,
    })
}

/// Queues `job` on the maintenance lane (the request's lane inside [`serving`]) without waiting for it: a lane that refuses it
/// answers `QueueFull` at once, so a caller can change its own state only after the job that goes with the change is admitted.
/// The caller's cancellation drops it at dequeue.
pub fn admit<R: Send + 'static>(lane: MaintenanceIo, cancel: &CancellationToken, job: impl FnOnce() -> R + Send + 'static) -> Result<JobHandle<R>, ScmFailure> {
    let submitted = match SERVING.try_with(|request| *request) {
        Ok(request) => request.submit(cancel, move |_proof| job()),
        Err(_) => lane.submit(cancel, move |_proof| job()),
    };
    submitted.map_err(|full| ScmFailure::QueueFull { queue: full.lane.name().to_owned() })
}

fn open(path: &Path) -> Result<gix::Repository, ScmFailure> {
    gix::discover(path).map_err(|_| ScmFailure::NotARepository)
}

/// The repository containing `cwd`.
pub fn discover(cwd: &Path) -> Result<RepoIdentity, ScmFailure> {
    let repo = open(cwd)?;
    Ok(RepoIdentity { work_tree: repo.workdir().map(Path::to_path_buf), git_dir: repo.git_dir().to_path_buf(), common_dir: repo.common_dir().to_path_buf() })
}

/// HEAD's commit id; `None` on an unborn branch.
pub fn head_oid(identity: &RepoIdentity) -> Result<Option<ObjectId>, ScmFailure> {
    let repo = open(&identity.git_dir)?;
    Ok(repo.head_id().ok().map(|id| ObjectId(id.to_hex().to_string())))
}

/// The checksum that ends the index file (its content address), read without loading it.
pub fn index_checksum(identity: &RepoIdentity) -> Result<Option<String>, ScmFailure> {
    let path = identity.git_dir.join("index");
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let hash_len = open(&identity.git_dir)?.object_hash().len_in_bytes() as i64;
    let size = file.metadata()?.len() as i64;
    if size < hash_len {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-hash_len))?;
    let mut tail = vec![0u8; hash_len as usize];
    file.read_exact(&mut tail)?;
    Ok(Some(hex(&tail)))
}

pub use mixdog_js::hex_encode as hex;

/// `(HEAD oid, index checksum, worktree token)`. The token is the generation of the repo's
/// change evidence, so it moves exactly when the watcher saw the work tree change.
pub fn key(identity: &RepoIdentity, generation: u64) -> Result<InspectorKey, ScmFailure> {
    Ok(InspectorKey { head: head_oid(identity)?, index_checksum: index_checksum(identity)?, worktree_token: generation.to_string() })
}

/// Current id of each ref (`None` = absent). `HEAD`, full ref names and `<rev>^{commit}` all
/// resolve.
pub fn resolve_refs(identity: &RepoIdentity, refs: &[String]) -> Result<Vec<Option<ObjectId>>, ScmFailure> {
    let repo = open(&identity.git_dir)?;
    Ok(refs.iter().map(|name| repo.rev_parse_single(name.as_str()).ok().map(|id| ObjectId(id.to_hex().to_string()))).collect())
}

/// The operation in progress in this work tree, from git's own state markers.
pub fn operation_in_progress(git_dir: &Path) -> Option<RepoOperation> {
    let exists = |name: &str| git_dir.join(name).exists();
    if exists("rebase-merge") || exists("rebase-apply") {
        Some(RepoOperation::Rebase)
    } else if exists("MERGE_HEAD") {
        Some(RepoOperation::Merge)
    } else if exists("CHERRY_PICK_HEAD") {
        Some(RepoOperation::CherryPick)
    } else if exists("REVERT_HEAD") {
        Some(RepoOperation::Revert)
    } else if exists("BISECT_START") {
        Some(RepoOperation::Bisect)
    } else if exists("sequencer") {
        // A multi-commit pick between two commits has no CHERRY_PICK_HEAD; its todo list
        // names the verb.
        let todo = std::fs::read_to_string(git_dir.join("sequencer").join("todo")).unwrap_or_default();
        let first = todo.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#')).unwrap_or("");
        if first.split_whitespace().next() == Some("revert") { Some(RepoOperation::Revert) } else { Some(RepoOperation::CherryPick) }
    } else {
        None
    }
}

/// git's own subcommand name for `operation`, for `continue` / `abort`.
pub fn operation_verb(operation: RepoOperation) -> &'static str {
    match operation {
        RepoOperation::Merge => "merge",
        RepoOperation::Rebase => "rebase",
        RepoOperation::CherryPick => "cherry-pick",
        RepoOperation::Revert => "revert",
        RepoOperation::Bisect => "bisect",
    }
}
