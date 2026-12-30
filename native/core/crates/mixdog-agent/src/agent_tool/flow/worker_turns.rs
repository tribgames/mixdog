//! The one owner of a worker session's turn status. Every
//! turn the worker runs (a send's or spawn's own, a follow-up queued behind it, one the drain
//! after a stopped turn starts) is reported by the route that runs it. At a turn's real start
//! the owner stamps the row `running`; at its outcome it settles the row as a send's result
//! reads it. Turns are keyed by their own id, so an earlier turn's late settle never touches the
//! next one.
//!
//! The idle-progress watchdog is the run host's sweep (`run_host::watchdog`); a turn it stopped
//! settles its row as a stall. The row's live progress is read from the session (`Workers::live`).

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;

use mixdog_tools::orch::agent::TaskResult;
use serde_json::Map;
use serde_json::Value;

use crate::agent_tool::board::Completion;
use crate::agent_tool::board::JobBoard;
use crate::agent_tool::board::JobMeta;
use crate::agent_tool::board::JobOwner;
use crate::agent_tool::board::NewJob;
use crate::agent_tool::scope::Scope;
use crate::agent_tool::watchdog::WATCHDOG_STALL_FAILURE;
use crate::agent_tool::watchdog::WATCHDOG_STOP_ERROR;

use super::reconcile::FinalStatus;
use super::reconcile::JobHandle;
use super::result::abnormal_empty_finish_error;
use super::result::completion_value;
use super::seams::RowUpdate;
use super::seams::SessionNames;
use super::seams::TurnListener;
use super::seams::TurnOutcome;
use super::seams::TurnSource;
use super::seams::TurnStart;
use super::seams::Unobserve;
use super::seams::WorkerRows;
use crate::agent_tool::stamp::iso_from_ms;
use crate::env::Clock;

/// The row's `failureReason` for a turn the process exit cut off.
pub const PROCESS_RESTART_FAILURE: &str = "process-restart";
/// The row's `failureReason` for a turn whose compaction failed.
pub const COMPACT_FAILED_FAILURE: &str = "compact-failed";

/// Context for a follow-up queued behind a running worker turn: whichever turn runs it, as its own later turn or as steering,
/// [`WorkerTurns`] delivers that turn's completion or failure notification to the owner unless the turn's own notice reaches
/// the owner's session already.
#[derive(Clone)]
pub struct QueuedFollowup {
    pub board: JobBoard,
    pub owner: JobOwner,
    pub hop: u32,
    pub meta: JobMeta,
    pub identity: Map<String, Value>,
    pub canonical: bool,
    pub agent: String,
    /// Durable provenance task id recorded at queue admission (`queued-send-...`), linked to the
    /// concrete `JobBoard` task id if the follow-up runs as its own turn.
    pub queued_task_id: Option<String>,
    /// The queued send's lease ([`mixdog_core_api::work_provenance::WorkLease`]): it holds its loops for as long as the
    /// follow-up is watched, through the turn that runs it, and ends where the follow-up does.
    pub lease: Option<Arc<mixdog_core_api::work_provenance::WorkLease>>,
    /// The client submission id its prompt is queued under, which the turn that runs it reports; `None` from a queue that
    /// reports none.
    pub submission: Option<String>,
}

/// Disarms a pending [`QueuedFollowup`] watch unless [`Self::commit`] is called after enqueue succeeds.
pub struct QueuedGuard {
    disarm: Option<Box<dyn FnOnce() + Send>>,
    on_commit: Option<Box<dyn FnOnce() + Send>>,
}

impl QueuedGuard {
    pub fn noop() -> Self {
        Self { disarm: None, on_commit: None }
    }

    /// Whether the follow-up is watched: its turn's completion reaches the owner.
    pub fn armed(&self) -> bool {
        self.disarm.is_some()
    }

    pub fn commit(mut self) {
        self.disarm = None;
        if let Some(on_commit) = self.on_commit.take() {
            on_commit();
        }
    }
}

