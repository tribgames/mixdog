//! `rearmTaskWatch`, `recoverTaskWatches` and `deliverWithRetries` (`agent-task-sessions.mjs`):
//! at daemon start every reporting turn an earlier process watched - and every turn of a bot's that
//! reported nothing but whose work it owned - is re-attached: its end is reported once from the
//! target's record, or watched until it ends. A watch already reported is gone from the store and
//! never comes back.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio::task::AbortHandle;

use super::chain::Outcome;
use super::follow::{DAMAGED_TEXT, FINAL_POLL, FINAL_SETTLE, Follow, FollowArgs, FollowHost, GONE_TEXT, RESUME_FAILED_TEXT, RuntimeView, SessionRecord};
use super::host::{LiveWatch, LiveWatches};
use super::rows::ChainRows;
use super::turn_report_run_id;
use crate::bots::delivery::env::RetryTimer;
use crate::memory::cycles::requests::spawn_work;
use crate::memory::cycles::requests::wait;

pub const LOST_TEXT: &str = "The message never ran: the app restarted before its turn started.";
/// Delays before the retries of a failed report.
pub const REPORT_RETRY_DELAYS: [Duration; 3] = [Duration::from_millis(200), Duration::from_millis(1000), Duration::from_millis(5000)];

/// What re-attaching a watch does outside itself.
#[async_trait]
pub trait RearmHost: FollowHost {
    /// Queues a report for the agent's home (`deliver(agentId, payload)`); whether it was. A report that ends a send
    /// (`watchId`) is queued only while that send's watch is stored, and consumes it.
    async fn deliver(&self, agent_id: &str, payload: Value) -> Result<bool, String>;
    /// The follows the watch store ends when it drops their watch.
    fn live_watches(&self) -> &LiveWatches;
    /// Drops the durable record of quiet work (`watches.disown`).
    async fn disown(&self, run_id: &str) -> Result<(), String>;
    /// `materializeSession`: the session's runtime; it fails when the session can never load.
    async fn materialize_session(&self, session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String>;
    /// The submission ids still queued for the session.
    async fn queued_submission_ids(&self, session_id: &str) -> Vec<String>;
    /// The files the turn produced, as report fields.
    async fn artifact_fields(&self, session_id: &str, turn_id: &str) -> Map<String, Value>;
    fn note_bot_work(&self, run_id: &str, session_id: &str, agent_id: &str);
    fn end_bot_work(&self, run_id: &str);
    /// `roomMemberOfSession(id)`: a group-room member session.
    fn is_room_member_session(&self, session_id: &str) -> bool;
    /// `watches.list()`: the reporting turns watched.
    async fn list_watches(&self) -> Result<Vec<Value>, String>;
    /// `watches.owned()`: the work that reports nothing but is the bot's.
    async fn owned_work(&self) -> Result<Vec<Value>, String>;
    /// Turns the agents the restart killed into queued failure results.
    async fn settle_agent_results(&self) -> Result<(), String>;
}

/// A stored watch (or record of quiet work).
#[derive(Clone, Debug)]
struct Watch {
    run_id: String,
    agent_id: String,
    home_session_id: String,
    task_session_id: String,
    title: String,
    target_session: bool,
    text_only: bool,
    hop: f64,
    follows: String,
    run: Option<Value>,
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).filter(|v| !v.is_null()).map_or_else(String::new, mixdog_js::value_to_string)
}

impl Watch {
    fn of(value: &Value) -> Self {
        Self {
            run_id: text(value, "runId"),
            agent_id: text(value, "agentId"),
            home_session_id: text(value, "homeSessionId"),
            task_session_id: text(value, "taskSessionId"),
            title: text(value, "title"),
            target_session: value.get("target").and_then(Value::as_str) == Some("session"),
            text_only: value.get("textOnly").is_some_and(|t| !matches!(t, Value::Null | Value::Bool(false))),
            hop: value.get("hop").map_or(0.0, mixdog_js::to_number),
            follows: text(value, "follows"),
            run: value.get("run").cloned(),
        }
    }
}

/// `deliverWithRetries`: delivers a report, retrying after each delay; whether it was queued (a report of a watch
/// already consumed is not), or the last failure.
pub async fn deliver_with_retries(host: &dyn RearmHost, delays: &[Duration], agent_id: &str, session_id: &str, payload: Value) -> Result<bool, String> {
    for attempt in 0.. {
        match host.deliver(agent_id, payload.clone()).await {
            Ok(queued) => return Ok(queued),
            Err(error) if attempt >= delays.len() => return Err(error),
            Err(error) => {
                mixdog_rt::node_stderr!("mixdog task sessions: report of {session_id} failed (try {}), retrying: {error}", attempt + 1);
                wait(host.timer().as_ref(), delays[attempt]).await;
            }
        }
    }
    unreachable!("the loop returns")
}

