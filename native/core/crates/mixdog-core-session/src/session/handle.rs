//! `SessionHandle`: what the rest of the core holds of a loaded thread. C0 control goes to
//! the control cell (RT-C, never waits), attach goes to the feed (RT-C, under the feed lock),
//! reads of the acked view need no actor, and mutations go through the actor's inbox.

use std::sync::Arc;
use std::sync::Weak;

use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::stages::TurnStage;
use mixdog_agent::agent_tool::flow::stages::warned;
use mixdog_app_protocol::v2::feed::ResumeWindow;
use mixdog_app_protocol::v2::thread::ThreadClearParams;
use mixdog_app_protocol::v2::thread::ThreadForkParams;
use mixdog_app_protocol::v2::thread::ThreadResumeParams;
use mixdog_app_protocol::v2::thread::ThreadRewindParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::Feed;
use mixdog_core_api::FeedSource;
use mixdog_core_api::Reply;
use mixdog_core_api::RunControl;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::Caller;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Subscribe;
use mixdog_core_api::feed::AttachDecision;
use mixdog_core_api::feed::AttachRequest;
use mixdog_core_api::feed::AttachStart;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::ResumeFrom;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::QueuedId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_core_api::thread::Decision;
use mixdog_core_api::thread::Stop;
use mixdog_core_api::thread::stop_reply;
use mixdog_core_base::support::on_lane;
use mixdog_core_base::support::on_lane_wait;
use mixdog_rt::Scope;
use mixdog_tools::policy::SessionSurface;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;

use super::SessionDeps;
use super::actor::ForkSource;
use super::actor::HistoryRevision;
use super::actor::Inbox;
use super::actor::RewindPreview;
use super::control::ControlCell;
use super::control::Ctl;
use super::directory::CreateSpec;
use super::directory::DirInner;
use super::pending;
use super::prompt_submission::LaneAttachments;
use super::prompt_submission::LongText;
use super::prompt_submission::NoStore;
use super::prompt_submission::Submission;
use super::prompt_submission::materialize_prompt_submission;
use super::prompt_submission::touches_store;
use super::run::ProducerMsg;
use super::state::Queued;
use super::stop;
use super::view::SnapshotParams;
use mixdog_core_base::approvals::Lineage;

mod history;
mod stop_requests;
use mixdog_core_ports::ports::gate::LiveHeader;
use mixdog_core_ports::ports::threads::Section;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ResumedToolsPhase {
    #[default]
    Done,
    /// Cold-opened with `for_use = false`; promotes to `InFlight` on first use.
    PendingOpen,
    /// Background `refresh_resumed_tools` task is armed or running.
    InFlight,
}

struct ResumedToolsState {
    phase: ResumedToolsPhase,
    generation: u64,
    active_tasks: usize,
    entered: bool,
    completed: bool,
    cancel: mixdog_rt::CancellationToken,
}

impl Default for ResumedToolsState {
    fn default() -> Self {
        Self { phase: ResumedToolsPhase::Done, generation: 0, active_tasks: 0, entered: false, completed: true, cancel: mixdog_rt::CancellationToken::new() }
    }
}

/// Coordinates the background open-time `refresh_resumed_tools` task with `turn/start`,
/// unload, delete, and shutdown without blocking cold open.
#[derive(Default)]
pub(crate) struct ResumedToolsGate {
    state: std::sync::Mutex<ResumedToolsState>,
    changed: tokio::sync::Notify,
}

impl ResumedToolsGate {
    fn lock(&self) -> std::sync::MutexGuard<'_, ResumedToolsState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn begin(&self) {
        let mut state = self.lock();
        state.phase = ResumedToolsPhase::InFlight;
        state.generation += 1;
        state.completed = false;
    }

    pub(crate) fn mark_pending_open(&self) {
        let mut state = self.lock();
        state.phase = ResumedToolsPhase::PendingOpen;
        state.completed = false;
    }

    pub(crate) fn is_pending_open(&self) -> bool {
        self.lock().phase == ResumedToolsPhase::PendingOpen
    }

    /// Promotes a `for_use = false` cold-opened thread into an in-flight refresh once.
    pub(crate) fn try_promote(&self, closed: &std::sync::atomic::AtomicBool) -> bool {
        let mut state = self.lock();
        if state.phase != ResumedToolsPhase::PendingOpen || state.cancel.is_cancelled() || closed.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        state.phase = ResumedToolsPhase::InFlight;
        state.generation += 1;
        true
    }

    /// Registers a spawned `refresh_resumed_tools` task for the current generation.
    pub(crate) fn start_task(&self) -> (u64, mixdog_rt::CancellationToken) {
        let mut state = self.lock();
        state.active_tasks += 1;
        (state.generation, state.cancel.clone())
    }

    pub(crate) fn try_enter(&self, generation: u64, token: &mixdog_rt::CancellationToken, closed: &std::sync::atomic::AtomicBool) -> bool {
        let mut state = self.lock();
        if state.generation != generation || token.is_cancelled() || closed.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        state.entered = true;
        true
    }

    pub(crate) fn mark_completed(&self, generation: u64) {
        let mut state = self.lock();
        if state.generation == generation && !state.cancel.is_cancelled() {
            state.completed = true;
        }
    }

    pub(crate) fn finish_task(&self, generation: u64) {
        let notify = {
            let mut state = self.lock();
            state.active_tasks = state.active_tasks.saturating_sub(1);
            if state.generation == generation && state.phase == ResumedToolsPhase::InFlight {
                state.phase = ResumedToolsPhase::Done;
            }
            state.phase == ResumedToolsPhase::Done && state.active_tasks == 0
        };
        if notify {
            self.changed.notify_waiters();
        }
    }

    /// Finishes an armed gate whose task was never spawned (e.g. `publish_opened` failed).
    pub(crate) fn abort_unspawned(&self) {
        let notify = {
            let mut state = self.lock();
            state.cancel.cancel();
            state.phase = ResumedToolsPhase::Done;
            state.active_tasks == 0
        };
        if notify {
            self.changed.notify_waiters();
        }
    }

    /// Re-arms an uncompleted gate after a failed delete reopens the thread, giving it a fresh
    /// cancellation token and generation so any unwinding prior task cannot clobber the new state.
    pub(crate) fn rearm_after_reopen(&self) -> bool {
        {
            let mut state = self.lock();
            state.cancel = mixdog_rt::CancellationToken::new();
            if state.completed {
                return false;
            }
            state.generation += 1;
            state.phase = ResumedToolsPhase::PendingOpen;
            state.entered = false;
        }
        // A start already waiting sees the gate pending again and promotes it.
        self.changed.notify_waiters();
        true
    }

    /// Waits for the gate to settle (`true`) or to be pending-open (`false`): a waiter that finds it pending promotes it.
    async fn settled_or_pending(&self) -> bool {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let state = self.lock();
                if state.phase == ResumedToolsPhase::PendingOpen {
                    return false;
                }
                if state.phase == ResumedToolsPhase::Done && state.active_tasks == 0 {
                    return true;
                }
            }
            changed.await;
        }
    }

    /// Cancels the refresh task and reports whether a task was still in flight.
    pub(crate) fn cancel(&self) -> bool {
        let (in_flight, notify) = {
            let mut state = self.lock();
            state.cancel.cancel();
            let in_flight = state.phase == ResumedToolsPhase::InFlight || state.active_tasks > 0;
            if state.phase == ResumedToolsPhase::PendingOpen {
                state.phase = ResumedToolsPhase::Done;
            }
            (in_flight, state.phase == ResumedToolsPhase::Done && state.active_tasks == 0)
        };
        if notify {
            self.changed.notify_waiters();
        }
        in_flight
    }

    pub(crate) fn was_entered(&self) -> bool {
        self.lock().entered
    }

    pub(crate) fn is_holding(&self) -> bool {
        self.lock().phase != ResumedToolsPhase::Done
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.lock().cancel.is_cancelled()
    }

    pub(crate) async fn settled(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let settled = {
                let state = self.lock();
                state.phase == ResumedToolsPhase::Done && state.active_tasks == 0
            };
            if settled {
                return;
            }
            changed.await;
        }
    }
}

pub struct SessionHandle {
    /// Whether the images a restored history holds all have a verdict yet (open for a new session).
    pub image_gate: Arc<super::image_gate::ImageGate>,
    // A shared open passes this handle through a watch channel. Prove Send + Sync once, not for every waiting future.
    state: Box<dyn std::borrow::Borrow<HandleState> + Send + Sync>,
}

impl SessionHandle {
    pub(super) fn new(state: HandleState) -> Arc<Self> {
        Arc::new(Self { image_gate: Default::default(), state: Box::new(state) })
    }
}

impl std::ops::Deref for SessionHandle {
    type Target = HandleState;

    fn deref(&self) -> &HandleState {
        std::borrow::Borrow::borrow(&*self.state)
    }
}