impl Drop for QueuedGuard {
    fn drop(&mut self) {
        if let Some(disarm) = self.disarm.take() {
            disarm();
        }
    }
}

struct Current {
    turn_id: String,
    job: Option<Arc<JobHandle>>,
    queued: Option<(QueuedFollowup, String)>,
}

/// A turn's outcome as its row settled at its ending, with the follow-up job it carried, settled once the turn has.
struct Ending {
    turn_id: String,
    queued: Option<(QueuedFollowup, String)>,
    /// The session the turn's own notice reaches (its job's, or its follow-up's).
    notified: Option<String>,
    agent: String,
    stalled: bool,
    cancelled: bool,
}

/// A follow-up waiting in a session's queue for the turn that runs it.
struct Watched {
    id: u64,
    followup: QueuedFollowup,
    /// Its send was accepted into the worker's queue.
    committed: bool,
}

impl Watched {
    fn ran_in(&self, submissions: &[String]) -> bool {
        self.followup.submission.as_ref().is_some_and(|submission| submissions.contains(submission))
    }
}

/// A follow-up a settled turn took as steering before its send's acceptance returned: reported once the send commits.
struct Absorbed {
    followup: QueuedFollowup,
    outcome: TurnOutcome,
    agent: String,
    stalled: bool,
    at_ms: i64,
}

#[derive(Default)]
struct OwnerState {
    current: Option<Current>,
    ending: Option<Ending>,
    /// Submission id → the job it submits.
    claims: HashMap<String, Option<Arc<JobHandle>>>,
    /// Follow-ups queued behind an in-flight turn, waiting in case they start as their own later turn.
    queued: VecDeque<Watched>,
    absorbed: HashMap<u64, Absorbed>,
    next_queued_id: u64,
    started: u64,
}

impl OwnerState {
    /// Takes out the waiting follow-ups queued under `submissions`.
    fn take_watched(&mut self, submissions: &[String]) -> VecDeque<Watched> {
        let (taken, waiting): (VecDeque<_>, VecDeque<_>) = self.queued.drain(..).partition(|watched| watched.ran_in(submissions));
        self.queued = waiting;
        taken
    }
}

struct Owner {
    session_id: String,
    state: Mutex<OwnerState>,
    unobserve: Mutex<Option<Unobserve>>,
}

impl Owner {
    fn state(&self) -> std::sync::MutexGuard<'_, OwnerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Inner {
    source: Arc<dyn TurnSource>,
    rows: Arc<dyn WorkerRows>,
    names: Arc<dyn SessionNames>,
    clock: Arc<dyn Clock>,
    changed: Arc<dyn Fn() + Send + Sync>,
    owners: Mutex<HashMap<String, Arc<Owner>>>,
}

#[derive(Clone)]
pub struct WorkerTurns {
    inner: Arc<Inner>,
}

/// The turn a dispatch submits: its submission id, and the release for the dispatch's end.
pub struct Claim {
    pub submission_id: String,
    owner: Option<(Arc<Owner>, u64)>,
    turns: Option<WorkerTurns>,
    session_id: String,
    job: Option<Arc<JobHandle>>,
    /// A claim whose release is not the owner's (a host's own bookkeeping, or a test's).
    custom: Option<Box<dyn Fn(FinalStatus) + Send + Sync>>,
}

/// What a dispatch asks of the one owner of a worker's turn status: the claim of the turn it
/// submits and the observation of turns queued behind a running one.
#[async_trait::async_trait]
pub trait TurnOwner: Send + Sync {
    fn claim(&self, session_id: &str, job: Option<Arc<JobHandle>>) -> Claim;
    fn observe(&self, session_id: &str) -> bool;
    /// Watches a follow-up queued behind a busy turn so an unclaimed later turn notifies its owner.
    fn watch_queued(&self, _session_id: &str, _followup: QueuedFollowup) -> QueuedGuard {
        QueuedGuard::noop()
    }
    /// Taken before [`Self::claim`] and held through its release ([`WorkerTurns::hold`]).
    async fn hold(&self, _session_id: &str) -> Box<dyn Send> {
        Box::new(())
    }
}

