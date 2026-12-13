//! Turn-scoped undo work controller: queries affected work and descendants, acquires a scoped
//! admission fence, durably suppresses completion wakes of discarded work, cancels affected
//! assignments and shell trees with real exit barriers, and reports honest per-item outcomes.
//!
//! Actor integration note: `actor.rs`, `handle.rs`, and `run.rs` are not edited by this module.
//! During an undo operation the actor should:
//! 1. Call [`UndoWorkController::stop_turns`] for `(origin_thread, removed_turns, stop_id)`.
//! 2. Treat `!report.all_confirmed()` (any `Unconfirmed`, `UnavailableAfterRestart`, or
//!    `UnknownLegacyOwnership` entry) as a blocker before removing conversation turns.
//! 3. Append a `Record::WorkStop(WorkStopPhase::Stopped)` record built from
//!    [`UndoWorkController::work_stop_record_body`] to the thread's own log so queued
//!    `completion_*` entries are durably stripped across restarts.
//! 4. In `actor.rs` (`task_notification` and restored queue drain), check
//!    `directory.provenance().is_completion_suppressed(thread, task_id, qid)` so any persisted
//!    or late wake for discarded work is dropped while unrelated wakes proceed.
//! 5. Propagate `AgentTurn.hooks.parent_task_id` into `ToolContext.options.parent_task_id`
//!    (in addition to the live `(worker_session_id, worker_turn_id)` mapping already bound by
//!    `SessionTurns::turn` and `WorkerTurns::turn_started`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use mixdog_agent::agent_tool::board::{CancelNotice, JobBoard};
use mixdog_agent::agent_tool::flow::worker_turns::WorkerTurns;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::{CallContext, CoreRequest};
use mixdog_core_api::ids::{Method, OpId, ThreadId, TurnId};
use mixdog_core_api::work_provenance::{
    LaunchProvenance, ScopedStopReport, StopOutcome, SuppressionTarget, WorkKind, WorkProvenance, WorkState, WorkStopEntry,
};
use mixdog_tools::exec::ShellControl;
use serde_json::{Value, json};

use crate::session::agent_registry::flow::SessionTurns;
use crate::session::agent_registry::{AgentRegistry, CancelScope};
use crate::session::{Clock, SessionDirectory};

/// Upper bound for each asynchronous stop barrier (`JobBoard::wait_settled`,
/// `SessionTurns::wait_unstarts`, and `abort_and_await_worker_turn`). None of those event waits
/// carries an internal timeout, so without a bound a single wedged worker or non-cooperative tool
/// would hold undo's `Stopping` phase forever. 15 s gives cooperative cancellation, tool teardown,
/// and durability flushes room to settle cleanly before reporting `StopOutcome::Unconfirmed` and
/// surfacing `NeedsAttention(BackgroundWorkNotStopped)` to the user.
pub(crate) const DEFAULT_BARRIER_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const UNDO_CANCEL_REASON: &str = "undo-scoped-cancel";

/// A stop whose settlement could not be stored: the provenance may still show the work running, so it is not confirmed.
fn unrecorded(task_id: &str, error: &impl std::fmt::Display) -> StopOutcome {
    StopOutcome::Unconfirmed { reason: format!("{error}; the stop of {task_id} could not be recorded") }
}

/// Coordinates turn-scoped query, admission-fenced cancellation, real exit barriers, honest
/// blocker reporting, and durable wake suppression for "undo to this point".
pub struct UndoWorkController {
    provenance: Arc<dyn WorkProvenance>,
    directory: Arc<SessionDirectory>,
    board: JobBoard,
    shells: Arc<ShellControl>,
    turns: Option<Arc<SessionTurns>>,
    worker_turns: Option<WorkerTurns>,
    registry: Option<Arc<AgentRegistry>>,
    clock: Arc<dyn Clock>,
    barrier_timeout: Duration,
}

impl UndoWorkController {
    pub fn new(
        provenance: Arc<dyn WorkProvenance>,
        directory: Arc<SessionDirectory>,
        board: JobBoard,
        shells: Arc<ShellControl>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { provenance, directory, board, shells, turns: None, worker_turns: None, registry: None, clock, barrier_timeout: DEFAULT_BARRIER_TIMEOUT }
    }

    pub fn with_session_turns(mut self, turns: Arc<SessionTurns>) -> Self {
        self.turns = Some(turns);
        self
    }

    pub fn with_worker_turns(mut self, worker_turns: WorkerTurns) -> Self {
        self.worker_turns = Some(worker_turns);
        self
    }

