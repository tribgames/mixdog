//! The Git ports: one Git child to completion over WP-SCM's runner ([`ScmGit`]), and the turn
//! worktree snapshots over the shadow repository ([`ScmWorktrees`]).

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_rt::LaneTokens;
use mixdog_scm::engine::Scm;
use mixdog_scm::git::RunOptions;
use mixdog_scm::worktree::review_bases::CapturedBases;
use tokio_util::sync::CancellationToken;

use super::disk::LaneDisk;
use super::ports::GitOptions;
use super::ports::GitRun;
use super::ports::OUTPUT_OVERFLOW;
use super::ports::RepositoryRoot;
use super::ports::ResumeScope;
use super::ports::ReviewDisk;
use super::ports::ReviewGit;
use super::ports::ReviewWorktrees;
use super::ports::WorktreeBase;
use super::review_diff::Obj;
use super::service::Config;
use super::service::TurnReview;
use super::shadow::ShadowRepos;
use super::shadow::canonical_path;
use super::snapshot::ShadowSnapshot;

/// `COMMAND_MAX_BYTES`.
const COMMAND_MAX_BYTES: u64 = 8 * 1024 * 1024;

impl TurnReview {
    /// The process's turn review: the lane disk, the process's Git runner `scm`, and the shadow
    /// repositories under `<data>/turn-worktree-snapshots-v1`; `env` reads the process
    /// environment (`MIXDOG_TURN_SNAPSHOT`).
    /// `bases` is the one `CapturedBases` the scm service reads review starts from.
    pub fn over_scm(scm: Arc<Scm>, tokens: LaneTokens, data_dir: &Path, env: impl Fn(&str) -> Option<String>, bases: Arc<CapturedBases>) -> Self {
        let disk: Arc<dyn ReviewDisk> = Arc::new(LaneDisk::new(tokens));
        let git: Arc<dyn ReviewGit> = Arc::new(ScmGit::new(scm));
        let shadow = Arc::new(ShadowRepos::new(data_dir.join("turn-worktree-snapshots-v1"), git.clone(), disk.clone()));
        let worktrees = Arc::new(ScmWorktrees::new(shadow));
        Self::new(Config::from_env(env), tokens.cpu_interactive, data_dir, disk, git, worktrees, bases)
    }

    /// `forgetTurnWorktreeRoot(root)`: the shadow repository and state of a root that is going away (a removed
    /// managed worktree). Answers the removed and the kept (undeletable) shadow paths.
    pub async fn forget_worktree_root(&self, root: &str) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
        self.inner.worktrees.forget_root(root).await
    }

    /// Resolves once every review signal raised so far has reached its listeners.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn review_signal_settled(&self) {
        self.inner.worktrees.review_signal_settled().await;
    }
}

/// `runGitOffThread` over the scm engine's git runner.
pub struct ScmGit {
    scm: Arc<Scm>,
}

impl ScmGit {
    pub fn new(scm: Arc<Scm>) -> Self {
        Self { scm }
    }
}

#[async_trait]
impl ReviewGit for ScmGit {
    async fn run_with(&self, cwd: &str, args: &[String], input: Vec<u8>, options: &GitOptions) -> Result<GitRun, String> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let timeout = options.timeout;
        let mut extra_env = options.extra_env.clone();
        // Every path after `--` is the file of that name: no caller can pass a pattern.
        if args.iter().any(|arg| arg == "--") {
            extra_env.push(("GIT_LITERAL_PATHSPECS".to_owned(), "1".to_owned()));
        }
        let options = RunOptions {
            input: (!input.is_empty()).then_some(input),
            max_output: Some(options.max_bytes.unwrap_or(COMMAND_MAX_BYTES)),
            index_file: options.index_file.clone(),
            extra_env,
            time_limit: Some(timeout),
            ..RunOptions::default()
        };
        // Deliberately not the turn's cancel token: the baseline and the cancelled turn's seal run to completion.
        let out = self.scm.git.outcome(&CancellationToken::new(), Path::new(cwd), &refs, &options).await.map_err(|e| match e {
            mixdog_scm::error::ScmFailure::OutputTooLarge { .. } => OUTPUT_OVERFLOW.to_owned(),
            // `run-child.mjs`: `${command} ${args.join(' ')} timed out after ${timeoutMs}ms`.
            mixdog_scm::error::ScmFailure::TimedOut { .. } => {
                format!("{} {} timed out after {}ms", mixdog_scm::git_launch::git_command(), args.join(" "), timeout.as_millis())
            }
            other => other.to_string(),
        })?;
        Ok(GitRun { code: out.code.unwrap_or(-1), stdout: out.stdout, stderr: out.stderr })
    }
}

/// `createTurnWorktreeSnapshot` and its companions over the shadow repositories.
pub struct ScmWorktrees {
    shadow: Arc<ShadowRepos>,
}