#[async_trait::async_trait]
impl TurnOwner for WorkerTurns {
    fn claim(&self, session_id: &str, job: Option<Arc<JobHandle>>) -> Claim {
        WorkerTurns::claim(self, session_id, job)
    }

    async fn hold(&self, session_id: &str) -> Box<dyn Send> {
        WorkerTurns::hold(self, session_id).await
    }

    fn observe(&self, session_id: &str) -> bool {
        WorkerTurns::observe(self, session_id)
    }

    fn watch_queued(&self, session_id: &str, followup: QueuedFollowup) -> QueuedGuard {
        WorkerTurns::watch_queued(self, session_id, followup)
    }
}

/// A settled turn's row status, whether the watchdog stopped it (`settledTurnStatus`), and whether
/// compaction failed: only a cancel of the turn's job reads cancelled; a watchdog stop of an
/// unfinished turn is a stall; any other unfinished turn (a pane stop included) and an abnormal
/// empty finish are errors.
fn settled_turn_status(outcome: &TurnOutcome, agent: &str, job: Option<&JobHandle>) -> (FinalStatus, bool, bool) {
    if job.is_some_and(JobHandle::is_cancelled) {
        return (FinalStatus::Cancelled, false, false);
    }
    if !outcome.done {
        return (FinalStatus::Error, outcome.stalled, outcome.compact_failed);
    }
    match &outcome.result {
        Some(result) if abnormal_empty_finish_error(result, agent).is_some() => (FinalStatus::Error, false, false),
        _ => (FinalStatus::Idle, false, false),
    }
}

/// A job reports the route its turn was admitted with, whatever its session ran when the job was made.
fn take_turn_route(meta: &mut JobMeta, identity: Option<&mut Map<String, Value>>, route: &Map<String, Value>) {
    if route.is_empty() {
        return;
    }
    let text = |key: &str| route.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
    meta.provider = text("provider");
    meta.model = text("model");
    meta.effort = text("effort");
    meta.fast = Some(route.get("fast") == Some(&Value::Bool(true)));
    if let Some(identity) = identity {
        for key in ["provider", "model"] {
            identity.insert(key.to_owned(), route.get(key).cloned().unwrap_or(Value::Null));
        }
    }
}

fn register_queued_job(followup: &QueuedFollowup, started_at_ms: i64) -> Option<String> {
    let label = followup
        .meta
        .tag
        .clone()
        .filter(|t| !t.is_empty())
        .or_else(|| followup.meta.session_id.clone().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "send".to_owned());
    let id = followup
        .board
        .register(NewJob {
            task_id: None,
            operation: "send".to_owned(),
            label: Some(label),
            owner: followup.owner.clone(),
            meta: followup.meta.clone(),
            notify_on_cancel: true,
            cancel: None,
            block_task_cancel: false,
            started_at_ms: Some(started_at_ms),
            cwd: None,
            render: None,
        })
        .ok()?;
    followup.board.set_hop(&id, followup.hop);
    Some(id)
}

/// The turn that runs a queued follow-up holds its loops and is its provenance's live turn.
fn bind_queued_provenance(followup: &mut QueuedFollowup, session_id: &str, turn_id: &str, task_id: &str) {
    let Some(prov) = followup.board.provenance() else { return };
    // Let go of when an earlier turn seemed to take it: the turn that runs it holds its loops again.
    if followup.lease.is_none() {
        followup.lease = followup.queued_task_id.as_deref().and_then(|queued| prov.hold(queued)).map(Arc::new);
    }
    prov.bind_live_turn(session_id, turn_id, task_id);
    let orig_queued_id = followup.queued_task_id.clone();
    let board_task_id = task_id.to_owned();
    let worker_session = session_id.to_owned();
    let worker_turn = turn_id.to_owned();
    drop(mixdog_rt::spawn("agent-queued-provenance-link", mixdog_rt::TaskClass::Work, async move {
        if let Some(qid) = orig_queued_id {
            prov.link_queued_task(&qid, &board_task_id).await;
        }
        prov.bind_worker_turn(&board_task_id, &worker_session, &worker_turn).await;
    }));
}

