//! Snapshot capture for isolated worker creation, unchanged detection, and safe cleanup.
//!
//! Reuses `Worktrees::check_carryable_with_limits`, `checkout_snapshot`, and `write_snapshot` from
//! `carry.rs`; never calls `clear_checkout` and never modifies Lead's working tree or git index.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call runs inside an on_lane maintenance job")]

use std::collections::BTreeSet;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::command::spawn_form;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use tokio_util::sync::CancellationToken;

use crate::exec::child_env_removed;
use crate::git::RunOptions;
use crate::inspect::status::path_text;
use crate::locks::path_key;
use crate::repo::hex;
use crate::worktree::carry::COMMIT_ENV;
use crate::worktree::carry::KnownHead;
use crate::worktree::carry::Snap;
use crate::worktree::carry::SnapshotStatus;
use crate::worktree::dependencies::PlanInput;
use crate::worktree::dependencies::SetupCommand;
use crate::worktree::dependencies::plan_dependency_setup;
use crate::worktree::include;
use crate::worktree::include::IncludeItem;
use crate::worktree::names::slug_from_hint;
use sha2::Digest;
use sha2::Sha256;

use super::CopiedFileFingerprint;
use super::CreateWorkerRequest;
use super::IsolatedWorkerRecord;
use super::IsolatedWorkers;
use super::IsolationError;
use super::IsolationReason;
use super::map_scm_error;
use super::now_ms;
use super::store::run_lane;
use super::store::sha256_hex;

static ID_SEQ: AtomicU64 = AtomicU64::new(0);
static SETUP_HANDLE_SEQ: AtomicU64 = AtomicU64::new(0);

const MAX_SETUP_OUTPUT_BYTES: usize = 8 * 1024;
const SETUP_FAILURE_TAIL_CHARS: usize = 300;

#[derive(Clone, Debug)]
pub(crate) struct DiffOp {
    pub(crate) status: char,
    pub(crate) old_mode: String,
    pub(crate) new_mode: String,
    pub(crate) old_path: String,
    pub(crate) new_path: String,
}

pub(crate) struct DiffSummary {
    pub(crate) ops: Vec<DiffOp>,
    pub(crate) touched_paths: Vec<String>,
    pub(crate) exec_mode_changes: Vec<String>,
    pub(crate) submodule_changes: Vec<String>,
}

pub(crate) struct PreparedEnvironment {
    pub(crate) include_links: Vec<IncludeItem>,
    pub(crate) include_copy_roots: Vec<String>,
    pub(crate) include_copies: Vec<CopiedFileFingerprint>,
    pub(crate) setup_failures: Vec<String>,
}

pub(crate) struct WorkerStatus {
    pub(crate) head_oid: Option<String>,
    pub(crate) dirty_submodules_or_unmerged: bool,
    pub(crate) index_changed: bool,
    pub(crate) worktree_changed: bool,
}

fn next_id(prefix: &str, seed: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let digest = Sha256::digest(format!("{prefix}:{seed}:{}:{nanos}:{seq}", std::process::id()).as_bytes());
    format!("{prefix}_{}", hex(&digest[..8]))
}

pub(crate) fn join_repo_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|s| !s.is_empty()).fold(root.to_path_buf(), |p, s| p.join(s))
}

impl IsolatedWorkers {
    /// Creates an isolated detached worktree from Lead's active checkout (HEAD, staged index, and
    /// effective working tree including tracked deletions and non-ignored untracked files; ignored
    /// files are never copied). Works when Lead is in a main checkout, linked worktree, or project
    /// subfolder. Refuses with a typed reason before any worker starts if the folder is not a git
    /// repository or capture is unsafe/unsupported/too large.
    pub async fn create_worker(&self, request: CreateWorkerRequest, cancel: &CancellationToken) -> Result<IsolatedWorkerRecord, IsolationError> {
        let _after_startup_sweep = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled")),
            guard = self.creation.acquire() => guard.expect("creation semaphore is never closed"),
        };
        let (project_path, top_level, common_dir, repo) = self.worktrees.open_checkout_repo(&request.lead_cwd, cancel).await.map_err(map_scm_error)?;
        let subdir = project_path.strip_prefix(&top_level).map(|rel| rel.to_string_lossy().replace('\\', "/")).unwrap_or_default();

        // HEAD, status and the index hints are read under the repository lock, so no Mixdog
        // operation changes the checkout between preflight and snapshot.
        let repo_lock = repo.lock_repository().await.map_err(map_scm_error)?;
        let Some((head, head_tree)) = self.worktrees.scm().head_commit_and_tree(cancel, &top_level).await.map_err(map_scm_error)? else {
            return Err(map_scm_error(crate::worktree::errors::unsupported_repo_text(
                path_text(&project_path),
                "The repository has no commits yet; commit once first.",
            )));
        };

        // Preflight Lead's checkout (never mutates Lead's tree or index).
        let checkout = self
            .worktrees
            .check_carryable_with_limits(&top_level, &subdir, request.limits.max_untracked_files, request.limits.max_untracked_bytes, cancel)
            .await
            .map_err(map_scm_error)?;

        // Read-only snapshot of Lead's HEAD + staged index + working tree (non-ignored).
        let index_file = repo.identity.git_dir.join("index");
        let known_head = KnownHead { head: &head, head_tree: &head_tree, index_file: &index_file };
        let baseline = self
            .worktrees
            .checkout_snapshot_with_hints(&top_level, checkout.identity.as_deref(), &[], Some(known_head), Some(checkout.snapshot_status()), cancel)
            .await
            .map_err(map_scm_error)?;

        let id = next_id("iso", &request.worker_tag);
        let slug_base = slug_from_hint(&request.worker_tag);
        let slug = format!("w-{slug_base}-{}", &id[4..12]);
        let checkouts_root = self.store.checkouts_root(&common_dir);
        let worktree_root = checkouts_root.join(&slug);
        let build_dir = self.store.build_dir(&id);
        let base_ref = format!("refs/mixdog/isolated/{id}/base");

        // Pin baseline tree so git gc cannot prune objects referenced by this worker.
        self.pin_tree_ref(&top_level, &base_ref, &baseline.tree, &[&baseline.head], &format!("mixdog: isolated worker {id} baseline"), cancel).await?;