#[doc(hidden)]
pub struct HandleState {
    pub(crate) id: ThreadId,
    /// The desktop's control session: the kind its `session` record carries (`SessionRecord::control`), set by a control
    /// start's create and read back by every open. A fork's heir is created without it.
    pub(crate) control: bool,
    pub(crate) cell: Arc<ControlCell>,
    #[allow(dead_code, reason = "Retain the handle-owned feed and its crate-internal replay access")]
    pub(crate) feed: Arc<dyn Feed>,
    /// The thread feed as a subscriber attaches to it: what the subscribing replies (`thread/start`, `thread/resume`) hand out.
    pub(crate) subscriptions: Arc<CountedFeed>,
    pub(crate) inbox: mpsc::Sender<Inbox>,
    pub(crate) producers: mpsc::Sender<ProducerMsg>,
    pub(crate) lineage: Lineage,
    pub(crate) deps: Arc<SessionDeps>,
    pub(crate) directory: Weak<DirInner>,
    /// The identity of the journal this handle's actor writes: a thread deleted and made again has another.
    pub(crate) log_id: Arc<str>,
    /// One room post (`thread/roomRows/append`) or `thread/reactions/set` at a time, in
    /// order (`agent-room-delivery.mjs` `serialized`): each reads the conversation, then
    /// writes it.
    pub(crate) reactions: mixdog_rt::Gate,
    /// Sends reach the actor in the order they arrive, though one first claims its staged
    /// originals (session-turns.mjs keeps the claim synchronous so a later send cannot
    /// overtake an earlier one).
    pub(crate) submits: mixdog_rt::Gate,
    /// Tracks the background resumed-tools refresh launched on cold open.
    pub(crate) resumed_tools: Arc<ResumedToolsGate>,
    /// The order threads were loaded in (the order of Node's `_liveSessions` Map, which lists
    /// sessions in the order they entered it).
    pub(crate) loaded_seq: u64,
}

/// A caller's cancel ended a wait on one of the handle's gates or on the actor.
fn caller_cancelled(_: mixdog_rt::GateCancelled) -> CoreError {
    CoreError::Cancelled { by: "caller".into() }
}

/// The prompt of `params` against what `provider` and `model` take of its attachments; the refusal is the submit's answer.
pub(super) async fn admit_prompt(intake: &dyn super::PromptIntake, thread: &ThreadId, provider: &str, model: &str, params: &Value) -> Result<(), CoreError> {
    intake.admit(thread, provider, model, params).await.map_err(|refusal| match refusal.code {
        Some(code) => mixdog_core_base::support::coded("session", code, refusal.message),
        None => mixdog_core_base::support::failed("session", refusal.message),
    })
}

/// `work`, dropped once the caller's `cancel` fires ([`caller_cancelled`]).
pub(super) async fn cancellable<T>(cancel: &mixdog_rt::CancellationToken, work: impl std::future::Future<Output = T>) -> Result<T, CoreError> {
    Scope::new().cancel(cancel).run(work).await.done().ok_or(mixdog_rt::GateCancelled).map_err(caller_cancelled)
}

/// How long [SessionHandle::model_messages] waits for the context's row count before it reads the whole conversation.
const TAIL_COUNT_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

fn window_of(window: &ResumeWindow) -> Window {
    match window {
        ResumeWindow::LastItems { last_items } => Window::LastItems(*last_items),
        ResumeWindow::LastTurns { last_turns } => Window::LastTurns(*last_turns),
        ResumeWindow::None { .. } => Window::HeaderOnly,
    }
}