    pub fn with_registry(mut self, registry: Arc<AgentRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    pub fn with_barrier_timeout(mut self, timeout: Duration) -> Self {
        self.barrier_timeout = timeout;
        self
    }

    pub fn barrier_timeout(&self) -> Duration {
        self.barrier_timeout
    }

    pub fn provenance(&self) -> &Arc<dyn WorkProvenance> {
        &self.provenance
    }

    fn now_ms(&self) -> u64 {
        self.clock.now_ms().max(0) as u64
    }

    /// Settles `task_id` as `state` at `at_ms`: confirmed stopped once the settlement is stored.
    async fn settled_stop(&self, task_id: &str, state: WorkState, at_ms: u64) -> StopOutcome {
        match self.provenance.settle(task_id, state, at_ms).await {
            Ok(()) => StopOutcome::ConfirmedStopped,
            Err(error) => unrecorded(task_id, &error),
        }
    }

    /// Query all work launched by `(origin_thread, turns)` plus transitive descendants, including
    /// work admitted before its tool-result row existed.
    pub fn query_affected(&self, origin_thread: &str, turns: &[String]) -> Vec<LaunchProvenance> {
        self.provenance.query_affected(mixdog_js::js_trim(origin_thread), turns)
    }

    /// Build a `Record::WorkStop(WorkStopPhase::Stopped)` body compatible with
    /// [`mixdog_store::work_stops::apply`] for the actor to fold into the thread's log.
    pub fn work_stop_record_body(&self, origin_thread: &str, turns: &[String], report: &ScopedStopReport) -> Value {
        let task_set: HashSet<&str> = report.suppressed_tasks.iter().map(String::as_str).collect();
        let suppressed: Vec<_> =
            self.provenance.suppressed_for_owner(origin_thread).into_iter().filter(|item| task_set.contains(item.task_id.as_str())).collect();
        mixdog_store::work_provenance::WorkProvenanceStore::work_stop_record_body(origin_thread, turns, &suppressed)
    }

    /// Scoped stop under an admission fence:
    /// 1. Atomically fences `(origin_thread, turns)` and all affected tasks/descendants.
    /// 2. Durably suppresses completion wakes for affected tasks and removes already-queued
    ///    suppressed `completion_*` entries from the live thread queue.
    /// 3. Cancels affected work descendants-first, awaiting real worker exit and confirmed
    ///    process-tree / survivor termination. Never cancels unrelated earlier assignments on a
    ///    pooled worker, the whole pooled worker, or another session's work.
    /// 4. Reports `UnknownLegacyOwnership` for live work owned by `origin_thread` that lacks turn
    ///    provenance, `UnavailableAfterRestart` for pre-restart unsettled work, and `Unconfirmed`
    ///    whenever exit/termination cannot be proved.
    pub async fn stop_turns(&self, origin_thread: &str, turns: &[String], stop_id: &str) -> ScopedStopReport {
        let origin = mixdog_js::js_trim(origin_thread).to_owned();
        let mut report = ScopedStopReport {
            origin_thread: origin.clone(),
            turns: turns.to_vec(),
            entries: Vec::new(),
            suppressed_tasks: Vec::new(),
            suppressed_qids: Vec::new(),
        };
        if origin.is_empty() || turns.is_empty() {
            return report;
        }

        let (fence, initial_affected) = self.provenance.acquire_fence(&origin, turns);
        let mut owned_cancel_scopes: Vec<CancelScope> = Vec::new();
        let mut fenced_owned_workers: HashSet<String> = HashSet::new();
        let mut evaluated: HashMap<String, WorkStopEntry> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut suppressed_task_set: HashSet<String> = HashSet::new();
        let mut suppressed_qid_set: HashSet<String> = HashSet::new();
        let mut seeded_initial = Some(initial_affected);

        loop {
            let mut batch = self.provenance.query_affected(&origin, turns);
            if let Some(initial) = seeded_initial.take() {
                let mut seen_ids: HashSet<String> = batch.iter().map(|r| r.task_id.clone()).collect();
                for rec in initial {
                    if seen_ids.insert(rec.task_id.clone()) {
                        batch.push(rec);
                    }
                }
            }

            let pending: Vec<LaunchProvenance> = batch.into_iter().filter(|rec| !evaluated.contains_key(&rec.task_id)).collect();
            if pending.is_empty() {
                break;
            }

            let new_ids: Vec<String> = pending.iter().map(|r| r.task_id.clone()).collect();
            fence.extend_tasks(&new_ids);

            // Fence only worker sessions that were freshly created by an affected spawn; never
            // fence or close a pooled worker that merely received a send.
            if let Some(registry) = &self.registry {
                let newly_owned: Vec<String> = pending
                    .iter()
                    .filter(|rec| rec.owns_worker_session)
                    .filter_map(|rec| rec.worker_session_id.clone())
                    .filter(|ws| !ws.is_empty() && fenced_owned_workers.insert(ws.clone()))
                    .collect();
                if !newly_owned.is_empty() {
                    owned_cancel_scopes.push(registry.begin_cancellation(&newly_owned));
                }
            }

            // Durably persist completion-wake suppression BEFORE sending cancel signals so any
            // concurrent or late completion is dropped immediately.
            let mut targets = Vec::new();
            for rec in &pending {
                targets.push(SuppressionTarget { task_id: rec.task_id.clone(), owner_thread: rec.origin_thread.clone() });
                if rec.origin_thread != origin {
                    targets.push(SuppressionTarget { task_id: rec.task_id.clone(), owner_thread: origin.clone() });
                }
            }
            let suppression_error = match self.provenance.suppress_completions(stop_id, &targets, self.now_ms()).await {
                Ok(suppressed) => {
                    for sup in suppressed {
                        if suppressed_task_set.insert(sup.task_id.clone()) {
                            report.suppressed_tasks.push(sup.task_id.clone());
                        }
                        if suppressed_qid_set.insert(sup.completion_qid.clone()) {
                            report.suppressed_qids.push(sup.completion_qid.clone());
                        }
                        self.remove_queued_completion(&sup.owner_thread, &sup.completion_qid).await;
                    }
                    None
                }
                Err(error) => Some(error.to_string()),
            };

            let sorted = sort_descendants_first(&pending);
            for rec in sorted {
                let outcome = if let Some(ref err) = suppression_error {
                    StopOutcome::Unconfirmed { reason: format!("could not durably suppress completion wakes before stopping {}: {err}", rec.task_id) }
                } else {
                    self.stop_one(&rec).await
                };
                if !evaluated.contains_key(&rec.task_id) {
                    order.push(rec.task_id.clone());
                }
                let label = rec.label.clone().filter(|s| !s.is_empty()).or_else(|| match rec.kind {
                    WorkKind::ShellJob => self.shells.tasks().get(&rec.task_id).map(|row| row.command).filter(|s| !s.is_empty()),
                    WorkKind::AgentTask => None,
                });
                evaluated.insert(
                    rec.task_id.clone(),
                    WorkStopEntry {
                        task_id: rec.task_id.clone(),
                        kind: rec.kind,
                        origin_thread: rec.origin_thread.clone(),
                        turn_id: rec.turn_id.clone(),
                        tool_call_id: rec.tool_call_id.clone(),
                        parent_task_id: rec.parent_task_id.clone(),
                        worker_session_id: rec.worker_session_id.clone(),
                        label,
                        outcome,
                    },
                );
            }
        }

        // Attribute live/held shell jobs (including foreground shells whose kill was unconfirmed
        // and carry their turn attribution on the live `Job` rather than in `WorkProvenance`),
        // and report unknown legacy ownership only for live shells with no turn attribution.
        let origin_tid = ThreadId::from(origin.as_str());
        for shell_id in self.shells.live_job_ids_for_owner(&origin_tid) {
            if evaluated.contains_key(&shell_id) {
                continue;
            }
            let prov = self.provenance.get(&shell_id).or_else(|| self.shells.runtime().get_by_id(&shell_id).and_then(|job| job.provenance()));
            if let Some(ref p) = prov
                && let Some(turn_id) = p.turn_id.as_deref().filter(|s| !s.is_empty())
            {
                let affected_by_turn = turns.iter().any(|t| t == turn_id);
                let affected_by_parent = p.parent_task_id.as_deref().is_some_and(|parent| evaluated.contains_key(parent));
                if affected_by_turn || affected_by_parent {
                    let outcome = self.shells.stop_task_scoped(&shell_id, &origin_tid, false).await;
                    order.push(shell_id.clone());
                    let label = p
                        .label
                        .clone()
                        .filter(|s| !s.is_empty())
                        .or_else(|| self.shells.tasks().get(&shell_id).map(|row| row.command).filter(|s| !s.is_empty()));
                    evaluated.insert(
                        shell_id.clone(),
                        WorkStopEntry {
                            task_id: shell_id.clone(),
                            kind: WorkKind::ShellJob,
                            origin_thread: origin.clone(),
                            turn_id: Some(turn_id.to_owned()),
                            tool_call_id: p.tool_call_id.clone(),
                            parent_task_id: p.parent_task_id.clone(),
                            worker_session_id: None,
                            label,
                            outcome,
                        },
                    );
                }
                continue;
            }
            order.push(shell_id.clone());
            let label = prov
                .as_ref()
                .and_then(|p| p.label.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| self.shells.tasks().get(&shell_id).map(|row| row.command).filter(|s| !s.is_empty()));
            evaluated.insert(
                shell_id.clone(),
                WorkStopEntry {
                    task_id: shell_id.clone(),
                    kind: WorkKind::ShellJob,
                    origin_thread: origin.clone(),
                    turn_id: None,
                    tool_call_id: prov.as_ref().and_then(|p| p.tool_call_id.clone()),
                    parent_task_id: prov.as_ref().and_then(|p| p.parent_task_id.clone()),
                    worker_session_id: None,
                    label,
                    outcome: StopOutcome::UnknownLegacyOwnership { reason: format!("live shell job {shell_id} on {origin} has no turn launch provenance") },
                },
            );
        }

        // Also attribute any live/held foreground shell on affected worker sessions.
        let affected_workers: Vec<(String, HashSet<String>)> = {
            let mut by_worker: HashMap<String, HashSet<String>> = HashMap::new();
            for entry in evaluated.values() {
                if let Some(ws) = entry.worker_session_id.as_deref().filter(|s| !s.is_empty() && *s != origin.as_str()) {
                    let set = by_worker.entry(ws.to_owned()).or_default();
                    if let Some(tid) = entry.turn_id.as_deref().filter(|s| !s.is_empty()) {
                        set.insert(tid.to_owned());
                    }
                    if let Some(rec) = self.provenance.get(&entry.task_id)
                        && let Some(wtid) = rec.worker_turn_id.as_deref().filter(|s| !s.is_empty())
                    {
                        set.insert(wtid.to_owned());
                    }
                }
            }
            by_worker.into_iter().collect()
        };
        for (worker_id, worker_turns) in affected_workers {
            let worker_tid = ThreadId::from(worker_id.as_str());
            for shell_id in self.shells.live_job_ids_for_owner(&worker_tid) {
                if evaluated.contains_key(&shell_id) {
                    continue;
                }
                let prov = self.provenance.get(&shell_id).or_else(|| self.shells.runtime().get_by_id(&shell_id).and_then(|job| job.provenance()));
                if let Some(ref p) = prov {
                    let affected_by_parent = p.parent_task_id.as_deref().is_some_and(|parent| evaluated.contains_key(parent));
                    let affected_by_turn = p.turn_id.as_deref().is_some_and(|tid| worker_turns.contains(tid));
                    if affected_by_parent || affected_by_turn {
                        let outcome = self.shells.stop_task_scoped(&shell_id, &worker_tid, false).await;
                        order.push(shell_id.clone());
                        let label = p
                            .label
                            .clone()
                            .filter(|s| !s.is_empty())
                            .or_else(|| self.shells.tasks().get(&shell_id).map(|row| row.command).filter(|s| !s.is_empty()));
                        evaluated.insert(
                            shell_id.clone(),
                            WorkStopEntry {
                                task_id: shell_id.clone(),
                                kind: WorkKind::ShellJob,
                                origin_thread: worker_id.clone(),
                                turn_id: p.turn_id.clone(),
                                tool_call_id: p.tool_call_id.clone(),
                                parent_task_id: p.parent_task_id.clone(),
                                worker_session_id: Some(worker_id.clone()),
                                label,
                                outcome,
                            },
                        );
                    }
                }
            }
        }

        let scope = Scope { caller_session_id: Some(origin.clone()), host_pid: None };
        for job in self.board.list_jobs(&scope) {
            if evaluated.contains_key(&job.task_id) {
                continue;
            }
            if !self.board.is_active(&job.task_id) {
                continue;
            }
            let prov = self.provenance.get(&job.task_id);
            if prov.as_ref().and_then(|p| p.turn_id.as_deref()).is_none() {
                order.push(job.task_id.clone());
                let label = job
                    .meta
                    .agent
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| job.meta.tag.clone().filter(|s| !s.is_empty()))
                    .or_else(|| job.label.clone().filter(|s| !s.is_empty()))
                    .or_else(|| prov.as_ref().and_then(|p| p.label.clone()).filter(|s| !s.is_empty()));
                evaluated.insert(
                    job.task_id.clone(),
                    WorkStopEntry {
                        task_id: job.task_id.clone(),
                        kind: WorkKind::AgentTask,
                        origin_thread: origin.clone(),
                        turn_id: None,
                        tool_call_id: prov.as_ref().and_then(|p| p.tool_call_id.clone()),
                        parent_task_id: prov.as_ref().and_then(|p| p.parent_task_id.clone()),
                        worker_session_id: job.meta.session_id.clone(),
                        label,
                        outcome: StopOutcome::UnknownLegacyOwnership {
                            reason: format!("live agent task {} on {origin} has no turn launch provenance", job.task_id),
                        },
                    },
                );
            }
        }

        for rec in self.provenance.list_for_thread(&origin) {
            if evaluated.contains_key(&rec.task_id) {
                continue;
            }
            if rec.turn_id.is_none() && !rec.state.is_terminal() {
                let is_prior_runtime = !rec.runtime_id.is_empty() && rec.runtime_id != self.provenance.runtime_id();
                let outcome = if rec.kind == WorkKind::AgentTask
                    && is_prior_runtime
                    && rec.operation.as_deref() != Some("queued-send")
                    && !self.board.is_active(&rec.task_id)
                {
                    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                    match self.provenance.settle(&rec.task_id, WorkState::Failed, now_ms).await {
                        Ok(()) => continue,
                        Err(error) => unrecorded(&rec.task_id, &error),
                    }
                } else {
                    StopOutcome::UnknownLegacyOwnership { reason: format!("legacy provenance record {} on {origin} lacks turn attribution", rec.task_id) }
                };
                order.push(rec.task_id.clone());
                evaluated.insert(
                    rec.task_id.clone(),
                    WorkStopEntry {
                        task_id: rec.task_id.clone(),
                        kind: rec.kind,
                        origin_thread: rec.origin_thread.clone(),
                        turn_id: None,
                        tool_call_id: rec.tool_call_id.clone(),
                        parent_task_id: rec.parent_task_id.clone(),
                        worker_session_id: rec.worker_session_id.clone(),
                        label: rec.label.clone().filter(|s| !s.is_empty()),
                        outcome,
                    },
                );
            }
        }

        for id in order {
            if let Some(entry) = evaluated.remove(&id) {
                report.entries.push(entry);
            }
        }

        drop(owned_cancel_scopes);
        drop(fence);
        report
    }

