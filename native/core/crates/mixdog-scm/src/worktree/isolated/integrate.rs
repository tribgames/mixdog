//! Lead-only single-patch integration for an isolated worker copy.
//!
//! Computes one patch (`copy baseline -> copy's current effective tree`), preflights destination
//! path-type and ancestor collisions alongside `git apply --check`, applies the patch unstaged and
//! uncommitted directly via `git apply`, verifies added/deleted existence on disk, and removes the
//! copy only when no copied include, replaced include link, or staged-only work remains.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking fs ops run on the maintenance lane")]

use std::collections::BTreeSet;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::Ordering;

use mixdog_core_api::turn_review::MAX_TRACKED_CONTENT_BYTES;
use mixdog_core_api::turn_review::PATCH_EDIT_MAX_BYTES;
use mixdog_core_api::turn_review::file_mode_from_permissions;
use tokio_util::sync::CancellationToken;

use crate::git::RunOptions;
use crate::locks::path_key;
use crate::worktree::carry::SnapshotStatus;
use crate::worktree::include;

use super::IntegrateResult;
use super::IntegrateWorkerRequest;
use super::IntegratedContent;
use super::IntegratedFileChange;
use super::IsolatedWorkers;
use super::IsolationError;
use super::IsolationReason;
use super::map_scm_error;
use super::snapshot::DiffOp;
use super::snapshot::join_repo_rel;
use super::store::run_lane;

fn same_fs_path(a: &str, b: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn fs_path_key(rel: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) { rel.to_lowercase() } else { rel.to_owned() }
}

impl IsolatedWorkers {
    async fn destination_fs_config(&self, dest_root: &Path, cancel: &CancellationToken) -> Result<(bool, bool), IsolationError> {
        let read = RunOptions::read();
        let out = self
            .worktrees
            .scm()
            .git
            .outcome(cancel, dest_root, &["config", "--type=bool", "--null", "--get-regexp", r"^core\.(filemode|symlinks)$"], &read)
            .await
            .map_err(map_scm_error)?;
        if out.success() {
            let mut file_mode = cfg!(unix);
            let mut symlinks = cfg!(unix);
            for record in out.stdout_text().split('\0') {
                if let Some((key, val)) = record.split_once('\n') {
                    let enabled = val.trim().eq_ignore_ascii_case("true");
                    if key.eq_ignore_ascii_case("core.filemode") {
                        file_mode = enabled;
                    } else if key.eq_ignore_ascii_case("core.symlinks") {
                        symlinks = enabled;
                    }
                }
            }
            return Ok((file_mode, symlinks));
        }
        if out.code == Some(1) {
            return Ok((cfg!(unix), cfg!(unix)));
        }
        let fm_out =
            self.worktrees.scm().git.outcome(cancel, dest_root, &["config", "--type=bool", "--get", "core.fileMode"], &read).await.map_err(map_scm_error)?;
        let sl_out =
            self.worktrees.scm().git.outcome(cancel, dest_root, &["config", "--type=bool", "--get", "core.symlinks"], &read).await.map_err(map_scm_error)?;
        let file_mode = if fm_out.success() { fm_out.stdout_text().trim().eq_ignore_ascii_case("true") } else { cfg!(unix) };
        let symlinks = if sl_out.success() { sl_out.stdout_text().trim().eq_ignore_ascii_case("true") } else { cfg!(unix) };
        Ok((file_mode, symlinks))
    }

    /// Checks and applies one worker's whole patch (`baseline_tree -> copy's current effective
    /// tree`) unstaged and uncommitted to Lead's working tree, then removes the copy if nothing in
    /// the copy remains unrepresented.
    ///
    /// - Never runs 3-way or hunk merge, candidate checkouts, check commands, or journals.
    /// - On any preflight or check mismatch: writes nothing, keeps the copy, and returns
    ///   `PatchMismatch` with the affected paths and kept copy path.
    /// - On an interrupted or failed apply: never rolls back or repairs; keeps the copy and
    ///   returns `ApplyFailed`.
    pub async fn integrate_worker(&self, request: IntegrateWorkerRequest, cancel: &CancellationToken) -> Result<IntegrateResult, IsolationError> {
        self.integrate_worker_with_capture_budget(request, MAX_TRACKED_CONTENT_BYTES, cancel).await
    }

    /// Like [`integrate_worker`](Self::integrate_worker), bounding in-memory snapshot capture to
    /// `max_capture_bytes` (clamped to [`MAX_TRACKED_CONTENT_BYTES`]). Any path whose snapshot
    /// does not fit is omitted from `applied_changes` so seal-time recovery handles it without
    /// invalidating the session's turn tracker.
    pub async fn integrate_worker_with_capture_budget(
        &self,
        request: IntegrateWorkerRequest,
        max_capture_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<IntegrateResult, IsolationError> {
        if request.worker_id.trim().is_empty() {
            return Err(IsolationError::new(IsolationReason::InvalidRequest, "integrate requires a worker id"));
        }

        let _after_startup_sweep = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled")),
            guard = self.creation.acquire() => guard.expect("creation semaphore is never closed"),
        };

        let worker = self
            .store
            .read_worker(&request.worker_id, cancel)
            .await?
            .ok_or_else(|| IsolationError::new(IsolationReason::WorkerNotFound, format!("isolated worker \"{}\" not found", request.worker_id)))?;

        if let Some(owner) = &request.owner_session_id
            && !owner.is_empty()
            && !worker.owner_session_id.is_empty()
            && worker.owner_session_id != *owner
        {
            return Err(IsolationError::new(IsolationReason::DestinationMismatch, format!("isolated worker \"{}\" belongs to another session", worker.id)));
        }

        let facts = self.worktrees.inspect_repo(&request.lead_cwd, cancel).await.map_err(map_scm_error)?;
        if path_key(&facts.top_level) != path_key(Path::new(&worker.lead_top_level))
            || path_key(&facts.common_dir) != path_key(Path::new(&worker.repo_common_dir))
        {
            return Err(IsolationError::new(
                IsolationReason::DestinationMismatch,
                format!("isolated worker \"{}\" targets a different checkout ({})", worker.id, worker.lead_top_level),
            ));
        }

        let worktree_root = PathBuf::from(&worker.worktree_root);
        let probe = worktree_root.clone();
        let exists = run_lane(self.store.lane(), cancel, move || Ok(probe.exists())).await?;
        if !exists {
            return Err(IsolationError::new(
                IsolationReason::WorkerNotFound,
                format!("isolated worker \"{}\" checkout directory is missing ({})", worker.id, worker.worktree_root),
            ));
        }

        let gate = self.destination_gate(&facts.top_level);
        #[cfg(test)]
        {
            gate.waiters.fetch_add(1, Ordering::SeqCst);
            gate.waiter_entered.notify_waiters();
        }
        let _dest_guard = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(IsolationError::new(IsolationReason::Cancelled, "operation was cancelled")),
            guard = gate.lock.acquire() => guard.expect("destination gate semaphore is never closed"),
        };