impl SessionHandle {
    /// Woken after every step of this thread's actor: what a test waits on instead of the clock.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stepped(&self) -> &tokio::sync::Notify {
        &self.cell.stepped
    }
    /// The published view's items, oldest first, then the in-progress ones.
    #[cfg(any(test, feature = "test-support"))]
    pub fn view_items(&self) -> Arc<[Arc<mixdog_protocol::ThreadItem>]> {
        self.cell.view.load_full().items.clone()
    }
    /// The actor's `turn_busy()` after its last step: a next turn is queued while it holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn turn_busy(&self) -> bool {
        self.cell.busy.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Node's `getSessionProgressSnapshot(id)?.stage`: the stage of the thread's runtime entry, `None` before the first
    /// marker and once a settled turn's entry is evicted.
    #[cfg(any(test, feature = "test-support"))]
    pub fn runtime_stage(&self) -> Option<String> {
        self.cell.progress.borrow().stage()
    }

    /// The open-time recovery of the runs the last process died in is done and its records are released.
    #[cfg(any(test, feature = "test-support"))]
    pub fn recovered(&self) -> bool {
        self.cell.recovered.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `(queued_count, unacked_count)` read in cell-publication order (`queue` before `unacked`, matching
    /// `publish_cell`) so tests can wait for queued entries — including runtime notifications omitted from
    /// `thread/queue/changed` — to become durable and acked.
    #[cfg(any(test, feature = "test-support"))]
    pub fn queue_durable_counts(&self) -> (usize, usize) {
        let queued = self.cell.queue.load().len();
        let unacked = self.cell.unacked.load(std::sync::atomic::Ordering::SeqCst);
        (queued, unacked)
    }

    pub(super) fn closing(&self) -> CoreError {
        CoreError::ThreadClosing { thread_id: self.id.clone() }
    }

    /// Where this thread's server requests are shown (P §8.3).
    pub fn lineage(&self) -> &Lineage {
        &self.lineage
    }

    /// Publishes a section of the thread projection from its owning domain (P §5.1). Waits
    /// for producer-lane capacity, which the actor grants while its outbox has room.
    pub async fn set_section(&self, section: Section) -> Result<(), CoreError> {
        self.producers.send(ProducerMsg::Section(section)).await.map_err(|_| self.closing())
    }

    /// The user's "Retry storage" for a thread in `storage: indeterminate` (SM §8).
    pub fn retry_storage(&self) -> Result<(), CoreError> {
        self.control(Ctl::RetryStorage)
    }

    /// Resolves once the log holds no write of unknown outcome (its pending rollback landed); an error while it does.
    pub async fn storage_reconciled(&self) -> Result<(), CoreError> {
        let (told, reconciled) = tokio::sync::oneshot::channel();
        self.control(Ctl::Reconcile(told))?;
        reconciled.await.map_err(|_| self.closing())?
    }

    /// What the actor holds now for `keys` of the header, as it projects it ([`Ctl::Held`]).
    pub async fn held_fields(&self, keys: &'static [&'static str]) -> Result<serde_json::Map<String, Value>, CoreError> {
        let (told, held) = tokio::sync::oneshot::channel();
        self.control(Ctl::Held(keys, told))?;
        held.await.map_err(|_| self.closing())
    }

    /// `ctl` on the control lane without waiting: refused while the lane is full.
    fn control(&self, ctl: Ctl) -> Result<(), CoreError> {
        self.cell.ctl_tx.try_send(ctl).map_err(|_| CoreError::QueueFull { queue: "control".into() })
    }

    /// Today's `explicitSessionCwd()` inside this session's scope: its cwd, else
    /// `MIXDOG_SESSION_CWD`, else `<data>/user-cwd.txt`.
    pub async fn explicit_cwd(&self) -> Result<Option<String>, CoreError> {
        let header = self.cell.header.load_full();
        let scoped = header.get("cwd").and_then(Value::as_str);
        self.deps.user_cwd.explicit_cwd(scoped).await
    }

    /// Today's `captureOriginalUserCwd()` inside this session's scope: the explicit cwd, then
    /// `MIXDOG_PROJECT_DIR`, then the process cwd. Relative paths and the prompt's env cwd resolve here.
    pub async fn captured_cwd(&self) -> Result<Option<String>, CoreError> {
        let header = self.cell.header.load_full();
        let scoped = header.get("cwd").and_then(Value::as_str);
        self.deps.user_cwd.captured_cwd(scoped).await
    }

    /// Today's `readLastSessionCwd(keyPid)`.
    pub async fn last_cwd(&self, key_pid: Option<&str>) -> Result<Option<String>, CoreError> {
        self.deps.user_cwd.last_cwd(key_pid).await
    }

    /// The session's latest acked header, as a snapshot.
    pub fn header_snapshot(&self) -> Arc<mixdog_store::schema::record::Header> {
        self.cell.header.load_full()
    }

    /// The messages of the session's current turn transcript, as a snapshot.
    pub fn turn_messages_snapshot(&self) -> Vec<Value> {
        // The list is taken under the cell's lock and the rows are made outside it.
        let held = self.cell.turn_messages.borrow().clone();
        super::transcript::LiveRow::values(&held)
    }

    /// Whether the current turn's transcript holds any message, read without copying them.
    pub fn turn_running(&self) -> bool {
        !self.cell.turn_messages.borrow().is_empty()
    }

    /// The session's latest acked header (`SessionGate`'s `LiveHeader`).
    pub fn live_header(&self) -> Arc<dyn LiveHeader> {
        self.cell.clone()
    }

    /// `!!controller && !controller.signal.aborted`: a turn is running and its signal is not aborted.
    pub fn controller_live(&self) -> bool {
        self.cell.run.load().as_ref().is_some_and(|run| !run.cancel.is_aborted())
    }

    /// A turn's run is published, aborted or not: the session has not settled that turn yet.
    pub fn run_held(&self) -> bool {
        self.cell.run.load().is_some()
    }

    /// The running turn's current model-request activity at `now`, when published.
    pub fn response_activity(&self, now: i64) -> Option<mixdog_agent::agent_tool::progress::ResponseActivity> {
        self.cell.progress.borrow().snapshot(now)?.response_activity
    }

    /// The session's "Allow for this session" grants (`SessionGate`'s `session_grants`).
    pub fn grants(&self) -> Arc<mixdog_tools::policy::SessionGrants> {
        self.cell.grants.clone()
    }

    /// The session's tool-policy surface, republished by the actor whenever it changes.
    pub fn surface(&self) -> watch::Receiver<Arc<SessionSurface>> {
        self.cell.surface.clone()
    }

    /// A tool-policy input outside the thread changed: the actor re-derives the surface.
    pub fn refresh_surface(&self) -> Result<(), CoreError> {
        self.control(Ctl::RefreshSurface)
    }

    /// The session's cwd was applied (`applyResolvedCwd`), the same folder again or a new one
    /// (`changed`): the actor schedules the code-graph warm.
    pub fn cwd_applied(&self, changed: bool) -> Result<(), CoreError> {
        self.control(Ctl::CwdApplied { changed })
    }

    // State Send here so each request need not prove it through every variant of Inbox.
    fn send_to_actor(&self, message: Inbox) -> impl Future<Output = Result<(), CoreError>> + Send {
        use futures::TryFutureExt;
        self.inbox.send(message).map_err(|_| self.closing())
    }

    /// Puts the request in the actor's inbox; the receiver answers once the actor has.
    async fn enqueue(&self, req: CoreRequest) -> Result<oneshot::Receiver<Result<Reply, CoreError>>, CoreError> {
        let (tx, rx) = oneshot::channel();
        let connection = matches!(req.ctx.caller, Caller::Connection(_));
        let msg = Inbox::Request { req, tx };
        if connection {
            self.inbox.try_send(msg).map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => CoreError::QueueFull { queue: "inbox".into() },
                mpsc::error::TrySendError::Closed(_) => self.closing(),
            })?;
        } else {
            self.send_to_actor(msg).await?;
        }
        Ok(rx)
    }

    /// The user conversation rows the actor has taken so far ([`Inbox::ConversationRows`]).
    pub(crate) async fn conversation_rows(&self) -> Result<u64, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::ConversationRows { tx }).await?;
        rx.await.map_err(|_| self.closing())
    }

    /// A call on the thread scope's op store, answered by the actor.
    pub(crate) async fn op_call(&self, call: super::thread_ops::OpCall) -> Result<Reply, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::Op { call, tx }).await?;
        rx.await.map_err(|_| self.closing())?
    }

    /// A header patch answered by its own record's journal barrier ([`Inbox::StoredPatch`]).
    pub(crate) async fn stored_patch(&self, req: CoreRequest, attempt: mixdog_core_ports::ports::threads::Attempt) -> Result<Reply, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::StoredPatch { req, tx, attempt }).await?;
        rx.await.map_err(|_| self.closing())?
    }

    async fn to_actor(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let method = req.method;
        self.enqueue(req).await?.await.map_err(|_| {
            tracing::warn!(thread = %self.id, %method, "the session actor dropped the request's reply without answering it");
            self.closing()
        })?
    }

    /// `to_actor` for a caller that holds a gate: the request's cancel ends the wait on a full
    /// inbox or a silent actor, so the gate is never held past it.
    async fn to_actor_cancellable(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let cancel = req.ctx.cancel.clone();
        cancellable(&cancel, self.to_actor(req)).await?
    }

    /// `createCurrentSession` for this thread when it has no session yet.
    async fn create_session(&self) -> Result<(), CoreError> {
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        super::SessionDirectory::over(directory).seat_session(&self.id).await
    }

    async fn take_in_prompt(&self, req: &mut CoreRequest, cancel: &mixdog_rt::CancellationToken) -> Result<(), CoreError> {
        let Some(input) = req.params.get("input").filter(|input| input.is_object()) else { return Ok(()) };
        let (prompt, options) = (input.get("prompt").cloned(), input.get("options").cloned().unwrap_or(Value::Null));
        let Some(prompt) = prompt else { return Ok(()) };
        let long_text = LongText::Inline;
        let taken = if touches_store(&prompt, &options, long_text) {
            let store = self.deps.attachments.clone();
            on_lane_wait(self.deps.lanes.io, cancel, move |lane| {
                materialize_prompt_submission(&LaneAttachments { store: &store, lane }, &prompt, &options, long_text)
            })
            .await?
        } else {
            materialize_prompt_submission(&NoStore, &prompt, &options, long_text)
        };
        let Submission { prompt, options } = taken.map_err(|message| mixdog_core_base::support::failed("session", message))?;
        req.params["input"]["prompt"] = cancellable(cancel, self.deps.prompt_intake.place(&self.id, prompt)).await?;
        // Only the pasted tables change; options the submission did not give stay ungiven.
        for key in ["pastedImages", "pastedTexts"] {
            if let Some(table) = options.get(key) {
                req.params["input"]["options"][key] = table.clone();
            }
        }
        Ok(())
    }

    async fn deferring(&self, ctx: &CallContext) -> Result<(), CoreError> {
        if matches!(ctx.caller, Caller::Connection(_)) {
            return Ok(());
        }
        let _waiting = super::directory::InFlight::enter(&self.cell.deferring);
        let mut hold = self.deps.start_hold.clone();
        let open = async move { hold.wait_for(|read| *read != super::StartHold::Held).await.map(|read| *read) };
        match cancellable(&ctx.cancel, open).await? {
            Ok(super::StartHold::Closed(drain_reason)) => Err(CoreError::ServerShuttingDown { drain_reason }),
            // Open, or a core whose hold is gone: nothing holds the start.
            _ => Ok(()),
        }
    }

    /// One of a start's waits before the actor has the request: the caller's cancel ends it, and while it is still waited
    /// on the core's log names it ([`warned`]).
    async fn start_wait<T>(
        &self,
        cancel: &mixdog_rt::CancellationToken,
        step: &'static str,
        wait: impl std::future::Future<Output = T>,
    ) -> Result<T, CoreError> {
        let wait = warned(self.id.as_str(), TurnStage::Starting, Some(step), wait);
        cancellable(cancel, wait).await.map(|(out, _)| out)
    }

    /// The resumed tool surface settled for a use of the thread: a gate that is pending-open, or becomes so again while
    /// this waits (a delete that failed reopened the thread), is promoted. A thread the directory no longer holds has
    /// nothing to promote, and its caller goes on to that thread's own refusal.
    pub(super) async fn resumed_tools_ready(&self) {
        while !self.resumed_tools.settled_or_pending().await {
            if let Some(directory) = self.directory.upgrade() {
                directory.ensure_resumed_for_use_loaded(&self.id, &self.cell);
            }
            if self.resumed_tools.is_pending_open() {
                return;
            }
        }
    }

    async fn turn_start(&self, mut req: CoreRequest) -> Result<Reply, CoreError> {
        let _starting = super::directory::InFlight::enter(&self.cell.starting_turns);
        let cancel = req.ctx.cancel.clone();
        let id = self.id.as_str();
        warned(id, TurnStage::Starting, Some("core-hold"), self.deferring(&req.ctx)).await.0?;
        // A thread just opened is still checking its history for un-verified images: a client connection gets the
        // progress refusal once the scan finds work to import, while an internal producer (agent send, wake, room,
        // routine) has no UI polling progress and waits for the check to settle.
        if self.image_gate.is_pending() {
            if let Some(directory) = self.directory.upgrade() {
                directory.ensure_resumed_for_use_loaded(&self.id, &self.cell);
            }
            if self.image_gate.is_pending() {
                return Err(self.closing());
            }
        }
        if matches!(req.ctx.caller, Caller::Internal(_)) {
            self.start_wait(&cancel, "image-check", self.image_gate.settled()).await?;
        } else {
            self.start_wait(&cancel, "image-check", self.image_gate.scanned()).await?;
        }
        if let Some(sentence) = self.image_gate.refusal() {
            return Err(mixdog_core_base::support::failed("session", sentence));
        }
        // Cold open refreshes the resumed tool surface and MCP scope asynchronously; promote a non-use open and wait before starting a turn.
        self.start_wait(&cancel, "resume-tools", self.resumed_tools_ready()).await?;
        // An admitted start (`admitted`, turn-gate.mjs): the idle-only delete refuses while one is
        // in its intake, and the thread refuses starts while that delete runs.
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        // A turn is a session's first use (`createCurrentSession('turn')`, `turn-prepare.mjs`).
        self.start_wait(&cancel, "session-seat", self.create_session()).await??;
        let _admitted = directory.gate().enter(&self.id).ok_or_else(|| self.closing())?;
        let in_order = warned(id, TurnStage::Starting, Some("submit-order"), self.submits.enter(&cancel)).await.0.map_err(caller_cancelled)?;
        // The attachments' intake comes before anything of the message is stored: the refusal is the submit's answer.
        let header = self.header_snapshot();
        let running = pending::Route::of(&header);
        // A pick held for the next turn is the route this message goes on.
        let route = pending::Route::picked(&header).unwrap_or_else(|| running.clone());
        let intake = &*self.deps.prompt_intake;
        self.start_wait(&cancel, "attachments", admit_prompt(intake, &self.id, &route.provider, &route.model, &req.params)).await??;
        // A message only the held pick takes is not for the turn still running on the route before it.
        let waits =
            route != running && self.start_wait(&cancel, "attachments", intake.admit(&self.id, &running.provider, &running.model, &req.params)).await?.is_err();
        pending::record_wait(&mut req.params, waits.then_some(&route));
        warned(id, TurnStage::Starting, Some("prompt"), self.take_in_prompt(&mut req, &cancel)).await.0?;
        let mut named = super::staged_originals::named_originals(&req.params);
        named.sort();
        named.dedup();
        let mut missing = Vec::new();
        if !named.is_empty() {
            let originals = self.deps.staged_originals.clone();
            // Only an original whose bytes are not in the store leaves the message; a look that cannot run keeps them all
            // (nothing deletes a staged original, so the message keeps what it was sent with).
            missing = on_lane_wait(self.deps.lanes.io, &req.ctx.cancel, move |lane| named.into_iter().filter(|r| !originals.stored(lane, r)).collect())
                .await
                .unwrap_or_default();
        }
        // The fact is the core's own, made at this acceptance (a replay of an accepted send joins that first record, so it is
        // told once); what a caller put on the params under that name is replaced.
        super::staged_originals::record_missing(&mut req.params, &missing);
        // A full inbox must not hold the gate past the caller's cancel.
        // A session whose thread has ended takes nothing (drain-enqueue.mjs:27, admission 	erminal): Node answers a refused submit alse.
        let closed = || mixdog_core_base::support::coded("session", super::actor::SUBMIT_REFUSED, "The session is closed.");
        let answer =
            cancellable(&cancel, self.enqueue(req)).await?.map_err(|error| if matches!(error, CoreError::ThreadClosing { .. }) { closed() } else { error })?;
        drop(in_order);
        // The actor has the request: its answer is waited for whatever the caller does, so a turn it starts is known.
        let reply = warned(id, TurnStage::Starting, Some("actor"), answer).await.0.map_err(|_| {
            tracing::warn!(thread = %self.id, method = "turn/start", "the session actor dropped the request's reply without answering it");
            closed()
        })??;
        Ok(reply)
    }

    async fn resume(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadResumeParams = serde_json::from_value(req.params.clone())
            .map_err(|_| CoreError::InvalidParams { path: "params".into(), expected: "ThreadResumeParams".into() })?;
        let wants_positioned = params.positioned_window == Some(true);
        // The positioned projection is of rows: a client that asked for it is never handed the other one.
        if wants_positioned && !matches!(params.window, ResumeWindow::LastItems { .. }) {
            return Err(CoreError::InvalidParams { path: "positionedWindow".into(), expected: "a `lastItems` window".into() });
        }
        // A positioned snapshot carries the newest stored records as a page of them reads: it is attached once they are
        // read, and not at all when they were not.
        if wants_positioned {
            let (tx, rx) = oneshot::channel();
            self.send_to_actor(Inbox::TailReady { tx }).await?;
            rx.await.map_err(|_| self.closing())??;
        }
        let positioned = |window: Window| match window {
            Window::LastItems(rows) if wants_positioned => Window::Positioned(rows),
            window => window,
        };
        let window = positioned(window_of(&params.window));
        let resume_from = params.resume_from.map(|from| ResumeFrom {
            position: FeedPosition { epoch: from.epoch, seq: from.seq },
            window: positioned(window_of(&from.window)),
            positioned: wants_positioned
                .then(|| {
                    from.subscription_id
                        .zip(from.window_version)
                        .map(|(subscription_id, window_version)| mixdog_core_api::feed::PositionedResume { subscription_id, window_version })
                })
                .flatten(),
        });
        let view = self.cell.view.load_full();
        let feed: Arc<dyn FeedSource> = self.subscriptions.clone();
        if self.resumed_tools.is_pending_open()
            && let Some(directory) = self.directory.upgrade()
        {
            directory.ensure_resumed_for_use_loaded(&self.id, &self.cell);
        }
        // The resume's release drains what an earlier process left queued (`resume.mjs:72`) and restarts the idle clock, a full
        // control lane or not.
        self.cell.deliver(super::control::Ctl::Resumed);
        let (admission, id) = (self.deps.turn_admission.clone(), self.id.clone());
        // The transcript does not wait for the checkout.
        drop(mixdog_rt::spawn("worktree.opened", mixdog_rt::TaskClass::Work, async move { admission.opened(id.as_str()).await }));
        Ok(Reply::Subscribe(Subscribe { result: json!({ "thread": *view.summary }), feed, window, resume_from }))
    }

    /// The model conversation (`session.messages`), for the core's own ports: what is stored, then what is held in memory
    /// unsaved (asked first, so a record stored in between is read from the store; an amend replaces its row).
    ///
    /// `wanted`: only the newest stored rows are read, widened toward the oldest (16, then 8 times as many each step) until one
    /// of the messages, amended as above, satisfies it, or the whole conversation is read. Whether any message satisfies
    /// `wanted` is then the answer the whole conversation gives: a match is a message the whole read holds too, and no match
    /// is only answered once every row is read.
    pub async fn model_messages(&self, wanted: Option<&(dyn Fn(&serde_json::Value) -> bool + Sync)>) -> Result<Vec<serde_json::Value>, CoreError> {
        Ok(self.model_rows(wanted).await?.into_iter().map(|(_, message)| message).collect())
    }

    /// [`Self::model_messages`] with each message's stored item.
    #[allow(
        clippy::disallowed_methods,
        reason = "on a replay's virtual clock mixdog_rt::time stops the replay at the count wait and starts the full-history read there; tokio's timer does not"
    )]
    pub(super) async fn model_rows(&self, wanted: Option<&(dyn Fn(&serde_json::Value) -> bool + Sync)>) -> Result<Vec<(String, serde_json::Value)>, CoreError> {
        let unsaved = self.unsaved_rows().await?;
        let context = self.history_context();
        // The count waits for a held store (a save that failed), which the whole read does not: a count that does not come at
        // once reads the whole conversation, the answer the tail would have given.
        let len = match wanted {
            Some(_) => match tokio::time::timeout(TAIL_COUNT_WAIT, context.len()).await {
                Ok(len) => len?,
                Err(_) => 0,
            },
            None => 0,
        };
        let mut take = 16usize;
        loop {
            let skip = len.saturating_sub(take);
            let mut rows: Vec<(String, serde_json::Value)> =
                context.read_from(skip).await?.into_iter().map(|(iid, message)| (iid.as_str().to_owned(), message)).collect();
            for (iid, body, amend) in &unsaved {
                match rows.iter_mut().find(|(row, _)| row == iid) {
                    Some(row) => row.1 = body.clone(),
                    None if !amend => rows.push((iid.clone(), body.clone())),
                    None => {}
                }
            }
            match wanted {
                Some(wanted) if skip > 0 && !rows.iter().any(|(_, message)| wanted(message)) => take = take.saturating_mul(8),
                _ => return Ok(rows),
            }
        }
    }

    /// The model messages held in memory unsaved, in accept order: each its record's id and body, and whether it amends a row.
    pub(super) async fn unsaved_rows(&self) -> Result<Vec<(String, serde_json::Value, bool)>, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::UnsavedRows { tx }).await?;
        rx.await.map_err(|_| self.closing())
    }

    /// The acked view with everything published so far. While a reply streams the feed runs ahead of the view: a client on the
    /// feed is given the frames between, and for a reader that is not the actor brings the view up to them.
    pub(super) async fn current_view(&self) -> Arc<super::view::SessionView> {
        if self.cell.view_behind.load(std::sync::atomic::Ordering::SeqCst) {
            let (tx, rx) = oneshot::channel();
            self.cell.deliver(Ctl::View(tx));
            if let Ok(view) = rx.await {
                return view;
            }
        }
        self.cell.view.load_full()
    }

    /// `thread/read`: the acked view, encoded on cpu-interactive (it can be a 2 MiB window).
    async fn read(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let view = self.current_view().await;
        let viewer_device = match &req.ctx.caller {
            Caller::Connection(connection) => Some(self.deps.devices.describe(*connection).device),
            Caller::Internal(_) => None,
        };
        // The read's `window` (the desktop asks `lastItems: 32`) selects as a resume's snapshot does; none sends the whole view.
        let window = req.params.get("window").cloned().and_then(|w| serde_json::from_value::<ResumeWindow>(w).ok()).map(|w| window_of(&w));
        let in_room = self.in_room(&view.summary).await;
        // A read waits for room on a full lane, bounded by the caller's cancel (never `QueueFull`).
        on_lane_wait(self.deps.lanes.cpu, &req.ctx.cancel, move |_lane| {
            let (items, has_older) = match &window {
                Some(window) => {
                    let items = view.select(window);
                    let has_older = super::view::snapshot_has_older(view.has_older, window, items.len(), view.items.len());
                    (items, has_older)
                }
                None => (view.items.iter().map(|item| item.as_ref()).collect(), view.has_older),
            };
            let thread = in_room.as_ref().unwrap_or(&view.summary);
            let mut read =
                serde_json::to_value(SnapshotParams { thread, state: &view.state, items, has_older, window: None }).expect("protocol types serialize");
            // A retrying spinner shows the wait left at this read, from the deadline the view holds.
            if let Some(spinner) = read.pointer_mut("/state/runtime/spinner") {
                super::spinner::project_retry(spinner, super::spinner::core_now_ms());
            }
            super::undo::strip_read_restored_prompt(&mut read, viewer_device.as_deref());
            read
        })
        .await
        .map(Reply::Value)
    }

    /// A room log's summary with the room it is the log of (`agentRoom`), as the list row of it carries it; `None` for any other
    /// thread, or when the rooms cannot be read (the read answers without it).
    async fn in_room(&self, summary: &mixdog_protocol::ThreadSummary) -> Option<mixdog_protocol::ThreadSummary> {
        mixdog_core_base::rooms::ids::room_id_of_session(self.id.as_str())?;
        let row = match self.deps.rooms.with_rooms(vec![summary.clone()]).await {
            Ok(mut rows) => rows.pop()?,
            Err(error) => {
                tracing::warn!(thread = %self.id, %error, "thread/read: the room of a room log could not be read");
                return None;
            }
        };
        let mut summary = summary.clone();
        summary.agent_room = Some(row.agent_room?);
        Some(summary)
    }

    async fn reactions_set(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params = &req.params;
        let invalid = |path: &str, expected: &str| CoreError::InvalidParams { path: path.into(), expected: expected.into() };
        let agent_id = params.get("agentId").and_then(Value::as_str).ok_or_else(|| invalid("agentId", "a bot id"))?;
        let emoji = match params.get("emoji") {
            None | Some(Value::Null) => "",
            Some(Value::String(emoji)) => emoji,
            Some(_) => return Err(invalid("emoji", "an emoji or null")),
        };
        let messages_back = match params.get("messagesBack") {
            None | Some(Value::Null) => 0,
            Some(back) => back.as_u64().ok_or_else(|| invalid("messagesBack", "a count"))?,
        };
        let others_keep = params.get("othersKeep").and_then(Value::as_bool).unwrap_or(false);
        let _one_at_a_time = self.reactions.enter(&req.ctx.cancel).await.map_err(caller_cancelled)?;
        let context = self.history_context();
        let (ids, messages): (Vec<_>, Vec<_>) = context.read().await?.into_iter().unzip();
        let change = super::message_reactions::Change { agent_id, emoji, messages_back, others_keep, at: self.deps.clock.now_ms() };
        let done = super::message_reactions::react_to_message(&messages, &change).map_err(|message| mixdog_core_base::support::failed("session", message))?;
        let mut reply = json!({ "changed": done.changed, "messageId": done.message_id, "reactions": done.reactions });
        let Some(message) = done.message else {
            return Ok(Reply::Value(reply));
        };
        self.amend_shown(&ids[done.index], message, req.ctx).await?;
        reply["changed"] = Value::Bool(true);
        Ok(Reply::Value(reply))
    }

    /// `thread/appliedSkills/set {iid, names}` (`recordAppliedSkills`): the skills a prompt's turn loaded, stamped on
    /// its row (`meta.transcript.appliedSkills`) and shown on its line at once. Internal callers only.
    async fn applied_skills_set(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let invalid = |path: &str, expected: &str| CoreError::InvalidParams { path: path.into(), expected: expected.into() };
        let iid = req.params.get("iid").and_then(Value::as_str).filter(|iid| !iid.is_empty()).ok_or_else(|| invalid("iid", "the prompt's row"))?;
        let names: Vec<String> =
            serde_json::from_value(req.params.get("names").cloned().unwrap_or(Value::Null)).map_err(|_| invalid("names", "skill names"))?;
        if names.is_empty() {
            return Ok(Reply::Value(json!({ "changed": false })));
        }
        let iid = mixdog_core_api::ids::ItemId::from(iid.to_owned());
        // The message as the conversation holds it (`session.messages`), its stored body read in.
        let Some((_, mut message)) = self.history_context().read().await?.into_iter().find(|(id, _)| *id == iid) else {
            return Err(CoreError::ItemNotFound { thread_id: self.id.clone(), item_id: iid });
        };
        let Some(body) = message.as_object_mut() else { return Ok(Reply::Value(json!({ "changed": false }))) };
        let meta = body.entry("meta").or_insert_with(|| json!({}));
        if !meta.is_object() {
            *meta = json!({});
        }
        let transcript = meta.as_object_mut().expect("meta is an object").entry("transcript").or_insert_with(|| json!({}));
        if !transcript.is_object() {
            *transcript = json!({});
        }
        transcript.as_object_mut().expect("transcript is an object").insert("appliedSkills".into(), json!(names));
        self.amend_shown(&iid, message, req.ctx).await?;
        Ok(Reply::Value(json!({ "changed": true })))
    }

    /// The row `iid`'s body becomes `message`, and its user lines are shown again with it.
    async fn amend_shown(&self, item: &mixdog_core_api::ids::ItemId, message: Value, ctx: mixdog_core_api::call::CallContext) -> Result<(), CoreError> {
        let iid = item.as_str().to_owned();
        self.deps.store.unheld(&self.id).await;
        let (store, thread) = (self.deps.store.clone(), self.id.clone());
        // The reaction is a bot's data: a full lane is waited out, never refused.
        let found = on_lane_wait(self.deps.lanes.io, &ctx.cancel, {
            let iid = iid.clone();
            move |lane| store.history_row(lane, &thread, &iid)
        });
        let (_, mut row) = found.await??.ok_or_else(|| CoreError::ItemNotFound { thread_id: self.id.clone(), item_id: item.clone() })?;
        row.body = mixdog_store::schema::blob::Slot::Inline(message.clone());
        let transcript = self.deps.transcript.clone();
        let shown = on_lane_wait(self.deps.lanes.cpu, &ctx.cancel, {
            let row = row.clone();
            move |lane| transcript.items(lane, &row)
        });
        // Only the user lines (the ones that carry reactions and skill chips) are re-shown; a row's other items are unchanged.
        // A positioned subscription that holds the record is sent it as its page reads once the amend is stored, with
        // whatever else the page shows of it.
        let items: Vec<mixdog_protocol::ThreadItem> = shown
            .await?
            .into_iter()
            .filter_map(|shown| match shown {
                super::seams::Shown::Item(item) => Some(item),
                super::seams::Shown::Update(_) => None,
            })
            .filter(|item| matches!(item, mixdog_protocol::ThreadItem::UserMessage { .. } | mixdog_protocol::ThreadItem::RoomRow { .. }))
            .collect();
        let apply = json!({
            "iid": iid,
            "refs": row.refs,
            "body": message,
            "turn": row.turn.as_ref().map(|turn| turn.as_str()),
            "items": items,
        });
        self.to_actor_cancellable(CoreRequest { method: mixdog_core_api::ids::Method("thread/reactions/apply"), params: apply, op: None, ctx }).await?;
        Ok(())
    }

    async fn room_rows_append(&self, req: CoreRequest, dedupe: bool) -> Result<Reply, CoreError> {
        let messages = req
            .params
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| CoreError::InvalidParams { path: "messages".into(), expected: "the room row messages".into() })?;
        let _one_at_a_time = self.reactions.enter(&req.ctx.cancel).await.map_err(caller_cancelled)?;
        // An inheritance carries the source's messages whole (`target.messages.push(...)`): none is judged held.
        let fresh = if dedupe {
            // An earlier post whose caller stopped waiting, or whose write failed, may still be on its way to the log. Asked
            // first: a row stored in between is read from the log.
            let unsaved = cancellable(&req.ctx.cancel, self.unsaved_rows()).await??;
            let stored = self.history_context().read().await?;
            let unstored = super::room_log::fresh_rows(stored.iter().map(|(_, message)| message), messages);
            if unstored.is_empty() {
                return Ok(Reply::Value(json!({ "added": 0 })));
            }
            // With every row on its way the commit still goes: it is stored behind them, so its answer says they are.
            super::room_log::fresh_rows(unsaved.iter().map(|(_, message, _)| message), unstored)
        } else if messages.is_empty() {
            return Ok(Reply::Value(json!({ "added": 0 })));
        } else {
            messages
        };
        // Each row's facts read the prompt-attachment store: an io-lane job.
        let store = self.deps.attachments.clone();
        let rows = on_lane_wait(self.deps.lanes.io, &req.ctx.cancel, move |lane| {
            fresh
                .into_iter()
                .map(|mut body| {
                    let facts = store.facts(lane, &mut body);
                    json!({ "body": body, "visible": facts.visible, "prompt": facts.prompt })
                })
                .collect::<Vec<Value>>()
        })
        .await?;
        let set = req.params.get("set").cloned().unwrap_or(Value::Null);
        let unset = req.params.get("unset").cloned().unwrap_or(Value::Null);
        // The room's view with these rows rides the commit, so the actor takes both in one plan.
        let mut params = json!({ "rows": rows, "set": set, "unset": unset });
        if let Some(view) = req.params.get("roomView") {
            params["roomView"] = view.clone();
        }
        // An inheritance's: the heir as it was found empty, which the actor holds the commit to.
        if let Some(seen) = req.params.get("conversationRows") {
            params["conversationRows"] = seen.clone();
        }
        let append = CoreRequest { method: mixdog_core_api::ids::Method("thread/roomRows/commit"), params, op: None, ctx: req.ctx };
        self.to_actor_cancellable(append).await
    }

    /// Durably amends stored `turndone` rows and notifies live subscribers when review state changes.
    pub(crate) async fn update_turn_end_changes(&self, patch: super::actor::TurnChangesPatch) -> Result<(), CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::UpdateTurnEndChanges { patch, tx }).await?;
        rx.await.map_err(|_| self.closing())?
    }

    /// `thread/revertTurnReview {checkpointId?}` / `thread/revertTurnReviewFile {file, checkpointId?}`:
    /// the session runtime's `revertTurnReview(getCwd(), getSessionId(), ...)`. A refusal is a domain
    /// error carrying Node's message.
    async fn revert_turn_review(&self, req: &CoreRequest, file: bool) -> Result<Reply, CoreError> {
        use mixdog_app_protocol::v2::params::ThreadRevertTurnReviewFileParams;
        use mixdog_app_protocol::v2::params::ThreadRevertTurnReviewParams;
        let invalid = |expected: &str| CoreError::InvalidParams { path: "params".into(), expected: expected.into() };
        let (file, checkpoint) = if file {
            let p: ThreadRevertTurnReviewFileParams = serde_json::from_value(req.params.clone()).map_err(|_| invalid("ThreadRevertTurnReviewFileParams"))?;
            (Some(p.file), p.checkpoint_id)
        } else {
            let p: ThreadRevertTurnReviewParams = serde_json::from_value(req.params.clone()).map_err(|_| invalid("ThreadRevertTurnReviewParams"))?;
            (None, p.checkpoint_id)
        };
        // An unrun cwd read is an error, not "no cwd": the review would revert in the wrong place.
        let cwd = self.explicit_cwd().await?.unwrap_or_default();
        let checkpoint = checkpoint.unwrap_or_default();
        let review = &self.deps.turn_review;
        let done = match file {
            Some(file) => review.revert_turn_review_file(&cwd, self.id.as_str(), &file, &checkpoint).await,
            None => review.revert_turn_review(&cwd, self.id.as_str(), &checkpoint).await,
        };
        let reply = done.map_err(super::worktree::worktree_service::review_error)?;
        let cp = if !checkpoint.trim().is_empty() {
            checkpoint.trim().to_owned()
        } else {
            reply.get("checkpointId").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned()
        };
        if !cp.is_empty() {
            match super::turn_snapshot::read_turn_changes_outcome(review, self.id.as_str(), &cp).await {
                super::turn_snapshot::TurnChangesOutcome::Ready(changes) => {
                    self.update_turn_end_changes(super::actor::TurnChangesPatch::Checkpoint { checkpoint_id: cp, changes }).await?;
                }
                super::turn_snapshot::TurnChangesOutcome::Missing => {
                    self.update_turn_end_changes(super::actor::TurnChangesPatch::Checkpoint { checkpoint_id: cp, changes: None }).await?;
                }
                super::turn_snapshot::TurnChangesOutcome::Unchanged => {}
            }
        }
        Ok(Reply::Value(Value::Object(reply)))
    }

    /// `thread/delete`: `deleteSession` (`true` once the session is gone, `false` when nothing
    /// was deleted), or with `ifIdle` the desktop's `deleteSessionIfIdle` (`{deleted, reason?}`).
    async fn delete(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        super::delete::serve(&directory, &req.params, &req.ctx.cancel).await
    }
}

