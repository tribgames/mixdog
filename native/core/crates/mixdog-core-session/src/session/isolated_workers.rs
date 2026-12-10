//! Adapter bridging `mixdog-agent`'s [`IsolationPort`] to `mixdog-scm`'s [`IsolatedWorkers`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::host::Sessions;
use mixdog_agent::agent_tool::isolation::IsolatedWorkerInfo;
use mixdog_agent::agent_tool::isolation::IsolationFailure;
use mixdog_agent::agent_tool::isolation::IsolationPort;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::CallChangeModes;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_scm::worktree::isolated::CreateWorkerRequest;
use mixdog_scm::worktree::isolated::IntegrateWorkerRequest;
use mixdog_scm::worktree::isolated::IntegratedContent;
use mixdog_scm::worktree::isolated::IntegratedFileChange;
use mixdog_scm::worktree::isolated::IsolatedWorkers;
use mixdog_scm::worktree::isolated::IsolationError;
use mixdog_scm::worktree::isolated::IsolationLimits;
use mixdog_tools::orch::agent::IntegrateView;
use tokio_util::sync::CancellationToken;

pub struct ScmIsolationPort {
    workers: Arc<IsolatedWorkers>,
    review: Option<Arc<dyn TurnReviewApi>>,
}

impl ScmIsolationPort {
    pub fn new(workers: Arc<IsolatedWorkers>) -> Self {
        Self { workers, review: None }
    }

    pub fn with_turn_review(mut self, review: Arc<dyn TurnReviewApi>) -> Self {
        self.review = Some(review);
        self
    }
}

fn into_review_content(content: IntegratedContent) -> ReviewContent {
    match content {
        IntegratedContent::Absent => ReviewContent::Absent,
        IntegratedContent::Bytes(bytes) => ReviewContent::bytes(bytes),
        IntegratedContent::Symlink(target) => ReviewContent::symlink(target),
        IntegratedContent::Omitted { size, reason } => ReviewContent::Omitted { size, reason: Some(reason) },
    }
}

fn into_review_change(change: IntegratedFileChange) -> (CallChange, CallChangeModes) {
    (
        CallChange {
            path: change.path.to_string_lossy().into_owned(),
            new_path: change.new_path.map(|p| p.to_string_lossy().into_owned()),
            before: into_review_content(change.before),
            after: into_review_content(change.after),
        },
        CallChangeModes {
            before_mode: change.before_mode,
            after_mode: change.after_mode,
            created_dirs: change.created_dirs.into_iter().map(|d| d.to_string_lossy().into_owned()).collect(),
        },
    )
}

/// Daemon startup housekeeping: reads every persisted isolated worker record (failing without
/// sweeping if any record cannot be read), keeps copies whose bound worker session still exists
/// or that hold unmerged edits, and sweeps only unchanged copies of gone sessions, orphan build
/// dirs, pruned worktree admins, and unreferenced refs. Never writes Lead's destination tree.
pub async fn recover_isolated_workers_on_startup(
    workers: &IsolatedWorkers,
    sessions: &dyn Sessions,
    cancel: &CancellationToken,
) -> Result<usize, IsolationError> {
    let records = workers.list_workers_whole(cancel).await?;
    let mut live = HashSet::new();
    for worker in records {
        if let Some(session) = worker.worker_session_id.as_deref()
            && !sessions.session_gone(session).await
        {
            live.insert(worker.id);
        }
    }
    workers.recover_on_startup(&live, cancel).await
}

fn map_error(err: IsolationError) -> IsolationFailure {
    IsolationFailure { code: err.reason.code().to_owned(), message: err.message, paths: err.paths }
}

#[async_trait]
impl IsolationPort for ScmIsolationPort {
    async fn create_worker(
        &self,
        lead_cwd: &str,
        owner_session_id: &str,
        worker_tag_hint: &str,
        cancel: &CancellationToken,
    ) -> Result<IsolatedWorkerInfo, IsolationFailure> {
        let record = self
            .workers
            .create_worker(
                CreateWorkerRequest {
                    lead_cwd: PathBuf::from(lead_cwd),
                    owner_session_id: owner_session_id.to_owned(),
                    worker_tag: worker_tag_hint.to_owned(),
                    limits: IsolationLimits::default(),
                },
                cancel,
            )
            .await
            .map_err(map_error)?;
        Ok(IsolatedWorkerInfo {
            worker_id: record.id,
            worktree_root: record.worktree_root,
            effective_cwd: record.effective_cwd,
            source_cwd: record.lead_cwd,
            build_dir: record.build_dir,
            worker_session_id: record.worker_session_id,
            cleanup_on_failure: true,
        })
    }