        let status = self.inspect_worker_status(&worktree_root, cancel).await?;
        if status.dirty_submodules_or_unmerged {
            return Err(IsolationError::new(
                IsolationReason::DirtySubmodules,
                format!("isolated worker copy at {} has dirty submodules or unmerged paths; resolve them before integrating", worker.worktree_root),
            ));
        }

        let links: Vec<&str> = worker.include_links.iter().map(|link| link.rel.as_str()).collect();
        let any_link_tracked = self.check_copy_hidden_index_flags(&worktree_root, &links, cancel).await?;

        let snap_status = SnapshotStatus { index_changed: status.index_changed, worktree_changed: status.worktree_changed || any_link_tracked };
        let current =
            self.worktrees.checkout_snapshot_with_hints(&worktree_root, None, &links, None, Some(snap_status), cancel).await.map_err(map_scm_error)?;
        let summary = self.diff_tree_summary(&worktree_root, &worker.baseline_tree, &current.tree, cancel).await?;
        let unrepresented = self.unrepresented_work(&worker, &current.index, &current.tree, cancel).await?;

        if summary.touched_paths.is_empty() {
            return self.finalize_integrate(&worker, Vec::new(), Vec::new(), Vec::new(), &unrepresented).await;
        }

        if !summary.submodule_changes.is_empty() {
            return Err(IsolationError::with_paths(
                IsolationReason::UnsupportedSubmoduleChange,
                format!(
                    "cannot apply submodule pointer changes unstaged to Lead's working tree (copy kept at {}): {}",
                    worker.worktree_root,
                    summary.submodule_changes.join(", ")
                ),
                summary.submodule_changes,
            ));
        }

        let needs_file_mode = !summary.exec_mode_changes.is_empty();
        let needs_symlinks = summary.ops.iter().any(|op| op.status == 'T' || op.old_mode == "120000" || op.new_mode == "120000");
        let (file_mode_supported, symlinks_enabled) =
            if needs_file_mode || needs_symlinks { self.destination_fs_config(&facts.top_level, cancel).await? } else { (cfg!(unix), cfg!(unix)) };
        if needs_file_mode && !file_mode_supported {
            return Err(IsolationError::with_paths(
                IsolationReason::UnsupportedModeChange,
                format!(
                    "cannot apply executable mode change on a checkout with core.fileMode=false without modifying Lead's git index (copy kept at {}): {}",
                    worker.worktree_root,
                    summary.exec_mode_changes.join(", ")
                ),
                summary.exec_mode_changes,
            ));
        }

        let patch_bytes = self.diff_tree_patch(&worktree_root, &worker.baseline_tree, &current.tree, cancel).await?;
        if patch_bytes.is_empty() {
            return self.finalize_integrate(&worker, Vec::new(), Vec::new(), Vec::new(), &unrepresented).await;
        }

        // Collect both knowable destination filesystem collisions (e.g. non-empty directory where
        // patch adds a file, non-directory ancestor, missing/wrong-type target) and read-only
        // `git apply --check` mismatches so a refusal names every affected path together.
        let (mut affected, mut details) = {
            let dest = facts.top_level.clone();
            let ops = summary.ops.clone();
            run_lane(self.store.lane(), cancel, move || Ok(preflight_destination_ops(&dest, &ops, symlinks_enabled))).await?
        };

        let check_opts = RunOptions { input: Some(patch_bytes.clone()), ..RunOptions::default() };
        let check_out = self
            .worktrees
            .scm()
            .git
            .outcome(cancel, &facts.top_level, &["apply", "--check", "--whitespace=nowarn"], &check_opts)
            .await
            .map_err(map_scm_error)?;
        if !check_out.success() {
            let stderr = check_out.stderr_text().trim().to_owned();
            for path in extract_apply_error_paths(&stderr, &summary.touched_paths) {
                affected.insert(path);
            }
            details.push(if stderr.is_empty() { "git apply --check failed".to_owned() } else { stderr });
        }
        if !affected.is_empty() || !check_out.success() {
            return Err(IsolationError::with_paths(
                IsolationReason::PatchMismatch,
                format!("patch does not apply cleanly to Lead's working tree (nothing written; copy kept at {}): {}", worker.worktree_root, details.join("; ")),
                affected.into_iter().collect(),
            ));
        }

        if cancel.is_cancelled() {
            return Err(IsolationError::new(IsolationReason::Cancelled, "integration cancelled before patch apply"));
        }

