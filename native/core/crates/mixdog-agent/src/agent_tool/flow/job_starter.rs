//! One agent job as a background task (Node `spawn-flow/job-start.mjs`): the immutable
//! owner/caller notify context, resource admission before any agent work, and status
//! publication at start and after terminal settlement.

use std::future::Future;
use std::sync::Arc;
use std::sync::OnceLock;

use crate::cancel::{AGENT_TASK_CANCEL, Cancel, JOB_CANCELLED};
use mixdog_rt::TaskClass;
use mixdog_tools::orch::agent::TaskResult;

use super::notify::NotifyContext;
use super::reconcile::JobHandle;
use super::result::WorkerResult;
use super::seams::Admission;
use super::seams::TaskStarts;
use super::seams::TurnSessions;
use super::world::SpawnContext;
use crate::agent_tool::board::CancelNotice;
use crate::agent_tool::board::JobBoard;
use crate::agent_tool::board::JobMeta;
use crate::agent_tool::board::JobOwner;
use crate::agent_tool::board::NewJob;
use crate::agent_tool::host::Sessions;
use crate::agent_tool::scope::clean_str;

/// The caller of a job, as the tool call that starts it knows it (Node `notifyContext`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct StartContext {
    /// `callerSessionId || sessionId`.
    pub caller_session_id: Option<String>,
    pub owner_session_id: Option<String>,
    /// `clientHostPid`, when positive.
    pub client_host_pid: Option<u64>,
    pub hop: Option<serde_json::Value>,
    /// The model's tool call that starts the job; its result message carries the job's id.
    pub tool_call_id: Option<String>,
    /// Origin turn id on the caller's thread.
    pub turn_id: Option<String>,
    /// Parent task id when launched inside a worker turn.
    pub parent_task_id: Option<String>,
    /// True when this job creates and owns its worker session (`spawn`); false for sends/wakes to an existing worker.
    pub owns_worker_session: bool,
}

impl StartContext {
    /// The start of a job that the tool call `notify` describes makes.
    pub(super) fn of(notify: &SpawnContext, owns_worker_session: bool) -> Self {
        Self {
            caller_session_id: Some(notify.caller_id()).filter(|c| !c.is_empty()),
            owner_session_id: Some(notify.owner_id()).filter(|c| !c.is_empty()),
            client_host_pid: notify.client_host_pid,
            hop: (notify.hop > 0).then(|| serde_json::json!(notify.hop)),
            tool_call_id: notify.tool_call_id.clone(),
            turn_id: notify.turn_id.clone(),
            parent_task_id: notify.parent_task_id.clone(),
            owns_worker_session,
        }
    }
}

struct ProvenanceInput<'a> {
    task_id: &'a str,
    operation: &'a str,
    label: Option<String>,
    origin_thread: &'a str,
    context: &'a StartContext,
    worker_session_id: Option<String>,
    admitted_at_ms: u64,
}

type StartedJob = (Arc<JobHandle>, tokio::sync::oneshot::Sender<bool>, Option<mixdog_core_api::work_provenance::LaunchProvenance>);

pub struct JobStarter {
    board: JobBoard,
    sessions: Arc<dyn Sessions>,
    turns: Arc<dyn TurnSessions>,
    admission: Arc<dyn Admission>,
    starts: Arc<dyn TaskStarts>,
    status_changed: Arc<dyn Fn() + Send + Sync>,
}

fn non_empty(value: &Option<String>) -> Option<String> {
    value.as_deref().map(clean_str).filter(|s| !s.is_empty())
}

fn publish_status_after_tick(changed: Arc<dyn Fn() + Send + Sync>) {
    let check_phase = mixdog_rt::time::check_phase();
    drop(mixdog_rt::spawn("agent-status-changed", TaskClass::Work, async move {
        check_phase.await;
        changed()
    }));
}