    async fn integrate(
        &self,
        worker_id: &str,
        lead_cwd: &str,
        owner_session_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<IntegrateView, IsolationFailure> {
        let owner = owner_session_id.map(str::trim).filter(|s| !s.is_empty());
        let capture_budget = match (&self.review, owner) {
            (Some(review), Some(owner)) => review.tracked_content_budget(owner),
            _ => 0,
        };
        let res = match self
            .workers
            .integrate_worker_with_capture_budget(
                IntegrateWorkerRequest {
                    worker_id: worker_id.to_owned(),
                    lead_cwd: PathBuf::from(lead_cwd),
                    owner_session_id: owner_session_id.map(str::to_owned),
                },
                capture_budget,
                cancel,
            )
            .await
        {
            Ok(res) => res,
            Err(err) => {
                if let Some(review) = &self.review {
                    if let Some(owner) = owner
                        && !err.partial_changes.is_empty()
                    {
                        let changes = err.partial_changes.iter().cloned().map(into_review_change).collect();
                        review.record_tool_changes_within_budget(owner, lead_cwd, changes).await;
                    }
                    if !err.partial_abs_paths.is_empty() {
                        let abs: Vec<String> = err.partial_abs_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                        review.note_change(Some(&abs));
                    }
                }
                return Err(map_error(err));
            }
        };
        if let Some(review) = &self.review {
            if let Some(owner) = owner
                && !res.applied_changes.is_empty()
            {
                let changes = res.applied_changes.into_iter().map(into_review_change).collect();
                review.record_tool_changes_within_budget(owner, lead_cwd, changes).await;
            }
            if !res.applied_abs_paths.is_empty() {
                let abs: Vec<String> = res.applied_abs_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                review.note_change(Some(&abs));
            }
        }
        Ok(IntegrateView {
            worker_id: res.worker_id,
            tag: (!res.worker_tag.is_empty()).then_some(res.worker_tag),
            session_id: res.worker_session_id,
            copy_removed: res.copy_removed,
            touched_paths: res.touched_paths,
            note: res.note,
        })
    }

    async fn worker_for_cwd(&self, cwd: &str, asking: &str, cancel: &CancellationToken) -> Option<IsolatedWorkerInfo> {
        if cwd.trim().is_empty() {
            return None;
        }
        let record = self.workers.find_worker_by_cwd(std::path::Path::new(cwd), cancel).await.ok()??;
        if !asking.is_empty() && record.worker_session_id.as_deref() == Some(asking) {
            return None;
        }
        Some(IsolatedWorkerInfo {
            worker_id: record.id,
            worktree_root: record.worktree_root,
            effective_cwd: record.effective_cwd,
            source_cwd: record.lead_cwd,
            build_dir: record.build_dir,
            worker_session_id: record.worker_session_id,
            cleanup_on_failure: false,
        })
    }

    async fn worker_for_session(&self, session_id: &str, cancel: &CancellationToken) -> Option<IsolatedWorkerInfo> {
        if session_id.trim().is_empty() {
            return None;
        }
        let record = self.workers.find_worker_by_session(session_id, cancel).await.ok()??;
        Some(IsolatedWorkerInfo {
            worker_id: record.id,
            worktree_root: record.worktree_root,
            effective_cwd: record.effective_cwd,
            source_cwd: record.lead_cwd,
            build_dir: record.build_dir,
            worker_session_id: record.worker_session_id,
            cleanup_on_failure: false,
        })
    }

    async fn worker_for_tag(&self, owner_session_id: &str, tag: &str, lead_cwd: &str, cancel: &CancellationToken) -> Option<IsolatedWorkerInfo> {
        if tag.trim().is_empty() {
            return None;
        }
        let cwd = (!lead_cwd.trim().is_empty()).then(|| std::path::Path::new(lead_cwd));
        let record = self.workers.find_worker_by_tag(owner_session_id, tag, cwd, cancel).await.ok()??;
        Some(IsolatedWorkerInfo {
            worker_id: record.id,
            worktree_root: record.worktree_root,
            effective_cwd: record.effective_cwd,
            source_cwd: record.lead_cwd,
            build_dir: record.build_dir,
            worker_session_id: record.worker_session_id,
            cleanup_on_failure: false,
        })
    }

    async fn bind_worker_session(&self, worker_id: &str, session_id: &str, cancel: &CancellationToken) -> Result<(), IsolationFailure> {
        self.workers.bind_worker_session(worker_id, session_id, cancel).await.map_err(map_error)
    }

    async fn remove_worker(&self, worker_id: &str, cancel: &CancellationToken) -> Result<(), IsolationFailure> {
        self.workers.remove_worker(worker_id, cancel).await.map_err(map_error)
    }

    async fn remove_build_for_session(&self, session_id: &str, cancel: &CancellationToken) -> Result<(), IsolationFailure> {
        self.workers.remove_build_for_session(session_id, cancel).await.map_err(map_error)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;

    use async_trait::async_trait;
    use mixdog_agent::agent_tool::host::ReleaseDone;
    use mixdog_agent::agent_tool::host::ReleaseReceipt;
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_scm::engine::Scm;
    use mixdog_scm::worktree::isolated::CreateWorkerRequest;
    use mixdog_scm::worktree::isolated::ISOLATED_STORE_DIR;
    use mixdog_scm::worktree::isolated::IsolatedWorkers;
    use mixdog_scm::worktree::isolated::IsolationLimits;
    use mixdog_scm::worktree::manager::Worktrees;
    use mixdog_spawn::LocalProcessManager;
    use mixdog_spawn::ProcessConfig;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::recover_isolated_workers_on_startup;
    use crate::session::SessionDirectory;
    use crate::session::agent_registry::AgentRegistry;
    use crate::session::agent_registry::Bound;
    use crate::session::agent_registry::ReapWindow;
    use crate::session::agent_registry::Row;
    use crate::session::agent_registry::WorkerStore;
    use crate::session::agent_registry::sessions::AgentSessions;
    use crate::session::agent_registry::sessions::AgentStatusline;
    use crate::session::shell_jobs::OwnedShells;
    use crate::session::thread_state::SessionThreads;

    struct Hour;
    impl ReapWindow for Hour {
        fn terminal_reap_ms(&self, _: &str) -> f64 {
            3_600_000.0
        }
    }

    struct NoopStatusline;
    impl AgentStatusline for NoopStatusline {
        fn clear(&self, _: &str) {}
    }

    struct NoopShells;
    impl OwnedShells for NoopShells {
        fn cancel_owned(&self, _: &ThreadId) {}
    }

    struct FixedClock;
    impl crate::session::Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }

    struct EmptyWorkerStore;
    #[async_trait]
    impl WorkerStore for EmptyWorkerStore {
        async fn worker_maps(&self) -> Result<Vec<(String, Row)>, String> {
            Ok(Vec::new())
        }
        async fn agent_sessions(&self) -> Result<Vec<Row>, String> {
            Ok(Vec::new())
        }
        async fn header(&self, _: &str) -> Result<Option<Row>, String> {
            Ok(None)
        }
        async fn is_directory(&self, path: &str) -> bool {
            Path::new(path).is_dir()
        }
        fn write(&self, _: &str, _: Option<Row>) {}
        fn keep(&self, _: &str, _: Option<Row>) {}
        fn kept(&self, _: &str) -> bool {
            false
        }
        fn bound(&self, _: &str) -> Option<Bound> {
            None
        }
        fn release(&self, _: &ReleaseReceipt, _: bool) -> ReleaseDone {
            unreachable!()
        }
    }

    #[allow(clippy::disallowed_methods, reason = "git test fixture setup")]
    fn git(cwd: &Path, args: &[&str]) {
        let out = mixdog_scm::git_launch::std_command()
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "Mixdog Test")
            .env("GIT_AUTHOR_EMAIL", "test@mixdog.local")
            .env("GIT_COMMITTER_NAME", "Mixdog Test")
            .env("GIT_COMMITTER_EMAIL", "test@mixdog.local")
            .args(args)
            .output()
            .expect("git spawn");
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[allow(clippy::disallowed_methods, reason = "git test fixture setup")]
    fn init_repo(dir: &Path) {
        crate::session::worktree::worktree_tests::copy_empty_repo(dir);
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").expect("set HEAD");
        let mut cfg = std::fs::OpenOptions::new().append(true).open(dir.join(".git/config")).expect("open .git/config");
        std::io::Write::write_all(&mut cfg, b"\n[user]\n\tname = Mixdog Test\n\temail = test@mixdog.local\n[core]\n\tautocrlf = false\n")
            .expect("write .git/config");
    }

    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    fn make_workers(data_dir: &Path) -> Arc<IsolatedWorkers> {
        let tokens = mixdog_rt::testing::tokens();
        let processes: Arc<dyn ProcessManager> = Arc::new(LocalProcessManager::new(tokens.spawn_io, ProcessConfig::default()));
        let scm = Scm::new(processes.clone(), tokens.maintenance_io, data_dir.to_path_buf());
        let worktrees = Arc::new(Worktrees::new(scm, data_dir.to_path_buf()));
        Arc::new(IsolatedWorkers::new(worktrees, processes))
    }

    /// Exercises `recover_isolated_workers_on_startup` backed by a real `SessionDirectory` and
    /// `AgentSessions` across a simulated restart: live and dirty copies survive, while unchanged
    /// copies of gone sessions and orphan build directories are swept.
    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn startup_recovery_preserves_live_and_dirty_copies_and_sweeps_unchanged_gone_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let data = tmp.path().join("data");
        init_repo(&repo);
        std::fs::write(repo.join("app.txt"), "base\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);

        // Before restart: create a persisted agent session for worker A; worker B binds a session id
        // that does not exist in storage (e.g. deleted).
        let rig = crate::session::testing::Rig::new();
        let dir_before = Arc::new(SessionDirectory::new(rig.deps()));
        let header = json!({
            "agent": "worker",
            "owner": "agent",
            "provider": "anthropic",
            "model": "sonnet-4",
            "cwd": repo.to_string_lossy(),
        })
        .as_object()
        .unwrap()
        .clone();
        let kept_session_id = dir_before.create_agent_session(header, json!({})).await.unwrap().as_str().to_owned();
        let gone_session_id = "sess-deleted-before-restart".to_owned();

        let workers_before = make_workers(&data);
        let cancel = CancellationToken::new();
        let w_kept = workers_before
            .create_worker(
                CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "kept".into(), limits: IsolationLimits::default() },
                &cancel,
            )
            .await
            .unwrap();
        workers_before.bind_worker_session(&w_kept.id, &kept_session_id, &cancel).await.unwrap();
        std::fs::write(PathBuf::from(&w_kept.effective_cwd).join("app.txt"), "unproposed-edit\n").unwrap();

        let w_gone_dirty = workers_before
            .create_worker(
                CreateWorkerRequest {
                    lead_cwd: repo.clone(),
                    owner_session_id: "lead".into(),
                    worker_tag: "gone-dirty".into(),
                    limits: IsolationLimits::default(),
                },
                &cancel,
            )
            .await
            .unwrap();
        workers_before.bind_worker_session(&w_gone_dirty.id, "sess-deleted-dirty", &cancel).await.unwrap();
        std::fs::write(PathBuf::from(&w_gone_dirty.effective_cwd).join("app.txt"), "unmerged-work\n").unwrap();

        let w_gone = workers_before
            .create_worker(
                CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "gone".into(), limits: IsolationLimits::default() },
                &cancel,
            )
            .await
            .unwrap();
        workers_before.bind_worker_session(&w_gone.id, &gone_session_id, &cancel).await.unwrap();