        let capture_budget = max_capture_bytes.min(MAX_TRACKED_CONTENT_BYTES);
        let (before_ops, remaining_budget) = {
            let dest = facts.top_level.clone();
            let ops = summary.ops.clone();
            run_lane(self.store.lane(), cancel, move || Ok(capture_before_ops(&dest, &ops, capture_budget))).await?
        };

        // Once destination apply starts, run to completion and report the true outcome without
        // aborting mid-write or attempting rollback.
        let uncancelled = CancellationToken::new();
        let apply_opts = RunOptions { input: Some(patch_bytes), ..RunOptions::default() };
        let apply_out =
            self.worktrees.scm().git.outcome(&uncancelled, &facts.top_level, &["apply", "--whitespace=nowarn"], &apply_opts).await.map_err(map_scm_error)?;
        if !apply_out.success() {
            let stderr = apply_out.stderr_text().trim().to_owned();
            let affected = extract_apply_error_paths(&stderr, &summary.touched_paths);
            let detail = if stderr.is_empty() { "git apply failed".to_owned() } else { stderr };
            let (partial_changes, partial_abs_paths) = {
                let dest = facts.top_level.clone();
                run_lane(self.store.lane(), &uncancelled, move || Ok(capture_partial_after_ops(&dest, before_ops, remaining_budget, symlinks_enabled)))
                    .await
                    .unwrap_or_default()
            };
            return Err(IsolationError::with_partial(
                IsolationReason::ApplyFailed,
                format!("patch apply was interrupted (no rollback attempted; inspect Lead's working tree; copy kept at {}): {detail}", worker.worktree_root),
                affected,
                partial_changes,
                partial_abs_paths,
            ));
        }

        #[cfg(test)]
        if let Some(hook) = self.after_apply_hook.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
            hook(&facts.top_level);
        }

        // Confirm added/written paths exist and deleted paths are gone before reporting applied,
        // and capture the exact post-apply file states for turn-review recording.
        let applied_changes = {
            let dest = facts.top_level.clone();
            let ops = summary.ops.clone();
            let wt_str = worker.worktree_root.clone();
            run_lane(self.store.lane(), &uncancelled, move || match verify_apply_existence(&dest, &ops, &wt_str) {
                Ok(()) => Ok(capture_after_ops(&dest, before_ops, remaining_budget)),
                Err(mut err) => {
                    let (partial_changes, partial_abs_paths) = capture_partial_after_ops(&dest, before_ops, remaining_budget, symlinks_enabled);
                    err.partial_changes = partial_changes;
                    err.partial_abs_paths = partial_abs_paths;
                    Err(err)
                }
            })
            .await?
        };
        let applied_abs_paths: Vec<PathBuf> = summary.touched_paths.iter().map(|rel| join_repo_rel(&facts.top_level, rel)).collect();

        self.finalize_integrate(&worker, summary.touched_paths, applied_changes, applied_abs_paths, &unrepresented).await
    }

    async fn finalize_integrate(
        &self,
        worker: &super::IsolatedWorkerRecord,
        touched_paths: Vec<String>,
        applied_changes: Vec<IntegratedFileChange>,
        applied_abs_paths: Vec<PathBuf>,
        unrepresented: &[String],
    ) -> Result<IntegrateResult, IsolationError> {
        let (copy_removed, note) = if !unrepresented.is_empty() {
            (false, Some(format!("kept copy at {}: unrepresented work remains ({})", worker.worktree_root, unrepresented.join("; "))))
        } else {
            self.finish_remove_worker(&worker.id, &worker.worktree_root).await
        };
        Ok(IntegrateResult {
            worker_id: worker.id.clone(),
            worker_tag: worker.worker_tag.clone(),
            worker_session_id: worker.worker_session_id.clone(),
            copy_removed,
            touched_paths,
            note,
            applied_changes,
            applied_abs_paths,
        })
    }

    async fn finish_remove_worker(&self, worker_id: &str, worktree_root: &str) -> (bool, Option<String>) {
        match self.remove_worker(worker_id, &CancellationToken::new()).await {
            Ok(()) => (true, None),
            Err(err) => (false, Some(format!("patch applied cleanly, but removing copy {worktree_root} failed: {}", err.message))),
        }
    }
}