fn settle_queued_job(followup: &QueuedFollowup, task_id: &str, outcome: &TurnOutcome, agent: &str, stalled: bool, cancelled: bool) {
    let partial = || {
        outcome.result.as_ref().map(|r| r.report_text()).filter(|text| !text.is_empty()).map(|text| {
            let mut value = followup.identity.clone();
            value.insert("content".into(), Value::String(text.to_owned()));
            TaskResult::Json(Value::Object(value))
        })
    };
    if cancelled {
        followup.board.settle_cancelled(task_id, partial());
        return;
    }
    if stalled {
        followup.board.complete(
            task_id,
            Completion {
                result: partial(),
                error: Some(WATCHDOG_STOP_ERROR.to_owned()),
                terminal_reason: Some("agent-watchdog-partial".to_owned()),
                ..Completion::new("failed")
            },
        );
        return;
    }
    if outcome.done {
        if let Some(result) = &outcome.result {
            let agent_name = if agent.is_empty() { followup.agent.as_str() } else { agent };
            let value = completion_value(&followup.identity, result, followup.canonical, agent_name);
            let completion = match &value.error {
                Some(error) => Completion {
                    result: Some(value.task_result()),
                    error: Some(error.clone()),
                    terminal_reason: Some("agent-empty-final".to_owned()),
                    ..Completion::new("failed")
                },
                None => {
                    Completion { result: Some(value.task_result()), terminal_reason: Some("agent-queued-followup".to_owned()), ..Completion::new("completed") }
                }
            };
            followup.board.complete(task_id, completion);
        } else {
            followup.board.complete(task_id, Completion { terminal_reason: Some("agent-queued-followup".to_owned()), ..Completion::new("completed") });
        }
        return;
    }
    followup.board.complete(
        task_id,
        Completion {
            error: Some("queued follow-up turn did not complete".to_owned()),
            terminal_reason: Some("agent-queued-followup-failed".to_owned()),
            ..Completion::new("failed")
        },
    );
}

/// A follow-up a bare turn took as steering is reported to its owner with that turn's outcome.
fn settle_absorbed(followup: QueuedFollowup, session_id: &str, outcome: &TurnOutcome, agent: &str, stalled: bool, at_ms: i64) {
    let Some(task_id) = register_queued_job(&followup, at_ms) else { return };
    let Some((prov, queued)) = followup.board.provenance().zip(followup.queued_task_id.clone()) else {
        settle_queued_job(&followup, &task_id, outcome, agent, stalled, false);
        return;
    };
    let (session_id, outcome, agent) = (session_id.to_owned(), outcome.clone(), agent.to_owned());
    // The settle marks the board task's record, which the link creates; the send's lease holds the loop until then.
    drop(mixdog_rt::spawn("agent-absorbed-followup", mixdog_rt::TaskClass::Work, async move {
        prov.link_queued_task(&queued, &task_id).await;
        prov.bind_worker_turn(&task_id, &session_id, &outcome.turn_id).await;
        settle_queued_job(&followup, &task_id, &outcome, &agent, stalled, false);
    }));
}

impl WorkerTurns {
    pub fn new(
        source: Arc<dyn TurnSource>,
        rows: Arc<dyn WorkerRows>,
        names: Arc<dyn SessionNames>,
        clock: Arc<dyn Clock>,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self { inner: Arc::new(Inner { source, rows, names, clock, changed, owners: Mutex::new(HashMap::new()) }) }
    }

