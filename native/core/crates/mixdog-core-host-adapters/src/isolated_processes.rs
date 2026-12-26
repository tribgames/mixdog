//! Decorators for isolated workers:
//! - [`IsolatedProcessManager`]: confines spawned process working directories to the worker's own
//!   isolated checkout (and optional build dir), strips `GIT_*` repo-redirection variables, sets
//!   `GIT_CEILING_DIRECTORIES` and `MIXDOG_ISOLATION_ROOT`, and injects per-worker build output
//!   directories (`CARGO_TARGET_DIR`, `GOCACHE`, `PIP_CACHE_DIR`, `MIXDOG_ISOLATION_BUILD_DIR`).
//! - [`IsolatedFileService`]: confines every mutating file-tool operation (`write`, `write_batch`,
//!   `create_dir`, `rename`, `copy`, `remove`) to the worker's own isolated checkout (and build dir),
//!   refusing any write targeting the shared tree or escaping through `..` / symlinks / junctions.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::fs::DirEntry;
use mixdog_core_api::domain::fs::FileBytes;
use mixdog_core_api::domain::fs::FileService;
use mixdog_core_api::domain::fs::FileStat;
use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::LocatorStat;
use mixdog_core_api::domain::fs::ReadRange;
use mixdog_core_api::domain::fs::SearchMatch;
use mixdog_core_api::domain::fs::SearchRequest;
use mixdog_core_api::domain::fs::WalkRequest;
use mixdog_core_api::domain::fs::WriteRequest;
use mixdog_core_api::domain::process::OutputFilter;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessInfo;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::PtyInput;
use mixdog_core_api::domain::process::PtySize;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_core_api::domain::process::SpawnedProcess;
use mixdog_protocol::ProcessHandle;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use tokio_util::sync::CancellationToken;

const STRIPPED_GIT_ENV: &[&str] = &["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"];

pub struct IsolatedProcessManager {
    inner: Arc<dyn ProcessManager>,
    worktree_root: PathBuf,
    allowed_roots: Vec<PathBuf>,
    build_dir: Option<PathBuf>,
}

impl IsolatedProcessManager {
    pub fn new(inner: Arc<dyn ProcessManager>, worktree_root: PathBuf, build_dir: Option<PathBuf>) -> Self {
        let build_dir = build_dir.filter(|b| !b.as_os_str().is_empty());
        let mut allowed_roots = vec![worktree_root.clone()];
        if let Some(b) = &build_dir {
            allowed_roots.push(b.clone());
        }
        Self { inner, worktree_root, allowed_roots, build_dir }
    }

    fn prepare_request(&self, mut request: SpawnRequest) -> Result<SpawnRequest, ProcessError> {
        if !path_is_confined(&self.allowed_roots, request.cwd.as_path(), true) {
            return Err(ProcessError::PermissionDenied {
                program: format!("cwd \"{}\" outside isolated checkout \"{}\"", request.cwd.as_path().display(), self.worktree_root.display()),
                os_code: None,
            });
        }
        for key in STRIPPED_GIT_ENV {
            request.env.set.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
            if !request.env.remove.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                request.env.remove.push((*key).to_owned());
            }
        }
        let mut forced: Vec<(&str, String)> = vec![("MIXDOG_ISOLATION_ROOT", self.worktree_root.to_string_lossy().into_owned())];
        if let Some(parent) = self.worktree_root.parent()
            && !parent.as_os_str().is_empty()
        {
            forced.push(("GIT_CEILING_DIRECTORIES", parent.to_string_lossy().into_owned()));
        }
        for (key, value) in forced {
            request.env.remove.retain(|k| !k.eq_ignore_ascii_case(key));
            request.env.set.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
            request.env.set.push((key.to_owned(), value));
        }
        if let Some(build_dir) = &self.build_dir {
            let vars = [
                ("CARGO_TARGET_DIR", build_dir.join("cargo-target").to_string_lossy().into_owned()),
                ("GOCACHE", build_dir.join("go-cache").to_string_lossy().into_owned()),
                ("PIP_CACHE_DIR", build_dir.join("pip-cache").to_string_lossy().into_owned()),
                ("MIXDOG_ISOLATION_BUILD_DIR", build_dir.to_string_lossy().into_owned()),
            ];
            for (key, value) in vars {
                request.env.remove.retain(|k| !k.eq_ignore_ascii_case(key));
                if !request.env.set.iter().any(|(k, _)| k.eq_ignore_ascii_case(key)) {
                    request.env.set.push((key.to_owned(), value));
                }
            }
        }
        Ok(request)
    }
}