/// The job's cancellation: its token aborts, which its admission and its work in flight each answer themselves
/// ([`work_until_cancelled`]).
fn cancel_hook(token: Cancel, status_changed: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        token.abort(JOB_CANCELLED);
        publish_status_after_tick(status_changed.clone());
    })
}

/// Persists the job's launch provenance; a refusal cancels the job silently and is the error.
async fn admit_launch(
    board: &JobBoard,
    prov: &dyn mixdog_core_api::work_provenance::WorkProvenance,
    task_id: &str,
    record: mixdog_core_api::work_provenance::LaunchProvenance,
) -> Result<(), String> {
    match prov.admit(record).await {
        Ok(lease) => {
            board.lease_run(task_id, lease);
            Ok(())
        }
        Err(error) => {
            board.cancel(task_id, &error.to_string(), CancelNotice::Never);
            Err(error.to_string())
        }
    }
}

/// The job's work until it ends. A cancellation that comes while it is in flight closes the turn the job submitted
/// ([`JobHandle::turns`]), named by its id, and nothing else on the session: before the job submitted a turn and once
/// its turn is over it has nothing there to stop, whatever runs on the session by then. A close that began is carried
/// to its end, also when the work ends first.
///
/// The work is never dropped here: it holds its claim, its review and its row, which it settles itself. A turn that was
/// not submitted ends by the same cancellation ([`JobHandle::cancel`], which the turn's waits race:
/// [`super::turn::TurnRunner`]), and the work returns.
async fn work_until_cancelled<Fut>(work: Fut, cancelled: &Cancel, job: &JobHandle, sessions: &dyn Sessions) -> Fut::Output
where
    Fut: Future,
{
    tokio::pin!(work);
    tokio::select! {
        biased;
        outcome = &mut work => return outcome,
        () = cancelled.cancelled() => {}
    }
    let mut turns = job.turns();
    let mut closed = None;
    loop {
        let next = async { turns.wait_for(|turn| turn.is_some() && *turn != closed).await.ok().and_then(|turn| turn.clone()) };
        let submitted = tokio::select! {
            biased;
            outcome = &mut work => return outcome,
            submitted = next => submitted,
        };
        let Some(turn) = submitted else { return work.await };
        {
            let closing = sessions.close_turn(&turn.session_id, &turn.turn_id, AGENT_TASK_CANCEL);
            tokio::pin!(closing);
            tokio::select! {
                biased;
                outcome = &mut work => {
                    closing.await;
                    return outcome;
                }
                _ = &mut closing => {}
            }
        }
        closed = Some(turn);
    }
}

impl JobStarter {
    pub fn new(
        board: JobBoard,
        sessions: Arc<dyn Sessions>,
        turns: Arc<dyn TurnSessions>,
        admission: Arc<dyn Admission>,
        starts: Arc<dyn TaskStarts>,
        status_changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self { board, sessions, turns, admission, starts, status_changed }
    }

    pub fn board(&self) -> JobBoard {
        self.board.clone()
    }

    pub fn provenance(&self) -> Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>> {
        self.board.provenance()
    }

    fn build_provenance(
        prov: &dyn mixdog_core_api::work_provenance::WorkProvenance,
        input: ProvenanceInput<'_>,
    ) -> mixdog_core_api::work_provenance::LaunchProvenance {
        let turn_id = non_empty(&input.context.turn_id);
        let parent_task_id =
            non_empty(&input.context.parent_task_id).or_else(|| turn_id.as_deref().and_then(|turn| prov.parent_task_for_turn(input.origin_thread, turn)));
        mixdog_core_api::work_provenance::LaunchProvenance {
            task_id: input.task_id.to_owned(),
            kind: mixdog_core_api::work_provenance::WorkKind::AgentTask,
            origin_thread: input.origin_thread.to_owned(),
            turn_id,
            tool_call_id: non_empty(&input.context.tool_call_id),
            parent_task_id,
            operation: Some(input.operation.to_owned()),
            label: input.label,
            worker_session_id: input.worker_session_id,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: input.context.owns_worker_session,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: prov.runtime_id().to_owned(),
            state: mixdog_core_api::work_provenance::WorkState::Admitted,
            admitted_at_ms: input.admitted_at_ms,
            settled_at_ms: None,
            completion_qid: None,
        }
    }