        // Set once the checkout's folder is this creation's to make: a failure before that removes no folder.
        let checkout_is_ours = std::sync::atomic::AtomicBool::new(false);
        let prepare = async {
            if cancel.is_cancelled() {
                return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled"));
            }
            let parent = checkouts_root.clone();
            let build = build_dir.clone();
            let taken = worktree_root.clone();
            let common_marker = path_text(&common_dir);
            run_lane(self.store.lane(), cancel, move || {
                if taken.exists() {
                    return Err(IsolationError::new(IsolationReason::Internal, format!("{} is already there", taken.display())));
                }
                std::fs::create_dir_all(&parent).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("mkdir {}: {e}", parent.display())))?;
                let _ = std::fs::write(parent.join(".repo-common-dir"), common_marker.as_bytes());
                super::store::create_build_dirs(&build)?;
                Ok(())
            })
            .await?;

            // Once worktree creation begins, run the git worktree add/lock/materialize steps to
            // completion before checking cancellation so a cancel never strands an unlocked or
            // half-created worktree; release the repository lock before dependency installation.
            let uncancelled = CancellationToken::new();
            let target = path_text(&worktree_root);
            checkout_is_ours.store(true, Ordering::SeqCst);
            self.worktrees.scm().git.run(&uncancelled, &top_level, &["worktree", "add", "--detach", &target, &baseline.head]).await.map_err(map_scm_error)?;
            let reason = format!("mixdog isolated worker={id}");
            self.worktrees.scm().git.run(&uncancelled, &top_level, &["worktree", "lock", "--reason", &reason, &target]).await.map_err(map_scm_error)?;

            // Materialize Lead's exact working tree and staged index into the worker's detached checkout.
            self.worktrees.write_snapshot(&worktree_root, &baseline, Some(&head_tree), false, &uncancelled).await.map_err(map_scm_error)?;

            // Release the repository lock before applying includes and running dependency setup
            // (which may run package managers for minutes).
            drop(repo_lock);

            if cancel.is_cancelled() {
                return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled"));
            }

            let effective_cwd = if subdir.is_empty() { worktree_root.clone() } else { join_repo_rel(&worktree_root, &subdir) };
            let ensure_dir = effective_cwd.clone();
            run_lane(self.store.lane(), cancel, move || {
                std::fs::create_dir_all(&ensure_dir).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("mkdir {}: {e}", ensure_dir.display())))
            })
            .await?;

            // Apply `.worktreeinclude` / local `.env*` files and prepare declared dependencies,
            // matching managed worktrees without touching Lead's checkout.
            let prepared_env = self.prepare_checkout_environment(&top_level, &worktree_root, &baseline, &build_dir, cancel).await?;

            let record = IsolatedWorkerRecord {
                id: id.clone(),
                owner_session_id: request.owner_session_id.clone(),
                worker_tag: request.worker_tag.clone(),
                repo_common_dir: path_text(&common_dir),
                lead_top_level: path_text(&top_level),
                lead_cwd: path_text(&project_path),
                project_subdir: subdir.clone(),
                worktree_root: path_text(&worktree_root),
                effective_cwd: path_text(&effective_cwd),
                build_dir: path_text(&build_dir),
                baseline_head: baseline.head.clone(),
                baseline_index: baseline.index.clone(),
                baseline_tree: baseline.tree.clone(),
                base_ref: base_ref.clone(),
                created_at_ms: now_ms(),
                worker_session_id: None,
                include_links: prepared_env.include_links,
                include_copy_roots: prepared_env.include_copy_roots,
                include_copies: prepared_env.include_copies,
                setup_failures: prepared_env.setup_failures,
            };
            self.store.write_worker(&record, &uncancelled).await?;
            Ok(record)
        }
        .await;

        if let Err(err) = prepare {
            let cleanup_cancel = CancellationToken::new();
            let _cleanup_lock = repo.lock_repository().await.ok();
            if checkout_is_ours.load(Ordering::SeqCst) {
                let _ = self.cleanup_detached_checkout_locked(&top_level, &common_dir, &worktree_root, &cleanup_cancel).await;
            }
            let _ = self.delete_ref(&top_level, &base_ref, &cleanup_cancel).await;
            let bd = build_dir.clone();
            let _ = run_lane(self.store.lane(), &cleanup_cancel, move || {
                let _ = std::fs::remove_dir_all(bd);
                Ok(())
            })
            .await;
            return Err(err);
        }
        prepare
    }

    /// Returns `true` only when `worker`'s checkout is missing or nothing in it differs from what
    /// it was created with (HEAD, staged index, working tree, submodules, copied `.worktreeinclude`
    /// / `.env*` files, and linked includes). Non-cancellation errors conservatively return
    /// `Ok(false)` so close and startup never discard unverified edits.
    #[allow(clippy::disallowed_methods, reason = "the existence and copied-file checks run inside the maintenance-lane job")]
    pub(crate) async fn worker_is_unchanged(&self, worker: &IsolatedWorkerRecord, cancel: &CancellationToken) -> Result<bool, IsolationError> {
        let worktree_root = PathBuf::from(&worker.worktree_root);
        let probe = worktree_root.clone();
        let exists = run_lane(self.store.lane(), cancel, move || Ok(probe.exists())).await?;
        if !exists {
            return Ok(true);
        }
        let linked: Vec<&str> = worker.include_links.iter().map(|link| link.rel.as_str()).collect();
        let any_link_tracked = match self.check_copy_hidden_index_flags(&worktree_root, &linked, cancel).await {
            Ok(tracked) => tracked,
            Err(err) if err.reason == IsolationReason::Cancelled => return Err(err),
            Err(_) => return Ok(false),
        };
        let status = match self.inspect_worker_status(&worktree_root, cancel).await {
            Ok(status) => status,
            Err(err) if err.reason == IsolationReason::Cancelled => return Err(err),
            Err(_) => return Ok(false),
        };
        if status.dirty_submodules_or_unmerged {
            return Ok(false);
        }
        if let Some(ref oid) = status.head_oid
            && oid != &worker.baseline_head
        {
            return Ok(false);
        }
        let snap_status = SnapshotStatus { index_changed: status.index_changed, worktree_changed: status.worktree_changed || any_link_tracked };
        if !snap_status.index_changed && !snap_status.worktree_changed && worker.baseline_index != worker.baseline_tree {
            return Ok(false);
        }
        let current = match self.worktrees.checkout_snapshot_with_hints(&worktree_root, None, &linked, None, Some(snap_status), cancel).await {
            Ok(snap) => snap,
            Err(crate::error::ScmFailure::Cancelled) => {
                return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled"));
            }
            Err(_) => return Ok(false),
        };
        if current.head != worker.baseline_head || current.index != worker.baseline_index || current.tree != worker.baseline_tree {
            return Ok(false);
        }

        let wt_for_includes = worktree_root.clone();
        let expected_copies = worker.include_copies.clone();
        let links = worker.include_links.clone();
        run_lane(self.store.lane(), cancel, move || {
            for link in &links {
                if include::has_replaced_include_link(link) {
                    return Ok(false);
                }
            }
            match changed_include_copies(&wt_for_includes, &expected_copies) {
                Ok(changed) => Ok(changed.is_empty()),
                Err(_) => Ok(false),
            }
        })
        .await
    }

    /// Checks the worker copy's index for `skip-worktree` or `assume-unchanged` flags, which hide
    /// working-tree edits from `checkout_snapshot`. Returns `Ok(any_link_tracked)` indicating
    /// whether any entry in `links` is tracked in the index, or `Err` with the matching typed
    /// `IsolationReason` and affected paths so the copy is kept instead of misjudged unchanged.
    pub(crate) async fn check_copy_hidden_index_flags(&self, worktree_root: &Path, links: &[&str], cancel: &CancellationToken) -> Result<bool, IsolationError> {
        let out = self.worktrees.scm().git.outcome(cancel, worktree_root, &["ls-files", "-v", "-z"], &RunOptions::read()).await.map_err(map_scm_error)?;
        if !out.success() {
            return Err(IsolationError::new(IsolationReason::Internal, format!("git ls-files -v -z failed: {}", out.stderr_text().trim())));
        }
        let mut skip_worktree = Vec::new();
        let mut assume_unchanged = Vec::new();
        let mut any_link_tracked = false;
        for entry in out.stdout_text().split('\0') {
            if entry.is_empty() {
                continue;
            }
            let Some(tag) = entry.chars().next() else {
                continue;
            };
            let path = entry.get(2..).unwrap_or("");
            if !any_link_tracked && !links.is_empty() {
                any_link_tracked =
                    links.iter().any(|link| path == *link || (path.len() > link.len() && path.starts_with(link) && path.as_bytes()[link.len()] == b'/'));
            }
            if tag == 'S' || tag == 's' {
                skip_worktree.push(path.to_owned());
            } else if tag.is_alphabetic() && tag != tag.to_ascii_uppercase() {
                assume_unchanged.push(path.to_owned());
            }
        }
        if !skip_worktree.is_empty() {
            return Err(IsolationError::with_paths(
                IsolationReason::SkipWorktree,
                format!(
                    "isolated worker copy at {} has files marked skip-worktree whose edits git cannot snapshot (copy kept): {}",
                    worktree_root.display(),
                    skip_worktree.join(", ")
                ),
                skip_worktree,
            ));
        }
        if !assume_unchanged.is_empty() {
            return Err(IsolationError::with_paths(
                IsolationReason::AssumeUnchanged,
                format!(
                    "isolated worker copy at {} has files marked assume-unchanged whose edits git cannot snapshot (copy kept): {}",
                    worktree_root.display(),
                    assume_unchanged.join(", ")
                ),
                assume_unchanged,
            ));
        }
        Ok(any_link_tracked)
    }

    /// Returns human-readable descriptions of any work in `worker`'s copy that the patch cannot
    /// carry and that came from the user's side:
    /// - staged-only index versions differing from both `baseline_index` and `current_tree`
    /// - modified or deleted files that the copy step copied from Lead's ignored files
    ///   (`.worktreeinclude` / `.env*`)
    /// - recorded include links that are no longer the original link (e.g. replaced with a
    ///   standalone regular file by an editor's atomic save)
    pub(crate) async fn unrepresented_work(
        &self,
        worker: &IsolatedWorkerRecord,
        current_index: &str,
        current_tree: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, IsolationError> {
        let worktree_root = PathBuf::from(&worker.worktree_root);
        let mut items: Vec<String> = Vec::new();

        // 1. Staged-only versions: paths whose index entry changed since baseline AND differs from working tree.
        if current_index != worker.baseline_index && current_index != current_tree {
            let idx_changed = self.diff_tree_summary(&worktree_root, &worker.baseline_index, current_index, cancel).await?;
            if !idx_changed.touched_paths.is_empty() {
                let idx_vs_wt = self.diff_tree_summary(&worktree_root, current_index, current_tree, cancel).await?;
                let wt_diff_set: HashSet<&str> = idx_vs_wt.touched_paths.iter().map(String::as_str).collect();
                for path in idx_changed.touched_paths {
                    if wt_diff_set.contains(path.as_str()) {
                        items.push(format!("staged-only: {path}"));
                    }
                }
            }
        }

        // 2. Copied `.worktreeinclude` / `.env*` files that changed since creation.
        if !worker.include_copies.is_empty() {
            let wt = worktree_root.clone();
            let expected_copies = worker.include_copies.clone();
            let changed = run_lane(self.store.lane(), cancel, move || changed_include_copies(&wt, &expected_copies)).await?;
            for rel in changed {
                items.push(format!("copied include: {rel}"));
            }
        }

        // 3. Recorded include links that still exist on disk but are no longer the original link.
        if !worker.include_links.is_empty() {
            let links = worker.include_links.clone();
            let replaced = run_lane(self.store.lane(), cancel, move || {
                Ok(links.into_iter().filter(include::has_replaced_include_link).map(|link| link.rel).collect::<Vec<String>>())
            })
            .await?;
            for rel in replaced {
                items.push(format!("replaced include link: {rel}"));
            }
        }

        Ok(items)
    }

    pub(crate) async fn inspect_worker_status(&self, worktree_root: &Path, cancel: &CancellationToken) -> Result<WorkerStatus, IsolationError> {
        let out = self
            .worktrees
            .scm()
            .git
            .outcome(
                cancel,
                worktree_root,
                &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignore-submodules=none"],
                &RunOptions::default(),
            )
            .await
            .map_err(map_scm_error)?;
        if !out.success() {
            return Err(IsolationError::new(IsolationReason::Internal, format!("git status --porcelain=v2 failed: {}", out.stderr_text().trim())));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut head_oid = None;
        let mut dirty_submodules_or_unmerged = false;
        let mut index_changed = false;
        let mut worktree_changed = false;
        let mut parts = text.split('\0');
        while let Some(rec) = parts.next() {
            if rec.is_empty() {
                continue;
            }
            if let Some(oid) = rec.strip_prefix("# branch.oid ") {
                let trimmed = oid.trim();
                if !trimmed.is_empty() && trimmed != "(initial)" {
                    head_oid = Some(trimmed.to_owned());
                }
                continue;
            }
            if rec.starts_with("# ") {
                continue;
            }
            if rec.starts_with("? ") {
                worktree_changed = true;
                continue;
            }
            if rec.starts_with("u ") {
                dirty_submodules_or_unmerged = true;
                index_changed = true;
                worktree_changed = true;
                continue;
            }
            if rec.starts_with("1 ") || rec.starts_with("2 ") {
                if rec.starts_with("2 ") {
                    let _ = parts.next();
                }
                let mut cols = rec.split(' ');
                let _kind = cols.next();
                if let Some(xy) = cols.next() {
                    let mut chars = xy.chars();
                    if chars.next().is_some_and(|c| c != '.') {
                        index_changed = true;
                    }
                    if chars.next().is_some_and(|c| c != '.') {
                        worktree_changed = true;
                    }
                }
                if let Some(sub) = cols.next()
                    && sub.starts_with('S')
                    && sub != "S..."
                {
                    dirty_submodules_or_unmerged = true;
                }
            }
        }
        Ok(WorkerStatus { head_oid, dirty_submodules_or_unmerged, index_changed, worktree_changed })
    }

    /// Applies `.worktreeinclude` entries + untracked local `.env*` files and runs any planned
    /// frozen dependency installs for an isolated worker copy. An install that fails is named in `setup_failures` and what
    /// it left is undone, so `integrate` never takes it for the worker's changes.
    pub(crate) async fn prepare_checkout_environment(
        &self,
        lead_top_level: &Path,
        worktree_root: &Path,
        baseline: &Snap,
        build_dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<PreparedEnvironment, IsolationError> {
        let entries = self.worktrees.read_include_entries(lead_top_level, cancel).await.map_err(map_scm_error)?;
        let env_files = self.worktrees.untracked_env_files(lead_top_level, cancel).await.map_err(map_scm_error)?;
        let plan = self.worktrees.plan_includes(lead_top_level, &entries, env_files, cancel).await.map_err(map_scm_error)?;

        let mut prepared =
            PreparedEnvironment { include_links: Vec::new(), include_copy_roots: Vec::new(), include_copies: Vec::new(), setup_failures: Vec::new() };
        if !plan.items.is_empty() {
            let wt = worktree_root.to_path_buf();
            let plan_owned = plan.clone();
            prepared = run_lane(self.store.lane(), cancel, move || {
                let mut ledger: Vec<IncludeItem> = Vec::new();
                include::apply_includes(&plan_owned, &wt, &mut |item| {
                    match ledger.iter_mut().find(|known| known.rel == item.rel) {
                        Some(known) => *known = item.clone(),
                        None => ledger.push(item.clone()),
                    }
                    Ok(())
                })
                .map_err(map_scm_error)?;
                let mut include_links = Vec::new();
                let mut include_copy_roots = Vec::new();
                for item in ledger {
                    if item.status != "created" {
                        continue;
                    }
                    if item.mode == "link" {
                        include_links.push(item);
                    } else if item.mode == "copy" {
                        include_copy_roots.push(item.rel);
                    }
                }
                include_copy_roots.sort();
                include_copy_roots.dedup();
                let include_copies = fingerprint_copy_roots(&wt, &include_copy_roots)?;
                Ok(PreparedEnvironment { include_links, include_copy_roots, include_copies, setup_failures: Vec::new() })
            })
            .await?;
        }

        let shared: Vec<String> = prepared.include_links.iter().map(|i| i.rel.clone()).collect();
        let dep_plan = plan_dependency_setup(
            self.worktrees.scm(),
            cancel,
            PlanInput {
                worktree_dir: worktree_root.to_path_buf(),
                main_dir: Some(lead_top_level.to_path_buf()),
                shared: shared.clone(),
                reinstall: Vec::new(),
                path_var: None,
            },
        )
        .await;
        match dep_plan {
            Ok(plan) => {
                let links: Vec<&str> = shared.iter().map(String::as_str).collect();
                // The files the installs that completed so far leave: what a failed one is undone to.
                let mut completed = Ok(baseline.tree.clone());
                for (at, cmd) in plan.commands.iter().enumerate() {
                    if cancel.is_cancelled() {
                        return Err(IsolationError::new(IsolationReason::Cancelled, "cancelled while preparing dependencies"));
                    }
                    if let Some(failure) = self.run_setup_command(cmd, build_dir, cancel).await? {
                        let want = Snap { tree: completed.clone()?, ..baseline.clone() };
                        self.undo_failed_setup(worktree_root, &want, &links, cancel).await?;
                        prepared.setup_failures.push(failure);
                    } else if at + 1 < plan.commands.len() {
                        completed = self
                            .worktrees
                            .checkout_snapshot_with_hints(worktree_root, None, &links, None, None, cancel)
                            .await
                            .map(|snap| snap.tree)
                            .map_err(map_scm_error);
                    }
                }
            }
            Err(_) if cancel.is_cancelled() => {
                return Err(IsolationError::new(IsolationReason::Cancelled, "cancelled while planning dependency setup"));
            }
            Err(err) => prepared.setup_failures.push(format!("dependency setup could not be planned: {}", one_line_tail(&err.to_string()))),
        }

        Ok(prepared)
    }

    /// Puts the checkout's files and index back to `want` after a failed setup command. Ignored files and `links` stay.
    async fn undo_failed_setup(&self, worktree_root: &Path, want: &Snap, links: &[&str], cancel: &CancellationToken) -> Result<(), IsolationError> {
        let restored = |snap: &Snap| snap.index == want.index && snap.tree == want.tree;
        let left = self.worktrees.checkout_snapshot_with_hints(worktree_root, None, links, None, None, cancel).await.map_err(map_scm_error)?;
        if restored(&left) {
            return Ok(());
        }
        // The index takes the leftovers in first, so the restore removes the files the command added.
        self.worktrees.scm().git.run(cancel, worktree_root, &["read-tree", "--reset", &left.tree]).await.map_err(map_scm_error)?;
        self.worktrees.write_snapshot(worktree_root, want, None, true, cancel).await.map_err(map_scm_error)?;
        let now = self.worktrees.checkout_snapshot_with_hints(worktree_root, None, links, None, None, cancel).await.map_err(map_scm_error)?;
        if !restored(&now) {
            return Err(IsolationError::new(
                IsolationReason::Internal,
                format!("what a failed dependency setup left in {} could not be undone", worktree_root.display()),
            ));
        }
        Ok(())
    }

    /// Runs one setup command to its end; the line saying what failed, `None` when it completed.
    async fn run_setup_command(&self, cmd: &SetupCommand, build_dir: &Path, cancel: &CancellationToken) -> Result<Option<String>, IsolationError> {
        let Some(cwd) = AbsPath::new(&cmd.cwd) else {
            return Ok(Some(format!("dependency setup \"{}\" has non-absolute working directory: {}", cmd.label, cmd.cwd.display())));
        };
        let command = if cmd.file.is_empty() {
            CommandSpec::Shell { script: cmd.command.clone(), shell: None }
        } else {
            let (program, args) = spawn_form(&cmd.file, &cmd.args);
            CommandSpec::Argv { program, args }
        };
        let (set, remove) = setup_env(build_dir, cmd.env.as_deref());
        let handle = ProcessHandle(format!("iso-setup-{}-{}", std::process::id(), SETUP_HANDLE_SEQ.fetch_add(1, Ordering::Relaxed)));
        let request = SpawnRequest {
            handle: handle.clone(),
            command,
            cwd,
            env: EnvSpec { inherit: true, set, remove },
            pty: None,
            stdin_piped: false,
            output: OutputMode::Merged,
            owner: ProcessOwner::Internal,
            time_limit: None,
            no_child_processes: false,
        };
        let (_spawned, mut events) = match self.processes.spawn_subscribed_cancellable(request, cancel.clone()).await {
            Ok(res) => res,
            Err(_) if cancel.is_cancelled() => {
                return Err(IsolationError::new(IsolationReason::Cancelled, "cancelled while starting dependency setup"));
            }
            Err(err) => {
                return Ok(Some(format!("dependency setup \"{}\" (`{}`) failed to start: {}", cmd.label, cmd.command, one_line_tail(&err.to_string()))));
            }
        };
        let mut exit_status: Option<ExitStatus> = None;
        let mut output_buf: Vec<u8> = Vec::new();
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    let _ = self.processes.kill_tree(&handle).await;
                    return Err(IsolationError::new(IsolationReason::Cancelled, "cancelled while preparing dependencies"));
                }
                ev = events.next() => match ev {
                    Some(ProcessEvent::Output { bytes, .. }) => {
                        output_buf.extend_from_slice(&bytes);
                        let excess = output_buf.len().saturating_sub(MAX_SETUP_OUTPUT_BYTES);
                        output_buf.drain(..excess);
                    }
                    Some(ProcessEvent::Exited { exit, .. }) => {
                        exit_status = Some(exit.status);
                        break;
                    }
                    None => break,
                }
            }
        }
        match exit_status {
            Some(ExitStatus::Code(0)) => Ok(None),
            other => {
                let status_desc = match other {
                    Some(ExitStatus::Code(c)) => format!("exit code {c}"),
                    Some(ExitStatus::Signal(s)) => format!("signal {s}"),
                    None => "ended without an exit status".to_owned(),
                };
                let snippet = one_line_tail(&String::from_utf8_lossy(&output_buf));
                let detail = if snippet.is_empty() { String::new() } else { format!(": {snippet}") };
                Ok(Some(format!("dependency setup \"{}\" (`{}`) failed ({status_desc}){detail}", cmd.label, cmd.command)))
            }
        }
    }

    /// Removes an isolated worker checkout, its git worktree lock, its `base_ref`, its build
    /// directory, and its worker record.
    pub async fn remove_worker(&self, worker_id: &str, cancel: &CancellationToken) -> Result<(), IsolationError> {
        let Some(worker) = self.store.read_worker(worker_id, cancel).await? else {
            return Ok(());
        };
        let lead_top = PathBuf::from(&worker.lead_top_level);
        let common_dir = PathBuf::from(&worker.repo_common_dir);
        let worktree_root = PathBuf::from(&worker.worktree_root);
        if !worker.include_links.is_empty() {
            let links = worker.include_links.clone();
            let remaining = run_lane(self.store.lane(), cancel, move || Ok(include::remove_include_links(&links))).await?;
            if !remaining.is_empty() {
                return Err(IsolationError::new(
                    IsolationReason::Internal,
                    format!("refused to remove isolated checkout because include link(s) could not be unlinked: {}", remaining.join(", ")),
                ));
            }
        }
        let repo_cwd = if lead_top.exists() { lead_top.clone() } else { common_dir.clone() };
        if let Ok(repo) = self.worktrees.scm().open(&repo_cwd, cancel).await {
            let _lock = repo.lock_repository().await.map_err(map_scm_error)?;
            self.cleanup_detached_checkout_locked(&repo_cwd, &common_dir, &worktree_root, cancel).await?;
            let _ = self.delete_ref_in_git_dir(&common_dir, &worker.base_ref, cancel).await;
        } else {
            let root = worktree_root.clone();
            run_lane(self.store.lane(), cancel, move || {
                let stuck = unlink_reparse_points_under(&root);
                if !stuck.is_empty() {
                    let list: Vec<String> = stuck.iter().map(|p| p.display().to_string()).collect();
                    return Err(IsolationError::new(
                        IsolationReason::Internal,
                        format!("refused to remove isolated checkout because link(s) could not be unlinked: {}", list.join(", ")),
                    ));
                }
                if root.exists() {
                    std::fs::remove_dir_all(&root)
                        .map_err(|e| IsolationError::new(IsolationReason::Internal, format!("remove isolated checkout {}: {e}", root.display())))?;
                    if root.exists() {
                        return Err(IsolationError::new(
                            IsolationReason::Internal,
                            format!("isolated checkout still exists after removal: {}", root.display()),
                        ));
                    }
                }
                Ok(())
            })
            .await?;
            if common_dir.exists() {
                let _ = self.unlock_worktree_admin_for_path(&common_dir, &worktree_root, cancel).await;
                let _ = self.delete_ref_in_git_dir(&common_dir, &worker.base_ref, cancel).await;
                let git_dir = path_text(&common_dir);
                let _ = self.worktrees.scm().git.outcome(cancel, &common_dir, &["--git-dir", &git_dir, "worktree", "prune"], &RunOptions::default()).await;
            }
        }
        let build_dir = PathBuf::from(&worker.build_dir);
        let _ = run_lane(self.store.lane(), cancel, move || {
            let _ = std::fs::remove_dir_all(build_dir);
            Ok(())
        })
        .await;
        self.store.delete_worker(worker_id, cancel).await
    }

    /// Startup housekeeping: never writes Lead's destination tree and never deletes a copy holding
    /// work. Removes only persisted workers whose checkout directory is already missing or whose
    /// session is not live AND whose copy is proven unchanged from its baseline, plus orphaned
    /// build directories and unreferenced `refs/mixdog/isolated/*` refs.
    pub async fn recover_on_startup(&self, live_worker_ids: &HashSet<String>, cancel: &CancellationToken) -> Result<usize, IsolationError> {
        self.sweep_orphans(live_worker_ids, cancel).await
    }

    /// Sweeps only copies proven empty/missing, orphaned build directories, pruned git worktree
    /// admins, and unreferenced `refs/mixdog/isolated/*` refs. Never touches Lead's working tree
    /// and never deletes any copy that holds work.
    pub async fn sweep_orphans(&self, live_worker_ids: &HashSet<String>, cancel: &CancellationToken) -> Result<usize, IsolationError> {
        let mut cleaned = 0usize;
        let workers = self.store.list_workers_whole(cancel).await?;

        let mut discovered_common_dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for w in &workers {
            if !w.repo_common_dir.is_empty() {
                discovered_common_dirs.insert(PathBuf::from(&w.repo_common_dir));
            }
        }

        let mut surviving_worker_ids: HashSet<String> = HashSet::new();
        let mut live_base_refs: HashSet<String> = HashSet::new();
        for w in &workers {
            let wt_exists = Path::new(&w.worktree_root).exists();
            if !wt_exists {
                let _ = self.remove_worker(&w.id, cancel).await;
                cleaned += 1;
                continue;
            }
            if live_worker_ids.contains(&w.id) || !self.worker_is_unchanged(w, cancel).await? {
                surviving_worker_ids.insert(w.id.clone());
                live_base_refs.insert(w.base_ref.clone());
            } else {
                let _ = self.remove_worker(&w.id, cancel).await;
                cleaned += 1;
            }
        }

        // Read repo markers only to discover common_dirs for git worktree prune / ref cleanup;
        // never delete unrecorded checkout directories that could hold work.
        let checkouts_base = self.store.checkouts_base_dir();
        discovered_common_dirs.extend(run_lane(self.store.lane(), cancel, move || repo_markers(&checkouts_base)).await?);

        // Sweep orphan build directories (only build artifacts, never source copies).
        let builds_base = self.store.builds_base_dir();
        let keep_builds = surviving_worker_ids;
        let data = self.worktrees.data_dir().to_path_buf();
        let builds_removed = run_lane(self.store.lane(), cancel, move || remove_orphan_builds(&data, &builds_base, &keep_builds)).await?;
        cleaned += builds_removed;

        // Prune already-missing git worktree admin entries and delete unreferenced base refs.
        for common_dir in discovered_common_dirs {
            if !common_dir.exists() {
                continue;
            }
            let git_dir = path_text(&common_dir);
            let _ = self.worktrees.scm().git.outcome(cancel, &common_dir, &["--git-dir", &git_dir, "worktree", "prune"], &RunOptions::default()).await;

            let refs_out = self
                .worktrees
                .scm()
                .git
                .outcome(cancel, &common_dir, &["--git-dir", &git_dir, "for-each-ref", "--format=%(refname)", "refs/mixdog/isolated/"], &RunOptions::default())
                .await;
            if let Ok(out) = refs_out
                && out.success()
            {
                for refname in out.stdout_text().lines().map(str::trim).filter(|s| !s.is_empty()) {
                    if !live_base_refs.contains(refname) {
                        let _ = self.delete_ref_in_git_dir(&common_dir, refname, cancel).await;
                        cleaned += 1;
                    }
                }
            }
        }

        Ok(cleaned)
    }

    async fn unlock_worktree_admin_for_path(&self, common_dir: &Path, worktree_path: &Path, cancel: &CancellationToken) -> Result<(), IsolationError> {
        let admin_dir = common_dir.join("worktrees");
        let target_key = path_key(worktree_path);
        run_lane(self.store.lane(), cancel, move || {
            let entries = match std::fs::read_dir(&admin_dir) {
                Ok(entries) => entries,
                Err(_) => return Ok(()),
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                if let Some(wt) = worktree_root_from_admin_dir(&dir)
                    && path_key(&wt) == target_key
                {
                    let _ = std::fs::remove_file(dir.join("locked"));
                }
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn delete_ref_in_git_dir(&self, common_dir: &Path, reference: &str, cancel: &CancellationToken) -> Result<(), IsolationError> {
        if !common_dir.exists() || reference.is_empty() {
            return Ok(());
        }
        let git_dir = path_text(common_dir);
        let _ = self.worktrees.scm().git.outcome(cancel, common_dir, &["--git-dir", &git_dir, "update-ref", "-d", reference], &RunOptions::default()).await;
        Ok(())
    }

    pub(crate) async fn pin_tree_ref(
        &self,
        cwd: &Path,
        reference: &str,
        tree: &str,
        parents: &[&str],
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IsolationError> {
        let options = RunOptions { extra_env: COMMIT_ENV.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), ..RunOptions::default() };
        let mut args: Vec<String> = vec!["commit-tree".into(), tree.to_owned()];
        for parent in parents {
            args.push("-p".into());
            args.push((*parent).to_owned());
        }
        args.push("-m".into());
        args.push(message.to_owned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let commit = self.worktrees.scm().git.text(cancel, cwd, &refs, &options).await.map_err(map_scm_error)?.trim().to_owned();
        self.worktrees.scm().git.text(cancel, cwd, &["update-ref", "-m", message, reference, &commit], &RunOptions::default()).await.map_err(map_scm_error)?;
        Ok(commit)
    }

    pub(crate) async fn delete_ref(&self, cwd: &Path, reference: &str, cancel: &CancellationToken) -> Result<(), IsolationError> {
        let _ = self.worktrees.scm().git.outcome(cancel, cwd, &["update-ref", "-d", reference], &RunOptions::default()).await;
        Ok(())
    }

    pub(crate) async fn cleanup_detached_checkout_locked(
        &self,
        repo_cwd: &Path,
        common_dir: &Path,
        worktree_path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), IsolationError> {
        let unlink_root = worktree_path.to_path_buf();
        let stuck = run_lane(self.store.lane(), cancel, move || Ok(unlink_reparse_points_under(&unlink_root))).await?;
        if !stuck.is_empty() {
            let list: Vec<String> = stuck.iter().map(|p| p.display().to_string()).collect();
            return Err(IsolationError::new(
                IsolationReason::Internal,
                format!("refused to remove detached checkout because link(s) could not be unlinked: {}", list.join(", ")),
            ));
        }
        let target = path_text(worktree_path);
        let git_rm = self.worktrees.scm().git.outcome(cancel, repo_cwd, &["worktree", "remove", "--force", "--force", &target], &RunOptions::default()).await;
        let git_removed = matches!(&git_rm, Ok(out) if out.success());
        if !git_removed {
            // Unlock before directory removal so a failed remove_dir_all (e.g. open file handle
            // on Windows) still leaves the worktree admin entry unlocked.
            let _ = self.unlock_worktree_admin_for_path(common_dir, worktree_path, cancel).await;
        }
        let path = worktree_path.to_path_buf();
        run_lane(self.store.lane(), cancel, move || {
            if path.exists() {
                std::fs::remove_dir_all(&path).map_err(|e| {
                    let git_detail = match &git_rm {
                        Ok(out) if !out.success() && !out.stderr_text().trim().is_empty() => format!(" (git: {})", out.stderr_text().trim()),
                        Err(err) => format!(" (git: {err})"),
                        _ => String::new(),
                    };
                    IsolationError::new(IsolationReason::Internal, format!("failed to remove isolated checkout {}: {e}{git_detail}", path.display()))
                })?;
                if path.exists() {
                    return Err(IsolationError::new(IsolationReason::Internal, format!("isolated checkout still exists after removal: {}", path.display())));
                }
            }
            Ok(())
        })
        .await?;
        if !git_removed {
            let _ = self.worktrees.scm().git.outcome(cancel, repo_cwd, &["worktree", "prune"], &RunOptions::default()).await;
        }
        Ok(())
    }

    pub(crate) async fn diff_tree_summary(
        &self,
        cwd: &Path,
        baseline_tree: &str,
        result_tree: &str,
        cancel: &CancellationToken,
    ) -> Result<DiffSummary, IsolationError> {
        if baseline_tree == result_tree {
            return Ok(DiffSummary { ops: Vec::new(), touched_paths: Vec::new(), exec_mode_changes: Vec::new(), submodule_changes: Vec::new() });
        }
        let out = self
            .worktrees
            .scm()
            .git
            .outcome(cancel, cwd, &["diff-tree", "-r", "-z", "-M", "--raw", "--no-abbrev", baseline_tree, result_tree], &RunOptions::default())
            .await
            .map_err(map_scm_error)?;
        if !out.success() {
            return Err(IsolationError::new(IsolationReason::Internal, format!("git diff-tree failed: {}", out.stderr_text().trim())));
        }
        parse_diff_tree_summary_z(&out.stdout)
    }

    pub(crate) async fn diff_tree_patch(
        &self,
        cwd: &Path,
        baseline_tree: &str,
        result_tree: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, IsolationError> {
        if baseline_tree == result_tree {
            return Ok(Vec::new());
        }
        let out = self
            .worktrees
            .scm()
            .git
            .outcome(
                cancel,
                cwd,
                &["diff-tree", "-p", "-r", "--binary", "--full-index", "-M", "--no-ext-diff", baseline_tree, result_tree],
                &RunOptions::default(),
            )
            .await
            .map_err(map_scm_error)?;
        if !out.success() {
            return Err(IsolationError::new(IsolationReason::Internal, format!("git diff-tree -p failed: {}", out.stderr_text().trim())));
        }
        Ok(out.stdout)
    }
}

/// Parses `git diff-tree -r -z -M --raw --no-abbrev`:
/// `:oldmode newmode oldoid newoid status\0path[\0newpath]\0`
fn parse_diff_tree_summary_z(raw: &[u8]) -> Result<DiffSummary, IsolationError> {
    let text = String::from_utf8_lossy(raw);
    let mut parts = text.split('\0');
    let mut ops = Vec::new();
    let mut touched = BTreeSet::new();
    let mut exec_changes = BTreeSet::new();
    let mut submodule_changes = BTreeSet::new();
    while let Some(meta) = parts.next() {
        if meta.is_empty() {
            continue;
        }
        let header = meta.strip_prefix(':').ok_or_else(|| IsolationError::new(IsolationReason::Internal, format!("unexpected diff-tree record: {meta}")))?;
        let cols: Vec<&str> = header.split(' ').collect();
        if cols.len() < 5 {
            return Err(IsolationError::new(IsolationReason::Internal, format!("malformed diff-tree header: {meta}")));
        }
        let old_mode = cols[0];
        let new_mode = cols[1];
        let status = cols[4];
        let first_path = parts.next().ok_or_else(|| IsolationError::new(IsolationReason::Internal, "truncated diff-tree path"))?.to_owned();
        let status_char = status.chars().next().unwrap_or('?');
        let (old_path, new_path) = match status_char {
            'A' | 'D' | 'M' | 'T' => {
                touched.insert(first_path.clone());
                (first_path.clone(), first_path)
            }
            'R' | 'C' => {
                let new_path = parts.next().ok_or_else(|| IsolationError::new(IsolationReason::Internal, "truncated diff-tree rename/copy path"))?.to_owned();
                if status_char == 'R' {
                    touched.insert(first_path.clone());
                }
                touched.insert(new_path.clone());
                (first_path, new_path)
            }
            other => {
                return Err(IsolationError::new(IsolationReason::Internal, format!("unsupported diff-tree status '{other}' for {first_path}")));
            }
        };
        if old_mode == "160000" || new_mode == "160000" {
            submodule_changes.insert(new_path.clone());
            if old_path != new_path {
                submodule_changes.insert(old_path.clone());
            }
        } else if status_char != 'D' {
            let changes_exec = if old_mode == "000000" { new_mode == "100755" } else { old_mode != new_mode && (old_mode == "100755" || new_mode == "100755") };
            if changes_exec {
                exec_changes.insert(new_path.clone());
            }
        }
        ops.push(DiffOp { status: status_char, old_mode: old_mode.to_owned(), new_mode: new_mode.to_owned(), old_path, new_path });
    }
    Ok(DiffSummary {
        ops,
        touched_paths: touched.into_iter().collect(),
        exec_mode_changes: exec_changes.into_iter().collect(),
        submodule_changes: submodule_changes.into_iter().collect(),
    })
}

/// The end of `text` on one line, at most [`SETUP_FAILURE_TAIL_CHARS`] characters.
fn one_line_tail(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).collect();
    let excess = line.chars().count().saturating_sub(SETUP_FAILURE_TAIL_CHARS);
    if excess == 0 { line } else { format!("…{}", line.chars().skip(excess).collect::<String>()) }
}

/// The common dirs the `.repo-common-dir` markers under `checkouts_base` name.
fn repo_markers(checkouts_base: &Path) -> Result<Vec<PathBuf>, IsolationError> {
    let mut markers = Vec::new();
    let repo_dirs = match std::fs::read_dir(checkouts_base) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(markers),
        Err(e) => return Err(IsolationError::new(IsolationReason::Internal, e.to_string())),
    };
    for repo_entry in repo_dirs.flatten() {
        let repo_dir = repo_entry.path();
        if !repo_dir.is_dir() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(repo_dir.join(".repo-common-dir")) else { continue };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            markers.push(PathBuf::from(trimmed));
        }
    }
    Ok(markers)
}

/// Removes every build directory under `builds_base` of the data folder `data` no worker in `keep` owns; returns how many.
/// Nothing is listed through a link.
fn remove_orphan_builds(data: &Path, builds_base: &Path, keep: &HashSet<String>) -> Result<usize, IsolationError> {
    if mixdog_statefile::link_below(&mixdog_fsio::Unlaned, data, builds_base).is_some() {
        return Ok(0);
    }
    let entries = match std::fs::read_dir(builds_base) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(IsolationError::new(IsolationReason::Internal, e.to_string())),
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        // No worker is recorded for it, so none works there, and a build is made again.
        let last = mixdog_statefile::Last { unused: true, unchanged: true, allowed: true };
        let root = mixdog_statefile::kind_root(data, builds_base);
        if !keep.contains(&*entry.file_name().to_string_lossy()) && mixdog_statefile::last_check(&mixdog_fsio::Unlaned, &root, &entry.path(), last).is_ok() {
            let _ = std::fs::remove_dir_all(entry.path());
            count += 1;
        }
    }
    Ok(count)
}

/// The environment of a dependency setup: package-manager caches pinned to `build_dir` (on Windows with an isolated
/// profile `SHGetFolderPathW` fails and platformdirs falls back to `./pip/Cache` inside the copy), then `overrides`.
fn setup_env(build_dir: &Path, overrides: Option<&[(String, Option<String>)]>) -> (Vec<(String, String)>, Vec<String>) {
    let mut set: Vec<(String, String)> = vec![
        ("CARGO_TARGET_DIR".into(), path_text(&build_dir.join("cargo-target"))),
        ("MIXDOG_ISOLATION_BUILD_DIR".into(), path_text(build_dir)),
        ("GOCACHE".into(), path_text(&build_dir.join("go-cache"))),
        ("PIP_CACHE_DIR".into(), path_text(&build_dir.join("pip-cache"))),
        ("UV_CACHE_DIR".into(), path_text(&build_dir.join("uv-cache"))),
        ("POETRY_CACHE_DIR".into(), path_text(&build_dir.join("poetry-cache"))),
        ("PIPENV_CACHE_DIR".into(), path_text(&build_dir.join("pipenv-cache"))),
        ("npm_config_cache".into(), path_text(&build_dir.join("npm-cache"))),
    ];
    let mut remove = child_env_removed();
    for (name, value) in overrides.into_iter().flatten() {
        set.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        remove.retain(|k| !k.eq_ignore_ascii_case(name));
        match value {
            Some(v) => set.push((name.clone(), v.clone())),
            None => remove.push(name.clone()),
        }
    }
    (set, remove)
}

fn worktree_root_from_admin_dir(admin_dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(admin_dir.join("gitdir")).ok()?;
    let dot_git = PathBuf::from(text.trim());
    dot_git.parent().map(Path::to_path_buf)
}

/// Removes symlinks and Windows directory junctions inside a disposable checkout before
/// `git worktree remove` runs so removal never traverses linked folders into Lead's checkout.
/// Returns any link paths that could not be unlinked; callers must abort checkout deletion when
/// this list is non-empty.
pub(crate) fn unlink_reparse_points_under(root: &Path) -> Vec<PathBuf> {
    let mut stuck = Vec::new();
    let Ok(root_meta) = std::fs::symlink_metadata(root) else { return stuck };
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() || include::is_junction(&root_meta) {
        return stuck;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() || include::is_junction(&meta) {
                if std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path)).is_err() {
                    stuck.push(path);
                }
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    stuck
}

fn fingerprint_copy_roots(worktree_root: &Path, copy_roots: &[String]) -> Result<Vec<CopiedFileFingerprint>, IsolationError> {
    let mut out = Vec::new();
    for rel in copy_roots {
        let path = join_repo_rel(worktree_root, rel);
        fingerprint_copied_path(&path, rel, &mut out)?;
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel).then_with(|| a.is_symlink.cmp(&b.is_symlink)));
    out.dedup();
    Ok(out)
}

