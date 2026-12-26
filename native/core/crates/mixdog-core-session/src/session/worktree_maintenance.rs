//! The managed-worktree maintenance the session runtime drives: the startup reconcile, the hourly
//! cleanup, the room it makes on a full volume, a deleted session's cleanup and the archive marks.
//! The policy and every removal are `mixdog-scm`'s [`Worktrees`]; this layer supplies what only the
//! session runtime knows: the sessions of this process, read again before each removal, and the
//! stored sessions, favorites, activity and background jobs ([`SessionSource`]).

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use mixdog_core_base::maintenance::Clock;
use mixdog_core_base::maintenance::ErrorSink;
use mixdog_core_base::maintenance::MaintenanceSchedule;
use mixdog_core_base::maintenance::TaskFn;
use mixdog_core_base::maintenance::TaskOptions;
use mixdog_core_base::maintenance::TaskRegistration;
use mixdog_js::json_stringify;
use mixdog_js::slice_utf16;
use mixdog_rt::CancellationToken;
use mixdog_rt::TaskClass;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::worktree::maintenance::CleanupOptions;
use mixdog_scm::worktree::maintenance::SessionSource;
use mixdog_scm::worktree::manager::Worktrees;
use serde_json::Value;

const CLEANUP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const CLEANUP_INITIAL_DELAY: Duration = Duration::from_secs(3 * 60);

/// The ids of every session open in this process.
pub type LiveSessions = Arc<dyn Fn() -> HashSet<String> + Send + Sync>;

/// Stops the snapshot cleanups still retrying for a session (every session's with `None`).
pub type CancelSnapshotCleanups = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// Tells the user, once per data directory, that so many worktrees are about to be removed for the first time.
pub type FirstRemovalNotice = Arc<dyn Fn(usize) + Send + Sync>;

#[derive(Clone)]
pub struct WorktreeMaintenance {
    worktrees: Arc<Worktrees>,
    sessions: Arc<dyn SessionSource>,
    live: LiveSessions,
    cancel_snapshot_cleanups: CancelSnapshotCleanups,
    first_removal: FirstRemovalNotice,
    /// Held by the pass that runs: one at a time in this process.
    pass: Arc<tokio::sync::Mutex<()>>,
}

fn count(report: &Value, key: &str) -> usize {
    report.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

/// The removals that did not finish, each with what blocks it.
fn incomplete_ids(report: &Value) -> Vec<String> {
    let text = |item: &Value, key: &str| item.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
    let blocked = |item: &Value| {
        let left = item.get("remaining").and_then(Value::as_array)?.first()?;
        let what = text(left, "path").or_else(|| text(left, "name")).or_else(|| text(left, "kind"))?;
        Some(match text(left, "error") {
            Some(error) => format!("{what}: {error}"),
            None => what,
        })
    };
    report
        .get("kept")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| matches!(item.get("reason").and_then(Value::as_str), Some("incomplete" | "deleting")))
        .map(|item| {
            let id = text(item, "id").unwrap_or_default();
            blocked(item).map_or_else(|| id.clone(), |blocker| format!("{id} blocked by {blocker}"))
        })
        .collect()
}

/// The line the daemon logs after the startup reconcile; `None` when nothing happened.
pub fn startup_summary(report: &Value) -> Option<String> {
    let (removed, recovered, pruned) = (count(report, "removed"), count(report, "recovered"), count(report, "pruned"));
    let incomplete = incomplete_ids(report).len();
    let errors = count(report, "errors");
    if removed + recovered + pruned == 0 && incomplete == 0 && errors == 0 {
        return None;
    }
    let mut line = format!("worktree reconcile: removed {removed}, recovered {recovered}, pruned {pruned}, incomplete {incomplete}, errors {errors}");
    if errors > 0 {
        let failures = json_stringify(report.get("errors").unwrap_or(&Value::Null));
        line.push(' ');
        line.push_str(&slice_utf16(&failures, 2000));
    }
    Some(line)
}

/// The line the daemon logs after the periodic cleanup; `None` when nothing happened.
pub fn cleanup_summary(report: &Value) -> Option<String> {
    let (removed, freed, errors) = (count(report, "removed"), count(report, "reproducible"), count(report, "errors"));
    let incomplete = incomplete_ids(report);
    if removed == 0 && freed == 0 && errors == 0 && incomplete.is_empty() {
        return None;
    }
    let ids = if incomplete.is_empty() { String::new() } else { format!(" ({})", incomplete.join(", ")) };
    let freed = if freed == 0 { String::new() } else { format!(", dependencies and caches freed in {freed}") };
    Some(format!("worktree cleanup: removed {removed}{freed}, incomplete {}{ids}, errors {errors}", incomplete.len()))
}

#[async_trait::async_trait]
impl mixdog_core_base::disk_watch::Reclaim for WorktreeMaintenance {
    async fn reclaim_for_space(&self, cancel: &CancellationToken) -> u64 {
        Self::reclaim_for_space(self, cancel).await
    }
}

impl WorktreeMaintenance {
    pub fn new(worktrees: Arc<Worktrees>, sessions: Arc<dyn SessionSource>, live: LiveSessions, cancel_snapshot_cleanups: CancelSnapshotCleanups) -> Self {
        let first_removal: FirstRemovalNotice =
            Arc::new(|count| tracing::info!("worktree cleanup: {count} unused worktrees are removed at the next hourly pass (Settings, Worktrees)"));
        Self { worktrees, sessions, live, cancel_snapshot_cleanups, first_removal, pass: Arc::default() }
    }

