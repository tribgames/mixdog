use std::sync::Arc;

use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::work_provenance::StopOutcome;
use mixdog_core_api::work_provenance::WorkState;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_rt::TaskClass;
use mixdog_spawn::tasks::TaskIncarnation;
use mixdog_spawn::tasks::TaskRegistry;
use mixdog_spawn::tasks::TaskRow;
use mixdog_spawn::tasks::TaskStatus;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::jobs::ExecRuntime;
use super::jobs::JobOutputChunk;
use super::jobs::PromptOutcome;
use super::jobs::PromptRefusal;
use super::jobs::PromptReply;
use super::task::CancelOutcome;
use super::task::cancel_job;
use super::task::send_kill;

/// One background shell a stop would end (`listStoppableShellJobs`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StoppableJob {
    pub task_id: String,
    pub command: String,
    /// What a person is shown it as.
    pub label: String,
}

/// The running shells control of one runtime over the process manager that spawned them.
pub struct ShellControl {
    runtime: Arc<ExecRuntime>,
    processes: Arc<dyn ProcessManager>,
}

impl ShellControl {
    pub fn new(runtime: Arc<ExecRuntime>, processes: Arc<dyn ProcessManager>) -> Self {
        Self { runtime, processes }
    }

    pub fn tasks(&self) -> &Arc<TaskRegistry> {
        &self.runtime.config.tasks
    }

    pub fn runtime(&self) -> &Arc<ExecRuntime> {
        &self.runtime
    }

    /// A person's reply to an open prompt ([`ExecRuntime::reply_to_prompt`]).
    pub async fn reply_to_prompt(&self, id: &str, reply: PromptReply, by: &str) -> Result<PromptOutcome, PromptRefusal> {
        self.runtime.reply_to_prompt(&self.processes, id, reply, by).await
    }

    /// Settles `id` as `state`: confirmed stopped once the settlement is stored.
    async fn settled_stop(&self, id: &str, state: WorkState) -> StopOutcome {
        let Some(prov) = self.runtime.provenance() else { return StopOutcome::ConfirmedStopped };
        match prov.settle(id, state, self.runtime.now_ms()).await {
            Ok(()) => StopOutcome::ConfirmedStopped,
            Err(error) => StopOutcome::Unconfirmed { reason: format!("{error}; the stop of shell task {id} could not be recorded") },
        }
    }

    /// Scoped stop of one shell task (`task_id`) for turn-scoped undo: cancels queued or running
    /// execution, awaits real exit and confirmed process-tree/survivor termination, and returns
    /// an honest outcome (never treating absence from the live registry as proof of exit).
    pub async fn stop_task_scoped(&self, task_id: &str, owner: &ThreadId, record_is_prior_runtime: bool) -> StopOutcome {
        let id = mixdog_js::js_trim(task_id);
        if id.is_empty() {
            return StopOutcome::Unconfirmed { reason: "empty shell task_id".to_owned() };
        }
        if let Some(job) = self.runtime.get_by_id(id) {
            if job.survivors {
                match cancel_job(&self.runtime, &*self.processes, &job).await {
                    CancelOutcome::Cancelled => {
                        if let Some(watch) = &self.runtime.config.survivors
                            && watch.survivors(&job.handle).is_some()
                        {
                            return StopOutcome::Unconfirmed { reason: format!("shell survivors for {id} still alive after cancel") };
                        }
                        return self.settled_stop(id, WorkState::Cancelled).await;
                    }
                    CancelOutcome::Pending | CancelOutcome::Unconfirmed => {
                        return StopOutcome::Unconfirmed { reason: format!("shell survivors for {id} could not be confirmed terminated") };
                    }
                    CancelOutcome::NotFound => {
                        let still_live = self.runtime.config.survivors.as_ref().is_some_and(|w| w.survivors(&job.handle).is_some());
                        if !job.is_running() && !job.termination_pending() && !still_live {
                            return self.settled_stop(id, WorkState::Cancelled).await;
                        }
                        return StopOutcome::Unconfirmed { reason: format!("shell survivors for {id} not confirmed stopped") };
                    }
                }
            }
            if job.is_running() {
                match cancel_job(&self.runtime, &*self.processes, &job).await {
                    CancelOutcome::Cancelled => {}
                    CancelOutcome::Unconfirmed | CancelOutcome::Pending => {
                        return StopOutcome::Unconfirmed { reason: format!("shell task {id} exit could not be confirmed") };
                    }
                    CancelOutcome::NotFound => {
                        return StopOutcome::Unconfirmed { reason: format!("shell task {id} disappeared before exit confirmation") };
                    }
                }
            }
            // Even after the shell root exits, confirm no tracked or untracked surviving
            // descendants remain in its process tree.
            if let Some(replacement) = self.runtime.get_by_id(id)
                && replacement.survivors
            {
                return Box::pin(self.stop_task_scoped(id, owner, false)).await;
            }
            if let Some(watch) = &self.runtime.config.survivors
                && watch.survivors(&job.handle).is_some()
            {
                let killed = watch.kill(&job.handle).await;
                if !killed || watch.survivors(&job.handle).is_some() {
                    return StopOutcome::Unconfirmed { reason: format!("surviving descendants of shell task {id} remain alive") };
                }
            }
            return self.settled_stop(id, WorkState::Cancelled).await;
        }
        // An active unconfirmed termination hold is never confirmed stopped.
        if self.hold(id).is_some() {
            return StopOutcome::Unconfirmed { reason: format!("shell task {id} has an active unconfirmed termination hold") };
        }
        // Not in live registry: check durable .owner.json record before classifying honestly.
        if let Some(Some(_terminal)) = self.runtime.kept_status(owner, id, &CancellationToken::new()).await {
            return self.settled_stop(id, WorkState::Completed).await;
        }
        if record_is_prior_runtime {
            StopOutcome::UnavailableAfterRestart { reason: format!("shell task {id} was started before restart and has no confirmed terminal exit") }
        } else {
            StopOutcome::Unconfirmed { reason: format!("shell task {id} is absent from live registry with no confirmed terminal exit") }
        }
    }