/// What the stored record of a takeover's operation answers a repeat `req` of it: the receipt, to the audience it was stored
/// for and for the same press (method and payload). Anyone else, and any other press under the id, is told the id is taken,
/// as the op gate tells them, and learns nothing of the receipt.
pub(super) fn stored_receipt(stored: super::seams::StoredOp, req: &CoreRequest, op: OpId) -> Result<Reply, CoreError> {
    use mixdog_store::schema::record::OpState;
    if stored.state == OpState::Fenced {
        return Err(CoreError::OpFenced { op_id: op });
    }
    let audience = mixdog_core_base::ops::replay_audience(&req.ctx);
    let same_press = stored.state == OpState::Applied && stored.method == req.method.as_str() && stored.digest == super::ops::digest(&req.params);
    if !same_press || stored.audience.as_deref() != Some(audience.as_str()) {
        return Err(CoreError::OpIdConflict { op_id: op });
    }
    Ok(Reply::Value(stored.result.unwrap_or_else(|| json!({}))))
}

fn run_stop_reply(
    turn: &TurnId,
    decision: &stop::Decision,
    restore_id: Option<String>,
    restored: Option<&Value>,
    unreadable: Option<String>,
    facts: &stop::Facts,
) -> Value {
    let mut reply = stop_reply(Some(turn), true);
    // The prompt read back with its images: their captions are with them.
    let written = restored.filter(|_| !decision.restore_text.is_empty()).and_then(|restored| restored["text"].as_str());
    reply["restoreText"] = json!(written.map_or(decision.restore_text.as_str(), mixdog_js::js_trim));
    reply["restoredSubmissionIds"] = json!(decision.restored_ids);
    if let Some(id) = restore_id.filter(|_| !decision.restore_text.is_empty()) {
        reply["restoreId"] = json!(id);
    }
    if let Some(restored) = restored {
        for key in ["pastedImages", "pastedTexts", "content", "notice"] {
            if let Some(value) = restored.get(key) {
                reply[key] = value.clone();
            }
        }
    }
    if let Some(message) = unreadable {
        reply["notice"] = json!(format!("Could not restore the attachments ({message}); the prompt was kept."));
    }
    for (key, pointer, discard) in
        [("discardPastedImages", "/options/pastedImages", decision.discard_images), ("discardPastedTexts", "/options/pastedTexts", decision.discard_texts)]
    {
        if discard {
            reply[key] = facts.entry.pointer(pointer).cloned().unwrap_or(Value::Null);
        }
    }
    reply
}