fn preflight_destination_ops(dest_root: &Path, ops: &[DiffOp], symlinks_enabled: bool) -> (BTreeSet<String>, Vec<String>) {
    let mut removed_keys: HashSet<String> = HashSet::new();
    for op in ops {
        if op.status == 'D' || (op.status == 'R' && !same_fs_path(&op.old_path, &op.new_path)) {
            removed_keys.insert(fs_path_key(&op.old_path));
        }
    }

    let mut bad_paths: BTreeSet<String> = BTreeSet::new();
    let mut reasons: Vec<String> = Vec::new();

    for op in ops {
        let writes_target = matches!(op.status, 'A' | 'M' | 'T' | 'R' | 'C');
        if writes_target {
            let parts: Vec<&str> = op.new_path.split('/').filter(|s| !s.is_empty()).collect();
            let mut cur = dest_root.to_path_buf();
            let mut rel_acc = String::new();
            for &part in parts.iter().take(parts.len().saturating_sub(1)) {
                cur.push(part);
                if !rel_acc.is_empty() {
                    rel_acc.push('/');
                }
                rel_acc.push_str(part);
                if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                    if meta.file_type().is_symlink() || include::is_junction(&meta) {
                        bad_paths.insert(op.new_path.clone());
                        reasons.push(format!("{}: ancestor {rel_acc} is a link", op.new_path));
                        break;
                    }
                    if !meta.is_dir() && !removed_keys.contains(&fs_path_key(&rel_acc)) {
                        bad_paths.insert(op.new_path.clone());
                        reasons.push(format!("{}: ancestor {rel_acc} is not a directory", op.new_path));
                        break;
                    }
                }
            }
        }

        let creates_new = op.status == 'A' || op.status == 'C' || (op.status == 'R' && !same_fs_path(&op.old_path, &op.new_path));
        if creates_new {
            let target = join_repo_rel(dest_root, &op.new_path);
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                if meta.is_dir() || include::is_junction(&meta) {
                    bad_paths.insert(op.new_path.clone());
                    reasons.push(format!("{}: directory already exists at target path", op.new_path));
                } else if !removed_keys.contains(&fs_path_key(&op.new_path)) {
                    bad_paths.insert(op.new_path.clone());
                    reasons.push(format!("{}: file already exists at target path", op.new_path));
                }
            }
        }

        if matches!(op.status, 'M' | 'T' | 'D' | 'R') {
            if let Some(link_rel) = first_link_ancestor(dest_root, &op.old_path) {
                if !writes_target || !same_fs_path(&op.old_path, &op.new_path) {
                    bad_paths.insert(op.old_path.clone());
                    reasons.push(format!("{}: ancestor {link_rel} is a link", op.old_path));
                }
                continue;
            }
            let source = join_repo_rel(dest_root, &op.old_path);
            match std::fs::symlink_metadata(&source) {
                Ok(meta) => {
                    if meta.is_dir() || include::is_junction(&meta) {
                        bad_paths.insert(op.old_path.clone());
                        reasons.push(format!("{}: destination path is a directory", op.old_path));
                    } else if op.old_mode == "120000" && symlinks_enabled && !meta.file_type().is_symlink() {
                        bad_paths.insert(op.old_path.clone());
                        reasons.push(format!("{}: expected symlink at destination", op.old_path));
                    } else if (op.old_mode == "100644" || op.old_mode == "100755") && meta.file_type().is_symlink() {
                        bad_paths.insert(op.old_path.clone());
                        reasons.push(format!("{}: unexpected symlink at destination", op.old_path));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    bad_paths.insert(op.old_path.clone());
                    reasons.push(format!("{}: missing from destination", op.old_path));
                }
                Err(e) => {
                    bad_paths.insert(op.old_path.clone());
                    reasons.push(format!("{}: cannot inspect destination ({e})", op.old_path));
                }
            }
        }
    }

    (bad_paths, reasons)
}

fn verify_apply_existence(dest_root: &Path, ops: &[DiffOp], worktree_root: &str) -> Result<(), IsolationError> {
    let mut write_target_keys: HashSet<String> = HashSet::new();
    let mut created_ancestor_dirs: HashSet<String> = HashSet::new();
    for op in ops {
        if matches!(op.status, 'A' | 'M' | 'T' | 'R' | 'C') {
            write_target_keys.insert(fs_path_key(&op.new_path));
            let parts: Vec<&str> = op.new_path.split('/').filter(|s| !s.is_empty()).collect();
            let mut rel_acc = String::new();
            for &part in parts.iter().take(parts.len().saturating_sub(1)) {
                if !rel_acc.is_empty() {
                    rel_acc.push('/');
                }
                rel_acc.push_str(part);
                created_ancestor_dirs.insert(fs_path_key(&rel_acc));
            }
        }
    }

    let mut bad_paths: BTreeSet<String> = BTreeSet::new();
    let mut details: Vec<String> = Vec::new();

    for op in ops {
        if matches!(op.status, 'A' | 'M' | 'T' | 'R' | 'C') {
            let actual = join_repo_rel(dest_root, &op.new_path);
            if std::fs::symlink_metadata(&actual).is_err() {
                bad_paths.insert(op.new_path.clone());
                details.push(format!("{}: missing after apply", op.new_path));
            }
        }
        let should_delete = op.status == 'D' || (op.status == 'R' && !same_fs_path(&op.old_path, &op.new_path));
        if should_delete {
            let old_key = fs_path_key(&op.old_path);
            if write_target_keys.contains(&old_key) {
                continue;
            }
            let old_dest = join_repo_rel(dest_root, &op.old_path);
            if created_ancestor_dirs.contains(&old_key) {
                match std::fs::symlink_metadata(&old_dest) {
                    Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && !include::is_junction(&meta) => {}
                    _ => {
                        bad_paths.insert(op.old_path.clone());
                        details.push(format!("{}: expected directory after replacing deleted file", op.old_path));
                    }
                }
            } else {
                match std::fs::symlink_metadata(&old_dest) {
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
                    _ => {
                        bad_paths.insert(op.old_path.clone());
                        details.push(format!("{}: still present after delete", op.old_path));
                    }
                }
            }
        }
    }

    if !bad_paths.is_empty() {
        return Err(IsolationError::with_paths(
            IsolationReason::ApplyFailed,
            format!("post-apply check failed (no rollback attempted; inspect Lead's working tree; copy kept at {worktree_root}): {}", details.join("; ")),
            bad_paths.into_iter().collect(),
        ));
    }
    Ok(())
}

fn unquote_git_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return inner.to_owned();
    }
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    trimmed.to_owned()
}

fn extract_apply_error_paths(stderr: &str, touched_paths: &[String]) -> Vec<String> {
    let mut found = BTreeSet::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        let rest = trimmed.strip_prefix("error: ").or_else(|| trimmed.strip_prefix("warning: ")).or_else(|| trimmed.strip_prefix("fatal: "));
        let Some(rest) = rest else {
            continue;
        };
        if let Some(after) = rest.strip_prefix("patch failed: ") {
            let candidate =
                after.rsplit_once(':').filter(|(_, lineno)| !lineno.is_empty() && lineno.chars().all(|c| c.is_ascii_digit())).map_or(after, |(p, _)| p);
            let cleaned = unquote_git_path(candidate);
            if !cleaned.is_empty() {
                found.insert(cleaned);
            }
            continue;
        }
        if let Some(after) = rest.strip_prefix("unable to unlink ")
            && let Some((before, _)) = after.split_once(": ")
        {
            let cleaned = unquote_git_path(before);
            if !cleaned.is_empty() {
                found.insert(cleaned);
            }
            continue;
        }
        if let Some((before, _)) = rest.split_once(": ") {
            let cleaned = unquote_git_path(before);
            if touched_paths.iter().any(|p| p == &cleaned) {
                found.insert(cleaned);
            }
        }
    }
    for path in touched_paths {
        if stderr.contains(path.as_str()) {
            found.insert(path.clone());
        }
    }
    if found.is_empty() {
        return touched_paths.to_vec();
    }
    found.into_iter().collect()
}