#[async_trait]
impl ProcessManager for IsolatedProcessManager {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let request = self.prepare_request(request)?;
        self.inner.spawn(request).await
    }

    async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let request = self.prepare_request(request)?;
        self.inner.spawn_subscribed(request).await
    }

    async fn spawn_subscribed_filtered(
        &self,
        request: SpawnRequest,
        filter: Box<dyn OutputFilter>,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let request = self.prepare_request(request)?;
        self.inner.spawn_subscribed_filtered(request, filter).await
    }

    async fn spawn_subscribed_cancellable(
        &self,
        request: SpawnRequest,
        cancel: CancellationToken,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let request = self.prepare_request(request)?;
        self.inner.spawn_subscribed_cancellable(request, cancel).await
    }

    fn subscribe(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe(handle, from_seq)
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe_holding(handle, from_seq)
    }

    async fn write_stdin(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }

    async fn write_stdin_whole(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin_whole(handle, bytes).await
    }

    fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.close_stdin(handle)
    }

    fn resize_pty(&self, handle: &ProcessHandle, size: PtySize) -> Result<(), ProcessError> {
        self.inner.resize_pty(handle, size)
    }

    fn pty_input(&self, handle: &ProcessHandle) -> Option<PtyInput> {
        self.inner.pty_input(handle)
    }

    fn pty_is_read(&self, handle: &ProcessHandle) -> bool {
        self.inner.pty_is_read(handle)
    }

    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.kill(handle)
    }

    fn tree_alive(&self, handle: &ProcessHandle) -> bool {
        self.inner.tree_alive(handle)
    }

    async fn wait_tree_gone(&self, handle: &ProcessHandle, abort: &CancellationToken) -> bool {
        self.inner.wait_tree_gone(handle, abort).await
    }

    async fn kill_tree(&self, handle: &ProcessHandle) -> bool {
        self.inner.kill_tree(handle).await
    }

    fn terminate(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.terminate(handle)
    }

    fn list(&self) -> Vec<ProcessInfo> {
        self.inner.list()
    }

    fn claim(&self, handle: &ProcessHandle, owner: ProcessOwner, time_limit: Option<Duration>) -> Result<(), ProcessError> {
        self.inner.claim(handle, owner, time_limit)
    }

    fn arm_time_limit(&self, handle: &ProcessHandle, limit: Duration) -> Result<(), ProcessError> {
        self.inner.arm_time_limit(handle, limit)
    }

    fn lower_priority(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.lower_priority(handle)
    }
}

/// FileService decorator that confines all mutating file operations of an isolated worker to its
/// own detached worktree copy (and optional build directory), refusing any write targeting the
/// shared Lead checkout or escaping via `..`, symlinks, or junctions.
pub struct IsolatedFileService {
    inner: Arc<dyn FileService>,
    allowed_roots: Vec<PathBuf>,
}

impl IsolatedFileService {
    pub fn new(inner: Arc<dyn FileService>, worktree_root: PathBuf, build_dir: Option<PathBuf>) -> Self {
        let mut allowed_roots = vec![worktree_root];
        if let Some(build_dir) = build_dir
            && !build_dir.as_os_str().is_empty()
        {
            allowed_roots.push(build_dir);
        }
        Self { inner, allowed_roots }
    }

    async fn check_write_paths(&self, lane: DurabilityIo, checks: Vec<(AbsPath, bool)>, cancel: &CancellationToken) -> Result<(), FsError> {
        if cancel.is_cancelled() {
            return Err(FsError::new(FsErrorKind::Cancelled { left: Vec::new() }, None));
        }
        let roots = self.allowed_roots.clone();
        let fallback_path = checks.first().map(|(p, _)| p.clone());
        let handle = lane
            .submit(cancel, move |_in_lane: &mixdog_rt::InLane<DurabilityIo>| {
                for (path, follow_leaf) in checks {
                    if !path_is_confined(&roots, path.as_path(), follow_leaf) {
                        return Err(FsError::new(FsErrorKind::PermissionDenied, Some(path)));
                    }
                }
                Ok(())
            })
            .map_err(|_| FsError::new(FsErrorKind::PermissionDenied, fallback_path.clone()))?;
        match handle.await {
            Ok(result) => result,
            Err(_) if cancel.is_cancelled() => Err(FsError::new(FsErrorKind::Cancelled { left: Vec::new() }, None)),
            Err(_) => Err(FsError::new(FsErrorKind::PermissionDenied, fallback_path)),
        }
    }
}