fn fresh_heir_state(header: &mut mixdog_store::schema::record::Header) {
    const COMPACTION_CONFIG: [&str; 9] =
        ["auto", "model", "summaryModel", "timeoutMs", "memoryTimeoutMs", "bufferTokens", "mainBufferTokens", "reservedTokens", "boundaryTokens"];
    const NOT_CARRIED: [&str; 53] = [
        "offloadInheriting",
        "offloadInheritingBoot",
        "bp3Cursor",
        "closeProvenance",
        "lastCacheWriteTokens",
        "lastCachedReadTokens",
        "lastContextTokens",
        "lastContextTokensStaleAfterCompact",
        "lastContextTokensUpdatedAt",
        "lastInputTokens",
        "lastIterationIndex",
        "lastOutputTokens",
        "lastProviderSendAt",
        "lastTurnCompletedAt",
        "newsEndedAt",
        "quietEndedAt",
        "lastPromptTokens",
        "lastProviderCachedPrefixTokens",
        "lastProviderCacheObservation",
        "providerPrefixBaseline",
        "lastUncachedInputTokens",
        "reasoningUsage",
        "titleUpdatedAt",
        "todo",
        "todoCheck",
        "totalCacheWriteTokens",
        "totalCachedReadTokens",
        "totalUncachedInputTokens",
        "transcriptEpoch",
        "turnBotChain",
        "turnCoverage",
        "pendingGoalReminder",
        "goalReminderRevision",
        "goalStalledNotice",
        "contextUsageSnapshot",
        "turnHop",
        "usageMetricsTurnId",
        "usageReadout",
        "archivedAt",
        "favoriteAt",
        "name",
        "title",
        "titleLocked",
        "titleSource",
        "importOrigin",
        "codexWireSessionId",
        "detachedReason",
        "sessionVisibility",
        "task_id",
        "taskId",
        "pendingUndo",
        "repairedAt",
        "repairCutOrdinal",
    ];
    for key in NOT_CARRIED {
        header.shift_remove(key);
    }
    header.retain(|key, _| !key.starts_with("contextPressureBaseline"));
    // The cards of work the source launched are recorded for the heir from the launches it carries
    // (`SessionDirectory::carry_owner_opens`), each with a row of its own.
    for key in [
        "providerState",
        "pendingRoute",
        "wireRoute",
        "activeTurnCheckpoint",
        "lastHeartbeatAt",
        "clientHostPid",
        "pendingProjectMove",
        "projectMoveFailed",
        super::owner_opens::VISUAL_OPENS_KEY,
        super::thread_switches::PREFIX_SENT_AT,
    ] {
        header.shift_remove(key);
    }
    header.insert("closed".into(), json!(false));
    header.insert("status".into(), json!("idle"));
    header.insert("generation".into(), json!(0));
    // `ensureCodexWireSessionId`: the heir's own wire id on an `openai-oauth` route, none on any other.
    let wire = if header.get("provider").and_then(Value::as_str) == Some("openai-oauth") { json!(uuid::Uuid::now_v7().to_string()) } else { Value::Null };
    header.insert("codexWireSessionId".into(), wire);
    for key in ["totalInputTokens", "totalOutputTokens", "totalToolCalls", "tokensCumulative"] {
        header.insert(key.into(), json!(0));
    }
    if let Some(Value::Object(compaction)) = header.get_mut("compaction") {
        compaction.retain(|key, _| COMPACTION_CONFIG.contains(&key.as_str()));
        // The overrides a turn resolved (the source's buffer reads 0) are the source's: the heir starts from its configuration, unset.
        for key in ["bufferTokens", "mainBufferTokens", "reservedTokens"] {
            if compaction.contains_key(key) {
                compaction.insert(key.into(), Value::Null);
            }
        }
    }
}