fn fingerprint_copied_path(path: &Path, rel: &str, out: &mut Vec<CopiedFileFingerprint>) -> Result<(), IsolationError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(IsolationError::new(IsolationReason::Internal, format!("lstat {}: {e}", path.display()))),
    };
    if meta.file_type().is_symlink() || include::is_junction(&meta) {
        let target = std::fs::read_link(path).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("readlink {}: {e}", path.display())))?;
        out.push(CopiedFileFingerprint { rel: rel.to_owned(), sha256: sha256_hex(target.to_string_lossy().as_bytes()), is_symlink: true, len: None });
    } else if meta.is_dir() {
        out.push(CopiedFileFingerprint { rel: format!("{rel}/"), sha256: String::new(), is_symlink: false, len: None });
        let entries = std::fs::read_dir(path).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("readdir {}: {e}", path.display())))?;
        for entry in entries {
            let entry = entry.map_err(|e| IsolationError::new(IsolationReason::Internal, format!("readdir {}: {e}", path.display())))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            fingerprint_copied_path(&entry.path(), &child_rel, out)?;
        }
    } else {
        let bytes = std::fs::read(path).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("read {}: {e}", path.display())))?;
        out.push(CopiedFileFingerprint { rel: rel.to_owned(), sha256: sha256_hex(&bytes), is_symlink: false, len: Some(bytes.len() as u64) });
    }
    Ok(())
}

