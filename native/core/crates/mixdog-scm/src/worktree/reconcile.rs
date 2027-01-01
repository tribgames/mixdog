//! Conservative reconcile (daemon startup and the manual prune) and its read-only preview
//! (Node `manager.mjs` `reconcileManagedWorktrees` / `previewManagedWorktreeCleanup`).
//!
//! Always: resumes interrupted deletions, rolls back interrupted creations of no retained
//! session, releases leases of owners that are neither live nor running, prunes stale
//! registrations of Mixdog's own checkouts. With `idle` also drops, one by one, what stands of a checkout somebody deleted by hand.
//! `remove_orphans` also removes clean, merged worktrees no stored session
//! retains (or that a deleted session left disposable) and whose owner is not live, never one a
//! session in the store still references. The count/age limits (`maintenance`) add
//! `remove_entry_ids`; favorites and `min_age_ms` exempt those and archived-session marks.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::error::answered;
use crate::locks::path_key;
use crate::repo::on_lane;
use crate::repo::operation_in_progress;
use crate::worktree::errors;
use crate::worktree::housekeeping::is_gone_from;
use crate::worktree::housekeeping::own_gone_registrations;
use crate::worktree::housekeeping::prune_own_registrations;
use crate::worktree::housekeeping::prune_registration;
use crate::worktree::housekeeping::registration_of;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::housekeeping::store_mark;
use crate::worktree::idle::admin_written;
use crate::worktree::maintenance::owner_works_in;
use crate::worktree::maintenance::worked_in;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::is_pinned;
use crate::worktree::manager::is_snapshot;
use crate::worktree::no_index_refresh;
use crate::worktree::ownership::Lease;
use crate::worktree::path_lock::PathLock;
use crate::worktree::registry::ARCHIVING;
use crate::worktree::registry::Retired;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::Auto;
use crate::worktree::removal::AutoOptions;
use crate::worktree::removal::Idle;
use crate::worktree::removal::InUse;
use crate::worktree::removal::NeverInUse;
use crate::worktree::removal::lock_reason_is_ours;
use crate::worktree::removal::snapshot_in_use;

/// The archive and policy rules `cleanup_wants` applies.
#[derive(Clone, Debug, Default)]
pub struct CleanupRules {
    /// Entries the count/age limits selected.
    pub selected: HashSet<String>,
    pub favorites: HashSet<String>,
    pub min_age_ms: i64,
    pub now: i64,
    pub cleanup_archived: bool,
}

#[derive(Clone)]
pub struct ReconcileOptions {
    pub live: HashSet<String>,
    pub retained: HashSet<String>,
    pub remove_orphans: bool,
    pub repo_common_dir: Option<String>,
    /// How a worktree whose conversation is kept goes: idle for that long, and to be made again when the conversation goes on. One
    /// with ignored files no install restores is idle for as long whosever it is; without this such files keep it.
    pub idle: Option<Idle>,
    pub rules: CleanupRules,
    pub preserve_branch: bool,
    pub max_removals: usize,
    pub in_use: Arc<dyn InUse>,
    pub final_check_timeout: std::time::Duration,
}