fn root_heir_identity(header: &mut mixdog_store::schema::record::Header) {
    // A root Lead's memory is its own folder's project, not the one an isolated source was copied from.
    for key in ["parentSessionId", "ownerSessionId", "visibility", "agentTag", "taskType", "permissionMode", "scopeKey", "isolatedSourceCwd"] {
        header.shift_remove(key);
    }
    header.extend([
        ("owner".into(), json!("cli")),
        ("agent".into(), json!("lead")),
        ("lane".into(), json!("cli")),
        ("sourceType".into(), json!("lead")),
        ("sourceName".into(), json!("main")),
    ]);
}

fn heir_route(
    header: &mut mixdog_store::schema::record::Header,
    mut route: serde_json::Map<String, Value>,
    effective: &serde_json::Map<String, Value>,
) -> Result<(), CoreError> {
    route.extend(effective.clone());
    const FIELDS: &[&str] = &[
        "provider",
        "model",
        "effort",
        "fast",
        "autoEffort",
        "effortAuto",
        "modelParameters",
        "contextPercent",
        "contextDefaultPercent",
        "contextTokens",
        "selectedContextWindow",
        "account",
        "routeFallbacks",
        "routeFallbackSource",
    ];
    for key in FIELDS.iter().copied().chain([
        "presetName",
        "routeFallbackIndex",
        "routeFallbackPrimary",
        "routeFallbackFailures",
        "contextWindow",
        "rawContextWindow",
        "displayContextWindow",
        "acpDisplayTokens",
        "effectiveContextWindowPercent",
        "compactBoundaryTokens",
        "autoCompactTokenLimit",
    ]) {
        header.shift_remove(key);
    }
    header.extend(super::new_route::create_keys(&route).map_err(|message| mixdog_core_base::support::failed("route", message))?);
    for key in FIELDS {
        if let Some(value) = route.shift_remove(*key) {
            header.insert((*key).into(), value);
        }
    }
    Ok(())
}