    /// `settledWorkerStatus` then the write: the row settles on the turn's real outcome.
    /// `owed`: the task whose owner is to be told of this end; `cut`: the task the core's stop cut.
    #[allow(clippy::too_many_arguments)]
    fn settle_row(
        &self,
        session_id: &str,
        status: FinalStatus,
        stalled: bool,
        compact_failed: bool,
        job: Option<&JobHandle>,
        owed: Option<String>,
        cut: Option<String>,
    ) {
        let restarted = cut.is_some() || job.is_some_and(|j| j.is_cancelled() && j.terminal_reason().as_deref() == Some(PROCESS_RESTART_FAILURE));
        let mut update = if restarted {
            RowUpdate {
                status: Some("failed".into()),
                stage: Some("failed".into()),
                failure_reason: Some(PROCESS_RESTART_FAILURE.into()),
                task_id: cut.or_else(|| job.map(|j| j.task_id().to_owned())).map(Some),
                ..RowUpdate::default()
            }
        } else if stalled {
            // A watchdog stop is a failure whatever partial output it handed back.
            RowUpdate {
                status: Some("failed".into()),
                stage: Some("failed".into()),
                failure_reason: Some(WATCHDOG_STALL_FAILURE.into()),
                ..RowUpdate::default()
            }
        } else {
            RowUpdate {
                status: Some(status.word().into()),
                stage: Some(status.word().into()),
                failure_reason: compact_failed.then(|| COMPACT_FAILED_FAILURE.into()),
                ..RowUpdate::default()
            }
        };
        update.finished_at = Some(iso_from_ms(self.inner.clock.now_ms()));
        update.report_owed = owed.filter(|_| !restarted);
        let tag = self.inner.names.tag_for_session(session_id);
        self.inner.rows.upsert(session_id, tag.as_deref(), update);
        (self.inner.changed)();
    }

    fn turn_started(&self, owner: &Owner, start: TurnStart) {
        let (job, queued_followup, session_id) = {
            let mut state = owner.state();
            state.started += 1;
            let claim = start.submission_ids.iter().find(|id| state.claims.contains_key(*id)).cloned();
            let job = claim.and_then(|id| state.claims.remove(&id)).flatten();
            let queued_followup = if job.is_some() {
                // A claimed turn (new idle send or completion wake) started: an earlier follow-up its queue does not name was
                // already absorbed; one it names is found by the turn that runs it.
                state.queued.retain(|watched| watched.followup.submission.is_some());
                None
            } else {
                let carried = state
                    .queued
                    .iter()
                    .position(|watched| watched.ran_in(&start.submission_ids))
                    .or_else(|| state.queued.iter().position(|watched| watched.followup.submission.is_none()));
                carried.and_then(|at| state.queued.remove(at)).map(|Watched { mut followup, .. }| {
                    take_turn_route(&mut followup.meta, Some(&mut followup.identity), &start.route);
                    followup
                })
            };
            state.current = Some(Current { turn_id: start.turn_id.clone(), job: job.clone(), queued: None });
            (job, queued_followup, owner.session_id.clone())
        };
        if let Some(job) = &job {
            job.board().update_meta(job.task_id(), |meta| take_turn_route(meta, None, &start.route));
        }
        let queued_task_id = queued_followup.as_ref().and_then(|f| register_queued_job(f, start.started_at_ms));
        if let (Some(mut followup), Some(task_id)) = (queued_followup, queued_task_id.clone()) {
            bind_queued_provenance(&mut followup, &session_id, &start.turn_id, &task_id);
            let mut state = owner.state();
            if let Some(current) = state.current.as_mut().filter(|c| c.turn_id == start.turn_id) {
                current.queued = Some((followup, task_id));
            }
        }
        let active_task_id = job.as_ref().map(|j| j.task_id().to_owned()).or(queued_task_id);
        let tag = self.inner.names.tag_for_session(&session_id);
        self.inner.rows.upsert(
            &session_id,
            tag.as_deref(),
            RowUpdate {
                status: Some("running".into()),
                stage: Some("running".into()),
                // The turn's own task: a restart that ends this turn reports it by id.
                task_id: Some(active_task_id),
                turn_started_at: Some(iso_from_ms(start.started_at_ms)),
                ..RowUpdate::default()
            },
        );
        (self.inner.changed)();
    }