fn strip_verbatim_lexical(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    };
    mixdog_workspace::pathguard::lexical(&stripped)
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs inside a DurabilityIo lane job")]
fn path_is_confined(allowed_roots: &[PathBuf], target: &Path, follow_leaf: bool) -> bool {
    let lex_target = strip_verbatim_lexical(target);
    let real_target = if follow_leaf {
        mixdog_workspace::pathguard::canonical_through_existing(&lex_target).unwrap_or_else(|_| lex_target.clone())
    } else if let (Some(parent), Some(name)) = (lex_target.parent(), lex_target.file_name()) {
        mixdog_workspace::pathguard::canonical_through_existing(parent).map(|p| p.join(name)).unwrap_or_else(|_| lex_target.clone())
    } else {
        lex_target.clone()
    };
    allowed_roots.iter().any(|root| {
        let lex_root = strip_verbatim_lexical(root);
        let real_root = mixdog_workspace::pathguard::canonical_through_existing(&lex_root).unwrap_or_else(|_| lex_root.clone());
        let lex_ok = mixdog_workspace::pathguard::is_within(&lex_root, &lex_target) || mixdog_workspace::pathguard::is_within(&real_root, &lex_target);
        let real_ok = mixdog_workspace::pathguard::is_within(&real_root, &real_target);
        lex_ok && real_ok
    })
}