async fn heir_place(deps: &SessionDeps, header: &mut mixdog_store::schema::record::Header) -> Result<(), CoreError> {
    use super::thread_settings::project_identity;
    use super::thread_settings::session_project_key;
    let source = Value::Object(header.clone());
    // The source's staged working-folder change is its own: the heir's prompt is built for the folder it starts in
    // (`cold-heir.mjs`: `delete heir.workspaceReroot`).
    header.shift_remove("workspaceReroot");
    if !source.get("desktopSession").is_some_and(Value::is_object) {
        // A worktree belongs to the session that created it: the heir starts in the Project folder (`cold-heir.mjs`).
        if let Some(folder) = super::worktree::replacement_session_cwd(source.get("workspace")) {
            header.insert("workspace".into(), super::worktree::Workspace::project(&folder, &folder).to_value());
            header.insert("cwd".into(), json!(folder));
        }
        return Ok(());
    }
    let registered = deps.new_place.projects().await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
    let keys: Vec<String> = registered.iter().map(|path| project_identity(Some(path))).collect();
    let stored =
        (source.pointer("/desktopSession/classification") == Some(&json!("project"))).then(|| source.pointer("/desktopSession/projectPath").cloned()).flatten();
    let key = session_project_key(&json!({ "projectPath": stored, "cwd": source.get("cwd"), "workspace": source.get("workspace") }), &keys);
    let project = registered.iter().find(|path| !key.is_empty() && project_identity(Some(path)) == key);
    match project {
        Some(path) => {
            header.insert("cwd".into(), json!(path));
            header.insert("desktopSession".into(), json!({ "classification": "project", "projectPath": path }));
        }
        None => {
            let folder = deps.task_workspace.path().await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
            header.insert("cwd".into(), json!(folder));
            header.insert("desktopSession".into(), json!({ "classification": "task", "projectPath": null }));
        }
    }
    header.shift_remove("workspace");
    Ok(())
}

impl FeedSource for SessionHandle {
    fn position(&self) -> FeedPosition {
        self.subscriptions.position()
    }

    fn feed_id(&self) -> FeedId {
        self.subscriptions.feed_id()
    }

    fn attach(&self, req: AttachRequest) -> Result<AttachDecision, CoreError> {
        self.subscriptions.attach(req)
    }

    fn carries(&self, sub: &SubscriptionId, window: &Window, resume: &ResumeFrom) -> Option<AttachDecision> {
        self.subscriptions.carries(sub, window, resume)
    }

    fn detach(&self, sub: SubscriptionId) {
        self.subscriptions.detach(sub);
    }

    fn ordered(&self) -> bool {
        self.subscriptions.ordered()
    }

    fn grant(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::feed::Grant> {
        self.subscriptions.grant(sub)
    }

    fn regrant(&self, sub: &SubscriptionId, base_version: u64, ask: mixdog_core_api::feed::GrantAsk) -> Result<mixdog_core_api::feed::GrantFence, CoreError> {
        self.subscriptions.regrant(sub, base_version, ask)
    }

    fn owner(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::ids::ConnectionId> {
        self.subscriptions.owner(sub)
    }

    fn frame_budget(&self) -> usize {
        self.subscriptions.frame_budget()
    }
}

pub(crate) struct CountedFeed {
    cell: Arc<ControlCell>,
    feed: Arc<dyn Feed>,
    devices: Arc<dyn super::Devices>,
    counted: std::sync::Mutex<std::collections::HashSet<SubscriptionId>>,
}

impl CountedFeed {
    pub(crate) fn new(cell: Arc<ControlCell>, feed: Arc<dyn Feed>, devices: Arc<dyn super::Devices>) -> Self {
        Self { cell, feed, devices, counted: std::sync::Mutex::default() }
    }

    fn counted(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<SubscriptionId>> {
        self.counted.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn scope_attach(&self, mut req: AttachRequest) -> AttachRequest {
        if let AttachStart::Open { lane, .. } = &mut req.start {
            *lane = super::undo::UndoScopedLane::wrap(lane.clone(), self.devices.as_ref());
        }
        req
    }

    /// The attach of a new subscription whose admission ([`ControlCell::subscribing`]) was already taken.
    fn attach_admitted(&self, req: AttachRequest) -> Result<AttachDecision, CoreError> {
        let sub = req.sub.clone();
        let decision = self.feed.attach(self.scope_attach(req));
        let counted = decision.is_ok() && self.counted().insert(sub);
        self.cell.subscribed(counted);
        decision
    }
}

pub(crate) struct AdmittedFeed {
    feed: Arc<CountedFeed>,
    admitted: std::sync::atomic::AtomicBool,
}

impl AdmittedFeed {
    /// `feed`'s thread has admitted one attach for this reply.
    pub(crate) fn new(feed: Arc<CountedFeed>) -> Self {
        Self { feed, admitted: std::sync::atomic::AtomicBool::new(true) }
    }
}

impl FeedSource for AdmittedFeed {
    fn position(&self) -> FeedPosition {
        self.feed.position()
    }

    fn feed_id(&self) -> FeedId {
        self.feed.feed_id()
    }

    fn attach(&self, req: AttachRequest) -> Result<AttachDecision, CoreError> {
        if !matches!(req.start, AttachStart::Recover { .. }) && self.admitted.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return self.feed.attach_admitted(req);
        }
        self.feed.attach(req)
    }

    /// A reply answered by the subscription its connection holds is never attached: its admission goes back when it is dropped.
    fn carries(&self, sub: &SubscriptionId, window: &Window, resume: &ResumeFrom) -> Option<AttachDecision> {
        self.feed.carries(sub, window, resume)
    }

    fn detach(&self, sub: SubscriptionId) {
        self.feed.detach(sub);
    }

    fn ordered(&self) -> bool {
        self.feed.ordered()
    }

    fn grant(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::feed::Grant> {
        self.feed.grant(sub)
    }

    fn regrant(&self, sub: &SubscriptionId, base_version: u64, ask: mixdog_core_api::feed::GrantAsk) -> Result<mixdog_core_api::feed::GrantFence, CoreError> {
        self.feed.regrant(sub, base_version, ask)
    }

    fn owner(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::ids::ConnectionId> {
        self.feed.owner(sub)
    }

    fn frame_budget(&self) -> usize {
        self.feed.frame_budget()
    }
}

impl Drop for AdmittedFeed {
    fn drop(&mut self) {
        if self.admitted.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.feed.cell.unsubscribed();
        }
    }
}

impl FeedSource for CountedFeed {
    fn position(&self) -> FeedPosition {
        self.feed.position()
    }

    fn feed_id(&self) -> FeedId {
        self.feed.feed_id()
    }

    fn attach(&self, req: AttachRequest) -> Result<AttachDecision, CoreError> {
        // A lag recovery re-enters a subscription already counted.
        if matches!(req.start, AttachStart::Recover { .. }) {
            return self.feed.attach(self.scope_attach(req));
        }
        if !self.cell.subscribing() {
            return Err(CoreError::ThreadClosing { thread_id: self.cell.thread.clone() });
        }
        self.attach_admitted(req)
    }

    fn carries(&self, sub: &SubscriptionId, window: &Window, resume: &ResumeFrom) -> Option<AttachDecision> {
        self.feed.carries(sub, window, resume)
    }

    fn detach(&self, sub: SubscriptionId) {
        self.feed.detach(sub.clone());
        if self.counted().remove(&sub) {
            self.cell.unsubscribed();
        }
    }

    fn ordered(&self) -> bool {
        self.feed.ordered()
    }

    fn grant(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::feed::Grant> {
        self.feed.grant(sub)
    }

    fn regrant(&self, sub: &SubscriptionId, base_version: u64, ask: mixdog_core_api::feed::GrantAsk) -> Result<mixdog_core_api::feed::GrantFence, CoreError> {
        self.feed.regrant(sub, base_version, ask)
    }

    fn owner(&self, sub: &SubscriptionId) -> Option<mixdog_core_api::ids::ConnectionId> {
        self.feed.owner(sub)
    }

    fn frame_budget(&self) -> usize {
        self.feed.frame_budget()
    }
}

impl RunControl for SessionHandle {
    fn interrupt(&self, turn: &TurnId, restore_prompt: Option<bool>) -> Result<Value, CoreError> {
        self.cell.interrupt(turn, restore_prompt)
    }

    /// R10: the input names the queued entry to steer (`{queuedId}`).
    fn steer(&self, expected_turn: Option<&TurnId>, input: Value, _op: OpId) -> Result<Value, CoreError> {
        if self.cell.undo_blocking.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(super::undo::undo_error(mixdog_protocol::UndoErrorCode::UndoPending, "An undo operation is pending on this thread."));
        }
        let queued = input
            .get("queuedId")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::InvalidParams { path: "queuedId".into(), expected: "a queued entry id".into() })?;
        if self.resumed_tools.is_pending_open()
            && let Some(directory) = self.directory.upgrade()
        {
            directory.ensure_resumed_for_use_loaded(&self.id, &self.cell);
        }
        self.cell.steer(expected_turn, QueuedId::from(queued))
    }

    fn active_turn(&self) -> Option<TurnId> {
        self.cell.run.load_full().map(|run| run.turn.clone())
    }

    fn decide(&self, decision: Decision) -> Result<(), CoreError> {
        // An answer resumes the turn: an admitted start (`approveSession`, session-turns.mjs).
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let _admitted = directory.gate().enter(&self.id).ok_or_else(|| self.closing())?;
        self.cell.decide(decision)
    }
}

impl SessionHandle {
    /// [`RunControl::decide`] whose caller is told whether its decision resolved the request (`ControlCell::decide_arbitrated`): the
    /// answer of a phone notification's button and of a room, which Node gave only after the session's serialized resolution.
    pub(crate) async fn decide_arbitrated(&self, decision: Decision) -> Result<bool, CoreError> {
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let _admitted = directory.gate().enter(&self.id).ok_or_else(|| self.closing())?;
        self.cell.decide_arbitrated(decision).await
    }
}

#[async_trait]
impl ThreadHandle for SessionHandle {
    fn id(&self) -> &ThreadId {
        &self.id
    }

    /// Node's `abortSession` over the run's prompt (`abort.mjs`): see [`super::stop`].
    async fn stop(&self, request: Stop) -> Result<Value, CoreError> {
        let stopped = self.stop_turn(request).await;
        // An Agent stopping its own turn is the live parent signal for the agent jobs it started; a Lead's stop leaves delegated
        // work alone (`abortSession`, `session-turns.mjs`: `cancelBackgroundTasks({ surface: 'agent', callerSessionId })`).
        let mut header = (**self.cell.header.load()).clone();
        if !header.contains_key("id") {
            header.insert("id".into(), json!(self.id));
        }
        if mixdog_core_base::quota_resume::is_agent_only_session(&Value::Object(header)) {
            self.deps.agent_signals.agent_turn_aborted(self.id.as_str());
        }
        stopped
    }

    async fn request(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        self.request_inner(req).await
    }
}

impl SessionHandle {
    fn request_inner<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        match req.method.as_str() {
            "thread/resume" => self.dispatch_resume(req),
            "thread/read" => self.dispatch_read(req),
            "thread/clear" => self.dispatch_clear(req),
            "thread/rewind" => self.dispatch_rewind(req),
            "thread/undo/preview" => self.dispatch_undo_preview(req),
            "thread/undo" => self.dispatch_undo_execute(req),
            "thread/undo/abandon" => self.dispatch_undo_abandon(req),
            // The person's own request: nothing in the core repairs a conversation by itself.
            "thread/repair" if matches!(req.ctx.caller, Caller::Connection(_)) => self.dispatch_repair(),
            "thread/fork" => self.dispatch_fork(req),
            "turn/start" => self.dispatch_turn_start(req),
            "turn/takeover" => self.dispatch_takeover(req),
            // `goalControl` makes the session when there is none (`createCurrentSession('goal')`).
            "thread/goal/set" | "thread/goal/clear" | "thread/goal/control" => self.dispatch_goal(req),
            "thread/delete" => self.dispatch_delete(req),
            "thread/window/set" => self.dispatch_window_set(req),
            "thread/rewindTargets/list" => self.dispatch_rewind_targets_list(req),
            "thread/revertTurnReview" => self.dispatch_revert_turn_review(req, false),
            "thread/revertTurnReviewFile" => self.dispatch_revert_turn_review(req, true),
            "thread/reactions/set" if !matches!(req.ctx.caller, Caller::Connection(_)) => self.dispatch_reactions_set(req),
            "thread/appliedSkills/set" if !matches!(req.ctx.caller, Caller::Connection(_)) => self.dispatch_applied_skills_set(req),
            "thread/roomRows/append" if !matches!(req.ctx.caller, Caller::Connection(_)) => self.dispatch_room_rows_append(req, true),
            "thread/inheritedRows/append" if !matches!(req.ctx.caller, Caller::Connection(_)) => self.dispatch_room_rows_append(req, false),
            // The acked header, for the core's own ports; never a connection's read.
            "thread/header/read" if !matches!(req.ctx.caller, Caller::Connection(_)) => {
                let reply = Ok(Reply::Value(json!({ "header": *self.cell.header.load_full() })));
                Box::pin(std::future::ready(reply))
            }
            // The model conversation (`session.messages`), for the core's own ports: what is stored, then what is held in
            // memory unsaved (asked first, so a record stored in between is read from the store; an amend replaces its row).
            "thread/messages/read" if !matches!(req.ctx.caller, Caller::Connection(_)) => self.dispatch_messages_read(),
            // `restoreQueued` gives the entries' attachments back with their bytes: the actor answers the
            // references, read here on the interactive lane (the actor never touches the store).
            "thread/queue/delete" if req.params.get("restore") == Some(&serde_json::Value::Bool(true)) => self.dispatch_queue_delete_restore(req),
            _ => self.dispatch_to_actor(req),
        }
    }

    #[inline(never)]
    fn dispatch_resume<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move { self.resume(&req).await })
    }