const SYMLINK_MODE: u32 = 0o120000;

enum BeforeCaptureState {
    Captured { content: IntegratedContent, mode: Option<u32> },
    OverBudget { pre_len: u64, pre_mtime: Option<std::time::SystemTime>, pre_is_symlink: bool },
}

struct BeforeOpCapture {
    status: char,
    old_rel: String,
    old_abs: PathBuf,
    old_mode: String,
    new_rel: String,
    new_abs: PathBuf,
    new_mode: String,
    before: BeforeCaptureState,
    created_dirs: Vec<PathBuf>,
}

enum SnapshotRead {
    Missing,
    Captured { content: IntegratedContent, mode: Option<u32> },
    OverBudget { len: u64, mtime: Option<std::time::SystemTime>, is_symlink: bool },
    Unreadable { size: u64, reason: String },
}

fn first_link_ancestor(dest_root: &Path, rel_path: &str) -> Option<String> {
    let parts: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    let mut cur = dest_root.to_path_buf();
    let mut rel_acc = String::new();
    for &part in parts.iter().take(parts.len().saturating_sub(1)) {
        cur.push(part);
        if !rel_acc.is_empty() {
            rel_acc.push('/');
        }
        rel_acc.push_str(part);
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && (meta.file_type().is_symlink() || include::is_junction(&meta))
        {
            return Some(rel_acc);
        }
    }
    None
}

fn read_symlink_target_bytes(path: &Path) -> Option<Vec<u8>> {
    let target = std::fs::read_link(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(target.as_os_str().as_bytes().to_vec())
    }
    #[cfg(windows)]
    {
        target.to_str().map(|s| s.replace('\\', "/").into_bytes())
    }
    #[cfg(not(any(unix, windows)))]
    {
        target.to_str().map(|s| s.as_bytes().to_vec())
    }
}

fn read_entry_snapshot(dest_root: &Path, rel_path: &str, expected_git_mode: &str, max_bytes: usize) -> SnapshotRead {
    if first_link_ancestor(dest_root, rel_path).is_some() {
        return SnapshotRead::Unreadable { size: 0, reason: "path traverses a symbolic link".to_owned() };
    }
    let path = join_repo_rel(dest_root, rel_path);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return SnapshotRead::Missing,
        Err(_) => return SnapshotRead::Unreadable { size: 0, reason: "unreadable".to_owned() },
    };
    let cap = PATCH_EDIT_MAX_BYTES.min(max_bytes);
    if expected_git_mode == "120000" {
        if meta.file_type().is_symlink() {
            let Some(bytes) = read_symlink_target_bytes(&path) else {
                return SnapshotRead::Unreadable { size: 0, reason: "symlink-unreadable".to_owned() };
            };
            if bytes.len() > cap {
                return SnapshotRead::OverBudget { len: bytes.len() as u64, mtime: meta.modified().ok(), is_symlink: true };
            }
            return SnapshotRead::Captured { content: IntegratedContent::Symlink(bytes), mode: Some(SYMLINK_MODE) };
        }
        if meta.is_file() && !include::is_junction(&meta) {
            let len = meta.len();
            if len > cap as u64 {
                return SnapshotRead::OverBudget { len, mtime: meta.modified().ok(), is_symlink: false };
            }
            let Ok(file) = std::fs::File::open(&path) else {
                return SnapshotRead::Unreadable { size: len, reason: "unreadable".to_owned() };
            };
            let mut bytes = Vec::with_capacity(len as usize);
            if std::io::Read::read_to_end(&mut std::io::Read::take(file, (cap as u64).saturating_add(1)), &mut bytes).is_err() {
                return SnapshotRead::Unreadable { size: len, reason: "unreadable".to_owned() };
            }
            if bytes.len() > cap {
                return SnapshotRead::OverBudget { len: bytes.len() as u64, mtime: meta.modified().ok(), is_symlink: false };
            }
            return SnapshotRead::Captured { content: IntegratedContent::Symlink(bytes), mode: Some(SYMLINK_MODE) };
        }
        return SnapshotRead::Unreadable { size: meta.len(), reason: "special-file".to_owned() };
    }
    if meta.file_type().is_symlink() || include::is_junction(&meta) || !meta.is_file() {
        return SnapshotRead::Unreadable { size: meta.len(), reason: "special-file".to_owned() };
    }
    let len = meta.len();
    if len > cap as u64 {
        return SnapshotRead::OverBudget { len, mtime: meta.modified().ok(), is_symlink: false };
    }
    let Ok(file) = std::fs::File::open(&path) else {
        return SnapshotRead::Unreadable { size: len, reason: "unreadable".to_owned() };
    };
    let mut bytes = Vec::with_capacity(len as usize);
    if std::io::Read::read_to_end(&mut std::io::Read::take(file, (cap as u64).saturating_add(1)), &mut bytes).is_err() {
        return SnapshotRead::Unreadable { size: len, reason: "unreadable".to_owned() };
    }
    if bytes.len() > cap {
        return SnapshotRead::OverBudget { len: bytes.len() as u64, mtime: meta.modified().ok(), is_symlink: false };
    }
    let mode = file_mode_from_permissions(&meta.permissions());
    SnapshotRead::Captured { content: IntegratedContent::Bytes(bytes), mode }
}