#[derive(Default)]
struct State {
    done: bool,
    checking: bool,
    again: bool,
    follow: Option<Arc<Follow>>,
    subscription: Option<AbortHandle>,
    /// The armed wait for the next look, while no follow has its own.
    timer: Option<AbortHandle>,
}

struct Rearm {
    host: Arc<dyn RearmHost>,
    watch: Watch,
    quiet: bool,
    /// The turn that answers: the watched submission's own, or the one it follows.
    turn_id: String,
    runtime: Option<Arc<dyn RuntimeView>>,
    /// The session could not be loaded after the restart.
    unloadable: bool,
    state: Mutex<State>,
    #[allow(clippy::disallowed_types, reason = "see Follow::rows")]
    rows: tokio::sync::Mutex<ChainRows>,
}

impl Rearm {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("rearm state")
    }

    fn sender_field(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if self.host.is_room_member_session(&self.watch.home_session_id) {
            out.insert("from".into(), json!(self.watch.home_session_id));
        }
        out
    }

    /// Reports the end (or drops the record of quiet work); whether it was queued, `false` once the watch is consumed.
    async fn finish(&self, status: &str, text: &str, answer_id: &str) -> Result<bool, String> {
        let (watch, session) = (&self.watch, &self.watch.task_session_id);
        if self.quiet {
            return self.host.disown(&watch.run_id).await.map(|()| true);
        }
        let mut payload = Map::new();
        payload.insert("runId".into(), json!(turn_report_run_id(session, &watch.run_id, status, "", answer_id)));
        payload.insert("taskSessionId".into(), json!(session));
        payload.insert("title".into(), json!(watch.title));
        payload.insert("status".into(), json!(status));
        payload.insert("text".into(), json!(text));
        if watch.target_session {
            payload.insert("target".into(), json!("session"));
        }
        if watch.hop > 0.0 {
            payload.insert("hop".into(), mixdog_js::json_number(watch.hop));
        }
        if let Some(run) = &watch.run {
            payload.insert("run".into(), run.clone());
        }
        payload.extend(self.sender_field());
        payload.insert("watchId".into(), json!(watch.run_id));
        if !(watch.text_only || text == GONE_TEXT || text == LOST_TEXT) {
            payload.extend(self.host.artifact_fields(session, &self.turn_id).await);
        }
        self.host.deliver(&watch.agent_id, Value::Object(payload)).await
    }

    /// [`Self::finish`], then, once the report is had (by this or another delivery), the watch's end; whether this one was queued.
    async fn conclude(&self, status: &str, text: &str, answer_id: &str) -> Result<bool, String> {
        let queued = self.finish(status, text, answer_id).await?;
        self.release();
        Ok(queued)
    }

    /// Ends the runtime subscription; on the subscription's own task it ends after this check instead.
    fn unsubscribe(&self) {
        if let Some(subscription) = self.lock().subscription.take()
            && tokio::task::try_id() != Some(subscription.id())
        {
            subscription.abort();
        }
    }

    /// The watch ends: the follow stops, the runtime subscription goes and the work is the agent's no more.
    fn release(&self) {
        // The follow's callbacks hold this watch: taken here, the two do not keep each other, and the session's runtime, alive.
        let (follow, timer) = {
            let mut state = self.lock();
            state.done = true;
            (state.follow.take(), state.timer.take())
        };
        if let Some(follow) = follow {
            follow.stop();
        }
        if let Some(timer) = timer {
            timer.abort();
        }
        self.unsubscribe();
        self.host.end_bot_work(&self.watch.run_id);
        self.host.live_watches().detach(&self.watch.run_id);
    }

    fn start_follow(self: &Arc<Self>) -> Arc<Follow> {
        let watch = &self.watch;
        let this = Arc::clone(self);
        let finish: super::follow::FinishFn = Arc::new(move |status, text, answer_id| {
            let this = Arc::clone(&this);
            Box::pin(async move { this.conclude(&status, &text, &answer_id).await.map(|_| ()) })
        });
        let args = FollowArgs {
            session_id: watch.task_session_id.clone(),
            run_id: self.turn_id.clone(),
            runtime: self.runtime.clone(),
            immediate: None,
            // Only a report wakes the session for the results the restart left it; work that
            // reports nothing is only observed, never driven.
            wake_owed: !self.quiet,
            finish,
        };
        let follow_host: Arc<dyn FollowHost> = Arc::new(HostView(Arc::clone(&self.host)));
        Follow::new(follow_host, args, FINAL_SETTLE, FINAL_POLL)
    }

    async fn check(self: &Arc<Self>) {
        let follow = {
            let state = self.lock();
            if state.done {
                return;
            }
            state.follow.clone()
        };
        if let Some(follow) = follow {
            follow.check().await;
            return;
        }
        {
            let mut state = self.lock();
            if state.checking {
                state.again = true;
                return;
            }
            state.checking = true;
        }
        let follow = loop {
            self.lock().again = false;
            self.poll_outcome().await;
            // Decided under one lock: a check that comes in between would leave its mark to nobody.
            let mut state = self.lock();
            if !state.again || state.done || state.follow.is_some() {
                state.checking = false;
                break state.follow.clone();
            }
        };
        if let Some(follow) = follow {
            follow.check().await;
        }
    }

    /// Looks at the record again a poll later, whatever the runtime signals: a read that failed, a report that failed, a deleted
    /// session and one that unloaded signal nothing.
    fn arm(self: &Arc<Self>) {
        // Held across the spawn and the store: the task cannot clear its handle before it is recorded.
        let mut state = self.lock();
        if state.done || state.timer.is_some() {
            return;
        }
        let this = Arc::clone(self);
        let timer = spawn_work("task-report-rearm-poll", async move {
            wait(this.host.timer().as_ref(), FINAL_POLL).await;
            // Fired: a `release` from the check below must not abort the task that runs it.
            this.lock().timer = None;
            this.check().await;
        });
        state.timer = Some(timer.abort_handle());
    }

    /// One look at the target's record: report the end, or switch to following the final answer; else look again later.
    async fn poll_outcome(self: &Arc<Self>) {
        let session = &self.watch.task_session_id;
        let (read, outcome, rewound) = {
            let mut rows = self.rows.lock().await;
            let read = self.host.read_chain(session, &mut rows).await;
            (read, rows.outcome(), rows.rewound())
        };
        let end = match read {
            Ok(SessionRecord::Gone) => Some(("cancelled".into(), GONE_TEXT.into())),
            Ok(SessionRecord::Damaged) => Some(("failed".into(), DAMAGED_TEXT.into())),
            // It can never take its agents' results: said once instead of waiting.
            _ if self.unloadable => Some(("failed".into(), RESUME_FAILED_TEXT.into())),
            Ok(SessionRecord::Read) => self.end_of(outcome, rewound).await,
            Err(error) => {
                mixdog_rt::node_stderr!("mixdog task sessions: reading {session} failed, it is read again later: {error}");
                None
            }
        };
        match end {
            Some((status, _)) if status == "completed" => {
                let follow = self.start_follow();
                let mut state = self.lock();
                // The watch may have ended while the record was read.
                if !state.done {
                    state.follow = Some(follow);
                }
            }
            // A failed report leaves the watch to the next look.
            Some((status, text)) => {
                if let Err(error) = self.conclude(&status, &text, "").await {
                    mixdog_rt::node_stderr!("mixdog task sessions: re-attaching {session} failed: {error}");
                    self.arm();
                }
            }
            None => self.arm(),
        }
    }

    /// How the turn ended whose record tells `outcome`, as `(status, text)`; `None` while it runs, is queued or may still answer.
    async fn end_of(&self, outcome: Option<Outcome>, rewound: bool) -> Option<(String, String)> {
        let session = &self.watch.task_session_id;
        if let Some(Outcome::Ended { status, text }) = outcome {
            return Some((status, text));
        }
        if self.runtime.as_ref().is_some_and(|r| r.busy() || r.queued_ids().contains(&self.turn_id)) {
            return None;
        }
        if outcome == Some(Outcome::Open) {
            return Some(("cancelled".into(), String::new()));
        }
        if self.host.queued_submission_ids(session).await.contains(&self.turn_id) {
            return None;
        }
        // A rewind may have taken the turn's rows while a shell it started runs on.
        if rewound && !self.host.shell_holds(session).is_empty() {
            return None;
        }
        Some(("cancelled".into(), LOST_TEXT.into()))
    }
}