    /// Live running or termination-held background shell task ids owned by `owner`.
    pub fn live_job_ids_for_owner(&self, owner: &ThreadId) -> Vec<String> {
        let state = self.tasks().thread_state(owner.as_str());
        state.jobs.into_iter().map(|row| row.task_id).collect()
    }

    /// Whether a shell job's completion notice was sent or its result was acknowledged.
    pub fn is_delivered(&self, task_id: &str) -> bool {
        self.runtime.is_delivered(task_id)
    }

    /// Whether no completion notice is pending for a shell job and none will ever be sent.
    pub fn is_undeliverable(&self, task_id: &str) -> bool {
        self.runtime.is_undeliverable(task_id)
    }

    /// Marks a shell job's completion notice as delivered once the owner's conversation took it,
    /// acting only on `incarnation`. Returns `false` when a different incarnation now owns `task_id`.
    pub fn mark_notice_sent(&self, task_id: &str, incarnation: TaskIncarnation) -> bool {
        self.runtime.mark_notice_sent(task_id, incarnation)
    }

    /// Marks a shell job as undeliverable once its completion notice was refused with no retry,
    /// acting only on `incarnation`.
    pub fn mark_undeliverable(&self, task_id: &str, incarnation: TaskIncarnation) {
        self.runtime.mark_undeliverable(task_id, incarnation);
    }

    /// Wakes whenever any shell job transitions to delivered.
    pub fn delivered_updates(&self) -> tokio::sync::watch::Receiver<u64> {
        self.runtime.delivered_updates()
    }

    /// The task row of a shell that is held with its termination unconfirmed (the termination
    /// holds `forceReleaseTerminationHold` looks up).
    pub fn hold(&self, task_id: &str) -> Option<TaskRow> {
        self.tasks().get(task_id).filter(|row| row.surface == "shell" && row.termination_unconfirmed)
    }

    /// The task row and incarnation of a currently held shell, for authorization followed by
    /// [`Self::release_tracked`].
    pub fn hold_tracked(&self, task_id: &str) -> Option<(TaskRow, TaskIncarnation)> {
        self.tasks().held_task(task_id)
    }

    /// Lets go of a previously authorized held shell only if its row still has `incarnation` and
    /// is still held with unconfirmed termination. Returns `true` when that hold was released.
    pub fn release_tracked(&self, task_id: &str, incarnation: TaskIncarnation) -> bool {
        if !self.tasks().release_held_tracked(task_id, incarnation) {
            return false;
        }
        self.runtime.remove_incarnation(task_id, incarnation);
        true
    }