impl Default for ReconcileOptions {
    fn default() -> Self {
        Self {
            live: HashSet::new(),
            retained: HashSet::new(),
            remove_orphans: false,
            repo_common_dir: None,
            idle: None,
            rules: CleanupRules { cleanup_archived: true, ..CleanupRules::default() },
            preserve_branch: false,
            max_removals: usize::MAX,
            in_use: Arc::new(NeverInUse),
            final_check_timeout: crate::worktree::removal::FINAL_DIRTY_CHECK_TIMEOUT,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReconcileReport {
    pub removed: Vec<String>,
    pub recovered: Vec<String>,
    pub kept: Vec<Value>,
    pub leases_released: Vec<String>,
    pub pruned: Vec<String>,
    pub missing: Vec<String>,
    pub errors: Vec<Value>,
    /// The last look at a worktree did not end in time: it is kept, but whether it could go is not known.
    pub undecided: bool,
}

impl ReconcileReport {
    pub fn to_json(&self) -> Value {
        json!({
            "removed": self.removed, "recovered": self.recovered, "kept": self.kept,
            "leasesReleased": self.leases_released, "pruned": self.pruned,
            "missing": self.missing, "errors": self.errors,
        })
    }
}

/// What Node's `error.message` says: the failure's own text, else its code's contract default.
pub(crate) fn describe(failure: &ScmFailure) -> String {
    if let Some(message) = failure.message() {
        return message.to_owned();
    }
    match failure {
        ScmFailure::Coded { code, detail, .. } => {
            crate::worktree::texts::contract_message(code, detail.as_deref()).map_or_else(|| failure.to_string(), str::to_owned)
        }
        _ => failure.to_string(),
    }
}

/// Whether the automatic pass would try to remove the ready, not-live worktree `record` (the
/// archive and policy rules); the verification (dirty, unmerged, in use) still decides at
/// removal time.
pub fn cleanup_wants(record: &WorktreeRecord, is_retained: bool, rules: &CleanupRules) -> bool {
    let allows = |since: i64| {
        !record.owner_session_id.iter().chain(record.shared_session_ids.iter()).any(|id| rules.favorites.contains(id))
            && rules.now - since.max(0) >= rules.min_age_ms
    };
    if !is_retained {
        return true;
    }
    if record.extra.get("disposable").and_then(Value::as_bool) == Some(true) {
        if record.extra.get("disposableReason").and_then(Value::as_str) != Some("archived") {
            return true;
        }
        // An earlier version did not write down when it was archived.
        let archived = record.extra.get("archivedAt").and_then(Value::as_i64).unwrap_or(record.created_at);
        if rules.cleanup_archived && allows(archived) {
            return true;
        }
    }
    rules.selected.contains(&record.id) && allows(record.created_at)
}

impl Worktrees {
    /// Who keeps `record`: `(owner_live, retained, removable)`. `removable` is what a prune
    /// would remove: neither, or disposable and not live, with no retained recovery data.
    pub async fn retention_of(
        &self,
        record: &WorktreeRecord,
        live: &HashSet<String>,
        retained: &HashSet<String>,
        cancel: &CancellationToken,
    ) -> Result<(bool, bool, bool), ScmFailure> {
        let snapshot = is_snapshot(record);
        let owner_live = if snapshot {
            self.snapshot_holder_live(record, live, cancel).await?
        } else {
            record.owner_session_id.as_ref().is_some_and(|id| live.contains(id)) || self.lease_alive(record, cancel).await?
        };
        let is_retained = record.owner_session_id.as_ref().is_some_and(|id| retained.contains(id));
        let disposable = record.extra.get("disposable").and_then(Value::as_bool) == Some(true);
        let mut removable = if snapshot {
            !owner_live
        } else {
            record.shared_session_ids.is_empty() && (record.state != "ready" || (!owner_live && (disposable || !is_retained)))
        };
        if removable {
            match self.assert_recovery_stores_clear(record, cancel).await {
                Err(ScmFailure::Coded { code, .. }) if code == errors::WORKTREE_FILE_RECOVERY => removable = false,
                Err(other) => return Err(other),
                Ok(()) => {}
            }
        }
        Ok((owner_live, is_retained, removable))
    }

    /// Read-only counterpart of [`Worktrees::reconcile`]: what a prune with the same options
    /// could act on, from the registry, the retention and the git admin folders alone. A
    /// candidate may still be kept at removal time. Returns the entry ids and the checkout paths
    /// of the registrations it would drop.
    pub async fn preview_cleanup(&self, options: &ReconcileOptions, cancel: &CancellationToken) -> Result<(Vec<String>, Vec<String>), ScmFailure> {
        let only = options.repo_common_dir.as_deref().map(|dir| path_key(Path::new(dir)));
        let mut ids = Vec::new();
        let mut repos: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for record in self.all_records(cancel).await? {
            let key = path_key(Path::new(&record.repo_common_dir));
            if only.as_ref().is_some_and(|only| *only != key) {
                continue;
            }
            if seen.insert(key) {
                repos.push(record.repo_common_dir.clone());
            }
            if !record.shared_session_ids.is_empty() {
                continue;
            }
            let (owner_live, is_retained, _) = self.retention_of(&record, &options.live, &options.retained, cancel).await?;
            let removable = if is_snapshot(&record) {
                !owner_live
            } else if record.state == "deleting" {
                true
            } else if record.state == "creating" || record.state == "recovery" {
                !is_retained
            } else {
                // An open owner does not keep what the idle limits chose; every other rule waits for it.
                options.rules.selected.contains(&record.id)
                    || !owner_live
                        && !is_pinned(&record)
                        && (record.extra.contains_key("removalIncomplete") && !record.extra["removalIncomplete"].is_null()
                            || cleanup_wants(&record, is_retained, &options.rules))
            };
            if removable {
                ids.push(record.id.clone());
            }
        }
        Ok((ids, self.stale_registrations(repos, cancel).await?))
    }

    /// Checkout paths of the registrations in `repos` a prune would drop.
    async fn stale_registrations(&self, repos: Vec<String>, cancel: &CancellationToken) -> Result<Vec<String>, ScmFailure> {
        let data = self.data_dir().to_path_buf();
        on_lane(self.scm().lane, cancel, move || {
            repos.iter().flat_map(|repo| own_gone_registrations(Path::new(repo), &data)).map(|r| r.worktree_path.to_string_lossy().into_owned()).collect()
        })
        .await
    }

    /// The conservative reconcile; see the module docs. One repository at a time; a failure of one record or
    /// repository is reported, never aborts the rest. The repository lock covers the bookkeeping and each removal
    /// alone: the removal checks run outside it (`remove_automatically`), as in Node's `reconcileManagedWorktrees`.
    pub async fn reconcile(&self, options: &ReconcileOptions, cancel: &CancellationToken) -> Result<ReconcileReport, ScmFailure> {
        let mut report = ReconcileReport::default();
        let only = options.repo_common_dir.as_deref().map(|dir| path_key(Path::new(dir)));
        let mut repos: Vec<(String, String, String)> = Vec::new();
        for record in self.all_records(cancel).await? {
            let key = path_key(Path::new(&record.repo_common_dir));
            if only.as_ref().is_some_and(|only| *only != key) || repos.iter().any(|(known, ..)| *known == key) {
                continue;
            }
            repos.push((key, record.repo_common_dir.clone(), record.project_path.clone()));
        }
        let mut budget_used = 0usize;
        for (key, common, project) in repos {
            let present = {
                let common = PathBuf::from(&common);
                on_lane(self.scm().lane, cancel, move || common.exists()).await?
            };
            if !present {
                report.errors.push(json!({ "repoCommonDir": common, "error": "repository missing" }));
                continue;
            }
            match self.reconcile_repository(options, &mut report, &mut budget_used, &key, &common, &project, cancel).await {
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(error) => report.errors.push(json!({ "repoCommonDir": common, "error": describe(&error) })),
                Ok(()) => {}
            }
        }
        Ok(report)
    }

    /// One repository of a reconcile: its records' bookkeeping under the lock, then the automatic
    /// removals outside it, then the registration prune.
    #[expect(clippy::too_many_arguments, reason = "one repository's identity, the pass's options and its running totals")]
    async fn reconcile_repository(
        &self,
        options: &ReconcileOptions,
        report: &mut ReconcileReport,
        budget_used: &mut usize,
        key: &str,
        common: &str,
        project: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        let opened = match self.scm().open(Path::new(project), cancel).await {
            Ok(opened) => opened,
            Err(_) => self.scm().open(Path::new(common), cancel).await?,
        };
        let mut candidates: Vec<(WorktreeRecord, bool, usize)> = Vec::new();
        // Node 1.4.5 reported each record in registry encounter order. Keep that
        // wire order while the slow removal checks still run outside the lock.
        let mut kept_by_record: Vec<Vec<Value>> = Vec::new();
        {
            let _lock = opened.lock_repository().await?;
            let records: Vec<WorktreeRecord> = self.all_records(cancel).await?.into_iter().filter(|r| path_key(Path::new(&r.repo_common_dir)) == key).collect();
            for mut record in records {
                let slot = kept_by_record.len();
                let kept_start = report.kept.len();
                match self.reconcile_record(&mut record, options, report, cancel).await {
                    Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                    Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                    Ok(Some(comes_back)) => candidates.push((record, comes_back, slot)),
                    Ok(None) => {}
                }
                kept_by_record.push(report.kept.split_off(kept_start));
            }
        }
        for (mut record, comes_back, slot) in candidates {
            if *budget_used >= options.max_removals {
                kept_by_record[slot].push(json!({ "id": record.id, "reason": "budget" }));
                continue;
            }
            let auto = AutoOptions {
                in_use: options.in_use.clone(),
                preserve_branch: options.preserve_branch,
                final_check_timeout: options.final_check_timeout,
                idle: options.idle.clone().filter(|_| comes_back),
                cleanup: options.idle.clone(),
                archive: comes_back,
                ..AutoOptions::default()
            };
            let kept_start = report.kept.len();
            match self.remove_automatically(&mut record, &auto, cancel).await {
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                Ok(Auto::Kept(kept)) => report.kept.push(kept.of(&record.id)),
                Ok(Auto::Removed(deletion)) => {
                    Self::report_deletion(report, &record, &deletion);
                    if deletion.removed {
                        *budget_used += 1;
                    }
                }
            }
            kept_by_record[slot].extend(report.kept.drain(kept_start..));
        }
        report.kept.extend(kept_by_record.into_iter().flatten());
        let _lock = opened.lock_repository().await?;
        let (common, data) = (PathBuf::from(common), self.data_dir().to_path_buf());
        let pruned = on_lane(self.scm().lane, cancel, move || prune_own_registrations(&common, &data)).await?;
        report.pruned.extend(pruned.into_iter().map(|path| path.to_string_lossy().into_owned()));
        Ok(())
    }

    pub(crate) fn report_deletion(report: &mut ReconcileReport, record: &WorktreeRecord, deletion: &crate::worktree::removal::Deletion) {
        if deletion.removed {
            report.removed.push(record.id.clone());
        } else {
            report.kept.push(json!({
                "id": record.id,
                "reason": if deletion.incomplete { "incomplete" } else { "deleting" },
                "remaining": deletion.remaining,
            }));
        }
    }

    /// One record's bookkeeping under the repository lock. `Some(comes_back)` names it a candidate of the automatic
    /// removal the caller runs once the lock is released (`comes_back`: its conversation is kept).
    async fn reconcile_record(
        &self,
        record: &mut WorktreeRecord,
        options: &ReconcileOptions,
        report: &mut ReconcileReport,
        cancel: &CancellationToken,
    ) -> Result<Option<bool>, ScmFailure> {
        let is_retained = record.owner_session_id.as_ref().is_some_and(|id| options.retained.contains(id));
        if !record.shared_session_ids.is_empty() {
            keep(report, record, "shared");
            return Ok(None);
        }
        if record.state == ARCHIVING {
            self.settle_archiving(&record.id, None, cancel).await?;
            keep(report, record, "changed");
            return Ok(None);
        }
        if record.state == "creating" || record.state == "recovery" {
            if is_retained {
                keep(report, record, "retained");
                return Ok(None);
            }
            // Holding the repository lock proves no creator is still running.
            let (complete, remaining) = self.rollback_record(record, None, cancel).await?;
            if complete {
                report.recovered.push(record.id.clone());
            } else {
                report.kept.push(json!({ "id": record.id, "reason": "recovery", "remaining": remaining }));
            }
            return Ok(None);
        }
        if record.state == "deleting" {
            self.resume_deletion(record, report, cancel).await?;
            return Ok(None);
        }
        if is_snapshot(record) {
            self.reap_snapshot(record, options, report, cancel).await?;
            return Ok(None);
        }
        let lease = self.read_owner_lease(record, cancel).await?;
        let lease_running = lease.as_ref().and_then(|l| l.owner.pid).is_some_and(|pid| crate::worktree::ownership::pid_alive_or_unknown(Some(pid)));
        let owner_live = record.owner_session_id.as_ref().is_some_and(|id| options.live.contains(id)) || lease_running;
        if !owner_live && lease.is_some() {
            self.remove_owner_lease(record, cancel).await?;
            report.leases_released.push(record.id.clone());
        }
        if self.is_gone(Path::new(&record.path)) {
            if let Some(idle) = &options.idle
                && is_retained
                && let Some(entry) = answered(self.leftover_of(record, lease.as_ref(), idle, cancel).await)?.flatten()
                && self.drop_leftover(entry, cancel).await?
            {
                report.pruned.push(record.path.clone());
                return Ok(None);
            }
            if self.is_gone(Path::new(&record.path)) {
                report.missing.push(record.id.clone());
            }
        }
        if options.remove_orphans && !owner_live && !is_pinned(record) && cleanup_wants(record, is_retained, &options.rules) {
            let archived = record.extra.get("disposableReason").and_then(Value::as_str) == Some("archived");
            return Ok(Some(is_retained && (options.rules.selected.contains(&record.id) || archived)));
        }
        Ok(None)
    }

    /// What nothing but Mixdog's record and git's registration is left of, a ready worktree whose folder somebody deleted, as the
    /// cleanup would retire it: its conversation works elsewhere, nothing used it since `idle` began, no recovery data is kept for it,
    /// and the registration holds no more than the branch it was on. `None`: it is no such leftover.
    pub(crate) async fn leftover_of(
        &self,
        record: &WorktreeRecord,
        lease: Option<&Lease>,
        idle: &Idle,
        cancel: &CancellationToken,
    ) -> Result<Option<Retired>, ScmFailure> {
        let places = idle.sessions.places().await?;
        if record.state != "ready" || is_pinned(record) || self.lease_holds(lease) || owner_works_in(record, &places) || record.created_at > idle.before {
            return Ok(None);
        }
        if worked_in(std::slice::from_ref(record), &places).values().any(|at| *at > idle.before) {
            return Ok(None);
        }
        self.assert_recovery_stores_clear(record, cancel).await?;
        let (common, path, before) = (PathBuf::from(&record.repo_common_dir), PathBuf::from(&record.path), idle.before);
        let found = on_lane(self.scm().lane, cancel, move || {
            let admin = registration_of(&common, &path)?;
            let ours = match std::fs::read_to_string(admin.join("locked")) {
                Ok(reason) => lock_reason_is_ours(&reason),
                // A drop that was cut off had unlocked it.
                Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            };
            let branch = std::fs::read_to_string(admin.join("HEAD")).ok()?.trim().strip_prefix("ref: refs/heads/")?.to_owned();
            let settings = std::fs::metadata(admin.join("config.worktree")).is_ok_and(|meta| meta.len() > 0);
            (ours && !settings && admin_written(&admin) <= before && operation_in_progress(&admin).is_none()).then_some((admin, branch))
        })
        .await?;
        let Some((admin, branch)) = found else { return Ok(None) };
        let cwd = repo_cwd(record);
        let Some(head) = self.branch_commit(&cwd, &branch, cancel).await? else { return Ok(None) };
        // Staged content lies in the registration alone.
        let folder = format!("--git-dir={}", admin.to_string_lossy());
        let staged = self.scm().git.outcome(cancel, &cwd, &[&folder, "diff-index", "--cached", "--quiet", &head, "--"], &no_index_refresh()).await?;
        if !staged.success() {
            return Ok(None);
        }
        let mut decided = record.clone();
        decided.extra.insert("deleting".into(), json!({ "retire": { "branch": branch, "head": head } }));
        Ok(Self::retired_entry(&decided))
    }

    /// Retires a leftover and drops its registration; no folder is touched. `false`, with nothing written: the folder is there again,
    /// or another works on it.
    pub(crate) async fn drop_leftover(&self, entry: Retired, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let record = entry.record.clone();
        let Some(_held) = answered(PathLock::acquire(self.scm().lane, Path::new(&record.path), cancel).await)? else { return Ok(false) };
        let (mark, common, path) = (store_mark(self.data_dir()), PathBuf::from(&record.repo_common_dir), PathBuf::from(&record.path));
        let dropped = self
            .with_registry(cancel, move |registry| {
                let Some(locked) = registration_of(&common, &path).map(|admin| admin.join("locked")) else { return Ok(false) };
                if !is_gone_from(&mark, &path) {
                    return Ok(false);
                }
                // Unlocked first: cut off after this, the prune of the next pass still ends the registration.
                let reason = std::fs::read(&locked).ok();
                if reason.is_some() {
                    std::fs::remove_file(&locked)?;
                }
                if let Err(error) = registry.retire(entry) {
                    if let Some(reason) = reason {
                        std::fs::write(&locked, reason)?;
                    }
                    return Err(error);
                }
                prune_registration(&mark, &common, &path, true);
                Ok(true)
            })
            .await?;
        if dropped {
            for (name, error) in self.run_root_cleanups(&record, |cleanup| !cleanup.only_when_given_up()).await {
                tracing::warn!(id = %record.id, "worktree cleanup {name}: {error}");
            }
            self.sizes().forget(Path::new(&record.path));
            self.remove_owner_lease(&record, cancel).await?;
            self.prune_empty_repo_root(&record.repo_common_dir, cancel).await?;
        }
        Ok(dropped)
    }
    /// A record in `deleting`: a snapshot's unfinished deletion (whatever entered the surviving
    /// folder since still keeps it), an interrupted automatic removal (put back, never resumed
    /// blindly), or a decided deletion, finished unless work came into the folder since.
    async fn resume_deletion(&self, record: &mut WorktreeRecord, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        if Self::is_automatic(record) {
            match self.settle_automatic(record, cancel).await? {
                Some(deletion) => Self::report_deletion(report, record, &deletion),
                None => keep(report, record, "in-use"),
            }
            return Ok(());
        }
        let snapshot = is_snapshot(record);
        let _users = match self.hold_users(record, false).await {
            Ok(users) => users,
            Err(error) if error.code() == Some(errors::WORKTREE_BUSY_JOBS) => {
                keep(report, record, if snapshot { "snapshot-in-use" } else { "in-use" });
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if snapshot {
            let Some(grant) = self.take_snapshot(record).await? else {
                keep(report, record, "snapshot-in-use");
                return Ok(());
            };
            let deletion = self.finish_deletion(record, cancel).await;
            self.leave_snapshot(record, grant, deletion.as_ref().is_ok_and(|d| d.removed)).await;
            Self::report_deletion(report, record, &deletion?);
            return Ok(());
        }
        if self.worked_in_since(record, cancel).await? {
            self.take_back_deletion(record, cancel).await?;
            keep(report, record, "changed");
            return Ok(());
        }
        let deletion = self.finish_deletion(record, cancel).await?;
        Self::report_deletion(report, record, &deletion);
        Ok(())
    }

    /// A snapshot is read-only and turn-scoped: once its turn ended it goes, whatever
    /// autoCleanup says and whatever was changed in it. A worker or shell still running in it keeps it too.
    async fn reap_snapshot(
        &self,
        record: &mut WorktreeRecord,
        options: &ReconcileOptions,
        report: &mut ReconcileReport,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        let users = if self.snapshot_holder_live(record, &options.live, cancel).await? {
            None
        } else {
            match self.hold_users(record, false).await {
                Ok(users) => Some(users),
                Err(error) if error.code() == Some(errors::WORKTREE_BUSY_JOBS) => None,
                Err(error) => return Err(error),
            }
        };
        let taken = if users.is_some() { self.take_snapshot(record).await? } else { None };
        let Some(grant) = taken else {
            keep(report, record, "snapshot-in-use");
            return Ok(());
        };
        let deleted: Result<crate::worktree::removal::Deletion, ScmFailure> = async {
            self.assert_recovery_stores_clear(record, cancel).await?;
            record.state = "deleting".into();
            record.extra.insert("deleting".into(), json!({ "force": true, "startedAt": now_ms(), "remaining": [] }));
            self.put_record(cancel, record.clone()).await?;
            self.finish_deletion(record, cancel).await
        }
        .await;
        self.leave_snapshot(record, grant, deleted.as_ref().is_ok_and(|d| d.removed)).await;
        Self::report_deletion(report, record, &deleted?);
        Ok(())
    }

    /// Takes a snapshot for its removal: no command is admitted into it from here, and its folder is held against its
    /// consumers. `None`: a command or a consumer is still in it, or another removal has it.
    async fn take_snapshot(&self, record: &WorktreeRecord) -> Result<Option<Option<crate::worktree::activity::Grant>>, ScmFailure> {
        let ledger = self.ledger();
        if !ledger.begin_removal(&record.id) {
            return Ok(None);
        }
        match self.hold_folder(record).await {
            Ok(grant) => Ok(Some(grant)),
            Err(error) => {
                ledger.end_removal(&record.id);
                if snapshot_in_use(&error) { Ok(None) } else { Err(error) }
            }
        }
    }

    /// Gives a taken snapshot back; one that was removed is forgotten.
    async fn leave_snapshot(&self, record: &WorktreeRecord, grant: Option<crate::worktree::activity::Grant>, removed: bool) {
        self.release_folder(grant).await;
        let ledger = self.ledger();
        ledger.end_removal(&record.id);
        if removed {
            ledger.forget(&record.id);
        }
    }
}

fn keep(report: &mut ReconcileReport, record: &WorktreeRecord, reason: &str) {
    report.kept.push(json!({ "id": record.id, "reason": reason }));
}

use mixdog_rt::time::now_ms;