    async fn stop_one(&self, record: &LaunchProvenance) -> StopOutcome {
        let latest = self.provenance.get(&record.task_id).unwrap_or_else(|| record.clone());
        let is_prior_runtime = !latest.runtime_id.is_empty() && latest.runtime_id != self.provenance.runtime_id();
        match latest.kind {
            WorkKind::ShellJob => {
                if latest.state.is_terminal()
                    && !latest.has_survivors
                    && self.shells.runtime().get_by_id(&latest.task_id).is_none()
                    && self.shells.hold(&latest.task_id).is_none()
                {
                    return StopOutcome::ConfirmedStopped;
                }
                self.shells.stop_task_scoped(&latest.task_id, &ThreadId::from(latest.origin_thread.as_str()), is_prior_runtime).await
            }
            WorkKind::AgentTask => {
                if latest.state.is_terminal() && !self.board.is_active(&latest.task_id) {
                    if let (Some(worker), Some(turn)) = (latest.worker_session_id.as_deref(), latest.worker_turn_id.as_deref())
                        && self.worker_turn_has_active_work(worker, turn)
                    {
                        return self.abort_and_await_worker_turn(&latest.task_id, worker, turn, None).await;
                    }
                    if latest.owns_worker_session
                        && let Some(worker) = latest.worker_session_id.as_deref().filter(|s| !s.is_empty())
                        && self.worker_session_has_active_work(worker)
                    {
                        return self.await_owned_worker_tools(&latest.task_id, worker, None).await;
                    }
                    return StopOutcome::ConfirmedStopped;
                }
                if latest.operation.as_deref() == Some("queued-send") {
                    return self.stop_queued_send(&latest).await;
                }
                if is_prior_runtime && !self.board.is_active(&latest.task_id) {
                    if let (Some(worker), Some(turn)) = (latest.worker_session_id.as_deref(), latest.worker_turn_id.as_deref())
                        && self.worker_turn_has_active_work(worker, turn)
                    {
                        return self.abort_and_await_worker_turn(&latest.task_id, worker, turn, None).await;
                    }
                    if latest.owns_worker_session
                        && let Some(worker) = latest.worker_session_id.as_deref().filter(|s| !s.is_empty())
                        && self.worker_session_has_active_work(worker)
                    {
                        return self.await_owned_worker_tools(&latest.task_id, worker, None).await;
                    }
                    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                    return self.settled_stop(&latest.task_id, WorkState::Failed, now_ms).await;
                }
                self.stop_agent_task(&latest).await
            }
        }
    }