    /// `hold.release()`: the held job and its row go; its processes stay as they are.
    /// Acts only on the currently held incarnation so a stale release cannot drop a same-id
    /// non-held successor.
    pub fn release(&self, task_id: &str) -> bool {
        let Some((_, incarnation)) = self.hold_tracked(task_id) else { return false };
        self.release_tracked(task_id, incarnation)
    }

    /// `sessionShellTasks`: the running background shells `owner` has, including a task whose
    /// command already exited while its tracked descendants still run. A foreground command
    /// holds no background task, so it never appears.
    fn owned_background(&self, owner: &ThreadId) -> Vec<TaskRow> {
        if owner.as_str().is_empty() {
            return Vec::new();
        }
        self.tasks()
            .list()
            .into_iter()
            .filter(|row| {
                row.surface == "shell"
                    && !row.foreground
                    && row.owner.as_deref() == Some(owner.as_str())
                    && (row.status == TaskStatus::Running || row.termination_unconfirmed)
            })
            .collect()
    }

    /// `listStoppableShellJobs`.
    pub fn list_stoppable(&self, owner: &ThreadId) -> Vec<StoppableJob> {
        self.owned_background(owner).into_iter().map(|row| StoppableJob { task_id: row.task_id, command: row.command, label: row.label }).collect()
    }

    /// Reads visible combined output of `owner`'s background shell job from `offset`, optionally
    /// long-polling up to `wait_ms` while the job runs and has no new bytes yet.
    pub async fn read_output(&self, owner: &ThreadId, task_id: &str, offset: u64, wait_ms: u32, cancel: &CancellationToken) -> JobOutputChunk {
        self.runtime.output(owner, task_id, offset, wait_ms, cancel).await
    }

    /// Reads output of a live held job by id after workspace sight has been verified.
    pub async fn read_held_output(&self, task_id: &str, offset: u64, wait_ms: u32, cancel: &CancellationToken) -> JobOutputChunk {
        self.runtime.output_by_id(task_id, offset, wait_ms, cancel).await
    }

    /// `stopBackgroundShellJob`: `{stopped: true}` only when the job was actually cancelled. A job
    /// that had already ended answers `finished: true` with its terminal status in `error`; one
    /// that is not the owner's reads as unknown. A job the registry does not hold (the runtime
    /// restarted) is known only by its kept record (`stopJobKnownByRecord`): nothing controls its
    /// process after a restart.
    pub async fn stop_job(&self, owner: &ThreadId, task_id: &str) -> JsonValue {
        let id = mixdog_js::js_trim(task_id);
        if id.is_empty() {
            return json!({ "stopped": false, "error": "task_id is required" });
        }
        let unknown = || json!({ "stopped": false, "error": format!("task not found: {id}") });
        let Some(job) = self.runtime.get(owner, id) else {
            return match self.runtime.kept(owner, id, &CancellationToken::new()).await.map(|kept| kept.end()) {
                None => unknown(),
                Some(Some(end)) => json!({ "stopped": false, "finished": true, "error": format!("task already {}: {id}", end.status.as_str()) }),
                Some(None) => json!({ "stopped": false, "error": format!("task process control is unavailable after restart: {id}") }),
            };
        };
        let Some(row) = self.tasks().get(id).filter(|row| row.surface == "shell" && !row.foreground) else {
            return unknown();
        };
        // A root that exited while tracked descendants run is still stoppable.
        if !job.is_running() && !row.termination_unconfirmed {
            return json!({ "stopped": false, "finished": true, "error": format!("task already {}: {id}", job.status().as_str()) });
        }
        match cancel_job(&self.runtime, &*self.processes, &job).await {
            CancelOutcome::Cancelled => json!({ "stopped": true }),
            CancelOutcome::Unconfirmed | CancelOutcome::Pending => {
                json!({ "stopped": false, "unconfirmed": true, "error": format!("cancellation not confirmed: {id}") })
            }
            CancelOutcome::NotFound => unknown(),
        }
    }