        // Plant an orphan build dir (artifacts only, safe to sweep).
        let orphan_build = data.join(ISOLATED_STORE_DIR).join("builds").join("iso_orphan_build");
        std::fs::create_dir_all(&orphan_build).unwrap();
        assert!(orphan_build.exists());

        // Simulate daemon restart: drop pre-restart handles and build a fresh SessionDirectory,
        // AgentRegistry, AgentSessions, and IsolatedWorkers over the same persisted store + data dir.
        drop(dir_before);
        drop(workers_before);

        let dir_after = Arc::new(SessionDirectory::new(rig.deps()));
        let clock = Arc::new(FixedClock);
        let registry_after = Arc::new(AgentRegistry::new(Arc::new(EmptyWorkerStore), dir_after.clone(), Arc::new(Hour), clock.clone()));
        let sessions_after = AgentSessions::new(
            dir_after.clone(),
            Arc::new(SessionThreads::new(dir_after.clone())),
            registry_after,
            Arc::new(NoopStatusline),
            clock,
            Arc::new(NoopShells),
            Arc::new(mixdog_tools::fs::ReadState::default()),
        );
        let workers_after = make_workers(&data);

        let _held = workers_after.hold_creation().expect("hold_creation before startup recovery");
        let cleaned = recover_isolated_workers_on_startup(&workers_after, &sessions_after, &cancel).await.unwrap();
        drop(_held);