#[async_trait]
impl FileService for IsolatedFileService {
    async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
        self.inner.stat(lane, path).await
    }

    async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        self.inner.stat_for_locator(lane, path).await
    }

    async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        self.inner.lstat_for_locator(lane, path).await
    }

    async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
        self.inner.read(lane, path, range).await
    }

    async fn read_versioned(&self, lane: InteractiveIo, path: AbsPath, offset: u64, max_len: u64) -> Result<(FileStat, FileBytes), FsError> {
        self.inner.read_versioned(lane, path, offset, max_len).await
    }

    async fn open_read_versioned(
        &self,
        lane: InteractiveIo,
        path: AbsPath,
        allow_symlink: bool,
    ) -> Result<Option<Box<dyn mixdog_core_api::domain::fs::VersionedReader>>, FsError> {
        self.inner.open_read_versioned(lane, path, allow_symlink).await
    }

    async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
        self.inner.list_dir(lane, path).await
    }

    async fn list_dir_for_ranking(&self, lane: InteractiveIo, path: AbsPath, cap: usize) -> Result<(Vec<DirEntry>, bool), FsError> {
        self.inner.list_dir_for_ranking(lane, path, cap).await
    }

    async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
        self.check_write_paths(lane, vec![(request.path.clone(), true)], &CancellationToken::new()).await?;
        self.inner.write(lane, request).await
    }

    async fn write_cancellable(&self, lane: DurabilityIo, request: WriteRequest, cancel: CancellationToken) -> Result<FileStat, FsError> {
        self.check_write_paths(lane, vec![(request.path.clone(), true)], &cancel).await?;
        self.inner.write_cancellable(lane, request, cancel).await
    }

    async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
        let checks = requests.iter().map(|r| (r.path.clone(), true)).collect();
        self.check_write_paths(lane, checks, &CancellationToken::new()).await?;
        self.inner.write_batch(lane, requests).await
    }

    async fn write_batch_cancellable(&self, lane: DurabilityIo, requests: Vec<WriteRequest>, cancel: CancellationToken) -> Result<Vec<FileStat>, FsError> {
        let checks = requests.iter().map(|r| (r.path.clone(), true)).collect();
        self.check_write_paths(lane, checks, &cancel).await?;
        self.inner.write_batch_cancellable(lane, requests, cancel).await
    }

    async fn write_with_mode(&self, lane: DurabilityIo, request: WriteRequest, mode: Option<u32>) -> Result<FileStat, FsError> {
        self.check_write_paths(lane, vec![(request.path.clone(), true)], &CancellationToken::new()).await?;
        self.inner.write_with_mode(lane, request, mode).await
    }

    async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        self.check_write_paths(lane, vec![(path.clone(), true)], &CancellationToken::new()).await?;
        self.inner.create_dir(lane, path, recursive).await
    }

    async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        self.check_write_paths(lane, vec![(from.clone(), false), (to.clone(), true)], &CancellationToken::new()).await?;
        self.inner.rename(lane, from, to, overwrite).await
    }

    async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        self.check_write_paths(lane, vec![(to.clone(), true)], &CancellationToken::new()).await?;
        self.inner.copy(lane, from, to, overwrite).await
    }

    async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        self.check_write_paths(lane, vec![(path.clone(), false)], &CancellationToken::new()).await?;
        self.inner.remove(lane, path, recursive).await
    }

    async fn remove_empty_dir(&self, lane: DurabilityIo, path: AbsPath) -> Result<(), FsError> {
        self.check_write_paths(lane, vec![(path.clone(), false)], &CancellationToken::new()).await?;
        self.inner.remove_empty_dir(lane, path).await
    }

    fn walk(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
        self.inner.walk(lane, request)
    }

    fn walk_stamped(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<mixdog_core_api::domain::fs::WalkEntry, FsError>>> {
        self.inner.walk_stamped(lane, request)
    }

    fn search_text(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        self.inner.search_text(lane, request)
    }

    fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        self.inner.search_summary(lane, request)
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::fs::WritePrecondition;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::domain::process::CommandSpec;
    use mixdog_core_api::domain::process::EnvSpec;
    use mixdog_core_api::domain::process::OutputMode;

    use super::*;

    #[test]
    fn injects_worker_build_dirs_without_clobbering_explicit_overrides() {
        let base = std::env::temp_dir();
        let wt = base.join("worktree");
        let build = base.join("iso-build");
        let mgr = IsolatedProcessManager::new(Arc::new(MockProcessManager::default()), wt.clone(), Some(build));
        let req = SpawnRequest {
            handle: ProcessHandle("p1".into()),
            command: CommandSpec::Shell { script: "echo hi".into(), shell: None },
            cwd: AbsPath::new(wt).unwrap(),
            env: EnvSpec {
                inherit: true,
                set: vec![("GOCACHE".into(), "/custom/go".into()), ("GIT_DIR".into(), "/lead/.git".into())],
                remove: vec!["CARGO_TARGET_DIR".into()],
            },
            pty: None,
            stdin_piped: false,
            output: OutputMode::Merged,
            owner: ProcessOwner::Internal,
            time_limit: None,
            no_child_processes: false,
        };
        let patched = mgr.prepare_request(req).expect("cwd inside worktree must be allowed");
        assert!(!patched.env.remove.iter().any(|k| k == "CARGO_TARGET_DIR"));
        assert!(patched.env.set.iter().any(|(k, v)| k == "CARGO_TARGET_DIR" && v.ends_with("cargo-target")));
        assert!(patched.env.set.iter().any(|(k, v)| k == "PIP_CACHE_DIR" && v.ends_with("pip-cache")));
        assert!(patched.env.set.iter().any(|(k, v)| k == "MIXDOG_ISOLATION_BUILD_DIR" && v.contains("iso-build")));
        assert!(patched.env.set.iter().any(|(k, v)| k == "GOCACHE" && v == "/custom/go"));
        assert!(!patched.env.set.iter().any(|(k, _)| k.eq_ignore_ascii_case("GIT_DIR")));
        assert!(patched.env.remove.iter().any(|k| k == "GIT_DIR"));
        assert!(patched.env.set.iter().any(|(k, _)| k == "GIT_CEILING_DIRECTORIES"));
        assert!(patched.env.set.iter().any(|(k, _)| k == "MIXDOG_ISOLATION_ROOT"));
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "temp dir test fixture with real process boundary")]
    async fn isolated_process_manager_enforces_real_process_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let lead = tmp.path().join("lead-checkout");
        let worktree = tmp.path().join("isolated-copy");
        let build = tmp.path().join("isolated-build");
        std::fs::create_dir_all(&lead).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&build).unwrap();

        let real_pm: Arc<dyn ProcessManager> =
            Arc::new(mixdog_spawn::LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, mixdog_spawn::ProcessConfig::default()));
        let isolated_pm = IsolatedProcessManager::new(real_pm, worktree.clone(), Some(build.clone()));

        // (a) Spawning a process with cwd in Lead's checkout (or via `..` traversal) is refused
        // BEFORE any OS process runs.
        let escape_marker = lead.join("escaped.txt");
        let marker_js = escape_marker.to_string_lossy().replace('\\', "/");
        for bad_cwd in [lead.clone(), worktree.join("..").join("lead-checkout")] {
            let req = SpawnRequest {
                handle: ProcessHandle(format!("iso-bad-{}", std::process::id())),
                command: CommandSpec::Shell { script: format!("node -e \"require('fs').writeFileSync('{marker_js}','oops')\""), shell: None },
                cwd: AbsPath::new(bad_cwd).unwrap(),
                env: EnvSpec::default(),
                pty: None,
                stdin_piped: false,
                output: OutputMode::Merged,
                owner: ProcessOwner::Internal,
                time_limit: None,
                no_child_processes: false,
            };
            let err = isolated_pm.spawn_subscribed(req).await.err().expect("cwd outside copy must be refused");
            assert!(matches!(err, ProcessError::PermissionDenied { .. }), "expected PermissionDenied, got {err:?}");
        }
        assert!(!escape_marker.exists(), "refused spawn must never launch a child process");

        // (b) Spawning a REAL child process inside the copy strips hostile `GIT_*` overrides and
        // injects `MIXDOG_ISOLATION_ROOT`, `GIT_CEILING_DIRECTORIES`, and per-worker build dirs.
        let req_ok = SpawnRequest {
            handle: ProcessHandle(format!("iso-ok-{}", std::process::id())),
            command: CommandSpec::Shell {
                script: "node -e \"console.log(JSON.stringify({gitDir:process.env.GIT_DIR||null,gitWt:process.env.GIT_WORK_TREE||null,root:process.env.MIXDOG_ISOLATION_ROOT||null,ceiling:process.env.GIT_CEILING_DIRECTORIES||null,cargo:process.env.CARGO_TARGET_DIR||null}))\"".into(),
                shell: None,
            },
            cwd: AbsPath::new(worktree.clone()).unwrap(),
            env: EnvSpec {
                inherit: true,
                set: vec![
                    ("GIT_DIR".into(), lead.join(".git").to_string_lossy().into_owned()),
                    ("GIT_WORK_TREE".into(), lead.to_string_lossy().into_owned()),
                ],
                remove: Vec::new(),
            },
            pty: None,
            stdin_piped: false,
            output: OutputMode::Merged,
            owner: ProcessOwner::Internal,
            time_limit: None,
            no_child_processes: false,
        };
        let (_spawned, mut events) = isolated_pm.spawn_subscribed(req_ok).await.expect("confined cwd must spawn");
        let mut out = Vec::new();
        while let Some(ev) = events.next().await {
            match ev {
                ProcessEvent::Output { bytes, .. } => out.extend_from_slice(&bytes),
                ProcessEvent::Exited { .. } => break,
            }
        }
        let parsed: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&out).trim())
            .unwrap_or_else(|e| panic!("invalid json from child process: {e}; raw={}", String::from_utf8_lossy(&out)));
        assert!(parsed["gitDir"].is_null(), "GIT_DIR must be stripped from child env: {parsed}");
        assert!(parsed["gitWt"].is_null(), "GIT_WORK_TREE must be stripped from child env: {parsed}");
        assert_eq!(parsed["root"].as_str(), Some(worktree.to_string_lossy().as_ref()));
        assert_eq!(parsed["ceiling"].as_str(), Some(tmp.path().to_string_lossy().as_ref()));
        assert!(parsed["cargo"].as_str().is_some_and(|v| v.contains("isolated-build")), "CARGO_TARGET_DIR must point to build dir: {parsed}");
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "temp dir test fixture")]
    async fn isolated_file_service_confines_writes_to_worker_copy() {
        let tokens = mixdog_rt::testing::tokens();
        let tmp = tempfile::tempdir().unwrap();
        let shared = tmp.path().join("shared-repo");
        let worktree = tmp.path().join("isolated-copy");
        let sibling = tmp.path().join("isolated-copy-other");
        let build = tmp.path().join("isolated-build");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::create_dir_all(&build).unwrap();

        let mock = Arc::new(MockFileService::default());
        let shared_file = AbsPath::new(shared.join("secret.txt")).unwrap();
        let copy_file = AbsPath::new(worktree.join("src").join("lib.rs")).unwrap();
        let sibling_file = AbsPath::new(sibling.join("escape.txt")).unwrap();
        let traversal_file = AbsPath::new(worktree.join("..").join("shared-repo").join("secret.txt")).unwrap();
        let build_file = AbsPath::new(build.join("out.bin")).unwrap();

        // Seed shared file in mock so we can verify reads still work while writes/deletes/renames are refused.
        mock.write(
            tokens.durability_io,
            WriteRequest { path: shared_file.clone(), content: b"shared-original".to_vec(), precondition: WritePrecondition::Unconditional },
        )
        .await
        .unwrap();

        let confined = IsolatedFileService::new(mock.clone(), worktree.clone(), Some(build.clone()));

        // Reads of shared tree still work.
        let read = confined.read(tokens.interactive_io, shared_file.clone(), ReadRange::default()).await.unwrap();
        assert_eq!(read.bytes, b"shared-original");

        // Writes inside the worker copy and build dir succeed.
        confined.create_dir(tokens.durability_io, AbsPath::new(worktree.join("src")).unwrap(), true).await.unwrap();
        confined
            .write_cancellable(
                tokens.durability_io,
                WriteRequest { path: copy_file.clone(), content: b"worker-edit".to_vec(), precondition: WritePrecondition::Unconditional },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        confined
            .write(tokens.durability_io, WriteRequest { path: build_file.clone(), content: b"ok".to_vec(), precondition: WritePrecondition::Unconditional })
            .await
            .unwrap();

        // Direct absolute write to the shared tree is refused and leaves shared file untouched.
        let err = confined
            .write_cancellable(
                tokens.durability_io,
                WriteRequest { path: shared_file.clone(), content: b"clobbered".to_vec(), precondition: WritePrecondition::Unconditional },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, FsErrorKind::PermissionDenied);

        // `..` traversal and shared-prefix sibling directory are refused.
        let err = confined
            .write(tokens.durability_io, WriteRequest { path: traversal_file, content: b"escape".to_vec(), precondition: WritePrecondition::Unconditional })
            .await
            .unwrap_err();
        assert_eq!(err.kind, FsErrorKind::PermissionDenied);
        let err = confined
            .write(tokens.durability_io, WriteRequest { path: sibling_file, content: b"escape".to_vec(), precondition: WritePrecondition::Unconditional })
            .await
            .unwrap_err();
        assert_eq!(err.kind, FsErrorKind::PermissionDenied);

        // A batch containing one valid copy write and one shared-tree write refuses atomically (neither lands).
        let batch_copy = AbsPath::new(worktree.join("src").join("batch.rs")).unwrap();
        let err = confined
            .write_batch_cancellable(
                tokens.durability_io,
                vec![
                    WriteRequest { path: batch_copy.clone(), content: b"partial".to_vec(), precondition: WritePrecondition::Unconditional },
                    WriteRequest { path: shared_file.clone(), content: b"clobbered".to_vec(), precondition: WritePrecondition::Unconditional },
                ],
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, FsErrorKind::PermissionDenied);
        assert!(mock.read(tokens.interactive_io, batch_copy, ReadRange::default()).await.is_err());

        // create_dir, rename (either end), copy (dest), and remove targeting shared tree are all refused.
        assert_eq!(
            confined.create_dir(tokens.durability_io, AbsPath::new(shared.join("sub")).unwrap(), true).await.unwrap_err().kind,
            FsErrorKind::PermissionDenied
        );
        assert_eq!(confined.rename(tokens.durability_io, copy_file.clone(), shared_file.clone(), true).await.unwrap_err().kind, FsErrorKind::PermissionDenied);
        assert_eq!(
            confined.rename(tokens.durability_io, shared_file.clone(), AbsPath::new(worktree.join("stolen.txt")).unwrap(), true).await.unwrap_err().kind,
            FsErrorKind::PermissionDenied
        );
        assert_eq!(confined.copy(tokens.durability_io, copy_file.clone(), shared_file.clone(), true).await.unwrap_err().kind, FsErrorKind::PermissionDenied);
        assert_eq!(confined.remove(tokens.durability_io, shared_file.clone(), false).await.unwrap_err().kind, FsErrorKind::PermissionDenied);

        // Shared file content is completely unchanged.
        let after = mock.read(tokens.interactive_io, shared_file, ReadRange::default()).await.unwrap();
        assert_eq!(after.bytes, b"shared-original");
    }
}