#[async_trait]
impl LiveWatch for Rearm {
    fn ended(&self) {
        self.release();
    }

    async fn report(&self, text: &str, answer_id: &str) -> Result<bool, String> {
        self.conclude("completed", text, answer_id).await
    }
}

/// The follow's view of the host: every `RearmHost` is a `FollowHost`, but a trait object of one is
/// not a trait object of the other.
struct HostView(Arc<dyn RearmHost>);

#[async_trait]
impl FollowHost for HostView {
    async fn read_chain(&self, session_id: &str, rows: &mut ChainRows) -> Result<SessionRecord, String> {
        self.0.read_chain(session_id, rows).await
    }
    async fn owed_results(&self, session_id: &str) -> Vec<super::chain::Owed> {
        self.0.owed_results(session_id).await
    }
    async fn deliver_completion(&self, session_id: &str, text: &str, meta: &Value) -> Result<bool, String> {
        self.0.deliver_completion(session_id, text, meta).await
    }
    async fn pending_work(&self, session_id: &str, task_ids: Option<&HashSet<String>>) -> bool {
        self.0.pending_work(session_id, task_ids).await
    }
    fn shell_holds(&self, session_id: &str) -> HashSet<String> {
        self.0.shell_holds(session_id)
    }
    fn running_tasks(&self) -> Vec<String> {
        self.0.running_tasks()
    }
    fn launched_by(&self, task_id: &str) -> Option<Option<String>> {
        self.0.launched_by(task_id)
    }
    fn timer(&self) -> Arc<dyn RetryTimer> {
        self.0.timer()
    }
}