fn missing_ancestor_dirs(root: &Path, file_path: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        if dir == root || !dir.starts_with(root) || std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            break;
        }
        missing.push(dir.to_path_buf());
        cur = dir.parent();
    }
    missing.reverse();
    missing
}

fn existing_dirs(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.into_iter().filter(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !include::is_junction(&m))).collect()
}

fn op_order(status: char) -> u8 {
    match status {
        'D' => 0,
        'R' => 1,
        'M' | 'T' => 2,
        'A' | 'C' => 3,
        _ => 4,
    }
}

fn capture_before_ops(dest_root: &Path, ops: &[DiffOp], max_bytes: usize) -> (Vec<BeforeOpCapture>, usize) {
    let mut remaining = max_bytes.min(MAX_TRACKED_CONTENT_BYTES);
    let mut ordered: Vec<&DiffOp> = ops.iter().collect();
    ordered.sort_by_key(|op| op_order(op.status));
    let mut captured = Vec::with_capacity(ordered.len());
    for op in ordered {
        if op.old_mode == "160000" || op.new_mode == "160000" {
            continue;
        }
        let old_abs = join_repo_rel(dest_root, &op.old_path);
        let new_abs = join_repo_rel(dest_root, &op.new_path);
        match op.status {
            'A' | 'C' => {
                if first_link_ancestor(dest_root, &op.new_path).is_some() {
                    continue;
                }
                let created_dirs = missing_ancestor_dirs(dest_root, &new_abs);
                captured.push(BeforeOpCapture {
                    status: op.status,
                    old_rel: op.old_path.clone(),
                    old_abs,
                    old_mode: op.old_mode.clone(),
                    new_rel: op.new_path.clone(),
                    new_abs,
                    new_mode: op.new_mode.clone(),
                    before: BeforeCaptureState::Captured { content: IntegratedContent::Absent, mode: None },
                    created_dirs,
                });
            }
            'M' | 'D' | 'T' => {
                let before = match read_entry_snapshot(dest_root, &op.old_path, &op.old_mode, remaining) {
                    SnapshotRead::Captured { content, mode } => {
                        remaining -= content.byte_len();
                        BeforeCaptureState::Captured { content, mode }
                    }
                    SnapshotRead::OverBudget { len, mtime, is_symlink } => {
                        BeforeCaptureState::OverBudget { pre_len: len, pre_mtime: mtime, pre_is_symlink: is_symlink }
                    }
                    SnapshotRead::Unreadable { size, reason } => BeforeCaptureState::Captured {
                        content: IntegratedContent::Omitted { size, reason },
                        mode: (op.old_mode == "120000").then_some(SYMLINK_MODE),
                    },
                    SnapshotRead::Missing => continue,
                };
                captured.push(BeforeOpCapture {
                    status: op.status,
                    old_rel: op.old_path.clone(),
                    old_abs,
                    old_mode: op.old_mode.clone(),
                    new_rel: op.new_path.clone(),
                    new_abs,
                    new_mode: op.new_mode.clone(),
                    before,
                    created_dirs: Vec::new(),
                });
            }
            'R' => {
                if first_link_ancestor(dest_root, &op.new_path).is_some() {
                    continue;
                }
                let before = match read_entry_snapshot(dest_root, &op.old_path, &op.old_mode, remaining) {
                    SnapshotRead::Captured { content, mode } => {
                        remaining -= content.byte_len();
                        BeforeCaptureState::Captured { content, mode }
                    }
                    SnapshotRead::OverBudget { len, mtime, is_symlink } => {
                        BeforeCaptureState::OverBudget { pre_len: len, pre_mtime: mtime, pre_is_symlink: is_symlink }
                    }
                    SnapshotRead::Unreadable { size, reason } => BeforeCaptureState::Captured {
                        content: IntegratedContent::Omitted { size, reason },
                        mode: (op.old_mode == "120000").then_some(SYMLINK_MODE),
                    },
                    SnapshotRead::Missing => continue,
                };
                let created_dirs = missing_ancestor_dirs(dest_root, &new_abs);
                captured.push(BeforeOpCapture {
                    status: op.status,
                    old_rel: op.old_path.clone(),
                    old_abs,
                    old_mode: op.old_mode.clone(),
                    new_rel: op.new_path.clone(),
                    new_abs,
                    new_mode: op.new_mode.clone(),
                    before,
                    created_dirs,
                });
            }
            _ => {}
        }
    }
    (captured, remaining)
}

fn finish_after_entry(
    (path, new_path): (PathBuf, Option<PathBuf>),
    before: IntegratedContent,
    before_mode: Option<u32>,
    after_read: SnapshotRead,
    after_git_mode: &str,
    created_dirs: Vec<PathBuf>,
    remaining: &mut usize,
) -> Option<IntegratedFileChange> {
    let before_len = before.byte_len();
    match after_read {
        SnapshotRead::Captured { content: after, mode: after_mode } => {
            if let IntegratedContent::Omitted { reason, .. } = &before {
                let reason = reason.clone();
                let after_omitted = IntegratedContent::Omitted { size: after.byte_len() as u64, reason };
                return Some(IntegratedFileChange { path, new_path, before, after: after_omitted, before_mode, after_mode, created_dirs });
            }
            *remaining -= after.byte_len();
            Some(IntegratedFileChange { path, new_path, before, after, before_mode, after_mode, created_dirs })
        }
        SnapshotRead::OverBudget { .. } => {
            *remaining = remaining.saturating_add(before_len);
            None
        }
        SnapshotRead::Unreadable { size, reason } => {
            *remaining = remaining.saturating_add(before_len);
            let before_entry = match before {
                IntegratedContent::Absent => IntegratedContent::Absent,
                IntegratedContent::Omitted { .. } => before,
                other => IntegratedContent::Omitted { size: other.byte_len() as u64, reason: reason.clone() },
            };
            let after_mode = (after_git_mode == "120000").then_some(SYMLINK_MODE);
            Some(IntegratedFileChange {
                path,
                new_path,
                before: before_entry,
                after: IntegratedContent::Omitted { size, reason },
                before_mode,
                after_mode,
                created_dirs,
            })
        }
        SnapshotRead::Missing => {
            *remaining = remaining.saturating_add(before_len);
            None
        }
    }
}