    /// `startJob`: registers the job and runs `run` as its work once the agent lane admits it.
    /// What `run` returns completes the job; its failure fails it; a job cancelled before its
    /// work starts runs nothing.
    pub fn start_job<F, Fut>(&self, operation: &str, meta: JobMeta, context: StartContext, run: F) -> Result<Arc<JobHandle>, String>
    where
        F: FnOnce(Arc<JobHandle>, NotifyContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Option<WorkerResult>, String>> + Send + 'static,
    {
        self.start_job_inner(operation, meta, context, false, run).map(|(job, published, _)| {
            let _ = published.send(true);
            job
        })
    }

    /// Async admission-fenced `start_job`: persists durable launch provenance BEFORE execution
    /// can begin (and before returning the job handle / tool result). Refuses and cancels cleanly
    /// if a scoped cancellation fence covers the origin turn or an ancestor task, or if durable
    /// persistence fails.
    pub async fn start_job_admitted<F, Fut>(&self, operation: &str, meta: JobMeta, context: StartContext, run: F) -> Result<Arc<JobHandle>, String>
    where
        F: FnOnce(Arc<JobHandle>, NotifyContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Option<WorkerResult>, String>> + Send + 'static,
    {
        let (job, published, pending_record) = self.start_job_inner(operation, meta, context, true, run)?;
        if let (Some(prov), Some(record)) = (self.board.provenance(), pending_record)
            && let Err(error) = admit_launch(&self.board, &*prov, job.task_id(), record).await
        {
            drop(published);
            return Err(error);
        }
        let _ = published.send(true);
        Ok(job)
    }

    fn start_job_inner<F, Fut>(&self, operation: &str, meta: JobMeta, context: StartContext, pre_admit: bool, run: F) -> Result<StartedJob, String>
    where
        F: FnOnce(Arc<JobHandle>, NotifyContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Option<WorkerResult>, String>> + Send + 'static,
    {
        let caller = non_empty(&context.caller_session_id);
        let owner = non_empty(&context.owner_session_id).or_else(|| caller.clone());
        let origin_thread = caller.clone().or_else(|| owner.clone());
        let provenance = self.board.provenance();
        if let (Some(prov), Some(origin)) = (provenance.as_deref(), origin_thread.as_deref()) {
            let turn_id = non_empty(&context.turn_id);
            let parent_task_id = non_empty(&context.parent_task_id);
            prov.check_admission(origin, turn_id.as_deref(), parent_task_id.as_deref()).map_err(|error| error.to_string())?;
        }
        let notify = NotifyContext {
            caller_session_id: caller.clone(),
            owner_session_id: owner.clone(),
            client_host_pid: context.client_host_pid.filter(|p| *p > 0),
            hop: context.hop.clone(),
        };
        let label =
            meta.tag.clone().filter(|t| !t.is_empty()).or_else(|| meta.session_id.clone().filter(|s| !s.is_empty())).unwrap_or_else(|| operation.to_owned());
        let agent_label = meta.agent.clone().filter(|a| !a.is_empty()).or_else(|| meta.tag.clone().filter(|t| !t.is_empty()));
        let admission_cancel = Cancel::new();
        let session = meta.session_id.clone().filter(|s| !s.is_empty());
        let handle: Arc<OnceLock<Arc<JobHandle>>> = Arc::default();
        let cancel = cancel_hook(admission_cancel.clone(), self.status_changed.clone());
        let (published, announced) = tokio::sync::oneshot::channel::<bool>();
        let pending_prov: Arc<OnceLock<mixdog_core_api::work_provenance::LaunchProvenance>> = Arc::default();
        let id = {
            let (board, admission, status_changed, handle) = (self.board.clone(), self.admission.clone(), self.status_changed.clone(), handle.clone());
            let sessions = self.sessions.clone();
            let (label, owner_key) = (label.clone(), owner.clone().or_else(|| notify.client_host_pid.map(|p| p.to_string())));
            let notify_for_run = notify.clone();
            let operation_for_run = operation.to_owned();
            let agent_label_for_run = agent_label.clone();
            let prov_for_run = provenance.clone();
            let origin_for_run = origin_thread.clone();
            let ctx_for_run = context.clone();
            let session_for_run = session.clone();
            let pending_prov_for_run = pending_prov.clone();
            self.board.start(
                NewJob {
                    task_id: None,
                    operation: operation.to_owned(),
                    label: Some(label.clone()),
                    owner: JobOwner { caller_session_id: caller, owner_session_id: owner, host_pid: notify.client_host_pid },
                    meta,
                    // Cancellation reaches the owner once, with the worker's partial output.
                    notify_on_cancel: true,
                    cancel: Some(cancel),
                    block_task_cancel: false,
                    started_at_ms: None,
                    cwd: None,
                    render: None,
                },
                move |id| {
                    let job = Arc::new(JobHandle::new(board.clone(), id.clone(), operation_for_run.clone(), notify_for_run.client_host_pid));
                    job.set_cancel(admission_cancel.clone());
                    let _ = handle.set(job.clone());
                    let record = prov_for_run.as_deref().zip(origin_for_run.as_deref()).map(|(prov, origin)| {
                        let admitted_at_ms = job.snapshot().map(|s| s.started_ms.max(0) as u64).unwrap_or(0);
                        Self::build_provenance(
                            prov,
                            ProvenanceInput {
                                task_id: &id,
                                operation: &operation_for_run,
                                label: agent_label_for_run.clone(),
                                origin_thread: origin,
                                context: &ctx_for_run,
                                worker_session_id: session_for_run,
                                admitted_at_ms,
                            },
                        )
                    });
                    if pre_admit && let Some(rec) = record.clone() {
                        let _ = pending_prov_for_run.set(rec);
                    }
                    async move {
                        if !matches!(announced.await, Ok(true)) {
                            return Ok(None);
                        }
                        if !pre_admit && let (Some(prov), Some(rec)) = (prov_for_run.as_deref(), record) {
                            admit_launch(&board, prov, &id, rec).await?;
                        }
                        let lease = admission.acquire(&label, owner_key.as_deref(), &admission_cancel).await?;
                        job.set_slot(lease.yielder());
                        job.set_stage(super::stages::TurnStage::Admitted);
                        mixdog_rt::time::immediate().await;
                        let outcome = if job.is_cancelled() {
                            Ok(None)
                        } else {
                            work_until_cancelled(run(job.clone(), notify_for_run), &admission_cancel, &job, &*sessions).await
                        };
                        lease.release().await;
                        publish_status_after_tick(status_changed);
                        outcome.map(|value| value.map(|v| TaskResult::Json(v.value)))
                    }
                },
            )?
        };
        let job = handle.get().cloned().ok_or_else(|| "agent job did not start".to_owned())?;
        let turns = self.turns.clone();
        self.board.set_report_appendix(
            &id,
            Arc::new(move |current: Option<&str>| match current.filter(|s| !s.is_empty()).map(str::to_owned).or_else(|| session.clone()) {
                Some(session) => turns.not_done_report(&session),
                None => String::new(),
            }),
        );
        self.board.set_hop(&id, context.hop.as_ref().and_then(|h| h.as_u64()).map_or(0, |h| u32::try_from(h).unwrap_or(u32::MAX)));
        if let Some(call) = non_empty(&context.tool_call_id) {
            self.starts.record(&call, &id);
        }
        (self.status_changed)();
        Ok((job, published, pending_prov.get().cloned()))
    }
}