    /// `stopBackgroundShellJobs`: every background shell of `owner`, each through the same
    /// confirmed cancel. `stopping` counts those whose processes are not yet confirmed gone.
    pub async fn stop_jobs(&self, owner: &ThreadId) -> JsonValue {
        let answers = futures::future::join_all(self.owned_background(owner).iter().map(|row| self.stop_job(owner, &row.task_id))).await;
        let count = |key: &str| answers.iter().filter(|answer| answer[key] == JsonValue::Bool(true)).count();
        json!({ "stopped": count("stopped"), "stopping": count("unconfirmed") })
    }

    /// `cancelOwnedShellTrees(id)` and `cancelBackgroundTasks({surface: 'shell',
    /// executionSessionId: id})` of a closing session, then `noteShellOwnerSessionClosed`: every
    /// shell the thread started is killed, those of a finished command that outlived it through
    /// their observer, and what is still held is flagged for the sessions that see its folder.
    /// The close does not wait for a confirmation. At the app's end what a finished command left is
    /// not ended with its session ([`ExecRuntime::leave_leftovers`]).
    pub fn cancel_owned(&self, owner: &ThreadId) {
        for job in self.runtime.list(owner) {
            if job.is_running() && !self.runtime.leaves(&job) {
                self.kill_without_waiting(job);
            }
        }
        self.tasks().owner_closed(owner.as_str());
        self.runtime.clear_reaped(owner);
    }

    /// The kill of one running job that does not wait for a confirmation.
    fn kill_without_waiting(&self, job: Arc<super::jobs::Job>) {
        if job.survivors {
            let runtime = self.runtime.clone();
            drop(mixdog_rt::spawn("shell-owner-close", TaskClass::Work, async move {
                // The intent is latched first; a closing session's cancel is the same hook as `task cancel`'s.
                if !runtime.cancel_survivors_intent(&job) && !job.termination_pending() {
                    return;
                }
                if let Some(watch) = &runtime.config.survivors
                    && watch.kill(&job.handle).await
                {
                    runtime.finish_survivors(&job).await;
                }
            }));
        } else {
            let was_queued = job.cancel_queued();
            if !send_kill(&self.runtime, &*self.processes, &job) && !was_queued {
                // A kill that cannot be sent leaves the shell running and held, as a stop's would;
                // the close records an outcome only for a tombstone (`record`), which Rust never plants.
                self.runtime.hold_unconfirmed(&job);
            }
        }
    }

    /// `armTurnShellReap` / `reap` (`turn-reap.mjs`): a turn abandoned by a timeout or stall stops
    /// the background shells it started (those at or after `since_ms`, so a user's earlier work
    /// stays) and the survivors its commands left running, without waiting for a confirmation.
    /// The stopped jobs are remembered for [`Self::take_reaped`]. A second call (after the turn
    /// has unwound) sweeps what the turn registered while stopping.
    pub fn reap_since(&self, owner: &ThreadId, since_ms: u64) {
        let reap = self.runtime.begin_reap(owner);
        let started: std::collections::HashSet<String> =
            self.owned_background(owner).into_iter().filter(|row| row.started_at_ms >= since_ms).map(|row| row.task_id).collect();
        let mut stopped = Vec::new();
        for job in self.runtime.list(owner) {
            if job.is_running() && started.contains(&job.id) {
                stopped.push(job.id.clone());
                self.kill_without_waiting(job);
            }
        }
        reap.finish(stopped);
    }

    /// `resetTurnShellReap`: a new turn owns the session; nothing earlier is reported for it.
    pub fn reset_reaped(&self, owner: &ThreadId) {
        self.runtime.clear_reaped(owner);
    }

    /// `takeStoppedShellJobs`: the jobs the reap stopped, split by what is known now. `stopped`
    /// are confirmed gone (no live job, termination confirmed); `stopping` were killed but their
    /// processes are not yet confirmed gone.
    pub fn take_reaped(&self, owner: &ThreadId) -> (Vec<String>, Vec<String>) {
        let (mut stopped, mut stopping) = (Vec::new(), Vec::new());
        for id in self.runtime.take_reaped(owner) {
            let gone = self.tasks().get(&id).is_none_or(|row| row.status != TaskStatus::Running && !row.termination_unconfirmed);
            if gone { stopped.push(id) } else { stopping.push(id) }
        }
        (stopped, stopping)
    }
}