fn capture_after_ops(dest_root: &Path, before_ops: Vec<BeforeOpCapture>, mut remaining: usize) -> Vec<IntegratedFileChange> {
    let mut changes = Vec::with_capacity(before_ops.len());
    for op in before_ops {
        let BeforeCaptureState::Captured { content: before, mode: before_mode } = op.before else {
            continue;
        };
        match op.status {
            'D' => changes.push(IntegratedFileChange {
                path: op.old_abs,
                new_path: None,
                before,
                after: IntegratedContent::Absent,
                before_mode,
                after_mode: None,
                created_dirs: Vec::new(),
            }),
            'A' | 'C' | 'M' | 'T' => {
                let after_read = read_entry_snapshot(dest_root, &op.new_rel, &op.new_mode, remaining);
                if let Some(change) = finish_after_entry((op.new_abs, None), before, before_mode, after_read, &op.new_mode, op.created_dirs, &mut remaining) {
                    changes.push(change);
                }
            }
            'R' => {
                let after_read = read_entry_snapshot(dest_root, &op.new_rel, &op.new_mode, remaining);
                if let Some(change) =
                    finish_after_entry((op.old_abs, Some(op.new_abs)), before, before_mode, after_read, &op.new_mode, op.created_dirs, &mut remaining)
                {
                    changes.push(change);
                }
            }
            _ => {}
        }
    }
    changes
}

fn path_missing_or_dir(path: &Path) -> (bool, bool) {
    match std::fs::symlink_metadata(path) {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => (true, false),
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && !include::is_junction(&meta) => (false, true),
        _ => (false, false),
    }
}

fn over_budget_entry_changed(path: &Path, pre_len: u64, pre_mtime: Option<std::time::SystemTime>, pre_is_symlink: bool) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.len() != pre_len || meta.modified().ok() != pre_mtime || meta.file_type().is_symlink() != pre_is_symlink,
        Err(_) => true,
    }
}