/// `rearmTaskWatch`: re-attaches one watch a stopped daemon left. `quiet`: `watch` is the record of
/// work that reports nothing (no home, no title): the same follow, but its end is only dropped from
/// the owned records and no report goes out.
pub async fn rearm_task_watch(host: Arc<dyn RearmHost>, watch: &Value, quiet: bool) {
    let watch = Watch::of(watch);
    let session = &watch.task_session_id;
    let turn_id = if watch.follows.is_empty() { watch.run_id.clone() } else { watch.follows.clone() };
    // A session that is gone fails to load too: the first look at its record tells the two apart.
    let loaded = host.materialize_session(session).await;
    match &loaded {
        Ok(_) => host.note_bot_work(&watch.run_id, session, &watch.agent_id),
        Err(error) => mixdog_rt::node_stderr!("mixdog task sessions: {session} could not be loaded after the restart: {error}"),
    }
    let rearm = Arc::new(Rearm {
        host,
        watch,
        quiet,
        rows: ChainRows::new(&turn_id).into(),
        turn_id,
        unloadable: loaded.is_err(),
        runtime: loaded.unwrap_or_default(),
        state: Mutex::default(),
    });
    if !quiet {
        rearm.host.live_watches().attach(&rearm.watch.run_id, Arc::<Rearm>::downgrade(&rearm));
    }
    if let Some(runtime) = &rearm.runtime {
        let (mut changes, this) = (runtime.subscribe(), Arc::clone(&rearm));
        let forward = spawn_work("task-report-rearm", async move {
            while changes.recv().await.is_some() {
                this.check().await;
                if this.lock().done {
                    return;
                }
            }
        });
        let mut state = rearm.lock();
        if state.done {
            forward.abort();
        } else {
            state.subscription = Some(forward.abort_handle());
        }
    }
    rearm.check().await;
}

/// `recoverTaskWatches`: the daemon-start pass. Resolves once each is reported or watched; the
/// number of watches and records re-attached.
pub async fn recover_task_watches(host: Arc<dyn RearmHost>, process_token: &str) -> usize {
    let earlier = |list: Vec<Value>| -> Vec<Value> { list.into_iter().filter(|e| e.get("owner").and_then(Value::as_str) != Some(process_token)).collect() };
    let pending = earlier(host.list_watches().await.unwrap_or_default());
    // A failed read of the quiet records never keeps the reporting turns from re-attaching.
    let quiet = match host.owned_work().await {
        Ok(list) => earlier(list),
        Err(error) => {
            mixdog_rt::node_stderr!("mixdog task sessions: reading the records of bot work failed: {error}");
            Vec::new()
        }
    };
    // The agents the restart killed become queued failure results first, so each re-attached task
    // session has them to take.
    if !pending.is_empty()
        && let Err(error) = host.settle_agent_results().await
    {
        mixdog_rt::node_stderr!("mixdog task sessions: settling the agents of the previous process failed: {error}");
    }
    let reattach = |work: Value, quiet: bool| {
        let host = Arc::clone(&host);
        async move { rearm_task_watch(host, &work, quiet).await }
    };
    let count = pending.len() + quiet.len();
    futures::future::join_all(pending.into_iter().map(|w| reattach(w, false)).chain(quiet.into_iter().map(|w| reattach(w, true)))).await;
    count
}