    async fn stop_queued_send(&self, record: &LaunchProvenance) -> StopOutcome {
        if record.state == WorkState::Cancelled {
            return StopOutcome::ConfirmedStopped;
        }
        let Some(worker) = record.worker_session_id.as_deref().filter(|s| !s.is_empty()) else {
            return StopOutcome::Unconfirmed { reason: format!("queued send {} has no bound worker session id", record.task_id) };
        };
        let Some(queued_id) = record.queued_id.as_deref().filter(|s| !s.is_empty()) else {
            return StopOutcome::Unconfirmed { reason: format!("queued send {} has no queuedId to confirm scoped removal from {worker}", record.task_id) };
        };
        let thread = ThreadId::from(worker);
        let Some(handle) = self.directory.handle(&thread) else {
            return StopOutcome::Unconfirmed { reason: format!("worker session {worker} is not loaded to confirm removal of queued send {}", record.task_id) };
        };

        // Ask the worker actor to delete `queued_id` atomically rather than skipping when absent
        // from `cell.queued`: a missing entry may already have been dequeued and started a turn.
        let op = OpId::from(format!("undo-drop-queued:{queued_id}"));
        let req = CoreRequest {
            method: Method("thread/queue/delete"),
            params: json!({ "threadId": thread, "opId": op, "queuedId": queued_id, "restore": false }),
            op: Some(op),
            ctx: CallContext::internal("undo-scoped-stop"),
        };
        match handle.request(req).await {
            Ok(_) => {
                if let Some(wt) = &self.worker_turns {
                    wt.disarm_queued_task(worker, &record.task_id);
                }
                if handle.cell.queued.load().contains(queued_id) {
                    return StopOutcome::Unconfirmed { reason: format!("queued send {queued_id} remained in queue of {worker}") };
                }
                self.settled_stop(&record.task_id, WorkState::Cancelled, self.now_ms()).await
            }
            Err(mixdog_core_api::CoreError::QueuedEntryNotFound { .. }) => {
                // Already dequeued before we could remove it from the queue: confirm stopped ONLY
                // if we can identify and stop/await the worker turn that took it.
                if let Some((turn_id, board_task_id)) = self.worker_turns.as_ref().and_then(|wt| wt.active_turn_for_queued_task(worker, &record.task_id)) {
                    return self.stop_dequeued_worker_turn(&record.task_id, worker, &turn_id, Some(&board_task_id)).await;
                }
                let refreshed = self.provenance.get(&record.task_id).unwrap_or_else(|| record.clone());
                if let Some(turn_id) = refreshed.worker_turn_id.as_deref().filter(|s| !s.is_empty()) {
                    return self.stop_dequeued_worker_turn(&record.task_id, worker, turn_id, None).await;
                }
                let linked: Vec<LaunchProvenance> = self
                    .provenance
                    .list_for_thread(&record.origin_thread)
                    .into_iter()
                    .filter(|r| r.task_id != record.task_id && r.queued_id.as_deref() == Some(queued_id) && r.worker_session_id.as_deref() == Some(worker))
                    .collect();
                if !linked.is_empty() {
                    for rec in &linked {
                        let outcome = if rec.state.is_terminal() && !self.board.is_active(&rec.task_id) {
                            if let Some(turn_id) = rec.worker_turn_id.as_deref().filter(|s| !s.is_empty())
                                && self.worker_turn_has_active_work(worker, turn_id)
                            {
                                self.abort_and_await_worker_turn(&rec.task_id, worker, turn_id, None).await
                            } else {
                                StopOutcome::ConfirmedStopped
                            }
                        } else {
                            self.stop_agent_task(rec).await
                        };
                        if outcome.is_blocker() {
                            return outcome;
                        }
                    }
                    return self.settled_stop(&record.task_id, WorkState::Cancelled, self.now_ms()).await;
                }
                StopOutcome::Unconfirmed {
                    reason: format!(
                        "queued send {} ({queued_id}) was already dequeued from {worker} before removal and its worker turn could not be confirmed stopped",
                        record.task_id
                    ),
                }
            }
            Err(error) => StopOutcome::Unconfirmed { reason: format!("could not delete queued send {queued_id} on {worker}: {error:?}") },
        }
    }