    #[inline(never)]
    fn dispatch_read<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move { self.read(&req).await })
    }

    #[inline(never)]
    fn dispatch_clear<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.clear(req))
    }

    #[inline(never)]
    fn dispatch_rewind<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.rewind(req))
    }

    #[inline(never)]
    fn dispatch_undo_preview<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.undo_preview(req))
    }

    #[inline(never)]
    fn dispatch_undo_execute<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.undo_execute(req))
    }

    #[inline(never)]
    fn dispatch_undo_abandon<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.undo_abandon(req))
    }

    #[inline(never)]
    fn dispatch_repair<'a>(&'a self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.cell.ctl_tx.send(Ctl::Repair(tx)).await.map_err(|_| self.closing())?;
            rx.await.map_err(|_| self.closing())?
        })
    }

    #[inline(never)]
    fn dispatch_fork<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.fork(req))
    }

    #[inline(never)]
    fn dispatch_turn_start<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.turn_start(req))
    }

    #[inline(never)]
    fn dispatch_takeover<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.takeover(req))
    }

    #[inline(never)]
    fn dispatch_goal<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move {
            self.create_session().await?;
            self.to_actor(req).await
        })
    }

    #[inline(never)]
    fn dispatch_delete<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move { self.delete(&req).await })
    }

    #[inline(never)]
    fn dispatch_window_set<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move { self.window_set(&req).await })
    }

    #[inline(never)]
    fn dispatch_rewind_targets_list<'a>(
        &'a self,
        req: CoreRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move { self.rewind_targets_list(&req).await })
    }

    #[inline(never)]
    fn dispatch_revert_turn_review<'a>(
        &'a self,
        req: CoreRequest,
        file: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move { self.revert_turn_review(&req, file).await })
    }

    #[inline(never)]
    fn dispatch_reactions_set<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.reactions_set(req))
    }

    #[inline(never)]
    fn dispatch_applied_skills_set<'a>(
        &'a self,
        req: CoreRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.applied_skills_set(req))
    }

    #[inline(never)]
    fn dispatch_room_rows_append<'a>(
        &'a self,
        req: CoreRequest,
        room: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.room_rows_append(req, room))
    }

    #[inline(never)]
    fn dispatch_messages_read<'a>(&'a self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move {
            let messages = self.model_messages(None).await?;
            Ok(Reply::Value(json!({ "messages": messages })))
        })
    }

    #[inline(never)]
    fn dispatch_queue_delete_restore<'a>(
        &'a self,
        req: CoreRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(async move {
            let Reply::Value(raw) = self.to_actor(req).await? else {
                return Err(CoreError::InvalidParams { path: "reply".into(), expected: "a value".into() });
            };
            let store = self.deps.attachments.clone();
            // The actor has taken the entries out: their attachments are read back whether or not the caller still waits.
            let hydrated =
                on_lane_wait(self.deps.lanes.io, &mixdog_rt::CancellationToken::new(), move |lane| super::restore_hydrate::hydrate(&store, lane, raw))
                    .await??;
            Ok(Reply::Value(hydrated))
        })
    }

    #[inline(never)]
    fn dispatch_to_actor<'a>(&'a self, req: CoreRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, CoreError>> + Send + 'a>> {
        Box::pin(self.to_actor(req))
    }
}

#[cfg(test)]
mod recovery_history_tests;

#[cfg(test)]
mod heir_route_tests {
    use super::*;

    /// A fork onto a chosen route takes that route's account pin, never the source's.
    #[test]
    fn a_fork_onto_a_route_takes_its_pin_and_never_the_sources() {
        let source = || json!({ "provider": "openai-oauth", "model": "gpt-a", "account": "acct-a" }).as_object().cloned().unwrap();
        let route = |value: Value| value.as_object().cloned().unwrap();
        let mut pinned = source();
        heir_route(&mut pinned, route(json!({ "provider": "openai-oauth", "model": "gpt-a", "account": "acct-b" })), &Default::default()).unwrap();
        assert_eq!(pinned.get("account"), Some(&json!("acct-b")));
        let mut unpinned = source();
        heir_route(&mut unpinned, route(json!({ "provider": "anthropic", "model": "claude-b" })), &Default::default()).unwrap();
        assert_eq!(unpinned.get("account"), None);
    }
}