    fn turn_ending(&self, owner: &Owner, outcome: &TurnOutcome) {
        let (job, queued) = {
            let mut state = owner.state();
            match state.current.take() {
                Some(current) if current.turn_id == outcome.turn_id => (current.job, current.queued),
                other => {
                    state.current = other;
                    return;
                }
            }
        };
        let agent = self.inner.names.agent(&owner.session_id).unwrap_or_default();
        let queued_cancelled =
            queued.as_ref().is_some_and(|(followup, task_id)| followup.board.get(task_id, &Scope::default()).is_some_and(|s| s.status == "cancelled"));
        let (status, stalled, compact_failed) =
            if queued_cancelled { (FinalStatus::Cancelled, false, false) } else { settled_turn_status(outcome, &agent, job.as_deref()) };
        let notified = match &job {
            Some(job) => job.board().notify_session(job.task_id()),
            None => queued.as_ref().and_then(|(followup, _)| followup.owner.notify_session()),
        };
        let task = job.as_ref().map(|job| job.task_id()).or(queued.as_ref().map(|(_, task_id)| task_id.as_str()));
        let owed = task.filter(|_| notified.is_some() && !matches!(status, FinalStatus::Cancelled)).map(str::to_owned);
        let cut = task.filter(|_| outcome.core_stopped && !job.as_deref().is_some_and(JobHandle::is_cancelled) && !queued_cancelled).map(str::to_owned);
        self.settle_row(&owner.session_id, status, stalled, compact_failed, job.as_deref(), owed, cut);
        if let Some(queued) = &queued
            && let Some(prov) = queued.0.board.provenance()
        {
            prov.unbind_live_turn(&owner.session_id, &outcome.turn_id, &queued.1);
        }
        owner.state().ending = Some(Ending { turn_id: outcome.turn_id.clone(), queued, notified, agent, stalled, cancelled: queued_cancelled });
    }

    fn turn_settled(&self, owner: &Owner, outcome: TurnOutcome) {
        let at_ms = self.inner.clock.now_ms();
        let (ending, taken, released, leases) = {
            let mut state = owner.state();
            let ending = state.ending.take_if(|ending| ending.turn_id == outcome.turn_id);
            let (mut taken, mut released) = (Vec::new(), Vec::new());
            let ran = state.take_watched(&outcome.submissions);
            if let Some(ending) = &ending {
                // A follow-up the turn took as steering is answered by it: a session the turn's own notice reaches hears it
                // once, any other gets the turn's outcome as its follow-up's report.
                let mut notified: Vec<String> = ending.notified.iter().cloned().collect();
                for Watched { id, followup, committed } in ran {
                    let session = followup.owner.notify_session();
                    if session.as_ref().is_some_and(|session| notified.contains(session)) {
                        released.push(followup);
                        continue;
                    }
                    notified.extend(session);
                    if committed {
                        taken.push(followup);
                    } else {
                        let absorbed = Absorbed { followup, outcome: outcome.clone(), agent: ending.agent.clone(), stalled: ending.stalled, at_ms };
                        state.absorbed.insert(id, absorbed);
                    }
                }
            } else {
                // Under way before its session was first observed: it reports nothing, and what it took waits no longer.
                released.extend(ran.into_iter().map(|watched| watched.followup));
            }
            // A follow-up still waiting when no turn starts after this one unasked waits for a decision (or, from a queue that
            // names none, was taken as steering): its lease ends with this turn, and a turn that runs it later holds again.
            let leases: Vec<_> =
                if outcome.queued { Vec::new() } else { state.queued.iter_mut().filter_map(|watched| watched.followup.lease.take()).collect() };
            (ending, taken, released, leases)
        };
        drop((released, leases));
        let Some(Ending { queued, agent, stalled, cancelled, .. }) = ending else { return };
        if let Some((followup, task_id)) = queued {
            settle_queued_job(&followup, &task_id, &outcome, &agent, stalled, cancelled);
        }
        for followup in taken {
            settle_absorbed(followup, &owner.session_id, &outcome, &agent, stalled, at_ms);
        }
    }