impl ScmWorktrees {
    pub fn new(shadow: Arc<ShadowRepos>) -> Self {
        Self { shadow }
    }
}

#[async_trait]
impl ReviewWorktrees for ScmWorktrees {
    async fn create(&self, worktree: &str) -> Option<Arc<dyn WorktreeBase>> {
        Some(ShadowSnapshot::create(&self.shadow, worktree).await? as Arc<dyn WorktreeBase>)
    }

    async fn resume(&self, worktree: &str, baseline_tree: &str, scope: &ResumeScope) -> Option<Arc<dyn WorktreeBase>> {
        Some(ShadowSnapshot::resume(&self.shadow, worktree, baseline_tree, &scope.paths, &scope.baseline_files).await? as Arc<dyn WorktreeBase>)
    }

    async fn resume_file_patch(&self, worktree: &str, baseline_tree: &str, scope: &ResumeScope, path: &str, old_path: &str, max_bytes: usize) -> Option<Obj> {
        ShadowSnapshot::resume_file_patch(&self.shadow, worktree, baseline_tree, &scope.paths, &scope.baseline_files, path, old_path, max_bytes).await
    }

    async fn forget_root(&self, root: &str) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
        self.shadow.forget_root(root).await
    }

    fn note_change(&self, paths: Option<&[String]>) {
        self.shadow.note_change(paths);
    }

    fn on_review_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() -> bool + Send + Sync> {
        self.shadow.on_review_changed(listener)
    }

    fn canonical_path(&self, path: &str) -> String {
        canonical_path(path)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn review_signal_settled(&self) {
        self.shadow.review_signal_settled().await;
    }

    async fn diff_trees_raw(&self, root: Option<&RepositoryRoot>, baseline_tree: &str, current_tree: &str) -> Option<Vec<super::ports::ShadowDiffEntry>> {
        self.shadow.diff_trees_raw(root, baseline_tree, current_tree).await
    }

    async fn tree_paths(&self, root: Option<&RepositoryRoot>, tree: &str) -> Option<Vec<String>> {
        self.shadow.tree_paths(root, tree).await
    }

    async fn read_shadow_blob_filtered(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.shadow.read_shadow_blob_filtered(root, tree, rel_path, max_bytes).await
    }

    async fn read_shadow_blob_raw(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.shadow.read_shadow_blob_raw(root, tree, rel_path, max_bytes).await
    }

    async fn unconverted_paths(&self, root: Option<&RepositoryRoot>, paths: &[String]) -> std::collections::HashSet<String> {
        self.shadow.unconverted_paths(root, paths).await
    }

    async fn dirty_and_untracked_paths(&self, root: Option<&RepositoryRoot>) -> Option<super::ports::StartDirtyScan> {
        self.shadow.dirty_and_untracked_paths(root).await
    }

    async fn check_paths_ignored_in_tree(
        &self,
        root: Option<&RepositoryRoot>,
        tree: &str,
        tmp_base: &Path,
        paths: &[String],
        max_file_bytes: u64,
        max_out_bytes: u64,
    ) -> Option<std::collections::HashSet<String>> {
        self.shadow.check_paths_ignored_in_tree(root, tree, tmp_base, paths, max_file_bytes, max_out_bytes).await
    }

    async fn repository_root(&self, worktree: &str) -> Option<RepositoryRoot> {
        self.shadow.repository_root(worktree).await
    }

    async fn shadow_usage(&self, worktree: &str) -> Result<super::ports::ShadowUsage, String> {
        self.shadow.usage_for_worktree(worktree).await
    }

    async fn clear_root_if_idle(
        &self,
        repo_root: &str,
        expected_bytes: u64,
        is_busy: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<super::ports::ShadowClearOutcome, super::ports::ShadowClearError> {
        self.shadow.clear_root_if_idle(repo_root, expected_bytes, is_busy).await
    }

    async fn create_for_session(&self, worktree: &str, session_id: &str) -> Option<Arc<dyn WorktreeBase>> {
        Some(ShadowSnapshot::create_for_session(&self.shadow, worktree, session_id).await? as Arc<dyn WorktreeBase>)
    }

    async fn list_session_shadow_targets(&self, session_id: &str) -> Result<Vec<super::ports::ShadowSessionTarget>, String> {
        self.shadow.list_session_shadow_targets(session_id).await
    }

    async fn purge_session_shadow_target(
        &self,
        session_id: &str,
        target: &super::ports::ShadowSessionTarget,
        is_busy: &(dyn Fn() -> bool + Send + Sync),
        load_surviving: &(dyn Fn() -> super::ports::SurvivingRefsFuture + Send + Sync),
    ) -> Result<(), super::ports::ShadowClearError> {
        self.shadow.purge_session_shadow_target(session_id, target, is_busy, load_surviving).await
    }
}