/// Compares Lead's destination tree against the pre-apply capture after `git apply` fails partway,
/// returning only the entries that actually changed on disk so partial merges are visible and
/// revertable in Lead's turn review while untouched paths remain omitted.
fn capture_partial_after_ops(
    dest_root: &Path,
    before_ops: Vec<BeforeOpCapture>,
    mut remaining: usize,
    symlinks_enabled: bool,
) -> (Vec<IntegratedFileChange>, Vec<PathBuf>) {
    let mut changes = Vec::new();
    let mut abs_paths = Vec::new();
    for op in before_ops {
        match op.before {
            BeforeCaptureState::OverBudget { pre_len, pre_mtime, pre_is_symlink } => match op.status {
                'R' => {
                    let old_changed = over_budget_entry_changed(&op.old_abs, pre_len, pre_mtime, pre_is_symlink);
                    let new_exists = std::fs::symlink_metadata(&op.new_abs).is_ok();
                    if old_changed {
                        abs_paths.push(op.old_abs);
                    }
                    if new_exists {
                        abs_paths.push(op.new_abs);
                    }
                }
                _ => {
                    if over_budget_entry_changed(&op.new_abs, pre_len, pre_mtime, pre_is_symlink) {
                        abs_paths.push(op.new_abs);
                    }
                }
            },
            BeforeCaptureState::Captured { content: before, mode: before_mode } => {
                let before_len = before.byte_len();
                match op.status {
                    'A' | 'C' => {
                        let after_read = read_entry_snapshot(dest_root, &op.new_rel, &op.new_mode, remaining);
                        if matches!(after_read, SnapshotRead::Missing) {
                            continue;
                        }
                        abs_paths.push(op.new_abs.clone());
                        let dirs = existing_dirs(op.created_dirs);
                        if let Some(change) = finish_after_entry((op.new_abs, None), before, before_mode, after_read, &op.new_mode, dirs, &mut remaining) {
                            changes.push(change);
                        }
                    }
                    'D' => {
                        let (is_missing, is_dir) = path_missing_or_dir(&op.old_abs);
                        if is_missing || is_dir {
                            abs_paths.push(op.old_abs.clone());
                            changes.push(IntegratedFileChange {
                                path: op.old_abs,
                                new_path: None,
                                before,
                                after: IntegratedContent::Absent,
                                before_mode,
                                after_mode: None,
                                created_dirs: Vec::new(),
                            });
                            continue;
                        }
                        let cur_read = read_entry_snapshot(dest_root, &op.old_rel, &op.old_mode, remaining);
                        match cur_read {
                            SnapshotRead::Captured { ref content, mode } if content == &before && mode == before_mode => {
                                remaining = remaining.saturating_add(before_len);
                            }
                            SnapshotRead::Missing => {
                                abs_paths.push(op.old_abs.clone());
                                changes.push(IntegratedFileChange {
                                    path: op.old_abs,
                                    new_path: None,
                                    before,
                                    after: IntegratedContent::Absent,
                                    before_mode,
                                    after_mode: None,
                                    created_dirs: Vec::new(),
                                });
                            }
                            other => {
                                abs_paths.push(op.old_abs.clone());
                                if let Some(change) =
                                    finish_after_entry((op.old_abs, None), before, before_mode, other, &op.old_mode, Vec::new(), &mut remaining)
                                {
                                    changes.push(change);
                                }
                            }
                        }
                    }
                    'M' | 'T' => {
                        let (is_missing, is_dir) = path_missing_or_dir(&op.new_abs);
                        if is_missing {
                            abs_paths.push(op.new_abs.clone());
                            changes.push(IntegratedFileChange {
                                path: op.new_abs,
                                new_path: None,
                                before,
                                after: IntegratedContent::Absent,
                                before_mode,
                                after_mode: None,
                                created_dirs: Vec::new(),
                            });
                            continue;
                        }
                        if is_dir {
                            remaining = remaining.saturating_add(before_len);
                            abs_paths.push(op.new_abs.clone());
                            let reason = "special-file".to_owned();
                            changes.push(IntegratedFileChange {
                                path: op.new_abs,
                                new_path: None,
                                before: IntegratedContent::Omitted { size: before_len as u64, reason: reason.clone() },
                                after: IntegratedContent::Omitted { size: 0, reason },
                                before_mode,
                                after_mode: None,
                                created_dirs: Vec::new(),
                            });
                            continue;
                        }
                        let probe_mode = if op.status == 'T' && symlinks_enabled {
                            if std::fs::symlink_metadata(&op.new_abs).is_ok_and(|m| m.file_type().is_symlink()) { "120000" } else { "100644" }
                        } else {
                            op.new_mode.as_str()
                        };
                        let after_read = read_entry_snapshot(dest_root, &op.new_rel, probe_mode, remaining);
                        let unchanged = match &after_read {
                            SnapshotRead::Captured { content, mode } => {
                                if op.status == 'T' && !symlinks_enabled {
                                    content.as_bytes().is_some() && content.as_bytes() == before.as_bytes()
                                } else {
                                    content == &before && *mode == before_mode
                                }
                            }
                            SnapshotRead::Unreadable { .. } => matches!(before, IntegratedContent::Omitted { .. }),
                            _ => false,
                        };
                        if unchanged {
                            remaining = remaining.saturating_add(before_len);
                            continue;
                        }
                        abs_paths.push(op.new_abs.clone());
                        if let Some(change) = finish_after_entry((op.new_abs, None), before, before_mode, after_read, probe_mode, Vec::new(), &mut remaining) {
                            changes.push(change);
                        }
                    }
                    'R' => {
                        let (old_missing, old_is_dir) = path_missing_or_dir(&op.old_abs);
                        let old_gone = old_missing || old_is_dir;
                        let (new_missing, _) = path_missing_or_dir(&op.new_abs);
                        match (old_gone, new_missing) {
                            (false, true) => {
                                // Rename did not occur; check if old was modified in place.
                                let cur_old = read_entry_snapshot(dest_root, &op.old_rel, &op.old_mode, remaining);
                                let unchanged = match &cur_old {
                                    SnapshotRead::Captured { content, mode } => content == &before && *mode == before_mode,
                                    SnapshotRead::Unreadable { .. } => matches!(before, IntegratedContent::Omitted { .. }),
                                    _ => false,
                                };
                                if unchanged {
                                    remaining = remaining.saturating_add(before_len);
                                } else {
                                    abs_paths.push(op.old_abs.clone());
                                    if let Some(change) =
                                        finish_after_entry((op.old_abs, None), before, before_mode, cur_old, &op.old_mode, Vec::new(), &mut remaining)
                                    {
                                        changes.push(change);
                                    }
                                }
                            }
                            (true, true) => {
                                // Source removed before destination could be written.
                                abs_paths.push(op.old_abs.clone());
                                changes.push(IntegratedFileChange {
                                    path: op.old_abs,
                                    new_path: None,
                                    before,
                                    after: IntegratedContent::Absent,
                                    before_mode,
                                    after_mode: None,
                                    created_dirs: Vec::new(),
                                });
                            }
                            (true, false) => {
                                // Full rename occurred before later files failed.
                                abs_paths.push(op.old_abs.clone());
                                abs_paths.push(op.new_abs.clone());
                                let dirs = existing_dirs(op.created_dirs);
                                let after_read = read_entry_snapshot(dest_root, &op.new_rel, &op.new_mode, remaining);
                                if let Some(change) =
                                    finish_after_entry((op.old_abs, Some(op.new_abs)), before, before_mode, after_read, &op.new_mode, dirs, &mut remaining)
                                {
                                    changes.push(change);
                                }
                            }
                            (false, false) => {
                                // Destination created while source still exists.
                                let cur_old = read_entry_snapshot(dest_root, &op.old_rel, &op.old_mode, remaining);
                                let old_unchanged = match &cur_old {
                                    SnapshotRead::Captured { content, mode } => content == &before && *mode == before_mode,
                                    SnapshotRead::Unreadable { .. } => matches!(before, IntegratedContent::Omitted { .. }),
                                    _ => false,
                                };
                                if old_unchanged {
                                    remaining = remaining.saturating_add(before_len);
                                } else {
                                    abs_paths.push(op.old_abs.clone());
                                    if let Some(change) =
                                        finish_after_entry((op.old_abs, None), before, before_mode, cur_old, &op.old_mode, Vec::new(), &mut remaining)
                                    {
                                        changes.push(change);
                                    }
                                }
                                abs_paths.push(op.new_abs.clone());
                                let dirs = existing_dirs(op.created_dirs);
                                let after_read = read_entry_snapshot(dest_root, &op.new_rel, &op.new_mode, remaining);
                                if let Some(change) =
                                    finish_after_entry((op.new_abs, None), IntegratedContent::Absent, None, after_read, &op.new_mode, dirs, &mut remaining)
                                {
                                    changes.push(change);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (changes, abs_paths)
}