    /// Where the notice before the very first automatic removal goes; the log without one.
    pub fn with_first_removal_notice(mut self, notice: FirstRemovalNotice) -> Self {
        self.first_removal = notice;
        self
    }

    /// Every session open here counts as live, read again right before each removal (one that
    /// opened meanwhile keeps its folder).
    fn options(&self) -> CleanupOptions {
        CleanupOptions { live: (self.live)(), current_live: self.live.clone(), notice: self.first_removal.clone(), ..CleanupOptions::default() }
    }

    /// One pass at a time, on a task of its own: a caller that stops waiting leaves no folder held by
    /// a removal cut off in the middle; `cancel` ends it between two steps.
    async fn one_pass<T, F>(&self, cancel: &CancellationToken, pass: impl FnOnce(Self, CancellationToken) -> F) -> Result<T, ScmFailure>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, ScmFailure>> + Send + 'static,
    {
        let (turn, stop, work) = (self.pass.clone(), cancel.clone(), pass(self.clone(), cancel.clone()));
        let running = mixdog_rt::spawn("worktree.cleanup", TaskClass::Work, async move {
            let _turn = tokio::select! {
                () = stop.cancelled() => return Err(ScmFailure::Cancelled),
                turn = turn.lock_owned() => turn,
            };
            work.await
        });
        running.await.map_err(|error| ScmFailure::git(format!("the worktree cleanup ended early: {error}")))?
    }

    /// Daemon startup, off the boot path: resume interrupted deletions and creations, release
    /// stale leases, prune stale registrations; with autoCleanup on, also the automatic
    /// cleanup.
    pub async fn reconcile_at_startup(&self, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        self.one_pass(cancel, |this, cancel| async move { this.worktrees.reconcile_at_startup(&this.sessions, &this.options(), &cancel).await }).await
    }

    /// The hourly cleanup (the idle limits and archive rules once the desktop's favorites are
    /// known). It runs beside working sessions: what uses a folder is asked right before it goes.
    pub async fn run_cleanup(&self, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        self.one_pass(cancel, |this, cancel| async move { this.worktrees.run_worktree_cleanup(&this.sessions, &this.options(), &cancel).await }).await
    }

    /// Makes room on a volume that runs out of it: merged, clean worktrees, and the reproducible
    /// folders of the others, after one hour without a use. A first removal is told, not kept
    /// waiting. Answers the bytes freed.
    pub async fn reclaim_for_space(&self, cancel: &CancellationToken) -> u64 {
        let freed =
            self.one_pass(cancel, |this, cancel| async move { this.worktrees.reclaim_idle_worktrees(&this.sessions, &this.options(), &cancel).await }).await;
        freed.unwrap_or_else(|error| {
            if !matches!(error, ScmFailure::Cancelled) {
                tracing::warn!("worktree space: nothing more could be freed: {error}");
            }
            0
        })
    }

    /// The daemon's worktree jobs: the startup reconcile, off the boot path,
    /// and the `worktree-cleanup` task on `schedule` (due 3 minutes after this call, then
    /// hourly, whatever else runs). Both report through `log`; `schedule` must be ticking
    /// (`MaintenanceSchedule::start`).
    pub fn start(self: &Arc<Self>, schedule: &Arc<MaintenanceSchedule>, clock: &Clock, log: ErrorSink, cancel: CancellationToken) -> TaskRegistration {
        let (reconcile, log_reconcile) = (self.clone(), log.clone());
        drop(mixdog_rt::spawn("worktree.reconcile", TaskClass::Work, async move {
            // Node's reconcile takes no signal and runs to its end: the core's stop does not cancel it.
            match reconcile.reconcile_at_startup(&CancellationToken::new()).await {
                Ok(report) => {
                    if let Some(line) = startup_summary(&report) {
                        log_reconcile(&line);
                    }
                }
                Err(error) => log_reconcile(&format!("worktree reconcile failed: {error}")),
            }
        }));
        let cleanup = self.clone();
        let (log_cleanup, log_error) = (log.clone(), log);
        let run: TaskFn = Arc::new(move || {
            let (cleanup, log, cancel) = (cleanup.clone(), log_cleanup.clone(), cancel.clone());
            async move {
                let report = cleanup.run_cleanup(&cancel).await.map_err(|e| e.to_string())?;
                if let Some(line) = cleanup_summary(&report) {
                    log(&line);
                }
                Ok(())
            }
            .boxed()
        });
        let on_error: ErrorSink = Arc::new(move |error| log_error(&format!("worktree cleanup failed: {error}")));
        schedule.register_task(
            "worktree-cleanup",
            run,
            TaskOptions { interval: CLEANUP_INTERVAL, initial_delay: CLEANUP_INITIAL_DELAY, on_error: Some(on_error), needs_idle: false },
            clock(),
        )
    }

    /// After `session_id` was deleted: its snapshots go with it, so no turn cleanup keeps
    /// retrying them, and autoCleanup removes its clean, merged worktree. `None`: it had none.
    pub async fn cleanup_deleted_session(&self, session_id: &str, cancel: &CancellationToken) -> Result<Option<Value>, ScmFailure> {
        (self.cancel_snapshot_cleanups)(Some(session_id));
        self.worktrees.cleanup_deleted_session_worktree(session_id, cancel).await
    }

    /// Archived (or restored) sessions: autoCleanup and cleanupArchived decide whether their
    /// worktrees become disposable.
    pub async fn set_archived_session_worktrees(&self, session_ids: &HashSet<String>, archived: bool, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        self.worktrees.set_archived_session_worktrees(session_ids, archived, cancel).await
    }
}