    /// What the row writes of `session_id`'s turns read of the session stays at hand until the guard drops
    /// ([`WorkerRows::hold`]).
    pub async fn hold(&self, session_id: &str) -> Box<dyn Send> {
        self.inner.rows.hold(session_id).await
    }

    /// Observes `session_id`'s turns through the route that runs them; `false` when that route
    /// reports none.
    pub fn observe(&self, session_id: &str) -> bool {
        self.owner_of(session_id).is_some()
    }

    /// Arms delivery for a follow-up queued behind an in-flight turn on `session_id`.
    pub fn watch_queued(&self, session_id: &str, followup: QueuedFollowup) -> QueuedGuard {
        let Some(owner) = self.owner_of(session_id) else {
            return QueuedGuard::noop();
        };
        let id = {
            let mut state = owner.state();
            state.next_queued_id += 1;
            let id = state.next_queued_id;
            state.queued.push_back(Watched { id, followup, committed: false });
            id
        };
        let owner = Arc::downgrade(&owner);
        let committed = owner.clone();
        QueuedGuard {
            disarm: Some(Box::new(move || {
                if let Some(owner) = owner.upgrade() {
                    let mut state = owner.state();
                    state.queued.retain(|watched| watched.id != id);
                    state.absorbed.remove(&id);
                }
            })),
            on_commit: Some(Box::new(move || {
                let Some(owner) = committed.upgrade() else { return };
                let absorbed = {
                    let mut state = owner.state();
                    if let Some(watched) = state.queued.iter_mut().find(|watched| watched.id == id) {
                        watched.committed = true;
                    }
                    state.absorbed.remove(&id)
                };
                if let Some(Absorbed { followup, outcome, agent, stalled, at_ms }) = absorbed {
                    settle_absorbed(followup, &owner.session_id, &outcome, &agent, stalled, at_ms);
                }
            })),
        }
    }

    /// Disarms a queued follow-up watch by its admitted `queued_task_id` during a scoped undo stop.
    pub fn disarm_queued_task(&self, session_id: &str, queued_task_id: &str) -> bool {
        let owners = self.inner.owners.lock().unwrap_or_else(|e| e.into_inner());
        let Some(owner) = owners.get(session_id) else {
            return false;
        };
        let mut state = owner.state();
        let before = state.queued.len() + state.absorbed.len();
        state.queued.retain(|watched| watched.followup.queued_task_id.as_deref() != Some(queued_task_id));
        state.absorbed.retain(|_, absorbed| absorbed.followup.queued_task_id.as_deref() != Some(queued_task_id));
        state.queued.len() + state.absorbed.len() != before
    }

    /// Returns `(worker_turn_id, board_task_id)` if the queued follow-up identified by
    /// `queued_task_id` has already started (or is settling) on `session_id`.
    pub fn active_turn_for_queued_task(&self, session_id: &str, queued_task_id: &str) -> Option<(String, String)> {
        let owners = self.inner.owners.lock().unwrap_or_else(|e| e.into_inner());
        let owner = owners.get(session_id)?;
        let state = owner.state();
        if let Some(current) = state.current.as_ref()
            && let Some((followup, board_task_id)) = current.queued.as_ref()
            && followup.queued_task_id.as_deref() == Some(queued_task_id)
        {
            return Some((current.turn_id.clone(), board_task_id.clone()));
        }
        if let Some(ending) = state.ending.as_ref()
            && let Some((followup, board_task_id)) = ending.queued.as_ref()
            && followup.queued_task_id.as_deref() == Some(queued_task_id)
        {
            return Some((ending.turn_id.clone(), board_task_id.clone()));
        }
        None
    }