/// Compares only the recorded files/symlinks copied from Lead's ignored files
/// (`.worktreeinclude` / `.env*`), checking existence, file type, and byte length before reading
/// and hashing file contents. New ignored entries absent from the manifest are never inspected.
fn changed_include_copies(worktree_root: &Path, baseline: &[CopiedFileFingerprint]) -> Result<Vec<String>, IsolationError> {
    let mut changed: BTreeSet<String> = BTreeSet::new();
    for expected in baseline {
        if expected.rel.ends_with('/') && !expected.is_symlink {
            let dir_rel = expected.rel.trim_end_matches('/');
            let path = join_repo_rel(worktree_root, dir_rel);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && !include::is_junction(&meta) => {}
                Ok(_) => {
                    changed.insert(dir_rel.to_owned());
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                    changed.insert(dir_rel.to_owned());
                }
                Err(e) => return Err(IsolationError::new(IsolationReason::Internal, format!("lstat {}: {e}", path.display()))),
            }
            continue;
        }
        let path = join_repo_rel(worktree_root, &expected.rel);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                changed.insert(expected.rel.clone());
                continue;
            }
            Err(e) => return Err(IsolationError::new(IsolationReason::Internal, format!("lstat {}: {e}", path.display()))),
        };
        if expected.is_symlink {
            if !meta.file_type().is_symlink() && !include::is_junction(&meta) {
                changed.insert(expected.rel.clone());
                continue;
            }
            let target = std::fs::read_link(&path).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("readlink {}: {e}", path.display())))?;
            if sha256_hex(target.to_string_lossy().as_bytes()) != expected.sha256 {
                changed.insert(expected.rel.clone());
            }
        } else {
            if !meta.is_file() || meta.file_type().is_symlink() || include::is_junction(&meta) {
                changed.insert(expected.rel.clone());
                continue;
            }
            if expected.len.is_some_and(|exp_len| meta.len() != exp_len) {
                changed.insert(expected.rel.clone());
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|e| IsolationError::new(IsolationReason::Internal, format!("read {}: {e}", path.display())))?;
            if sha256_hex(&bytes) != expected.sha256 {
                changed.insert(expected.rel.clone());
            }
        }
    }
    Ok(changed.into_iter().collect())
}