    async fn stop_dequeued_worker_turn(&self, task_id: &str, worker_session_id: &str, worker_turn_id: &str, board_task_id: Option<&str>) -> StopOutcome {
        let pre_handle = self.directory.handle(&ThreadId::from(worker_session_id));
        if let Some(btid) = board_task_id {
            self.board.cancel(btid, UNDO_CANCEL_REASON, CancelNotice::Never);
        }
        let turn_outcome = self.abort_and_await_worker_turn(task_id, worker_session_id, worker_turn_id, pre_handle).await;
        if turn_outcome.is_blocker() {
            return turn_outcome;
        }
        if let Some(btid) = board_task_id {
            if self.board.is_active(btid) {
                match mixdog_rt::time::timeout(self.barrier_timeout, self.board.wait_settled(btid)).await {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        return StopOutcome::Unconfirmed { reason: format!("dequeued agent task {btid} was pruned before exit settlement could be confirmed") };
                    }
                    Err(_) => {
                        return StopOutcome::Unconfirmed { reason: format!("dequeued agent task {btid} did not settle within barrier") };
                    }
                }
            }
            if self.board.is_active(btid) {
                return StopOutcome::Unconfirmed { reason: format!("dequeued agent task {btid} still active on job board after stop barrier") };
            }
            let board = self.settled_stop(btid, WorkState::Cancelled, self.now_ms()).await;
            if board.is_blocker() {
                return board;
            }
        }
        self.settled_stop(task_id, WorkState::Cancelled, self.now_ms()).await
    }

    async fn stop_agent_task(&self, record: &LaunchProvenance) -> StopOutcome {
        let pre_handle = record.worker_session_id.as_deref().filter(|s| !s.is_empty()).and_then(|worker| self.directory.handle(&ThreadId::from(worker)));
        let on_board = self.board.get(&record.task_id, &Scope::default()).is_some();
        if !on_board {
            if let (Some(worker), Some(turn)) = (record.worker_session_id.as_deref(), record.worker_turn_id.as_deref())
                && self.worker_turn_has_active_work(worker, turn)
            {
                return self.abort_and_await_worker_turn(&record.task_id, worker, turn, pre_handle).await;
            }
            if record.owns_worker_session
                && let Some(worker) = record.worker_session_id.as_deref().filter(|s| !s.is_empty())
                && self.worker_session_has_active_work(worker)
            {
                return self.await_owned_worker_tools(&record.task_id, worker, pre_handle).await;
            }
            return StopOutcome::Unconfirmed { reason: format!("agent task {} is absent from live job board without confirmed exit", record.task_id) };
        }

        self.board.cancel(&record.task_id, UNDO_CANCEL_REASON, CancelNotice::Never);

        match mixdog_rt::time::timeout(self.barrier_timeout, self.board.wait_settled(&record.task_id)).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return StopOutcome::Unconfirmed { reason: format!("agent task {} was pruned before exit settlement could be confirmed", record.task_id) };
            }
            Err(_) => {
                return StopOutcome::Unconfirmed { reason: format!("agent task {} did not exit within scoped stop barrier", record.task_id) };
            }
        }

        let mut turns_to_confirm: Vec<String> = Vec::new();
        if let Some(session_turns) = &self.turns {
            match mixdog_rt::time::timeout(self.barrier_timeout, session_turns.wait_unstarts(&record.task_id)).await {
                Ok(started) => turns_to_confirm.extend(started),
                Err(_) => {
                    return StopOutcome::Unconfirmed {
                        reason: format!("agent task {} pending turn/start unstart did not settle within barrier", record.task_id),
                    };
                }
            }
        }

        let refreshed = self.provenance.get(&record.task_id).unwrap_or_else(|| record.clone());
        if let Some(turn_id) = refreshed.worker_turn_id.clone()
            && !turns_to_confirm.contains(&turn_id)
        {
            turns_to_confirm.push(turn_id);
        }

        if let Some(worker) = refreshed.worker_session_id.as_deref().filter(|s| !s.is_empty()) {
            let worker_handle = pre_handle.or_else(|| self.directory.handle(&ThreadId::from(worker)));
            if turns_to_confirm.is_empty() && refreshed.owns_worker_session {
                let outcome = self.await_owned_worker_tools(&refreshed.task_id, worker, worker_handle).await;
                if outcome.is_blocker() {
                    return outcome;
                }
            } else {
                for turn_id in &turns_to_confirm {
                    let outcome = self.abort_and_await_worker_turn(&refreshed.task_id, worker, turn_id, worker_handle.clone()).await;
                    if outcome.is_blocker() {
                        return outcome;
                    }
                }
            }
        }

        if self.board.is_active(&refreshed.task_id) {
            return StopOutcome::Unconfirmed { reason: format!("agent task {} still active on job board after stop barrier", refreshed.task_id) };
        }

        self.settled_stop(&refreshed.task_id, WorkState::Cancelled, self.now_ms()).await
    }

    fn worker_turn_has_active_work(&self, worker_session_id: &str, worker_turn_id: &str) -> bool {
        let Some(handle) = self.directory.handle(&ThreadId::from(worker_session_id)) else {
            return false;
        };
        let target = TurnId::from(worker_turn_id.to_owned());
        handle.cell.run.load().as_ref().is_some_and(|run| run.turn == target) || handle.cell.has_in_flight_tools_for_turn(&target)
    }

    fn worker_session_has_active_work(&self, worker_session_id: &str) -> bool {
        let Some(handle) = self.directory.handle(&ThreadId::from(worker_session_id)) else {
            return false;
        };
        handle.cell.run.load().is_some() || !handle.cell.detached_tools_snapshot().is_empty()
    }

    async fn await_owned_worker_tools(&self, task_id: &str, worker_session_id: &str, pre_handle: Option<Arc<crate::session::SessionHandle>>) -> StopOutcome {
        let thread = ThreadId::from(worker_session_id);
        let Some(handle) = self.directory.handle(&thread).or(pre_handle) else {
            return StopOutcome::ConfirmedStopped;
        };
        if let Some(run) = handle.cell.run.load_full() {
            let abort = mixdog_agent::cancel::Abort::close_session(worker_session_id, mixdog_agent::cancel::AGENT_TASK_CANCEL);
            let _ = handle.cell.abort(&run.turn, &abort);
        }
        let exited = mixdog_rt::time::timeout(self.barrier_timeout, async {
            loop {
                let stepped = handle.cell.stepped.notified();
                tokio::pin!(stepped);
                stepped.as_mut().enable();
                if handle.cell.run.load().is_none() {
                    break;
                }
                stepped.await;
            }
            for (_, tools) in handle.cell.all_in_flight_tools() {
                tools.settled().await;
            }
        })
        .await;
        match exited {
            Ok(()) => self.settled_stop(task_id, WorkState::Cancelled, self.now_ms()).await,
            Err(_) => StopOutcome::Unconfirmed {
                reason: format!("worker session {worker_session_id} for task {task_id} still has in-flight tool work after barrier"),
            },
        }
    }

    async fn abort_and_await_worker_turn(
        &self,
        task_id: &str,
        worker_session_id: &str,
        worker_turn_id: &str,
        pre_handle: Option<Arc<crate::session::SessionHandle>>,
    ) -> StopOutcome {
        let thread = ThreadId::from(worker_session_id);
        let Some(handle) = self.directory.handle(&thread).or(pre_handle) else {
            return StopOutcome::ConfirmedStopped;
        };
        let target_turn = TurnId::from(worker_turn_id.to_owned());
        let mut trackers = handle.cell.in_flight_tools_for_turn(&target_turn);
        if handle.cell.run.load().as_ref().is_some_and(|run| run.turn == target_turn) {
            let abort = mixdog_agent::cancel::Abort::close_session(worker_session_id, mixdog_agent::cancel::AGENT_TASK_CANCEL);
            let _ = handle.cell.abort(&target_turn, &abort);
        }
        let exited = mixdog_rt::time::timeout(self.barrier_timeout, async {
            loop {
                let stepped = handle.cell.stepped.notified();
                tokio::pin!(stepped);
                stepped.as_mut().enable();
                if !handle.cell.run.load().as_ref().is_some_and(|run| run.turn == target_turn) {
                    break;
                }
                stepped.await;
            }
            // Re-check detached_tools after `cell.run` clears so tools retained in `run_ended`
            // (or already detached before this call started) are always awaited.
            trackers.extend(handle.cell.in_flight_tools_for_turn(&target_turn));
            for tools in &trackers {
                tools.settled().await;
            }
        })
        .await;
        match exited {
            Ok(()) => self.settled_stop(task_id, WorkState::Cancelled, self.now_ms()).await,
            Err(_) => {
                let mut stuck = Vec::new();
                for tools in &trackers {
                    for active in tools.active() {
                        let entry = format!("{} ({})", active.call_id, active.tool_name);
                        if !stuck.contains(&entry) {
                            stuck.push(entry);
                        }
                    }
                }
                let reason = if stuck.is_empty() {
                    format!("worker session {worker_session_id} turn {worker_turn_id} for task {task_id} did not exit within barrier")
                } else {
                    format!(
                        "worker session {worker_session_id} turn {worker_turn_id} for task {task_id} still has in-flight tool call(s): {}",
                        stuck.join(", ")
                    )
                };
                StopOutcome::Unconfirmed { reason }
            }
        }
    }

    async fn remove_queued_completion(&self, owner_thread: &str, completion_qid: &str) {
        if owner_thread.is_empty() || completion_qid.is_empty() {
            return;
        }
        let thread = ThreadId::from(owner_thread);
        let Some(handle) = self.directory.handle(&thread) else {
            return;
        };
        if !handle.cell.queued.load().contains(completion_qid) {
            return;
        }
        let op = OpId::from(format!("undo-suppress-wake:{completion_qid}"));
        let req = CoreRequest {
            method: Method("thread/queue/delete"),
            params: json!({ "threadId": thread, "opId": op, "queuedId": completion_qid, "restore": false }),
            op: Some(op),
            ctx: CallContext::internal("undo-suppress-wake"),
        };
        if let Err(error) = handle.request(req).await {
            tracing::warn!(owner = owner_thread, qid = completion_qid, ?error, "could not remove queued suppressed completion");
        }
    }
}

fn sort_descendants_first(records: &[LaunchProvenance]) -> Vec<LaunchProvenance> {
    let by_id: HashMap<&str, &LaunchProvenance> = records.iter().map(|r| (r.task_id.as_str(), r)).collect();
    let mut with_depth: Vec<(usize, usize, LaunchProvenance)> = records
        .iter()
        .enumerate()
        .map(|(idx, rec)| {
            let mut depth = 0usize;
            let mut cursor = rec.parent_task_id.as_deref();
            let mut visited = HashSet::new();
            while let Some(parent) = cursor {
                if !visited.insert(parent) {
                    break;
                }
                depth += 1;
                cursor = by_id.get(parent).and_then(|p| p.parent_task_id.as_deref());
            }
            (depth, idx, rec.clone())
        })
        .collect();
    // Deepest descendants first, preserving original order within the same depth.
    with_depth.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    with_depth.into_iter().map(|(_, _, rec)| rec).collect()
}