        assert!(cleaned >= 2, "must sweep unchanged gone worker and orphan build dir, cleaned={cleaned}");
        assert!(Path::new(&w_kept.worktree_root).exists(), "copy whose session still exists in daemon storage must survive restart");
        assert_eq!(
            std::fs::read_to_string(PathBuf::from(&w_kept.effective_cwd).join("app.txt")).unwrap(),
            "unproposed-edit\n",
            "unmerged edits in surviving copy must remain intact"
        );
        assert!(workers_after.get_worker(&w_kept.id, &cancel).await.unwrap().is_some());
        assert!(Path::new(&w_gone_dirty.worktree_root).exists(), "copy holding unmerged work must NEVER be swept even when its session is gone");
        assert_eq!(
            std::fs::read_to_string(PathBuf::from(&w_gone_dirty.effective_cwd).join("app.txt")).unwrap(),
            "unmerged-work\n",
            "unmerged edits in copy with gone session must remain intact"
        );
        assert!(workers_after.get_worker(&w_gone_dirty.id, &cancel).await.unwrap().is_some());
        assert!(!Path::new(&w_gone.worktree_root).exists(), "unchanged copy whose bound session is gone must be swept on restart");
        assert!(workers_after.get_worker(&w_gone.id, &cancel).await.unwrap().is_none());
        assert!(!orphan_build.exists(), "orphan build dir must be swept on restart");
        assert!(data.join(ISOLATED_STORE_DIR).exists());
    }

    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    fn make_isolated_review_rig(data_dir: &Path) -> (Arc<IsolatedWorkers>, Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>) {
        let tokens = mixdog_rt::testing::tokens();
        let processes: Arc<dyn ProcessManager> = Arc::new(LocalProcessManager::new(tokens.spawn_io, ProcessConfig::default()));
        let scm = Scm::new(processes.clone(), tokens.maintenance_io, data_dir.join("scm-scratch"));
        let worktrees = Arc::new(Worktrees::new(scm.clone(), data_dir.to_path_buf()));
        let workers = Arc::new(IsolatedWorkers::new(worktrees, processes));
        let bases = Arc::new(mixdog_scm::worktree::review_bases::CapturedBases::new());
        let review: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi> =
            Arc::new(mixdog_core_review::turn_review::TurnReview::over_scm(scm, tokens, data_dir, |_| None, bases));
        (workers, review)
    }

    /// Regression for release 1.5.4 duplicate changes-card entries (`src/math.ts +4` and
    /// `math.ts +4`) after isolated-worker integration: nested file edit produces one revertable
    /// entry with the repo-relative path.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_reports_single_project_relative_entry_for_nested_edit() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::CallChange;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::ReviewContent;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/math.ts"), "export const a = 1;\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let repo_str = repo.to_string_lossy().into_owned();

        let tok1 = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-1".into() }).await;
        let w1 = port.create_worker(&repo_str, "lead", "w1", &cancel).await.unwrap();
        port.bind_worker_session(&w1.worker_id, "sess-w1", &cancel).await.unwrap();
        let wt_math = PathBuf::from(&w1.effective_cwd).join("src/math.ts");
        let after_math = "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n";
        std::fs::write(&wt_math, after_math).unwrap();
        // Isolated worker records its own tool edit in its unbound session (not bound to Lead).
        review
            .record_tool_changes(
                "sess-w1",
                &w1.effective_cwd,
                vec![CallChange {
                    path: wt_math.to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::bytes(b"export const a = 1;\n".to_vec()),
                    after: ReviewContent::bytes(after_math.as_bytes().to_vec()),
                }],
            )
            .await;

        let integrated1 = port.integrate(&w1.worker_id, &repo_str, Some("lead"), &cancel).await.unwrap();
        assert!(integrated1.copy_removed);
        assert!(review.complete_turn("lead", tok1.as_ref()).await);

        let reply1 = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-1".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply1["status"], "ready");
        let files1 = reply1["files"].as_array().unwrap();
        assert_eq!(files1.len(), 1, "expected exactly 1 entry for src/math.ts, got: {files1:?}");
        assert_eq!(files1[0]["path"], "src/math.ts");
        assert_eq!(files1[0]["status"], "M");
        assert_eq!(files1[0]["additions"], 4);
        assert_eq!(files1[0]["deletions"], 0);
        assert_eq!(files1[0]["revertable"], true);
        assert!(files1[0].get("outside").is_none());
        assert!(files1[0].get("outsideTools").is_none());
    }

    /// Deeply nested addition + rename with edit produces one entry per change (no stray oldPath
    /// row) and undoes cleanly via turn review.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_reports_single_project_relative_entry_for_nested_add_and_rename() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/math.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(
            repo.join("src/old.ts"),
            "export const old1 = 1;\nexport const old2 = 2;\nexport const old3 = 3;\nexport const old4 = 4;\nexport const old5 = 5;\n",
        )
        .unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        // Match the dirty-Lead starting state left by an earlier turn so create_worker runs on a dirty checkout.
        let after_math = "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n";
        std::fs::write(repo.join("src/math.ts"), after_math).unwrap();
        let repo_str = repo.to_string_lossy().into_owned();

        let tok2 = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-2".into() }).await;
        let w2 = port.create_worker(&repo_str, "lead", "w2", &cancel).await.unwrap();
        port.bind_worker_session(&w2.worker_id, "sess-w2", &cancel).await.unwrap();
        let wt2_nested = PathBuf::from(&w2.effective_cwd).join("packages/core/deep/util.ts");
        std::fs::create_dir_all(wt2_nested.parent().unwrap()).unwrap();
        std::fs::write(&wt2_nested, "export const x = 1;\nexport const y = 2;\n").unwrap();
        let wt2_old = PathBuf::from(&w2.effective_cwd).join("src/old.ts");
        let wt2_new = PathBuf::from(&w2.effective_cwd).join("src/nested/renamed.ts");
        std::fs::create_dir_all(wt2_new.parent().unwrap()).unwrap();
        std::fs::remove_file(&wt2_old).unwrap();
        std::fs::write(
            &wt2_new,
            "export const old1 = 1;\nexport const old2 = 2;\nexport const old3 = 3;\nexport const old4 = 4;\nexport const old5 = 5;\nexport const extra1 = 6;\nexport const extra2 = 7;\n",
        )
        .unwrap();

        let integrated2 = port.integrate(&w2.worker_id, &repo_str, Some("lead"), &cancel).await.unwrap();
        assert!(integrated2.copy_removed);
        assert!(review.complete_turn("lead", tok2.as_ref()).await);

        let reply2 = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-2".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply2["status"], "ready");
        let files2 = reply2["files"].as_array().unwrap();
        assert_eq!(files2.len(), 2, "expected 1 nested add + 1 rename entry with no duplicates, got: {files2:?}");
        let nested = files2.iter().find(|f| f["path"] == "packages/core/deep/util.ts").expect("nested add entry");
        assert_eq!(nested["status"], "A");
        assert_eq!(nested["additions"], 2);
        assert_eq!(nested["revertable"], true);
        assert!(nested.get("outside").is_none());
        assert!(nested.get("outsideTools").is_none());
        let renamed = files2.iter().find(|f| f["path"] == "src/nested/renamed.ts").expect("rename entry");
        assert_eq!(renamed["oldPath"], "src/old.ts");
        assert_eq!(renamed["status"], "R");
        assert_eq!(renamed["additions"], 2);
        assert_eq!(renamed["deletions"], 0);
        assert_eq!(renamed["revertable"], true);
        assert!(renamed.get("outside").is_none());
        assert!(renamed.get("outsideTools").is_none());

        let rev2 = reply2["revision"].as_f64().unwrap();
        let undone2 = review.revert_turn_changes("lead", "cp-2", None, rev2).await.unwrap();
        assert_eq!(undone2["canUndo"], false);
        assert!(repo.join("src/old.ts").exists(), "undo must restore renamed source");
        assert!(!repo.join("src/nested/renamed.ts").exists(), "undo must remove renamed destination");
        assert!(!repo.join("packages/core/deep/util.ts").exists(), "undo must remove nested addition");
    }

    /// Project that is a subfolder of its Git repository produces one entry per edit/rename with
    /// repo-root-relative paths matching record root.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_reports_single_project_relative_entry_for_subfolder_project() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let sub_repo = tmp.path().join("sub_repo");
        init_repo(&sub_repo);
        let sub_project = sub_repo.join("apps/web");
        std::fs::create_dir_all(sub_project.join("src")).unwrap();
        std::fs::write(sub_project.join("src/math.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(sub_project.join("src/old.ts"), "export const old = 1;\n").unwrap();
        git(&sub_repo, &["add", "."]);
        git(&sub_repo, &["commit", "-m", "base"]);
        let sub_project_str = sub_project.to_string_lossy().into_owned();
        let after_math = "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n";

        let tok_sub = review.begin_turn(&sub_project_str, "lead-sub", TurnOpen { checkpoint_id: "cp-sub".into() }).await;
        let w_sub = port.create_worker(&sub_project_str, "lead-sub", "wsub", &cancel).await.unwrap();
        port.bind_worker_session(&w_sub.worker_id, "sess-wsub", &cancel).await.unwrap();
        std::fs::write(PathBuf::from(&w_sub.effective_cwd).join("src/math.ts"), after_math).unwrap();
        std::fs::rename(PathBuf::from(&w_sub.effective_cwd).join("src/old.ts"), PathBuf::from(&w_sub.effective_cwd).join("src/new.ts")).unwrap();

        let integrated_sub = port.integrate(&w_sub.worker_id, &sub_project_str, Some("lead-sub"), &cancel).await.unwrap();
        assert!(integrated_sub.copy_removed);
        assert!(review.complete_turn("lead-sub", tok_sub.as_ref()).await);

        let reply_sub = review.turn_changes("lead-sub", ChangesRead { checkpoint_id: "cp-sub".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply_sub["status"], "ready");
        let files_sub = reply_sub["files"].as_array().unwrap();
        assert_eq!(files_sub.len(), 2, "subfolder project must yield 1 edit + 1 rename with no duplicates, got: {files_sub:?}");
        let sub_math = files_sub.iter().find(|f| f["path"] == "apps/web/src/math.ts").expect("subfolder math.ts entry");
        assert_eq!(sub_math["status"], "M");
        assert_eq!(sub_math["additions"], 4);
        assert_eq!(sub_math["deletions"], 0);
        assert_eq!(sub_math["revertable"], true);
        assert!(sub_math.get("outside").is_none());
        assert!(sub_math.get("outsideTools").is_none());
        let sub_ren = files_sub.iter().find(|f| f["path"] == "apps/web/src/new.ts").expect("subfolder rename entry");
        assert_eq!(sub_ren["oldPath"], "apps/web/src/old.ts");
        assert_eq!(sub_ren["status"], "R");
        assert_eq!(sub_ren["revertable"], true);
        assert!(sub_ren.get("outside").is_none());
        assert!(sub_ren.get("outsideTools").is_none());
    }

    /// Unintegrated isolated worker leaves Lead's turn changes empty.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_unintegrated_worker_leaves_lead_turn_changes_empty() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::CallChange;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::ReviewContent;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/math.ts"), "export const a = 1;\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let after_math = "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n";
        std::fs::write(repo.join("src/math.ts"), after_math).unwrap();
        let repo_str = repo.to_string_lossy().into_owned();

        let tok_unmerged = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-unmerged".into() }).await;
        let w_unmerged = port.create_worker(&repo_str, "lead", "w-unmerged", &cancel).await.unwrap();
        port.bind_worker_session(&w_unmerged.worker_id, "sess-unmerged", &cancel).await.unwrap();
        let unmerged_file = PathBuf::from(&w_unmerged.effective_cwd).join("src/math.ts");
        std::fs::write(&unmerged_file, "export const scratch = true;\n").unwrap();
        review
            .record_tool_changes(
                "sess-unmerged",
                &w_unmerged.effective_cwd,
                vec![CallChange {
                    path: unmerged_file.to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::bytes(after_math.as_bytes().to_vec()),
                    after: ReviewContent::bytes(b"export const scratch = true;\n".to_vec()),
                }],
            )
            .await;
        assert!(review.complete_turn("lead", tok_unmerged.as_ref()).await);
        let reply_unmerged = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-unmerged".into(), patch: false, file: None }).await.unwrap();
        let empty = reply_unmerged.get("files").and_then(serde_json::Value::as_array).is_none_or(Vec::is_empty);
        assert!(empty, "unintegrated isolated worker must not appear in Lead turn changes: {reply_unmerged:?}");
        let _ = port.remove_worker(&w_unmerged.worker_id, &cancel).await;
    }

    /// Finding 1: when an integrate's changed files exceed the tracker's remaining
    /// `MAX_TRACKED_CONTENT_BYTES` budget, oversized paths are left to seal-time recovery instead
    /// of invalidating Lead's tracker, so Lead's own earlier edits remain measured and revertable.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_over_budget_preserves_lead_edits_and_falls_back_to_recovery() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::CallChange;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::MAX_TRACKED_CONTENT_BYTES;
        use mixdog_core_api::turn_review::PATCH_EDIT_MAX_BYTES;
        use mixdog_core_api::turn_review::ReviewContent;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::write(repo.join("lead.txt"), "lead-v1\n").unwrap();
        std::fs::write(repo.join("worker_big.txt"), "x".repeat(2048)).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let repo_str = repo.to_string_lossy().into_owned();

        let tok = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-budget".into() }).await;

        // Lead makes its own tracked edit first.
        std::fs::write(repo.join("lead.txt"), "lead-v2\n").unwrap();
        review
            .record_tool_changes(
                "lead",
                &repo_str,
                vec![CallChange {
                    path: repo.join("lead.txt").to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::bytes(b"lead-v1\n".to_vec()),
                    after: ReviewContent::bytes(b"lead-v2\n".to_vec()),
                }],
            )
            .await;

        // Fill Lead's tracker close to `MAX_TRACKED_CONTENT_BYTES` using three <= `PATCH_EDIT_MAX_BYTES`
        // outside-repo buffers so only 1024 bytes of headroom remain without writing large files to disk.
        let target_fill = MAX_TRACKED_CONTENT_BYTES - 1024 - 16;
        let chunk1 = PATCH_EDIT_MAX_BYTES;
        let chunk2 = PATCH_EDIT_MAX_BYTES;
        let chunk3 = target_fill - chunk1 - chunk2;
        assert!(chunk3 <= PATCH_EDIT_MAX_BYTES);
        for (idx, len) in [chunk1, chunk2, chunk3].into_iter().enumerate() {
            review
                .record_tool_changes(
                    "lead",
                    &repo_str,
                    vec![CallChange {
                        path: tmp.path().join(format!("pad_{idx}.bin")).to_string_lossy().into_owned(),
                        new_path: None,
                        before: ReviewContent::Absent,
                        after: ReviewContent::bytes(vec![b'p'; len]),
                    }],
                )
                .await;
        }
        assert_eq!(review.tracked_content_budget("lead"), 1024);

        // Worker edits `worker_big.txt` (2048 + 2048 = 4096 B > 1024 B headroom) and adds `tiny.txt` (6 B <= 1024 B).
        let w = port.create_worker(&repo_str, "lead", "w-budget", &cancel).await.unwrap();
        let wt = PathBuf::from(&w.effective_cwd);
        std::fs::write(wt.join("worker_big.txt"), "y".repeat(2048)).unwrap();
        std::fs::write(wt.join("tiny.txt"), "small\n").unwrap();

        let integrated = port.integrate(&w.worker_id, &repo_str, Some("lead"), &cancel).await.unwrap();
        assert!(integrated.copy_removed);
        assert!(review.complete_turn("lead", tok.as_ref()).await);

        let reply = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-budget".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply["status"], "ready");
        let files = reply["files"].as_array().unwrap();
        let lead_row = files.iter().find(|f| f["path"] == "lead.txt").expect("lead.txt row");
        assert_eq!(lead_row["revertable"], true, "Lead's earlier edit must stay revertable: {lead_row:?}");
        assert_eq!(lead_row["additions"], 1);
        let tiny_row = files.iter().find(|f| f["path"] == "tiny.txt").expect("tiny.txt row");
        assert_eq!(tiny_row["revertable"], true, "small integrated edit must stay revertable: {tiny_row:?}");
        let big_row = files.iter().find(|f| f["path"] == "worker_big.txt").expect("worker_big.txt recovery row");
        assert_eq!(big_row["revertable"], true, "over-budget integrated file falls back to seal-time recovery: {big_row:?}");

        let rev = reply["revision"].as_f64().unwrap();
        let undone = review.revert_turn_changes("lead", "cp-budget", Some("lead.txt"), rev).await.unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("lead.txt")).unwrap(), "lead-v1\n");
        let rev2 = undone["revision"].as_f64().unwrap();
        let _undone_big = review.revert_turn_changes("lead", "cp-budget", Some("worker_big.txt"), rev2).await.unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("worker_big.txt")).unwrap(), "x".repeat(2048));
    }

    /// Finding 5: replacing a regular file with a folder of the same name (`D a` + `A a/b`) in an
    /// isolated worker records `a` in `createdDirs` and undoes/reapplies cleanly via turn review.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_file_replaced_by_folder_records_created_dir_and_undoes() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::write(repo.join("a"), "original-file\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let repo_str = repo.to_string_lossy().into_owned();

        let tok = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-f2d".into() }).await;
        let w = port.create_worker(&repo_str, "lead", "w-f2d", &cancel).await.unwrap();
        let wt = PathBuf::from(&w.effective_cwd);
        std::fs::remove_file(wt.join("a")).unwrap();
        std::fs::create_dir_all(wt.join("a")).unwrap();
        std::fs::write(wt.join("a/b"), "nested-child\n").unwrap();

        let integrated = port.integrate(&w.worker_id, &repo_str, Some("lead"), &cancel).await.unwrap();
        assert!(integrated.copy_removed);
        assert!(repo.join("a").is_dir());
        assert_eq!(std::fs::read_to_string(repo.join("a/b")).unwrap(), "nested-child\n");
        assert!(review.complete_turn("lead", tok.as_ref()).await);

        let reply = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-f2d".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply["status"], "ready");
        let files = reply["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "expected D a + A a/b: {files:?}");
        let del_a = files.iter().find(|f| f["path"] == "a").expect("D a entry");
        assert_eq!(del_a["status"], "D");
        assert_eq!(del_a["revertable"], true);
        let add_ab = files.iter().find(|f| f["path"] == "a/b").expect("A a/b entry");
        assert_eq!(add_ab["status"], "A");
        assert_eq!(add_ab["revertable"], true);

        let rev = reply["revision"].as_f64().unwrap();
        let undone = review.revert_turn_changes("lead", "cp-f2d", None, rev).await.unwrap();
        assert_eq!(undone["canUndo"], false);
        assert!(repo.join("a").is_file(), "undo must restore regular file `a`");
        assert_eq!(std::fs::read_to_string(repo.join("a")).unwrap(), "original-file\n");
        assert!(!repo.join("a/b").exists(), "undo must remove `a/b`");

        let rev_undone = undone["revision"].as_f64().unwrap();
        let reapplied = review.reapply_turn_changes("lead", "cp-f2d", None, rev_undone).await.unwrap();
        assert_eq!(reapplied["canUndo"], true);
        assert!(repo.join("a").is_dir(), "reapply must recreate directory `a`");
        assert_eq!(std::fs::read_to_string(repo.join("a/b")).unwrap(), "nested-child\n");
    }

    #[allow(clippy::disallowed_methods, reason = "git hash-object helper for symlink tests")]
    fn git_hash_blob(cwd: &Path, content: &[u8]) -> String {
        use std::io::Write;
        let mut child = mixdog_scm::git_launch::std_command()
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn git hash-object");
        child.stdin.as_mut().unwrap().write_all(content).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git hash-object failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[allow(clippy::disallowed_methods, reason = "helper to read symlink target or core.symlinks=false placeholder")]
    fn read_link_or_placeholder(path: &Path) -> String {
        let meta = std::fs::symlink_metadata(path).expect("path must exist");
        if meta.file_type().is_symlink() {
            std::fs::read_link(path).unwrap().to_string_lossy().replace('\\', "/")
        } else {
            std::fs::read_to_string(path).unwrap()
        }
    }

    /// Item 6: merged symlinks and type changes are recorded as revertable merge entries with
    /// their true kind (and undo/reapply cleanly without falling back to `outsideTools`), while
    /// unreadable merge entries are recorded with an accurate non-revertable reason.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_records_symlinks_type_changes_and_unreadable_entries_accurately() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::CallChange;
        use mixdog_core_api::turn_review::CallChangeModes;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::ReviewContent;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        std::fs::write(repo.join("other.txt"), "other\n").unwrap();
        std::fs::write(repo.join("to_link.txt"), "regular-before\n").unwrap();
        let base_target_oid = git_hash_blob(&repo, b"base.txt");
        git(&repo, &["update-index", "--add", "--cacheinfo", &format!("120000,{base_target_oid},existing_link")]);
        git(&repo, &["update-index", "--add", "--cacheinfo", &format!("120000,{base_target_oid},to_regular")]);
        git(&repo, &["checkout", "--", "existing_link", "to_regular"]);
        git(&repo, &["add", "base.txt", "other.txt", "to_link.txt"]);
        git(&repo, &["commit", "-m", "base"]);
        let repo_str = repo.to_string_lossy().into_owned();

        let tok = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-sym".into() }).await;
        let w = port.create_worker(&repo_str, "lead", "w-sym", &cancel).await.unwrap();
        let wt = PathBuf::from(&w.effective_cwd);
        let real_symlinks = std::fs::symlink_metadata(wt.join("existing_link")).unwrap().file_type().is_symlink();

        if real_symlinks {
            #[cfg(unix)]
            {
                std::fs::remove_file(wt.join("existing_link")).unwrap();
                std::os::unix::fs::symlink("other.txt", wt.join("existing_link")).unwrap();
                std::os::unix::fs::symlink("base.txt", wt.join("added_link")).unwrap();
                std::fs::remove_file(wt.join("to_link.txt")).unwrap();
                std::os::unix::fs::symlink("base.txt", wt.join("to_link.txt")).unwrap();
                std::fs::remove_file(wt.join("to_regular")).unwrap();
                std::fs::write(wt.join("to_regular"), "now-regular\n").unwrap();
            }
            #[cfg(windows)]
            {
                std::fs::remove_file(wt.join("existing_link")).unwrap();
                std::os::windows::fs::symlink_file("other.txt", wt.join("existing_link")).unwrap();
                std::os::windows::fs::symlink_file("base.txt", wt.join("added_link")).unwrap();
                std::fs::remove_file(wt.join("to_link.txt")).unwrap();
                std::os::windows::fs::symlink_file("base.txt", wt.join("to_link.txt")).unwrap();
                std::fs::remove_file(wt.join("to_regular")).unwrap();
                std::fs::write(wt.join("to_regular"), "now-regular\n").unwrap();
            }
        } else {
            let wt_base_oid = git_hash_blob(&wt, b"base.txt");
            let wt_other_oid = git_hash_blob(&wt, b"other.txt");
            std::fs::write(wt.join("existing_link"), "other.txt").unwrap();
            git(&wt, &["update-index", "--cacheinfo", &format!("120000,{wt_other_oid},existing_link")]);
            std::fs::write(wt.join("added_link"), "base.txt").unwrap();
            git(&wt, &["update-index", "--add", "--cacheinfo", &format!("120000,{wt_base_oid},added_link")]);
            std::fs::write(wt.join("to_link.txt"), "base.txt").unwrap();
            git(&wt, &["update-index", "--cacheinfo", &format!("120000,{wt_base_oid},to_link.txt")]);
            std::fs::write(wt.join("to_regular"), "now-regular\n").unwrap();
            let regular_oid = git_hash_blob(&wt, b"now-regular\n");
            git(&wt, &["update-index", "--cacheinfo", &format!("100644,{regular_oid},to_regular")]);
        }

        let integrated = port.integrate(&w.worker_id, &repo_str, Some("lead"), &cancel).await.unwrap();
        assert!(integrated.copy_removed);
        assert_eq!(read_link_or_placeholder(&repo.join("existing_link")), "other.txt");
        assert_eq!(read_link_or_placeholder(&repo.join("added_link")), "base.txt");
        assert_eq!(read_link_or_placeholder(&repo.join("to_link.txt")), "base.txt");
        assert_eq!(std::fs::read_to_string(repo.join("to_regular")).unwrap(), "now-regular\n");
        assert!(review.complete_turn("lead", tok.as_ref()).await);

        let reply = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-sym".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply["status"], "ready");
        let files = reply["files"].as_array().unwrap();
        assert_eq!(files.len(), 4, "expected 4 merge entries with no outsideTools/X duplicates: {files:?}");

        let mod_link = files.iter().find(|f| f["path"] == "existing_link").expect("existing_link entry");
        assert_eq!(mod_link["status"], "M");
        assert_eq!(mod_link["revertable"], true);
        assert!(mod_link.get("outsideTools").is_none());

        let add_link = files.iter().find(|f| f["path"] == "added_link").expect("added_link entry");
        assert_eq!(add_link["status"], "A");
        assert_eq!(add_link["revertable"], true);
        assert!(add_link.get("outsideTools").is_none());

        let to_link = files.iter().find(|f| f["path"] == "to_link.txt").expect("to_link.txt type-change entry");
        assert_eq!(to_link["status"], "T");
        assert_eq!(to_link["revertable"], true);
        assert!(to_link.get("outsideTools").is_none());

        let to_reg = files.iter().find(|f| f["path"] == "to_regular").expect("to_regular type-change entry");
        assert_eq!(to_reg["status"], "T");
        assert_eq!(to_reg["revertable"], true);
        assert!(to_reg.get("outsideTools").is_none());

        // Undo restores all four symlink/type-change entries cleanly.
        let rev = reply["revision"].as_f64().unwrap();
        let undone = review.revert_turn_changes("lead", "cp-sym", None, rev).await.unwrap();
        assert_eq!(undone["canUndo"], false);
        assert_eq!(read_link_or_placeholder(&repo.join("existing_link")), "base.txt");
        assert!(!repo.join("added_link").exists());
        assert_eq!(std::fs::read_to_string(repo.join("to_link.txt")).unwrap(), "regular-before\n");
        assert_eq!(read_link_or_placeholder(&repo.join("to_regular")), "base.txt");

        // Reapply brings all four back.
        let rev2 = undone["revision"].as_f64().unwrap();
        let reapplied = review.reapply_turn_changes("lead", "cp-sym", None, rev2).await.unwrap();
        assert_eq!(reapplied["canUndo"], true);
        assert_eq!(read_link_or_placeholder(&repo.join("existing_link")), "other.txt");
        assert_eq!(read_link_or_placeholder(&repo.join("added_link")), "base.txt");
        assert_eq!(read_link_or_placeholder(&repo.join("to_link.txt")), "base.txt");
        assert_eq!(std::fs::read_to_string(repo.join("to_regular")).unwrap(), "now-regular\n");

        // Unreadable merge entry keeps an accurate non-revertable reason instead of outsideTools.
        let tok_u = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-unreadable".into() }).await;
        let locked_path = repo.join("unreadable.txt");
        std::fs::write(&locked_path, "locked-body\n").unwrap();
        review
            .record_tool_changes_within_budget(
                "lead",
                &repo_str,
                vec![(
                    CallChange {
                        path: locked_path.to_string_lossy().into_owned(),
                        new_path: None,
                        before: ReviewContent::Absent,
                        after: ReviewContent::Omitted { size: 12, reason: Some("unreadable".into()) },
                    },
                    CallChangeModes::default(),
                )],
            )
            .await;
        review.note_change(Some(&[locked_path.to_string_lossy().into_owned()]));
        // The seal reads the file itself and takes the entry over when it can: it must find it unreadable too.
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(0).open(&locked_path).unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locked_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
        assert!(review.complete_turn("lead", tok_u.as_ref()).await);

        let reply_u = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-unreadable".into(), patch: false, file: None }).await.unwrap();
        let files_u = reply_u["files"].as_array().unwrap();
        assert_eq!(files_u.len(), 1, "unreadable entry must not duplicate with outsideTools: {files_u:?}");
        assert_eq!(files_u[0]["path"], "unreadable.txt");
        assert_eq!(files_u[0]["revertable"], false);
        assert!(files_u[0].get("outsideTools").is_none());
        assert!(files_u[0].get("binary").is_none());
        let reason_text = files_u[0]["reason"].as_str().unwrap_or("");
        assert!(reason_text.contains("could not be read"), "expected accurate unreadable reason, got: {reason_text:?}");
    }

    /// Item 7: if `git apply` fails partway during `ScmIsolationPort::integrate`, Lead receives an
    /// error reporting the partial state AND the files already written to disk are recorded in
    /// Lead's turn review as visible, revertable merge entries (while untouched files are absent).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn isolated_integrate_partial_git_apply_records_written_files_in_lead_review_and_reverts() {
        use mixdog_agent::agent_tool::isolation::IsolationPort;
        use mixdog_core_api::turn_review::ChangesRead;
        use mixdog_core_api::turn_review::TurnOpen;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let (workers, review) = make_isolated_review_rig(&data);
        let port = super::ScmIsolationPort::new(workers).with_turn_review(review.clone());
        let cancel = CancellationToken::new();

        let repo = tmp.path().join("repo");
        init_repo(&repo);
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("a_first.txt"), "a1\n").unwrap();
        std::fs::write(repo.join("sub/z_locked.txt"), "z1\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        let repo_str = repo.to_string_lossy().into_owned();

        let tok = review.begin_turn(&repo_str, "lead", TurnOpen { checkpoint_id: "cp-partial".into() }).await;
        let w = port.create_worker(&repo_str, "lead", "w-partial", &cancel).await.unwrap();
        let wt = PathBuf::from(&w.effective_cwd);
        std::fs::write(wt.join("a_first.txt"), "a2\n").unwrap();
        std::fs::write(wt.join("sub/z_locked.txt"), "z2\n").unwrap();
        std::fs::write(wt.join("zz_never_written.txt"), "never\n").unwrap();

        #[cfg(windows)]
        let _read_only_lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(1).open(repo.join("sub/z_locked.txt")).expect("hold read-only share lock")
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(repo.join("sub"), std::fs::Permissions::from_mode(0o555)).expect("chmod 555 sub");
        }

        let err = port.integrate(&w.worker_id, &repo_str, Some("lead"), &cancel).await.unwrap_err();

        #[cfg(windows)]
        drop(_read_only_lock);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(repo.join("sub"), std::fs::Permissions::from_mode(0o755));
        }

        assert!(err.message.contains("apply") || err.message.contains("partial"), "caller must still receive partial-apply error: {err:?}");
        assert_eq!(std::fs::read_to_string(repo.join("a_first.txt")).unwrap(), "a2\n");
        assert_eq!(std::fs::read_to_string(repo.join("sub/z_locked.txt")).unwrap(), "z1\n");
        assert!(!repo.join("zz_never_written.txt").exists());
        assert!(review.complete_turn("lead", tok.as_ref()).await);

        let reply = review.turn_changes("lead", ChangesRead { checkpoint_id: "cp-partial".into(), patch: false, file: None }).await.unwrap();
        assert_eq!(reply["status"], "ready");
        let files = reply["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "only already-written file must appear in Lead's review: {files:?}");
        assert_eq!(files[0]["path"], "a_first.txt");
        assert_eq!(files[0]["status"], "M");
        assert_eq!(files[0]["revertable"], true);
        assert!(files[0].get("outsideTools").is_none());

        let rev = reply["revision"].as_f64().unwrap();
        let undone = review.revert_turn_changes("lead", "cp-partial", None, rev).await.unwrap();
        assert_eq!(undone["canUndo"], false);
        assert_eq!(std::fs::read_to_string(repo.join("a_first.txt")).unwrap(), "a1\n");
    }
}
