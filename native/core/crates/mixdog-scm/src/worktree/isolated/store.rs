//! Durable on-disk storage for isolated worker records under `<dataDir>/isolated-workers/`.
//! Every blocking file operation runs on the `MaintenanceIo` lane via `on_lane`, never on RT-W
//! threads.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call runs inside an on_lane maintenance job")]

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_rt::MaintenanceIo;
use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

use crate::repo::hex;
use crate::repo::on_lane;
use crate::worktree::names::repo_hash;

use super::IsolatedWorkerRecord;
use super::IsolationError;
use super::IsolationReason;

pub const ISOLATED_STORE_DIR: &str = "isolated-workers";
/// Beside a repository's checkouts: its common dir.
pub(crate) const REPO_MARKER: &str = ".repo-common-dir";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub(crate) struct IsolatedStore {
    root: PathBuf,
    lane: MaintenanceIo,
}

impl IsolatedStore {
    pub(crate) fn new(data_dir: &Path, lane: MaintenanceIo) -> Self {
        Self { root: data_dir.join(ISOLATED_STORE_DIR), lane }
    }

    pub(crate) fn lane(&self) -> MaintenanceIo {
        self.lane
    }

    pub(crate) fn checkouts_base_dir(&self) -> PathBuf {
        self.root.join("checkouts")
    }

    pub(crate) fn checkouts_root(&self, common_dir: &Path) -> PathBuf {
        self.checkouts_base_dir().join(repo_hash(common_dir))
    }

    pub(crate) fn builds_base_dir(&self) -> PathBuf {
        self.root.join("builds")
    }

    pub(crate) fn build_dir(&self, id: &str) -> PathBuf {
        self.builds_base_dir().join(id)
    }

    pub(crate) fn worker_path(&self, id: &str) -> PathBuf {
        self.root.join("workers").join(format!("{id}.json"))
    }

    pub(crate) async fn write_worker(&self, record: &IsolatedWorkerRecord, cancel: &CancellationToken) -> Result<(), IsolationError> {
        let path = self.worker_path(&record.id);
        let bytes = serde_json::to_vec_pretty(record).map_err(|e| IsolationError::new(IsolationReason::Internal, e.to_string()))?;
        run_lane(self.lane, cancel, move || write_atomic(&path, &bytes)).await
    }

    pub(crate) async fn read_worker(&self, id: &str, cancel: &CancellationToken) -> Result<Option<IsolatedWorkerRecord>, IsolationError> {
        let path = self.worker_path(id);
        run_lane(self.lane, cancel, move || read_json_opt::<IsolatedWorkerRecord>(&path)).await
    }

    pub(crate) async fn list_workers(&self, cancel: &CancellationToken) -> Result<Vec<IsolatedWorkerRecord>, IsolationError> {
        self.list_worker_records(false, cancel).await
    }

    /// [`Self::list_workers`] for a caller that sweeps what the list does not name: a record that
    /// cannot be read is an error, never treated as absent.
    pub(crate) async fn list_workers_whole(&self, cancel: &CancellationToken) -> Result<Vec<IsolatedWorkerRecord>, IsolationError> {
        self.list_worker_records(true, cancel).await
    }

    async fn list_worker_records(&self, whole: bool, cancel: &CancellationToken) -> Result<Vec<IsolatedWorkerRecord>, IsolationError> {
        let dir = self.root.join("workers");
        run_lane(self.lane, cancel, move || {
            let mut out = Vec::new();
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
                Err(e) => return Err(IsolationError::new(IsolationReason::Internal, e.to_string())),
            };
            for entry in entries {
                let path = match entry {
                    Ok(entry) => entry.path(),
                    Err(e) if whole => return Err(IsolationError::new(IsolationReason::Internal, e.to_string())),
                    Err(_) => continue,
                };
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                match read_json_opt::<IsolatedWorkerRecord>(&path) {
                    Ok(Some(record)) => out.push(record),
                    Ok(None) => {}
                    Err(err) if whole => return Err(err),
                    Err(_) => {}
                }
            }
            out.sort_by_key(|r| (r.created_at_ms, r.id.clone()));
            Ok(out)
        })
        .await
    }

    pub(crate) async fn delete_worker(&self, id: &str, cancel: &CancellationToken) -> Result<(), IsolationError> {
        let path = self.worker_path(id);
        run_lane(self.lane, cancel, move || match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(IsolationError::new(IsolationReason::Internal, format!("remove {}: {e}", path.display()))),
        })
        .await
    }
}

pub(crate) async fn run_lane<R, F>(lane: MaintenanceIo, cancel: &CancellationToken, job: F) -> Result<R, IsolationError>
where
    R: Send + 'static,
    F: FnOnce() -> Result<R, IsolationError> + Send + 'static,
{
    on_lane(lane, cancel, job).await.map_err(super::map_scm_error)?
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), IsolationError> {
    let parent = path.parent().ok_or_else(|| IsolationError::new(IsolationReason::Internal, "missing parent directory"))?;
    std::fs::create_dir_all(parent).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("mkdir {}: {e}", parent.display())))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".mixdog-tmp-{}-{seq}", std::process::id()));
    {
        let mut file = std::fs::File::create(&tmp).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("create {}: {e}", tmp.display())))?;
        file.write_all(bytes).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("write {}: {e}", tmp.display())))?;
        let _ = file.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(IsolationError::new(IsolationReason::Internal, format!("rename {} -> {}: {err}", tmp.display(), path.display())));
    }
    Ok(())
}

/// The cache folders of a worker's build directory.
pub(crate) fn create_build_dirs(build_dir: &Path) -> Result<(), IsolationError> {
    for sub in ["cargo-target", "go-cache", "pip-cache"] {
        std::fs::create_dir_all(build_dir.join(sub))
            .map_err(|e| IsolationError::new(IsolationReason::Internal, format!("mkdir {}: {e}", build_dir.display())))?;
    }
    Ok(())
}

fn read_json_opt<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, IsolationError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(IsolationError::new(IsolationReason::Internal, format!("read {}: {e}", path.display()))),
    };
    let parsed = serde_json::from_slice(&bytes).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("parse {}: {e}", path.display())))?;
    Ok(Some(parsed))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