    fn owner_of(&self, session_id: &str) -> Option<Arc<Owner>> {
        if session_id.is_empty() {
            return None;
        }
        let mut owners = self.inner.owners.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = owners.get(session_id) {
            return Some(existing.clone());
        }
        let owner = Arc::new(Owner { session_id: session_id.to_owned(), state: Mutex::default(), unobserve: Mutex::new(None) });
        let listener = Arc::new(OwnerListener { turns: Arc::downgrade(&self.inner), owner: owner.clone() });
        let unobserve = self.inner.source.observe_session_turns(session_id, listener)?;
        *owner.unobserve.lock().unwrap_or_else(|e| e.into_inner()) = Some(unobserve);
        owners.insert(session_id.to_owned(), owner.clone());
        Some(owner)
    }

    /// The turn `job` submits on `session_id`: its submission id, which the route reports on that
    /// turn's start (the turn then carries the job), and `release` for the dispatch's end. A
    /// dispatch that started no turn at all (it failed before one opened) settles the row itself.
    pub fn claim(&self, session_id: &str, job: Option<Arc<JobHandle>>) -> Claim {
        // Unique across processes: a resumed session answers a submission id it already holds with that earlier turn.
        let submission_id = format!("agent-turn-{}", mixdog_ai::registry::accounting::random_uuid().replace('-', ""));
        let owner = self.owner_of(session_id).map(|owner| {
            let started_before = {
                let mut state = owner.state();
                state.claims.insert(submission_id.clone(), job.clone());
                state.started
            };
            (owner, started_before)
        });
        Claim { submission_id, owner, turns: Some(self.clone()), session_id: session_id.to_owned(), job, custom: None }
    }

    /// A deleted session runs no further turn.
    pub fn forget(&self, session_id: &str) {
        let owner = self.inner.owners.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
        if let Some(unobserve) = owner.and_then(|o| o.unobserve.lock().unwrap_or_else(|e| e.into_inner()).take()) {
            unobserve();
        }
    }

    pub fn dispose(&self) {
        let ids: Vec<String> = self.inner.owners.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        for id in ids {
            self.forget(&id);
        }
    }
}

impl Claim {
    /// A claim that releases through release.
    pub fn custom(submission_id: String, release: Box<dyn Fn(FinalStatus) + Send + Sync>) -> Self {
        Self { submission_id, owner: None, turns: None, session_id: String::new(), job: None, custom: Some(release) }
    }

    pub fn release(&self, status: FinalStatus) {
        if let Some(release) = &self.custom {
            release(status);
            return;
        }
        let (Some((owner, started_before)), Some(turns)) = (&self.owner, &self.turns) else { return };
        let settle = {
            let mut state = owner.state();
            if state.claims.remove(&self.submission_id).is_none() {
                return;
            }
            state.current.is_none() && state.started == *started_before
        };
        if settle {
            turns.settle_row(&self.session_id, status, false, false, self.job.as_deref(), None, None);
        }
    }
}

struct OwnerListener {
    turns: Weak<Inner>,
    owner: Arc<Owner>,
}

impl TurnListener for OwnerListener {
    fn turn_started(&self, start: TurnStart) {
        if let Some(inner) = self.turns.upgrade() {
            WorkerTurns { inner }.turn_started(&self.owner, start);
        }
    }

    fn turn_ending(&self, outcome: &TurnOutcome) {
        if let Some(inner) = self.turns.upgrade() {
            WorkerTurns { inner }.turn_ending(&self.owner, outcome);
        }
    }

    fn turn_settled(&self, outcome: TurnOutcome) {
        if let Some(inner) = self.turns.upgrade() {
            WorkerTurns { inner }.turn_settled(&self.owner, outcome);
        }
    }

    fn follow_ups_dropped(&self, submissions: &[String]) {
        let dropped = self.owner.state().take_watched(submissions);
        drop(dropped);
    }
}
